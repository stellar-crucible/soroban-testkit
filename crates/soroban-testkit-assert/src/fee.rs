//! Estimated Mainnet/Testnet stroop fee assertions (issue #317).
//!
//! [`FeeMatcher`] prices one invocation's [`BudgetSnapshot`] and ledger
//! footprint with a [`NetworkFeeConfig`]. It supports absolute stroop ceilings
//! ([`FeeMatcher::max_stroops`]), XLM fraction ceilings
//! ([`FeeMatcher::max_xlm_fraction`]) and optional surge pricing
//! ([`FeeMatcher::surge_multiplier`]).
//!
//! On failure the report itemizes every resource component in stroops so the
//! test shows which resource drove the breach. [`assert_fee_under!`] is the
//! macro form; it measures the last invocation or runs a closure and then
//! measures it.

use std::fmt::Write as _;

use soroban_env_host::fees::{
    compute_transaction_resource_fee, FeeConfiguration, TransactionResources,
};
use soroban_sdk::testutils::Events as _;
use soroban_sdk::xdr::WriteXdr;
use soroban_sdk::Env;
use soroban_testkit_core::budget::BudgetSnapshot;

/// One XLM in stroops.
pub const STROOPS_PER_XLM: u64 = 10_000_000;

/// Network fee settings used to price a Soroban transaction.
///
/// The resource rates match the host's [`FeeConfiguration`] fields and the flat
/// inclusion fee is the base transaction fee. The fields are public so a test
/// can override any rate with live network figures.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NetworkFeeConfig {
    /// Fee per 10,000 CPU instructions.
    pub fee_per_instruction_increment: i64,
    /// Fee per ledger entry read.
    pub fee_per_disk_read_entry: i64,
    /// Fee per ledger entry written.
    pub fee_per_write_entry: i64,
    /// Fee per 1 KiB read from the ledger.
    pub fee_per_disk_read_1kb: i64,
    /// Fee per 1 KiB written to the ledger.
    pub fee_per_write_1kb: i64,
    /// Fee per 1 KiB written to history (transaction size plus base result).
    pub fee_per_historical_1kb: i64,
    /// Fee per 1 KiB of contract event XDR.
    pub fee_per_contract_event_1kb: i64,
    /// Fee per 1 KiB of transaction size (bandwidth fee).
    pub fee_per_transaction_size_1kb: i64,
    /// Flat inclusion (base) fee before the surge multiplier.
    pub inclusion_fee_stroops: u64,
    /// Human-readable network label shown in diagnostics.
    pub label: &'static str,
}

impl NetworkFeeConfig {
    /// Mainnet fee configuration (pubnet resource rates plus the 100-stroop
    /// inclusion fee).
    pub const fn mainnet() -> Self {
        Self {
            fee_per_instruction_increment: 1_000,
            fee_per_disk_read_entry: 6_250,
            fee_per_write_entry: 20_000,
            fee_per_disk_read_1kb: 1_786,
            fee_per_write_1kb: 1_000,
            fee_per_historical_1kb: 10_000,
            fee_per_contract_event_1kb: 10_000,
            fee_per_transaction_size_1kb: 1_000,
            inclusion_fee_stroops: 100,
            label: "mainnet",
        }
    }

    /// Testnet fee configuration. Testnet is priced below mainnet so a fee
    /// bound verified against mainnet stays conservative on testnet.
    pub const fn testnet() -> Self {
        Self {
            fee_per_instruction_increment: 500,
            fee_per_disk_read_entry: 5_000,
            fee_per_write_entry: 10_000,
            fee_per_disk_read_1kb: 1_000,
            fee_per_write_1kb: 1_000,
            fee_per_historical_1kb: 5_000,
            fee_per_contract_event_1kb: 5_000,
            fee_per_transaction_size_1kb: 500,
            inclusion_fee_stroops: 100,
            label: "testnet",
        }
    }

