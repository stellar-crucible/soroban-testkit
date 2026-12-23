pub mod event_fuzz;
pub mod types;

#[cfg(feature = "arbitrary")]
pub mod arbitrary;

#[cfg(feature = "proptest")]
pub mod amm_math;
#[cfg(feature = "proptest")]
pub mod auction;
#[cfg(feature = "proptest")]
pub mod authorization;
#[cfg(feature = "proptest")]
pub mod bls12_381;
#[cfg(feature = "proptest")]
pub mod bridge;
#[cfg(feature = "proptest")]
pub mod contract_struct;
#[cfg(feature = "proptest")]
pub mod cost_model;
#[cfg(feature = "proptest")]
pub mod crypto;
#[cfg(feature = "proptest")]
pub mod differential;
#[cfg(feature = "proptest")]
pub mod errors;
#[cfg(feature = "proptest")]
pub mod executables;
#[cfg(feature = "proptest")]
pub mod fee_surge;
#[cfg(feature = "proptest")]
pub mod financial;
#[cfg(feature = "proptest")]
pub mod fixed_point;
#[cfg(feature = "proptest")]
pub mod footprint_gen;
#[cfg(feature = "proptest")]
pub mod governance;
#[cfg(feature = "proptest")]
pub mod insurance;
#[cfg(feature = "proptest")]
pub mod lending;
#[cfg(feature = "proptest")]
pub mod liquid_staking;
#[cfg(feature = "proptest")]
pub mod merkle;
#[cfg(feature = "proptest")]
pub mod migration_gen;
#[cfg(feature = "proptest")]
pub mod multisig;
#[cfg(feature = "proptest")]
pub mod nft;
#[cfg(feature = "proptest")]
pub mod orderbook;
#[cfg(feature = "proptest")]
pub mod payload_fuzz;
#[cfg(feature = "proptest")]
pub mod perpetuals;
pub mod portfolio;
#[cfg(feature = "proptest")]
pub mod prediction_market;
pub mod sep41_allowance;
#[cfg(feature = "proptest")]
pub mod state_machine;
#[cfg(feature = "proptest")]
pub mod storage_tier;
#[cfg(feature = "proptest")]
pub mod strategies;
#[cfg(feature = "proptest")]
pub mod strkey;
#[cfg(feature = "proptest")]
pub mod subscription;
#[cfg(feature = "proptest")]
pub mod symbol;
#[cfg(feature = "proptest")]
pub mod temporal;
#[cfg(feature = "proptest")]
pub mod ttl;
#[cfg(feature = "proptest")]
pub mod tuples;
#[cfg(feature = "proptest")]
pub mod vesting;
#[cfg(feature = "proptest")]
pub mod weighted_fsm;
#[cfg(feature = "proptest")]
pub mod xdr;

