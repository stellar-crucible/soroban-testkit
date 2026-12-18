//! Mock yield strategies for testing ERC-4626-style vault aggregators.
//!
//! An aggregator moves deposits between external strategies that earn yield,
//! get slashed, or refuse to give liquidity back on demand. This module
//! provides an on-chain [`MockYieldStrategy`] that holds a real SEP-41 token
//! and issues shares for it, plus a [`MockYieldStrategyFixture`] that
//! registers any number of competing strategies on one [`Env`] and drives
//! their gains, losses and withdrawal caps from a test.
//!
//! # Quick start
//!
//! ```rust
//! use soroban_testkit_fixtures::{MockYieldStrategyFixture, TestContext, YieldProfile};
//!
//! let mut ctx = TestContext::new(); // mocks auths, which the token mint needs
//! let lp = ctx.add_user().clone();
//! let mut strategies = MockYieldStrategyFixture::new(&ctx.env);
//! strategies.register("stable", YieldProfile::new(400, 0));
//! strategies.register("degen", YieldProfile::new(2_500, 3_000));
//!
//! strategies.mint(&lp, 1_000);
//! strategies.client("stable").deposit(&lp, &1_000);
//!
//! assert_eq!(strategies.accrue_yield_bps("stable", 500), 50);
//! assert_eq!(strategies.total_assets("stable"), 1_050);
//! assert_eq!(strategies.accounting("stable").harvested, 50);
//! strategies.assert_conserved("stable");
//! ```
//!
//! # Token
//!
//! [`MockYieldStrategyFixture::new`] registers a fresh Stellar Asset Contract,
//! the SDK's SEP-41 token. [`MockYieldStrategyFixture::with_token`] reuses a
//! Stellar Asset Contract the test already has, so the aggregator, the
//! strategies and the test's other fixtures share one token. Either way the
//! fixture mints through `StellarAssetClient`, so the environment must mock
//! authorizations (as [`crate::TestContext::new`] does).
//!
//! # Shares and assets
//!
//! A strategy's assets are its token balance: [`MockYieldStrategy::total_assets`]
//! reads it, so a gain or loss moves real tokens and every holder's share is
//! repriced at once. Deposits mint shares at `assets * total_shares /
//! total_assets`, rounded down; withdrawals burn `assets * total_shares /
//! total_assets`, rounded up, so rounding always favours the strategy. The
//! first deposit, or one into a strategy with no shares, mints one share per
//! unit.
//!
//! # Test controls
//!
//! - [`MockYieldStrategy::accrue_yield_bps`] pulls `total_assets * bps / 10_000`
//!   from the yield source into the strategy with `transfer_from`, and
//!   records it as harvested. The fixture first mints that amount to the
//!   yield source and has it approve the strategy for it, so the pull needs
//!   no authorization beyond the strategy's own. Calling the control directly
//!   needs the same allowance in place.
//! - [`MockYieldStrategy::simulate_loss_bps`] sends `total_assets * bps /
//!   10_000` to a loss sink and records it as lost. `bps` above `10_000` is
//!   rejected with [`YieldStrategyError::InvalidBps`].
//! - [`MockYieldStrategy::set_withdrawal_cap`] limits how many assets one
//!   `withdraw` may take. A larger request fails with
//!   [`YieldStrategyError::WithdrawalCapExceeded`]; `max_withdraw` reports the
//!   capped figure an aggregator should ask for instead.
//!
//! The controls are not access-controlled: the contract is a test double, and
//! gating them would only make a test set up an admin it does not care about.
//!
//! # Accounting
//!
//! [`StrategyAccounting`] keeps the cumulative `deposited`, `withdrawn`,
//! `harvested` and `lost` amounts. While nobody transfers tokens to a strategy
//! outside its own functions, `deposited - withdrawn + harvested - lost`
//! equals `total_assets`; [`MockYieldStrategyFixture::assert_conserved`] checks it.

use std::collections::BTreeMap;

use soroban_sdk::testutils::Address as _;
use soroban_sdk::token::{StellarAssetClient, TokenClient};
use soroban_sdk::{contract, contracterror, contractimpl, contracttype, Address, Env};

/// Basis points in one whole.
pub const BPS_DENOMINATOR: i128 = 10_000;

/// Seconds in the 365-day year [`MockYieldStrategyFixture::advance_epoch`] uses.
pub const SECONDS_PER_YEAR: u64 = 31_536_000;

