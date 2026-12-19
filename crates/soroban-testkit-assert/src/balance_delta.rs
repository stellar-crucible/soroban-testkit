//! Multi-account, multi-token balance delta assertions.
//!
//! Tests for transfers, swaps and fee splits usually read balances before a
//! call and again after it, then compare each difference by hand. A
//! [`BalanceDeltaGuard`] captures the pre-call balances for any number of
//! `(label, address)` pairs across one or more token contracts, and
//! [`assert_balance_delta!`](crate::assert_balance_delta) checks the observed
//! signed deltas afterwards. On a mismatch it prints a single reconciliation
//! table listing every mismatched account:
//!
//! ```text
//! | Account      | Before | After | Observed Delta | Expected Delta | Status   |
//! | alice        |   1000 |   900 |           -100 |           -100 | OK       |
//! | bob          |      0 |    99 |            +99 |           +100 | MISMATCH |
//! ```
//!
//! Expected deltas are exact signed integers (`+amount`, `-amount`, `0`) or a
//! tolerance band around zero via [`within`].

use std::fmt;
use std::fmt::Write as _;

use soroban_sdk::token::Client as TokenClient;
use soroban_sdk::{Address, Env};

/// One account tracked by a [`BalanceDeltaGuard`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackedBalanceAccount {
    /// Label used in the reconciliation table.
    pub label: String,
    /// Account or contract address whose balance is tracked.
    pub address: Address,
}

impl TrackedBalanceAccount {
    pub fn new(address: Address, label: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            address,
        }
    }
}

/// Anything that names a tracked account: an address, `(label, address)` or a
/// [`TrackedBalanceAccount`].
pub trait IntoBalanceAccount {
    fn into_balance_account(self) -> TrackedBalanceAccount;
}

impl IntoBalanceAccount for TrackedBalanceAccount {
    fn into_balance_account(self) -> Self {
        self
    }
}

impl IntoBalanceAccount for Address {
    fn into_balance_account(self) -> TrackedBalanceAccount {
        let label = format!("{self:?}");
        TrackedBalanceAccount {
            label,
            address: self,
        }
    }
}

impl IntoBalanceAccount for &Address {
    fn into_balance_account(self) -> TrackedBalanceAccount {
        let label = format!("{self:?}");
        TrackedBalanceAccount {
            label,
            address: self.clone(),
        }
    }
}

impl<S: Into<String>> IntoBalanceAccount for (Address, S) {
    fn into_balance_account(self) -> TrackedBalanceAccount {
        TrackedBalanceAccount {
            label: self.1.into(),
            address: self.0,
        }
    }
}

impl<S: Into<String>> IntoBalanceAccount for (&Address, S) {
    fn into_balance_account(self) -> TrackedBalanceAccount {
        TrackedBalanceAccount {
            label: self.1.into(),
            address: self.0.clone(),
        }
    }
}

impl IntoBalanceAccount for (&str, &Address) {
    fn into_balance_account(self) -> TrackedBalanceAccount {
        TrackedBalanceAccount {
            label: self.0.to_string(),
            address: self.1.clone(),
        }
    }
}

impl IntoBalanceAccount for (&str, Address) {
    fn into_balance_account(self) -> TrackedBalanceAccount {
        TrackedBalanceAccount {
            label: self.0.to_string(),
            address: self.1,
        }
    }
}

impl IntoBalanceAccount for (String, &Address) {
    fn into_balance_account(self) -> TrackedBalanceAccount {
        TrackedBalanceAccount {
            label: self.0,
            address: self.1.clone(),
        }
    }
}

impl IntoBalanceAccount for (String, Address) {
    fn into_balance_account(self) -> TrackedBalanceAccount {
        TrackedBalanceAccount {
            label: self.0,
            address: self.1,
        }
    }
}

/// The expected change of one account's balance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExpectedDelta {
    /// The delta must equal this signed value exactly.
    Exact(i128),
    /// The delta must stay within `±tolerance` of zero.
    Within(i128),
}

