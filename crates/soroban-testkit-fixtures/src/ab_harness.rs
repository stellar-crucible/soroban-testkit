//! Twin-context A/B comparison harness for contract optimization and upgrades.
//!
//! [`AbComparisonHarness`] seeds two [`TestContext`] environments identically
//! (same clock, users and balances), runs the same sequence of steps on each,
//! compares return values, emitted events, storage observations and resource
//! deltas, and renders a side-by-side equivalence and gas-savings report.

use soroban_sdk::testutils::Events as _;
use soroban_sdk::Env;

use crate::builder::TestContextBuilder;
use crate::TestContext;

/// How strictly the two sides must agree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EquivalenceMode {
    /// Return values, event counts, state observations and storage must match.
    Strict,
    /// Only the observed state must match; return/event differences are shown
    /// but do not mark the run as divergent.
    BudgetOnly,
}

/// Resource usage captured for one step.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AbBudget {
    pub cpu_insns: u64,
    pub mem_bytes: u64,
}

impl AbBudget {
    fn capture(env: &Env) -> Self {
        let budget = env.cost_estimate().budget();
        Self {
            cpu_insns: budget.cpu_instruction_cost(),
            mem_bytes: budget.memory_bytes_cost(),
        }
    }
}

/// What one step returned and the state it left behind.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StepObservation {
    pub return_value: String,
    pub state: String,
}

impl StepObservation {
    pub fn new(return_value: impl Into<String>, state: impl Into<String>) -> Self {
        Self {
            return_value: return_value.into(),
            state: state.into(),
        }
    }
}

/// Which side of the comparison a step is running on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    A,
    B,
}

type StepRunner = Box<dyn Fn(&TestContext, Side) -> StepObservation>;

struct StepSpec {
    label: String,
    run: StepRunner,
}

/// Side-by-side outcome for one step.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AbStepOutcome {
    pub label: String,
    pub return_a: String,
    pub return_b: String,
    pub events_a: usize,
    pub events_b: usize,
    pub state_a: String,
    pub state_b: String,
    pub budget_a: AbBudget,
    pub budget_b: AbBudget,
    pub matches: bool,
}

impl AbStepOutcome {
    /// CPU instructions saved by side B relative to side A (negative = slower).
    pub fn cpu_savings(&self) -> i64 {
        self.budget_a.cpu_insns as i64 - self.budget_b.cpu_insns as i64
    }

    /// Memory bytes saved by side B relative to side A.
    pub fn mem_savings(&self) -> i64 {
        self.budget_a.mem_bytes as i64 - self.budget_b.mem_bytes as i64
    }
}

/// Complete A/B comparison report.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AbComparisonReport {
    pub mode: EquivalenceMode,
    pub steps: Vec<AbStepOutcome>,
    pub divergences: Vec<String>,
}

impl AbComparisonReport {
    pub fn equivalent(&self) -> bool {
        self.divergences.is_empty()
    }

    pub fn total_cpu_a(&self) -> u64 {
        self.steps.iter().map(|step| step.budget_a.cpu_insns).sum()
    }

    pub fn total_cpu_b(&self) -> u64 {
        self.steps.iter().map(|step| step.budget_b.cpu_insns).sum()
    }

    pub fn total_mem_a(&self) -> u64 {
        self.steps.iter().map(|step| step.budget_a.mem_bytes).sum()
    }

    pub fn total_mem_b(&self) -> u64 {
        self.steps.iter().map(|step| step.budget_b.mem_bytes).sum()
    }

    /// CPU savings of B over A across every step.
    pub fn total_cpu_savings(&self) -> i64 {
        self.total_cpu_a() as i64 - self.total_cpu_b() as i64
    }

    /// Renders a side-by-side report table with gas savings.
    pub fn render(&self) -> String {
        let mut out = String::from("| Step | A return | B return | Events A/B | CPU A | CPU B | CPU saved | Mem A | Mem B | Match |\n");
        out.push_str("|---|---|---|---|---|---|---|---|---|---|\n");
        for step in &self.steps {
            out.push_str(&format!(
                "| {} | {} | {} | {}/{} | {} | {} | {} | {} | {} | {} |\n",
                step.label,
                step.return_a,
                step.return_b,
                step.events_a,
                step.events_b,
                step.budget_a.cpu_insns,
                step.budget_b.cpu_insns,
                step.cpu_savings(),
                step.budget_a.mem_bytes,
                step.budget_b.mem_bytes,
                if step.matches { "yes" } else { "NO" }
            ));
        }
        out.push_str(&format!(
            "Total CPU A {}, B {}, saved {}. Total memory A {}, B {}, saved {}.\n",
            self.total_cpu_a(),
            self.total_cpu_b(),
            self.total_cpu_savings(),
            self.total_mem_a(),
            self.total_mem_b(),
            self.total_mem_a() as i64 - self.total_mem_b() as i64
        ));
        for divergence in &self.divergences {
            out.push_str(&format!("DIVERGENCE: {divergence}\n"));
        }
        out
    }

