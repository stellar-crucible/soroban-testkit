//! Stream lifecycle driven through `soroban-testkit-fixtures`: creation,
//! per-second linear accrual, partial withdrawals, sender cancellation, and
//! recipient transferability.

mod common;

use common::*;
use soroban_testkit_example_payment_stream::{linear_accrual, StreamError};

const QUARTER: i128 = 2_500 * ONE;
const HALF: i128 = 5_000 * ONE;
const THREE_QUARTERS: i128 = 7_500 * ONE;

#[test]
fn create_stream_records_the_stream_and_moves_the_deposit() {
    let streams = PaymentStreams::new();
    let start = streams.now();

    let stream = streams.start(DEPOSIT, DURATION);

    assert_eq!(stream.id, 1);
    assert_eq!(stream.sender, streams.sender);
    assert_eq!(stream.recipient, streams.recipient);
    assert_eq!(stream.token, streams.token);
    assert_eq!(stream.deposit, DEPOSIT);
    assert_eq!(stream.withdrawn, 0);
    assert_eq!(stream.start_time, start);
    assert_eq!(stream.end_time, start + DURATION);
    assert!(!stream.canceled);
    assert_eq!(stream.canceled_at, 0);
    assert_eq!(streams.balance(&streams.sender), FUNDING - DEPOSIT);
    assert_eq!(streams.balance(&streams.contract_id), DEPOSIT);
    assert_eq!(streams.contract().stream_count(), 1);
    assert_eq!(streams.contract().total_deposited(), DEPOSIT);
}

#[test]
fn streams_get_sequential_ids_and_share_the_contract_balance() {
    let streams = PaymentStreams::new();

    let first = streams.start(DEPOSIT, DURATION);
    let second = streams.create(&streams.sender2, &streams.recipient2, 4_000 * ONE, DURATION);

    assert_eq!(first.id, 1);
    assert_eq!(second.id, 2);
    assert_eq!(streams.contract().stream_count(), 2);
    assert_eq!(streams.contract().total_deposited(), 14_000 * ONE);
    assert_eq!(streams.balance(&streams.contract_id), 14_000 * ONE);
    assert_eq!(streams.balance(&streams.sender), FUNDING - DEPOSIT);
    assert_eq!(streams.balance(&streams.sender2), FUNDING - 4_000 * ONE);
}

#[test]
fn create_stream_rejects_a_non_positive_deposit() {
    let streams = PaymentStreams::new();

    for amount in [0, -ONE] {
        let err = streams.contract().try_create_stream(
            &streams.sender,
            &streams.recipient,
            &streams.token,
            &amount,
            &DURATION,
        );
        assert_eq!(err.unwrap_err().unwrap(), StreamError::InvalidAmount);
    }
    assert_eq!(streams.contract().stream_count(), 0);
    assert_eq!(streams.balance(&streams.sender), FUNDING);
}

#[test]
fn create_stream_rejects_a_zero_duration() {
    let streams = PaymentStreams::new();

    let err = streams.contract().try_create_stream(
        &streams.sender,
        &streams.recipient,
        &streams.token,
        &DEPOSIT,
        &0,
    );

    assert_eq!(err.unwrap_err().unwrap(), StreamError::InvalidDuration);
    assert_eq!(streams.contract().stream_count(), 0);
}

#[test]
fn create_stream_rejects_an_end_time_that_overflows() {
    let mut streams = PaymentStreams::new();
    streams.ctx.set_timestamp(u64::MAX - 10);

    let err = streams.contract().try_create_stream(
        &streams.sender,
        &streams.recipient,
        &streams.token,
        &DEPOSIT,
        &100,
    );

    assert_eq!(err.unwrap_err().unwrap(), StreamError::Overflow);
    assert_eq!(streams.contract().stream_count(), 0);
}

