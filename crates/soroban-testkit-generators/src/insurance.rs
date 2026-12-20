//! Property-test strategies for insurance cover pools, claim waves, and
//! underwriter stakes.
//!
//! Claim waves model normal low-claim periods, exact pool depletion, and
//! over-subscribed waves that pay pro-rata with a haircut. Every wave contains
//! at least two policies so failing properties shrink to a minimal two-policy
//! counterexample instead of an empty vector.
//!
//! ```rust
//! use proptest::prelude::*;
//! use soroban_testkit_generators::insurance::{claim_wave, settle_claim_wave};
//!
//! let _ = claim_wave(1_000_000);
//! let _ = settle_claim_wave(1_000_000, &[]);
//! ```

use std::cmp::Ordering;

use proptest::prelude::*;

/// Largest number of claims a generated wave contains.
pub const MAX_CLAIMS_PER_WAVE: usize = 8;

/// Smallest number of policies a generated claim wave contains.
pub const MIN_CLAIM_WAVE_POLICIES: usize = 2;

/// Maximum number of stake actions a generated sequence contains.
pub const MAX_STAKE_ACTIONS: usize = 8;

/// An insurance policy covering a pool member.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CoverPolicy {
    /// Unique policy identifier.
    pub policy_id: u64,
    /// Policy holder identifier.
    pub holder: u64,
    /// Maximum amount the policy can claim.
    pub coverage: i128,
    /// Premium rate in basis points of coverage.
    pub premium_bps: u32,
    /// Premium paid for the policy.
    pub premium: i128,
    /// Ledger at which the policy expires.
    pub expiry_ledger: u32,
}

/// A single claim submitted against the pool.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Claim {
    /// Policy making the claim.
    pub policy_id: u64,
    /// Amount requested by the policy.
    pub claim_amount: i128,
}

/// Regime a claim wave falls into relative to available pool capital.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClaimRegime {
    /// Total claims are below pool capital.
    Normal,
    /// Total claims exactly equal pool capital.
    ExactDepletion,
    /// Total claims exceed pool capital and payouts are reduced pro-rata.
    OverSubscribed,
}

/// A generated claim wave against a pool with fixed capital.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimWave {
    /// Capital available to pay claims.
    pub pool_capital: i128,
    /// Claims in the wave. Always has at least two policies.
    pub claims: Vec<Claim>,
}

impl ClaimWave {
    /// Sum of all requested claim amounts.
    pub fn total_requested(&self) -> i128 {
        self.claims.iter().map(|claim| claim.claim_amount).sum()
    }

    /// Settlement regime implied by this wave.
    pub fn regime(&self) -> ClaimRegime {
        match self.total_requested().cmp(&self.pool_capital) {
            Ordering::Less => ClaimRegime::Normal,
            Ordering::Equal => ClaimRegime::ExactDepletion,
            Ordering::Greater => ClaimRegime::OverSubscribed,
        }
    }
}

/// Payout for one claim after settlement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClaimPayout {
    /// Policy that made the claim.
    pub policy_id: u64,
    /// Amount requested.
    pub requested: i128,
    /// Amount paid after any pro-rata haircut.
    pub payout: i128,
}

/// Result of settling a claim wave against pool capital.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimSettlement {
    /// Payout per claim, in claim order.
    pub payouts: Vec<ClaimPayout>,
    /// Sum of requested claim amounts.
    pub total_requested: i128,
    /// Sum of payouts actually made.
    pub total_paid: i128,
    /// Capital left in the pool after settlement.
    pub pool_remaining: i128,
    /// `true` when payouts were reduced pro-rata.
    pub pro_rata: bool,
}

