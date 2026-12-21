//! Authorization surface auditing across recorded `Env::auths()` trees.
//!
//! Complex cross-contract routers can require overly broad authorizations, or
//! let an intermediate contract reach a privileged admin function on a
//! downstream contract. [`AuthSurfaceAuditor`] normalizes every recorded
//! [`AuthorizedInvocation`] tree into a privilege map of
//! `(caller_role, contract, function, sub_invocations)` and checks it against a
//! declarative [`AuthPolicy`].
//!
//! The report flags unauthorized root calls, unapproved sub-invocation targets,
//! unexpected admin calls, wildcard or unscoped argument authorizations, and
//! nesting deeper than the policy allows. Every violation carries the exact
//! call path from the root invoker to the offending sub-invocation, and the
//! report exports as Markdown or JSON.
//!
//! ```rust,ignore
//! let policy = AuthPolicy::new()
//!     .label(&router, "router")
//!     .label(&vault, "vault")
//!     .role(&user, "user")
//!     .allow("user", "router", "swap")
//!     .allow("router", "vault", "deposit")
//!     .admin_function("vault", "set_admin")
//!     .require_scoped_args("vault", "deposit")
//!     .max_nesting_depth(3);
//!
//! let mut auditor = AuthSurfaceAuditor::new(policy);
//! auditor.record_env(&env);
//! let report = auditor.audit();
//!
//! assert!(report.is_compliant(), "{}", report.to_markdown());
//! println!("{}", report.to_json_string());
//! ```

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{self, Write as _};

use serde::Serialize;
use soroban_sdk::testutils::{AuthorizedFunction, AuthorizedInvocation};
use soroban_sdk::{Address, Env, Symbol, TryFromVal, Val, Vec as SorobanVec};

/// Default maximum number of sub-invocation levels below a root call. The root
/// call is depth `0`, its direct sub-invocations depth `1`, and so on.
pub const DEFAULT_MAX_NESTING_DEPTH: usize = 4;

/// Default role allowed to call functions declared with
/// [`AuthPolicy::admin_function`].
pub const DEFAULT_ADMIN_ROLE: &str = "admin";

/// Argument tokens treated as wildcard or unscoped authorization markers.
pub const WILDCARD_ARGUMENT_TOKENS: [&str; 3] = ["*", "any", "all"];

/// A single contract function target in a policy rule.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Target {
    contract: String,
    function: String,
}

impl Target {
    fn new(contract: impl Into<String>, function: impl Into<String>) -> Self {
        Self {
            contract: contract.into(),
            function: function.into(),
        }
    }

    fn matches(
        &self,
        address: &Address,
        function: &str,
        labels: &BTreeMap<String, String>,
    ) -> bool {
        if self.function != function {
            return false;
        }
        let key = address_key(address);
        self.contract == key
            || labels
                .get(&key)
                .is_some_and(|label| label == &self.contract)
    }
}

/// One allowed caller -> contract::function rule.
#[derive(Debug, Clone, PartialEq, Eq)]
struct AllowedRule {
    caller: String,
    target: Target,
}

/// Declarative authorization policy for [`AuthSurfaceAuditor`].
///
/// Addresses are identified by their debug form unless a label is assigned with
/// [`AuthPolicy::label`]. Rules name either the label or the raw address key.
/// The `caller` of an [`AuthPolicy::allow`] rule is the invoker's role for a
/// root call, or the calling contract's label for a sub-invocation.
#[derive(Debug, Clone)]
pub struct AuthPolicy {
    roles: BTreeMap<String, String>,
    labels: BTreeMap<String, String>,
    allowed: Vec<AllowedRule>,
    admin_functions: Vec<Target>,
    admin_role: String,
    scoped_arg_functions: Vec<Target>,
    max_nesting_depth: usize,
}

impl Default for AuthPolicy {
    fn default() -> Self {
        Self::new()
    }
}

