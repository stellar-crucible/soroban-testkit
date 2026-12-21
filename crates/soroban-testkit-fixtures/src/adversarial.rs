//! Adversarial actor and MEV sandwich-attack scenario harness.
//!
//! Testing DeFi protocols solely with honest users misses front-running,
//! sandwich attacks, first-depositor share-inflation donations, and dust
//! griefing. [`AdversarialScenarioHarness`] models `Victim`, `Attacker`, and
//! `Keeper` actors, tracks balances across arbitrary tokens, executes structured
//! adversarial combinators, and asserts that attacks remain unprofitable with a
//! formatted step-by-step P&L report.

use std::collections::BTreeMap;
use std::fmt::{self, Write as _};
use std::panic::{self, AssertUnwindSafe};

use soroban_sdk::testutils::Address as _;
use soroban_sdk::{Address, Env};

/// Distinct actor roles modeled in an adversarial DeFi scenario.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ActorRole {
    Victim,
    Attacker,
    Keeper,
}

impl ActorRole {
    /// Human-readable role label used in P&L reports.
    pub fn as_str(self) -> &'static str {
        match self {
            ActorRole::Victim => "victim",
            ActorRole::Attacker => "attacker",
            ActorRole::Keeper => "keeper",
        }
    }

    const ALL: [ActorRole; 3] = [ActorRole::Victim, ActorRole::Attacker, ActorRole::Keeper];
}

impl fmt::Display for ActorRole {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Outcome and per-actor token balance deltas for a single scenario step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepReport {
    pub label: String,
    pub actor: ActorRole,
    pub succeeded: bool,
    pub error: Option<String>,
    /// Balance change `(after - before)` keyed by `(actor, token_symbol)`.
    pub deltas: BTreeMap<(ActorRole, String), i128>,
}

/// Aggregate step-by-step P&L report for an executed adversarial scenario.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScenarioReport {
    pub scenario_name: String,
    pub tokens: Vec<String>,
    pub token_weights: BTreeMap<String, i128>,
    pub initial_balances: BTreeMap<(ActorRole, String), i128>,
    pub final_balances: BTreeMap<(ActorRole, String), i128>,
    pub steps: Vec<StepReport>,
}

impl ScenarioReport {
    /// Net balance change `(final - initial)` for `actor` in `token`.
    pub fn net_pnl(&self, actor: ActorRole, token: &str) -> i128 {
        let key = (actor, token.to_string());
        let initial = self.initial_balances.get(&key).copied().unwrap_or(0);
        let final_bal = self.final_balances.get(&key).copied().unwrap_or(0);
        final_bal.saturating_sub(initial)
    }

    /// Net P&L per tracked token for `actor`.
    pub fn actor_net_pnl(&self, actor: ActorRole) -> BTreeMap<String, i128> {
        self.tokens
            .iter()
            .map(|token| (token.clone(), self.net_pnl(actor, token)))
            .collect()
    }

    /// Aggregate net profit of `ActorRole::Attacker` across all tracked tokens,
    /// weighted by each token's configured unit weight (default `1`).
    pub fn attacker_net_profit(&self) -> i128 {
        self.tokens
            .iter()
            .map(|token| {
                let weight = self.token_weights.get(token).copied().unwrap_or(1);
                self.net_pnl(ActorRole::Attacker, token)
                    .saturating_mul(weight)
            })
            .fold(0i128, i128::saturating_add)
    }

    /// Net P&L per tracked token for `ActorRole::Victim`.
    pub fn victim_net_pnl(&self) -> BTreeMap<String, i128> {
        self.actor_net_pnl(ActorRole::Victim)
    }

