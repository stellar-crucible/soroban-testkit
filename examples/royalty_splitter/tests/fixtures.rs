use soroban_sdk::testutils::Address as _;
use soroban_sdk::token::{StellarAssetClient, TokenClient};
use soroban_sdk::{Address, Vec};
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

fn mint(ctx: &TestContext, token_id: &Address, to: &Address, amount: i128) {
    StellarAssetClient::new(&ctx.env, token_id).mint(to, &amount);
}

fn balances(ctx: &TestContext, token_id: &Address, holder: &Address) -> i128 {
    TokenClient::new(&ctx.env, token_id).balance(holder)
}

#[test]
fn init_stores_schedule_and_reports_shareholder_count() {
    let ctx = context(3);
    let holder_a = ctx.user(0).clone();
    let holder_b = ctx.user(1).clone();
    let holder_c = ctx.user(2).clone();
    let (contract_id, _token_id) = deploy(
        &ctx,
        &[
            (holder_a.clone(), 5_000),
            (holder_b.clone(), 3_000),
            (holder_c.clone(), 2_000),
        ],
    );
    let client = RoyaltySplitterClient::new(&ctx.env, &contract_id);

    assert_eq!(client.shareholder_count(), 3);
    assert_eq!(client.share_of(&holder_a), 5_000);
    assert_eq!(client.share_of(&holder_b), 3_000);
    assert_eq!(client.share_of(&holder_c), 2_000);
}

#[test]
fn share_of_unknown_address_is_zero() {
    let ctx = context(2);
    let holder = ctx.user(0).clone();
    let stranger = ctx.user(1).clone();
    let (contract_id, _token_id) = deploy(&ctx, &[(holder, 10_000)]);
    let client = RoyaltySplitterClient::new(&ctx.env, &contract_id);

    assert_eq!(client.share_of(&stranger), 0);
}

#[test]
fn totals_start_at_zero() {
    let ctx = context(1);
    let holder = ctx.user(0).clone();
    let (contract_id, _token_id) = deploy(&ctx, &[(holder, 10_000)]);
    let client = RoyaltySplitterClient::new(&ctx.env, &contract_id);

    assert_eq!(client.total_deposits(), 0);
    assert_eq!(client.total_claimed(), 0);
    assert_eq!(client.dust(), 0);
}

#[test]
fn claimable_is_zero_before_any_deposit() {
    let ctx = context(2);
    let holder = ctx.user(0).clone();
    let other = ctx.user(1).clone();
    let (contract_id, _token_id) = deploy(&ctx, &[(holder.clone(), 6_000), (other, 4_000)]);
    let client = RoyaltySplitterClient::new(&ctx.env, &contract_id);

    assert_eq!(client.claimable(&holder), 0);
    assert_eq!(client.total_deposits(), 0);
}

#[test]
fn deposit_accrues_claimable_for_every_shareholder() {
    let ctx = context(3);
    let depositor = ctx.admin.clone();
    let holder_a = ctx.user(0).clone();
    let holder_b = ctx.user(1).clone();
    let holder_c = ctx.user(2).clone();
    let (contract_id, token_id) = deploy(
        &ctx,
        &[
            (holder_a.clone(), 5_000),
            (holder_b.clone(), 3_000),
            (holder_c.clone(), 2_000),
        ],
    );
    let client = RoyaltySplitterClient::new(&ctx.env, &contract_id);
    mint(&ctx, &token_id, &depositor, 1_000);

    assert_eq!(client.deposit(&depositor, &1_000), 1_000);

    assert_eq!(client.claimable(&holder_a), 500);
    assert_eq!(client.claimable(&holder_b), 300);
    assert_eq!(client.claimable(&holder_c), 200);
    assert_eq!(balances(&ctx, &token_id, &contract_id), 1_000);
}

#[test]
fn multiple_deposits_accumulate_total_and_balances() {
    let ctx = context(1);
    let depositor = ctx.admin.clone();
    let holder = ctx.user(0).clone();
    let (contract_id, token_id) = deploy(&ctx, &[(holder.clone(), 10_000)]);
    let client = RoyaltySplitterClient::new(&ctx.env, &contract_id);
    mint(&ctx, &token_id, &depositor, 5_000_000);

    assert_eq!(client.deposit(&depositor, &1_250), 1_250);
    assert_eq!(client.deposit(&depositor, &2_500), 3_750);
    assert_eq!(client.deposit(&depositor, &750), 4_500);

    assert_eq!(client.total_deposits(), 4_500);
    assert_eq!(client.claimable(&holder), 4_500);
    assert_eq!(balances(&ctx, &token_id, &contract_id), 4_500);
}

#[test]
fn claim_pays_proportional_amount_and_updates_totals() {
    let ctx = context(2);
    let depositor = ctx.admin.clone();
    let holder_a = ctx.user(0).clone();
    let holder_b = ctx.user(1).clone();
    let (contract_id, token_id) = deploy(
        &ctx,
        &[(holder_a.clone(), 7_000), (holder_b.clone(), 3_000)],
    );
    let client = RoyaltySplitterClient::new(&ctx.env, &contract_id);
    mint(&ctx, &token_id, &depositor, 10_000);
    client.deposit(&depositor, &10_000);

    assert_eq!(client.claim(&holder_a), 7_000);
    assert_eq!(balances(&ctx, &token_id, &holder_a), 7_000);
    assert_eq!(client.total_claimed(), 7_000);
    assert_eq!(client.claimable(&holder_a), 0);
    assert_eq!(client.claimable(&holder_b), 3_000);
}

