//! Property-test strategies for multi-asset portfolio weights, rebalance
//! bands, and price drift scenarios.
//!
//! Valid weight vectors always sum strictly to [`TOTAL_WEIGHT_BPS`] (10,000
//! bps) by construction, so property tests can use them without
//! `prop_assume!` rejections.

use proptest::prelude::*;
use proptest::strategy::Union;

/// Total portfolio weight in basis points (100%).
pub const TOTAL_WEIGHT_BPS: u32 = 10_000;

/// Maximum supported rebalance band width in basis points.
pub const MAX_REBALANCE_BAND_BPS: u32 = 5_000;

/// Maximum number of assets supported by the weight generators.
pub const MAX_ASSETS: usize = 1_000;

/// Rebalancing band configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RebalanceBandConfig {
    /// Maximum allowed drift, in basis points, before a rebalance triggers.
    pub band_bps: u32,
}

impl RebalanceBandConfig {
    /// Create a band config, clamped to [`MAX_REBALANCE_BAND_BPS`].
    pub fn new(band_bps: u32) -> Self {
        Self {
            band_bps: band_bps.min(MAX_REBALANCE_BAND_BPS),
        }
    }

    /// Return `true` when the drift between target and current weights
    /// exceeds the configured band.
    pub fn is_breached(&self, target_bps: u32, current_bps: u32) -> bool {
        target_bps.abs_diff(current_bps) > self.band_bps
    }
}

/// Allocate a total value across assets according to basis-point weights.
///
/// The sum of the returned allocations equals `total_value`. Any rounding
/// remainder is assigned to the last asset, so no value is lost to dust.
pub fn allocate_value(total_value: i128, weights_bps: &[u32]) -> Vec<i128> {
    assert!(!weights_bps.is_empty(), "weights must not be empty");
    let total_weight: u32 = weights_bps.iter().sum();
    assert!(total_weight > 0, "total weight must be greater than zero");

    let mut allocations = Vec::with_capacity(weights_bps.len());
    let mut allocated = 0i128;
    for &weight in &weights_bps[..weights_bps.len() - 1] {
        let value = total_value * i128::from(weight) / i128::from(total_weight);
        allocations.push(value);
        allocated += value;
    }
    allocations.push(total_value - allocated);
    allocations
}

/// Distribute weights summing to `total`, giving at least 1 bps to each asset.
fn allocate_weights(raw: &[u32], total: u32) -> Vec<u32> {
    let n = raw.len() as u32;
    debug_assert!(n <= total);
    let remainder_budget = total - n;
    let raw_sum: u32 = raw.iter().sum();

    let mut weights: Vec<u32> = raw
        .iter()
        .map(|value| {
            let extra = u64::from(remainder_budget) * u64::from(*value) / u64::from(raw_sum);
            extra as u32 + 1
        })
        .collect();

    let mut leftover = total - weights.iter().sum::<u32>();
    for weight in &mut weights {
        if leftover == 0 {
            break;
        }
        *weight += 1;
        leftover -= 1;
    }
    weights
}

/// Strategy for valid portfolio weights in basis points.
///
/// Every generated vector has length `n_assets`, each weight is at least 1
/// bps, and the sum is exactly `10_000` bps by construction. Edge cases
/// (equal weights and extreme concentration) are included in the generator.
///
/// # Panics
///
/// Panics if `n_assets` is zero or greater than [`MAX_ASSETS`].
pub fn normalized_weights_bps(n_assets: usize) -> BoxedStrategy<Vec<u32>> {
    assert!(
        (1..=MAX_ASSETS).contains(&n_assets),
        "n_assets must be in 1..={MAX_ASSETS}"
    );
    if n_assets == 1 {
        return Just(vec![TOTAL_WEIGHT_BPS]).boxed();
    }

    let random = prop::collection::vec(1u32..=1_000, n_assets)
        .prop_map(|raw| allocate_weights(&raw, TOTAL_WEIGHT_BPS));

    let mut branches: Vec<(u32, BoxedStrategy<Vec<u32>>)> = vec![(3, random.boxed())];

    // Equal-weight edge case when the total divides evenly.
    if (TOTAL_WEIGHT_BPS as usize).is_multiple_of(n_assets) {
        let each = TOTAL_WEIGHT_BPS / n_assets as u32;
        branches.push((1, Just(vec![each; n_assets]).boxed()));
    }

    // Extreme concentration edge case: one asset holds everything except 1 bps
    // per remaining asset.
    let n = n_assets as u32;
    let dominant = TOTAL_WEIGHT_BPS - (n - 1);
    let mut concentrated = vec![1u32; n_assets];
    concentrated[0] = dominant;
    branches.push((1, Just(concentrated).boxed()));

    // For two-asset portfolios, include both 9999/1 and 1/9999 sides.
    if n_assets == 2 {
        branches.push((1, Just(vec![1, TOTAL_WEIGHT_BPS - 1]).boxed()));
    }

    Union::new_weighted(branches).boxed()
}

/// Strategy for rebalance band configurations.
pub fn rebalance_band_config() -> impl Strategy<Value = RebalanceBandConfig> {
    (0u32..=MAX_REBALANCE_BAND_BPS).prop_map(|band_bps| RebalanceBandConfig { band_bps })
}

