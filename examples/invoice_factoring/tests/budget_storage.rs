extern crate std;

use std::string::ToString;
use std::{println, vec::Vec};

use soroban_sdk::token::StellarAssetClient;
use soroban_sdk::Address;
use soroban_testkit_core::assert_storage_tier;
use soroban_testkit_core::budget::{BudgetBaseline, BudgetMetric, BudgetSnapshot};
use soroban_testkit_core::storage::{StorageSnapshot, StorageTier};
use soroban_testkit_example_invoice_factoring::{InvoiceFactoring, InvoiceFactoringClient};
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
    let contract_id = ctx.env.register(InvoiceFactoring, ());
    InvoiceFactoringClient::new(&ctx.env, &contract_id).init(&ctx.admin, &token_id, &500);
    (contract_id, token_id)
}

fn confirmed(ctx: &TestContext) -> (Address, Address, InvoiceFactoringClient<'_>, u64) {
    let (contract_id, token_id) = deploy(ctx);
    let client = InvoiceFactoringClient::new(&ctx.env, &contract_id);
    let id = client.issue_invoice(
        &ctx.user(0).clone(),
        &ctx.user(1).clone(),
        &10_000,
        &1_000,
        &MATURITY,
    );
    StellarAssetClient::new(&ctx.env, &token_id).mint(&ctx.user(2).clone(), &20_000);
    client.confirm_invoice(&ctx.user(1).clone(), &id);
    (contract_id, token_id, client, id)
}

fn funded(ctx: &TestContext) -> (Address, Address, InvoiceFactoringClient<'_>, u64) {
    let (contract_id, token_id, client, id) = confirmed(ctx);
    client.fund_invoice(&ctx.user(2).clone(), &id);
    StellarAssetClient::new(&ctx.env, &token_id).mint(&ctx.user(1).clone(), &10_000);
    (contract_id, token_id, client, id)
}

#[test]
fn issue_stays_inside_its_ceiling() {
    let ctx = context(3);
    let (contract_id, _token_id) = deploy(&ctx);
    let client = InvoiceFactoringClient::new(&ctx.env, &contract_id);

    soroban_testkit_core::budget_guard!(
        &ctx.env,
        "issue_invoice",
        { cpu_max: 50_000_000, mem_max: 50_000_000 },
        || client.issue_invoice(
            &ctx.user(0).clone(),
            &ctx.user(1).clone(),
            &10_000,
            &1_000,
            &MATURITY,
        )
    );
}

#[test]
fn fund_stays_inside_its_ceiling() {
    let ctx = context(3);
    let (_contract_id, _token_id, client, id) = confirmed(&ctx);

    soroban_testkit_core::budget_guard!(
        &ctx.env,
        "fund_invoice",
        { cpu_max: 100_000_000, mem_max: 100_000_000 },
        || client.fund_invoice(&ctx.user(2).clone(), &id)
    );
}

#[test]
fn settle_stays_inside_its_ceiling() {
    let ctx = context(3);
    let (_contract_id, _token_id, client, id) = funded(&ctx);

    soroban_testkit_core::budget_guard!(
        &ctx.env,
        "settle_invoice",
        { cpu_max: 100_000_000, mem_max: 100_000_000 },
        || client.settle_invoice(&ctx.user(1).clone(), &id)
    );
}

#[test]
#[should_panic(expected = "BUDGET kind=ceiling case=settle_invoice metric=cpu_insns")]
fn a_settlement_past_its_ceiling_fails_with_a_parseable_line() {
    let ctx = context(3);
    let (_contract_id, _token_id, client, id) = funded(&ctx);

    soroban_testkit_core::budget_guard!(&ctx.env, "settle_invoice", { cpu_max: 1 }, || {
        client.settle_invoice(&ctx.user(1).clone(), &id)
    });
}

#[test]
fn a_recorded_baseline_accepts_the_same_cost_and_flags_a_cheaper_one() {
    let ctx = context(3);
    let (_contract_id, _token_id, client, id) = confirmed(&ctx);
    client.fund_invoice(&ctx.user(2).clone(), &id);
    StellarAssetClient::new(&ctx.env, &client.token()).mint(&ctx.user(1).clone(), &10_000);
    client.settle_invoice(&ctx.user(1).clone(), &id);
    let measured = BudgetSnapshot::last_invocation(&ctx.env);

    let mut baseline = BudgetBaseline::new();
    baseline.record("settle", measured);

    let ctx2 = context(3);
    let (_contract_id, _token_id, client2, id2) = funded(&ctx2);
    baseline
        .guard("settle")
        .tolerance_percent(25)
        .run(&ctx2.env, || {
            client2.settle_invoice(&ctx2.user(1).clone(), &id2);
        });

    let halved = BudgetSnapshot {
        cpu_insns: measured.cpu_insns / 2,
        mem_bytes: measured.mem_bytes / 2,
    };
    let violations = baseline
        .guard("settle")
        .baseline(Some(halved))
        .tolerance_percent(10)
        .violations(&measured);
    assert!(violations
        .iter()
        .any(|violation| violation.metric == BudgetMetric::Cpu));
}

