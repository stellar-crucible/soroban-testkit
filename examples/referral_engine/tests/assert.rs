mod common;
use common::*;
use referral_engine::Fault;
use soroban_testkit_assert::{assert_contract_error, auth::AuthMatcher};

#[test]
fn missing() {
    let f = Fixture::new();
    let c = f.client();
    assert_contract_error!(c.try_state(), Fault::Missing);
}

#[test]
fn before_init() {
    let f = Fixture::new();
    let c = f.client();
    assert_contract_error!(c.try_register(&f.user, &f.owner), Fault::Missing);
}

#[test]
fn zero_tiers() {
    let f = Fixture::new();
    let c = f.client();
    assert_contract_error!(c.try_init(&f.owner, &1000, &0), Fault::Invalid);
}

#[test]
fn four_tiers() {
    let f = Fixture::new();
    let c = f.client();
    assert_contract_error!(c.try_init(&f.owner, &1000, &4), Fault::Invalid);
}

#[test]
fn excess() {
    let f = Fixture::new();
    let c = f.client();
    assert_contract_error!(c.try_init(&f.owner, &10001, &1), Fault::Invalid);
}

#[test]
fn no_cap() {
    let f = Fixture::new();
    let c = f.client();
    assert_contract_error!(c.try_init(&f.owner, &0, &1), Fault::Invalid);
}

#[test]
fn repeat() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    assert_contract_error!(c.try_init(&f.owner, &1000, &3), Fault::Exists);
}

#[test]
fn direct() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    assert_contract_error!(c.try_register(&f.user, &f.user), Fault::Cycle);
}

#[test]
fn two_cycle() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.register(&f.user, &f.third);
    assert_contract_error!(c.try_register(&f.third, &f.user), Fault::Cycle);
}

#[test]
fn long_cycle() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.register(&f.user, &f.third);
    c.register(&f.third, &f.other);
    c.register(&f.other, &f.owner);
    assert_contract_error!(c.try_register(&f.owner, &f.user), Fault::Cycle);
}

#[test]
fn reassign() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.register(&f.user, &f.third);
    assert_contract_error!(c.try_register(&f.user, &f.owner), Fault::Locked);
}

#[test]
fn after_first_fee() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.accrue(&f.user, &5);
    assert_contract_error!(c.try_register(&f.user, &f.third), Fault::Locked);
}

#[test]
fn zero_fee() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.register(&f.user, &f.third);
    assert_contract_error!(c.try_accrue(&f.user, &0), Fault::Invalid);
}

#[test]
fn negative_fee() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.register(&f.user, &f.third);
    assert_contract_error!(c.try_accrue(&f.user, &-1), Fault::Invalid);
}

#[test]
fn empty_claim() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.register(&f.user, &f.third);
    assert_contract_error!(c.try_claim(&f.third), Fault::Empty);
}

#[test]
fn double_claim() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.register(&f.user, &f.third);
    c.register(&f.third, &f.other);
    c.register(&f.other, &f.owner);
    c.accrue(&f.user, &10000);
    c.claim(&f.owner);
    assert_contract_error!(c.try_claim(&f.owner), Fault::Empty);
}

#[test]
fn unrelated() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.register(&f.user, &f.third);
    c.register(&f.third, &f.other);
    c.register(&f.other, &f.owner);
    c.accrue(&f.user, &10000);
    assert_contract_error!(c.try_claim(&f.user), Fault::Empty);
}

#[test]
fn register_auth() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.register(&f.user, &f.third);
    AuthMatcher::new(&f.ctx.env).assert_auth_count(1);
}

#[test]
fn claim_auth() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.register(&f.user, &f.third);
    c.register(&f.third, &f.other);
    c.register(&f.other, &f.owner);
    c.accrue(&f.user, &10000);
    c.claim(&f.owner);
    AuthMatcher::new(&f.ctx.env).assert_auth_count(1);
}

#[test]
fn protocol_auth() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.register(&f.user, &f.third);
    c.register(&f.third, &f.other);
    c.register(&f.other, &f.owner);
    c.accrue(&f.user, &10000);
    AuthMatcher::new(&f.ctx.env).assert_auth_count(1);
}
