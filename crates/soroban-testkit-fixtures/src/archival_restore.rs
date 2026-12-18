//! State-archival expiration and on-demand restoration workflow fixture.
//!
//! Soroban separates contract storage into persistent (and instance) entries,
//! which are archived when their TTL expires and can later be restored on demand
//! by paying a restoration fee, and temporary entries, which are permanently
//! evicted once expired and cannot be restored.
//!
//! [`ArchivalRestoreHarness`] simulates advancing the ledger past live-until
//! thresholds, archives expired persistent entries while permanently evicting
//! expired temporary entries, lets tests observe contract behavior while keys
//! are archived, and restores selected keys with a configurable restoration TTL
//! while tracking byte counts, ledger sequences, and Protocol 21/22 restoration
//! fee estimates.

use std::collections::BTreeMap;
use std::fmt;

use soroban_env_host::fees::{compute_rent_fee, LedgerEntryRentChange, RentFeeConfiguration};
use soroban_sdk::testutils::Ledger as _;
use soroban_sdk::xdr::{
    ContractDataDurability, LedgerEntryData, LedgerKey, Limits, ScAddress, ScVal, WriteXdr,
};
use soroban_sdk::{Address, Env, TryFromVal, Val};
use soroban_testkit_core::storage::StorageTier;

/// Protocol fee schedule used to estimate Soroban restoration fees.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ArchivalProtocol {
    /// Stellar Protocol 21 restoration fee schedule.
    Protocol21,
    /// Stellar Protocol 22 restoration fee schedule (default).
    #[default]
    Protocol22,
}

impl ArchivalProtocol {
    /// Rent and write fee configuration for this protocol version.
    pub fn rent_fee_config(self) -> RentFeeConfiguration {
        match self {
            ArchivalProtocol::Protocol21 => RentFeeConfiguration {
                fee_per_write_1kb: 1_000,
                fee_per_rent_1kb: 1_000,
                fee_per_write_entry: 20_000,
                persistent_rent_rate_denominator: 2_103,
                temporary_rent_rate_denominator: 4_206,
            },
            ArchivalProtocol::Protocol22 => RentFeeConfiguration {
                fee_per_write_1kb: 1_000,
                fee_per_rent_1kb: 1_000,
                fee_per_write_entry: 20_000,
                persistent_rent_rate_denominator: 1_215,
                temporary_rent_rate_denominator: 2_430,
            },
        }
    }
}

/// Errors returned by [`ArchivalRestoreHarness`] operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArchivalError {
    /// The requested key is not tracked in live, archived, or evicted state.
    KeyNotFound { key: String },
    /// The key was a temporary entry and vanished permanently on expiration.
    TemporaryEntryCannotBeRestored {
        key: String,
        expired_at_ledger: u32,
        evicted_at_ledger: u32,
    },
    /// The key is still live and has not been archived.
    EntryNotArchived { key: String, live_until: u32 },
    /// Restoration TTL must be greater than zero.
    InvalidRestorationTtl { ttl: u32 },
}

impl fmt::Display for ArchivalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ArchivalError::KeyNotFound { key } => {
                write!(f, "storage key `{key}` is not tracked by archival harness")
            }
            ArchivalError::TemporaryEntryCannotBeRestored {
                key,
                expired_at_ledger,
                evicted_at_ledger,
            } => write!(
                f,
                "temporary entry `{key}` expired at ledger {expired_at_ledger} and was permanently evicted at ledger {evicted_at_ledger}; temporary entries cannot be restored"
            ),
            ArchivalError::EntryNotArchived { key, live_until } => write!(
                f,
                "storage key `{key}` is still live until ledger {live_until} and does not need restoration"
            ),
            ArchivalError::InvalidRestorationTtl { ttl } => {
                write!(f, "restoration TTL must be greater than 0, got {ttl}")
            }
        }
    }
}

impl std::error::Error for ArchivalError {}

/// Summary of entries archived or evicted during a ledger advance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchivalAdvanceReport {
    pub old_ledger: u32,
    pub new_ledger: u32,
    /// Persistent or instance keys moved to archived state.
    pub newly_archived: Vec<String>,
    /// Temporary keys permanently evicted.
    pub newly_evicted_temporary: Vec<String>,
}

/// Record of a completed persistent/instance entry restoration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestorationEvent {
    pub key: String,
    pub tier: StorageTier,
    pub previous_live_until: u32,
    pub archived_at_ledger: u32,
    pub restored_at_ledger: u32,
    pub new_live_until: u32,
    pub restored_bytes: u64,
    pub estimated_fee_stroops: u64,
    pub protocol: ArchivalProtocol,
}

