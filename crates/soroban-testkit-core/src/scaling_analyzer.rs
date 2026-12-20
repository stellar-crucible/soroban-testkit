//! Complexity scaling analysis over a series of budget measurements.
//!
//! A single [`BudgetSnapshot`] says what one call cost. It does not say what
//! happens when the input grows: a contract that is comfortably inside the
//! Mainnet budget at `N = 100` entries can be quadratic and blow the budget
//! at `N = 1_000`. [`ComplexityScalingAnalyzer`] takes a series of
//! `(input_size, BudgetSnapshot)` samples — typically captured by invoking
//! the contract at several input sizes and recording
//! [`BudgetSnapshot::last_invocation`] after each call — fits each resource
//! (CPU instructions and memory bytes, independently) against the growth
//! models `O(1)`, `O(N)`, `O(N log N)` and `O(N^2)`, and extrapolates the
//! largest input size `N_max` predicted to stay inside the Mainnet limits
//! (100M CPU instructions, 40 MiB memory by default).
//!
//! Super-linear fits (`O(N log N)` or `O(N^2)` in either resource) are
//! flagged on the report, rendered as a diagnostic table, and exportable as
//! JSON, so a scaling regression can fail a test with the evidence attached
//! instead of a bare assertion.
//!
//! ```rust
//! use soroban_testkit_core::budget::BudgetSnapshot;
//! use soroban_testkit_core::scaling_analyzer::{
//!     ComplexityScalingAnalyzer, GrowthModel,
//! };
//!
//! // A synthetic series simulating a contract whose CPU cost grows
//! // quadratically with the number of entries it processes. In a live test
//! // these snapshots would come from real invocations at each input size.
//! let samples: Vec<(u64, BudgetSnapshot)> = [10_u64, 20, 40, 80, 160, 320]
//!     .into_iter()
//!     .map(|n| {
//!         (
//!             n,
//!             BudgetSnapshot {
//!                 cpu_insns: 1_000 + 3 * n * n,
//!                 mem_bytes: 512 + 16 * n,
//!             },
//!         )
//!     })
//!     .collect();
//!
//! let report = ComplexityScalingAnalyzer::new()
//!     .with_target_n(1_000)
//!     .analyze(&samples)
//!     .unwrap();
//!
//! assert_eq!(report.cpu_model(), GrowthModel::Quadratic);
//! assert!(report.is_super_linear);
//! report.assert_n_max_at_least(1_000);
//! println!("{}", report.render_markdown());
//! ```
//!
//! # Model selection
//!
//! Each candidate model is fit by least squares as `y = a + b * f(N)` with
//! `f` respectively `1`, `N`, `N ln N` and `N^2` (the constant model is the
//! degenerate case `y = a`). The chosen model is the simplest one whose
//! relative RMSE is within [`PARSIMONY_EPSILON`] of the best fit, so exact
//! constant data is reported as `O(1)` rather than as a linear fit with a
//! zero slope, and measurement noise does not promote a constant cost to a
//! growth curve. The report carries the chosen fit's coefficients and
//! `R^2` so a poor fit is visible rather than hidden behind the label.
//!
//! Exponential growth is not a separate candidate: an exponential curve
//! over any useful range classifies as `O(N^2)` with a visibly poor `R^2`,
//! which the report surfaces as a warning. Treat that combination as
//! "worse than quadratic until proven otherwise", not as a safe quadratic.
//!
//! # `N_max` extrapolation
//!
//! `N_max` is found by binary search for the largest `N` whose predicted
//! cost stays within the limit, capped at [`MAX_N_CAP`]. A fit that never
//! reaches the limit (constant under the limit, or a non-positive slope
//! starting under it) reports the cap; a fit already over the limit at
//! `N = 1` reports `0`. Extrapolation is only as good as the fit: with two
//! samples every two-parameter model fits exactly and the simplest such
//! model wins, so use at least four well-spread input sizes for a
//! classification worth asserting on.

use std::fmt::Write as _;

use serde::{Deserialize, Serialize};

use crate::budget::BudgetSnapshot;

/// Default Mainnet CPU instruction limit per invocation.
pub const DEFAULT_CPU_LIMIT: u64 = 100_000_000;

/// Default Mainnet memory limit per invocation: 40 MiB.
pub const DEFAULT_MEM_LIMIT: u64 = 40 * 1024 * 1024;

/// Upper bound on a reported `N_max` (`2^40`).
///
/// A fit that stays under its limit forever reports this cap rather than
/// `u64::MAX`, keeping predictions and JSON output in a range where the
/// fitted arithmetic is still meaningful.
pub const MAX_N_CAP: u64 = 1 << 40;

/// How close (in relative RMSE) a simpler model must be to the best fit to
/// win on parsimony. See the module docs on model selection.
pub const PARSIMONY_EPSILON: f64 = 0.005;

