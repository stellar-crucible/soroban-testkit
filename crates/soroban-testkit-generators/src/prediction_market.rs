//! Property-test strategies for prediction markets, LMSR liquidity and
//! complete-set collateral backing.
//!
//! A complete set of prediction-market outcome shares is backed by one unit of
//! collateral per set. Generated trade sequences mix dust, ordinary and whale
//! sized `Buy`, `Sell` and `Merge` trades, so properties written against
//! [`MarketLedger`] exercise minting (buying a complete set) and burning
//! (selling or merging a complete set) while checking that every outcome
//! supply still equals the locked collateral.
//!
//! Resolutions cover two or more outcomes, including the `Invalid` path where
//! collateral is refunded across every outcome and rounding dust stays in the
//! market.
//!
//! ```rust
//! use proptest::prelude::*;
//! use soroban_testkit_generators::prediction_market::{
//!     lmsr_liquidity_params, market_trade_sequence, outcome_resolution,
//! };
//!
//! let _ = market_trade_sequence(4);
//! let _ = outcome_resolution();
//! let _ = lmsr_liquidity_params();
//! ```

use proptest::prelude::*;

use crate::types::LEDGER_SEQUENCE_MAX;

/// Maximum number of trades in a generated sequence.
pub const MAX_TRADES: usize = 10;

/// Largest trade size, in the same stroop-style units as token amounts.
pub const MAX_TRADE_SIZE: i128 = 1_000_000_000_000_000;

/// Number of outcomes in the smallest complete-set market.
pub const MIN_MARKET_OUTCOMES: usize = 2;

/// Number of outcomes in the largest generated multi-outcome market.
pub const MAX_MARKET_OUTCOMES: usize = 4;

/// Outcome of a prediction-market resolution.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Yes (outcome index 0) resolves as the winner.
    Yes,
    /// No (outcome index 1) resolves as the winner.
    No,
    /// The market resolves without a winner and refunds collateral.
    Invalid,
}

/// Kind of trade in a generated prediction-market sequence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TradeType {
    /// Buy a complete set, locking one collateral unit per share.
    Buy,
    /// Sell shares back, burning a complete set and releasing collateral.
    Sell,
    /// Merge a complete set, burning it and releasing collateral.
    Merge,
}

/// One trade in a generated prediction-market sequence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MarketTrade {
    /// Buy, sell or merge.
    pub trade_type: TradeType,
    /// Size in share/collateral units. Always positive.
    pub size: i128,
    /// Outcome side associated with the trade.
    pub outcome: Outcome,
    /// Recent ledger timestamp, always positive.
    pub timestamp: u32,
    /// Unique identifier derived from the trade's position in the sequence.
    pub trade_id: u64,
}

/// Payouts produced by resolving a [`MarketLedger`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolutionPayout {
    /// Payout per outcome index, in outcome order.
    pub payouts: Vec<i128>,
    /// Sum of all payouts.
    pub total_paid: i128,
    /// Collateral left in the market after payouts (rounding dust).
    pub remaining_collateral: i128,
}

/// Complete-set market ledger tracking collateral and every outcome's supply.
///
/// Invariant: every outcome has the same outstanding supply and that supply
/// equals [`MarketLedger::locked_collateral`]. A `Buy` mints a complete set,
/// while `Sell` and `Merge` burn as much of a complete set as the locked
/// collateral can cover.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarketLedger {
    /// Outstanding complete-set shares per outcome.
    shares: Vec<i128>,
    /// Collateral locked behind the outstanding complete sets.
    locked_collateral: i128,
}

impl MarketLedger {
    /// Creates an empty ledger with at least [`MIN_MARKET_OUTCOMES`] outcomes.
    ///
    /// # Panics
    ///
    /// Panics if `outcomes` is less than [`MIN_MARKET_OUTCOMES`].
    pub fn new(outcomes: usize) -> Self {
        assert!(
            outcomes >= MIN_MARKET_OUTCOMES,
            "a prediction market needs at least {MIN_MARKET_OUTCOMES} outcomes"
        );
        Self {
            shares: vec![0; outcomes],
            locked_collateral: 0,
        }
    }