impl ExpectedDelta {
    /// Whether `observed` satisfies this expectation.
    pub fn matches(&self, observed: i128) -> bool {
        match self {
            ExpectedDelta::Exact(expected) => observed == *expected,
            ExpectedDelta::Within(tolerance) => observed.abs() <= tolerance.abs(),
        }
    }
}

impl fmt::Display for ExpectedDelta {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ExpectedDelta::Exact(0) => write!(f, "0"),
            ExpectedDelta::Exact(value) => write!(f, "{value:+}"),
            ExpectedDelta::Within(tolerance) => write!(f, "±{}", tolerance.abs()),
        }
    }
}

/// Build a tolerance-bounded expectation: the observed delta must be within
/// `±tolerance` of zero.
pub fn within(tolerance: i128) -> ExpectedDelta {
    ExpectedDelta::Within(tolerance)
}

/// Converts a literal or signed amount into an [`ExpectedDelta`].
pub trait IntoExpectedDelta {
    fn into_expected_delta(self) -> ExpectedDelta;
}

impl IntoExpectedDelta for ExpectedDelta {
    fn into_expected_delta(self) -> ExpectedDelta {
        self
    }
}

macro_rules! impl_into_expected_delta {
    ($($ty:ty),* $(,)?) => {
        $(
            impl IntoExpectedDelta for $ty {
                fn into_expected_delta(self) -> ExpectedDelta {
                    ExpectedDelta::Exact(self as i128)
                }
            }
        )*
    };
}

impl_into_expected_delta!(i8, i16, i32, i64, i128, u8, u16, u32, u64);

macro_rules! impl_from_expected_delta {
    ($($ty:ty),* $(,)?) => {
        $(
            impl From<$ty> for ExpectedDelta {
                fn from(value: $ty) -> Self {
                    ExpectedDelta::Exact(value as i128)
                }
            }
        )*
    };
}

impl_from_expected_delta!(i8, i16, i32, i64, i128, u8, u16, u32, u64);

/// Selects one of the tracked token contracts by address or label.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TokenMatcher {
    Address(Address),
    Label(String),
}

impl TokenMatcher {
    fn matches(&self, token: &Address, label: Option<&str>) -> bool {
        match self {
            TokenMatcher::Address(address) => address == token,
            TokenMatcher::Label(wanted) => label == Some(wanted.as_str()),
        }
    }
}

impl From<Address> for TokenMatcher {
    fn from(value: Address) -> Self {
        TokenMatcher::Address(value)
    }
}

impl From<&Address> for TokenMatcher {
    fn from(value: &Address) -> Self {
        TokenMatcher::Address(value.clone())
    }
}

impl From<&&Address> for TokenMatcher {
    fn from(value: &&Address) -> Self {
        TokenMatcher::Address((*value).clone())
    }
}

impl From<String> for TokenMatcher {
    fn from(value: String) -> Self {
        TokenMatcher::Label(value)
    }
}

impl From<&String> for TokenMatcher {
    fn from(value: &String) -> Self {
        TokenMatcher::Label(value.clone())
    }
}

impl From<&str> for TokenMatcher {
    fn from(value: &str) -> Self {
        TokenMatcher::Label(value.to_string())
    }
}

impl From<&&str> for TokenMatcher {
    fn from(value: &&str) -> Self {
        TokenMatcher::Label((*value).to_string())
    }
}

/// One token's expected account deltas.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenDeltaExpectation {
    pub token: TokenMatcher,
    pub deltas: Vec<(String, ExpectedDelta)>,
}

/// Build a [`TokenDeltaExpectation`] for one tracked token.
pub fn expectation(
    token: impl Into<TokenMatcher>,
    deltas: &[(&str, ExpectedDelta)],
) -> TokenDeltaExpectation {
    TokenDeltaExpectation {
        token: token.into(),
        deltas: deltas
            .iter()
            .map(|(label, expected)| ((*label).to_string(), *expected))
            .collect(),
    }
}

