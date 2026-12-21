//! Soroban contract factory and batch-deployment fixture.
//!
//! [`ProtocolSuiteBuilder`] registers named contract blueprints, declares
//! labelled child instances with dependencies, deploys them in order, runs
//! post-deploy initialization hooks, and returns a [`ProtocolSuite`] with typed
//! address lookup, snapshot/restore, and reset hooks.

use std::collections::BTreeMap;
use std::fmt;

use soroban_sdk::testutils::Ledger as _;
use soroban_sdk::{Address, Env};

/// Errors reported before deployment starts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SuiteError {
    DuplicateInstance(String),
    UnknownBlueprint {
        instance: String,
        blueprint: String,
    },
    MissingDependency {
        instance: String,
        dependency: String,
    },
    UnknownInstance(String),
}

impl fmt::Display for SuiteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SuiteError::DuplicateInstance(name) => {
                write!(f, "duplicate instance name `{name}`")
            }
            SuiteError::UnknownBlueprint {
                instance,
                blueprint,
            } => write!(
                f,
                "instance `{instance}` references unknown blueprint `{blueprint}`"
            ),
            SuiteError::MissingDependency {
                instance,
                dependency,
            } => write!(
                f,
                "instance `{instance}` depends on missing instance `{dependency}`"
            ),
            SuiteError::UnknownInstance(name) => write!(f, "unknown instance `{name}`"),
        }
    }
}

impl std::error::Error for SuiteError {}

type DeployFn = Box<dyn Fn(&Env) -> Address>;
type InitHook = Box<dyn Fn(&Env, &Address, &ProtocolSuite)>;
type ResetHook = Box<dyn Fn(&Env, &Address)>;

struct BlueprintSpec {
    deploy: DeployFn,
}

struct InstanceSpec {
    label: String,
    blueprint: String,
    dependencies: Vec<String>,
}

struct InitSpec {
    label: String,
    hook: InitHook,
}

struct ResetSpec {
    label: String,
    hook: ResetHook,
}

/// Snapshot of the suite clock and deployed labels.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SuiteSnapshot {
    pub timestamp: u64,
    pub sequence: u32,
    pub labels: Vec<String>,
}

/// Deployed multi-contract topology with address lookup and lifecycle helpers.
pub struct ProtocolSuite {
    pub env: Env,
    addresses: BTreeMap<String, Address>,
    order: Vec<String>,
    reset_hooks: Vec<(String, ResetHook)>,
    initial_timestamp: u64,
    initial_sequence: u32,
}

impl ProtocolSuite {
    /// Typed address lookup by instance label.
    ///
    /// # Panics
    ///
    /// Panics with the list of deployed labels when `label` is unknown.
    pub fn address(&self, label: &str) -> Address {
        self.addresses.get(label).cloned().unwrap_or_else(|| {
            panic!(
                "unknown suite instance `{label}`; deployed labels: {}",
                self.order.join(", ")
            )
        })
    }

    pub fn try_address(&self, label: &str) -> Option<&Address> {
        self.addresses.get(label)
    }

    pub fn labels(&self) -> &[String] {
        &self.order
    }

    pub fn len(&self) -> usize {
        self.addresses.len()
    }

    pub fn is_empty(&self) -> bool {
        self.addresses.is_empty()
    }

    /// Captures the ledger clock and deployed labels.
    pub fn snapshot(&self) -> SuiteSnapshot {
        SuiteSnapshot {
            timestamp: self.env.ledger().timestamp(),
            sequence: self.env.ledger().sequence(),
            labels: self.order.clone(),
        }
    }

    /// Restores the ledger clock and runs every registered reset hook.
    pub fn restore(&self, snapshot: &SuiteSnapshot) {
        self.env.ledger().set_timestamp(snapshot.timestamp);
        self.env.ledger().set_sequence_number(snapshot.sequence);
        for (label, hook) in &self.reset_hooks {
            if let Some(address) = self.addresses.get(label) {
                hook(&self.env, address);
            }
        }
    }

    /// Resets the suite to its initial clock and runs every reset hook.
    pub fn reset(&self) {
        let snapshot = SuiteSnapshot {
            timestamp: self.initial_timestamp,
            sequence: self.initial_sequence,
            labels: self.order.clone(),
        };
        self.restore(&snapshot);
    }
}

/// Builds a deterministic multi-contract protocol suite.
pub struct ProtocolSuiteBuilder {
    env: Env,
    blueprints: BTreeMap<String, BlueprintSpec>,
    instances: Vec<InstanceSpec>,
    init_hooks: Vec<InitSpec>,
    reset_hooks: Vec<ResetSpec>,
}

impl ProtocolSuiteBuilder {
    pub fn new(env: &Env) -> Self {
        Self {
            env: env.clone(),
            blueprints: BTreeMap::new(),
            instances: Vec::new(),
            init_hooks: Vec::new(),
            reset_hooks: Vec::new(),
        }
    }

