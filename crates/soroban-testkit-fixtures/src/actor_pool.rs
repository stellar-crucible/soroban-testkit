//! Role-based actor pools and seeded multi-round schedules.
//!
//! Protocol tests that matter involve many users doing different things in an
//! order nobody planned: twenty traders and ten LPs interleaving swaps,
//! deposits and withdrawals while time passes. This module provides:
//!
//! - [`ActorPool`]: named cohorts of addresses (`with_role("lp", 10)`), funded
//!   from SEP-41 tokens, with an address book that maps every address back to
//!   a readable label such as `lp#3`.
//! - [`DeterministicScheduler`]: a seeded plan of rounds, each picking actors
//!   and actions and then moving the ledger forward, with invariant hooks
//!   after every round and per-round metrics.
//!
//! Everything the scheduler chooses comes from one 64-bit seed, so a failing
//! run prints its seed and replays exactly: the same actors, the same
//! actions in the same order, and the same clock and sequence steps.
//!
//! # Quick start
//!
//! ```rust
//! use soroban_testkit_fixtures::{ActorPool, DeterministicScheduler, TestContext};
//!
//! let ctx = TestContext::new();
//! let pool = ActorPool::new(&ctx.env)
//!     .with_role("lp", 3)
//!     .with_role("trader", 5);
//! assert_eq!(pool.role("trader").len(), 5);
//! assert_eq!(pool.label_of(pool.actor("lp", 2)), Some("lp#2"));
//!
//! let report = DeterministicScheduler::new(0xC0FFEE)
//!     .rounds(4)
//!     .actions_per_round(6)
//!     .with_actions(&["swap", "deposit"])
//!     .time_step(60, 600)
//!     .run(&ctx.env, &pool, |step| {
//!         // Call the contract under test as `step.actor.address`.
//!         let _amount = step.random_range(1, 1_000);
//!         Ok(())
//!     });
//! report.assert_ok();
//! assert_eq!(report.rounds.len(), 4);
//! ```
//!
//! # Funding
//!
//! [`ActorPool::fund_role`] and [`ActorPool::fund_all`] mint through
//! `StellarAssetClient`, so the token must be a Stellar Asset Contract and the
//! environment must mock authorizations (as [`crate::TestContext::new`] does).
//! Each call is recorded in [`ActorPool::funding`].
//!
//! # Schedules
//!
//! [`DeterministicScheduler::plan`] draws the whole schedule before anything
//! runs: for each round, `actions_per_round` steps each pick an actor
//! (uniformly from the eligible roles) and an action name, then the round's
//! clock step (seconds) and ledger step. [`DeterministicScheduler::run`]
//! executes that plan, so an action's success or failure never changes what
//! is chosen later. Each step also gets its own seeded generator,
//! [`ActionStep::random_u64`], for amounts and other parameters, derived from
//! the seed, the round and the step, so they replay as well.
//!
//! An action returns `Err(reason)` to record a rejected call (a contract
//! error the protocol is allowed to return); the schedule carries on. A panic
//! inside an action, or an invariant hook returning `Err`, stops the run and
//! is reported in [`ScheduleReport::failure`] with the seed to replay it.

use std::collections::BTreeMap;
use std::panic::{catch_unwind, AssertUnwindSafe};

use soroban_sdk::testutils::{Address as _, Ledger as _};
use soroban_sdk::token::StellarAssetClient;
use soroban_sdk::{Address, Env};

use crate::TestContext;

/// One member of an [`ActorPool`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Actor {
    /// The cohort this actor belongs to.
    pub role: String,
    /// Position within the role, from 0.
    pub index: usize,
    /// `"{role}#{index}"`, the actor's name in the address book.
    pub label: String,
    /// The actor's address.
    pub address: Address,
}

/// One funding operation recorded by an [`ActorPool`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FundingRecord {
    /// The role funded.
    pub role: String,
    /// The token minted.
    pub token: Address,
    /// The amount each actor of the role received.
    pub amount_per_actor: i128,
    /// How many actors received it.
    pub actors: usize,
}

/// Named cohorts of generated addresses with an address book. See the
/// [module docs](self).
#[derive(Clone)]
pub struct ActorPool {
    env: Env,
    actors: Vec<Actor>,
    roles: Vec<String>,
    labels: BTreeMap<String, usize>,
    funding: Vec<FundingRecord>,
}

impl std::fmt::Debug for ActorPool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ActorPool")
            .field("roles", &self.roles)
            .field("actors", &self.actors.len())
            .field("funding", &self.funding)
            .finish()
    }
}

impl ActorPool {
    /// An empty pool whose addresses belong to `env`.
    pub fn new(env: &Env) -> Self {
        Self {
            env: env.clone(),
            actors: Vec::new(),
            roles: Vec::new(),
            labels: BTreeMap::new(),
            funding: Vec::new(),
        }
    }

