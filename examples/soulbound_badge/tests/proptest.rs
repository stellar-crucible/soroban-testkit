mod common;

use common::setup;
use proptest::prelude::*;
use soroban_sdk::testutils::Ledger as _;
use soroban_sdk::String;
use soroban_testkit_generators::strategies::account_address;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    #[test]
    fn a_badge_is_valid_at_any_ledger_through_expiry(offset in 1u32..10_000) {
        let fx = setup();
        let now = fx.env.ledger().sequence();
        let expiry = now + offset;
        fx.mint(1, expiry);
        fx.env.ledger().set_sequence_number(expiry);
        prop_assert!(fx.client().is_active(&1));
    }

    #[test]
    fn an_expired_badge_never_validates(offset in 1u32..10_000) {
        let fx = setup();
        let now = fx.env.ledger().sequence();
        let expiry = now + offset;
        fx.mint(1, expiry);
        fx.env.ledger().set_sequence_number(expiry + 1);
        prop_assert!(!fx.client().is_active(&1));
    }

    #[test]
    fn revocation_always_overrides_a_future_expiry(offset in 1u32..10_000) {
        let fx = setup();
        let expiry = fx.env.ledger().sequence() + offset;
        fx.mint(1, expiry);
        fx.client().revoke(&fx.issuer, &1);
        prop_assert!(!fx.client().is_active(&1));
    }

    #[test]
    fn generated_account_addresses_cannot_receive_a_badge(id in 1u32..u32::MAX, recipient in account_address()) {
        let fx = setup();
        let recipient = recipient.to_address(&fx.env);
        fx.mint(id, 100_000);
        let result = fx.client().try_transfer(&fx.holder, &recipient, &id);
        prop_assert!(result.is_err());
        prop_assert_eq!(fx.client().badge(&id).unwrap().holder, fx.holder);
    }

    #[test]
    fn issuer_cannot_bypass_nontransferability(id in 1u32..u32::MAX) {
        let fx = setup();
        fx.mint(id, 100_000);
        prop_assert!(fx.client().try_transfer(&fx.issuer, &fx.other, &id).is_err());
        prop_assert_eq!(fx.client().badge(&id).unwrap().holder, fx.holder);
    }

    #[test]
    fn repeated_revocation_never_restores_validity(id in 1u32..u32::MAX, advance in 0u32..100) {
        let fx = setup();
        let expiry = fx.env.ledger().sequence() + 1_000;
        fx.mint(id, expiry);
        fx.client().revoke(&fx.issuer, &id);
        fx.env.ledger().set_sequence_number(fx.env.ledger().sequence() + advance);
        fx.client().revoke(&fx.issuer, &id);
        prop_assert!(!fx.client().is_active(&id));
    }

    #[test]
    fn failed_duplicate_issue_does_not_change_holder_count(id in 1u32..u32::MAX) {
        let fx = setup();
        fx.mint(id, 100_000);
        let before = fx.client().balance_of(&fx.holder);
        let result = fx.client().try_mint(
            &fx.issuer,
            &fx.other,
            &id,
            &100_000,
            &String::from_str(&fx.env, "duplicate"),
        );
        prop_assert!(result.is_err());
        prop_assert_eq!(fx.client().balance_of(&fx.holder), before);
        prop_assert_eq!(fx.client().balance_of(&fx.other), 0);
    }

    #[test]
    fn badge_metadata_is_unchanged_by_revocation(id in 1u32..u32::MAX) {
        let fx = setup();
        fx.mint(id, 100_000);
        let before = fx.client().badge(&id).unwrap().metadata;
        fx.client().revoke(&fx.issuer, &id);
        prop_assert_eq!(fx.client().badge(&id).unwrap().metadata, before);
    }

    #[test]
    fn unknown_ids_stay_inactive_for_all_ledger_positions(ledger in 1u32..u32::MAX, id in 1u32..u32::MAX) {
        let fx = setup();
        fx.env.ledger().set_sequence_number(ledger);
        prop_assert!(!fx.client().is_active(&id));
    }
}
