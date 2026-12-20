//! Mock cross-chain relayer: Merkle inclusion proofs and validator quorum
//! attestations.
//!
//! A contract that accepts cross-chain messages checks two things: that the
//! message is included under a root, and that enough validators signed the
//! root. This module builds both sides deterministically, and the broken
//! variants an attacker would try:
//!
//! - [`MerkleTreeFixture`] builds a SHA-256 Merkle tree over message leaves
//!   and returns inclusion proofs as `Vec<BytesN<32>>`, plus helpers that
//!   flip a leaf, corrupt a sibling or truncate a path.
//! - [`MockRelayerFixture`] holds `n` deterministic Ed25519 validator keys
//!   with an `m`-of-`n` threshold, numbers outgoing messages with per-chain
//!   nonces, seals them into attested batches, and replays packets.
//! - [`MockBridgeReceiver`] is a reference receiving contract that applies
//!   every check, so a test can see each defence fire, and so a contract
//!   under test has a known-good implementation to be compared with.
//!
//! # Quick start
//!
//! ```rust
//! use soroban_sdk::{Bytes, Env};
//! use soroban_testkit_fixtures::{BridgeError, MockBridgeReceiverClient, MockRelayerFixture};
//!
//! let env = Env::default();
//! let mut relayer = MockRelayerFixture::new(&env, 5, 3); // 3-of-5
//! relayer.queue(1, Bytes::from_slice(&env, b"mint 100 to alice"));
//! relayer.queue(1, Bytes::from_slice(&env, b"mint 7 to bob"));
//! let batch = relayer.seal_batch();
//!
//! let receiver = MockBridgeReceiverClient::new(&env, &relayer.register_receiver());
//! let packet = &batch.packets[0];
//! receiver.receive(&packet.message, &packet.proof, &batch.attestation);
//!
//! // The same packet again is a replay.
//! assert_eq!(
//!     receiver.try_receive(&packet.message, &packet.proof, &batch.attestation),
//!     Err(Ok(BridgeError::NonceReplayed))
//! );
//! ```
//!
//! # Tree construction
//!
//! Leaves are `sha256(0x00 || encoded message)` and interior nodes are
//! `sha256(0x01 || min(a, b) || max(a, b))`. The prefixes keep a leaf from
//! ever being read as an interior node, and sorting each pair means a proof
//! is just the list of siblings from leaf to root, with no left/right flags.
//! A node with no sibling on its level is promoted unchanged rather than
//! paired with a copy of itself, so a tree never has two leaves that prove the
//! same position. Any tree size from one leaf up is supported; a one-leaf tree
//! has the leaf hash as its root and an empty proof.
//!
//! # Attestations
//!
//! Validators sign [`attestation_digest`]: `sha256("soroban-testkit/bridge-attestation"
//! || batch_id as 8 big-endian bytes || root)`. Binding the batch id stops a
//! signature over one batch being reused for another batch with the same
//! root. Validator keys come from a seed, so a failing test replays with the
//! same keys; [`MockRelayerFixture::with_seed`] changes them.

use soroban_sdk::{contract, contracterror, contractimpl, contracttype, Bytes, BytesN, Env, Vec};

use crate::crypto::SignerKeypair;

const LEAF_PREFIX: u8 = 0x00;
const NODE_PREFIX: u8 = 0x01;
const ATTESTATION_DOMAIN: &[u8] = b"soroban-testkit/bridge-attestation";

/// The default seed validator keys are derived from.
pub const DEFAULT_RELAYER_SEED: u64 = 0x5EED_B41D_6E00_0001;

/// A cross-chain message as the receiving contract sees it.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RelayedMessage {
    /// The chain the message came from.
    pub source_chain: u32,
    /// Per-source-chain sequence number; a receiver accepts each once.
    pub nonce: u64,
    /// The application payload.
    pub payload: Bytes,
}

/// One validator's signature over an attestation digest.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ValidatorSignature {
    /// Index of the validator in the receiver's key list.
    pub validator: u32,
    /// Ed25519 signature over [`attestation_digest`].
    pub signature: BytesN<64>,
}

/// A batch root signed by a set of validators.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Attestation {
    /// Batch sequence number, bound into the signed digest.
    pub batch_id: u64,
    /// Merkle root of the batch's messages.
    pub root: BytesN<32>,
    /// Signatures, at most one per validator.
    pub signatures: Vec<ValidatorSignature>,
}

/// A message with its inclusion proof.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RelayPacket {
    /// The relayed message.
    pub message: RelayedMessage,
    /// Siblings from the message's leaf up to the root.
    pub proof: Vec<BytesN<32>>,
}

