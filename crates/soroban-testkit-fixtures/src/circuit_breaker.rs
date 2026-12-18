//! Pause / emergency-circuit-breaker verification harness.
//!
//! [`PauseMatrixHarness`] registers the actions a contract must block while
//! paused, the actions that must stay open (emergency exits and view calls),
//! and the pause/unpause triggers. [`PauseMatrixHarness::run`] walks the full
//! lifecycle — active, paused, unpaused — and reports every action that either
//! forgets its pause guard or is mistakenly blocked while paused.

use soroban_sdk::{contract, contracterror, contractimpl, symbol_short, Address, Env, Symbol};

const ADMIN: Symbol = symbol_short!("admin");
const PAUSED: Symbol = symbol_short!("paused");

/// Errors returned by the bundled [`PausableContract`].
#[contracterror]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum CircuitBreakerError {
    /// The contract is paused and the action is blocked.
    Paused = 1,
}

/// Reference pausable contract used by the harness tests.
#[contract]
pub struct PausableContract;

#[contractimpl]
impl PausableContract {
    pub fn init(env: Env, admin: Address) {
        env.storage().instance().set(&ADMIN, &admin);
        env.storage().instance().set(&PAUSED, &false);
    }

    pub fn pause(env: Env) {
        let admin: Address = env.storage().instance().get(&ADMIN).unwrap();
        admin.require_auth();
        env.storage().instance().set(&PAUSED, &true);
    }

    pub fn unpause(env: Env) {
        let admin: Address = env.storage().instance().get(&ADMIN).unwrap();
        admin.require_auth();
        env.storage().instance().set(&PAUSED, &false);
    }

    pub fn is_paused(env: Env) -> bool {
        env.storage().instance().get(&PAUSED).unwrap_or(true)
    }

    /// A state-mutating action guarded by `require_not_paused`.
    pub fn action(env: Env) -> Result<(), CircuitBreakerError> {
        if env.storage().instance().get(&PAUSED).unwrap_or(true) {
            return Err(CircuitBreakerError::Paused);
        }
        Ok(())
    }

    /// An emergency path that must remain available while paused.
    pub fn emergency_withdraw(env: Env) -> Result<(), CircuitBreakerError> {
        let _ = env.ledger().sequence();
        Ok(())
    }
}

/// Reference contract that forgets the pause guard on `leaky_action`.
#[contract]
pub struct LeakyPausableContract;

#[contractimpl]
impl LeakyPausableContract {
    pub fn init(env: Env, admin: Address) {
        env.storage().instance().set(&ADMIN, &admin);
        env.storage().instance().set(&PAUSED, &false);
    }

    pub fn pause(env: Env) {
        let admin: Address = env.storage().instance().get(&ADMIN).unwrap();
        admin.require_auth();
        env.storage().instance().set(&PAUSED, &true);
    }

    pub fn unpause(env: Env) {
        let admin: Address = env.storage().instance().get(&ADMIN).unwrap();
        admin.require_auth();
        env.storage().instance().set(&PAUSED, &false);
    }

    pub fn guard_only(env: Env) -> Result<(), CircuitBreakerError> {
        if env.storage().instance().get(&PAUSED).unwrap_or(true) {
            return Err(CircuitBreakerError::Paused);
        }
        Ok(())
    }

    /// Deliberately missing the pause check.
    pub fn leaky_action(_env: Env) -> Result<(), CircuitBreakerError> {
        Ok(())
    }
}

type Action = Box<dyn Fn(&Env) -> Result<(), String>>;

/// Lifecycle phase an action is checked in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PausePhase {
    Active,
    Paused,
    Unpaused,
}

impl PausePhase {
    pub fn as_str(self) -> &'static str {
        match self {
            PausePhase::Active => "active",
            PausePhase::Paused => "paused",
            PausePhase::Unpaused => "unpaused",
        }
    }
}

/// One action checked in one lifecycle phase.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PauseCheck {
    pub action: String,
    pub phase: PausePhase,
    pub expected_to_succeed: bool,
    pub actual_result: Result<(), String>,
    pub passed: bool,
}

