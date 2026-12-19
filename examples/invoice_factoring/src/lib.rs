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
    InvalidFee = 3,
    InvalidAmount = 4,
    InvalidDiscount = 5,
    InvalidMaturity = 6,
    InvoiceNotFound = 7,
    InvalidStatus = 8,
    Unauthorized = 9,
    InvoiceOverdue = 10,
    NotOverdue = 11,
}

#[contracttype]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InvoiceStatus {
    Issued,
    Confirmed,
    Funded,
    Settled,
    Defaulted,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Invoice {
    pub issuer: Address,
    pub debtor: Address,
    pub amount: i128,
    pub discount_bps: u32,
    pub maturity: u64,
    pub funded_amount: i128,
    pub status: InvoiceStatus,
    pub lp: Option<Address>,
}

#[contractevent(topics = ["invoice", "issued"])]
#[derive(Clone)]
pub struct Issued {
    pub id: u64,
    pub issuer: Address,
    pub debtor: Address,
    pub amount: i128,
    pub maturity: u64,
}

#[contractevent(topics = ["invoice", "confirmed"])]
#[derive(Clone)]
pub struct Confirmed {
    pub id: u64,
    pub debtor: Address,
}

#[contractevent(topics = ["invoice", "funded"])]
#[derive(Clone)]
pub struct Funded {
    pub id: u64,
    pub lp: Address,
    pub funded_amount: i128,
}

#[contractevent(topics = ["invoice", "settled"])]
#[derive(Clone)]
pub struct Settled {
    pub id: u64,
    pub lp_payout: i128,
    pub protocol_fee: i128,
}

#[contractevent(topics = ["invoice", "defaulted"])]
#[derive(Clone)]
pub struct Defaulted {
    pub id: u64,
    pub lp: Address,
}

#[contract]
pub struct InvoiceFactoring;

fn symbol(env: &Env, name: &str) -> Symbol {
    Symbol::new(env, name)
}

fn instance_i128(env: &Env, name: &str) -> i128 {
    env.storage()
        .instance()
        .get(&symbol(env, name))
        .unwrap_or(0)
}

