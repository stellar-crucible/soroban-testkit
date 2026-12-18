//! SEP-41 Stellar Asset Contract (SAC) test fixture suite with clawback,
//! trustline authorization (freeze/unfreeze), multi-asset registry, and balance
//! snapshot helpers.
//!
//! # Quick start
//!
//! ```rust
//! use soroban_testkit_fixtures::{SacFixture, TestContextBuilder};
//!
//! let ctx = TestContextBuilder::new().with_users(2).build();
//! let usdc = SacFixture::builder(&ctx.env)
//!     .symbol("USDC")
//!     .admin(ctx.admin.clone())
//!     .decimals(7)
//!     .fund(ctx.user(0).clone(), 10_000)
//!     .track(ctx.user(1).clone())
//!     .build();
//!
//! usdc.transfer(ctx.user(0), ctx.user(1), 2_500);
//! assert_eq!(usdc.balance(ctx.user(0)), 7_500);
//! assert_eq!(usdc.balance(ctx.user(1)), 2_500);
//! ```

use std::collections::BTreeMap;

use soroban_sdk::testutils::{Address as _, IssuerFlags};
use soroban_sdk::token::{StellarAssetClient, TokenClient};
use soroban_sdk::{Address, Env};
use soroban_testkit_core::ConservationVerifier;

use crate::TestContext;

/// Default Stellar Asset Contract decimal precision (7 decimals / stroops).
pub const DEFAULT_SAC_DECIMALS: u32 = 7;

/// Fluent builder for deploying and funding a test Stellar Asset Contract.
pub struct SacFixtureBuilder<'a> {
    env: &'a Env,
    symbol: String,
    name: Option<String>,
    admin: Option<Address>,
    decimals: u32,
    revocable: bool,
    clawback_enabled: bool,
    initial_funds: Vec<(Address, i128)>,
    tracked_holders: Vec<Address>,
}

impl<'a> SacFixtureBuilder<'a> {
    /// Create a new SAC builder bound to `env`.
    ///
    /// Both `AUTH_REVOCABLE` (enabling `set_authorized` / freeze) and
    /// `AUTH_CLAWBACK_ENABLED` (enabling `clawback`) are enabled by default so
    /// tests can exercise full SAC flows without boilerplate.
    pub fn new(env: &'a Env) -> Self {
        Self {
            env,
            symbol: "TOKEN".to_string(),
            name: None,
            admin: None,
            decimals: DEFAULT_SAC_DECIMALS,
            revocable: true,
            clawback_enabled: true,
            initial_funds: Vec::new(),
            tracked_holders: Vec::new(),
        }
    }

    /// Set the human-readable asset symbol (e.g. `"USDC"`, `"XLM"`, `"EURC"`).
    pub fn symbol(mut self, symbol: impl Into<String>) -> Self {
        self.symbol = symbol.into();
        self
    }

    /// Set the human-readable asset name. Defaults to the symbol if omitted.
    pub fn name(mut self, name: impl Into<String>) -> Self {
        self.name = Some(name.into());
        self
    }

    /// Set the SAC administrator address (controls `mint`, `clawback`, and
    /// `set_authorized`). Defaults to a newly generated address.
    pub fn admin(mut self, admin: Address) -> Self {
        self.admin = Some(admin);
        self
    }

    /// Configure the logical decimal precision used by [`SacFixture::scale`].
    /// Defaults to [`DEFAULT_SAC_DECIMALS`] (`7`).
    pub fn decimals(mut self, decimals: u32) -> Self {
        self.decimals = decimals;
        self
    }

    /// Enable or disable `AUTH_REVOCABLE` on the SAC issuer (controls
    /// `set_authorized` / freeze). Defaults to `true`.
    pub fn revocable(mut self, enabled: bool) -> Self {
        self.revocable = enabled;
        self
    }

    /// Enable or disable `AUTH_CLAWBACK_ENABLED` on the SAC issuer (controls
    /// `clawback`). Defaults to `true`.
    pub fn clawback_enabled(mut self, enabled: bool) -> Self {
        self.clawback_enabled = enabled;
        self
    }

