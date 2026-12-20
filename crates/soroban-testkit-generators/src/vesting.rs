//! Proptest strategies for vesting schedules, cliffs, linear/stepped unlocks
//! and revocation timestamps.

use proptest::prelude::*;

/// A vesting schedule with a linear unlock from `start` to `end` after `cliff`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VestingSchedule {
    pub start: u64,
    pub cliff: u64,
    pub end: u64,
    pub total_grant: i128,
}

/// A revocation scenario: a schedule, a revocation timestamp and the amount
/// already claimed before revocation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RevocationScenario {
    pub schedule: VestingSchedule,
    pub revoke_at: u64,
    pub claimed_before: i128,
}

/// Amount vested at `timestamp` under a linear schedule with a cliff.
pub fn vested_amount(schedule: VestingSchedule, timestamp: u64) -> i128 {
    if timestamp < schedule.cliff || timestamp < schedule.start {
        return 0;
    }
    if timestamp >= schedule.end {
        return schedule.total_grant;
    }
    let duration = schedule.end.saturating_sub(schedule.start).max(1) as i128;
    let elapsed = timestamp.saturating_sub(schedule.start) as i128;
    schedule.total_grant * elapsed / duration
}

/// Claimable amount at `timestamp` given `already_claimed`.
pub fn claimable_amount(schedule: VestingSchedule, timestamp: u64, already_claimed: i128) -> i128 {
    (vested_amount(schedule, timestamp) - already_claimed).max(0)
}

/// Splits a grant at revocation: `(claimed, remaining_unvested, revoked)`.
pub fn revocation_breakdown(
    schedule: VestingSchedule,
    revoke_at: u64,
    claimed_before: i128,
) -> (i128, i128, i128) {
    let vested = vested_amount(schedule, revoke_at);
    let claimed = claimed_before.min(vested).max(0);
    let remaining_unvested = (vested - claimed).max(0);
    let revoked = (schedule.total_grant - vested).max(0);
    (claimed, remaining_unvested, revoked)
}

fn grant_amount() -> impl Strategy<Value = i128> {
    prop_oneof![
        1 => 1i128..=10i128,
        1 => Just(1_000_000_000i128 * 10_000_000i128),
        2 => 1i128..=1_000_000_000_000i128,
    ]
}

/// Generates a strictly ordered vesting schedule (`start <= cliff <= end`).
pub fn vesting_schedule() -> impl Strategy<Value = VestingSchedule> {
    (
        0u64..=1_000_000u64,
        1u64..=1_000_000u64,
        0u32..=10_000u32,
        grant_amount(),
    )
        .prop_map(|(start, duration, cliff_bps, total_grant)| {
            let end = start.saturating_add(duration);
            let cliff = start + duration * u64::from(cliff_bps) / 10_000;
            VestingSchedule {
                start,
                cliff: cliff.min(end),
                end,
                total_grant,
            }
        })
}

/// Generates claim timestamps weighted towards `start - 1`, `cliff - 1`,
/// `cliff`, `end` and `end + 1`.
pub fn claim_timestamp_sequence(schedule: VestingSchedule) -> impl Strategy<Value = Vec<u64>> {
    let boundaries = vec![
        schedule.start.saturating_sub(1),
        schedule.cliff.saturating_sub(1),
        schedule.cliff,
        schedule.end,
        schedule.end.saturating_add(1),
    ];
    let start = schedule.start.saturating_sub(1);
    let end = schedule.end.saturating_add(1);
    proptest::collection::vec(
        prop_oneof![
            3 => proptest::sample::select(boundaries),
            1 => start..=end,
        ],
        1..=8,
    )
}

/// Generates a revocation scenario with a valid pre-revocation claim amount.
pub fn revocation_scenario() -> impl Strategy<Value = RevocationScenario> {
    vesting_schedule().prop_flat_map(|schedule| {
        let start = schedule.start.saturating_sub(1);
        let end = schedule.end.saturating_add(1);
        (start..=end, 0u32..=10_000u32).prop_map(move |(revoke_at, claimed_bps)| {
            let vested = vested_amount(schedule, revoke_at);
            let claimed_before = vested * i128::from(claimed_bps) / 10_000;
            RevocationScenario {
                schedule,
                revoke_at,
                claimed_before,
            }
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::strategy::ValueTree as _;
    use proptest::test_runner::TestRunner;

    #[test]
    fn schedules_are_ordered_and_boundaries_are_weighted() {
        let mut runner = TestRunner::deterministic();
        for _ in 0..20 {
            let schedule = vesting_schedule().new_tree(&mut runner).unwrap().current();
            assert!(schedule.start <= schedule.cliff);
            assert!(schedule.cliff <= schedule.end);
            assert!(schedule.total_grant > 0);
            let timestamps = claim_timestamp_sequence(schedule)
                .new_tree(&mut runner)
                .unwrap()
                .current();
            assert!(!timestamps.is_empty());
        }
    }

    #[test]
    fn dust_and_billion_token_grants_are_reachable() {
        let mut runner = TestRunner::deterministic();
        let mut saw_dust = false;
        let mut saw_billion = false;
        for _ in 0..200 {
            let schedule = vesting_schedule().new_tree(&mut runner).unwrap().current();
            if schedule.total_grant <= 10 {
                saw_dust = true;
            }
            if schedule.total_grant >= 1_000_000_000 * 10_000_000 {
                saw_billion = true;
            }
        }
        assert!(saw_dust && saw_billion);
    }

    proptest! {
        #[test]
        fn conservation_holds_across_revocation_scenarios(scenario in revocation_scenario()) {
            let (claimed, remaining, revoked) = revocation_breakdown(
                scenario.schedule,
                scenario.revoke_at,
                scenario.claimed_before,
            );
            prop_assert_eq!(claimed + remaining + revoked, scenario.schedule.total_grant);
            prop_assert!(claimed >= 0 && remaining >= 0 && revoked >= 0);
        }

        #[test]
        fn vested_amount_is_monotonic(schedule in vesting_schedule(), a in 0u64..=2_000_000u64, b in 0u64..=2_000_000u64) {
            let (early, late) = if a <= b { (a, b) } else { (b, a) };
            prop_assert!(vested_amount(schedule, early) <= vested_amount(schedule, late));
            prop_assert!(vested_amount(schedule, late) <= schedule.total_grant);
        }
    }
}
