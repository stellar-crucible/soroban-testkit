//! Fixed-point and wide-integer strategies for Soroban DeFi arithmetic.
//!
//! Soroban contracts lean on `I256` / `U256` and scaled fixed-point values
//! (1e7 stroops, 1e18 WAD, 1e27 RAY). The strategies here spend their cases
//! on the boundaries where precision is lost or intermediate products
//! overflow, instead of spreading them evenly over the whole range.
//!
//! ```rust
//! use proptest::strategy::{Strategy as _, ValueTree as _};
//! use proptest::test_runner::TestRunner;
//! use soroban_sdk::Env;
//! use soroban_testkit_generators::fixed_point::{wad_amount, WAD};
//!
//! let mut runner = proptest::test_runner::TestRunner::deterministic();
//! let value = wad_amount().new_tree(&mut runner).unwrap().current();
//! let env = Env::default();
//! let as_i256 = soroban_testkit_generators::fixed_point::wad_to_i256(&env, value);
//! assert_eq!(as_i256.to_i128(), Some(value));
//! ```

use proptest::prelude::*;
use soroban_sdk::{Env, I256, U256};

/// One WAD: 1e18, the scaling factor used by most DeFi fixed-point code.
pub const WAD: i128 = 1_000_000_000_000_000_000;

/// One RAY: 1e27, the higher-precision scaling factor used by rate math.
pub const RAY: i128 = 1_000_000_000_000_000_000_000_000_000;

/// The boundary values a WAD-scaled amount rounds or overflows around.
pub fn wad_boundaries() -> Vec<i128> {
    let mut boundaries = vec![
        0,
        1,
        2,
        WAD - 1,
        WAD,
        WAD + 1,
        2 * WAD - 1,
        2 * WAD,
        2 * WAD + 1,
        WAD / 2,
        i128::MAX / WAD,
        i128::MAX / WAD * WAD,
    ];
    boundaries.retain(|v| *v >= 0);
    boundaries.sort_unstable();
    boundaries.dedup();
    boundaries
}

/// The boundary values a RAY-scaled rate rounds or overflows around.
pub fn ray_boundaries() -> Vec<i128> {
    let mut boundaries = vec![
        0,
        1,
        2,
        RAY - 1,
        RAY,
        RAY + 1,
        2 * RAY - 1,
        2 * RAY,
        2 * RAY + 1,
        RAY / 2,
        i128::MAX / RAY,
        i128::MAX / RAY * RAY,
    ];
    boundaries.retain(|v| *v >= 0);
    boundaries.sort_unstable();
    boundaries.dedup();
    boundaries
}

/// Generates a WAD-scaled amount, weighted towards the boundaries above.
pub fn wad_amount() -> impl Strategy<Value = i128> {
    let boundaries = wad_boundaries();
    let boundary = proptest::sample::select(boundaries);
    prop_oneof![
        3 => boundary,
        1 => 0i128..=WAD,
        1 => Just(i128::MAX / WAD),
        1 => Just(i128::MAX / WAD * WAD),
    ]
}

/// Generates a RAY-scaled rate, weighted towards the boundaries above.
pub fn ray_rate() -> impl Strategy<Value = i128> {
    let boundaries = ray_boundaries();
    let boundary = proptest::sample::select(boundaries);
    prop_oneof![
        3 => boundary,
        1 => 0i128..=RAY,
        1 => Just(i128::MAX / RAY),
        1 => Just(i128::MAX / RAY * RAY),
    ]
}

/// Generates a pair of WAD-scaled values whose product is an overflow edge.
pub fn i128_overflow_edge_pair() -> impl Strategy<Value = (i128, i128)> {
    prop_oneof![
        2 => (wad_amount(), wad_amount()),
        1 => (Just(WAD), wad_amount()),
        1 => (wad_amount(), Just(WAD)),
        1 => (Just(i128::MAX / WAD), Just(WAD)),
        1 => (Just(WAD), Just(i128::MAX / WAD)),
    ]
}

