//! Mock SEP-41 fee-on-transfer, rebasing, revert-on-zero and capped-approval
//! token fixtures.
//!
//! [`WeirdTokenSuite`] registers all four non-standard token variants on a
//! [`TestContext`] with initial balances and exposes a reusable
//! [`run_weird_token_compatibility_matrix`] helper that checks each variant's
//! edge-case accounting.

use soroban_sdk::{contract, contracterror, contractimpl, symbol_short, Address, Env, Map, Symbol};

use crate::TestContext;

const ADMIN: Symbol = symbol_short!("admin");
const FEE_BPS: Symbol = symbol_short!("fee_bps");
const BALANCES: Symbol = symbol_short!("balances");
const ALLOWANCES: Symbol = symbol_short!("allows");
const TOTAL_SUPPLY: Symbol = symbol_short!("supply");
const INDEX: Symbol = symbol_short!("index");
const SHARES: Symbol = symbol_short!("shares");
const TOTAL_SHARES: Symbol = symbol_short!("tshares");
const CAP: Symbol = symbol_short!("cap");
const ALLOW_AMOUNT: Symbol = symbol_short!("aamount");
const ALLOW_EXPIRY: Symbol = symbol_short!("aexpiry");

/// Errors shared by the weird-token fixtures.
#[contracterror]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum WeirdTokenError {
    ZeroAmount = 1,
    InsufficientBalance = 2,
    InsufficientAllowance = 3,
    ApprovalCapExceeded = 4,
    ExpiredAllowance = 5,
    Unauthorized = 6,
}

fn balances(env: &Env) -> Map<Address, i128> {
    env.storage()
        .instance()
        .get(&BALANCES)
        .unwrap_or_else(|| Map::new(env))
}

fn set_balances(env: &Env, map: &Map<Address, i128>) {
    env.storage().instance().set(&BALANCES, map);
}

fn allowances(env: &Env) -> Map<(Address, Address), i128> {
    env.storage()
        .instance()
        .get(&ALLOWANCES)
        .unwrap_or_else(|| Map::new(env))
}

fn set_allowances(env: &Env, map: &Map<(Address, Address), i128>) {
    env.storage().instance().set(&ALLOWANCES, map);
}

fn balance_of(env: &Env, id: &Address) -> i128 {
    balances(env).get(id.clone()).unwrap_or(0)
}

fn set_balance(env: &Env, id: &Address, amount: i128) {
    let mut map = balances(env);
    map.set(id.clone(), amount);
    set_balances(env, &map);
}

fn allowance_of(env: &Env, from: &Address, spender: &Address) -> i128 {
    allowances(env)
        .get((from.clone(), spender.clone()))
        .unwrap_or(0)
}

fn set_allowance(env: &Env, from: &Address, spender: &Address, amount: i128) {
    let mut map = allowances(env);
    map.set((from.clone(), spender.clone()), amount);
    set_allowances(env, &map);
}

// ---------------------------------------------------------------------------
// FeeOnTransferToken
// ---------------------------------------------------------------------------

#[contract]
pub struct FeeOnTransferToken;

#[contractimpl]
impl FeeOnTransferToken {
    pub fn initialize(env: Env, admin: Address, holder: Address, supply: i128) {
        env.storage().instance().set(&ADMIN, &admin);
        env.storage().instance().set(&FEE_BPS, &0u32);
        env.storage().instance().set(&TOTAL_SUPPLY, &supply);
        set_balance(&env, &holder, supply);
    }

    pub fn configure_fee(env: Env, fee_bps: u32) -> Result<(), WeirdTokenError> {
        let admin: Address = env.storage().instance().get(&ADMIN).unwrap();
        admin.require_auth();
        if fee_bps > 10_000 {
            return Err(WeirdTokenError::Unauthorized);
        }
        env.storage().instance().set(&FEE_BPS, &fee_bps);
        Ok(())
    }

    pub fn fee_bps(env: Env) -> u32 {
        env.storage().instance().get(&FEE_BPS).unwrap_or(0)
    }

    pub fn balance(env: Env, id: Address) -> i128 {
        balance_of(&env, &id)
    }

