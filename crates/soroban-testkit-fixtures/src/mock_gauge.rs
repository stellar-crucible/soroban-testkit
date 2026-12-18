//! Mock liquidity-mining reward distributor and gauge-weight fixture.
//!
//! [`MockGaugeFixture`] wraps a [`MockGauge`] contract that tracks
//! reward-per-second streams for multiple reward tokens, gauge-weight shifts,
//! multi-staker proportional accrual, zero-staker idle periods, late-funded
//! top-ups, reward depletion, and conservation snapshots.

use soroban_sdk::testutils::{Address as _, Ledger as _};
use soroban_sdk::{
    contract, contracterror, contractimpl, symbol_short, Address, Env, Map, Symbol, Vec,
};

const ADMIN: Symbol = symbol_short!("admin");
const TOKENS: Symbol = symbol_short!("tokens");
const FUNDED: Symbol = symbol_short!("funded");
const CLAIMED: Symbol = symbol_short!("claimed");
const REMAINING: Symbol = symbol_short!("remaining");
const RATE: Symbol = symbol_short!("rate");
const ACC: Symbol = symbol_short!("acc");
const LAST: Symbol = symbol_short!("last");
const DEBT: Symbol = symbol_short!("debt");
const STAKE: Symbol = symbol_short!("stake");
const TOTAL_STAKED: Symbol = symbol_short!("total");
const WEIGHT_BPS: Symbol = symbol_short!("weight");

const SCALE: i128 = 1_000_000_000_000_000_000;

/// Errors returned by [`MockGauge`].
#[contracterror]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum GaugeError {
    AlreadyExists = 1,
    UnknownToken = 2,
    InsufficientStake = 3,
    Unauthorized = 4,
}

fn map_i128(env: &Env, key: &Symbol) -> Map<Address, i128> {
    env.storage()
        .instance()
        .get(key)
        .unwrap_or_else(|| Map::new(env))
}

fn get_i128(env: &Env, key: &Symbol, token: &Address) -> i128 {
    map_i128(env, key).get(token.clone()).unwrap_or(0)
}

fn set_i128(env: &Env, key: &Symbol, token: &Address, value: i128) {
    let mut map = map_i128(env, key);
    map.set(token.clone(), value);
    env.storage().instance().set(key, &map);
}

fn tokens(env: &Env) -> Vec<Address> {
    env.storage()
        .instance()
        .get(&TOKENS)
        .unwrap_or_else(|| Vec::new(env))
}

fn stakes(env: &Env) -> Map<Address, i128> {
    env.storage()
        .instance()
        .get(&STAKE)
        .unwrap_or_else(|| Map::new(env))
}

fn debts(env: &Env) -> Map<(Address, Address), i128> {
    env.storage()
        .instance()
        .get(&DEBT)
        .unwrap_or_else(|| Map::new(env))
}

fn last_updates(env: &Env) -> Map<Address, u64> {
    env.storage()
        .instance()
        .get(&LAST)
        .unwrap_or_else(|| Map::new(env))
}

#[contract]
pub struct MockGauge;

#[contractimpl]
impl MockGauge {
    pub fn initialize(env: Env, admin: Address) {
        env.storage().instance().set(&ADMIN, &admin);
        env.storage()
            .instance()
            .set(&TOKENS, &Vec::<Address>::new(&env));
        env.storage().instance().set(&TOTAL_STAKED, &0i128);
        env.storage().instance().set(&WEIGHT_BPS, &10_000u32);
    }

    pub fn add_reward_token(env: Env, token: Address) -> Result<(), GaugeError> {
        let admin: Address = env.storage().instance().get(&ADMIN).unwrap();
        admin.require_auth();
        let mut list = tokens(&env);
        if list.contains(&token) {
            return Err(GaugeError::AlreadyExists);
        }
        list.push_back(token.clone());
        env.storage().instance().set(&TOKENS, &list);
        set_i128(&env, &FUNDED, &token, 0);
        set_i128(&env, &CLAIMED, &token, 0);
        set_i128(&env, &REMAINING, &token, 0);
        set_i128(&env, &RATE, &token, 0);
        set_i128(&env, &ACC, &token, 0);
        let mut last = last_updates(&env);
        last.set(token, env.ledger().timestamp());
        env.storage().instance().set(&LAST, &last);
        Ok(())
    }

