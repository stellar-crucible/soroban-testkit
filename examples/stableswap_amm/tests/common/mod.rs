#![allow(dead_code)]

use soroban_sdk::token::StellarAssetClient;
use soroban_sdk::{Address, Env};
use soroban_testkit_example_stableswap_amm::{StableSwapPool, StableSwapPoolClient};
use soroban_testkit_fixtures::builder::TestContextBuilder;

pub const INITIAL_LIQUIDITY: i128 = 100_000_000;

pub struct Fixture {
    pub env: Env,
    pub admin: Address,
    pub provider: Address,
    pub trader: Address,
    pub other: Address,
    pub id: Address,
    pub token_a: Address,
    pub token_b: Address,
}

impl Fixture {
    pub fn client(&self) -> StableSwapPoolClient<'_> {
        StableSwapPoolClient::new(&self.env, &self.id)
    }

    pub fn seed(&self) -> i128 {
        self.client()
            .deposit(&self.provider, &INITIAL_LIQUIDITY, &INITIAL_LIQUIDITY)
    }
}

pub fn setup() -> Fixture {
    let ctx = TestContextBuilder::new().with_users(3).build();
    ctx.env.mock_all_auths();
    let admin = ctx.admin.clone();
    let provider = ctx.user(0).clone();
    let trader = ctx.user(1).clone();
    let other = ctx.user(2).clone();
    let token_a = ctx
        .env
        .register_stellar_asset_contract_v2(ctx.admin.clone())
        .address();
    let token_b = ctx
        .env
        .register_stellar_asset_contract_v2(ctx.admin.clone())
        .address();
    for token_id in [&token_a, &token_b] {
        let token = StellarAssetClient::new(&ctx.env, token_id);
        for user in [&provider, &trader, &other] {
            token.mint(user, &1_000_000_000);
        }
    }
    let id = ctx.env.register(StableSwapPool, ());
    StableSwapPoolClient::new(&ctx.env, &id).initialize(&admin, &token_a, &token_b, &100, &30);
    Fixture {
        env: ctx.env,
        admin,
        provider,
        trader,
        other,
        id,
        token_a,
        token_b,
    }
}
