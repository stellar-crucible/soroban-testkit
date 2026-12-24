//! Diagnostic privacy assertions (issue #319).
//!
//! Contracts that emit debug logs or diagnostic events can leak secret
//! preimages, private salts or other payloads into public diagnostic logs.
//! [`DiagnosticPrivacyMatcher`] scans contract and diagnostic events against
//! forbidden raw byte slices, hex/strkey/string literals and regular
//! expressions.
//!
//! Expected public addresses (contract or token IDs) can be allowlisted so
//! they never trigger a finding. When a violation is reported the matched
//! secret material is redacted; only the event index and safe surrounding
//! snippet are shown. [`assert_diagnostic_no_sensitive_data!`] is the macro
//! form.

use std::fmt;
use std::fmt::Write as _;

use regex::Regex;
use soroban_sdk::testutils::Events as _;
use soroban_sdk::xdr::{ContractEvent, ContractEventBody, ScAddress, ScVal};
use soroban_sdk::{Address, Env, TryFromVal};

/// One finding produced by [`DiagnosticPrivacyMatcher`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiagnosticPrivacyViolation {
    /// Index of the event in the scanned list (contract events first, then
    /// host diagnostic events not already present).
    pub event_index: usize,
    /// `contract` or `diagnostic`.
    pub event_kind: &'static str,
    /// What kind of rule matched.
    pub rule: &'static str,
    /// Redacted excerpt of the surrounding event content.
    pub redacted_snippet: String,
    /// Length in bytes/characters of the redacted match.
    pub matched_len: usize,
}

impl fmt::Display for DiagnosticPrivacyViolation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "event #{} ({}) matched {}: {} (redacted {} unit(s))",
            self.event_index, self.event_kind, self.rule, self.redacted_snippet, self.matched_len
        )
    }
}

/// Report returned by [`DiagnosticPrivacyMatcher::check`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DiagnosticPrivacyReport {
    /// Number of events inspected.
    pub events_scanned: usize,
    /// Findings in event order.
    pub violations: Vec<DiagnosticPrivacyViolation>,
}

impl DiagnosticPrivacyReport {
    pub fn is_clean(&self) -> bool {
        self.violations.is_empty()
    }

    /// Render the failure report with secret material redacted.
    pub fn diagnostic(&self) -> String {
        let mut out = format!(
            "assert_diagnostic_no_sensitive_data! failed: {} sensitive diagnostic finding(s) across {} event(s)\n",
            self.violations.len(),
            self.events_scanned
        );
        for violation in &self.violations {
            out.push_str("  - ");
            out.push_str(&violation.to_string());
            out.push('\n');
        }
        out
    }
}

impl fmt::Display for DiagnosticPrivacyReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.diagnostic())
    }
}

