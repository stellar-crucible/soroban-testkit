mod common;

use common::setup;
use soroban_sdk::testutils::Ledger as _;
use soroban_testkit_assert::events::EventMatcher;
use soroban_testkit_assert::{
    assert_auth_matches, assert_contract_error, assert_event_topic_count,
};
use soroban_testkit_example_parimutuel_pool::PoolError;

#[test]
fn create_pool_requires_admin_auth_and_emits_event() {
    let fx = setup();
    fx.create_default_pool(1);
    assert_auth_matches!(fx.env, {
        invoker: fx.admin,
        function: "create_pool",
        args: [fx.admin.clone(), 1u32, 3u32, 50u32, 500u32],
    });
    EventMatcher::new(&fx.env)
        .from_contract(&fx.id)
        .with_topic("pool_new")
        .assert_emitted();
}

#[test]
fn place_bet_emits_bet_event_with_bettor_auth() {
    let fx = setup();
    fx.create_default_pool(1);
    fx.client().place_bet(&fx.bettor_a, &1, &0, &1_000);
    assert_auth_matches!(fx.env, {
        invoker: fx.bettor_a,
        function: "place_bet",
        args: [fx.bettor_a.clone(), 1u32, 0u32, 1_000i128],
    });
    assert_event_topic_count!(fx.env, "bet", 1);
}

#[test]
fn finalize_and_claim_emit_expected_events() {
    let fx = setup();
    fx.create_default_pool(1);
    fx.client().place_bet(&fx.bettor_a, &1, &0, &1_000);
    fx.env.ledger().set_sequence_number(51);
    fx.client().finalize_outcome(&fx.oracle, &1, &0);
    assert_event_topic_count!(fx.env, "finalize", 1);

    fx.client().claim_payout(&fx.bettor_a, &1);
    assert_event_topic_count!(fx.env, "claim", 1);
}

#[test]
fn betting_after_cutoff_is_rejected() {
    let fx = setup();
    fx.create_default_pool(1);
    fx.env.ledger().set_sequence_number(51);
    let res = fx.client().try_place_bet(&fx.bettor_a, &1, &0, &1_000);
    assert_contract_error!(res, PoolError::BettingClosed.into());
}

#[test]
fn out_of_bounds_outcome_is_rejected() {
    let fx = setup();
    fx.create_default_pool(1);
    let res = fx.client().try_place_bet(&fx.bettor_a, &1, &3, &1_000);
    assert_contract_error!(res, PoolError::InvalidOutcome.into());
}

#[test]
fn non_oracle_cannot_finalize_pool() {
    let fx = setup();
    fx.create_default_pool(1);
    fx.env.ledger().set_sequence_number(51);
    let res = fx.client().try_finalize_outcome(&fx.bettor_a, &1, &0);
    assert_contract_error!(res, PoolError::Unauthorized.into());
}

#[test]
fn finalize_before_cutoff_is_rejected() {
    let fx = setup();
    fx.create_default_pool(1);
    fx.env.ledger().set_sequence_number(50);
    let res = fx.client().try_finalize_outcome(&fx.oracle, &1, &0);
    assert_contract_error!(res, PoolError::CutoffNotReached.into());
}

#[test]
fn losing_bettor_has_nothing_to_claim() {
    let fx = setup();
    fx.create_default_pool(1);
    fx.client().place_bet(&fx.bettor_a, &1, &0, &1_000);
    fx.client().place_bet(&fx.bettor_b, &1, &1, &1_000);
    fx.env.ledger().set_sequence_number(51);
    fx.client().finalize_outcome(&fx.oracle, &1, &0);

    let res = fx.client().try_claim_payout(&fx.bettor_b, &1);
    assert_contract_error!(res, PoolError::NothingToClaim.into());
}

#[test]
fn claiming_twice_is_rejected() {
    let fx = setup();
    fx.create_default_pool(1);
    fx.client().place_bet(&fx.bettor_a, &1, &0, &1_000);
    fx.env.ledger().set_sequence_number(51);
    fx.client().finalize_outcome(&fx.oracle, &1, &0);
    fx.client().claim_payout(&fx.bettor_a, &1);

    let res = fx.client().try_claim_payout(&fx.bettor_a, &1);
    assert_contract_error!(res, PoolError::AlreadyClaimed.into());
}

#[test]
fn excessive_rake_bps_is_rejected() {
    let fx = setup();
    let res = fx.client().try_create_pool(&fx.admin, &9, &2, &50, &2_001);
    assert_contract_error!(res, PoolError::InvalidParameters.into());
}
