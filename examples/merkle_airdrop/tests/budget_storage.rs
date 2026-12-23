//! Cost and footprint of the airdrop, measured with `soroban-testkit-core` and
//! checked with `soroban-testkit-assert`: a budget ceiling for every
//! user-facing call, a committed `budget.json` baseline, bitmap storage tiers,
//! and TTL extension on claims.

mod common;

use common::*;
use soroban_sdk::testutils::Ledger as _;
use soroban_testkit_assert::assert_storage_tier_count;
use soroban_testkit_core::budget::{BudgetBaseline, BudgetGuard, BudgetMetric, BudgetSnapshot};
use soroban_testkit_core::storage::StorageSnapshot;
use soroban_testkit_core::{StorageFragmentationAnalyzer, TtlInspector};
use std::path::{Path, PathBuf};

/// Generous ceilings for one call: a token transfer, a small number of storage
/// writes, a SHA-256 chain for the proof, and an event. They catch a regression
/// of an order of magnitude, not noise.
const CPU_CEILING: u64 = 60_000_000;
const MEM_CEILING: u64 = 10_000_000;

#[test]
fn every_user_facing_call_fits_its_budget() {
    let mut airdrop = Airdrop::deployed(&[1_000 * ONE, 2_000 * ONE]);
    let env = airdrop.ctx.env.clone();
    let guard = |case: &str| {
        BudgetGuard::new(case)
            .cpu_ceiling(CPU_CEILING)
            .mem_ceiling(MEM_CEILING)
    };

    guard("initialize").run(&env, || airdrop.contract().initialize(&airdrop.config));
    guard("claim").run(&env, || airdrop.claim(0));
    airdrop.expire_claims();
    guard("clawback").run(&env, || airdrop.contract().clawback(&airdrop.admin));
}

#[test]
fn initialize_populates_only_instance_storage() {
    let airdrop = Airdrop::deployed(&[1_000 * ONE, 2_000 * ONE]);
    let env = airdrop.ctx.env.clone();
    let before = StorageSnapshot::capture(&env, &airdrop.contract_id);

    airdrop.contract().initialize(&airdrop.config);

    let diff = before.diff(&StorageSnapshot::capture(&env, &airdrop.contract_id));
    // Config, total claimed, total clawed back, and the clawed-back flag.
    assert_eq!(diff.added().len(), 4, "added: {:?}", diff.added());
    assert!(diff.removed().is_empty());
    assert_storage_tier_count!(&env, &airdrop.contract_id, {
        instance: 4,
        persistent: 0,
        temporary: 0,
    });
}

#[test]
fn a_claim_adds_one_persistent_bitmap_word() {
    let airdrop = Airdrop::new();
    let env = airdrop.ctx.env.clone();
    let before = StorageSnapshot::capture(&env, &airdrop.contract_id);

    airdrop.claim(0);

    let diff = before.diff(&StorageSnapshot::capture(&env, &airdrop.contract_id));
    assert_eq!(diff.added().len(), 1, "added: {:?}", diff.added());
    assert!(diff.removed().is_empty());
    assert!(!diff.modified().is_empty());
    assert_storage_tier_count!(&env, &airdrop.contract_id, {
        instance: 4,
        persistent: 1,
        temporary: 0,
    });
}

#[test]
fn claims_in_the_same_word_reuse_one_persistent_entry() {
    let airdrop = Airdrop::new();
    let env = airdrop.ctx.env.clone();
    airdrop.claim(0);
    let before = StorageSnapshot::capture(&env, &airdrop.contract_id);

    airdrop.claim(1);

    let diff = before.diff(&StorageSnapshot::capture(&env, &airdrop.contract_id));
    assert!(diff.added().is_empty(), "added: {:?}", diff.added());
    assert!(diff.removed().is_empty());
    assert!(!diff.modified().is_empty());
    assert_eq!(airdrop.contract().bitmap_word(&0), 0b11);
    assert_storage_tier_count!(&env, &airdrop.contract_id, {
        instance: 4,
        persistent: 1,
        temporary: 0,
    });
}

