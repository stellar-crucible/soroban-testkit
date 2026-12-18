//! Multilateral netting clearinghouse.
//!
//! Participants submit bilateral obligations (debtor owes creditor an amount of a
//! token). The clearinghouse computes net positions per participant per token,
//! validates that nets sum to zero, and executes settlement by transferring only
//! the net amounts. This conserves tokens and reduces the number of transfers.

#![no_std]

use soroban_sdk::{contract, contracterror, contractimpl, contracttype, token, Address, Env, Vec};

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum ClearingError {
    AlreadyInitialized = 1,
    NotInitialized = 2,
    Unauthorized = 3,
    InvalidAmount = 4,
    InvalidConfig = 5,
    ObligationNotFound = 6,
    AlreadySettled = 7,
    NotSettled = 8,
    NetMismatch = 9,
    NothingToSettle = 10,
    DuplicateObligation = 11,
    ArithmeticOverflow = 12,
    SelfObligation = 13,
}

/// A submitted obligation: debtor owes creditor `amount` of `token`.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Obligation {
    pub id: u64,
    pub debtor: Address,
    pub creditor: Address,
    pub token: Address,
    pub amount: i128,
    pub settled: bool,
}

/// Net position for a participant in a token.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NetPosition {
    pub participant: Address,
    pub token: Address,
    /// Positive = receives, negative = pays.
    pub net: i128,
}

#[contracttype]
#[derive(Clone)]
pub enum DataKey {
    Admin,
    NextId,
    Obligation(u64),
    ObligationIds,
    Settled,
}

fn read_admin(env: &Env) -> Result<Address, ClearingError> {
    env.storage()
        .instance()
        .get(&DataKey::Admin)
        .ok_or(ClearingError::NotInitialized)
}
fn read_next_id(env: &Env) -> u64 {
    env.storage()
        .instance()
        .get(&DataKey::NextId)
        .unwrap_or(0u64)
}
fn write_next_id(env: &Env, v: u64) {
    env.storage().instance().set(&DataKey::NextId, &v);
}
fn read_ids(env: &Env) -> Vec<u64> {
    env.storage()
        .persistent()
        .get(&DataKey::ObligationIds)
        .unwrap_or(Vec::new(env))
}
fn write_ids(env: &Env, ids: &Vec<u64>) {
    env.storage().persistent().set(&DataKey::ObligationIds, ids);
}
fn read_obligation(env: &Env, id: u64) -> Result<Obligation, ClearingError> {
    env.storage()
        .persistent()
        .get(&DataKey::Obligation(id))
        .ok_or(ClearingError::ObligationNotFound)
}
fn write_obligation(env: &Env, o: &Obligation) {
    env.storage()
        .persistent()
        .set(&DataKey::Obligation(o.id), o);
}
fn is_settled(env: &Env) -> bool {
    env.storage()
        .instance()
        .get(&DataKey::Settled)
        .unwrap_or(false)
}
fn set_settled(env: &Env, v: bool) {
    env.storage().instance().set(&DataKey::Settled, &v);
}

fn require_positive(amount: i128) -> Result<(), ClearingError> {
    if amount <= 0 {
        return Err(ClearingError::InvalidAmount);
    }
    Ok(())
}

/// Compute net position for `participant` in `token` across obligations.
pub fn compute_net(
    env: &Env,
    ids: &Vec<u64>,
    participant: &Address,
    token_addr: &Address,
) -> Result<i128, ClearingError> {
    let mut net: i128 = 0;
    let mut i = 0;
    while i < ids.len() {
        let id = ids.get(i).unwrap();
        let o = read_obligation(env, id)?;
        if &o.token == token_addr {
            if &o.creditor == participant {
                net = net
                    .checked_add(o.amount)
                    .ok_or(ClearingError::ArithmeticOverflow)?;
            }
            if &o.debtor == participant {
                net = net
                    .checked_sub(o.amount)
                    .ok_or(ClearingError::ArithmeticOverflow)?;
            }
        }
        i += 1;
    }
    Ok(net)
}

/// Validate zero-sum: sum of all nets for a token across given participants is 0.
pub fn validate_zero_sum(nets: &Vec<i128>) -> bool {
    let mut sum: i128 = 0;
    let mut i = 0;
    while i < nets.len() {
        sum = match sum.checked_add(nets.get(i).unwrap()) {
            Some(v) => v,
            None => return false,
        };
        i += 1;
    }
    sum == 0
}

