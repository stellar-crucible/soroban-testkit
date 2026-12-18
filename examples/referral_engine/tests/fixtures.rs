mod common;
use common::*;

#[test]
fn first() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.register(&f.user, &f.third);
    c.register(&f.third, &f.other);
    c.register(&f.other, &f.owner);
    c.accrue(&f.user, &10000);
    assert_eq!(c.credit(&f.third), 500);
}

#[test]
fn second() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.register(&f.user, &f.third);
    c.register(&f.third, &f.other);
    c.register(&f.other, &f.owner);
    c.accrue(&f.user, &10000);
    assert_eq!(c.credit(&f.other), 250);
}

#[test]
fn third() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.register(&f.user, &f.third);
    c.register(&f.third, &f.other);
    c.register(&f.other, &f.owner);
    c.accrue(&f.user, &10000);
    assert_eq!(c.credit(&f.owner), 125);
}

#[test]
fn claim() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.register(&f.user, &f.third);
    c.register(&f.third, &f.other);
    c.register(&f.other, &f.owner);
    c.accrue(&f.user, &10000);
    assert_eq!(c.claim(&f.third), 500);
    assert_eq!(c.credit(&f.third), 0);
}

#[test]
fn separate() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.register(&f.user, &f.third);
    c.register(&f.third, &f.other);
    c.register(&f.other, &f.owner);
    c.accrue(&f.user, &10000);
    c.claim(&f.third);
    assert_eq!(c.credit(&f.owner), 125);
}

#[test]
fn repeat() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.register(&f.user, &f.third);
    c.register(&f.third, &f.other);
    c.register(&f.other, &f.owner);
    c.accrue(&f.user, &10000);
    c.accrue(&f.user, &10000);
    assert_eq!(c.credit(&f.third), 1000);
}

#[test]
fn unlinked() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    assert_eq!(c.accrue(&f.user, &10000), 0);
}

#[test]
fn round_down() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.register(&f.user, &f.third);
    assert_eq!(c.accrue(&f.user, &1), 0);
}

#[test]
fn single() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.register(&f.user, &f.third);
    assert_eq!(c.accrue(&f.user, &10000), 500);
}

#[test]
fn one_tier() {
    let f = Fixture::new();
    let c = f.client();
    c.init(&f.owner, &1000, &1);
    c.register(&f.user, &f.third);
    c.register(&f.third, &f.other);
    assert_eq!(c.accrue(&f.user, &10000), 500);
}

#[test]
fn two_tiers() {
    let f = Fixture::new();
    let c = f.client();
    c.init(&f.owner, &1000, &2);
    c.register(&f.user, &f.third);
    c.register(&f.third, &f.other);
    assert_eq!(c.accrue(&f.user, &10000), 750);
}

#[test]
fn max_fee() {
    let f = Fixture::new();
    let c = f.client();
    f.init();
    c.register(&f.user, &f.third);
    assert!(c.accrue(&f.user, &i128::MAX) > 0);
}
