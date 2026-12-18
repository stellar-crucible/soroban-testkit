//! Mock governance timelock and quorum-execution fixture.
//!
//! [`TimelockFixture`] wraps a [`MockTimelock`] contract with configurable
//! minimum delay, grace period, proposer set and guardian veto address, and
//! exposes helpers for queueing, early-execution checks, advancing and
//! executing, and guardian cancellation.

use soroban_sdk::testutils::Ledger as _;
use soroban_sdk::{contract, contracterror, contractimpl, contracttype, Address, Env, Map, Vec};

const MIN_DELAY: soroban_sdk::Symbol = soroban_sdk::symbol_short!("mindelay");
const GRACE: soroban_sdk::Symbol = soroban_sdk::symbol_short!("grace");
const GUARDIAN: soroban_sdk::Symbol = soroban_sdk::symbol_short!("guardian");
const PROPOSERS: soroban_sdk::Symbol = soroban_sdk::symbol_short!("proposers");
const PROPOSALS: soroban_sdk::Symbol = soroban_sdk::symbol_short!("proposals");

/// Errors returned by the mock timelock.
#[contracterror]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum TimelockError {
    NotProposer = 1,
    DelayNotMet = 2,
    Expired = 3,
    NotGuardian = 4,
    NotFound = 5,
    AlreadyExecuted = 6,
    Cancelled = 7,
}

/// Lifecycle state of a proposal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProposalStatus {
    Unknown,
    Queued,
    Executed,
    Expired,
    Cancelled,
}

/// Stored proposal record.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Proposal {
    pub proposer: Address,
    pub queued_at: u64,
    pub eta: u64,
    pub executed: bool,
    pub cancelled: bool,
}

#[contract]
pub struct MockTimelock;

fn proposals(env: &Env) -> Map<u64, Proposal> {
    env.storage()
        .instance()
        .get(&PROPOSALS)
        .unwrap_or_else(|| Map::new(env))
}

fn save_proposals(env: &Env, map: &Map<u64, Proposal>) {
    env.storage().instance().set(&PROPOSALS, map);
}

#[contractimpl]
impl MockTimelock {
    pub fn initialize(
        env: Env,
        min_delay_secs: u64,
        grace_period_secs: u64,
        guardian: Address,
        proposers: Vec<Address>,
    ) {
        env.storage().instance().set(&MIN_DELAY, &min_delay_secs);
        env.storage().instance().set(&GRACE, &grace_period_secs);
        env.storage().instance().set(&GUARDIAN, &guardian);
        env.storage().instance().set(&PROPOSERS, &proposers);
        env.storage()
            .instance()
            .set(&PROPOSALS, &Map::<u64, Proposal>::new(&env));
    }

    pub fn queue(env: Env, proposer: Address, proposal_id: u64) -> Result<(), TimelockError> {
        proposer.require_auth();
        let proposers: Vec<Address> = env
            .storage()
            .instance()
            .get(&PROPOSERS)
            .unwrap_or_else(|| Vec::new(&env));
        if !proposers.contains(&proposer) {
            return Err(TimelockError::NotProposer);
        }
        let min_delay: u64 = env.storage().instance().get(&MIN_DELAY).unwrap_or(0);
        let now = env.ledger().timestamp();
        let mut map = proposals(&env);
        map.set(
            proposal_id,
            Proposal {
                proposer,
                queued_at: now,
                eta: now.saturating_add(min_delay),
                executed: false,
                cancelled: false,
            },
        );
        save_proposals(&env, &map);
        Ok(())
    }

    pub fn execute(env: Env, proposal_id: u64) -> Result<(), TimelockError> {
        let mut map = proposals(&env);
        let mut proposal = map.get(proposal_id).ok_or(TimelockError::NotFound)?;
        if proposal.cancelled {
            return Err(TimelockError::Cancelled);
        }
        if proposal.executed {
            return Err(TimelockError::AlreadyExecuted);
        }
        let now = env.ledger().timestamp();
        if now < proposal.eta {
            return Err(TimelockError::DelayNotMet);
        }
        let grace: u64 = env.storage().instance().get(&GRACE).unwrap_or(0);
        if now > proposal.eta.saturating_add(grace) {
            return Err(TimelockError::Expired);
        }
        proposal.executed = true;
        map.set(proposal_id, proposal);
        save_proposals(&env, &map);
        Ok(())
    }

    pub fn cancel(env: Env, guardian: Address, proposal_id: u64) -> Result<(), TimelockError> {
        guardian.require_auth();
        let configured: Address = env.storage().instance().get(&GUARDIAN).unwrap();
        if guardian != configured {
            return Err(TimelockError::NotGuardian);
        }
        let mut map = proposals(&env);
        let mut proposal = map.get(proposal_id).ok_or(TimelockError::NotFound)?;
        if proposal.executed {
            return Err(TimelockError::AlreadyExecuted);
        }
        proposal.cancelled = true;
        map.set(proposal_id, proposal);
        save_proposals(&env, &map);
        Ok(())
    }

    pub fn proposal(env: Env, proposal_id: u64) -> Option<Proposal> {
        proposals(&env).get(proposal_id)
    }

    pub fn proposal_status(env: Env, proposal_id: u64) -> u32 {
        let Some(proposal) = proposals(&env).get(proposal_id) else {
            return 0;
        };
        if proposal.cancelled {
            return 4;
        }
        if proposal.executed {
            return 2;
        }
        let grace: u64 = env.storage().instance().get(&GRACE).unwrap_or(0);
        if env.ledger().timestamp() > proposal.eta.saturating_add(grace) {
            3
        } else {
            1
        }
    }
}

