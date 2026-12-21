//! Ledger footprint bounds for contract invocations.
//!
//! [`FootprintMatcher`] enforces five independent ceilings around a contract
//! call: read entries, write entries, read bytes, write bytes and the largest
//! single written entry. It supports the preset [`NetworkCeiling`] values and
//! custom per-function caps. On failure it prints an observed-versus-limit
//! table and highlights every breached dimension in one panic.

use std::fmt;
use std::fmt::Write as _;
use std::panic::{self, AssertUnwindSafe};

use soroban_sdk::Env;

/// Preset network footprint limits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetworkCeiling {
    /// Mainnet transaction footprint limits.
    Mainnet,
    /// Testnet transaction footprint limits.
    Testnet,
}

impl NetworkCeiling {
    /// `(max_read_entries, max_write_entries, max_read_bytes, max_write_bytes, max_entry_bytes)`
    pub const fn limits(self) -> (u64, u64, u64, u64, u64) {
        match self {
            NetworkCeiling::Mainnet => (100, 100, 200_000, 200_000, 65_536),
            NetworkCeiling::Testnet => (100, 100, 200_000, 200_000, 65_536),
        }
    }
}

/// Measured footprint of one invocation.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FootprintMeasurement {
    /// Entries read from memory or disk.
    pub read_entries: u64,
    /// Entries written by the invocation.
    pub write_entries: u64,
    /// Bytes read from disk.
    pub read_bytes: u64,
    /// Bytes written by the invocation.
    pub write_bytes: u64,
    /// Largest single written entry in XDR bytes.
    pub max_entry_bytes: u64,
}

/// One breached footprint dimension.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FootprintViolation {
    /// Dimension name, e.g. `max_write_entries`.
    pub dimension: &'static str,
    /// Observed value.
    pub observed: u64,
    /// Configured limit.
    pub limit: u64,
    /// `observed - limit`.
    pub excess: u64,
}

impl fmt::Display for FootprintViolation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}: observed {}, limit {}, excess {}",
            self.dimension, self.observed, self.limit, self.excess
        )
    }
}

/// Dimensions configured on a [`FootprintMatcher`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Limits {
    max_read_entries: Option<u64>,
    max_write_entries: Option<u64>,
    max_read_bytes: Option<u64>,
    max_write_bytes: Option<u64>,
    max_entry_bytes: Option<u64>,
}

/// Matcher enforcing footprint ceilings around a contract call.
#[derive(Clone, Copy)]
pub struct FootprintMatcher<'a> {
    env: &'a Env,
    limits: Limits,
}

impl<'a> FootprintMatcher<'a> {
    /// A matcher with no limits set.
    pub fn new(env: &'a Env) -> Self {
        Self {
            env,
            limits: Limits::default(),
        }
    }

    /// A matcher preset to mainnet limits.
    pub fn mainnet(env: &'a Env) -> Self {
        Self::new(env).preset(NetworkCeiling::Mainnet)
    }

    /// A matcher preset to testnet limits.
    pub fn testnet(env: &'a Env) -> Self {
        Self::new(env).preset(NetworkCeiling::Testnet)
    }

    /// Apply a preset network ceiling.
    pub fn preset(mut self, ceiling: NetworkCeiling) -> Self {
        let (read_entries, write_entries, read_bytes, write_bytes, entry_bytes) = ceiling.limits();
        self.limits = Limits {
            max_read_entries: Some(read_entries),
            max_write_entries: Some(write_entries),
            max_read_bytes: Some(read_bytes),
            max_write_bytes: Some(write_bytes),
            max_entry_bytes: Some(entry_bytes),
        };
        self
    }

    /// Limit the number of entries read.
    pub fn max_read_entries(mut self, limit: u64) -> Self {
        self.limits.max_read_entries = Some(limit);
        self
    }

    /// Limit the number of entries written.
    pub fn max_write_entries(mut self, limit: u64) -> Self {
        self.limits.max_write_entries = Some(limit);
        self
    }

    /// Limit the bytes read.
    pub fn max_read_bytes(mut self, limit: u64) -> Self {
        self.limits.max_read_bytes = Some(limit);
        self
    }

    /// Limit the bytes written.
    pub fn max_write_bytes(mut self, limit: u64) -> Self {
        self.limits.max_write_bytes = Some(limit);
        self
    }

    /// Limit the XDR byte length of any single written entry.
    pub fn max_entry_bytes(mut self, limit: u64) -> Self {
        self.limits.max_entry_bytes = Some(limit);
        self
    }

    /// Measure the closure and return every breached dimension.
    pub fn check<R>(&self, body: impl FnOnce() -> R) -> Vec<FootprintViolation> {
        let measurement = measure_invocation_footprint(self.env, body);
        self.check_measurement(&measurement)
    }