impl PauseCheck {
    pub fn describe(&self) -> String {
        let status = if self.passed { "PASS" } else { "FAIL" };
        let expected = if self.expected_to_succeed {
            "allow"
        } else {
            "block"
        };
        let actual = match &self.actual_result {
            Ok(()) => "succeeded".to_string(),
            Err(error) => format!("failed ({error})"),
        };
        format!(
            "[{status}] {} / {}: expected {expected}, {actual}",
            self.action,
            self.phase.as_str()
        )
    }
}

/// Full lifecycle report from [`PauseMatrixHarness::run`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PauseMatrixReport {
    pub checks: Vec<PauseCheck>,
    pub leaks: Vec<String>,
    pub overblocked: Vec<String>,
}

impl PauseMatrixReport {
    /// True when every check matched its expectation.
    pub fn passed(&self) -> bool {
        self.checks.iter().all(|check| check.passed)
    }

    /// Renders a pass/fail line for every tested action.
    pub fn render(&self) -> String {
        let mut out = String::from("Pause / circuit-breaker matrix\n");
        for check in &self.checks {
            out.push_str(&check.describe());
            out.push('\n');
        }
        for leak in &self.leaks {
            out.push_str(&format!("[LEAK] {leak}\n"));
        }
        for action in &self.overblocked {
            out.push_str(&format!("[OVERBLOCKED] {action}\n"));
        }
        out.push_str(&format!(
            "Summary: {} checks, {} passed, {} failed\n",
            self.checks.len(),
            self.checks.iter().filter(|c| c.passed).count(),
            self.checks.iter().filter(|c| !c.passed).count()
        ));
        out
    }

    /// Panics with the rendered report when any check failed.
    #[track_caller]
    pub fn assert_pass(&self) {
        assert!(self.passed(), "pause matrix failed:\n{}", self.render());
    }
}

/// Registers pause/unpause triggers and pausable/always-allowed actions.
pub struct PauseMatrixHarness {
    env: Env,
    blocked_actions: Vec<(String, Action)>,
    allowed_actions: Vec<(String, Action)>,
    pause_trigger: Option<Action>,
    unpause_trigger: Option<Action>,
}

impl PauseMatrixHarness {
    pub fn new(env: &Env) -> Self {
        Self {
            env: env.clone(),
            blocked_actions: Vec::new(),
            allowed_actions: Vec::new(),
            pause_trigger: None,
            unpause_trigger: None,
        }
    }

    /// Registers an action that must fail while the contract is paused.
    pub fn register_blocked_action<F>(&mut self, name: &str, action: F) -> &mut Self
    where
        F: Fn(&Env) -> Result<(), String> + 'static,
    {
        self.blocked_actions
            .push((name.to_string(), Box::new(action)));
        self
    }

    /// Registers an action that must keep working while the contract is paused.
    pub fn register_allowed_action<F>(&mut self, name: &str, action: F) -> &mut Self
    where
        F: Fn(&Env) -> Result<(), String> + 'static,
    {
        self.allowed_actions
            .push((name.to_string(), Box::new(action)));
        self
    }

    pub fn set_pause_trigger<F>(&mut self, action: F) -> &mut Self
    where
        F: Fn(&Env) -> Result<(), String> + 'static,
    {
        self.pause_trigger = Some(Box::new(action));
        self
    }

    pub fn set_unpause_trigger<F>(&mut self, action: F) -> &mut Self
    where
        F: Fn(&Env) -> Result<(), String> + 'static,
    {
        self.unpause_trigger = Some(Box::new(action));
        self
    }

    fn check(
        &self,
        checks: &mut Vec<PauseCheck>,
        action: &str,
        phase: PausePhase,
        expected_to_succeed: bool,
        outcome: Result<(), String>,
    ) {
        let passed = outcome.is_ok() == expected_to_succeed;
        checks.push(PauseCheck {
            action: action.to_string(),
            phase,
            expected_to_succeed,
            actual_result: outcome,
            passed,
        });
    }

