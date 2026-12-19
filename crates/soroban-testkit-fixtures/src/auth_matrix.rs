//! Declarative access-control matrix runner.
//!
//! [`AuthMatrixRunner`] registers named roles, role addresses, and contract
//! actions together with the exact set of roles each action authorizes. It
//! runs every `(action, role)` pair and renders a Markdown RBAC permission
//! matrix, flagging actions that succeed for an unauthorized role (`❌ LEAK`)
//! or fail for an authorized one.

use std::fmt;

#[cfg(test)]
use soroban_sdk::String as SorobanString;
use soroban_sdk::{contract, contracterror, contractimpl, Address, Env};

/// The four conventional roles used by the runner.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Role {
    Admin,
    Guardian,
    User,
    Attacker,
}

impl Role {
    pub const ALL: [Role; 4] = [Role::Admin, Role::Guardian, Role::User, Role::Attacker];

    pub fn name(self) -> &'static str {
        match self {
            Role::Admin => "Admin",
            Role::Guardian => "Guardian",
            Role::User => "User",
            Role::Attacker => "Attacker",
        }
    }
}

impl fmt::Display for Role {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// Error returned by the bundled RBAC test contract.
#[contracterror]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum AuthMatrixError {
    Unauthorized = 1,
}

/// Reference role-gated contract used to exercise [`AuthMatrixRunner`].
#[contract]
pub struct RoleGatedContract;

const ADMIN_KEY: soroban_sdk::Symbol = soroban_sdk::symbol_short!("admin");
const GUARDIAN_KEY: soroban_sdk::Symbol = soroban_sdk::symbol_short!("guardian");
const USER_KEY: soroban_sdk::Symbol = soroban_sdk::symbol_short!("user");

#[contractimpl]
impl RoleGatedContract {
    pub fn init(env: Env, admin: Address, guardian: Address, user: Address) {
        env.storage().instance().set(&ADMIN_KEY, &admin);
        env.storage().instance().set(&GUARDIAN_KEY, &guardian);
        env.storage().instance().set(&USER_KEY, &user);
    }

    pub fn admin_only(env: Env, caller: Address) -> Result<(), AuthMatrixError> {
        caller.require_auth();
        let admin: Address = env.storage().instance().get(&ADMIN_KEY).unwrap();
        if caller != admin {
            return Err(AuthMatrixError::Unauthorized);
        }
        Ok(())
    }

    pub fn admin_or_guardian(env: Env, caller: Address) -> Result<(), AuthMatrixError> {
        caller.require_auth();
        let admin: Address = env.storage().instance().get(&ADMIN_KEY).unwrap();
        let guardian: Address = env.storage().instance().get(&GUARDIAN_KEY).unwrap();
        if caller != admin && caller != guardian {
            return Err(AuthMatrixError::Unauthorized);
        }
        Ok(())
    }

    pub fn user_action(env: Env, caller: Address) -> Result<(), AuthMatrixError> {
        caller.require_auth();
        let admin: Address = env.storage().instance().get(&ADMIN_KEY).unwrap();
        let guardian: Address = env.storage().instance().get(&GUARDIAN_KEY).unwrap();
        let user: Address = env.storage().instance().get(&USER_KEY).unwrap();
        if caller != admin && caller != guardian && caller != user {
            return Err(AuthMatrixError::Unauthorized);
        }
        Ok(())
    }

    /// Deliberately missing authorization and role checks.
    pub fn unprotected_admin(_env: Env, _caller: Address) -> Result<(), AuthMatrixError> {
        Ok(())
    }
}

/// One cell of the permission matrix.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MatrixCell {
    /// Authorized role succeeded: `✅ Allowed`.
    Allowed,
    /// Unauthorized role failed: `🛑 Blocked`.
    Blocked,
    /// The contract disagreed with its declared policy: `❌ LEAK`.
    Leak,
}

impl MatrixCell {
    pub fn emoji(self) -> &'static str {
        match self {
            MatrixCell::Allowed => "✅ Allowed",
            MatrixCell::Blocked => "🛑 Blocked",
            MatrixCell::Leak => "❌ LEAK",
        }
    }
}

/// Result of checking one action under one role.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MatrixEntry {
    pub action: String,
    pub role: Role,
    pub authorized: bool,
    pub succeeded: bool,
    pub cell: MatrixCell,
    pub detail: String,
}

