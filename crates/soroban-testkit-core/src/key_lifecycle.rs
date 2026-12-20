//! Per-key storage lifecycle tracking across a multi-step scenario.
//!
//! [`KeyLifecycleTracker`] records every transition a storage key goes
//! through — created, updated, TTL-extended, expired, deleted — together
//! with the exact ledger sequence and [`StorageTier`] at which it happened.
//! At the end of a scenario [`KeyLifecycleTracker::audit`] folds those
//! events into a [`KeyLifecycleReport`] with a timeline per key and two
//! classes of finding:
//!
//! - **Orphan keys**: keys the flow was supposed to clean up (declared with
//!   [`KeyLifecycleTracker::expect_cleanup`]) that are still live at audit
//!   time — created during the scenario but never deleted or expired. These
//!   keep paying rent after the entity they belonged to is gone.
//! - **Unrenewed persistent writes**: persistent keys written repeatedly
//!   (created plus updated at least
//!   [`DEFAULT_REPEATED_WRITE_THRESHOLD`] times within one incarnation)
//!   without a single TTL extension, so their rent runway only ever shrinks
//!   while the contract keeps touching them.
//!
//! Keys are identified by a caller-supplied label plus their tier, so the
//! same label in two tiers is two timelines; cleanup expectations are
//! declared by label and apply to that label in every tier. Events are kept
//! in recording order within a timeline, and timelines are ordered
//! deterministically by `(tier, key)` in every report, table and JSON
//! rendering.
//!
//! ```text
//! let mut tracker = KeyLifecycleTracker::new();
//! tracker.expect_cleanup("escrow:7");
//! tracker.created("escrow:7", StorageTier::Persistent, 100);
//! tracker.ttl_extended("escrow:7", StorageTier::Persistent, 140, 5_000);
//! tracker.deleted("escrow:7", StorageTier::Persistent, 200);
//! assert!(tracker.audit().is_clean());
//! ```

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::storage::StorageTier;

/// Writes (created + updated) within one incarnation at or above which a
/// persistent key with no TTL extension is flagged as unrenewed.
pub const DEFAULT_REPEATED_WRITE_THRESHOLD: usize = 3;

/// One transition in a storage key's life.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyLifecycleEventKind {
    /// The key was first written (or written again after deletion/expiry).
    Created,
    /// An existing key's value was rewritten.
    Updated,
    /// The key's TTL was extended (`extend_ttl` / rent paid).
    TtlExtended,
    /// The key's TTL ran out and the entry expired.
    Expired,
    /// The key was explicitly removed.
    Deleted,
}

impl KeyLifecycleEventKind {
    /// Stable label, used in tables, JSON and finding messages.
    pub fn as_str(&self) -> &'static str {
        match self {
            KeyLifecycleEventKind::Created => "created",
            KeyLifecycleEventKind::Updated => "updated",
            KeyLifecycleEventKind::TtlExtended => "ttl_extended",
            KeyLifecycleEventKind::Expired => "expired",
            KeyLifecycleEventKind::Deleted => "deleted",
        }
    }

    /// Whether this transition writes a value (as opposed to renewing or
    /// ending the key).
    pub fn is_write(&self) -> bool {
        matches!(
            self,
            KeyLifecycleEventKind::Created | KeyLifecycleEventKind::Updated
        )
    }
}

impl fmt::Display for KeyLifecycleEventKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Where a key stands after its last recorded transition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyLifecycleState {
    /// Created/updated/renewed and not since deleted or expired.
    Live,
    /// Explicitly removed; a later write starts a new incarnation.
    Deleted,
    /// TTL ran out; a later write starts a new incarnation.
    Expired,
}

impl KeyLifecycleState {
    /// Stable label, used in tables and JSON.
    pub fn as_str(&self) -> &'static str {
        match self {
            KeyLifecycleState::Live => "live",
            KeyLifecycleState::Deleted => "deleted",
            KeyLifecycleState::Expired => "expired",
        }
    }
}

impl fmt::Display for KeyLifecycleState {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Serialize a [`StorageTier`] as its stable [`StorageTier::as_str`] label;
/// the tier type itself carries no serde impl.
fn serialize_tier<S: Serializer>(tier: &StorageTier, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(tier.as_str())
}

/// Inverse of [`serialize_tier`].
fn deserialize_tier<'de, D: Deserializer<'de>>(deserializer: D) -> Result<StorageTier, D::Error> {
    let label = String::deserialize(deserializer)?;
    match label.as_str() {
        "instance" => Ok(StorageTier::Instance),
        "persistent" => Ok(StorageTier::Persistent),
        "temporary" => Ok(StorageTier::Temporary),
        other => Err(serde::de::Error::unknown_variant(
            other,
            &["instance", "persistent", "temporary"],
        )),
    }
}

/// Identity of one tracked key: its label qualified by tier.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct KeyLifecycleKey {
    /// Caller-supplied key label.
    pub key: String,
    /// Tier the key lives in.
    #[serde(
        serialize_with = "serialize_tier",
        deserialize_with = "deserialize_tier"
    )]
    pub tier: StorageTier,
}

impl KeyLifecycleKey {
    /// A key identity from a label and tier.
    pub fn new(key: impl Into<String>, tier: StorageTier) -> Self {
        Self {
            key: key.into(),
            tier,
        }
    }

    /// `tier:key`, the form tables and finding messages quote.
    pub fn qualified(&self) -> String {
        format!("{}:{}", self.tier.as_str(), self.key)
    }
}

