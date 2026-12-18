//! Multi-contract event timeline pretty-printer and human-readable address
//! alias registry.
//!
//! Raw `env.events().all()` diagnostics are hard to scan when several contracts
//! emit interleaved events carrying 56-character Stellar strkeys. [`AddressBook`]
//! maps contract and account addresses to short aliases (`Pool`, `Vault`,
//! `Alice`, `Liquidator`), and [`EventTimelinePrinter`] renders chronological
//! ASCII and Markdown timelines with aliases substituted into the emitting
//! contract column, topic list, and decoded payload values.
//!
//! # Quick start
//!
//! ```rust,no_run
//! use soroban_sdk::{Address, Env};
//! use soroban_testkit_fixtures::{AddressBook, EventTimelinePrinter};
//!
//! # fn example(env: &Env, pool: &Address, vault: &Address, alice: &Address) {
//! let mut book = AddressBook::new();
//! book.register("Pool", pool)
//!     .register("Vault", vault)
//!     .register("Alice", alice);
//!
//! let mut printer = EventTimelinePrinter::new(env).with_address_book(book);
//! // ... invoke contract(s) ...
//! printer.record_invocation();
//! println!("{}", printer.render_ascii());
//! # }
//! ```

use std::collections::BTreeMap;
use std::fmt::Write as _;

use soroban_sdk::testutils::Events as _;
use soroban_sdk::xdr::{ContractEvent, ContractEventBody, ContractId, ScAddress, ScVal};
use soroban_sdk::{Address, Env, TryFromVal as _};

use crate::TestContext;

/// Registry mapping contract and account [`Address`] values to human-readable
/// aliases for diagnostic rendering.
#[derive(Debug, Clone, Default)]
pub struct AddressBook {
    by_strkey: BTreeMap<String, String>,
    by_contract_hash: BTreeMap<[u8; 32], String>,
}

impl AddressBook {
    /// Create an empty address book.
    pub fn new() -> Self {
        Self::default()
    }

    /// Register `alias` for `address` (mutating builder style).
    pub fn register(&mut self, alias: impl Into<String>, address: &Address) -> &mut Self {
        let alias = alias.into();
        let strkey = address.to_string().to_string();
        self.by_strkey.insert(strkey, alias.clone());

        if let ScAddress::Contract(ContractId(hash)) = ScAddress::from(address) {
            self.by_contract_hash.insert(hash.0, alias);
        }
        self
    }

    /// Fluent consuming variant of [`Self::register`].
    pub fn with_alias(mut self, alias: impl Into<String>, address: &Address) -> Self {
        self.register(alias, address);
        self
    }

    /// Register `"Admin"` for `ctx.admin` and `"User0"`, `"User1"`, ... for
    /// every user in `ctx.users`.
    pub fn register_context(&mut self, ctx: &TestContext) -> &mut Self {
        self.register("Admin", &ctx.admin);
        for (i, user) in ctx.users.iter().enumerate() {
            self.register(format!("User{i}"), user);
        }
        self
    }

    /// Look up the registered alias for `address`, if any.
    pub fn alias_for(&self, address: &Address) -> Option<&str> {
        let strkey = address.to_string().to_string();
        self.by_strkey.get(&strkey).map(String::as_str)
    }

    /// Look up the registered alias by raw strkey string.
    pub fn alias_for_strkey(&self, strkey: &str) -> Option<&str> {
        self.by_strkey.get(strkey).map(String::as_str)
    }

    /// Look up the registered alias for an XDR [`ContractId`].
    pub fn alias_for_contract_id(&self, contract_id: &ContractId) -> Option<&str> {
        self.by_contract_hash
            .get(&contract_id.0 .0)
            .map(String::as_str)
    }

    /// Resolve `address` to its registered alias, or an abbreviated strkey
    /// fallback (`XXXX..YYYY`) if unregistered.
    pub fn resolve(&self, address: &Address) -> String {
        let strkey = address.to_string().to_string();
        if let Some(alias) = self.by_strkey.get(&strkey) {
            return alias.clone();
        }
        abbreviate_strkey(&strkey)
    }

    /// Resolve an XDR [`ContractId`] to its registered alias, or an abbreviated
    /// fallback if unregistered.
    pub fn resolve_contract_id(&self, env: &Env, contract_id: &ContractId) -> String {
        if let Some(alias) = self.alias_for_contract_id(contract_id) {
            return alias.to_string();
        }
        let sc_addr = ScAddress::Contract(contract_id.clone());
        if let Ok(addr) = Address::try_from_val(env, &sc_addr) {
            return self.resolve(&addr);
        }
        format!("contract:{}", hex_prefix(&contract_id.0 .0, 4))
    }

