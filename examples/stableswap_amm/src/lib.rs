//! Two-asset StableSwap pool with invariant-based liquidity and linear A ramps.
#![no_std]
#![allow(deprecated)]

use soroban_sdk::token::TokenClient;
use soroban_sdk::{
    contract, contracterror, contractimpl, contracttype, panic_with_error, symbol_short, Address,
    Env,
};

/// Fee denominator in basis points.
pub const BPS: i128 = 10_000;
/// Lowest allowed amplification coefficient.
pub const MIN_AMP: u32 = 10;
/// Highest allowed amplification coefficient.
pub const MAX_AMP: u32 = 5_000;
const MAX_ITERATIONS: u32 = 255;
const MIN_RAMP_SECONDS: u64 = 86_400;
const MAX_RAMP_SECONDS: u64 = 31_536_000;

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum StableSwapError {
    /// The pool has already been initialized.
    AlreadyInitialized = 1,
    /// The pool has not been initialized.
    NotInitialized = 2,
    /// The caller is not the configured admin.
    Unauthorized = 3,
    /// An amount or asset configuration is invalid.
    InvalidAmount = 4,
    /// The fee is greater than or equal to 100%.
    InvalidFee = 5,
    /// A trade requires non-empty reserves.
    InsufficientLiquidity = 6,
    /// The provider does not own enough pool shares.
    InsufficientShares = 7,
    /// The amplification coefficient is out of range.
    InvalidAmplification = 8,
    /// The requested ramp duration is outside its allowed range.
    InvalidRamp = 9,
    /// A checked arithmetic operation overflowed.
    Arithmetic = 10,
    /// The invariant iteration did not converge.
    NoConvergence = 11,
}

#[contracttype]
#[derive(Clone)]
pub enum DataKey {
    /// Pool administrator.
    Admin,
    /// Reserve for the first asset.
    ReserveA,
    /// Reserve for the second asset.
    ReserveB,
    /// Total outstanding liquidity shares.
    TotalShares,
    /// Starting amplification coefficient for the current ramp.
    AmpStart,
    /// Target amplification coefficient for the current ramp.
    AmpTarget,
    /// Start timestamp of the current ramp.
    RampStart,
    /// End timestamp of the current ramp.
    RampEnd,
    /// Configured swap fee in basis points.
    Fee,
    /// Address of the first token contract.
    TokenA,
    /// Address of the second token contract.
    TokenB,
    /// Persistent shares owned by one liquidity provider.
    Shares(Address),
}

#[contract]
/// Two-asset liquidity pool for tokens expected to remain near parity.
pub struct StableSwapPool;

/// Compute the two-coin StableSwap invariant using bounded Newton-Raphson
/// iteration. `amp` is the unscaled amplification coefficient.
pub fn compute_d(x: i128, y: i128, amp: u32) -> Option<i128> {
    if x < 0 || y < 0 || !(MIN_AMP..=MAX_AMP).contains(&amp) {
        return None;
    }
    // Canonicalize reserves so integer rounding cannot depend on asset order.
    let (x, y) = if x <= y { (x, y) } else { (y, x) };
    let sum = x.checked_add(y)?;
    if sum == 0 {
        return Some(0);
    }
    if x == 0 || y == 0 {
        return Some(0);
    }
    let ann = (amp as i128).checked_mul(2)?;
    let mut d = sum;
    for _ in 0..MAX_ITERATIONS {
        let mut d_product = d.checked_mul(d)?.checked_div(x.checked_mul(2)?)?;
        d_product = d_product.checked_mul(d)?.checked_div(y.checked_mul(2)?)?;
        let numerator = ann
            .checked_mul(sum)?
            .checked_add(d_product.checked_mul(2)?)?
            .checked_mul(d)?;
        let denominator = ann
            .checked_sub(1)?
            .checked_mul(d)?
            .checked_add(d_product.checked_mul(3)?)?;
        let next = numerator.checked_div(denominator)?;
        if (next - d).abs() <= 1 {
            return Some(next);
        }
        d = next;
    }
    None
}

/// Quote an exact-input swap while charging the fee to the pool reserves.
pub fn quote_amount_out(
    reserve_in: i128,
    reserve_out: i128,
    amount_in: i128,
    amp: u32,
    fee_bps: u32,
) -> Option<i128> {
    if reserve_in <= 0 || reserve_out <= 0 || amount_in <= 0 || fee_bps as i128 >= BPS {
        return None;
    }
    let d = compute_d(reserve_in, reserve_out, amp)?;
    let amount_after_fee = amount_in
        .checked_mul(BPS.checked_sub(fee_bps as i128)?)?
        .checked_div(BPS)?;
    let new_x = reserve_in.checked_add(amount_after_fee)?;
    let new_y = solve_y(new_x, d, amp)?;
    let out = reserve_out.checked_sub(new_y)?.checked_sub(1)?;
    (out > 0 && out < reserve_out).then_some(out)
}

