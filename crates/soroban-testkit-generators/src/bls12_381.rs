//! Proptest strategies for BLS12-381 curve points, scalars and pairing payloads.

use proptest::prelude::*;
use soroban_sdk::{BytesN, Env};

/// BLS12-381 scalar field order `r` (big-endian).
pub const BLS_SCALAR_MODULUS: [u8; 32] = [
    0x73, 0xed, 0xa7, 0x53, 0x29, 0x9d, 0x7d, 0x48, 0x33, 0x39, 0xd8, 0x08, 0x09, 0xa1, 0xd8, 0x05,
    0x53, 0xbd, 0xa4, 0x02, 0xff, 0xfe, 0x5b, 0xfe, 0xff, 0xff, 0xff, 0xff, 0x00, 0x00, 0x00, 0x01,
];

/// Compressed G1 point length in bytes.
pub const BLS_G1_COMPRESSED_LEN: usize = 48;
/// Uncompressed G1 point length in bytes (`BytesN<96>`).
pub const BLS_G1_UNCOMPRESSED_LEN: usize = 96;
/// Compressed G2 point length in bytes.
pub const BLS_G2_COMPRESSED_LEN: usize = 96;
/// Uncompressed G2 point length in bytes (`BytesN<192>`).
pub const BLS_G2_UNCOMPRESSED_LEN: usize = 192;

/// Reason a generated BLS encoding is malformed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MalformedReason {
    WrongLength,
    AllOnes,
    NonCanonicalField,
    OffCurve,
}

/// A malformed BLS point encoding.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MalformedBlsPoint {
    pub bytes: Vec<u8>,
    pub reason: MalformedReason,
}

/// A multi-scalar multiplication batch payload.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlsMsmBatch {
    pub points: Vec<[u8; BLS_G1_UNCOMPRESSED_LEN]>,
    pub scalars: Vec<[u8; 32]>,
}

fn hex_to_bytes<const N: usize>(hex: &str) -> [u8; N] {
    let mut out = [0u8; N];
    let bytes = hex.as_bytes();
    assert_eq!(bytes.len(), N * 2, "hex length mismatch");
    for index in 0..N {
        let high = (bytes[index * 2] as char).to_digit(16).unwrap() as u8;
        let low = (bytes[index * 2 + 1] as char).to_digit(16).unwrap() as u8;
        out[index] = (high << 4) | low;
    }
    out
}

fn g1_generator() -> [u8; BLS_G1_UNCOMPRESSED_LEN] {
    hex_to_bytes::<96>(concat!(
        "17f1d3a73197d7942695638c4fa9ac0fc3688c4f9774b905a14e3a3f171bac58",
        "6c55e83ff97a1aeffb3af00adb22c6bb",
        "08b3f481e3aaa0f1a09e30ed741d8ae4fcf5e095d5d00af600db18cb2c04b3ed",
        "d03cc744a2888ae40caa232946c5e7e1"
    ))
}

/// Generates a 32-byte BLS scalar, weighted towards `0`, `1`, `r - 1` and
/// overflow values `>= r`.
pub fn bls_scalar_bytes() -> impl Strategy<Value = [u8; 32]> {
    let mut r_minus_one = BLS_SCALAR_MODULUS;
    r_minus_one[31] -= 1;
    let mut overflow = BLS_SCALAR_MODULUS;
    overflow[31] += 1;
    prop_oneof![
        1 => Just([0u8; 32]),
        1 => {
            let mut one = [0u8; 32];
            one[31] = 1;
            Just(one)
        },
        1 => Just(r_minus_one),
        1 => Just(overflow),
        1 => Just([0xffu8; 32]),
        4 => any::<[u8; 32]>(),
    ]
}

/// Generates a 96-byte uncompressed G1 point encoding, including the identity
/// (all-zero) encoding and the canonical generator.
pub fn bls_g1_point_bytes() -> impl Strategy<Value = [u8; BLS_G1_UNCOMPRESSED_LEN]> {
    let generator = g1_generator();
    prop_oneof![
        1 => Just([0u8; BLS_G1_UNCOMPRESSED_LEN]),
        1 => Just(generator),
        4 => any::<[u8; BLS_G1_UNCOMPRESSED_LEN]>(),
    ]
}

/// Generates a 192-byte uncompressed G2 point encoding, including the identity
/// (all-zero) encoding.
pub fn bls_g2_point_bytes() -> impl Strategy<Value = [u8; BLS_G2_UNCOMPRESSED_LEN]> {
    prop_oneof![
        1 => Just([0u8; BLS_G2_UNCOMPRESSED_LEN]),
        4 => any::<[u8; BLS_G2_UNCOMPRESSED_LEN]>(),
    ]
}

