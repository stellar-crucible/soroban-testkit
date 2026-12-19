extern crate std;

use std::string::ToString;
use std::{println, vec::Vec};

use soroban_sdk::Address;
use soroban_testkit_core::assert_storage_tier;
use soroban_testkit_core::budget::{BudgetBaseline, BudgetMetric, BudgetSnapshot};
use soroban_testkit_core::storage::{StorageSnapshot, StorageTier};
use soroban_testkit_example_royalty_splitter::{RoyaltySplitter, RoyaltySplitterClient};
use soroban_testkit_fixtures::builder::TestContextBuilder;
use soroban_testkit_fixtures::TestContext;

fn context(users: usize) -> TestContext {
    TestContextBuilder::new().with_users(users).build()
}

fn deploy(ctx: &TestContext, schedule: &[(Address, u32)]) -> (Address, Address) {
    let sac = ctx
        .env
        .register_stellar_asset_contract_v2(ctx.admin.clone());
    let token_id = sac.address();
    let contract_id = ctx.env.register(RoyaltySplitter, ());
    let mut entries = soroban_sdk::Vec::new(&ctx.env);
    for (holder, bps) in schedule {
        entries.push_back((holder.clone(), *bps));
    }
    RoyaltySplitterClient::new(&ctx.env, &contract_id).init(&ctx.admin, &token_id, &entries);
    (contract_id, token_id)
}

fn mint(ctx: &TestContext, token_id: &Address, amount: i128) {
    soroban_sdk::token::StellarAssetClient::new(&ctx.env, token_id).mint(&ctx.admin, &amount);
}

#[test]
fn deposit_stays_inside_its_ceiling() {
    let ctx = context(2);
    let holder_a = ctx.user(0).clone();
    let holder_b = ctx.user(1).clone();
    let (contract_id, token_id) = deploy(&ctx, &[(holder_a, 6_000), (holder_b, 4_000)]);
    let client = RoyaltySplitterClient::new(&ctx.env, &contract_id);
    mint(&ctx, &token_id, 1_000);

    soroban_testkit_core::budget_guard!(
        &ctx.env,
        "deposit",
        { cpu_max: 50_000_000, mem_max: 50_000_000 },
        || client.deposit(&ctx.admin, &1_000)
    );
}

#[test]
fn claim_stays_inside_its_ceiling() {
    let ctx = context(2);
    let holder_a = ctx.user(0).clone();
    let holder_b = ctx.user(1).clone();
    let (contract_id, token_id) = deploy(&ctx, &[(holder_a.clone(), 6_000), (holder_b, 4_000)]);
    let client = RoyaltySplitterClient::new(&ctx.env, &contract_id);
    mint(&ctx, &token_id, 1_000);
    client.deposit(&ctx.admin, &1_000);

    soroban_testkit_core::budget_guard!(
        &ctx.env,
        "claim",
        { cpu_max: 50_000_000, mem_max: 50_000_000 },
        || client.claim(&holder_a)
    );
}

#[test]
fn read_views_stay_inside_their_ceilings() {
    let ctx = context(1);
    let holder = ctx.user(0).clone();
    let (contract_id, token_id) = deploy(&ctx, &[(holder.clone(), 10_000)]);
    let client = RoyaltySplitterClient::new(&ctx.env, &contract_id);
    mint(&ctx, &token_id, 500);
    client.deposit(&ctx.admin, &500);

    soroban_testkit_core::budget_guard!(
        &ctx.env,
        "claimable",
        { cpu_max: 20_000_000, mem_max: 20_000_000 },
        || client.claimable(&holder)
    );
    soroban_testkit_core::budget_guard!(
        &ctx.env,
        "dust",
        { cpu_max: 20_000_000, mem_max: 20_000_000 },
        || client.dust()
    );
}

#[test]
#[should_panic(expected = "BUDGET kind=ceiling case=deposit metric=cpu_insns")]
fn a_deposit_past_its_ceiling_fails_with_a_parseable_line() {
    let ctx = context(1);
    let holder = ctx.user(0).clone();
    let (contract_id, token_id) = deploy(&ctx, &[(holder, 10_000)]);
    let client = RoyaltySplitterClient::new(&ctx.env, &contract_id);
    mint(&ctx, &token_id, 100);

    soroban_testkit_core::budget_guard!(&ctx.env, "deposit", { cpu_max: 1 }, || {
        client.deposit(&ctx.admin, &100)
    });
}

#[test]
fn a_recorded_baseline_accepts_the_same_cost_and_flags_a_cheaper_one() {
    let ctx = context(1);
    let holder = ctx.user(0).clone();
    let (contract_id, token_id) = deploy(&ctx, &[(holder, 10_000)]);
    let client = RoyaltySplitterClient::new(&ctx.env, &contract_id);
    mint(&ctx, &token_id, 10_000);

    client.deposit(&ctx.admin, &100);
    let measured = BudgetSnapshot::last_invocation(&ctx.env);

    let mut baseline = BudgetBaseline::new();
    baseline.record("deposit", measured);

    baseline
        .guard("deposit")
        .tolerance_percent(25)
        .run(&ctx.env, || {
            client.deposit(&ctx.admin, &100);
        });

    let halved = BudgetSnapshot {
        cpu_insns: measured.cpu_insns / 2,
        mem_bytes: measured.mem_bytes / 2,
    };
    let violations = baseline
        .guard("deposit")
        .baseline(Some(halved))
        .tolerance_percent(10)
        .violations(&measured);
    assert!(
        violations
            .iter()
            .any(|violation| violation.metric == BudgetMetric::Cpu),
        "a call costing twice its baseline must be reported as growth"
    );
}

