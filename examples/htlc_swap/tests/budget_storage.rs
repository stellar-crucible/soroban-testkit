//! soroban-testkit-core: budget ceilings, baseline, and storage tiers for HTLC.

mod common;

use std::path::{Path, PathBuf};

use common::{Fixture, ONE};
use soroban_testkit_assert::assert_storage_tier_count;
use soroban_testkit_core::assert_storage_tier;
use soroban_testkit_core::budget::{BudgetBaseline, BudgetGuard, BudgetSnapshot};
use soroban_testkit_core::storage::{StorageSnapshot, StorageTier};

const CPU_CEILING: u64 = 50_000_000;
const MEM_CEILING: u64 = 10_000_000;
const BASELINE_TOLERANCE_PERCENT: u64 = 10;

fn baseline_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("budget.json")
}

fn measure_cases() -> Vec<(&'static str, BudgetSnapshot)> {
    let fx = Fixture::new();
    fx.fund_sender(100 * ONE);
    fx.env.cost_estimate().budget().reset_unlimited();
    fx.client().create_swap(
        &1u64,
        &fx.sender,
        &fx.recipient,
        &fx.token,
        &(100 * ONE),
        &fx.hash,
        &common::EXPIRY,
    );
    let create = BudgetSnapshot::last_invocation(&fx.env);

    let fx = Fixture::new();
    fx.open(1, 100 * ONE);
    fx.env.cost_estimate().budget().reset_unlimited();
    fx.client().claim(&1u64, &fx.preimage);
    let claim = BudgetSnapshot::last_invocation(&fx.env);

    let fx = Fixture::new();
    fx.open(1, 100 * ONE);
    fx.expire();
    fx.env.cost_estimate().budget().reset_unlimited();
    fx.client().refund(&1u64);
    let refund = BudgetSnapshot::last_invocation(&fx.env);

    vec![
        ("create_swap", create),
        ("claim", claim),
        ("refund", refund),
    ]
}

#[test]
fn every_hot_path_stays_inside_a_transaction_ceiling() {
    let fx = Fixture::new();
    let env = &fx.env;
    let guard = |case: &str| {
        BudgetGuard::new(case)
            .cpu_ceiling(CPU_CEILING)
            .mem_ceiling(MEM_CEILING)
    };
    fx.fund_sender(200 * ONE);
    guard("create_swap").run(env, || {
        fx.client().create_swap(
            &1u64,
            &fx.sender,
            &fx.recipient,
            &fx.token,
            &(100 * ONE),
            &fx.hash,
            &common::EXPIRY,
        );
    });
    guard("claim").run(env, || {
        fx.client().claim(&1u64, &fx.preimage);
    });
    guard("create_swap_again").run(env, || {
        fx.client().create_swap(
            &2u64,
            &fx.sender,
            &fx.recipient,
            &fx.token,
            &(100 * ONE),
            &fx.hash,
            &common::EXPIRY,
        );
    });
    fx.expire();
    guard("refund").run(env, || {
        fx.client().refund(&2u64);
    });
}

#[test]
fn committed_budget_baseline_matches_hot_paths() {
    let committed = BudgetBaseline::load(&baseline_path()).expect("examples/htlc_swap/budget.json");
    assert_eq!(committed.len(), 3);
    for (case, cost) in measure_cases() {
        assert!(cost.cpu_insns > 0 && cost.mem_bytes > 0, "{case}");
        committed
            .guard(case)
            .cpu_ceiling(CPU_CEILING)
            .mem_ceiling(MEM_CEILING)
            .tolerance_percent(BASELINE_TOLERANCE_PERCENT)
            .assert_within(&cost);
    }
}

#[test]
fn view_costs_less_than_a_write() {
    let fx = Fixture::new();
    fx.open(1, 10 * ONE);
    fx.env.cost_estimate().budget().reset_unlimited();
    fx.client().swap(&1u64);
    let read = BudgetSnapshot::last_invocation(&fx.env);
    fx.open(2, 10 * ONE);
    let write = BudgetSnapshot::last_invocation(&fx.env);
    assert!(read.cpu_insns < write.cpu_insns);
}

#[test]
fn create_swap_writes_one_persistent_entry() {
    let fx = Fixture::new();
    let before = StorageSnapshot::capture(&fx.env, &fx.contract);
    fx.open(1, 10 * ONE);
    let after = StorageSnapshot::capture(&fx.env, &fx.contract);
    let diff = before.diff(&after);
    // One persistent Swap entry and the instance SwapCount entry.
    assert_eq!(diff.added().len(), 2, "{diff:?}");
    assert!(diff.removed().is_empty());
    assert_storage_tier!(&fx.env, &fx.contract, "[Swap,*", StorageTier::Persistent);
    assert_storage_tier_count!(&fx.env, fx.contract, persistent = 1, temporary = 0);
}

#[test]
fn each_swap_gets_its_own_persistent_entry() {
    let fx = Fixture::new();
    fx.open(1, 10 * ONE);
    fx.open(2, 20 * ONE);
    assert_storage_tier_count!(&fx.env, fx.contract, persistent = 2);
}

#[test]
fn claim_modifies_status_without_adding_entries() {
    let fx = Fixture::new();
    fx.open(1, 10 * ONE);
    let before = StorageSnapshot::capture(&fx.env, &fx.contract);
    fx.client().claim(&1u64, &fx.preimage);
    let diff = before.diff(&StorageSnapshot::capture(&fx.env, &fx.contract));
    assert!(diff.added().is_empty());
    assert!(diff.removed().is_empty());
    assert_eq!(diff.modified().len(), 1);
}

#[test]
fn refund_modifies_status_without_adding_entries() {
    let fx = Fixture::new();
    fx.open(1, 10 * ONE);
    fx.expire();
    let before = StorageSnapshot::capture(&fx.env, &fx.contract);
    fx.client().refund(&1u64);
    let diff = before.diff(&StorageSnapshot::capture(&fx.env, &fx.contract));
    assert!(diff.added().is_empty());
    assert!(diff.removed().is_empty());
    assert_eq!(diff.modified().len(), 1);
}

#[test]
fn storage_snapshot_has_instance_and_persistent_entries() {
    let fx = Fixture::new();
    fx.open(1, 10 * ONE);
    let snap = StorageSnapshot::capture(&fx.env, &fx.contract);
    assert!(!snap.in_tier(StorageTier::Instance).is_empty());
    assert!(!snap.in_tier(StorageTier::Persistent).is_empty());
    assert!(snap.in_tier(StorageTier::Temporary).is_empty());
}

#[test]
fn budget_snapshot_diff_reports_heavier_call() {
    let cases = measure_cases();
    let find = |name: &str| {
        cases
            .iter()
            .find(|(case, _)| *case == name)
            .map(|(_, cost)| *cost)
            .unwrap()
    };
    let create = find("create_swap");
    let claim = find("claim");
    let diff = claim.diff(&create);
    assert!(diff.cpu_insns != 0 || diff.mem_bytes != 0);
}

#[test]
#[ignore = "rewrites examples/htlc_swap/budget.json — run it deliberately, then commit the file"]
fn budget_baseline_records_current_costs() {
    let mut baseline = BudgetBaseline::new();
    for (case, cost) in measure_cases() {
        baseline.record(case, cost);
    }
    baseline.save(&baseline_path()).unwrap();
    println!("{}", baseline.to_json_string());
}