    /// Check a measurement against these limits.
    pub fn check_measurement(&self, m: &FootprintMeasurement) -> Vec<FootprintViolation> {
        let mut violations = Vec::new();
        let mut check = |dimension: &'static str, observed: u64, limit: Option<u64>| {
            if let Some(limit) = limit {
                if observed > limit {
                    violations.push(FootprintViolation {
                        dimension,
                        observed,
                        limit,
                        excess: observed - limit,
                    });
                }
            }
        };
        check(
            "max_read_entries",
            m.read_entries,
            self.limits.max_read_entries,
        );
        check(
            "max_write_entries",
            m.write_entries,
            self.limits.max_write_entries,
        );
        check("max_read_bytes", m.read_bytes, self.limits.max_read_bytes);
        check(
            "max_write_bytes",
            m.write_bytes,
            self.limits.max_write_bytes,
        );
        check(
            "max_entry_bytes",
            m.max_entry_bytes,
            self.limits.max_entry_bytes,
        );
        violations
    }

    /// Run the closure and panic with a table when any limit is breached.
    #[track_caller]
    pub fn assert_within<R>(&self, body: impl FnOnce() -> R) -> R {
        let mut slot = None;
        let measurement = measure_invocation_footprint(self.env, || {
            slot = Some(body());
        });
        let violations = self.check_measurement(&measurement);
        if !violations.is_empty() {
            let breached: Vec<&'static str> = violations.iter().map(|v| v.dimension).collect();
            panic!(
                "{}",
                format_footprint_table(&measurement, &self.limits, &breached)
            );
        }
        slot.expect("closure result was captured")
    }
}

/// Non-panicking footprint check against explicit limits.
pub fn check_footprint_within(
    measurement: &FootprintMeasurement,
    matcher: &FootprintMatcher<'_>,
) -> Vec<FootprintViolation> {
    matcher.check_measurement(measurement)
}

/// Measure the footprint of one invocation of `body`.
pub fn measure_invocation_footprint<R>(
    env: &Env,
    body: impl FnOnce() -> R,
) -> FootprintMeasurement {
    let before = entry_sizes(env);
    let result = panic::catch_unwind(AssertUnwindSafe(body));
    let resources = env
        .host()
        .get_last_invocation_resources()
        .unwrap_or_default();
    let after = entry_sizes(env);

    let mut max_entry = 0u64;
    for (key, size) in &after {
        match before.get(key) {
            Some(previous) if previous == size => {}
            _ => max_entry = max_entry.max(*size),
        }
    }
    for (key, size) in &before {
        if !after.contains_key(key) {
            max_entry = max_entry.max(*size);
        }
    }

    let measurement = FootprintMeasurement {
        read_entries: u64::from(resources.memory_read_entries)
            + u64::from(resources.disk_read_entries),
        write_entries: u64::from(resources.write_entries),
        read_bytes: u64::from(resources.disk_read_bytes),
        write_bytes: u64::from(resources.write_bytes),
        max_entry_bytes: max_entry,
    };
    match result {
        Ok(_) => measurement,
        Err(payload) => panic::resume_unwind(payload),
    }
}

fn entry_sizes(env: &Env) -> std::collections::BTreeMap<String, u64> {
    let mut sizes = std::collections::BTreeMap::new();
    for (key, (entry, _)) in env.to_ledger_snapshot().ledger_entries.iter() {
        sizes.insert(format!("{key:?}"), xdr_len(entry));
    }
    sizes
}

fn xdr_len<T: soroban_sdk::xdr::WriteXdr>(value: &T) -> u64 {
    value
        .to_xdr(soroban_sdk::xdr::Limits::none())
        .map_or(0, |bytes| bytes.len() as u64)
}

