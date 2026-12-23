//! What the airdrop publishes and authorizes, checked with
//! `soroban-testkit-assert`: distribution events, token transfers, signers,
//! balance conservation, and a full claim plus clawback lifecycle.

mod common;

use common::*;
use soroban_sdk::Address;
use soroban_testkit_assert::events::{EventLog, EventMatcher};
use soroban_testkit_assert::{
    assert_auth_matches, assert_balance_conserved, assert_event_count_range,
    assert_event_topic_count,
};
use soroban_testkit_example_merkle_airdrop::AirdropError;

#[test]
fn initialize_publishes_the_funding_event_and_a_token_transfer() {
    let airdrop = Airdrop::deployed(&[1_000 * ONE, 2_000 * ONE]);
    let env = airdrop.ctx.env.clone();

    airdrop.contract().initialize(&airdrop.config);

    assert_event_topic_count!(&env, from = airdrop.contract_id, "fund", 1);
    assert_event_topic_count!(&env, from = airdrop.token, "transfer", 1);
    assert_event_count_range!(&env, 2);
    let (total_allocation, deadline) = (airdrop.total_allocation, airdrop.deadline);
    EventMatcher::new(&env)
        .from_contract(&airdrop.contract_id)
        .with_topic("fund")
        .assert_data_matches(move |data| {
            data.deserialize::<(i128, u64)>() == Some((total_allocation, deadline))
        });
}

#[test]
fn a_claim_publishes_its_event_and_a_token_transfer() {
    let airdrop = Airdrop::new();
    let env = airdrop.ctx.env.clone();

    let paid = airdrop.claim(0);

    assert_event_topic_count!(&env, from = airdrop.contract_id, "claim", 1);
    assert_event_topic_count!(&env, from = airdrop.token, "transfer", 1);
    assert_event_count_range!(&env, 2);
    EventMatcher::new(&env)
        .from_contract(&airdrop.contract_id)
        .with_topic("claim")
        .assert_data_matches(move |data| data.deserialize::<(u32, i128)>() == Some((0, paid)));
}

#[test]
fn a_claim_with_a_bad_proof_emits_nothing() {
    let airdrop = Airdrop::new();
    let env = airdrop.ctx.env.clone();

    let err = airdrop.contract().try_claim(
        &airdrop.recipients[0],
        &0,
        &(airdrop.amounts[0] + 1),
        &airdrop.proofs[0],
    );
    assert_eq!(err.unwrap_err().unwrap(), AirdropError::InvalidProof);

    assert_event_topic_count!(&env, "claim", 0);
    assert_event_topic_count!(&env, from = airdrop.token, "transfer", 0);
    EventMatcher::new(&env)
        .with_topic("claim")
        .assert_not_emitted();
}

#[test]
fn a_double_claim_emits_nothing() {
    let airdrop = Airdrop::new();
    let env = airdrop.ctx.env.clone();
    airdrop.claim(0);

    let err = airdrop.contract().try_claim(
        &airdrop.recipients[0],
        &0,
        &airdrop.amounts[0],
        &airdrop.proofs[0],
    );
    assert_eq!(err.unwrap_err().unwrap(), AirdropError::AlreadyClaimed);

    assert_event_topic_count!(&env, "claim", 0);
    assert_event_topic_count!(&env, from = airdrop.token, "transfer", 0);
    EventMatcher::new(&env)
        .with_topic("claim")
        .assert_not_emitted();
}

#[test]
fn clawback_publishes_its_event_and_a_refund_transfer() {
    let mut airdrop = Airdrop::new();
    let claimed = airdrop.claim(0);
    airdrop.expire_claims();
    let env = airdrop.ctx.env.clone();

    let clawed_back = airdrop.contract().clawback(&airdrop.admin);

    assert_event_topic_count!(&env, from = airdrop.contract_id, "clawback", 1);
    assert_event_topic_count!(&env, from = airdrop.token, "transfer", 1);
    assert_event_count_range!(&env, 2);
    EventMatcher::new(&env)
        .from_contract(&airdrop.contract_id)
        .with_topic("clawback")
        .assert_data_matches(move |data| {
            data.deserialize::<(i128, i128)>() == Some((clawed_back, claimed))
        });
}