    /// Number of outcomes in this market.
    pub fn outcomes(&self) -> usize {
        self.shares.len()
    }

    /// Outstanding complete-set shares for every outcome.
    pub fn shares(&self) -> &[i128] {
        &self.shares
    }

    /// Collateral backing the outstanding complete sets.
    pub fn locked_collateral(&self) -> i128 {
        self.locked_collateral
    }

    /// Whether all outcome supplies equal the locked collateral.
    pub fn is_conserved(&self) -> bool {
        !self.shares.is_empty()
            && self
                .shares
                .iter()
                .all(|shares| *shares == self.locked_collateral)
    }

    /// Applies a trade and returns the number of shares actually executed.
    ///
    /// `Buy` mints `size` complete sets. `Sell` and `Merge` burn at most the
    /// locked collateral available, so they never underflow the backing.
    pub fn apply_trade(&mut self, trade: &MarketTrade) -> i128 {
        let requested = trade.size.max(0);
        if requested == 0 {
            return 0;
        }
        match trade.trade_type {
            TradeType::Buy => {
                self.locked_collateral = self.locked_collateral.saturating_add(requested);
                for shares in &mut self.shares {
                    *shares = shares.saturating_add(requested);
                }
                requested
            }
            TradeType::Sell | TradeType::Merge => {
                let executed = requested.min(self.locked_collateral);
                if executed == 0 {
                    return 0;
                }
                self.locked_collateral -= executed;
                for shares in &mut self.shares {
                    *shares -= executed;
                }
                executed
            }
        }
    }

    /// Resolves the market using `Yes`, `No` or `Invalid`.
    ///
    /// `Yes` pays outcome 0, `No` pays outcome 1, and `Invalid` refunds the
    /// locked collateral evenly across every outcome.
    pub fn resolve(&self, resolution: Outcome) -> ResolutionPayout {
        match resolution {
            Outcome::Yes => self.resolve_winner(0),
            Outcome::No => self.resolve_winner(1),
            Outcome::Invalid => self.resolve_invalid(),
        }
    }

    /// Pays the winning outcome index and leaves every other outcome at zero.
    ///
    /// # Panics
    ///
    /// Panics if `winner` is not a valid outcome index.
    pub fn resolve_winner(&self, winner: usize) -> ResolutionPayout {
        assert!(
            winner < self.shares.len(),
            "winner index {winner} is out of range for {} outcomes",
            self.shares.len()
        );
        let mut payouts = vec![0i128; self.shares.len()];
        let total_paid = self.shares[winner];
        payouts[winner] = total_paid;
        ResolutionPayout {
            payouts,
            total_paid,
            remaining_collateral: self.locked_collateral.saturating_sub(total_paid),
        }
    }

    /// Refunds locked collateral evenly across all outcomes for an invalid
    /// market. Any rounding dust remains in the market.
    pub fn resolve_invalid(&self) -> ResolutionPayout {
        let outcomes = self.shares.len() as i128;
        let per_outcome = self.locked_collateral / outcomes;
        let total_paid = per_outcome * outcomes;
        ResolutionPayout {
            payouts: vec![per_outcome; self.shares.len()],
            total_paid,
            remaining_collateral: self.locked_collateral - total_paid,
        }
    }
}

/// Generates LMSR liquidity parameters `(alpha, total_shares)`.
///
/// Both values are positive. `alpha` controls price impact and spans small
/// and whale-sized liquidity bounds; `total_shares` spans dust-sized to full
/// [`MAX_TRADE_SIZE`] supplies.
pub fn lmsr_liquidity_params() -> impl Strategy<Value = (i128, i128)> {
    let alphas = vec![
        1,
        10,
        100,
        1_000,
        10_000,
        100_000,
        MAX_TRADE_SIZE / 2,
        MAX_TRADE_SIZE,
    ];
    let total_shares = prop_oneof![
        1 => Just(1i128),
        2 => 1i128..=1_000_000i128,
        2 => 1i128..=MAX_TRADE_SIZE,
        1 => Just(MAX_TRADE_SIZE),
    ];
    (proptest::sample::select(alphas), total_shares)
}