    fn update(env: &Env, token: &Address) {
        let now = env.ledger().timestamp();
        let mut last_map = last_updates(env);
        let last = last_map.get(token.clone()).unwrap_or(now);
        if now <= last {
            return;
        }
        let elapsed = now - last;
        let total_staked: i128 = env.storage().instance().get(&TOTAL_STAKED).unwrap_or(0);
        let remaining = get_i128(env, &REMAINING, token);
        if total_staked > 0 && remaining > 0 {
            let rate = get_i128(env, &RATE, token);
            let weight: u32 = env.storage().instance().get(&WEIGHT_BPS).unwrap_or(10_000);
            let effective = rate * i128::from(weight) / 10_000;
            let mut accrue = effective * i128::from(elapsed);
            if accrue > remaining {
                accrue = remaining;
            }
            let acc = get_i128(env, &ACC, token) + accrue * SCALE / total_staked;
            set_i128(env, &ACC, token, acc);
        }
        last_map.set(token.clone(), now);
        env.storage().instance().set(&LAST, &last_map);
    }

    fn update_all(env: &Env) {
        for token in tokens(env) {
            Self::update(env, &token);
        }
    }

    pub fn set_reward_rate(env: Env, token: Address, rate_per_sec: i128) -> Result<(), GaugeError> {
        let admin: Address = env.storage().instance().get(&ADMIN).unwrap();
        admin.require_auth();
        if !tokens(&env).contains(&token) {
            return Err(GaugeError::UnknownToken);
        }
        Self::update(&env, &token);
        set_i128(&env, &RATE, &token, rate_per_sec);
        Ok(())
    }

    pub fn set_gauge_weight(env: Env, weight_bps: u32) -> Result<(), GaugeError> {
        let admin: Address = env.storage().instance().get(&ADMIN).unwrap();
        admin.require_auth();
        Self::update_all(&env);
        env.storage().instance().set(&WEIGHT_BPS, &weight_bps);
        Ok(())
    }

    pub fn fund(env: Env, token: Address, amount: i128) -> Result<(), GaugeError> {
        let admin: Address = env.storage().instance().get(&ADMIN).unwrap();
        admin.require_auth();
        if !tokens(&env).contains(&token) {
            return Err(GaugeError::UnknownToken);
        }
        Self::update(&env, &token);
        set_i128(
            &env,
            &FUNDED,
            &token,
            get_i128(&env, &FUNDED, &token) + amount,
        );
        set_i128(
            &env,
            &REMAINING,
            &token,
            get_i128(&env, &REMAINING, &token) + amount,
        );
        Ok(())
    }

    /// Simulates sudden reward depletion: remaining rewards are removed and
    /// the funded total is reduced to what has already been claimed.
    pub fn deplete_rewards(env: Env, token: Address) -> Result<(), GaugeError> {
        let admin: Address = env.storage().instance().get(&ADMIN).unwrap();
        admin.require_auth();
        if !tokens(&env).contains(&token) {
            return Err(GaugeError::UnknownToken);
        }
        Self::update(&env, &token);
        let claimed = get_i128(&env, &CLAIMED, &token);
        set_i128(&env, &REMAINING, &token, 0);
        set_i128(&env, &FUNDED, &token, claimed);
        Ok(())
    }

    pub fn stake(env: Env, staker: Address, amount: i128) {
        staker.require_auth();
        Self::update_all(&env);
        let mut map = stakes(&env);
        let next = map.get(staker.clone()).unwrap_or(0) + amount;
        map.set(staker.clone(), next);
        env.storage().instance().set(&STAKE, &map);
        let total: i128 = env.storage().instance().get(&TOTAL_STAKED).unwrap_or(0);
        env.storage()
            .instance()
            .set(&TOTAL_STAKED, &(total + amount));
        let mut debt_map = debts(&env);
        for token in tokens(&env) {
            let acc = get_i128(&env, &ACC, &token);
            debt_map.set((token, staker.clone()), next * acc / SCALE);
        }
        env.storage().instance().set(&DEBT, &debt_map);
    }

