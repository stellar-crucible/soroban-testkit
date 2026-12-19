//! Which of a contract's `#[contracterror]` variants a test suite triggered.
//!
//! An [`ErrorCoverageMatrix`] is told the codes a contract declares, then fed
//! every contract error the tests observe. It counts the hits per variant, lists
//! the variants nothing reached, and fails a test below a minimum percentage.
//!
//! ```rust
//! use soroban_sdk::Error;
//! use soroban_testkit_core::error_coverage::ErrorCoverageMatrix;
//!
//! let mut matrix = ErrorCoverageMatrix::new("vault")
//!     .declare(1, "Paused")
//!     .declare(2, "SlippageExceeded");
//!
//! matrix.record_error(Error::from_contract_error(1));
//!
//! assert_eq!(matrix.coverage_percent(), 50.0);
//! assert_eq!(matrix.uncovered(), [(2, "SlippageExceeded")]);
//! matrix.assert_min_coverage(50.0);
//! println!("{}", matrix.to_markdown());
//! ```

use std::collections::BTreeMap;
use std::fmt::Write as _;

use serde::Serialize;
use soroban_sdk::{xdr::ScErrorType, Error, InvokeError};

/// One declared variant and how often it was observed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct VariantCoverage {
    pub code: u32,
    pub name: String,
    pub hits: u64,
}

/// A code that was observed but never declared.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct UndeclaredError {
    pub code: u32,
    pub hits: u64,
}

/// A snapshot of an [`ErrorCoverageMatrix`], serialisable as a CI artifact.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ErrorCoverageReport {
    pub contract: String,
    pub declared: usize,
    pub covered: usize,
    /// `covered / declared * 100`, or `100` when nothing is declared.
    pub coverage_percent: f64,
    /// Every declared variant, ordered by code.
    pub variants: Vec<VariantCoverage>,
    /// Observed codes the contract did not declare. They never count towards
    /// coverage.
    pub undeclared: Vec<UndeclaredError>,
}

/// Declared and observed `#[contracterror]` codes of one contract.
///
/// Use one matrix per contract: codes are only unique within a contract. The
/// Rust test harness has no end-of-suite hook, so to gate a whole suite either
/// drive its failure paths from one test, share a matrix behind a `Mutex`, or
/// [`merge`](Self::merge) the matrices of several helpers before asserting.
#[derive(Debug, Clone, Default)]
pub struct ErrorCoverageMatrix {
    contract: String,
    declared: BTreeMap<u32, String>,
    hits: BTreeMap<u32, u64>,
}

impl ErrorCoverageMatrix {
    /// An empty matrix for the contract named `contract`.
    pub fn new(contract: impl Into<String>) -> Self {
        Self {
            contract: contract.into(),
            ..Self::default()
        }
    }

    /// Declare that the contract can raise `code`, known as `name`. Declaring a
    /// code again renames it and keeps its hits.
    pub fn declare(mut self, code: u32, name: impl Into<String>) -> Self {
        self.declared.insert(code, name.into());
        self
    }

    /// Declare several variants at once.
    pub fn declare_all<N: Into<String>>(
        mut self,
        variants: impl IntoIterator<Item = (u32, N)>,
    ) -> Self {
        for (code, name) in variants {
            self.declared.insert(code, name.into());
        }
        self
    }

    /// Count one observation of the contract error `code`.
    pub fn record(&mut self, code: u32) {
        let hits = self.hits.entry(code).or_insert(0);
        *hits = hits.saturating_add(1);
    }

    /// Count an error value, such as a `#[contracterror]` variant converted
    /// with `.into()`. Returns the code, or `None` for a host error, which is
    /// not counted.
    pub fn record_error(&mut self, error: impl Into<Error>) -> Option<u32> {
        let error: Error = error.into();
        if !error.is_type(ScErrorType::Contract) {
            return None;
        }
        self.record(error.get_code());
        Some(error.get_code())
    }

    /// Count the contract error in the result of a generated `try_*` client
    /// call. Successful calls, host errors and aborts are not counted.
    pub fn record_outcome<T, C, E>(
        &mut self,
        outcome: &Result<Result<T, C>, Result<E, InvokeError>>,
    ) -> Option<u32>
    where
        E: Clone + Into<Error>,
    {
        match outcome {
            Err(Ok(error)) => self.record_error(error.clone()),
            Err(Err(InvokeError::Contract(code))) => {
                self.record(*code);
                Some(*code)
            }
            _ => None,
        }
    }

    /// Count the error a panic message reports, as `Error(Contract, #code)`.
    ///
    /// Only the first occurrence counts: it is the headline of a `HostError`,
    /// and the event log that follows repeats it and may mention errors that
    /// other contracts raised.
    pub fn record_message(&mut self, message: &str) -> Option<u32> {
        let (_, rest) = message.split_once("Error(Contract, #")?;
        let (digits, _) = rest.split_once(')')?;
        let code = digits.parse().ok()?;
        self.record(code);
        Some(code)
    }

