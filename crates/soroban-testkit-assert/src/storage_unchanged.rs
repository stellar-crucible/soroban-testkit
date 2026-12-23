//! Storage immutability assertions across all storage tiers.
//!
//! [`StorageImmutabilityGuard`] snapshots every contract's storage before an
//! expression runs, snapshots again afterwards, and fails with an exact list of
//! added, modified and removed keys when anything changed. Panicking calls are
//! caught while the expression runs so the mutation is still reported.
//!
//! ```
//! use soroban_testkit_assert::assert_storage_unchanged;
//! # use soroban_sdk::{Address, Env};
//! # fn example(env: &Env, client: &dyn Fn(), contract: &Address) {
//! assert_storage_unchanged!(env, {
//!     client();
//! });
//! # let _ = contract;
//! # }
//! ```

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::panic::{self, AssertUnwindSafe};

use soroban_sdk::xdr::{LedgerEntryData, LedgerKey, ScVal};
use soroban_sdk::{Address, Env};

/// One captured storage entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredEntry {
    /// Contract address, as an abbreviated debug string.
    pub contract: String,
    /// Storage tier name: `instance`, `persistent` or `temporary`.
    pub tier: &'static str,
    /// Rendered key.
    pub key: String,
    /// Rendered value.
    pub value: String,
}

impl StoredEntry {
    /// `contract tier key` identity used in diffs.
    fn identity(&self) -> (String, &'static str, String) {
        (self.contract.clone(), self.tier, self.key.clone())
    }
}

/// A single changed storage entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorageMutation {
    /// Kind: `added`, `modified` or `removed`.
    pub kind: &'static str,
    /// Contract address.
    pub contract: String,
    /// Storage tier.
    pub tier: &'static str,
    /// Rendered key.
    pub key: String,
    /// Value before the expression (`None` when added).
    pub before: Option<String>,
    /// Value after the expression (`None` when removed).
    pub after: Option<String>,
}

/// Failure report listing every added, modified and removed key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorageMutationReport {
    /// The expression raised a panic, in addition to mutating storage.
    pub panicked: bool,
    /// Every detected mutation with before and after values.
    pub mutations: Vec<StorageMutation>,
}

impl StorageMutationReport {
    /// Whether any storage entry changed.
    pub fn has_mutations(&self) -> bool {
        !self.mutations.is_empty()
    }

    /// Format the diff table.
    pub fn format_table(&self) -> String {
        let mut out = String::from("Storage changed during an immutable operation\n");
        let _ = writeln!(
            out,
            "{:<10} | {:<6} | {:<24} | {:<20} | {:<20}",
            "Change", "Tier", "Key", "Before", "After"
        );
        for mutation in &self.mutations {
            let _ = writeln!(
                out,
                "{:<10} | {:<6} | {:<24} | {:<20} | {:<20}",
                mutation.kind,
                mutation.tier,
                mutation.key,
                mutation.before.as_deref().unwrap_or("<absent>"),
                mutation.after.as_deref().unwrap_or("<absent>")
            );
        }
        out
    }
}

impl std::fmt::Display for StorageMutationReport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.format_table())
    }
}

/// Captures a before-snapshot and checks storage after an expression.
pub struct StorageImmutabilityGuard<'a> {
    env: &'a Env,
    contracts: Vec<String>,
    allowed_keys: Vec<String>,
    before: BTreeMap<(String, &'static str, String), StoredEntry>,
}

impl<'a> StorageImmutabilityGuard<'a> {
    /// Snapshot all contract storage in `env`.
    pub fn new(env: &'a Env) -> Self {
        Self {
            env,
            contracts: Vec::new(),
            allowed_keys: Vec::new(),
            before: capture(env),
        }
    }

    /// Restrict the check to one contract.
    pub fn only_contract(mut self, contract: &Address) -> Self {
        let sc: soroban_sdk::xdr::ScAddress = contract.into();
        self.contracts.push(format!("{sc:?}"));
        self
    }

    /// Ignore a key in the comparison, for example a nonce.
    pub fn allow_key(mut self, key: impl Into<String>) -> Self {
        self.allowed_keys.push(key.into());
        self
    }

    /// Run `body`, capture storage afterwards and panic when anything changed.
    ///
    /// A panic from `body` is caught so mutations are reported; when storage is
    /// unchanged the original panic is resumed.
    #[track_caller]
    pub fn assert_unchanged<R>(self, body: impl FnOnce() -> R) -> R {
        let result = panic::catch_unwind(AssertUnwindSafe(body));
        let after = capture(self.env);
        let report = self.diff(&after, result.is_err());
        if report.has_mutations() {
            panic!("{}", report.format_table());
        }
        match result {
            Ok(value) => value,
            Err(payload) => panic::resume_unwind(payload),
        }
    }