    /// Render a human-readable step-by-step P&L report across victim, attacker,
    /// and keeper accounts.
    pub fn format_pnl_report(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(out, "=== Adversarial Scenario: {} ===", self.scenario_name);
        let _ = writeln!(out, "Steps:");
        for (idx, step) in self.steps.iter().enumerate() {
            let status = if step.succeeded { "OK" } else { "REVERTED" };
            let _ = write!(
                out,
                "  {}. [{}] {} ({})",
                idx + 1,
                step.actor,
                step.label,
                status
            );
            if let Some(err) = &step.error {
                let _ = write!(out, " — {err}");
            }
            let _ = writeln!(out);
            for actor in [ActorRole::Attacker, ActorRole::Victim, ActorRole::Keeper] {
                let changes: Vec<String> = self
                    .tokens
                    .iter()
                    .filter_map(|token| {
                        let delta = step
                            .deltas
                            .get(&(actor, token.clone()))
                            .copied()
                            .unwrap_or(0);
                        (delta != 0).then(|| format!("{token}: {delta:+}"))
                    })
                    .collect();
                if !changes.is_empty() {
                    let _ = writeln!(out, "       {actor}: {}", changes.join(", "));
                }
            }
        }

        let _ = writeln!(out, "Net P&L Summary:");
        for actor in [ActorRole::Attacker, ActorRole::Victim, ActorRole::Keeper] {
            let summary: Vec<String> = self
                .tokens
                .iter()
                .map(|token| format!("{token}: {:+}", self.net_pnl(actor, token)))
                .collect();
            let _ = writeln!(out, "  {actor:<8} | {}", summary.join(" | "));
        }
        let _ = writeln!(
            out,
            "Attacker aggregate net profit: {:+}",
            self.attacker_net_profit()
        );
        out
    }

    /// Assert that `attacker_net_profit() <= max_dust_profit`, panicking with
    /// the formatted step-by-step P&L report if the attack was profitable.
    pub fn assert_attack_unprofitable(&self, max_dust_profit: i128) {
        assert_attack_unprofitable(self, max_dust_profit);
    }
}

/// Reusable assertion verifying that an adversarial scenario left the attacker
/// with net profit `<= max_dust_profit` (pass `0` for strictly unprofitable).
///
/// # Panics
///
/// Panics with a formatted step-by-step P&L report across victim and attacker
/// accounts when `report.attacker_net_profit() > max_dust_profit`.
pub fn assert_attack_unprofitable(report: &ScenarioReport, max_dust_profit: i128) {
    let profit = report.attacker_net_profit();
    assert!(
        profit <= max_dust_profit,
        "Adversarial attack `{}` was profitable! Attacker net profit = {profit:+} (max allowed dust = {max_dust_profit:+})\n{}",
        report.scenario_name,
        report.format_pnl_report()
    );
}

type BalanceReader = Box<dyn Fn(&Env, &Address) -> i128>;

struct TrackedToken {
    symbol: String,
    weight: i128,
    balance_of: BalanceReader,
}

/// Harness for running MEV sandwich, first-depositor donation, and dust-griefing
/// adversarial scenarios against Soroban contracts.
pub struct AdversarialScenarioHarness {
    env: Env,
    pub victim: Address,
    pub attacker: Address,
    pub keeper: Address,
    tokens: Vec<TrackedToken>,
}

impl AdversarialScenarioHarness {
    /// Create a harness with freshly generated `Victim`, `Attacker`, and `Keeper`
    /// addresses in `env`.
    pub fn new(env: Env) -> Self {
        let victim = Address::generate(&env);
        let attacker = Address::generate(&env);
        let keeper = Address::generate(&env);
        Self {
            env,
            victim,
            attacker,
            keeper,
            tokens: Vec::new(),
        }
    }

    /// Create a harness with caller-supplied actor addresses.
    pub fn with_actors(env: Env, victim: Address, attacker: Address, keeper: Address) -> Self {
        Self {
            env,
            victim,
            attacker,
            keeper,
            tokens: Vec::new(),
        }
    }

    /// Register a tracked token with unit weight `1` and a balance reader closure.
    pub fn track_token<F>(mut self, symbol: impl Into<String>, balance_of: F) -> Self
    where
        F: Fn(&Env, &Address) -> i128 + 'static,
    {
        self.tokens.push(TrackedToken {
            symbol: symbol.into(),
            weight: 1,
            balance_of: Box::new(balance_of),
        });
        self
    }

    /// Register a tracked token with an explicit valuation `weight` used when
    /// aggregating multi-token attacker net profit.
    pub fn track_weighted_token<F>(
        mut self,
        symbol: impl Into<String>,
        weight: i128,
        balance_of: F,
    ) -> Self
    where
        F: Fn(&Env, &Address) -> i128 + 'static,
    {
        self.tokens.push(TrackedToken {
            symbol: symbol.into(),
            weight,
            balance_of: Box::new(balance_of),
        });
        self
    }

    /// Borrow the underlying [`Env`].
    pub fn env(&self) -> &Env {
        &self.env
    }

