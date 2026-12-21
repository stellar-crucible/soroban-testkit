//! Event schema capture, persistence, and compatibility checking.
//!
//! Off-chain indexers and wallets break silently when a contract upgrade
//! renames an event topic symbol, changes payload arity, or alters a field's
//! `ScVal` type. [`EventSchemaRegistry`] captures the canonical schema of
//! every event a contract emits during a live `Env` run — topic count and
//! types, plus the data payload's shape, field names and types — and persists
//! it to a versioned JSON file that a repository can commit as a baseline.
//!
//! [`EventCompatibilityChecker`] compares a candidate run against that
//! committed baseline and reports removed topics, type mismatches, missing
//! payload fields, and topic renames. [`CompatMode::BackwardCompatible`]
//! allows additive optional fields (and extra topics) so an upgrade that only
//! adds information is accepted, while [`CompatMode::Strict`] rejects any
//! deviation. [`EventCompatibilityReport::to_markdown`] renders the result as
//! a diff table suitable for a CI pull-request comment.
//!
//! ```rust,no_run
//! use soroban_sdk::{contract, contractimpl, Env, Symbol};
//! use soroban_testkit_core::event_compat::{CompatMode, EventCompatibilityChecker, EventSchemaRegistry};
//!
//! # fn main() {
//! let env = Env::default();
//! // ... run the contract under test ...
//! let registry = EventSchemaRegistry::capture(&env);
//! registry.save(std::path::Path::new("event-schema.json")).unwrap();
//!
//! let baseline = EventSchemaRegistry::load(std::path::Path::new("event-schema.json")).unwrap();
//! let candidate = EventSchemaRegistry::capture(&env);
//! let report = EventCompatibilityChecker::new(CompatMode::BackwardCompatible)
//!     .check(&baseline, &candidate);
//! println!("{}", report.to_markdown());
//! # }
//! ```

use serde::{Deserialize, Serialize};
use soroban_env_host::xdr::ScVal;
use soroban_sdk::testutils::Events as _;
use soroban_sdk::Env;
use std::fmt;

/// Compatibility policy applied when comparing a candidate run against a baseline.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum CompatMode {
    /// Any deviation — added, removed, or changed — is a breaking change.
    #[default]
    Strict,
    /// Additive changes (extra topics, extra optional payload fields) are
    /// accepted; removals and type shifts are still breaking.
    BackwardCompatible,
}

impl CompatMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            CompatMode::Strict => "strict",
            CompatMode::BackwardCompatible => "backward-compatible",
        }
    }
}

/// The canonical type name of an `ScVal`, used in schemas and diffs.
pub fn scval_type_name(value: &ScVal) -> &'static str {
    match value {
        ScVal::Bool(_) => "Bool",
        ScVal::Void => "Void",
        ScVal::Error(_) => "Error",
        ScVal::U32(_) => "U32",
        ScVal::I32(_) => "I32",
        ScVal::U64(_) => "U64",
        ScVal::I64(_) => "I64",
        ScVal::Timepoint(_) => "Timepoint",
        ScVal::Duration(_) => "Duration",
        ScVal::U128(_) => "U128",
        ScVal::I128(_) => "I128",
        ScVal::U256(_) => "U256",
        ScVal::I256(_) => "I256",
        ScVal::Bytes(_) => "Bytes",
        ScVal::String(_) => "String",
        ScVal::Symbol(_) => "Symbol",
        ScVal::Address(_) => "Address",
        ScVal::Vec(_) => "Vec",
        ScVal::Map(_) => "Map",
        ScVal::LedgerKeyContractInstance => "LedgerKeyContractInstance",
        ScVal::LedgerKeyNonce(_) => "LedgerKeyNonce",
        ScVal::ContractInstance(_) => "ContractInstance",
        _ => "Other",
    }
}

/// Schema of a single event topic: its position, its `ScVal` type, and, for
/// symbol topics, the symbol value (so renames are detectable).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventTopicSchema {
    pub index: usize,
    pub scval_type: String,
    pub symbol_value: Option<String>,
}

