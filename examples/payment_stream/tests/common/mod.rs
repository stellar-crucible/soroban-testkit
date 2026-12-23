#![allow(dead_code)]

use soroban_sdk::token::{StellarAssetClient, TokenClient};
use soroban_sdk::Address;
use soroban_testkit_example_payment_stream::{PaymentStream, PaymentStreamClient, Stream};
use soroban_testkit_fixtures::builder::TestContextBuilder;
use soroban_testkit_fixtures::TestContext;

/// One whole unit of the 7-decimal salary token.
pub const ONE: i128 = 10_000_000;
/// One year in seconds, for long-duration fixtures.
pub const YEAR: u64 = 31_536_000;
/// Token units each actor starts with.
pub const FUNDING: i128 = 10_000_000 * ONE;
/// The default stream deposit: 10,000 token units.
pub const DEPOSIT: i128 = 10_000 * ONE;
/// The default stream duration: one hour, so the quarter and half marks are
/// exact whole numbers of token units.
pub const DURATION: u64 = 3_600;

/// The deployed streaming contract and the actors a test drives it with.
///
/// `TestContextBuilder` mints five users: two senders, two recipients, and an
/// outsider who is neither side of a stream.
pub struct PaymentStreams {
    pub ctx: TestContext,
    pub token: Address,
    pub contract_id: Address,
    pub sender: Address,
    pub sender2: Address,
    pub recipient: Address,
    pub recipient2: Address,
    pub outsider: Address,
}

impl PaymentStreams {
    /// The token and contract deployed, and every actor funded.
    pub fn new() -> Self {
        let ctx = TestContextBuilder::new().with_users(5).build();
        let env = &ctx.env;
        let token = env
            .register_stellar_asset_contract_v2(ctx.admin.clone())
            .address();
        let contract_id = env.register(PaymentStream, ());

        let sender = ctx.user(0).clone();
        let sender2 = ctx.user(1).clone();
        let recipient = ctx.user(2).clone();
        let recipient2 = ctx.user(3).clone();
        let outsider = ctx.user(4).clone();

        let streams = Self {
            ctx,
            token,
            contract_id,
            sender,
            sender2,
            recipient,
            recipient2,
            outsider,
        };
        for user in [
            &streams.sender,
            &streams.sender2,
            &streams.recipient,
            &streams.recipient2,
            &streams.outsider,
        ] {
            streams.fund(user, FUNDING);
        }
        streams
    }

    pub fn contract(&self) -> PaymentStreamClient<'_> {
        PaymentStreamClient::new(&self.ctx.env, &self.contract_id)
    }

    pub fn token(&self) -> TokenClient<'_> {
        TokenClient::new(&self.ctx.env, &self.token)
    }

    pub fn fund(&self, who: &Address, amount: i128) {
        StellarAssetClient::new(&self.ctx.env, &self.token).mint(who, &amount);
    }

    /// Open a stream from an explicit sender to an explicit recipient.
    pub fn create(
        &self,
        sender: &Address,
        recipient: &Address,
        amount: i128,
        duration: u64,
    ) -> Stream {
        self.contract()
            .create_stream(sender, recipient, &self.token, &amount, &duration)
    }

    /// Open a stream from the default sender to the default recipient.
    pub fn start(&self, amount: i128, duration: u64) -> Stream {
        self.create(&self.sender, &self.recipient, amount, duration)
    }

    pub fn withdraw(&self, recipient: &Address, stream_id: u64) -> i128 {
        self.contract().withdraw(recipient, &stream_id)
    }

    pub fn cancel(&self, sender: &Address, stream_id: u64) -> i128 {
        self.contract().cancel(sender, &stream_id)
    }

    pub fn retarget(&self, recipient: &Address, stream_id: u64, new_recipient: &Address) -> Stream {
        self.contract()
            .transfer_recipient(recipient, &stream_id, new_recipient)
    }

    pub fn balance(&self, who: &Address) -> i128 {
        self.token().balance(who)
    }

    pub fn now(&self) -> u64 {
        self.ctx.timestamp()
    }

    pub fn advance_time(&mut self, seconds: u64) -> u64 {
        self.ctx.advance_time(seconds)
    }
}
