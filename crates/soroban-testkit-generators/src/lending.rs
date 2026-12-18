//! Proptest strategies for lending market health factors, LTV tiers and
//! liquidation cascades.

use proptest::prelude::*;

/// Health factor scale: 10_000 == 1.0.
pub const HEALTH_FACTOR_SCALE: u128 = 10_000;
/// Maximum liquidation bonus in basis points.
pub const MAX_LIQUIDATION_BONUS_BPS: u32 = 1_000;

/// A correlated borrower position.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BorrowerPosition {
    pub collateral: u128,
    pub debt: u128,
    pub oracle_price: u128,
    pub max_ltv_bps: u32,
    pub liquidation_threshold_bps: u32,
}

/// Health regime of a position.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LendingRegime {
    Healthy,
    Boundary,
    Liquidatable,
    BadDebt,
}

/// Pattern of a generated price shock trajectory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShockPattern {
    GradualDecay,
    FlashCrash,
    PartialRecovery,
}

/// A sequence of oracle prices.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PriceShockTrajectory {
    pub prices: Vec<u128>,
    pub pattern: ShockPattern,
}

/// A piecewise interest-rate curve.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InterestRateCurve {
    pub base_rate_bps: u32,
    pub slope_bps: u32,
    pub kink_utilization_bps: u32,
    pub jump_slope_bps: u32,
}

/// Collateral value in the same units as debt.
pub fn collateral_value(position: &BorrowerPosition) -> u128 {
    position.collateral.saturating_mul(position.oracle_price) / 1_000_000
}

/// Health factor in basis points (`10_000 == 1.0`).
pub fn health_factor_bps(position: &BorrowerPosition) -> u128 {
    if position.debt == 0 {
        return u128::MAX;
    }
    collateral_value(position).saturating_mul(HEALTH_FACTOR_SCALE) / position.debt
}

/// Classifies a position into a lending regime.
pub fn lending_regime(position: &BorrowerPosition) -> LendingRegime {
    let hf = health_factor_bps(position);
    if hf < u128::from(position.liquidation_threshold_bps) {
        LendingRegime::BadDebt
    } else if hf < HEALTH_FACTOR_SCALE {
        LendingRegime::Liquidatable
    } else if hf <= HEALTH_FACTOR_SCALE + 50 {
        LendingRegime::Boundary
    } else {
        LendingRegime::Healthy
    }
}

/// Liquidation bonus capped at [`MAX_LIQUIDATION_BONUS_BPS`].
pub fn liquidation_bonus_bps(close_factor_bps: u32, requested_bonus_bps: u32) -> u32 {
    let scaled = u64::from(requested_bonus_bps) * u64::from(close_factor_bps.min(10_000)) / 10_000;
    (scaled as u32).min(MAX_LIQUIDATION_BONUS_BPS)
}

/// Generates a healthy or boundary-health position under `max_ltv_bps`.
pub fn borrower_position(max_ltv_bps: u32) -> impl Strategy<Value = BorrowerPosition> {
    let ltv = max_ltv_bps.min(9_500);
    (
        1_000u128..=1_000_000_000u128,
        1u128..=1_000_000u128,
        1u32..=100u32,
    )
        .prop_map(move |(collateral, oracle_price, health_pct)| {
            let value = collateral.saturating_mul(oracle_price) / 1_000_000;
            let target_hf = 10_000u128 + u128::from(health_pct) * 100;
            let debt = (value * HEALTH_FACTOR_SCALE / target_hf).max(1);
            let _ = ltv;
            BorrowerPosition {
                collateral,
                debt,
                oracle_price,
                max_ltv_bps: ltv,
                liquidation_threshold_bps: 8_000,
            }
        })
}

/// Generates a liquidatable or bad-debt position below `liq_threshold_bps`.
pub fn underwater_position(liq_threshold_bps: u32) -> impl Strategy<Value = BorrowerPosition> {
    let threshold = liq_threshold_bps.max(1);
    (
        1_000u128..=1_000_000_000u128,
        1u128..=1_000_000u128,
        1u32..=100u32,
    )
        .prop_map(move |(collateral, oracle_price, depth_pct)| {
            let value = collateral.saturating_mul(oracle_price) / 1_000_000;
            let target_hf = u128::from(threshold) * u128::from(depth_pct) / 200;
            let debt = (value * HEALTH_FACTOR_SCALE / target_hf.max(1)).max(1);
            BorrowerPosition {
                collateral,
                debt,
                oracle_price,
                max_ltv_bps: 7_500,
                liquidation_threshold_bps: threshold,
            }
        })
}

