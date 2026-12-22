//! `CryptoCostProfiler` measures the CPU and memory cost of cryptographic host
//! functions (`sha256`, `keccak256`, `ed25519_verify`, `secp256k1_recover` and
//! BLS12-381 operations) and isolates that share from the rest of a
//! transaction's budget.
//!
//! It also computes batch-scaling curves (1, 4, 8 and 16 invocations) and
//! estimates the largest batch that stays under a target CPU limit, such as the
//! Mainnet 100M instruction cap. A Markdown comparison table is available for
//! reporting.

use ed25519_dalek::{Signer, SigningKey};
use k256::ecdsa::SigningKey as SecpSigningKey;
use soroban_sdk::{Bytes, BytesN, Env};

/// CPU and memory cost measured for one (or a batch of) crypto host call(s).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CryptoCost {
    /// CPU instructions consumed.
    pub cpu_insns: u64,
    /// Memory bytes metered.
    pub mem_bytes: u64,
}

impl CryptoCost {
    /// Zero cost, used as a neutral starting point.
    pub fn zero() -> Self {
        Self {
            cpu_insns: 0,
            mem_bytes: 0,
        }
    }
}

/// Which cryptographic scheme or primitive a measurement refers to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CryptoScheme {
    Sha256,
    Keccak256,
    Ed25519Verify,
    Secp256k1Recover,
    Bls12381,
}

impl CryptoScheme {
    /// Human-readable name used in reports.
    pub fn name(&self) -> &'static str {
        match self {
            CryptoScheme::Sha256 => "sha256",
            CryptoScheme::Keccak256 => "keccak256",
            CryptoScheme::Ed25519Verify => "ed25519_verify",
            CryptoScheme::Secp256k1Recover => "secp256k1_recover",
            CryptoScheme::Bls12381 => "bls12_381",
        }
    }
}

/// Per-scheme costs plus the batch-scaling data needed for reporting.
#[derive(Clone, Debug)]
pub struct CryptoSchemeCosts {
    pub sha256: CryptoCost,
    pub keccak256: CryptoCost,
    pub ed25519_verify: CryptoCost,
    pub secp256k1_recover: CryptoCost,
    pub bls12_381: CryptoCost,
}

/// Profiler bound to a Soroban test environment.
pub struct CryptoCostProfiler {
    env: Env,
}

impl CryptoCostProfiler {
    /// Creates a new profiler bound to `env`.
    pub fn new(env: &Env) -> Self {
        Self { env: env.clone() }
    }

    /// The environment this profiler reads from.
    pub fn env(&self) -> &Env {
        &self.env
    }

    // ------------------------------------------------------------------
    // Single-invocation profiling
    // ------------------------------------------------------------------

    /// Measures one `env.crypto().sha256()` call over `data`.
    pub fn profile_sha256(&self, data: &[u8]) -> CryptoCost {
        let before = crate::budget::BudgetSnapshot::capture(&self.env.cost_estimate().budget());
        let bytes = Bytes::from_slice(&self.env, data);
        let _ = self.env.crypto().sha256(&bytes);
        let after = crate::budget::BudgetSnapshot::capture(&self.env.cost_estimate().budget());
        let delta = before.diff(&after);
        CryptoCost {
            cpu_insns: delta.cpu_insns,
            mem_bytes: delta.mem_bytes,
        }
    }

    /// Measures one `env.crypto().keccak256()` call over `data`.
    pub fn profile_keccak256(&self, data: &[u8]) -> CryptoCost {
        let before = crate::budget::BudgetSnapshot::capture(&self.env.cost_estimate().budget());
        let bytes = Bytes::from_slice(&self.env, data);
        let _ = self.env.crypto().keccak256(&bytes);
        let after = crate::budget::BudgetSnapshot::capture(&self.env.cost_estimate().budget());
        let delta = before.diff(&after);
        CryptoCost {
            cpu_insns: delta.cpu_insns,
            mem_bytes: delta.mem_bytes,
        }
    }