struct TrackedBalance {
    account: TrackedBalanceAccount,
    before: i128,
}

struct TokenTrack {
    token: Address,
    label: Option<String>,
    balances: Vec<TrackedBalance>,
}

/// A row of the balance reconciliation report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BalanceDeltaRow {
    pub token: String,
    pub account: String,
    pub before: i128,
    pub after: i128,
    pub observed: i128,
    pub expected: ExpectedDelta,
    pub passed: bool,
}

/// Structured result of a balance delta check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BalanceDeltaReport {
    pub rows: Vec<BalanceDeltaRow>,
}

impl BalanceDeltaReport {
    pub fn is_ok(&self) -> bool {
        self.rows.iter().all(|row| row.passed)
    }

    pub fn failures(&self) -> Vec<&BalanceDeltaRow> {
        self.rows.iter().filter(|row| !row.passed).collect()
    }

    /// Render the accounting reconciliation table.
    pub fn format_table(&self) -> String {
        let headers = [
            "Account",
            "Before",
            "After",
            "Observed Delta",
            "Expected Delta",
            "Status",
        ];
        let account_width = self
            .rows
            .iter()
            .map(|row| row.account.chars().count())
            .chain([headers[0].len()])
            .max()
            .unwrap_or(headers[0].len());
        let before_width = self
            .rows
            .iter()
            .map(|row| row.before.to_string().len())
            .chain([headers[1].len()])
            .max()
            .unwrap_or(headers[1].len());
        let after_width = self
            .rows
            .iter()
            .map(|row| row.after.to_string().len())
            .chain([headers[2].len()])
            .max()
            .unwrap_or(headers[2].len());
        let observed_width = self
            .rows
            .iter()
            .map(|row| row.observed.to_string().len() + 1)
            .chain([headers[3].len()])
            .max()
            .unwrap_or(headers[3].len());
        let expected_width = self
            .rows
            .iter()
            .map(|row| row.expected.to_string().chars().count())
            .chain([headers[4].len()])
            .max()
            .unwrap_or(headers[4].len());
        let status_width = headers[5].len();

        let divider = format!(
            "| {:-<aw$} | {:-<bw$} | {:-<aw2$} | {:-<ow$} | {:-<ew$} | {:-<sw$} |",
            "",
            "",
            "",
            "",
            "",
            "",
            aw = account_width,
            bw = before_width,
            aw2 = after_width,
            ow = observed_width,
            ew = expected_width,
            sw = status_width,
        );

        let mut out = String::new();
        out.push_str(&divider);
        out.push('\n');
        let _ = writeln!(
            out,
            "| {:<aw$} | {:>bw$} | {:>aw2$} | {:>ow$} | {:>ew$} | {:<sw$} |",
            headers[0],
            headers[1],
            headers[2],
            headers[3],
            headers[4],
            headers[5],
            aw = account_width,
            bw = before_width,
            aw2 = after_width,
            ow = observed_width,
            ew = expected_width,
            sw = status_width,
        );
        out.push_str(&divider);
        out.push('\n');
        for row in &self.rows {
            let observed = if row.observed == 0 {
                "0".to_string()
            } else {
                format!("{:+}", row.observed)
            };
            let _ = writeln!(
                out,
                "| {:<aw$} | {:>bw$} | {:>aw2$} | {:>ow$} | {:>ew$} | {:<sw$} |",
                row.account,
                row.before,
                row.after,
                observed,
                row.expected.to_string(),
                if row.passed { "OK" } else { "MISMATCH" },
                aw = account_width,
                bw = before_width,
                aw2 = after_width,
                ow = observed_width,
                ew = expected_width,
                sw = status_width,
            );
        }
        out.push_str(&divider);
        out.push('\n');
        out
    }
}

impl fmt::Display for BalanceDeltaReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.format_table())
    }
}

