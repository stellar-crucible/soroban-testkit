//! Arithmetic rounding-drift auditing across repeated contract operations.
//!
//! Individual 1-stroop rounding errors can compound over hundreds of deposits,
//! withdrawals, or swaps. [`RoundingDriftAuditor`] compares each observed
//! integer contract output against an exact rational reference, records the
//! signed rounding error, and tracks cumulative drift.
//!
//! Rounding that consistently favors the protocol (for example floor rounding
//! of a division) is conservative and safe. Rounding that favors the user (for
//! example ceiling rounding) drains value over time and fails the audit when
//! the user-favorable drift exceeds the configured tolerance.

use std::fmt;

/// Exact rational value used for reference math and cumulative drift.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DriftFraction {
    /// Signed numerator.
    pub numerator: i128,
    /// Positive denominator.
    pub denominator: i128,
}

impl DriftFraction {
    /// Create a normalized fraction.
    ///
    /// # Panics
    ///
    /// Panics when `denominator` is zero.
    pub fn new(numerator: i128, denominator: i128) -> Self {
        assert!(
            denominator != 0,
            "drift fraction denominator must not be zero"
        );
        let (mut numerator, mut denominator) = if denominator < 0 {
            (-numerator, -denominator)
        } else {
            (numerator, denominator)
        };
        let divisor = gcd(numerator.abs(), denominator);
        if divisor > 1 {
            numerator /= divisor;
            denominator /= divisor;
        }
        Self {
            numerator,
            denominator,
        }
    }

    /// The zero fraction.
    pub fn zero() -> Self {
        Self {
            numerator: 0,
            denominator: 1,
        }
    }

    /// True when the fraction equals zero.
    pub fn is_zero(&self) -> bool {
        self.numerator == 0
    }

    /// True when the fraction is greater than zero.
    pub fn is_positive(&self) -> bool {
        self.numerator > 0
    }

    /// True when the fraction is less than zero.
    pub fn is_negative(&self) -> bool {
        self.numerator < 0
    }

    /// Absolute value of the fraction.
    pub fn abs(&self) -> Self {
        Self {
            numerator: self.numerator.abs(),
            denominator: self.denominator,
        }
    }

    /// Add two fractions with reduction.
    pub fn add(&self, other: &Self) -> Self {
        let numerator = self
            .numerator
            .saturating_mul(other.denominator)
            .saturating_add(other.numerator.saturating_mul(self.denominator));
        let denominator = self.denominator.saturating_mul(other.denominator);
        Self::new(numerator, denominator)
    }

    /// True when this fraction is strictly greater than an integer value.
    pub fn greater_than_integer(&self, value: i128) -> bool {
        self.numerator > value.saturating_mul(self.denominator)
    }

    /// True when this fraction is strictly greater than another fraction.
    pub fn greater_than(&self, other: &Self) -> bool {
        self.numerator.saturating_mul(other.denominator)
            > other.numerator.saturating_mul(self.denominator)
    }
}

impl Default for DriftFraction {
    fn default() -> Self {
        Self::zero()
    }
}

impl fmt::Display for DriftFraction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.denominator == 1 {
            write!(f, "{}", self.numerator)
        } else {
            write!(f, "{}/{}", self.numerator, self.denominator)
        }
    }
}

fn gcd(mut a: i128, mut b: i128) -> i128 {
    while b != 0 {
        let remainder = a % b;
        a = b;
        b = remainder;
    }
    if a == 0 {
        1
    } else {
        a
    }
}

/// Direction of rounding across the observed operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoundingVerdict {
    /// Every observed output matched the exact reference.
    Exact,
    /// Rounding only favored the protocol (safe / conservative).
    ProtocolFavoring,
    /// Rounding only favored the user (exploitable drain).
    UserFavoring,
    /// Rounding occurred in both directions across steps.
    Mixed,
}

impl RoundingVerdict {
    /// Human-readable label.
    pub fn as_str(&self) -> &'static str {
        match self {
            RoundingVerdict::Exact => "exact",
            RoundingVerdict::ProtocolFavoring => "protocol-favoring (safe)",
            RoundingVerdict::UserFavoring => "user-favoring (exploitable)",
            RoundingVerdict::Mixed => "mixed",
        }
    }
}