    /// Resolve an XDR [`ScAddress`] to its registered alias, or an abbreviated
    /// strkey fallback if unregistered.
    pub fn resolve_sc_address(&self, env: &Env, sc_addr: &ScAddress) -> String {
        if let ScAddress::Contract(cid) = sc_addr {
            if let Some(alias) = self.alias_for_contract_id(cid) {
                return alias.to_string();
            }
        }
        if let Ok(addr) = Address::try_from_val(env, sc_addr) {
            return self.resolve(&addr);
        }
        format!("{sc_addr:?}")
    }

    /// Number of registered addresses.
    pub fn len(&self) -> usize {
        self.by_strkey.len()
    }

    /// Returns `true` if no aliases are registered.
    pub fn is_empty(&self) -> bool {
        self.by_strkey.is_empty()
    }
}

/// One decoded row in an event timeline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimelineEntry {
    /// 0-based chronological sequence index across the captured timeline.
    pub seq: usize,
    /// 0-based invocation window in which this event was captured.
    pub invocation: usize,
    /// Resolved emitting contract alias (or abbreviated strkey / `<system>`).
    pub contract: String,
    /// Decoded topic values with address aliases substituted.
    pub topics: Vec<String>,
    /// Decoded payload value with address aliases substituted.
    pub payload: String,
}

/// Optional filters applied when extracting or rendering timeline entries.
#[derive(Debug, Clone, Default)]
pub struct TimelineFilter {
    /// Keep only events whose resolved contract alias matches (exact match).
    pub contract_alias: Option<String>,
    /// Keep only events containing this topic string.
    pub topic: Option<String>,
    /// Keep only events within `[start, end]` inclusive invocation window.
    pub invocation_window: Option<(usize, usize)>,
}

/// Collects and formats chronological multi-contract Soroban events into
/// human-readable ASCII and Markdown tables.
pub struct EventTimelinePrinter<'a> {
    env: &'a Env,
    address_book: AddressBook,
    recorded: Vec<(usize, ContractEvent)>,
    next_invocation: usize,
    filter: TimelineFilter,
}

impl<'a> EventTimelinePrinter<'a> {
    /// Create a new timeline printer bound to `env`.
    pub fn new(env: &'a Env) -> Self {
        Self {
            env,
            address_book: AddressBook::new(),
            recorded: Vec::new(),
            next_invocation: 0,
            filter: TimelineFilter::default(),
        }
    }

    /// Attach a pre-populated [`AddressBook`].
    pub fn with_address_book(mut self, address_book: AddressBook) -> Self {
        self.address_book = address_book;
        self
    }

    /// Register a single address alias inline.
    pub fn alias(mut self, alias: impl Into<String>, address: &Address) -> Self {
        self.address_book.register(alias, address);
        self
    }

    /// Access the underlying [`AddressBook`] mutably.
    pub fn address_book_mut(&mut self) -> &mut AddressBook {
        &mut self.address_book
    }

    /// Record all events emitted by the most recent invocation into the next
    /// invocation window (`0`, `1`, `2`, ...).
    pub fn record_invocation(&mut self) -> &mut Self {
        let inv = self.next_invocation;
        self.next_invocation += 1;
        for event in self.env.events().all().events() {
            self.recorded.push((inv, event.clone()));
        }
        self
    }

    /// Append raw [`ContractEvent`]s tagged with an explicit invocation index.
    pub fn push_events(&mut self, invocation: usize, events: &[ContractEvent]) -> &mut Self {
        for event in events {
            self.recorded.push((invocation, event.clone()));
        }
        if invocation >= self.next_invocation {
            self.next_invocation = invocation + 1;
        }
        self
    }

    /// Restrict output to events emitted by the given contract alias (or
    /// fallback contract label).
    pub fn filter_contract(mut self, contract_alias: impl Into<String>) -> Self {
        self.filter.contract_alias = Some(contract_alias.into());
        self
    }

    /// Restrict output to events carrying a topic equal to `topic`.
    pub fn filter_topic(mut self, topic: impl Into<String>) -> Self {
        self.filter.topic = Some(topic.into());
        self
    }

    /// Restrict output to events recorded in invocation indices
    /// `start..=end_inclusive`.
    pub fn filter_invocation_window(mut self, start: usize, end_inclusive: usize) -> Self {
        self.filter.invocation_window = Some((start, end_inclusive));
        self
    }

    /// Clear all active filters.
    pub fn clear_filters(mut self) -> Self {
        self.filter = TimelineFilter::default();
        self
    }

