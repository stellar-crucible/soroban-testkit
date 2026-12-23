//! Property-testing strategies for network congestion waves, resource fee
//! schedules, and bursty transaction batching profiles.
//!
//! Stress-testing fee estimators, keeper bots, and priority-fee bidders needs
//! more than a single fee number: it needs ledger congestion that rises and
//! falls, resource prices that move with the congestion regime, and transaction
//! batches that arrive in bursts. The strategies in this module generate those
//! shapes in three regimes:
//!
//! * [`FeeRegime::Calm`] — the steady `1x` fee multiplier.
//! * [`FeeRegime::Moderate`] — a `2x` to `5x` surge.
//! * [`FeeRegime::Extreme`] — a `10x` to `50x` spike.
//!
//! Every multiplier is stored in basis points (`10_000` = `1x`), and every
//! contention probability is stored in basis points (`0` to `10_000`), so a
//! generated value can never be negative or NaN. Fee multipliers and
//! contention probabilities share one pressure curve per wave, which keeps
//! them monotonically correlated: more congestion always costs more and is
//! never less likely. All stroop values are ceiling-divided and capped at
//! realistic ceilings, so a generated fee schedule cannot overflow the `u32`
//! transaction fee field.
//!
//! Shrinking simplifies a wave towards the calm regime, the lowest multiplier
//! in the chosen regime, a single-ledger spike at offset zero, and the
//! smallest possible transaction batch.

use proptest::prelude::*;
use std::ops::RangeInclusive;

/// Basis-point denominator: `10_000` bps is a `1x` multiplier.
pub const BPS_DENOMINATOR: u32 = 10_000;

/// Calm regime: a steady `1x` fee multiplier.
pub const CALM_MULTIPLIER_BPS: u32 = 10_000;
/// Moderate regime low bound: `2x`.
pub const MODERATE_MULTIPLIER_MIN_BPS: u32 = 20_000;
/// Moderate regime high bound: `5x`.
pub const MODERATE_MULTIPLIER_MAX_BPS: u32 = 50_000;
/// Extreme regime low bound: `10x`.
pub const EXTREME_MULTIPLIER_MIN_BPS: u32 = 100_000;
/// Extreme regime high bound: `50x`.
pub const EXTREME_MULTIPLIER_MAX_BPS: u32 = 500_000;
/// The highest fee multiplier any strategy in this module generates (`50x`).
pub const MAX_FEE_MULTIPLIER_BPS: u32 = EXTREME_MULTIPLIER_MAX_BPS;

/// Lowest base fee a generated transaction bids, in stroops.
pub const MIN_BASE_FEE_STROOPS: u32 = 100;
/// Highest base fee a generated transaction bids, in stroops.
pub const MAX_BASE_FEE_STROOPS: u32 = 10_000;
/// Highest inclusion fee one transaction bids, in stroops.
pub const MAX_INCLUSION_FEE_STROOPS: u32 = 1_000_000;
/// Highest total resource fee one generated workload may demand, in stroops
/// (1,000 XLM at 10,000,000 stroops per XLM).
pub const MAX_RESOURCE_FEE_STROOPS: u64 = 10_000_000_000;

/// Baseline ledger-read fee at `1x`, in stroops per entry read.
pub const BASELINE_LEDGER_READ_FEE_STROOPS: u32 = 100;
/// Baseline ledger-write fee at `1x`, in stroops per entry written.
pub const BASELINE_LEDGER_WRITE_FEE_STROOPS: u32 = 250;
/// Baseline CPU fee at `1x`, in stroops per 10,000 instructions.
pub const BASELINE_CPU_INSN_FEE_STROOPS_PER_10K: u32 = 10;
/// Baseline memory fee at `1x`, in stroops per KiB allocated.
pub const BASELINE_MEM_FEE_STROOPS_PER_KB: u32 = 20;
/// Baseline bandwidth fee at `1x`, in stroops per KiB transmitted.
pub const BASELINE_BANDWIDTH_FEE_STROOPS_PER_KB: u32 = 5;

/// Ceiling for a generated ledger-read fee, in stroops per entry.
pub const MAX_LEDGER_READ_FEE_STROOPS: u32 = 50_000;
/// Ceiling for a generated ledger-write fee, in stroops per entry.
pub const MAX_LEDGER_WRITE_FEE_STROOPS: u32 = 100_000;
/// Ceiling for a generated CPU fee, in stroops per 10,000 instructions.
pub const MAX_CPU_INSN_FEE_STROOPS_PER_10K: u32 = 10_000;
/// Ceiling for a generated memory fee, in stroops per KiB.
pub const MAX_MEM_FEE_STROOPS_PER_KB: u32 = 10_000;
/// Ceiling for a generated bandwidth fee, in stroops per KiB.
pub const MAX_BANDWIDTH_FEE_STROOPS_PER_KB: u32 = 5_000;

