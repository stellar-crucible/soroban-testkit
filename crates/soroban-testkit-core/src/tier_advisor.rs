//! Instance vs persistent vs temporary storage placement advisor.
//!
//! Storage tier choice affects both footprint size and rent. This module
//! analyzes observed key access patterns and recommends better placements.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use serde::{Deserialize, Serialize};

use crate::storage::StorageTier;

/// Observed stats for one storage key.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct KeyUsage {
    pub key: String,
    pub tier: StorageTier,
    pub reads: u64,
    pub writes: u64,
    /// Number of distinct logical entities observed for this key family/member.
    pub cardinality: u64,
    /// Average value size in bytes.
    pub avg_value_bytes: u64,
    /// Whether this key is short-lived / expiration-bound.
    pub short_lived: bool,
}

impl KeyUsage {
    pub fn total_accesses(&self) -> u64 {
        self.reads.saturating_add(self.writes)
    }
}

/// Suggested target tier.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RecommendedTier {
    Instance,
    Persistent,
    Temporary,
    Keep,
}

impl RecommendedTier {
    pub fn as_str(self) -> &'static str {
        match self {
            RecommendedTier::Instance => "instance",
            RecommendedTier::Persistent => "persistent",
            RecommendedTier::Temporary => "temporary",
            RecommendedTier::Keep => "keep",
        }
    }
}

/// Actionable placement recommendation.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlacementRecommendation {
    pub key: String,
    pub current_tier: StorageTier,
    pub recommended_tier: RecommendedTier,
    pub reason: String,
    pub estimated_read_bytes_saved_per_call: u64,
    pub estimated_rent_bytes_saved: u64,
}

/// Report produced by the advisor.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TierAdvisorReport {
    pub recommendations: Vec<PlacementRecommendation>,
    pub warnings: Vec<String>,
}

impl TierAdvisorReport {
    pub fn has_recommendations(&self) -> bool {
        !self.recommendations.is_empty()
    }

    pub fn to_markdown(&self) -> String {
        let mut out = String::new();
        out.push_str("## Storage tier placement advisor\n\n");
        if self.recommendations.is_empty() {
            out.push_str("No storage tier placement issues detected.\n");
            return out;
        }
        out.push_str(
            "| Key | Current | Recommended | Read bytes saved/call | Rent bytes saved | Reason |\n",
        );
        out.push_str("|---|---|---|---:|---:|---|\n");
        for rec in &self.recommendations {
            let _ = writeln!(
                out,
                "| `{}` | `{}` | `{}` | {} | {} | {} |",
                rec.key,
                rec.current_tier.as_str(),
                rec.recommended_tier.as_str(),
                rec.estimated_read_bytes_saved_per_call,
                rec.estimated_rent_bytes_saved,
                rec.reason
            );
        }
        for warning in &self.warnings {
            let _ = writeln!(out, "\n- Warning: {warning}");
        }
        out
    }

    pub fn to_json_string(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }
}

/// Configuration thresholds for recommendations.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TierAdvisorConfig {
    /// Keys with cardinality above this in instance storage are flagged.
    pub max_instance_cardinality: u64,
    /// Values larger than this in instance storage are flagged.
    pub max_instance_value_bytes: u64,
    /// Keys at or below this cardinality and this size may move to instance.
    pub singleton_cardinality: u64,
    pub max_singleton_value_bytes: u64,
    /// Minimum reads before recommending promotion to instance.
    pub min_reads_for_instance: u64,
}

impl Default for TierAdvisorConfig {
    fn default() -> Self {
        Self {
            max_instance_cardinality: 1,
            max_instance_value_bytes: 1024,
            singleton_cardinality: 1,
            max_singleton_value_bytes: 256,
            min_reads_for_instance: 2,
        }
    }
}

/// Analyzes key usage and recommends tier placement.
#[derive(Clone, Debug, Default)]
pub struct StorageTierAdvisor {
    config: TierAdvisorConfig,
    usage: BTreeMap<String, KeyUsage>,
}

impl StorageTierAdvisor {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_config(config: TierAdvisorConfig) -> Self {
        Self {
            config,
            usage: BTreeMap::new(),
        }
    }

