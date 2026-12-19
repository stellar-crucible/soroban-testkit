//! Storage namespace and orphan-key assertions.
//!
//! Modular contracts partition keys by enum variant or namespace tuple. A key
//! written without its namespace, or an entity key left behind after account
//! closure, is a silent bug. [`StorageNamespaceMatcher`] checks every live key
//! across instance, persistent, and temporary tiers against allowed prefixes.
//!
//! [`assert_storage_keys_match_prefix!`] and [`assert_no_orphan_keys!`] are the
//! macro forms; [`check_storage_keys_match_prefix`] and
//! [`check_no_orphan_keys`] return structured failures instead of panicking.
//! Failure tables show each offending key with its tier and XDR debug
//! rendering.

use std::collections::BTreeMap;
use std::fmt;

use soroban_sdk::xdr::{ContractDataDurability, LedgerEntryData, LedgerKey, ScVal};
use soroban_sdk::{Address, Env, TryFromVal};

use soroban_testkit_core::storage::{StorageEntry, StorageSnapshot};

pub use soroban_testkit_core::storage::StorageTier;

/// One offending storage key in a namespace failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamespaceViolationEntry {
    pub tier: StorageTier,
    pub key: String,
    /// Debug rendering of the key's raw `ScVal` as XDR stores it.
    pub key_xdr_debug: String,
    pub value: String,
}

/// Structured failure returned by the namespace checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorageNamespaceFailure {
    /// Contract inspected, rendered as debug text.
    pub contract: String,
    /// Human-readable reason for the failure.
    pub reason: String,
    /// Offending entries.
    pub offending: Vec<NamespaceViolationEntry>,
}

impl fmt::Display for StorageNamespaceFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "Storage namespace assertion failed: {}", self.reason)?;
        writeln!(f, "  contract: {}", self.contract)?;
        writeln!(
            f,
            "  {:<11} {:<28} {:<48} value",
            "tier", "key", "key xdr debug"
        )?;
        for entry in &self.offending {
            writeln!(
                f,
                "  {:<11} {:<28} {:<48} {}",
                entry.tier.as_str(),
                entry.key,
                entry.key_xdr_debug,
                entry.value
            )?;
        }
        Ok(())
    }
}

impl std::error::Error for StorageNamespaceFailure {}

/// Matcher validating that every live storage key in a contract matches an
/// allowed namespace prefix.
#[derive(Clone)]
pub struct StorageNamespaceMatcher<'a> {
    env: &'a Env,
    contract: &'a Address,
    allowed_prefixes: Vec<String>,
    tiers: Option<Vec<StorageTier>>,
}

impl fmt::Debug for StorageNamespaceMatcher<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StorageNamespaceMatcher")
            .field("contract", &self.contract)
            .field("allowed_prefixes", &self.allowed_prefixes)
            .field("tiers", &self.tiers)
            .finish()
    }
}

impl<'a> StorageNamespaceMatcher<'a> {
    pub fn new(env: &'a Env, contract: &'a Address) -> Self {
        Self {
            env,
            contract,
            allowed_prefixes: Vec::new(),
            tiers: None,
        }
    }

    /// Allow keys under `prefix` (enum variant name, symbol, or namespace).
    pub fn allow_prefix(mut self, prefix: impl Into<String>) -> Self {
        self.allowed_prefixes.push(prefix.into());
        self
    }

    /// Alias for [`Self::allow_prefix`], for enum-variant namespaces.
    pub fn allow_variant(self, variant: impl Into<String>) -> Self {
        self.allow_prefix(variant)
    }

    /// Allow every prefix in an iterator.
    pub fn allow_prefixes<I, S>(mut self, prefixes: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        for prefix in prefixes {
            self.allowed_prefixes.push(prefix.into());
        }
        self
    }

    /// Inspect only one storage tier. Without this, all tiers are checked.
    pub fn tier(mut self, tier: StorageTier) -> Self {
        self.tiers = Some(vec![tier]);
        self
    }

    /// Inspect only the named tiers.
    pub fn tiers<I>(mut self, tiers: I) -> Self
    where
        I: IntoIterator<Item = StorageTier>,
    {
        self.tiers = Some(tiers.into_iter().collect());
        self
    }

    fn in_scope(&self, entry: &StorageEntry) -> bool {
        match &self.tiers {
            Some(tiers) => tiers.contains(&entry.tier),
            None => true,
        }
    }

