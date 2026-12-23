//! Transaction resource fee estimator.
//!
//! Maps Soroban metering and footprint data to concrete stroop/XLM costs.
//! The estimator uses configurable network fee schedules (Mainnet/Testnet
//! presets) and applies inclusion-fee surge multipliers while keeping the
//! resource-fee schedule stable.

use std::fmt::Write as _;

use serde::{Deserialize, Serialize};

use crate::budget::BudgetSnapshot;

/// 1 XLM = 10_000_000 stroops.
pub const STROOPS_PER_XLM: u64 = 10_000_000;

/// Network fee schedule inputs.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NetworkFeeConfig {
    pub name: String,
    /// Stroops per CPU instruction.
    pub cpu_per_instruction_stroop: f64,
    /// Stroops per ledger read entry.
    pub read_entry_stroop: u64,
    /// Stroops per ledger write entry.
    pub write_entry_stroop: u64,
    /// Stroops per read KB.
    pub read_kb_stroop: u64,
    /// Stroops per write KB.
    pub write_kb_stroop: u64,
    /// Stroops per historical/event byte.
    pub event_byte_stroop: u64,
    /// Stroops per rent/write byte bump.
    pub rent_byte_stroop: u64,
    /// Base inclusion fee in stroops.
    pub base_inclusion_fee_stroop: u64,
}

impl NetworkFeeConfig {
    pub fn mainnet() -> Self {
        Self {
            name: "mainnet".to_string(),
            // Conservative illustrative defaults; callers can override with live config.
            cpu_per_instruction_stroop: 0.000_1,
            read_entry_stroop: 6_250,
            write_entry_stroop: 10_000,
            read_kb_stroop: 1_786,
            write_kb_stroop: 11_000,
            event_byte_stroop: 8,
            rent_byte_stroop: 1,
            base_inclusion_fee_stroop: 100,
        }
    }

    pub fn testnet() -> Self {
        let mut cfg = Self::mainnet();
        cfg.name = "testnet".to_string();
        cfg
    }

    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }
}

/// Inputs describing one transaction's resource usage.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResourceUsage {
    pub cpu_instructions: u64,
    pub mem_bytes: u64,
    pub read_entries: u32,
    pub write_entries: u32,
    pub read_bytes: u64,
    pub write_bytes: u64,
    pub event_bytes: u64,
    pub rent_bytes: u64,
}

impl ResourceUsage {
    pub fn from_budget_snapshot(snapshot: &BudgetSnapshot) -> Self {
        Self {
            cpu_instructions: snapshot.cpu_insns,
            mem_bytes: snapshot.mem_bytes,
            ..Self::default()
        }
    }

    pub fn with_footprint(
        mut self,
        read_entries: u32,
        write_entries: u32,
        read_bytes: u64,
        write_bytes: u64,
    ) -> Self {
        self.read_entries = read_entries;
        self.write_entries = write_entries;
        self.read_bytes = read_bytes;
        self.write_bytes = write_bytes;
        self
    }
}

/// Itemized fee breakdown.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FeeBreakdown {
    pub network: String,
    pub surge_multiplier: u32,
    pub cpu_stroops: u64,
    pub read_entries_stroops: u64,
    pub write_entries_stroops: u64,
    pub read_bytes_stroops: u64,
    pub write_bytes_stroops: u64,
    pub events_stroops: u64,
    pub rent_stroops: u64,
    pub resource_fee_stroops: u64,
    pub base_inclusion_fee_stroops: u64,
    pub inclusion_fee_stroops: u64,
    pub total_fee_stroops: u64,
    pub dominant_component: String,
}

impl FeeBreakdown {
    pub fn total_fee_xlm(&self) -> f64 {
        self.total_fee_stroops as f64 / STROOPS_PER_XLM as f64
    }

    pub fn resource_fee_xlm(&self) -> f64 {
        self.resource_fee_stroops as f64 / STROOPS_PER_XLM as f64
    }

    pub fn inclusion_fee_xlm(&self) -> f64 {
        self.inclusion_fee_stroops as f64 / STROOPS_PER_XLM as f64
    }

    /// Render an itemized Markdown table.
    pub fn to_markdown(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(
            out,
            "## Resource fee estimate ({}, surge {}x)",
            self.network, self.surge_multiplier
        );
        out.push_str("\n| Component | Stroops | XLM |\n|---|---:|---:|\n");
        for (name, stroops) in self.components() {
            let marker = if name == self.dominant_component {
                " **(dominant)**"
            } else {
                ""
            };
            let _ = writeln!(
                out,
                "| {}{} | {} | {:.7} |",
                name,
                marker,
                stroops,
                stroops as f64 / STROOPS_PER_XLM as f64
            );
        }
        let _ = writeln!(
            out,
            "| **Resource fee** | **{}** | **{:.7}** |",
            self.resource_fee_stroops,
            self.resource_fee_xlm()
        );
        let _ = writeln!(
            out,
            "| **Inclusion fee** | **{}** | **{:.7}** |",
            self.inclusion_fee_stroops,
            self.inclusion_fee_xlm()
        );
        let _ = writeln!(
            out,
            "| **Total** | **{}** | **{:.7}** |",
            self.total_fee_stroops,
            self.total_fee_xlm()
        );
        out
    }