#[derive(Debug, Clone)]
struct TrackedEntry {
    key_label: String,
    tier: StorageTier,
    key_scval: ScVal,
    val_scval: ScVal,
    live_until: u32,
    xdr_bytes: u64,
}

#[derive(Debug, Clone)]
struct ArchivedEntry {
    entry: TrackedEntry,
    archived_at_ledger: u32,
}

#[derive(Debug, Clone)]
struct EvictedEntry {
    expired_at_ledger: u32,
    evicted_at_ledger: u32,
}

/// Fixture harness simulating Soroban state archival, permanent temporary
/// eviction, and on-demand restoration with fee/byte tracking.
#[derive(Debug, Clone)]
pub struct ArchivalRestoreHarness {
    contract: Address,
    protocol: ArchivalProtocol,
    live: BTreeMap<String, TrackedEntry>,
    archived: BTreeMap<String, ArchivedEntry>,
    evicted_temporary: BTreeMap<String, EvictedEntry>,
    restoration_events: Vec<RestorationEvent>,
}

impl ArchivalRestoreHarness {
    /// Create a new harness targeting `contract` and snapshot its current live storage.
    pub fn new(env: &Env, contract: &Address) -> Self {
        let mut harness = Self {
            contract: contract.clone(),
            protocol: ArchivalProtocol::default(),
            live: BTreeMap::new(),
            archived: BTreeMap::new(),
            evicted_temporary: BTreeMap::new(),
            restoration_events: Vec::new(),
        };
        harness.sync_live_entries(env);
        harness
    }

    /// Select the protocol version used for restoration fee estimates.
    pub fn with_protocol(mut self, protocol: ArchivalProtocol) -> Self {
        self.protocol = protocol;
        self
    }

    /// Re-scan the contract's live storage entries from `env` so newly written
    /// keys or extended TTLs are tracked before advancing the ledger.
    pub fn sync_live_entries(&mut self, env: &Env) {
        let Some(wanted_hash) = contract_hash_of(env, &self.contract) else {
            return;
        };
        let current_seq = env.ledger().sequence();

        for (key, (entry, live_until)) in env.to_ledger_snapshot().ledger_entries.iter() {
            let LedgerKey::ContractData(lookup) = &**key else {
                continue;
            };
            if contract_hash(&lookup.contract) != Some(wanted_hash) {
                continue;
            }
            let LedgerEntryData::ContractData(stored) = &entry.data else {
                continue;
            };

            let ttl_ledger = live_until.unwrap_or(current_seq);
            match &stored.key {
                ScVal::LedgerKeyContractInstance => {
                    let ScVal::ContractInstance(instance) = &stored.val else {
                        continue;
                    };
                    let Some(storage) = &instance.storage else {
                        continue;
                    };
                    for item in storage.0.iter() {
                        let label = render_scval(&item.key);
                        let bytes = xdr_len(item);
                        self.live.insert(
                            label.clone(),
                            TrackedEntry {
                                key_label: label,
                                tier: StorageTier::Instance,
                                key_scval: item.key.clone(),
                                val_scval: item.val.clone(),
                                live_until: ttl_ledger,
                                xdr_bytes: bytes,
                            },
                        );
                    }
                }
                stored_key => {
                    let tier = match stored.durability {
                        ContractDataDurability::Temporary => StorageTier::Temporary,
                        ContractDataDurability::Persistent => StorageTier::Persistent,
                    };
                    let label = render_scval(stored_key);
                    let bytes = xdr_len(&**entry);
                    self.live.insert(
                        label.clone(),
                        TrackedEntry {
                            key_label: label,
                            tier,
                            key_scval: stored_key.clone(),
                            val_scval: stored.val.clone(),
                            live_until: ttl_ledger,
                            xdr_bytes: bytes,
                        },
                    );
                }
            }
        }
    }

    /// Advance the ledger sequence by `delta` ledgers, archiving expired
    /// persistent/instance entries and permanently evicting expired temporary entries.
    pub fn advance_ledger(&mut self, env: &Env, delta: u32) -> ArchivalAdvanceReport {
        let target = env.ledger().sequence().saturating_add(delta);
        self.advance_to_ledger(env, target)
    }

