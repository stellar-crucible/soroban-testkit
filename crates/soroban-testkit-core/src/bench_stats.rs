//! Distribution statistics over many budget measurements.
//!
//! One [`BudgetSnapshot`] of a randomized call says little. A
//! [`StatisticalBudgetReport`] summarises many of them and compares the tail of
//! the distribution against a recorded baseline, so a slow path that only some
//! inputs take is noticed even when the median does not move.
//!
//! ```rust
//! use soroban_testkit_core::bench_stats::StatisticalBudgetReport;
//! use soroban_testkit_core::budget::BudgetSnapshot;
//!
//! let samples = |slow: u64| {
//!     (0..100).map(move |i| BudgetSnapshot {
//!         cpu_insns: if i < 90 { 1_000 } else { slow },
//!         mem_bytes: 64,
//!     })
//! };
//! let baseline = StatisticalBudgetReport::new("swap", samples(1_100)).unwrap();
//! let current = StatisticalBudgetReport::new("swap", samples(2_000))
//!     .unwrap()
//!     .with_tolerance_percent(10.0);
//!
//! let comparison = current.compare(&baseline);
//! assert!(comparison.has_regression());
//! println!("{}", comparison.to_markdown());
//! ```
//!
//! Percentiles use the nearest-rank method, so every one is a value that was
//! actually measured and `min <= p50 <= p95 <= p99 <= max`. With fewer than
//! twenty samples `p95` and `p99` are both the maximum. Variance and standard
//! deviation are the sample (`n - 1`) estimates, `0` for a single sample.

use std::fmt::Write as _;

use serde::{Deserialize, Serialize};

use crate::budget::{BudgetMetric, BudgetSnapshot};

/// The distribution of one resource across the samples.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct MetricStats {
    pub min: u64,
    pub mean: f64,
    pub p50: u64,
    pub p95: u64,
    pub p99: u64,
    pub max: u64,
    pub variance: f64,
    pub std_dev: f64,
}

impl MetricStats {
    /// `values` must not be empty.
    fn from_values(mut values: Vec<u64>) -> Self {
        values.sort_unstable();
        let count = values.len();
        let percentile = |p: usize| values[(p * count).div_ceil(100).max(1) - 1];
        let sum: u128 = values.iter().map(|v| u128::from(*v)).sum();
        let mean = sum as f64 / count as f64;
        let variance = if count < 2 {
            0.0
        } else {
            values
                .iter()
                .map(|v| (*v as f64 - mean).powi(2))
                .sum::<f64>()
                / (count - 1) as f64
        };
        Self {
            min: values[0],
            mean,
            p50: percentile(50),
            p95: percentile(95),
            p99: percentile(99),
            max: values[count - 1],
            variance,
            std_dev: variance.sqrt(),
        }
    }
}

/// CPU and memory distributions over a set of samples.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct BudgetDistribution {
    /// How many snapshots were summarised.
    pub samples: usize,
    pub cpu_insns: MetricStats,
    pub mem_bytes: MetricStats,
}

impl BudgetDistribution {
    /// Summarise `samples`, or `None` when there are none.
    pub fn from_samples(samples: impl IntoIterator<Item = BudgetSnapshot>) -> Option<Self> {
        let (cpu, mem): (Vec<u64>, Vec<u64>) = samples
            .into_iter()
            .map(|s| (s.cpu_insns, s.mem_bytes))
            .unzip();
        if cpu.is_empty() {
            return None;
        }
        Some(Self {
            samples: cpu.len(),
            cpu_insns: MetricStats::from_values(cpu),
            mem_bytes: MetricStats::from_values(mem),
        })
    }
}

/// Welch's unequal-variance t statistic for a shift in the mean.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct WelchTest {
    /// Positive when the current mean is higher than the baseline mean.
    pub t: f64,
    /// Welch–Satterthwaite degrees of freedom.
    pub degrees_of_freedom: f64,
}