#[test]
fn claims_in_a_new_word_add_another_persistent_entry() {
    let amounts = std::vec![1_000 * ONE; 33];
    let airdrop = Airdrop::with_amounts(&amounts);
    let env = airdrop.ctx.env.clone();

    airdrop.claim(0);
    assert_storage_tier_count!(&env, &airdrop.contract_id, {
        instance: 4,
        persistent: 1,
        temporary: 0,
    });

    airdrop.claim(32);
    assert_storage_tier_count!(&env, &airdrop.contract_id, {
        instance: 4,
        persistent: 2,
        temporary: 0,
    });
}

#[test]
fn clawback_rewrites_instance_counters_in_place() {
    let mut airdrop = Airdrop::new();
    let env = airdrop.ctx.env.clone();
    airdrop.claim(0);
    airdrop.expire_claims();
    let before = StorageSnapshot::capture(&env, &airdrop.contract_id);

    airdrop.contract().clawback(&airdrop.admin);

    let diff = before.diff(&StorageSnapshot::capture(&env, &airdrop.contract_id));
    assert!(diff.added().is_empty(), "added: {:?}", diff.added());
    assert!(diff.removed().is_empty());
    assert!(!diff.modified().is_empty());
    assert_storage_tier_count!(&env, &airdrop.contract_id, {
        instance: 4,
        persistent: 1,
        temporary: 0,
    });
}

#[test]
fn storage_uses_only_instance_and_persistent_tiers() {
    let mut airdrop = Airdrop::new();
    let env = airdrop.ctx.env.clone();
    airdrop.claim(0);
    airdrop.expire_claims();
    airdrop.contract().clawback(&airdrop.admin);

    assert_storage_tier_count!(&env, &airdrop.contract_id, {
        instance: 4,
        persistent: 1,
        temporary: 0,
    });
    let snapshot = StorageSnapshot::capture(&env, &airdrop.contract_id);
    assert!(snapshot
        .in_tier(soroban_testkit_core::storage::StorageTier::Temporary)
        .is_empty());
}

#[test]
fn fragmentation_report_covers_the_airdrop_storage() {
    let airdrop = Airdrop::new();
    let env = airdrop.ctx.env.clone();
    airdrop.claim(0);
    airdrop.claim(1);

    let report = StorageFragmentationAnalyzer::new()
        .with_overhead_threshold(0.5)
        .with_stroop_rate_per_byte(100)
        .analyze(&env, &airdrop.contract_id);

    assert!(!report.entries.is_empty());
    assert!(report.total_bytes > 0);
    assert!(report.to_markdown().contains("## Tier Breakdown"));
}

#[test]
fn claims_extend_the_bitmap_ttl() {
    let airdrop = Airdrop::new();
    let env = airdrop.ctx.env.clone();
    airdrop.claim(0);

    let key = Airdrop::bitmap_key(0);
    let before = TtlInspector::persistent(&env, &airdrop.contract_id, &key);
    assert!(before.is_live());
    assert!(before.ttl() >= TTL_THRESHOLD);
    assert!(before.ttl() <= TTL_EXTEND_TO);
    let first_live_until = before.live_until_ledger;

    // Move the ledger to 500 ledgers before the word expires: below the
    // threshold, so the next claim in the same word must extend it.
    env.ledger().set_sequence_number(first_live_until - 500);
    airdrop.claim(1);

    let after = TtlInspector::persistent(&env, &airdrop.contract_id, &key);
    assert!(after.is_live());
    assert!(after.ttl() >= TTL_THRESHOLD);
    assert!(
        after.live_until_ledger > first_live_until,
        "claim should extend the bitmap word from {first_live_until} to a later ledger, got {}",
        after.live_until_ledger
    );
    assert!(!after.needs_extension(TTL_THRESHOLD));
    assert_eq!(after.ttl(), TTL_EXTEND_TO);
}

