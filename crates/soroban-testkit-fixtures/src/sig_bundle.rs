//! Deterministic multi-account keypair and signature-bundle fixtures.
//!
//! [`SignatureBundleFixture`] derives deterministic Ed25519 and Secp256k1
//! signer cohorts from fixed seeds, signs domain-separated payloads, and
//! provides tamper helpers for negative security tests. Every key and
//! signature is exposed through `soroban_sdk::BytesN` conversion helpers so
//! the results pass straight into contract clients and host crypto functions.

use ed25519_dalek::{Signer as _, SigningKey};
use k256::ecdsa::SigningKey as SecpSigningKey;
use soroban_sdk::{Bytes, BytesN, Env};

/// One Ed25519 signature entry in a bundle.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ed25519SignatureEntry {
    pub signer_id: u32,
    pub public_key: [u8; 32],
    pub signature: [u8; 64],
}

impl Ed25519SignatureEntry {
    pub fn public_key_bytes(&self, env: &Env) -> BytesN<32> {
        BytesN::from_array(env, &self.public_key)
    }

    pub fn signature_bytes(&self, env: &Env) -> BytesN<64> {
        BytesN::from_array(env, &self.signature)
    }
}

/// One Secp256k1 signature entry in a bundle.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Secp256k1SignatureEntry {
    pub signer_id: u32,
    pub public_key: [u8; 65],
    pub signature: [u8; 64],
    pub recovery_id: u32,
}

impl Secp256k1SignatureEntry {
    pub fn public_key_bytes(&self, env: &Env) -> BytesN<65> {
        BytesN::from_array(env, &self.public_key)
    }

    pub fn signature_bytes(&self, env: &Env) -> BytesN<64> {
        BytesN::from_array(env, &self.signature)
    }
}

/// A deterministic cohort of Ed25519 and Secp256k1 signers.
#[derive(Clone, Debug)]
pub struct SignatureBundleFixture {
    ed25519_seeds: Vec<[u8; 32]>,
    secp256k1_seeds: Vec<[u8; 32]>,
}

/// Builds a deterministic 32-byte seed from a label and index.
fn deterministic_seed(label: &str, index: u32) -> [u8; 32] {
    // FNV-1a expansion: deterministic, dependency-free, and never all-zero.
    let mut seed = [0u8; 32];
    let mut state: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in label.as_bytes() {
        state ^= u64::from(*byte);
        state = state.wrapping_mul(0x0000_0100_0000_01b3);
    }
    state ^= u64::from(index).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    for chunk in seed.chunks_mut(8) {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        let bytes = state.to_le_bytes();
        chunk.copy_from_slice(&bytes[..chunk.len()]);
    }
    seed[0] |= 1;
    seed
}

impl SignatureBundleFixture {
    /// Creates a deterministic cohort with `ed25519_count` Ed25519 signers and
    /// `secp256k1_count` Secp256k1 signers.
    pub fn deterministic(ed25519_count: usize, secp256k1_count: usize) -> Self {
        let ed25519_seeds = (0..ed25519_count)
            .map(|index| deterministic_seed("ed25519", index as u32))
            .collect();
        let mut secp256k1_seeds = Vec::with_capacity(secp256k1_count);
        let mut nonce = 0u32;
        while secp256k1_seeds.len() < secp256k1_count {
            let candidate = deterministic_seed("secp256k1", nonce);
            nonce += 1;
            if SecpSigningKey::from_slice(&candidate).is_ok() {
                secp256k1_seeds.push(candidate);
            }
        }
        Self {
            ed25519_seeds,
            secp256k1_seeds,
        }
    }

    pub fn ed25519_count(&self) -> usize {
        self.ed25519_seeds.len()
    }

    pub fn secp256k1_count(&self) -> usize {
        self.secp256k1_seeds.len()
    }

    /// Public key bytes for Ed25519 signer `index`.
    pub fn ed25519_public_key(&self, index: usize) -> [u8; 32] {
        let key = SigningKey::from_bytes(&self.ed25519_seeds[index]);
        key.verifying_key().to_bytes()
    }

    /// Public key bytes for Secp256k1 signer `index`.
    pub fn secp256k1_public_key(&self, index: usize) -> [u8; 65] {
        let key = SecpSigningKey::from_slice(&self.secp256k1_seeds[index]).unwrap();
        let encoded = key.verifying_key().to_encoded_point(false);
        let mut out = [0u8; 65];
        out.copy_from_slice(encoded.as_bytes());
        out
    }

