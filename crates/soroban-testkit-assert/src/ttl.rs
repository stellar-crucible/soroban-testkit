//! Storage TTL verification for instance, persistent, and temporary entries.
//!
//! Contracts that forget to `extend_ttl` risk silent state archival. The
//! [`TtlMatcher`] builder, the non-panicking [`check_ttl_extended`] helper, and
//! the [`assert_ttl_extended!`] / [`assert_ttl_at_least!`] macros prove that a
//! TTL extension happened or that an entry still has enough ledgers to live.
//!
//! Failure diagnostics print a table row with the contract, key, tier,
//! before-TTL, after-TTL, and the expected threshold.

use std::fmt;

use soroban_sdk::{Address, Env, IntoVal, Val};
use soroban_testkit_core::ttl::{TtlInspector, TtlStatus};

pub use soroban_testkit_core::storage::StorageTier;

/// Why a TTL assertion failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TtlFailureKind {
    /// The entry is missing, expired, or archived.
    MissingOrExpired,
    /// The entry's live-until ledger is below the required threshold.
    LiveUntilTooLow,
    /// The entry's remaining TTL is below the required threshold.
    TtlTooLow,
    /// The entry was not extended by the required delta.
    InsufficientDelta,
}

/// Structured failure returned by [`check_ttl_extended`] and [`TtlMatcher::check`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TtlAssertionFailure {
    /// Contract that owns the entry.
    pub contract: String,
    /// Rendered key (or `instance`).
    pub key: String,
    /// Storage tier inspected.
    pub tier: StorageTier,
    /// Remaining TTL before the operation, when a baseline was supplied.
    pub before_ttl: Option<u32>,
    /// Remaining TTL after the operation, or `None` when missing/expired.
    pub after_ttl: Option<u32>,
    /// Expected threshold in human-readable form.
    pub expected: String,
    /// The specific failure reason.
    pub kind: TtlFailureKind,
    /// Extra detail included after the table row.
    pub detail: String,
}

impl fmt::Display for TtlAssertionFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let before = self
            .before_ttl
            .map(|ttl| ttl.to_string())
            .unwrap_or_else(|| "n/a".to_string());
        let after = self
            .after_ttl
            .map(|ttl| ttl.to_string())
            .unwrap_or_else(|| "missing".to_string());
        writeln!(f, "TTL assertion failed:")?;
        writeln!(
            f,
            "  contract                                        key          tier        before-ttl  after-ttl   expected"
        )?;
        writeln!(
            f,
            "  {:<47} {:<12} {:<11} {:<11} {:<11} {}",
            self.contract,
            self.key,
            self.tier.as_str(),
            before,
            after,
            self.expected
        )?;
        write!(f, "  {}", self.detail)
    }
}

impl std::error::Error for TtlAssertionFailure {}

/// Snapshot of one entry's TTL, captured before an operation.
#[derive(Debug, Clone)]
pub struct TtlSnapshot {
    pub contract: Address,
    pub tier: StorageTier,
    pub key_label: String,
    key_val: Option<Val>,
    pub live_until_ledger: u32,
    pub current_ledger: u32,
}

impl PartialEq for TtlSnapshot {
    fn eq(&self, other: &Self) -> bool {
        self.contract == other.contract
            && self.tier == other.tier
            && self.key_label == other.key_label
            && self.live_until_ledger == other.live_until_ledger
            && self.current_ledger == other.current_ledger
    }
}

impl Eq for TtlSnapshot {}

impl TtlSnapshot {
    /// Remaining TTL (ledgers until expiration) at capture time.
    pub fn ttl(&self) -> u32 {
        self.live_until_ledger.saturating_sub(self.current_ledger)
    }
}

#[derive(Clone)]
enum TtlTarget {
    Instance,
    Key {
        tier: StorageTier,
        val: Val,
        label: String,
    },
}

impl fmt::Debug for TtlTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TtlTarget::Instance => write!(f, "instance"),
            TtlTarget::Key { tier, label, .. } => write!(f, "{}:{}", tier.as_str(), label),
        }
    }
}

