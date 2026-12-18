//! Configurable constant-product (`x * y = k`) mock DEX router and
//! liquidity-pool fixture with fee deduction, slippage protection, runtime
//! reserve shocks, liquidity dry-up injection, and swap/slippage history
//! tracking.
//!
//! # Quick start
//!
//! ```rust
//! use soroban_testkit_fixtures::{MockDexFixture, TestContextBuilder};
//!
//! let ctx = TestContextBuilder::new().with_users(1).build();
//! let mut dex = MockDexFixture::builder(&ctx.env)
//!     .initial_reserves(1_000_000, 1_000_000)
//!     .fee_bps(30)
//!     .build();
//!
//! let token_a = dex.token_a().clone();
//! let quoted = dex.quote_out(&token_a, 10_000).unwrap();
//! let out = dex.swap_exact_in(ctx.user(0), &token_a, 10_000, quoted).unwrap();
//! assert_eq!(out, quoted);
//! assert_eq!(dex.swap_count(), 1);
//! ```

use soroban_sdk::testutils::Address as _;
use soroban_sdk::token::TokenClient;
use soroban_sdk::{
    contract, contracterror, contractimpl, contracttype, symbol_short, Address, Env,
};

/// Basis points denominator (`10_000` bps = `100%`).
pub const BPS_DENOMINATOR: i128 = 10_000;

/// Default swap fee in basis points (`30` bps = `0.30%`).
pub const DEFAULT_FEE_BPS: u32 = 30;

/// Errors returned by [`MockDexContract`].
#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum MockDexError {
    /// Pool has already been initialized.
    AlreadyInitialized = 1,
    /// Pool has not been initialized yet.
    NotInitialized = 2,
    /// Swap or reserve amount must be strictly positive.
    InvalidAmount = 3,
    /// Fee basis points must be `< 10_000`.
    InvalidFeeBps = 4,
    /// Pool reserves are insufficient to satisfy the swap.
    InsufficientLiquidity = 5,
    /// Output was below `min_amount_out` or input exceeded `max_amount_in`.
    SlippageExceeded = 6,
    /// Simulated liquidity dry-up is active.
    LiquidityDryUp = 7,
    /// Provided token address is neither `token_a` nor `token_b`.
    InvalidToken = 8,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
enum DexKey {
    TokenA,
    TokenB,
    ReserveA,
    ReserveB,
    FeeBps,
    DryUp,
    SettleTokens,
}

/// On-chain constant-product (`x * y = k`) mock liquidity pool contract.
#[contract]
pub struct MockDexContract;

#[contractimpl]
impl MockDexContract {
    /// Initialize the pool with token pair, starting reserves, fee bps, and
    /// whether swaps should invoke real SEP-41 `transfer` calls.
    pub fn initialize(
        env: Env,
        token_a: Address,
        token_b: Address,
        reserve_a: i128,
        reserve_b: i128,
        fee_bps: u32,
        settle_tokens: bool,
    ) -> Result<(), MockDexError> {
        let storage = env.storage().instance();
        if storage.has(&DexKey::TokenA) {
            return Err(MockDexError::AlreadyInitialized);
        }
        if reserve_a < 0 || reserve_b < 0 {
            return Err(MockDexError::InvalidAmount);
        }
        if fee_bps as i128 >= BPS_DENOMINATOR {
            return Err(MockDexError::InvalidFeeBps);
        }
        storage.set(&DexKey::TokenA, &token_a);
        storage.set(&DexKey::TokenB, &token_b);
        storage.set(&DexKey::ReserveA, &reserve_a);
        storage.set(&DexKey::ReserveB, &reserve_b);
        storage.set(&DexKey::FeeBps, &fee_bps);
        storage.set(&DexKey::DryUp, &false);
        storage.set(&DexKey::SettleTokens, &settle_tokens);
        Ok(())
    }

    /// Return current `(reserve_a, reserve_b)`.
    pub fn reserves(env: Env) -> Result<(i128, i128), MockDexError> {
        let storage = env.storage().instance();
        let ra: i128 = storage
            .get(&DexKey::ReserveA)
            .ok_or(MockDexError::NotInitialized)?;
        let rb: i128 = storage
            .get(&DexKey::ReserveB)
            .ok_or(MockDexError::NotInitialized)?;
        Ok((ra, rb))
    }