fn instance_u32(env: &Env, name: &str) -> u32 {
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

fn admin_of(env: &Env) -> Result<Address, Error> {
    env.storage()
        .instance()
        .get(&symbol(env, "admin"))
        .ok_or(Error::NotInitialized)
}

fn invoices(env: &Env) -> Map<u64, Invoice> {
    env.storage()
        .persistent()
        .get(&symbol(env, "invoices"))
        .unwrap_or_else(|| Map::new(env))
}

fn load_invoice(env: &Env, id: u64) -> Result<Invoice, Error> {
    invoices(env).get(id).ok_or(Error::InvoiceNotFound)
}

fn store_invoice(env: &Env, id: u64, invoice: &Invoice) {
    let mut map = invoices(env);
    map.set(id, invoice.clone());
    env.storage()
        .persistent()
        .set(&symbol(env, "invoices"), &map);
}

#[contractimpl]
impl InvoiceFactoring {
    /// Stores the token and the protocol fee taken from discount yield.
    pub fn init(env: Env, admin: Address, token: Address, fee_bps: u32) -> Result<(), Error> {
        if env
            .storage()
            .instance()
            .get::<_, bool>(&symbol(&env, "initialized"))
            .unwrap_or(false)
        {
            return Err(Error::AlreadyInitialized);
        }
        if fee_bps > 10_000 {
            return Err(Error::InvalidFee);
        }
        env.storage()
            .instance()
            .set(&symbol(&env, "initialized"), &true);
        env.storage().instance().set(&symbol(&env, "admin"), &admin);
        env.storage().instance().set(&symbol(&env, "token"), &token);
        env.storage()
            .instance()
            .set(&symbol(&env, "fee_bps"), &fee_bps);
        env.storage()
            .instance()
            .set(&symbol(&env, "next_id"), &1u64);
        for name in [
            "total_funded",
            "total_repaid",
            "total_lp_paid",
            "total_fees",
        ] {
            env.storage().instance().set(&symbol(&env, name), &0i128);
        }
        env.storage()
            .persistent()
            .set(&symbol(&env, "invoices"), &Map::<u64, Invoice>::new(&env));
        Ok(())
    }

    /// Registers a new receivable that a debtor must later confirm.
    pub fn issue_invoice(
        env: Env,
        issuer: Address,
        debtor: Address,
        amount: i128,
        discount_bps: u32,
        maturity: u64,
    ) -> Result<u64, Error> {
        require_initialized(&env)?;
        issuer.require_auth();
        if amount <= 0 {
            return Err(Error::InvalidAmount);
        }
        if discount_bps == 0 || discount_bps >= 10_000 {
            return Err(Error::InvalidDiscount);
        }
        if maturity <= env.ledger().timestamp() {
            return Err(Error::InvalidMaturity);
        }

        let id: u64 = env
            .storage()
            .instance()
            .get(&symbol(&env, "next_id"))
            .unwrap_or(1);
        let invoice = Invoice {
            issuer: issuer.clone(),
            debtor: debtor.clone(),
            amount,
            discount_bps,
            maturity,
            funded_amount: 0,
            status: InvoiceStatus::Issued,
            lp: None,
        };
        store_invoice(&env, id, &invoice);
        env.storage()
            .instance()
            .set(&symbol(&env, "next_id"), &(id + 1));

        Issued {
            id,
            issuer,
            debtor,
            amount,
            maturity,
        }
        .publish(&env);
        Ok(id)
    }

    /// The named debtor accepts the invoice so it becomes financeable.
    pub fn confirm_invoice(env: Env, debtor: Address, id: u64) -> Result<(), Error> {
        require_initialized(&env)?;
        debtor.require_auth();
        let mut invoice = load_invoice(&env, id)?;
        if invoice.debtor != debtor {
            return Err(Error::Unauthorized);
        }
        if invoice.status != InvoiceStatus::Issued {
            return Err(Error::InvalidStatus);
        }
        invoice.status = InvoiceStatus::Confirmed;
        store_invoice(&env, id, &invoice);

        Confirmed { id, debtor }.publish(&env);
        Ok(())
    }

    /// An LP pays the discounted price and the issuer receives it immediately.
    pub fn fund_invoice(env: Env, lp: Address, id: u64) -> Result<i128, Error> {
        require_initialized(&env)?;
        lp.require_auth();
        let mut invoice = load_invoice(&env, id)?;
        if invoice.status != InvoiceStatus::Confirmed {
            return Err(Error::InvalidStatus);
        }
        if invoice.maturity <= env.ledger().timestamp() {
            return Err(Error::InvalidMaturity);
        }

        let price = invoice
            .amount
            .checked_mul(BPS_DENOMINATOR - invoice.discount_bps as i128)
            .ok_or(Error::InvalidAmount)?
            / BPS_DENOMINATOR;
        if price <= 0 {
            return Err(Error::InvalidAmount);
        }

        let token = token_of(&env)?;
        let token_client = TokenClient::new(&env, &token);
        token_client.transfer(&lp, env.current_contract_address(), &price);
        token_client.transfer(&env.current_contract_address(), &invoice.issuer, &price);

        invoice.funded_amount = price;
        invoice.lp = Some(lp.clone());
        invoice.status = InvoiceStatus::Funded;
        store_invoice(&env, id, &invoice);
        add_instance_i128(&env, "total_funded", price)?;

        Funded {
            id,
            lp,
            funded_amount: price,
        }
        .publish(&env);
        Ok(price)
    }

    /// The debtor settles the face value at or before maturity. The LP
    /// receives the funded amount plus net yield, and the protocol takes a fee.
    pub fn settle_invoice(env: Env, debtor: Address, id: u64) -> Result<i128, Error> {
        require_initialized(&env)?;
        debtor.require_auth();
        let mut invoice = load_invoice(&env, id)?;
        if invoice.debtor != debtor {
            return Err(Error::Unauthorized);
        }
        if invoice.status != InvoiceStatus::Funded {
            return Err(Error::InvalidStatus);
        }
        if env.ledger().timestamp() > invoice.maturity {
            return Err(Error::InvoiceOverdue);
        }
        let lp = invoice.lp.clone().ok_or(Error::InvalidStatus)?;
        let fee_bps = instance_u32(&env, "fee_bps");
        let yield_amount = invoice.amount - invoice.funded_amount;
        let protocol_fee = yield_amount * fee_bps as i128 / BPS_DENOMINATOR;
        let lp_payout = invoice.amount - protocol_fee;

        let token = token_of(&env)?;
        let token_client = TokenClient::new(&env, &token);
        token_client.transfer(&debtor, env.current_contract_address(), &invoice.amount);
        token_client.transfer(&env.current_contract_address(), &lp, &lp_payout);
        if protocol_fee > 0 {
            let admin = admin_of(&env)?;
            token_client.transfer(&env.current_contract_address(), &admin, &protocol_fee);
        }

        add_instance_i128(&env, "total_repaid", invoice.amount)?;
        add_instance_i128(&env, "total_lp_paid", lp_payout)?;
        add_instance_i128(&env, "total_fees", protocol_fee)?;

        invoice.status = InvoiceStatus::Settled;
        store_invoice(&env, id, &invoice);

        Settled {
            id,
            lp_payout,
            protocol_fee,
        }
        .publish(&env);
        Ok(lp_payout)
    }

    /// Marks a funded invoice late after its maturity date. The LP or admin
    /// may trigger this; nothing can be settled once the invoice is overdue.
    pub fn mark_default(env: Env, caller: Address, id: u64) -> Result<(), Error> {
        require_initialized(&env)?;
        caller.require_auth();
        let admin = admin_of(&env)?;
        let mut invoice = load_invoice(&env, id)?;
        let lp = invoice.lp.clone().ok_or(Error::InvalidStatus)?;
        if caller != lp && caller != admin {
            return Err(Error::Unauthorized);
        }
        if invoice.status != InvoiceStatus::Funded {
            return Err(Error::InvalidStatus);
        }
        if env.ledger().timestamp() <= invoice.maturity {
            return Err(Error::NotOverdue);
        }

        invoice.status = InvoiceStatus::Defaulted;
        store_invoice(&env, id, &invoice);
        Defaulted { id, lp }.publish(&env);
        Ok(())
    }

    /// Reads an invoice by id.
    pub fn get_invoice(env: Env, id: u64) -> Result<Invoice, Error> {
        load_invoice(&env, id)
    }

    /// Number of invoices issued so far.
    pub fn invoice_count(env: Env) -> u64 {
        env.storage()
            .instance()
            .get(&symbol(&env, "next_id"))
            .unwrap_or(1)
            - 1
    }

    pub fn fee_bps(env: Env) -> u32 {
        instance_u32(&env, "fee_bps")
    }

    pub fn admin(env: Env) -> Result<Address, Error> {
        admin_of(&env)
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

    pub fn total_lp_paid(env: Env) -> i128 {
        instance_i128(&env, "total_lp_paid")
    }

    pub fn total_fees(env: Env) -> i128 {
        instance_i128(&env, "total_fees")
    }
}
