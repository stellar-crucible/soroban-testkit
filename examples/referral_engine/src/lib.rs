#![no_std]
//! Referral commissions with immutable attribution
use soroban_sdk::{contract, contracterror, contractimpl, contracttype, Address, Env};
#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum Fault {
    Exists = 1,
    Missing = 2,
    Invalid = 3,
    Cycle = 4,
    Locked = 5,
    Empty = 6,
}
#[contracttype]
#[derive(Clone, Debug)]
pub struct State {
    pub admin: Address,
    pub cap: u32,
    pub tiers: u32,
}
#[contracttype]
#[derive(Clone, Debug)]
enum Key {
    Config,
    Parent(Address),
    Used(Address),
    Credit(Address),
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

    /// Set the aggregate ceiling in basis points and select one to three tiers.
    pub fn init(e: Env, admin: Address, cap: u32, tiers: u32) -> Result<(), Fault> {
        if read(&e).is_ok() {
            return Err(Fault::Exists);
        }
        if !(1..=10000).contains(&cap) || !(1..=3).contains(&tiers) {
            return Err(Fault::Invalid);
        }
        admin.require_auth();
        save(&e, &State { admin, cap, tiers });
        Ok(())
    }
    /// Bind a user once, before their first fee. Reject unbounded ancestry.
    pub fn register(e: Env, user: Address, parent: Address) -> Result<(), Fault> {
        read(&e)?;
        user.require_auth();
        let db = e.storage().persistent();
        if db.has(&Key::Parent(user.clone())) || db.has(&Key::Used(user.clone())) {
            return Err(Fault::Locked);
        }
        let mut next = parent.clone();
        for _ in 0..64 {
            if next == user {
                return Err(Fault::Cycle);
            }
            match db.get::<_, Address>(&Key::Parent(next)) {
                Some(p) => next = p,
                None => {
                    db.set(&Key::Parent(user), &parent);
                    return Ok(());
                }
            }
        }
        Err(Fault::Invalid)
    }
    /// Return an unclaimed credit in internal fee units.
    pub fn credit(e: Env, user: Address) -> i128 {
        e.storage()
            .persistent()
            .get(&Key::Credit(user))
            .unwrap_or(0)
    }
    /// The operator reports a paid fee. Each tier receives half the prior allocation.
    pub fn accrue(e: Env, user: Address, fee: i128) -> Result<i128, Fault> {
        let s = read(&e)?;
        s.admin.require_auth();
        if fee <= 0 {
            return Err(Fault::Invalid);
        }
        let db = e.storage().persistent();
        db.set(&Key::Used(user.clone()), &true);
        let cap = i128::from(s.cap);
        let pool = fee / 10000 * cap + fee % 10000 * cap / 10000;
        let mut current = user;
        let mut total = 0;
        for depth in 0..s.tiers {
            let Some(parent) = db.get::<_, Address>(&Key::Parent(current)) else {
                break;
            };
            let share = pool >> (depth + 1);
            let key = Key::Credit(parent.clone());
            let balance: i128 = db.get(&key).unwrap_or(0);
            db.set(&key, &balance.checked_add(share).ok_or(Fault::Invalid)?);
            total += share;
            current = parent;
        }
        Ok(total)
    }
    /// Consume a balance once. A production token integration would transfer here.
    pub fn claim(e: Env, user: Address) -> Result<i128, Fault> {
        user.require_auth();
        let amount = Self::credit(e.clone(), user.clone());
        if amount == 0 {
            return Err(Fault::Empty);
        }
        e.storage().persistent().remove(&Key::Credit(user));
        Ok(amount)
    }
}
