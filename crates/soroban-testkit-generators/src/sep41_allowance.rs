//! Proptest strategies for SEP-41 token allowance lifecycles.
//!
//! Generates valid, zeroed, boundary-expiring and expired allowance grants
//! plus action sequences covering `Approve`, `TransferFrom`, `BurnFrom` and
//! `AdvanceLedger`. Sequences shrink towards minimal 2-step counterexamples.

use proptest::prelude::*;

/// Ledger offsets around an expiration boundary that matter to SEP-41.
pub const BOUNDARY_OFFSETS: [i32; 5] = [-1, 0, 1, 2, 100];

/// Amounts that exercise zeroing, dust and over-allowance boundaries.
pub const BOUNDARY_AMOUNTS: [i128; 6] = [0, 1, 2, 100, 1_000, 1_000_000];

/// A generated allowance grant.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AllowanceGrant {
    pub amount: i128,
    pub expiration_ledger: u32,
}

/// One action in an allowance lifecycle sequence.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AllowanceAction {
    Approve {
        amount: i128,
        expiration_ledger: u32,
    },
    TransferFrom {
        amount: i128,
    },
    BurnFrom {
        amount: i128,
    },
    AdvanceLedger {
        ledgers: u32,
    },
}

fn boundary_amount() -> impl Strategy<Value = i128> {
    proptest::sample::select(BOUNDARY_AMOUNTS.to_vec())
}

fn boundary_expiration(current_ledger: u32) -> impl Strategy<Value = u32> {
    proptest::sample::select(BOUNDARY_OFFSETS.to_vec()).prop_map(move |offset| {
        if offset >= 0 {
            current_ledger.saturating_add(offset as u32)
        } else {
            current_ledger.saturating_sub(offset.unsigned_abs())
        }
    })
}

/// Generates valid, zeroed, boundary-expiring and expired allowance grants.
pub fn allowance_grant(current_ledger: u32) -> impl Strategy<Value = AllowanceGrant> {
    prop_oneof![
        1 => Just(AllowanceGrant {
            amount: 0,
            expiration_ledger: current_ledger,
        }),
        1 => Just(AllowanceGrant {
            amount: 1_000,
            expiration_ledger: current_ledger.saturating_sub(1),
        }),
        2 => boundary_expiring_allowance(current_ledger),
        2 => (boundary_amount(), boundary_expiration(current_ledger)).prop_map(
            |(amount, expiration_ledger)| AllowanceGrant {
                amount,
                expiration_ledger,
            }
        ),
    ]
}

/// Generates grants whose expiration sits at `current_ledger - 1`, `current_ledger` or `current_ledger + 1`.
pub fn boundary_expiring_allowance(current_ledger: u32) -> impl Strategy<Value = AllowanceGrant> {
    let offsets = vec![-1i32, 0, 1];
    (boundary_amount(), proptest::sample::select(offsets)).prop_map(move |(amount, offset)| {
        AllowanceGrant {
            amount,
            expiration_ledger: if offset >= 0 {
                current_ledger.saturating_add(offset as u32)
            } else {
                current_ledger.saturating_sub(offset.unsigned_abs())
            },
        }
    })
}

fn action_strategy(base_ledger: u32) -> impl Strategy<Value = AllowanceAction> {
    prop_oneof![
        3 => (boundary_amount(), boundary_expiration(base_ledger)).prop_map(
            |(amount, expiration_ledger)| AllowanceAction::Approve {
                amount,
                expiration_ledger,
            }
        ),
        2 => boundary_amount().prop_map(|amount| AllowanceAction::TransferFrom { amount }),
        2 => boundary_amount().prop_map(|amount| AllowanceAction::BurnFrom { amount }),
        2 => (0u32..=5).prop_map(|ledgers| AllowanceAction::AdvanceLedger { ledgers }),
    ]
}