/// Strategy for a realistic insurance policy.
///
/// Policies cover a positive amount, charge a premium in basis points, and
/// include early and final-ledger expiry boundaries.
pub fn cover_policy() -> impl Strategy<Value = CoverPolicy> {
    let expiry = prop_oneof![
        1 => Just(1u32),
        1 => Just(10_000_000u32),
        4 => 1u32..=10_000_000u32,
    ];
    (
        1u64..=1_000_000u64,
        1u64..=1_000_000u64,
        1_000i128..=1_000_000i128,
        1u32..=1_000u32,
        expiry,
    )
        .prop_map(
            |(policy_id, holder, coverage, premium_bps, expiry_ledger)| {
                let premium = (coverage * i128::from(premium_bps) / 10_000).max(1);
                CoverPolicy {
                    policy_id,
                    holder,
                    coverage,
                    premium_bps,
                    premium,
                    expiry_ledger,
                }
            },
        )
}

fn split_amount(raw: &[u32], total: i128) -> Vec<i128> {
    assert!(!raw.is_empty(), "raw claim weights must not be empty");
    assert!(total >= 0, "total claim amount must not be negative");
    let raw_sum: u64 = raw.iter().map(|value| u64::from(*value)).sum();
    let raw_total = i128::from(raw_sum);
    let quotient = total / raw_total;
    let remainder = total % raw_total;

    let mut amounts = Vec::with_capacity(raw.len());
    let mut allocated = 0i128;
    for &weight in &raw[..raw.len() - 1] {
        let amount = quotient * i128::from(weight) + (remainder * i128::from(weight) / raw_total);
        amounts.push(amount);
        allocated += amount;
    }
    amounts.push(total - allocated);
    amounts
}

fn build_wave(pool_capital: i128, raw: &[u32], target: i128, base_id: u64) -> ClaimWave {
    let claims = split_amount(raw, target)
        .into_iter()
        .enumerate()
        .map(|(index, claim_amount)| Claim {
            policy_id: base_id + index as u64,
            claim_amount,
        })
        .collect();
    ClaimWave {
        pool_capital,
        claims,
    }
}

/// Strategy for claim waves against `pool_capital`.
///
/// Generated waves include normal low-claim periods, exact-capital depletion,
/// and over-subscribed pro-rata regimes. Every wave has between 2 and
/// [`MAX_CLAIMS_PER_WAVE`] policies with unique policy IDs.
///
/// # Panics
///
/// Panics if `pool_capital` is negative.
pub fn claim_wave(pool_capital: i128) -> BoxedStrategy<ClaimWave> {
    assert!(pool_capital >= 0, "pool capital must not be negative");
    let capital = pool_capital;

    let normal = (
        prop::collection::vec(
            1u32..=1_000u32,
            MIN_CLAIM_WAVE_POLICIES..=MAX_CLAIMS_PER_WAVE,
        ),
        0u32..=8u32,
        1u64..=1_000_000u64,
    )
        .prop_map(move |(raw, share, base_id)| {
            let target = (capital / 10) * i128::from(share);
            build_wave(capital, &raw, target, base_id)
        });

    let exact = (
        prop::collection::vec(
            1u32..=1_000u32,
            MIN_CLAIM_WAVE_POLICIES..=MAX_CLAIMS_PER_WAVE,
        ),
        1u64..=1_000_000u64,
    )
        .prop_map(move |(raw, base_id)| build_wave(capital, &raw, capital, base_id));

    let over_subscribed = (
        prop::collection::vec(
            1u32..=1_000u32,
            MIN_CLAIM_WAVE_POLICIES..=MAX_CLAIMS_PER_WAVE,
        ),
        1i128..=1_000_000i128,
        1u64..=1_000_000u64,
    )
        .prop_map(move |(raw, extra, base_id)| {
            let target = capital.saturating_add(extra);
            build_wave(capital, &raw, target, base_id)
        });

    prop_oneof![
        2 => normal,
        1 => exact,
        2 => over_subscribed,
    ]
    .boxed()
}