    pub fn to_json_string(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }

    fn components(&self) -> Vec<(&'static str, u64)> {
        vec![
            ("CPU instructions", self.cpu_stroops),
            ("Read entries", self.read_entries_stroops),
            ("Write entries", self.write_entries_stroops),
            ("Read bytes", self.read_bytes_stroops),
            ("Write bytes", self.write_bytes_stroops),
            ("Events", self.events_stroops),
            ("Rent bump", self.rent_stroops),
            ("Base inclusion", self.base_inclusion_fee_stroops),
        ]
    }
}

/// Estimates resource/inclusion fees from usage and fee schedules.
#[derive(Clone, Debug)]
pub struct ResourceFeeEstimator {
    config: NetworkFeeConfig,
    surge_multiplier: u32,
}

impl ResourceFeeEstimator {
    pub fn new(config: NetworkFeeConfig) -> Self {
        Self {
            config,
            surge_multiplier: 1,
        }
    }

    pub fn mainnet() -> Self {
        Self::new(NetworkFeeConfig::mainnet())
    }

    pub fn testnet() -> Self {
        Self::new(NetworkFeeConfig::testnet())
    }

    /// Apply a surge multiplier (1x, 2x, 5x, 10x, etc.) to inclusion fee only.
    pub fn with_surge_multiplier(mut self, multiplier: u32) -> Self {
        self.surge_multiplier = multiplier.max(1);
        self
    }

    pub fn config(&self) -> &NetworkFeeConfig {
        &self.config
    }

    pub fn surge_multiplier(&self) -> u32 {
        self.surge_multiplier
    }

    /// Estimate fees for usage.
    pub fn estimate(&self, usage: &ResourceUsage) -> FeeBreakdown {
        let cpu_stroops = ((usage.cpu_instructions as f64) * self.config.cpu_per_instruction_stroop)
            .ceil()
            .max(0.0) as u64;
        let read_entries_stroops = (usage.read_entries as u64) * self.config.read_entry_stroop;
        let write_entries_stroops = (usage.write_entries as u64) * self.config.write_entry_stroop;
        let read_bytes_stroops = bytes_to_kb_stroops(usage.read_bytes, self.config.read_kb_stroop);
        let write_bytes_stroops =
            bytes_to_kb_stroops(usage.write_bytes, self.config.write_kb_stroop);
        let events_stroops = usage
            .event_bytes
            .saturating_mul(self.config.event_byte_stroop);
        let rent_stroops = usage
            .rent_bytes
            .saturating_mul(self.config.rent_byte_stroop);

        let resource_fee_stroops = cpu_stroops
            .saturating_add(read_entries_stroops)
            .saturating_add(write_entries_stroops)
            .saturating_add(read_bytes_stroops)
            .saturating_add(write_bytes_stroops)
            .saturating_add(events_stroops)
            .saturating_add(rent_stroops);

        let base_inclusion_fee_stroops = self.config.base_inclusion_fee_stroop;
        let inclusion_fee_stroops =
            base_inclusion_fee_stroops.saturating_mul(self.surge_multiplier as u64);
        let total_fee_stroops = resource_fee_stroops.saturating_add(inclusion_fee_stroops);

        let mut breakdown = FeeBreakdown {
            network: self.config.name.clone(),
            surge_multiplier: self.surge_multiplier,
            cpu_stroops,
            read_entries_stroops,
            write_entries_stroops,
            read_bytes_stroops,
            write_bytes_stroops,
            events_stroops,
            rent_stroops,
            resource_fee_stroops,
            base_inclusion_fee_stroops,
            inclusion_fee_stroops,
            total_fee_stroops,
            dominant_component: String::new(),
        };
        breakdown.dominant_component = dominant_component(&breakdown).to_string();
        breakdown
    }

    /// Convenience for `BudgetSnapshot` + footprint counts.
    #[allow(clippy::too_many_arguments)]
    pub fn estimate_from_snapshot(
        &self,
        snapshot: &BudgetSnapshot,
        read_entries: u32,
        write_entries: u32,
        read_bytes: u64,
        write_bytes: u64,
        event_bytes: u64,
        rent_bytes: u64,
    ) -> FeeBreakdown {
        let usage = ResourceUsage::from_budget_snapshot(snapshot).with_footprint(
            read_entries,
            write_entries,
            read_bytes,
            write_bytes,
        );
        let usage = ResourceUsage {
            event_bytes,
            rent_bytes,
            ..usage
        };
        self.estimate(&usage)
    }
}

fn bytes_to_kb_stroops(bytes: u64, stroops_per_kb: u64) -> u64 {
    if bytes == 0 || stroops_per_kb == 0 {
        return 0;
    }
    // ceil(bytes / 1024 * stroops_per_kb)
    let numerator = bytes.saturating_mul(stroops_per_kb);
    numerator.saturating_add(1023) / 1024
}

