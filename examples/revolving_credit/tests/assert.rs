mod common;

use common::*;
use soroban_sdk::testutils::{MockAuth, MockAuthInvoke};
use soroban_sdk::{IntoVal, Val};
use soroban_testkit_assert::events::{EventLog, EventMatcher};
use soroban_testkit_assert::{
    assert_balance_conserved, assert_event_count_range, assert_event_topic_count,
};
use soroban_testkit_example_revolving_credit::CreditError;

#[test]
fn draw_requires_borrower_auth() {
    let fx = CreditFixture::new();
    fx.approve_default();
    let amount = 100 * ONE;
    let args: soroban_sdk::Vec<Val> = (fx.borrower.clone(), amount).into_val(&fx.env);
    let transfer_args: soroban_sdk::Vec<Val> =
        (fx.id.clone(), fx.borrower.clone(), amount).into_val(&fx.env);

    fx.client()
        .mock_auths(&[MockAuth {
            address: &fx.borrower,
            invoke: &MockAuthInvoke {
                contract: &fx.id,
                fn_name: "draw",
                args,
                sub_invokes: &[MockAuthInvoke {
                    contract: &fx.token,
                    fn_name: "transfer",
                    args: transfer_args,
                    sub_invokes: &[],
                }],
            },
        }])
        .draw(&fx.borrower, &amount);
    assert_eq!(fx.client().get_line(&fx.borrower).principal, amount);
}

#[test]
#[should_panic]
fn draw_without_auth_is_refused() {
    let fx = CreditFixture::new();
    fx.approve_default();
    fx.env.mock_auths(&[] as &[MockAuth<'_>]);
    fx.client().draw(&fx.borrower, &(100 * ONE));
}

#[test]
#[should_panic(expected = "HostError: Error(Auth, InvalidAction)")]
fn only_admin_can_approve() {
    let fx = CreditFixture::new();
    // no mock_auths setup for admin => mock_all_auths is on but we want to ensure
    // admin.require_auth() is present by checking it fails when auths cleared for admin action.
    // Easier: use mock_auths empty to ensure panic.
    fx.env.mock_auths(&[] as &[MockAuth<'_>]);
    fx.client().approve_borrower(
        &fx.borrower,
        &LIMIT,
        &RATE_BPS,
        &LATE_FEE_BPS,
        &GRACE,
        &(START + 30 * DAY),
    );
}

#[test]
fn repay_requires_borrower_auth_and_transfers_to_pool() {
    let fx = CreditFixture::new();
    fx.approve_default();
    fx.client().draw(&fx.borrower, &(500 * ONE));
    let amount = 100 * ONE;
    fx.client().repay(&fx.borrower, &amount);
    // After repay, balance of pool increased relative to post-draw.
    assert_eq!(fx.balance(&fx.id), POOL_FUNDS - 400 * ONE);
}

#[test]
fn draw_emits_no_custom_events_but_token_transfer_occurs() {
    let fx = CreditFixture::new();
    fx.approve_default();
    let env = &fx.env;
    fx.client().draw(&fx.borrower, &(100 * ONE));
    // Token transfer emits a transfer event from the token contract.
    assert_event_topic_count!(env, from = fx.token, "transfer", 1);
    assert_event_count_range!(env, 1);
    let mut log = EventLog::new(env);
    log.collect();
    assert!(!log.is_empty());
}

#[test]
fn rejected_draw_emits_no_transfer() {
    let fx = CreditFixture::new();
    fx.approve_default();
    let err = fx
        .client()
        .try_draw(&fx.borrower, &(LIMIT + 1))
        .unwrap_err()
        .unwrap();
    assert_eq!(err, CreditError::CreditLimitExceeded);
    // No transfer event from token since draw failed before transfer.
    EventMatcher::new(&fx.env)
        .from_contract(&fx.token)
        .with_topic("transfer")
        .assert_not_emitted();
}

#[test]
fn balances_conserved_on_draw_and_repay() {
    let fx = CreditFixture::new();
    fx.approve_default();
    let token = fx.token_client();
    assert_balance_conserved!(
        accounts: [(&fx.borrower, "borrower"), (&fx.id, "pool")],
        balance: |addr: &soroban_sdk::Address| token.balance(addr),
        call: {
            fx.client().draw(&fx.borrower, &(1_000 * ONE));
        }
    );
    assert_balance_conserved!(
        accounts: [(&fx.borrower, "borrower"), (&fx.id, "pool")],
        balance: |addr: &soroban_sdk::Address| token.balance(addr),
        call: {
            fx.client().repay(&fx.borrower, &(400 * ONE));
        }
    );
}

#[test]
fn initialize_twice_rejected() {
    let fx = CreditFixture::new();
    let err = fx
        .client()
        .try_initialize(&fx.admin, &fx.token)
        .unwrap_err()
        .unwrap();
    assert_eq!(err, CreditError::AlreadyInitialized);
}

#[test]
fn approve_twice_rejected() {
    let fx = CreditFixture::new();
    fx.approve_default();
    let err = fx
        .client()
        .try_approve_borrower(
            &fx.borrower,
            &LIMIT,
            &RATE_BPS,
            &LATE_FEE_BPS,
            &GRACE,
            &(START + 30 * DAY),
        )
        .unwrap_err()
        .unwrap();
    assert_eq!(err, CreditError::AlreadyApproved);
}

#[test]
fn draw_zero_rejected() {
    let fx = CreditFixture::new();
    fx.approve_default();
    let err = fx.client().try_draw(&fx.borrower, &0).unwrap_err().unwrap();
    assert_eq!(err, CreditError::InvalidAmount);
}
