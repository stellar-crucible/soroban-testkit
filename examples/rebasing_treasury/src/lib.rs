#![no_std]
//! Oracle-gated rebasing treasury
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
    Limited = 6,
}
#[contracttype]
#[derive(Clone, Debug)]
pub struct State {
    pub oracle: Address,
    pub staker: Address,
    pub supply: i128,
    pub cap: i128,
    pub bonds: i128,
    pub price: u32,
    pub next: u64,
    pub remaining: i128,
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

    /// Model one staker holding the full circulating balance.
    pub fn init(
        e: Env,
        oracle: Address,
        staker: Address,
        supply: i128,
        cap: i128,
    ) -> Result<(), Fault> {
        if read(&e).is_ok() {
            return Err(Fault::Exists);
        }
        if supply <= 0 || cap < supply {
            return Err(Fault::Invalid);
        }
        oracle.require_auth();
        save(
            &e,
            &State {
                oracle,
                staker,
                supply,
                cap,
                bonds: 0,
                price: 0,
                next: 0,
                remaining: 0,
            },
        );
        Ok(())
    }
    /// Accept one signed TWAP per minute. The peg is 10,000 basis points.
    pub fn evaluate(e: Env, twap: u32) -> Result<(), Fault> {
        let mut s = read(&e)?;
        s.oracle.require_auth();
        let now = e.ledger().timestamp();
        if now < s.next {
            return Err(Fault::Early);
        }
        if twap == 0 {
            return Err(Fault::Invalid);
        }
        s.next = now.checked_add(60).ok_or(Fault::Invalid)?;
        s.price = twap;
        s.remaining = s.supply / 20;
        if twap > 10500 {
            // Reserve the expansion allowance for outstanding debt first.
            let mint = s
                .remaining
                .saturating_sub(s.bonds.saturating_add(s.bonds / 10))
                .max(0)
                .min(s.cap - s.supply - s.bonds);
            s.supply += mint;
            s.remaining -= mint;
        }
        save(&e, &s);
        Ok(())
    }
    /// Exchange circulating units for principal during a contraction.
    pub fn bond(e: Env, amount: i128) -> Result<(), Fault> {
        let mut s = read(&e)?;
        if s.price == 0 || s.price >= 9500 || e.ledger().timestamp() >= s.next {
            return Err(Fault::Phase);
        }
        if amount <= 0 {
            return Err(Fault::Invalid);
        }
        if amount > s.remaining {
            return Err(Fault::Limited);
        }
        s.staker.require_auth();
        s.supply -= amount;
        s.bonds += amount;
        s.remaining -= amount;
        save(&e, &s);
        Ok(())
    }
    /// Redeem principal plus a ten-percent premium rounded down.
    pub fn redeem(e: Env, amount: i128) -> Result<(), Fault> {
        let mut s = read(&e)?;
        if s.price <= 10500 || e.ledger().timestamp() >= s.next {
            return Err(Fault::Phase);
        }
        if amount <= 0 || amount > s.bonds {
            return Err(Fault::Invalid);
        }
        let premium = amount / 10;
        let payout = amount.checked_add(premium).ok_or(Fault::Limited)?;
        if payout > s.remaining || premium > s.cap - s.supply - s.bonds {
            return Err(Fault::Limited);
        }
        s.staker.require_auth();
        s.bonds -= amount;
        s.supply += payout;
        s.remaining -= payout;
        save(&e, &s);
        Ok(())
    }
}