    /// Return the address assigned to `role`.
    pub fn actor(&self, role: ActorRole) -> &Address {
        match role {
            ActorRole::Victim => &self.victim,
            ActorRole::Attacker => &self.attacker,
            ActorRole::Keeper => &self.keeper,
        }
    }

    /// Execute a classic MEV sandwich attack:
    /// `front_run` (Attacker) -> `victim_tx` (Victim) -> `back_run` (Attacker).
    pub fn sandwich<F1, F2, F3>(&self, front_run: F1, victim_tx: F2, back_run: F3) -> ScenarioReport
    where
        F1: FnOnce(&Env, &Address),
        F2: FnOnce(&Env, &Address),
        F3: FnOnce(&Env, &Address),
    {
        let initial = self.snapshot_balances();
        let mut steps = Vec::with_capacity(3);
        let mut prev = initial.clone();

        steps.push(self.execute_step("front_run", ActorRole::Attacker, front_run, &mut prev));
        steps.push(self.execute_step("victim_tx", ActorRole::Victim, victim_tx, &mut prev));
        steps.push(self.execute_step("back_run", ActorRole::Attacker, back_run, &mut prev));

        self.build_report("sandwich", initial, prev, steps)
    }

    /// Execute a first-depositor share-inflation donation attack:
    /// 1. `seed_deposit` (Attacker) — tiny initial deposit
    /// 2. `donation` (Attacker) — direct transfer to inflate share price
    /// 3. `victim_deposit` (Victim) — victim deposits into inflated vault
    /// 4. `attacker_withdraw` (Attacker) — attacker redeems shares
    pub fn first_depositor_donation<F1, F2, F3, F4>(
        &self,
        seed_deposit: F1,
        donation: F2,
        victim_deposit: F3,
        attacker_withdraw: F4,
    ) -> ScenarioReport
    where
        F1: FnOnce(&Env, &Address),
        F2: FnOnce(&Env, &Address),
        F3: FnOnce(&Env, &Address),
        F4: FnOnce(&Env, &Address),
    {
        let initial = self.snapshot_balances();
        let mut steps = Vec::with_capacity(4);
        let mut prev = initial.clone();

        steps.push(self.execute_step("seed_deposit", ActorRole::Attacker, seed_deposit, &mut prev));
        steps.push(self.execute_step("donation", ActorRole::Attacker, donation, &mut prev));
        steps.push(self.execute_step(
            "victim_deposit",
            ActorRole::Victim,
            victim_deposit,
            &mut prev,
        ));
        steps.push(self.execute_step(
            "attacker_withdraw",
            ActorRole::Attacker,
            attacker_withdraw,
            &mut prev,
        ));

        self.build_report("first_depositor_donation", initial, prev, steps)
    }

    /// Execute a dust-griefing attack where `Attacker` submits `iterations` dust
    /// transactions before `Keeper` executes a normal protocol action.
    pub fn dust_griefing<F1, F2>(
        &self,
        iterations: usize,
        mut dust_tx: F1,
        keeper_tx: F2,
    ) -> ScenarioReport
    where
        F1: FnMut(&Env, &Address, usize),
        F2: FnOnce(&Env, &Address),
    {
        let initial = self.snapshot_balances();
        let mut steps = Vec::with_capacity(iterations + 1);
        let mut prev = initial.clone();

        for i in 0..iterations {
            let label = format!("dust_tx_{i}");
            steps.push(self.execute_step(
                &label,
                ActorRole::Attacker,
                |env, actor| dust_tx(env, actor, i),
                &mut prev,
            ));
        }
        steps.push(self.execute_step("keeper_tx", ActorRole::Keeper, keeper_tx, &mut prev));

        self.build_report("dust_griefing", initial, prev, steps)
    }

    fn execute_step<F>(
        &self,
        label: &str,
        actor: ActorRole,
        action: F,
        prev_balances: &mut BTreeMap<(ActorRole, String), i128>,
    ) -> StepReport
    where
        F: FnOnce(&Env, &Address),
    {
        let addr = self.actor(actor);
        let outcome = panic::catch_unwind(AssertUnwindSafe(|| {
            action(&self.env, addr);
        }));

        let (succeeded, error) = match outcome {
            Ok(()) => (true, None),
            Err(payload) => (false, Some(panic_message(payload))),
        };

        let next_balances = self.snapshot_balances();
        let mut deltas = BTreeMap::new();
        for (key, &after) in &next_balances {
            let before = prev_balances.get(key).copied().unwrap_or(0);
            deltas.insert(key.clone(), after.saturating_sub(before));
        }
        *prev_balances = next_balances;

        StepReport {
            label: label.to_string(),
            actor,
            succeeded,
            error,
            deltas,
        }
    }