/// Generates a price shock trajectory of `steps` prices.
pub fn price_shock_trajectory(steps: usize) -> impl Strategy<Value = PriceShockTrajectory> {
    let count = steps.max(2);
    (
        1_000u128..=1_000_000u128,
        proptest::sample::select(vec![
            ShockPattern::GradualDecay,
            ShockPattern::FlashCrash,
            ShockPattern::PartialRecovery,
        ]),
        1u32..=50u32,
    )
        .prop_map(move |(start, pattern, severity_pct)| {
            let mut prices = Vec::with_capacity(count);
            let severity = u128::from(severity_pct);
            match pattern {
                ShockPattern::GradualDecay => {
                    let mut price = start;
                    for _ in 0..count {
                        prices.push(price);
                        price = (price * (100 - severity.min(50)) / 100).max(1);
                    }
                }
                ShockPattern::FlashCrash => {
                    for index in 0..count {
                        if index == count / 2 {
                            prices.push((start * (100 - severity.min(90)) / 100).max(1));
                        } else {
                            prices.push(start);
                        }
                    }
                }
                ShockPattern::PartialRecovery => {
                    let crash = (start * (100 - severity.min(80)) / 100).max(1);
                    for index in 0..count {
                        if index < count / 2 {
                            prices.push(start);
                        } else if index == count / 2 {
                            prices.push(crash);
                        } else {
                            let recovered = crash + (start - crash) / 2;
                            prices.push(recovered);
                        }
                    }
                }
            }
            PriceShockTrajectory { prices, pattern }
        })
}

/// Generates a piecewise interest-rate curve.
pub fn interest_rate_curve() -> impl Strategy<Value = InterestRateCurve> {
    (
        10u32..=500u32,
        100u32..=5_000u32,
        5_000u32..=9_500u32,
        1_000u32..=20_000u32,
    )
        .prop_map(
            |(base_rate_bps, slope_bps, kink_utilization_bps, jump_slope_bps)| InterestRateCurve {
                base_rate_bps,
                slope_bps,
                kink_utilization_bps,
                jump_slope_bps,
            },
        )
}

/// Borrow rate at `utilization_bps` on a piecewise curve.
pub fn borrow_rate_bps(curve: &InterestRateCurve, utilization_bps: u32) -> u32 {
    let utilization = utilization_bps.min(10_000);
    if utilization <= curve.kink_utilization_bps {
        let variable = u64::from(curve.slope_bps) * u64::from(utilization)
            / u64::from(curve.kink_utilization_bps.max(1));
        curve.base_rate_bps + variable as u32
    } else {
        let at_kink = curve.base_rate_bps + curve.slope_bps;
        let excess = utilization - curve.kink_utilization_bps;
        let jump = u64::from(curve.jump_slope_bps) * u64::from(excess)
            / u64::from(10_000 - curve.kink_utilization_bps);
        at_kink + jump as u32
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::strategy::{Strategy as _, ValueTree as _};
    use proptest::test_runner::TestRunner;

    #[test]
    fn generated_positions_target_healthy_and_underwater_regimes() {
        let mut runner = TestRunner::deterministic();
        for _ in 0..20 {
            let healthy = borrower_position(8_000)
                .new_tree(&mut runner)
                .unwrap()
                .current();
            let hf = health_factor_bps(&healthy);
            assert!(hf >= HEALTH_FACTOR_SCALE);
            assert!(matches!(
                lending_regime(&healthy),
                LendingRegime::Healthy | LendingRegime::Boundary
            ));
            let underwater = underwater_position(8_000)
                .new_tree(&mut runner)
                .unwrap()
                .current();
            assert!(health_factor_bps(&underwater) < 8_000);
            assert!(matches!(
                lending_regime(&underwater),
                LendingRegime::BadDebt | LendingRegime::Liquidatable
            ));
        }
    }

    #[test]
    fn trajectories_cover_all_shock_patterns() {
        let mut runner = TestRunner::deterministic();
        let mut patterns = Vec::new();
        for _ in 0..100 {
            let trajectory = price_shock_trajectory(6)
                .new_tree(&mut runner)
                .unwrap()
                .current();
            assert_eq!(trajectory.prices.len(), 6);
            assert!(trajectory.prices.iter().all(|price| *price > 0));
            if !patterns.contains(&trajectory.pattern) {
                patterns.push(trajectory.pattern);
            }
        }
        assert_eq!(patterns.len(), 3);
    }

    #[test]
    fn interest_rate_curve_is_monotonic() {
        let mut runner = TestRunner::deterministic();
        let curve = interest_rate_curve()
            .new_tree(&mut runner)
            .unwrap()
            .current();
        let mut previous = 0;
        for utilization in (0..=10_000).step_by(500) {
            let rate = borrow_rate_bps(&curve, utilization);
            assert!(rate >= previous);
            previous = rate;
        }
    }

    proptest! {
        #[test]
        fn health_factor_and_bonus_caps_hold(
            position in borrower_position(8_000),
            underwater in underwater_position(8_000),
            close_factor in 0u32..=10_000u32,
            requested_bonus in 0u32..=5_000u32,
        ) {
            prop_assert!(health_factor_bps(&position) >= HEALTH_FACTOR_SCALE);
            prop_assert!(health_factor_bps(&underwater) < 8_000);
            let bonus = liquidation_bonus_bps(close_factor, requested_bonus);
            prop_assert!(bonus <= MAX_LIQUIDATION_BONUS_BPS);
        }

        #[test]
        fn price_shock_trajectories_are_positive(trajectory in price_shock_trajectory(8)) {
            prop_assert!(trajectory.prices.len() >= 2);
            prop_assert!(trajectory.prices.iter().all(|price| *price > 0));
        }
    }
}
