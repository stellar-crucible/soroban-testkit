//! Airdrop lifecycle driven through `soroban-testkit-fixtures`: Merkle proof
//! verification, packed claim bitmaps, deadline expiry, and admin clawback.

mod common;

use common::*;
use soroban_sdk::{BytesN, Vec as SorobanVec};
use soroban_testkit_example_merkle_airdrop::{AirdropConfig, AirdropError};

#[test]
fn initialize_records_config_and_funds_the_pool() {
    let airdrop = Airdrop::new();

    let config = airdrop.contract().config();
    assert_eq!(config.admin, airdrop.admin);
    assert_eq!(config.token, airdrop.token);
    assert_eq!(config.root, airdrop.root);
    assert_eq!(config.total_allocation, airdrop.total_allocation);
    assert_eq!(config.claim_deadline, airdrop.deadline);
    assert_eq!(config.ttl_threshold, TTL_THRESHOLD);
    assert_eq!(config.ttl_extend_to, TTL_EXTEND_TO);
    assert_eq!(
        airdrop.balance(&airdrop.contract_id),
        airdrop.total_allocation
    );
    assert_eq!(airdrop.balance(&airdrop.admin), FUNDING);
    assert_eq!(airdrop.contract().total_claimed(), 0);
    assert_eq!(airdrop.contract().total_clawed_back(), 0);
    assert!(!airdrop.contract().clawed_back());
    assert_eq!(airdrop.contract().remaining(), airdrop.total_allocation);
}

#[test]
fn initialize_twice_is_rejected() {
    let airdrop = Airdrop::new();

    let err = airdrop.contract().try_initialize(&airdrop.config);

    assert_eq!(err.unwrap_err().unwrap(), AirdropError::AlreadyInitialized);
    assert_eq!(
        airdrop.balance(&airdrop.contract_id),
        airdrop.total_allocation
    );
}

#[test]
fn initialize_rejects_invalid_parameters() {
    let airdrop = Airdrop::deployed(&[1_000 * ONE]);
    let base = airdrop.config.clone();

    let invalid = [
        AirdropConfig {
            total_allocation: 0,
            ..base.clone()
        },
        AirdropConfig {
            total_allocation: -ONE,
            ..base.clone()
        },
        AirdropConfig {
            claim_deadline: 0,
            ..base.clone()
        },
        AirdropConfig {
            ttl_threshold: 0,
            ..base.clone()
        },
        AirdropConfig {
            ttl_extend_to: TTL_THRESHOLD - 1,
            ..base.clone()
        },
    ];
    for config in invalid {
        let err = airdrop.contract().try_initialize(&config);
        assert_eq!(err.unwrap_err().unwrap(), AirdropError::InvalidParameter);
    }
    assert_eq!(
        airdrop.contract().try_config().unwrap_err().unwrap(),
        AirdropError::NotInitialized
    );
    assert_eq!(airdrop.balance(&airdrop.contract_id), 0);
}

#[test]
fn claim_rejects_an_uninitialized_contract() {
    let airdrop = Airdrop::deployed(&[1_000 * ONE]);

    let err = airdrop.contract().try_claim(
        &airdrop.recipients[0],
        &0,
        &airdrop.amounts[0],
        &airdrop.proofs[0],
    );

    assert_eq!(err.unwrap_err().unwrap(), AirdropError::NotInitialized);
}

#[test]
fn a_valid_claim_marks_the_bitmap_and_pays_the_recipient() {
    let airdrop = Airdrop::new();
    let amount = airdrop.amounts[0];

    let paid = airdrop.claim(0);

    assert_eq!(paid, amount);
    assert_eq!(airdrop.balance(&airdrop.recipients[0]), amount);
    assert_eq!(
        airdrop.balance(&airdrop.contract_id),
        airdrop.total_allocation - amount
    );
    assert!(airdrop.contract().is_claimed(&0));
    assert!(!airdrop.contract().is_claimed(&1));
    assert_eq!(airdrop.contract().bitmap_word(&0), 1);
    assert_eq!(airdrop.contract().total_claimed(), amount);
    assert_eq!(
        airdrop.contract().remaining(),
        airdrop.total_allocation - amount
    );
}

#[test]
fn claiming_the_same_index_twice_is_rejected() {
    let airdrop = Airdrop::new();
    let amount = airdrop.claim(0);

    let err = airdrop.contract().try_claim(
        &airdrop.recipients[0],
        &0,
        &airdrop.amounts[0],
        &airdrop.proofs[0],
    );

    assert_eq!(err.unwrap_err().unwrap(), AirdropError::AlreadyClaimed);
    assert_eq!(airdrop.balance(&airdrop.recipients[0]), amount);
    assert_eq!(airdrop.contract().total_claimed(), amount);
    assert_eq!(airdrop.contract().bitmap_word(&0), 1);
}