/// A sealed batch: its tree, its attestation and one packet per message.
pub struct RelayBatch {
    /// The batch's attestation, signed by the first `threshold` validators.
    pub attestation: Attestation,
    /// One packet per queued message, in queue order.
    pub packets: std::vec::Vec<RelayPacket>,
    /// The tree the packets' proofs come from.
    pub tree: MerkleTreeFixture,
}

/// Errors returned by [`MockBridgeReceiver`].
#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum BridgeError {
    /// Fewer distinct validators signed than the threshold requires.
    QuorumNotMet = 1,
    /// A signature names a validator index the receiver does not know.
    UnknownValidator = 2,
    /// Two signatures name the same validator.
    DuplicateSigner = 3,
    /// The message is not included under the attested root.
    InvalidProof = 4,
    /// A message with this source chain and nonce was already delivered.
    NonceReplayed = 5,
}

/// The bytes a message's leaf hashes: `source_chain` as 4 big-endian bytes,
/// `nonce` as 8 big-endian bytes, then the payload.
pub fn encode_message(env: &Env, message: &RelayedMessage) -> Bytes {
    let mut bytes = Bytes::from_array(env, &message.source_chain.to_be_bytes());
    bytes.extend_from_array(&message.nonce.to_be_bytes());
    bytes.append(&message.payload);
    bytes
}

/// `sha256(0x00 || data)`.
pub fn leaf_hash(env: &Env, data: &Bytes) -> BytesN<32> {
    let mut bytes = Bytes::from_array(env, &[LEAF_PREFIX]);
    bytes.append(data);
    env.crypto().sha256(&bytes).to_bytes()
}

/// The leaf hash of an encoded [`RelayedMessage`].
pub fn message_leaf(env: &Env, message: &RelayedMessage) -> BytesN<32> {
    leaf_hash(env, &encode_message(env, message))
}

/// `sha256(0x01 || min(a, b) || max(a, b))`.
pub fn node_hash(env: &Env, a: &BytesN<32>, b: &BytesN<32>) -> BytesN<32> {
    let (low, high) = if a.to_array() <= b.to_array() {
        (a, b)
    } else {
        (b, a)
    };
    let mut bytes = Bytes::from_array(env, &[NODE_PREFIX]);
    bytes.extend_from_array(&low.to_array());
    bytes.extend_from_array(&high.to_array());
    env.crypto().sha256(&bytes).to_bytes()
}

/// Fold `proof` up from `leaf` and compare with `root`.
pub fn verify_proof(
    env: &Env,
    root: &BytesN<32>,
    leaf: &BytesN<32>,
    proof: &Vec<BytesN<32>>,
) -> bool {
    let mut node = leaf.clone();
    for sibling in proof.iter() {
        node = node_hash(env, &node, &sibling);
    }
    node == *root
}

/// The digest validators sign for a batch.
pub fn attestation_digest(env: &Env, batch_id: u64, root: &BytesN<32>) -> BytesN<32> {
    let mut bytes = Bytes::from_slice(env, ATTESTATION_DOMAIN);
    bytes.extend_from_array(&batch_id.to_be_bytes());
    bytes.extend_from_array(&root.to_array());
    env.crypto().sha256(&bytes).to_bytes()
}

/// A deterministic SHA-256 Merkle tree over arbitrary leaves. See the
/// [module docs](self) for the hashing rules.
#[derive(Clone)]
pub struct MerkleTreeFixture {
    env: Env,
    /// `levels[0]` are the leaf hashes; the last level holds only the root.
    levels: std::vec::Vec<std::vec::Vec<BytesN<32>>>,
}

impl std::fmt::Debug for MerkleTreeFixture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MerkleTreeFixture")
            .field("leaves", &self.len())
            .field("root", &self.root())
            .finish()
    }
}

impl MerkleTreeFixture {
    /// Build a tree whose leaves are `leaf_hash(data)` for each item.
    ///
    /// # Panics
    ///
    /// Panics if `leaves` is empty: an empty tree has no root to prove against.
    pub fn new(env: &Env, leaves: &[Bytes]) -> Self {
        let hashes = leaves.iter().map(|data| leaf_hash(env, data)).collect();
        Self::from_leaf_hashes(env, hashes)
    }

    /// Build a tree over raw byte slices.
    pub fn from_slices(env: &Env, leaves: &[&[u8]]) -> Self {
        let leaves: std::vec::Vec<Bytes> = leaves
            .iter()
            .map(|data| Bytes::from_slice(env, data))
            .collect();
        Self::new(env, &leaves)
    }

    /// Build a tree over relayed messages.
    pub fn from_messages(env: &Env, messages: &[RelayedMessage]) -> Self {
        let hashes = messages
            .iter()
            .map(|message| message_leaf(env, message))
            .collect();
        Self::from_leaf_hashes(env, hashes)
    }

