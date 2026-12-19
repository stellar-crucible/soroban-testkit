use soroban_sdk::testutils::Ledger as _;
use soroban_sdk::token::StellarAssetClient;
use soroban_sdk::Address;
use soroban_testkit_assert::assert_auth_matches;
use soroban_testkit_assert::events::{EventLog, EventMatcher};
use soroban_testkit_example_p2p_bonds::{P2pBonds, P2pBondsClient};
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
    let contract_id = ctx.env.register(P2pBonds, ());
    P2pBondsClient::new(&ctx.env, &contract_id).init(&ctx.admin, &token_id);
    (contract_id, token_id)
}

fn issued(ctx: &TestContext) -> (Address, Address, P2pBondsClient<'_>, u64) {
    let (contract_id, token_id) = deploy(ctx);
    let client = P2pBondsClient::new(&ctx.env, &contract_id);
    let borrower = ctx.user(0).clone();
    StellarAssetClient::new(&ctx.env, &token_id).mint(&borrower, &15_000);
    let id = client.issue_bond(&borrower, &10_000, &15_000, &1_000, &MATURITY);
    (contract_id, token_id, client, id)
}

fn funded(ctx: &TestContext) -> (Address, Address, P2pBondsClient<'_>, u64) {
    let (contract_id, token_id, client, id) = issued(ctx);
    let lender = ctx.user(1).clone();
    StellarAssetClient::new(&ctx.env, &token_id).mint(&lender, &10_000);
    client.underwrite_bond(&lender, &id);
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
    let ctx = context(2);
    let (contract_id, token_id) = deploy(&ctx);
    let client = P2pBondsClient::new(&ctx.env, &contract_id);
    let borrower = ctx.user(0).clone();
    StellarAssetClient::new(&ctx.env, &token_id).mint(&borrower, &15_000);

    let id = client.issue_bond(&borrower, &10_000, &15_000, &1_000, &MATURITY);

    EventMatcher::new(&ctx.env)
        .from_contract(&contract_id)
        .with_topic("issued")
        .assert_data_matches(|data| {
            data.field("id")
                .and_then(|value| value.deserialize::<u64>())
                == Some(id)
                && data
                    .field("face")
                    .and_then(|value| value.deserialize::<i128>())
                    == Some(10_000)
                && data
                    .field("collateral")
                    .and_then(|value| value.deserialize::<i128>())
                    == Some(15_000)
                && data
                    .field("maturity")
                    .and_then(|value| value.deserialize::<u64>())
                    == Some(MATURITY)
        });
}

#[test]
fn underwrite_emits_funded_event_with_price() {
    let ctx = context(3);
    let (contract_id, token_id, client, id) = issued(&ctx);
    let lender = ctx.user(1).clone();
    StellarAssetClient::new(&ctx.env, &token_id).mint(&lender, &10_000);

    client.underwrite_bond(&lender, &id);

    EventMatcher::new(&ctx.env)
        .from_contract(&contract_id)
        .with_topic("funded")
        .assert_data_matches(|data| {
            data.field("price")
                .and_then(|value| value.deserialize::<i128>())
                == Some(9_000)
                && data
                    .field("lender")
                    .and_then(|value| value.deserialize::<Address>())
                    == Some(lender.clone())
        });
}

#[test]
fn repay_emits_repaid_event_with_face_and_collateral() {
    let ctx = context(3);
    let (contract_id, token_id, client, id) = funded(&ctx);
    let borrower = ctx.user(0).clone();
    StellarAssetClient::new(&ctx.env, &token_id).mint(&borrower, &10_000);

    client.repay_bond(&borrower, &id);

    EventMatcher::new(&ctx.env)
        .from_contract(&contract_id)
        .with_topic("repaid")
        .assert_data_matches(|data| {
            data.field("face")
                .and_then(|value| value.deserialize::<i128>())
                == Some(10_000)
                && data
                    .field("collateral")
                    .and_then(|value| value.deserialize::<i128>())
                    == Some(15_000)
                && data
                    .field("borrower")
                    .and_then(|value| value.deserialize::<Address>())
                    == Some(borrower.clone())
        });
}

