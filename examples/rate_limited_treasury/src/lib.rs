#![no_std]
//! Rate-limited treasury with guardian override
use soroban_sdk::{contract, contracterror, contractimpl, contracttype, Address, Env};
#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum Fault {
    Exists = 1,
    Missing = 2,
    Invalid = 3,
    Limited = 4,
}
#[contracttype]
#[derive(Clone, Debug)]
pub struct State {
    pub owner: Address,
    pub first: Address,
    pub second: Address,
    pub balance: i128,
    pub cap: i128,
    pub window: u64,
    pub debits: soroban_sdk::Map<u64, i128>,
    pub overrides: i128,
}
#[contracttype]
#[derive(Clone, Debug)]
enum Key {
    Config,
}
fn read(e: &Env) -> Result<State, Fault> {
    e.storage()
        .instance()
        .get(&Key::Config)
        .ok_or(Fault::Missing)
}
fn save(e: &Env, s: &State) {
    e.storage().instance().set(&Key::Config, s)
}
#[contract]
pub struct Example;
#[contractimpl]
impl Example {
    /// Read the current accounting snapshot.
    pub fn state(e: Env) -> Result<State, Fault> {
        read(&e)
    }

    /// Configure a treasury with two independent emergency signers.
    pub fn init(
        e: Env,
        owner: Address,
        first: Address,
        second: Address,
        balance: i128,
        cap: i128,
        window: u64,
    ) -> Result<(), Fault> {
        if read(&e).is_ok() {
            return Err(Fault::Exists);
        }
        if balance <= 0
            || cap <= 0
            || window == 0
            || owner == first
            || owner == second
            || first == second
        {
            return Err(Fault::Invalid);
        }
        owner.require_auth();
        save(
            &e,
            &State {
                owner,
                first,
                second,
                balance,
                cap,
                window,
                debits: soroban_sdk::Map::new(&e),
                overrides: 0,
            },
        );
        Ok(())
    }
    /// Keep debits in the half-open interval (now - window, now].
    pub fn withdraw(e: Env, amount: i128) -> Result<(), Fault> {
        let mut s = read(&e)?;
        if amount <= 0 || amount > s.balance {
            return Err(Fault::Invalid);
        }
        s.owner.require_auth();
        let now = e.ledger().timestamp();
        let mut remaining = s.cap;
        let mut active = soroban_sdk::Map::new(&e);
        for (time, value) in s.debits.iter() {
            if now.saturating_sub(time) < s.window {
                remaining -= value;
                active.set(time, value);
            }
        }
        if amount > remaining {
            return Err(Fault::Limited);
        }
        let same = active.get(now).unwrap_or(0);
        active.set(now, same + amount);
        s.debits = active;
        s.balance -= amount;
        save(&e, &s);
        Ok(())
    }
    /// Bypass only the rate limit. Both configured guardians must authorize.
    pub fn emergency(e: Env, amount: i128) -> Result<(), Fault> {
        let mut s = read(&e)?;
        if amount <= 0 || amount > s.balance {
            return Err(Fault::Invalid);
        }
        s.first.require_auth();
        s.second.require_auth();
        s.balance -= amount;
        s.overrides += amount;
        save(&e, &s);
        Ok(())
    }
}