#[test]
fn config_lives_in_instance_storage() {
    let ctx = context(1);
    let (contract_id, _token_id) = deploy(&ctx);

    assert_storage_tier!(&ctx.env, &contract_id, "initialized", StorageTier::Instance);
    assert_storage_tier!(&ctx.env, &contract_id, "admin", StorageTier::Instance);
    assert_storage_tier!(&ctx.env, &contract_id, "token", StorageTier::Instance);
    assert_storage_tier!(&ctx.env, &contract_id, "fee_bps", StorageTier::Instance);
    assert_storage_tier!(&ctx.env, &contract_id, "next_id", StorageTier::Instance);
    assert_storage_tier!(
        &ctx.env,
        &contract_id,
        "total_funded",
        StorageTier::Instance
    );
}

#[test]
fn invoices_live_in_persistent_storage() {
    let ctx = context(3);
    let (contract_id, _token_id) = deploy(&ctx);
    let client = InvoiceFactoringClient::new(&ctx.env, &contract_id);
    client.issue_invoice(
        &ctx.user(0).clone(),
        &ctx.user(1).clone(),
        &1_000,
        &500,
        &MATURITY,
    );

    assert_storage_tier!(&ctx.env, &contract_id, "invoices", StorageTier::Persistent);
    assert_storage_tier!(&ctx.env, &contract_id, "invoices*", StorageTier::Persistent);
}

#[test]
fn issuing_an_invoice_adds_the_invoices_map_and_bumps_next_id() {
    let ctx = context(3);
    let (contract_id, _token_id) = deploy(&ctx);
    let client = InvoiceFactoringClient::new(&ctx.env, &contract_id);
    client.issue_invoice(
        &ctx.user(0).clone(),
        &ctx.user(1).clone(),
        &1_000,
        &500,
        &MATURITY,
    );
    let before = StorageSnapshot::capture(&ctx.env, &contract_id);

    client.issue_invoice(
        &ctx.user(0).clone(),
        &ctx.user(1).clone(),
        &2_000,
        &500,
        &MATURITY,
    );
    let after = StorageSnapshot::capture(&ctx.env, &contract_id);

    let diff = before.diff(&after);
    assert!(diff.added().is_empty() && diff.removed().is_empty());
    let modified: Vec<&str> = diff
        .modified()
        .iter()
        .map(|change| change.key.as_str())
        .collect();
    assert!(modified.contains(&"next_id"));
    assert!(modified.contains(&"invoices"));
}

#[test]
fn settlement_updates_totals_and_invoice_map() {
    let ctx = context(3);
    let (contract_id, _token_id, client, id) = funded(&ctx);
    let before = StorageSnapshot::capture(&ctx.env, &contract_id);

    client.settle_invoice(&ctx.user(1).clone(), &id);
    let after = StorageSnapshot::capture(&ctx.env, &contract_id);

    let diff = before.diff(&after);
    let modified: Vec<&str> = diff
        .modified()
        .iter()
        .map(|change| change.key.as_str())
        .collect();
    for key in ["total_repaid", "total_lp_paid", "total_fees", "invoices"] {
        assert!(modified.contains(&key), "expected {key} to be modified");
    }
    assert!(after.get("total_repaid").unwrap().value.contains("10000"));
    assert!(after.get("total_lp_paid").unwrap().value.contains("9950"));
    assert!(after.get("total_fees").unwrap().value.contains("50"));
}

#[test]
fn snapshot_holds_config_and_invoices_in_their_tiers() {
    let ctx = context(3);
    let (contract_id, _token_id, _client, _id) = confirmed(&ctx);
    let snapshot = StorageSnapshot::capture(&ctx.env, &contract_id);

    assert_eq!(snapshot.in_tier(StorageTier::Persistent).len(), 1);
    assert_eq!(snapshot.in_tier(StorageTier::Instance).len(), 9);
    assert!(snapshot.in_tier(StorageTier::Temporary).is_empty());
    assert_eq!(
        snapshot.get("fee_bps").map(|entry| entry.value.as_str()),
        Some("500")
    );
}

fn baseline_path() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("budget.json")
}

fn measure_settle() -> BudgetSnapshot {
    let ctx = context(3);
    let (_contract_id, _token_id, client, id) = funded(&ctx);
    client.settle_invoice(&ctx.user(1).clone(), &id);
    BudgetSnapshot::last_invocation(&ctx.env)
}

fn hot_paths() -> [(&'static str, BudgetSnapshot); 1] {
    [("settle_invoice", measure_settle())]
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
#[ignore = "rewrites examples/invoice_factoring/budget.json — run it deliberately, then commit the file"]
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
        "examples/invoice_factoring/budget.json is missing; run budget_baseline_records_current_costs",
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