/// Minimum number of samples an analysis needs.
pub const MIN_SAMPLES: usize = 2;

/// A candidate growth model for cost as a function of input size `N`.
///
/// Declaration order is complexity order, so the derived `Ord` ranks
/// simpler models first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum GrowthModel {
    /// `O(1)` — cost does not grow with input size.
    Constant,
    /// `O(N)` — cost grows in proportion to input size.
    Linear,
    /// `O(N log N)` — e.g. sorting or balanced-tree work per entry.
    Linearithmic,
    /// `O(N^2)` — e.g. a nested loop over the input.
    Quadratic,
}

impl GrowthModel {
    /// All candidate models, simplest first.
    pub const ALL: [GrowthModel; 4] = [
        GrowthModel::Constant,
        GrowthModel::Linear,
        GrowthModel::Linearithmic,
        GrowthModel::Quadratic,
    ];

    /// Big-O notation for the model, e.g. `"O(N log N)"`.
    pub fn as_str(&self) -> &'static str {
        match self {
            GrowthModel::Constant => "O(1)",
            GrowthModel::Linear => "O(N)",
            GrowthModel::Linearithmic => "O(N log N)",
            GrowthModel::Quadratic => "O(N^2)",
        }
    }

    /// Short lowercase name, e.g. `"quadratic"`.
    pub fn name(&self) -> &'static str {
        match self {
            GrowthModel::Constant => "constant",
            GrowthModel::Linear => "linear",
            GrowthModel::Linearithmic => "linearithmic",
            GrowthModel::Quadratic => "quadratic",
        }
    }

    /// Whether this model grows faster than linear.
    pub fn is_super_linear(&self) -> bool {
        matches!(self, GrowthModel::Linearithmic | GrowthModel::Quadratic)
    }

    /// The basis function `f(N)` in the fit `y = a + b * f(N)`.
    fn basis(&self, n: u64) -> f64 {
        let n = n as f64;
        match self {
            GrowthModel::Constant => 1.0,
            GrowthModel::Linear => n,
            // Defined as 0 at N <= 1 so extrapolation to small N is sane;
            // samples themselves are always >= 1 and ln(1) = 0 anyway.
            GrowthModel::Linearithmic => {
                if n <= 1.0 {
                    0.0
                } else {
                    n * n.ln()
                }
            }
            GrowthModel::Quadratic => n * n,
        }
    }
}

impl std::fmt::Display for GrowthModel {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// One measured point on the scaling curve: the cost observed at an input
/// size.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScalingSample {
    /// Input size `N` the contract was invoked with (entries, bytes, …).
    pub input_size: u64,
    /// Budget consumed by that invocation.
    pub budget: BudgetSnapshot,
}

impl ScalingSample {
    pub fn new(input_size: u64, budget: BudgetSnapshot) -> Self {
        Self { input_size, budget }
    }
}

impl From<(u64, BudgetSnapshot)> for ScalingSample {
    fn from((input_size, budget): (u64, BudgetSnapshot)) -> Self {
        Self::new(input_size, budget)
    }
}

/// The least-squares fit chosen for one resource: `y = intercept +
/// coefficient * f(N)` under `model`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ModelFit {
    pub model: GrowthModel,
    /// The `a` in `y = a + b * f(N)`: the fixed cost independent of `N`.
    pub intercept: f64,
    /// The `b` in `y = a + b * f(N)`: cost per unit of `f(N)`. Always `0`
    /// for the constant model, whose cost is the intercept alone.
    pub coefficient: f64,
    /// Coefficient of determination of the fit, `1.0` for an exact fit.
    /// The constant model scores `0.0` unless the data is exactly constant,
    /// since it explains none of the variance by construction; judge it by
    /// `relative_rmse` instead.
    pub r_squared: f64,
    /// Root-mean-square residual as a fraction of the mean measured cost.
    pub relative_rmse: f64,
}

impl ModelFit {
    /// Predicted cost at input size `n`, clamped at zero: a fit with a
    /// negative intercept does not predict negative instructions.
    pub fn predict(&self, n: u64) -> f64 {
        self.predict_raw(n).max(0.0)
    }

    fn predict_raw(&self, n: u64) -> f64 {
        self.intercept + self.coefficient * self.model.basis(n)
    }

