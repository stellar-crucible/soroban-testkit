mod common;

use common::setup;
use proptest::prelude::*;
use soroban_sdk::testutils::Ledger as _;
use soroban_testkit_generators::strategies::account_address;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]

    #[test]
    fn total_winner_payouts_plus_rake_never_exceed_total_wagered_pool(
        stake_a in 1i128..10_000,
        stake_b in 1i128..10_000,
        stake_c in 1i128..10_000,
        rake_bps in 0u32..=2_000,
        winner_outcome in 0u32..3,
    ) {
        let fx = setup();
        fx.client().create_pool(&fx.admin, &1, &3, &50, &rake_bps);
        fx.client().place_bet(&fx.bettor_a, &1, &0, &stake_a);
        fx.client().place_bet(&fx.bettor_b, &1, &0, &stake_b);
        fx.client().place_bet(&fx.bettor_c, &1, &1, &stake_c);

        let total_wagered = stake_a + stake_b + stake_c;
        fx.env.ledger().set_sequence_number(51);
        fx.client().finalize_outcome(&fx.oracle, &1, &winner_outcome);

        let pool = fx.client().get_pool(&1).unwrap();
        let mut total_paid = pool.rake_amount;

        for bettor in [&fx.bettor_a, &fx.bettor_b, &fx.bettor_c] {
            if let Ok(payout) = fx.client().try_claim_payout(bettor, &1) {
                total_paid += payout.unwrap();
            }
        }

        prop_assert!(total_paid <= total_wagered);
        prop_assert_eq!(
            fx.token().balance(&fx.id),
            total_wagered - total_paid
        );
    }

    #[test]
    fn zero_winner_refund_returns_exact_stakes_with_zero_rake(
        stake_a in 1i128..10_000,
        stake_b in 1i128..10_000,
        rake_bps in 0u32..=2_000,
    ) {
        let fx = setup();
        fx.client().create_pool(&fx.admin, &1, &3, &50, &rake_bps);
        fx.client().place_bet(&fx.bettor_a, &1, &0, &stake_a);
        fx.client().place_bet(&fx.bettor_b, &1, &1, &stake_b);

        fx.env.ledger().set_sequence_number(51);
        fx.client().finalize_outcome(&fx.oracle, &1, &2);

        let p_a = fx.client().claim_payout(&fx.bettor_a, &1);
        let p_b = fx.client().claim_payout(&fx.bettor_b, &1);
        prop_assert_eq!(p_a, stake_a);
        prop_assert_eq!(p_b, stake_b);
        prop_assert_eq!(fx.token().balance(&fx.treasury), 0);
        prop_assert_eq!(fx.token().balance(&fx.id), 0);
    }

    #[test]
    fn bets_after_cutoff_always_fail_regardless_of_outcome(
        outcome in 0u32..3,
        amount in 1i128..10_000,
        offset in 1u32..500,
    ) {
        let fx = setup();
        fx.create_default_pool(1);
        fx.env.ledger().set_sequence_number(50 + offset);
        prop_assert!(fx.client().try_place_bet(&fx.bettor_a, &1, &outcome, &amount).is_err());
    }

    #[test]
    fn generated_non_bettors_cannot_claim_payouts(outsider in account_address()) {
        let fx = setup();
        let outsider = outsider.to_address(&fx.env);
        prop_assume!(outsider != fx.bettor_a);
        fx.create_default_pool(1);
        fx.client().place_bet(&fx.bettor_a, &1, &0, &1_000);
        fx.env.ledger().set_sequence_number(51);
        fx.client().finalize_outcome(&fx.oracle, &1, &0);
        prop_assert!(fx.client().try_claim_payout(&outsider, &1).is_err());
    }

    #[test]
    fn double_claim_always_fails(stake in 1i128..10_000) {
        let fx = setup();
        fx.create_default_pool(1);
        fx.client().place_bet(&fx.bettor_a, &1, &0, &stake);
        fx.env.ledger().set_sequence_number(51);
        fx.client().finalize_outcome(&fx.oracle, &1, &0);
        fx.client().claim_payout(&fx.bettor_a, &1);
        prop_assert!(fx.client().try_claim_payout(&fx.bettor_a, &1).is_err());
    }

    #[test]
    fn out_of_range_outcomes_never_accepted(bad_outcome in 3u32..100) {
        let fx = setup();
        fx.create_default_pool(1);
        prop_assert!(fx.client().try_place_bet(&fx.bettor_a, &1, &bad_outcome, &500).is_err());
    }

    #[test]
    fn rake_never_exceeds_twenty_percent_of_pool(
        stake in 1i128..50_000,
        rake_bps in 0u32..=2_000,
    ) {
        let fx = setup();
        fx.client().create_pool(&fx.admin, &1, &2, &50, &rake_bps);
        fx.client().place_bet(&fx.bettor_a, &1, &0, &stake);
        fx.env.ledger().set_sequence_number(51);
        fx.client().finalize_outcome(&fx.oracle, &1, &0);
        let pool = fx.client().get_pool(&1).unwrap();
        prop_assert!(pool.rake_amount * 5 <= stake);
    }

    #[test]
    fn claiming_before_finalization_always_fails(stake in 1i128..10_000) {
        let fx = setup();
        fx.create_default_pool(1);
        fx.client().place_bet(&fx.bettor_a, &1, &0, &stake);
        prop_assert!(fx.client().try_claim_payout(&fx.bettor_a, &1).is_err());
    }

    #[test]
    fn duplicate_finalization_always_fails(outcome in 0u32..3) {
        let fx = setup();
        fx.create_default_pool(1);
        fx.env.ledger().set_sequence_number(51);
        fx.client().finalize_outcome(&fx.oracle, &1, &outcome);
        prop_assert!(fx.client().try_finalize_outcome(&fx.oracle, &1, &outcome).is_err());
    }
}