/// Errors returned by [`MockYieldStrategy`].
#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum YieldStrategyError {
    /// The amount was zero or negative.
    NonPositiveAmount = 1,
    /// The owner holds fewer shares than the withdrawal would burn.
    InsufficientShares = 2,
    /// The withdrawal is larger than the strategy's withdrawal cap.
    WithdrawalCapExceeded = 3,
    /// A basis-point figure was above `10_000` where that makes no sense.
    InvalidBps = 4,
    /// Shares exist but the strategy holds no assets: it was wiped out, and
    /// a new deposit would be priced at infinity.
    StrategyWipedOut = 5,
}

/// Cumulative flows through one strategy.
#[contracttype]
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct StrategyAccounting {
    /// Assets received through `deposit`.
    pub deposited: i128,
    /// Assets paid out through `withdraw`.
    pub withdrawn: i128,
    /// Assets gained through `accrue_yield_bps` and `accrue_yield`.
    pub harvested: i128,
    /// Assets lost through `simulate_loss_bps` and `simulate_loss`.
    pub lost: i128,
}

impl StrategyAccounting {
    /// The assets the strategy should hold if nothing bypassed its functions.
    pub fn expected_assets(&self) -> i128 {
        self.deposited - self.withdrawn + self.harvested - self.lost
    }
}

#[contracttype]
#[derive(Clone)]
struct StrategyConfig {
    token: Address,
    yield_source: Address,
    loss_sink: Address,
}

#[contracttype]
#[derive(Clone)]
enum DataKey {
    Config,
    Accounting,
    TotalShares,
    Shares(Address),
    WithdrawalCap,
}

/// An ERC-4626-style strategy holding one SEP-41 token, with test controls
/// for yield, losses and withdrawal caps. See the [module docs](self).
#[contract]
pub struct MockYieldStrategy;

fn config(env: &Env) -> StrategyConfig {
    env.storage()
        .instance()
        .get(&DataKey::Config)
        .expect("strategy was constructed")
}

fn token(env: &Env) -> TokenClient<'_> {
    TokenClient::new(env, &config(env).token)
}

fn assets_held(env: &Env) -> i128 {
    token(env).balance(&env.current_contract_address())
}

fn total_shares(env: &Env) -> i128 {
    env.storage()
        .instance()
        .get(&DataKey::TotalShares)
        .unwrap_or(0)
}

fn shares_of(env: &Env, owner: &Address) -> i128 {
    env.storage()
        .persistent()
        .get(&DataKey::Shares(owner.clone()))
        .unwrap_or(0)
}

fn accounting(env: &Env) -> StrategyAccounting {
    env.storage()
        .instance()
        .get(&DataKey::Accounting)
        .unwrap_or_default()
}

fn update_accounting(env: &Env, f: impl FnOnce(&mut StrategyAccounting)) {
    let mut record = accounting(env);
    f(&mut record);
    env.storage().instance().set(&DataKey::Accounting, &record);
}

fn set_shares(env: &Env, owner: &Address, owner_shares: i128, total: i128) {
    env.storage()
        .persistent()
        .set(&DataKey::Shares(owner.clone()), &owner_shares);
    env.storage().instance().set(&DataKey::TotalShares, &total);
}

fn bps_of(amount: i128, bps: u32) -> i128 {
    amount * i128::from(bps) / BPS_DENOMINATOR
}

fn ceil_div(numerator: i128, denominator: i128) -> i128 {
    (numerator + denominator - 1) / denominator
}

fn receive_yield(env: &Env, amount: i128) -> i128 {
    if amount > 0 {
        let cfg = config(env);
        let me = env.current_contract_address();
        token(env).transfer_from(&me, &cfg.yield_source, &me, &amount);
        update_accounting(env, |record| record.harvested += amount);
    }
    amount
}

fn send_loss(env: &Env, amount: i128) -> i128 {
    if amount > 0 {
        let cfg = config(env);
        token(env).transfer(&env.current_contract_address(), &cfg.loss_sink, &amount);
        update_accounting(env, |record| record.lost += amount);
    }
    amount
}

#[contractimpl]
impl MockYieldStrategy {
    /// Bind the strategy to its token, the account yield is pulled from and
    /// the account losses are sent to.
    pub fn __constructor(env: Env, token: Address, yield_source: Address, loss_sink: Address) {
        env.storage().instance().set(
            &DataKey::Config,
            &StrategyConfig {
                token,
                yield_source,
                loss_sink,
            },
        );
    }

