#![allow(dead_code)]

use soroban_sdk::testutils::{Address as _, Ledger as _};
use soroban_sdk::token::{StellarAssetClient, TokenClient};
use soroban_sdk::{Address, Env};
use soroban_testkit_example_revolving_credit::{RevolvingCredit, RevolvingCreditClient};

pub const ONE: i128 = 10_000_000;
pub const START: u64 = 1_700_000_000;
pub const DAY: u64 = 86_400;
pub const YEAR: u64 = 31_536_000;
pub const RATE_BPS: u32 = 1_000; // 10% annual
pub const LATE_FEE_BPS: u32 = 500; // 5%
pub const GRACE: u64 = 7 * DAY;
pub const LIMIT: i128 = 10_000 * ONE;
pub const POOL_FUNDS: i128 = 1_000_000 * ONE;

pub struct CreditFixture {
    pub env: Env,
    pub id: Address,
    pub token: Address,
    pub admin: Address,
    pub borrower: Address,
    pub other: Address,
}

impl CreditFixture {
    pub fn new() -> Self {
        let env = Env::default();
        env.mock_all_auths();
        env.ledger().with_mut(|l| {
            l.timestamp = START;
            l.sequence_number = 1000;
        });

        let id = env.register(RevolvingCredit, ());
        let admin = Address::generate(&env);
        let token = env
            .register_stellar_asset_contract_v2(admin.clone())
            .address();
        let borrower = Address::generate(&env);
        let other = Address::generate(&env);

        let client = RevolvingCreditClient::new(&env, &id);
        client.initialize(&admin, &token);

        // Fund the pool.
        StellarAssetClient::new(&env, &token).mint(&id, &POOL_FUNDS);
        // Fund borrower for repayments.
        StellarAssetClient::new(&env, &token).mint(&borrower, &(POOL_FUNDS / 2));
        StellarAssetClient::new(&env, &token).mint(&other, &(POOL_FUNDS / 2));

        Self {
            env,
            id,
            token,
            admin,
            borrower,
            other,
        }
    }

    pub fn client(&self) -> RevolvingCreditClient<'_> {
        RevolvingCreditClient::new(&self.env, &self.id)
    }

    pub fn token_client(&self) -> TokenClient<'_> {
        TokenClient::new(&self.env, &self.token)
    }

    pub fn balance(&self, addr: &Address) -> i128 {
        self.token_client().balance(addr)
    }

    pub fn approve_default(&self) {
        self.client().approve_borrower(
            &self.borrower,
            &LIMIT,
            &RATE_BPS,
            &LATE_FEE_BPS,
            &GRACE,
            &(START + 30 * DAY),
        );
    }

    pub fn approve(&self, borrower: &Address, limit: i128) {
        self.client().approve_borrower(
            borrower,
            &limit,
            &RATE_BPS,
            &LATE_FEE_BPS,
            &GRACE,
            &(START + 30 * DAY),
        );
    }

    pub fn advance(&self, seconds: u64) {
        self.env.ledger().with_mut(|l| {
            l.timestamp += seconds;
            l.sequence_number += (1 + seconds / 5) as u32;
        });
    }

    pub fn set_time(&self, ts: u64) {
        self.env.ledger().with_mut(|l| {
            l.timestamp = ts;
        });
    }

    pub fn now(&self) -> u64 {
        self.env.ledger().timestamp()
    }
}