/// Captures pre-action token balances and checks observed deltas afterwards.
pub struct BalanceDeltaGuard<'a> {
    env: &'a Env,
    tokens: Vec<TokenTrack>,
}

impl<'a> BalanceDeltaGuard<'a> {
    pub fn new(env: &'a Env) -> Self {
        Self {
            env,
            tokens: Vec::new(),
        }
    }

    /// Snapshot the current balances of `accounts` for `token`.
    pub fn track<T>(mut self, token: &Address, accounts: impl IntoIterator<Item = T>) -> Self
    where
        T: IntoBalanceAccount,
    {
        self.add_track(token.clone(), None, accounts);
        self
    }

    /// Snapshot balances for `token` and give it a label for multi-token tables
    /// and macro selectors.
    pub fn track_named<T>(
        mut self,
        label: impl Into<String>,
        token: &Address,
        accounts: impl IntoIterator<Item = T>,
    ) -> Self
    where
        T: IntoBalanceAccount,
    {
        self.add_track(token.clone(), Some(label.into()), accounts);
        self
    }

    fn add_track<T>(
        &mut self,
        token: Address,
        label: Option<String>,
        accounts: impl IntoIterator<Item = T>,
    ) where
        T: IntoBalanceAccount,
    {
        let client = TokenClient::new(self.env, &token);
        let balances = accounts
            .into_iter()
            .map(|account| {
                let account = account.into_balance_account();
                let before = client.balance(&account.address);
                TrackedBalance { account, before }
            })
            .collect();
        self.tokens.push(TokenTrack {
            token,
            label,
            balances,
        });
    }

    /// The token label used in table rows.
    fn token_display(track: &TokenTrack) -> String {
        track
            .label
            .clone()
            .unwrap_or_else(|| format!("{:?}", track.token))
    }

    /// Assert deltas for the single tracked token.
    pub fn assert_single_deltas(&self, deltas: &[(&str, ExpectedDelta)]) -> BalanceDeltaReport {
        let track = match self.tokens.as_slice() {
            [only] => only,
            [] => panic!("assert_balance_delta! was called before any token was tracked"),
            many => panic!(
                "assert_balance_delta! has {} tracked tokens; name each token with `token => {{ .. }}`",
                many.len()
            ),
        };
        self.check_token(track, deltas, false)
    }

