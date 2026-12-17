mod common;

use common::*;
use soroban_testkit_example_validator_delegation::DelegationError;

#[test]
fn initialize_sets_pool() {
    let fx = DelegationFixture::new();
    let pool = fx.client().pool();
    assert_eq!(pool.admin, fx.admin);
    assert_eq!(pool.validator, fx.validator);
    assert_eq!(pool.token, fx.token);
    assert_eq!(pool.commission_bps, COMMISSION_BPS);
    assert_eq!(pool.unbond_delay, UNBOND_DELAY);
    assert_eq!(pool.total_staked, 0);
    assert_eq!(pool.total_shares, 0);
}

#[test]
fn stake_mints_shares_one_to_one_initially() {
    let fx = DelegationFixture::new();
    let d = fx.client().stake(&fx.alice, &(100 * ONE));
    assert_eq!(d.shares, 100 * ONE);
    assert_eq!(fx.client().pool().total_staked, 100 * ONE);
    assert_eq!(fx.client().pool().total_shares, 100 * ONE);
    assert_eq!(fx.balance(&fx.alice), INITIAL - 100 * ONE);
    assert_eq!(fx.balance(&fx.id), 100 * ONE);
}

#[test]
fn second_stake_gets_proportional_shares() {
    let fx = DelegationFixture::new();
    fx.client().stake(&fx.alice, &(100 * ONE));
    // reward compounds, increasing share value
    fx.client().report_reward(&(10 * ONE));
    // Commission is held separately: 100 shares now represent 109 staked.
    let d = fx.client().stake(&fx.bob, &(110 * ONE));
    assert_eq!(d.shares, 1_009_174_311);
    let pool = fx.client().pool();
    assert_eq!(pool.total_shares, 2_009_174_311);
    assert_eq!(pool.total_staked, 219 * ONE);
}

#[test]
fn delegator_balance_reflects_compounded_rewards() {
    let fx = DelegationFixture::new();
    fx.client().stake(&fx.alice, &(100 * ONE));
    fx.client().report_reward(&(10 * ONE));
    // commission 10% of 10 = 1, delegators get 9, so total 109
    assert_eq!(fx.client().delegator_balance(&fx.alice), 109 * ONE);
    let pool = fx.client().pool();
    assert_eq!(pool.total_commission, ONE);
}

#[test]
fn validator_can_claim_commission() {
    let fx = DelegationFixture::new();
    fx.client().stake(&fx.alice, &(100 * ONE));
    fx.client().report_reward(&(10 * ONE));
    let before = fx.balance(&fx.validator);
    let claimed = fx.client().claim_commission();
    assert_eq!(claimed, ONE);
    assert_eq!(fx.balance(&fx.validator), before + ONE);
    assert_eq!(fx.client().pool().total_commission, 0);
}

#[test]
fn reward_split_across_delegators() {
    let fx = DelegationFixture::new();
    fx.client().stake(&fx.alice, &(300 * ONE));
    fx.client().stake(&fx.bob, &(100 * ONE));
    fx.client().report_reward(&(100 * ONE));
    // commission 10, delegators get 90; total staked becomes 490
    let pool = fx.client().pool();
    assert_eq!(pool.total_staked, 490 * ONE);
    // alice owns 75% of shares
    let alice_bal = fx.client().delegator_balance(&fx.alice);
    let bob_bal = fx.client().delegator_balance(&fx.bob);
    assert_eq!(alice_bal + bob_bal, 490 * ONE);
    // proportional: alice 367.5, bob 122.5
    assert_eq!(alice_bal, 3_675_000_000); // 367.5 * ONE
    assert_eq!(bob_bal, 1_225_000_000);
}

#[test]
fn slash_reduces_total_staked_proportionally() {
    let fx = DelegationFixture::new();
    fx.client().stake(&fx.alice, &(100 * ONE));
    fx.client().stake(&fx.bob, &(100 * ONE));
    let before_alice = fx.client().delegator_balance(&fx.alice);
    let pool = fx.client().slash(&1000u32); // 10%
    assert_eq!(pool.total_staked, 180 * ONE);
    assert_eq!(
        fx.client().delegator_balance(&fx.alice),
        before_alice - 10 * ONE
    );
    assert_eq!(fx.client().delegator_balance(&fx.bob), 90 * ONE);
}