#[test]
fn config_lives_in_instance_storage() {
    let ctx = context(2);
    let holder_a = ctx.user(0).clone();
    let holder_b = ctx.user(1).clone();
    let (contract_id, _token_id) = deploy(&ctx, &[(holder_a, 5_000), (holder_b, 5_000)]);

    assert_storage_tier!(&ctx.env, &contract_id, "initialized", StorageTier::Instance);
    assert_storage_tier!(&ctx.env, &contract_id, "admin", StorageTier::Instance);
    assert_storage_tier!(&ctx.env, &contract_id, "token", StorageTier::Instance);
    assert_storage_tier!(
        &ctx.env,
        &contract_id,
        "total_deposits",
        StorageTier::Instance
    );
    assert_storage_tier!(
        &ctx.env,
        &contract_id,
        "total_claimed",
        StorageTier::Instance
    );
}

#[test]
fn schedule_and_claimed_maps_live_in_persistent_storage() {
    let ctx = context(1);
    let holder = ctx.user(0).clone();
    let (contract_id, _token_id) = deploy(&ctx, &[(holder, 10_000)]);

    assert_storage_tier!(&ctx.env, &contract_id, "shares", StorageTier::Persistent);
    assert_storage_tier!(&ctx.env, &contract_id, "claimed", StorageTier::Persistent);
    assert_storage_tier!(&ctx.env, &contract_id, "shares*", StorageTier::Persistent);
}

#[test]
fn deposit_rewrites_only_the_total_deposits_entry() {
    let ctx = context(2);
    let holder_a = ctx.user(0).clone();
    let holder_b = ctx.user(1).clone();
    let (contract_id, token_id) = deploy(&ctx, &[(holder_a.clone(), 5_000), (holder_b, 5_000)]);
    let client = RoyaltySplitterClient::new(&ctx.env, &contract_id);
    mint(&ctx, &token_id, 500);
    let before = StorageSnapshot::capture(&ctx.env, &contract_id);

    client.deposit(&ctx.admin, &500);
    let after = StorageSnapshot::capture(&ctx.env, &contract_id);

    let diff = before.diff(&after);
    assert!(diff.added().is_empty() && diff.removed().is_empty());
    assert_eq!(diff.modified().len(), 1);
    assert_eq!(diff.modified()[0].key, "total_deposits");
    assert!(diff.modified()[0].before.contains("lo: 0"));
    assert!(diff.modified()[0].after.contains("lo: 500"));
}

#[test]
fn claim_rewrites_claimed_and_total_claimed_entries() {
    let ctx = context(2);
    let holder_a = ctx.user(0).clone();
    let holder_b = ctx.user(1).clone();
    let (contract_id, token_id) = deploy(&ctx, &[(holder_a.clone(), 5_000), (holder_b, 5_000)]);
    let client = RoyaltySplitterClient::new(&ctx.env, &contract_id);
    mint(&ctx, &token_id, 1_000);
    client.deposit(&ctx.admin, &1_000);
    let before = StorageSnapshot::capture(&ctx.env, &contract_id);

    client.claim(&holder_a);
    let after = StorageSnapshot::capture(&ctx.env, &contract_id);

    let diff = before.diff(&after);
    assert!(diff.added().is_empty() && diff.removed().is_empty());
    let modified: Vec<&str> = diff
        .modified()
        .iter()
        .map(|change| change.key.as_str())
        .collect();
    assert!(modified.contains(&"total_claimed"));
    assert!(modified.contains(&"claimed"));
}

#[test]
fn snapshot_has_entries_in_instance_and_persistent_tiers() {
    let ctx = context(1);
    let holder = ctx.user(0).clone();
    let (contract_id, _token_id) = deploy(&ctx, &[(holder, 10_000)]);
    let snapshot = StorageSnapshot::capture(&ctx.env, &contract_id);

    assert_eq!(snapshot.in_tier(StorageTier::Instance).len(), 5);
    assert_eq!(snapshot.in_tier(StorageTier::Persistent).len(), 2);
    assert!(snapshot.in_tier(StorageTier::Temporary).is_empty());
    assert!(snapshot
        .get("total_deposits")
        .unwrap()
        .value
        .contains("lo: 0"));
}

fn baseline_path() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("budget.json")
}

fn measure(invocation: impl Fn(&RoyaltySplitterClient<'_>, &Address, &Address)) -> BudgetSnapshot {
    let ctx = context(1);
    let holder = ctx.user(0).clone();
    let (contract_id, token_id) = deploy(&ctx, &[(holder.clone(), 10_000)]);
    let client = RoyaltySplitterClient::new(&ctx.env, &contract_id);
    mint(&ctx, &token_id, 100_000);
    client.deposit(&ctx.admin, &1_000);
    client.claim(&holder);
    client.deposit(&ctx.admin, &1);
    invocation(&client, &holder, &ctx.admin);
    BudgetSnapshot::last_invocation(&ctx.env)
}

fn hot_paths() -> [(&'static str, BudgetSnapshot); 1] {
    [(
        "deposit",
        measure(|client, _holder, admin| {
            client.deposit(admin, &1);
        }),
    )]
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
#[ignore = "rewrites examples/royalty_splitter/budget.json — run it deliberately, then commit the file"]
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
        "examples/royalty_splitter/budget.json is missing; run budget_baseline_records_current_costs",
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
            .map(breaches_to_string)
            .collect::<Vec<_>>()
            .join("\n");
        panic!("budget drifted past {tolerance}%:\n{lines}");
    }
}

fn breaches_to_string(breach: &soroban_testkit_core::budget::BudgetViolation) -> String {
    breach.to_string()
}