    /// Move `assets` from `from` into the strategy and mint shares for them.
    /// Returns the shares minted.
    pub fn deposit(env: Env, from: Address, assets: i128) -> Result<i128, YieldStrategyError> {
        from.require_auth();
        if assets <= 0 {
            return Err(YieldStrategyError::NonPositiveAmount);
        }
        let (held, supply) = (assets_held(&env), total_shares(&env));
        let minted = if supply == 0 {
            assets
        } else if held == 0 {
            return Err(YieldStrategyError::StrategyWipedOut);
        } else {
            assets * supply / held
        };
        if minted <= 0 {
            return Err(YieldStrategyError::NonPositiveAmount);
        }
        token(&env).transfer(&from, env.current_contract_address(), &assets);
        set_shares(
            &env,
            &from,
            shares_of(&env, &from) + minted,
            supply + minted,
        );
        update_accounting(&env, |record| record.deposited += assets);
        Ok(minted)
    }

    /// Pay `assets` to `to`, burning the owner's shares for them. Returns the
    /// shares burned.
    pub fn withdraw(
        env: Env,
        owner: Address,
        to: Address,
        assets: i128,
    ) -> Result<i128, YieldStrategyError> {
        owner.require_auth();
        if assets <= 0 {
            return Err(YieldStrategyError::NonPositiveAmount);
        }
        if let Some(cap) = Self::withdrawal_cap(env.clone()) {
            if assets > cap {
                return Err(YieldStrategyError::WithdrawalCapExceeded);
            }
        }
        let (held, supply) = (assets_held(&env), total_shares(&env));
        if held < assets || supply == 0 {
            return Err(YieldStrategyError::InsufficientShares);
        }
        let burned = ceil_div(assets * supply, held);
        let owned = shares_of(&env, &owner);
        if burned > owned {
            return Err(YieldStrategyError::InsufficientShares);
        }
        token(&env).transfer(&env.current_contract_address(), &to, &assets);
        set_shares(&env, &owner, owned - burned, supply - burned);
        update_accounting(&env, |record| record.withdrawn += assets);
        Ok(burned)
    }

    /// The strategy's token balance.
    pub fn total_assets(env: Env) -> i128 {
        assets_held(&env)
    }

    /// Shares in existence.
    pub fn total_shares(env: Env) -> i128 {
        total_shares(&env)
    }

    /// Shares held by `owner`.
    pub fn shares_of(env: Env, owner: Address) -> i128 {
        shares_of(&env, &owner)
    }

    /// The assets `shares` are worth now, rounded down.
    pub fn convert_to_assets(env: Env, shares: i128) -> i128 {
        let supply = total_shares(&env);
        if supply == 0 {
            shares
        } else {
            shares * assets_held(&env) / supply
        }
    }

    /// The shares `assets` would mint now, rounded down.
    pub fn convert_to_shares(env: Env, assets: i128) -> i128 {
        let (held, supply) = (assets_held(&env), total_shares(&env));
        if supply == 0 || held == 0 {
            assets
        } else {
            assets * supply / held
        }
    }

    /// The most `owner` can withdraw in one call: their assets, limited by
    /// the withdrawal cap.
    pub fn max_withdraw(env: Env, owner: Address) -> i128 {
        let owned = Self::convert_to_assets(env.clone(), shares_of(&env, &owner));
        match Self::withdrawal_cap(env) {
            Some(cap) => owned.min(cap),
            None => owned,
        }
    }

    /// Cumulative deposited, withdrawn, harvested and lost amounts.
    pub fn accounting(env: Env) -> StrategyAccounting {
        accounting(&env)
    }

    /// The current per-call withdrawal cap, if any.
    pub fn withdrawal_cap(env: Env) -> Option<i128> {
        env.storage().instance().get(&DataKey::WithdrawalCap)
    }

    /// Test control: grow the strategy's assets by `bps` basis points, pulled
    /// from the yield source. Returns the amount harvested.
    pub fn accrue_yield_bps(env: Env, bps: u32) -> i128 {
        let gain = bps_of(assets_held(&env), bps);
        receive_yield(&env, gain)
    }