/// `None` when either side has fewer than two samples or neither side varies.
fn welch(
    current: &MetricStats,
    current_n: usize,
    base: &MetricStats,
    base_n: usize,
) -> Option<WelchTest> {
    if current_n < 2 || base_n < 2 {
        return None;
    }
    let a = current.variance / current_n as f64;
    let b = base.variance / base_n as f64;
    if a + b <= 0.0 {
        return None;
    }
    Some(WelchTest {
        t: (current.mean - base.mean) / (a + b).sqrt(),
        degrees_of_freedom: (a + b).powi(2)
            / (a * a / (current_n - 1) as f64 + b * b / (base_n - 1) as f64),
    })
}

/// One percentile of one resource, baseline against current.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PercentileShift {
    /// `"cpu_insns"` or `"mem_bytes"`.
    pub metric: &'static str,
    /// `"p50"`, `"p95"` or `"p99"`.
    pub percentile: &'static str,
    pub baseline: u64,
    pub current: u64,
    /// Signed change, or `None` when the baseline is zero and the current value
    /// is not.
    pub shift_percent: Option<f64>,
    /// Set on `p95` and `p99` only, when the value grew past the tolerance.
    pub regressed: bool,
}

/// The result of [`StatisticalBudgetReport::compare`].
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct StatisticalComparison {
    pub case: String,
    pub tolerance_percent: f64,
    pub shifts: Vec<PercentileShift>,
    /// Informational: regressions are decided by the tail percentiles.
    pub cpu_welch: Option<WelchTest>,
    pub mem_welch: Option<WelchTest>,
}

impl StatisticalComparison {
    /// The tail percentiles that grew past the tolerance.
    pub fn regressions(&self) -> Vec<&PercentileShift> {
        self.shifts.iter().filter(|s| s.regressed).collect()
    }

    pub fn has_regression(&self) -> bool {
        self.shifts.iter().any(|s| s.regressed)
    }

    /// Fail when any tail percentile regressed.
    #[track_caller]
    pub fn assert_no_regression(&self) {
        assert!(
            !self.has_regression(),
            "tail budget regression\n\n{}",
            self.to_markdown()
        );
    }

    pub fn to_markdown(&self) -> String {
        let mut out = format!(
            "### Budget distribution diff: {}\n\nTail tolerance: {}%. {} regression(s).\n\n\
             | Metric | Percentile | Baseline | Current | Shift | Status |\n\
             |--------|------------|----------|---------|-------|--------|\n",
            cell(&self.case),
            self.tolerance_percent,
            self.regressions().len()
        );
        for shift in &self.shifts {
            let change = shift
                .shift_percent
                .map_or_else(|| "new cost".to_string(), |p| format!("{p:+.2}%"));
            let status = if shift.regressed { "regressed" } else { "ok" };
            let _ = writeln!(
                out,
                "| {} | {} | {} | {} | {change} | {status} |",
                shift.metric, shift.percentile, shift.baseline, shift.current
            );
        }
        for (metric, test) in [
            (BudgetMetric::Cpu, self.cpu_welch),
            (BudgetMetric::Memory, self.mem_welch),
        ] {
            if let Some(test) = test {
                let _ = writeln!(
                    out,
                    "\nWelch t for mean {}: {:.2} ({:.1} degrees of freedom)",
                    metric.as_str(),
                    test.t,
                    test.degrees_of_freedom
                );
            }
        }
        out
    }
}

/// The distribution of one named benchmark case.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StatisticalBudgetReport {
    pub case: String,
    /// How far `p95` and `p99` may grow over the baseline. Defaults to `0`, as
    /// [`BudgetGuard`](crate::budget::BudgetGuard) does.
    pub tolerance_percent: f64,
    pub distribution: BudgetDistribution,
}

impl StatisticalBudgetReport {
    /// Summarise the samples of `case`, or `None` when there are none.
    pub fn new(
        case: impl Into<String>,
        samples: impl IntoIterator<Item = BudgetSnapshot>,
    ) -> Option<Self> {
        Some(Self {
            case: case.into(),
            tolerance_percent: 0.0,
            distribution: BudgetDistribution::from_samples(samples)?,
        })
    }

