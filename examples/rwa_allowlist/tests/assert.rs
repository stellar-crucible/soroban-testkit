mod common;

use common::setup;
use soroban_testkit_assert::events::EventMatcher;
use soroban_testkit_assert::{
    assert_auth_matches, assert_contract_error, assert_event_topic_count,
};
use soroban_testkit_example_rwa_allowlist::RwaError;

#[test]
fn set_kyc_requires_officer_auth_and_emits_event() {
    let fx = setup();
    fx.verify(&fx.alice, 840, 0);
    assert_auth_matches!(fx.env, {
        invoker: fx.officer,
        function: "set_kyc",
        args: [fx.officer.clone(), fx.alice.clone(), 840u32, 0i128],
    });
    EventMatcher::new(&fx.env)
        .from_contract(&fx.id)
        .with_topic("kyc_set")
        .assert_emitted();
}

#[test]
fn transfer_emits_transfer_event_with_sender_auth() {
    let fx = setup();
    fx.verify(&fx.alice, 840, 0);
    fx.verify(&fx.bob, 826, 0);
    fx.client().mint(&fx.admin, &fx.alice, &2_000);
    fx.client().transfer(&fx.alice, &fx.bob, &500);
    assert_auth_matches!(fx.env, {
        invoker: fx.alice,
        function: "transfer",
        args: [fx.alice.clone(), fx.bob.clone(), 500i128],
    });
    assert_event_topic_count!(fx.env, "transfer", 1);
}

#[test]
fn freeze_and_forced_recovery_emit_events() {
    let fx = setup();
    fx.verify(&fx.alice, 840, 0);
    fx.verify(&fx.bob, 826, 0);
    fx.client().mint(&fx.admin, &fx.alice, &2_000);
    fx.client().freeze(&fx.officer, &fx.alice);
    assert_event_topic_count!(fx.env, "freeze", 1);

    fx.client()
        .forced_recovery(&fx.officer, &fx.alice, &fx.bob, &2_000);
    assert_event_topic_count!(fx.env, "recover", 1);
}

#[test]
fn non_officer_cannot_set_kyc_or_freeze() {
    let fx = setup();
    let res = fx.client().try_set_kyc(&fx.alice, &fx.bob, &840, &0);
    assert_contract_error!(res, RwaError::Unauthorized.into());

    let res2 = fx.client().try_freeze(&fx.alice, &fx.bob);
    assert_contract_error!(res2, RwaError::Unauthorized.into());
}

#[test]
fn transfer_to_unverified_recipient_is_rejected() {
    let fx = setup();
    fx.verify(&fx.alice, 840, 0);
    fx.client().mint(&fx.admin, &fx.alice, &1_000);
    let res = fx.client().try_transfer(&fx.alice, &fx.bob, &500);
    assert_contract_error!(res, RwaError::NotKycVerified.into());
}

#[test]
fn transfer_from_frozen_account_is_rejected() {
    let fx = setup();
    fx.verify(&fx.alice, 840, 0);
    fx.verify(&fx.bob, 826, 0);
    fx.client().mint(&fx.admin, &fx.alice, &1_000);
    fx.client().freeze(&fx.officer, &fx.alice);
    let res = fx.client().try_transfer(&fx.alice, &fx.bob, &500);
    assert_contract_error!(res, RwaError::AccountFrozen.into());
}

#[test]
fn transfer_to_frozen_account_is_rejected() {
    let fx = setup();
    fx.verify(&fx.alice, 840, 0);
    fx.verify(&fx.bob, 826, 0);
    fx.client().mint(&fx.admin, &fx.alice, &1_000);
    fx.client().freeze(&fx.officer, &fx.bob);
    let res = fx.client().try_transfer(&fx.alice, &fx.bob, &500);
    assert_contract_error!(res, RwaError::AccountFrozen.into());
}

#[test]
fn transfer_in_blocked_jurisdiction_is_rejected() {
    let fx = setup();
    fx.verify(&fx.alice, 840, 0);
    fx.verify(&fx.bob, 826, 0);
    fx.client().mint(&fx.admin, &fx.alice, &1_000);
    fx.client()
        .set_jurisdiction_blocked(&fx.officer, &840, &true);
    let res = fx.client().try_transfer(&fx.alice, &fx.bob, &500);
    assert_contract_error!(res, RwaError::JurisdictionBlocked.into());
}

#[test]
fn mint_exceeding_holding_cap_is_rejected() {
    let fx = setup();
    fx.verify(&fx.alice, 840, 2_000);
    let res = fx.client().try_mint(&fx.admin, &fx.alice, &2_001);
    assert_contract_error!(res, RwaError::HoldingCapExceeded.into());
}

#[test]
fn transfer_exceeding_recipient_cap_is_rejected() {
    let fx = setup();
    fx.verify(&fx.alice, 840, 5_000);
    fx.verify(&fx.bob, 826, 1_000);
    fx.client().mint(&fx.admin, &fx.alice, &3_000);
    let res = fx.client().try_transfer(&fx.alice, &fx.bob, &1_001);
    assert_contract_error!(res, RwaError::HoldingCapExceeded.into());
}
