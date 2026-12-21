#![no_std]

use soroban_sdk::auth::{Context, CustomAccountInterface};
use soroban_sdk::crypto::Hash;
use soroban_sdk::{
    contract, contracterror, contractevent, contractimpl, contracttype, token::TokenClient,
    Address, Bytes, BytesN, Env, Map, Symbol, Vec,
};

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum Error {
    AlreadyInitialized = 1,
    NotInitialized = 2,
    InvalidSignature = 3,
    InvalidSigner = 4,
    InvalidAmount = 5,
    InvalidExpiry = 6,
    InvalidDelay = 7,
    SessionExists = 8,
    SessionNotFound = 9,
    SessionRevoked = 10,
    SessionExpired = 11,
    SpendCapExceeded = 12,
    NotGuardian = 13,
    AlreadyApproved = 14,
    RecoveryNotActive = 15,
    RecoveryNotReady = 16,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Signature {
    Owner(BytesN<32>, BytesN<32>),
    Session(BytesN<32>, BytesN<32>),
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Session {
    pub limit: i128,
    pub spent: i128,
    pub expires_at: u64,
    pub revoked: bool,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Recovery {
    pub proposed_signer: Option<BytesN<32>>,
    pub approvals: Vec<Address>,
    pub execute_after: Option<u64>,
}

#[contractevent(topics = ["account", "initialized"])]
#[derive(Clone)]
pub struct AccountInitialized {
    pub owner: BytesN<32>,
    pub threshold: u32,
    pub delay: u64,
}

#[contractevent(topics = ["account", "session_created"])]
#[derive(Clone)]
pub struct SessionCreated {
    pub key: BytesN<32>,
    pub limit: i128,
    pub expires_at: u64,
}

#[contractevent(topics = ["account", "session_revoked"])]
#[derive(Clone)]
pub struct SessionRevoked {
    pub key: BytesN<32>,
}

#[contractevent(topics = ["account", "spent"])]
#[derive(Clone)]
pub struct Spent {
    pub key: BytesN<32>,
    pub recipient: Address,
    pub amount: i128,
    pub spent: i128,
}

#[contractevent(topics = ["account", "signer_rotated"])]
#[derive(Clone)]
pub struct SignerRotated {
    pub old_key: BytesN<32>,
    pub new_key: BytesN<32>,
}

#[contractevent(topics = ["account", "recovery_approved"])]
#[derive(Clone)]
pub struct RecoveryApproved {
    pub guardian: Address,
    pub new_signer: BytesN<32>,
    pub approvals: u32,
}

#[contractevent(topics = ["account", "recovery_executed"])]
#[derive(Clone)]
pub struct RecoveryExecuted {
    pub old_key: BytesN<32>,
    pub new_key: BytesN<32>,
}

#[contractevent(topics = ["account", "recovery_cancelled"])]
#[derive(Clone)]
pub struct RecoveryCancelled {
    pub proposed_signer: BytesN<32>,
}

#[contract]
pub struct SmartAccount;

fn symbol(env: &Env, name: &str) -> Symbol {
    Symbol::new(env, name)
}

fn require_initialized(env: &Env) -> Result<(), Error> {
    if env
        .storage()
        .instance()
        .get::<_, bool>(&symbol(env, "initialized"))
        .unwrap_or(false)
    {
        Ok(())
    } else {
        Err(Error::NotInitialized)
    }
}

fn load_owner_key(env: &Env) -> Result<BytesN<32>, Error> {
    env.storage()
        .instance()
        .get(&symbol(env, "owner"))
        .ok_or(Error::NotInitialized)
}

fn token_of(env: &Env) -> Result<Address, Error> {
    env.storage()
        .instance()
        .get(&symbol(env, "token"))
        .ok_or(Error::NotInitialized)
}

fn sessions(env: &Env) -> Map<BytesN<32>, Session> {
    env.storage()
        .persistent()
        .get(&symbol(env, "sessions"))
        .unwrap_or_else(|| Map::new(env))
}

fn load_session(env: &Env, key: &BytesN<32>) -> Result<Session, Error> {
    sessions(env).get(key.clone()).ok_or(Error::SessionNotFound)
}

fn store_session(env: &Env, key: &BytesN<32>, session: &Session) {
    let mut map = sessions(env);
    map.set(key.clone(), session.clone());
    env.storage()
        .persistent()
        .set(&symbol(env, "sessions"), &map);
}

fn load_recovery(env: &Env) -> Recovery {
    env.storage()
        .instance()
        .get(&symbol(env, "recovery"))
        .unwrap_or(Recovery {
            proposed_signer: None,
            approvals: Vec::new(env),
            execute_after: None,
        })
}

fn store_recovery(env: &Env, recovery: &Recovery) {
    env.storage()
        .instance()
        .set(&symbol(env, "recovery"), recovery);
}

/// The signing digest for a key over a payload: `sha256(key || payload)`.
fn digest_bytes(env: &Env, key: &BytesN<32>, payload: &BytesN<32>) -> BytesN<32> {
    let mut data = [0u8; 64];
    data[..32].copy_from_slice(&key.to_array());
    data[32..].copy_from_slice(&payload.to_array());
    env.crypto()
        .sha256(&Bytes::from_slice(env, &data))
        .to_bytes()
}

fn verify_signature(
    env: &Env,
    key: &BytesN<32>,
    payload: &BytesN<32>,
    digest: &BytesN<32>,
) -> Result<(), Error> {
    if digest_bytes(env, key, payload) != *digest {
        return Err(Error::InvalidSignature);
    }
    Ok(())
}

#[contractimpl]
impl SmartAccount {
    /// Sets the owner key, guardian set, settlement token and recovery delay.
    pub fn init(
        env: Env,
        owner: BytesN<32>,
        guardians: Vec<Address>,
        token: Address,
        delay: u64,
    ) -> Result<(), Error> {
        if env
            .storage()
            .instance()
            .get::<_, bool>(&symbol(&env, "initialized"))
            .unwrap_or(false)
        {
            return Err(Error::AlreadyInitialized);
        }
        if guardians.is_empty() {
            return Err(Error::InvalidDelay);
        }
        if delay == 0 {
            return Err(Error::InvalidDelay);
        }
        let threshold = guardians.len() / 2 + 1;
        env.storage()
            .instance()
            .set(&symbol(&env, "initialized"), &true);
        env.storage().instance().set(&symbol(&env, "owner"), &owner);
        env.storage().instance().set(&symbol(&env, "token"), &token);
        env.storage()
            .instance()
            .set(&symbol(&env, "guardians"), &guardians);
        env.storage()
            .instance()
            .set(&symbol(&env, "threshold"), &threshold);
        env.storage().instance().set(&symbol(&env, "delay"), &delay);
        env.storage().instance().set(
            &symbol(&env, "recovery"),
            &Recovery {
                proposed_signer: None,
                approvals: Vec::new(&env),
                execute_after: None,
            },
        );
        env.storage().persistent().set(
            &symbol(&env, "sessions"),
            &Map::<BytesN<32>, Session>::new(&env),
        );

        AccountInitialized {
            owner,
            threshold,
            delay,
        }
        .publish(&env);
        Ok(())
    }

    /// Returns the digest a key must produce for `payload`.
    pub fn auth_digest(env: Env, key: BytesN<32>, payload: BytesN<32>) -> BytesN<32> {
        digest_bytes(&env, &key, &payload)
    }

    /// Validates an owner or session signature. `__check_auth` delegates here.
    pub fn verify_auth(env: Env, payload: BytesN<32>, signature: Signature) -> Result<(), Error> {
        require_initialized(&env)?;
        match signature {
            Signature::Owner(key, digest) => {
                if key != load_owner_key(&env)? {
                    return Err(Error::InvalidSigner);
                }
                verify_signature(&env, &key, &payload, &digest)
            }
            Signature::Session(key, digest) => {
                let session = load_session(&env, &key)?;
                verify_signature(&env, &key, &payload, &digest)?;
                if session.revoked {
                    return Err(Error::SessionRevoked);
                }
                if env.ledger().timestamp() >= session.expires_at {
                    return Err(Error::SessionExpired);
                }
                Ok(())
            }
        }
    }

    /// Owner creates a scoped session key with a spend cap and expiry.
    pub fn create_session(
        env: Env,
        owner_key: BytesN<32>,
        payload: BytesN<32>,
        signature: Signature,
        session_key: BytesN<32>,
        limit: i128,
        expires_at: u64,
    ) -> Result<(), Error> {
        require_initialized(&env)?;
        let stored_owner = load_owner_key(&env)?;
        if owner_key != stored_owner {
            return Err(Error::InvalidSigner);
        }
        match signature {
            Signature::Owner(key, digest) => {
                if key != stored_owner {
                    return Err(Error::InvalidSigner);
                }
                verify_signature(&env, &key, &payload, &digest)?;
            }
            _ => return Err(Error::InvalidSignature),
        }
        if limit <= 0 {
            return Err(Error::InvalidAmount);
        }
        if expires_at <= env.ledger().timestamp() {
            return Err(Error::InvalidExpiry);
        }
        if sessions(&env).contains_key(session_key.clone()) {
            return Err(Error::SessionExists);
        }
        store_session(
            &env,
            &session_key,
            &Session {
                limit,
                spent: 0,
                expires_at,
                revoked: false,
            },
        );
        SessionCreated {
            key: session_key,
            limit,
            expires_at,
        }
        .publish(&env);
        Ok(())
    }

    /// Owner revokes a session key before its expiry.
    pub fn revoke_session(
        env: Env,
        owner_key: BytesN<32>,
        payload: BytesN<32>,
        signature: Signature,
        session_key: BytesN<32>,
    ) -> Result<(), Error> {
        require_initialized(&env)?;
        let stored_owner = load_owner_key(&env)?;
        if owner_key != stored_owner {
            return Err(Error::InvalidSigner);
        }
        match signature {
            Signature::Owner(key, digest) => {
                if key != stored_owner {
                    return Err(Error::InvalidSigner);
                }
                verify_signature(&env, &key, &payload, &digest)?;
            }
            _ => return Err(Error::InvalidSignature),
        }
        let mut session = load_session(&env, &session_key)?;
        session.revoked = true;
        store_session(&env, &session_key, &session);
        SessionRevoked { key: session_key }.publish(&env);
        Ok(())
    }

    /// Session key spends from the account up to its cap before expiry.
    pub fn spend(
        env: Env,
        session_key: BytesN<32>,
        recipient: Address,
        amount: i128,
    ) -> Result<i128, Error> {
        require_initialized(&env)?;
        if amount <= 0 {
            return Err(Error::InvalidAmount);
        }
        let mut session = load_session(&env, &session_key)?;
        if session.revoked {
            return Err(Error::SessionRevoked);
        }
        if env.ledger().timestamp() >= session.expires_at {
            return Err(Error::SessionExpired);
        }
        let next_spent = session
            .spent
            .checked_add(amount)
            .ok_or(Error::SpendCapExceeded)?;
        if next_spent > session.limit {
            return Err(Error::SpendCapExceeded);
        }
        session.spent = next_spent;
        store_session(&env, &session_key, &session);

        let token = token_of(&env)?;
        TokenClient::new(&env, &token).transfer(
            &env.current_contract_address(),
            &recipient,
            &amount,
        );
        Spent {
            key: session_key,
            recipient,
            amount,
            spent: next_spent,
        }
        .publish(&env);
        Ok(next_spent)
    }

    /// Owner rotates the primary signer key.
    pub fn rotate_signer(
        env: Env,
        owner_key: BytesN<32>,
        payload: BytesN<32>,
        signature: Signature,
        new_key: BytesN<32>,
    ) -> Result<(), Error> {
        require_initialized(&env)?;
        let stored_owner = load_owner_key(&env)?;
        if owner_key != stored_owner {
            return Err(Error::InvalidSigner);
        }
        match signature {
            Signature::Owner(key, digest) => {
                if key != stored_owner {
                    return Err(Error::InvalidSigner);
                }
                verify_signature(&env, &key, &payload, &digest)?;
            }
            _ => return Err(Error::InvalidSignature),
        }
        if new_key == stored_owner {
            return Err(Error::InvalidSigner);
        }
        env.storage()
            .instance()
            .set(&symbol(&env, "owner"), &new_key);
        SignerRotated {
            old_key: stored_owner,
            new_key,
        }
        .publish(&env);
        Ok(())
    }

    /// A guardian approves replacing the owner key with `new_signer`.
    pub fn approve_recovery(
        env: Env,
        guardian: Address,
        new_signer: BytesN<32>,
    ) -> Result<u32, Error> {
        require_initialized(&env)?;
        guardian.require_auth();
        let guardians: Vec<Address> = env
            .storage()
            .instance()
            .get(&symbol(&env, "guardians"))
            .unwrap_or_else(|| Vec::new(&env));
        if !guardians.contains(&guardian) {
            return Err(Error::NotGuardian);
        }
        if new_signer == load_owner_key(&env)? {
            return Err(Error::InvalidSigner);
        }
        let mut recovery = load_recovery(&env);
        if recovery.proposed_signer.as_ref() != Some(&new_signer) {
            recovery.proposed_signer = Some(new_signer.clone());
            recovery.approvals = Vec::new(&env);
            recovery.execute_after = None;
        }
        if recovery.approvals.contains(&guardian) {
            return Err(Error::AlreadyApproved);
        }
        recovery.approvals.push_back(guardian.clone());
        let count = recovery.approvals.len();
        let threshold: u32 = env
            .storage()
            .instance()
            .get(&symbol(&env, "threshold"))
            .unwrap_or(1);
        if count >= threshold && recovery.execute_after.is_none() {
            let delay: u64 = env
                .storage()
                .instance()
                .get(&symbol(&env, "delay"))
                .unwrap_or(0);
            recovery.execute_after = Some(env.ledger().timestamp().saturating_add(delay));
        }
        store_recovery(&env, &recovery);

        RecoveryApproved {
            guardian,
            new_signer,
            approvals: count,
        }
        .publish(&env);
        Ok(count)
    }

    /// Executes an approved recovery after the delay has elapsed.
    pub fn execute_recovery(env: Env, new_signer: BytesN<32>) -> Result<(), Error> {
        require_initialized(&env)?;
        let recovery = load_recovery(&env);
        if recovery.proposed_signer.as_ref() != Some(&new_signer) {
            return Err(Error::RecoveryNotActive);
        }
        let ready_at = recovery.execute_after.ok_or(Error::RecoveryNotReady)?;
        if env.ledger().timestamp() < ready_at {
            return Err(Error::RecoveryNotReady);
        }
        let old_key = load_owner_key(&env)?;
        env.storage()
            .instance()
            .set(&symbol(&env, "owner"), &new_signer);
        store_recovery(
            &env,
            &Recovery {
                proposed_signer: None,
                approvals: Vec::new(&env),
                execute_after: None,
            },
        );
        RecoveryExecuted {
            old_key,
            new_key: new_signer,
        }
        .publish(&env);
        Ok(())
    }

    /// Owner cancels a pending recovery proposal.
    pub fn cancel_recovery(
        env: Env,
        owner_key: BytesN<32>,
        payload: BytesN<32>,
        signature: Signature,
    ) -> Result<(), Error> {
        require_initialized(&env)?;
        let stored_owner = load_owner_key(&env)?;
        if owner_key != stored_owner {
            return Err(Error::InvalidSigner);
        }
        match signature {
            Signature::Owner(key, digest) => {
                if key != stored_owner {
                    return Err(Error::InvalidSigner);
                }
                verify_signature(&env, &key, &payload, &digest)?;
            }
            _ => return Err(Error::InvalidSignature),
        }
        let recovery = load_recovery(&env);
        let proposed = recovery.proposed_signer.ok_or(Error::RecoveryNotActive)?;
        store_recovery(
            &env,
            &Recovery {
                proposed_signer: None,
                approvals: Vec::new(&env),
                execute_after: None,
            },
        );
        RecoveryCancelled {
            proposed_signer: proposed,
        }
        .publish(&env);
        Ok(())
    }

    pub fn owner(env: Env) -> Result<BytesN<32>, Error> {
        load_owner_key(&env)
    }

    pub fn token(env: Env) -> Result<Address, Error> {
        token_of(&env)
    }

    pub fn guardians(env: Env) -> Vec<Address> {
        env.storage()
            .instance()
            .get(&symbol(&env, "guardians"))
            .unwrap_or_else(|| Vec::new(&env))
    }

    pub fn threshold(env: Env) -> u32 {
        env.storage()
            .instance()
            .get(&symbol(&env, "threshold"))
            .unwrap_or(0)
    }

    pub fn recovery_delay(env: Env) -> u64 {
        env.storage()
            .instance()
            .get(&symbol(&env, "delay"))
            .unwrap_or(0)
    }

    pub fn session(env: Env, key: BytesN<32>) -> Result<Session, Error> {
        load_session(&env, &key)
    }

    pub fn recovery(env: Env) -> Recovery {
        load_recovery(&env)
    }
}

#[contractimpl]
impl CustomAccountInterface for SmartAccount {
    type Signature = Signature;
    type Error = Error;

    fn __check_auth(
        env: Env,
        signature_payload: Hash<32>,
        signatures: Self::Signature,
        _auth_contexts: Vec<Context>,
    ) -> Result<(), Error> {
        Self::verify_auth(env, signature_payload.to_bytes(), signatures)
    }
}