    /// Largest `N` predicted to stay within `limit`, per the rules in the
    /// module docs. Binary search over the monotone prediction; a
    /// non-positive slope never crosses a limit it starts under.
    fn n_max(&self, limit: u64) -> u64 {
        let limit = limit as f64;
        if self.predict_raw(1) > limit {
            return 0;
        }
        if self.coefficient <= 0.0 || self.predict_raw(MAX_N_CAP) <= limit {
            return MAX_N_CAP;
        }
        // Invariant: `lo` is within the limit, `hi` is over it.
        let (mut lo, mut hi) = (1_u64, MAX_N_CAP);
        while hi - lo > 1 {
            let mid = lo + (hi - lo) / 2;
            if self.predict_raw(mid) <= limit {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        lo
    }
}

/// Why a scaling analysis, or a target check against one, failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScalingError {
    /// Fewer than [`MIN_SAMPLES`] samples were supplied.
    TooFewSamples { provided: usize, required: usize },
    /// A sample had input size `0`, which no growth model can place.
    ZeroInputSize,
    /// Two samples shared an input size; merge or drop one so each `N`
    /// has a single measured cost.
    DuplicateInputSize(u64),
    /// The fitted coefficients were not finite (input magnitudes far
    /// outside anything a budget snapshot can hold).
    NonFiniteFit,
    /// The extrapolated `n_max` is below the configured target.
    TargetNotMet { target: u64, n_max: u64 },
}

impl std::fmt::Display for ScalingError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ScalingError::TooFewSamples { provided, required } => write!(
                formatter,
                "scaling analysis needs at least {required} samples, got {provided}"
            ),
            ScalingError::ZeroInputSize => {
                formatter.write_str("scaling samples must have a non-zero input size")
            }
            ScalingError::DuplicateInputSize(n) => {
                write!(formatter, "duplicate scaling sample for input size {n}")
            }
            ScalingError::NonFiniteFit => {
                formatter.write_str("scaling fit produced non-finite coefficients")
            }
            ScalingError::TargetNotMet { target, n_max } => write!(
                formatter,
                "predicted N_max {n_max} is below the target {target}"
            ),
        }
    }
}

impl std::error::Error for ScalingError {}

/// Fits growth models to `(input_size, BudgetSnapshot)` samples and
/// extrapolates the largest safe input size under configured limits.
///
/// Defaults are the Mainnet limits ([`DEFAULT_CPU_LIMIT`] CPU instructions,
/// [`DEFAULT_MEM_LIMIT`] memory bytes) with no target; override them with
/// the `with_*` builder methods.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ComplexityScalingAnalyzer {
    cpu_limit: u64,
    mem_limit: u64,
    target_n: Option<u64>,
}

impl Default for ComplexityScalingAnalyzer {
    fn default() -> Self {
        Self::new()
    }
}

impl ComplexityScalingAnalyzer {
    /// An analyzer with Mainnet limits and no configured target.
    pub fn new() -> Self {
        Self {
            cpu_limit: DEFAULT_CPU_LIMIT,
            mem_limit: DEFAULT_MEM_LIMIT,
            target_n: None,
        }
    }

    /// CPU instruction limit `N_max` is extrapolated against.
    pub fn with_cpu_limit(mut self, cpu_limit: u64) -> Self {
        self.cpu_limit = cpu_limit;
        self
    }

    /// Memory byte limit `N_max` is extrapolated against.
    pub fn with_mem_limit(mut self, mem_limit: u64) -> Self {
        self.mem_limit = mem_limit;
        self
    }

    /// Input size the contract is expected to support. Carried onto the
    /// report, where [`ScalingReport::target_met`] and
    /// [`ScalingReport::assert_target_met`] check it.
    pub fn with_target_n(mut self, target_n: u64) -> Self {
        self.target_n = Some(target_n);
        self
    }

    pub fn cpu_limit(&self) -> u64 {
        self.cpu_limit
    }

    pub fn mem_limit(&self) -> u64 {
        self.mem_limit
    }

    pub fn target_n(&self) -> Option<u64> {
        self.target_n
    }

    /// Analyze `(input_size, snapshot)` samples. Input order does not
    /// matter; the report's samples are sorted by input size.
    pub fn analyze(
        &self,
        samples: &[(u64, BudgetSnapshot)],
    ) -> Result<ScalingReport, ScalingError> {
        let samples: Vec<ScalingSample> = samples.iter().copied().map(Into::into).collect();
        self.analyze_samples(&samples)
    }

