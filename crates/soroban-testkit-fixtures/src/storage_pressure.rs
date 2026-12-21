//! Storage-pressure and 64 KiB entry-ceiling boundary fixture.
//!
//! [`StoragePressureFixture`] seeds contract entries calibrated to exact XDR
//! byte targets (1 KiB, 16 KiB, 48 KiB, 63 KiB and 64 KiB+), measures the
//! CPU/byte overhead of reading and writing them, and reports entries that
//! exceed a configured safe ceiling.

use std::fmt;

use soroban_sdk::{contract, contractimpl, symbol_short, Bytes, Env, Symbol};

/// The Soroban ledger entry size ceiling: 64 KiB.
pub const LEDGER_ENTRY_CEILING_BYTES: u32 = 64 * 1024;

/// Approximate fixed per-entry ledger key + envelope overhead, in XDR bytes.
const ENTRY_OVERHEAD_BYTES: u32 = 64;

/// XDR overhead of an `ScVal::Bytes` header (tag + length prefix).
const SCVAL_BYTES_HEADER: u32 = 8;

const LAST_KEY: Symbol = symbol_short!("lastkey");

#[contract]
pub struct PressureStore;

#[contractimpl]
impl PressureStore {
    pub fn write(env: Env, key: u32, len: u32) -> u32 {
        let raw = vec![0u8; len as usize];
        let value = Bytes::from_slice(&env, &raw);
        env.storage().persistent().set(&key, &value);
        env.storage().instance().set(&LAST_KEY, &key);
        len
    }

    pub fn read(env: Env, key: u32) -> u32 {
        let value: Bytes = env
            .storage()
            .persistent()
            .get(&key)
            .unwrap_or_else(|| Bytes::from_slice(&env, &[]));
        value.len()
    }

    pub fn remove(env: Env, key: u32) {
        env.storage().persistent().remove(&key);
    }

    pub fn has(env: Env, key: u32) -> bool {
        env.storage().persistent().has(&key)
    }
}

/// A value length and the XDR byte size it produces.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CalibratedEntry {
    pub key: u32,
    pub requested_bytes: u32,
    pub actual_xdr_bytes: u32,
    pub value_len: u32,
    /// Whether the entry was written to storage. Targets above the host's
    /// 64 KiB entry ceiling are predicted but rejected by the host.
    pub stored: bool,
}

impl CalibratedEntry {
    pub fn within_tolerance(&self) -> bool {
        self.actual_xdr_bytes.abs_diff(self.requested_bytes) <= 64
    }

    pub fn exceeds_ceiling(&self) -> bool {
        self.actual_xdr_bytes > LEDGER_ENTRY_CEILING_BYTES
    }
}

/// CPU and storage-byte overhead measured for one read/write cycle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PressureMeasurement {
    pub key: u32,
    pub xdr_bytes: u32,
    pub write_cpu_insns: u64,
    pub read_cpu_insns: u64,
    pub write_mem_bytes: u64,
    pub read_mem_bytes: u64,
}

/// One seeded level in a progressive pressure report.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PressureLevel {
    pub entry: CalibratedEntry,
    pub measurement: PressureMeasurement,
}

/// Result of seeding a sequence of calibrated entries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PressureReport {
    pub levels: Vec<PressureLevel>,
    pub safe_ceiling_bytes: u32,
    pub breaches: Vec<u32>,
}

impl PressureReport {
    pub fn passed(&self) -> bool {
        self.breaches.is_empty()
    }

    pub fn render(&self) -> String {
        let mut out = String::new();
        for level in &self.levels {
            out.push_str(&format!(
                "key {}: {} XDR bytes (target {}), write cpu {}, read cpu {}\n",
                level.entry.key,
                level.entry.actual_xdr_bytes,
                level.entry.requested_bytes,
                level.measurement.write_cpu_insns,
                level.measurement.read_cpu_insns
            ));
        }
        for breach in &self.breaches {
            out.push_str(&format!(
                "BREACH: entry {breach} exceeds safe ceiling {} bytes\n",
                self.safe_ceiling_bytes
            ));
        }
        out
    }
}

/// An entry that exceeds the configured safe ceiling.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CeilingBreach {
    pub key: u32,
    pub xdr_bytes: u32,
    pub ceiling_bytes: u32,
}

impl fmt::Display for CeilingBreach {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "entry {} is {} bytes, above the safe ceiling of {} bytes",
            self.key, self.xdr_bytes, self.ceiling_bytes
        )
    }
}

