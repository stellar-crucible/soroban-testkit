mod common;

use common::setup;
use soroban_testkit_core::budget::{BudgetBaseline, BudgetSnapshot};
use soroban_testkit_core::storage::StorageSnapshot;
use soroban_testkit_core::ttl::TtlInspector;
use soroban_testkit_core::{assert_storage_tier, budget_guard, StorageTier};
use soroban_testkit_example_rwa_allowlist::DataKey;
use std::path::{Path, PathBuf};

fn baseline_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("budget.json")
}

fn measure_hot_paths() -> Vec<(&'static str, BudgetSnapshot)> {
    let fx = setup();
    fx.verify(&fx.alice, 840, 0);
    let kyc_snap = BudgetSnapshot::last_invocation(&fx.env);
    fx.verify(&fx.bob, 826, 0);
    fx.client().mint(&fx.admin, &fx.alice, &5_000);
    let mint_snap = BudgetSnapshot::last_invocation(&fx.env);
    fx.client().transfer(&fx.alice, &fx.bob, &1_000);
    let transfer_snap = BudgetSnapshot::last_invocation(&fx.env);
    vec![
        ("set_kyc", kyc_snap),
        ("mint", mint_snap),
        ("transfer", transfer_snap),
    ]
}

#[test]
fn rwa_operations_stay_within_committed_baseline() {
    let baseline = BudgetBaseline::load(&baseline_path())
        .expect("examples/rwa_allowlist/budget.json must exist");
    for (name, snapshot) in measure_hot_paths() {
        baseline.guard(name).tolerance(20).assert_within(&snapshot);
    }
}

#[test]
#[ignore = "rewrites budget.json; run deliberately before committing a new baseline"]
fn record_budget_baseline() {
    let mut baseline = BudgetBaseline::new();
    for (name, snapshot) in measure_hot_paths() {
        baseline.record(name, snapshot);
    }
    baseline.save(&baseline_path()).unwrap();
}

#[test]
fn compliant_transfer_fits_hard_resource_ceiling() {
    let fx = setup();
    fx.verify(&fx.alice, 840, 0);
    fx.verify(&fx.bob, 826, 0);
    fx.client().mint(&fx.admin, &fx.alice, &5_000);
    budget_guard!(
        &fx.env,
        "rwa_transfer",
        { cpu_max: 5_000_000, mem_max: 2_000_000 },
        || fx.client().transfer(&fx.alice, &fx.bob, &1_000)
    );
}

#[test]
fn admin_officer_and_metadata_use_instance_storage() {
    let fx = setup();
    assert_storage_tier!(&fx.env, &fx.id, "[Admin]", StorageTier::Instance);
    assert_storage_tier!(&fx.env, &fx.id, "[Officer]", StorageTier::Instance);
    assert_storage_tier!(&fx.env, &fx.id, "[Metadata]", StorageTier::Instance);
    assert_storage_tier!(&fx.env, &fx.id, "[DefaultCap]", StorageTier::Instance);
}

#[test]
fn investor_records_and_balances_use_persistent_storage() {
    let fx = setup();
    fx.verify(&fx.alice, 840, 0);
    fx.client().mint(&fx.admin, &fx.alice, &1_000);
    assert_storage_tier!(&fx.env, &fx.id, "[Investor*", StorageTier::Persistent);
    assert_storage_tier!(&fx.env, &fx.id, "[Balance*", StorageTier::Persistent);
}

#[test]
fn investor_persistent_ttl_is_positive() {
    let fx = setup();
    fx.verify(&fx.alice, 840, 0);
    let ttl = TtlInspector::for_key(&fx.env, &fx.id, &DataKey::Investor(fx.alice.clone()));
    assert_eq!(ttl.tier, StorageTier::Persistent);
    assert!(ttl.ttl() > 0);
}

#[test]
fn transfer_to_new_recipient_adds_one_balance_and_updates_sender() {
    let fx = setup();
    fx.verify(&fx.alice, 840, 0);
    fx.verify(&fx.bob, 826, 0);
    fx.client().mint(&fx.admin, &fx.alice, &2_000);
    let before = StorageSnapshot::capture(&fx.env, &fx.id);
    fx.client().transfer(&fx.alice, &fx.bob, &500);
    let diff = before.diff(&StorageSnapshot::capture(&fx.env, &fx.id));
    assert_eq!(diff.added().len(), 1);
    assert_eq!(diff.modified().len(), 1);
}

#[test]
fn freeze_modifies_only_investor_record() {
    let fx = setup();
    fx.verify(&fx.alice, 840, 0);
    let before = StorageSnapshot::capture(&fx.env, &fx.id);
    fx.client().freeze(&fx.officer, &fx.alice);
    let diff = before.diff(&StorageSnapshot::capture(&fx.env, &fx.id));
    assert_eq!(diff.modified().len(), 1);
    assert!(diff.added().is_empty());
    assert!(diff.removed().is_empty());
}