    /// Builds the signed message: `domain || 0x00 || payload`.
    pub fn domain_separated(env: &Env, domain: &[u8], payload: &Bytes) -> Bytes {
        let mut raw = Vec::with_capacity(domain.len() + 1 + payload.len() as usize);
        raw.extend_from_slice(domain);
        raw.push(0);
        let mut body = vec![0u8; payload.len() as usize];
        payload.copy_into_slice(&mut body);
        raw.extend_from_slice(&body);
        Bytes::from_slice(env, &raw)
    }

    pub fn sign_ed25519(
        &self,
        env: &Env,
        signer_index: usize,
        domain: &[u8],
        payload: &Bytes,
    ) -> Ed25519SignatureEntry {
        let signing_key = SigningKey::from_bytes(&self.ed25519_seeds[signer_index]);
        let message = Self::domain_separated(env, domain, payload);
        let mut raw = vec![0u8; message.len() as usize];
        message.copy_into_slice(&mut raw);
        let signature = signing_key.sign(&raw).to_bytes();
        Ed25519SignatureEntry {
            signer_id: signer_index as u32,
            public_key: signing_key.verifying_key().to_bytes(),
            signature,
        }
    }

    pub fn sign_secp256k1(
        &self,
        env: &Env,
        signer_index: usize,
        domain: &[u8],
        payload: &Bytes,
    ) -> Secp256k1SignatureEntry {
        let signing_key = SecpSigningKey::from_slice(&self.secp256k1_seeds[signer_index]).unwrap();
        let message = Self::domain_separated(env, domain, payload);
        let digest = env.crypto().sha256(&message);
        let (signature, recovery_id) = signing_key
            .sign_prehash_recoverable(&digest.to_array())
            .expect("valid secp256k1 signature");
        let encoded = signing_key.verifying_key().to_encoded_point(false);
        let mut public_key = [0u8; 65];
        public_key.copy_from_slice(encoded.as_bytes());
        Secp256k1SignatureEntry {
            signer_id: signer_index as u32,
            public_key,
            signature: signature.to_bytes().into(),
            recovery_id: recovery_id.to_byte() as u32,
        }
    }

    pub fn ed25519_bundle(
        &self,
        env: &Env,
        signer_indices: &[usize],
        domain: &[u8],
        payload: &Bytes,
    ) -> Vec<Ed25519SignatureEntry> {
        signer_indices
            .iter()
            .map(|index| self.sign_ed25519(env, *index, domain, payload))
            .collect()
    }

    pub fn secp256k1_bundle(
        &self,
        env: &Env,
        signer_indices: &[usize],
        domain: &[u8],
        payload: &Bytes,
    ) -> Vec<Secp256k1SignatureEntry> {
        signer_indices
            .iter()
            .map(|index| self.sign_secp256k1(env, *index, domain, payload))
            .collect()
    }
}

/// Flips a bit in a signature, making it cryptographically invalid.
pub fn corrupt_signature(signature: &mut [u8; 64]) {
    signature[0] ^= 0x01;
}

/// Flips the high bit of `s` to produce a malleated signature.
pub fn malleate_s(signature: &mut [u8; 64]) {
    signature[63] ^= 0x80;
    if signature[63] == 0 {
        signature[63] = 0x80;
    }
}

/// Swaps the signatures of two Ed25519 entries while keeping their public keys.
pub fn swap_ed25519_signer(entries: &mut [Ed25519SignatureEntry], first: usize, second: usize) {
    let a = entries[first].signature;
    let b = entries[second].signature;
    entries[first].signature = b;
    entries[second].signature = a;
}

/// Swaps the signatures of two Secp256k1 entries while keeping their public keys.
pub fn swap_secp256k1_signer(entries: &mut [Secp256k1SignatureEntry], first: usize, second: usize) {
    entries.swap(first, second);
}

/// Duplicates entry `index` next to itself inside the bundle.
pub fn duplicate_ed25519_signer(entries: &mut Vec<Ed25519SignatureEntry>, index: usize) {
    let copy = entries[index].clone();
    entries.push(copy);
}

/// Duplicates entry `index` inside a Secp256k1 bundle.
pub fn duplicate_secp256k1_signer(entries: &mut Vec<Secp256k1SignatureEntry>, index: usize) {
    let copy = entries[index].clone();
    entries.push(copy);
}

/// Drops the last signer, bringing the bundle below its quorum threshold.
pub fn truncate_ed25519_quorum(entries: &mut Vec<Ed25519SignatureEntry>) {
    entries.pop();
}

