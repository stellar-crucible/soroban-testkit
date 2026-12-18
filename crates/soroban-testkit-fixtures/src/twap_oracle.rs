//! Programmable TWAP and multi-source median price-oracle fixture.
//!
//! DeFi contracts defended against flash-loan price manipulation rely on
//! time-weighted average price (TWAP) windows or multi-feed medians with
//! staleness and deviation circuit breakers. [`TwapOracleFixture`] maintains a
//! bounded ring buffer of timestamped price observations across `1..N` mock
//! feeds and provides helpers for outlier, staleness, and flash-spike injection.

use std::collections::VecDeque;
use std::fmt;

use soroban_sdk::testutils::Ledger as _;
use soroban_sdk::Env;

/// A single timestamped price observation recorded by a mock feed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PriceObservation {
    pub timestamp: u64,
    pub price: i128,
}

/// Summary returned by [`TwapOracleFixture::inject_flash_spike`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FlashSpikeReport {
    pub feed_index: usize,
    pub spike_timestamp: u64,
    pub revert_timestamp: u64,
    pub final_timestamp: u64,
    pub spot_spike_price: i128,
    pub reverted_price: i128,
}

/// Errors returned by [`TwapOracleFixture`] operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TwapOracleError {
    /// Feed index is out of bounds.
    InvalidFeedIndex { index: usize, feed_count: usize },
    /// Observation timestamp moves backwards relative to the feed's latest sample.
    NonMonotonicTimestamp {
        feed_index: usize,
        previous: u64,
        attempted: u64,
    },
    /// No observations exist for the requested feed or window.
    NoObservations,
    /// All feeds are stale relative to the configured `max_staleness_secs`.
    AllFeedsStale { now: u64, max_staleness_secs: u64 },
    /// TWAP window must be greater than zero.
    InvalidWindow { window_secs: u64 },
}

impl fmt::Display for TwapOracleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TwapOracleError::InvalidFeedIndex { index, feed_count } => write!(
                f,
                "oracle feed index {index} out of bounds (fixture has {feed_count} feed(s))"
            ),
            TwapOracleError::NonMonotonicTimestamp {
                feed_index,
                previous,
                attempted,
            } => write!(
                f,
                "non-monotonic timestamp for feed {feed_index}: previous={previous}, attempted={attempted}"
            ),
            TwapOracleError::NoObservations => {
                write!(f, "oracle has no price observations in the requested range")
            }
            TwapOracleError::AllFeedsStale {
                now,
                max_staleness_secs,
            } => write!(
                f,
                "all oracle feeds are stale at timestamp {now} (max_staleness_secs={max_staleness_secs})"
            ),
            TwapOracleError::InvalidWindow { window_secs } => {
                write!(f, "TWAP window must be greater than 0, got {window_secs}")
            }
        }
    }
}

impl std::error::Error for TwapOracleError {}

#[derive(Debug, Clone)]
struct OracleFeed {
    name: String,
    capacity: usize,
    observations: VecDeque<PriceObservation>,
}

impl OracleFeed {
    fn new(name: String, capacity: usize) -> Self {
        let cap = capacity.max(1);
        Self {
            name,
            capacity: cap,
            observations: VecDeque::with_capacity(cap),
        }
    }

    fn push(
        &mut self,
        feed_index: usize,
        timestamp: u64,
        price: i128,
    ) -> Result<(), TwapOracleError> {
        if let Some(last) = self.observations.back() {
            if timestamp < last.timestamp {
                return Err(TwapOracleError::NonMonotonicTimestamp {
                    feed_index,
                    previous: last.timestamp,
                    attempted: timestamp,
                });
            }
            // Replace same-timestamp observation in place.
            if timestamp == last.timestamp {
                if let Some(back) = self.observations.back_mut() {
                    back.price = price;
                }
                return Ok(());
            }
        }
        if self.observations.len() == self.capacity {
            self.observations.pop_front();
        }
        self.observations
            .push_back(PriceObservation { timestamp, price });
        Ok(())
    }