#[test]
fn nothing_accrues_at_the_start_timestamp() {
    let streams = PaymentStreams::new();
    let stream = streams.start(DEPOSIT, DURATION);

    assert_eq!(streams.contract().accrued(&stream.id), 0);
    assert_eq!(streams.contract().withdrawable(&stream.id), 0);

    let err = streams
        .contract()
        .try_withdraw(&streams.recipient, &stream.id);
    assert_eq!(err.unwrap_err().unwrap(), StreamError::NothingToWithdraw);
}

#[test]
fn accrual_is_linear_across_the_stream() {
    let mut streams = PaymentStreams::new();
    let stream = streams.start(DEPOSIT, DURATION);

    streams.advance_time(900);
    assert_eq!(streams.contract().accrued(&stream.id), QUARTER);

    streams.advance_time(900);
    assert_eq!(streams.contract().accrued(&stream.id), HALF);

    streams.advance_time(900);
    assert_eq!(streams.contract().accrued(&stream.id), THREE_QUARTERS);

    streams.advance_time(900);
    assert_eq!(streams.contract().accrued(&stream.id), DEPOSIT);
}

#[test]
fn accrual_floors_odd_division_and_never_exceeds_the_deposit() {
    let mut streams = PaymentStreams::new();
    // 10,000 stroops over 3 seconds: 3,333 per second once the remainder is
    // floored away.
    let stream = streams.start(10_000, 3);

    streams.advance_time(1);
    assert_eq!(streams.contract().accrued(&stream.id), 3_333);

    streams.advance_time(1);
    assert_eq!(streams.contract().accrued(&stream.id), 6_666);

    streams.advance_time(1);
    assert_eq!(streams.contract().accrued(&stream.id), 10_000);
    assert_eq!(streams.contract().accrued(&stream.id), stream.deposit);
}

#[test]
fn accrual_stops_at_the_end_time() {
    let mut streams = PaymentStreams::new();
    let stream = streams.start(DEPOSIT, DURATION);

    streams.advance_time(DURATION);
    assert_eq!(streams.contract().accrued(&stream.id), DEPOSIT);

    streams.advance_time(YEAR);
    assert_eq!(streams.contract().accrued(&stream.id), DEPOSIT);
    assert_eq!(streams.contract().withdrawable(&stream.id), DEPOSIT);
}

#[test]
fn a_later_stream_accrues_from_its_own_start_time() {
    let mut streams = PaymentStreams::new();
    let first = streams.start(DEPOSIT, DURATION);

    streams.advance_time(100);
    let second = streams.start(DEPOSIT, DURATION);
    streams.advance_time(100);

    assert_eq!(first.start_time, 0);
    assert_eq!(second.start_time, 100);
    assert_eq!(second.end_time, 100 + DURATION);
    assert_eq!(
        streams.contract().accrued(&first.id),
        linear_accrual(DEPOSIT, first.start_time, first.end_time, 200).unwrap()
    );
    assert_eq!(
        streams.contract().accrued(&second.id),
        linear_accrual(DEPOSIT, second.start_time, second.end_time, 200).unwrap()
    );
    assert!(streams.contract().accrued(&first.id) > streams.contract().accrued(&second.id));
}

#[test]
fn withdrawing_a_partial_amount_moves_tokens_and_records_it() {
    let mut streams = PaymentStreams::new();
    let stream = streams.start(DEPOSIT, DURATION);
    streams.advance_time(900);

    let paid = streams.withdraw(&streams.recipient, stream.id);

    assert_eq!(paid, QUARTER);
    assert_eq!(streams.contract().stream(&stream.id).withdrawn, QUARTER);
    assert_eq!(streams.balance(&streams.recipient), FUNDING + QUARTER);
    assert_eq!(streams.balance(&streams.contract_id), DEPOSIT - QUARTER);
    assert_eq!(streams.contract().total_withdrawn(), QUARTER);
    assert_eq!(streams.contract().withdrawable(&stream.id), 0);
}