    pub fn observe(&mut self, usage: KeyUsage) -> &mut Self {
        self.usage.insert(usage.key.clone(), usage);
        self
    }

    pub fn observe_many(&mut self, usages: impl IntoIterator<Item = KeyUsage>) -> &mut Self {
        for usage in usages {
            self.observe(usage);
        }
        self
    }

    pub fn report(&self) -> TierAdvisorReport {
        let mut recommendations = Vec::new();
        let mut warnings = Vec::new();

        for usage in self.usage.values() {
            if let Some(rec) = self.recommendation_for(usage) {
                match rec.recommended_tier {
                    RecommendedTier::Persistent | RecommendedTier::Temporary => {
                        if usage.tier == StorageTier::Instance {
                            warnings.push(format!(
                                "high-cardinality or large key '{}' is stored in instance storage",
                                usage.key
                            ));
                        }
                    }
                    RecommendedTier::Instance => {
                        if usage.tier == StorageTier::Persistent {
                            warnings.push(format!(
                                "small frequently-read singleton '{}' is stored in persistent storage",
                                usage.key
                            ));
                        }
                    }
                    RecommendedTier::Keep => {}
                }
                recommendations.push(rec);
            }
        }

        recommendations.sort_by(|a, b| {
            b.estimated_read_bytes_saved_per_call
                .cmp(&a.estimated_read_bytes_saved_per_call)
                .then(
                    b.estimated_rent_bytes_saved
                        .cmp(&a.estimated_rent_bytes_saved),
                )
                .then(a.key.cmp(&b.key))
        });

        TierAdvisorReport {
            recommendations,
            warnings,
        }
    }

