mod common;

use common::*;
use soroban_sdk::testutils::{MockAuth, MockAuthInvoke};
use soroban_sdk::{IntoVal, Val};
use soroban_testkit_assert::{
    assert_balance_conserved, assert_event_count_range, assert_event_topic_count,
};
use soroban_testkit_example_validator_delegation::DelegationError;

#[test]
fn stake_requires_delegator_auth() {
    let fx = DelegationFixture::new();
    let amount = 10 * ONE;
    let args: soroban_sdk::Vec<Val> = (fx.alice.clone(), amount).into_val(&fx.env);
    let transfer_args: soroban_sdk::Vec<Val> =
        (fx.alice.clone(), fx.id.clone(), amount).into_val(&fx.env);
    fx.client()
        .mock_auths(&[MockAuth {
            address: &fx.alice,
            invoke: &MockAuthInvoke {
                contract: &fx.id,
                fn_name: "stake",
                args,
                sub_invokes: &[MockAuthInvoke {
                    contract: &fx.token,
                    fn_name: "transfer",
                    args: transfer_args,
                    sub_invokes: &[],
                }],
            },
        }])
        .stake(&fx.alice, &amount);
    assert_eq!(fx.client().delegation(&fx.alice).shares, amount);
}

#[test]
#[should_panic]
fn stake_without_auth_rejected() {
    let fx = DelegationFixture::new();
    fx.env.mock_auths(&[] as &[MockAuth<'_>]);
    fx.client().stake(&fx.alice, &(10 * ONE));
}

#[test]
fn slash_requires_admin() {
    let fx = DelegationFixture::new();
    fx.client().stake(&fx.alice, &(100 * ONE));
    fx.env.mock_auths(&[] as &[MockAuth<'_>]);
    let err = fx.client().try_slash(&100u32);
    assert!(err.is_err());
}

#[test]
fn report_reward_requires_validator() {
    let fx = DelegationFixture::new();
    fx.client().stake(&fx.alice, &(100 * ONE));
    fx.env.mock_auths(&[] as &[MockAuth<'_>]);
    let err = fx.client().try_report_reward(&(10 * ONE));
    assert!(err.is_err());
}

#[test]
fn stake_emits_transfer_event() {
    let fx = DelegationFixture::new();
    fx.client().stake(&fx.alice, &(100 * ONE));
    assert_event_topic_count!(&fx.env, from = fx.token, "transfer", 1);
    assert_event_count_range!(&fx.env, 1);
}

#[test]
fn balance_conserved_on_stake() {
    let fx = DelegationFixture::new();
    let token = fx.token_client();
    assert_balance_conserved!(
        accounts: [(&fx.alice, "alice"), (&fx.id, "pool")],
        balance: |addr: &soroban_sdk::Address| token.balance(addr),
        call: {
            fx.client().stake(&fx.alice, &(50 * ONE));
        }
    );
}

#[test]
fn balance_conserved_on_claim_unbond() {
    let fx = DelegationFixture::new();
    fx.client().stake(&fx.alice, &(50 * ONE));
    fx.client().request_unbond(&fx.alice, &(50 * ONE));
    fx.advance(UNBOND_DELAY);
    let token = fx.token_client();
    assert_balance_conserved!(
        accounts: [(&fx.alice, "alice"), (&fx.id, "pool")],
        balance: |addr: &soroban_sdk::Address| token.balance(addr),
        call: {
            fx.client().claim_unbond(&fx.alice);
        }
    );
}

#[test]
fn cannot_claim_nonexistent_unbond() {
    let fx = DelegationFixture::new();
    let err = fx
        .client()
        .try_claim_unbond(&fx.alice)
        .unwrap_err()
        .unwrap();
    assert_eq!(err, DelegationError::NoUnbonding);
}

#[test]
fn cannot_stake_zero() {
    let fx = DelegationFixture::new();
    let err = fx.client().try_stake(&fx.alice, &0).unwrap_err().unwrap();
    assert_eq!(err, DelegationError::InvalidAmount);
}

#[test]
fn double_initialize_rejected() {
    let fx = DelegationFixture::new();
    let err = fx
        .client()
        .try_initialize(
            &fx.admin,
            &fx.validator,
            &fx.token,
            &COMMISSION_BPS,
            &UNBOND_DELAY,
        )
        .unwrap_err()
        .unwrap();
    assert_eq!(err, DelegationError::AlreadyInitialized);
}