    #[track_caller]
    pub fn assert_equivalent(&self) {
        assert!(
            self.equivalent(),
            "A/B comparison diverged:\n{}",
            self.render()
        );
    }
}

/// Runs identical steps against twin contexts holding contract A and B.
pub struct AbComparisonHarness {
    pub ctx_a: TestContext,
    pub ctx_b: TestContext,
    mode: EquivalenceMode,
    steps: Vec<StepSpec>,
}

impl AbComparisonHarness {
    /// Creates two contexts with identical users, ledger sequence and timestamp.
    pub fn new(mode: EquivalenceMode) -> Self {
        Self::with_seed(mode, 3, 1_700_000_000, 100)
    }

    /// Creates twin contexts seeded with the given user count, timestamp and sequence.
    pub fn with_seed(mode: EquivalenceMode, users: usize, timestamp: u64, sequence: u32) -> Self {
        let mut ctx_a = TestContextBuilder::new().with_users(users).build();
        let mut ctx_b = TestContextBuilder::new().with_users(users).build();
        ctx_a.set_timestamp(timestamp);
        ctx_b.set_timestamp(timestamp);
        if sequence > 0 {
            ctx_a.advance_ledger(sequence);
            ctx_b.advance_ledger(sequence);
        }
        Self {
            ctx_a,
            ctx_b,
            mode,
            steps: Vec::new(),
        }
    }

    /// Applies the same seeding step to both contexts.
    pub fn seed<F>(&mut self, mut seed: F) -> &mut Self
    where
        F: FnMut(&mut TestContext, Side),
    {
        seed(&mut self.ctx_a, Side::A);
        seed(&mut self.ctx_b, Side::B);
        self
    }

    /// Registers a step executed on both sides.
    pub fn add_step<F>(&mut self, label: &str, run: F) -> &mut Self
    where
        F: Fn(&TestContext, Side) -> StepObservation + 'static,
    {
        self.steps.push(StepSpec {
            label: label.to_string(),
            run: Box::new(run),
        });
        self
    }

