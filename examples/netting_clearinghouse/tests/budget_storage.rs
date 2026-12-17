mod common;
use common::*;
use soroban_testkit_core::budget::{BudgetBaseline, BudgetGuard, BudgetSnapshot};
use soroban_testkit_core::storage::{StorageSnapshot, StorageTier};
use std::path::{Path, PathBuf};

const CPU_CEILING: u64 = 50_000_000;
const MEM_CEILING: u64 = 10_000_000;
const BASELINE_TOLERANCE_PERCENT: u64 = 10;
fn baseline_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("budget.json")
}

fn measure_cases() -> Vec<(&'static str, BudgetSnapshot)> {
    let fx = NettingFixture::new();
    fx.client()
        .submit_obligation(&fx.a, &fx.b, &fx.token, &(10 * ONE));
    let submit = BudgetSnapshot::last_invocation(&fx.env);

    let fx = NettingFixture::new();
    fx.client()
        .submit_obligation(&fx.a, &fx.b, &fx.token, &(100 * ONE));
    fx.client()
        .submit_obligation(&fx.b, &fx.a, &fx.token, &(40 * ONE));
    let participants = soroban_sdk::vec![&fx.env, fx.a.clone(), fx.b.clone()];
    fx.client().settle(&fx.token, &participants);
    let settle = BudgetSnapshot::last_invocation(&fx.env);

    let fx = NettingFixture::new();
    fx.client()
        .submit_obligation(&fx.a, &fx.b, &fx.token, &(100 * ONE));
    fx.client().net_position(&fx.a, &fx.token);
    let net = BudgetSnapshot::last_invocation(&fx.env);
    vec![
        ("submit_obligation", submit),
        ("settle", settle),
        ("net_position", net),
    ]
}

#[test]
fn hot_paths_stay_inside_budget_ceiling() {
    let fx = NettingFixture::new();
    let env = &fx.env;
    let guard = |case: &str| {
        BudgetGuard::new(case)
            .cpu_ceiling(CPU_CEILING)
            .mem_ceiling(MEM_CEILING)
    };
    guard("submit").run(env, || {
        fx.client()
            .submit_obligation(&fx.a, &fx.b, &fx.token, &(10 * ONE));
    });
    guard("net_position").run(env, || {
        fx.client().net_position(&fx.a, &fx.token);
    });
    let participants = soroban_sdk::vec![&fx.env, fx.a.clone(), fx.b.clone()];
    guard("settle").run(env, || {
        fx.client().settle(&fx.token, &participants);
    });
}

#[test]
fn committed_budget_baseline_covers_hot_paths() {
    let committed = BudgetBaseline::load(&baseline_path()).expect("budget.json must exist");
    assert_eq!(committed.len(), 3);
    for (case, cost) in measure_cases() {
        committed
            .guard(case)
            .cpu_ceiling(CPU_CEILING)
            .mem_ceiling(MEM_CEILING)
            .tolerance_percent(BASELINE_TOLERANCE_PERCENT)
            .assert_within(&cost);
    }
}

#[test]
fn obligation_is_persistent_storage() {
    let fx = NettingFixture::new();
    fx.client()
        .submit_obligation(&fx.a, &fx.b, &fx.token, &(10 * ONE));
    let entries = StorageSnapshot::capture(&fx.env, &fx.id);
    let e = entries
        .entries()
        .iter()
        .find(|e| e.key.contains("Obligation"))
        .expect("obligation entry");
    assert_eq!(e.tier, StorageTier::Persistent);
}

#[test]
fn submit_adds_entries() {
    let fx = NettingFixture::new();
    let before = StorageSnapshot::capture(&fx.env, &fx.id);
    fx.client()
        .submit_obligation(&fx.a, &fx.b, &fx.token, &(10 * ONE));
    let after = StorageSnapshot::capture(&fx.env, &fx.id);
    let diff = before.diff(&after);
    assert!(!diff.added().is_empty(), "{diff:?}");
}

#[test]
fn view_does_not_write_storage() {
    let fx = NettingFixture::new();
    fx.client()
        .submit_obligation(&fx.a, &fx.b, &fx.token, &(10 * ONE));
    let before = StorageSnapshot::capture(&fx.env, &fx.id);
    let _ = fx.client().net_position(&fx.a, &fx.token);
    let _ = fx.client().get_obligation(&0);
    before.assert_unchanged(&StorageSnapshot::capture(&fx.env, &fx.id));
}

#[test]
fn instance_tier_holds_admin_and_settlement_flag() {
    let fx = NettingFixture::new();
    let entries = StorageSnapshot::capture(&fx.env, &fx.id);
    let admin = entries
        .entries()
        .iter()
        .find(|e| e.key.contains("Admin"))
        .expect("admin entry");
    assert_eq!(admin.tier, StorageTier::Instance);
    let settled = entries
        .entries()
        .iter()
        .find(|e| e.key.contains("Settled"))
        .expect("settled flag entry");
    assert_eq!(settled.tier, StorageTier::Instance);
}

#[test]
fn obligation_ids_are_persistent_storage() {
    let fx = NettingFixture::new();
    fx.client()
        .submit_obligation(&fx.a, &fx.b, &fx.token, &(10 * ONE));
    let entries = StorageSnapshot::capture(&fx.env, &fx.id);
    let ids = entries
        .entries()
        .iter()
        .find(|e| e.key.contains("ObligationIds"))
        .expect("ids entry");
    assert_eq!(ids.tier, StorageTier::Persistent);
}

#[test]
fn settle_updates_obligation_and_settlement_flag() {
    let fx = NettingFixture::new();
    fx.client()
        .submit_obligation(&fx.a, &fx.b, &fx.token, &(10 * ONE));
    let before = StorageSnapshot::capture(&fx.env, &fx.id);
    let participants = soroban_sdk::vec![&fx.env, fx.a.clone(), fx.b.clone()];
    fx.client().settle(&fx.token, &participants);
    let after = StorageSnapshot::capture(&fx.env, &fx.id);
    let diff = before.diff(&after);
    assert!(!diff.modified().is_empty(), "{diff:?}");
    assert!(fx.client().get_obligation(&0).settled);
}

#[test]
#[ignore = "regenerate budget.json when metrics drift"]
fn record_budget_baseline() {
    let mut baseline = BudgetBaseline::new();
    for (case, cost) in measure_cases() {
        baseline.record(case, cost);
    }
    baseline
        .save(&baseline_path())
        .expect("budget baseline should be written");
}