    /// Return configured fee in basis points.
    pub fn fee_bps(env: Env) -> Result<u32, MockDexError> {
        env.storage()
            .instance()
            .get(&DexKey::FeeBps)
            .ok_or(MockDexError::NotInitialized)
    }

    /// Overwrite pool reserves at runtime (e.g. to simulate a liquidity shock).
    pub fn set_reserves(env: Env, reserve_a: i128, reserve_b: i128) -> Result<(), MockDexError> {
        let storage = env.storage().instance();
        if !storage.has(&DexKey::TokenA) {
            return Err(MockDexError::NotInitialized);
        }
        if reserve_a < 0 || reserve_b < 0 {
            return Err(MockDexError::InvalidAmount);
        }
        storage.set(&DexKey::ReserveA, &reserve_a);
        storage.set(&DexKey::ReserveB, &reserve_b);
        Ok(())
    }

    /// Enable or disable simulated liquidity dry-up injection.
    pub fn set_liquidity_dry_up(env: Env, dry_up: bool) -> Result<(), MockDexError> {
        let storage = env.storage().instance();
        if !storage.has(&DexKey::TokenA) {
            return Err(MockDexError::NotInitialized);
        }
        storage.set(&DexKey::DryUp, &dry_up);
        Ok(())
    }

    /// Quote the exact output amount for swapping `amount_in` of `token_in`
    /// using the constant-product formula with fee deduction.
    pub fn quote_out(env: Env, token_in: Address, amount_in: i128) -> Result<i128, MockDexError> {
        if amount_in <= 0 {
            return Err(MockDexError::InvalidAmount);
        }
        let state = load_state(&env)?;
        if state.dry_up {
            return Err(MockDexError::LiquidityDryUp);
        }
        let (reserve_in, reserve_out) = reserves_for_input(&state, &token_in)?;
        compute_amount_out(amount_in, reserve_in, reserve_out, state.fee_bps)
    }

    /// Quote the required input amount to receive `amount_out` of `token_out`
    /// using the constant-product formula with fee deduction.
    pub fn quote_in(env: Env, token_out: Address, amount_out: i128) -> Result<i128, MockDexError> {
        if amount_out <= 0 {
            return Err(MockDexError::InvalidAmount);
        }
        let state = load_state(&env)?;
        if state.dry_up {
            return Err(MockDexError::LiquidityDryUp);
        }
        let (reserve_in, reserve_out) = reserves_for_output(&state, &token_out)?;
        compute_amount_in(amount_out, reserve_in, reserve_out, state.fee_bps)
    }

    /// Swap an exact `amount_in` of `token_in`, reverting with
    /// [`MockDexError::SlippageExceeded`] if the computed output is below
    /// `min_amount_out`.
    #[allow(deprecated)]
    pub fn swap_exact_in(
        env: Env,
        caller: Address,
        token_in: Address,
        amount_in: i128,
        min_amount_out: i128,
    ) -> Result<i128, MockDexError> {
        if amount_in <= 0 || min_amount_out < 0 {
            return Err(MockDexError::InvalidAmount);
        }
        let state = load_state(&env)?;
        if state.dry_up {
            return Err(MockDexError::LiquidityDryUp);
        }

        let is_a_to_b = if token_in == state.token_a {
            true
        } else if token_in == state.token_b {
            false
        } else {
            return Err(MockDexError::InvalidToken);
        };

        let (reserve_in, reserve_out, token_out) = if is_a_to_b {
            (state.reserve_a, state.reserve_b, state.token_b.clone())
        } else {
            (state.reserve_b, state.reserve_a, state.token_a.clone())
        };

        let amount_out = compute_amount_out(amount_in, reserve_in, reserve_out, state.fee_bps)?;
        if amount_out < min_amount_out {
            return Err(MockDexError::SlippageExceeded);
        }

        if state.settle_tokens {
            caller.require_auth();
            let pool = env.current_contract_address();
            TokenClient::new(&env, &token_in).transfer(&caller, &pool, &amount_in);
            TokenClient::new(&env, &token_out).transfer(&pool, &caller, &amount_out);
        }

        let (new_a, new_b) = if is_a_to_b {
            (state.reserve_a + amount_in, state.reserve_b - amount_out)
        } else {
            (state.reserve_a - amount_out, state.reserve_b + amount_in)
        };
        let storage = env.storage().instance();
        storage.set(&DexKey::ReserveA, &new_a);
        storage.set(&DexKey::ReserveB, &new_b);

        env.events().publish(
            (symbol_short!("swap"), caller, token_in),
            (amount_in, amount_out),
        );

        Ok(amount_out)
    }