    /// Add the declarations and hits of `other` to this matrix.
    pub fn merge(&mut self, other: &ErrorCoverageMatrix) {
        for (code, name) in &other.declared {
            self.declared.entry(*code).or_insert_with(|| name.clone());
        }
        for (code, count) in &other.hits {
            let hits = self.hits.entry(*code).or_insert(0);
            *hits = hits.saturating_add(*count);
        }
    }

    /// How many times `code` was observed, declared or not.
    pub fn hits(&self, code: u32) -> u64 {
        self.hits.get(&code).copied().unwrap_or(0)
    }

    /// Declared variants nothing triggered, ordered by code.
    pub fn uncovered(&self) -> Vec<(u32, &str)> {
        self.declared
            .iter()
            .filter(|(code, _)| self.hits(**code) == 0)
            .map(|(code, name)| (*code, name.as_str()))
            .collect()
    }

    /// The share of declared variants observed at least once, `0.0..=100.0`.
    /// A matrix that declares nothing reads as `100.0`.
    pub fn coverage_percent(&self) -> f64 {
        if self.declared.is_empty() {
            return 100.0;
        }
        let covered = self.declared.len() - self.uncovered().len();
        covered as f64 * 100.0 / self.declared.len() as f64
    }

    /// The current state as data.
    pub fn report(&self) -> ErrorCoverageReport {
        ErrorCoverageReport {
            contract: self.contract.clone(),
            declared: self.declared.len(),
            covered: self.declared.len() - self.uncovered().len(),
            coverage_percent: self.coverage_percent(),
            variants: self
                .declared
                .iter()
                .map(|(code, name)| VariantCoverage {
                    code: *code,
                    name: name.clone(),
                    hits: self.hits(*code),
                })
                .collect(),
            undeclared: self
                .hits
                .iter()
                .filter(|(code, _)| !self.declared.contains_key(code))
                .map(|(code, hits)| UndeclaredError {
                    code: *code,
                    hits: *hits,
                })
                .collect(),
        }
    }

    /// The report as pretty-printed JSON.
    pub fn to_json_string(&self) -> String {
        // Strings, integers and a finite percentage cannot fail to serialise.
        serde_json::to_string_pretty(&self.report()).unwrap_or_default()
    }

    /// The report as GitHub-flavoured Markdown.
    pub fn to_markdown(&self) -> String {
        let report = self.report();
        let mut out = format!(
            "### Contract error coverage: {}\n\n{}/{} declared variant(s) covered ({:.1}%).\n",
            cell(&report.contract),
            report.covered,
            report.declared,
            report.coverage_percent
        );
        if !report.variants.is_empty() {
            out.push_str(
                "\n| Code | Variant | Hits | Status |\n|------|---------|------|--------|\n",
            );
            for variant in &report.variants {
                let status = if variant.hits == 0 {
                    "uncovered"
                } else {
                    "covered"
                };
                let _ = writeln!(
                    out,
                    "| {} | {} | {} | {status} |",
                    variant.code,
                    cell(&variant.name),
                    variant.hits
                );
            }
        }
        if !report.undeclared.is_empty() {
            out.push_str("\nUndeclared codes observed:\n\n");
            for error in &report.undeclared {
                let _ = writeln!(out, "- `#{}` ({} hit(s))", error.code, error.hits);
            }
        }
        out
    }

    /// Fail unless at least `min_percent` of the declared variants were
    /// observed. Also fails when nothing is declared, so that a gate cannot
    /// pass by checking nothing.
    #[track_caller]
    pub fn assert_min_coverage(&self, min_percent: f64) {
        assert!(
            !self.declared.is_empty(),
            "ErrorCoverageMatrix: no error variants are declared for `{}`",
            self.contract
        );
        let percent = self.coverage_percent();
        assert!(
            percent >= min_percent,
            "Contract error coverage below minimum threshold: {percent:.1}% < {min_percent:.1}%\n\n{}",
            self.to_markdown()
        );
    }
}

fn cell(text: &str) -> String {
    text.replace('|', "\\|").replace(['\n', '\r'], " ")
}

#[cfg(test)]
mod tests {
    use super::ErrorCoverageMatrix;
    use soroban_sdk::{contract, contracterror, contractimpl, panic_with_error, Env, Error};

    #[contracterror]
    #[derive(Copy, Clone, Debug, Eq, PartialEq)]
    #[repr(u32)]
    pub enum VaultError {
        Paused = 1,
        SlippageExceeded = 2,
        InvalidOracle = 3,
    }

    #[contract]
    pub struct Vault;

