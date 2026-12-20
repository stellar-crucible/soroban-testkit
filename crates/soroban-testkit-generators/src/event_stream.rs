#! Strategies for generating synthetic Soroban contract event streams.

use proptest::prelude::*;
use soroban_sdk::xdr::{
    BytesM, ContractEvent, ContractEventBody, ContractEventType, ContractEventV0, ExtensionPoint, Hash,
    ScMap, ScVal, ScVec, Uint256, VecM,
};
use soroban_sdk::xdr::StringM;

use crate::strategies;

/** Generates a single synthetic `ContractEvent` with 1-4 topics and i128 data.
 * Topics are selected from a fixed set of common topic symbols.
 * Data is an i128 value drawn from the token amount range.
 */
#[cfg(feature = "proptest")]
pub fn synthetic_event_spec() -> impl Strategy<Value = ContractEvent> {
    // Generate number of topics: 1 to 4
    let num_topics = any::<u32>().prop_map(|n| ((n % 4) + 1) as usize);

    // Fixed topic symbols - converted to ScVal::Symbol for VecM compatibility
    let topic_transfer = soroban_sdk::xdr::ScVal::Symbol(soroban_sdk::xdr::ScSymbol(StringM::try_from("transfer").unwrap()));
    let topic_approval = soroban_sdk::xdr::ScVal::Symbol(soroban_sdk::xdr::ScSymbol(StringM::try_from("approval").unwrap()));
    let topic_swap = soroban_sdk::xdr::ScVal::Symbol(soroban_sdk::xdr::ScSymbol(StringM::try_from("swap").unwrap()));
    let topic_mint = soroban_sdk::xdr::ScVal::Symbol(soroban_sdk::xdr::ScSymbol(StringM::try_from("mint").unwrap()));

    // Build topics vector based on count using proptest::sample::select
    // Each branch has concrete Vec<ScVal> values
    let topics = prop::sample::select(&[
        (1u32, vec![topic_transfer.clone()]),
        (2u32, vec![topic_transfer.clone(), topic_approval.clone()]),
        (3u32, vec![topic_transfer.clone(), topic_approval.clone(), topic_swap.clone()]),
        (4u32, vec![topic_transfer.clone(), topic_approval.clone(), topic_swap.clone(), topic_mint.clone()]),
    ]);

    // Generate data separately using any::<i128>(), wrapped in ScVal
    (
        num_topics,
        topics.clone(),
    )
        .prop_map(|(num_topics, topics)| {
            let data = soroban_sdk::xdr::ScVal::I128(soroban_sdk::xdr::Int128Parts { hi: 0, lo: any::<i128>() });
            let topics_xdr = VecM::try_from(topics).expect("topics fit XDR bounds");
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

/** Generates a correlated event stream of length `len` where events share
 * related contract IDs and topic patterns.
 */
#[cfg(feature = "proptest")]
pub fn correlated_event_stream(len: usize) -> impl Strategy<Value = Vec<ContractEvent>> {
    let len = len.max(1);

    // Generate each event: topics are selected from fixed options (concrete Vec<ScVal>),
    // data is generated separately
    prop::collection::vec(
        prop::sample::select(&[
            (
                1u32,
                vec![soroban_sdk::xdr::ScVal::Symbol(soroban_sdk::xdr::ScSymbol(StringM::try_from("transfer").unwrap()))],
            ),
            (
                2u32,
                vec![
                    soroban_sdk::xdr::ScVal::Symbol(soroban_sdk::xdr::ScSymbol(StringM::try_from("transfer").unwrap())),
                    soroban_sdk::xdr::ScVal::Symbol(soroban_sdk::xdr::ScSymbol(StringM::try_from("approval").unwrap())),
                ],
            ),
            (
                3u32,
                vec![
                    soroban_sdk::xdr::ScVal::Symbol(soroban_sdk::xdr::ScSymbol(StringM::try_from("transfer").unwrap())),
                    soroban_sdk::xdr::ScVal::Symbol(soroban_sdk::xdr::ScSymbol(StringM::try_from("approval").unwrap())),
                    soroban_sdk::xdr::ScVal::Symbol(soroban_sdk::xdr::ScSymbol(StringM::try_from("swap").unwrap())),
                ],
            ),
            (
                4u32,
                vec![
                    soroban_sdk::xdr::ScVal::Symbol(soroban_sdk::xdr::ScSymbol(StringM::try_from("transfer").unwrap())),
                    soroban_sdk::xdr::ScVal::Symbol(soroban_sdk::xdr::ScSymbol(StringM::try_from("approval").unwrap())),
                    soroban_sdk::xdr::ScVal::Symbol(soroban_sdk::xdr::ScSymbol(StringM::try_from("swap").unwrap())),
                    soroban_sdk::xdr::ScVal::Symbol(soroban_sdk::xdr::ScSymbol(StringM::try_from("mint").unwrap())),
                ],
            ),
        ]),
        1..=len,
    )
        .prop_map(|events| {
            events
                .into_iter()
                .map(|event| {
                    let contract_id = soroban_sdk::xdr::ContractId(soroban_sdk::xdr::Hash([0u8; 32]));
                    let topics_xdr = VecM::try_from(event.1.clone()).expect("topics fit XDR bounds");
                    ContractEvent {
                        ext: ExtensionPoint::V0,
                        contract_id: Some(contract_id),
                        type_: ContractEventType::Contract,
                        body: ContractEventBody::V0(ContractEventV0 {
                            topics: topics_xdr,
                            data: soroban_sdk::xdr::ScVal::I128(soroban_sdk::xdr::Int128Parts { hi: 0, lo: any::<i128>() }),
                        }),
                    }
                })
                .collect()
        })
}

/** Generates interleaved events across multiple contracts, useful for testing
 * indexers and matchers that need to correlate events across different
 * contract deployments.
 */
#[cfg(feature = "proptest")]
pub fn interleaved_multi_contract_events(
    contracts: usize,
    len: usize,
) -> impl Strategy<Value = Vec<ContractEvent>> {
    let num_contracts = contracts.max(1);
    let events_per_contract = len / num_contracts;

    // Generate events per contract - each gets 1-4 topics using static selection
    // Topics are concrete Vec<ScVal>, not strategies, so select works fine
    let events: Vec<Vec<ScVal>> = (0..num_contracts)
        .map(|_| {
            prop::sample::select(&[
                (1, {
                    vec![soroban_sdk::xdr::ScVal::Symbol(
                        soroban_sdk::xdr::ScSymbol(StringM::try_from("transfer").unwrap()),
                    )]
                }),
                (2, {
                    vec![
                        soroban_sdk::xdr::ScVal::Symbol(
                            soroban_sdk::xdr::ScSymbol(StringM::try_from("transfer").unwrap()),
                        ),
                        soroban_sdk::xdr::ScVal::Symbol(
                            soroban_sdk::xdr::ScSymbol(StringM::try_from("approval").unwrap()),
                        ),
                    ]
                }),
                (3, {
                    vec![
                        soroban_sdk::xdr::ScVal::Symbol(
                            soroban_sdk::xdr::ScSymbol(StringM::try_from("transfer").unwrap()),
                        ),
                        soroban_sdk::xdr::ScVal::Symbol(
                            soroban_sdk::xdr::ScSymbol(StringM::try_from("approval").unwrap()),
                        ),
                        soroban_sdk::xdr::ScVal::Symbol(
                            soroban_sdk::xdr::ScSymbol(StringM::try_from("swap").unwrap()),
                        ),
                    ]
                }),
                (4, {
                    vec![
                        soroban_sdk::xdr::ScVal::Symbol(
                            soroban_sdk::xdr::ScSymbol(StringM::try_from("transfer").unwrap()),
                        ),
                        soroban_sdk::xdr::ScVal::Symbol(
                            soroban_sdk::xdr::ScSymbol(StringM::try_from("approval").unwrap()),
                        ),
                        soroban_sdk::xdr::ScVal::Symbol(
                            soroban_sdk::xdr::ScSymbol(StringM::try_from("swap").unwrap()),
                        ),
                        soroban_sdk::xdr::ScVal::Symbol(
                            soroban_sdk::xdr::ScSymbol(StringM::try_from("mint").unwrap()),
                        ),
                    ]
                }),
            ])
        })
        .collect();

    // Now generate data separately
    (
        any::<usize>(),
        prop::collection::vec(any::<i128>(), 1..=events_per_contract.max(1)),
    )
        .prop_map(|(_, data_vals)| {
            let mut result = Vec::new();
            let mut val_iter = data_vals.into_iter();
            for (i, topics) in events.into_iter().enumerate() {
                let contract_idx = i % num_contracts;
                let contract_id = soroban_sdk::xdr::ContractId(soroban_sdk::xdr::Hash([0u8; 32]));

                let topics_xdr = VecM::try_from(topics.clone()).expect("topics fit XDR bounds");
                let data = val_iter.next().unwrap_or(0i128);

                result.push(ContractEvent {
                    ext: ExtensionPoint::V0,
                    contract_id: Some(contract_id),
                    type_: ContractEventType::Contract,
                    body: ContractEventBody::V0(ContractEventV0 {
                        topics: topics_xdr,
                        data: soroban_sdk::xdr::ScVal::I128(soroban_sdk::xdr::Int128Parts { hi: 0, lo: data }),
                    }),
                });
            }
            result
        })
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
                prop_assert!((1..=4).contains(&num_topics), "event should have 1-4 topics, got {}", num_topics);
            }
            prop_assert!(events.len() >= len / 2 && events.len() <= len * 2, "expected roughly {} events, got {}", len, events.len());
        }
    }
}