    /// Swap for an exact `amount_out` of `token_out`, reverting with
    /// [`MockDexError::SlippageExceeded`] if the required input exceeds
    /// `max_amount_in`.
    #[allow(deprecated)]
    pub fn swap_exact_out(
        env: Env,
        caller: Address,
        token_out: Address,
        amount_out: i128,
        max_amount_in: i128,
    ) -> Result<i128, MockDexError> {
        if amount_out <= 0 || max_amount_in <= 0 {
            return Err(MockDexError::InvalidAmount);
        }
        let state = load_state(&env)?;
        if state.dry_up {
            return Err(MockDexError::LiquidityDryUp);
        }

        let is_a_to_b = if token_out == state.token_b {
            true
        } else if token_out == state.token_a {
            false
        } else {
            return Err(MockDexError::InvalidToken);
        };

        let (reserve_in, reserve_out, token_in) = if is_a_to_b {
            (state.reserve_a, state.reserve_b, state.token_a.clone())
        } else {
            (state.reserve_b, state.reserve_a, state.token_b.clone())
        };

        let amount_in = compute_amount_in(amount_out, reserve_in, reserve_out, state.fee_bps)?;
        if amount_in > max_amount_in {
            return Err(MockDexError::SlippageExceeded);
        }

        if state.settle_tokens {
            caller.require_auth();
            let pool = env.current_contract_address();
            TokenClient::new(&env, &token_in).transfer(&caller, &pool, &amount_in);
            TokenClient::new(&env, &token_out).transfer(&pool, &caller, &amount_out);
        }

        let (new_a, new_b) = if is_a_to_b {
            (state.reserve_a + amount_in, state.reserve_b - amount_out)
        } else {
            (state.reserve_a - amount_out, state.reserve_b + amount_in)
        };
        let storage = env.storage().instance();
        storage.set(&DexKey::ReserveA, &new_a);
        storage.set(&DexKey::ReserveB, &new_b);

        env.events().publish(
            (symbol_short!("swap"), caller, token_in),
            (amount_in, amount_out),
        );

        Ok(amount_in)
    }
}

struct PoolState {
    token_a: Address,
    token_b: Address,
    reserve_a: i128,
    reserve_b: i128,
    fee_bps: u32,
    dry_up: bool,
    settle_tokens: bool,
}

fn load_state(env: &Env) -> Result<PoolState, MockDexError> {
    let storage = env.storage().instance();
    let token_a = storage
        .get(&DexKey::TokenA)
        .ok_or(MockDexError::NotInitialized)?;
    let token_b = storage
        .get(&DexKey::TokenB)
        .ok_or(MockDexError::NotInitialized)?;
    let reserve_a = storage
        .get(&DexKey::ReserveA)
        .ok_or(MockDexError::NotInitialized)?;
    let reserve_b = storage
        .get(&DexKey::ReserveB)
        .ok_or(MockDexError::NotInitialized)?;
    let fee_bps = storage
        .get(&DexKey::FeeBps)
        .ok_or(MockDexError::NotInitialized)?;
    let dry_up = storage.get(&DexKey::DryUp).unwrap_or(false);
    let settle_tokens = storage.get(&DexKey::SettleTokens).unwrap_or(false);
    Ok(PoolState {
        token_a,
        token_b,
        reserve_a,
        reserve_b,
        fee_bps,
        dry_up,
        settle_tokens,
    })
}