/// Full matrix report across every action and role.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuthMatrixReport {
    pub entries: Vec<MatrixEntry>,
    pub roles: Vec<Role>,
    pub actions: Vec<String>,
}

impl AuthMatrixReport {
    /// The cell for a given action and role.
    pub fn cell(&self, action: &str, role: Role) -> Option<MatrixCell> {
        self.entries
            .iter()
            .find(|entry| entry.action == action && entry.role == role)
            .map(|entry| entry.cell)
    }

    pub fn leaks(&self) -> Vec<&MatrixEntry> {
        self.entries
            .iter()
            .filter(|entry| entry.cell == MatrixCell::Leak)
            .collect()
    }

    pub fn passed(&self) -> bool {
        self.leaks().is_empty()
    }

    /// Renders the Markdown RBAC permission matrix.
    pub fn to_markdown(&self) -> String {
        let mut out = String::from("| Action |");
        for role in &self.roles {
            out.push_str(&format!(" {} |", role.name()));
        }
        out.push('\n');
        out.push_str("|---|");
        for _ in &self.roles {
            out.push_str("---|");
        }
        out.push('\n');
        for action in &self.actions {
            out.push_str(&format!("| `{action}` |"));
            for role in &self.roles {
                let cell = self
                    .cell(action, *role)
                    .map(MatrixCell::emoji)
                    .unwrap_or("—");
                out.push_str(&format!(" {cell} |"));
            }
            out.push('\n');
        }
        out
    }

    #[track_caller]
    pub fn assert_pass(&self) {
        assert!(self.passed(), "RBAC matrix leaked:\n{}", self.to_markdown());
    }
}

type ActionFn = Box<dyn Fn(&Env, &Address) -> Result<(), String>>;

struct ActionSpec {
    name: String,
    authorized: Vec<Role>,
    call: ActionFn,
}

/// Runs the full action × role grid and checks declared authorization policy.
pub struct AuthMatrixRunner {
    env: Env,
    roles: Vec<(Role, Address)>,
    actions: Vec<ActionSpec>,
}

impl AuthMatrixRunner {
    pub fn new(env: &Env) -> Self {
        Self {
            env: env.clone(),
            roles: Vec::new(),
            actions: Vec::new(),
        }
    }

    /// Registers the four default roles (Admin, Guardian, User, Attacker) by name.
    pub fn with_default_roles(
        env: &Env,
        admin: Address,
        guardian: Address,
        user: Address,
        attacker: Address,
    ) -> Self {
        let mut runner = Self::new(env);
        runner.register_role(Role::Admin, admin);
        runner.register_role(Role::Guardian, guardian);
        runner.register_role(Role::User, user);
        runner.register_role(Role::Attacker, attacker);
        runner
    }

    pub fn register_role(&mut self, role: Role, address: Address) -> &mut Self {
        self.roles.push((role, address));
        self
    }

    /// Registers an action with the exact set of roles allowed to call it.
    pub fn register_action<F>(&mut self, name: &str, authorized: &[Role], call: F) -> &mut Self
    where
        F: Fn(&Env, &Address) -> Result<(), String> + 'static,
    {
        self.actions.push(ActionSpec {
            name: name.to_string(),
            authorized: authorized.to_vec(),
            call: Box::new(call),
        });
        self
    }