/// Ordered by `(tier, key)`, so reports group instance, then persistent,
/// then temporary keys, each sorted by label.
impl Ord for KeyLifecycleKey {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.tier
            .cmp(&other.tier)
            .then_with(|| self.key.cmp(&other.key))
    }
}

impl PartialOrd for KeyLifecycleKey {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for KeyLifecycleKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.qualified())
    }
}

/// One recorded transition: which key, in which tier, what happened, and the
/// exact ledger sequence it happened at.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyLifecycleEvent {
    /// Caller-supplied key label.
    pub key: String,
    /// Tier the key lives in.
    #[serde(
        serialize_with = "serialize_tier",
        deserialize_with = "deserialize_tier"
    )]
    pub tier: StorageTier,
    /// What happened to the key.
    pub kind: KeyLifecycleEventKind,
    /// Ledger sequence the transition happened at.
    pub ledger: u64,
    /// TTL in ledgers granted by the transition, when known (typically on
    /// creation and TTL extension).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttl_ledgers: Option<u32>,
}

impl KeyLifecycleEvent {
    /// An event without a recorded TTL.
    pub fn new(
        key: impl Into<String>,
        tier: StorageTier,
        kind: KeyLifecycleEventKind,
        ledger: u64,
    ) -> Self {
        Self {
            key: key.into(),
            tier,
            kind,
            ledger,
            ttl_ledgers: None,
        }
    }

    /// Attach the TTL in ledgers this transition granted.
    pub fn with_ttl(mut self, ttl_ledgers: u32) -> Self {
        self.ttl_ledgers = Some(ttl_ledgers);
        self
    }

    /// The `(tier, key)` identity this event belongs to.
    pub fn identity(&self) -> KeyLifecycleKey {
        KeyLifecycleKey::new(self.key.clone(), self.tier)
    }
}

/// How many times each transition happened to one key, across all of its
/// incarnations.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyLifecycleCounts {
    /// `Created` transitions.
    pub created: usize,
    /// `Updated` transitions.
    pub updated: usize,
    /// `TtlExtended` transitions.
    pub ttl_extended: usize,
    /// `Expired` transitions.
    pub expired: usize,
    /// `Deleted` transitions.
    pub deleted: usize,
}

impl KeyLifecycleCounts {
    /// Value writes: created + updated.
    pub fn writes(&self) -> usize {
        self.created + self.updated
    }

    /// Every recorded transition.
    pub fn total(&self) -> usize {
        self.writes() + self.ttl_extended + self.expired + self.deleted
    }

    fn record(&mut self, kind: KeyLifecycleEventKind) {
        match kind {
            KeyLifecycleEventKind::Created => self.created += 1,
            KeyLifecycleEventKind::Updated => self.updated += 1,
            KeyLifecycleEventKind::TtlExtended => self.ttl_extended += 1,
            KeyLifecycleEventKind::Expired => self.expired += 1,
            KeyLifecycleEventKind::Deleted => self.deleted += 1,
        }
    }
}

/// The full recorded life of one `(tier, key)` pair.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyLifecycleTimeline {
    /// Caller-supplied key label.
    pub key: String,
    /// Tier the key lives in.
    #[serde(
        serialize_with = "serialize_tier",
        deserialize_with = "deserialize_tier"
    )]
    pub tier: StorageTier,
    /// Every transition, in the order it was recorded.
    pub events: Vec<KeyLifecycleEvent>,
    /// Ledger of the first recorded transition.
    pub first_ledger: u64,
    /// Ledger of the last recorded transition.
    pub last_ledger: u64,
    /// State after the last recorded transition.
    pub state: KeyLifecycleState,
    /// Transition counts across all incarnations.
    pub counts: KeyLifecycleCounts,
    /// How many times the key came into existence: the initial creation
    /// plus each recreation after a deletion or expiry.
    pub incarnations: usize,
    /// Whether the scenario declared this key label for cleanup.
    pub expected_cleanup: bool,
    /// Most recent TTL in ledgers any transition granted, when recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_ttl_ledgers: Option<u32>,
}

impl KeyLifecycleTimeline {
    /// The `(tier, key)` identity of this timeline.
    pub fn identity(&self) -> KeyLifecycleKey {
        KeyLifecycleKey::new(self.key.clone(), self.tier)
    }

    /// `tier:key`, the form tables and finding messages quote.
    pub fn qualified(&self) -> String {
        self.identity().qualified()
    }

    /// Whether the key is still live at audit time.
    pub fn is_live(&self) -> bool {
        self.state == KeyLifecycleState::Live
    }

    /// Whether this key leaked: declared for cleanup but still live.
    pub fn is_orphan(&self) -> bool {
        self.expected_cleanup && self.is_live()
    }

    /// Value writes across all incarnations.
    pub fn writes(&self) -> usize {
        self.counts.writes()
    }

    /// TTL extensions across all incarnations.
    pub fn renewals(&self) -> usize {
        self.counts.ttl_extended
    }

