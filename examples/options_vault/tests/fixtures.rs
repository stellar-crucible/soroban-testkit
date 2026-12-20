mod common;

use common::setup;
use soroban_testkit_example_options_vault::{OptionKind, SeriesTerms};

#[test]
fn writer_can_create_a_call_series_with_covered_collateral() {
    let fx = setup();
    fx.create(1, OptionKind::Call, 100, 10, 200);
    let series = fx.client().series(&1).unwrap();
    assert_eq!(series.writer, fx.writer);
    assert_eq!(series.locked_collateral, 10);
    assert_eq!(series.kind, OptionKind::Call);
}

#[test]
fn writer_can_create_a_put_series_with_strike_collateral() {
    let fx = setup();
    fx.create(1, OptionKind::Put, 100, 10, 200);
    assert_eq!(fx.client().series(&1).unwrap().locked_collateral, 1_000);
}

#[test]
fn series_records_writer_strike_amount_and_expiry() {
    let fx = setup();
    fx.create(42, OptionKind::Call, 125, 3, 250);
    let series = fx.client().series(&42).unwrap();
    assert_eq!((series.strike, series.amount, series.expiry), (125, 3, 250));
    assert_eq!(series.collateral_token, fx.collateral);
}

#[test]
fn buyer_mints_one_option_claim_and_records_premium() {
    let fx = setup();
    fx.create(1, OptionKind::Call, 100, 10, 200);
    fx.purchase(1, 25);
    let series = fx.client().series(&1).unwrap();
    assert_eq!(series.buyer, Some(fx.buyer));
    assert_eq!(series.premium, 25);
}

#[test]
fn a_series_cannot_be_purchased_twice() {
    let fx = setup();
    fx.create(1, OptionKind::Put, 100, 10, 200);
    fx.purchase(1, 5);
    assert!(fx.client().try_mint_option(&fx.other, &1, &8).is_err());
    assert_eq!(fx.client().series(&1).unwrap().buyer, Some(fx.buyer));
}

#[test]
fn a_series_id_is_unique() {
    let fx = setup();
    fx.create(1, OptionKind::Call, 100, 1, 200);
    assert!(fx
        .client()
        .try_create_series(
            &fx.writer,
            &1,
            &SeriesTerms {
                collateral_token: fx.collateral.clone(),
                kind: OptionKind::Put,
                strike: 100,
                amount: 1,
                expiry: 200,
            },
        )
        .is_err());
}

#[test]
fn nonpositive_strike_is_rejected() {
    let fx = setup();
    assert!(fx
        .client()
        .try_create_series(
            &fx.writer,
            &1,
            &SeriesTerms {
                collateral_token: fx.collateral.clone(),
                kind: OptionKind::Call,
                strike: 0,
                amount: 1,
                expiry: 200,
            },
        )
        .is_err());
}

#[test]
fn nonpositive_amount_is_rejected() {
    let fx = setup();
    assert!(fx
        .client()
        .try_create_series(
            &fx.writer,
            &1,
            &SeriesTerms {
                collateral_token: fx.collateral.clone(),
                kind: OptionKind::Put,
                strike: 100,
                amount: 0,
                expiry: 200,
            },
        )
        .is_err());
}

#[test]
fn expiry_must_follow_current_ledger_time() {
    let fx = setup();
    assert!(fx
        .client()
        .try_create_series(
            &fx.writer,
            &1,
            &SeriesTerms {
                collateral_token: fx.collateral.clone(),
                kind: OptionKind::Put,
                strike: 100,
                amount: 1,
                expiry: 100,
            },
        )
        .is_err());
}

#[test]
fn option_cannot_be_minted_after_expiry() {
    let fx = setup();
    fx.create(1, OptionKind::Call, 100, 1, 200);
    fx.expire(200);
    assert!(fx.client().try_mint_option(&fx.buyer, &1, &0).is_err());
}