/// Drops the last signer from a Secp256k1 bundle.
pub fn truncate_secp256k1_quorum(entries: &mut Vec<Secp256k1SignatureEntry>) {
    entries.pop();
}

#[cfg(test)]
mod tests {
    use super::*;
    use soroban_sdk::Bytes;

    #[test]
    fn deterministic_cohorts_reproduce_the_same_keys() {
        let a = SignatureBundleFixture::deterministic(3, 2);
        let b = SignatureBundleFixture::deterministic(3, 2);
        assert_eq!(a.ed25519_count(), 3);
        assert_eq!(a.secp256k1_count(), 2);
        assert_eq!(a.ed25519_public_key(0), b.ed25519_public_key(0));
        assert_eq!(a.secp256k1_public_key(1), b.secp256k1_public_key(1));
        assert_ne!(a.ed25519_public_key(0), a.ed25519_public_key(1));
    }

    #[test]
    fn valid_ed25519_bundle_verifies_with_host_crypto() {
        let env = Env::default();
        let fixture = SignatureBundleFixture::deterministic(3, 0);
        let payload = Bytes::from_slice(&env, &[1, 2, 3, 4]);
        let domain = b"bridge-v1";
        let bundle = fixture.ed25519_bundle(&env, &[0, 1], domain, &payload);
        let message = SignatureBundleFixture::domain_separated(&env, domain, &payload);
        for entry in &bundle {
            env.crypto().ed25519_verify(
                &entry.public_key_bytes(&env),
                &message,
                &entry.signature_bytes(&env),
            );
        }
    }

    #[test]
    fn valid_secp256k1_bundle_recovers_the_signer() {
        let env = Env::default();
        let fixture = SignatureBundleFixture::deterministic(0, 2);
        let payload = Bytes::from_slice(&env, &[9, 8, 7]);
        let domain = b"meta-tx";
        let bundle = fixture.secp256k1_bundle(&env, &[0, 1], domain, &payload);
        let message = SignatureBundleFixture::domain_separated(&env, domain, &payload);
        let digest = env.crypto().sha256(&message);
        for entry in &bundle {
            let recovered = env.crypto().secp256k1_recover(
                &digest,
                &entry.signature_bytes(&env),
                entry.recovery_id,
            );
            assert_eq!(recovered.to_array(), entry.public_key);
        }
    }

    #[test]
    fn tamper_helpers_invalidate_or_duplicate_bundles() {
        let env = Env::default();
        let fixture = SignatureBundleFixture::deterministic(3, 2);
        let payload = Bytes::from_slice(&env, &[42]);
        let domain = b"tamper";

        let mut ed = fixture.ed25519_bundle(&env, &[0, 1, 2], domain, &payload);
        let original = ed[0].signature;
        corrupt_signature(&mut ed[0].signature);
        assert_ne!(ed[0].signature, original);

        let mut swap = fixture.ed25519_bundle(&env, &[0, 1], domain, &payload);
        let first_signature = swap[0].signature;
        let second_signature = swap[1].signature;
        swap_ed25519_signer(&mut swap, 0, 1);
        assert_eq!(swap[0].signature, second_signature);
        assert_eq!(swap[1].signature, first_signature);
        assert_ne!(swap[0].signature, first_signature);
        assert_eq!(swap[0].public_key, fixture.ed25519_public_key(0));

        let mut dup = fixture.ed25519_bundle(&env, &[0], domain, &payload);
        duplicate_ed25519_signer(&mut dup, 0);
        assert_eq!(dup.len(), 2);
        assert_eq!(dup[0], dup[1]);

        let mut truncated = fixture.ed25519_bundle(&env, &[0, 1], domain, &payload);
        truncate_ed25519_quorum(&mut truncated);
        assert_eq!(truncated.len(), 1);

        let mut malleated = fixture.ed25519_bundle(&env, &[0], domain, &payload);
        let before = malleated[0].signature;
        malleate_s(&mut malleated[0].signature);
        assert_ne!(malleated[0].signature, before);

        let mut secp = fixture.secp256k1_bundle(&env, &[0, 1], domain, &payload);
        swap_secp256k1_signer(&mut secp, 0, 1);
        assert_eq!(secp[0].public_key, fixture.secp256k1_public_key(1));
        duplicate_secp256k1_signer(&mut secp, 0);
        assert_eq!(secp.len(), 3);
        truncate_secp256k1_quorum(&mut secp);
        assert_eq!(secp.len(), 2);
    }
}
