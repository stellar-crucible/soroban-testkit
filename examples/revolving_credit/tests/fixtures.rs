mod common;

use common::*;
use soroban_testkit_example_revolving_credit::{available_credit, total_debt, CreditError};

#[test]
fn initialize_sets_admin_and_token() {
    let fx = CreditFixture::new();
    assert_eq!(fx.client().admin(), fx.admin);
    assert_eq!(fx.client().token(), fx.token);
}

#[test]
fn approve_borrower_creates_line() {
    let fx = CreditFixture::new();
    fx.approve_default();
    let line = fx.client().get_line(&fx.borrower);
    assert_eq!(line.borrower, fx.borrower);
    assert_eq!(line.limit, LIMIT);
    assert_eq!(line.principal, 0);
    assert_eq!(line.interest_owed, 0);
    assert_eq!(line.late_fees_owed, 0);
    assert!(!line.frozen);
    assert!(!line.delinquent);
}

#[test]
fn draw_transfers_funds_and_increases_principal() {
    let fx = CreditFixture::new();
    fx.approve_default();
    let before = fx.balance(&fx.borrower);
    let line = fx.client().draw(&fx.borrower, &(1_000 * ONE));
    assert_eq!(line.principal, 1_000 * ONE);
    assert_eq!(fx.balance(&fx.borrower), before + 1_000 * ONE);
    assert_eq!(fx.balance(&fx.id), POOL_FUNDS - 1_000 * ONE);
}

#[test]
fn draw_up_to_limit_succeeds_and_one_more_fails() {
    let fx = CreditFixture::new();
    fx.approve_default();
    fx.client().draw(&fx.borrower, &LIMIT);
    let err = fx.client().try_draw(&fx.borrower, &1).unwrap_err().unwrap();
    assert_eq!(err, CreditError::CreditLimitExceeded);
}

#[test]
fn partial_repay_reduces_principal_and_frees_credit() {
    let fx = CreditFixture::new();
    fx.approve_default();
    fx.client().draw(&fx.borrower, &(5_000 * ONE));
    let line = fx.client().repay(&fx.borrower, &(2_000 * ONE));
    assert_eq!(line.principal, 3_000 * ONE);
    assert_eq!(fx.client().available_credit(&fx.borrower), 7_000 * ONE);
}

#[test]
fn full_repay_clears_debt_and_allows_redraw() {
    let fx = CreditFixture::new();
    fx.approve_default();
    fx.client().draw(&fx.borrower, &(4_000 * ONE));
    fx.client().repay(&fx.borrower, &(4_000 * ONE));
    let line = fx.client().get_line(&fx.borrower);
    assert_eq!(total_debt(&line).unwrap(), 0);
    assert_eq!(line.principal, 0);
    // Re-draw works (revolving).
    let line = fx.client().draw(&fx.borrower, &(4_000 * ONE));
    assert_eq!(line.principal, 4_000 * ONE);
}

#[test]
fn interest_accrues_over_time() {
    let fx = CreditFixture::new();
    fx.approve_default();
    fx.client().draw(&fx.borrower, &(10_000 * ONE));
    fx.advance(YEAR);
    let line = fx.client().accrue(&fx.borrower);
    // 10% of 10_000 = 1_000
    assert_eq!(line.interest_owed, 1_000 * ONE);
    assert_eq!(line.principal, 10_000 * ONE);
}

#[test]
fn repay_applies_to_fees_then_interest_then_principal() {
    let fx = CreditFixture::new();
    fx.approve_default();
    fx.client().draw(&fx.borrower, &(1_000 * ONE));
    // Move past due + grace to trigger late fee.
    fx.advance(30 * DAY + GRACE + 1);
    let line = fx.client().accrue(&fx.borrower);
    assert!(line.late_fees_owed > 0);
    assert!(line.interest_owed > 0);
    assert!(line.frozen);
    let total = total_debt(&line).unwrap();
    // Repay just the late fee portion.
    let fee = line.late_fees_owed;
    let after_fee = fx.client().repay(&fx.borrower, &fee);
    assert_eq!(after_fee.late_fees_owed, 0);
    assert_eq!(after_fee.interest_owed, line.interest_owed);
    assert_eq!(after_fee.principal, 1_000 * ONE);
    // Repay remaining.
    let remaining = total - fee;
    let cleared = fx.client().repay(&fx.borrower, &remaining);
    assert_eq!(total_debt(&cleared).unwrap(), 0);
    assert!(!cleared.frozen);
    assert!(!cleared.delinquent);
}