impl AuthPolicy {
    /// Create an empty policy with the default admin role and nesting limit.
    pub fn new() -> Self {
        Self {
            roles: BTreeMap::new(),
            labels: BTreeMap::new(),
            allowed: Vec::new(),
            admin_functions: Vec::new(),
            admin_role: DEFAULT_ADMIN_ROLE.to_string(),
            scoped_arg_functions: Vec::new(),
            max_nesting_depth: DEFAULT_MAX_NESTING_DEPTH,
        }
    }

    /// Give an address a human-readable label used in paths and reports.
    pub fn label(mut self, address: &Address, label: impl Into<String>) -> Self {
        self.labels.insert(address_key(address), label.into());
        self
    }

    /// Assign a caller role to an invoker address.
    pub fn role(mut self, address: &Address, role: impl Into<String>) -> Self {
        self.roles.insert(address_key(address), role.into());
        self
    }

    /// Allow `caller` (a role for root calls, a contract label for nested calls)
    /// to invoke `contract::function`.
    pub fn allow(
        mut self,
        caller: impl Into<String>,
        contract: impl Into<String>,
        function: impl Into<String>,
    ) -> Self {
        self.allowed.push(AllowedRule {
            caller: caller.into(),
            target: Target::new(contract, function),
        });
        self
    }

    /// Mark `contract::function` as a privileged admin function.
    ///
    /// Admin functions are accepted only as root calls whose invoker has the
    /// admin role; any intermediate contract invoking one is flagged.
    pub fn admin_function(
        mut self,
        contract: impl Into<String>,
        function: impl Into<String>,
    ) -> Self {
        self.admin_functions.push(Target::new(contract, function));
        self
    }

    /// Change the role permitted to call admin functions. Defaults to
    /// [`DEFAULT_ADMIN_ROLE`].
    pub fn admin_role(mut self, role: impl Into<String>) -> Self {
        self.admin_role = role.into();
        self
    }

    /// Require argument scoping for `contract::function`.
    ///
    /// A recorded authorization with zero arguments for this target is reported
    /// as a wildcard/unscoped argument authorization.
    pub fn require_scoped_args(
        mut self,
        contract: impl Into<String>,
        function: impl Into<String>,
    ) -> Self {
        self.scoped_arg_functions
            .push(Target::new(contract, function));
        self
    }

    /// Limit sub-invocation nesting to `depth` levels below the root call.
    pub fn max_nesting_depth(mut self, depth: usize) -> Self {
        self.max_nesting_depth = depth;
        self
    }

    fn role_for(&self, address: &Address) -> String {
        let key = address_key(address);
        self.roles
            .get(&key)
            .or_else(|| self.labels.get(&key))
            .cloned()
            .unwrap_or(key)
    }

    fn label_for(&self, address: &Address) -> String {
        let key = address_key(address);
        self.labels.get(&key).cloned().unwrap_or(key)
    }

    fn is_allowed(&self, caller: &str, address: &Address, function: &str) -> bool {
        self.allowed.iter().any(|rule| {
            rule.caller == caller && rule.target.matches(address, function, &self.labels)
        })
    }

    fn is_admin_function(&self, address: &Address, function: &str) -> bool {
        self.admin_functions
            .iter()
            .any(|target| target.matches(address, function, &self.labels))
    }

    fn requires_scoped_args(&self, address: &Address, function: &str) -> bool {
        self.scoped_arg_functions
            .iter()
            .any(|target| target.matches(address, function, &self.labels))
    }
}

/// One hop in a recorded authorization path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AuthPathStep {
    pub contract: String,
    pub function: String,
}

impl fmt::Display for AuthPathStep {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}::{}", self.contract, self.function)
    }
}

/// Kind of authorization policy violation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthViolationKind {
    /// A root call is not allowed for the invoker's role.
    UnauthorizedPrivilegeCrossing,
    /// A nested sub-invocation targets a function its caller is not allowed to reach.
    UnapprovedSubInvocationTarget,
    /// A privileged admin function was called by a non-admin or intermediate contract.
    UnexpectedAdminCall,
    /// An authorization uses wildcard marker arguments or omits required argument scoping.
    WildcardArgumentAuthorization,
    /// Sub-invocation nesting is deeper than the policy allows.
    ExcessiveNestingDepth,
}

