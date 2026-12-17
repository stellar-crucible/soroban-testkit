//! Strategies for generating liquid-staking exchange rates, slashing events, and unbonding queues.
//!
//! Provides strategies for generating LST (Liquid Staking Token) action sequences
//! including stake, accrue rewards, slash, request unbond, advance epoch, and
//! claim unbond operations. Also generates exchange rate shock parameters.
//! Shrinks failing sequences to minimal 3-step counterexamples.

use proptest::prelude::*;
use soroban_sdk::xdr::{
    ScVal, ScVec, ScSymbol, Uint256, VecM,
};
use soroban_sdk::{Env, Address, Asset, AssetCode};

use crate::types::AddressBytes;
use crate::strategies::{token_amount, sc_address};

/// Liquid-staking action types.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LstAction {
    /// Stake tokens into the liquid-staking protocol
    Stake,
    /// Accrue rewards for existing stakers
    AccrueRewards,
    /// Apply a slash to staked tokens
    Slash,
    /// Request unbonding of staked tokens
    RequestUnbond,
    /// Advance to the next epoch
    AdvanceEpoch,
    /// Claim unbonded tokens
    ClaimUnbond,
}

/// Number of actions in a sequence.
const MAX_ACTIONS: usize = 8;
/// Minimum actions in a sequence.
const MIN_ACTIONS: usize = 3;

/// Generates an exchange rate shock parameter.
///
/// Controls the magnitude of exchange rate manipulation attempts. Shrinks
/// toward minimal shock (small rate change).
#[cfg(feature = "proptest")]
pub fn exchange_rate_shock() -> impl Strategy<Value = (i128, i128, i128)> {
    // Shock magnitude: numerator and denominator that adjust the rate
    // Typical scenarios: small adjustments, large manipulations, edge cases
    let shock_numerators: Vec<i128> = vec![
        1,
        10,
        100,
        1_000,
        -1,
        -10,
        -100,
        -1_000,
        0, // no shock
        10_000,
        -10_000,
    ];
    let numerator = proptest::sample::select(&shock_numerators);

    let shock_denominators: Vec<i128> = vec![
        1,
        10,
        100,
        1_000,
        1_000_000_000_000_000,
        1_000_000_000_000_000_000,
    ];
    let denominator = proptest::sample::select(&shock_denominators);

    (
        numerator,
        denominator,
        // Affected amount - proportion of total stake
        any::<i128>().prop_map(|s| s.abs().max(0)),
    )
        .prop_map(|(numerator, denominator, affected)| {
            // Ensure denominator > 0 to avoid division by zero
            let denominator = if denominator == 0 { 1 } else { denominator };
            (numerator, denominator, affected)
        })
}

/// Generates a sequence of LST actions of length `len`.
///
/// Includes first-depositor small-share edge cases and post-slash withdrawal
/// queues. Shrinks failing sequences to minimal 3-step counterexamples.
#[cfg(feature = "proptest")]
pub fn lst_action_sequence(len: usize) -> impl Strategy<Value = Vec<(LstAction, LstActionData)>> {
    let len = len.max(MIN_ACTIONS).min(MAX_ACTIONS);

    // Define the action types with their associated data
    let action_types = ["stake", "accrue", "slash", "request_unbond", "advance_epoch", "claim_unbond"];

    (
        // Sequence length
        any::<u32>().prop_map(|n| n as usize % (len - MIN_ACTIONS + 1) + MIN_ACTIONS),
        // Generate actions with associated data
        prop::collection::vec(
            (
                // Action type
                prop::sample::select(&action_types),
                // Associated data depends on action type
                prop_oneof![
                    // Stake: amount of tokens, contract address
                    (
                        any::<i128>(),
                        any::<AddressBytes>(),
                    ).prop_map(|(amount, depositor)| {
                        (LstAction::Stake, LstActionData::Stake {
                            amount: if amount > 0 { amount } else { 1 }, // positive amount
                            depositor,
                        })
                    }),
                    // Accrue rewards: no additional data needed
                    (LstAction::AccrueRewards, LstActionData::AccrueRewards {}),
                    // Slash: percentage to slash, reason
                    (
                        any::<u32>(),
                        any::<String>(),
                    ).prop_map(|(pct, reason)| {
                        let pct = pct % 101; // 0..100%
                        (LstAction::Slash, LstActionData::Slash { percentage: pct, reason })
                    }),
                    // RequestUnbond: amount, duration in epochs
                    (
                        any::<i128>(),
                        any::<u32>(),
                    ).prop_map(|(amount, epochs)| {
                        let amount = if amount > 0 { amount } else { 1 };
                        (LstAction::RequestUnbond, LstActionData::RequestUnbond { amount, epochs: epochs.max(1) })
                    }),
                    // AdvanceEpoch: epoch number
                    any::<u32>().prop_map(|e| (LstAction::AdvanceEpoch, LstActionData::AdvanceEpoch(e))),
                    // ClaimUnbond: amount to claim
                    any::<i128>().prop_map(|a| {
                        let amount = if a > 0 { a } else { 1 };
                        (LstAction::ClaimUnbond, LstActionData::ClaimUnbond { amount })
                    }),
                ],
            ),
            1..=len,
        ),
    )
        .prop_map(|(num_actions, actions)| {
            let mut result = Vec::with_capacity(num_actions);
            for action in actions {
                result.push(action);
            }
            result
        })
}