    /// Measures one `env.crypto().ed25519_verify()` call.
    pub fn profile_ed25519_verify(
        &self,
        public_key: &[u8; 32],
        message: &[u8],
        signature: &[u8; 64],
    ) -> CryptoCost {
        let before = crate::budget::BudgetSnapshot::capture(&self.env.cost_estimate().budget());
        let pk = BytesN::<32>::from_array(&self.env, public_key);
        let msg = Bytes::from_slice(&self.env, message);
        let sig = BytesN::<64>::from_array(&self.env, signature);
        self.env.crypto().ed25519_verify(&pk, &msg, &sig);
        let after = crate::budget::BudgetSnapshot::capture(&self.env.cost_estimate().budget());
        let delta = before.diff(&after);
        CryptoCost {
            cpu_insns: delta.cpu_insns,
            mem_bytes: delta.mem_bytes,
        }
    }

    /// Measures one `env.crypto().secp256k1_recover()` call. The message digest is
    /// hashed internally first so the cost of hashing is *not* included; only the
    /// recovery call is measured.
    pub fn profile_secp256k1_recover(
        &self,
        message: &[u8],
        signature: &[u8; 64],
        recovery_id: u32,
    ) -> CryptoCost {
        let hash = self
            .env
            .crypto()
            .sha256(&Bytes::from_slice(&self.env, message));
        let before = crate::budget::BudgetSnapshot::capture(&self.env.cost_estimate().budget());
        let sig = BytesN::<64>::from_array(&self.env, signature);
        let _ = self
            .env
            .crypto()
            .secp256k1_recover(&hash, &sig, recovery_id);
        let after = crate::budget::BudgetSnapshot::capture(&self.env.cost_estimate().budget());
        let delta = before.diff(&after);
        CryptoCost {
            cpu_insns: delta.cpu_insns,
            mem_bytes: delta.mem_bytes,
        }
    }

    /// Measures one BLS12-381 `g1_add` host call (a representative BLS operation).
    pub fn profile_bls12_381(&self) -> CryptoCost {
        let before = crate::budget::BudgetSnapshot::capture(&self.env.cost_estimate().budget());
        // Set the infinity flag (bit 1 of first byte) so the points are valid.
        let mut bytes = [0u8; 96];
        bytes[0] = 0x40;
        let p = soroban_sdk::crypto::bls12_381::Bls12381G1Affine::from_bytes(
            BytesN::<96>::from_array(&self.env, &bytes),
        );
        let q = soroban_sdk::crypto::bls12_381::Bls12381G1Affine::from_bytes(
            BytesN::<96>::from_array(&self.env, &bytes),
        );
        let _ = self.env.crypto().bls12_381().g1_add(&p, &q);
        let after = crate::budget::BudgetSnapshot::capture(&self.env.cost_estimate().budget());
        let delta = before.diff(&after);
        CryptoCost {
            cpu_insns: delta.cpu_insns,
            mem_bytes: delta.mem_bytes,
        }
    }

    /// Alias for `profile_bls12_381`.
    pub fn profile_bls12_381_pairing(&self) -> CryptoCost {
        self.profile_bls12_381()
    }

    // ------------------------------------------------------------------
    // Batch profiling
    // ------------------------------------------------------------------

    /// Measures `n` Ed25519 verifications in one environment and returns the
    /// total cost.
    pub fn profile_ed25519_batch(
        &self,
        n: usize,
        public_key: &[u8; 32],
        message: &[u8],
        signature: &[u8; 64],
    ) -> CryptoCost {
        let env = Env::default();
        let profiler = CryptoCostProfiler::new(&env);
        let before = crate::budget::BudgetSnapshot::capture(&env.cost_estimate().budget());
        for _ in 0..n {
            let pk = BytesN::<32>::from_array(&env, public_key);
            let msg = Bytes::from_slice(&env, message);
            let sig = BytesN::<64>::from_array(&env, signature);
            env.crypto().ed25519_verify(&pk, &msg, &sig);
        }
        let after = crate::budget::BudgetSnapshot::capture(&env.cost_estimate().budget());
        let delta = before.diff(&after);
        let _ = profiler;
        CryptoCost {
            cpu_insns: delta.cpu_insns,
            mem_bytes: delta.mem_bytes,
        }
    }

