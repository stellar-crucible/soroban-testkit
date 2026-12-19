//! Collateralized European options with one authorized expiry price per series.
#![no_std]
#![allow(deprecated)]

use soroban_sdk::token::TokenClient;
use soroban_sdk::{
    contract, contracterror, contractimpl, contracttype, panic_with_error, symbol_short, Address,
    Env,
};

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum VaultError {
    /// The oracle has already been configured.
    AlreadyInitialized = 1,
    /// The vault has not been initialized.
    NotInitialized = 2,
    /// The caller is not the configured oracle.
    Unauthorized = 3,
    /// The series ID is already in use.
    SeriesExists = 4,
    /// The series ID has not been created.
    SeriesNotFound = 5,
    /// A price, amount, premium, or expiry is invalid.
    InvalidTerms = 6,
    /// An option has already been minted for the series.
    AlreadyPurchased = 7,
    /// The option has not been purchased.
    NotPurchased = 8,
    /// The series has not yet reached expiry.
    NotExpired = 9,
    /// No oracle price has been published for the expired series.
    OraclePriceMissing = 10,
    /// The series has already been settled.
    AlreadySettled = 11,
    /// A collateral or payoff calculation overflowed.
    Arithmetic = 12,
    /// The purchase window has ended.
    SeriesExpired = 13,
}

