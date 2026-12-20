use proptest::prelude::*;
use soroban_sdk::testutils::Ledger as _;
use soroban_sdk::token::{StellarAssetClient, TokenClient};
use soroban_testkit_example_p2p_bonds::{BondStatus, P2pBonds, P2pBondsClient};
use soroban_testkit_fixtures::builder::TestContextBuilder;
use soroban_testkit_generators::strategies::token_amount;

const MATURITY: u64 = 1_003_600;

fn amount() -> impl Strategy<Value = i128> {
    token_amount().prop_map(|value| value.max(10_000))
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]

    #[test]
    fn every_bond_settles_to_full_repayment_with_zero_stuck_tokens(
        face in amount(),
        collateral in amount(),
        discount_bps in 1u32..=9_999u32,
        elapsed in 0u64..=3_600u64,
    ) {
        let mut ctx = TestContextBuilder::new().with_users(3).build();
        ctx.set_timestamp(1_000_000);
        let env = &ctx.env;
        let sac = env.register_stellar_asset_contract_v2(ctx.admin.clone());
        let token_id = sac.address();
        let contract_id = env.register(P2pBonds, ());
        let client = P2pBondsClient::new(env, &contract_id);
        client.init(&ctx.admin, &token_id);

        let borrower = ctx.user(0).clone();
        let lender = ctx.user(1).clone();
        let token = TokenClient::new(env, &token_id);
        let asset = StellarAssetClient::new(env, &token_id);
        asset.mint(&borrower, &(collateral + face));
        asset.mint(&lender, &face);

        let id = client.issue_bond(&borrower, &face, &collateral, &discount_bps, &MATURITY);
        let price = client.underwrite_bond(&lender, &id);
        env.ledger().set_timestamp(1_000_000 + elapsed);
        let repaid = client.repay_bond(&borrower, &id);

        let expected_price = face * (10_000 - discount_bps as i128) / 10_000;
        prop_assert_eq!(price, expected_price);
        prop_assert_eq!(repaid, face);
        prop_assert_eq!(client.get_bond(&id).status, BondStatus::Repaid);
        prop_assert_eq!(client.total_repaid(), face);
        prop_assert_eq!(token.balance(&contract_id), 0);
        prop_assert_eq!(token.balance(&lender), face - price + face);
        prop_assert_eq!(token.balance(&borrower), price + collateral);
    }

    #[test]
    fn every_bond_settles_to_liquidation_with_zero_stuck_tokens(
        face in amount(),
        collateral in amount(),
        discount_bps in 1u32..=9_999u32,
        late_by in 1u64..=86_400u64,
    ) {
        let mut ctx = TestContextBuilder::new().with_users(3).build();
        ctx.set_timestamp(1_000_000);
        let env = &ctx.env;
        let sac = env.register_stellar_asset_contract_v2(ctx.admin.clone());
        let token_id = sac.address();
        let contract_id = env.register(P2pBonds, ());
        let client = P2pBondsClient::new(env, &contract_id);
        client.init(&ctx.admin, &token_id);

        let borrower = ctx.user(0).clone();
        let lender = ctx.user(1).clone();
        let token = TokenClient::new(env, &token_id);
        let asset = StellarAssetClient::new(env, &token_id);
        asset.mint(&borrower, &collateral);
        asset.mint(&lender, &face);

        let id = client.issue_bond(&borrower, &face, &collateral, &discount_bps, &MATURITY);
        let price = client.underwrite_bond(&lender, &id);
        env.ledger().set_timestamp(MATURITY + late_by);
        let seized = client.seize_collateral(&lender, &id);

        prop_assert_eq!(seized, collateral);
        prop_assert_eq!(client.get_bond(&id).status, BondStatus::Liquidated);
        prop_assert_eq!(client.total_collateral_seized(), collateral);
        prop_assert_eq!(token.balance(&contract_id), 0);
        prop_assert_eq!(token.balance(&lender), face - price + collateral);
        prop_assert_eq!(token.balance(&borrower), price);
    }

    #[test]
    fn settlement_choice_conserves_tokens(
        face in amount(),
        collateral in amount(),
        discount_bps in 1u32..=9_999u32,
        repays in any::<bool>(),
    ) {
        let mut ctx = TestContextBuilder::new().with_users(3).build();
        ctx.set_timestamp(1_000_000);
        let env = &ctx.env;
        let sac = env.register_stellar_asset_contract_v2(ctx.admin.clone());
        let token_id = sac.address();
        let contract_id = env.register(P2pBonds, ());
        let client = P2pBondsClient::new(env, &contract_id);
        client.init(&ctx.admin, &token_id);

        let borrower = ctx.user(0).clone();
        let lender = ctx.user(1).clone();
        let token = TokenClient::new(env, &token_id);
        let asset = StellarAssetClient::new(env, &token_id);
        let initial_borrower = collateral + face;
        let initial_lender = face;
        asset.mint(&borrower, &initial_borrower);
        asset.mint(&lender, &initial_lender);

        let id = client.issue_bond(&borrower, &face, &collateral, &discount_bps, &MATURITY);
        client.underwrite_bond(&lender, &id);
        if repays {
            client.repay_bond(&borrower, &id);
        } else {
            env.ledger().set_timestamp(MATURITY + 1);
            client.seize_collateral(&lender, &id);
        }

        let total = token.balance(&borrower)
            + token.balance(&lender)
            + token.balance(&contract_id);
        prop_assert_eq!(token.balance(&contract_id), 0);
        prop_assert_eq!(total, initial_borrower + initial_lender);
        let settled = client.get_bond(&id).status;
        prop_assert!(matches!(settled, BondStatus::Repaid | BondStatus::Liquidated));
    }

    #[test]
    fn discounted_price_stays_between_one_and_face(
        face in amount(),
        discount_bps in 1u32..=9_999u32,
    ) {
        let mut ctx = TestContextBuilder::new().with_users(3).build();
        ctx.set_timestamp(1_000_000);
        let env = &ctx.env;
        let sac = env.register_stellar_asset_contract_v2(ctx.admin.clone());
        let token_id = sac.address();
        let contract_id = env.register(P2pBonds, ());
        let client = P2pBondsClient::new(env, &contract_id);
        client.init(&ctx.admin, &token_id);

        let borrower = ctx.user(0).clone();
        let lender = ctx.user(1).clone();
        let asset = StellarAssetClient::new(env, &token_id);
        asset.mint(&borrower, &amount_strategy_floor(&face));
        asset.mint(&lender, &face);

        let id = client.issue_bond(&borrower, &face, &face, &discount_bps, &MATURITY);
        let price = client.underwrite_bond(&lender, &id);

        prop_assert!(price >= 1);
        prop_assert!(price <= face);
        prop_assert_eq!(price, face * (10_000 - discount_bps as i128) / 10_000);
    }
}

fn amount_strategy_floor(face: &i128) -> i128 {
    (*face).max(10_000)
}