    fn recommendation_for(&self, usage: &KeyUsage) -> Option<PlacementRecommendation> {
        // Short-lived nonces/quotes should prefer temporary storage.
        if usage.short_lived && usage.tier != StorageTier::Temporary {
            let rent_bytes_saved = if usage.tier == StorageTier::Persistent {
                usage
                    .avg_value_bytes
                    .saturating_mul(usage.cardinality.max(1))
            } else {
                0
            };
            return Some(PlacementRecommendation {
                key: usage.key.clone(),
                current_tier: usage.tier,
                recommended_tier: RecommendedTier::Temporary,
                reason: "Short-lived nonce/quote data expires naturally; temporary storage avoids persistent rent."
                    .to_string(),
                estimated_read_bytes_saved_per_call: 0,
                estimated_rent_bytes_saved: rent_bytes_saved,
            });
        }

        // High-cardinality or large values in instance storage bloat every tx.
        if usage.tier == StorageTier::Instance
            && (usage.cardinality > self.config.max_instance_cardinality
                || usage.avg_value_bytes > self.config.max_instance_value_bytes)
        {
            let per_call = usage
                .avg_value_bytes
                .saturating_mul(usage.cardinality.max(1));
            let reason = if usage.cardinality > self.config.max_instance_cardinality {
                "High-cardinality per-user data in instance storage inflates every transaction footprint."
            } else {
                "Large value in instance storage inflates every transaction footprint."
            };
            return Some(PlacementRecommendation {
                key: usage.key.clone(),
                current_tier: usage.tier,
                recommended_tier: RecommendedTier::Persistent,
                reason: reason.to_string(),
                estimated_read_bytes_saved_per_call: per_call,
                estimated_rent_bytes_saved: 0,
            });
        }

        // Tiny global config frequently read from persistent storage wastes a read entry.
        if usage.tier == StorageTier::Persistent
            && !usage.short_lived
            && usage.cardinality <= self.config.singleton_cardinality
            && usage.avg_value_bytes <= self.config.max_singleton_value_bytes
            && usage.reads >= self.config.min_reads_for_instance
            && usage.writes <= usage.reads
        {
            let read_saved = usage.avg_value_bytes.saturating_mul(usage.reads);
            return Some(PlacementRecommendation {
                key: usage.key.clone(),
                current_tier: usage.tier,
                recommended_tier: RecommendedTier::Instance,
                reason: "Low-cardinality frequently-read config is cheaper to keep in instance storage than as a separate persistent entry."
                    .to_string(),
                estimated_read_bytes_saved_per_call: usage.avg_value_bytes,
                estimated_rent_bytes_saved: read_saved,
            });
        }

        // Unbounded per-user maps in instance are bad (covered above), but also flag persistent misuse.
        if usage.tier == StorageTier::Instance && usage.cardinality > 1 {
            return Some(PlacementRecommendation {
                key: usage.key.clone(),
                current_tier: usage.tier,
                recommended_tier: RecommendedTier::Persistent,
                reason:
                    "Per-user/unbounded map belongs in persistent storage to avoid instance bloat."
                        .to_string(),
                estimated_read_bytes_saved_per_call: usage
                    .avg_value_bytes
                    .saturating_mul(usage.cardinality),
                estimated_rent_bytes_saved: 0,
            });
        }

        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn optimal_layout_yields_no_warnings() {
        let mut advisor = StorageTierAdvisor::new();
        advisor.observe(KeyUsage {
            key: "config".to_string(),
            tier: StorageTier::Instance,
            reads: 20,
            writes: 1,
            cardinality: 1,
            avg_value_bytes: 32,
            short_lived: false,
        });
        advisor.observe(KeyUsage {
            key: "balances".to_string(),
            tier: StorageTier::Persistent,
            reads: 5,
            writes: 5,
            cardinality: 500,
            avg_value_bytes: 64,
            short_lived: false,
        });
        advisor.observe(KeyUsage {
            key: "nonce".to_string(),
            tier: StorageTier::Temporary,
            reads: 1,
            writes: 1,
            cardinality: 100,
            avg_value_bytes: 16,
            short_lived: true,
        });

        let report = advisor.report();
        assert!(!report.has_recommendations());
        assert!(report.warnings.is_empty());
    }

    #[test]
    fn flags_suboptimal_layouts() {
        let mut advisor = StorageTierAdvisor::new();
        advisor.observe(KeyUsage {
            key: "balances".to_string(),
            tier: StorageTier::Instance,
            reads: 10,
            writes: 10,
            cardinality: 1000,
            avg_value_bytes: 48,
            short_lived: false,
        });
        advisor.observe(KeyUsage {
            key: "admin_config".to_string(),
            tier: StorageTier::Persistent,
            reads: 50,
            writes: 1,
            cardinality: 1,
            avg_value_bytes: 24,
            short_lived: false,
        });
        advisor.observe(KeyUsage {
            key: "quote:123".to_string(),
            tier: StorageTier::Persistent,
            reads: 1,
            writes: 1,
            cardinality: 1,
            avg_value_bytes: 64,
            short_lived: true,
        });

        let report = advisor.report();
        assert!(report.has_recommendations());
        assert!(report.warnings.iter().any(|w| w.contains("balances")));
        assert!(report.warnings.iter().any(|w| w.contains("admin_config")));

        let balances = report
            .recommendations
            .iter()
            .find(|r| r.key == "balances")
            .unwrap();
        assert_eq!(balances.recommended_tier, RecommendedTier::Persistent);
        assert!(balances.estimated_read_bytes_saved_per_call > 0);

        let config = report
            .recommendations
            .iter()
            .find(|r| r.key == "admin_config")
            .unwrap();
        assert_eq!(config.recommended_tier, RecommendedTier::Instance);

        let quote = report
            .recommendations
            .iter()
            .find(|r| r.key == "quote:123")
            .unwrap();
        assert_eq!(quote.recommended_tier, RecommendedTier::Temporary);
        assert!(quote.estimated_rent_bytes_saved > 0);
    }

    #[test]
    fn markdown_and_json_export() {
        let mut advisor = StorageTierAdvisor::new();
        advisor.observe(KeyUsage {
            key: "config".to_string(),
            tier: StorageTier::Persistent,
            reads: 10,
            writes: 0,
            cardinality: 1,
            avg_value_bytes: 8,
            short_lived: false,
        });
        let report = advisor.report();
        let md = report.to_markdown();
        let json = report.to_json_string().unwrap();
        assert!(md.contains("Storage tier placement advisor"));
        assert!(md.contains("config"));
        assert!(json.contains("recommendations"));
    }
}
