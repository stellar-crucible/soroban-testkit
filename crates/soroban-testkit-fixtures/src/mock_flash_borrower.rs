//! Mock flash-loan borrower callback harness.
//!
//! [`MockFlashBorrower`] registers a minimal SEP-41 token, a flash-loan lender
//! with a reentrancy guard, and a borrower configured with one of five
//! behaviours: honest repayment, short repayment, no repayment, reentrant
//! callback, or panic in callback. Callback arguments are recorded for
//! post-call assertions.

use soroban_sdk::{contract, contracterror, contractimpl, symbol_short, Address, Env, Map, Symbol};

use crate::TestContext;

const ADMIN: Symbol = symbol_short!("admin");
const BALANCES: Symbol = symbol_short!("balances");
const ALLOWANCES: Symbol = symbol_short!("allows");
const TOKEN: Symbol = symbol_short!("token");
const FEE_BPS: Symbol = symbol_short!("fee_bps");
const LOCKED: Symbol = symbol_short!("locked");
const LENDER: Symbol = symbol_short!("lender");
const MODE: Symbol = symbol_short!("mode");
const SHORTFALL: Symbol = symbol_short!("shortfall");
const LAST_PRINCIPAL: Symbol = symbol_short!("principal");
const LAST_FEE: Symbol = symbol_short!("fee");
const LAST_TOKEN: Symbol = symbol_short!("lasttoken");
const CALLBACKS: Symbol = symbol_short!("callbacks");

/// Errors returned by the mock flash-loan contracts.
#[contracterror]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum FlashLoanError {
    InsufficientBalance = 1,
    InsufficientAllowance = 2,
    Reentrancy = 3,
    CallbackFailed = 4,
    NotRepaid = 5,
}

/// Behaviour mode for [`MockFlashBorrower`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BorrowerMode {
    HonestRepay,
    ShortRepay { shortfall: i128 },
    NoRepay,
    ReentrantCallback,
    PanicInCallback,
}

impl BorrowerMode {
    fn code(self) -> u32 {
        match self {
            BorrowerMode::HonestRepay => 0,
            BorrowerMode::ShortRepay { .. } => 1,
            BorrowerMode::NoRepay => 2,
            BorrowerMode::ReentrantCallback => 3,
            BorrowerMode::PanicInCallback => 4,
        }
    }

    fn shortfall(self) -> i128 {
        match self {
            BorrowerMode::ShortRepay { shortfall } => shortfall,
            _ => 0,
        }
    }
}

/// Minimal SEP-41 token used by the flash-loan fixture.
#[contract]
pub struct FlashToken;

fn token_balances(env: &Env) -> Map<Address, i128> {
    env.storage()
        .instance()
        .get(&BALANCES)
        .unwrap_or_else(|| Map::new(env))
}

fn token_allowances(env: &Env) -> Map<(Address, Address), i128> {
    env.storage()
        .instance()
        .get(&ALLOWANCES)
        .unwrap_or_else(|| Map::new(env))
}

#[contractimpl]
impl FlashToken {
    pub fn initialize(env: Env, admin: Address, holder: Address, supply: i128) {
        env.storage().instance().set(&ADMIN, &admin);
        let mut balances = Map::<Address, i128>::new(&env);
        balances.set(holder, supply);
        env.storage().instance().set(&BALANCES, &balances);
    }

    pub fn mint(env: Env, to: Address, amount: i128) {
        let admin: Address = env.storage().instance().get(&ADMIN).unwrap();
        admin.require_auth();
        let mut map = token_balances(&env);
        let current = map.get(to.clone()).unwrap_or(0);
        map.set(to, current + amount);
        env.storage().instance().set(&BALANCES, &map);
    }

    pub fn balance(env: Env, id: Address) -> i128 {
        token_balances(&env).get(id).unwrap_or(0)
    }

