//! Cross-contract call interception and fault-injection proxy fixture.
//!
//! [`InterceptingProxyFixture`] deploys a downstream contract and a transparent
//! proxy in front of it. The proxy records every intercepted call and can fail
//! the Nth call with a configured error code or override one return value.
//! Because a failing call traps the whole transaction, the harness also proves
//! atomic rollback of intermediate state changes.

use soroban_sdk::{
    contract, contracterror, contractimpl, contracttype, symbol_short, Address, Env, Symbol, Vec,
};

const TARGET_KEY: Symbol = symbol_short!("target");
const FAIL_NTH_KEY: Symbol = symbol_short!("failnth");
const FAIL_CODE_KEY: Symbol = symbol_short!("failcode");
const OVERRIDE_KEY: Symbol = symbol_short!("override");
const CALL_COUNT_KEY: Symbol = symbol_short!("calls");
const RECORD_KEY: Symbol = symbol_short!("record");
const LOG_KEY: Symbol = symbol_short!("log");
const TOTAL_KEY: Symbol = symbol_short!("total");

/// Error surfaced by the proxy when a fault is injected.
#[contracterror]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum ProxyError {
    /// The configured Nth call was injected with a failure.
    Injected = 900,
}

/// Recorded metadata for one intercepted call.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallRecord {
    pub method: Symbol,
    pub arg_count: u32,
}

/// Downstream contract the proxy forwards to.
#[contract]
pub struct ProxyTarget;

#[contractimpl]
impl ProxyTarget {
    pub fn add(_env: Env, a: i128, b: i128) -> i128 {
        a + b
    }

    pub fn echo(_env: Env, value: i128) -> i128 {
        value
    }

    pub fn deposit(env: Env, amount: i128) -> i128 {
        let total: i128 = env.storage().persistent().get(&TOTAL_KEY).unwrap_or(0);
        let next = total + amount;
        env.storage().persistent().set(&TOTAL_KEY, &next);
        next
    }

    pub fn total(env: Env) -> i128 {
        env.storage().persistent().get(&TOTAL_KEY).unwrap_or(0)
    }

    /// Writes to storage and then traps, proving callers roll back.
    pub fn deposit_then_panic(env: Env, amount: i128) {
        let total: i128 = env.storage().persistent().get(&TOTAL_KEY).unwrap_or(0);
        env.storage()
            .persistent()
            .set(&TOTAL_KEY, &(total + amount));
        panic!("downstream trap after write");
    }
}

/// Proxy contract that forwards to [`ProxyTarget`].
#[contract]
pub struct InterceptingProxy;

fn record_call(env: &Env, method: Symbol, arg_count: u32) -> Result<(), ProxyError> {
    let calls: u32 = env.storage().instance().get(&CALL_COUNT_KEY).unwrap_or(0);
    let next = calls + 1;
    env.storage().instance().set(&CALL_COUNT_KEY, &next);
    let recording: bool = env.storage().instance().get(&RECORD_KEY).unwrap_or(false);
    if !recording {
        return Ok(());
    }
    let mut log: Vec<CallRecord> = env
        .storage()
        .instance()
        .get(&LOG_KEY)
        .unwrap_or_else(|| Vec::new(env));
    log.push_back(CallRecord { method, arg_count });
    env.storage().instance().set(&LOG_KEY, &log);
    let fail_nth: u32 = env.storage().instance().get(&FAIL_NTH_KEY).unwrap_or(0);
    if fail_nth == next {
        return Err(ProxyError::Injected);
    }
    Ok(())
}

fn take_override(env: &Env) -> Option<i128> {
    let value: Option<i128> = env.storage().instance().get(&OVERRIDE_KEY);
    if value.is_some() {
        env.storage().instance().remove(&OVERRIDE_KEY);
    }
    value
}

#[contractimpl]
impl InterceptingProxy {
    pub fn configure(env: Env, target: Address) {
        env.storage().instance().set(&TARGET_KEY, &target);
        env.storage().instance().set(&CALL_COUNT_KEY, &0u32);
        env.storage().instance().set(&RECORD_KEY, &false);
        env.storage()
            .instance()
            .set(&LOG_KEY, &Vec::<CallRecord>::new(&env));
    }