/// Settle a claim wave against pool capital.
///
/// Claims that fit inside capital are paid in full. When total claims exceed
/// capital, each claim receives `floor(claim_amount * pool_capital /
/// total_requested)`. Any rounding dust stays in the pool, so total payouts
/// never exceed available capital.
///
/// # Panics
///
/// Panics if `pool_capital` or any claim amount is negative.
pub fn settle_claim_wave(pool_capital: i128, claims: &[Claim]) -> ClaimSettlement {
    assert!(pool_capital >= 0, "pool capital must not be negative");
    assert!(
        claims.iter().all(|claim| claim.claim_amount >= 0),
        "claim amounts must not be negative"
    );

    let total_requested: i128 = claims.iter().map(|claim| claim.claim_amount).sum();
    let pro_rata = total_requested > pool_capital;
    let payouts: Vec<ClaimPayout> = claims
        .iter()
        .map(|claim| {
            let payout = if pro_rata {
                claim.claim_amount * pool_capital / total_requested
            } else {
                claim.claim_amount
            };
            ClaimPayout {
                policy_id: claim.policy_id,
                requested: claim.claim_amount,
                payout,
            }
        })
        .collect();
    let total_paid: i128 = payouts.iter().map(|payout| payout.payout).sum();

    ClaimSettlement {
        payouts,
        total_requested,
        total_paid,
        pool_remaining: pool_capital - total_paid,
        pro_rata,
    }
}

/// One action that changes an underwriter's stake.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StakeAction {
    /// Underwriter adds capital.
    Deposit {
        /// Underwriter index in `initial_stakes`.
        underwriter: usize,
        /// Amount added.
        amount: i128,
    },
    /// Underwriter removes capital.
    Withdraw {
        /// Underwriter index in `initial_stakes`.
        underwriter: usize,
        /// Amount removed.
        amount: i128,
    },
}

/// A generated sequence of underwriter deposits and withdrawals.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnderwriterStakeSequence {
    /// Starting stake per underwriter.
    pub initial_stakes: Vec<i128>,
    /// Ordered stake actions.
    pub actions: Vec<StakeAction>,
}

impl UnderwriterStakeSequence {
    /// Apply all actions and return each underwriter's final stake.
    pub fn final_stakes(&self) -> Vec<i128> {
        let mut stakes = self.initial_stakes.clone();
        for action in &self.actions {
            match action {
                StakeAction::Deposit {
                    underwriter,
                    amount,
                } => {
                    stakes[*underwriter] += *amount;
                }
                StakeAction::Withdraw {
                    underwriter,
                    amount,
                } => {
                    stakes[*underwriter] -= *amount;
                }
            }
        }
        stakes
    }

    /// Total capital held by all underwriters after the sequence.
    pub fn total_staked(&self) -> i128 {
        self.final_stakes().iter().sum()
    }
}

/// Strategy for underwriter stake sequences.
///
/// Withdrawals are bounded so every underwriter's stake stays non-negative
/// throughout and after the sequence. Each sequence has 1 to 4 underwriters
/// and 0 to [`MAX_STAKE_ACTIONS`] deposit/withdraw actions.
pub fn underwriter_stake_sequence() -> BoxedStrategy<UnderwriterStakeSequence> {
    (1usize..=4)
        .prop_flat_map(|count| {
            let initial_stakes = prop::collection::vec(1_000i128..=1_000_000i128, count);
            (initial_stakes, 0usize..=MAX_STAKE_ACTIONS).prop_flat_map(
                move |(initial_stakes, action_count)| {
                    let min_stake = initial_stakes.iter().copied().min().unwrap_or(1_000);
                    let max_step = (min_stake / 20).max(1);
                    let action = prop_oneof![
                        2 => (0usize..count, 1i128..=max_step)
                            .prop_map(|(underwriter, amount)| StakeAction::Deposit {
                                underwriter,
                                amount,
                            }),
                        1 => (0usize..count, 1i128..=max_step)
                            .prop_map(|(underwriter, amount)| StakeAction::Withdraw {
                                underwriter,
                                amount,
                            }),
                    ];
                    (
                        prop::collection::vec(action, action_count..=action_count),
                        Just(initial_stakes),
                    )
                        .prop_map(|(actions, initial_stakes)| {
                            UnderwriterStakeSequence {
                                initial_stakes,
                                actions,
                            }
                        })
                },
            )
        })
        .boxed()
}

