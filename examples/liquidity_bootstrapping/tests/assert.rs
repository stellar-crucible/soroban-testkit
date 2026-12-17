mod common;
use common::*;
use soroban_sdk::testutils::{Address as _, Ledger as _};
use soroban_testkit_assert::{
    assert_balance_conserved, assert_event_count_range, assert_event_topic_count,
};
use soroban_testkit_example_liquidity_bootstrapping::LbpError;

#[test]
fn swap_emits_token_transfers() {
    let fx = LbpFixture::new();
    fx.client()
        .swap_quote_for_project(&fx.buyer, &(100 * ONE), &0);
    // two transfers: quote in, project out
    assert_event_topic_count!(&fx.env, from = fx.quote, "transfer", 1);
    assert_event_topic_count!(&fx.env, from = fx.project, "transfer", 1);
    assert_event_count_range!(&fx.env, 2);
}

#[test]
fn balances_conserved_on_swap() {
    let fx = LbpFixture::new();
    let quote = fx.quote_token();
    assert_balance_conserved!(
        accounts: [(&fx.buyer, "buyer"), (&fx.id, "pool")],
        balance: |addr: &soroban_sdk::Address| quote.balance(addr),
        call: { fx.client().swap_quote_for_project(&fx.buyer, &(50 * ONE), &0); }
    );
}

#[test]
fn project_balances_conserved_on_swap() {
    let fx = LbpFixture::new();
    let proj = fx.project_token();
    assert_balance_conserved!(
        accounts: [(&fx.buyer, "buyer"), (&fx.id, "pool")],
        balance: |addr: &soroban_sdk::Address| proj.balance(addr),
        call: { fx.client().swap_quote_for_project(&fx.buyer, &(50 * ONE), &0); }
    );
}

#[test]
fn close_requires_admin() {
    let fx = LbpFixture::new();
    fx.set_time(START + DURATION);
    fx.env
        .mock_auths(&[] as &[soroban_sdk::testutils::MockAuth<'_>]);
    let err = fx.client().try_close();
    assert!(err.is_err());
}

#[test]
fn double_init_rejected() {
    let fx = LbpFixture::new();
    let err = fx
        .client()
        .try_initialize(
            &fx.admin,
            &fx.project,
            &fx.quote,
            &(ONE),
            &(ONE),
            &START,
            &(START + DURATION),
            &9000,
            &2000,
            &2000,
            &9000,
        )
        .unwrap_err()
        .unwrap();
    assert_eq!(err, LbpError::AlreadyInitialized);
}

#[test]
fn invalid_weights_rejected() {
    let env = soroban_sdk::Env::default();
    env.mock_all_auths();
    env.ledger().with_mut(|l| {
        l.timestamp = START;
    });
    let id = env.register(
        soroban_testkit_example_liquidity_bootstrapping::LiquidityBootstrappingPool,
        (),
    );
    let admin = soroban_sdk::Address::generate(&env);
    let project = env
        .register_stellar_asset_contract_v2(admin.clone())
        .address();
    let quote = env
        .register_stellar_asset_contract_v2(admin.clone())
        .address();
    soroban_sdk::token::StellarAssetClient::new(&env, &project).mint(&admin, &(1000 * ONE));
    soroban_sdk::token::StellarAssetClient::new(&env, &quote).mint(&admin, &(1000 * ONE));
    let client =
        soroban_testkit_example_liquidity_bootstrapping::LiquidityBootstrappingPoolClient::new(
            &env, &id,
        );
    // start weight below min
    let err = client
        .try_initialize(
            &admin,
            &project,
            &quote,
            &(100 * ONE),
            &(10 * ONE),
            &START,
            &(START + DURATION),
            &1000,
            &2000,
            &2000,
            &9000,
        )
        .unwrap_err()
        .unwrap();
    assert_eq!(err, LbpError::InvalidConfig);
}

#[test]
fn zero_amount_rejected() {
    let fx = LbpFixture::new();
    let err = fx
        .client()
        .try_swap_quote_for_project(&fx.buyer, &0, &0)
        .unwrap_err()
        .unwrap();
    assert_eq!(err, LbpError::InvalidAmount);
}

#[test]
fn swap_after_end_rejected() {
    let fx = LbpFixture::new();
    fx.set_time(START + DURATION + 1);
    let err = fx
        .client()
        .try_swap_project_for_quote(&fx.seller, &(10 * ONE), &0)
        .unwrap_err()
        .unwrap();
    assert_eq!(err, LbpError::SaleEnded);
}

#[test]
fn close_twice_rejected() {
    let fx = LbpFixture::new();
    fx.set_time(START + DURATION);
    fx.client().close();
    let err = fx.client().try_close().unwrap_err().unwrap();
    assert_eq!(err, LbpError::AlreadyClosed);
}

#[test]
fn no_transfer_on_failed_swap() {
    let fx = LbpFixture::new();
    fx.set_time(START + DURATION + 1);
    let _ = fx
        .client()
        .try_swap_quote_for_project(&fx.buyer, &(10 * ONE), &0);
    // only init transfers happened before this test's action? no, init used mock_all_auths and did transfers.
    // So just assert no transfer from buyer in this call by checking balance unchanged.
    assert_eq!(fx.quote_token().balance(&fx.buyer), 100_000 * ONE);
}