    pub fn total_supply(env: Env) -> i128 {
        env.storage().instance().get(&TOTAL_SUPPLY).unwrap_or(0)
    }

    pub fn allowance(env: Env, from: Address, spender: Address) -> i128 {
        allowance_of(&env, &from, &spender)
    }

    pub fn approve(
        env: Env,
        from: Address,
        spender: Address,
        amount: i128,
        _expiration_ledger: u32,
    ) -> Result<(), WeirdTokenError> {
        from.require_auth();
        set_allowance(&env, &from, &spender, amount);
        Ok(())
    }

    fn move_funds(
        env: &Env,
        from: &Address,
        to: &Address,
        amount: i128,
    ) -> Result<(), WeirdTokenError> {
        let from_balance = balance_of(env, from);
        if from_balance < amount {
            return Err(WeirdTokenError::InsufficientBalance);
        }
        let fee_bps: u32 = env.storage().instance().get(&FEE_BPS).unwrap_or(0);
        let fee = amount * i128::from(fee_bps) / 10_000;
        let net = amount - fee;
        set_balance(env, from, from_balance - amount);
        set_balance(env, to, balance_of(env, to) + net);
        let supply: i128 = env.storage().instance().get(&TOTAL_SUPPLY).unwrap_or(0);
        env.storage().instance().set(&TOTAL_SUPPLY, &(supply - fee));
        Ok(())
    }

    pub fn transfer(
        env: Env,
        from: Address,
        to: Address,
        amount: i128,
    ) -> Result<(), WeirdTokenError> {
        from.require_auth();
        Self::move_funds(&env, &from, &to, amount)
    }

    pub fn transfer_from(
        env: Env,
        spender: Address,
        from: Address,
        to: Address,
        amount: i128,
    ) -> Result<(), WeirdTokenError> {
        spender.require_auth();
        let allowed = allowance_of(&env, &from, &spender);
        if allowed < amount {
            return Err(WeirdTokenError::InsufficientAllowance);
        }
        set_allowance(&env, &from, &spender, allowed - amount);
        Self::move_funds(&env, &from, &to, amount)
    }
}

// ---------------------------------------------------------------------------
// RebasingToken
// ---------------------------------------------------------------------------

#[contract]
pub struct RebasingToken;

#[contractimpl]
impl RebasingToken {
    pub fn initialize(env: Env, admin: Address, holder: Address, supply: i128) {
        env.storage().instance().set(&ADMIN, &admin);
        env.storage().instance().set(&INDEX, &10_000i128);
        env.storage().instance().set(&TOTAL_SHARES, &supply);
        let mut map = Map::<Address, i128>::new(&env);
        map.set(holder, supply);
        env.storage().instance().set(&SHARES, &map);
    }

    fn index(env: &Env) -> i128 {
        env.storage().instance().get(&INDEX).unwrap_or(10_000)
    }

    fn shares_map(env: &Env) -> Map<Address, i128> {
        env.storage()
            .instance()
            .get(&SHARES)
            .unwrap_or_else(|| Map::new(env))
    }

    fn shares_of(env: &Env, id: &Address) -> i128 {
        Self::shares_map(env).get(id.clone()).unwrap_or(0)
    }

    fn set_shares(env: &Env, id: &Address, shares: i128) {
        let mut map = Self::shares_map(env);
        map.set(id.clone(), shares);
        env.storage().instance().set(&SHARES, &map);
    }

    pub fn rebase(env: Env, multiplier_bps: i128) -> Result<(), WeirdTokenError> {
        let admin: Address = env.storage().instance().get(&ADMIN).unwrap();
        admin.require_auth();
        if multiplier_bps <= 0 {
            return Err(WeirdTokenError::Unauthorized);
        }
        let next = Self::index(&env) * multiplier_bps / 10_000;
        env.storage().instance().set(&INDEX, &next);
        Ok(())
    }

    pub fn balance(env: Env, id: Address) -> i128 {
        Self::shares_of(&env, &id) * Self::index(&env) / 10_000
    }

    pub fn total_supply(env: Env) -> i128 {
        let shares: i128 = env.storage().instance().get(&TOTAL_SHARES).unwrap_or(0);
        shares * Self::index(&env) / 10_000
    }