#[test]
fn clawback_after_all_claimed_emits_zero_refund_without_a_transfer() {
    let mut airdrop = Airdrop::new();
    airdrop.claim_all();
    airdrop.expire_claims();
    let env = airdrop.ctx.env.clone();
    let total = airdrop.total_allocation;

    let clawed_back = airdrop.contract().clawback(&airdrop.admin);

    assert_eq!(clawed_back, 0);
    assert_event_topic_count!(&env, from = airdrop.contract_id, "clawback", 1);
    assert_event_topic_count!(&env, from = airdrop.token, "transfer", 0);
    assert_event_count_range!(&env, 1);
    EventMatcher::new(&env)
        .from_contract(&airdrop.contract_id)
        .with_topic("clawback")
        .assert_data_matches(move |data| data.deserialize::<(i128, i128)>() == Some((0, total)));
}

#[test]
fn every_mutation_requires_its_actor() {
    let mut airdrop = Airdrop::deployed(&[1_000 * ONE, 2_000 * ONE]);
    let env = airdrop.ctx.env.clone();

    airdrop.contract().initialize(&airdrop.config);
    assert_auth_matches!(&env, {
        invoker: airdrop.admin,
        function: "initialize",
        args: [airdrop.config.clone()],
    });

    airdrop.claim(0);
    assert_auth_matches!(&env, {
        invoker: airdrop.recipients[0],
        function: "claim",
        args: [
            airdrop.recipients[0].clone(),
            0u32,
            airdrop.amounts[0],
            airdrop.proofs[0].clone()
        ],
    });

    airdrop.expire_claims();
    airdrop.contract().clawback(&airdrop.admin);
    assert_auth_matches!(&env, {
        invoker: airdrop.admin,
        function: "clawback",
        args: [airdrop.admin.clone()],
    });
}

#[test]
fn a_claim_conserves_the_token() {
    let airdrop = Airdrop::new();

    let paid = assert_balance_conserved!(
        accounts: [
            (&airdrop.contract_id, "airdrop"),
            (&airdrop.recipients[0], "recipient"),
        ],
        balance: |addr: &Address| airdrop.token().balance(addr),
        call: {
            airdrop.claim(0)
        }
    );

    assert_eq!(paid, airdrop.amounts[0]);
    assert_eq!(airdrop.balance(&airdrop.recipients[0]), paid);
    assert_eq!(
        airdrop.balance(&airdrop.contract_id),
        airdrop.total_allocation - paid
    );
}

#[test]
fn a_clawback_conserves_the_token() {
    let mut airdrop = Airdrop::new();
    let claimed = airdrop.claim(0);
    airdrop.expire_claims();

    let clawed_back = assert_balance_conserved!(
        accounts: [
            (&airdrop.contract_id, "airdrop"),
            (&airdrop.admin, "admin"),
        ],
        balance: |addr: &Address| airdrop.token().balance(addr),
        call: {
            airdrop.contract().clawback(&airdrop.admin)
        }
    );

    assert_eq!(clawed_back, airdrop.total_allocation - claimed);
    assert_eq!(airdrop.balance(&airdrop.admin), FUNDING + clawed_back);
    assert_eq!(airdrop.balance(&airdrop.contract_id), 0);
}

#[test]
fn an_event_log_counts_a_whole_airdrop_lifecycle() {
    let mut airdrop = Airdrop::new();
    let env = airdrop.ctx.env.clone();
    let mut log = EventLog::new(&env);

    airdrop.claim(0);
    log.collect();
    airdrop.claim(1);
    log.collect();
    airdrop.expire_claims();
    airdrop.contract().clawback(&airdrop.admin);
    log.collect();

    assert_event_topic_count!(log, from = airdrop.contract_id, "claim", 2);
    assert_event_topic_count!(log, from = airdrop.contract_id, "clawback", 1);
    assert_event_topic_count!(log, from = airdrop.token, "transfer", 3);
    assert_event_count_range!(log, 6);
}