    /// Advance the ledger sequence to `target_sequence`, archiving expired
    /// persistent/instance entries and permanently evicting expired temporary entries.
    pub fn advance_to_ledger(&mut self, env: &Env, target_sequence: u32) -> ArchivalAdvanceReport {
        self.sync_live_entries(env);

        let old_ledger = env.ledger().sequence();
        let new_ledger = target_sequence.max(old_ledger);
        env.ledger().set_sequence_number(new_ledger);

        let expired_keys: Vec<String> = self
            .live
            .iter()
            .filter(|(_, entry)| entry.live_until < new_ledger)
            .map(|(k, _)| k.clone())
            .collect();

        let mut newly_archived = Vec::new();
        let mut newly_evicted_temporary = Vec::new();

        for key in expired_keys {
            let Some(entry) = self.live.remove(&key) else {
                continue;
            };
            remove_from_env(env, &self.contract, &entry);

            match entry.tier {
                StorageTier::Persistent | StorageTier::Instance => {
                    newly_archived.push(key.clone());
                    self.archived.insert(
                        key,
                        ArchivedEntry {
                            entry,
                            archived_at_ledger: new_ledger,
                        },
                    );
                }
                StorageTier::Temporary => {
                    newly_evicted_temporary.push(key.clone());
                    self.evicted_temporary.insert(
                        key,
                        EvictedEntry {
                            expired_at_ledger: entry.live_until,
                            evicted_at_ledger: new_ledger,
                        },
                    );
                }
            }
        }

        ArchivalAdvanceReport {
            old_ledger,
            new_ledger,
            newly_archived,
            newly_evicted_temporary,
        }
    }

    /// Convenience helper: advance the ledger to `live_until + 1` for `key` so
    /// it expires immediately.
    pub fn advance_past_expiry(
        &mut self,
        env: &Env,
        key: &str,
    ) -> Result<ArchivalAdvanceReport, ArchivalError> {
        self.sync_live_entries(env);
        let target = self
            .live
            .get(key)
            .map(|entry| entry.live_until.saturating_add(1))
            .ok_or_else(|| ArchivalError::KeyNotFound {
                key: key.to_string(),
            })?;
        Ok(self.advance_to_ledger(env, target))
    }

    /// Restore an archived persistent/instance key with `restoration_ttl` ledgers
    /// of new lifetime, recording byte counts and estimated Protocol 21/22 fees.
    ///
    /// Returns [`ArchivalError::TemporaryEntryCannotBeRestored`] if the key was a
    /// temporary entry that expired.
    pub fn restore_key(
        &mut self,
        env: &Env,
        key: &str,
        restoration_ttl: u32,
    ) -> Result<RestorationEvent, ArchivalError> {
        if restoration_ttl == 0 {
            return Err(ArchivalError::InvalidRestorationTtl {
                ttl: restoration_ttl,
            });
        }
        if let Some(evicted) = self.evicted_temporary.get(key) {
            return Err(ArchivalError::TemporaryEntryCannotBeRestored {
                key: key.to_string(),
                expired_at_ledger: evicted.expired_at_ledger,
                evicted_at_ledger: evicted.evicted_at_ledger,
            });
        }
        if let Some(live) = self.live.get(key) {
            return Err(ArchivalError::EntryNotArchived {
                key: key.to_string(),
                live_until: live.live_until,
            });
        }

        let archived = self
            .archived
            .remove(key)
            .ok_or_else(|| ArchivalError::KeyNotFound {
                key: key.to_string(),
            })?;

        let restored_at_ledger = env.ledger().sequence();
        let new_live_until = restored_at_ledger.saturating_add(restoration_ttl);
        let restored_bytes = archived.entry.xdr_bytes;
        let estimated_fee_stroops = estimate_restoration_fee(
            self.protocol,
            restored_bytes,
            restored_at_ledger,
            new_live_until,
        );

        restore_into_env(env, &self.contract, &archived.entry, restoration_ttl);

        let mut restored_entry = archived.entry;
        restored_entry.live_until = new_live_until;
        let event = RestorationEvent {
            key: restored_entry.key_label.clone(),
            tier: restored_entry.tier,
            previous_live_until: archived.archived_at_ledger.saturating_sub(1),
            archived_at_ledger: archived.archived_at_ledger,
            restored_at_ledger,
            new_live_until,
            restored_bytes,
            estimated_fee_stroops,
            protocol: self.protocol,
        };

        self.live
            .insert(restored_entry.key_label.clone(), restored_entry);
        self.restoration_events.push(event.clone());
        Ok(event)
    }

    /// Restore every currently archived persistent/instance key with `restoration_ttl`.
    pub fn restore_all_persistent(
        &mut self,
        env: &Env,
        restoration_ttl: u32,
    ) -> Result<Vec<RestorationEvent>, ArchivalError> {
        let keys: Vec<String> = self.archived.keys().cloned().collect();
        let mut events = Vec::with_capacity(keys.len());
        for key in keys {
            events.push(self.restore_key(env, &key, restoration_ttl)?);
        }
        Ok(events)
    }

