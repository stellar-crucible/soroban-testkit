//! Property-test strategies for perpetual futures: leveraged positions,
//! funding-rate series, mark/index divergence, and trade sequences.

use proptest::prelude::*;

/// Maximum supported leverage.
pub const MAX_LEVERAGE: u32 = 100;

/// Direction of a perpetual position.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Long,
    Short,
}

/// A leveraged perpetual position.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PerpPosition {
    pub side: Side,
    pub collateral: i128,
    pub notional: i128,
    pub entry_price: i128,
    pub leverage: u32,
    pub maintenance_margin_bps: u32,
}

impl PerpPosition {
    /// Initial margin required to open the position.
    pub fn initial_margin(&self) -> i128 {
        self.notional / i128::from(self.leverage)
    }

    /// Maintenance margin required to keep the position open.
    pub fn maintenance_margin(&self) -> i128 {
        self.notional * i128::from(self.maintenance_margin_bps) / 10_000
    }

    /// Unrealized profit (positive) or loss (negative) at `mark_price`.
    pub fn pnl(&self, mark_price: i128) -> i128 {
        let price_delta = match self.side {
            Side::Long => mark_price - self.entry_price,
            Side::Short => self.entry_price - mark_price,
        };
        self.notional * price_delta / self.entry_price
    }

    /// Collateral plus unrealized PnL at `mark_price`.
    pub fn equity(&self, mark_price: i128) -> i128 {
        self.collateral + self.pnl(mark_price)
    }

    /// Return `true` when equity is below the maintenance margin.
    pub fn is_liquidatable(&self, mark_price: i128) -> bool {
        self.equity(mark_price) < self.maintenance_margin()
    }
}

/// Result of settling a position at a mark price.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Settlement {
    /// Amount returned to the trader.
    pub trader_payout: i128,
    /// Insurance fund balance after settlement.
    pub insurance_fund: i128,
    /// Deficit the insurance fund could not cover.
    pub bad_debt: i128,
    /// `true` when the position was liquidated.
    pub liquidated: bool,
}

/// Settle a position against the insurance fund.
///
/// Conservation: `trader_payout + insurance_fund - bad_debt` always equals
/// `collateral + insurance_fund_before + pnl`.
pub fn settle_position(
    position: &PerpPosition,
    mark_price: i128,
    insurance_fund: i128,
) -> Settlement {
    let pnl = position.pnl(mark_price);
    let equity = position.collateral + pnl;

    if equity >= position.maintenance_margin() {
        return Settlement {
            trader_payout: equity,
            insurance_fund,
            bad_debt: 0,
            liquidated: false,
        };
    }

    if equity >= 0 {
        return Settlement {
            trader_payout: 0,
            insurance_fund: insurance_fund + equity,
            bad_debt: 0,
            liquidated: true,
        };
    }

    let deficit = -equity;
    let absorbed = insurance_fund.min(deficit);
    Settlement {
        trader_payout: 0,
        insurance_fund: insurance_fund - absorbed,
        bad_debt: deficit - absorbed,
        liquidated: true,
    }
}

/// Mark and index prices, with the basis bounded to +/-5%.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MarkIndexSpread {
    pub mark_price: i128,
    pub index_price: i128,
}

impl MarkIndexSpread {
    /// Basis in basis points: `(mark - index) / index * 10_000`.
    pub fn basis_bps(&self) -> i64 {
        ((self.mark_price - self.index_price) * 10_000 / self.index_price) as i64
    }
}

/// A single trade action in a perpetual trade sequence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PerpTrade {
    Open {
        side: Side,
        collateral: i128,
        leverage: u32,
        entry_price: i128,
    },
    AddMargin {
        amount: i128,
    },
    RemoveMargin {
        amount: i128,
    },
    PriceMove {
        new_price: i128,
    },
    Close {
        exit_price: i128,
    },
}

/// A generated position and its trade sequence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PerpScenario {
    pub position: PerpPosition,
    pub trades: Vec<PerpTrade>,
}

