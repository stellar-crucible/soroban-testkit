use soroban_sdk::testutils::Ledger as _;
use soroban_sdk::token::{StellarAssetClient, TokenClient};
use soroban_sdk::Address;
use soroban_testkit_example_invoice_factoring::{
    InvoiceFactoring, InvoiceFactoringClient, InvoiceStatus,
};
use soroban_testkit_fixtures::builder::TestContextBuilder;
use soroban_testkit_fixtures::TestContext;

const MATURITY: u64 = 1_003_600;

fn context(users: usize) -> TestContext {
    let mut ctx = TestContextBuilder::new().with_users(users).build();
    ctx.set_timestamp(1_000_000);
    ctx
}

fn deploy(ctx: &TestContext, fee_bps: u32) -> (Address, Address) {
    let sac = ctx
        .env
        .register_stellar_asset_contract_v2(ctx.admin.clone());
    let token_id = sac.address();
    let contract_id = ctx.env.register(InvoiceFactoring, ());
    InvoiceFactoringClient::new(&ctx.env, &contract_id).init(&ctx.admin, &token_id, &fee_bps);
    (contract_id, token_id)
}

fn mint(ctx: &TestContext, token_id: &Address, to: &Address, amount: i128) {
    StellarAssetClient::new(&ctx.env, token_id).mint(to, &amount);
}

fn issue(
    _ctx: &TestContext,
    client: &InvoiceFactoringClient<'_>,
    issuer: &Address,
    debtor: &Address,
    amount: i128,
) -> u64 {
    client.issue_invoice(issuer, debtor, &amount, &1_000, &MATURITY)
}

fn funded_invoice(
    ctx: &TestContext,
    fee_bps: u32,
) -> (Address, Address, InvoiceFactoringClient<'_>, u64) {
    let (contract_id, token_id) = deploy(ctx, fee_bps);
    let issuer = ctx.user(0).clone();
    let debtor = ctx.user(1).clone();
    let lp = ctx.user(2).clone();
    let client = InvoiceFactoringClient::new(&ctx.env, &contract_id);
    let id = issue(ctx, &client, &issuer, &debtor, 10_000);
    client.confirm_invoice(&debtor, &id);
    mint(ctx, &token_id, &lp, 100_000);
    client.fund_invoice(&lp, &id);
    (contract_id, token_id, client, id)
}

#[test]
fn init_stores_config_and_starts_empty() {
    let ctx = context(3);
    let (contract_id, token_id) = deploy(&ctx, 500);
    let client = InvoiceFactoringClient::new(&ctx.env, &contract_id);

    assert_eq!(client.fee_bps(), 500);
    assert_eq!(client.token(), token_id);
    assert_eq!(client.admin(), ctx.admin);
    assert_eq!(client.invoice_count(), 0);
    assert_eq!(client.total_funded(), 0);
    assert_eq!(client.total_repaid(), 0);
    assert_eq!(client.total_lp_paid(), 0);
    assert_eq!(client.total_fees(), 0);
}

#[test]
#[should_panic(expected = "Error(Contract, #3)")]
fn init_rejects_fee_above_ten_thousand() {
    let ctx = context(1);
    let sac = ctx
        .env
        .register_stellar_asset_contract_v2(ctx.admin.clone());
    let contract_id = ctx.env.register(InvoiceFactoring, ());

    InvoiceFactoringClient::new(&ctx.env, &contract_id).init(&ctx.admin, &sac.address(), &10_001);
}

#[test]
#[should_panic(expected = "Error(Contract, #1)")]
fn init_twice_is_rejected() {
    let ctx = context(1);
    let (contract_id, token_id) = deploy(&ctx, 500);

    InvoiceFactoringClient::new(&ctx.env, &contract_id).init(&ctx.admin, &token_id, &500);
}

#[test]
fn issue_invoice_stores_details_and_status() {
    let ctx = context(3);
    let (contract_id, _token_id) = deploy(&ctx, 500);
    let client = InvoiceFactoringClient::new(&ctx.env, &contract_id);
    let issuer = ctx.user(0).clone();
    let debtor = ctx.user(1).clone();

    let id = issue(&ctx, &client, &issuer, &debtor, 25_000);

    assert_eq!(id, 1);
    let invoice = client.get_invoice(&id);
    assert_eq!(invoice.issuer, issuer);
    assert_eq!(invoice.debtor, debtor);
    assert_eq!(invoice.amount, 25_000);
    assert_eq!(invoice.discount_bps, 1_000);
    assert_eq!(invoice.maturity, MATURITY);
    assert_eq!(invoice.funded_amount, 0);
    assert_eq!(invoice.status, InvoiceStatus::Issued);
    assert_eq!(invoice.lp, None);
}

