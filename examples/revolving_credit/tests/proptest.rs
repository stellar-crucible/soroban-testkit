mod common;

use common::*;
use proptest::prelude::*;
use soroban_testkit_example_revolving_credit::{available_credit, total_debt, CreditError};

/// A draw amount in a reasonable range relative to the limit.
fn draw_amount() -> impl Strategy<Value = i128> {
    (1i128..=10_000i128).prop_map(|x| x * ONE)
}

fn repay_fraction() -> impl Strategy<Value = i128> {
    1i128..=100i128
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    #[test]
    fn prop_outstanding_principal_never_exceeds_limit(
        draws in proptest::collection::vec(draw_amount(), 1..=5),
    ) {
        let fx = CreditFixture::new();
        fx.approve_default();
        let mut total_drawn: i128 = 0;
        for amount in draws {
            let res = fx.client().try_draw(&fx.borrower, &amount);
            match res {
                Ok(Ok(line)) => {
                    total_drawn += amount;
                    prop_assert!(line.principal <= LIMIT);
                    prop_assert_eq!(line.principal, total_drawn);
                }
                Ok(Err(e)) => prop_assert!(false, "unexpected contract error: {:?}", e),
                Err(e) => {
                    let err = e.unwrap();
                    prop_assert_eq!(err, CreditError::CreditLimitExceeded);
                    prop_assert!(total_drawn + amount > LIMIT);
                }
            }
        }
        let line = fx.client().get_line(&fx.borrower);
        prop_assert!(line.principal <= line.limit);
        prop_assert!(line.principal >= 0);
    }

    #[test]
    fn prop_repayments_reduce_debt_accurately_without_overflow(
        draw in draw_amount(),
        repay_pct in repay_fraction(),
        elapsed_days in 0u64..=120u64,
    ) {
        let fx = CreditFixture::new();
        fx.approve_default();
        // Clamp draw to limit.
        let draw = draw.min(LIMIT);
        fx.client().draw(&fx.borrower, &draw);
        fx.advance(elapsed_days * DAY);
        fx.client().accrue(&fx.borrower);
        let before = fx.client().get_line(&fx.borrower);
        let debt_before = total_debt(&before).unwrap();
        prop_assert!(debt_before >= draw);

        let repay_amount = (debt_before * repay_pct / 100).max(1).min(debt_before);
        let after = fx.client().repay(&fx.borrower, &repay_amount);
        let debt_after = total_debt(&after).unwrap();
        prop_assert_eq!(debt_after, debt_before - repay_amount);
        prop_assert!(after.principal >= 0);
        prop_assert!(after.interest_owed >= 0);
        prop_assert!(after.late_fees_owed >= 0);
        // Principal never exceeds limit.
        prop_assert!(after.principal <= after.limit);
    }

    #[test]
    fn prop_draw_repay_redraw_never_exceeds_limit(
        actions in proptest::collection::vec((0u8..2u8, 1i128..=5_000i128), 1..=10),
    ) {
        let fx = CreditFixture::new();
        fx.approve_default();
        for (kind, units) in actions {
            let amount = units * ONE;
            if kind == 0 {
                // draw
                let line = fx.client().get_line(&fx.borrower);
                let avail = available_credit(&line);
                let res = fx.client().try_draw(&fx.borrower, &amount);
                match res {
                    Ok(Ok(new_line)) => {
                        prop_assert!(amount <= avail);
                        prop_assert!(new_line.principal <= LIMIT);
                    }
                    Ok(Err(e)) => prop_assert!(false, "unexpected: {:?}", e),
                    Err(e) => {
                        prop_assert_eq!(e.unwrap(), CreditError::CreditLimitExceeded);
                    }
                }
            } else {
                // repay (only if there is debt)
                let _ = fx.client().accrue(&fx.borrower);
                let line = fx.client().get_line(&fx.borrower);
                let debt = total_debt(&line).unwrap();
                if debt > 0 {
                    let pay = amount.min(debt);
                    let after = fx.client().repay(&fx.borrower, &pay);
                    prop_assert!(after.principal <= LIMIT);
                    prop_assert!(total_debt(&after).unwrap() >= 0);
                }
            }
        }
        let line = fx.client().get_line(&fx.borrower);
        prop_assert!(line.principal <= LIMIT);
        prop_assert!(line.principal >= 0);
    }

    #[test]
    fn prop_total_debt_equals_sum_of_components(
        draw in 1i128..=10_000i128,
        elapsed_days in 0u64..=365u64,
    ) {
        let fx = CreditFixture::new();
        fx.approve_default();
        let amount = draw * ONE;
        fx.client().draw(&fx.borrower, &amount);
        fx.advance(elapsed_days * DAY);
        let line = fx.client().accrue(&fx.borrower);
        let debt = total_debt(&line).unwrap();
        prop_assert_eq!(debt, line.principal + line.interest_owed + line.late_fees_owed);
        prop_assert!(line.interest_owed >= 0);
        prop_assert!(line.late_fees_owed >= 0);
        prop_assert!(debt >= line.principal);
    }
}
