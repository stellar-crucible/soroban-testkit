//! Composable fluent assertion chain combining event, authorization, budget,
//! storage-tier, and token-balance checks into a single aggregated diagnostic
//! report.
//!
//! Instead of stopping at the first panicking assertion and hiding subsequent
//! regressions, [`AssertChain`] evaluates **every** check in order and collects
//! every pass and failure into a [`ChainReport`]. Call [`AssertChain::verify`]
//! to panic with a single numbered diagnostic summary if any step failed, or
//! [`AssertChain::into_report`] to inspect the structured result without
//! panicking.
//!
//! # Example
//!
//! ```rust,no_run
//! use soroban_sdk::{Address, Env};
//! use soroban_testkit_assert::{AssertChain, StorageTier};
//!
//! # fn example(env: &Env, contract: &Address, token: &Address, user: &Address, pre_balance: i128) {
//! AssertChain::new(env)
//!     .expect_event("transfer")
//!     .expect_auth(user, "deposit")
//!     .expect_budget_under(1_000_000, 500_000)
//!     .expect_storage_tier(contract, "vault", StorageTier::Persistent)
//!     .expect_balance_delta(token, user, pre_balance, -1_000)
//!     .verify();
//! # }
//! ```

use std::fmt;

use soroban_sdk::token::TokenClient;
use soroban_sdk::{Address, Env};
use soroban_testkit_core::budget::BudgetSnapshot;
use soroban_testkit_core::storage::{StorageSnapshot, StorageTier};

use crate::auth::AuthMatcher;
use crate::events::EventMatcher;

/// Result of evaluating one step in an [`AssertChain`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChainStep {
    /// 1-based position of this check in the chain.
    pub index: usize,
    /// Short human-readable label describing what was checked.
    pub label: String,
    /// Whether the check passed.
    pub passed: bool,
    /// Diagnostic detail explaining why the check passed or failed.
    pub detail: String,
}

impl fmt::Display for ChainStep {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mark = if self.passed { "✓" } else { "✗" };
        write!(
            f,
            "{}. [{}] {}: {}",
            self.index, mark, self.label, self.detail
        )
    }
}

/// Structured outcome of all checks evaluated by an [`AssertChain`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChainReport {
    steps: Vec<ChainStep>,
}

impl ChainReport {
    /// Returns `true` if every step in the chain passed (or the chain is empty).
    pub fn is_ok(&self) -> bool {
        self.steps.iter().all(|step| step.passed)
    }

    /// Returns `true` if at least one step failed.
    pub fn has_failures(&self) -> bool {
        !self.is_ok()
    }

    /// Total number of evaluated steps.
    pub fn len(&self) -> usize {
        self.steps.len()
    }

    /// Returns `true` if no steps were added to the chain.
    pub fn is_empty(&self) -> bool {
        self.steps.is_empty()
    }

    /// Number of steps that passed.
    pub fn passed_count(&self) -> usize {
        self.steps.iter().filter(|step| step.passed).count()
    }

    /// Number of steps that failed.
    pub fn failed_count(&self) -> usize {
        self.steps.iter().filter(|step| !step.passed).count()
    }

    /// All evaluated steps in the order they were chained.
    pub fn steps(&self) -> &[ChainStep] {
        &self.steps
    }

    /// Only the steps that failed, preserving chain order.
    pub fn failures(&self) -> Vec<&ChainStep> {
        self.steps.iter().filter(|step| !step.passed).collect()
    }
}

impl fmt::Display for ChainReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(
            f,
            "AssertChain report: {}/{} passed, {} failed",
            self.passed_count(),
            self.len(),
            self.failed_count()
        )?;
        for step in &self.steps {
            writeln!(f, "  {step}")?;
        }
        let failures = self.failures();
        if !failures.is_empty() {
            writeln!(f, "Failures ({}):", failures.len())?;
            for (n, failure) in failures.iter().enumerate() {
                writeln!(
                    f,
                    "  {}. [step {}] {} — {}",
                    n + 1,
                    failure.index,
                    failure.label,
                    failure.detail
                )?;
            }
        }
        Ok(())
    }
}

/// Fluent builder that evaluates multiple post-invocation assertions without
/// short-circuiting and aggregates all diagnostics into a [`ChainReport`].
pub struct AssertChain<'a> {
    env: &'a Env,
    steps: Vec<ChainStep>,
    /// Deferred balance-delta checks executed during [`Self::into_report`] so
    /// that `TokenClient::balance` calls never overwrite `env.events()`,
    /// `env.auths()`, or `env.cost_estimate()` for subsequent chained checks.
    deferred_balance_checks: Vec<(usize, Address, Address, i128, i128)>,
}

