mod common;

use common::*;
use proptest::prelude::*;
use soroban_testkit_example_validator_delegation::amount_for_shares;

fn amount() -> impl Strategy<Value = i128> {
    (1i128..=100_000i128).prop_map(|x| x * ONE)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    #[test]
    fn prop_shares_conversion_round_trips_without_creating_value(
        deposit in amount(),
    ) {
        let fx = DelegationFixture::new();
        fx.client().stake(&fx.alice, &deposit);
        let pool = fx.client().pool();
        let shares = fx.client().delegation(&fx.alice).shares;
        let back = amount_for_shares(shares, pool.total_staked, pool.total_shares).unwrap();
        prop_assert!(back <= deposit);
        // For first deposit 1:1.
        prop_assert_eq!(back, deposit);
    }

    #[test]
    fn prop_slash_haircuts_all_delegators_proportionally_no_insolvency(
        alice_stake in amount(),
        bob_stake in amount(),
        slash_bps in 0u32..=10_000u32,
    ) {
        let fx = DelegationFixture::new();
        fx.client().stake(&fx.alice, &alice_stake);
        fx.client().stake(&fx.bob, &bob_stake);
        let total_before = fx.client().pool().total_staked;
        let alice_before = fx.client().delegator_balance(&fx.alice);
        let bob_before = fx.client().delegator_balance(&fx.bob);

        fx.client().slash(&slash_bps);
        let pool = fx.client().pool();
        let alice_after = fx.client().delegator_balance(&fx.alice);
        let bob_after = fx.client().delegator_balance(&fx.bob);

        // No negative balances.
        prop_assert!(pool.total_staked >= 0);
        prop_assert!(alice_after >= 0);
        prop_assert!(bob_after >= 0);
        // Total reduced by slash (integer rounding may leave dust).
        let expected_slash = total_before * (slash_bps as i128) / 10_000;
        prop_assert_eq!(pool.total_staked, total_before - expected_slash);
        // Sum of balances equals total_staked (within rounding dust of shares conversion).
        let sum = alice_after + bob_after;
        prop_assert!(sum <= pool.total_staked);
        prop_assert!(pool.total_staked - sum <= 2); // at most 2 stroops dust from integer division
        // Proportionality: each lost same bps (within rounding).
        if alice_before > 0 {
            let alice_loss = alice_before - alice_after;
            let expected = alice_before * (slash_bps as i128) / 10_000;
            prop_assert!((alice_loss - expected).abs() <= 1);
        }
        if bob_before > 0 {
            let bob_loss = bob_before - bob_after;
            let expected = bob_before * (slash_bps as i128) / 10_000;
            prop_assert!((bob_loss - expected).abs() <= 1);
        }
        // Never insolvent: contract balance covers staked + commission.
        let bal = fx.balance(&fx.id);
        prop_assert!(bal >= pool.total_staked + pool.total_commission);
    }

    #[test]
    fn prop_rewards_increase_share_value_and_commission_conserved(
        stake in amount(),
        reward in 1i128..=50_000i128,
    ) {
        let reward = reward * ONE;
        let fx = DelegationFixture::new();
        fx.client().stake(&fx.alice, &stake);
        let before = fx.client().delegator_balance(&fx.alice);
        fx.client().report_reward(&reward);
        let after = fx.client().delegator_balance(&fx.alice);
        let pool = fx.client().pool();
        let commission = reward * (COMMISSION_BPS as i128) / 10_000;
        let delegator_reward = reward - commission;
        prop_assert_eq!(pool.total_commission, commission);
        prop_assert_eq!(after, before + delegator_reward);
        // Contract holds staked + commission.
        prop_assert_eq!(fx.balance(&fx.id), pool.total_staked + pool.total_commission);
    }

    #[test]
    fn prop_unbond_claim_returns_snapshot_amount(
        stake in amount(),
        unbond_shares_pct in 1i128..=100i128,
    ) {
        let fx = DelegationFixture::new();
        fx.client().stake(&fx.alice, &stake);
        let shares = fx.client().delegation(&fx.alice).shares;
        let to_unbond = (shares * unbond_shares_pct / 100).max(1).min(shares);
        let expected = amount_for_shares(to_unbond, fx.client().pool().total_staked, fx.client().pool().total_shares).unwrap();
        fx.client().request_unbond(&fx.alice, &to_unbond);
        fx.advance(UNBOND_DELAY);
        let before = fx.balance(&fx.alice);
        let paid = fx.client().claim_unbond(&fx.alice);
        prop_assert_eq!(paid, expected);
        prop_assert_eq!(fx.balance(&fx.alice), before + paid);
        // Remaining shares still solvent.
        let remaining = fx.client().delegator_balance(&fx.alice);
        prop_assert!(remaining >= 0);
        let pool = fx.client().pool();
        prop_assert!(fx.balance(&fx.id) >= pool.total_staked + pool.total_commission);
    }
}
