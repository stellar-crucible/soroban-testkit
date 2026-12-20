//! Budget proportionality assertions across batch sizes.
//!
//! [`BudgetRatioMatcher`] compares a baseline single-unit [`BudgetSnapshot`]
//! with a batch [`BudgetSnapshot`] of size `N`. It asserts that the batch cost
//! stays within `max_factor` times the baseline cost (bounding quadratic
//! blow-ups), or that the amortised per-item cost stays under a ceiling, for
//! both CPU instructions and memory bytes.
//!
//! [`assert_budget_ratio!`] is the macro form. Failed checks print baseline
//! cost, batch cost, observed multiplier, per-item amortised cost, and the
//! configured ceiling.

use soroban_testkit_core::budget::{BudgetRead, BudgetSnapshot};
use std::fmt;

/// Which resource a ratio breach was measured on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RatioMetric {
    Cpu,
    Memory,
}

impl RatioMetric {
    pub fn as_str(&self) -> &'static str {
        match self {
            RatioMetric::Cpu => "cpu_insns",
            RatioMetric::Memory => "mem_bytes",
        }
    }
}

/// One metric that exceeded its configured ceiling.
#[derive(Debug, Clone, PartialEq)]
pub struct BudgetRatioBreach {
    pub metric: RatioMetric,
    pub baseline: u64,
    pub batch: u64,
    pub batch_size: u64,
    /// `batch / baseline`, or `None` when the baseline is zero.
    pub observed_multiplier: Option<f64>,
    /// `batch / batch_size`, or `None` when `batch_size` is zero.
    pub per_item: Option<f64>,
    /// The configured factor ceiling, if any.
    pub max_factor: Option<f64>,
    /// The configured per-item ceiling, if any.
    pub max_per_item: Option<u64>,
    /// Human readable reason for the breach.
    pub reason: String,
}

impl fmt::Display for BudgetRatioBreach {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.metric.as_str(), self.reason)
    }
}

/// Full result of comparing a baseline and a batch snapshot.
#[derive(Debug, Clone, PartialEq)]
pub struct BudgetRatioReport {
    pub batch_size: u64,
    pub baseline: BudgetSnapshot,
    pub batch: BudgetSnapshot,
    /// `batch_cpu / base_cpu`, or `None` when the baseline CPU cost is zero.
    pub cpu_multiplier: Option<f64>,
    /// `batch_mem / base_mem`, or `None` when the baseline memory cost is zero.
    pub mem_multiplier: Option<f64>,
    /// `batch_cpu / batch_size`.
    pub cpu_per_item: Option<f64>,
    /// `batch_mem / batch_size`.
    pub mem_per_item: Option<f64>,
    pub breaches: Vec<BudgetRatioBreach>,
}

impl BudgetRatioReport {
    pub fn is_ok(&self) -> bool {
        self.breaches.is_empty()
    }

    /// Render the diagnostic table shown on failure.
    pub fn diagnostic(&self) -> String {
        let mut out = String::from("assert_budget_ratio! failed:\n");
        out.push_str(&format!(
            "  batch_size: {}\n  metric       baseline    batch       multiplier   per-item    ceiling\n",
            self.batch_size
        ));
        for metric in [RatioMetric::Cpu, RatioMetric::Memory] {
            let (baseline, batch, multiplier, per_item) = match metric {
                RatioMetric::Cpu => (
                    self.baseline.cpu_insns,
                    self.batch.cpu_insns,
                    self.cpu_multiplier,
                    self.cpu_per_item,
                ),
                RatioMetric::Memory => (
                    self.baseline.mem_bytes,
                    self.batch.mem_bytes,
                    self.mem_multiplier,
                    self.mem_per_item,
                ),
            };
            let multiplier_text = match multiplier {
                Some(value) if value.is_finite() => format!("{value:.2}x"),
                _ => "n/a (zero baseline)".to_string(),
            };
            let per_item_text = match per_item {
                Some(value) if value.is_finite() => format!("{value:.2}"),
                _ => "n/a".to_string(),
            };
            let ceiling = self
                .breaches
                .iter()
                .find(|b| b.metric == metric)
                .map(|b| {
                    let mut parts = Vec::new();
                    if let Some(factor) = b.max_factor {
                        parts.push(format!("factor <= {factor:.2}x"));
                    }
                    if let Some(limit) = b.max_per_item {
                        parts.push(format!("per-item <= {limit}"));
                    }
                    if parts.is_empty() {
                        "none".to_string()
                    } else {
                        parts.join(", ")
                    }
                })
                .unwrap_or_else(|| "ok".to_string());
            out.push_str(&format!(
                "  {:<12} {:<11} {:<11} {:<12} {:<11} {}\n",
                metric.as_str(),
                baseline,
                batch,
                multiplier_text,
                per_item_text,
                ceiling
            ));
        }
        for breach in &self.breaches {
            out.push_str(&format!("  breach: {breach}\n"));
        }
        out
    }

