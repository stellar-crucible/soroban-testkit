//! What the stream contract publishes and authorizes, checked with
//! `soroban-testkit-assert`: events across the stream contract and the token,
//! event payloads, signers, and token conservation across every mutation.

mod common;

use common::*;
use soroban_sdk::Address;
use soroban_testkit_assert::events::{EventLog, EventMatcher};
use soroban_testkit_assert::{
    assert_auth_matches, assert_balance_conserved, assert_event_count_range,
    assert_event_topic_count,
};
use soroban_testkit_example_payment_stream::StreamError;

const QUARTER: i128 = 2_500 * ONE;

#[test]
fn create_stream_publishes_its_event_and_a_token_transfer() {
    let streams = PaymentStreams::new();
    let env = &streams.ctx.env;

    let stream = streams.start(DEPOSIT, DURATION);

    assert_event_topic_count!(env, from = streams.contract_id, "create", 1);
    assert_event_topic_count!(env, from = streams.token, "transfer", 1);
    assert_event_count_range!(env, 2);
    let (id, end_time) = (stream.id, stream.end_time);
    EventMatcher::new(env)
        .from_contract(&streams.contract_id)
        .with_topic("create")
        .assert_data_matches(move |data| {
            data.deserialize::<(u64, i128, u64)>() == Some((id, DEPOSIT, end_time))
        });
}

#[test]
fn withdraw_publishes_its_event_and_a_transfer() {
    let mut streams = PaymentStreams::new();
    let env = streams.ctx.env.clone();
    let stream = streams.start(DEPOSIT, DURATION);
    streams.advance_time(900);

    let paid = streams.withdraw(&streams.recipient, stream.id);

    assert_event_topic_count!(&env, from = streams.contract_id, "withdraw", 1);
    assert_event_topic_count!(&env, from = streams.token, "transfer", 1);
    assert_event_count_range!(&env, 2);
    let id = stream.id;
    EventMatcher::new(&env)
        .from_contract(&streams.contract_id)
        .with_topic("withdraw")
        .assert_data_matches(move |data| data.deserialize::<(u64, i128)>() == Some((id, paid)));
}

#[test]
fn cancel_publishes_its_event_and_a_refund_transfer() {
    let mut streams = PaymentStreams::new();
    let env = streams.ctx.env.clone();
    let stream = streams.start(DEPOSIT, DURATION);
    streams.advance_time(900);

    let refund = streams.cancel(&streams.sender, stream.id);

    assert_event_topic_count!(&env, from = streams.contract_id, "cancel", 1);
    assert_event_topic_count!(&env, from = streams.token, "transfer", 1);
    assert_event_count_range!(&env, 2);
    let id = stream.id;
    EventMatcher::new(&env)
        .from_contract(&streams.contract_id)
        .with_topic("cancel")
        .assert_data_matches(move |data| data.deserialize::<(u64, i128)>() == Some((id, refund)));
}

#[test]
fn cancelling_a_fully_vested_stream_emits_a_zero_refund_without_a_transfer() {
    let mut streams = PaymentStreams::new();
    let env = streams.ctx.env.clone();
    let stream = streams.start(DEPOSIT, DURATION);
    streams.advance_time(DURATION);

    let refund = streams.cancel(&streams.sender, stream.id);

    assert_eq!(refund, 0);
    assert_event_topic_count!(&env, from = streams.contract_id, "cancel", 1);
    assert_event_topic_count!(&env, from = streams.token, "transfer", 0);
    assert_event_count_range!(&env, 1);
    let id = stream.id;
    EventMatcher::new(&env)
        .from_contract(&streams.contract_id)
        .with_topic("cancel")
        .assert_data_matches(move |data| data.deserialize::<(u64, i128)>() == Some((id, 0)));
}

#[test]
fn retarget_publishes_its_event_and_moves_no_tokens() {
    let streams = PaymentStreams::new();
    let env = &streams.ctx.env;
    let stream = streams.start(DEPOSIT, DURATION);

    streams.retarget(&streams.recipient, stream.id, &streams.recipient2);

    assert_event_topic_count!(env, from = streams.contract_id, "retarget", 1);
    assert_event_topic_count!(env, from = streams.token, "transfer", 0);
    assert_event_count_range!(env, 1);
    let (id, new_recipient) = (stream.id, streams.recipient2.clone());
    EventMatcher::new(env)
        .from_contract(&streams.contract_id)
        .with_topic("retarget")
        .assert_data_matches(move |data| {
            data.deserialize::<(u64, Address)>() == Some((id, new_recipient.clone()))
        });
}

#[test]
fn a_failed_withdraw_emits_nothing() {
    let streams = PaymentStreams::new();
    let env = &streams.ctx.env;
    let stream = streams.start(DEPOSIT, DURATION);

    let err = streams
        .contract()
        .try_withdraw(&streams.recipient, &stream.id);
    assert_eq!(err.unwrap_err().unwrap(), StreamError::NothingToWithdraw);

    assert_event_topic_count!(env, "withdraw", 0);
    assert_event_topic_count!(env, from = streams.token, "transfer", 0);
    EventMatcher::new(env)
        .with_topic("withdraw")
        .assert_not_emitted();
}

