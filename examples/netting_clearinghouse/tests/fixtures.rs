mod common;
use common::*;
use soroban_sdk::testutils::Address as _;
use soroban_sdk::{vec, Address, Env};
use soroban_testkit_example_netting_clearinghouse::{
    ClearingError, NettingClearinghouse, NettingClearinghouseClient,
};

#[test]
fn initialize_sets_admin() {
    let fx = NettingFixture::new();
    assert_eq!(fx.client().admin(), fx.admin);
}

#[test]
fn submit_obligation_records_it() {
    let fx = NettingFixture::new();
    let o = fx
        .client()
        .submit_obligation(&fx.a, &fx.b, &fx.token, &(10 * ONE));
    assert_eq!(o.id, 0);
    assert_eq!(o.debtor, fx.a);
    assert_eq!(o.creditor, fx.b);
    assert_eq!(o.amount, 10 * ONE);
    assert!(!o.settled);
    assert_eq!(fx.client().obligation_count(), 1);
}

#[test]
fn net_position_bilateral() {
    let fx = NettingFixture::new();
    fx.client()
        .submit_obligation(&fx.a, &fx.b, &fx.token, &(10 * ONE));
    assert_eq!(fx.client().net_position(&fx.a, &fx.token), -10 * ONE);
    assert_eq!(fx.client().net_position(&fx.b, &fx.token), 10 * ONE);
}

#[test]
fn net_position_multilateral_nets_out() {
    let fx = NettingFixture::new();
    // A owes B 100, B owes C 100, C owes A 100 => all nets zero
    fx.client()
        .submit_obligation(&fx.a, &fx.b, &fx.token, &(100 * ONE));
    fx.client()
        .submit_obligation(&fx.b, &fx.c, &fx.token, &(100 * ONE));
    fx.client()
        .submit_obligation(&fx.c, &fx.a, &fx.token, &(100 * ONE));
    assert_eq!(fx.client().net_position(&fx.a, &fx.token), 0);
    assert_eq!(fx.client().net_position(&fx.b, &fx.token), 0);
    assert_eq!(fx.client().net_position(&fx.c, &fx.token), 0);
}

#[test]
fn multilateral_partial_net() {
    let fx = NettingFixture::new();
    // A owes B 100, B owes A 40 => A net -60, B net +60
    fx.client()
        .submit_obligation(&fx.a, &fx.b, &fx.token, &(100 * ONE));
    fx.client()
        .submit_obligation(&fx.b, &fx.a, &fx.token, &(40 * ONE));
    assert_eq!(fx.client().net_position(&fx.a, &fx.token), -60 * ONE);
    assert_eq!(fx.client().net_position(&fx.b, &fx.token), 60 * ONE);
}

#[test]
fn settle_executes_net_transfers() {
    let fx = NettingFixture::new();
    fx.client()
        .submit_obligation(&fx.a, &fx.b, &fx.token, &(100 * ONE));
    fx.client()
        .submit_obligation(&fx.b, &fx.a, &fx.token, &(40 * ONE));
    let a_before = fx.bal(&fx.a);
    let b_before = fx.bal(&fx.b);
    let participants = vec![&fx.env, fx.a.clone(), fx.b.clone()];
    let positions = fx.client().settle(&fx.token, &participants);
    assert_eq!(positions.len(), 2);
    assert_eq!(fx.bal(&fx.a), a_before - 60 * ONE);
    assert_eq!(fx.bal(&fx.b), b_before + 60 * ONE);
    assert!(fx.client().is_settled());
}

#[test]
fn settle_ring_results_in_no_transfers() {
    let fx = NettingFixture::new();
    fx.client()
        .submit_obligation(&fx.a, &fx.b, &fx.token, &(50 * ONE));
    fx.client()
        .submit_obligation(&fx.b, &fx.c, &fx.token, &(50 * ONE));
    fx.client()
        .submit_obligation(&fx.c, &fx.a, &fx.token, &(50 * ONE));
    let a_before = fx.bal(&fx.a);
    let b_before = fx.bal(&fx.b);
    let c_before = fx.bal(&fx.c);
    let participants = vec![&fx.env, fx.a.clone(), fx.b.clone(), fx.c.clone()];
    fx.client().settle(&fx.token, &participants);
    assert_eq!(fx.bal(&fx.a), a_before);
    assert_eq!(fx.bal(&fx.b), b_before);
    assert_eq!(fx.bal(&fx.c), c_before);
}

#[test]
fn settle_multilateral_chain() {
    let fx = NettingFixture::new();
    // A owes B 30, A owes C 20, B owes C 10
    // nets: A = -50, B = +20, C = +30
    fx.client()
        .submit_obligation(&fx.a, &fx.b, &fx.token, &(30 * ONE));
    fx.client()
        .submit_obligation(&fx.a, &fx.c, &fx.token, &(20 * ONE));
    fx.client()
        .submit_obligation(&fx.b, &fx.c, &fx.token, &(10 * ONE));
    let a0 = fx.bal(&fx.a);
    let b0 = fx.bal(&fx.b);
    let c0 = fx.bal(&fx.c);
    let participants = vec![&fx.env, fx.a.clone(), fx.b.clone(), fx.c.clone()];
    fx.client().settle(&fx.token, &participants);
    assert_eq!(fx.bal(&fx.a), a0 - 50 * ONE);
    assert_eq!(fx.bal(&fx.b), b0 + 20 * ONE);
    assert_eq!(fx.bal(&fx.c), c0 + 30 * ONE);
    // conservation
    assert_eq!(a0 + b0 + c0, fx.bal(&fx.a) + fx.bal(&fx.b) + fx.bal(&fx.c));
}

