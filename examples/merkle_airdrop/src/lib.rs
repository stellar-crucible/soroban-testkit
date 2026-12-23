//! A Merkle airdrop distributor with claim bitmaps and admin clawback.
//!
//! A token launch commits every recipient and amount into one 32-byte Merkle
//! root. The admin funds the contract with the whole allocation at
//! initialization. A recipient claims their allocation by presenting a Merkle
//! proof; a packed bitmap marks each leaf index as claimed, so a recipient can
//! never claim twice while the ledger storage stays one word per 32 leaves.
//! Claims are open until the deadline. After it passes, the admin can claw
//! back whatever was not claimed, leaving every claimed allocation with its
//! recipient.
//!
//! Three properties hold by construction and are exercised by the test suite:
//!
//! * A leaf is `sha256(0x00 || index || recipient XDR || amount)`, and an inner
//!   node is `sha256(0x01 || sorted(left, right))`. A proof only verifies for
//!   the exact `(index, recipient, amount)` triple committed to the root.
//! * Claiming checks and sets the leaf's bitmap bit before moving tokens, so
//!   one leaf index pays at most once.
//! * After the deadline and a clawback, `total_claimed + total_clawed_back ==
//!   total_allocation`, so the funded pool is fully accounted for.
//!
//! Every storage write extends its entry's TTL to the configured target, so a
//! long claim window stays live without a separate keeper transaction.
#![no_std]
#![allow(deprecated)]

use soroban_sdk::{
    contract, contracterror, contractimpl, contracttype, symbol_short, token, xdr::ToXdr, Address,
    Bytes, BytesN, Env, Vec,
};

/// Domain separator for a Merkle leaf.
pub const LEAF_PREFIX: u8 = 0x00;
/// Domain separator for an inner Merkle node.
pub const NODE_PREFIX: u8 = 0x01;
/// Number of leaf indices packed into one bitmap word.
pub const BITMAP_WORD_BITS: u32 = 32;

/// Why an airdrop call was refused.
#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum AirdropError {
    /// The distributor was initialized twice.
    AlreadyInitialized = 1,
    /// The distributor has not been initialized yet.
    NotInitialized = 2,
    /// A parameter lies outside the range the distributor can run with.
    InvalidParameter = 3,
    /// Arithmetic outside the supported range, or claims past the pool.
    Overflow = 4,
    /// The caller is not the configured admin.
    NotAdmin = 5,
    /// The leaf index was already claimed.
    AlreadyClaimed = 6,
    /// The Merkle proof does not match the committed root and leaf.
    InvalidProof = 7,
    /// Claims closed at the deadline.
    ClaimPeriodEnded = 8,
    /// Clawback was attempted before the claim deadline passed.
    ClaimPeriodActive = 9,
    /// The admin already clawed back the unclaimed remainder.
    AlreadyClawedBack = 10,
    /// A non-positive claim amount.
    InvalidAmount = 11,
}

/// Parameters fixed at initialization.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AirdropConfig {
    /// The address that funded the pool and may claw back afterwards.
    pub admin: Address,
    /// The token distributed by the airdrop.
    pub token: Address,
    /// The Merkle root committing every `(index, recipient, amount)` leaf.
    pub root: BytesN<32>,
    /// The whole funded pool, in token units.
    pub total_allocation: i128,
    /// The last unix timestamp at which claims are accepted.
    pub claim_deadline: u64,
    /// Entries with less TTL than this are extended on the next write.
    pub ttl_threshold: u32,
    /// The TTL entries are extended to when they fall below the threshold.
    pub ttl_extend_to: u32,
}

/// Instance counters and the per-word claim bitmap key.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AirdropKey {
    Config,
    TotalClaimed,
    TotalClawedBack,
    ClawedBack,
    ClaimBitmap(u32),
}

/// The Merkle leaf hash for `(index, recipient, amount)`.
///
/// The recipient is serialized in its XDR `ScVal` form, so account and
/// contract addresses both commit to their full 32-byte identity. The amount
/// and index are big-endian fixed-width integers, so a change in either
/// produces a different leaf. `env.crypto().sha256` domain-separates the leaf
/// with [`LEAF_PREFIX`].
pub fn hash_leaf(env: &Env, index: u32, recipient: &Address, amount: i128) -> BytesN<32> {
    let mut data = Bytes::new(env);
    data.append(&Bytes::from_slice(env, &[LEAF_PREFIX]));
    data.append(&Bytes::from_slice(env, &index.to_be_bytes()));
    data.append(&recipient.clone().to_xdr(env));
    data.append(&Bytes::from_slice(env, &amount.to_be_bytes()));
    env.crypto().sha256(&data).into()
}

