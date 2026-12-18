use soroban_sdk::testutils::Ledger as _;
use soroban_sdk::token::StellarAssetClient;
use soroban_sdk::{Address, String};
use soroban_testkit_assert::assert_auth_matches;
use soroban_testkit_assert::events::{EventLog, EventMatcher};
use soroban_testkit_example_invoice_factoring::{InvoiceFactoring, InvoiceFactoringClient};
use soroban_testkit_fixtures::builder::TestContextBuilder;
use soroban_testkit_fixtures::TestContext;

const MATURITY: u64 = 1_003_600;

fn context(users: usize) -> TestContext {
    let mut ctx = TestContextBuilder::new().with_users(users).build();
    ctx.set_timestamp(1_000_000);
    ctx
}

fn deploy(ctx: &TestContext) -> (Address, Address) {
    let sac = ctx
        .env
        .register_stellar_asset_contract_v2(ctx.admin.clone());
    let token_id = sac.address();
    let contract_id = ctx.env.register(InvoiceFactoring, ());
    InvoiceFactoringClient::new(&ctx.env, &contract_id).init(&ctx.admin, &token_id, &500);
    (contract_id, token_id)
}

fn funded(ctx: &TestContext) -> (Address, Address, InvoiceFactoringClient<'_>, u64) {
    let (contract_id, token_id) = deploy(ctx);
    let client = InvoiceFactoringClient::new(&ctx.env, &contract_id);
    let issuer = ctx.user(0).clone();
    let debtor = ctx.user(1).clone();
    let lp = ctx.user(2).clone();
    let id = client.issue_invoice(&issuer, &debtor, &10_000, &1_000, &MATURITY);
    client.confirm_invoice(&debtor, &id);
    StellarAssetClient::new(&ctx.env, &token_id).mint(&lp, &20_000);
    client.fund_invoice(&lp, &id);
    (contract_id, token_id, client, id)
}

#[test]
fn init_emits_no_events() {
    let ctx = context(1);
    let (_contract_id, _token_id) = deploy(&ctx);

    EventMatcher::new(&ctx.env).assert_not_emitted();
}

#[test]
fn issue_emits_issued_event_with_fields() {
    let ctx = context(3);
    let (contract_id, _token_id) = deploy(&ctx);
    let client = InvoiceFactoringClient::new(&ctx.env, &contract_id);
    let issuer = ctx.user(0).clone();
    let debtor = ctx.user(1).clone();

    let id = client.issue_invoice(&issuer, &debtor, &10_000, &1_000, &MATURITY);

    EventMatcher::new(&ctx.env)
        .from_contract(&contract_id)
        .with_topic("issued")
        .assert_data_matches(|data| {
            data.field("id")
                .and_then(|value| value.deserialize::<u64>())
                == Some(id)
                && data
                    .field("amount")
                    .and_then(|value| value.deserialize::<i128>())
                    == Some(10_000)
                && data
                    .field("maturity")
                    .and_then(|value| value.deserialize::<u64>())
                    == Some(MATURITY)
                && data
                    .field("debtor")
                    .and_then(|value| value.deserialize::<Address>())
                    == Some(debtor.clone())
        });
}

#[test]
fn confirm_emits_confirmed_event() {
    let ctx = context(3);
    let (contract_id, _token_id) = deploy(&ctx);
    let client = InvoiceFactoringClient::new(&ctx.env, &contract_id);
    let issuer = ctx.user(0).clone();
    let debtor = ctx.user(1).clone();
    let id = client.issue_invoice(&issuer, &debtor, &10_000, &1_000, &MATURITY);

    client.confirm_invoice(&debtor, &id);

    EventMatcher::new(&ctx.env)
        .from_contract(&contract_id)
        .with_topic("confirmed")
        .assert_data_matches(|data| {
            data.field("debtor")
                .and_then(|value| value.deserialize::<Address>())
                == Some(debtor.clone())
        });
}

