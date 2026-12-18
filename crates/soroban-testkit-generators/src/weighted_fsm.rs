//! Weighted state-machine fuzzing with transition-coverage tracking.
//!
//! Uniformly random state machines rarely reach deep protocol states: a
//! liquidation needs deposit, borrow and a price drop to line up first, and a
//! uniform sampler picks that one path out of dozens each step. This module
//! lets a test describe *when* an action matters through state-dependent
//! weights, replays deterministically from a seed, and reports exactly which
//! action variants and state transitions a fuzz run never exercised.
//!
//! The pieces:
//!
//! * [`WeightedTransitionTable`] registers action variants with a base weight
//!   plus an optional boost closure evaluated against the current model
//!   state. A zero effective weight removes the action from consideration for
//!   that step entirely.
//! * [`WeightedRng`] is a tiny deterministic generator, so a seed fully
//!   determines a run: same machine, same table, same seed, same action
//!   sequence.
//! * [`TransitionCoverage`] accumulates hit counts per action variant and per
//!   `(state, action)` transition, and reports the variants and transitions a
//!   run never visited.
//! * [`WeightedFsmRunner`] drives any [`SorobanStateMachine`] through the
//!   table, checking preconditions and invariants at every step, and returns a
//!   [`WeightedFsmReport`] with the coverage it achieved.

use std::collections::HashMap;
use std::fmt::Debug;
use std::hash::Hash;
use std::marker::PhantomData;

use crate::state_machine::SorobanStateMachine;

/// A deterministic xorshift64* generator, so a seed replays a run exactly.
pub struct WeightedRng {
    state: u64,
}