#[cfg(feature = "proptest")]
pub use amm_math::{
    asymmetric_pool_reserves, constant_product_out, pool_reserves, sqrt_price_x64,
    swap_hop_sequence, tick_range, PoolReserves, SwapHop, TickRange, MAX_SQRT_RATIO, MAX_TICK,
    MIN_SQRT_RATIO, MIN_TICK,
};
#[cfg(feature = "proptest")]
pub use auction::{
    allocate, batch_bid_book, bid_commitment, clearing_price, dutch_auction_params,
    sealed_bid_commit_reveal, tied_price_bid_book, AuctionRegime, Bid, BidBook, DutchAuctionParams,
    SealedBidCommitReveal,
};
#[cfg(feature = "proptest")]
pub use authorization::{address_with_nonce, authorization_credential, sequential_nonces};
#[cfg(feature = "proptest")]
pub use bls12_381::{
    bls_g1_point_bytes, bls_g2_point_bytes, bls_msm_batch, bls_scalar_bytes, g1_bytes_n,
    g2_bytes_n, malformed_bls_point_bytes, scalar_bytes_n, BlsMsmBatch, MalformedBlsPoint,
    MalformedReason, BLS_G1_COMPRESSED_LEN, BLS_G1_UNCOMPRESSED_LEN, BLS_G2_COMPRESSED_LEN,
    BLS_G2_UNCOMPRESSED_LEN, BLS_SCALAR_MODULUS,
};
#[cfg(feature = "proptest")]
pub use bridge::{
    bridge_packet, invalid_chain_packet, out_of_order_packet_stream, replayed_packet_stream,
    BridgePacket,
};
#[cfg(feature = "proptest")]
pub use cost_model::{
    contract_cost_model, contract_cost_model_with_config, contract_cost_model_with_multipliers,
    ContractCostComponent, ContractCostEntry, ContractCostModel, ContractCostModelConfig,
    CostDimension, BASELINE_COST_ENTRIES,
};
#[cfg(feature = "proptest")]
pub use crypto::{
    ed25519_signature_pair, malleated_signature, secp256k1_signature_pair, Ed25519SignaturePair,
    Secp256k1SignaturePair,
};
#[cfg(feature = "proptest")]
pub use differential::{
    DiffValue, DifferentialFailure, DifferentialHarness, DifferentialReport, Divergence,
    DivergenceKind, ExecutionTrace, IntoTrace,
};
#[cfg(feature = "proptest")]
pub use errors::{
    contract_error_code, error_with_type, host_error, host_error_code_coverage, HostError,
};
#[cfg(feature = "proptest")]
pub use executables::{contract_executable, contract_executable_wasm_hash, deployer_salt};
#[cfg(feature = "proptest")]
#[cfg(feature = "proptest")]
pub use fee_surge::{
    contention_probability_bps, fee_multiplier_bps, fee_regime, inclusion_fee_stroops,
    resource_fee_schedule, transaction_batch_profile, CongestionWave, FeeRegime, LedgerCongestion,
    ResourceFeeSchedule, TransactionBatch, TransactionBatchProfile, CALM_MULTIPLIER_BPS,
    EXTREME_MULTIPLIER_MAX_BPS, EXTREME_MULTIPLIER_MIN_BPS, MAX_FEE_MULTIPLIER_BPS,
    MAX_INCLUSION_FEE_STROOPS, MAX_RESOURCE_FEE_STROOPS, MODERATE_MULTIPLIER_MAX_BPS,
    MODERATE_MULTIPLIER_MIN_BPS,
};
#[cfg(feature = "proptest")]
pub use financial::{
    basis_points, exchange_rate_ratio, extreme_stroop_amount, priced_stroop_amount, split_fee,
    stroop_amount, stroop_boundaries, MAX_BASIS_POINTS, MAX_TOKEN_SUPPLY, STROOPS_PER_UNIT,
};
#[cfg(feature = "proptest")]
pub use fixed_point::{
    compound_interest_params, i128_overflow_edge_pair, ray_rate, u256_bytes, wad_amount, RAY, WAD,
};
#[cfg(feature = "proptest")]
pub use footprint_gen::{
    conflicting_footprint_pair, footprint_spec, ledger_key_spec, oversized_footprint_spec,
    FootprintSpec, KeyTier, LedgerKeySpec,
};
#[cfg(feature = "proptest")]
pub use governance::{
    delegation_graph, is_acyclic, proposal_lifecycle_sequence, quorum_boundary_ballot, quorum_met,
    tally_ballot, voter_weight_distribution, Ballot, BallotOutcome, DelegationEdge,
    DelegationGraph, ProposalEvent, VoterWeight, WeightDistribution,
};
#[cfg(feature = "proptest")]
pub use insurance::{
    claim_wave, cover_policy, settle_claim_wave, underwriter_stake_sequence, Claim, ClaimPayout,
    ClaimRegime, ClaimSettlement, ClaimWave, CoverPolicy, StakeAction, UnderwriterStakeSequence,
    MAX_CLAIMS_PER_WAVE, MAX_STAKE_ACTIONS, MIN_CLAIM_WAVE_POLICIES,
};
#[cfg(feature = "proptest")]
pub use lending::{
    borrow_rate_bps, borrower_position, collateral_value, health_factor_bps, interest_rate_curve,
    lending_regime, liquidation_bonus_bps, price_shock_trajectory, underwater_position,
    BorrowerPosition, InterestRateCurve, LendingRegime, PriceShockTrajectory, ShockPattern,
    HEALTH_FACTOR_SCALE, MAX_LIQUIDATION_BONUS_BPS,
};
#[cfg(feature = "proptest")]
pub use liquid_staking::{
    exchange_rate_shock, lst_action_sequence, lst_test_scenario, shares_for_deposit,
    shocked_underlying, slashed_amount, unbonding_lifecycle, LstAction, LstLedger, UnbondRequest,
    BPS_DENOMINATOR, EXCHANGE_RATE_SCALE, MAX_ACTIONS, MIN_ACTIONS,
};
#[cfg(feature = "proptest")]
pub use merkle::{
    build_merkle_proof, build_merkle_root, merkle_claim_case, tampered_merkle_proof,
    verify_merkle_proof, MerkleClaimCase, MerkleMutation, TamperedMerkleProof, MERKLE_LEAF_COUNTS,
};
#[cfg(feature = "proptest")]
pub use migration_gen::{
    check_transition, invalid_version_transition, v1_storage_population, version_jump_plan,
    InvalidTransitionKind, InvalidVersionTransition, V1StorageRecord, VersionHop, VersionJumpPlan,
    INITIAL_SCHEMA_VERSION, LATEST_SCHEMA_VERSION,
};
#[cfg(feature = "proptest")]
pub use multisig::{multisig_policy, MultisigPolicy, Signer};
#[cfg(feature = "proptest")]
pub use nft::{
    invalid_royalty_recipients, marketplace_listing_sequence, nft_metadata_spec, payout_royalties,
    royalty_recipients, token_id_batch, MarketplaceAction, NftMetadataAttribute, NftMetadataSpec,
    RoyaltyPayment, RoyaltyPayout, RoyaltyRecipient, MAX_METADATA_ATTRIBUTES, MAX_ROYALTY_BPS,
    MAX_ROYALTY_RECIPIENTS,
};
#[cfg(feature = "proptest")]
pub use orderbook::{
    crossing_order_book, crossing_order_book_with_spread, limit_order, match_market_order,
    order_book_event_stream, LimitOrder, OrderBookEvent, OrderBookSnapshot, Side,
};
#[cfg(feature = "proptest")]
pub use payload_fuzz::{
    adversarial_string, bounded_bytes, delimiter_injection_string, domain_label_string, uri_string,
};
#[cfg(feature = "proptest")]
pub use perpetuals::{
    funding_rate_series, mark_index_spread, perp_position, perp_trade_sequence, settle_position,
    MarkIndexSpread, PerpPosition, PerpScenario, PerpTrade, Settlement, MAX_LEVERAGE,
};
pub use portfolio::{
    allocate_value, invalid_weights_bps, multi_asset_price_vector, normalized_weights_bps,
    rebalance_band_config, RebalanceBandConfig, MAX_ASSETS, MAX_REBALANCE_BAND_BPS,
    TOTAL_WEIGHT_BPS,
};
#[cfg(feature = "proptest")]
pub use prediction_market::{
    lmsr_liquidity_params, market_test_scenario, market_trade_sequence, outcome_resolution,
    MarketLedger, MarketTrade, Outcome, ResolutionPayout, TradeType, MAX_MARKET_OUTCOMES,
    MAX_TRADES, MAX_TRADE_SIZE, MIN_MARKET_OUTCOMES,
};
#[cfg(feature = "proptest")]
pub use sep41_allowance::{
    allowance_action_sequence, allowance_grant, boundary_expiring_allowance, AllowanceAction,
    AllowanceGrant, BOUNDARY_AMOUNTS, BOUNDARY_OFFSETS,
};
#[cfg(feature = "proptest")]
pub use state_machine::{prop_state_machine_test, SorobanStateMachine, SorobanStateMachineRunner};
#[cfg(feature = "proptest")]
pub use storage_tier::{
    mixed_tier_allocations, mixed_tier_allocations_with_ttl, mixed_tier_key_pairs, storage_tier,
    storage_tier_with_default_ttl, storage_tier_with_ttl, MixedTierAllocation,
    MixedTierTtlAllocation, StorageTierWithTtl,
};
#[cfg(feature = "proptest")]
pub use strategies::{
    fuzzed_invocation_args, sc_address, sc_address_account, sc_address_collection,
    sc_address_contract, sc_address_muxed,
};
#[cfg(feature = "proptest")]
pub use strkey::{
    account_strkey, contract_strkey, corrupted_strkey, valid_strkey, zero_account_strkey,
    zero_contract_strkey, Strkey, StrkeyError, StrkeyKind,
};
#[cfg(feature = "proptest")]
pub use subscription::{
    billing_plan, subscriber_action_sequence, subscription_timeline, BillingPlan, SubscriberAction,
};
#[cfg(feature = "proptest")]
pub use symbol::{
    invalid_symbol_strategy, soroban_identifier_symbol, soroban_symbol, sorobans_symbol_strategy,
};
#[cfg(feature = "proptest")]
pub use temporal::{
    ledger_sequence_interval, realistic_ledger_window, soroban_duration, soroban_timepoint,
    LedgerWindow, MAX_LEDGER_SEQUENCE, MAX_LEDGER_TIMESTAMP, MAX_LEDGER_WINDOW_LEDGERS,
    MIN_LEDGER_TIMESTAMP, SECONDS_PER_LEDGER,
};
#[cfg(feature = "proptest")]
pub use ttl::{
    entry_ttl, expired_ttl, ttl_extension_delta, ttl_extension_delta_up_to, EntryTtl,
    MAINNET_MAX_ENTRY_TTL,
};
#[cfg(feature = "proptest")]
pub use tuples::{
    byte_array, byte_array_32, byte_array_64, soroban_tuple_2, soroban_tuple_3, ByteArrayStrategy,
};
pub use types::{AddressBytes, AddressType};
#[cfg(feature = "proptest")]
pub use vesting::{
    claim_timestamp_sequence, claimable_amount, revocation_breakdown, revocation_scenario,
    vested_amount, vesting_schedule, RevocationScenario, VestingSchedule,
};
#[cfg(feature = "proptest")]
pub use weighted_fsm::{
    TransitionCoverage, WeightedFsmReport, WeightedFsmRunner, WeightedRng, WeightedTransitionTable,
};
#[cfg(feature = "proptest")]
pub use xdr::{
    xdr_bytes, xdr_map, xdr_string, xdr_symbol, xdr_val, xdr_value, xdr_vec, XdrBounds, XdrValue,
};
