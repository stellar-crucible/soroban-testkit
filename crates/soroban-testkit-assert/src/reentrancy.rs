//! Reentrancy assertions with numbered execution traces.
//!
//! [`assert_no_reentrancy_violation!`] wraps
//! [`ReentrancyGuardAuditor`] / [`ReentrancyReport`] from
//! `soroban-testkit-core` and renders a numbered chronological trace that
//! highlights the exact external call or reentry step when a violation exists.
//!
//! [`assert_reentrancy_blocked!`] is the negative security test: it passes only
//! when the guard audit is clean, the attack was rejected, and state is
//! unchanged.

use std::fmt;

use soroban_testkit_core::{ReentrancyGuardAuditor, ReentrancyReport, ReentrancyViolation};

/// Accept either an audited report or an un-audited guard auditor.
pub trait ReentrancyAuditSource {
    /// Build the report to assert on.
    fn reentrancy_report(&self) -> ReentrancyReport;
}

impl ReentrancyAuditSource for ReentrancyReport {
    fn reentrancy_report(&self) -> ReentrancyReport {
        self.clone()
    }
}

impl ReentrancyAuditSource for ReentrancyGuardAuditor {
    fn reentrancy_report(&self) -> ReentrancyReport {
        self.audit()
    }
}

impl ReentrancyAuditSource for &ReentrancyReport {
    fn reentrancy_report(&self) -> ReentrancyReport {
        (*self).clone()
    }
}

impl ReentrancyAuditSource for &ReentrancyGuardAuditor {
    fn reentrancy_report(&self) -> ReentrancyReport {
        (*self).audit()
    }
}

/// Structured failure from a reentrancy assertion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReentrancyAssertFailure {
    /// Short failure reason.
    pub reason: String,
    /// Numbered execution trace with highlighted violations.
    pub trace: String,
}

impl fmt::Display for ReentrancyAssertFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}\n{}", self.reason, self.trace)
    }
}

/// Render a numbered chronological trace, highlighting violation steps.
pub fn render_numbered_trace(report: &ReentrancyReport) -> String {
    let mut out = String::new();
    out.push_str("=== REENTRANCY EXECUTION TRACE ===\n");
    for step in report.timeline_steps() {
        let marker = if step.violation.is_some() {
            ">>> VIOLATION"
        } else {
            "ok"
        };
        out.push_str(&format!(
            "{:>3}. [depth {}] contract={} lock={} action={} [{}]\n",
            step.step,
            step.depth,
            step.contract,
            step.lock_state
                .map(|state| state.to_string())
                .unwrap_or_else(|| "-".to_string()),
            step.action_desc,
            marker
        ));
        if let Some(note) = &step.violation {
            out.push_str(&format!("     !! {note}\n"));
        }
    }
    if let Some(violation) = report.violations().first() {
        out.push_str(&format!(
            "First violation at step: {}\n",
            violation_step(violation).map_or_else(|| "unknown".to_string(), |s| s.to_string())
        ));
    }
    out
}

fn violation_step(violation: &ReentrancyViolation) -> Option<usize> {
    match &violation.kind {
        soroban_testkit_core::ReentrancyViolationKind::UninitializedLock { step, .. }
        | soroban_testkit_core::ReentrancyViolationKind::UnlockedExternalCall { step, .. }
        | soroban_testkit_core::ReentrancyViolationKind::PrematureRelease { step, .. }
        | soroban_testkit_core::ReentrancyViolationKind::DanglingLockOnExit { step, .. }
        | soroban_testkit_core::ReentrancyViolationKind::ReentrancyAttempt { step, .. } => {
            Some(*step)
        }
    }
}

fn render_violations(report: &ReentrancyReport) -> String {
    let mut out = String::new();
    for (index, violation) in report.violations().iter().enumerate() {
        out.push_str(&format!(
            "  {}. [step {}] {}: {}\n",
            index + 1,
            violation_step(violation).map_or_else(|| "?".to_string(), |s| s.to_string()),
            violation.kind,
            violation.description
        ));
    }
    out
}

/// Check that a report has no reentrancy violations without panicking.
pub fn check_no_reentrancy_violation(
    report: &ReentrancyReport,
) -> Result<(), ReentrancyAssertFailure> {
    if report.is_safe() {
        return Ok(());
    }
    let trace = format!(
        "{}\nviolations:\n{}",
        render_numbered_trace(report),
        render_violations(report)
    );
    Err(ReentrancyAssertFailure {
        reason: format!(
            "reentrancy violation detected ({} violation(s))",
            report.violations().len()
        ),
        trace,
    })
}

/// Panic with a numbered violation trace when the report is unsafe.
#[track_caller]
pub fn assert_no_violation_report(report: &ReentrancyReport) {
    if let Err(failure) = check_no_reentrancy_violation(report) {
        panic!("{failure}");
    }
}

