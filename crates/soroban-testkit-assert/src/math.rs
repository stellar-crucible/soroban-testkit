//! Overflow-safe fixed-point math assertions for DeFi tests.
//!
//! AMM prices, interest accruals, and reward calculations often differ from a
//! closed-form result by a few basis points because of integer truncation.
//! These helpers compute deviations with `u128`/wider intermediates so large
//! `i128` token amounts never overflow, and zero expected values never divide
//! by zero.

/// Basis points denominator (`100% = 10_000 bps`).
pub const BPS_DENOMINATOR: u128 = 10_000;

/// WAD fixed-point scale (`1.0 = 1e18`).
pub const WAD: u128 = 1_000_000_000_000_000_000;

/// Multiplies two `u128` values into a 256-bit `(high, low)` pair.
fn mul_u128(a: u128, b: u128) -> (u128, u128) {
    let a_lo = a as u64 as u128;
    let a_hi = (a >> 64) as u64 as u128;
    let b_lo = b as u64 as u128;
    let b_hi = (b >> 64) as u64 as u128;

    let low_low = a_lo * b_lo;
    let cross_1 = a_lo * b_hi;
    let cross_2 = a_hi * b_lo;
    let high_high = a_hi * b_hi;

    let (cross, cross_overflow) = cross_1.overflowing_add(cross_2);
    let (low, low_carry) = low_low.overflowing_add(cross << 64);
    let high = high_high
        .wrapping_add(cross >> 64)
        .wrapping_add((cross_overflow as u128) << 64)
        .wrapping_add(low_carry as u128);

    (high, low)
}

/// Returns `a * b <= c * d` without overflowing a `u128`.
fn product_le(a: u128, b: u128, c: u128, d: u128) -> bool {
    mul_u128(a, b) <= mul_u128(c, d)
}

/// Divides a 256-bit `(high, low)` number by a non-zero `u128`.
fn div_u256_by_u128(numerator: (u128, u128), divisor: u128) -> ((u128, u128), u128) {
    debug_assert!(divisor != 0);
    let mut quotient_hi = 0u128;
    let mut quotient_lo = 0u128;
    let mut remainder = 0u128;

    for bit_index in (0..256).rev() {
        let bit = if bit_index >= 128 {
            (numerator.0 >> (bit_index - 128)) & 1
        } else {
            (numerator.1 >> bit_index) & 1
        };

        let overflow = remainder >= (1u128 << 127);
        let subtract = if overflow {
            // `remainder * 2 + bit` exceeds 2^128, so it is certainly >= divisor.
            remainder = remainder
                .wrapping_mul(2)
                .wrapping_add(bit)
                .wrapping_sub(divisor);
            true
        } else {
            let candidate = remainder * 2 + bit;
            if candidate >= divisor {
                remainder = candidate - divisor;
                true
            } else {
                remainder = candidate;
                false
            }
        };

        if subtract {
            if bit_index >= 128 {
                quotient_hi |= 1u128 << (bit_index - 128);
            } else {
                quotient_lo |= 1u128 << bit_index;
            }
        }
    }

    ((quotient_hi, quotient_lo), remainder)
}

/// Formats a 256-bit `(high, low)` value as decimal.
fn format_u256(value: (u128, u128)) -> String {
    if value.0 == 0 {
        return value.1.to_string();
    }

    let mut limbs = [
        value.1 as u64,
        (value.1 >> 64) as u64,
        value.0 as u64,
        (value.0 >> 64) as u64,
    ];
    let mut digits = Vec::new();

    while limbs.iter().any(|&limb| limb != 0) {
        let mut remainder = 0u128;
        for limb in limbs.iter_mut().rev() {
            let current = (remainder << 64) | (*limb as u128);
            *limb = (current / 10) as u64;
            remainder = current % 10;
        }
        digits.push((b'0' + remainder as u8) as char);
    }

    digits.iter().rev().collect()
}