    pub fn allowance(env: Env, from: Address, spender: Address) -> i128 {
        token_allowances(&env).get((from, spender)).unwrap_or(0)
    }

    pub fn approve(
        env: Env,
        from: Address,
        spender: Address,
        amount: i128,
        _expiration_ledger: u32,
    ) -> Result<(), FlashLoanError> {
        from.require_auth();
        let mut map = token_allowances(&env);
        map.set((from, spender), amount);
        env.storage().instance().set(&ALLOWANCES, &map);
        Ok(())
    }

    pub fn transfer(
        env: Env,
        from: Address,
        to: Address,
        amount: i128,
    ) -> Result<(), FlashLoanError> {
        from.require_auth();
        let mut map = token_balances(&env);
        let from_balance = map.get(from.clone()).unwrap_or(0);
        if from_balance < amount {
            return Err(FlashLoanError::InsufficientBalance);
        }
        map.set(from, from_balance - amount);
        let to_balance = map.get(to.clone()).unwrap_or(0);
        map.set(to, to_balance + amount);
        env.storage().instance().set(&BALANCES, &map);
        Ok(())
    }

    pub fn transfer_from(
        env: Env,
        spender: Address,
        from: Address,
        to: Address,
        amount: i128,
    ) -> Result<(), FlashLoanError> {
        spender.require_auth();
        let mut allowances = token_allowances(&env);
        let allowed = allowances.get((from.clone(), spender.clone())).unwrap_or(0);
        if allowed < amount {
            return Err(FlashLoanError::InsufficientAllowance);
        }
        allowances.set((from.clone(), spender), allowed - amount);
        env.storage().instance().set(&ALLOWANCES, &allowances);
        let mut balances = token_balances(&env);
        let from_balance = balances.get(from.clone()).unwrap_or(0);
        if from_balance < amount {
            return Err(FlashLoanError::InsufficientBalance);
        }
        balances.set(from, from_balance - amount);
        let to_balance = balances.get(to.clone()).unwrap_or(0);
        balances.set(to, to_balance + amount);
        env.storage().instance().set(&BALANCES, &balances);
        Ok(())
    }
}

/// Mock flash-loan lender with a reentrancy lock.
#[contract]
pub struct MockFlashLender;

#[contractimpl]
impl MockFlashLender {
    pub fn initialize(env: Env, token: Address, fee_bps: u32) {
        env.storage().instance().set(&TOKEN, &token);
        env.storage().instance().set(&FEE_BPS, &fee_bps);
        env.storage().instance().set(&LOCKED, &false);
    }

    pub fn flash_loan(
        env: Env,
        borrower: Address,
        amount: i128,
        fee: i128,
    ) -> Result<(), FlashLoanError> {
        let locked: bool = env.storage().instance().get(&LOCKED).unwrap_or(false);
        if locked {
            return Err(FlashLoanError::Reentrancy);
        }
        env.storage().instance().set(&LOCKED, &true);
        let token: Address = env.storage().instance().get(&TOKEN).unwrap();
        let token_client = FlashTokenClient::new(&env, &token);
        let lender = env.current_contract_address();
        token_client.transfer(&lender, &borrower, &amount);

        let callback = MockFlashBorrowerContractClient::new(&env, &borrower)
            .try_on_flash_loan(&token, &amount, &fee);
        if !matches!(callback, Ok(Ok(()))) {
            env.storage().instance().set(&LOCKED, &false);
            return Err(FlashLoanError::CallbackFailed);
        }

        let repayment = amount + fee;
        let pulled = token_client.try_transfer_from(&lender, &borrower, &lender, &repayment);
        env.storage().instance().set(&LOCKED, &false);
        if !matches!(pulled, Ok(Ok(()))) {
            return Err(FlashLoanError::NotRepaid);
        }
        Ok(())
    }

    pub fn is_locked(env: Env) -> bool {
        env.storage().instance().get(&LOCKED).unwrap_or(false)
    }
}