    /// # Panics
    ///
    /// When `percent` is negative or not finite.
    #[track_caller]
    pub fn with_tolerance_percent(mut self, percent: f64) -> Self {
        assert!(
            percent.is_finite() && percent >= 0.0,
            "tolerance must be a non-negative percentage, got {percent}"
        );
        self.tolerance_percent = percent;
        self
    }

    /// Compare this run against `baseline`, using this report's tolerance.
    pub fn compare(&self, baseline: &StatisticalBudgetReport) -> StatisticalComparison {
        let current = &self.distribution;
        let base = &baseline.distribution;
        let mut shifts = Vec::new();
        for (metric, now, then) in [
            (BudgetMetric::Cpu, &current.cpu_insns, &base.cpu_insns),
            (BudgetMetric::Memory, &current.mem_bytes, &base.mem_bytes),
        ] {
            for (percentile, value, start, tail) in [
                ("p50", now.p50, then.p50, false),
                ("p95", now.p95, then.p95, true),
                ("p99", now.p99, then.p99, true),
            ] {
                let shift_percent = match (start, value) {
                    (0, 0) => Some(0.0),
                    (0, _) => None,
                    _ => Some((value as f64 - start as f64) * 100.0 / start as f64),
                };
                shifts.push(PercentileShift {
                    metric: metric.as_str(),
                    percentile,
                    baseline: start,
                    current: value,
                    shift_percent,
                    regressed: tail && shift_percent.is_none_or(|p| p > self.tolerance_percent),
                });
            }
        }
        StatisticalComparison {
            case: self.case.clone(),
            tolerance_percent: self.tolerance_percent,
            shifts,
            cpu_welch: welch(
                &current.cpu_insns,
                current.samples,
                &base.cpu_insns,
                base.samples,
            ),
            mem_welch: welch(
                &current.mem_bytes,
                current.samples,
                &base.mem_bytes,
                base.samples,
            ),
        }
    }

    pub fn to_markdown(&self) -> String {
        let mut out = format!(
            "### Budget distribution: {}\n\n{} sample(s).\n\n\
             | Metric | Min | Mean | p50 | p95 | p99 | Max | Std dev |\n\
             |--------|-----|------|-----|-----|-----|-----|---------|\n",
            cell(&self.case),
            self.distribution.samples
        );
        for (metric, s) in [
            (BudgetMetric::Cpu, &self.distribution.cpu_insns),
            (BudgetMetric::Memory, &self.distribution.mem_bytes),
        ] {
            let _ = writeln!(
                out,
                "| {} | {} | {:.1} | {} | {} | {} | {} | {:.1} |",
                metric.as_str(),
                s.min,
                s.mean,
                s.p50,
                s.p95,
                s.p99,
                s.max,
                s.std_dev
            );
        }
        out
    }

    /// The report as pretty-printed JSON, readable back with
    /// [`from_json`](Self::from_json) to serve as a later baseline.
    pub fn to_json_string(&self) -> String {
        // Strings, integers and finite floats cannot fail to serialise.
        serde_json::to_string_pretty(self).unwrap_or_default()
    }

    pub fn from_json(text: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(text)
    }
}

fn cell(text: &str) -> String {
    text.replace('|', "\\|").replace(['\n', '\r'], " ")
}

#[cfg(test)]
mod tests {
    use super::{BudgetDistribution, StatisticalBudgetReport};
    use crate::budget::BudgetSnapshot;

    fn report(cpu: impl IntoIterator<Item = u64>) -> StatisticalBudgetReport {
        StatisticalBudgetReport::new(
            "swap",
            cpu.into_iter().map(|cpu_insns| BudgetSnapshot {
                cpu_insns,
                mem_bytes: cpu_insns / 10,
            }),
        )
        .expect("at least one sample")
    }

    fn assert_ordered(stats: &super::MetricStats) {
        assert!(stats.min <= stats.p50);
        assert!(stats.p50 <= stats.p95);
        assert!(stats.p95 <= stats.p99);
        assert!(stats.p99 <= stats.max);
    }

