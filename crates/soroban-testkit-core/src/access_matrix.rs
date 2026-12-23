//! Cross-contract storage access matrix and read/write contention analyzer.
//!
//! Soroban fees and parallelism are shaped by the footprint a transaction
//! declares up front: overlapping write keys across concurrent transactions
//! contend for the same ledger entry. [`StorageAccessMatrix`] records which
//! contract methods read and write which storage keys, classifies each
//! access, and highlights hot shared write keys so they can be sharded or
//! moved to a cheaper tier.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use serde::{Deserialize, Serialize};

use crate::storage::StorageTier;

/// How a key was touched by one method invocation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum AccessKind {
    ReadOnly,
    WriteOnly,
    ReadModifyWrite,
}

impl AccessKind {
    pub fn as_str(self) -> &'static str {
        match self {
            AccessKind::ReadOnly => "read-only",
            AccessKind::WriteOnly => "write-only",
            AccessKind::ReadModifyWrite => "read-modify-write",
        }
    }
}

/// One recorded key access.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct KeyAccess {
    pub key: String,
    pub tier: StorageTier,
    pub kind: AccessKind,
}

/// Recorded accesses for one contract method.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MethodAccessRecord {
    pub contract: String,
    pub method: String,
    pub reads: BTreeMap<String, StorageTier>,
    pub writes: BTreeMap<String, StorageTier>,
}

impl MethodAccessRecord {
    fn id(&self) -> MethodId {
        MethodId {
            contract: self.contract.clone(),
            method: self.method.clone(),
        }
    }

    fn accesses(&self) -> Vec<KeyAccess> {
        let mut out = Vec::new();
        let keys: BTreeSet<String> = self
            .reads
            .keys()
            .chain(self.writes.keys())
            .cloned()
            .collect();
        for key in keys {
            let read = self.reads.get(&key).copied();
            let write = self.writes.get(&key).copied();
            let tier = write.or(read).unwrap_or(StorageTier::Persistent);
            let kind = match (read.is_some(), write.is_some()) {
                (true, true) => AccessKind::ReadModifyWrite,
                (true, false) => AccessKind::ReadOnly,
                (false, true) => AccessKind::WriteOnly,
                (false, false) => continue,
            };
            out.push(KeyAccess { key, tier, kind });
        }
        out
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct MethodId {
    pub contract: String,
    pub method: String,
}

impl MethodId {
    pub fn qualified(&self) -> String {
        format!("{}::{}", self.contract, self.method)
    }
}

/// Pairwise contention between two methods.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MethodContention {
    pub left: MethodId,
    pub right: MethodId,
    pub write_write_keys: Vec<String>,
    pub read_write_keys: Vec<String>,
    pub score: u64,
}

impl MethodContention {
    pub fn has_contention(&self) -> bool {
        !self.write_write_keys.is_empty() || !self.read_write_keys.is_empty()
    }
}

/// A key written by multiple unrelated methods.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HotKey {
    pub key: String,
    pub tier: StorageTier,
    pub writers: Vec<MethodId>,
    pub readers: Vec<MethodId>,
    pub recommendation: String,
}

/// Serializable report for a matrix.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccessMatrixReport {
    pub methods: Vec<MethodAccessRecord>,
    pub hot_keys: Vec<HotKey>,
    pub contentions: Vec<MethodContention>,
}

/// Records method footprints and computes contention.
#[derive(Clone, Debug, Default)]
pub struct StorageAccessMatrix {
    methods: BTreeMap<(String, String), MethodAccessRecord>,
}

impl StorageAccessMatrix {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record a key read by `contract::method`.
    pub fn record_read(
        &mut self,
        contract: impl Into<String>,
        method: impl Into<String>,
        key: impl Into<String>,
        tier: StorageTier,
    ) -> &mut Self {
        let rec = self.record_mut(contract, method);
        rec.reads.insert(key.into(), tier);
        self
    }

    /// Record a key written by `contract::method`.
    pub fn record_write(
        &mut self,
        contract: impl Into<String>,
        method: impl Into<String>,
        key: impl Into<String>,
        tier: StorageTier,
    ) -> &mut Self {
        let rec = self.record_mut(contract, method);
        rec.writes.insert(key.into(), tier);
        self
    }

    /// Record a read-modify-write access.
    pub fn record_read_modify_write(
        &mut self,
        contract: impl Into<String>,
        method: impl Into<String>,
        key: impl Into<String>,
        tier: StorageTier,
    ) -> &mut Self {
        let contract = contract.into();
        let method = method.into();
        let key = key.into();
        self.record_read(contract.clone(), method.clone(), key.clone(), tier);
        self.record_write(contract, method, key, tier);
        self
    }

    fn record_mut(
        &mut self,
        contract: impl Into<String>,
        method: impl Into<String>,
    ) -> &mut MethodAccessRecord {
        let contract = contract.into();
        let method = method.into();
        let key = (contract.clone(), method.clone());
        self.methods
            .entry(key)
            .or_insert_with(|| MethodAccessRecord {
                contract,
                method,
                reads: BTreeMap::new(),
                writes: BTreeMap::new(),
            })
    }