fn dominant_component(b: &FeeBreakdown) -> &'static str {
    let mut best = ("CPU instructions", b.cpu_stroops);
    for (name, value) in [
        ("Read entries", b.read_entries_stroops),
        ("Write entries", b.write_entries_stroops),
        ("Read bytes", b.read_bytes_stroops),
        ("Write bytes", b.write_bytes_stroops),
        ("Events", b.events_stroops),
        ("Rent bump", b.rent_stroops),
        ("Inclusion fee", b.inclusion_fee_stroops),
    ] {
        if value > best.1 {
            best = (name, value);
        }
    }
    best.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn itemized_breakdown_and_dominant_component() {
        let usage = ResourceUsage {
            cpu_instructions: 10_000_000,
            mem_bytes: 0,
            read_entries: 2,
            write_entries: 1,
            read_bytes: 2048,
            write_bytes: 1024,
            event_bytes: 100,
            rent_bytes: 0,
        };
        let est = ResourceFeeEstimator::mainnet();
        let b = est.estimate(&usage);

        assert_eq!(b.cpu_stroops, 1000); // 10M * 0.0001
        assert_eq!(b.read_entries_stroops, 12_500);
        assert_eq!(b.write_entries_stroops, 10_000);
        assert_eq!(b.read_bytes_stroops, 3_572); // 2KB * 1786
        assert_eq!(b.write_bytes_stroops, 11_000); // 1KB * 11000
        assert_eq!(b.events_stroops, 800);
        assert_eq!(b.rent_stroops, 0);
        assert_eq!(b.base_inclusion_fee_stroops, 100);
        assert_eq!(b.inclusion_fee_stroops, 100);
        assert_eq!(b.resource_fee_stroops, 38_872);
        assert_eq!(b.total_fee_stroops, 38_972);
        assert_eq!(b.dominant_component, "Read entries");
        assert!(b.to_markdown().contains("dominant"));
    }

    #[test]
    fn surge_multiplier_scales_inclusion_only() {
        let usage = ResourceUsage {
            cpu_instructions: 1_000_000,
            read_entries: 1,
            write_entries: 1,
            read_bytes: 1024,
            write_bytes: 1024,
            event_bytes: 10,
            rent_bytes: 10,
            ..ResourceUsage::default()
        };
        let base = ResourceFeeEstimator::mainnet()
            .with_surge_multiplier(1)
            .estimate(&usage);
        let surge = ResourceFeeEstimator::mainnet()
            .with_surge_multiplier(10)
            .estimate(&usage);

        assert_eq!(base.resource_fee_stroops, surge.resource_fee_stroops);
        assert_eq!(surge.inclusion_fee_stroops, base.inclusion_fee_stroops * 10);
        assert_eq!(
            surge.total_fee_stroops,
            base.resource_fee_stroops + base.inclusion_fee_stroops * 10
        );
    }

    #[test]
    fn linearity_for_cpu_and_entries() {
        let est = ResourceFeeEstimator::testnet();
        let small = ResourceUsage {
            cpu_instructions: 1_000_000,
            read_entries: 1,
            write_entries: 2,
            read_bytes: 1024,
            write_bytes: 2048,
            event_bytes: 10,
            rent_bytes: 20,
            ..ResourceUsage::default()
        };
        let big = ResourceUsage {
            cpu_instructions: 2_000_000,
            read_entries: 2,
            write_entries: 4,
            read_bytes: 2048,
            write_bytes: 4096,
            event_bytes: 20,
            rent_bytes: 40,
            ..ResourceUsage::default()
        };
        let a = est.estimate(&small);
        let b = est.estimate(&big);
        assert_eq!(b.cpu_stroops, a.cpu_stroops * 2);
        assert_eq!(b.read_entries_stroops, a.read_entries_stroops * 2);
        assert_eq!(b.write_entries_stroops, a.write_entries_stroops * 2);
        assert_eq!(b.read_bytes_stroops, a.read_bytes_stroops * 2);
        assert_eq!(b.write_bytes_stroops, a.write_bytes_stroops * 2);
        assert_eq!(b.events_stroops, a.events_stroops * 2);
        assert_eq!(b.rent_stroops, a.rent_stroops * 2);
        assert_eq!(b.resource_fee_stroops, a.resource_fee_stroops * 2);
    }

    #[test]
    fn estimate_from_snapshot_maps_fields() {
        let snapshot = BudgetSnapshot {
            cpu_insns: 5_000_000,
            mem_bytes: 999,
        };
        let b = ResourceFeeEstimator::mainnet()
            .estimate_from_snapshot(&snapshot, 1, 2, 100, 200, 30, 40);
        assert_eq!(b.cpu_stroops, 500);
        assert_eq!(b.events_stroops, 240);
        assert_eq!(b.rent_stroops, 40);
        // mem bytes are carried in usage but not directly priced by this model.
    }
}
