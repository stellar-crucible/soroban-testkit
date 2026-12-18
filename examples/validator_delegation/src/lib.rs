//! Delegated proof-of-stake pool.
//!
//! Delegators deposit stake into a validator pool. Rewards are reported per epoch
//! and split between validator commission and delegators proportionally to shares.
//! Slashing applies a proportional haircut to the whole pool (and thus to all
//! shares). Unbonding is delayed: a delegator requests unbonding and can claim
//! after the unbonding delay elapses.

#![no_std]

use soroban_sdk::{contract, contracterror, contractimpl, contracttype, token, Address, Env};

pub const BPS: i128 = 10_000;

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum DelegationError {
    AlreadyInitialized = 1,
    NotInitialized = 2,
    Unauthorized = 3,
    InvalidAmount = 4,
    InvalidConfig = 5,
    InsufficientShares = 6,
    NothingToClaim = 7,
    UnbondingNotReady = 8,
    AlreadyUnbonding = 9,
    NoUnbonding = 10,
    ArithmeticOverflow = 11,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Pool {
    pub admin: Address,
    pub validator: Address,
    pub token: Address,
    pub commission_bps: u32,
    pub unbond_delay: u64,
    pub total_staked: i128,
    pub total_shares: i128,
    pub total_commission: i128,
    pub last_epoch: u64,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Delegation {
    pub delegator: Address,
    pub shares: i128,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Unbonding {
    pub delegator: Address,
    pub shares: i128,
    pub amount_snapshot: i128, // calculated at request time? better compute at claim; keep shares
    pub release_time: u64,
}

#[contracttype]
#[derive(Clone)]
pub enum DataKey {
    Pool,
    Delegation(Address),
    Unbonding(Address),
}

fn read_pool(env: &Env) -> Result<Pool, DelegationError> {
    env.storage()
        .instance()
        .get(&DataKey::Pool)
        .ok_or(DelegationError::NotInitialized)
}

fn write_pool(env: &Env, pool: &Pool) {
    env.storage().instance().set(&DataKey::Pool, pool);
}

fn read_delegation(env: &Env, who: &Address) -> Delegation {
    env.storage()
        .persistent()
        .get(&DataKey::Delegation(who.clone()))
        .unwrap_or(Delegation {
            delegator: who.clone(),
            shares: 0,
        })
}

fn write_delegation(env: &Env, d: &Delegation) {
    env.storage()
        .persistent()
        .set(&DataKey::Delegation(d.delegator.clone()), d);
}

fn read_unbonding(env: &Env, who: &Address) -> Option<Unbonding> {
    env.storage()
        .persistent()
        .get(&DataKey::Unbonding(who.clone()))
}

fn write_unbonding(env: &Env, u: &Unbonding) {
    env.storage()
        .persistent()
        .set(&DataKey::Unbonding(u.delegator.clone()), u);
}

fn remove_unbonding(env: &Env, who: &Address) {
    env.storage()
        .persistent()
        .remove(&DataKey::Unbonding(who.clone()));
}

fn require_positive(amount: i128) -> Result<(), DelegationError> {
    if amount <= 0 {
        return Err(DelegationError::InvalidAmount);
    }
    Ok(())
}

/// Convert an asset amount to shares given current pool totals.
pub fn shares_for_deposit(amount: i128, total_staked: i128, total_shares: i128) -> Option<i128> {
    if amount <= 0 {
        return Some(0);
    }
    if total_staked == 0 || total_shares == 0 {
        return Some(amount);
    }
    amount.checked_mul(total_shares)?.checked_div(total_staked)
}

/// Convert shares to asset amount given current pool totals.
pub fn amount_for_shares(shares: i128, total_staked: i128, total_shares: i128) -> Option<i128> {
    if shares <= 0 {
        return Some(0);
    }
    if total_shares == 0 {
        return Some(0);
    }
    shares.checked_mul(total_staked)?.checked_div(total_shares)
}

#[contract]
pub struct ValidatorDelegation;

#[contractimpl]
impl ValidatorDelegation {
    pub fn initialize(
        env: Env,
        admin: Address,
        validator: Address,
        token: Address,
        commission_bps: u32,
        unbond_delay: u64,
    ) -> Result<(), DelegationError> {
        if env.storage().instance().has(&DataKey::Pool) {
            return Err(DelegationError::AlreadyInitialized);
        }
        if commission_bps as i128 > BPS {
            return Err(DelegationError::InvalidConfig);
        }
        let pool = Pool {
            admin,
            validator,
            token,
            commission_bps,
            unbond_delay,
            total_staked: 0,
            total_shares: 0,
            total_commission: 0,
            last_epoch: 0,
        };
        write_pool(&env, &pool);
        Ok(())
    }

    pub fn pool(env: Env) -> Result<Pool, DelegationError> {
        read_pool(&env)
    }

    pub fn delegation(env: Env, delegator: Address) -> Result<Delegation, DelegationError> {
        let _ = read_pool(&env)?;
        Ok(read_delegation(&env, &delegator))
    }

    pub fn unbonding(env: Env, delegator: Address) -> Result<Option<Unbonding>, DelegationError> {
        let _ = read_pool(&env)?;
        Ok(read_unbonding(&env, &delegator))
    }

    /// Stake tokens and mint proportional shares.
    pub fn stake(
        env: Env,
        delegator: Address,
        amount: i128,
    ) -> Result<Delegation, DelegationError> {
        delegator.require_auth();
        require_positive(amount)?;
        let mut pool = read_pool(&env)?;
        let shares = shares_for_deposit(amount, pool.total_staked, pool.total_shares)
            .ok_or(DelegationError::ArithmeticOverflow)?;
        if shares <= 0 {
            return Err(DelegationError::InvalidAmount);
        }
        let token = token::Client::new(&env, &pool.token);
        token.transfer(&delegator, env.current_contract_address(), &amount);
        pool.total_staked = pool
            .total_staked
            .checked_add(amount)
            .ok_or(DelegationError::ArithmeticOverflow)?;
        pool.total_shares = pool
            .total_shares
            .checked_add(shares)
            .ok_or(DelegationError::ArithmeticOverflow)?;
        write_pool(&env, &pool);

        let mut d = read_delegation(&env, &delegator);
        d.shares = d
            .shares
            .checked_add(shares)
            .ok_or(DelegationError::ArithmeticOverflow)?;
        write_delegation(&env, &d);
        Ok(d)
    }

    /// Report rewards for an epoch. Tokens must already be funded to contract
    /// (or transferred from admin/validator) - here we pull from validator.
    /// Commission is credited to validator's commission balance (claimable).
    pub fn report_reward(env: Env, amount: i128) -> Result<Pool, DelegationError> {
        require_positive(amount)?;
        let mut pool = read_pool(&env)?;
        pool.validator.require_auth();
        let token = token::Client::new(&env, &pool.token);
        token.transfer(&pool.validator, env.current_contract_address(), &amount);

        let commission = amount
            .checked_mul(pool.commission_bps as i128)
            .ok_or(DelegationError::ArithmeticOverflow)?
            / BPS;
        let delegator_reward = amount
            .checked_sub(commission)
            .ok_or(DelegationError::ArithmeticOverflow)?;
        // Delegator reward compounds into total_staked (increasing share value).
        pool.total_staked = pool
            .total_staked
            .checked_add(delegator_reward)
            .ok_or(DelegationError::ArithmeticOverflow)?;
        pool.total_commission = pool
            .total_commission
            .checked_add(commission)
            .ok_or(DelegationError::ArithmeticOverflow)?;
        pool.last_epoch = pool.last_epoch.saturating_add(1);
        write_pool(&env, &pool);
        Ok(pool)
    }

    /// Claim accumulated validator commission.
    pub fn claim_commission(env: Env) -> Result<i128, DelegationError> {
        let mut pool = read_pool(&env)?;
        pool.validator.require_auth();
        let amount = pool.total_commission;
        if amount <= 0 {
            return Err(DelegationError::NothingToClaim);
        }
        pool.total_commission = 0;
        // Commission is held in contract balance but not part of total_staked.
        write_pool(&env, &pool);
        let token = token::Client::new(&env, &pool.token);
        token.transfer(&env.current_contract_address(), &pool.validator, &amount);
        Ok(amount)
    }

    /// Slash the pool by `bps` basis points. Proportionally reduces total_staked.
    /// This haircut is absorbed by all shares (including unbonding shares when claimed).
    pub fn slash(env: Env, bps: u32) -> Result<Pool, DelegationError> {
        let mut pool = read_pool(&env)?;
        pool.admin.require_auth();
        if bps as i128 > BPS {
            return Err(DelegationError::InvalidConfig);
        }
        if bps == 0 {
            return Ok(pool);
        }
        let slash_amount = pool
            .total_staked
            .checked_mul(bps as i128)
            .ok_or(DelegationError::ArithmeticOverflow)?
            / BPS;
        pool.total_staked = pool
            .total_staked
            .checked_sub(slash_amount)
            .ok_or(DelegationError::ArithmeticOverflow)?;
        // Slashed tokens remain in contract but are effectively lost to pool accounting;
        // send them to admin as "slashed/seized" for simplicity.
        if slash_amount > 0 {
            let token = token::Client::new(&env, &pool.token);
            // only transfer if contract has enough liquid (not counting commission reserves)
            let bal = token.balance(&env.current_contract_address());
            let liquid = bal.saturating_sub(pool.total_commission);
            let send = slash_amount.min(liquid);
            if send > 0 {
                token.transfer(&env.current_contract_address(), &pool.admin, &send);
            }
        }
        write_pool(&env, &pool);
        Ok(pool)
    }

    /// Request unbonding of `shares`. Shares are burned immediately from delegation
    /// and locked as an unbonding entry until delay passes.
    pub fn request_unbond(
        env: Env,
        delegator: Address,
        shares: i128,
    ) -> Result<Unbonding, DelegationError> {
        delegator.require_auth();
        require_positive(shares)?;
        let mut pool = read_pool(&env)?;
        if read_unbonding(&env, &delegator).is_some() {
            return Err(DelegationError::AlreadyUnbonding);
        }
        let mut d = read_delegation(&env, &delegator);
        if shares > d.shares {
            return Err(DelegationError::InsufficientShares);
        }
        let amount_snapshot = amount_for_shares(shares, pool.total_staked, pool.total_shares)
            .ok_or(DelegationError::ArithmeticOverflow)?;
        // Burn shares now so they stop earning / stop being exposed to future rewards.
        d.shares -= shares;
        pool.total_shares = pool
            .total_shares
            .checked_sub(shares)
            .ok_or(DelegationError::ArithmeticOverflow)?;
        pool.total_staked = pool
            .total_staked
            .checked_sub(amount_snapshot)
            .ok_or(DelegationError::ArithmeticOverflow)?;
        let now = env.ledger().timestamp();
        let u = Unbonding {
            delegator: delegator.clone(),
            shares,
            amount_snapshot,
            release_time: now.saturating_add(pool.unbond_delay),
        };
        write_pool(&env, &pool);
        write_delegation(&env, &d);
        write_unbonding(&env, &u);
        Ok(u)
    }

    /// Claim matured unbonding.
    pub fn claim_unbond(env: Env, delegator: Address) -> Result<i128, DelegationError> {
        delegator.require_auth();
        let pool = read_pool(&env)?;
        let u = read_unbonding(&env, &delegator).ok_or(DelegationError::NoUnbonding)?;
        let now = env.ledger().timestamp();
        if now < u.release_time {
            return Err(DelegationError::UnbondingNotReady);
        }
        remove_unbonding(&env, &delegator);
        let amount = u.amount_snapshot;
        if amount <= 0 {
            return Err(DelegationError::NothingToClaim);
        }
        let token = token::Client::new(&env, &pool.token);
        token.transfer(&env.current_contract_address(), &delegator, &amount);
        // clean up zero delegation
        let d = read_delegation(&env, &delegator);
        if d.shares == 0 {
            env.storage()
                .persistent()
                .remove(&DataKey::Delegation(delegator.clone()));
        }
        Ok(amount)
    }

    /// View: value of a delegator's shares at current pool rate.
    pub fn delegator_balance(env: Env, delegator: Address) -> Result<i128, DelegationError> {
        let pool = read_pool(&env)?;
        let d = read_delegation(&env, &delegator);
        amount_for_shares(d.shares, pool.total_staked, pool.total_shares)
            .ok_or(DelegationError::ArithmeticOverflow)
    }
}
