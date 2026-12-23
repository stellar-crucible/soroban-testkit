//! Protocol-wide invariant checking for multi-step test scenarios (issue #279).
//!
//! DeFi protocols enforce a handful of invariants — solvency, share-price
//! monotonicity, fee bounds, admin non-zero — that must hold after every state
//! transition during tests. [`InvariantRegistry`] collects named checks of type
//! `Fn(&Env) -> Result<(), String>` (or any implementor of the
//! [`Invariant`] trait) tagged with a severity ([`InvariantSeverity::Critical`]
//! or [`InvariantSeverity::Warning`]). [`InvariantRunner`] runs every check on
//! `check_all`, collecting *all* violations instead of stopping at the first
//! panic, and records a per-step pass/fail entry so a long scenario can be
//! audited step by step.
//!
//! ```rust
//! use soroban_sdk::Env;
//! use soroban_testkit_core::invariant_runner::{
//!     InvariantRegistry, InvariantRunner, InvariantSeverity,
//! };
//!
//! let env = Env::default();
//! let mut registry = InvariantRegistry::new();
//! registry.register("solvency", InvariantSeverity::Critical, |_env| Ok(()));
//! registry.register("fee_bound", InvariantSeverity::Warning, |_env| {
//!     Err("fee too high".to_string())
//! });
//!
//! let runner = InvariantRunner::new(registry);
//! let report = runner.check_all(&env, "after deposit");
//! assert!(report.all_hold()); // warning-only does not fail
//! assert_eq!(report.violations.len(), 1);
//! ```

use soroban_sdk::Env;
use std::cell::RefCell;
use std::fmt;
use std::rc::Rc;

/// Severity of an invariant check.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum InvariantSeverity {
    Warning,
    Critical,
}

impl InvariantSeverity {
    pub fn as_str(&self) -> &'static str {
        match self {
            InvariantSeverity::Warning => "warning",
            InvariantSeverity::Critical => "critical",
        }
    }

    pub fn is_critical(&self) -> bool {
        matches!(self, InvariantSeverity::Critical)
    }
}

// Allow callers to pass the crate-level `Severity` as well.
impl From<crate::Severity> for InvariantSeverity {
    fn from(value: crate::Severity) -> Self {
        match value {
            crate::Severity::Critical | crate::Severity::Error => InvariantSeverity::Critical,
            crate::Severity::Warning => InvariantSeverity::Warning,
            crate::Severity::Info => InvariantSeverity::Warning,
        }
    }
}

impl From<InvariantSeverity> for crate::Severity {
    fn from(value: InvariantSeverity) -> Self {
        match value {
            InvariantSeverity::Critical => crate::Severity::Critical,
            InvariantSeverity::Warning => crate::Severity::Warning,
        }
    }
}

/// A named invariant check.
pub trait Invariant {
    fn name(&self) -> &str;
    fn severity(&self) -> InvariantSeverity;
    fn check(&self, env: &Env) -> Result<(), String>;
}

/// Closure-backed invariant.
struct ClosureInvariant<F>
where
    F: Fn(&Env) -> Result<(), String>,
{
    name: String,
    severity: InvariantSeverity,
    check: F,
}

impl<F> Invariant for ClosureInvariant<F>
where
    F: Fn(&Env) -> Result<(), String>,
{
    fn name(&self) -> &str {
        &self.name
    }

    fn severity(&self) -> InvariantSeverity {
        self.severity
    }

    fn check(&self, env: &Env) -> Result<(), String> {
        (self.check)(env)
    }
}

/// One failure produced by `check_all`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InvariantViolation {
    /// Step label passed to `check_all`.
    pub step_label: String,
    /// Alias for `step_label`.
    pub step: String,
    /// Name of the invariant that failed.
    pub name: String,
    /// Alias for `name`.
    pub invariant: String,
    /// Severity of the failed invariant.
    pub severity: InvariantSeverity,
    /// Diagnostic message returned by the check.
    pub message: String,
    /// Alias for `message`.
    pub diagnostic: String,
    /// Alias for `message`.
    pub error: String,
}