    /// Mint `amount` to `account` during [`Self::build`] and automatically add
    /// `account` to the fixture's tracked holder list.
    pub fn fund(mut self, account: Address, amount: i128) -> Self {
        self.initial_funds.push((account, amount));
        self
    }

    /// Add `account` to the tracked holder list for snapshots and conservation
    /// checks without minting an initial balance.
    pub fn track(mut self, account: Address) -> Self {
        self.tracked_holders.push(account);
        self
    }

    /// Register the Stellar Asset Contract on `env`, mint any configured initial
    /// balances, and return the ready-to-use [`SacFixture`].
    pub fn build(self) -> SacFixture {
        let admin = self.admin.unwrap_or_else(|| Address::generate(self.env));
        let contract = self.env.register_stellar_asset_contract_v2(admin.clone());
        let issuer = contract.issuer();
        if self.revocable {
            issuer.set_flag(IssuerFlags::RevocableFlag);
        }
        if self.clawback_enabled {
            issuer.set_flag(IssuerFlags::ClawbackEnabledFlag);
        }
        let address = contract.address();
        let name = self.name.unwrap_or_else(|| self.symbol.clone());

        let mut tracked = Vec::new();
        let admin_client = StellarAssetClient::new(self.env, &address);

        for (account, amount) in self.initial_funds {
            if amount > 0 {
                admin_client.mint(&account, &amount);
            }
            if !tracked.contains(&account) {
                tracked.push(account);
            }
        }

        for account in self.tracked_holders {
            if !tracked.contains(&account) {
                tracked.push(account);
            }
        }

        SacFixture {
            env: self.env.clone(),
            address,
            admin,
            symbol: self.symbol,
            name,
            decimals: self.decimals,
            tracked_holders: tracked,
        }
    }
}

/// Snapshot of every tracked holder's balance for one [`SacFixture`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SacBalanceSnapshot {
    /// Asset symbol at the time the snapshot was captured.
    pub symbol: String,
    /// Per-holder balances in tracked-holder order.
    pub balances: Vec<(Address, i128)>,
}

impl SacBalanceSnapshot {
    /// Look up the captured balance for `account`, if tracked.
    pub fn balance(&self, account: &Address) -> Option<i128> {
        self.balances
            .iter()
            .find(|(addr, _)| addr == account)
            .map(|(_, bal)| *bal)
    }

    /// Sum of all tracked holder balances in this snapshot.
    pub fn total(&self) -> i128 {
        self.balances.iter().map(|(_, bal)| *bal).sum()
    }

    /// Compute `(account, after - before)` deltas against a later snapshot.
    pub fn deltas_to(&self, after: &SacBalanceSnapshot) -> Vec<(Address, i128)> {
        self.balances
            .iter()
            .map(|(addr, pre)| {
                let post = after.balance(addr).unwrap_or(0);
                (addr.clone(), post - *pre)
            })
            .collect()
    }
}

/// Captures opening balances for all tracked holders of a [`SacFixture`] and
/// verifies closing balance deltas after a workflow runs.
#[derive(Clone)]
pub struct BalanceDeltaGuard {
    env: Env,
    token_address: Address,
    symbol: String,
    opening: Vec<(Address, i128)>,
}

impl BalanceDeltaGuard {
    /// Capture current balances for `holders` on `token_address`.
    pub fn capture(
        env: &Env,
        token_address: &Address,
        symbol: impl Into<String>,
        holders: &[Address],
    ) -> Self {
        let client = TokenClient::new(env, token_address);
        let opening = holders
            .iter()
            .map(|addr| (addr.clone(), client.balance(addr)))
            .collect();
        Self {
            env: env.clone(),
            token_address: token_address.clone(),
            symbol: symbol.into(),
            opening,
        }
    }

    /// Compute the observed balance delta (`closing - opening`) for `account`.
    pub fn delta(&self, account: &Address) -> i128 {
        let pre = self
            .opening
            .iter()
            .find(|(addr, _)| addr == account)
            .map(|(_, bal)| *bal)
            .unwrap_or(0);
        let post = TokenClient::new(&self.env, &self.token_address).balance(account);
        post - pre
    }