    /// Analyze pre-built [`ScalingSample`]s; see [`Self::analyze`].
    pub fn analyze_samples(
        &self,
        samples: &[ScalingSample],
    ) -> Result<ScalingReport, ScalingError> {
        if samples.len() < MIN_SAMPLES {
            return Err(ScalingError::TooFewSamples {
                provided: samples.len(),
                required: MIN_SAMPLES,
            });
        }
        let mut samples = samples.to_vec();
        samples.sort_by_key(|sample| sample.input_size);
        for sample in &samples {
            if sample.input_size == 0 {
                return Err(ScalingError::ZeroInputSize);
            }
        }
        for pair in samples.windows(2) {
            if pair[0].input_size == pair[1].input_size {
                return Err(ScalingError::DuplicateInputSize(pair[0].input_size));
            }
        }

        let cpu_fit = fit_resource(&samples, |sample| sample.budget.cpu_insns)?;
        let mem_fit = fit_resource(&samples, |sample| sample.budget.mem_bytes)?;
        let n_max_cpu = cpu_fit.n_max(self.cpu_limit);
        let n_max_mem = mem_fit.n_max(self.mem_limit);
        let is_super_linear = cpu_fit.model.is_super_linear() || mem_fit.model.is_super_linear();

        let mut warnings = Vec::new();
        if samples.len() < 4 {
            warnings.push(format!(
                "only {} samples: every two-parameter model fits two points exactly, \
                 so the classification is weak — measure at least four input sizes",
                samples.len()
            ));
        }
        for (resource, fit) in [("cpu", &cpu_fit), ("memory", &mem_fit)] {
            if fit.model != GrowthModel::Constant && fit.r_squared < 0.9 {
                warnings.push(format!(
                    "{resource} fit {} has R^2 = {:.3}: no candidate model explains the \
                     curve well (exponential growth presents this way)",
                    fit.model, fit.r_squared
                ));
            }
        }
        if is_super_linear {
            warnings.push(format!(
                "super-linear growth detected (cpu {}, memory {}): cost per entry \
                 rises with input size",
                cpu_fit.model, mem_fit.model
            ));
        }

        Ok(ScalingReport {
            samples,
            cpu_fit,
            mem_fit,
            cpu_limit: self.cpu_limit,
            mem_limit: self.mem_limit,
            target_n: self.target_n,
            n_max_cpu,
            n_max_mem,
            n_max: n_max_cpu.min(n_max_mem),
            is_super_linear,
            warnings,
        })
    }
}

/// Fit every candidate model to one resource and pick the winner under the
/// parsimony rule: the simplest model whose relative RMSE is within
/// [`PARSIMONY_EPSILON`] of the best.
fn fit_resource(
    samples: &[ScalingSample],
    cost: impl Fn(&ScalingSample) -> u64,
) -> Result<ModelFit, ScalingError> {
    let fits: Vec<ModelFit> = GrowthModel::ALL
        .iter()
        .map(|model| fit_model(samples, *model, &cost))
        .collect();
    if fits
        .iter()
        .any(|fit| !fit.intercept.is_finite() || !fit.coefficient.is_finite())
    {
        return Err(ScalingError::NonFiniteFit);
    }
    let best_relative_rmse = fits
        .iter()
        .map(|fit| fit.relative_rmse)
        .fold(f64::INFINITY, f64::min);
    // `ALL` is simplest-first, so the first fit inside the parsimony band
    // is the winner; the best fit itself is always inside it.
    Ok(*fits
        .iter()
        .find(|fit| fit.relative_rmse <= best_relative_rmse + PARSIMONY_EPSILON)
        .expect("the best fit is within its own parsimony band"))
}

/// Least-squares fit of one model to one resource, `y = a + b * f(N)`.
fn fit_model(
    samples: &[ScalingSample],
    model: GrowthModel,
    cost: &impl Fn(&ScalingSample) -> u64,
) -> ModelFit {
    let count = samples.len() as f64;
    let ys: Vec<f64> = samples.iter().map(|sample| cost(sample) as f64).collect();
    let mean_y = ys.iter().sum::<f64>() / count;

    let (intercept, coefficient) = if model == GrowthModel::Constant {
        // f(N) = 1 makes a and b unidentifiable separately; the constant
        // model is y = a with a the mean cost.
        (mean_y, 0.0)
    } else {
        let xs: Vec<f64> = samples
            .iter()
            .map(|sample| model.basis(sample.input_size))
            .collect();
        let mean_x = xs.iter().sum::<f64>() / count;
        let sxx: f64 = xs.iter().map(|x| (x - mean_x).powi(2)).sum();
        let sxy: f64 = xs
            .iter()
            .zip(&ys)
            .map(|(x, y)| (x - mean_x) * (y - mean_y))
            .sum();
        // Distinct input sizes make sxx > 0 for every non-constant basis.
        let coefficient = if sxx > 0.0 { sxy / sxx } else { 0.0 };
        (mean_y - coefficient * mean_x, coefficient)
    };

    let fit = ModelFit {
        model,
        intercept,
        coefficient,
        r_squared: 0.0,
        relative_rmse: 0.0,
    };
    let sse: f64 = samples
        .iter()
        .zip(&ys)
        .map(|(sample, y)| (y - fit.predict_raw(sample.input_size)).powi(2))
        .sum();
    let sst: f64 = ys.iter().map(|y| (y - mean_y).powi(2)).sum();
    let r_squared = if sst == 0.0 {
        if sse == 0.0 {
            1.0
        } else {
            0.0
        }
    } else {
        1.0 - sse / sst
    };
    let rmse = (sse / count).sqrt();
    let relative_rmse = if mean_y > 0.0 { rmse / mean_y } else { rmse };

    ModelFit {
        r_squared,
        relative_rmse,
        ..fit
    }
}