/// Generates an outcome resolution: `Yes`, `No` or `Invalid`.
pub fn outcome_resolution() -> impl Strategy<Value = Outcome> {
    prop_oneof![
        2 => Just(Outcome::Yes),
        2 => Just(Outcome::No),
        1 => Just(Outcome::Invalid),
    ]
}

fn trade_type() -> impl Strategy<Value = TradeType> {
    prop_oneof![
        3 => Just(TradeType::Buy),
        3 => Just(TradeType::Sell),
        2 => Just(TradeType::Merge),
    ]
}

fn trade_size() -> impl Strategy<Value = i128> {
    prop_oneof![
        3 => 1i128..=10i128,
        3 => 1i128..=1_000_000_000i128,
        2 => proptest::sample::select(vec![
            1,
            10,
            1_000,
            1_000_000,
            MAX_TRADE_SIZE / 2,
            MAX_TRADE_SIZE,
        ]),
        1 => Just(MAX_TRADE_SIZE),
    ]
}

/// Generates a trade sequence of at most `len` trades (and at least one).
///
/// The sequence mixes dust, ordinary and whale trade sizes across `Buy`,
/// `Sell` and `Merge` operations. Shrinking reduces a failing sequence to a
/// single minimal trade.
pub fn market_trade_sequence(len: usize) -> impl Strategy<Value = Vec<MarketTrade>> {
    let max_len = len.clamp(1, MAX_TRADES);
    proptest::collection::vec(
        (
            trade_type(),
            trade_size(),
            outcome_resolution(),
            1u32..=LEDGER_SEQUENCE_MAX,
        ),
        1..=max_len,
    )
    .prop_map(|raw_trades| {
        raw_trades
            .into_iter()
            .enumerate()
            .map(
                |(index, (trade_type, size, outcome, timestamp))| MarketTrade {
                    trade_type,
                    size,
                    outcome,
                    timestamp,
                    trade_id: (index as u64 + 1).saturating_mul(1_000_003),
                },
            )
            .collect()
    })
}

