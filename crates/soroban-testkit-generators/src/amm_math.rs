//! Proptest strategies for AMM reserve ratios, concentrated-liquidity ticks
//! and multi-hop swap paths.
//!
//! Every generated value satisfies its mathematical preconditions without
//! rejection sampling: reserves are non-zero, tick ranges obey
//! `tick_lower < tick_upper` and `tick % tick_spacing == 0`, and sqrt prices
//! stay inside the canonical Q64.64 bounds.

use proptest::prelude::*;

/// Minimum tick supported by the canonical concentrated-liquidity range.
pub const MIN_TICK: i32 = -887_272;
/// Maximum tick supported by the canonical concentrated-liquidity range.
pub const MAX_TICK: i32 = 887_272;
/// Minimum sqrt price ratio (Q64.64) at `MIN_TICK`.
pub const MIN_SQRT_RATIO: u128 = 4_295_128_739;
/// Maximum sqrt price ratio (Q64.64) at `MAX_TICK`.
pub const MAX_SQRT_RATIO: u128 = 1u128 << 127;

/// A pair of AMM reserves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PoolReserves {
    pub reserve_a: u128,
    pub reserve_b: u128,
}

impl PoolReserves {
    /// Constant-product invariant `k = reserve_a * reserve_b`.
    pub fn k(&self) -> u128 {
        self.reserve_a.saturating_mul(self.reserve_b)
    }

    /// Larger reserve divided by the smaller reserve.
    pub fn ratio(&self) -> u128 {
        let (high, low) = if self.reserve_a >= self.reserve_b {
            (self.reserve_a, self.reserve_b)
        } else {
            (self.reserve_b, self.reserve_a)
        };
        if low == 0 {
            u128::MAX
        } else {
            high / low
        }
    }
}

/// A concentrated-liquidity tick range.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TickRange {
    pub tick_lower: i32,
    pub tick_upper: i32,
    pub tick_spacing: i32,
}

/// One hop of a swap route.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SwapHop {
    pub amount_in: u128,
    pub zero_for_one: bool,
}

/// Generates realistic reserve pairs from balanced 1:1 pools to 10^9:1 pools.
pub fn pool_reserves() -> impl Strategy<Value = PoolReserves> {
    prop_oneof![
        2 => (1_000u128..=1_000_000_000_000u128).prop_map(|reserve| PoolReserves {
            reserve_a: reserve,
            reserve_b: reserve,
        }),
        2 => (1_000u128..=1_000_000_000_000u128, 1u128..=1_000u128).prop_map(
            |(base, factor)| PoolReserves {
                reserve_a: base,
                reserve_b: base.saturating_mul(factor).max(1),
            }
        ),
        1 => asymmetric_pool_reserves(),
        1 => (1u128..=1_000u128).prop_map(|dust| PoolReserves {
            reserve_a: dust,
            reserve_b: 1_000_000_000,
        }),
    ]
}

/// Generates extreme-asymmetry pools up to a 10^9:1 ratio in either direction.
pub fn asymmetric_pool_reserves() -> impl Strategy<Value = PoolReserves> {
    let ratios = vec![1u128, 10, 1_000, 1_000_000, 1_000_000_000];
    (
        1_000u128..=1_000_000u128,
        proptest::sample::select(ratios),
        any::<bool>(),
    )
        .prop_map(|(base, ratio, a_is_small)| {
            let large = base.saturating_mul(ratio);
            if a_is_small {
                PoolReserves {
                    reserve_a: base,
                    reserve_b: large,
                }
            } else {
                PoolReserves {
                    reserve_a: large,
                    reserve_b: base,
                }
            }
        })
}

/// Generates a valid tick range aligned to `tick_spacing`.
pub fn tick_range(tick_spacing: i32) -> impl Strategy<Value = TickRange> {
    let spacing = tick_spacing.max(1);
    let max_index = MAX_TICK / spacing;
    (-max_index..max_index).prop_flat_map(move |lower_index| {
        let max_width = max_index - lower_index;
        (1..=max_width).prop_map(move |width| TickRange {
            tick_lower: lower_index * spacing,
            tick_upper: (lower_index + width) * spacing,
            tick_spacing: spacing,
        })
    })
}

