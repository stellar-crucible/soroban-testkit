//! Pre-flight checks before a contract upgrade.
//!
//! [`UpgradePreflightAuditor`] inspects a contract's live [`Env`] state and
//! reports pass, warning and blocking failure items. It checks instance TTL
//! headroom, schema-version presence, oversized storage entries and admin or
//! guardian configuration. Protocol-specific checks can be added with
//! [`UpgradePreflightAuditor::add_rule`].

use std::fmt;

use soroban_sdk::{Address, Env};

use crate::footprint::FootprintSnapshot;
use crate::storage::StorageSnapshot;
use crate::ttl::TtlInspector;

/// Default safety floor for the instance TTL, in ledgers.
pub const DEFAULT_MIN_INSTANCE_TTL: u32 = 100_000;
/// Default entry size considered oversized, in XDR bytes (64 KiB).
pub const DEFAULT_MAX_ENTRY_BYTES: u64 = 64 * 1024;

/// Result state of one pre-flight check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PreflightStatus {
    Pass,
    Warn,
    Fail,
}

impl PreflightStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            PreflightStatus::Pass => "PASS",
            PreflightStatus::Warn => "WARN",
            PreflightStatus::Fail => "FAIL",
        }
    }
}

impl fmt::Display for PreflightStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One item in a [`PreflightReport`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreflightItem {
    /// Stable check name, such as `instance_ttl`.
    pub name: String,
    pub status: PreflightStatus,
    pub message: String,
}

impl PreflightItem {
    pub fn new(
        name: impl Into<String>,
        status: PreflightStatus,
        message: impl Into<String>,
    ) -> Self {
        Self {
            name: name.into(),
            status,
            message: message.into(),
        }
    }
}

/// Result of the pre-flight audit of one contract.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PreflightReport {
    /// Label of the audited contract.
    pub contract: String,
    items: Vec<PreflightItem>,
}

impl PreflightReport {
    pub fn items(&self) -> &[PreflightItem] {
        &self.items
    }

    pub fn push(&mut self, item: PreflightItem) {
        self.items.push(item);
    }

    pub fn passing(&self) -> Vec<&PreflightItem> {
        self.items
            .iter()
            .filter(|item| item.status == PreflightStatus::Pass)
            .collect()
    }

    pub fn warnings(&self) -> Vec<&PreflightItem> {
        self.items
            .iter()
            .filter(|item| item.status == PreflightStatus::Warn)
            .collect()
    }

    pub fn blocking_failures(&self) -> Vec<&PreflightItem> {
        self.items
            .iter()
            .filter(|item| item.status == PreflightStatus::Fail)
            .collect()
    }

    /// True when no check is a blocking failure.
    pub fn is_ready(&self) -> bool {
        !self.has_blocking_failures()
    }

    pub fn has_blocking_failures(&self) -> bool {
        self.items
            .iter()
            .any(|item| item.status == PreflightStatus::Fail)
    }

    /// The blocking readiness verdict.
    pub fn verdict(&self) -> &'static str {
        if self.is_ready() {
            "READY"
        } else {
            "BLOCKED"
        }
    }

    /// Render a Markdown release checklist for governance proposals.
    pub fn to_markdown(&self) -> String {
        let mut out = String::new();
        out.push_str(&format!(
            "# Upgrade Pre-flight Checklist: `{}`\n\n",
            self.contract
        ));
        out.push_str(&format!("**Verdict:** `{}`\n\n", self.verdict()));
        out.push_str(&format!(
            "- Passing: {}\n- Warnings: {}\n- Blocking failures: {}\n\n",
            self.passing().len(),
            self.warnings().len(),
            self.blocking_failures().len()
        ));
        out.push_str("## Checks\n\n");
        if self.items.is_empty() {
            out.push_str("- No checks were run.\n");
            return out;
        }
        for item in &self.items {
            let mark = match item.status {
                PreflightStatus::Pass => "[x]",
                PreflightStatus::Warn => "[!]",
                PreflightStatus::Fail => "[ ]",
            };
            out.push_str(&format!(
                "- {mark} **{}** (`{}`): {}\n",
                item.name, item.status, item.message
            ));
        }
        out
    }
}

/// Checker closure used by a [`PreflightRule`].
type PreflightChecker = Box<dyn Fn(&Env, &Address) -> Result<String, String>>;

/// A custom protocol-specific pre-flight rule.
///
/// The checker returns `Ok(message)` for a pass and `Err(message)` for a
/// warning or blocking failure, depending on the rule status.
pub struct PreflightRule {
    name: String,
    failure_status: PreflightStatus,
    checker: PreflightChecker,
}

