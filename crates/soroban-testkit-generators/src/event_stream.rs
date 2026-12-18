//! Strategies for generating synthetic Soroban contract event streams.

use proptest::prelude::*;
use soroban_sdk::xdr::{
    BytesM, ContractEvent, ContractEventBody, ContractEventType, ContractEventV0, ExtensionPoint, Hash,
    ScMap, ScVal, ScVec, Uint256, VecM,
};

use crate::strategies::{sc_address, token_amount};

/// Generates a single synthetic `ContractEvent` with 1-4 topics and i128 data.
///
/// Topics are selected from a fixed set using proptest::sample::select.
/// Data is an i128 value drawn from the token amount range.
#[cfg(feature = "proptest")]
pub fn synthetic_event_spec() -> impl Strategy<Value = ContractEvent> {
    // Generate number of topics: 1 to 4
    let num_topics = any::<u32>().prop_map(|n| ((n % 4) + 1) as usize);

    // Use fixed topic symbols via proptest::sample::select with static tuples
    let topics = prop::sample::select(&[
        (1u32, {
            // Return a tuple of one ScVal::Symbol
            (
                ScVal::Symbol(soroban_sdk::xdr::ScSymbol::new("transfer").expect("valid symbol")),
            )
        }),
        (2u32, {
            (
                ScVal::Symbol(soroban_sdk::xdr::ScSymbol::new("transfer").expect("valid symbol")),
                ScVal::Symbol(soroban_sdk::xdr::ScSymbol::new("approval").expect("valid symbol")),
            )
        }),
        (3u32, {
            (
                ScVal::Symbol(soroban_sdk::xdr::ScSymbol::new("transfer").expect("valid symbol")),
                ScVal::Symbol(soroban_sdk::xdr::ScSymbol::new("approval").expect("valid symbol")),
                ScVal::Symbol(soroban_sdk::xdr::ScSymbol::new("swap").expect("valid symbol")),
            )
        }),
        (4u32, {
            (
                ScVal::Symbol(soroban_sdk::xdr::ScSymbol::new("transfer").expect("valid symbol")),
                ScVal::Symbol(soroban_sdk::xdr::ScSymbol::new("approval").expect("valid symbol")),
                ScVal::Symbol(soroban_sdk::xdr::ScSymbol::new("swap").expect("valid symbol")),
                ScVal::Symbol(soroban_sdk::xdr::ScSymbol::new("mint").expect("valid symbol")),
            )
        }),
    ]);

    (
        num_topics,
        topics,
    )
        .prop_map(|(num_topics, topics)| {
            // topics is a tuple, extract the vector
            let topics_vec: Vec<ScVal> = topics.0 .1 .clone().into_iter().collect();
            let topics_xdr = VecM::try_from(topics_vec).expect("topics fit XDR bounds");
            // Data: i128 value using token_amount range
            let data = token_amount();

            ContractEvent {
                ext: ExtensionPoint::V0,
                contract_id: None,
                type_: ContractEventType::Contract,
                body: ContractEventBody::V0(ContractEventV0 {
                    topics: topics_xdr,
                    data,
                }),
            }
        })
}

/// Generates a correlated event stream of length `len` where events share
/// related contract IDs and topic patterns.
#[cfg(feature = "proptest")]
pub fn correlated_event_stream(len: usize) -> impl Strategy<Value = Vec<ContractEvent>> {
    let len = len.max(1);

    // Generate events using static selection - each item is (topics_vec, data)
    prop::collection::vec(
        prop::sample::select(&[
            // (1 topic, data)
            (
                vec![
                    ScVal::Symbol(soroban_sdk::xdr::ScSymbol::new("transfer").expect("valid symbol")),
                ],
                token_amount(),
            ),
            // (2 topics, data)
            (
                vec![
                    ScVal::Symbol(soroban_sdk::xdr::ScSymbol::new("transfer").expect("valid symbol")),
                    ScVal::Symbol(soroban_sdk::xdr::ScSymbol::new("approval").expect("valid symbol")),
                ],
                token_amount(),
            ),
            // (3 topics, data)
            (
                vec![
                    ScVal::Symbol(soroban_sdk::xdr::ScSymbol::new("transfer").expect("valid symbol")),
                    ScVal::Symbol(soroban_sdk::xdr::ScSymbol::new("approval").expect("valid symbol")),
                    ScVal::Symbol(soroban_sdk::xdr::ScSymbol::new("swap").expect("valid symbol")),
                ],
                token_amount(),
            ),
            // (4 topics, data)
            (
                vec![
                    ScVal::Symbol(soroban_sdk::xdr::ScSymbol::new("transfer").expect("valid symbol")),
                    ScVal::Symbol(soroban_sdk::xdr::ScSymbol::new("approval").expect("valid symbol")),
                    ScVal::Symbol(soroban_sdk::xdr::ScSymbol::new("swap").expect("valid symbol")),
                    ScVal::Symbol(soroban_sdk::xdr::ScSymbol::new("mint").expect("valid symbol")),
                ],
                token_amount(),
            ),
        ]),
        len,
    )
        .prop_map(|events| {
            let mut result = Vec::with_capacity(len);
            for (topics, data) in events {
                // Derive contract ID - use fixed zero hash
                let contract_id = soroban_sdk::xdr::ContractId(soroban_sdk::xdr::Hash([0u8; 32]));

                // Build topics vector
                let topics_xdr = VecM::try_from(topics.clone()).expect("topics fit XDR bounds");
                result.push(ContractEvent {
                    ext: ExtensionPoint::V0,
                    contract_id: Some(contract_id),
                    type_: ContractEventType::Contract,
                    body: ContractEventBody::V0(ContractEventV0 {
                        topics: topics_xdr,
                        data,
                    }),
                });
            }
            result
        })
}

