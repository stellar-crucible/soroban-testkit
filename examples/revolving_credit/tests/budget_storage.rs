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
    let fx = CreditFixture::new();
    fx.approve_default();
    let approve_snap = BudgetSnapshot::last_invocation(&fx.env);

    let fx = CreditFixture::new();
    fx.approve_default();
    fx.client().draw(&fx.borrower, &(1_000 * ONE));
    let draw_snap = BudgetSnapshot::last_invocation(&fx.env);

    let fx = CreditFixture::new();
    fx.approve_default();
    fx.client().draw(&fx.borrower, &(1_000 * ONE));
    fx.client().repay(&fx.borrower, &(500 * ONE));
    let repay_snap = BudgetSnapshot::last_invocation(&fx.env);

    vec![
        ("approve_borrower", approve_snap),
        ("draw", draw_snap),
        ("repay", repay_snap),
    ]
}

#[test]
fn hot_paths_stay_inside_budget_ceiling() {
    let fx = CreditFixture::new();
    let env = &fx.env;
    let guard = |case: &str| {
        BudgetGuard::new(case)
            .cpu_ceiling(CPU_CEILING)
            .mem_ceiling(MEM_CEILING)
    };

    guard("approve_borrower").run(env, || {
        fx.approve_default();
    });
    guard("draw").run(env, || {
        fx.client().draw(&fx.borrower, &(1_000 * ONE));
    });
    guard("accrue").run(env, || {
        fx.advance(DAY);
        fx.client().accrue(&fx.borrower);
    });
    guard("repay").run(env, || {
        fx.client().repay(&fx.borrower, &(500 * ONE));
    });
}

#[test]
fn committed_budget_baseline_covers_hot_paths() {
    let committed = BudgetBaseline::load(&baseline_path())
        .expect("examples/revolving_credit/budget.json must exist and parse");
    assert_eq!(committed.len(), 3);

    for (case, cost) in measure_cases() {
        assert!(
            cost.cpu_insns > 0 && cost.mem_bytes > 0,
            "{case} was metered"
        );
        committed
            .guard(case)
            .cpu_ceiling(CPU_CEILING)
            .mem_ceiling(MEM_CEILING)
            .tolerance_percent(BASELINE_TOLERANCE_PERCENT)
            .assert_within(&cost);
    }
}

#[test]
fn credit_line_is_persistent_storage() {
    let fx = CreditFixture::new();
    fx.approve_default();
    // The line is stored per borrower in persistent storage.
    let entries = StorageSnapshot::capture(&fx.env, &fx.id);
    let line_entry = entries
        .entries()
        .iter()
        .find(|e| e.key.contains("Line"))
        .expect("line entry exists");
    assert_eq!(line_entry.tier, StorageTier::Persistent);
}

#[test]
fn draw_adds_no_new_line_entry() {
    let fx = CreditFixture::new();
    fx.approve_default();
    let before = StorageSnapshot::capture(&fx.env, &fx.id);
    fx.client().draw(&fx.borrower, &(100 * ONE));
    let after = StorageSnapshot::capture(&fx.env, &fx.id);
    let diff = before.diff(&after);
    // No new entries, the existing line is modified.
    assert!(diff.added().is_empty(), "{diff:?}");
    assert!(diff.removed().is_empty(), "{diff:?}");
    assert!(!diff.modified().is_empty(), "{diff:?}");
}

#[test]
fn second_borrower_adds_a_separate_line_entry() {
    let fx = CreditFixture::new();
    fx.approve_default();
    let before = StorageSnapshot::capture(&fx.env, &fx.id);
    fx.approve(&fx.other, LIMIT);
    let after = StorageSnapshot::capture(&fx.env, &fx.id);
    let diff = before.diff(&after);
    assert_eq!(diff.added().len(), 1, "{diff:?}");
}

#[test]
fn view_does_not_write_storage() {
    let fx = CreditFixture::new();
    fx.approve_default();
    fx.client().draw(&fx.borrower, &(100 * ONE));
    let before = StorageSnapshot::capture(&fx.env, &fx.id);
    let _ = fx.client().get_line(&fx.borrower);
    let _ = fx.client().available_credit(&fx.borrower);
    let _ = fx.client().total_debt(&fx.borrower);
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