    /// The host fee configuration for this network.
    pub fn into_host_config(self) -> FeeConfiguration {
        FeeConfiguration {
            fee_per_instruction_increment: self.fee_per_instruction_increment,
            fee_per_disk_read_entry: self.fee_per_disk_read_entry,
            fee_per_write_entry: self.fee_per_write_entry,
            fee_per_disk_read_1kb: self.fee_per_disk_read_1kb,
            fee_per_write_1kb: self.fee_per_write_1kb,
            fee_per_historical_1kb: self.fee_per_historical_1kb,
            fee_per_contract_event_1kb: self.fee_per_contract_event_1kb,
            fee_per_transaction_size_1kb: self.fee_per_transaction_size_1kb,
        }
    }
}

impl Default for NetworkFeeConfig {
    fn default() -> Self {
        Self::mainnet()
    }
}

/// Ledger footprint inputs used to price a transaction.
///
/// [`FeeFootprint::from_env`] fills this from the most recent invocation's
/// resources and published events. Use the struct literal when simulating a
/// heavier call or a custom transaction size in unit tests.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FeeFootprint {
    pub read_entries: u32,
    pub write_entries: u32,
    pub read_bytes: u32,
    pub write_bytes: u32,
    pub contract_events_size_bytes: u32,
    pub transaction_size_bytes: u32,
}

impl FeeFootprint {
    /// Measure the ledger footprint left by the most recent invocation.
    pub fn from_env(env: &Env) -> Self {
        let resources = env
            .host()
            .get_last_invocation_resources()
            .unwrap_or_default();
        let event_bytes = env
            .events()
            .all()
            .events()
            .iter()
            .map(|event| {
                event
                    .to_xdr(soroban_sdk::xdr::Limits::none())
                    .map_or(0u32, |bytes| bytes.len() as u32)
            })
            .sum();
        Self {
            read_entries: resources.disk_read_entries,
            write_entries: resources.write_entries,
            read_bytes: resources.disk_read_bytes,
            write_bytes: resources.write_bytes,
            contract_events_size_bytes: event_bytes,
            transaction_size_bytes: 0,
        }
    }

    fn as_resources(&self, instructions: u64) -> TransactionResources {
        TransactionResources {
            instructions: instructions.min(u64::from(u32::MAX)) as u32,
            disk_read_entries: self.read_entries,
            write_entries: self.write_entries,
            disk_read_bytes: self.read_bytes,
            write_bytes: self.write_bytes,
            contract_events_size_bytes: self.contract_events_size_bytes,
            transaction_size_bytes: self.transaction_size_bytes,
        }
    }
}

/// The resource component a line item measured.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FeeResource {
    Instructions,
    ReadEntries,
    WriteEntries,
    ReadBytes,
    WriteBytes,
    Historical,
    ContractEvents,
    TransactionSize,
    Inclusion,
}

impl FeeResource {
    pub fn as_str(&self) -> &'static str {
        match self {
            FeeResource::Instructions => "cpu_instructions",
            FeeResource::ReadEntries => "read_entries",
            FeeResource::WriteEntries => "write_entries",
            FeeResource::ReadBytes => "read_bytes",
            FeeResource::WriteBytes => "write_bytes",
            FeeResource::Historical => "historical_bytes",
            FeeResource::ContractEvents => "contract_events",
            FeeResource::TransactionSize => "transaction_size",
            FeeResource::Inclusion => "inclusion_fee",
        }
    }

    /// The resource categories that scale with the contract's own execution,
    /// in report order. Inclusion is reported separately.
    pub fn resource_order() -> [FeeResource; 8] {
        [
            FeeResource::Instructions,
            FeeResource::ReadEntries,
            FeeResource::WriteEntries,
            FeeResource::ReadBytes,
            FeeResource::WriteBytes,
            FeeResource::Historical,
            FeeResource::ContractEvents,
            FeeResource::TransactionSize,
        ]
    }
}

/// One itemized stroop cost in a fee estimate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FeeLineItem {
    pub resource: FeeResource,
    pub stroops: u64,
}

