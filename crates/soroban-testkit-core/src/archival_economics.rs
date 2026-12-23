//! Is it cheaper to keep a dormant entry alive, or to let it archive and
//! restore it when it is next needed?
//!
//! [`ArchivalEconomicsAnalyzer`] prices both strategies with the host's own fee
//! functions:
//!
//! - **Continuous renewal** buys rent in fixed extensions
//!   ([`ArchivalEconomicsAnalyzer::with_renewal_interval`]) so the entry never
//!   lapses. Each extension pays the rent, the TTL entry write, and
//!   [`ArchivalFeeParameters::renewal_overhead_stroops`].
//! - **Archive and restore** lets the entry lapse at the end of its minimum
//!   persistent TTL. The next access restores it, paying the disk read, the
//!   write back, a fresh minimum TTL of rent, and
//!   [`ArchivalFeeParameters::restore_overhead_stroops`].
//!
//! Both strategies start from a freshly funded entry. The breakeven is the
//! shortest dormancy, in ledgers between two accesses, for which one restore
//! costs less than renewing across the gap. It cannot be shorter than the
//! minimum persistent TTL, because an entry inside it has not archived.
//!
//! Temporary entries are deleted when they lapse, not archived, so they have a
//! rent projection but no restoration cost and no breakeven. Instance storage
//! is one persistent entry. The contract's Wasm code entry is a separate ledger
//! entry and is not modelled.

use std::fmt::Write as _;

use serde::{Deserialize, Serialize};
use soroban_env_host::fees::{
    compute_transaction_resource_fee, FeeConfiguration, TransactionResources,
};

use crate::footprint::{entry_rent, RentParameters};
use crate::storage::StorageTier;

/// Ledgers in a day at the network's nominal five-second close time.
pub const DEFAULT_LEDGERS_PER_DAY: u32 = 17_280;

/// Ledgers one extension buys by default: 30 days.
pub const DEFAULT_RENEWAL_INTERVAL: u32 = 518_400;

/// Entry sizes [`ArchivalEconomicsAnalyzer::analyze_standard_sizes`] covers,
/// 64 B to 64 KiB.
pub const STANDARD_ENTRY_SIZES: [u32; 6] = [64, 256, 1_024, 4_096, 16_384, 65_536];

/// Fee settings the analyzer ships with.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProtocolPreset {
    /// Pubnet under protocol 22: the settings in `stellar-core` v22's
    /// `pubnet_phase5.json`, with the write fee taken at the target bucket list
    /// size. Restoring needs its own `RestoreFootprint` transaction.
    Protocol22,
    /// Protocol 23, where an archived entry is restored inside the transaction
    /// that uses it. Rent comes from [`RentParameters::default`], which prices
    /// the network at its smallest state size; use
    /// [`RentParameters::with_soroban_state_size`] for the live figure.
    Protocol23,
}

impl ProtocolPreset {
    pub fn as_str(&self) -> &'static str {
        match self {
            ProtocolPreset::Protocol22 => "protocol 22",
            ProtocolPreset::Protocol23 => "protocol 23",
        }
    }

    pub fn parameters(&self) -> ArchivalFeeParameters {
        let base = ArchivalFeeParameters {
            rent: RentParameters::default(),
            fee_per_disk_read_entry: 6_250,
            fee_per_disk_read_1kb: 1_786,
            renewal_overhead_stroops: 100,
            restore_overhead_stroops: 0,
            min_persistent_ttl: 2_073_600,
            max_entry_ttl: 3_110_400,
            ledgers_per_day: DEFAULT_LEDGERS_PER_DAY,
        };
        match self {
            ProtocolPreset::Protocol23 => base,
            ProtocolPreset::Protocol22 => ArchivalFeeParameters {
                rent: RentParameters {
                    // One write fee priced both writes and rent before
                    // protocol 23 split them.
                    fee_per_write_1kb: 12_116,
                    fee_per_rent_1kb: 12_116,
                    fee_per_write_entry: 10_000,
                    persistent_rent_rate_denominator: 2_103,
                    temporary_rent_rate_denominator: 4_206,
                },
                restore_overhead_stroops: 100,
                ..base
            },
        }
    }
}

