mod common;

use common::setup;
use soroban_sdk::testutils::Ledger as _;
use soroban_testkit_assert::events::EventMatcher;
use soroban_testkit_assert::{
    assert_auth_matches, assert_contract_error, assert_event_topic_count,
};
use soroban_testkit_example_reverse_auction::AuctionError;

#[test]
fn rfp_creation_requires_buyer_auth_and_emits_event() {
    let fx = setup();
    fx.create_default_rfp(1);
    assert_auth_matches!(fx.env, {
        invoker: fx.buyer,
        function: "create_rfp",
        args: [fx.buyer.clone(), 1u32, 10_000i128, 500i128, 20u32, 40u32, 2u32],
    });
    EventMatcher::new(&fx.env)
        .from_contract(&fx.id)
        .with_topic("rfp_new")
        .assert_emitted();
}

#[test]
fn commit_and_reveal_emit_expected_events() {
    let fx = setup();
    fx.create_default_rfp(1);
    fx.commit(&fx.vendor_a, 1, 7_000, 1);
    assert_event_topic_count!(fx.env, "commit", 1);

    fx.env.ledger().set_sequence_number(25);
    fx.client()
        .reveal_bid(&fx.vendor_a, &1, &7_000, &fx.salt(1));
    assert_event_topic_count!(fx.env, "reveal", 1);
}

#[test]
fn finalize_and_milestone_payout_emit_events() {
    let fx = setup();
    fx.create_default_rfp(1);
    fx.commit(&fx.vendor_a, 1, 7_000, 1);
    fx.env.ledger().set_sequence_number(25);
    fx.client()
        .reveal_bid(&fx.vendor_a, &1, &7_000, &fx.salt(1));
    fx.env.ledger().set_sequence_number(41);
    fx.client().finalize_auction(&1);
    assert_event_topic_count!(fx.env, "finalize", 1);

    fx.client().release_milestone(&fx.buyer, &1);
    assert_event_topic_count!(fx.env, "payout", 1);
}

#[test]
fn wrong_salt_or_amount_fails_reveal_verification() {
    let fx = setup();
    fx.create_default_rfp(1);
    fx.commit(&fx.vendor_a, 1, 7_000, 1);
    fx.env.ledger().set_sequence_number(25);

    let bad_salt = fx
        .client()
        .try_reveal_bid(&fx.vendor_a, &1, &7_000, &fx.salt(9));
    assert_contract_error!(bad_salt, AuctionError::InvalidCommitment.into());

    let bad_amount = fx
        .client()
        .try_reveal_bid(&fx.vendor_a, &1, &6_999, &fx.salt(1));
    assert_contract_error!(bad_amount, AuctionError::InvalidCommitment.into());
}

#[test]
fn commit_after_deadline_is_rejected() {
    let fx = setup();
    fx.create_default_rfp(1);
    fx.env.ledger().set_sequence_number(21);
    let hash = fx
        .client()
        .compute_commitment(&fx.vendor_a, &1, &5_000, &fx.salt(1));
    let res = fx.client().try_commit_bid(&fx.vendor_a, &1, &hash);
    assert_contract_error!(res, AuctionError::CommitPhaseClosed.into());
}

#[test]
fn reveal_before_commit_deadline_is_rejected() {
    let fx = setup();
    fx.create_default_rfp(1);
    fx.commit(&fx.vendor_a, 1, 5_000, 1);
    let res = fx
        .client()
        .try_reveal_bid(&fx.vendor_a, &1, &5_000, &fx.salt(1));
    assert_contract_error!(res, AuctionError::RevealPhaseNotOpen.into());
}

#[test]
fn reveal_after_reveal_deadline_is_rejected() {
    let fx = setup();
    fx.create_default_rfp(1);
    fx.commit(&fx.vendor_a, 1, 5_000, 1);
    fx.env.ledger().set_sequence_number(41);
    let res = fx
        .client()
        .try_reveal_bid(&fx.vendor_a, &1, &5_000, &fx.salt(1));
    assert_contract_error!(res, AuctionError::RevealPhaseClosed.into());
}

#[test]
fn finalize_before_reveal_deadline_is_rejected() {
    let fx = setup();
    fx.create_default_rfp(1);
    fx.env.ledger().set_sequence_number(40);
    let res = fx.client().try_finalize_auction(&1);
    assert_contract_error!(res, AuctionError::RevealPhaseNotEnded.into());
}

#[test]
fn winner_cannot_refund_bond_early() {
    let fx = setup();
    fx.create_default_rfp(1);
    fx.commit(&fx.vendor_a, 1, 5_000, 1);
    fx.env.ledger().set_sequence_number(25);
    fx.client()
        .reveal_bid(&fx.vendor_a, &1, &5_000, &fx.salt(1));
    fx.env.ledger().set_sequence_number(41);
    fx.client().finalize_auction(&1);

    let res = fx.client().try_refund_bond(&fx.vendor_a, &1);
    assert_contract_error!(res, AuctionError::WinnerCannotRefundBond.into());
}

#[test]
fn non_buyer_cannot_release_milestone() {
    let fx = setup();
    fx.create_default_rfp(1);
    fx.commit(&fx.vendor_a, 1, 5_000, 1);
    fx.env.ledger().set_sequence_number(25);
    fx.client()
        .reveal_bid(&fx.vendor_a, &1, &5_000, &fx.salt(1));
    fx.env.ledger().set_sequence_number(41);
    fx.client().finalize_auction(&1);

    let res = fx.client().try_release_milestone(&fx.vendor_a, &1);
    assert_contract_error!(res, AuctionError::Unauthorized.into());
}