/// Builder checking TTL thresholds and extensions for one storage entry.
pub struct TtlMatcher<'a> {
    env: &'a Env,
    contract: &'a Address,
    target: TtlTarget,
    min_live_until: Option<u32>,
    min_ttl: Option<u32>,
    min_delta: Option<u32>,
    baseline: Option<TtlSnapshot>,
}

impl<'a> fmt::Debug for TtlMatcher<'a> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TtlMatcher")
            .field("contract", &self.contract)
            .field("target", &self.target)
            .field("min_live_until", &self.min_live_until)
            .field("min_ttl", &self.min_ttl)
            .field("min_delta", &self.min_delta)
            .finish()
    }
}

impl<'a> TtlMatcher<'a> {
    /// Create a matcher for the contract instance TTL.
    pub fn new(env: &'a Env, contract: &'a Address) -> Self {
        Self {
            env,
            contract,
            target: TtlTarget::Instance,
            min_live_until: None,
            min_ttl: None,
            min_delta: None,
            baseline: None,
        }
    }

    /// Target the contract instance entry.
    pub fn instance(mut self) -> Self {
        self.target = TtlTarget::Instance;
        self
    }

    fn keyed(mut self, tier: StorageTier, key: impl IntoVal<Env, Val>) -> Self {
        let val = key.into_val(self.env);
        let label = format!("{val:?}");
        self.target = TtlTarget::Key { tier, val, label };
        self
    }

    /// Target a persistent storage entry with `key`.
    pub fn persistent(self, key: impl IntoVal<Env, Val>) -> Self {
        self.keyed(StorageTier::Persistent, key)
    }

    /// Target a temporary storage entry with `key`.
    pub fn temporary(self, key: impl IntoVal<Env, Val>) -> Self {
        self.keyed(StorageTier::Temporary, key)
    }

    /// Target a keyed entry in an explicit tier.
    pub fn keyed_in(self, tier: StorageTier, key: impl IntoVal<Env, Val>) -> Self {
        self.keyed(tier, key)
    }

    /// Require `live_until_ledger >= ledger`.
    pub fn min_live_until(mut self, ledger: u32) -> Self {
        self.min_live_until = Some(ledger);
        self
    }

    /// Require at least `ledgers` of remaining TTL.
    pub fn min_ttl(mut self, ledgers: u32) -> Self {
        self.min_ttl = Some(ledgers);
        self
    }

    /// Require the TTL to have grown by at least `delta` ledgers since the
    /// captured baseline.
    pub fn min_delta(mut self, delta: u32) -> Self {
        self.min_delta = Some(delta);
        self
    }

    /// Use an explicit prior snapshot as the extension baseline.
    pub fn baseline(mut self, before: &TtlSnapshot) -> Self {
        self.baseline = Some(before.clone());
        self
    }

    /// Capture the current TTL of the configured target.
    ///
    /// # Panics
    /// Panics when the entry is missing.
    pub fn snapshot(&self) -> TtlSnapshot {
        let inspector = self.inspect().unwrap_or_else(|| {
            panic!(
                "TtlMatcher: contract {:?} holds no live entry for {:?}",
                self.contract, self.target
            )
        });
        TtlSnapshot {
            contract: inspector.contract,
            tier: inspector.tier,
            key_label: self.key_label(),
            key_val: self.target_val(),
            live_until_ledger: inspector.live_until_ledger,
            current_ledger: inspector.current_ledger,
        }
    }

    fn inspect(&self) -> Option<TtlInspector> {
        match &self.target {
            TtlTarget::Instance => {
                let inspector = TtlInspector::instance(self.env, self.contract);
                Some(inspector)
            }
            TtlTarget::Key { tier, val, .. } => {
                TtlInspector::try_in_tier(self.env, self.contract, val, *tier)
            }
        }
    }