#[test]
fn claim_after_new_deposit_pays_only_the_delta() {
    let ctx = context(1);
    let depositor = ctx.admin.clone();
    let holder = ctx.user(0).clone();
    let (contract_id, token_id) = deploy(&ctx, &[(holder.clone(), 10_000)]);
    let client = RoyaltySplitterClient::new(&ctx.env, &contract_id);
    mint(&ctx, &token_id, &depositor, 10_000);

    client.deposit(&depositor, &600);
    assert_eq!(client.claim(&holder), 600);
    client.deposit(&depositor, &400);
    assert_eq!(client.claim(&holder), 400);
    assert_eq!(client.total_claimed(), 1_000);
    assert_eq!(balances(&ctx, &token_id, &holder), 1_000);
}

#[test]
fn rounding_dust_stays_in_the_contract() {
    let ctx = context(3);
    let depositor = ctx.admin.clone();
    let holder_a = ctx.user(0).clone();
    let holder_b = ctx.user(1).clone();
    let holder_c = ctx.user(2).clone();
    let (contract_id, token_id) = deploy(
        &ctx,
        &[
            (holder_a.clone(), 3_333),
            (holder_b.clone(), 3_333),
            (holder_c.clone(), 3_334),
        ],
    );
    let client = RoyaltySplitterClient::new(&ctx.env, &contract_id);
    mint(&ctx, &token_id, &depositor, 10);
    client.deposit(&depositor, &10);

    assert_eq!(client.claim(&holder_a), 3);
    assert_eq!(client.claim(&holder_b), 3);
    assert_eq!(client.claim(&holder_c), 3);

    assert_eq!(client.total_claimed(), 9);
    assert_eq!(client.dust(), 1);
    assert_eq!(balances(&ctx, &token_id, &contract_id), 1);
}

#[test]
#[should_panic(expected = "Error(Contract, #6)")]
fn claiming_twice_without_new_revenue_is_rejected() {
    let ctx = context(1);
    let depositor = ctx.admin.clone();
    let holder = ctx.user(0).clone();
    let (contract_id, token_id) = deploy(&ctx, &[(holder.clone(), 10_000)]);
    let client = RoyaltySplitterClient::new(&ctx.env, &contract_id);
    mint(&ctx, &token_id, &depositor, 100);
    client.deposit(&depositor, &100);
    client.claim(&holder);
    client.claim(&holder);
}

#[test]
#[should_panic(expected = "Error(Contract, #4)")]
fn claim_by_unknown_holder_is_rejected() {
    let ctx = context(2);
    let holder = ctx.user(0).clone();
    let stranger = ctx.user(1).clone();
    let (contract_id, _token_id) = deploy(&ctx, &[(holder, 10_000)]);
    let client = RoyaltySplitterClient::new(&ctx.env, &contract_id);

    client.claim(&stranger);
}

#[test]
#[should_panic(expected = "Error(Contract, #5)")]
fn deposit_of_zero_is_rejected() {
    let ctx = context(1);
    let holder = ctx.user(0).clone();
    let (contract_id, _token_id) = deploy(&ctx, &[(holder, 10_000)]);
    let client = RoyaltySplitterClient::new(&ctx.env, &contract_id);

    client.deposit(&ctx.admin, &0);
}

#[test]
#[should_panic(expected = "Error(Contract, #3)")]
fn init_rejects_schedule_not_summing_to_ten_thousand() {
    let ctx = context(2);
    let holder_a = ctx.user(0).clone();
    let holder_b = ctx.user(1).clone();

    deploy(&ctx, &[(holder_a, 5_000), (holder_b, 4_000)]);
}

#[test]
#[should_panic(expected = "Error(Contract, #3)")]
fn init_rejects_duplicate_shareholders() {
    let ctx = context(1);
    let holder = ctx.user(0).clone();

    deploy(&ctx, &[(holder.clone(), 5_000), (holder, 5_000)]);
}

#[test]
#[should_panic(expected = "Error(Contract, #3)")]
fn init_rejects_empty_schedule() {
    let ctx = context(1);

    deploy(&ctx, &[]);
}

#[test]
#[should_panic(expected = "Error(Contract, #1)")]
fn init_twice_is_rejected() {
    let ctx = context(1);
    let holder = ctx.user(0).clone();
    let (contract_id, token_id) = deploy(&ctx, &[(holder.clone(), 10_000)]);

    let mut entries = Vec::new(&ctx.env);
    entries.push_back((holder, 10_000));
    RoyaltySplitterClient::new(&ctx.env, &contract_id).init(&ctx.admin, &token_id, &entries);
}

#[test]
#[should_panic(expected = "Error(Contract, #5)")]
fn deposit_rejects_negative_amount() {
    let ctx = context(1);
    let holder = ctx.user(0).clone();
    let (contract_id, _token_id) = deploy(&ctx, &[(holder, 10_000)]);

    RoyaltySplitterClient::new(&ctx.env, &contract_id).deposit(&ctx.admin, &-1);
}

#[test]
fn contract_accepts_a_single_holder_schedule() {
    let ctx = context(1);
    let depositor = Address::generate(&ctx.env);
    let holder = ctx.user(0).clone();
    let (contract_id, token_id) = deploy(&ctx, &[(holder.clone(), 10_000)]);
    let client = RoyaltySplitterClient::new(&ctx.env, &contract_id);
    mint(&ctx, &token_id, &depositor, 333);
    client.deposit(&depositor, &333);

    assert_eq!(client.claim(&holder), 333);
    assert_eq!(client.dust(), 0);
}
