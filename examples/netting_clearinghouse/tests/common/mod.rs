#![allow(dead_code)]
use soroban_sdk::token::{StellarAssetClient, TokenClient};
use soroban_sdk::{Address, Env};
use soroban_testkit_example_netting_clearinghouse::{
    NettingClearinghouse, NettingClearinghouseClient,
};
use soroban_testkit_fixtures::builder::TestContextBuilder;

pub const ONE: i128 = 10_000_000;

pub struct NettingFixture {
    pub env: Env,
    pub id: Address,
    pub token: Address,
    pub admin: Address,
    pub a: Address,
    pub b: Address,
    pub c: Address,
}

impl NettingFixture {
    pub fn new() -> Self {
        let ctx = TestContextBuilder::new().with_users(3).build();
        let a = ctx.user(0).clone();
        let b = ctx.user(1).clone();
        let c = ctx.user(2).clone();
        let admin = ctx.admin;
        let env = ctx.env;
        env.mock_all_auths_allowing_non_root_auth();
        let id = env.register(NettingClearinghouse, ());
        let token = env
            .register_stellar_asset_contract_v2(admin.clone())
            .address();
        let client = NettingClearinghouseClient::new(&env, &id);
        client.initialize(&admin);
        let sac = StellarAssetClient::new(&env, &token);
        for p in [&a, &b, &c] {
            sac.mint(p, &(1_000 * ONE));
        }
        Self {
            env,
            id,
            token,
            admin,
            a,
            b,
            c,
        }
    }
    pub fn client(&self) -> NettingClearinghouseClient<'_> {
        NettingClearinghouseClient::new(&self.env, &self.id)
    }
    pub fn token_client(&self) -> TokenClient<'_> {
        TokenClient::new(&self.env, &self.token)
    }
    pub fn bal(&self, who: &Address) -> i128 {
        self.token_client().balance(who)
    }
}
