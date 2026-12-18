//! Stateful expectations for `#[mock_contract]`: sequential return queues,
//! call-count ranges, panic injection and argument history.

use soroban_sdk::{
    contract, contractclient, contractimpl, testutils::Address as _, Address, Env, Symbol,
};
use soroban_testkit_mock::mock_contract;

#[mock_contract]
#[contractclient(name = "FeedClient")]
pub trait Feed {
    fn price(env: Env, asset: Symbol) -> i128;
    fn publish(env: Env, asset: Symbol, price: i128);
}

#[mock_contract]
pub trait Ledger {
    fn credit(account: Address, amount: i128);
    fn balance(account: Address) -> i128;
}

/// Calls the feed through its `#[contractclient]`, as a real consumer would.
#[contract]
pub struct Consumer;

#[contractimpl]
impl Consumer {
    pub fn read(env: Env, feed: Address, asset: Symbol) -> i128 {
        FeedClient::new(&env, &feed).price(&asset)
    }

    pub fn push(env: Env, feed: Address, asset: Symbol, price: i128) {
        FeedClient::new(&env, &feed).publish(&asset, &price);
    }
}

fn consumer(env: &Env) -> ConsumerClient<'_> {
    let id = env.register(Consumer, ());
    ConsumerClient::new(env, &id)
}

fn xlm(env: &Env) -> Symbol {
    Symbol::new(env, "XLM")
}

// ── sequential return values ───────────────────────────────────────────────

#[test]
fn returning_once_values_are_consumed_in_order_before_the_fallback() {
    let env = Env::default();
    let feed = MockFeed::new(&env);
    feed.expect_price()
        .returning_once(|_| 10)
        .returning_once(|_| 20)
        .returns_once(30)
        .returning(|_| 99);

    let consumer = consumer(&env);
    let asset = xlm(&env);
    let seen: Vec<i128> = (0..5)
        .map(|_| consumer.read(&feed.address(), &asset))
        .collect();
    assert_eq!(seen, vec![10, 20, 30, 99, 99]);
}

#[test]
fn returning_once_closures_see_the_arguments() {
    let env = Env::default();
    let ledger = MockLedger::new(&env);
    let rich = Address::generate(&env);
    let expected = rich.clone();
    ledger
        .expect_balance()
        .returning_once(move |account| if *account == expected { 7 } else { 0 });
    let client = MockLedgerContractClient::new(&env, &ledger.address());
    assert_eq!(client.balance(&rich), 7);
}

#[test]
fn an_exhausted_queue_without_a_fallback_fails_the_call_with_a_clear_reason() {
    let env = Env::default();
    let feed = MockFeed::new(&env);
    feed.expect_price().returns_once(5);
    let consumer = consumer(&env);
    assert_eq!(consumer.read(&feed.address(), &xlm(&env)), 5);
    assert!(consumer.try_read(&feed.address(), &xlm(&env)).is_err());
}

#[test]
#[should_panic(expected = "no return value left")]
fn an_exhausted_queue_panics_with_a_diagnostic_when_called_directly() {
    let env = Env::default();
    let feed = MockFeed::new(&env);
    feed.expect_price().returns_once(5);
    let client = MockFeedContractClient::new(&env, &feed.address());
    client.price(&xlm(&env));
    client.price(&xlm(&env));
}

#[test]
fn unit_functions_accept_once_side_effects() {
    let env = Env::default();
    let feed = MockFeed::new(&env);
    let seen = std::rc::Rc::new(std::cell::Cell::new(0));
    let first = seen.clone();
    feed.expect_publish()
        .returning_once(move |_, price| first.set(*price));
    consumer(&env).push(&feed.address(), &xlm(&env), &42);
    consumer(&env).push(&feed.address(), &xlm(&env), &43);
    assert_eq!(seen.get(), 42);
}

// ── panic injection ─────────────────────────────────────────────────────────

#[test]
fn panicking_with_fails_the_invocation_and_still_records_the_call() {
    let env = Env::default();
    let feed = MockFeed::new(&env);
    feed.expect_price().panicking_with("feed halted").once();

    let result = consumer(&env).try_read(&feed.address(), &xlm(&env));
    assert!(result.is_err());
    assert_eq!(feed.price_calls(), vec![(xlm(&env),)]);
    feed.verify();
}

#[test]
#[should_panic(expected = "feed halted")]
fn panicking_with_carries_the_message_to_a_direct_caller() {
    let env = Env::default();
    let feed = MockFeed::new(&env);
    feed.expect_price().panicking_with("feed halted");
    MockFeedContractClient::new(&env, &feed.address()).price(&xlm(&env));
}

#[test]
fn queued_values_run_before_an_injected_panic() {
    let env = Env::default();
    let feed = MockFeed::new(&env);
    feed.expect_price()
        .returns_once(1)
        .panicking_with("drained");
    let consumer = consumer(&env);
    assert_eq!(consumer.read(&feed.address(), &xlm(&env)), 1);
    assert!(consumer.try_read(&feed.address(), &xlm(&env)).is_err());
}