    /// Assert that `account`'s balance changed by exactly `expected_delta`.
    #[track_caller]
    pub fn assert_delta(&self, account: &Address, expected_delta: i128) {
        let actual = self.delta(account);
        assert_eq!(
            actual, expected_delta,
            "{} balance delta mismatch for {account:?}: expected {expected_delta:+}, observed {actual:+}",
            self.symbol
        );
    }

    /// Assert that the sum of balance deltas across all tracked holders equals
    /// `expected_net_supply_change` (`0` for pure transfers, `+minted - burned`
    /// when supply changed).
    #[track_caller]
    pub fn assert_net_delta(&self, expected_net_supply_change: i128) {
        let client = TokenClient::new(&self.env, &self.token_address);
        let net: i128 = self
            .opening
            .iter()
            .map(|(addr, pre)| client.balance(addr) - *pre)
            .sum();
        assert_eq!(
            net, expected_net_supply_change,
            "{} net balance delta mismatch across {} tracked holder(s): expected {expected_net_supply_change:+}, observed {net:+}",
            self.symbol,
            self.opening.len()
        );
    }
}

/// Test fixture wrapping a deployed Stellar Asset Contract (SEP-41) with
/// ergonomic admin, trustline authorization, clawback, and snapshot helpers.
#[derive(Clone)]
pub struct SacFixture {
    env: Env,
    address: Address,
    admin: Address,
    symbol: String,
    name: String,
    decimals: u32,
    tracked_holders: Vec<Address>,
}