    fn target_val(&self) -> Option<Val> {
        match &self.target {
            TtlTarget::Instance => None,
            TtlTarget::Key { val, .. } => Some(*val),
        }
    }

    fn key_label(&self) -> String {
        match &self.target {
            TtlTarget::Instance => "instance".to_string(),
            TtlTarget::Key { label, .. } => label.clone(),
        }
    }

    fn tier(&self) -> StorageTier {
        match &self.target {
            TtlTarget::Instance => StorageTier::Instance,
            TtlTarget::Key { tier, .. } => *tier,
        }
    }

    fn failure(
        &self,
        kind: TtlFailureKind,
        before_ttl: Option<u32>,
        after_ttl: Option<u32>,
        expected: impl Into<String>,
        detail: impl Into<String>,
    ) -> TtlAssertionFailure {
        TtlAssertionFailure {
            contract: format!("{:?}", self.contract),
            key: self.key_label(),
            tier: self.tier(),
            before_ttl,
            after_ttl,
            expected: expected.into(),
            kind,
            detail: detail.into(),
        }
    }

    /// Non-panicking check of every configured threshold.
    pub fn check(&self) -> Result<(), TtlAssertionFailure> {
        let Some(indicator) = self.inspect() else {
            return Err(self.failure(
                TtlFailureKind::MissingOrExpired,
                self.baseline.as_ref().map(TtlSnapshot::ttl),
                None,
                "entry must exist",
                "entry is missing from storage",
            ));
        };

        let before_ttl = self.baseline.as_ref().map(TtlSnapshot::ttl);
        let after_ttl = Some(indicator.ttl());

        if indicator.status() != TtlStatus::Live {
            return Err(self.failure(
                TtlFailureKind::MissingOrExpired,
                before_ttl,
                after_ttl,
                "entry must be live",
                format!(
                    "entry is {} at ledger {} (live until {})",
                    indicator.status(),
                    indicator.current_ledger,
                    indicator.live_until_ledger
                ),
            ));
        }

        if let Some(ledger) = self.min_live_until {
            if indicator.live_until_ledger < ledger {
                return Err(self.failure(
                    TtlFailureKind::LiveUntilTooLow,
                    before_ttl,
                    after_ttl,
                    format!("live_until >= {ledger}"),
                    format!(
                        "live_until is {} at ledger {}, below {ledger}",
                        indicator.live_until_ledger, indicator.current_ledger
                    ),
                ));
            }
        }

        if let Some(ledgers) = self.min_ttl {
            if indicator.ttl() < ledgers {
                return Err(self.failure(
                    TtlFailureKind::TtlTooLow,
                    before_ttl,
                    after_ttl,
                    format!("ttl >= {ledgers}"),
                    format!(
                        "remaining TTL is {} ledgers at ledger {} (live until {})",
                        indicator.ttl(),
                        indicator.current_ledger,
                        indicator.live_until_ledger
                    ),
                ));
            }
        }

        if let Some(delta) = self.min_delta {
            let Some(before) = &self.baseline else {
                return Err(self.failure(
                    TtlFailureKind::InsufficientDelta,
                    None,
                    after_ttl,
                    format!("extended by >= {delta} ledgers"),
                    "min_delta requires a baseline snapshot; call capture() or use assert_ttl_extended!",
                ));
            };
            let extended_by = indicator
                .live_until_ledger
                .saturating_sub(before.live_until_ledger);
            if extended_by < delta {
                return Err(self.failure(
                    TtlFailureKind::InsufficientDelta,
                    before_ttl,
                    after_ttl,
                    format!("extended by >= {delta} ledgers"),
                    format!(
                        "live_until moved from {} to {} (+{extended_by} ledgers)",
                        before.live_until_ledger, indicator.live_until_ledger
                    ),
                ));
            }
        }

        Ok(())
    }

    /// Panic with the diagnostic table when any threshold fails.
    #[track_caller]
    pub fn assert(&self) {
        if let Err(failure) = self.check() {
            panic!("{failure}");
        }
    }