fn reserves_for_input(state: &PoolState, token_in: &Address) -> Result<(i128, i128), MockDexError> {
    if token_in == &state.token_a {
        Ok((state.reserve_a, state.reserve_b))
    } else if token_in == &state.token_b {
        Ok((state.reserve_b, state.reserve_a))
    } else {
        Err(MockDexError::InvalidToken)
    }
}

fn reserves_for_output(
    state: &PoolState,
    token_out: &Address,
) -> Result<(i128, i128), MockDexError> {
    if token_out == &state.token_b {
        Ok((state.reserve_a, state.reserve_b))
    } else if token_out == &state.token_a {
        Ok((state.reserve_b, state.reserve_a))
    } else {
        Err(MockDexError::InvalidToken)
    }
}

fn compute_amount_out(
    amount_in: i128,
    reserve_in: i128,
    reserve_out: i128,
    fee_bps: u32,
) -> Result<i128, MockDexError> {
    if reserve_in <= 0 || reserve_out <= 0 {
        return Err(MockDexError::InsufficientLiquidity);
    }
    let fee_factor = BPS_DENOMINATOR - fee_bps as i128;
    let amount_in_with_fee = amount_in
        .checked_mul(fee_factor)
        .ok_or(MockDexError::InvalidAmount)?;
    let numerator = amount_in_with_fee
        .checked_mul(reserve_out)
        .ok_or(MockDexError::InvalidAmount)?;
    let denominator = reserve_in
        .checked_mul(BPS_DENOMINATOR)
        .and_then(|v| v.checked_add(amount_in_with_fee))
        .ok_or(MockDexError::InvalidAmount)?;
    let amount_out = numerator / denominator;
    if amount_out <= 0 || amount_out >= reserve_out {
        return Err(MockDexError::InsufficientLiquidity);
    }
    Ok(amount_out)
}

fn compute_amount_in(
    amount_out: i128,
    reserve_in: i128,
    reserve_out: i128,
    fee_bps: u32,
) -> Result<i128, MockDexError> {
    if reserve_in <= 0 || reserve_out <= 0 || amount_out >= reserve_out {
        return Err(MockDexError::InsufficientLiquidity);
    }
    let fee_factor = BPS_DENOMINATOR - fee_bps as i128;
    let numerator = reserve_in
        .checked_mul(amount_out)
        .and_then(|v| v.checked_mul(BPS_DENOMINATOR))
        .ok_or(MockDexError::InvalidAmount)?;
    let denominator = (reserve_out - amount_out)
        .checked_mul(fee_factor)
        .ok_or(MockDexError::InvalidAmount)?;
    if denominator <= 0 {
        return Err(MockDexError::InsufficientLiquidity);
    }
    Ok((numerator / denominator) + 1)
}

/// Direction of a recorded swap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwapDirection {
    /// Swapped `token_a` into `token_b`.
    AToB,
    /// Swapped `token_b` into `token_a`.
    BToA,
}

/// Recorded execution details for one completed swap through [`MockDexFixture`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwapRecord {
    pub caller: Address,
    pub direction: SwapDirection,
    pub token_in: Address,
    pub token_out: Address,
    pub amount_in: i128,
    pub amount_out: i128,
    pub reserve_in_before: i128,
    pub reserve_out_before: i128,
    pub reserve_in_after: i128,
    pub reserve_out_after: i128,
    /// Total execution slippage relative to pre-swap spot price (includes fees),
    /// expressed in basis points (`0..=10_000`).
    pub slippage_bps: u32,
    /// Pure AMM price impact relative to post-fee spot output, expressed in
    /// basis points (`0..=10_000`).
    pub price_impact_bps: u32,
}

/// Fluent builder for deploying and configuring a [`MockDexFixture`].
pub struct MockDexFixtureBuilder<'a> {
    env: &'a Env,
    token_a: Option<Address>,
    token_b: Option<Address>,
    reserve_a: i128,
    reserve_b: i128,
    fee_bps: u32,
    dry_up: bool,
    settle_tokens: bool,
}

