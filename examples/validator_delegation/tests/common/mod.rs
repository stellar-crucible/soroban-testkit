#![allow(dead_code)]

use soroban_sdk::testutils::{Address as _, Ledger as _};
use soroban_sdk::token::{StellarAssetClient, TokenClient};
use soroban_sdk::{Address, Env};
use soroban_testkit_example_validator_delegation::{
    ValidatorDelegation, ValidatorDelegationClient,
};

pub const ONE: i128 = 10_000_000;
pub const START: u64 = 1_700_000_000;
pub const DAY: u64 = 86_400;
pub const COMMISSION_BPS: u32 = 1_000; // 10%
pub const UNBOND_DELAY: u64 = 7 * DAY;
pub const INITIAL: i128 = 1_000_000 * ONE;

pub struct DelegationFixture {
    pub env: Env,
    pub id: Address,
    pub token: Address,
    pub admin: Address,
    pub validator: Address,
    pub alice: Address,
    pub bob: Address,
}

impl DelegationFixture {
    pub fn new() -> Self {
        let env = Env::default();
        env.mock_all_auths();
        env.ledger().with_mut(|l| {
            l.timestamp = START;
            l.sequence_number = 100;
        });
        let id = env.register(ValidatorDelegation, ());
        let admin = Address::generate(&env);
        let validator = Address::generate(&env);
        let token = env
            .register_stellar_asset_contract_v2(admin.clone())
            .address();
        let alice = Address::generate(&env);
        let bob = Address::generate(&env);
        let client = ValidatorDelegationClient::new(&env, &id);
        client.initialize(&admin, &validator, &token, &COMMISSION_BPS, &UNBOND_DELAY);

        let sac = StellarAssetClient::new(&env, &token);
        for a in [&alice, &bob, &validator] {
            sac.mint(a, &INITIAL);
        }
        Self {
            env,
            id,
            token,
            admin,
            validator,
            alice,
            bob,
        }
    }

    pub fn client(&self) -> ValidatorDelegationClient<'_> {
        ValidatorDelegationClient::new(&self.env, &self.id)
    }

    pub fn token_client(&self) -> TokenClient<'_> {
        TokenClient::new(&self.env, &self.token)
    }

    pub fn balance(&self, addr: &Address) -> i128 {
        self.token_client().balance(addr)
    }

    pub fn advance(&self, secs: u64) {
        self.env.ledger().with_mut(|l| {
            l.timestamp += secs;
            l.sequence_number += (1 + secs / 5) as u32;
        });
    }
}
