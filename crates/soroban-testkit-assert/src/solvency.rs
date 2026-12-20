//! Protocol solvency assertions for vaults and lending markets.
//!
//! [`SolvencyChecker`] collects named asset balances and liability balances,
//! optionally weighted by oracle prices, and checks that protocol assets cover
//! all liabilities at or above a minimum reserve ratio in basis points. On
//! failure it prints a balance-sheet table with assets, liabilities, ratio,
//! required ratio and deficit.
//!
//! ```
//! use soroban_testkit_assert::assert_solvency;
//!
//! assert_solvency!(
//!     assets: ["USDC" => 1_500_000i128, "XLM" => 500_000i128],
//!     liabilities: ["deposits" => 1_000_000i128],
//!     min_reserve_ratio_bps: 10_000
//! );
//! ```

use std::fmt;
use std::fmt::Write as _;

/// One named balance on the balance sheet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SolvencyBalance {
    /// Human-readable name, e.g. `USDC` or `deposits`.
    pub name: String,
    /// Raw amount in stroops (or token base units).
    pub amount: i128,
    /// Oracle price multiplier; `1` means the amount is already in stroops.
    pub price: i128,
}

impl SolvencyBalance {
    fn value(&self) -> i128 {
        self.amount
            .checked_mul(self.price)
            .unwrap_or_else(|| panic!("solvency balance {} overflowed i128", self.name))
    }
}

/// Result of a solvency check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SolvencyReport {
    /// Weighted asset balances.
    pub assets: Vec<SolvencyBalance>,
    /// Weighted liability balances.
    pub liabilities: Vec<SolvencyBalance>,
    /// Total weighted assets in stroops.
    pub total_assets: i128,
    /// Total weighted liabilities in stroops.
    pub total_liabilities: i128,
    /// `total_assets - total_liabilities`.
    pub net_equity: i128,
    /// Observed reserve ratio in basis points (`u32::MAX` when liabilities are zero).
    pub reserve_ratio_bps: u32,
    /// Required minimum reserve ratio in basis points.
    pub required_ratio_bps: u32,
    /// Assets needed to reach both full coverage and the required ratio.
    pub shortfall: i128,
    /// Whether assets cover liabilities and satisfy the required ratio.
    pub solvent: bool,
}

impl SolvencyReport {
    /// Format a full balance-sheet table.
    pub fn format_table(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(out, "Solvency assertion failed");
        let _ = writeln!(
            out,
            "{:<24} | {:>20} | {:>12} | {:>20}",
            "Entry", "Amount", "Price", "Weighted"
        );
        let _ = writeln!(out, "{:-<24}-+-{:-<20}-+-{:-<12}-+-{:-<20}", "", "", "", "");
        for asset in &self.assets {
            let _ = writeln!(
                out,
                "asset {:<18} | {:>20} | {:>12} | {:>20}",
                asset.name,
                asset.amount,
                asset.price,
                asset.value()
            );
        }
        for liability in &self.liabilities {
            let _ = writeln!(
                out,
                "liab  {:<18} | {:>20} | {:>12} | {:>20}",
                liability.name,
                liability.amount,
                liability.price,
                liability.value()
            );
        }
        let _ = writeln!(out, "{:-<24}-+-{:-<20}-+-{:-<12}-+-{:-<20}", "", "", "", "");
        let ratio = if self.reserve_ratio_bps == u32::MAX {
            "infinite (no liabilities)".to_string()
        } else {
            format!("{} bps", self.reserve_ratio_bps)
        };
        let _ = writeln!(
            out,
            "Assets:        {} stroops\nLiabilities:   {} stroops\nNet equity:    {} stroops\nRatio:         {ratio}\nRequired ratio:{} bps\nDeficit:       {} stroops",
            self.total_assets,
            self.total_liabilities,
            self.net_equity,
            self.required_ratio_bps,
            self.shortfall
        );
        out
    }
}

impl fmt::Display for SolvencyReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.format_table())
    }
}

/// Builder and checker for protocol solvency.
#[derive(Debug, Clone, Default)]
pub struct SolvencyChecker {
    assets: Vec<SolvencyBalance>,
    liabilities: Vec<SolvencyBalance>,
    min_reserve_ratio_bps: u32,
}