    /// An empty pool on the context's environment.
    pub fn from_context(ctx: &TestContext) -> Self {
        Self::new(&ctx.env)
    }

    /// Add `count` actors under `role`. Builder form of [`ActorPool::add_role`].
    pub fn with_role(mut self, role: &str, count: usize) -> Self {
        self.add_role(role, count);
        self
    }

    /// Add `count` actors under `role` and fund each with `amount` of `token`.
    pub fn with_funded_role(
        mut self,
        role: &str,
        count: usize,
        token: &Address,
        amount: i128,
    ) -> Self {
        self.add_role(role, count);
        self.fund_role(role, token, amount);
        self
    }

    /// Add `count` actors under `role`, returning their addresses.
    ///
    /// # Panics
    ///
    /// Panics if the role already exists or its name is empty or contains `#`,
    /// which separates role from index in labels.
    pub fn add_role(&mut self, role: &str, count: usize) -> Vec<Address> {
        assert!(
            !role.is_empty() && !role.contains('#'),
            "role names must be non-empty and must not contain `#`, got {role:?}"
        );
        assert!(
            !self.roles.iter().any(|existing| existing == role),
            "role `{role}` already exists in this pool"
        );
        self.roles.push(role.to_string());
        (0..count)
            .map(|index| {
                let address = Address::generate(&self.env);
                let label = format!("{role}#{index}");
                self.labels.insert(label.clone(), self.actors.len());
                self.actors.push(Actor {
                    role: role.to_string(),
                    index,
                    label,
                    address: address.clone(),
                });
                address
            })
            .collect()
    }

    /// Mint `amount` of `token` to every actor of `role`.
    ///
    /// # Panics
    ///
    /// Panics if the role does not exist.
    pub fn fund_role(&mut self, role: &str, token: &Address, amount: i128) {
        let members = self.role(role);
        let minter = StellarAssetClient::new(&self.env, token);
        for address in &members {
            minter.mint(address, &amount);
        }
        self.funding.push(FundingRecord {
            role: role.to_string(),
            token: token.clone(),
            amount_per_actor: amount,
            actors: members.len(),
        });
    }

    /// Mint `amount` of `token` to every actor of every role.
    pub fn fund_all(&mut self, token: &Address, amount: i128) {
        for role in self.roles.clone() {
            self.fund_role(&role, token, amount);
        }
    }

    /// Every funding operation, in order.
    pub fn funding(&self) -> &[FundingRecord] {
        &self.funding
    }

    /// Role names, in the order they were added.
    pub fn roles(&self) -> Vec<&str> {
        self.roles.iter().map(String::as_str).collect()
    }

    /// Whether `role` exists.
    pub fn has_role(&self, role: &str) -> bool {
        self.roles.iter().any(|existing| existing == role)
    }

    fn require_role(&self, role: &str) {
        assert!(
            self.has_role(role),
            "no role `{role}` in this pool; roles are {:?}",
            self.roles
        );
    }

    /// The addresses of `role`, in index order.
    ///
    /// # Panics
    ///
    /// Panics if the role does not exist.
    pub fn role(&self, role: &str) -> Vec<Address> {
        self.members(role)
            .into_iter()
            .map(|actor| actor.address.clone())
            .collect()
    }

    /// The actors of `role`, in index order.
    ///
    /// # Panics
    ///
    /// Panics if the role does not exist.
    pub fn members(&self, role: &str) -> Vec<&Actor> {
        self.require_role(role);
        self.actors
            .iter()
            .filter(|actor| actor.role == role)
            .collect()
    }

    /// The address of actor `index` in `role`.
    ///
    /// # Panics
    ///
    /// Panics if the role does not exist or `index` is out of range.
    pub fn actor(&self, role: &str, index: usize) -> &Address {
        let label = format!("{role}#{index}");
        match self.labels.get(&label) {
            Some(&position) => &self.actors[position].address,
            None => {
                let size = self.members(role).len();
                panic!("actor index {index} out of range: role `{role}` has {size} actor(s)")
            }
        }
    }

    /// The actor named `label` (such as `"lp#3"`).
    pub fn by_label(&self, label: &str) -> Option<&Actor> {
        self.labels
            .get(label)
            .map(|&position| &self.actors[position])
    }

    /// The actor owning `address`, if it is in the pool.
    pub fn find(&self, address: &Address) -> Option<&Actor> {
        self.actors.iter().find(|actor| actor.address == *address)
    }

    /// The label of `address`, if it is in the pool: the address book's
    /// reverse lookup, for readable assertion messages.
    pub fn label_of(&self, address: &Address) -> Option<&str> {
        self.find(address).map(|actor| actor.label.as_str())
    }

    /// Every actor, grouped by role in the order roles were added.
    pub fn all(&self) -> &[Actor] {
        &self.actors
    }

