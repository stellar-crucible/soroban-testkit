//! Argument matchers for `require_auth_for_args` authorizations.
//!
//! `env.auths()` records the invoker, contract function, and argument vector
//! demanded by an invocation. [`AuthArgsMatcher`] validates those argument
//! vectors positionally with exact values, wildcards, numeric ranges, custom
//! predicates, and non-zero checks. It can inspect root authorizations and
//! nested sub-invocation arguments together, and prints index-by-index
//! diagnostics when an argument does not match.

use soroban_sdk::testutils::{AuthorizedFunction, AuthorizedInvocation};
use soroban_sdk::xdr::ScVal;
use soroban_sdk::{Address, Env, IntoVal, TryFromVal, Val};

use crate::events::data_label;

/// One positional matcher for an authorized argument value.
pub enum ArgMatcher {
    /// Matches one exact ledger value.
    Exact(ScVal),
    /// Matches any value.
    Any,
    /// Matches a signed integer in the inclusive range `min..=max`.
    InRange { min: i128, max: i128 },
    /// Matches when the user predicate returns `true` for the ledger value.
    Predicate(Box<dyn Fn(&ScVal) -> bool>),
    /// Matches any non-zero numeric value.
    NonZero,
}

impl ArgMatcher {
    pub fn any() -> Self {
        Self::Any
    }

    pub fn exact(value: ScVal) -> Self {
        Self::Exact(value)
    }

    pub fn exact_value<T>(env: &Env, value: T) -> Self
    where
        T: IntoVal<Env, Val>,
    {
        let val = value.into_val(env);
        let scval = ScVal::try_from_val(env, &val)
            .expect("authorized argument must convert to a ledger value");
        Self::Exact(scval)
    }

    pub fn in_range(min: i128, max: i128) -> Self {
        Self::InRange { min, max }
    }

    pub fn predicate<F>(predicate: F) -> Self
    where
        F: Fn(&ScVal) -> bool + 'static,
    {
        Self::Predicate(Box::new(predicate))
    }

    pub fn non_zero() -> Self {
        Self::NonZero
    }

    pub fn matches_scval(&self, actual: &ScVal) -> bool {
        match self {
            ArgMatcher::Exact(expected) => actual == expected,
            ArgMatcher::Any => true,
            ArgMatcher::InRange { min, max } => {
                scval_as_i128(actual).is_some_and(|value| *min <= value && value <= *max)
            }
            ArgMatcher::Predicate(predicate) => predicate(actual),
            ArgMatcher::NonZero => scval_is_non_zero(actual),
        }
    }

    pub fn describe(&self, env: &Env) -> String {
        match self {
            ArgMatcher::Exact(value) => format!("exact {}", data_label(env, value)),
            ArgMatcher::Any => "any".to_string(),
            ArgMatcher::InRange { min, max } => format!("in range {min}..={max}"),
            ArgMatcher::Predicate(_) => "predicate".to_string(),
            ArgMatcher::NonZero => "non-zero".to_string(),
        }
    }
}

fn scval_as_i128(value: &ScVal) -> Option<i128> {
    match value {
        ScVal::I128(parts) => Some(((parts.hi as i128) << 64) | ((parts.lo as u128) as i128)),
        ScVal::U128(parts) => {
            let value = ((parts.hi as u128) << 64) | (parts.lo as u128);
            i128::try_from(value).ok()
        }
        ScVal::I64(value) => Some(*value as i128),
        ScVal::U64(value) => Some(*value as i128),
        ScVal::I32(value) => Some(*value as i128),
        ScVal::U32(value) => Some(*value as i128),
        _ => None,
    }
}

fn scval_is_non_zero(value: &ScVal) -> bool {
    match value {
        ScVal::I128(parts) => parts.hi != 0 || parts.lo != 0,
        ScVal::U128(parts) => parts.hi != 0 || parts.lo != 0,
        ScVal::I64(value) => *value != 0,
        ScVal::U64(value) => *value != 0,
        ScVal::I32(value) => *value != 0,
        ScVal::U32(value) => *value != 0,
        _ => false,
    }
}