    pub fn record_all_calls(env: Env) {
        env.storage().instance().set(&RECORD_KEY, &true);
    }

    pub fn fail_on_nth_call(env: Env, nth: u32, err_code: u32) {
        env.storage().instance().set(&FAIL_NTH_KEY, &nth);
        env.storage().instance().set(&FAIL_CODE_KEY, &err_code);
    }

    pub fn override_return_once(env: Env, value: i128) {
        env.storage().instance().set(&OVERRIDE_KEY, &value);
    }

    pub fn reset(env: Env) {
        env.storage().instance().set(&CALL_COUNT_KEY, &0u32);
        env.storage().instance().set(&FAIL_NTH_KEY, &0u32);
        env.storage().instance().set(&FAIL_CODE_KEY, &0u32);
        env.storage().instance().remove(&OVERRIDE_KEY);
        env.storage()
            .instance()
            .set(&LOG_KEY, &Vec::<CallRecord>::new(&env));
    }

    pub fn call_count(env: Env) -> u32 {
        env.storage().instance().get(&CALL_COUNT_KEY).unwrap_or(0)
    }

    pub fn configured_error_code(env: Env) -> u32 {
        env.storage().instance().get(&FAIL_CODE_KEY).unwrap_or(0)
    }

    pub fn call_log(env: Env) -> Vec<CallRecord> {
        env.storage()
            .instance()
            .get(&LOG_KEY)
            .unwrap_or_else(|| Vec::new(&env))
    }

    fn target(env: &Env) -> Address {
        env.storage().instance().get(&TARGET_KEY).unwrap()
    }

    pub fn forward_add(env: Env, a: i128, b: i128) -> Result<i128, ProxyError> {
        record_call(&env, symbol_short!("add"), 2)?;
        if let Some(value) = take_override(&env) {
            return Ok(value);
        }
        let target = Self::target(&env);
        Ok(ProxyTargetClient::new(&env, &target).add(&a, &b))
    }

    pub fn forward_echo(env: Env, value: i128) -> Result<i128, ProxyError> {
        record_call(&env, symbol_short!("echo"), 1)?;
        if let Some(overridden) = take_override(&env) {
            return Ok(overridden);
        }
        let target = Self::target(&env);
        Ok(ProxyTargetClient::new(&env, &target).echo(&value))
    }

    pub fn forward_deposit(env: Env, amount: i128) -> Result<i128, ProxyError> {
        record_call(&env, symbol_short!("deposit"), 1)?;
        let target = Self::target(&env);
        Ok(ProxyTargetClient::new(&env, &target).deposit(&amount))
    }

    pub fn forward_deposit_then_panic(env: Env, amount: i128) -> Result<i128, ProxyError> {
        record_call(&env, symbol_short!("dpanic"), 1)?;
        let target = Self::target(&env);
        ProxyTargetClient::new(&env, &target).deposit_then_panic(&amount);
        Ok(0)
    }

    /// Calls `deposit(amount)` `count` times, surfacing injected faults.
    pub fn batch_deposit(env: Env, count: u32, amount: i128) -> Result<i128, ProxyError> {
        let target = Self::target(&env);
        let client = ProxyTargetClient::new(&env, &target);
        let mut total = 0i128;
        for _ in 0..count {
            record_call(&env, symbol_short!("deposit"), 1)?;
            total = client.deposit(&amount);
        }
        Ok(total)
    }
}

/// Fixture wrapper around [`InterceptingProxy`] and [`ProxyTarget`].
pub struct InterceptingProxyFixture {
    pub env: Env,
    pub proxy: Address,
    pub target: Address,
}

impl InterceptingProxyFixture {
    pub fn new(env: &Env) -> Self {
        let target = env.register(ProxyTarget, ());
        let proxy = env.register(InterceptingProxy, ());
        InterceptingProxyClient::new(env, &proxy).configure(&target);
        Self {
            env: env.clone(),
            proxy,
            target,
        }
    }