fn scaled_deviation(diff: u128, scale: u128, expected_abs: u128) -> String {
    if expected_abs == 0 {
        return "undefined (expected is zero)".to_string();
    }
    let quotient = div_u256_by_u128(mul_u128(diff, scale), expected_abs).0;
    format_u256(quotient)
}

fn signed_bps(observed: i128, expected: i128, abs_diff: u128) -> String {
    if abs_diff == 0 {
        return "+0 bps".to_string();
    }
    if expected == 0 {
        return format!("{}inf bps", if observed > expected { '+' } else { '-' });
    }
    let magnitude = scaled_deviation(abs_diff, BPS_DENOMINATOR, expected.unsigned_abs());
    let sign = if observed > expected { '+' } else { '-' };
    format!("{sign}{magnitude} bps")
}

fn deviation_line(observed: i128, expected: i128, abs_diff: u128) -> String {
    format!(
        "  observed: {observed}\n  expected: {expected}\n  abs_diff: {abs_diff}\n  deviation: {}",
        signed_bps(observed, expected, abs_diff)
    )
}

fn check_bps(
    observed: i128,
    expected: i128,
    tolerance_bps: u128,
    favors_protocol: bool,
    macro_name: &str,
) -> Result<(), String> {
    let abs_diff = observed.abs_diff(expected);

    if abs_diff == 0 {
        return Ok(());
    }

    if favors_protocol && observed > expected {
        return Err(format!(
            "{macro_name} failed: observed value favors the user (observed > expected)\n{}",
            deviation_line(observed, expected, abs_diff)
        ));
    }

    let expected_abs = expected.unsigned_abs();
    let allowed = if expected_abs == 0 {
        false
    } else {
        product_le(abs_diff, BPS_DENOMINATOR, expected_abs, tolerance_bps)
    };

    if allowed {
        Ok(())
    } else {
        let direction = if favors_protocol {
            " (observed must be <= expected and within tolerance)"
        } else {
            ""
        };
        Err(format!(
            "{macro_name} failed: value differs by more than {tolerance_bps} bps{direction}\n{}",
            deviation_line(observed, expected, abs_diff)
        ))
    }
}

fn check_abs(
    observed: i128,
    expected: i128,
    tolerance: u128,
    favors_protocol: bool,
    macro_name: &str,
) -> Result<(), String> {
    let abs_diff = observed.abs_diff(expected);

    if abs_diff == 0 {
        return Ok(());
    }

    if favors_protocol && observed > expected {
        return Err(format!(
            "{macro_name} failed: observed value favors the user (observed > expected)\n{}",
            deviation_line(observed, expected, abs_diff)
        ));
    }

    if abs_diff <= tolerance {
        Ok(())
    } else {
        Err(format!(
            "{macro_name} failed: absolute difference {abs_diff} exceeds tolerance {tolerance}\n{}",
            deviation_line(observed, expected, abs_diff)
        ))
    }
}

/// Checks that `observed` is within `tolerance_bps` basis points of `expected`.
///
/// When `favors_protocol` is true, `observed` must also be `<= expected`.
/// Prefer the [`assert_approx_eq_bps!`](crate::assert_approx_eq_bps) macro.
pub fn check_approx_bps(
    observed: i128,
    expected: i128,
    tolerance_bps: u128,
    favors_protocol: bool,
) -> Result<(), String> {
    check_bps(
        observed,
        expected,
        tolerance_bps,
        favors_protocol,
        "assert_approx_eq_bps!",
    )
}

/// Checks that `observed` is within `tolerance` of `expected` in absolute units.
///
/// When `favors_protocol` is true, `observed` must also be `<= expected`.
/// Prefer the [`assert_approx_eq_abs!`](crate::assert_approx_eq_abs) macro.
pub fn check_approx_abs(
    observed: i128,
    expected: i128,
    tolerance: u128,
    favors_protocol: bool,
) -> Result<(), String> {
    check_abs(
        observed,
        expected,
        tolerance,
        favors_protocol,
        "assert_approx_eq_abs!",
    )
}

