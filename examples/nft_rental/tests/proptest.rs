mod common;

use common::setup;
use proptest::prelude::*;
use soroban_sdk::testutils::Ledger as _;
use soroban_testkit_generators::strategies::account_address;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]

    #[test]
    fn lessee_usage_rights_never_persist_past_expiry(
        duration in 1u32..5_000,
        past_offset in 1u32..5_000,
    ) {
        let fx = setup();
        fx.env.ledger().set_sequence_number(100);
        fx.mint_and_list(1, 100, 500, duration, 0);
        fx.client().lease_nft(&fx.lessee, &1);

        let expires_at = 100 + duration;
        fx.env.ledger().set_sequence_number(expires_at);
        prop_assert!(fx.client().has_usage_rights(&fx.lessee, &1));

        fx.env.ledger().set_sequence_number(expires_at + past_offset);
        prop_assert!(!fx.client().is_lease_active(&1));
        prop_assert!(!fx.client().has_usage_rights(&fx.lessee, &1));
        prop_assert!(fx.client().has_usage_rights(&fx.lessor, &1));
    }

    #[test]
    fn timely_return_settles_deposits_strictly_between_lessor_and_lessee(
        rent in 1i128..10_000,
        collateral in 1i128..10_000,
        duration in 1u32..1_000,
    ) {
        let fx = setup();
        fx.mint_and_list(1, rent, collateral, duration, 0);
        let lessor_before = fx.token().balance(&fx.lessor);
        let lessee_before = fx.token().balance(&fx.lessee);

        fx.client().lease_nft(&fx.lessee, &1);
        fx.client().return_nft(&fx.lessee, &1);

        let lessor_delta = fx.token().balance(&fx.lessor) - lessor_before;
        let lessee_delta = fx.token().balance(&fx.lessee) - lessee_before;
        prop_assert_eq!(lessor_delta, rent);
        prop_assert_eq!(lessee_delta, -rent);
        prop_assert_eq!(lessor_delta + lessee_delta, 0);
        prop_assert_eq!(fx.token().balance(&fx.id), 0);
    }

    #[test]
    fn expired_reclaim_transfers_entire_escrow_strictly_to_lessor(
        rent in 1i128..10_000,
        collateral in 1i128..10_000,
        duration in 1u32..1_000,
    ) {
        let fx = setup();
        fx.env.ledger().set_sequence_number(50);
        fx.mint_and_list(1, rent, collateral, duration, 0);
        let lessor_before = fx.token().balance(&fx.lessor);
        let lessee_before = fx.token().balance(&fx.lessee);

        fx.client().lease_nft(&fx.lessee, &1);
        fx.env.ledger().set_sequence_number(50 + duration + 1);
        fx.client().reclaim_expired(&fx.lessor, &1);

        let lessor_delta = fx.token().balance(&fx.lessor) - lessor_before;
        let lessee_delta = fx.token().balance(&fx.lessee) - lessee_before;
        prop_assert_eq!(lessor_delta, rent + collateral);
        prop_assert_eq!(lessee_delta, -(rent + collateral));
        prop_assert_eq!(lessor_delta + lessee_delta, 0);
        prop_assert_eq!(fx.token().balance(&fx.id), 0);
    }

    #[test]
    fn buyout_settles_conservatively_and_transfers_ownership(
        rent in 1i128..5_000,
        collateral in 1i128..5_000,
        buyout in 1i128..20_000,
    ) {
        let fx = setup();
        fx.mint_and_list(1, rent, collateral, 50, buyout);
        let lessor_before = fx.token().balance(&fx.lessor);
        let lessee_before = fx.token().balance(&fx.lessee);

        fx.client().lease_nft(&fx.lessee, &1);
        fx.client().exercise_buyout(&fx.lessee, &1);

        let lessor_delta = fx.token().balance(&fx.lessor) - lessor_before;
        let lessee_delta = fx.token().balance(&fx.lessee) - lessee_before;
        prop_assert_eq!(lessor_delta, rent + buyout);
        prop_assert_eq!(lessee_delta, -(rent + buyout));
        prop_assert_eq!(fx.token().balance(&fx.id), 0);
        prop_assert_eq!(fx.client().owner_of(&1), Some(fx.lessee.clone()));
    }

    #[test]
    fn generated_unrelated_addresses_never_gain_usage_rights(
        nft_id in 1u32..10_000,
        outsider in account_address(),
    ) {
        let fx = setup();
        let outsider = outsider.to_address(&fx.env);
        prop_assume!(outsider != fx.lessor && outsider != fx.lessee);
        fx.mint_and_list(nft_id, 100, 500, 20, 0);
        fx.client().lease_nft(&fx.lessee, &nft_id);
        prop_assert!(!fx.client().has_usage_rights(&outsider, &nft_id));
    }

    #[test]
    fn double_settlement_is_always_rejected(
        rent in 1i128..5_000,
        collateral in 1i128..5_000,
    ) {
        let fx = setup();
        fx.mint_and_list(1, rent, collateral, 10, 0);
        fx.client().lease_nft(&fx.lessee, &1);
        fx.client().return_nft(&fx.lessee, &1);
        prop_assert!(fx.client().try_return_nft(&fx.lessee, &1).is_err());
        fx.env.ledger().set_sequence_number(100);
        prop_assert!(fx.client().try_reclaim_expired(&fx.lessor, &1).is_err());
    }

    #[test]
    fn unknown_nft_never_grants_usage_rights(
        nft_id in 100u32..10_000,
        user in account_address(),
    ) {
        let fx = setup();
        let user = user.to_address(&fx.env);
        prop_assert!(!fx.client().is_lease_active(&nft_id));
        prop_assert!(!fx.client().has_usage_rights(&user, &nft_id));
    }

    #[test]
    fn buyout_never_succeeds_after_lease_expiry(
        buyout in 1i128..10_000,
        duration in 1u32..500,
        past in 1u32..500,
    ) {
        let fx = setup();
        fx.env.ledger().set_sequence_number(10);
        fx.mint_and_list(1, 100, 500, duration, buyout);
        fx.client().lease_nft(&fx.lessee, &1);
        fx.env.ledger().set_sequence_number(10 + duration + past);
        prop_assert!(fx.client().try_exercise_buyout(&fx.lessee, &1).is_err());
        prop_assert_eq!(fx.client().owner_of(&1), Some(fx.lessor.clone()));
    }

    #[test]
    fn lessor_cannot_lease_own_nft(nft_id in 1u32..10_000) {
        let fx = setup();
        fx.mint_and_list(nft_id, 100, 500, 10, 0);
        prop_assert!(fx.client().try_lease_nft(&fx.lessor, &nft_id).is_err());
    }
}