impl<'a> MockDexFixtureBuilder<'a> {
    /// Create a new builder with default reserves (`1_000_000` each) and
    /// `30` bps fee.
    pub fn new(env: &'a Env) -> Self {
        Self {
            env,
            token_a: None,
            token_b: None,
            reserve_a: 1_000_000,
            reserve_b: 1_000_000,
            fee_bps: DEFAULT_FEE_BPS,
            dry_up: false,
            settle_tokens: false,
        }
    }

    /// Set the address of `token_a`. Defaults to a generated address.
    pub fn token_a(mut self, token_a: Address) -> Self {
        self.token_a = Some(token_a);
        self
    }

    /// Set the address of `token_b`. Defaults to a generated address.
    pub fn token_b(mut self, token_b: Address) -> Self {
        self.token_b = Some(token_b);
        self
    }

    /// Set the starting `(reserve_a, reserve_b)` for the constant-product pool.
    pub fn initial_reserves(mut self, reserve_a: i128, reserve_b: i128) -> Self {
        self.reserve_a = reserve_a;
        self.reserve_b = reserve_b;
        self
    }

    /// Configure the swap fee in basis points (e.g. `30` = `0.30%`).
    pub fn fee_bps(mut self, fee_bps: u32) -> Self {
        self.fee_bps = fee_bps;
        self
    }

    /// Start the pool with liquidity dry-up injection enabled or disabled.
    pub fn liquidity_dry_up(mut self, dry_up: bool) -> Self {
        self.dry_up = dry_up;
        self
    }

    /// When enabled, swaps invoke SEP-41 `TokenClient::transfer` on `token_a`
    /// and `token_b` (which must be real deployed token contracts funded with
    /// pool liquidity). Defaults to `false` (pure reserve-accounting mode).
    pub fn with_token_settlement(mut self, settle_tokens: bool) -> Self {
        self.settle_tokens = settle_tokens;
        self
    }

    /// Register [`MockDexContract`] on `env`, initialize it, and return the
    /// [`MockDexFixture`].
    pub fn build(self) -> MockDexFixture {
        let token_a = self.token_a.unwrap_or_else(|| Address::generate(self.env));
        let token_b = self.token_b.unwrap_or_else(|| Address::generate(self.env));
        let address = self.env.register(MockDexContract, ());
        let client = MockDexContractClient::new(self.env, &address);
        client.initialize(
            &token_a,
            &token_b,
            &self.reserve_a,
            &self.reserve_b,
            &self.fee_bps,
            &self.settle_tokens,
        );
        if self.dry_up {
            client.set_liquidity_dry_up(&true);
        }
        MockDexFixture {
            env: self.env.clone(),
            address,
            token_a,
            token_b,
            fee_bps: self.fee_bps,
            history: Vec::new(),
        }
    }
}

/// Host-side test fixture for interacting with [`MockDexContract`] while
/// recording swap history and cumulative slippage metrics.
pub struct MockDexFixture {
    env: Env,
    address: Address,
    token_a: Address,
    token_b: Address,
    fee_bps: u32,
    history: Vec<SwapRecord>,
}

