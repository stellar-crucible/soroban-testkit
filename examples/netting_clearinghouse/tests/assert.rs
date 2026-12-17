mod common;
use common::*;
use soroban_sdk::{vec, Address};
use soroban_testkit_assert::{assert_balance_conserved, assert_event_topic_count};
use soroban_testkit_example_netting_clearinghouse::ClearingError;

#[test]
fn submit_requires_debtor_auth() {
    let fx = NettingFixture::new();
    fx.env
        .mock_auths(&[] as &[soroban_sdk::testutils::MockAuth<'_>]);
    let err = fx
        .client()
        .try_submit_obligation(&fx.a, &fx.b, &fx.token, &(10 * ONE));
    assert!(err.is_err());
}

#[test]
fn settle_requires_admin_auth() {
    let fx = NettingFixture::new();
    fx.client()
        .submit_obligation(&fx.a, &fx.b, &fx.token, &(10 * ONE));
    let participants = vec![&fx.env, fx.a.clone(), fx.b.clone()];
    fx.env
        .mock_auths(&[] as &[soroban_sdk::testutils::MockAuth<'_>]);
    let err = fx.client().try_settle(&fx.token, &participants);
    assert!(err.is_err());
}

#[test]
fn balances_conserved_on_settlement() {
    let fx = NettingFixture::new();
    fx.client()
        .submit_obligation(&fx.a, &fx.b, &fx.token, &(100 * ONE));
    fx.client()
        .submit_obligation(&fx.b, &fx.a, &fx.token, &(40 * ONE));
    let token = fx.token_client();
    let participants = vec![&fx.env, fx.a.clone(), fx.b.clone()];
    assert_balance_conserved!(
        accounts: [(&fx.a, "a"), (&fx.b, "b"), (&fx.id, "house")],
        balance: |addr: &Address| token.balance(addr),
        call: { fx.client().settle(&fx.token, &participants); }
    );
}

#[test]
fn settlement_emits_transfers() {
    let fx = NettingFixture::new();
    fx.client()
        .submit_obligation(&fx.a, &fx.b, &fx.token, &(100 * ONE));
    fx.client()
        .submit_obligation(&fx.b, &fx.a, &fx.token, &(40 * ONE));
    let participants = vec![&fx.env, fx.a.clone(), fx.b.clone()];
    fx.client().settle(&fx.token, &participants);
    // 1 pull + 1 payout
    assert_event_topic_count!(&fx.env, from = fx.token, "transfer", 2);
}

#[test]
fn no_transfer_on_failed_settle() {
    let fx = NettingFixture::new();
    fx.client()
        .submit_obligation(&fx.a, &fx.b, &fx.token, &(10 * ONE));
    let participants = vec![&fx.env, fx.a.clone()]; // missing b
    let _ = fx.client().try_settle(&fx.token, &participants);
    assert_eq!(fx.bal(&fx.a), 1000 * ONE);
    assert_eq!(fx.bal(&fx.b), 1000 * ONE);
}

#[test]
fn double_init_rejected() {
    let fx = NettingFixture::new();
    let err = fx.client().try_initialize(&fx.admin).unwrap_err().unwrap();
    assert_eq!(err, ClearingError::AlreadyInitialized);
}

#[test]
fn unknown_obligation_errors() {
    let fx = NettingFixture::new();
    let err = fx.client().try_get_obligation(&99).unwrap_err().unwrap();
    assert_eq!(err, ClearingError::ObligationNotFound);
}

#[test]
fn settle_with_no_nets_is_zero_sum_and_no_transfers() {
    let fx = NettingFixture::new();
    fx.client()
        .submit_obligation(&fx.a, &fx.b, &fx.token, &(50 * ONE));
    fx.client()
        .submit_obligation(&fx.b, &fx.a, &fx.token, &(50 * ONE));
    let a0 = fx.bal(&fx.a);
    let b0 = fx.bal(&fx.b);
    let participants = vec![&fx.env, fx.a.clone(), fx.b.clone()];
    fx.client().settle(&fx.token, &participants);
    assert_eq!(fx.bal(&fx.a), a0);
    assert_eq!(fx.bal(&fx.b), b0);
}

#[test]
fn ring_settlement_emits_no_transfer_events() {
    let fx = NettingFixture::new();
    fx.client()
        .submit_obligation(&fx.a, &fx.b, &fx.token, &(40 * ONE));
    fx.client()
        .submit_obligation(&fx.b, &fx.c, &fx.token, &(40 * ONE));
    fx.client()
        .submit_obligation(&fx.c, &fx.a, &fx.token, &(40 * ONE));
    let participants = vec![&fx.env, fx.a.clone(), fx.b.clone(), fx.c.clone()];
    fx.client().settle(&fx.token, &participants);
    assert_event_topic_count!(&fx.env, from = fx.token, "transfer", 0);
}

#[test]
fn unauthorized_submit_leaves_storage_unchanged() {
    let fx = NettingFixture::new();
    fx.env
        .mock_auths(&[] as &[soroban_sdk::testutils::MockAuth<'_>]);
    let err = fx
        .client()
        .try_submit_obligation(&fx.a, &fx.b, &fx.token, &(10 * ONE));
    assert!(err.is_err());
    assert_eq!(fx.client().obligation_count(), 0);
}

#[test]
fn failed_settlement_rolls_back_state() {
    let fx = NettingFixture::new();
    // A has 1000 tokens. A owes 2000, so pulling the net debit traps.
    fx.client()
        .submit_obligation(&fx.a, &fx.b, &fx.token, &(2_000 * ONE));
    let a0 = fx.bal(&fx.a);
    let b0 = fx.bal(&fx.b);
    let house0 = fx.bal(&fx.id);
    let participants = vec![&fx.env, fx.a.clone(), fx.b.clone()];
    let result = fx.client().try_settle(&fx.token, &participants);
    assert!(result.is_err());
    // Soroban rolls back the failed invocation by default.
    assert_eq!(fx.bal(&fx.a), a0);
    assert_eq!(fx.bal(&fx.b), b0);
    assert_eq!(fx.bal(&fx.id), house0);
    assert!(!fx.client().is_settled());
    assert!(!fx.client().get_obligation(&0).settled);
}
