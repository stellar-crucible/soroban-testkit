//! Temporal boundary assertions for deadlines (issue #318).
//!
//! Timelocks, auctions, vesting cliffs and oracle staleness checks fail at the
//! exact boundary when a contract uses `<` instead of `<=` (or the reverse).
//! [`DeadlineBoundaryTester`] evaluates a caller-supplied action at
//! `deadline - 1`, `deadline` and `deadline + 1` and reports the exact
//! timestamp or ledger sequence where the behaviour inverted.
//!
//! Both ledger timestamps and ledger sequences are supported, and both
//! inclusive (`<= deadline` is allowed) and exclusive (`< deadline` is allowed)
//! specifications can be declared. [`assert_deadline_enforced!`] is the macro
//! form.

use std::fmt;
use std::panic::{self, AssertUnwindSafe};

use soroban_sdk::testutils::Ledger as _;
use soroban_sdk::Env;

/// Which ledger clock the deadline is measured on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeadlineKind {
    /// Ledger close timestamp (`env.ledger().timestamp()`).
    Timestamp,
    /// Ledger sequence number (`env.ledger().sequence()`).
    Sequence,
}

impl DeadlineKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            DeadlineKind::Timestamp => "timestamp",
            DeadlineKind::Sequence => "sequence",
        }
    }
}

/// Whether an action is allowed on the deadline itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeadlineSemantics {
    /// The deadline is included: `< deadline` and `== deadline` succeed, only
    /// values after the deadline are rejected.
    Inclusive,
    /// The deadline is excluded: only values strictly before the deadline
    /// succeed.
    Exclusive,
}

impl DeadlineSemantics {
    pub fn as_str(&self) -> &'static str {
        match self {
            DeadlineSemantics::Inclusive => "inclusive (<= deadline succeeds)",
            DeadlineSemantics::Exclusive => "exclusive (< deadline succeeds)",
        }
    }

    /// Whether the action should succeed at `offset` steps from the deadline.
    pub fn allows_offset(&self, offset: i8) -> bool {
        matches!(
            (self, offset),
            (_, ..=-1) | (DeadlineSemantics::Inclusive, 0)
        )
    }
}

/// One boundary probe where the action disagreed with the specification.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeadlineBoundaryViolation {
    pub kind: DeadlineKind,
    pub semantics: DeadlineSemantics,
    pub deadline: u64,
    /// The exact ledger timestamp or sequence that was set for this probe.
    pub evaluated_value: u64,
    /// Short label such as `deadline`, `deadline - 1` or `deadline + 1`.
    pub boundary: &'static str,
    /// Whether the specification says the action must succeed.
    pub expected_allowed: bool,
    /// Whether the action actually succeeded.
    pub observed_allowed: bool,
}

impl fmt::Display for DeadlineBoundaryViolation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} boundary {} (deadline {} at {} {}): expected action to {}, observed it {}",
            self.kind.as_str(),
            self.boundary,
            self.deadline,
            self.kind.as_str(),
            self.evaluated_value,
            if self.expected_allowed {
                "succeed"
            } else {
                "be rejected"
            },
            if self.observed_allowed {
                "succeed"
            } else {
                "be rejected"
            }
        )
    }
}

/// Every boundary mismatch found by one [`DeadlineBoundaryTester::check`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeadlineReport {
    pub kind: DeadlineKind,
    pub semantics: DeadlineSemantics,
    pub deadline: u64,
    pub violations: Vec<DeadlineBoundaryViolation>,
}

impl DeadlineReport {
    pub fn is_ok(&self) -> bool {
        self.violations.is_empty()
    }

    /// Render the failure report shown when an assertion panics.
    pub fn diagnostic(&self) -> String {
        let mut out = format!(
            "assert_deadline_enforced! failed: contract behaviour inverted at the deadline boundary\n  deadline: {} {}\n  semantics: {}\n  mismatches: {}\n",
            self.kind.as_str(),
            self.deadline,
            self.semantics.as_str(),
            self.violations.len()
        );
        for violation in &self.violations {
            out.push_str("  - ");
            out.push_str(&violation.to_string());
            out.push('\n');
        }
        out
    }
}

impl fmt::Display for DeadlineReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.diagnostic())
    }
}

/// Restores the ledger timestamp and sequence when dropped.
struct LedgerRestore {
    envelope: Env,
    timestamp: u64,
    sequence: u32,
}

