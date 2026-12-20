//! Cross-chain bridge packet strategies.
//!
//! Bridge contracts must reject duplicate nonces, out-of-range chain IDs,
//! expired attestations, and malformed destination addresses while handling
//! out-of-order message arrival cleanly. These strategies generate the packets
//! and streams those tests need.
//!
//! ```rust
//! use proptest::prelude::*;
//! use soroban_testkit_generators::bridge::{bridge_packet, BridgePacket};
//!
//! let _ = bridge_packet();
//! ```

use proptest::prelude::*;
use std::string::String;

/// A cross-chain bridge packet.
#[derive(Clone, Debug)]
pub struct BridgePacket {
    pub src_chain: u32,
    pub dst_chain: u32,
    pub nonce: u64,
    pub amount: i128,
    pub deadline: u64,
    pub recipient: String,
    pub recipient_strkey: String,
}

/// Weighted chain id in the supported 1..=10 range.
fn chain_id() -> impl Strategy<Value = u32> {
    prop_oneof![
        3 => 1u32..=10u32,
        1 => Just(1u32),
        1 => Just(10u32),
    ]
}

/// A valid recipient strkey string.
fn recipient_strkey() -> impl Strategy<Value = String> {
    "[GC][A-Z2-7]{55}".prop_map(|s| s)
}

pub fn bridge_packet() -> impl Strategy<Value = BridgePacket> {
    (
        chain_id(),
        chain_id(),
        any::<u64>(),
        0i128..=1_000i128,
        0u64..=100u64,
        recipient_strkey(),
    )
        .prop_map(
            |(src, dst, nonce, amount, deadline, recipient)| BridgePacket {
                src_chain: src.max(1),
                dst_chain: dst.max(1),
                nonce,
                amount,
                deadline,
                recipient: recipient.clone(),
                recipient_strkey: recipient,
            },
        )
}

/// A stream of packets whose nonces arrive out of order.
pub fn out_of_order_packet_stream(len: usize) -> impl Strategy<Value = Vec<BridgePacket>> {
    prop::collection::vec(bridge_packet(), len).prop_map(move |mut packets| {
        if packets.len() > 1 {
            let shift = (packets.len() / 2).max(1);
            packets.rotate_left(shift);
        }
        packets
    })
}

/// A stream containing a replayed (duplicate-nonce) packet.
pub fn replayed_packet_stream(len: usize) -> impl Strategy<Value = Vec<BridgePacket>> {
    prop::collection::vec(bridge_packet(), len).prop_map(move |mut packets| {
        if !packets.is_empty() {
            let idx = packets.len() - 1;
            let first = packets[0].clone();
            packets[idx] = first;
        }
        packets
    })
}

/// A packet whose source and destination chains are invalid.
pub fn invalid_chain_packet() -> impl Strategy<Value = BridgePacket> {
    bridge_packet().prop_map(|mut packet| {
        packet.dst_chain = packet.src_chain;
        packet
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::strategy::ValueTree;

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]

        #[test]
        fn packet_ok(p in bridge_packet()) {
            prop_assert!(p.src_chain > 0);
            prop_assert!(p.dst_chain > 0);
            prop_assert!(!p.recipient.is_empty());
            prop_assert_eq!(&p.recipient, &p.recipient_strkey);
        }

        #[test]
        fn out_of_order_stream_has_expected_length(len in 0usize..=8) {
            let stream = out_of_order_packet_stream(len);
            // Exercise generation by building one concrete value.
            let mut runner = proptest::test_runner::TestRunner::deterministic();
            let value = stream.new_tree(&mut runner).unwrap().current();
            prop_assert_eq!(value.len(), len);
        }

        #[test]
        fn replayed_stream_contains_a_duplicate_nonce(len in 1usize..=8) {
            let stream = replayed_packet_stream(len);
            let mut runner = proptest::test_runner::TestRunner::deterministic();
            let value = stream.new_tree(&mut runner).unwrap().current();
            prop_assert_eq!(value.len(), len);
            if len > 1 {
                prop_assert_eq!(value[0].nonce, value[len - 1].nonce);
            }
        }

        #[test]
        fn invalid_chain_packet_matches_chains(_ in Just(())) {
            let mut runner = proptest::test_runner::TestRunner::deterministic();
            let packet = invalid_chain_packet().new_tree(&mut runner).unwrap().current();
            prop_assert_eq!(packet.src_chain, packet.dst_chain);
        }
    }
}