impl EventTopicSchema {
    fn from_scval(index: usize, value: &ScVal) -> Self {
        let symbol_value = match value {
            ScVal::Symbol(sym) => Some(String::from_utf8_lossy(sym.0.as_slice()).to_string()),
            _ => None,
        };
        Self {
            index,
            scval_type: scval_type_name(value).to_string(),
            symbol_value,
        }
    }
}

/// Schema of a single named field in a map-shaped event payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventFieldSchema {
    pub name: String,
    pub scval_type: String,
}

/// Schema of an event's data payload: its overall shape plus, for maps, the
/// field names and types; for vectors, the element type; for scalars, the type.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventDataSchema {
    pub shape: String,
    pub fields: Vec<EventFieldSchema>,
    pub element_type: Option<String>,
    pub scalar_type: Option<String>,
}

impl EventDataSchema {
    fn from_scval(value: &ScVal) -> Self {
        use soroban_env_host::xdr::ScVal;
        match value {
            ScVal::Map(Some(map)) => {
                let mut fields = Vec::new();
                for entry in map.iter() {
                    let name = match &entry.key {
                        ScVal::Symbol(sym) => String::from_utf8_lossy(sym.0.as_slice()).to_string(),
                        other => format!("{other:?}"),
                    };
                    fields.push(EventFieldSchema {
                        name,
                        scval_type: scval_type_name(&entry.val).to_string(),
                    });
                }
                Self {
                    shape: "map".to_string(),
                    fields,
                    element_type: None,
                    scalar_type: None,
                }
            }
            ScVal::Vec(Some(items)) => {
                let element_type = items.first().map(scval_type_name).map(str::to_string);
                Self {
                    shape: "vec".to_string(),
                    fields: Vec::new(),
                    element_type,
                    scalar_type: None,
                }
            }
            ScVal::Void => Self {
                shape: "void".to_string(),
                fields: Vec::new(),
                element_type: None,
                scalar_type: None,
            },
            other => Self {
                shape: "scalar".to_string(),
                fields: Vec::new(),
                element_type: None,
                scalar_type: Some(scval_type_name(other).to_string()),
            },
        }
    }
}

/// Canonical schema of one emitted event: its topics and its data payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventSchema {
    pub topics: Vec<EventTopicSchema>,
    pub data: EventDataSchema,
}

impl EventSchema {
    fn from_contract_event(event: &soroban_sdk::xdr::ContractEvent) -> Self {
        let soroban_sdk::xdr::ContractEventBody::V0(body) = &event.body;
        let topics: Vec<EventTopicSchema> = body
            .topics
            .iter()
            .enumerate()
            .map(|(i, t)| EventTopicSchema::from_scval(i, t))
            .collect();
        let data = EventDataSchema::from_scval(&body.data);
        Self { topics, data }
    }
}

/// A registry of canonical event schemas captured from a live `Env` run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventSchemaRegistry {
    pub version: u32,
    pub events: Vec<EventSchema>,
}

const REGISTRY_VERSION: u32 = 1;

#[derive(Serialize, Deserialize)]
struct RegistryFile {
    version: u32,
    events: Vec<EventSchema>,
}

/// Why a registry file could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RegistryError {
    Io(String),
    Parse(String),
    UnsupportedVersion { found: u32 },
}

impl fmt::Display for RegistryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RegistryError::Io(reason) => write!(f, "cannot read the registry file: {reason}"),
            RegistryError::Parse(reason) => write!(f, "registry file is not valid: {reason}"),
            RegistryError::UnsupportedVersion { found } => write!(
                f,
                "registry file version {found} is newer than this testkit understands ({REGISTRY_VERSION})"
            ),
        }
    }
}

impl std::error::Error for RegistryError {}

impl EventSchemaRegistry {
    pub fn new() -> Self {
        Self {
            version: REGISTRY_VERSION,
            events: Vec::new(),
        }
    }

    /// Capture the schema of every event emitted during the most recent
    /// invocation in `env`.
    pub fn capture(env: &Env) -> Self {
        let mut registry = Self::new();
        let events = env.events().all();
        for event in events.events() {
            registry
                .events
                .push(EventSchema::from_contract_event(event));
        }
        registry
    }

