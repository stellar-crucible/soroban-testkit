extern crate std;

use std::string::ToString;
use std::{println, vec::Vec};

use soroban_sdk::token::StellarAssetClient;
use soroban_sdk::{Address, Bytes, BytesN, Vec as SorobanVec};
use soroban_testkit_core::assert_storage_tier;
use soroban_testkit_core::budget::{BudgetBaseline, BudgetMetric, BudgetSnapshot};
use soroban_testkit_core::storage::{StorageSnapshot, StorageTier};
use soroban_testkit_example_smart_account::{Signature, SmartAccount, SmartAccountClient};
use soroban_testkit_fixtures::builder::TestContextBuilder;
use soroban_testkit_fixtures::TestContext;

const DELAY: u64 = 3_600;

fn context() -> TestContext {
    let mut ctx = TestContextBuilder::new().with_users(4).build();
    ctx.set_timestamp(1_000_000);
    ctx
}

fn key(ctx: &TestContext, seed: u8) -> BytesN<32> {
    BytesN::from_array(&ctx.env, &[seed; 32])
}

fn payload(ctx: &TestContext, label: &[u8]) -> BytesN<32> {
    ctx.env
        .crypto()
        .sha256(&Bytes::from_slice(&ctx.env, label))
        .to_bytes()
}

fn owner_signature(
    _ctx: &TestContext,
    client: &SmartAccountClient<'_>,
    owner: &BytesN<32>,
    payload: &BytesN<32>,
) -> Signature {
    Signature::Owner(owner.clone(), client.auth_digest(owner, payload))
}

fn setup(ctx: &TestContext) -> (Address, Address, BytesN<32>) {
    let sac = ctx
        .env
        .register_stellar_asset_contract_v2(ctx.admin.clone());
    let token_id = sac.address();
    let contract_id = ctx.env.register(SmartAccount, ());
    let owner = key(ctx, 1);
    let mut guardians: SorobanVec<Address> = SorobanVec::new(&ctx.env);
    guardians.push_back(ctx.user(0).clone());
    guardians.push_back(ctx.user(1).clone());
    guardians.push_back(ctx.user(2).clone());
    SmartAccountClient::new(&ctx.env, &contract_id).init(&owner, &guardians, &token_id, &DELAY);
    (contract_id, token_id, owner)
}

fn open_session(
    ctx: &TestContext,
    client: &SmartAccountClient<'_>,
    owner: &BytesN<32>,
    session_key: &BytesN<32>,
    limit: i128,
    expires_at: u64,
) {
    let p = payload(ctx, b"open");
    let sig = owner_signature(ctx, client, owner, &p);
    client.create_session(owner, &p, &sig, session_key, &limit, &expires_at);
}

#[test]
fn create_session_stays_inside_its_ceiling() {
    let ctx = context();
    let (contract_id, _token_id, owner) = setup(&ctx);
    let client = SmartAccountClient::new(&ctx.env, &contract_id);
    let session_key = key(&ctx, 2);
    let p = payload(&ctx, b"open");
    let sig = owner_signature(&ctx, &client, &owner, &p);

    soroban_testkit_core::budget_guard!(
        &ctx.env,
        "create_session",
        { cpu_max: 100_000_000, mem_max: 100_000_000 },
        || client.create_session(&owner, &p, &sig, &session_key, &5_000, &1_001_000)
    );
}

#[test]
fn spend_stays_inside_its_ceiling() {
    let ctx = context();
    let (contract_id, token_id, owner) = setup(&ctx);
    let client = SmartAccountClient::new(&ctx.env, &contract_id);
    let session_key = key(&ctx, 2);
    open_session(&ctx, &client, &owner, &session_key, 5_000, 1_001_000);
    StellarAssetClient::new(&ctx.env, &token_id).mint(&contract_id, &10_000);

    soroban_testkit_core::budget_guard!(
        &ctx.env,
        "spend",
        { cpu_max: 100_000_000, mem_max: 100_000_000 },
        || client.spend(&session_key, &ctx.user(3).clone(), &100)
    );
}

#[test]
fn rotate_signer_stays_inside_its_ceiling() {
    let ctx = context();
    let (contract_id, _token_id, owner) = setup(&ctx);
    let client = SmartAccountClient::new(&ctx.env, &contract_id);
    let p = payload(&ctx, b"rotate");
    let sig = owner_signature(&ctx, &client, &owner, &p);

    soroban_testkit_core::budget_guard!(
        &ctx.env,
        "rotate_signer",
        { cpu_max: 100_000_000, mem_max: 100_000_000 },
        || client.rotate_signer(&owner, &p, &sig, &key(&ctx, 3))
    );
}

#[test]
#[should_panic(expected = "BUDGET kind=ceiling case=spend metric=cpu_insns")]
fn a_spend_past_its_ceiling_fails_with_a_parseable_line() {
    let ctx = context();
    let (contract_id, token_id, owner) = setup(&ctx);
    let client = SmartAccountClient::new(&ctx.env, &contract_id);
    let session_key = key(&ctx, 2);
    open_session(&ctx, &client, &owner, &session_key, 5_000, 1_001_000);
    StellarAssetClient::new(&ctx.env, &token_id).mint(&contract_id, &10_000);

    soroban_testkit_core::budget_guard!(&ctx.env, "spend", { cpu_max: 1 }, || {
        client.spend(&session_key, &ctx.user(3).clone(), &100)
    });
}