impl WeightedRng {
    /// A generator for `seed`. Zero is folded to a non-zero state.
    pub fn new(seed: u64) -> Self {
        Self {
            state: seed ^ 0x9E37_79B9_7F4A_7C15 | 1,
        }
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.state = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// A value in `0..bound`, or 0 when `bound` is 0.
    fn below(&mut self, bound: u64) -> u64 {
        if bound == 0 {
            0
        } else {
            self.next_u64() % bound
        }
    }
}

/// A state-aware weight, evaluated against the model state each step.
type StateBoost<State> = Box<dyn Fn(&State) -> u32>;

struct TransitionEntry<State, Action> {
    action: Action,
    base_weight: u32,
    boost: Option<StateBoost<State>>,
}

/// Action variants with state-dependent weights.
///
/// An action registered with only a base weight weighs that much in every
/// state. An action registered with (or later given) a boost closure is
/// re-weighed against the model state each time the table picks an action, so
/// a weight can change as the fuzz run wanders — for example boosting
/// `Liquidate` only while an underwater position exists. The boost's value is
/// the action's whole weight in that state, so a boost returning zero gates
/// the action out of that step entirely.
pub struct WeightedTransitionTable<State, Action> {
    entries: Vec<TransitionEntry<State, Action>>,
    _state: PhantomData<State>,
}

impl<State, Action> WeightedTransitionTable<State, Action>
where
    Action: Clone + PartialEq,
{
    /// An empty table; no action can be chosen until one is registered.
    pub fn new() -> Self {
        Self {
            entries: Vec::new(),
            _state: PhantomData,
        }
    }

    /// Register `action` with a constant weight.
    pub fn with_action(mut self, action: Action, base_weight: u32) -> Self {
        self.entries.push(TransitionEntry {
            action,
            base_weight,
            boost: None,
        });
        self
    }

    /// Register `action` with a base weight plus a boost evaluated against the
    /// current model state each step.
    pub fn with_boosted_action<F>(mut self, action: Action, base_weight: u32, boost: F) -> Self
    where
        F: Fn(&State) -> u32 + 'static,
    {
        self.entries.push(TransitionEntry {
            action,
            base_weight,
            boost: Some(Box::new(boost)),
        });
        self
    }

    /// Attach or replace the state-dependent boost of an already registered
    /// action. Panics when the action was never registered, since a boost for
    /// an unknown variant is always a wiring mistake.
    pub fn set_boost<F>(mut self, action: &Action, boost: F) -> Self
    where
        F: Fn(&State) -> u32 + 'static,
    {
        let entry = self
            .entries
            .iter_mut()
            .find(|entry| &entry.action == action)
            .unwrap_or_else(|| panic!("boost registered for an action the table does not hold"));
        entry.boost = Some(Box::new(boost));
        self
    }

    /// The registered action variants, in registration order.
    pub fn actions(&self) -> Vec<&Action> {
        self.entries.iter().map(|entry| &entry.action).collect()
    }

    /// Whether `action` is registered.
    pub fn contains(&self, action: &Action) -> bool {
        self.entries.iter().any(|entry| &entry.action == action)
    }

    fn entry(&self, action: &Action) -> Option<&TransitionEntry<State, Action>> {
        self.entries.iter().find(|entry| &entry.action == action)
    }

    /// The weight of `action` in `state`: the boost's value when the action
    /// has one, otherwise its base weight. Zero for unknown actions.
    pub fn effective_weight(&self, state: &State, action: &Action) -> Option<u32> {
        self.entry(action).map(|entry| match &entry.boost {
            Some(boost) => boost(state),
            None => entry.base_weight,
        })
    }

    /// The summed effective weight of every registered action in `state`.
    /// Zero means no action is eligible in that state.
    pub fn total_weight(&self, state: &State) -> u128 {
        self.entries
            .iter()
            .map(|entry| {
                u128::from(match &entry.boost {
                    Some(boost) => boost(state),
                    None => entry.base_weight,
                })
            })
            .sum()
    }

    /// Pick an eligible action for `state`, weighted by effective weight.
    ///
    /// Returns `None` when the table is empty or every action weighs zero in
    /// that state.
    pub fn choose<'a>(&'a self, state: &State, rng: &mut WeightedRng) -> Option<&'a Action> {
        let total = self.total_weight(state);
        if total == 0 || total > u64::MAX as u128 {
            return None;
        }
        let mut ticket = rng.below(total as u64) as u128;
        for entry in &self.entries {
            let weight = u128::from(match &entry.boost {
                Some(boost) => boost(state),
                None => entry.base_weight,
            });
            if ticket < weight {
                return Some(&entry.action);
            }
            ticket -= weight;
        }
        // Unreachable while the weights summed above match this walk.
        self.entries.last().map(|entry| &entry.action)
    }
}

impl<State, Action> Default for WeightedTransitionTable<State, Action>
where
    Action: Clone + PartialEq,
{
    fn default() -> Self {
        Self::new()
    }
}

/// Hit counts per action variant and per `(state, action)` transition across
/// one or many fuzz runs.
///
/// Clone it between runs to keep accumulating, or read several runs out of
/// one coverage object: entries only ever count up.
pub struct TransitionCoverage<State, Action> {
    registered: Vec<Action>,
    action_hits: HashMap<Action, u64>,
    transition_hits: HashMap<(State, Action), u64>,
    state_visits: HashMap<State, u64>,
    total_transitions: u64,
}

