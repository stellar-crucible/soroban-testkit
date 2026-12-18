#![allow(dead_code)]
use rate_limited_treasury::{Example, ExampleClient};
use soroban_sdk::{
    testutils::{Address as _, Ledger as _},
    Address,
};
use soroban_testkit_fixtures::{builder::TestContextBuilder, TestContext};

pub struct Fixture {
    pub ctx: TestContext,
    pub id: Address,
    pub owner: Address,
    pub user: Address,
    pub third: Address,
    pub other: Address,
}
impl Fixture {
    pub fn new() -> Self {
        let ctx = TestContextBuilder::new().with_users(2).build();
        let env = &ctx.env;
        let id = env.register(Example, ());
        let owner = Address::generate(env);
        let user = Address::generate(env);
        let third = Address::generate(env);
        let other = Address::generate(env);
        Self {
            ctx,
            id,
            owner,
            user,
            third,
            other,
        }
    }
    pub fn client(&self) -> ExampleClient<'_> {
        ExampleClient::new(&self.ctx.env, &self.id)
    }
    pub fn init(&self) {
        let c = self.client();
        c.init(&self.owner, &self.user, &self.third, &1000, &100, &60);
    }
    pub fn advance_time(&self, seconds: u64) {
        let ledger = self.ctx.env.ledger();
        ledger.set_timestamp(ledger.get().timestamp + seconds);
    }
    pub fn hot(&self) {
        let c = self.client();
        c.withdraw(&60);
        self.advance_time(30);
        c.withdraw(&40);
    }
}