impl LedgerRestore {
    fn capture(env: &Env) -> Self {
        Self {
            envelope: env.clone(),
            timestamp: env.ledger().timestamp(),
            sequence: env.ledger().sequence(),
        }
    }
}

impl Drop for LedgerRestore {
    fn drop(&mut self) {
        let timestamp = self.timestamp;
        let sequence = self.sequence;
        self.envelope.ledger().with_mut(|ledger| {
            ledger.timestamp = timestamp;
            ledger.sequence_number = sequence;
        });
    }
}

/// Tests a deadline specification at `deadline - 1`, `deadline` and
/// `deadline + 1`.
#[derive(Clone)]
pub struct DeadlineBoundaryTester<'a> {
    env: &'a Env,
    kind: DeadlineKind,
    deadline: u64,
    semantics: DeadlineSemantics,
}

impl fmt::Debug for DeadlineBoundaryTester<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DeadlineBoundaryTester")
            .field("kind", &self.kind)
            .field("deadline", &self.deadline)
            .field("semantics", &self.semantics)
            .finish()
    }
}

impl<'a> DeadlineBoundaryTester<'a> {
    /// Create a tester for a ledger timestamp deadline. Defaults to inclusive
    /// semantics.
    pub fn timestamp(env: &'a Env, deadline: u64) -> Self {
        Self {
            env,
            kind: DeadlineKind::Timestamp,
            deadline,
            semantics: DeadlineSemantics::Inclusive,
        }
    }

    /// Create a tester for a ledger sequence deadline. Defaults to inclusive
    /// semantics.
    pub fn sequence(env: &'a Env, deadline: u64) -> Self {
        Self {
            env,
            kind: DeadlineKind::Sequence,
            deadline,
            semantics: DeadlineSemantics::Inclusive,
        }
    }

    /// Require the action to succeed on the deadline itself (`<= deadline`).
    pub fn inclusive(mut self) -> Self {
        self.semantics = DeadlineSemantics::Inclusive;
        self
    }

    /// Require the action to fail on the deadline itself (`< deadline`).
    pub fn exclusive(mut self) -> Self {
        self.semantics = DeadlineSemantics::Exclusive;
        self
    }

    /// Set the deadline semantics explicitly.
    pub fn semantics(mut self, semantics: DeadlineSemantics) -> Self {
        self.semantics = semantics;
        self
    }

    /// The `(offset, boundary_label, value)` probes this tester evaluates.
    pub fn probes(&self) -> Vec<(i8, &'static str, u64)> {
        let mut probes = Vec::with_capacity(3);
        if let Some(before) = self.deadline.checked_sub(1) {
            probes.push((-1, "deadline - 1", before));
        }
        probes.push((0, "deadline", self.deadline));
        probes.push((1, "deadline + 1", self.deadline.saturating_add(1)));
        probes
    }

    fn set_clock(&self, value: u64) {
        match self.kind {
            DeadlineKind::Timestamp => {
                self.env
                    .ledger()
                    .with_mut(|ledger| ledger.timestamp = value);
            }
            DeadlineKind::Sequence => {
                let sequence = value.min(u64::from(u32::MAX)) as u32;
                self.env
                    .ledger()
                    .with_mut(|ledger| ledger.sequence_number = sequence);
            }
        }
    }

    /// Evaluate `action` at each boundary and return every mismatch.
    ///
    /// `action` returns `true` when the contract accepts the operation and
    /// `false` when it rejects it. A panic from `action` counts as a
    /// rejection, so closures that call a panicking contract client work too.
    pub fn check(&self, mut action: impl FnMut(&Env) -> bool) -> DeadlineReport {
        let _restore = LedgerRestore::capture(self.env);
        let mut violations = Vec::new();
        for (offset, boundary, value) in self.probes() {
            self.set_clock(value);
            let observed_allowed: bool =
                panic::catch_unwind(AssertUnwindSafe(|| action(self.env))).unwrap_or_default();
            let expected_allowed = self.semantics.allows_offset(offset);
            if observed_allowed != expected_allowed {
                violations.push(DeadlineBoundaryViolation {
                    kind: self.kind,
                    semantics: self.semantics,
                    deadline: self.deadline,
                    evaluated_value: value,
                    boundary,
                    expected_allowed,
                    observed_allowed,
                });
            }
        }
        DeadlineReport {
            kind: self.kind,
            semantics: self.semantics,
            deadline: self.deadline,
            violations,
        }
    }