/// Generates targeted malformed or off-curve BLS point encodings.
pub fn malformed_bls_point_bytes() -> impl Strategy<Value = MalformedBlsPoint> {
    prop_oneof![
        1 => proptest::sample::select(vec![0usize, 47, 95, 97, 191, 193]).prop_map(|len| {
            MalformedBlsPoint {
                bytes: vec![0u8; len],
                reason: MalformedReason::WrongLength,
            }
        }),
        1 => Just(MalformedBlsPoint {
            bytes: vec![0xffu8; BLS_G1_UNCOMPRESSED_LEN],
            reason: MalformedReason::AllOnes,
        }),
        1 => {
            let mut bytes = vec![0u8; BLS_G1_UNCOMPRESSED_LEN];
            bytes[0] = 0xff;
            bytes[1] = 0xff;
            Just(MalformedBlsPoint {
                bytes,
                reason: MalformedReason::NonCanonicalField,
            })
        },
        1 => {
            let mut bytes = vec![0u8; BLS_G2_UNCOMPRESSED_LEN];
            bytes[0] = 0xff;
            Just(MalformedBlsPoint {
                bytes,
                reason: MalformedReason::OffCurve,
            })
        },
    ]
}

/// Generates a multi-scalar multiplication batch of `1..=max_len` G1 points
/// paired with scalars.
pub fn bls_msm_batch(max_len: usize) -> impl Strategy<Value = BlsMsmBatch> {
    let max = max_len.max(1);
    (
        proptest::collection::vec(bls_g1_point_bytes(), 1..=max),
        proptest::collection::vec(bls_scalar_bytes(), 1..=max),
    )
        .prop_map(|(points, scalars)| {
            let len = points.len().min(scalars.len());
            BlsMsmBatch {
                points: points.into_iter().take(len).collect(),
                scalars: scalars.into_iter().take(len).collect(),
            }
        })
}

/// Converts a 96-byte G1 encoding into `BytesN<96>`.
pub fn g1_bytes_n(env: &Env, bytes: &[u8; BLS_G1_UNCOMPRESSED_LEN]) -> BytesN<96> {
    BytesN::from_array(env, bytes)
}

/// Converts a 192-byte G2 encoding into `BytesN<192>`.
pub fn g2_bytes_n(env: &Env, bytes: &[u8; BLS_G2_UNCOMPRESSED_LEN]) -> BytesN<192> {
    BytesN::from_array(env, bytes)
}

/// Converts a 32-byte scalar into `BytesN<32>`.
pub fn scalar_bytes_n(env: &Env, bytes: &[u8; 32]) -> BytesN<32> {
    BytesN::from_array(env, bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::strategy::{Strategy as _, ValueTree as _};
    use proptest::test_runner::TestRunner;

    #[test]
    fn scalars_cover_boundary_values() {
        let mut runner = TestRunner::deterministic();
        let mut saw_zero = false;
        let mut saw_one = false;
        let mut saw_r_minus_one = false;
        let mut saw_overflow = false;
        for _ in 0..200 {
            let scalar = bls_scalar_bytes().new_tree(&mut runner).unwrap().current();
            if scalar == [0u8; 32] {
                saw_zero = true;
            }
            let mut one = [0u8; 32];
            one[31] = 1;
            if scalar == one {
                saw_one = true;
            }
            let mut r_minus_one = BLS_SCALAR_MODULUS;
            r_minus_one[31] -= 1;
            if scalar == r_minus_one {
                saw_r_minus_one = true;
            }
            if scalar >= BLS_SCALAR_MODULUS {
                saw_overflow = true;
            }
        }
        assert!(saw_zero && saw_one && saw_r_minus_one && saw_overflow);
    }

    #[test]
    fn point_encodings_round_trip_into_bytes_n() {
        let env = Env::default();
        let mut runner = TestRunner::deterministic();
        for _ in 0..20 {
            let g1 = bls_g1_point_bytes()
                .new_tree(&mut runner)
                .unwrap()
                .current();
            assert_eq!(g1.len(), BLS_G1_UNCOMPRESSED_LEN);
            let wrapped = g1_bytes_n(&env, &g1);
            assert_eq!(wrapped.to_array(), g1);

            let g2 = bls_g2_point_bytes()
                .new_tree(&mut runner)
                .unwrap()
                .current();
            assert_eq!(g2.len(), BLS_G2_UNCOMPRESSED_LEN);
            let wrapped = g2_bytes_n(&env, &g2);
            assert_eq!(wrapped.to_array(), g2);

            let scalar = bls_scalar_bytes().new_tree(&mut runner).unwrap().current();
            let wrapped = scalar_bytes_n(&env, &scalar);
            assert_eq!(wrapped.to_array(), scalar);
        }
    }

    #[test]
    fn malformed_points_and_msm_batches_are_well_formed() {
        let mut runner = TestRunner::deterministic();
        let mut reasons = Vec::new();
        for _ in 0..100 {
            let malformed = malformed_bls_point_bytes()
                .new_tree(&mut runner)
                .unwrap()
                .current();
            if !reasons.contains(&malformed.reason) {
                reasons.push(malformed.reason);
            }
            if malformed.reason == MalformedReason::WrongLength {
                assert!(!matches!(
                    malformed.bytes.len(),
                    BLS_G1_UNCOMPRESSED_LEN | BLS_G2_UNCOMPRESSED_LEN
                ));
            }
        }
        assert_eq!(reasons.len(), 4);

        for _ in 0..20 {
            let batch = bls_msm_batch(4).new_tree(&mut runner).unwrap().current();
            assert!(!batch.points.is_empty() && batch.points.len() <= 4);
            assert_eq!(batch.points.len(), batch.scalars.len());
            assert!(batch
                .points
                .iter()
                .all(|point| point.len() == BLS_G1_UNCOMPRESSED_LEN));
        }
    }
}