fn scval_type_name(value: &ScVal) -> &'static str {
    match value {
        ScVal::Bool(_) => "bool",
        ScVal::Void => "void",
        ScVal::U32(_) => "u32",
        ScVal::I32(_) => "i32",
        ScVal::U64(_) => "u64",
        ScVal::I64(_) => "i64",
        ScVal::U128(_) => "u128",
        ScVal::I128(_) => "i128",
        ScVal::Bytes(_) => "bytes",
        ScVal::String(_) => "String",
        ScVal::Symbol(_) => "Symbol",
        ScVal::Vec(_) => "Vec",
        ScVal::Map(_) => "Map",
        ScVal::Address(_) => "Address",
        _ => "ScVal",
    }
}

fn actual_scval(env: &Env, value: &Val) -> Option<ScVal> {
    ScVal::try_from_val(env, value).ok()
}

fn matches_args(
    env: &Env,
    expected: &Option<Vec<ArgMatcher>>,
    actual: &soroban_sdk::Vec<Val>,
) -> bool {
    let Some(expected) = expected else {
        return true;
    };
    expected.len() == actual.len() as usize
        && expected.iter().zip(actual.iter()).all(|(matcher, value)| {
            actual_scval(env, &value).is_some_and(|scval| matcher.matches_scval(&scval))
        })
}

fn describe_args(env: &Env, args: &[ArgMatcher]) -> String {
    format!(
        "[{}]",
        args.iter()
            .map(|matcher| matcher.describe(env))
            .collect::<Vec<_>>()
            .join(", ")
    )
}

/// A nested sub-invocation argument expectation.
pub struct SubInvocationArgsExpectation {
    contract: Option<Address>,
    function: Option<String>,
    args: Option<Vec<ArgMatcher>>,
}

impl SubInvocationArgsExpectation {
    pub fn new() -> Self {
        Self {
            contract: None,
            function: None,
            args: None,
        }
    }

    pub fn contract(mut self, contract: &Address) -> Self {
        self.contract = Some(contract.clone());
        self
    }

    pub fn function(mut self, function: impl Into<String>) -> Self {
        self.function = Some(function.into());
        self
    }

    pub fn args(mut self, args: Vec<ArgMatcher>) -> Self {
        self.args = Some(args);
        self
    }

    fn matches_invocation(&self, env: &Env, invocation: &AuthorizedInvocation) -> bool {
        let AuthorizedFunction::Contract((contract, function, args)) = &invocation.function else {
            return false;
        };
        if self
            .contract
            .as_ref()
            .is_some_and(|expected| expected != contract)
        {
            return false;
        }
        if self
            .function
            .as_ref()
            .is_some_and(|expected| function.to_string() != *expected)
        {
            return false;
        }
        matches_args(env, &self.args, args)
    }

    fn matches_anywhere(&self, env: &Env, invocation: &AuthorizedInvocation) -> bool {
        self.matches_invocation(env, invocation)
            || invocation
                .sub_invocations
                .iter()
                .any(|child| self.matches_anywhere(env, child))
    }

    fn describe(&self, env: &Env) -> String {
        let mut parts = Vec::new();
        if let Some(contract) = &self.contract {
            parts.push(format!("contract {contract:?}"));
        }
        if let Some(function) = &self.function {
            parts.push(format!("function \"{function}\""));
        }
        if let Some(args) = &self.args {
            parts.push(format!("args {}", describe_args(env, args)));
        }
        format!("{{ {} }}", parts.join(", "))
    }
}

impl Default for SubInvocationArgsExpectation {
    fn default() -> Self {
        Self::new()
    }
}

/// Matcher over recorded `require_auth_for_args` argument vectors.
pub struct AuthArgsMatcher<'a> {
    env: &'a Env,
    invoker: Option<Address>,
    contract: Option<Address>,
    function: Option<String>,
    args: Option<Vec<ArgMatcher>>,
    sub_invocations: Vec<SubInvocationArgsExpectation>,
    recursive: bool,
}

