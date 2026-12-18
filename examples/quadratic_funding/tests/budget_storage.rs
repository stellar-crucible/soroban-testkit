//! soroban-testkit-core: budget ceilings, committed baseline, and storage tiers.

mod common;

use std::path::{Path, PathBuf};

use common::{Fixture, ONE, POOL};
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
    fx.fund_donor_a(100 * ONE);
    fx.env.cost_estimate().budget().reset_unlimited();
    fx.client().register_project(&fx.owner_a, &3u32);
    let register = BudgetSnapshot::last_invocation(&fx.env);

    let fx = Fixture::new();
    fx.fund_donor_a(100 * ONE);
    fx.env.cost_estimate().budget().reset_unlimited();
    fx.client().donate(&fx.donor_a, &1u32, &(100 * ONE));
    let donate = BudgetSnapshot::last_invocation(&fx.env);

    let fx = Fixture::new();
    fx.pledge(&fx.donor_a, 1, 100 * ONE);
    fx.pledge(&fx.donor_b, 2, 25 * ONE);
    fx.close_round();
    fx.env.cost_estimate().budget().reset_unlimited();
    fx.client().finalize();
    let finalize = BudgetSnapshot::last_invocation(&fx.env);

    let fx = Fixture::new();
    fx.pledge(&fx.donor_a, 1, 100 * ONE);
    fx.pledge(&fx.donor_b, 2, 25 * ONE);
    fx.finalize();
    fx.env.cost_estimate().budget().reset_unlimited();
    fx.client().claim(&1u32);
    let claim = BudgetSnapshot::last_invocation(&fx.env);

    vec![
        ("register_project", register),
        ("donate", donate),
        ("finalize", finalize),
        ("claim", claim),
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

    guard("register_project").run(env, || {
        fx.client().register_project(&fx.owner_a, &3u32);
    });
    fx.fund_donor_a(100 * ONE);
    guard("donate").run(env, || {
        fx.client().donate(&fx.donor_a, &1u32, &(100 * ONE));
    });
    fx.close_round();
    guard("finalize").run(env, || {
        fx.client().finalize();
    });
    guard("claim").run(env, || {
        fx.client().claim(&1u32);
    });
}

#[test]
fn committed_budget_baseline_matches_hot_paths() {
    let committed =
        BudgetBaseline::load(&baseline_path()).expect("examples/quadratic_funding/budget.json");
    assert_eq!(committed.len(), 4);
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
    fx.pledge(&fx.donor_a, 1, 100 * ONE);
    fx.env.cost_estimate().budget().reset_unlimited();
    fx.client().project(&1u32);
    let read = BudgetSnapshot::last_invocation(&fx.env);
    fx.fund(&fx.donor_b, 10 * ONE);
    fx.client().donate(&fx.donor_b, &1u32, &(10 * ONE));
    let write = BudgetSnapshot::last_invocation(&fx.env);
    assert!(read.cpu_insns < write.cpu_insns);
}

#[test]
fn register_project_creates_persistent_entry() {
    let fx = Fixture::new();
    fx.client().register_project(&fx.owner_a, &3u32);
    assert_storage_tier!(&fx.env, &fx.contract, "[Project,*", StorageTier::Persistent);
    assert_storage_tier_count!(&fx.env, fx.contract, persistent = 3);
}

#[test]
fn donation_creates_persistent_donation_entry() {
    let fx = Fixture::new();
    fx.pledge(&fx.donor_a, 1, 100 * ONE);
    assert_storage_tier!(&fx.env, &fx.contract, "[Donation*", StorageTier::Persistent);
    assert_storage_tier_count!(&fx.env, fx.contract, persistent = 3);
    let snap = StorageSnapshot::capture(&fx.env, &fx.contract);
    assert_eq!(snap.in_tier(StorageTier::Temporary).len(), 0);
}

#[test]
fn repeated_donation_modifies_existing_entries() {
    let fx = Fixture::new();
    fx.fund_donor_a(100 * ONE);
    fx.client().donate(&fx.donor_a, &1u32, &(10 * ONE));
    let before = StorageSnapshot::capture(&fx.env, &fx.contract);
    fx.client().donate(&fx.donor_a, &1u32, &(10 * ONE));
    let diff = before.diff(&StorageSnapshot::capture(&fx.env, &fx.contract));
    assert!(diff.added().is_empty());
    assert!(diff.removed().is_empty());
    assert!(!diff.modified().is_empty());
}

#[test]
fn finalize_updates_projects_without_removing_entries() {
    let fx = Fixture::new();
    fx.pledge(&fx.donor_a, 1, 100 * ONE);
    fx.pledge(&fx.donor_b, 2, 25 * ONE);
    let before = StorageSnapshot::capture(&fx.env, &fx.contract);
    fx.finalize();
    let diff = before.diff(&StorageSnapshot::capture(&fx.env, &fx.contract));
    // Finalize records totals in instance storage and updates both projects.
    assert!(diff.removed().is_empty());
    assert!(!diff.modified().is_empty());
    assert_eq!(POOL, fx.client().round().matching_pool);
}

#[test]
fn claim_flags_project_but_keeps_audit_trail() {
    let fx = Fixture::new();
    fx.pledge(&fx.donor_a, 1, 100 * ONE);
    fx.pledge(&fx.donor_b, 2, 25 * ONE);
    fx.finalize();
    let before = StorageSnapshot::capture(&fx.env, &fx.contract);
    fx.client().claim(&1u32);
    let diff = before.diff(&StorageSnapshot::capture(&fx.env, &fx.contract));
    assert!(diff.added().is_empty());
    assert!(diff.removed().is_empty());
    assert_eq!(diff.modified().len(), 1);
    assert!(fx.client().project(&1u32).unwrap().claimed);
}

#[test]
fn storage_snapshot_has_instance_entries() {
    let fx = Fixture::new();
    let snap = StorageSnapshot::capture(&fx.env, &fx.contract);
    assert!(!snap.in_tier(StorageTier::Instance).is_empty());
}

#[test]
fn budget_snapshot_diff_reports_heavier_call() {
    let fx = Fixture::new();
    fx.pledge(&fx.donor_a, 1, 100 * ONE);
    fx.env.cost_estimate().budget().reset_unlimited();
    fx.client().project(&1u32);
    let read = BudgetSnapshot::last_invocation(&fx.env);
    fx.fund(&fx.donor_b, 100 * ONE);
    fx.env.cost_estimate().budget().reset_unlimited();
    fx.client().donate(&fx.donor_b, &1u32, &(10 * ONE));
    let write = BudgetSnapshot::last_invocation(&fx.env);
    let diff = read.diff(&write);
    assert!(diff.cpu_insns > 0, "{diff:?}");
    assert!(diff.mem_bytes > 0, "{diff:?}");
}

#[test]
#[ignore = "rewrites examples/quadratic_funding/budget.json — run it deliberately, then commit the file"]
fn budget_baseline_records_current_costs() {
    let mut baseline = BudgetBaseline::new();
    for (case, cost) in measure_cases() {
        baseline.record(case, cost);
    }
    baseline.save(&baseline_path()).unwrap();
    println!("{}", baseline.to_json_string());
}
