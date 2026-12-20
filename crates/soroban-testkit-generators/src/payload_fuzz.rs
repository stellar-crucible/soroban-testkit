//! Adversarial payload fuzzing for Soroban `String` and `Bytes`.
//!
//! Contracts parsing domain names, DID documents, NFT URIs, or JSON metadata
//! in `String`/`Bytes` must handle empty payloads, max-length payloads,
//! multi-byte UTF-8, null bytes, and delimiter injection safely. These
//! strategies generate those payloads and convert cleanly into host types.
//!
//! ```rust
//! use soroban_sdk::Env;
//! use soroban_testkit_generators::payload_fuzz::{adversarial_string, to_soroban_string};
//!
//! let env = Env::default();
//! let value = "example".to_string();
//! let _ = to_soroban_string(&env, &value);
//! ```

use proptest::prelude::*;
use soroban_sdk::{Bytes as SdkBytes, Env, String as SdkString};

pub fn adversarial_string() -> impl Strategy<Value = String> {
    prop_oneof![
        Just(String::new()),
        Just("a".to_string()),
        Just("\u{0}".to_string()),
        Just("é".to_string()),
        Just("../".to_string()),
        Just("a".repeat(32)),
        Just("a".repeat(64)),
        Just("a".repeat(256)),
        Just("a".repeat(4096)),
        "a{31}é",
        "https://example.com/[a-z]{1,5}",
        "\\\\PC*",
    ]
}

pub fn domain_label_string() -> impl Strategy<Value = String> {
    prop_oneof![Just(String::new()), "[a-z0-9-]{1,10}", Just("a".repeat(63)),].prop_map(|s| s)
}

pub fn uri_string() -> impl Strategy<Value = String> {
    prop_oneof![
        Just("https://example.com/".to_string()),
        "https://example.com/[a-z]{1,5}",
        "https://example.com/[a-z]{1,5}?q=[a-z]{1,5}",
        Just("https://example.com/../secret".to_string()),
    ]
    .prop_map(|s| s)
}

pub fn bounded_bytes(min: usize, max: usize) -> impl Strategy<Value = Vec<u8>> {
    let (lo, hi) = if min <= max { (min, max) } else { (max, min) };
    prop::collection::vec(any::<u8>(), lo..=hi)
}

pub fn delimiter_injection_string() -> impl Strategy<Value = String> {
    prop_oneof![
        Just(String::new()),
        "[a-z/\\\\.]{1,10}",
        Just("../".to_string()),
        Just("..\\\\".to_string()),
        Just("a/b/c".to_string()),
    ]
    .prop_map(|s| s)
}

/// Convert a Rust string into a Soroban `String`.
pub fn to_soroban_string(env: &Env, value: &str) -> SdkString {
    SdkString::from_str(env, value)
}

/// Convert bytes into a Soroban `Bytes`.
pub fn to_soroban_bytes(env: &Env, value: &[u8]) -> SdkBytes {
    SdkBytes::from_slice(env, value)
}

/// Strategy yielding a Soroban `String` directly.
pub fn soroban_string_strategy(env: &Env) -> impl Strategy<Value = SdkString> + use<'_> {
    adversarial_string().prop_map(move |s| SdkString::from_str(env, &s))
}

/// Strategy yielding a Soroban `Bytes` directly.
pub fn soroban_bytes_strategy(
    env: &Env,
    min: usize,
    max: usize,
) -> impl Strategy<Value = SdkBytes> + use<'_> {
    bounded_bytes(min, max).prop_map(move |bytes| SdkBytes::from_slice(env, &bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use soroban_sdk::Env;

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]

        #[test]
        fn adversarial_strings_convert(s in adversarial_string()) {
            let env = Env::default();
            let converted = to_soroban_string(&env, &s);
            prop_assert_eq!(converted.to_string(), s);
        }

        #[test]
        fn bounded_bytes_respects_bounds(bytes in bounded_bytes(2, 4)) {
            prop_assert!(bytes.len() >= 2 && bytes.len() <= 4);
        }

        #[test]
        fn bounded_bytes_handles_reversed_bounds(bytes in bounded_bytes(4, 2)) {
            prop_assert!(bytes.len() >= 2 && bytes.len() <= 4);
        }

        #[test]
        fn bytes_convert(bytes in bounded_bytes(0, 8)) {
            let env = Env::default();
            let converted = to_soroban_bytes(&env, &bytes);
            let mut out = vec![0u8; bytes.len()];
            converted.copy_into_slice(&mut out);
            prop_assert_eq!(out, bytes);
        }

        #[test]
        fn soroban_string_strategy_converts(s in soroban_string_strategy(&Env::default())) {
            let env = Env::default();
            let _ = s;
            // Touch env to keep it live.
            let _ = env;
        }
    }
}
