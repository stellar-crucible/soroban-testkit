mod common;

use std::path::{Path, PathBuf};

use common::*;
use soroban_testkit_core::budget::{BudgetBaseline, BudgetGuard, BudgetSnapshot};
use soroban_testkit_core::storage::{StorageSnapshot, StorageTier};

const CPU_CEILING: u64 = 50_000_000;
const MEM_CEILING: u64 = 10_000_000;
const BASELINE_TOLERANCE_PERCENT: u64 = 10;

fn baseline_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("budget.json")
}

fn measure_cases() -> Vec<(&'static str, BudgetSnapshot)> {
    let fx = DelegationFixture::new();
    fx.client().stake(&fx.alice, &(100 * ONE));
    let stake = BudgetSnapshot::last_invocation(&fx.env);

    let fx = DelegationFixture::new();
    fx.client().stake(&fx.alice, &(100 * ONE));
    fx.client().report_reward(&(10 * ONE));
    let report = BudgetSnapshot::last_invocation(&fx.env);

    let fx = DelegationFixture::new();
    fx.client().stake(&fx.alice, &(100 * ONE));
    fx.client().request_unbond(&fx.alice, &(50 * ONE));
    let unbond = BudgetSnapshot::last_invocation(&fx.env);

    vec![
        ("stake", stake),
        ("report_reward", report),
        ("request_unbond", unbond),
    ]
}

#[test]
fn hot_paths_stay_inside_budget_ceiling() {
    let fx = DelegationFixture::new();
    let env = &fx.env;
    let guard = |case: &str| {
        BudgetGuard::new(case)
            .cpu_ceiling(CPU_CEILING)
            .mem_ceiling(MEM_CEILING)
    };

    guard("stake").run(env, || {
        fx.client().stake(&fx.alice, &(100 * ONE));
    });
    guard("report_reward").run(env, || {
        fx.client().report_reward(&(10 * ONE));
    });
    guard("request_unbond").run(env, || {
        fx.client().request_unbond(&fx.alice, &(10 * ONE));
    });
    fx.advance(UNBOND_DELAY);
    guard("claim_unbond").run(env, || {
        fx.client().claim_unbond(&fx.alice);
    });
}

#[test]
fn committed_budget_baseline_covers_hot_paths() {
    let committed = BudgetBaseline::load(&baseline_path())
        .expect("examples/validator_delegation/budget.json must exist and parse");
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
fn delegation_is_persistent_storage() {
    let fx = DelegationFixture::new();
    fx.client().stake(&fx.alice, &(10 * ONE));
    let entries = StorageSnapshot::capture(&fx.env, &fx.id);
    let e = entries
        .entries()
        .iter()
        .find(|e| e.key.contains("Delegation"))
        .expect("delegation entry");
    assert_eq!(e.tier, StorageTier::Persistent);
}

#[test]
fn stake_adds_one_delegation_entry() {
    let fx = DelegationFixture::new();
    let before = StorageSnapshot::capture(&fx.env, &fx.id);
    fx.client().stake(&fx.alice, &(10 * ONE));
    let after = StorageSnapshot::capture(&fx.env, &fx.id);
    let diff = before.diff(&after);
    assert_eq!(diff.added().len(), 1, "{diff:?}");
}

#[test]
fn unbond_request_adds_unbonding_entry() {
    let fx = DelegationFixture::new();
    fx.client().stake(&fx.alice, &(10 * ONE));
    let before = StorageSnapshot::capture(&fx.env, &fx.id);
    fx.client().request_unbond(&fx.alice, &(5 * ONE));
    let after = StorageSnapshot::capture(&fx.env, &fx.id);
    let diff = before.diff(&after);
    assert_eq!(diff.added().len(), 1, "{diff:?}");
}

#[test]
fn view_does_not_write_storage() {
    let fx = DelegationFixture::new();
    fx.client().stake(&fx.alice, &(10 * ONE));
    let before = StorageSnapshot::capture(&fx.env, &fx.id);
    let _ = fx.client().delegator_balance(&fx.alice);
    let _ = fx.client().delegation(&fx.alice);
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
