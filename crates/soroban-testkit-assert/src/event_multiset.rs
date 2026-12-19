//! Order-independent event multiset assertions.
//!
//! Batch settlements and multi-hop operations often emit a known set of events
//! whose relative order is an implementation detail. [`EventMultisetMatcher`]
//! and [`assert_event_order_independent!`](crate::assert_event_order_independent)
//! match expected event patterns one-to-one against observed events without
//! caring about order, while still enforcing duplicate counts exactly.

use soroban_sdk::xdr::ContractEvent;
use soroban_sdk::{Address, Env};

use crate::events::{emitting_contract, event_data, format_event, has_topic, EventData, EventLog};

/// Type alias for an event payload predicate.
pub type EventDataPredicate = Box<dyn Fn(&EventData<'_>) -> bool>;

/// An expected event pattern: a topic, optional per-pattern contract, and an
/// optional payload predicate.
pub struct EventPattern {
    topic: Option<String>,
    contract: Option<Address>,
    data_predicate: Option<EventDataPredicate>,
    label: Option<String>,
}

impl EventPattern {
    pub fn new() -> Self {
        Self {
            topic: None,
            contract: None,
            data_predicate: None,
            label: None,
        }
    }

    pub fn with_topic(mut self, topic: impl Into<String>) -> Self {
        self.topic = Some(topic.into());
        self
    }

    pub fn with_contract(mut self, contract: &Address) -> Self {
        self.contract = Some(contract.clone());
        self
    }

    pub fn with_data(mut self, predicate: impl Fn(&EventData<'_>) -> bool + 'static) -> Self {
        self.data_predicate = Some(Box::new(predicate));
        self
    }

    pub fn with_label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    pub fn matches(&self, env: &Env, event: &ContractEvent) -> bool {
        if let Some(topic) = &self.topic {
            if !has_topic(event, topic) {
                return false;
            }
        }
        if let Some(contract) = &self.contract {
            let wanted = emitting_contract(contract);
            match (wanted.as_ref(), event.contract_id.as_ref()) {
                (Some(wanted), Some(emitter)) if wanted == emitter => {}
                _ => return false,
            }
        }
        if let Some(predicate) = &self.data_predicate {
            let data = EventData::new(env, event_data(event));
            if !predicate(&data) {
                return false;
            }
        }
        true
    }

    pub fn describe(&self) -> String {
        let mut parts = Vec::new();
        if let Some(label) = &self.label {
            parts.push(format!("label: \"{label}\""));
        }
        if let Some(topic) = &self.topic {
            parts.push(format!("topic: \"{topic}\""));
        }
        if let Some(contract) = &self.contract {
            parts.push(format!("contract: {contract:?}"));
        }
        if self.data_predicate.is_some() {
            parts.push("data: <predicate>".to_string());
        }
        if parts.is_empty() {
            "{ any event }".to_string()
        } else {
            format!("{{ {} }}", parts.join(", "))
        }
    }
}

impl Default for EventPattern {
    fn default() -> Self {
        Self::new()
    }
}

/// Anything the order-independent event assertion can read from: an [`Env`]
/// (the most recent invocation) or an [`EventLog`] (every collected call).
pub trait EventMultisetSource {
    fn multiset_env(&self) -> &Env;
    fn multiset_events(&self) -> Vec<ContractEvent>;
}

impl EventMultisetSource for Env {
    fn multiset_env(&self) -> &Env {
        self
    }

    fn multiset_events(&self) -> Vec<ContractEvent> {
        use soroban_sdk::testutils::Events as _;
        self.events().all().events().to_vec()
    }
}

impl EventMultisetSource for EventLog<'_> {
    fn multiset_env(&self) -> &Env {
        self.env()
    }

    fn multiset_events(&self) -> Vec<ContractEvent> {
        self.events().to_vec()
    }
}

impl<T: EventMultisetSource + ?Sized> EventMultisetSource for &T {
    fn multiset_env(&self) -> &Env {
        (**self).multiset_env()
    }

    fn multiset_events(&self) -> Vec<ContractEvent> {
        (**self).multiset_events()
    }
}

impl<T: EventMultisetSource + ?Sized> EventMultisetSource for &mut T {
    fn multiset_env(&self) -> &Env {
        (**self).multiset_env()
    }

    fn multiset_events(&self) -> Vec<ContractEvent> {
        (**self).multiset_events()
    }
}

/// Order-independent matcher over emitted events.
///
/// Expected patterns carry a topic and an optional payload predicate. Matching
/// is one-to-one: duplicate patterns require duplicate observed events, and any
/// surplus observed event fails the assertion.
pub struct EventMultisetMatcher<'a> {
    env: &'a Env,
    events: Vec<ContractEvent>,
    contract: Option<Address>,
    expected: Vec<EventPattern>,
}