    /// Whether `key` is currently archived and eligible for restoration.
    pub fn is_archived(&self, key: &str) -> bool {
        self.archived.contains_key(key)
    }

    /// Whether `key` was a temporary entry that has been permanently evicted.
    pub fn is_evicted(&self, key: &str) -> bool {
        self.evicted_temporary.contains_key(key)
    }

    /// Currently archived persistent/instance keys.
    pub fn archived_keys(&self) -> Vec<&str> {
        self.archived.keys().map(String::as_str).collect()
    }

    /// Permanently evicted temporary keys.
    pub fn evicted_keys(&self) -> Vec<&str> {
        self.evicted_temporary.keys().map(String::as_str).collect()
    }

    /// All restoration events recorded by this harness in chronological order.
    pub fn restoration_events(&self) -> &[RestorationEvent] {
        &self.restoration_events
    }

    /// Cumulative XDR bytes restored across all restoration events.
    pub fn total_restored_bytes(&self) -> u64 {
        self.restoration_events
            .iter()
            .map(|e| e.restored_bytes)
            .sum()
    }

    /// Cumulative estimated restoration fees (in stroops) across all events.
    pub fn total_restoration_fees_stroops(&self) -> u64 {
        self.restoration_events
            .iter()
            .map(|e| e.estimated_fee_stroops)
            .sum()
    }
}

/// Estimate the Soroban restoration fee (in stroops) for restoring an archived
/// persistent entry of `entry_bytes` at `current_ledger` through `new_live_until`.
pub fn estimate_restoration_fee(
    protocol: ArchivalProtocol,
    entry_bytes: u64,
    current_ledger: u32,
    new_live_until: u32,
) -> u64 {
    let size = u32::try_from(entry_bytes).unwrap_or(u32::MAX);
    let change = LedgerEntryRentChange {
        is_persistent: true,
        is_code_entry: false,
        old_size_bytes: 0,
        new_size_bytes: size,
        old_live_until_ledger: 0,
        new_live_until_ledger: new_live_until,
    };
    compute_rent_fee(&[change], &protocol.rent_fee_config(), current_ledger).max(0) as u64
}

fn remove_from_env(env: &Env, contract: &Address, entry: &TrackedEntry) {
    let key_val = Val::try_from_val(env, &entry.key_scval).unwrap();
    env.as_contract(contract, || match entry.tier {
        StorageTier::Persistent => env.storage().persistent().remove(&key_val),
        StorageTier::Temporary => env.storage().temporary().remove(&key_val),
        StorageTier::Instance => env.storage().instance().remove(&key_val),
    });
}

fn restore_into_env(env: &Env, contract: &Address, entry: &TrackedEntry, restoration_ttl: u32) {
    let key_val = Val::try_from_val(env, &entry.key_scval).unwrap();
    let val_val = Val::try_from_val(env, &entry.val_scval).unwrap();
    env.as_contract(contract, || match entry.tier {
        StorageTier::Persistent => {
            env.storage().persistent().set(&key_val, &val_val);
            env.storage()
                .persistent()
                .extend_ttl(&key_val, restoration_ttl, restoration_ttl);
        }
        StorageTier::Instance => {
            env.storage().instance().set(&key_val, &val_val);
            env.storage()
                .instance()
                .extend_ttl(restoration_ttl, restoration_ttl);
        }
        StorageTier::Temporary => {}
    });
}

fn xdr_len(value: &impl WriteXdr) -> u64 {
    value
        .to_xdr(Limits::none())
        .map(|bytes| bytes.len() as u64)
        .unwrap_or(0)
}

fn contract_hash(address: &ScAddress) -> Option<[u8; 32]> {
    let ScAddress::Contract(id) = address else {
        return None;
    };
    Some(id.0 .0)
}

fn contract_hash_of(env: &Env, address: &Address) -> Option<[u8; 32]> {
    let ScVal::Address(sc_address) =
        soroban_sdk::TryFromVal::try_from_val(env, &address.to_val()).ok()?
    else {
        return None;
    };
    contract_hash(&sc_address)
}

