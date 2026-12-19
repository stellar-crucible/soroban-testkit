//! Proptest strategies for Soroban `LedgerKey` and `LedgerFootprint` sets.
//!
//! Valid footprints keep `read_only` and `read_write` disjoint; conflict
//! strategies intentionally overlap keys to exercise footprint validators.

use proptest::prelude::*;

/// Storage tier of a generated ledger key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum KeyTier {
    Instance,
    Persistent,
    Temporary,
    ContractCode,
}

/// A generated ledger key description.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct LedgerKeySpec {
    pub tier: KeyTier,
    pub contract_id: u32,
    pub key_id: u32,
    pub code_hash: u32,
}

impl LedgerKeySpec {
    /// Estimated XDR byte size of the key.
    pub fn estimated_bytes(&self) -> u32 {
        match self.tier {
            KeyTier::ContractCode => 40,
            KeyTier::Instance => 48,
            KeyTier::Persistent | KeyTier::Temporary => 64,
        }
    }
}

/// A generated footprint split into read-only and read-write sets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FootprintSpec {
    pub read_only: Vec<LedgerKeySpec>,
    pub read_write: Vec<LedgerKeySpec>,
}

impl FootprintSpec {
    pub fn len(&self) -> usize {
        self.read_only.len() + self.read_write.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// True when no key appears in both sets.
    pub fn is_disjoint(&self) -> bool {
        self.read_only
            .iter()
            .all(|key| !self.read_write.contains(key))
    }

    /// Estimated total XDR bytes of every key in the footprint.
    pub fn estimated_bytes(&self) -> u32 {
        self.read_only
            .iter()
            .chain(self.read_write.iter())
            .map(LedgerKeySpec::estimated_bytes)
            .sum()
    }

    /// Keys present in both read-only and read-write sets.
    pub fn overlapping_keys(&self) -> Vec<LedgerKeySpec> {
        self.read_only
            .iter()
            .filter(|key| self.read_write.contains(key))
            .copied()
            .collect()
    }
}

fn tier_strategy() -> impl Strategy<Value = KeyTier> {
    proptest::sample::select(vec![
        KeyTier::Instance,
        KeyTier::Persistent,
        KeyTier::Temporary,
        KeyTier::ContractCode,
    ])
}

/// Generates one ledger key description.
pub fn ledger_key_spec() -> impl Strategy<Value = LedgerKeySpec> {
    (
        tier_strategy(),
        1u32..=16u32,
        0u32..=1_000u32,
        0u32..=1_000u32,
    )
        .prop_map(|(tier, contract_id, key_id, code_hash)| LedgerKeySpec {
            tier,
            contract_id,
            key_id,
            code_hash,
        })
}

/// Generates a valid footprint with at most `max_entries` keys whose
/// read-only and read-write sets are disjoint by construction.
pub fn footprint_spec(max_entries: usize) -> impl Strategy<Value = FootprintSpec> {
    let max = max_entries.max(1);
    let read_only = proptest::collection::vec(
        (
            tier_strategy(),
            1u32..=16u32,
            0u32..=999u32,
            0u32..=1_000u32,
        )
            .prop_map(|(tier, contract_id, key_id, code_hash)| LedgerKeySpec {
                tier,
                contract_id,
                key_id,
                code_hash,
            }),
        0..=max,
    );
    let read_write = proptest::collection::vec(
        (
            tier_strategy(),
            1u32..=16u32,
            1_000u32..=1_999u32,
            0u32..=1_000u32,
        )
            .prop_map(|(tier, contract_id, key_id, code_hash)| LedgerKeySpec {
                tier,
                contract_id,
                key_id,
                code_hash,
            }),
        0..=max,
    );
    (read_only, read_write).prop_map(|(read_only, read_write)| FootprintSpec {
        read_only,
        read_write,
    })
}

/// Generates a pair of footprints that share at least one key.
pub fn conflicting_footprint_pair() -> impl Strategy<Value = (FootprintSpec, FootprintSpec)> {
    (ledger_key_spec(), footprint_spec(4), footprint_spec(4)).prop_map(
        |(shared, mut first, mut second)| {
            first.read_write.push(shared);
            second.read_write.push(shared);
            (first, second)
        },
    )
}

/// Generates a footprint that exceeds the 128-entry network limit.
pub fn oversized_footprint_spec() -> impl Strategy<Value = FootprintSpec> {
    proptest::collection::vec(ledger_key_spec(), 129..=160).prop_map(|keys| {
        let (read_only, read_write) = keys.split_at(keys.len() / 2);
        FootprintSpec {
            read_only: read_only.to_vec(),
            read_write: read_write.to_vec(),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::strategy::ValueTree as _;
    use proptest::test_runner::TestRunner;

    #[test]
    fn valid_footprints_are_disjoint_and_bounded() {
        let mut runner = TestRunner::deterministic();
        for _ in 0..30 {
            let footprint = footprint_spec(8).new_tree(&mut runner).unwrap().current();
            assert!(footprint.is_disjoint());
            assert!(footprint.read_only.len() <= 8);
            assert!(footprint.read_write.len() <= 8);
            assert!(footprint.estimated_bytes() > 0 || footprint.is_empty());
        }
    }

    #[test]
    fn conflict_pairs_overlap_and_oversized_exceeds_limit() {
        let mut runner = TestRunner::deterministic();
        for _ in 0..20 {
            let (a, b) = conflicting_footprint_pair()
                .new_tree(&mut runner)
                .unwrap()
                .current();
            let shared: Vec<_> = a
                .read_write
                .iter()
                .filter(|key| b.read_write.contains(key))
                .collect();
            assert!(!shared.is_empty());
            let oversized = oversized_footprint_spec()
                .new_tree(&mut runner)
                .unwrap()
                .current();
            assert!(oversized.len() > 128);
        }
    }

    proptest! {
        #[test]
        fn footprint_strategies_uphold_invariants(
            footprint in footprint_spec(12),
            (a, b) in conflicting_footprint_pair(),
        ) {
            prop_assert!(footprint.is_disjoint());
            prop_assert!(footprint.len() <= 24);
            let overlap = a
                .read_write
                .iter()
                .any(|key| b.read_write.contains(key));
            prop_assert!(overlap);
        }
    }
}
