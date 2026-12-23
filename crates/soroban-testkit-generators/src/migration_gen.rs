//! Property-testing strategies for contract schema-migration pipelines.
//!
//! Testing a `V1 -> V2 -> V3` contract migration needs diverse inputs on both
//! sides: the storage the old schema actually wrote, and the transition plan
//! the migration runner executes. The strategies in this module generate both:
//!
//! * [`version_jump_plan`] produces valid plans that start at V1 and advance
//!   strictly one version at a time up to a generated target.
//! * [`v1_storage_population`] produces populations of legacy V1 records,
//!   including the empty contract state, maximum-value numeric balances, and
//!   legacy optional fields that are present or missing.
//! * [`invalid_version_transition`] produces backward, skipped, and duplicate
//!   transitions so a migration runner's rejection paths are exercised too.
//!
//! [`check_transition`] is the rule a migration runner applies to one hop: it
//! accepts exactly `from_version + 1` and classifies every other jump. Shrinking
//! moves a failing population towards the smallest one that reproduces the
//! failure, and a failure that needs a record simplifies to a single record.
//! Plans shrink towards the single hop `V1 -> V2`.

use proptest::collection::vec;
use proptest::prelude::*;

/// The schema version a contract starts at.
pub const INITIAL_SCHEMA_VERSION: u32 = 1;
/// The newest schema version the worked examples migrate to.
pub const LATEST_SCHEMA_VERSION: u32 = 3;
/// The highest version [`invalid_version_transition`] generates around.
pub const MAX_GENERATED_VERSION: u32 = 8;

/// One V1 contract storage record, as the legacy schema wrote it.
///
/// Numeric fields are plain integers so generated populations need no host
/// environment. The two legacy fields are optional because V1 contracts may
/// have left them unset; a lossless migration must carry `None` through as
/// `None` rather than collapsing it into a default value.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct V1StorageRecord {
    /// The storage key the record lives under.
    pub key: u32,
    /// The token balance or counter held by the record, non-negative.
    pub balance: i128,
    /// Legacy optional fee parameter in basis points.
    pub legacy_fee_bps: Option<u32>,
    /// Legacy optional label or batch number.
    pub legacy_label: Option<u64>,
}

impl V1StorageRecord {
    /// Builds a V1 record from its fields.
    pub const fn new(
        key: u32,
        balance: i128,
        legacy_fee_bps: Option<u32>,
        legacy_label: Option<u64>,
    ) -> Self {
        Self {
            key,
            balance,
            legacy_fee_bps,
            legacy_label,
        }
    }
}

/// One hop from `from_version` to `to_version` in a migration plan.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct VersionHop {
    /// The version the storage is at before the hop.
    pub from_version: u32,
    /// The version the storage is at after the hop.
    pub to_version: u32,
}

/// A valid sequence of single-version migration hops.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VersionJumpPlan {
    /// The version the plan starts from.
    pub start_version: u32,
    /// The hops applied in order.
    pub hops: Vec<VersionHop>,
}

impl VersionJumpPlan {
    /// Builds a plan from a start version and its hops.
    pub fn new(start_version: u32, hops: Vec<VersionHop>) -> Self {
        Self {
            start_version,
            hops,
        }
    }

    /// A plan that already sits at `version` and applies no hops.
    pub fn at_version(version: u32) -> Self {
        Self {
            start_version: version,
            hops: Vec::new(),
        }
    }

    /// The version the plan finishes at.
    pub fn target_version(&self) -> u32 {
        self.hops
            .last()
            .map_or(self.start_version, |hop| hop.to_version)
    }

    /// Every version the plan visits, starting with `start_version`.
    pub fn versions(&self) -> Vec<u32> {
        let mut versions = Vec::with_capacity(self.hops.len() + 1);
        versions.push(self.start_version);
        versions.extend(self.hops.iter().map(|hop| hop.to_version));
        versions
    }

    /// Number of hops in the plan.
    pub fn hop_count(&self) -> usize {
        self.hops.len()
    }

    /// Whether this plan is a valid single-version migration chain.
    ///
    /// Every hop must start where the previous one finished, must pass
    /// [`check_transition`], and the whole plan must therefore visit each
    /// version between `start_version` and `target_version` exactly once.
    pub fn is_valid(&self) -> bool {
        let mut current = self.start_version;
        for hop in &self.hops {
            if hop.from_version != current
                || check_transition(hop.from_version, hop.to_version).is_err()
            {
                return false;
            }
            current = hop.to_version;
        }
        true
    }