impl InvariantViolation {
    pub fn is_critical(&self) -> bool {
        self.severity.is_critical()
    }
}

/// Structured result of evaluating every registered invariant at one step.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InvariantAuditReport {
    /// Step label passed to `check_all`.
    pub step_label: String,
    /// Alias for `step_label`.
    pub step: String,
    /// Every invariant that failed.
    pub violations: Vec<InvariantViolation>,
    /// Alias for `violations`.
    pub failures: Vec<InvariantViolation>,
    /// Alias for `violations`.
    pub findings: Vec<InvariantViolation>,
    /// Total number of invariants evaluated.
    pub total: usize,
    /// Number of invariants that passed.
    pub passed_count: usize,
    /// Number of critical violations.
    pub critical_count: usize,
    /// Number of warning violations.
    pub warning_count: usize,
    /// True when no critical invariant failed (warnings do not fail).
    pub all_hold: bool,
    /// Alias for `all_hold`.
    pub passed: bool,
    /// True only when no invariant failed at all.
    pub clean: bool,
    /// Alias for `clean`.
    pub all_passed: bool,
}

impl InvariantAuditReport {
    pub fn new(
        step_label: impl Into<String>,
        total: usize,
        violations: Vec<InvariantViolation>,
    ) -> Self {
        let step_label = step_label.into();
        let critical_count = violations.iter().filter(|v| v.is_critical()).count();
        let warning_count = violations.len() - critical_count;
        let all_hold = critical_count == 0;
        let clean = violations.is_empty();
        Self {
            step: step_label.clone(),
            step_label: step_label.clone(),
            violations: violations.clone(),
            failures: violations.clone(),
            findings: violations,
            total,
            passed_count: total.saturating_sub(critical_count + warning_count),
            critical_count,
            warning_count,
            all_hold,
            passed: all_hold,
            clean,
            all_passed: clean,
        }
    }

    /// All violations.
    pub fn violations(&self) -> &[InvariantViolation] {
        &self.violations
    }

    /// Alias.
    pub fn failures(&self) -> &[InvariantViolation] {
        &self.failures
    }

    /// Alias.
    pub fn findings_list(&self) -> &[InvariantViolation] {
        &self.findings
    }

    pub fn critical_violations(&self) -> Vec<&InvariantViolation> {
        self.violations.iter().filter(|v| v.is_critical()).collect()
    }

    pub fn warning_violations(&self) -> Vec<&InvariantViolation> {
        self.violations
            .iter()
            .filter(|v| !v.is_critical())
            .collect()
    }

    pub fn has_violations(&self) -> bool {
        !self.violations.is_empty()
    }

    pub fn has_critical_failures(&self) -> bool {
        self.critical_count > 0
    }

    pub fn all_hold(&self) -> bool {
        self.all_hold
    }

    pub fn passed(&self) -> bool {
        self.passed
    }

    pub fn clean(&self) -> bool {
        self.clean
    }

    pub fn all_passed(&self) -> bool {
        self.all_passed
    }

    /// Panic with a formatted summary table when any critical invariant failed.
    #[track_caller]
    pub fn assert_all_hold(&self) {
        if self.critical_count == 0 {
            return;
        }
        panic!("{}", self.summary_table());
    }

    /// Panic when any violation (including warnings) exists.
    #[track_caller]
    pub fn assert_all_passed(&self) {
        if self.violations.is_empty() {
            return;
        }
        panic!("{}", self.summary_table());
    }

