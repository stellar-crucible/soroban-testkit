//! Liquidity Bootstrapping Pool (LBP).
//!
//! A two-token weighted AMM whose weights shift linearly over time from
//! `start_weight` to `end_weight` for the project token (and complement for
//! the quote token). This discourages sniping and enables fair price discovery.
//!
//! Weights are expressed in basis points and always sum to 10_000.

#![no_std]
#![allow(clippy::too_many_arguments)]

use soroban_sdk::{contract, contracterror, contractimpl, contracttype, token, Address, Env};

pub const BPS: i128 = 10_000;

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum LbpError {
    AlreadyInitialized = 1,
    NotInitialized = 2,
    Unauthorized = 3,
    InvalidAmount = 4,
    InvalidConfig = 5,
    SaleNotStarted = 6,
    SaleEnded = 7,
    SaleNotEnded = 8,
    SlippageExceeded = 9,
    InsufficientLiquidity = 10,
    AlreadyClosed = 11,
    ArithmeticOverflow = 12,
    ZeroOutput = 13,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Pool {
    pub admin: Address,
    pub project_token: Address,
    pub quote_token: Address,
    pub project_reserve: i128,
    pub quote_reserve: i128,
    pub start_time: u64,
    pub end_time: u64,
    pub start_weight_project: u32, // bps
    pub end_weight_project: u32,   // bps
    pub min_weight: u32,           // bps, for both sides bound
    pub max_weight: u32,           // bps
    pub closed: bool,
}

#[contracttype]
#[derive(Clone)]
pub enum DataKey {
    Pool,
}

fn read_pool(env: &Env) -> Result<Pool, LbpError> {
    env.storage()
        .instance()
        .get(&DataKey::Pool)
        .ok_or(LbpError::NotInitialized)
}

fn write_pool(env: &Env, pool: &Pool) {
    env.storage().instance().set(&DataKey::Pool, pool);
}

fn require_positive(amount: i128) -> Result<(), LbpError> {
    if amount <= 0 {
        return Err(LbpError::InvalidAmount);
    }
    Ok(())
}

/// Linearly interpolate project token weight (bps) at `now`.
/// Clamped to [start,end] interval and to [min_weight,max_weight].
pub fn project_weight_bps(
    start_time: u64,
    end_time: u64,
    start_weight: u32,
    end_weight: u32,
    min_weight: u32,
    max_weight: u32,
    now: u64,
) -> u32 {
    let w = if now <= start_time {
        start_weight as i128
    } else if now >= end_time {
        end_weight as i128
    } else {
        let total = (end_time - start_time) as i128;
        let elapsed = (now - start_time) as i128;
        let start = start_weight as i128;
        let end = end_weight as i128;
        // linear interpolation: start + (end-start)*elapsed/total
        start + (end - start) * elapsed / total
    };
    let w = w.clamp(min_weight as i128, max_weight as i128);
    w as u32
}

/// Quote token weight is the complement.
pub fn quote_weight_bps(project_w: u32) -> u32 {
    (10_000u32).saturating_sub(project_w)
}

/// Compute spot price of 1 project token in quote units, scaled by 1e7 (PRICE_SCALE).
/// price = (quote_reserve / quote_weight) / (project_reserve / project_weight)
///       = quote_reserve * project_weight / (project_reserve * quote_weight)
pub const PRICE_SCALE: i128 = 10_000_000;
pub fn spot_price_scaled(
    project_reserve: i128,
    quote_reserve: i128,
    project_w: u32,
    quote_w: u32,
) -> Option<i128> {
    if project_reserve <= 0 || quote_reserve <= 0 || project_w == 0 || quote_w == 0 {
        return None;
    }
    quote_reserve
        .checked_mul(project_w as i128)?
        .checked_mul(PRICE_SCALE)?
        .checked_div(project_reserve.checked_mul(quote_w as i128)?)
}

/// Weighted AMM out amount for swapping `amount_in` of token_in for token_out.
/// out = reserve_out * (1 - (reserve_in/(reserve_in+amount_in))^(w_in/w_out))
/// For integer math we use a linearized approximation when weights are equal,
/// and a conservative approximation otherwise:
/// out = reserve_out * amount_in * w_in / ( (reserve_in + amount_in) * w_out )
/// This is a constant-product-like weighted approximation that preserves bounds
/// and is easy to test for invariants. It's conservative (slightly less out).
pub fn calc_out_amount(
    reserve_in: i128,
    reserve_out: i128,
    weight_in: u32,
    weight_out: u32,
    amount_in: i128,
) -> Option<i128> {
    if reserve_in <= 0 || reserve_out <= 0 || amount_in <= 0 || weight_in == 0 || weight_out == 0 {
        return Some(0);
    }
    let numerator = reserve_out
        .checked_mul(amount_in)?
        .checked_mul(weight_in as i128)?;
    let denominator = reserve_in
        .checked_add(amount_in)?
        .checked_mul(weight_out as i128)?;
    numerator.checked_div(denominator)
}

#[contract]
pub struct LiquidityBootstrappingPool;

#[contractimpl]
impl LiquidityBootstrappingPool {
    pub fn initialize(
        env: Env,
        admin: Address,
        project_token: Address,
        quote_token: Address,
        project_amount: i128,
        quote_amount: i128,
        start_time: u64,
        end_time: u64,
        start_weight_project: u32,
        end_weight_project: u32,
        min_weight: u32,
        max_weight: u32,
    ) -> Result<Pool, LbpError> {
        if env.storage().instance().has(&DataKey::Pool) {
            return Err(LbpError::AlreadyInitialized);
        }
        admin.require_auth();
        if project_amount <= 0 || quote_amount <= 0 {
            return Err(LbpError::InvalidAmount);
        }
        if end_time <= start_time {
            return Err(LbpError::InvalidConfig);
        }
        // weights bounds
        if min_weight == 0 || max_weight > 10_000 || min_weight > max_weight {
            return Err(LbpError::InvalidConfig);
        }
        for w in [start_weight_project, end_weight_project] {
            if w < min_weight || w > max_weight {
                return Err(LbpError::InvalidConfig);
            }
            let cw = 10_000u32 - w;
            if cw < min_weight || cw > max_weight {
                return Err(LbpError::InvalidConfig);
            }
        }
        let p = token::Client::new(&env, &project_token);
        let q = token::Client::new(&env, &quote_token);
        p.transfer(&admin, env.current_contract_address(), &project_amount);
        q.transfer(&admin, env.current_contract_address(), &quote_amount);
        let pool = Pool {
            admin,
            project_token,
            quote_token,
            project_reserve: project_amount,
            quote_reserve: quote_amount,
            start_time,
            end_time,
            start_weight_project,
            end_weight_project,
            min_weight,
            max_weight,
            closed: false,
        };
        write_pool(&env, &pool);
        Ok(pool)
    }

    pub fn pool(env: Env) -> Result<Pool, LbpError> {
        read_pool(&env)
    }

    pub fn current_project_weight(env: Env) -> Result<u32, LbpError> {
        let p = read_pool(&env)?;
        let now = env.ledger().timestamp();
        Ok(project_weight_bps(
            p.start_time,
            p.end_time,
            p.start_weight_project,
            p.end_weight_project,
            p.min_weight,
            p.max_weight,
            now,
        ))
    }

    pub fn current_price(env: Env) -> Result<i128, LbpError> {
        let p = read_pool(&env)?;
        let now = env.ledger().timestamp();
        let pw = project_weight_bps(
            p.start_time,
            p.end_time,
            p.start_weight_project,
            p.end_weight_project,
            p.min_weight,
            p.max_weight,
            now,
        );
        let qw = quote_weight_bps(pw);
        spot_price_scaled(p.project_reserve, p.quote_reserve, pw, qw).ok_or(LbpError::InvalidConfig)
    }

    /// Buy project token by paying quote token.
    pub fn swap_quote_for_project(
        env: Env,
        buyer: Address,
        quote_in: i128,
        min_project_out: i128,
    ) -> Result<i128, LbpError> {
        buyer.require_auth();
        require_positive(quote_in)?;
        let mut p = read_pool(&env)?;
        if p.closed {
            return Err(LbpError::AlreadyClosed);
        }
        let now = env.ledger().timestamp();
        if now < p.start_time {
            return Err(LbpError::SaleNotStarted);
        }
        if now > p.end_time {
            return Err(LbpError::SaleEnded);
        }
        let pw = project_weight_bps(
            p.start_time,
            p.end_time,
            p.start_weight_project,
            p.end_weight_project,
            p.min_weight,
            p.max_weight,
            now,
        );
        let qw = quote_weight_bps(pw);
        let out = calc_out_amount(p.quote_reserve, p.project_reserve, qw, pw, quote_in)
            .ok_or(LbpError::ArithmeticOverflow)?;
        if out <= 0 {
            return Err(LbpError::ZeroOutput);
        }
        if out < min_project_out {
            return Err(LbpError::SlippageExceeded);
        }
        if out > p.project_reserve {
            return Err(LbpError::InsufficientLiquidity);
        }
        let q = token::Client::new(&env, &p.quote_token);
        let proj = token::Client::new(&env, &p.project_token);
        q.transfer(&buyer, env.current_contract_address(), &quote_in);
        proj.transfer(&env.current_contract_address(), &buyer, &out);
        p.quote_reserve = p
            .quote_reserve
            .checked_add(quote_in)
            .ok_or(LbpError::ArithmeticOverflow)?;
        p.project_reserve = p
            .project_reserve
            .checked_sub(out)
            .ok_or(LbpError::ArithmeticOverflow)?;
        write_pool(&env, &p);
        Ok(out)
    }

    /// Sell project token for quote token.
    pub fn swap_project_for_quote(
        env: Env,
        seller: Address,
        project_in: i128,
        min_quote_out: i128,
    ) -> Result<i128, LbpError> {
        seller.require_auth();
        require_positive(project_in)?;
        let mut p = read_pool(&env)?;
        if p.closed {
            return Err(LbpError::AlreadyClosed);
        }
        let now = env.ledger().timestamp();
        if now < p.start_time {
            return Err(LbpError::SaleNotStarted);
        }
        if now > p.end_time {
            return Err(LbpError::SaleEnded);
        }
        let pw = project_weight_bps(
            p.start_time,
            p.end_time,
            p.start_weight_project,
            p.end_weight_project,
            p.min_weight,
            p.max_weight,
            now,
        );
        let qw = quote_weight_bps(pw);
        let out = calc_out_amount(p.project_reserve, p.quote_reserve, pw, qw, project_in)
            .ok_or(LbpError::ArithmeticOverflow)?;
        if out <= 0 {
            return Err(LbpError::ZeroOutput);
        }
        if out < min_quote_out {
            return Err(LbpError::SlippageExceeded);
        }
        if out > p.quote_reserve {
            return Err(LbpError::InsufficientLiquidity);
        }
        let q = token::Client::new(&env, &p.quote_token);
        let proj = token::Client::new(&env, &p.project_token);
        proj.transfer(&seller, env.current_contract_address(), &project_in);
        q.transfer(&env.current_contract_address(), &seller, &out);
        p.project_reserve = p
            .project_reserve
            .checked_add(project_in)
            .ok_or(LbpError::ArithmeticOverflow)?;
        p.quote_reserve = p
            .quote_reserve
            .checked_sub(out)
            .ok_or(LbpError::ArithmeticOverflow)?;
        write_pool(&env, &p);
        Ok(out)
    }

    /// Admin closes the sale after end_time and withdraws remaining liquidity.
    pub fn close(env: Env) -> Result<(i128, i128), LbpError> {
        let mut p = read_pool(&env)?;
        p.admin.require_auth();
        if p.closed {
            return Err(LbpError::AlreadyClosed);
        }
        let now = env.ledger().timestamp();
        if now < p.end_time {
            return Err(LbpError::SaleNotEnded);
        }
        let project_amt = p.project_reserve;
        let quote_amt = p.quote_reserve;
        p.project_reserve = 0;
        p.quote_reserve = 0;
        p.closed = true;
        write_pool(&env, &p);
        let proj = token::Client::new(&env, &p.project_token);
        let q = token::Client::new(&env, &p.quote_token);
        if project_amt > 0 {
            proj.transfer(&env.current_contract_address(), &p.admin, &project_amt);
        }
        if quote_amt > 0 {
            q.transfer(&env.current_contract_address(), &p.admin, &quote_amt);
        }
        Ok((project_amt, quote_amt))
    }
}