/// Mock borrower contract driven by [`BorrowerMode`].
#[contract]
pub struct MockFlashBorrowerContract;

#[contractimpl]
impl MockFlashBorrowerContract {
    pub fn configure(env: Env, lender: Address, token: Address, mode: u32, shortfall: i128) {
        env.storage().instance().set(&LENDER, &lender);
        env.storage().instance().set(&TOKEN, &token);
        env.storage().instance().set(&MODE, &mode);
        env.storage().instance().set(&SHORTFALL, &shortfall);
        env.storage().instance().set(&LAST_PRINCIPAL, &0i128);
        env.storage().instance().set(&LAST_FEE, &0i128);
        env.storage().instance().set(&CALLBACKS, &0u32);
    }

    pub fn on_flash_loan(
        env: Env,
        token: Address,
        amount: i128,
        fee: i128,
    ) -> Result<(), FlashLoanError> {
        let callbacks: u32 = env.storage().instance().get(&CALLBACKS).unwrap_or(0);
        env.storage().instance().set(&CALLBACKS, &(callbacks + 1));
        env.storage().instance().set(&LAST_PRINCIPAL, &amount);
        env.storage().instance().set(&LAST_FEE, &fee);
        env.storage().instance().set(&LAST_TOKEN, &token);

        let mode: u32 = env.storage().instance().get(&MODE).unwrap_or(0);
        let shortfall: i128 = env.storage().instance().get(&SHORTFALL).unwrap_or(0);
        let lender: Address = env.storage().instance().get(&LENDER).unwrap();
        let borrower = env.current_contract_address();
        let token_client = FlashTokenClient::new(&env, &token);

        match mode {
            0 => {
                token_client.approve(&borrower, &lender, &(amount + fee), &0);
                Ok(())
            }
            1 => {
                let approved = (amount + fee - shortfall).max(0);
                token_client.approve(&borrower, &lender, &approved, &0);
                Ok(())
            }
            2 => {
                token_client.approve(&borrower, &lender, &0, &0);
                Ok(())
            }
            3 => {
                token_client.approve(&borrower, &lender, &(amount + fee), &0);
                let reentrant = MockFlashLenderClient::new(&env, &lender)
                    .try_flash_loan(&borrower, &amount, &fee);
                match reentrant {
                    Err(Ok(FlashLoanError::Reentrancy)) => Err(FlashLoanError::Reentrancy),
                    _ => Err(FlashLoanError::CallbackFailed),
                }
            }
            _ => panic!("mock flash borrower panicking in callback"),
        }
    }

    pub fn last_principal(env: Env) -> i128 {
        env.storage().instance().get(&LAST_PRINCIPAL).unwrap_or(0)
    }

    pub fn last_fee(env: Env) -> i128 {
        env.storage().instance().get(&LAST_FEE).unwrap_or(0)
    }

    pub fn last_token(env: Env) -> Option<Address> {
        env.storage().instance().get(&LAST_TOKEN)
    }

    pub fn callback_count(env: Env) -> u32 {
        env.storage().instance().get(&CALLBACKS).unwrap_or(0)
    }
}

/// Recorded callback arguments.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallbackRecord {
    pub token: Option<Address>,
    pub principal: i128,
    pub fee: i128,
    pub callback_count: u32,
}

/// One-call helper registering a token, lender and configured borrower.
pub struct MockFlashBorrower {
    pub env: Env,
    pub token: Address,
    pub lender: Address,
    pub borrower: Address,
    pub mode: BorrowerMode,
}