    /// Panic unless the entry was extended by at least `delta` ledgers since
    /// `before`.
    #[track_caller]
    pub fn assert_extended(&self, before: &TtlSnapshot, delta: u32) {
        if let Err(failure) = check_ttl_extended(self.env, self.contract, before, delta) {
            panic!("{failure}");
        }
    }
}

fn failure_for_snapshot(
    before: &TtlSnapshot,
    after: Option<&TtlInspector>,
    expected: String,
    kind: TtlFailureKind,
    detail: String,
) -> TtlAssertionFailure {
    TtlAssertionFailure {
        contract: format!("{:?}", before.contract),
        key: before.key_label.clone(),
        tier: before.tier,
        before_ttl: Some(before.ttl()),
        after_ttl: after.map(TtlInspector::ttl),
        expected,
        kind,
        detail,
    }
}

/// Non-panicking check that `before`'s entry was extended by at least
/// `min_delta` ledgers, or is live when `min_delta` is zero.
pub fn check_ttl_extended(
    env: &Env,
    contract: &Address,
    before: &TtlSnapshot,
    min_delta: u32,
) -> Result<(), TtlAssertionFailure> {
    let expected = if min_delta == 0 {
        "entry must be live".to_string()
    } else {
        format!("extended by >= {min_delta} ledgers")
    };

    let inspector = match before.tier {
        StorageTier::Instance => Some(TtlInspector::instance(env, contract)),
        StorageTier::Persistent => before.key_val.and_then(|val| {
            TtlInspector::try_in_tier(env, contract, &val, StorageTier::Persistent)
        }),
        StorageTier::Temporary => before
            .key_val
            .and_then(|val| TtlInspector::try_in_tier(env, contract, &val, StorageTier::Temporary)),
    };

    let Some(inspector) = inspector else {
        return Err(failure_for_snapshot(
            before,
            None,
            expected,
            TtlFailureKind::MissingOrExpired,
            "entry is missing after the operation".to_string(),
        ));
    };

    if inspector.status() != TtlStatus::Live {
        return Err(failure_for_snapshot(
            before,
            Some(&inspector),
            expected,
            TtlFailureKind::MissingOrExpired,
            format!(
                "entry is {} at ledger {} (live until {})",
                inspector.status(),
                inspector.current_ledger,
                inspector.live_until_ledger
            ),
        ));
    }

    let extended_by = inspector
        .live_until_ledger
        .saturating_sub(before.live_until_ledger);
    if extended_by < min_delta {
        return Err(failure_for_snapshot(
            before,
            Some(&inspector),
            expected,
            TtlFailureKind::InsufficientDelta,
            format!(
                "live_until moved from {} to {} (+{extended_by} ledgers)",
                before.live_until_ledger, inspector.live_until_ledger
            ),
        ));
    }

    Ok(())
}