    /// Number of actors.
    pub fn len(&self) -> usize {
        self.actors.len()
    }

    /// Whether the pool has no actors.
    pub fn is_empty(&self) -> bool {
        self.actors.is_empty()
    }

    /// Append every actor's address to `ctx.users`, so helpers that index
    /// users see them too. Returns the index of the first one appended.
    pub fn register_users(&self, ctx: &mut TestContext) -> usize {
        let first = ctx.users.len();
        ctx.users
            .extend(self.actors.iter().map(|actor| actor.address.clone()));
        first
    }
}

/// SplitMix64: small, fast, and identical on every platform.
#[derive(Clone, Debug)]
struct SplitMix64(u64);

impl SplitMix64 {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform in `low..=high` (Lemire-free modulo is fine at test scale).
    fn range(&mut self, low: u64, high: u64) -> u64 {
        if high <= low {
            return low;
        }
        let span = high - low;
        if span == u64::MAX {
            return self.next();
        }
        low + self.next() % (span + 1)
    }
}

/// One planned step of a schedule.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ScheduledAction {
    /// Round number, from 0.
    pub round: u32,
    /// Step within the round, from 0.
    pub step: u32,
    /// The actor chosen to act.
    pub actor: Actor,
    /// The action name chosen.
    pub action: String,
}

/// The clock and sequence step taken after one round.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RoundStep {
    /// Seconds added to the ledger timestamp.
    pub seconds: u64,
    /// Ledgers added to the sequence number.
    pub ledgers: u32,
}

/// A complete schedule, drawn from a seed before it runs.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SchedulePlan {
    /// The seed the plan was drawn from.
    pub seed: u64,
    /// Every step, in execution order.
    pub actions: Vec<ScheduledAction>,
    /// The step taken after each round, indexed by round.
    pub steps: Vec<RoundStep>,
}

/// What an action sees when it runs.
pub struct ActionStep<'a> {
    /// The environment the schedule runs in.
    pub env: &'a Env,
    /// The pool actors are drawn from.
    pub pool: &'a ActorPool,
    /// The chosen actor.
    pub actor: &'a Actor,
    /// The chosen action name.
    pub action: &'a str,
    /// Round number, from 0.
    pub round: u32,
    /// Step within the round, from 0.
    pub step: u32,
    rng: SplitMix64,
}

impl ActionStep<'_> {
    /// The next value from this step's seeded generator.
    pub fn random_u64(&mut self) -> u64 {
        self.rng.next()
    }

    /// A seeded value in `low..=high`.
    pub fn random_range(&mut self, low: u64, high: u64) -> u64 {
        self.rng.range(low, high)
    }

    /// A seeded amount in `low..=high` as `i128`.
    ///
    /// # Panics
    ///
    /// Panics if a bound is negative or above `u64::MAX`.
    pub fn random_amount(&mut self, low: i128, high: i128) -> i128 {
        let low = u64::try_from(low).expect("random_amount bounds must fit in u64");
        let high = u64::try_from(high).expect("random_amount bounds must fit in u64");
        i128::from(self.rng.range(low, high))
    }

    /// A seeded member of `role` other than the acting actor, if there is
    /// one: a counterparty for transfers.
    pub fn counterparty(&mut self, role: &str) -> Option<&Actor> {
        let candidates: Vec<&Actor> = self
            .pool
            .members(role)
            .into_iter()
            .filter(|actor| actor.address != self.actor.address)
            .collect();
        if candidates.is_empty() {
            return None;
        }
        let pick = self.rng.range(0, candidates.len() as u64 - 1) as usize;
        Some(candidates[pick])
    }
}

/// Counters for one executed round.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct RoundMetrics {
    /// Round number, from 0.
    pub round: u32,
    /// Ledger timestamp when the round's actions ran.
    pub timestamp: u64,
    /// Ledger sequence when the round's actions ran.
    pub sequence: u32,
    /// Actions run.
    pub actions: u32,
    /// Actions that returned `Ok`.
    pub succeeded: u32,
    /// Actions that returned `Err`.
    pub rejected: u32,
    /// Actions run, per role.
    pub per_role: BTreeMap<String, u32>,
    /// Actions run, per action name.
    pub per_action: BTreeMap<String, u32>,
    /// Rejection reasons, in order.
    pub rejections: Vec<String>,
    /// The clock and sequence step taken after the round.
    pub step: Option<RoundStep>,
}

/// Why a schedule stopped early.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FailureKind {
    /// An action panicked.
    ActionPanicked,
    /// An invariant hook returned `Err`.
    InvariantViolated(String),
}