/// Strategy for valid leveraged positions respecting margin invariants:
/// `collateral >= initial_margin >= maintenance_margin`.
///
/// # Panics
///
/// Panics if `max_leverage` is zero or greater than [`MAX_LEVERAGE`].
pub fn perp_position(max_leverage: u32) -> impl Strategy<Value = PerpPosition> {
    assert!(
        (1..=MAX_LEVERAGE).contains(&max_leverage),
        "max_leverage must be in 1..={MAX_LEVERAGE}"
    );

    let leverage = prop_oneof![
        4 => 1u32..=max_leverage,
        1 => Just(max_leverage),
        1 => Just(1u32),
    ];

    (
        any::<bool>(),
        leverage,
        1i128..=1_000_000i128,
        1i128..=1_000_000i128,
    )
        .prop_flat_map(|(is_long, leverage, entry_price, size)| {
            let notional = size * i128::from(leverage);
            let initial_margin = notional / i128::from(leverage);
            let max_maintenance = 1_000u32.min(10_000 / leverage);
            let min_maintenance = 50u32.min(max_maintenance);

            (0i128..=initial_margin, min_maintenance..=max_maintenance).prop_map(
                move |(extra_collateral, maintenance_margin_bps)| PerpPosition {
                    side: if is_long { Side::Long } else { Side::Short },
                    collateral: initial_margin + extra_collateral,
                    notional,
                    entry_price,
                    leverage,
                    maintenance_margin_bps,
                },
            )
        })
}

/// Strategy for funding-rate series.
///
/// Rates are in basis points per step, in `-500..=500`. Generated values
/// include positive, negative, zero, and sign-crossing transitions.
pub fn funding_rate_series(steps: usize) -> impl Strategy<Value = Vec<i64>> {
    let rate = prop_oneof![(-500i64..=-1), Just(0i64), (1i64..=500i64),];
    let random = prop::collection::vec(rate, steps);
    let transition_template = Just(transition_series(steps));

    prop_oneof![2 => random, 1 => transition_template]
}

fn transition_series(steps: usize) -> Vec<i64> {
    (0..steps)
        .map(|index| match index % 3 {
            0 => 250,
            1 => -250,
            _ => 0,
        })
        .collect()
}

/// Strategy for mark/index price divergence within +/-5% basis.
pub fn mark_index_spread() -> impl Strategy<Value = MarkIndexSpread> {
    (1i128..=1_000_000i128, -500i64..=500i64).prop_map(|(index_price, basis_bps)| {
        // Truncating division keeps small negative bases from rounding past
        // the +/-500 bps bound.
        let delta = index_price * i128::from(basis_bps) / 10_000;
        let mark_price = index_price + delta;
        MarkIndexSpread {
            mark_price,
            index_price,
        }
    })
}

