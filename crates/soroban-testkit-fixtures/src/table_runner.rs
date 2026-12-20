//! Declarative table-driven scenario runner for Soroban integration tests.
//!
//! [`TableTestRunner`] loads [`TestCaseSpec`] rows from JSON, executes every
//! case in its own [`TestContext`], verifies expected success or contract error
//! codes, and collects all failures into one [`TableTestReport`] instead of
//! aborting on the first mismatch.

use std::panic::{catch_unwind, AssertUnwindSafe};

use serde::{Deserialize, Serialize};

use crate::builder::TestContextBuilder;
use crate::TestContext;

/// One declarative test row.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct TestCaseSpec {
    pub name: String,
    #[serde(default)]
    pub setup_state: Option<serde_json::Value>,
    #[serde(default)]
    pub caller: Option<String>,
    #[serde(default)]
    pub args: Vec<i128>,
    #[serde(default)]
    pub expect_ok: bool,
    #[serde(default)]
    pub expect_err_code: Option<u32>,
    #[serde(default)]
    pub max_cpu: Option<u64>,
}

/// What a case's contract call produced.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CaseOutcome {
    Ok,
    ContractError(u32),
    HostError(String),
}

/// Result of one table row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CaseResult {
    pub name: String,
    pub passed: bool,
    pub detail: String,
    pub cpu_instructions: Option<u64>,
}

/// Unified summary over every executed row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TableTestReport {
    pub results: Vec<CaseResult>,
}

impl TableTestReport {
    pub fn passed(&self) -> bool {
        self.results.iter().all(|result| result.passed)
    }

    pub fn failed_count(&self) -> usize {
        self.results.iter().filter(|result| !result.passed).count()
    }

    pub fn failures(&self) -> Vec<&CaseResult> {
        self.results.iter().filter(|r| !r.passed).collect()
    }

    /// Human-readable summary listing every case.
    pub fn render(&self) -> String {
        let mut out = String::new();
        for result in &self.results {
            let status = if result.passed { "PASS" } else { "FAIL" };
            out.push_str(&format!("[{status}] {}: {}\n", result.name, result.detail));
        }
        out.push_str(&format!(
            "{} cases, {} passed, {} failed\n",
            self.results.len(),
            self.results.len() - self.failed_count(),
            self.failed_count()
        ));
        out
    }

    #[track_caller]
    pub fn assert_pass(&self) {
        assert!(self.passed(), "table test failures:\n{}", self.render());
    }
}

/// Loads and runs declarative test cases in isolated contexts.
#[derive(Clone, Debug, Default)]
pub struct TableTestRunner {
    cases: Vec<TestCaseSpec>,
    name_prefix: Option<String>,
}

impl TableTestRunner {
    pub fn new(cases: Vec<TestCaseSpec>) -> Self {
        Self {
            cases,
            name_prefix: None,
        }
    }

    /// Parses a JSON array of cases, or an object with a `cases` array.
    pub fn from_json(json: &str) -> Result<Self, String> {
        let value: serde_json::Value =
            serde_json::from_str(json).map_err(|error| format!("invalid case JSON: {error}"))?;
        let parsed: Result<Vec<TestCaseSpec>, String> = match value {
            serde_json::Value::Array(items) => {
                serde_json::from_value(serde_json::Value::Array(items))
                    .map_err(|error| format!("invalid case spec: {error}"))
            }
            serde_json::Value::Object(mut object) => match object.remove("cases") {
                Some(cases) => serde_json::from_value(cases)
                    .map_err(|error| format!("invalid case spec: {error}")),
                None => Err("expected an array or an object with a `cases` array".to_string()),
            },
            _ => Err("expected an array or an object with a `cases` array".to_string()),
        };
        let cases = parsed?;
        Ok(Self::new(cases))
    }

    /// Only runs cases whose name starts with `prefix`.
    pub fn filter_prefix(&mut self, prefix: impl Into<String>) -> &mut Self {
        self.name_prefix = Some(prefix.into());
        self
    }

    pub fn cases(&self) -> &[TestCaseSpec] {
        &self.cases
    }