    /// Build a tree over leaves that are already hashed.
    ///
    /// # Panics
    ///
    /// Panics if `leaves` is empty.
    pub fn from_leaf_hashes(env: &Env, leaves: std::vec::Vec<BytesN<32>>) -> Self {
        assert!(!leaves.is_empty(), "a Merkle tree needs at least one leaf");
        let mut levels = vec![leaves];
        while levels.last().map_or(0, std::vec::Vec::len) > 1 {
            let next = levels
                .last()
                .expect("at least one level")
                .chunks(2)
                .map(|pair| match pair {
                    [a, b] => node_hash(env, a, b),
                    [single] => single.clone(),
                    _ => unreachable!("chunks(2) yields one or two items"),
                })
                .collect();
            levels.push(next);
        }
        Self {
            env: env.clone(),
            levels,
        }
    }

    /// Number of leaves.
    pub fn len(&self) -> usize {
        self.levels[0].len()
    }

    /// Always `false`: construction rejects empty trees.
    pub fn is_empty(&self) -> bool {
        false
    }

    /// The root hash.
    pub fn root(&self) -> BytesN<32> {
        self.levels
            .last()
            .and_then(|level| level.first())
            .cloned()
            .expect("a tree has a root")
    }

    /// The hash of leaf `index`.
    pub fn leaf(&self, index: usize) -> BytesN<32> {
        self.levels[0][index].clone()
    }

    /// Number of tree levels above the leaves.
    pub fn depth(&self) -> usize {
        self.levels.len() - 1
    }

    /// The inclusion proof for leaf `index`: its siblings from the bottom up,
    /// skipping levels where it had none.
    ///
    /// # Panics
    ///
    /// Panics if `index` is out of range.
    pub fn proof(&self, index: usize) -> Vec<BytesN<32>> {
        assert!(
            index < self.len(),
            "leaf index {index} out of range for a tree of {} leaves",
            self.len()
        );
        let mut proof = Vec::new(&self.env);
        let mut position = index;
        for level in &self.levels[..self.levels.len() - 1] {
            let sibling = position ^ 1;
            if sibling < level.len() {
                proof.push_back(level[sibling].clone());
            }
            position /= 2;
        }
        proof
    }

    /// Whether `proof` places `leaf` under this tree's root.
    pub fn verify(&self, leaf: &BytesN<32>, proof: &Vec<BytesN<32>>) -> bool {
        verify_proof(&self.env, &self.root(), leaf, proof)
    }

    /// `data` with the lowest bit of its first byte flipped (an empty input
    /// becomes a single `0x01` byte): the "flipped leaf" attack.
    pub fn flip_leaf(env: &Env, data: &Bytes) -> Bytes {
        if data.is_empty() {
            return Bytes::from_array(env, &[1]);
        }
        let mut flipped = data.clone();
        let first = flipped.get(0).expect("non-empty");
        flipped.set(0, first ^ 1);
        flipped
    }

    /// `proof` with one bit flipped in the sibling at `position`: the "wrong
    /// sibling" attack.
    ///
    /// # Panics
    ///
    /// Panics if `position` is not inside the proof.
    pub fn corrupt_sibling(env: &Env, proof: &Vec<BytesN<32>>, position: u32) -> Vec<BytesN<32>> {
        let mut sibling = proof
            .get(position)
            .unwrap_or_else(|| panic!("proof has no sibling at position {position}"))
            .to_array();
        sibling[31] ^= 1;
        let mut corrupted = proof.clone();
        corrupted.set(position, BytesN::from_array(env, &sibling));
        corrupted
    }

    /// `proof` without its last sibling: the "truncated path" attack.
    pub fn truncate(proof: &Vec<BytesN<32>>) -> Vec<BytesN<32>> {
        let mut truncated = proof.clone();
        truncated.pop_back();
        truncated
    }
}

/// Validator keys, per-chain nonces and batching for a mock relayer. See the
/// [module docs](self).
pub struct MockRelayerFixture {
    env: Env,
    validators: std::vec::Vec<SignerKeypair>,
    threshold: u32,
    next_nonce: std::collections::BTreeMap<u32, u64>,
    pending: std::vec::Vec<RelayedMessage>,
    next_batch: u64,
}

fn validator_seed(seed: u64, index: u32) -> [u8; 32] {
    // SplitMix64 expands the 64-bit seed and index into 32 key bytes.
    let mut state = seed ^ ((u64::from(index) << 32) | u64::from(index));
    let mut key = [0u8; 32];
    for chunk in key.chunks_mut(8) {
        state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z >> 31;
        chunk.copy_from_slice(&z.to_be_bytes());
    }
    key
}

