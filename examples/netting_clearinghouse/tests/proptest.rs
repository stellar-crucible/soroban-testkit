mod common;
use common::*;
use proptest::prelude::*;
use soroban_sdk::testutils::Address as _;
use soroban_sdk::vec;
use soroban_testkit_generators::strategies::token_amount;

fn amount() -> impl Strategy<Value = i128> {
    (1i128..=1000i128).prop_map(|x| x * ONE)
}
fn small_amount() -> impl Strategy<Value = i128> {
    (1i128..=200i128).prop_map(|x| x * ONE)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    #[test]
    fn prop_net_positions_sum_to_zero_for_any_obligation_set(
        a_to_b in amount(),
        b_to_c in amount(),
        c_to_a in amount(),
        b_to_a in 0i128..=500i128,
    ) {
        let b_to_a = b_to_a * ONE;
        let fx = NettingFixture::new();
        fx.client().submit_obligation(&fx.a, &fx.b, &fx.token, &a_to_b);
        fx.client().submit_obligation(&fx.b, &fx.c, &fx.token, &b_to_c);
        fx.client().submit_obligation(&fx.c, &fx.a, &fx.token, &c_to_a);
        if b_to_a > 0 {
            fx.client().submit_obligation(&fx.b, &fx.a, &fx.token, &b_to_a);
        }
        let na = fx.client().net_position(&fx.a, &fx.token);
        let nb = fx.client().net_position(&fx.b, &fx.token);
        let nc = fx.client().net_position(&fx.c, &fx.token);
        prop_assert_eq!(na + nb + nc, 0, "nets must sum to zero");
    }

    #[test]
    fn prop_settlement_conserves_tokens_and_matches_nets(
        a_to_b in amount(),
        b_to_a in amount(),
    ) {
        let fx = NettingFixture::new();
        fx.client().submit_obligation(&fx.a, &fx.b, &fx.token, &a_to_b);
        fx.client().submit_obligation(&fx.b, &fx.a, &fx.token, &b_to_a);
        let na = fx.client().net_position(&fx.a, &fx.token);
        let nb = fx.client().net_position(&fx.b, &fx.token);
        prop_assert_eq!(na + nb, 0);
        let a0 = fx.bal(&fx.a);
        let b0 = fx.bal(&fx.b);
        let total_before = a0 + b0 + fx.bal(&fx.id);
        let participants = vec![&fx.env, fx.a.clone(), fx.b.clone()];
        fx.client().settle(&fx.token, &participants);
        let a1 = fx.bal(&fx.a);
        let b1 = fx.bal(&fx.b);
        // conservation
        prop_assert_eq!(total_before, a1 + b1 + fx.bal(&fx.id));
        // net applied
        prop_assert_eq!(a1, a0 + na); // na is negative if a pays
        prop_assert_eq!(b1, b0 + nb);
        // no tokens left in clearinghouse
        prop_assert_eq!(fx.bal(&fx.id), 0);
    }

    #[test]
    fn prop_four_party_net_credits_equal_net_debits_and_conserve_tokens(
        a_to_b in small_amount(),
        b_to_c in small_amount(),
        c_to_d in small_amount(),
        d_to_a in small_amount(),
        b_to_d in small_amount(),
    ) {
        let fx = NettingFixture::new();
        let d = soroban_sdk::Address::generate(&fx.env);
        soroban_sdk::token::StellarAssetClient::new(&fx.env, &fx.token).mint(&d, &(1_000 * ONE));
        fx.client().submit_obligation(&fx.a, &fx.b, &fx.token, &a_to_b);
        fx.client().submit_obligation(&fx.b, &fx.c, &fx.token, &b_to_c);
        fx.client().submit_obligation(&fx.c, &d, &fx.token, &c_to_d);
        fx.client().submit_obligation(&d, &fx.a, &fx.token, &d_to_a);
        fx.client().submit_obligation(&fx.b, &d, &fx.token, &b_to_d);

        let participants = vec![&fx.env, fx.a.clone(), fx.b.clone(), fx.c.clone(), d.clone()];
        let mut credits: i128 = 0;
        let mut debits: i128 = 0;
        for p in [&fx.a, &fx.b, &fx.c, &d] {
            let net = fx.client().net_position(p, &fx.token);
            if net > 0 {
                credits += net;
            } else {
                debits -= net;
            }
        }
        prop_assert_eq!(credits, debits, "sum of net credits must equal sum of net debits");

        let before: i128 = [&fx.a, &fx.b, &fx.c, &d, &fx.id]
            .into_iter()
            .map(|who| fx.bal(who))
            .sum();
        let na = fx.client().net_position(&fx.a, &fx.token);
        let nb = fx.client().net_position(&fx.b, &fx.token);
        let nc = fx.client().net_position(&fx.c, &fx.token);
        let nd = fx.client().net_position(&d, &fx.token);
        let a0 = fx.bal(&fx.a);
        let b0 = fx.bal(&fx.b);
        let c0 = fx.bal(&fx.c);
        let d0 = fx.bal(&d);
        fx.client().settle(&fx.token, &participants);
        prop_assert_eq!(fx.bal(&fx.a), a0 + na);
        prop_assert_eq!(fx.bal(&fx.b), b0 + nb);
        prop_assert_eq!(fx.bal(&fx.c), c0 + nc);
        prop_assert_eq!(fx.bal(&d), d0 + nd);
        prop_assert_eq!(fx.bal(&fx.id), 0);
        let after: i128 = [&fx.a, &fx.b, &fx.c, &d, &fx.id]
            .into_iter()
            .map(|who| fx.bal(who))
            .sum();
        prop_assert_eq!(before, after, "exact token conservation");
    }

    #[test]
    fn prop_generated_amounts_round_trip_through_settlement(
        amount in token_amount().prop_map(|x| (x % (500 * ONE)) + 1),
    ) {
        let fx = NettingFixture::new();
        fx.client().submit_obligation(&fx.a, &fx.b, &fx.token, &amount);
        let na = fx.client().net_position(&fx.a, &fx.token);
        let nb = fx.client().net_position(&fx.b, &fx.token);
        prop_assert_eq!(na, -amount);
        prop_assert_eq!(nb, amount);
        prop_assert_eq!(na + nb, 0);
        let a0 = fx.bal(&fx.a);
        let b0 = fx.bal(&fx.b);
        let participants = vec![&fx.env, fx.a.clone(), fx.b.clone()];
        fx.client().settle(&fx.token, &participants);
        prop_assert_eq!(fx.bal(&fx.a), a0 - amount);
        prop_assert_eq!(fx.bal(&fx.b), b0 + amount);
        prop_assert_eq!(fx.bal(&fx.id), 0);
    }

    #[test]
    fn prop_multilateral_settlement_conserves_exactly(
        x in 1i128..=500i128,
        y in 1i128..=500i128,
        z in 1i128..=500i128,
    ) {
        let (x,y,z) = (x*ONE, y*ONE, z*ONE);
        let fx = NettingFixture::new();
        // A owes B x, B owes C y, C owes A z
        fx.client().submit_obligation(&fx.a, &fx.b, &fx.token, &x);
        fx.client().submit_obligation(&fx.b, &fx.c, &fx.token, &y);
        fx.client().submit_obligation(&fx.c, &fx.a, &fx.token, &z);
        let na = fx.client().net_position(&fx.a, &fx.token); // -x + z
        let nb = fx.client().net_position(&fx.b, &fx.token); // +x - y
        let nc = fx.client().net_position(&fx.c, &fx.token); // +y - z
        prop_assert_eq!(na + nb + nc, 0);
        prop_assert_eq!(na, -x + z);
        prop_assert_eq!(nb, x - y);
        prop_assert_eq!(nc, y - z);
        let a0 = fx.bal(&fx.a);
        let b0 = fx.bal(&fx.b);
        let c0 = fx.bal(&fx.c);
        let participants = vec![&fx.env, fx.a.clone(), fx.b.clone(), fx.c.clone()];
        fx.client().settle(&fx.token, &participants);
        prop_assert_eq!(fx.bal(&fx.a), a0 + na);
        prop_assert_eq!(fx.bal(&fx.b), b0 + nb);
        prop_assert_eq!(fx.bal(&fx.c), c0 + nc);
        prop_assert_eq!(fx.bal(&fx.id), 0);
        prop_assert_eq!(a0+b0+c0, fx.bal(&fx.a)+fx.bal(&fx.b)+fx.bal(&fx.c));
    }
}