/// Largest batch one generated arrival burst carries, in transactions.
pub const MAX_BATCH_TRANSACTIONS: u32 = 1_000;
/// Largest gap between two generated bursts, in ledgers.
pub const MAX_BATCH_GAP_LEDGERS: u32 = 20;
/// Largest number of bursts in one generated batch profile.
pub const MAX_BATCHES: usize = 8;

/// A generated fee regime.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum FeeRegime {
    /// Calm network: `1x` multiplier, low contention.
    Calm,
    /// Moderate congestion: `2x` to `5x` multiplier.
    Moderate,
    /// Extreme spike: `10x` to `50x` multiplier.
    Extreme,
}

impl FeeRegime {
    /// Every regime, calm first, in shrinking order.
    pub const ALL: [FeeRegime; 3] = [FeeRegime::Calm, FeeRegime::Moderate, FeeRegime::Extreme];

    /// The fee multiplier range of this regime, in basis points.
    pub const fn multiplier_bps_range(&self) -> RangeInclusive<u32> {
        match self {
            FeeRegime::Calm => CALM_MULTIPLIER_BPS..=CALM_MULTIPLIER_BPS,
            FeeRegime::Moderate => MODERATE_MULTIPLIER_MIN_BPS..=MODERATE_MULTIPLIER_MAX_BPS,
            FeeRegime::Extreme => EXTREME_MULTIPLIER_MIN_BPS..=EXTREME_MULTIPLIER_MAX_BPS,
        }
    }

    /// The contention-probability range of this regime, in basis points.
    pub const fn contention_probability_range(&self) -> RangeInclusive<u32> {
        match self {
            FeeRegime::Calm => 0..=2_000,
            FeeRegime::Moderate => 2_000..=6_000,
            FeeRegime::Extreme => 6_000..=BPS_DENOMINATOR,
        }
    }

    /// The smallest fee multiplier this regime generates, as a `1x` multiple.
    pub fn min_multiplier(&self) -> f64 {
        *self.multiplier_bps_range().start() as f64 / BPS_DENOMINATOR as f64
    }

    /// The largest fee multiplier this regime generates, as a `1x` multiple.
    pub fn max_multiplier(&self) -> f64 {
        *self.multiplier_bps_range().end() as f64 / BPS_DENOMINATOR as f64
    }

    /// Whether `multiplier_bps` lies inside this regime's multiplier range.
    pub fn contains_bps(&self, multiplier_bps: u32) -> bool {
        self.multiplier_bps_range().contains(&multiplier_bps)
    }
}

/// Clamps a pressure value to `0..=10_000` basis points.
fn clamp_pressure(pressure_bps: u32) -> u32 {
    pressure_bps.min(BPS_DENOMINATOR)
}

/// Maps a congestion pressure in basis points to a fee multiplier in `regime`.
///
/// The mapping is monotone: a higher pressure never produces a lower
/// multiplier, and pressure `0` gives the regime's lowest multiplier while
/// pressure `10_000` gives its highest.
pub fn fee_multiplier_bps(regime: FeeRegime, pressure_bps: u32) -> u32 {
    let range = regime.multiplier_bps_range();
    let low = *range.start();
    let high = *range.end();
    let pressure = clamp_pressure(pressure_bps) as u64;
    low + ((high - low) as u64 * pressure / BPS_DENOMINATOR as u64) as u32
}

/// Maps a congestion pressure in basis points to a contention probability in
/// `regime`, also in basis points (`10_000` = `1.0`).
///
/// The mapping is monotone and always lands inside the regime's contention
/// range, so the result is never negative and never exceeds `10_000`.
pub fn contention_probability_bps(regime: FeeRegime, pressure_bps: u32) -> u32 {
    let range = regime.contention_probability_range();
    let low = *range.start();
    let high = *range.end();
    let pressure = clamp_pressure(pressure_bps) as u64;
    low + ((high - low) as u64 * pressure / BPS_DENOMINATOR as u64) as u32
}

/// The fee one transaction bids to be included, in stroops.
///
/// The result is the ceiling of `base_fee_stroops * multiplier_bps / 10_000`,
/// capped at [`MAX_INCLUSION_FEE_STROOPS`] so it always fits in the `u32` fee
/// field of a Stellar transaction. The arithmetic runs in `u128`, so no
/// intermediate product can overflow.
pub fn inclusion_fee_stroops(base_fee_stroops: u32, multiplier_bps: u32) -> u32 {
    let scaled =
        (base_fee_stroops as u128 * multiplier_bps as u128).div_ceil(BPS_DENOMINATOR as u128);
    scaled.min(MAX_INCLUSION_FEE_STROOPS as u128) as u32
}

/// Scales one baseline fee by a multiplier in basis points, rounding up and
/// keeping the result inside `1..=ceiling`.
fn scaled_fee_stroops(baseline: u32, multiplier_bps: u32, ceiling: u32) -> u32 {
    let scaled = (baseline as u64 * multiplier_bps as u64).div_ceil(BPS_DENOMINATOR as u64);
    scaled.clamp(1, ceiling as u64) as u32
}

