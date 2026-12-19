use soroban_sdk::testutils::Ledger as _;
use soroban_sdk::token::{StellarAssetClient, TokenClient};
use soroban_sdk::Address;
use soroban_testkit_example_p2p_bonds::{BondStatus, P2pBonds, P2pBondsClient};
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

fn mint(ctx: &TestContext, token_id: &Address, to: &Address, amount: i128) {
    StellarAssetClient::new(&ctx.env, token_id).mint(to, &amount);
}

fn balance(ctx: &TestContext, token_id: &Address, who: &Address) -> i128 {
    TokenClient::new(&ctx.env, token_id).balance(who)
}

fn issued(ctx: &TestContext) -> (Address, Address, P2pBondsClient<'_>, u64) {
    let (contract_id, token_id) = deploy(ctx);
    let client = P2pBondsClient::new(&ctx.env, &contract_id);
    let borrower = ctx.user(0).clone();
    mint(ctx, &token_id, &borrower, 15_000);
    let id = client.issue_bond(&borrower, &10_000, &15_000, &1_000, &MATURITY);
    (contract_id, token_id, client, id)
}

fn funded(ctx: &TestContext) -> (Address, Address, P2pBondsClient<'_>, u64) {
    let (contract_id, token_id, client, id) = issued(ctx);
    let lender = ctx.user(1).clone();
    mint(ctx, &token_id, &lender, 10_000);
    client.underwrite_bond(&lender, &id);
    (contract_id, token_id, client, id)
}

#[test]
fn init_stores_config_and_zero_totals() {
    let ctx = context(2);
    let (contract_id, token_id) = deploy(&ctx);
    let client = P2pBondsClient::new(&ctx.env, &contract_id);

    assert_eq!(client.token(), token_id);
    assert_eq!(client.bond_count(), 0);
    assert_eq!(client.total_funded(), 0);
    assert_eq!(client.total_repaid(), 0);
    assert_eq!(client.total_collateral_locked(), 0);
    assert_eq!(client.total_collateral_seized(), 0);
}

#[test]
#[should_panic(expected = "Error(Contract, #1)")]
fn init_twice_is_rejected() {
    let ctx = context(1);
    let (contract_id, token_id) = deploy(&ctx);

    P2pBondsClient::new(&ctx.env, &contract_id).init(&ctx.admin, &token_id);
}

#[test]
fn issue_bond_locks_collateral_and_stores_bond() {
    let ctx = context(2);
    let (contract_id, token_id, client, id) = issued(&ctx);
    let borrower = ctx.user(0).clone();

    assert_eq!(id, 1);
    let bond = client.get_bond(&id);
    assert_eq!(bond.borrower, borrower);
    assert_eq!(bond.lender, None);
    assert_eq!(bond.face, 10_000);
    assert_eq!(bond.collateral, 15_000);
    assert_eq!(bond.discount_bps, 1_000);
    assert_eq!(bond.maturity, MATURITY);
    assert_eq!(bond.price, 9_000);
    assert_eq!(bond.status, BondStatus::Created);
    assert_eq!(balance(&ctx, &token_id, &borrower), 0);
    assert_eq!(balance(&ctx, &token_id, &contract_id), 15_000);
    assert_eq!(client.total_collateral_locked(), 15_000);
}

#[test]
fn issue_assigns_sequential_ids() {
    let ctx = context(2);
    let (contract_id, token_id) = deploy(&ctx);
    let client = P2pBondsClient::new(&ctx.env, &contract_id);
    let borrower = ctx.user(0).clone();
    mint(&ctx, &token_id, &borrower, 100_000);

    let first = client.issue_bond(&borrower, &1_000, &500, &500, &MATURITY);
    let second = client.issue_bond(&borrower, &2_000, &1_000, &500, &MATURITY);

    assert_eq!(first, 1);
    assert_eq!(second, 2);
    assert_eq!(client.bond_count(), 2);
}

#[test]
#[should_panic(expected = "Error(Contract, #3)")]
fn issue_rejects_zero_face_value() {
    let ctx = context(2);
    let (contract_id, _token_id) = deploy(&ctx);
    let client = P2pBondsClient::new(&ctx.env, &contract_id);

    client.issue_bond(&ctx.user(0).clone(), &0, &500, &500, &MATURITY);
}

#[test]
#[should_panic(expected = "Error(Contract, #3)")]
fn issue_rejects_zero_collateral() {
    let ctx = context(2);
    let (contract_id, _token_id) = deploy(&ctx);
    let client = P2pBondsClient::new(&ctx.env, &contract_id);

    client.issue_bond(&ctx.user(0).clone(), &1_000, &0, &500, &MATURITY);
}

