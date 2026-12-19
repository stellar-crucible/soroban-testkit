//! Assertions for the nested `try_*` result shape returned by Soroban clients.
//!
//! A generated client method returns
//! `Result<Result<T, ConversionError>, Result<E, InvokeError>>`. These helpers
//! flatten that shape and report the four possible failure modes clearly:
//! unexpected success, a wrong contract error variant, a conversion error, and
//! a host/invoke error.

use std::fmt::Debug;

use soroban_sdk::{Error, InvokeError};
use soroban_testkit_core::error::DecodedError;

use crate::contract_error::TryCallResult;

fn describe_contract_error<E: Debug + Clone + Into<Error>>(error: &E) -> String {
    let decoded = DecodedError::from_error(&error.clone().into());
    format!(
        "{error:?} (code {}, category {})",
        decoded.code, decoded.category
    )
}

fn describe_invoke(error: &InvokeError) -> String {
    match error {
        InvokeError::Abort => {
            "InvokeError::Abort — the host aborted the invocation (panic or host failure)"
                .to_string()
        }
        InvokeError::Contract(code) => {
            let decoded = DecodedError::from_contract_code(*code);
            format!(
                "InvokeError::Contract({code}) — decoded: code {code}, category {} ({decoded})",
                decoded.category
            )
        }
    }
}

/// Checks a `try_*` call result against an exact `#[contracterror]` variant.
///
/// Prefer [`assert_err_variant!`](crate::assert_err_variant). Returns a
/// diagnostic string instead of panicking when the result does not match.
pub fn check_err_variant<T, C, E>(
    outcome: TryCallResult<T, C, E>,
    expected: E,
) -> Result<(), String>
where
    T: Debug,
    C: Debug,
    E: Debug + Clone + PartialEq + Into<Error>,
{
    let wanted = describe_contract_error(&expected);

    match outcome {
        Err(Ok(actual)) if actual == expected => Ok(()),
        Err(Ok(actual)) => Err(format!(
            "assert_err_variant! failed [wrong contract error variant]\n  expected: {wanted}\n  observed: {}",
            describe_contract_error(&actual)
        )),
        Ok(Ok(value)) => Err(format!(
            "assert_err_variant! failed [unexpected Ok(value)]\n  expected error: {wanted}\n  observed: Ok({value:?})"
        )),
        Ok(Err(conversion)) => Err(format!(
            "assert_err_variant! failed [conversion error]\n  expected error: {wanted}\n  observed: Ok(Err({conversion:?})) — the call returned a value that did not convert"
        )),
        Err(Err(invoke)) => Err(format!(
            "assert_err_variant! failed [host/invoke error]\n  expected contract error: {wanted}\n  observed: {}",
            describe_invoke(&invoke)
        )),
    }
}

/// Checks that a `try_*` call result failed with an exact [`InvokeError`].
pub fn check_err_invoke<T, C, E>(
    outcome: TryCallResult<T, C, E>,
    expected: &InvokeError,
) -> Result<(), String>
where
    T: Debug,
    C: Debug,
    E: Debug,
{
    let wanted = describe_invoke(expected);

    match outcome {
        Err(Err(actual)) if &actual == expected => Ok(()),
        Err(Err(actual)) => Err(format!(
            "assert_err_variant! failed [host/invoke error]\n  expected invoke error: {wanted}\n  observed: {}",
            describe_invoke(&actual)
        )),
        Ok(Ok(value)) => Err(format!(
            "assert_err_variant! failed [unexpected Ok(value)]\n  expected invoke error: {wanted}\n  observed: Ok({value:?})"
        )),
        Ok(Err(conversion)) => Err(format!(
            "assert_err_variant! failed [conversion error]\n  expected invoke error: {wanted}\n  observed: Ok(Err({conversion:?})) — the call returned a value that did not convert"
        )),
        Err(Ok(contract_error)) => Err(format!(
            "assert_err_variant! failed [wrong contract error variant]\n  expected invoke error: {wanted}\n  observed contract error: {contract_error:?}"
        )),
    }
}

