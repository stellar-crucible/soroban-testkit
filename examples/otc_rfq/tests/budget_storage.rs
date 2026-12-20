//! soroban-testkit-core: budget ceilings, baseline, and storage tiers for OTC RFQ.

mod common;

use std::path::{Path, PathBuf};

use common::{Fixture, DEADLINE, ONE};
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
    fx.fund_maker(common::DEFAULT_SELL);
    let signature = fx.sign_quote(1, DEADLINE, common::DEFAULT_SELL, common::DEFAULT_BUY);
    fx.env.cost_estimate().budget().reset_unlimited();
    fx.client().submit_quote(
        &1u64,
        &fx.maker,
        &fx.maker_signer.public_key_bytes(&fx.env),
        &1u64,
        &fx.sell_token,
        &fx.buy_token,
        &common::DEFAULT_SELL,
        &common::DEFAULT_BUY,
        &DEADLINE,
        &signature,
    );
    let submit_quote = BudgetSnapshot::last_invocation(&fx.env);

    let fx = Fixture::new();
    fx.open_quote(1, 1);
    fx.fund_taker(300 * ONE);
    fx.env.cost_estimate().budget().reset_unlimited();
    fx.client()
        .fill_quote(&fx.taker, &1u64, &common::DEFAULT_SELL);
    let fill_quote = BudgetSnapshot::last_invocation(&fx.env);

    let fx = Fixture::new();
    fx.open_quote(1, 1);
    fx.expire(DEADLINE);
    fx.env.cost_estimate().budget().reset_unlimited();
    fx.client().refund(&fx.maker, &1u64);
    let refund = BudgetSnapshot::last_invocation(&fx.env);

    vec![
        ("submit_quote", submit_quote),
        ("fill_quote", fill_quote),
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
    fx.fund_maker(common::DEFAULT_SELL);
    let signature = fx.sign_quote(1, DEADLINE, common::DEFAULT_SELL, common::DEFAULT_BUY);
    guard("submit_quote").run(env, || {
        fx.client().submit_quote(
            &1u64,
            &fx.maker,
            &fx.maker_signer.public_key_bytes(&fx.env),
            &1u64,
            &fx.sell_token,
            &fx.buy_token,
            &common::DEFAULT_SELL,
            &common::DEFAULT_BUY,
            &DEADLINE,
            &signature,
        );
    });
    fx.fund_taker(300 * ONE);
    guard("fill_quote").run(env, || {
        fx.client().fill_quote(&fx.taker, &1u64, &(10 * ONE));
    });
    fx.open_quote(2, 2);
    fx.expire(DEADLINE);
    guard("refund").run(env, || {
        fx.client().refund(&fx.maker, &2u64);
    });
}

#[test]
fn committed_budget_baseline_matches_hot_paths() {
    let committed = BudgetBaseline::load(&baseline_path()).expect("examples/otc_rfq/budget.json");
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
    fx.open_quote(1, 1);
    fx.env.cost_estimate().budget().reset_unlimited();
    fx.client().quote(&1u64);
    let read = BudgetSnapshot::last_invocation(&fx.env);
    fx.open_quote(2, 2);
    let write = BudgetSnapshot::last_invocation(&fx.env);
    assert!(read.cpu_insns < write.cpu_insns);
}

#[test]
fn submit_quote_writes_quote_and_nonce_entries() {
    let fx = Fixture::new();
    fx.fund_maker(common::DEFAULT_SELL);
    let before = StorageSnapshot::capture(&fx.env, &fx.contract);
    let signature = fx.sign_quote(1, DEADLINE, common::DEFAULT_SELL, common::DEFAULT_BUY);
    fx.submit_signed(
        1,
        1,
        common::DEFAULT_SELL,
        common::DEFAULT_BUY,
        DEADLINE,
        &signature,
    );
    let diff = before.diff(&StorageSnapshot::capture(&fx.env, &fx.contract));
    assert_eq!(diff.added().len(), 2, "{diff:?}");
    assert!(diff.removed().is_empty());
    assert_storage_tier!(&fx.env, &fx.contract, "[Quote*", StorageTier::Persistent);
    assert_storage_tier!(&fx.env, &fx.contract, "[Nonce*", StorageTier::Persistent);
    assert_storage_tier_count!(&fx.env, fx.contract, persistent = 2, temporary = 0);
}

#[test]
fn each_quote_gets_its_own_entries() {
    let fx = Fixture::new();
    fx.open_quote(1, 1);
    fx.open_quote(2, 2);
    assert_storage_tier_count!(&fx.env, fx.contract, persistent = 4);
}

#[test]
fn partial_fill_modifies_quote_without_adding_entries() {
    let fx = Fixture::new();
    fx.open_quote(1, 1);
    fx.fund_taker(300 * ONE);
    let before = StorageSnapshot::capture(&fx.env, &fx.contract);
    fx.client().fill_quote(&fx.taker, &1u64, &(10 * ONE));
    let diff = before.diff(&StorageSnapshot::capture(&fx.env, &fx.contract));
    assert!(diff.added().is_empty());
    assert!(diff.removed().is_empty());
    assert_eq!(diff.modified().len(), 1);
}

#[test]
fn refund_modifies_quote_and_clears_escrow() {
    let fx = Fixture::new();
    fx.open_quote(1, 1);
    fx.expire(DEADLINE);
    let before = StorageSnapshot::capture(&fx.env, &fx.contract);
    fx.client().refund(&fx.maker, &1u64);
    let diff = before.diff(&StorageSnapshot::capture(&fx.env, &fx.contract));
    assert!(diff.added().is_empty());
    assert!(diff.removed().is_empty());
    assert_eq!(diff.modified().len(), 1);
    assert!(!fx.client().quote(&1u64).unwrap().escrowed);
}

#[test]
fn storage_snapshot_has_instance_and_persistent_entries() {
    let fx = Fixture::new();
    fx.open_quote(1, 1);
    let snap = StorageSnapshot::capture(&fx.env, &fx.contract);
    assert!(!snap.in_tier(StorageTier::Instance).is_empty());
    assert!(!snap.in_tier(StorageTier::Persistent).is_empty());
    assert!(snap.in_tier(StorageTier::Temporary).is_empty());
}

#[test]
fn budget_snapshot_diff_reports_heavier_call() {
    let fx = Fixture::new();
    fx.open_quote(1, 1);
    fx.fund_taker(300 * ONE);
    fx.env.cost_estimate().budget().reset_unlimited();
    fx.client().quote(&1u64);
    let read = BudgetSnapshot::last_invocation(&fx.env);
    fx.env.cost_estimate().budget().reset_unlimited();
    fx.client().fill_quote(&fx.taker, &1u64, &(10 * ONE));
    let write = BudgetSnapshot::last_invocation(&fx.env);
    let diff = read.diff(&write);
    assert!(diff.cpu_insns > 0, "{diff:?}");
    assert!(diff.mem_bytes > 0, "{diff:?}");
}

#[test]
#[ignore = "rewrites examples/otc_rfq/budget.json — run it deliberately, then commit the file"]
fn budget_baseline_records_current_costs() {
    let mut baseline = BudgetBaseline::new();
    for (case, cost) in measure_cases() {
        baseline.record(case, cost);
    }
    baseline.save(&baseline_path()).unwrap();
    println!("{}", baseline.to_json_string());
}