#[test]
#[should_panic(expected = "Error(Contract, #4)")]
fn issue_rejects_zero_discount() {
    let ctx = context(2);
    let (contract_id, _token_id) = deploy(&ctx);
    let client = P2pBondsClient::new(&ctx.env, &contract_id);

    client.issue_bond(&ctx.user(0).clone(), &1_000, &500, &0, &MATURITY);
}

#[test]
#[should_panic(expected = "Error(Contract, #4)")]
fn issue_rejects_full_discount() {
    let ctx = context(2);
    let (contract_id, _token_id) = deploy(&ctx);
    let client = P2pBondsClient::new(&ctx.env, &contract_id);

    client.issue_bond(&ctx.user(0).clone(), &1_000, &500, &10_000, &MATURITY);
}

#[test]
#[should_panic(expected = "Error(Contract, #5)")]
fn issue_rejects_maturity_not_in_the_future() {
    let ctx = context(2);
    let (contract_id, _token_id) = deploy(&ctx);
    let client = P2pBondsClient::new(&ctx.env, &contract_id);

    client.issue_bond(&ctx.user(0).clone(), &1_000, &500, &500, &1_000_000);
}

#[test]
fn underwrite_pays_discounted_price_to_borrower() {
    let ctx = context(3);
    let (contract_id, token_id) = deploy(&ctx);
    let client = P2pBondsClient::new(&ctx.env, &contract_id);
    let borrower = ctx.user(0).clone();
    let lender = ctx.user(1).clone();
    mint(&ctx, &token_id, &borrower, 5_000);
    mint(&ctx, &token_id, &lender, 20_000);
    let id = client.issue_bond(&borrower, &10_000, &5_000, &1_000, &MATURITY);
    let before_borrower = balance(&ctx, &token_id, &borrower);

    let price = client.underwrite_bond(&lender, &id);

    assert_eq!(price, 9_000);
    assert_eq!(balance(&ctx, &token_id, &borrower), before_borrower + 9_000);
    assert_eq!(balance(&ctx, &token_id, &lender), 11_000);
    // Only the borrower's collateral stays in the contract.
    assert_eq!(balance(&ctx, &token_id, &contract_id), 5_000);
    let bond = client.get_bond(&id);
    assert_eq!(bond.status, BondStatus::Active);
    assert_eq!(bond.lender, Some(lender));
    assert_eq!(client.total_funded(), 9_000);
}

#[test]
#[should_panic(expected = "Error(Contract, #7)")]
fn underwrite_twice_is_rejected() {
    let ctx = context(3);
    let (_contract_id, token_id, client, id) = funded(&ctx);
    mint(&ctx, &token_id, &ctx.user(2).clone(), 20_000);

    client.underwrite_bond(&ctx.user(2).clone(), &id);
}

#[test]
#[should_panic(expected = "Error(Contract, #5)")]
fn underwrite_after_maturity_is_rejected() {
    let ctx = context(3);
    let (_contract_id, token_id, client, id) = issued(&ctx);
    mint(&ctx, &token_id, &ctx.user(1).clone(), 20_000);
    ctx.env.ledger().set_timestamp(MATURITY);

    client.underwrite_bond(&ctx.user(1).clone(), &id);
}

#[test]
fn repay_at_maturity_returns_collateral_and_pays_lender() {
    let ctx = context(3);
    let (contract_id, token_id, client, id) = funded(&ctx);
    let borrower = ctx.user(0).clone();
    let lender = ctx.user(1).clone();
    mint(&ctx, &token_id, &borrower, 10_000);
    ctx.env.ledger().set_timestamp(MATURITY);

    let repaid = client.repay_bond(&borrower, &id);

    assert_eq!(repaid, 10_000);
    assert_eq!(balance(&ctx, &token_id, &lender), 11_000);
    assert_eq!(balance(&ctx, &token_id, &borrower), 24_000);
    assert_eq!(balance(&ctx, &token_id, &contract_id), 0);
    assert_eq!(client.get_bond(&id).status, BondStatus::Repaid);
    assert_eq!(client.total_repaid(), 10_000);
}

#[test]
fn early_repayment_is_allowed_before_maturity() {
    let ctx = context(3);
    let (_contract_id, token_id, client, id) = funded(&ctx);
    let borrower = ctx.user(0).clone();
    let lender = ctx.user(1).clone();
    mint(&ctx, &token_id, &borrower, 10_000);
    ctx.env.ledger().set_timestamp(1_000_600);

    client.repay_bond(&borrower, &id);

    assert_eq!(balance(&ctx, &token_id, &lender), 11_000);
    assert_eq!(balance(&ctx, &token_id, &borrower), 24_000);
    assert_eq!(client.get_bond(&id).status, BondStatus::Repaid);
}

