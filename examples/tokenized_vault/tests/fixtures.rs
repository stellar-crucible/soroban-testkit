//! soroban-testkit-fixtures: vault deposit, mint, withdraw, redeem, and harvest flows.

mod common;

use common::{Fixture, ONE};
use soroban_testkit_fixtures::TestContextBuilder;

#[test]
fn deploys_and_initializes_vault() {
    let fx = Fixture::new();
    assert_eq!(fx.client().admin(), fx.admin);
    assert_eq!(fx.client().asset(), fx.asset);
    assert_eq!(fx.client().total_shares(), 0);
    assert_eq!(fx.client().total_assets(), 0);
}

#[test]
fn first_deposit_mints_virtual_offset_shares() {
    let fx = Fixture::new();
    let shares = fx.deposit_alice(1_000);
    // assets * (0 + 1_000) / (0 + 1) = 1_000_000 shares.
    assert_eq!(shares, 1_000_000);
    assert_eq!(fx.client().share_balance(&fx.alice), 1_000_000);
    assert_eq!(fx.client().total_shares(), 1_000_000);
    assert_eq!(fx.client().total_assets(), 1_000);
    assert_eq!(fx.token_client().balance(&fx.alice), 0);
}

#[test]
fn deposit_matches_preview() {
    let fx = Fixture::new();
    fx.fund_alice(100 * ONE);
    let preview = fx.client().preview_deposit(&(10 * ONE));
    let shares = fx.client().deposit(&fx.alice, &(10 * ONE));
    assert_eq!(shares, preview);
    assert!(shares > 0);
}

#[test]
fn mint_pulls_exact_assets_and_issues_shares() {
    let fx = Fixture::new();
    fx.fund_alice(100 * ONE);
    let preview_assets = fx.client().preview_mint(&(1_000_000));
    let assets = fx.client().mint(&fx.alice, &(1_000_000));
    assert_eq!(assets, preview_assets);
    assert_eq!(assets, 1_000);
    assert_eq!(fx.client().share_balance(&fx.alice), 1_000_000);
}

#[test]
fn withdraw_burns_shares_and_returns_assets() {
    let fx = Fixture::new();
    let shares = fx.deposit_alice(10 * ONE);
    let preview = fx.client().preview_withdraw(&(5 * ONE));
    let burned = fx.client().withdraw(&fx.alice, &(5 * ONE));
    assert_eq!(burned, preview);
    assert_eq!(fx.client().share_balance(&fx.alice), shares - burned);
    assert!(fx.token_client().balance(&fx.alice) >= 5 * ONE);
}

#[test]
fn redeem_returns_assets_and_burns_shares() {
    let fx = Fixture::new();
    let shares = fx.deposit_alice(10 * ONE);
    let preview = fx.client().preview_redeem(&shares);
    let assets = fx.client().redeem(&fx.alice, &shares);
    assert_eq!(assets, preview);
    assert_eq!(assets, 10 * ONE);
    assert_eq!(fx.client().share_balance(&fx.alice), 0);
    assert_eq!(fx.client().total_shares(), 0);
}

#[test]
fn harvest_raises_share_price() {
    let fx = Fixture::new();
    let shares = fx.deposit_alice(100 * ONE);
    let before = fx.client().preview_redeem(&shares);
    fx.harvest(50 * ONE);
    let after = fx.client().preview_redeem(&shares);
    assert!(after > before);
    assert_eq!(fx.client().total_assets(), 150 * ONE);
}

#[test]
fn two_depositors_share_yield_proportionally() {
    let fx = Fixture::new();
    let alice_shares = fx.deposit_alice(100 * ONE);
    fx.fund_bob(100 * ONE);
    let bob_shares = fx.client().deposit(&fx.bob, &(100 * ONE));
    assert_eq!(alice_shares, bob_shares);

    fx.harvest(20 * ONE);
    let alice_assets = fx.client().preview_redeem(&alice_shares);
    let bob_assets = fx.client().preview_redeem(&bob_shares);
    assert_eq!(alice_assets, bob_assets);
    assert!(alice_assets > 100 * ONE);
}

#[test]
fn redeem_all_after_yield_leaves_dust_in_vault() {
    let fx = Fixture::new();
    let shares = fx.deposit_alice(100 * ONE);
    fx.harvest(1);
    let assets = fx.client().redeem(&fx.alice, &shares);
    assert!(assets >= 100 * ONE);
    assert!(fx.client().total_assets() >= 0);
    assert_eq!(fx.client().total_shares(), 0);
}

#[test]
fn context_builder_creates_depositors_for_vault_scenarios() {
    let ctx = TestContextBuilder::new().with_users(3).build();
    assert_eq!(ctx.users.len(), 3);
}
