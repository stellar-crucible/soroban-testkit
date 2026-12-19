mod common;

use common::setup;
use soroban_sdk::testutils::Address as _;
use soroban_sdk::String;
use soroban_testkit_assert::events::EventMatcher;
use soroban_testkit_assert::{
    assert_auth_matches, assert_contract_error, assert_event_count_range, assert_event_topic_count,
};
use soroban_testkit_example_soulbound_badge::BadgeError;

#[test]
fn mint_emits_one_issuer_event() {
    let fx = setup();
    fx.mint(1, 100);
    EventMatcher::new(&fx.env)
        .from_contract(&fx.id)
        .with_topic("mint")
        .assert_emitted();
    assert_event_topic_count!(fx.env, "mint", 1);
}

#[test]
fn mint_requires_the_issuer_with_exact_arguments() {
    let fx = setup();
    let metadata = String::from_str(&fx.env, "ipfs://credential");
    fx.client()
        .mint(&fx.issuer, &fx.holder, &1, &100, &metadata);
    assert_auth_matches!(fx.env, {
        invoker: fx.issuer,
        function: "mint",
        args: [fx.issuer.clone(), fx.holder.clone(), 1u32, 100u32, metadata],
    });
}

#[test]
fn revocation_requires_issuer_and_emits_revoke_event() {
    let fx = setup();
    fx.mint(1, 100);
    fx.client().revoke(&fx.issuer, &1);
    assert_auth_matches!(fx.env, {
        invoker: fx.issuer,
        function: "revoke",
        args: [fx.issuer.clone(), 1u32],
    });
    assert_event_topic_count!(fx.env, "revoke", 1);
}

#[test]
fn transfer_is_rejected_even_when_the_holder_authenticates() {
    let fx = setup();
    fx.mint(1, 100);
    assert!(fx.client().try_transfer(&fx.holder, &fx.other, &1).is_err());
    assert_eq!(fx.client().badge(&1).unwrap().holder, fx.holder);
}

#[test]
fn a_non_issuer_cannot_issue_badges() {
    let fx = setup();
    assert!(fx
        .client()
        .try_mint(
            &fx.other,
            &fx.other,
            &1,
            &100,
            &String::from_str(&fx.env, "forged"),
        )
        .is_err());
}

#[test]
fn expiry_must_be_in_the_future() {
    let fx = setup();
    let now = fx.env.ledger().sequence();
    assert!(fx
        .client()
        .try_mint(
            &fx.issuer,
            &fx.holder,
            &1,
            &now,
            &String::from_str(&fx.env, "expired"),
        )
        .is_err());
}

#[test]
fn an_uninitialized_contract_rejects_minting() {
    let env = soroban_sdk::Env::default();
    env.mock_all_auths();
    let issuer = soroban_sdk::Address::generate(&env);
    let holder = soroban_sdk::Address::generate(&env);
    let id = env.register(soroban_testkit_example_soulbound_badge::SoulboundBadge, ());
    let client = soroban_testkit_example_soulbound_badge::SoulboundBadgeClient::new(&env, &id);
    assert!(client
        .try_mint(
            &issuer,
            &holder,
            &1,
            &100,
            &String::from_str(&env, "missing-config"),
        )
        .is_err());
}

#[test]
fn repeated_revocation_is_idempotent() {
    let fx = setup();
    fx.mint(1, 100);
    fx.client().revoke(&fx.issuer, &1);
    assert_event_topic_count!(fx.env, "revoke", 1);
    fx.client().revoke(&fx.issuer, &1);
    assert!(!fx.client().is_active(&1));
    assert_event_count_range!(fx.env, from = fx.id, 0..=0);
}

#[test]
fn invalid_expiry_maps_to_the_contract_error() {
    let fx = setup();
    let now = fx.env.ledger().sequence();
    assert_contract_error!(
        fx.client().try_mint(
            &fx.issuer,
            &fx.holder,
            &2,
            &now,
            &String::from_str(&fx.env, "expired"),
        ),
        BadgeError::InvalidExpiry.into()
    );
}