    /// Panic with the full diagnostic table when any metric breached.
    #[track_caller]
    pub fn assert_satisfied(&self) {
        if !self.is_ok() {
            panic!("{}", self.diagnostic());
        }
    }
}

/// Matcher asserting bounded scaling from a single-unit baseline to a batch.
#[derive(Debug, Clone)]
pub struct BudgetRatioMatcher {
    batch_size: u64,
    max_cpu_factor: Option<f64>,
    max_mem_factor: Option<f64>,
    max_cpu_per_item: Option<u64>,
    max_mem_per_item: Option<u64>,
}

impl BudgetRatioMatcher {
    /// Create a matcher for a batch of `batch_size` items.
    ///
    /// The default factor ceiling is linear growth (`batch_size`), applied to
    /// both CPU and memory. Use [`Self::max_factor`] or the per-metric setters
    /// to override it.
    pub fn new(batch_size: u64) -> Self {
        let linear = if batch_size == 0 {
            1.0
        } else {
            batch_size as f64
        };
        Self {
            batch_size,
            max_cpu_factor: Some(linear),
            max_mem_factor: Some(linear),
            max_cpu_per_item: None,
            max_mem_per_item: None,
        }
    }

    /// Set the same factor ceiling for CPU and memory.
    pub fn max_factor(mut self, factor: f64) -> Self {
        self.max_cpu_factor = Some(factor);
        self.max_mem_factor = Some(factor);
        self
    }

    /// Set the CPU factor ceiling (`batch_cpu <= baseline_cpu * factor`).
    pub fn max_cpu_factor(mut self, factor: f64) -> Self {
        self.max_cpu_factor = Some(factor);
        self
    }

    /// Set the memory factor ceiling (`batch_mem <= baseline_mem * factor`).
    pub fn max_mem_factor(mut self, factor: f64) -> Self {
        self.max_mem_factor = Some(factor);
        self
    }

    /// Set both per-item amortised ceilings.
    pub fn max_per_item(mut self, ceiling: u64) -> Self {
        self.max_cpu_per_item = Some(ceiling);
        self.max_mem_per_item = Some(ceiling);
        self
    }

    /// Set the CPU per-item amortised ceiling.
    pub fn max_cpu_per_item(mut self, ceiling: u64) -> Self {
        self.max_cpu_per_item = Some(ceiling);
        self
    }

    /// Set the memory per-item amortised ceiling.
    pub fn max_mem_per_item(mut self, ceiling: u64) -> Self {
        self.max_mem_per_item = Some(ceiling);
        self
    }

    /// Compare two snapshots and report every breach.
    pub fn compare(&self, baseline: &BudgetSnapshot, batch: &BudgetSnapshot) -> BudgetRatioReport {
        let cpu_multiplier = multiplier(baseline.cpu_insns, batch.cpu_insns);
        let mem_multiplier = multiplier(baseline.mem_bytes, batch.mem_bytes);
        let cpu_per_item = per_item(batch.cpu_insns, self.batch_size);
        let mem_per_item = per_item(batch.mem_bytes, self.batch_size);

        let mut breaches = Vec::new();
        if let Some(breach) = check_metric(
            RatioMetric::Cpu,
            baseline.cpu_insns,
            batch.cpu_insns,
            self.batch_size,
            self.max_cpu_factor,
            self.max_cpu_per_item,
        ) {
            breaches.push(breach);
        }
        if let Some(breach) = check_metric(
            RatioMetric::Memory,
            baseline.mem_bytes,
            batch.mem_bytes,
            self.batch_size,
            self.max_mem_factor,
            self.max_mem_per_item,
        ) {
            breaches.push(breach);
        }

        BudgetRatioReport {
            batch_size: self.batch_size,
            baseline: *baseline,
            batch: *batch,
            cpu_multiplier,
            mem_multiplier,
            cpu_per_item,
            mem_per_item,
            breaches,
        }
    }

    /// Non-panicking check: `Ok(())` when both metrics scale within bounds.
    #[allow(clippy::result_large_err)]
    pub fn check(
        &self,
        baseline: &BudgetSnapshot,
        batch: &BudgetSnapshot,
    ) -> Result<(), BudgetRatioReport> {
        let report = self.compare(baseline, batch);
        if report.is_ok() {
            Ok(())
        } else {
            Err(report)
        }
    }

    /// Panic with the diagnostic table when scaling is out of bounds.
    #[track_caller]
    pub fn assert_within(&self, baseline: &BudgetSnapshot, batch: &BudgetSnapshot) {
        self.compare(baseline, batch).assert_satisfied();
    }
}