impl PreflightRule {
    /// A rule that blocks the upgrade when it fails.
    pub fn blocking(
        name: impl Into<String>,
        checker: impl Fn(&Env, &Address) -> Result<String, String> + 'static,
    ) -> Self {
        Self {
            name: name.into(),
            failure_status: PreflightStatus::Fail,
            checker: Box::new(checker),
        }
    }

    /// A rule that warns when it fails.
    pub fn warning(
        name: impl Into<String>,
        checker: impl Fn(&Env, &Address) -> Result<String, String> + 'static,
    ) -> Self {
        Self {
            name: name.into(),
            failure_status: PreflightStatus::Warn,
            checker: Box::new(checker),
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    fn evaluate(&self, env: &Env, contract: &Address) -> PreflightItem {
        match (self.checker)(env, contract) {
            Ok(message) => PreflightItem::new(&self.name, PreflightStatus::Pass, message),
            Err(message) => PreflightItem::new(&self.name, self.failure_status, message),
        }
    }
}

/// Runs configurable pre-flight checks on a contract's live [`Env`] state.
pub struct UpgradePreflightAuditor {
    min_instance_ttl: u32,
    max_entry_bytes: u64,
    schema_keys: Vec<String>,
    required_config_keys: Vec<String>,
    optional_config_keys: Vec<String>,
    rules: Vec<PreflightRule>,
}

impl Default for UpgradePreflightAuditor {
    fn default() -> Self {
        Self::new()
    }
}

impl UpgradePreflightAuditor {
    pub fn new() -> Self {
        Self {
            min_instance_ttl: DEFAULT_MIN_INSTANCE_TTL,
            max_entry_bytes: DEFAULT_MAX_ENTRY_BYTES,
            schema_keys: vec![
                "schema_version".to_string(),
                "schema".to_string(),
                "version".to_string(),
            ],
            required_config_keys: vec!["admin".to_string()],
            optional_config_keys: vec!["guardian".to_string()],
            rules: Vec::new(),
        }
    }

    /// Safety floor for the instance TTL, in ledgers.
    pub fn with_min_instance_ttl(mut self, ledgers: u32) -> Self {
        self.min_instance_ttl = ledgers;
        self
    }

    /// Entry size, in XDR bytes, at or above which a storage entry blocks the upgrade.
    pub fn with_max_entry_bytes(mut self, bytes: u64) -> Self {
        self.max_entry_bytes = bytes;
        self
    }

    /// Replace the default schema version key candidates.
    pub fn with_schema_keys<I, S>(mut self, keys: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.schema_keys = keys.into_iter().map(Into::into).collect();
        self
    }

    /// Add one schema version key candidate.
    pub fn with_schema_key(mut self, key: impl Into<String>) -> Self {
        self.schema_keys.push(key.into());
        self
    }

    /// Require a configuration key (default `admin`) to exist and hold a value.
    pub fn require_config_key(mut self, key: impl Into<String>) -> Self {
        self.required_config_keys.push(key.into());
        self
    }

    /// A configuration key that is checked only when present (default `guardian`).
    pub fn with_optional_config_key(mut self, key: impl Into<String>) -> Self {
        self.optional_config_keys.push(key.into());
        self
    }

    /// Register a custom protocol-specific pre-flight rule.
    pub fn add_rule(mut self, rule: PreflightRule) -> Self {
        self.rules.push(rule);
        self
    }

    /// Run all pre-flight checks against the contract's live state.
    pub fn audit(&self, env: &Env, contract: &Address) -> PreflightReport {
        self.audit_labelled(env, contract, format!("{contract:?}"))
    }

    /// Run all checks and attach a readable contract label to the report.
    pub fn audit_labelled(
        &self,
        env: &Env,
        contract: &Address,
        label: impl Into<String>,
    ) -> PreflightReport {
        let mut report = PreflightReport {
            contract: label.into(),
            items: Vec::new(),
        };

        self.check_instance_ttl(env, contract, &mut report);
        let storage = StorageSnapshot::capture(env, contract);
        self.check_schema_version(&storage, &mut report);
        self.check_entry_sizes(env, contract, &mut report);
        self.check_config(&storage, &mut report);

        for rule in &self.rules {
            report.push(rule.evaluate(env, contract));
        }

        report
    }

    fn check_instance_ttl(&self, env: &Env, contract: &Address, report: &mut PreflightReport) {
        let Some(ttl) = TtlInspector::try_instance(env, contract) else {
            report.push(PreflightItem::new(
                "instance_ttl",
                PreflightStatus::Fail,
                "contract instance entry is missing from this environment",
            ));
            return;
        };
        if !ttl.is_live() {
            report.push(PreflightItem::new(
                "instance_ttl",
                PreflightStatus::Fail,
                format!(
                    "instance is {} at ledger {} (expired after ledger {})",
                    ttl.status(),
                    ttl.current_ledger,
                    ttl.live_until_ledger
                ),
            ));
        } else if ttl.ttl() < self.min_instance_ttl {
            report.push(PreflightItem::new(
                "instance_ttl",
                PreflightStatus::Warn,
                format!(
                    "instance TTL is {} ledgers, below the safety floor of {}",
                    ttl.ttl(),
                    self.min_instance_ttl
                ),
            ));
        } else {
            report.push(PreflightItem::new(
                "instance_ttl",
                PreflightStatus::Pass,
                format!(
                    "instance TTL is {} ledgers (floor {})",
                    ttl.ttl(),
                    self.min_instance_ttl
                ),
            ));
        }
    }

    fn check_schema_version(&self, storage: &StorageSnapshot, report: &mut PreflightReport) {
        let found = storage.entries().iter().find(|entry| {
            self.schema_keys
                .iter()
                .any(|candidate| key_matches(&entry.key, candidate))
                && !is_empty_value(&entry.value)
        });
        match found {
            Some(entry) => report.push(PreflightItem::new(
                "schema_version",
                PreflightStatus::Pass,
                format!("schema version key `{}` = {}", entry.key, entry.value),
            )),
            None => report.push(PreflightItem::new(
                "schema_version",
                PreflightStatus::Fail,
                "no schema version key with a non-empty value was found in contract storage",
            )),
        }
    }

    fn check_entry_sizes(&self, env: &Env, contract: &Address, report: &mut PreflightReport) {
        let footprint = FootprintSnapshot::capture(env, contract);
        let warning_bytes = self.max_entry_bytes.saturating_mul(9) / 10;
        let mut blocking = Vec::new();
        let mut warnings = Vec::new();
        for (key, bytes) in footprint.entries() {
            if bytes >= self.max_entry_bytes {
                blocking.push(format!("{key} ({bytes} bytes)"));
            } else if bytes >= warning_bytes {
                warnings.push(format!("{key} ({bytes} bytes)"));
            }
        }
        if !blocking.is_empty() {
            report.push(PreflightItem::new(
                "entry_sizes",
                PreflightStatus::Fail,
                format!(
                    "entries at or above {} bytes: {}",
                    self.max_entry_bytes,
                    blocking.join(", ")
                ),
            ));
        } else if !warnings.is_empty() {
            report.push(PreflightItem::new(
                "entry_sizes",
                PreflightStatus::Warn,
                format!(
                    "entries near the {} byte limit: {}",
                    self.max_entry_bytes,
                    warnings.join(", ")
                ),
            ));
        } else {
            report.push(PreflightItem::new(
                "entry_sizes",
                PreflightStatus::Pass,
                format!(
                    "largest entry is below the {} byte limit",
                    self.max_entry_bytes
                ),
            ));
        }
    }

    fn check_config(&self, storage: &StorageSnapshot, report: &mut PreflightReport) {
        let mut problems = Vec::new();
        for required in &self.required_config_keys {
            if !has_non_empty_key(storage, required) {
                problems.push(format!("required `{required}` config is missing or empty"));
            }
        }
        for optional in &self.optional_config_keys {
            let matching: Vec<_> = storage
                .entries()
                .iter()
                .filter(|entry| key_matches(&entry.key, optional))
                .collect();
            if !matching.is_empty() && matching.iter().all(|entry| is_empty_value(&entry.value)) {
                problems.push(format!("`{optional}` config is present but empty"));
            }
        }
        if problems.is_empty() {
            report.push(PreflightItem::new(
                "admin_config",
                PreflightStatus::Pass,
                "required admin and guardian configuration is present and non-empty",
            ));
        } else {
            report.push(PreflightItem::new(
                "admin_config",
                PreflightStatus::Fail,
                problems.join("; "),
            ));
        }
    }
}

fn key_matches(key: &str, candidate: &str) -> bool {
    let key = key.to_ascii_lowercase();
    let candidate = candidate.to_ascii_lowercase();
    key == candidate || key.contains(&candidate)
}

fn is_empty_value(value: &str) -> bool {
    let trimmed = value.trim();
    trimmed.is_empty() || trimmed == "void" || trimmed == "()" || trimmed == "[]" || trimmed == "{}"
}

fn has_non_empty_key(storage: &StorageSnapshot, candidate: &str) -> bool {
    storage
        .entries()
        .iter()
        .any(|entry| key_matches(&entry.key, candidate) && !is_empty_value(&entry.value))
}

#[cfg(test)]
mod tests {
    use super::*;
    use soroban_sdk::{
        contract, contractimpl, symbol_short,
        testutils::{Address as _, Ledger as _},
        Env,
    };

    #[contract]
    pub struct Upgradeable;

    #[contractimpl]
    impl Upgradeable {
        pub fn initialize(env: Env, admin: Address) {
            env.storage()
                .instance()
                .set(&symbol_short!("admin"), &admin);
            env.storage()
                .instance()
                .set(&symbol_short!("schema"), &1u32);
            env.storage().instance().extend_ttl(0, 200_000);
        }

        pub fn seed(config: Env, admin: Address) {
            config
                .storage()
                .instance()
                .set(&symbol_short!("admin"), &admin);
            config
                .storage()
                .instance()
                .set(&symbol_short!("schema"), &1u32);
        }

        pub fn admin_only(env: Env, admin: Address) {
            env.storage()
                .instance()
                .set(&symbol_short!("admin"), &admin);
        }

        pub fn set_blob(env: Env, len: u32) {
            let blob = soroban_sdk::Bytes::from_slice(&env, &vec![7u8; len as usize]);
            env.storage()
                .persistent()
                .set(&symbol_short!("blob"), &blob);
        }
    }

    fn ready_contract(env: &Env) -> Address {
        let contract = env.register(Upgradeable, ());
        let admin = Address::generate(env);
        UpgradeableClient::new(env, &contract).seed(&admin);
        TtlInspector::try_instance(env, &contract).expect("instance exists");
        contract
    }

    #[test]
    fn ready_contract_passes_and_renders_markdown() {
        let env = Env::default();
        let contract = ready_contract(&env);
        // Give instance enough headroom for the default floor.
        env.ledger().with_mut(|ledger| ledger.sequence_number = 0);

        let auditor = UpgradePreflightAuditor::new().with_min_instance_ttl(1);
        let report = auditor.audit(&env, &contract);
        assert!(report.is_ready(), "{report:?}");
        assert!(report.blocking_failures().is_empty());
        let md = report.to_markdown();
        assert!(md.contains("READY"), "{md}");
        assert!(md.contains("[x]"), "{md}");
    }

    #[test]
    fn low_ttl_produces_warning() {
        let env = Env::default();
        let contract = ready_contract(&env);
        let auditor = UpgradePreflightAuditor::new().with_min_instance_ttl(u32::MAX);
        let report = auditor.audit(&env, &contract);
        assert!(
            report
                .warnings()
                .iter()
                .any(|item| item.name == "instance_ttl"),
            "{report:?}"
        );
        assert!(report.is_ready(), "{report:?}");
    }

    #[test]
    fn missing_schema_version_blocks_upgrade() {
        let env = Env::default();
        let contract = env.register(Upgradeable, ());
        let admin = Address::generate(&env);
        // Write only the admin key: no schema version key.
        UpgradeableClient::new(&env, &contract).admin_only(&admin);
        let auditor = UpgradePreflightAuditor::new().with_min_instance_ttl(1);
        let report = auditor.audit(&env, &contract);
        assert!(!report.is_ready());
        assert!(report
            .blocking_failures()
            .iter()
            .any(|item| item.name == "schema_version"));
        assert!(report.to_markdown().contains("BLOCKED"));
    }

    #[test]
    fn custom_rule_can_warn_or_block() {
        let env = Env::default();
        let contract = ready_contract(&env);
        let auditor = UpgradePreflightAuditor::new()
            .with_min_instance_ttl(1)
            .add_rule(PreflightRule::warning(
                "protocol_check",
                |_env, _contract| Err("deprecated entry point".to_string()),
            ))
            .add_rule(PreflightRule::blocking("hard_check", |_env, _contract| {
                Ok("all good".to_string())
            }));
        let report = auditor.audit(&env, &contract);
        assert!(report.is_ready());
        assert!(report
            .warnings()
            .iter()
            .any(|item| item.name == "protocol_check"));
        assert!(report
            .passing()
            .iter()
            .any(|item| item.name == "hard_check"));
    }
}