impl MockRelayerFixture {
    /// `validators` deterministic Ed25519 keys with an `threshold`-of-`validators`
    /// quorum, derived from [`DEFAULT_RELAYER_SEED`].
    ///
    /// # Panics
    ///
    /// Panics unless `1 <= threshold <= validators`.
    pub fn new(env: &Env, validators: u32, threshold: u32) -> Self {
        assert!(
            threshold >= 1 && threshold <= validators,
            "threshold must be between 1 and the validator count ({validators}), got {threshold}"
        );
        let mut fixture = Self {
            env: env.clone(),
            validators: std::vec::Vec::new(),
            threshold,
            next_nonce: std::collections::BTreeMap::new(),
            pending: std::vec::Vec::new(),
            next_batch: 1,
        };
        fixture.derive_keys(DEFAULT_RELAYER_SEED, validators);
        fixture
    }

    fn derive_keys(&mut self, seed: u64, count: u32) {
        self.validators = (0..count)
            .map(|index| SignerKeypair::from_seed(&self.env, &validator_seed(seed, index)))
            .collect();
    }

    /// Re-derive every validator key from `seed`.
    pub fn with_seed(mut self, seed: u64) -> Self {
        let count = self.validators.len() as u32;
        self.derive_keys(seed, count);
        self
    }

    /// The `m` in `m`-of-`n`.
    pub fn threshold(&self) -> u32 {
        self.threshold
    }

    /// The validator keypairs, in index order.
    pub fn validators(&self) -> &[SignerKeypair] {
        &self.validators
    }

    /// The validators' public keys, in index order, as a receiver stores them.
    pub fn validator_keys(&self) -> Vec<BytesN<32>> {
        let mut keys = Vec::new(&self.env);
        for validator in &self.validators {
            keys.push_back(validator.public_key_bytes(&self.env));
        }
        keys
    }

    /// Queue `payload` from `source_chain` under that chain's next nonce
    /// (starting at 1). Returns the message.
    pub fn queue(&mut self, source_chain: u32, payload: Bytes) -> RelayedMessage {
        let nonce = self.next_nonce.entry(source_chain).or_insert(1);
        let message = RelayedMessage {
            source_chain,
            nonce: *nonce,
            payload,
        };
        *nonce += 1;
        self.pending.push(message.clone());
        message
    }

    /// Queue a message with an explicit nonce, without moving the chain's
    /// counter: for replayed and out-of-order nonces.
    pub fn queue_with_nonce(
        &mut self,
        source_chain: u32,
        nonce: u64,
        payload: Bytes,
    ) -> RelayedMessage {
        let message = RelayedMessage {
            source_chain,
            nonce,
            payload,
        };
        self.pending.push(message.clone());
        message
    }

    /// Seal every queued message into a batch with the next batch id, signed
    /// by validators `0..threshold`.
    ///
    /// # Panics
    ///
    /// Panics if nothing is queued.
    pub fn seal_batch(&mut self) -> RelayBatch {
        let signers: std::vec::Vec<u32> = (0..self.threshold).collect();
        self.seal_batch_signed_by(&signers)
    }

    /// Seal every queued message, signed by exactly `signers` (validator
    /// indices, in the given order), so a test can fall short of quorum or
    /// repeat a signer.
    ///
    /// # Panics
    ///
    /// Panics if nothing is queued or a signer index is out of range.
    pub fn seal_batch_signed_by(&mut self, signers: &[u32]) -> RelayBatch {
        assert!(!self.pending.is_empty(), "no queued messages to seal");
        let messages = std::mem::take(&mut self.pending);
        let tree = MerkleTreeFixture::from_messages(&self.env, &messages);
        let batch_id = self.next_batch;
        self.next_batch += 1;
        let attestation = self.attest_with(batch_id, &tree.root(), signers);
        let packets = messages
            .into_iter()
            .enumerate()
            .map(|(index, message)| RelayPacket {
                proof: tree.proof(index),
                message,
            })
            .collect();
        RelayBatch {
            attestation,
            packets,
            tree,
        }
    }

    /// Sign `root` for `batch_id` with validators `0..threshold`.
    pub fn attest(&self, batch_id: u64, root: &BytesN<32>) -> Attestation {
        let signers: std::vec::Vec<u32> = (0..self.threshold).collect();
        self.attest_with(batch_id, root, &signers)
    }

    /// Sign `root` for `batch_id` with exactly `signers`.
    ///
    /// # Panics
    ///
    /// Panics if a signer index is out of range.
    pub fn attest_with(&self, batch_id: u64, root: &BytesN<32>, signers: &[u32]) -> Attestation {
        let digest = Bytes::from(attestation_digest(&self.env, batch_id, root));
        let mut signatures = Vec::new(&self.env);
        for &validator in signers {
            let key = self.validators.get(validator as usize).unwrap_or_else(|| {
                panic!(
                    "validator {validator} out of range: the relayer has {} validators",
                    self.validators.len()
                )
            });
            signatures.push_back(ValidatorSignature {
                validator,
                signature: key.sign(&digest),
            });
        }
        Attestation {
            batch_id,
            root: root.clone(),
            signatures,
        }
    }