impl<State, Action> TransitionCoverage<State, Action>
where
    State: Clone + Hash + Eq,
    Action: Clone + Hash + Eq + Debug,
{
    /// Coverage tracking every action variant registered in `table`.
    pub fn for_table(table: &WeightedTransitionTable<State, Action>) -> Self {
        Self {
            registered: table.actions().into_iter().cloned().collect(),
            action_hits: HashMap::new(),
            transition_hits: HashMap::new(),
            state_visits: HashMap::new(),
            total_transitions: 0,
        }
    }

    /// Record that `action` fired while the model was in `from`.
    pub fn record(&mut self, from: &State, action: &Action) {
        *self.action_hits.entry(action.clone()).or_insert(0) += 1;
        *self
            .transition_hits
            .entry((from.clone(), action.clone()))
            .or_insert(0) += 1;
        *self.state_visits.entry(from.clone()).or_insert(0) += 1;
        self.total_transitions += 1;
    }

    /// Merge `other` into `self`, so hit counts span both runs.
    pub fn merge(&mut self, other: Self) {
        for action in other.registered {
            if !self.registered.contains(&action) {
                self.registered.push(action);
            }
        }
        for (action, hits) in other.action_hits {
            *self.action_hits.entry(action).or_insert(0) += hits;
        }
        for (transition, hits) in other.transition_hits {
            *self.transition_hits.entry(transition).or_insert(0) += hits;
        }
        for (state, visits) in other.state_visits {
            *self.state_visits.entry(state).or_insert(0) += visits;
        }
        self.total_transitions += other.total_transitions;
    }

    /// How many times `action` fired.
    pub fn hits(&self, action: &Action) -> u64 {
        self.action_hits.get(action).copied().unwrap_or(0)
    }

    /// How many times the `from -> action` transition fired.
    pub fn transition_hits(&self, from: &State, action: &Action) -> u64 {
        self.transition_hits
            .get(&(from.clone(), action.clone()))
            .copied()
            .unwrap_or(0)
    }

    /// How many distinct model states a transition fired from.
    pub fn visited_states(&self) -> usize {
        self.state_visits.len()
    }

    /// How many transitions fired in total.
    pub fn total_transitions(&self) -> u64 {
        self.total_transitions
    }

    /// The registered variants that never fired.
    pub fn unvisited_actions(&self) -> Vec<&Action> {
        self.registered
            .iter()
            .filter(|action| !self.action_hits.contains_key(action))
            .collect()
    }

    /// The `(state, action)` pairs that never fired, over the states the run
    /// actually reached. Reading this list is how a run finds the branches it
    /// still owes coverage to.
    pub fn unvisited_transitions(&self) -> Vec<(&State, &Action)> {
        let mut unvisited = Vec::new();
        for (state, _) in self.state_visits.iter() {
            for action in &self.registered {
                if !self
                    .transition_hits
                    .contains_key(&(state.clone(), action.clone()))
                {
                    unvisited.push((state, action));
                }
            }
        }
        unvisited
    }

    /// A markdown table of hit counts per action variant, followed by the
    /// unvisited variants and unvisited transitions of the run.
    pub fn to_markdown(&self) -> String {
        let mut out = String::from("## Transition Coverage\n\n");
        out.push_str("| Action | Hits |\n|--------|-----:|\n");
        for action in &self.registered {
            out.push_str(&format!(
                "| {:?} | {} |\n",
                action,
                self.action_hits.get(action).copied().unwrap_or(0)
            ));
        }
        out.push_str(&format!(
            "\nTotal transitions: {}, distinct states visited: {}.\n",
            self.total_transitions,
            self.state_visits.len()
        ));
        let unvisited = self.unvisited_actions();
        if unvisited.is_empty() {
            out.push_str("\nEvery registered action variant fired at least once.\n");
        } else {
            out.push_str("\nUnvisited action variants:\n");
            for action in unvisited {
                out.push_str(&format!("- {:?}\n", action));
            }
        }
        let missing = self.unvisited_transitions();
        if missing.is_empty() {
            out.push_str("Every action fired from every state the run reached.\n");
        } else {
            out.push_str(&format!(
                "Unvisited state transitions among reached states: {}\n",
                missing.len()
            ));
        }
        out
    }
}

/// What a weighted fuzz run did: the coverage it achieved, how many actions
/// executed, and how many candidates were rejected by preconditions.
pub struct WeightedFsmReport<State, Action> {
    coverage: TransitionCoverage<State, Action>,
    steps_executed: usize,
    skipped_preconditions: usize,
}