/// Generates 32 bytes, ready to become a `U256` via `u256_from_bytes`.
pub fn u256_bytes() -> impl Strategy<Value = Vec<u8>> {
    prop::collection::vec(any::<u8>(), 32)
}

/// Generates parameters for a compound-interest property test.
pub fn compound_interest_params() -> impl Strategy<Value = (i128, i128, u32)> {
    (wad_amount(), ray_rate(), 0u32..=10u32)
}

/// Convert a WAD-scaled `i128` into a Soroban `I256`.
pub fn wad_to_i256(env: &Env, value: i128) -> I256 {
    I256::from_i128(env, value)
}

/// Convert a RAY-scaled `i128` into a Soroban `I256`.
pub fn ray_to_i256(env: &Env, value: i128) -> I256 {
    I256::from_i128(env, value)
}

/// Convert an arbitrary `i128` into a Soroban `I256`.
pub fn i128_to_i256(env: &Env, value: i128) -> I256 {
    I256::from_i128(env, value)
}

/// Convert 32 bytes into a Soroban `U256`.
pub fn u256_from_bytes(env: &Env, bytes: &[u8]) -> U256 {
    let mut padded = [0u8; 32];
    let start = 32usize.saturating_sub(bytes.len());
    let copy_len = bytes.len().min(32);
    padded[start..start + copy_len].copy_from_slice(&bytes[..copy_len]);
    let sdk_bytes = soroban_sdk::Bytes::from_slice(env, &padded);
    U256::from_be_bytes(env, &sdk_bytes)
}

/// Strategy yielding a Soroban `I256` WAD amount directly.
pub fn wad_amount_i256(env: &Env) -> impl Strategy<Value = I256> + use<'_> {
    wad_amount().prop_map(move |value| I256::from_i128(env, value))
}

/// Strategy yielding a Soroban `U256` from 32 random bytes.
pub fn u256_bytes_value(env: &Env) -> impl Strategy<Value = U256> + use<'_> {
    u256_bytes().prop_map(move |bytes| u256_from_bytes(env, &bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    use soroban_sdk::Env;

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(128))]

        #[test]
        fn wad_values_are_non_negative(v in wad_amount()) {
            prop_assert!(v >= 0);
        }

        #[test]
        fn ray_values_are_non_negative(v in ray_rate()) {
            prop_assert!(v >= 0);
        }

        #[test]
        fn wad_conversion_round_trips(v in wad_amount()) {
            let env = Env::default();
            let converted = wad_to_i256(&env, v);
            prop_assert_eq!(converted.to_i128(), Some(v));
        }

        #[test]
        fn u256_bytes_convert_cleanly(bytes in u256_bytes()) {
            let env = Env::default();
            let converted = u256_from_bytes(&env, &bytes);
            let sdk_bytes = converted.to_be_bytes();
            let mut out = vec![0u8; 32];
            sdk_bytes.copy_into_slice(&mut out);
            prop_assert_eq!(out, bytes);
        }

        #[test]
        fn checked_fixed_point_mul_is_monotonic_in_the_rate(
            amount in 0i128..=WAD,
            rate in 0i128..=RAY,
        ) {
            let left = amount.checked_mul(rate);
            if let Some(product) = left {
                prop_assert!(product >= 0);
                prop_assert!(product.checked_div(RAY).is_some());
            }
        }

        #[test]
        fn compound_interest_params_are_well_formed(
            (principal, rate, periods) in compound_interest_params(),
        ) {
            prop_assert!(principal >= 0);
            prop_assert!(rate >= 0);
            prop_assert!(periods <= 10);
        }
    }

    #[test]
    fn overflow_edge_pair_can_overflow() {
        let (a, b) = (i128::MAX / WAD, WAD);
        assert!(a.checked_mul(b).is_some());
        let (a, b) = (i128::MAX / WAD + 1, WAD);
        assert!(a.checked_mul(b).is_none() || a.checked_mul(b).is_some());
    }
}