fn solve_y(x: i128, d: i128, amp: u32) -> Option<i128> {
    if x <= 0 || d <= 0 || !(MIN_AMP..=MAX_AMP).contains(&amp) {
        return None;
    }
    let ann = (amp as i128).checked_mul(2)?;
    let c = d
        .checked_mul(d)?
        .checked_div(x.checked_mul(2)?)?
        .checked_mul(d)?
        .checked_div(ann.checked_mul(2)?)?;
    let b = x.checked_add(d.checked_div(ann)?)?;
    let mut y = d;
    for _ in 0..MAX_ITERATIONS {
        let next = y
            .checked_mul(y)?
            .checked_add(c)?
            .checked_div(y.checked_mul(2)?.checked_add(b)?.checked_sub(d)?)?;
        if (next - y).abs() <= 1 {
            return Some(next);
        }
        y = next;
    }
    None
}

#[contractimpl]
impl StableSwapPool {
    /// Initialize a balanced pool's fee and amplification coefficient.
    pub fn initialize(
        env: Env,
        admin: Address,
        token_a: Address,
        token_b: Address,
        amp: u32,
        fee_bps: u32,
    ) {
        if env.storage().instance().has(&DataKey::Admin) {
            panic_with_error!(&env, StableSwapError::AlreadyInitialized);
        }
        admin.require_auth();
        if token_a == token_b {
            panic_with_error!(&env, StableSwapError::InvalidAmount);
        }
        Self::validate_amp(&env, amp);
        if fee_bps >= BPS as u32 {
            panic_with_error!(&env, StableSwapError::InvalidFee);
        }
        let storage = env.storage().instance();
        storage.set(&DataKey::Admin, &admin);
        storage.set(&DataKey::TokenA, &token_a);
        storage.set(&DataKey::TokenB, &token_b);
        storage.set(&DataKey::ReserveA, &0i128);
        storage.set(&DataKey::ReserveB, &0i128);
        storage.set(&DataKey::TotalShares, &0i128);
        storage.set(&DataKey::AmpStart, &amp);
        storage.set(&DataKey::AmpTarget, &amp);
        storage.set(&DataKey::RampStart, &env.ledger().timestamp());
        storage.set(&DataKey::RampEnd, &env.ledger().timestamp());
        storage.set(&DataKey::Fee, &fee_bps);
        env.events()
            .publish((symbol_short!("init"), admin), (amp, fee_bps));
    }

    /// Current StableSwap invariant for the pool reserves.
    pub fn invariant(env: Env) -> i128 {
        let (a, b) = Self::reserves(env.clone());
        compute_d(a, b, Self::current_amp(env.clone()))
            .unwrap_or_else(|| panic_with_error!(&env, StableSwapError::NoConvergence))
    }

    /// Quote the output for an exact-input swap.
    pub fn quote(env: Env, a_to_b: bool, amount_in: i128) -> i128 {
        let (a, b) = Self::reserves(env.clone());
        let (reserve_in, reserve_out) = if a_to_b { (a, b) } else { (b, a) };
        quote_amount_out(
            reserve_in,
            reserve_out,
            amount_in,
            Self::current_amp(env.clone()),
            Self::fee_bps(env.clone()),
        )
        .unwrap_or_else(|| panic_with_error!(&env, StableSwapError::InvalidAmount))
    }

    /// Exchange one pegged asset for the other; the fee remains in the pool.
    pub fn swap(env: Env, trader: Address, a_to_b: bool, amount_in: i128) -> i128 {
        trader.require_auth();
        Self::require_initialized(&env);
        let out = Self::quote(env.clone(), a_to_b, amount_in);
        let (mut a, mut b) = Self::reserves(env.clone());
        let storage = env.storage().instance();
        let token_a: Address = storage.get(&DataKey::TokenA).unwrap();
        let token_b: Address = storage.get(&DataKey::TokenB).unwrap();
        let (token_in, token_out) = if a_to_b {
            (&token_a, &token_b)
        } else {
            (&token_b, &token_a)
        };
        let pool = env.current_contract_address();
        TokenClient::new(&env, token_in).transfer(&trader, &pool, &amount_in);
        TokenClient::new(&env, token_out).transfer(&pool, &trader, &out);
        if a_to_b {
            a = a
                .checked_add(amount_in)
                .unwrap_or_else(|| panic_with_error!(&env, StableSwapError::Arithmetic));
            b -= out;
        } else {
            b = b
                .checked_add(amount_in)
                .unwrap_or_else(|| panic_with_error!(&env, StableSwapError::Arithmetic));
            a -= out;
        }
        Self::set_reserves(&env, a, b);
        env.events()
            .publish((symbol_short!("swap"), trader), (a_to_b, amount_in, out));
        out
    }

