//! Property-test strategies for liquid staking exchange rates, slashing
//! events and unbonding queues.
//!
//! Generated sequences mix `Stake`, `AccrueRewards`, `Slash`, `RequestUnbond`,
//! `AdvanceEpoch` and `ClaimUnbond` actions. They cover first-depositor dust
//! deposits, share-inflation preconditions, post-slash withdrawal queues and
//! epoch-correlated unbonding lifecycles, and shrink failing sequences to a
//! minimal three-step counterexample.
//!
//! [`LstLedger`] tracks active shares, vault underlying and queued unbonding
//! requests. Its accounting invariant is
//! `total_assets == vault_underlying + pending_unbond_underlying`: staking and
//! rewards add backing, slashing removes it, unbond requests move it from the
//! vault into the queue, and claims pay out exactly the locked amount.
//!
//! ```rust
//! use proptest::prelude::*;
//! use soroban_testkit_generators::liquid_staking::{
//!     exchange_rate_shock, lst_action_sequence, LstAction, LstLedger,
//! };
//!
//! let _ = lst_action_sequence(5);
//! let _ = exchange_rate_shock();
//!
//! let mut ledger = LstLedger::new();
//! let shares = ledger.stake(1_000);
//! assert_eq!(shares, 1_000);
//! assert!(ledger.slash(1_000) > 0);
//! ```

use proptest::prelude::*;

use crate::types::TOKEN_AMOUNT_MAX;

/// Smallest number of actions in a generated sequence.
pub const MIN_ACTIONS: usize = 3;

/// Largest number of actions in a generated sequence.
pub const MAX_ACTIONS: usize = 8;

/// Fixed-point scale for exchange rates (`1_000_000 == 1.0`).
pub const EXCHANGE_RATE_SCALE: i128 = 1_000_000;

/// Basis-point denominator used by slashing.
pub const BPS_DENOMINATOR: u32 = 10_000;

/// One action in a generated liquid-staking sequence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LstAction {
    /// Stake underlying and mint shares at the current exchange rate.
    Stake {
        /// Underlying deposited. Must be positive to mint shares.
        amount: i128,
    },
    /// Accrue rewards to the vault, raising the exchange rate.
    AccrueRewards {
        /// Underlying reward added. Ignored when there are no active shares.
        reward: i128,
    },
    /// Slash active vault underlying by `slash_bps` basis points.
    Slash {
        /// Slash amount in basis points, from 0 to [`BPS_DENOMINATOR`].
        slash_bps: u32,
    },
    /// Request unbonding by burning `shares` into the withdrawal queue.
    RequestUnbond {
        /// Active shares to burn.
        shares: i128,
        /// Epochs until the request becomes claimable. At least one.
        cooldown_epochs: u32,
    },
    /// Advance the protocol epoch.
    AdvanceEpoch {
        /// Epochs to advance. At least one.
        epochs: u32,
    },
    /// Claim a matured unbonding request from the queue.
    ClaimUnbond {
        /// Index into [`LstLedger::unbond_queue`].
        request_index: usize,
    },
}

/// A queued unbonding request locked at the exchange rate when it was made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UnbondRequest {
    /// Active shares burned when the request was created.
    pub shares: i128,
    /// Underlying moved out of the vault and reserved for this request.
    pub locked_underlying: i128,
    /// First epoch at which [`LstLedger::claim_unbond`] can pay this request.
    pub unlock_epoch: u32,
    /// Whether the request has already been paid.
    pub claimed: bool,
}

/// Liquid-staking ledger with active shares, vault assets and an unbond queue.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LstLedger {
    /// Outstanding active liquid-staking shares.
    pub total_shares: i128,
    /// Underlying assets backing active shares.
    pub vault_underlying: i128,
    /// Current protocol epoch.
    pub epoch: u32,
    /// Unbonding requests, including already-claimed history entries.
    pub unbond_queue: Vec<UnbondRequest>,
}

impl Default for LstLedger {
    fn default() -> Self {
        Self::new()
    }
}