/// Every network setting the model reads.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchivalFeeParameters {
    pub rent: RentParameters,
    /// Stroops per ledger entry read from disk.
    pub fee_per_disk_read_entry: i64,
    /// Stroops per 1 KB read from disk.
    pub fee_per_disk_read_1kb: i64,
    /// Flat cost of the transaction that submits one extension. The presets use
    /// the 100-stroop minimum inclusion fee; add your own instruction and
    /// bandwidth fees if extensions are not batched with other work.
    pub renewal_overhead_stroops: u64,
    /// Flat cost of the transaction that restores, `0` when the restoring
    /// transaction would have been sent anyway.
    pub restore_overhead_stroops: u64,
    /// Ledgers a restored persistent entry is live for.
    pub min_persistent_ttl: u32,
    /// The longest TTL an extension can set.
    pub max_entry_ttl: u32,
    pub ledgers_per_day: u32,
}

impl Default for ArchivalFeeParameters {
    fn default() -> Self {
        ProtocolPreset::Protocol23.parameters()
    }
}

/// How long an entry can sleep before archiving it is the cheaper choice.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Breakeven {
    /// The shortest dormancy for which a restore costs less than renewal.
    pub ledgers: u64,
    pub days: f64,
}

/// What one entry costs under both strategies.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EntryEconomics {
    pub tier: String,
    pub entry_bytes: u32,
    /// What one restoration costs; `None` for temporary entries.
    pub restore_stroops: Option<u64>,
    /// `None` when the tier cannot be restored, or when restoration never
    /// becomes cheaper under these fees.
    pub breakeven: Option<Breakeven>,
    pub projections: Vec<StrategyProjection>,
}

/// Cumulative cost of both strategies for one activity interval and horizon.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StrategyProjection {
    /// Ledgers between two accesses.
    pub activity_interval: u32,
    pub horizon_ledgers: u64,
    pub renewal_stroops: u64,
    /// Initial rent plus every restoration; `None` for temporary entries.
    pub archival_stroops: Option<u64>,
    /// Restorations inside the horizon.
    pub restorations: u64,
    pub recommendation: Recommendation,
}

/// Which strategy a projection favours.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Recommendation {
    /// Keep extending the TTL. Also the answer to a tie, since a live entry is
    /// available without a restore.
    Renew,
    /// Let it archive and restore it on demand.
    ArchiveAndRestore,
    /// The entry is deleted when it lapses, so renewal is the only way to keep it.
    NotRestorable,
}

impl Recommendation {
    pub fn as_str(&self) -> &'static str {
        match self {
            Recommendation::Renew => "renew",
            Recommendation::ArchiveAndRestore => "archive and restore",
            Recommendation::NotRestorable => "renew (not restorable)",
        }
    }
}

/// Prices entries under one set of fees, activity intervals and horizons.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArchivalEconomicsAnalyzer {
    label: String,
    params: ArchivalFeeParameters,
    renewal_interval: u32,
    activity_intervals: Vec<u32>,
    horizons: Vec<u64>,
}

impl Default for ArchivalEconomicsAnalyzer {
    fn default() -> Self {
        Self::new(ProtocolPreset::Protocol23)
    }
}

impl ArchivalEconomicsAnalyzer {
    /// Monthly, quarterly and yearly activity over 6, 12 and 24 months of
    /// thirty days, at a preset's fees.
    pub fn new(preset: ProtocolPreset) -> Self {
        Self::with_parameters(preset.as_str(), preset.parameters())
    }

    /// The same defaults over caller-chosen fees.
    pub fn with_parameters(label: impl Into<String>, params: ArchivalFeeParameters) -> Self {
        let day = params.ledgers_per_day.max(1);
        Self {
            label: label.into(),
            renewal_interval: DEFAULT_RENEWAL_INTERVAL,
            activity_intervals: [30, 90, 365]
                .iter()
                .map(|days| day.saturating_mul(*days))
                .collect(),
            horizons: [180, 360, 720]
                .iter()
                .map(|days| u64::from(day) * days)
                .collect(),
            params,
        }
    }

