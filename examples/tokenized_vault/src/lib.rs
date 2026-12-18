#![no_std]

//! ERC-4626 style tokenized yield vault with virtual share and asset offsets.
//!
//! Shares are minted and burned against the vault's asset balance. Virtual
//! offsets (`VIRTUAL_SHARES` and `VIRTUAL_ASSETS`) make the first-depositor
//! inflation attack unprofitable: rounding always favours the vault. Deposits
//! and redeem previews round down; mint and withdraw previews round up.

use soroban_sdk::{contract, contracterror, contractimpl, contracttype, token, Address, Env};

/// Virtual share offset: 10^3. A first deposit of 1 stroop mints 1_000 shares.
pub const VIRTUAL_SHARES: u128 = 1_000;
/// Virtual asset offset: 1 stroop.
pub const VIRTUAL_ASSETS: u128 = 1;

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum VaultError {
    AlreadyInitialized = 1,
    NotInitialized = 2,
    InvalidInput = 3,
    Unauthorized = 4,
    InsufficientShares = 5,
    ZeroShares = 6,
    ZeroAssets = 7,
    Overflow = 8,
}

#[contracttype]
#[derive(Clone)]
pub enum DataKey {
    Admin,
    Asset,
    TotalShares,
    ShareBalance(Address),
}

fn ceil_div(numerator: u128, denominator: u128) -> u128 {
    if numerator == 0 {
        return 0;
    }
    (numerator - 1) / denominator + 1
}

/// Convert assets to shares, rounding down (favours the vault on deposit).
pub fn convert_to_shares(
    assets: i128,
    total_assets: i128,
    total_shares: i128,
) -> Result<i128, VaultError> {
    if assets < 0 || total_assets < 0 || total_shares < 0 {
        return Err(VaultError::InvalidInput);
    }
    let numerator = (assets as u128)
        .checked_mul((total_shares as u128) + VIRTUAL_SHARES)
        .ok_or(VaultError::Overflow)?;
    Ok((numerator / (total_assets as u128 + VIRTUAL_ASSETS)) as i128)
}

/// Convert assets to shares, rounding up (used by withdraw previews).
pub fn convert_to_shares_ceil(
    assets: i128,
    total_assets: i128,
    total_shares: i128,
) -> Result<i128, VaultError> {
    if assets < 0 || total_assets < 0 || total_shares < 0 {
        return Err(VaultError::InvalidInput);
    }
    let numerator = (assets as u128)
        .checked_mul((total_shares as u128) + VIRTUAL_SHARES)
        .ok_or(VaultError::Overflow)?;
    Ok(ceil_div(numerator, total_assets as u128 + VIRTUAL_ASSETS) as i128)
}

/// Convert shares to assets, rounding down (used by redeem previews).
pub fn convert_to_assets(
    shares: i128,
    total_assets: i128,
    total_shares: i128,
) -> Result<i128, VaultError> {
    if shares < 0 || total_assets < 0 || total_shares < 0 {
        return Err(VaultError::InvalidInput);
    }
    let numerator = (shares as u128)
        .checked_mul((total_assets as u128) + VIRTUAL_ASSETS)
        .ok_or(VaultError::Overflow)?;
    Ok((numerator / (total_shares as u128 + VIRTUAL_SHARES)) as i128)
}

/// Convert shares to assets, rounding up (used by mint previews).
pub fn convert_to_assets_ceil(
    shares: i128,
    total_assets: i128,
    total_shares: i128,
) -> Result<i128, VaultError> {
    if shares < 0 || total_assets < 0 || total_shares < 0 {
        return Err(VaultError::InvalidInput);
    }
    let numerator = (shares as u128)
        .checked_mul((total_assets as u128) + VIRTUAL_ASSETS)
        .ok_or(VaultError::Overflow)?;
    Ok(ceil_div(numerator, total_shares as u128 + VIRTUAL_SHARES) as i128)
}

fn read_admin(env: &Env) -> Result<Address, VaultError> {
    env.storage()
        .instance()
        .get(&DataKey::Admin)
        .ok_or(VaultError::NotInitialized)
}

fn read_asset(env: &Env) -> Result<Address, VaultError> {
    env.storage()
        .instance()
        .get(&DataKey::Asset)
        .ok_or(VaultError::NotInitialized)
}

fn read_total_shares(env: &Env) -> i128 {
    env.storage()
        .instance()
        .get(&DataKey::TotalShares)
        .unwrap_or(0)
}

fn read_balance(env: &Env, owner: &Address) -> i128 {
    env.storage()
        .persistent()
        .get(&DataKey::ShareBalance(owner.clone()))
        .unwrap_or(0)
}

fn write_balance(env: &Env, owner: &Address, amount: i128) {
    let key = DataKey::ShareBalance(owner.clone());
    if amount <= 0 {
        env.storage().persistent().remove(&key);
    } else {
        env.storage().persistent().set(&key, &amount);
    }
}

fn vault_assets(env: &Env) -> Result<i128, VaultError> {
    let asset = read_asset(env)?;
    Ok(token::Client::new(env, &asset).balance(&env.current_contract_address()))
}

#[contract]
pub struct TokenizedVault;

#[contractimpl]
impl TokenizedVault {
    pub fn initialize(env: Env, admin: Address, asset: Address) -> Result<(), VaultError> {
        if env.storage().instance().has(&DataKey::Admin) {
            return Err(VaultError::AlreadyInitialized);
        }
        env.storage().instance().set(&DataKey::Admin, &admin);
        env.storage().instance().set(&DataKey::Asset, &asset);
        env.storage().instance().set(&DataKey::TotalShares, &0i128);
        Ok(())
    }

