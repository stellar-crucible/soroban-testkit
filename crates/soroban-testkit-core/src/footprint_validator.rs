//! Transaction footprint budget validator against network XDR limits.
//!
//! A call that passes in an unmetered local test can still fail on-chain when
//! its footprint exceeds protocol limits. [`FootprintLimitValidator`] checks
//! read/write entry counts, read/write byte totals, per-entry size, and
//! event/return byte budgets, and reports headroom before hard caps.

use std::fmt::Write as _;

use serde::{Deserialize, Serialize};

/// Configurable network transaction footprint limits.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkLimits {
    pub name: String,
    pub max_read_entries: u32,
    pub max_write_entries: u32,
    pub max_read_bytes: u64,
    pub max_write_bytes: u64,
    /// Max XDR size for a single ledger entry/key+value payload.
    pub max_entry_bytes: u64,
    /// Max transaction metadata/events/return payload bytes budget.
    pub max_event_bytes: u64,
}

impl NetworkLimits {
    /// Conservative defaults aligned with current Soroban network settings.
    /// These are configurable for future protocol changes.
    pub fn mainnet() -> Self {
        Self {
            name: "mainnet".to_string(),
            max_read_entries: 100,
            max_write_entries: 50,
            max_read_bytes: 200_000,
            max_write_bytes: 130_000,
            max_entry_bytes: 65_536,
            max_event_bytes: 8_192,
        }
    }

    pub fn testnet() -> Self {
        let mut limits = Self::mainnet();
        limits.name = "testnet".to_string();
        limits
    }

    pub fn custom(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            ..Self::mainnet()
        }
    }
}

/// Observed footprint usage.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FootprintUsage {
    pub read_entries: u32,
    pub write_entries: u32,
    pub read_bytes: u64,
    pub write_bytes: u64,
    pub max_entry_bytes: u64,
    pub event_bytes: u64,
}

impl FootprintUsage {
    pub fn new() -> Self {
        Self::default()
    }
}

/// Status for one dimension.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum LimitStatus {
    Ok,
    Warning,
    Breach,
}

impl LimitStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            LimitStatus::Ok => "ok",
            LimitStatus::Warning => "warning",
            LimitStatus::Breach => "breach",
        }
    }
}

/// Validation result for one dimension.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FootprintDimensionReport {
    pub dimension: String,
    pub observed: u64,
    pub limit: u64,
    pub utilization_percent: f64,
    pub headroom_percent: f64,
    pub status: LimitStatus,
}

/// Full validation report.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FootprintValidationReport {
    pub network: String,
    pub warning_threshold_percent: u8,
    pub dimensions: Vec<FootprintDimensionReport>,
    pub has_breach: bool,
    pub has_warning: bool,
}

impl FootprintValidationReport {
    pub fn breaches(&self) -> impl Iterator<Item = &FootprintDimensionReport> {
        self.dimensions
            .iter()
            .filter(|d| d.status == LimitStatus::Breach)
    }

    pub fn warnings(&self) -> impl Iterator<Item = &FootprintDimensionReport> {
        self.dimensions
            .iter()
            .filter(|d| d.status == LimitStatus::Warning)
    }

    pub fn to_markdown(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(
            out,
            "## Footprint limit validation ({}, warn >= {}%)\n",
            self.network, self.warning_threshold_percent
        );
        out.push_str("| Dimension | Observed | Limit | Utilization | Headroom | Status |\n");
        out.push_str("|---|---:|---:|---:|---:|---|\n");
        for d in &self.dimensions {
            let _ = writeln!(
                out,
                "| {} | {} | {} | {:.1}% | {:.1}% | {} |",
                d.dimension,
                d.observed,
                d.limit,
                d.utilization_percent,
                d.headroom_percent,
                d.status.as_str()
            );
        }
        out
    }

    pub fn to_json_string(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }
}

/// Validates observed footprint usage against limits.
#[derive(Clone, Debug)]
pub struct FootprintLimitValidator {
    limits: NetworkLimits,
    warning_threshold_percent: u8,
}

impl FootprintLimitValidator {
    pub fn new(limits: NetworkLimits) -> Self {
        Self {
            limits,
            warning_threshold_percent: 80,
        }
    }

    pub fn mainnet() -> Self {
        Self::new(NetworkLimits::mainnet())
    }

    pub fn testnet() -> Self {
        Self::new(NetworkLimits::testnet())
    }

    pub fn with_warning_threshold_percent(mut self, percent: u8) -> Self {
        self.warning_threshold_percent = percent.min(100);
        self
    }