impl MockDexFixture {
    /// Start configuring a new [`MockDexFixture`] on `env`.
    pub fn builder(env: &Env) -> MockDexFixtureBuilder<'_> {
        MockDexFixtureBuilder::new(env)
    }

    /// Contract address of the deployed mock DEX pool.
    pub fn address(&self) -> &Address {
        &self.address
    }

    /// Address of `token_a`.
    pub fn token_a(&self) -> &Address {
        &self.token_a
    }

    /// Address of `token_b`.
    pub fn token_b(&self) -> &Address {
        &self.token_b
    }

    /// Configured swap fee in basis points.
    pub fn fee_bps(&self) -> u32 {
        self.fee_bps
    }

    /// Typed client for direct contract calls.
    pub fn client(&self) -> MockDexContractClient<'_> {
        MockDexContractClient::new(&self.env, &self.address)
    }

    /// Current `(reserve_a, reserve_b)` stored on-chain.
    pub fn reserves(&self) -> (i128, i128) {
        self.client().reserves()
    }

    /// Update pool reserves at runtime (e.g. simulate a reserve shock).
    pub fn set_reserves(&mut self, reserve_a: i128, reserve_b: i128) {
        self.client().set_reserves(&reserve_a, &reserve_b);
    }

    /// Toggle simulated liquidity dry-up injection.
    pub fn set_liquidity_dry_up(&mut self, dry_up: bool) {
        self.client().set_liquidity_dry_up(&dry_up);
    }

    /// Quote output amount for `amount_in` of `token_in`.
    pub fn quote_out(&self, token_in: &Address, amount_in: i128) -> Result<i128, MockDexError> {
        unwrap_contract_result(self.client().try_quote_out(token_in, &amount_in))
    }

    /// Quote required input amount for `amount_out` of `token_out`.
    pub fn quote_in(&self, token_out: &Address, amount_out: i128) -> Result<i128, MockDexError> {
        unwrap_contract_result(self.client().try_quote_in(token_out, &amount_out))
    }

    /// Execute `swap_exact_in` and record the swap in history on success.
    pub fn swap_exact_in(
        &mut self,
        caller: &Address,
        token_in: &Address,
        amount_in: i128,
        min_amount_out: i128,
    ) -> Result<i128, MockDexError> {
        let (ra_before, rb_before) = self.reserves();
        let amount_out = unwrap_contract_result(self.client().try_swap_exact_in(
            caller,
            token_in,
            &amount_in,
            &min_amount_out,
        ))?;
        let (ra_after, rb_after) = self.reserves();

        let (direction, token_out, r_in_b, r_out_b, r_in_a, r_out_a) = if token_in == &self.token_a
        {
            (
                SwapDirection::AToB,
                self.token_b.clone(),
                ra_before,
                rb_before,
                ra_after,
                rb_after,
            )
        } else {
            (
                SwapDirection::BToA,
                self.token_a.clone(),
                rb_before,
                ra_before,
                rb_after,
                ra_after,
            )
        };

        let (slippage_bps, price_impact_bps) =
            compute_slippage_metrics(amount_in, amount_out, r_in_b, r_out_b, self.fee_bps);

        self.history.push(SwapRecord {
            caller: caller.clone(),
            direction,
            token_in: token_in.clone(),
            token_out,
            amount_in,
            amount_out,
            reserve_in_before: r_in_b,
            reserve_out_before: r_out_b,
            reserve_in_after: r_in_a,
            reserve_out_after: r_out_a,
            slippage_bps,
            price_impact_bps,
        });

        Ok(amount_out)
    }

    /// Execute `swap_exact_out` and record the swap in history on success.
    pub fn swap_exact_out(
        &mut self,
        caller: &Address,
        token_out: &Address,
        amount_out: i128,
        max_amount_in: i128,
    ) -> Result<i128, MockDexError> {
        let (ra_before, rb_before) = self.reserves();
        let amount_in = unwrap_contract_result(self.client().try_swap_exact_out(
            caller,
            token_out,
            &amount_out,
            &max_amount_in,
        ))?;
        let (ra_after, rb_after) = self.reserves();

        let (direction, token_in, r_in_b, r_out_b, r_in_a, r_out_a) = if token_out == &self.token_b
        {
            (
                SwapDirection::AToB,
                self.token_a.clone(),
                ra_before,
                rb_before,
                ra_after,
                rb_after,
            )
        } else {
            (
                SwapDirection::BToA,
                self.token_b.clone(),
                rb_before,
                ra_before,
                rb_after,
                ra_after,
            )
        };

        let (slippage_bps, price_impact_bps) =
            compute_slippage_metrics(amount_in, amount_out, r_in_b, r_out_b, self.fee_bps);

        self.history.push(SwapRecord {
            caller: caller.clone(),
            direction,
            token_in,
            token_out: token_out.clone(),
            amount_in,
            amount_out,
            reserve_in_before: r_in_b,
            reserve_out_before: r_out_b,
            reserve_in_after: r_in_a,
            reserve_out_after: r_out_a,
            slippage_bps,
            price_impact_bps,
        });

        Ok(amount_in)
    }

    /// All successful swaps executed through this fixture.
    pub fn swap_history(&self) -> &[SwapRecord] {
        &self.history
    }

    /// Number of successful swaps recorded.
    pub fn swap_count(&self) -> usize {
        self.history.len()
    }

    /// Sum of `slippage_bps` across all recorded swaps.
    pub fn cumulative_slippage_bps(&self) -> u64 {
        self.history.iter().map(|r| r.slippage_bps as u64).sum()
    }

    /// Sum of `price_impact_bps` across all recorded swaps.
    pub fn cumulative_price_impact_bps(&self) -> u64 {
        self.history.iter().map(|r| r.price_impact_bps as u64).sum()
    }

    /// Clear recorded swap history without resetting on-chain reserves.
    pub fn clear_history(&mut self) {
        self.history.clear();
    }
}