    /// Run `body`, returning the mutation report without panicking.
    pub fn check<R>(self, body: impl FnOnce() -> R) -> (Option<R>, StorageMutationReport) {
        let result = panic::catch_unwind(AssertUnwindSafe(body));
        let after = capture(self.env);
        let report = self.diff(&after, result.is_err());
        (result.ok(), report)
    }

    fn filtered(
        &self,
        map: &BTreeMap<(String, &'static str, String), StoredEntry>,
    ) -> BTreeMap<(String, &'static str, String), StoredEntry> {
        map.iter()
            .filter(|(_, entry)| {
                let in_scope =
                    self.contracts.is_empty() || self.contracts.contains(&entry.contract);
                let allowed = self
                    .allowed_keys
                    .iter()
                    .any(|k| entry.key == *k || entry.key.contains(k.as_str()));
                in_scope && !allowed
            })
            .map(|(key, entry)| (key.clone(), entry.clone()))
            .collect()
    }

    fn diff(
        &self,
        after: &BTreeMap<(String, &'static str, String), StoredEntry>,
        panicked: bool,
    ) -> StorageMutationReport {
        let before = self.filtered(&self.before);
        let after = self.filtered(after);
        let mut mutations = Vec::new();

        for (identity, entry) in &after {
            match before.get(identity) {
                None => mutations.push(StorageMutation {
                    kind: "added",
                    contract: entry.contract.clone(),
                    tier: entry.tier,
                    key: entry.key.clone(),
                    before: None,
                    after: Some(entry.value.clone()),
                }),
                Some(previous) if previous.value != entry.value => {
                    mutations.push(StorageMutation {
                        kind: "modified",
                        contract: entry.contract.clone(),
                        tier: entry.tier,
                        key: entry.key.clone(),
                        before: Some(previous.value.clone()),
                        after: Some(entry.value.clone()),
                    })
                }
                Some(_) => {}
            }
        }
        for (identity, entry) in &before {
            if !after.contains_key(identity) {
                mutations.push(StorageMutation {
                    kind: "removed",
                    contract: entry.contract.clone(),
                    tier: entry.tier,
                    key: entry.key.clone(),
                    before: Some(entry.value.clone()),
                    after: None,
                });
            }
        }

        StorageMutationReport {
            panicked,
            mutations,
        }
    }
}

fn capture(env: &Env) -> BTreeMap<(String, &'static str, String), StoredEntry> {
    let mut found = BTreeMap::new();
    for (ledger_key, (entry, _live_until)) in env.to_ledger_snapshot().ledger_entries.iter() {
        let LedgerKey::ContractData(lookup) = &**ledger_key else {
            continue;
        };
        let LedgerEntryData::ContractData(stored) = &entry.data else {
            continue;
        };
        let contract = format!("{:?}", lookup.contract);
        if stored.key == ScVal::LedgerKeyContractInstance {
            if let ScVal::ContractInstance(instance) = &stored.val {
                if let Some(storage) = &instance.storage {
                    for item in storage.0.iter() {
                        let key = render(&item.key);
                        let stored_entry = StoredEntry {
                            contract: contract.clone(),
                            tier: "instance",
                            key: key.clone(),
                            value: render(&item.val),
                        };
                        found.insert(stored_entry.identity(), stored_entry);
                    }
                }
            }
        } else {
            let tier = match stored.durability {
                soroban_sdk::xdr::ContractDataDurability::Temporary => "temporary",
                soroban_sdk::xdr::ContractDataDurability::Persistent => "persistent",
            };
            let key = render(&stored.key);
            let stored_entry = StoredEntry {
                contract: contract.clone(),
                tier,
                key: key.clone(),
                value: render(&stored.val),
            };
            found.insert(stored_entry.identity(), stored_entry);
        }
    }
    found
}

fn render(value: &ScVal) -> String {
    match value {
        ScVal::Symbol(symbol) => String::from_utf8_lossy(symbol.0.as_slice()).into_owned(),
        ScVal::String(s) => String::from_utf8_lossy(s.0.as_slice()).into_owned(),
        ScVal::U32(v) => v.to_string(),
        ScVal::I32(v) => v.to_string(),
        ScVal::U64(v) => v.to_string(),
        ScVal::I64(v) => v.to_string(),
        ScVal::U128(v) => format!("{v:?}"),
        ScVal::I128(v) => format!("{v:?}"),
        ScVal::Bool(v) => v.to_string(),
        ScVal::Void => "void".to_string(),
        other => format!("{other:?}"),
    }
}

/// Assert that an expression leaves ledger storage untouched across all tiers.
///
/// ```
/// use soroban_testkit_assert::assert_storage_unchanged;
/// # use soroban_sdk::{Address, Env};
/// # fn example(env: &Env, contract: &Address, view: impl FnOnce()) {
/// assert_storage_unchanged!(env, contract, {
///     view();
/// });
/// # }
/// ```
#[macro_export]
macro_rules! assert_storage_unchanged {
    ($env:expr, $contract:expr, $body:expr) => {{
        let guard =
            $crate::storage_unchanged::StorageImmutabilityGuard::new($env).only_contract($contract);
        guard.assert_unchanged(|| $body)
    }};
    ($env:expr, $body:expr) => {{
        let guard = $crate::storage_unchanged::StorageImmutabilityGuard::new($env);
        guard.assert_unchanged(|| $body)
    }};
}

#[cfg(test)]
mod tests {
    use super::*;
    use soroban_sdk::{contract, contractimpl, symbol_short, Env};

    #[contract]
    pub struct Holder;

    #[contractimpl]
    impl Holder {
        pub fn set(env: Env, value: u32) {
            env.storage().instance().set(&symbol_short!("val"), &value);
        }

        pub fn read(env: Env) -> u32 {
            env.storage()
                .instance()
                .get(&symbol_short!("val"))
                .unwrap_or(0)
        }

        pub fn bump(env: Env) {
            let current: u32 = env
                .storage()
                .instance()
                .get(&symbol_short!("val"))
                .unwrap_or(0);
            env.storage()
                .instance()
                .set(&symbol_short!("val"), &(current + 1));
        }

        pub fn clear(env: Env) {
            env.storage().instance().remove(&symbol_short!("val"));
        }
    }

    #[test]
    fn read_only_view_leaves_storage_unchanged() {
        let env = Env::default();
        let contract = env.register(Holder, ());
        HolderClient::new(&env, &contract).set(&7);
        assert_storage_unchanged!(&env, &contract, {
            assert_eq!(HolderClient::new(&env, &contract).read(), 7);
        });
    }

    #[test]
    fn reverted_try_call_leaves_storage_unchanged() {
        let env = Env::default();
        let contract = env.register(Holder, ());
        HolderClient::new(&env, &contract).set(&7);
        assert_storage_unchanged!(&env, &contract, {
            let _ = HolderClient::new(&env, &contract).try_read();
        });
    }

    #[test]
    fn detects_modified_added_and_removed_keys() {
        let env = Env::default();
        let contract = env.register(Holder, ());
        HolderClient::new(&env, &contract).set(&1);

        let report = StorageImmutabilityGuard::new(&env)
            .only_contract(&contract)
            .check(|| HolderClient::new(&env, &contract).bump())
            .1;
        assert_eq!(report.mutations.len(), 1);
        assert_eq!(report.mutations[0].kind, "modified");
        assert_eq!(report.mutations[0].before.as_deref(), Some("1"));
        assert_eq!(report.mutations[0].after.as_deref(), Some("2"));

        let report = StorageImmutabilityGuard::new(&env)
            .only_contract(&contract)
            .check(|| HolderClient::new(&env, &contract).clear())
            .1;
        assert_eq!(report.mutations[0].kind, "removed");

        let report = StorageImmutabilityGuard::new(&env)
            .only_contract(&contract)
            .check(|| HolderClient::new(&env, &contract).set(&9))
            .1;
        assert_eq!(report.mutations[0].kind, "added");
        assert!(report.format_table().contains("added"));
    }

    #[test]
    fn allowlist_ignores_named_keys() {
        let env = Env::default();
        let contract = env.register(Holder, ());
        HolderClient::new(&env, &contract).set(&1);
        let (_, report) = StorageImmutabilityGuard::new(&env)
            .only_contract(&contract)
            .allow_key("val")
            .check(|| HolderClient::new(&env, &contract).bump());
        assert!(!report.has_mutations());
    }

    #[test]
    #[should_panic(expected = "Storage changed")]
    fn accidental_mutation_panics_with_table() {
        let env = Env::default();
        let contract = env.register(Holder, ());
        HolderClient::new(&env, &contract).set(&1);
        assert_storage_unchanged!(&env, &contract, {
            HolderClient::new(&env, &contract).bump();
        });
    }

    #[test]
    fn panicking_call_with_mutation_is_reported() {
        let env = Env::default();
        let contract = env.register(Holder, ());
        HolderClient::new(&env, &contract).set(&1);
        let (value, report) = StorageImmutabilityGuard::new(&env)
            .only_contract(&contract)
            .check(|| {
                HolderClient::new(&env, &contract).bump();
                panic!("boom");
            });
        assert!(value.is_none());
        assert!(report.panicked);
        assert!(report.has_mutations());
    }
}