impl<'a> EventMultisetMatcher<'a> {
    /// Creates a matcher over the events of the most recent contract invocation.
    pub fn new(env: &'a Env) -> Self {
        Self {
            env,
            events: EventMultisetSource::multiset_events(env),
            contract: None,
            expected: Vec::new(),
        }
    }

    /// Creates a matcher from any [`EventMultisetSource`].
    pub fn from_source(source: &'a impl EventMultisetSource) -> Self {
        Self {
            env: source.multiset_env(),
            events: source.multiset_events(),
            contract: None,
            expected: Vec::new(),
        }
    }

    /// Restricts observed events to one emitting contract.
    pub fn from_contract(mut self, contract: &Address) -> Self {
        self.contract = Some(contract.clone());
        self
    }

    /// Alias for [`Self::from_contract`].
    pub fn from(self, contract: &Address) -> Self {
        self.from_contract(contract)
    }

    /// Adds a fully configured expected event pattern.
    pub fn expect(mut self, pattern: EventPattern) -> Self {
        self.expected.push(pattern);
        self
    }

    /// Adds an expected pattern that only requires a topic.
    pub fn expect_topic(mut self, topic: impl Into<String>) -> Self {
        self.expected.push(EventPattern::new().with_topic(topic));
        self
    }

    /// Adds an expected pattern with a topic and payload predicate.
    pub fn expect_with_data(
        mut self,
        topic: impl Into<String>,
        predicate: impl Fn(&crate::events::EventData<'_>) -> bool + 'static,
    ) -> Self {
        self.expected
            .push(EventPattern::new().with_topic(topic).with_data(predicate));
        self
    }

    fn scoped_events(&self) -> Vec<ContractEvent> {
        let mut events = self.events.clone();
        if let Some(contract) = &self.contract {
            let wanted = emitting_contract(contract);
            events.retain(
                |event| match (wanted.as_ref(), event.contract_id.as_ref()) {
                    (Some(id), Some(emitter)) => id == emitter,
                    _ => false,
                },
            );
        }
        events
    }

    /// Checks the multiset match and returns a diagnostic instead of panicking.
    pub fn check_matches(&self) -> Result<(), String> {
        let events = self.scoped_events();
        let mut observed_to_expected = vec![None; events.len()];

        for expected_index in 0..self.expected.len() {
            let mut visited = vec![false; events.len()];
            try_match_event(
                expected_index,
                &self.expected,
                &events,
                self.env,
                &mut visited,
                &mut observed_to_expected,
            );
        }

        let mut expected_to_observed = vec![None; self.expected.len()];
        for (observed_index, expected_index) in observed_to_expected.iter().enumerate() {
            if let Some(expected_index) = expected_index {
                expected_to_observed[*expected_index] = Some(observed_index);
            }
        }

        let unmatched_expected = expected_to_observed
            .iter()
            .enumerate()
            .filter(|(_, observed)| observed.is_none())
            .map(|(index, _)| format!("[{}] {}", index, self.expected[index].describe()))
            .collect::<Vec<_>>();
        let extra_observed = observed_to_expected
            .iter()
            .enumerate()
            .filter(|(_, expected)| expected.is_none())
            .map(|(index, _)| format_event(self.env, index, &events[index]))
            .collect::<Vec<_>>();

        if unmatched_expected.is_empty() && extra_observed.is_empty() {
            return Ok(());
        }

        let scope = match &self.contract {
            Some(contract) => format!("from contract {contract:?}"),
            None => "all contracts".to_string(),
        };
        let table = side_by_side(
            &format!("Unmatched expected patterns ({})", unmatched_expected.len()),
            &unmatched_expected,
            &format!("Unexpected extra events ({})", extra_observed.len()),
            &extra_observed,
        );

        Err(format!(
            "assert_event_order_independent! failed: event multiset mismatch ({scope})\n  expected {} event(s), observed {} event(s)\n{table}",
            self.expected.len(),
            events.len()
        ))
    }

    /// Panics with a side-by-side diagnostic when the multiset does not match.
    pub fn assert_matches(&self) {
        if let Err(message) = self.check_matches() {
            panic!("{message}");
        }
    }
}

fn try_match_event(
    expected_index: usize,
    expected: &[EventPattern],
    events: &[ContractEvent],
    env: &Env,
    visited: &mut [bool],
    observed_to_expected: &mut [Option<usize>],
) -> bool {
    for (observed_index, event) in events.iter().enumerate() {
        if visited[observed_index] || !expected[expected_index].matches(env, event) {
            continue;
        }
        visited[observed_index] = true;

        let free = observed_to_expected[observed_index].is_none();
        let can_reassign = !free
            && try_match_event(
                observed_to_expected[observed_index].expect("checked above"),
                expected,
                events,
                env,
                visited,
                observed_to_expected,
            );

        if free || can_reassign {
            observed_to_expected[observed_index] = Some(expected_index);
            return true;
        }
    }
    false
}

fn side_by_side(
    left_header: &str,
    left_lines: &[String],
    right_header: &str,
    right_lines: &[String],
) -> String {
    let left_width = left_lines
        .iter()
        .map(|line| line.chars().count())
        .max()
        .unwrap_or(0)
        .max(left_header.chars().count());
    let right_width = right_lines
        .iter()
        .map(|line| line.chars().count())
        .max()
        .unwrap_or(0)
        .max(right_header.chars().count());

    let mut rows = Vec::new();
    rows.push(format!(
        "{left_header}{} | {right_header}",
        " ".repeat(left_width.saturating_sub(left_header.chars().count()))
    ));
    rows.push(format!(
        "{}-+-{}",
        "-".repeat(left_width),
        "-".repeat(right_width)
    ));

    for row in 0..left_lines.len().max(right_lines.len()) {
        let left = left_lines.get(row).map_or("", String::as_str);
        let right = right_lines.get(row).map_or("", String::as_str);
        rows.push(format!(
            "{left}{} | {right}",
            " ".repeat(left_width.saturating_sub(left.chars().count()))
        ));
    }

    rows.join("\n")
}

/// Asserts that the observed events are an order-independent multiset match for
/// the expected patterns.
///
/// Supports an optional `from = contract_id` scope, and works with an [`Env`]
/// or an [`EventLog`]:
///
/// ```rust,ignore
/// assert_event_order_independent!(env, [
///     { topic: "Transfer" },
///     { topic: "Transfer", data: |data| data.deserialize::<u32>() == Some(100) },
/// ]);
///
/// assert_event_order_independent!(log, from = token_id, [
///     { topic: "Transfer" },
///     { topic: "Fee" },
/// ]);
/// ```
#[macro_export]
macro_rules! assert_event_order_independent {
    ($source:expr, from = $contract:expr, [ $($item:tt),* $(,)? ] $(,)?) => {{
        let __matcher = $crate::event_multiset::EventMultisetMatcher::from_source(&$source)
            .from_contract(&$contract);
        $(
            let __matcher = __matcher.expect($crate::__event_multiset_item!($item));
        )*
        __matcher.assert_matches()
    }};
    ($source:expr, [ $($item:tt),* $(,)? ] $(,)?) => {{
        let __matcher = $crate::event_multiset::EventMultisetMatcher::from_source(&$source);
        $(
            let __matcher = __matcher.expect($crate::__event_multiset_item!($item));
        )*
        __matcher.assert_matches()
    }};
}

#[doc(hidden)]
#[macro_export]
macro_rules! __event_multiset_field {
    ($item:expr, topic, $value:expr) => {
        $item.with_topic($value)
    };
    ($item:expr, contract, $value:expr) => {
        $item.with_contract(&$value)
    };
    ($item:expr, data, $value:expr) => {
        $item.with_data($value)
    };
    ($item:expr, label, $value:expr) => {
        $item.with_label($value)
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! __event_multiset_item {
    ({ $($field:ident : $val:expr),* $(,)? }) => {{
        let mut __item = $crate::event_multiset::EventPattern::new();
        $(
            __item = $crate::__event_multiset_field!(__item, $field, $val);
        )*
        __item
    }};
    ($expr:expr) => {
        $expr
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use soroban_sdk::{contract, contractimpl, symbol_short, Env};

    #[contract]
    pub struct BatchEmitter;

    #[contractimpl]
    #[allow(deprecated)]
    impl BatchEmitter {
        pub fn emit_transfer(env: Env, amount: u32) {
            env.events().publish((symbol_short!("Transfer"),), amount);
        }

        pub fn emit_batch(env: Env) {
            env.events().publish((symbol_short!("Transfer"),), 100u32);
            env.events().publish((symbol_short!("Fee"),), 5u32);
            env.events().publish((symbol_short!("Transfer"),), 200u32);
        }

        pub fn emit_duplicate(env: Env) {
            env.events().publish((symbol_short!("Transfer"),), 100u32);
            env.events().publish((symbol_short!("Transfer"),), 100u32);
        }

        pub fn emit_one(env: Env) {
            env.events().publish((symbol_short!("Transfer"),), 100u32);
        }
    }

    fn client(env: &Env) -> BatchEmitterClient<'_> {
        BatchEmitterClient::new(env, &env.register(BatchEmitter, ()))
    }

    #[test]
    fn passes_on_any_permutation_of_expected_events() {
        let env = Env::default();
        let client = client(&env);
        client.emit_batch();

        assert_event_order_independent!(env, [
            { topic: "Fee" },
            { topic: "Transfer" },
            { topic: "Transfer" },
        ]);
        assert_event_order_independent!(env, [
            { topic: "Transfer" },
            { topic: "Fee" },
            { topic: "Transfer" },
        ]);
    }

    #[test]
    fn optional_payload_predicate_matches_in_any_order() {
        let env = Env::default();
        let client = client(&env);
        client.emit_batch();

        assert_event_order_independent!(env, [
            { topic: "Transfer", data: |data: &crate::events::EventData<'_>| data.deserialize::<u32>() == Some(200) },
            { topic: "Fee" },
            { topic: "Transfer", data: |data: &crate::events::EventData<'_>| data.deserialize::<u32>() == Some(100) },
        ]);
    }

    #[test]
    fn duplicate_counts_must_match_exactly() {
        let env = Env::default();
        let client = client(&env);
        client.emit_duplicate();

        assert_event_order_independent!(env, [
            { topic: "Transfer" },
            { topic: "Transfer" },
        ]);
    }

    #[test]
    fn fails_on_duplicate_count_mismatch_and_lists_both_sides() {
        let env = Env::default();
        let client = client(&env);
        client.emit_one();

        let message = EventMultisetMatcher::new(&env)
            .expect_topic("Transfer")
            .expect_topic("Transfer")
            .check_matches()
            .unwrap_err();
        assert!(
            message.contains("Unmatched expected patterns (1)"),
            "{message}"
        );
        assert!(message.contains("Unexpected extra events (0)"), "{message}");
    }

    #[test]
    fn fails_on_missing_event() {
        let env = Env::default();
        let client = client(&env);
        client.emit_one();

        let message = EventMultisetMatcher::new(&env)
            .expect_topic("Transfer")
            .expect_topic("Fee")
            .check_matches()
            .unwrap_err();
        assert!(
            message.contains("Unmatched expected patterns (1)"),
            "{message}"
        );
        assert!(message.contains("topic: \"Fee\""), "{message}");
    }

    #[test]
    fn fails_on_surplus_event() {
        let env = Env::default();
        let client = client(&env);
        client.emit_batch();

        let message = EventMultisetMatcher::new(&env)
            .expect_topic("Transfer")
            .expect_topic("Transfer")
            .check_matches()
            .unwrap_err();
        assert!(
            message.contains("Unmatched expected patterns (0)"),
            "{message}"
        );
        assert!(message.contains("Unexpected extra events (1)"), "{message}");
        assert!(message.contains("Fee"), "{message}");
    }

    #[test]
    fn from_contract_scopes_observed_events() {
        let env = Env::default();
        let first_id = env.register(BatchEmitter, ());
        let second_id = env.register(BatchEmitter, ());
        let first = BatchEmitterClient::new(&env, &first_id);
        let second = BatchEmitterClient::new(&env, &second_id);

        // Emit a combined log from two contracts.
        let mut log = EventLog::new(&env);
        first.emit_transfer(&100);
        log.collect();
        second.emit_transfer(&200);
        log.collect();

        // The shared assertion sees two transfers; scoping to one sees one.
        assert_event_order_independent!(log, [
            { topic: "Transfer" },
            { topic: "Transfer" },
        ]);
        assert_event_order_independent!(log, from = first_id, [
            { topic: "Transfer" },
        ]);

        let message = EventMultisetMatcher::from_source(&log)
            .from_contract(&first_id)
            .expect_topic("Transfer")
            .expect_topic("Transfer")
            .check_matches()
            .unwrap_err();
        assert!(message.contains("from contract"), "{message}");
    }
}
