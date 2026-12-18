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
    let fx = LbpFixture::new();
    fx.client()
        .swap_quote_for_project(&fx.buyer, &(100 * ONE), &0);
    let swap_buy = BudgetSnapshot::last_invocation(&fx.env);

    let fx = LbpFixture::new();
    fx.client()
        .swap_project_for_quote(&fx.seller, &(100 * ONE), &0);
    let swap_sell = BudgetSnapshot::last_invocation(&fx.env);

    let fx = LbpFixture::new();
    fx.set_time(START + DURATION);
    fx.client().close();
    let close = BudgetSnapshot::last_invocation(&fx.env);
    vec![
        ("swap_quote_for_project", swap_buy),
        ("swap_project_for_quote", swap_sell),
        ("close", close),
    ]
}

#[test]
fn hot_paths_stay_inside_budget_ceiling() {
    let fx = LbpFixture::new();
    let env = &fx.env;
    let guard = |case: &str| {
        BudgetGuard::new(case)
            .cpu_ceiling(CPU_CEILING)
            .mem_ceiling(MEM_CEILING)
    };
    guard("swap_buy").run(env, || {
        fx.client()
            .swap_quote_for_project(&fx.buyer, &(10 * ONE), &0);
    });
    guard("swap_sell").run(env, || {
        fx.client()
            .swap_project_for_quote(&fx.seller, &(10 * ONE), &0);
    });
    fx.set_time(START + DURATION);
    guard("close").run(env, || {
        fx.client().close();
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
fn pool_is_instance_storage() {
    let fx = LbpFixture::new();
    let entries = StorageSnapshot::capture(&fx.env, &fx.id);
    // instance storage is represented; at least pool entry exists
    assert!(entries
        .entries()
        .iter()
        .any(|e| matches!(e.tier, StorageTier::Instance)));
}

#[test]
fn swap_does_not_add_storage_entries() {
    let fx = LbpFixture::new();
    let before = StorageSnapshot::capture(&fx.env, &fx.id);
    fx.client()
        .swap_quote_for_project(&fx.buyer, &(10 * ONE), &0);
    let after = StorageSnapshot::capture(&fx.env, &fx.id);
    let diff = before.diff(&after);
    assert!(diff.added().is_empty(), "{diff:?}");
    assert!(diff.removed().is_empty(), "{diff:?}");
}

#[test]
fn view_does_not_write_storage() {
    let fx = LbpFixture::new();
    let before = StorageSnapshot::capture(&fx.env, &fx.id);
    let _ = fx.client().current_project_weight();
    let _ = fx.client().current_price();
    let _ = fx.client().pool();
    before.assert_unchanged(&StorageSnapshot::capture(&fx.env, &fx.id));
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