    /// Panic with every boundary mismatch when the contract disagrees with the
    /// specification.
    #[track_caller]
    pub fn assert_enforced(&self, action: impl FnMut(&Env) -> bool) {
        let report = self.check(action);
        if !report.is_ok() {
            panic!("{}", report.diagnostic());
        }
    }
}

/// Assert that an action obeys a deadline at `deadline - 1`, `deadline` and
/// `deadline + 1`.
///
/// Forms:
///
/// - `assert_deadline_enforced!(env, timestamp, deadline, inclusive, |env| ...)`
/// - `assert_deadline_enforced!(env, sequence, deadline, exclusive, |env| ...)`
/// - `assert_deadline_enforced!(tester, |env| ...)`
/// - `assert_deadline_enforced!(tester, || ...)` for an action that captures
///   `env` instead of taking it.
///
/// The action returns `true` when accepted. A panic counts as rejection.
#[macro_export]
macro_rules! assert_deadline_enforced {
    ($env:expr, timestamp, $deadline:expr, $semantics:ident, $action:expr $(,)?) => {{
        let __tester = $crate::temporal::DeadlineBoundaryTester::timestamp(&$env, $deadline as u64);
        let __tester = $crate::__deadline_apply_semantics!(__tester, $semantics);
        __tester.assert_enforced($action)
    }};
    ($env:expr, sequence, $deadline:expr, $semantics:ident, $action:expr $(,)?) => {{
        let __tester = $crate::temporal::DeadlineBoundaryTester::sequence(&$env, $deadline as u64);
        let __tester = $crate::__deadline_apply_semantics!(__tester, $semantics);
        __tester.assert_enforced($action)
    }};
    ($tester:expr, |$env_arg:ident| $body:expr $(,)?) => {{
        $tester.assert_enforced(|$env_arg| $body)
    }};
    ($tester:expr, || $body:expr $(,)?) => {{
        $tester.assert_enforced(|_env| $body)
    }};
}

