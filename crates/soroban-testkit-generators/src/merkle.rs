//! Proptest strategies for Merkle inclusion proofs and tampered proof mutations.

use proptest::prelude::*;
use sha2::{Digest, Sha256};

/// Leaf counts exercised by [`merkle_claim_case`].
pub const MERKLE_LEAF_COUNTS: [usize; 7] = [1, 2, 3, 5, 7, 16, 33];

/// A valid Merkle inclusion case.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MerkleClaimCase {
    pub root: [u8; 32],
    pub leaf: [u8; 32],
    pub leaf_index: usize,
    pub proof: Vec<[u8; 32]>,
}

/// Mutation applied to a valid proof.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MerkleMutation {
    FlipBit,
    SwapSiblings,
    Truncate,
    Extend,
    WrongLeaf,
}

/// A tampered proof paired with the mutation that produced it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TamperedMerkleProof {
    pub case: MerkleClaimCase,
    pub mutation: MerkleMutation,
}

fn hash_pair(left: &[u8; 32], right: &[u8; 32]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(left);
    hasher.update(right);
    let digest = hasher.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    out
}

fn hash_leaf(seed: &[u8; 32], index: usize) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(seed);
    hasher.update((index as u64).to_le_bytes());
    let digest = hasher.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    out
}

/// Builds a Merkle tree from `leaves`, duplicating the last leaf when a level
/// has an odd number of nodes.
pub fn build_merkle_root(leaves: &[[u8; 32]]) -> [u8; 32] {
    if leaves.is_empty() {
        return [0u8; 32];
    }
    let mut level: Vec<[u8; 32]> = leaves.to_vec();
    while level.len() > 1 {
        if level.len() % 2 == 1 {
            let last = *level.last().unwrap();
            level.push(last);
        }
        let mut next = Vec::with_capacity(level.len() / 2);
        for pair in level.chunks(2) {
            next.push(hash_pair(&pair[0], &pair[1]));
        }
        level = next;
    }
    level[0]
}

/// Builds the inclusion proof for `leaf_index` in `leaves`.
pub fn build_merkle_proof(leaves: &[[u8; 32]], leaf_index: usize) -> Vec<[u8; 32]> {
    let mut proof = Vec::new();
    if leaves.is_empty() || leaf_index >= leaves.len() {
        return proof;
    }
    let mut level: Vec<[u8; 32]> = leaves.to_vec();
    let mut index = leaf_index;
    while level.len() > 1 {
        if level.len() % 2 == 1 {
            let last = *level.last().unwrap();
            level.push(last);
        }
        let sibling = if index.is_multiple_of(2) {
            level[index + 1]
        } else {
            level[index - 1]
        };
        proof.push(sibling);
        let mut next = Vec::with_capacity(level.len() / 2);
        for pair in level.chunks(2) {
            next.push(hash_pair(&pair[0], &pair[1]));
        }
        level = next;
        index /= 2;
    }
    proof
}

/// Reference SHA-256 proof verifier used for differential testing.
pub fn verify_merkle_proof(
    root: &[u8; 32],
    leaf: &[u8; 32],
    leaf_index: usize,
    proof: &[[u8; 32]],
) -> bool {
    let mut current = *leaf;
    let mut index = leaf_index;
    for sibling in proof {
        current = if index.is_multiple_of(2) {
            hash_pair(&current, sibling)
        } else {
            hash_pair(sibling, &current)
        };
        index /= 2;
    }
    &current == root
}

/// Generates a valid Merkle claim case with a leaf count from
/// [`MERKLE_LEAF_COUNTS`] that does not exceed `max_leaves`.
pub fn merkle_claim_case(max_leaves: usize) -> impl Strategy<Value = MerkleClaimCase> {
    let counts: Vec<usize> = MERKLE_LEAF_COUNTS
        .iter()
        .copied()
        .filter(|count| *count <= max_leaves.max(1))
        .collect();
    let counts = if counts.is_empty() { vec![1] } else { counts };
    (any::<[u8; 32]>(), proptest::sample::select(counts)).prop_map(|(seed, leaf_count)| {
        let leaves: Vec<[u8; 32]> = (0..leaf_count)
            .map(|index| hash_leaf(&seed, index))
            .collect();
        let leaf_index = (u64::from_le_bytes(seed[..8].try_into().unwrap()) as usize) % leaf_count;
        let root = build_merkle_root(&leaves);
        let proof = build_merkle_proof(&leaves, leaf_index);
        MerkleClaimCase {
            root,
            leaf: leaves[leaf_index],
            leaf_index,
            proof,
        }
    })
}