#[test]
fn initialize_extends_the_instance_ttl() {
    let airdrop = Airdrop::deployed(&[1_000 * ONE]);
    let env = airdrop.ctx.env.clone();
    airdrop.contract().initialize(&airdrop.config);

    let ttl = TtlInspector::instance(&env, &airdrop.contract_id);
    assert!(ttl.is_live());
    assert!(ttl.ttl() >= TTL_THRESHOLD);
    assert!(!ttl.needs_extension(TTL_THRESHOLD));
}

fn baseline_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("budget.json")
}

#[test]
fn committed_budget_baseline_loads_and_covers_the_hot_paths() {
    let committed = BudgetBaseline::load(&baseline_path())
        .expect("examples/merkle_airdrop/budget.json must exist and parse");

    assert_eq!(committed.len(), 3);
    assert_eq!(
        committed
            .cases()
            .map(|(case, _)| case)
            .collect::<Vec<&str>>(),
        ["claim", "clawback", "initialize"]
    );

    for (case, cost) in committed.cases() {
        assert!(
            cost.cpu_insns > 0 && cost.mem_bytes > 0,
            "case {case} must record positive CPU and memory costs"
        );
    }

    let round_tripped = BudgetBaseline::parse(&committed.to_json_string())
        .expect("serialized baseline must parse cleanly");
    assert_eq!(round_tripped, committed);
}

fn hot_paths() -> [(&'static str, BudgetSnapshot); 3] {
    let initialize = Airdrop::deployed(&[1_000 * ONE, 2_000 * ONE]);
    initialize.contract().initialize(&initialize.config);
    let initialize_cost = BudgetSnapshot::last_invocation(&initialize.ctx.env);

    let airdrop = Airdrop::new();
    airdrop.claim(0);
    let claim_cost = BudgetSnapshot::last_invocation(&airdrop.ctx.env);

    let mut clawback = Airdrop::new();
    clawback.claim(0);
    clawback.expire_claims();
    clawback.contract().clawback(&clawback.admin);
    let clawback_cost = BudgetSnapshot::last_invocation(&clawback.ctx.env);

    [
        ("initialize", initialize_cost),
        ("claim", claim_cost),
        ("clawback", clawback_cost),
    ]
}

fn report(case: &str, cost: &BudgetSnapshot, recorded: &BudgetSnapshot) {
    let metrics = [
        (BudgetMetric::Cpu, cost.cpu_insns, recorded.cpu_insns),
        (BudgetMetric::Memory, cost.mem_bytes, recorded.mem_bytes),
    ];
    for (metric, actual, start) in metrics {
        let drift = if start == 0 {
            0.0
        } else {
            (actual as f64 - start as f64) * 100.0 / start as f64
        };
        println!(
            "BUDGET_SUMMARY case={case} metric={} actual={actual} baseline={start} drift={drift:+.2}%",
            metric.as_str()
        );
    }
}

#[test]
#[ignore = "rewrites examples/merkle_airdrop/budget.json — run it deliberately, then commit the file"]
fn budget_baseline_records_current_costs() {
    let mut baseline = BudgetBaseline::new();
    for (case, cost) in hot_paths() {
        baseline.record(case, cost);
    }

    baseline.save(&baseline_path()).unwrap();
    println!("{}", baseline.to_json_string());
}

#[test]
#[ignore = "enforced on a pinned runner against examples/merkle_airdrop/budget.json"]
fn budget_baseline_rejects_drifted_costs() {
    let recorded = BudgetBaseline::load(&baseline_path()).expect(
        "examples/merkle_airdrop/budget.json is missing; run budget_baseline_records_current_costs",
    );

    let tolerance = std::env::var("TESTKIT_BUDGET_TOLERANCE")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(10);

    let mut breaches = Vec::new();
    for (case, cost) in hot_paths() {
        match recorded.get(case) {
            Some(start) => {
                report(case, &cost, &start);
                breaches.extend(
                    recorded
                        .guard(case)
                        .tolerance_percent(tolerance)
                        .violations(&cost),
                );
            }
            None => println!("BUDGET_SUMMARY case={case} status=unrecorded"),
        }
    }

    if !breaches.is_empty() {
        let lines = breaches
            .iter()
            .map(|breach| breach.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        panic!("budget drifted past {tolerance}%:\n{lines}");
    }
}