    /// Runs all steps and builds the comparison report.
    pub fn run(&self) -> AbComparisonReport {
        let mut outcomes = Vec::new();
        let mut divergences = Vec::new();
        for step in &self.steps {
            self.ctx_a.env.cost_estimate().budget().reset_tracker();
            let obs_a = (step.run)(&self.ctx_a, Side::A);
            let events_a = self.ctx_a.env.events().all().events().len();
            let budget_a = AbBudget::capture(&self.ctx_a.env);

            self.ctx_b.env.cost_estimate().budget().reset_tracker();
            let obs_b = (step.run)(&self.ctx_b, Side::B);
            let events_b = self.ctx_b.env.events().all().events().len();
            let budget_b = AbBudget::capture(&self.ctx_b.env);

            let match_return = obs_a.return_value == obs_b.return_value;
            let match_events = events_a == events_b;
            let match_state = obs_a.state == obs_b.state;
            let matches = match self.mode {
                EquivalenceMode::Strict => match_return && match_events && match_state,
                EquivalenceMode::BudgetOnly => match_state,
            };
            if !matches {
                divergences.push(format!(
                    "step `{}`: return A=`{}` B=`{}`, events A={events_a} B={events_b}, state A=`{}` B=`{}`",
                    step.label, obs_a.return_value, obs_b.return_value, obs_a.state, obs_b.state
                ));
            }
            outcomes.push(AbStepOutcome {
                label: step.label.clone(),
                return_a: obs_a.return_value,
                return_b: obs_b.return_value,
                events_a,
                events_b,
                state_a: obs_a.state,
                state_b: obs_b.state,
                budget_a,
                budget_b,
                matches,
            });
        }
        AbComparisonReport {
            mode: self.mode,
            steps: outcomes,
            divergences,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use soroban_sdk::{contract, contractimpl, Env};

    #[contract]
    pub struct NaiveSum;

    #[contractimpl]
    impl NaiveSum {
        pub fn sum(env: Env, n: u32) -> u64 {
            let mut total = 0u64;
            for i in 0..=n {
                total += u64::from(i);
                env.storage()
                    .instance()
                    .set(&soroban_sdk::symbol_short!("acc"), &total);
            }
            total
        }
    }

    #[contract]
    pub struct ClosedFormSum;

    #[contractimpl]
    impl ClosedFormSum {
        pub fn sum(env: Env, n: u32) -> u64 {
            let n = u64::from(n);
            let total = n * (n + 1) / 2;
            env.storage()
                .instance()
                .set(&soroban_sdk::symbol_short!("acc"), &total);
            total
        }
    }

    #[contract]
    pub struct DivergentSum;

    #[contractimpl]
    impl DivergentSum {
        pub fn sum(_env: Env, n: u32) -> u64 {
            let n = u64::from(n);
            n * (n + 1) / 2 + 1
        }
    }

    #[test]
    fn compares_unoptimized_and_optimized_contracts_side_by_side() {
        let mut harness = AbComparisonHarness::new(EquivalenceMode::Strict);
        let mut id_a = None;
        let mut id_b = None;
        harness.seed(|ctx, side| match side {
            Side::A => id_a = Some(ctx.env.register(NaiveSum, ())),
            Side::B => id_b = Some(ctx.env.register(ClosedFormSum, ())),
        });
        let id_a = id_a.unwrap();
        let id_b = id_b.unwrap();
        let a = id_a.clone();
        let b = id_b.clone();
        harness.add_step("sum(100)", move |ctx, side| {
            let value = match side {
                Side::A => NaiveSumClient::new(&ctx.env, &a).sum(&100),
                Side::B => ClosedFormSumClient::new(&ctx.env, &b).sum(&100),
            };
            StepObservation::new(value.to_string(), value.to_string())
        });
        let a = id_a.clone();
        let b = id_b.clone();
        harness.add_step("sum(1000)", move |ctx, side| {
            let value = match side {
                Side::A => NaiveSumClient::new(&ctx.env, &a).sum(&1000),
                Side::B => ClosedFormSumClient::new(&ctx.env, &b).sum(&1000),
            };
            StepObservation::new(value.to_string(), value.to_string())
        });

        let report = harness.run();
        report.assert_equivalent();
        assert_eq!(report.steps.len(), 2);
        assert!(report.total_cpu_savings() > 0, "{}", report.render());
        let rendered = report.render();
        assert!(rendered.contains("| Step |"));
        assert!(rendered.contains("sum(1000)"));
    }

    #[test]
    fn detects_return_value_divergence_in_strict_mode() {
        let mut harness = AbComparisonHarness::new(EquivalenceMode::Strict);
        let mut id_a = None;
        let mut id_b = None;
        harness.seed(|ctx, side| match side {
            Side::A => id_a = Some(ctx.env.register(NaiveSum, ())),
            Side::B => id_b = Some(ctx.env.register(DivergentSum, ())),
        });
        let a = id_a.unwrap();
        let b = id_b.unwrap();
        harness.add_step("sum(10)", move |ctx, side| {
            let value = match side {
                Side::A => NaiveSumClient::new(&ctx.env, &a).sum(&10),
                Side::B => DivergentSumClient::new(&ctx.env, &b).sum(&10),
            };
            StepObservation::new(value.to_string(), value.to_string())
        });
        let report = harness.run();
        assert!(!report.equivalent());
        assert_eq!(report.divergences.len(), 1);
        assert!(report.render().contains("DIVERGENCE"));
    }

    #[test]
    fn budget_only_mode_ignores_return_differences() {
        let mut harness = AbComparisonHarness::new(EquivalenceMode::BudgetOnly);
        let mut id_a = None;
        let mut id_b = None;
        harness.seed(|ctx, side| match side {
            Side::A => id_a = Some(ctx.env.register(NaiveSum, ())),
            Side::B => id_b = Some(ctx.env.register(DivergentSum, ())),
        });
        let a = id_a.unwrap();
        let b = id_b.unwrap();
        harness.add_step("sum(10)", move |ctx, side| {
            let value = match side {
                Side::A => NaiveSumClient::new(&ctx.env, &a).sum(&10),
                Side::B => DivergentSumClient::new(&ctx.env, &b).sum(&10),
            };
            StepObservation::new(value.to_string(), "same-state".to_string())
        });
        let report = harness.run();
        assert!(report.equivalent());
        assert_ne!(report.steps[0].return_a, report.steps[0].return_b);
    }
}
