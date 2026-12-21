//! On-chain commit-reveal sealed-bid procurement and reverse auction contract.
#![no_std]
#![allow(deprecated)]

use soroban_sdk::{
    contract, contracterror, contractimpl, contracttype, panic_with_error, symbol_short, token,
    xdr::ToXdr, Address, Bytes, BytesN, Env, Vec,
};

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum AuctionError {
    /// The contract has already been initialized.
    AlreadyInitialized = 1,
    /// The contract has not been initialized.
    NotInitialized = 2,
    /// The caller is not authorized for this operation.
    Unauthorized = 3,
    /// One or more RFP or bid parameters are invalid.
    InvalidParameters = 4,
    /// An RFP with this ID already exists.
    RfpExists = 5,
    /// No RFP exists with this ID.
    RfpNotFound = 6,
    /// The commit phase has already closed.
    CommitPhaseClosed = 7,
    /// The reveal phase has not opened yet.
    RevealPhaseNotOpen = 8,
    /// The reveal phase has already closed.
    RevealPhaseClosed = 9,
    /// The reveal phase has not ended yet.
    RevealPhaseNotEnded = 10,
    /// The bidder has already committed a bid for this RFP.
    AlreadyCommitted = 11,
    /// No commitment found for this bidder.
    CommitNotFound = 12,
    /// This commitment has already been revealed.
    AlreadyRevealed = 13,
    /// The revealed bid and salt do not match the committed SHA-256 hash.
    InvalidCommitment = 14,
    /// The RFP has already been finalized.
    AlreadyFinalized = 15,
    /// The RFP has not been finalized yet.
    NotFinalized = 16,
    /// No valid revealed bids exist for this RFP.
    NoValidBids = 17,
    /// The bid bond has already been refunded.
    BondAlreadyRefunded = 18,
    /// The winning bidder's bond is released upon final milestone completion.
    WinnerCannotRefundBond = 19,
    /// All milestones have already been released.
    MilestonesExhausted = 20,
    /// An arithmetic operation overflowed.
    Arithmetic = 21,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Rfp {
    /// Procuring organization or DAO.
    pub buyer: Address,
    /// Unique RFP identifier.
    pub rfp_id: u32,
    /// Maximum escrowed procurement budget.
    pub max_budget: i128,
    /// Required bid bond per committed vendor.
    pub bid_bond: i128,
    /// Last ledger sequence for submitting sealed commits.
    pub commit_deadline: u32,
    /// Last ledger sequence for revealing committed bids.
    pub reveal_deadline: u32,
    /// Total number of delivery milestones.
    pub total_milestones: u32,
    /// Number of milestones released so far.
    pub released_milestones: u32,
    /// Whether the auction has been finalized.
    pub finalized: bool,
    /// Selected lowest-bid vendor, if any.
    pub winner: Option<Address>,
    /// Verified lowest bid price.
    pub winning_bid: i128,
    /// Cumulative milestone payout sent to the winner.
    pub paid_out: i128,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BidCommit {
    /// Salted SHA-256 commitment hash.
    pub commitment: BytesN<32>,
    /// Escrowed bid bond.
    pub bond_paid: i128,
    /// Whether the bidder revealed a valid preimage.
    pub revealed: bool,
    /// Revealed bid price (0 until revealed).
    pub bid_amount: i128,
    /// Whether the bid bond has been returned.
    pub bond_refunded: bool,
}

#[contracttype]
#[derive(Clone)]
pub enum DataKey {
    /// Contract administrator in instance storage.
    Admin,
    /// Payment token address in instance storage.
    PaymentToken,
    /// RFP state in persistent storage.
    Rfp(u32),
    /// List of committing bidders for an RFP in persistent storage.
    Bidders(u32),
    /// Individual bidder commitment in persistent storage.
    Commit(u32, Address),
}

#[contract]
/// Commit-reveal sealed-bid procurement and reverse auction contract.
pub struct ReverseAuction;

#[contractimpl]
impl ReverseAuction {
    /// Configure the contract admin and payment token.
    pub fn initialize(env: Env, admin: Address, payment_token: Address) {
        if env.storage().instance().has(&DataKey::Admin) {
            panic_with_error!(&env, AuctionError::AlreadyInitialized);
        }
        admin.require_auth();
        env.storage().instance().set(&DataKey::Admin, &admin);
        env.storage()
            .instance()
            .set(&DataKey::PaymentToken, &payment_token);
    }

    /// Compute the salted SHA-256 bid commitment hash.
    pub fn compute_commitment(
        env: Env,
        bidder: Address,
        rfp_id: u32,
        bid_amount: i128,
        salt: BytesN<32>,
    ) -> BytesN<32> {
        let mut preimage = Bytes::new(&env);
        preimage.append(&bidder.to_xdr(&env));
        preimage.extend_from_array(&rfp_id.to_be_bytes());
        preimage.extend_from_array(&bid_amount.to_be_bytes());
        preimage.extend_from_array(&salt.to_array());
        env.crypto().sha256(&preimage).into()
    }

    /// Create a procurement RFP and escrow `max_budget` from the buyer.
    #[allow(clippy::too_many_arguments)]
    pub fn create_rfp(
        env: Env,
        buyer: Address,
        rfp_id: u32,
        max_budget: i128,
        bid_bond: i128,
        commit_deadline: u32,
        reveal_deadline: u32,
        total_milestones: u32,
    ) {
        Self::require_initialized(&env);
        buyer.require_auth();

        let now = env.ledger().sequence();
        if max_budget <= 0
            || bid_bond <= 0
            || total_milestones == 0
            || commit_deadline <= now
            || reveal_deadline <= commit_deadline
        {
            panic_with_error!(&env, AuctionError::InvalidParameters);
        }
        let rfp_key = DataKey::Rfp(rfp_id);
        if env.storage().persistent().has(&rfp_key) {
            panic_with_error!(&env, AuctionError::RfpExists);
        }

        let token = Self::token_client(&env);
        token.transfer(&buyer, env.current_contract_address(), &max_budget);

        let rfp = Rfp {
            buyer: buyer.clone(),
            rfp_id,
            max_budget,
            bid_bond,
            commit_deadline,
            reveal_deadline,
            total_milestones,
            released_milestones: 0,
            finalized: false,
            winner: None,
            winning_bid: 0,
            paid_out: 0,
        };
        env.storage().persistent().set(&rfp_key, &rfp);
        let bidders: Vec<Address> = Vec::new(&env);
        env.storage()
            .persistent()
            .set(&DataKey::Bidders(rfp_id), &bidders);
        env.events()
            .publish((symbol_short!("rfp_new"), buyer), (rfp_id, max_budget));
    }

    /// Submit a salted SHA-256 sealed-bid commitment and escrow the bid bond.
    pub fn commit_bid(env: Env, bidder: Address, rfp_id: u32, commitment: BytesN<32>) {
        Self::require_initialized(&env);
        bidder.require_auth();

        let rfp = Self::load_rfp(&env, rfp_id);
        if env.ledger().sequence() > rfp.commit_deadline {
            panic_with_error!(&env, AuctionError::CommitPhaseClosed);
        }
        if bidder == rfp.buyer {
            panic_with_error!(&env, AuctionError::Unauthorized);
        }
        let commit_key = DataKey::Commit(rfp_id, bidder.clone());
        if env.storage().persistent().has(&commit_key) {
            panic_with_error!(&env, AuctionError::AlreadyCommitted);
        }

        let token = Self::token_client(&env);
        token.transfer(&bidder, env.current_contract_address(), &rfp.bid_bond);

        let record = BidCommit {
            commitment,
            bond_paid: rfp.bid_bond,
            revealed: false,
            bid_amount: 0,
            bond_refunded: false,
        };
        env.storage().persistent().set(&commit_key, &record);

        let bidders_key = DataKey::Bidders(rfp_id);
        let mut bidders: Vec<Address> = env
            .storage()
            .persistent()
            .get(&bidders_key)
            .unwrap_or_else(|| Vec::new(&env));
        bidders.push_back(bidder.clone());
        env.storage().persistent().set(&bidders_key, &bidders);

        env.events()
            .publish((symbol_short!("commit"), bidder), rfp_id);
    }

    /// Reveal a previously committed bid with its amount and salt.
    pub fn reveal_bid(env: Env, bidder: Address, rfp_id: u32, bid_amount: i128, salt: BytesN<32>) {
        Self::require_initialized(&env);
        bidder.require_auth();

        let rfp = Self::load_rfp(&env, rfp_id);
        let now = env.ledger().sequence();
        if now <= rfp.commit_deadline {
            panic_with_error!(&env, AuctionError::RevealPhaseNotOpen);
        }
        if now > rfp.reveal_deadline {
            panic_with_error!(&env, AuctionError::RevealPhaseClosed);
        }
        if bid_amount <= 0 || bid_amount > rfp.max_budget {
            panic_with_error!(&env, AuctionError::InvalidParameters);
        }

        let commit_key = DataKey::Commit(rfp_id, bidder.clone());
        let mut record: BidCommit = env
            .storage()
            .persistent()
            .get(&commit_key)
            .unwrap_or_else(|| panic_with_error!(&env, AuctionError::CommitNotFound));
        if record.revealed {
            panic_with_error!(&env, AuctionError::AlreadyRevealed);
        }

        let expected =
            Self::compute_commitment(env.clone(), bidder.clone(), rfp_id, bid_amount, salt);
        if expected != record.commitment {
            panic_with_error!(&env, AuctionError::InvalidCommitment);
        }

        record.revealed = true;
        record.bid_amount = bid_amount;
        env.storage().persistent().set(&commit_key, &record);
        env.events()
            .publish((symbol_short!("reveal"), bidder), (rfp_id, bid_amount));
    }

    /// Finalize the reverse auction after reveal deadline, selecting the lowest revealed bid.
    /// Any unused portion of `max_budget` is immediately refunded to the buyer.
    pub fn finalize_auction(env: Env, rfp_id: u32) {
        Self::require_initialized(&env);
        let mut rfp = Self::load_rfp(&env, rfp_id);
        if rfp.finalized {
            panic_with_error!(&env, AuctionError::AlreadyFinalized);
        }
        if env.ledger().sequence() <= rfp.reveal_deadline {
            panic_with_error!(&env, AuctionError::RevealPhaseNotEnded);
        }

        let bidders: Vec<Address> = env
            .storage()
            .persistent()
            .get(&DataKey::Bidders(rfp_id))
            .unwrap_or_else(|| Vec::new(&env));

        let mut best_bidder: Option<Address> = None;
        let mut best_amount: i128 = 0;

        for bidder in bidders.iter() {
            if let Some(commit) = Self::get_commit(env.clone(), rfp_id, bidder.clone()) {
                if commit.revealed && (best_bidder.is_none() || commit.bid_amount < best_amount) {
                    best_amount = commit.bid_amount;
                    best_bidder = Some(bidder);
                }
            }
        }

        rfp.finalized = true;
        let token = Self::token_client(&env);
        let contract_addr = env.current_contract_address();

        if let Some(ref winner) = best_bidder {
            rfp.winner = Some(winner.clone());
            rfp.winning_bid = best_amount;
            let surplus = rfp
                .max_budget
                .checked_sub(best_amount)
                .unwrap_or_else(|| panic_with_error!(&env, AuctionError::Arithmetic));
            if surplus > 0 {
                token.transfer(&contract_addr, &rfp.buyer, &surplus);
            }
        } else {
            token.transfer(&contract_addr, &rfp.buyer, &rfp.max_budget);
        }

        env.storage().persistent().set(&DataKey::Rfp(rfp_id), &rfp);
        env.events().publish(
            (symbol_short!("finalize"), rfp.buyer.clone()),
            (rfp_id, best_amount),
        );
    }

    /// Release one milestone payout to the winning vendor; returns the winner's
    /// bid bond on the final milestone.
    pub fn release_milestone(env: Env, buyer: Address, rfp_id: u32) {
        Self::require_initialized(&env);
        buyer.require_auth();

        let mut rfp = Self::load_rfp(&env, rfp_id);
        if rfp.buyer != buyer {
            panic_with_error!(&env, AuctionError::Unauthorized);
        }
        if !rfp.finalized {
            panic_with_error!(&env, AuctionError::NotFinalized);
        }
        let winner = rfp
            .winner
            .clone()
            .unwrap_or_else(|| panic_with_error!(&env, AuctionError::NoValidBids));
        if rfp.released_milestones >= rfp.total_milestones {
            panic_with_error!(&env, AuctionError::MilestonesExhausted);
        }

        let next_milestone = rfp
            .released_milestones
            .checked_add(1)
            .unwrap_or_else(|| panic_with_error!(&env, AuctionError::Arithmetic));
        let payout = if next_milestone == rfp.total_milestones {
            rfp.winning_bid
                .checked_sub(rfp.paid_out)
                .unwrap_or_else(|| panic_with_error!(&env, AuctionError::Arithmetic))
        } else {
            rfp.winning_bid / (rfp.total_milestones as i128)
        };

        let token = Self::token_client(&env);
        let contract_addr = env.current_contract_address();
        if payout > 0 {
            token.transfer(&contract_addr, &winner, &payout);
        }

        rfp.released_milestones = next_milestone;
        rfp.paid_out = rfp
            .paid_out
            .checked_add(payout)
            .unwrap_or_else(|| panic_with_error!(&env, AuctionError::Arithmetic));

        if next_milestone == rfp.total_milestones {
            let commit_key = DataKey::Commit(rfp_id, winner.clone());
            if let Some(mut commit) = Self::get_commit(env.clone(), rfp_id, winner.clone()) {
                if !commit.bond_refunded {
                    token.transfer(&contract_addr, &winner, &commit.bond_paid);
                    commit.bond_refunded = true;
                    env.storage().persistent().set(&commit_key, &commit);
                }
            }
        }

        env.storage().persistent().set(&DataKey::Rfp(rfp_id), &rfp);
        env.events().publish(
            (symbol_short!("payout"), winner),
            (rfp_id, next_milestone, payout),
        );
    }

    /// Refund the bid bond to any non-winning bidder after auction finalization.
    pub fn refund_bond(env: Env, bidder: Address, rfp_id: u32) {
        Self::require_initialized(&env);
        bidder.require_auth();

        let rfp = Self::load_rfp(&env, rfp_id);
        if !rfp.finalized {
            panic_with_error!(&env, AuctionError::NotFinalized);
        }
        if rfp.winner.as_ref() == Some(&bidder) {
            panic_with_error!(&env, AuctionError::WinnerCannotRefundBond);
        }

        let commit_key = DataKey::Commit(rfp_id, bidder.clone());
        let mut commit: BidCommit = env
            .storage()
            .persistent()
            .get(&commit_key)
            .unwrap_or_else(|| panic_with_error!(&env, AuctionError::CommitNotFound));
        if commit.bond_refunded {
            panic_with_error!(&env, AuctionError::BondAlreadyRefunded);
        }

        let token = Self::token_client(&env);
        token.transfer(&env.current_contract_address(), &bidder, &commit.bond_paid);
        commit.bond_refunded = true;
        env.storage().persistent().set(&commit_key, &commit);
        env.events().publish(
            (symbol_short!("refund"), bidder),
            (rfp_id, commit.bond_paid),
        );
    }

    /// Return the RFP record, if any.
    pub fn get_rfp(env: Env, rfp_id: u32) -> Option<Rfp> {
        env.storage().persistent().get(&DataKey::Rfp(rfp_id))
    }

    /// Return a bidder's commitment record, if any.
    pub fn get_commit(env: Env, rfp_id: u32, bidder: Address) -> Option<BidCommit> {
        env.storage()
            .persistent()
            .get(&DataKey::Commit(rfp_id, bidder))
    }

    fn require_initialized(env: &Env) {
        if !env.storage().instance().has(&DataKey::Admin) {
            panic_with_error!(env, AuctionError::NotInitialized);
        }
    }

    fn load_rfp(env: &Env, rfp_id: u32) -> Rfp {
        env.storage()
            .persistent()
            .get(&DataKey::Rfp(rfp_id))
            .unwrap_or_else(|| panic_with_error!(env, AuctionError::RfpNotFound))
    }

    fn token_client(env: &Env) -> token::Client<'_> {
        let token_addr: Address = env
            .storage()
            .instance()
            .get(&DataKey::PaymentToken)
            .unwrap_or_else(|| panic_with_error!(env, AuctionError::NotInitialized));
        token::Client::new(env, &token_addr)
    }
}
