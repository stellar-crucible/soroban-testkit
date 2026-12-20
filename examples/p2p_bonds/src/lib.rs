#![no_std]

use soroban_sdk::{
    contract, contracterror, contractevent, contractimpl, contracttype, token::TokenClient,
    Address, Env, Map, Symbol,
};

const BPS_DENOMINATOR: i128 = 10_000;

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum Error {
    AlreadyInitialized = 1,
    NotInitialized = 2,
    InvalidAmount = 3,
    InvalidDiscount = 4,
    InvalidMaturity = 5,
    BondNotFound = 6,
    InvalidStatus = 7,
    Unauthorized = 8,
    NotMatured = 9,
    Matured = 10,
}

#[contracttype]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BondStatus {
    Created,
    Active,
    Repaid,
    Liquidated,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Bond {
    pub borrower: Address,
    pub lender: Option<Address>,
    pub face: i128,
    pub collateral: i128,
    pub discount_bps: u32,
    pub maturity: u64,
    pub price: i128,
    pub status: BondStatus,
}

#[contractevent(topics = ["bond", "issued"])]
#[derive(Clone)]
pub struct BondIssued {
    pub id: u64,
    pub borrower: Address,
    pub face: i128,
    pub collateral: i128,
    pub maturity: u64,
}

#[contractevent(topics = ["bond", "funded"])]
#[derive(Clone)]
pub struct BondFunded {
    pub id: u64,
    pub lender: Address,
    pub price: i128,
}

#[contractevent(topics = ["bond", "repaid"])]
#[derive(Clone)]
pub struct BondRepaid {
    pub id: u64,
    pub borrower: Address,
    pub lender: Address,
    pub face: i128,
    pub collateral: i128,
}

#[contractevent(topics = ["bond", "seized"])]
#[derive(Clone)]
pub struct CollateralSeized {
    pub id: u64,
    pub lender: Address,
    pub collateral: i128,
}

#[contract]
pub struct P2pBonds;

fn symbol(env: &Env, name: &str) -> Symbol {
    Symbol::new(env, name)
}

fn instance_i128(env: &Env, name: &str) -> i128 {
    env.storage()
        .instance()
        .get(&symbol(env, name))
        .unwrap_or(0)
}

