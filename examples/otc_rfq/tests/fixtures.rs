//! soroban-testkit-fixtures: quote submission, fills, fees, and refunds.

mod common;

use common::{Fixture, DEADLINE, DEFAULT_BUY, DEFAULT_SELL, MAKER_FEE_BPS, ONE, TAKER_FEE_BPS};
use soroban_testkit_example_otc_rfq::{fee_amount, quote_digest};
use soroban_testkit_fixtures::TestContextBuilder;

#[test]
fn deploys_and_initializes_desk() {
    let fx = Fixture::new();
    let config = fx.client().config();
    assert_eq!(config.admin, fx.admin);
    assert_eq!(config.fee_vault, fx.fee_vault);
    assert_eq!(config.maker_fee_bps, MAKER_FEE_BPS);
    assert_eq!(config.taker_fee_bps, TAKER_FEE_BPS);
    assert!(!fx.client().nonce_used(&fx.maker, &1u64));
}

#[test]
fn submit_quote_escrows_sell_tokens_and_records_nonce() {
    let fx = Fixture::new();
    fx.open_quote(1, 7);
    let quote = fx.client().quote(&1u64).unwrap();
    assert_eq!(quote.maker, fx.maker);
    assert_eq!(quote.nonce, 7);
    assert_eq!(quote.remaining_sell, DEFAULT_SELL);
    assert_eq!(quote.remaining_buy, DEFAULT_BUY);
    assert_eq!(fx.sell_token_client().balance(&fx.maker), 0);
    assert_eq!(fx.sell_token_client().balance(&fx.contract), DEFAULT_SELL);
    assert!(fx.client().nonce_used(&fx.maker, &7u64));
}

#[test]
fn quote_digest_is_deterministic_and_sensitive() {
    let fx = Fixture::new();
    let a = quote_digest(&fx.env, 1, DEADLINE, DEFAULT_SELL, DEFAULT_BUY);
    let b = quote_digest(&fx.env, 1, DEADLINE, DEFAULT_SELL, DEFAULT_BUY);
    let c = quote_digest(&fx.env, 2, DEADLINE, DEFAULT_SELL, DEFAULT_BUY);
    assert_eq!(a, b);
    assert_ne!(a, c);
}

#[test]
fn full_fill_settles_both_tokens() {
    let fx = Fixture::new();
    fx.open_quote(1, 1);
    fx.fund_taker(300 * ONE);
    let fill = fx.client().fill_quote(&fx.taker, &1u64, &DEFAULT_SELL);
    assert_eq!(fill.fill_sell, DEFAULT_SELL);
    assert_eq!(fill.fill_buy, DEFAULT_BUY);
    assert_eq!(fill.maker_fee, fee_amount(DEFAULT_BUY, MAKER_FEE_BPS));
    assert_eq!(fill.taker_fee, fee_amount(DEFAULT_BUY, TAKER_FEE_BPS));
    assert_eq!(fill.taker_paid, fill.fill_buy + fill.taker_fee);
    assert_eq!(fill.maker_received, fill.fill_buy - fill.maker_fee);

    assert_eq!(fx.sell_token_client().balance(&fx.taker), DEFAULT_SELL);
    assert_eq!(fx.sell_token_client().balance(&fx.contract), 0);
    assert_eq!(
        fx.buy_token_client().balance(&fx.maker),
        fill.maker_received
    );
    assert_eq!(
        fx.buy_token_client().balance(&fx.taker),
        300 * ONE - fill.taker_paid
    );
    let quote = fx.client().quote(&1u64).unwrap();
    assert_eq!(quote.remaining_sell, 0);
    assert_eq!(quote.remaining_buy, 0);
    assert!(!quote.escrowed);
}

#[test]
fn fees_are_split_between_maker_and_taker() {
    let fx = Fixture::new();
    fx.open_quote(1, 1);
    fx.fund_taker(300 * ONE);
    let fill = fx.client().fill_quote(&fx.taker, &1u64, &DEFAULT_SELL);
    assert_eq!(
        fx.buy_token_client().balance(&fx.fee_vault),
        fill.maker_fee + fill.taker_fee
    );
}

#[test]
fn partial_fill_reduces_remaining_amounts() {
    let fx = Fixture::new();
    fx.open_quote(1, 1);
    fx.fund_taker(300 * ONE);
    let fill = fx.client().fill_quote(&fx.taker, &1u64, &(40 * ONE));
    assert_eq!(fill.fill_sell, 40 * ONE);
    assert_eq!(fill.fill_buy, 80 * ONE);

    let quote = fx.client().quote(&1u64).unwrap();
    assert_eq!(quote.remaining_sell, 60 * ONE);
    assert_eq!(quote.remaining_buy, 120 * ONE);
    assert!(quote.escrowed);
    assert_eq!(fx.sell_token_client().balance(&fx.taker), 40 * ONE);
}

#[test]
fn two_partial_fills_complete_the_quote() {
    let fx = Fixture::new();
    fx.open_quote(1, 1);
    fx.fund_taker(300 * ONE);
    let first = fx.client().fill_quote(&fx.taker, &1u64, &(25 * ONE));
    let second = fx.client().fill_quote(&fx.taker, &1u64, &(75 * ONE));
    assert_eq!(first.fill_buy + second.fill_buy, DEFAULT_BUY);
    assert_eq!(second.fill_sell, 75 * ONE);
    assert_eq!(fx.sell_token_client().balance(&fx.taker), DEFAULT_SELL);
    assert_eq!(
        fx.buy_token_client().balance(&fx.maker),
        DEFAULT_BUY - first.maker_fee - second.maker_fee
    );
}

#[test]
fn refund_after_expiry_returns_unfilled_escrow() {
    let fx = Fixture::new();
    fx.open_quote(1, 1);
    fx.fund_taker(300 * ONE);
    fx.client().fill_quote(&fx.taker, &1u64, &(30 * ONE));
    fx.expire(DEADLINE);

    let refunded = fx.client().refund(&fx.maker, &1u64);
    assert_eq!(refunded, 70 * ONE);
    assert_eq!(fx.sell_token_client().balance(&fx.maker), 70 * ONE);
    assert_eq!(fx.sell_token_client().balance(&fx.contract), 0);
    let quote = fx.client().quote(&1u64).unwrap();
    assert_eq!(quote.remaining_sell, 0);
    assert!(!quote.escrowed);
}

#[test]
fn quote_accepts_deadline_equal_to_current_time_fill() {
    let fx = Fixture::new();
    fx.open_quote_with(1, 1, DEFAULT_SELL, DEFAULT_BUY, DEADLINE);
    fx.fund_taker(300 * ONE);
    fx.set_time(DEADLINE);
    let fill = fx.client().fill_quote(&fx.taker, &1u64, &(10 * ONE));
    assert_eq!(fill.fill_sell, 10 * ONE);
}

#[test]
fn context_builder_creates_desk_participants() {
    let ctx = TestContextBuilder::new().with_users(3).build();
    assert_eq!(ctx.users.len(), 3);
}