#[test]
fn withdrawing_twice_without_new_accrual_is_rejected() {
    let mut streams = PaymentStreams::new();
    let stream = streams.start(DEPOSIT, DURATION);
    streams.advance_time(900);
    streams.withdraw(&streams.recipient, stream.id);

    let err = streams
        .contract()
        .try_withdraw(&streams.recipient, &stream.id);

    assert_eq!(err.unwrap_err().unwrap(), StreamError::NothingToWithdraw);
    assert_eq!(streams.balance(&streams.recipient), FUNDING + QUARTER);
    assert_eq!(streams.contract().total_withdrawn(), QUARTER);
}

#[test]
fn successive_withdrawals_pay_only_new_accrual() {
    let mut streams = PaymentStreams::new();
    let stream = streams.start(DEPOSIT, DURATION);

    streams.advance_time(900);
    assert_eq!(streams.withdraw(&streams.recipient, stream.id), QUARTER);

    streams.advance_time(900);
    assert_eq!(streams.withdraw(&streams.recipient, stream.id), QUARTER);

    assert_eq!(streams.contract().stream(&stream.id).withdrawn, HALF);
    assert_eq!(streams.contract().total_withdrawn(), HALF);
    assert_eq!(streams.balance(&streams.recipient), FUNDING + HALF);
    assert_eq!(streams.balance(&streams.contract_id), DEPOSIT - HALF);
}

#[test]
fn withdrawing_after_the_end_pays_the_whole_deposit() {
    let mut streams = PaymentStreams::new();
    let stream = streams.start(DEPOSIT, DURATION);
    streams.advance_time(DURATION + YEAR);

    let paid = streams.withdraw(&streams.recipient, stream.id);

    assert_eq!(paid, DEPOSIT);
    assert_eq!(streams.contract().stream(&stream.id).withdrawn, DEPOSIT);
    assert_eq!(streams.balance(&streams.recipient), FUNDING + DEPOSIT);
    assert_eq!(streams.balance(&streams.contract_id), 0);
    assert_eq!(streams.contract().total_withdrawn(), DEPOSIT);
}

#[test]
fn withdraw_rejects_a_non_recipient() {
    let mut streams = PaymentStreams::new();
    let stream = streams.start(DEPOSIT, DURATION);
    streams.advance_time(900);

    let err = streams
        .contract()
        .try_withdraw(&streams.outsider, &stream.id);
    assert_eq!(err.unwrap_err().unwrap(), StreamError::NotRecipient);

    let err = streams.contract().try_withdraw(&streams.sender, &stream.id);
    assert_eq!(err.unwrap_err().unwrap(), StreamError::NotRecipient);
    assert_eq!(streams.balance(&streams.recipient), FUNDING);
    assert_eq!(streams.contract().total_withdrawn(), 0);
}

#[test]
fn withdraw_rejects_an_unknown_stream() {
    let streams = PaymentStreams::new();

    let err = streams.contract().try_withdraw(&streams.recipient, &99);
    assert_eq!(err.unwrap_err().unwrap(), StreamError::StreamNotFound);
}

#[test]
fn sender_cancel_splits_accrued_and_refunded_tokens() {
    let mut streams = PaymentStreams::new();
    let stream = streams.start(DEPOSIT, DURATION);
    streams.advance_time(900);
    let cancelled_at = streams.now();

    let refund = streams.cancel(&streams.sender, stream.id);

    assert_eq!(refund, DEPOSIT - QUARTER);
    let cancelled = streams.contract().stream(&stream.id);
    assert!(cancelled.canceled);
    assert_eq!(cancelled.canceled_at, cancelled_at);
    assert_eq!(streams.contract().accrued(&stream.id), QUARTER);
    assert_eq!(streams.contract().withdrawable(&stream.id), QUARTER);
    assert_eq!(streams.balance(&streams.sender), FUNDING - DEPOSIT + refund);
    assert_eq!(streams.balance(&streams.contract_id), QUARTER);
    assert_eq!(streams.contract().total_refunded(), refund);
}