    fn latest(&self) -> Option<PriceObservation> {
        self.observations.back().copied()
    }

    fn is_stale(&self, now: u64, max_staleness_secs: Option<u64>) -> bool {
        let Some(limit) = max_staleness_secs else {
            return false;
        };
        match self.latest() {
            Some(obs) => now.saturating_sub(obs.timestamp) > limit,
            None => true,
        }
    }

    /// Compute the time-weighted average price over `[now - window_secs, now]`.
    fn twap(&self, window_secs: u64, now: u64) -> Result<i128, TwapOracleError> {
        if window_secs == 0 {
            return Err(TwapOracleError::InvalidWindow { window_secs });
        }
        if self.observations.is_empty() {
            return Err(TwapOracleError::NoObservations);
        }

        let window_start = now.saturating_sub(window_secs);
        let mut points: Vec<PriceObservation> = Vec::new();

        // Carry in the latest observation at or before `window_start`, if any.
        let mut carry_in: Option<PriceObservation> = None;
        for &obs in &self.observations {
            if obs.timestamp <= window_start {
                carry_in = Some(obs);
            } else if obs.timestamp <= now {
                points.push(obs);
            }
        }

        let mut timeline: Vec<PriceObservation> = Vec::with_capacity(points.len() + 1);
        if let Some(mut first) = carry_in {
            first.timestamp = window_start;
            timeline.push(first);
        }
        timeline.extend(points);

        if timeline.is_empty() {
            return Err(TwapOracleError::NoObservations);
        }

        let mut weighted_sum: i128 = 0;
        let mut total_duration: u64 = 0;

        for idx in 0..timeline.len() {
            let cur = timeline[idx];
            let next_ts = if idx + 1 < timeline.len() {
                timeline[idx + 1].timestamp
            } else {
                now
            };
            let dt = next_ts.saturating_sub(cur.timestamp);
            if dt > 0 {
                weighted_sum = weighted_sum.saturating_add(cur.price.saturating_mul(dt as i128));
                total_duration = total_duration.saturating_add(dt);
            }
        }

        if total_duration == 0 {
            Ok(timeline.last().unwrap().price)
        } else {
            Ok(weighted_sum / (total_duration as i128))
        }
    }
}

/// Multi-source TWAP and median price-oracle test fixture.
#[derive(Debug, Clone)]
pub struct TwapOracleFixture {
    feeds: Vec<OracleFeed>,
    max_staleness_secs: Option<u64>,
    current_timestamp: u64,
}

impl TwapOracleFixture {
    /// Create a fixture with `feed_count` unnamed feeds (at least 1) and a ring
    /// buffer capacity of `ring_capacity` observations per feed.
    pub fn new(feed_count: usize, ring_capacity: usize) -> Self {
        let count = feed_count.max(1);
        let feeds = (0..count)
            .map(|i| OracleFeed::new(format!("feed_{i}"), ring_capacity))
            .collect();
        Self {
            feeds,
            max_staleness_secs: None,
            current_timestamp: 0,
        }
    }

    /// Create a fixture with explicitly named feeds.
    pub fn with_named_feeds(names: &[&str], ring_capacity: usize) -> Self {
        if names.is_empty() {
            return Self::new(1, ring_capacity);
        }
        let feeds = names
            .iter()
            .map(|name| OracleFeed::new((*name).to_string(), ring_capacity))
            .collect();
        Self {
            feeds,
            max_staleness_secs: None,
            current_timestamp: 0,
        }
    }

    /// Configure the maximum age (in seconds) before a feed is treated as stale.
    pub fn with_max_staleness(mut self, max_staleness_secs: u64) -> Self {
        self.max_staleness_secs = Some(max_staleness_secs);
        self
    }

    /// Number of configured price feeds.
    pub fn feed_count(&self) -> usize {
        self.feeds.len()
    }