    pub fn summary_table(&self) -> String {
        let mut out = String::new();
        out.push_str("INVARIANT AUDIT SUMMARY\n");
        out.push_str(&format!("step: {}\n", self.step_label));
        out.push_str(&format!(
            "total: {}  passed: {}  violations: {}  critical: {}  warnings: {}\n",
            self.total,
            self.passed_count,
            self.violations.len(),
            self.critical_count,
            self.warning_count
        ));
        out.push_str("----------------------------------------------\n");
        out.push_str(&format!(
            "{:<24} {:<10} {}\n",
            "invariant", "severity", "diagnostic"
        ));
        out.push_str("----------------------------------------------\n");
        if self.violations.is_empty() {
            out.push_str("(all invariants hold)\n");
        } else {
            for v in &self.violations {
                out.push_str(&format!(
                    "{:<24} {:<10} {}\n",
                    v.name,
                    v.severity.as_str(),
                    v.message
                ));
            }
        }
        out.push_str("----------------------------------------------\n");
        out.push_str(&format!(
            "result: {}\n",
            if self.all_hold { "PASS" } else { "FAIL" }
        ));
        out
    }
}

impl fmt::Display for InvariantAuditReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.summary_table())
    }
}

/// Per-step pass/fail record retained by the runner.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InvariantStepRecord {
    pub step_label: String,
    pub step: String,
    pub passed: bool,
    pub pass: bool,
    pub failed: bool,
    pub fail: bool,
    pub clean: bool,
    pub all_hold: bool,
    pub all_passed: bool,
    pub violations: usize,
    pub critical_violations: usize,
    pub warning_violations: usize,
    pub messages: Vec<String>,
}

impl InvariantStepRecord {
    pub fn new(report: &InvariantAuditReport) -> Self {
        Self {
            step: report.step_label.clone(),
            step_label: report.step_label.clone(),
            passed: report.all_hold,
            pass: report.all_hold,
            failed: !report.all_hold,
            fail: !report.all_hold,
            clean: report.clean,
            all_hold: report.all_hold,
            all_passed: report.clean,
            violations: report.violations.len(),
            critical_violations: report.critical_count,
            warning_violations: report.warning_count,
            messages: report
                .violations
                .iter()
                .map(|v| v.message.clone())
                .collect(),
        }
    }

    pub fn is_pass(&self) -> bool {
        self.passed
    }

    pub fn is_fail(&self) -> bool {
        self.failed
    }
}

// Type aliases for compatibility.
pub type InvariantStepHistory = InvariantStepRecord;
pub type InvariantStepResult = InvariantStepRecord;
pub type StepHistory = InvariantStepRecord;
pub type StepResult = InvariantStepRecord;
pub type InvariantHistoryEntry = InvariantStepRecord;

/// Registry of named invariants.
#[derive(Clone)]
pub struct InvariantRegistry {
    invariants: Rc<RefCell<Vec<Box<dyn Invariant>>>>,
}

impl Default for InvariantRegistry {
    fn default() -> Self {
        Self {
            invariants: Rc::new(RefCell::new(Vec::new())),
        }
    }
}