impl LstLedger {
    /// Creates an empty ledger at epoch zero.
    pub fn new() -> Self {
        Self {
            total_shares: 0,
            vault_underlying: 0,
            epoch: 0,
            unbond_queue: Vec::new(),
        }
    }

    /// Underlying reserved by unclaimed unbonding requests.
    pub fn pending_underlying(&self) -> i128 {
        self.unbond_queue
            .iter()
            .filter(|request| !request.claimed)
            .map(|request| request.locked_underlying)
            .sum()
    }

    /// All underlying accounted for by the ledger: active vault assets plus
    /// unclaimed unbonding requests.
    pub fn total_assets(&self) -> i128 {
        self.vault_underlying
            .saturating_add(self.pending_underlying())
    }

    /// Exchange rate scaled by [`EXCHANGE_RATE_SCALE`].
    ///
    /// Returns `1.0` when no shares exist and `0` when shares exist but the
    /// vault has been fully slashed.
    pub fn exchange_rate_scaled(&self) -> i128 {
        if self.total_shares == 0 {
            return EXCHANGE_RATE_SCALE;
        }
        if self.vault_underlying <= 0 {
            return 0;
        }
        self.vault_underlying.saturating_mul(EXCHANGE_RATE_SCALE) / self.total_shares
    }

    /// Mints shares for a deposit of `amount` underlying.
    ///
    /// The first depositor receives one share per unit of underlying. Later
    /// deposits round down; a deposit that would round to zero shares is
    /// rejected (returning `0`) so dust depositors cannot lose funds to a
    /// share-inflation donation.
    pub fn stake(&mut self, amount: i128) -> i128 {
        if amount <= 0 {
            return 0;
        }
        let shares = shares_for_deposit(amount, self.total_shares, self.vault_underlying);
        if shares == 0 {
            return 0;
        }
        self.vault_underlying = self.vault_underlying.saturating_add(amount);
        self.total_shares = self.total_shares.saturating_add(shares);
        shares
    }

    /// Adds rewards to the vault without minting shares.
    ///
    /// Rewards are ignored while there are no active shares. Returns the
    /// amount accepted.
    pub fn accrue_rewards(&mut self, reward: i128) -> i128 {
        if reward <= 0 || self.total_shares == 0 {
            return 0;
        }
        self.vault_underlying = self.vault_underlying.saturating_add(reward);
        reward
    }

    /// Slashes active vault underlying by `slash_bps` basis points.
    ///
    /// Shares are unchanged; already-queued unbonding requests keep their
    /// locked underlying. Returns the amount slashed.
    pub fn slash(&mut self, slash_bps: u32) -> i128 {
        if self.vault_underlying <= 0 || self.total_shares == 0 {
            return 0;
        }
        let slashed = slashed_amount(self.vault_underlying, slash_bps);
        self.vault_underlying -= slashed;
        slashed
    }

    /// Moves `shares` from active supply into a new unbonding request.
    ///
    /// Returns the new request index, or `None` when the request is invalid
    /// (non-positive shares, more shares than exist, or a zero payout due to
    /// rounding). The locked amount uses the current exchange rate, so
    /// requests made after a slash lock fewer underlying tokens.
    pub fn request_unbond(&mut self, shares: i128, cooldown_epochs: u32) -> Option<usize> {
        if shares <= 0 || shares > self.total_shares || self.vault_underlying <= 0 {
            return None;
        }
        let locked_underlying = shares.saturating_mul(self.vault_underlying) / self.total_shares;
        if locked_underlying <= 0 {
            return None;
        }
        self.total_shares -= shares;
        self.vault_underlying -= locked_underlying;
        let unlock_epoch = self.epoch.saturating_add(cooldown_epochs.max(1));
        self.unbond_queue.push(UnbondRequest {
            shares,
            locked_underlying,
            unlock_epoch,
            claimed: false,
        });
        Some(self.unbond_queue.len() - 1)
    }

    /// Advances the epoch by at least one, returning the new epoch.
    pub fn advance_epoch(&mut self, epochs: u32) -> u32 {
        self.epoch = self.epoch.saturating_add(epochs.max(1));
        self.epoch
    }