#[test]
fn two_recipients_in_the_same_bitmap_word_claim_independently() {
    let airdrop = Airdrop::new();

    let first = airdrop.claim(0);
    let second = airdrop.claim(1);

    assert_eq!(first + second, 3_500 * ONE);
    assert_eq!(airdrop.contract().bitmap_word(&0), 0b11);
    assert!(airdrop.contract().is_claimed(&0));
    assert!(airdrop.contract().is_claimed(&1));
    assert!(!airdrop.contract().is_claimed(&2));
    assert_eq!(airdrop.contract().total_claimed(), 3_500 * ONE);
    assert_eq!(
        airdrop.balance(&airdrop.contract_id),
        airdrop.total_allocation - 3_500 * ONE
    );
}

#[test]
fn a_second_bitmap_word_tracks_recipients_beyond_index_31() {
    let amounts = std::vec![1_000 * ONE; 33];
    let airdrop = Airdrop::with_amounts(&amounts);

    assert_eq!(airdrop.claim(0), 1_000 * ONE);
    assert_eq!(airdrop.claim(32), 1_000 * ONE);

    assert_eq!(airdrop.contract().bitmap_word(&0), 1);
    assert_eq!(airdrop.contract().bitmap_word(&1), 1);
    assert!(airdrop.contract().is_claimed(&0));
    assert!(airdrop.contract().is_claimed(&32));
    assert!(!airdrop.contract().is_claimed(&31));
    assert_eq!(airdrop.contract().total_claimed(), 2_000 * ONE);
}

#[test]
fn claiming_with_a_wrong_amount_is_rejected() {
    let airdrop = Airdrop::new();

    let err = airdrop.contract().try_claim(
        &airdrop.recipients[0],
        &0,
        &(airdrop.amounts[0] + 1),
        &airdrop.proofs[0],
    );

    assert_eq!(err.unwrap_err().unwrap(), AirdropError::InvalidProof);
    assert!(!airdrop.contract().is_claimed(&0));
    assert_eq!(airdrop.contract().total_claimed(), 0);
    assert_eq!(airdrop.balance(&airdrop.recipients[0]), 0);
}

#[test]
fn claiming_for_another_recipient_is_rejected() {
    let airdrop = Airdrop::new();

    let err = airdrop.contract().try_claim(
        &airdrop.outsider,
        &0,
        &airdrop.amounts[0],
        &airdrop.proofs[0],
    );

    assert_eq!(err.unwrap_err().unwrap(), AirdropError::InvalidProof);
    assert_eq!(airdrop.balance(&airdrop.outsider), 0);
    assert!(!airdrop.contract().is_claimed(&0));
}

#[test]
fn a_forged_proof_is_rejected() {
    let airdrop = Airdrop::new();
    let env = airdrop.ctx.env.clone();
    let mut forged = airdrop.proofs[0].clone();
    forged.push_back(BytesN::from_array(&env, &[0xAA; 32]));

    let err =
        airdrop
            .contract()
            .try_claim(&airdrop.recipients[0], &0, &airdrop.amounts[0], &forged);

    assert_eq!(err.unwrap_err().unwrap(), AirdropError::InvalidProof);
    assert!(!airdrop.contract().is_claimed(&0));
}

#[test]
fn an_empty_proof_is_rejected_for_a_multi_leaf_tree() {
    let airdrop = Airdrop::new();
    let env = airdrop.ctx.env.clone();
    let empty = SorobanVec::<BytesN<32>>::new(&env);

    let err = airdrop
        .contract()
        .try_claim(&airdrop.recipients[0], &0, &airdrop.amounts[0], &empty);

    assert_eq!(err.unwrap_err().unwrap(), AirdropError::InvalidProof);
    assert_ne!(
        airdrop.root,
        soroban_testkit_example_merkle_airdrop::hash_leaf(
            &env,
            0,
            &airdrop.recipients[0],
            airdrop.amounts[0]
        )
    );
}

#[test]
fn a_proof_for_another_index_is_rejected() {
    let airdrop = Airdrop::new();

    let err = airdrop.contract().try_claim(
        &airdrop.recipients[0],
        &0,
        &airdrop.amounts[0],
        &airdrop.proofs[1],
    );

    assert_eq!(err.unwrap_err().unwrap(), AirdropError::InvalidProof);
    assert!(!airdrop.contract().is_claimed(&0));
}

#[test]
fn a_claim_after_the_deadline_is_rejected() {
    let mut airdrop = Airdrop::new();
    airdrop.expire_claims();

    let err = airdrop.contract().try_claim(
        &airdrop.recipients[0],
        &0,
        &airdrop.amounts[0],
        &airdrop.proofs[0],
    );

    assert_eq!(err.unwrap_err().unwrap(), AirdropError::ClaimPeriodEnded);
    assert!(!airdrop.contract().is_claimed(&0));
    assert_eq!(airdrop.contract().total_claimed(), 0);
}

#[test]
fn a_claim_at_the_deadline_still_succeeds() {
    let mut airdrop = Airdrop::new();
    airdrop.ctx.set_timestamp(airdrop.deadline);

    let paid = airdrop.claim(0);

    assert_eq!(airdrop.now(), airdrop.deadline);
    assert_eq!(paid, airdrop.amounts[0]);
    assert!(airdrop.contract().is_claimed(&0));
}

