mod common;
use common::*;

#[test]
fn initial() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    assert_eq!(c.state().balance, 1000);
}

#[test]
fn exact() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.withdraw(&100);
    assert_eq!(c.state().balance, 900);
}

#[test]
fn refill() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.withdraw(&100);
    f.advance_time(60);
    c.withdraw(&100);
    assert_eq!(c.state().balance, 800);
}

#[test]
fn partial() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.withdraw(&70);
    f.advance_time(1);
    c.withdraw(&30);
    f.advance_time(59);
    c.withdraw(&70);
    assert!(c.try_withdraw(&1).is_err());
}

#[test]
fn combined() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.withdraw(&12);
    c.withdraw(&20);
    assert_eq!(c.state().debits.len(), 1);
}

#[test]
fn override_amount() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.emergency(&500);
    assert_eq!(c.state().overrides, 500);
}

#[test]
fn drain() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.emergency(&1000);
    assert_eq!(c.state().balance, 0);
}

#[test]
fn rejected_is_atomic() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.withdraw(&100);
    assert!(c.try_withdraw(&1).is_err());
    assert_eq!(c.state().balance, 900);
}

#[test]
fn large_gap() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.withdraw(&100);
    f.advance_time(1000);
    c.withdraw(&1);
    assert_eq!(c.state().debits.len(), 1);
}

#[test]
fn separate() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.emergency(&900);
    c.withdraw(&100);
    assert_eq!(c.state().balance, 0);
}
