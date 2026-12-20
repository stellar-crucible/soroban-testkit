//! Golden-file event log snapshot testing.
//!
//! [`EventSnapshotNormalizer`] replaces dynamic ledger addresses with stable
//! symbolic aliases before the event log is serialized to canonical JSON, so
//! snapshots compare equal across runs that generate fresh addresses.
//! [`assert_event_snapshot_matches!`] writes the snapshot on first run and
//! reports a readable line-by-line unified diff when a topic or payload field
//! drifts. Set `UPDATE_SNAPSHOTS=1` to accept the new value.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::Path;
use std::str::FromStr;

use soroban_sdk::testutils::Events as _;
use soroban_sdk::xdr::{
    int128_helpers::{i128_from_pieces, u128_from_pieces},
    ContractEvent, ContractEventBody, ContractEventType, ScAddress, ScVal,
};
use soroban_sdk::{Address, Env};
use soroban_testkit_core::serde_json::{self, Map as JsonMap, Number, Value};

use crate::snapshot::snapshot_path;

const RED: &str = "\x1b[31m";
const GREEN: &str = "\x1b[32m";
const CYAN: &str = "\x1b[36m";
const RESET: &str = "\x1b[0m";
const CONTEXT: usize = 3;

const TIMESTAMP_FIELDS: [&str; 8] = [
    "timestamp",
    "timestamps",
    "time",
    "ts",
    "created_at",
    "updated_at",
    "ledger",
    "ledger_sequence",
];

/// Options controlling event snapshot normalization and comparison.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EventSnapshotOptions {
    ignore_timestamps: bool,
    ignored_fields: Vec<String>,
}

impl EventSnapshotOptions {
    pub fn new() -> Self {
        Self::default()
    }

    /// Drop common volatile timestamp fields (`timestamp`, `time`, `ts`,
    /// `created_at`, `updated_at`, `ledger`, `ledger_sequence`) from map
    /// payloads before serializing or comparing.
    pub fn ignore_timestamps(mut self, enabled: bool) -> Self {
        self.ignore_timestamps = enabled;
        self
    }

    /// Drop one named field from map payloads at every depth.
    pub fn ignore_field(mut self, field: impl Into<String>) -> Self {
        self.ignored_fields.push(field.into());
        self
    }

    fn should_ignore(&self, key: &str) -> bool {
        let lower = key.to_ascii_lowercase();
        self.ignored_fields
            .iter()
            .any(|field| field.eq_ignore_ascii_case(key))
            || (self.ignore_timestamps
                && TIMESTAMP_FIELDS
                    .iter()
                    .any(|field| lower == *field || lower.ends_with(&format!("_{field}"))))
    }
}

/// Replaces dynamic `Address` values with deterministic symbolic aliases.
#[derive(Debug, Clone)]
pub struct EventSnapshotNormalizer {
    aliases: BTreeMap<String, String>,
    auto_contracts: RefCell<BTreeMap<String, usize>>,
    auto_accounts: RefCell<BTreeMap<String, usize>>,
    auto_aliases: bool,
}

impl Default for EventSnapshotNormalizer {
    fn default() -> Self {
        Self::new()
    }
}

impl EventSnapshotNormalizer {
    pub fn new() -> Self {
        Self {
            aliases: BTreeMap::new(),
            auto_contracts: RefCell::new(BTreeMap::new()),
            auto_accounts: RefCell::new(BTreeMap::new()),
            auto_aliases: true,
        }
    }

    /// Enable or disable automatic `<CONTRACT_N>` / `<ACCOUNT_N>` aliases for
    /// addresses that were not registered explicitly. Enabled by default.
    pub fn with_auto_aliases(mut self, enabled: bool) -> Self {
        self.auto_aliases = enabled;
        self
    }

    /// Register a symbolic alias such as `"ADMIN"` for `address`.
    ///
    /// The rendered alias is enclosed in angle brackets: `<ADMIN>`.
    pub fn register(&mut self, address: &Address, alias: impl Into<String>) -> &mut Self {
        let alias = alias.into();
        let key = match ScVal::from(address) {
            ScVal::Address(sc_address) => format!("{sc_address:?}"),
            _ => format!("{address:?}"),
        };
        self.aliases.insert(key, alias);
        self
    }

    /// Builder form of [`EventSnapshotNormalizer::register`].
    pub fn with_alias(mut self, address: &Address, alias: impl Into<String>) -> Self {
        self.register(address, alias);
        self
    }