/// Generates a Q64.64 sqrt price inside the canonical bounds, with edge weighting.
pub fn sqrt_price_x64() -> impl Strategy<Value = u128> {
    prop_oneof![
        1 => Just(MIN_SQRT_RATIO),
        1 => Just(MAX_SQRT_RATIO),
        1 => Just(1u128 << 64),
        4 => MIN_SQRT_RATIO..=MAX_SQRT_RATIO,
    ]
}

fn hop_strategy() -> impl Strategy<Value = SwapHop> {
    prop_oneof![
        1 => Just(SwapHop {
            amount_in: 1,
            zero_for_one: true,
        }),
        1 => Just(SwapHop {
            amount_in: 1,
            zero_for_one: false,
        }),
        3 => (1u128..=1_000_000_000_000u128, any::<bool>()).prop_map(|(amount_in, zero_for_one)| {
            SwapHop {
                amount_in,
                zero_for_one,
            }
        }),
    ]
}

/// Generates a swap route of `1..=max_hops` hops.
pub fn swap_hop_sequence(max_hops: usize) -> impl Strategy<Value = Vec<SwapHop>> {
    let max = max_hops.max(1);
    proptest::collection::vec(hop_strategy(), 1..=max)
}

/// Constant-product output amount for `amount_in` against `reserves`.
pub fn constant_product_out(reserves: PoolReserves, zero_for_one: bool, amount_in: u128) -> u128 {
    let (reserve_in, reserve_out) = if zero_for_one {
        (reserves.reserve_a, reserves.reserve_b)
    } else {
        (reserves.reserve_b, reserves.reserve_a)
    };
    if reserve_in == 0 {
        return 0;
    }
    let numerator = reserve_out.saturating_mul(amount_in);
    numerator / reserve_in.saturating_add(amount_in)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::strategy::ValueTree as _;
    use proptest::test_runner::TestRunner;

    #[test]
    fn tick_ranges_obey_spacing_and_ordering() {
        let mut runner = TestRunner::deterministic();
        for spacing in [1, 10, 60, 200] {
            for _ in 0..20 {
                let range = tick_range(spacing).new_tree(&mut runner).unwrap().current();
                assert!(range.tick_lower < range.tick_upper);
                assert_eq!(range.tick_lower % spacing, 0);
                assert_eq!(range.tick_upper % spacing, 0);
                assert!(range.tick_lower >= MIN_TICK);
                assert!(range.tick_upper <= MAX_TICK);
            }
        }
    }

    #[test]
    fn sqrt_prices_stay_inside_canonical_bounds() {
        let mut runner = TestRunner::deterministic();
        for _ in 0..20 {
            let price = sqrt_price_x64().new_tree(&mut runner).unwrap().current();
            assert!(price >= MIN_SQRT_RATIO && price <= MAX_SQRT_RATIO);
        }
    }

    proptest! {
        #[test]
        fn constant_product_swap_never_decreases_k(
            reserves in pool_reserves(),
            amount_in in prop_oneof![Just(1u128), 1u128..=1_000_000u128],
            zero_for_one in any::<bool>(),
        ) {
            let k_before = reserves.k();
            let amount_out = constant_product_out(reserves, zero_for_one, amount_in);
            let (new_a, new_b) = if zero_for_one {
                (reserves.reserve_a + amount_in, reserves.reserve_b - amount_out)
            } else {
                (reserves.reserve_a - amount_out, reserves.reserve_b + amount_in)
            };
            let k_after = new_a.saturating_mul(new_b);
            prop_assert!(k_after >= k_before);
            prop_assert!(amount_out <= reserves.reserve_b.max(reserves.reserve_a));
        }

        #[test]
        fn generated_pools_and_routes_satisfy_preconditions(
            reserves in pool_reserves(),
            hops in swap_hop_sequence(4),
        ) {
            prop_assert!(reserves.reserve_a > 0 && reserves.reserve_b > 0);
            prop_assert!(reserves.ratio() <= 1_000_000_000);
            prop_assert!(!hops.is_empty() && hops.len() <= 4);
            prop_assert!(hops.iter().all(|hop| hop.amount_in > 0));
        }
    }
}
