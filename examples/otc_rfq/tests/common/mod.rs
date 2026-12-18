#![allow(dead_code)]

use soroban_sdk::testutils::{Address as _, Ledger as _};
use soroban_sdk::{token, Address, BytesN, Env};
use soroban_testkit_example_otc_rfq::{quote_digest, OtcRfq, OtcRfqClient};
use soroban_testkit_fixtures::crypto::SignerKeypair;

pub const ONE: i128 = 10_000_000;
pub const START: u64 = 100;
pub const DEADLINE: u64 = 1_000;
pub const MAKER_FEE_BPS: u32 = 100;
pub const TAKER_FEE_BPS: u32 = 200;
pub const DEFAULT_SELL: i128 = 100 * ONE;
pub const DEFAULT_BUY: i128 = 200 * ONE;

pub struct Fixture {
    pub env: Env,
    pub admin: Address,
    pub maker_signer: SignerKeypair,
    pub maker: Address,
    pub taker: Address,
    pub fee_vault: Address,
    pub sell_token: Address,
    pub buy_token: Address,
    pub contract: Address,
}

impl Fixture {
    pub fn new() -> Self {
        let env = Env::default();
        env.mock_all_auths();
        env.ledger().set_timestamp(START);
        let admin = Address::generate(&env);
        let taker = Address::generate(&env);
        let fee_vault = Address::generate(&env);
        let maker_signer = SignerKeypair::random(&env);
        let maker = Address::generate(&env);
        let sell_token = env
            .register_stellar_asset_contract_v2(admin.clone())
            .address();
        let buy_token = env
            .register_stellar_asset_contract_v2(admin.clone())
            .address();
        let contract = env.register(OtcRfq, ());
        let fx = Self {
            env,
            admin,
            maker_signer,
            maker,
            taker,
            fee_vault,
            sell_token,
            buy_token,
            contract,
        };
        fx.client()
            .initialize(&fx.admin, &fx.fee_vault, &MAKER_FEE_BPS, &TAKER_FEE_BPS);
        fx
    }

    pub fn client(&self) -> OtcRfqClient<'_> {
        OtcRfqClient::new(&self.env, &self.contract)
    }

    pub fn sell_token_client(&self) -> token::Client<'_> {
        token::Client::new(&self.env, &self.sell_token)
    }

    pub fn buy_token_client(&self) -> token::Client<'_> {
        token::Client::new(&self.env, &self.buy_token)
    }

    pub fn sell_token_admin(&self) -> token::StellarAssetClient<'_> {
        token::StellarAssetClient::new(&self.env, &self.sell_token)
    }

    pub fn buy_token_admin(&self) -> token::StellarAssetClient<'_> {
        token::StellarAssetClient::new(&self.env, &self.buy_token)
    }

    pub fn fund_maker(&self, amount: i128) {
        self.sell_token_admin().mint(&self.maker, &amount);
    }

    pub fn fund_taker(&self, amount: i128) {
        self.buy_token_admin().mint(&self.taker, &amount);
    }

    pub fn sign_quote(
        &self,
        nonce: u64,
        deadline: u64,
        sell_amount: i128,
        buy_amount: i128,
    ) -> BytesN<64> {
        let digest = quote_digest(&self.env, nonce, deadline, sell_amount, buy_amount);
        self.maker_signer.sign_slice(&self.env, &digest.to_array())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn submit_signed(
        &self,
        quote_id: u64,
        nonce: u64,
        sell_amount: i128,
        buy_amount: i128,
        deadline: u64,
        signature: &BytesN<64>,
    ) {
        self.client().submit_quote(
            &quote_id,
            &self.maker,
            &self.maker_signer.public_key_bytes(&self.env),
            &nonce,
            &self.sell_token,
            &self.buy_token,
            &sell_amount,
            &buy_amount,
            &deadline,
            signature,
        );
    }

    pub fn open_quote(&self, quote_id: u64, nonce: u64) {
        self.open_quote_with(quote_id, nonce, DEFAULT_SELL, DEFAULT_BUY, DEADLINE);
    }

    pub fn open_quote_with(
        &self,
        quote_id: u64,
        nonce: u64,
        sell_amount: i128,
        buy_amount: i128,
        deadline: u64,
    ) {
        self.fund_maker(sell_amount);
        let signature = self.sign_quote(nonce, deadline, sell_amount, buy_amount);
        self.submit_signed(
            quote_id,
            nonce,
            sell_amount,
            buy_amount,
            deadline,
            &signature,
        );
    }

    pub fn set_time(&self, timestamp: u64) {
        self.env.ledger().set_timestamp(timestamp);
    }

    pub fn expire(&self, deadline: u64) {
        self.set_time(deadline + 1);
    }
}