    /// Capture from an explicit slice of contract events (useful for tests).
    pub fn capture_from_events(events: &[soroban_sdk::xdr::ContractEvent]) -> Self {
        let mut registry = Self::new();
        for event in events {
            registry
                .events
                .push(EventSchema::from_contract_event(event));
        }
        registry
    }

    pub fn load(path: &std::path::Path) -> Result<Self, RegistryError> {
        let text = std::fs::read_to_string(path).map_err(|e| RegistryError::Io(e.to_string()))?;
        Self::parse(&text)
    }

    pub fn parse(text: &str) -> Result<Self, RegistryError> {
        let file: RegistryFile =
            serde_json::from_str(text).map_err(|e| RegistryError::Parse(e.to_string()))?;
        if file.version > REGISTRY_VERSION {
            return Err(RegistryError::UnsupportedVersion {
                found: file.version,
            });
        }
        Ok(Self {
            version: file.version,
            events: file.events,
        })
    }

    pub fn save(&self, path: &std::path::Path) -> Result<(), RegistryError> {
        std::fs::write(path, self.to_json_string().as_bytes())
            .map_err(|e| RegistryError::Io(e.to_string()))
    }

    pub fn to_json_string(&self) -> String {
        let file = RegistryFile {
            version: self.version,
            events: self.events.clone(),
        };
        serde_json::to_string_pretty(&file).unwrap_or_default()
    }

    pub fn len(&self) -> usize {
        self.events.len()
    }

    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }
}

impl Default for EventSchemaRegistry {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------------------
// Compatibility checking
// ---------------------------------------------------------------------------

/// A single change detected between a baseline event and a candidate event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EventChange {
    /// An event present in the baseline is absent from the candidate.
    EventRemoved { event_index: usize },
    /// An event present in the candidate is absent from the baseline.
    EventAdded { event_index: usize },
    /// A topic's symbol value changed (rename).
    TopicRenamed {
        event_index: usize,
        topic_index: usize,
        from: String,
        to: String,
    },
    /// A topic's `ScVal` type changed.
    TopicTypeChanged {
        event_index: usize,
        topic_index: usize,
        from: String,
        to: String,
    },
    /// A topic present in the baseline is absent from the candidate.
    TopicRemoved {
        event_index: usize,
        topic_index: usize,
        topic: String,
    },
    /// A topic present in the candidate is absent from the baseline.
    TopicAdded {
        event_index: usize,
        topic_index: usize,
        topic: String,
    },
    /// A payload field present in the baseline is absent from the candidate.
    FieldMissing {
        event_index: usize,
        field: String,
        expected_type: String,
    },
    /// A payload field's `ScVal` type changed.
    FieldTypeChanged {
        event_index: usize,
        field: String,
        from: String,
        to: String,
    },
    /// A payload field present in the candidate is absent from the baseline.
    FieldAdded {
        event_index: usize,
        field: String,
        field_type: String,
    },
    /// The data payload shape changed (e.g. map -> vec).
    ShapeChanged {
        event_index: usize,
        from: String,
        to: String,
    },
}

impl EventChange {
    pub fn is_breaking(&self, mode: CompatMode) -> bool {
        match self {
            EventChange::EventRemoved { .. }
            | EventChange::TopicRenamed { .. }
            | EventChange::TopicTypeChanged { .. }
            | EventChange::TopicRemoved { .. }
            | EventChange::FieldMissing { .. }
            | EventChange::FieldTypeChanged { .. }
            | EventChange::ShapeChanged { .. } => true,
            EventChange::EventAdded { .. }
            | EventChange::TopicAdded { .. }
            | EventChange::FieldAdded { .. } => match mode {
                CompatMode::Strict => true,
                CompatMode::BackwardCompatible => false,
            },
        }
    }