    /// Name of feed `feed_index`.
    pub fn feed_name(&self, feed_index: usize) -> Result<&str, TwapOracleError> {
        let feed_count = self.feeds.len();
        self.feeds.get(feed_index).map(|f| f.name.as_str()).ok_or(
            TwapOracleError::InvalidFeedIndex {
                index: feed_index,
                feed_count,
            },
        )
    }

    /// Current logical clock tracked by this fixture.
    pub fn current_timestamp(&self) -> u64 {
        self.current_timestamp
    }

    /// Explicitly update the fixture's logical clock without pushing a price.
    pub fn set_timestamp(&mut self, timestamp: u64) {
        self.current_timestamp = timestamp;
    }

    /// Push a timestamped price observation to `feed_index`.
    pub fn push_price(
        &mut self,
        feed_index: usize,
        timestamp: u64,
        price: i128,
    ) -> Result<(), TwapOracleError> {
        let feed_count = self.feeds.len();
        let feed = self
            .feeds
            .get_mut(feed_index)
            .ok_or(TwapOracleError::InvalidFeedIndex {
                index: feed_index,
                feed_count,
            })?;
        feed.push(feed_index, timestamp, price)?;
        if timestamp > self.current_timestamp {
            self.current_timestamp = timestamp;
        }
        Ok(())
    }

    /// Push the same `(timestamp, price)` observation to every feed.
    pub fn push_price_all(&mut self, timestamp: u64, price: i128) -> Result<(), TwapOracleError> {
        for idx in 0..self.feeds.len() {
            self.push_price(idx, timestamp, price)?;
        }
        Ok(())
    }

    /// Advance `env.ledger().timestamp()` by `delta_secs` and push `price` to `feed_index`.
    pub fn advance_and_push(
        &mut self,
        env: &Env,
        feed_index: usize,
        delta_secs: u64,
        price: i128,
    ) -> Result<u64, TwapOracleError> {
        let next_ts = env.ledger().timestamp().saturating_add(delta_secs);
        env.ledger().set_timestamp(next_ts);
        self.push_price(feed_index, next_ts, price)?;
        Ok(next_ts)
    }

    /// Advance `env.ledger().timestamp()` by `delta_secs` and push `price` to all feeds.
    pub fn advance_and_push_all(
        &mut self,
        env: &Env,
        delta_secs: u64,
        price: i128,
    ) -> Result<u64, TwapOracleError> {
        let next_ts = env.ledger().timestamp().saturating_add(delta_secs);
        env.ledger().set_timestamp(next_ts);
        self.push_price_all(next_ts, price)?;
        Ok(next_ts)
    }

    /// Inject a single-feed outlier observation at `timestamp`.
    pub fn inject_outlier(
        &mut self,
        feed_index: usize,
        timestamp: u64,
        outlier_price: i128,
    ) -> Result<(), TwapOracleError> {
        self.push_price(feed_index, timestamp, outlier_price)
    }

    /// Mark `feed_index` as stale by seeding it at `stale_timestamp` and leaving
    /// its clock behind `current_timestamp`.
    pub fn inject_stale_feed(
        &mut self,
        feed_index: usize,
        stale_timestamp: u64,
        price: i128,
    ) -> Result<(), TwapOracleError> {
        let feed_count = self.feeds.len();
        let feed = self
            .feeds
            .get_mut(feed_index)
            .ok_or(TwapOracleError::InvalidFeedIndex {
                index: feed_index,
                feed_count,
            })?;
        feed.observations.clear();
        feed.observations.push_back(PriceObservation {
            timestamp: stale_timestamp,
            price,
        });
        Ok(())
    }

