mod common;

use common::setup;
use soroban_sdk::testutils::Address as _;
use soroban_sdk::Address;
use soroban_testkit_core::budget::{BudgetBaseline, BudgetSnapshot};
use soroban_testkit_core::storage::StorageSnapshot;
use soroban_testkit_core::ttl::TtlInspector;
use soroban_testkit_core::{assert_storage_tier, budget_guard, StorageTier};
use soroban_testkit_example_soulbound_badge::DataKey;
use std::path::{Path, PathBuf};

fn baseline_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("budget.json")
}

fn measure_hot_paths() -> Vec<(&'static str, BudgetSnapshot)> {
    let fx = setup();
    fx.mint(1, 100);
    let minted = BudgetSnapshot::last_invocation(&fx.env);
    fx.client().revoke(&fx.issuer, &1);
    let revoked = BudgetSnapshot::last_invocation(&fx.env);
    vec![("mint", minted), ("revoke", revoked)]
}

#[test]
fn issuer_operations_stay_within_the_committed_baseline() {
    let baseline = BudgetBaseline::load(&baseline_path())
        .expect("examples/soulbound_badge/budget.json must exist");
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
fn mint_fits_a_hard_resource_ceiling() {
    let fx = setup();
    budget_guard!(
        &fx.env,
        "badge_mint",
        { cpu_max: 2_000_000, mem_max: 1_000_000 },
        || fx.mint(1, 100)
    );
}

#[test]
fn badge_records_use_persistent_storage() {
    let fx = setup();
    fx.mint(1, 100);
    assert_storage_tier!(&fx.env, &fx.id, "[Badge*", StorageTier::Persistent);
}

#[test]
fn issuer_configuration_uses_instance_storage() {
    let fx = setup();
    assert_storage_tier!(&fx.env, &fx.id, "[Issuer]", StorageTier::Instance);
}

#[test]
fn badge_persistent_ttl_is_reported_by_the_inspector() {
    let fx = setup();
    fx.mint(1, 100);
    let ttl = TtlInspector::for_key(&fx.env, &fx.id, &DataKey::Badge(1));
    assert_eq!(ttl.tier, StorageTier::Persistent);
    assert!(ttl.ttl() > 0);
}

#[test]
fn mint_adds_a_badge_and_a_holder_balance_entry() {
    let fx = setup();
    let before = StorageSnapshot::capture(&fx.env, &fx.id);
    fx.mint(1, 100);
    let diff = before.diff(&StorageSnapshot::capture(&fx.env, &fx.id));
    assert_eq!(diff.added().len(), 2);
    assert!(diff.removed().is_empty());
}

#[test]
fn revocation_modifies_the_badge_record_without_changing_ownership() {
    let fx = setup();
    fx.mint(1, 100);
    let before = StorageSnapshot::capture(&fx.env, &fx.id);
    fx.client().revoke(&fx.issuer, &1);
    let diff = before.diff(&StorageSnapshot::capture(&fx.env, &fx.id));
    assert_eq!(diff.modified().len(), 1);
    assert!(diff.added().is_empty());
}

#[test]
fn each_issued_badge_has_its_own_persistent_key() {
    let fx = setup();
    fx.mint(1, 100);
    let owner = Address::generate(&fx.env);
    fx.client().mint(
        &fx.issuer,
        &owner,
        &2,
        &100,
        &soroban_sdk::String::from_str(&fx.env, "second"),
    );
    assert!(fx.env.as_contract(&fx.id, || {
        fx.env.storage().persistent().has(&DataKey::Badge(1))
            && fx.env.storage().persistent().has(&DataKey::Badge(2))
    }));
}