    fn resolve_sc_address(&self, address: &ScAddress) -> String {
        let raw = format!("{address:?}");
        if let Some(alias) = self.aliases.get(&raw) {
            return format!("<{}>", alias.trim_matches(|c| c == '<' || c == '>'));
        }
        if !self.auto_aliases {
            return raw;
        }
        let is_contract = matches!(address, ScAddress::Contract(_));
        if is_contract {
            let mut map = self.auto_contracts.borrow_mut();
            let next = map.len();
            let index = *map.entry(raw).or_insert(next);
            format!("<CONTRACT_{index}>")
        } else {
            let mut map = self.auto_accounts.borrow_mut();
            let next = map.len();
            let index = *map.entry(raw).or_insert(next);
            format!("<ACCOUNT_{index}>")
        }
    }
}

fn number_value(value: impl ToString) -> Value {
    Number::from_str(&value.to_string())
        .map(Value::Number)
        .unwrap_or_else(|_| Value::String(value.to_string()))
}

fn map_key(env: &Env, key: &ScVal, normalizer: &EventSnapshotNormalizer) -> String {
    match key {
        ScVal::Symbol(symbol) => symbol.0.to_string(),
        ScVal::String(text) => String::from_utf8_lossy(&text.0.to_vec()).into_owned(),
        ScVal::Address(address) => normalizer.resolve_sc_address(address),
        other => match scval_to_json(env, other, normalizer, &EventSnapshotOptions::new()) {
            Value::String(text) => text,
            value => value.to_string(),
        },
    }
}

fn scval_to_json(
    env: &Env,
    value: &ScVal,
    normalizer: &EventSnapshotNormalizer,
    options: &EventSnapshotOptions,
) -> Value {
    match value {
        ScVal::Void => Value::Null,
        ScVal::Bool(boolean) => Value::Bool(*boolean),
        ScVal::U32(number) => number_value(number),
        ScVal::I32(number) => number_value(number),
        ScVal::U64(number) => number_value(number),
        ScVal::I64(number) => number_value(number),
        ScVal::Timepoint(point) => number_value(point.0),
        ScVal::Duration(duration) => number_value(duration.0),
        ScVal::U128(parts) => number_value(u128_from_pieces(parts.hi, parts.lo)),
        ScVal::I128(parts) => number_value(i128_from_pieces(parts.hi, parts.lo)),
        ScVal::Symbol(symbol) => Value::String(symbol.0.to_string()),
        ScVal::String(text) => {
            Value::String(String::from_utf8_lossy(&text.0.to_vec()).into_owned())
        }
        ScVal::Bytes(bytes) => {
            let mut text = String::from("0x");
            for byte in bytes.0.iter() {
                text.push_str(&format!("{byte:02x}"));
            }
            Value::String(text)
        }
        ScVal::Address(address) => Value::String(normalizer.resolve_sc_address(address)),
        ScVal::Vec(Some(items)) => Value::Array(
            items
                .iter()
                .map(|item| scval_to_json(env, item, normalizer, options))
                .collect(),
        ),
        ScVal::Vec(None) => Value::Array(Vec::new()),
        ScVal::Map(Some(entries)) => {
            let mut object = JsonMap::new();
            for entry in entries.iter() {
                let key = map_key(env, &entry.key, normalizer);
                if options.should_ignore(&key) {
                    continue;
                }
                object.insert(key, scval_to_json(env, &entry.val, normalizer, options));
            }
            Value::Object(object)
        }
        ScVal::Map(None) => Value::Object(JsonMap::new()),
        other => Value::String(format!("{other:?}")),
    }
}

fn event_type_label(event_type: &ContractEventType) -> &'static str {
    match event_type {
        ContractEventType::Contract => "contract",
        ContractEventType::Diagnostic => "diagnostic",
        ContractEventType::System => "system",
    }
}

/// Render the current event log as canonical JSON.
pub fn event_snapshot_json(
    env: &Env,
    normalizer: &EventSnapshotNormalizer,
    options: &EventSnapshotOptions,
) -> String {
    let events = env.events().all().events().to_vec();
    let mut rendered = Vec::with_capacity(events.len());
    for event in &events {
        rendered.push(render_event(env, event, normalizer, options));
    }
    let root = Value::Object({
        let mut map = JsonMap::new();
        map.insert("events".to_string(), Value::Array(rendered));
        map
    });
    serde_json::to_string_pretty(&root).expect("event snapshot serializes")
}