    /// Registers a named contract blueprint.
    pub fn register_blueprint<F>(&mut self, name: &str, deploy: F) -> &mut Self
    where
        F: Fn(&Env) -> Address + 'static,
    {
        self.blueprints.insert(
            name.to_string(),
            BlueprintSpec {
                deploy: Box::new(deploy),
            },
        );
        self
    }

    /// Declares a labelled child instance and the labels it depends on.
    pub fn register_instance(
        &mut self,
        label: &str,
        blueprint: &str,
        dependencies: &[&str],
    ) -> &mut Self {
        self.instances.push(InstanceSpec {
            label: label.to_string(),
            blueprint: blueprint.to_string(),
            dependencies: dependencies.iter().map(|dep| (*dep).to_string()).collect(),
        });
        self
    }

    /// Adds an ordered post-deploy initialization hook for `label`.
    pub fn add_init_hook<F>(&mut self, label: &str, hook: F) -> &mut Self
    where
        F: Fn(&Env, &Address, &ProtocolSuite) + 'static,
    {
        self.init_hooks.push(InitSpec {
            label: label.to_string(),
            hook: Box::new(hook),
        });
        self
    }

    /// Adds a reset hook invoked for `label` on suite reset/restore.
    pub fn add_reset_hook<F>(&mut self, label: &str, hook: F) -> &mut Self
    where
        F: Fn(&Env, &Address) + 'static,
    {
        self.reset_hooks.push(ResetSpec {
            label: label.to_string(),
            hook: Box::new(hook),
        });
        self
    }

    fn validate(&self) -> Result<(), SuiteError> {
        let mut seen = BTreeMap::new();
        for instance in &self.instances {
            if seen.insert(instance.label.clone(), true).is_some() {
                return Err(SuiteError::DuplicateInstance(instance.label.clone()));
            }
            if !self.blueprints.contains_key(&instance.blueprint) {
                return Err(SuiteError::UnknownBlueprint {
                    instance: instance.label.clone(),
                    blueprint: instance.blueprint.clone(),
                });
            }
        }
        for instance in &self.instances {
            for dependency in &instance.dependencies {
                if !seen.contains_key(dependency) {
                    return Err(SuiteError::MissingDependency {
                        instance: instance.label.clone(),
                        dependency: dependency.clone(),
                    });
                }
            }
        }
        Ok(())
    }