    /// Runs the full active → pause → unpause lifecycle.
    pub fn run(&self) -> PauseMatrixReport {
        let mut checks = Vec::new();
        let mut leaks = Vec::new();
        let mut overblocked = Vec::new();
        let env = &self.env;

        // Active phase: every action must succeed.
        for (name, action) in &self.blocked_actions {
            self.check(&mut checks, name, PausePhase::Active, true, action(env));
        }
        for (name, action) in &self.allowed_actions {
            self.check(&mut checks, name, PausePhase::Active, true, action(env));
        }

        // Pause phase: blocked actions must fail, allowed actions must succeed.
        let pause_ok = match &self.pause_trigger {
            Some(trigger) => trigger(env),
            None => Err("no pause trigger registered".to_string()),
        };
        if pause_ok.is_ok() {
            for (name, action) in &self.blocked_actions {
                let outcome = action(env);
                if outcome.is_ok() {
                    leaks.push(name.clone());
                }
                self.check(&mut checks, name, PausePhase::Paused, false, outcome);
            }
            for (name, action) in &self.allowed_actions {
                let outcome = action(env);
                if outcome.is_err() {
                    overblocked.push(name.clone());
                }
                self.check(&mut checks, name, PausePhase::Paused, true, outcome);
            }

            let unpause_ok = match &self.unpause_trigger {
                Some(trigger) => trigger(env),
                None => Err("no unpause trigger registered".to_string()),
            };
            if unpause_ok.is_ok() {
                for (name, action) in &self.blocked_actions {
                    self.check(&mut checks, name, PausePhase::Unpaused, true, action(env));
                }
                for (name, action) in &self.allowed_actions {
                    self.check(&mut checks, name, PausePhase::Unpaused, true, action(env));
                }
            }
        }

        PauseMatrixReport {
            checks,
            leaks,
            overblocked,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use soroban_sdk::testutils::Address as _;

    fn outcome<T, E: std::fmt::Debug, F: std::fmt::Debug>(
        result: Result<Result<T, E>, Result<F, soroban_sdk::InvokeError>>,
    ) -> Result<(), String> {
        match result {
            Ok(Ok(_)) => Ok(()),
            Ok(Err(error)) => Err(format!("{error:?}")),
            Err(Ok(error)) => Err(format!("{error:?}")),
            Err(Err(error)) => Err(format!("{error:?}")),
        }
    }

    #[test]
    fn compliant_contract_passes_full_lifecycle() {
        let env = Env::default();
        env.mock_all_auths();
        let id = env.register(PausableContract, ());
        let client = PausableContractClient::new(&env, &id);
        let admin = Address::generate(&env);
        client.init(&admin);

        let action_id = id.clone();
        let emergency_id = id.clone();
        let pause_id = id.clone();
        let unpause_id = id.clone();

        let mut harness = PauseMatrixHarness::new(&env);
        harness
            .register_blocked_action("action", move |env| {
                outcome(PausableContractClient::new(env, &action_id).try_action())
            })
            .register_allowed_action("emergency_withdraw", move |env| {
                outcome(PausableContractClient::new(env, &emergency_id).try_emergency_withdraw())
            })
            .set_pause_trigger(move |env| {
                outcome(PausableContractClient::new(env, &pause_id).try_pause())
            })
            .set_unpause_trigger(move |env| {
                outcome(PausableContractClient::new(env, &unpause_id).try_unpause())
            });

        let report = harness.run();
        report.assert_pass();
        assert!(report.leaks.is_empty());
        assert!(report.overblocked.is_empty());
        assert!(report.checks.len() >= 5);
        assert!(report.render().contains("emergency_withdraw"));
    }

    #[test]
    fn leaky_contract_is_caught_while_paused() {
        let env = Env::default();
        env.mock_all_auths();
        let id = env.register(LeakyPausableContract, ());
        let client = LeakyPausableContractClient::new(&env, &id);
        let admin = Address::generate(&env);
        client.init(&admin);

        let guarded = id.clone();
        let leaky = id.clone();
        let pause_id = id.clone();
        let unpause_id = id.clone();

        let mut harness = PauseMatrixHarness::new(&env);
        harness
            .register_blocked_action("guard_only", move |env| {
                outcome(LeakyPausableContractClient::new(env, &guarded).try_guard_only())
            })
            .register_blocked_action("leaky_action", move |env| {
                outcome(LeakyPausableContractClient::new(env, &leaky).try_leaky_action())
            })
            .set_pause_trigger(move |env| {
                outcome(LeakyPausableContractClient::new(env, &pause_id).try_pause())
            })
            .set_unpause_trigger(move |env| {
                outcome(LeakyPausableContractClient::new(env, &unpause_id).try_unpause())
            });

        let report = harness.run();
        assert!(!report.passed());
        assert_eq!(report.leaks, vec!["leaky_action".to_string()]);
        assert!(report.render().contains("FAIL"));
    }
}