/// The hash of two sibling Merkle nodes.
///
/// Children are sorted before hashing and prefixed with [`NODE_PREFIX`], so a
/// proof does not need to encode left/right positions and a leaf can never be
/// replayed as an inner node.
pub fn hash_pair(env: &Env, left: &BytesN<32>, right: &BytesN<32>) -> BytesN<32> {
    let left_bytes = left.to_array();
    let right_bytes = right.to_array();
    let mut data = Bytes::new(env);
    data.append(&Bytes::from_slice(env, &[NODE_PREFIX]));
    if left_bytes <= right_bytes {
        data.append(&Bytes::from_slice(env, &left_bytes));
        data.append(&Bytes::from_slice(env, &right_bytes));
    } else {
        data.append(&Bytes::from_slice(env, &right_bytes));
        data.append(&Bytes::from_slice(env, &left_bytes));
    }
    env.crypto().sha256(&data).into()
}

/// Whether `proof` proves `leaf` belongs to the Merkle tree at `root`.
///
/// The proof is the ordered list of sibling hashes from the leaf level up to
/// the root. Every pair is sorted before hashing, so position bits are not
/// needed. An empty proof verifies only when the leaf itself equals the root.
pub fn verify_proof(
    env: &Env,
    root: &BytesN<32>,
    leaf: &BytesN<32>,
    proof: &Vec<BytesN<32>>,
) -> bool {
    let mut computed = leaf.clone();
    for sibling in proof.iter() {
        computed = hash_pair(env, &computed, &sibling);
    }
    computed == *root
}

/// The bitmap word and bit mask for a leaf index.
fn bitmap_position(index: u32) -> (u32, u32) {
    (index / BITMAP_WORD_BITS, 1u32 << (index % BITMAP_WORD_BITS))
}

/// A Merkle airdrop distributor.
#[contract]
pub struct MerkleAirdrop;

#[contractimpl]
impl MerkleAirdrop {
    /// Store the airdrop configuration and fund the pool from `admin`.
    ///
    /// Callable once. Every claim must land on or before `claim_deadline`, and
    /// the TTL target must be at least the TTL threshold. The whole
    /// `total_allocation` moves into the contract in this call.
    pub fn initialize(env: Env, config: AirdropConfig) -> Result<(), AirdropError> {
        config.admin.require_auth();
        if env.storage().instance().has(&AirdropKey::Config) {
            return Err(AirdropError::AlreadyInitialized);
        }
        let now = env.ledger().timestamp();
        if config.total_allocation <= 0
            || config.claim_deadline <= now
            || config.ttl_threshold == 0
            || config.ttl_extend_to < config.ttl_threshold
        {
            return Err(AirdropError::InvalidParameter);
        }

        env.storage().instance().set(&AirdropKey::Config, &config);
        env.storage()
            .instance()
            .set(&AirdropKey::TotalClaimed, &0i128);
        env.storage()
            .instance()
            .set(&AirdropKey::TotalClawedBack, &0i128);
        env.storage()
            .instance()
            .set(&AirdropKey::ClawedBack, &false);
        extend_instance(&env, &config);

        token::Client::new(&env, &config.token).transfer(
            &config.admin,
            env.current_contract_address(),
            &config.total_allocation,
        );

        env.events().publish(
            (symbol_short!("fund"), config.admin),
            (config.total_allocation, config.claim_deadline),
        );
        Ok(())
    }

    /// Claim the allocation committed at `index` for `recipient`.
    ///
    /// The proof must verify `(index, recipient, amount)` against the root.
    /// The leaf's bitmap bit is checked and set before tokens move, so a
    /// second claim of the same index is rejected. Every write also extends
    /// the bitmap word's TTL and the instance TTL.
    pub fn claim(
        env: Env,
        recipient: Address,
        index: u32,
        amount: i128,
        proof: Vec<BytesN<32>>,
    ) -> Result<i128, AirdropError> {
        recipient.require_auth();
        let config = load_config(&env)?;
        if amount <= 0 {
            return Err(AirdropError::InvalidAmount);
        }
        if env.ledger().timestamp() > config.claim_deadline {
            return Err(AirdropError::ClaimPeriodEnded);
        }

        let leaf = hash_leaf(&env, index, &recipient, amount);
        if !verify_proof(&env, &config.root, &leaf, &proof) {
            return Err(AirdropError::InvalidProof);
        }

        let (word_index, mask) = bitmap_position(index);
        let word_key = AirdropKey::ClaimBitmap(word_index);
        let word: u32 = env.storage().persistent().get(&word_key).unwrap_or(0);
        if word & mask != 0 {
            return Err(AirdropError::AlreadyClaimed);
        }

        env.storage().persistent().set(&word_key, &(word | mask));
        env.storage().persistent().extend_ttl(
            &word_key,
            config.ttl_threshold,
            config.ttl_extend_to,
        );

        let claimed = stored_total_claimed(&env)
            .checked_add(amount)
            .ok_or(AirdropError::Overflow)?;
        if claimed > config.total_allocation {
            return Err(AirdropError::Overflow);
        }
        env.storage()
            .instance()
            .set(&AirdropKey::TotalClaimed, &claimed);
        extend_instance(&env, &config);

        token::Client::new(&env, &config.token).transfer(
            &env.current_contract_address(),
            &recipient,
            &amount,
        );

        env.events()
            .publish((symbol_short!("claim"), recipient), (index, amount));
        Ok(amount)
    }