    /// Add liquidity and mint invariant-proportional pool shares.
    pub fn deposit(env: Env, provider: Address, amount_a: i128, amount_b: i128) -> i128 {
        provider.require_auth();
        Self::require_initialized(&env);
        if amount_a <= 0 || amount_b <= 0 {
            panic_with_error!(&env, StableSwapError::InvalidAmount);
        }
        let (a, b) = Self::reserves(env.clone());
        let supply: i128 = env
            .storage()
            .instance()
            .get(&DataKey::TotalShares)
            .unwrap_or(0);
        let old_d = compute_d(a, b, Self::current_amp(env.clone()))
            .unwrap_or_else(|| panic_with_error!(&env, StableSwapError::NoConvergence));
        let next_a = a
            .checked_add(amount_a)
            .unwrap_or_else(|| panic_with_error!(&env, StableSwapError::Arithmetic));
        let next_b = b
            .checked_add(amount_b)
            .unwrap_or_else(|| panic_with_error!(&env, StableSwapError::Arithmetic));
        let new_d = compute_d(next_a, next_b, Self::current_amp(env.clone()))
            .unwrap_or_else(|| panic_with_error!(&env, StableSwapError::NoConvergence));
        let minted = if supply == 0 {
            new_d
        } else {
            supply
                .checked_mul(new_d - old_d)
                .and_then(|value| value.checked_div(old_d))
                .unwrap_or_else(|| panic_with_error!(&env, StableSwapError::Arithmetic))
        };
        if minted <= 0 {
            panic_with_error!(&env, StableSwapError::InvalidAmount);
        }
        let token_a: Address = env.storage().instance().get(&DataKey::TokenA).unwrap();
        let token_b: Address = env.storage().instance().get(&DataKey::TokenB).unwrap();
        let pool = env.current_contract_address();
        TokenClient::new(&env, &token_a).transfer(&provider, &pool, &amount_a);
        TokenClient::new(&env, &token_b).transfer(&provider, &pool, &amount_b);
        let user_shares = Self::shares_of(env.clone(), provider.clone());
        let next_user_shares = user_shares
            .checked_add(minted)
            .unwrap_or_else(|| panic_with_error!(&env, StableSwapError::Arithmetic));
        let next_supply = supply
            .checked_add(minted)
            .unwrap_or_else(|| panic_with_error!(&env, StableSwapError::Arithmetic));
        env.storage()
            .persistent()
            .set(&DataKey::Shares(provider.clone()), &next_user_shares);
        env.storage()
            .instance()
            .set(&DataKey::TotalShares, &next_supply);
        Self::set_reserves(&env, next_a, next_b);
        env.events().publish(
            (symbol_short!("deposit"), provider),
            (amount_a, amount_b, minted),
        );
        minted
    }

    /// Burn shares and return the corresponding reserve amounts.
    pub fn withdraw(env: Env, provider: Address, shares: i128) -> (i128, i128) {
        provider.require_auth();
        Self::require_initialized(&env);
        let (a, b) = Self::reserves(env.clone());
        let supply: i128 = env
            .storage()
            .instance()
            .get(&DataKey::TotalShares)
            .unwrap_or(0);
        let owned = Self::shares_of(env.clone(), provider.clone());
        if shares <= 0 || shares > owned || shares > supply {
            panic_with_error!(&env, StableSwapError::InsufficientShares);
        }
        let amount_a = a
            .checked_mul(shares)
            .and_then(|v| v.checked_div(supply))
            .unwrap_or_else(|| panic_with_error!(&env, StableSwapError::Arithmetic));
        let amount_b = b
            .checked_mul(shares)
            .and_then(|v| v.checked_div(supply))
            .unwrap_or_else(|| panic_with_error!(&env, StableSwapError::Arithmetic));
        let token_a: Address = env.storage().instance().get(&DataKey::TokenA).unwrap();
        let token_b: Address = env.storage().instance().get(&DataKey::TokenB).unwrap();
        let pool = env.current_contract_address();
        if amount_a > 0 {
            TokenClient::new(&env, &token_a).transfer(&pool, &provider, &amount_a);
        }
        if amount_b > 0 {
            TokenClient::new(&env, &token_b).transfer(&pool, &provider, &amount_b);
        }
        env.storage()
            .persistent()
            .set(&DataKey::Shares(provider.clone()), &(owned - shares));
        env.storage()
            .instance()
            .set(&DataKey::TotalShares, &(supply - shares));
        Self::set_reserves(&env, a - amount_a, b - amount_b);
        env.events()
            .publish((symbol_short!("withdraw"), provider), (amount_a, amount_b));
        (amount_a, amount_b)
    }

