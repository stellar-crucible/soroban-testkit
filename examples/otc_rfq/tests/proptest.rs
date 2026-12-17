//! soroban-testkit-generators + proptest: nonce replay, expiry, and conservation.

mod common;

use common::{Fixture, DEADLINE, ONE};
use proptest::prelude::*;
use soroban_testkit_example_otc_rfq::{fee_amount, partial_buy_amount, OtcError};
use soroban_testkit_generators::strategies::token_amount;

fn sell_amount() -> impl Strategy<Value = i128> {
    token_amount().prop_map(|amount| ONE + amount % (10_000 * ONE))
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    #[test]
    fn prop_replayed_nonce_always_fails(nonce in 1u64..=100u64, sell in sell_amount()) {
        let fx = Fixture::new();
        fx.open_quote_with(1, nonce, sell, sell * 2, DEADLINE);
        let signature = fx.sign_quote(nonce, DEADLINE, sell, sell * 2);
        fx.fund_maker(sell);
        let res = fx.client().try_submit_quote(
            &2u64,
            &fx.maker,
            &fx.maker_signer.public_key_bytes(&fx.env),
            &nonce,
            &fx.sell_token,
            &fx.buy_token,
            &sell,
            &(sell * 2),
            &DEADLINE,
            &signature,
        );
        prop_assert_eq!(res.unwrap_err().unwrap(), OtcError::NonceUsed);
        prop_assert!(fx.client().quote(&2u64).is_none());
    }

    #[test]
    fn prop_expired_quote_always_fails_to_fill(fill in sell_amount()) {
        let fx = Fixture::new();
        fx.open_quote(1, 1);
        fx.fund_taker(1_000_000 * ONE);
        fx.set_time(DEADLINE + 1);
        let res = fx.client().try_fill_quote(&fx.taker, &1u64, &fill);
        prop_assert_eq!(res.unwrap_err().unwrap(), OtcError::QuoteExpired);
    }

    #[test]
    fn prop_dual_token_balances_conserve_strictly(
        sell in sell_amount(),
        buy in sell_amount(),
        fill1 in 1i128..=100i128,
        fill2 in 1i128..=100i128,
    ) {
        let fx = Fixture::new();
        fx.open_quote_with(1, 1, sell, buy, DEADLINE);
        fx.fund_taker(1_000_000 * ONE);
        let sell_before = fx.sell_token_client().balance(&fx.maker)
            + fx.sell_token_client().balance(&fx.taker)
            + fx.sell_token_client().balance(&fx.fee_vault)
            + fx.sell_token_client().balance(&fx.contract);
        let buy_before = fx.buy_token_client().balance(&fx.maker)
            + fx.buy_token_client().balance(&fx.taker)
            + fx.buy_token_client().balance(&fx.fee_vault)
            + fx.buy_token_client().balance(&fx.contract);

        let first = (sell * fill1 / 100).max(1).min(sell);
        fx.client().fill_quote(&fx.taker, &1u64, &first);
        let remaining = fx.client().quote(&1u64).unwrap().remaining_sell;
        if remaining > 0 {
            let second = (remaining * fill2 / 100).max(1).min(remaining);
            fx.client().fill_quote(&fx.taker, &1u64, &second);
        }
        fx.expire(DEADLINE);
        if fx.client().quote(&1u64).unwrap().remaining_sell > 0 {
            fx.client().refund(&fx.maker, &1u64);
        }

        let sell_after = fx.sell_token_client().balance(&fx.maker)
            + fx.sell_token_client().balance(&fx.taker)
            + fx.sell_token_client().balance(&fx.fee_vault)
            + fx.sell_token_client().balance(&fx.contract);
        let buy_after = fx.buy_token_client().balance(&fx.maker)
            + fx.buy_token_client().balance(&fx.taker)
            + fx.buy_token_client().balance(&fx.fee_vault)
            + fx.buy_token_client().balance(&fx.contract);

        prop_assert_eq!(sell_before, sell_after);
        prop_assert_eq!(buy_before, buy_after);
        prop_assert_eq!(fx.sell_token_client().balance(&fx.contract), 0);
    }

    #[test]
    fn prop_fee_split_conserves_buy_token(fill in 1i128..=100i128) {
        let fx = Fixture::new();
        fx.open_quote(1, 1);
        fx.fund_taker(1_000 * ONE);
        let taker_before = fx.buy_token_client().balance(&fx.taker);
        let maker_before = fx.buy_token_client().balance(&fx.maker);
        let fee_before = fx.buy_token_client().balance(&fx.fee_vault);

        let result = fx.client().fill_quote(&fx.taker, &1u64, &(fill * ONE));
        prop_assert_eq!(result.maker_fee, fee_amount(result.fill_buy, common::MAKER_FEE_BPS));
        prop_assert_eq!(result.taker_fee, fee_amount(result.fill_buy, common::TAKER_FEE_BPS));
        prop_assert_eq!(result.maker_received + result.maker_fee, result.fill_buy);
        prop_assert_eq!(result.taker_paid, result.fill_buy + result.taker_fee);
        prop_assert_eq!(result.taker_paid, result.maker_received + result.maker_fee + result.taker_fee);

        prop_assert_eq!(taker_before - fx.buy_token_client().balance(&fx.taker), result.taker_paid);
        prop_assert_eq!(fx.buy_token_client().balance(&fx.maker) - maker_before, result.maker_received);
        prop_assert_eq!(fx.buy_token_client().balance(&fx.fee_vault) - fee_before, result.maker_fee + result.taker_fee);
    }

    #[test]
    fn prop_partial_buy_rounding_never_underpays_maker(
        fill_sell in 1i128..=1_000i128,
        remaining_sell in 1i128..=2_000i128,
        remaining_buy in 1i128..=4_000i128,
    ) {
        let fill = fill_sell.min(remaining_sell);
        let buy = partial_buy_amount(fill, remaining_sell, remaining_buy);
        prop_assert!(buy <= remaining_buy);
        prop_assert!(buy >= 1);
        if fill < remaining_sell {
            prop_assert!(buy * remaining_sell >= fill * remaining_buy);
        }
    }

    #[test]
    fn prop_tampered_signature_never_opens_quote(
        tamper_deadline in prop::bool::ANY,
        tamper_amount in prop::bool::ANY,
    ) {
        let fx = Fixture::new();
        fx.fund_maker(200 * ONE);
        let deadline = DEADLINE;
        let sell = 100 * ONE;
        let buy = 200 * ONE;
        let signature = fx.sign_quote(
            1,
            if tamper_deadline { deadline + 1 } else { deadline },
            if tamper_amount { sell + 1 } else { sell },
            buy,
        );
        let res = fx.client().try_submit_quote(
            &1u64,
            &fx.maker,
            &fx.maker_signer.public_key_bytes(&fx.env),
            &1u64,
            &fx.sell_token,
            &fx.buy_token,
            &sell,
            &buy,
            &deadline,
            &signature,
        );
        if tamper_deadline || tamper_amount {
            prop_assert!(res.is_err());
            prop_assert!(fx.client().quote(&1u64).is_none());
        } else {
            prop_assert!(res.is_ok());
        }
    }

    #[test]
    fn prop_full_fill_leaves_nothing_to_refund(fill_share in 1i128..=100i128) {
        let fx = Fixture::new();
        fx.open_quote(1, 1);
        fx.fund_taker(1_000 * ONE);
        let first = common::DEFAULT_SELL * fill_share / 100;
        prop_assume!(first > 0);
        if first < common::DEFAULT_SELL {
            fx.client().fill_quote(&fx.taker, &1u64, &first);
        }
        let remaining = fx.client().quote(&1u64).unwrap().remaining_sell;
        if remaining > 0 {
            fx.client().fill_quote(&fx.taker, &1u64, &remaining);
        }
        fx.expire(DEADLINE);
        let refund = fx.client().try_refund(&fx.maker, &1u64);
        prop_assert_eq!(refund.unwrap_err().unwrap(), OtcError::NothingToRefund);
        prop_assert_eq!(fx.sell_token_client().balance(&fx.contract), 0);
    }
}