fn add_instance_i128(env: &Env, name: &str, delta: i128) -> Result<i128, Error> {
    let key = symbol(env, name);
    let next = instance_i128(env, name)
        .checked_add(delta)
        .ok_or(Error::InvalidAmount)?;
    env.storage().instance().set(&key, &next);
    Ok(next)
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

fn token_of(env: &Env) -> Result<Address, Error> {
    env.storage()
        .instance()
        .get(&symbol(env, "token"))
        .ok_or(Error::NotInitialized)
}

fn bonds(env: &Env) -> Map<u64, Bond> {
    env.storage()
        .persistent()
        .get(&symbol(env, "bonds"))
        .unwrap_or_else(|| Map::new(env))
}

fn load_bond(env: &Env, id: u64) -> Result<Bond, Error> {
    bonds(env).get(id).ok_or(Error::BondNotFound)
}

fn store_bond(env: &Env, id: u64, bond: &Bond) {
    let mut map = bonds(env);
    map.set(id, bond.clone());
    env.storage().persistent().set(&symbol(env, "bonds"), &map);
}

#[contractimpl]
impl P2pBonds {
    /// Stores the settlement token. Collateral and principal share this token.
    pub fn init(env: Env, admin: Address, token: Address) -> Result<(), Error> {
        if env
            .storage()
            .instance()
            .get::<_, bool>(&symbol(&env, "initialized"))
            .unwrap_or(false)
        {
            return Err(Error::AlreadyInitialized);
        }
        env.storage()
            .instance()
            .set(&symbol(&env, "initialized"), &true);
        env.storage().instance().set(&symbol(&env, "admin"), &admin);
        env.storage().instance().set(&symbol(&env, "token"), &token);
        env.storage()
            .instance()
            .set(&symbol(&env, "next_id"), &1u64);
        for name in [
            "total_funded",
            "total_repaid",
            "total_collateral_locked",
            "total_collateral_seized",
        ] {
            env.storage().instance().set(&symbol(&env, name), &0i128);
        }
        env.storage()
            .persistent()
            .set(&symbol(&env, "bonds"), &Map::<u64, Bond>::new(&env));
        Ok(())
    }

    /// Borrower locks collateral and offers a discount bond maturing later.
    pub fn issue_bond(
        env: Env,
        borrower: Address,
        face: i128,
        collateral: i128,
        discount_bps: u32,
        maturity: u64,
    ) -> Result<u64, Error> {
        require_initialized(&env)?;
        borrower.require_auth();
        if face <= 0 || collateral <= 0 {
            return Err(Error::InvalidAmount);
        }
        if discount_bps == 0 || discount_bps >= 10_000 {
            return Err(Error::InvalidDiscount);
        }
        if maturity <= env.ledger().timestamp() {
            return Err(Error::InvalidMaturity);
        }
        let price = face
            .checked_mul(BPS_DENOMINATOR - discount_bps as i128)
            .ok_or(Error::InvalidAmount)?
            / BPS_DENOMINATOR;
        if price <= 0 {
            return Err(Error::InvalidAmount);
        }

        let token = token_of(&env)?;
        TokenClient::new(&env, &token).transfer(
            &borrower,
            env.current_contract_address(),
            &collateral,
        );

        let id: u64 = env
            .storage()
            .instance()
            .get(&symbol(&env, "next_id"))
            .unwrap_or(1);
        let bond = Bond {
            borrower: borrower.clone(),
            lender: None,
            face,
            collateral,
            discount_bps,
            maturity,
            price,
            status: BondStatus::Created,
        };
        store_bond(&env, id, &bond);
        env.storage()
            .instance()
            .set(&symbol(&env, "next_id"), &(id + 1));
        add_instance_i128(&env, "total_collateral_locked", collateral)?;

        BondIssued {
            id,
            borrower,
            face,
            collateral,
            maturity,
        }
        .publish(&env);
        Ok(id)
    }

    /// A lender buys the discount bond and the borrower receives the proceeds.
    pub fn underwrite_bond(env: Env, lender: Address, id: u64) -> Result<i128, Error> {
        require_initialized(&env)?;
        lender.require_auth();
        let mut bond = load_bond(&env, id)?;
        if bond.status != BondStatus::Created {
            return Err(Error::InvalidStatus);
        }
        if bond.maturity <= env.ledger().timestamp() {
            return Err(Error::InvalidMaturity);
        }

        let token = token_of(&env)?;
        let token_client = TokenClient::new(&env, &token);
        token_client.transfer(&lender, env.current_contract_address(), &bond.price);
        token_client.transfer(&env.current_contract_address(), &bond.borrower, &bond.price);

        bond.lender = Some(lender.clone());
        bond.status = BondStatus::Active;
        store_bond(&env, id, &bond);
        add_instance_i128(&env, "total_funded", bond.price)?;

        BondFunded {
            id,
            lender,
            price: bond.price,
        }
        .publish(&env);
        Ok(bond.price)
    }

    /// Borrower repays face value (early or at maturity) and recovers collateral.
    pub fn repay_bond(env: Env, borrower: Address, id: u64) -> Result<i128, Error> {
        require_initialized(&env)?;
        borrower.require_auth();
        let mut bond = load_bond(&env, id)?;
        if bond.borrower != borrower {
            return Err(Error::Unauthorized);
        }
        if bond.status != BondStatus::Active {
            return Err(Error::InvalidStatus);
        }
        if env.ledger().timestamp() > bond.maturity {
            return Err(Error::Matured);
        }
        let lender = bond.lender.clone().ok_or(Error::InvalidStatus)?;

        let token = token_of(&env)?;
        let token_client = TokenClient::new(&env, &token);
        token_client.transfer(&borrower, env.current_contract_address(), &bond.face);
        token_client.transfer(&env.current_contract_address(), &lender, &bond.face);
        token_client.transfer(&env.current_contract_address(), &borrower, &bond.collateral);

        bond.status = BondStatus::Repaid;
        store_bond(&env, id, &bond);
        add_instance_i128(&env, "total_repaid", bond.face)?;

        BondRepaid {
            id,
            borrower,
            lender,
            face: bond.face,
            collateral: bond.collateral,
        }
        .publish(&env);
        Ok(bond.face)
    }

    /// After maturity an unpaid bond lets the lender seize the collateral.
    pub fn seize_collateral(env: Env, lender: Address, id: u64) -> Result<i128, Error> {
        require_initialized(&env)?;
        lender.require_auth();
        let mut bond = load_bond(&env, id)?;
        let recorded_lender = bond.lender.clone().ok_or(Error::InvalidStatus)?;
        if recorded_lender != lender {
            return Err(Error::Unauthorized);
        }
        if bond.status != BondStatus::Active {
            return Err(Error::InvalidStatus);
        }
        if env.ledger().timestamp() <= bond.maturity {
            return Err(Error::NotMatured);
        }

        let token = token_of(&env)?;
        TokenClient::new(&env, &token).transfer(
            &env.current_contract_address(),
            &lender,
            &bond.collateral,
        );
        bond.status = BondStatus::Liquidated;
        store_bond(&env, id, &bond);
        add_instance_i128(&env, "total_collateral_seized", bond.collateral)?;

        CollateralSeized {
            id,
            lender,
            collateral: bond.collateral,
        }
        .publish(&env);
        Ok(bond.collateral)
    }

    /// Reads a bond by id.
    pub fn get_bond(env: Env, id: u64) -> Result<Bond, Error> {
        load_bond(&env, id)
    }

    /// Number of bonds issued so far.
    pub fn bond_count(env: Env) -> u64 {
        env.storage()
            .instance()
            .get(&symbol(&env, "next_id"))
            .unwrap_or(1)
            - 1
    }

    pub fn token(env: Env) -> Result<Address, Error> {
        token_of(&env)
    }

    pub fn total_funded(env: Env) -> i128 {
        instance_i128(&env, "total_funded")
    }

    pub fn total_repaid(env: Env) -> i128 {
        instance_i128(&env, "total_repaid")
    }

    pub fn total_collateral_locked(env: Env) -> i128 {
        instance_i128(&env, "total_collateral_locked")
    }

    pub fn total_collateral_seized(env: Env) -> i128 {
        instance_i128(&env, "total_collateral_seized")
    }
}