    #[test]
    fn no_samples_make_no_distribution() {
        assert!(BudgetDistribution::from_samples([]).is_none());
        assert!(StatisticalBudgetReport::new("empty", []).is_none());
    }

    #[test]
    fn a_single_sample_is_every_statistic() {
        let d = report([700]).distribution;
        let s = d.cpu_insns;

        assert_eq!(d.samples, 1);
        assert_eq!(
            (s.min, s.p50, s.p95, s.p99, s.max),
            (700, 700, 700, 700, 700)
        );
        assert_eq!((s.mean, s.variance, s.std_dev), (700.0, 0.0, 0.0));
    }

    #[test]
    fn uniform_samples_have_nearest_rank_percentiles() {
        // Out of order on purpose: 1..=100.
        let s = report((1..=100).rev()).distribution.cpu_insns;

        assert_eq!((s.min, s.p50, s.p95, s.p99, s.max), (1, 50, 95, 99, 100));
        assert_eq!(s.mean, 50.5);
        assert!((s.variance - 100.0 * 101.0 / 12.0).abs() < 1e-9);
        assert!((s.std_dev - s.variance.sqrt()).abs() < 1e-12);
        assert_ordered(&s);
    }

    #[test]
    fn a_bimodal_distribution_keeps_both_modes_visible() {
        let s = report((0..100).map(|i| if i < 80 { 100 } else { 10_000 }))
            .distribution
            .cpu_insns;

        assert_eq!((s.p50, s.p95, s.p99), (100, 10_000, 10_000));
        assert_eq!(s.mean, 2_080.0);
        assert_ordered(&s);
    }

    #[test]
    fn a_tail_regression_is_found_while_the_median_is_flat() {
        let base = report((0..100).map(|i| if i < 90 { 1_000 } else { 1_100 }));
        let slow = report((0..100).map(|i| if i < 90 { 1_000 } else { 3_000 }))
            .with_tolerance_percent(10.0);

        let comparison = slow.compare(&base);

        assert_eq!(comparison.shifts[0].shift_percent, Some(0.0), "p50 is flat");
        let flagged: Vec<_> = comparison
            .regressions()
            .iter()
            .map(|s| (s.metric, s.percentile))
            .collect();
        assert_eq!(
            flagged,
            [
                ("cpu_insns", "p95"),
                ("cpu_insns", "p99"),
                ("mem_bytes", "p95"),
                ("mem_bytes", "p99"),
            ]
        );
        assert!(comparison.cpu_welch.expect("both vary").t > 0.0);
        assert!(comparison.to_markdown().contains("4 regression(s)"));
    }

    #[test]
    fn growth_within_the_tolerance_is_not_a_regression() {
        let base = report([1_000; 20]);
        let current = report([1_050; 20]).with_tolerance_percent(5.0);

        let comparison = current.compare(&base);

        assert!(!comparison.has_regression());
        assert_eq!(comparison.cpu_welch, None, "neither side varies");
        comparison.assert_no_regression();
    }

    #[test]
    #[should_panic(expected = "tail budget regression")]
    fn any_cost_over_a_zero_baseline_regresses() {
        report([10]).compare(&report([0])).assert_no_regression();
    }

    #[test]
    fn welch_matches_a_worked_example() {
        // Means 2 and 5, sample variances 1 and 4, three samples each.
        let test = report([3, 5, 7])
            .compare(&report([1, 2, 3]))
            .cpu_welch
            .unwrap();

        assert!((test.t - 3.0 / (5.0_f64 / 3.0).sqrt()).abs() < 1e-12);
        assert!((test.degrees_of_freedom - 50.0 / 17.0).abs() < 1e-12);
    }

    #[test]
    fn the_report_renders_and_round_trips_through_json() {
        let report = report([10, 20, 30]).with_tolerance_percent(2.5);

        assert!(report
            .to_markdown()
            .contains("| cpu_insns | 10 | 20.0 | 20 | 30 | 30 | 30 | 10.0 |"));
        let loaded = StatisticalBudgetReport::from_json(&report.to_json_string()).unwrap();
        assert_eq!(loaded, report);
    }
}
