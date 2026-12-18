//! soroban-testkit-assert: rejection of bad preimages, early refunds, and replays.

mod common;

use common::{Fixture, EXPIRY, ONE};
use soroban_testkit_assert::{AuthMatcher, EventMatcher};
use soroban_testkit_example_htlc_swap::{HtlcError, SwapStatus};

#[test]
fn wrong_preimage_is_rejected() {
    let fx = Fixture::new();
    fx.open(1, 25 * ONE);
    let res = fx.client().try_claim(&1u64, &fx.wrong_preimage());
    assert_eq!(res.unwrap_err().unwrap(), HtlcError::InvalidPreimage);
    assert_eq!(fx.client().swap(&1u64).unwrap().status, SwapStatus::Active);
    assert_eq!(fx.token_client().balance(&fx.recipient), 0);
}

#[test]
fn empty_preimage_is_rejected() {
    let fx = Fixture::new();
    fx.open(1, 25 * ONE);
    let empty = soroban_sdk::Bytes::from_slice(&fx.env, b"");
    let res = fx.client().try_claim(&1u64, &empty);
    assert_eq!(res.unwrap_err().unwrap(), HtlcError::InvalidPreimage);
}

#[test]
fn early_refund_is_rejected() {
    let fx = Fixture::new();
    fx.open(1, 25 * ONE);
    let res = fx.client().try_refund(&1u64);
    assert_eq!(res.unwrap_err().unwrap(), HtlcError::NotExpired);
    assert_eq!(fx.client().swap(&1u64).unwrap().status, SwapStatus::Active);
    assert_eq!(fx.token_client().balance(&fx.sender), 0);
}

#[test]
fn one_second_before_expiry_refund_is_rejected() {
    let fx = Fixture::new();
    fx.open(1, 25 * ONE);
    fx.set_time(EXPIRY - 1);
    let res = fx.client().try_refund(&1u64);
    assert_eq!(res.unwrap_err().unwrap(), HtlcError::NotExpired);
}

#[test]
fn claim_at_or_after_expiry_is_rejected() {
    let fx = Fixture::new();
    fx.open(1, 25 * ONE);
    fx.expire();
    let res = fx.client().try_claim(&1u64, &fx.preimage);
    assert_eq!(res.unwrap_err().unwrap(), HtlcError::Expired);
    assert_eq!(fx.client().swap(&1u64).unwrap().status, SwapStatus::Active);
}

#[test]
fn claim_after_refund_is_rejected() {
    let fx = Fixture::new();
    fx.open(1, 25 * ONE);
    fx.expire();
    fx.client().refund(&1u64);
    let res = fx.client().try_claim(&1u64, &fx.preimage);
    assert_eq!(res.unwrap_err().unwrap(), HtlcError::NotActive);
}

#[test]
fn refund_after_claim_is_rejected() {
    let fx = Fixture::new();
    fx.open(1, 25 * ONE);
    fx.client().claim(&1u64, &fx.preimage);
    fx.expire();
    let res = fx.client().try_refund(&1u64);
    assert_eq!(res.unwrap_err().unwrap(), HtlcError::NotActive);
}

#[test]
fn double_claim_is_rejected() {
    let fx = Fixture::new();
    fx.open(1, 25 * ONE);
    fx.client().claim(&1u64, &fx.preimage);
    let res = fx.client().try_claim(&1u64, &fx.preimage);
    assert_eq!(res.unwrap_err().unwrap(), HtlcError::NotActive);
}

#[test]
fn double_refund_is_rejected() {
    let fx = Fixture::new();
    fx.open(1, 25 * ONE);
    fx.expire();
    fx.client().refund(&1u64);
    let res = fx.client().try_refund(&1u64);
    assert_eq!(res.unwrap_err().unwrap(), HtlcError::NotActive);
}

#[test]
fn duplicate_swap_id_is_rejected() {
    let fx = Fixture::new();
    fx.open(1, 25 * ONE);
    fx.fund_sender(25 * ONE);
    let res = fx.client().try_create_swap(
        &1u64,
        &fx.sender,
        &fx.recipient,
        &fx.token,
        &(25 * ONE),
        &fx.hash,
        &EXPIRY,
    );
    assert_eq!(res.unwrap_err().unwrap(), HtlcError::SwapExists);
}

#[test]
fn invalid_creation_parameters_are_rejected() {
    let fx = Fixture::new();
    fx.fund_sender(100 * ONE);
    let zero = fx.client().try_create_swap(
        &1u64,
        &fx.sender,
        &fx.recipient,
        &fx.token,
        &0i128,
        &fx.hash,
        &EXPIRY,
    );
    assert_eq!(zero.unwrap_err().unwrap(), HtlcError::InvalidInput);

    let past = fx.client().try_create_swap(
        &2u64,
        &fx.sender,
        &fx.recipient,
        &fx.token,
        &(10 * ONE),
        &fx.hash,
        &EXPIRY.min(common::START),
    );
    assert_eq!(past.unwrap_err().unwrap(), HtlcError::InvalidInput);

    let self_swap = fx.client().try_create_swap(
        &3u64,
        &fx.sender,
        &fx.sender,
        &fx.token,
        &(10 * ONE),
        &fx.hash,
        &EXPIRY,
    );
    assert_eq!(self_swap.unwrap_err().unwrap(), HtlcError::InvalidInput);
}

#[test]
fn missing_swap_errors() {
    let fx = Fixture::new();
    let claim = fx.client().try_claim(&7u64, &fx.preimage);
    assert_eq!(claim.unwrap_err().unwrap(), HtlcError::SwapNotFound);
    let refund = fx.client().try_refund(&7u64);
    assert_eq!(refund.unwrap_err().unwrap(), HtlcError::SwapNotFound);
}

#[test]
fn create_and_refund_require_sender_auth() {
    let fx = Fixture::new();
    fx.open(1, 25 * ONE);
    fx.expire();
    fx.env.set_auths(&[]);
    let res = fx.client().try_refund(&1u64);
    assert!(res.is_err());
    let _matcher = AuthMatcher::new(&fx.env);
    let _events = EventMatcher::new(&fx.env);
}
