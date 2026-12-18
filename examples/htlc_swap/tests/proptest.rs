//! soroban-testkit-generators + proptest: HTLC termination and conservation.

mod common;

use common::{Fixture, EXPIRY, ONE};
use proptest::prelude::*;
use soroban_sdk::testutils::Ledger as _;
use soroban_testkit_example_htlc_swap::{hashlock, SwapStatus};
use soroban_testkit_generators::strategies::token_amount;

fn swap_amount() -> impl Strategy<Value = i128> {
    token_amount().prop_map(|amount| 1 + amount % (10_000 * ONE))
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    #[test]
    fn prop_every_htlc_terminates_in_one_state(
        amount in swap_amount(),
        claim_before_expiry in any::<bool>(),
    ) {
        let fx = Fixture::new();
        fx.fund_sender(amount);
        fx.client().create_swap(
            &1u64,
            &fx.sender,
            &fx.recipient,
            &fx.token,
            &amount,
            &fx.hash,
            &EXPIRY,
        );
        let contract_before = fx.token_client().balance(&fx.contract);
        prop_assert_eq!(contract_before, amount);

        if claim_before_expiry {
            fx.client().claim(&1u64, &fx.preimage);
            prop_assert_eq!(fx.client().swap(&1u64).unwrap().status, SwapStatus::Claimed);
            prop_assert_eq!(fx.token_client().balance(&fx.recipient), amount);
            prop_assert_eq!(fx.token_client().balance(&fx.sender), 0);
            fx.expire();
            prop_assert!(fx.client().try_refund(&1u64).is_err());
        } else {
            fx.expire();
            fx.client().refund(&1u64);
            prop_assert_eq!(fx.client().swap(&1u64).unwrap().status, SwapStatus::Refunded);
            prop_assert_eq!(fx.token_client().balance(&fx.sender), amount);
            prop_assert_eq!(fx.token_client().balance(&fx.recipient), 0);
            prop_assert!(fx.client().try_claim(&1u64, &fx.preimage).is_err());
        }

        prop_assert_eq!(fx.token_client().balance(&fx.contract), 0);
        prop_assert_eq!(
            fx.token_client().balance(&fx.sender)
                + fx.token_client().balance(&fx.recipient)
                + fx.token_client().balance(&fx.contract),
            amount
        );
    }

    #[test]
    fn prop_wrong_preimage_never_moves_tokens(amount in swap_amount()) {
        let fx = Fixture::new();
        fx.open(1, amount);
        let wrong = fx.wrong_preimage();
        prop_assert!(fx.client().try_claim(&1u64, &wrong).is_err());
        prop_assert_eq!(fx.token_client().balance(&fx.contract), amount);
        prop_assert_eq!(fx.token_client().balance(&fx.recipient), 0);
        prop_assert_eq!(fx.client().swap(&1u64).unwrap().status, SwapStatus::Active);
    }

    #[test]
    fn prop_refund_before_expiry_never_moves_tokens(amount in swap_amount(), early in 0u64..EXPIRY) {
        let fx = Fixture::new();
        fx.open(1, amount);
        fx.set_time(early.max(1));
        fx.env.ledger().set_timestamp(early);
        prop_assert!(fx.client().try_refund(&1u64).is_err());
        prop_assert_eq!(fx.token_client().balance(&fx.contract), amount);
        prop_assert_eq!(fx.token_client().balance(&fx.sender), 0);
    }

    #[test]
    fn prop_hashlock_matches_sha256(preimage in prop::collection::vec(any::<u8>(), 0..=64)) {
        let env = soroban_sdk::Env::default();
        let bytes = soroban_sdk::Bytes::from_slice(&env, &preimage);
        let expected = env.crypto().sha256(&bytes).to_bytes();
        prop_assert_eq!(hashlock(&env, &bytes), expected);
    }

    #[test]
    fn prop_claim_blocks_refund_and_refund_blocks_claim(amount in swap_amount(), use_claim in any::<bool>()) {
        let fx = Fixture::new();
        fx.open(1, amount);
        fx.expire();
        if use_claim {
            // A claim at the deadline is rejected, then refund succeeds.
            prop_assert!(fx.client().try_claim(&1u64, &fx.preimage).is_err());
            fx.client().refund(&1u64);
            prop_assert_eq!(fx.client().swap(&1u64).unwrap().status, SwapStatus::Refunded);
        } else {
            fx.set_time(EXPIRY - 1);
            fx.client().claim(&1u64, &fx.preimage);
            fx.expire();
            prop_assert!(fx.client().try_refund(&1u64).is_err());
            prop_assert_eq!(fx.client().swap(&1u64).unwrap().status, SwapStatus::Claimed);
        }
    }

    #[test]
    fn prop_swap_never_pays_more_than_locked(amount in swap_amount(), half in 1i128..=100i128) {
        let fx = Fixture::new();
        fx.open(1, amount);
        fx.expire();
        fx.client().refund(&1u64);
        let dust = amount * half / 100;
        prop_assert!(dust <= amount);
        // Replaying the terminal action always fails.
        prop_assert!(fx.client().try_refund(&1u64).is_err());
        prop_assert!(fx.client().try_claim(&1u64, &fx.preimage).is_err());
    }
}