#[test]
fn recipient_can_withdraw_everything_accrued_after_cancellation() {
    let mut streams = PaymentStreams::new();
    let stream = streams.start(DEPOSIT, DURATION);
    streams.advance_time(900);
    let refund = streams.cancel(&streams.sender, stream.id);
    // Time keeps moving, but the cancelled stream has frozen its accrual.
    streams.advance_time(DURATION + YEAR);

    let paid = streams.withdraw(&streams.recipient, stream.id);

    assert_eq!(paid, QUARTER);
    assert_eq!(streams.balance(&streams.recipient), FUNDING + QUARTER);
    assert_eq!(streams.balance(&streams.contract_id), 0);
    assert_eq!(streams.contract().total_withdrawn(), QUARTER);
    assert_eq!(paid + refund, DEPOSIT);
}

#[test]
fn cancelling_after_partial_withdraw_refunds_only_unvested_remainder() {
    let mut streams = PaymentStreams::new();
    let stream = streams.start(DEPOSIT, DURATION);

    streams.advance_time(900);
    assert_eq!(streams.withdraw(&streams.recipient, stream.id), QUARTER);

    streams.advance_time(900);
    let refund = streams.cancel(&streams.sender, stream.id);
    assert_eq!(refund, DEPOSIT - HALF);

    let remaining = streams.withdraw(&streams.recipient, stream.id);
    assert_eq!(remaining, QUARTER);
    assert_eq!(streams.contract().total_withdrawn(), HALF);
    assert_eq!(streams.contract().total_refunded(), DEPOSIT - HALF);
    assert_eq!(HALF + refund, DEPOSIT);
    assert_eq!(streams.balance(&streams.contract_id), 0);
}

#[test]
fn cancelling_a_fully_vested_stream_refunds_nothing() {
    let mut streams = PaymentStreams::new();
    let stream = streams.start(DEPOSIT, DURATION);
    streams.advance_time(DURATION);
    let sender_before = streams.balance(&streams.sender);

    let refund = streams.cancel(&streams.sender, stream.id);

    assert_eq!(refund, 0);
    assert_eq!(streams.balance(&streams.sender), sender_before);
    assert!(streams.contract().stream(&stream.id).canceled);
    assert_eq!(streams.contract().total_refunded(), 0);
    assert_eq!(streams.contract().withdrawable(&stream.id), DEPOSIT);
}

#[test]
fn cancelling_twice_is_rejected() {
    let mut streams = PaymentStreams::new();
    let stream = streams.start(DEPOSIT, DURATION);
    streams.advance_time(900);
    let first_refund = streams.cancel(&streams.sender, stream.id);

    let err = streams.contract().try_cancel(&streams.sender, &stream.id);

    assert_eq!(err.unwrap_err().unwrap(), StreamError::AlreadyCanceled);
    assert_eq!(streams.contract().total_refunded(), first_refund);
}

#[test]
fn cancel_rejects_a_non_sender() {
    let mut streams = PaymentStreams::new();
    let stream = streams.start(DEPOSIT, DURATION);
    streams.advance_time(900);

    for caller in [&streams.recipient, &streams.outsider] {
        let err = streams.contract().try_cancel(caller, &stream.id);
        assert_eq!(err.unwrap_err().unwrap(), StreamError::NotSender);
    }
    assert!(!streams.contract().stream(&stream.id).canceled);
    assert_eq!(streams.contract().total_refunded(), 0);
}

#[test]
fn cancel_rejects_an_unknown_stream() {
    let streams = PaymentStreams::new();

    let err = streams.contract().try_cancel(&streams.sender, &99);
    assert_eq!(err.unwrap_err().unwrap(), StreamError::StreamNotFound);
}