    /// Executes every `(action, role)` pair and builds the report.
    pub fn run(&self) -> AuthMatrixReport {
        let mut entries = Vec::new();
        let mut actions = Vec::new();
        let role_list: Vec<Role> = self.roles.iter().map(|(role, _)| *role).collect();
        for action in &self.actions {
            actions.push(action.name.clone());
            for (role, address) in &self.roles {
                let authorized = action.authorized.contains(role);
                let outcome = (action.call)(&self.env, address);
                let succeeded = outcome.is_ok();
                let cell = match (authorized, succeeded) {
                    (true, true) => MatrixCell::Allowed,
                    (false, false) => MatrixCell::Blocked,
                    _ => MatrixCell::Leak,
                };
                let detail = match &outcome {
                    Ok(()) => "succeeded".to_string(),
                    Err(error) => error.clone(),
                };
                entries.push(MatrixEntry {
                    action: action.name.clone(),
                    role: *role,
                    authorized,
                    succeeded,
                    cell,
                    detail,
                });
            }
        }
        AuthMatrixReport {
            entries,
            roles: role_list,
            actions,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use soroban_sdk::testutils::Address as _;
    use soroban_sdk::InvokeError;

    fn map_result<T, E: std::fmt::Debug, F: std::fmt::Debug>(
        result: Result<Result<T, E>, Result<F, InvokeError>>,
    ) -> Result<(), String> {
        match result {
            Ok(Ok(_)) => Ok(()),
            Ok(Err(error)) => Err(format!("{error:?}")),
            Err(Ok(error)) => Err(format!("{error:?}")),
            Err(Err(error)) => Err(format!("{error:?}")),
        }
    }

    fn setup() -> (Env, Address) {
        let env = Env::default();
        env.mock_all_auths();
        let contract = env.register(RoleGatedContract, ());
        let client = RoleGatedContractClient::new(&env, &contract);
        let admin = Address::generate(&env);
        let guardian = Address::generate(&env);
        let user = Address::generate(&env);
        client.init(&admin, &guardian, &user);
        (env, contract)
    }

    #[test]
    fn compliant_rbac_contract_passes_full_matrix() {
        let env = Env::default();
        env.mock_all_auths();
        let contract = env.register(RoleGatedContract, ());
        let client = RoleGatedContractClient::new(&env, &contract);
        let admin = Address::generate(&env);
        let guardian = Address::generate(&env);
        let user = Address::generate(&env);
        let attacker = Address::generate(&env);
        client.init(&admin, &guardian, &user);

        let mut runner = AuthMatrixRunner::with_default_roles(
            &env,
            admin.clone(),
            guardian.clone(),
            user.clone(),
            attacker.clone(),
        );
        for (name, allowed) in [
            ("admin_only", vec![Role::Admin]),
            ("admin_or_guardian", vec![Role::Admin, Role::Guardian]),
            ("user_action", vec![Role::Admin, Role::Guardian, Role::User]),
        ] {
            let id = contract.clone();
            runner.register_action(name, &allowed, move |env, caller| match name {
                "admin_only" => {
                    map_result(RoleGatedContractClient::new(env, &id).try_admin_only(caller))
                }
                "admin_or_guardian" => {
                    map_result(RoleGatedContractClient::new(env, &id).try_admin_or_guardian(caller))
                }
                _ => map_result(RoleGatedContractClient::new(env, &id).try_user_action(caller)),
            });
        }

        let report = runner.run();
        report.assert_pass();
        assert_eq!(report.entries.len(), 12);
        assert_eq!(
            report.cell("admin_only", Role::Admin),
            Some(MatrixCell::Allowed)
        );
        assert_eq!(
            report.cell("admin_only", Role::Attacker),
            Some(MatrixCell::Blocked)
        );
        let markdown = report.to_markdown();
        assert!(markdown.contains("| Action | Admin | Guardian | User | Attacker |"));
        assert!(markdown.contains("✅ Allowed"));
        assert!(markdown.contains("🛑 Blocked"));
    }

    #[test]
    fn unprotected_admin_method_is_flagged_as_leak() {
        let (_env2, _) = setup();
        let env = Env::default();
        env.mock_all_auths();
        let contract = env.register(RoleGatedContract, ());
        let client = RoleGatedContractClient::new(&env, &contract);
        let admin = Address::generate(&env);
        let guardian = Address::generate(&env);
        let user = Address::generate(&env);
        let attacker = Address::generate(&env);
        client.init(&admin, &guardian, &user);

        let mut runner =
            AuthMatrixRunner::with_default_roles(&env, admin, guardian, user, attacker);
        let id = contract.clone();
        runner.register_action("admin_only", &[Role::Admin], move |env, caller| {
            map_result(RoleGatedContractClient::new(env, &id).try_admin_only(caller))
        });
        let id2 = contract.clone();
        runner.register_action("unprotected_admin", &[Role::Admin], move |env, caller| {
            map_result(RoleGatedContractClient::new(env, &id2).try_unprotected_admin(caller))
        });

        let report = runner.run();
        assert!(!report.passed());
        let leaks = report.leaks();
        assert_eq!(leaks.len(), 3);
        assert!(leaks
            .iter()
            .all(|entry| entry.action == "unprotected_admin"));
        assert!(report
            .to_markdown()
            .contains("| `unprotected_admin` | ✅ Allowed | ❌ LEAK | ❌ LEAK | ❌ LEAK |"));
    }

    #[test]
    fn soroban_string_import_is_usable() {
        let env = Env::default();
        let value = SorobanString::from_str(&env, "ok");
        assert_eq!(value.len(), 2);
    }
}
