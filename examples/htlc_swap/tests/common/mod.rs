#![allow(dead_code)]

use soroban_sdk::testutils::{Address as _, Ledger as _};
use soroban_sdk::{token, Address, Bytes, BytesN, Env};
use soroban_testkit_example_htlc_swap::{hashlock, HtlcSwap, HtlcSwapClient};

pub const ONE: i128 = 10_000_000;
pub const START: u64 = 100;
pub const EXPIRY: u64 = 1_000;

pub struct Fixture {
    pub env: Env,
    pub admin: Address,
    pub sender: Address,
    pub recipient: Address,
    pub token: Address,
    pub contract: Address,
    pub preimage: Bytes,
    pub hash: BytesN<32>,
}

impl Fixture {
    pub fn new() -> Self {
        let env = Env::default();
        env.mock_all_auths();
        env.ledger().set_timestamp(START);
        let admin = Address::generate(&env);
        let sender = Address::generate(&env);
        let recipient = Address::generate(&env);
        let token = env
            .register_stellar_asset_contract_v2(admin.clone())
            .address();
        let contract = env.register(HtlcSwap, ());
        let preimage = Bytes::from_slice(&env, b"atomic-swap-secret-preimage");
        let hash = hashlock(&env, &preimage);
        Self {
            env,
            admin,
            sender,
            recipient,
            token,
            contract,
            preimage,
            hash,
        }
    }

    pub fn client(&self) -> HtlcSwapClient<'_> {
        HtlcSwapClient::new(&self.env, &self.contract)
    }

    pub fn token_admin(&self) -> token::StellarAssetClient<'_> {
        token::StellarAssetClient::new(&self.env, &self.token)
    }

    pub fn token_client(&self) -> token::Client<'_> {
        token::Client::new(&self.env, &self.token)
    }

    pub fn fund_sender(&self, amount: i128) {
        self.token_admin().mint(&self.sender, &amount);
    }

    pub fn open(&self, swap_id: u64, amount: i128) {
        self.fund_sender(amount);
        self.client().create_swap(
            &swap_id,
            &self.sender,
            &self.recipient,
            &self.token,
            &amount,
            &self.hash,
            &EXPIRY,
        );
    }

    pub fn wrong_preimage(&self) -> Bytes {
        Bytes::from_slice(&self.env, b"not-the-right-secret")
    }

    pub fn set_time(&self, timestamp: u64) {
        self.env.ledger().set_timestamp(timestamp);
    }

    pub fn expire(&self) {
        self.set_time(EXPIRY);
    }
}