    /// Test control: grow the strategy's assets by exactly `amount`, pulled
    /// from the yield source. Returns the amount harvested.
    pub fn accrue_yield(env: Env, amount: i128) -> Result<i128, YieldStrategyError> {
        if amount < 0 {
            return Err(YieldStrategyError::NonPositiveAmount);
        }
        Ok(receive_yield(&env, amount))
    }

    /// Test control: slash `bps` basis points of the strategy's assets to the
    /// loss sink. Returns the amount lost.
    pub fn simulate_loss_bps(env: Env, bps: u32) -> Result<i128, YieldStrategyError> {
        if i128::from(bps) > BPS_DENOMINATOR {
            return Err(YieldStrategyError::InvalidBps);
        }
        let loss = bps_of(assets_held(&env), bps);
        Ok(send_loss(&env, loss))
    }

    /// Test control: lose exactly `amount` (at most everything held) to the
    /// loss sink. Returns the amount lost.
    pub fn simulate_loss(env: Env, amount: i128) -> Result<i128, YieldStrategyError> {
        if amount < 0 {
            return Err(YieldStrategyError::NonPositiveAmount);
        }
        let loss = amount.min(assets_held(&env));
        Ok(send_loss(&env, loss))
    }

    /// Test control: cap each withdrawal at `cap` assets, or lift the cap
    /// with `None`.
    pub fn set_withdrawal_cap(env: Env, cap: Option<i128>) {
        match cap {
            Some(cap) => env.storage().instance().set(&DataKey::WithdrawalCap, &cap),
            None => env.storage().instance().remove(&DataKey::WithdrawalCap),
        }
    }
}

/// A strategy's return and risk, used by [`MockYieldStrategyFixture::advance_epoch`]
/// and [`MockYieldStrategyFixture::slash`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct YieldProfile {
    /// Annual yield in basis points, accrued pro rata by `advance_epoch`.
    pub apy_bps: u32,
    /// Basis points of assets lost when the strategy is slashed.
    pub slash_bps: u32,
}

impl YieldProfile {
    /// A profile earning `apy_bps` a year and losing `slash_bps` when slashed.
    pub fn new(apy_bps: u32, slash_bps: u32) -> Self {
        Self { apy_bps, slash_bps }
    }
}

struct Registered {
    address: Address,
    profile: YieldProfile,
}

/// Registers and drives any number of [`MockYieldStrategy`] contracts that
/// share one token. See the [module docs](self).
pub struct MockYieldStrategyFixture {
    env: Env,
    token: Address,
    yield_source: Address,
    loss_sink: Address,
    strategies: BTreeMap<String, Registered>,
    order: Vec<String>,
}

impl MockYieldStrategyFixture {
    /// Register a fresh Stellar Asset Contract and use it as the token.
    pub fn new(env: &Env) -> Self {
        let issuer = Address::generate(env);
        let token = env.register_stellar_asset_contract_v2(issuer).address();
        Self::with_token(env, token)
    }

    /// Use an existing Stellar Asset Contract as the token, so the strategies
    /// share it with the rest of the test.
    pub fn with_token(env: &Env, token: Address) -> Self {
        Self {
            env: env.clone(),
            token,
            yield_source: Address::generate(env),
            loss_sink: Address::generate(env),
            strategies: BTreeMap::new(),
            order: Vec::new(),
        }
    }

    /// Register a strategy under `name` with a return and risk profile.
    /// Returns its address.
    ///
    /// # Panics
    ///
    /// Panics if `name` is already registered.
    pub fn register(&mut self, name: &str, profile: YieldProfile) -> Address {
        assert!(
            !self.strategies.contains_key(name),
            "strategy `{name}` is already registered"
        );
        let address = self.env.register(
            MockYieldStrategy,
            (
                self.token.clone(),
                self.yield_source.clone(),
                self.loss_sink.clone(),
            ),
        );
        self.strategies.insert(
            name.to_string(),
            Registered {
                address: address.clone(),
                profile,
            },
        );
        self.order.push(name.to_string());
        address
    }

    fn get(&self, name: &str) -> &Registered {
        self.strategies
            .get(name)
            .unwrap_or_else(|| panic!("no strategy named `{name}`; registered: {:?}", self.order))
    }

    /// Strategy names in registration order.
    pub fn names(&self) -> Vec<String> {
        self.order.clone()
    }

    /// The address of strategy `name`.
    pub fn address(&self, name: &str) -> Address {
        self.get(name).address.clone()
    }

    /// The profile strategy `name` was registered with.
    pub fn profile(&self, name: &str) -> YieldProfile {
        self.get(name).profile
    }