    /// Claw back every unclaimed token to `admin`, once, after the deadline.
    ///
    /// Before the claim deadline the call is refused so a late claim cannot be
    /// front-run. After it passes, the admin receives `total_allocation -
    /// total_claimed` and the clawback is recorded. A second clawback is
    /// rejected.
    pub fn clawback(env: Env, admin: Address) -> Result<i128, AirdropError> {
        admin.require_auth();
        let config = load_config(&env)?;
        if config.admin != admin {
            return Err(AirdropError::NotAdmin);
        }
        if env.ledger().timestamp() <= config.claim_deadline {
            return Err(AirdropError::ClaimPeriodActive);
        }
        if stored_clawed_back(&env) {
            return Err(AirdropError::AlreadyClawedBack);
        }

        let claimed = stored_total_claimed(&env);
        let remaining = config
            .total_allocation
            .checked_sub(claimed)
            .ok_or(AirdropError::Overflow)?;

        env.storage().instance().set(&AirdropKey::ClawedBack, &true);
        env.storage()
            .instance()
            .set(&AirdropKey::TotalClawedBack, &remaining);
        extend_instance(&env, &config);

        if remaining > 0 {
            token::Client::new(&env, &config.token).transfer(
                &env.current_contract_address(),
                &admin,
                &remaining,
            );
        }

        env.events()
            .publish((symbol_short!("clawback"), admin), (remaining, claimed));
        Ok(remaining)
    }

    /// The airdrop's configuration.
    pub fn config(env: Env) -> Result<AirdropConfig, AirdropError> {
        load_config(&env)
    }

    /// Whether the leaf at `index` has been claimed.
    pub fn is_claimed(env: Env, index: u32) -> bool {
        let (word_index, mask) = bitmap_position(index);
        let word: u32 = env
            .storage()
            .persistent()
            .get(&AirdropKey::ClaimBitmap(word_index))
            .unwrap_or(0);
        word & mask != 0
    }

    /// The raw bitmap word covering leaf indices `word * 32 .. word * 32 + 32`.
    pub fn bitmap_word(env: Env, word: u32) -> u32 {
        env.storage()
            .persistent()
            .get(&AirdropKey::ClaimBitmap(word))
            .unwrap_or(0)
    }

    /// Token units claimed by recipients so far.
    pub fn total_claimed(env: Env) -> i128 {
        stored_total_claimed(&env)
    }

    /// Token units returned to the admin by clawback.
    pub fn total_clawed_back(env: Env) -> i128 {
        stored_total_clawed_back(&env)
    }

    /// Whether the admin already clawed back the unclaimed remainder.
    pub fn clawed_back(env: Env) -> bool {
        stored_clawed_back(&env)
    }

    /// Token units still reserved for unclaimed allocations.
    ///
    /// Once the admin has clawed the unclaimed remainder back, nothing is
    /// reserved any more and the answer is `0`.
    pub fn remaining(env: Env) -> Result<i128, AirdropError> {
        let config = load_config(&env)?;
        if stored_clawed_back(&env) {
            return Ok(0);
        }
        config
            .total_allocation
            .checked_sub(stored_total_claimed(&env))
            .ok_or(AirdropError::Overflow)
    }
}

fn load_config(env: &Env) -> Result<AirdropConfig, AirdropError> {
    env.storage()
        .instance()
        .get(&AirdropKey::Config)
        .ok_or(AirdropError::NotInitialized)
}

fn stored_total_claimed(env: &Env) -> i128 {
    env.storage()
        .instance()
        .get(&AirdropKey::TotalClaimed)
        .unwrap_or(0)
}

fn stored_total_clawed_back(env: &Env) -> i128 {
    env.storage()
        .instance()
        .get(&AirdropKey::TotalClawedBack)
        .unwrap_or(0)
}

fn stored_clawed_back(env: &Env) -> bool {
    env.storage()
        .instance()
        .get(&AirdropKey::ClawedBack)
        .unwrap_or(false)
}

fn extend_instance(env: &Env, config: &AirdropConfig) {
    env.storage()
        .instance()
        .extend_ttl(config.ttl_threshold, config.ttl_extend_to);
}
