//! Issuer-controlled, non-transferable credentials with ledger-based expiry.
#![no_std]
#![allow(deprecated)]

use soroban_sdk::{
    contract, contracterror, contractimpl, contracttype, panic_with_error, symbol_short, Address,
    Env, String,
};

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum BadgeError {
    /// The issuer has already been configured.
    AlreadyInitialized = 1,
    /// The contract has not been initialized.
    NotInitialized = 2,
    /// The caller is not the configured issuer.
    Unauthorized = 3,
    /// The badge ID has already been issued.
    BadgeExists = 4,
    /// The badge ID has not been issued.
    BadgeNotFound = 5,
    /// The requested expiry is not in the future.
    InvalidExpiry = 6,
    /// The badge has expired.
    Expired = 7,
    /// The badge has been revoked.
    Revoked = 8,
    /// Badge ownership cannot be transferred.
    NonTransferable = 9,
    /// A counter or balance operation overflowed.
    Arithmetic = 10,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Badge {
    /// Address that received the credential.
    pub holder: Address,
    /// Issuer-supplied metadata reference.
    pub metadata: String,
    /// Last ledger on which this badge is valid.
    pub expires_at: u32,
    /// Whether the issuer has revoked this badge.
    pub revoked: bool,
}

#[contracttype]
#[derive(Clone)]
pub enum DataKey {
    /// Configured issuer held in instance storage.
    Issuer,
    /// Persistent record for one badge ID.
    Badge(u32),
    /// Persistent count of badges issued to an address.
    Balance(Address),
}

#[contract]
/// Issuer-controlled soulbound credential contract.
pub struct SoulboundBadge;

#[contractimpl]
impl SoulboundBadge {
    /// Set the only address allowed to issue or revoke badges.
    pub fn initialize(env: Env, issuer: Address) {
        if env.storage().instance().has(&DataKey::Issuer) {
            panic_with_error!(&env, BadgeError::AlreadyInitialized);
        }
        issuer.require_auth();
        env.storage().instance().set(&DataKey::Issuer, &issuer);
    }

    /// Issue a unique credential that is valid through `expires_at`.
    pub fn mint(
        env: Env,
        issuer: Address,
        holder: Address,
        id: u32,
        expires_at: u32,
        metadata: String,
    ) {
        Self::require_issuer(&env, &issuer);
        if expires_at <= env.ledger().sequence() {
            panic_with_error!(&env, BadgeError::InvalidExpiry);
        }
        let key = DataKey::Badge(id);
        if env.storage().persistent().has(&key) {
            panic_with_error!(&env, BadgeError::BadgeExists);
        }
        let badge = Badge {
            holder: holder.clone(),
            metadata,
            expires_at,
            revoked: false,
        };
        env.storage().persistent().set(&key, &badge);
        let balance = Self::balance_of(env.clone(), holder.clone());
        let next = balance
            .checked_add(1)
            .unwrap_or_else(|| panic_with_error!(&env, BadgeError::Arithmetic));
        env.storage()
            .persistent()
            .set(&DataKey::Balance(holder.clone()), &next);
        env.events().publish((symbol_short!("mint"), holder), id);
    }

    /// Revoke a badge immediately; revocation cannot be undone.
    pub fn revoke(env: Env, issuer: Address, id: u32) {
        Self::require_issuer(&env, &issuer);
        let key = DataKey::Badge(id);
        let mut badge: Badge = env
            .storage()
            .persistent()
            .get(&key)
            .unwrap_or_else(|| panic_with_error!(&env, BadgeError::BadgeNotFound));
        if !badge.revoked {
            badge.revoked = true;
            env.storage().persistent().set(&key, &badge);
            env.events().publish((symbol_short!("revoke"), issuer), id);
        }
    }

    /// Transfers are rejected unconditionally, including by the issuer.
    pub fn transfer(env: Env, _from: Address, _to: Address, _id: u32) {
        panic_with_error!(&env, BadgeError::NonTransferable);
    }

    /// Return the badge record, if the ID has been issued.
    pub fn badge(env: Env, id: u32) -> Option<Badge> {
        env.storage().persistent().get(&DataKey::Badge(id))
    }

    /// Whether a badge is present, unrevoked, and unexpired at this ledger.
    pub fn is_active(env: Env, id: u32) -> bool {
        let Some(badge) = Self::badge(env.clone(), id) else {
            return false;
        };
        !badge.revoked && env.ledger().sequence() <= badge.expires_at
    }

    /// Number of badges issued to an address (including expired/revoked IDs).
    pub fn balance_of(env: Env, holder: Address) -> u32 {
        env.storage()
            .persistent()
            .get(&DataKey::Balance(holder))
            .unwrap_or(0)
    }

    fn require_issuer(env: &Env, issuer: &Address) {
        issuer.require_auth();
        let configured: Address = env
            .storage()
            .instance()
            .get(&DataKey::Issuer)
            .unwrap_or_else(|| panic_with_error!(env, BadgeError::NotInitialized));
        if &configured != issuer {
            panic_with_error!(env, BadgeError::Unauthorized);
        }
    }
}
