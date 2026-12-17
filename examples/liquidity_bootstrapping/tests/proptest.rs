mod common;
use common::*;
use proptest::prelude::*;
use soroban_testkit_example_liquidity_bootstrapping::{project_weight_bps, quote_weight_bps};

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn prop_weights_bounded_and_sum_to_10000(
        start in 2000u32..=9000u32,
        end in 2000u32..=9000u32,
        now_offset in 0u64..=DURATION + 100,
    ) {
        let min_w = 1000u32;
        let max_w = 9000u32;
        let now = START + now_offset;
        let pw = project_weight_bps(START, START + DURATION, start, end, min_w, max_w, now);
        let qw = quote_weight_bps(pw);
        prop_assert!(pw >= min_w && pw <= max_w, "pw {} out of bounds", pw);
        prop_assert!(qw >= min_w && qw <= max_w, "qw {} out of bounds", qw);
        prop_assert_eq!(pw + qw, 10_000u32);
    }

    #[test]
    fn prop_weight_monotonic_when_start_gt_end(
        t1 in 0u64..=DURATION,
        t2 in 0u64..=DURATION,
    ) {
        let (t1, t2) = if t1 <= t2 { (t1, t2) } else { (t2, t1) };
        let w1 = project_weight_bps(START, START + DURATION, 9000, 2000, 2000, 9000, START + t1);
        let w2 = project_weight_bps(START, START + DURATION, 9000, 2000, 2000, 9000, START + t2);
        prop_assert!(w1 >= w2, "weight should decrease over time: {} >= {}", w1, w2);
    }

    #[test]
    fn prop_swap_preserves_non_negative_reserves_and_no_free_money(
        quote_in in 1i128..=5_000i128,
    ) {
        let fx = LbpFixture::new();
        let quote_in = quote_in * ONE;
        let pool_before = fx.client().pool();
        let out = fx.client().swap_quote_for_project(&fx.buyer, &quote_in, &0);
        let pool_after = fx.client().pool();
        prop_assert!(out > 0);
        prop_assert!(pool_after.project_reserve > 0);
        prop_assert!(pool_after.quote_reserve > 0);
        prop_assert_eq!(pool_after.quote_reserve, pool_before.quote_reserve + quote_in);
        prop_assert_eq!(pool_after.project_reserve, pool_before.project_reserve - out);
        // conservation: contract holds what reserves say
        let proj_bal = fx.project_token().balance(&fx.id);
        let quote_bal = fx.quote_token().balance(&fx.id);
        prop_assert_eq!(proj_bal, pool_after.project_reserve);
        prop_assert_eq!(quote_bal, pool_after.quote_reserve);
    }

    #[test]
    fn prop_price_decreases_as_weight_shifts_without_trades(
        step in 1u64..=DURATION,
    ) {
        let fx = LbpFixture::new();
        let p0 = fx.client().current_price();
        let t = (step).min(DURATION);
        fx.set_time(START + t);
        let p1 = fx.client().current_price();
        prop_assert!(p0 >= p1, "price should not increase without buys: {} >= {}", p0, p1);
    }
}