    #[contractimpl]
    impl Vault {
        pub fn check(_env: Env, code: u32) -> Result<(), VaultError> {
            match code {
                1 => Err(VaultError::Paused),
                2 => Err(VaultError::SlippageExceeded),
                3 => Err(VaultError::InvalidOracle),
                _ => Ok(()),
            }
        }

        pub fn trap(env: Env) {
            panic_with_error!(&env, VaultError::Paused);
        }
    }

    fn matrix() -> ErrorCoverageMatrix {
        ErrorCoverageMatrix::new("vault").declare_all([
            (VaultError::Paused as u32, "Paused"),
            (VaultError::SlippageExceeded as u32, "SlippageExceeded"),
            (VaultError::InvalidOracle as u32, "InvalidOracle"),
        ])
    }

    #[test]
    fn a_fully_covered_contract_reports_hit_counts_from_real_calls() {
        let env = Env::default();
        let client = VaultClient::new(&env, &env.register(Vault, ()));
        let mut matrix = matrix();

        for code in [0, 1, 2, 3, 3] {
            matrix.record_outcome(&client.try_check(&code));
        }

        assert_eq!(matrix.hits(1), 1);
        assert_eq!(matrix.hits(2), 1);
        assert_eq!(matrix.hits(3), 2);
        assert_eq!(matrix.coverage_percent(), 100.0);
        assert!(matrix.uncovered().is_empty());
        assert!(matrix.report().undeclared.is_empty());
        matrix.assert_min_coverage(100.0);
    }

    #[test]
    fn a_partially_covered_contract_lists_the_untouched_variants() {
        let mut matrix = matrix();
        matrix.record(1);

        assert_eq!(
            matrix.uncovered(),
            [(2, "SlippageExceeded"), (3, "InvalidOracle")]
        );
        let report = matrix.report();
        assert_eq!((report.covered, report.declared), (1, 3));
        matrix.assert_min_coverage(30.0);

        let markdown = matrix.to_markdown();
        assert!(markdown.contains("1/3 declared variant(s) covered (33.3%)"));
        assert!(markdown.contains("| 1 | Paused | 1 | covered |"));
        assert!(markdown.contains("| 3 | InvalidOracle | 0 | uncovered |"));

        let json: serde_json::Value = serde_json::from_str(&matrix.to_json_string()).unwrap();
        assert_eq!(json["contract"], "vault");
        assert_eq!(json["variants"][1]["name"], "SlippageExceeded");
        assert_eq!(json["variants"][1]["hits"], 0);
    }

    #[test]
    fn undeclared_codes_are_reported_and_do_not_count_as_coverage() {
        let mut matrix = matrix();
        assert_eq!(
            matrix.record_error(Error::from_contract_error(99)),
            Some(99)
        );

        assert_eq!(matrix.coverage_percent(), 0.0);
        assert_eq!(matrix.hits(99), 1);
        let report = matrix.report();
        assert_eq!(report.undeclared.len(), 1);
        assert_eq!(report.undeclared[0].code, 99);
        assert!(matrix.to_markdown().contains("- `#99` (1 hit(s))"));
    }

    #[test]
    fn a_panicking_call_is_counted_once_from_its_message() {
        let env = Env::default();
        let client = VaultClient::new(&env, &env.register(Vault, ()));
        let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| client.trap()))
            .expect_err("trap always panics");
        let message = panic.downcast_ref::<String>().expect("a formatted message");
        let mut matrix = matrix();

        assert_eq!(matrix.record_message(message), Some(1));
        assert_eq!(matrix.hits(1), 1);
        assert_eq!(matrix.record_message("index out of bounds"), None);
    }

    #[test]
    fn host_errors_are_not_counted() {
        let mut matrix = matrix();
        let host = Error::from_type_and_code(
            soroban_sdk::xdr::ScErrorType::Storage,
            soroban_sdk::xdr::ScErrorCode::MissingValue,
        );

        assert_eq!(matrix.record_error(host), None);
        assert!(matrix.report().undeclared.is_empty());
    }

    #[test]
    fn merging_adds_hits_from_another_matrix() {
        let mut first = matrix();
        first.record(1);
        let mut second = matrix();
        second.record(1);
        second.record(2);

        first.merge(&second);

        assert_eq!((first.hits(1), first.hits(2)), (2, 1));
    }

    #[test]
    #[should_panic(expected = "below minimum threshold: 33.3% < 80.0%")]
    fn coverage_under_the_minimum_fails() {
        let mut matrix = matrix();
        matrix.record(1);
        matrix.assert_min_coverage(80.0);
    }

    #[test]
    #[should_panic(expected = "no error variants are declared")]
    fn a_gate_over_nothing_fails() {
        ErrorCoverageMatrix::new("empty").assert_min_coverage(0.0);
    }
}