impl<'a> AssertChain<'a> {
    /// Start a new assertion chain bound to `env`.
    pub fn new(env: &'a Env) -> Self {
        Self {
            env,
            steps: Vec::new(),
            deferred_balance_checks: Vec::new(),
        }
    }

    fn record(&mut self, label: impl Into<String>, passed: bool, detail: impl Into<String>) {
        let index = self.steps.len() + 1;
        self.steps.push(ChainStep {
            index,
            label: label.into(),
            passed,
            detail: detail.into(),
        });
    }

    /// Check that at least one event carrying `topic` was emitted in the most
    /// recent invocation.
    pub fn expect_event(mut self, topic: impl Into<String>) -> Self {
        let topic = topic.into();
        let matched = EventMatcher::new(self.env)
            .with_topic(topic.clone())
            .matched();
        let label = format!("expect_event(\"{topic}\")");
        if !matched.is_empty() {
            self.record(
                label,
                true,
                format!("found {} matching event(s)", matched.len()),
            );
        } else {
            let total = EventMatcher::new(self.env).matched().len();
            self.record(
                label,
                false,
                format!(
                    "expected at least 1 event with topic \"{topic}\", found 0 ({total} total event(s) emitted)"
                ),
            );
        }
        self
    }

    /// Check that at least one event from `contract` carrying `topic` was emitted.
    pub fn expect_event_from(mut self, contract: &Address, topic: impl Into<String>) -> Self {
        let topic = topic.into();
        let matched = EventMatcher::new(self.env)
            .from_contract(contract)
            .with_topic(topic.clone())
            .matched();
        let label = format!("expect_event_from({contract:?}, \"{topic}\")");
        if !matched.is_empty() {
            self.record(
                label,
                true,
                format!("found {} matching event(s)", matched.len()),
            );
        } else {
            self.record(
                label,
                false,
                format!(
                    "expected at least 1 event from {contract:?} with topic \"{topic}\", found 0"
                ),
            );
        }
        self
    }

    /// Check that a pre-configured [`EventMatcher`] matches at least `min_count`
    /// events.
    pub fn expect_event_matcher(
        mut self,
        label: impl Into<String>,
        matcher: &EventMatcher<'_>,
        expected_count: usize,
    ) -> Self {
        let actual = matcher.matched().len();
        let passed = actual == expected_count;
        let detail = if passed {
            format!("matched {actual} event(s)")
        } else {
            format!("expected {expected_count} matching event(s), found {actual}")
        };
        self.record(label, passed, detail);
        self
    }

    /// Check that no event carrying `topic` was emitted in the most recent
    /// invocation.
    pub fn expect_no_event(mut self, topic: impl Into<String>) -> Self {
        let topic = topic.into();
        let matched = EventMatcher::new(self.env)
            .with_topic(topic.clone())
            .matched();
        let label = format!("expect_no_event(\"{topic}\")");
        if matched.is_empty() {
            self.record(label, true, "no matching events emitted");
        } else {
            self.record(
                label,
                false,
                format!(
                    "expected 0 events with topic \"{topic}\", found {}",
                    matched.len()
                ),
            );
        }
        self
    }

    /// Check that an authorization for `invoker` calling `function` was recorded
    /// in the most recent invocation.
    pub fn expect_auth(mut self, invoker: &Address, function: impl Into<String>) -> Self {
        let function = function.into();
        let matcher = AuthMatcher::new(self.env)
            .invoker(invoker)
            .function(function.clone());
        let label = format!("expect_auth(\"{function}\")");
        match matcher.check_matches() {
            Ok(detail) => self.record(label, true, detail),
            Err(err) => self.record(label, false, err),
        }
        self
    }

    /// Check a pre-configured [`AuthMatcher`] (supporting invoker, function,
    /// and positional argument patterns).
    pub fn expect_auth_matcher(
        mut self,
        label: impl Into<String>,
        matcher: &AuthMatcher<'_>,
    ) -> Self {
        match matcher.check_matches() {
            Ok(detail) => self.record(label, true, detail),
            Err(err) => self.record(label, false, err),
        }
        self
    }