    pub fn methods(&self) -> impl Iterator<Item = &MethodAccessRecord> {
        self.methods.values()
    }

    /// Classify accesses for a recorded method.
    pub fn accesses_for(&self, contract: &str, method: &str) -> Vec<KeyAccess> {
        self.methods
            .get(&(contract.to_string(), method.to_string()))
            .map(|m| m.accesses())
            .unwrap_or_default()
    }

    /// Hot write keys touched by multiple unrelated methods.
    pub fn hot_write_keys(&self) -> Vec<HotKey> {
        let mut writers: BTreeMap<String, BTreeSet<MethodId>> = BTreeMap::new();
        let mut readers: BTreeMap<String, BTreeSet<MethodId>> = BTreeMap::new();
        let mut tiers: BTreeMap<String, StorageTier> = BTreeMap::new();

        for method in self.methods.values() {
            let id = method.id();
            for (key, tier) in &method.writes {
                writers.entry(key.clone()).or_default().insert(id.clone());
                tiers.insert(key.clone(), *tier);
            }
            for (key, tier) in &method.reads {
                readers.entry(key.clone()).or_default().insert(id.clone());
                tiers.entry(key.clone()).or_insert(*tier);
            }
        }

        writers
            .into_iter()
            .filter(|(_, ws)| ws.len() > 1)
            .map(|(key, ws)| {
                let tier = tiers.get(&key).copied().unwrap_or(StorageTier::Persistent);
                let readers: Vec<MethodId> = readers
                    .get(&key)
                    .map(|r| r.iter().cloned().collect())
                    .unwrap_or_default();
                let recommendation =
                    hot_key_recommendation(&key, tier, ws.len(), !readers.is_empty());
                HotKey {
                    key,
                    tier,
                    writers: ws.into_iter().collect(),
                    readers,
                    recommendation,
                }
            })
            .collect()
    }

    /// Pairwise contention across recorded methods.
    pub fn pairwise_contention(&self) -> Vec<MethodContention> {
        let methods: Vec<&MethodAccessRecord> = self.methods.values().collect();
        let mut out = Vec::new();
        for i in 0..methods.len() {
            for j in (i + 1)..methods.len() {
                let left = methods[i];
                let right = methods[j];
                let left_writes: BTreeSet<&String> = left.writes.keys().collect();
                let right_writes: BTreeSet<&String> = right.writes.keys().collect();
                let left_reads: BTreeSet<&String> = left.reads.keys().collect();
                let right_reads: BTreeSet<&String> = right.reads.keys().collect();

                let mut write_write: Vec<String> = left_writes
                    .intersection(&right_writes)
                    .map(|s| (*s).clone())
                    .collect();
                write_write.sort();

                let mut read_write: BTreeSet<String> = BTreeSet::new();
                for key in left_writes.intersection(&right_reads) {
                    read_write.insert((*key).clone());
                }
                for key in right_writes.intersection(&left_reads) {
                    read_write.insert((*key).clone());
                }
                // exclude keys already counted as write-write
                for key in &write_write {
                    read_write.remove(key);
                }
                let read_write: Vec<String> = read_write.into_iter().collect();

                let score = (write_write.len() as u64) * 2 + (read_write.len() as u64);
                if score > 0 {
                    out.push(MethodContention {
                        left: left.id(),
                        right: right.id(),
                        write_write_keys: write_write,
                        read_write_keys: read_write,
                        score,
                    });
                }
            }
        }
        out.sort_by(|a, b| {
            b.score
                .cmp(&a.score)
                .then(a.left.cmp(&b.left))
                .then(a.right.cmp(&b.right))
        });
        out
    }

    pub fn report(&self) -> AccessMatrixReport {
        AccessMatrixReport {
            methods: self.methods.values().cloned().collect(),
            hot_keys: self.hot_write_keys(),
            contentions: self.pairwise_contention(),
        }
    }

    pub fn to_json_string(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(&self.report())
    }

    /// Render a Markdown conflict matrix.
    pub fn to_markdown(&self) -> String {
        let report = self.report();
        let mut out = String::new();
        out.push_str("## Storage access matrix\n\n");
        out.push_str("| Contract | Method | Key | Tier | Access |\n");
        out.push_str("|---|---|---|---|---|\n");
        for method in &report.methods {
            for access in method.accesses() {
                let _ = writeln!(
                    out,
                    "| `{}` | `{}` | `{}` | `{}` | {} |",
                    method.contract,
                    method.method,
                    access.key,
                    access.tier.as_str(),
                    access.kind.as_str()
                );
            }
        }
        if report.methods.is_empty() {
            out.push_str("| _none_ | _none_ | _none_ | _none_ | _none_ |\n");
        }

        out.push_str("\n## Contention pairs\n\n");
        out.push_str("| Left | Right | Write-Write | Read-Write | Score |\n");
        out.push_str("|---|---|---|---|---:|\n");
        if report.contentions.is_empty() {
            out.push_str("| _none_ | _none_ | - | - | 0 |\n");
        } else {
            for c in &report.contentions {
                let _ = writeln!(
                    out,
                    "| `{}` | `{}` | {} | {} | {} |",
                    c.left.qualified(),
                    c.right.qualified(),
                    render_keys(&c.write_write_keys),
                    render_keys(&c.read_write_keys),
                    c.score
                );
            }
        }

        out.push_str("\n## Hot keys\n\n");
        if report.hot_keys.is_empty() {
            out.push_str("No shared write hot keys detected.\n");
        } else {
            out.push_str("| Key | Tier | Writers | Recommendation |\n");
            out.push_str("|---|---|---:|---|\n");
            for hot in &report.hot_keys {
                let writers = hot
                    .writers
                    .iter()
                    .map(|m| format!("`{}`", m.qualified()))
                    .collect::<Vec<_>>()
                    .join(", ");
                let _ = writeln!(
                    out,
                    "| `{}` | `{}` | {} | {} |",
                    hot.key,
                    hot.tier.as_str(),
                    writers,
                    hot.recommendation
                );
            }
        }
        out
    }
}