    /// Count the distinct known validators whose signature over the
    /// attestation verifies, without trapping on a bad one.
    pub fn valid_signers(&self, attestation: &Attestation) -> u32 {
        let digest = attestation_digest(&self.env, attestation.batch_id, &attestation.root);
        let mut seen = std::collections::BTreeSet::new();
        for entry in attestation.signatures.iter() {
            let Some(key) = self.validators.get(entry.validator as usize) else {
                continue;
            };
            if key.verify_signature(&digest.to_array(), &entry.signature.to_array()) {
                seen.insert(entry.validator);
            }
        }
        seen.len() as u32
    }

    /// Whether the attestation carries a valid quorum.
    pub fn verify_attestation(&self, attestation: &Attestation) -> bool {
        self.valid_signers(attestation) >= self.threshold
    }

    /// A packet identical to `packet`: what an attacker resubmits.
    pub fn replay(&self, packet: &RelayPacket) -> RelayPacket {
        packet.clone()
    }

    /// Register a [`MockBridgeReceiver`] trusting this relayer's validators
    /// and threshold, and return its address. Wrap it in a
    /// [`MockBridgeReceiverClient`] built from your own `Env`, so the relayer
    /// stays free to queue and seal more batches.
    pub fn register_receiver(&self) -> soroban_sdk::Address {
        self.env
            .register(MockBridgeReceiver, (self.validator_keys(), self.threshold))
    }
}

#[contracttype]
#[derive(Clone)]
enum ReceiverKey {
    Validators,
    Threshold,
    Delivered(u32, u64),
    DeliveredCount,
}

/// Reference receiving contract: checks quorum, inclusion and replay, in
/// that order, then records the message as delivered.
///
/// A signature that does not verify traps the invocation (Soroban's
/// `ed25519_verify` does not return a boolean), so the client's `try_receive`
/// returns a host error rather than a [`BridgeError`] for it.
#[contract]
pub struct MockBridgeReceiver;

#[contractimpl]
impl MockBridgeReceiver {
    /// Trust `validators` with an `threshold`-of-`validators.len()` quorum.
    pub fn __constructor(env: Env, validators: Vec<BytesN<32>>, threshold: u32) {
        env.storage()
            .instance()
            .set(&ReceiverKey::Validators, &validators);
        env.storage()
            .instance()
            .set(&ReceiverKey::Threshold, &threshold);
    }

    /// Deliver `message` if `attestation` carries a quorum and `proof`
    /// includes the message under the attested root.
    pub fn receive(
        env: Env,
        message: RelayedMessage,
        proof: Vec<BytesN<32>>,
        attestation: Attestation,
    ) -> Result<(), BridgeError> {
        let validators: Vec<BytesN<32>> = env
            .storage()
            .instance()
            .get(&ReceiverKey::Validators)
            .expect("constructed");
        let threshold: u32 = env
            .storage()
            .instance()
            .get(&ReceiverKey::Threshold)
            .expect("constructed");

        let digest = Bytes::from(attestation_digest(
            &env,
            attestation.batch_id,
            &attestation.root,
        ));
        let mut signed = Vec::<u32>::new(&env);
        for entry in attestation.signatures.iter() {
            let key = validators
                .get(entry.validator)
                .ok_or(BridgeError::UnknownValidator)?;
            if signed.contains(entry.validator) {
                return Err(BridgeError::DuplicateSigner);
            }
            env.crypto().ed25519_verify(&key, &digest, &entry.signature);
            signed.push_back(entry.validator);
        }
        if signed.len() < threshold {
            return Err(BridgeError::QuorumNotMet);
        }

        let leaf = message_leaf(&env, &message);
        if !verify_proof(&env, &attestation.root, &leaf, &proof) {
            return Err(BridgeError::InvalidProof);
        }

        let key = ReceiverKey::Delivered(message.source_chain, message.nonce);
        if env.storage().persistent().has(&key) {
            return Err(BridgeError::NonceReplayed);
        }
        env.storage().persistent().set(&key, &true);
        let count: u32 = env
            .storage()
            .instance()
            .get(&ReceiverKey::DeliveredCount)
            .unwrap_or(0);
        env.storage()
            .instance()
            .set(&ReceiverKey::DeliveredCount, &(count + 1));
        Ok(())
    }