/// One ledger inside a generated congestion wave.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct LedgerCongestion {
    /// The ledger offset from the start of the wave.
    pub ledger_offset: u32,
    /// Fee multiplier at this ledger, in basis points (`10_000` = `1x`).
    pub fee_multiplier_bps: u32,
    /// Probability that the next transaction meets contention, in basis points.
    pub contention_probability_bps: u32,
    /// Inclusion fee a transaction must bid at this ledger, in stroops.
    pub required_fee_stroops: u32,
}

impl LedgerCongestion {
    /// The fee multiplier as a `1x` multiple.
    pub fn fee_multiplier(&self) -> f64 {
        self.fee_multiplier_bps as f64 / BPS_DENOMINATOR as f64
    }

    /// The contention probability as a fraction in `0.0..=1.0`.
    pub fn contention_probability(&self) -> f64 {
        self.contention_probability_bps as f64 / BPS_DENOMINATOR as f64
    }
}

/// A fee-multiplier and contention curve over a run of ledgers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CongestionWave {
    /// The regime the whole wave belongs to.
    pub regime: FeeRegime,
    /// The base fee the wave's inclusion fees are computed from, in stroops.
    pub base_fee_stroops: u32,
    /// One entry per ledger, ordered by `ledger_offset`.
    pub ledgers: Vec<LedgerCongestion>,
}

impl CongestionWave {
    /// Number of ledgers in the wave.
    pub fn len(&self) -> usize {
        self.ledgers.len()
    }

    /// Whether the wave covers no ledgers.
    pub fn is_empty(&self) -> bool {
        self.ledgers.is_empty()
    }

    /// The per-ledger entries, ordered by offset.
    pub fn ledgers(&self) -> &[LedgerCongestion] {
        &self.ledgers
    }

    /// The ledger with the highest fee multiplier, or `None` for an empty wave.
    pub fn peak(&self) -> Option<&LedgerCongestion> {
        self.ledgers
            .iter()
            .max_by_key(|ledger| ledger.fee_multiplier_bps)
    }

    /// The highest fee multiplier in the wave, in basis points.
    pub fn peak_fee_multiplier_bps(&self) -> u32 {
        self.peak().map_or(0, |ledger| ledger.fee_multiplier_bps)
    }

    /// Whether every ledger's fee multiplier lies inside the wave's regime.
    pub fn is_within_regime(&self) -> bool {
        self.ledgers
            .iter()
            .all(|ledger| self.regime.contains_bps(ledger.fee_multiplier_bps))
    }

    /// Whether fee multiplier and contention probability move together.
    ///
    /// Whenever one ledger has a strictly lower fee multiplier than another,
    /// it also has a lower or equal contention probability. Both values share
    /// one pressure curve, so this holds for every generated wave.
    pub fn is_correlated(&self) -> bool {
        self.ledgers.iter().all(|a| {
            self.ledgers.iter().all(|b| {
                a.fee_multiplier_bps >= b.fee_multiplier_bps
                    || a.contention_probability_bps <= b.contention_probability_bps
            })
        })
    }
}

/// Generates a [`FeeRegime`], weighted equally across the three regimes.
///
/// Shrinking moves towards [`FeeRegime::Calm`].
pub fn fee_regime() -> impl Strategy<Value = FeeRegime> {
    prop_oneof![
        Just(FeeRegime::Calm),
        Just(FeeRegime::Moderate),
        Just(FeeRegime::Extreme),
    ]
}

/// Generates a [`CongestionWave`] covering `ledgers` ledgers.
///
/// Each ledger's fee multiplier and contention probability come from one
/// triangular pressure curve: pressure peaks at a generated ledger index and
/// decays linearly over a generated width. Because both values derive from
/// the same pressure, they stay monotonically correlated, and every fee
/// multiplier stays inside the wave's regime.
///
/// Shrinking moves towards the calm regime, the lowest multiplier in the
/// chosen regime, a single-ledger spike at offset zero, and the lowest base
/// fee.
///
/// # Panics
///
/// Panics when `ledgers` is `0`, since a wave needs at least one ledger.
pub fn congestion_wave(ledgers: u32) -> impl Strategy<Value = CongestionWave> {
    assert!(
        ledgers > 0,
        "congestion_wave: ledgers must be at least 1, since a wave needs a ledger to cover"
    );
    let count = ledgers as usize;

    fee_regime().prop_flat_map(move |regime| {
        let range = regime.multiplier_bps_range();
        let low = *range.start();
        let high = *range.end();

        (
            Just(regime),
            MIN_BASE_FEE_STROOPS..=MAX_BASE_FEE_STROOPS,
            low..=high,
            0u32..ledgers,
            1u32..=ledgers,
        )
            .prop_map(
                move |(regime, base_fee_stroops, peak_bps, peak_index, width)| {
                    let mut entries = Vec::with_capacity(count);
                    for ledger_offset in 0..ledgers {
                        let distance = ledger_offset.abs_diff(peak_index);
                        let pressure_bps = if distance < width {
                            ((width - distance) as u64 * BPS_DENOMINATOR as u64 / width as u64)
                                as u32
                        } else {
                            0
                        };
                        let fee_multiplier_bps = if high == low {
                            low
                        } else {
                            fee_multiplier_bps(regime, pressure_bps).min(peak_bps)
                        };
                        let contention_probability_bps =
                            contention_probability_bps(regime, pressure_bps);
                        let required_fee_stroops =
                            inclusion_fee_stroops(base_fee_stroops, fee_multiplier_bps);
                        entries.push(LedgerCongestion {
                            ledger_offset,
                            fee_multiplier_bps,
                            contention_probability_bps,
                            required_fee_stroops,
                        });
                    }
                    CongestionWave {
                        regime,
                        base_fee_stroops,
                        ledgers: entries,
                    }
                },
            )
    })
}