impl fmt::Display for RoundingVerdict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One recorded operation and its signed rounding error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriftStep {
    /// 1-based operation index.
    pub step: usize,
    /// Caller-provided operation label.
    pub label: String,
    /// Observed integer contract output.
    pub observed: i128,
    /// Reference numerator.
    pub reference_numerator: i128,
    /// Reference denominator.
    pub reference_denominator: i128,
    /// Signed error `observed - reference` as an exact fraction.
    pub signed_error: DriftFraction,
    /// Cumulative signed drift after this step.
    pub cumulative_drift: DriftFraction,
}

/// Structured report from [`RoundingDriftAuditor`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoundingDriftReport {
    /// All recorded steps.
    pub steps: Vec<DriftStep>,
    /// Net signed cumulative drift.
    pub cumulative_drift: DriftFraction,
    /// Sum of positive (user-favorable) step errors.
    pub user_favorable_drift: DriftFraction,
    /// Sum of negative (protocol-favorable) step errors.
    pub protocol_favorable_drift: DriftFraction,
    /// Largest absolute single-step deviation.
    pub max_single_step_deviation: DriftFraction,
    /// Rounding direction verdict.
    pub verdict: RoundingVerdict,
    /// Configured tolerance for user-favorable cumulative drift.
    pub tolerance: i128,
    /// True when user-favorable drift is within tolerance.
    pub within_tolerance: bool,
}

impl RoundingDriftReport {
    /// True when the audit did not exceed tolerance.
    pub fn is_within_tolerance(&self) -> bool {
        self.within_tolerance
    }

    /// Render the structured drift table.
    pub fn to_text(&self) -> String {
        let mut out = String::new();
        out.push_str("ROUNDING DRIFT AUDIT\n");
        out.push_str(&format!(
            "operations={} verdict={} cumulative={} user_favorable={} protocol_favorable={} max_step={} tolerance={}\n",
            self.steps.len(),
            self.verdict,
            self.cumulative_drift,
            self.user_favorable_drift,
            self.protocol_favorable_drift,
            self.max_single_step_deviation,
            self.tolerance
        ));
        out.push_str(&format!(
            "{:<5} | {:<22} | {:>16} | {:>10} | {:>14} | {:>14}\n",
            "Step", "Label", "Observed", "Reference", "SignedError", "Cumulative"
        ));
        out.push_str("------+------------------------+------------------+------------+----------------+---------------\n");
        for step in &self.steps {
            out.push_str(&format!(
                "{:<5} | {:<22} | {:>16} | {:>10} | {:>14} | {:>14}\n",
                step.step,
                step.label,
                step.observed,
                format!(
                    "{}/{}",
                    step.reference_numerator, step.reference_denominator
                ),
                step.signed_error,
                step.cumulative_drift
            ));
        }
        out.push_str(&format!(
            "Result: {}\n",
            if self.within_tolerance {
                "PASS"
            } else {
                "FAIL — user-favorable cumulative drift exceeds tolerance"
            }
        ));
        out
    }
}

/// Audits arithmetic rounding errors across repeated contract operations.
#[derive(Debug, Clone, Default)]
pub struct RoundingDriftAuditor {
    steps: Vec<DriftStep>,
    tolerance: i128,
    cumulative: DriftFraction,
    user_favorable: DriftFraction,
    protocol_favorable: DriftFraction,
    max_deviation: DriftFraction,
}

impl RoundingDriftAuditor {
    /// Create an auditor with zero tolerance.
    pub fn new() -> Self {
        Self::default()
    }

    /// Set the allowed user-favorable cumulative drift, in whole units.
    pub fn with_tolerance(mut self, tolerance: i128) -> Self {
        self.tolerance = tolerance.max(0);
        self
    }

    /// Record one operation output against a rational reference `num / den`.
    ///
    /// # Panics
    ///
    /// Panics when `reference_denominator` is zero.
    pub fn record(
        &mut self,
        label: impl Into<String>,
        observed: i128,
        reference_numerator: i128,
        reference_denominator: i128,
    ) -> &mut Self {
        assert!(
            reference_denominator != 0,
            "reference denominator must not be zero"
        );
        let error = DriftFraction::new(
            observed
                .saturating_mul(reference_denominator)
                .saturating_sub(reference_numerator),
            reference_denominator,
        );

        self.cumulative = self.cumulative.add(&error);
        if error.is_positive() {
            self.user_favorable = self.user_favorable.add(&error);
        } else if error.is_negative() {
            self.protocol_favorable = self.protocol_favorable.add(&error);
        }
        let deviation = error.abs();
        if deviation.greater_than(&self.max_deviation) {
            self.max_deviation = deviation;
        }

        let step = self.steps.len() + 1;
        self.steps.push(DriftStep {
            step,
            label: label.into(),
            observed,
            reference_numerator,
            reference_denominator,
            signed_error: error,
            cumulative_drift: self.cumulative,
        });
        self
    }