/// Checks that two WAD-scaled ratios are within `tolerance_bps` of each other.
///
/// Both values use the `1e18` WAD scale. Prefer
/// [`assert_ratio_within!`](crate::assert_ratio_within).
pub fn check_ratio_wad(
    observed_wad: i128,
    expected_wad: i128,
    tolerance_bps: u128,
) -> Result<(), String> {
    check_bps(
        observed_wad,
        expected_wad,
        tolerance_bps,
        false,
        "assert_ratio_within!",
    )
}

/// Checks that `observed_num / observed_den` is within `tolerance_bps` of
/// `expected_num / expected_den`.
///
/// Exact cross-products are used when they fit in `i128`; extreme values fall
/// back to a non-overflowing `f64` comparison. Zero denominators fail with a
/// clear diagnostic instead of panicking.
pub fn check_ratio_within(
    observed_num: i128,
    observed_den: i128,
    expected_num: i128,
    expected_den: i128,
    tolerance_bps: u128,
) -> Result<(), String> {
    if observed_den == 0 || expected_den == 0 {
        return Err(format!(
            "assert_ratio_within! failed: denominator must be non-zero\n  observed: {observed_num}/{observed_den}\n  expected: {expected_num}/{expected_den}"
        ));
    }

    let exact = (|| {
        let left_cross = observed_num.checked_mul(expected_den)?;
        let right_cross = expected_num.checked_mul(observed_den)?;
        let diff = left_cross.abs_diff(right_cross);
        let expected_abs = right_cross.unsigned_abs();
        let passes = diff == 0
            || (expected_abs != 0
                && product_le(diff, BPS_DENOMINATOR, expected_abs, tolerance_bps));
        Some((left_cross, right_cross, diff, expected_abs, passes))
    })();

    if let Some((left_cross, right_cross, diff, expected_abs, passes)) = exact {
        if passes {
            return Ok(());
        }
        let sign = if left_cross > right_cross { '+' } else { '-' };
        let bps = if expected_abs == 0 {
            "inf".to_string()
        } else {
            scaled_deviation(diff, BPS_DENOMINATOR, expected_abs)
        };
        let wad = if expected_abs == 0 {
            "inf".to_string()
        } else {
            scaled_deviation(diff, WAD, expected_abs)
        };
        return Err(format!(
            "assert_ratio_within! failed: ratio differs by more than {tolerance_bps} bps\n  observed: {observed_num}/{observed_den}\n  expected: {expected_num}/{expected_den}\n  abs_diff: {diff} (cross-multiplied)\n  deviation: {sign}{bps} bps ({sign}{wad} WAD)"
        ));
    }

    let observed = observed_num as f64 / observed_den as f64;
    let expected = expected_num as f64 / expected_den as f64;
    let diff = (observed - expected).abs();
    let allowed = if expected == 0.0 {
        diff == 0.0
    } else {
        diff / expected.abs() <= (tolerance_bps as f64 / BPS_DENOMINATOR as f64) + f64::EPSILON
    };
    if allowed {
        Ok(())
    } else {
        let bps = if expected == 0.0 {
            f64::INFINITY
        } else {
            diff / expected.abs() * BPS_DENOMINATOR as f64
        };
        let wad = if expected == 0.0 {
            f64::INFINITY
        } else {
            diff / expected.abs() * WAD as f64
        };
        let sign = if observed > expected { '+' } else { '-' };
        Err(format!(
            "assert_ratio_within! failed: ratio differs by more than {tolerance_bps} bps\n  observed: {observed_num}/{observed_den} ({observed:.12})\n  expected: {expected_num}/{expected_den} ({expected:.12})\n  abs_diff: {diff:.12}\n  deviation: {sign}{bps:.4} bps ({sign}{wad:.4} WAD)"
        ))
    }
}