    /// Assert deltas across one or more tracked tokens and report every
    /// mismatched account in one reconciliation table.
    pub fn assert_expectations(
        &self,
        expectations: &[TokenDeltaExpectation],
    ) -> BalanceDeltaReport {
        let multiple = self.tokens.len() > 1;
        let mut rows = Vec::new();
        for expectation in expectations {
            let track = self
                .tokens
                .iter()
                .find(|track| {
                    expectation
                        .token
                        .matches(&track.token, track.label.as_deref())
                })
                .unwrap_or_else(|| {
                    panic!(
                        "No tracked token matches selector {:?}; tracked tokens: {}",
                        expectation.token,
                        self.tokens
                            .iter()
                            .map(Self::token_display)
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                });
            let deltas: Vec<(&str, ExpectedDelta)> = expectation
                .deltas
                .iter()
                .map(|(label, expected)| (label.as_str(), *expected))
                .collect();
            rows.extend(self.evaluate(track, &deltas, multiple).rows);
        }
        let report = BalanceDeltaReport { rows };
        self.finish(report)
    }

    fn check_token(
        &self,
        track: &TokenTrack,
        deltas: &[(&str, ExpectedDelta)],
        many_tokens: bool,
    ) -> BalanceDeltaReport {
        let report = self.evaluate(track, deltas, many_tokens);
        self.finish(report)
    }

    fn finish(&self, report: BalanceDeltaReport) -> BalanceDeltaReport {
        if !report.is_ok() {
            let failures = report.failures().len();
            panic!(
                "Balance delta mismatch: {failures} account(s) did not match the expected delta\n{}",
                report.format_table()
            );
        }
        report
    }

    fn evaluate(
        &self,
        track: &TokenTrack,
        deltas: &[(&str, ExpectedDelta)],
        many_tokens: bool,
    ) -> BalanceDeltaReport {
        let client = TokenClient::new(self.env, &track.token);
        let token_label = Self::token_display(track);
        let mut rows = Vec::with_capacity(deltas.len());
        for (label, expected) in deltas {
            let balance = track
                .balances
                .iter()
                .find(|balance| balance.account.label == *label)
                .unwrap_or_else(|| {
                    panic!(
                        "Account label {label:?} is not tracked for token {token_label}; tracked accounts: {}",
                        track
                            .balances
                            .iter()
                            .map(|balance| balance.account.label.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                });
            let after = client.balance(&balance.account.address);
            let observed = after - balance.before;
            let account = if many_tokens {
                format!("{token_label} / {}", balance.account.label)
            } else {
                balance.account.label.clone()
            };
            rows.push(BalanceDeltaRow {
                token: token_label.clone(),
                account,
                before: balance.before,
                after,
                observed,
                expected: *expected,
                passed: expected.matches(observed),
            });
        }
        BalanceDeltaReport { rows }
    }
}

/// Assert exact signed token balance deltas after a snapshot.
///
/// Create a [`BalanceDeltaGuard`] before the action, run the action, then call
/// this macro. Inside the block, each entry is `"label" => delta`, where delta
/// is a signed integer (`-100`, `+100`, `0`) or [`within(tol)`].
///
/// ```rust,ignore
/// use soroban_testkit_assert::balance_delta::{within, BalanceDeltaGuard};
/// use soroban_testkit_assert::assert_balance_delta;
///
/// let guard = BalanceDeltaGuard::new(&env)
///     .track(&token, [("alice", &alice), ("bob", &bob), ("pool", &pool)]);
///
/// client.swap(&alice, &bob, &1_000);
///
/// assert_balance_delta!(guard, {
///     "alice" => -1_000,
///     "bob" => +990,
///     "pool" => within(1),
/// });
/// ```
///
/// Multiple token contracts are checked in one table by naming each token:
///
/// ```rust,ignore
/// assert_balance_delta!(guard,
///     token_a => { "alice" => -100, "pool" => +100 },
///     token_b => { "alice" => +90, "pool" => -90 },
/// );
/// ```
#[macro_export]
macro_rules! assert_balance_delta {
    ($guard:expr, { $($label:literal => $(+)? $expect:expr),* $(,)? } $(,)?) => {
        $guard.assert_single_deltas(&[
            $(
                (
                    $label,
                    $crate::balance_delta::IntoExpectedDelta::into_expected_delta($expect),
                )
            ),*
        ])
    };
    ($guard:expr, $($token:expr => { $($label:literal => $(+)? $expect:expr),* $(,)? }),+ $(,)?) => {{
        let expectations = vec![
            $(
                $crate::balance_delta::expectation(
                    &$token,
                    &[
                        $(
                            (
                                $label,
                                $crate::balance_delta::IntoExpectedDelta::into_expected_delta($expect),
                            )
                        ),*
                    ],
                )
            ),+
        ];
        $guard.assert_expectations(&expectations)
    }};
}

#[cfg(test)]
mod tests {
    use super::*;
    use soroban_sdk::testutils::Address as _;
    use soroban_sdk::token::StellarAssetClient;
    use soroban_sdk::{contract, contractimpl, token, Address, Env};

    #[contract]
    pub struct SwapDesk;

    #[contractimpl]
    impl SwapDesk {
        pub fn split_fee(
            env: Env,
            token: Address,
            from: Address,
            to: Address,
            fee: Address,
            amount: i128,
        ) {
            from.require_auth();
            let client = token::Client::new(&env, &token);
            let fee_amount = amount / 100;
            client.transfer(&from, &fee, &fee_amount);
            client.transfer(&from, &to, &(amount - fee_amount));
        }

        pub fn swap(
            env: Env,
            token_a: Address,
            token_b: Address,
            trader: Address,
            pool: Address,
            amount_a: i128,
            amount_b: i128,
        ) {
            trader.require_auth();
            pool.require_auth();
            token::Client::new(&env, &token_a).transfer(&trader, &pool, &amount_a);
            token::Client::new(&env, &token_b).transfer(&pool, &trader, &amount_b);
        }

        pub fn noop() {}
    }

    fn setup() -> (Env, Address, Address, Address, Address, Address, Address) {
        let env = Env::default();
        env.mock_all_auths();
        let admin = Address::generate(&env);
        let alice = Address::generate(&env);
        let bob = Address::generate(&env);
        let pool = Address::generate(&env);
        let treasury = Address::generate(&env);
        let token_id = env.register_stellar_asset_contract_v2(admin).address();
        StellarAssetClient::new(&env, &token_id).mint(&alice, &10_000);
        let desk = env.register(SwapDesk, ());
        (env, desk, token_id, alice, bob, pool, treasury)
    }

    #[test]
    fn split_fee_checks_positive_negative_and_zero_deltas() {
        let (env, desk, token_id, alice, bob, _pool, treasury) = setup();
        let guard = BalanceDeltaGuard::new(&env).track(
            &token_id,
            [(&alice, "alice"), (&bob, "bob"), (&treasury, "treasury")],
        );

        SwapDeskClient::new(&env, &desk).split_fee(&token_id, &alice, &bob, &treasury, &1_000);

        let report = assert_balance_delta!(guard, {
            "alice" => -1_000,
            "bob" => +990,
            "treasury" => +10,
        });
        assert!(report.is_ok());
        assert_eq!(report.rows.len(), 3);
    }

    #[test]
    fn zero_change_passes_for_untouched_account() {
        let (env, desk, token_id, alice, bob, _pool, _treasury) = setup();
        let guard =
            BalanceDeltaGuard::new(&env).track(&token_id, [(&alice, "alice"), (&bob, "bob")]);

        SwapDeskClient::new(&env, &desk).noop();

        assert_balance_delta!(guard, {
            "alice" => 0,
            "bob" => 0,
        });
    }

    #[test]
    #[should_panic(expected = "Balance delta mismatch: 1 account(s)")]
    fn zero_change_failure_reports_table() {
        let (env, desk, token_id, alice, bob, _pool, treasury) = setup();
        let guard = BalanceDeltaGuard::new(&env).track(
            &token_id,
            [(&alice, "alice"), (&bob, "bob"), (&treasury, "treasury")],
        );

        SwapDeskClient::new(&env, &desk).split_fee(&token_id, &alice, &bob, &treasury, &1_000);

        assert_balance_delta!(guard, {
            "alice" => -1_000,
            "bob" => +990,
            "treasury" => 0,
        });
    }

    #[test]
    fn tolerance_accepts_within_band_and_rejects_outside() {
        let (env, desk, token_id, alice, bob, _pool, treasury) = setup();
        let guard = BalanceDeltaGuard::new(&env).track(
            &token_id,
            [(&alice, "alice"), (&bob, "bob"), (&treasury, "treasury")],
        );

        SwapDeskClient::new(&env, &desk).split_fee(&token_id, &alice, &bob, &treasury, &1_000);

        assert_balance_delta!(guard, {
            "alice" => within(1_000),
            "bob" => within(1_000),
            "treasury" => within(10),
        });
    }

    #[test]
    #[should_panic(expected = "MISMATCH")]
    fn tolerance_fails_on_delta_outside_bound() {
        let (env, desk, token_id, alice, bob, _pool, treasury) = setup();
        let guard = BalanceDeltaGuard::new(&env).track(
            &token_id,
            [(&alice, "alice"), (&bob, "bob"), (&treasury, "treasury")],
        );

        SwapDeskClient::new(&env, &desk).split_fee(&token_id, &alice, &bob, &treasury, &1_000);

        assert_balance_delta!(guard, {
            "alice" => within(5),
            "bob" => within(5),
            "treasury" => within(5),
        });
    }

    #[test]
    fn single_table_reports_all_mismatched_accounts() {
        let (env, desk, token_id, alice, bob, _pool, treasury) = setup();
        let guard = BalanceDeltaGuard::new(&env).track(
            &token_id,
            [(&alice, "alice"), (&bob, "bob"), (&treasury, "treasury")],
        );

        SwapDeskClient::new(&env, &desk).split_fee(&token_id, &alice, &bob, &treasury, &1_000);

        let message = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            assert_balance_delta!(guard, {
                "alice" => 0,
                "bob" => 0,
                "treasury" => 0,
            });
        }))
        .expect_err("expected mismatch");
        let text = message
            .downcast_ref::<String>()
            .cloned()
            .unwrap_or_else(|| format!("{message:?}"));
        assert!(text.contains("3 account(s)"));
        assert_eq!(text.matches("MISMATCH").count(), 3);
        assert!(text.contains("| Account"));
        assert!(text.contains("Observed Delta"));
    }

