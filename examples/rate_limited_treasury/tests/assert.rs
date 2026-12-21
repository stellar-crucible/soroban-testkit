mod common;
use common::*;
use rate_limited_treasury::Fault;
use soroban_testkit_assert::{assert_contract_error, auth::AuthMatcher};

#[test]
fn missing() {
    let f = Fixture::new();
    let c = f.client();
    assert_contract_error!(c.try_state(), Fault::Missing);
}

#[test]
fn not_funded() {
    let f = Fixture::new();
    let c = f.client();
    assert_contract_error!(c.try_withdraw(&1), Fault::Missing);
}

#[test]
fn zero_balance() {
    let f = Fixture::new();
    let c = f.client();
    assert_contract_error!(
        c.try_init(&f.owner, &f.user, &f.third, &0, &1, &1),
        Fault::Invalid
    );
}

#[test]
fn negative_cap() {
    let f = Fixture::new();
    let c = f.client();
    assert_contract_error!(
        c.try_init(&f.owner, &f.user, &f.third, &20, &-1, &1),
        Fault::Invalid
    );
}

#[test]
fn zero_window() {
    let f = Fixture::new();
    let c = f.client();
    assert_contract_error!(
        c.try_init(&f.owner, &f.user, &f.third, &20, &1, &0),
        Fault::Invalid
    );
}

#[test]
fn duplicate_guardian() {
    let f = Fixture::new();
    let c = f.client();
    assert_contract_error!(
        c.try_init(&f.owner, &f.user, &f.user, &20, &1, &1),
        Fault::Invalid
    );
}

#[test]
fn owner_guardian() {
    let f = Fixture::new();
    let c = f.client();
    assert_contract_error!(
        c.try_init(&f.owner, &f.owner, &f.third, &20, &1, &1),
        Fault::Invalid
    );
}

#[test]
fn second_owner() {
    let f = Fixture::new();
    let c = f.client();
    assert_contract_error!(
        c.try_init(&f.owner, &f.third, &f.owner, &20, &1, &1),
        Fault::Invalid
    );
}

#[test]
fn repeat() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    assert_contract_error!(
        c.try_init(&f.owner, &f.user, &f.third, &1000, &100, &60),
        Fault::Exists
    );
}

#[test]
fn negative() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    assert_contract_error!(c.try_withdraw(&-1), Fault::Invalid);
}

#[test]
fn zero() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    assert_contract_error!(c.try_withdraw(&0), Fault::Invalid);
}

#[test]
fn over_cap() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    assert_contract_error!(c.try_withdraw(&101), Fault::Limited);
}

#[test]
fn at_limit() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.withdraw(&100);
    assert_contract_error!(c.try_withdraw(&1), Fault::Limited);
}

#[test]
fn last_second() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.withdraw(&100);
    f.advance_time(59);
    assert_contract_error!(c.try_withdraw(&1), Fault::Limited);
}

#[test]
fn negative_override() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    assert_contract_error!(c.try_emergency(&-1), Fault::Invalid);
}

#[test]
fn empty_override() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    assert_contract_error!(c.try_emergency(&0), Fault::Invalid);
}

#[test]
fn overdraw() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    assert_contract_error!(c.try_emergency(&1001), Fault::Invalid);
}

#[test]
fn insufficient() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.emergency(&999);
    assert_contract_error!(c.try_withdraw(&2), Fault::Invalid);
}

#[test]
fn preserve_limit() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.withdraw(&100);
    c.emergency(&50);
    assert_contract_error!(c.try_withdraw(&1), Fault::Limited);
}

#[test]
fn multi_auth() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.emergency(&200);
    AuthMatcher::new(&f.ctx.env).assert_auth_count(2);
}

#[test]
fn owner_auth() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.withdraw(&100);
    AuthMatcher::new(&f.ctx.env).assert_auth_count(1);
}
