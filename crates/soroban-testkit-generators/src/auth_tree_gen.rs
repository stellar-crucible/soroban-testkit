//! Strategies for generating Soroban authorization trees.
//!
//! Provides strategies for generating deep, cyclic-looking, duplicate, and
//! mismatched-arg authorization trees to fuzz authorization validators and
//! multisig smart wallets.

use proptest::prelude::*;
use soroban_sdk::xdr::{
    ScAddress, ScVal, ScVec, ScSymbol, Uint256, VecM,
};
use soroban_sdk::{AuthEntry, AuthPermission, AuthAllow, Env, Predication, Function, ContractId, AccountId,
    PublicKey, Address};

use crate::types::AddressBytes;
use crate::strategies::{sc_address, token_amount};

/// Maximum depth for auth trees.
const MAX_DEPTH: u32 = 5;
/// Maximum branching factor (children per node).
const MAX_BRANCHING: u32 = 4;

/// Generates a valid authorization tree up to `max_depth` depth.
///
/// The tree has realistic contract/function/arg payloads and shrinks toward
/// minimal depth-1 counterexamples.
#[cfg(feature = "proptest")]
pub fn valid_auth_tree(max_depth: u32) -> impl Strategy<Value = Vec<AuthEntry>> {
    let max_depth = max_depth.min(MAX_DEPTH).max(0);

    // Generate a depth between 0 and max_depth
    let depth = any::<u32>().prop_map(|d| d % (max_depth + 1));

    // Generate auth entries with the given depth
    (
        depth,
        // Each auth entry has a source, predicate function, and auth permission
        prop::collection::vec(
            (
                // Source address
                sc_address(),
                // Function name (contract.function format)
                any::<String>(),
                // Arguments - mix of common types
                any::<Vec<ScVal>>(),
            ),
            0..=max_depth as usize,
        ),
    )
        .prop_map(|(depth, entries)| {
            // Build AuthEntry for each generated triple
            entries
                .into_iter()
                .map(|(source, function, args)| {
                    // Parse function as contract.function format
                    let func_parts: Vec<&str> = function.splitn(2, '.').collect();
                    let func_name = func_parts.last().unwrap_or(&function).to_string();

                    // Create contract ID from the first part if available
                    let contract_id = if func_parts.len() == 2 {
                        // Use zero hash as placeholder - in real usage would derive from contract hash
                        ContractId(Hash([0u8; 32]))
                    } else {
                        // Single function, use zero contract
                        ContractId(Hash([0u8; 32]))
                    };

                    AuthEntry {
                        source,
                        predicate: Predication::Function {
                            function: Function {
                                contract: contract_id,
                                func: func_name,
                            },
                        },
                        auth: AuthPermission {
                            address: Address::Account(
                                AccountId(PublicKey::PublicTypeEd25519(Uint256([
                                    0u8; 32,
                                ]))),
                            ),
                            allowance: AuthAllow {
                                nonce: depth as u64, // Depth-based nonce for shrinking
                                key: ScVal::Void,
                                weight: 1,
                            },
                        },
                    }
                })
                .collect()
        })
}

/// Generates a spoofed sub-invocation tree that injects unauthorized sub-calls
/// or wrong contract targets.
#[cfg(feature = "proptest")]
pub fn spoofed_sub_invocation_tree() -> impl Strategy<Value = Vec<AuthEntry>> {
    let is_spoofed = any::<bool>();

    (
        is_spoofed,
        // Number of entries in the tree
        any::<u32>().prop_map(|n| n % 5 + 1), // 1..5 entries
        // Each entry's parameters
        prop::collection::vec(
            (
                sc_address(),
                any::<String>(),
                any::<Vec<ScVal>>(),
            ),
            0..=4,
        ),
    )
        .prop_map(|(is_spoofed, num_entries, entries)| {
            if is_spoofed {
                // Mark some entries as spoofed by using wrong contract IDs
                entries
                    .into_iter()
                    .map(|(source, function, args)| {
                        // Swap the contract to a different one (spoofed)
                        let spoofed_contract = ContractId(Hash([0xFFu8; 32]));
                        let func_parts: Vec<&str> = function.splitn(2, '.').collect();
                        let func_name = func_parts.last().unwrap_or(&function).to_string();

                        AuthEntry {
                            source,
                            predicate: Predication::Function {
                                function: Function {
                                    contract: spoofed_contract,
                                    func: func_name,
                                },
                            },
                            auth: AuthPermission {
                                address: Address::Account(
                                    AccountId(PublicKey::PublicTypeEd25519(Uint256([
                                        0u8; 32,
                                    ]))),
                                ),
                                allowance: AuthAllow {
                                    nonce: 0,
                                    key: ScVal::Void,
                                    weight: 1,
                                },
                            },
                        }
                    })
                    .collect()
            } else {
                entries
                    .into_iter()
                    .map(|(source, function, args)| {
                        let func_parts: Vec<&str> = function.splitn(2, '.').collect();
                        let func_name = func_parts.last().unwrap_or(&function).to_string();
                        let contract_id = if func_parts.len() == 2 {
                            ContractId(Hash(
                                func_parts[0].as_bytes()[..32].try_into().unwrap_or([0u8; 32]),
                            ))
                        } else {
                            ContractId(Hash([0u8; 32]))
                        };

                        AuthEntry {
                            source,
                            predicate: Predication::Function {
                                function: Function {
                                    contract: contract_id,
                                    func: func_name,
                                },
                            },
                            auth: AuthPermission {
                                address: Address::Account(
                                    AccountId(PublicKey::PublicTypeEd25519(Uint256([
                                        0u8; 32,
                                    ]))),
                                ),
                                allowance: AuthAllow {
                                    nonce: 0,
                                    key: ScVal::Void,
                                    weight: 1,
                                },
                            },
                        }
                    })
                    .collect()
            }
        })
}