/// Per-unit resource prices for one fee regime, in stroops.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResourceFeeSchedule {
    /// The regime the schedule belongs to.
    pub regime: FeeRegime,
    /// The schedule's fee multiplier, in basis points.
    pub fee_multiplier_bps: u32,
    /// Base fee per transaction, in stroops.
    pub base_fee_stroops: u32,
    /// Fee per ledger entry read, in stroops.
    pub ledger_read_fee_stroops: u32,
    /// Fee per ledger entry written, in stroops.
    pub ledger_write_fee_stroops: u32,
    /// Fee per 10,000 CPU instructions, in stroops.
    pub cpu_insn_fee_stroops_per_10k: u32,
    /// Fee per KiB of contract memory, in stroops.
    pub mem_fee_stroops_per_kb: u32,
    /// Fee per KiB of bandwidth, in stroops.
    pub bandwidth_fee_stroops_per_kb: u32,
}

impl ResourceFeeSchedule {
    /// The schedule's fee multiplier as a `1x` multiple.
    pub fn multiplier(&self) -> f64 {
        self.fee_multiplier_bps as f64 / BPS_DENOMINATOR as f64
    }

    /// Whether every parameter sits inside its realistic stroop ceiling and
    /// the multiplier sits inside the schedule's regime.
    pub fn is_within_bounds(&self) -> bool {
        self.regime.contains_bps(self.fee_multiplier_bps)
            && (MIN_BASE_FEE_STROOPS..=MAX_BASE_FEE_STROOPS).contains(&self.base_fee_stroops)
            && (1..=MAX_LEDGER_READ_FEE_STROOPS).contains(&self.ledger_read_fee_stroops)
            && (1..=MAX_LEDGER_WRITE_FEE_STROOPS).contains(&self.ledger_write_fee_stroops)
            && (1..=MAX_CPU_INSN_FEE_STROOPS_PER_10K).contains(&self.cpu_insn_fee_stroops_per_10k)
            && (1..=MAX_MEM_FEE_STROOPS_PER_KB).contains(&self.mem_fee_stroops_per_kb)
            && (1..=MAX_BANDWIDTH_FEE_STROOPS_PER_KB).contains(&self.bandwidth_fee_stroops_per_kb)
    }

    /// Estimates the total fee for one workload, in stroops.
    ///
    /// CPU instructions and byte counts are ceiling-divided by their billing
    /// unit (10,000 instructions and 1,024 bytes), so a non-zero workload
    /// always pays at least one unit. Every step uses checked arithmetic and
    /// returns `None` if the workload would overflow `u64`, so the estimate
    /// never wraps.
    pub fn estimate_fee_stroops(
        &self,
        cpu_insns: u64,
        mem_bytes: u64,
        ledger_reads: u32,
        ledger_writes: u32,
        bandwidth_bytes: u64,
    ) -> Option<u64> {
        let cpu = cpu_insns
            .div_ceil(10_000)
            .checked_mul(self.cpu_insn_fee_stroops_per_10k as u64)?;
        let mem = mem_bytes
            .div_ceil(1_024)
            .checked_mul(self.mem_fee_stroops_per_kb as u64)?;
        let bandwidth = bandwidth_bytes
            .div_ceil(1_024)
            .checked_mul(self.bandwidth_fee_stroops_per_kb as u64)?;
        let reads = (ledger_reads as u64).checked_mul(self.ledger_read_fee_stroops as u64)?;
        let writes = (ledger_writes as u64).checked_mul(self.ledger_write_fee_stroops as u64)?;
        cpu.checked_add(mem)?
            .checked_add(bandwidth)?
            .checked_add(reads)?
            .checked_add(writes)?
            .checked_add(self.base_fee_stroops as u64)
    }
}