/// Matcher scanning events for forbidden secrets with allowlisted public
/// addresses.
#[derive(Clone, Debug, Default)]
pub struct DiagnosticPrivacyMatcher {
    forbidden_bytes: Vec<(Vec<u8>, &'static str)>,
    forbidden_text: Vec<(String, &'static str)>,
    forbidden_regex: Vec<(String, Regex)>,
    allowed_text: Vec<String>,
    allowed_bytes: Vec<Vec<u8>>,
}

impl DiagnosticPrivacyMatcher {
    /// An empty matcher with no rules and no allowlist.
    pub fn new() -> Self {
        Self::default()
    }

    /// Block an exact raw byte sequence, e.g. a secret preimage or salt.
    pub fn forbid_bytes(mut self, bytes: impl AsRef<[u8]>) -> Self {
        let bytes = bytes.as_ref().to_vec();
        if !bytes.is_empty() {
            self.forbidden_bytes
                .push((bytes, "forbidden byte sequence"));
        }
        self
    }

    /// Block a hexadecimal literal. The value is scanned both as its decoded
    /// bytes and as its lowercase hex text (with optional `0x` prefix).
    pub fn forbid_hex(mut self, hex: impl AsRef<str>) -> Self {
        let cleaned = normalize_hex(hex.as_ref());
        if cleaned.is_empty() {
            return self;
        }
        if let Some(decoded) = decode_hex(&cleaned) {
            self.forbidden_bytes
                .push((decoded, "forbidden hex literal"));
        }
        self.forbidden_text.push((cleaned, "forbidden hex literal"));
        self
    }

    /// Block a Stellar strkey literal (for example a secret seed or a public
    /// key that must never appear in diagnostics).
    pub fn forbid_strkey(mut self, strkey: impl AsRef<str>) -> Self {
        let value = strkey.as_ref().to_string();
        if !value.is_empty() {
            self.forbidden_text
                .push((value, "forbidden strkey literal"));
        }
        self
    }

    /// Block a literal string inside string/symbol event data.
    pub fn forbid_text(mut self, text: impl Into<String>) -> Self {
        let value = text.into();
        if !value.is_empty() {
            self.forbidden_text
                .push((value, "forbidden string literal"));
        }
        self
    }

    /// Alias for [`Self::forbid_text`], matching a string literal.
    pub fn forbid_string(self, text: impl Into<String>) -> Self {
        self.forbid_text(text)
    }

    /// Block any text matched by a regular expression.
    pub fn forbid_regex(mut self, pattern: impl AsRef<str>) -> Self {
        let pattern = pattern.as_ref().to_string();
        let regex = Regex::new(&pattern).unwrap_or_else(|error| {
            panic!("invalid diagnostic privacy regex {pattern:?}: {error}")
        });
        self.forbidden_regex.push((pattern, regex));
        self
    }

    /// Allowlist an expected public contract or token address. Its strkey
    /// rendering and raw contract-id bytes are removed before scanning.
    pub fn allow_address(mut self, address: &Address) -> Self {
        let strkey = sdk_string_to_std(address.to_string());
        if !strkey.is_empty() {
            self.allowed_text.push(strkey);
        }
        let sc_address: ScAddress = address.clone().into();
        if let ScAddress::Contract(contract_id) = sc_address {
            self.allowed_bytes.push(contract_id.0 .0.to_vec());
        }
        self
    }

    /// Allowlist an expected public strkey string.
    pub fn allow_strkey(mut self, strkey: impl Into<String>) -> Self {
        let value = strkey.into();
        if !value.is_empty() {
            self.allowed_text.push(value);
        }
        self
    }

    /// Allowlist expected public bytes (for example a public key or address
    /// payload) so they do not trigger raw byte findings.
    pub fn allow_bytes(mut self, bytes: impl AsRef<[u8]>) -> Self {
        let bytes = bytes.as_ref().to_vec();
        if !bytes.is_empty() {
            self.allowed_bytes.push(bytes);
        }
        self
    }

    /// Scan the events currently recorded in `env`: contract events from
    /// `Env::events()` plus host diagnostic events.
    pub fn check(&self, env: &Env) -> DiagnosticPrivacyReport {
        let events = collect_events(env);
        self.check_events(env, &events)
    }

    /// Scan an explicit event slice, using `env` to render addresses.
    pub fn check_events(&self, env: &Env, events: &[ContractEvent]) -> DiagnosticPrivacyReport {
        let mut violations = Vec::new();
        for (index, event) in events.iter().enumerate() {
            let kind = match event.type_ {
                soroban_sdk::xdr::ContractEventType::Diagnostic => "diagnostic",
                _ => "contract",
            };
            let content = extract_event_content(env, event);
            self.scan_content(index, kind, &content, &mut violations);
        }
        DiagnosticPrivacyReport {
            events_scanned: events.len(),
            violations,
        }
    }

    /// Panic with the redacted report when any forbidden content is found.
    #[track_caller]
    pub fn assert_clean(&self, env: &Env) {
        let report = self.check(env);
        if !report.is_clean() {
            panic!("{}", report.diagnostic());
        }
    }

    fn scan_content(
        &self,
        index: usize,
        event_kind: &'static str,
        content: &EventContent,
        violations: &mut Vec<DiagnosticPrivacyViolation>,
    ) {
        let masked_text = self.mask_text(&content.text);
        for (needle, rule) in &self.forbidden_text {
            if let Some(start) = masked_text.find(needle.as_str()) {
                violations.push(DiagnosticPrivacyViolation {
                    event_index: index,
                    event_kind,
                    rule,
                    redacted_snippet: redact_text(&masked_text, start, needle.len()),
                    matched_len: needle.len(),
                });
            }
        }
        for (_, regex) in &self.forbidden_regex {
            if let Some(found) = regex.find(&masked_text) {
                violations.push(DiagnosticPrivacyViolation {
                    event_index: index,
                    event_kind,
                    rule: "forbidden regex match",
                    redacted_snippet: redact_text(&masked_text, found.start(), found.len()),
                    matched_len: found.as_str().len(),
                });
            }
        }
        for chunk in &content.raw_chunks {
            let masked = self.mask_bytes(chunk);
            for (needle, rule) in &self.forbidden_bytes {
                if let Some(start) = find_bytes(&masked, needle) {
                    violations.push(DiagnosticPrivacyViolation {
                        event_index: index,
                        event_kind,
                        rule,
                        redacted_snippet: redact_bytes(&masked, start, needle.len()),
                        matched_len: needle.len(),
                    });
                }
            }
        }
    }

    fn mask_text(&self, text: &str) -> String {
        let mut masked = text.to_string();
        for allowed in &self.allowed_text {
            if !allowed.is_empty() && masked.contains(allowed.as_str()) {
                let placeholder = " ".repeat(allowed.chars().count());
                masked = masked.replace(allowed.as_str(), &placeholder);
            }
        }
        masked
    }

    fn mask_bytes(&self, bytes: &[u8]) -> Vec<u8> {
        let mut masked = bytes.to_vec();
        for allowed in &self.allowed_bytes {
            if !allowed.is_empty() {
                masked = remove_all(&masked, allowed);
            }
        }
        masked
    }
}

/// Assert that no diagnostic or contract event leaks forbidden sensitive data.
///
/// ```ignore
/// let matcher = DiagnosticPrivacyMatcher::new()
///     .forbid_bytes(preimage)
///     .forbid_hex("deadbeef")
///     .forbid_regex(r"secret-[0-9]+")
///     .allow_address(&token_id);
/// assert_diagnostic_no_sensitive_data!(env, matcher);
/// ```
#[macro_export]
macro_rules! assert_diagnostic_no_sensitive_data {
    ($env:expr, $matcher:expr $(,)?) => {{
        let __env = &$env;
        let __matcher = $matcher;
        __matcher.assert_clean(__env)
    }};
}

struct EventContent {
    text: String,
    raw_chunks: Vec<Vec<u8>>,
}

fn collect_events(env: &Env) -> Vec<ContractEvent> {
    let mut events: Vec<ContractEvent> = env.events().all().events().to_vec();
    if let Ok(host_events) = env.host().get_diagnostic_events() {
        for host_event in host_events.0 {
            let event = host_event.event;
            if event.type_ == soroban_sdk::xdr::ContractEventType::Diagnostic
                && !events.contains(&event)
            {
                events.push(event);
            }
        }
    }
    events
}

fn extract_event_content(env: &Env, event: &ContractEvent) -> EventContent {
    let mut content = EventContent {
        text: String::new(),
        raw_chunks: Vec::new(),
    };
    let ContractEventBody::V0(body) = &event.body;
    for topic in body.topics.as_slice() {
        extract_scval(env, topic, &mut content);
        content.text.push(' ');
    }
    extract_scval(env, &body.data, &mut content);
    content
}

fn sdk_string_to_std(value: soroban_sdk::String) -> String {
    let mut buffer = vec![0u8; value.len() as usize];
    value.copy_into_slice(&mut buffer);
    String::from_utf8_lossy(&buffer).into_owned()
}

fn extract_scval(env: &Env, value: &ScVal, out: &mut EventContent) {
    match value {
        ScVal::String(s) => {
            let bytes = s.0.as_slice().to_vec();
            out.text.push_str(&String::from_utf8_lossy(&bytes));
            out.text.push(' ');
            out.raw_chunks.push(bytes);
        }
        ScVal::Symbol(s) => {
            let bytes = s.0.as_slice().to_vec();
            out.text.push_str(&String::from_utf8_lossy(&bytes));
            out.text.push(' ');
            out.raw_chunks.push(bytes);
        }
        ScVal::ExecutableTag(s) => {
            let bytes = s.0.as_slice().to_vec();
            out.text.push_str(&String::from_utf8_lossy(&bytes));
            out.text.push(' ');
            out.raw_chunks.push(bytes);
        }
        ScVal::Bytes(b) => {
            let bytes = b.0.as_slice().to_vec();
            out.text.push_str(&to_hex(&bytes));
            out.text.push(' ');
            out.raw_chunks.push(bytes);
        }
        ScVal::Vec(items) => {
            if let Some(items) = items {
                for item in items.0.iter() {
                    extract_scval(env, item, out);
                }
            }
        }
        ScVal::Map(entries) => {
            if let Some(entries) = entries {
                for entry in entries.0.iter() {
                    extract_scval(env, &entry.key, out);
                    extract_scval(env, &entry.val, out);
                }
            }
        }
        ScVal::Address(sc_address) => {
            if let Ok(address) = Address::try_from_val(env, value) {
                let strkey = sdk_string_to_std(address.to_string());
                out.text.push_str(&strkey);
                out.text.push(' ');
            }
            match sc_address {
                ScAddress::Contract(contract_id) => {
                    out.raw_chunks.push(contract_id.0 .0.to_vec());
                }
                _ => out.text.push_str(&format!("{value:?} ")),
            }
        }
        ScVal::Bool(flag) => {
            out.text.push_str(if *flag { "true " } else { "false " });
        }
        ScVal::Void => out.text.push_str("void "),
        ScVal::U32(number) => {
            let _ = write!(out.text, "{number} ");
        }
        ScVal::I32(number) => {
            let _ = write!(out.text, "{number} ");
        }
        ScVal::U64(number) => {
            let _ = write!(out.text, "{number} ");
        }
        ScVal::I64(number) => {
            let _ = write!(out.text, "{number} ");
        }
        other => {
            out.text.push_str(&format!("{other:?} "));
        }
    }
}

fn normalize_hex(input: &str) -> String {
    let trimmed = input.trim();
    let trimmed = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
        .unwrap_or(trimmed);
    trimmed
        .chars()
        .filter(|ch| !ch.is_whitespace() && *ch != '_')
        .map(|ch| ch.to_ascii_lowercase())
        .collect()
}

fn decode_hex(hex: &str) -> Option<Vec<u8>> {
    if !hex.len().is_multiple_of(2) {
        return None;
    }
    let bytes = hex.as_bytes();
    let mut out = Vec::with_capacity(hex.len() / 2);
    for pair in bytes.chunks(2) {
        let high = hex_digit(pair[0])?;
        let low = hex_digit(pair[1])?;
        out.push((high << 4) | low);
    }
    Some(out)
}

fn hex_digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn to_hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(DIGITS[(byte >> 4) as usize] as char);
        out.push(DIGITS[(byte & 0x0f) as usize] as char);
    }
    out
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn remove_all(haystack: &[u8], needle: &[u8]) -> Vec<u8> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return haystack.to_vec();
    }
    let mut out = Vec::with_capacity(haystack.len());
    let mut index = 0;
    while index < haystack.len() {
        if index + needle.len() <= haystack.len()
            && &haystack[index..index + needle.len()] == needle
        {
            index += needle.len();
        } else {
            out.push(haystack[index]);
            index += 1;
        }
    }
    out
}