/// Where and why a schedule stopped.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ScheduleFailure {
    /// The seed that reproduces the failure.
    pub seed: u64,
    /// The round it stopped in.
    pub round: u32,
    /// The step that panicked, for an action panic.
    pub step: Option<ScheduledAction>,
    /// What went wrong.
    pub kind: FailureKind,
    /// The panic message or invariant error.
    pub message: String,
}

impl std::fmt::Display for ScheduleFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match (&self.kind, &self.step) {
            (FailureKind::ActionPanicked, Some(step)) => write!(
                f,
                "action `{}` by {} panicked in round {} step {}: {}",
                step.action, step.actor.label, step.round, step.step, self.message
            )?,
            (FailureKind::InvariantViolated(name), _) => write!(
                f,
                "invariant `{name}` failed after round {}: {}",
                self.round, self.message
            )?,
            (FailureKind::ActionPanicked, None) => {
                write!(f, "panic in round {}: {}", self.round, self.message)?
            }
        }
        write!(
            f,
            " (replay with DeterministicScheduler::new({:#x}))",
            self.seed
        )
    }
}

/// The outcome of [`DeterministicScheduler::run`].
#[derive(Clone, Debug)]
pub struct ScheduleReport {
    /// The seed the schedule was drawn from.
    pub seed: u64,
    /// The plan that was executed (in full, even if the run stopped early).
    pub plan: SchedulePlan,
    /// Metrics for every round that ran.
    pub rounds: Vec<RoundMetrics>,
    /// Why the run stopped early, if it did.
    pub failure: Option<ScheduleFailure>,
}

impl ScheduleReport {
    /// Whether every round ran and every invariant held.
    pub fn is_ok(&self) -> bool {
        self.failure.is_none()
    }

    /// Panic with the failure and its replay seed, if there is one.
    pub fn assert_ok(&self) {
        if let Some(failure) = &self.failure {
            panic!("schedule failed: {failure}");
        }
    }

    /// Actions run across every round.
    pub fn total_actions(&self) -> u32 {
        self.rounds.iter().map(|round| round.actions).sum()
    }

    /// Rejected actions across every round.
    pub fn total_rejected(&self) -> u32 {
        self.rounds.iter().map(|round| round.rejected).sum()
    }

    /// One line per planned action, `round.step label action`: diff two of
    /// these to see where two seeds diverge.
    pub fn trace(&self) -> Vec<String> {
        self.plan
            .actions
            .iter()
            .map(|a| format!("{}.{} {} {}", a.round, a.step, a.actor.label, a.action))
            .collect()
    }
}

type Invariant = Box<dyn Fn(&Env, &RoundMetrics) -> Result<(), String>>;

/// A seeded, replayable multi-round schedule. See the [module docs](self).
pub struct DeterministicScheduler {
    seed: u64,
    rounds: u32,
    actions_per_round: u32,
    time_step: (u64, u64),
    ledger_step: (u32, u32),
    roles: Option<Vec<String>>,
    actions: Vec<String>,
    invariants: Vec<(String, Invariant)>,
}

impl DeterministicScheduler {
    /// A scheduler drawing from `seed`, with 10 rounds of 5 actions, a clock
    /// step of 5 to 60 seconds and one ledger per round, every role eligible
    /// and a single action named `"act"`.
    pub fn new(seed: u64) -> Self {
        Self {
            seed,
            rounds: 10,
            actions_per_round: 5,
            time_step: (5, 60),
            ledger_step: (1, 1),
            roles: None,
            actions: vec!["act".to_string()],
            invariants: Vec::new(),
        }
    }

    /// The seed.
    pub fn seed(&self) -> u64 {
        self.seed
    }

    /// Number of rounds.
    pub fn rounds(mut self, rounds: u32) -> Self {
        self.rounds = rounds;
        self
    }

    /// Actions per round.
    pub fn actions_per_round(mut self, actions: u32) -> Self {
        self.actions_per_round = actions;
        self
    }

    /// Seconds the clock moves after each round, drawn from `min..=max`.
    ///
    /// # Panics
    ///
    /// Panics if `min > max`.
    pub fn time_step(mut self, min: u64, max: u64) -> Self {
        assert!(min <= max, "time_step: min {min} is above max {max}");
        self.time_step = (min, max);
        self
    }

    /// Ledgers the sequence moves after each round, drawn from `min..=max`.
    ///
    /// # Panics
    ///
    /// Panics if `min > max`.
    pub fn ledger_step(mut self, min: u32, max: u32) -> Self {
        assert!(min <= max, "ledger_step: min {min} is above max {max}");
        self.ledger_step = (min, max);
        self
    }

    /// Only pick actors from these roles.
    pub fn with_roles(mut self, roles: &[&str]) -> Self {
        self.roles = Some(roles.iter().map(|role| role.to_string()).collect());
        self
    }