/// The result of a scaling analysis: chosen fits, extrapolated limits, and
/// the samples they came from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScalingReport {
    /// Samples analyzed, sorted by input size.
    pub samples: Vec<ScalingSample>,
    /// Chosen fit for CPU instructions.
    pub cpu_fit: ModelFit,
    /// Chosen fit for memory bytes.
    pub mem_fit: ModelFit,
    /// CPU limit `n_max_cpu` was extrapolated against.
    pub cpu_limit: u64,
    /// Memory limit `n_max_mem` was extrapolated against.
    pub mem_limit: u64,
    /// Target input size configured on the analyzer, if any.
    pub target_n: Option<u64>,
    /// Largest `N` predicted to stay within `cpu_limit` ([`MAX_N_CAP`] if
    /// the fit never reaches it, `0` if already over at `N = 1`).
    pub n_max_cpu: u64,
    /// Largest `N` predicted to stay within `mem_limit`.
    pub n_max_mem: u64,
    /// Largest safe `N` overall: the smaller of `n_max_cpu` and
    /// `n_max_mem`, i.e. whichever resource binds first.
    pub n_max: u64,
    /// Whether either resource fitted a super-linear model
    /// (`O(N log N)` or `O(N^2)`).
    pub is_super_linear: bool,
    /// Diagnostic caveats: too few samples, poor fits, super-linear
    /// growth. Empty for a clean, well-sampled linear-or-better curve.
    pub warnings: Vec<String>,
}

impl ScalingReport {
    /// Growth model chosen for CPU instructions.
    pub fn cpu_model(&self) -> GrowthModel {
        self.cpu_fit.model
    }

    /// Growth model chosen for memory bytes.
    pub fn mem_model(&self) -> GrowthModel {
        self.mem_fit.model
    }

    /// Whether either resource fitted a super-linear model.
    pub fn has_super_linear_growth(&self) -> bool {
        self.is_super_linear
    }

    /// Predicted CPU instructions at input size `n` under the chosen fit.
    pub fn predict_cpu(&self, n: u64) -> f64 {
        self.cpu_fit.predict(n)
    }

    /// Predicted memory bytes at input size `n` under the chosen fit.
    pub fn predict_mem(&self, n: u64) -> f64 {
        self.mem_fit.predict(n)
    }

    /// Whether the extrapolated `n_max` reaches `target`.
    pub fn meets_target(&self, target: u64) -> bool {
        self.n_max >= target
    }

    /// `Ok` if the extrapolated `n_max` reaches `target`, otherwise
    /// [`ScalingError::TargetNotMet`] carrying both numbers.
    pub fn check_target(&self, target: u64) -> Result<(), ScalingError> {
        if self.meets_target(target) {
            Ok(())
        } else {
            Err(ScalingError::TargetNotMet {
                target,
                n_max: self.n_max,
            })
        }
    }

    /// Whether the analyzer's configured target is met, or `None` if no
    /// target was configured.
    pub fn target_met(&self) -> Option<bool> {
        self.target_n.map(|target| self.meets_target(target))
    }

    /// Assert the extrapolated `n_max` reaches `target`, panicking with
    /// the full diagnostic table when it does not — the failure message is
    /// the scaling evidence, not just the two numbers.
    pub fn assert_n_max_at_least(&self, target: u64) {
        assert!(
            self.meets_target(target),
            "scaling regression: predicted N_max {} is below target {}\n{}",
            self.n_max,
            target,
            self.render_markdown()
        );
    }

    /// Assert the analyzer's configured target is met. Panics if no target
    /// was configured, since asserting an unset target is a test bug.
    pub fn assert_target_met(&self) {
        match self.target_n {
            Some(target) => self.assert_n_max_at_least(target),
            None => panic!(
                "assert_target_met called without a configured target; \
                 set one with ComplexityScalingAnalyzer::with_target_n"
            ),
        }
    }

    /// Markdown table of the samples against the chosen fits' predictions
    /// and each resource's share of its limit.
    pub fn to_table(&self) -> String {
        let mut table = String::from(
            "| N | CPU insns | CPU predicted | CPU % of limit | \
             Mem bytes | Mem predicted | Mem % of limit |\n\
             | ---: | ---: | ---: | ---: | ---: | ---: | ---: |\n",
        );
        for sample in &self.samples {
            let cpu_predicted = self.predict_cpu(sample.input_size);
            let mem_predicted = self.predict_mem(sample.input_size);
            let _ = writeln!(
                table,
                "| {} | {} | {:.0} | {:.2}% | {} | {:.0} | {:.2}% |",
                sample.input_size,
                sample.budget.cpu_insns,
                cpu_predicted,
                percent_of(sample.budget.cpu_insns, self.cpu_limit),
                sample.budget.mem_bytes,
                mem_predicted,
                percent_of(sample.budget.mem_bytes, self.mem_limit),
            );
        }
        table
    }

