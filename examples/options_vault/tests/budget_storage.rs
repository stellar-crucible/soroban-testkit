mod common;

use common::setup;
use soroban_testkit_core::budget::{BudgetBaseline, BudgetSnapshot};
use soroban_testkit_core::storage::StorageSnapshot;
use soroban_testkit_core::ttl::TtlInspector;
use soroban_testkit_core::{assert_storage_tier, budget_guard, StorageTier};
use soroban_testkit_example_options_vault::{DataKey, OptionKind};
use std::path::{Path, PathBuf};

fn baseline_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("budget.json")
}

fn measure_hot_paths() -> Vec<(&'static str, BudgetSnapshot)> {
    let fx = setup();
    fx.create(1, OptionKind::Call, 100, 10, 200);
    let created = BudgetSnapshot::last_invocation(&fx.env);
    fx.purchase(1, 5);
    let minted = BudgetSnapshot::last_invocation(&fx.env);
    fx.expire(200);
    fx.client().set_oracle_price(&fx.oracle, &1, &150);
    let priced = BudgetSnapshot::last_invocation(&fx.env);
    fx.client().settle(&1);
    let settled = BudgetSnapshot::last_invocation(&fx.env);
    vec![
        ("create_series", created),
        ("mint_option", minted),
        ("set_oracle_price", priced),
        ("settle", settled),
    ]
}

#[test]
fn vault_hot_paths_stay_within_the_committed_baseline() {
    let baseline = BudgetBaseline::load(&baseline_path())
        .expect("examples/options_vault/budget.json must exist");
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
fn settlement_fits_a_hard_resource_ceiling() {
    let fx = setup();
    fx.create(1, OptionKind::Put, 100, 3, 200);
    fx.purchase(1, 5);
    fx.expire(200);
    fx.client().set_oracle_price(&fx.oracle, &1, &80);
    budget_guard!(
        &fx.env,
        "options_settle",
        { cpu_max: 2_000_000, mem_max: 1_000_000 },
        || fx.client().settle(&1)
    );
}

#[test]
fn oracle_configuration_uses_instance_storage() {
    let fx = setup();
    assert_storage_tier!(&fx.env, &fx.id, "[Oracle]", StorageTier::Instance);
}

#[test]
fn option_series_uses_persistent_storage() {
    let fx = setup();
    fx.create(1, OptionKind::Call, 100, 2, 200);
    assert_storage_tier!(&fx.env, &fx.id, "[Series*", StorageTier::Persistent);
}

#[test]
fn series_ttl_is_read_from_persistent_tier() {
    let fx = setup();
    fx.create(1, OptionKind::Call, 100, 2, 200);
    let ttl = TtlInspector::for_key(&fx.env, &fx.id, &DataKey::Series(1));
    assert_eq!(ttl.tier, StorageTier::Persistent);
    assert!(ttl.ttl() > 0);
}

#[test]
fn creating_a_series_adds_one_persistent_record() {
    let fx = setup();
    let before = StorageSnapshot::capture(&fx.env, &fx.id);
    fx.create(1, OptionKind::Call, 100, 2, 200);
    let diff = before.diff(&StorageSnapshot::capture(&fx.env, &fx.id));
    assert_eq!(diff.added().len(), 1);
    assert_eq!(diff.added()[0].tier, StorageTier::Persistent);
}

#[test]
fn option_purchase_modifies_the_same_series_record() {
    let fx = setup();
    fx.create(1, OptionKind::Call, 100, 2, 200);
    let before = StorageSnapshot::capture(&fx.env, &fx.id);
    fx.purchase(1, 7);
    let diff = before.diff(&StorageSnapshot::capture(&fx.env, &fx.id));
    assert_eq!(diff.modified().len(), 1);
    assert!(diff.added().is_empty());
}

#[test]
fn settlement_is_persisted_with_the_series() {
    let fx = setup();
    fx.create(1, OptionKind::Put, 100, 2, 200);
    fx.purchase(1, 2);
    fx.expire(200);
    fx.client().set_oracle_price(&fx.oracle, &1, &80);
    let before = StorageSnapshot::capture(&fx.env, &fx.id);
    fx.client().settle(&1);
    let diff = before.diff(&StorageSnapshot::capture(&fx.env, &fx.id));
    assert_eq!(diff.modified().len(), 1);
}