/// Asserts that `observed` is within a number of basis points of `expected`.
///
/// Positional form: `assert_approx_eq_bps!(observed, expected, bps)`.
/// Add `favors_protocol` (or `favors_protocol: true`) when `observed` must not
/// exceed `expected`. Named fields `observed:`, `expected:`, and `bps:` are also
/// accepted.
#[macro_export]
macro_rules! assert_approx_eq_bps {
    (observed: $observed:expr, expected: $expected:expr, bps: $bps:expr $(, favors_protocol: $favors:expr)? $(,)?) => {{
        let __observed: i128 = $observed;
        let __expected: i128 = $expected;
        let __bps: u128 = $bps;
        let __favors = false $(|| $favors)?;
        if let Err(__message) = $crate::math::check_approx_bps(__observed, __expected, __bps, __favors) {
            panic!("{}", __message);
        }
    }};
    (expected: $expected:expr, observed: $observed:expr, bps: $bps:expr $(, favors_protocol: $favors:expr)? $(,)?) => {
        $crate::assert_approx_eq_bps!(observed: $observed, expected: $expected, bps: $bps $(, favors_protocol: $favors)?)
    };
    ($observed:expr, $expected:expr, bps = $bps:expr $(, favors_protocol = $favors:expr)? $(,)?) => {
        $crate::assert_approx_eq_bps!(observed: $observed, expected: $expected, bps: $bps $(, favors_protocol: $favors)?)
    };
    ($observed:expr, $expected:expr, favors_protocol: $favors:expr, bps: $bps:expr $(,)?) => {
        $crate::assert_approx_eq_bps!(observed: $observed, expected: $expected, bps: $bps, favors_protocol: $favors)
    };
    ($observed:expr, $expected:expr, $bps:expr, favors_protocol = $favors:expr $(,)?) => {
        $crate::assert_approx_eq_bps!(observed: $observed, expected: $expected, bps: $bps, favors_protocol: $favors)
    };
    ($observed:expr, $expected:expr, $bps:expr, favors_protocol $(,)?) => {
        $crate::assert_approx_eq_bps!(observed: $observed, expected: $expected, bps: $bps, favors_protocol: true)
    };
    ($observed:expr, $expected:expr, $bps:expr, $favors:expr $(,)?) => {
        $crate::assert_approx_eq_bps!(observed: $observed, expected: $expected, bps: $bps, favors_protocol: $favors)
    };
    ($observed:expr, $expected:expr, $bps:expr $(,)?) => {{
        let __observed: i128 = $observed;
        let __expected: i128 = $expected;
        let __bps: u128 = $bps;
        if let Err(__message) = $crate::math::check_approx_bps(__observed, __expected, __bps, false) {
            panic!("{}", __message);
        }
    }};
}