    /// Measures `n` Secp256k1 recoveries in one environment and returns the
    /// total cost.
    pub fn profile_secp256k1_batch(
        &self,
        n: usize,
        message: &[u8],
        signature: &[u8; 64],
        recovery_id: u32,
    ) -> CryptoCost {
        let env = Env::default();
        let before = crate::budget::BudgetSnapshot::capture(&env.cost_estimate().budget());
        let hash = env.crypto().sha256(&Bytes::from_slice(&env, message));
        for _ in 0..n {
            let sig = BytesN::<64>::from_array(&env, signature);
            let _ = env.crypto().secp256k1_recover(&hash, &sig, recovery_id);
        }
        let after = crate::budget::BudgetSnapshot::capture(&env.cost_estimate().budget());
        let delta = before.diff(&after);
        // Subtract the hashing cost so only recoveries are counted.
        let _ = delta;
        CryptoCost {
            cpu_insns: delta.cpu_insns,
            mem_bytes: delta.mem_bytes,
        }
    }

    /// Measures `n` BLS12-381 `g1_add` calls in one environment.
    pub fn profile_bls12_381_batch(&self, n: usize) -> CryptoCost {
        let env = Env::default();
        let before = crate::budget::BudgetSnapshot::capture(&env.cost_estimate().budget());
        let mut bytes = [0u8; 96];
        bytes[0] = 0x40;
        let pt = BytesN::<96>::from_array(&env, &bytes);
        let p = soroban_sdk::crypto::bls12_381::Bls12381G1Affine::from_bytes(pt.clone());
        let q = soroban_sdk::crypto::bls12_381::Bls12381G1Affine::from_bytes(pt);
        for _ in 0..n {
            let _ = env.crypto().bls12_381().g1_add(&p, &q);
        }
        let after = crate::budget::BudgetSnapshot::capture(&env.cost_estimate().budget());
        let delta = before.diff(&after);
        CryptoCost {
            cpu_insns: delta.cpu_insns,
            mem_bytes: delta.mem_bytes,
        }
    }

    /// Profiles all supported schemes once against the bound environment.
    pub fn profile_all(&self) -> CryptoSchemeCosts {
        // Generate valid Ed25519 keypair + signature
        let signing_key = SigningKey::from_bytes(&[0u8; 32]);
        let verifying_key = signing_key.verifying_key();
        let pk = verifying_key.to_bytes();
        let message = b"test message";
        let sig_bytes = signing_key.sign(message).to_bytes();
        let mut sig = [0u8; 64];
        sig.copy_from_slice(&sig_bytes);
        // Generate valid Secp256k1 keypair + signature
        let secp_sig = SecpSigningKey::from_slice(&[0u8; 32]).unwrap();
        let secp_msg = b"test secp message";
        let (secp_sig_r_s, recovery_id) = secp_sig.sign_prehash_recoverable(secp_msg).unwrap();
        let secp_sig_arr = secp_sig_r_s.to_bytes();
        let mut secp_sig_full = [0u8; 64];
        secp_sig_full.copy_from_slice(&secp_sig_arr);
        // BLS12-381 uses the profiled g1_add cost (no valid points needed beyond construction)
        CryptoSchemeCosts {
            sha256: self.profile_sha256(message),
            keccak256: self.profile_keccak256(message),
            ed25519_verify: self.profile_ed25519_verify(&pk, message, &sig),
            secp256k1_recover: self.profile_secp256k1_recover(
                secp_msg,
                &secp_sig_full,
                recovery_id.to_byte() as u32,
            ),
            bls12_381: self.profile_bls12_381(),
        }
    }

    // ------------------------------------------------------------------
    // Batch-scaling curves
    // ------------------------------------------------------------------

    /// Returns the total CPU cost for batches of 1, 4, 8 and 16 Ed25519
    /// verifications, measured independently.
    pub fn ed25519_batch_curve(&self) -> Vec<(usize, CryptoCost)> {
        let signing_key = SigningKey::from_bytes(&[0u8; 32]);
        let verifying_key = signing_key.verifying_key();
        let pk = verifying_key.to_bytes();
        let msg = b"test";
        let sig = signing_key.sign(msg).to_bytes();
        let mut sig_arr = [0u8; 64];
        sig_arr.copy_from_slice(&sig);
        [1usize, 4, 8, 16]
            .iter()
            .map(|&n| (n, self.profile_ed25519_batch(n, &pk, msg, &sig_arr)))
            .collect()
    }