#[test]
fn a_panic_can_be_scoped_to_matching_arguments() {
    let env = Env::default();
    let feed = MockFeed::new(&env);
    let (xlm, usdc) = (xlm(&env), Symbol::new(&env, "USDC"));
    feed.expect_price()
        .with(usdc.clone())
        .panicking_with("usdc depegged");
    feed.expect_price().returns(3);

    let consumer = consumer(&env);
    assert_eq!(consumer.read(&feed.address(), &xlm), 3);
    assert!(consumer.try_read(&feed.address(), &usdc).is_err());
}

// ── call-count ranges ───────────────────────────────────────────────────────

#[test]
fn at_least_and_at_most_accept_counts_inside_the_range() {
    let env = Env::default();
    let feed = MockFeed::new(&env);
    feed.expect_price().at_least(1).at_most(3).returns(1);
    let consumer = consumer(&env);
    for _ in 0..3 {
        consumer.read(&feed.address(), &xlm(&env));
    }
    feed.verify();
}

#[test]
#[should_panic(expected = "Feed::price expectation #0: expected at least 2 call(s), got 1")]
fn at_least_reports_too_few_calls() {
    let env = Env::default();
    let feed = MockFeed::new(&env);
    feed.expect_price().at_least(2).returns(1);
    consumer(&env).read(&feed.address(), &xlm(&env));
    feed.verify();
}

#[test]
fn at_most_saturates_into_the_next_expectation() {
    let env = Env::default();
    let feed = MockFeed::new(&env);
    feed.expect_price().at_most(2).returns(1);
    feed.expect_price().returns(2);
    let consumer = consumer(&env);
    let seen: Vec<i128> = (0..3)
        .map(|_| consumer.read(&feed.address(), &xlm(&env)))
        .collect();
    assert_eq!(seen, vec![1, 1, 2]);
    feed.verify();
}

#[test]
#[should_panic(expected = "expected at most 1 call(s), got 2")]
fn at_most_reports_too_many_calls_when_it_is_the_last_resort() {
    let env = Env::default();
    let feed = MockFeed::new(&env);
    feed.expect_price().at_most(1).returns(1);
    let consumer = consumer(&env);
    consumer.read(&feed.address(), &xlm(&env));
    consumer.read(&feed.address(), &xlm(&env));
    feed.verify();
}

#[test]
#[should_panic(expected = "expected between 2 and 3 call(s), got 4")]
fn a_range_reports_both_bounds() {
    let env = Env::default();
    let feed = MockFeed::new(&env);
    feed.expect_price().at_least(2).at_most(3).returns(1);
    let consumer = consumer(&env);
    for _ in 0..4 {
        consumer.read(&feed.address(), &xlm(&env));
    }
    feed.verify();
}

#[test]
#[should_panic(expected = "recorded price calls: [(")]
fn a_count_mismatch_lists_the_recorded_arguments() {
    let env = Env::default();
    let feed = MockFeed::new(&env);
    feed.expect_price().times(2).returns(1);
    consumer(&env).read(&feed.address(), &xlm(&env));
    feed.verify();
}

#[test]
#[should_panic(expected = "expected 0 call(s), got 1")]
fn never_reports_a_call_that_happened() {
    let env = Env::default();
    let ledger = MockLedger::new(&env);
    ledger.expect_credit().never();
    MockLedgerContractClient::new(&env, &ledger.address()).credit(&Address::generate(&env), &1);
    ledger.verify();
}

// ── argument history ────────────────────────────────────────────────────────

#[test]
fn argument_history_is_kept_per_function_and_per_expectation() {
    let env = Env::default();
    let feed = MockFeed::new(&env);
    let (xlm, usdc) = (xlm(&env), Symbol::new(&env, "USDC"));
    let usdc_expectation = feed.expect_publish().with(usdc.clone(), 1);
    let _any = feed.expect_publish();

    let consumer = consumer(&env);
    consumer.push(&feed.address(), &xlm, &5);
    consumer.push(&feed.address(), &usdc, &1);
    consumer.push(&feed.address(), &xlm, &6);

    assert_eq!(
        feed.publish_calls(),
        vec![(xlm.clone(), 5), (usdc.clone(), 1), (xlm, 6)]
    );
    assert_eq!(usdc_expectation.call_count(), 1);
    assert_eq!(usdc_expectation.calls(), vec![(usdc, 1)]);
}

#[test]
fn reset_clears_queues_and_panics() {
    let env = Env::default();
    let feed = MockFeed::new(&env);
    feed.expect_price().panicking_with("down");
    feed.reset();
    feed.expect_price().returns(4);
    assert_eq!(consumer(&env).read(&feed.address(), &xlm(&env)), 4);
}