/// Fixture wrapper around [`MockTimelock`] with automatic auth setup.
pub struct TimelockFixture {
    pub env: Env,
    pub contract: Address,
    pub guardian: Address,
    pub proposers: Vec<Address>,
}

impl TimelockFixture {
    pub fn new(
        env: &Env,
        min_delay_secs: u64,
        grace_period_secs: u64,
        guardian: Address,
        proposers: Vec<Address>,
    ) -> Self {
        env.mock_all_auths();
        let contract = env.register(MockTimelock, ());
        MockTimelockClient::new(env, &contract).initialize(
            &min_delay_secs,
            &grace_period_secs,
            &guardian,
            &proposers,
        );
        Self {
            env: env.clone(),
            contract,
            guardian,
            proposers,
        }
    }

    fn client(&self) -> MockTimelockClient<'_> {
        MockTimelockClient::new(&self.env, &self.contract)
    }

    pub fn queue(&self, proposer: &Address, proposal_id: u64) -> Result<(), TimelockError> {
        match self.client().try_queue(proposer, &proposal_id) {
            Ok(Ok(())) => Ok(()),
            Err(Ok(error)) => Err(error),
            _ => Err(TimelockError::NotFound),
        }
    }

    /// Attempts to execute before the delay has elapsed.
    pub fn try_execute_early(&self, proposal_id: u64) -> Result<(), TimelockError> {
        self.execute(proposal_id)
    }

    pub fn execute(&self, proposal_id: u64) -> Result<(), TimelockError> {
        match self.client().try_execute(&proposal_id) {
            Ok(Ok(())) => Ok(()),
            Err(Ok(error)) => Err(error),
            _ => Err(TimelockError::NotFound),
        }
    }

    /// Advances the ledger to the proposal's ETA and executes it.
    pub fn advance_and_execute(&self, proposal_id: u64) -> Result<(), TimelockError> {
        let proposal = self
            .client()
            .proposal(&proposal_id)
            .ok_or(TimelockError::NotFound)?;
        self.env.ledger().set_timestamp(proposal.eta);
        self.execute(proposal_id)
    }

    pub fn cancel(&self, proposal_id: u64) -> Result<(), TimelockError> {
        match self.client().try_cancel(&self.guardian, &proposal_id) {
            Ok(Ok(())) => Ok(()),
            Err(Ok(error)) => Err(error),
            _ => Err(TimelockError::NotFound),
        }
    }

    pub fn cancel_as(&self, caller: &Address, proposal_id: u64) -> Result<(), TimelockError> {
        match self.client().try_cancel(caller, &proposal_id) {
            Ok(Ok(())) => Ok(()),
            Err(Ok(error)) => Err(error),
            _ => Err(TimelockError::NotFound),
        }
    }

    pub fn status(&self, proposal_id: u64) -> ProposalStatus {
        match self.client().proposal_status(&proposal_id) {
            1 => ProposalStatus::Queued,
            2 => ProposalStatus::Executed,
            3 => ProposalStatus::Expired,
            4 => ProposalStatus::Cancelled,
            _ => ProposalStatus::Unknown,
        }
    }

    pub fn proposal(&self, proposal_id: u64) -> Option<Proposal> {
        self.client().proposal(&proposal_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use soroban_sdk::testutils::Address as _;

    fn fixture(min_delay: u64, grace: u64) -> TimelockFixture {
        let env = Env::default();
        env.ledger().set_timestamp(1_000);
        let guardian = Address::generate(&env);
        let proposer = Address::generate(&env);
        let proposers = Vec::from_array(&env, [proposer]);
        TimelockFixture::new(&env, min_delay, grace, guardian, proposers)
    }

    #[test]
    fn queue_early_fail_then_execute_lifecycle() {
        let fixture = fixture(100, 500);
        let proposer = fixture.proposers.get(0).unwrap();
        fixture.queue(&proposer, 1).unwrap();
        assert_eq!(fixture.status(1), ProposalStatus::Queued);
        assert_eq!(
            fixture.try_execute_early(1),
            Err(TimelockError::DelayNotMet)
        );
        fixture.advance_and_execute(1).unwrap();
        assert_eq!(fixture.status(1), ProposalStatus::Executed);
        assert_eq!(fixture.execute(1), Err(TimelockError::AlreadyExecuted));
    }

    #[test]
    fn guardian_veto_prevents_execution() {
        let fixture = fixture(100, 500);
        let proposer = fixture.proposers.get(0).unwrap();
        fixture.queue(&proposer, 2).unwrap();
        fixture.cancel(2).unwrap();
        assert_eq!(fixture.status(2), ProposalStatus::Cancelled);
        fixture.env.ledger().set_timestamp(1_100);
        assert_eq!(fixture.execute(2), Err(TimelockError::Cancelled));
    }

    #[test]
    fn grace_period_expiry_and_unauthorized_callers() {
        let fixture = fixture(100, 50);
        let proposer = fixture.proposers.get(0).unwrap();
        let outsider = Address::generate(&fixture.env);
        assert_eq!(fixture.queue(&outsider, 3), Err(TimelockError::NotProposer));
        fixture.queue(&proposer, 3).unwrap();
        fixture.env.ledger().set_timestamp(1_151);
        assert_eq!(fixture.status(3), ProposalStatus::Expired);
        assert_eq!(fixture.execute(3), Err(TimelockError::Expired));
        assert_eq!(
            fixture.cancel_as(&outsider, 3),
            Err(TimelockError::NotGuardian)
        );
    }
}
