#![allow(dead_code)]

use soroban_sdk::testutils::Ledger as _;
use soroban_sdk::token::StellarAssetClient;
use soroban_sdk::{Address, Env};
use soroban_testkit_example_options_vault::{
    OptionKind, OptionsVault, OptionsVaultClient, SeriesTerms,
};
use soroban_testkit_fixtures::builder::TestContextBuilder;

pub struct Fixture {
    pub env: Env,
    pub oracle: Address,
    pub writer: Address,
    pub buyer: Address,
    pub other: Address,
    pub collateral: Address,
    pub id: Address,
}

impl Fixture {
    pub fn client(&self) -> OptionsVaultClient<'_> {
        OptionsVaultClient::new(&self.env, &self.id)
    }

    pub fn create(&self, id: u32, kind: OptionKind, strike: i128, amount: i128, expiry: u64) {
        self.client().create_series(
            &self.writer,
            &id,
            &SeriesTerms {
                collateral_token: self.collateral.clone(),
                kind,
                strike,
                amount,
                expiry,
            },
        );
    }

    pub fn purchase(&self, id: u32, premium: i128) {
        self.client().mint_option(&self.buyer, &id, &premium);
    }

    pub fn expire(&self, expiry: u64) {
        self.env.ledger().set_timestamp(expiry);
    }
}

pub fn setup() -> Fixture {
    let ctx = TestContextBuilder::new().with_users(3).build();
    ctx.env.mock_all_auths();
    ctx.env.ledger().set_timestamp(100);
    let oracle = ctx.admin.clone();
    let writer = ctx.user(0).clone();
    let buyer = ctx.user(1).clone();
    let other = ctx.user(2).clone();
    let collateral = ctx
        .env
        .register_stellar_asset_contract_v2(ctx.admin.clone())
        .address();
    let token = StellarAssetClient::new(&ctx.env, &collateral);
    for user in [&writer, &buyer, &other] {
        token.mint(user, &100_000_000);
    }
    let id = ctx.env.register(OptionsVault, ());
    OptionsVaultClient::new(&ctx.env, &id).initialize(&oracle);
    Fixture {
        env: ctx.env,
        oracle,
        writer,
        buyer,
        other,
        collateral,
        id,
    }
}