    pub fn withdraw(env: Env, staker: Address, amount: i128) -> Result<(), GaugeError> {
        staker.require_auth();
        let current = stakes(&env).get(staker.clone()).unwrap_or(0);
        if current < amount {
            return Err(GaugeError::InsufficientStake);
        }
        Self::update_all(&env);
        let next = current - amount;
        let mut map = stakes(&env);
        map.set(staker.clone(), next);
        env.storage().instance().set(&STAKE, &map);
        let total: i128 = env.storage().instance().get(&TOTAL_STAKED).unwrap_or(0);
        env.storage()
            .instance()
            .set(&TOTAL_STAKED, &(total - amount));
        let mut debt_map = debts(&env);
        for token in tokens(&env) {
            let acc = get_i128(&env, &ACC, &token);
            debt_map.set((token, staker.clone()), next * acc / SCALE);
        }
        env.storage().instance().set(&DEBT, &debt_map);
        Ok(())
    }

    pub fn claim(env: Env, staker: Address, token: Address) -> Result<i128, GaugeError> {
        staker.require_auth();
        if !tokens(&env).contains(&token) {
            return Err(GaugeError::UnknownToken);
        }
        Self::update(&env, &token);
        let stake = stakes(&env).get(staker.clone()).unwrap_or(0);
        let acc = get_i128(&env, &ACC, &token);
        let mut debt_map = debts(&env);
        let debt = debt_map.get((token.clone(), staker.clone())).unwrap_or(0);
        let mut pending = stake * acc / SCALE - debt;
        if pending < 0 {
            pending = 0;
        }
        let remaining = get_i128(&env, &REMAINING, &token);
        let paid = pending.min(remaining);
        set_i128(&env, &REMAINING, &token, remaining - paid);
        set_i128(
            &env,
            &CLAIMED,
            &token,
            get_i128(&env, &CLAIMED, &token) + paid,
        );
        debt_map.set((token, staker), stake * acc / SCALE);
        env.storage().instance().set(&DEBT, &debt_map);
        Ok(paid)
    }

    pub fn claimable(env: Env, staker: Address, token: Address) -> i128 {
        if !tokens(&env).contains(&token) {
            return 0;
        }
        Self::update(&env, &token);
        let stake = stakes(&env).get(staker.clone()).unwrap_or(0);
        let acc = get_i128(&env, &ACC, &token);
        let debt = debts(&env).get((token.clone(), staker)).unwrap_or(0);
        let pending = (stake * acc / SCALE - debt).max(0);
        pending.min(get_i128(&env, &REMAINING, &token))
    }

    pub fn funded(env: Env, token: Address) -> i128 {
        get_i128(&env, &FUNDED, &token)
    }

    pub fn claimed(env: Env, token: Address) -> i128 {
        get_i128(&env, &CLAIMED, &token)
    }

    pub fn remaining(env: Env, token: Address) -> i128 {
        get_i128(&env, &REMAINING, &token)
    }

    pub fn total_staked(env: Env) -> i128 {
        env.storage().instance().get(&TOTAL_STAKED).unwrap_or(0)
    }

    pub fn reward_per_second(env: Env, token: Address) -> i128 {
        get_i128(&env, &RATE, &token)
    }

    pub fn gauge_weight(env: Env) -> u32 {
        env.storage().instance().get(&WEIGHT_BPS).unwrap_or(10_000)
    }

    pub fn acc_reward_per_share(env: Env, token: Address) -> i128 {
        get_i128(&env, &ACC, &token)
    }

    pub fn stake_of(env: Env, staker: Address) -> i128 {
        stakes(&env).get(staker).unwrap_or(0)
    }
}

/// Snapshot of one reward token's accounting state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GaugeSnapshot {
    pub token: Address,
    pub funded: i128,
    pub claimed: i128,
    pub remaining: i128,
    pub total_staked: i128,
    pub reward_per_second: i128,
    pub weight_bps: u32,
    pub acc_reward_per_share: i128,
}