    /// Check that the most recent invocation recorded exactly `expected`
    /// authorizations.
    pub fn expect_auth_count(mut self, expected: usize) -> Self {
        let actual = self.env.auths().len();
        let label = format!("expect_auth_count({expected})");
        if actual == expected {
            self.record(label, true, format!("recorded {actual} authorization(s)"));
        } else {
            self.record(
                label,
                false,
                format!("expected {expected} authorization(s), found {actual}"),
            );
        }
        self
    }

    /// Check that the most recent invocation's CPU instructions and memory bytes
    /// stayed within `max_cpu` and `max_mem` (inclusive).
    pub fn expect_budget_under(mut self, max_cpu: u64, max_mem: u64) -> Self {
        let snapshot = BudgetSnapshot::last_invocation(self.env);
        let label = format!("expect_budget_under(cpu <= {max_cpu}, mem <= {max_mem})");
        let mut breaches = Vec::new();
        if snapshot.cpu_insns > max_cpu {
            breaches.push(format!(
                "cpu_insns {} exceeded limit {} (+{})",
                snapshot.cpu_insns,
                max_cpu,
                snapshot.cpu_insns - max_cpu
            ));
        }
        if snapshot.mem_bytes > max_mem {
            breaches.push(format!(
                "mem_bytes {} exceeded limit {} (+{})",
                snapshot.mem_bytes,
                max_mem,
                snapshot.mem_bytes - max_mem
            ));
        }
        if breaches.is_empty() {
            self.record(
                label,
                true,
                format!(
                    "cpu_insns={} (<= {max_cpu}), mem_bytes={} (<= {max_mem})",
                    snapshot.cpu_insns, snapshot.mem_bytes
                ),
            );
        } else {
            self.record(label, false, breaches.join("; "));
        }
        self
    }

    /// Check that every storage entry of `contract` matching `key_pattern`
    /// (exact key or `*` wildcard pattern) resides in `expected_tier`.
    pub fn expect_storage_tier(
        mut self,
        contract: &Address,
        key_pattern: impl Into<String>,
        expected_tier: StorageTier,
    ) -> Self {
        let pattern = key_pattern.into();
        let label = format!(
            "expect_storage_tier(\"{pattern}\", {})",
            expected_tier.as_str()
        );
        let snapshot = StorageSnapshot::capture(self.env, contract);

        if pattern.contains('*') {
            let matches: Vec<_> = snapshot
                .entries()
                .iter()
                .filter(|entry| {
                    if let Some(prefix) = pattern.strip_suffix('*') {
                        entry.key.starts_with(prefix)
                    } else if let Some(suffix) = pattern.strip_prefix('*') {
                        entry.key.ends_with(suffix)
                    } else {
                        entry.key == pattern
                    }
                })
                .collect();

            if matches.is_empty() {
                self.record(
                    label,
                    false,
                    format!(
                        "no storage entries matching pattern \"{pattern}\" found in contract storage"
                    ),
                );
            } else {
                let wrong: Vec<String> = matches
                    .iter()
                    .filter(|entry| entry.tier != expected_tier)
                    .map(|entry| format!("'{}' is in {}", entry.key, entry.tier.as_str()))
                    .collect();
                if wrong.is_empty() {
                    self.record(
                        label,
                        true,
                        format!(
                            "all {} matching entry(ies) are in {}",
                            matches.len(),
                            expected_tier.as_str()
                        ),
                    );
                } else {
                    self.record(
                        label,
                        false,
                        format!(
                            "expected tier {}, found mismatches: {}",
                            expected_tier.as_str(),
                            wrong.join(", ")
                        ),
                    );
                }
            }
        } else {
            match snapshot.get(&pattern) {
                Some(entry) if entry.tier == expected_tier => {
                    self.record(
                        label,
                        true,
                        format!("key '{pattern}' is in {}", expected_tier.as_str()),
                    );
                }
                Some(entry) => {
                    self.record(
                        label,
                        false,
                        format!(
                            "key '{pattern}' expected in {}, found in {}",
                            expected_tier.as_str(),
                            entry.tier.as_str()
                        ),
                    );
                }
                None => {
                    self.record(
                        label,
                        false,
                        format!(
                            "key '{pattern}' not found in contract storage (expected {})",
                            expected_tier.as_str()
                        ),
                    );
                }
            }
        }
        self
    }