    /// Return every key that does not match any allowed prefix.
    pub fn offenders(&self) -> Vec<StorageEntry> {
        let snapshot = StorageSnapshot::capture(self.env, self.contract);
        snapshot
            .entries()
            .iter()
            .filter(|entry| self.in_scope(entry))
            .filter(|entry| {
                !self
                    .allowed_prefixes
                    .iter()
                    .any(|prefix| key_matches_prefix(&entry.key, prefix))
            })
            .cloned()
            .collect()
    }

    /// Non-panicking check: `Ok(())` when every key in scope is namespaced.
    pub fn check(&self) -> Result<(), StorageNamespaceFailure> {
        let offenders = self.offenders();
        if offenders.is_empty() {
            return Ok(());
        }
        Err(self.failure(
            format!(
                "{} key(s) do not match any allowed prefix {:?}",
                offenders.len(),
                self.allowed_prefixes
            ),
            &offenders,
        ))
    }

    /// Panic with the offending key table when any key is unnamespaced.
    #[track_caller]
    pub fn assert_matches(&self) {
        if let Err(failure) = self.check() {
            panic!("{failure}");
        }
    }

    fn failure(&self, reason: String, entries: &[StorageEntry]) -> StorageNamespaceFailure {
        let raw = raw_key_debug_map(self.env, self.contract);
        let offending = entries
            .iter()
            .map(|entry| NamespaceViolationEntry {
                tier: entry.tier,
                key: entry.key.clone(),
                key_xdr_debug: raw
                    .get(&(entry.tier, entry.key.clone()))
                    .cloned()
                    .unwrap_or_else(|| format!("{:?}", entry.key)),
                value: entry.value.clone(),
            })
            .collect();
        StorageNamespaceFailure {
            contract: format!("{:?}", self.contract),
            reason,
            offending,
        }
    }
}

/// Non-panicking check that all live keys look into allowed prefixes.
pub fn check_storage_keys_match_prefix(
    env: &Env,
    contract: &Address,
    prefixes: &[&str],
) -> Result<(), StorageNamespaceFailure> {
    let matcher =
        StorageNamespaceMatcher::new(env, contract).allow_prefixes(prefixes.iter().copied());
    matcher.check()
}

/// Non-panicking check that no live key references `entity_id` in any tier.
pub fn check_no_orphan_keys(
    env: &Env,
    contract: &Address,
    entity_id: &str,
) -> Result<(), StorageNamespaceFailure> {
    check_no_orphan_keys_in(env, contract, entity_id, None)
}

/// Non-panicking orphan check restricted to one tier.
pub fn check_no_orphan_keys_in(
    env: &Env,
    contract: &Address,
    entity_id: &str,
    tier: Option<StorageTier>,
) -> Result<(), StorageNamespaceFailure> {
    let snapshot = StorageSnapshot::capture(env, contract);
    let orphans: Vec<StorageEntry> = snapshot
        .entries()
        .iter()
        .filter(|entry| tier.is_none_or(|wanted| entry.tier == wanted))
        .filter(|entry| key_references_entity(&entry.key, entity_id))
        .cloned()
        .collect();
    if orphans.is_empty() {
        return Ok(());
    }
    let detail = match tier {
        Some(tier) => format!(
            "{} orphaned key(s) still reference closed entity {:?} in the {} tier",
            orphans.len(),
            entity_id,
            tier.as_str()
        ),
        None => format!(
            "{} orphaned key(s) still reference closed entity {:?}",
            orphans.len(),
            entity_id
        ),
    };
    let raw = raw_key_debug_map(env, contract);
    let offending = orphans
        .iter()
        .map(|entry| NamespaceViolationEntry {
            tier: entry.tier,
            key: entry.key.clone(),
            key_xdr_debug: raw
                .get(&(entry.tier, entry.key.clone()))
                .cloned()
                .unwrap_or_else(|| format!("{:?}", entry.key)),
            value: entry.value.clone(),
        })
        .collect();
    Err(StorageNamespaceFailure {
        contract: format!("{:?}", contract),
        reason: detail,
        offending,
    })
}

/// Assert that every live storage key matches one of the allowed prefixes.
///
/// ```rust,ignore
/// assert_storage_keys_match_prefix!(env, contract, ["user", "vault", "order"]);
/// assert_storage_keys_match_prefix!(env, contract, ["user"], StorageTier::Persistent);
/// ```
#[macro_export]
macro_rules! assert_storage_keys_match_prefix {
    ($env:expr, $contract:expr, $prefixes:expr $(, $tier:expr)? $(,)?) => {{
        #[allow(unused_mut)]
        let mut __matcher = $crate::storage_namespace::StorageNamespaceMatcher::new(&$env, &$contract)
            .allow_prefixes($prefixes);
        $( __matcher = __matcher.tier($tier); )?
        __matcher.assert_matches()
    }};
}