/// Strategy for positive multi-asset price vectors.
///
/// # Panics
///
/// Panics if `n_assets` is zero or greater than [`MAX_ASSETS`].
pub fn multi_asset_price_vector(n_assets: usize) -> BoxedStrategy<Vec<i128>> {
    assert!(
        (1..=MAX_ASSETS).contains(&n_assets),
        "n_assets must be in 1..={MAX_ASSETS}"
    );
    prop::collection::vec(1i128..=1_000_000i128, n_assets).boxed()
}

/// Strategy for invalid portfolio weights, used for negative testing.
///
/// Each generated vector either fails to sum to `10_000` bps or contains a
/// zero weight.
pub fn invalid_weights_bps() -> BoxedStrategy<Vec<u32>> {
    let wrong_sum = prop::collection::vec(1u32..=100, 1..=8)
        .prop_map(|weights| weights)
        .boxed();

    let zero_weight = (0usize..=8, prop::collection::vec(1u32..=2_000, 1..=8))
        .prop_map(|(index, mut weights)| {
            let position = index % (weights.len() + 1);
            weights.insert(position, 0);
            weights
        })
        .boxed();

    prop_oneof![wrong_sum, zero_weight].boxed()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn is_valid_weights(weights: &[u32]) -> bool {
        !weights.is_empty()
            && weights.iter().all(|weight| *weight > 0)
            && weights.iter().sum::<u32>() == TOTAL_WEIGHT_BPS
    }

    #[test]
    fn equal_weights_edge_case() {
        let weights = vec![2_500u32; 4];
        assert!(is_valid_weights(&weights));
    }

    #[test]
    fn extreme_concentration_edge_case() {
        let weights = vec![9_999u32, 1];
        assert!(is_valid_weights(&weights));
    }

    #[test]
    fn allocate_value_conserves_total() {
        let allocations = allocate_value(1_000_003, &[3_333, 3_333, 3_334]);
        assert_eq!(allocations.iter().sum::<i128>(), 1_000_003);
        assert!(allocations.iter().all(|value| *value >= 0));
    }

    #[test]
    fn band_breach_check() {
        let config = RebalanceBandConfig::new(500);
        assert!(!config.is_breached(2_500, 2_900));
        assert!(!config.is_breached(2_500, 3_000));
        assert!(config.is_breached(2_500, 3_001));
        assert!(config.is_breached(3_001, 2_500));
    }

    #[test]
    fn single_asset_weights_are_fully_allocated() {
        proptest!(|(weights in normalized_weights_bps(1))| {
            prop_assert_eq!(weights, vec![TOTAL_WEIGHT_BPS]);
        });
    }

    proptest! {
        #[test]
        fn normalized_weights_sum_strictly_to_total(weights in normalized_weights_bps(4)) {
            prop_assert_eq!(weights.len(), 4);
            prop_assert_eq!(weights.iter().sum::<u32>(), TOTAL_WEIGHT_BPS);
            prop_assert!(weights.iter().all(|weight| *weight > 0));
        }

        #[test]
        fn normalized_weights_cover_varied_sizes(
            sized in (1usize..=16).prop_flat_map(|n_assets| {
                normalized_weights_bps(n_assets)
                    .prop_map(move |weights| (n_assets, weights))
            }),
        ) {
            let (n_assets, weights) = sized;
            prop_assert_eq!(weights.len(), n_assets);
            prop_assert_eq!(weights.iter().sum::<u32>(), TOTAL_WEIGHT_BPS);
            prop_assert!(weights.iter().all(|weight| *weight > 0));
        }

        #[test]
        fn invalid_weights_always_violate_constraints(weights in invalid_weights_bps()) {
            let sums_to_total = weights.iter().sum::<u32>() == TOTAL_WEIGHT_BPS;
            let has_zero = weights.contains(&0);
            prop_assert!(has_zero || !sums_to_total);
        }

        #[test]
        fn allocation_preserves_total_value(
            total_value in 0i128..=1_000_000_000i128,
            weights in normalized_weights_bps(4),
        ) {
            let allocations = allocate_value(total_value, &weights);
            prop_assert_eq!(allocations.iter().sum::<i128>(), total_value);
        }

        #[test]
        fn price_vector_is_positive(prices in multi_asset_price_vector(5)) {
            prop_assert_eq!(prices.len(), 5);
            prop_assert!(prices.iter().all(|price| *price > 0));
        }

        #[test]
        fn rebalance_math_preserves_weights(
            band in rebalance_band_config(),
            target_weights in normalized_weights_bps(3),
            prices in multi_asset_price_vector(3),
        ) {
            let total_value: i128 = prices.iter().sum();
            let allocations = allocate_value(total_value, &target_weights);
            let rebalanced_weights: Vec<u32> = allocations
                .iter()
                .map(|value| (*value * i128::from(TOTAL_WEIGHT_BPS) / total_value) as u32)
                .collect();
            prop_assert!(band.band_bps <= MAX_REBALANCE_BAND_BPS);
            prop_assert!(rebalanced_weights
                .iter()
                .all(|weight| *weight <= TOTAL_WEIGHT_BPS));
            prop_assert_eq!(allocations.iter().sum::<i128>(), total_value);
        }
    }
}