fn render_event(
    env: &Env,
    event: &ContractEvent,
    normalizer: &EventSnapshotNormalizer,
    options: &EventSnapshotOptions,
) -> Value {
    let ContractEventBody::V0(body) = &event.body;
    let contract = event
        .contract_id
        .as_ref()
        .map(|id| Value::String(normalizer.resolve_sc_address(&ScAddress::Contract(id.clone()))))
        .unwrap_or(Value::Null);
    let topics = body
        .topics
        .iter()
        .map(|topic| scval_to_json(env, topic, normalizer, options))
        .collect::<Vec<_>>();
    let data = scval_to_json(env, &body.data, normalizer, options);

    let mut map = JsonMap::new();
    map.insert("contract".to_string(), contract);
    map.insert(
        "type".to_string(),
        Value::String(event_type_label(&event.type_).to_string()),
    );
    map.insert("topics".to_string(), Value::Array(topics));
    map.insert("data".to_string(), data);
    Value::Object(map)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DiffOp {
    Equal,
    Delete,
    Insert,
}

#[derive(Debug, Clone)]
struct DiffLine {
    op: DiffOp,
    text: String,
    old_number: Option<usize>,
    new_number: Option<usize>,
}

fn line_diff(expected: &[&str], actual: &[&str]) -> Vec<DiffLine> {
    let rows = expected.len();
    let columns = actual.len();
    let mut lengths = vec![vec![0usize; columns + 1]; rows + 1];
    for row in (0..rows).rev() {
        for column in (0..columns).rev() {
            lengths[row][column] = if expected[row] == actual[column] {
                lengths[row + 1][column + 1] + 1
            } else {
                lengths[row + 1][column].max(lengths[row][column + 1])
            };
        }
    }

    let mut lines = Vec::new();
    let (mut row, mut column) = (0, 0);
    while row < rows || column < columns {
        if row < rows && column < columns && expected[row] == actual[column] {
            lines.push(DiffLine {
                op: DiffOp::Equal,
                text: expected[row].to_owned(),
                old_number: Some(row + 1),
                new_number: Some(column + 1),
            });
            row += 1;
            column += 1;
        } else if column < columns
            && (row == rows || lengths[row][column + 1] >= lengths[row + 1][column])
        {
            lines.push(DiffLine {
                op: DiffOp::Insert,
                text: actual[column].to_owned(),
                old_number: None,
                new_number: Some(column + 1),
            });
            column += 1;
        } else {
            lines.push(DiffLine {
                op: DiffOp::Delete,
                text: expected[row].to_owned(),
                old_number: Some(row + 1),
                new_number: None,
            });
            row += 1;
        }
    }
    lines
}

fn hunk_ranges(lines: &[DiffLine]) -> Vec<(usize, usize)> {
    let changed = lines
        .iter()
        .enumerate()
        .filter(|(_, line)| line.op != DiffOp::Equal)
        .map(|(index, _)| index);
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    for index in changed {
        match ranges.last_mut() {
            Some(last) if index <= last.1 + CONTEXT * 2 + 1 => last.1 = index,
            _ => ranges.push((index, index)),
        }
    }
    ranges
}

/// Render a unified line-by-line diff between the stored and current snapshots.
#[doc(hidden)]
pub fn format_event_snapshot_diff(name: &str, path: &Path, expected: &str, actual: &str) -> String {
    let expected_lines: Vec<&str> = expected.lines().collect();
    let actual_lines: Vec<&str> = actual.lines().collect();
    let lines = line_diff(&expected_lines, &actual_lines);
    let displayed = path.display();

    let mut out = format!(
        "event snapshot assertion failed for \"{name}\": stored snapshot does not match the current event log\n\
         {CYAN}--- expected (stored): {displayed}{RESET}\n\
         {CYAN}+++ actual (current): {name}{RESET}\n"
    );
    for (first, last) in hunk_ranges(&lines) {
        let start = first.saturating_sub(CONTEXT);
        let end = (last + CONTEXT + 1).min(lines.len());
        let hunk = &lines[start..end];
        let old_count = hunk.iter().filter(|line| line.old_number.is_some()).count();
        let new_count = hunk.iter().filter(|line| line.new_number.is_some()).count();
        let old_start = if old_count == 0 {
            0
        } else {
            hunk.iter().find_map(|line| line.old_number).unwrap_or(0)
        };
        let new_start = if new_count == 0 {
            0
        } else {
            hunk.iter().find_map(|line| line.new_number).unwrap_or(0)
        };
        out.push_str(&format!(
            "{CYAN}@@ -{old_start},{old_count} +{new_start},{new_count} @@{RESET}\n"
        ));
        for line in hunk {
            let (prefix, color) = match line.op {
                DiffOp::Equal => (' ', ""),
                DiffOp::Delete => ('-', RED),
                DiffOp::Insert => ('+', GREEN),
            };
            out.push_str(&format!("{color}{prefix}{}{RESET}\n", line.text));
        }
    }
    out.push_str("set UPDATE_SNAPSHOTS=1 to accept the new snapshot");
    out
}

fn update_enabled() -> bool {
    env::var("UPDATE_SNAPSHOTS")
        .map(|value| value == "1")
        .unwrap_or(false)
}

fn write_event_snapshot(path: &Path, json: &str) {
    if let Some(parent) = path.parent() {
        if let Err(error) = fs::create_dir_all(parent) {
            panic!(
                "cannot create snapshot directory {}: {error}",
                parent.display()
            );
        }
    }
    let mut text = json.to_string();
    text.push('\n');
    if let Err(error) = fs::write(path, text) {
        panic!("cannot write event snapshot {}: {error}", path.display());
    }
}

/// Implementation of `assert_event_snapshot_matches!`.
#[doc(hidden)]
pub fn assert_event_snapshot_matches_impl(
    name: &str,
    env: &Env,
    normalizer: &EventSnapshotNormalizer,
    options: &EventSnapshotOptions,
) {
    let path = snapshot_path(name);
    let actual = event_snapshot_json(env, normalizer, options);
    if !path.exists() {
        write_event_snapshot(&path, &actual);
        return;
    }
    let stored = fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("cannot read event snapshot {}: {error}", path.display()));
    let expected_value: Value =
        serde_json::from_str(&stored).expect("stored event snapshot must be valid JSON");
    let actual_value: Value =
        serde_json::from_str(&actual).expect("rendered event snapshot must be valid JSON");
    let expected_text = serde_json::to_string_pretty(&expected_value).expect("pretty JSON");
    let actual_text = serde_json::to_string_pretty(&actual_value).expect("pretty JSON");
    if expected_value == actual_value {
        return;
    }
    if update_enabled() {
        write_event_snapshot(&path, &actual_text);
        return;
    }
    panic!(
        "{}",
        format_event_snapshot_diff(name, &path, &expected_text, &actual_text)
    );
}