#[test]
fn admin_can_claw_back_unclaimed_tokens_after_expiration() {
    let mut airdrop = Airdrop::new();
    let claimed = airdrop.claim(0);
    airdrop.expire_claims();

    let clawed_back = airdrop.contract().clawback(&airdrop.admin);

    assert_eq!(clawed_back, airdrop.total_allocation - claimed);
    assert_eq!(airdrop.balance(&airdrop.admin), FUNDING + clawed_back);
    assert_eq!(airdrop.balance(&airdrop.contract_id), 0);
    assert_eq!(airdrop.balance(&airdrop.recipients[0]), claimed);
    assert_eq!(airdrop.contract().total_clawed_back(), clawed_back);
    assert_eq!(airdrop.contract().total_claimed(), claimed);
    assert!(airdrop.contract().clawed_back());
    assert_eq!(airdrop.contract().remaining(), 0);
}

#[test]
fn clawback_before_expiration_is_rejected() {
    let mut airdrop = Airdrop::new();
    airdrop.ctx.set_timestamp(airdrop.deadline);

    let err = airdrop.contract().try_clawback(&airdrop.admin);

    assert_eq!(err.unwrap_err().unwrap(), AirdropError::ClaimPeriodActive);
    assert!(!airdrop.contract().clawed_back());
    assert_eq!(
        airdrop.balance(&airdrop.contract_id),
        airdrop.total_allocation
    );
}

#[test]
fn clawback_twice_is_rejected() {
    let mut airdrop = Airdrop::new();
    airdrop.claim(0);
    airdrop.expire_claims();
    let first = airdrop.contract().clawback(&airdrop.admin);

    let err = airdrop.contract().try_clawback(&airdrop.admin);

    assert_eq!(err.unwrap_err().unwrap(), AirdropError::AlreadyClawedBack);
    assert_eq!(airdrop.contract().total_clawed_back(), first);
    assert_eq!(airdrop.balance(&airdrop.admin), FUNDING + first);
}

#[test]
fn clawback_rejects_a_non_admin() {
    let mut airdrop = Airdrop::new();
    airdrop.expire_claims();

    let err = airdrop.contract().try_clawback(&airdrop.outsider);

    assert_eq!(err.unwrap_err().unwrap(), AirdropError::NotAdmin);
    assert!(!airdrop.contract().clawed_back());
    assert_eq!(airdrop.balance(&airdrop.outsider), 0);
    assert_eq!(
        airdrop.balance(&airdrop.contract_id),
        airdrop.total_allocation
    );
}

#[test]
fn clawback_after_all_tokens_claimed_refunds_nothing() {
    let mut airdrop = Airdrop::new();
    airdrop.claim_all();
    airdrop.expire_claims();
    let admin_before = airdrop.balance(&airdrop.admin);

    let clawed_back = airdrop.contract().clawback(&airdrop.admin);

    assert_eq!(clawed_back, 0);
    assert_eq!(airdrop.balance(&airdrop.admin), admin_before);
    assert_eq!(airdrop.balance(&airdrop.contract_id), 0);
    assert_eq!(airdrop.contract().total_clawed_back(), 0);
    assert_eq!(airdrop.contract().total_claimed(), airdrop.total_allocation);
    assert!(airdrop.contract().clawed_back());
}

#[test]
fn total_claimed_and_remaining_track_every_claim() {
    let airdrop = Airdrop::new();

    let first = airdrop.claim(0);
    assert_eq!(airdrop.contract().total_claimed(), first);
    assert_eq!(
        airdrop.contract().remaining(),
        airdrop.total_allocation - first
    );

    let second = airdrop.claim(2);
    assert_eq!(airdrop.contract().total_claimed(), first + second);
    assert_eq!(
        airdrop.contract().remaining(),
        airdrop.total_allocation - first - second
    );

    let third = airdrop.claim(3);
    assert_eq!(airdrop.contract().total_claimed(), first + second + third);
    assert_eq!(
        airdrop.contract().remaining(),
        airdrop.total_allocation - first - second - third
    );
}

#[test]
fn an_unknown_claim_state_reads_as_unclaimed() {
    let airdrop = Airdrop::new();

    assert!(!airdrop.contract().is_claimed(&999));
    assert_eq!(airdrop.contract().bitmap_word(&77), 0);
}

#[test]
fn a_single_recipient_airdrop_claims_with_an_empty_proof() {
    let amount = 777 * ONE;
    let airdrop = Airdrop::with_amounts(&[amount]);

    let paid = airdrop.claim(0);

    assert_eq!(paid, amount);
    assert!(airdrop.contract().is_claimed(&0));
    assert_eq!(airdrop.contract().total_claimed(), amount);
    assert_eq!(airdrop.balance(&airdrop.contract_id), 0);
    assert_eq!(airdrop.balance(&airdrop.recipients[0]), amount);
}
