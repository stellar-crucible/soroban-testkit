mod common;
use common::*;
use soroban_sdk::testutils::{Address as _, Ledger as _};
use soroban_testkit_example_liquidity_bootstrapping::{quote_weight_bps, LbpError};

#[test]
fn initialize_sets_pool() {
    let fx = LbpFixture::new();
    let p = fx.client().pool();
    assert_eq!(p.project_reserve, 100_000 * ONE);
    assert_eq!(p.quote_reserve, 10_000 * ONE);
    assert_eq!(p.start_weight_project, 9000);
    assert_eq!(p.end_weight_project, 2000);
    assert!(!p.closed);
}

#[test]
fn weight_starts_at_start_weight() {
    let fx = LbpFixture::new();
    assert_eq!(fx.client().current_project_weight(), 9000);
}

#[test]
fn weight_ends_at_end_weight() {
    let fx = LbpFixture::new();
    fx.set_time(START + DURATION);
    assert_eq!(fx.client().current_project_weight(), 2000);
}

#[test]
fn weight_interpolates_midway() {
    let fx = LbpFixture::new();
    fx.set_time(START + DURATION / 2);
    // 9000 + (2000-9000)*0.5 = 9000 - 3500 = 5500
    assert_eq!(fx.client().current_project_weight(), 5500);
}

#[test]
fn weights_always_sum_to_10000() {
    let fx = LbpFixture::new();
    for i in 0..=10 {
        fx.set_time(START + DURATION * i / 10);
        let pw = fx.client().current_project_weight();
        let qw = quote_weight_bps(pw);
        assert_eq!(pw + qw, 10_000);
    }
}

#[test]
fn swap_quote_for_project_moves_reserves_and_balances() {
    let fx = LbpFixture::new();
    let before_project = fx.project_token().balance(&fx.buyer);
    let before_quote = fx.quote_token().balance(&fx.buyer);
    let out = fx
        .client()
        .swap_quote_for_project(&fx.buyer, &(100 * ONE), &0);
    assert!(out > 0);
    assert_eq!(fx.project_token().balance(&fx.buyer), before_project + out);
    assert_eq!(
        fx.quote_token().balance(&fx.buyer),
        before_quote - 100 * ONE
    );
    let p = fx.client().pool();
    assert_eq!(p.quote_reserve, 10_000 * ONE + 100 * ONE);
    assert_eq!(p.project_reserve, 100_000 * ONE - out);
}

#[test]
fn swap_project_for_quote_works() {
    let fx = LbpFixture::new();
    let out = fx
        .client()
        .swap_project_for_quote(&fx.seller, &(100 * ONE), &0);
    assert!(out > 0);
    let p = fx.client().pool();
    assert_eq!(p.project_reserve, 100_000 * ONE + 100 * ONE);
    assert_eq!(p.quote_reserve, 10_000 * ONE - out);
}

#[test]
fn price_decays_over_time_without_buys() {
    let fx = LbpFixture::new();
    let p0 = fx.client().current_price();
    fx.set_time(START + DURATION / 2);
    let p1 = fx.client().current_price();
    fx.set_time(START + DURATION);
    let p2 = fx.client().current_price();
    assert!(p0 > p1, "price should decay: {p0} > {p1}");
    assert!(p1 > p2, "price should decay: {p1} > {p2}");
}

#[test]
fn slippage_guard_reverts() {
    let fx = LbpFixture::new();
    let err = fx
        .client()
        .try_swap_quote_for_project(&fx.buyer, &(100 * ONE), &(i128::MAX / 2))
        .unwrap_err()
        .unwrap();
    assert_eq!(err, LbpError::SlippageExceeded);
}

#[test]
fn cannot_buy_before_start() {
    let env = soroban_sdk::Env::default();
    env.mock_all_auths();
    env.ledger().with_mut(|l| {
        l.timestamp = START;
        l.sequence_number = 100;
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
    let buyer = soroban_sdk::Address::generate(&env);
    soroban_sdk::token::StellarAssetClient::new(&env, &project).mint(&admin, &(1000 * ONE));
    soroban_sdk::token::StellarAssetClient::new(&env, &quote).mint(&admin, &(1000 * ONE));
    soroban_sdk::token::StellarAssetClient::new(&env, &quote).mint(&buyer, &(1000 * ONE));
    let client =
        soroban_testkit_example_liquidity_bootstrapping::LiquidityBootstrappingPoolClient::new(
            &env, &id,
        );
    client.initialize(
        &admin,
        &project,
        &quote,
        &(1000 * ONE),
        &(100 * ONE),
        &(START + 100),
        &(START + 1000),
        &9000,
        &2000,
        &1000,
        &9000,
    );
    let err = client
        .try_swap_quote_for_project(&buyer, &(10 * ONE), &0)
        .unwrap_err()
        .unwrap();
    assert_eq!(err, LbpError::SaleNotStarted);
}

#[test]
fn cannot_buy_after_end() {
    let fx = LbpFixture::new();
    fx.set_time(START + DURATION + 1);
    let err = fx
        .client()
        .try_swap_quote_for_project(&fx.buyer, &(10 * ONE), &0)
        .unwrap_err()
        .unwrap();
    assert_eq!(err, LbpError::SaleEnded);
}

#[test]
fn admin_close_after_end_returns_liquidity() {
    let fx = LbpFixture::new();
    fx.set_time(START + DURATION);
    let before_p = fx.project_token().balance(&fx.admin);
    let before_q = fx.quote_token().balance(&fx.admin);
    let (p_amt, q_amt) = fx.client().close();
    assert_eq!(p_amt, 100_000 * ONE);
    assert_eq!(q_amt, 10_000 * ONE);
    assert_eq!(fx.project_token().balance(&fx.admin), before_p + p_amt);
    assert_eq!(fx.quote_token().balance(&fx.admin), before_q + q_amt);
    let p = fx.client().pool();
    assert!(p.closed);
    assert_eq!(p.project_reserve, 0);
}

#[test]
fn cannot_close_before_end() {
    let fx = LbpFixture::new();
    let err = fx.client().try_close().unwrap_err().unwrap();
    assert_eq!(err, LbpError::SaleNotEnded);
}

#[test]
fn cannot_swap_after_close() {
    let fx = LbpFixture::new();
    fx.set_time(START + DURATION);
    fx.client().close();
    let err = fx
        .client()
        .try_swap_quote_for_project(&fx.buyer, &(10 * ONE), &0)
        .unwrap_err()
        .unwrap();
    assert_eq!(err, LbpError::AlreadyClosed);
}

#[test]
fn close_after_some_swaps_returns_remaining() {
    let fx = LbpFixture::new();
    let out = fx
        .client()
        .swap_quote_for_project(&fx.buyer, &(100 * ONE), &0);
    fx.set_time(START + DURATION);
    let (p_amt, q_amt) = fx.client().close();
    assert_eq!(p_amt, 100_000 * ONE - out);
    assert_eq!(q_amt, 10_000 * ONE + 100 * ONE);
}
