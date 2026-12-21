#![allow(dead_code)]

use soroban_sdk::{token, Address, Env};
use soroban_testkit_example_parimutuel_pool::{ParimutuelPool, ParimutuelPoolClient};
use soroban_testkit_fixtures::builder::TestContextBuilder;

pub struct Fixture {
    pub env: Env,
    pub admin: Address,
    pub oracle: Address,
    pub treasury: Address,
    pub bettor_a: Address,
    pub bettor_b: Address,
    pub bettor_c: Address,
    pub token_id: Address,
    pub id: Address,
}

impl Fixture {
    pub fn client(&self) -> ParimutuelPoolClient<'_> {
        ParimutuelPoolClient::new(&self.env, &self.id)
    }

    pub fn token(&self) -> token::Client<'_> {
        token::Client::new(&self.env, &self.token_id)
    }

    pub fn create_default_pool(&self, pool_id: u32) {
        self.client()
            .create_pool(&self.admin, &pool_id, &3, &50, &500);
    }
}

pub fn setup() -> Fixture {
    let ctx = TestContextBuilder::new().with_users(5).build();
    ctx.env.mock_all_auths();
    let admin = ctx.admin.clone();
    let oracle = ctx.user(0).clone();
    let treasury = ctx.user(1).clone();
    let bettor_a = ctx.user(2).clone();
    let bettor_b = ctx.user(3).clone();
    let bettor_c = ctx.user(4).clone();

    let token_contract = ctx.env.register_stellar_asset_contract_v2(admin.clone());
    let token_id = token_contract.address();
    let stellar = token::StellarAssetClient::new(&ctx.env, &token_id);
    stellar.mint(&bettor_a, &100_000);
    stellar.mint(&bettor_b, &100_000);
    stellar.mint(&bettor_c, &100_000);

    let id = ctx.env.register(ParimutuelPool, ());
    ParimutuelPoolClient::new(&ctx.env, &id).initialize(&admin, &oracle, &treasury, &token_id);

    Fixture {
        env: ctx.env,
        admin,
        oracle,
        treasury,
        bettor_a,
        bettor_b,
        bettor_c,
        token_id,
        id,
    }
}