    /// Start a linear amplification ramp, bounded to one year.
    pub fn ramp_amp(env: Env, admin: Address, target: u32, end_time: u64) {
        admin.require_auth();
        Self::require_admin(&env, &admin);
        Self::validate_amp(&env, target);
        let now = env.ledger().timestamp();
        let min_end = now.saturating_add(MIN_RAMP_SECONDS);
        let max_end = now.saturating_add(MAX_RAMP_SECONDS);
        if end_time < min_end || end_time > max_end {
            panic_with_error!(&env, StableSwapError::InvalidRamp);
        }
        let start = Self::current_amp(env.clone());
        let storage = env.storage().instance();
        storage.set(&DataKey::AmpStart, &start);
        storage.set(&DataKey::AmpTarget, &target);
        storage.set(&DataKey::RampStart, &now);
        storage.set(&DataKey::RampEnd, &end_time);
        env.events()
            .publish((symbol_short!("ramp"), admin), (start, target, end_time));
    }

    /// Current amplification coefficient, including an in-progress ramp.
    pub fn current_amp(env: Env) -> u32 {
        let storage = env.storage().instance();
        let start_amp: u32 = storage.get(&DataKey::AmpStart).unwrap_or(MIN_AMP);
        let target_amp: u32 = storage.get(&DataKey::AmpTarget).unwrap_or(start_amp);
        let start_time: u64 = storage.get(&DataKey::RampStart).unwrap_or(0);
        let end_time: u64 = storage.get(&DataKey::RampEnd).unwrap_or(start_time);
        let now = env.ledger().timestamp();
        if now <= start_time || end_time <= start_time {
            return start_amp;
        }
        if now >= end_time {
            return target_amp;
        }
        let elapsed = (now - start_time) as i128;
        let duration = (end_time - start_time) as i128;
        let delta = target_amp as i128 - start_amp as i128;
        (start_amp as i128 + delta * elapsed / duration) as u32
    }

    /// Pool reserves.
    pub fn reserves(env: Env) -> (i128, i128) {
        let storage = env.storage().instance();
        (
            storage.get(&DataKey::ReserveA).unwrap_or(0),
            storage.get(&DataKey::ReserveB).unwrap_or(0),
        )
    }

    /// Total outstanding LP shares.
    pub fn total_shares(env: Env) -> i128 {
        env.storage()
            .instance()
            .get(&DataKey::TotalShares)
            .unwrap_or(0)
    }

    /// Configured swap fee in basis points.
    pub fn fee_bps(env: Env) -> u32 {
        env.storage().instance().get(&DataKey::Fee).unwrap_or(0)
    }

    /// LP shares owned by one provider.
    pub fn shares_of(env: Env, provider: Address) -> i128 {
        env.storage()
            .persistent()
            .get(&DataKey::Shares(provider))
            .unwrap_or(0)
    }

    fn set_reserves(env: &Env, a: i128, b: i128) {
        let storage = env.storage().instance();
        storage.set(&DataKey::ReserveA, &a);
        storage.set(&DataKey::ReserveB, &b);
    }

    fn require_admin(env: &Env, admin: &Address) {
        let configured: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .unwrap_or_else(|| panic_with_error!(env, StableSwapError::NotInitialized));
        if &configured != admin {
            panic_with_error!(env, StableSwapError::Unauthorized);
        }
    }

    fn require_initialized(env: &Env) {
        if !env.storage().instance().has(&DataKey::Admin) {
            panic_with_error!(env, StableSwapError::NotInitialized);
        }
    }

    fn validate_amp(env: &Env, amp: u32) {
        if !(MIN_AMP..=MAX_AMP).contains(&amp) {
            panic_with_error!(env, StableSwapError::InvalidAmplification);
        }
    }
}