    /// Full diagnostic rendering: chosen models with coefficients and
    /// `R^2`, extrapolated `N_max` per resource, target verdict, warnings,
    /// and the sample table from [`Self::to_table`].
    pub fn render_markdown(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(out, "## Complexity scaling report\n");
        let _ = writeln!(
            out,
            "- CPU: {} (a = {:.1}, b = {:.4}, R^2 = {:.4}), limit {}, N_max_cpu = {}",
            self.cpu_fit.model,
            self.cpu_fit.intercept,
            self.cpu_fit.coefficient,
            self.cpu_fit.r_squared,
            self.cpu_limit,
            self.n_max_cpu,
        );
        let _ = writeln!(
            out,
            "- Memory: {} (a = {:.1}, b = {:.4}, R^2 = {:.4}), limit {}, N_max_mem = {}",
            self.mem_fit.model,
            self.mem_fit.intercept,
            self.mem_fit.coefficient,
            self.mem_fit.r_squared,
            self.mem_limit,
            self.n_max_mem,
        );
        let _ = writeln!(
            out,
            "- N_max = {} ({} binds first), super-linear: {}",
            self.n_max,
            if self.n_max_cpu <= self.n_max_mem {
                "CPU"
            } else {
                "memory"
            },
            if self.is_super_linear { "yes" } else { "no" },
        );
        if let Some(target) = self.target_n {
            let _ = writeln!(
                out,
                "- Target N = {target}: {}",
                if self.meets_target(target) {
                    "met"
                } else {
                    "NOT MET"
                },
            );
        }
        for warning in &self.warnings {
            let _ = writeln!(out, "- Warning: {warning}");
        }
        let _ = writeln!(out, "\n{}", self.to_table());
        out
    }

    /// The report as pretty-printed JSON, including model names and
    /// notation alongside the fits, limits, `N_max` values, the
    /// super-linear flag, samples, and warnings.
    pub fn to_json(&self) -> String {
        let value = serde_json::json!({
            "cpu_model": self.cpu_fit.model,
            "cpu_model_notation": self.cpu_fit.model.as_str(),
            "cpu_fit": self.cpu_fit,
            "mem_model": self.mem_fit.model,
            "mem_model_notation": self.mem_fit.model.as_str(),
            "mem_fit": self.mem_fit,
            "cpu_limit": self.cpu_limit,
            "mem_limit": self.mem_limit,
            "target_n": self.target_n,
            "target_met": self.target_met(),
            "n_max_cpu": self.n_max_cpu,
            "n_max_mem": self.n_max_mem,
            "n_max": self.n_max,
            "is_super_linear": self.is_super_linear,
            "samples": self.samples,
            "warnings": self.warnings,
        });
        serde_json::to_string_pretty(&value).unwrap_or_default()
    }
}