    /// Validates and deploys every child, then runs init hooks in order.
    pub fn build(self) -> Result<ProtocolSuite, SuiteError> {
        self.validate()?;
        let mut addresses = BTreeMap::new();
        let mut order = Vec::new();
        for instance in &self.instances {
            let blueprint = self
                .blueprints
                .get(&instance.blueprint)
                .expect("validated blueprint exists");
            let address = (blueprint.deploy)(&self.env);
            addresses.insert(instance.label.clone(), address);
            order.push(instance.label.clone());
        }
        let initial_timestamp = self.env.ledger().timestamp();
        let initial_sequence = self.env.ledger().sequence();
        let reset_hooks: Vec<(String, ResetHook)> = self
            .reset_hooks
            .into_iter()
            .map(|spec| (spec.label, spec.hook))
            .collect();
        let suite = ProtocolSuite {
            env: self.env.clone(),
            addresses,
            order,
            reset_hooks,
            initial_timestamp,
            initial_sequence,
        };
        for hook in &self.init_hooks {
            let address = suite.address(&hook.label);
            (hook.hook)(&self.env, &address, &suite);
        }
        Ok(suite)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use soroban_sdk::testutils::Address as _;
    use soroban_sdk::{contract, contractimpl, symbol_short, Symbol};

    #[contract]
    pub struct SuiteToken;

    #[contractimpl]
    impl SuiteToken {
        pub fn initialize(env: Env, admin: Address) {
            env.storage()
                .instance()
                .set(&symbol_short!("admin"), &admin);
        }

        pub fn admin(env: Env) -> Address {
            env.storage()
                .instance()
                .get(&symbol_short!("admin"))
                .unwrap()
        }
    }

    #[contract]
    pub struct SuitePool;

    #[contractimpl]
    impl SuitePool {
        pub fn initialize(env: Env, token: Address, factory: Address) {
            env.storage()
                .instance()
                .set(&symbol_short!("token"), &token);
            env.storage()
                .instance()
                .set(&symbol_short!("factory"), &factory);
        }

        pub fn token(env: Env) -> Address {
            env.storage()
                .instance()
                .get(&symbol_short!("token"))
                .unwrap()
        }

        pub fn factory(env: Env) -> Address {
            env.storage()
                .instance()
                .get(&symbol_short!("factory"))
                .unwrap()
        }
    }

    #[contract]
    pub struct SuiteFactory;

    #[contractimpl]
    impl SuiteFactory {
        pub fn initialize(env: Env, pool: Address) {
            env.storage().instance().set(&symbol_short!("pool"), &pool);
        }

        pub fn pool(env: Env) -> Address {
            env.storage()
                .instance()
                .get(&symbol_short!("pool"))
                .unwrap()
        }
    }

    #[test]
    fn deploys_three_tier_factory_pool_token_suite_and_wires_it() {
        let env = Env::default();
        env.mock_all_auths();
        let admin = Address::generate(&env);
        let mut builder = ProtocolSuiteBuilder::new(&env);
        builder
            .register_blueprint("token", |env| env.register(SuiteToken, ()))
            .register_blueprint("pool", |env| env.register(SuitePool, ()))
            .register_blueprint("factory", |env| env.register(SuiteFactory, ()))
            .register_instance("token", "token", &[])
            .register_instance("pool_usdc_xlm", "pool", &["token"])
            .register_instance("factory", "factory", &["pool_usdc_xlm"]);

        let admin_for_token = admin.clone();
        builder.add_init_hook("token", move |env, address, _suite| {
            SuiteTokenClient::new(env, address).initialize(&admin_for_token);
        });
        builder.add_init_hook("pool_usdc_xlm", |env, address, suite| {
            let factory = suite.address("factory");
            let token = suite.address("token");
            SuitePoolClient::new(env, address).initialize(&token, &factory);
        });
        builder.add_init_hook("factory", |env, address, suite| {
            let pool = suite.address("pool_usdc_xlm");
            SuiteFactoryClient::new(env, address).initialize(&pool);
        });

        let suite = builder.build().expect("suite builds");
        assert_eq!(suite.len(), 3);
        assert_eq!(suite.labels().len(), 3);
        let token = suite.address("token");
        let pool = suite.address("pool_usdc_xlm");
        let factory = suite.address("factory");
        assert_eq!(SuiteTokenClient::new(&env, &token).admin(), admin);
        assert_eq!(SuitePoolClient::new(&env, &pool).token(), token);
        assert_eq!(SuitePoolClient::new(&env, &pool).factory(), factory);
        assert_eq!(SuiteFactoryClient::new(&env, &factory).pool(), pool);
        assert!(suite.try_address("missing").is_none());
    }

    #[test]
    fn rejects_duplicate_names_and_missing_dependencies() {
        let env = Env::default();
        let mut builder = ProtocolSuiteBuilder::new(&env);
        builder
            .register_blueprint("token", |env| env.register(SuiteToken, ()))
            .register_instance("token", "token", &[])
            .register_instance("token", "token", &[]);
        assert_eq!(
            builder.build().err(),
            Some(SuiteError::DuplicateInstance("token".to_string()))
        );

        let mut builder = ProtocolSuiteBuilder::new(&env);
        builder
            .register_blueprint("pool", |env| env.register(SuitePool, ()))
            .register_instance("pool", "pool", &["token"]);
        assert_eq!(
            builder.build().err(),
            Some(SuiteError::MissingDependency {
                instance: "pool".to_string(),
                dependency: "token".to_string(),
            })
        );

        let mut builder = ProtocolSuiteBuilder::new(&env);
        builder.register_instance("pool", "pool", &[]);
        assert_eq!(
            builder.build().err(),
            Some(SuiteError::UnknownBlueprint {
                instance: "pool".to_string(),
                blueprint: "pool".to_string(),
            })
        );
    }

    #[test]
    fn snapshot_and_reset_restore_clock_and_run_hooks() {
        use std::cell::Cell;
        use std::rc::Rc;

        let env = Env::default();
        env.mock_all_auths();
        env.ledger().set_timestamp(1_000);
        env.ledger().set_sequence_number(10);
        let resets = Rc::new(Cell::new(0u32));
        let resets_hook = Rc::clone(&resets);

        let mut builder = ProtocolSuiteBuilder::new(&env);
        builder
            .register_blueprint("token", |env| env.register(SuiteToken, ()))
            .register_instance("token", "token", &[])
            .add_reset_hook("token", move |_env, _address| {
                resets_hook.set(resets_hook.get() + 1);
            });
        let suite = builder.build().unwrap();
        let snapshot = suite.snapshot();
        assert_eq!(snapshot.timestamp, 1_000);
        assert_eq!(snapshot.sequence, 10);

        env.ledger().set_timestamp(9_999);
        env.ledger().set_sequence_number(99);
        suite.reset();
        assert_eq!(env.ledger().timestamp(), 1_000);
        assert_eq!(env.ledger().sequence(), 10);
        assert_eq!(resets.get(), 1);

        env.ledger().set_timestamp(5_000);
        suite.restore(&snapshot);
        assert_eq!(env.ledger().timestamp(), 1_000);
        assert_eq!(resets.get(), 2);
        let _: Symbol = symbol_short!("ok");
    }
}
