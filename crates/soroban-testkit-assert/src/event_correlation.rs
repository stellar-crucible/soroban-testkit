//! Cross-contract event correlation assertions.
//!
//! In multi-contract flows (Router -> Vault -> Token) a parent event such as
//! `SwapInitiated` must pair with downstream child events such as `Transfer`.
//! [`EventCorrelationMatcher`] pairs the two streams by field value or a custom
//! predicate, checks 1-to-1 or 1-to-many arity, and optionally enforces causal
//! ordering (parent before child).
//!
//! Failures print unmatched parent events, orphaned child events, and
//! out-of-order pairs. [`assert_events_correlated!`] is the macro form.

use std::fmt;

use soroban_sdk::testutils::Events as _;
use soroban_sdk::xdr::{ContractEvent, ScVal};
use soroban_sdk::{Address, Env, TryFromVal};

use crate::events::{event_topics, has_topic, EventData};

/// One event captured from the environment for correlation.
#[derive(Debug, Clone)]
pub struct CorrelatedEvent {
    /// Position in the invocation's event stream (0-based).
    pub index: usize,
    /// Emitting contract address rendered as debug text.
    pub contract: String,
    /// Topic symbols in order.
    pub topics: Vec<String>,
    /// Raw data payload.
    pub data: ScVal,
}

impl CorrelatedEvent {
    fn describe(&self) -> String {
        format!(
            "#{} topics={:?} contract={} data={:?}",
            self.index, self.topics, self.contract, self.data
        )
    }
}

/// How many child events each parent event may match.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CorrelationArity {
    /// Each parent must match exactly one child, and each child one parent.
    OneToOne,
    /// Each parent may match one or more children; every child must match a parent.
    OneToMany,
}

#[allow(clippy::type_complexity)]
enum Correlation<'a> {
    Field(String),
    Predicate(Box<dyn Fn(&EventData<'_>, &EventData<'_>) -> bool + 'a>),
}

impl fmt::Debug for Correlation<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Correlation::Field(name) => write!(f, "field({name})"),
            Correlation::Predicate(_) => write!(f, "predicate"),
        }
    }
}

/// Result of correlating parent and child event streams.
#[derive(Debug, Clone)]
pub struct EventCorrelationReport {
    pub parent_count: usize,
    pub child_count: usize,
    /// Matched pairs as `(parent index, child index)`.
    pub pairs: Vec<(usize, usize)>,
    pub unmatched_parents: Vec<CorrelatedEvent>,
    pub orphaned_children: Vec<CorrelatedEvent>,
    /// `(parent, child)` pairs where the child came before the parent.
    pub out_of_order_pairs: Vec<(CorrelatedEvent, CorrelatedEvent)>,
    /// Human-readable 1-to-1 arity violations.
    pub arity_violations: Vec<String>,
}

impl EventCorrelationReport {
    pub fn is_ok(&self) -> bool {
        self.unmatched_parents.is_empty()
            && self.orphaned_children.is_empty()
            && self.out_of_order_pairs.is_empty()
            && self.arity_violations.is_empty()
    }

    /// Render the failure diagnostic tables.
    pub fn diagnostic(&self) -> String {
        let mut out = String::from("assert_events_correlated! failed:\n");
        out.push_str(&format!(
            "  parents: {}  children: {}  matched pairs: {}\n",
            self.parent_count,
            self.child_count,
            self.pairs.len()
        ));

        out.push_str(&format!(
            "  Unmatched parent events ({}):\n",
            self.unmatched_parents.len()
        ));
        for event in &self.unmatched_parents {
            out.push_str(&format!("    {}\n", event.describe()));
        }

        out.push_str(&format!(
            "  Orphaned child events ({}):\n",
            self.orphaned_children.len()
        ));
        for event in &self.orphaned_children {
            out.push_str(&format!("    {}\n", event.describe()));
        }

        out.push_str(&format!(
            "  Out-of-order pairs ({}):\n",
            self.out_of_order_pairs.len()
        ));
        for (parent, child) in &self.out_of_order_pairs {
            out.push_str(&format!(
                "    parent {} came after child {}\n",
                parent.describe(),
                child.describe()
            ));
        }

        if !self.arity_violations.is_empty() {
            out.push_str(&format!(
                "  Arity violations ({}):\n",
                self.arity_violations.len()
            ));
            for violation in &self.arity_violations {
                out.push_str(&format!("    {violation}\n"));
            }
        }
        out
    }