fn redact_text(text: &str, start: usize, len: usize) -> String {
    let end = start.saturating_add(len).min(text.len());
    let prefix: String = text[..start]
        .chars()
        .rev()
        .take(24)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    let suffix: String = text[end..].chars().take(24).collect();
    let matched_chars = text[start..end].chars().count();
    format!("...{prefix}<redacted: {matched_chars} chars>{suffix}...")
}

fn redact_bytes(bytes: &[u8], start: usize, len: usize) -> String {
    let end = start.saturating_add(len).min(bytes.len());
    let before_start = start.saturating_sub(8);
    let after_end = end.saturating_add(8).min(bytes.len());
    let before = if start > before_start { "..." } else { "" };
    let after = if end < after_end { "..." } else { "" };
    format!(
        "{before}{}<redacted: {len} bytes>{after}",
        to_hex(&bytes[before_start..start])
            .chars()
            .chain(to_hex(&bytes[end..after_end]).chars())
            .collect::<String>()
    )
}

#[cfg(test)]
#[allow(deprecated)]
mod tests {
    use super::*;
    use soroban_sdk::testutils::Address as _;
    use soroban_sdk::{contract, contractimpl, log, symbol_short, Bytes};

    #[contract]
    struct Logger;

    #[contractimpl]
    impl Logger {
        pub fn clean(env: Env, public: Address) {
            env.events().publish((symbol_short!("note"),), public);
        }