fn render_scval(value: &ScVal) -> String {
    match value {
        ScVal::Symbol(symbol) => String::from_utf8_lossy(symbol.as_slice()).into_owned(),
        ScVal::U32(n) => n.to_string(),
        ScVal::I32(n) => n.to_string(),
        ScVal::U64(n) => n.to_string(),
        ScVal::I64(n) => n.to_string(),
        other => format!("{other:?}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use soroban_sdk::{contract, contractimpl, Env, Symbol};

    #[contract]
    pub struct ArchivalVault;

    #[contractimpl]
    impl ArchivalVault {
        pub fn write_both(env: Env, balance: i128, session_nonce: u64) {
            let bal_key = Symbol::new(&env, "balance");
            env.storage().persistent().set(&bal_key, &balance);
            env.storage().persistent().extend_ttl(&bal_key, 200, 200);

            let tmp_key = Symbol::new(&env, "session");
            env.storage().temporary().set(&tmp_key, &session_nonce);
            env.storage().temporary().extend_ttl(&tmp_key, 50, 50);
        }

        pub fn get_balance(env: Env) -> Option<i128> {
            env.storage()
                .persistent()
                .get(&Symbol::new(&env, "balance"))
        }

        pub fn get_session(env: Env) -> Option<u64> {
            env.storage().temporary().get(&Symbol::new(&env, "session"))
        }
    }

    #[test]
    fn persistent_entry_archives_and_restores_with_exact_state_and_fees() {
        let env = Env::default();
        env.ledger().set_sequence_number(100);
        let contract_id = env.register(ArchivalVault, ());
        let client = ArchivalVaultClient::new(&env, &contract_id);
        client.write_both(&50_000i128, &99u64);

        let mut harness = ArchivalRestoreHarness::new(&env, &contract_id)
            .with_protocol(ArchivalProtocol::Protocol22);

        // Advance past both temporary (live_until ~150) and persistent (live_until ~300).
        let report = harness.advance_past_expiry(&env, "balance").unwrap();
        assert!(report.newly_archived.contains(&"balance".to_string()));
        assert!(report
            .newly_evicted_temporary
            .contains(&"session".to_string()));
        assert!(harness.is_archived("balance"));
        assert!(harness.is_evicted("session"));

        // While archived, contract reads return None.
        assert_eq!(client.get_balance(), None);
        assert_eq!(client.get_session(), None);

        // Restoring persistent entry recovers exact state and tracks bytes/fees.
        let event = harness.restore_key(&env, "balance", 500).unwrap();
        assert_eq!(event.key, "balance");
        assert_eq!(event.tier, StorageTier::Persistent);
        assert_eq!(event.restored_at_ledger, report.new_ledger);
        assert_eq!(event.new_live_until, report.new_ledger + 500);
        assert!(event.restored_bytes > 0);
        assert!(event.estimated_fee_stroops > 0);

        assert_eq!(client.get_balance(), Some(50_000));
        assert!(!harness.is_archived("balance"));
        assert_eq!(harness.restoration_events().len(), 1);
        assert_eq!(harness.total_restored_bytes(), event.restored_bytes);
        assert_eq!(
            harness.total_restoration_fees_stroops(),
            event.estimated_fee_stroops
        );
    }

    #[test]
    fn temporary_entry_vanishes_permanently_and_cannot_be_restored() {
        let env = Env::default();
        env.ledger().set_sequence_number(10);
        let contract_id = env.register(ArchivalVault, ());
        let client = ArchivalVaultClient::new(&env, &contract_id);
        client.write_both(&1_000i128, &7u64);

        let mut harness = ArchivalRestoreHarness::new(&env, &contract_id);
        let report = harness.advance_past_expiry(&env, "session").unwrap();
        assert!(report
            .newly_evicted_temporary
            .contains(&"session".to_string()));
        assert!(harness.is_evicted("session"));
        assert!(!harness.is_archived("balance"));

        // Persistent balance is still live; temporary session is gone.
        assert_eq!(client.get_balance(), Some(1_000));
        assert_eq!(client.get_session(), None);

        // Attempting to restore the temporary entry is rejected.
        let err = harness.restore_key(&env, "session", 100).unwrap_err();
        assert!(matches!(
            err,
            ArchivalError::TemporaryEntryCannotBeRestored { ref key, .. } if key == "session"
        ));
        assert_eq!(client.get_session(), None);
    }

    #[test]
    fn protocol_21_and_22_fee_estimates_reflect_rate_denominators() {
        let fee_p21 = estimate_restoration_fee(ArchivalProtocol::Protocol21, 512, 1_000, 11_000);
        let fee_p22 = estimate_restoration_fee(ArchivalProtocol::Protocol22, 512, 1_000, 11_000);

        assert!(fee_p21 > 0);
        assert!(fee_p22 > fee_p21);
    }
}
