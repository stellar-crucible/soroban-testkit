//! Decentralized rent-to-own NFT leasing and collateralized rental contract.
#![no_std]
#![allow(deprecated)]

use soroban_sdk::{
    contract, contracterror, contractimpl, contracttype, panic_with_error, symbol_short, token,
    Address, Env,
};

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum RentalError {
    /// The contract has already been initialized.
    AlreadyInitialized = 1,
    /// The contract has not been initialized.
    NotInitialized = 2,
    /// The caller is not authorized for this operation.
    Unauthorized = 3,
    /// One or more numeric parameters are invalid.
    InvalidParameters = 4,
    /// An active listing already exists for this NFT.
    ListingExists = 5,
    /// No listing exists for this NFT.
    ListingNotFound = 6,
    /// The listing is currently inactive.
    ListingInactive = 7,
    /// The NFT already has an unsettled lease.
    AlreadyLeased = 8,
    /// No lease exists for this NFT.
    LeaseNotFound = 9,
    /// The lease has already expired.
    LeaseExpired = 10,
    /// The lease has not expired yet.
    LeaseNotExpired = 11,
    /// The lease has already been settled.
    LeaseAlreadySettled = 12,
    /// Rent-to-own buyout is not enabled on this lease.
    BuyoutNotAvailable = 13,
    /// An arithmetic operation overflowed.
    Arithmetic = 14,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Listing {
    /// Legal owner offering the NFT for lease.
    pub lessor: Address,
    /// NFT identifier.
    pub nft_id: u32,
    /// Fixed rental fee paid to the lessor.
    pub rent_fee: i128,
    /// Collateral deposit held in escrow until timely return or expiry.
    pub collateral: i128,
    /// Lease duration in ledgers.
    pub duration: u32,
    /// Optional rent-to-own buyout price (0 disables buyout).
    pub buyout_price: i128,
    /// Whether the listing is open for leasing.
    pub active: bool,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Lease {
    /// Legal owner of the leased NFT.
    pub lessor: Address,
    /// Lessee granted temporary usage rights.
    pub lessee: Address,
    /// NFT identifier.
    pub nft_id: u32,
    /// Escrowed rental fee.
    pub rent_fee: i128,
    /// Escrowed collateral deposit.
    pub collateral: i128,
    /// Ledger sequence when the lease started.
    pub start_ledger: u32,
    /// Last ledger sequence on which the lease is active.
    pub expires_at: u32,
    /// Optional rent-to-own buyout price (0 disables buyout).
    pub buyout_price: i128,
    /// Whether the NFT was returned before expiry.
    pub returned: bool,
    /// Whether the lessee exercised rent-to-own buyout.
    pub bought_out: bool,
    /// Whether all escrowed funds have been settled.
    pub settled: bool,
}

#[contracttype]
#[derive(Clone)]
pub enum DataKey {
    /// Contract administrator in instance storage.
    Admin,
    /// Payment token contract address in instance storage.
    PaymentToken,
    /// Current legal owner of an NFT in persistent storage.
    Owner(u32),
    /// Rental listing record in persistent storage.
    Listing(u32),
    /// Active or historical lease record in persistent storage.
    Lease(u32),
}

#[contract]
/// Collateralized NFT leasing and rent-to-own contract.
pub struct NftRental;

#[contractimpl]
impl NftRental {
    /// Configure the contract admin and payment token.
    pub fn initialize(env: Env, admin: Address, payment_token: Address) {
        if env.storage().instance().has(&DataKey::Admin) {
            panic_with_error!(&env, RentalError::AlreadyInitialized);
        }
        admin.require_auth();
        env.storage().instance().set(&DataKey::Admin, &admin);
        env.storage()
            .instance()
            .set(&DataKey::PaymentToken, &payment_token);
    }

    /// Mint an NFT to `to` (admin-only helper for self-contained rental flows).
    pub fn mint_nft(env: Env, admin: Address, to: Address, nft_id: u32) {
        let configured: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .unwrap_or_else(|| panic_with_error!(&env, RentalError::NotInitialized));
        if admin != configured {
            panic_with_error!(&env, RentalError::Unauthorized);
        }
        admin.require_auth();
        let owner_key = DataKey::Owner(nft_id);
        if env.storage().persistent().has(&owner_key) {
            panic_with_error!(&env, RentalError::ListingExists);
        }
        env.storage().persistent().set(&owner_key, &to);
        env.events().publish((symbol_short!("mint"), to), nft_id);
    }

    /// Create a rental listing for an owned NFT.
    pub fn create_listing(
        env: Env,
        lessor: Address,
        nft_id: u32,
        rent_fee: i128,
        collateral: i128,
        duration: u32,
        buyout_price: i128,
    ) {
        Self::require_initialized(&env);
        lessor.require_auth();

        let owner = Self::owner_of(env.clone(), nft_id)
            .unwrap_or_else(|| panic_with_error!(&env, RentalError::Unauthorized));
        if owner != lessor {
            panic_with_error!(&env, RentalError::Unauthorized);
        }
        if rent_fee <= 0 || collateral <= 0 || duration == 0 || buyout_price < 0 {
            panic_with_error!(&env, RentalError::InvalidParameters);
        }
        if let Some(existing) = Self::get_listing(env.clone(), nft_id) {
            if existing.active {
                panic_with_error!(&env, RentalError::ListingExists);
            }
        }
        if let Some(lease) = Self::get_lease(env.clone(), nft_id) {
            if !lease.settled {
                panic_with_error!(&env, RentalError::AlreadyLeased);
            }
        }

        let listing = Listing {
            lessor: lessor.clone(),
            nft_id,
            rent_fee,
            collateral,
            duration,
            buyout_price,
            active: true,
        };
        env.storage()
            .persistent()
            .set(&DataKey::Listing(nft_id), &listing);
        env.events()
            .publish((symbol_short!("list"), lessor), nft_id);
    }

    /// Cancel an open listing when no unsettled lease exists.
    pub fn cancel_listing(env: Env, lessor: Address, nft_id: u32) {
        Self::require_initialized(&env);
        lessor.require_auth();
        let mut listing = Self::get_listing(env.clone(), nft_id)
            .unwrap_or_else(|| panic_with_error!(&env, RentalError::ListingNotFound));
        if listing.lessor != lessor {
            panic_with_error!(&env, RentalError::Unauthorized);
        }
        if let Some(lease) = Self::get_lease(env.clone(), nft_id) {
            if !lease.settled {
                panic_with_error!(&env, RentalError::AlreadyLeased);
            }
        }
        listing.active = false;
        env.storage()
            .persistent()
            .set(&DataKey::Listing(nft_id), &listing);
        env.events()
            .publish((symbol_short!("unlist"), lessor), nft_id);
    }

    /// Start a lease by depositing `rent_fee + collateral` into escrow.
    pub fn lease_nft(env: Env, lessee: Address, nft_id: u32) {
        Self::require_initialized(&env);
        lessee.require_auth();

        let mut listing = Self::get_listing(env.clone(), nft_id)
            .unwrap_or_else(|| panic_with_error!(&env, RentalError::ListingNotFound));
        if !listing.active {
            panic_with_error!(&env, RentalError::ListingInactive);
        }
        if listing.lessor == lessee {
            panic_with_error!(&env, RentalError::Unauthorized);
        }
        if let Some(existing_lease) = Self::get_lease(env.clone(), nft_id) {
            if !existing_lease.settled {
                panic_with_error!(&env, RentalError::AlreadyLeased);
            }
        }

        let total_deposit = listing
            .rent_fee
            .checked_add(listing.collateral)
            .unwrap_or_else(|| panic_with_error!(&env, RentalError::Arithmetic));
        let start_ledger = env.ledger().sequence();
        let expires_at = start_ledger
            .checked_add(listing.duration)
            .unwrap_or_else(|| panic_with_error!(&env, RentalError::Arithmetic));

        let token = Self::token_client(&env);
        token.transfer(&lessee, env.current_contract_address(), &total_deposit);

        listing.active = false;
        env.storage()
            .persistent()
            .set(&DataKey::Listing(nft_id), &listing);

        let lease = Lease {
            lessor: listing.lessor.clone(),
            lessee: lessee.clone(),
            nft_id,
            rent_fee: listing.rent_fee,
            collateral: listing.collateral,
            start_ledger,
            expires_at,
            buyout_price: listing.buyout_price,
            returned: false,
            bought_out: false,
            settled: false,
        };
        env.storage()
            .persistent()
            .set(&DataKey::Lease(nft_id), &lease);
        env.events()
            .publish((symbol_short!("lease"), lessee), (nft_id, expires_at));
    }

    /// Return the NFT before expiry: lessor receives rent, lessee reclaims collateral.
    pub fn return_nft(env: Env, lessee: Address, nft_id: u32) {
        Self::require_initialized(&env);
        lessee.require_auth();

        let mut lease = Self::get_lease(env.clone(), nft_id)
            .unwrap_or_else(|| panic_with_error!(&env, RentalError::LeaseNotFound));
        if lease.settled {
            panic_with_error!(&env, RentalError::LeaseAlreadySettled);
        }
        if lease.lessee != lessee {
            panic_with_error!(&env, RentalError::Unauthorized);
        }
        if env.ledger().sequence() > lease.expires_at {
            panic_with_error!(&env, RentalError::LeaseExpired);
        }

        let token = Self::token_client(&env);
        let contract_addr = env.current_contract_address();
        token.transfer(&contract_addr, &lease.lessor, &lease.rent_fee);
        token.transfer(&contract_addr, &lease.lessee, &lease.collateral);

        lease.returned = true;
        lease.settled = true;
        env.storage()
            .persistent()
            .set(&DataKey::Lease(nft_id), &lease);
        env.events()
            .publish((symbol_short!("return"), lessee), nft_id);
    }

    /// Exercise rent-to-own buyout before expiry: lessee pays buyout_price to lessor,
    /// escrowed rent goes to lessor, collateral returns to lessee, and ownership transfers.
    pub fn exercise_buyout(env: Env, lessee: Address, nft_id: u32) {
        Self::require_initialized(&env);
        lessee.require_auth();

        let mut lease = Self::get_lease(env.clone(), nft_id)
            .unwrap_or_else(|| panic_with_error!(&env, RentalError::LeaseNotFound));
        if lease.settled {
            panic_with_error!(&env, RentalError::LeaseAlreadySettled);
        }
        if lease.lessee != lessee {
            panic_with_error!(&env, RentalError::Unauthorized);
        }
        if env.ledger().sequence() > lease.expires_at {
            panic_with_error!(&env, RentalError::LeaseExpired);
        }
        if lease.buyout_price <= 0 {
            panic_with_error!(&env, RentalError::BuyoutNotAvailable);
        }

        let token = Self::token_client(&env);
        let contract_addr = env.current_contract_address();
        token.transfer(&lessee, &lease.lessor, &lease.buyout_price);
        token.transfer(&contract_addr, &lease.lessor, &lease.rent_fee);
        token.transfer(&contract_addr, &lease.lessee, &lease.collateral);

        env.storage()
            .persistent()
            .set(&DataKey::Owner(nft_id), &lessee);
        lease.bought_out = true;
        lease.settled = true;
        env.storage()
            .persistent()
            .set(&DataKey::Lease(nft_id), &lease);
        env.events()
            .publish((symbol_short!("buyout"), lessee), nft_id);
    }

    /// Reclaim escrowed rent and collateral after lease expiry.
    pub fn reclaim_expired(env: Env, lessor: Address, nft_id: u32) {
        Self::require_initialized(&env);
        lessor.require_auth();

        let mut lease = Self::get_lease(env.clone(), nft_id)
            .unwrap_or_else(|| panic_with_error!(&env, RentalError::LeaseNotFound));
        if lease.settled {
            panic_with_error!(&env, RentalError::LeaseAlreadySettled);
        }
        if lease.lessor != lessor {
            panic_with_error!(&env, RentalError::Unauthorized);
        }
        if env.ledger().sequence() <= lease.expires_at {
            panic_with_error!(&env, RentalError::LeaseNotExpired);
        }

        let total_escrow = lease
            .rent_fee
            .checked_add(lease.collateral)
            .unwrap_or_else(|| panic_with_error!(&env, RentalError::Arithmetic));
        let token = Self::token_client(&env);
        token.transfer(&env.current_contract_address(), &lessor, &total_escrow);

        lease.settled = true;
        env.storage()
            .persistent()
            .set(&DataKey::Lease(nft_id), &lease);
        env.events()
            .publish((symbol_short!("reclaim"), lessor), (nft_id, total_escrow));
    }

    /// Return true iff the NFT has an unsettled lease that has not expired.
    pub fn is_lease_active(env: Env, nft_id: u32) -> bool {
        match Self::get_lease(env.clone(), nft_id) {
            Some(lease) => !lease.settled && env.ledger().sequence() <= lease.expires_at,
            None => false,
        }
    }

    /// Return true iff `user` currently holds usage rights for `nft_id`.
    /// During an active lease, only the lessee holds usage rights; after expiry
    /// or settlement, usage rights automatically revert to the legal owner.
    pub fn has_usage_rights(env: Env, user: Address, nft_id: u32) -> bool {
        if Self::is_lease_active(env.clone(), nft_id) {
            if let Some(lease) = Self::get_lease(env.clone(), nft_id) {
                return lease.lessee == user;
            }
        }
        Self::owner_of(env, nft_id) == Some(user)
    }

    /// Return the current legal owner of `nft_id`.
    pub fn owner_of(env: Env, nft_id: u32) -> Option<Address> {
        env.storage().persistent().get(&DataKey::Owner(nft_id))
    }

    /// Return the listing record for `nft_id`, if any.
    pub fn get_listing(env: Env, nft_id: u32) -> Option<Listing> {
        env.storage().persistent().get(&DataKey::Listing(nft_id))
    }

    /// Return the lease record for `nft_id`, if any.
    pub fn get_lease(env: Env, nft_id: u32) -> Option<Lease> {
        env.storage().persistent().get(&DataKey::Lease(nft_id))
    }

    fn require_initialized(env: &Env) {
        if !env.storage().instance().has(&DataKey::Admin) {
            panic_with_error!(env, RentalError::NotInitialized);
        }
    }

    fn token_client(env: &Env) -> token::Client<'_> {
        let token_addr: Address = env
            .storage()
            .instance()
            .get(&DataKey::PaymentToken)
            .unwrap_or_else(|| panic_with_error!(env, RentalError::NotInitialized));
        token::Client::new(env, &token_addr)
    }
}
