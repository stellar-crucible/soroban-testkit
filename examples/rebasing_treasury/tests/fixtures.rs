mod common;
use common::*;

#[test]
fn init() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    assert_eq!(c.state().supply, 10000);
}

#[test]
fn mint() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.evaluate(&11000);
    assert_eq!(c.state().supply, 10500);
}

#[test]
fn cap() {
    let f = Fixture::new();
    let c = f.client();
    c.init(&f.owner, &f.user, &10000, &10200);
    c.evaluate(&11000);
    assert_eq!(c.state().supply, 10200);
}

#[test]
fn upper() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.evaluate(&10500);
    assert_eq!(c.state().supply, 10000);
}

#[test]
fn lower() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.evaluate(&9500);
    assert!(c.try_bond(&1).is_err());
}

#[test]
fn reduce() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.evaluate(&9000);
    c.bond(&400);
    assert_eq!(c.state().supply, 9600);
}

#[test]
fn debt() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.evaluate(&9000);
    c.bond(&400);
    assert_eq!(c.state().bonds, 400);
}

#[test]
fn left() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.evaluate(&9000);
    c.bond(&400);
    assert_eq!(c.state().remaining, 100);
}

#[test]
fn premium() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.evaluate(&9000);
    c.bond(&400);
    f.advance_time(60);
    c.evaluate(&11000);
    c.redeem(&400);
    assert_eq!(c.state().supply, 10080);
    assert_eq!(c.state().bonds, 0);
}

#[test]
fn partial() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.evaluate(&9000);
    c.bond(&400);
    f.advance_time(60);
    c.evaluate(&11000);
    c.redeem(&100);
    assert_eq!(c.state().bonds, 300);
}

#[test]
fn stale() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.evaluate(&9000);
    f.advance_time(60);
    assert!(c.try_bond(&1).is_err());
}