impl AuthViolationKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            AuthViolationKind::UnauthorizedPrivilegeCrossing => "unauthorized_privilege_crossing",
            AuthViolationKind::UnapprovedSubInvocationTarget => "unapproved_sub_invocation_target",
            AuthViolationKind::UnexpectedAdminCall => "unexpected_admin_call",
            AuthViolationKind::WildcardArgumentAuthorization => "wildcard_argument_authorization",
            AuthViolationKind::ExcessiveNestingDepth => "excessive_nesting_depth",
        }
    }
}

/// One policy violation, including the exact path from root invoker to offender.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AuthViolation {
    pub kind: AuthViolationKind,
    pub invoker: String,
    pub caller_role: String,
    /// Call path from the root invocation down to the offending invocation.
    pub path: Vec<AuthPathStep>,
    pub contract: String,
    pub function: String,
    pub message: String,
}

impl AuthViolation {
    /// The exact call path, rendered as
    /// `invoker [role] -> contract::function -> ...`.
    pub fn call_path(&self) -> String {
        let mut parts = vec![format!("{} [{}]", self.invoker, self.caller_role)];
        parts.extend(self.path.iter().map(ToString::to_string));
        parts.join(" -> ")
    }
}

impl fmt::Display for AuthViolation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "[{}] {}: {}",
            self.kind.as_str(),
            self.call_path(),
            self.message
        )
    }
}

/// One row of the privilege map: a root role's reachable authorization surface.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PrivilegeEntry {
    pub caller_role: String,
    pub contract: String,
    pub function: String,
    /// Direct child invocations recorded under this function, sorted and unique.
    pub sub_invocations: Vec<String>,
    /// How many recorded authorization trees contributed this entry.
    pub invocations: usize,
}

/// Audited privilege map and violations.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AuthReport {
    pub invocations: usize,
    pub privileges: Vec<PrivilegeEntry>,
    pub violations: Vec<AuthViolation>,
}

impl AuthReport {
    /// Every distinct `(caller_role, contract, function, sub_invocations)` row.
    pub fn privileges(&self) -> &[PrivilegeEntry] {
        &self.privileges
    }

    /// Every policy violation, in traversal order.
    pub fn violations(&self) -> &[AuthViolation] {
        &self.violations
    }

    /// Whether the recorded authorization trees satisfy the policy.
    pub fn is_compliant(&self) -> bool {
        self.violations.is_empty()
    }

    /// Whether any policy violation was found.
    pub fn has_violations(&self) -> bool {
        !self.is_compliant()
    }

    /// Panic with the Markdown report when any violation exists.
    pub fn assert_compliant(&self) {
        assert!(
            self.is_compliant(),
            "authorization surface violates the policy:\n{}",
            self.to_markdown()
        );
    }

    /// Export the privilege matrix and violations as Markdown.
    pub fn to_markdown(&self) -> String {
        let mut out = String::from("## Authorization surface audit\n\n");
        let status = if self.is_compliant() {
            "COMPLIANT"
        } else {
            "VIOLATIONS"
        };
        let _ = writeln!(
            out,
            "**Status:** {status} ({} violation(s))  ",
            self.violations.len()
        );
        let _ = writeln!(out, "**Recorded authorizations:** {}\n", self.invocations);

        out.push_str("### Privilege matrix\n\n");
        if self.privileges.is_empty() {
            out.push_str("_No authorizations recorded._\n\n");
        } else {
            out.push_str("| Caller role | Contract | Function | Sub-invocations | Invocations |\n");
            out.push_str("| --- | --- | --- | --- | ---: |\n");
            for entry in &self.privileges {
                let subs = if entry.sub_invocations.is_empty() {
                    "-".to_string()
                } else {
                    entry
                        .sub_invocations
                        .iter()
                        .map(|sub| format!("`{}`", escape_markdown(sub)))
                        .collect::<Vec<_>>()
                        .join(", ")
                };
                let _ = writeln!(
                    out,
                    "| `{}` | `{}` | `{}` | {} | {} |",
                    escape_markdown(&entry.caller_role),
                    escape_markdown(&entry.contract),
                    escape_markdown(&entry.function),
                    subs,
                    entry.invocations
                );
            }
            out.push('\n');
        }

        out.push_str("### Violations\n\n");
        if self.violations.is_empty() {
            out.push_str("_No violations._\n");
        } else {
            for violation in &self.violations {
                let _ = writeln!(
                    out,
                    "- `{}` `{}` — {}",
                    violation.kind.as_str(),
                    escape_markdown(&violation.call_path()),
                    escape_markdown(&violation.message)
                );
            }
        }
        out
    }