#[test]
fn fund_emits_funded_event_with_price() {
    let ctx = context(4);
    let (contract_id, token_id) = deploy(&ctx);
    let client = InvoiceFactoringClient::new(&ctx.env, &contract_id);
    let issuer = ctx.user(0).clone();
    let debtor = ctx.user(1).clone();
    let lp = ctx.user(2).clone();
    let id = client.issue_invoice(&issuer, &debtor, &10_000, &1_000, &MATURITY);
    client.confirm_invoice(&debtor, &id);
    StellarAssetClient::new(&ctx.env, &token_id).mint(&lp, &20_000);

    client.fund_invoice(&lp, &id);

    EventMatcher::new(&ctx.env)
        .from_contract(&contract_id)
        .with_topic("funded")
        .assert_data_matches(|data| {
            data.field("funded_amount")
                .and_then(|value| value.deserialize::<i128>())
                == Some(9_000)
                && data
                    .field("lp")
                    .and_then(|value| value.deserialize::<Address>())
                    == Some(lp.clone())
        });
}

#[test]
fn settle_emits_settled_event_with_payout_and_fee() {
    let ctx = context(4);
    let (contract_id, token_id, client, id) = funded(&ctx);
    let debtor = ctx.user(1).clone();
    StellarAssetClient::new(&ctx.env, &token_id).mint(&debtor, &10_000);

    client.settle_invoice(&debtor, &id);

    EventMatcher::new(&ctx.env)
        .from_contract(&contract_id)
        .with_topic("settled")
        .assert_data_matches(|data| {
            data.field("lp_payout")
                .and_then(|value| value.deserialize::<i128>())
                == Some(9_950)
                && data
                    .field("protocol_fee")
                    .and_then(|value| value.deserialize::<i128>())
                    == Some(50)
        });
}

#[test]
fn default_emits_defaulted_event() {
    let ctx = context(4);
    let (contract_id, _token_id, client, id) = funded(&ctx);
    let lp = ctx.user(2).clone();
    ctx.env.ledger().set_timestamp(MATURITY + 1);

    client.mark_default(&lp, &id);

    EventMatcher::new(&ctx.env)
        .from_contract(&contract_id)
        .with_topic("defaulted")
        .assert_data_matches(|data| {
            data.field("lp")
                .and_then(|value| value.deserialize::<Address>())
                == Some(lp.clone())
                && data
                    .field("id")
                    .and_then(|value| value.deserialize::<u64>())
                    == Some(id)
        });
}

#[test]
fn read_only_calls_emit_nothing() {
    let ctx = context(4);
    let (_contract_id, _token_id, client, id) = funded(&ctx);

    client.get_invoice(&id);
    EventMatcher::new(&ctx.env).assert_not_emitted();
    client.total_funded();
    EventMatcher::new(&ctx.env).assert_not_emitted();
    client.fee_bps();
    EventMatcher::new(&ctx.env).assert_not_emitted();
    client.invoice_count();
    EventMatcher::new(&ctx.env).assert_not_emitted();
}

#[test]
fn event_log_collects_the_lifecycle_events() {
    let ctx = context(3);
    let (contract_id, token_id) = deploy(&ctx);
    let client = InvoiceFactoringClient::new(&ctx.env, &contract_id);
    let issuer = ctx.user(0).clone();
    let debtor = ctx.user(1).clone();
    let lp = ctx.user(2).clone();
    StellarAssetClient::new(&ctx.env, &token_id).mint(&lp, &20_000);
    StellarAssetClient::new(&ctx.env, &token_id).mint(&debtor, &10_000);

    let mut log = EventLog::new(&ctx.env);
    let id = client.issue_invoice(&issuer, &debtor, &10_000, &1_000, &MATURITY);
    log.collect();
    client.confirm_invoice(&debtor, &id);
    log.collect();
    client.fund_invoice(&lp, &id);
    log.collect();
    client.settle_invoice(&debtor, &id);
    log.collect();

    for topic in ["issued", "confirmed", "funded", "settled"] {
        log.matcher()
            .from_contract(&contract_id)
            .with_topic(topic)
            .assert_count(1);
    }
    log.matcher().from_contract(&contract_id).assert_count(4);
}

