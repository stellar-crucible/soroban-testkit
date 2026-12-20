#![allow(dead_code)]

use soroban_sdk::testutils::{Address as _, Ledger as _};
use soroban_sdk::{token, Address, Env};
use soroban_testkit_example_quadratic_funding::{
    QuadraticFunding, QuadraticFundingClient, RoundInfo,
};

pub const ONE: i128 = 10_000_000;
pub const START: u64 = 100;
pub const END: u64 = 1_000;
pub const POOL: i128 = 10_000 * ONE;

pub struct Fixture {
    pub env: Env,
    pub admin: Address,
    pub donor_a: Address,
    pub donor_b: Address,
    pub donor_c: Address,
    pub owner_a: Address,
    pub owner_b: Address,
    pub token: Address,
    pub contract: Address,
}

impl Fixture {
    pub fn new() -> Self {
        Self::with_pool(POOL)
    }

    pub fn with_round(pool: i128, start: u64, end: u64) -> Self {
        Self::build(pool, start, end)
    }

    pub fn with_pool(pool: i128) -> Self {
        Self::build(pool, START, END)
    }

    fn build(pool: i128, start: u64, end: u64) -> Self {
        let env = Env::default();
        env.mock_all_auths();
        env.ledger().set_timestamp(start);
        let admin = Address::generate(&env);
        let donor_a = Address::generate(&env);
        let donor_b = Address::generate(&env);
        let donor_c = Address::generate(&env);
        let owner_a = Address::generate(&env);
        let owner_b = Address::generate(&env);
        let token = env
            .register_stellar_asset_contract_v2(admin.clone())
            .address();
        let contract = env.register(QuadraticFunding, ());

        let fx = Self {
            env,
            admin,
            donor_a,
            donor_b,
            donor_c,
            owner_a,
            owner_b,
            token,
            contract,
        };
        fx.client()
            .initialize(&fx.admin, &fx.token, &pool, &start, &end);
        // Fund the matching pool into escrow, as the grant sponsor would.
        fx.token_admin().mint(&fx.contract, &pool);
        fx.client().register_project(&fx.owner_a, &1u32);
        fx.client().register_project(&fx.owner_b, &2u32);
        fx
    }

    pub fn client(&self) -> QuadraticFundingClient<'_> {
        QuadraticFundingClient::new(&self.env, &self.contract)
    }

    pub fn token_admin(&self) -> token::StellarAssetClient<'_> {
        token::StellarAssetClient::new(&self.env, &self.token)
    }

    pub fn token_client(&self) -> token::Client<'_> {
        token::Client::new(&self.env, &self.token)
    }

    pub fn fund(&self, who: &Address, amount: i128) {
        self.token_admin().mint(who, &amount);
    }

    pub fn fund_donor_a(&self, amount: i128) {
        self.fund(&self.donor_a, amount);
    }

    pub fn pledge(&self, donor: &Address, project_id: u32, amount: i128) -> i128 {
        self.fund(donor, amount);
        self.client().donate(donor, &project_id, &amount)
    }

    pub fn close_round(&self) {
        self.env.ledger().set_timestamp(END + 1);
    }

    pub fn finalize(&self) -> RoundInfo {
        self.close_round();
        self.client().finalize()
    }

    pub fn set_time(&self, timestamp: u64) {
        self.env.ledger().set_timestamp(timestamp);
    }
}
