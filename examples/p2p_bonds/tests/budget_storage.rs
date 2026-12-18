extern crate std;

use std::string::ToString;
use std::{println, vec::Vec};

use soroban_sdk::token::StellarAssetClient;
use soroban_sdk::Address;
use soroban_testkit_core::assert_storage_tier;
use soroban_testkit_core::budget::{BudgetBaseline, BudgetMetric, BudgetSnapshot};
use soroban_testkit_core::storage::{StorageSnapshot, StorageTier};
use soroban_testkit_example_p2p_bonds::{P2pBonds, P2pBondsClient};
use soroban_testkit_fixtures::builder::TestContextBuilder;
use soroban_testkit_fixtures::TestContext;

const MATURITY: u64 = 1_003_600;

fn context(users: usize) -> TestContext {
    let mut ctx = TestContextBuilder::new().with_users(users).build();
    ctx.set_timestamp(1_000_000);
    ctx
}

fn deploy(ctx: &TestContext) -> (Address, Address) {
    let sac = ctx
        .env
        .register_stellar_asset_contract_v2(ctx.admin.clone());
    let token_id = sac.address();
    let contract_id = ctx.env.register(P2pBonds, ());
    P2pBondsClient::new(&ctx.env, &contract_id).init(&ctx.admin, &token_id);
    (contract_id, token_id)
}

fn issued(ctx: &TestContext) -> (Address, Address, P2pBondsClient<'_>, u64) {
    let (contract_id, token_id) = deploy(ctx);
    let client = P2pBondsClient::new(&ctx.env, &contract_id);
    let borrower = ctx.user(0).clone();
    StellarAssetClient::new(&ctx.env, &token_id).mint(&borrower, &15_000);
    let id = client.issue_bond(&borrower, &10_000, &15_000, &1_000, &MATURITY);
    (contract_id, token_id, client, id)
}

fn funded(ctx: &TestContext) -> (Address, Address, P2pBondsClient<'_>, u64) {
    let (contract_id, token_id, client, id) = issued(ctx);
    let lender = ctx.user(1).clone();
    StellarAssetClient::new(&ctx.env, &token_id).mint(&lender, &10_000);
    client.underwrite_bond(&lender, &id);
    StellarAssetClient::new(&ctx.env, &token_id).mint(&ctx.user(0).clone(), &10_000);
    (contract_id, token_id, client, id)
}

#[test]
fn issue_stays_inside_its_ceiling() {
    let ctx = context(3);
    let (contract_id, token_id) = deploy(&ctx);
    let client = P2pBondsClient::new(&ctx.env, &contract_id);
    let borrower = ctx.user(0).clone();
    StellarAssetClient::new(&ctx.env, &token_id).mint(&borrower, &15_000);

    soroban_testkit_core::budget_guard!(
        &ctx.env,
        "issue_bond",
        { cpu_max: 100_000_000, mem_max: 100_000_000 },
        || client.issue_bond(&borrower, &10_000, &15_000, &1_000, &MATURITY)
    );
}

#[test]
fn underwrite_stays_inside_its_ceiling() {
    let ctx = context(3);
    let (_contract_id, token_id, client, id) = issued(&ctx);
    let lender = ctx.user(1).clone();
    StellarAssetClient::new(&ctx.env, &token_id).mint(&lender, &10_000);

    soroban_testkit_core::budget_guard!(
        &ctx.env,
        "underwrite_bond",
        { cpu_max: 100_000_000, mem_max: 100_000_000 },
        || client.underwrite_bond(&lender, &id)
    );
}

#[test]
fn repay_stays_inside_its_ceiling() {
    let ctx = context(3);
    let (_contract_id, _token_id, client, id) = funded(&ctx);

    soroban_testkit_core::budget_guard!(
        &ctx.env,
        "repay_bond",
        { cpu_max: 100_000_000, mem_max: 100_000_000 },
        || client.repay_bond(&ctx.user(0).clone(), &id)
    );
}