    /// Decode and filter all events into chronological [`TimelineEntry`] rows.
    ///
    /// If [`Self::record_invocation`] was never called, this reads the events
    /// from `env.events().all()` as invocation `0`.
    pub fn entries(&self) -> Vec<TimelineEntry> {
        let source: Vec<(usize, ContractEvent)> = if self.next_invocation == 0 {
            self.env
                .events()
                .all()
                .events()
                .iter()
                .cloned()
                .map(|e| (0, e))
                .collect()
        } else {
            self.recorded.clone()
        };

        source
            .iter()
            .enumerate()
            .filter_map(|(seq, (invocation, event))| {
                if let Some((start, end)) = self.filter.invocation_window {
                    if *invocation < start || *invocation > end {
                        return None;
                    }
                }

                let contract = match &event.contract_id {
                    Some(cid) => self.address_book.resolve_contract_id(self.env, cid),
                    None => "<system>".to_string(),
                };

                if let Some(expected_contract) = &self.filter.contract_alias {
                    if &contract != expected_contract {
                        return None;
                    }
                }

                let ContractEventBody::V0(body) = &event.body;
                let topics: Vec<String> = body
                    .topics
                    .iter()
                    .map(|val| decode_scval(self.env, val, &self.address_book))
                    .collect();

                if let Some(expected_topic) = &self.filter.topic {
                    if !topics.iter().any(|t| t == expected_topic) {
                        return None;
                    }
                }

                let payload = decode_scval(self.env, &body.data, &self.address_book);

                Some(TimelineEntry {
                    seq,
                    invocation: *invocation,
                    contract,
                    topics,
                    payload,
                })
            })
            .collect()
    }

    /// Render the filtered chronological timeline as an aligned ASCII table.
    pub fn render_ascii(&self) -> String {
        let entries = self.entries();
        if entries.is_empty() {
            return "(no matching events)".to_string();
        }

        let rows: Vec<[String; 5]> = entries
            .iter()
            .map(|e| {
                [
                    e.seq.to_string(),
                    e.invocation.to_string(),
                    e.contract.clone(),
                    format!("[{}]", e.topics.join(", ")),
                    e.payload.clone(),
                ]
            })
            .collect();

        let headers = ["Seq", "Inv", "Contract", "Topics", "Payload"];
        let mut widths = [
            headers[0].len(),
            headers[1].len(),
            headers[2].len(),
            headers[3].len(),
            headers[4].len(),
        ];
        for row in &rows {
            for (i, cell) in row.iter().enumerate() {
                widths[i] = widths[i].max(cell.len());
            }
        }

        let border = format!(
            "+-{}-+-{}-+-{}-+-{}-+-{}-+",
            "-".repeat(widths[0]),
            "-".repeat(widths[1]),
            "-".repeat(widths[2]),
            "-".repeat(widths[3]),
            "-".repeat(widths[4]),
        );

        let mut out = String::new();
        let _ = writeln!(out, "{border}");
        let _ = writeln!(
            out,
            "| {:<w0$} | {:<w1$} | {:<w2$} | {:<w3$} | {:<w4$} |",
            headers[0],
            headers[1],
            headers[2],
            headers[3],
            headers[4],
            w0 = widths[0],
            w1 = widths[1],
            w2 = widths[2],
            w3 = widths[3],
            w4 = widths[4],
        );
        let _ = writeln!(out, "{border}");
        for row in &rows {
            let _ = writeln!(
                out,
                "| {:>w0$} | {:>w1$} | {:<w2$} | {:<w3$} | {:<w4$} |",
                row[0],
                row[1],
                row[2],
                row[3],
                row[4],
                w0 = widths[0],
                w1 = widths[1],
                w2 = widths[2],
                w3 = widths[3],
                w4 = widths[4],
            );
        }
        let _ = write!(out, "{border}");
        out
    }

    /// Render the filtered chronological timeline as a GitHub-Flavored Markdown
    /// table.
    pub fn render_markdown(&self) -> String {
        let entries = self.entries();
        if entries.is_empty() {
            return "_No matching events._".to_string();
        }

        let mut out = String::new();
        let _ = writeln!(out, "| Seq | Inv | Contract | Topics | Payload |");
        let _ = writeln!(out, "| ---: | ---: | :--- | :--- | :--- |");
        for e in &entries {
            let topics = escape_md(&format!("[{}]", e.topics.join(", ")));
            let contract = escape_md(&e.contract);
            let payload = escape_md(&e.payload);
            let _ = writeln!(
                out,
                "| {} | {} | {} | {} | {} |",
                e.seq, e.invocation, contract, topics, payload
            );
        }
        out.trim_end().to_string()
    }
}