impl InvariantRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.invariants.borrow().len()
    }

    pub fn is_empty(&self) -> bool {
        self.invariants.borrow().is_empty()
    }

    /// Register a named closure with a severity tag.
    pub fn register<F, S>(&mut self, name: impl Into<String>, severity: S, check: F) -> &mut Self
    where
        F: Fn(&Env) -> Result<(), String> + 'static,
        S: Into<InvariantSeverity>,
    {
        let name = name.into();
        let severity = severity.into();
        self.invariants
            .borrow_mut()
            .push(Box::new(ClosureInvariant {
                name,
                severity,
                check,
            }));
        self
    }

    /// Alias for `register`.
    pub fn add<F, S>(&mut self, name: impl Into<String>, severity: S, check: F) -> &mut Self
    where
        F: Fn(&Env) -> Result<(), String> + 'static,
        S: Into<InvariantSeverity>,
    {
        self.register(name, severity, check)
    }

    /// Alias.
    pub fn register_fn<F, S>(&mut self, name: impl Into<String>, severity: S, check: F) -> &mut Self
    where
        F: Fn(&Env) -> Result<(), String> + 'static,
        S: Into<InvariantSeverity>,
    {
        self.register(name, severity, check)
    }

    /// Alias.
    pub fn register_closure<F, S>(
        &mut self,
        name: impl Into<String>,
        severity: S,
        check: F,
    ) -> &mut Self
    where
        F: Fn(&Env) -> Result<(), String> + 'static,
        S: Into<InvariantSeverity>,
    {
        self.register(name, severity, check)
    }

    /// Alias.
    pub fn register_check<F, S>(
        &mut self,
        name: impl Into<String>,
        severity: S,
        check: F,
    ) -> &mut Self
    where
        F: Fn(&Env) -> Result<(), String> + 'static,
        S: Into<InvariantSeverity>,
    {
        self.register(name, severity, check)
    }

    /// Register a trait implementor.
    pub fn register_invariant<I>(&mut self, invariant: I) -> &mut Self
    where
        I: Invariant + 'static,
    {
        self.invariants.borrow_mut().push(Box::new(invariant));
        self
    }

    /// Alias.
    pub fn add_invariant<I>(&mut self, invariant: I) -> &mut Self
    where
        I: Invariant + 'static,
    {
        self.register_invariant(invariant)
    }

    /// Convenience: register a critical closure.
    pub fn register_critical<F>(&mut self, name: impl Into<String>, check: F) -> &mut Self
    where
        F: Fn(&Env) -> Result<(), String> + 'static,
    {
        self.register(name, InvariantSeverity::Critical, check)
    }

    /// Convenience: register a warning closure.
    pub fn register_warning<F>(&mut self, name: impl Into<String>, check: F) -> &mut Self
    where
        F: Fn(&Env) -> Result<(), String> + 'static,
    {
        self.register(name, InvariantSeverity::Warning, check)
    }

    /// Builder-style registration returning owned registry.
    pub fn with_invariant<F, S>(mut self, name: impl Into<String>, severity: S, check: F) -> Self
    where
        F: Fn(&Env) -> Result<(), String> + 'static,
        S: Into<InvariantSeverity>,
    {
        self.register(name, severity, check);
        self
    }

    pub fn with_critical<F>(mut self, name: impl Into<String>, check: F) -> Self
    where
        F: Fn(&Env) -> Result<(), String> + 'static,
    {
        self.register_critical(name, check);
        self
    }

    pub fn with_warning<F>(mut self, name: impl Into<String>, check: F) -> Self
    where
        F: Fn(&Env) -> Result<(), String> + 'static,
    {
        self.register_warning(name, check);
        self
    }

    pub fn names(&self) -> Vec<String> {
        self.invariants
            .borrow()
            .iter()
            .map(|i| i.name().to_string())
            .collect()
    }

    /// Convert into a runner.
    pub fn into_runner(self) -> InvariantRunner {
        InvariantRunner::new(self)
    }

    pub fn runner(&self) -> InvariantRunner {
        InvariantRunner::new(self.clone())
    }

    /// Run all invariants now.
    pub fn check_all(&self, env: &Env, step_label: impl Into<String>) -> InvariantAuditReport {
        InvariantRunner::new(self.clone()).check_all(env, step_label)
    }

    pub fn assert_all_hold(&self, env: &Env, step_label: impl Into<String>) {
        let report = self.check_all(env, step_label);
        report.assert_all_hold();
    }
}

/// Runner that executes all registered invariants and tracks history.
pub struct InvariantRunner {
    registry: InvariantRegistry,
    history: RefCell<Vec<InvariantStepRecord>>,
    last_report: RefCell<Option<InvariantAuditReport>>,
}

impl InvariantRunner {
    pub fn new<R>(registry: R) -> Self
    where
        R: Into<InvariantRegistry>,
    {
        Self {
            registry: registry.into(),
            history: RefCell::new(Vec::new()),
            last_report: RefCell::new(None),
        }
    }

