mod common;

use common::setup;
use soroban_sdk::testutils::Ledger as _;
use soroban_testkit_core::budget::{BudgetBaseline, BudgetSnapshot};
use soroban_testkit_core::storage::StorageSnapshot;
use soroban_testkit_core::ttl::TtlInspector;
use soroban_testkit_core::{assert_storage_tier, budget_guard, StorageTier};
use soroban_testkit_example_parimutuel_pool::DataKey;
use std::path::{Path, PathBuf};

fn baseline_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("budget.json")
}

fn measure_hot_paths() -> Vec<(&'static str, BudgetSnapshot)> {
    let fx = setup();
    fx.create_default_pool(1);
    let create_snap = BudgetSnapshot::last_invocation(&fx.env);
    fx.client().place_bet(&fx.bettor_a, &1, &0, &1_000);
    let bet_snap = BudgetSnapshot::last_invocation(&fx.env);
    fx.env.ledger().set_sequence_number(51);
    fx.client().finalize_outcome(&fx.oracle, &1, &0);
    let finalize_snap = BudgetSnapshot::last_invocation(&fx.env);
    fx.client().claim_payout(&fx.bettor_a, &1);
    let claim_snap = BudgetSnapshot::last_invocation(&fx.env);
    vec![
        ("create_pool", create_snap),
        ("place_bet", bet_snap),
        ("finalize_outcome", finalize_snap),
        ("claim_payout", claim_snap),
    ]
}

#[test]
fn pool_operations_stay_within_committed_baseline() {
    let baseline = BudgetBaseline::load(&baseline_path())
        .expect("examples/parimutuel_pool/budget.json must exist");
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
fn place_bet_fits_hard_resource_ceiling() {
    let fx = setup();
    fx.create_default_pool(1);
    budget_guard!(
        &fx.env,
        "place_bet",
        { cpu_max: 5_000_000, mem_max: 2_000_000 },
        || fx.client().place_bet(&fx.bettor_a, &1, &0, &1_000)
    );
}

#[test]
fn config_keys_use_instance_storage() {
    let fx = setup();
    assert_storage_tier!(&fx.env, &fx.id, "[Admin]", StorageTier::Instance);
    assert_storage_tier!(&fx.env, &fx.id, "[Oracle]", StorageTier::Instance);
    assert_storage_tier!(&fx.env, &fx.id, "[Treasury]", StorageTier::Instance);
    assert_storage_tier!(&fx.env, &fx.id, "[PaymentToken]", StorageTier::Instance);
}

#[test]
fn pool_and_bet_records_use_persistent_storage() {
    let fx = setup();
    fx.create_default_pool(1);
    fx.client().place_bet(&fx.bettor_a, &1, &0, &1_000);
    assert_storage_tier!(&fx.env, &fx.id, "[Pool*", StorageTier::Persistent);
    assert_storage_tier!(&fx.env, &fx.id, "[OutcomeTotal*", StorageTier::Persistent);
    assert_storage_tier!(&fx.env, &fx.id, "[Bet*", StorageTier::Persistent);
}

#[test]
fn pool_persistent_ttl_is_positive() {
    let fx = setup();
    fx.create_default_pool(1);
    let ttl = TtlInspector::for_key(&fx.env, &fx.id, &DataKey::Pool(1));
    assert_eq!(ttl.tier, StorageTier::Persistent);
    assert!(ttl.ttl() > 0);
}

#[test]
fn first_bet_adds_outcome_and_bet_keys_and_updates_pool() {
    let fx = setup();
    fx.create_default_pool(1);
    let before = StorageSnapshot::capture(&fx.env, &fx.id);
    fx.client().place_bet(&fx.bettor_a, &1, &0, &1_000);
    let diff = before.diff(&StorageSnapshot::capture(&fx.env, &fx.id));
    assert_eq!(diff.added().len(), 2);
    assert_eq!(diff.modified().len(), 1);
}

#[test]
fn claim_adds_claimed_marker_without_removing_pool() {
    let fx = setup();
    fx.create_default_pool(1);
    fx.client().place_bet(&fx.bettor_a, &1, &0, &1_000);
    fx.env.ledger().set_sequence_number(51);
    fx.client().finalize_outcome(&fx.oracle, &1, &0);
    let before = StorageSnapshot::capture(&fx.env, &fx.id);
    fx.client().claim_payout(&fx.bettor_a, &1);
    let diff = before.diff(&StorageSnapshot::capture(&fx.env, &fx.id));
    assert_eq!(diff.added().len(), 1);
    assert!(diff.removed().is_empty());
}