    /// Worst single-incarnation run of writes with no TTL extension, as
    /// `(writes, renewals)` of that incarnation. Renewals in an earlier
    /// incarnation do not excuse a later one that was never renewed.
    fn worst_unrenewed_incarnation(&self) -> Option<(usize, usize)> {
        let mut worst: Option<(usize, usize)> = None;
        let mut writes = 0usize;
        let mut renewals = 0usize;
        let mut state: Option<KeyLifecycleState> = None;

        let mut close_incarnation = |writes: usize, renewals: usize| {
            if renewals == 0 && writes > 0 && worst.is_none_or(|(seen, _)| writes > seen) {
                worst = Some((writes, renewals));
            }
        };

        for event in &self.events {
            match event.kind {
                KeyLifecycleEventKind::Created | KeyLifecycleEventKind::Updated => {
                    if matches!(
                        state,
                        Some(KeyLifecycleState::Deleted | KeyLifecycleState::Expired)
                    ) {
                        close_incarnation(writes, renewals);
                        writes = 0;
                        renewals = 0;
                    }
                    writes += 1;
                    state = Some(KeyLifecycleState::Live);
                }
                KeyLifecycleEventKind::TtlExtended => {
                    renewals += 1;
                    state = Some(KeyLifecycleState::Live);
                }
                KeyLifecycleEventKind::Expired => state = Some(KeyLifecycleState::Expired),
                KeyLifecycleEventKind::Deleted => state = Some(KeyLifecycleState::Deleted),
            }
        }
        close_incarnation(writes, renewals);
        worst
    }

    /// Compact one-line rendering of the timeline, e.g.
    /// `100:created -> 140:ttl_extended(ttl=5000) -> 200:deleted`.
    pub fn render_events(&self) -> String {
        self.events
            .iter()
            .map(|event| match event.ttl_ledgers {
                Some(ttl) => format!("{}:{}(ttl={})", event.ledger, event.kind.as_str(), ttl),
                None => format!("{}:{}", event.ledger, event.kind.as_str()),
            })
            .collect::<Vec<_>>()
            .join(" -> ")
    }
}

/// What an audit finding is complaining about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyLifecycleFindingKind {
    /// A key declared for cleanup is still live.
    OrphanKey,
    /// A persistent key was written repeatedly with no TTL extension.
    UnrenewedPersistentWrites,
}

impl KeyLifecycleFindingKind {
    /// Stable label, used in tables and JSON.
    pub fn as_str(&self) -> &'static str {
        match self {
            KeyLifecycleFindingKind::OrphanKey => "orphan_key",
            KeyLifecycleFindingKind::UnrenewedPersistentWrites => "unrenewed_persistent_writes",
        }
    }
}

impl fmt::Display for KeyLifecycleFindingKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// One problem an audit found, with the evidence behind it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyLifecycleFinding {
    /// What kind of problem this is.
    pub kind: KeyLifecycleFindingKind,
    /// Caller-supplied key label.
    pub key: String,
    /// Tier the key lives in.
    #[serde(
        serialize_with = "serialize_tier",
        deserialize_with = "deserialize_tier"
    )]
    pub tier: StorageTier,
    /// Human-readable explanation quoting the qualified key.
    pub message: String,
    /// Writes in the offending incarnation (unrenewed findings) or across
    /// the key's life (orphan findings).
    pub writes: usize,
    /// TTL extensions in the same span as `writes`.
    pub renewals: usize,
    /// Ledger of the key's first recorded transition.
    pub first_ledger: u64,
    /// Ledger of the key's last recorded transition.
    pub last_ledger: u64,
}

impl KeyLifecycleFinding {
    /// The `(tier, key)` identity this finding is about.
    pub fn identity(&self) -> KeyLifecycleKey {
        KeyLifecycleKey::new(self.key.clone(), self.tier)
    }
}

impl fmt::Display for KeyLifecycleFinding {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "[{}] {}", self.kind.as_str(), self.message)
    }
}

/// The result of auditing a scenario's recorded key lifecycles.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyLifecycleReport {
    /// One timeline per `(tier, key)`, ordered by `(tier, key)`.
    pub timelines: Vec<KeyLifecycleTimeline>,
    /// Keys declared for cleanup that are still live, ordered by
    /// `(tier, key)`.
    pub orphan_keys: Vec<KeyLifecycleKey>,
    /// Persistent keys written at least `repeated_write_threshold` times in
    /// one incarnation with no TTL extension, ordered by `(tier, key)`.
    pub unrenewed_keys: Vec<KeyLifecycleKey>,
    /// Every key still live at audit time, whether or not cleanup was
    /// expected, ordered by `(tier, key)`.
    pub live_keys: Vec<KeyLifecycleKey>,
    /// Every problem found, orphans first, each group ordered by
    /// `(tier, key)`.
    pub findings: Vec<KeyLifecycleFinding>,
    /// Threshold the unrenewed check ran with.
    pub repeated_write_threshold: usize,
}

impl KeyLifecycleReport {
    /// Whether the audit found nothing: no orphans, no unrenewed writes.
    pub fn is_clean(&self) -> bool {
        self.findings.is_empty()
    }

    /// The timeline for one `(tier, key)`, if it was ever recorded.
    pub fn timeline(&self, key: &str, tier: StorageTier) -> Option<&KeyLifecycleTimeline> {
        self.timelines
            .iter()
            .find(|timeline| timeline.key == key && timeline.tier == tier)
    }

    /// Orphan keys in qualified `tier:key` form.
    pub fn orphan_key_names(&self) -> Vec<String> {
        self.orphan_keys
            .iter()
            .map(KeyLifecycleKey::qualified)
            .collect()
    }

    /// Unrenewed keys in qualified `tier:key` form.
    pub fn unrenewed_key_names(&self) -> Vec<String> {
        self.unrenewed_keys
            .iter()
            .map(KeyLifecycleKey::qualified)
            .collect()
    }