impl<State, Action> WeightedFsmReport<State, Action>
where
    State: Clone + Hash + Eq,
    Action: Clone + Hash + Eq + Debug,
{
    /// The run's coverage.
    pub fn coverage(&self) -> &TransitionCoverage<State, Action> {
        &self.coverage
    }

    /// How many actions executed against the contract.
    pub fn steps_executed(&self) -> usize {
        self.steps_executed
    }

    /// How many chosen candidates a precondition rejected.
    pub fn skipped_preconditions(&self) -> usize {
        self.skipped_preconditions
    }

    /// Whether every registered action variant fired at least once.
    pub fn covered_every_action(&self) -> bool {
        self.coverage.unvisited_actions().is_empty()
    }

    /// The coverage summary as markdown, for failure messages and reports.
    pub fn to_markdown(&self) -> String {
        self.coverage.to_markdown()
    }
}

/// Drives a [`SorobanStateMachine`] using state-dependent action weights.
///
/// Unlike the uniform generator behind
/// [`SorobanStateMachineRunner`](crate::state_machine::SorobanStateMachineRunner),
/// which samples actions from the model state it started with, this runner
/// re-evaluates the table against the model after every step. Deep states whose
/// prerequisites only compound (deposit, borrow, price drop, liquidate) stop
/// being low-probability coincidences: boost the action while its
/// preconditions hold and the walk heads there.
pub struct WeightedFsmRunner<SM: SorobanStateMachine> {
    machine: SM,
    table: WeightedTransitionTable<SM::Model, SM::Action>,
    seed: u64,
    max_steps: usize,
}

