mod common;

use common::setup;
use proptest::prelude::*;
use soroban_testkit_example_options_vault::OptionKind;
use soroban_testkit_generators::strategies::token_amount;

fn bounded_amount() -> impl Strategy<Value = i128> {
    token_amount().prop_map(|amount| amount % 499 + 1)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    #[test]
    fn call_settlement_conserves_collateral(strike in 1i128..1_000, amount in bounded_amount(), price in 1i128..2_000) {
        let fx = setup();
        fx.create(1, OptionKind::Call, strike, amount, 200);
        fx.purchase(1, 1);
        fx.expire(200);
        fx.client().set_oracle_price(&fx.oracle, &1, &price);
        let result = fx.client().settle(&1);
        prop_assert!(result.buyer_payoff >= 0);
        prop_assert!(result.writer_return >= 0);
        prop_assert_eq!(result.buyer_payoff + result.writer_return, amount);
    }

    #[test]
    fn put_settlement_conserves_strike_collateral(strike in 1i128..1_000, amount in 1i128..500, price in 1i128..2_000) {
        let fx = setup();
        fx.create(1, OptionKind::Put, strike, amount, 200);
        fx.purchase(1, 1);
        fx.expire(200);
        fx.client().set_oracle_price(&fx.oracle, &1, &price);
        let result = fx.client().settle(&1);
        prop_assert!(result.buyer_payoff >= 0);
        prop_assert!(result.writer_return >= 0);
        prop_assert_eq!(result.buyer_payoff + result.writer_return, strike * amount);
    }

    #[test]
    fn in_the_money_call_payoff_uses_intrinsic_value(strike in 1i128..1_000, amount in 1i128..500, excess in 1i128..1_000) {
        let fx = setup();
        let price = strike + excess;
        fx.create(1, OptionKind::Call, strike, amount, 200);
        fx.purchase(1, 1);
        fx.expire(200);
        fx.client().set_oracle_price(&fx.oracle, &1, &price);
        let result = fx.client().settle(&1);
        prop_assert_eq!(result.buyer_payoff, excess * amount / price);
    }

    #[test]
    fn in_the_money_put_payoff_is_strike_minus_price(strike in 2i128..1_000, amount in 1i128..500, price in 1i128..1_000) {
        let price = price.min(strike - 1);
        let fx = setup();
        fx.create(1, OptionKind::Put, strike, amount, 200);
        fx.purchase(1, 1);
        fx.expire(200);
        fx.client().set_oracle_price(&fx.oracle, &1, &price);
        let result = fx.client().settle(&1);
        prop_assert_eq!(result.buyer_payoff, (strike - price) * amount);
    }

    #[test]
    fn out_of_the_money_call_returns_all_collateral_to_writer(strike in 1i128..1_000, amount in 1i128..500, discount in 0i128..1_000) {
        let price = strike.saturating_sub(discount).max(1);
        let fx = setup();
        fx.create(1, OptionKind::Call, strike, amount, 200);
        fx.purchase(1, 0);
        fx.expire(200);
        fx.client().set_oracle_price(&fx.oracle, &1, &price);
        let result = fx.client().settle(&1);
        prop_assert_eq!(result.buyer_payoff, 0);
        prop_assert_eq!(result.writer_return, amount);
    }

    #[test]
    fn out_of_the_money_put_returns_all_collateral_to_writer(strike in 1i128..1_000, amount in 1i128..500, excess in 0i128..1_000) {
        let price = strike + excess;
        let fx = setup();
        fx.create(1, OptionKind::Put, strike, amount, 200);
        fx.purchase(1, 0);
        fx.expire(200);
        fx.client().set_oracle_price(&fx.oracle, &1, &price);
        let result = fx.client().settle(&1);
        prop_assert_eq!(result.buyer_payoff, 0);
        prop_assert_eq!(result.writer_return, strike * amount);
    }

    #[test]
    fn settlement_is_idempotently_recorded_once(strike in 1i128..1_000, amount in 1i128..500) {
        let fx = setup();
        fx.create(1, OptionKind::Put, strike, amount, 200);
        fx.purchase(1, 1);
        fx.expire(200);
        fx.client().set_oracle_price(&fx.oracle, &1, &1);
        let first = fx.client().settle(&1);
        prop_assert_eq!(fx.client().settlement(&1), Some(first));
        prop_assert!(fx.client().try_settle(&1).is_err());
    }

    #[test]
    fn oracle_price_is_bound_to_the_settled_series(price in 1i128..100_000) {
        let fx = setup();
        fx.create(7, OptionKind::Call, 20, 2, 200);
        fx.purchase(7, 3);
        fx.expire(200);
        fx.client().set_oracle_price(&fx.oracle, &7, &price);
        prop_assert_eq!(fx.client().series(&7).unwrap().oracle_price, Some(price));
        prop_assert_eq!(fx.client().series(&8), None);
    }

    #[test]
    fn a_settled_series_never_exceeds_its_locked_collateral(strike in 1i128..1_000, amount in 1i128..500, price in 1i128..2_000) {
        let fx = setup();
        fx.create(1, OptionKind::Put, strike, amount, 200);
        fx.purchase(1, 1);
        fx.expire(200);
        fx.client().set_oracle_price(&fx.oracle, &1, &price);
        let result = fx.client().settle(&1);
        prop_assert!(result.buyer_payoff <= strike * amount);
    }
}