#[test]
fn cannot_settle_twice() {
    let fx = NettingFixture::new();
    fx.client()
        .submit_obligation(&fx.a, &fx.b, &fx.token, &(10 * ONE));
    let participants = vec![&fx.env, fx.a.clone(), fx.b.clone()];
    fx.client().settle(&fx.token, &participants);
    let err = fx
        .client()
        .try_settle(&fx.token, &participants)
        .unwrap_err()
        .unwrap();
    assert_eq!(err, ClearingError::AlreadySettled);
}

#[test]
fn cannot_submit_after_settle() {
    let fx = NettingFixture::new();
    fx.client()
        .submit_obligation(&fx.a, &fx.b, &fx.token, &(10 * ONE));
    let participants = vec![&fx.env, fx.a.clone(), fx.b.clone()];
    fx.client().settle(&fx.token, &participants);
    let err = fx
        .client()
        .try_submit_obligation(&fx.a, &fx.b, &fx.token, &ONE)
        .unwrap_err()
        .unwrap();
    assert_eq!(err, ClearingError::AlreadySettled);
}

#[test]
fn self_obligation_rejected() {
    let fx = NettingFixture::new();
    let err = fx
        .client()
        .try_submit_obligation(&fx.a, &fx.a, &fx.token, &(10 * ONE))
        .unwrap_err()
        .unwrap();
    assert_eq!(err, ClearingError::SelfObligation);
}

#[test]
fn zero_amount_rejected() {
    let fx = NettingFixture::new();
    let err = fx
        .client()
        .try_submit_obligation(&fx.a, &fx.b, &fx.token, &0)
        .unwrap_err()
        .unwrap();
    assert_eq!(err, ClearingError::InvalidAmount);
}

#[test]
fn net_mismatch_rejected_when_participant_missing() {
    let fx = NettingFixture::new();
    fx.client()
        .submit_obligation(&fx.a, &fx.b, &fx.token, &(10 * ONE));
    // only include A, missing B => sum != 0
    let participants = vec![&fx.env, fx.a.clone()];
    let err = fx
        .client()
        .try_settle(&fx.token, &participants)
        .unwrap_err()
        .unwrap();
    assert_eq!(err, ClearingError::NetMismatch);
}

#[test]
fn empty_settle_rejected() {
    let fx = NettingFixture::new();
    let participants: soroban_sdk::Vec<Address> = vec![&fx.env];
    let err = fx
        .client()
        .try_settle(&fx.token, &participants)
        .unwrap_err()
        .unwrap();
    assert_eq!(err, ClearingError::NothingToSettle);
}

#[test]
fn obligation_ids_increment_sequentially() {
    let fx = NettingFixture::new();
    let first = fx
        .client()
        .submit_obligation(&fx.a, &fx.b, &fx.token, &(10 * ONE));
    let second = fx
        .client()
        .submit_obligation(&fx.b, &fx.c, &fx.token, &(20 * ONE));
    let third = fx
        .client()
        .submit_obligation(&fx.c, &fx.a, &fx.token, &(30 * ONE));
    assert_eq!((first.id, second.id, third.id), (0, 1, 2));
    assert_eq!(fx.client().obligation_count(), 3);
    assert_eq!(fx.client().get_obligation(&1), second);
}

#[test]
fn net_position_is_isolated_per_token() {
    let fx = NettingFixture::new();
    let other = fx
        .env
        .register_stellar_asset_contract_v2(fx.admin.clone())
        .address();
    fx.client()
        .submit_obligation(&fx.a, &fx.b, &fx.token, &(10 * ONE));
    fx.client()
        .submit_obligation(&fx.a, &fx.b, &other, &(25 * ONE));
    assert_eq!(fx.client().net_position(&fx.a, &fx.token), -10 * ONE);
    assert_eq!(fx.client().net_position(&fx.b, &fx.token), 10 * ONE);
    assert_eq!(fx.client().net_position(&fx.a, &other), -25 * ONE);
    assert_eq!(fx.client().net_position(&fx.b, &other), 25 * ONE);
}

#[test]
fn negative_amount_rejected() {
    let fx = NettingFixture::new();
    let err = fx
        .client()
        .try_submit_obligation(&fx.a, &fx.b, &fx.token, &(-ONE))
        .unwrap_err()
        .unwrap();
    assert_eq!(err, ClearingError::InvalidAmount);
}

#[test]
fn uninitialized_contract_rejects_settle() {
    let env = Env::default();
    env.mock_all_auths();
    let id = env.register(NettingClearinghouse, ());
    let client = NettingClearinghouseClient::new(&env, &id);
    let a = Address::generate(&env);
    let b = Address::generate(&env);
    let token = Address::generate(&env);
    client.submit_obligation(&a, &b, &token, &ONE);
    let participants = vec![&env, a, b];
    let err = client
        .try_settle(&token, &participants)
        .unwrap_err()
        .unwrap();
    assert_eq!(err, ClearingError::NotInitialized);
}