impl SolvencyChecker {
    /// A checker requiring 100% reserve coverage (`10_000` bps) by default.
    pub fn new() -> Self {
        Self {
            assets: Vec::new(),
            liabilities: Vec::new(),
            min_reserve_ratio_bps: 10_000,
        }
    }

    /// Add a named asset balance with price `1`.
    pub fn asset(mut self, name: impl Into<String>, amount: i128) -> Self {
        self.assets.push(SolvencyBalance {
            name: name.into(),
            amount,
            price: 1,
        });
        self
    }

    /// Add a named asset balance weighted by an oracle price.
    pub fn asset_priced(mut self, name: impl Into<String>, amount: i128, price: i128) -> Self {
        self.assets.push(SolvencyBalance {
            name: name.into(),
            amount,
            price,
        });
        self
    }

    /// Add a named liability balance with price `1`.
    pub fn liability(mut self, name: impl Into<String>, amount: i128) -> Self {
        self.liabilities.push(SolvencyBalance {
            name: name.into(),
            amount,
            price: 1,
        });
        self
    }

    /// Add a named liability balance weighted by an oracle price.
    pub fn liability_priced(mut self, name: impl Into<String>, amount: i128, price: i128) -> Self {
        self.liabilities.push(SolvencyBalance {
            name: name.into(),
            amount,
            price,
        });
        self
    }

    /// Require the reserve ratio to be at least `bps` basis points.
    pub fn min_reserve_ratio_bps(mut self, bps: u32) -> Self {
        self.min_reserve_ratio_bps = bps;
        self
    }

    /// Compute the solvency report without panicking.
    pub fn check(&self) -> SolvencyReport {
        let total_assets = self.sum(&self.assets, "assets");
        let total_liabilities = self.sum(&self.liabilities, "liabilities");
        let net_equity = total_assets
            .checked_sub(total_liabilities)
            .unwrap_or_else(|| panic!("solvency net equity overflowed i128"));

        // required = max(liabilities, ceil(liabilities * bps / 10_000))
        let scaled = total_liabilities
            .checked_mul(self.min_reserve_ratio_bps as i128)
            .unwrap_or_else(|| panic!("solvency reserve requirement overflowed i128"));
        let ratio_required = scaled
            .checked_add(9_999)
            .unwrap_or_else(|| panic!("solvency reserve requirement overflowed i128"))
            / 10_000;
        let required_assets = total_liabilities.max(ratio_required);
        let shortfall = required_assets
            .checked_sub(total_assets)
            .unwrap_or_else(|| panic!("solvency deficit overflowed i128"))
            .max(0);

        let reserve_ratio_bps = if total_liabilities <= 0 {
            u32::MAX
        } else {
            let ratio = total_assets
                .checked_mul(10_000)
                .unwrap_or_else(|| panic!("solvency reserve ratio overflowed i128"))
                / total_liabilities;
            u32::try_from(ratio).unwrap_or(u32::MAX)
        };

        SolvencyReport {
            assets: self.assets.clone(),
            liabilities: self.liabilities.clone(),
            total_assets,
            total_liabilities,
            net_equity,
            reserve_ratio_bps,
            required_ratio_bps: self.min_reserve_ratio_bps,
            shortfall,
            solvent: shortfall == 0,
        }
    }

    /// Panic with a balance-sheet table when the protocol is insolvent.
    #[track_caller]
    pub fn assert_solvent(&self) -> SolvencyReport {
        let report = self.check();
        if !report.solvent {
            panic!("{}", report.format_table());
        }
        report
    }

    fn sum(&self, entries: &[SolvencyBalance], side: &str) -> i128 {
        entries.iter().fold(0i128, |acc, entry| {
            acc.checked_add(entry.value())
                .unwrap_or_else(|| panic!("solvency {side} total overflowed i128"))
        })
    }
}

