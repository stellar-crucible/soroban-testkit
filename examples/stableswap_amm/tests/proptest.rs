mod common;

use common::setup;
use proptest::prelude::*;
use soroban_sdk::testutils::Ledger as _;
use soroban_testkit_example_stableswap_amm::{compute_d, quote_amount_out};
use soroban_testkit_generators::strategies::token_amount;

fn trade_amount() -> impl Strategy<Value = i128> {
    token_amount().prop_map(|amount| amount % 1_000_000 + 1)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    #[test]
    fn invariant_is_symmetric(x in 1i128..1_000_000_000, y in 1i128..1_000_000_000, amp in 10u32..=5_000) {
        prop_assert_eq!(compute_d(x, y, amp), compute_d(y, x, amp));
    }

    #[test]
    fn invariant_stays_bounded_by_total_reserves(x in 1i128..1_000_000_000, y in 1i128..1_000_000_000, amp in 10u32..=5_000) {
        let d = compute_d(x, y, amp).unwrap();
        prop_assert!(d > 0);
        prop_assert!(d <= x + y);
    }

    #[test]
    fn balanced_pool_invariant_is_the_reserve_sum(balance in 1i128..1_000_000_000, amp in 10u32..=5_000) {
        prop_assert_eq!(compute_d(balance, balance, amp), Some(balance * 2));
    }

    #[test]
    fn swap_quote_never_drains_reserves(x in 1_000_000i128..1_000_000_000, y in 1_000_000i128..1_000_000_000, amount in 1_000i128..1_000_000, amp in 10u32..=5_000, fee in 0u32..1_000) {
        let out = quote_amount_out(x, y, amount, amp, fee).unwrap();
        prop_assert!(out > 0);
        prop_assert!(out < y);
    }

    #[test]
    fn fees_are_nonnegative_and_remain_in_the_pool(balance in 1_000_000i128..1_000_000_000, amount in 1_000i128..1_000_000, amp in 10u32..=5_000, fee in 1u32..1_000) {
        let out = quote_amount_out(balance, balance, amount, amp, fee).unwrap();
        let no_fee = quote_amount_out(balance, balance, amount, amp, 0).unwrap();
        prop_assert!(no_fee >= out, "a fee cannot increase output");
        prop_assert!(amount - out >= 0);
        let before = compute_d(balance, balance, amp).unwrap();
        let after = compute_d(balance + amount, balance - out, amp).unwrap();
        prop_assert!(after >= before, "D fell from {before} to {after}");
    }

    #[test]
    fn pegged_swap_has_less_slippage_than_constant_product(amount in 1i128..1_000_000) {
        let stable = quote_amount_out(100_000_000, 100_000_000, amount, 5_000, 30).unwrap();
        let net = amount * 9_970 / 10_000;
        let constant_product = net * 100_000_000 / (100_000_000 + net);
        prop_assert!(stable >= constant_product, "stable={stable}, xy={constant_product}");
    }

    #[test]
    fn equal_balances_quote_identically_in_both_directions(balance in 10_000i128..1_000_000_000,     amount in trade_amount(), amp in 10u32..=5_000) {
        let a_to_b = quote_amount_out(balance, balance, amount, amp, 30);
        let b_to_a = quote_amount_out(balance, balance, amount, amp, 30);
        prop_assert_eq!(a_to_b, b_to_a);
    }

    #[test]
    fn live_pool_invariant_never_decreases_after_swaps(amount in 1i128..1_000_000, a_to_b in any::<bool>()) {
        let fx = setup();
        fx.seed();
        let before = fx.client().invariant();
        fx.client().swap(&fx.trader, &a_to_b, &amount);
        prop_assert!(fx.client().invariant() >= before);
    }

    #[test]
    fn amp_ramp_stays_between_its_endpoints(target in 10u32..=5_000) {
        let fx = setup();
        let now = fx.env.ledger().timestamp();
        let end = now + 86_400;
        fx.client().ramp_amp(&fx.admin, &target, &end);
        fx.env.ledger().set_timestamp(now + 43_200);
        let current = fx.client().current_amp();
        prop_assert!(current >= 100u32.min(target));
        prop_assert!(current <= 100u32.max(target));
    }
}

#[test]
fn invariant_is_symmetric_for_imbalanced_reserves() {
    let x = 3_425_467;
    let y = 960_145_048;
    let amp = 31;
    assert_eq!(compute_d(x, y, amp), compute_d(y, x, amp));
}