    pub fn from_registry<R>(registry: R) -> Self
    where
        R: Into<InvariantRegistry>,
    {
        Self::new(registry)
    }

    pub fn with_registry<R>(registry: R) -> Self
    where
        R: Into<InvariantRegistry>,
    {
        Self::new(registry)
    }

    pub fn registry(&self) -> &InvariantRegistry {
        &self.registry
    }

    pub fn registry_mut(&mut self) -> &mut InvariantRegistry {
        &mut self.registry
    }

    pub fn check_all(&self, env: &Env, step_label: impl Into<String>) -> InvariantAuditReport {
        let step_label = step_label.into();
        let total = self.registry.len();
        let mut violations = Vec::new();
        for inv in self.registry.invariants.borrow().iter() {
            if let Err(msg) = inv.check(env) {
                violations.push(InvariantViolation {
                    step: step_label.clone(),
                    step_label: step_label.clone(),
                    name: inv.name().to_string(),
                    invariant: inv.name().to_string(),
                    severity: inv.severity(),
                    message: msg.clone(),
                    diagnostic: msg.clone(),
                    error: msg,
                });
            }
        }
        let report = InvariantAuditReport::new(step_label.clone(), total, violations);
        self.history
            .borrow_mut()
            .push(InvariantStepRecord::new(&report));
        *self.last_report.borrow_mut() = Some(report.clone());
        report
    }

    pub fn history(&self) -> Vec<InvariantStepRecord> {
        self.history.borrow().clone()
    }

    pub fn step_history(&self) -> Vec<InvariantStepRecord> {
        self.history()
    }

    pub fn steps(&self) -> Vec<InvariantStepRecord> {
        self.history()
    }

    pub fn records(&self) -> Vec<InvariantStepRecord> {
        self.history()
    }

    pub fn history_len(&self) -> usize {
        self.history.borrow().len()
    }

    pub fn clear_history(&self) {
        self.history.borrow_mut().clear();
    }

    pub fn last_report(&self) -> Option<InvariantAuditReport> {
        self.last_report.borrow().clone()
    }

    pub fn assert_all_hold(&self, env: &Env, step_label: impl Into<String>) {
        let report = self.check_all(env, step_label);
        report.assert_all_hold();
    }

    pub fn assert_all_hold_env(&self, env: &Env) {
        self.assert_all_hold(env, "assert_all_hold");
    }

    pub fn assert_all_hold_with(&self, env: &Env, step_label: impl Into<String>) {
        self.assert_all_hold(env, step_label);
    }

    pub fn assert_last_hold(&self) {
        if let Some(report) = self.last_report.borrow().clone() {
            report.assert_all_hold();
        }
    }

    pub fn assert_all_passed(&self, env: &Env, step_label: impl Into<String>) {
        let report = self.check_all(env, step_label);
        report.assert_all_passed();
    }
}

impl From<InvariantRegistry> for InvariantRunner {
    fn from(registry: InvariantRegistry) -> Self {
        Self::new(registry)
    }
}