    /// Panic with the diagnostic tables when correlation failed.
    #[track_caller]
    pub fn assert_correlated(&self) {
        if !self.is_ok() {
            panic!("{}", self.diagnostic());
        }
    }
}

/// Matcher pairing a parent event stream with a child event stream.
pub struct EventCorrelationMatcher<'a> {
    env: &'a Env,
    parent_topic: Option<String>,
    child_topic: Option<String>,
    parent_contract: Option<Address>,
    child_contract: Option<Address>,
    correlation: Option<Correlation<'a>>,
    arity: CorrelationArity,
    strict_order: bool,
}

impl<'a> fmt::Debug for EventCorrelationMatcher<'a> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EventCorrelationMatcher")
            .field("parent_topic", &self.parent_topic)
            .field("child_topic", &self.child_topic)
            .field("correlation", &self.correlation)
            .field("arity", &self.arity)
            .field("strict_order", &self.strict_order)
            .finish()
    }
}

impl<'a> EventCorrelationMatcher<'a> {
    pub fn new(env: &'a Env) -> Self {
        Self {
            env,
            parent_topic: None,
            child_topic: None,
            parent_contract: None,
            child_contract: None,
            correlation: None,
            arity: CorrelationArity::OneToMany,
            strict_order: false,
        }
    }

    /// Topic symbol that identifies parent events.
    pub fn parent_topic(mut self, topic: impl Into<String>) -> Self {
        self.parent_topic = Some(topic.into());
        self
    }

    /// Topic symbol that identifies child events.
    pub fn child_topic(mut self, topic: impl Into<String>) -> Self {
        self.child_topic = Some(topic.into());
        self
    }

    /// Restrict parent events to one emitting contract.
    pub fn parent_contract(mut self, contract: &Address) -> Self {
        self.parent_contract = Some(contract.clone());
        self
    }

    /// Restrict child events to one emitting contract.
    pub fn child_contract(mut self, contract: &Address) -> Self {
        self.child_contract = Some(contract.clone());
        self
    }

    /// Correlate events by a named field in a map-shaped payload.
    pub fn correlate_by_field(mut self, field: impl Into<String>) -> Self {
        self.correlation = Some(Correlation::Field(field.into()));
        self
    }

    /// Correlate events with a custom predicate over parent and child payloads.
    pub fn correlate_with(
        mut self,
        predicate: impl Fn(&EventData<'_>, &EventData<'_>) -> bool + 'a,
    ) -> Self {
        self.correlation = Some(Correlation::Predicate(Box::new(predicate)));
        self
    }

    /// Require exactly one child per parent and one parent per child.
    pub fn one_to_one(mut self) -> Self {
        self.arity = CorrelationArity::OneToOne;
        self
    }

    /// Allow one or more children per parent (default).
    pub fn one_to_many(mut self) -> Self {
        self.arity = CorrelationArity::OneToMany;
        self
    }

    /// Require every matched child to appear after its parent.
    pub fn strict_order(mut self, strict: bool) -> Self {
        self.strict_order = strict;
        self
    }

    /// Require causal ordering (parent before child).
    pub fn require_causal_order(self) -> Self {
        self.strict_order(true)
    }

    fn matches_filter(
        &self,
        event: &ContractEvent,
        topic: &Option<String>,
        contract: &Option<Address>,
    ) -> bool {
        if let Some(topic) = topic {
            if !has_topic(event, topic) {
                return false;
            }
        }
        if let Some(contract) = contract {
            if !self.address_matches(contract, event) {
                return false;
            }
        }
        true
    }

    fn collect(&self, topic: &Option<String>, contract: &Option<Address>) -> Vec<CorrelatedEvent> {
        let all = self.env.events().all();
        all.events()
            .iter()
            .enumerate()
            .filter(|(_, event)| self.matches_filter(event, topic, contract))
            .map(|(index, event)| {
                let soroban_sdk::xdr::ContractEventBody::V0(body) = &event.body;
                CorrelatedEvent {
                    index,
                    contract: event
                        .contract_id
                        .as_ref()
                        .map(|id| format!("{id:?}"))
                        .unwrap_or_else(|| "<none>".to_string()),
                    topics: event_topics(event),
                    data: body.data.clone(),
                }
            })
            .collect()
    }

    fn correlates(&self, parent: &CorrelatedEvent, child: &CorrelatedEvent) -> bool {
        match &self.correlation {
            Some(Correlation::Field(field)) => {
                let p = EventData::new(self.env, parent.data.clone());
                let c = EventData::new(self.env, child.data.clone());
                match (p.field(field), c.field(field)) {
                    (Some(a), Some(b)) => a.raw() == b.raw(),
                    _ => false,
                }
            }
            Some(Correlation::Predicate(predicate)) => {
                let p = EventData::new(self.env, parent.data.clone());
                let c = EventData::new(self.env, child.data.clone());
                predicate(&p, &c)
            }
            None => false,
        }
    }