    pub fn parameters(&self) -> &ArchivalFeeParameters {
        &self.params
    }

    /// Ledgers each extension buys. Clamped to between one ledger and the
    /// network's maximum entry TTL.
    pub fn with_renewal_interval(mut self, ledgers: u32) -> Self {
        self.renewal_interval = ledgers;
        self
    }

    /// Ledgers between accesses to model. An interval of zero is read as one.
    pub fn with_activity_intervals(mut self, ledgers: impl IntoIterator<Item = u32>) -> Self {
        self.activity_intervals = ledgers.into_iter().collect();
        self
    }

    /// Horizons, in ledgers, to accumulate costs over.
    pub fn with_horizons(mut self, ledgers: impl IntoIterator<Item = u64>) -> Self {
        self.horizons = ledgers.into_iter().collect();
        self
    }

    /// Stroops to keep an entry of `bytes` alive for `ledgers`. Never decreases
    /// as either grows.
    pub fn renewal_cost(&self, tier: StorageTier, bytes: u32, ledgers: u64) -> u64 {
        let step = self.renewal_interval.min(self.params.max_entry_ttl).max(1);
        let extension = |ledgers: u32| match ledgers {
            0 => 0,
            _ => self
                .rent(tier, bytes, ledgers)
                .saturating_add(self.params.renewal_overhead_stroops),
        };
        let full = ledgers / u64::from(step);
        let rest = (ledgers % u64::from(step)) as u32;
        extension(step)
            .saturating_mul(full)
            .saturating_add(extension(rest))
    }

    /// Stroops one restoration costs, or `None` for a tier that is deleted
    /// rather than archived.
    pub fn restore_cost(&self, tier: StorageTier, bytes: u32) -> Option<u64> {
        if tier == StorageTier::Temporary {
            return None;
        }
        let (read_and_write, _) = compute_transaction_resource_fee(
            &TransactionResources {
                instructions: 0,
                disk_read_entries: 1,
                write_entries: 1,
                disk_read_bytes: bytes,
                write_bytes: bytes,
                contract_events_size_bytes: 0,
                transaction_size_bytes: 0,
            },
            &FeeConfiguration {
                fee_per_disk_read_entry: self.params.fee_per_disk_read_entry,
                fee_per_disk_read_1kb: self.params.fee_per_disk_read_1kb,
                fee_per_write_entry: self.params.rent.fee_per_write_entry,
                fee_per_write_1kb: self.params.rent.fee_per_write_1kb,
                ..FeeConfiguration::default()
            },
        );
        Some(
            (read_and_write.max(0) as u64)
                .saturating_add(self.rent(tier, bytes, self.params.min_persistent_ttl))
                .saturating_add(self.params.restore_overhead_stroops),
        )
    }

    /// The shortest dormancy for which one restore is cheaper than renewing.
    pub fn breakeven(&self, tier: StorageTier, bytes: u32) -> Option<Breakeven> {
        let restore = self.restore_cost(tier, bytes)?;
        let archives_cheaper = |ledgers: u64| self.renewal_cost(tier, bytes, ledgers) > restore;

        // Renewal cost never falls as dormancy grows, so the threshold can be
        // bracketed by doubling and then bisected.
        let mut low = u64::from(self.params.min_persistent_ttl);
        let mut high = low.saturating_add(1);
        while !archives_cheaper(high) {
            low = high;
            // Past the ledger sequence's own range there is no such dormancy.
            if high >= u64::from(u32::MAX) {
                return None;
            }
            high = high.saturating_mul(2).min(u64::from(u32::MAX));
        }
        while high - low > 1 {
            let middle = low + (high - low) / 2;
            if archives_cheaper(middle) {
                high = middle;
            } else {
                low = middle;
            }
        }
        Some(Breakeven {
            ledgers: high,
            days: high as f64 / f64::from(self.params.ledgers_per_day.max(1)),
        })
    }

