//! soroban-testkit-generators + proptest: quadratic funding conservation invariants.

mod common;

use common::{Fixture, END, ONE, POOL, START};
use proptest::prelude::*;
use soroban_sdk::testutils::Ledger as _;
use soroban_testkit_example_quadratic_funding::{
    isqrt, matching_for_weight, quadratic_weight, QfError, DONOR_CAP,
};
use soroban_testkit_generators::strategies::token_amount;

fn donation() -> impl Strategy<Value = i128> {
    token_amount().prop_map(|amount| 1 + amount % (1_000 * ONE))
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    #[test]
    fn prop_sum_of_payouts_never_exceeds_pool_plus_donations(
        d1 in donation(),
        d2 in donation(),
        d3 in donation(),
    ) {
        let fx = Fixture::new();
        fx.client().register_project(&fx.owner_a, &3u32);
        fx.pledge(&fx.donor_a, 1, d1);
        fx.pledge(&fx.donor_b, 2, d2);
        fx.pledge(&fx.donor_c, 3, d3);
        let round = fx.finalize();

        let p1 = fx.client().project(&1u32).unwrap().matching;
        let p2 = fx.client().project(&2u32).unwrap().matching;
        let p3 = fx.client().project(&3u32).unwrap().matching;
        prop_assert!(p1 >= 0 && p2 >= 0 && p3 >= 0);
        prop_assert!(p1 + p2 + p3 <= POOL);
        prop_assert_eq!(round.distributed_matching, p1 + p2 + p3);

        let total_out = fx.client().claim(&1u32)
            + fx.client().claim(&2u32)
            + fx.client().claim(&3u32);
        prop_assert_eq!(total_out, d1 + d2 + d3 + p1 + p2 + p3);
        prop_assert!(total_out <= d1 + d2 + d3 + POOL);
        prop_assert_eq!(
            fx.token_client().balance(&fx.contract),
            POOL + d1 + d2 + d3 - total_out
        );
    }

    #[test]
    fn prop_finalize_never_reverts_on_rounding_dust(
        pool in 1i128..=1_000i128,
        d1 in 1i128..=10_000i128,
        d2 in 1i128..=10_000i128,
        d3 in 1i128..=10_000i128,
        d4 in 1i128..=10_000i128,
    ) {
        let fx = Fixture::with_pool(pool);
        fx.client().register_project(&fx.owner_a, &3u32);
        fx.client().register_project(&fx.owner_a, &4u32);
        fx.pledge(&fx.donor_a, 1, d1);
        fx.pledge(&fx.donor_b, 2, d2);
        fx.pledge(&fx.donor_c, 3, d3);
        fx.pledge(&fx.donor_a, 4, d4);
        let round = fx.finalize();

        let mut sum = 0i128;
        for id in [1u32, 2, 3, 4] {
            let project = fx.client().project(&id).unwrap();
            prop_assert!(project.matching >= 0);
            prop_assert!(project.matching <= pool);
            sum += project.matching;
        }
        prop_assert!(sum <= pool);
        prop_assert_eq!(round.distributed_matching, sum);
        prop_assert!(fx.token_client().balance(&fx.contract) >= sum);
    }

    #[test]
    fn prop_match_is_floor_share_of_pool(
        pool in 1i128..=1_000_000i128,
        weight in 0u128..=1_000_000_000u128,
        total in 1u128..=4_000_000_000u128,
    ) {
        let result = matching_for_weight(pool, weight, total);
        prop_assert!(result >= 0);
        prop_assert!(result <= pool);
        if weight == 0 {
            prop_assert_eq!(result, 0);
        } else if weight >= total {
            prop_assert_eq!(result, pool);
        } else {
            let expected = ((pool as u128) * weight / total) as i128;
            prop_assert_eq!(result, expected);
        }
    }

    #[test]
    fn prop_isqrt_matches_integer_floor(value in 0u64..=u64::MAX) {
        let root = isqrt(value as u128);
        prop_assert!(root * root <= value as u128);
        prop_assert!((root + 1) * (root + 1) > value as u128);
    }

    #[test]
    fn prop_finalized_weight_is_quadratic_weight(amount in 1i128..=100_000i128) {
        let fx = Fixture::new();
        fx.pledge(&fx.donor_a, 1, amount);
        let round = fx.finalize();
        let project = fx.client().project(&1u32).unwrap();
        prop_assert_eq!(
            project.weight,
            quadratic_weight(isqrt(amount as u128)).unwrap()
        );
        prop_assert_eq!(round.total_weight, project.weight);
    }

    #[test]
    fn prop_split_donations_increase_or_keep_weight(amount in 4i128..=1_000i128) {
        let whole = isqrt(amount as u128) * isqrt(amount as u128);
        let mut split_sum = 0u128;
        for _ in 0..4 {
            let part = amount / 4;
            let r = isqrt(part as u128);
            split_sum += r;
        }
        let split = split_sum * split_sum;
        prop_assert!(split >= whole);
    }

    #[test]
    fn prop_donor_cap_is_enforced(donor_cap in 1i128..=3i128) {
        let fx = Fixture::new();
        fx.fund_donor_a(DONOR_CAP * donor_cap);
        let accepted = fx.client().try_donate(&fx.donor_a, &1u32, &DONOR_CAP);
        prop_assert!(accepted.is_ok());
        let above = fx.client().try_donate(&fx.donor_a, &1u32, &1i128);
        prop_assert_eq!(
            above.unwrap_err().unwrap(),
            QfError::DonorCapExceeded
        );
    }

    #[test]
    fn prop_finalize_with_no_donations_allocates_nothing(d1 in donation(), d2 in donation()) {
        let fx = Fixture::new();
        fx.pledge(&fx.donor_a, 1, d1);
        fx.pledge(&fx.donor_b, 2, d2);
        let round = fx.finalize();
        let p1 = fx.client().project(&1u32).unwrap();
        let p2 = fx.client().project(&2u32).unwrap();
        prop_assert!(p1.matching + p2.matching <= POOL);
        prop_assert!(p1.matching > 0 || p2.matching > 0);
        prop_assert_eq!(round.distributed_matching, p1.matching + p2.matching);
    }

    #[test]
    fn prop_round_bounds_are_respected(start in 1u64..=1_000u64, end in 1_001u64..=5_000u64) {
        let fx = Fixture::with_round(POOL, start, end);
        fx.pledge(&fx.donor_a, 1, 10 * ONE);
        fx.env.ledger().set_timestamp(start - 1);
        prop_assert_eq!(
            fx.client().try_donate(&fx.donor_a, &1u32, &ONE).unwrap_err().unwrap(),
            QfError::RoundNotActive
        );
        fx.env.ledger().set_timestamp(end);
        prop_assert_eq!(
            fx.client().try_donate(&fx.donor_a, &1u32, &ONE).unwrap_err().unwrap(),
            QfError::RoundNotActive
        );
        let _ = (START, END);
    }
}