/// Itemized estimate of one transaction's Soroban fee.
#[derive(Clone, Debug, PartialEq)]
pub struct FeeEstimate {
    pub config: NetworkFeeConfig,
    pub surge_multiplier: f64,
    pub budget: BudgetSnapshot,
    pub footprint: FeeFootprint,
    pub items: Vec<FeeLineItem>,
    pub total_stroops: u64,
}

impl FeeEstimate {
    /// The fee in XLM (1 XLM = 10,000,000 stroops).
    pub fn xlm(&self) -> f64 {
        self.total_stroops as f64 / STROOPS_PER_XLM as f64
    }

    /// The cost of one component, or `0` when it is not present.
    pub fn component(&self, resource: FeeResource) -> u64 {
        self.items
            .iter()
            .find(|item| item.resource == resource)
            .map_or(0, |item| item.stroops)
    }

    /// The component that contributes the most stroops (the breach driver).
    pub fn driver(&self) -> Option<FeeLineItem> {
        self.items
            .iter()
            .filter(|item| item.resource != FeeResource::Inclusion)
            .max_by_key(|item| item.stroops)
            .copied()
    }
}

/// Why a fee bound failed.
#[derive(Clone, Debug, PartialEq)]
pub struct FeeBreach {
    /// Configured stroop cap, when present.
    pub max_stroops: Option<u64>,
    /// Configured XLM fraction cap, when present.
    pub max_xlm_fraction: Option<f64>,
    /// Stroops allowed by the XLM fraction cap, when present.
    pub xlm_cap_stroops: Option<u64>,
}

/// Matcher bounding the estimated stroop fee of an invocation.
#[derive(Clone, Debug, PartialEq)]
pub struct FeeMatcher {
    config: NetworkFeeConfig,
    max_stroops: Option<u64>,
    max_xlm_fraction: Option<f64>,
    surge_multiplier: f64,
}

impl Default for FeeMatcher {
    fn default() -> Self {
        Self::mainnet()
    }
}

impl FeeMatcher {
    /// A matcher priced with `config`.
    pub fn new(config: NetworkFeeConfig) -> Self {
        Self {
            config,
            max_stroops: None,
            max_xlm_fraction: None,
            surge_multiplier: 1.0,
        }
    }

    /// A matcher using mainnet fee rates.
    pub fn mainnet() -> Self {
        Self::new(NetworkFeeConfig::mainnet())
    }

    /// A matcher using testnet fee rates.
    pub fn testnet() -> Self {
        Self::new(NetworkFeeConfig::testnet())
    }

    /// Require the total estimated fee to be at most `stroops` (inclusive).
    pub fn max_stroops(mut self, stroops: u64) -> Self {
        self.max_stroops = Some(stroops);
        self
    }

    /// Require the total estimated fee to be at most `fraction` XLM, e.g.
    /// `0.01` for 0.01 XLM (100,000 stroops).
    pub fn max_xlm_fraction(mut self, fraction: f64) -> Self {
        self.max_xlm_fraction = Some(fraction);
        self
    }

    /// Evaluate the fee under a surge pricing multiplier. Values below `1.0`
    /// are clamped to `1.0`, matching how Stellar never discounts the base fee.
    pub fn surge_multiplier(mut self, multiplier: f64) -> Self {
        self.surge_multiplier = if multiplier.is_finite() {
            multiplier.max(1.0)
        } else {
            1.0
        };
        self
    }

    /// The fee configuration this matcher uses.
    pub fn config(&self) -> &NetworkFeeConfig {
        &self.config
    }

    /// The configured surge multiplier.
    pub fn configured_surge_multiplier(&self) -> f64 {
        self.surge_multiplier
    }