/// Generates a [`ResourceFeeSchedule`] for a random regime.
///
/// Every per-unit fee is the baseline price scaled by the regime's multiplier
/// and capped at its ceiling. Shrinking moves towards the calm regime, the
/// lowest multiplier in the chosen regime, and the lowest base fee.
pub fn resource_fee_schedule() -> impl Strategy<Value = ResourceFeeSchedule> {
    (fee_regime(), MIN_BASE_FEE_STROOPS..=MAX_BASE_FEE_STROOPS).prop_flat_map(
        |(regime, base_fee_stroops)| {
            regime
                .multiplier_bps_range()
                .prop_map(move |fee_multiplier_bps| ResourceFeeSchedule {
                    regime,
                    fee_multiplier_bps,
                    base_fee_stroops,
                    ledger_read_fee_stroops: scaled_fee_stroops(
                        BASELINE_LEDGER_READ_FEE_STROOPS,
                        fee_multiplier_bps,
                        MAX_LEDGER_READ_FEE_STROOPS,
                    ),
                    ledger_write_fee_stroops: scaled_fee_stroops(
                        BASELINE_LEDGER_WRITE_FEE_STROOPS,
                        fee_multiplier_bps,
                        MAX_LEDGER_WRITE_FEE_STROOPS,
                    ),
                    cpu_insn_fee_stroops_per_10k: scaled_fee_stroops(
                        BASELINE_CPU_INSN_FEE_STROOPS_PER_10K,
                        fee_multiplier_bps,
                        MAX_CPU_INSN_FEE_STROOPS_PER_10K,
                    ),
                    mem_fee_stroops_per_kb: scaled_fee_stroops(
                        BASELINE_MEM_FEE_STROOPS_PER_KB,
                        fee_multiplier_bps,
                        MAX_MEM_FEE_STROOPS_PER_KB,
                    ),
                    bandwidth_fee_stroops_per_kb: scaled_fee_stroops(
                        BASELINE_BANDWIDTH_FEE_STROOPS_PER_KB,
                        fee_multiplier_bps,
                        MAX_BANDWIDTH_FEE_STROOPS_PER_KB,
                    ),
                })
        },
    )
}

/// One burst of transactions arriving on a single ledger.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TransactionBatch {
    /// The ledger offset at which the burst arrives.
    pub ledger_offset: u32,
    /// Number of transactions in the burst.
    pub transactions: u32,
    /// Fee multiplier for the burst, in basis points.
    pub fee_multiplier_bps: u32,
    /// Contention probability for the burst, in basis points.
    pub contention_probability_bps: u32,
    /// Fee one transaction in the burst bids, in stroops.
    pub average_fee_stroops: u32,
    /// Total fee the whole burst bids, in stroops.
    pub total_fee_stroops: u64,
}

impl TransactionBatch {
    /// The burst's fee multiplier as a `1x` multiple.
    pub fn fee_multiplier(&self) -> f64 {
        self.fee_multiplier_bps as f64 / BPS_DENOMINATOR as f64
    }

    /// The burst's contention probability as a fraction in `0.0..=1.0`.
    pub fn contention_probability(&self) -> f64 {
        self.contention_probability_bps as f64 / BPS_DENOMINATOR as f64
    }
}

/// A bursty transaction arrival schedule over a run of ledgers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TransactionBatchProfile {
    /// The regime the whole profile belongs to.
    pub regime: FeeRegime,
    /// Base fee the burst fees are computed from, in stroops.
    pub base_fee_stroops: u32,
    /// Bursts ordered by increasing `ledger_offset`.
    pub batches: Vec<TransactionBatch>,
    /// Total transactions across every burst.
    pub total_transactions: u64,
    /// Total fee across every burst, in stroops.
    pub total_fee_stroops: u64,
}

impl TransactionBatchProfile {
    /// Number of bursts in the profile.
    pub fn len(&self) -> usize {
        self.batches.len()
    }

    /// Whether the profile holds no bursts.
    pub fn is_empty(&self) -> bool {
        self.batches.is_empty()
    }

    /// The bursts, ordered by increasing offset.
    pub fn batches(&self) -> &[TransactionBatch] {
        &self.batches
    }

    /// The largest burst in the profile, if any.
    pub fn peak_batch(&self) -> Option<&TransactionBatch> {
        self.batches.iter().max_by_key(|batch| batch.transactions)
    }

    /// Size of the largest burst, in transactions.
    pub fn peak_batch_size(&self) -> u32 {
        self.peak_batch().map_or(0, |batch| batch.transactions)
    }

    /// The highest fee multiplier across every burst, in basis points.
    pub fn peak_fee_multiplier_bps(&self) -> u32 {
        self.batches
            .iter()
            .map(|batch| batch.fee_multiplier_bps)
            .max()
            .unwrap_or(0)
    }

    /// Whether every burst arrives on a strictly later ledger than the last.
    pub fn is_strictly_ordered(&self) -> bool {
        self.batches
            .windows(2)
            .all(|pair| pair[0].ledger_offset < pair[1].ledger_offset)
    }