/// Strategy for realistic perpetual trade sequences.
///
/// Each sequence opens a position, applies margin additions/removals and
/// price moves, and closes the position. Margin removals stay within a
/// fraction of the collateral, so sequences remain valid.
pub fn perp_trade_sequence() -> impl Strategy<Value = PerpScenario> {
    perp_position(20).prop_flat_map(|position| {
        let open = PerpTrade::Open {
            side: position.side,
            collateral: position.collateral,
            leverage: position.leverage,
            entry_price: position.entry_price,
        };
        let max_margin_step = (position.collateral / 20).max(1);

        let action = prop_oneof![
            2 => (1i128..=max_margin_step).prop_map(|amount| PerpTrade::AddMargin { amount }),
            1 => (0i128..=max_margin_step).prop_map(|amount| PerpTrade::RemoveMargin { amount }),
            2 => (1i128..=1_000_000i128).prop_map(|new_price| PerpTrade::PriceMove { new_price }),
        ];

        (prop::collection::vec(action, 0..=5), 1i128..=1_000_000i128).prop_map(
            move |(actions, exit_price)| {
                let mut trades = Vec::with_capacity(actions.len() + 2);
                trades.push(open.clone());
                trades.extend(actions);
                trades.push(PerpTrade::Close { exit_price });
                PerpScenario {
                    position: position.clone(),
                    trades,
                }
            },
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_position_pnl_and_liquidation_boundary() {
        let position = PerpPosition {
            side: Side::Long,
            collateral: 1_000,
            notional: 10_000,
            entry_price: 100,
            leverage: 10,
            maintenance_margin_bps: 500,
        };
        assert_eq!(position.initial_margin(), 1_000);
        assert_eq!(position.maintenance_margin(), 500);
        assert_eq!(position.pnl(110), 1_000);
        assert!(!position.is_liquidatable(100));
        // Equity of 500 equals the maintenance margin, so it is not liquidated.
        assert_eq!(position.equity(95), 500);
        assert!(!position.is_liquidatable(95));
        // Equity of 400 is below the 500 maintenance margin.
        assert_eq!(position.equity(94), 400);
        assert!(position.is_liquidatable(94));
    }

    #[test]
    fn short_position_pnl_is_inverted() {
        let position = PerpPosition {
            side: Side::Short,
            collateral: 1_000,
            notional: 10_000,
            entry_price: 100,
            leverage: 10,
            maintenance_margin_bps: 500,
        };
        assert_eq!(position.pnl(90), 1_000);
        assert_eq!(position.pnl(110), -1_000);
    }

    #[test]
    fn insurance_fund_covers_deficit_and_tracks_bad_debt() {
        let position = PerpPosition {
            side: Side::Long,
            collateral: 100,
            notional: 10_000,
            entry_price: 100,
            leverage: 100,
            maintenance_margin_bps: 100,
        };
        // Price falls to 98: pnl = -200, equity = -100.
        let settlement = settle_position(&position, 98, 60);
        assert!(settlement.liquidated);
        assert_eq!(settlement.trader_payout, 0);
        assert_eq!(settlement.insurance_fund, 0);
        assert_eq!(settlement.bad_debt, 40);
    }

    #[test]
    fn transition_series_covers_all_signs() {
        let series = transition_series(6);
        assert_eq!(series.len(), 6);
        assert!(series.iter().any(|rate| *rate > 0));
        assert!(series.iter().any(|rate| *rate < 0));
        assert!(series.contains(&0));
    }

    proptest! {
        #[test]
        fn positions_respect_margin_invariants(position in perp_position(20)) {
            prop_assert!(position.leverage >= 1);
            prop_assert!(position.leverage <= 20);
            prop_assert!(position.collateral >= position.initial_margin());
            prop_assert!(position.initial_margin() >= position.maintenance_margin());
        }

        #[test]
        fn funding_series_has_requested_length(series in funding_rate_series(8)) {
            prop_assert_eq!(series.len(), 8);
            prop_assert!(series.iter().all(|rate| (-500..=500).contains(rate)));
        }

        #[test]
        fn mark_index_basis_is_bounded(spread in mark_index_spread()) {
            prop_assert!(spread.mark_price > 0);
            prop_assert!(spread.index_price > 0);
            prop_assert!(spread.basis_bps().abs() <= 500);
        }

        #[test]
        fn trade_sequence_opens_and_closes(scenario in perp_trade_sequence()) {
            let starts_with_open =
                matches!(scenario.trades.first(), Some(PerpTrade::Open { .. }));
            let ends_with_close =
                matches!(scenario.trades.last(), Some(PerpTrade::Close { .. }));
            prop_assert!(scenario.trades.len() >= 2);
            prop_assert!(starts_with_open);
            prop_assert!(ends_with_close);
        }

        #[test]
        fn settlement_conserves_pnl_margin_and_insurance(
            position in perp_position(20),
            mark_price in 1i128..=2_000_000i128,
            insurance_fund in 0i128..=1_000_000_000i128,
        ) {
            let settlement = settle_position(&position, mark_price, insurance_fund);
            let expected = position.collateral + insurance_fund + position.pnl(mark_price);
            let actual = settlement.trader_payout + settlement.insurance_fund - settlement.bad_debt;
            prop_assert_eq!(actual, expected);
            prop_assert!(settlement.insurance_fund >= 0);
            prop_assert!(settlement.bad_debt >= 0);
            prop_assert!(settlement.trader_payout >= 0);
        }
    }
}
