mod common;
use common::Fixture;
use soroban_testkit_core::{
    budget::{BudgetBaseline, BudgetGuard, BudgetSnapshot},
    storage::{StorageSnapshot, StorageTier},
};
use std::path::PathBuf;
fn path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("budget.json")
}
fn measure() -> BudgetSnapshot {
    let f = Fixture::new();
    f.init();
    f.hot();
    BudgetSnapshot::last_invocation(&f.ctx.env)
}

#[test]
#[ignore = "Regenerate measured costs after intentional contract changes"]
fn record_budget_baseline() {
    let mut baseline = BudgetBaseline::new();
    baseline.record("rate_limited_treasury", measure());
    baseline.save(&path()).unwrap();
}

#[test]
fn stays_within_baseline() {
    BudgetBaseline::load(&path())
        .unwrap()
        .guard("rate_limited_treasury")
        .tolerance_percent(25)
        .assert_within(&measure());
}

#[test]
fn bounds_cpu() {
    let f = Fixture::new();
    f.init();
    BudgetGuard::new("rate_limited_treasury")
        .cpu_ceiling(10_000_000)
        .run(&f.ctx.env, || f.hot());
}

#[test]
fn meters_memory() {
    assert!(measure().mem_bytes > 0);
}

#[test]
fn keeps_configuration_in_instance() {
    let f = Fixture::new();
    f.init();
    let storage = StorageSnapshot::capture(&f.ctx.env, &f.id);
    assert!(!storage.in_tier(StorageTier::Instance).is_empty());
}

#[test]
fn avoids_temporary_balances() {
    let f = Fixture::new();
    f.init();
    f.hot();
    let storage = StorageSnapshot::capture(&f.ctx.env, &f.id);
    assert!(storage.in_tier(StorageTier::Temporary).is_empty());
}