    /// Export the privilege map and violations as pretty-printed JSON.
    pub fn to_json_string(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }
}

/// Collects recorded authorization trees across test runs and audits them.
#[derive(Debug, Clone, Default)]
pub struct AuthSurfaceAuditor {
    policy: AuthPolicy,
    recorded: Vec<RecordedAuthorization>,
}

#[derive(Debug, Clone)]
struct RecordedAuthorization {
    invoker: Address,
    root: RecordedNode,
}

#[derive(Debug, Clone)]
struct RecordedNode {
    contract: Address,
    function: String,
    arg_count: usize,
    wildcard_args: bool,
    sub_invocations: Vec<RecordedNode>,
}

impl AuthSurfaceAuditor {
    /// Create an auditor using `policy`.
    pub fn new(policy: AuthPolicy) -> Self {
        Self {
            policy,
            recorded: Vec::new(),
        }
    }

    /// Create an auditor and immediately record the authorizations in `env`.
    pub fn from_env(env: &Env, policy: AuthPolicy) -> Self {
        let mut auditor = Self::new(policy);
        auditor.record_env(env);
        auditor
    }

    /// The policy applied by this auditor.
    pub fn policy(&self) -> &AuthPolicy {
        &self.policy
    }

    /// Record the `Env::auths()` trees of the most recent invocation.
    pub fn record_env(&mut self, env: &Env) -> &mut Self {
        let auths = env.auths();
        self.record_auths(env, &auths);
        self
    }

    /// Record explicit `(invoker, AuthorizedInvocation)` trees using `env` to
    /// inspect argument values.
    pub fn record_auths(
        &mut self,
        env: &Env,
        auths: &[(Address, AuthorizedInvocation)],
    ) -> &mut Self {
        for (invoker, invocation) in auths {
            if let Some(root) = normalize_node(env, invocation) {
                self.recorded.push(RecordedAuthorization {
                    invoker: invoker.clone(),
                    root,
                });
            }
        }
        self
    }

    /// Number of recorded authorization trees.
    pub fn recorded_count(&self) -> usize {
        self.recorded.len()
    }

    /// Build the privilege map and check all recorded trees against the policy.
    pub fn audit(&self) -> AuthReport {
        let mut privilege_builders: BTreeMap<(String, String, String), PrivilegeBuilder> =
            BTreeMap::new();
        let mut violations = Vec::new();

        for recorded in &self.recorded {
            let invoker_label = self.policy.label_for(&recorded.invoker);
            let caller_role = self.policy.role_for(&recorded.invoker);

            collect_privileges(
                &self.policy,
                &recorded.root,
                &caller_role,
                &mut privilege_builders,
            );

            let mut path = Vec::new();
            audit_node(
                &self.policy,
                &recorded.root,
                &invoker_label,
                &caller_role,
                &caller_role,
                true,
                &mut path,
                &mut violations,
            );
        }

        let privileges = privilege_builders
            .into_iter()
            .map(
                |((caller_role, contract, function), builder)| PrivilegeEntry {
                    caller_role,
                    contract,
                    function,
                    sub_invocations: builder.sub_invocations.into_iter().collect(),
                    invocations: builder.invocations,
                },
            )
            .collect();

        AuthReport {
            invocations: self.recorded.len(),
            privileges,
            violations,
        }
    }

    /// Alias for [`AuthSurfaceAuditor::audit`].
    pub fn analyze(&self) -> AuthReport {
        self.audit()
    }
}

#[derive(Default)]
struct PrivilegeBuilder {
    sub_invocations: BTreeSet<String>,
    invocations: usize,
}