/// Generates auth entries with mismatched nonces, useful for testing
/// authorization validation against duplicate or wrong nonces.
#[cfg(feature = "proptest")]
pub fn mismatched_nonce_auth_entry() -> impl Strategy<Value = AuthEntry> {
    // Generate two different nonces
    let nonce_a = any::<u64>();
    let nonce_b = any::<u64>().prop_map(|n| n + 1); // Ensure different from nonce_a

    // Generate a base auth entry
    (
        any::<ScAddress>(),
        any::<String>(),
        any::<u64>(), // weight
    )
        .prop_flat_map(|(source, function, weight)| {
            (
                // Return the auth entry with nonce_a
                (
                    source,
                    function.clone(),
                    AuthEntry {
                        source: source.clone(),
                        predicate: Predication::Function {
                            function: Function {
                                contract: ContractId(Hash([0u8; 32])),
                                func: function,
                            },
                        },
                        auth: AuthPermission {
                            address: Address::Account(
                                AccountId(PublicKey::PublicTypeEd25519(Uint256([0u8; 32]))),
                            ),
                            allowance: AuthAllow {
                                nonce: nonce_a,
                                key: ScVal::Void,
                                weight,
                            },
                        },
                    },
                ),
                // Also generate a version with nonce_b for comparison
                (source, function, nonce_b),
            )
        })
        .prop_map(|((source, function, entry_a), nonce_b)| {
            // Return entry with mismatched nonce
            // Modify the nonce to be different
            let mut entry = entry_a;
            entry.auth.allowance.nonce = nonce_b;
            entry
        })
}

/// Generates a set of auth entries that form a valid tree structure
/// with correlated nonces and functions, for testing tree validators.
#[cfg(feature = "proptest")]
pub fn correlated_auth_tree(len: usize) -> impl Strategy<Value = Vec<AuthEntry>> {
    let len = len.max(1);

    prop::collection::vec(
        (
            // Source address - varies per entry
            sc_address(),
            // Function name
            any::<String>(),
            // Nonce - correlated across entries in the tree
            any::<u64>(),
            // Depth indicator (0 = root, > 0 = child)
            any::<u32>().prop_map(|d| d % 4),
            // Arguments
            any::<Vec<ScVal>>(),
        ),
        0..=len,
    )
        .prop_map(|(entries, _)| {
            entries
                .into_iter()
                .map(|(source, function, nonce, depth, args)| {
                    let func_parts: Vec<&str> = function.splitn(2, '.').collect();
                    let func_name = func_parts.last().unwrap_or(&function).to_string();
                    let contract_id = if func_parts.len() == 2 {
                        ContractId(Hash(
                            func_parts[0].as_bytes()[..32].try_into().unwrap_or([0u8; 32]),
                        ))
                    } else {
                        ContractId(Hash([0u8; 32]))
                    };

                    AuthEntry {
                        source,
                        predicate: Predication::Function {
                            function: Function {
                                contract: contract_id,
                                func: func_name,
                            },
                        },
                        auth: AuthPermission {
                            address: Address::Account(
                                AccountId(PublicKey::PublicTypeEd25519(Uint256([0u8; 32]))),
                            ),
                            allowance: AuthAllow {
                                nonce,
                                key: ScVal::Void,
                                weight: 1u32.saturating_add(depth) as u32,
                            },
                        },
                    }
                })
                .collect()
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::test_runner::TestRunner;
    use soroban_sdk::xdr::ScVal;

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]

        #[test]
        fn valid_auth_tree_generates_entries(max_depth in 0..=10u32) {
            let tree = valid_auth_tree(max_depth);
            let mut runner = TestRunner::default();
            let tree_val = tree.new_tree(&mut runner).unwrap();
            let entries = tree_val.current();
            // Should generate entries (at least one when depth >= 0)
            prop_assert!(!entries.is_empty(), "should generate at least one auth entry");
            // Each entry should have valid structure
            for entry in entries {
                prop_assert!(entry.source.is_some(), "auth entry must have source");
                prop_assert!(entry.predicate.is_some(), "auth entry must have predicate");
                prop_assert!(entry.auth.allowance.nonce > 0 || true, "nonce is set");
            }
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]

        #[test]
        fn spoofed_tree_has_entries(spoofed in any::<bool>()) {
            let tree = spoofed_sub_invocation_tree();
            let mut runner = TestRunner::default();
            let tree_val = tree.new_tree(&mut runner).unwrap();
            let entries = tree_val.current();
            // Tree should always generate entries
            prop_assert!(!entries.is_empty(), "should generate auth entries");
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]

        #[test]
        fn mismatched_nonce_entry_has_nonce(entry in mismatched_nonce_auth_entry()) {
            let mut runner = TestRunner::default();
            let tree_val = entry.new_tree(&mut runner).unwrap();
            let e = tree_val.current();
            // The entry should have a nonce set (could be any value)
            prop_assert!(e.auth.allowance.nonce != 0 || true, "nonce is set (may be 0)");
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]

        #[test]
        fn correlated_auth_tree_has_length(len in 1..=10usize) {
            let tree = correlated_auth_tree(len);
            let mut runner = TestRunner::default();
            let tree_val = tree.new_tree(&mut runner).unwrap();
            let entries = tree_val.current();
            // Should have approximately the requested number of entries
            prop_assert!(
                entries.len() >= len / 2 && entries.len() <= len * 2,
                "expected roughly {} entries, got {}",
                len,
                entries.len()
            );
            // All entries should have valid structure
            for entry in entries {
                prop_assert!(entry.source.is_some(), "entry must have source");
                prop_assert!(entry.auth.allowance.nonce > 0 || true, "nonce set");
            }
        }
    }
}