/// Size of an `ScVal::Bytes` value holding `len` bytes, rounded to XDR words.
fn xdr_value_size(len: u32) -> u32 {
    let padded = len.div_ceil(4) * 4;
    SCVAL_BYTES_HEADER + padded
}

/// Computes the total entry size for a value of `len` bytes.
pub fn estimated_entry_xdr_bytes(len: u32) -> u32 {
    ENTRY_OVERHEAD_BYTES + xdr_value_size(len)
}

/// Computes the value length whose entry lands closest to `target_bytes`.
fn value_len_for_target(target_bytes: u32) -> u32 {
    let overhead = ENTRY_OVERHEAD_BYTES + SCVAL_BYTES_HEADER;
    target_bytes.saturating_sub(overhead)
}

/// Seeds and measures synthetic storage entries against the 64 KiB ceiling.
pub struct StoragePressureFixture {
    pub env: Env,
    pub contract: soroban_sdk::Address,
    pub safe_ceiling_bytes: u32,
}

impl StoragePressureFixture {
    pub fn new(env: &Env, safe_ceiling_bytes: u32) -> Self {
        let contract = env.register(PressureStore, ());
        Self {
            env: env.clone(),
            contract,
            safe_ceiling_bytes,
        }
    }

    fn client(&self) -> PressureStoreClient<'_> {
        PressureStoreClient::new(&self.env, &self.contract)
    }

    /// Writes an entry calibrated to `target_bytes` XDR size under `key`.
    pub fn seed_entry(&self, key: u32, target_bytes: u32) -> CalibratedEntry {
        let value_len = value_len_for_target(target_bytes);
        let actual_xdr_bytes = estimated_entry_xdr_bytes(value_len);
        let stored = actual_xdr_bytes <= LEDGER_ENTRY_CEILING_BYTES;
        if stored {
            self.client().write(&key, &value_len);
        }
        CalibratedEntry {
            key,
            requested_bytes: target_bytes,
            actual_xdr_bytes,
            value_len,
            stored,
        }
    }

    /// Reads back a previously seeded entry, returning its stored value length.
    pub fn read_entry(&self, key: u32) -> u32 {
        self.client().read(&key)
    }

    pub fn remove_entry(&self, key: u32) {
        self.client().remove(&key);
    }

    /// Seeds `key` at `target_bytes` and measures one write/read cycle.
    pub fn measure(&self, key: u32, target_bytes: u32) -> PressureLevel {
        let client = self.client();
        let value_len = value_len_for_target(target_bytes);

        let before = self.env.cost_estimate().budget();
        let write_cpu_before = before.cpu_instruction_cost();
        let write_mem_before = before.memory_bytes_cost();
        client.write(&key, &value_len);
        let write_cpu_insns = self
            .env
            .cost_estimate()
            .budget()
            .cpu_instruction_cost()
            .saturating_sub(write_cpu_before);
        let write_mem_bytes = self
            .env
            .cost_estimate()
            .budget()
            .memory_bytes_cost()
            .saturating_sub(write_mem_before);

        let read_cpu_before = self.env.cost_estimate().budget().cpu_instruction_cost();
        let read_mem_before = self.env.cost_estimate().budget().memory_bytes_cost();
        client.read(&key);
        let read_cpu_insns = self
            .env
            .cost_estimate()
            .budget()
            .cpu_instruction_cost()
            .saturating_sub(read_cpu_before);
        let read_mem_bytes = self
            .env
            .cost_estimate()
            .budget()
            .memory_bytes_cost()
            .saturating_sub(read_mem_before);

        PressureLevel {
            entry: CalibratedEntry {
                key,
                requested_bytes: target_bytes,
                actual_xdr_bytes: estimated_entry_xdr_bytes(value_len),
                value_len,
                stored: true,
            },
            measurement: PressureMeasurement {
                key,
                xdr_bytes: estimated_entry_xdr_bytes(value_len),
                write_cpu_insns,
                read_cpu_insns,
                write_mem_bytes,
                read_mem_bytes,
            },
        }
    }

    /// Seeds the standard progressive levels: 1, 16, 48, 63 and 64 KiB.
    pub fn run_progressive(&self) -> PressureReport {
        let targets = [1024, 16 * 1024, 48 * 1024, 63 * 1024, 64 * 1024];
        let mut levels = Vec::new();
        let mut breaches = Vec::new();
        for (index, target) in targets.iter().enumerate() {
            let level = self.measure(index as u32 + 1, *target);
            if level.entry.actual_xdr_bytes > self.safe_ceiling_bytes {
                breaches.push(level.entry.key);
            }
            levels.push(level);
        }
        PressureReport {
            levels,
            safe_ceiling_bytes: self.safe_ceiling_bytes,
            breaches,
        }
    }

    /// Verifies that every entry size is at or below the safe ceiling.
    pub fn check_ceiling(&self, sizes: &[(u32, u32)]) -> Result<(), Vec<CeilingBreach>> {
        let breaches: Vec<CeilingBreach> = sizes
            .iter()
            .filter(|(_, bytes)| *bytes > self.safe_ceiling_bytes)
            .map(|(key, bytes)| CeilingBreach {
                key: *key,
                xdr_bytes: *bytes,
                ceiling_bytes: self.safe_ceiling_bytes,
            })
            .collect();
        if breaches.is_empty() {
            Ok(())
        } else {
            Err(breaches)
        }
    }

    /// Runs `seed_entry` for each level and asserts every entry stayed under
    /// the configured safe ceiling.
    #[track_caller]
    pub fn assert_sharding_under_ceiling(&self, targets: &[u32]) {
        let report = self.run_progressive_with(targets);
        assert!(
            report.passed(),
            "storage entries exceeded the safe ceiling:\n{}",
            report.render()
        );
    }

    fn run_progressive_with(&self, targets: &[u32]) -> PressureReport {
        let mut levels = Vec::new();
        let mut breaches = Vec::new();
        for (index, target) in targets.iter().enumerate() {
            let level = self.measure(index as u32 + 1, *target);
            if level.entry.actual_xdr_bytes > self.safe_ceiling_bytes {
                breaches.push(level.entry.key);
            }
            levels.push(level);
        }
        PressureReport {
            levels,
            safe_ceiling_bytes: self.safe_ceiling_bytes,
            breaches,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calibrates_entries_within_64_bytes_of_target() {
        let env = Env::default();
        env.mock_all_auths();
        let fixture = StoragePressureFixture::new(&env, LEDGER_ENTRY_CEILING_BYTES);
        for target in [1024u32, 16 * 1024, 48 * 1024, 63 * 1024, 64 * 1024] {
            let entry = fixture.seed_entry(target, target);
            assert!(entry.within_tolerance(), "{entry:?} out of tolerance");
            assert!(entry.stored);
            assert_eq!(fixture.read_entry(target), entry.value_len);
        }
    }

    #[test]
    fn progressive_sizing_escalates_budget_and_detects_ceiling_breach() {
        let env = Env::default();
        env.mock_all_auths();
        let fixture = StoragePressureFixture::new(&env, LEDGER_ENTRY_CEILING_BYTES);
        let report = fixture.run_progressive();
        assert_eq!(report.levels.len(), 5);
        assert!(report.passed());
        let write_cpus: Vec<u64> = report
            .levels
            .iter()
            .map(|level| level.measurement.write_cpu_insns)
            .collect();
        assert!(
            write_cpus.last().copied().unwrap_or(0) > write_cpus.first().copied().unwrap_or(0),
            "writing a 64 KiB entry should cost more CPU than a 1 KiB entry"
        );

        let tight = StoragePressureFixture::new(&env, 32 * 1024);
        let report = tight.run_progressive();
        assert!(!report.passed());
        assert_eq!(report.breaches.len(), 3);
        assert!(report.render().contains("BREACH"));
    }

    #[test]
    fn ceiling_check_and_sharding_assertions_report_breaches() {
        let env = Env::default();
        env.mock_all_auths();
        let fixture = StoragePressureFixture::new(&env, 48 * 1024);
        assert!(fixture.check_ceiling(&[(1, 1024), (2, 49_152)]).is_ok());
        let breaches = fixture
            .check_ceiling(&[(3, 63 * 1024)])
            .expect_err("63 KiB exceeds a 48 KiB ceiling");
        assert_eq!(breaches[0].key, 3);
        assert!(breaches[0].to_string().contains("safe ceiling"));

        fixture.assert_sharding_under_ceiling(&[1024, 16 * 1024, 48 * 1024]);
    }

    #[test]
    fn oversized_64k_plus_entry_is_detected() {
        let env = Env::default();
        env.mock_all_auths();
        let fixture = StoragePressureFixture::new(&env, LEDGER_ENTRY_CEILING_BYTES);
        let entry = fixture.seed_entry(9, LEDGER_ENTRY_CEILING_BYTES + 512);
        assert!(entry.exceeds_ceiling());
        assert!(!entry.stored);
        assert!(fixture
            .check_ceiling(&[(9, entry.actual_xdr_bytes)])
            .is_err());
    }
}