    /// Price a budget snapshot and footprint, returning the itemized estimate.
    pub fn estimate(&self, budget: &BudgetSnapshot, footprint: &FeeFootprint) -> FeeEstimate {
        let call_resources = footprint.as_resources(budget.cpu_insns);
        let fee_config = self.config.into_host_config();
        // Use the host's own fee function for the total so the itemization and
        // the canonical resource fee agree to the stroop.
        let (non_refundable, refundable) =
            compute_transaction_resource_fee(&call_resources, &fee_config);

        let cfg = &self.config;
        let instruction_fee = per_increment(
            u64::from(call_resources.instructions),
            cfg.fee_per_instruction_increment,
            10_000,
        );
        let read_entries_fee = per_unit(
            u64::from(call_resources.disk_read_entries),
            cfg.fee_per_disk_read_entry,
        );
        let write_entries_fee = per_unit(
            u64::from(call_resources.write_entries),
            cfg.fee_per_write_entry,
        );
        let read_bytes_fee = per_increment(
            u64::from(call_resources.disk_read_bytes),
            cfg.fee_per_disk_read_1kb,
            1_024,
        );
        let write_bytes_fee = per_increment(
            u64::from(call_resources.write_bytes),
            cfg.fee_per_write_1kb,
            1_024,
        );
        let historical_fee = per_increment(
            u64::from(call_resources.transaction_size_bytes) + 300,
            cfg.fee_per_historical_1kb,
            1_024,
        );
        let events_fee = per_increment(
            u64::from(call_resources.contract_events_size_bytes),
            cfg.fee_per_contract_event_1kb,
            1_024,
        );
        let transaction_size_fee = per_increment(
            u64::from(call_resources.transaction_size_bytes),
            cfg.fee_per_transaction_size_1kb,
            1_024,
        );
        let host_resource_fee =
            (non_refundable.max(0) as u64).saturating_add(refundable.max(0) as u64);

        let mut items = vec![
            FeeLineItem {
                resource: FeeResource::Instructions,
                stroops: instruction_fee,
            },
            FeeLineItem {
                resource: FeeResource::ReadEntries,
                stroops: read_entries_fee,
            },
            FeeLineItem {
                resource: FeeResource::WriteEntries,
                stroops: write_entries_fee,
            },
            FeeLineItem {
                resource: FeeResource::ReadBytes,
                stroops: read_bytes_fee,
            },
            FeeLineItem {
                resource: FeeResource::WriteBytes,
                stroops: write_bytes_fee,
            },
            FeeLineItem {
                resource: FeeResource::Historical,
                stroops: historical_fee,
            },
            FeeLineItem {
                resource: FeeResource::ContractEvents,
                stroops: events_fee,
            },
            FeeLineItem {
                resource: FeeResource::TransactionSize,
                stroops: transaction_size_fee,
            },
        ];

        let item_sum: u64 = items.iter().map(|item| item.stroops).sum();
        if item_sum != host_resource_fee {
            // Keep the itemization authoritative if a future host changes a
            // rounding rule; put the difference on the historical bucket.
            if let Some(historical) = items
                .iter_mut()
                .find(|item| item.resource == FeeResource::Historical)
            {
                historical.stroops = historical
                    .stroops
                    .saturating_add(host_resource_fee.saturating_sub(item_sum));
            }
        }

        let inclusion =
            (self.config.inclusion_fee_stroops as f64 * self.surge_multiplier).ceil() as u64;
        items.push(FeeLineItem {
            resource: FeeResource::Inclusion,
            stroops: inclusion,
        });
        let total_stroops = items
            .iter()
            .map(|item| item.stroops)
            .fold(0u64, u64::saturating_add);

        FeeEstimate {
            config: self.config,
            surge_multiplier: self.surge_multiplier,
            budget: *budget,
            footprint: *footprint,
            items,
            total_stroops,
        }
    }

    /// Price the most recent invocation on `env`.
    pub fn estimate_last(&self, env: &Env) -> FeeEstimate {
        let budget = BudgetSnapshot::last_invocation(env);
        let footprint = FeeFootprint::from_env(env);
        self.estimate(&budget, &footprint)
    }

