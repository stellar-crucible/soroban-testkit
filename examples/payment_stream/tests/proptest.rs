//! Stream invariants under randomized inputs, generated with
//! `soroban-testkit-generators` and `proptest`. The central property: for any
//! cancellation timestamp, everything the recipient withdrew plus everything
//! refunded to the sender equals the initial deposit.

mod common;

use common::*;
use proptest::prelude::*;
use soroban_testkit_example_payment_stream::linear_accrual;
use soroban_testkit_generators::strategies::token_amount;

/// A deposit between one stroop and 50,000 token units.
fn deposit() -> impl Strategy<Value = i128> {
    token_amount().prop_map(|amount| 1 + amount % (50_000 * ONE))
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]

    /// For any deposit, duration, withdrawal point, and cancellation
    /// timestamp: the recipient's total withdrawals plus the sender's refund
    /// equal the initial deposit, and the contract ends holding nothing.
    #[test]
    fn prop_withdrawn_plus_refunded_equals_the_deposit(
        amount in deposit(),
        duration in 1u64..=31_536_000u64,
        partial_withdraw_at in 0u64..=31_536_000u64,
        cancel_at in 0u64..=31_536_000u64,
    ) {
        let mut streams = PaymentStreams::new();
        let stream = streams.start(amount, duration);

        // Optionally withdraw once before cancelling.
        let withdraw_time = stream.start_time + partial_withdraw_at.min(duration);
        streams.advance_time(withdraw_time.saturating_sub(streams.now()));
        let first_withdrawable = streams.contract().withdrawable(&stream.id);
        if first_withdrawable > 0 {
            let paid = streams.withdraw(&streams.recipient, stream.id);
            prop_assert_eq!(paid, first_withdrawable);
        }

        // Cancel at the generated timestamp; if the withdrawal already passed
        // it, cancel at the current ledger timestamp instead.
        let cancel_time = stream.start_time + cancel_at.min(duration);
        if cancel_time > streams.now() {
            streams.advance_time(cancel_time - streams.now());
        }
        let accrued_at_cancel = streams.contract().accrued(&stream.id);
        let refund = streams.cancel(&streams.sender, stream.id);

        prop_assert_eq!(refund, amount - accrued_at_cancel);

        // Time keeps moving: a cancelled stream never accrues more.
        streams.advance_time(duration + 100);
        prop_assert_eq!(
            streams.contract().accrued(&stream.id),
            accrued_at_cancel
        );

        // The recipient withdraws everything that remains accrued.
        let remaining = streams.contract().withdrawable(&stream.id);
        if remaining > 0 {
            let paid = streams.withdraw(&streams.recipient, stream.id);
            prop_assert_eq!(paid, remaining);
        }

        let stored = streams.contract().stream(&stream.id);
        prop_assert!(stored.canceled);
        prop_assert_eq!(stored.withdrawn, accrued_at_cancel);

        let total_withdrawn = streams.contract().total_withdrawn();
        prop_assert_eq!(total_withdrawn, accrued_at_cancel);
        prop_assert_eq!(total_withdrawn + refund, amount);
        prop_assert_eq!(streams.contract().total_refunded(), refund);
        prop_assert_eq!(streams.balance(&streams.contract_id), 0);
        // The recipient gained exactly the accrued part and the sender got the
        // unvested part back.
        prop_assert_eq!(streams.balance(&streams.recipient) - FUNDING, total_withdrawn);
        prop_assert_eq!(streams.balance(&streams.sender) - (FUNDING - amount), refund);
    }

    /// Accrual observed through the contract matches the linear formula at
    /// every timestamp, stays inside `0..=deposit`, and never decreases as
    /// time moves forward.
    #[test]
    fn prop_accrual_is_linear_and_bounded(
        amount in deposit(),
        duration in 1u64..=10_000_000u64,
        elapsed in 0u64..=20_000_000u64,
    ) {
        let mut streams = PaymentStreams::new();
        let stream = streams.start(amount, duration);
        streams.advance_time(elapsed);

        let now = streams.now();
        let accrued = streams.contract().accrued(&stream.id);
        let expected = linear_accrual(amount, stream.start_time, stream.end_time, now).unwrap();

        prop_assert_eq!(accrued, expected);
        prop_assert!(accrued >= 0);
        prop_assert!(accrued <= amount);
        prop_assert_eq!(streams.contract().withdrawable(&stream.id), accrued);

        if now <= stream.start_time {
            prop_assert_eq!(accrued, 0);
        }
        if now >= stream.end_time {
            prop_assert_eq!(accrued, amount);
        }

        let later = linear_accrual(amount, stream.start_time, stream.end_time, now + 1).unwrap();
        prop_assert!(later >= accrued);
    }

    /// A sequence of withdrawals at increasing timestamps pays each step's new
    /// accrual, never more than the schedule earned, and never more than the
    /// deposit.
    #[test]
    fn prop_partial_withdrawals_never_exceed_accrued(
        amount in deposit(),
        duration in 1u64..=1_000_000u64,
        steps in prop::collection::vec(0u64..=100_000u64, 1..=6),
    ) {
        let mut streams = PaymentStreams::new();
        let stream = streams.start(amount, duration);
        let mut withdrawn = 0i128;

        for step in steps {
            let target = (streams.now() + step).min(stream.start_time + duration);
            streams.advance_time(target.saturating_sub(streams.now()));

            let accrued = streams.contract().accrued(&stream.id);
            let withdrawable = streams.contract().withdrawable(&stream.id);
            prop_assert_eq!(withdrawable, accrued - withdrawn);

            if withdrawable > 0 {
                let paid = streams.withdraw(&streams.recipient, stream.id);
                prop_assert_eq!(paid, withdrawable);
                withdrawn += paid;
                prop_assert_eq!(
                    streams.contract().stream(&stream.id).withdrawn,
                    withdrawn
                );
            } else {
                prop_assert!(streams
                    .contract()
                    .try_withdraw(&streams.recipient, &stream.id)
                    .is_err());
            }

            prop_assert!(withdrawn <= accrued);
            prop_assert!(withdrawn <= amount);
            prop_assert_eq!(streams.contract().total_withdrawn(), withdrawn);
            prop_assert_eq!(streams.balance(&streams.recipient) - FUNDING, withdrawn);
            prop_assert_eq!(streams.balance(&streams.contract_id), amount - withdrawn);
        }
    }

    /// Cancellation freezes accrual at the cancellation timestamp and splits
    /// the deposit into `accrued` for the recipient and `deposit - accrued` for
    /// the sender.
    #[test]
    fn prop_cancel_freezes_accrual_and_splits_the_deposit(
        amount in deposit(),
        duration in 1u64..=10_000_000u64,
        cancel_at in 0u64..=10_000_000u64,
    ) {
        let mut streams = PaymentStreams::new();
        let stream = streams.start(amount, duration);
        streams.advance_time(cancel_at);

        let now = streams.now();
        let accrued = linear_accrual(amount, stream.start_time, stream.end_time, now).unwrap();
        let refund = streams.cancel(&streams.sender, stream.id);

        prop_assert_eq!(refund, amount - accrued);
        prop_assert_eq!(streams.contract().total_refunded(), refund);
        prop_assert_eq!(streams.balance(&streams.sender), FUNDING - amount + refund);
        prop_assert_eq!(streams.balance(&streams.contract_id), accrued);

        streams.advance_time(1_000_000);
        let stored = streams.contract().stream(&stream.id);
        prop_assert!(stored.canceled);
        prop_assert_eq!(streams.contract().accrued(&stream.id), accrued);
        prop_assert_eq!(
            streams.contract().withdrawable(&stream.id),
            accrued
        );

        if accrued > 0 {
            let paid = streams.withdraw(&streams.recipient, stream.id);
            prop_assert_eq!(paid, accrued);
            prop_assert_eq!(paid + refund, amount);
            prop_assert_eq!(streams.balance(&streams.contract_id), 0);
            prop_assert_eq!(streams.balance(&streams.recipient), FUNDING + accrued);
        } else {
            prop_assert_eq!(refund, amount);
            prop_assert!(streams
                .contract()
                .try_withdraw(&streams.recipient, &stream.id)
                .is_err());
        }
    }

    /// Retargeting a stream routes every later withdrawal to the new recipient
    /// and locks the old recipient out.
    #[test]
    fn prop_retarget_routes_the_remaining_claim(
        amount in deposit(),
        duration in 1u64..=1_000_000u64,
        split_at in 0u64..=1_000_000u64,
    ) {
        let mut streams = PaymentStreams::new();
        let stream = streams.start(amount, duration);
        streams.advance_time(split_at.min(duration));

        let moved = streams.retarget(&streams.recipient, stream.id, &streams.recipient2);
        prop_assert_eq!(moved.recipient, streams.recipient2.clone());

        streams.advance_time(duration);
        prop_assert_eq!(streams.contract().withdrawable(&stream.id), amount);
        prop_assert!(streams
            .contract()
            .try_withdraw(&streams.recipient, &stream.id)
            .is_err());

        let paid = streams.withdraw(&streams.recipient2, stream.id);
        prop_assert_eq!(paid, amount);
        prop_assert_eq!(streams.balance(&streams.recipient2) - FUNDING, amount);
        prop_assert_eq!(streams.balance(&streams.recipient), FUNDING);
        prop_assert_eq!(streams.balance(&streams.contract_id), 0);
    }
}