    /// Inject a flash-spike-then-revert sequence on `feed_index`:
    /// pushes `spike_price` at current ledger time, advances `spike_duration_secs`,
    /// reverts to `revert_price`, and advances `post_revert_secs`.
    pub fn inject_flash_spike(
        &mut self,
        env: &Env,
        feed_index: usize,
        spike_price: i128,
        spike_duration_secs: u64,
        revert_price: i128,
        post_revert_secs: u64,
    ) -> Result<FlashSpikeReport, TwapOracleError> {
        let spike_timestamp = env.ledger().timestamp();
        self.push_price(feed_index, spike_timestamp, spike_price)?;

        let revert_timestamp =
            self.advance_and_push(env, feed_index, spike_duration_secs, revert_price)?;

        let final_timestamp = if post_revert_secs > 0 {
            self.advance_and_push(env, feed_index, post_revert_secs, revert_price)?
        } else {
            revert_timestamp
        };

        Ok(FlashSpikeReport {
            feed_index,
            spike_timestamp,
            revert_timestamp,
            final_timestamp,
            spot_spike_price: spike_price,
            reverted_price: revert_price,
        })
    }

    /// Whether `feed_index` is stale at `now` under the configured staleness bound.
    pub fn is_feed_stale(&self, feed_index: usize, now: u64) -> Result<bool, TwapOracleError> {
        let feed_count = self.feeds.len();
        let feed = self
            .feeds
            .get(feed_index)
            .ok_or(TwapOracleError::InvalidFeedIndex {
                index: feed_index,
                feed_count,
            })?;
        Ok(feed.is_stale(now, self.max_staleness_secs))
    }

    /// Number of non-stale feeds with at least one observation at `now`.
    pub fn active_feed_count(&self, now: u64) -> usize {
        self.feeds
            .iter()
            .filter(|f| f.latest().is_some() && !f.is_stale(now, self.max_staleness_secs))
            .count()
    }

    /// Return the observations currently stored in `feed_index`'s ring buffer.
    pub fn observations(
        &self,
        feed_index: usize,
    ) -> Result<Vec<PriceObservation>, TwapOracleError> {
        let feed_count = self.feeds.len();
        self.feeds
            .get(feed_index)
            .map(|f| f.observations.iter().copied().collect())
            .ok_or(TwapOracleError::InvalidFeedIndex {
                index: feed_index,
                feed_count,
            })
    }

    /// Compute the TWAP of a single feed over `window_secs` ending at `now`.
    pub fn get_feed_twap(
        &self,
        feed_index: usize,
        window_secs: u64,
        now: u64,
    ) -> Result<i128, TwapOracleError> {
        let feed_count = self.feeds.len();
        let feed = self
            .feeds
            .get(feed_index)
            .ok_or(TwapOracleError::InvalidFeedIndex {
                index: feed_index,
                feed_count,
            })?;
        if let Some(limit) = self.max_staleness_secs {
            if feed.is_stale(now, Some(limit)) {
                return Err(TwapOracleError::AllFeedsStale {
                    now,
                    max_staleness_secs: limit,
                });
            }
        }
        feed.twap(window_secs, now)
    }

    /// Compute the aggregate TWAP across all non-stale feeds over `window_secs`
    /// ending at [`Self::current_timestamp`].
    pub fn get_twap(&self, window_secs: u64) -> Result<i128, TwapOracleError> {
        self.get_twap_at(window_secs, self.current_timestamp)
    }

    /// Compute the aggregate TWAP across all non-stale feeds over `window_secs`
    /// ending at `now` (taking the median of active feed TWAPs for outlier resilience).
    pub fn get_twap_at(&self, window_secs: u64, now: u64) -> Result<i128, TwapOracleError> {
        if window_secs == 0 {
            return Err(TwapOracleError::InvalidWindow { window_secs });
        }

        let mut twaps = Vec::new();
        let mut saw_any_observation = false;
        for feed in &self.feeds {
            if feed.latest().is_some() {
                saw_any_observation = true;
            }
            if feed.is_stale(now, self.max_staleness_secs) {
                continue;
            }
            if let Ok(value) = feed.twap(window_secs, now) {
                twaps.push(value);
            }
        }

        if twaps.is_empty() {
            if saw_any_observation {
                if let Some(limit) = self.max_staleness_secs {
                    return Err(TwapOracleError::AllFeedsStale {
                        now,
                        max_staleness_secs: limit,
                    });
                }
            }
            return Err(TwapOracleError::NoObservations);
        }

        Ok(median_of(&mut twaps))
    }

