//! soroban-testkit-assert: vault authorization, rounding direction, and errors.

mod common;

use common::{Fixture, ONE};
use soroban_sdk::testutils::Address as _;
use soroban_testkit_assert::{AuthMatcher, EventMatcher};
use soroban_testkit_example_tokenized_vault::VaultError;

#[test]
fn initialize_twice_fails() {
    let fx = Fixture::new();
    let res = fx.client().try_initialize(&fx.admin, &fx.asset);
    assert_eq!(res.unwrap_err().unwrap(), VaultError::AlreadyInitialized);
}

#[test]
fn deposit_requires_depositor_auth() {
    let fx = Fixture::new();
    fx.fund_alice(10 * ONE);
    fx.env.set_auths(&[]);
    let res = fx.client().try_deposit(&fx.alice, &ONE);
    assert!(res.is_err());
    let _matcher = AuthMatcher::new(&fx.env);
    let _events = EventMatcher::new(&fx.env);
}

#[test]
fn harvest_requires_admin() {
    let fx = Fixture::new();
    fx.fund(&fx.alice, 10 * ONE);
    let res = fx.client().try_harvest(&fx.alice, &ONE);
    assert_eq!(res.unwrap_err().unwrap(), VaultError::Unauthorized);
}

#[test]
fn zero_and_negative_amounts_are_rejected() {
    let fx = Fixture::new();
    fx.fund_alice(10 * ONE);
    assert_eq!(
        fx.client()
            .try_deposit(&fx.alice, &0i128)
            .unwrap_err()
            .unwrap(),
        VaultError::InvalidInput
    );
    assert_eq!(
        fx.client()
            .try_deposit(&fx.alice, &-1i128)
            .unwrap_err()
            .unwrap(),
        VaultError::InvalidInput
    );
    assert_eq!(
        fx.client()
            .try_mint(&fx.alice, &0i128)
            .unwrap_err()
            .unwrap(),
        VaultError::InvalidInput
    );
    assert_eq!(
        fx.client()
            .try_withdraw(&fx.alice, &0i128)
            .unwrap_err()
            .unwrap(),
        VaultError::InvalidInput
    );
    assert_eq!(
        fx.client()
            .try_redeem(&fx.alice, &0i128)
            .unwrap_err()
            .unwrap(),
        VaultError::InvalidInput
    );
}

#[test]
fn redeem_more_shares_than_owned_fails() {
    let fx = Fixture::new();
    let shares = fx.deposit_alice(10 * ONE);
    let res = fx.client().try_redeem(&fx.alice, &(shares + 1));
    assert_eq!(res.unwrap_err().unwrap(), VaultError::InsufficientShares);
}

#[test]
fn withdraw_more_assets_than_owned_fails() {
    let fx = Fixture::new();
    let shares = fx.deposit_alice(10 * ONE);
    let all_assets = fx.client().preview_redeem(&shares);
    let res = fx.client().try_withdraw(&fx.alice, &(all_assets + 1));
    assert_eq!(res.unwrap_err().unwrap(), VaultError::InsufficientShares);
}

#[test]
fn deposit_preview_rounds_down_and_withdraw_rounds_up() {
    let fx = Fixture::new();
    fx.deposit_alice(100 * ONE);
    fx.harvest(7);
    let deposit_shares = fx.client().preview_deposit(&(10 * ONE));
    let withdraw_shares = fx.client().preview_withdraw(&(10 * ONE));
    assert!(withdraw_shares >= deposit_shares);
}

#[test]
fn mint_costs_at_least_redeem_value() {
    let fx = Fixture::new();
    fx.deposit_alice(100 * ONE);
    fx.harvest(13 * ONE);
    let shares = 3 * ONE;
    let mint_cost = fx.client().preview_mint(&shares);
    let redeem_value = fx.client().preview_redeem(&shares);
    assert!(mint_cost >= redeem_value);
}

#[test]
fn deposit_that_mints_zero_shares_is_rejected() {
    let fx = Fixture::new();
    fx.deposit_alice(1);
    fx.fund(&fx.attacker, 100 * ONE);
    // Donation inflates the share price so small deposits round to zero shares.
    fx.token_client()
        .transfer(&fx.attacker, &fx.vault, &(100 * ONE));
    let res = fx.client().try_deposit(&fx.bob, &1i128);
    assert!(res.is_err());
}

#[test]
fn operations_before_initialize_fail() {
    let env = soroban_sdk::Env::default();
    env.mock_all_auths();
    let vault = env.register(soroban_testkit_example_tokenized_vault::TokenizedVault, ());
    let client = soroban_testkit_example_tokenized_vault::TokenizedVaultClient::new(&env, &vault);
    let user = soroban_sdk::Address::generate(&env);
    assert_eq!(
        client.try_total_assets().unwrap_err().unwrap(),
        VaultError::NotInitialized
    );
    let res = client.try_redeem(&user, &ONE);
    assert_eq!(res.unwrap_err().unwrap(), VaultError::NotInitialized);
}