/// Assert that protocol assets cover liabilities at the required reserve ratio.
///
/// ```
/// use soroban_testkit_assert::{assert_solvency, SolvencyChecker};
/// assert_solvency!(
///     assets: ["USDC" => 1_000i128],
///     liabilities: ["deposits" => 900i128],
///     min_reserve_ratio_bps: 10_000
/// );
///
/// let checker = SolvencyChecker::new()
///     .asset_priced("BTC", 1, 100_000)
///     .liability("loans", 50_000)
///     .min_reserve_ratio_bps(12_000);
/// assert_solvency!(&checker);
/// ```
#[macro_export]
macro_rules! assert_solvency {
    (assets: [$($asset:expr => $amount:expr),* $(,)?], liabilities: [$($liability:expr => $liability_amount:expr),* $(,)?] $(, min_reserve_ratio_bps: $bps:expr)? $(,)?) => {{
        let mut checker = $crate::solvency::SolvencyChecker::new();
        $(checker = checker.asset($asset, $amount);)*
        $(checker = checker.liability($liability, $liability_amount);)*
        $(checker = checker.min_reserve_ratio_bps($bps);)?
        checker.assert_solvent()
    }};
    ($checker:expr) => {{
        $checker.assert_solvent()
    }};
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn solvent_single_asset_passes() {
        let report = SolvencyChecker::new()
            .asset("USDC", 1_000)
            .asset("XLM", 250)
            .liability("deposits", 1_000)
            .assert_solvent();
        assert!(report.solvent);
        assert_eq!(report.total_assets, 1_250);
        assert_eq!(report.total_liabilities, 1_000);
        assert_eq!(report.net_equity, 250);
        assert_eq!(report.shortfall, 0);
        assert_eq!(report.reserve_ratio_bps, 12_500);
    }

    #[test]
    fn exact_boundary_is_solvent() {
        let report = SolvencyChecker::new()
            .asset("USDC", 1_000)
            .liability("deposits", 1_000)
            .assert_solvent();
        assert_eq!(report.reserve_ratio_bps, 10_000);
        assert_eq!(report.net_equity, 0);
        assert!(report.solvent);
    }

    #[test]
    fn multi_asset_priced_reserve_ratio() {
        let report = SolvencyChecker::new()
            .asset_priced("BTC", 2, 50_000)
            .asset("USDC", 10_000)
            .liability_priced("ETH loan", 1, 60_000)
            .min_reserve_ratio_bps(15_000)
            .assert_solvent();
        assert_eq!(report.total_assets, 110_000);
        assert_eq!(report.total_liabilities, 60_000);
        assert_eq!(report.reserve_ratio_bps, 18_333);
    }

    #[test]
    #[should_panic(expected = "Deficit")]
    fn under_collateralized_reports_exact_deficit() {
        let checker = SolvencyChecker::new()
            .asset("USDC", 750)
            .liability("deposits", 1_000);
        let report = checker.check();
        assert!(!report.solvent);
        assert_eq!(report.shortfall, 250);
        assert_eq!(report.net_equity, -250);
        checker.assert_solvent();
    }

    #[test]
    #[should_panic(expected = "Deficit")]
    fn reserve_ratio_breach_reports_shortfall() {
        SolvencyChecker::new()
            .asset("USDC", 1_100)
            .liability("deposits", 1_000)
            .min_reserve_ratio_bps(12_000)
            .assert_solvent();
    }

    #[test]
    fn zero_liabilities_is_solvent() {
        let report = SolvencyChecker::new().asset("USDC", 0).assert_solvent();
        assert!(report.solvent);
        assert_eq!(report.shortfall, 0);
        assert_eq!(report.reserve_ratio_bps, u32::MAX);
        assert!(report.format_table().contains("no liabilities"));
    }

    #[test]
    fn macro_accepts_builder_and_lists() {
        let report = assert_solvency!(
            assets: ["USDC" => 2_000i128, "XLM" => 500i128],
            liabilities: ["deposits" => 2_000i128],
            min_reserve_ratio_bps: 10_000
        );
        assert_eq!(report.total_assets, 2_500);

        let checker = SolvencyChecker::new().asset("USDC", 10).liability("x", 5);
        let report = assert_solvency!(&checker);
        assert_eq!(report.net_equity, 5);
    }
}