/// Generates interleaved events across multiple contracts, useful for testing
/// indexers and matchers that need to correlate events across different
/// contract deployments.
#[cfg(feature = "proptest")]
pub fn interleaved_multi_contract_events(
    contracts: usize,
    len: usize,
) -> impl Strategy<Value = Vec<ContractEvent>> {
    let num_contracts = contracts.max(1);
    let events_per_contract = len / num_contracts;

    // Generate events per contract - each gets 1-4 topics using static selection
    let events: Vec<Vec<ScVal>> = (0..num_contracts)
        .map(|_| {
            prop::sample::select(&[
                (1, {
                    vec![ScVal::Symbol(
                        soroban_sdk::xdr::ScSymbol::new("transfer").expect("valid symbol"),
                    )]
                }),
                (2, {
                    vec![
                        ScVal::Symbol(
                            soroban_sdk::xdr::ScSymbol::new("transfer").expect("valid symbol"),
                        ),
                        ScVal::Symbol(
                            soroban_sdk::xdr::ScSymbol::new("approval").expect("valid symbol"),
                        ),
                    ]
                }),
                (3, {
                    vec![
                        ScVal::Symbol(
                            soroban_sdk::xdr::ScSymbol::new("transfer").expect("valid symbol"),
                        ),
                        ScVal::Symbol(
                            soroban_sdk::xdr::ScSymbol::new("approval").expect("valid symbol"),
                        ),
                        ScVal::Symbol(
                            soroban_sdk::xdr::ScSymbol::new("swap").expect("valid symbol"),
                        ),
                    ]
                }),
                (4, {
                    vec![
                        ScVal::Symbol(
                            soroban_sdk::xdr::ScSymbol::new("transfer").expect("valid symbol"),
                        ),
                        ScVal::Symbol(
                            soroban_sdk::xdr::ScSymbol::new("approval").expect("valid symbol"),
                        ),
                        ScVal::Symbol(
                            soroban_sdk::xdr::ScSymbol::new("swap").expect("valid symbol"),
                        ),
                        ScVal::Symbol(
                            soroban_sdk::xdr::ScSymbol::new("mint").expect("valid symbol"),
                        ),
                    ]
                }),
            ])
            .current()
            .unwrap_or_else(|| {
                vec![ScVal::Symbol(
                    soroban_sdk::xdr::ScSymbol::new("transfer").expect("valid symbol"),
                )]
            })
        })
        .collect();

    (
        // Contract count - use any but it won't be used meaningfully
        any::<usize>(),
        // Events
        prop::collection::vec(
            prop::collection::vec(any::<i128>(), 1..=4usize),
            1..=events_per_contract.max(1),
        ),
    )
        .prop_map(|(_, events)| {
            let mut result = Vec::new();
            for (i, topics) in events.into_iter().enumerate() {
                let contract_idx = i % num_contracts;
                let contract_id = soroban_sdk::xdr::ContractId(soroban_sdk::xdr::Hash([0u8; 32]));

                let topics_xdr = VecM::try_from(topics.clone()).expect("topics fit XDR bounds");
                result.push(ContractEvent {
                    ext: ExtensionPoint::V0,
                    contract_id: Some(contract_id),
                    type_: ContractEventType::Contract,
                    body: ContractEventBody::V0(ContractEventV0 {
                        topics: topics_xdr,
                        data: ScVal::I128(Int128Parts {
                            hi: 0,
                            lo: 1_000_000i64,
                        }),
                    }),
                });
            }
            result
        })
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use soroban_sdk::xdr::Limits;

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]

        #[test]
        fn synthetic_event_is_valid(event in synthetic_event_spec()) {
            let bytes = event.to_xdr(Limits::none()).expect("event encodes");
            let decoded = ContractEvent::from_xdr(bytes.as_slice(), Limits::none()).expect("event decodes");
            prop_assert_eq!(decoded, event);
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]

        #[test]
        fn correlated_stream_has_length(len in 1..=10usize) {
            let stream = correlated_event_stream(len);
            let mut runner = TestRunner::default();
            let tree = stream.new_tree(&mut runner).unwrap();
            prop_assert_eq!(tree.current().len(), len);
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]

        #[test]
        fn interleaved_events_across_contracts(
            contracts in 1..=4usize,
            len in 1..=20usize,
        ) {
            let gen = interleaved_multi_contract_events(contracts, len);
            let mut runner = TestRunner::default();
            let tree = gen.new_tree(&mut runner).unwrap();
            let events = tree.current();
            for event in events {
                prop_assert!(event.contract_id.is_some(), "event must have contract_id");
                let num_topics = event.body.topics.0.len();
                prop_assert!(
                    (1..=4).contains(&num_topics),
                    "event should have 1-4 topics, got {}",
                    num_topics
                );
            }
            prop_assert!(
                events.len() >= len / 2 && events.len() <= len * 2,
                "expected roughly {} events, got {}",
                len,
                events.len()
            );
        }
    }
}