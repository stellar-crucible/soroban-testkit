//! soroban-testkit-fixtures: quadratic funding setup, donations, matching, claims.

mod common;

use common::{Fixture, END, ONE, POOL, START};
use soroban_testkit_example_quadratic_funding::matching_for_weight;
use soroban_testkit_fixtures::TestContextBuilder;

#[test]
fn deploys_and_initializes_round() {
    let fx = Fixture::new();
    let round = fx.client().round();
    assert_eq!(round.admin, fx.admin);
    assert_eq!(round.token, fx.token);
    assert_eq!(round.matching_pool, POOL);
    assert_eq!(round.start, START);
    assert_eq!(round.end, END);
    assert!(!round.finalized);
    assert_eq!(round.project_count, 2);
}

#[test]
fn registers_projects_with_unique_ids() {
    let fx = Fixture::new();
    let p1 = fx.client().project(&1u32).unwrap();
    let p2 = fx.client().project(&2u32).unwrap();
    assert_eq!(p1.owner, fx.owner_a);
    assert_eq!(p2.owner, fx.owner_b);
    assert!(fx.client().project(&9u32).is_none());
}

#[test]
fn donation_moves_tokens_into_escrow() {
    let fx = Fixture::new();
    let amount = 100 * ONE;
    fx.fund_donor_a(amount);
    assert_eq!(fx.token_client().balance(&fx.donor_a), amount);

    fx.client().donate(&fx.donor_a, &1u32, &amount);
    assert_eq!(fx.token_client().balance(&fx.donor_a), 0);
    // Contract holds the matching pool plus the escrowed donation.
    assert_eq!(fx.token_client().balance(&fx.contract), POOL + amount);
}

#[test]
fn donation_accumulates_per_donor() {
    let fx = Fixture::new();
    fx.pledge(&fx.donor_a, 1, 10 * ONE);
    let total = fx.pledge(&fx.donor_a, 1, 15 * ONE);
    assert_eq!(total, 25 * ONE);
    assert_eq!(fx.client().donation(&1u32, &fx.donor_a), 25 * ONE);
    assert_eq!(
        fx.client().project(&1u32).unwrap().direct_donations,
        25 * ONE
    );
}

#[test]
fn donation_updates_sqrt_sum() {
    let fx = Fixture::new();
    fx.pledge(&fx.donor_a, 1, 100 * ONE);
    let project = fx.client().project(&1u32).unwrap();
    assert_eq!(project.sqrt_sum, 31_622);
    assert_eq!(project.direct_donations, 100 * ONE);
}

#[test]
fn finalize_computes_quadratic_matching() {
    let fx = Fixture::new();
    fx.pledge(&fx.donor_a, 1, 100 * ONE);
    fx.pledge(&fx.donor_b, 2, 25 * ONE);
    let round = fx.finalize();

    let p1 = fx.client().project(&1u32).unwrap();
    let p2 = fx.client().project(&2u32).unwrap();
    assert!(round.finalized);
    assert_eq!(p1.weight, 31_622u128 * 31_622u128);
    assert_eq!(p2.weight, 15_811u128 * 15_811u128);
    assert!(p1.matching > p2.matching);
    assert_eq!(
        p1.matching,
        matching_for_weight(POOL, p1.weight, round.total_weight)
    );
    assert_eq!(
        p2.matching,
        matching_for_weight(POOL, p2.weight, round.total_weight)
    );
}

#[test]
fn finalize_splits_pool_proportionally_to_weights() {
    let fx = Fixture::new();
    fx.pledge(&fx.donor_a, 1, 100 * ONE);
    fx.pledge(&fx.donor_b, 1, 100 * ONE);
    fx.pledge(&fx.donor_c, 2, 25 * ONE);
    let round = fx.finalize();

    let p1 = fx.client().project(&1u32).unwrap();
    let p2 = fx.client().project(&2u32).unwrap();
    // Project 1 gets four times the sqrt weight of project 2 (2 donors x 100).
    assert!(p1.weight > p2.weight * 4);
    assert!(p1.matching > p2.matching);
    assert!(p1.matching + p2.matching <= POOL);
    assert_eq!(round.distributed_matching, p1.matching + p2.matching);
}

#[test]
fn claim_pays_direct_donations_and_matching() {
    let fx = Fixture::new();
    fx.pledge(&fx.donor_a, 1, 100 * ONE);
    fx.pledge(&fx.donor_b, 2, 25 * ONE);
    fx.finalize();

    let p1 = fx.client().project(&1u32).unwrap();
    let payout = fx.client().claim(&1u32);
    assert_eq!(payout, 100 * ONE + p1.matching);
    assert_eq!(fx.token_client().balance(&fx.owner_a), payout);
}

#[test]
fn claim_marks_project_as_claimed() {
    let fx = Fixture::new();
    fx.pledge(&fx.donor_a, 1, 100 * ONE);
    fx.finalize();
    assert!(!fx.client().project(&1u32).unwrap().claimed);
    fx.client().claim(&1u32);
    assert!(fx.client().project(&1u32).unwrap().claimed);
}

#[test]
fn multiple_donors_boost_matching_weight() {
    let fx = Fixture::new();
    // One donor gives 100 tokens to project 1.
    fx.pledge(&fx.donor_a, 1, 100 * ONE);
    // Three donors each give 100 tokens to project 2.
    fx.pledge(&fx.donor_a, 2, 100 * ONE);
    fx.pledge(&fx.donor_b, 2, 100 * ONE);
    fx.pledge(&fx.donor_c, 2, 100 * ONE);
    fx.finalize();

    let p1 = fx.client().project(&1u32).unwrap();
    let p2 = fx.client().project(&2u32).unwrap();
    assert!(p2.weight > p1.weight);
    assert!(p2.matching > p1.matching);
}

#[test]
fn context_builder_creates_donors_for_round_scenarios() {
    let ctx = TestContextBuilder::new().with_users(5).build();
    assert_eq!(ctx.users.len(), 5);
}