impl MockFlashBorrower {
    /// Registers token, lender and borrower on `ctx` and configures `mode`.
    pub fn register(ctx: &TestContext, mode: BorrowerMode) -> Self {
        let env = ctx.env.clone();
        env.mock_all_auths();
        let admin = ctx.admin.clone();
        let token = env.register(FlashToken, ());
        let lender = env.register(MockFlashLender, ());
        let borrower = env.register(MockFlashBorrowerContract, ());

        FlashTokenClient::new(&env, &token).initialize(&admin, &lender, &1_000_000);
        FlashTokenClient::new(&env, &token).mint(&borrower, &10_000);
        MockFlashLenderClient::new(&env, &lender).initialize(&token, &100);
        MockFlashBorrowerContractClient::new(&env, &borrower).configure(
            &lender,
            &token,
            &mode.code(),
            &mode.shortfall(),
        );

        Self {
            env,
            token,
            lender,
            borrower,
            mode,
        }
    }

    pub fn flash_loan(&self, amount: i128, fee: i128) -> Result<(), FlashLoanError> {
        match MockFlashLenderClient::new(&self.env, &self.lender).try_flash_loan(
            &self.borrower,
            &amount,
            &fee,
        ) {
            Ok(Ok(())) => Ok(()),
            Err(Ok(error)) => Err(error),
            _ => Err(FlashLoanError::CallbackFailed),
        }
    }

    pub fn callback_record(&self) -> CallbackRecord {
        let client = MockFlashBorrowerContractClient::new(&self.env, &self.borrower);
        CallbackRecord {
            token: client.last_token(),
            principal: client.last_principal(),
            fee: client.last_fee(),
            callback_count: client.callback_count(),
        }
    }

    pub fn lender_balance(&self) -> i128 {
        FlashTokenClient::new(&self.env, &self.token).balance(&self.lender)
    }

    pub fn borrower_balance(&self) -> i128 {
        FlashTokenClient::new(&self.env, &self.token).balance(&self.borrower)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::builder::TestContextBuilder;

    fn context() -> TestContext {
        TestContextBuilder::new().with_users(1).build()
    }

    #[test]
    fn honest_repayment_passes_and_records_callback() {
        let ctx = context();
        let fixture = MockFlashBorrower::register(&ctx, BorrowerMode::HonestRepay);
        fixture.flash_loan(10_000, 100).unwrap();
        let record = fixture.callback_record();
        assert_eq!(record.principal, 10_000);
        assert_eq!(record.fee, 100);
        assert_eq!(record.token, Some(fixture.token.clone()));
        assert_eq!(record.callback_count, 1);
        assert_eq!(fixture.lender_balance(), 1_000_100);
        assert_eq!(fixture.borrower_balance(), 9_900);
    }

    #[test]
    fn short_and_no_repay_fail_as_expected() {
        let ctx = context();
        let short = MockFlashBorrower::register(&ctx, BorrowerMode::ShortRepay { shortfall: 1 });
        assert_eq!(
            short.flash_loan(10_000, 100),
            Err(FlashLoanError::NotRepaid)
        );
        // Failed transactions roll back callback storage, so the record is empty.
        assert_eq!(short.callback_record().callback_count, 0);

        let no_repay = MockFlashBorrower::register(&ctx, BorrowerMode::NoRepay);
        assert_eq!(
            no_repay.flash_loan(10_000, 100),
            Err(FlashLoanError::NotRepaid)
        );
    }

    #[test]
    fn reentrant_and_panicking_borrowers_fail() {
        let ctx = context();
        let reentrant = MockFlashBorrower::register(&ctx, BorrowerMode::ReentrantCallback);
        assert_eq!(
            reentrant.flash_loan(10_000, 100),
            Err(FlashLoanError::CallbackFailed)
        );
        assert!(!MockFlashLenderClient::new(&reentrant.env, &reentrant.lender).is_locked());

        let panicking = MockFlashBorrower::register(&ctx, BorrowerMode::PanicInCallback);
        assert_eq!(
            panicking.flash_loan(10_000, 100),
            Err(FlashLoanError::CallbackFailed)
        );
        assert!(!MockFlashLenderClient::new(&panicking.env, &panicking.lender).is_locked());
    }
}