    /// A client for strategy `name`.
    pub fn client(&self, name: &str) -> MockYieldStrategyClient<'_> {
        MockYieldStrategyClient::new(&self.env, &self.get(name).address)
    }

    /// The shared token's address.
    pub fn token(&self) -> &Address {
        &self.token
    }

    /// A SEP-41 client for the shared token.
    pub fn token_client(&self) -> TokenClient<'_> {
        TokenClient::new(&self.env, &self.token)
    }

    /// The account yield is pulled from.
    pub fn yield_source(&self) -> &Address {
        &self.yield_source
    }

    /// The account losses are sent to.
    pub fn loss_sink(&self) -> &Address {
        &self.loss_sink
    }

    /// Mint `amount` of the token to `to`.
    pub fn mint(&self, to: &Address, amount: i128) {
        StellarAssetClient::new(&self.env, &self.token).mint(to, &amount);
    }

    /// `to`'s token balance.
    pub fn balance(&self, of: &Address) -> i128 {
        self.token_client().balance(of)
    }

    /// Strategy `name`'s assets.
    pub fn total_assets(&self, name: &str) -> i128 {
        self.client(name).total_assets()
    }

    /// The assets of every strategy together.
    pub fn total_assets_all(&self) -> i128 {
        self.order.iter().map(|name| self.total_assets(name)).sum()
    }

    /// Strategy `name`'s cumulative flows.
    pub fn accounting(&self, name: &str) -> StrategyAccounting {
        self.client(name).accounting()
    }

    /// Mint `amount` to the yield source and let strategy `name` pull it.
    fn fund_yield(&self, name: &str, amount: i128) {
        if amount > 0 {
            self.mint(&self.yield_source, amount);
            let expiration = self.env.ledger().sequence().saturating_add(100);
            self.token_client().approve(
                &self.yield_source,
                &self.address(name),
                &amount,
                &expiration,
            );
        }
    }

    /// Grow strategy `name` by `bps` basis points, funding the yield source
    /// first. Returns the amount harvested.
    pub fn accrue_yield_bps(&self, name: &str, bps: u32) -> i128 {
        self.fund_yield(name, bps_of(self.total_assets(name), bps));
        self.client(name).accrue_yield_bps(&bps)
    }

    /// Grow strategy `name` by exactly `amount`, funding the yield source
    /// first. Returns the amount harvested.
    pub fn accrue_yield(&self, name: &str, amount: i128) -> i128 {
        self.fund_yield(name, amount);
        self.client(name).accrue_yield(&amount)
    }

    /// Slash `bps` basis points of strategy `name`. Returns the amount lost.
    pub fn simulate_loss_bps(&self, name: &str, bps: u32) -> i128 {
        self.client(name).simulate_loss_bps(&bps)
    }

    /// Slash strategy `name` by its profile's `slash_bps`. Returns the amount lost.
    pub fn slash(&self, name: &str) -> i128 {
        self.simulate_loss_bps(name, self.get(name).profile.slash_bps)
    }

    /// Cap each withdrawal from strategy `name`, or lift the cap with `None`.
    pub fn set_withdrawal_cap(&self, name: &str, cap: Option<i128>) {
        self.client(name).set_withdrawal_cap(&cap);
    }

    /// Move the ledger clock forward by `seconds` and accrue every strategy's
    /// pro-rata annual yield for that span, in registration order. Returns
    /// each strategy's gain.
    pub fn advance_epoch(&self, seconds: u64) -> Vec<(String, i128)> {
        use soroban_sdk::testutils::Ledger as _;
        let now = self.env.ledger().timestamp();
        self.env.ledger().set_timestamp(now.saturating_add(seconds));
        self.order
            .iter()
            .map(|name| {
                let apy = i128::from(self.get(name).profile.apy_bps);
                let gain = self.total_assets(name) * apy * i128::from(seconds)
                    / (BPS_DENOMINATOR * i128::from(SECONDS_PER_YEAR));
                (name.clone(), self.accrue_yield(name, gain))
            })
            .collect()
    }

    /// Assert that strategy `name` holds exactly `deposited - withdrawn +
    /// harvested - lost`.
    ///
    /// # Panics
    ///
    /// Panics with both figures and the accounting record when they differ.
    pub fn assert_conserved(&self, name: &str) {
        let record = self.accounting(name);
        let held = self.total_assets(name);
        assert_eq!(
            held,
            record.expected_assets(),
            "strategy `{name}` holds {held} but its accounting implies {}: {record:?}",
            record.expected_assets()
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::TestContext;
    use soroban_sdk::auth::{ContractContext, InvokerContractAuthEntry, SubContractInvocation};
    use soroban_sdk::{contractclient, IntoVal, Symbol, Vec};

    /// The interface an aggregator sees.
    #[allow(dead_code)]
    #[contractclient(name = "StrategyClient")]
    trait Strategy {
        fn deposit(env: Env, from: Address, assets: i128) -> i128;
        fn withdraw(env: Env, owner: Address, to: Address, assets: i128) -> i128;
        fn total_assets(env: Env) -> i128;
        fn max_withdraw(env: Env, owner: Address) -> i128;
    }

    /// A minimal aggregator: splits deposits evenly across its strategies and
    /// withdraws from them in order, taking only what each one allows.
    #[contract]
    struct Aggregator;

    #[contractimpl]
    impl Aggregator {
        pub fn allocate(env: Env, token: Address, strategies: Vec<Address>, amount: i128) {
            let me = env.current_contract_address();
            let share = amount / i128::from(strategies.len());
            for strategy in strategies.iter() {
                // The strategy moves our tokens one call below us, so a
                // contract caller authorizes that transfer up front.
                env.authorize_as_current_contract(soroban_sdk::vec![
                    &env,
                    InvokerContractAuthEntry::Contract(SubContractInvocation {
                        context: ContractContext {
                            contract: token.clone(),
                            fn_name: Symbol::new(&env, "transfer"),
                            args: (me.clone(), strategy.clone(), share).into_val(&env),
                        },
                        sub_invocations: Vec::new(&env),
                    }),
                ]);
                StrategyClient::new(&env, &strategy).deposit(&me, &share);
            }
        }

        pub fn total_assets(env: Env, strategies: Vec<Address>) -> i128 {
            strategies
                .iter()
                .map(|strategy| StrategyClient::new(&env, &strategy).total_assets())
                .sum()
        }

        pub fn pull(env: Env, strategies: Vec<Address>, to: Address, amount: i128) -> i128 {
            let me = env.current_contract_address();
            let mut remaining = amount;
            for strategy in strategies.iter() {
                if remaining == 0 {
                    break;
                }
                let client = StrategyClient::new(&env, &strategy);
                let take = client.max_withdraw(&me).min(remaining);
                if take > 0 {
                    client.withdraw(&me, &to, &take);
                    remaining -= take;
                }
            }
            amount - remaining
        }
    }

    fn setup() -> (TestContext, Address, MockYieldStrategyFixture) {
        let mut ctx = TestContext::new();
        let lp = ctx.add_user().clone();
        let fixture = MockYieldStrategyFixture::new(&ctx.env);
        (ctx, lp, fixture)
    }

    #[test]
    fn the_first_deposit_mints_one_share_per_unit_and_moves_tokens() {
        let (_ctx, lp, mut fx) = setup();
        fx.register("stable", YieldProfile::new(400, 0));
        fx.mint(&lp, 1_000);

        assert_eq!(fx.client("stable").deposit(&lp, &600), 600);
        assert_eq!(fx.balance(&lp), 400);
        assert_eq!(fx.total_assets("stable"), 600);
        assert_eq!(fx.client("stable").shares_of(&lp), 600);
        assert_eq!(fx.accounting("stable").deposited, 600);
        fx.assert_conserved("stable");
    }

    #[test]
    fn yield_reprices_existing_shares_and_is_recorded_as_harvested() {
        let (mut ctx, lp, mut fx) = setup();
        let late = ctx.add_user().clone();
        fx.register("stable", YieldProfile::new(400, 0));
        fx.mint(&lp, 1_000);
        fx.mint(&late, 1_100);
        let client = fx.client("stable");
        client.deposit(&lp, &1_000);

        assert_eq!(fx.accrue_yield_bps("stable", 1_000), 100);
        assert_eq!(fx.total_assets("stable"), 1_100);
        assert_eq!(client.convert_to_assets(&1_000), 1_100);
        // A later depositor pays the new price: 1_100 assets buy 1_000 shares.
        assert_eq!(client.deposit(&late, &1_100), 1_000);
        assert_eq!(fx.accounting("stable").harvested, 100);
        fx.assert_conserved("stable");
    }

    #[test]
    fn harvesting_pulls_from_the_yield_source_not_from_thin_air() {
        let (_ctx, lp, mut fx) = setup();
        fx.register("stable", YieldProfile::new(0, 0));
        fx.mint(&lp, 2_000);
        fx.client("stable").deposit(&lp, &2_000);
        fx.accrue_yield_bps("stable", 250);
        assert_eq!(fx.balance(fx.yield_source()), 0);
        assert_eq!(fx.token_client().balance(&fx.address("stable")), 2_050);
    }

    #[test]
    fn a_slash_is_attributed_to_the_strategy_that_suffered_it() {
        let (_ctx, lp, mut fx) = setup();
        fx.register("safe", YieldProfile::new(300, 0));
        fx.register("risky", YieldProfile::new(3_000, 2_500));
        fx.mint(&lp, 2_000);
        fx.client("safe").deposit(&lp, &1_000);
        fx.client("risky").deposit(&lp, &1_000);

        assert_eq!(fx.slash("risky"), 250);
        assert_eq!(fx.slash("safe"), 0);
        assert_eq!(fx.accounting("risky").lost, 250);
        assert_eq!(fx.accounting("safe").lost, 0);
        assert_eq!(fx.balance(fx.loss_sink()), 250);
        assert_eq!(fx.client("risky").convert_to_assets(&1_000), 750);
        fx.assert_conserved("risky");
        fx.assert_conserved("safe");
    }

    #[test]
    fn a_loss_above_100_percent_is_rejected() {
        let (_ctx, _lp, mut fx) = setup();
        fx.register("s", YieldProfile::new(0, 0));
        assert_eq!(
            fx.client("s").try_simulate_loss_bps(&10_001),
            Err(Ok(YieldStrategyError::InvalidBps))
        );
    }

    #[test]
    fn a_wiped_out_strategy_refuses_new_deposits() {
        let (_ctx, lp, mut fx) = setup();
        fx.register("s", YieldProfile::new(0, 10_000));
        fx.mint(&lp, 200);
        fx.client("s").deposit(&lp, &100);
        assert_eq!(fx.slash("s"), 100);
        assert_eq!(
            fx.client("s").try_deposit(&lp, &100),
            Err(Ok(YieldStrategyError::StrategyWipedOut))
        );
    }

    #[test]
    fn a_withdrawal_cap_rejects_larger_requests_and_caps_max_withdraw() {
        let (_ctx, lp, mut fx) = setup();
        fx.register("locked", YieldProfile::new(0, 0));
        fx.mint(&lp, 1_000);
        let client = fx.client("locked");
        client.deposit(&lp, &1_000);
        fx.set_withdrawal_cap("locked", Some(300));

        assert_eq!(client.withdrawal_cap(), Some(300));
        assert_eq!(client.max_withdraw(&lp), 300);
        assert_eq!(
            client.try_withdraw(&lp, &lp, &301),
            Err(Ok(YieldStrategyError::WithdrawalCapExceeded))
        );
        assert_eq!(client.withdraw(&lp, &lp, &300), 300);
        assert_eq!(fx.balance(&lp), 300);

        fx.set_withdrawal_cap("locked", None);
        assert_eq!(client.max_withdraw(&lp), 700);
        client.withdraw(&lp, &lp, &700);
        assert_eq!(fx.accounting("locked").withdrawn, 1_000);
        fx.assert_conserved("locked");
    }

    #[test]
    fn withdrawals_round_shares_up_in_the_strategys_favour() {
        let (mut ctx, lp, mut fx) = setup();
        let other = ctx.add_user().clone();
        fx.register("s", YieldProfile::new(0, 0));
        fx.mint(&lp, 3);
        fx.mint(&other, 3);
        let client = fx.client("s");
        client.deposit(&lp, &3);
        client.deposit(&other, &3);
        fx.accrue_yield("s", 1); // 7 assets over 6 shares
                                 // 1 asset is worth 6/7 of a share, so one whole share is burned.
        assert_eq!(client.withdraw(&lp, &lp, &1), 1);
        assert_eq!(client.shares_of(&lp), 2);
    }

    #[test]
    fn withdrawing_more_than_owned_fails() {
        let (_ctx, lp, mut fx) = setup();
        fx.register("s", YieldProfile::new(0, 0));
        fx.mint(&lp, 100);
        fx.client("s").deposit(&lp, &100);
        assert_eq!(
            fx.client("s").try_withdraw(&lp, &lp, &101),
            Err(Ok(YieldStrategyError::InsufficientShares))
        );
        assert_eq!(
            fx.client("s").try_deposit(&lp, &0),
            Err(Ok(YieldStrategyError::NonPositiveAmount))
        );
    }

    #[test]
    fn competing_profiles_diverge_over_an_epoch() {
        let (ctx, lp, mut fx) = setup();
        fx.register("stable", YieldProfile::new(500, 0));
        fx.register("degen", YieldProfile::new(4_000, 5_000));
        fx.mint(&lp, 20_000);
        fx.client("stable").deposit(&lp, &10_000);
        fx.client("degen").deposit(&lp, &10_000);

        let before = ctx.timestamp();
        let gains = fx.advance_epoch(SECONDS_PER_YEAR);
        assert_eq!(
            gains,
            vec![("stable".to_string(), 500), ("degen".to_string(), 4_000)]
        );
        assert_eq!(ctx.timestamp(), before + SECONDS_PER_YEAR);
        assert_eq!(fx.total_assets_all(), 24_500);
        fx.slash("degen");
        assert_eq!(fx.total_assets("degen"), 7_000);
        assert_eq!(fx.profile("degen"), YieldProfile::new(4_000, 5_000));
        assert_eq!(fx.names(), vec!["stable".to_string(), "degen".to_string()]);
    }

    #[test]
    fn an_aggregator_allocates_reports_and_handles_a_capped_strategy() {
        let (ctx, _lp, mut fx) = setup();
        let a = fx.register("a", YieldProfile::new(1_000, 0));
        let b = fx.register("b", YieldProfile::new(0, 2_000));
        let aggregator = ctx.env.register(Aggregator, ());
        let client = AggregatorClient::new(&ctx.env, &aggregator);
        let strategies = Vec::from_array(&ctx.env, [a, b]);
        fx.mint(&aggregator, 2_000);

        client.allocate(fx.token(), &strategies, &2_000);
        fx.accrue_yield_bps("a", 1_000);
        fx.slash("b");
        assert_eq!(client.total_assets(&strategies), 1_100 + 800);

        fx.set_withdrawal_cap("a", Some(500));
        let user = Address::generate(&ctx.env);
        // `a` gives at most 500, so the aggregator takes the rest from `b`.
        assert_eq!(client.pull(&strategies, &user, &1_000), 1_000);
        assert_eq!(fx.balance(&user), 1_000);
        assert_eq!(fx.accounting("a").withdrawn, 500);
        assert_eq!(fx.accounting("b").withdrawn, 500);
        fx.assert_conserved("a");
        fx.assert_conserved("b");
    }

    #[test]
    fn with_token_shares_a_stellar_asset_contract_with_the_test() {
        let ctx = TestContext::new();
        let issuer = Address::generate(&ctx.env);
        let sac = ctx.env.register_stellar_asset_contract_v2(issuer).address();
        let mut fx = MockYieldStrategyFixture::with_token(&ctx.env, sac.clone());
        fx.register("s", YieldProfile::new(0, 0));
        let holder = Address::generate(&ctx.env);
        StellarAssetClient::new(&ctx.env, &sac).mint(&holder, &50);
        fx.client("s").deposit(&holder, &50);
        assert_eq!(
            TokenClient::new(&ctx.env, &sac).balance(&fx.address("s")),
            50
        );
    }

    #[test]
    #[should_panic(expected = "holds 150 but its accounting implies 100")]
    fn a_direct_transfer_breaks_conservation_and_is_reported() {
        let (_ctx, lp, mut fx) = setup();
        fx.register("s", YieldProfile::new(0, 0));
        fx.mint(&lp, 150);
        fx.client("s").deposit(&lp, &100);
        fx.token_client().transfer(&lp, fx.address("s"), &50);
        fx.assert_conserved("s");
    }

    #[test]
    #[should_panic(expected = "no strategy named `missing`")]
    fn an_unknown_name_panics_with_the_registered_names() {
        let (_ctx, _lp, fx) = setup();
        fx.client("missing");
    }

    #[test]
    #[should_panic(expected = "already registered")]
    fn registering_a_name_twice_panics() {
        let (_ctx, _lp, mut fx) = setup();
        fx.register("s", YieldProfile::new(0, 0));
        fx.register("s", YieldProfile::new(0, 0));
    }
}