impl InvariantRegistry {
    pub fn run_all(&self, env: &Env, step_label: impl Into<String>) -> InvariantAuditReport {
        // Build a runner by moving a clone impossible; instead evaluate directly.
        let step_label = step_label.into();
        let total = self.len();
        let mut violations = Vec::new();
        for inv in self.invariants.borrow().iter() {
            if let Err(msg) = inv.check(env) {
                violations.push(InvariantViolation {
                    step: step_label.clone(),
                    step_label: step_label.clone(),
                    name: inv.name().to_string(),
                    invariant: inv.name().to_string(),
                    severity: inv.severity(),
                    message: msg.clone(),
                    diagnostic: msg.clone(),
                    error: msg,
                });
            }
        }
        InvariantAuditReport::new(step_label, total, violations)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use soroban_sdk::Env;

    #[test]
    fn multi_invariant_aggregation() {
        let env = Env::default();
        let mut registry = InvariantRegistry::new();
        registry.register("a", InvariantSeverity::Critical, |_e| {
            Err("fail a".to_string())
        });
        registry.register("b", InvariantSeverity::Critical, |_e| {
            Err("fail b".to_string())
        });
        registry.register("c", InvariantSeverity::Critical, |_e| Ok(()));
        let runner = InvariantRunner::new(registry);
        let report = runner.check_all(&env, "step 1");
        assert_eq!(report.violations.len(), 2);
        assert_eq!(report.critical_count, 2);
        assert!(!report.all_hold());
        assert!(report.summary_table().contains("fail a"));
        assert!(report.summary_table().contains("fail b"));
    }

    #[test]
    fn warning_only_passes() {
        let env = Env::default();
        let mut registry = InvariantRegistry::new();
        registry.register("warn", InvariantSeverity::Warning, |_e| {
            Err("warn".to_string())
        });
        let runner = InvariantRunner::new(registry);
        let report = runner.check_all(&env, "step");
        assert!(report.all_hold());
        assert!(report.passed());
        assert!(!report.clean());
        assert_eq!(report.warning_count, 1);
    }

    #[test]
    fn step_history_tracking() {
        let env = Env::default();
        let mut registry = InvariantRegistry::new();
        registry.register("crit", InvariantSeverity::Critical, |_e| Ok(()));
        let runner = InvariantRunner::new(registry);
        runner.check_all(&env, "step 1");
        runner.check_all(&env, "step 2");
        let history = runner.history();
        assert_eq!(history.len(), 2);
        assert_eq!(history[0].step_label, "step 1");
        assert_eq!(history[1].step_label, "step 2");
        assert!(history[0].passed);
    }

    #[test]
    #[should_panic]
    fn assert_all_hold_panics() {
        let env = Env::default();
        let mut registry = InvariantRegistry::new();
        registry.register("bad", InvariantSeverity::Critical, |_e| {
            Err("boom".to_string())
        });
        let runner = InvariantRunner::new(registry);
        runner.check_all(&env, "step");
        runner.assert_last_hold();
    }

    #[test]
    #[should_panic]
    fn report_assert_all_hold_panics() {
        let env = Env::default();
        let mut registry = InvariantRegistry::new();
        registry.register("bad", InvariantSeverity::Critical, |_e| {
            Err("boom".to_string())
        });
        let runner = InvariantRunner::new(registry);
        let report = runner.check_all(&env, "step");
        report.assert_all_hold();
    }

    #[test]
    #[should_panic]
    fn runner_assert_all_hold_panics() {
        let env = Env::default();
        let mut registry = InvariantRegistry::new();
        registry.register("bad", InvariantSeverity::Critical, |_e| {
            Err("boom".to_string())
        });
        let runner = InvariantRunner::new(registry);
        runner.assert_all_hold(&env, "step");
    }

    #[test]
    fn audit_severity_accepted() {
        let env = Env::default();
        let mut registry = InvariantRegistry::new();
        registry.register("x", crate::Severity::Critical, |_e| Ok(()));
        let runner = InvariantRunner::new(registry);
        let report = runner.check_all(&env, "s");
        assert!(report.all_hold());
    }

    #[test]
    fn trait_registration() {
        struct Inv;
        impl Invariant for Inv {
            fn name(&self) -> &str {
                "traitinv"
            }
            fn severity(&self) -> InvariantSeverity {
                InvariantSeverity::Warning
            }
            fn check(&self, _env: &Env) -> Result<(), String> {
                Err("w".to_string())
            }
        }
        let env = Env::default();
        let mut registry = InvariantRegistry::new();
        registry.register_invariant(Inv);
        let runner = InvariantRunner::new(registry);
        let report = runner.check_all(&env, "s");
        assert_eq!(report.warning_count, 1);
    }
}
