//! Least-privilege authorization assertions.
//!
//! [`assert_auth_none!`] proves a call required no authorization at all.
//! [`assert_only_signers!`] proves that only an explicit allowlist of signer
//! addresses authorized the call. Both inspect every recorded
//! [`AuthorizedInvocation`] tree recursively, so a hidden authorization inside a
//! nested sub-invocation is still reported with the exact contract and function
//! that requested it.

use soroban_sdk::testutils::{AuthorizedFunction, AuthorizedInvocation};
use soroban_sdk::{Address, Env};

/// One allowed signer, optionally with a human-readable role label.
pub struct SignerExpectation {
    address: Address,
    label: Option<String>,
}

impl SignerExpectation {
    pub fn new(address: &Address) -> Self {
        Self {
            address: address.clone(),
            label: None,
        }
    }

    pub fn labelled(address: &Address, label: impl Into<String>) -> Self {
        Self {
            address: address.clone(),
            label: Some(label.into()),
        }
    }

    pub fn address(&self) -> &Address {
        &self.address
    }

    pub fn label(&self) -> Option<&str> {
        self.label.as_deref()
    }

    pub fn describe(&self) -> String {
        describe_address(&self.address, self.label.as_deref())
    }
}

/// Input accepted by `assert_only_signers!` for one allowed signer.
pub trait IntoSignerExpectation {
    fn into_signer_expectation(self) -> SignerExpectation;
}

impl IntoSignerExpectation for Address {
    fn into_signer_expectation(self) -> SignerExpectation {
        SignerExpectation::new(&self)
    }
}

impl IntoSignerExpectation for &Address {
    fn into_signer_expectation(self) -> SignerExpectation {
        SignerExpectation::new(self)
    }
}

impl IntoSignerExpectation for (Address, &str) {
    fn into_signer_expectation(self) -> SignerExpectation {
        SignerExpectation::labelled(&self.0, self.1)
    }
}

impl IntoSignerExpectation for (&Address, &str) {
    fn into_signer_expectation(self) -> SignerExpectation {
        SignerExpectation::labelled(self.0, self.1)
    }
}

impl IntoSignerExpectation for (Address, String) {
    fn into_signer_expectation(self) -> SignerExpectation {
        SignerExpectation::labelled(&self.0, self.1)
    }
}

impl IntoSignerExpectation for (&Address, String) {
    fn into_signer_expectation(self) -> SignerExpectation {
        SignerExpectation::labelled(self.0, self.1)
    }
}

/// One authorization use found anywhere in `env.auths()`.
#[derive(Debug, Clone)]
pub struct AuthUse {
    /// Signer that authorized this invocation tree.
    pub signer: Address,
    /// Contract called by the node, when the node is a contract call.
    pub contract: Option<Address>,
    /// Function or host-function name requested by the node.
    pub function: String,
    /// Path from the root invocation to this node.
    pub path: Vec<String>,
}

impl AuthUse {
    fn describe_request(&self) -> String {
        match &self.contract {
            Some(contract) => format!("contract {contract:?} function \"{}\"", self.function),
            None => self.function.clone(),
        }
    }
}

fn describe_address(address: &Address, label: Option<&str>) -> String {
    match label {
        Some(label) => format!("{label} ({address:?})"),
        None => format!("{address:?}"),
    }
}

fn node_function(invocation: &AuthorizedInvocation) -> (Option<Address>, String) {
    match &invocation.function {
        AuthorizedFunction::Contract((contract, name, _args)) => {
            (Some(contract.clone()), name.to_string())
        }
        AuthorizedFunction::CreateContractHostFn(_) => {
            (None, "create_contract host function".to_string())
        }
        AuthorizedFunction::CreateContractV2HostFn(_) => {
            (None, "create_contract v2 host function".to_string())
        }
    }
}

