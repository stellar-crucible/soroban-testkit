#![allow(dead_code)]

use soroban_sdk::{token, Address, BytesN, Env};
use soroban_testkit_example_reverse_auction::{ReverseAuction, ReverseAuctionClient};
use soroban_testkit_fixtures::builder::TestContextBuilder;

pub struct Fixture {
    pub env: Env,
    pub admin: Address,
    pub buyer: Address,
    pub vendor_a: Address,
    pub vendor_b: Address,
    pub vendor_c: Address,
    pub token_id: Address,
    pub id: Address,
}

impl Fixture {
    pub fn client(&self) -> ReverseAuctionClient<'_> {
        ReverseAuctionClient::new(&self.env, &self.id)
    }

    pub fn token(&self) -> token::Client<'_> {
        token::Client::new(&self.env, &self.token_id)
    }

    pub fn salt(&self, seed: u8) -> BytesN<32> {
        BytesN::from_array(&self.env, &[seed; 32])
    }

    pub fn create_default_rfp(&self, rfp_id: u32) {
        self.client()
            .create_rfp(&self.buyer, &rfp_id, &10_000, &500, &20, &40, &2);
    }

    pub fn commit(&self, bidder: &Address, rfp_id: u32, bid_amount: i128, seed: u8) {
        let salt = self.salt(seed);
        let hash = self
            .client()
            .compute_commitment(bidder, &rfp_id, &bid_amount, &salt);
        self.client().commit_bid(bidder, &rfp_id, &hash);
    }
}

pub fn setup() -> Fixture {
    let ctx = TestContextBuilder::new().with_users(4).build();
    ctx.env.mock_all_auths();
    let admin = ctx.admin.clone();
    let buyer = ctx.user(0).clone();
    let vendor_a = ctx.user(1).clone();
    let vendor_b = ctx.user(2).clone();
    let vendor_c = ctx.user(3).clone();

    let token_contract = ctx.env.register_stellar_asset_contract_v2(admin.clone());
    let token_id = token_contract.address();
    let stellar = token::StellarAssetClient::new(&ctx.env, &token_id);
    stellar.mint(&buyer, &100_000);
    stellar.mint(&vendor_a, &50_000);
    stellar.mint(&vendor_b, &50_000);
    stellar.mint(&vendor_c, &50_000);

    let id = ctx.env.register(ReverseAuction, ());
    ReverseAuctionClient::new(&ctx.env, &id).initialize(&admin, &token_id);

    Fixture {
        env: ctx.env,
        admin,
        buyer,
        vendor_a,
        vendor_b,
        vendor_c,
        token_id,
        id,
    }
}