fn percent_of(value: u64, limit: u64) -> f64 {
    if limit == 0 {
        0.0
    } else {
        value as f64 / limit as f64 * 100.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZES: [u64; 6] = [10, 20, 40, 80, 160, 320];

    /// Synthetic series simulating a contract curve: `cpu`/`mem` give the
    /// cost a live invocation would meter at each input size. Live-curve
    /// acceptance is covered by construction — the analyzer consumes the
    /// same `(N, BudgetSnapshot)` pairs a test would capture from real
    /// invocations — while the synthetic curves keep the expected model
    /// and `N_max` known exactly.
    fn series(cpu: impl Fn(u64) -> u64, mem: impl Fn(u64) -> u64) -> Vec<(u64, BudgetSnapshot)> {
        SIZES
            .into_iter()
            .map(|n| {
                (
                    n,
                    BudgetSnapshot {
                        cpu_insns: cpu(n),
                        mem_bytes: mem(n),
                    },
                )
            })
            .collect()
    }

    #[test]
    fn constant_cost_classifies_as_constant() {
        let report = ComplexityScalingAnalyzer::new()
            .analyze(&series(|_| 5_000, |_| 1_024))
            .unwrap();
        assert_eq!(report.cpu_model(), GrowthModel::Constant);
        assert_eq!(report.mem_model(), GrowthModel::Constant);
        assert!(!report.is_super_linear);
        assert_eq!(report.cpu_fit.coefficient, 0.0);
        assert_eq!(report.cpu_fit.r_squared, 1.0);
        // Under the limit forever: N_max is the documented cap.
        assert_eq!(report.n_max, MAX_N_CAP);
        assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    }

    #[test]
    fn linear_cost_classifies_as_linear_and_predicts_n_max() {
        let report = ComplexityScalingAnalyzer::new()
            .analyze(&series(|n| 1_000 + 200 * n, |n| 512 + 10 * n))
            .unwrap();
        assert_eq!(report.cpu_model(), GrowthModel::Linear);
        assert_eq!(report.mem_model(), GrowthModel::Linear);
        assert!(!report.is_super_linear);
        assert!(report.cpu_fit.r_squared > 0.999);
        // (100_000_000 - 1_000) / 200 = 499_995 exactly.
        assert_eq!(report.n_max_cpu, 499_995);
        assert!(report.predict_cpu(report.n_max_cpu) <= DEFAULT_CPU_LIMIT as f64);
        assert!(report.predict_cpu(report.n_max_cpu + 1) > DEFAULT_CPU_LIMIT as f64);
        // Memory allows far more, so CPU binds.
        assert!(report.n_max_mem > report.n_max_cpu);
        assert_eq!(report.n_max, report.n_max_cpu);
    }

    #[test]
    fn n_log_n_cost_classifies_as_linearithmic() {
        let report = ComplexityScalingAnalyzer::new()
            .analyze(&series(
                |n| 1_000 + (50.0 * n as f64 * (n as f64).ln()) as u64,
                |n| 512 + 10 * n,
            ))
            .unwrap();
        assert_eq!(report.cpu_model(), GrowthModel::Linearithmic);
        assert_eq!(report.mem_model(), GrowthModel::Linear);
        assert!(report.is_super_linear);
        assert!(report.cpu_fit.r_squared > 0.999);
    }

    #[test]
    fn quadratic_cost_classifies_as_quadratic_and_memory_binds() {
        let report = ComplexityScalingAnalyzer::new()
            .analyze(&series(|n| 1_000 + 3 * n * n, |n| 512 + 2 * n * n))
            .unwrap();
        assert_eq!(report.cpu_model(), GrowthModel::Quadratic);
        assert_eq!(report.mem_model(), GrowthModel::Quadratic);
        assert!(report.is_super_linear);
        assert!(report.has_super_linear_growth());
        // sqrt((100M - 1_000) / 3) ≈ 5773; sqrt((40MiB - 512) / 2) ≈ 4579.
        assert!(
            (5_700..5_850).contains(&report.n_max_cpu),
            "{}",
            report.n_max_cpu
        );
        assert!(
            (4_500..4_650).contains(&report.n_max_mem),
            "{}",
            report.n_max_mem
        );
        assert_eq!(report.n_max, report.n_max_mem);
        assert!(report.predict_mem(report.n_max) <= DEFAULT_MEM_LIMIT as f64);
        assert!(report.predict_mem(report.n_max + 1) > DEFAULT_MEM_LIMIT as f64);
        assert!(
            report.warnings.iter().any(|w| w.contains("super-linear")),
            "{:?}",
            report.warnings
        );
    }

    #[test]
    fn noisy_quadratic_curve_still_classifies_as_quadratic() {
        // Deterministic ±0.5% wobble, as repeated live metering would add.
        let report = ComplexityScalingAnalyzer::new()
            .analyze(&series(
                |n| {
                    let base = 1_000 + 3 * n * n;
                    base + base / 200 - (n % 3) * base / 300
                },
                |n| 512 + 16 * n,
            ))
            .unwrap();
        assert_eq!(report.cpu_model(), GrowthModel::Quadratic);
        assert!(report.is_super_linear);
    }

    #[test]
    fn target_check_and_assertion() {
        let analyzer = ComplexityScalingAnalyzer::new().with_target_n(10_000);
        let report = analyzer
            .analyze(&series(|n| 1_000 + 3 * n * n, |n| 512 + 16 * n))
            .unwrap();
        assert_eq!(report.target_n, Some(10_000));
        assert_eq!(report.target_met(), Some(false));
        assert!(!report.meets_target(10_000));
        assert_eq!(
            report.check_target(10_000),
            Err(ScalingError::TargetNotMet {
                target: 10_000,
                n_max: report.n_max,
            })
        );
        assert!(report.check_target(1_000).is_ok());
        report.assert_n_max_at_least(1_000);
    }

    #[test]
    #[should_panic(expected = "predicted N_max")]
    fn assert_n_max_at_least_panics_below_target() {
        let report = ComplexityScalingAnalyzer::new()
            .analyze(&series(|n| 1_000 + 3 * n * n, |n| 512 + 16 * n))
            .unwrap();
        report.assert_n_max_at_least(100_000);
    }

    #[test]
    #[should_panic(expected = "NOT MET")]
    fn assert_target_met_panics_with_diagnostic() {
        let report = ComplexityScalingAnalyzer::new()
            .with_target_n(100_000)
            .analyze(&series(|n| 1_000 + 3 * n * n, |n| 512 + 16 * n))
            .unwrap();
        report.assert_target_met();
    }

    #[test]
    fn custom_limits_change_n_max() {
        let report = ComplexityScalingAnalyzer::new()
            .with_cpu_limit(21_000)
            .with_mem_limit(1_512)
            .analyze(&series(|n| 1_000 + 200 * n, |n| 512 + 10 * n))
            .unwrap();
        assert_eq!(report.n_max_cpu, 100);
        assert_eq!(report.n_max_mem, 100);
        assert_eq!(report.n_max, 100);
    }

    #[test]
    fn cost_already_over_limit_reports_zero_n_max() {
        let report = ComplexityScalingAnalyzer::new()
            .analyze(&series(|_| 200_000_000, |_| 1_024))
            .unwrap();
        assert_eq!(report.cpu_model(), GrowthModel::Constant);
        assert_eq!(report.n_max_cpu, 0);
        assert_eq!(report.n_max, 0);
    }

    #[test]
    fn unsorted_samples_are_sorted_in_report() {
        let mut samples = series(|n| 1_000 + 200 * n, |n| 512 + 10 * n);
        samples.reverse();
        let report = ComplexityScalingAnalyzer::new().analyze(&samples).unwrap();
        let sizes: Vec<u64> = report.samples.iter().map(|s| s.input_size).collect();
        assert_eq!(sizes, SIZES);
        assert_eq!(report.cpu_model(), GrowthModel::Linear);
    }

    #[test]
    fn markdown_and_json_exports_carry_the_diagnostic() {
        let report = ComplexityScalingAnalyzer::new()
            .with_target_n(100_000)
            .analyze(&series(|n| 1_000 + 3 * n * n, |n| 512 + 16 * n))
            .unwrap();

        let markdown = report.render_markdown();
        assert!(markdown.contains("O(N^2)"), "{markdown}");
        assert!(markdown.contains("super-linear: yes"), "{markdown}");
        assert!(markdown.contains("NOT MET"), "{markdown}");
        assert!(markdown.contains("| N | CPU insns |"), "{markdown}");
        assert!(markdown.contains("| 320 | 308200 |"), "{markdown}");
        assert!(report.to_table().contains("| 10 | 1300 |"));

        let json: serde_json::Value = serde_json::from_str(&report.to_json()).unwrap();
        assert_eq!(json["cpu_model"], "Quadratic");
        assert_eq!(json["cpu_model_notation"], "O(N^2)");
        assert_eq!(json["mem_model"], "Linear");
        assert_eq!(json["is_super_linear"], true);
        assert_eq!(json["target_met"], false);
        assert_eq!(json["n_max"], report.n_max);
        assert_eq!(json["samples"].as_array().unwrap().len(), SIZES.len());
        assert!(json["cpu_fit"]["r_squared"].as_f64().unwrap() > 0.999);
    }

    #[test]
    fn invalid_sample_sets_are_typed_errors() {
        let analyzer = ComplexityScalingAnalyzer::new();
        let one = vec![(
            10,
            BudgetSnapshot {
                cpu_insns: 1_000,
                mem_bytes: 512,
            },
        )];
        assert_eq!(
            analyzer.analyze(&one),
            Err(ScalingError::TooFewSamples {
                provided: 1,
                required: MIN_SAMPLES,
            })
        );
        assert_eq!(
            analyzer.analyze(&[]),
            Err(ScalingError::TooFewSamples {
                provided: 0,
                required: MIN_SAMPLES,
            })
        );

        let mut zero = series(|n| 1_000 + n, |_| 512);
        zero[0].0 = 0;
        assert_eq!(analyzer.analyze(&zero), Err(ScalingError::ZeroInputSize));

        let mut duplicate = series(|n| 1_000 + n, |_| 512);
        duplicate[1].0 = duplicate[0].0;
        assert_eq!(
            analyzer.analyze(&duplicate),
            Err(ScalingError::DuplicateInputSize(10))
        );
    }

    #[test]
    fn defaults_are_mainnet_limits() {
        let analyzer = ComplexityScalingAnalyzer::default();
        assert_eq!(analyzer.cpu_limit(), 100_000_000);
        assert_eq!(analyzer.mem_limit(), 40 * 1024 * 1024);
        assert_eq!(analyzer.target_n(), None);
        assert_eq!(GrowthModel::Quadratic.to_string(), "O(N^2)");
        assert!(GrowthModel::Constant < GrowthModel::Quadratic);
    }
}
