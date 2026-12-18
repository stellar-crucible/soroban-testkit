//! soroban-testkit-core: budget ceilings, baseline, and persistent share storage.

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
    fx.fund_alice(100 * ONE);
    fx.env.cost_estimate().budget().reset_unlimited();
    fx.client().deposit(&fx.alice, &(100 * ONE));
    let deposit = BudgetSnapshot::last_invocation(&fx.env);

    let fx = Fixture::new();
    fx.fund_alice(100 * ONE);
    fx.env.cost_estimate().budget().reset_unlimited();
    fx.client().mint(&fx.alice, &(1_000_000));
    let mint = BudgetSnapshot::last_invocation(&fx.env);

    let fx = Fixture::new();
    fx.deposit_alice(100 * ONE);
    fx.harvest(10 * ONE);
    fx.env.cost_estimate().budget().reset_unlimited();
    fx.client().withdraw(&fx.alice, &(10 * ONE));
    let withdraw = BudgetSnapshot::last_invocation(&fx.env);

    let fx = Fixture::new();
    fx.deposit_alice(100 * ONE);
    fx.harvest(10 * ONE);
    fx.env.cost_estimate().budget().reset_unlimited();
    fx.client().redeem(&fx.alice, &(10 * ONE));
    let redeem = BudgetSnapshot::last_invocation(&fx.env);

    vec![
        ("deposit", deposit),
        ("mint", mint),
        ("withdraw", withdraw),
        ("redeem", redeem),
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
    fx.fund_alice(100 * ONE);
    guard("deposit").run(env, || {
        fx.client().deposit(&fx.alice, &(50 * ONE));
    });
    guard("mint").run(env, || {
        fx.client().mint(&fx.alice, &(1_000_000));
    });
    fx.harvest(10 * ONE);
    guard("withdraw").run(env, || {
        fx.client().withdraw(&fx.alice, &(5 * ONE));
    });
    guard("redeem").run(env, || {
        fx.client().redeem(&fx.alice, &(1_000_000));
    });
}

#[test]
fn committed_budget_baseline_matches_hot_paths() {
    let committed =
        BudgetBaseline::load(&baseline_path()).expect("examples/tokenized_vault/budget.json");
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
    fx.deposit_alice(10 * ONE);
    fx.env.cost_estimate().budget().reset_unlimited();
    fx.client().preview_deposit(&(10 * ONE));
    let read = BudgetSnapshot::last_invocation(&fx.env);
    fx.fund_alice(10 * ONE);
    fx.client().deposit(&fx.alice, &(10 * ONE));
    let write = BudgetSnapshot::last_invocation(&fx.env);
    assert!(read.cpu_insns < write.cpu_insns);
}

#[test]
fn deposit_creates_one_persistent_share_entry() {
    let fx = Fixture::new();
    let before = StorageSnapshot::capture(&fx.env, &fx.vault);
    fx.deposit_alice(10 * ONE);
    let diff = before.diff(&StorageSnapshot::capture(&fx.env, &fx.vault));
    assert_eq!(diff.added().len(), 1, "{diff:?}");
    assert!(diff.removed().is_empty());
    assert_storage_tier!(
        &fx.env,
        &fx.vault,
        "[ShareBalance*",
        StorageTier::Persistent
    );
    assert_storage_tier_count!(&fx.env, fx.vault, persistent = 1, temporary = 0);
}

#[test]
fn each_depositor_gets_a_persistent_entry() {
    let fx = Fixture::new();
    fx.deposit_alice(10 * ONE);
    fx.fund_bob(10 * ONE);
    fx.client().deposit(&fx.bob, &(10 * ONE));
    assert_storage_tier_count!(&fx.env, fx.vault, persistent = 2);
    assert_eq!(
        fx.client().total_shares(),
        fx.client().share_balance(&fx.alice) + fx.client().share_balance(&fx.bob)
    );
}

#[test]
fn full_redeem_removes_the_share_entry() {
    let fx = Fixture::new();
    let shares = fx.deposit_alice(10 * ONE);
    fx.client().redeem(&fx.alice, &shares);
    assert_storage_tier_count!(&fx.env, fx.vault, persistent = 0);
    assert_eq!(fx.client().share_balance(&fx.alice), 0);
}

#[test]
fn second_deposit_modifies_existing_share_entry() {
    let fx = Fixture::new();
    fx.fund_alice(100 * ONE);
    fx.client().deposit(&fx.alice, &(10 * ONE));
    let before = StorageSnapshot::capture(&fx.env, &fx.vault);
    fx.client().deposit(&fx.alice, &(10 * ONE));
    let diff = before.diff(&StorageSnapshot::capture(&fx.env, &fx.vault));
    assert!(diff.added().is_empty());
    assert!(diff.removed().is_empty());
    assert!(!diff.modified().is_empty());
}

#[test]
fn harvest_only_updates_asset_balance_no_share_entries() {
    let fx = Fixture::new();
    fx.deposit_alice(100 * ONE);
    let before = StorageSnapshot::capture(&fx.env, &fx.vault);
    fx.harvest(10 * ONE);
    let after = StorageSnapshot::capture(&fx.env, &fx.vault);
    let diff = before.diff(&after);
    assert!(diff.added().is_empty());
    assert!(diff.removed().is_empty());
    assert!(!after.in_tier(StorageTier::Instance).is_empty());
}

#[test]
fn storage_snapshot_has_instance_entries() {
    let fx = Fixture::new();
    let snap = StorageSnapshot::capture(&fx.env, &fx.vault);
    assert!(!snap.in_tier(StorageTier::Instance).is_empty());
    assert!(snap.in_tier(StorageTier::Temporary).is_empty());
}

#[test]
fn budget_snapshot_diff_reports_heavier_call() {
    let fx = Fixture::new();
    fx.deposit_alice(100 * ONE);
    fx.env.cost_estimate().budget().reset_unlimited();
    fx.client().preview_redeem(&(1_000_000));
    let read = BudgetSnapshot::last_invocation(&fx.env);
    fx.env.cost_estimate().budget().reset_unlimited();
    fx.client().redeem(&fx.alice, &(1_000_000));
    let write = BudgetSnapshot::last_invocation(&fx.env);
    let diff = read.diff(&write);
    assert!(diff.cpu_insns > 0, "{diff:?}");
    assert!(diff.mem_bytes > 0, "{diff:?}");
}

#[test]
#[ignore = "rewrites examples/tokenized_vault/budget.json — run it deliberately, then commit the file"]
fn budget_baseline_records_current_costs() {
    let mut baseline = BudgetBaseline::new();
    for (case, cost) in measure_cases() {
        baseline.record(case, cost);
    }
    baseline.save(&baseline_path()).unwrap();
    println!("{}", baseline.to_json_string());
}
