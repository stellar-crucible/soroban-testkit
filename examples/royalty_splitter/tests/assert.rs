use soroban_sdk::{Address, Vec};
use soroban_testkit_assert::assert_auth_matches;
use soroban_testkit_assert::events::{EventLog, EventMatcher};
use soroban_testkit_example_royalty_splitter::{RoyaltySplitter, RoyaltySplitterClient};
use soroban_testkit_fixtures::builder::TestContextBuilder;
use soroban_testkit_fixtures::TestContext;

fn context(users: usize) -> TestContext {
    TestContextBuilder::new().with_users(users).build()
}

fn deploy(ctx: &TestContext, schedule: &[(Address, u32)]) -> (Address, Address) {
    let sac = ctx
        .env
        .register_stellar_asset_contract_v2(ctx.admin.clone());
    let token_id = sac.address();
    let contract_id = ctx.env.register(RoyaltySplitter, ());
    let mut entries: Vec<(Address, u32)> = Vec::new(&ctx.env);
    for (holder, bps) in schedule {
        entries.push_back((holder.clone(), *bps));
    }
    RoyaltySplitterClient::new(&ctx.env, &contract_id).init(&ctx.admin, &token_id, &entries);
    (contract_id, token_id)
}

fn funded(ctx: &TestContext, schedule: &[(Address, u32)], amount: i128) -> (Address, Address) {
    let (contract_id, token_id) = deploy(ctx, schedule);
    soroban_sdk::token::StellarAssetClient::new(&ctx.env, &token_id).mint(&ctx.admin, &amount);
    RoyaltySplitterClient::new(&ctx.env, &contract_id).deposit(&ctx.admin, &amount);
    (contract_id, token_id)
}

#[test]
fn init_emits_one_configured_event() {
    let ctx = context(2);
    let holder_a = ctx.user(0).clone();
    let holder_b = ctx.user(1).clone();
    let (contract_id, _token_id) = deploy(&ctx, &[(holder_a, 6_000), (holder_b, 4_000)]);

    EventMatcher::new(&ctx.env)
        .from_contract(&contract_id)
        .with_topic("configured")
        .assert_count(1);
}

#[test]
fn deposit_emits_one_deposited_event() {
    let ctx = context(1);
    let holder = ctx.user(0).clone();
    let (contract_id, _token_id) = deploy(&ctx, &[(holder, 10_000)]);
    let client = RoyaltySplitterClient::new(&ctx.env, &contract_id);
    soroban_sdk::token::StellarAssetClient::new(&ctx.env, &_token_id).mint(&ctx.admin, &500);

    client.deposit(&ctx.admin, &500);

    EventMatcher::new(&ctx.env)
        .from_contract(&contract_id)
        .with_topic("deposited")
        .assert_count(1);
}

#[test]
fn deposit_event_payload_carries_amount_and_running_total() {
    let ctx = context(1);
    let holder = ctx.user(0).clone();
    let (contract_id, token_id) = deploy(&ctx, &[(holder, 10_000)]);
    let client = RoyaltySplitterClient::new(&ctx.env, &contract_id);
    soroban_sdk::token::StellarAssetClient::new(&ctx.env, &token_id).mint(&ctx.admin, &700);
    client.deposit(&ctx.admin, &300);
    client.deposit(&ctx.admin, &400);

    EventMatcher::new(&ctx.env)
        .from_contract(&contract_id)
        .with_topic("deposited")
        .assert_data_matches(|data| {
            data.field("amount")
                .and_then(|value| value.deserialize::<i128>())
                == Some(400)
                && data
                    .field("total")
                    .and_then(|value| value.deserialize::<i128>())
                    == Some(700)
        });
}

#[test]
fn claim_emits_claimed_event_with_holder_amount() {
    let ctx = context(2);
    let holder_a = ctx.user(0).clone();
    let holder_b = ctx.user(1).clone();
    let (contract_id, _token_id) =
        funded(&ctx, &[(holder_a.clone(), 5_000), (holder_b, 5_000)], 1_000);
    let client = RoyaltySplitterClient::new(&ctx.env, &contract_id);

    client.claim(&holder_a);

    EventMatcher::new(&ctx.env)
        .from_contract(&contract_id)
        .with_topic("claimed")
        .assert_data_matches(|data| {
            data.field("holder")
                .and_then(|value| value.deserialize::<Address>())
                == Some(holder_a.clone())
                && data
                    .field("amount")
                    .and_then(|value| value.deserialize::<i128>())
                    == Some(500)
        });
}