    /// Executes every selected case in its own mocked [`TestContext`].
    pub fn run<F>(&self, mut execute: F) -> TableTestReport
    where
        F: FnMut(&TestContext, &TestCaseSpec) -> CaseOutcome,
    {
        let mut results = Vec::new();
        for case in &self.cases {
            if let Some(prefix) = &self.name_prefix {
                if !case.name.starts_with(prefix) {
                    continue;
                }
            }
            let mut ctx = TestContextBuilder::new().with_users(1).build();
            if let Some(setup) = &case.setup_state {
                if let Some(timestamp) = setup.get("timestamp").and_then(|value| value.as_u64()) {
                    ctx.set_timestamp(timestamp);
                }
                if let Some(sequence) = setup.get("sequence").and_then(|value| value.as_u64()) {
                    ctx.advance_ledger(sequence as u32);
                }
            }

            let outcome = catch_unwind(AssertUnwindSafe(|| execute(&ctx, case)));
            let (mut passed, mut detail, cpu) = match outcome {
                Ok(actual) => {
                    let cpu = ctx.env.cost_estimate().budget().cpu_instruction_cost();
                    let (passed, detail) = verify(case, &actual);
                    (passed, detail, Some(cpu))
                }
                Err(payload) => {
                    let message = if let Some(text) = payload.downcast_ref::<&str>() {
                        (*text).to_string()
                    } else if let Some(text) = payload.downcast_ref::<String>() {
                        text.clone()
                    } else {
                        "panicked".to_string()
                    };
                    (false, format!("executor panicked: {message}"), None)
                }
            };
            if passed {
                if let (Some(max_cpu), Some(cpu)) = (case.max_cpu, cpu) {
                    if cpu > max_cpu {
                        passed = false;
                        detail = format!("CPU {cpu} exceeded max_cpu {max_cpu}");
                    } else {
                        detail.push_str(&format!(" (cpu {cpu})"));
                    }
                }
            }
            results.push(CaseResult {
                name: case.name.clone(),
                passed,
                detail,
                cpu_instructions: cpu,
            });
        }
        TableTestReport { results }
    }
}