fn multiplier(baseline: u64, batch: u64) -> Option<f64> {
    (baseline != 0).then(|| batch as f64 / baseline as f64)
}

fn per_item(batch: u64, batch_size: u64) -> Option<f64> {
    (batch_size != 0).then(|| batch as f64 / batch_size as f64)
}

fn check_metric(
    metric: RatioMetric,
    baseline: u64,
    batch: u64,
    batch_size: u64,
    max_factor: Option<f64>,
    max_per_item: Option<u64>,
) -> Option<BudgetRatioBreach> {
    let observed_multiplier = multiplier(baseline, batch);
    let per_item_value = per_item(batch, batch_size);
    let ceiling_ok = max_per_item
        .is_none_or(|limit| batch_size == 0 || batch as u128 <= limit as u128 * batch_size as u128);
    let factor_breached = match max_factor {
        Some(factor) if factor.is_finite() && factor >= 0.0 => match observed_multiplier {
            Some(value) => value > factor,
            None => batch > 0,
        },
        _ => false,
    };
    let per_item_breached = !ceiling_ok;

    if !factor_breached && !per_item_breached {
        return None;
    }

    let mut reason_parts = Vec::new();
    if factor_breached {
        match (observed_multiplier, max_factor) {
            (Some(value), Some(factor)) => {
                reason_parts.push(format!("multiplier {value:.2}x exceeds {factor:.2}x"))
            }
            (None, Some(factor)) => reason_parts.push(format!(
                "zero baseline with non-zero batch cost {batch} exceeds factor {factor:.2}x"
            )),
            _ => {}
        }
    }
    if per_item_breached {
        if let Some(limit) = max_per_item {
            let observed = per_item_value
                .map(|v| format!("{v:.2}"))
                .unwrap_or_else(|| "n/a".to_string());
            reason_parts.push(format!("per-item cost {observed} exceeds ceiling {limit}"));
        }
    }

    Some(BudgetRatioBreach {
        metric,
        baseline,
        batch,
        batch_size,
        observed_multiplier,
        per_item: per_item_value,
        max_factor: factor_breached.then_some(max_factor).flatten(),
        max_per_item: per_item_breached.then_some(max_per_item).flatten(),
        reason: reason_parts.join("; "),
    })
}

/// Assert that batch cost scales within bounds relative to a single-unit baseline.
///
/// Snapshot form:
/// ```rust,ignore
/// assert_budget_ratio!(
///     baseline = &base,
///     batch = &batch,
///     batch_size = 10,
///     max_factor = 4.0,
/// );
/// ```
///
/// Closure form runs both closures in `env` and compares their invocation costs:
/// ```rust,ignore
/// assert_budget_ratio!(
///     env,
///     batch_size = 10,
///     baseline: || client.claim_one(&user),
///     batch: || client.claim_many(&user, &10),
///     max_factor = 4.0,
/// );
/// ```
#[macro_export]
macro_rules! assert_budget_ratio {
    // Snapshot form with optional settings.
    (baseline = $baseline:expr, batch = $batch:expr, batch_size = $size:expr
        $(, max_factor = $factor:expr)?
        $(, max_per_item = $per_item:expr)?
        $(, max_cpu_per_item = $cpu_item:expr)?
        $(, max_mem_per_item = $mem_item:expr)?
        $(, max_cpu_factor = $cpu_factor:expr)?
        $(, max_mem_factor = $mem_factor:expr)?
        $(,)?
    ) => {{
        #[allow(unused_mut)]
        let mut __matcher = $crate::budget_ratio::BudgetRatioMatcher::new($size as u64);
        $( __matcher = __matcher.max_factor($factor as f64); )?
        $( __matcher = __matcher.max_per_item($per_item as u64); )?
        $( __matcher = __matcher.max_cpu_per_item($cpu_item as u64); )?
        $( __matcher = __matcher.max_mem_per_item($mem_item as u64); )?
        $( __matcher = __matcher.max_cpu_factor($cpu_factor as f64); )?
        $( __matcher = __matcher.max_mem_factor($mem_factor as f64); )?
        __matcher.assert_within(&$baseline, &$batch)
    }};

    // Closure form using the most recent invocation budget of each closure.
    (env = $env:expr, baseline: $baseline:expr, batch: $batch:expr, batch_size = $size:expr
        $(, max_factor = $factor:expr)?
        $(, max_per_item = $per_item:expr)?
        $(, max_cpu_per_item = $cpu_item:expr)?
        $(, max_mem_per_item = $mem_item:expr)?
        $(, max_cpu_factor = $cpu_factor:expr)?
        $(, max_mem_factor = $mem_factor:expr)?
        $(,)?
    ) => {{
        let __env = &$env;
        #[allow(unused_mut)]
        let mut __matcher = $crate::budget_ratio::BudgetRatioMatcher::new($size as u64);
        $( __matcher = __matcher.max_factor($factor as f64); )?
        $( __matcher = __matcher.max_per_item($per_item as u64); )?
        $( __matcher = __matcher.max_cpu_per_item($cpu_item as u64); )?
        $( __matcher = __matcher.max_mem_per_item($mem_item as u64); )?
        $( __matcher = __matcher.max_cpu_factor($cpu_factor as f64); )?
        $( __matcher = __matcher.max_mem_factor($mem_factor as f64); )?
        let __baseline_fn = $baseline;
        let __batch_fn = $batch;
        __baseline_fn();
        let __baseline = $crate::budget_ratio::BudgetRatioMatcher::snapshot_last(__env);
        __batch_fn();
        let __batch = $crate::budget_ratio::BudgetRatioMatcher::snapshot_last(__env);
        __matcher.assert_within(&__baseline, &__batch)
    }};

    ($matcher:expr, $baseline:expr, $batch:expr $(,)?) => {
        $matcher.assert_within(&$baseline, &$batch)
    };
}