    /// Whether every burst's fee multiplier sits inside the profile's regime.
    pub fn is_within_regime(&self) -> bool {
        self.batches
            .iter()
            .all(|batch| self.regime.contains_bps(batch.fee_multiplier_bps))
    }

    /// Whether larger bursts always carry a higher or equal fee multiplier.
    pub fn is_correlated(&self) -> bool {
        self.batches.iter().all(|a| {
            self.batches.iter().all(|b| {
                a.transactions >= b.transactions || a.fee_multiplier_bps <= b.fee_multiplier_bps
            })
        })
    }

    /// Whether every burst's total fee equals its transaction count times its
    /// per-transaction fee and adds up to the profile total.
    pub fn fees_are_consistent(&self) -> bool {
        let sum: u64 = self
            .batches
            .iter()
            .map(|batch| batch.total_fee_stroops)
            .sum();
        sum == self.total_fee_stroops
            && self.batches.iter().all(|batch| {
                batch.total_fee_stroops
                    == batch.transactions as u64 * batch.average_fee_stroops as u64
                    && batch.average_fee_stroops <= MAX_INCLUSION_FEE_STROOPS
            })
    }
}

/// Generates a [`TransactionBatchProfile`] of bursty transaction arrivals.
///
/// A profile carries between one and [`MAX_BATCHES`] bursts on strictly
/// increasing ledgers, with quiet gaps of up to [`MAX_BATCH_GAP_LEDGERS`]
/// between them. Each burst size is mapped onto the regime's fee multiplier
/// range, so a larger burst pays a higher multiplier and meets higher
/// contention, while quiet gaps leave the ledger alone.
///
/// Shrinking moves towards the calm regime, one burst of one transaction at
/// ledger zero, the smallest gaps, and the lowest base fee.
pub fn transaction_batch_profile() -> impl Strategy<Value = TransactionBatchProfile> {
    fee_regime().prop_flat_map(|regime| {
        (
            Just(regime),
            MIN_BASE_FEE_STROOPS..=MAX_BASE_FEE_STROOPS,
            1usize..=MAX_BATCHES,
        )
            .prop_flat_map(move |(regime, base_fee_stroops, batch_count)| {
                (
                    Just(regime),
                    Just(base_fee_stroops),
                    prop::collection::vec(1u32..=MAX_BATCH_TRANSACTIONS, batch_count),
                    prop::collection::vec(1u32..=MAX_BATCH_GAP_LEDGERS, batch_count - 1),
                )
                    .prop_map(move |(regime, base_fee_stroops, sizes, gaps)| {
                        let range = regime.multiplier_bps_range();
                        let low = *range.start();
                        let high = *range.end();
                        let mut batches = Vec::with_capacity(sizes.len());
                        let mut ledger_offset = 0u32;
                        let mut total_transactions = 0u64;
                        let mut total_fee_stroops = 0u64;

                        for (index, transactions) in sizes.into_iter().enumerate() {
                            if index > 0 {
                                ledger_offset = ledger_offset.saturating_add(gaps[index - 1]);
                            }
                            let pressure_bps = ((transactions - 1) as u64 * BPS_DENOMINATOR as u64
                                / (MAX_BATCH_TRANSACTIONS - 1) as u64)
                                as u32;
                            let fee_multiplier_bps = if high == low {
                                low
                            } else {
                                low + ((high - low) as u64 * pressure_bps as u64
                                    / BPS_DENOMINATOR as u64)
                                    as u32
                            };
                            let contention_probability_bps =
                                contention_probability_bps(regime, pressure_bps);
                            let average_fee_stroops =
                                inclusion_fee_stroops(base_fee_stroops, fee_multiplier_bps);
                            let total_fee =
                                (transactions as u64).saturating_mul(average_fee_stroops as u64);

                            total_transactions =
                                total_transactions.saturating_add(transactions as u64);
                            total_fee_stroops = total_fee_stroops.saturating_add(total_fee);
                            batches.push(TransactionBatch {
                                ledger_offset,
                                transactions,
                                fee_multiplier_bps,
                                contention_probability_bps,
                                average_fee_stroops,
                                total_fee_stroops: total_fee,
                            });
                        }

                        TransactionBatchProfile {
                            regime,
                            base_fee_stroops,
                            batches,
                            total_transactions,
                            total_fee_stroops,
                        }
                    })
            })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::strategy::ValueTree;
    use proptest::test_runner::TestRunner;

    #[test]
    fn regimes_cover_the_documented_multiplier_bands() {
        assert_eq!(FeeRegime::Calm.multiplier_bps_range(), 10_000..=10_000);
        assert_eq!(FeeRegime::Moderate.multiplier_bps_range(), 20_000..=50_000);
        assert_eq!(FeeRegime::Extreme.multiplier_bps_range(), 100_000..=500_000);

        assert_eq!(FeeRegime::Calm.min_multiplier(), 1.0);
        assert_eq!(FeeRegime::Calm.max_multiplier(), 1.0);
        assert_eq!(FeeRegime::Moderate.min_multiplier(), 2.0);
        assert_eq!(FeeRegime::Moderate.max_multiplier(), 5.0);
        assert_eq!(FeeRegime::Extreme.min_multiplier(), 10.0);
        assert_eq!(FeeRegime::Extreme.max_multiplier(), 50.0);

        for regime in FeeRegime::ALL {
            for bps in regime.multiplier_bps_range() {
                assert!(regime.contains_bps(bps));
                assert!(bps <= MAX_FEE_MULTIPLIER_BPS);
            }
        }
    }

    #[test]
    fn pressure_maps_monotonically_to_multiplier_and_contention() {
        for regime in FeeRegime::ALL {
            let mut previous_multiplier = 0;
            let mut previous_contention = 0;
            for pressure in (0..=BPS_DENOMINATOR).step_by(250) {
                let multiplier = fee_multiplier_bps(regime, pressure);
                let contention = contention_probability_bps(regime, pressure);

                assert!(multiplier >= previous_multiplier);
                assert!(contention >= previous_contention);
                assert!(regime.contains_bps(multiplier));
                assert!(contention <= BPS_DENOMINATOR);
                previous_multiplier = multiplier;
                previous_contention = contention;
            }

            // Pressure past the top of the scale is clamped, not wrapped.
            assert_eq!(
                fee_multiplier_bps(regime, u32::MAX),
                fee_multiplier_bps(regime, BPS_DENOMINATOR)
            );
            assert_eq!(
                contention_probability_bps(regime, u32::MAX),
                contention_probability_bps(regime, BPS_DENOMINATOR)
            );

            // Endpoints land exactly on the regime's bounds.
            assert_eq!(
                fee_multiplier_bps(regime, 0),
                *regime.multiplier_bps_range().start()
            );
            assert_eq!(
                fee_multiplier_bps(regime, BPS_DENOMINATOR),
                *regime.multiplier_bps_range().end()
            );
            assert!(fee_multiplier_bps(regime, 0) >= 1);
            assert!(contention_probability_bps(regime, 0) <= BPS_DENOMINATOR);
        }
    }

    #[test]
    fn inclusion_fees_stay_inside_stroop_ceilings() {
        assert_eq!(inclusion_fee_stroops(100, 10_000), 100);
        assert_eq!(inclusion_fee_stroops(100, 20_000), 200);
        assert_eq!(inclusion_fee_stroops(100, 500_000), 5_000);
        // Point five of a stroop rounds up.
        assert_eq!(inclusion_fee_stroops(1, 15_000), 2);
        // The ceiling holds even for inputs far past any generated regime.
        assert_eq!(
            inclusion_fee_stroops(MAX_BASE_FEE_STROOPS, u32::MAX),
            MAX_INCLUSION_FEE_STROOPS
        );

        for base in [MIN_BASE_FEE_STROOPS, 1_000, MAX_BASE_FEE_STROOPS] {
            for regime in FeeRegime::ALL {
                let fee = inclusion_fee_stroops(base, fee_multiplier_bps(regime, BPS_DENOMINATOR));
                assert!(fee >= base);
                assert!(fee <= MAX_INCLUSION_FEE_STROOPS);
            }
        }
    }

    #[test]
    #[should_panic(expected = "ledgers must be at least 1")]
    fn a_zero_ledger_wave_is_refused() {
        let _ = congestion_wave(0);
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]

        #[test]
        fn congestion_waves_stay_inside_their_regime(
            wave in (1u32..=32).prop_flat_map(congestion_wave),
        ) {
            let ledgers = wave.len() as u32;
            prop_assert!((1..=32).contains(&ledgers));
            prop_assert!(wave.is_within_regime());
            prop_assert!(wave.is_correlated());
            prop_assert_eq!(wave.ledgers()[0].ledger_offset, 0);
            prop_assert_eq!(
                wave.ledgers().last().map(|ledger| ledger.ledger_offset),
                Some(ledgers - 1)
            );
            prop_assert!(wave.peak_fee_multiplier_bps() <= MAX_FEE_MULTIPLIER_BPS);

            for ledger in wave.ledgers() {
                prop_assert!(wave.regime.contains_bps(ledger.fee_multiplier_bps));
                prop_assert!(ledger.required_fee_stroops >= wave.base_fee_stroops);
                prop_assert!(ledger.required_fee_stroops <= MAX_INCLUSION_FEE_STROOPS);
                prop_assert!(ledger.contention_probability_bps <= BPS_DENOMINATOR);

                // f64 accessors are finite and non-negative: no NaN is reachable.
                prop_assert!(ledger.fee_multiplier().is_finite());
                prop_assert!(ledger.contention_probability().is_finite());
                prop_assert!(ledger.fee_multiplier() >= 1.0);
                prop_assert!((0.0..=1.0).contains(&ledger.contention_probability()));
            }
        }

        #[test]
        fn resource_fee_schedules_are_bounded(schedule in resource_fee_schedule()) {
            prop_assert!(schedule.is_within_bounds());
            prop_assert!(schedule.regime.contains_bps(schedule.fee_multiplier_bps));
            prop_assert!(schedule.multiplier() >= 1.0);
            prop_assert!(schedule.multiplier() <= 50.0);
            prop_assert!(schedule.multiplier().is_finite());

            // A representative transaction fits well below the stroop ceiling.
            let typical = schedule
                .estimate_fee_stroops(1_000_000, 65_536, 4, 2, 4_096)
                .expect("a typical workload cannot overflow");
            prop_assert!(typical > 0);
            prop_assert!(typical <= MAX_RESOURCE_FEE_STROOPS);
        }

        #[test]
        fn batch_profiles_are_ordered_correlated_and_consistent(
            profile in transaction_batch_profile(),
        ) {
            prop_assert!((1..=MAX_BATCHES).contains(&profile.len()));
            prop_assert!(profile.is_strictly_ordered());
            prop_assert!(profile.is_within_regime());
            prop_assert!(profile.is_correlated());
            prop_assert!(profile.fees_are_consistent());
            prop_assert_eq!(profile.batches()[0].ledger_offset, 0);
            prop_assert!(profile.total_transactions <= MAX_BATCH_TRANSACTIONS as u64 * MAX_BATCHES as u64);
            prop_assert!(profile.total_fee_stroops <= MAX_RESOURCE_FEE_STROOPS);
            prop_assert!(profile.peak_batch_size() <= MAX_BATCH_TRANSACTIONS);
            prop_assert!(profile.peak_fee_multiplier_bps() <= MAX_FEE_MULTIPLIER_BPS);

            let summed: u64 = profile
                .batches()
                .iter()
                .map(|batch| batch.transactions as u64)
                .sum();
            prop_assert_eq!(summed, profile.total_transactions);

            for batch in profile.batches() {
                prop_assert!(batch.transactions >= 1);
                prop_assert!(batch.average_fee_stroops >= profile.base_fee_stroops);
                prop_assert!(batch.average_fee_stroops <= MAX_INCLUSION_FEE_STROOPS);
                prop_assert!(batch.contention_probability_bps <= BPS_DENOMINATOR);
                prop_assert!(batch.fee_multiplier().is_finite());
                prop_assert!((0.0..=1.0).contains(&batch.contention_probability()));
            }
        }
    }

    #[test]
    fn extreme_workloads_return_none_instead_of_wrapping() {
        let schedule = ResourceFeeSchedule {
            regime: FeeRegime::Extreme,
            fee_multiplier_bps: MAX_FEE_MULTIPLIER_BPS,
            base_fee_stroops: MAX_BASE_FEE_STROOPS,
            ledger_read_fee_stroops: MAX_LEDGER_READ_FEE_STROOPS,
            ledger_write_fee_stroops: MAX_LEDGER_WRITE_FEE_STROOPS,
            cpu_insn_fee_stroops_per_10k: MAX_CPU_INSN_FEE_STROOPS_PER_10K,
            mem_fee_stroops_per_kb: MAX_MEM_FEE_STROOPS_PER_KB,
            bandwidth_fee_stroops_per_kb: MAX_BANDWIDTH_FEE_STROOPS_PER_KB,
        };
        assert!(schedule.is_within_bounds());

        // One maximal CPU workload alone overflows the per-10,000-instruction
        // product, so the estimate reports `None` rather than wrapping.
        assert_eq!(schedule.estimate_fee_stroops(u64::MAX, 0, 0, 0, 0), None);
        // A realistic workload still fits.
        assert!(schedule
            .estimate_fee_stroops(10_000_000, 1_048_576, 16, 8, 65_536)
            .is_some());
    }

    #[test]
    fn generated_samples_cover_all_three_regimes() {
        let mut runner = TestRunner::deterministic();
        let mut seen = [false; 3];
        for _ in 0..96 {
            let regime = fee_regime().new_tree(&mut runner).unwrap().current();
            let index = FeeRegime::ALL
                .iter()
                .position(|candidate| *candidate == regime)
                .unwrap();
            seen[index] = true;
        }
        assert_eq!(seen, [true, true, true]);
    }

    #[test]
    fn a_calm_wave_stays_at_one_times() {
        let mut runner = TestRunner::deterministic();
        for _ in 0..32 {
            let wave = congestion_wave(8).new_tree(&mut runner).unwrap().current();
            if wave.regime == FeeRegime::Calm {
                assert!(wave
                    .ledgers()
                    .iter()
                    .all(|ledger| ledger.fee_multiplier_bps == CALM_MULTIPLIER_BPS));
                assert!(wave.is_correlated());
                return;
            }
        }
        panic!("a calm wave was not generated in 32 samples");
    }
}