    #[test]
    fn multi_token_swap_reports_in_one_table() {
        let (env, desk, token_a, alice, bob, pool, treasury) = setup();
        let admin = Address::generate(&env);
        let token_b = env.register_stellar_asset_contract_v2(admin).address();
        StellarAssetClient::new(&env, &token_b).mint(&pool, &5_000);

        let guard = BalanceDeltaGuard::new(&env)
            .track_named("TokenA", &token_a, [(&alice, "alice"), (&pool, "pool")])
            .track_named("TokenB", &token_b, [(&alice, "alice"), (&pool, "pool")]);

        SwapDeskClient::new(&env, &desk).swap(&token_a, &token_b, &alice, &pool, &250, &100);

        let report = assert_balance_delta!(guard,
            token_a => { "alice" => -250, "pool" => +250 },
            token_b => { "alice" => +100, "pool" => -100 },
        );
        assert!(report.is_ok());
        assert_eq!(report.rows.len(), 4);
        let _ = (&bob, &treasury);
    }

    #[test]
    fn multi_token_selector_accepts_address_and_skips_other_tokens() {
        let (env, desk, token_a, alice, _bob, pool, _treasury) = setup();
        let admin = Address::generate(&env);
        let token_b = env.register_stellar_asset_contract_v2(admin).address();
        StellarAssetClient::new(&env, &token_b).mint(&pool, &5_000);

        let guard = BalanceDeltaGuard::new(&env)
            .track_named("TokenA", &token_a, [(&alice, "alice"), (&pool, "pool")])
            .track_named("TokenB", &token_b, [(&alice, "alice"), (&pool, "pool")]);

        SwapDeskClient::new(&env, &desk).swap(&token_a, &token_b, &alice, &pool, &250, &100);

        let report = guard.assert_expectations(&[expectation(
            &token_b,
            &[("alice", 100i128.into()), ("pool", (-100i128).into())],
        )]);
        assert!(report.is_ok());
        assert_eq!(report.rows.len(), 2);
    }

    #[test]
    fn table_header_has_required_columns() {
        let report = BalanceDeltaReport {
            rows: vec![BalanceDeltaRow {
                token: "T".to_string(),
                account: "alice".to_string(),
                before: 10,
                after: 15,
                observed: 5,
                expected: ExpectedDelta::Exact(5),
                passed: true,
            }],
        };
        let table = report.format_table();
        assert!(table.contains("| Account"));
        assert!(table.contains("| Before"));
        assert!(table.contains("| After"));
        assert!(table.contains("| Observed Delta"));
        assert!(table.contains("| Expected Delta"));
        assert!(table.contains("| Status"));
        assert!(table.contains("| OK"));
    }
}
