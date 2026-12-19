#![allow(dead_code)]

use soroban_sdk::{Address, Env, String};
use soroban_testkit_example_soulbound_badge::{SoulboundBadge, SoulboundBadgeClient};
use soroban_testkit_fixtures::builder::TestContextBuilder;

pub struct Fixture {
    pub env: Env,
    pub issuer: Address,
    pub holder: Address,
    pub other: Address,
    pub id: Address,
}

impl Fixture {
    pub fn client(&self) -> SoulboundBadgeClient<'_> {
        SoulboundBadgeClient::new(&self.env, &self.id)
    }

    pub fn mint(&self, badge_id: u32, expiry: u32) {
        self.client().mint(
            &self.issuer,
            &self.holder,
            &badge_id,
            &expiry,
            &String::from_str(&self.env, "ipfs://credential"),
        );
    }
}

pub fn setup() -> Fixture {
    let ctx = TestContextBuilder::new().with_users(2).build();
    ctx.env.mock_all_auths();
    let issuer = ctx.admin.clone();
    let holder = ctx.user(0).clone();
    let other = ctx.user(1).clone();
    let id = ctx.env.register(SoulboundBadge, ());
    SoulboundBadgeClient::new(&ctx.env, &id).initialize(&issuer);
    Fixture {
        env: ctx.env,
        issuer,
        holder,
        other,
        id,
    }
}