    /// Whether every hop strictly advances, allowing multi-version jumps.
    ///
    /// This is weaker than [`VersionJumpPlan::is_valid`]: a plan that skips a
    /// version is strictly monotonic but not valid for a runner that requires
    /// every schema step.
    pub fn is_strictly_monotonic(&self) -> bool {
        let mut current = self.start_version;
        for hop in &self.hops {
            if hop.from_version != current || hop.to_version <= hop.from_version {
                return false;
            }
            current = hop.to_version;
        }
        true
    }
}

/// Why one version hop is invalid for a migration runner.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum InvalidTransitionKind {
    /// The hop rolls back to an older schema version.
    Backwards,
    /// The hop jumps over at least one schema version.
    Skipped,
    /// The hop targets the version the storage is already at.
    Duplicate,
}

/// A generated transition that a migration runner must reject.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct InvalidVersionTransition {
    /// Why the transition is invalid.
    pub kind: InvalidTransitionKind,
    /// The version the transition starts from.
    pub from_version: u32,
    /// The version the transition targets.
    pub to_version: u32,
}

impl InvalidVersionTransition {
    /// The rejection a migration runner returns for this transition, or `None`
    /// if the pair is actually a valid one-step forward hop.
    pub fn rejection(&self) -> Option<InvalidTransitionKind> {
        check_transition(self.from_version, self.to_version).err()
    }

    /// Whether a migration runner must reject this transition.
    pub fn is_invalid(&self) -> bool {
        self.rejection().is_some()
    }
}

/// Classifies one schema hop from `from_version` to `to_version`.
///
/// A migration runner accepts exactly one-step forward hops. Anything else is
/// rejected: rollbacks are [`InvalidTransitionKind::Backwards`], jumps over a
/// version are [`InvalidTransitionKind::Skipped`], and repeating a version is
/// [`InvalidTransitionKind::Duplicate`].
pub fn check_transition(from_version: u32, to_version: u32) -> Result<(), InvalidTransitionKind> {
    if to_version < from_version {
        Err(InvalidTransitionKind::Backwards)
    } else if to_version == from_version {
        Err(InvalidTransitionKind::Duplicate)
    } else if to_version > from_version.saturating_add(1) {
        Err(InvalidTransitionKind::Skipped)
    } else {
        Ok(())
    }
}

/// Generates a valid [`VersionJumpPlan`] that starts at V1 and advances
/// strictly one version at a time to a target in `2..=max_version`.
///
/// Shrinking moves the target towards `2`, so a failing plan simplifies to the
/// single hop `V1 -> V2`.
///
/// # Panics
///
/// Panics when `max_version` is below `2`, since no plan can advance from V1.
pub fn version_jump_plan(max_version: u32) -> impl Strategy<Value = VersionJumpPlan> {
    assert!(
        max_version >= 2,
        "version_jump_plan: max_version ({max_version}) must be at least 2, since a plan needs a version to advance to"
    );

    (2u32..=max_version).prop_map(|target| {
        let mut hops = Vec::with_capacity((target - INITIAL_SCHEMA_VERSION) as usize);
        let mut current = INITIAL_SCHEMA_VERSION;
        for next in (INITIAL_SCHEMA_VERSION + 1)..=target {
            hops.push(VersionHop {
                from_version: current,
                to_version: next,
            });
            current = next;
        }
        VersionJumpPlan {
            start_version: INITIAL_SCHEMA_VERSION,
            hops,
        }
    })
}

/// Generates a population of V1 storage records with between zero and
/// `max_records` records.
///
/// The population includes the edge cases a migration has to survive:
///
/// * the empty contract state (`max_records` of `0`, or a zero-length draw);
/// * maximum-value numeric balances (`i128::MAX`, `i128::MAX / 2`);
/// * legacy optional fields that are `None`, present in range, or hold their
///   maximum value.
///
/// Shrinking reduces a failing population to the smallest one that still
/// fails: a failure that needs a record simplifies to a single record, and a
/// failure specific to the empty state simplifies to zero records.
pub fn v1_storage_population(max_records: usize) -> impl Strategy<Value = Vec<V1StorageRecord>> {
    vec(v1_record(), 0..=max_records)
}

/// Generates one V1 storage record.
fn v1_record() -> impl Strategy<Value = V1StorageRecord> {
    (
        0u32..=1_000_000u32,
        v1_balance(),
        legacy_fee_bps(),
        legacy_label(),
    )
        .prop_map(
            |(key, balance, legacy_fee_bps, legacy_label)| V1StorageRecord {
                key,
                balance,
                legacy_fee_bps,
                legacy_label,
            },
        )
}