    /// Check that `account`'s balance of SEP-41 `token` changed by exactly
    /// `expected_delta` relative to `pre_balance`.
    ///
    /// Evaluation is deferred until [`Self::into_report`] / [`Self::verify`] so
    /// the internal `balance()` contract call does not disturb `env.events()`,
    /// `env.auths()`, or `env.cost_estimate()` for other checks in the chain.
    pub fn expect_balance_delta(
        mut self,
        token: &Address,
        account: &Address,
        pre_balance: i128,
        expected_delta: i128,
    ) -> Self {
        let slot = self.steps.len();
        let label = format!("expect_balance_delta(expected {expected_delta:+})");
        self.record(label, true, String::new());
        self.deferred_balance_checks.push((
            slot,
            token.clone(),
            account.clone(),
            pre_balance,
            expected_delta,
        ));
        self
    }

    /// Add a custom check to the chain so callers can compose domain-specific
    /// invariants alongside built-in checks.
    pub fn expect_custom(
        mut self,
        label: impl Into<String>,
        passed: bool,
        detail: impl Into<String>,
    ) -> Self {
        self.record(label, passed, detail);
        self
    }

    /// Consume the chain and return the structured [`ChainReport`] without
    /// panicking.
    pub fn into_report(mut self) -> ChainReport {
        for (slot, token, account, pre_balance, expected_delta) in self.deferred_balance_checks {
            let post_balance = TokenClient::new(self.env, &token).balance(&account);
            let actual_delta = post_balance - pre_balance;
            let step = &mut self.steps[slot];
            if actual_delta == expected_delta {
                step.passed = true;
                step.detail = format!(
                    "balance moved {pre_balance} -> {post_balance} (delta {actual_delta:+})"
                );
            } else {
                step.passed = false;
                step.detail = format!(
                    "expected balance delta {expected_delta:+}, observed {actual_delta:+} (pre={pre_balance}, post={post_balance})"
                );
            }
        }
        ChainReport { steps: self.steps }
    }