    /// Check a budget snapshot and footprint against the configured bounds.
    ///
    /// Returns `Ok(estimate)` when every bound passes, or `Err` with the
    /// itemized breakdown when a bound is breached.
    #[allow(clippy::result_large_err)]
    pub fn check(
        &self,
        budget: &BudgetSnapshot,
        footprint: &FeeFootprint,
    ) -> Result<FeeEstimate, String> {
        let estimate = self.estimate(budget, footprint);
        let xlm_cap_stroops = self.max_xlm_fraction.and_then(|fraction| {
            if fraction.is_finite() && fraction >= 0.0 {
                Some((fraction * STROOPS_PER_XLM as f64).floor() as u64)
            } else {
                None
            }
        });
        let stroops_breached = self
            .max_stroops
            .is_some_and(|cap| estimate.total_stroops > cap);
        let xlm_breached = xlm_cap_stroops.is_some_and(|cap| estimate.total_stroops > cap);
        let invalid_fraction = self
            .max_xlm_fraction
            .is_some_and(|fraction| !fraction.is_finite() || fraction < 0.0);

        if !stroops_breached && !xlm_breached && !invalid_fraction {
            return Ok(estimate);
        }

        let breach = FeeBreach {
            max_stroops: stroops_breached.then_some(self.max_stroops).flatten(),
            max_xlm_fraction: self.max_xlm_fraction,
            xlm_cap_stroops,
        };
        Err(format_fee_failure(&estimate, &breach, invalid_fraction))
    }

    /// Panic with the itemized breakdown when a bound is breached.
    #[track_caller]
    pub fn assert_within(&self, budget: &BudgetSnapshot, footprint: &FeeFootprint) {
        if let Err(report) = self.check(budget, footprint) {
            panic!("{report}");
        }
    }

    /// Check the most recent invocation on `env`.
    #[track_caller]
    pub fn assert_within_last(&self, env: &Env) {
        let budget = BudgetSnapshot::last_invocation(env);
        let footprint = FeeFootprint::from_env(env);
        self.assert_within(&budget, &footprint);
    }
}

fn per_unit(units: u64, rate: i64) -> u64 {
    if rate <= 0 {
        return 0;
    }
    u64::try_from(u128::from(units) * rate as u128).unwrap_or(u64::MAX)
}

fn per_increment(value: u64, rate: i64, increment: u64) -> u64 {
    if rate <= 0 || value == 0 {
        return 0;
    }
    let numerator = u128::from(value) * rate as u128;
    let denominator = u128::from(increment.max(1));
    let result = numerator.div_ceil(denominator);
    u64::try_from(result).unwrap_or(u64::MAX)
}

fn format_fee_failure(
    estimate: &FeeEstimate,
    breach: &FeeBreach,
    invalid_fraction: bool,
) -> String {
    let mut out = String::from("assert_fee_under! failed: estimated fee exceeded the cap\n");
    let _ = writeln!(
        out,
        "  network: {}  surge_multiplier: {:.2}x",
        estimate.config.label, estimate.surge_multiplier
    );
    let _ = writeln!(
        out,
        "  budget: cpu_insns={} mem_bytes={}  footprint: read_entries={} write_entries={} read_bytes={} write_bytes={} events_bytes={} tx_bytes={}",
        estimate.budget.cpu_insns,
        estimate.budget.mem_bytes,
        estimate.footprint.read_entries,
        estimate.footprint.write_entries,
        estimate.footprint.read_bytes,
        estimate.footprint.write_bytes,
        estimate.footprint.contract_events_size_bytes,
        estimate.footprint.transaction_size_bytes,
    );
    if let Some(cap) = breach.max_stroops {
        let _ = writeln!(
            out,
            "  max_stroops cap: {} stroops — observed {} stroops (excess {})",
            cap,
            estimate.total_stroops,
            estimate.total_stroops.saturating_sub(cap)
        );
    }
    if let Some(fraction) = breach.max_xlm_fraction {
        if invalid_fraction {
            let _ = writeln!(
                out,
                "  max_xlm_fraction cap: {fraction} is invalid (must be a finite non-negative fraction)"
            );
        } else if let Some(cap) = breach.xlm_cap_stroops {
            let _ = writeln!(
                out,
                "  max_xlm_fraction cap: {} XLM ({} stroops) — observed {} XLM ({} stroops)",
                fraction,
                cap,
                estimate.xlm(),
                estimate.total_stroops
            );
        }
    }

    out.push_str("  Itemized stroop breakdown:\n");
    let _ = writeln!(
        out,
        "    {:<20} {:>14} {:>10}  Role",
        "Resource", "Stroops", "Share"
    );
    let driver = estimate.driver();
    for item in &estimate.items {
        let share = if estimate.total_stroops == 0 {
            0.0
        } else {
            item.stroops as f64 * 100.0 / estimate.total_stroops as f64
        };
        let role = if item.resource != FeeResource::Inclusion
            && driver.is_some_and(|d| d.resource == item.resource)
        {
            "DRIVER"
        } else {
            ""
        };
        let _ = writeln!(
            out,
            "    {:<20} {:>14} {:>9.2}%  {}",
            item.resource.as_str(),
            item.stroops,
            share,
            role
        );
    }
    let _ = writeln!(out, "    {:<20} {:>14}", "TOTAL", estimate.total_stroops);
    if let Some(driver) = driver {
        let _ = writeln!(
            out,
            "  Fee breach driver: {} ({} stroops, {:.2}% of total)",
            driver.resource.as_str(),
            driver.stroops,
            if estimate.total_stroops == 0 {
                0.0
            } else {
                driver.stroops as f64 * 100.0 / estimate.total_stroops as f64
            }
        );
    }
    out
}