    pub fn description(&self) -> String {
        match self {
            EventChange::EventRemoved { event_index } => {
                format!("event {} removed", event_index)
            }
            EventChange::EventAdded { event_index } => {
                format!("event {} added", event_index)
            }
            EventChange::TopicRenamed {
                event_index,
                topic_index,
                from,
                to,
            } => format!(
                "event {} topic {} renamed: {} -> {}",
                event_index, topic_index, from, to
            ),
            EventChange::TopicTypeChanged {
                event_index,
                topic_index,
                from,
                to,
            } => format!(
                "event {} topic {} type changed: {} -> {}",
                event_index, topic_index, from, to
            ),
            EventChange::TopicRemoved {
                event_index,
                topic_index,
                topic,
            } => format!(
                "event {} topic {} removed: {}",
                event_index, topic_index, topic
            ),
            EventChange::TopicAdded {
                event_index,
                topic_index,
                topic,
            } => format!(
                "event {} topic {} added: {}",
                event_index, topic_index, topic
            ),
            EventChange::FieldMissing {
                event_index,
                field,
                expected_type,
            } => format!(
                "event {} missing field `{}` (expected {})",
                event_index, field, expected_type
            ),
            EventChange::FieldTypeChanged {
                event_index,
                field,
                from,
                to,
            } => format!(
                "event {} field `{}` type changed: {} -> {}",
                event_index, field, from, to
            ),
            EventChange::FieldAdded {
                event_index,
                field,
                field_type,
            } => format!(
                "event {} field `{}` added ({})",
                event_index, field, field_type
            ),
            EventChange::ShapeChanged {
                event_index,
                from,
                to,
            } => format!(
                "event {} data shape changed: {} -> {}",
                event_index, from, to
            ),
        }
    }
}

/// The result of comparing a baseline registry against a candidate registry.
#[derive(Debug, Clone)]
pub struct EventCompatibilityReport {
    pub mode: CompatMode,
    pub changes: Vec<EventChange>,
    pub baseline_count: usize,
    pub candidate_count: usize,
}

impl EventCompatibilityReport {
    pub fn is_compatible(&self) -> bool {
        !self.changes.iter().any(|c| c.is_breaking(self.mode))
    }

    pub fn breaking_changes(&self) -> Vec<&EventChange> {
        self.changes
            .iter()
            .filter(|c| c.is_breaking(self.mode))
            .collect()
    }

    pub fn to_markdown(&self) -> String {
        let mut md = String::new();
        md.push_str("## Event schema compatibility\n\n");
        md.push_str(&format!(
            "Mode: `{}`. Baseline events: {}, candidate events: {}. Breaking changes: {}.\n\n",
            self.mode.as_str(),
            self.baseline_count,
            self.candidate_count,
            self.breaking_changes().len()
        ));

        if self.changes.is_empty() {
            md.push_str("No schema changes detected.\n");
            return md;
        }

        md.push_str("| Event | Change | Breaking |\n");
        md.push_str("|-------|--------|----------|\n");
        for change in &self.changes {
            let breaking = if change.is_breaking(self.mode) {
                "yes"
            } else {
                "no"
            };
            // Extract event index from the change description by re-deriving.
            let event_idx = match change {
                EventChange::EventRemoved { event_index }
                | EventChange::EventAdded { event_index }
                | EventChange::TopicRenamed { event_index, .. }
                | EventChange::TopicTypeChanged { event_index, .. }
                | EventChange::TopicRemoved { event_index, .. }
                | EventChange::TopicAdded { event_index, .. }
                | EventChange::FieldMissing { event_index, .. }
                | EventChange::FieldTypeChanged { event_index, .. }
                | EventChange::FieldAdded { event_index, .. }
                | EventChange::ShapeChanged { event_index, .. } => *event_index,
            };
            md.push_str(&format!(
                "| {} | {} | {} |\n",
                event_idx,
                change.description(),
                breaking
            ));
        }
        md
    }
}

/// Compares a candidate [`EventSchemaRegistry`] against a committed baseline.
#[derive(Debug, Clone)]
pub struct EventCompatibilityChecker {
    mode: CompatMode,
}

impl EventCompatibilityChecker {
    pub fn new(mode: CompatMode) -> Self {
        Self { mode }
    }

    pub fn mode(&self) -> CompatMode {
        self.mode
    }