    /// Correlate and build the full report without panicking.
    pub fn correlate(&self) -> EventCorrelationReport {
        let parents = self.collect(&self.parent_topic, &self.parent_contract);
        let children = self.collect(&self.child_topic, &self.child_contract);
        let mut used_child = vec![false; children.len()];
        let mut pairs = Vec::new();
        let mut unmatched_parents = Vec::new();
        let mut out_of_order_pairs = Vec::new();
        let mut arity_violations = Vec::new();

        for parent in &parents {
            let candidates: Vec<usize> = children
                .iter()
                .enumerate()
                .filter(|(i, child)| !used_child[*i] && self.correlates(parent, child))
                .map(|(i, _)| i)
                .collect();

            if candidates.is_empty() {
                unmatched_parents.push(parent.clone());
                continue;
            }

            let chosen = match self.arity {
                CorrelationArity::OneToOne => {
                    if candidates.len() > 1 {
                        let extra: Vec<usize> = candidates
                            .iter()
                            .skip(1)
                            .map(|i| children[*i].index)
                            .collect();
                        arity_violations.push(format!(
                            "parent #{} matched {} children (expected exactly 1); extra child indices: {:?}",
                            parent.index,
                            candidates.len(),
                            extra
                        ));
                    }
                    vec![candidates[0]]
                }
                CorrelationArity::OneToMany => candidates,
            };

            for child_idx in chosen {
                used_child[child_idx] = true;
                let child = &children[child_idx];
                pairs.push((parent.index, child.index));
                if self.strict_order && child.index <= parent.index {
                    out_of_order_pairs.push((parent.clone(), child.clone()));
                }
            }
        }

        let orphaned_children: Vec<CorrelatedEvent> = children
            .into_iter()
            .enumerate()
            .filter(|(i, _)| !used_child[*i])
            .map(|(_, child)| child)
            .collect();

        EventCorrelationReport {
            parent_count: parents.len(),
            child_count: pairs.len() + orphaned_children.len(),
            pairs,
            unmatched_parents,
            orphaned_children,
            out_of_order_pairs,
            arity_violations,
        }
    }

    /// Panic with the diagnostic tables when correlation fails.
    #[track_caller]
    pub fn assert_correlated(&self) {
        self.correlate().assert_correlated();
    }
}

impl EventCorrelationMatcher<'_> {
    fn address_matches(&self, address: &Address, event: &ContractEvent) -> bool {
        let Ok(ScVal::Address(soroban_sdk::xdr::ScAddress::Contract(wanted))) =
            ScVal::try_from_val(self.env, &address.to_val())
        else {
            return false;
        };
        event.contract_id.as_ref() == Some(&wanted)
    }
}

/// Assert that parent and child event streams correlate.
///
/// Field form:
/// ```rust,ignore
/// assert_events_correlated!(env, parent = "SwapInitiated", child = "Transfer", field = "order_id");
/// assert_events_correlated!(env, parent = "SwapInitiated", child = "Transfer", field = "order_id", one_to_one, strict);
/// ```
///
/// Predicate form:
/// ```rust,ignore
/// assert_events_correlated!(
///     env,
///     parent = "SwapInitiated",
///     child = "Transfer",
///     pred = |p, c| p.field("order_id").map(|f| f.raw().clone()) == c.field("order_id").map(|f| f.raw().clone())
/// );
/// ```
///
/// A pre-built [`EventCorrelationMatcher`] can also be passed directly.
#[macro_export]
macro_rules! __event_correlation_apply {
    ($matcher:expr $(,)?) => { $matcher };
    ($matcher:expr, one_to_one $(, $rest:ident)*) => {
        $crate::__event_correlation_apply!($matcher.one_to_one() $(, $rest)*)
    };
    ($matcher:expr, one_to_many $(, $rest:ident)*) => {
        $crate::__event_correlation_apply!($matcher.one_to_many() $(, $rest)*)
    };
    ($matcher:expr, strict $(, $rest:ident)*) => {
        $crate::__event_correlation_apply!($matcher.strict_order(true) $(, $rest)*)
    };
}