#[test]
fn issue_assigns_sequential_ids() {
    let ctx = context(3);
    let (contract_id, _token_id) = deploy(&ctx, 500);
    let client = InvoiceFactoringClient::new(&ctx.env, &contract_id);
    let issuer = ctx.user(0).clone();
    let debtor = ctx.user(1).clone();

    let first = issue(&ctx, &client, &issuer, &debtor, 100);
    let second = issue(&ctx, &client, &issuer, &debtor, 200);

    assert_eq!(first, 1);
    assert_eq!(second, 2);
    assert_eq!(client.invoice_count(), 2);
}

#[test]
#[should_panic(expected = "Error(Contract, #4)")]
fn issue_rejects_zero_amount() {
    let ctx = context(3);
    let (contract_id, _token_id) = deploy(&ctx, 500);
    let client = InvoiceFactoringClient::new(&ctx.env, &contract_id);

    issue(&ctx, &client, &ctx.user(0).clone(), &ctx.user(1).clone(), 0);
}

#[test]
#[should_panic(expected = "Error(Contract, #5)")]
fn issue_rejects_zero_discount() {
    let ctx = context(3);
    let (contract_id, _token_id) = deploy(&ctx, 500);
    let client = InvoiceFactoringClient::new(&ctx.env, &contract_id);

    client.issue_invoice(
        &ctx.user(0).clone(),
        &ctx.user(1).clone(),
        &1_000,
        &0,
        &MATURITY,
    );
}

#[test]
#[should_panic(expected = "Error(Contract, #5)")]
fn issue_rejects_full_discount() {
    let ctx = context(3);
    let (contract_id, _token_id) = deploy(&ctx, 500);
    let client = InvoiceFactoringClient::new(&ctx.env, &contract_id);

    client.issue_invoice(
        &ctx.user(0).clone(),
        &ctx.user(1).clone(),
        &1_000,
        &10_000,
        &MATURITY,
    );
}

#[test]
#[should_panic(expected = "Error(Contract, #6)")]
fn issue_rejects_maturity_in_the_past() {
    let ctx = context(3);
    let (contract_id, _token_id) = deploy(&ctx, 500);
    let client = InvoiceFactoringClient::new(&ctx.env, &contract_id);

    client.issue_invoice(
        &ctx.user(0).clone(),
        &ctx.user(1).clone(),
        &1_000,
        &1_000,
        &1_000_000,
    );
}

#[test]
fn confirm_invoice_moves_status_to_confirmed() {
    let ctx = context(3);
    let (contract_id, _token_id) = deploy(&ctx, 500);
    let client = InvoiceFactoringClient::new(&ctx.env, &contract_id);
    let id = issue(
        &ctx,
        &client,
        &ctx.user(0).clone(),
        &ctx.user(1).clone(),
        1_000,
    );

    client.confirm_invoice(&ctx.user(1).clone(), &id);

    assert_eq!(client.get_invoice(&id).status, InvoiceStatus::Confirmed);
}

#[test]
#[should_panic(expected = "Error(Contract, #9)")]
fn confirm_invoice_by_a_non_debtor_is_rejected() {
    let ctx = context(3);
    let (contract_id, _token_id) = deploy(&ctx, 500);
    let client = InvoiceFactoringClient::new(&ctx.env, &contract_id);
    let id = issue(
        &ctx,
        &client,
        &ctx.user(0).clone(),
        &ctx.user(1).clone(),
        1_000,
    );

    client.confirm_invoice(&ctx.user(2).clone(), &id);
}

#[test]
#[should_panic(expected = "Error(Contract, #8)")]
fn confirm_invoice_twice_is_rejected() {
    let ctx = context(3);
    let (contract_id, _token_id) = deploy(&ctx, 500);
    let client = InvoiceFactoringClient::new(&ctx.env, &contract_id);
    let id = issue(
        &ctx,
        &client,
        &ctx.user(0).clone(),
        &ctx.user(1).clone(),
        1_000,
    );
    client.confirm_invoice(&ctx.user(1).clone(), &id);

    client.confirm_invoice(&ctx.user(1).clone(), &id);
}

#[test]
fn fund_invoice_pays_discounted_price_to_issuer() {
    let ctx = context(3);
    let (contract_id, token_id) = deploy(&ctx, 500);
    let client = InvoiceFactoringClient::new(&ctx.env, &contract_id);
    let issuer = ctx.user(0).clone();
    let debtor = ctx.user(1).clone();
    let lp = ctx.user(2).clone();
    let id = issue(&ctx, &client, &issuer, &debtor, 10_000);
    client.confirm_invoice(&debtor, &id);
    mint(&ctx, &token_id, &lp, 20_000);

    let price = client.fund_invoice(&lp, &id);

    assert_eq!(price, 9_000);
    assert_eq!(
        TokenClient::new(&ctx.env, &token_id).balance(&issuer),
        9_000
    );
    assert_eq!(TokenClient::new(&ctx.env, &token_id).balance(&lp), 11_000);
    assert_eq!(
        TokenClient::new(&ctx.env, &token_id).balance(&contract_id),
        0
    );
    let invoice = client.get_invoice(&id);
    assert_eq!(invoice.status, InvoiceStatus::Funded);
    assert_eq!(invoice.funded_amount, 9_000);
    assert_eq!(invoice.lp, Some(lp));
    assert_eq!(client.total_funded(), 9_000);
}

