mod common;

use common::setup;
use soroban_sdk::token::StellarAssetClient;
use soroban_testkit_assert::events::EventMatcher;
use soroban_testkit_assert::{assert_auth_matches, assert_event_topic_count};
use soroban_testkit_example_options_vault::{OptionKind, SeriesTerms};

#[test]
fn series_creation_emits_locked_collateral() {
    let fx = setup();
    fx.create(1, OptionKind::Put, 100, 4, 200);
    EventMatcher::new(&fx.env)
        .from_contract(&fx.id)
        .with_topic("series")
        .assert_emitted();
    assert_event_topic_count!(fx.env, "series", 1);
}

#[test]
fn option_mint_emits_buyer_and_premium() {
    let fx = setup();
    fx.create(1, OptionKind::Call, 100, 2, 200);
    fx.purchase(1, 15);
    assert_event_topic_count!(fx.env, "mint", 1);
}

#[test]
fn oracle_price_and_settlement_are_published() {
    let fx = setup();
    fx.create(1, OptionKind::Put, 100, 2, 200);
    fx.purchase(1, 10);
    fx.expire(200);
    fx.client().set_oracle_price(&fx.oracle, &1, &80);
    assert_event_topic_count!(fx.env, "oracle", 1);
    fx.client().settle(&1);
    assert_event_topic_count!(fx.env, "settle", 1);
}

#[test]
fn writer_authorization_covers_series_creation_arguments() {
    let fx = setup();
    fx.create(1, OptionKind::Call, 100, 2, 200);
    assert_auth_matches!(fx.env, {
        invoker: fx.writer,
        function: "create_series",
        args: [
            fx.writer.clone(),
            1u32,
            SeriesTerms {
                collateral_token: fx.collateral.clone(),
                kind: OptionKind::Call,
                strike: 100,
                amount: 2,
                expiry: 200,
            }
        ],
    });
}

#[test]
fn option_mint_requires_the_buyer() {
    let fx = setup();
    fx.create(1, OptionKind::Call, 100, 2, 200);
    fx.purchase(1, 15);
    assert_auth_matches!(fx.env, {
        invoker: fx.buyer,
        function: "mint_option",
        args: [fx.buyer.clone(), 1u32, 15i128],
    });
}

#[test]
fn only_the_configured_oracle_can_set_expiry_price() {
    let fx = setup();
    fx.create(1, OptionKind::Put, 100, 2, 200);
    fx.expire(200);
    assert!(fx
        .client()
        .try_set_oracle_price(&fx.other, &1, &90)
        .is_err());
}

#[test]
fn oracle_authorization_is_recorded() {
    let fx = setup();
    fx.create(1, OptionKind::Put, 100, 2, 200);
    fx.expire(200);
    fx.client().set_oracle_price(&fx.oracle, &1, &90);
    assert_auth_matches!(fx.env, {
        invoker: fx.oracle,
        function: "set_oracle_price",
        args: [fx.oracle.clone(), 1u32, 90i128],
    });
}

#[test]
fn settlement_is_refused_before_expiry() {
    let fx = setup();
    fx.create(1, OptionKind::Call, 100, 2, 200);
    fx.purchase(1, 15);
    assert!(fx.client().try_settle(&1).is_err());
}

#[test]
fn settlement_requires_a_recorded_oracle_price() {
    let fx = setup();
    fx.create(1, OptionKind::Call, 100, 2, 200);
    fx.purchase(1, 15);
    fx.expire(200);
    assert!(fx.client().try_settle(&1).is_err());
}

#[test]
fn settlement_pays_the_buyer_and_returns_unused_collateral() {
    let fx = setup();
    let token = StellarAssetClient::new(&fx.env, &fx.collateral);
    let buyer_before = token.balance(&fx.buyer);
    fx.create(1, OptionKind::Call, 100, 10, 200);
    fx.purchase(1, 5);
    fx.expire(200);
    fx.client().set_oracle_price(&fx.oracle, &1, &150);

    let settled = fx.client().settle(&1);

    assert_eq!(settled.buyer_payoff, 3);
    assert_eq!(settled.writer_return, 7);
    assert_eq!(token.balance(&fx.buyer), buyer_before - 5 + 3);
    assert_eq!(token.balance(&fx.writer), 100_000_000 + 5 - 10 + 7);
    assert_eq!(token.balance(&fx.id), 0);
}

#[test]
fn oracle_cannot_replace_a_series_settlement_price() {
    let fx = setup();
    fx.create(1, OptionKind::Put, 100, 2, 200);
    fx.purchase(1, 1);
    fx.expire(200);
    fx.client().set_oracle_price(&fx.oracle, &1, &90);
    assert!(fx
        .client()
        .try_set_oracle_price(&fx.oracle, &1, &110)
        .is_err());
    assert_eq!(fx.client().series(&1).unwrap().oracle_price, Some(90));
}