/// Checks that a `try_*` call result carries one of the allowed contract error
/// variants.
///
/// Prefer [`assert_err_one_of!`](crate::assert_err_one_of).
pub fn check_err_one_of<T, C, E>(
    outcome: TryCallResult<T, C, E>,
    allowed: &[E],
) -> Result<(), String>
where
    T: Debug,
    C: Debug,
    E: Debug + Clone + PartialEq + Into<Error>,
{
    let wanted = allowed
        .iter()
        .map(describe_contract_error)
        .collect::<Vec<_>>()
        .join(", ");
    let wanted = if wanted.is_empty() {
        "<no allowed variants>".to_string()
    } else {
        format!("one of [{wanted}]")
    };

    match outcome {
        Err(Ok(actual)) if allowed.iter().any(|expected| expected == &actual) => Ok(()),
        Err(Ok(actual)) => Err(format!(
            "assert_err_one_of! failed [wrong contract error variant]\n  expected: {wanted}\n  observed: {}",
            describe_contract_error(&actual)
        )),
        Ok(Ok(value)) => Err(format!(
            "assert_err_one_of! failed [unexpected Ok(value)]\n  expected error: {wanted}\n  observed: Ok({value:?})"
        )),
        Ok(Err(conversion)) => Err(format!(
            "assert_err_one_of! failed [conversion error]\n  expected error: {wanted}\n  observed: Ok(Err({conversion:?})) — the call returned a value that did not convert"
        )),
        Err(Err(invoke)) => Err(format!(
            "assert_err_one_of! failed [host/invoke error]\n  expected contract error: {wanted}\n  observed: {}",
            describe_invoke(&invoke)
        )),
    }
}

/// Asserts that a `try_*` client call failed with an exact `#[contracterror]`
/// variant, or with a specific [`InvokeError`].
///
/// ```rust,ignore
/// assert_err_variant!(client.try_transfer(&from, &to, &amount), TokenError::InsufficientBalance);
/// assert_err_variant!(client.try_transfer(&from, &to, &amount), InvokeError::Contract(7));
/// assert_err_variant!(client.try_transfer(&from, &to, &amount), InvokeError::Abort);
/// ```
#[macro_export]
macro_rules! assert_err_variant {
    ($call:expr, InvokeError::Contract($code:expr) $(,)?) => {{
        let __expected = $crate::err_variant::__invoke_contract_error($code);
        if let Err(__message) = $crate::err_variant::check_err_invoke($call, &__expected) {
            panic!("{}", __message);
        }
    }};
    ($call:expr, InvokeError::Abort $(,)?) => {{
        let __expected = soroban_sdk::InvokeError::Abort;
        if let Err(__message) = $crate::err_variant::check_err_invoke($call, &__expected) {
            panic!("{}", __message);
        }
    }};
    ($call:expr, soroban_sdk::InvokeError::Contract($code:expr) $(,)?) => {{
        let __expected = $crate::err_variant::__invoke_contract_error($code);
        if let Err(__message) = $crate::err_variant::check_err_invoke($call, &__expected) {
            panic!("{}", __message);
        }
    }};
    ($call:expr, soroban_sdk::InvokeError::Abort $(,)?) => {{
        let __expected = soroban_sdk::InvokeError::Abort;
        if let Err(__message) = $crate::err_variant::check_err_invoke($call, &__expected) {
            panic!("{}", __message);
        }
    }};
    ($call:expr, invoke: $expected:expr $(,)?) => {{
        let __expected: soroban_sdk::InvokeError = $expected;
        if let Err(__message) = $crate::err_variant::check_err_invoke($call, &__expected) {
            panic!("{}", __message);
        }
    }};
    ($call:expr, invoke = $expected:expr $(,)?) => {
        $crate::assert_err_variant!($call, invoke: $expected)
    };
    ($call:expr, $expected:expr $(,)?) => {{
        if let Err(__message) = $crate::err_variant::check_err_variant($call, $expected) {
            panic!("{}", __message);
        }
    }};
}

/// Assert that a `try_*` client call failed with any one of the allowed
/// `#[contracterror]` variants.
///
/// Both list and variadic forms are accepted:
/// `assert_err_one_of!(call, [Error::A, Error::B])` and
/// `assert_err_one_of!(call, Error::A, Error::B)`.
#[macro_export]
macro_rules! assert_err_one_of {
    ($call:expr, [ $($expected:expr),* $(,)? ] $(,)?) => {{
        let __allowed = [ $( $expected ),* ];
        if let Err(__message) = $crate::err_variant::check_err_one_of($call, &__allowed) {
            panic!("{}", __message);
        }
    }};
    ($call:expr, $($expected:expr),+ $(,)?) => {{
        let __allowed = [ $( $expected ),+ ];
        if let Err(__message) = $crate::err_variant::check_err_one_of($call, &__allowed) {
            panic!("{}", __message);
        }
    }};
}