#[contract]
pub struct NettingClearinghouse;

#[contractimpl]
impl NettingClearinghouse {
    pub fn initialize(env: Env, admin: Address) -> Result<(), ClearingError> {
        if env.storage().instance().has(&DataKey::Admin) {
            return Err(ClearingError::AlreadyInitialized);
        }
        env.storage().instance().set(&DataKey::Admin, &admin);
        write_next_id(&env, 0);
        set_settled(&env, false);
        Ok(())
    }

    pub fn admin(env: Env) -> Result<Address, ClearingError> {
        read_admin(&env)
    }

    /// Submit an obligation. Debtor must authorize.
    pub fn submit_obligation(
        env: Env,
        debtor: Address,
        creditor: Address,
        token: Address,
        amount: i128,
    ) -> Result<Obligation, ClearingError> {
        debtor.require_auth();
        require_positive(amount)?;
        if debtor == creditor {
            return Err(ClearingError::SelfObligation);
        }
        if is_settled(&env) {
            return Err(ClearingError::AlreadySettled);
        }
        let id = read_next_id(&env);
        let o = Obligation {
            id,
            debtor,
            creditor,
            token,
            amount,
            settled: false,
        };
        write_obligation(&env, &o);
        let mut ids = read_ids(&env);
        ids.push_back(id);
        write_ids(&env, &ids);
        write_next_id(&env, id + 1);
        Ok(o)
    }

    pub fn get_obligation(env: Env, id: u64) -> Result<Obligation, ClearingError> {
        read_obligation(&env, id)
    }

    pub fn obligation_count(env: Env) -> u32 {
        read_ids(&env).len()
    }

    /// Compute net position for a participant/token.
    pub fn net_position(
        env: Env,
        participant: Address,
        token: Address,
    ) -> Result<i128, ClearingError> {
        let ids = read_ids(&env);
        compute_net(&env, &ids, &participant, &token)
    }

    /// Settle all obligations for a given token across given participants.
    /// Admin triggers settlement. For each participant with negative net, pulls funds.
    /// For each with positive net, pays funds. Validates zero-sum first.
    pub fn settle(
        env: Env,
        token_addr: Address,
        participants: Vec<Address>,
    ) -> Result<Vec<NetPosition>, ClearingError> {
        let admin = read_admin(&env)?;
        admin.require_auth();
        if is_settled(&env) {
            return Err(ClearingError::AlreadySettled);
        }
        let ids = read_ids(&env);
        if ids.is_empty() {
            return Err(ClearingError::NothingToSettle);
        }
        // Compute nets.
        let mut nets: Vec<i128> = Vec::new(&env);
        let mut positions: Vec<NetPosition> = Vec::new(&env);
        let mut i = 0u32;
        while i < participants.len() {
            let p = participants.get(i).unwrap();
            let net = compute_net(&env, &ids, &p, &token_addr)?;
            nets.push_back(net);
            positions.push_back(NetPosition {
                participant: p,
                token: token_addr.clone(),
                net,
            });
            i += 1;
        }
        if !validate_zero_sum(&nets) {
            return Err(ClearingError::NetMismatch);
        }
        // Execute transfers: debtors (negative net) pay into contract, then creditors paid out.
        let t = token::Client::new(&env, &token_addr);
        // Pull from net debtors.
        i = 0;
        while i < positions.len() {
            let pos = positions.get(i).unwrap();
            if pos.net < 0 {
                let pay = -pos.net;
                t.transfer(&pos.participant, env.current_contract_address(), &pay);
            }
            i += 1;
        }
        // Pay net creditors.
        i = 0;
        while i < positions.len() {
            let pos = positions.get(i).unwrap();
            if pos.net > 0 {
                t.transfer(&env.current_contract_address(), &pos.participant, &pos.net);
            }
            i += 1;
        }
        // Mark obligations settled (for this simple single-batch example mark all).
        i = 0;
        while i < ids.len() {
            let id = ids.get(i).unwrap();
            let mut o = read_obligation(&env, id)?;
            if o.token == token_addr {
                o.settled = true;
                write_obligation(&env, &o);
            }
            i += 1;
        }
        set_settled(&env, true);
        Ok(positions)
    }

    pub fn is_settled(env: Env) -> bool {
        is_settled(&env)
    }
}