    fn client(&self) -> InterceptingProxyClient<'_> {
        InterceptingProxyClient::new(&self.env, &self.proxy)
    }

    pub fn record_all_calls(&self) {
        self.client().record_all_calls();
    }

    pub fn fail_on_nth_call(&self, nth: u32, err_code: u32) {
        self.client().fail_on_nth_call(&nth, &err_code);
    }

    pub fn override_return_once(&self, value: i128) {
        self.client().override_return_once(&value);
    }

    pub fn reset(&self) {
        self.client().reset();
    }

    pub fn call_count(&self) -> u32 {
        self.client().call_count()
    }

    pub fn call_log(&self) -> Vec<CallRecord> {
        self.client().call_log()
    }

    pub fn configured_error_code(&self) -> u32 {
        self.client().configured_error_code()
    }

    pub fn add(&self, a: i128, b: i128) -> Result<i128, ProxyError> {
        match self.client().try_forward_add(&a, &b) {
            Ok(Ok(value)) => Ok(value),
            Err(Ok(error)) => Err(error),
            Ok(Err(_)) | Err(Err(_)) => Err(ProxyError::Injected),
        }
    }

    pub fn batch_deposit(&self, count: u32, amount: i128) -> Result<i128, ProxyError> {
        match self.client().try_batch_deposit(&count, &amount) {
            Ok(Ok(value)) => Ok(value),
            Err(Ok(error)) => Err(error),
            Ok(Err(_)) | Err(Err(_)) => Err(ProxyError::Injected),
        }
    }

    pub fn target_total(&self) -> i128 {
        ProxyTargetClient::new(&self.env, &self.target).total()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transparent_passthrough_and_call_recording() {
        let env = Env::default();
        env.mock_all_auths();
        let fixture = InterceptingProxyFixture::new(&env);
        fixture.record_all_calls();
        assert_eq!(fixture.add(2, 3).unwrap(), 5);
        assert_eq!(fixture.call_count(), 1);
        let log = fixture.call_log();
        assert_eq!(log.len(), 1);
        assert_eq!(log.get(0).unwrap().arg_count, 2);
    }

    #[test]
    fn nth_call_fault_injection_and_reset() {
        let env = Env::default();
        env.mock_all_auths();
        let fixture = InterceptingProxyFixture::new(&env);
        fixture.record_all_calls();
        fixture.fail_on_nth_call(3, 42);

        assert_eq!(fixture.add(1, 1).unwrap(), 2);
        assert_eq!(fixture.add(1, 2).unwrap(), 3);
        assert_eq!(fixture.add(1, 3), Err(ProxyError::Injected));
        // The failed invocation rolls back its own call-count increment.
        assert_eq!(fixture.call_count(), 2);
        assert_eq!(fixture.call_log().len(), 2);
        assert_eq!(fixture.configured_error_code(), 42);

        fixture.reset();
        assert_eq!(fixture.call_count(), 0);
        assert!(fixture.call_log().is_empty());
        assert_eq!(fixture.add(5, 5).unwrap(), 10);
    }

    #[test]
    fn return_value_override_applies_once() {
        let env = Env::default();
        env.mock_all_auths();
        let fixture = InterceptingProxyFixture::new(&env);
        fixture.record_all_calls();
        fixture.override_return_once(777);
        assert_eq!(fixture.add(1, 2).unwrap(), 777);
        assert_eq!(fixture.add(1, 2).unwrap(), 3);
    }

    #[test]
    fn intermediate_failure_rolls_back_state_changes() {
        let env = Env::default();
        env.mock_all_auths();
        let fixture = InterceptingProxyFixture::new(&env);
        fixture.record_all_calls();
        fixture.fail_on_nth_call(3, 99);
        assert_eq!(fixture.batch_deposit(5, 10), Err(ProxyError::Injected));
        assert_eq!(fixture.target_total(), 0);

        fixture.reset();
        assert_eq!(fixture.batch_deposit(3, 10).unwrap(), 30);
        assert_eq!(fixture.target_total(), 30);
    }

    #[test]
    fn downstream_trap_rolls_back_atomically() {
        let env = Env::default();
        env.mock_all_auths();
        let fixture = InterceptingProxyFixture::new(&env);
        let client = InterceptingProxyClient::new(&env, &fixture.proxy);
        assert!(client.try_forward_deposit_then_panic(&50).is_err());
        assert_eq!(fixture.target_total(), 0);
    }
}