impl SacFixture {
    /// Start building a new [`SacFixture`] on `env`.
    pub fn builder(env: &Env) -> SacFixtureBuilder<'_> {
        SacFixtureBuilder::new(env)
    }

    /// On-chain contract address of the deployed SAC.
    pub fn address(&self) -> &Address {
        &self.address
    }

    /// Administrator address configured for this SAC.
    pub fn admin(&self) -> &Address {
        &self.admin
    }

    /// Logical asset symbol (e.g. `"USDC"`).
    pub fn symbol(&self) -> &str {
        &self.symbol
    }

    /// Logical asset name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Configured decimal precision.
    pub fn decimals(&self) -> u32 {
        self.decimals
    }

    /// Convert whole asset units into smallest-unit stroops using [`Self::decimals`].
    pub fn scale(&self, whole_units: i128) -> i128 {
        whole_units * 10_i128.pow(self.decimals)
    }

    /// Typed SEP-41 [`TokenClient`] for this asset.
    pub fn token_client(&self) -> TokenClient<'_> {
        TokenClient::new(&self.env, &self.address)
    }

    /// Typed [`StellarAssetClient`] for admin operations (`mint`, `clawback`,
    /// `set_authorized`).
    pub fn admin_client(&self) -> StellarAssetClient<'_> {
        StellarAssetClient::new(&self.env, &self.address)
    }

    /// Mint `amount` to `to` (admin action).
    pub fn mint(&self, to: &Address, amount: i128) {
        self.admin_client().mint(to, &amount);
    }

    /// Burn `amount` from `from`.
    pub fn burn(&self, from: &Address, amount: i128) {
        self.token_client().burn(from, &amount);
    }

    /// Burn `amount` from `from` using `spender`'s allowance.
    pub fn burn_from(&self, spender: &Address, from: &Address, amount: i128) {
        self.token_client().burn_from(spender, from, &amount);
    }

    /// Claw back `amount` from `from` (admin action).
    pub fn clawback(&self, from: &Address, amount: i128) {
        self.admin_client().clawback(from, &amount);
    }

    /// Set whether `account`'s trustline is authorized (`true`) or frozen (`false`).
    pub fn set_authorized(&self, account: &Address, authorized: bool) {
        self.admin_client().set_authorized(account, &authorized);
    }

    /// Freeze `account`'s trustline (`set_authorized(account, false)`).
    pub fn freeze(&self, account: &Address) {
        self.set_authorized(account, false);
    }

    /// Unfreeze `account`'s trustline (`set_authorized(account, true)`).
    pub fn unfreeze(&self, account: &Address) {
        self.set_authorized(account, true);
    }

    /// Return whether `account`'s trustline is currently authorized.
    pub fn authorized(&self, account: &Address) -> bool {
        self.admin_client().authorized(account)
    }

    /// Current SEP-41 token balance of `account`.
    pub fn balance(&self, account: &Address) -> i128 {
        self.token_client().balance(account)
    }

    /// Current SEP-41 spending allowance granted by `from` to `spender`.
    pub fn allowance(&self, from: &Address, spender: &Address) -> i128 {
        self.token_client().allowance(from, spender)
    }

    /// Transfer `amount` from `from` to `to`.
    pub fn transfer(&self, from: &Address, to: &Address, amount: i128) {
        self.token_client().transfer(from, to, &amount);
    }

    /// Fallible transfer, useful for asserting frozen-account or insufficient-balance rejections.
    pub fn try_transfer(
        &self,
        from: &Address,
        to: &Address,
        amount: i128,
    ) -> Result<
        Result<(), soroban_sdk::ConversionError>,
        Result<soroban_sdk::Error, soroban_sdk::InvokeError>,
    > {
        self.token_client().try_transfer(from, to, &amount)
    }

    /// Approve `spender` to spend up to `amount` from `from` until `expiration_ledger`.
    pub fn approve(&self, from: &Address, spender: &Address, amount: i128, expiration_ledger: u32) {
        self.token_client()
            .approve(from, spender, &amount, &expiration_ledger);
    }

    /// Transfer `amount` from `from` to `to` using `spender`'s allowance.
    pub fn transfer_from(&self, spender: &Address, from: &Address, to: &Address, amount: i128) {
        self.token_client()
            .transfer_from(spender, from, to, &amount);
    }

    /// Fallible `transfer_from`, useful for testing allowance or freeze rejections.
    pub fn try_transfer_from(
        &self,
        spender: &Address,
        from: &Address,
        to: &Address,
        amount: i128,
    ) -> Result<
        Result<(), soroban_sdk::ConversionError>,
        Result<soroban_sdk::Error, soroban_sdk::InvokeError>,
    > {
        self.token_client()
            .try_transfer_from(spender, from, to, &amount)
    }

    /// Add `account` to the tracked holder set (no-op if already tracked).
    pub fn track_holder(&mut self, account: Address) {
        if !self.tracked_holders.contains(&account) {
            self.tracked_holders.push(account);
        }
    }

    /// Add multiple accounts to the tracked holder set.
    pub fn track_holders(&mut self, accounts: &[Address]) {
        for account in accounts {
            self.track_holder(account.clone());
        }
    }

    /// All holders currently tracked by this fixture.
    pub fn tracked_holders(&self) -> &[Address] {
        &self.tracked_holders
    }

    /// Capture balances for all tracked holders in one call.
    pub fn snapshot(&self) -> SacBalanceSnapshot {
        let balances = self
            .tracked_holders
            .iter()
            .map(|addr| (addr.clone(), self.balance(addr)))
            .collect();
        SacBalanceSnapshot {
            symbol: self.symbol.clone(),
            balances,
        }
    }

    /// Create a [`BalanceDeltaGuard`] capturing opening balances for all
    /// tracked holders.
    pub fn balance_delta_guard(&self) -> BalanceDeltaGuard {
        BalanceDeltaGuard::capture(
            &self.env,
            &self.address,
            self.symbol.clone(),
            &self.tracked_holders,
        )
    }

    /// Create a [`ConservationVerifier`] pre-configured with this SAC address
    /// and all tracked holders.
    pub fn conservation_verifier(&self) -> ConservationVerifier {
        let verifier = ConservationVerifier::new(&self.env, &self.address);
        verifier.track_accounts(&self.tracked_holders);
        verifier
    }
}