    pub fn deposit(env: Env, depositor: Address, assets: i128) -> Result<i128, VaultError> {
        read_admin(&env)?;
        depositor.require_auth();
        if assets <= 0 {
            return Err(VaultError::InvalidInput);
        }
        let total_assets = vault_assets(&env)?;
        let total_shares = read_total_shares(&env);
        let shares = convert_to_shares(assets, total_assets, total_shares)?;
        if shares <= 0 {
            return Err(VaultError::ZeroShares);
        }
        let asset = read_asset(&env)?;
        token::Client::new(&env, &asset).transfer(
            &depositor,
            env.current_contract_address(),
            &assets,
        );
        env.storage()
            .instance()
            .set(&DataKey::TotalShares, &(total_shares + shares));
        write_balance(&env, &depositor, read_balance(&env, &depositor) + shares);
        Ok(shares)
    }

    pub fn mint(env: Env, caller: Address, shares: i128) -> Result<i128, VaultError> {
        read_admin(&env)?;
        caller.require_auth();
        if shares <= 0 {
            return Err(VaultError::InvalidInput);
        }
        let total_assets = vault_assets(&env)?;
        let total_shares = read_total_shares(&env);
        let assets = convert_to_assets_ceil(shares, total_assets, total_shares)?;
        if assets <= 0 {
            return Err(VaultError::ZeroAssets);
        }
        let asset = read_asset(&env)?;
        token::Client::new(&env, &asset).transfer(&caller, env.current_contract_address(), &assets);
        env.storage()
            .instance()
            .set(&DataKey::TotalShares, &(total_shares + shares));
        write_balance(&env, &caller, read_balance(&env, &caller) + shares);
        Ok(assets)
    }

    pub fn withdraw(env: Env, owner: Address, assets: i128) -> Result<i128, VaultError> {
        read_admin(&env)?;
        owner.require_auth();
        if assets <= 0 {
            return Err(VaultError::InvalidInput);
        }
        let total_assets = vault_assets(&env)?;
        let total_shares = read_total_shares(&env);
        let shares = convert_to_shares_ceil(assets, total_assets, total_shares)?;
        if shares <= 0 {
            return Err(VaultError::ZeroShares);
        }
        let balance = read_balance(&env, &owner);
        if shares > balance {
            return Err(VaultError::InsufficientShares);
        }
        write_balance(&env, &owner, balance - shares);
        env.storage()
            .instance()
            .set(&DataKey::TotalShares, &(total_shares - shares));
        let asset = read_asset(&env)?;
        token::Client::new(&env, &asset).transfer(&env.current_contract_address(), &owner, &assets);
        Ok(shares)
    }

    pub fn redeem(env: Env, owner: Address, shares: i128) -> Result<i128, VaultError> {
        read_admin(&env)?;
        owner.require_auth();
        if shares <= 0 {
            return Err(VaultError::InvalidInput);
        }
        let balance = read_balance(&env, &owner);
        if shares > balance {
            return Err(VaultError::InsufficientShares);
        }
        let total_assets = vault_assets(&env)?;
        let total_shares = read_total_shares(&env);
        let assets = convert_to_assets(shares, total_assets, total_shares)?;
        if assets <= 0 {
            return Err(VaultError::ZeroAssets);
        }
        write_balance(&env, &owner, balance - shares);
        env.storage()
            .instance()
            .set(&DataKey::TotalShares, &(total_shares - shares));
        let asset = read_asset(&env)?;
        token::Client::new(&env, &asset).transfer(&env.current_contract_address(), &owner, &assets);
        Ok(assets)
    }

    /// Admin transfers yield into the vault, raising the share price.
    pub fn harvest(env: Env, caller: Address, amount: i128) -> Result<i128, VaultError> {
        let admin = read_admin(&env)?;
        caller.require_auth();
        if caller != admin {
            return Err(VaultError::Unauthorized);
        }
        if amount <= 0 {
            return Err(VaultError::InvalidInput);
        }
        let asset = read_asset(&env)?;
        token::Client::new(&env, &asset).transfer(&caller, env.current_contract_address(), &amount);
        vault_assets(&env)
    }

    pub fn preview_deposit(env: Env, assets: i128) -> Result<i128, VaultError> {
        convert_to_shares(assets, vault_assets(&env)?, read_total_shares(&env))
    }

    pub fn preview_mint(env: Env, shares: i128) -> Result<i128, VaultError> {
        convert_to_assets_ceil(shares, vault_assets(&env)?, read_total_shares(&env))
    }

    pub fn preview_withdraw(env: Env, assets: i128) -> Result<i128, VaultError> {
        convert_to_shares_ceil(assets, vault_assets(&env)?, read_total_shares(&env))
    }

    pub fn preview_redeem(env: Env, shares: i128) -> Result<i128, VaultError> {
        convert_to_assets(shares, vault_assets(&env)?, read_total_shares(&env))
    }

    pub fn total_assets(env: Env) -> Result<i128, VaultError> {
        vault_assets(&env)
    }

    pub fn total_shares(env: Env) -> i128 {
        read_total_shares(&env)
    }

    pub fn share_balance(env: Env, owner: Address) -> i128 {
        read_balance(&env, &owner)
    }

    pub fn asset(env: Env) -> Result<Address, VaultError> {
        read_asset(&env)
    }

    pub fn admin(env: Env) -> Result<Address, VaultError> {
        read_admin(&env)
    }
}