#[test]
#[should_panic(expected = "Error(Contract, #8)")]
fn fund_invoice_requires_debtor_confirmation() {
    let ctx = context(3);
    let (contract_id, token_id) = deploy(&ctx, 500);
    let client = InvoiceFactoringClient::new(&ctx.env, &contract_id);
    let id = issue(
        &ctx,
        &client,
        &ctx.user(0).clone(),
        &ctx.user(1).clone(),
        10_000,
    );
    mint(&ctx, &token_id, &ctx.user(2).clone(), 20_000);

    client.fund_invoice(&ctx.user(2).clone(), &id);
}

#[test]
fn settle_pays_lp_and_protocol_fee() {
    let ctx = context(3);
    let (contract_id, token_id, client, id) = funded_invoice(&ctx, 500);
    let debtor = ctx.user(1).clone();
    let lp = ctx.user(2).clone();
    mint(&ctx, &token_id, &debtor, 10_000);

    let payout = client.settle_invoice(&debtor, &id);

    // Yield is 1,000; 500 bps fee is 50; LP receives 9,950.
    assert_eq!(payout, 9_950);
    assert_eq!(client.total_repaid(), 10_000);
    assert_eq!(client.total_lp_paid(), 9_950);
    assert_eq!(client.total_fees(), 50);
    assert_eq!(TokenClient::new(&ctx.env, &token_id).balance(&lp), 100_950);
    assert_eq!(
        TokenClient::new(&ctx.env, &token_id).balance(&ctx.admin),
        50
    );
    assert_eq!(
        TokenClient::new(&ctx.env, &token_id).balance(&contract_id),
        0
    );
    assert_eq!(client.get_invoice(&id).status, InvoiceStatus::Settled);
}

#[test]
fn zero_fee_sends_all_yield_to_lp() {
    let ctx = context(3);
    let (_contract_id, token_id, client, id) = funded_invoice(&ctx, 0);
    let debtor = ctx.user(1).clone();
    let lp = ctx.user(2).clone();
    mint(&ctx, &token_id, &debtor, 10_000);

    let payout = client.settle_invoice(&debtor, &id);

    assert_eq!(payout, 10_000);
    assert_eq!(client.total_fees(), 0);
    assert_eq!(TokenClient::new(&ctx.env, &token_id).balance(&lp), 101_000);
}

#[test]
#[should_panic(expected = "Error(Contract, #10)")]
fn settle_after_maturity_is_rejected() {
    let ctx = context(3);
    let (_contract_id, token_id, client, id) = funded_invoice(&ctx, 500);
    let debtor = ctx.user(1).clone();
    mint(&ctx, &token_id, &debtor, 10_000);
    ctx.env.ledger().set_timestamp(MATURITY + 1);

    client.settle_invoice(&debtor, &id);
}

#[test]
fn mark_default_after_maturity_records_default() {
    let ctx = context(3);
    let (_contract_id, token_id, client, id) = funded_invoice(&ctx, 500);
    let lp = ctx.user(2).clone();
    ctx.env.ledger().set_timestamp(MATURITY + 1);

    client.mark_default(&lp, &id);

    assert_eq!(client.get_invoice(&id).status, InvoiceStatus::Defaulted);
    assert_eq!(client.total_repaid(), 0);
    assert_eq!(TokenClient::new(&ctx.env, &token_id).balance(&lp), 91_000);
}

#[test]
#[should_panic(expected = "Error(Contract, #11)")]
fn mark_default_before_maturity_is_rejected() {
    let ctx = context(3);
    let (_contract_id, _token_id, client, id) = funded_invoice(&ctx, 500);
    let lp = ctx.user(2).clone();

    client.mark_default(&lp, &id);
}

#[test]
#[should_panic(expected = "Error(Contract, #9)")]
fn mark_default_by_a_stranger_is_rejected() {
    let ctx = context(4);
    let (_contract_id, _token_id, client, id) = funded_invoice(&ctx, 500);
    ctx.env.ledger().set_timestamp(MATURITY + 1);

    client.mark_default(&ctx.user(3).clone(), &id);
}

#[test]
#[should_panic(expected = "Error(Contract, #7)")]
fn get_invoice_rejects_unknown_id() {
    let ctx = context(1);
    let (contract_id, _token_id) = deploy(&ctx, 500);

    InvoiceFactoringClient::new(&ctx.env, &contract_id).get_invoice(&99);
}