/// Generates a complete market test scenario: a trade sequence and a
/// resolution outcome.
pub fn market_test_scenario(len: usize) -> impl Strategy<Value = (Vec<MarketTrade>, Outcome)> {
    (market_trade_sequence(len), outcome_resolution())
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::strategy::ValueTree as _;
    use proptest::test_runner::{TestError, TestRunner};

    fn buy(size: i128, outcome: Outcome, trade_id: u64) -> MarketTrade {
        MarketTrade {
            trade_type: TradeType::Buy,
            size,
            outcome,
            timestamp: 1,
            trade_id,
        }
    }

    #[test]
    fn binary_and_multi_outcome_resolutions_conserve_backing() {
        let trades = [
            buy(100, Outcome::Yes, 1),
            MarketTrade {
                trade_type: TradeType::Sell,
                size: 25,
                outcome: Outcome::No,
                timestamp: 2,
                trade_id: 2,
            },
            MarketTrade {
                trade_type: TradeType::Merge,
                size: 10,
                outcome: Outcome::Yes,
                timestamp: 3,
                trade_id: 3,
            },
        ];

        let mut binary = MarketLedger::new(2);
        for trade in &trades {
            binary.apply_trade(trade);
            assert!(binary.is_conserved());
        }
        assert_eq!(binary.locked_collateral(), 65);
        assert_eq!(binary.shares(), &[65, 65]);

        for resolution in [Outcome::Yes, Outcome::No] {
            let payout = binary.resolve(resolution);
            assert_eq!(payout.total_paid, 65);
            assert_eq!(payout.remaining_collateral, 0);
            assert_eq!(payout.payouts.iter().sum::<i128>(), 65);
        }

        let invalid = binary.resolve(Outcome::Invalid);
        assert_eq!(invalid.payouts, vec![32, 32]);
        assert_eq!(invalid.total_paid, 64);
        assert_eq!(invalid.remaining_collateral, 1);

        let mut multi = MarketLedger::new(3);
        for trade in &trades {
            multi.apply_trade(trade);
            assert!(multi.is_conserved());
        }
        assert_eq!(multi.locked_collateral(), 65);
        assert_eq!(multi.shares(), &[65, 65, 65]);
        for winner in 0..3 {
            let payout = multi.resolve_winner(winner);
            assert_eq!(payout.payouts[winner], 65);
            assert_eq!(payout.total_paid, 65);
            assert_eq!(payout.remaining_collateral, 0);
            for (index, amount) in payout.payouts.iter().enumerate() {
                if index != winner {
                    assert_eq!(*amount, 0);
                }
            }
        }
        let invalid = multi.resolve(Outcome::Invalid);
        assert_eq!(invalid.payouts, vec![21, 21, 21]);
        assert_eq!(invalid.total_paid, 63);
        assert_eq!(invalid.remaining_collateral, 2);
    }

    #[test]
    fn sells_and_merges_never_burn_more_than_locked_collateral() {
        let mut ledger = MarketLedger::new(2);
        ledger.apply_trade(&buy(5, Outcome::Yes, 1));
        let sell = MarketTrade {
            trade_type: TradeType::Sell,
            size: 100,
            outcome: Outcome::Yes,
            timestamp: 2,
            trade_id: 2,
        };
        assert_eq!(ledger.apply_trade(&sell), 5);
        assert_eq!(ledger.locked_collateral(), 0);
        assert!(ledger.is_conserved());

        let merge = MarketTrade {
            trade_type: TradeType::Merge,
            size: 10,
            outcome: Outcome::No,
            timestamp: 3,
            trade_id: 3,
        };
        assert_eq!(ledger.apply_trade(&merge), 0);
        assert_eq!(ledger.shares(), &[0, 0]);
        assert!(ledger.is_conserved());
    }

    #[test]
    fn trade_sequences_reach_dust_whales_and_every_trade_type() {
        let mut runner = TestRunner::deterministic();
        let mut saw_dust = false;
        let mut saw_whale = false;
        let mut saw_types = [false; 3];
        let mut saw_outcomes = [false; 3];

        for _ in 0..128 {
            let trades = market_trade_sequence(MAX_TRADES)
                .new_tree(&mut runner)
                .unwrap()
                .current();
            assert!(!trades.is_empty());
            assert!(trades.len() <= MAX_TRADES);
            for trade in trades {
                assert!(trade.size > 0);
                assert!(trade.timestamp > 0);
                if trade.size <= 10 {
                    saw_dust = true;
                }
                if trade.size >= MAX_TRADE_SIZE / 2 {
                    saw_whale = true;
                }
                saw_types[trade.trade_type as usize] = true;
                saw_outcomes[trade.outcome as usize] = true;
            }
        }
        assert!(saw_dust && saw_whale);
        assert_eq!(saw_types, [true; 3]);
        assert_eq!(saw_outcomes, [true; 3]);
    }

    #[test]
    fn outcome_and_liquidity_strategies_cover_boundaries() {
        let mut runner = TestRunner::deterministic();
        let mut outcomes = [false; 3];
        for _ in 0..128 {
            let outcome = outcome_resolution()
                .new_tree(&mut runner)
                .unwrap()
                .current();
            outcomes[outcome as usize] = true;
        }
        assert_eq!(outcomes, [true; 3]);

        let mut saw_small_alpha = false;
        let mut saw_large_alpha = false;
        let mut saw_small_shares = false;
        let mut saw_large_shares = false;
        for _ in 0..128 {
            let (alpha, total_shares) = lmsr_liquidity_params()
                .new_tree(&mut runner)
                .unwrap()
                .current();
            assert!(alpha > 0);
            assert!(total_shares > 0);
            if alpha == 1 {
                saw_small_alpha = true;
            }
            if alpha == MAX_TRADE_SIZE {
                saw_large_alpha = true;
            }
            if total_shares == 1 {
                saw_small_shares = true;
            }
            if total_shares == MAX_TRADE_SIZE {
                saw_large_shares = true;
            }
        }
        assert!(saw_small_alpha && saw_large_alpha);
        assert!(saw_small_shares && saw_large_shares);
    }

    #[test]
    fn failing_trade_sequence_shrinks_to_one_trade() {
        let config = ProptestConfig {
            failure_persistence: None,
            max_shrink_iters: 4_096,
            ..ProptestConfig::with_cases(16)
        };
        let mut runner = TestRunner::new(config);
        let outcome = runner.run(&market_trade_sequence(MAX_TRADES), |_| {
            Err::<(), _>(TestCaseError::fail("always fails for shrinking"))
        });
        match outcome {
            Err(TestError::Fail(_, trades)) => {
                assert_eq!(trades.len(), 1);
                assert_eq!(trades[0].trade_id, 1_000_003);
            }
            other => panic!("expected a shrunk counterexample, got {other:?}"),
        }
    }

    proptest! {
        #[test]
        fn generated_sequences_conserve_complete_set_collateral(
            trades in market_trade_sequence(MAX_TRADES),
        ) {
            prop_assert!(!trades.is_empty());
            prop_assert!(trades.len() <= MAX_TRADES);
            let mut ledger = MarketLedger::new(2);
            for (index, trade) in trades.iter().enumerate() {
                prop_assert!(trade.size > 0);
                prop_assert!(trade.timestamp > 0);
                prop_assert_eq!(
                    trade.trade_id,
                    (index as u64 + 1).saturating_mul(1_000_003)
                );
                let executed = ledger.apply_trade(trade);
                prop_assert!(executed >= 0);
                prop_assert!(executed <= trade.size);
                prop_assert!(ledger.is_conserved());
                prop_assert_eq!(ledger.locked_collateral(), ledger.shares()[0]);
                prop_assert!(ledger.locked_collateral() >= 0);
            }
        }

        #[test]
        fn resolution_payouts_never_exceed_locked_collateral(
            trades in market_trade_sequence(MAX_TRADES),
            resolution in outcome_resolution(),
            outcomes in MIN_MARKET_OUTCOMES..=MAX_MARKET_OUTCOMES,
        ) {
            let mut ledger = MarketLedger::new(outcomes);
            for trade in &trades {
                ledger.apply_trade(trade);
            }
            prop_assert!(ledger.is_conserved());
            prop_assert_eq!(ledger.shares().len(), outcomes);

            let payout = ledger.resolve(resolution);
            prop_assert_eq!(payout.payouts.len(), outcomes);
            prop_assert!(payout.total_paid >= 0);
            prop_assert!(payout.total_paid <= ledger.locked_collateral());
            prop_assert_eq!(
                payout.total_paid + payout.remaining_collateral,
                ledger.locked_collateral()
            );
            prop_assert_eq!(
                payout.payouts.iter().sum::<i128>(),
                payout.total_paid
            );
            if resolution != Outcome::Invalid {
                prop_assert_eq!(payout.total_paid, ledger.locked_collateral());
                prop_assert_eq!(payout.remaining_collateral, 0);
            }

            for winner in 0..outcomes {
                let winner_payout = ledger.resolve_winner(winner);
                prop_assert_eq!(winner_payout.payouts.len(), outcomes);
                prop_assert_eq!(winner_payout.payouts[winner], ledger.locked_collateral());
                prop_assert_eq!(winner_payout.total_paid, ledger.locked_collateral());
                prop_assert_eq!(winner_payout.remaining_collateral, 0);
                for (index, amount) in winner_payout.payouts.iter().enumerate() {
                    if index != winner {
                        prop_assert_eq!(*amount, 0);
                    }
                }
            }
        }

        #[test]
        fn market_test_scenarios_have_trades_and_a_resolution(
            (trades, resolution) in market_test_scenario(MAX_TRADES),
        ) {
            prop_assert!(!trades.is_empty());
            prop_assert!(trades.len() <= MAX_TRADES);
            prop_assert!(matches!(
                resolution,
                Outcome::Yes | Outcome::No | Outcome::Invalid
            ));
        }
    }
}