#[contracttype]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OptionKind {
    /// Call option collateralized in the underlying asset.
    Call,
    /// Put option collateralized by strike value.
    Put,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SeriesTerms {
    /// Stellar asset used for collateral, premium, and settlement.
    pub collateral_token: Address,
    /// Call or put contract shape.
    pub kind: OptionKind,
    /// Strike price in the oracle's quote units.
    pub strike: i128,
    /// Number of option units in the series.
    pub amount: i128,
    /// Expiration timestamp in ledger seconds.
    pub expiry: u64,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Series {
    /// Writer who supplied and may reclaim unused collateral.
    pub writer: Address,
    /// Collateral asset address.
    pub collateral_token: Address,
    /// Call or put contract shape.
    pub kind: OptionKind,
    /// Strike price in the oracle's quote units.
    pub strike: i128,
    /// Number of option units in the series.
    pub amount: i128,
    /// Expiration timestamp in ledger seconds.
    pub expiry: u64,
    /// Collateral held by the vault until settlement.
    pub locked_collateral: i128,
    /// The single buyer allowed to claim the option.
    pub buyer: Option<Address>,
    /// Premium paid to the writer at purchase.
    pub premium: i128,
    /// Oracle price fixed after expiry.
    pub oracle_price: Option<i128>,
    /// Final buyer payout, when settled.
    pub buyer_payoff: Option<i128>,
    /// Final collateral returned to the writer, when settled.
    pub writer_return: Option<i128>,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Settlement {
    /// Collateral delivered to the option buyer.
    pub buyer_payoff: i128,
    /// Unused collateral returned to the writer.
    pub writer_return: i128,
}

#[contracttype]
#[derive(Clone)]
pub enum DataKey {
    /// Configured price oracle held in instance storage.
    Oracle,
    /// Persistent terms and settlement state for a series ID.
    Series(u32),
}

#[contract]
/// Vault for collateralized European call and put series.
pub struct OptionsVault;

#[contractimpl]
impl OptionsVault {
    /// Configure the authority permitted to set expiry oracle prices.
    pub fn initialize(env: Env, oracle: Address) {
        if env.storage().instance().has(&DataKey::Oracle) {
            panic_with_error!(&env, VaultError::AlreadyInitialized);
        }
        oracle.require_auth();
        env.storage().instance().set(&DataKey::Oracle, &oracle);
    }

    /// Create a fully collateralized European call or put series.
    pub fn create_series(env: Env, writer: Address, id: u32, terms: SeriesTerms) {
        writer.require_auth();
        if !env.storage().instance().has(&DataKey::Oracle) {
            panic_with_error!(&env, VaultError::NotInitialized);
        }
        if terms.strike <= 0 || terms.amount <= 0 || terms.expiry <= env.ledger().timestamp() {
            panic_with_error!(&env, VaultError::InvalidTerms);
        }
        let key = DataKey::Series(id);
        if env.storage().persistent().has(&key) {
            panic_with_error!(&env, VaultError::SeriesExists);
        }
        let locked_collateral = match terms.kind {
            OptionKind::Call => terms.amount,
            OptionKind::Put => terms
                .strike
                .checked_mul(terms.amount)
                .unwrap_or_else(|| panic_with_error!(&env, VaultError::Arithmetic)),
        };
        TokenClient::new(&env, &terms.collateral_token).transfer(
            &writer,
            env.current_contract_address(),
            &locked_collateral,
        );
        let series = Series {
            writer,
            collateral_token: terms.collateral_token,
            kind: terms.kind,
            strike: terms.strike,
            amount: terms.amount,
            expiry: terms.expiry,
            locked_collateral,
            buyer: None,
            premium: 0,
            oracle_price: None,
            buyer_payoff: None,
            writer_return: None,
        };
        env.storage().persistent().set(&key, &series);
        env.events()
            .publish((symbol_short!("series"), id), locked_collateral);
    }

    /// Purchase the unique option claim for a series by paying its premium.
    pub fn mint_option(env: Env, buyer: Address, id: u32, premium: i128) {
        buyer.require_auth();
        if premium < 0 {
            panic_with_error!(&env, VaultError::InvalidTerms);
        }
        let key = DataKey::Series(id);
        let mut series: Series = env
            .storage()
            .persistent()
            .get(&key)
            .unwrap_or_else(|| panic_with_error!(&env, VaultError::SeriesNotFound));
        if series.buyer.is_some() {
            panic_with_error!(&env, VaultError::AlreadyPurchased);
        }
        if env.ledger().timestamp() >= series.expiry {
            panic_with_error!(&env, VaultError::SeriesExpired);
        }
        if premium > 0 {
            TokenClient::new(&env, &series.collateral_token).transfer(
                &buyer,
                &series.writer,
                &premium,
            );
        }
        series.buyer = Some(buyer.clone());
        series.premium = premium;
        env.storage().persistent().set(&key, &series);
        env.events()
            .publish((symbol_short!("mint"), buyer), (id, premium));
    }

    /// Record the settlement price after expiry.
    pub fn set_oracle_price(env: Env, oracle: Address, id: u32, price: i128) {
        oracle.require_auth();
        let configured: Address = env
            .storage()
            .instance()
            .get(&DataKey::Oracle)
            .unwrap_or_else(|| panic_with_error!(&env, VaultError::NotInitialized));
        if oracle != configured {
            panic_with_error!(&env, VaultError::Unauthorized);
        }
        let key = DataKey::Series(id);
        let mut series: Series = env
            .storage()
            .persistent()
            .get(&key)
            .unwrap_or_else(|| panic_with_error!(&env, VaultError::SeriesNotFound));
        if env.ledger().timestamp() < series.expiry {
            panic_with_error!(&env, VaultError::NotExpired);
        }
        if price <= 0 || series.oracle_price.is_some() || series.buyer_payoff.is_some() {
            panic_with_error!(&env, VaultError::InvalidTerms);
        }
        series.oracle_price = Some(price);
        env.storage().persistent().set(&key, &series);
        env.events()
            .publish((symbol_short!("oracle"), oracle), (id, price));
    }

    /// Settle an expired series and split locked collateral between buyer and writer.
    pub fn settle(env: Env, id: u32) -> Settlement {
        let key = DataKey::Series(id);
        let mut series: Series = env
            .storage()
            .persistent()
            .get(&key)
            .unwrap_or_else(|| panic_with_error!(&env, VaultError::SeriesNotFound));
        if env.ledger().timestamp() < series.expiry {
            panic_with_error!(&env, VaultError::NotExpired);
        }
        if series.buyer_payoff.is_some() {
            panic_with_error!(&env, VaultError::AlreadySettled);
        }
        if series.buyer.is_none() {
            panic_with_error!(&env, VaultError::NotPurchased);
        }
        let price = series
            .oracle_price
            .unwrap_or_else(|| panic_with_error!(&env, VaultError::OraclePriceMissing));
        let intrinsic = match series.kind {
            OptionKind::Call => {
                let difference = if price > series.strike {
                    price - series.strike
                } else {
                    0
                };
                difference
                    .checked_mul(series.amount)
                    .and_then(|value| value.checked_div(price))
                    .unwrap_or_else(|| panic_with_error!(&env, VaultError::Arithmetic))
            }
            OptionKind::Put => {
                if series.strike > price {
                    series.strike - price
                } else {
                    0
                }
            }
        };
        let buyer_payoff = match series.kind {
            OptionKind::Call => intrinsic,
            OptionKind::Put => intrinsic
                .checked_mul(series.amount)
                .unwrap_or_else(|| panic_with_error!(&env, VaultError::Arithmetic)),
        };
        if buyer_payoff > series.locked_collateral {
            panic_with_error!(&env, VaultError::InvalidTerms);
        }
        let settlement = Settlement {
            buyer_payoff,
            writer_return: series.locked_collateral - buyer_payoff,
        };
        let token = TokenClient::new(&env, &series.collateral_token);
        let vault = env.current_contract_address();
        let buyer = series
            .buyer
            .as_ref()
            .unwrap_or_else(|| panic_with_error!(&env, VaultError::NotPurchased));
        if settlement.buyer_payoff > 0 {
            token.transfer(&vault, buyer, &settlement.buyer_payoff);
        }
        if settlement.writer_return > 0 {
            token.transfer(&vault, &series.writer, &settlement.writer_return);
        }
        series.buyer_payoff = Some(settlement.buyer_payoff);
        series.writer_return = Some(settlement.writer_return);
        env.storage().persistent().set(&key, &series);
        env.events().publish(
            (symbol_short!("settle"), id),
            (buyer_payoff, settlement.writer_return),
        );
        settlement
    }

    /// Read one option series and its current status.
    pub fn series(env: Env, id: u32) -> Option<Series> {
        env.storage().persistent().get(&DataKey::Series(id))
    }

    /// Read the final collateral split, if settled.
    pub fn settlement(env: Env, id: u32) -> Option<Settlement> {
        Self::series(env, id).and_then(|series| {
            Some(Settlement {
                buyer_payoff: series.buyer_payoff?,
                writer_return: series.writer_return?,
            })
        })
    }
}