/// Assert that after cleanup no live key references the closed entity ID.
///
/// ```rust,ignore
/// assert_no_orphan_keys!(env, contract, "42");
/// assert_no_orphan_keys!(env, contract, "42", StorageTier::Persistent);
/// ```
#[macro_export]
macro_rules! assert_no_orphan_keys {
    ($env:expr, $contract:expr, $entity:expr $(,)?) => {{
        if let Err(__failure) =
            $crate::storage_namespace::check_no_orphan_keys(&$env, &$contract, $entity)
        {
            panic!("{__failure}");
        }
    }};
    ($env:expr, $contract:expr, $entity:expr, $tier:expr $(,)?) => {{
        if let Err(__failure) = $crate::storage_namespace::check_no_orphan_keys_in(
            &$env,
            &$contract,
            $entity,
            Some($tier),
        ) {
            panic!("{__failure}");
        }
    }};
}

fn is_boundary(c: char) -> bool {
    !c.is_ascii_alphanumeric() && c != '_' && c != '-'
}

fn key_matches_prefix(key: &str, prefix: &str) -> bool {
    if prefix.is_empty() {
        return true;
    }
    let trimmed = key.trim_start_matches(['[', '{', '(']);
    let Some(rest) = trimmed.strip_prefix(prefix) else {
        return false;
    };
    rest.is_empty()
        || rest
            .chars()
            .next()
            .is_some_and(|c| !c.is_ascii_alphanumeric() && c != '_')
}

fn key_references_entity(key: &str, entity_id: &str) -> bool {
    if entity_id.is_empty() {
        return false;
    }
    if key == entity_id {
        return true;
    }
    key.match_indices(entity_id).any(|(start, _)| {
        let before = key[..start].chars().next_back();
        let after = key[start + entity_id.len()..].chars().next();
        let before_ok = before.is_none_or(is_boundary);
        let after_ok = after.is_none_or(is_boundary);
        // Entity IDs that start/end with punctuation (e.g. address debug) need
        // no alphanumeric boundary on that side.
        let first = entity_id.chars().next().unwrap_or(' ');
        let last = entity_id.chars().next_back().unwrap_or(' ');
        let left = before_ok || !first.is_ascii_alphanumeric();
        let right = after_ok || !last.is_ascii_alphanumeric();
        left && right
    })
}

fn raw_key_debug_map(env: &Env, contract: &Address) -> BTreeMap<(StorageTier, String), String> {
    let mut map = BTreeMap::new();
    let Some(sc_address) = ScVal::try_from_val(env, &contract.to_val())
        .ok()
        .and_then(|value| match value {
            ScVal::Address(address) => Some(address),
            _ => None,
        })
    else {
        return map;
    };
    let wanted = match &sc_address {
        soroban_sdk::xdr::ScAddress::Contract(id) => id.0 .0,
        _ => return map,
    };

    for (key, (entry, _)) in env.to_ledger_snapshot().ledger_entries.iter() {
        let LedgerKey::ContractData(lookup) = &**key else {
            continue;
        };
        let matches_contract = match &lookup.contract {
            soroban_sdk::xdr::ScAddress::Contract(id) => id.0 .0 == wanted,
            _ => false,
        };
        if !matches_contract {
            continue;
        }
        let LedgerEntryData::ContractData(stored) = &entry.data else {
            continue;
        };
        match &stored.key {
            ScVal::LedgerKeyContractInstance => {
                let ScVal::ContractInstance(instance) = &stored.val else {
                    continue;
                };
                let Some(storage) = &instance.storage else {
                    continue;
                };
                for item in storage.0.iter() {
                    map.insert(
                        (StorageTier::Instance, render_key(&item.key)),
                        format!("{:?}", item.key),
                    );
                }
            }
            stored_key => {
                let tier = match stored.durability {
                    ContractDataDurability::Temporary => StorageTier::Temporary,
                    ContractDataDurability::Persistent => StorageTier::Persistent,
                };
                map.insert((tier, render_key(stored_key)), format!("{stored_key:?}"));
            }
        }
    }
    map
}