impl<'a> AuthArgsMatcher<'a> {
    pub fn new(env: &'a Env) -> Self {
        Self {
            env,
            invoker: None,
            contract: None,
            function: None,
            args: None,
            sub_invocations: Vec::new(),
            recursive: false,
        }
    }

    pub fn invoker(mut self, invoker: &Address) -> Self {
        self.invoker = Some(invoker.clone());
        self
    }

    pub fn contract(mut self, contract: &Address) -> Self {
        self.contract = Some(contract.clone());
        self
    }

    pub fn function(mut self, function: impl Into<String>) -> Self {
        self.function = Some(function.into());
        self
    }

    pub fn args(mut self, args: Vec<ArgMatcher>) -> Self {
        self.args = Some(args);
        self
    }

    pub fn sub_invocation(mut self, expectation: SubInvocationArgsExpectation) -> Self {
        self.sub_invocations.push(expectation);
        self
    }

    /// Searches nested sub-invocations as well as root authorizations.
    pub fn include_sub_invocations(mut self) -> Self {
        self.recursive = true;
        self
    }

    /// Alias for [`Self::include_sub_invocations`].
    pub fn recursive(self) -> Self {
        self.include_sub_invocations()
    }

    fn matches_header(&self, env: &Env, invocation: &AuthorizedInvocation) -> bool {
        let needs_contract_fn =
            self.contract.is_some() || self.function.is_some() || self.args.is_some();
        if !needs_contract_fn && self.invoker.is_none() && self.sub_invocations.is_empty() {
            return true;
        }

        let AuthorizedFunction::Contract((contract, function, args)) = &invocation.function else {
            return false;
        };

        if self
            .contract
            .as_ref()
            .is_some_and(|expected| expected != contract)
        {
            return false;
        }
        if self
            .function
            .as_ref()
            .is_some_and(|expected| function.to_string() != *expected)
        {
            return false;
        }
        if !matches_args(env, &self.args, args) {
            return false;
        }

        self.sub_invocations
            .iter()
            .all(|sub| sub.matches_anywhere(env, invocation))
    }

    fn matches_anywhere(&self, env: &Env, invocation: &AuthorizedInvocation) -> bool {
        self.matches_header(env, invocation)
            || invocation
                .sub_invocations
                .iter()
                .any(|child| self.matches_anywhere(env, child))
    }

    fn matches_auth(
        &self,
        env: &Env,
        invoker: &Address,
        invocation: &AuthorizedInvocation,
    ) -> bool {
        if self
            .invoker
            .as_ref()
            .is_some_and(|expected| expected != invoker)
        {
            return false;
        }
        if self.recursive {
            self.matches_anywhere(env, invocation)
        } else {
            self.matches_header(env, invocation)
        }
    }