#[doc(hidden)]
#[macro_export]
macro_rules! __deadline_apply_semantics {
    ($tester:expr, inclusive) => {
        $tester.inclusive()
    };
    ($tester:expr, exclusive) => {
        $tester.exclusive()
    };
    ($tester:expr, $other:ident) => {
        compile_error!(concat!(
            "assert_deadline_enforced!: expected `inclusive` or `exclusive`, got `",
            stringify!($other),
            "`"
        ))
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEADLINE: u64 = 1_000;

    #[test]
    fn inclusive_spec_passes_at_and_before_the_deadline() {
        let env = Env::default();
        let tester = DeadlineBoundaryTester::timestamp(&env, DEADLINE).inclusive();
        let report = tester.check(|env| env.ledger().timestamp() <= DEADLINE);
        assert!(report.is_ok(), "{report}");
    }

    #[test]
    fn exclusive_spec_passes_strictly_before_the_deadline() {
        let env = Env::default();
        let tester = DeadlineBoundaryTester::timestamp(&env, DEADLINE).exclusive();
        let report = tester.check(|env| env.ledger().timestamp() < DEADLINE);
        assert!(report.is_ok(), "{report}");
    }

    #[test]
    fn buggy_off_by_one_inclusive_contract_reports_exact_deadline() {
        let env = Env::default();
        let tester = DeadlineBoundaryTester::timestamp(&env, DEADLINE).inclusive();
        let report = tester.check(|env| env.ledger().timestamp() < DEADLINE);
        assert_eq!(report.violations.len(), 1);
        let violation = &report.violations[0];
        assert_eq!(violation.boundary, "deadline");
        assert_eq!(violation.evaluated_value, DEADLINE);
        assert_eq!(violation.kind, DeadlineKind::Timestamp);
        assert!(violation.expected_allowed);
        assert!(!violation.observed_allowed);
        let text = report.diagnostic();
        assert!(text.contains("deadline 1000"), "{text}");
        assert!(text.contains("timestamp 1000"), "{text}");
    }

    #[test]
    fn buggy_off_by_one_exclusive_contract_reports_exact_deadline() {
        let env = Env::default();
        let tester = DeadlineBoundaryTester::sequence(&env, DEADLINE).exclusive();
        let buggy = DeadlineBoundaryTester::sequence(&env, DEADLINE).exclusive();
        let report = buggy.check(|env| env.ledger().sequence() as u64 <= DEADLINE);
        // The buggy `<=` contract allows the deadline, which an exclusive spec
        // rejects. It also rejects nothing after the deadline, so there is one
        // mismatch at the deadline itself.
        assert_eq!(report.violations.len(), 1);
        assert_eq!(report.violations[0].boundary, "deadline");
        assert_eq!(report.violations[0].evaluated_value, DEADLINE);
        assert!(!report.violations[0].expected_allowed);
        assert!(report.violations[0].observed_allowed);
        assert_eq!(tester.kind, DeadlineKind::Sequence);
    }

    #[test]
    fn sequence_deadline_checks_sequence_boundaries_and_restores_clock() {
        let env = Env::default();
        env.ledger().with_mut(|ledger| {
            ledger.timestamp = 42;
            ledger.sequence_number = 7;
        });
        let tester = DeadlineBoundaryTester::sequence(&env, DEADLINE).inclusive();
        let report = tester.check(|env| env.ledger().sequence() as u64 <= DEADLINE);
        assert!(report.is_ok(), "{report}");
        assert_eq!(env.ledger().timestamp(), 42);
        assert_eq!(env.ledger().sequence(), 7);
    }

    #[test]
    fn timestamp_deadline_checks_timestamp_boundaries_and_restores_clock() {
        let env = Env::default();
        env.ledger().with_mut(|ledger| {
            ledger.timestamp = 42;
            ledger.sequence_number = 7;
        });
        let tester = DeadlineBoundaryTester::timestamp(&env, DEADLINE).inclusive();
        let report = tester.check(|env| env.ledger().timestamp() <= DEADLINE);
        assert!(report.is_ok(), "{report}");
        assert_eq!(env.ledger().timestamp(), 42);
        assert_eq!(env.ledger().sequence(), 7);
    }

    #[test]
    fn checks_deadline_minus_one_deadline_and_plus_one() {
        let env = Env::default();
        let tester = DeadlineBoundaryTester::timestamp(&env, DEADLINE).inclusive();
        let probes: Vec<u64> = tester.probes().iter().map(|(_, _, value)| *value).collect();
        assert_eq!(probes, vec![999, 1_000, 1_001]);
    }

    #[test]
    fn panic_in_action_counts_as_rejection() {
        let env = Env::default();
        let tester = DeadlineBoundaryTester::timestamp(&env, DEADLINE).inclusive();
        let report = tester.check(|env| {
            if env.ledger().timestamp() <= DEADLINE {
                true
            } else {
                panic!("deadline passed")
            }
        });
        assert!(report.is_ok(), "{report}");
    }

    #[test]
    fn deadline_zero_has_no_negative_probe() {
        let env = Env::default();
        let tester = DeadlineBoundaryTester::timestamp(&env, 0).inclusive();
        let values: Vec<u64> = tester.probes().iter().map(|(_, _, v)| *v).collect();
        assert_eq!(values, vec![0, 1]);
        assert!(tester.check(|env| env.ledger().timestamp() == 0).is_ok());
    }

    #[test]
    #[should_panic(expected = "assert_deadline_enforced! failed")]
    fn macro_reports_buggy_inclusive_contract() {
        let env = Env::default();
        assert_deadline_enforced!(env, timestamp, DEADLINE, inclusive, |env| {
            env.ledger().timestamp() < DEADLINE
        });
    }

    #[test]
    fn macro_passes_valid_inclusive_and_exclusive_contracts() {
        let env = Env::default();
        assert_deadline_enforced!(env, timestamp, DEADLINE, inclusive, |env| {
            env.ledger().timestamp() <= DEADLINE
        });
        assert_deadline_enforced!(env, sequence, DEADLINE, exclusive, |env| {
            (env.ledger().sequence() as u64) < DEADLINE
        });
    }

    #[test]
    fn macro_accepts_capturing_zero_argument_closure() {
        let env = Env::default();
        let tester = DeadlineBoundaryTester::timestamp(&env, DEADLINE).inclusive();
        assert_deadline_enforced!(tester, || { env.ledger().timestamp() <= DEADLINE });
    }
}
