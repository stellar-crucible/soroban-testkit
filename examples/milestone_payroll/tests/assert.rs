mod common;
use common::*;
use milestone_payroll::Fault;
use soroban_testkit_assert::{assert_contract_error, auth::AuthMatcher};

#[test]
fn empty() {
    let f = Fixture::new();
    let c = f.client();
    assert_contract_error!(c.try_state(), Fault::Missing);
}

#[test]
fn no_funds() {
    let f = Fixture::new();
    let c = f.client();
    assert_contract_error!(c.try_submit(), Fault::Missing);
}

#[test]
fn zero() {
    let f = Fixture::new();
    let c = f.client();
    assert_contract_error!(
        c.try_fund(&f.owner, &f.user, &f.third, &0, &60),
        Fault::Invalid
    );
}

#[test]
fn negative() {
    let f = Fixture::new();
    let c = f.client();
    assert_contract_error!(
        c.try_fund(&f.owner, &f.user, &f.third, &-1, &60),
        Fault::Invalid
    );
}

#[test]
fn no_review() {
    let f = Fixture::new();
    let c = f.client();
    assert_contract_error!(
        c.try_fund(&f.owner, &f.user, &f.third, &1, &0),
        Fault::Invalid
    );
}

#[test]
fn same_parties() {
    let f = Fixture::new();
    let c = f.client();
    assert_contract_error!(
        c.try_fund(&f.owner, &f.owner, &f.third, &1, &60),
        Fault::Invalid
    );
}

#[test]
fn biased_arbiter() {
    let f = Fixture::new();
    let c = f.client();
    assert_contract_error!(
        c.try_fund(&f.owner, &f.user, &f.owner, &1, &60),
        Fault::Invalid
    );
}

#[test]
fn worker_arbiter() {
    let f = Fixture::new();
    let c = f.client();
    assert_contract_error!(
        c.try_fund(&f.owner, &f.user, &f.user, &1, &60),
        Fault::Invalid
    );
}

#[test]
fn refunding() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    assert_contract_error!(
        c.try_fund(&f.owner, &f.user, &f.third, &1, &60),
        Fault::Exists
    );
}

#[test]
fn before_submission() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    assert_contract_error!(c.try_release(), Fault::Phase);
}

#[test]
fn early() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.submit();
    f.advance_time(59);
    assert_contract_error!(c.try_release(), Fault::Early);
}

#[test]
fn double_submit() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.submit();
    assert_contract_error!(c.try_submit(), Fault::Phase);
}

#[test]
fn late_dispute() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.submit();
    f.advance_time(60);
    assert_contract_error!(c.try_dispute(), Fault::Late);
}

#[test]
fn early_dispute() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    assert_contract_error!(c.try_dispute(), Fault::Phase);
}

#[test]
fn disputed() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.submit();
    c.dispute();
    f.advance_time(99);
    assert_contract_error!(c.try_release(), Fault::Phase);
}

#[test]
fn repeat_freeze() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.submit();
    c.dispute();
    assert_contract_error!(c.try_dispute(), Fault::Phase);
}

#[test]
fn outside_dispute() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.submit();
    assert_contract_error!(c.try_resolve(&100), Fault::Phase);
}

#[test]
fn negative_award() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.submit();
    c.dispute();
    assert_contract_error!(c.try_resolve(&-1), Fault::Invalid);
}

#[test]
fn excess_award() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.submit();
    c.dispute();
    assert_contract_error!(c.try_resolve(&1001), Fault::Invalid);
}

#[test]
fn repeat_release() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.submit();
    f.advance_time(60);
    c.release();
    assert_contract_error!(c.try_release(), Fault::Phase);
}

#[test]
fn repeat_split() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.submit();
    c.dispute();
    c.resolve(&500);
    assert_contract_error!(c.try_resolve(&500), Fault::Phase);
}

#[test]
fn worker_auth() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.submit();
    AuthMatcher::new(&f.ctx.env).assert_auth_count(1);
}

#[test]
fn client_auth() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.submit();
    c.dispute();
    AuthMatcher::new(&f.ctx.env).assert_auth_count(1);
}

#[test]
fn arbiter_auth() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.submit();
    c.dispute();
    c.resolve(&100);
    AuthMatcher::new(&f.ctx.env).assert_auth_count(1);
}