fn collect_privileges(
    policy: &AuthPolicy,
    node: &RecordedNode,
    caller_role: &str,
    out: &mut BTreeMap<(String, String, String), PrivilegeBuilder>,
) {
    let contract = policy.label_for(&node.contract);
    let key = (caller_role.to_string(), contract, node.function.clone());
    let builder = out.entry(key).or_default();
    builder.invocations += 1;
    for child in &node.sub_invocations {
        builder.sub_invocations.insert(format!(
            "{}::{}",
            policy.label_for(&child.contract),
            child.function
        ));
    }
    for child in &node.sub_invocations {
        collect_privileges(policy, child, caller_role, out);
    }
}

#[allow(clippy::too_many_arguments)]
fn audit_node(
    policy: &AuthPolicy,
    node: &RecordedNode,
    invoker_label: &str,
    root_role: &str,
    caller: &str,
    is_root: bool,
    path: &mut Vec<AuthPathStep>,
    violations: &mut Vec<AuthViolation>,
) {
    let contract = policy.label_for(&node.contract);
    path.push(AuthPathStep {
        contract: contract.clone(),
        function: node.function.clone(),
    });
    let depth = path.len().saturating_sub(1);
    let caller_for_rules = if is_root { root_role } else { caller };

    if policy.is_admin_function(&node.contract, &node.function) {
        if depth > 0 || caller_for_rules != policy.admin_role.as_str() {
            push_violation(
                violations,
                AuthViolationKind::UnexpectedAdminCall,
                invoker_label,
                root_role,
                path,
                &contract,
                &node.function,
                format!(
                    "admin function {}::{} requires root role \"{}\" but was called by \"{}\" at depth {}",
                    contract, node.function, policy.admin_role, caller_for_rules, depth
                ),
            );
        }
    } else if !policy.is_allowed(caller_for_rules, &node.contract, &node.function) {
        let kind = if is_root {
            AuthViolationKind::UnauthorizedPrivilegeCrossing
        } else {
            AuthViolationKind::UnapprovedSubInvocationTarget
        };
        push_violation(
            violations,
            kind,
            invoker_label,
            root_role,
            path,
            &contract,
            &node.function,
            format!(
                "caller \"{}\" is not allowed to invoke {}::{}",
                caller_for_rules, contract, node.function
            ),
        );
    }

    if node.wildcard_args {
        push_violation(
            violations,
            AuthViolationKind::WildcardArgumentAuthorization,
            invoker_label,
            root_role,
            path,
            &contract,
            &node.function,
            format!(
                "{}::{} authorizes wildcard argument markers",
                contract, node.function
            ),
        );
    } else if policy.requires_scoped_args(&node.contract, &node.function) && node.arg_count == 0 {
        push_violation(
            violations,
            AuthViolationKind::WildcardArgumentAuthorization,
            invoker_label,
            root_role,
            path,
            &contract,
            &node.function,
            format!(
                "{}::{} requires scoped arguments but recorded an empty argument list",
                contract, node.function
            ),
        );
    }

    if depth > policy.max_nesting_depth {
        push_violation(
            violations,
            AuthViolationKind::ExcessiveNestingDepth,
            invoker_label,
            root_role,
            path,
            &contract,
            &node.function,
            format!(
                "sub-invocation depth {} exceeds policy maximum {}",
                depth, policy.max_nesting_depth
            ),
        );
    }

    for child in &node.sub_invocations {
        audit_node(
            policy,
            child,
            invoker_label,
            root_role,
            &contract,
            false,
            path,
            violations,
        );
    }
    path.pop();
}

#[allow(clippy::too_many_arguments)]
fn push_violation(
    violations: &mut Vec<AuthViolation>,
    kind: AuthViolationKind,
    invoker: &str,
    caller_role: &str,
    path: &[AuthPathStep],
    contract: &str,
    function: &str,
    message: String,
) {
    violations.push(AuthViolation {
        kind,
        invoker: invoker.to_string(),
        caller_role: caller_role.to_string(),
        path: path.to_vec(),
        contract: contract.to_string(),
        function: function.to_string(),
        message,
    });
}

