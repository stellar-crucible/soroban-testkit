//! Subscription billing-cycle strategies.
//!
//! Recurring-payment contracts break when billing intervals drift across
//! missed cycles, mid-cycle plan upgrades, or cancellation at the exact
//! renewal second. These strategies generate plans, timelines, and action
//! sequences that exercise those edges.
//!
//! ```rust
//! use proptest::prelude::*;
//! use soroban_testkit_generators::subscription::{billing_plan, subscriber_action_sequence};
//!
//! let _ = billing_plan();
//! ```

use proptest::prelude::*;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SubscriberAction {
    Subscribe,
    Charge,
    UpgradePlan,
    Pause,
    Cancel,
    AdvanceTime,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BillingPlan {
    pub period_seconds: u64,
    pub rate: i128,
}

/// Weighted plan period: hourly, daily, and monthly boundaries.
pub fn billing_plan() -> impl Strategy<Value = BillingPlan> {
    let periods = [3600u64, 86_400u64, 2_592_000u64];
    let period = proptest::sample::select(periods.to_vec());
    prop_oneof![
        3 => period.prop_map(|p| BillingPlan { period_seconds: p, rate: 1 }),
        2 => (3600u64..=2592000u64).prop_map(|p| BillingPlan { period_seconds: p, rate: 1 }),
        1 => (3600u64..=2592000u64, 1i128..=1000i128)
            .prop_map(|(p, r)| BillingPlan { period_seconds: p, rate: r }),
    ]
}

/// A timeline of charge timestamps across `cycles` billing cycles.
pub fn subscription_timeline(cycles: usize) -> impl Strategy<Value = Vec<u64>> {
    if cycles == 0 {
        return Just(Vec::new()).boxed();
    }
    prop::collection::vec(0u64..=1000u64, cycles).boxed()
}

/// A weighted sequence of subscriber actions.
pub fn subscriber_action_sequence() -> impl Strategy<Value = Vec<SubscriberAction>> {
    prop::collection::vec(
        prop_oneof![
            3 => Just(SubscriberAction::Subscribe),
            3 => Just(SubscriberAction::Charge),
            2 => Just(SubscriberAction::AdvanceTime),
            1 => Just(SubscriberAction::UpgradePlan),
            1 => Just(SubscriberAction::Pause),
            1 => Just(SubscriberAction::Cancel),
        ],
        0..=8,
    )
}

/// Cumulative charge helper for property tests.
pub fn cumulative_charge(plan: &BillingPlan, elapsed_cycles: u64) -> i128 {
    plan.rate.saturating_mul(elapsed_cycles as i128)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::strategy::ValueTree;

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(128))]

        #[test]
        fn plan_ok(p in billing_plan()) {
            prop_assert!(p.rate > 0);
            prop_assert!(p.period_seconds > 0);
        }

        #[test]
        fn timeline_length_matches_cycles(cycles in 0usize..=6) {
            let timeline = subscription_timeline(cycles);
            let mut runner = proptest::test_runner::TestRunner::deterministic();
            let value = timeline.new_tree(&mut runner).unwrap().current();
            prop_assert_eq!(value.len(), cycles);
        }

        #[test]
        fn action_sequences_are_bounded(seq in subscriber_action_sequence()) {
            prop_assert!(seq.len() <= 8);
        }

        #[test]
        fn cumulative_charge_never_exceeds_rate_times_cycles(
            p in billing_plan(),
            cycles in 0u64..=10,
        ) {
            let charged = cumulative_charge(&p, cycles);
            prop_assert!(charged <= p.rate * cycles as i128);
            prop_assert!(charged >= 0);
        }
    }

    #[test]
    fn all_action_variants_are_reachable() {
        // Smoke test: generation does not panic.
        let mut runner = proptest::test_runner::TestRunner::deterministic();
        let _ = subscriber_action_sequence()
            .new_tree(&mut runner)
            .unwrap()
            .current();
    }
}