        pub fn leak_bytes(env: Env, secret: Bytes) {
            log!(&env, "debug", secret);
        }

        pub fn leak_text(env: Env, secret: soroban_sdk::String) {
            env.events().publish((symbol_short!("debug"),), secret);
        }
    }

    #[test]
    fn clean_events_pass() {
        let env = Env::default();
        let id = env.register(Logger, ());
        let client = LoggerClient::new(&env, &id);
        let public = Address::generate(&env);
        client.clean(&public);
        let matcher = DiagnosticPrivacyMatcher::new()
            .forbid_bytes([1u8, 2, 3, 4])
            .forbid_text("secret");
        let report = matcher.check(&env);
        assert!(report.is_clean(), "{report}");
        assert!(report.events_scanned > 0);
    }

    #[test]
    fn detects_leaked_preimage_bytes_and_redacts_them() {
        let env = Env::default();
        let id = env.register(Logger, ());
        let client = LoggerClient::new(&env, &id);
        let secret_bytes: [u8; 6] = [0xde, 0xad, 0xbe, 0xef, 0x42, 0x99];
        let secret = Bytes::from_array(&env, &secret_bytes);
        client.leak_bytes(&secret);

        let matcher = DiagnosticPrivacyMatcher::new().forbid_bytes(secret_bytes);
        let report = matcher.check(&env);
        assert!(!report.is_clean());
        let text = report.diagnostic();
        assert!(text.contains("event #"), "{text}");
        assert!(text.contains("forbidden byte sequence"), "{text}");
        assert!(text.contains("<redacted:"), "{text}");
        // The raw secret bytes must not be printed in hex form.
        assert!(!text.contains("deadbeef"), "{text}");
    }

