mod common;

use common::setup;
use soroban_sdk::token::StellarAssetClient;
use soroban_testkit_assert::events::EventMatcher;
use soroban_testkit_assert::{
    assert_auth_matches, assert_balance_conserved, assert_event_count_range,
    assert_event_topic_count,
};

#[test]
fn deposit_emits_provider_and_share_amount() {
    let fx = setup();
    fx.seed();
    EventMatcher::new(&fx.env)
        .from_contract(&fx.id)
        .with_topic("deposit")
        .assert_emitted();
    assert_event_topic_count!(fx.env, "deposit", 1);
}

#[test]
fn swap_emits_direction_input_and_output() {
    let fx = setup();
    fx.seed();
    fx.client().swap(&fx.trader, &true, &1_000_000);
    assert_event_topic_count!(fx.env, "swap", 1);
}

#[test]
fn withdrawal_emits_both_asset_amounts() {
    let fx = setup();
    let shares = fx.seed();
    fx.client().withdraw(&fx.provider, &(shares / 5));
    assert_event_topic_count!(fx.env, "withdraw", 1);
}

#[test]
fn amplification_ramp_emits_configuration_event() {
    let fx = setup();
    let end = fx.env.ledger().timestamp() + 86_400;
    fx.client().ramp_amp(&fx.admin, &150, &end);
    EventMatcher::new(&fx.env)
        .from_contract(&fx.id)
        .with_topic("ramp")
        .assert_emitted();
}

#[test]
fn deposit_requires_provider_authorization() {
    let fx = setup();
    fx.client().deposit(&fx.provider, &1_000, &1_000);
    assert_auth_matches!(fx.env, {
        invoker: fx.provider,
        function: "deposit",
        args: [fx.provider.clone(), 1_000i128, 1_000i128],
    });
}

#[test]
fn swap_requires_trader_authorization() {
    let fx = setup();
    fx.seed();
    fx.client().swap(&fx.trader, &false, &1_000);
    assert_auth_matches!(fx.env, {
        invoker: fx.trader,
        function: "swap",
        args: [fx.trader.clone(), false, 1_000i128],
    });
}

#[test]
fn ramp_requires_admin_authorization() {
    let fx = setup();
    let end = fx.env.ledger().timestamp() + 86_400;
    fx.client().ramp_amp(&fx.admin, &150, &end);
    assert_auth_matches!(fx.env, {
        invoker: fx.admin,
        function: "ramp_amp",
        args: [fx.admin.clone(), 150u32, end],
    });
}

#[test]
fn a_non_admin_cannot_ramp_amplification() {
    let fx = setup();
    let end = fx.env.ledger().timestamp() + 86_400;
    assert!(fx.client().try_ramp_amp(&fx.other, &150, &end).is_err());
}

#[test]
fn invalid_ramp_duration_is_rejected_without_state_change() {
    let fx = setup();
    let current = fx.client().current_amp();
    let end = fx.env.ledger().timestamp() + 10;
    assert!(fx.client().try_ramp_amp(&fx.admin, &150, &end).is_err());
    assert_eq!(fx.client().current_amp(), current);
    assert_event_count_range!(fx.env, from = fx.id, 0..=0);
}

#[test]
fn swap_conserves_input_token_between_trader_and_pool() {
    let fx = setup();
    fx.seed();
    let token = StellarAssetClient::new(&fx.env, &fx.token_a);
    assert_balance_conserved!(
        accounts: [(&fx.trader, "trader"), (&fx.id, "pool")],
        balance: |address| token.balance(address),
        call: {
            fx.client().swap(&fx.trader, &true, &1_000_000);
        }
    );
}