impl<SM> WeightedFsmRunner<SM>
where
    SM: SorobanStateMachine,
    SM::Model: Clone + Debug + Hash + Eq,
    SM::Action: Clone + Debug + Hash + Eq,
{
    /// Run `machine` with `table` selecting every action.
    pub fn new(machine: SM, table: WeightedTransitionTable<SM::Model, SM::Action>) -> Self {
        Self {
            machine,
            table,
            seed: 0x5EED_0000_0000_0001,
            max_steps: 32,
        }
    }

    /// The seed a run replays from.
    pub fn seed(mut self, seed: u64) -> Self {
        self.seed = seed;
        self
    }

    /// How many executed actions a run is capped at.
    pub fn max_steps(mut self, max_steps: usize) -> Self {
        self.max_steps = max_steps;
        self
    }

    /// Run the machine, returning its coverage, or the first invariant or
    /// execution failure together with the coverage achieved so far.
    pub fn run(&self) -> Result<WeightedFsmReport<SM::Model, SM::Action>, String> {
        let mut rng = WeightedRng::new(self.seed);
        let mut model = self.machine.initial_model();
        let mut context = self.machine.create_context();
        let mut coverage = TransitionCoverage::for_table(&self.table);

        let mut steps = 0usize;
        let mut skipped = 0usize;
        // Precondition rejects consume attempts, so a run whose table keeps
        // proposing ineligible actions still terminates.
        let attempts = self.max_steps.saturating_mul(4).max(8);

        for _ in 0..attempts {
            if steps >= self.max_steps {
                break;
            }
            let action = match self.table.choose(&model, &mut rng) {
                Some(action) => action.clone(),
                None => break,
            };
            if !self.machine.check_precondition(&model, &action) {
                skipped += 1;
                continue;
            }
            coverage.record(&model, &action);
            self.machine
                .execute(&mut context, &action)
                .map_err(|e| format!("{e}\n{}", coverage.to_markdown()))?;
            self.machine.apply_to_model(&mut model, &action);
            steps += 1;
            self.machine
                .check_invariant(&model, &context)
                .map_err(|e| format!("{e}\n{}", coverage.to_markdown()))?;
        }

        Ok(WeightedFsmReport {
            coverage,
            steps_executed: steps,
            skipped_preconditions: skipped,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    /// A CDP-shaped model: the three facts that gate an action.
    #[derive(Clone, Debug, Default, Hash, Eq, PartialEq)]
    struct Model {
        collateral: i128,
        debt: i128,
        underwater: bool,
        liquidated: bool,
    }

    #[derive(Clone, Debug, Hash, Eq, PartialEq)]
    enum Action {
        Deposit,
        Borrow,
        PriceDrop,
        Liquidate,
        Settle,
    }

    /// Records executed actions instead of calling a contract.
    #[derive(Clone, Debug)]
    struct Machine {
        executed: std::sync::Arc<std::sync::Mutex<Vec<Action>>>,
    }

    impl SorobanStateMachine for Machine {
        type Action = Action;
        type Model = Model;
        type Context = ();

        fn generate_action(
            &self,
            model: &Self::Model,
        ) -> proptest::strategy::BoxedStrategy<Action> {
            // Only Liquidate is reachable when the position is underwater;
            // Settle only after a liquidation. The weighted runner below never
            // calls this, which is the point of the module.
            let action = if model.liquidated {
                Action::Settle
            } else if model.underwater {
                Action::Liquidate
            } else if model.collateral > 0 && model.debt == 0 {
                Action::Borrow
            } else {
                Action::Deposit
            };
            proptest::strategy::Just(action).boxed()
        }

        fn check_precondition(&self, model: &Self::Model, action: &Self::Action) -> bool {
            match action {
                Action::Deposit => model.collateral == 0 && !model.liquidated,
                Action::Borrow => model.collateral > 0 && model.debt == 0 && !model.liquidated,
                Action::PriceDrop => model.debt > 0 && !model.liquidated,
                Action::Liquidate => model.underwater,
                Action::Settle => model.liquidated,
            }
        }

        fn execute(&self, _context: &mut (), action: &Self::Action) -> Result<(), String> {
            self.executed.lock().unwrap().push(action.clone());
            Ok(())
        }

        fn apply_to_model(&self, model: &mut Self::Model, action: &Self::Action) {
            match action {
                Action::Deposit => model.collateral = 1_000,
                Action::Borrow => model.debt = 600,
                Action::PriceDrop => model.underwater = true,
                Action::Liquidate => {
                    model.liquidated = true;
                    model.underwater = false;
                    model.debt = 0;
                }
                Action::Settle => {
                    // Settlement closes the epoch: the walk starts a fresh
                    // position, so deep actions recur instead of firing once.
                    *model = Model::default();
                }
            }
        }

        fn check_invariant(
            &self,
            model: &Self::Model,
            _context: &(),
        ) -> proptest::test_runner::TestCaseResult {
            proptest::prop_assert!(!(model.liquidated && model.underwater));
            Ok(())
        }

        fn initial_model(&self) -> Self::Model {
            Model::default()
        }

        fn create_context(&self) -> Self::Context {}
    }

    fn machine() -> Machine {
        Machine {
            executed: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
        }
    }

    /// Deposit and Borrow can always fire; the deep actions only weigh
    /// something once their prerequisites exist.
    fn boosted_table() -> WeightedTransitionTable<Model, Action> {
        WeightedTransitionTable::new()
            .with_action(Action::Deposit, 1)
            .with_boosted_action(
                Action::Borrow,
                1,
                |model: &Model| {
                    if model.collateral > 0 {
                        9
                    } else {
                        0
                    }
                },
            )
            .with_boosted_action(
                Action::PriceDrop,
                1,
                |model: &Model| {
                    if model.debt > 0 {
                        9
                    } else {
                        0
                    }
                },
            )
            .with_boosted_action(
                Action::Liquidate,
                0,
                |model: &Model| {
                    if model.underwater {
                        50
                    } else {
                        0
                    }
                },
            )
            .with_boosted_action(
                Action::Settle,
                0,
                |model: &Model| {
                    if model.liquidated {
                        50
                    } else {
                        0
                    }
                },
            )
    }

    fn uniform_table() -> WeightedTransitionTable<Model, Action> {
        WeightedTransitionTable::new()
            .with_action(Action::Deposit, 1)
            .with_action(Action::Borrow, 1)
            .with_action(Action::PriceDrop, 1)
            .with_action(Action::Liquidate, 1)
            .with_action(Action::Settle, 1)
    }

    #[test]
    fn boosting_deep_actions_reaches_them_where_uniform_walks_do_not() {
        let seeds = [7u64, 42, 2_024, 90_210];
        let mut weighted_liquidations = 0u64;
        let mut uniform_liquidations = 0u64;

        for &seed in &seeds {
            let weighted = WeightedFsmRunner::new(machine(), boosted_table())
                .seed(seed)
                .max_steps(24)
                .run()
                .unwrap();
            let uniform = WeightedFsmRunner::new(machine(), uniform_table())
                .seed(seed)
                .max_steps(24)
                .run()
                .unwrap();

            assert!(
                weighted.covered_every_action(),
                "{}",
                weighted.to_markdown()
            );
            weighted_liquidations += weighted.coverage().hits(&Action::Liquidate);
            uniform_liquidations += uniform.coverage().hits(&Action::Liquidate);
        }

        assert!(
            weighted_liquidations > uniform_liquidations,
            "boosting Liquidate while underwater must beat uniform sampling: \
             weighted {weighted_liquidations}, uniform {uniform_liquidations}"
        );
    }

    #[test]
    fn the_same_seed_replays_the_same_action_sequence() {
        let first = machine();
        let second = machine();

        let report_one = WeightedFsmRunner::new(first.clone(), boosted_table())
            .seed(99)
            .max_steps(20)
            .run()
            .unwrap();
        let report_two = WeightedFsmRunner::new(second.clone(), boosted_table())
            .seed(99)
            .max_steps(20)
            .run()
            .unwrap();

        let one = first.executed.lock().unwrap().clone();
        let two = second.executed.lock().unwrap().clone();
        assert_eq!(one, two);
        assert_eq!(report_one.steps_executed(), report_two.steps_executed());
        for action in boosted_table().actions() {
            assert_eq!(
                report_one.coverage().hits(action),
                report_two.coverage().hits(action)
            );
        }
    }

    #[test]
    fn a_different_seed_produces_a_different_walk() {
        // The underlying streams diverge immediately...
        let mut one = WeightedRng::new(1);
        let mut two = WeightedRng::new(2);
        assert_ne!(one.next_u64(), two.next_u64());

        // ...so across seeds the walks cannot all share one action prefix.
        let mut prefixes = std::collections::HashSet::new();
        for seed in 1u64..=16 {
            let machine = machine();
            let table = boosted_table();
            WeightedFsmRunner::new(machine.clone(), table)
                .seed(seed)
                .max_steps(24)
                .run()
                .unwrap();
            let executed = machine.executed.lock().unwrap().clone();
            let prefix: Vec<Action> = executed
                .into_iter()
                .take_while(|action| *action != Action::Settle)
                .chain(std::iter::once(Action::Settle))
                .collect();
            prefixes.insert(prefix);
        }
        assert!(
            prefixes.len() > 1,
            "16 seeds produced one identical walk: {prefixes:?}"
        );
    }

    #[test]
    fn a_zero_effective_weight_never_selects_its_action() {
        let mut rng = WeightedRng::new(5);
        let table = boosted_table();

        // Liquidate weighs nothing while nothing is underwater.
        let empty = Model::default();
        assert_eq!(table.total_weight(&empty), 1);
        for _ in 0..1_000 {
            let chosen = table.choose(&empty, &mut rng).unwrap();
            assert_ne!(chosen, &Action::Liquidate);
            assert_ne!(chosen, &Action::Settle);
        }

        // Boosted to zero, an action stays unselectable even in the state its
        // base weight would otherwise apply in.
        let gated = WeightedTransitionTable::<Model, Action>::new()
            .with_boosted_action(Action::Deposit, 5, |_| 0)
            .with_action(Action::Borrow, 1);
        let report = WeightedFsmRunner::new(machine(), gated)
            .seed(11)
            .max_steps(16)
            .run()
            .unwrap();
        assert_eq!(report.coverage().hits(&Action::Deposit), 0);
        assert_eq!(report.coverage().total_transitions(), 0);
        assert_eq!(
            report.coverage().unvisited_actions(),
            vec![&Action::Deposit, &Action::Borrow]
        );
    }

    #[test]
    fn an_empty_or_fully_gated_table_selects_nothing() {
        let empty: WeightedTransitionTable<Model, Action> = WeightedTransitionTable::new();
        let mut rng = WeightedRng::new(3);
        assert!(empty.choose(&Model::default(), &mut rng).is_none());
        assert_eq!(empty.total_weight(&Model::default()), 0);

        let gated = WeightedTransitionTable::<Model, Action>::new()
            .with_action(Action::Deposit, 0)
            .with_action(Action::Borrow, 0);
        assert!(gated.choose(&Model::default(), &mut rng).is_none());
    }

    #[test]
    fn coverage_reports_hits_per_variant_and_the_unvisited_rest() {
        let table = boosted_table();
        let mut coverage = TransitionCoverage::for_table(&table);

        let funded = Model {
            collateral: 1_000,
            ..Model::default()
        };
        let indebted = Model {
            collateral: 1_000,
            debt: 600,
            ..Model::default()
        };
        coverage.record(&Model::default(), &Action::Deposit);
        coverage.record(&funded, &Action::Borrow);
        coverage.record(&funded, &Action::Borrow);
        coverage.record(&indebted, &Action::PriceDrop);

        assert_eq!(coverage.hits(&Action::Borrow), 2);
        assert_eq!(coverage.transition_hits(&funded, &Action::Borrow), 2);
        assert_eq!(coverage.total_transitions(), 4);
        assert_eq!(coverage.visited_states(), 3);
        assert_eq!(
            coverage.unvisited_actions(),
            vec![&Action::Liquidate, &Action::Settle]
        );

        let markdown = coverage.to_markdown();
        assert!(markdown.contains("## Transition Coverage"), "{markdown}");
        assert!(markdown.contains("| Deposit | 1 |"), "{markdown}");
        assert!(markdown.contains("Unvisited action variants"), "{markdown}");
        assert!(markdown.contains("- Liquidate"), "{markdown}");
        assert!(
            markdown.contains("Unvisited state transitions among reached states:"),
            "{markdown}"
        );
        assert!(!coverage.unvisited_transitions().is_empty());
    }

    #[test]
    fn set_boost_overrides_the_boost_registered_with_the_action() {
        let table = boosted_table().set_boost(&Action::Liquidate, |_| 0);
        assert_eq!(
            table.effective_weight(&Model::default(), &Action::Liquidate),
            Some(0)
        );
        let underwater = Model {
            underwater: true,
            ..Model::default()
        };
        assert_eq!(
            table.effective_weight(&underwater, &Action::Liquidate),
            Some(0)
        );
        assert!(table.contains(&Action::Liquidate));
        assert_eq!(table.actions().len(), 5);
    }

    #[test]
    fn coverage_merges_runs_into_one_histogram() {
        let table = boosted_table();
        let mut combined = TransitionCoverage::for_table(&table);
        let mut first = TransitionCoverage::for_table(&table);
        let mut second = TransitionCoverage::for_table(&table);

        first.record(&Model::default(), &Action::Deposit);
        second.record(&Model::default(), &Action::Deposit);
        second.record(&Model::default(), &Action::Borrow);

        combined.merge(first);
        combined.merge(second);

        assert_eq!(combined.hits(&Action::Deposit), 2);
        assert_eq!(combined.hits(&Action::Borrow), 1);
        assert_eq!(combined.total_transitions(), 3);
        assert_eq!(
            combined.unvisited_actions(),
            vec![&Action::PriceDrop, &Action::Liquidate, &Action::Settle]
        );
    }

    #[test]
    fn preconditions_skip_ineligible_candidates_without_counting_steps() {
        // Everything weighs something, but only Deposit is eligible in the
        // initial model, so Borrow attempts are counted as skips.
        let table = WeightedTransitionTable::<Model, Action>::new()
            .with_action(Action::Deposit, 1)
            .with_action(Action::Borrow, 1);
        let report = WeightedFsmRunner::new(machine(), table)
            .seed(4)
            .max_steps(4)
            .run()
            .unwrap();

        assert!(report.steps_executed() >= 1);
        assert!(report.steps_executed() <= 4);
        assert_eq!(
            report.coverage().hits(&Action::Deposit) + report.coverage().hits(&Action::Borrow),
            report.steps_executed() as u64
        );
        assert!(report.coverage().hits(&Action::Deposit) >= 1);
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(32))]

        /// Any seed replays exactly, and the boosted walk always reaches the
        /// liquidation and settlement deep states within a bounded run.
        #[test]
        fn prop_boosted_runs_replay_and_reach_deep_states(seed in any::<u64>()) {
            let first = machine();
            let second = machine();

            let report_one = WeightedFsmRunner::new(first.clone(), boosted_table())
                .seed(seed)
                .max_steps(24)
                .run()
                .unwrap();
            let report_two = WeightedFsmRunner::new(second.clone(), boosted_table())
                .seed(seed)
                .max_steps(24)
                .run()
                .unwrap();

            prop_assert_eq!(
                first.executed.lock().unwrap().clone(),
                second.executed.lock().unwrap().clone()
            );
            prop_assert_eq!(report_one.steps_executed(), report_two.steps_executed());
            prop_assert!(report_one.covered_every_action(), "{}", report_one.to_markdown());
            prop_assert!(report_one.coverage().hits(&Action::Liquidate) >= 1);
            prop_assert!(report_one.coverage().hits(&Action::Settle) >= 1);
            prop_assert!(report_one.coverage().total_transitions() > 0);
        }

        /// Zero-weight gating holds for every seed: a boost of zero keeps an
        /// action out of the histogram no matter how the walk goes.
        #[test]
        fn prop_zero_weight_actions_never_fire(seed in any::<u64>()) {
            let gated = WeightedTransitionTable::<Model, Action>::new()
                .with_boosted_action(Action::Deposit, 3, |_: &Model| 0)
                .with_action(Action::Borrow, 1)
                .with_boosted_action(Action::PriceDrop, 1, |_: &Model| 0);

            let report = WeightedFsmRunner::new(machine(), gated)
                .seed(seed)
                .max_steps(16)
                .run()
                .unwrap();

            prop_assert_eq!(report.coverage().hits(&Action::Deposit), 0);
            prop_assert_eq!(report.coverage().hits(&Action::PriceDrop), 0);
            prop_assert_eq!(report.coverage().total_transitions(), 0);
            prop_assert_eq!(
                report.coverage().unvisited_actions(),
                vec![&Action::Deposit, &Action::Borrow, &Action::PriceDrop]
            );
        }

        /// Effective weights follow the state: the boost value when an action
        /// has one, the base weight otherwise, summed consistently.
        #[test]
        fn prop_effective_weight_reflects_state_boosts(
            collateral in -1i128..=1_000,
            debt in -1i128..=600,
            underwater in any::<bool>(),
            liquidated in any::<bool>(),
        ) {
            let model = Model { collateral, debt, underwater, liquidated };
            let table = boosted_table();

            for action in table.actions() {
                let expected = match action {
                    Action::Deposit => 1,
                    Action::Borrow if model.collateral > 0 => 9,
                    Action::PriceDrop if model.debt > 0 => 9,
                    Action::Liquidate if model.underwater => 50,
                    Action::Settle if model.liquidated => 50,
                    _ => 0,
                };
                prop_assert_eq!(table.effective_weight(&model, action), Some(expected));
            }

            let total: u128 = table
                .actions()
                .iter()
                .map(|action| u128::from(table.effective_weight(&model, action).unwrap()))
                .sum();
            prop_assert_eq!(table.total_weight(&model), total);
        }
    }
}