#[test]
#[should_panic(expected = "Error(Contract, #10)")]
fn repayment_after_maturity_is_rejected() {
    let ctx = context(3);
    let (_contract_id, token_id, client, id) = funded(&ctx);
    mint(&ctx, &token_id, &ctx.user(0).clone(), 10_000);
    ctx.env.ledger().set_timestamp(MATURITY + 1);

    client.repay_bond(&ctx.user(0).clone(), &id);
}

#[test]
#[should_panic(expected = "Error(Contract, #8)")]
fn repayment_by_a_non_borrower_is_rejected() {
    let ctx = context(3);
    let (_contract_id, token_id, client, id) = funded(&ctx);
    mint(&ctx, &token_id, &ctx.user(2).clone(), 10_000);

    client.repay_bond(&ctx.user(2).clone(), &id);
}

#[test]
fn seize_after_maturity_transfers_collateral_to_lender() {
    let ctx = context(3);
    let (contract_id, token_id, client, id) = funded(&ctx);
    let lender = ctx.user(1).clone();
    ctx.env.ledger().set_timestamp(MATURITY + 1);

    let seized = client.seize_collateral(&lender, &id);

    assert_eq!(seized, 15_000);
    assert_eq!(balance(&ctx, &token_id, &lender), 16_000);
    assert_eq!(balance(&ctx, &token_id, &contract_id), 0);
    assert_eq!(client.get_bond(&id).status, BondStatus::Liquidated);
    assert_eq!(client.total_collateral_seized(), 15_000);
    assert_eq!(client.total_repaid(), 0);
}

#[test]
#[should_panic(expected = "Error(Contract, #9)")]
fn seizure_before_maturity_is_rejected() {
    let ctx = context(3);
    let (_contract_id, _token_id, client, id) = funded(&ctx);

    client.seize_collateral(&ctx.user(1).clone(), &id);
}

#[test]
#[should_panic(expected = "Error(Contract, #8)")]
fn seizure_by_a_non_lender_is_rejected() {
    let ctx = context(3);
    let (_contract_id, _token_id, client, id) = funded(&ctx);
    ctx.env.ledger().set_timestamp(MATURITY + 1);

    client.seize_collateral(&ctx.user(2).clone(), &id);
}

#[test]
#[should_panic(expected = "Error(Contract, #7)")]
fn repayment_after_seizure_is_rejected() {
    let ctx = context(3);
    let (_contract_id, token_id, client, id) = funded(&ctx);
    let borrower = ctx.user(0).clone();
    mint(&ctx, &token_id, &borrower, 10_000);
    ctx.env.ledger().set_timestamp(MATURITY + 1);
    client.seize_collateral(&ctx.user(1).clone(), &id);

    client.repay_bond(&borrower, &id);
}

#[test]
#[should_panic(expected = "Error(Contract, #7)")]
fn seizure_after_repayment_is_rejected() {
    let ctx = context(3);
    let (_contract_id, token_id, client, id) = funded(&ctx);
    mint(&ctx, &token_id, &ctx.user(0).clone(), 10_000);
    client.repay_bond(&ctx.user(0).clone(), &id);
    ctx.env.ledger().set_timestamp(MATURITY + 1);

    client.seize_collateral(&ctx.user(1).clone(), &id);
}

#[test]
#[should_panic(expected = "Error(Contract, #6)")]
fn get_bond_rejects_unknown_id() {
    let ctx = context(1);
    let (contract_id, _token_id) = deploy(&ctx);

    P2pBondsClient::new(&ctx.env, &contract_id).get_bond(&42);
}

#[test]
fn collateral_larger_than_face_is_supported() {
    let ctx = context(3);
    let (contract_id, token_id) = deploy(&ctx);
    let client = P2pBondsClient::new(&ctx.env, &contract_id);
    let borrower = ctx.user(0).clone();
    let lender = ctx.user(1).clone();
    mint(&ctx, &token_id, &borrower, 50_000);
    mint(&ctx, &token_id, &lender, 50_000);

    let id = client.issue_bond(&borrower, &2_000, &5_000, &2_500, &MATURITY);
    let price = client.underwrite_bond(&lender, &id);

    assert_eq!(price, 1_500);
    assert_eq!(client.get_bond(&id).collateral, 5_000);
}
