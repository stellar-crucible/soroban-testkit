//! Cross-contract invocation order and depth assertions.
//!
//! [`CallTraceMatcher`] checks a [`CallTracer`] trace against expected
//! `(contract, method)` steps. It can require the exact call order, a
//! subsequence of calls, a maximum depth per frame and the absence of forbidden
//! callees. On failure it prints the expected and observed call trees side by
//! side.

use std::fmt;
use std::fmt::Write as _;

use soroban_testkit_core::tracer::{CallTracer, TraceFrame};

/// One expected call in a trace pattern.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallStep {
    /// Contract label, as given to [`CallTracer::with_label`].
    pub contract: String,
    /// Function name on the contract.
    pub method: String,
    /// Deepest nesting level this call may have.
    pub max_depth: Option<u32>,
}

impl CallStep {
    /// A call to `contract::method` with no per-step depth cap.
    pub fn new(contract: impl Into<String>, method: impl Into<String>) -> Self {
        Self {
            contract: contract.into(),
            method: method.into(),
            max_depth: None,
        }
    }

    /// Limit this call to nesting level `max_depth` or shallower.
    pub fn with_max_depth(mut self, max_depth: u32) -> Self {
        self.max_depth = Some(max_depth);
        self
    }

    fn matches_name(&self, name: &str) -> bool {
        let contract = self.contract.as_str();
        let method = self.method.as_str();
        let want = if method == "*" {
            format!("{contract}::")
        } else {
            format!("{contract}::{method}")
        };
        if method == "*" {
            name.starts_with(&want)
        } else if contract == "*" {
            name.split_once("::").is_some_and(|(_, m)| m == method)
        } else {
            name == want
        }
    }

    fn matches(&self, tracer: &CallTracer, frame: &TraceFrame) -> bool {
        self.matches_name(&tracer.call_name(frame))
            && self.max_depth.is_none_or(|cap| frame.depth <= cap)
    }

    fn render(&self) -> String {
        let base = format!("{}::{}", self.contract, self.method);
        match self.max_depth {
            Some(cap) => format!("{base} (max_depth={cap})"),
            None => base,
        }
    }
}

/// How observed calls must relate to the expected steps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TraceMatchMode {
    /// Every observed call equals the expected call at the same position.
    ExactOrder,
    /// The expected steps appear in order, possibly with other calls between.
    ContainsSubsequence,
}

/// Why a trace did not match, with both trees rendered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraceMismatch {
    /// Short explanation of the first mismatch.
    pub reason: String,
    /// Expected call tree.
    pub expected: String,
    /// Observed call tree.
    pub observed: String,
}

impl fmt::Display for TraceMismatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "call trace mismatch: {}", self.reason)?;
        let expected: Vec<&str> = self.expected.lines().collect();
        let observed: Vec<&str> = self.observed.lines().collect();
        let width = expected.iter().map(|l| l.len()).max().unwrap_or(0);
        writeln!(f, "  {:<width$} | observed", "expected")?;
        writeln!(f, "  {:-<width$}-+-{}", "", "-".repeat(32.max(width)))?;
        for index in 0..expected.len().max(observed.len()) {
            let left = expected.get(index).copied().unwrap_or("");
            let right = observed.get(index).copied().unwrap_or("");
            writeln!(f, "  {left:<width$} | {right}")?;
        }
        Ok(())
    }
}

impl std::error::Error for TraceMismatch {}

/// Matcher for a [`CallTracer`] call tree.
pub struct CallTraceMatcher<'a> {
    tracer: &'a CallTracer,
    steps: Vec<CallStep>,
    forbidden: Vec<CallStep>,
    global_max_depth: Option<u32>,
    mode: TraceMatchMode,
}

impl<'a> CallTraceMatcher<'a> {
    /// Start a matcher over `tracer`.
    pub fn new(tracer: &'a CallTracer) -> Self {
        Self {
            tracer,
            steps: Vec::new(),
            forbidden: Vec::new(),
            global_max_depth: None,
            mode: TraceMatchMode::ExactOrder,
        }
    }

    /// Expect a call to `contract::method`.
    pub fn expect(mut self, contract: impl Into<String>, method: impl Into<String>) -> Self {
        self.steps.push(CallStep::new(contract, method));
        self
    }

    /// Expect a call to `contract::method` at depth `max_depth` or shallower.
    pub fn expect_with_max_depth(
        mut self,
        contract: impl Into<String>,
        method: impl Into<String>,
        max_depth: u32,
    ) -> Self {
        self.steps
            .push(CallStep::new(contract, method).with_max_depth(max_depth));
        self
    }

    /// Fail if any frame calls `contract::method` (`*` matches any method).
    pub fn forbid(mut self, contract: impl Into<String>, method: impl Into<String>) -> Self {
        self.forbidden.push(CallStep::new(contract, method));
        self
    }

    /// Fail if the call tree nests deeper than `max_depth`.
    pub fn max_call_depth(mut self, max_depth: u32) -> Self {
        self.global_max_depth = Some(max_depth);
        self
    }