    /// Live keys in qualified `tier:key` form.
    pub fn live_key_names(&self) -> Vec<String> {
        self.live_keys
            .iter()
            .map(KeyLifecycleKey::qualified)
            .collect()
    }

    /// Fail the test unless the audit is clean, quoting every finding and
    /// the full timeline table.
    ///
    /// # Panics
    ///
    /// Panics when [`Self::findings`] is non-empty.
    pub fn assert_clean(&self) {
        assert!(
            self.is_clean(),
            "key lifecycle audit found {} problem(s):\n{}\n{}",
            self.findings.len(),
            self.findings
                .iter()
                .map(|finding| format!("- {finding}"))
                .collect::<Vec<_>>()
                .join("\n"),
            self.render_table(),
        );
    }

    /// The per-key lifecycle timeline as a Markdown table: one row per key
    /// with its tier, final state, first/last ledger, write and renewal
    /// counts, and every transition as `ledger:kind`.
    pub fn render_table(&self) -> String {
        let mut table = String::from(
            "| Key | Tier | State | First ledger | Last ledger | Writes | Renewals | Timeline |\n\
             | --- | --- | --- | ---: | ---: | ---: | ---: | --- |\n",
        );
        for timeline in &self.timelines {
            table.push_str(&format!(
                "| {} | {} | {} | {} | {} | {} | {} | {} |\n",
                escape_cell(&timeline.key),
                timeline.tier.as_str(),
                timeline.state.as_str(),
                timeline.first_ledger,
                timeline.last_ledger,
                timeline.writes(),
                timeline.renewals(),
                escape_cell(&timeline.render_events()),
            ));
        }
        table
    }

    /// The full report as Markdown: summary counts, the timeline table and
    /// every finding.
    pub fn to_markdown(&self) -> String {
        let mut markdown = format!(
            "## Key lifecycle audit\n\n\
             - Keys tracked: {}\n\
             - Live at audit: {}\n\
             - Orphan keys (expected cleanup, still live): {}\n\
             - Unrenewed persistent keys (>= {} writes, no TTL extension): {}\n\n",
            self.timelines.len(),
            self.live_keys.len(),
            self.orphan_keys.len(),
            self.repeated_write_threshold,
            self.unrenewed_keys.len(),
        );
        markdown.push_str(&self.render_table());
        if self.findings.is_empty() {
            markdown.push_str(
                "\nNo findings: every expected cleanup happened and every \
                               repeatedly written persistent key was renewed.\n",
            );
        } else {
            markdown.push_str("\n### Findings\n\n");
            for finding in &self.findings {
                markdown.push_str(&format!("- {finding}\n"));
            }
        }
        markdown
    }

    /// The report as pretty-printed JSON.
    pub fn to_json(&self) -> String {
        // Strings, integers and enums cannot fail to serialise.
        serde_json::to_string_pretty(self).unwrap_or_default()
    }
}

impl fmt::Display for KeyLifecycleReport {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.to_markdown())
    }
}

/// Escape a value for a Markdown table cell.
fn escape_cell(value: &str) -> String {
    value.replace('|', "\\|").replace('\n', " ")
}

/// Records storage-key transitions across a multi-step scenario and audits
/// them for orphaned and unrenewed keys.
///
/// Feed it one event per transition as the scenario runs — through the
/// `created` / `updated` / `ttl_extended` / `expired` / `deleted`
/// conveniences or [`Self::record`] — declare which key labels the flow is
/// supposed to clean up with [`Self::expect_cleanup`], then call
/// [`Self::audit`].
#[derive(Debug, Clone)]
pub struct KeyLifecycleTracker {
    events: Vec<KeyLifecycleEvent>,
    expected_cleanup: BTreeSet<String>,
    repeated_write_threshold: usize,
}

impl Default for KeyLifecycleTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl KeyLifecycleTracker {
    /// An empty tracker with the default repeated-write threshold
    /// ([`DEFAULT_REPEATED_WRITE_THRESHOLD`]).
    pub fn new() -> Self {
        Self {
            events: Vec::new(),
            expected_cleanup: BTreeSet::new(),
            repeated_write_threshold: DEFAULT_REPEATED_WRITE_THRESHOLD,
        }
    }

    /// Builder form: set how many writes within one incarnation count as
    /// "written repeatedly" for the unrenewed check. Values below 1 are
    /// clamped to 1.
    pub fn with_repeated_write_threshold(mut self, threshold: usize) -> Self {
        self.set_repeated_write_threshold(threshold);
        self
    }

    /// Set the repeated-write threshold in place; see
    /// [`Self::with_repeated_write_threshold`].
    pub fn set_repeated_write_threshold(&mut self, threshold: usize) -> &mut Self {
        self.repeated_write_threshold = threshold.max(1);
        self
    }

    /// The repeated-write threshold the unrenewed check will use.
    pub fn repeated_write_threshold(&self) -> usize {
        self.repeated_write_threshold
    }

    /// Declare that the flow is supposed to clean `key` up: if any tier's
    /// key with this label is still live at audit time it is reported as an
    /// orphan. Declaring a key that is never created is not a finding.
    pub fn expect_cleanup(&mut self, key: impl Into<String>) -> &mut Self {
        self.expected_cleanup.insert(key.into());
        self
    }

    /// Alias for [`Self::expect_cleanup`].
    pub fn mark_expected_cleanup(&mut self, key: impl Into<String>) -> &mut Self {
        self.expect_cleanup(key)
    }