    fn snapshot_balances(&self) -> BTreeMap<(ActorRole, String), i128> {
        let mut map = BTreeMap::new();
        for role in ActorRole::ALL {
            let addr = self.actor(role);
            for token in &self.tokens {
                let bal = (token.balance_of)(&self.env, addr);
                map.insert((role, token.symbol.clone()), bal);
            }
        }
        map
    }

    fn build_report(
        &self,
        scenario_name: &str,
        initial_balances: BTreeMap<(ActorRole, String), i128>,
        final_balances: BTreeMap<(ActorRole, String), i128>,
        steps: Vec<StepReport>,
    ) -> ScenarioReport {
        let tokens = self.tokens.iter().map(|t| t.symbol.clone()).collect();
        let token_weights = self
            .tokens
            .iter()
            .map(|t| (t.symbol.clone(), t.weight))
            .collect();
        ScenarioReport {
            scenario_name: scenario_name.to_string(),
            tokens,
            token_weights,
            initial_balances,
            final_balances,
            steps,
        }
    }
}

fn panic_message(payload: Box<dyn std::any::Any + Send>) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "contract invocation panicked".to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use soroban_sdk::{contract, contractimpl, contracttype, symbol_short, Address, Env};

    #[contracttype]
    #[derive(Clone)]
    enum PoolKey {
        ResA,
        ResB,
        BalA(Address),
        BalB(Address),
    }

    /// Minimal constant-product AMM (`x * y = k`) with both an unprotected swap
    /// (zero slippage check) and a slippage-protected swap.
    #[contract]
    pub struct DemoAmmPool;

    #[contractimpl]
    impl DemoAmmPool {
        pub fn init(env: Env, reserve_a: i128, reserve_b: i128) {
            env.storage().persistent().set(&PoolKey::ResA, &reserve_a);
            env.storage().persistent().set(&PoolKey::ResB, &reserve_b);
        }

        pub fn credit(env: Env, user: Address, amount_a: i128, amount_b: i128) {
            let cur_a: i128 = env
                .storage()
                .persistent()
                .get(&PoolKey::BalA(user.clone()))
                .unwrap_or(0);
            let cur_b: i128 = env
                .storage()
                .persistent()
                .get(&PoolKey::BalB(user.clone()))
                .unwrap_or(0);
            env.storage()
                .persistent()
                .set(&PoolKey::BalA(user.clone()), &(cur_a + amount_a));
            env.storage()
                .persistent()
                .set(&PoolKey::BalB(user), &(cur_b + amount_b));
        }

        pub fn bal_a(env: Env, user: Address) -> i128 {
            env.storage()
                .persistent()
                .get(&PoolKey::BalA(user))
                .unwrap_or(0)
        }

        pub fn bal_b(env: Env, user: Address) -> i128 {
            env.storage()
                .persistent()
                .get(&PoolKey::BalB(user))
                .unwrap_or(0)
        }

        /// Swap `amount_in` of token A for token B (if `a_to_b`) or B for A,
        /// with a 0.3% fee and optional `min_out` slippage guard.
        pub fn swap(
            env: Env,
            caller: Address,
            amount_in: i128,
            min_out: i128,
            a_to_b: bool,
        ) -> i128 {
            let res_a: i128 = env.storage().persistent().get(&PoolKey::ResA).unwrap();
            let res_b: i128 = env.storage().persistent().get(&PoolKey::ResB).unwrap();
            let amount_in_with_fee = amount_in * 997;

            if a_to_b {
                let out = (amount_in_with_fee * res_b) / (res_a * 1000 + amount_in_with_fee);
                assert!(out >= min_out, "slippage limit exceeded");

                let bal_a = Self::bal_a(env.clone(), caller.clone());
                let bal_b = Self::bal_b(env.clone(), caller.clone());
                env.storage()
                    .persistent()
                    .set(&PoolKey::BalA(caller.clone()), &(bal_a - amount_in));
                env.storage()
                    .persistent()
                    .set(&PoolKey::BalB(caller), &(bal_b + out));
                env.storage()
                    .persistent()
                    .set(&PoolKey::ResA, &(res_a + amount_in));
                env.storage()
                    .persistent()
                    .set(&PoolKey::ResB, &(res_b - out));
                out
            } else {
                let out = (amount_in_with_fee * res_a) / (res_b * 1000 + amount_in_with_fee);
                assert!(out >= min_out, "slippage limit exceeded");

                let bal_a = Self::bal_a(env.clone(), caller.clone());
                let bal_b = Self::bal_b(env.clone(), caller.clone());
                env.storage()
                    .persistent()
                    .set(&PoolKey::BalB(caller.clone()), &(bal_b - amount_in));
                env.storage()
                    .persistent()
                    .set(&PoolKey::BalA(caller), &(bal_a + out));
                env.storage()
                    .persistent()
                    .set(&PoolKey::ResB, &(res_b + amount_in));
                env.storage()
                    .persistent()
                    .set(&PoolKey::ResA, &(res_a - out));
                out
            }
        }
    }

    fn setup_pool_harness() -> (AdversarialScenarioHarness, Address) {
        let env = Env::default();
        env.mock_all_auths();
        let pool_id = env.register(DemoAmmPool, ());
        let client = DemoAmmPoolClient::new(&env, &pool_id);
        client.init(&1_000_000, &1_000_000);

        let pool_a = pool_id.clone();
        let pool_b = pool_id.clone();
        let harness = AdversarialScenarioHarness::new(env)
            .track_token("TOKEN_A", move |e, addr| {
                DemoAmmPoolClient::new(e, &pool_a).bal_a(addr)
            })
            .track_token("TOKEN_B", move |e, addr| {
                DemoAmmPoolClient::new(e, &pool_b).bal_b(addr)
            });

        let client = DemoAmmPoolClient::new(harness.env(), &pool_id);
        client.credit(&harness.attacker, &500_000, &0);
        client.credit(&harness.victim, &300_000, &0);

        (harness, pool_id)
    }

    #[test]
    #[should_panic(expected = "was profitable!")]
    fn sandwich_catches_vulnerable_unprotected_pool() {
        let (harness, pool_id) = setup_pool_harness();
        let front_out = std::cell::Cell::new(0i128);

        let report = harness.sandwich(
            |env, attacker| {
                let out = DemoAmmPoolClient::new(env, &pool_id).swap(attacker, &200_000, &0, &true);
                front_out.set(out);
            },
            |env, victim| {
                // Vulnerable: victim passes min_out = 0 (no slippage protection).
                DemoAmmPoolClient::new(env, &pool_id).swap(victim, &300_000, &0, &true);
            },
            |env, attacker| {
                let b_to_sell = front_out.get();
                DemoAmmPoolClient::new(env, &pool_id).swap(attacker, &b_to_sell, &0, &false);
            },
        );

        assert!(report.attacker_net_profit() > 0);
        assert!(report.format_pnl_report().contains("front_run"));
        report.assert_attack_unprofitable(0);
    }

    #[test]
    fn sandwich_passes_on_slippage_protected_pool() {
        let (harness, pool_id) = setup_pool_harness();
        let front_out = std::cell::Cell::new(0i128);

        let report = harness.sandwich(
            |env, attacker| {
                let out = DemoAmmPoolClient::new(env, &pool_id).swap(attacker, &200_000, &0, &true);
                front_out.set(out);
            },
            |env, victim| {
                // Slippage-protected: victim expects at least ~220_000 B for 300_000 A.
                DemoAmmPoolClient::new(env, &pool_id).swap(victim, &300_000, &220_000, &true);
            },
            |env, attacker| {
                let b_to_sell = front_out.get();
                DemoAmmPoolClient::new(env, &pool_id).swap(attacker, &b_to_sell, &0, &false);
            },
        );

        // Victim tx reverted cleanly, so attacker only lost swap fees on the round trip.
        assert!(!report.steps[1].succeeded);
        assert!(report.attacker_net_profit() < 0);
        report.assert_attack_unprofitable(0);
    }

    #[contract]
    pub struct DemoVault;

    #[contractimpl]
    impl DemoVault {
        pub fn set_bal(env: Env, user: Address, amount: i128) {
            env.storage().persistent().set(&user, &amount);
        }

        pub fn bal(env: Env, user: Address) -> i128 {
            env.storage().persistent().get(&user).unwrap_or(0)
        }

        pub fn set_assets(env: Env, assets: i128) {
            env.storage()
                .instance()
                .set(&symbol_short!("assets"), &assets);
        }

        pub fn set_shares(env: Env, shares: i128) {
            env.storage()
                .instance()
                .set(&symbol_short!("shares"), &shares);
        }

        pub fn deposit(env: Env, user: Address, amount: i128, virtual_offset: i128) -> i128 {
            let assets: i128 = env
                .storage()
                .instance()
                .get(&symbol_short!("assets"))
                .unwrap_or(0);
            let shares: i128 = env
                .storage()
                .instance()
                .get(&symbol_short!("shares"))
                .unwrap_or(0);
            let minted = if shares == 0 {
                amount
            } else {
                (amount * (shares + virtual_offset)) / (assets + virtual_offset)
            };
            let bal = Self::bal(env.clone(), user.clone());
            env.storage().persistent().set(&user, &(bal - amount));
            env.storage()
                .instance()
                .set(&symbol_short!("assets"), &(assets + amount));
            env.storage()
                .instance()
                .set(&symbol_short!("shares"), &(shares + minted));
            minted
        }

        pub fn donate(env: Env, user: Address, amount: i128) {
            let bal = Self::bal(env.clone(), user.clone());
            env.storage().persistent().set(&user, &(bal - amount));
            let assets: i128 = env
                .storage()
                .instance()
                .get(&symbol_short!("assets"))
                .unwrap_or(0);
            env.storage()
                .instance()
                .set(&symbol_short!("assets"), &(assets + amount));
        }

        pub fn redeem(env: Env, user: Address, burn_shares: i128, virtual_offset: i128) -> i128 {
            let assets: i128 = env
                .storage()
                .instance()
                .get(&symbol_short!("assets"))
                .unwrap_or(0);
            let shares: i128 = env
                .storage()
                .instance()
                .get(&symbol_short!("shares"))
                .unwrap_or(0);
            let out = (burn_shares * (assets + virtual_offset)) / (shares + virtual_offset);
            let bal = Self::bal(env.clone(), user.clone());
            env.storage().persistent().set(&user, &(bal + out));
            env.storage()
                .instance()
                .set(&symbol_short!("assets"), &(assets - out));
            env.storage()
                .instance()
                .set(&symbol_short!("shares"), &(shares - burn_shares));
            out
        }
    }

    #[test]
    fn first_depositor_donation_and_dust_griefing_reports_track_pnl() {
        let env = Env::default();
        env.mock_all_auths();
        let vault_id = env.register(DemoVault, ());
        let vault_reader = vault_id.clone();
        let harness = AdversarialScenarioHarness::new(env).track_token("USDC", move |e, addr| {
            DemoVaultClient::new(e, &vault_reader).bal(addr)
        });

        let client = DemoVaultClient::new(harness.env(), &vault_id);
        client.set_bal(&harness.attacker, &1_000_000);
        client.set_bal(&harness.victim, &1_000_000);
        client.set_bal(&harness.keeper, &100_000);

        // Protected vault with virtual_offset = 1_000_000 prevents profitable donation attack.
        let attacker_shares = std::cell::Cell::new(0i128);
        let report = harness.first_depositor_donation(
            |e, attacker| {
                let s = DemoVaultClient::new(e, &vault_id).deposit(attacker, &1, &1_000_000);
                attacker_shares.set(s);
            },
            |e, attacker| {
                DemoVaultClient::new(e, &vault_id).donate(attacker, &100_000);
            },
            |e, victim| {
                DemoVaultClient::new(e, &vault_id).deposit(victim, &100_000, &1_000_000);
            },
            |e, attacker| {
                let s = attacker_shares.get();
                DemoVaultClient::new(e, &vault_id).redeem(attacker, &s, &1_000_000);
            },
        );
        report.assert_attack_unprofitable(0);

        // Dust griefing scenario
        let grief = harness.dust_griefing(
            3,
            |e, attacker, _i| {
                DemoVaultClient::new(e, &vault_id).donate(attacker, &1);
            },
            |e, keeper| {
                DemoVaultClient::new(e, &vault_id).deposit(keeper, &1_000, &1_000_000);
            },
        );
        assert_eq!(grief.steps.len(), 4);
        assert_eq!(grief.net_pnl(ActorRole::Attacker, "USDC"), -3);
        grief.assert_attack_unprofitable(0);
    }
}
