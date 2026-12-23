#![allow(dead_code)]

use soroban_sdk::testutils::Ledger as _;
use soroban_sdk::token::{StellarAssetClient, TokenClient};
use soroban_sdk::{Address, BytesN, Env, Vec as SorobanVec};
use soroban_testkit_example_merkle_airdrop::{
    hash_leaf, hash_pair, AirdropConfig, AirdropKey, MerkleAirdrop, MerkleAirdropClient,
};
use soroban_testkit_fixtures::builder::TestContextBuilder;
use soroban_testkit_fixtures::TestContext;

/// One whole unit of the 7-decimal airdrop token.
pub const ONE: i128 = 10_000_000;
/// Token units the admin starts with, beyond the funded pool.
pub const FUNDING: i128 = 10_000_000 * ONE;
/// One day in seconds.
pub const DAY: u64 = 86_400;
/// The default claim window: 30 days.
pub const CLAIM_WINDOW: u64 = 30 * DAY;
/// TTL threshold configured on the distributor: about 5 minutes of ledgers.
pub const TTL_THRESHOLD: u32 = 1_000;
/// TTL target configured on the distributor: about 6 days of ledgers.
pub const TTL_EXTEND_TO: u32 = 100_000;

/// Builds a Merkle root and one proof per leaf.
///
/// Pairs are hashed with [`hash_pair`], which sorts children, so a proof is
/// just the sibling list from the leaf level to the root. An odd node is
/// paired with itself, as a standard duplicated-leaf tree does.
pub fn merkle_root_and_proofs(
    env: &Env,
    leaves: &[BytesN<32>],
) -> (BytesN<32>, std::vec::Vec<SorobanVec<BytesN<32>>>) {
    assert!(!leaves.is_empty(), "a Merkle tree needs at least one leaf");

    let mut layers: std::vec::Vec<std::vec::Vec<BytesN<32>>> = std::vec![leaves.to_vec()];
    let mut current = leaves.to_vec();
    while current.len() > 1 {
        let mut next = std::vec::Vec::new();
        let mut index = 0;
        while index < current.len() {
            let left = current[index].clone();
            let right = if index + 1 < current.len() {
                current[index + 1].clone()
            } else {
                current[index].clone()
            };
            next.push(hash_pair(env, &left, &right));
            index += 2;
        }
        layers.push(next.clone());
        current = next;
    }

    let root = current[0].clone();
    let mut proofs = std::vec::Vec::new();
    for leaf_index in 0..leaves.len() {
        let mut proof = SorobanVec::new(env);
        let mut index = leaf_index;
        for layer in &layers[..layers.len() - 1] {
            let sibling = if index % 2 == 0 {
                (index + 1).min(layer.len() - 1)
            } else {
                index - 1
            };
            proof.push_back(layer[sibling].clone());
            index /= 2;
        }
        proofs.push(proof);
    }
    (root, proofs)
}

/// The deployed airdrop, its recipients, and the proofs they claim with.
pub struct Airdrop {
    pub ctx: TestContext,
    pub token: Address,
    pub contract_id: Address,
    pub admin: Address,
    pub recipients: std::vec::Vec<Address>,
    pub amounts: std::vec::Vec<i128>,
    pub proofs: std::vec::Vec<SorobanVec<BytesN<32>>>,
    pub root: BytesN<32>,
    pub total_allocation: i128,
    pub deadline: u64,
    pub outsider: Address,
    pub config: AirdropConfig,
}

impl Airdrop {
    /// The default airdrop: four recipients with varied allocations.
    pub fn new() -> Self {
        Self::with_amounts(&[1_000 * ONE, 2_500 * ONE, 500 * ONE, 4_000 * ONE])
    }

    /// An airdrop with one recipient per entry of `amounts`, initialized and
    /// funded.
    pub fn with_amounts(amounts: &[i128]) -> Self {
        let airdrop = Self::deployed(amounts);
        airdrop.contract().initialize(&airdrop.config);
        airdrop
    }

    /// The token and contract deployed, the Merkle tree built, and the admin
    /// funded, but the contract left uninitialized.
    pub fn deployed(amounts: &[i128]) -> Self {
        assert!(
            !amounts.is_empty(),
            "an airdrop needs at least one recipient"
        );
        let ctx = TestContextBuilder::new()
            .with_users(amounts.len() + 1)
            .build();
        let env = &ctx.env;
        env.ledger().set_max_entry_ttl(1_000_000);

        let admin = ctx.admin.clone();
        let token = env
            .register_stellar_asset_contract_v2(admin.clone())
            .address();
        let contract_id = env.register(MerkleAirdrop, ());

        let recipients: std::vec::Vec<Address> = (0..amounts.len())
            .map(|index| ctx.user(index).clone())
            .collect();
        let outsider = ctx.user(amounts.len()).clone();
        let total_allocation: i128 = amounts.iter().sum();

        StellarAssetClient::new(env, &token).mint(&admin, &(FUNDING + total_allocation));

        let leaves: std::vec::Vec<BytesN<32>> = recipients
            .iter()
            .zip(amounts.iter())
            .enumerate()
            .map(|(index, (recipient, amount))| hash_leaf(env, index as u32, recipient, *amount))
            .collect();
        let (root, proofs) = merkle_root_and_proofs(env, &leaves);

        let deadline = env.ledger().timestamp() + CLAIM_WINDOW;
        let config = AirdropConfig {
            admin: admin.clone(),
            token: token.clone(),
            root: root.clone(),
            total_allocation,
            claim_deadline: deadline,
            ttl_threshold: TTL_THRESHOLD,
            ttl_extend_to: TTL_EXTEND_TO,
        };

        Self {
            ctx,
            token,
            contract_id,
            admin,
            recipients,
            amounts: amounts.to_vec(),
            proofs,
            root,
            total_allocation,
            deadline,
            outsider,
            config,
        }
    }

    pub fn contract(&self) -> MerkleAirdropClient<'_> {
        MerkleAirdropClient::new(&self.ctx.env, &self.contract_id)
    }

    pub fn token(&self) -> TokenClient<'_> {
        TokenClient::new(&self.ctx.env, &self.token)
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

    /// Advance to one second past the claim deadline.
    pub fn expire_claims(&mut self) -> u64 {
        let target = self.deadline + 1;
        self.ctx.set_timestamp(target);
        target
    }

    /// Claim recipient `index`'s allocation with its valid proof.
    pub fn claim(&self, index: usize) -> i128 {
        self.contract().claim(
            &self.recipients[index],
            &(index as u32),
            &self.amounts[index],
            &self.proofs[index],
        )
    }

    /// Claim every recipient's allocation in index order.
    pub fn claim_all(&self) {
        for index in 0..self.recipients.len() {
            self.claim(index);
        }
    }

    /// The bitmap key covering `index`.
    pub fn bitmap_key(index: u32) -> AirdropKey {
        AirdropKey::ClaimBitmap(index / 32)
    }
}