fn render_keys(keys: &[String]) -> String {
    if keys.is_empty() {
        "-".to_string()
    } else {
        keys.iter()
            .map(|k| format!("`{k}`"))
            .collect::<Vec<_>>()
            .join(", ")
    }
}

fn hot_key_recommendation(key: &str, tier: StorageTier, writers: usize, has_reads: bool) -> String {
    let lower = key.to_ascii_lowercase();
    let looks_global = ["config", "admin", "settings", "fee", "paused", "version"]
        .iter()
        .any(|needle| lower.contains(needle));
    let looks_user = ["user", "balance", "position", "order", "nonce", "account"]
        .iter()
        .any(|needle| lower.contains(needle));

    if looks_global && has_reads && tier != StorageTier::Instance {
        return "Move read-heavy global config to instance storage or cache it; avoid hot persistent writes.".to_string();
    }
    if looks_user || writers > 1 {
        return "Shard this hot key by user/entity or split counters to reduce write-write contention.".to_string();
    }
    "Consider splitting this shared key to reduce contention.".to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_read_write_and_rmw_accesses() {
        let mut matrix = StorageAccessMatrix::new();
        matrix.record_read(
            "token",
            "balance",
            "persistent:balance:alice",
            StorageTier::Persistent,
        );
        matrix.record_write(
            "token",
            "mint",
            "persistent:supply",
            StorageTier::Persistent,
        );
        matrix.record_read_modify_write(
            "token",
            "transfer",
            "persistent:balance:alice",
            StorageTier::Persistent,
        );

        let balance = matrix.accesses_for("token", "balance");
        assert_eq!(balance[0].kind, AccessKind::ReadOnly);

        let mint = matrix.accesses_for("token", "mint");
        assert_eq!(mint[0].kind, AccessKind::WriteOnly);

        let transfer = matrix.accesses_for("token", "transfer");
        assert_eq!(transfer[0].kind, AccessKind::ReadModifyWrite);
    }

    #[test]
    fn disjoint_per_user_keys_have_no_contention() {
        let mut matrix = StorageAccessMatrix::new();
        matrix.record_read_modify_write(
            "token",
            "transfer_alice",
            "persistent:balance:alice",
            StorageTier::Persistent,
        );
        matrix.record_read_modify_write(
            "token",
            "transfer_bob",
            "persistent:balance:bob",
            StorageTier::Persistent,
        );

        assert!(matrix.hot_write_keys().is_empty());
        assert!(matrix.pairwise_contention().is_empty());
    }

    #[test]
    fn shared_global_counter_is_hot_and_contentious() {
        let mut matrix = StorageAccessMatrix::new();
        matrix.record_read_modify_write(
            "token",
            "mint",
            "persistent:total_supply",
            StorageTier::Persistent,
        );
        matrix.record_read_modify_write(
            "token",
            "burn",
            "persistent:total_supply",
            StorageTier::Persistent,
        );
        matrix.record_read(
            "token",
            "mint",
            "persistent:config",
            StorageTier::Persistent,
        );
        matrix.record_write(
            "token",
            "set_config",
            "persistent:config",
            StorageTier::Persistent,
        );

        let hot = matrix.hot_write_keys();
        assert_eq!(hot.len(), 1);
        assert_eq!(hot[0].key, "persistent:total_supply");
        assert!(hot[0].recommendation.contains("Shard"));

        let contention = matrix.pairwise_contention();
        assert_eq!(contention.len(), 2);
        assert!(contention
            .iter()
            .any(|c| c.write_write_keys == vec!["persistent:total_supply".to_string()]));
        assert!(contention
            .iter()
            .any(|c| c.read_write_keys == vec!["persistent:config".to_string()]));
    }

    #[test]
    fn markdown_and_json_export_are_available() {
        let mut matrix = StorageAccessMatrix::new();
        matrix.record_read("c", "get", "instance:config", StorageTier::Instance);
        let md = matrix.to_markdown();
        let json = matrix.to_json_string().unwrap();
        assert!(md.contains("Storage access matrix"));
        assert!(md.contains("instance:config"));
        assert!(json.contains("\"methods\""));
        assert!(json.contains("get"));
    }
}
