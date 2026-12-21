//! Decentralized parimutuel wagering pool with cutoff enforcement, rake, and refund fallback.
#![no_std]
#![allow(deprecated)]

use soroban_sdk::{
    contract, contracterror, contractimpl, contracttype, panic_with_error, symbol_short, token,
    Address, Env,
};

const BPS_DENOMINATOR: i128 = 10_000;

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum PoolError {
    /// The contract has already been initialized.
    AlreadyInitialized = 1,
    /// The contract has not been initialized.
    NotInitialized = 2,
    /// The caller is not authorized for this operation.
    Unauthorized = 3,
    /// One or more pool or wager parameters are invalid.
    InvalidParameters = 4,
    /// A pool with this ID already exists.
    PoolExists = 5,
    /// No pool exists with this ID.
    PoolNotFound = 6,
    /// The outcome index is out of bounds for this pool.
    InvalidOutcome = 7,
    /// Betting is closed after the pool cutoff ledger.
    BettingClosed = 8,
    /// The pool cannot be finalized before the cutoff ledger has passed.
    CutoffNotReached = 9,
    /// The pool has already been finalized.
    AlreadyFinalized = 10,
    /// The pool has not been finalized yet.
    NotFinalized = 11,
    /// The bettor has no winning stake or refundable balance to claim.
    NothingToClaim = 12,
    /// The bettor has already claimed from this pool.
    AlreadyClaimed = 13,
    /// An arithmetic operation overflowed.
    Arithmetic = 14,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Pool {
    /// Unique pool identifier.
    pub pool_id: u32,
    /// Number of mutually exclusive outcomes (`0..num_outcomes`).
    pub num_outcomes: u32,
    /// Last ledger sequence on which wagers are accepted.
    pub cutoff_ledger: u32,
    /// Protocol fee rake in basis points (`0..=2000`).
    pub rake_bps: u32,
    /// Total tokens wagered across all outcomes.
    pub total_pool: i128,
    /// Rake deducted upon finalization (0 on zero-winner refund).
    pub rake_amount: i128,
    /// Net pool available to winning bettors (or all bettors on refund).
    pub distributable_pool: i128,
    /// Whether the oracle has finalized the outcome.
    pub finalized: bool,
    /// Winning outcome index.
    pub winning_outcome: u32,
    /// True when no wagers were placed on the winning outcome.
    pub zero_winner_refund: bool,
}

#[contracttype]
#[derive(Clone)]
pub enum DataKey {
    /// Contract admin in instance storage.
    Admin,
    /// Authorized outcome oracle in instance storage.
    Oracle,
    /// Protocol fee treasury in instance storage.
    Treasury,
    /// Payment token contract in instance storage.
    PaymentToken,
    /// Pool state in persistent storage.
    Pool(u32),
    /// Total wagered on `(pool_id, outcome)` in persistent storage.
    OutcomeTotal(u32, u32),
    /// Bettor's wager on `(pool_id, bettor, outcome)` in persistent storage.
    Bet(u32, Address, u32),
    /// Whether `(pool_id, bettor)` has claimed payout or refund.
    Claimed(u32, Address),
}

#[contract]
/// Multi-outcome parimutuel wagering pool with fee rake.
pub struct ParimutuelPool;

#[contractimpl]
impl ParimutuelPool {
    /// Configure admin, oracle, treasury, and payment token.
    pub fn initialize(
        env: Env,
        admin: Address,
        oracle: Address,
        treasury: Address,
        payment_token: Address,
    ) {
        if env.storage().instance().has(&DataKey::Admin) {
            panic_with_error!(&env, PoolError::AlreadyInitialized);
        }
        admin.require_auth();
        env.storage().instance().set(&DataKey::Admin, &admin);
        env.storage().instance().set(&DataKey::Oracle, &oracle);
        env.storage().instance().set(&DataKey::Treasury, &treasury);
        env.storage()
            .instance()
            .set(&DataKey::PaymentToken, &payment_token);
    }

    /// Create a new wagering pool with `num_outcomes` outcomes and `rake_bps` fee.
    pub fn create_pool(
        env: Env,
        admin: Address,
        pool_id: u32,
        num_outcomes: u32,
        cutoff_ledger: u32,
        rake_bps: u32,
    ) {
        let configured_admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .unwrap_or_else(|| panic_with_error!(&env, PoolError::NotInitialized));
        if admin != configured_admin {
            panic_with_error!(&env, PoolError::Unauthorized);
        }
        admin.require_auth();

        if num_outcomes < 2 || cutoff_ledger <= env.ledger().sequence() || rake_bps > 2_000 {
            panic_with_error!(&env, PoolError::InvalidParameters);
        }
        let key = DataKey::Pool(pool_id);
        if env.storage().persistent().has(&key) {
            panic_with_error!(&env, PoolError::PoolExists);
        }

        let pool = Pool {
            pool_id,
            num_outcomes,
            cutoff_ledger,
            rake_bps,
            total_pool: 0,
            rake_amount: 0,
            distributable_pool: 0,
            finalized: false,
            winning_outcome: 0,
            zero_winner_refund: false,
        };
        env.storage().persistent().set(&key, &pool);
        env.events().publish(
            (symbol_short!("pool_new"), admin),
            (pool_id, num_outcomes, cutoff_ledger),
        );
    }

    /// Place a wager on `outcome` before `cutoff_ledger`.
    pub fn place_bet(env: Env, bettor: Address, pool_id: u32, outcome: u32, amount: i128) {
        Self::require_initialized(&env);
        bettor.require_auth();

        let mut pool = Self::load_pool(&env, pool_id);
        if pool.finalized || env.ledger().sequence() > pool.cutoff_ledger {
            panic_with_error!(&env, PoolError::BettingClosed);
        }
        if outcome >= pool.num_outcomes {
            panic_with_error!(&env, PoolError::InvalidOutcome);
        }
        if amount <= 0 {
            panic_with_error!(&env, PoolError::InvalidParameters);
        }

        let token = Self::token_client(&env);
        token.transfer(&bettor, env.current_contract_address(), &amount);

        pool.total_pool = pool
            .total_pool
            .checked_add(amount)
            .unwrap_or_else(|| panic_with_error!(&env, PoolError::Arithmetic));
        env.storage()
            .persistent()
            .set(&DataKey::Pool(pool_id), &pool);

        let outcome_key = DataKey::OutcomeTotal(pool_id, outcome);
        let outcome_total: i128 = env.storage().persistent().get(&outcome_key).unwrap_or(0);
        let next_outcome = outcome_total
            .checked_add(amount)
            .unwrap_or_else(|| panic_with_error!(&env, PoolError::Arithmetic));
        env.storage().persistent().set(&outcome_key, &next_outcome);

        let bet_key = DataKey::Bet(pool_id, bettor.clone(), outcome);
        let prev_bet: i128 = env.storage().persistent().get(&bet_key).unwrap_or(0);
        let next_bet = prev_bet
            .checked_add(amount)
            .unwrap_or_else(|| panic_with_error!(&env, PoolError::Arithmetic));
        env.storage().persistent().set(&bet_key, &next_bet);

        env.events()
            .publish((symbol_short!("bet"), bettor), (pool_id, outcome, amount));
    }

    /// Finalize the winning outcome after cutoff; transfers rake or activates zero-winner refund.
    pub fn finalize_outcome(env: Env, oracle: Address, pool_id: u32, winning_outcome: u32) {
        let configured_oracle: Address = env
            .storage()
            .instance()
            .get(&DataKey::Oracle)
            .unwrap_or_else(|| panic_with_error!(&env, PoolError::NotInitialized));
        if oracle != configured_oracle {
            panic_with_error!(&env, PoolError::Unauthorized);
        }
        oracle.require_auth();

        let mut pool = Self::load_pool(&env, pool_id);
        if pool.finalized {
            panic_with_error!(&env, PoolError::AlreadyFinalized);
        }
        if env.ledger().sequence() <= pool.cutoff_ledger {
            panic_with_error!(&env, PoolError::CutoffNotReached);
        }
        if winning_outcome >= pool.num_outcomes {
            panic_with_error!(&env, PoolError::InvalidOutcome);
        }

        let winning_total = Self::get_outcome_total(env.clone(), pool_id, winning_outcome);
        pool.finalized = true;
        pool.winning_outcome = winning_outcome;

        if winning_total == 0 {
            pool.zero_winner_refund = true;
            pool.rake_amount = 0;
            pool.distributable_pool = pool.total_pool;
        } else {
            let rake = pool
                .total_pool
                .checked_mul(pool.rake_bps as i128)
                .unwrap_or_else(|| panic_with_error!(&env, PoolError::Arithmetic))
                / BPS_DENOMINATOR;
            pool.rake_amount = rake;
            pool.distributable_pool = pool
                .total_pool
                .checked_sub(rake)
                .unwrap_or_else(|| panic_with_error!(&env, PoolError::Arithmetic));

            if rake > 0 {
                let treasury: Address = env
                    .storage()
                    .instance()
                    .get(&DataKey::Treasury)
                    .unwrap_or_else(|| panic_with_error!(&env, PoolError::NotInitialized));
                let token = Self::token_client(&env);
                token.transfer(&env.current_contract_address(), &treasury, &rake);
            }
        }

        env.storage()
            .persistent()
            .set(&DataKey::Pool(pool_id), &pool);
        env.events().publish(
            (symbol_short!("finalize"), oracle),
            (pool_id, winning_outcome, pool.rake_amount),
        );
    }

    /// Claim proportional winnings (or full stake refund on zero-winner fallback).
    pub fn claim_payout(env: Env, bettor: Address, pool_id: u32) -> i128 {
        Self::require_initialized(&env);
        bettor.require_auth();

        let pool = Self::load_pool(&env, pool_id);
        if !pool.finalized {
            panic_with_error!(&env, PoolError::NotFinalized);
        }

        let claimed_key = DataKey::Claimed(pool_id, bettor.clone());
        if env
            .storage()
            .persistent()
            .get(&claimed_key)
            .unwrap_or(false)
        {
            panic_with_error!(&env, PoolError::AlreadyClaimed);
        }

        let payout = if pool.zero_winner_refund {
            let mut refund: i128 = 0;
            for outcome in 0..pool.num_outcomes {
                let stake = Self::get_bet(env.clone(), pool_id, bettor.clone(), outcome);
                refund = refund
                    .checked_add(stake)
                    .unwrap_or_else(|| panic_with_error!(&env, PoolError::Arithmetic));
            }
            if refund == 0 {
                panic_with_error!(&env, PoolError::NothingToClaim);
            }
            refund
        } else {
            let stake = Self::get_bet(env.clone(), pool_id, bettor.clone(), pool.winning_outcome);
            if stake == 0 {
                panic_with_error!(&env, PoolError::NothingToClaim);
            }
            let winning_total = Self::get_outcome_total(env.clone(), pool_id, pool.winning_outcome);
            stake
                .checked_mul(pool.distributable_pool)
                .unwrap_or_else(|| panic_with_error!(&env, PoolError::Arithmetic))
                / winning_total
        };

        env.storage().persistent().set(&claimed_key, &true);
        let token = Self::token_client(&env);
        token.transfer(&env.current_contract_address(), &bettor, &payout);
        env.events()
            .publish((symbol_short!("claim"), bettor), (pool_id, payout));
        payout
    }

    /// Return the pool record, if any.
    pub fn get_pool(env: Env, pool_id: u32) -> Option<Pool> {
        env.storage().persistent().get(&DataKey::Pool(pool_id))
    }

    /// Return the total amount wagered on `(pool_id, outcome)`.
    pub fn get_outcome_total(env: Env, pool_id: u32, outcome: u32) -> i128 {
        env.storage()
            .persistent()
            .get(&DataKey::OutcomeTotal(pool_id, outcome))
            .unwrap_or(0)
    }

    /// Return `bettor`'s wager on `(pool_id, outcome)`.
    pub fn get_bet(env: Env, pool_id: u32, bettor: Address, outcome: u32) -> i128 {
        env.storage()
            .persistent()
            .get(&DataKey::Bet(pool_id, bettor, outcome))
            .unwrap_or(0)
    }

    fn require_initialized(env: &Env) {
        if !env.storage().instance().has(&DataKey::Admin) {
            panic_with_error!(env, PoolError::NotInitialized);
        }
    }

    fn load_pool(env: &Env, pool_id: u32) -> Pool {
        env.storage()
            .persistent()
            .get(&DataKey::Pool(pool_id))
            .unwrap_or_else(|| panic_with_error!(env, PoolError::PoolNotFound))
    }

    fn token_client(env: &Env) -> token::Client<'_> {
        let token_addr: Address = env
            .storage()
            .instance()
            .get(&DataKey::PaymentToken)
            .unwrap_or_else(|| panic_with_error!(env, PoolError::NotInitialized));
        token::Client::new(env, &token_addr)
    }
}
