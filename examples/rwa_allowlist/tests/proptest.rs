mod common;

use common::setup;
use proptest::prelude::*;
use soroban_testkit_generators::strategies::account_address;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]

    #[test]
    fn unverified_generated_addresses_can_never_send_or_receive(
        amount in 1i128..5_000,
        stranger in account_address(),
    ) {
        let fx = setup();
        let stranger = stranger.to_address(&fx.env);
        prop_assume!(stranger != fx.alice && stranger != fx.bob);
        fx.verify(&fx.alice, 840, 10_000);
        fx.client().mint(&fx.admin, &fx.alice, &5_000);

        prop_assert!(!fx.client().can_transfer(&fx.alice, &stranger, &amount));
        prop_assert!(fx.client().try_transfer(&fx.alice, &stranger, &amount).is_err());
        prop_assert!(fx.client().try_mint(&fx.admin, &stranger, &amount).is_err());
        prop_assert!(fx.client().try_transfer(&stranger, &fx.alice, &amount).is_err());
        prop_assert_eq!(fx.client().balance(&stranger), 0);
    }

    #[test]
    fn frozen_accounts_can_never_send_or_receive(
        amount in 1i128..5_000,
        freeze_sender in any::<bool>(),
    ) {
        let fx = setup();
        fx.verify(&fx.alice, 840, 10_000);
        fx.verify(&fx.bob, 826, 10_000);
        fx.client().mint(&fx.admin, &fx.alice, &5_000);

        if freeze_sender {
            fx.client().freeze(&fx.officer, &fx.alice);
        } else {
            fx.client().freeze(&fx.officer, &fx.bob);
        }

        prop_assert!(!fx.client().can_transfer(&fx.alice, &fx.bob, &amount));
        prop_assert!(fx.client().try_transfer(&fx.alice, &fx.bob, &amount).is_err());
        if !freeze_sender {
            prop_assert!(fx.client().try_mint(&fx.admin, &fx.bob, &amount).is_err());
        }
    }

    #[test]
    fn holding_caps_are_never_breached_by_mint_or_transfer(
        cap in 100i128..5_000,
        initial in 0i128..100,
        excess in 1i128..1_000,
    ) {
        let fx = setup();
        fx.verify(&fx.alice, 840, 50_000);
        fx.verify(&fx.bob, 826, cap);
        fx.client().mint(&fx.admin, &fx.alice, &20_000);
        if initial > 0 {
            fx.client().mint(&fx.admin, &fx.bob, &initial);
        }

        let over_amount = (cap - initial) + excess;
        prop_assert!(!fx.client().can_transfer(&fx.alice, &fx.bob, &over_amount));
        prop_assert!(fx.client().try_transfer(&fx.alice, &fx.bob, &over_amount).is_err());
        prop_assert!(fx.client().try_mint(&fx.admin, &fx.bob, &over_amount).is_err());
        prop_assert!(fx.client().balance(&fx.bob) <= cap);
    }

    #[test]
    fn blocked_jurisdictions_reject_all_transfers(
        jurisdiction in 1u32..999,
        amount in 1i128..5_000,
    ) {
        let fx = setup();
        fx.verify(&fx.alice, jurisdiction, 10_000);
        fx.verify(&fx.bob, 826, 10_000);
        fx.client().mint(&fx.admin, &fx.alice, &5_000);
        fx.client().set_jurisdiction_blocked(&fx.officer, &jurisdiction, &true);

        prop_assert!(!fx.client().can_transfer(&fx.alice, &fx.bob, &amount));
        prop_assert!(fx.client().try_transfer(&fx.alice, &fx.bob, &amount).is_err());
    }

    #[test]
    fn compliant_transfers_conserve_total_supply(
        mint_amount in 100i128..10_000,
        xfer_amount in 1i128..100,
    ) {
        let fx = setup();
        fx.verify(&fx.alice, 840, 20_000);
        fx.verify(&fx.bob, 826, 20_000);
        fx.client().mint(&fx.admin, &fx.alice, &mint_amount);
        fx.client().transfer(&fx.alice, &fx.bob, &xfer_amount);

        prop_assert_eq!(
            fx.client().balance(&fx.alice) + fx.client().balance(&fx.bob),
            mint_amount
        );
        prop_assert_eq!(fx.client().total_supply(), mint_amount);
    }

    #[test]
    fn revoked_kyc_blocks_transfers_immediately(amount in 1i128..5_000) {
        let fx = setup();
        fx.verify(&fx.alice, 840, 10_000);
        fx.verify(&fx.bob, 826, 10_000);
        fx.client().mint(&fx.admin, &fx.alice, &5_000);
        fx.client().revoke_kyc(&fx.officer, &fx.alice);

        prop_assert!(!fx.client().can_transfer(&fx.alice, &fx.bob, &amount));
        prop_assert!(fx.client().try_transfer(&fx.alice, &fx.bob, &amount).is_err());
    }

    #[test]
    fn forced_recovery_conserves_supply_while_respecting_recipient_cap(
        mint_amount in 100i128..5_000,
    ) {
        let fx = setup();
        fx.verify(&fx.alice, 840, 10_000);
        fx.verify(&fx.bob, 826, 10_000);
        fx.client().mint(&fx.admin, &fx.alice, &mint_amount);
        fx.client().freeze(&fx.officer, &fx.alice);
        fx.client().forced_recovery(&fx.officer, &fx.alice, &fx.bob, &mint_amount);

        prop_assert_eq!(fx.client().balance(&fx.alice), 0);
        prop_assert_eq!(fx.client().balance(&fx.bob), mint_amount);
        prop_assert_eq!(fx.client().total_supply(), mint_amount);
    }

    #[test]
    fn non_positive_transfer_amounts_are_always_rejected(amount in -1_000i128..=0) {
        let fx = setup();
        fx.verify(&fx.alice, 840, 10_000);
        fx.verify(&fx.bob, 826, 10_000);
        fx.client().mint(&fx.admin, &fx.alice, &1_000);
        prop_assert!(!fx.client().can_transfer(&fx.alice, &fx.bob, &amount));
        prop_assert!(fx.client().try_transfer(&fx.alice, &fx.bob, &amount).is_err());
    }

    #[test]
    fn burn_never_exceeds_holder_balance(
        mint_amount in 100i128..5_000,
        excess in 1i128..1_000,
    ) {
        let fx = setup();
        fx.verify(&fx.alice, 840, 10_000);
        fx.client().mint(&fx.admin, &fx.alice, &mint_amount);
        prop_assert!(fx.client().try_burn(&fx.alice, &(mint_amount + excess)).is_err());
        prop_assert_eq!(fx.client().balance(&fx.alice), mint_amount);
    }
}