    /// Claims a matured unbonding request, returning the paid underlying or
    /// `0` when the request does not exist, is immature or was already claimed.
    pub fn claim_unbond(&mut self, request_index: usize) -> i128 {
        let epoch = self.epoch;
        let Some(request) = self.unbond_queue.get_mut(request_index) else {
            return 0;
        };
        if request.claimed || epoch < request.unlock_epoch {
            return 0;
        }
        request.claimed = true;
        request.locked_underlying
    }

    /// Applies one action, discarding its return value.
    pub fn apply(&mut self, action: &LstAction) {
        match *action {
            LstAction::Stake { amount } => {
                let _ = self.stake(amount);
            }
            LstAction::AccrueRewards { reward } => {
                let _ = self.accrue_rewards(reward);
            }
            LstAction::Slash { slash_bps } => {
                let _ = self.slash(slash_bps);
            }
            LstAction::RequestUnbond {
                shares,
                cooldown_epochs,
            } => {
                let _ = self.request_unbond(shares, cooldown_epochs);
            }
            LstAction::AdvanceEpoch { epochs } => {
                let _ = self.advance_epoch(epochs);
            }
            LstAction::ClaimUnbond { request_index } => {
                let _ = self.claim_unbond(request_index);
            }
        }
    }
}

/// Shares minted for a deposit of `amount` at the current ratio, rounded down.
///
/// Returns `amount` for the first depositor (or when the vault has no
/// underlying). Exposed so tests can assert share-inflation preconditions:
/// when `total_shares` is tiny and `total_underlying` has been inflated by a
/// donation, a normal deposit rounds to zero shares.
pub fn shares_for_deposit(amount: i128, total_shares: i128, total_underlying: i128) -> i128 {
    if amount <= 0 {
        return 0;
    }
    if total_shares <= 0 || total_underlying <= 0 {
        return amount;
    }
    amount.saturating_mul(total_shares) / total_underlying
}

/// Amount removed by slashing `underlying` at `slash_bps` basis points,
/// rounded down toward the vault.
pub fn slashed_amount(underlying: i128, slash_bps: u32) -> i128 {
    if underlying <= 0 {
        return 0;
    }
    let bps = slash_bps.min(BPS_DENOMINATOR);
    underlying.saturating_mul(i128::from(bps)) / i128::from(BPS_DENOMINATOR)
}

/// Applies an exchange-rate shock fraction `numerator / denominator` to
/// `underlying`, clamping the result at zero.
///
/// # Panics
///
/// Panics if `denominator` is not positive.
pub fn shocked_underlying(underlying: i128, numerator: i128, denominator: i128) -> i128 {
    assert!(denominator > 0, "shock denominator must be positive");
    if underlying <= 0 {
        return 0;
    }
    let delta = underlying.saturating_mul(numerator) / denominator;
    underlying.saturating_add(delta).max(0)
}

fn stake_amount() -> impl Strategy<Value = i128> {
    prop_oneof![
        1 => Just(1i128),
        2 => 1i128..=10i128,
        3 => 1i128..=1_000_000i128,
        1 => Just(TOKEN_AMOUNT_MAX),
    ]
}

fn unbond_shares() -> impl Strategy<Value = i128> {
    prop_oneof![
        1 => Just(1i128),
        2 => 1i128..=100i128,
        3 => 1i128..=1_000_000i128,
        1 => Just(TOKEN_AMOUNT_MAX),
    ]
}

fn reward_amount() -> impl Strategy<Value = i128> {
    prop_oneof![
        1 => Just(0i128),
        2 => 1i128..=1_000i128,
        3 => 1i128..=1_000_000_000i128,
        1 => Just(TOKEN_AMOUNT_MAX),
    ]
}

fn slash_bps() -> impl Strategy<Value = u32> {
    prop_oneof![
        1 => Just(0u32),
        1 => Just(BPS_DENOMINATOR),
        1 => Just(1u32),
        2 => proptest::sample::select(vec![1u32, 10, 100, 1_000, 5_000, BPS_DENOMINATOR]),
        2 => 0u32..=BPS_DENOMINATOR,
    ]
}