/// Assert that the current event log matches a golden snapshot file.
///
/// Normalizes addresses and redacts timestamp fields configured in the
/// options. The two-argument form uses a default normalizer and options.
/// Pass a [`EventSnapshotNormalizer`] and/or [`EventSnapshotOptions`] for
/// aliases such as `<ADMIN>` or timestamp redaction.
///
/// ```ignore
/// let mut normalizer = EventSnapshotNormalizer::new();
/// normalizer.register(&admin, "ADMIN");
/// let options = EventSnapshotOptions::new().ignore_timestamps(true);
/// assert_event_snapshot_matches!("transfer", &env, normalizer, options);
/// ```
#[macro_export]
macro_rules! assert_event_snapshot_matches {
    ($name:expr, $env:expr $(,)?) => {{
        let __normalizer = $crate::event_snapshot::EventSnapshotNormalizer::new();
        let __options = $crate::event_snapshot::EventSnapshotOptions::new();
        $crate::event_snapshot::assert_event_snapshot_matches_impl(
            $name,
            &$env,
            &__normalizer,
            &__options,
        )
    }};
    ($name:expr, $env:expr, $normalizer:expr $(,)?) => {{
        let __options = $crate::event_snapshot::EventSnapshotOptions::new();
        $crate::event_snapshot::assert_event_snapshot_matches_impl(
            $name,
            &$env,
            &$normalizer,
            &__options,
        )
    }};
    ($name:expr, $env:expr, $normalizer:expr, $options:expr $(,)?) => {{
        let __options = $options;
        $crate::event_snapshot::assert_event_snapshot_matches_impl(
            $name,
            &$env,
            &$normalizer,
            &__options,
        )
    }};
}

#[cfg(test)]
mod tests {
    use super::*;
    use soroban_sdk::testutils::Address as _;
    use soroban_sdk::{contract, contractimpl, symbol_short, Map, Symbol};

    #[contract]
    pub struct Logger;