/// Check that a negative reentrancy test truly blocked the attack.
///
/// Passes only when the guard report is safe, `reentry_rejected` is true, and
/// `state_unchanged` is true (zero state corruption).
pub fn check_reentrancy_blocked(
    report: &ReentrancyReport,
    reentry_rejected: bool,
    state_unchanged: bool,
) -> Result<(), ReentrancyAssertFailure> {
    let trace = render_numbered_trace(report);
    if report.has_violations() {
        let mut full_trace = format!("{trace}\nviolations:\n{}", render_violations(report));
        if full_trace.is_empty() {
            full_trace = trace;
        }
        return Err(ReentrancyAssertFailure {
            reason: "reentrancy was NOT blocked: guard audit found violations".to_string(),
            trace: full_trace,
        });
    }
    if !reentry_rejected {
        return Err(ReentrancyAssertFailure {
            reason: "reentrancy was NOT blocked: attack was not rejected".to_string(),
            trace,
        });
    }
    if !state_unchanged {
        return Err(ReentrancyAssertFailure {
            reason: "reentrancy rejection left state corrupted".to_string(),
            trace,
        });
    }
    Ok(())
}

/// Panic with trace when a negative reentrancy test did not block the attack.
#[track_caller]
pub fn assert_reentrancy_blocked_report(
    report: &ReentrancyReport,
    reentry_rejected: bool,
    state_unchanged: bool,
) {
    if let Err(failure) = check_reentrancy_blocked(report, reentry_rejected, state_unchanged) {
        panic!("{failure}");
    }
}

/// Assert that a recorded timeline has no reentrancy violations.
///
/// Accepts a [`ReentrancyGuardAuditor`] or [`ReentrancyReport`].
#[macro_export]
macro_rules! assert_no_reentrancy_violation {
    ($audit:expr $(,)?) => {{
        let __report = $crate::reentrancy::ReentrancyAuditSource::reentrancy_report(&$audit);
        $crate::reentrancy::assert_no_violation_report(&__report);
    }};
}

/// Assert that a negative reentrancy test blocked the attack cleanly.
///
/// `rejected = true` proves the attack call was rejected; `state_unchanged`
/// should be the result of comparing state before and after the attack.
#[macro_export]
macro_rules! assert_reentrancy_blocked {
    ($audit:expr, rejected = $rejected:expr, state_unchanged = $unchanged:expr $(,)?) => {{
        let __report = $crate::reentrancy::ReentrancyAuditSource::reentrancy_report(&$audit);
        $crate::reentrancy::assert_reentrancy_blocked_report(&__report, $rejected, $unchanged);
    }};
}

#[cfg(test)]
mod tests {
    use super::*;
    use soroban_testkit_core::LockState;

    fn clean_auditor() -> ReentrancyGuardAuditor {
        let mut auditor = ReentrancyGuardAuditor::new();
        auditor
            .enter_frame("CVAULT", "withdraw")
            .set_lock("CVAULT", LockState::Locked)
            .external_call("CVAULT", "CTOKEN", "transfer")
            .enter_frame("CTOKEN", "transfer")
            .exit_frame("CTOKEN", "transfer")
            .set_lock("CVAULT", LockState::Unlocked)
            .exit_frame("CVAULT", "withdraw");
        auditor
    }

    fn violated_auditor() -> ReentrancyGuardAuditor {
        let mut auditor = ReentrancyGuardAuditor::new();
        auditor
            .enter_frame("CVAULT", "withdraw")
            .external_call("CVAULT", "CTOKEN", "transfer")
            .enter_frame("CTOKEN", "transfer")
            .exit_frame("CTOKEN", "transfer")
            .set_lock("CVAULT", LockState::Locked)
            .set_lock("CVAULT", LockState::Unlocked)
            .exit_frame("CVAULT", "withdraw");
        auditor
    }

    #[test]
    fn clean_cei_timeline_passes() {
        let auditor = clean_auditor();
        assert_no_reentrancy_violation!(auditor);

        let report = auditor.audit();
        assert_no_reentrancy_violation!(report);
    }

    #[test]
    #[should_panic(expected = "reentrancy violation detected")]
    fn violated_timeline_fails_with_trace() {
        let auditor = violated_auditor();
        let report = auditor.audit();
        let failure = check_no_reentrancy_violation(&report).expect_err("must fail");
        let text = failure.to_string();
        assert!(text.contains("EXECUTION TRACE"));
        assert!(text.contains(">>> VIOLATION"));
        assert!(text.contains("ExternalCall -> CTOKEN::transfer"));
        assert!(text.contains("First violation at step"));
        assert_no_reentrancy_violation!(report);
    }

    #[test]
    fn blocked_reentrancy_passes_when_rejected_and_state_unchanged() {
        let auditor = clean_auditor();
        assert_reentrancy_blocked!(auditor, rejected = true, state_unchanged = true);
    }

    #[test]
    #[should_panic(expected = "attack was not rejected")]
    fn blocked_assertion_fails_when_attack_not_rejected() {
        let auditor = clean_auditor();
        assert_reentrancy_blocked!(auditor, rejected = false, state_unchanged = true);
    }

    #[test]
    #[should_panic(expected = "state corrupted")]
    fn blocked_assertion_fails_on_state_corruption() {
        let auditor = clean_auditor();
        assert_reentrancy_blocked!(auditor, rejected = true, state_unchanged = false);
    }

    #[test]
    #[should_panic(expected = "reentrancy was NOT blocked")]
    fn blocked_assertion_fails_when_audit_has_violation() {
        let auditor = violated_auditor();
        assert_reentrancy_blocked!(auditor, rejected = true, state_unchanged = true);
    }
}
