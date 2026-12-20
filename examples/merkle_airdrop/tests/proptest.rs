//! Airdrop invariants under randomized inputs, generated with
//! `soroban-testkit-generators` and `proptest`. The central properties: no
//! recipient can claim twice, and after clawback the claimed plus clawed-back
//! tokens equal the funded pool.

mod common;

use common::*;
use proptest::prelude::*;
use soroban_sdk::BytesN;
use soroban_testkit_example_merkle_airdrop::AirdropError;
use soroban_testkit_generators::byte_array_32;
use soroban_testkit_generators::strategies::token_amount;

/// One to five recipient allocations, each between one stroop and 1,000 units.
fn amounts() -> impl Strategy<Value = std::vec::Vec<i128>> {
    prop::collection::vec(
        token_amount().prop_map(|amount| 1 + amount % (1_000 * ONE)),
        1..=5,
    )
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(16))]

    /// No recipient can claim twice: repeated claim attempts for a leaf return
    /// `AlreadyClaimed`, the bitmap bit stays set, and the lifetime total
    /// counts each claimed allocation exactly once.
    #[test]
    fn prop_no_recipient_can_claim_twice(
        amounts in amounts(),
        attempts in prop::collection::vec(0usize..=4, 1..=10),
    ) {
        let airdrop = Airdrop::with_amounts(&amounts);
        let len = amounts.len();
        let mut claimed = std::vec![false; len];
        let mut expected_total = 0i128;

        for attempt in attempts {
            let index = attempt % len;
            let result = airdrop.contract().try_claim(
                &airdrop.recipients[index],
                &(index as u32),
                &airdrop.amounts[index],
                &airdrop.proofs[index],
            );

            if claimed[index] {
                prop_assert_eq!(result.unwrap_err().unwrap(), AirdropError::AlreadyClaimed);
            } else {
                prop_assert_eq!(result.unwrap().unwrap(), airdrop.amounts[index]);
                claimed[index] = true;
                expected_total += airdrop.amounts[index];
            }

            prop_assert_eq!(airdrop.contract().total_claimed(), expected_total);
            for (leaf, was_claimed) in claimed.iter().enumerate() {
                prop_assert_eq!(airdrop.contract().is_claimed(&(leaf as u32)), *was_claimed);
                let expected_balance = if *was_claimed {
                    airdrop.amounts[leaf]
                } else {
                    0
                };
                prop_assert_eq!(airdrop.balance(&airdrop.recipients[leaf]), expected_balance);
            }
            prop_assert_eq!(
                airdrop.balance(&airdrop.contract_id),
                airdrop.total_allocation - expected_total
            );
        }
    }

    /// Whatever subset of recipients claims, after the deadline the admin
    /// claws back exactly the unclaimed remainder, and total claimed plus
    /// total clawed back equal the funded pool.
    #[test]
    fn prop_claimed_plus_clawed_back_equals_the_funded_pool(
        amounts in amounts(),
        claims in prop::collection::vec(any::<bool>(), 1..=5),
    ) {
        let mut airdrop = Airdrop::with_amounts(&amounts);
        let len = amounts.len();
        let mut total_claimed = 0i128;

        for (index, amount) in amounts.iter().enumerate() {
            if claims.get(index).copied().unwrap_or(false) {
                airdrop.claim(index);
                total_claimed += *amount;
            }
        }
        prop_assert_eq!(airdrop.contract().total_claimed(), total_claimed);

        airdrop.expire_claims();
        let clawed_back = airdrop.contract().clawback(&airdrop.admin);

        prop_assert_eq!(clawed_back, airdrop.total_allocation - total_claimed);
        prop_assert_eq!(
            airdrop.contract().total_claimed() + airdrop.contract().total_clawed_back(),
            airdrop.total_allocation
        );
        prop_assert_eq!(airdrop.contract().total_clawed_back(), clawed_back);
        prop_assert_eq!(total_claimed + clawed_back, airdrop.total_allocation);
        prop_assert_eq!(airdrop.balance(&airdrop.contract_id), 0);

        let mut recipient_gains = 0i128;
        for index in 0..len {
            let gain = airdrop.balance(&airdrop.recipients[index]);
            if claims.get(index).copied().unwrap_or(false) {
                prop_assert_eq!(gain, amounts[index]);
            } else {
                prop_assert_eq!(gain, 0);
            }
            recipient_gains += gain;
        }
        prop_assert_eq!(recipient_gains, total_claimed);
        prop_assert_eq!(airdrop.balance(&airdrop.admin), FUNDING + clawed_back);
        prop_assert_eq!(recipient_gains + clawed_back, airdrop.total_allocation);
    }

    /// A proof extended with a forged sibling is rejected, leaves the bitmap
    /// untouched, and moves no tokens.
    #[test]
    fn prop_forged_proof_is_rejected(
        amounts in amounts(),
        forged in byte_array_32(),
    ) {
        let airdrop = Airdrop::with_amounts(&amounts);
        let env = airdrop.ctx.env.clone();
        let mut proof = airdrop.proofs[0].clone();
        proof.push_back(BytesN::from_array(&env, &forged));

        let result = airdrop.contract().try_claim(
            &airdrop.recipients[0],
            &0u32,
            &airdrop.amounts[0],
            &proof,
        );

        prop_assert_eq!(result.unwrap_err().unwrap(), AirdropError::InvalidProof);
        prop_assert!(!airdrop.contract().is_claimed(&0));
        prop_assert_eq!(airdrop.contract().total_claimed(), 0);
        prop_assert_eq!(airdrop.balance(&airdrop.recipients[0]), 0);
        prop_assert_eq!(
            airdrop.balance(&airdrop.contract_id),
            airdrop.total_allocation
        );
    }

    /// A proof only verifies for the exact committed amount: any other amount
    /// computes a different leaf and is rejected.
    #[test]
    fn prop_wrong_amount_is_rejected(
        amounts in amounts(),
        delta in 1i128..=1_000_000i128,
    ) {
        let airdrop = Airdrop::with_amounts(&amounts);
        let wrong_amount = airdrop.amounts[0] + delta;

        let result = airdrop.contract().try_claim(
            &airdrop.recipients[0],
            &0u32,
            &wrong_amount,
            &airdrop.proofs[0],
        );

        prop_assert_eq!(result.unwrap_err().unwrap(), AirdropError::InvalidProof);
        prop_assert!(!airdrop.contract().is_claimed(&0));
        prop_assert_eq!(airdrop.contract().total_claimed(), 0);
        prop_assert_eq!(airdrop.balance(&airdrop.recipients[0]), 0);
    }

    /// Clawback is refused up to and including the deadline, and succeeds at
    /// any timestamp after it.
    #[test]
    fn prop_clawback_only_after_the_deadline(
        amounts in amounts(),
        elapsed in 0u64..=CLAIM_WINDOW * 2,
    ) {
        let mut airdrop = Airdrop::with_amounts(&amounts);
        airdrop.advance_time(elapsed);
        let deadline = airdrop.deadline;
        let now = airdrop.now();

        let result = airdrop.contract().try_clawback(&airdrop.admin);

        if now <= deadline {
            prop_assert_eq!(result.unwrap_err().unwrap(), AirdropError::ClaimPeriodActive);
            prop_assert!(!airdrop.contract().clawed_back());
            prop_assert_eq!(
                airdrop.balance(&airdrop.contract_id),
                airdrop.total_allocation
            );
        } else {
            let clawed_back = result.unwrap().unwrap();
            prop_assert_eq!(clawed_back, airdrop.total_allocation);
            prop_assert!(airdrop.contract().clawed_back());
            prop_assert_eq!(airdrop.balance(&airdrop.admin), FUNDING + clawed_back);
            prop_assert_eq!(airdrop.balance(&airdrop.contract_id), 0);
        }
    }
}