#[test]
fn late_fee_and_freeze_on_delinquency() {
    let fx = CreditFixture::new();
    fx.approve_default();
    fx.client().draw(&fx.borrower, &(2_000 * ONE));
    // Before due date: not delinquent.
    fx.advance(10 * DAY);
    let line = fx.client().accrue(&fx.borrower);
    assert!(!line.delinquent);
    assert!(!line.frozen);
    // Past due + grace.
    fx.advance(30 * DAY);
    let line = fx.client().accrue(&fx.borrower);
    assert!(line.delinquent);
    assert!(line.frozen);
    assert!(line.late_fees_owed > 0);
}

#[test]
fn frozen_line_blocks_draws_but_allows_repay() {
    let fx = CreditFixture::new();
    fx.approve_default();
    fx.client().draw(&fx.borrower, &(1_000 * ONE));
    fx.advance(40 * DAY);
    fx.client().accrue(&fx.borrower); // triggers freeze
    let err = fx
        .client()
        .try_draw(&fx.borrower, &(100 * ONE))
        .unwrap_err()
        .unwrap();
    assert_eq!(err, CreditError::LineFrozen);
    // Repay still works.
    let line = fx.client().repay(&fx.borrower, &(100 * ONE));
    assert!(line.principal < 1_000 * ONE + line.interest_owed + 1_000 * ONE); // sanity
    assert!(line.principal <= 1_000 * ONE);
}

#[test]
fn admin_can_unfreeze_after_full_repayment_or_manual() {
    let fx = CreditFixture::new();
    fx.approve_default();
    fx.client().draw(&fx.borrower, &(1_000 * ONE));
    fx.advance(40 * DAY);
    fx.client().accrue(&fx.borrower);
    assert!(fx.client().get_line(&fx.borrower).frozen);
    // Manual unfreeze by admin.
    let line = fx.client().unfreeze(&fx.borrower);
    assert!(!line.frozen);
    assert!(!line.delinquent);
}

#[test]
fn set_limit_allows_more_credit() {
    let fx = CreditFixture::new();
    fx.approve_default();
    fx.client().draw(&fx.borrower, &LIMIT);
    let err = fx
        .client()
        .try_draw(&fx.borrower, &ONE)
        .unwrap_err()
        .unwrap();
    assert_eq!(err, CreditError::CreditLimitExceeded);
    fx.client().set_limit(&fx.borrower, &(LIMIT + 5_000 * ONE));
    let line = fx.client().draw(&fx.borrower, &(1_000 * ONE));
    assert_eq!(line.principal, LIMIT + 1_000 * ONE);
}

#[test]
fn cannot_set_limit_below_outstanding_principal() {
    let fx = CreditFixture::new();
    fx.approve_default();
    fx.client().draw(&fx.borrower, &(5_000 * ONE));
    let err = fx
        .client()
        .try_set_limit(&fx.borrower, &(4_000 * ONE))
        .unwrap_err()
        .unwrap();
    assert_eq!(err, CreditError::InvalidConfig);
}

#[test]
fn multiple_draws_and_repayments_revolve() {
    let fx = CreditFixture::new();
    fx.approve_default();
    for _ in 0..3 {
        fx.client().draw(&fx.borrower, &(2_000 * ONE));
        fx.client().repay(&fx.borrower, &(2_000 * ONE));
    }
    let line = fx.client().get_line(&fx.borrower);
    assert_eq!(line.principal, 0);
    assert_eq!(available_credit(&line), LIMIT);
}

#[test]
fn repay_more_than_debt_is_rejected() {
    let fx = CreditFixture::new();
    fx.approve_default();
    fx.client().draw(&fx.borrower, &(1_000 * ONE));
    let err = fx
        .client()
        .try_repay(&fx.borrower, &(2_000 * ONE))
        .unwrap_err()
        .unwrap();
    assert_eq!(err, CreditError::RepayExceedsDebt);
}