#[test]
fn seizure_emits_seized_event_with_collateral() {
    let ctx = context(3);
    let (contract_id, _token_id, client, id) = funded(&ctx);
    let lender = ctx.user(1).clone();
    ctx.env.ledger().set_timestamp(MATURITY + 1);

    client.seize_collateral(&lender, &id);

    EventMatcher::new(&ctx.env)
        .from_contract(&contract_id)
        .with_topic("seized")
        .assert_data_matches(|data| {
            data.field("collateral")
                .and_then(|value| value.deserialize::<i128>())
                == Some(15_000)
                && data
                    .field("lender")
                    .and_then(|value| value.deserialize::<Address>())
                    == Some(lender.clone())
        });
}

#[test]
fn read_only_calls_emit_nothing() {
    let ctx = context(3);
    let (_contract_id, _token_id, client, id) = funded(&ctx);

    client.get_bond(&id);
    EventMatcher::new(&ctx.env).assert_not_emitted();
    client.bond_count();
    EventMatcher::new(&ctx.env).assert_not_emitted();
    client.total_funded();
    EventMatcher::new(&ctx.env).assert_not_emitted();
    client.total_repaid();
    EventMatcher::new(&ctx.env).assert_not_emitted();
}

#[test]
fn event_log_collects_the_bond_lifecycle() {
    let ctx = context(3);
    let (contract_id, token_id, client, id) = issued(&ctx);
    let borrower = ctx.user(0).clone();
    let lender = ctx.user(1).clone();
    StellarAssetClient::new(&ctx.env, &token_id).mint(&lender, &10_000);
    StellarAssetClient::new(&ctx.env, &token_id).mint(&borrower, &10_000);

    let mut log = EventLog::new(&ctx.env);
    client.underwrite_bond(&lender, &id);
    log.collect();
    client.repay_bond(&borrower, &id);
    log.collect();

    log.matcher()
        .from_contract(&contract_id)
        .with_topic("funded")
        .assert_count(1);
    log.matcher()
        .from_contract(&contract_id)
        .with_topic("repaid")
        .assert_count(1);
    log.matcher()
        .from_contract(&contract_id)
        .with_topic("seized")
        .assert_not_emitted();
    log.matcher().from_contract(&contract_id).assert_count(2);
}

#[test]
fn issue_records_borrower_authorization() {
    let ctx = context(2);
    let (contract_id, token_id) = deploy(&ctx);
    let client = P2pBondsClient::new(&ctx.env, &contract_id);
    let borrower = ctx.user(0).clone();
    StellarAssetClient::new(&ctx.env, &token_id).mint(&borrower, &15_000);

    client.issue_bond(&borrower, &10_000, &15_000, &1_000, &MATURITY);

    assert_auth_matches!(ctx.env, {
        invoker: borrower.clone(),
        function: "issue_bond",
        args: [_, 10_000i128, 15_000i128, 1_000u32, MATURITY],
    });
}

#[test]
fn underwrite_records_lender_authorization() {
    let ctx = context(3);
    let (_contract_id, token_id, client, id) = issued(&ctx);
    let lender = ctx.user(1).clone();
    StellarAssetClient::new(&ctx.env, &token_id).mint(&lender, &10_000);

    client.underwrite_bond(&lender, &id);

    assert_auth_matches!(ctx.env, {
        invoker: lender.clone(),
        function: "underwrite_bond",
        args: [_, id],
    });
}

#[test]
fn repay_records_borrower_authorization() {
    let ctx = context(3);
    let (_contract_id, token_id, client, id) = funded(&ctx);
    let borrower = ctx.user(0).clone();
    StellarAssetClient::new(&ctx.env, &token_id).mint(&borrower, &10_000);

    client.repay_bond(&borrower, &id);

    assert_auth_matches!(ctx.env, {
        invoker: borrower.clone(),
        function: "repay_bond",
        args: [_, id],
    });
}

#[test]
fn seizure_records_lender_authorization() {
    let ctx = context(3);
    let (_contract_id, _token_id, client, id) = funded(&ctx);
    let lender = ctx.user(1).clone();
    ctx.env.ledger().set_timestamp(MATURITY + 1);

    client.seize_collateral(&lender, &id);

    assert_auth_matches!(ctx.env, {
        invoker: lender.clone(),
        function: "seize_collateral",
        args: [_, id],
    });
}

#[test]
fn a_topic_the_market_never_publishes_stays_silent() {
    let ctx = context(3);
    let (contract_id, _token_id, client, id) = funded(&ctx);

    client.get_bond(&id);

    EventMatcher::new(&ctx.env)
        .from_contract(&contract_id)
        .with_topic("defaulted")
        .assert_not_emitted();
}