    /// Evaluate the chain and panic with a single numbered diagnostic report if
    /// one or more steps failed.
    #[track_caller]
    pub fn verify(self) {
        let report = self.into_report();
        if report.has_failures() {
            panic!("{report}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use soroban_sdk::testutils::Address as _;
    use soroban_sdk::token::StellarAssetClient;
    use soroban_sdk::{contract, contractimpl, symbol_short, Address, Env};

    #[contract]
    pub struct VaultContract;

    #[contractimpl]
    impl VaultContract {
        #[allow(deprecated)]
        pub fn deposit(env: Env, token: Address, user: Address, amount: i128) {
            user.require_auth();
            let client = TokenClient::new(&env, &token);
            client.transfer(&user, env.current_contract_address(), &amount);
            env.storage()
                .persistent()
                .set(&symbol_short!("vault"), &amount);
            env.storage()
                .temporary()
                .set(&symbol_short!("tmp_flag"), &true);
            env.events().publish((symbol_short!("deposit"),), amount);
        }
    }

    fn setup_vault_and_deposit() -> (Env, Address, Address, Address, i128) {
        let env = Env::default();
        env.mock_all_auths();

        let admin = Address::generate(&env);
        let user = Address::generate(&env);
        let token_id = env.register_stellar_asset_contract_v2(admin).address();
        StellarAssetClient::new(&env, &token_id).mint(&user, &10_000);

        let vault_id = env.register(VaultContract, ());
        let pre_balance = TokenClient::new(&env, &token_id).balance(&user);

        VaultContractClient::new(&env, &vault_id).deposit(&token_id, &user, &2_500);
        (env, vault_id, token_id, user, pre_balance)
    }

    #[test]
    fn all_pass_chain_verifies_and_reports_checkmarks() {
        let (env, vault_id, token_id, user, pre_balance) = setup_vault_and_deposit();

        let report = AssertChain::new(&env)
            .expect_event("deposit")
            .expect_event_from(&vault_id, "deposit")
            .expect_no_event("withdraw")
            .expect_auth(&user, "deposit")
            .expect_auth_count(1)
            .expect_budget_under(u64::MAX, u64::MAX)
            .expect_storage_tier(&vault_id, "vault", StorageTier::Persistent)
            .expect_storage_tier(&vault_id, "tmp_flag", StorageTier::Temporary)
            .expect_balance_delta(&token_id, &user, pre_balance, -2_500)
            .into_report();

        assert!(report.is_ok());
        assert!(!report.has_failures());
        assert_eq!(report.len(), 9);
        assert_eq!(report.passed_count(), 9);
        assert_eq!(report.failed_count(), 0);
        assert!(report.failures().is_empty());

        let rendered = report.to_string();
        assert!(rendered.contains("9/9 passed, 0 failed"));
        assert!(rendered.contains("1. [✓]"));
        assert!(rendered.contains("9. [✓]"));
        assert!(!rendered.contains("[✗]"));

        // Verify() should succeed without panicking on a fresh invocation,
        // even when expect_balance_delta appears before event/auth/budget checks.
        let (env2, _vault2, token2, user2, pre2) = setup_vault_and_deposit();
        AssertChain::new(&env2)
            .expect_balance_delta(&token2, &user2, pre2, -2_500)
            .expect_event("deposit")
            .expect_auth(&user2, "deposit")
            .expect_budget_under(u64::MAX, u64::MAX)
            .verify();
    }

    #[test]
    fn single_failure_chain_reports_exact_step() {
        let (env, vault_id, token_id, user, pre_balance) = setup_vault_and_deposit();

        let report = AssertChain::new(&env)
            .expect_event("deposit")
            .expect_auth(&user, "deposit")
            .expect_balance_delta(&token_id, &user, pre_balance, -9_999)
            .expect_storage_tier(&vault_id, "vault", StorageTier::Persistent)
            .into_report();

        assert!(!report.is_ok());
        assert_eq!(report.passed_count(), 3);
        assert_eq!(report.failed_count(), 1);
        assert_eq!(report.failures().len(), 1);
        assert_eq!(report.failures()[0].index, 3);

        let rendered = report.to_string();
        assert!(rendered.contains("3/4 passed, 1 failed"));
        assert!(rendered.contains("3. [✗] expect_balance_delta"));
        assert!(rendered.contains("Failures (1):"));
        assert!(rendered.contains("1. [step 3]"));
    }

    #[test]
    fn multi_failure_chain_aggregates_all_failures_without_short_circuiting() {
        let (env, vault_id, token_id, user, pre_balance) = setup_vault_and_deposit();
        let wrong_user = Address::generate(&env);

        let report = AssertChain::new(&env)
            .expect_event("nonexistent_event")
            .expect_auth(&wrong_user, "withdraw")
            .expect_budget_under(0, 0)
            .expect_storage_tier(&vault_id, "vault", StorageTier::Instance)
            .expect_balance_delta(&token_id, &user, pre_balance, 500)
            .into_report();

        assert!(!report.is_ok());
        assert_eq!(report.len(), 5);
        assert_eq!(report.passed_count(), 0);
        assert_eq!(report.failed_count(), 5);
        assert_eq!(
            report
                .failures()
                .iter()
                .map(|step| step.index)
                .collect::<Vec<_>>(),
            vec![1, 2, 3, 4, 5]
        );

        let rendered = report.to_string();
        assert!(rendered.contains("0/5 passed, 5 failed"));
        assert!(rendered.contains("1. [✗] expect_event(\"nonexistent_event\")"));
        assert!(rendered.contains("2. [✗] expect_auth(\"withdraw\")"));
        assert!(rendered.contains("3. [✗] expect_budget_under"));
        assert!(rendered.contains("4. [✗] expect_storage_tier(\"vault\", instance)"));
        assert!(rendered.contains("5. [✗] expect_balance_delta"));
        assert!(rendered.contains("Failures (5):"));
    }

    #[test]
    #[should_panic(expected = "Failures (3):")]
    fn verify_panics_with_aggregated_numbered_report() {
        let (env, vault_id, token_id, user, pre_balance) = setup_vault_and_deposit();

        AssertChain::new(&env)
            .expect_event("deposit") // pass
            .expect_event("missing") // fail #1
            .expect_storage_tier(&vault_id, "missing_key", StorageTier::Persistent) // fail #2
            .expect_balance_delta(&token_id, &user, pre_balance, 1) // fail #3
            .verify();
    }

    #[test]
    fn integrates_with_event_matcher_and_auth_matcher() {
        let (env, vault_id, _token_id, user, _pre_balance) = setup_vault_and_deposit();

        let event_matcher = EventMatcher::new(&env)
            .from_contract(&vault_id)
            .with_topic("deposit");
        let auth_matcher = AuthMatcher::new(&env).invoker(&user).function("deposit");

        let report = AssertChain::new(&env)
            .expect_event_matcher("vault deposit event", &event_matcher, 1)
            .expect_auth_matcher("user deposit auth", &auth_matcher)
            .expect_custom("invariant holds", true, "checked")
            .into_report();

        assert!(report.is_ok());
        assert_eq!(report.passed_count(), 3);
    }
}
