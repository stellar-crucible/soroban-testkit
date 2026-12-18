//! soroban-testkit-generators + proptest: vault inflation resistance and rounding.

mod common;

use common::{Fixture, ONE};
use proptest::prelude::*;
use soroban_testkit_example_tokenized_vault::{
    convert_to_assets, convert_to_assets_ceil, convert_to_shares, convert_to_shares_ceil,
};
use soroban_testkit_generators::strategies::token_amount;

fn deposit_amount() -> impl Strategy<Value = i128> {
    token_amount().prop_map(|amount| 1 + amount % (10_000 * ONE))
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    #[test]
    fn prop_first_depositor_donation_attack_cannot_extract_profit(
        donation in deposit_amount(),
        victim_deposit in deposit_amount(),
    ) {
        let fx = Fixture::new();
        // Attacker deposits 1 stroop, then donates directly to inflate assets.
        fx.fund(&fx.attacker, 1);
        let attacker_shares = fx.client().deposit(&fx.attacker, &1i128);
        fx.fund(&fx.attacker, donation);
        fx.token_client().transfer(&fx.attacker, &fx.vault, &donation);

        // Victim either gets shares or the deposit is rejected (zero shares).
        fx.fund(&fx.bob, victim_deposit);
        let victim_shares = match fx.client().try_deposit(&fx.bob, &victim_deposit) {
            Ok(Ok(shares)) => shares,
            _ => 0,
        };

        let attacker_assets = fx.client().preview_redeem(&attacker_shares);
        let attacker_spent = 1 + donation;
        prop_assert!(
            attacker_assets <= attacker_spent,
            "attacker spent {attacker_spent} and got {attacker_assets}"
        );

        if victim_shares > 0 {
            let victim_assets = fx.client().preview_redeem(&victim_shares);
            prop_assert!(
                victim_assets <= victim_deposit,
                "virtual offset must not create assets from nothing"
            );
        }
    }

    #[test]
    fn prop_round_trip_never_creates_assets(amount in 1_000i128..=10_000 * ONE) {
        let fx = Fixture::new();
        let shares = fx.deposit_alice(amount);
        let assets = fx.client().redeem(&fx.alice, &shares);
        prop_assert!(assets <= amount);
        prop_assert_eq!(fx.client().total_shares(), 0);
    }

    #[test]
    fn prop_deposit_shares_are_never_more_than_preview(amount in 1_000i128..=10_000 * ONE, yield_amount in 0i128..=10_000 * ONE) {
        let fx = Fixture::new();
        fx.fund_alice(amount);
        fx.client().deposit(&fx.alice, &amount);
        if yield_amount > 0 {
            fx.harvest(yield_amount);
        }
        let preview = fx.client().preview_deposit(&ONE);
        fx.fund_bob(ONE);
        let minted = fx.client().deposit(&fx.bob, &ONE);
        prop_assert_eq!(minted, preview);
        prop_assert!(minted >= 0);
    }

    #[test]
    fn prop_withdraw_rounds_up_shares_and_redeem_rounds_down_assets(
        total_assets in 0i128..=1_000 * ONE,
        total_shares in 0i128..=1_000 * ONE,
        value in 1i128..=100_000i128,
    ) {
        let deposit_shares = convert_to_shares(value, total_assets, total_shares).unwrap();
        let withdraw_shares = convert_to_shares_ceil(value, total_assets, total_shares).unwrap();
        prop_assert!(withdraw_shares >= deposit_shares);
        prop_assert!(withdraw_shares - deposit_shares <= 1);

        let redeem_assets = convert_to_assets(value, total_assets, total_shares).unwrap();
        let mint_assets = convert_to_assets_ceil(value, total_assets, total_shares).unwrap();
        prop_assert!(mint_assets >= redeem_assets);
        prop_assert!(mint_assets - redeem_assets <= 1);
    }

    #[test]
    fn prop_two_depositors_hold_proportional_shares(
        first in deposit_amount(),
        second in deposit_amount(),
    ) {
        let fx = Fixture::new();
        fx.fund_alice(first);
        let first_shares = fx.client().deposit(&fx.alice, &first);
        fx.fund_bob(second);
        let second_shares = fx.client().deposit(&fx.bob, &second);
        prop_assert!(first_shares > 0 && second_shares > 0);
        prop_assert_eq!(fx.client().total_shares(), first_shares + second_shares);
        prop_assert_eq!(fx.client().total_assets(), first + second);
    }

    #[test]
    fn prop_redeem_never_exceeds_vault_assets(shares in 1i128..=10_000 * ONE, yield_amount in 0i128..=1_000 * ONE) {
        let fx = Fixture::new();
        let minted = fx.deposit_alice(10_000 * ONE);
        if yield_amount > 0 {
            fx.harvest(yield_amount);
        }
        let request = shares.min(minted);
        let assets = fx.client().redeem(&fx.alice, &request);
        prop_assert!(assets <= fx.client().total_assets());
        prop_assert!(fx.token_client().balance(&fx.vault) >= 0);
    }

    #[test]
    fn prop_mint_and_deposit_agree_within_one_stroop(amount in 100i128..=100_000i128) {
        let fx = Fixture::new();
        fx.deposit_alice(100_000);
        fx.harvest(5_000);
        let shares = fx.client().preview_deposit(&amount);
        prop_assume!(shares > 0);
        let cost = fx.client().preview_mint(&shares);
        prop_assert!(cost >= amount);
        prop_assert!(cost - amount <= 1);
    }
}