/// Asserts that `observed` is within an absolute difference of `expected`.
///
/// Positional form: `assert_approx_eq_abs!(observed, expected, tolerance)`.
/// Add `favors_protocol` (or `favors_protocol: true`) when `observed` must not
/// exceed `expected`. Named fields `observed:`, `expected:`, and `tolerance:`
/// are also accepted.
#[macro_export]
macro_rules! assert_approx_eq_abs {
    (observed: $observed:expr, expected: $expected:expr, tolerance: $tolerance:expr $(, favors_protocol: $favors:expr)? $(,)?) => {{
        let __observed: i128 = $observed;
        let __expected: i128 = $expected;
        let __tolerance: u128 = $tolerance;
        let __favors = false $(|| $favors)?;
        if let Err(__message) = $crate::math::check_approx_abs(__observed, __expected, __tolerance, __favors) {
            panic!("{}", __message);
        }
    }};
    (expected: $expected:expr, observed: $observed:expr, tolerance: $tolerance:expr $(, favors_protocol: $favors:expr)? $(,)?) => {
        $crate::assert_approx_eq_abs!(observed: $observed, expected: $expected, tolerance: $tolerance $(, favors_protocol: $favors)?)
    };
    ($observed:expr, $expected:expr, tolerance = $tolerance:expr $(, favors_protocol = $favors:expr)? $(,)?) => {
        $crate::assert_approx_eq_abs!(observed: $observed, expected: $expected, tolerance: $tolerance $(, favors_protocol: $favors)?)
    };
    ($observed:expr, $expected:expr, favors_protocol: $favors:expr, tolerance: $tolerance:expr $(,)?) => {
        $crate::assert_approx_eq_abs!(observed: $observed, expected: $expected, tolerance: $tolerance, favors_protocol: $favors)
    };
    ($observed:expr, $expected:expr, $tolerance:expr, favors_protocol = $favors:expr $(,)?) => {
        $crate::assert_approx_eq_abs!(observed: $observed, expected: $expected, tolerance: $tolerance, favors_protocol: $favors)
    };
    ($observed:expr, $expected:expr, $tolerance:expr, favors_protocol $(,)?) => {
        $crate::assert_approx_eq_abs!(observed: $observed, expected: $expected, tolerance: $tolerance, favors_protocol: true)
    };
    ($observed:expr, $expected:expr, $tolerance:expr, $favors:expr $(,)?) => {
        $crate::assert_approx_eq_abs!(observed: $observed, expected: $expected, tolerance: $tolerance, favors_protocol: $favors)
    };
    ($observed:expr, $expected:expr, $tolerance:expr $(,)?) => {{
        let __observed: i128 = $observed;
        let __expected: i128 = $expected;
        let __tolerance: u128 = $tolerance;
        if let Err(__message) = $crate::math::check_approx_abs(__observed, __expected, __tolerance, false) {
            panic!("{}", __message);
        }
    }};
}