fn verify(case: &TestCaseSpec, actual: &CaseOutcome) -> (bool, String) {
    if let Some(expected_code) = case.expect_err_code {
        match actual {
            CaseOutcome::ContractError(code) if *code == expected_code => (
                true,
                format!("returned expected error code {expected_code}"),
            ),
            CaseOutcome::ContractError(code) => (
                false,
                format!("expected error code {expected_code}, got {code}"),
            ),
            CaseOutcome::Ok => (
                false,
                format!("expected error code {expected_code}, but the call succeeded"),
            ),
            CaseOutcome::HostError(error) => (
                false,
                format!("expected contract error {expected_code}, got host error {error}"),
            ),
        }
    } else if case.expect_ok {
        match actual {
            CaseOutcome::Ok => (true, "succeeded as expected".to_string()),
            CaseOutcome::ContractError(code) => (
                false,
                format!("expected success, got contract error {code}"),
            ),
            CaseOutcome::HostError(error) => {
                (false, format!("expected success, got host error {error}"))
            }
        }
    } else {
        // Default expectation when neither flag is set: success.
        match actual {
            CaseOutcome::Ok => (true, "succeeded as expected".to_string()),
            _ => (false, format!("expected success, got {actual:?}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use soroban_sdk::testutils::Address as _;
    use soroban_sdk::{contract, contracterror, contractimpl, Address, Env};

    #[contracterror]
    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    #[repr(u32)]
    pub enum TableError {
        Insufficient = 7,
    }

    #[contract]
    pub struct TableContract;

    #[contractimpl]
    impl TableContract {
        pub fn add(_env: Env, a: i128, b: i128) -> i128 {
            a + b
        }

        pub fn withdraw(_env: Env, amount: i128) -> Result<(), TableError> {
            if amount > 100 {
                Err(TableError::Insufficient)
            } else {
                Ok(())
            }
        }
    }

    fn run_table(cases: Vec<TestCaseSpec>) -> TableTestReport {
        let runner = TableTestRunner::new(cases);
        runner.run(|ctx, case| {
            let id = ctx.env.register(TableContract, ());
            let _admin = Address::generate(&ctx.env);
            let client = TableContractClient::new(&ctx.env, &id);
            match case.name.as_str() {
                name if name.starts_with("add") => {
                    let a = case.args.first().copied().unwrap_or(0);
                    let b = case.args.get(1).copied().unwrap_or(0);
                    match client.try_add(&a, &b) {
                        Ok(Ok(_)) => CaseOutcome::Ok,
                        Ok(Err(error)) => CaseOutcome::HostError(format!("{error:?}")),
                        Err(Ok(error)) => CaseOutcome::HostError(format!("{error:?}")),
                        Err(Err(error)) => CaseOutcome::HostError(format!("{error:?}")),
                    }
                }
                _ => {
                    let amount = case.args.first().copied().unwrap_or(0);
                    map_withdraw(client.try_withdraw(&amount))
                }
            }
        })
    }

    fn map_withdraw<T, E: std::fmt::Debug, F: std::fmt::Debug>(
        result: Result<Result<T, E>, Result<TableError, F>>,
    ) -> CaseOutcome {
        match result {
            Ok(Ok(_)) => CaseOutcome::Ok,
            Err(Ok(error)) => CaseOutcome::ContractError(error as u32),
            Ok(Err(error)) => CaseOutcome::HostError(format!("{error:?}")),
            Err(Err(error)) => CaseOutcome::HostError(format!("{error:?}")),
        }
    }

    fn spec(name: &str, args: Vec<i128>) -> TestCaseSpec {
        TestCaseSpec {
            name: name.to_string(),
            setup_state: None,
            caller: None,
            args,
            expect_ok: false,
            expect_err_code: None,
            max_cpu: None,
        }
    }

    #[test]
    fn runs_ten_case_table_with_pass_and_expected_errors() {
        let mut cases = Vec::new();
        for value in 0..5 {
            let mut case = spec(&format!("add_{value}"), vec![value, value]);
            case.expect_ok = true;
            cases.push(case);
        }
        for amount in [101, 150, 200, 500, 1000] {
            let mut case = spec(&format!("withdraw_{amount}"), vec![amount]);
            case.expect_err_code = Some(TableError::Insufficient as u32);
            cases.push(case);
        }
        let mut setup = spec("add_after_setup", vec![2, 3]);
        setup.expect_ok = true;
        setup.setup_state = Some(serde_json::json!({"timestamp": 1_000, "sequence": 5}));
        cases.push(setup);

        let report = run_table(cases);
        assert_eq!(report.results.len(), 11);
        report.assert_pass();
        assert!(report.render().contains("PASS"));
    }

    #[test]
    fn mismatch_failures_are_collected_instead_of_aborting() {
        let mut cases = vec![
            spec("add_ok", vec![1, 2]),
            spec("add_wrong_expectation", vec![1, 2]),
            spec("withdraw_ok", vec![50]),
        ];
        cases[0].expect_ok = true;
        cases[1].expect_err_code = Some(7);
        cases[2].expect_err_code = Some(7);

        let report = run_table(cases);
        assert_eq!(report.failed_count(), 2);
        assert!(!report.passed());
        let rendered = report.render();
        assert!(rendered.contains("expected error code 7"));
        assert!(rendered.contains("FAIL"));
    }

    #[test]
    fn json_parsing_and_prefix_filtering() {
        let json = r#"[
            {"name":"fast/a","args":[1,2],"expect_ok":true},
            {"name":"fast/b","args":[101],"expect_err_code":7},
            {"name":"slow/c","args":[0],"expect_ok":true}
        ]"#;
        let mut runner = TableTestRunner::from_json(json).unwrap();
        assert_eq!(runner.cases().len(), 3);
        runner.filter_prefix("fast/");
        let report = run_table_from(runner);
        assert_eq!(report.results.len(), 2);
        report.assert_pass();
    }

    fn run_table_from(runner: TableTestRunner) -> TableTestReport {
        runner.run(|ctx, case| {
            let id = ctx.env.register(TableContract, ());
            let client = TableContractClient::new(&ctx.env, &id);
            if case.name.ends_with("b") {
                map_withdraw(client.try_withdraw(&case.args[0]))
            } else {
                let _ = client.try_add(&1, &2);
                CaseOutcome::Ok
            }
        })
    }
}