#[test]
fn a_recorded_baseline_accepts_the_same_cost_and_flags_a_cheaper_one() {
    let ctx = context();
    let (contract_id, token_id, owner) = setup(&ctx);
    let client = SmartAccountClient::new(&ctx.env, &contract_id);
    let session_key = key(&ctx, 2);
    open_session(&ctx, &client, &owner, &session_key, 5_000, 1_001_000);
    StellarAssetClient::new(&ctx.env, &token_id).mint(&contract_id, &10_000);
    client.spend(&session_key, &ctx.user(3).clone(), &100);
    let measured = BudgetSnapshot::last_invocation(&ctx.env);

    let mut baseline = BudgetBaseline::new();
    baseline.record("spend", measured);

    baseline
        .guard("spend")
        .tolerance_percent(25)
        .run(&ctx.env, || {
            client.spend(&session_key, &ctx.user(3).clone(), &100);
        });

    let halved = BudgetSnapshot {
        cpu_insns: measured.cpu_insns / 2,
        mem_bytes: measured.mem_bytes / 2,
    };
    let violations = baseline
        .guard("spend")
        .baseline(Some(halved))
        .tolerance_percent(10)
        .violations(&measured);
    assert!(violations
        .iter()
        .any(|violation| violation.metric == BudgetMetric::Cpu));
}

#[test]
fn account_config_lives_in_instance_storage() {
    let ctx = context();
    let (contract_id, _token_id, _owner) = setup(&ctx);

    for entry in [
        "initialized",
        "owner",
        "token",
        "guardians",
        "threshold",
        "delay",
        "recovery",
    ] {
        assert_storage_tier!(&ctx.env, &contract_id, entry, StorageTier::Instance);
    }
}

#[test]
fn sessions_live_in_persistent_storage() {
    let ctx = context();
    let (contract_id, _token_id, owner) = setup(&ctx);
    let client = SmartAccountClient::new(&ctx.env, &contract_id);
    open_session(&ctx, &client, &owner, &key(&ctx, 2), 5_000, 1_001_000);

    assert_storage_tier!(&ctx.env, &contract_id, "sessions", StorageTier::Persistent);
    assert_storage_tier!(&ctx.env, &contract_id, "sessions*", StorageTier::Persistent);
}

#[test]
fn snapshot_holds_every_instance_key_and_the_session_map() {
    let ctx = context();
    let (contract_id, _token_id, _owner) = setup(&ctx);
    let snapshot = StorageSnapshot::capture(&ctx.env, &contract_id);

    assert_eq!(snapshot.in_tier(StorageTier::Instance).len(), 7);
    assert_eq!(snapshot.in_tier(StorageTier::Persistent).len(), 1);
    assert!(snapshot.in_tier(StorageTier::Temporary).is_empty());
    assert_eq!(
        snapshot.get("threshold").map(|entry| entry.value.as_str()),
        Some("2")
    );
}

#[test]
fn creating_a_session_rewrites_the_sessions_map() {
    let ctx = context();
    let (contract_id, _token_id, owner) = setup(&ctx);
    let client = SmartAccountClient::new(&ctx.env, &contract_id);
    let before = StorageSnapshot::capture(&ctx.env, &contract_id);

    open_session(&ctx, &client, &owner, &key(&ctx, 2), 5_000, 1_001_000);
    let after = StorageSnapshot::capture(&ctx.env, &contract_id);

    let diff = before.diff(&after);
    assert!(diff.added().is_empty() && diff.removed().is_empty());
    assert_eq!(diff.modified().len(), 1);
    assert_eq!(diff.modified()[0].key, "sessions");
}

#[test]
fn spending_rewrites_only_the_session_map() {
    let ctx = context();
    let (contract_id, token_id, owner) = setup(&ctx);
    let client = SmartAccountClient::new(&ctx.env, &contract_id);
    let session_key = key(&ctx, 2);
    open_session(&ctx, &client, &owner, &session_key, 5_000, 1_001_000);
    StellarAssetClient::new(&ctx.env, &token_id).mint(&contract_id, &10_000);
    let before = StorageSnapshot::capture(&ctx.env, &contract_id);

    client.spend(&session_key, &ctx.user(3).clone(), &250);
    let after = StorageSnapshot::capture(&ctx.env, &contract_id);

    let diff = before.diff(&after);
    let modified: Vec<&str> = diff
        .modified()
        .iter()
        .map(|change| change.key.as_str())
        .collect();
    assert_eq!(modified, vec!["sessions"]);
    assert_eq!(client.session(&session_key).spent, 250);
}

fn baseline_path() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("budget.json")
}

fn measure_spend() -> BudgetSnapshot {
    let ctx = context();
    let (contract_id, token_id, owner) = setup(&ctx);
    let client = SmartAccountClient::new(&ctx.env, &contract_id);
    let session_key = key(&ctx, 2);
    open_session(&ctx, &client, &owner, &session_key, 5_000, 1_001_000);
    StellarAssetClient::new(&ctx.env, &token_id).mint(&contract_id, &10_000);
    client.spend(&session_key, &ctx.user(3).clone(), &100);
    BudgetSnapshot::last_invocation(&ctx.env)
}

fn hot_paths() -> [(&'static str, BudgetSnapshot); 1] {
    [("spend", measure_spend())]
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
#[ignore = "rewrites examples/smart_account/budget.json — run it deliberately, then commit the file"]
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
        "examples/smart_account/budget.json is missing; run budget_baseline_records_current_costs",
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