/// Asserts that a ratio is within a tolerance in basis points.
///
/// Three arguments compare two WAD-scaled ratios:
/// `assert_ratio_within!(observed_wad, expected_wad, bps)`.
///
/// Five arguments compare two rational ratios by cross-multiplication:
/// `assert_ratio_within!(observed_num, observed_den, expected_num, expected_den, bps)`.
#[macro_export]
macro_rules! assert_ratio_within {
    (observed_num: $observed_num:expr, observed_den: $observed_den:expr, expected_num: $expected_num:expr, expected_den: $expected_den:expr, bps: $bps:expr $(,)?) => {{
        let __on: i128 = $observed_num;
        let __od: i128 = $observed_den;
        let __en: i128 = $expected_num;
        let __ed: i128 = $expected_den;
        let __bps: u128 = $bps;
        if let Err(__message) = $crate::math::check_ratio_within(__on, __od, __en, __ed, __bps) {
            panic!("{}", __message);
        }
    }};
    (observed_wad: $observed:expr, expected_wad: $expected:expr, bps: $bps:expr $(,)?) => {{
        let __observed: i128 = $observed;
        let __expected: i128 = $expected;
        let __bps: u128 = $bps;
        if let Err(__message) = $crate::math::check_ratio_wad(__observed, __expected, __bps) {
            panic!("{}", __message);
        }
    }};
    ($observed_num:expr, $observed_den:expr, $expected_num:expr, $expected_den:expr, $bps:expr $(,)?) => {
        $crate::assert_ratio_within!(
            observed_num: $observed_num,
            observed_den: $observed_den,
            expected_num: $expected_num,
            expected_den: $expected_den,
            bps: $bps
        )
    };
    ($observed_wad:expr, $expected_wad:expr, $bps:expr $(,)?) => {
        $crate::assert_ratio_within!(observed_wad: $observed_wad, expected_wad: $expected_wad, bps: $bps)
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bps_passes_exact_and_within_tolerance() {
        check_approx_bps(1_000, 1_000, 0, false).unwrap();
        check_approx_bps(9_995, 10_000, 5, false).unwrap();
        check_approx_bps(10_005, 10_000, 5, false).unwrap();
        crate::assert_approx_eq_bps!(9_995, 10_000, 5);
        crate::assert_approx_eq_bps!(expected: 10_000, observed: 10_005, bps: 5);
    }

    #[test]
    fn bps_over_tolerance_fails_with_full_diagnostics() {
        let message = check_approx_bps(9_990, 10_000, 5, false).unwrap_err();
        assert!(message.contains("observed: 9990"), "{message}");
        assert!(message.contains("expected: 10000"), "{message}");
        assert!(message.contains("abs_diff: 10"), "{message}");
        assert!(message.contains("deviation: -10 bps"), "{message}");
    }

    #[test]
    #[should_panic(expected = "more than 5 bps")]
    fn bps_macro_panics_when_over_tolerance() {
        crate::assert_approx_eq_bps!(9_990, 10_000, 5);
    }

    #[test]
    fn directional_bps_passes_when_observed_is_below_expected() {
        check_approx_bps(9_999, 10_000, 1, true).unwrap();
        crate::assert_approx_eq_bps!(9_999, 10_000, 1, favors_protocol);
    }

    #[test]
    fn directional_bps_fails_when_observed_exceeds_expected() {
        let message = check_approx_bps(10_001, 10_000, 5, true).unwrap_err();
        assert!(message.contains("observed > expected"), "{message}");
        assert!(message.contains("deviation: +1 bps"), "{message}");
    }

    #[test]
    fn zero_expected_is_handled_without_division_by_zero() {
        check_approx_bps(0, 0, 0, false).unwrap();
        let message = check_approx_bps(1, 0, 100, false).unwrap_err();
        assert!(message.contains("observed: 1"), "{message}");
        assert!(message.contains("expected: 0"), "{message}");
    }

    #[test]
    fn extreme_i128_values_never_overflow() {
        let expected = i128::MAX / 2;
        check_approx_bps(expected, expected, 0, false).unwrap();
        check_approx_bps(expected - 1, expected, 1, false).unwrap();
        let message = check_approx_bps(i128::MAX, expected, 1, false).unwrap_err();
        assert!(message.contains("abs_diff"), "{message}");
        check_approx_bps(i128::MIN, i128::MIN, 0, false).unwrap();
    }

    #[test]
    fn absolute_tolerance_passes_and_fails() {
        check_approx_abs(1_050, 1_000, 50, false).unwrap();
        crate::assert_approx_eq_abs!(995, 1_000, 5);
        let message = check_approx_abs(949, 1_000, 50, false).unwrap_err();
        assert!(message.contains("abs_diff: 51"), "{message}");
    }

    #[test]
    fn directional_absolute_requires_observed_not_above_expected() {
        check_approx_abs(990, 1_000, 50, true).unwrap();
        let message = check_approx_abs(1_001, 1_000, 50, true).unwrap_err();
        assert!(message.contains("favors the user"), "{message}");
    }

    #[test]
    fn ratio_compares_rational_values_and_wad_values() {
        check_ratio_within(1, 3, 333_333, 1_000_000, 1).unwrap();
        crate::assert_ratio_within!(1, 3, 1, 3, 0);
        crate::assert_ratio_within!(999_000_000_000_000_000i128, WAD as i128, 10);

        let message = check_ratio_within(1, 2, 1, 3, 10).unwrap_err();
        assert!(message.contains("observed: 1/2"), "{message}");
        assert!(message.contains("expected: 1/3"), "{message}");
        assert!(message.contains("bps"), "{message}");
        assert!(message.contains("WAD"), "{message}");
    }

    #[test]
    fn ratio_zero_denominator_fails_cleanly() {
        let message = check_ratio_within(1, 0, 1, 1, 10).unwrap_err();
        assert!(
            message.contains("denominator must be non-zero"),
            "{message}"
        );
    }

    #[test]
    fn ratio_extreme_values_do_not_overflow() {
        let large = i128::MAX / 2;
        check_ratio_within(large, large, large, large, 0).unwrap();
        let message = check_ratio_within(large, 1, 1, large, 1).unwrap_err();
        assert!(message.contains("assert_ratio_within! failed"), "{message}");
    }
}