    /// The action names to choose from, uniformly.
    ///
    /// # Panics
    ///
    /// Panics if `actions` is empty.
    pub fn with_actions(mut self, actions: &[&str]) -> Self {
        assert!(!actions.is_empty(), "a schedule needs at least one action");
        self.actions = actions.iter().map(|action| action.to_string()).collect();
        self
    }

    /// Check `check` after every round's actions, before the clock moves.
    /// An `Err` stops the run.
    pub fn with_invariant<F>(mut self, name: &str, check: F) -> Self
    where
        F: Fn(&Env, &RoundMetrics) -> Result<(), String> + 'static,
    {
        self.invariants.push((name.to_string(), Box::new(check)));
        self
    }

    fn eligible<'p>(&self, pool: &'p ActorPool) -> Vec<&'p Actor> {
        match &self.roles {
            None => pool.all().iter().collect(),
            Some(roles) => roles.iter().flat_map(|role| pool.members(role)).collect(),
        }
    }

    /// Draw the whole schedule for `pool` without running it.
    ///
    /// # Panics
    ///
    /// Panics if no actor is eligible.
    pub fn plan(&self, pool: &ActorPool) -> SchedulePlan {
        let eligible = self.eligible(pool);
        assert!(
            !eligible.is_empty(),
            "no eligible actors: the pool is empty or the selected roles have no members"
        );
        let mut rng = SplitMix64(self.seed);
        let mut actions = Vec::new();
        let mut steps = Vec::new();
        for round in 0..self.rounds {
            for step in 0..self.actions_per_round {
                let actor = eligible[rng.range(0, eligible.len() as u64 - 1) as usize];
                let action = &self.actions[rng.range(0, self.actions.len() as u64 - 1) as usize];
                actions.push(ScheduledAction {
                    round,
                    step,
                    actor: actor.clone(),
                    action: action.clone(),
                });
            }
            steps.push(RoundStep {
                seconds: rng.range(self.time_step.0, self.time_step.1),
                ledgers: rng.range(u64::from(self.ledger_step.0), u64::from(self.ledger_step.1))
                    as u32,
            });
        }
        SchedulePlan {
            seed: self.seed,
            actions,
            steps,
        }
    }

    fn step_seed(&self, round: u32, step: u32) -> u64 {
        let mut mix = SplitMix64(self.seed ^ (u64::from(round) << 32) ^ u64::from(step));
        mix.next()
    }

    /// Run the schedule against `env`, calling `action` for every planned
    /// step. Never panics because of the schedule; check the report.
    pub fn run<F>(&self, env: &Env, pool: &ActorPool, mut action: F) -> ScheduleReport
    where
        F: FnMut(&mut ActionStep<'_>) -> Result<(), String>,
    {
        let plan = self.plan(pool);
        let mut rounds = Vec::new();
        let mut failure = None;
        let mut planned = plan.actions.iter().peekable();

        'rounds: for round in 0..self.rounds {
            let mut metrics = RoundMetrics {
                round,
                timestamp: env.ledger().timestamp(),
                sequence: env.ledger().sequence(),
                ..RoundMetrics::default()
            };
            while let Some(scheduled) = planned.next_if(|a| a.round == round) {
                let mut step = ActionStep {
                    env,
                    pool,
                    actor: &scheduled.actor,
                    action: &scheduled.action,
                    round,
                    step: scheduled.step,
                    rng: SplitMix64(self.step_seed(round, scheduled.step)),
                };
                metrics.actions += 1;
                *metrics
                    .per_role
                    .entry(scheduled.actor.role.clone())
                    .or_default() += 1;
                *metrics
                    .per_action
                    .entry(scheduled.action.clone())
                    .or_default() += 1;
                match catch_unwind(AssertUnwindSafe(|| action(&mut step))) {
                    Ok(Ok(())) => metrics.succeeded += 1,
                    Ok(Err(reason)) => {
                        metrics.rejected += 1;
                        metrics.rejections.push(format!(
                            "{} {}: {reason}",
                            scheduled.actor.label, scheduled.action
                        ));
                    }
                    Err(payload) => {
                        failure = Some(ScheduleFailure {
                            seed: self.seed,
                            round,
                            step: Some(scheduled.clone()),
                            kind: FailureKind::ActionPanicked,
                            message: panic_message(&payload),
                        });
                        rounds.push(metrics);
                        break 'rounds;
                    }
                }
            }
            for (name, check) in &self.invariants {
                if let Err(message) = check(env, &metrics) {
                    failure = Some(ScheduleFailure {
                        seed: self.seed,
                        round,
                        step: None,
                        kind: FailureKind::InvariantViolated(name.clone()),
                        message,
                    });
                    rounds.push(metrics);
                    break 'rounds;
                }
            }
            let step = plan.steps[round as usize];
            let ledger = env.ledger();
            ledger.set_timestamp(ledger.timestamp().saturating_add(step.seconds));
            ledger.set_sequence_number(ledger.sequence().saturating_add(step.ledgers));
            metrics.step = Some(step);
            rounds.push(metrics);
        }

        ScheduleReport {
            seed: self.seed,
            plan,
            rounds,
            failure,
        }
    }
}

