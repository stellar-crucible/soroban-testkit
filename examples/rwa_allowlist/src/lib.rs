//! SEP-41 compatible tokenized RWA contract with KYC allowlist, jurisdiction
//! restrictions, per-investor holding caps, account freezes, and legal recovery.
#![no_std]
#![allow(deprecated)]

use soroban_sdk::{
    contract, contracterror, contractimpl, contracttype, panic_with_error, symbol_short, Address,
    Env, String,
};

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum RwaError {
    /// The contract has already been initialized.
    AlreadyInitialized = 1,
    /// The contract has not been initialized.
    NotInitialized = 2,
    /// The caller is not authorized for this operation.
    Unauthorized = 3,
    /// Amount or configuration parameter is invalid.
    InvalidAmount = 4,
    /// Sender or recipient is not on the KYC allowlist.
    NotKycVerified = 5,
    /// Sender or recipient account is frozen.
    AccountFrozen = 6,
    /// Investor's jurisdiction is currently blocked.
    JurisdictionBlocked = 7,
    /// Transfer or mint would breach the recipient's holding cap.
    HoldingCapExceeded = 8,
    /// Insufficient token balance.
    InsufficientBalance = 9,
    /// Insufficient spender allowance.
    InsufficientAllowance = 10,
    /// Allowance expiration ledger is in the past.
    InvalidExpiration = 11,
    /// An arithmetic operation overflowed.
    Arithmetic = 12,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TokenMetadata {
    pub name: String,
    pub symbol: String,
    pub decimals: u32,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InvestorRecord {
    /// Whether the investor currently holds valid KYC verification.
    pub verified: bool,
    /// Numeric jurisdiction code (e.g., ISO 3166-1 numeric).
    pub jurisdiction: u32,
    /// Maximum allowed token balance for this investor.
    pub holding_cap: i128,
    /// Whether the account is frozen by compliance.
    pub frozen: bool,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AllowanceValue {
    pub amount: i128,
    pub expiration_ledger: u32,
}

#[contracttype]
#[derive(Clone)]
pub enum DataKey {
    /// Contract admin in instance storage.
    Admin,
    /// Compliance officer in instance storage.
    Officer,
    /// Token metadata in instance storage.
    Metadata,
    /// Default per-investor holding cap in instance storage.
    DefaultCap,
    /// Total circulating supply in instance storage.
    TotalSupply,
    /// Investor compliance record in persistent storage.
    Investor(Address),
    /// Blocked jurisdiction flag in persistent storage.
    BlockedJurisdiction(u32),
    /// Token balance in persistent storage.
    Balance(Address),
    /// Spender allowance in persistent storage.
    Allowance(Address, Address),
}

#[contract]
/// Regulated RWA token with on-chain compliance allowlist and transfer hook.
pub struct RwaAllowlist;

#[contractimpl]
impl RwaAllowlist {
    /// Initialize admin, compliance officer, token metadata, and default holding cap.
    pub fn initialize(
        env: Env,
        admin: Address,
        officer: Address,
        name: String,
        symbol: String,
        decimals: u32,
        default_cap: i128,
    ) {
        if env.storage().instance().has(&DataKey::Admin) {
            panic_with_error!(&env, RwaError::AlreadyInitialized);
        }
        if default_cap <= 0 {
            panic_with_error!(&env, RwaError::InvalidAmount);
        }
        admin.require_auth();
        env.storage().instance().set(&DataKey::Admin, &admin);
        env.storage().instance().set(&DataKey::Officer, &officer);
        env.storage().instance().set(
            &DataKey::Metadata,
            &TokenMetadata {
                name,
                symbol,
                decimals,
            },
        );
        env.storage()
            .instance()
            .set(&DataKey::DefaultCap, &default_cap);
        env.storage().instance().set(&DataKey::TotalSupply, &0i128);
    }

    /// Add or update an investor on the KYC allowlist.
    pub fn set_kyc(
        env: Env,
        officer: Address,
        investor: Address,
        jurisdiction: u32,
        custom_cap: i128,
    ) {
        Self::require_officer(&env, &officer);
        if custom_cap < 0 {
            panic_with_error!(&env, RwaError::InvalidAmount);
        }
        let cap = if custom_cap == 0 {
            env.storage()
                .instance()
                .get(&DataKey::DefaultCap)
                .unwrap_or_else(|| panic_with_error!(&env, RwaError::NotInitialized))
        } else {
            custom_cap
        };
        let existing_frozen = Self::get_investor(env.clone(), investor.clone())
            .map(|r| r.frozen)
            .unwrap_or(false);
        let record = InvestorRecord {
            verified: true,
            jurisdiction,
            holding_cap: cap,
            frozen: existing_frozen,
        };
        env.storage()
            .persistent()
            .set(&DataKey::Investor(investor.clone()), &record);
        env.events()
            .publish((symbol_short!("kyc_set"), investor), (jurisdiction, cap));
    }

    /// Revoke an investor's KYC verification.
    pub fn revoke_kyc(env: Env, officer: Address, investor: Address) {
        Self::require_officer(&env, &officer);
        let key = DataKey::Investor(investor.clone());
        let mut record = Self::get_investor(env.clone(), investor.clone())
            .unwrap_or_else(|| panic_with_error!(&env, RwaError::NotKycVerified));
        record.verified = false;
        env.storage().persistent().set(&key, &record);
        env.events()
            .publish((symbol_short!("kyc_rev"), officer), investor);
    }

    /// Block or unblock a jurisdiction code.
    pub fn set_jurisdiction_blocked(env: Env, officer: Address, jurisdiction: u32, blocked: bool) {
        Self::require_officer(&env, &officer);
        env.storage()
            .persistent()
            .set(&DataKey::BlockedJurisdiction(jurisdiction), &blocked);
        env.events()
            .publish((symbol_short!("juris"), officer), (jurisdiction, blocked));
    }

    /// Freeze an investor account, preventing transfers and mints.
    pub fn freeze(env: Env, officer: Address, investor: Address) {
        Self::require_officer(&env, &officer);
        let key = DataKey::Investor(investor.clone());
        let mut record =
            Self::get_investor(env.clone(), investor.clone()).unwrap_or(InvestorRecord {
                verified: false,
                jurisdiction: 0,
                holding_cap: 0,
                frozen: true,
            });
        record.frozen = true;
        env.storage().persistent().set(&key, &record);
        env.events()
            .publish((symbol_short!("freeze"), officer), investor);
    }

    /// Unfreeze an investor account.
    pub fn unfreeze(env: Env, officer: Address, investor: Address) {
        Self::require_officer(&env, &officer);
        let key = DataKey::Investor(investor.clone());
        let mut record = Self::get_investor(env.clone(), investor.clone())
            .unwrap_or_else(|| panic_with_error!(&env, RwaError::NotKycVerified));
        record.frozen = false;
        env.storage().persistent().set(&key, &record);
        env.events()
            .publish((symbol_short!("unfreeze"), officer), investor);
    }

    /// Mint tokens to a compliant investor within their holding cap.
    pub fn mint(env: Env, admin: Address, to: Address, amount: i128) {
        Self::require_admin(&env, &admin);
        if amount <= 0 {
            panic_with_error!(&env, RwaError::InvalidAmount);
        }
        Self::check_receive_compliance(&env, &to, amount);

        let next_balance = Self::balance(env.clone(), to.clone())
            .checked_add(amount)
            .unwrap_or_else(|| panic_with_error!(&env, RwaError::Arithmetic));
        env.storage()
            .persistent()
            .set(&DataKey::Balance(to.clone()), &next_balance);

        let supply = Self::total_supply(env.clone())
            .checked_add(amount)
            .unwrap_or_else(|| panic_with_error!(&env, RwaError::Arithmetic));
        env.storage().instance().set(&DataKey::TotalSupply, &supply);
        env.events().publish((symbol_short!("mint"), to), amount);
    }

    /// Compliance-officer forced legal recovery from `from` (even if frozen/unverified)
    /// to a compliant `to` address.
    pub fn forced_recovery(env: Env, officer: Address, from: Address, to: Address, amount: i128) {
        Self::require_officer(&env, &officer);
        if amount <= 0 {
            panic_with_error!(&env, RwaError::InvalidAmount);
        }
        Self::check_receive_compliance(&env, &to, amount);
        Self::move_balance(&env, &from, &to, amount);
        env.events()
            .publish((symbol_short!("recover"), officer), (from, to, amount));
    }

    /// Pure transfer hook check returning true iff `transfer(from, to, amount)` would succeed.
    pub fn can_transfer(env: Env, from: Address, to: Address, amount: i128) -> bool {
        if amount <= 0 || Self::balance(env.clone(), from.clone()) < amount {
            return false;
        }
        if !Self::is_compliant_account(&env, &from) || !Self::is_compliant_account(&env, &to) {
            return false;
        }
        if from == to {
            return true;
        }
        let to_record = match Self::get_investor(env.clone(), to.clone()) {
            Some(r) => r,
            None => return false,
        };
        let to_bal = Self::balance(env, to);
        match to_bal.checked_add(amount) {
            Some(next) => next <= to_record.holding_cap,
            None => false,
        }
    }

    // --- SEP-41 Token Interface ---

    pub fn allowance(env: Env, from: Address, spender: Address) -> i128 {
        let key = DataKey::Allowance(from, spender);
        match env
            .storage()
            .persistent()
            .get::<DataKey, AllowanceValue>(&key)
        {
            Some(val) if val.expiration_ledger >= env.ledger().sequence() => val.amount,
            _ => 0,
        }
    }

    pub fn approve(
        env: Env,
        from: Address,
        spender: Address,
        amount: i128,
        expiration_ledger: u32,
    ) {
        Self::require_initialized(&env);
        from.require_auth();
        if amount < 0 {
            panic_with_error!(&env, RwaError::InvalidAmount);
        }
        if amount > 0 && expiration_ledger < env.ledger().sequence() {
            panic_with_error!(&env, RwaError::InvalidExpiration);
        }
        env.storage().persistent().set(
            &DataKey::Allowance(from.clone(), spender.clone()),
            &AllowanceValue {
                amount,
                expiration_ledger,
            },
        );
        env.events().publish(
            (symbol_short!("approve"), from, spender),
            (amount, expiration_ledger),
        );
    }

    pub fn balance(env: Env, id: Address) -> i128 {
        env.storage()
            .persistent()
            .get(&DataKey::Balance(id))
            .unwrap_or(0)
    }

    pub fn transfer(env: Env, from: Address, to: Address, amount: i128) {
        Self::require_initialized(&env);
        from.require_auth();
        Self::execute_compliant_transfer(&env, &from, &to, amount);
    }

    pub fn transfer_from(env: Env, spender: Address, from: Address, to: Address, amount: i128) {
        Self::require_initialized(&env);
        spender.require_auth();
        Self::spend_allowance(&env, &from, &spender, amount);
        Self::execute_compliant_transfer(&env, &from, &to, amount);
    }

    pub fn burn(env: Env, from: Address, amount: i128) {
        Self::require_initialized(&env);
        from.require_auth();
        Self::check_sender_compliance(&env, &from);
        Self::burn_balance(&env, &from, amount);
    }

    pub fn burn_from(env: Env, spender: Address, from: Address, amount: i128) {
        Self::require_initialized(&env);
        spender.require_auth();
        Self::check_sender_compliance(&env, &from);
        Self::spend_allowance(&env, &from, &spender, amount);
        Self::burn_balance(&env, &from, amount);
    }

    pub fn decimals(env: Env) -> u32 {
        Self::metadata(&env).decimals
    }

    pub fn name(env: Env) -> String {
        Self::metadata(&env).name
    }

    pub fn symbol(env: Env) -> String {
        Self::metadata(&env).symbol
    }

    pub fn total_supply(env: Env) -> i128 {
        env.storage()
            .instance()
            .get(&DataKey::TotalSupply)
            .unwrap_or(0)
    }

    pub fn get_investor(env: Env, investor: Address) -> Option<InvestorRecord> {
        env.storage().persistent().get(&DataKey::Investor(investor))
    }

    pub fn is_jurisdiction_blocked(env: Env, jurisdiction: u32) -> bool {
        env.storage()
            .persistent()
            .get(&DataKey::BlockedJurisdiction(jurisdiction))
            .unwrap_or(false)
    }

    // --- Internal helpers ---

    fn require_initialized(env: &Env) {
        if !env.storage().instance().has(&DataKey::Admin) {
            panic_with_error!(env, RwaError::NotInitialized);
        }
    }

    fn require_admin(env: &Env, admin: &Address) {
        let configured: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .unwrap_or_else(|| panic_with_error!(env, RwaError::NotInitialized));
        if *admin != configured {
            panic_with_error!(env, RwaError::Unauthorized);
        }
        admin.require_auth();
    }

    fn require_officer(env: &Env, officer: &Address) {
        let configured: Address = env
            .storage()
            .instance()
            .get(&DataKey::Officer)
            .unwrap_or_else(|| panic_with_error!(env, RwaError::NotInitialized));
        if *officer != configured {
            panic_with_error!(env, RwaError::Unauthorized);
        }
        officer.require_auth();
    }

    fn metadata(env: &Env) -> TokenMetadata {
        env.storage()
            .instance()
            .get(&DataKey::Metadata)
            .unwrap_or_else(|| panic_with_error!(env, RwaError::NotInitialized))
    }

    fn is_compliant_account(env: &Env, addr: &Address) -> bool {
        let record = match Self::get_investor(env.clone(), addr.clone()) {
            Some(r) => r,
            None => return false,
        };
        record.verified
            && !record.frozen
            && !Self::is_jurisdiction_blocked(env.clone(), record.jurisdiction)
    }

    fn check_sender_compliance(env: &Env, from: &Address) {
        let record = Self::get_investor(env.clone(), from.clone())
            .unwrap_or_else(|| panic_with_error!(env, RwaError::NotKycVerified));
        if !record.verified {
            panic_with_error!(env, RwaError::NotKycVerified);
        }
        if record.frozen {
            panic_with_error!(env, RwaError::AccountFrozen);
        }
        if Self::is_jurisdiction_blocked(env.clone(), record.jurisdiction) {
            panic_with_error!(env, RwaError::JurisdictionBlocked);
        }
    }

    fn check_receive_compliance(env: &Env, to: &Address, amount: i128) {
        let record = Self::get_investor(env.clone(), to.clone())
            .unwrap_or_else(|| panic_with_error!(env, RwaError::NotKycVerified));
        if !record.verified {
            panic_with_error!(env, RwaError::NotKycVerified);
        }
        if record.frozen {
            panic_with_error!(env, RwaError::AccountFrozen);
        }
        if Self::is_jurisdiction_blocked(env.clone(), record.jurisdiction) {
            panic_with_error!(env, RwaError::JurisdictionBlocked);
        }
        let next_balance = Self::balance(env.clone(), to.clone())
            .checked_add(amount)
            .unwrap_or_else(|| panic_with_error!(env, RwaError::Arithmetic));
        if next_balance > record.holding_cap {
            panic_with_error!(env, RwaError::HoldingCapExceeded);
        }
    }

    fn execute_compliant_transfer(env: &Env, from: &Address, to: &Address, amount: i128) {
        if amount <= 0 {
            panic_with_error!(env, RwaError::InvalidAmount);
        }
        Self::check_sender_compliance(env, from);
        if from != to {
            Self::check_receive_compliance(env, to, amount);
            Self::move_balance(env, from, to, amount);
        }
        env.events().publish(
            (symbol_short!("transfer"), from.clone(), to.clone()),
            amount,
        );
    }

    fn move_balance(env: &Env, from: &Address, to: &Address, amount: i128) {
        let from_bal = Self::balance(env.clone(), from.clone());
        if from_bal < amount {
            panic_with_error!(env, RwaError::InsufficientBalance);
        }
        let next_from = from_bal
            .checked_sub(amount)
            .unwrap_or_else(|| panic_with_error!(env, RwaError::Arithmetic));
        let next_to = Self::balance(env.clone(), to.clone())
            .checked_add(amount)
            .unwrap_or_else(|| panic_with_error!(env, RwaError::Arithmetic));
        env.storage()
            .persistent()
            .set(&DataKey::Balance(from.clone()), &next_from);
        env.storage()
            .persistent()
            .set(&DataKey::Balance(to.clone()), &next_to);
    }

    fn spend_allowance(env: &Env, from: &Address, spender: &Address, amount: i128) {
        if amount <= 0 {
            panic_with_error!(env, RwaError::InvalidAmount);
        }
        let key = DataKey::Allowance(from.clone(), spender.clone());
        let mut val: AllowanceValue = env
            .storage()
            .persistent()
            .get(&key)
            .unwrap_or_else(|| panic_with_error!(env, RwaError::InsufficientAllowance));
        if val.expiration_ledger < env.ledger().sequence() || val.amount < amount {
            panic_with_error!(env, RwaError::InsufficientAllowance);
        }
        val.amount = val
            .amount
            .checked_sub(amount)
            .unwrap_or_else(|| panic_with_error!(env, RwaError::Arithmetic));
        env.storage().persistent().set(&key, &val);
    }

    fn burn_balance(env: &Env, from: &Address, amount: i128) {
        if amount <= 0 {
            panic_with_error!(env, RwaError::InvalidAmount);
        }
        let from_bal = Self::balance(env.clone(), from.clone());
        if from_bal < amount {
            panic_with_error!(env, RwaError::InsufficientBalance);
        }
        let next_from = from_bal
            .checked_sub(amount)
            .unwrap_or_else(|| panic_with_error!(env, RwaError::Arithmetic));
        env.storage()
            .persistent()
            .set(&DataKey::Balance(from.clone()), &next_from);
        let supply = Self::total_supply(env.clone())
            .checked_sub(amount)
            .unwrap_or_else(|| panic_with_error!(env, RwaError::Arithmetic));
        env.storage().instance().set(&DataKey::TotalSupply, &supply);
        env.events()
            .publish((symbol_short!("burn"), from.clone()), amount);
    }
}