/// Generates an allowance action sequence of length `2..=len` (minimum 2).
pub fn allowance_action_sequence(len: usize) -> impl Strategy<Value = Vec<AllowanceAction>> {
    let max_len = len.max(2);
    proptest::collection::vec(action_strategy(1_000), 2..=max_len)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::strategy::ValueTree as _;
    use proptest::test_runner::TestRunner;
    use soroban_sdk::testutils::{Address as _, Ledger as _};
    use soroban_sdk::{contract, contracterror, contractimpl, symbol_short, Address, Env};

    #[contracterror]
    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    #[repr(u32)]
    pub enum TokenError {
        InsufficientAllowance = 1,
        InsufficientBalance = 2,
        Expired = 3,
    }

    #[contract]
    pub struct AllowanceToken;

    const OWNER: soroban_sdk::Symbol = symbol_short!("owner");
    const SPENDER: soroban_sdk::Symbol = symbol_short!("spender");
    const ALLOWANCE: soroban_sdk::Symbol = symbol_short!("allowance");
    const EXPIRY: soroban_sdk::Symbol = symbol_short!("expiry");
    const BALANCE: soroban_sdk::Symbol = symbol_short!("balance");

    #[contractimpl]
    impl AllowanceToken {
        pub fn initialize(env: Env, owner: Address, spender: Address, balance: i128) {
            env.storage().instance().set(&OWNER, &owner);
            env.storage().instance().set(&SPENDER, &spender);
            env.storage().instance().set(&BALANCE, &balance);
            env.storage().instance().set(&ALLOWANCE, &0i128);
            env.storage().instance().set(&EXPIRY, &0u32);
        }

        pub fn approve(env: Env, amount: i128, expiration_ledger: u32) {
            let owner: Address = env.storage().instance().get(&OWNER).unwrap();
            owner.require_auth();
            env.storage().instance().set(&ALLOWANCE, &amount);
            env.storage().instance().set(&EXPIRY, &expiration_ledger);
        }

        pub fn allowance(env: Env) -> i128 {
            let expiry: u32 = env.storage().instance().get(&EXPIRY).unwrap_or(0);
            if expiry < env.ledger().sequence() {
                return 0;
            }
            env.storage().instance().get(&ALLOWANCE).unwrap_or(0)
        }

        pub fn transfer_from(env: Env, amount: i128) -> Result<(), TokenError> {
            let spender: Address = env.storage().instance().get(&SPENDER).unwrap();
            spender.require_auth();
            let expiry: u32 = env.storage().instance().get(&EXPIRY).unwrap_or(0);
            if expiry < env.ledger().sequence() {
                return Err(TokenError::Expired);
            }
            let allowed: i128 = env.storage().instance().get(&ALLOWANCE).unwrap_or(0);
            if amount > allowed {
                return Err(TokenError::InsufficientAllowance);
            }
            let balance: i128 = env.storage().instance().get(&BALANCE).unwrap_or(0);
            if amount > balance {
                return Err(TokenError::InsufficientBalance);
            }
            env.storage()
                .instance()
                .set(&ALLOWANCE, &(allowed - amount));
            env.storage().instance().set(&BALANCE, &(balance - amount));
            Ok(())
        }

        pub fn burn_from(env: Env, amount: i128) -> Result<(), TokenError> {
            Self::transfer_from(env, amount)
        }

        pub fn balance(env: Env) -> i128 {
            env.storage().instance().get(&BALANCE).unwrap_or(0)
        }
    }

    #[test]
    fn strategies_generate_valid_grants_and_sequences() {
        let mut runner = TestRunner::deterministic();
        for _ in 0..20 {
            let grant = allowance_grant(100)
                .new_tree(&mut runner)
                .unwrap()
                .current();
            assert!(grant.amount >= 0);
            let boundary = boundary_expiring_allowance(100)
                .new_tree(&mut runner)
                .unwrap()
                .current();
            assert!(boundary.expiration_ledger >= 99 && boundary.expiration_ledger <= 101);
            let sequence = allowance_action_sequence(8)
                .new_tree(&mut runner)
                .unwrap()
                .current();
            assert!(sequence.len() >= 2 && sequence.len() <= 8);
        }
    }

    #[test]
    fn shrinking_reduces_sequence_to_minimal_two_steps() {
        let mut runner = TestRunner::deterministic();
        let mut tree = allowance_action_sequence(10).new_tree(&mut runner).unwrap();
        while tree.simplify() {}
        let current = tree.current();
        assert_eq!(current.len(), 2);
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(32))]
        #[test]
        fn allowance_invariants_hold_against_token_contract(
            sequence in allowance_action_sequence(8),
        ) {
            let env = Env::default();
            env.mock_all_auths();
            env.ledger().set_sequence_number(1_000);
            env.ledger().set_timestamp(1_000);
            let owner = Address::generate(&env);
            let spender = Address::generate(&env);
            let contract = env.register(AllowanceToken, ());
            let client = AllowanceTokenClient::new(&env, &contract);
            client.initialize(&owner, &spender, &1_000_000);

            let mut expiry: u32 = 0;
            for action in sequence {
                match action {
                    AllowanceAction::Approve {
                        amount,
                        expiration_ledger,
                    } => {
                        client.approve(&amount, &expiration_ledger);
                        expiry = expiration_ledger;
                    }
                    AllowanceAction::TransferFrom { amount } => {
                        let seq = env.ledger().sequence();
                        let expired = expiry < seq;
                        let before = client.allowance();
                        let balance_before = client.balance();
                        let result = client.try_transfer_from(&amount);
                        let can_succeed = !expired
                            && amount >= 0
                            && amount <= before
                            && amount <= balance_before;
                        if can_succeed {
                            prop_assert!(result.is_ok());
                            prop_assert_eq!(client.allowance(), before - amount);
                            prop_assert_eq!(client.balance(), balance_before - amount);
                        } else {
                            prop_assert!(result.is_err());
                            prop_assert_eq!(client.allowance(), before);
                            prop_assert_eq!(client.balance(), balance_before);
                        }
                    }
                    AllowanceAction::BurnFrom { amount } => {
                        let seq = env.ledger().sequence();
                        let expired = expiry < seq;
                        let before = client.allowance();
                        let balance_before = client.balance();
                        let result = client.try_burn_from(&amount);
                        let can_succeed = !expired
                            && amount >= 0
                            && amount <= before
                            && amount <= balance_before;
                        if can_succeed {
                            prop_assert!(result.is_ok());
                            prop_assert_eq!(client.allowance(), before - amount);
                            prop_assert_eq!(client.balance(), balance_before - amount);
                        } else {
                            prop_assert!(result.is_err());
                            prop_assert_eq!(client.allowance(), before);
                            prop_assert_eq!(client.balance(), balance_before);
                        }
                    }
                    AllowanceAction::AdvanceLedger { ledgers } => {
                        let next = env.ledger().sequence().saturating_add(ledgers);
                        env.ledger().set_sequence_number(next);
                        env.ledger().set_timestamp(u64::from(next));
                    }
                }
                prop_assert!(client.allowance() >= 0);
                prop_assert!(client.balance() >= 0);
            }
        }
    }
}
