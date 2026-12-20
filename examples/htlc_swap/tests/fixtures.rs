//! soroban-testkit-fixtures: HTLC swap creation, claims, refunds, and balances.

mod common;

use common::{Fixture, EXPIRY, ONE};
use soroban_testkit_example_htlc_swap::{hashlock, SwapStatus};
use soroban_testkit_fixtures::TestContextBuilder;

#[test]
fn deploys_contract_with_empty_swap_book() {
    let fx = Fixture::new();
    assert_eq!(fx.client().swap_count(), 0);
    assert!(fx.client().swap(&1u64).is_none());
}

#[test]
fn creates_swap_and_escrows_tokens() {
    let fx = Fixture::new();
    let amount = 100 * ONE;
    fx.open(1, amount);
    let swap = fx.client().swap(&1u64).unwrap();
    assert_eq!(swap.sender, fx.sender);
    assert_eq!(swap.recipient, fx.recipient);
    assert_eq!(swap.amount, amount);
    assert_eq!(swap.status, SwapStatus::Active);
    assert_eq!(swap.expiry, EXPIRY);
    assert_eq!(fx.token_client().balance(&fx.sender), 0);
    assert_eq!(fx.token_client().balance(&fx.contract), amount);
    assert_eq!(fx.client().swap_count(), 1);
}

#[test]
fn stores_hashlock_digest_of_preimage() {
    let fx = Fixture::new();
    fx.open(1, 10 * ONE);
    let swap = fx.client().swap(&1u64).unwrap();
    assert_eq!(swap.hashlock, hashlock(&fx.env, &fx.preimage));
    assert_eq!(swap.hashlock, fx.hash);
}

#[test]
fn claim_with_preimage_pays_recipient() {
    let fx = Fixture::new();
    fx.open(1, 50 * ONE);
    let swap = fx.client().claim(&1u64, &fx.preimage);
    assert_eq!(swap.status, SwapStatus::Claimed);
    assert_eq!(fx.token_client().balance(&fx.recipient), 50 * ONE);
    assert_eq!(fx.token_client().balance(&fx.contract), 0);
}

#[test]
fn claim_marks_swap_inactive() {
    let fx = Fixture::new();
    fx.open(1, 50 * ONE);
    assert!(fx.client().is_active(&1u64));
    fx.client().claim(&1u64, &fx.preimage);
    assert!(!fx.client().is_active(&1u64));
}

#[test]
fn refund_after_expiry_returns_tokens_to_sender() {
    let fx = Fixture::new();
    fx.open(1, 50 * ONE);
    fx.expire();
    let swap = fx.client().refund(&1u64);
    assert_eq!(swap.status, SwapStatus::Refunded);
    assert_eq!(fx.token_client().balance(&fx.sender), 50 * ONE);
    assert_eq!(fx.token_client().balance(&fx.contract), 0);
}

#[test]
fn refund_just_after_expiry_is_allowed() {
    let fx = Fixture::new();
    fx.open(1, 25 * ONE);
    fx.set_time(EXPIRY + 1);
    fx.client().refund(&1u64);
    assert_eq!(fx.token_client().balance(&fx.sender), 25 * ONE);
}

#[test]
fn claim_one_second_before_expiry_is_allowed() {
    let fx = Fixture::new();
    fx.open(1, 25 * ONE);
    fx.set_time(EXPIRY - 1);
    fx.client().claim(&1u64, &fx.preimage);
    assert_eq!(fx.token_client().balance(&fx.recipient), 25 * ONE);
}

#[test]
fn multiple_independent_swaps_can_coexist() {
    let fx = Fixture::new();
    fx.open(1, 10 * ONE);
    fx.open(2, 20 * ONE);
    assert_eq!(fx.client().swap_count(), 2);

    fx.client().claim(&1u64, &fx.preimage);
    fx.expire();
    fx.client().refund(&2u64);

    assert_eq!(fx.client().swap(&1u64).unwrap().status, SwapStatus::Claimed);
    assert_eq!(
        fx.client().swap(&2u64).unwrap().status,
        SwapStatus::Refunded
    );
    assert_eq!(fx.token_client().balance(&fx.recipient), 10 * ONE);
    assert_eq!(fx.token_client().balance(&fx.contract), 0);
}

#[test]
fn context_builder_creates_participants_for_swap_scenarios() {
    let ctx = TestContextBuilder::new().with_users(4).build();
    assert_eq!(ctx.users.len(), 4);
}
