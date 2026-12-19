#![no_std]

use soroban_sdk::{
    contract, contracterror, contractevent, contractimpl, token::TokenClient, Address, Env, Map,
    Symbol, Vec,
};

/// Basis points that make up a whole schedule.
pub const TOTAL_SHARES: u32 = 10_000;

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum Error {
    AlreadyInitialized = 1,
    NotInitialized = 2,
    InvalidSchedule = 3,
    UnknownShareholder = 4,
    InvalidAmount = 5,
    NothingToClaim = 6,
}

#[contractevent(topics = ["royalty", "configured"])]
#[derive(Clone)]
pub struct Configured {
    pub admin: Address,
    pub shareholder_count: u32,
}

#[contractevent(topics = ["royalty", "deposited"])]
#[derive(Clone)]
pub struct Deposited {
    pub from: Address,
    pub amount: i128,
    pub total: i128,
}

#[contractevent(topics = ["royalty", "claimed"])]
#[derive(Clone)]
pub struct Claimed {
    pub holder: Address,
    pub amount: i128,
    pub total_claimed: i128,
}

#[contract]
pub struct RoyaltySplitter;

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

fn token_of(env: &Env) -> Result<Address, Error> {
    env.storage()
        .instance()
        .get(&symbol(env, "token"))
        .ok_or(Error::NotInitialized)
}

fn shares_of(env: &Env) -> Map<Address, u32> {
    env.storage()
        .persistent()
        .get(&symbol(env, "shares"))
        .unwrap_or_else(|| Map::new(env))
}

fn claimed_map(env: &Env) -> Map<Address, i128> {
    env.storage()
        .persistent()
        .get(&symbol(env, "claimed"))
        .unwrap_or_else(|| Map::new(env))
}

#[contractimpl]
impl RoyaltySplitter {
    /// Sets the token and the basis-point schedule. Shares must sum to 10,000.
    pub fn init(
        env: Env,
        admin: Address,
        token: Address,
        shareholders: Vec<(Address, u32)>,
    ) -> Result<(), Error> {
        if env
            .storage()
            .instance()
            .get::<_, bool>(&symbol(&env, "initialized"))
            .unwrap_or(false)
        {
            return Err(Error::AlreadyInitialized);
        }
        if shareholders.is_empty() {
            return Err(Error::InvalidSchedule);
        }

        let mut shares: Map<Address, u32> = Map::new(&env);
        let mut total: u32 = 0;
        for entry in shareholders.iter() {
            let (holder, bps) = entry;
            if bps == 0 || shares.contains_key(holder.clone()) {
                return Err(Error::InvalidSchedule);
            }
            total = total.checked_add(bps).ok_or(Error::InvalidSchedule)?;
            shares.set(holder, bps);
        }
        if total != TOTAL_SHARES {
            return Err(Error::InvalidSchedule);
        }

        let count = shares.len();
        env.storage()
            .instance()
            .set(&symbol(&env, "initialized"), &true);
        env.storage().instance().set(&symbol(&env, "admin"), &admin);
        env.storage().instance().set(&symbol(&env, "token"), &token);
        env.storage()
            .instance()
            .set(&symbol(&env, "total_deposits"), &0i128);
        env.storage()
            .instance()
            .set(&symbol(&env, "total_claimed"), &0i128);
        env.storage()
            .persistent()
            .set(&symbol(&env, "shares"), &shares);
        env.storage()
            .persistent()
            .set(&symbol(&env, "claimed"), &Map::<Address, i128>::new(&env));

        Configured {
            admin,
            shareholder_count: count,
        }
        .publish(&env);
        Ok(())
    }

    /// Pulls `amount` of the revenue token from `from` into the splitter.
    pub fn deposit(env: Env, from: Address, amount: i128) -> Result<i128, Error> {
        require_initialized(&env)?;
        if amount <= 0 {
            return Err(Error::InvalidAmount);
        }
        from.require_auth();

        let token = token_of(&env)?;
        TokenClient::new(&env, &token).transfer(&from, env.current_contract_address(), &amount);

        let total_key = symbol(&env, "total_deposits");
        let previous: i128 = env.storage().instance().get(&total_key).unwrap_or(0);
        let total = previous.checked_add(amount).ok_or(Error::InvalidAmount)?;
        env.storage().instance().set(&total_key, &total);

        Deposited {
            from,
            amount,
            total,
        }
        .publish(&env);
        Ok(total)
    }

    /// Pays a holder everything accrued to their schedule since the last claim.
    pub fn claim(env: Env, holder: Address) -> Result<i128, Error> {
        require_initialized(&env)?;
        holder.require_auth();

        let shares = shares_of(&env);
        let bps = shares
            .get(holder.clone())
            .ok_or(Error::UnknownShareholder)?;
        let total_deposits: i128 = env
            .storage()
            .instance()
            .get(&symbol(&env, "total_deposits"))
            .unwrap_or(0);

        let entitlement = total_deposits
            .checked_mul(bps as i128)
            .ok_or(Error::InvalidAmount)?
            / TOTAL_SHARES as i128;
        let mut claimed = claimed_map(&env);
        let already = claimed.get(holder.clone()).unwrap_or(0);
        let owed = entitlement - already;
        if owed <= 0 {
            return Err(Error::NothingToClaim);
        }
        claimed.set(holder.clone(), entitlement);
        env.storage()
            .persistent()
            .set(&symbol(&env, "claimed"), &claimed);

        let total_claimed_key = symbol(&env, "total_claimed");
        let total_claimed: i128 = env
            .storage()
            .instance()
            .get(&total_claimed_key)
            .unwrap_or(0);
        let next_total = total_claimed
            .checked_add(owed)
            .ok_or(Error::InvalidAmount)?;
        env.storage()
            .instance()
            .set(&total_claimed_key, &next_total);

        let token = token_of(&env)?;
        TokenClient::new(&env, &token).transfer(&env.current_contract_address(), &holder, &owed);

        Claimed {
            holder,
            amount: owed,
            total_claimed: next_total,
        }
        .publish(&env);
        Ok(owed)
    }

    /// Total revenue deposited so far.
    pub fn total_deposits(env: Env) -> i128 {
        env.storage()
            .instance()
            .get(&symbol(&env, "total_deposits"))
            .unwrap_or(0)
    }

    /// Total revenue already paid out to shareholders.
    pub fn total_claimed(env: Env) -> i128 {
        env.storage()
            .instance()
            .get(&symbol(&env, "total_claimed"))
            .unwrap_or(0)
    }

    /// Revenue still held by the contract, including rounding dust.
    pub fn dust(env: Env) -> i128 {
        Self::total_deposits(env.clone()) - Self::total_claimed(env)
    }

    /// The basis-point share of `holder`, or zero when they are not on the schedule.
    pub fn share_of(env: Env, holder: Address) -> u32 {
        shares_of(&env).get(holder).unwrap_or(0)
    }

    /// How much `holder` can claim right now.
    pub fn claimable(env: Env, holder: Address) -> i128 {
        let total_deposits: i128 = env
            .storage()
            .instance()
            .get(&symbol(&env, "total_deposits"))
            .unwrap_or(0);
        let bps = shares_of(&env).get(holder.clone()).unwrap_or(0);
        let entitlement = total_deposits * bps as i128 / TOTAL_SHARES as i128;
        let already = claimed_map(&env).get(holder).unwrap_or(0);
        (entitlement - already).max(0)
    }

    /// Number of shareholders on the schedule.
    pub fn shareholder_count(env: Env) -> u32 {
        shares_of(&env).len()
    }
}