/// Assert that the estimated stroop fee is under the configured bound.
///
/// Two forms:
///
/// - `assert_fee_under!(env, matcher)` checks the most recent invocation on
///   `env`.
/// - `assert_fee_under!(env, matcher, body)` runs `body` and then checks that
///   invocation.
///
/// ```ignore
/// let matcher = FeeMatcher::mainnet().max_stroops(500_000);
/// assert_fee_under!(env, matcher, {
///     client.swap(&user, &100);
/// });
/// ```
#[macro_export]
macro_rules! assert_fee_under {
    ($env:expr, $matcher:expr, $body:expr $(,)?) => {{
        let __env = &$env;
        let __matcher = $matcher;
        let __body = $body;
        __body();
        __matcher.assert_within_last(__env)
    }};
    ($env:expr, $matcher:expr $(,)?) => {{
        let __env = &$env;
        $matcher.assert_within_last(__env)
    }};
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cheap_reads() -> (BudgetSnapshot, FeeFootprint) {
        (
            BudgetSnapshot {
                cpu_insns: 100_000,
                mem_bytes: 4096,
            },
            FeeFootprint {
                read_entries: 1,
                write_entries: 0,
                read_bytes: 512,
                write_bytes: 0,
                contract_events_size_bytes: 0,
                transaction_size_bytes: 256,
            },
        )
    }

    fn heavy_writes() -> (BudgetSnapshot, FeeFootprint) {
        (
            BudgetSnapshot {
                cpu_insns: 12_000_000,
                mem_bytes: 4_000_000,
            },
            FeeFootprint {
                read_entries: 25,
                write_entries: 25,
                read_bytes: 100_000,
                write_bytes: 100_000,
                contract_events_size_bytes: 20_000,
                transaction_size_bytes: 4_096,
            },
        )
    }

    #[test]
    fn passes_when_estimated_fee_is_at_or_below_cap() {
        let (budget, footprint) = cheap_reads();
        let matcher = FeeMatcher::mainnet().max_stroops(100_000);
        let estimate = matcher.check(&budget, &footprint).unwrap();
        assert!(estimate.total_stroops <= 100_000);
        // Exactly at the cap also passes.
        let at_cap = FeeMatcher::mainnet().max_stroops(estimate.total_stroops);
        assert!(at_cap.check(&budget, &footprint).is_ok());
    }

    #[test]
    fn cheap_reads_cost_less_than_heavy_writes() {
        let (cheap_budget, cheap_fp) = cheap_reads();
        let (heavy_budget, heavy_fp) = heavy_writes();
        let matcher = FeeMatcher::mainnet();
        let cheap = matcher.estimate(&cheap_budget, &cheap_fp);
        let heavy = matcher.estimate(&heavy_budget, &heavy_fp);
        assert!(cheap.total_stroops < heavy.total_stroops);
        assert!(heavy.component(FeeResource::WriteEntries) > 0);
        assert_eq!(cheap.component(FeeResource::WriteEntries), 0);
    }

    #[test]
    fn failure_prints_itemized_breakdown_and_driver() {
        let (budget, footprint) = heavy_writes();
        let err = FeeMatcher::mainnet()
            .max_stroops(1_000)
            .check(&budget, &footprint)
            .unwrap_err();
        assert!(err.contains("Itemized stroop breakdown"), "{err}");
        assert!(err.contains("cpu_instructions"), "{err}");
        assert!(err.contains("write_entries"), "{err}");
        assert!(err.contains("write_bytes"), "{err}");
        assert!(err.contains("DRIVER"), "{err}");
        assert!(err.contains("Fee breach driver:"), "{err}");
        assert!(err.contains("excess"), "{err}");
    }

    #[test]
    fn xlm_fraction_bound_supports_fractions_of_one_xlm() {
        let (budget, footprint) = heavy_writes();
        let estimate = FeeMatcher::mainnet().estimate(&budget, &footprint);
        let fraction = estimate.total_stroops as f64 / STROOPS_PER_XLM as f64;
        // A fraction exactly covering the fee passes; a slightly smaller one fails.
        assert!(FeeMatcher::mainnet()
            .max_xlm_fraction(fraction)
            .check(&budget, &footprint)
            .is_ok());
        let err = FeeMatcher::mainnet()
            .max_xlm_fraction(0.0001)
            .check(&budget, &footprint)
            .unwrap_err();
        assert!(err.contains("max_xlm_fraction cap"), "{err}");
        assert!(err.contains("XLM"), "{err}");
    }

    #[test]
    fn mainnet_and_testnet_presets_both_evaluate() {
        let (budget, footprint) = heavy_writes();
        let mainnet = FeeMatcher::mainnet().estimate(&budget, &footprint);
        let testnet = FeeMatcher::testnet().estimate(&budget, &footprint);
        assert_eq!(mainnet.config.label, "mainnet");
        assert_eq!(testnet.config.label, "testnet");
        assert!(mainnet.total_stroops > testnet.total_stroops);
    }

    #[test]
    fn surge_multiplier_raises_inclusion_fee_and_can_breach() {
        let (budget, footprint) = cheap_reads();
        let base = FeeMatcher::mainnet().estimate(&budget, &footprint);
        let surged = FeeMatcher::mainnet()
            .surge_multiplier(10.0)
            .estimate(&budget, &footprint);
        assert!(surged.component(FeeResource::Inclusion) > base.component(FeeResource::Inclusion));
        assert!(surged.total_stroops > base.total_stroops);

        let cap = base.total_stroops;
        assert!(FeeMatcher::mainnet()
            .max_stroops(cap)
            .check(&budget, &footprint)
            .is_ok());
        let err = FeeMatcher::mainnet()
            .surge_multiplier(10.0)
            .max_stroops(cap)
            .check(&budget, &footprint)
            .unwrap_err();
        assert!(err.contains("surge_multiplier: 10.00x"), "{err}");
        assert!(err.contains("max_stroops cap"), "{err}");
    }

    #[test]
    fn surge_multiplier_never_discounts_below_one() {
        let matcher = FeeMatcher::mainnet().surge_multiplier(0.25);
        assert_eq!(matcher.configured_surge_multiplier(), 1.0);
    }

    #[test]
    fn total_matches_host_resource_fee_plus_inclusion() {
        let (budget, footprint) = heavy_writes();
        let config = NetworkFeeConfig::mainnet();
        let estimate = FeeMatcher::new(config).estimate(&budget, &footprint);
        let resources = footprint.as_resources(budget.cpu_insns);
        let (non_refundable, refundable) =
            compute_transaction_resource_fee(&resources, &config.into_host_config());
        assert_eq!(
            estimate.total_stroops,
            (non_refundable + refundable) as u64 + config.inclusion_fee_stroops
        );
    }
}