// Mirrors the core storage renderer so raw keys line up with StorageEntry keys.
fn render_key(value: &ScVal) -> String {
    match value {
        ScVal::LedgerKeyContractInstance => "instance".to_string(),
        ScVal::Void => "void".to_string(),
        ScVal::Bool(true) => "true".to_string(),
        ScVal::Bool(false) => "false".to_string(),
        ScVal::Symbol(symbol) => String::from_utf8_lossy(symbol.as_slice()).into_owned(),
        ScVal::U32(number) => number.to_string(),
        ScVal::I32(number) => number.to_string(),
        ScVal::U64(number) => number.to_string(),
        ScVal::I64(number) => number.to_string(),
        ScVal::Timepoint(point) => point.0.to_string(),
        ScVal::Duration(duration) => duration.0.to_string(),
        ScVal::Vec(Some(items)) => format!(
            "[{}]",
            items.iter().map(render_key).collect::<Vec<_>>().join(", ")
        ),
        ScVal::Map(Some(entries)) => format!(
            "{{{}}}",
            entries
                .iter()
                .map(|entry| format!("{}: {}", render_key(&entry.key), render_key(&entry.val)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        other => format!("{other:?}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use soroban_sdk::{contract, contractimpl, symbol_short, Env, Symbol};

    #[contract]
    pub struct Namespaced;

    #[contractimpl]
    impl Namespaced {
        pub fn seed_clean(env: Env) {
            env.storage().instance().set(&symbol_short!("admin"), &1u32);
            env.storage()
                .persistent()
                .set(&(symbol_short!("user"), 1u32), &10u32);
            env.storage()
                .temporary()
                .set(&(symbol_short!("vault"), 1u32), &20u32);
        }

        pub fn write_stray(env: Env) {
            env.storage()
                .persistent()
                .set(&Symbol::new(&env, "stray"), &99u32);
        }

        pub fn write_entity(env: Env, id: u32) {
            let key = (symbol_short!("order"), id);
            env.storage().persistent().set(&key, &id);
        }

        pub fn close_entity(env: Env, id: u32) {
            let key = (symbol_short!("order"), id);
            env.storage().persistent().remove(&key);
        }
    }

    fn setup() -> (Env, Address) {
        let env = Env::default();
        let contract = env.register(Namespaced, ());
        NamespacedClient::new(&env, &contract).seed_clean();
        (env, contract)
    }

    #[test]
    fn clean_namespace_passes() {
        let (env, contract) = setup();
        assert_storage_keys_match_prefix!(&env, &contract, ["admin", "user", "vault"]);
        assert_storage_keys_match_prefix!(&env, &contract, ["user"], StorageTier::Persistent);
        check_storage_keys_match_prefix(&env, &contract, &["admin", "user", "vault"]).unwrap();
    }

    #[test]
    fn stray_key_fails_with_tier_and_xdr_debug() {
        let (env, contract) = setup();
        let client = NamespacedClient::new(&env, &contract);
        client.write_stray();
        let failure = check_storage_keys_match_prefix(&env, &contract, &["admin", "user", "vault"])
            .unwrap_err();
        assert_eq!(failure.offending.len(), 1);
        let entry = &failure.offending[0];
        assert_eq!(entry.tier, StorageTier::Persistent);
        assert_eq!(entry.key, "stray");
        assert!(
            entry.key_xdr_debug.contains("Symbol"),
            "{}",
            entry.key_xdr_debug
        );
        let text = failure.to_string();
        assert!(text.contains("persistent"));
        assert!(text.contains("key xdr debug"));
        assert!(text.contains("stray"));
    }

    #[test]
    fn post_close_orphan_detection() {
        let (env, contract) = setup();
        let client = NamespacedClient::new(&env, &contract);
        client.write_entity(&42);
        assert!(check_no_orphan_keys(&env, &contract, "42").is_err());

        client.close_entity(&42);
        check_no_orphan_keys(&env, &contract, "42").unwrap();
        assert_no_orphan_keys!(&env, &contract, "42");
    }

    #[test]
    #[should_panic(expected = "Storage namespace assertion failed")]
    fn assert_no_orphan_keys_panics_on_orphan() {
        let (env, contract) = setup();
        NamespacedClient::new(&env, &contract).write_entity(&7);
        assert_no_orphan_keys!(&env, &contract, "7");
    }

    #[test]
    #[should_panic(expected = "do not match any allowed prefix")]
    fn macro_panics_on_stray_key() {
        let (env, contract) = setup();
        NamespacedClient::new(&env, &contract).write_stray();
        assert_storage_keys_match_prefix!(&env, &contract, ["admin", "user", "vault"]);
    }

    #[test]
    fn entity_id_boundary_avoids_false_positive() {
        assert!(key_references_entity("[order, 42]", "42"));
        assert!(!key_references_entity("order:142", "42"));
        assert!(key_matches_prefix("[User, 1]", "User"));
        assert!(!key_matches_prefix("[Username, 1]", "User"));
    }
}
