mod common;

use common::setup;
use proptest::prelude::*;
use soroban_sdk::testutils::Ledger as _;
use soroban_testkit_generators::strategies::account_address;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]

    #[test]
    fn winner_strictly_minimizes_verified_revealed_bid_price(
        bid_a in 1i128..10_000,
        bid_b in 1i128..10_000,
        bid_c in 1i128..10_000,
    ) {
        let fx = setup();
        fx.create_default_rfp(1);
        fx.commit(&fx.vendor_a, 1, bid_a, 1);
        fx.commit(&fx.vendor_b, 1, bid_b, 2);
        fx.commit(&fx.vendor_c, 1, bid_c, 3);

        fx.env.ledger().set_sequence_number(25);
        fx.client().reveal_bid(&fx.vendor_a, &1, &bid_a, &fx.salt(1));
        fx.client().reveal_bid(&fx.vendor_b, &1, &bid_b, &fx.salt(2));
        fx.client().reveal_bid(&fx.vendor_c, &1, &bid_c, &fx.salt(3));

        fx.env.ledger().set_sequence_number(41);
        fx.client().finalize_auction(&1);

        let rfp = fx.client().get_rfp(&1).unwrap();
        let min_bid = bid_a.min(bid_b).min(bid_c);
        prop_assert_eq!(rfp.winning_bid, min_bid);
    }

    #[test]
    fn unrevealed_lower_commits_never_win_over_revealed_bids(
        unrevealed_low in 1i128..5_000,
        revealed_high in 5_001i128..10_000,
    ) {
        let fx = setup();
        fx.create_default_rfp(1);
        fx.commit(&fx.vendor_a, 1, unrevealed_low, 1);
        fx.commit(&fx.vendor_b, 1, revealed_high, 2);

        fx.env.ledger().set_sequence_number(25);
        fx.client().reveal_bid(&fx.vendor_b, &1, &revealed_high, &fx.salt(2));

        fx.env.ledger().set_sequence_number(41);
        fx.client().finalize_auction(&1);

        let rfp = fx.client().get_rfp(&1).unwrap();
        prop_assert_eq!(rfp.winner, Some(fx.vendor_b.clone()));
        prop_assert_eq!(rfp.winning_bid, revealed_high);
    }

    #[test]
    fn tampered_bid_or_salt_always_fails_reveal(
        committed in 1i128..10_000,
        tampered in 1i128..10_000,
    ) {
        prop_assume!(committed != tampered);
        let fx = setup();
        fx.create_default_rfp(1);
        fx.commit(&fx.vendor_a, 1, committed, 7);
        fx.env.ledger().set_sequence_number(25);
        prop_assert!(fx.client().try_reveal_bid(&fx.vendor_a, &1, &tampered, &fx.salt(7)).is_err());
        prop_assert!(fx.client().try_reveal_bid(&fx.vendor_a, &1, &committed, &fx.salt(8)).is_err());
    }

    #[test]
    fn milestone_payouts_and_bond_refunds_drain_escrow_to_zero(
        bid_a in 100i128..10_000,
        bid_b in 100i128..10_000,
    ) {
        let fx = setup();
        fx.create_default_rfp(1);
        fx.commit(&fx.vendor_a, 1, bid_a, 1);
        fx.commit(&fx.vendor_b, 1, bid_b, 2);

        fx.env.ledger().set_sequence_number(25);
        fx.client().reveal_bid(&fx.vendor_a, &1, &bid_a, &fx.salt(1));
        fx.client().reveal_bid(&fx.vendor_b, &1, &bid_b, &fx.salt(2));

        fx.env.ledger().set_sequence_number(41);
        fx.client().finalize_auction(&1);

        fx.client().release_milestone(&fx.buyer, &1);
        fx.client().release_milestone(&fx.buyer, &1);

        let rfp = fx.client().get_rfp(&1).unwrap();
        let loser = if rfp.winner == Some(fx.vendor_a.clone()) {
            fx.vendor_b.clone()
        } else {
            fx.vendor_a.clone()
        };
        fx.client().refund_bond(&loser, &1);
        prop_assert_eq!(fx.token().balance(&fx.id), 0);
    }

    #[test]
    fn bids_above_max_budget_are_always_rejected_on_reveal(excess in 1i128..10_000) {
        let fx = setup();
        fx.create_default_rfp(1);
        let over_budget = 10_000 + excess;
        fx.commit(&fx.vendor_a, 1, over_budget, 1);
        fx.env.ledger().set_sequence_number(25);
        prop_assert!(fx.client().try_reveal_bid(&fx.vendor_a, &1, &over_budget, &fx.salt(1)).is_err());
    }

    #[test]
    fn generated_outsiders_cannot_reveal_or_refund_without_commit(outsider in account_address()) {
        let fx = setup();
        let outsider = outsider.to_address(&fx.env);
        prop_assume!(outsider != fx.vendor_a && outsider != fx.buyer);
        fx.create_default_rfp(1);
        fx.env.ledger().set_sequence_number(25);
        prop_assert!(fx.client().try_reveal_bid(&outsider, &1, &500, &fx.salt(1)).is_err());
        fx.env.ledger().set_sequence_number(41);
        fx.client().finalize_auction(&1);
        prop_assert!(fx.client().try_refund_bond(&outsider, &1).is_err());
    }

    #[test]
    fn double_bond_refund_is_always_rejected(bid_a in 100i128..10_000) {
        let fx = setup();
        fx.create_default_rfp(1);
        fx.commit(&fx.vendor_a, 1, bid_a, 1);
        fx.env.ledger().set_sequence_number(41);
        fx.client().finalize_auction(&1);
        fx.client().refund_bond(&fx.vendor_a, &1);
        prop_assert!(fx.client().try_refund_bond(&fx.vendor_a, &1).is_err());
    }

    #[test]
    fn buyer_cannot_commit_bid_on_own_rfp(bid in 100i128..10_000) {
        let fx = setup();
        fx.create_default_rfp(1);
        let hash = fx
            .client()
            .compute_commitment(&fx.buyer, &1, &bid, &fx.salt(5));
        prop_assert!(fx.client().try_commit_bid(&fx.buyer, &1, &hash).is_err());
    }

    #[test]
    fn duplicate_commit_from_same_vendor_is_rejected(bid in 100i128..10_000) {
        let fx = setup();
        fx.create_default_rfp(1);
        fx.commit(&fx.vendor_a, 1, bid, 1);
        let hash = fx
            .client()
            .compute_commitment(&fx.vendor_a, &1, &bid, &fx.salt(2));
        prop_assert!(fx.client().try_commit_bid(&fx.vendor_a, &1, &hash).is_err());
    }
}
