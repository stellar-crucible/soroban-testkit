mod common;

use common::setup;
use soroban_testkit_core::budget::{BudgetBaseline, BudgetSnapshot};
use soroban_testkit_core::storage::StorageSnapshot;
use soroban_testkit_core::ttl::TtlInspector;
use soroban_testkit_core::{assert_storage_tier, budget_guard, StorageTier};
use soroban_testkit_example_stableswap_amm::DataKey;
use std::path::{Path, PathBuf};

fn baseline_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("budget.json")
}

fn measure_hot_paths() -> Vec<(&'static str, BudgetSnapshot)> {
    let fx = setup();
    fx.seed();
    fx.client().swap(&fx.trader, &true, &1_000_000);
    let swap = BudgetSnapshot::last_invocation(&fx.env);
    fx.client().deposit(&fx.other, &500_000, &500_000);
    let deposit = BudgetSnapshot::last_invocation(&fx.env);
    let shares = fx.client().shares_of(&fx.provider);
    fx.client().withdraw(&fx.provider, &(shares / 10));
    let withdraw = BudgetSnapshot::last_invocation(&fx.env);
    vec![("swap", swap), ("deposit", deposit), ("withdraw", withdraw)]
}

#[test]
fn pool_hot_paths_stay_within_committed_budget_baseline() {
    let baseline = BudgetBaseline::load(&baseline_path())
        .expect("examples/stableswap_amm/budget.json must exist");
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
fn stable_swap_fits_a_hard_resource_ceiling() {
    let fx = setup();
    fx.seed();
    let out = budget_guard!(
        &fx.env,
        "stable_swap",
        { cpu_max: 2_000_000, mem_max: 1_000_000 },
        || fx.client().swap(&fx.trader, &true, &1_000_000)
    );
    assert!(out > 0);
}

#[test]
fn reserves_and_amp_configuration_use_instance_storage() {
    let fx = setup();
    fx.seed();
    assert_storage_tier!(&fx.env, &fx.id, "[Reserve*", StorageTier::Instance);
    assert_storage_tier!(&fx.env, &fx.id, "[Amp*", StorageTier::Instance);
}

#[test]
fn provider_shares_use_persistent_storage() {
    let fx = setup();
    fx.seed();
    assert_storage_tier!(&fx.env, &fx.id, "[Shares*", StorageTier::Persistent);
}

#[test]
fn provider_share_ttl_is_visible_to_the_testkit() {
    let fx = setup();
    fx.seed();
    let ttl = TtlInspector::for_key(&fx.env, &fx.id, &DataKey::Shares(fx.provider.clone()));
    assert_eq!(ttl.tier, StorageTier::Persistent);
    assert!(ttl.ttl() > 0);
}

#[test]
fn swap_modifies_reserves_without_creating_storage_keys() {
    let fx = setup();
    fx.seed();
    let before = StorageSnapshot::capture(&fx.env, &fx.id);
    fx.client().swap(&fx.trader, &true, &100_000);
    let diff = before.diff(&StorageSnapshot::capture(&fx.env, &fx.id));
    assert!(diff.added().is_empty());
    assert!(diff.removed().is_empty());
    assert_eq!(diff.modified().len(), 2);
}

#[test]
fn a_new_provider_adds_one_persistent_share_key() {
    let fx = setup();
    fx.seed();
    let before = StorageSnapshot::capture(&fx.env, &fx.id);
    fx.client().deposit(&fx.other, &10_000, &10_000);
    let diff = before.diff(&StorageSnapshot::capture(&fx.env, &fx.id));
    assert_eq!(diff.added().len(), 1);
    assert_eq!(diff.added()[0].tier, StorageTier::Persistent);
}

#[test]
fn withdraw_updates_reserves_supply_and_existing_share_key() {
    let fx = setup();
    let shares = fx.seed();
    let before = StorageSnapshot::capture(&fx.env, &fx.id);
    fx.client().withdraw(&fx.provider, &(shares / 10));
    let diff = before.diff(&StorageSnapshot::capture(&fx.env, &fx.id));
    assert_eq!(diff.modified().len(), 4);
    assert!(diff.added().is_empty());
}
