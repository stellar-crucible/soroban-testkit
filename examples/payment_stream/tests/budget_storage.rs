//! Cost and footprint of the streaming contract, measured with
//! `soroban-testkit-core` and checked with `soroban-testkit-assert`: a budget
//! ceiling for every user-facing call, a committed `budget.json` baseline, and
//! how streams occupy and rewrite storage.

mod common;

use common::*;
use soroban_testkit_assert::assert_storage_tier_count;
use soroban_testkit_core::budget::{BudgetBaseline, BudgetGuard, BudgetMetric, BudgetSnapshot};
use soroban_testkit_core::storage::StorageSnapshot;
use soroban_testkit_core::StorageFragmentationAnalyzer;
use std::path::{Path, PathBuf};

/// Generous ceilings for one call: a token transfer, a small number of storage
/// writes, and an event. They catch a regression of an order of magnitude, not
/// noise.
const CPU_CEILING: u64 = 50_000_000;
const MEM_CEILING: u64 = 10_000_000;

#[test]
fn every_user_facing_call_fits_its_budget() {
    let mut streams = PaymentStreams::new();
    let env = streams.ctx.env.clone();
    let guard = |case: &str| {
        BudgetGuard::new(case)
            .cpu_ceiling(CPU_CEILING)
            .mem_ceiling(MEM_CEILING)
    };

    let stream = guard("create_stream").run(&env, || streams.start(DEPOSIT, DURATION));
    streams.advance_time(900);
    guard("withdraw").run(&env, || streams.withdraw(&streams.recipient, stream.id));
    guard("retarget").run(&env, || {
        streams.retarget(&streams.recipient, stream.id, &streams.recipient2)
    });
    guard("cancel").run(&env, || streams.cancel(&streams.sender, stream.id));
}

#[test]
fn create_stream_initialises_counters_and_one_persistent_entry() {
    let streams = PaymentStreams::new();
    let env = streams.ctx.env.clone();
    let before = StorageSnapshot::capture(&env, &streams.contract_id);

    streams.start(DEPOSIT, DURATION);

    let diff = before.diff(&StorageSnapshot::capture(&env, &streams.contract_id));
    // Two instance counters (stream count, total deposited) and one persistent
    // stream entry.
    assert_eq!(diff.added().len(), 3, "added: {:?}", diff.added());
    assert!(diff.removed().is_empty());
    assert_storage_tier_count!(&env, &streams.contract_id, {
        instance: 2,
        persistent: 1,
        temporary: 0,
    });
}

#[test]
fn each_stream_gets_its_own_persistent_entry() {
    let streams = PaymentStreams::new();
    let env = streams.ctx.env.clone();
    streams.start(DEPOSIT, DURATION);
    let before = StorageSnapshot::capture(&env, &streams.contract_id);

    streams.create(&streams.sender2, &streams.recipient2, 2_000 * ONE, DURATION);

    let diff = before.diff(&StorageSnapshot::capture(&env, &streams.contract_id));
    assert_eq!(diff.added().len(), 1, "added: {:?}", diff.added());
    assert!(diff.removed().is_empty());
    assert!(!diff.modified().is_empty());
    assert_storage_tier_count!(&env, &streams.contract_id, {
        instance: 2,
        persistent: 2,
        temporary: 0,
    });
}

#[test]
fn withdraw_rewrites_the_stream_in_place() {
    let mut streams = PaymentStreams::new();
    let env = streams.ctx.env.clone();
    let stream = streams.start(DEPOSIT, DURATION);
    streams.advance_time(900);
    // First withdrawal creates the lifetime withdrawn counter.
    streams.withdraw(&streams.recipient, stream.id);
    let before = StorageSnapshot::capture(&env, &streams.contract_id);

    streams.advance_time(900);
    streams.withdraw(&streams.recipient, stream.id);

    let diff = before.diff(&StorageSnapshot::capture(&env, &streams.contract_id));
    assert!(diff.added().is_empty(), "added: {:?}", diff.added());
    assert!(diff.removed().is_empty());
    assert!(!diff.modified().is_empty());
    assert_storage_tier_count!(&env, &streams.contract_id, {
        instance: 3,
        persistent: 1,
        temporary: 0,
    });
}

#[test]
fn cancel_rewrites_the_stream_in_place() {
    let mut streams = PaymentStreams::new();
    let env = streams.ctx.env.clone();
    let first = streams.start(DEPOSIT, DURATION);
    let second = streams.start(DEPOSIT, DURATION);
    streams.advance_time(900);
    // First cancellation creates the lifetime refunded counter.
    streams.cancel(&streams.sender, first.id);
    let before = StorageSnapshot::capture(&env, &streams.contract_id);

    streams.cancel(&streams.sender, second.id);

    let diff = before.diff(&StorageSnapshot::capture(&env, &streams.contract_id));
    assert!(diff.added().is_empty(), "added: {:?}", diff.added());
    assert!(diff.removed().is_empty());
    assert!(!diff.modified().is_empty());
    assert_storage_tier_count!(&env, &streams.contract_id, {
        instance: 3,
        persistent: 2,
        temporary: 0,
    });
}

