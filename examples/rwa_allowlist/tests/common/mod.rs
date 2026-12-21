#![allow(dead_code)]

use soroban_sdk::{Address, Env, String};
use soroban_testkit_example_rwa_allowlist::{RwaAllowlist, RwaAllowlistClient};
use soroban_testkit_fixtures::builder::TestContextBuilder;

pub struct Fixture {
    pub env: Env,
    pub admin: Address,
    pub officer: Address,
    pub alice: Address,
    pub bob: Address,
    pub carol: Address,
    pub id: Address,
}

impl Fixture {
    pub fn client(&self) -> RwaAllowlistClient<'_> {
        RwaAllowlistClient::new(&self.env, &self.id)
    }

    pub fn verify(&self, investor: &Address, jurisdiction: u32, cap: i128) {
        self.client()
            .set_kyc(&self.officer, investor, &jurisdiction, &cap);
    }
}

pub fn setup() -> Fixture {
    let ctx = TestContextBuilder::new().with_users(4).build();
    ctx.env.mock_all_auths();
    let admin = ctx.admin.clone();
    let officer = ctx.user(0).clone();
    let alice = ctx.user(1).clone();
    let bob = ctx.user(2).clone();
    let carol = ctx.user(3).clone();

    let id = ctx.env.register(RwaAllowlist, ());
    RwaAllowlistClient::new(&ctx.env, &id).initialize(
        &admin,
        &officer,
        &String::from_str(&ctx.env, "Tokenized Treasury Bond"),
        &String::from_str(&ctx.env, "TBOND"),
        &7,
        &10_000,
    );

    Fixture {
        env: ctx.env,
        admin,
        officer,
        alice,
        bob,
        carol,
        id,
    }
}