    #[test]
    fn detects_hex_literal_and_regex_and_string() {
        let env = Env::default();
        let id = env.register(Logger, ());
        let client = LoggerClient::new(&env, &id);
        let text = soroban_sdk::String::from_str(&env, "token=abc-secret-123 end");
        client.leak_text(&text);

        let matcher = DiagnosticPrivacyMatcher::new()
            .forbid_text("abc-secret-123")
            .forbid_regex(r"secret-[0-9]+");
        let report = matcher.check(&env);
        assert!(!report.is_clean());
        let rules: Vec<&str> = report.violations.iter().map(|v| v.rule).collect();
        assert!(rules.contains(&"forbidden string literal"), "{rules:?}");
        assert!(rules.contains(&"forbidden regex match"), "{rules:?}");
        assert!(report.diagnostic().contains("<redacted:"));

        // Hex form of the same bytes is also caught.
        let hex_report = DiagnosticPrivacyMatcher::new()
            .forbid_hex("0x6162632d7365637265742d313233")
            .check(&env);
        assert!(!hex_report.is_clean());
        assert!(hex_report.diagnostic().contains("forbidden hex literal"));
    }

    #[test]
    fn allowlisted_address_is_not_flagged_but_arbitrary_secret_is() {
        let env = Env::default();
        let id = env.register(Logger, ());
        let client = LoggerClient::new(&env, &id);
        let public = Address::generate(&env);
        client.clean(&public);

        let strkey = sdk_string_to_std(public.to_string());
        // Forbidding the public address pattern flags it unless allowlisted.
        let flagged = DiagnosticPrivacyMatcher::new()
            .forbid_text(&strkey)
            .check(&env);
        assert!(!flagged.is_clean(), "{flagged}");

        let allowed = DiagnosticPrivacyMatcher::new()
            .forbid_text(&strkey)
            .allow_address(&public)
            .check(&env);
        assert!(allowed.is_clean(), "{allowed}");
    }

    #[test]
    fn detects_strkey_literal() {
        let env = Env::default();
        let id = env.register(Logger, ());
        let client = LoggerClient::new(&env, &id);
        // Built from short parts so the source holds no credential-like literal.
        let secret = [
            "SABCDEFGH",
            "IJKLMNOPQRSTUVWXYZ234567",
            "ABCDEFGHIJKLMNOPQRSTUV",
        ]
        .concat();
        let text = soroban_sdk::String::from_str(&env, &secret);
        client.leak_text(&text);
        let report = DiagnosticPrivacyMatcher::new()
            .forbid_strkey(&secret)
            .check(&env);
        assert!(!report.is_clean());
        let diagnostic = report.diagnostic();
        assert!(
            diagnostic.contains("forbidden strkey literal"),
            "{diagnostic}"
        );
        assert!(!diagnostic.contains(&secret), "{diagnostic}");
    }
}