fn collect_uses(
    signer: &Address,
    invocation: &AuthorizedInvocation,
    path: &mut Vec<String>,
    out: &mut Vec<AuthUse>,
) {
    let (contract, function) = node_function(invocation);
    let label = match &contract {
        Some(contract) => format!("{contract:?}::{function}"),
        None => function.clone(),
    };
    path.push(label);
    out.push(AuthUse {
        signer: signer.clone(),
        contract,
        function,
        path: path.clone(),
    });
    for child in invocation.sub_invocations.iter() {
        collect_uses(signer, child, path, out);
    }
    path.pop();
}

/// Collect every authorization use from `env.auths()` at all sub-invocation depths.
pub fn collect_auth_uses(env: &Env) -> Vec<AuthUse> {
    let mut uses = Vec::new();
    for (signer, invocation) in env.auths() {
        let mut path = Vec::new();
        collect_uses(&signer, &invocation, &mut path, &mut uses);
    }
    uses
}

fn describe_uses(uses: &[AuthUse]) -> String {
    if uses.is_empty() {
        return "  (no authorizations recorded)".to_string();
    }
    uses.iter()
        .map(|auth_use| {
            format!(
                "  signer {:?} requested {} (depth {}, path: {})",
                auth_use.signer,
                auth_use.describe_request(),
                auth_use.path.len().saturating_sub(1),
                auth_use.path.join(" -> ")
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Implementation of `assert_auth_none!`.
#[doc(hidden)]
pub fn assert_auth_none_impl(env: &Env) {
    let uses = collect_auth_uses(env);
    if !uses.is_empty() {
        panic!(
            "assert_auth_none! failed: expected no authorizations, but found {}:\n{}",
            uses.len(),
            describe_uses(&uses)
        );
    }
}

/// Implementation of `assert_only_signers!`.
#[doc(hidden)]
pub fn assert_only_signers_impl(env: &Env, allowed: Vec<SignerExpectation>) {
    let uses = collect_auth_uses(env);
    let allowed_labels = allowed
        .iter()
        .map(SignerExpectation::describe)
        .collect::<Vec<_>>();
    let allowed_list = if allowed_labels.is_empty() {
        "(none)".to_string()
    } else {
        allowed_labels.join(", ")
    };

    let unexpected: Vec<&AuthUse> = uses
        .iter()
        .filter(|auth_use| {
            !allowed
                .iter()
                .any(|expectation| expectation.address() == &auth_use.signer)
        })
        .collect();

    if unexpected.is_empty() {
        return;
    }

    let lines = unexpected
        .iter()
        .map(|auth_use| {
            format!(
                "  unexpected signer {:?} requested {} (depth {}, path: {})",
                auth_use.signer,
                auth_use.describe_request(),
                auth_use.path.len().saturating_sub(1),
                auth_use.path.join(" -> ")
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    panic!(
        "assert_only_signers! failed: allowed signers [{}], but found {} unauthorized authorization(s):\n{}\nAll recorded authorizations:\n{}",
        allowed_list,
        unexpected.len(),
        lines,
        describe_uses(&uses)
    );
}

/// Assert that the most recent invocation required no authorizations.
///
/// Inspects every recorded authorization at every sub-invocation depth.
/// Fails with the signer, contract and function that requested each
/// unexpected authorization.
#[macro_export]
macro_rules! assert_auth_none {
    ($env:expr $(,)?) => {{
        $crate::auth_scope::assert_auth_none_impl(&$env)
    }};
}

/// Assert that the most recent invocation was authorized only by the listed
/// signers, at every sub-invocation depth.
///
/// Each entry is either an address or a labelled tuple `(addr, "role")`.
/// Role labels appear in every failure message.
///
/// ```ignore
/// assert_only_signers!(env, [(admin, "admin"), (guardian, "guardian")]);
/// assert_only_signers!(env, [alice]);
/// ```
#[macro_export]
macro_rules! assert_only_signers {
    ($env:expr, [ $($signer:expr),* $(,)? ] $(,)?) => {{
        let __allowed = vec![
            $( $crate::auth_scope::IntoSignerExpectation::into_signer_expectation($signer) ),*
        ];
        $crate::auth_scope::assert_only_signers_impl(&$env, __allowed)
    }};
}

#[cfg(test)]
mod tests {
    use super::*;
    use soroban_sdk::testutils::Address as _;
    use soroban_sdk::{contract, contractimpl, symbol_short, IntoVal};

    #[contract]
    pub struct Scope;

    #[contractimpl]
    impl Scope {
        pub fn read_only(_env: Env) -> u32 {
            7
        }

        pub fn admin_only(_env: Env, admin: Address) -> u32 {
            admin.require_auth();
            symbol_short!("ok");
            1
        }

        pub fn nested_admin(env: Env, admin: Address, child: Address) -> u32 {
            admin.require_auth();
            env.invoke_contract::<u32>(&child, &symbol_short!("helper"), (admin,).into_val(&env));
            2
        }
    }

    #[contract]
    pub struct Child;

    #[contractimpl]
    impl Child {
        pub fn helper(_env: Env, signer: Address) -> u32 {
            signer.require_auth();
            9
        }
    }

    fn failure_of(f: impl FnOnce()) -> String {
        let payload =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).expect_err("must panic");
        payload
            .downcast_ref::<String>()
            .cloned()
            .or_else(|| payload.downcast_ref::<&str>().map(ToString::to_string))
            .expect("text panic")
    }

    #[test]
    fn zero_auth_call_passes_auth_none() {
        let env = Env::default();
        let contract = env.register(Scope, ());
        let client = ScopeClient::new(&env, &contract);
        client.read_only();
        assert_auth_none!(env);
    }

    #[test]
    fn auth_none_flags_single_and_nested_signers() {
        let env = Env::default();
        env.mock_all_auths_allowing_non_root_auth();
        let contract = env.register(Scope, ());
        let client = ScopeClient::new(&env, &contract);
        let admin = Address::generate(&env);
        client.admin_only(&admin);
        let message = failure_of(|| assert_auth_none!(env));
        assert!(message.contains("requested"), "{message}");
        assert!(message.contains("admin_only"), "{message}");

        let env = Env::default();
        env.mock_all_auths_allowing_non_root_auth();
        let contract = env.register(Scope, ());
        let child = env.register(Child, ());
        let client = ScopeClient::new(&env, &contract);
        let admin = Address::generate(&env);
        client.nested_admin(&admin, &child);
        let message = failure_of(|| assert_auth_none!(env));
        assert!(message.contains("helper"), "{message}");
    }

    #[test]
    fn only_signers_accepts_single_and_multi_allowlists() {
        let env = Env::default();
        env.mock_all_auths_allowing_non_root_auth();
        let contract = env.register(Scope, ());
        let child = env.register(Child, ());
        let client = ScopeClient::new(&env, &contract);
        let admin = Address::generate(&env);
        client.nested_admin(&admin, &child);

        assert_only_signers!(env, [(admin.clone(), "admin")]);
        assert_only_signers!(env, [&admin]);
        let other = Address::generate(&env);
        assert_only_signers!(env, [(admin.clone(), "admin"), (other, "other")]);
    }

    #[test]
    fn only_signers_reports_unexpected_sub_call_signer_with_labels() {
        let env = Env::default();
        env.mock_all_auths_allowing_non_root_auth();
        let contract = env.register(Scope, ());
        let child = env.register(Child, ());
        let client = ScopeClient::new(&env, &contract);
        let admin = Address::generate(&env);
        client.nested_admin(&admin, &child);
        let guardian = Address::generate(&env);

        let message = failure_of(|| {
            assert_only_signers!(env, [(guardian.clone(), "guardian")]);
        });
        assert!(message.contains("guardian ("), "{message}");
        assert!(message.contains("unexpected signer"), "{message}");
        assert!(message.contains("helper"), "{message}");
        assert!(message.contains("depth 1"), "{message}");
    }
}