    /// Accumulate both strategies over `horizon` with one access every
    /// `activity_interval` ledgers.
    pub fn project(
        &self,
        tier: StorageTier,
        bytes: u32,
        activity_interval: u32,
        horizon: u64,
    ) -> StrategyProjection {
        let renewal_stroops = self.renewal_cost(tier, bytes, horizon);
        let Some(restore) = self.restore_cost(tier, bytes) else {
            return StrategyProjection {
                activity_interval,
                horizon_ledgers: horizon,
                renewal_stroops,
                archival_stroops: None,
                restorations: 0,
                recommendation: Recommendation::NotRestorable,
            };
        };

        // A restore happens at the first access after the paid-for lifetime,
        // and buys the next one.
        let interval = u64::from(activity_interval.max(1));
        let lifetime = u64::from(self.params.min_persistent_ttl);
        let cycle = interval * (lifetime / interval + 1);
        let restorations = horizon / cycle;
        let initial = self.renewal_cost(tier, bytes, horizon.min(lifetime));
        let archival_stroops = initial.saturating_add(restore.saturating_mul(restorations));
        StrategyProjection {
            activity_interval,
            horizon_ledgers: horizon,
            renewal_stroops,
            archival_stroops: Some(archival_stroops),
            restorations,
            recommendation: if archival_stroops < renewal_stroops {
                Recommendation::ArchiveAndRestore
            } else {
                Recommendation::Renew
            },
        }
    }

    /// Everything known about one entry.
    pub fn analyze_entry(&self, tier: StorageTier, bytes: u32) -> EntryEconomics {
        let projections = self
            .activity_intervals
            .iter()
            .flat_map(|interval| {
                self.horizons
                    .iter()
                    .map(move |horizon| self.project(tier, bytes, *interval, *horizon))
            })
            .collect();
        EntryEconomics {
            tier: tier.as_str().to_string(),
            entry_bytes: bytes,
            restore_stroops: self.restore_cost(tier, bytes),
            breakeven: self.breakeven(tier, bytes),
            projections,
        }
    }

    /// Analyze a list of entries into one report.
    pub fn analyze(
        &self,
        entries: impl IntoIterator<Item = (StorageTier, u32)>,
    ) -> EconomicsReport {
        EconomicsReport {
            fees: self.label.clone(),
            parameters: self.params.clone(),
            renewal_interval: self.renewal_interval,
            entries: entries
                .into_iter()
                .map(|(tier, bytes)| self.analyze_entry(tier, bytes))
                .collect(),
        }
    }

    /// Every tier at every size in [`STANDARD_ENTRY_SIZES`].
    pub fn analyze_standard_sizes(&self) -> EconomicsReport {
        let tiers = [
            StorageTier::Persistent,
            StorageTier::Instance,
            StorageTier::Temporary,
        ];
        self.analyze(
            tiers
                .into_iter()
                .flat_map(|tier| STANDARD_ENTRY_SIZES.map(|bytes| (tier, bytes))),
        )
    }

    fn rent(&self, tier: StorageTier, bytes: u32, ledgers: u32) -> u64 {
        entry_rent(
            &self.params.rent,
            tier != StorageTier::Temporary,
            u64::from(bytes),
            ledgers,
        )
    }
}

/// The analyzer's findings, with the inputs that produced them.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EconomicsReport {
    /// Name of the fee set.
    pub fees: String,
    pub parameters: ArchivalFeeParameters,
    pub renewal_interval: u32,
    pub entries: Vec<EntryEconomics>,
}

impl EconomicsReport {
    pub fn to_json_string(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }

