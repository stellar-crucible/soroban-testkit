mod common;

use common::setup;
use soroban_sdk::testutils::Ledger as _;

#[test]
fn fixture_initializes_with_empty_rfps() {
    let fx = setup();
    assert_eq!(fx.client().get_rfp(&1), None);
    assert_eq!(fx.client().get_commit(&1, &fx.vendor_a), None);
}

#[test]
fn create_rfp_escrows_max_budget_and_stores_deadlines() {
    let fx = setup();
    let buyer_before = fx.token().balance(&fx.buyer);
    fx.create_default_rfp(1);

    assert_eq!(fx.token().balance(&fx.buyer), buyer_before - 10_000);
    assert_eq!(fx.token().balance(&fx.id), 10_000);
    let rfp = fx.client().get_rfp(&1).unwrap();
    assert_eq!(rfp.max_budget, 10_000);
    assert_eq!(rfp.bid_bond, 500);
    assert_eq!(rfp.commit_deadline, 20);
    assert_eq!(rfp.reveal_deadline, 40);
    assert!(!rfp.finalized);
}

#[test]
fn commit_bid_escrows_bond_and_stores_sha256_hash() {
    let fx = setup();
    fx.create_default_rfp(1);
    let before = fx.token().balance(&fx.vendor_a);
    fx.commit(&fx.vendor_a, 1, 7_500, 11);

    assert_eq!(fx.token().balance(&fx.vendor_a), before - 500);
    let commit = fx.client().get_commit(&1, &fx.vendor_a).unwrap();
    assert_eq!(commit.bond_paid, 500);
    assert!(!commit.revealed);
    assert_eq!(commit.bid_amount, 0);
}

#[test]
fn reveal_verifies_salted_sha256_preimage() {
    let fx = setup();
    fx.create_default_rfp(1);
    fx.commit(&fx.vendor_a, 1, 7_500, 11);

    fx.env.ledger().set_sequence_number(25);
    fx.client()
        .reveal_bid(&fx.vendor_a, &1, &7_500, &fx.salt(11));

    let commit = fx.client().get_commit(&1, &fx.vendor_a).unwrap();
    assert!(commit.revealed);
    assert_eq!(commit.bid_amount, 7_500);
}

#[test]
fn finalize_selects_lowest_revealed_bid_and_refunds_surplus() {
    let fx = setup();
    let buyer_start = fx.token().balance(&fx.buyer);
    fx.create_default_rfp(1);
    fx.commit(&fx.vendor_a, 1, 8_000, 1);
    fx.commit(&fx.vendor_b, 1, 6_200, 2);
    fx.commit(&fx.vendor_c, 1, 9_100, 3);

    fx.env.ledger().set_sequence_number(25);
    fx.client()
        .reveal_bid(&fx.vendor_a, &1, &8_000, &fx.salt(1));
    fx.client()
        .reveal_bid(&fx.vendor_b, &1, &6_200, &fx.salt(2));
    fx.client()
        .reveal_bid(&fx.vendor_c, &1, &9_100, &fx.salt(3));

    fx.env.ledger().set_sequence_number(41);
    fx.client().finalize_auction(&1);

    let rfp = fx.client().get_rfp(&1).unwrap();
    assert!(rfp.finalized);
    assert_eq!(rfp.winner, Some(fx.vendor_b.clone()));
    assert_eq!(rfp.winning_bid, 6_200);
    assert_eq!(fx.token().balance(&fx.buyer), buyer_start - 6_200);
}

#[test]
fn unrevealed_commits_do_not_compete_for_winner() {
    let fx = setup();
    fx.create_default_rfp(1);
    fx.commit(&fx.vendor_a, 1, 1_000, 1);
    fx.commit(&fx.vendor_b, 1, 7_000, 2);

    fx.env.ledger().set_sequence_number(25);
    fx.client()
        .reveal_bid(&fx.vendor_b, &1, &7_000, &fx.salt(2));

    fx.env.ledger().set_sequence_number(41);
    fx.client().finalize_auction(&1);

    let rfp = fx.client().get_rfp(&1).unwrap();
    assert_eq!(rfp.winner, Some(fx.vendor_b.clone()));
    assert_eq!(rfp.winning_bid, 7_000);
}

#[test]
fn finalize_with_no_reveals_refunds_entire_budget_to_buyer() {
    let fx = setup();
    let buyer_start = fx.token().balance(&fx.buyer);
    fx.create_default_rfp(1);
    fx.commit(&fx.vendor_a, 1, 5_000, 1);

    fx.env.ledger().set_sequence_number(41);
    fx.client().finalize_auction(&1);

    let rfp = fx.client().get_rfp(&1).unwrap();
    assert!(rfp.finalized);
    assert_eq!(rfp.winner, None);
    assert_eq!(fx.token().balance(&fx.buyer), buyer_start);
}

#[test]
fn milestone_payouts_pay_winner_and_release_bond_on_final_milestone() {
    let fx = setup();
    let vendor_start = fx.token().balance(&fx.vendor_b);
    fx.create_default_rfp(1);
    fx.commit(&fx.vendor_b, 1, 6_001, 2);

    fx.env.ledger().set_sequence_number(25);
    fx.client()
        .reveal_bid(&fx.vendor_b, &1, &6_001, &fx.salt(2));
    fx.env.ledger().set_sequence_number(41);
    fx.client().finalize_auction(&1);

    fx.client().release_milestone(&fx.buyer, &1);
    assert_eq!(fx.token().balance(&fx.vendor_b), vendor_start - 500 + 3_000);

    fx.client().release_milestone(&fx.buyer, &1);
    assert_eq!(fx.token().balance(&fx.vendor_b), vendor_start + 6_001);
    assert_eq!(fx.token().balance(&fx.id), 0);
}

#[test]
fn non_winners_can_refund_bid_bonds_after_finalization() {
    let fx = setup();
    let a_start = fx.token().balance(&fx.vendor_a);
    let c_start = fx.token().balance(&fx.vendor_c);
    fx.create_default_rfp(1);
    fx.commit(&fx.vendor_a, 1, 8_000, 1);
    fx.commit(&fx.vendor_b, 1, 6_000, 2);
    fx.commit(&fx.vendor_c, 1, 9_000, 3);

    fx.env.ledger().set_sequence_number(25);
    fx.client()
        .reveal_bid(&fx.vendor_a, &1, &8_000, &fx.salt(1));
    fx.client()
        .reveal_bid(&fx.vendor_b, &1, &6_000, &fx.salt(2));

    fx.env.ledger().set_sequence_number(41);
    fx.client().finalize_auction(&1);

    fx.client().refund_bond(&fx.vendor_a, &1);
    fx.client().refund_bond(&fx.vendor_c, &1);
    assert_eq!(fx.token().balance(&fx.vendor_a), a_start);
    assert_eq!(fx.token().balance(&fx.vendor_c), c_start);
}

#[test]
fn commitment_hash_is_domain_separated_by_bidder_and_salt() {
    let fx = setup();
    let h1 = fx
        .client()
        .compute_commitment(&fx.vendor_a, &1, &5_000, &fx.salt(1));
    let h2 = fx
        .client()
        .compute_commitment(&fx.vendor_b, &1, &5_000, &fx.salt(1));
    let h3 = fx
        .client()
        .compute_commitment(&fx.vendor_a, &1, &5_000, &fx.salt(2));
    assert_ne!(h1, h2);
    assert_ne!(h1, h3);
}