fn decode_scval(env: &Env, val: &ScVal, book: &AddressBook) -> String {
    match val {
        ScVal::Bool(b) => b.to_string(),
        ScVal::Void => "void".to_string(),
        ScVal::U32(n) => n.to_string(),
        ScVal::I32(n) => n.to_string(),
        ScVal::U64(n) => n.to_string(),
        ScVal::I64(n) => n.to_string(),
        ScVal::U128(parts) => {
            let n = ((parts.hi as u128) << 64) | (parts.lo as u128);
            n.to_string()
        }
        ScVal::I128(parts) => {
            let n = ((parts.hi as i128) << 64) | (parts.lo as u128 as i128);
            n.to_string()
        }
        ScVal::Symbol(sym) => sym.to_utf8_string_lossy(),
        ScVal::String(s) => format!("\"{}\"", s.to_utf8_string_lossy()),
        ScVal::Bytes(b) => format!("0x{}", hex_bytes(b.as_slice())),
        ScVal::Address(sc_addr) => book.resolve_sc_address(env, sc_addr),
        ScVal::Vec(Some(items)) => {
            let rendered: Vec<String> = items
                .iter()
                .map(|item| decode_scval(env, item, book))
                .collect();
            format!("[{}]", rendered.join(", "))
        }
        ScVal::Vec(None) => "[]".to_string(),
        ScVal::Map(Some(entries)) => {
            let rendered: Vec<String> = entries
                .iter()
                .map(|entry| {
                    format!(
                        "{}: {}",
                        decode_scval(env, &entry.key, book),
                        decode_scval(env, &entry.val, book)
                    )
                })
                .collect();
            format!("{{{}}}", rendered.join(", "))
        }
        ScVal::Map(None) => "{}".to_string(),
        other => format!("{other:?}"),
    }
}

fn abbreviate_strkey(strkey: &str) -> String {
    if strkey.len() > 12 {
        format!("{}..{}", &strkey[..4], &strkey[strkey.len() - 4..])
    } else {
        strkey.to_string()
    }
}

fn hex_prefix(bytes: &[u8], count: usize) -> String {
    hex_bytes(&bytes[..count.min(bytes.len())])
}

fn hex_bytes(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(out, "{b:02x}");
    }
    out
}