impl GaugeSnapshot {
    /// True when `claimed + remaining == funded`.
    pub fn conserves_rewards(&self) -> bool {
        self.claimed + self.remaining == self.funded
    }
}

/// Fixture wrapper around [`MockGauge`].
pub struct MockGaugeFixture {
    pub env: Env,
    pub contract: Address,
}

impl MockGaugeFixture {
    pub fn new(env: &Env) -> Self {
        env.mock_all_auths();
        let contract = env.register(MockGauge, ());
        let admin = Address::generate(env);
        MockGaugeClient::new(env, &contract).initialize(&admin);
        Self {
            env: env.clone(),
            contract,
        }
    }

    fn client(&self) -> MockGaugeClient<'_> {
        MockGaugeClient::new(&self.env, &self.contract)
    }

    pub fn add_reward_token(&self, token: &Address) {
        self.client().add_reward_token(token);
    }

    pub fn set_reward_rate(&self, token: &Address, rate_per_sec: i128) {
        self.client().set_reward_rate(token, &rate_per_sec);
    }

    pub fn set_gauge_weight(&self, weight_bps: u32) {
        self.client().set_gauge_weight(&weight_bps);
    }

    pub fn fund(&self, token: &Address, amount: i128) {
        self.client().fund(token, &amount);
    }

    pub fn deplete_rewards(&self, token: &Address) {
        self.client().deplete_rewards(token);
    }

    pub fn stake(&self, staker: &Address, amount: i128) {
        self.client().stake(staker, &amount);
    }

    pub fn withdraw(&self, staker: &Address, amount: i128) -> Result<(), GaugeError> {
        match self.client().try_withdraw(staker, &amount) {
            Ok(Ok(())) => Ok(()),
            Err(Ok(error)) => Err(error),
            _ => Err(GaugeError::InsufficientStake),
        }
    }

    pub fn claim(&self, staker: &Address, token: &Address) -> Result<i128, GaugeError> {
        match self.client().try_claim(staker, token) {
            Ok(Ok(paid)) => Ok(paid),
            Err(Ok(error)) => Err(error),
            _ => Err(GaugeError::UnknownToken),
        }
    }

    pub fn claimable(&self, staker: &Address, token: &Address) -> i128 {
        self.client().claimable(staker, token)
    }

    pub fn snapshot(&self, token: &Address) -> GaugeSnapshot {
        let client = self.client();
        GaugeSnapshot {
            token: token.clone(),
            funded: client.funded(token),
            claimed: client.claimed(token),
            remaining: client.remaining(token),
            total_staked: client.total_staked(),
            reward_per_second: client.reward_per_second(token),
            weight_bps: client.gauge_weight(),
            acc_reward_per_share: client.acc_reward_per_share(token),
        }
    }

    /// Panics unless `claimed + remaining == funded` for `token`.
    #[track_caller]
    pub fn assert_conservation(&self, token: &Address) -> GaugeSnapshot {
        let snapshot = self.snapshot(token);
        assert!(
            snapshot.conserves_rewards(),
            "gauge conservation violated: claimed {} + remaining {} != funded {}",
            snapshot.claimed,
            snapshot.remaining,
            snapshot.funded
        );
        snapshot
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use soroban_sdk::testutils::Address as _;

    #[test]
    fn multi_staker_proportional_accrual_and_conservation() {
        let env = Env::default();
        env.ledger().set_timestamp(1_000);
        let fixture = MockGaugeFixture::new(&env);
        let token = Address::generate(&env);
        let alice = Address::generate(&env);
        let bob = Address::generate(&env);
        fixture.add_reward_token(&token);
        fixture.set_reward_rate(&token, 100);
        fixture.fund(&token, 1_000_000);
        fixture.stake(&alice, 100);
        fixture.stake(&bob, 300);

        env.ledger().set_timestamp(1_010);
        assert_eq!(fixture.claimable(&alice, &token), 250);
        assert_eq!(fixture.claimable(&bob, &token), 750);
        assert_eq!(fixture.claim(&alice, &token).unwrap(), 250);
        assert_eq!(fixture.claim(&bob, &token).unwrap(), 750);
        let snapshot = fixture.assert_conservation(&token);
        assert_eq!(snapshot.claimed, 1_000);
        assert_eq!(snapshot.remaining, 999_000);
    }

    #[test]
    fn gauge_weight_shift_changes_emission_rate() {
        let env = Env::default();
        env.ledger().set_timestamp(0);
        let fixture = MockGaugeFixture::new(&env);
        let token = Address::generate(&env);
        let alice = Address::generate(&env);
        fixture.add_reward_token(&token);
        fixture.set_reward_rate(&token, 100);
        fixture.fund(&token, 100_000);
        fixture.stake(&alice, 100);

        env.ledger().set_timestamp(10);
        fixture.set_gauge_weight(5_000);
        env.ledger().set_timestamp(20);
        // 10s at 100/s + 10s at 50/s = 1500.
        assert_eq!(fixture.claimable(&alice, &token), 1_500);
        fixture.claim(&alice, &token).unwrap();
        fixture.assert_conservation(&token);
    }

    #[test]
    fn zero_staker_idle_period_does_not_trap_or_lose_rewards() {
        let env = Env::default();
        env.ledger().set_timestamp(0);
        let fixture = MockGaugeFixture::new(&env);
        let token = Address::generate(&env);
        let alice = Address::generate(&env);
        fixture.add_reward_token(&token);
        fixture.set_reward_rate(&token, 100);
        fixture.fund(&token, 10_000);

        env.ledger().set_timestamp(1_000);
        fixture.assert_conservation(&token);
        assert_eq!(fixture.snapshot(&token).remaining, 10_000);

        fixture.stake(&alice, 50);
        env.ledger().set_timestamp(1_010);
        assert_eq!(fixture.claimable(&alice, &token), 1_000);
        fixture.claim(&alice, &token).unwrap();
        fixture.assert_conservation(&token);
    }

    #[test]
    fn late_top_up_and_sudden_depletion_keep_conservation() {
        let env = Env::default();
        env.ledger().set_timestamp(0);
        let fixture = MockGaugeFixture::new(&env);
        let token = Address::generate(&env);
        let alice = Address::generate(&env);
        fixture.add_reward_token(&token);
        fixture.set_reward_rate(&token, 100);
        fixture.fund(&token, 500);
        fixture.stake(&alice, 100);

        env.ledger().set_timestamp(10);
        assert_eq!(fixture.claim(&alice, &token).unwrap(), 500);
        fixture.assert_conservation(&token);

        fixture.fund(&token, 2_000);
        env.ledger().set_timestamp(20);
        assert_eq!(fixture.claim(&alice, &token).unwrap(), 1_000);
        fixture.assert_conservation(&token);

        fixture.deplete_rewards(&token);
        let snapshot = fixture.assert_conservation(&token);
        assert_eq!(snapshot.remaining, 0);
        env.ledger().set_timestamp(30);
        assert_eq!(fixture.claim(&alice, &token).unwrap(), 0);
    }

    #[test]
    fn supports_multiple_reward_tokens() {
        let env = Env::default();
        env.ledger().set_timestamp(0);
        let fixture = MockGaugeFixture::new(&env);
        let token_a = Address::generate(&env);
        let token_b = Address::generate(&env);
        let alice = Address::generate(&env);
        fixture.add_reward_token(&token_a);
        fixture.add_reward_token(&token_b);
        fixture.set_reward_rate(&token_a, 10);
        fixture.set_reward_rate(&token_b, 30);
        fixture.fund(&token_a, 1_000);
        fixture.fund(&token_b, 3_000);
        fixture.stake(&alice, 100);
        env.ledger().set_timestamp(10);
        assert_eq!(fixture.claim(&alice, &token_a).unwrap(), 100);
        assert_eq!(fixture.claim(&alice, &token_b).unwrap(), 300);
        fixture.assert_conservation(&token_a);
        fixture.assert_conservation(&token_b);
    }
}