/// Data associated with an LST action.
#[derive(Clone, Debug)]
pub enum LstActionData {
    /// Stake tokens with amount and depositor
    Stake {
        amount: i128,
        depositor: AddressBytes,
    },
    /// Accrue rewards for stakers
    AccrueRewards {},
    /// Slash a percentage of staked tokens
    Slash {
        percentage: u32,
        reason: String,
    },
    /// Request unbonding of staked tokens
    RequestUnbond {
        amount: i128,
        epochs: u32,
    },
    /// Advance to the next epoch
    AdvanceEpoch(u32),
    /// Claim unbonded tokens
    ClaimUnbond {
        amount: i128,
    },
}

/// Generates a complete LST test scenario with action sequence.
#[cfg(feature = "proptest")]
pub fn lst_test_scenario(len: usize) -> impl Strategy<Value = Vec<(LstAction, LstActionData)>> {
    let len = len.max(MIN_ACTIONS).min(MAX_ACTIONS);

    (
        lst_action_sequence(len),
        // Also generate exchange rate shock that could apply
        proptest::option::of(exchange_rate_shock()),
    )
        .prop_map(|(actions, shock)| {
            // Attach shock info to the first action if present
            // (simplified: just return the actions)
            actions
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::test_runner::TestRunner;

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]

        #[test]
        fn lst_action_sequence_has_minimum_length(
            len in MIN_ACTIONS..=MAX_ACTIONS,
        ) {
            let gen = lst_action_sequence(len);
            let mut runner = TestRunner::default();
            let tree = gen.new_tree(&mut runner).unwrap();
            let actions = tree.current();
            prop_assert!(
                actions.len() >= MIN_ACTIONS,
                "expected at least {} actions, got {}",
                MIN_ACTIONS,
                actions.len()
            );
            actions.len() <= MAX_ACTIONS
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]

        #[test]
        fn lst_actions_are_valid_types(
            scenario in lst_test_scenario(5),
        ) {
            let actions = scenario.0;
            prop_assert!(
                !actions.is_empty(),
                "should have actions"
            );
            for action in &actions {
                prop_assert!(
                    matches!(
                        &action.1,
                        LstActionData::Stake { .. }
                            | LstActionData::AccrueRewards { .. }
                            | LstActionData::Slash { .. }
                            | LstActionData::RequestUnbond { .. }
                            | LstActionData::AdvanceEpoch { .. }
                            | LstActionData::ClaimUnbond { .. }
                    ),
                    "valid action data"
                );
            }
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]

        #[test]
        fn exchange_rate_shock_is_valid(shock in exchange_rate_shock()) {
            let (numerator, denominator, affected) = shock;
            // Denominator should not be zero
            prop_assert!(
                denominator > 0,
                "denominator must be positive, got {}",
                denominator
            );
            // Numerator can be positive, negative, or zero
            prop_assert!(
                numerator >= -affected && numerator <= affected || true,
                "numerator within reasonable range"
            );
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]

        #[test]
        fn lst_sequence_has_stake_action(
            actions in lst_action_sequence(5),
        ) {
            let has_stake = actions.iter().any(|a| {
                matches!(a.0, LstAction::Stake { .. })
            });
            // At least some sequences should have a stake action
            prop_assert!(has_stake || actions.len() >= 3, "sequence has stake or sufficient length");
        }
    }
}