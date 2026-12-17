//! soroban-testkit-assert: signature checks, replay protection, expiry, and errors.

mod common;

use common::{Fixture, DEADLINE, DEFAULT_SELL, MAKER_FEE_BPS, ONE, TAKER_FEE_BPS};
use soroban_testkit_assert::{AuthMatcher, EventMatcher};
use soroban_testkit_example_otc_rfq::OtcError;

#[test]
fn initialize_twice_fails() {
    let fx = Fixture::new();
    let res = fx
        .client()
        .try_initialize(&fx.admin, &fx.fee_vault, &MAKER_FEE_BPS, &TAKER_FEE_BPS);
    assert_eq!(res.unwrap_err().unwrap(), OtcError::AlreadyInitialized);
}

#[test]
fn submit_quote_requires_maker_auth() {
    let fx = Fixture::new();
    fx.fund_maker(DEFAULT_SELL);
    let signature = fx.sign_quote(1, DEADLINE, DEFAULT_SELL, 200 * ONE);
    fx.env.set_auths(&[]);
    let res = fx.client().try_submit_quote(
        &1u64,
        &fx.maker,
        &fx.maker_signer.public_key_bytes(&fx.env),
        &1u64,
        &fx.sell_token,
        &fx.buy_token,
        &DEFAULT_SELL,
        &(200 * ONE),
        &DEADLINE,
        &signature,
    );
    assert!(res.is_err());
    let _matcher = AuthMatcher::new(&fx.env);
    let _events = EventMatcher::new(&fx.env);
}

#[test]
fn duplicate_quote_id_is_rejected() {
    let fx = Fixture::new();
    fx.open_quote(1, 1);
    let signature = fx.sign_quote(2, DEADLINE, DEFAULT_SELL, 200 * ONE);
    fx.fund_maker(DEFAULT_SELL);
    let res = fx.client().try_submit_quote(
        &1u64,
        &fx.maker,
        &fx.maker_signer.public_key_bytes(&fx.env),
        &2u64,
        &fx.sell_token,
        &fx.buy_token,
        &DEFAULT_SELL,
        &(200 * ONE),
        &DEADLINE,
        &signature,
    );
    assert_eq!(res.unwrap_err().unwrap(), OtcError::QuoteExists);
}

#[test]
fn replayed_nonce_is_rejected() {
    let fx = Fixture::new();
    fx.open_quote(1, 5);
    let signature = fx.sign_quote(5, DEADLINE, DEFAULT_SELL, 200 * ONE);
    fx.fund_maker(DEFAULT_SELL);
    let res = fx.client().try_submit_quote(
        &2u64,
        &fx.maker,
        &fx.maker_signer.public_key_bytes(&fx.env),
        &5u64,
        &fx.sell_token,
        &fx.buy_token,
        &DEFAULT_SELL,
        &(200 * ONE),
        &DEADLINE,
        &signature,
    );
    assert_eq!(res.unwrap_err().unwrap(), OtcError::NonceUsed);
}

#[test]
fn wrong_ed25519_signature_is_rejected() {
    let fx = Fixture::new();
    fx.fund_maker(DEFAULT_SELL);
    // Signature for different terms does not match the submitted quote.
    let signature = fx.sign_quote(1, DEADLINE, DEFAULT_SELL, 201 * ONE);
    let res = fx.client().try_submit_quote(
        &1u64,
        &fx.maker,
        &fx.maker_signer.public_key_bytes(&fx.env),
        &1u64,
        &fx.sell_token,
        &fx.buy_token,
        &DEFAULT_SELL,
        &(200 * ONE),
        &DEADLINE,
        &signature,
    );
    assert!(res.is_err());
    assert!(fx.client().quote(&1u64).is_none());
    assert_eq!(fx.sell_token_client().balance(&fx.contract), 0);
}

#[test]
fn quote_with_expired_deadline_is_rejected_at_submission() {
    let fx = Fixture::new();
    fx.fund_maker(DEFAULT_SELL);
    let signature = fx.sign_quote(1, DEADLINE, DEFAULT_SELL, 200 * ONE);
    fx.set_time(DEADLINE);
    let res = fx.client().try_submit_quote(
        &1u64,
        &fx.maker,
        &fx.maker_signer.public_key_bytes(&fx.env),
        &1u64,
        &fx.sell_token,
        &fx.buy_token,
        &DEFAULT_SELL,
        &(200 * ONE),
        &DEADLINE,
        &signature,
    );
    assert_eq!(res.unwrap_err().unwrap(), OtcError::InvalidInput);
}

#[test]
fn fill_after_expiry_is_rejected() {
    let fx = Fixture::new();
    fx.open_quote(1, 1);
    fx.fund_taker(300 * ONE);
    fx.set_time(DEADLINE + 1);
    let res = fx.client().try_fill_quote(&fx.taker, &1u64, &ONE);
    assert_eq!(res.unwrap_err().unwrap(), OtcError::QuoteExpired);
}

#[test]
fn overfill_and_zero_fill_are_rejected() {
    let fx = Fixture::new();
    fx.open_quote(1, 1);
    fx.fund_taker(300 * ONE);
    let zero = fx.client().try_fill_quote(&fx.taker, &1u64, &0i128);
    assert_eq!(zero.unwrap_err().unwrap(), OtcError::InvalidFill);
    let over = fx
        .client()
        .try_fill_quote(&fx.taker, &1u64, &(DEFAULT_SELL + 1));
    assert_eq!(over.unwrap_err().unwrap(), OtcError::InvalidFill);
}

#[test]
fn early_refund_is_rejected() {
    let fx = Fixture::new();
    fx.open_quote(1, 1);
    let res = fx.client().try_refund(&fx.maker, &1u64);
    assert_eq!(res.unwrap_err().unwrap(), OtcError::QuoteNotExpired);
}

#[test]
fn refund_by_non_maker_is_rejected() {
    let fx = Fixture::new();
    fx.open_quote(1, 1);
    fx.expire(DEADLINE);
    let res = fx.client().try_refund(&fx.taker, &1u64);
    assert_eq!(res.unwrap_err().unwrap(), OtcError::Unauthorized);
}

#[test]
fn refund_after_full_fill_and_double_refund_fail() {
    let fx = Fixture::new();
    fx.open_quote(1, 1);
    fx.fund_taker(300 * ONE);
    fx.client().fill_quote(&fx.taker, &1u64, &DEFAULT_SELL);
    fx.expire(DEADLINE);
    let res = fx.client().try_refund(&fx.maker, &1u64);
    assert_eq!(res.unwrap_err().unwrap(), OtcError::NothingToRefund);

    let fx = Fixture::new();
    fx.open_quote(1, 1);
    fx.expire(DEADLINE);
    fx.client().refund(&fx.maker, &1u64);
    let res = fx.client().try_refund(&fx.maker, &1u64);
    assert_eq!(res.unwrap_err().unwrap(), OtcError::NothingToRefund);
}

#[test]
fn unknown_quote_errors() {
    let fx = Fixture::new();
    let fill = fx.client().try_fill_quote(&fx.taker, &99u64, &ONE);
    assert_eq!(fill.unwrap_err().unwrap(), OtcError::QuoteNotFound);
    let refund = fx.client().try_refund(&fx.maker, &99u64);
    assert_eq!(refund.unwrap_err().unwrap(), OtcError::QuoteNotFound);
}