    /// Whether the message with this source chain and nonce was delivered.
    pub fn is_delivered(env: Env, source_chain: u32, nonce: u64) -> bool {
        env.storage()
            .persistent()
            .has(&ReceiverKey::Delivered(source_chain, nonce))
    }

    /// How many messages were delivered.
    pub fn delivered_count(env: Env) -> u32 {
        env.storage()
            .instance()
            .get(&ReceiverKey::DeliveredCount)
            .unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env() -> Env {
        let env = Env::default();
        env.cost_estimate().budget().reset_unlimited();
        env
    }

    fn leaves(env: &Env, count: usize) -> std::vec::Vec<Bytes> {
        (0..count)
            .map(|index| Bytes::from_slice(env, format!("message #{index}").as_bytes()))
            .collect()
    }

    #[test]
    fn every_leaf_of_every_tree_from_1_to_64_leaves_verifies() {
        let env = env();
        for size in 1..=64 {
            let data = leaves(&env, size);
            let tree = MerkleTreeFixture::new(&env, &data);
            assert_eq!(tree.len(), size);
            for (index, item) in data.iter().enumerate() {
                let proof = tree.proof(index);
                assert!(
                    verify_proof(&env, &tree.root(), &leaf_hash(&env, item), &proof),
                    "leaf {index} of a {size}-leaf tree did not verify"
                );
                assert!(proof.len() as usize <= tree.depth());
            }
        }
    }

    #[test]
    fn tampered_proofs_fail_for_every_leaf_of_every_tree_from_2_to_64_leaves() {
        let env = env();
        for size in 2..=64 {
            let data = leaves(&env, size);
            let tree = MerkleTreeFixture::new(&env, &data);
            let root = tree.root();
            for (index, item) in data.iter().enumerate() {
                let proof = tree.proof(index);
                let leaf = leaf_hash(&env, item);
                let flipped = leaf_hash(&env, &MerkleTreeFixture::flip_leaf(&env, item));
                assert!(
                    !verify_proof(&env, &root, &flipped, &proof),
                    "flipped leaf {index}/{size}"
                );
                for position in 0..proof.len() {
                    let corrupted = MerkleTreeFixture::corrupt_sibling(&env, &proof, position);
                    assert!(
                        !verify_proof(&env, &root, &leaf, &corrupted),
                        "wrong sibling {position} for leaf {index}/{size}"
                    );
                }
                let truncated = MerkleTreeFixture::truncate(&proof);
                assert!(
                    !verify_proof(&env, &root, &leaf, &truncated),
                    "truncated {index}/{size}"
                );
                // A proof for another leaf does not prove this one.
                let other = tree.proof((index + 1) % size);
                if other != proof {
                    assert!(
                        !verify_proof(&env, &root, &leaf, &other),
                        "foreign proof {index}/{size}"
                    );
                }
            }
        }
    }

    #[test]
    fn the_same_leaves_build_the_same_root_and_order_matters() {
        let env = env();
        let a = MerkleTreeFixture::from_slices(&env, &[b"a", b"b", b"c"]);
        let b = MerkleTreeFixture::from_slices(&env, &[b"a", b"b", b"c"]);
        let c = MerkleTreeFixture::from_slices(&env, &[b"a", b"c", b"b"]);
        assert_eq!(a.root(), b.root());
        assert_ne!(a.root(), c.root());
    }

    #[test]
    fn a_one_leaf_tree_has_the_leaf_as_root_and_an_empty_proof() {
        let env = env();
        let tree = MerkleTreeFixture::from_slices(&env, &[b"only"]);
        assert_eq!(tree.root(), tree.leaf(0));
        assert_eq!(tree.proof(0).len(), 0);
        assert_eq!(tree.depth(), 0);
    }

    #[test]
    fn an_interior_node_is_not_accepted_as_a_leaf() {
        let env = env();
        let tree = MerkleTreeFixture::from_slices(&env, &[b"a", b"b", b"c", b"d"]);
        let interior = node_hash(&env, &tree.leaf(0), &tree.leaf(1));
        let mut proof = Vec::new(&env);
        proof.push_back(node_hash(&env, &tree.leaf(2), &tree.leaf(3)));
        // The pair folds to the root, but only because `interior` is a node:
        // as data it would be hashed with the leaf prefix and miss.
        assert!(verify_proof(&env, &tree.root(), &interior, &proof));
        let as_leaf = leaf_hash(&env, &Bytes::from(interior));
        assert!(!verify_proof(&env, &tree.root(), &as_leaf, &proof));
    }

    #[test]
    #[should_panic(expected = "at least one leaf")]
    fn an_empty_tree_is_rejected() {
        MerkleTreeFixture::new(&env(), &[]);
    }

    #[test]
    #[should_panic(expected = "out of range")]
    fn a_proof_for_a_missing_leaf_is_rejected() {
        MerkleTreeFixture::from_slices(&env(), &[b"a"]).proof(1);
    }

    fn relayer(env: &Env) -> MockRelayerFixture {
        MockRelayerFixture::new(env, 5, 3)
    }

    #[test]
    fn nonces_count_up_per_source_chain() {
        let env = env();
        let mut relayer = relayer(&env);
        let payload = Bytes::from_slice(&env, b"x");
        assert_eq!(relayer.queue(1, payload.clone()).nonce, 1);
        assert_eq!(relayer.queue(1, payload.clone()).nonce, 2);
        assert_eq!(relayer.queue(7, payload.clone()).nonce, 1);
        assert_eq!(relayer.queue(1, payload).nonce, 3);
    }

    #[test]
    fn a_quorum_attestation_verifies_and_a_short_one_does_not() {
        let env = env();
        let relayer = relayer(&env);
        let root = BytesN::from_array(&env, &[9; 32]);
        let full = relayer.attest(1, &root);
        assert_eq!(full.signatures.len(), 3);
        assert_eq!(relayer.valid_signers(&full), 3);
        assert!(relayer.verify_attestation(&full));

        let short = relayer.attest_with(1, &root, &[0, 4]);
        assert!(!relayer.verify_attestation(&short));
        let repeated = relayer.attest_with(1, &root, &[2, 2, 2]);
        assert_eq!(relayer.valid_signers(&repeated), 1);
    }

    #[test]
    fn a_signature_does_not_carry_over_to_another_batch_or_root() {
        let env = env();
        let relayer = relayer(&env);
        let root = BytesN::from_array(&env, &[1; 32]);
        let mut moved = relayer.attest(1, &root);
        moved.batch_id = 2;
        assert_eq!(relayer.valid_signers(&moved), 0);
        let mut rerooted = relayer.attest(1, &root);
        rerooted.root = BytesN::from_array(&env, &[2; 32]);
        assert_eq!(relayer.valid_signers(&rerooted), 0);
    }

    #[test]
    fn keys_are_deterministic_per_seed() {
        let env = env();
        let a = MockRelayerFixture::new(&env, 4, 2);
        let b = MockRelayerFixture::new(&env, 4, 2);
        let c = MockRelayerFixture::new(&env, 4, 2).with_seed(42);
        assert_eq!(a.validator_keys(), b.validator_keys());
        assert_ne!(a.validator_keys(), c.validator_keys());
        let keys = a.validator_keys();
        for i in 0..keys.len() {
            for j in (i + 1)..keys.len() {
                assert_ne!(keys.get(i), keys.get(j));
            }
        }
    }

    #[test]
    #[should_panic(expected = "threshold must be between 1")]
    fn a_threshold_above_the_validator_count_is_rejected() {
        MockRelayerFixture::new(&env(), 3, 4);
    }

    fn sealed(env: &Env, relayer: &mut MockRelayerFixture, count: usize) -> RelayBatch {
        for index in 0..count {
            relayer.queue(
                1,
                Bytes::from_slice(env, format!("transfer {index}").as_bytes()),
            );
        }
        relayer.seal_batch()
    }

    #[test]
    fn the_receiver_accepts_every_packet_of_a_batch_once() {
        let env = env();
        let mut relayer = relayer(&env);
        let batch = sealed(&env, &mut relayer, 7);
        assert_eq!(batch.attestation.batch_id, 1);
        assert_eq!(batch.tree.root(), batch.attestation.root);
        let receiver = MockBridgeReceiverClient::new(&env, &relayer.register_receiver());
        for packet in &batch.packets {
            receiver.receive(&packet.message, &packet.proof, &batch.attestation);
        }
        assert_eq!(receiver.delivered_count(), 7);
        assert!(receiver.is_delivered(&1, &7));
        assert!(!receiver.is_delivered(&1, &8));
    }

    #[test]
    fn the_receiver_rejects_a_replayed_packet() {
        let env = env();
        let mut relayer = relayer(&env);
        let batch = sealed(&env, &mut relayer, 2);
        let receiver = MockBridgeReceiverClient::new(&env, &relayer.register_receiver());
        let packet = &batch.packets[1];
        receiver.receive(&packet.message, &packet.proof, &batch.attestation);
        let replay = relayer.replay(packet);
        assert_eq!(
            receiver.try_receive(&replay.message, &replay.proof, &batch.attestation),
            Err(Ok(BridgeError::NonceReplayed))
        );
        assert_eq!(receiver.delivered_count(), 1);
    }

    #[test]
    fn the_receiver_rejects_a_reused_nonce_in_a_later_batch() {
        let env = env();
        let mut relayer = relayer(&env);
        let receiver = MockBridgeReceiverClient::new(&env, &relayer.register_receiver());
        let first = sealed(&env, &mut relayer, 1);
        receiver.receive(
            &first.packets[0].message,
            &first.packets[0].proof,
            &first.attestation,
        );

        relayer.queue_with_nonce(1, 1, Bytes::from_slice(&env, b"different payload"));
        let second = relayer.seal_batch();
        assert_eq!(second.attestation.batch_id, 2);
        let packet = &second.packets[0];
        assert_eq!(
            receiver.try_receive(&packet.message, &packet.proof, &second.attestation),
            Err(Ok(BridgeError::NonceReplayed))
        );
    }

    #[test]
    fn the_receiver_rejects_corrupted_proofs_and_altered_messages() {
        let env = env();
        let mut relayer = relayer(&env);
        let batch = sealed(&env, &mut relayer, 6);
        let receiver = MockBridgeReceiverClient::new(&env, &relayer.register_receiver());
        let packet = &batch.packets[3];

        let wrong_sibling = MerkleTreeFixture::corrupt_sibling(&env, &packet.proof, 0);
        let truncated = MerkleTreeFixture::truncate(&packet.proof);
        let mut altered = packet.message.clone();
        altered.payload = MerkleTreeFixture::flip_leaf(&env, &altered.payload);
        let mut renumbered = packet.message.clone();
        renumbered.nonce += 100;

        for (message, proof) in [
            (&packet.message, &wrong_sibling),
            (&packet.message, &truncated),
            (&altered, &packet.proof),
            (&renumbered, &packet.proof),
        ] {
            assert_eq!(
                receiver.try_receive(message, proof, &batch.attestation),
                Err(Ok(BridgeError::InvalidProof))
            );
        }
        assert_eq!(receiver.delivered_count(), 0);
    }

    #[test]
    fn the_receiver_enforces_quorum_and_signer_rules() {
        let env = env();
        let mut relayer = relayer(&env);
        relayer.queue(1, Bytes::from_slice(&env, b"m"));
        let short = relayer.seal_batch_signed_by(&[0, 1]);
        let receiver = MockBridgeReceiverClient::new(&env, &relayer.register_receiver());
        let packet = &short.packets[0];
        assert_eq!(
            receiver.try_receive(&packet.message, &packet.proof, &short.attestation),
            Err(Ok(BridgeError::QuorumNotMet))
        );

        let duplicated = relayer.attest_with(
            short.attestation.batch_id,
            &short.attestation.root,
            &[0, 1, 1],
        );
        assert_eq!(
            receiver.try_receive(&packet.message, &packet.proof, &duplicated),
            Err(Ok(BridgeError::DuplicateSigner))
        );

        let mut unknown = relayer.attest(short.attestation.batch_id, &short.attestation.root);
        let mut entry = unknown.signatures.get(0).expect("signed");
        entry.validator = 99;
        unknown.signatures.set(0, entry);
        assert_eq!(
            receiver.try_receive(&packet.message, &packet.proof, &unknown),
            Err(Ok(BridgeError::UnknownValidator))
        );

        // Any three of the five validators make a quorum.
        let other_three = relayer.attest_with(
            short.attestation.batch_id,
            &short.attestation.root,
            &[4, 2, 3],
        );
        receiver.receive(&packet.message, &packet.proof, &other_three);
        assert!(receiver.is_delivered(&1, &1));
    }

    #[test]
    fn the_receiver_traps_on_a_forged_signature() {
        let env = env();
        let mut relayer = relayer(&env);
        let batch = sealed(&env, &mut relayer, 1);
        let receiver = MockBridgeReceiverClient::new(&env, &relayer.register_receiver());
        let mut forged = batch.attestation.clone();
        let mut entry = forged.signatures.get(1).expect("signed");
        entry.signature = crate::crypto::malleate_signature(&env, &entry.signature);
        forged.signatures.set(1, entry);
        assert!(!relayer.verify_attestation(&forged));
        let packet = &batch.packets[0];
        assert!(matches!(
            receiver.try_receive(&packet.message, &packet.proof, &forged),
            Err(Err(_))
        ));
        assert_eq!(receiver.delivered_count(), 0);
    }

    #[test]
    fn a_receiver_trusting_other_keys_rejects_the_batch() {
        let env = env();
        let mut relayer = relayer(&env);
        let batch = sealed(&env, &mut relayer, 1);
        let impostor = MockRelayerFixture::new(&env, 5, 3).with_seed(7);
        let receiver = MockBridgeReceiverClient::new(&env, &impostor.register_receiver());
        let packet = &batch.packets[0];
        assert!(receiver
            .try_receive(&packet.message, &packet.proof, &batch.attestation)
            .is_err());
    }
}