    pub fn check(
        &self,
        baseline: &EventSchemaRegistry,
        candidate: &EventSchemaRegistry,
    ) -> EventCompatibilityReport {
        let mut changes = Vec::new();

        let n = baseline.events.len().max(candidate.events.len());
        for i in 0..n {
            match (baseline.events.get(i), candidate.events.get(i)) {
                (Some(b), Some(c)) => {
                    diff_event(i, b, c, &mut changes);
                }
                (Some(_), None) => {
                    changes.push(EventChange::EventRemoved { event_index: i });
                }
                (None, Some(_)) => {
                    changes.push(EventChange::EventAdded { event_index: i });
                }
                (None, None) => {}
            }
        }

        EventCompatibilityReport {
            mode: self.mode,
            changes,
            baseline_count: baseline.events.len(),
            candidate_count: candidate.events.len(),
        }
    }
}

fn diff_event(
    index: usize,
    baseline: &EventSchema,
    candidate: &EventSchema,
    changes: &mut Vec<EventChange>,
) {
    // Topics
    let bt = &baseline.topics;
    let ct = &candidate.topics;

    let topic_count = bt.len().max(ct.len());
    for ti in 0..topic_count {
        match (bt.get(ti), ct.get(ti)) {
            (Some(b), Some(c)) => {
                // Check rename (symbol value change)
                if b.symbol_value.is_some()
                    && c.symbol_value.is_some()
                    && b.symbol_value != c.symbol_value
                {
                    changes.push(EventChange::TopicRenamed {
                        event_index: index,
                        topic_index: ti,
                        from: b.symbol_value.clone().unwrap(),
                        to: c.symbol_value.clone().unwrap(),
                    });
                }
                // Check type change
                if b.scval_type != c.scval_type {
                    changes.push(EventChange::TopicTypeChanged {
                        event_index: index,
                        topic_index: ti,
                        from: b.scval_type.clone(),
                        to: c.scval_type.clone(),
                    });
                }
            }
            (Some(b), None) => {
                changes.push(EventChange::TopicRemoved {
                    event_index: index,
                    topic_index: ti,
                    topic: b
                        .symbol_value
                        .clone()
                        .unwrap_or_else(|| b.scval_type.clone()),
                });
            }
            (None, Some(c)) => {
                changes.push(EventChange::TopicAdded {
                    event_index: index,
                    topic_index: ti,
                    topic: c
                        .symbol_value
                        .clone()
                        .unwrap_or_else(|| c.scval_type.clone()),
                });
            }
            (None, None) => {}
        }
    }

    // Data shape
    if baseline.data.shape != candidate.data.shape {
        changes.push(EventChange::ShapeChanged {
            event_index: index,
            from: baseline.data.shape.clone(),
            to: candidate.data.shape.clone(),
        });
    } else if baseline.data.shape == "map" {
        // Compare fields
        let bf = &baseline.data.fields;
        let cf = &candidate.data.fields;

        // Missing fields (in baseline but not in candidate)
        for bfield in bf {
            match cf.iter().find(|f| f.name == bfield.name) {
                None => {
                    changes.push(EventChange::FieldMissing {
                        event_index: index,
                        field: bfield.name.clone(),
                        expected_type: bfield.scval_type.clone(),
                    });
                }
                Some(cfield) => {
                    if bfield.scval_type != cfield.scval_type {
                        changes.push(EventChange::FieldTypeChanged {
                            event_index: index,
                            field: bfield.name.clone(),
                            from: bfield.scval_type.clone(),
                            to: cfield.scval_type.clone(),
                        });
                    }
                }
            }
        }

        // Added fields (in candidate but not in baseline)
        for cfield in cf {
            if !bf.iter().any(|f| f.name == cfield.name) {
                changes.push(EventChange::FieldAdded {
                    event_index: index,
                    field: cfield.name.clone(),
                    field_type: cfield.scval_type.clone(),
                });
            }
        }
    } else if baseline.data.shape == "vec"
        && baseline.data.element_type != candidate.data.element_type
    {
        if let (Some(from), Some(to)) = (&baseline.data.element_type, &candidate.data.element_type)
        {
            changes.push(EventChange::FieldTypeChanged {
                event_index: index,
                field: "<element>".to_string(),
                from: from.clone(),
                to: to.clone(),
            });
        }
    } else if baseline.data.shape == "scalar"
        && baseline.data.scalar_type != candidate.data.scalar_type
    {
        if let (Some(from), Some(to)) = (&baseline.data.scalar_type, &candidate.data.scalar_type) {
            changes.push(EventChange::FieldTypeChanged {
                event_index: index,
                field: "<value>".to_string(),
                from: from.clone(),
                to: to.clone(),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use soroban_sdk::testutils::Address as _;
    use soroban_sdk::{contract, contractevent, contractimpl, Env};

    #[contractevent(topics = ["Transfer"])]
    #[derive(Clone, Debug, PartialEq)]
    pub struct TransferEvent {
        pub from: soroban_sdk::Address,
        pub to: soroban_sdk::Address,
        pub amount: i128,
    }

    #[contract]
    pub struct Emitter;

    #[contractimpl]
    impl Emitter {
        pub fn emit_transfer(
            env: Env,
            from: soroban_sdk::Address,
            to: soroban_sdk::Address,
            amount: i128,
        ) {
            TransferEvent { from, to, amount }.publish(&env);
        }
    }

    fn setup_env() -> (Env, soroban_sdk::Address) {
        let env = Env::default();
        let id = env.register(Emitter, ());
        (env, id)
    }

    #[test]
    fn identical_schemas_produce_no_changes() {
        let (env, id) = setup_env();
        let client = EmitterClient::new(&env, &id);
        client.emit_transfer(
            &soroban_sdk::Address::generate(&env),
            &soroban_sdk::Address::generate(&env),
            &100,
        );
        let baseline = EventSchemaRegistry::capture(&env);

        // Re-run same call
        client.emit_transfer(
            &soroban_sdk::Address::generate(&env),
            &soroban_sdk::Address::generate(&env),
            &200,
        );
        let candidate = EventSchemaRegistry::capture(&env);

        let report =
            EventCompatibilityChecker::new(CompatMode::Strict).check(&baseline, &candidate);
        assert!(report.is_compatible());
        assert!(report.changes.is_empty());
    }

    #[test]
    fn topic_rename_is_detected() {
        // Build baseline manually
        let mut baseline = EventSchemaRegistry::new();
        baseline.events.push(EventSchema {
            topics: vec![EventTopicSchema {
                index: 0,
                scval_type: "Symbol".to_string(),
                symbol_value: Some("Transfer".to_string()),
            }],
            data: EventDataSchema {
                shape: "map".to_string(),
                fields: vec![],
                element_type: None,
                scalar_type: None,
            },
        });

        let mut candidate = EventSchemaRegistry::new();
        candidate.events.push(EventSchema {
            topics: vec![EventTopicSchema {
                index: 0,
                scval_type: "Symbol".to_string(),
                symbol_value: Some("Transferred".to_string()),
            }],
            data: EventDataSchema {
                shape: "map".to_string(),
                fields: vec![],
                element_type: None,
                scalar_type: None,
            },
        });

        let report =
            EventCompatibilityChecker::new(CompatMode::Strict).check(&baseline, &candidate);
        assert!(!report.is_compatible());
        assert!(report
            .changes
            .iter()
            .any(|c| matches!(c, EventChange::TopicRenamed { .. })));
    }

    #[test]
    fn missing_field_is_detected() {
        let mut baseline = EventSchemaRegistry::new();
        baseline.events.push(EventSchema {
            topics: vec![],
            data: EventDataSchema {
                shape: "map".to_string(),
                fields: vec![
                    EventFieldSchema {
                        name: "amount".to_string(),
                        scval_type: "I128".to_string(),
                    },
                    EventFieldSchema {
                        name: "recipient".to_string(),
                        scval_type: "Address".to_string(),
                    },
                ],
                element_type: None,
                scalar_type: None,
            },
        });

        let mut candidate = EventSchemaRegistry::new();
        candidate.events.push(EventSchema {
            topics: vec![],
            data: EventDataSchema {
                shape: "map".to_string(),
                fields: vec![EventFieldSchema {
                    name: "amount".to_string(),
                    scval_type: "I128".to_string(),
                }],
                element_type: None,
                scalar_type: None,
            },
        });

        let report =
            EventCompatibilityChecker::new(CompatMode::Strict).check(&baseline, &candidate);
        assert!(!report.is_compatible());
        assert!(report
            .changes
            .iter()
            .any(|c| matches!(c, EventChange::FieldMissing { field, .. } if field == "recipient")));
    }

    #[test]
    fn type_shift_is_detected() {
        let mut baseline = EventSchemaRegistry::new();
        baseline.events.push(EventSchema {
            topics: vec![],
            data: EventDataSchema {
                shape: "map".to_string(),
                fields: vec![EventFieldSchema {
                    name: "amount".to_string(),
                    scval_type: "I128".to_string(),
                }],
                element_type: None,
                scalar_type: None,
            },
        });

        let mut candidate = EventSchemaRegistry::new();
        candidate.events.push(EventSchema {
            topics: vec![],
            data: EventDataSchema {
                shape: "map".to_string(),
                fields: vec![EventFieldSchema {
                    name: "amount".to_string(),
                    scval_type: "U128".to_string(),
                }],
                element_type: None,
                scalar_type: None,
            },
        });

        let report =
            EventCompatibilityChecker::new(CompatMode::Strict).check(&baseline, &candidate);
        assert!(!report.is_compatible());
        assert!(report.changes.iter().any(
            |c| matches!(c, EventChange::FieldTypeChanged { field, .. } if field == "amount")
        ));
    }

    #[test]
    fn additive_fields_allowed_in_backward_compat_mode() {
        let mut baseline = EventSchemaRegistry::new();
        baseline.events.push(EventSchema {
            topics: vec![],
            data: EventDataSchema {
                shape: "map".to_string(),
                fields: vec![EventFieldSchema {
                    name: "amount".to_string(),
                    scval_type: "I128".to_string(),
                }],
                element_type: None,
                scalar_type: None,
            },
        });

        let mut candidate = EventSchemaRegistry::new();
        candidate.events.push(EventSchema {
            topics: vec![],
            data: EventDataSchema {
                shape: "map".to_string(),
                fields: vec![
                    EventFieldSchema {
                        name: "amount".to_string(),
                        scval_type: "I128".to_string(),
                    },
                    EventFieldSchema {
                        name: "memo".to_string(),
                        scval_type: "String".to_string(),
                    },
                ],
                element_type: None,
                scalar_type: None,
            },
        });

        // Strict mode: breaking
        let strict =
            EventCompatibilityChecker::new(CompatMode::Strict).check(&baseline, &candidate);
        assert!(!strict.is_compatible());

        // Backward compat: allowed
        let compat = EventCompatibilityChecker::new(CompatMode::BackwardCompatible)
            .check(&baseline, &candidate);
        assert!(compat.is_compatible());
    }

    #[test]
    fn json_round_trip() {
        let mut registry = EventSchemaRegistry::new();
        registry.events.push(EventSchema {
            topics: vec![EventTopicSchema {
                index: 0,
                scval_type: "Symbol".to_string(),
                symbol_value: Some("Ping".to_string()),
            }],
            data: EventDataSchema {
                shape: "scalar".to_string(),
                fields: vec![],
                element_type: None,
                scalar_type: Some("U32".to_string()),
            },
        });

        let text = registry.to_json_string();
        let loaded = EventSchemaRegistry::parse(&text).unwrap();
        assert_eq!(loaded, registry);
    }

    #[test]
    fn markdown_output_contains_table() {
        let mut baseline = EventSchemaRegistry::new();
        baseline.events.push(EventSchema {
            topics: vec![],
            data: EventDataSchema {
                shape: "map".to_string(),
                fields: vec![],
                element_type: None,
                scalar_type: None,
            },
        });

        let mut candidate = EventSchemaRegistry::new();
        candidate.events.push(EventSchema {
            topics: vec![],
            data: EventDataSchema {
                shape: "map".to_string(),
                fields: vec![],
                element_type: None,
                scalar_type: None,
            },
        });

        // Add a change by making them differ
        let mut candidate2 = EventSchemaRegistry::new();
        candidate2.events.push(EventSchema {
            topics: vec![],
            data: EventDataSchema {
                shape: "vec".to_string(),
                fields: vec![],
                element_type: None,
                scalar_type: None,
            },
        });

        let report =
            EventCompatibilityChecker::new(CompatMode::Strict).check(&baseline, &candidate2);
        let md = report.to_markdown();
        assert!(md.contains("Event schema compatibility"));
        assert!(md.contains("| Event | Change | Breaking |"));
    }
}