    pub fn allowance(env: Env, from: Address, spender: Address) -> i128 {
        allowance_of(&env, &from, &spender)
    }

    pub fn approve(
        env: Env,
        from: Address,
        spender: Address,
        amount: i128,
        _expiration_ledger: u32,
    ) -> Result<(), WeirdTokenError> {
        from.require_auth();
        set_allowance(&env, &from, &spender, amount);
        Ok(())
    }

    fn shares_for_amount(env: &Env, amount: i128) -> i128 {
        let index = Self::index(env);
        let shares = amount * 10_000 / index;
        if shares == 0 && amount > 0 {
            1
        } else {
            shares
        }
    }

    fn move_shares(
        env: &Env,
        from: &Address,
        to: &Address,
        amount: i128,
    ) -> Result<(), WeirdTokenError> {
        let shares = Self::shares_for_amount(env, amount);
        let from_shares = Self::shares_of(env, from);
        if from_shares < shares {
            return Err(WeirdTokenError::InsufficientBalance);
        }
        Self::set_shares(env, from, from_shares - shares);
        Self::set_shares(env, to, Self::shares_of(env, to) + shares);
        Ok(())
    }

    pub fn transfer(
        env: Env,
        from: Address,
        to: Address,
        amount: i128,
    ) -> Result<(), WeirdTokenError> {
        from.require_auth();
        Self::move_shares(&env, &from, &to, amount)
    }

    pub fn transfer_from(
        env: Env,
        spender: Address,
        from: Address,
        to: Address,
        amount: i128,
    ) -> Result<(), WeirdTokenError> {
        spender.require_auth();
        let allowed = allowance_of(&env, &from, &spender);
        if allowed < amount {
            return Err(WeirdTokenError::InsufficientAllowance);
        }
        set_allowance(&env, &from, &spender, allowed - amount);
        Self::move_shares(&env, &from, &to, amount)
    }
}

// ---------------------------------------------------------------------------
// RevertOnZeroToken
// ---------------------------------------------------------------------------

#[contract]
pub struct RevertOnZeroToken;

#[contractimpl]
impl RevertOnZeroToken {
    pub fn initialize(env: Env, admin: Address, holder: Address, supply: i128) {
        env.storage().instance().set(&ADMIN, &admin);
        env.storage().instance().set(&TOTAL_SUPPLY, &supply);
        set_balance(&env, &holder, supply);
    }

    pub fn balance(env: Env, id: Address) -> i128 {
        balance_of(&env, &id)
    }

    pub fn total_supply(env: Env) -> i128 {
        env.storage().instance().get(&TOTAL_SUPPLY).unwrap_or(0)
    }

    pub fn allowance(env: Env, from: Address, spender: Address) -> i128 {
        allowance_of(&env, &from, &spender)
    }

    pub fn approve(
        env: Env,
        from: Address,
        spender: Address,
        amount: i128,
        _expiration_ledger: u32,
    ) -> Result<(), WeirdTokenError> {
        from.require_auth();
        set_allowance(&env, &from, &spender, amount);
        Ok(())
    }

    pub fn transfer(
        env: Env,
        from: Address,
        to: Address,
        amount: i128,
    ) -> Result<(), WeirdTokenError> {
        from.require_auth();
        if amount == 0 {
            return Err(WeirdTokenError::ZeroAmount);
        }
        let from_balance = balance_of(&env, &from);
        if from_balance < amount {
            return Err(WeirdTokenError::InsufficientBalance);
        }
        set_balance(&env, &from, from_balance - amount);
        set_balance(&env, &to, balance_of(&env, &to) + amount);
        Ok(())
    }

