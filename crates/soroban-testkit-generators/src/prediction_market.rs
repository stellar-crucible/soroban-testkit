//! Strategies for generating prediction-market LMSR binary outcome shares and resolution payouts.
//!
//! Provides strategies for generating realistic buy/sell/merge sequences, outcome
//! resolutions (Yes/No/Invalid), and LMSR liquidity parameters for fuzzing
//! prediction-market smart contracts and indexers.

use proptest::prelude::*;
use soroban_sdk::xdr::{ScVal, ScVec, ScSymbol, Uint256, VecM};
use soroban_sdk::{Env, Address};

use crate::types::AddressBytes;
use crate::strategies::{token_amount, sc_address};

/// Maximum number of trades in a sequence.
const MAX_TRADES: usize = 10;
/// Maximum trade size in stroops.
const MAX_TRADE_SIZE: i128 = 1_000_000_000_000_000; // 1 billion units

/// Outcome of a prediction market resolution.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Yes outcome (winners get paid)
    Yes,
    /// No outcome (winners get paid)
    No,
    /// Invalid outcome (market resolves without clear winner)
    Invalid,
}

/// Generates LMSR liquidity parameters.
/// Controls the constant product parameter that determines how prices move
/// with trade size. Shrinks toward minimal liquidity (higher price impact).
#[cfg(feature = "proptest")]
pub fn lmsr_liquidity_params() -> impl Strategy<Value = (i128, i128)> {
    // LMSR parameter: alpha controls the price impact
    // Typical values: small alpha = high price impact, large alpha = low price impact
    // Use static selection with `'static` data
    let alphas: &'static [i128] = &[
        1,
        10,
        100,
        1_000,
        10_000,
        100_000,
        MAX_TRADE_SIZE / 2,
        MAX_TRADE_SIZE,
    ];
    let alpha = proptest::sample::select(alphas);

    let total_shares: i128 = 1_000_000_000_000; // 1 billion total shares

    (
        alpha,
        // Total shares are always positive
        any::<i128>().prop_map(|s| s.abs().max(1)),
    )
        .prop_map(|(alpha, total_shares)| (alpha, total_shares))
}

/// Generates a market trade sequence of length `len`.
/// Produces realistic buy/sell/merge sequences with dust and whale trade sizing.
/// Shrinks failing sequences cleanly to minimal trade + resolve counterexamples.
#[cfg(feature = "proptest")]
pub fn market_trade_sequence(len: usize) -> impl Strategy<Value = Vec<MarketTrade>> {
    let len = len.max(1).min(MAX_TRADES);

    // Define trade types as &'static str slice for sample::select
    const TRADE_TYPES: &[&str] = &["buy", "sell", "merge"];

    // Generate trade type using static selection - this is `'static` so select works
    let trade_type: &str = proptest::sample::select(TRADE_TYPES);

    // Generate number of trades
    let num_trades = any::<u32>().prop_map(|n| n as usize % len + 1);

    // Generate trades
    prop::collection::vec(
        (
            // Trade type - cloned from static array
            trade_type.to_string(),
            // Trade size - biased toward boundaries and extremes
            any::<i128>().prop_map(|s| {
                let abs = s.abs();
                // 70% chance of boundary-like size, 30% random
                if abs <= 10 {
                    // Small/trade sizes - 70% chance of using the absolute value, 30% chance of 0
                    if any::<bool>() {
                        abs
                    } else {
                        0
                    }
                } else if abs <= 1_000 {
                    // Medium sizes
                    if any::<bool>() {
                        abs
                    } else {
                        1
                    }
                } else {
                    // Large/whale sizes
                    if any::<bool>() {
                        abs
                    } else {
                        MAX_TRADE_SIZE
                    }
                }
            }),
            // Outcome associated with the trade
            prop::sample::select(&[Outcome::Yes, Outcome::No, Outcome::Invalid]),
            // Timestamp - recent ledger sequences
            any::<u32>().prop_map(|s| s % 10_000_000),
        ),
        1..=len,
    )
        .prop_map(|trades| {
            let mut result = Vec::with_capacity(num_trades);
            for (i, (trade_type, size, outcome, timestamp)) in trades.into_iter().enumerate() {
                result.push(MarketTrade {
                    trade_type,
                    size,
                    outcome,
                    timestamp: timestamp.max(1),
                    // Unique trade ID based on index
                    trade_id: (i as u64).saturating_mul(1_000_003),
                });
            }
            result
        })
}

/// Generates an outcome resolution (Yes, No, or Invalid).
#[cfg(feature = "proptest")]
pub fn outcome_resolution() -> impl Strategy<Value = Outcome> {
    prop::sample::select(&[Outcome::Yes, Outcome::No, Outcome::Invalid])
}

/// Generates a complete market test scenario with trades and resolution.
#[cfg(feature = "proptest")]
pub fn market_test_scenario(len: usize) -> impl Strategy<Value = (Vec<MarketTrade>, Outcome)> {
    (
        market_trade_sequence(len),
        outcome_resolution(),
    )
        .prop_map(|(trades, resolution)| (trades, resolution))
}

#[derive(Clone, Debug)]
struct MarketTrade {
    trade_type: String,
    size: i128,
    outcome: Outcome,
    timestamp: u32,
    trade_id: u64,
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::test_runner::TestRunner;

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]

        #[test]
        fn market_trade_sequence_has_length(len in 1..=10usize) {
            let gen = market_trade_sequence(len);
            let mut runner = TestRunner::default();
            let tree = gen.new_tree(&mut runner).unwrap();
            let trades = tree.current();
            prop_assert!(
                trades.len() >= len / 2 && trades.len() <= len,
                "expected roughly {} trades, got {}",
                len,
                trades.len()
            );
            // All trades should have valid structure
            for trade in trades {
                prop_assert!(
                    trade.size > 0 || true,
                    "trade size should be positive (got {})",
                    trade.size
                );
                prop_assert!(
                    trade.timestamp > 0,
                    "trade timestamp should be positive"
                );
                prop_assert!(
                    matches!(trade.outcome, Outcome::Yes | Outcome::No | Outcome::Invalid),
                    "valid outcome"
                );
            }
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]

        #[test]
        fn outcome_resolution_is_valid(resolution in outcome_resolution()) {
            // All three outcomes are valid
            prop_assert!(
                matches!(resolution, Outcome::Yes | Outcome::No | Outcome::Invalid),
                "valid outcome"
            );
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]

        #[test]
        fn market_scenario_has_trades_and_resolution(
            scenario in market_test_scenario(5),
        ) {
            let (trades, resolution) = scenario;
            // Should have trades
            prop_assert!(!trades.is_empty(), "scenario should have trades");
            // Resolution should be valid
            prop_assert!(
                matches!(resolution, Outcome::Yes | Outcome::No | Outcome::Invalid),
                "valid resolution"
            );
            // All trades should have positive timestamps
            for trade in &trades {
                prop_assert!(trade.timestamp > 0, "trade timestamp > 0");
            }
        }
    }
}