fn escape_md(input: &str) -> String {
    input.replace('|', "\\|").replace('\n', " ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use soroban_sdk::testutils::Address as _;
    use soroban_sdk::{contract, contractimpl, symbol_short, Address, Env, Map, Symbol};

    #[contract]
    pub struct Vault;

    #[contractimpl]
    impl Vault {
        #[allow(deprecated)]
        pub fn lock(env: Env, user: Address, amount: i128) {
            let mut payload = Map::new(&env);
            payload.set(symbol_short!("user"), user.to_val());
            payload.set(
                symbol_short!("amt"),
                soroban_sdk::IntoVal::into_val(&amount, &env),
            );
            env.events().publish((symbol_short!("lock"), user), payload);
        }
    }

    #[contract]
    pub struct Pool;

    #[contractimpl]
    impl Pool {
        #[allow(deprecated)]
        pub fn route_deposit(env: Env, vault: Address, user: Address, amount: i128) {
            env.events().publish(
                (symbol_short!("route"), user.clone()),
                (vault.clone(), amount),
            );
            VaultClient::new(&env, &vault).lock(&user, &amount);
        }

        #[allow(deprecated)]
        pub fn liquidate(env: Env, liquidator: Address, target: Address, seized: i128) {
            env.events().publish(
                (Symbol::new(&env, "liquidate"), liquidator),
                (target, seized),
            );
        }
    }

    #[test]
    fn multi_contract_timeline_replaces_aliases_in_topics_and_payloads() {
        let env = Env::default();
        let pool_id = env.register(Pool, ());
        let vault_id = env.register(Vault, ());
        let alice = Address::generate(&env);
        let liquidator = Address::generate(&env);

        let mut book = AddressBook::new();
        book.register("Pool", &pool_id)
            .register("Vault", &vault_id)
            .register("Alice", &alice)
            .register("Liquidator", &liquidator);

        let pool = PoolClient::new(&env, &pool_id);
        let mut printer = EventTimelinePrinter::new(&env).with_address_book(book);

        pool.route_deposit(&vault_id, &alice, &5_000);
        printer.record_invocation();

        pool.liquidate(&liquidator, &alice, &1_200);
        printer.record_invocation();

        let entries = printer.entries();
        assert_eq!(entries.len(), 3);

        // Event 0: Pool route(Alice) -> [Vault, 5000]
        assert_eq!(entries[0].seq, 0);
        assert_eq!(entries[0].invocation, 0);
        assert_eq!(entries[0].contract, "Pool");
        assert_eq!(entries[0].topics, vec!["route", "Alice"]);
        assert_eq!(entries[0].payload, "[Vault, 5000]");

        // Event 1: Vault lock(Alice) -> map containing Alice and 5000
        assert_eq!(entries[1].seq, 1);
        assert_eq!(entries[1].invocation, 0);
        assert_eq!(entries[1].contract, "Vault");
        assert_eq!(entries[1].topics, vec!["lock", "Alice"]);
        assert!(entries[1].payload.contains("Alice"));
        assert!(entries[1].payload.contains("5000"));

        // Event 2: Pool liquidate(Liquidator) -> [Alice, 1200]
        assert_eq!(entries[2].seq, 2);
        assert_eq!(entries[2].invocation, 1);
        assert_eq!(entries[2].contract, "Pool");
        assert_eq!(entries[2].topics, vec!["liquidate", "Liquidator"]);
        assert_eq!(entries[2].payload, "[Alice, 1200]");

        let ascii = printer.render_ascii();
        assert!(ascii.contains("| Seq"));
        assert!(ascii.contains("Pool"));
        assert!(ascii.contains("Vault"));
        assert!(ascii.contains("Liquidator"));
        assert!(ascii.contains("[Vault, 5000]"));

        let md = printer.render_markdown();
        assert!(md.starts_with("| Seq | Inv | Contract | Topics | Payload |"));
        assert!(md.contains("| 2 | 1 | Pool | [liquidate, Liquidator] | [Alice, 1200] |"));
    }

    #[test]
    fn filters_by_contract_topic_and_invocation_window() {
        let env = Env::default();
        let pool_id = env.register(Pool, ());
        let vault_id = env.register(Vault, ());
        let alice = Address::generate(&env);
        let liquidator = Address::generate(&env);

        let pool = PoolClient::new(&env, &pool_id);
        let mut printer = EventTimelinePrinter::new(&env)
            .alias("Pool", &pool_id)
            .alias("Vault", &vault_id)
            .alias("Alice", &alice)
            .alias("Liquidator", &liquidator);

        pool.route_deposit(&vault_id, &alice, &1_000);
        printer.record_invocation();

        pool.liquidate(&liquidator, &alice, &500);
        printer.record_invocation();

        // Filter by contract alias
        let vault_only = EventTimelinePrinter::new(&env)
            .alias("Pool", &pool_id)
            .alias("Vault", &vault_id)
            .alias("Alice", &alice);
        let mut vault_only = vault_only;
        for (inv, ev) in &printer.recorded {
            vault_only.push_events(*inv, std::slice::from_ref(ev));
        }
        let vault_entries = vault_only.filter_contract("Vault").entries();
        assert_eq!(vault_entries.len(), 1);
        assert_eq!(vault_entries[0].contract, "Vault");

        // Filter by topic
        let liq_entries = printer.filter_topic("liquidate").entries();
        assert_eq!(liq_entries.len(), 1);
        assert_eq!(liq_entries[0].invocation, 1);

        // Filter by invocation window
        let mut printer2 = EventTimelinePrinter::new(&env)
            .alias("Pool", &pool_id)
            .alias("Vault", &vault_id)
            .alias("Alice", &alice)
            .alias("Liquidator", &liquidator);
        pool.route_deposit(&vault_id, &alice, &1_000);
        printer2.record_invocation();
        pool.liquidate(&liquidator, &alice, &500);
        printer2.record_invocation();

        let window0 = printer2.filter_invocation_window(0, 0).entries();
        assert_eq!(window0.len(), 2);
        assert!(window0.iter().all(|e| e.invocation == 0));
    }

    #[test]
    fn unknown_addresses_use_abbreviated_strkey_fallback() {
        let env = Env::default();
        let vault_id = env.register(Vault, ());
        let stranger = Address::generate(&env);

        VaultClient::new(&env, &vault_id).lock(&stranger, &42);

        // Printer with empty address book reads latest invocation automatically.
        let printer = EventTimelinePrinter::new(&env);
        let entries = printer.entries();
        assert_eq!(entries.len(), 1);

        let expected_contract = abbreviate_strkey(&vault_id.to_string().to_string());
        let expected_stranger = abbreviate_strkey(&stranger.to_string().to_string());

        assert_eq!(entries[0].contract, expected_contract);
        assert!(entries[0].contract.contains(".."));
        assert_eq!(
            entries[0].topics,
            vec!["lock".to_string(), expected_stranger.clone()]
        );
        assert!(entries[0].payload.contains(&expected_stranger));
    }
}