    /// Builder form of [`Self::expect_cleanup`].
    pub fn expecting_cleanup(mut self, key: impl Into<String>) -> Self {
        self.expect_cleanup(key);
        self
    }

    /// Key labels declared for cleanup, in sorted order.
    pub fn expected_cleanup_keys(&self) -> Vec<&str> {
        self.expected_cleanup.iter().map(String::as_str).collect()
    }

    /// Record one transition.
    pub fn record(&mut self, event: KeyLifecycleEvent) -> &mut Self {
        self.events.push(event);
        self
    }

    /// Every recorded event, in recording order.
    pub fn events(&self) -> &[KeyLifecycleEvent] {
        &self.events
    }

    /// Record a key being created at `ledger`.
    pub fn created(&mut self, key: impl Into<String>, tier: StorageTier, ledger: u64) -> &mut Self {
        self.record(KeyLifecycleEvent::new(
            key,
            tier,
            KeyLifecycleEventKind::Created,
            ledger,
        ))
    }

    /// Record a key being created at `ledger` with a known initial TTL.
    pub fn created_with_ttl(
        &mut self,
        key: impl Into<String>,
        tier: StorageTier,
        ledger: u64,
        ttl_ledgers: u32,
    ) -> &mut Self {
        self.record(
            KeyLifecycleEvent::new(key, tier, KeyLifecycleEventKind::Created, ledger)
                .with_ttl(ttl_ledgers),
        )
    }

    /// Record an existing key being rewritten at `ledger`.
    pub fn updated(&mut self, key: impl Into<String>, tier: StorageTier, ledger: u64) -> &mut Self {
        self.record(KeyLifecycleEvent::new(
            key,
            tier,
            KeyLifecycleEventKind::Updated,
            ledger,
        ))
    }

    /// Record an existing key being rewritten at `ledger` with a known TTL
    /// after the write.
    pub fn updated_with_ttl(
        &mut self,
        key: impl Into<String>,
        tier: StorageTier,
        ledger: u64,
        ttl_ledgers: u32,
    ) -> &mut Self {
        self.record(
            KeyLifecycleEvent::new(key, tier, KeyLifecycleEventKind::Updated, ledger)
                .with_ttl(ttl_ledgers),
        )
    }

    /// Record a key's TTL being extended at `ledger`. `ttl_ledgers` is the
    /// TTL the extension granted, when known: pass a `u32`, `Some(ttl)` or
    /// `None`.
    pub fn ttl_extended(
        &mut self,
        key: impl Into<String>,
        tier: StorageTier,
        ledger: u64,
        ttl_ledgers: impl Into<Option<u32>>,
    ) -> &mut Self {
        let mut event =
            KeyLifecycleEvent::new(key, tier, KeyLifecycleEventKind::TtlExtended, ledger);
        event.ttl_ledgers = ttl_ledgers.into();
        self.record(event)
    }

    /// Record a key expiring at `ledger`.
    pub fn expired(&mut self, key: impl Into<String>, tier: StorageTier, ledger: u64) -> &mut Self {
        self.record(KeyLifecycleEvent::new(
            key,
            tier,
            KeyLifecycleEventKind::Expired,
            ledger,
        ))
    }

    /// Record a key being deleted at `ledger`.
    pub fn deleted(&mut self, key: impl Into<String>, tier: StorageTier, ledger: u64) -> &mut Self {
        self.record(KeyLifecycleEvent::new(
            key,
            tier,
            KeyLifecycleEventKind::Deleted,
            ledger,
        ))
    }

    /// Fold every recorded event into per-key timelines and check them for
    /// orphan and unrenewed keys.
    ///
    /// A key's state follows its transitions in recording order:
    /// created/updated/TTL-extended leave it live, deleted/expired end it,
    /// and a write after deletion or expiry starts a new incarnation (so a
    /// recreated key that is never cleaned up is an orphan again). The
    /// unrenewed check is per incarnation and persistent-only: instance
    /// keys share the contract instance's TTL and temporary keys expire on
    /// their own, so neither is flagged for missing renewals.
    pub fn audit(&self) -> KeyLifecycleReport {
        // BTreeMap keyed by (tier, key): deterministic timeline order.
        let mut grouped: BTreeMap<KeyLifecycleKey, Vec<KeyLifecycleEvent>> = BTreeMap::new();
        for event in &self.events {
            grouped
                .entry(event.identity())
                .or_default()
                .push(event.clone());
        }

        let timelines: Vec<KeyLifecycleTimeline> = grouped
            .into_iter()
            .map(|(identity, events)| self.timeline(identity, events))
            .collect();

        let live_keys: Vec<KeyLifecycleKey> = timelines
            .iter()
            .filter(|timeline| timeline.is_live())
            .map(KeyLifecycleTimeline::identity)
            .collect();
        let orphan_keys: Vec<KeyLifecycleKey> = timelines
            .iter()
            .filter(|timeline| timeline.is_orphan())
            .map(KeyLifecycleTimeline::identity)
            .collect();

        let mut findings: Vec<KeyLifecycleFinding> = Vec::new();
        for timeline in timelines.iter().filter(|timeline| timeline.is_orphan()) {
            findings.push(KeyLifecycleFinding {
                kind: KeyLifecycleFindingKind::OrphanKey,
                key: timeline.key.clone(),
                tier: timeline.tier,
                message: format!(
                    "{} was expected to be cleaned up but is still live \
                     (first seen at ledger {}, last transition at ledger {})",
                    timeline.qualified(),
                    timeline.first_ledger,
                    timeline.last_ledger,
                ),
                writes: timeline.writes(),
                renewals: timeline.renewals(),
                first_ledger: timeline.first_ledger,
                last_ledger: timeline.last_ledger,
            });
        }

        let mut unrenewed_keys: Vec<KeyLifecycleKey> = Vec::new();
        for timeline in &timelines {
            if timeline.tier != StorageTier::Persistent {
                continue;
            }
            let Some((writes, renewals)) = timeline.worst_unrenewed_incarnation() else {
                continue;
            };
            if writes < self.repeated_write_threshold {
                continue;
            }
            unrenewed_keys.push(timeline.identity());
            findings.push(KeyLifecycleFinding {
                kind: KeyLifecycleFindingKind::UnrenewedPersistentWrites,
                key: timeline.key.clone(),
                tier: timeline.tier,
                message: format!(
                    "{} was written {writes} times in one incarnation without a TTL \
                     extension (threshold {}); extend its TTL or it will expire \
                     under continued use",
                    timeline.qualified(),
                    self.repeated_write_threshold,
                ),
                writes,
                renewals,
                first_ledger: timeline.first_ledger,
                last_ledger: timeline.last_ledger,
            });
        }

        KeyLifecycleReport {
            timelines,
            orphan_keys,
            unrenewed_keys,
            live_keys,
            findings,
            repeated_write_threshold: self.repeated_write_threshold,
        }
    }