    pub fn to_markdown(&self) -> String {
        let mut out = format!(
            "### Archival economics ({})\n\n\
             | Tier | Bytes | Restore (stroops) | Breakeven (ledgers) | Breakeven (days) |\n\
             |------|------:|------------------:|--------------------:|-----------------:|\n",
            self.fees
        );
        for entry in &self.entries {
            let restore = entry
                .restore_stroops
                .map_or_else(|| "n/a".to_string(), |cost| cost.to_string());
            let (ledgers, days) = entry.breakeven.map_or_else(
                || ("n/a".to_string(), "n/a".to_string()),
                |point| (point.ledgers.to_string(), format!("{:.1}", point.days)),
            );
            let _ = writeln!(
                out,
                "| {} | {} | {restore} | {ledgers} | {days} |",
                entry.tier, entry.entry_bytes
            );
        }

        out.push_str(
            "\n| Tier | Bytes | Access every | Horizon | Renewal | Archival | Restores | Cheaper |\n\
             |------|------:|-------------:|--------:|--------:|---------:|---------:|---------|\n",
        );
        for entry in &self.entries {
            for row in &entry.projections {
                let archival = row
                    .archival_stroops
                    .map_or_else(|| "n/a".to_string(), |cost| cost.to_string());
                let _ = writeln!(
                    out,
                    "| {} | {} | {} | {} | {} | {archival} | {} | {} |",
                    entry.tier,
                    entry.entry_bytes,
                    row.activity_interval,
                    row.horizon_ledgers,
                    row.renewal_stroops,
                    row.restorations,
                    row.recommendation.as_str()
                );
            }
        }
        out.push_str("\n<sub>Costs are in stroops; intervals and horizons are in ledgers.</sub>\n");
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PRESETS: [ProtocolPreset; 2] = [ProtocolPreset::Protocol22, ProtocolPreset::Protocol23];
    const DAY: u64 = DEFAULT_LEDGERS_PER_DAY as u64;

    #[test]
    fn renewal_cost_is_monotonic_in_time_and_size() {
        for preset in PRESETS {
            let analyzer = ArchivalEconomicsAnalyzer::new(preset);
            for tier in [
                StorageTier::Persistent,
                StorageTier::Instance,
                StorageTier::Temporary,
            ] {
                for bytes in STANDARD_ENTRY_SIZES {
                    let costs: Vec<u64> = (0..=730)
                        .map(|day| analyzer.renewal_cost(tier, bytes, day * DAY))
                        .collect();
                    assert!(costs.windows(2).all(|pair| pair[0] <= pair[1]));
                }
                let by_size =
                    STANDARD_ENTRY_SIZES.map(|bytes| analyzer.renewal_cost(tier, bytes, 365 * DAY));
                assert!(by_size.windows(2).all(|pair| pair[0] < pair[1]));
            }
        }
    }

    #[test]
    fn breakeven_is_the_exact_threshold() {
        for preset in PRESETS {
            let analyzer = ArchivalEconomicsAnalyzer::new(preset);
            for bytes in STANDARD_ENTRY_SIZES {
                let tier = StorageTier::Persistent;
                let point = analyzer.breakeven(tier, bytes).unwrap();
                let restore = analyzer.restore_cost(tier, bytes).unwrap();
                assert_eq!(analyzer.breakeven(tier, bytes), Some(point));
                assert!(point.ledgers > u64::from(analyzer.parameters().min_persistent_ttl));
                assert!(analyzer.renewal_cost(tier, bytes, point.ledgers) > restore);
                let before = point.ledgers - 1;
                assert!(
                    before == u64::from(analyzer.parameters().min_persistent_ttl)
                        || analyzer.renewal_cost(tier, bytes, before) <= restore
                );
                assert_eq!(point.days, point.ledgers as f64 / DAY as f64);
            }
        }
    }

    #[test]
    fn restore_cost_matches_a_hand_computation() {
        let analyzer = ArchivalEconomicsAnalyzer::new(ProtocolPreset::Protocol23);
        // Read 6250 + 1786, write back 20000 + 1000, TTL entry 20000 + ceil(48
        // bytes of 1000/KB) = 47, and ceil(1000 * 2073600 / 1215) of rent.
        assert_eq!(
            analyzer.restore_cost(StorageTier::Persistent, 1_024),
            Some(6_250 + 1_786 + 20_000 + 1_000 + 20_000 + 47 + 1_706_667)
        );
    }

    #[test]
    fn zero_byte_entries_still_pay_for_entry_writes() {
        let analyzer = ArchivalEconomicsAnalyzer::default();
        let tier = StorageTier::Persistent;
        assert_eq!(analyzer.renewal_cost(tier, 0, 0), 0);
        assert!(analyzer.renewal_cost(tier, 0, 1) > 0);
        assert!(analyzer.restore_cost(tier, 0).unwrap() > 0);
        assert!(analyzer.breakeven(tier, 0).is_some());
    }

    #[test]
    fn temporary_entries_have_rent_but_no_breakeven() {
        // A key touched every ledger, the highest churn there is.
        let analyzer = ArchivalEconomicsAnalyzer::default().with_activity_intervals([0, 1]);
        let entry = analyzer.analyze_entry(StorageTier::Temporary, 256);
        assert_eq!((entry.restore_stroops, entry.breakeven), (None, None));
        for row in &entry.projections {
            assert!(row.renewal_stroops > 0);
            assert_eq!((row.archival_stroops, row.restorations), (None, 0));
            assert_eq!(row.recommendation, Recommendation::NotRestorable);
        }
        assert!(
            analyzer.renewal_cost(StorageTier::Temporary, 4_096, 365 * DAY)
                < analyzer.renewal_cost(StorageTier::Persistent, 4_096, 365 * DAY)
        );
    }

    #[test]
    fn multi_year_dormancy_favours_archival_and_daily_use_does_not_restore_often() {
        for preset in PRESETS {
            let analyzer = ArchivalEconomicsAnalyzer::new(preset);
            let tier = StorageTier::Persistent;
            let ten_years = 3_650 * DAY;

            let dormant = analyzer.project(tier, 4_096, 365 * DAY as u32, ten_years);
            assert_eq!(dormant.restorations, 10);
            assert_eq!(dormant.recommendation, Recommendation::ArchiveAndRestore);

            // 120 days of lifetime plus the next daily access: every 121 days.
            let daily = analyzer.project(tier, 4_096, DAY as u32, ten_years);
            assert_eq!(daily.restorations, 3_650 / 121);
        }
    }

    #[test]
    fn a_horizon_inside_the_first_lifetime_is_a_tie_for_renewal() {
        let analyzer = ArchivalEconomicsAnalyzer::default();
        let row = analyzer.project(StorageTier::Instance, 1_024, 1_000, 30 * DAY);
        assert_eq!(row.archival_stroops, Some(row.renewal_stroops));
        assert_eq!(row.recommendation, Recommendation::Renew);
    }

    #[test]
    fn custom_fees_move_the_breakeven_and_free_rent_removes_it() {
        let mut params = ArchivalFeeParameters::default();
        let tier = StorageTier::Persistent;
        let base = ArchivalEconomicsAnalyzer::default()
            .breakeven(tier, 1_024)
            .unwrap();
        params.restore_overhead_stroops = 5_000_000;
        let dearer = ArchivalEconomicsAnalyzer::with_parameters("custom", params.clone())
            .breakeven(tier, 1_024)
            .unwrap();
        assert!(dearer.ledgers > base.ledgers);

        params.rent.fee_per_rent_1kb = 0;
        params.rent.fee_per_write_1kb = 0;
        params.rent.fee_per_write_entry = 0;
        params.renewal_overhead_stroops = 0;
        let free = ArchivalEconomicsAnalyzer::with_parameters("free", params);
        assert_eq!(free.breakeven(tier, 1_024), None);
    }

    #[test]
    fn report_renders_and_round_trips() {
        let report = ArchivalEconomicsAnalyzer::default().analyze_standard_sizes();
        assert_eq!(report.entries.len(), 18);
        let json = report.to_json_string().unwrap();
        let back: EconomicsReport = serde_json::from_str(&json).unwrap();
        // `days` is a float, so compare the integers and the rendered table.
        assert_eq!(back.to_markdown(), report.to_markdown());
        assert_eq!(back.parameters, report.parameters);
        let markdown = report.to_markdown();
        assert!(markdown.contains("protocol 23"));
        assert!(markdown.contains("archive and restore"));
        assert!(markdown.contains("renew (not restorable)"));
    }
}
