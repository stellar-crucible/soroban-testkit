mod common;

use common::setup;
use soroban_sdk::testutils::Ledger as _;

#[test]
fn fixture_initializes_with_no_pools() {
    let fx = setup();
    assert_eq!(fx.client().get_pool(&1), None);
    assert_eq!(fx.client().get_outcome_total(&1, &0), 0);
}

#[test]
fn create_pool_stores_outcomes_cutoff_and_rake() {
    let fx = setup();
    fx.create_default_pool(1);
    let pool = fx.client().get_pool(&1).unwrap();
    assert_eq!(pool.num_outcomes, 3);
    assert_eq!(pool.cutoff_ledger, 50);
    assert_eq!(pool.rake_bps, 500);
    assert_eq!(pool.total_pool, 0);
    assert!(!pool.finalized);
}

#[test]
fn placing_multi_outcome_bets_updates_pool_and_outcome_totals() {
    let fx = setup();
    fx.create_default_pool(1);
    fx.client().place_bet(&fx.bettor_a, &1, &0, &1_000);
    fx.client().place_bet(&fx.bettor_b, &1, &1, &3_000);
    fx.client().place_bet(&fx.bettor_c, &1, &0, &2_000);

    let pool = fx.client().get_pool(&1).unwrap();
    assert_eq!(pool.total_pool, 6_000);
    assert_eq!(fx.client().get_outcome_total(&1, &0), 3_000);
    assert_eq!(fx.client().get_outcome_total(&1, &1), 3_000);
    assert_eq!(fx.client().get_outcome_total(&1, &2), 0);
}

#[test]
fn betting_is_accepted_on_the_exact_cutoff_ledger() {
    let fx = setup();
    fx.create_default_pool(1);
    fx.env.ledger().set_sequence_number(50);
    fx.client().place_bet(&fx.bettor_a, &1, &0, &500);
    assert_eq!(fx.client().get_bet(&1, &fx.bettor_a, &0), 500);
}

#[test]
fn finalize_deducts_rake_to_treasury_and_sets_distributable_pool() {
    let fx = setup();
    fx.create_default_pool(1);
    fx.client().place_bet(&fx.bettor_a, &1, &0, &2_000);
    fx.client().place_bet(&fx.bettor_b, &1, &1, &8_000);

    fx.env.ledger().set_sequence_number(51);
    fx.client().finalize_outcome(&fx.oracle, &1, &0);

    let pool = fx.client().get_pool(&1).unwrap();
    assert!(pool.finalized);
    assert!(!pool.zero_winner_refund);
    assert_eq!(pool.rake_amount, 500);
    assert_eq!(pool.distributable_pool, 9_500);
    assert_eq!(fx.token().balance(&fx.treasury), 500);
}

#[test]
fn proportional_winner_payouts_split_distributable_pool() {
    let fx = setup();
    fx.create_default_pool(1);
    fx.client().place_bet(&fx.bettor_a, &1, &0, &1_000);
    fx.client().place_bet(&fx.bettor_c, &1, &0, &3_000);
    fx.client().place_bet(&fx.bettor_b, &1, &1, &6_000);

    fx.env.ledger().set_sequence_number(51);
    fx.client().finalize_outcome(&fx.oracle, &1, &0);

    let p_a = fx.client().claim_payout(&fx.bettor_a, &1);
    let p_c = fx.client().claim_payout(&fx.bettor_c, &1);
    assert_eq!(p_a, 2_375);
    assert_eq!(p_c, 7_125);
    assert_eq!(fx.token().balance(&fx.id), 0);
}

#[test]
fn zero_winner_outcome_triggers_full_refund_with_zero_rake() {
    let fx = setup();
    let a_start = fx.token().balance(&fx.bettor_a);
    let b_start = fx.token().balance(&fx.bettor_b);
    fx.create_default_pool(1);
    fx.client().place_bet(&fx.bettor_a, &1, &0, &2_000);
    fx.client().place_bet(&fx.bettor_b, &1, &1, &3_000);

    fx.env.ledger().set_sequence_number(51);
    fx.client().finalize_outcome(&fx.oracle, &1, &2);

    let pool = fx.client().get_pool(&1).unwrap();
    assert!(pool.zero_winner_refund);
    assert_eq!(pool.rake_amount, 0);
    assert_eq!(fx.token().balance(&fx.treasury), 0);

    assert_eq!(fx.client().claim_payout(&fx.bettor_a, &1), 2_000);
    assert_eq!(fx.client().claim_payout(&fx.bettor_b, &1), 3_000);
    assert_eq!(fx.token().balance(&fx.bettor_a), a_start);
    assert_eq!(fx.token().balance(&fx.bettor_b), b_start);
    assert_eq!(fx.token().balance(&fx.id), 0);
}

#[test]
fn zero_rake_pool_distributes_entire_pool_to_winners() {
    let fx = setup();
    fx.client().create_pool(&fx.admin, &2, &2, &50, &0);
    fx.client().place_bet(&fx.bettor_a, &2, &0, &1_000);
    fx.client().place_bet(&fx.bettor_b, &2, &1, &4_000);

    fx.env.ledger().set_sequence_number(51);
    fx.client().finalize_outcome(&fx.oracle, &2, &0);

    assert_eq!(fx.client().claim_payout(&fx.bettor_a, &2), 5_000);
    assert_eq!(fx.token().balance(&fx.treasury), 0);
}

#[test]
fn same_bettor_can_add_multiple_bets_across_outcomes() {
    let fx = setup();
    fx.create_default_pool(1);
    fx.client().place_bet(&fx.bettor_a, &1, &0, &400);
    fx.client().place_bet(&fx.bettor_a, &1, &0, &600);
    fx.client().place_bet(&fx.bettor_a, &1, &1, &500);

    assert_eq!(fx.client().get_bet(&1, &fx.bettor_a, &0), 1_000);
    assert_eq!(fx.client().get_bet(&1, &fx.bettor_a, &1), 500);
}

#[test]
fn duplicate_pool_id_is_rejected() {
    let fx = setup();
    fx.create_default_pool(1);
    assert!(fx
        .client()
        .try_create_pool(&fx.admin, &1, &2, &50, &100)
        .is_err());
}