#[macro_export]
macro_rules! assert_events_correlated {
    ($matcher:expr $(,)?) => {{
        $matcher.assert_correlated()
    }};
    ($env:expr, parent = $parent:expr, child = $child:expr, field = $field:expr $(, $opt:ident)* $(,)?) => {{
        let __matcher = $crate::event_correlation::EventCorrelationMatcher::new(&$env)
            .parent_topic($parent)
            .child_topic($child)
            .correlate_by_field($field);
        let __matcher = $crate::__event_correlation_apply!(__matcher $(, $opt)*);
        __matcher.assert_correlated()
    }};
    ($env:expr, parent = $parent:expr, child = $child:expr, pred = $pred:expr $(, $opt:ident)* $(,)?) => {{
        let __matcher = $crate::event_correlation::EventCorrelationMatcher::new(&$env)
            .parent_topic($parent)
            .child_topic($child)
            .correlate_with($pred);
        let __matcher = $crate::__event_correlation_apply!(__matcher $(, $opt)*);
        __matcher.assert_correlated()
    }};
}

#[cfg(test)]
mod tests {
    use super::*;
    use soroban_sdk::testutils::Address as _;
    use soroban_sdk::{contract, contractevent, contractimpl, symbol_short, Env};

    #[contract]
    pub struct Parent;

    #[contractevent(topics = ["SwapInitiated"])]
    #[derive(Clone)]
    pub struct SwapInitiated {
        pub order_id: u32,
        pub user: Address,
        pub amount: i128,
    }

    #[contractevent(topics = ["Transfer"])]
    #[derive(Clone)]
    pub struct Transfer {
        pub order_id: u32,
        pub amount: i128,
    }

    #[contractimpl]
    impl Parent {
        pub fn emit_par(env: Env, order_id: u32, user: Address, amount: i128) {
            SwapInitiated {
                order_id,
                user,
                amount,
            }
            .publish(&env);
        }
    }

    #[contract]
    pub struct Child;

    #[contractimpl]
    impl Child {
        pub fn emit_chd(env: Env, order_id: u32, amount: i128) {
            Transfer { order_id, amount }.publish(&env);
        }
    }

    // Use a helper that runs both contracts inside one top-level invocation so
    // their events share one event stream.
    #[contract]
    pub struct Router;

    #[contractimpl]
    impl Router {
        pub fn route(env: Env, parent: Address, child: Address, order_id: u32, user: Address) {
            let parent_id = parent;
            let child_id = child;
            env.invoke_contract::<()>(
                &parent_id,
                &symbol_short!("emit_par"),
                soroban_sdk::vec![
                    &env,
                    soroban_sdk::IntoVal::<Env, soroban_sdk::Val>::into_val(&order_id, &env),
                    soroban_sdk::IntoVal::<Env, soroban_sdk::Val>::into_val(&user, &env),
                    soroban_sdk::IntoVal::<Env, soroban_sdk::Val>::into_val(&1_000i128, &env),
                ],
            );
            env.invoke_contract::<()>(
                &child_id,
                &symbol_short!("emit_chd"),
                soroban_sdk::vec![
                    &env,
                    soroban_sdk::IntoVal::<Env, soroban_sdk::Val>::into_val(&order_id, &env),
                    soroban_sdk::IntoVal::<Env, soroban_sdk::Val>::into_val(&1_000i128, &env),
                ],
            );
        }

        pub fn route_reversed(
            env: Env,
            parent: Address,
            child: Address,
            order_id: u32,
            user: Address,
        ) {
            env.invoke_contract::<()>(
                &child,
                &symbol_short!("emit_chd"),
                soroban_sdk::vec![
                    &env,
                    soroban_sdk::IntoVal::<Env, soroban_sdk::Val>::into_val(&order_id, &env),
                    soroban_sdk::IntoVal::<Env, soroban_sdk::Val>::into_val(&1_000i128, &env),
                ],
            );
            env.invoke_contract::<()>(
                &parent,
                &symbol_short!("emit_par"),
                soroban_sdk::vec![
                    &env,
                    soroban_sdk::IntoVal::<Env, soroban_sdk::Val>::into_val(&order_id, &env),
                    soroban_sdk::IntoVal::<Env, soroban_sdk::Val>::into_val(&user, &env),
                    soroban_sdk::IntoVal::<Env, soroban_sdk::Val>::into_val(&1_000i128, &env),
                ],
            );
        }
    }

