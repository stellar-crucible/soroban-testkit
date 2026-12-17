//! Under-collateralized revolving credit line.
//!
//! An admin approves borrowers up to a credit limit. Approved borrowers can
//! draw, repay, and re-draw against the line. Interest accrues continuously on
//! outstanding principal based on ledger time. If a balance remains unpaid past
//! the due date plus a grace period, a late fee is assessed and the line is
//! frozen until the admin unfreezes it.

#![no_std]

use soroban_sdk::{contract, contracterror, contractimpl, contracttype, token, Address, Env};

/// Basis points denominator.
pub const BPS: i128 = 10_000;
/// Seconds in a 365-day year used for simple interest accrual.
pub const YEAR_SECONDS: u64 = 31_536_000;

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum CreditError {
    AlreadyInitialized = 1,
    NotInitialized = 2,
    Unauthorized = 3,
    InvalidAmount = 4,
    InvalidConfig = 5,
    BorrowerNotApproved = 6,
    AlreadyApproved = 7,
    LineFrozen = 8,
    CreditLimitExceeded = 9,
    InsufficientLiquidity = 10,
    NothingOwed = 11,
    RepayExceedsDebt = 12,
    ArithmeticOverflow = 13,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CreditLine {
    pub borrower: Address,
    pub limit: i128,
    pub principal: i128,
    pub interest_owed: i128,
    pub late_fees_owed: i128,
    pub interest_rate_bps: u32,
    pub late_fee_bps: u32,
    /// Timestamp by which payment is due. A draw/repay can refresh this.
    pub due_date: u64,
    /// Seconds after due_date before delinquency triggers.
    pub grace_period: u64,
    pub last_accrual: u64,
    pub frozen: bool,
    /// Whether a late fee has already been assessed for the current delinquency.
    pub delinquent: bool,
}

#[contracttype]
#[derive(Clone)]
pub enum DataKey {
    Admin,
    Token,
    Line(Address),
}

fn read_admin(env: &Env) -> Result<Address, CreditError> {
    env.storage()
        .instance()
        .get(&DataKey::Admin)
        .ok_or(CreditError::NotInitialized)
}

fn read_token(env: &Env) -> Result<Address, CreditError> {
    env.storage()
        .instance()
        .get(&DataKey::Token)
        .ok_or(CreditError::NotInitialized)
}

fn read_line(env: &Env, borrower: &Address) -> Result<CreditLine, CreditError> {
    env.storage()
        .persistent()
        .get(&DataKey::Line(borrower.clone()))
        .ok_or(CreditError::BorrowerNotApproved)
}

fn write_line(env: &Env, line: &CreditLine) {
    env.storage()
        .persistent()
        .set(&DataKey::Line(line.borrower.clone()), line);
}

/// Pure interest calculation: principal * rate_bps * elapsed / (BPS * YEAR_SECONDS).
pub fn accrued_interest(principal: i128, rate_bps: u32, elapsed: u64) -> Option<i128> {
    if principal <= 0 || rate_bps == 0 || elapsed == 0 {
        return Some(0);
    }
    principal
        .checked_mul(rate_bps as i128)?
        .checked_mul(elapsed as i128)?
        .checked_div(BPS.checked_mul(YEAR_SECONDS as i128)?)
}

/// Pure late fee calculation: outstanding * late_fee_bps / BPS.
pub fn late_fee_amount(outstanding: i128, late_fee_bps: u32) -> Option<i128> {
    if outstanding <= 0 || late_fee_bps == 0 {
        return Some(0);
    }
    outstanding
        .checked_mul(late_fee_bps as i128)?
        .checked_div(BPS)
}

/// Total debt (principal + interest + late fees).
pub fn total_debt(line: &CreditLine) -> Option<i128> {
    line.principal
        .checked_add(line.interest_owed)?
        .checked_add(line.late_fees_owed)
}

/// Available credit based on principal only (revolving limit applies to principal).
pub fn available_credit(line: &CreditLine) -> i128 {
    let avail = line.limit - line.principal;
    if avail < 0 {
        0
    } else {
        avail
    }
}

fn require_positive(amount: i128) -> Result<(), CreditError> {
    if amount <= 0 {
        return Err(CreditError::InvalidAmount);
    }
    Ok(())
}

/// Apply interest accrual and delinquency checks to a line. Mutates the line.
pub fn apply_accrual(line: &mut CreditLine, now: u64) -> Result<(), CreditError> {
    if now > line.last_accrual && line.principal > 0 {
        let elapsed = now - line.last_accrual;
        let interest = accrued_interest(line.principal, line.interest_rate_bps, elapsed)
            .ok_or(CreditError::ArithmeticOverflow)?;
        line.interest_owed = line
            .interest_owed
            .checked_add(interest)
            .ok_or(CreditError::ArithmeticOverflow)?;
        line.last_accrual = now;
    } else if now > line.last_accrual {
        // No principal outstanding; just move the clock forward.
        line.last_accrual = now;
    }

    // Delinquency: past due date + grace, with outstanding debt.
    let debt = total_debt(line).ok_or(CreditError::ArithmeticOverflow)?;
    let deadline = line.due_date.saturating_add(line.grace_period);
    if now > deadline && debt > 0 && !line.delinquent {
        let fee =
            late_fee_amount(debt, line.late_fee_bps).ok_or(CreditError::ArithmeticOverflow)?;
        line.late_fees_owed = line
            .late_fees_owed
            .checked_add(fee)
            .ok_or(CreditError::ArithmeticOverflow)?;
        line.delinquent = true;
        line.frozen = true;
    }
    Ok(())
}

#[contract]
pub struct RevolvingCredit;

#[contractimpl]
impl RevolvingCredit {
    pub fn initialize(env: Env, admin: Address, token: Address) -> Result<(), CreditError> {
        if env.storage().instance().has(&DataKey::Admin) {
            return Err(CreditError::AlreadyInitialized);
        }
        env.storage().instance().set(&DataKey::Admin, &admin);
        env.storage().instance().set(&DataKey::Token, &token);
        Ok(())
    }

    pub fn admin(env: Env) -> Result<Address, CreditError> {
        read_admin(&env)
    }

    pub fn token(env: Env) -> Result<Address, CreditError> {
        read_token(&env)
    }

    /// Approve a borrower for a revolving line.
    pub fn approve_borrower(
        env: Env,
        borrower: Address,
        limit: i128,
        interest_rate_bps: u32,
        late_fee_bps: u32,
        grace_period: u64,
        due_date: u64,
    ) -> Result<CreditLine, CreditError> {
        let admin = read_admin(&env)?;
        admin.require_auth();
        if limit <= 0 || late_fee_bps as i128 > BPS {
            return Err(CreditError::InvalidConfig);
        }
        if env
            .storage()
            .persistent()
            .has(&DataKey::Line(borrower.clone()))
        {
            return Err(CreditError::AlreadyApproved);
        }
        let now = env.ledger().timestamp();
        let line = CreditLine {
            borrower: borrower.clone(),
            limit,
            principal: 0,
            interest_owed: 0,
            late_fees_owed: 0,
            interest_rate_bps,
            late_fee_bps,
            due_date,
            grace_period,
            last_accrual: now,
            frozen: false,
            delinquent: false,
        };
        write_line(&env, &line);
        Ok(line)
    }

    /// Update the credit limit for an existing borrower (admin only).
    pub fn set_limit(
        env: Env,
        borrower: Address,
        new_limit: i128,
    ) -> Result<CreditLine, CreditError> {
        let admin = read_admin(&env)?;
        admin.require_auth();
        if new_limit <= 0 {
            return Err(CreditError::InvalidConfig);
        }
        let mut line = read_line(&env, &borrower)?;
        if new_limit < line.principal {
            return Err(CreditError::InvalidConfig);
        }
        line.limit = new_limit;
        write_line(&env, &line);
        Ok(line)
    }

    pub fn freeze(env: Env, borrower: Address) -> Result<CreditLine, CreditError> {
        let admin = read_admin(&env)?;
        admin.require_auth();
        let mut line = read_line(&env, &borrower)?;
        line.frozen = true;
        write_line(&env, &line);
        Ok(line)
    }

    pub fn unfreeze(env: Env, borrower: Address) -> Result<CreditLine, CreditError> {
        let admin = read_admin(&env)?;
        admin.require_auth();
        let mut line = read_line(&env, &borrower)?;
        line.frozen = false;
        // Allow admin to clear delinquency flag when they unfreeze after resolution.
        line.delinquent = false;
        write_line(&env, &line);
        Ok(line)
    }

    pub fn set_due_date(
        env: Env,
        borrower: Address,
        due_date: u64,
    ) -> Result<CreditLine, CreditError> {
        let admin = read_admin(&env)?;
        admin.require_auth();
        let mut line = read_line(&env, &borrower)?;
        line.due_date = due_date;
        write_line(&env, &line);
        Ok(line)
    }

    /// Accrue interest and apply delinquency rules.
    pub fn accrue(env: Env, borrower: Address) -> Result<CreditLine, CreditError> {
        let mut line = read_line(&env, &borrower)?;
        let now = env.ledger().timestamp();
        apply_accrual(&mut line, now)?;
        write_line(&env, &line);
        Ok(line)
    }

    /// Draw funds from the credit line to the borrower.
    pub fn draw(env: Env, borrower: Address, amount: i128) -> Result<CreditLine, CreditError> {
        borrower.require_auth();
        require_positive(amount)?;
        let mut line = read_line(&env, &borrower)?;
        let now = env.ledger().timestamp();
        apply_accrual(&mut line, now)?;
        if line.frozen {
            return Err(CreditError::LineFrozen);
        }
        let available = available_credit(&line);
        if amount > available {
            return Err(CreditError::CreditLimitExceeded);
        }
        let token_addr = read_token(&env)?;
        let token = token::Client::new(&env, &token_addr);
        // Ensure pool has liquidity; transfer will fail anyway but give clearer error.
        let pool_balance = token.balance(&env.current_contract_address());
        if amount > pool_balance {
            return Err(CreditError::InsufficientLiquidity);
        }
        line.principal = line
            .principal
            .checked_add(amount)
            .ok_or(CreditError::ArithmeticOverflow)?;
        // A draw pushes the due date forward by grace period from now if it's already past/pending soon.
        let min_due = now.saturating_add(line.grace_period);
        if line.due_date < min_due {
            line.due_date = min_due;
        }
        write_line(&env, &line);
        token.transfer(&env.current_contract_address(), &borrower, &amount);
        Ok(line)
    }

    /// Repay debt. Payment is applied to late fees, then interest, then principal.
    pub fn repay(env: Env, borrower: Address, amount: i128) -> Result<CreditLine, CreditError> {
        borrower.require_auth();
        require_positive(amount)?;
        let mut line = read_line(&env, &borrower)?;
        let now = env.ledger().timestamp();
        apply_accrual(&mut line, now)?;
        let debt = total_debt(&line).ok_or(CreditError::ArithmeticOverflow)?;
        if debt == 0 {
            return Err(CreditError::NothingOwed);
        }
        if amount > debt {
            return Err(CreditError::RepayExceedsDebt);
        }
        let token_addr = read_token(&env)?;
        let token = token::Client::new(&env, &token_addr);

        let mut remaining = amount;
        // Late fees first.
        let late_pay = remaining.min(line.late_fees_owed);
        line.late_fees_owed -= late_pay;
        remaining -= late_pay;
        // Interest next.
        let interest_pay = remaining.min(line.interest_owed);
        line.interest_owed -= interest_pay;
        remaining -= interest_pay;
        // Principal last.
        line.principal -= remaining;
        remaining = 0;
        let _ = remaining;

        // If fully repaid, clear delinquency (but keep frozen state as admin-controlled? no, better clear).
        let new_debt = total_debt(&line).ok_or(CreditError::ArithmeticOverflow)?;
        if new_debt == 0 {
            line.delinquent = false;
            // Unfreeze automatically on full repayment.
            line.frozen = false;
            line.due_date = now.saturating_add(line.grace_period);
        }
        write_line(&env, &line);
        token.transfer(&borrower, env.current_contract_address(), &amount);
        Ok(line)
    }

    pub fn get_line(env: Env, borrower: Address) -> Result<CreditLine, CreditError> {
        read_line(&env, &borrower)
    }

    pub fn available_credit(env: Env, borrower: Address) -> Result<i128, CreditError> {
        let mut line = read_line(&env, &borrower)?;
        let now = env.ledger().timestamp();
        apply_accrual(&mut line, now)?;
        Ok(available_credit(&line))
    }

    pub fn total_debt(env: Env, borrower: Address) -> Result<i128, CreditError> {
        let mut line = read_line(&env, &borrower)?;
        let now = env.ledger().timestamp();
        apply_accrual(&mut line, now)?;
        total_debt(&line).ok_or(CreditError::ArithmeticOverflow)
    }
}