    /// Alias for [`Self::audit`].
    pub fn report(&self) -> KeyLifecycleReport {
        self.audit()
    }

    /// Audit and fail the test unless the report is clean; see
    /// [`KeyLifecycleReport::assert_clean`].
    ///
    /// # Panics
    ///
    /// Panics when the audit finds an orphan or unrenewed key.
    pub fn assert_clean(&self) {
        self.audit().assert_clean();
    }

    /// Fold one key's events (in recording order) into its timeline.
    fn timeline(
        &self,
        identity: KeyLifecycleKey,
        events: Vec<KeyLifecycleEvent>,
    ) -> KeyLifecycleTimeline {
        let mut counts = KeyLifecycleCounts::default();
        let mut state = KeyLifecycleState::Live;
        let mut incarnations = 0usize;
        let mut last_ttl_ledgers = None;

        for event in &events {
            counts.record(event.kind);
            if event.ttl_ledgers.is_some() {
                last_ttl_ledgers = event.ttl_ledgers;
            }
            match event.kind {
                KeyLifecycleEventKind::Created | KeyLifecycleEventKind::Updated => {
                    if incarnations == 0 || state != KeyLifecycleState::Live {
                        incarnations += 1;
                    }
                    state = KeyLifecycleState::Live;
                }
                KeyLifecycleEventKind::TtlExtended => {
                    if incarnations == 0 {
                        incarnations = 1;
                    }
                    state = KeyLifecycleState::Live;
                }
                KeyLifecycleEventKind::Expired => state = KeyLifecycleState::Expired,
                KeyLifecycleEventKind::Deleted => state = KeyLifecycleState::Deleted,
            }
        }

        // `grouped` only yields keys with at least one event.
        let first_ledger = events.first().map_or(0, |event| event.ledger);
        let last_ledger = events.last().map_or(0, |event| event.ledger);

        KeyLifecycleTimeline {
            expected_cleanup: self.expected_cleanup.contains(&identity.key),
            key: identity.key,
            tier: identity.tier,
            events,
            first_ledger,
            last_ledger,
            state,
            counts,
            incarnations,
            last_ttl_ledgers,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn create_renew_delete_happy_path_is_clean() {
        let mut tracker = KeyLifecycleTracker::new();
        tracker.expect_cleanup("escrow:7");
        tracker.created_with_ttl("escrow:7", StorageTier::Persistent, 100, 1_000);
        tracker.updated("escrow:7", StorageTier::Persistent, 120);
        tracker.ttl_extended("escrow:7", StorageTier::Persistent, 140, 5_000);
        tracker.deleted("escrow:7", StorageTier::Persistent, 200);

        let report = tracker.audit();
        assert!(report.is_clean(), "{}", report.to_markdown());
        assert!(report.orphan_keys.is_empty());
        assert!(report.unrenewed_keys.is_empty());
        assert!(report.live_keys.is_empty());
        tracker.assert_clean();

        let timeline = report
            .timeline("escrow:7", StorageTier::Persistent)
            .unwrap();
        assert_eq!(timeline.state, KeyLifecycleState::Deleted);
        assert_eq!(timeline.first_ledger, 100);
        assert_eq!(timeline.last_ledger, 200);
        assert_eq!(timeline.incarnations, 1);
        assert_eq!(timeline.counts.created, 1);
        assert_eq!(timeline.counts.updated, 1);
        assert_eq!(timeline.counts.ttl_extended, 1);
        assert_eq!(timeline.counts.deleted, 1);
        assert_eq!(timeline.writes(), 2);
        assert_eq!(timeline.renewals(), 1);
        assert_eq!(timeline.last_ttl_ledgers, Some(5_000));
        // Every transition keeps its exact ledger sequence and tier.
        let transitions: Vec<(u64, KeyLifecycleEventKind, StorageTier)> = timeline
            .events
            .iter()
            .map(|event| (event.ledger, event.kind, event.tier))
            .collect();
        assert_eq!(
            transitions,
            vec![
                (100, KeyLifecycleEventKind::Created, StorageTier::Persistent),
                (120, KeyLifecycleEventKind::Updated, StorageTier::Persistent),
                (
                    140,
                    KeyLifecycleEventKind::TtlExtended,
                    StorageTier::Persistent
                ),
                (200, KeyLifecycleEventKind::Deleted, StorageTier::Persistent),
            ]
        );
    }

    #[test]
    fn leaked_expected_cleanup_keys_are_orphans() {
        let mut tracker = KeyLifecycleTracker::new();
        tracker.expect_cleanup("order:1");
        tracker.mark_expected_cleanup("order:2");
        tracker.created("order:1", StorageTier::Persistent, 10);
        tracker.updated("order:1", StorageTier::Persistent, 11);
        tracker.created("order:2", StorageTier::Temporary, 12);
        tracker.deleted("order:2", StorageTier::Temporary, 13);
        // Not declared for cleanup: live, but not an orphan.
        tracker.created("config", StorageTier::Instance, 10);
        tracker.created("registry", StorageTier::Persistent, 10);

        let report = tracker.audit();
        assert!(!report.is_clean());
        assert_eq!(report.orphan_key_names(), vec!["persistent:order:1"]);
        assert_eq!(
            report.live_key_names(),
            vec![
                "instance:config",
                "persistent:order:1",
                "persistent:registry"
            ]
        );
        assert_eq!(report.findings.len(), 1);
        assert_eq!(report.findings[0].kind, KeyLifecycleFindingKind::OrphanKey);
        assert_eq!(report.findings[0].first_ledger, 10);
        assert_eq!(report.findings[0].last_ledger, 11);
        assert!(report.findings[0].message.contains("persistent:order:1"));
    }

    #[test]
    fn expired_expected_cleanup_key_is_not_an_orphan() {
        let mut tracker = KeyLifecycleTracker::new().expecting_cleanup("session:9");
        tracker.created("session:9", StorageTier::Temporary, 50);
        tracker.expired("session:9", StorageTier::Temporary, 90);

        let report = tracker.audit();
        assert!(report.is_clean(), "{}", report.to_markdown());
        assert!(report.orphan_keys.is_empty());
        assert!(report.live_keys.is_empty());
        let timeline = &report.timelines[0];
        assert_eq!(timeline.state, KeyLifecycleState::Expired);
        assert!(!timeline.is_orphan());
    }

    #[test]
    fn repeated_persistent_writes_without_renewal_are_flagged() {
        let mut tracker = KeyLifecycleTracker::new();
        // Three writes, no renewal: flagged even though it is deleted later.
        tracker.created("counter", StorageTier::Persistent, 100);
        tracker.updated("counter", StorageTier::Persistent, 101);
        tracker.updated("counter", StorageTier::Persistent, 102);
        tracker.deleted("counter", StorageTier::Persistent, 103);
        // Same write count with one renewal: clean.
        tracker.created("renewed", StorageTier::Persistent, 100);
        tracker.updated("renewed", StorageTier::Persistent, 101);
        tracker.updated("renewed", StorageTier::Persistent, 102);
        tracker.ttl_extended("renewed", StorageTier::Persistent, 103, None::<u32>);
        // Below the threshold: clean.
        tracker.created("quiet", StorageTier::Persistent, 100);
        tracker.updated("quiet", StorageTier::Persistent, 101);
        // Repeated writes outside the persistent tier are not flagged.
        tracker.created("cache", StorageTier::Temporary, 100);
        tracker.updated("cache", StorageTier::Temporary, 101);
        tracker.updated("cache", StorageTier::Temporary, 102);
        tracker.updated("cache", StorageTier::Temporary, 103);
        tracker.created("admin", StorageTier::Instance, 100);
        tracker.updated("admin", StorageTier::Instance, 101);
        tracker.updated("admin", StorageTier::Instance, 102);
        tracker.updated("admin", StorageTier::Instance, 103);

        let report = tracker.audit();
        assert_eq!(report.unrenewed_key_names(), vec!["persistent:counter"]);
        assert_eq!(report.findings.len(), 1);
        let finding = &report.findings[0];
        assert_eq!(
            finding.kind,
            KeyLifecycleFindingKind::UnrenewedPersistentWrites
        );
        assert_eq!(finding.writes, 3);
        assert_eq!(finding.renewals, 0);
        assert_eq!(finding.first_ledger, 100);
        assert_eq!(finding.last_ledger, 103);
    }

    #[test]
    fn repeated_write_threshold_is_configurable() {
        let mut tracker = KeyLifecycleTracker::new().with_repeated_write_threshold(5);
        tracker.created("counter", StorageTier::Persistent, 1);
        for ledger in 2..=4 {
            tracker.updated("counter", StorageTier::Persistent, ledger);
        }
        assert!(tracker.audit().is_clean());

        tracker.updated("counter", StorageTier::Persistent, 5);
        let report = tracker.audit();
        assert_eq!(report.repeated_write_threshold, 5);
        assert_eq!(report.unrenewed_key_names(), vec!["persistent:counter"]);

        // A zero threshold clamps to one write.
        let mut strict = KeyLifecycleTracker::new().with_repeated_write_threshold(0);
        assert_eq!(strict.repeated_write_threshold(), 1);
        strict.created("once", StorageTier::Persistent, 1);
        assert_eq!(
            strict.audit().unrenewed_key_names(),
            vec!["persistent:once"]
        );
    }

    #[test]
    fn recreated_key_starts_a_new_incarnation() {
        let mut tracker = KeyLifecycleTracker::new();
        tracker.expect_cleanup("position:3");
        tracker.created("position:3", StorageTier::Persistent, 10);
        tracker.deleted("position:3", StorageTier::Persistent, 20);
        // Recreated after cleanup and leaked this time: an orphan again.
        tracker.created("position:3", StorageTier::Persistent, 30);
        tracker.updated("position:3", StorageTier::Persistent, 31);

        let report = tracker.audit();
        let timeline = &report.timelines[0];
        assert_eq!(timeline.incarnations, 2);
        assert_eq!(timeline.state, KeyLifecycleState::Live);
        assert_eq!(timeline.counts.created, 2);
        assert_eq!(timeline.counts.deleted, 1);
        assert_eq!(report.orphan_key_names(), vec!["persistent:position:3"]);
    }

    #[test]
    fn renewal_in_an_earlier_incarnation_does_not_excuse_a_later_one() {
        let mut tracker = KeyLifecycleTracker::new();
        tracker.created("vault", StorageTier::Persistent, 10);
        tracker.ttl_extended("vault", StorageTier::Persistent, 11, 1_000);
        tracker.deleted("vault", StorageTier::Persistent, 12);
        tracker.created("vault", StorageTier::Persistent, 20);
        tracker.updated("vault", StorageTier::Persistent, 21);
        tracker.updated("vault", StorageTier::Persistent, 22);

        let report = tracker.audit();
        assert_eq!(report.unrenewed_key_names(), vec!["persistent:vault"]);
        assert_eq!(report.findings[0].writes, 3);
        // Aggregate counts still show the earlier renewal.
        assert_eq!(report.timelines[0].renewals(), 1);
    }

    #[test]
    fn same_label_in_two_tiers_is_two_timelines() {
        let mut tracker = KeyLifecycleTracker::new();
        tracker.expect_cleanup("shared");
        tracker.created("shared", StorageTier::Persistent, 10);
        tracker.deleted("shared", StorageTier::Persistent, 11);
        tracker.created("shared", StorageTier::Temporary, 10);

        let report = tracker.audit();
        assert_eq!(report.timelines.len(), 2);
        // Deterministic (tier, key) order: persistent before temporary.
        assert_eq!(report.timelines[0].tier, StorageTier::Persistent);
        assert_eq!(report.timelines[1].tier, StorageTier::Temporary);
        // Cleanup expectation is by label, so the live temporary copy leaks.
        assert_eq!(report.orphan_key_names(), vec!["temporary:shared"]);
    }

    #[test]
    fn table_and_markdown_carry_ledger_and_tier_per_transition() {
        let mut tracker = KeyLifecycleTracker::new();
        tracker.expect_cleanup("escrow:7");
        tracker.created_with_ttl("escrow:7", StorageTier::Persistent, 100, 1_000);
        tracker.ttl_extended("escrow:7", StorageTier::Persistent, 140, 5_000);

        let report = tracker.audit();
        let table = report.render_table();
        assert!(
            table.contains("| Key | Tier | State | First ledger |"),
            "{table}"
        );
        assert!(
            table.contains("| escrow:7 | persistent | live | 100 | 140 |"),
            "{table}"
        );
        assert!(
            table.contains("100:created(ttl=1000) -> 140:ttl_extended(ttl=5000)"),
            "{table}"
        );

        let markdown = report.to_markdown();
        assert!(markdown.contains("Orphan keys (expected cleanup, still live): 1"));
        assert!(markdown.contains("[orphan_key] persistent:escrow:7"));
        assert_eq!(report.to_string(), markdown);
    }

    #[test]
    fn json_round_trips_the_report() {
        let mut tracker = KeyLifecycleTracker::new();
        tracker.expect_cleanup("escrow:7");
        tracker.record(
            KeyLifecycleEvent::new(
                "escrow:7",
                StorageTier::Persistent,
                KeyLifecycleEventKind::Created,
                100,
            )
            .with_ttl(1_000),
        );
        tracker.updated("escrow:7", StorageTier::Persistent, 101);
        tracker.updated("escrow:7", StorageTier::Persistent, 102);

        let report = tracker.audit();
        let json = report.to_json();
        assert!(json.contains("\"tier\": \"persistent\""), "{json}");
        assert!(json.contains("\"kind\": \"orphan_key\""), "{json}");
        assert!(json.contains("\"ledger\": 100"), "{json}");
        let decoded: KeyLifecycleReport = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, report);
    }

    #[test]
    fn empty_and_never_created_expectations_are_clean() {
        let mut tracker = KeyLifecycleTracker::default();
        tracker.expect_cleanup("never-created");
        let report = tracker.audit();
        assert!(report.is_clean());
        assert!(report.timelines.is_empty());
        assert_eq!(tracker.expected_cleanup_keys(), vec!["never-created"]);
        assert!(report.render_table().contains("| Key | Tier |"));
        assert!(report.to_markdown().contains("No findings"));
    }

    #[test]
    #[should_panic(expected = "key lifecycle audit found 1 problem(s)")]
    fn assert_clean_panics_with_findings() {
        let mut tracker = KeyLifecycleTracker::new();
        tracker.expect_cleanup("leaked");
        tracker.created("leaked", StorageTier::Persistent, 1);
        tracker.assert_clean();
    }
}