    /// Require the expected calls to match the observed calls one for one.
    pub fn exact_order(mut self) -> Self {
        self.mode = TraceMatchMode::ExactOrder;
        self
    }

    /// Require the expected calls to appear in order among observed calls.
    pub fn contains_subsequence(mut self) -> Self {
        self.mode = TraceMatchMode::ContainsSubsequence;
        self
    }

    /// Check the trace and return the mismatch, if any.
    pub fn check(&self) -> Result<(), TraceMismatch> {
        let frames = self.tracer.frames();

        for frame in &frames {
            for banned in &self.forbidden {
                if banned.matches(self.tracer, frame) {
                    return Err(self.mismatch(format!(
                        "forbidden callee {} was invoked (depth {})",
                        banned.render(),
                        frame.depth
                    )));
                }
            }
        }

        if let Some(cap) = self.global_max_depth {
            if self.tracer.depth() > cap {
                return Err(self.mismatch(format!(
                    "call depth {} exceeded the cap {cap}",
                    self.tracer.depth()
                )));
            }
        }

        for (index, step) in self.steps.iter().enumerate() {
            if let Some(cap) = step.max_depth {
                let found = frames.iter().find(|frame| {
                    step.matches_name(&self.tracer.call_name(frame)) && frame.depth > cap
                });
                if let Some(frame) = found {
                    return Err(self.mismatch(format!(
                        "expected call #{} {} at depth <= {cap}, observed at depth {}",
                        index + 1,
                        step.render(),
                        frame.depth
                    )));
                }
            }
        }

        match self.mode {
            TraceMatchMode::ExactOrder => {
                if frames.len() != self.steps.len() {
                    return Err(self.mismatch(format!(
                        "expected {} call(s), observed {}",
                        self.steps.len(),
                        frames.len()
                    )));
                }
                for (index, (step, frame)) in self.steps.iter().zip(frames.iter()).enumerate() {
                    if !step.matches(self.tracer, frame) {
                        return Err(self.mismatch(format!(
                            "call #{} expected {}, observed {}",
                            index + 1,
                            step.render(),
                            self.tracer.call_name(frame)
                        )));
                    }
                }
            }
            TraceMatchMode::ContainsSubsequence => {
                let mut cursor = 0usize;
                for step in &self.steps {
                    let found = frames[cursor..]
                        .iter()
                        .position(|frame| step.matches(self.tracer, frame));
                    match found {
                        Some(offset) => cursor += offset + 1,
                        None => {
                            let observed = frames
                                .iter()
                                .map(|f| self.tracer.call_name(f))
                                .collect::<Vec<_>>()
                                .join(", ");
                            return Err(self.mismatch(format!(
                                "expected subsequence call {} was not observed after position {cursor} (observed: {observed})",
                                step.render()
                            )));
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// Panic with the tree diff when the trace does not match.
    #[track_caller]
    pub fn assert_matches(&self) {
        if let Err(mismatch) = self.check() {
            panic!("{mismatch}");
        }
    }

    fn mismatch(&self, reason: impl Into<String>) -> TraceMismatch {
        TraceMismatch {
            reason: reason.into(),
            expected: self.render_expected(),
            observed: self.tracer.render_ascii(),
        }
    }

    fn render_expected(&self) -> String {
        let mut out = String::new();
        if self.steps.is_empty() {
            out.push_str("(no calls expected)\n");
        }
        for step in &self.steps {
            let _ = writeln!(out, "{}", step.render());
        }
        out
    }
}

/// Check that the observed calls equal `expected` in order.
pub fn check_call_trace_exact(
    tracer: &CallTracer,
    expected: &[(&str, &str)],
) -> Result<(), TraceMismatch> {
    let mut matcher = CallTraceMatcher::new(tracer).exact_order();
    for (contract, method) in expected {
        matcher = matcher.expect(*contract, *method);
    }
    matcher.check()
}

/// Check that the observed calls contain `expected` as an ordered subsequence.
pub fn check_call_trace_contains(
    tracer: &CallTracer,
    expected: &[(&str, &str)],
) -> Result<(), TraceMismatch> {
    let mut matcher = CallTraceMatcher::new(tracer).contains_subsequence();
    for (contract, method) in expected {
        matcher = matcher.expect(*contract, *method);
    }
    matcher.check()
}

/// Assert the call trace matches an exact ordered list of `(contract, method)`
/// pairs, or contains them as a subsequence.
///
/// ```
/// # use soroban_testkit_assert::assert_call_trace_matches;
/// # use soroban_testkit_core::CallTracer;
/// # fn example(trace: &CallTracer) {
/// assert_call_trace_matches!(trace, exact_order: [
///     "router" => "swap",
///     "pool" => "swap",
/// ]);
/// # }
/// ```
#[macro_export]
macro_rules! assert_call_trace_matches {
    ($trace:expr, exact_order: [$($contract:expr => $method:expr),* $(,)?]) => {{
        let mut matcher = $crate::trace::CallTraceMatcher::new($trace).exact_order();
        $(matcher = matcher.expect($contract, $method);)*
        matcher.assert_matches();
    }};
    ($trace:expr, contains_subsequence: [$($contract:expr => $method:expr),* $(,)?]) => {{
        let mut matcher = $crate::trace::CallTraceMatcher::new($trace).contains_subsequence();
        $(matcher = matcher.expect($contract, $method);)*
        matcher.assert_matches();
    }};
    ($trace:expr, [$($contract:expr => $method:expr),* $(,)?]) => {{
        let mut matcher = $crate::trace::CallTraceMatcher::new($trace).exact_order();
        $(matcher = matcher.expect($contract, $method);)*
        matcher.assert_matches();
    }};
    ($matcher:expr) => {{
        $matcher.assert_matches();
    }};
}

#[cfg(test)]
mod tests {
    use super::*;
    use soroban_sdk::{contract, contractimpl, Address, Env, IntoVal, Symbol};
    use soroban_testkit_core::tracer::CallTracer;

    #[contract]
    pub struct Leaf;

    #[contractimpl]
    impl Leaf {
        pub fn ping(_env: Env) -> u32 {
            1
        }
    }

    #[contract]
    pub struct Mid;

    #[contractimpl]
    impl Mid {
        pub fn relay(env: Env, leaf: Address) -> u32 {
            env.invoke_contract::<u32>(&leaf, &Symbol::new(&env, "ping"), ().into_val(&env))
        }
    }

    #[contract]
    pub struct Root;

    #[contractimpl]
    impl Root {
        pub fn call(env: Env, leaf: Address) -> u32 {
            env.invoke_contract::<u32>(&leaf, &Symbol::new(&env, "ping"), ().into_val(&env))
        }

        pub fn nested(env: Env, mid: Address, leaf: Address) -> u32 {
            env.invoke_contract::<u32>(&mid, &Symbol::new(&env, "relay"), (leaf,).into_val(&env))
        }
    }

    fn trace(nested: bool) -> (Env, CallTracer) {
        let env = Env::default();
        let leaf = env.register(Leaf, ());
        let mid = env.register(Mid, ());
        let root = env.register(Root, ());
        let tracer = if nested {
            CallTracer::capture(&env, || {
                RootClient::new(&env, &root).nested(&mid, &leaf);
            })
        } else {
            CallTracer::capture(&env, || {
                RootClient::new(&env, &root).call(&leaf);
            })
        }
        .with_label(&root, "root")
        .with_label(&mid, "mid")
        .with_label(&leaf, "leaf");
        (env, tracer)
    }

    #[test]
    fn single_hop_matches_exact_order() {
        let (_env, trace) = trace(false);
        CallTraceMatcher::new(&trace)
            .expect("root", "call")
            .expect("leaf", "ping")
            .assert_matches();
    }

    #[test]
    fn multi_hop_matches_and_reports_depth() {
        let (_env, trace) = trace(true);
        CallTraceMatcher::new(&trace)
            .expect_with_max_depth("root", "nested", 1)
            .expect_with_max_depth("mid", "relay", 2)
            .expect_with_max_depth("leaf", "ping", 3)
            .max_call_depth(3)
            .assert_matches();
        assert!(check_call_trace_exact(
            &trace,
            &[("root", "nested"), ("mid", "relay"), ("leaf", "ping")]
        )
        .is_ok());
    }

    #[test]
    fn subsequence_accepts_extra_calls() {
        let (_env, trace) = trace(true);
        assert!(check_call_trace_contains(&trace, &[("mid", "relay"), ("leaf", "ping")]).is_ok());
    }

    #[test]
    fn missing_callee_fails_with_tree_diff() {
        let (_env, trace) = trace(false);
        let error = CallTraceMatcher::new(&trace)
            .contains_subsequence()
            .expect("root", "call")
            .expect("mid", "missing")
            .check()
            .unwrap_err();
        let text = error.to_string();
        assert!(text.contains("call trace mismatch"), "{text}");
        assert!(text.contains("expected"), "{text}");
        assert!(text.contains("root::call"), "{text}");
    }

    #[test]
    fn forbidden_callee_and_depth_breach_fail() {
        let (_env, trace) = trace(true);
        assert!(CallTraceMatcher::new(&trace)
            .forbid("leaf", "ping")
            .check()
            .is_err());
        assert!(CallTraceMatcher::new(&trace)
            .max_call_depth(2)
            .check()
            .is_err());
        assert!(CallTraceMatcher::new(&trace)
            .expect_with_max_depth("leaf", "ping", 2)
            .check()
            .is_err());
    }

    #[test]
    #[should_panic(expected = "call trace mismatch")]
    fn macro_panics_on_order_mismatch() {
        let (_env, trace) = trace(false);
        assert_call_trace_matches!(&trace, exact_order: [
            "leaf" => "ping",
        ]);
    }

    #[test]
    fn macro_matches_exact_order() {
        let (_env, trace) = trace(false);
        assert_call_trace_matches!(&trace, exact_order: [
            "root" => "call",
            "leaf" => "ping",
        ]);
    }
}
