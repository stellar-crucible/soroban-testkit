use proptest::prelude::*;
use soroban_sdk::testutils::Ledger as _;
use soroban_sdk::token::{StellarAssetClient, TokenClient};
use soroban_sdk::Vec;
use soroban_testkit_example_royalty_splitter::{RoyaltySplitter, RoyaltySplitterClient};
use soroban_testkit_fixtures::builder::TestContextBuilder;
use soroban_testkit_generators::strategies::{
    contract_address, ledger_sequence, timestamp, token_amount,
};

fn positive_amount() -> impl Strategy<Value = i128> {
    token_amount().prop_map(|amount| amount.max(1))
}

fn schedule() -> impl Strategy<Value = (u32, u32, u32)> {
    (1u32..=9_998u32).prop_flat_map(|a| {
        (Just(a), 1u32..=(10_000 - a - 1)).prop_map(move |(a, b)| (a, b, 10_000 - a - b))
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]

    #[test]
    fn cumulative_claims_never_exceed_total_deposits(
        shares in schedule(),
        holders in prop::collection::vec(contract_address(), 3),
        deposits in prop::collection::vec(positive_amount(), 1..=4),
    ) {
        let ctx = TestContextBuilder::new().with_users(1).build();
        let env = &ctx.env;
        let sac = env.register_stellar_asset_contract_v2(ctx.admin.clone());
        let token_id = sac.address();
        let contract_id = env.register(RoyaltySplitter, ());

        let holder_a = holders[0].to_address(env);
        let holder_b = holders[1].to_address(env);
        let holder_c = holders[2].to_address(env);

        let mut entries = Vec::new(env);
        entries.push_back((holder_a.clone(), shares.0));
        entries.push_back((holder_b.clone(), shares.1));
        entries.push_back((holder_c.clone(), shares.2));
        RoyaltySplitterClient::new(env, &contract_id).init(&ctx.admin, &token_id, &entries);

        let total_deposited: i128 = deposits.iter().sum();
        StellarAssetClient::new(env, &token_id).mint(&ctx.admin, &total_deposited);
        let client = RoyaltySplitterClient::new(env, &contract_id);
        for amount in deposits.iter() {
            client.deposit(&ctx.admin, amount);
        }

        let mut claimed_total = 0i128;
        for holder in [&holder_a, &holder_b, &holder_c] {
            claimed_total += client.claim(holder);
        }

        prop_assert!(claimed_total <= total_deposited);
        prop_assert_eq!(claimed_total, client.total_claimed());
        prop_assert_eq!(client.total_deposits(), total_deposited);
        let dust = total_deposited - claimed_total;
        prop_assert!(dust >= 0);
        prop_assert!(dust <= 2, "at most one unit of dust per floor division");
        prop_assert_eq!(client.dust(), dust);
        let held = TokenClient::new(env, &token_id).balance(&contract_id);
        prop_assert_eq!(held, dust);
    }

    #[test]
    fn each_claim_equals_the_floor_of_the_basis_point_share(
        shares in schedule(),
        holders in prop::collection::vec(contract_address(), 3),
        amount in positive_amount(),
    ) {
        let ctx = TestContextBuilder::new().with_users(1).build();
        let env = &ctx.env;
        let sac = env.register_stellar_asset_contract_v2(ctx.admin.clone());
        let token_id = sac.address();
        let contract_id = env.register(RoyaltySplitter, ());

        let holder_a = holders[0].to_address(env);
        let holder_b = holders[1].to_address(env);
        let holder_c = holders[2].to_address(env);
        let mut entries = Vec::new(env);
        entries.push_back((holder_a.clone(), shares.0));
        entries.push_back((holder_b.clone(), shares.1));
        entries.push_back((holder_c.clone(), shares.2));
        RoyaltySplitterClient::new(env, &contract_id).init(&ctx.admin, &token_id, &entries);
        StellarAssetClient::new(env, &token_id).mint(&ctx.admin, &amount);
        let client = RoyaltySplitterClient::new(env, &contract_id);
        client.deposit(&ctx.admin, &amount);

        let expected_a = amount * shares.0 as i128 / 10_000;
        let expected_b = amount * shares.1 as i128 / 10_000;
        let expected_c = amount * shares.2 as i128 / 10_000;

        prop_assert_eq!(client.claim(&holder_a), expected_a);
        prop_assert_eq!(client.claim(&holder_b), expected_b);
        prop_assert_eq!(client.claim(&holder_c), expected_c);
        prop_assert_eq!(expected_a + expected_b + expected_c + client.dust(), amount);
    }

    #[test]
    fn repeated_deposits_and_claims_preserve_conservation(
        shares in schedule(),
        holders in prop::collection::vec(contract_address(), 3),
        deposits in prop::collection::vec(positive_amount(), 1..=3),
    ) {
        let ctx = TestContextBuilder::new().with_users(1).build();
        let env = &ctx.env;
        let sac = env.register_stellar_asset_contract_v2(ctx.admin.clone());
        let token_id = sac.address();
        let contract_id = env.register(RoyaltySplitter, ());

        let holder_a = holders[0].to_address(env);
        let holder_b = holders[1].to_address(env);
        let holder_c = holders[2].to_address(env);
        let mut entries = Vec::new(env);
        entries.push_back((holder_a.clone(), shares.0));
        entries.push_back((holder_b.clone(), shares.1));
        entries.push_back((holder_c.clone(), shares.2));
        RoyaltySplitterClient::new(env, &contract_id).init(&ctx.admin, &token_id, &entries);
        let total_deposited: i128 = deposits.iter().sum();
        StellarAssetClient::new(env, &token_id).mint(&ctx.admin, &total_deposited);
        let client = RoyaltySplitterClient::new(env, &contract_id);

        let mut running_claimed = 0i128;
        for amount in deposits.iter() {
            client.deposit(&ctx.admin, amount);
            let paid = client.claim(&holder_a);
            prop_assert!(paid >= 0);
            running_claimed += paid;
            prop_assert!(running_claimed <= client.total_deposits());
        }
        let paid_b = client.claim(&holder_b);
        let paid_c = client.claim(&holder_c);
        let all_claimed = running_claimed + paid_b + paid_c;
        prop_assert!(all_claimed <= total_deposited);
        prop_assert_eq!(all_claimed, client.total_claimed());
        prop_assert_eq!(client.dust(), total_deposited - all_claimed);
    }

    #[test]
    fn ledger_time_and_sequence_do_not_change_accrual(
        shares in schedule(),
        holders in prop::collection::vec(contract_address(), 3),
        amount in positive_amount(),
        ts in timestamp(),
        seq in ledger_sequence(),
    ) {
        let ctx = TestContextBuilder::new().with_users(1).build();
        let env = &ctx.env;
        let sac = env.register_stellar_asset_contract_v2(ctx.admin.clone());
        let token_id = sac.address();
        let contract_id = env.register(RoyaltySplitter, ());

        let holder_a = holders[0].to_address(env);
        let holder_b = holders[1].to_address(env);
        let holder_c = holders[2].to_address(env);
        let mut entries = Vec::new(env);
        entries.push_back((holder_a.clone(), shares.0));
        entries.push_back((holder_b.clone(), shares.1));
        entries.push_back((holder_c.clone(), shares.2));
        RoyaltySplitterClient::new(env, &contract_id).init(&ctx.admin, &token_id, &entries);
        StellarAssetClient::new(env, &token_id).mint(&ctx.admin, &amount);
        let client = RoyaltySplitterClient::new(env, &contract_id);

        env.ledger().set_timestamp(ts);
        env.ledger().set_sequence_number(seq);
        client.deposit(&ctx.admin, &amount);

        prop_assert_eq!(
            client.claim(&holder_a),
            amount * shares.0 as i128 / 10_000
        );
        prop_assert_eq!(
            client.claim(&holder_b),
            amount * shares.1 as i128 / 10_000
        );
        prop_assert_eq!(
            client.claim(&holder_c),
            amount * shares.2 as i128 / 10_000
        );
    }
}