fn normalize_node(env: &Env, invocation: &AuthorizedInvocation) -> Option<RecordedNode> {
    let AuthorizedFunction::Contract((contract, function, args)) = &invocation.function else {
        return None;
    };
    let sub_invocations = invocation
        .sub_invocations
        .iter()
        .filter_map(|child| normalize_node(env, child))
        .collect();
    Some(RecordedNode {
        contract: contract.clone(),
        function: function.to_string(),
        arg_count: args.len() as usize,
        wildcard_args: contains_wildcard_arg(env, args),
        sub_invocations,
    })
}

fn contains_wildcard_arg(env: &Env, args: &SorobanVec<Val>) -> bool {
    args.iter().any(|arg| {
        if let Ok(symbol) = Symbol::try_from_val(env, &arg) {
            return is_wildcard_token(&symbol.to_string());
        }
        if let Ok(text) = soroban_sdk::String::try_from_val(env, &arg) {
            return is_wildcard_token(&text.to_string());
        }
        false
    })
}

fn is_wildcard_token(token: &str) -> bool {
    let lowered = token.to_ascii_lowercase();
    WILDCARD_ARGUMENT_TOKENS
        .iter()
        .any(|wildcard| lowered == *wildcard)
}

fn address_key(address: &Address) -> String {
    format!("{address:?}")
}

