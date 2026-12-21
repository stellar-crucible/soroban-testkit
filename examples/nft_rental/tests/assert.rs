mod common;

use common::setup;
use soroban_sdk::testutils::Ledger as _;
use soroban_testkit_assert::events::EventMatcher;
use soroban_testkit_assert::{
    assert_auth_matches, assert_contract_error, assert_event_topic_count,
};
use soroban_testkit_example_nft_rental::RentalError;

#[test]
fn listing_requires_lessor_auth_and_emits_list_event() {
    let fx = setup();
    fx.mint_and_list(1, 100, 500, 20, 0);
    assert_auth_matches!(fx.env, {
        invoker: fx.lessor,
        function: "create_listing",
        args: [fx.lessor.clone(), 1u32, 100i128, 500i128, 20u32, 0i128],
    });
    EventMatcher::new(&fx.env)
        .from_contract(&fx.id)
        .with_topic("list")
        .assert_emitted();
    assert_event_topic_count!(fx.env, "list", 1);
}

#[test]
fn lease_requires_lessee_auth_and_emits_lease_event() {
    let fx = setup();
    fx.mint_and_list(1, 100, 500, 20, 0);
    fx.client().lease_nft(&fx.lessee, &1);
    assert_auth_matches!(fx.env, {
        invoker: fx.lessee,
        function: "lease_nft",
        args: [fx.lessee.clone(), 1u32],
    });
    assert_event_topic_count!(fx.env, "lease", 1);
}

#[test]
fn return_emits_return_event_with_lessee_auth() {
    let fx = setup();
    fx.mint_and_list(1, 100, 500, 20, 0);
    fx.client().lease_nft(&fx.lessee, &1);
    fx.client().return_nft(&fx.lessee, &1);
    assert_auth_matches!(fx.env, {
        invoker: fx.lessee,
        function: "return_nft",
        args: [fx.lessee.clone(), 1u32],
    });
    assert_event_topic_count!(fx.env, "return", 1);
}

#[test]
fn buyout_emits_buyout_event() {
    let fx = setup();
    fx.mint_and_list(1, 100, 500, 20, 1_000);
    fx.client().lease_nft(&fx.lessee, &1);
    fx.client().exercise_buyout(&fx.lessee, &1);
    assert_event_topic_count!(fx.env, "buyout", 1);
}

#[test]
fn reclaim_emits_reclaim_event() {
    let fx = setup();
    fx.env.ledger().set_sequence_number(10);
    fx.mint_and_list(1, 100, 500, 5, 0);
    fx.client().lease_nft(&fx.lessee, &1);
    fx.env.ledger().set_sequence_number(16);
    fx.client().reclaim_expired(&fx.lessor, &1);
    assert_event_topic_count!(fx.env, "reclaim", 1);
}

#[test]
fn non_owner_cannot_create_listing() {
    let fx = setup();
    fx.client().mint_nft(&fx.admin, &fx.lessor, &1);
    let res = fx
        .client()
        .try_create_listing(&fx.other, &1, &100, &500, &10, &0);
    assert_contract_error!(res, RentalError::Unauthorized.into());
}

#[test]
fn invalid_listing_parameters_are_rejected() {
    let fx = setup();
    fx.client().mint_nft(&fx.admin, &fx.lessor, &1);
    let res = fx
        .client()
        .try_create_listing(&fx.lessor, &1, &0, &500, &10, &0);
    assert_contract_error!(res, RentalError::InvalidParameters.into());
}

#[test]
fn late_return_after_expiry_is_rejected() {
    let fx = setup();
    fx.env.ledger().set_sequence_number(5);
    fx.mint_and_list(1, 100, 500, 10, 0);
    fx.client().lease_nft(&fx.lessee, &1);
    fx.env.ledger().set_sequence_number(16);
    let res = fx.client().try_return_nft(&fx.lessee, &1);
    assert_contract_error!(res, RentalError::LeaseExpired.into());
}

#[test]
fn early_reclaim_before_expiry_is_rejected() {
    let fx = setup();
    fx.env.ledger().set_sequence_number(5);
    fx.mint_and_list(1, 100, 500, 10, 0);
    fx.client().lease_nft(&fx.lessee, &1);
    fx.env.ledger().set_sequence_number(15);
    let res = fx.client().try_reclaim_expired(&fx.lessor, &1);
    assert_contract_error!(res, RentalError::LeaseNotExpired.into());
}

#[test]
fn buyout_fails_when_disabled() {
    let fx = setup();
    fx.mint_and_list(1, 100, 500, 10, 0);
    fx.client().lease_nft(&fx.lessee, &1);
    let res = fx.client().try_exercise_buyout(&fx.lessee, &1);
    assert_contract_error!(res, RentalError::BuyoutNotAvailable.into());
}
