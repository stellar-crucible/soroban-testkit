#![no_std]
//! Milestone payroll with a dispute window
use soroban_sdk::{contract, contracterror, contractimpl, contracttype, Address, Env};
#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum Fault {
    Exists = 1,
    Missing = 2,
    Invalid = 3,
    Phase = 4,
    Early = 5,
    Late = 6,
}
#[contracttype]
#[derive(Clone, Debug)]
pub struct State {
    pub client: Address,
    pub worker: Address,
    pub arbiter: Address,
    pub locked: i128,
    pub window: u64,
    pub deadline: Option<u64>,
    pub frozen: bool,
    pub paid: i128,
    pub refund: i128,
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

    /// Record one client-funded milestone in internal units.
    pub fn fund(
        e: Env,
        client: Address,
        worker: Address,
        arbiter: Address,
        amount: i128,
        window: u64,
    ) -> Result<(), Fault> {
        if read(&e).is_ok() {
            return Err(Fault::Exists);
        }
        if amount <= 0 || window == 0 || client == worker || worker == arbiter || client == arbiter
        {
            return Err(Fault::Invalid);
        }
        client.require_auth();
        save(
            &e,
            &State {
                client,
                worker,
                arbiter,
                locked: amount,
                window,
                deadline: None,
                frozen: false,
                paid: 0,
                refund: 0,
            },
        );
        Ok(())
    }
    /// The worker attests delivery once and starts review.
    pub fn submit(e: Env) -> Result<(), Fault> {
        let mut s = read(&e)?;
        if s.deadline.is_some() {
            return Err(Fault::Phase);
        }
        s.worker.require_auth();
        s.deadline = Some(
            e.ledger()
                .timestamp()
                .checked_add(s.window)
                .ok_or(Fault::Invalid)?,
        );
        save(&e, &s);
        Ok(())
    }
    /// Only the client can freeze a pending payment before the deadline.
    pub fn dispute(e: Env) -> Result<(), Fault> {
        let mut s = read(&e)?;
        if s.frozen || s.locked == 0 {
            return Err(Fault::Phase);
        }
        if e.ledger().timestamp() >= s.deadline.ok_or(Fault::Phase)? {
            return Err(Fault::Late);
        }
        s.client.require_auth();
        s.frozen = true;
        save(&e, &s);
        Ok(())
    }
    /// Anyone can trigger the predefined payout once review expires.
    pub fn release(e: Env) -> Result<(), Fault> {
        let mut s = read(&e)?;
        if s.frozen || s.locked == 0 {
            return Err(Fault::Phase);
        }
        if e.ledger().timestamp() < s.deadline.ok_or(Fault::Phase)? {
            return Err(Fault::Early);
        }
        s.paid = s.locked;
        s.locked = 0;
        save(&e, &s);
        Ok(())
    }
    /// Allocate the disputed amount between worker and client exactly once.
    pub fn resolve(e: Env, award: i128) -> Result<(), Fault> {
        let mut s = read(&e)?;
        if !s.frozen {
            return Err(Fault::Phase);
        }
        if !(0..=s.locked).contains(&award) {
            return Err(Fault::Invalid);
        }
        s.arbiter.require_auth();
        s.paid = award;
        s.refund = s.locked - award;
        s.locked = 0;
        s.frozen = false;
        save(&e, &s);
        Ok(())
    }
}