fn compute_slippage_metrics(
    amount_in: i128,
    amount_out: i128,
    reserve_in: i128,
    reserve_out: i128,
    fee_bps: u32,
) -> (u32, u32) {
    if amount_in <= 0 || reserve_in <= 0 || reserve_out <= 0 {
        return (0, 0);
    }
    let spot_out = amount_in.saturating_mul(reserve_out) / reserve_in;
    let slippage_bps = if spot_out > amount_out && spot_out > 0 {
        (((spot_out - amount_out).saturating_mul(BPS_DENOMINATOR)) / spot_out)
            .clamp(0, BPS_DENOMINATOR) as u32
    } else {
        0
    };

    let net_in = amount_in.saturating_mul(BPS_DENOMINATOR - fee_bps as i128) / BPS_DENOMINATOR;
    let post_fee_spot_out = net_in.saturating_mul(reserve_out) / reserve_in;
    let price_impact_bps = if post_fee_spot_out > amount_out && post_fee_spot_out > 0 {
        (((post_fee_spot_out - amount_out).saturating_mul(BPS_DENOMINATOR)) / post_fee_spot_out)
            .clamp(0, BPS_DENOMINATOR) as u32
    } else {
        0
    };

    (slippage_bps, price_impact_bps)
}

fn unwrap_contract_result<T, E>(
    result: Result<Result<T, E>, Result<MockDexError, soroban_sdk::InvokeError>>,
) -> Result<T, MockDexError> {
    match result {
        Ok(Ok(val)) => Ok(val),
        Ok(Err(_)) => Err(MockDexError::InvalidAmount),
        Err(Ok(dex_err)) => Err(dex_err),
        Err(Err(_)) => Err(MockDexError::InvalidAmount),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::TestContextBuilder;

    #[test]
    fn normal_swap_exact_in_and_exact_out_preserve_constant_product() {
        let ctx = TestContextBuilder::new().with_users(1).build();
        let trader = ctx.user(0).clone();

        let mut dex = MockDexFixture::builder(&ctx.env)
            .initial_reserves(1_000_000, 1_000_000)
            .fee_bps(30)
            .build();
        let token_a = dex.token_a().clone();

        let k_before = 1_000_000_i128 * 1_000_000_i128;

        // Small swap: 10_000 A -> B
        let quoted_out = dex.quote_out(&token_a, 10_000).unwrap();
        assert_eq!(quoted_out, 9_871);

        let actual_out = dex
            .swap_exact_in(&trader, &token_a, 10_000, quoted_out)
            .unwrap();
        assert_eq!(actual_out, quoted_out);

        let (ra, rb) = dex.reserves();
        assert_eq!(ra, 1_010_000);
        assert_eq!(rb, 1_000_000 - 9_871);
        assert!(ra * rb >= k_before);

        // Reverse exact-out swap: buy back 5_000 A using B
        let quoted_in = dex.quote_in(&token_a, 5_000).unwrap();
        let actual_in = dex
            .swap_exact_out(&trader, &token_a, 5_000, quoted_in)
            .unwrap();
        assert_eq!(actual_in, quoted_in);

        assert_eq!(dex.swap_count(), 2);
        assert_eq!(dex.swap_history()[0].direction, SwapDirection::AToB);
        assert_eq!(dex.swap_history()[1].direction, SwapDirection::BToA);
        assert!(dex.cumulative_slippage_bps() > 0);
    }

    #[test]
    fn high_price_impact_swap_tracks_elevated_slippage() {
        let ctx = TestContextBuilder::new().with_users(1).build();
        let whale = ctx.user(0).clone();

        let mut dex = MockDexFixture::builder(&ctx.env)
            .initial_reserves(100_000, 100_000)
            .fee_bps(30)
            .build();
        let token_a = dex.token_a().clone();

        // Swapping 100% of reserve_a in one trade causes ~50% price impact.
        let out = dex.swap_exact_in(&whale, &token_a, 100_000, 1).unwrap();
        assert!(out < 50_000);

        let record = &dex.swap_history()[0];
        assert!(record.price_impact_bps >= 4_900);
        assert!(record.slippage_bps >= record.price_impact_bps);
        assert_eq!(
            dex.cumulative_price_impact_bps(),
            record.price_impact_bps as u64
        );
    }

    #[test]
    fn reserve_shock_and_slippage_exceeded_reverts() {
        let ctx = TestContextBuilder::new().with_users(1).build();
        let liquidator = ctx.user(0).clone();

        let mut dex = MockDexFixture::builder(&ctx.env)
            .initial_reserves(1_000_000, 1_000_000)
            .fee_bps(30)
            .build();
        let token_a = dex.token_a().clone();
        let token_b = dex.token_b().clone();

        let pre_shock_quote = dex.quote_out(&token_a, 50_000).unwrap();

        // Simulate a sudden liquidity drain / reserve shock on token_b.
        dex.set_reserves(1_000_000, 200_000);

        let err = dex
            .swap_exact_in(&liquidator, &token_a, 50_000, pre_shock_quote)
            .unwrap_err();
        assert_eq!(err, MockDexError::SlippageExceeded);

        // Exact-out slippage protection also triggers when max_amount_in is too tight.
        let err_out = dex
            .swap_exact_out(&liquidator, &token_b, 50_000, 100_000)
            .unwrap_err();
        assert_eq!(err_out, MockDexError::SlippageExceeded);

        // Failed swaps are not recorded in history.
        assert_eq!(dex.swap_count(), 0);
    }

    #[test]
    fn liquidity_dry_up_injection_blocks_quotes_and_swaps() {
        let ctx = TestContextBuilder::new().with_users(1).build();
        let trader = ctx.user(0).clone();

        let mut dex = MockDexFixture::builder(&ctx.env)
            .initial_reserves(500_000, 500_000)
            .build();
        let token_a = dex.token_a().clone();

        dex.set_liquidity_dry_up(true);
        assert_eq!(
            dex.quote_out(&token_a, 1_000),
            Err(MockDexError::LiquidityDryUp)
        );
        assert_eq!(
            dex.swap_exact_in(&trader, &token_a, 1_000, 1),
            Err(MockDexError::LiquidityDryUp)
        );

        // Restoring liquidity allows swaps again.
        dex.set_liquidity_dry_up(false);
        assert!(dex.swap_exact_in(&trader, &token_a, 1_000, 1).is_ok());
        assert_eq!(dex.swap_count(), 1);
    }

    #[test]
    fn real_sac_token_settlement_transfers_balances() {
        let ctx = TestContextBuilder::new().with_users(1).build();
        let trader = ctx.user(0).clone();

        let usdc = ctx
            .register_sac("USDC")
            .fund(trader.clone(), 50_000)
            .build();
        let xlm = ctx.register_sac("XLM").track(trader.clone()).build();

        let mut dex = MockDexFixture::builder(&ctx.env)
            .token_a(usdc.address().clone())
            .token_b(xlm.address().clone())
            .initial_reserves(500_000, 500_000)
            .fee_bps(30)
            .with_token_settlement(true)
            .build();

        // Fund the pool contract with its initial reserves.
        usdc.mint(dex.address(), 500_000);
        xlm.mint(dex.address(), 500_000);

        let out = dex
            .swap_exact_in(&trader, usdc.address(), 10_000, 9_000)
            .unwrap();
        assert_eq!(usdc.balance(&trader), 40_000);
        assert_eq!(xlm.balance(&trader), out);
        assert_eq!(usdc.balance(dex.address()), 510_000);
        assert_eq!(xlm.balance(dex.address()), 500_000 - out);
    }
}