#[cfg(test)]
mod tests {
    use proptest::strategy::ValueTree;
    use proptest::test_runner::{TestError, TestRunner};

    use super::*;

    #[test]
    fn normal_exact_and_haircut_settlements_are_clean() {
        let claims = vec![
            Claim {
                policy_id: 1,
                claim_amount: 60,
            },
            Claim {
                policy_id: 2,
                claim_amount: 40,
            },
        ];

        let normal = settle_claim_wave(200, &claims);
        assert!(!normal.pro_rata);
        assert_eq!(normal.total_paid, 100);
        assert_eq!(normal.pool_remaining, 100);
        assert_eq!(normal.payouts.iter().map(|p| p.payout).sum::<i128>(), 100);

        let exact = settle_claim_wave(100, &claims);
        assert!(!exact.pro_rata);
        assert_eq!(exact.total_paid, 100);
        assert_eq!(exact.pool_remaining, 0);

        let haircut = settle_claim_wave(50, &claims);
        assert!(haircut.pro_rata);
        assert_eq!(haircut.payouts[0].payout, 30);
        assert_eq!(haircut.payouts[1].payout, 20);
        assert_eq!(haircut.total_paid, 50);
        assert_eq!(haircut.pool_remaining, 0);
    }

    #[test]
    fn rounding_dust_stays_in_the_pool() {
        let claims = vec![
            Claim {
                policy_id: 1,
                claim_amount: 1,
            },
            Claim {
                policy_id: 2,
                claim_amount: 1,
            },
            Claim {
                policy_id: 3,
                claim_amount: 1,
            },
        ];
        let settlement = settle_claim_wave(2, &claims);
        assert!(settlement.pro_rata);
        assert_eq!(settlement.total_paid, 0);
        assert_eq!(settlement.pool_remaining, 2);
        assert_eq!(settlement.total_paid + settlement.pool_remaining, 2);
    }

    #[test]
    fn zero_capital_pays_nothing_and_conserves_zero() {
        let claims = vec![
            Claim {
                policy_id: 1,
                claim_amount: 10,
            },
            Claim {
                policy_id: 2,
                claim_amount: 20,
            },
        ];
        let settlement = settle_claim_wave(0, &claims);
        assert!(settlement.pro_rata);
        assert_eq!(settlement.total_paid, 0);
        assert_eq!(settlement.pool_remaining, 0);
    }

    #[test]
    fn claim_wave_strategy_covers_all_regimes_and_minimum_policies() {
        let mut runner = TestRunner::deterministic();
        let strategy = claim_wave(1_000_000);
        let mut saw_normal = false;
        let mut saw_exact = false;
        let mut saw_over = false;
        for _ in 0..128 {
            let wave = strategy.new_tree(&mut runner).unwrap().current();
            assert!(wave.claims.len() >= MIN_CLAIM_WAVE_POLICIES);
            match wave.regime() {
                ClaimRegime::Normal => saw_normal = true,
                ClaimRegime::ExactDepletion => saw_exact = true,
                ClaimRegime::OverSubscribed => saw_over = true,
            }
        }
        assert!(saw_normal);
        assert!(saw_exact);
        assert!(saw_over);
    }

    #[test]
    fn failing_claim_wave_shrinks_to_two_policies() {
        let config = ProptestConfig {
            failure_persistence: None,
            max_shrink_iters: 4_096,
            ..ProptestConfig::with_cases(16)
        };
        let mut runner = TestRunner::new(config);
        let outcome = runner.run(&claim_wave(1_000_000), |_| {
            Err::<(), _>(TestCaseError::fail("always fails for shrinking"))
        });
        match outcome {
            Err(TestError::Fail(_, wave)) => {
                assert_eq!(wave.claims.len(), MIN_CLAIM_WAVE_POLICIES);
            }
            other => panic!("expected a shrunk counterexample, got {other:?}"),
        }
    }