    /// Compute the median latest price across all non-stale feeds at
    /// [`Self::current_timestamp`].
    pub fn get_median(&self) -> Result<i128, TwapOracleError> {
        self.get_median_at(self.current_timestamp)
    }

    /// Compute the median latest price across all non-stale feeds at `now`.
    pub fn get_median_at(&self, now: u64) -> Result<i128, TwapOracleError> {
        let mut prices = Vec::new();
        let mut saw_any_observation = false;
        for feed in &self.feeds {
            if let Some(obs) = feed.latest() {
                saw_any_observation = true;
                if !feed.is_stale(now, self.max_staleness_secs) {
                    prices.push(obs.price);
                }
            }
        }

        if prices.is_empty() {
            if saw_any_observation {
                if let Some(limit) = self.max_staleness_secs {
                    return Err(TwapOracleError::AllFeedsStale {
                        now,
                        max_staleness_secs: limit,
                    });
                }
            }
            return Err(TwapOracleError::NoObservations);
        }

        Ok(median_of(&mut prices))
    }

    /// Assert that the TWAP over `window_secs` dampens a spot `spike_price`
    /// relative to `baseline_price`, keeping deviation within `max_deviation_bps`
    /// (basis points, where 10,000 bps = 100%).
    pub fn assert_twap_dampens_spike(
        &self,
        window_secs: u64,
        baseline_price: i128,
        spike_price: i128,
        max_deviation_bps: u64,
    ) {
        let twap = self
            .get_twap(window_secs)
            .expect("TWAP must be computable when asserting spike dampening");
        let spike_dev = spike_price.abs_diff(baseline_price);
        let twap_dev = twap.abs_diff(baseline_price);
        assert!(
            twap_dev < spike_dev,
            "expected TWAP ({twap}) to dampen spot spike ({spike_price}) relative to baseline ({baseline_price}), but |twap - baseline| ({twap_dev}) >= |spike - baseline| ({spike_dev})"
        );
        let denom = baseline_price.unsigned_abs().max(1);
        let actual_bps = (twap_dev.saturating_mul(10_000)) / denom;
        assert!(
            actual_bps <= max_deviation_bps as u128,
            "TWAP ({twap}) deviated from baseline ({baseline_price}) by {actual_bps} bps, exceeding max allowed {max_deviation_bps} bps (spot spike was {spike_price})"
        );
    }

    /// Assert that [`Self::get_median`] stays within `tolerance_bps` of `expected_median`.
    pub fn assert_median_rejects_outlier(&self, expected_median: i128, tolerance_bps: u64) {
        let median = self
            .get_median()
            .expect("median must be computable when asserting outlier rejection");
        let dev = median.abs_diff(expected_median);
        let denom = expected_median.unsigned_abs().max(1);
        let actual_bps = (dev.saturating_mul(10_000)) / denom;
        assert!(
            actual_bps <= tolerance_bps as u128,
            "median ({median}) deviated from expected ({expected_median}) by {actual_bps} bps, exceeding tolerance {tolerance_bps} bps"
        );
    }
}