/// Assert that an entry's TTL is at least a minimum number of ledgers or a
/// minimum live-until ledger.
///
/// Targets: `instance` (default), `persistent(key)`, or `temporary(key)`.
///
/// ```rust,ignore
/// assert_ttl_at_least!(env, contract, min_ttl: 100);
/// assert_ttl_at_least!(env, contract, persistent("balance"), min_ttl: 100);
/// assert_ttl_at_least!(env, contract, temporary("nonce"), min_live_until: 500);
/// ```
#[macro_export]
macro_rules! assert_ttl_at_least {
    // Instance default with min_ttl.
    ($env:expr, $contract:expr, min_ttl: $min:expr $(,)?) => {{
        $crate::ttl::TtlMatcher::new(&$env, &$contract)
            .instance()
            .min_ttl($min)
            .assert()
    }};
    // Instance default with min_live_until.
    ($env:expr, $contract:expr, min_live_until: $min:expr $(,)?) => {{
        $crate::ttl::TtlMatcher::new(&$env, &$contract)
            .instance()
            .min_live_until($min)
            .assert()
    }};
    // Explicit instance target.
    ($env:expr, $contract:expr, instance, min_ttl: $min:expr $(,)?) => {{
        $crate::ttl::TtlMatcher::new(&$env, &$contract)
            .instance()
            .min_ttl($min)
            .assert()
    }};
    ($env:expr, $contract:expr, instance, min_live_until: $min:expr $(,)?) => {{
        $crate::ttl::TtlMatcher::new(&$env, &$contract)
            .instance()
            .min_live_until($min)
            .assert()
    }};
    // Persistent key target.
    ($env:expr, $contract:expr, persistent($key:expr), min_ttl: $min:expr $(,)?) => {{
        $crate::ttl::TtlMatcher::new(&$env, &$contract)
            .persistent($key)
            .min_ttl($min)
            .assert()
    }};
    ($env:expr, $contract:expr, persistent($key:expr), min_live_until: $min:expr $(,)?) => {{
        $crate::ttl::TtlMatcher::new(&$env, &$contract)
            .persistent($key)
            .min_live_until($min)
            .assert()
    }};
    // Temporary key target.
    ($env:expr, $contract:expr, temporary($key:expr), min_ttl: $min:expr $(,)?) => {{
        $crate::ttl::TtlMatcher::new(&$env, &$contract)
            .temporary($key)
            .min_ttl($min)
            .assert()
    }};
    ($env:expr, $contract:expr, temporary($key:expr), min_live_until: $min:expr $(,)?) => {{
        $crate::ttl::TtlMatcher::new(&$env, &$contract)
            .temporary($key)
            .min_live_until($min)
            .assert()
    }};
}

/// Assert that an entry's TTL grew by at least `min_delta` ledgers since the
/// snapshot `before` was captured.
///
/// ```rust,ignore
/// let before = TtlMatcher::new(&env, &contract)
///     .persistent("balance")
///     .snapshot();
/// client.bump(&100);
/// assert_ttl_extended!(before, env, contract, min_delta: 100);
/// ```
#[macro_export]
macro_rules! assert_ttl_extended {
    ($before:expr, $env:expr, $contract:expr, min_delta: $delta:expr $(,)?) => {{
        if let Err(__failure) = $crate::ttl::check_ttl_extended(&$env, &$contract, &$before, $delta)
        {
            panic!("{__failure}");
        }
    }};
    ($env:expr, $contract:expr, instance, min_delta: $delta:expr, $call:block) => {{
        let __matcher = $crate::ttl::TtlMatcher::new(&$env, &$contract).instance();
        let __before = __matcher.snapshot();
        $call;
        __matcher.assert_extended(&__before, $delta);
    }};
    ($env:expr, $contract:expr, persistent($key:expr), min_delta: $delta:expr, $call:block) => {{
        let __matcher = $crate::ttl::TtlMatcher::new(&$env, &$contract).persistent($key);
        let __before = __matcher.snapshot();
        $call;
        __matcher.assert_extended(&__before, $delta);
    }};
    ($env:expr, $contract:expr, temporary($key:expr), min_delta: $delta:expr, $call:block) => {{
        let __matcher = $crate::ttl::TtlMatcher::new(&$env, &$contract).temporary($key);
        let __before = __matcher.snapshot();
        $call;
        __matcher.assert_extended(&__before, $delta);
    }};
}

#[cfg(test)]
mod tests {
    use super::*;
    use soroban_sdk::{contract, contractimpl, symbol_short, testutils::Ledger as _, Env};

    #[contract]
    pub struct TtlVault;

    #[contractimpl]
    impl TtlVault {
        pub fn seed(env: Env) {
            env.storage().instance().set(&symbol_short!("admin"), &1u32);
            env.storage()
                .persistent()
                .set(&symbol_short!("bal"), &100u32);
            env.storage()
                .temporary()
                .set(&symbol_short!("nonce"), &7u32);
        }

        pub fn bump_instance(env: Env) {
            env.storage().instance().extend_ttl(100, 2_000);
        }

