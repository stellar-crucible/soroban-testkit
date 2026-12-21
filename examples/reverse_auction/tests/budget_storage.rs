mod common;

use common::setup;
use soroban_sdk::testutils::Ledger as _;
use soroban_testkit_core::budget::{BudgetBaseline, BudgetSnapshot};
use soroban_testkit_core::storage::StorageSnapshot;
use soroban_testkit_core::ttl::TtlInspector;
use soroban_testkit_core::{assert_storage_tier, budget_guard, StorageTier};
use soroban_testkit_example_reverse_auction::DataKey;
use std::path::{Path, PathBuf};

fn baseline_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("budget.json")
}

fn measure_hot_paths() -> Vec<(&'static str, BudgetSnapshot)> {
    let fx = setup();
    fx.create_default_rfp(1);
    let rfp_snap = BudgetSnapshot::last_invocation(&fx.env);
    fx.commit(&fx.vendor_a, 1, 6_000, 1);
    let commit_snap = BudgetSnapshot::last_invocation(&fx.env);
    fx.env.ledger().set_sequence_number(25);
    fx.client()
        .reveal_bid(&fx.vendor_a, &1, &6_000, &fx.salt(1));
    let reveal_snap = BudgetSnapshot::last_invocation(&fx.env);
    fx.env.ledger().set_sequence_number(41);
    fx.client().finalize_auction(&1);
    let finalize_snap = BudgetSnapshot::last_invocation(&fx.env);
    vec![
        ("create_rfp", rfp_snap),
        ("commit_bid", commit_snap),
        ("reveal_bid", reveal_snap),
        ("finalize_auction", finalize_snap),
    ]
}

#[test]
fn auction_operations_stay_within_committed_baseline() {
    let baseline = BudgetBaseline::load(&baseline_path())
        .expect("examples/reverse_auction/budget.json must exist");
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
fn reveal_bid_fits_hard_resource_ceiling() {
    let fx = setup();
    fx.create_default_rfp(1);
    fx.commit(&fx.vendor_a, 1, 6_000, 1);
    fx.env.ledger().set_sequence_number(25);
    let salt = fx.salt(1);
    budget_guard!(
        &fx.env,
        "reveal_bid",
        { cpu_max: 5_000_000, mem_max: 2_000_000 },
        || fx.client().reveal_bid(&fx.vendor_a, &1, &6_000, &salt)
    );
}

#[test]
fn admin_and_token_config_use_instance_storage() {
    let fx = setup();
    assert_storage_tier!(&fx.env, &fx.id, "[Admin]", StorageTier::Instance);
    assert_storage_tier!(&fx.env, &fx.id, "[PaymentToken]", StorageTier::Instance);
}

#[test]
fn rfp_and_commits_use_persistent_storage() {
    let fx = setup();
    fx.create_default_rfp(1);
    fx.commit(&fx.vendor_a, 1, 6_000, 1);
    assert_storage_tier!(&fx.env, &fx.id, "[Rfp*", StorageTier::Persistent);
    assert_storage_tier!(&fx.env, &fx.id, "[Commit*", StorageTier::Persistent);
    assert_storage_tier!(&fx.env, &fx.id, "[Bidders*", StorageTier::Persistent);
}

#[test]
fn rfp_persistent_ttl_is_positive() {
    let fx = setup();
    fx.create_default_rfp(1);
    let ttl = TtlInspector::for_key(&fx.env, &fx.id, &DataKey::Rfp(1));
    assert_eq!(ttl.tier, StorageTier::Persistent);
    assert!(ttl.ttl() > 0);
}

#[test]
fn commit_adds_one_commit_entry_and_updates_bidders() {
    let fx = setup();
    fx.create_default_rfp(1);
    let before = StorageSnapshot::capture(&fx.env, &fx.id);
    fx.commit(&fx.vendor_a, 1, 6_000, 1);
    let diff = before.diff(&StorageSnapshot::capture(&fx.env, &fx.id));
    assert_eq!(diff.added().len(), 1);
    assert_eq!(diff.modified().len(), 1);
}

#[test]
fn reveal_modifies_only_commit_record() {
    let fx = setup();
    fx.create_default_rfp(1);
    fx.commit(&fx.vendor_a, 1, 6_000, 1);
    fx.env.ledger().set_sequence_number(25);
    let before = StorageSnapshot::capture(&fx.env, &fx.id);
    fx.client()
        .reveal_bid(&fx.vendor_a, &1, &6_000, &fx.salt(1));
    let diff = before.diff(&StorageSnapshot::capture(&fx.env, &fx.id));
    assert_eq!(diff.modified().len(), 1);
    assert!(diff.added().is_empty());
    assert!(diff.removed().is_empty());
}
