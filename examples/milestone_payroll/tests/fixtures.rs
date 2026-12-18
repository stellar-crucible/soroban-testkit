mod common;
use common::*;

#[test]
fn funding() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    assert_eq!(c.state().locked, 1000);
}

#[test]
fn delivery() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.submit();
    assert!(c.state().deadline.is_some());
}

#[test]
fn last_second() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.submit();
    f.advance_time(59);
    c.dispute();
    assert!(c.state().frozen);
}

#[test]
fn deadline() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.submit();
    f.advance_time(60);
    c.release();
    assert_eq!(c.state().paid, 1000);
}

#[test]
fn delayed() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.submit();
    f.advance_time(600);
    c.release();
    assert_eq!(c.state().locked, 0);
}

#[test]
fn refund() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.submit();
    c.dispute();
    c.resolve(&0);
    assert_eq!(c.state().refund, 1000);
}

#[test]
fn full() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.submit();
    c.dispute();
    c.resolve(&1000);
    assert_eq!(c.state().paid, 1000);
}

#[test]
fn split() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.submit();
    c.dispute();
    c.resolve(&340);
    assert_eq!(c.state().refund, 660);
}