    pub fn limits(&self) -> &NetworkLimits {
        &self.limits
    }

    pub fn validate(&self, usage: &FootprintUsage) -> FootprintValidationReport {
        let dims = vec![
            self.check(
                "read_entries",
                usage.read_entries as u64,
                self.limits.max_read_entries as u64,
            ),
            self.check(
                "write_entries",
                usage.write_entries as u64,
                self.limits.max_write_entries as u64,
            ),
            self.check("read_bytes", usage.read_bytes, self.limits.max_read_bytes),
            self.check(
                "write_bytes",
                usage.write_bytes,
                self.limits.max_write_bytes,
            ),
            self.check(
                "max_entry_bytes",
                usage.max_entry_bytes,
                self.limits.max_entry_bytes,
            ),
            self.check(
                "event_bytes",
                usage.event_bytes,
                self.limits.max_event_bytes,
            ),
        ];
        let has_breach = dims.iter().any(|d| d.status == LimitStatus::Breach);
        let has_warning = dims.iter().any(|d| d.status == LimitStatus::Warning);
        FootprintValidationReport {
            network: self.limits.name.clone(),
            warning_threshold_percent: self.warning_threshold_percent,
            dimensions: dims,
            has_breach,
            has_warning,
        }
    }

    fn check(&self, dimension: &str, observed: u64, limit: u64) -> FootprintDimensionReport {
        let utilization_percent = if limit == 0 {
            if observed == 0 {
                0.0
            } else {
                f64::INFINITY
            }
        } else {
            (observed as f64) * 100.0 / (limit as f64)
        };
        let headroom_percent = (100.0 - utilization_percent).max(-1000.0);
        let status = if observed > limit {
            LimitStatus::Breach
        } else if utilization_percent >= self.warning_threshold_percent as f64 {
            LimitStatus::Warning
        } else {
            LimitStatus::Ok
        };
        FootprintDimensionReport {
            dimension: dimension.to_string(),
            observed,
            limit,
            utilization_percent,
            headroom_percent,
            status,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passes_with_headroom() {
        let usage = FootprintUsage {
            read_entries: 10,
            write_entries: 5,
            read_bytes: 10_000,
            write_bytes: 5_000,
            max_entry_bytes: 1024,
            event_bytes: 512,
        };
        let report = FootprintLimitValidator::mainnet().validate(&usage);
        assert!(!report.has_breach);
        assert!(!report.has_warning);
        assert!(report
            .dimensions
            .iter()
            .all(|d| d.status == LimitStatus::Ok));
        let read = report
            .dimensions
            .iter()
            .find(|d| d.dimension == "read_entries")
            .unwrap();
        assert_eq!(read.headroom_percent, 90.0);
    }

    #[test]
    fn flags_warning_zone_before_hard_limit() {
        let usage = FootprintUsage {
            read_entries: 81, // 81%
            write_entries: 1,
            read_bytes: 1,
            write_bytes: 1,
            max_entry_bytes: 1,
            event_bytes: 1,
        };
        let report = FootprintLimitValidator::mainnet()
            .with_warning_threshold_percent(80)
            .validate(&usage);
        assert!(report.has_warning);
        assert!(!report.has_breach);
        let read = report
            .dimensions
            .iter()
            .find(|d| d.dimension == "read_entries")
            .unwrap();
        assert_eq!(read.status, LimitStatus::Warning);
    }

    #[test]
    fn detects_hard_limit_breaches() {
        let usage = FootprintUsage {
            read_entries: 101,
            write_entries: 51,
            read_bytes: 200_001,
            write_bytes: 130_001,
            max_entry_bytes: 65_537,
            event_bytes: 8_193,
        };
        let report = FootprintLimitValidator::testnet().validate(&usage);
        assert!(report.has_breach);
        let breached: Vec<_> = report.breaches().map(|d| d.dimension.as_str()).collect();
        assert_eq!(
            breached,
            vec![
                "read_entries",
                "write_entries",
                "read_bytes",
                "write_bytes",
                "max_entry_bytes",
                "event_bytes"
            ]
        );
        assert!(report.to_markdown().contains("breach"));
    }

    #[test]
    fn json_export_contains_dimensions() {
        let report = FootprintLimitValidator::new(NetworkLimits::custom("custom"))
            .validate(&FootprintUsage::default());
        let json = report.to_json_string().unwrap();
        assert!(json.contains("\"dimensions\""));
        assert!(json.contains("custom"));
    }
}
