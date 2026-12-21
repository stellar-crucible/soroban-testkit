mod common;

use common::setup;
use soroban_sdk::testutils::Ledger as _;
use soroban_testkit_core::budget::{BudgetBaseline, BudgetSnapshot};
use soroban_testkit_core::storage::StorageSnapshot;
use soroban_testkit_core::ttl::TtlInspector;
use soroban_testkit_core::{assert_storage_tier, budget_guard, StorageTier};
use soroban_testkit_example_nft_rental::DataKey;
use std::path::{Path, PathBuf};

fn baseline_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("budget.json")
}

fn measure_hot_paths() -> Vec<(&'static str, BudgetSnapshot)> {
    let fx = setup();
    fx.mint_and_list(1, 100, 500, 20, 1_000);
    let list_snap = BudgetSnapshot::last_invocation(&fx.env);
    fx.client().lease_nft(&fx.lessee, &1);
    let lease_snap = BudgetSnapshot::last_invocation(&fx.env);
    fx.client().return_nft(&fx.lessee, &1);
    let return_snap = BudgetSnapshot::last_invocation(&fx.env);
    vec![
        ("create_listing", list_snap),
        ("lease_nft", lease_snap),
        ("return_nft", return_snap),
    ]
}

#[test]
fn rental_operations_stay_within_committed_baseline() {
    let baseline =
        BudgetBaseline::load(&baseline_path()).expect("examples/nft_rental/budget.json must exist");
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
fn lease_nft_fits_hard_resource_ceiling() {
    let fx = setup();
    fx.mint_and_list(1, 100, 500, 20, 0);
    budget_guard!(
        &fx.env,
        "lease_nft",
        { cpu_max: 5_000_000, mem_max: 2_000_000 },
        || fx.client().lease_nft(&fx.lessee, &1)
    );
}

#[test]
fn admin_and_token_config_use_instance_storage() {
    let fx = setup();
    assert_storage_tier!(&fx.env, &fx.id, "[Admin]", StorageTier::Instance);
    assert_storage_tier!(&fx.env, &fx.id, "[PaymentToken]", StorageTier::Instance);
}

#[test]
fn listings_and_leases_use_persistent_storage() {
    let fx = setup();
    fx.mint_and_list(1, 100, 500, 20, 0);
    fx.client().lease_nft(&fx.lessee, &1);
    assert_storage_tier!(&fx.env, &fx.id, "[Listing*", StorageTier::Persistent);
    assert_storage_tier!(&fx.env, &fx.id, "[Lease*", StorageTier::Persistent);
    assert_storage_tier!(&fx.env, &fx.id, "[Owner*", StorageTier::Persistent);
}

#[test]
fn lease_persistent_ttl_is_positive() {
    let fx = setup();
    fx.mint_and_list(1, 100, 500, 20, 0);
    fx.client().lease_nft(&fx.lessee, &1);
    let ttl = TtlInspector::for_key(&fx.env, &fx.id, &DataKey::Lease(1));
    assert_eq!(ttl.tier, StorageTier::Persistent);
    assert!(ttl.ttl() > 0);
}

#[test]
fn lease_adds_lease_entry_and_deactivates_listing() {
    let fx = setup();
    fx.mint_and_list(1, 100, 500, 20, 0);
    let before = StorageSnapshot::capture(&fx.env, &fx.id);
    fx.client().lease_nft(&fx.lessee, &1);
    let diff = before.diff(&StorageSnapshot::capture(&fx.env, &fx.id));
    assert_eq!(diff.added().len(), 1);
    assert_eq!(diff.modified().len(), 1);
}

#[test]
fn reclaim_modifies_lease_without_adding_or_removing_keys() {
    let fx = setup();
    fx.env.ledger().set_sequence_number(5);
    fx.mint_and_list(1, 100, 500, 10, 0);
    fx.client().lease_nft(&fx.lessee, &1);
    fx.env.ledger().set_sequence_number(20);
    let before = StorageSnapshot::capture(&fx.env, &fx.id);
    fx.client().reclaim_expired(&fx.lessor, &1);
    let diff = before.diff(&StorageSnapshot::capture(&fx.env, &fx.id));
    assert_eq!(diff.modified().len(), 1);
    assert!(diff.added().is_empty());
    assert!(diff.removed().is_empty());
}