#[test]
fn read_only_calls_emit_nothing() {
    let ctx = context(2);
    let holder_a = ctx.user(0).clone();
    let holder_b = ctx.user(1).clone();
    let (contract_id, _token_id) = deploy(
        &ctx,
        &[(holder_a.clone(), 7_000), (holder_b.clone(), 3_000)],
    );
    let client = RoyaltySplitterClient::new(&ctx.env, &contract_id);

    client.total_deposits();
    EventMatcher::new(&ctx.env).assert_not_emitted();
    client.claimable(&holder_a);
    EventMatcher::new(&ctx.env).assert_not_emitted();
    client.share_of(&holder_b);
    EventMatcher::new(&ctx.env).assert_not_emitted();
    client.dust();
    EventMatcher::new(&ctx.env).assert_not_emitted();
}

#[test]
fn event_log_collects_a_deposit_claim_sequence() {
    let ctx = context(2);
    let holder_a = ctx.user(0).clone();
    let holder_b = ctx.user(1).clone();
    let (contract_id, token_id) = deploy(
        &ctx,
        &[(holder_a.clone(), 5_000), (holder_b.clone(), 5_000)],
    );
    let client = RoyaltySplitterClient::new(&ctx.env, &contract_id);
    soroban_sdk::token::StellarAssetClient::new(&ctx.env, &token_id).mint(&ctx.admin, &1_000);

    let mut log = EventLog::new(&ctx.env);
    client.deposit(&ctx.admin, &1_000);
    log.collect();
    client.claim(&holder_a);
    log.collect();
    client.claimable(&holder_b);
    log.collect();

    log.matcher()
        .from_contract(&contract_id)
        .with_topic("deposited")
        .assert_count(1);
    log.matcher()
        .from_contract(&contract_id)
        .with_topic("claimed")
        .assert_count(1);
    log.matcher().from_contract(&contract_id).assert_count(2);
}

#[test]
fn deposit_records_the_depositor_authorization() {
    let ctx = context(1);
    let holder = ctx.user(0).clone();
    let (contract_id, token_id) = deploy(&ctx, &[(holder, 10_000)]);
    let client = RoyaltySplitterClient::new(&ctx.env, &contract_id);
    soroban_sdk::token::StellarAssetClient::new(&ctx.env, &token_id).mint(&ctx.admin, &450);

    client.deposit(&ctx.admin, &450);

    assert_auth_matches!(ctx.env, {
        invoker: ctx.admin.clone(),
        function: "deposit",
        args: [_, 450i128],
    });
}

#[test]
fn claim_records_the_holder_authorization() {
    let ctx = context(1);
    let holder = ctx.user(0).clone();
    let (contract_id, _token_id) = funded(&ctx, &[(holder.clone(), 10_000)], 200);
    let client = RoyaltySplitterClient::new(&ctx.env, &contract_id);

    client.claim(&holder);

    assert_auth_matches!(ctx.env, {
        invoker: holder.clone(),
        function: "claim",
        args: [_,],
    });
}

#[test]
#[should_panic]
fn deposit_without_auth_is_rejected() {
    let ctx = TestContextBuilder::new()
        .with_users(1)
        .without_mock_auths()
        .build();
    let holder = ctx.user(0).clone();
    let sac = ctx
        .env
        .register_stellar_asset_contract_v2(ctx.admin.clone());
    let token_id = sac.address();
    let contract_id = ctx.env.register(RoyaltySplitter, ());
    let mut entries = Vec::new(&ctx.env);
    entries.push_back((holder.clone(), 10_000));
    // Init needs no auth, only the admin address.
    RoyaltySplitterClient::new(&ctx.env, &contract_id).init(&ctx.admin, &token_id, &entries);
    soroban_sdk::token::StellarAssetClient::new(&ctx.env, &token_id).mint(&ctx.admin, &100);

    RoyaltySplitterClient::new(&ctx.env, &contract_id).deposit(&ctx.admin, &100);
}

#[test]
fn a_topic_the_splitter_never_publishes_stays_silent() {
    let ctx = context(1);
    let holder = ctx.user(0).clone();
    let (contract_id, _token_id) = funded(&ctx, &[(holder.clone(), 10_000)], 100);
    let client = RoyaltySplitterClient::new(&ctx.env, &contract_id);

    client.claim(&holder);

    EventMatcher::new(&ctx.env)
        .from_contract(&contract_id)
        .with_topic("withdrawn")
        .assert_not_emitted();
}