        pub fn bump_persistent(env: Env) {
            env.storage()
                .persistent()
                .extend_ttl(&symbol_short!("bal"), 100, 2_000);
        }

        pub fn bump_temporary(env: Env) {
            env.storage()
                .temporary()
                .extend_ttl(&symbol_short!("nonce"), 100, 2_000);
        }

        pub fn noop(_env: Env) {}
    }

    fn setup() -> (Env, Address) {
        let env = Env::default();
        env.ledger().with_mut(|l| {
            l.min_persistent_entry_ttl = 10;
            l.min_temp_entry_ttl = 10;
            l.max_entry_ttl = 5_000;
        });
        let contract = env.register(TtlVault, ());
        TtlVaultClient::new(&env, &contract).seed();
        (env, contract)
    }

    #[test]
    fn at_least_passes_for_instance_persistent_and_temporary() {
        let (env, contract) = setup();
        assert_ttl_at_least!(&env, &contract, instance, min_ttl: 1);
        assert_ttl_at_least!(&env, &contract, persistent(symbol_short!("bal")), min_ttl: 1);
        assert_ttl_at_least!(&env, &contract, temporary(symbol_short!("nonce")), min_ttl: 1);
        assert_ttl_at_least!(&env, &contract, instance, min_live_until: 1);
    }

    #[test]
    #[should_panic(expected = "TTL assertion failed")]
    fn at_least_panics_when_ttl_is_insufficient() {
        let (env, contract) = setup();
        assert_ttl_at_least!(&env, &contract, persistent(symbol_short!("bal")), min_ttl: 1_000_000);
    }

    #[test]
    fn check_ttl_extended_passes_after_multiple_bumps() {
        let (env, contract) = setup();
        let before = TtlMatcher::new(&env, &contract)
            .persistent(symbol_short!("bal"))
            .snapshot();
        TtlVaultClient::new(&env, &contract).bump_persistent();
        check_ttl_extended(&env, &contract, &before, 500).unwrap();
        assert_ttl_extended!(before, &env, &contract, min_delta: 500);
    }

    #[test]
    fn check_ttl_extended_reports_insufficient_bump() {
        let (env, contract) = setup();
        let before = TtlMatcher::new(&env, &contract).instance().snapshot();
        TtlVaultClient::new(&env, &contract).noop();
        let failure = check_ttl_extended(&env, &contract, &before, 100).unwrap_err();
        assert_eq!(failure.kind, TtlFailureKind::InsufficientDelta);
        assert!(failure.to_string().contains("extended by >= 100 ledgers"));
        assert!(failure.to_string().contains("before-ttl"));
    }

    #[test]
    fn missing_key_reports_failure() {
        let (env, contract) = setup();
        let failure = TtlMatcher::new(&env, &contract)
            .persistent(symbol_short!("missing"))
            .min_ttl(10)
            .check()
            .unwrap_err();
        assert_eq!(failure.kind, TtlFailureKind::MissingOrExpired);
        assert!(failure.to_string().contains("missing"));
    }

    #[test]
    #[should_panic(expected = "extended by >= 100")]
    fn macro_panics_on_insufficient_bump() {
        let (env, contract) = setup();
        let before = TtlMatcher::new(&env, &contract)
            .temporary(symbol_short!("nonce"))
            .snapshot();
        TtlVaultClient::new(&env, &contract).noop();
        assert_ttl_extended!(before, &env, &contract, min_delta: 100);
    }

    #[test]
    fn expired_instance_is_reported_as_missing_or_expired() {
        let (env, contract) = setup();
        let before = TtlMatcher::new(&env, &contract).instance().snapshot();
        let ttl = before.ttl();
        env.ledger().with_mut(|l| {
            l.sequence_number = l.sequence_number.saturating_add(ttl + 1);
        });
        let failure = check_ttl_extended(&env, &contract, &before, 0).unwrap_err();
        assert_eq!(failure.kind, TtlFailureKind::MissingOrExpired);
    }
}