    pub fn transfer_from(
        env: Env,
        spender: Address,
        from: Address,
        to: Address,
        amount: i128,
    ) -> Result<(), WeirdTokenError> {
        spender.require_auth();
        if amount == 0 {
            return Err(WeirdTokenError::ZeroAmount);
        }
        let allowed = allowance_of(&env, &from, &spender);
        if allowed < amount {
            return Err(WeirdTokenError::InsufficientAllowance);
        }
        set_allowance(&env, &from, &spender, allowed - amount);
        let from_balance = balance_of(&env, &from);
        if from_balance < amount {
            return Err(WeirdTokenError::InsufficientBalance);
        }
        set_balance(&env, &from, from_balance - amount);
        set_balance(&env, &to, balance_of(&env, &to) + amount);
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// CappedApprovalToken
// ---------------------------------------------------------------------------

#[contract]
pub struct CappedApprovalToken;

#[contractimpl]
impl CappedApprovalToken {
    pub fn initialize(env: Env, admin: Address, holder: Address, supply: i128) {
        env.storage().instance().set(&ADMIN, &admin);
        env.storage().instance().set(&CAP, &1_000i128);
        env.storage().instance().set(&TOTAL_SUPPLY, &supply);
        set_balance(&env, &holder, supply);
    }

    pub fn configure_cap(env: Env, cap: i128) -> Result<(), WeirdTokenError> {
        let admin: Address = env.storage().instance().get(&ADMIN).unwrap();
        admin.require_auth();
        if cap < 0 {
            return Err(WeirdTokenError::Unauthorized);
        }
        env.storage().instance().set(&CAP, &cap);
        Ok(())
    }

    pub fn approval_cap(env: Env) -> i128 {
        env.storage().instance().get(&CAP).unwrap_or(0)
    }

    pub fn balance(env: Env, id: Address) -> i128 {
        balance_of(&env, &id)
    }

    pub fn total_supply(env: Env) -> i128 {
        env.storage().instance().get(&TOTAL_SUPPLY).unwrap_or(0)
    }

    pub fn allowance(env: Env, from: Address, spender: Address) -> i128 {
        let expiry: u32 = env.storage().instance().get(&ALLOW_EXPIRY).unwrap_or(0);
        if expiry != 0 && expiry < env.ledger().sequence() {
            return 0;
        }
        allowance_of(&env, &from, &spender)
    }

    pub fn approve(
        env: Env,
        from: Address,
        spender: Address,
        amount: i128,
        expiration_ledger: u32,
    ) -> Result<(), WeirdTokenError> {
        from.require_auth();
        let cap: i128 = env.storage().instance().get(&CAP).unwrap_or(0);
        if amount > cap {
            return Err(WeirdTokenError::ApprovalCapExceeded);
        }
        if expiration_ledger != 0 && expiration_ledger < env.ledger().sequence() {
            return Err(WeirdTokenError::ExpiredAllowance);
        }
        set_allowance(&env, &from, &spender, amount);
        env.storage()
            .instance()
            .set(&ALLOW_EXPIRY, &expiration_ledger);
        Ok(())
    }

    pub fn transfer(
        env: Env,
        from: Address,
        to: Address,
        amount: i128,
    ) -> Result<(), WeirdTokenError> {
        from.require_auth();
        let from_balance = balance_of(&env, &from);
        if from_balance < amount {
            return Err(WeirdTokenError::InsufficientBalance);
        }
        set_balance(&env, &from, from_balance - amount);
        set_balance(&env, &to, balance_of(&env, &to) + amount);
        Ok(())
    }

    pub fn transfer_from(
        env: Env,
        spender: Address,
        from: Address,
        to: Address,
        amount: i128,
    ) -> Result<(), WeirdTokenError> {
        spender.require_auth();
        let allowed = Self::allowance(env.clone(), from.clone(), spender.clone());
        if allowed < amount {
            return Err(WeirdTokenError::InsufficientAllowance);
        }
        set_allowance(&env, &from, &spender, allowed - amount);
        let from_balance = balance_of(&env, &from);
        if from_balance < amount {
            return Err(WeirdTokenError::InsufficientBalance);
        }
        set_balance(&env, &from, from_balance - amount);
        set_balance(&env, &to, balance_of(&env, &to) + amount);
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Suite and compatibility matrix
// ---------------------------------------------------------------------------

/// Addresses of all four weird-token variants registered on one context.
pub struct WeirdTokenSuite {
    pub env: Env,
    pub admin: Address,
    pub holder: Address,
    pub fee: Address,
    pub rebasing: Address,
    pub revert_zero: Address,
    pub capped: Address,
}

impl WeirdTokenSuite {
    /// Registers all four variants with `initial_supply` held by `ctx.user(0)`.
    pub fn register(ctx: &TestContext) -> Self {
        let env = ctx.env.clone();
        let admin = ctx.admin.clone();
        let holder = ctx.user(0).clone();
        let supply = 1_000_000i128;

        let fee = env.register(FeeOnTransferToken, ());
        FeeOnTransferTokenClient::new(&env, &fee).initialize(&admin, &holder, &supply);

        let rebasing = env.register(RebasingToken, ());
        RebasingTokenClient::new(&env, &rebasing).initialize(&admin, &holder, &supply);

        let revert_zero = env.register(RevertOnZeroToken, ());
        RevertOnZeroTokenClient::new(&env, &revert_zero).initialize(&admin, &holder, &supply);

        let capped = env.register(CappedApprovalToken, ());
        CappedApprovalTokenClient::new(&env, &capped).initialize(&admin, &holder, &supply);

        Self {
            env,
            admin,
            holder,
            fee,
            rebasing,
            revert_zero,
            capped,
        }
    }
}

/// One row of the weird-token compatibility matrix.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompatibilityRow {
    pub variant: &'static str,
    pub check: &'static str,
    pub passed: bool,
    pub detail: String,
}

/// Result of running the compatibility matrix.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompatibilityReport {
    pub rows: Vec<CompatibilityRow>,
}

impl CompatibilityReport {
    pub fn passed(&self) -> bool {
        self.rows.iter().all(|row| row.passed)
    }

    pub fn render(&self) -> String {
        let mut out = String::new();
        for row in &self.rows {
            out.push_str(&format!(
                "[{}] {} / {}: {}\n",
                if row.passed { "PASS" } else { "FAIL" },
                row.variant,
                row.check,
                row.detail
            ));
        }
        out
    }

    #[track_caller]
    pub fn assert_pass(&self) {
        assert!(
            self.passed(),
            "weird-token matrix failed:\n{}",
            self.render()
        );
    }
}

/// Runs the standard compatibility checks for all four weird-token variants.
pub fn run_weird_token_compatibility_matrix(ctx: &TestContext) -> CompatibilityReport {
    let suite = WeirdTokenSuite::register(ctx);
    let recipient = ctx.user(1).clone();
    let mut rows = Vec::new();

    // Fee-on-transfer: 100 bps fee on a 10_000 transfer leaves 9_900.
    let fee_client = FeeOnTransferTokenClient::new(&suite.env, &suite.fee);
    fee_client.configure_fee(&100);
    let fee_result = fee_client.try_transfer(&suite.holder, &recipient, &10_000);
    let fee_ok = fee_result.is_ok()
        && fee_client.balance(&recipient) == 9_900
        && fee_client.total_supply() == 1_000_000 - 100;
    rows.push(CompatibilityRow {
        variant: "FeeOnTransferToken",
        check: "100 bps fee deducted and burned",
        passed: fee_ok,
        detail: format!(
            "recipient balance {}, total supply {}",
            fee_client.balance(&recipient),
            fee_client.total_supply()
        ),
    });

    // Rebasing: a 2x rebase doubles the holder's balance.
    let rebase_client = RebasingTokenClient::new(&suite.env, &suite.rebasing);
    let before = rebase_client.balance(&suite.holder);
    rebase_client.rebase(&20_000);
    let after = rebase_client.balance(&suite.holder);
    rows.push(CompatibilityRow {
        variant: "RebasingToken",
        check: "2x rebase doubles balances",
        passed: after == before * 2,
        detail: format!("balance {before} -> {after}"),
    });

    // Revert-on-zero: a zero transfer returns ZeroAmount.
    let zero_client = RevertOnZeroTokenClient::new(&suite.env, &suite.revert_zero);
    let zero_result = zero_client.try_transfer(&suite.holder, &recipient, &0);
    let zero_rejected = matches!(zero_result, Err(Ok(WeirdTokenError::ZeroAmount)));
    rows.push(CompatibilityRow {
        variant: "RevertOnZeroToken",
        check: "zero transfer reverts",
        passed: zero_rejected,
        detail: format!("{zero_result:?}"),
    });

    // Capped approval: over-cap approval fails, within-cap approval transfers.
    let capped_client = CappedApprovalTokenClient::new(&suite.env, &suite.capped);
    let over_cap = capped_client.try_approve(&suite.holder, &recipient, &5_000, &0);
    let over_cap_rejected = matches!(over_cap, Err(Ok(WeirdTokenError::ApprovalCapExceeded)));
    let within_cap = capped_client.try_approve(&suite.holder, &recipient, &500, &0);
    let transfer_ok = within_cap.is_ok()
        && capped_client
            .try_transfer_from(&recipient, &suite.holder, &recipient, &200)
            .is_ok()
        && capped_client.balance(&recipient) == 200
        && capped_client.allowance(&suite.holder, &recipient) == 300;
    rows.push(CompatibilityRow {
        variant: "CappedApprovalToken",
        check: "approval cap enforced and allowance decremented",
        passed: over_cap_rejected && transfer_ok,
        detail: format!("over-cap rejected: {over_cap_rejected}, transfer ok: {transfer_ok}"),
    });

    CompatibilityReport { rows }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::builder::TestContextBuilder;
    use soroban_sdk::testutils::Ledger as _;

    fn context() -> TestContext {
        TestContextBuilder::new().with_users(2).build()
    }

    #[test]
    fn compatibility_matrix_passes_for_all_four_variants() {
        let ctx = context();
        let report = run_weird_token_compatibility_matrix(&ctx);
        report.assert_pass();
        assert_eq!(report.rows.len(), 4);
        assert!(report.render().contains("FeeOnTransferToken"));
    }

    #[test]
    fn fee_on_transfer_accounting_and_allowance() {
        let ctx = context();
        let suite = WeirdTokenSuite::register(&ctx);
        let recipient = ctx.user(1).clone();
        let client = FeeOnTransferTokenClient::new(&suite.env, &suite.fee);
        client.configure_fee(&250);
        client.approve(&suite.holder, &recipient, &5_000, &0);
        client.transfer_from(&recipient, &suite.holder, &recipient, &4_000);
        assert_eq!(client.balance(&recipient), 3_900);
        assert_eq!(client.allowance(&suite.holder, &recipient), 1_000);
        assert_eq!(client.total_supply(), 1_000_000 - 100);
    }

    #[test]
    fn rebasing_transfers_and_rebases() {
        let ctx = context();
        let suite = WeirdTokenSuite::register(&ctx);
        let recipient = ctx.user(1).clone();
        let client = RebasingTokenClient::new(&suite.env, &suite.rebasing);
        client.transfer(&suite.holder, &recipient, &100_000);
        assert_eq!(client.balance(&recipient), 100_000);
        client.rebase(&15_000);
        assert_eq!(client.balance(&recipient), 150_000);
        assert_eq!(client.total_supply(), 1_500_000);
    }

    #[test]
    fn revert_on_zero_rejects_zero_and_allows_nonzero() {
        let ctx = context();
        let suite = WeirdTokenSuite::register(&ctx);
        let recipient = ctx.user(1).clone();
        let client = RevertOnZeroTokenClient::new(&suite.env, &suite.revert_zero);
        assert!(matches!(
            client.try_transfer(&suite.holder, &recipient, &0),
            Err(Ok(WeirdTokenError::ZeroAmount))
        ));
        client.transfer(&suite.holder, &recipient, &50);
        assert_eq!(client.balance(&recipient), 50);
    }

    #[test]
    fn capped_approval_enforces_cap_and_expiry() {
        let ctx = context();
        let suite = WeirdTokenSuite::register(&ctx);
        let recipient = ctx.user(1).clone();
        let client = CappedApprovalTokenClient::new(&suite.env, &suite.capped);
        assert!(matches!(
            client.try_approve(&suite.holder, &recipient, &2_000, &0),
            Err(Ok(WeirdTokenError::ApprovalCapExceeded))
        ));
        client.configure_cap(&5_000);
        client.approve(&suite.holder, &recipient, &2_000, &0);
        assert_eq!(client.allowance(&suite.holder, &recipient), 2_000);
        client.approve(&suite.holder, &recipient, &2_000, &1);
        ctx.env.ledger().set_sequence_number(5);
        assert_eq!(client.allowance(&suite.holder, &recipient), 0);
    }
}