#[doc(hidden)]
pub fn __invoke_contract_error(code: u32) -> InvokeError {
    InvokeError::Contract(code)
}

#[cfg(test)]
mod tests {
    use super::*;
    use soroban_sdk::{contract, contracterror, contractimpl, Env};

    #[contracterror]
    #[derive(Copy, Clone, Debug, Eq, PartialEq)]
    #[repr(u32)]
    pub enum TokenError {
        InsufficientBalance = 1,
        Unauthorized = 2,
    }

    #[contract]
    pub struct Token;

    #[contractimpl]
    impl Token {
        pub fn transfer(_env: Env, amount: i128) -> Result<i128, TokenError> {
            match amount {
                0 => Err(TokenError::Unauthorized),
                value if value > 100 => Err(TokenError::InsufficientBalance),
                value => Ok(value),
            }
        }
    }

    type Outcome<T> = TryCallResult<T, &'static str, TokenError>;

    fn client(env: &Env) -> TokenClient<'_> {
        TokenClient::new(env, &env.register(Token, ()))
    }

    #[test]
    fn exact_variant_passes_through_macro_and_matches_allowed_set() {
        let env = Env::default();
        let client = client(&env);
        crate::assert_err_variant!(client.try_transfer(&1_000), TokenError::InsufficientBalance);
        crate::assert_err_one_of!(
            client.try_transfer(&1_000),
            [TokenError::InsufficientBalance, TokenError::Unauthorized]
        );
        crate::assert_err_one_of!(
            client.try_transfer(&0),
            TokenError::InsufficientBalance,
            TokenError::Unauthorized
        );
    }

    #[test]
    fn unexpected_ok_value_is_reported_clearly() {
        let outcome: Outcome<i128> = Ok(Ok(42));
        let message = check_err_variant(outcome, TokenError::Unauthorized).unwrap_err();
        assert!(message.contains("[unexpected Ok(value)]"), "{message}");
        assert!(message.contains("Ok(42)"), "{message}");
    }

    #[test]
    fn wrong_contract_variant_reports_both_decoded_variants() {
        let outcome: Outcome<i128> = Err(Ok(TokenError::Unauthorized));
        let message = check_err_variant(outcome, TokenError::InsufficientBalance).unwrap_err();
        assert!(
            message.contains("[wrong contract error variant]"),
            "{message}"
        );
        assert!(
            message.contains("expected: InsufficientBalance"),
            "{message}"
        );
        assert!(message.contains("observed: Unauthorized"), "{message}");
    }

    #[test]
    fn conversion_error_is_reported_clearly() {
        let outcome: Outcome<i128> = Ok(Err("return value did not convert"));
        let message = check_err_variant(outcome, TokenError::Unauthorized).unwrap_err();
        assert!(message.contains("[conversion error]"), "{message}");
        assert!(message.contains("did not convert"), "{message}");
    }

    #[test]
    fn host_and_invoke_errors_are_reported_clearly() {
        let contract: Outcome<i128> = Err(Err(InvokeError::Contract(7)));
        let message = check_err_variant(contract, TokenError::Unauthorized).unwrap_err();
        assert!(message.contains("[host/invoke error]"), "{message}");
        assert!(message.contains("InvokeError::Contract(7)"), "{message}");

        let abort: Outcome<i128> = Err(Err(InvokeError::Abort));
        let message = check_err_variant(abort, TokenError::Unauthorized).unwrap_err();
        assert!(message.contains("InvokeError::Abort"), "{message}");

        crate::assert_err_variant!(
            Err::<Result<i128, &str>, Result<TokenError, InvokeError>>(Err(InvokeError::Contract(
                7
            ))),
            InvokeError::Contract(7)
        );
        crate::assert_err_variant!(
            Err::<Result<i128, &str>, Result<TokenError, InvokeError>>(Err(InvokeError::Abort)),
            InvokeError::Abort
        );
    }

    #[test]
    fn one_of_rejects_variants_outside_the_allowed_set() {
        let outcome: Outcome<i128> = Err(Ok(TokenError::Unauthorized));
        let message = check_err_one_of(outcome, &[TokenError::InsufficientBalance]).unwrap_err();
        assert!(message.contains("assert_err_one_of! failed"), "{message}");
        assert!(message.contains("InsufficientBalance"), "{message}");
        assert!(message.contains("Unauthorized"), "{message}");
    }
}