#[test]
fn retarget_rewrites_only_the_stream_entry() {
    let streams = PaymentStreams::new();
    let env = streams.ctx.env.clone();
    let stream = streams.start(DEPOSIT, DURATION);
    let before = StorageSnapshot::capture(&env, &streams.contract_id);

    streams.retarget(&streams.recipient, stream.id, &streams.recipient2);

    let diff = before.diff(&StorageSnapshot::capture(&env, &streams.contract_id));
    assert!(diff.added().is_empty());
    assert!(diff.removed().is_empty());
    assert_eq!(diff.modified().len(), 1);
    assert_storage_tier_count!(&env, &streams.contract_id, {
        instance: 2,
        persistent: 1,
        temporary: 0,
    });
}

#[test]
fn storage_uses_only_instance_and_persistent_tiers() {
    let mut streams = PaymentStreams::new();
    let env = streams.ctx.env.clone();
    let stream = streams.start(DEPOSIT, DURATION);
    streams.advance_time(900);
    streams.withdraw(&streams.recipient, stream.id);
    streams.advance_time(900);
    streams.retarget(&streams.recipient, stream.id, &streams.recipient2);
    streams.cancel(&streams.sender, stream.id);

    assert_storage_tier_count!(&env, &streams.contract_id, {
        instance: 4,
        persistent: 1,
        temporary: 0,
    });
}

#[test]
fn fragmentation_report_covers_the_stream_storage() {
    let mut streams = PaymentStreams::new();
    let env = streams.ctx.env.clone();
    let first = streams.start(DEPOSIT, DURATION);
    streams.create(&streams.sender2, &streams.recipient2, 2_000 * ONE, DURATION);
    streams.advance_time(900);
    streams.withdraw(&streams.recipient, first.id);
    streams.cancel(&streams.sender, first.id);

    let report = StorageFragmentationAnalyzer::new()
        .with_overhead_threshold(0.5)
        .with_stroop_rate_per_byte(100)
        .analyze(&env, &streams.contract_id);

    assert!(!report.entries.is_empty());
    assert!(report.total_bytes > 0);
    assert!(report.to_markdown().contains("## Tier Breakdown"));
}

fn baseline_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("budget.json")
}

#[test]
fn committed_budget_baseline_loads_and_covers_the_hot_paths() {
    let committed = BudgetBaseline::load(&baseline_path())
        .expect("examples/payment_stream/budget.json must exist and parse");

    assert_eq!(committed.len(), 4);
    assert_eq!(
        committed
            .cases()
            .map(|(case, _)| case)
            .collect::<Vec<&str>>(),
        ["cancel", "create_stream", "retarget", "withdraw"]
    );

    for (case, cost) in committed.cases() {
        assert!(
            cost.cpu_insns > 0 && cost.mem_bytes > 0,
            "case {case} must record positive CPU and memory costs"
        );
    }

    let round_tripped = BudgetBaseline::parse(&committed.to_json_string())
        .expect("serialized baseline must parse cleanly");
    assert_eq!(round_tripped, committed);
}

fn hot_paths() -> [(&'static str, BudgetSnapshot); 4] {
    let create = PaymentStreams::new();
    create.start(DEPOSIT, DURATION);
    let create_cost = BudgetSnapshot::last_invocation(&create.ctx.env);

    let mut withdraw = PaymentStreams::new();
    let stream = withdraw.start(DEPOSIT, DURATION);
    withdraw.advance_time(900);
    withdraw.withdraw(&withdraw.recipient, stream.id);
    let withdraw_cost = BudgetSnapshot::last_invocation(&withdraw.ctx.env);

    let mut retarget = PaymentStreams::new();
    let stream = retarget.start(DEPOSIT, DURATION);
    retarget.advance_time(900);
    retarget.retarget(&retarget.recipient, stream.id, &retarget.recipient2);
    let retarget_cost = BudgetSnapshot::last_invocation(&retarget.ctx.env);

    let mut cancel = PaymentStreams::new();
    let stream = cancel.start(DEPOSIT, DURATION);
    cancel.advance_time(900);
    cancel.cancel(&cancel.sender, stream.id);
    let cancel_cost = BudgetSnapshot::last_invocation(&cancel.ctx.env);

    [
        ("create_stream", create_cost),
        ("withdraw", withdraw_cost),
        ("retarget", retarget_cost),
        ("cancel", cancel_cost),
    ]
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
#[ignore = "rewrites examples/payment_stream/budget.json — run it deliberately, then commit the file"]
fn budget_baseline_records_current_costs() {
    let mut baseline = BudgetBaseline::new();
    for (case, cost) in hot_paths() {
        baseline.record(case, cost);
    }

    baseline.save(&baseline_path()).unwrap();
    println!("{}", baseline.to_json_string());
}

#[test]
#[ignore = "enforced on a pinned runner against examples/payment_stream/budget.json"]
fn budget_baseline_rejects_drifted_costs() {
    let recorded = BudgetBaseline::load(&baseline_path()).expect(
        "examples/payment_stream/budget.json is missing; run budget_baseline_records_current_costs",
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
            .map(|breach| breach.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        panic!("budget drifted past {tolerance}%:\n{lines}");
    }
}