    /// Record one operation output against an integer reference.
    pub fn record_integer(
        &mut self,
        label: impl Into<String>,
        observed: i128,
        reference: i128,
    ) -> &mut Self {
        self.record(label, observed, reference, 1)
    }

    /// Build a structured drift report.
    pub fn report(&self) -> RoundingDriftReport {
        let mut has_positive = false;
        let mut has_negative = false;
        for step in &self.steps {
            if step.signed_error.is_positive() {
                has_positive = true;
            } else if step.signed_error.is_negative() {
                has_negative = true;
            }
        }
        let verdict = match (has_positive, has_negative) {
            (false, false) => RoundingVerdict::Exact,
            (false, true) => RoundingVerdict::ProtocolFavoring,
            (true, false) => RoundingVerdict::UserFavoring,
            (true, true) => RoundingVerdict::Mixed,
        };
        let within_tolerance = !self.user_favorable.greater_than_integer(self.tolerance);
        RoundingDriftReport {
            steps: self.steps.clone(),
            cumulative_drift: self.cumulative,
            user_favorable_drift: self.user_favorable,
            protocol_favorable_drift: self.protocol_favorable,
            max_single_step_deviation: self.max_deviation,
            verdict,
            tolerance: self.tolerance,
            within_tolerance,
        }
    }

    /// Panic with the drift table when user-favorable drift exceeds tolerance.
    #[track_caller]
    pub fn assert_within_tolerance(&self) -> RoundingDriftReport {
        let report = self.report();
        assert!(
            report.is_within_tolerance(),
            "rounding drift audit failed:\n{}",
            report.to_text()
        );
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_drift_math_is_exact() {
        let mut auditor = RoundingDriftAuditor::new();
        auditor
            .record("deposit", 1_000, 1_000, 1)
            .record("swap", 250, 500, 2)
            .record("withdraw", 0, 0, 1);

        let report = auditor.assert_within_tolerance();
        assert_eq!(report.verdict, RoundingVerdict::Exact);
        assert_eq!(report.cumulative_drift, DriftFraction::zero());
        assert!(report.steps.iter().all(|step| step.signed_error.is_zero()));
    }

    #[test]
    fn safe_floor_rounding_favors_protocol_across_many_steps() {
        let mut auditor = RoundingDriftAuditor::new();
        for _ in 0..500 {
            // Exact value is 100/3, floor output is 33 (protocol keeps 1/3).
            auditor.record("share_payout", 33, 100, 3);
        }

        let report = auditor.assert_within_tolerance();
        assert_eq!(report.verdict, RoundingVerdict::ProtocolFavoring);
        assert!(report.cumulative_drift.is_negative());
        assert!(report.user_favorable_drift.is_zero());
        assert!(report.protocol_favorable_drift.is_negative());
        assert_eq!(report.max_single_step_deviation, DriftFraction::new(1, 3));
    }

    #[test]
    #[should_panic(expected = "rounding drift audit failed")]
    fn exploitable_ceiling_rounding_drain_fails() {
        let mut auditor = RoundingDriftAuditor::new().with_tolerance(10);
        for _ in 0..500 {
            // Exact value is 100/3, ceiling output is 34 (user gains 2/3).
            auditor.record("drain_payout", 34, 100, 3);
        }
        let report = auditor.report();
        assert_eq!(report.verdict, RoundingVerdict::UserFavoring);
        assert!(report.to_text().contains("SignedError"));
        auditor.assert_within_tolerance();
    }

    #[test]
    fn mixed_rounding_reports_both_directions() {
        let mut auditor = RoundingDriftAuditor::new().with_tolerance(5);
        auditor
            .record("floor", 33, 100, 3)
            .record("ceil", 34, 100, 3);
        let report = auditor.report();
        assert_eq!(report.verdict, RoundingVerdict::Mixed);
        assert!(report.is_within_tolerance());
        assert_eq!(report.user_favorable_drift, DriftFraction::new(2, 3));
    }
}
