mod common;

use common::{setup, INITIAL_LIQUIDITY};
use soroban_sdk::testutils::Ledger as _;
use soroban_testkit_example_stableswap_amm::{compute_d, quote_amount_out};

#[test]
fn pool_starts_with_configured_amp_and_fee() {
    let fx = setup();
    assert_eq!(fx.client().current_amp(), 100);
    assert_eq!(fx.client().fee_bps(), 30);
    assert_eq!(fx.client().reserves(), (0, 0));
}

#[test]
fn first_deposit_mints_the_stable_invariant_as_shares() {
    let fx = setup();
    let shares = fx.seed();
    assert_eq!(
        shares,
        compute_d(INITIAL_LIQUIDITY, INITIAL_LIQUIDITY, 100).unwrap()
    );
    assert_eq!(fx.client().total_shares(), shares);
}

#[test]
fn deposit_updates_both_reserves() {
    let fx = setup();
    fx.seed();
    assert_eq!(
        fx.client().reserves(),
        (INITIAL_LIQUIDITY, INITIAL_LIQUIDITY)
    );
}

#[test]
fn proportional_deposit_mints_proportional_shares() {
    let fx = setup();
    let initial = fx.seed();
    let added = fx.client().deposit(
        &fx.other,
        &(INITIAL_LIQUIDITY / 2),
        &(INITIAL_LIQUIDITY / 2),
    );
    assert!((added - initial / 2).abs() <= 1);
}

#[test]
fn imbalanced_deposit_mints_shares_from_invariant_growth() {
    let fx = setup();
    let supply = fx.seed();
    let before_d = fx.client().invariant();
    let (a, b) = fx.client().reserves();
    let next_d = compute_d(a + 3_000_000, b + 1_000_000, 100).unwrap();
    let expected = supply * (next_d - before_d) / before_d;

    let minted = fx.client().deposit(&fx.other, &3_000_000, &1_000_000);

    assert_eq!(minted, expected);
}

#[test]
fn one_sided_liquidity_is_rejected() {
    let fx = setup();
    assert!(fx.client().try_deposit(&fx.provider, &0, &10).is_err());
}

#[test]
fn withdrawal_returns_pro_rata_reserves() {
    let fx = setup();
    let shares = fx.seed();
    let output = fx.client().withdraw(&fx.provider, &(shares / 4));
    assert_eq!(output, (INITIAL_LIQUIDITY / 4, INITIAL_LIQUIDITY / 4));
    assert_eq!(fx.client().shares_of(&fx.provider), shares - shares / 4);
}

#[test]
fn imbalanced_withdrawal_returns_the_same_fraction_of_both_reserves() {
    let fx = setup();
    let supply = fx.seed();
    let amount = 5_000_000;
    let out = quote_amount_out(INITIAL_LIQUIDITY, INITIAL_LIQUIDITY, amount, 100, 30).unwrap();
    fx.client().swap(&fx.trader, &true, &amount);
    let (a, b) = fx.client().reserves();
    let shares = supply / 4;

    let withdrawn = fx.client().withdraw(&fx.provider, &shares);

    assert_eq!(withdrawn.0, a * shares / supply);
    assert_eq!(withdrawn.1, b * shares / supply);
    assert!(a != b && out > 0);
}

#[test]
fn withdrawal_cannot_exceed_owned_shares() {
    let fx = setup();
    fx.seed();
    assert!(fx.client().try_withdraw(&fx.provider, &i128::MAX).is_err());
}

#[test]
fn balanced_pool_quotes_near_one_for_one() {
    let fx = setup();
    fx.seed();
    let out = fx.client().quote(&true, &1_000_000);
    assert!(out < 1_000_000);
    assert!(
        out > 990_000,
        "balanced stable assets should have low slippage: {out}"
    );
}

#[test]
fn interpolation_updates_the_amplification_ramp_over_time() {
    let fx = setup();
    let start = fx.env.ledger().timestamp();
    let end = start + 86_400;
    fx.client().ramp_amp(&fx.admin, &200, &end);
    fx.env.ledger().set_timestamp(start + 43_200);
    assert_eq!(fx.client().current_amp(), 150);
    fx.env.ledger().set_timestamp(end);
    assert_eq!(fx.client().current_amp(), 200);
}