#[test]
fn issue_records_issuer_authorization() {
    let ctx = context(3);
    let (contract_id, _token_id) = deploy(&ctx);
    let client = InvoiceFactoringClient::new(&ctx.env, &contract_id);
    let issuer = ctx.user(0).clone();
    let debtor = ctx.user(1).clone();

    client.issue_invoice(&issuer, &debtor, &10_000, &1_000, &MATURITY);

    assert_auth_matches!(ctx.env, {
        invoker: issuer.clone(),
        function: "issue_invoice",
        args: [_, _, 10_000i128, 1_000u32, MATURITY],
    });
}

#[test]
fn confirm_records_debtor_authorization() {
    let ctx = context(3);
    let (contract_id, _token_id) = deploy(&ctx);
    let client = InvoiceFactoringClient::new(&ctx.env, &contract_id);
    let issuer = ctx.user(0).clone();
    let debtor = ctx.user(1).clone();
    let id = client.issue_invoice(&issuer, &debtor, &10_000, &1_000, &MATURITY);

    client.confirm_invoice(&debtor, &id);

    assert_auth_matches!(ctx.env, {
        invoker: debtor.clone(),
        function: "confirm_invoice",
        args: [_, id],
    });
}

#[test]
fn fund_and_settle_record_their_authorizations() {
    let ctx = context(4);
    let (contract_id, token_id) = deploy(&ctx);
    let client = InvoiceFactoringClient::new(&ctx.env, &contract_id);
    let issuer = ctx.user(0).clone();
    let debtor = ctx.user(1).clone();
    let lp = ctx.user(2).clone();
    let id = client.issue_invoice(&issuer, &debtor, &10_000, &1_000, &MATURITY);
    client.confirm_invoice(&debtor, &id);
    StellarAssetClient::new(&ctx.env, &token_id).mint(&lp, &20_000);
    StellarAssetClient::new(&ctx.env, &token_id).mint(&debtor, &10_000);

    client.fund_invoice(&lp, &id);
    assert_auth_matches!(ctx.env, {
        invoker: lp.clone(),
        function: "fund_invoice",
        args: [_, id],
    });

    client.settle_invoice(&debtor, &id);
    assert_auth_matches!(ctx.env, {
        invoker: debtor.clone(),
        function: "settle_invoice",
        args: [_, id],
    });
}

#[test]
fn mark_default_records_its_authorization() {
    let ctx = context(4);
    let (_contract_id, _token_id, client, id) = funded(&ctx);
    let lp = ctx.user(2).clone();
    ctx.env.ledger().set_timestamp(MATURITY + 1);

    client.mark_default(&lp, &id);

    assert_auth_matches!(ctx.env, {
        invoker: lp.clone(),
        function: "mark_default",
        args: [_, id],
    });
}

#[test]
fn a_topic_the_market_does_not_publish_stays_silent() {
    let ctx = context(3);
    let (contract_id, _token_id, client, _id) = funded(&ctx);

    client.total_repaid();

    EventMatcher::new(&ctx.env)
        .from_contract(&contract_id)
        .with_topic("cancelled")
        .assert_not_emitted();
}

#[test]
fn helper_uses_expected_contract_topic_strings() {
    let ctx = context(1);
    let (contract_id, _token_id) = deploy(&ctx);

    let topic = String::from_str(&ctx.env, "invoice");
    assert_eq!(topic.len(), 7);
    EventMatcher::new(&ctx.env)
        .from_contract(&contract_id)
        .with_topic("issued")
        .assert_not_emitted();
}