    fn describe_expected(&self) -> String {
        let env = self.env;
        let mut parts = Vec::new();
        if let Some(invoker) = &self.invoker {
            parts.push(format!("invoker {invoker:?}"));
        }
        if let Some(contract) = &self.contract {
            parts.push(format!("contract {contract:?}"));
        }
        if let Some(function) = &self.function {
            parts.push(format!("function \"{function}\""));
        }
        parts.push(format!(
            "args {}",
            self.args
                .as_deref()
                .map(|args| describe_args(env, args))
                .unwrap_or_else(|| "[<any>]".to_string())
        ));
        if !self.sub_invocations.is_empty() {
            parts.push(format!(
                "sub_invocations [{}]",
                self.sub_invocations
                    .iter()
                    .map(|sub| sub.describe(env))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        format!("{{ {} }}", parts.join(", "))
    }

    fn diagnose_invocation(
        &self,
        invocation: &AuthorizedInvocation,
        indent: &str,
        lines: &mut Vec<String>,
    ) {
        let env = self.env;
        match &invocation.function {
            AuthorizedFunction::Contract((contract, function, args)) => {
                lines.push(format!(
                    "{indent}contract {contract:?} function \"{}\" args [{}]",
                    function.to_string(),
                    args.iter()
                        .enumerate()
                        .map(|(index, value)| match actual_scval(env, &value) {
                            Some(scval) => format!(
                                "arg[{index}] {}={}",
                                scval_type_name(&scval),
                                data_label(env, &scval)
                            ),
                            None => format!("arg[{index}] <unconvertible>"),
                        })
                        .collect::<Vec<_>>()
                        .join(", ")
                ));

                let observed: Vec<Option<ScVal>> =
                    args.iter().map(|value| actual_scval(env, &value)).collect();
                let expected = self.args.as_deref();

                if let Some(expected) = expected {
                    if expected.len() != observed.len() {
                        lines.push(format!(
                            "{indent}  arity mismatch: expected {} arg(s), observed {} arg(s)",
                            expected.len(),
                            observed.len()
                        ));
                    }
                    let count = expected.len().max(observed.len());
                    for index in 0..count {
                        let expected_desc = expected
                            .get(index)
                            .map(|matcher| matcher.describe(env))
                            .unwrap_or_else(|| "<none>".to_string());
                        match observed.get(index).and_then(|value| value.as_ref()) {
                            Some(actual) => {
                                let matched = expected
                                    .get(index)
                                    .is_some_and(|matcher| matcher.matches_scval(actual));
                                lines.push(format!(
                                    "{indent}  arg[{index}] ({}): expected {expected_desc}, observed {}({}) — {}",
                                    scval_type_name(actual),
                                    scval_type_name(actual),
                                    data_label(env, actual),
                                    if matched { "match" } else { "MISMATCH" }
                                ));
                            }
                            None => lines.push(format!(
                                "{indent}  arg[{index}]: expected {expected_desc}, observed <missing> — MISMATCH"
                            )),
                        }
                    }
                }
            }
            AuthorizedFunction::CreateContractHostFn(_) => {
                lines.push(format!("{indent}create_contract host function"));
            }
            AuthorizedFunction::CreateContractV2HostFn(_) => {
                lines.push(format!("{indent}create_contract_v2 host function"));
            }
        }

        for child in invocation.sub_invocations.iter() {
            self.diagnose_invocation(child, &format!("{indent}  └── "), lines);
        }
    }

    pub fn check_matches(&self) -> Result<(), String> {
        let auths = self.env.auths();
        if auths
            .iter()
            .any(|(invoker, invocation)| self.matches_auth(self.env, invoker, invocation))
        {
            return Ok(());
        }

        let mut lines = Vec::new();
        if auths.is_empty() {
            lines.push("  (no authorizations recorded)".to_string());
        } else {
            for (index, (invoker, invocation)) in auths.iter().enumerate() {
                lines.push(format!("  [{index}] invoker {invoker:?}"));
                self.diagnose_invocation(invocation, "      ", &mut lines);
            }
        }

        Err(format!(
            "assert_auth_args_match! failed: no recorded authorization matched {}\n  recorded authorization(s) ({}):\n{}",
            self.describe_expected(),
            auths.len(),
            lines.join("\n")
        ))
    }

    pub fn assert_matches(&self) {
        if let Err(message) = self.check_matches() {
            panic!("{message}");
        }
    }
}

/// Parses fields of `assert_auth_args_match!`.
#[doc(hidden)]
#[macro_export]
macro_rules! __assert_auth_args_match_fields {
    ($env:expr; $matcher:expr;) => { $matcher };
    ($env:expr; $matcher:expr; invoker: _ $(, $($rest:tt)*)?) => {
        $crate::__assert_auth_args_match_fields!($env; $matcher; $($($rest)*)?)
    };
    ($env:expr; $matcher:expr; invoker: $invoker:expr $(, $($rest:tt)*)?) => {
        $crate::__assert_auth_args_match_fields!(
            $env;
            $matcher.invoker($crate::auth::AsAddress::as_address(&$invoker));
            $($($rest)*)?
        )
    };
    ($env:expr; $matcher:expr; contract: _ $(, $($rest:tt)*)?) => {
        $crate::__assert_auth_args_match_fields!($env; $matcher; $($($rest)*)?)
    };
    ($env:expr; $matcher:expr; contract: $contract:expr $(, $($rest:tt)*)?) => {
        $crate::__assert_auth_args_match_fields!(
            $env;
            $matcher.contract($crate::auth::AsAddress::as_address(&$contract));
            $($($rest)*)?
        )
    };
    ($env:expr; $matcher:expr; function: _ $(, $($rest:tt)*)?) => {
        $crate::__assert_auth_args_match_fields!($env; $matcher; $($($rest)*)?)
    };
    ($env:expr; $matcher:expr; function: $function:expr $(, $($rest:tt)*)?) => {
        $crate::__assert_auth_args_match_fields!(
            $env;
            $matcher.function($function);
            $($($rest)*)?
        )
    };
    ($env:expr; $matcher:expr; args: _ $(, $($rest:tt)*)?) => {
        $crate::__assert_auth_args_match_fields!($env; $matcher; $($($rest)*)?)
    };
    ($env:expr; $matcher:expr; args: [$($args:tt)*] $(, $($rest:tt)*)?) => {{
        let __args = {
            #[allow(clippy::vec_init_then_push)]
            let mut __args: Vec<$crate::auth_args::ArgMatcher> = Vec::new();
            $crate::__auth_arg_matchers!($env; __args; $($args)*);
            __args
        };
        $crate::__assert_auth_args_match_fields!(
            $env;
            $matcher.args(__args);
            $($($rest)*)?
        )
    }};
    ($env:expr; $matcher:expr; recursive: $recursive:expr $(, $($rest:tt)*)?) => {
        $crate::__assert_auth_args_match_fields!(
            $env;
            if $recursive { $matcher.include_sub_invocations() } else { $matcher };
            $($($rest)*)?
        )
    };
    ($env:expr; $matcher:expr; include_sub_invocations: $recursive:expr $(, $($rest:tt)*)?) => {
        $crate::__assert_auth_args_match_fields!(
            $env;
            if $recursive { $matcher.include_sub_invocations() } else { $matcher };
            $($($rest)*)?
        )
    };
    ($env:expr; $matcher:expr; recursive $(, $($rest:tt)*)?) => {
        $crate::__assert_auth_args_match_fields!(
            $env;
            $matcher.include_sub_invocations();
            $($($rest)*)?
        )
    };
    ($env:expr; $matcher:expr; sub_invocations: [ $( { $($sub:tt)* } ),* $(,)? ] $(, $($rest:tt)*)?) => {{
        let __matcher = $matcher;
        $(
            let __matcher = __matcher.sub_invocation(
                $crate::__auth_sub_args_fields!(
                    $env;
                    $crate::auth_args::SubInvocationArgsExpectation::new();
                    $($sub)*
                )
            );
        )*
        $crate::__assert_auth_args_match_fields!($env; __matcher; $($($rest)*)?)
    }};
    ($env:expr; $matcher:expr; sub_invocation: { $($sub:tt)* } $(, $($rest:tt)*)?) => {{
        let __matcher = $matcher.sub_invocation(
            $crate::__auth_sub_args_fields!(
                $env;
                $crate::auth_args::SubInvocationArgsExpectation::new();
                $($sub)*
            )
        );
        $crate::__assert_auth_args_match_fields!($env; __matcher; $($($rest)*)?)
    }};
}

/// Parses fields of a nested sub-invocation expectation.
#[doc(hidden)]
#[macro_export]
macro_rules! __auth_sub_args_fields {
    ($env:expr; $sub:expr;) => { $sub };
    ($env:expr; $sub:expr; contract: _ $(, $($rest:tt)*)?) => {
        $crate::__auth_sub_args_fields!($env; $sub; $($($rest)*)?)
    };
    ($env:expr; $sub:expr; contract: $contract:expr $(, $($rest:tt)*)?) => {
        $crate::__auth_sub_args_fields!(
            $env;
            $sub.contract($crate::auth::AsAddress::as_address(&$contract));
            $($($rest)*)?
        )
    };
    ($env:expr; $sub:expr; function: _ $(, $($rest:tt)*)?) => {
        $crate::__auth_sub_args_fields!($env; $sub; $($($rest)*)?)
    };
    ($env:expr; $sub:expr; function: $function:expr $(, $($rest:tt)*)?) => {
        $crate::__auth_sub_args_fields!($env; $sub.function($function); $($($rest)*)?)
    };
    ($env:expr; $sub:expr; args: _ $(, $($rest:tt)*)?) => {
        $crate::__auth_sub_args_fields!($env; $sub; $($($rest)*)?)
    };
    ($env:expr; $sub:expr; args: [$($args:tt)*] $(, $($rest:tt)*)?) => {{
        let __args = {
            #[allow(clippy::vec_init_then_push)]
            let mut __args: Vec<$crate::auth_args::ArgMatcher> = Vec::new();
            $crate::__auth_arg_matchers!($env; __args; $($args)*);
            __args
        };
        $crate::__auth_sub_args_fields!($env; $sub.args(__args); $($($rest)*)?)
    }};
}

/// Builds a `Vec<ArgMatcher>` from the comma-separated entries in `args: [..]`.
#[doc(hidden)]
#[macro_export]
macro_rules! __auth_arg_matchers {
    ($env:expr; $out:ident;) => {};
    ($env:expr; $out:ident; _ $(, $($rest:tt)*)?) => {
        $out.push($crate::auth_args::ArgMatcher::Any);
        $crate::__auth_arg_matchers!($env; $out; $($($rest)*)?);
    };
    ($env:expr; $out:ident; any $(, $($rest:tt)*)?) => {
        $out.push($crate::auth_args::ArgMatcher::Any);
        $crate::__auth_arg_matchers!($env; $out; $($($rest)*)?);
    };
    ($env:expr; $out:ident; Any $(, $($rest:tt)*)?) => {
        $out.push($crate::auth_args::ArgMatcher::Any);
        $crate::__auth_arg_matchers!($env; $out; $($($rest)*)?);
    };
    ($env:expr; $out:ident; non_zero $(, $($rest:tt)*)?) => {
        $out.push($crate::auth_args::ArgMatcher::NonZero);
        $crate::__auth_arg_matchers!($env; $out; $($($rest)*)?);
    };
    ($env:expr; $out:ident; NonZero $(, $($rest:tt)*)?) => {
        $out.push($crate::auth_args::ArgMatcher::NonZero);
        $crate::__auth_arg_matchers!($env; $out; $($($rest)*)?);
    };
    ($env:expr; $out:ident; in_range($min:expr, $max:expr) $(, $($rest:tt)*)?) => {
        $out.push($crate::auth_args::ArgMatcher::in_range($min, $max));
        $crate::__auth_arg_matchers!($env; $out; $($($rest)*)?);
    };
    ($env:expr; $out:ident; InRange($min:expr, $max:expr) $(, $($rest:tt)*)?) => {
        $out.push($crate::auth_args::ArgMatcher::in_range($min, $max));
        $crate::__auth_arg_matchers!($env; $out; $($($rest)*)?);
    };
    ($env:expr; $out:ident; exact($value:expr) $(, $($rest:tt)*)?) => {
        $out.push($crate::auth_args::ArgMatcher::exact_value($env, $value));
        $crate::__auth_arg_matchers!($env; $out; $($($rest)*)?);
    };
    ($env:expr; $out:ident; Exact($value:expr) $(, $($rest:tt)*)?) => {
        $out.push($crate::auth_args::ArgMatcher::exact_value($env, $value));
        $crate::__auth_arg_matchers!($env; $out; $($($rest)*)?);
    };
    ($env:expr; $out:ident; predicate($pred:expr) $(, $($rest:tt)*)?) => {
        $out.push($crate::auth_args::ArgMatcher::predicate($pred));
        $crate::__auth_arg_matchers!($env; $out; $($($rest)*)?);
    };
    ($env:expr; $out:ident; Predicate($pred:expr) $(, $($rest:tt)*)?) => {
        $out.push($crate::auth_args::ArgMatcher::predicate($pred));
        $crate::__auth_arg_matchers!($env; $out; $($($rest)*)?);
    };
    ($env:expr; $out:ident; | $arg:ident | $body:expr $(, $($rest:tt)*)?) => {
        $out.push($crate::auth_args::ArgMatcher::predicate(
            move |__value| {
                let $arg = __value;
                $body
            },
        ));
        $crate::__auth_arg_matchers!($env; $out; $($($rest)*)?);
    };
    ($env:expr; $out:ident; $min:literal ..= $max:literal $(, $($rest:tt)*)?) => {
        $out.push($crate::auth_args::ArgMatcher::in_range($min, $max));
        $crate::__auth_arg_matchers!($env; $out; $($($rest)*)?);
    };
    ($env:expr; $out:ident; $min:literal .. $max:literal $(, $($rest:tt)*)?) => {
        $out.push($crate::auth_args::ArgMatcher::in_range($min, $max - 1));
        $crate::__auth_arg_matchers!($env; $out; $($($rest)*)?);
    };
    ($env:expr; $out:ident; $min:literal .. $(, $($rest:tt)*)?) => {
        $out.push($crate::auth_args::ArgMatcher::in_range($min, i128::MAX));
        $crate::__auth_arg_matchers!($env; $out; $($($rest)*)?);
    };
    ($env:expr; $out:ident; ..= $max:literal $(, $($rest:tt)*)?) => {
        $out.push($crate::auth_args::ArgMatcher::in_range(i128::MIN, $max));
        $crate::__auth_arg_matchers!($env; $out; $($($rest)*)?);
    };
    ($env:expr; $out:ident; $value:expr $(, $($rest:tt)*)?) => {
        $out.push($crate::auth_args::ArgMatcher::exact_value($env, $value));
        $crate::__auth_arg_matchers!($env; $out; $($($rest)*)?);
    };
}

/// Assert that `env.auths()` contains an authorization whose argument vector
/// matches the given positional matchers.
///
/// ```rust,ignore
/// assert_auth_args_match!(env, {
///     function: "transfer",
///     args: [from, exact(1_000i128), _, 1..=100, non_zero, |value| value == &expected],
/// });
///
/// assert_auth_args_match!(env, {
///     function: "route",
///     args: [_, non_zero],
///     sub_invocations: [
///         { function: "transfer", args: [exact(100i128)] },
///     ],
/// });
/// ```
#[macro_export]
macro_rules! assert_auth_args_match {
    ($env:expr, { $($body:tt)* } $(,)?) => {{
        let __env = $crate::auth::IntoEnvRef::into_env_ref(&$env);
        let __matcher = $crate::auth_args::AuthArgsMatcher::new(__env);
        $crate::__assert_auth_args_match_fields!(__env; __matcher; $($body)*).assert_matches()
    }};
}

#[cfg(test)]
#[allow(clippy::vec_init_then_push)]
mod tests {
    use super::*;
    use soroban_sdk::testutils::Address as _;
    use soroban_sdk::{contract, contractimpl, vec, Env, IntoVal};

    #[contract]
    pub struct NestedLeaf;

    #[contractimpl]
    impl NestedLeaf {
        pub fn leaf(env: Env, payer: Address, amount: i128) {
            payer.require_auth_for_args(vec![&env, amount.into_val(&env)]);
        }
    }

    #[contract]
    pub struct PaymentContract;

    #[contractimpl]
    impl PaymentContract {
        pub fn pay(env: Env, payer: Address, amount: i128, deadline: u64) {
            payer.require_auth_for_args(vec![&env, amount.into_val(&env), deadline.into_val(&env)]);
        }

        pub fn route(env: Env, caller: Address, recipient: Address, amount: i128) {
            caller.require_auth_for_args(vec![&env, amount.into_val(&env)]);
            recipient.require_auth_for_args(vec![&env, amount.into_val(&env)]);
        }

        pub fn nested(env: Env, leaf: Address, caller: Address, amount: i128, fee: i128) {
            caller.require_auth_for_args(vec![&env, fee.into_val(&env)]);
            NestedLeafClient::new(&env, &leaf).leaf(&caller, &amount);
        }
    }

    fn signing_env() -> (Env, Address) {
        let env = Env::default();
        env.mock_all_auths();
        let id = env.register(PaymentContract, ());
        (env, id)
    }

    #[test]
    fn exact_wildcard_range_predicate_and_non_zero_match_happy_path() {
        let (env, id) = signing_env();
        let client = PaymentContractClient::new(&env, &id);
        let payer = Address::generate(&env);

        client.pay(&payer, &1_000i128, &50u64);

        crate::assert_auth_args_match!(env, {
            invoker: payer,
            contract: id,
            function: "pay",
            args: [exact(1_000i128), 1..=100],
        });
        crate::assert_auth_args_match!(env, {
            function: "pay",
            args: [_, _],
        });
    }

    #[test]
    fn raw_literal_wildcard_and_predicate_match() {
        let (env, id) = signing_env();
        let client = PaymentContractClient::new(&env, &id);
        let payer = Address::generate(&env);

        client.pay(&payer, &1_000i128, &50u64);

        crate::assert_auth_args_match!(env, {
            invoker: payer,
            function: "pay",
            args: [exact(1_000i128), predicate(|value: &ScVal| matches!(value, ScVal::U64(50)))],
        });
    }

    #[test]
    fn wrong_amount_reports_index_and_type() {
        let (env, id) = signing_env();
        let client = PaymentContractClient::new(&env, &id);
        let payer = Address::generate(&env);

        client.pay(&payer, &1_000i128, &50u64);

        let message = AuthArgsMatcher::new(&env)
            .function("pay")
            .args(std::vec![ArgMatcher::in_range(10, 20), ArgMatcher::any()])
            .check_matches()
            .unwrap_err();
        assert!(message.contains("arg[0] (i128)"), "{message}");
        assert!(message.contains("expected in range 10..=20"), "{message}");
        assert!(message.contains("observed i128(1000)"), "{message}");
        assert!(message.contains("MISMATCH"), "{message}");
    }

    #[test]
    fn arity_mismatch_is_reported() {
        let (env, id) = signing_env();
        let client = PaymentContractClient::new(&env, &id);
        let payer = Address::generate(&env);

        client.pay(&payer, &1_000i128, &50u64);

        let message = AuthArgsMatcher::new(&env)
            .function("pay")
            .args(std::vec![ArgMatcher::any()])
            .check_matches()
            .unwrap_err();
        assert!(
            message.contains("arity mismatch: expected 1 arg(s), observed 2 arg(s)"),
            "{message}"
        );
    }

    #[test]
    fn nested_sub_invocation_arguments_are_validated_alongside_root() {
        let (env, id) = signing_env();
        let leaf = env.register(NestedLeaf, ());
        let client = PaymentContractClient::new(&env, &id);
        let caller = Address::generate(&env);

        client.nested(&leaf, &caller, &500i128, &10i128);

        crate::assert_auth_args_match!(env, {
            function: "nested",
            args: [exact(10i128)],
            sub_invocations: [
                { contract: leaf, function: "leaf", args: [exact(500i128)] },
            ],
        });
    }

    #[test]
    fn recursive_mode_matches_nested_authorizations() {
        let (env, id) = signing_env();
        let client = PaymentContractClient::new(&env, &id);
        let payer = Address::generate(&env);
        client.pay(&payer, &77i128, &9u64);

        crate::assert_auth_args_match!(env, {
            function: "pay",
            args: [exact(77i128), any],
            recursive: true,
        });
    }

    #[test]
    fn failed_match_prints_all_recorded_authorizations() {
        let (env, id) = signing_env();
        let client = PaymentContractClient::new(&env, &id);
        let payer = Address::generate(&env);
        client.pay(&payer, &1_000i128, &50u64);

        let message = AuthArgsMatcher::new(&env)
            .function("missing")
            .args(std::vec![ArgMatcher::any(), ArgMatcher::any()])
            .check_matches()
            .unwrap_err();
        assert!(
            message.contains("no recorded authorization matched"),
            "{message}"
        );
        assert!(message.contains("function \"pay\""), "{message}");
    }
}
