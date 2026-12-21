mod common;
use common::*;
use rebasing_treasury::Fault;
use soroban_testkit_assert::{assert_contract_error, auth::AuthMatcher};

#[test]
fn uninitialized() {
    let f = Fixture::new();
    let c = f.client();
    assert_contract_error!(c.try_state(), Fault::Missing);
}

#[test]
fn no_epoch() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    assert_contract_error!(c.try_bond(&1), Fault::Phase);
}

#[test]
fn zero_supply() {
    let f = Fixture::new();
    let c = f.client();
    assert_contract_error!(c.try_init(&f.owner, &f.user, &0, &100), Fault::Invalid);
}

#[test]
fn over_cap() {
    let f = Fixture::new();
    let c = f.client();
    assert_contract_error!(c.try_init(&f.owner, &f.user, &100, &99), Fault::Invalid);
}

#[test]
fn duplicate() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    assert_contract_error!(c.try_init(&f.owner, &f.user, &10000, &20000), Fault::Exists);
}

#[test]
fn bad_price() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    assert_contract_error!(c.try_evaluate(&0), Fault::Invalid);
}

#[test]
fn same_epoch() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.evaluate(&11000);
    assert_contract_error!(c.try_evaluate(&11000), Fault::Early);
}

#[test]
fn near_boundary() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.evaluate(&9000);
    f.advance_time(59);
    assert_contract_error!(c.try_evaluate(&10000), Fault::Early);
}

#[test]
fn wrong_side() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.evaluate(&11000);
    assert_contract_error!(c.try_bond(&10), Fault::Phase);
}

#[test]
fn not_above() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.evaluate(&9000);
    c.bond(&400);
    assert_contract_error!(c.try_redeem(&100), Fault::Phase);
}

#[test]
fn no_bonds() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.evaluate(&11000);
    assert_contract_error!(c.try_redeem(&10), Fault::Invalid);
}

#[test]
fn negative() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.evaluate(&9000);
    assert_contract_error!(c.try_bond(&-10), Fault::Invalid);
}

#[test]
fn zero() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.evaluate(&9000);
    assert_contract_error!(c.try_bond(&0), Fault::Invalid);
}

#[test]
fn too_large() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.evaluate(&9000);
    assert_contract_error!(c.try_bond(&501), Fault::Limited);
}

#[test]
fn aggregate() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.evaluate(&9000);
    c.bond(&400);
    assert_contract_error!(c.try_bond(&101), Fault::Limited);
}

#[test]
fn negative_redemption() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.evaluate(&9000);
    c.bond(&400);
    f.advance_time(60);
    c.evaluate(&11000);
    assert_contract_error!(c.try_redeem(&-1), Fault::Invalid);
}

#[test]
fn double() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.evaluate(&9000);
    c.bond(&400);
    f.advance_time(60);
    c.evaluate(&11000);
    c.redeem(&400);
    assert_contract_error!(c.try_redeem(&400), Fault::Invalid);
}

#[test]
fn full_cap() {
    let f = Fixture::new();
    let c = f.client();
    c.init(&f.owner, &f.user, &10000, &10000);
    c.evaluate(&9000);
    c.bond(&100);
    f.advance_time(60);
    c.evaluate(&11000);
    assert_contract_error!(c.try_redeem(&100), Fault::Limited);
}

#[test]
fn oracle_auth() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.evaluate(&11000);
    AuthMatcher::new(&f.ctx.env).assert_auth_count(1);
}

#[test]
fn bond_auth() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.evaluate(&9000);
    c.bond(&400);
    AuthMatcher::new(&f.ctx.env).assert_auth_count(1);
}

#[test]
fn redeem_auth() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.evaluate(&9000);
    c.bond(&400);
    f.advance_time(60);
    c.evaluate(&11000);
    c.redeem(&400);
    AuthMatcher::new(&f.ctx.env).assert_auth_count(1);
}
