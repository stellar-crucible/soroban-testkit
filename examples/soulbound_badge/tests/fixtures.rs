mod common;

use common::setup;
use soroban_sdk::testutils::Ledger as _;
use soroban_sdk::String;

#[test]
fn fixture_initializes_issuer_and_empty_ledger() {
    let fx = setup();
    assert_eq!(fx.client().balance_of(&fx.holder), 0);
    assert_eq!(fx.client().badge(&1), None);
}

#[test]
fn fixture_mints_badge_with_holder_and_metadata() {
    let fx = setup();
    fx.mint(7, 100);
    let badge = fx.client().badge(&7).unwrap();
    assert_eq!(badge.holder, fx.holder);
    assert_eq!(
        badge.metadata,
        String::from_str(&fx.env, "ipfs://credential")
    );
    assert!(!badge.revoked);
}

#[test]
fn mint_increments_only_the_recipient_count() {
    let fx = setup();
    fx.mint(1, 100);
    assert_eq!(fx.client().balance_of(&fx.holder), 1);
    assert_eq!(fx.client().balance_of(&fx.other), 0);
}

#[test]
fn each_distinct_badge_id_can_be_issued_once() {
    let fx = setup();
    fx.mint(1, 100);
    fx.mint(2, 100);
    assert!(fx.client().badge(&1).is_some());
    assert!(fx.client().badge(&2).is_some());
    assert_eq!(fx.client().balance_of(&fx.holder), 2);
}

#[test]
fn an_id_cannot_be_issued_twice() {
    let fx = setup();
    fx.mint(1, 100);
    assert!(fx
        .client()
        .try_mint(
            &fx.issuer,
            &fx.other,
            &1,
            &100,
            &String::from_str(&fx.env, "new")
        )
        .is_err());
    assert_eq!(fx.client().balance_of(&fx.other), 0);
}

#[test]
fn badge_is_active_through_its_expiration_ledger() {
    let fx = setup();
    fx.env.ledger().set_sequence_number(10);
    fx.mint(1, 11);
    fx.env.ledger().set_sequence_number(11);
    assert!(fx.client().is_active(&1));
}

#[test]
fn badge_expires_after_its_expiration_ledger() {
    let fx = setup();
    fx.env.ledger().set_sequence_number(10);
    fx.mint(1, 11);
    fx.env.ledger().set_sequence_number(12);
    assert!(!fx.client().is_active(&1));
}

#[test]
fn issuer_revocation_deactivates_a_badge() {
    let fx = setup();
    fx.mint(1, 100);
    fx.client().revoke(&fx.issuer, &1);
    assert!(!fx.client().is_active(&1));
    assert!(fx.client().badge(&1).unwrap().revoked);
}

#[test]
fn an_unknown_id_never_validates() {
    let fx = setup();
    assert!(!fx.client().is_active(&404));
}