/// Multi-asset registry for managing several named Stellar Asset Contracts
/// (e.g. `USDC`, `XLM`, `EURC`) on a single [`Env`] or [`TestContext`].
pub struct SacRegistry {
    env: Env,
    default_admin: Address,
    assets: BTreeMap<String, SacFixture>,
}

impl SacRegistry {
    /// Create an empty registry on `env` with a generated default admin.
    pub fn new(env: &Env) -> Self {
        Self {
            env: env.clone(),
            default_admin: Address::generate(env),
            assets: BTreeMap::new(),
        }
    }

    /// Create an empty registry bound to `ctx.env` using `ctx.admin` as the
    /// default asset administrator.
    pub fn from_context(ctx: &TestContext) -> Self {
        Self {
            env: ctx.env.clone(),
            default_admin: ctx.admin.clone(),
            assets: BTreeMap::new(),
        }
    }

    /// Insert an already-built [`SacFixture`] under its symbol key.
    pub fn insert(&mut self, fixture: SacFixture) -> &SacFixture {
        let key = fixture.symbol().to_string();
        self.assets.insert(key.clone(), fixture);
        &self.assets[&key]
    }

    /// Register and fund a new named SAC using the registry's default admin.
    pub fn register_asset(
        &mut self,
        symbol: impl Into<String>,
        decimals: u32,
        initial_funds: &[(Address, i128)],
    ) -> &SacFixture {
        let symbol = symbol.into();
        let mut builder = SacFixture::builder(&self.env)
            .symbol(symbol.clone())
            .admin(self.default_admin.clone())
            .decimals(decimals);
        for (account, amount) in initial_funds {
            builder = builder.fund(account.clone(), *amount);
        }
        let fixture = builder.build();
        self.insert(fixture)
    }

    /// Look up a registered asset by symbol.
    pub fn get(&self, symbol: &str) -> Option<&SacFixture> {
        self.assets.get(symbol)
    }

    /// Mutably look up a registered asset by symbol.
    pub fn get_mut(&mut self, symbol: &str) -> Option<&mut SacFixture> {
        self.assets.get_mut(symbol)
    }

    /// Retrieve a registered asset by symbol, panicking with a diagnostic list
    /// of registered symbols if absent.
    #[track_caller]
    pub fn asset(&self, symbol: &str) -> &SacFixture {
        self.assets.get(symbol).unwrap_or_else(|| {
            let available: Vec<&str> = self.assets.keys().map(String::as_str).collect();
            panic!(
                "SAC asset \"{symbol}\" is not registered (registered assets: [{}])",
                available.join(", ")
            );
        })
    }

    /// Number of registered assets.
    pub fn len(&self) -> usize {
        self.assets.len()
    }

    /// Returns `true` if no assets are registered.
    pub fn is_empty(&self) -> bool {
        self.assets.is_empty()
    }