fn apply_mutation(case: &MerkleClaimCase, mutation: MerkleMutation) -> MerkleClaimCase {
    let mut tampered = case.clone();
    match mutation {
        MerkleMutation::FlipBit => {
            if let Some(first) = tampered.proof.first_mut() {
                first[0] ^= 0x01;
            } else {
                tampered.leaf[0] ^= 0x01;
            }
        }
        MerkleMutation::SwapSiblings => {
            if tampered.proof.len() >= 2 {
                tampered.proof.swap(0, 1);
            } else if let Some(first) = tampered.proof.first_mut() {
                first[0] ^= 0x01;
            } else {
                tampered.leaf[0] ^= 0x01;
            }
        }
        MerkleMutation::Truncate => {
            if tampered.proof.pop().is_none() {
                tampered.leaf[0] ^= 0x01;
            }
        }
        MerkleMutation::Extend => {
            tampered.proof.push([0xAA; 32]);
        }
        MerkleMutation::WrongLeaf => {
            tampered.leaf[0] ^= 0x01;
        }
    }
    tampered
}

/// Applies a guaranteed-invalid mutation to a valid Merkle case.
pub fn tampered_merkle_proof(
    valid_case: MerkleClaimCase,
) -> impl Strategy<Value = TamperedMerkleProof> {
    let mut options = vec![
        MerkleMutation::FlipBit,
        MerkleMutation::Extend,
        MerkleMutation::WrongLeaf,
    ];
    if !valid_case.proof.is_empty() {
        options.push(MerkleMutation::Truncate);
    }
    if valid_case.proof.len() >= 2 {
        options.push(MerkleMutation::SwapSiblings);
    }
    proptest::sample::select(options).prop_map(move |mutation| TamperedMerkleProof {
        case: apply_mutation(&valid_case, mutation),
        mutation,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::strategy::{Strategy as _, ValueTree as _};
    use proptest::test_runner::TestRunner;

    #[test]
    fn single_leaf_and_odd_trees_verify() {
        let mut runner = TestRunner::deterministic();
        for max in [1usize, 2, 3, 5, 7, 16, 33] {
            for _ in 0..5 {
                let case = merkle_claim_case(max)
                    .new_tree(&mut runner)
                    .unwrap()
                    .current();
                assert!(verify_merkle_proof(
                    &case.root,
                    &case.leaf,
                    case.leaf_index,
                    &case.proof
                ));
            }
        }
        let single = merkle_claim_case(1)
            .new_tree(&mut runner)
            .unwrap()
            .current();
        assert!(single.proof.is_empty());
        assert_eq!(single.root, single.leaf);
    }

    #[test]
    fn tampered_proofs_are_distinct_and_invalid() {
        let mut runner = TestRunner::deterministic();
        for _ in 0..20 {
            let valid = merkle_claim_case(33)
                .new_tree(&mut runner)
                .unwrap()
                .current();
            let tampered = tampered_merkle_proof(valid.clone())
                .new_tree(&mut runner)
                .unwrap()
                .current();
            assert_ne!(&tampered.case, &valid);
            assert!(!verify_merkle_proof(
                &tampered.case.root,
                &tampered.case.leaf,
                tampered.case.leaf_index,
                &tampered.case.proof
            ));
        }
    }

    proptest! {
        #[test]
        fn valid_proofs_verify_and_tampered_proofs_fail(case in merkle_claim_case(33)) {
            prop_assert!(verify_merkle_proof(&case.root, &case.leaf, case.leaf_index, &case.proof));
            let tampered = tampered_merkle_proof(case.clone())
                .new_tree(&mut TestRunner::deterministic())
                .unwrap()
                .current();
            prop_assert_ne!(&tampered.case, &case);
            prop_assert!(!verify_merkle_proof(
                &tampered.case.root,
                &tampered.case.leaf,
                tampered.case.leaf_index,
                &tampered.case.proof
            ));
        }
    }
}
