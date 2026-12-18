#![no_std]

//! Atomic hash time-locked contract (HTLC) swap.
//!
//! A sender locks tokens behind a SHA-256 hashlock and a ledger deadline. The
//! recipient claims the tokens by revealing the preimage before expiry. If the
//! deadline passes without a claim, the sender can refund. A swap moves from
//! `Active` to exactly one terminal state: `Claimed` or `Refunded`.

use soroban_sdk::{
    contract, contracterror, contractimpl, contracttype, token, Address, Bytes, BytesN, Env,
};

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum HtlcError {
    SwapExists = 1,
    SwapNotFound = 2,
    InvalidInput = 3,
    NotActive = 4,
    InvalidPreimage = 5,
    Expired = 6,
    NotExpired = 7,
}

#[contracttype]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum SwapStatus {
    Active = 0,
    Claimed = 1,
    Refunded = 2,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Swap {
    pub sender: Address,
    pub recipient: Address,
    pub token: Address,
    pub amount: i128,
    pub hashlock: BytesN<32>,
    pub expiry: u64,
    pub status: SwapStatus,
}

#[contracttype]
#[derive(Clone)]
pub enum DataKey {
    Swap(u64),
    SwapCount,
}

/// SHA-256 digest of a preimage, used as the HTLC hashlock.
pub fn hashlock(env: &Env, preimage: &Bytes) -> BytesN<32> {
    env.crypto().sha256(preimage).to_bytes()
}

#[contract]
pub struct HtlcSwap;

#[contractimpl]
impl HtlcSwap {
    #[allow(clippy::too_many_arguments)]
    pub fn create_swap(
        env: Env,
        swap_id: u64,
        sender: Address,
        recipient: Address,
        token: Address,
        amount: i128,
        hashlock: BytesN<32>,
        expiry: u64,
    ) -> Result<Swap, HtlcError> {
        sender.require_auth();
        if amount <= 0 || sender == recipient || expiry <= env.ledger().timestamp() {
            return Err(HtlcError::InvalidInput);
        }
        let key = DataKey::Swap(swap_id);
        if env.storage().persistent().has(&key) {
            return Err(HtlcError::SwapExists);
        }
        let swap = Swap {
            sender,
            recipient,
            token: token.clone(),
            amount,
            hashlock,
            expiry,
            status: SwapStatus::Active,
        };
        env.storage().persistent().set(&key, &swap);
        let count: u32 = env
            .storage()
            .instance()
            .get(&DataKey::SwapCount)
            .unwrap_or(0);
        env.storage()
            .instance()
            .set(&DataKey::SwapCount, &(count + 1));
        token::Client::new(&env, &token).transfer(
            &swap.sender,
            env.current_contract_address(),
            &amount,
        );
        Ok(swap)
    }

    pub fn claim(env: Env, swap_id: u64, preimage: Bytes) -> Result<Swap, HtlcError> {
        let key = DataKey::Swap(swap_id);
        let mut swap: Swap = env
            .storage()
            .persistent()
            .get(&key)
            .ok_or(HtlcError::SwapNotFound)?;
        if swap.status != SwapStatus::Active {
            return Err(HtlcError::NotActive);
        }
        if env.ledger().timestamp() >= swap.expiry {
            return Err(HtlcError::Expired);
        }
        if hashlock(&env, &preimage) != swap.hashlock {
            return Err(HtlcError::InvalidPreimage);
        }
        swap.status = SwapStatus::Claimed;
        env.storage().persistent().set(&key, &swap);
        token::Client::new(&env, &swap.token).transfer(
            &env.current_contract_address(),
            &swap.recipient,
            &swap.amount,
        );
        Ok(swap)
    }

    pub fn refund(env: Env, swap_id: u64) -> Result<Swap, HtlcError> {
        let key = DataKey::Swap(swap_id);
        let mut swap: Swap = env
            .storage()
            .persistent()
            .get(&key)
            .ok_or(HtlcError::SwapNotFound)?;
        if swap.status != SwapStatus::Active {
            return Err(HtlcError::NotActive);
        }
        swap.sender.require_auth();
        if env.ledger().timestamp() < swap.expiry {
            return Err(HtlcError::NotExpired);
        }
        swap.status = SwapStatus::Refunded;
        env.storage().persistent().set(&key, &swap);
        token::Client::new(&env, &swap.token).transfer(
            &env.current_contract_address(),
            &swap.sender,
            &swap.amount,
        );
        Ok(swap)
    }

    pub fn swap(env: Env, swap_id: u64) -> Option<Swap> {
        env.storage().persistent().get(&DataKey::Swap(swap_id))
    }

    pub fn is_active(env: Env, swap_id: u64) -> bool {
        matches!(
            Self::swap(env, swap_id),
            Some(swap) if swap.status == SwapStatus::Active
        )
    }

    pub fn swap_count(env: Env) -> u32 {
        env.storage()
            .instance()
            .get(&DataKey::SwapCount)
            .unwrap_or(0)
    }
}