fn format_footprint_table(
    m: &FootprintMeasurement,
    limits: &Limits,
    breached: &[&'static str],
) -> String {
    let mut out = String::from("Footprint assertion failed\n");
    let _ = writeln!(
        out,
        "  {:<20} | {:>12} | {:>12} | {:<10}",
        "Dimension", "Observed", "Limit", "Status"
    );
    let _ = writeln!(
        out,
        "  {:-<20}-+-{:-<12}-+-{:-<12}-+-{:-<10}",
        "", "", "", ""
    );
    let rows = [
        ("max_read_entries", m.read_entries, limits.max_read_entries),
        (
            "max_write_entries",
            m.write_entries,
            limits.max_write_entries,
        ),
        ("max_read_bytes", m.read_bytes, limits.max_read_bytes),
        ("max_write_bytes", m.write_bytes, limits.max_write_bytes),
        ("max_entry_bytes", m.max_entry_bytes, limits.max_entry_bytes),
    ];
    for (name, observed, limit) in rows {
        let limit_text = limit.map_or("-".to_string(), |l| l.to_string());
        let status = if breached.contains(&name) {
            "BREACHED"
        } else {
            "ok"
        };
        let _ = writeln!(
            out,
            "  {:<20} | {:>12} | {:>12} | {:<10}",
            name, observed, limit_text, status
        );
    }
    out
}

/// Assert that an invocation stays within footprint limits.
///
/// ```
/// use soroban_testkit_assert::{assert_footprint_within, footprint::FootprintMatcher};
/// # use soroban_sdk::Env;
/// # fn example(env: &Env, call: impl FnOnce()) {
/// let matcher = FootprintMatcher::new(env)
///     .max_write_entries(4)
///     .max_write_bytes(4_096);
/// assert_footprint_within!(env, matcher, {
///     call();
/// });
/// # }
/// ```
#[macro_export]
macro_rules! assert_footprint_within {
    ($env:expr, $matcher:expr, $body:expr) => {{
        $matcher.assert_within(|| $body)
    }};
    ($env:expr, $body:expr) => {{
        let matcher = $crate::footprint::FootprintMatcher::new($env);
        matcher.assert_within(|| $body)
    }};
}

#[cfg(test)]
mod tests {
    use super::*;
    use soroban_sdk::{contract, contractimpl, symbol_short, Env};

    #[contract]
    pub struct Store;

    #[contractimpl]
    impl Store {
        pub fn put(env: Env, a: u32, b: u32) {
            env.storage().persistent().set(&symbol_short!("a"), &a);
            env.storage().persistent().set(&symbol_short!("b"), &b);
        }

        pub fn get(env: Env) -> u32 {
            env.storage()
                .persistent()
                .get(&symbol_short!("a"))
                .unwrap_or(0)
        }
    }

    #[test]
    fn passing_call_is_within_limits() {
        let env = Env::default();
        let contract = env.register(Store, ());
        let matcher = FootprintMatcher::new(&env)
            .max_read_entries(100)
            .max_write_entries(100)
            .max_read_bytes(100_000)
            .max_write_bytes(100_000)
            .max_entry_bytes(100_000);
        let client = StoreClient::new(&env, &contract);
        matcher.assert_within(|| {
            client.put(&1, &2);
        });
    }

    #[test]
    fn single_dimension_breach_is_reported() {
        let env = Env::default();
        let contract = env.register(Store, ());
        let matcher = FootprintMatcher::new(&env).max_write_entries(0);
        let client = StoreClient::new(&env, &contract);
        let violations = matcher.check(|| {
            client.put(&1, &2);
        });
        assert_eq!(violations.len(), 1);
        assert_eq!(violations[0].dimension, "max_write_entries");
        assert!(violations[0].observed > 0);
    }

    #[test]
    fn multiple_breaches_are_reported_together() {
        let env = Env::default();
        let contract = env.register(Store, ());
        let matcher = FootprintMatcher::new(&env)
            .max_write_entries(0)
            .max_write_bytes(0)
            .max_entry_bytes(0);
        let client = StoreClient::new(&env, &contract);
        let violations = matcher.check(|| {
            client.put(&1, &2);
        });
        assert_eq!(violations.len(), 3);
    }

    #[test]
    fn non_panicking_check_returns_structured_violations() {
        let env = Env::default();
        let contract = env.register(Store, ());
        let matcher = FootprintMatcher::new(&env).max_write_entries(0);
        let client = StoreClient::new(&env, &contract);
        let measurement = measure_invocation_footprint(&env, || {
            client.put(&1, &2);
        });
        let violations = check_footprint_within(&measurement, &matcher);
        assert_eq!(violations.len(), 1);
        assert_eq!(violations[0].excess, violations[0].observed);
    }

    #[test]
    fn presets_are_applied() {
        let env = Env::default();
        let mainnet = FootprintMatcher::mainnet(&env);
        let testnet = FootprintMatcher::testnet(&env);
        assert_eq!(mainnet.limits.max_read_entries, Some(100));
        assert_eq!(testnet.limits.max_entry_bytes, Some(65_536));
    }

    #[test]
    #[should_panic(expected = "Footprint assertion failed")]
    fn macro_panics_on_breach() {
        let env = Env::default();
        let contract = env.register(Store, ());
        let matcher = FootprintMatcher::new(&env).max_write_entries(0);
        let client = StoreClient::new(&env, &contract);
        assert_footprint_within!(&env, matcher, {
            client.put(&1, &2);
        });
    }

    #[test]
    fn macro_passes_within_limits() {
        let env = Env::default();
        let contract = env.register(Store, ());
        let matcher = FootprintMatcher::mainnet(&env);
        let client = StoreClient::new(&env, &contract);
        assert_footprint_within!(&env, matcher, {
            client.put(&1, &2);
        });
        assert_eq!(client.get(), 1);
    }
}