    #[test]
    fn one_to_one_correlates_by_field() {
        let env = Env::default();
        let parent = env.register(Parent, ());
        let child = env.register(Child, ());
        let router = env.register(Router, ());
        let user = Address::generate(&env);
        RouterClient::new(&env, &router).route(&parent, &child, &7, &user);

        assert_events_correlated!(
            env,
            parent = "SwapInitiated",
            child = "Transfer",
            field = "order_id",
            one_to_one,
            strict
        );
    }

    #[test]
    fn predicate_correlation_passes() {
        let env = Env::default();
        let parent = env.register(Parent, ());
        let child = env.register(Child, ());
        let router = env.register(Router, ());
        let user = Address::generate(&env);
        RouterClient::new(&env, &router).route(&parent, &child, &7, &user);

        assert_events_correlated!(
            env,
            parent = "SwapInitiated",
            child = "Transfer",
            pred = |p, c| p.field("order_id").map(|f| f.raw().clone())
                == c.field("order_id").map(|f| f.raw().clone()),
            one_to_one,
            strict
        );
    }

    #[test]
    fn missing_child_reports_unmatched_parent() {
        let env = Env::default();
        let parent = env.register(Parent, ());
        let child = env.register(Child, ());
        let router = env.register(Router, ());
        let user = Address::generate(&env);
        RouterClient::new(&env, &router).route(&parent, &child, &7, &user);

        let report = EventCorrelationMatcher::new(&env)
            .parent_topic("SwapInitiated")
            .child_topic("Transfer")
            .correlate_by_field("amount")
            .one_to_one()
            .correlate();
        // amounts match (1000 == 1000), so this should actually pass; now use
        // an unknown field to force a missing child pairing.
        assert!(report.is_ok());
        let report = EventCorrelationMatcher::new(&env)
            .parent_topic("SwapInitiated")
            .child_topic("Transfer")
            .correlate_by_field("missing_field")
            .correlate();
        assert!(!report.is_ok());
        assert_eq!(report.unmatched_parents.len(), 1);
        assert!(report.diagnostic().contains("Unmatched parent events"));
        assert!(report.diagnostic().contains("Orphaned child events"));
    }

    #[test]
    fn reversed_order_is_reported_under_strict_order() {
        let env = Env::default();
        let parent = env.register(Parent, ());
        let child = env.register(Child, ());
        let router = env.register(Router, ());
        let user = Address::generate(&env);
        RouterClient::new(&env, &router).route_reversed(&parent, &child, &7, &user);

        let report = EventCorrelationMatcher::new(&env)
            .parent_topic("SwapInitiated")
            .child_topic("Transfer")
            .correlate_by_field("order_id")
            .strict_order(true)
            .correlate();
        assert!(!report.is_ok());
        assert_eq!(report.out_of_order_pairs.len(), 1);
        assert!(report.diagnostic().contains("Out-of-order pairs"));
    }

    #[contract]
    pub struct Fanout;

    #[contractimpl]
    impl Fanout {
        pub fn run(env: Env, parent: Address, child: Address, user: Address) {
            env.invoke_contract::<()>(
                &parent,
                &symbol_short!("emit_par"),
                soroban_sdk::vec![
                    &env,
                    soroban_sdk::IntoVal::<Env, soroban_sdk::Val>::into_val(&7u32, &env),
                    soroban_sdk::IntoVal::<Env, soroban_sdk::Val>::into_val(&user, &env),
                    soroban_sdk::IntoVal::<Env, soroban_sdk::Val>::into_val(&1_000i128, &env),
                ],
            );
            for _ in 0..2 {
                env.invoke_contract::<()>(
                    &child,
                    &symbol_short!("emit_chd"),
                    soroban_sdk::vec![
                        &env,
                        soroban_sdk::IntoVal::<Env, soroban_sdk::Val>::into_val(&7u32, &env),
                        soroban_sdk::IntoVal::<Env, soroban_sdk::Val>::into_val(&500i128, &env),
                    ],
                );
            }
        }
    }

    #[test]
    fn one_to_many_allows_multiple_children() {
        let env = Env::default();
        let parent = env.register(Parent, ());
        let child = env.register(Child, ());
        let fanout = env.register(Fanout, ());
        let user = Address::generate(&env);
        FanoutClient::new(&env, &fanout).run(&parent, &child, &user);

        let matcher = EventCorrelationMatcher::new(&env)
            .parent_topic("SwapInitiated")
            .child_topic("Transfer")
            .correlate_by_field("order_id");
        matcher.assert_correlated();

        let report = matcher.one_to_one().correlate();
        assert!(!report.is_ok());
        assert_eq!(report.arity_violations.len(), 1);
        assert!(report.diagnostic().contains("Arity violations"));
    }
}