#[test]
#[should_panic(expected = "BUDGET kind=ceiling case=repay_bond metric=cpu_insns")]
fn a_repayment_past_its_ceiling_fails_with_a_parseable_line() {
    let ctx = context(3);
    let (_contract_id, _token_id, client, id) = funded(&ctx);

    soroban_testkit_core::budget_guard!(&ctx.env, "repay_bond", { cpu_max: 1 }, || {
        client.repay_bond(&ctx.user(0).clone(), &id)
    });
}

#[test]
fn a_recorded_baseline_accepts_the_same_cost_and_flags_a_cheaper_one() {
    let ctx = context(3);
    let (_contract_id, _token_id, client, id) = funded(&ctx);
    client.repay_bond(&ctx.user(0).clone(), &id);
    let measured = BudgetSnapshot::last_invocation(&ctx.env);

    let mut baseline = BudgetBaseline::new();
    baseline.record("repay", measured);

    let ctx2 = context(3);
    let (_contract_id, _token_id, client2, id2) = funded(&ctx2);
    baseline
        .guard("repay")
        .tolerance_percent(25)
        .run(&ctx2.env, || {
            client2.repay_bond(&ctx2.user(0).clone(), &id2);
        });

    let halved = BudgetSnapshot {
        cpu_insns: measured.cpu_insns / 2,
        mem_bytes: measured.mem_bytes / 2,
    };
    let violations = baseline
        .guard("repay")
        .baseline(Some(halved))
        .tolerance_percent(10)
        .violations(&measured);
    assert!(violations
        .iter()
        .any(|violation| violation.metric == BudgetMetric::Cpu));
}

#[test]
fn config_and_totals_live_in_instance_storage() {
    let ctx = context(1);
    let (contract_id, _token_id) = deploy(&ctx);

    for key in [
        "initialized",
        "admin",
        "token",
        "next_id",
        "total_funded",
        "total_repaid",
        "total_collateral_locked",
        "total_collateral_seized",
    ] {
        assert_storage_tier!(&ctx.env, &contract_id, key, StorageTier::Instance);
    }
}

#[test]
fn bonds_live_in_persistent_storage() {
    let ctx = context(2);
    let (_contract_id, _token_id, client, _id) = issued(&ctx);

    assert_eq!(client.bond_count(), 1);
}

#[test]
fn issued_bonds_are_stored_in_the_persistent_tier() {
    let ctx = context(2);
    let (contract_id, _token_id, _client, _id) = issued(&ctx);

    assert_storage_tier!(&ctx.env, &contract_id, "bonds", StorageTier::Persistent);
    assert_storage_tier!(&ctx.env, &contract_id, "bonds*", StorageTier::Persistent);
    let snapshot = StorageSnapshot::capture(&ctx.env, &contract_id);
    assert_eq!(snapshot.in_tier(StorageTier::Persistent).len(), 1);
    assert_eq!(snapshot.in_tier(StorageTier::Instance).len(), 8);
}

#[test]
fn issuing_a_bond_bumps_next_id_and_rewrites_the_bonds_map() {
    let ctx = context(2);
    let (contract_id, token_id) = deploy(&ctx);
    let client = P2pBondsClient::new(&ctx.env, &contract_id);
    let borrower = ctx.user(0).clone();
    StellarAssetClient::new(&ctx.env, &token_id).mint(&borrower, &20_000);
    client.issue_bond(&borrower, &1_000, &1_000, &500, &MATURITY);
    let before = StorageSnapshot::capture(&ctx.env, &contract_id);

    client.issue_bond(&borrower, &2_000, &2_000, &500, &MATURITY);
    let after = StorageSnapshot::capture(&ctx.env, &contract_id);

    let diff = before.diff(&after);
    let modified: Vec<&str> = diff
        .modified()
        .iter()
        .map(|change| change.key.as_str())
        .collect();
    assert!(modified.contains(&"next_id"));
    assert!(modified.contains(&"bonds"));
    assert!(modified.contains(&"total_collateral_locked"));
}