fn median_of(values: &mut [i128]) -> i128 {
    values.sort_unstable();
    let len = values.len();
    if len % 2 == 1 {
        values[len / 2]
    } else {
        let a = values[len / 2 - 1];
        let b = values[len / 2];
        // Overflow-safe average of two sorted i128s.
        a + (b - a) / 2
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use soroban_sdk::Env;

    #[test]
    fn twap_math_integrates_time_weighted_prices_accurately() {
        let env = Env::default();
        env.ledger().set_timestamp(1_000);

        let mut oracle = TwapOracleFixture::new(1, 16);
        oracle.push_price(0, 1_000, 100_000_000).unwrap();
        // Hold 100 for 60s, then 200 for 40s -> TWAP over 100s = (100*60 + 200*40)/100 = 140
        oracle.advance_and_push(&env, 0, 60, 200_000_000).unwrap();
        oracle.advance_and_push(&env, 0, 40, 200_000_000).unwrap();

        assert_eq!(oracle.get_twap(100).unwrap(), 140_000_000);
        // Over the last 40s only, price was 200 the entire time.
        assert_eq!(oracle.get_twap(40).unwrap(), 200_000_000);
    }

    #[test]
    fn flash_spike_is_dampened_by_twap_window() {
        let env = Env::default();
        env.ledger().set_timestamp(10_000);

        let mut oracle = TwapOracleFixture::new(1, 32);
        let baseline = 1_000_000i128; // $1.00
        let spike = 10_000_000i128; // $10.00 (10x flash-loan spike)

        oracle.push_price(0, 10_000, baseline).unwrap();
        oracle.advance_and_push(&env, 0, 590, baseline).unwrap();

        // 5-second flash spike then revert for 5 seconds inside a 600s window.
        let report = oracle
            .inject_flash_spike(&env, 0, spike, 5, baseline, 5)
            .unwrap();
        assert_eq!(report.spot_spike_price, spike);
        assert_eq!(report.reverted_price, baseline);

        // Expected TWAP: (1_000_000 * 595 + 10_000_000 * 5) / 600 = 1_075_000 (7.5% vs 900% spot)
        assert_eq!(oracle.get_twap(600).unwrap(), 1_075_000);
        oracle.assert_twap_dampens_spike(600, baseline, spike, 800);
    }

    #[test]
    fn median_rejects_single_feed_outlier_across_multiple_feeds() {
        let mut oracle = TwapOracleFixture::with_named_feeds(&["reflector", "pyth", "band"], 8);
        oracle.push_price(0, 1_000, 100_000).unwrap();
        oracle.push_price(1, 1_000, 100_200).unwrap();
        oracle.inject_outlier(2, 1_000, 99_999_999).unwrap();

        assert_eq!(oracle.get_median().unwrap(), 100_200);
        oracle.assert_median_rejects_outlier(100_000, 50);
    }

    #[test]
    fn staleness_bounds_exclude_stale_feeds_and_trip_circuit_breaker_when_all_stale() {
        let mut oracle = TwapOracleFixture::with_named_feeds(&["feed_a", "feed_b", "feed_c"], 8)
            .with_max_staleness(60);

        oracle.push_price(0, 1_000, 100).unwrap();
        oracle.push_price(1, 1_000, 102).unwrap();
        oracle.inject_stale_feed(2, 800, 999_999).unwrap();

        assert!(oracle.is_feed_stale(2, 1_000).unwrap());
        assert_eq!(oracle.active_feed_count(1_000), 2);
        // Median of active feeds [100, 102] = 101; stale outlier 999_999 is ignored.
        assert_eq!(oracle.get_median().unwrap(), 101);

        // Advance logical clock past max_staleness for all feeds.
        oracle.set_timestamp(1_200);
        assert_eq!(
            oracle.get_median(),
            Err(TwapOracleError::AllFeedsStale {
                now: 1_200,
                max_staleness_secs: 60,
            })
        );
    }

    #[test]
    fn ring_buffer_evicts_oldest_samples_when_capacity_exceeded() {
        let mut oracle = TwapOracleFixture::new(1, 3);
        for i in 1..=5u64 {
            oracle.push_price(0, i * 10, (i * 100) as i128).unwrap();
        }
        let obs = oracle.observations(0).unwrap();
        assert_eq!(obs.len(), 3);
        assert_eq!(obs[0].timestamp, 30);
        assert_eq!(obs[2].timestamp, 50);
    }
}