#[test]
fn a_failed_cancel_emits_nothing() {
    let streams = PaymentStreams::new();
    let env = &streams.ctx.env;
    let stream = streams.start(DEPOSIT, DURATION);

    let err = streams.contract().try_cancel(&streams.outsider, &stream.id);
    assert_eq!(err.unwrap_err().unwrap(), StreamError::NotSender);

    assert_event_topic_count!(env, "cancel", 0);
    assert_event_topic_count!(env, from = streams.token, "transfer", 0);
    EventMatcher::new(env)
        .with_topic("cancel")
        .assert_not_emitted();
}

#[test]
fn every_mutation_requires_its_actor() {
    let mut streams = PaymentStreams::new();
    let env = streams.ctx.env.clone();

    let stream = streams.start(DEPOSIT, DURATION);
    assert_auth_matches!(&env, {
        invoker: streams.sender,
        function: "create_stream",
        args: [
            streams.sender.clone(),
            streams.recipient.clone(),
            streams.token.clone(),
            DEPOSIT,
            DURATION
        ],
    });

    streams.advance_time(900);
    streams.withdraw(&streams.recipient, stream.id);
    assert_auth_matches!(&env, {
        invoker: streams.recipient,
        function: "withdraw",
        args: [streams.recipient.clone(), stream.id],
    });

    streams.retarget(&streams.recipient, stream.id, &streams.recipient2);
    assert_auth_matches!(&env, {
        invoker: streams.recipient,
        function: "transfer_recipient",
        args: [streams.recipient.clone(), stream.id, streams.recipient2.clone()],
    });

    streams.cancel(&streams.sender, stream.id);
    assert_auth_matches!(&env, {
        invoker: streams.sender,
        function: "cancel",
        args: [streams.sender.clone(), stream.id],
    });
}

#[test]
fn a_deposit_conserves_the_token() {
    let streams = PaymentStreams::new();

    assert_balance_conserved!(
        accounts: [
            (&streams.sender, "sender"),
            (&streams.contract_id, "stream"),
        ],
        balance: |addr: &Address| streams.token().balance(addr),
        call: {
            streams.start(DEPOSIT, DURATION);
        }
    );

    assert_eq!(streams.balance(&streams.sender), FUNDING - DEPOSIT);
    assert_eq!(streams.balance(&streams.contract_id), DEPOSIT);
}

#[test]
fn a_withdrawal_conserves_the_token() {
    let mut streams = PaymentStreams::new();
    let stream = streams.start(DEPOSIT, DURATION);
    streams.advance_time(900);

    let paid = assert_balance_conserved!(
        accounts: [
            (&streams.contract_id, "stream"),
            (&streams.recipient, "recipient"),
        ],
        balance: |addr: &Address| streams.token().balance(addr),
        call: {
            streams.withdraw(&streams.recipient, stream.id)
        }
    );

    assert_eq!(paid, QUARTER);
    assert_eq!(streams.balance(&streams.recipient), FUNDING + QUARTER);
    assert_eq!(streams.balance(&streams.contract_id), DEPOSIT - QUARTER);
}

#[test]
fn a_cancellation_conserves_the_token() {
    let mut streams = PaymentStreams::new();
    let stream = streams.start(DEPOSIT, DURATION);
    streams.advance_time(900);

    let refund = assert_balance_conserved!(
        accounts: [
            (&streams.contract_id, "stream"),
            (&streams.sender, "sender"),
        ],
        balance: |addr: &Address| streams.token().balance(addr),
        call: {
            streams.cancel(&streams.sender, stream.id)
        }
    );

    assert_eq!(refund, DEPOSIT - QUARTER);
    assert_eq!(streams.balance(&streams.sender), FUNDING - DEPOSIT + refund);
    assert_eq!(streams.balance(&streams.contract_id), QUARTER);
}

#[test]
fn an_event_log_counts_a_whole_stream_lifecycle() {
    let mut streams = PaymentStreams::new();
    let env = streams.ctx.env.clone();
    let mut log = EventLog::new(&env);

    let stream = streams.start(DEPOSIT, DURATION);
    log.collect();
    streams.advance_time(900);
    streams.withdraw(&streams.recipient, stream.id);
    log.collect();
    streams.advance_time(900);
    streams.retarget(&streams.recipient, stream.id, &streams.recipient2);
    log.collect();
    streams.cancel(&streams.sender, stream.id);
    log.collect();
    streams.withdraw(&streams.recipient2, stream.id);
    log.collect();

    assert_event_topic_count!(log, from = streams.contract_id, "create", 1);
    assert_event_topic_count!(log, from = streams.contract_id, "withdraw", 2);
    assert_event_topic_count!(log, from = streams.contract_id, "retarget", 1);
    assert_event_topic_count!(log, from = streams.contract_id, "cancel", 1);
    assert_event_topic_count!(log, from = streams.token, "transfer", 4);
    assert_event_count_range!(log, 9);
}