#[test]
fn recipient_can_transfer_the_stream_to_another_address() {
    let mut streams = PaymentStreams::new();
    let stream = streams.start(DEPOSIT, DURATION);
    streams.advance_time(900);

    let moved = streams.retarget(&streams.recipient, stream.id, &streams.recipient2);

    assert_eq!(moved.recipient, streams.recipient2);
    assert_eq!(moved.deposit, DEPOSIT);
    assert_eq!(
        streams.contract().stream(&stream.id).recipient,
        streams.recipient2
    );

    let err = streams
        .contract()
        .try_withdraw(&streams.recipient, &stream.id);
    assert_eq!(err.unwrap_err().unwrap(), StreamError::NotRecipient);

    assert_eq!(streams.withdraw(&streams.recipient2, stream.id), QUARTER);
    assert_eq!(streams.balance(&streams.recipient2), FUNDING + QUARTER);
    assert_eq!(streams.balance(&streams.recipient), FUNDING);
}

#[test]
fn retarget_rejects_a_non_recipient() {
    let streams = PaymentStreams::new();
    let stream = streams.start(DEPOSIT, DURATION);

    for caller in [&streams.sender, &streams.outsider] {
        let err =
            streams
                .contract()
                .try_transfer_recipient(caller, &stream.id, &streams.recipient2);
        assert_eq!(err.unwrap_err().unwrap(), StreamError::NotRecipient);
    }
    assert_eq!(
        streams.contract().stream(&stream.id).recipient,
        streams.recipient
    );
}

#[test]
fn retarget_after_cancellation_moves_the_remaining_claim() {
    let mut streams = PaymentStreams::new();
    let stream = streams.start(DEPOSIT, DURATION);
    streams.advance_time(900);
    streams.cancel(&streams.sender, stream.id);

    streams.retarget(&streams.recipient, stream.id, &streams.recipient2);
    let err = streams
        .contract()
        .try_withdraw(&streams.recipient, &stream.id);
    assert_eq!(err.unwrap_err().unwrap(), StreamError::NotRecipient);

    assert_eq!(streams.withdraw(&streams.recipient2, stream.id), QUARTER);
    assert_eq!(streams.balance(&streams.recipient2), FUNDING + QUARTER);
    assert_eq!(streams.balance(&streams.contract_id), 0);
}

#[test]
fn stream_getter_returns_the_stored_stream_and_rejects_unknown_ids() {
    let streams = PaymentStreams::new();
    let stream = streams.start(DEPOSIT, DURATION);

    assert_eq!(streams.contract().stream(&stream.id), stream);
    let err = streams.contract().try_stream(&99);
    assert_eq!(err.unwrap_err().unwrap(), StreamError::StreamNotFound);
}

#[test]
fn accrued_and_withdrawable_getters_match_and_reject_unknown_ids() {
    let mut streams = PaymentStreams::new();
    let stream = streams.start(DEPOSIT, DURATION);
    streams.advance_time(900);

    assert_eq!(streams.contract().accrued(&stream.id), QUARTER);
    assert_eq!(streams.contract().withdrawable(&stream.id), QUARTER);
    assert_eq!(
        streams.contract().try_accrued(&99).unwrap_err().unwrap(),
        StreamError::StreamNotFound
    );
    assert_eq!(
        streams
            .contract()
            .try_withdrawable(&99)
            .unwrap_err()
            .unwrap(),
        StreamError::StreamNotFound
    );
}

#[test]
fn totals_track_deposits_withdrawals_and_refunds() {
    let mut streams = PaymentStreams::new();
    let first = streams.start(DEPOSIT, DURATION);
    let second = streams.create(&streams.sender2, &streams.recipient2, 2_000 * ONE, DURATION);
    streams.advance_time(900);

    let paid = streams.withdraw(&streams.recipient, first.id);
    let refund = streams.cancel(&streams.sender2, second.id);

    assert_eq!(paid, QUARTER);
    assert_eq!(refund, 2_000 * ONE - 500 * ONE);
    assert_eq!(streams.contract().total_deposited(), 12_000 * ONE);
    assert_eq!(streams.contract().total_withdrawn(), paid);
    assert_eq!(streams.contract().total_refunded(), refund);
    assert_eq!(streams.contract().stream_count(), 2);
    assert_eq!(
        streams.balance(&streams.contract_id),
        12_000 * ONE - paid - refund
    );
}