fn escape_markdown(text: &str) -> String {
    text.replace('|', "\\|").replace('\n', " ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use soroban_sdk::testutils::Address as _;
    use soroban_sdk::{contract, contractimpl, IntoVal};

    #[contract]
    pub struct AuthRouter;

    #[contractimpl]
    impl AuthRouter {
        pub fn swap(env: Env, user: Address, vault: Address, token: Address) {
            user.require_auth();
            AuthVaultClient::new(&env, &vault).settle(&user, &token);
        }

        pub fn admin_swap(env: Env, user: Address, vault: Address) {
            user.require_auth();
            AuthVaultClient::new(&env, &vault).set_admin(&user);
        }
    }

    #[contract]
    pub struct AuthVault;

    #[contractimpl]
    impl AuthVault {
        pub fn settle(env: Env, user: Address, token: Address) {
            user.require_auth();
            AuthTokenClient::new(&env, &token).transfer(&user);
        }

        pub fn set_admin(_env: Env, admin: Address) {
            admin.require_auth();
        }

        pub fn unscoped(env: Env, admin: Address) {
            admin.require_auth_for_args(SorobanVec::new(&env));
        }

        pub fn wildcard(env: Env, admin: Address) {
            let marker: Val = Symbol::new(&env, "any").into_val(&env);
            admin.require_auth_for_args(soroban_sdk::vec![&env, marker]);
        }
    }

    #[contract]
    pub struct AuthToken;

    #[contractimpl]
    impl AuthToken {
        pub fn transfer(user: Address) {
            user.require_auth();
        }
    }

    struct Fixture {
        env: Env,
        router: Address,
        vault: Address,
        token: Address,
        user: Address,
    }

    fn fixture() -> Fixture {
        let env = Env::default();
        env.mock_all_auths();
        let router = env.register(AuthRouter, ());
        let vault = env.register(AuthVault, ());
        let token = env.register(AuthToken, ());
        let user = Address::generate(&env);
        Fixture {
            env,
            router,
            vault,
            token,
            user,
        }
    }

    fn compliant_policy(fx: &Fixture) -> AuthPolicy {
        AuthPolicy::new()
            .label(&fx.router, "router")
            .label(&fx.vault, "vault")
            .label(&fx.token, "token")
            .label(&fx.user, "alice")
            .role(&fx.user, "user")
            .allow("user", "router", "swap")
            .allow("router", "vault", "settle")
            .allow("vault", "token", "transfer")
    }

    #[test]
    fn compliant_multi_hop_tree_builds_privilege_map() {
        let fx = fixture();
        AuthRouterClient::new(&fx.env, &fx.router).swap(&fx.user, &fx.vault, &fx.token);

        let report = AuthSurfaceAuditor::from_env(&fx.env, compliant_policy(&fx)).audit();

        assert!(report.is_compliant(), "{}", report.to_markdown());
        assert_eq!(report.invocations, 1);
        assert_eq!(report.privileges().len(), 3);

        let root = report
            .privileges()
            .iter()
            .find(|entry| entry.function == "swap")
            .unwrap();
        assert_eq!(root.caller_role, "user");
        assert_eq!(root.contract, "router");
        assert_eq!(root.sub_invocations, vec!["vault::settle"]);

        let mid = report
            .privileges()
            .iter()
            .find(|entry| entry.function == "settle")
            .unwrap();
        assert_eq!(mid.sub_invocations, vec!["token::transfer"]);

        let leaf = report
            .privileges()
            .iter()
            .find(|entry| entry.function == "transfer")
            .unwrap();
        assert!(leaf.sub_invocations.is_empty());

        let json: serde_json::Value = serde_json::from_str(&report.to_json_string()).unwrap();
        assert_eq!(json["invocations"], 1);
        assert_eq!(json["violations"].as_array().unwrap().len(), 0);
        assert_eq!(json["privileges"].as_array().unwrap().len(), 3);

        let markdown = report.to_markdown();
        assert!(markdown.contains("**Status:** COMPLIANT"));
        assert!(markdown.contains("| `user` | `router` | `swap` | `vault::settle` | 1 |"));
        assert!(markdown.contains("_No violations._"));
    }

    #[test]
    fn unapproved_sub_invocation_reports_exact_call_path() {
        let fx = fixture();
        AuthRouterClient::new(&fx.env, &fx.router).swap(&fx.user, &fx.vault, &fx.token);

        let policy = AuthPolicy::new()
            .label(&fx.router, "router")
            .label(&fx.vault, "vault")
            .label(&fx.token, "token")
            .label(&fx.user, "alice")
            .role(&fx.user, "user")
            .allow("user", "router", "swap")
            .allow("router", "vault", "settle");

        let report = AuthSurfaceAuditor::from_env(&fx.env, policy).audit();

        assert!(!report.is_compliant());
        let violation = report
            .violations()
            .iter()
            .find(|v| v.kind == AuthViolationKind::UnapprovedSubInvocationTarget)
            .expect("expected unapproved sub-invocation finding");
        assert_eq!(
            violation.call_path(),
            "alice [user] -> router::swap -> vault::settle -> token::transfer"
        );
        assert_eq!(violation.contract, "token");
        assert_eq!(violation.function, "transfer");

        let markdown = report.to_markdown();
        assert!(markdown.contains("**Status:** VIOLATIONS"));
        assert!(markdown.contains("unapproved_sub_invocation_target"));
        assert!(
            markdown.contains("alice [user] -> router::swap -> vault::settle -> token::transfer")
        );
    }

    #[test]
    fn unauthorized_root_call_is_flagged() {
        let fx = fixture();
        AuthRouterClient::new(&fx.env, &fx.router).swap(&fx.user, &fx.vault, &fx.token);

        let policy = AuthPolicy::new()
            .label(&fx.router, "router")
            .label(&fx.vault, "vault")
            .label(&fx.token, "token")
            .label(&fx.user, "alice")
            .role(&fx.user, "guest")
            .allow("user", "router", "swap");

        let report = AuthSurfaceAuditor::from_env(&fx.env, policy).audit();
        let violation = report
            .violations()
            .iter()
            .find(|v| v.kind == AuthViolationKind::UnauthorizedPrivilegeCrossing)
            .expect("expected unauthorized root call");
        assert_eq!(violation.call_path(), "alice [guest] -> router::swap");
    }

    #[test]
    fn intermediate_contract_cannot_call_admin_sub_invocation() {
        let fx = fixture();
        AuthRouterClient::new(&fx.env, &fx.router).admin_swap(&fx.user, &fx.vault);

        let policy = compliant_policy(&fx)
            .allow("user", "router", "admin_swap")
            .allow("router", "vault", "set_admin")
            .admin_function("vault", "set_admin");

        let report = AuthSurfaceAuditor::from_env(&fx.env, policy).audit();
        let violation = report
            .violations()
            .iter()
            .find(|v| v.kind == AuthViolationKind::UnexpectedAdminCall)
            .expect("expected unexpected admin call");
        assert_eq!(
            violation.call_path(),
            "alice [user] -> router::admin_swap -> vault::set_admin"
        );
    }

    #[test]
    fn direct_admin_call_from_admin_role_is_compliant() {
        let fx = fixture();
        let admin = Address::generate(&fx.env);
        AuthVaultClient::new(&fx.env, &fx.vault).set_admin(&admin);

        let policy = AuthPolicy::new()
            .label(&fx.vault, "vault")
            .label(&admin, "root_admin")
            .role(&admin, "admin")
            .admin_function("vault", "set_admin");

        let report = AuthSurfaceAuditor::from_env(&fx.env, policy).audit();
        assert!(report.is_compliant(), "{}", report.to_markdown());
        assert_eq!(report.privileges()[0].caller_role, "admin");
    }

    #[test]
    fn wildcard_and_unscoped_argument_authorizations_are_flagged() {
        let fx = fixture();

        let wildcard_policy = AuthPolicy::new()
            .label(&fx.vault, "vault")
            .label(&fx.user, "alice")
            .role(&fx.user, "user")
            .allow("user", "vault", "wildcard");
        AuthVaultClient::new(&fx.env, &fx.vault).wildcard(&fx.user);
        let wildcard_report = AuthSurfaceAuditor::from_env(&fx.env, wildcard_policy).audit();
        assert!(wildcard_report.violations().iter().any(|v| {
            v.kind == AuthViolationKind::WildcardArgumentAuthorization
                && v.call_path() == "alice [user] -> vault::wildcard"
        }));

        let unscoped_policy = AuthPolicy::new()
            .label(&fx.vault, "vault")
            .label(&fx.user, "alice")
            .role(&fx.user, "user")
            .allow("user", "vault", "unscoped")
            .require_scoped_args("vault", "unscoped");
        AuthVaultClient::new(&fx.env, &fx.vault).unscoped(&fx.user);
        let unscoped_report = AuthSurfaceAuditor::from_env(&fx.env, unscoped_policy).audit();
        assert!(unscoped_report.violations().iter().any(|v| {
            v.kind == AuthViolationKind::WildcardArgumentAuthorization
                && v.path.last().unwrap().function == "unscoped"
        }));
    }

    #[test]
    fn excessive_nesting_depth_is_flagged_with_full_path() {
        let fx = fixture();
        AuthRouterClient::new(&fx.env, &fx.router).swap(&fx.user, &fx.vault, &fx.token);

        let policy = compliant_policy(&fx).max_nesting_depth(1);

        let report = AuthSurfaceAuditor::from_env(&fx.env, policy).audit();
        let violation = report
            .violations()
            .iter()
            .find(|v| v.kind == AuthViolationKind::ExcessiveNestingDepth)
            .expect("expected excessive depth violation");
        assert_eq!(
            violation.call_path(),
            "alice [user] -> router::swap -> vault::settle -> token::transfer"
        );
    }

    #[test]
    fn recordings_across_runs_are_aggregated() {
        let fx = fixture();
        AuthRouterClient::new(&fx.env, &fx.router).swap(&fx.user, &fx.vault, &fx.token);

        let mut auditor = AuthSurfaceAuditor::new(compliant_policy(&fx));
        auditor.record_env(&fx.env);
        auditor.record_env(&fx.env);

        let report = auditor.analyze();
        assert_eq!(report.invocations, 2);
        assert_eq!(auditor.recorded_count(), 2);
        assert!(report.is_compliant());
        assert!(report
            .privileges()
            .iter()
            .all(|entry| entry.invocations == 2));
    }

    #[test]
    fn empty_auditor_exports_clean_report() {
        let report = AuthSurfaceAuditor::new(AuthPolicy::new()).audit();
        assert!(report.is_compliant());
        assert_eq!(report.invocations, 0);
        assert!(report
            .to_markdown()
            .contains("_No authorizations recorded._"));
        let json: serde_json::Value = serde_json::from_str(&report.to_json_string()).unwrap();
        assert_eq!(json["privileges"], serde_json::json!([]));
        assert_eq!(json["violations"], serde_json::json!([]));
    }
}
