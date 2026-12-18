#![allow(dead_code)]

use soroban_sdk::testutils::Address as _;
use soroban_sdk::{token, Address, Env};
use soroban_testkit_example_tokenized_vault::{TokenizedVault, TokenizedVaultClient};

pub const ONE: i128 = 10_000_000;

pub struct Fixture {
    pub env: Env,
    pub admin: Address,
    pub alice: Address,
    pub bob: Address,
    pub attacker: Address,
    pub asset: Address,
    pub vault: Address,
}

impl Fixture {
    pub fn new() -> Self {
        let env = Env::default();
        env.mock_all_auths();
        let admin = Address::generate(&env);
        let alice = Address::generate(&env);
        let bob = Address::generate(&env);
        let attacker = Address::generate(&env);
        let asset = env
            .register_stellar_asset_contract_v2(admin.clone())
            .address();
        let vault = env.register(TokenizedVault, ());
        let fx = Self {
            env,
            admin,
            alice,
            bob,
            attacker,
            asset,
            vault,
        };
        fx.client().initialize(&fx.admin, &fx.asset);
        fx
    }

    pub fn client(&self) -> TokenizedVaultClient<'_> {
        TokenizedVaultClient::new(&self.env, &self.vault)
    }

    pub fn token_admin(&self) -> token::StellarAssetClient<'_> {
        token::StellarAssetClient::new(&self.env, &self.asset)
    }

    pub fn token_client(&self) -> token::Client<'_> {
        token::Client::new(&self.env, &self.asset)
    }

    pub fn fund(&self, who: &Address, amount: i128) {
        self.token_admin().mint(who, &amount);
    }

    pub fn fund_alice(&self, amount: i128) {
        self.fund(&self.alice, amount);
    }

    pub fn fund_bob(&self, amount: i128) {
        self.fund(&self.bob, amount);
    }

    pub fn deposit_alice(&self, assets: i128) -> i128 {
        self.fund_alice(assets);
        self.client().deposit(&self.alice, &assets)
    }

    pub fn harvest(&self, amount: i128) {
        self.fund(&self.admin, amount);
        self.client().harvest(&self.admin, &amount);
    }
}