fn panic_message(payload: &Box<dyn std::any::Any + Send>) -> String {
    if let Some(message) = payload.downcast_ref::<&str>() {
        (*message).to_string()
    } else if let Some(message) = payload.downcast_ref::<String>() {
        message.clone()
    } else {
        "non-string panic payload".to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use soroban_sdk::token::TokenClient;
    use soroban_sdk::{contract, contracterror, contractimpl, symbol_short};
    use std::cell::RefCell;
    use std::rc::Rc;

    fn token(env: &Env) -> Address {
        env.register_stellar_asset_contract_v2(Address::generate(env))
            .address()
    }

    #[test]
    fn roles_partition_the_pool_and_labels_round_trip() {
        let ctx = TestContext::new();
        let pool = ActorPool::new(&ctx.env)
            .with_role("lp", 10)
            .with_role("trader", 20);
        assert_eq!(pool.len(), 30);
        assert_eq!(pool.roles(), vec!["lp", "trader"]);
        assert_eq!(pool.role("lp").len(), 10);
        assert_eq!(pool.role("trader").len(), 20);

        let mut seen: std::vec::Vec<Address> = std::vec::Vec::new();
        for actor in pool.all() {
            assert!(!seen.contains(&actor.address), "addresses are unique");
            seen.push(actor.address.clone());
            assert_eq!(pool.label_of(&actor.address), Some(actor.label.as_str()));
            assert_eq!(pool.by_label(&actor.label), Some(actor));
        }
        assert_eq!(pool.actor("trader", 19), &pool.role("trader")[19]);
        assert_eq!(pool.find(&pool.role("lp")[3]).map(|a| a.index), Some(3));
        assert_eq!(pool.label_of(&Address::generate(&ctx.env)), None);
    }

    #[test]
    #[should_panic(expected = "actor index 10 out of range: role `lp` has 10 actor(s)")]
    fn an_out_of_range_actor_names_the_role_size() {
        let ctx = TestContext::new();
        ActorPool::new(&ctx.env).with_role("lp", 10).actor("lp", 10);
    }

    #[test]
    #[should_panic(expected = "no role `voter` in this pool")]
    fn an_unknown_role_lists_the_roles() {
        let ctx = TestContext::new();
        ActorPool::new(&ctx.env).with_role("lp", 1).role("voter");
    }

    #[test]
    #[should_panic(expected = "already exists")]
    fn a_role_cannot_be_added_twice() {
        let ctx = TestContext::new();
        ActorPool::new(&ctx.env)
            .with_role("lp", 1)
            .with_role("lp", 1);
    }

    #[test]
    fn funding_mints_to_each_member_of_a_role_and_is_recorded() {
        let ctx = TestContext::new();
        let usdc = token(&ctx.env);
        let xlm = token(&ctx.env);
        let mut pool = ActorPool::new(&ctx.env)
            .with_funded_role("lp", 3, &usdc, 1_000)
            .with_role("trader", 2);
        pool.fund_all(&xlm, 50);

        let usdc_client = TokenClient::new(&ctx.env, &usdc);
        let xlm_client = TokenClient::new(&ctx.env, &xlm);
        for lp in pool.role("lp") {
            assert_eq!(usdc_client.balance(&lp), 1_000);
            assert_eq!(xlm_client.balance(&lp), 50);
        }
        for trader in pool.role("trader") {
            assert_eq!(usdc_client.balance(&trader), 0);
            assert_eq!(xlm_client.balance(&trader), 50);
        }
        assert_eq!(pool.funding().len(), 3);
        assert_eq!(
            pool.funding()[0],
            FundingRecord {
                role: "lp".into(),
                token: usdc,
                amount_per_actor: 1_000,
                actors: 3
            }
        );
    }

    #[test]
    fn register_users_appends_to_the_context() {
        let mut ctx = TestContext::new();
        ctx.add_user();
        let pool = ActorPool::from_context(&ctx).with_role("voter", 4);
        assert_eq!(pool.register_users(&mut ctx), 1);
        assert_eq!(ctx.users.len(), 5);
        assert_eq!(ctx.user(4), pool.actor("voter", 3));
    }

    fn pool(env: &Env) -> ActorPool {
        ActorPool::new(env)
            .with_role("lp", 10)
            .with_role("trader", 20)
    }

    fn scheduler(seed: u64) -> DeterministicScheduler {
        DeterministicScheduler::new(seed)
            .rounds(8)
            .actions_per_round(12)
            .with_actions(&["deposit", "withdraw", "swap"])
            .time_step(10, 3_600)
            .ledger_step(1, 20)
    }

    #[test]
    fn the_same_seed_plans_the_same_schedule() {
        let ctx = TestContext::new();
        let pool = pool(&ctx.env);
        let a = scheduler(42).plan(&pool);
        let b = scheduler(42).plan(&pool);
        assert_eq!(a, b);
        assert_eq!(a.actions.len(), 8 * 12);
        assert_eq!(a.steps.len(), 8);
        assert_ne!(a, scheduler(43).plan(&pool));
    }

    #[test]
    fn a_replay_executes_the_same_actors_steps_and_random_values() {
        fn record(seed: u64) -> (Vec<String>, Vec<(u64, u32)>, Vec<RoundStep>) {
            let ctx = TestContext::new();
            ctx.env.ledger().set_timestamp(1_700_000_000);
            // Each run has its own env and its own addresses, so compare by label.
            let pool = pool(&ctx.env);
            let mut executed = Vec::new();
            let report = scheduler(seed).run(&ctx.env, &pool, |step| {
                let value = step.random_range(1, 1_000_000);
                executed.push(format!(
                    "{}.{} {} {} {value}",
                    step.round, step.step, step.actor.label, step.action
                ));
                Ok(())
            });
            report.assert_ok();
            let clocks = report
                .rounds
                .iter()
                .map(|r| (r.timestamp, r.sequence))
                .collect();
            let steps = report.rounds.iter().filter_map(|r| r.step).collect();
            (executed, clocks, steps)
        }
        let first = record(0xDEAD_BEEF);
        assert_eq!(first, record(0xDEAD_BEEF));
        assert_ne!(first.0, record(0xDEAD_BEEF + 1).0);
    }

    #[test]
    fn rounds_advance_the_ledger_by_the_planned_steps() {
        let ctx = TestContext::new();
        ctx.env.ledger().set_timestamp(1_000);
        ctx.env.ledger().set_sequence_number(50);
        let pool = pool(&ctx.env);
        let report = scheduler(7).run(&ctx.env, &pool, |_| Ok(()));
        report.assert_ok();
        let mut expected = (1_000u64, 50u32);
        let total_secs: u64 = report.plan.steps.iter().map(|s| s.seconds).sum();
        let total_ledgers: u32 = report.plan.steps.iter().map(|s| s.ledgers).sum();
        assert_eq!(ctx.env.ledger().sequence(), 50 + total_ledgers);
        for (metrics, step) in report.rounds.iter().zip(&report.plan.steps) {
            assert_eq!((metrics.timestamp, metrics.sequence), expected);
            assert!((10..=3_600).contains(&step.seconds));
            assert!((1..=20).contains(&step.ledgers));
            expected = (expected.0 + step.seconds, expected.1 + step.ledgers);
        }
        assert_eq!(ctx.env.ledger().timestamp(), 1_000 + total_secs);
    }

    #[test]
    fn metrics_count_actions_per_role_and_rejections() {
        let ctx = TestContext::new();
        let pool = pool(&ctx.env);
        let report = scheduler(11).run(&ctx.env, &pool, |step| {
            if step.action == "withdraw" {
                Err("nothing to withdraw".into())
            } else {
                Ok(())
            }
        });
        report.assert_ok();
        assert_eq!(report.total_actions(), 96);
        for round in &report.rounds {
            assert_eq!(round.actions, 12);
            assert_eq!(round.succeeded + round.rejected, 12);
            assert_eq!(round.per_role.values().sum::<u32>(), 12);
            assert_eq!(
                round.rejected,
                round.per_action.get("withdraw").copied().unwrap_or(0)
            );
            assert_eq!(round.rejections.len() as u32, round.rejected);
        }
        let planned_withdraws = report
            .plan
            .actions
            .iter()
            .filter(|a| a.action == "withdraw")
            .count();
        assert_eq!(report.total_rejected() as usize, planned_withdraws);
    }

    #[test]
    fn with_roles_restricts_who_acts() {
        let ctx = TestContext::new();
        let pool = pool(&ctx.env);
        let plan = scheduler(3).with_roles(&["lp"]).plan(&pool);
        assert!(plan.actions.iter().all(|a| a.actor.role == "lp"));
    }

    #[test]
    fn invariant_hooks_run_after_every_round() {
        let ctx = TestContext::new();
        let pool = pool(&ctx.env);
        let calls = Rc::new(RefCell::new(Vec::new()));
        let seen = calls.clone();
        let report = scheduler(5)
            .with_invariant("round counter", move |_, metrics| {
                seen.borrow_mut().push(metrics.round);
                Ok(())
            })
            .run(&ctx.env, &pool, |_| Ok(()));
        report.assert_ok();
        assert_eq!(*calls.borrow(), (0..8).collect::<Vec<_>>());
    }

    #[test]
    fn a_failing_invariant_stops_the_run_and_names_the_seed() {
        let ctx = TestContext::new();
        let pool = pool(&ctx.env);
        let report = scheduler(0xABC)
            .with_invariant("at most two rounds", |_, metrics| {
                if metrics.round < 2 {
                    Ok(())
                } else {
                    Err(format!("round {} ran", metrics.round))
                }
            })
            .run(&ctx.env, &pool, |_| Ok(()));
        assert!(!report.is_ok());
        assert_eq!(report.rounds.len(), 3);
        let failure = report.failure.clone().expect("failed");
        assert_eq!(failure.round, 2);
        assert_eq!(
            failure.kind,
            FailureKind::InvariantViolated("at most two rounds".into())
        );
        let text = failure.to_string();
        assert!(
            text.contains("DeterministicScheduler::new(0xabc)"),
            "{text}"
        );
    }

    #[test]
    #[should_panic(expected = "replay with DeterministicScheduler::new(0x99)")]
    fn assert_ok_panics_with_the_replay_seed() {
        let ctx = TestContext::new();
        let pool = pool(&ctx.env);
        scheduler(0x99)
            .run(&ctx.env, &pool, |step| {
                if step.round == 1 {
                    panic!("boom from {}", step.actor.label);
                }
                Ok(())
            })
            .assert_ok();
    }

    #[test]
    fn an_action_panic_is_caught_with_its_step() {
        let ctx = TestContext::new();
        let pool = pool(&ctx.env);
        let report = scheduler(1).run(&ctx.env, &pool, |step| {
            if step.round == 2 && step.step == 4 {
                panic!("exploded");
            }
            Ok(())
        });
        let failure = report.failure.expect("failed");
        assert_eq!(failure.kind, FailureKind::ActionPanicked);
        assert_eq!(failure.message, "exploded");
        let step = failure.step.expect("names the step");
        assert_eq!((step.round, step.step), (2, 4));
        assert_eq!(step, report.plan.actions[2 * 12 + 4]);
    }

    /// A tiny pool contract: LPs deposit, traders draw from the reserve.
    #[contract]
    struct Reserve;

    #[contracterror]
    #[derive(Copy, Clone, Debug, Eq, PartialEq)]
    #[repr(u32)]
    enum ReserveError {
        Empty = 1,
    }

    #[contractimpl]
    impl Reserve {
        pub fn deposit(env: Env, from: Address, amount: i128) {
            from.require_auth();
            let total: i128 = env
                .storage()
                .instance()
                .get(&symbol_short!("t"))
                .unwrap_or(0);
            env.storage()
                .instance()
                .set(&symbol_short!("t"), &(total + amount));
        }

        pub fn draw(env: Env, to: Address, amount: i128) -> Result<(), ReserveError> {
            to.require_auth();
            let total: i128 = env
                .storage()
                .instance()
                .get(&symbol_short!("t"))
                .unwrap_or(0);
            if total < amount {
                return Err(ReserveError::Empty);
            }
            env.storage()
                .instance()
                .set(&symbol_short!("t"), &(total - amount));
            Ok(())
        }

        pub fn total(env: Env) -> i128 {
            env.storage()
                .instance()
                .get(&symbol_short!("t"))
                .unwrap_or(0)
        }
    }

    #[test]
    fn a_seeded_protocol_run_keeps_its_invariant() {
        let ctx = TestContext::new();
        let pool = pool(&ctx.env);
        let reserve = ctx.env.register(Reserve, ());
        let client = ReserveClient::new(&ctx.env, &reserve);
        let flows = Rc::new(RefCell::new((0i128, 0i128)));
        let tally = flows.clone();
        let check_env_client = reserve.clone();

        let report = scheduler(2026)
            .with_invariant("reserve equals deposits minus draws", move |env, _| {
                let (deposited, drawn) = *tally.borrow();
                let total = ReserveClient::new(env, &check_env_client).total();
                if total == deposited - drawn {
                    Ok(())
                } else {
                    Err(format!("total {total} != {deposited} - {drawn}"))
                }
            })
            .run(&ctx.env, &pool, |step| {
                let amount = step.random_amount(1, 500);
                if step.actor.role == "lp" {
                    client.deposit(&step.actor.address, &amount);
                    flows.borrow_mut().0 += amount;
                    Ok(())
                } else {
                    match client.try_draw(&step.actor.address, &amount) {
                        Ok(Ok(())) => {
                            flows.borrow_mut().1 += amount;
                            Ok(())
                        }
                        _ => Err("reserve empty".into()),
                    }
                }
            });
        report.assert_ok();
        assert_eq!(report.rounds.len(), 8);
        let (deposited, drawn) = *flows.borrow();
        assert_eq!(client.total(), deposited - drawn);
    }
}