/// A non-negative V1 balance: typical values shrink towards zero, while the
/// maximum representable balance is generated as a boundary case.
fn v1_balance() -> impl Strategy<Value = i128> {
    prop_oneof![
        0i128..=1_000_000_000_000i128,
        Just(0i128),
        Just(i128::MAX),
        Just(i128::MAX / 2),
        Just(1i128),
    ]
}

/// An optional legacy fee: `None` or a valid basis-point value, plus the
/// maximum `u32` as a boundary case.
fn legacy_fee_bps() -> impl Strategy<Value = Option<u32>> {
    prop_oneof![proptest::option::of(0u32..=10_000u32), Just(Some(u32::MAX)),]
}

/// An optional legacy label: `None` or a bounded value, plus the maximum `u64`
/// as a boundary case.
fn legacy_label() -> impl Strategy<Value = Option<u64>> {
    prop_oneof![
        proptest::option::of(0u64..=1_000_000_000_000u64),
        Just(Some(u64::MAX)),
    ]
}

/// Generates a transition that a migration runner must reject.
///
/// The three branches cover rollbacks ([`InvalidTransitionKind::Backwards`]),
/// skipped versions ([`InvalidTransitionKind::Skipped`]), and repeated
/// versions ([`InvalidTransitionKind::Duplicate`]). Shrinking prefers the
/// backward branch, which is the first one.
pub fn invalid_version_transition() -> impl Strategy<Value = InvalidVersionTransition> {
    prop_oneof![
        backwards_transition(),
        skipped_transition(),
        duplicate_transition(),
    ]
}

fn backwards_transition() -> impl Strategy<Value = InvalidVersionTransition> {
    (2u32..=MAX_GENERATED_VERSION)
        .prop_flat_map(|from_version| (Just(from_version), 1u32..from_version))
        .prop_map(|(from_version, to_version)| InvalidVersionTransition {
            kind: InvalidTransitionKind::Backwards,
            from_version,
            to_version,
        })
}

fn skipped_transition() -> impl Strategy<Value = InvalidVersionTransition> {
    (1u32..=(MAX_GENERATED_VERSION - 2))
        .prop_flat_map(|from_version| {
            (
                Just(from_version),
                (from_version + 2)..=MAX_GENERATED_VERSION,
            )
        })
        .prop_map(|(from_version, to_version)| InvalidVersionTransition {
            kind: InvalidTransitionKind::Skipped,
            from_version,
            to_version,
        })
}