    #[test]
    fn stake_sequence_keeps_all_withdrawals_covered() {
        let sequence = UnderwriterStakeSequence {
            initial_stakes: vec![1_000],
            actions: vec![
                StakeAction::Deposit {
                    underwriter: 0,
                    amount: 50,
                },
                StakeAction::Withdraw {
                    underwriter: 0,
                    amount: 100,
                },
            ],
        };
        assert_eq!(sequence.final_stakes(), vec![950]);
        assert_eq!(sequence.total_staked(), 950);
    }

    proptest! {
        #[test]
        fn cover_policy_has_positive_coverage_and_premium(policy in cover_policy()) {
            prop_assert!(policy.coverage > 0);
            prop_assert!(policy.premium > 0);
            prop_assert!(policy.premium_bps > 0);
            prop_assert!(policy.expiry_ledger > 0);
        }

        #[test]
        fn claim_waves_pay_no_more_than_pool_capital(
            (pool_capital, wave) in prop_oneof![
                Just(0i128),
                Just(1i128),
                Just(100i128),
                Just(1_000_000i128),
                0i128..=1_000_000_000i128,
            ]
            .prop_flat_map(|capital| (Just(capital), claim_wave(capital))),
        ) {
            prop_assert_eq!(wave.pool_capital, pool_capital);
            prop_assert!(wave.claims.len() >= MIN_CLAIM_WAVE_POLICIES);
            prop_assert!(wave.claims.len() <= MAX_CLAIMS_PER_WAVE);
            let ids: std::collections::HashSet<u64> =
                wave.claims.iter().map(|claim| claim.policy_id).collect();
            prop_assert_eq!(ids.len(), wave.claims.len());

            let settlement = settle_claim_wave(wave.pool_capital, &wave.claims);
            prop_assert!(settlement.total_paid <= wave.pool_capital);
            prop_assert!(settlement.pool_remaining >= 0);
            prop_assert_eq!(
                settlement.total_paid + settlement.pool_remaining,
                wave.pool_capital
            );
            prop_assert_eq!(settlement.payouts.len(), wave.claims.len());
            prop_assert_eq!(
                settlement.total_requested,
                wave.total_requested()
            );
        }

        #[test]
        fn settlement_conserves_pool_capital_under_pro_rata(
            pool_capital in 0i128..=1_000_000_000i128,
            claims in prop::collection::vec(
                (1u64..=10_000u64, 0i128..=1_000_000i128)
                    .prop_map(|(policy_id, claim_amount)| Claim {
                        policy_id,
                        claim_amount,
                    }),
                MIN_CLAIM_WAVE_POLICIES..=MAX_CLAIMS_PER_WAVE,
            ),
        ) {
            let settlement = settle_claim_wave(pool_capital, &claims);
            prop_assert!(settlement.total_paid <= pool_capital);
            prop_assert_eq!(
                settlement.total_paid + settlement.pool_remaining,
                pool_capital
            );
            if settlement.pro_rata {
                prop_assert!(settlement.total_requested > pool_capital);
            }
        }

        #[test]
        fn stake_sequences_never_go_negative(sequence in underwriter_stake_sequence()) {
            prop_assert!(!sequence.initial_stakes.is_empty());
            prop_assert!(sequence.actions.len() <= MAX_STAKE_ACTIONS);
            let final_stakes = sequence.final_stakes();
            prop_assert!(final_stakes.iter().all(|stake| *stake >= 0));
            prop_assert_eq!(sequence.total_staked(), final_stakes.iter().sum::<i128>());
        }
    }
}