/// Generates exchange-rate shock parameters `(numerator, denominator, affected)`.
///
/// `numerator` can be negative, zero or positive, `denominator` is always
/// positive and `affected` is a non-negative amount of underlying. The
/// strategy shrinks toward `(0, 1, 0)`, the minimal no-op shock.
pub fn exchange_rate_shock() -> impl Strategy<Value = (i128, i128, i128)> {
    let numerators = vec![
        0i128, 1, -1, 10, -10, 100, -100, 1_000, -1_000, 10_000, -10_000,
    ];
    let denominators = vec![1i128, 10, 100, 1_000, 10_000, 1_000_000];
    let affected = prop_oneof![
        1 => Just(0i128),
        2 => 0i128..=10i128,
        2 => 0i128..=1_000_000_000i128,
        1 => Just(TOKEN_AMOUNT_MAX),
    ];
    (
        proptest::sample::select(numerators),
        proptest::sample::select(denominators),
        affected,
    )
}

/// Generates an action sequence of `len` steps, clamped to
/// [`MIN_ACTIONS`]..=[`MAX_ACTIONS`].
///
/// Sequences cover all six liquid-staking actions, including first-depositor
/// dust stakes, reward accruals, slashes, post-slash unbond requests and epoch
/// advances. Shrinking reduces a failing sequence to exactly
/// [`MIN_ACTIONS`] steps.
pub fn lst_action_sequence(len: usize) -> impl Strategy<Value = Vec<LstAction>> {
    let max_len = len.clamp(MIN_ACTIONS, MAX_ACTIONS);
    let action = prop_oneof![
        4 => stake_amount().prop_map(|amount| LstAction::Stake { amount }),
        2 => reward_amount().prop_map(|reward| LstAction::AccrueRewards { reward }),
        2 => slash_bps().prop_map(|slash_bps| LstAction::Slash { slash_bps }),
        3 => (unbond_shares(), 1u32..=3u32).prop_map(|(shares, cooldown_epochs)| {
            LstAction::RequestUnbond {
                shares,
                cooldown_epochs,
            }
        }),
        3 => (1u32..=3u32).prop_map(|epochs| LstAction::AdvanceEpoch { epochs }),
        2 => (0usize..=3usize).prop_map(|request_index| LstAction::ClaimUnbond {
            request_index,
        }),
    ];
    proptest::collection::vec(action, MIN_ACTIONS..=max_len)
}

/// Generates a complete liquid-staking test scenario.
pub fn lst_test_scenario(len: usize) -> impl Strategy<Value = Vec<LstAction>> {
    lst_action_sequence(len)
}

