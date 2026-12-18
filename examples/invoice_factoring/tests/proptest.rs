use proptest::prelude::*;
use soroban_sdk::testutils::Ledger as _;
use soroban_sdk::token::{StellarAssetClient, TokenClient};
use soroban_testkit_example_invoice_factoring::{
    InvoiceFactoring, InvoiceFactoringClient, InvoiceStatus,
};
use soroban_testkit_fixtures::builder::TestContextBuilder;
use soroban_testkit_generators::strategies::token_amount;

const MATURITY: u64 = 1_003_600;

fn amount() -> impl Strategy<Value = i128> {
    token_amount().prop_map(|value| value.max(10_000))
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]

    #[test]
    fn settlement_reconciles_repayment_to_lp_payout_plus_fee(
        face in amount(),
        discount_bps in 1u32..=9_999u32,
        fee_bps in 0u32..=2_000u32,
    ) {
        let mut ctx = TestContextBuilder::new().with_users(3).build();
        ctx.set_timestamp(1_000_000);
        let env = &ctx.env;
        let sac = env.register_stellar_asset_contract_v2(ctx.admin.clone());
        let token_id = sac.address();
        let contract_id = env.register(InvoiceFactoring, ());
        let client = InvoiceFactoringClient::new(env, &contract_id);
        client.init(&ctx.admin, &token_id, &fee_bps);

        let issuer = ctx.user(0).clone();
        let debtor = ctx.user(1).clone();
        let lp = ctx.user(2).clone();
        let token = TokenClient::new(env, &token_id);
        let asset = StellarAssetClient::new(env, &token_id);
        asset.mint(&lp, &face);
        asset.mint(&debtor, &face);

        let id = client.issue_invoice(&issuer, &debtor, &face, &discount_bps, &MATURITY);
        client.confirm_invoice(&debtor, &id);
        let funded = client.fund_invoice(&lp, &id);
        let payout = client.settle_invoice(&debtor, &id);

        let expected_price = face * (10_000 - discount_bps as i128) / 10_000;
        prop_assert_eq!(funded, expected_price);
        prop_assert!(funded > 0);
        let yield_amount = face - funded;
        let expected_fee = yield_amount * fee_bps as i128 / 10_000;
        prop_assert_eq!(client.total_fees(), expected_fee);
        prop_assert_eq!(payout, face - expected_fee);
        prop_assert_eq!(client.total_repaid(), face);
        prop_assert_eq!(client.total_lp_paid(), payout);
        prop_assert_eq!(client.total_repaid(), client.total_lp_paid() + client.total_fees());
        prop_assert!(payout >= funded);
        prop_assert!(expected_fee <= yield_amount);
        prop_assert_eq!(client.get_invoice(&id).status, InvoiceStatus::Settled);
        prop_assert_eq!(token.balance(&contract_id), 0);
        prop_assert_eq!(token.balance(&ctx.admin), expected_fee);
        prop_assert_eq!(token.balance(&lp), face - funded + payout);
        prop_assert_eq!(token.balance(&debtor), 0);
    }

    #[test]
    fn default_after_maturity_leaves_no_stuck_tokens(
        face in amount(),
        discount_bps in 1u32..=9_999u32,
    ) {
        let mut ctx = TestContextBuilder::new().with_users(3).build();
        ctx.set_timestamp(1_000_000);
        let env = &ctx.env;
        let sac = env.register_stellar_asset_contract_v2(ctx.admin.clone());
        let token_id = sac.address();
        let contract_id = env.register(InvoiceFactoring, ());
        let client = InvoiceFactoringClient::new(env, &contract_id);
        client.init(&ctx.admin, &token_id, &500);

        let issuer = ctx.user(0).clone();
        let debtor = ctx.user(1).clone();
        let lp = ctx.user(2).clone();
        let asset = StellarAssetClient::new(env, &token_id);
        asset.mint(&lp, &face);

        let id = client.issue_invoice(&issuer, &debtor, &face, &discount_bps, &MATURITY);
        client.confirm_invoice(&debtor, &id);
        let funded = client.fund_invoice(&lp, &id);
        env.ledger().set_timestamp(MATURITY + 1);
        client.mark_default(&lp, &id);

        let token = TokenClient::new(env, &token_id);
        prop_assert_eq!(client.get_invoice(&id).status, InvoiceStatus::Defaulted);
        prop_assert_eq!(client.total_repaid(), 0);
        prop_assert_eq!(client.total_fees(), 0);
        prop_assert_eq!(client.total_lp_paid(), 0);
        prop_assert_eq!(token.balance(&contract_id), 0);
        prop_assert_eq!(token.balance(&lp), face - funded);
    }

    #[test]
    fn multiple_settlements_reconcile_globally(
        faces in prop::collection::vec(amount(), 1..=3),
        fee_bps in 0u32..=2_000u32,
    ) {
        let mut ctx = TestContextBuilder::new().with_users(3).build();
        ctx.set_timestamp(1_000_000);
        let env = &ctx.env;
        let sac = env.register_stellar_asset_contract_v2(ctx.admin.clone());
        let token_id = sac.address();
        let contract_id = env.register(InvoiceFactoring, ());
        let client = InvoiceFactoringClient::new(env, &contract_id);
        client.init(&ctx.admin, &token_id, &fee_bps);

        let issuer = ctx.user(0).clone();
        let debtor = ctx.user(1).clone();
        let lp = ctx.user(2).clone();
        let asset = StellarAssetClient::new(env, &token_id);
        let total_face: i128 = faces.iter().sum();
        asset.mint(&lp, &total_face);
        asset.mint(&debtor, &total_face);

        let mut ids = Vec::new();
        for face in faces.iter() {
            let id = client.issue_invoice(&issuer, &debtor, face, &750, &MATURITY);
            client.confirm_invoice(&debtor, &id);
            client.fund_invoice(&lp, &id);
            ids.push(id);
        }
        for id in ids.iter() {
            client.settle_invoice(&debtor, id);
        }

        let token = TokenClient::new(env, &token_id);
        prop_assert_eq!(client.invoice_count(), faces.len() as u64);
        prop_assert_eq!(client.total_repaid(), total_face);
        prop_assert_eq!(
            client.total_repaid(),
            client.total_lp_paid() + client.total_fees()
        );
        prop_assert_eq!(token.balance(&contract_id), 0);
        prop_assert_eq!(token.balance(&ctx.admin), client.total_fees());
        prop_assert_eq!(
            token.balance(&lp),
            total_face - client.total_funded() + client.total_lp_paid()
        );
    }

    #[test]
    fn yield_and_fee_stay_inside_the_funded_face_range(
        face in amount(),
        discount_bps in 1u32..=9_999u32,
        fee_bps in 0u32..=10_000u32,
    ) {
        let mut ctx = TestContextBuilder::new().with_users(3).build();
        ctx.set_timestamp(1_000_000);
        let env = &ctx.env;
        let sac = env.register_stellar_asset_contract_v2(ctx.admin.clone());
        let token_id = sac.address();
        let contract_id = env.register(InvoiceFactoring, ());
        let client = InvoiceFactoringClient::new(env, &contract_id);
        client.init(&ctx.admin, &token_id, &fee_bps);

        let issuer = ctx.user(0).clone();
        let debtor = ctx.user(1).clone();
        let lp = ctx.user(2).clone();
        let asset = StellarAssetClient::new(env, &token_id);
        asset.mint(&lp, &face);
        asset.mint(&debtor, &face);

        let id = client.issue_invoice(&issuer, &debtor, &face, &discount_bps, &MATURITY);
        client.confirm_invoice(&debtor, &id);
        let funded = client.fund_invoice(&lp, &id);
        let payout = client.settle_invoice(&debtor, &id);

        prop_assert!(funded <= face);
        prop_assert!(payout <= face);
        prop_assert!(payout >= funded);
        prop_assert_eq!(client.total_fees(), face - payout);
        prop_assert_eq!(TokenClient::new(env, &token_id).balance(&contract_id), 0);
    }
}