#[test]
fn repayment_updates_totals_and_bond_status() {
    let ctx = context(3);
    let (contract_id, _token_id, client, id) = funded(&ctx);
    let before = StorageSnapshot::capture(&ctx.env, &contract_id);

    client.repay_bond(&ctx.user(0).clone(), &id);
    let after = StorageSnapshot::capture(&ctx.env, &contract_id);

    let diff = before.diff(&after);
    let modified: Vec<&str> = diff
        .modified()
        .iter()
        .map(|change| change.key.as_str())
        .collect();
    assert!(modified.contains(&"total_repaid"));
    assert!(modified.contains(&"bonds"));
    assert!(after.get("total_repaid").unwrap().value.contains("10000"));
}

#[test]
fn snapshot_shows_locked_collateral_after_issuance() {
    let ctx = context(2);
    let (contract_id, _token_id, _client, _id) = issued(&ctx);
    let snapshot = StorageSnapshot::capture(&ctx.env, &contract_id);

    assert!(snapshot
        .get("total_collateral_locked")
        .unwrap()
        .value
        .contains("15000"));
    assert!(snapshot
        .get("total_funded")
        .unwrap()
        .value
        .contains("lo: 0"));
}

fn baseline_path() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("budget.json")
}

fn measure_repay() -> BudgetSnapshot {
    let ctx = context(3);
    let (_contract_id, _token_id, client, id) = funded(&ctx);
    client.repay_bond(&ctx.user(0).clone(), &id);
    BudgetSnapshot::last_invocation(&ctx.env)
}

fn hot_paths() -> [(&'static str, BudgetSnapshot); 1] {
    [("repay_bond", measure_repay())]
}

fn report(case: &str, cost: &BudgetSnapshot, recorded: &BudgetSnapshot) {
    let metrics = [
        (BudgetMetric::Cpu, cost.cpu_insns, recorded.cpu_insns),
        (BudgetMetric::Memory, cost.mem_bytes, recorded.mem_bytes),
    ];
    for (metric, actual, start) in metrics {
        let drift = if start == 0 {
            0.0
        } else {
            (actual as f64 - start as f64) * 100.0 / start as f64
        };
        println!(
            "BUDGET_SUMMARY case={case} metric={} actual={actual} baseline={start} drift={drift:+.2}%",
            metric.as_str()
        );
    }
}

#[test]
#[ignore = "rewrites examples/p2p_bonds/budget.json — run it deliberately, then commit the file"]
fn budget_baseline_records_current_costs() {
    let mut baseline = BudgetBaseline::new();
    for (case, cost) in hot_paths() {
        baseline.record(case, cost);
    }
    baseline.save(&baseline_path()).unwrap();
    println!("{}", baseline.to_json_string());
}

#[test]
#[ignore = "enforced by the Budget baseline workflow on a pinned runner"]
fn budget_baseline_rejects_drifted_costs() {
    let recorded = BudgetBaseline::load(&baseline_path()).expect(
        "examples/p2p_bonds/budget.json is missing; run budget_baseline_records_current_costs",
    );
    let tolerance = std::env::var("TESTKIT_BUDGET_TOLERANCE")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(10);

    let mut breaches = Vec::new();
    for (case, cost) in hot_paths() {
        match recorded.get(case) {
            Some(start) => {
                report(case, &cost, &start);
                breaches.extend(
                    recorded
                        .guard(case)
                        .tolerance_percent(tolerance)
                        .violations(&cost),
                );
            }
            None => println!("BUDGET_SUMMARY case={case} status=unrecorded"),
        }
    }
    if !breaches.is_empty() {
        let lines = breaches
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        panic!("budget drifted past {tolerance}%:\n{lines}");
    }
}
