#![allow(dead_code)]

use soroban_sdk::{token, Address, Env};
use soroban_testkit_example_nft_rental::{NftRental, NftRentalClient};
use soroban_testkit_fixtures::builder::TestContextBuilder;

pub struct Fixture {
    pub env: Env,
    pub admin: Address,
    pub lessor: Address,
    pub lessee: Address,
    pub other: Address,
    pub token_id: Address,
    pub id: Address,
}

impl Fixture {
    pub fn client(&self) -> NftRentalClient<'_> {
        NftRentalClient::new(&self.env, &self.id)
    }

    pub fn token(&self) -> token::Client<'_> {
        token::Client::new(&self.env, &self.token_id)
    }

    pub fn stellar_asset(&self) -> token::StellarAssetClient<'_> {
        token::StellarAssetClient::new(&self.env, &self.token_id)
    }

    pub fn mint_and_list(
        &self,
        nft_id: u32,
        rent_fee: i128,
        collateral: i128,
        duration: u32,
        buyout_price: i128,
    ) {
        self.client().mint_nft(&self.admin, &self.lessor, &nft_id);
        self.client().create_listing(
            &self.lessor,
            &nft_id,
            &rent_fee,
            &collateral,
            &duration,
            &buyout_price,
        );
    }
}

pub fn setup() -> Fixture {
    let ctx = TestContextBuilder::new().with_users(3).build();
    ctx.env.mock_all_auths();
    let admin = ctx.admin.clone();
    let lessor = ctx.user(0).clone();
    let lessee = ctx.user(1).clone();
    let other = ctx.user(2).clone();

    let token_contract = ctx.env.register_stellar_asset_contract_v2(admin.clone());
    let token_id = token_contract.address();
    let stellar = token::StellarAssetClient::new(&ctx.env, &token_id);
    stellar.mint(&lessee, &100_000);
    stellar.mint(&other, &100_000);

    let id = ctx.env.register(NftRental, ());
    NftRentalClient::new(&ctx.env, &id).initialize(&admin, &token_id);

    Fixture {
        env: ctx.env,
        admin,
        lessor,
        lessee,
        other,
        token_id,
        id,
    }
}