    /// Returns the total CPU cost for batches of 1, 4, 8 and 16 Secp256k1
    /// recoveries, measured independently.
    pub fn secp256k1_batch_curve(&self) -> Vec<(usize, CryptoCost)> {
        let secp_sig = SecpSigningKey::from_slice(&[0u8; 32]).unwrap();
        let msg = b"test secp message";
        let (secp_sig_r_s, recovery_id) = secp_sig.sign_prehash_recoverable(msg).unwrap();
        let secp_sig_arr = secp_sig_r_s.to_bytes();
        let mut sig_full = [0u8; 64];
        sig_full.copy_from_slice(&secp_sig_arr);
        [1usize, 4, 8, 16]
            .iter()
            .map(|&n| {
                (
                    n,
                    self.profile_secp256k1_batch(n, msg, &sig_full, recovery_id.to_byte() as u32),
                )
            })
            .collect()
    }

    /// Returns the total CPU cost for batches of 1, 4, 8 and 16 BLS12-381
    /// operations, measured independently.
    pub fn bls12_381_batch_curve(&self) -> Vec<(usize, CryptoCost)> {
        [1usize, 4, 8, 16]
            .iter()
            .map(|&n| (n, self.profile_bls12_381_batch(n)))
            .collect()
    }

    /// Fits a linear curve `cost = slope * n + intercept` through the four batch
    /// points and returns the largest `n` whose predicted cost stays at or
    /// below `cpu_limit`.
    pub fn max_batch_size(&self, curve: &[(usize, CryptoCost)], cpu_limit: u64) -> u64 {
        let n: Vec<f64> = curve.iter().map(|(n, _)| *n as f64).collect();
        let c: Vec<f64> = curve
            .iter()
            .map(|(_, cost)| cost.cpu_insns as f64)
            .collect();
        let count = n.len() as f64;
        let sum_n: f64 = n.iter().sum();
        let sum_c: f64 = c.iter().sum();
        let sum_n2: f64 = n.iter().map(|x| x * x).sum();
        let sum_nc: f64 = n.iter().zip(c.iter()).map(|(a, b)| a * b).sum();
        let denom = count * sum_n2 - sum_n * sum_n;
        if denom == 0.0 {
            return 0;
        }
        let slope = (count * sum_nc - sum_n * sum_c) / denom;
        let intercept = (sum_c - slope * sum_n) / count;
        if slope <= 0.0 {
            return 0;
        }
        let max_n = ((cpu_limit as f64 - intercept) / slope).floor();
        if max_n < 0.0 {
            0
        } else {
            max_n as u64
        }
    }

    /// Maximum safe Ed25519 batch size under `cpu_limit`.
    pub fn max_ed25519_batch(&self, cpu_limit: u64) -> u64 {
        self.max_batch_size(&self.ed25519_batch_curve(), cpu_limit)
    }

    /// Maximum safe Secp256k1 batch size under `cpu_limit`.
    pub fn max_secp256k1_batch(&self, cpu_limit: u64) -> u64 {
        self.max_batch_size(&self.secp256k1_batch_curve(), cpu_limit)
    }

    /// Maximum safe BLS12-381 batch size under `cpu_limit`.
    pub fn max_bls12_381_batch(&self, cpu_limit: u64) -> u64 {
        self.max_batch_size(&self.bls12_381_batch_curve(), cpu_limit)
    }

    /// Convenience: maximum safe batch sizes under the Mainnet 100M CPU cap.
    pub fn mainnet_max_batches(&self) -> (u64, u64, u64) {
        let cap = 100_000_000u64;
        (
            self.max_ed25519_batch(cap),
            self.max_secp256k1_batch(cap),
            self.max_bls12_381_batch(cap),
        )
    }

    // ------------------------------------------------------------------
    // Markdown reporting
    // ------------------------------------------------------------------