impl BudgetRatioMatcher {
    #[doc(hidden)]
    pub fn snapshot_last(env: &soroban_sdk::Env) -> BudgetSnapshot {
        BudgetSnapshot::last_invocation(env)
    }

    /// Capture a snapshot from any [`BudgetRead`] source.
    pub fn snapshot(source: &impl BudgetRead) -> BudgetSnapshot {
        BudgetSnapshot::capture(source)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap(cpu: u64, mem: u64) -> BudgetSnapshot {
        BudgetSnapshot {
            cpu_insns: cpu,
            mem_bytes: mem,
        }
    }

    #[test]
    fn linear_scaling_passes() {
        let baseline = snap(1_000, 500);
        let batch = snap(10_000, 5_000);
        let matcher = BudgetRatioMatcher::new(10).max_factor(10.0);
        let report = matcher.compare(&baseline, &batch);
        assert!(report.is_ok(), "{}", report.diagnostic());
        assert_eq!(report.batch_size, 10);
    }

    #[test]
    fn sub_linear_scaling_passes() {
        let baseline = snap(1_000, 500);
        let batch = snap(6_000, 3_000);
        let matcher = BudgetRatioMatcher::new(10).max_factor(7.0);
        let report = matcher.compare(&baseline, &batch);
        assert!(report.is_ok(), "{}", report.diagnostic());
    }

    #[test]
    fn quadratic_regression_fails_with_amortized_diagnostics() {
        let baseline = snap(1_000, 500);
        // 100x for 10 items = quadratic.
        let batch = snap(100_000, 50_000);
        let matcher = BudgetRatioMatcher::new(10).max_factor(4.0);
        let baseline_report = matcher.check(&baseline, &batch).unwrap_err();
        assert_eq!(baseline_report.breaches.len(), 2);
        let diagnostic = baseline_report.diagnostic();
        assert!(
            diagnostic.contains("multiplier 100.00x exceeds 4.00x"),
            "{diagnostic}"
        );
        assert!(diagnostic.contains("per-item"), "{diagnostic}");
        assert!(!diagnostic.contains("NaN"), "{diagnostic}");
        assert!(!diagnostic.contains("inf"), "{diagnostic}");
    }

    #[test]
    fn per_item_ceiling_catches_quadratic_growth() {
        let baseline = snap(100, 100);
        let batch = snap(10_000, 10_000);
        let matcher = BudgetRatioMatcher::new(10).max_per_item(500);
        let report = matcher.compare(&baseline, &batch);
        assert!(!report.is_ok());
        assert!(report
            .diagnostic()
            .contains("per-item cost 1000.00 exceeds ceiling 500"));
    }

    #[test]
    fn zero_baseline_is_handled_without_nan_or_inf() {
        let baseline = snap(0, 0);
        let batch = snap(0, 0);
        let matcher = BudgetRatioMatcher::new(5).max_factor(2.0);
        let report = matcher.compare(&baseline, &batch);
        assert!(report.is_ok());
        let diagnostic = report.diagnostic();
        assert!(!diagnostic.contains("NaN"));
        assert!(!diagnostic.contains("inf"));

        let nonzero = matcher.compare(&baseline, &snap(10, 10));
        assert!(!nonzero.is_ok());
        let diagnostic = nonzero.diagnostic();
        assert!(diagnostic.contains("zero baseline"), "{diagnostic}");
        assert!(!diagnostic.contains("NaN"));
        assert!(!diagnostic.contains("inf"));
    }
}
