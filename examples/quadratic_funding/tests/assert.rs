//! soroban-testkit-assert: authorization, error paths, and replay protection.

mod common;

use common::{Fixture, END, ONE, START};
use soroban_testkit_assert::{AuthMatcher, EventMatcher};
use soroban_testkit_example_quadratic_funding::QfError;

#[test]
fn initialize_twice_fails() {
    let fx = Fixture::new();
    let res = fx
        .client()
        .try_initialize(&fx.admin, &fx.token, &(POOL_TWO), &START, &END);
    assert_eq!(res.unwrap_err().unwrap(), QfError::AlreadyInitialized);
}

const POOL_TWO: i128 = 1_000 * ONE;

#[test]
fn register_project_requires_owner_auth() {
    let fx = Fixture::new();
    fx.env.set_auths(&[]);
    let res = fx.client().try_register_project(&fx.owner_a, &3u32);
    assert!(res.is_err());
    let _matcher = AuthMatcher::new(&fx.env);
    let _events = EventMatcher::new(&fx.env);
}

#[test]
fn duplicate_project_registration_fails() {
    let fx = Fixture::new();
    let res = fx.client().try_register_project(&fx.owner_a, &1u32);
    assert_eq!(res.unwrap_err().unwrap(), QfError::ProjectExists);
}

#[test]
fn donation_before_round_start_fails() {
    let fx = Fixture::new();
    fx.fund_donor_a(10 * ONE);
    fx.set_time(START - 1);
    let res = fx.client().try_donate(&fx.donor_a, &1u32, &ONE);
    assert_eq!(res.unwrap_err().unwrap(), QfError::RoundNotActive);
}

#[test]
fn donation_after_round_end_fails() {
    let fx = Fixture::new();
    fx.fund_donor_a(10 * ONE);
    fx.set_time(END);
    let res = fx.client().try_donate(&fx.donor_a, &1u32, &ONE);
    assert_eq!(res.unwrap_err().unwrap(), QfError::RoundNotActive);
}

#[test]
fn donation_above_cap_fails() {
    let fx = Fixture::new();
    fx.fund_donor_a(20_000 * ONE);
    let res = fx.client().try_donate(&fx.donor_a, &1u32, &(10_001 * ONE));
    assert_eq!(res.unwrap_err().unwrap(), QfError::DonorCapExceeded);
}

#[test]
fn donation_to_unknown_project_fails() {
    let fx = Fixture::new();
    fx.fund_donor_a(10 * ONE);
    let res = fx.client().try_donate(&fx.donor_a, &99u32, &ONE);
    assert_eq!(res.unwrap_err().unwrap(), QfError::ProjectNotFound);
}

#[test]
fn finalize_before_end_fails() {
    let fx = Fixture::new();
    fx.pledge(&fx.donor_a, 1, 10 * ONE);
    let res = fx.client().try_finalize();
    assert_eq!(res.unwrap_err().unwrap(), QfError::RoundStillOpen);
}

#[test]
fn finalize_twice_fails() {
    let fx = Fixture::new();
    fx.pledge(&fx.donor_a, 1, 10 * ONE);
    fx.finalize();
    let res = fx.client().try_finalize();
    assert_eq!(res.unwrap_err().unwrap(), QfError::AlreadyFinalized);
}

#[test]
fn claim_before_finalize_fails() {
    let fx = Fixture::new();
    fx.pledge(&fx.donor_a, 1, 10 * ONE);
    let res = fx.client().try_claim(&1u32);
    assert_eq!(res.unwrap_err().unwrap(), QfError::RoundNotFinalized);
}

#[test]
fn claim_twice_fails() {
    let fx = Fixture::new();
    fx.pledge(&fx.donor_a, 1, 10 * ONE);
    fx.finalize();
    fx.client().claim(&1u32);
    let res = fx.client().try_claim(&1u32);
    assert_eq!(res.unwrap_err().unwrap(), QfError::AlreadyClaimed);
}

#[test]
fn claim_by_non_owner_fails() {
    let fx = Fixture::new();
    fx.pledge(&fx.donor_a, 1, 10 * ONE);
    fx.finalize();
    fx.env.set_auths(&[]);
    let res = fx.client().try_claim(&1u32);
    assert!(res.is_err());
}

#[test]
fn zero_donation_is_rejected() {
    let fx = Fixture::new();
    let res = fx.client().try_donate(&fx.donor_a, &1u32, &0i128);
    assert_eq!(res.unwrap_err().unwrap(), QfError::InvalidInput);
}