/// Generates a valid stake -> request unbond -> epoch advance -> claim
/// lifecycle with correlated cooldown and epoch advance steps.
pub fn unbonding_lifecycle() -> impl Strategy<Value = Vec<LstAction>> {
    (stake_amount(), 1u32..=3u32, 0u32..=2u32).prop_map(
        |(amount, cooldown_epochs, extra_epochs)| {
            let shares = (amount / 2).max(1);
            vec![
                LstAction::Stake { amount },
                LstAction::RequestUnbond {
                    shares,
                    cooldown_epochs,
                },
                LstAction::AdvanceEpoch {
                    epochs: cooldown_epochs + extra_epochs,
                },
                LstAction::ClaimUnbond { request_index: 0 },
            ]
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::strategy::ValueTree as _;
    use proptest::test_runner::{TestError, TestRunner};

    #[test]
    fn slash_reduces_underlying_by_basis_points_and_keeps_shares() {
        let mut ledger = LstLedger::new();
        assert_eq!(ledger.stake(1_000_000), 1_000_000);
        let rate_before = ledger.exchange_rate_scaled();

        let slashed = ledger.slash(2_000);
        assert_eq!(slashed, 200_000);
        assert_eq!(ledger.vault_underlying, 800_000);
        assert_eq!(ledger.total_shares, 1_000_000);
        assert_eq!(ledger.total_assets(), 800_000);
        assert!(ledger.exchange_rate_scaled() < rate_before);
        assert_eq!(slashed_amount(1_000_000, 2_000), 200_000);
        assert_eq!(slashed_amount(1, 5_000), 0);
        assert_eq!(slashed_amount(1, BPS_DENOMINATOR), 1);
    }

    #[test]
    fn post_slash_unbonding_queue_uses_reduced_exchange_rate() {
        let mut ledger = LstLedger::new();
        assert_eq!(ledger.stake(1_000_000), 1_000_000);
        assert_eq!(ledger.slash(2_000), 200_000);

        let index = ledger
            .request_unbond(250_000, 2)
            .expect("valid unbond request");
        let request = ledger.unbond_queue[index];
        assert_eq!(request.shares, 250_000);
        assert_eq!(request.locked_underlying, 200_000);
        assert_eq!(request.unlock_epoch, 2);
        assert!(!request.claimed);
        assert_eq!(ledger.vault_underlying, 600_000);
        assert_eq!(ledger.total_shares, 750_000);
        assert_eq!(ledger.total_assets(), 800_000);
        assert_eq!(ledger.pending_underlying(), 200_000);

        assert_eq!(ledger.claim_unbond(index), 0);
        assert_eq!(ledger.advance_epoch(2), 2);
        assert_eq!(ledger.claim_unbond(index), 200_000);
        assert_eq!(ledger.claim_unbond(index), 0);
        assert!(ledger.unbond_queue[index].claimed);
        assert_eq!(ledger.pending_underlying(), 0);
        assert_eq!(ledger.total_assets(), 600_000);
    }

    #[test]
    fn pre_slash_queue_is_locked_while_post_slash_requests_shrink() {
        let mut ledger = LstLedger::new();
        assert_eq!(ledger.stake(1_000_000), 1_000_000);
        let earlier = ledger.request_unbond(100_000, 1).unwrap();
        let locked_before_slash = ledger.unbond_queue[earlier].locked_underlying;
        assert_eq!(locked_before_slash, 100_000);

        let slashed = ledger.slash(5_000);
        assert_eq!(slashed, 450_000);
        assert_eq!(ledger.total_assets(), 550_000);
        assert_eq!(ledger.unbond_queue[earlier].locked_underlying, 100_000);

        let later = ledger.request_unbond(100_000, 1).unwrap();
        assert_eq!(ledger.unbond_queue[later].locked_underlying, 50_000);
        assert_eq!(ledger.pending_underlying(), 150_000);
        assert_eq!(ledger.total_assets(), 550_000);
    }

    #[test]
    fn first_depositor_small_share_and_share_inflation_preconditions() {
        let mut ledger = LstLedger::new();
        assert_eq!(ledger.stake(1), 1);
        assert_eq!(ledger.total_shares, 1);
        assert_eq!(ledger.exchange_rate_scaled(), EXCHANGE_RATE_SCALE);

        assert_eq!(ledger.accrue_rewards(1_000_000), 1_000_000);
        assert_eq!(ledger.total_shares, 1);
        assert_eq!(ledger.vault_underlying, 1_000_001);
        assert!(ledger.exchange_rate_scaled() > EXCHANGE_RATE_SCALE);

        assert_eq!(shares_for_deposit(100_000, 1, 1_000_001), 0);
        let assets_before = ledger.total_assets();
        assert_eq!(ledger.stake(100_000), 0);
        assert_eq!(ledger.total_shares, 1);
        assert_eq!(ledger.total_assets(), assets_before);

        assert_eq!(ledger.stake(1_000_002), 1);
        assert_eq!(ledger.total_shares, 2);
        assert_eq!(ledger.vault_underlying, 2_000_003);
    }

    #[test]
    fn generated_unbonding_lifecycles_claim_after_correlated_epochs() {
        let mut runner = TestRunner::deterministic();
        for _ in 0..32 {
            let actions = unbonding_lifecycle()
                .new_tree(&mut runner)
                .unwrap()
                .current();
            assert_eq!(actions.len(), 4);
            assert!(matches!(actions[0], LstAction::Stake { .. }));
            assert!(matches!(actions[1], LstAction::RequestUnbond { .. }));
            assert!(matches!(actions[2], LstAction::AdvanceEpoch { .. }));
            assert!(matches!(
                actions[3],
                LstAction::ClaimUnbond { request_index: 0 }
            ));

            let stake_amount = match actions[0] {
                LstAction::Stake { amount } => amount,
                _ => unreachable!(),
            };
            let mut ledger = LstLedger::new();
            let mut claimed = 0;
            for action in &actions {
                if let LstAction::ClaimUnbond { request_index } = *action {
                    claimed += ledger.claim_unbond(request_index);
                } else {
                    ledger.apply(action);
                }
            }
            assert!(claimed > 0);
            assert!(ledger.unbond_queue[0].claimed);
            assert_eq!(claimed + ledger.total_assets(), stake_amount);
        }
    }

    #[test]
    fn action_sequences_reach_every_action_and_boundary() {
        let mut runner = TestRunner::deterministic();
        let mut saw_stake = false;
        let mut saw_rewards = false;
        let mut saw_slash = false;
        let mut saw_request = false;
        let mut saw_advance = false;
        let mut saw_claim = false;
        let mut saw_zero_slash = false;
        let mut saw_full_slash = false;

        for _ in 0..128 {
            let actions = lst_action_sequence(MAX_ACTIONS)
                .new_tree(&mut runner)
                .unwrap()
                .current();
            assert!(actions.len() >= MIN_ACTIONS);
            assert!(actions.len() <= MAX_ACTIONS);
            for action in actions {
                match action {
                    LstAction::Stake { amount } => {
                        assert!(amount > 0);
                        saw_stake = true;
                    }
                    LstAction::AccrueRewards { reward } => {
                        assert!(reward >= 0);
                        saw_rewards = true;
                    }
                    LstAction::Slash { slash_bps } => {
                        assert!(slash_bps <= BPS_DENOMINATOR);
                        saw_slash = true;
                        saw_zero_slash |= slash_bps == 0;
                        saw_full_slash |= slash_bps == BPS_DENOMINATOR;
                    }
                    LstAction::RequestUnbond {
                        shares,
                        cooldown_epochs,
                    } => {
                        assert!(shares > 0);
                        assert!(cooldown_epochs >= 1);
                        saw_request = true;
                    }
                    LstAction::AdvanceEpoch { epochs } => {
                        assert!(epochs >= 1);
                        saw_advance = true;
                    }
                    LstAction::ClaimUnbond { request_index } => {
                        assert!(request_index <= 3);
                        saw_claim = true;
                    }
                }
            }
        }
        assert!(saw_stake && saw_rewards && saw_slash);
        assert!(saw_request && saw_advance && saw_claim);
        assert!(saw_zero_slash && saw_full_slash);

        let short = lst_action_sequence(0)
            .new_tree(&mut runner)
            .unwrap()
            .current();
        assert_eq!(short.len(), MIN_ACTIONS);
    }

    #[test]
    fn failing_action_sequence_shrinks_to_three_steps() {
        let config = ProptestConfig {
            failure_persistence: None,
            max_shrink_iters: 4_096,
            ..ProptestConfig::with_cases(16)
        };
        let mut runner = TestRunner::new(config);
        let outcome = runner.run(&lst_action_sequence(MAX_ACTIONS), |_| {
            Err::<(), _>(TestCaseError::fail("always fails for shrinking"))
        });
        match outcome {
            Err(TestError::Fail(_, actions)) => assert_eq!(actions.len(), MIN_ACTIONS),
            other => panic!("expected a shrunk counterexample, got {other:?}"),
        }
    }

    proptest! {
        #[test]
        fn action_sequences_conserve_underlying_backing(
            actions in lst_action_sequence(MAX_ACTIONS),
        ) {
            prop_assert!((MIN_ACTIONS..=MAX_ACTIONS).contains(&actions.len()));
            let mut ledger = LstLedger::new();
            for action in &actions {
                let before_assets = ledger.total_assets();
                let before_vault = ledger.vault_underlying;
                let before_shares = ledger.total_shares;
                let before_epoch = ledger.epoch;
                match *action {
                    LstAction::Stake { amount } => {
                        let minted = ledger.stake(amount);
                        prop_assert!(minted >= 0);
                        if minted > 0 {
                            prop_assert_eq!(ledger.total_assets() - before_assets, amount);
                            prop_assert!(ledger.total_shares >= before_shares);
                        } else {
                            prop_assert_eq!(ledger.total_assets(), before_assets);
                            prop_assert_eq!(ledger.total_shares, before_shares);
                        }
                    }
                    LstAction::AccrueRewards { reward } => {
                        let accepted = ledger.accrue_rewards(reward);
                        prop_assert!(accepted == 0 || accepted == reward);
                        prop_assert_eq!(ledger.total_assets() - before_assets, accepted);
                    }
                    LstAction::Slash { slash_bps } => {
                        let slashed = ledger.slash(slash_bps);
                        prop_assert!(slashed >= 0);
                        prop_assert!(slashed <= before_vault);
                        prop_assert_eq!(before_assets - ledger.total_assets(), slashed);
                        prop_assert_eq!(ledger.total_shares, before_shares);
                    }
                    LstAction::RequestUnbond {
                        shares,
                        cooldown_epochs,
                    } => {
                        let request = ledger.request_unbond(shares, cooldown_epochs);
                        prop_assert_eq!(ledger.total_assets(), before_assets);
                        if let Some(index) = request {
                            let queued = ledger.unbond_queue[index];
                            prop_assert_eq!(queued.shares, shares);
                            prop_assert_eq!(
                                queued.unlock_epoch,
                                before_epoch.saturating_add(cooldown_epochs.max(1))
                            );
                            prop_assert!(queued.locked_underlying > 0);
                            prop_assert!(!queued.claimed);
                            prop_assert_eq!(ledger.total_shares, before_shares - shares);
                        } else {
                            prop_assert_eq!(ledger.total_shares, before_shares);
                        }
                    }
                    LstAction::AdvanceEpoch { epochs } => {
                        let new_epoch = ledger.advance_epoch(epochs);
                        prop_assert!(new_epoch >= before_epoch);
                        prop_assert_eq!(ledger.total_assets(), before_assets);
                    }
                    LstAction::ClaimUnbond { request_index } => {
                        let paid = ledger.claim_unbond(request_index);
                        prop_assert!(paid >= 0);
                        prop_assert!(paid <= before_assets);
                        prop_assert_eq!(before_assets - ledger.total_assets(), paid);
                    }
                }
                prop_assert!(ledger.vault_underlying >= 0);
                prop_assert!(ledger.total_shares >= 0);
                prop_assert_eq!(
                    ledger.total_assets(),
                    ledger.vault_underlying + ledger.pending_underlying()
                );
            }
        }

        #[test]
        fn slash_math_matches_basis_points_and_preserves_shares(
            underlying in 1i128..=TOKEN_AMOUNT_MAX,
            slash_bps in 0u32..=BPS_DENOMINATOR,
        ) {
            let mut ledger = LstLedger::new();
            let shares = ledger.stake(underlying);
            prop_assert_eq!(shares, underlying);
            let slashed = ledger.slash(slash_bps);
            let expected = underlying * i128::from(slash_bps) / i128::from(BPS_DENOMINATOR);
            prop_assert_eq!(slashed, expected);
            prop_assert_eq!(slashed, slashed_amount(underlying, slash_bps));
            prop_assert!(slashed <= underlying);
            prop_assert_eq!(ledger.vault_underlying, underlying - slashed);
            prop_assert_eq!(ledger.total_shares, shares);
            prop_assert_eq!(ledger.total_assets(), underlying - slashed);
        }

        #[test]
        fn exchange_rate_shocks_stay_non_negative(
            (numerator, denominator, affected) in exchange_rate_shock(),
        ) {
            prop_assert!(denominator > 0);
            prop_assert!(affected >= 0);
            let underlying = 1_000_000i128;
            let shocked = shocked_underlying(underlying, numerator, denominator);
            prop_assert!(shocked >= 0);
            if numerator == 0 {
                prop_assert_eq!(shocked, underlying);
            }
            if numerator > 0 {
                prop_assert!(shocked >= underlying);
            }
            if numerator < 0 {
                prop_assert!(shocked <= underlying);
            }
        }
    }
}
