#![no_std]

//! Escrow-backed OTC desk and RFQ settlement.
//!
//! A maker signs a quote with its Ed25519 key and escrows the sell token in the
//! contract. A taker fills all or part of the quote before the deadline. The
//! contract settles both tokens in one call, splits maker and taker fees to the
//! fee vault, and marks each maker nonce as used to block replays. The maker
//! reclaims any unfilled escrow after the deadline.

use soroban_sdk::{
    contract, contracterror, contractimpl, contracttype, token, Address, Bytes, BytesN, Env,
};

pub const BPS_DENOMINATOR: i128 = 10_000;

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum OtcError {
    AlreadyInitialized = 1,
    NotInitialized = 2,
    InvalidInput = 3,
    Unauthorized = 4,
    QuoteExists = 5,
    QuoteNotFound = 6,
    NonceUsed = 7,
    QuoteExpired = 8,
    QuoteNotExpired = 9,
    InvalidFill = 10,
    NothingToRefund = 11,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Quote {
    pub maker: Address,
    pub maker_pubkey: BytesN<32>,
    pub nonce: u64,
    pub sell_token: Address,
    pub buy_token: Address,
    pub sell_amount: i128,
    pub buy_amount: i128,
    pub remaining_sell: i128,
    pub remaining_buy: i128,
    pub deadline: u64,
    pub escrowed: bool,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Fill {
    pub fill_sell: i128,
    pub fill_buy: i128,
    pub maker_fee: i128,
    pub taker_fee: i128,
    pub taker_paid: i128,
    pub maker_received: i128,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DeskConfig {
    pub admin: Address,
    pub fee_vault: Address,
    pub maker_fee_bps: u32,
    pub taker_fee_bps: u32,
}

#[contracttype]
#[derive(Clone)]
pub enum DataKey {
    Admin,
    FeeVault,
    MakerFeeBps,
    TakerFeeBps,
    Quote(u64),
    Nonce(Address, u64),
}

/// Digest of the signed quote terms: nonce, deadline, and both token amounts.
pub fn quote_digest(
    env: &Env,
    nonce: u64,
    deadline: u64,
    sell_amount: i128,
    buy_amount: i128,
) -> BytesN<32> {
    let mut payload = [0u8; 48];
    payload[0..8].copy_from_slice(&nonce.to_be_bytes());
    payload[8..16].copy_from_slice(&deadline.to_be_bytes());
    payload[16..32].copy_from_slice(&sell_amount.to_be_bytes());
    payload[32..48].copy_from_slice(&buy_amount.to_be_bytes());
    env.crypto()
        .sha256(&Bytes::from_slice(env, &payload))
        .to_bytes()
}

/// Proportional buy amount for a partial fill, rounded up toward the maker.
pub fn partial_buy_amount(fill_sell: i128, remaining_sell: i128, remaining_buy: i128) -> i128 {
    if fill_sell >= remaining_sell {
        return remaining_buy;
    }
    let numerator = fill_sell * remaining_buy;
    (numerator - 1) / remaining_sell + 1
}

/// Fee on an amount in basis points, rounded down.
pub fn fee_amount(amount: i128, fee_bps: u32) -> i128 {
    amount * fee_bps as i128 / BPS_DENOMINATOR
}

fn read_config(env: &Env) -> Result<DeskConfig, OtcError> {
    let admin: Address = env
        .storage()
        .instance()
        .get(&DataKey::Admin)
        .ok_or(OtcError::NotInitialized)?;
    Ok(DeskConfig {
        admin,
        fee_vault: env.storage().instance().get(&DataKey::FeeVault).unwrap(),
        maker_fee_bps: env.storage().instance().get(&DataKey::MakerFeeBps).unwrap(),
        taker_fee_bps: env.storage().instance().get(&DataKey::TakerFeeBps).unwrap(),
    })
}

fn read_quote(env: &Env, quote_id: u64) -> Result<Quote, OtcError> {
    env.storage()
        .persistent()
        .get(&DataKey::Quote(quote_id))
        .ok_or(OtcError::QuoteNotFound)
}

fn write_quote(env: &Env, quote_id: u64, quote: &Quote) {
    env.storage()
        .persistent()
        .set(&DataKey::Quote(quote_id), quote);
}

#[contract]
pub struct OtcRfq;

#[contractimpl]
impl OtcRfq {
    pub fn initialize(
        env: Env,
        admin: Address,
        fee_vault: Address,
        maker_fee_bps: u32,
        taker_fee_bps: u32,
    ) -> Result<(), OtcError> {
        if env.storage().instance().has(&DataKey::Admin) {
            return Err(OtcError::AlreadyInitialized);
        }
        if maker_fee_bps >= 1_000 || taker_fee_bps >= 1_000 {
            return Err(OtcError::InvalidInput);
        }
        env.storage().instance().set(&DataKey::Admin, &admin);
        env.storage().instance().set(&DataKey::FeeVault, &fee_vault);
        env.storage()
            .instance()
            .set(&DataKey::MakerFeeBps, &maker_fee_bps);
        env.storage()
            .instance()
            .set(&DataKey::TakerFeeBps, &taker_fee_bps);
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn submit_quote(
        env: Env,
        quote_id: u64,
        maker: Address,
        maker_pubkey: BytesN<32>,
        nonce: u64,
        sell_token: Address,
        buy_token: Address,
        sell_amount: i128,
        buy_amount: i128,
        deadline: u64,
        signature: BytesN<64>,
    ) -> Result<Quote, OtcError> {
        read_config(&env)?;
        maker.require_auth();
        if sell_amount <= 0
            || buy_amount <= 0
            || sell_token == buy_token
            || deadline <= env.ledger().timestamp()
        {
            return Err(OtcError::InvalidInput);
        }
        if env.storage().persistent().has(&DataKey::Quote(quote_id)) {
            return Err(OtcError::QuoteExists);
        }
        let nonce_key = DataKey::Nonce(maker.clone(), nonce);
        if env.storage().persistent().has(&nonce_key) {
            return Err(OtcError::NonceUsed);
        }

        // Verify the maker's Ed25519 signature over the quote digest. The host
        // traps on a malformed signature, which rejects the whole invocation.
        let digest = quote_digest(&env, nonce, deadline, sell_amount, buy_amount);
        let message = Bytes::from_array(&env, &digest.to_array());
        env.crypto()
            .ed25519_verify(&maker_pubkey, &message, &signature);

        env.storage().persistent().set(&nonce_key, &true);
        token::Client::new(&env, &sell_token).transfer(
            &maker,
            env.current_contract_address(),
            &sell_amount,
        );

        let quote = Quote {
            maker,
            maker_pubkey,
            nonce,
            sell_token,
            buy_token,
            sell_amount,
            buy_amount,
            remaining_sell: sell_amount,
            remaining_buy: buy_amount,
            deadline,
            escrowed: true,
        };
        write_quote(&env, quote_id, &quote);
        Ok(quote)
    }

    pub fn fill_quote(
        env: Env,
        taker: Address,
        quote_id: u64,
        fill_sell: i128,
    ) -> Result<Fill, OtcError> {
        let config = read_config(&env)?;
        taker.require_auth();
        let mut quote = read_quote(&env, quote_id)?;
        if env.ledger().timestamp() > quote.deadline {
            return Err(OtcError::QuoteExpired);
        }
        if fill_sell <= 0 || fill_sell > quote.remaining_sell {
            return Err(OtcError::InvalidFill);
        }

        let fill_buy = partial_buy_amount(fill_sell, quote.remaining_sell, quote.remaining_buy);
        let maker_fee = fee_amount(fill_buy, config.maker_fee_bps);
        let taker_fee = fee_amount(fill_buy, config.taker_fee_bps);
        let maker_received = fill_buy - maker_fee;
        let taker_paid = fill_buy + taker_fee;

        // Dual-token settlement: sell token leaves escrow, buy token leaves the
        // taker in one call.
        token::Client::new(&env, &quote.sell_token).transfer(
            &env.current_contract_address(),
            &taker,
            &fill_sell,
        );
        let buy_client = token::Client::new(&env, &quote.buy_token);
        if maker_received > 0 {
            buy_client.transfer(&taker, &quote.maker, &maker_received);
        }
        let fee_total = maker_fee + taker_fee;
        if fee_total > 0 {
            buy_client.transfer(&taker, &config.fee_vault, &fee_total);
        }

        quote.remaining_sell -= fill_sell;
        quote.remaining_buy -= fill_buy;
        if quote.remaining_sell == 0 {
            quote.escrowed = false;
        }
        write_quote(&env, quote_id, &quote);
        Ok(Fill {
            fill_sell,
            fill_buy,
            maker_fee,
            taker_fee,
            taker_paid,
            maker_received,
        })
    }

    pub fn refund(env: Env, maker: Address, quote_id: u64) -> Result<i128, OtcError> {
        read_config(&env)?;
        maker.require_auth();
        let mut quote = read_quote(&env, quote_id)?;
        if quote.maker != maker {
            return Err(OtcError::Unauthorized);
        }
        if env.ledger().timestamp() <= quote.deadline {
            return Err(OtcError::QuoteNotExpired);
        }
        if quote.remaining_sell <= 0 {
            return Err(OtcError::NothingToRefund);
        }
        let amount = quote.remaining_sell;
        quote.remaining_sell = 0;
        quote.remaining_buy = 0;
        quote.escrowed = false;
        write_quote(&env, quote_id, &quote);
        token::Client::new(&env, &quote.sell_token).transfer(
            &env.current_contract_address(),
            &maker,
            &amount,
        );
        Ok(amount)
    }

    pub fn quote(env: Env, quote_id: u64) -> Option<Quote> {
        env.storage().persistent().get(&DataKey::Quote(quote_id))
    }

    pub fn nonce_used(env: Env, maker: Address, nonce: u64) -> bool {
        env.storage()
            .persistent()
            .get(&DataKey::Nonce(maker, nonce))
            .unwrap_or(false)
    }

    pub fn config(env: Env) -> Result<DeskConfig, OtcError> {
        read_config(&env)
    }
}