#[test]
fn slash_sends_slashed_amount_to_admin() {
    let fx = DelegationFixture::new();
    fx.client().stake(&fx.alice, &(100 * ONE));
    let before = fx.balance(&fx.admin);
    fx.client().slash(&500u32); // 5%
    assert_eq!(fx.balance(&fx.admin), before + 5 * ONE);
}

#[test]
fn request_unbond_locks_shares_and_reduces_pool() {
    let fx = DelegationFixture::new();
    fx.client().stake(&fx.alice, &(100 * ONE));
    let u = fx.client().request_unbond(&fx.alice, &(40 * ONE));
    assert_eq!(u.shares, 40 * ONE);
    assert_eq!(u.amount_snapshot, 40 * ONE);
    assert_eq!(fx.client().pool().total_shares, 60 * ONE);
    assert_eq!(fx.client().pool().total_staked, 60 * ONE);
    assert_eq!(fx.client().delegation(&fx.alice).shares, 60 * ONE);
}

#[test]
fn claim_unbond_after_delay() {
    let fx = DelegationFixture::new();
    fx.client().stake(&fx.alice, &(100 * ONE));
    fx.client().request_unbond(&fx.alice, &(100 * ONE));
    let before = fx.balance(&fx.alice);
    fx.advance(UNBOND_DELAY);
    let paid = fx.client().claim_unbond(&fx.alice);
    assert_eq!(paid, 100 * ONE);
    assert_eq!(fx.balance(&fx.alice), before + 100 * ONE);
}

#[test]
fn claim_unbond_too_early_fails() {
    let fx = DelegationFixture::new();
    fx.client().stake(&fx.alice, &(100 * ONE));
    fx.client().request_unbond(&fx.alice, &(50 * ONE));
    fx.advance(UNBOND_DELAY - 1);
    let err = fx
        .client()
        .try_claim_unbond(&fx.alice)
        .unwrap_err()
        .unwrap();
    assert_eq!(err, DelegationError::UnbondingNotReady);
}

#[test]
fn cannot_unbond_more_shares_than_owned() {
    let fx = DelegationFixture::new();
    fx.client().stake(&fx.alice, &(100 * ONE));
    let err = fx
        .client()
        .try_request_unbond(&fx.alice, &(101 * ONE))
        .unwrap_err()
        .unwrap();
    assert_eq!(err, DelegationError::InsufficientShares);
}

#[test]
fn cannot_have_two_unbondings() {
    let fx = DelegationFixture::new();
    fx.client().stake(&fx.alice, &(100 * ONE));
    fx.client().request_unbond(&fx.alice, &(10 * ONE));
    let err = fx
        .client()
        .try_request_unbond(&fx.alice, &(10 * ONE))
        .unwrap_err()
        .unwrap();
    assert_eq!(err, DelegationError::AlreadyUnbonding);
}

#[test]
fn slash_after_unbond_request_does_not_affect_locked_snapshot() {
    let fx = DelegationFixture::new();
    fx.client().stake(&fx.alice, &(100 * ONE));
    // Unbond 50 at full value.
    fx.client().request_unbond(&fx.alice, &(50 * ONE));
    // Slash remaining pool.
    fx.client().slash(&5000u32); // 50%
                                 // The unbonding snapshot was locked at request time.
    let u = fx.client().unbonding(&fx.alice).unwrap();
    assert_eq!(u.amount_snapshot, 50 * ONE);
    fx.advance(UNBOND_DELAY);
    let paid = fx.client().claim_unbond(&fx.alice);
    assert_eq!(paid, 50 * ONE);
    // Remaining delegator was slashed.
    assert_eq!(fx.client().delegator_balance(&fx.alice), 25 * ONE);
}

#[test]
fn zero_slash_is_noop() {
    let fx = DelegationFixture::new();
    fx.client().stake(&fx.alice, &(100 * ONE));
    let pool = fx.client().slash(&0u32);
    assert_eq!(pool.total_staked, 100 * ONE);
}