    #[contractimpl]
    impl Logger {
        #[allow(deprecated)]
        pub fn emit(env: Env, from: Address, to: Address, timestamp: u64) {
            let mut payload = Map::<Symbol, Val>::new(&env);
            payload.set(symbol_short!("to"), to.to_val());
            payload.set(symbol_short!("timestamp"), timestamp.into_val(&env));
            env.events()
                .publish((symbol_short!("transfer"), from), payload);
        }
    }

    use soroban_sdk::{IntoVal, Val};

    #[test]
    fn address_normalization_is_stable_across_fresh_environments() {
        let env_a = Env::default();
        let contract_a = env_a.register(Logger, ());
        let from_a = Address::generate(&env_a);
        let to_a = Address::generate(&env_a);
        LoggerClient::new(&env_a, &contract_a).emit(&from_a, &to_a, &10);

        let env_b = Env::default();
        let contract_b = env_b.register(Logger, ());
        let from_b = Address::generate(&env_b);
        let to_b = Address::generate(&env_b);
        LoggerClient::new(&env_b, &contract_b).emit(&from_b, &to_b, &10);

        let mut normalizer_a = EventSnapshotNormalizer::new();
        normalizer_a.register(&from_a, "ALICE");
        normalizer_a.register(&to_a, "BOB");
        normalizer_a.register(&contract_a, "LOGGER");
        let mut normalizer_b = EventSnapshotNormalizer::new();
        normalizer_b.register(&from_b, "ALICE");
        normalizer_b.register(&to_b, "BOB");
        normalizer_b.register(&contract_b, "LOGGER");

        let options = EventSnapshotOptions::new();
        let json_a = event_snapshot_json(&env_a, &normalizer_a, &options);
        let json_b = event_snapshot_json(&env_b, &normalizer_b, &options);
        assert_eq!(json_a, json_b);
        assert!(json_a.contains("<LOGGER>"), "{json_a}");
        assert!(json_a.contains("<ALICE>"), "{json_a}");
        assert!(json_a.contains("<BOB>"), "{json_a}");
    }

    #[test]
    fn unregistered_addresses_get_deterministic_auto_aliases() {
        let env = Env::default();
        let contract = env.register(Logger, ());
        let from = Address::generate(&env);
        let to = Address::generate(&env);
        LoggerClient::new(&env, &contract).emit(&from, &to, &10);
        let json = event_snapshot_json(
            &env,
            &EventSnapshotNormalizer::new(),
            &EventSnapshotOptions::new(),
        );
        assert!(json.contains("<CONTRACT_0>"), "{json}");
        assert!(json.contains("<CONTRACT_1>"), "{json}");
        assert!(json.contains("<CONTRACT_2>"), "{json}");
    }

    #[test]
    fn timestamp_fields_are_redacted_when_requested() {
        let env = Env::default();
        let contract = env.register(Logger, ());
        let from = Address::generate(&env);
        let to = Address::generate(&env);
        LoggerClient::new(&env, &contract).emit(&from, &to, &1_700_000);

        let mut normalizer = EventSnapshotNormalizer::new();
        normalizer.register(&from, "ALICE");
        normalizer.register(&to, "BOB");
        let options = EventSnapshotOptions::new().ignore_timestamps(true);
        let json = event_snapshot_json(&env, &normalizer, &options);
        assert!(!json.contains("timestamp"), "{json}");
        assert!(!json.contains("1700000"), "{json}");
        assert!(json.contains("<ALICE>"), "{json}");
        assert!(json.contains("<BOB>"), "{json}");

        let kept = event_snapshot_json(&env, &normalizer, &EventSnapshotOptions::new());
        assert!(kept.contains("timestamp"), "{kept}");
        assert!(kept.contains("1700000"), "{kept}");
    }

    #[test]
    fn mismatch_diff_reports_changed_lines() {
        let expected = "{\n  \"data\": 1,\n  \"topics\": [\n    \"transfer\"\n  ]\n}";
        let actual = "{\n  \"data\": 2,\n  \"topics\": [\n    \"transfer\"\n  ]\n}";
        let diff = format_event_snapshot_diff(
            "events",
            Path::new("tests/snapshots/events.snap.json"),
            expected,
            actual,
        );
        assert!(diff.contains("@@"), "{diff}");
        assert!(diff.contains("-  \"data\": 1"), "{diff}");
        assert!(diff.contains("+  \"data\": 2"), "{diff}");
        assert!(diff.contains("set UPDATE_SNAPSHOTS=1"), "{diff}");
    }
}
