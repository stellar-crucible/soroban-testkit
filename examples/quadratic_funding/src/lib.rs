#![no_std]

//! Quadratic funding grant pool and matching round.
//!
//! Donors contribute to registered projects during a funding round. After the
//! deadline, a matching pool is split across projects in proportion to the
//! square of the sum of square roots of individual donations. Each project owner
//! then claims direct donations plus the matched amount in one payout.

use soroban_sdk::{contract, contracterror, contractimpl, contracttype, token, Address, Env};

/// Per-donor, per-project donation cap (in token stroops). Keeps one wallet
/// from dominating the square-root weight of a project.
pub const DONOR_CAP: i128 = 10_000 * ONE;
pub const ONE: i128 = 10_000_000;

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum QfError {
    AlreadyInitialized = 1,
    NotInitialized = 2,
    InvalidInput = 3,
    Unauthorized = 4,
    RoundNotActive = 5,
    RoundStillOpen = 6,
    RoundNotFinalized = 7,
    AlreadyFinalized = 8,
    ProjectExists = 9,
    ProjectNotFound = 10,
    AlreadyClaimed = 11,
    DonorCapExceeded = 12,
    Overflow = 13,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Project {
    pub owner: Address,
    pub direct_donations: i128,
    pub sqrt_sum: u128,
    pub weight: u128,
    pub matching: i128,
    pub claimed: bool,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RoundInfo {
    pub admin: Address,
    pub token: Address,
    pub matching_pool: i128,
    pub start: u64,
    pub end: u64,
    pub finalized: bool,
    pub project_count: u32,
    pub total_weight: u128,
    pub distributed_matching: i128,
    pub total_donated: i128,
}

#[contracttype]
#[derive(Clone)]
pub enum DataKey {
    Admin,
    Token,
    MatchingPool,
    Start,
    End,
    Finalized,
    ProjectCount,
    TotalWeight,
    Distributed,
    TotalDonated,
    Project(u32),
    ProjectIds,
    Donation(u32, Address),
}

/// Integer floor square root using Newton's method.
pub fn isqrt(value: u128) -> u128 {
    if value < 2 {
        return value;
    }
    let mut x = value;
    let mut y = x.div_ceil(2);
    while y < x {
        x = y;
        y = (x + value / x) / 2;
    }
    x
}

/// Quadratic funding weight for a project: (sum of sqrt(donation))^2.
pub fn quadratic_weight(sqrt_sum: u128) -> Option<u128> {
    sqrt_sum.checked_mul(sqrt_sum)
}

/// Split `pool` across project weights with floor rounding. The sum of the
/// returned amounts never exceeds `pool`; the leftover dust stays in escrow.
pub fn matching_for_weight(pool: i128, weight: u128, total_weight: u128) -> i128 {
    if pool <= 0 || weight == 0 || total_weight == 0 {
        return 0;
    }
    if weight >= total_weight {
        return pool;
    }
    let numerator = (pool as u128) * weight;
    (numerator / total_weight) as i128
}

fn read_round(env: &Env) -> Result<RoundInfo, QfError> {
    let admin: Address = env
        .storage()
        .instance()
        .get(&DataKey::Admin)
        .ok_or(QfError::NotInitialized)?;
    Ok(RoundInfo {
        admin,
        token: env.storage().instance().get(&DataKey::Token).unwrap(),
        matching_pool: env
            .storage()
            .instance()
            .get(&DataKey::MatchingPool)
            .unwrap(),
        start: env.storage().instance().get(&DataKey::Start).unwrap(),
        end: env.storage().instance().get(&DataKey::End).unwrap(),
        finalized: env
            .storage()
            .instance()
            .get(&DataKey::Finalized)
            .unwrap_or(false),
        project_count: env
            .storage()
            .instance()
            .get(&DataKey::ProjectCount)
            .unwrap_or(0),
        total_weight: env
            .storage()
            .instance()
            .get(&DataKey::TotalWeight)
            .unwrap_or(0),
        distributed_matching: env
            .storage()
            .instance()
            .get(&DataKey::Distributed)
            .unwrap_or(0),
        total_donated: env
            .storage()
            .instance()
            .get(&DataKey::TotalDonated)
            .unwrap_or(0),
    })
}

fn read_project(env: &Env, project_id: u32) -> Result<Project, QfError> {
    env.storage()
        .persistent()
        .get(&DataKey::Project(project_id))
        .ok_or(QfError::ProjectNotFound)
}

fn write_project(env: &Env, project_id: u32, project: &Project) {
    env.storage()
        .persistent()
        .set(&DataKey::Project(project_id), project);
}

#[contract]
pub struct QuadraticFunding;

#[contractimpl]
impl QuadraticFunding {
    #[allow(clippy::too_many_arguments)]
    pub fn initialize(
        env: Env,
        admin: Address,
        token: Address,
        matching_pool: i128,
        start: u64,
        end: u64,
    ) -> Result<(), QfError> {
        if env.storage().instance().has(&DataKey::Admin) {
            return Err(QfError::AlreadyInitialized);
        }
        if matching_pool <= 0 || end <= start {
            return Err(QfError::InvalidInput);
        }
        env.storage().instance().set(&DataKey::Admin, &admin);
        env.storage().instance().set(&DataKey::Token, &token);
        env.storage()
            .instance()
            .set(&DataKey::MatchingPool, &matching_pool);
        env.storage().instance().set(&DataKey::Start, &start);
        env.storage().instance().set(&DataKey::End, &end);
        env.storage().instance().set(&DataKey::Finalized, &false);
        env.storage().instance().set(&DataKey::ProjectCount, &0u32);
        Ok(())
    }

    pub fn register_project(env: Env, owner: Address, project_id: u32) -> Result<(), QfError> {
        let round = read_round(&env)?;
        owner.require_auth();
        if env.ledger().timestamp() >= round.end {
            return Err(QfError::RoundNotActive);
        }
        if env
            .storage()
            .persistent()
            .has(&DataKey::Project(project_id))
        {
            return Err(QfError::ProjectExists);
        }
        let project = Project {
            owner,
            direct_donations: 0,
            sqrt_sum: 0,
            weight: 0,
            matching: 0,
            claimed: false,
        };
        write_project(&env, project_id, &project);
        let mut ids: soroban_sdk::Vec<u32> = env
            .storage()
            .instance()
            .get(&DataKey::ProjectIds)
            .unwrap_or_else(|| soroban_sdk::Vec::new(&env));
        ids.push_back(project_id);
        env.storage().instance().set(&DataKey::ProjectIds, &ids);
        env.storage()
            .instance()
            .set(&DataKey::ProjectCount, &(round.project_count + 1));
        Ok(())
    }

    pub fn donate(
        env: Env,
        donor: Address,
        project_id: u32,
        amount: i128,
    ) -> Result<i128, QfError> {
        let round = read_round(&env)?;
        donor.require_auth();
        let now = env.ledger().timestamp();
        if now < round.start || now >= round.end {
            return Err(QfError::RoundNotActive);
        }
        if amount <= 0 {
            return Err(QfError::InvalidInput);
        }
        let mut project = read_project(&env, project_id)?;
        let key = DataKey::Donation(project_id, donor.clone());
        let previous: i128 = env.storage().persistent().get(&key).unwrap_or(0);
        let new_total = previous.checked_add(amount).ok_or(QfError::Overflow)?;
        if new_total > DONOR_CAP {
            return Err(QfError::DonorCapExceeded);
        }

        let sqrt_amount = isqrt(amount as u128);
        project.sqrt_sum = project
            .sqrt_sum
            .checked_add(sqrt_amount)
            .ok_or(QfError::Overflow)?;
        project.direct_donations = project
            .direct_donations
            .checked_add(amount)
            .ok_or(QfError::Overflow)?;
        write_project(&env, project_id, &project);
        env.storage().persistent().set(&key, &new_total);
        env.storage().instance().set(
            &DataKey::TotalDonated,
            &(round
                .total_donated
                .checked_add(amount)
                .ok_or(QfError::Overflow)?),
        );

        token::Client::new(&env, &round.token).transfer(
            &donor,
            env.current_contract_address(),
            &amount,
        );
        Ok(new_total)
    }

    pub fn finalize(env: Env) -> Result<RoundInfo, QfError> {
        let mut round = read_round(&env)?;
        if round.finalized {
            return Err(QfError::AlreadyFinalized);
        }
        if env.ledger().timestamp() < round.end {
            return Err(QfError::RoundStillOpen);
        }

        let ids: soroban_sdk::Vec<u32> = env
            .storage()
            .instance()
            .get(&DataKey::ProjectIds)
            .unwrap_or_else(|| soroban_sdk::Vec::new(&env));

        let mut total_weight: u128 = 0;
        for id in ids.iter() {
            let mut project = read_project(&env, id)?;
            let weight = quadratic_weight(project.sqrt_sum).ok_or(QfError::Overflow)?;
            project.weight = weight;
            write_project(&env, id, &project);
            total_weight = total_weight.checked_add(weight).ok_or(QfError::Overflow)?;
        }

        let mut distributed: i128 = 0;
        for id in ids.iter() {
            let mut project = read_project(&env, id)?;
            let matching = matching_for_weight(round.matching_pool, project.weight, total_weight);
            project.matching = matching;
            write_project(&env, id, &project);
            distributed = distributed.checked_add(matching).ok_or(QfError::Overflow)?;
        }

        round.finalized = true;
        round.total_weight = total_weight;
        round.distributed_matching = distributed;
        env.storage().instance().set(&DataKey::Finalized, &true);
        env.storage()
            .instance()
            .set(&DataKey::TotalWeight, &total_weight);
        env.storage()
            .instance()
            .set(&DataKey::Distributed, &distributed);
        Ok(round)
    }

    pub fn claim(env: Env, project_id: u32) -> Result<i128, QfError> {
        let round = read_round(&env)?;
        if !round.finalized {
            return Err(QfError::RoundNotFinalized);
        }
        let mut project = read_project(&env, project_id)?;
        project.owner.require_auth();
        if project.claimed {
            return Err(QfError::AlreadyClaimed);
        }
        let payout = project
            .direct_donations
            .checked_add(project.matching)
            .ok_or(QfError::Overflow)?;
        if payout > 0 {
            token::Client::new(&env, &round.token).transfer(
                &env.current_contract_address(),
                &project.owner,
                &payout,
            );
        }
        project.claimed = true;
        write_project(&env, project_id, &project);
        Ok(payout)
    }

    pub fn round(env: Env) -> Result<RoundInfo, QfError> {
        read_round(&env)
    }

    pub fn project(env: Env, project_id: u32) -> Option<Project> {
        env.storage()
            .persistent()
            .get(&DataKey::Project(project_id))
    }

    pub fn donation(env: Env, project_id: u32, donor: Address) -> i128 {
        env.storage()
            .persistent()
            .get(&DataKey::Donation(project_id, donor))
            .unwrap_or(0)
    }
}
