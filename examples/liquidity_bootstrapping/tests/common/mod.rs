#![allow(dead_code)]

use soroban_sdk::testutils::{Address as _, Ledger as _};
use soroban_sdk::token::{StellarAssetClient, TokenClient};
use soroban_sdk::{Address, Env};
use soroban_testkit_example_liquidity_bootstrapping::{
    LiquidityBootstrappingPool, LiquidityBootstrappingPoolClient,
};

pub const ONE: i128 = 10_000_000;
pub const START: u64 = 1_700_000_000;
pub const DAY: u64 = 86_400;
pub const DURATION: u64 = 10 * DAY;

pub struct LbpFixture {
    pub env: Env,
    pub id: Address,
    pub project: Address,
    pub quote: Address,
    pub admin: Address,
    pub buyer: Address,
    pub seller: Address,
}

impl LbpFixture {
    pub fn new() -> Self {
        Self::with_weights(9_000, 2_000, 1_000, 9_000)
    }

    pub fn with_weights(start_w: u32, end_w: u32, min_w: u32, max_w: u32) -> Self {
        let env = Env::default();
        env.mock_all_auths();
        env.ledger().with_mut(|l| {
            l.timestamp = START;
            l.sequence_number = 100;
        });
        let id = env.register(LiquidityBootstrappingPool, ());
        let admin = Address::generate(&env);
        let project = env
            .register_stellar_asset_contract_v2(admin.clone())
            .address();
        let quote = env
            .register_stellar_asset_contract_v2(admin.clone())
            .address();
        let buyer = Address::generate(&env);
        let seller = Address::generate(&env);
        let psac = StellarAssetClient::new(&env, &project);
        let qsac = StellarAssetClient::new(&env, &quote);
        psac.mint(&admin, &(1_000_000 * ONE));
        qsac.mint(&admin, &(1_000_000 * ONE));
        psac.mint(&seller, &(100_000 * ONE));
        qsac.mint(&buyer, &(100_000 * ONE));

        let client = LiquidityBootstrappingPoolClient::new(&env, &id);
        client.initialize(
            &admin,
            &project,
            &quote,
            &(100_000 * ONE),
            &(10_000 * ONE),
            &START,
            &(START + DURATION),
            &start_w,
            &end_w,
            &min_w,
            &max_w,
        );
        Self {
            env,
            id,
            project,
            quote,
            admin,
            buyer,
            seller,
        }
    }

    pub fn client(&self) -> LiquidityBootstrappingPoolClient<'_> {
        LiquidityBootstrappingPoolClient::new(&self.env, &self.id)
    }
    pub fn project_token(&self) -> TokenClient<'_> {
        TokenClient::new(&self.env, &self.project)
    }
    pub fn quote_token(&self) -> TokenClient<'_> {
        TokenClient::new(&self.env, &self.quote)
    }
    pub fn advance(&self, secs: u64) {
        self.env.ledger().with_mut(|l| {
            l.timestamp += secs;
            l.sequence_number += 1;
        });
    }
    pub fn set_time(&self, ts: u64) {
        self.env.ledger().with_mut(|l| {
            l.timestamp = ts;
        });
    }
}