fn duplicate_transition() -> impl Strategy<Value = InvalidVersionTransition> {
    (1u32..=MAX_GENERATED_VERSION).prop_map(|from_version| InvalidVersionTransition {
        kind: InvalidTransitionKind::Duplicate,
        from_version,
        to_version: from_version,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::strategy::ValueTree;
    use proptest::test_runner::{TestCaseError, TestError, TestRunner};

    /// The V2 shape a lossless migration produces: every V1 field survives and
    /// the schema tag records the version.
    #[derive(Clone, Debug, PartialEq, Eq)]
    struct V2Record {
        key: u32,
        balance: i128,
        legacy_fee_bps: Option<u32>,
        legacy_label: Option<u64>,
        schema_version: u32,
    }

    /// The V3 shape: the V2 fields plus a migration counter.
    #[derive(Clone, Debug, PartialEq, Eq)]
    struct V3Record {
        key: u32,
        balance: i128,
        legacy_fee_bps: Option<u32>,
        legacy_label: Option<u64>,
        schema_version: u32,
        migrations_applied: u32,
    }

    fn migrate_v1_to_v2(record: &V1StorageRecord) -> V2Record {
        V2Record {
            key: record.key,
            balance: record.balance,
            legacy_fee_bps: record.legacy_fee_bps,
            legacy_label: record.legacy_label,
            schema_version: 2,
        }
    }

    fn migrate_v2_to_v3(record: &V2Record) -> V3Record {
        V3Record {
            key: record.key,
            balance: record.balance,
            legacy_fee_bps: record.legacy_fee_bps,
            legacy_label: record.legacy_label,
            schema_version: 3,
            migrations_applied: 2,
        }
    }

    /// Applies a plan to one record, checking that lossless migration holds at
    /// every hop. `max_version` must not exceed [`LATEST_SCHEMA_VERSION`].
    fn apply_plan(plan: &VersionJumpPlan, record: &V1StorageRecord) -> (u32, V1StorageRecord) {
        let mut current = plan.start_version;
        let mut v2: Option<V2Record> = None;
        let mut v3: Option<V3Record> = None;

        for hop in &plan.hops {
            assert_eq!(hop.from_version, current);
            match (hop.from_version, hop.to_version) {
                (1, 2) => v2 = Some(migrate_v1_to_v2(record)),
                (2, 3) => {
                    let previous = v2.as_ref().expect("V2 must exist before V3");
                    let next = migrate_v2_to_v3(previous);
                    assert_eq!(next.schema_version, 3);
                    v3 = Some(next);
                }
                (from, to) => panic!("no migration registered for {from} -> {to}"),
            }
            current = hop.to_version;
        }

        let preserved = match current {
            1 => record.clone(),
            2 => {
                let v2 = v2.expect("plan reached V2");
                V1StorageRecord::new(v2.key, v2.balance, v2.legacy_fee_bps, v2.legacy_label)
            }
            3 => {
                let v3 = v3.expect("plan reached V3");
                V1StorageRecord::new(v3.key, v3.balance, v3.legacy_fee_bps, v3.legacy_label)
            }
            other => panic!("unexpected target version {other}"),
        };
        (current, preserved)
    }

    #[test]
    fn plans_advance_one_version_per_hop() {
        let mut runner = TestRunner::deterministic();
        for _ in 0..32 {
            let plan = version_jump_plan(6)
                .new_tree(&mut runner)
                .unwrap()
                .current();
            assert!(plan.is_valid());
            assert!(plan.is_strictly_monotonic());
            assert_eq!(plan.start_version, INITIAL_SCHEMA_VERSION);
            assert!(plan.target_version() >= 2);
            assert!(plan.target_version() <= 6);
            assert_eq!(plan.hop_count() as u32, plan.target_version() - 1);

            let versions = plan.versions();
            assert_eq!(versions.first(), Some(&INITIAL_SCHEMA_VERSION));
            assert_eq!(versions.last(), Some(&plan.target_version()));
            for pair in versions.windows(2) {
                assert_eq!(pair[1], pair[0] + 1);
            }
            for hop in &plan.hops {
                assert_eq!(check_transition(hop.from_version, hop.to_version), Ok(()));
            }
        }
    }

    #[test]
    fn a_plan_for_two_versions_is_the_single_first_hop() {
        let mut runner = TestRunner::deterministic();
        for _ in 0..8 {
            let plan = version_jump_plan(2)
                .new_tree(&mut runner)
                .unwrap()
                .current();
            assert_eq!(plan.versions(), vec![1, 2]);
            assert_eq!(
                plan.hops,
                vec![VersionHop {
                    from_version: 1,
                    to_version: 2,
                }]
            );
        }
    }

    #[test]
    #[should_panic(expected = "max_version (1) must be at least 2")]
    fn a_plan_with_no_target_version_is_refused() {
        let _ = version_jump_plan(1);
    }

    #[test]
    fn invalid_transitions_cover_every_rejection_kind() {
        let mut runner = TestRunner::deterministic();
        let mut seen = [false; 3];
        for _ in 0..192 {
            let transition = invalid_version_transition()
                .new_tree(&mut runner)
                .unwrap()
                .current();
            assert!(transition.is_invalid());
            assert_eq!(transition.rejection(), Some(transition.kind));
            assert_eq!(
                check_transition(transition.from_version, transition.to_version),
                Err(transition.kind)
            );

            match transition.kind {
                InvalidTransitionKind::Backwards => {
                    assert!(transition.to_version < transition.from_version);
                    seen[0] = true;
                }
                InvalidTransitionKind::Skipped => {
                    assert!(transition.to_version > transition.from_version + 1);
                    seen[1] = true;
                }
                InvalidTransitionKind::Duplicate => {
                    assert_eq!(transition.to_version, transition.from_version);
                    seen[2] = true;
                }
            }
        }
        assert_eq!(seen, [true, true, true]);
    }

    #[test]
    fn the_empty_contract_state_is_generated_for_zero_max_records() {
        let mut runner = TestRunner::deterministic();
        for _ in 0..8 {
            let population = v1_storage_population(0)
                .new_tree(&mut runner)
                .unwrap()
                .current();
            assert!(population.is_empty());
        }
    }

    #[test]
    fn populations_include_max_balances_and_optional_field_edges() {
        let mut runner = TestRunner::deterministic();
        let mut saw_max_balance = false;
        let mut saw_zero_balance = false;
        let mut saw_legacy_fee = false;
        let mut saw_missing_fee = false;
        let mut saw_legacy_label = false;
        let mut saw_missing_label = false;

        for _ in 0..64 {
            let population = v1_storage_population(16)
                .new_tree(&mut runner)
                .unwrap()
                .current();
            assert!(population.len() <= 16);
            for record in &population {
                saw_max_balance |= record.balance == i128::MAX;
                saw_zero_balance |= record.balance == 0;
                saw_legacy_fee |= record.legacy_fee_bps.is_some();
                saw_missing_fee |= record.legacy_fee_bps.is_none();
                saw_legacy_label |= record.legacy_label.is_some();
                saw_missing_label |= record.legacy_label.is_none();
            }
        }

        assert!(saw_max_balance, "no record carried i128::MAX");
        assert!(saw_zero_balance, "no record carried a zero balance");
        assert!(saw_legacy_fee && saw_missing_fee);
        assert!(saw_legacy_label && saw_missing_label);
    }

    #[test]
    fn a_failing_population_shrinks_to_one_record() {
        let strategy = v1_storage_population(8);
        let result = TestRunner::deterministic().run(&strategy, |records| {
            if records
                .iter()
                .any(|record| record.balance == i128::MAX && record.legacy_label == Some(u64::MAX))
            {
                Err(TestCaseError::fail("a boundary record was generated"))
            } else {
                Ok(())
            }
        });

        match result {
            Err(TestError::Fail(_, minimal)) => {
                assert_eq!(
                    minimal.len(),
                    1,
                    "expected a one-record counterexample, got {} records",
                    minimal.len()
                );
                assert_eq!(minimal[0].balance, i128::MAX);
                assert_eq!(minimal[0].legacy_label, Some(u64::MAX));
            }
            other => panic!("expected a minimal failing population, got {other:?}"),
        }
    }

    #[test]
    fn a_failing_empty_state_shrinks_to_zero_records() {
        let strategy = v1_storage_population(8);
        let result = TestRunner::deterministic().run(&strategy, |records| {
            if records.is_empty() {
                Err(TestCaseError::fail("the empty population was generated"))
            } else {
                Ok(())
            }
        });

        match result {
            Err(TestError::Fail(_, minimal)) => assert!(minimal.is_empty()),
            other => panic!("expected the empty population to be minimal, got {other:?}"),
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]

        #[test]
        fn generated_plans_strictly_advance(plan in version_jump_plan(5)) {
            prop_assert!(plan.is_valid());
            prop_assert!(plan.is_strictly_monotonic());
            prop_assert_eq!(plan.start_version, INITIAL_SCHEMA_VERSION);
            prop_assert!(plan.target_version() >= 2);
            prop_assert!(plan.target_version() <= 5);

            let versions = plan.versions();
            prop_assert_eq!(versions.len(), plan.hops.len() + 1);
            for pair in versions.windows(2) {
                prop_assert_eq!(pair[1], pair[0] + 1);
            }
        }

        #[test]
        fn generated_invalid_transitions_are_rejected(
            transition in invalid_version_transition(),
        ) {
            prop_assert!(transition.is_invalid());
            prop_assert_eq!(transition.rejection(), Some(transition.kind));
            prop_assert_eq!(
                check_transition(transition.from_version, transition.to_version),
                Err(transition.kind)
            );
            match transition.kind {
                InvalidTransitionKind::Backwards => {
                    prop_assert!(transition.to_version < transition.from_version)
                }
                InvalidTransitionKind::Skipped => {
                    prop_assert!(transition.to_version > transition.from_version + 1)
                }
                InvalidTransitionKind::Duplicate => {
                    prop_assert_eq!(transition.to_version, transition.from_version)
                }
            }
        }

        #[test]
        fn generated_populations_stay_within_bounds(
            population in v1_storage_population(8),
        ) {
            prop_assert!(population.len() <= 8);
            for record in &population {
                prop_assert!(record.balance >= 0);
                if let Some(fee_bps) = record.legacy_fee_bps {
                    prop_assert!(fee_bps <= 10_000 || fee_bps == u32::MAX);
                }
                if let Some(label) = record.legacy_label {
                    prop_assert!(label <= 1_000_000_000_000 || label == u64::MAX);
                }
            }
        }

        #[test]
        fn migrations_through_generated_plans_preserve_every_field(
            plan in version_jump_plan(LATEST_SCHEMA_VERSION),
            population in v1_storage_population(6),
        ) {
            prop_assert!(plan.is_valid());
            for record in &population {
                let original = record.clone();
                let (reached, preserved) = apply_plan(&plan, record);
                prop_assert_eq!(reached, plan.target_version());
                prop_assert!(reached <= LATEST_SCHEMA_VERSION);
                prop_assert_eq!(preserved.key, original.key);
                prop_assert_eq!(preserved.balance, original.balance);
                prop_assert_eq!(preserved.legacy_fee_bps, original.legacy_fee_bps);
                prop_assert_eq!(preserved.legacy_label, original.legacy_label);
            }
        }
    }
}