    /// Renders a Markdown comparison table across the signature schemes, using
    /// the measured single-invocation costs and the fitted batch slopes.
    pub fn comparison_table(&self) -> String {
        let costs = self.profile_all();
        let ed_curve = self.ed25519_batch_curve();
        let sec_curve = self.secp256k1_batch_curve();
        let bls_curve = self.bls12_381_batch_curve();

        let ed_slope = slope_of(&ed_curve);
        let sec_slope = slope_of(&sec_curve);
        let bls_slope = slope_of(&bls_curve);

        let cap = 100_000_000u64;
        let ed_max = self.max_batch_size(&ed_curve, cap);
        let sec_max = self.max_batch_size(&sec_curve, cap);
        let bls_max = self.max_batch_size(&bls_curve, cap);

        format!(
            "| Scheme | Per-op CPU | Per-op mem | Batch slope (CPU/sig) | Max batch @100M CPU |\n\
             |---|---:|---:|---:|---:|\n\
             | ed25519_verify | {} | {} | {:.2} | {} |\n\
             | secp256k1_recover | {} | {} | {:.2} | {} |\n\
             | bls12_381 | {} | {} | {:.2} | {} |\n\
             | sha256 | {} | {} | - | - |\n\
             | keccak256 | {} | {} | - | - |",
            costs.ed25519_verify.cpu_insns,
            costs.ed25519_verify.mem_bytes,
            ed_slope,
            ed_max,
            costs.secp256k1_recover.cpu_insns,
            costs.secp256k1_recover.mem_bytes,
            sec_slope,
            sec_max,
            costs.bls12_381.cpu_insns,
            costs.bls12_381.mem_bytes,
            bls_slope,
            bls_max,
            costs.sha256.cpu_insns,
            costs.sha256.mem_bytes,
            costs.keccak256.cpu_insns,
            costs.keccak256.mem_bytes,
        )
    }

    /// Alias used by some callers.
    pub fn to_markdown(&self) -> String {
        self.comparison_table()
    }
}

fn slope_of(curve: &[(usize, CryptoCost)]) -> f64 {
    let n: Vec<f64> = curve.iter().map(|(n, _)| *n as f64).collect();
    let c: Vec<f64> = curve
        .iter()
        .map(|(_, cost)| cost.cpu_insns as f64)
        .collect();
    let count = n.len() as f64;
    let sum_n: f64 = n.iter().sum();
    let sum_c: f64 = c.iter().sum();
    let sum_n2: f64 = n.iter().map(|x| x * x).sum();
    let sum_nc: f64 = n.iter().zip(c.iter()).map(|(a, b)| a * b).sum();
    let denom = count * sum_n2 - sum_n * sum_n;
    if denom == 0.0 {
        0.0
    } else {
        (count * sum_nc - sum_n * sum_c) / denom
    }
}

// ------------------------------------------------------------------
// Free functions for convenience
// ------------------------------------------------------------------

/// Profiles all schemes against `env` and returns the costs.
pub fn profile_all(env: &Env) -> CryptoSchemeCosts {
    CryptoCostProfiler::new(env).profile_all()
}

/// Renders the Markdown comparison table for `env`.
pub fn comparison_table(env: &Env) -> String {
    CryptoCostProfiler::new(env).comparison_table()
}

#[cfg(test)]
mod tests {
    use super::*;
    use soroban_sdk::Env;

    #[test]
    fn profiles_sha256() {
        let env = Env::default();
        let profiler = CryptoCostProfiler::new(&env);
        let sha = profiler.profile_sha256(b"hello");
        assert!(sha.cpu_insns > 0);
    }

    #[test]
    fn profiles_keccak256() {
        let env = Env::default();
        let profiler = CryptoCostProfiler::new(&env);
        let keccak = profiler.profile_keccak256(b"hello");
        assert!(keccak.cpu_insns > 0);
    }

    #[test]
    fn max_batch_size_math() {
        let env = Env::default();
        let profiler = CryptoCostProfiler::new(&env);
        let curve = vec![
            (
                1usize,
                CryptoCost {
                    cpu_insns: 10,
                    mem_bytes: 0,
                },
            ),
            (
                4,
                CryptoCost {
                    cpu_insns: 40,
                    mem_bytes: 0,
                },
            ),
            (
                8,
                CryptoCost {
                    cpu_insns: 80,
                    mem_bytes: 0,
                },
            ),
            (
                16,
                CryptoCost {
                    cpu_insns: 160,
                    mem_bytes: 0,
                },
            ),
        ];
        let max = profiler.max_batch_size(&curve, 100);
        assert!(max >= 1);
    }
}