    /// Capture balance snapshots across every registered asset in one call.
    pub fn snapshot_all(&self) -> BTreeMap<String, SacBalanceSnapshot> {
        self.assets
            .iter()
            .map(|(sym, sac)| (sym.clone(), sac.snapshot()))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use crate::TestContextBuilder;

    #[test]
    fn multi_asset_registry_and_transfers() {
        let ctx = TestContextBuilder::new().with_users(2).build();
        let alice = ctx.user(0).clone();
        let bob = ctx.user(1).clone();

        let mut registry = ctx.sac_registry();
        registry.register_asset("USDC", 6, &[(alice.clone(), 50_000), (bob.clone(), 0)]);
        registry.register_asset("XLM", 7, &[(alice.clone(), 100_000), (bob.clone(), 25_000)]);
        registry.register_asset("EURC", 6, &[(bob.clone(), 10_000), (alice.clone(), 0)]);

        assert_eq!(registry.len(), 3);
        assert_eq!(registry.asset("USDC").scale(5), 5_000_000);
        assert_eq!(registry.asset("XLM").scale(2), 20_000_000);

        let before = registry.snapshot_all();
        assert_eq!(before["USDC"].total(), 50_000);
        assert_eq!(before["XLM"].total(), 125_000);
        assert_eq!(before["EURC"].total(), 10_000);

        registry.asset("USDC").transfer(&alice, &bob, 15_000);
        registry.asset("EURC").transfer(&bob, &alice, 4_000);

        let after = registry.snapshot_all();
        assert_eq!(after["USDC"].balance(&alice), Some(35_000));
        assert_eq!(after["USDC"].balance(&bob), Some(15_000));
        assert_eq!(after["EURC"].balance(&alice), Some(4_000));
        assert_eq!(after["EURC"].balance(&bob), Some(6_000));

        let deltas = before["USDC"].deltas_to(&after["USDC"]);
        assert_eq!(deltas, vec![(alice, -15_000), (bob, 15_000)]);
    }

    #[test]
    fn approve_transfer_from_and_burn() {
        let ctx = TestContextBuilder::new().with_users(3).build();
        let alice = ctx.user(0).clone();
        let bob = ctx.user(1).clone();
        let spender = ctx.user(2).clone();

        let usdc = ctx
            .register_sac("USDC")
            .fund(alice.clone(), 10_000)
            .track(bob.clone())
            .build();

        usdc.approve(&alice, &spender, 4_000, ctx.sequence() + 100);
        assert_eq!(usdc.allowance(&alice, &spender), 4_000);

        usdc.transfer_from(&spender, &alice, &bob, 3_000);
        assert_eq!(usdc.balance(&alice), 7_000);
        assert_eq!(usdc.balance(&bob), 3_000);
        assert_eq!(usdc.allowance(&alice, &spender), 1_000);

        usdc.burn(&bob, 1_000);
        assert_eq!(usdc.balance(&bob), 2_000);
    }

    #[test]
    fn clawback_enforcement_reduces_holder_balance() {
        let ctx = TestContextBuilder::new().with_users(1).build();
        let user = ctx.user(0).clone();

        let sac = ctx.register_sac("EURC").fund(user.clone(), 5_000).build();

        let verifier = sac.conservation_verifier();
        sac.clawback(&user, 2_000);
        verifier.record_burn(2_000);

        assert_eq!(sac.balance(&user), 3_000);
        verifier.assert_conserved();
    }

    #[test]
    fn frozen_account_rejects_transfers_until_unfrozen() {
        let ctx = TestContextBuilder::new().with_users(2).build();
        let alice = ctx.user(0).clone();
        let bob = ctx.user(1).clone();

        let sac = ctx
            .register_sac("USDC")
            .fund(alice.clone(), 10_000)
            .track(bob.clone())
            .build();

        assert!(sac.authorized(&alice));
        sac.freeze(&alice);
        assert!(!sac.authorized(&alice));

        // Transfer from a frozen account must fail.
        assert!(sac.try_transfer(&alice, &bob, 1_000).is_err());
        assert_eq!(sac.balance(&alice), 10_000);
        assert_eq!(sac.balance(&bob), 0);

        // Unfreezing restores transfer ability.
        sac.unfreeze(&alice);
        assert!(sac.authorized(&alice));
        sac.transfer(&alice, &bob, 1_000);
        assert_eq!(sac.balance(&alice), 9_000);
        assert_eq!(sac.balance(&bob), 1_000);
    }

    #[test]
    fn balance_delta_guard_and_conservation_verifier_integration() {
        let ctx = TestContextBuilder::new().with_users(2).build();
        let alice = ctx.user(0).clone();
        let bob = ctx.user(1).clone();

        let xlm = ctx
            .register_sac("XLM")
            .fund(alice.clone(), 20_000)
            .fund(bob.clone(), 5_000)
            .build();

        let guard = xlm.balance_delta_guard();
        let verifier = xlm.conservation_verifier();

        xlm.transfer(&alice, &bob, 7_500);
        xlm.mint(&bob, 2_500);
        verifier.record_mint(2_500);

        guard.assert_delta(&alice, -7_500);
        guard.assert_delta(&bob, 10_000);
        guard.assert_net_delta(2_500);
        verifier.assert_conserved();
    }
}
