//! Backwards-compatibility auditing of a contract's published interface.
//!
//! Every Soroban contract carries its interface as a stream of `ScSpecEntry`
//! XDR in the `contractspecv0` Wasm section. [`ContractSpecSnapshot`] decodes
//! that stream into a form that can be committed as JSON, and
//! [`SpecCompatibilityAuditor`] compares two of them and classifies every
//! difference:
//!
//! - [`SpecChangeClass::Breaking`]: an existing caller, or data already in
//!   storage, stops working. Removed functions, changed parameters or return
//!   types, any change to a struct's fields, removed or retyped union cases,
//!   removed or renumbered enum and error codes, and changed events.
//! - [`SpecChangeClass::Additive`]: something new that nothing existing uses,
//!   such as a function, a type, or a further enum variant.
//! - [`SpecChangeClass::Cosmetic`]: documentation, parameter names (arguments
//!   are positional) and the order of union cases (they are encoded by name).
//!
//! An added variant is `Additive` because existing encodings keep their
//! meaning. A caller that matches exhaustively on a returned enum still has to
//! be rebuilt before it can read the new variant.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use serde::{Deserialize, Serialize};
use soroban_sdk::xdr::{
    Limited, Limits, ReadXdr, ScSpecEntry, ScSpecEventDataFormat, ScSpecEventParamLocationV0,
    ScSpecTypeDef, ScSpecUdtUnionCaseV0,
};

use crate::wasm::{read_name, read_var_u32};

/// Name of the custom Wasm section that holds the contract spec.
pub const CONTRACT_SPEC_SECTION_NAME: &str = "contractspecv0";

const SPEC_SNAPSHOT_VERSION: u32 = 1;

/// Nesting allowed while decoding, matching the SDK's own spec limits.
const MAX_XDR_DEPTH: u32 = 500;

/// Why a spec could not be read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SpecDiffError {
    Xdr(String),
    Wasm(String),
    /// The module has no `contractspecv0` section.
    MissingSpec,
    Json(String),
    UnsupportedVersion {
        found: u32,
    },
}

impl std::fmt::Display for SpecDiffError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SpecDiffError::Xdr(reason) => write!(f, "contract spec XDR is not valid: {reason}"),
            SpecDiffError::Wasm(reason) => write!(f, "cannot read the Wasm module: {reason}"),
            SpecDiffError::MissingSpec => {
                write!(f, "the module has no {CONTRACT_SPEC_SECTION_NAME} section")
            }
            SpecDiffError::Json(reason) => write!(f, "spec snapshot is not valid: {reason}"),
            SpecDiffError::UnsupportedVersion { found } => write!(
                f,
                "spec snapshot version {found} is not supported (expected {SPEC_SNAPSHOT_VERSION})"
            ),
        }
    }
}

impl std::error::Error for SpecDiffError {}

/// A named, typed slot: a parameter or a struct field.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpecField {
    pub name: String,
    #[serde(rename = "type")]
    pub type_name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub doc: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpecFunction {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub doc: String,
    pub params: Vec<SpecField>,
    /// `Void` when the function returns nothing.
    pub returns: String,
}

/// One union case and its payload types.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpecCase {
    pub name: String,
    pub payload: Vec<String>,
}

/// One integer enum or error variant.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpecVariant {
    pub name: String,
    pub value: u32,
}

/// The shape of a user-defined type.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SpecTypeShape {
    Struct { fields: Vec<SpecField> },
    Union { cases: Vec<SpecCase> },
    Enum { variants: Vec<SpecVariant> },
    ErrorEnum { variants: Vec<SpecVariant> },
}

impl SpecTypeShape {
    fn kind(&self) -> &'static str {
        match self {
            SpecTypeShape::Struct { .. } => "struct",
            SpecTypeShape::Union { .. } => "union",
            SpecTypeShape::Enum { .. } => "enum",
            SpecTypeShape::ErrorEnum { .. } => "error enum",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpecType {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub doc: String,
    #[serde(flatten)]
    pub shape: SpecTypeShape,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpecEvent {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub doc: String,
    pub prefix_topics: Vec<String>,
    /// Parameters carried as topics, in topic order.
    pub topics: Vec<SpecField>,
    /// Parameters carried in the data payload.
    pub data: Vec<SpecField>,
    pub data_format: String,
}

/// A contract's interface in a form that can be stored and compared.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContractSpecSnapshot {
    version: u32,
    pub functions: BTreeMap<String, SpecFunction>,
    pub types: BTreeMap<String, SpecType>,
    pub events: BTreeMap<String, SpecEvent>,
}

impl ContractSpecSnapshot {
    pub fn from_entries(entries: impl IntoIterator<Item = ScSpecEntry>) -> Self {
        let mut snapshot = Self {
            version: SPEC_SNAPSHOT_VERSION,
            ..Self::default()
        };
        for entry in entries {
            snapshot.insert(entry);
        }
        snapshot
    }

    /// Decode a stream of `ScSpecEntry` XDR, the content of `contractspecv0`.
    pub fn from_xdr(bytes: &[u8]) -> Result<Self, SpecDiffError> {
        let limits = Limits {
            depth: MAX_XDR_DEPTH,
            len: bytes.len(),
        };
        let mut reader = Limited::new(std::io::Cursor::new(bytes), limits);
        let entries = ScSpecEntry::read_xdr_iter(&mut reader)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| SpecDiffError::Xdr(error.to_string()))?;
        Ok(Self::from_entries(entries))
    }

    /// Read the spec out of a compiled contract.
    pub fn from_wasm(wasm: &[u8]) -> Result<Self, SpecDiffError> {
        let invalid = |reason: &str| SpecDiffError::Wasm(reason.to_string());
        if !wasm.starts_with(b"\0asm\x01\0\0\0") {
            return Err(invalid("not a version 1 Wasm module"));
        }
        let mut spec: Option<Vec<u8>> = None;
        let mut cursor = 8;
        while cursor < wasm.len() {
            let id = wasm[cursor];
            cursor += 1;
            let len = read_var_u32(wasm, &mut cursor)
                .map_err(|error| SpecDiffError::Wasm(error.to_string()))?
                as usize;
            let payload = cursor
                .checked_add(len)
                .and_then(|end| wasm.get(cursor..end))
                .ok_or_else(|| invalid("a section runs past the end of the module"))?;
            cursor += len;
            if id != 0 {
                continue;
            }
            let (name, start) =
                read_name(payload).map_err(|error| SpecDiffError::Wasm(error.to_string()))?;
            if name == CONTRACT_SPEC_SECTION_NAME {
                spec.get_or_insert_default()
                    .extend_from_slice(&payload[start..]);
            }
        }
        Self::from_xdr(&spec.ok_or(SpecDiffError::MissingSpec)?)
    }

    pub fn to_json_string(&self) -> Result<String, SpecDiffError> {
        serde_json::to_string_pretty(self).map_err(|error| SpecDiffError::Json(error.to_string()))
    }

    pub fn from_json_str(text: &str) -> Result<Self, SpecDiffError> {
        let snapshot: Self =
            serde_json::from_str(text).map_err(|error| SpecDiffError::Json(error.to_string()))?;
        if snapshot.version != SPEC_SNAPSHOT_VERSION {
            return Err(SpecDiffError::UnsupportedVersion {
                found: snapshot.version,
            });
        }
        Ok(snapshot)
    }

    fn insert(&mut self, entry: ScSpecEntry) {
        let (name, doc, shape) = match entry {
            ScSpecEntry::FunctionV0(function) => {
                self.functions.insert(
                    function.name.0.to_utf8_string_lossy(),
                    SpecFunction {
                        doc: function.doc.to_utf8_string_lossy(),
                        params: function
                            .inputs
                            .iter()
                            .map(|input| SpecField {
                                name: input.name.to_utf8_string_lossy(),
                                type_name: type_name(&input.type_),
                                doc: input.doc.to_utf8_string_lossy(),
                            })
                            .collect(),
                        returns: function
                            .outputs
                            .first()
                            .map_or_else(|| "Void".to_string(), type_name),
                    },
                );
                return;
            }
            ScSpecEntry::EventV0(event) => {
                let params = |location: ScSpecEventParamLocationV0| {
                    event
                        .params
                        .iter()
                        .filter(|param| param.location == location)
                        .map(|param| SpecField {
                            name: param.name.to_utf8_string_lossy(),
                            type_name: type_name(&param.type_),
                            doc: param.doc.to_utf8_string_lossy(),
                        })
                        .collect()
                };
                self.events.insert(
                    event.name.0.to_utf8_string_lossy(),
                    SpecEvent {
                        doc: event.doc.to_utf8_string_lossy(),
                        prefix_topics: event
                            .prefix_topics
                            .iter()
                            .map(|topic| topic.0.to_utf8_string_lossy())
                            .collect(),
                        topics: params(ScSpecEventParamLocationV0::TopicList),
                        data: params(ScSpecEventParamLocationV0::Data),
                        data_format: match event.data_format {
                            ScSpecEventDataFormat::SingleValue => "single value",
                            ScSpecEventDataFormat::Vec => "vec",
                            ScSpecEventDataFormat::Map => "map",
                        }
                        .to_string(),
                    },
                );
                return;
            }
            ScSpecEntry::UdtStructV0(udt) => (
                udt.name.to_utf8_string_lossy(),
                udt.doc.to_utf8_string_lossy(),
                SpecTypeShape::Struct {
                    fields: udt
                        .fields
                        .iter()
                        .map(|field| SpecField {
                            name: field.name.to_utf8_string_lossy(),
                            type_name: type_name(&field.type_),
                            doc: field.doc.to_utf8_string_lossy(),
                        })
                        .collect(),
                },
            ),
            ScSpecEntry::UdtUnionV0(udt) => (
                udt.name.to_utf8_string_lossy(),
                udt.doc.to_utf8_string_lossy(),
                SpecTypeShape::Union {
                    cases: udt
                        .cases
                        .iter()
                        .map(|case| match case {
                            ScSpecUdtUnionCaseV0::VoidV0(case) => SpecCase {
                                name: case.name.to_utf8_string_lossy(),
                                payload: Vec::new(),
                            },
                            ScSpecUdtUnionCaseV0::TupleV0(case) => SpecCase {
                                name: case.name.to_utf8_string_lossy(),
                                payload: case.type_.iter().map(type_name).collect(),
                            },
                        })
                        .collect(),
                },
            ),
            ScSpecEntry::UdtEnumV0(udt) => (
                udt.name.to_utf8_string_lossy(),
                udt.doc.to_utf8_string_lossy(),
                SpecTypeShape::Enum {
                    variants: udt
                        .cases
                        .iter()
                        .map(|case| SpecVariant {
                            name: case.name.to_utf8_string_lossy(),
                            value: case.value,
                        })
                        .collect(),
                },
            ),
            ScSpecEntry::UdtErrorEnumV0(udt) => (
                udt.name.to_utf8_string_lossy(),
                udt.doc.to_utf8_string_lossy(),
                SpecTypeShape::ErrorEnum {
                    variants: udt
                        .cases
                        .iter()
                        .map(|case| SpecVariant {
                            name: case.name.to_utf8_string_lossy(),
                            value: case.value,
                        })
                        .collect(),
                },
            ),
        };
        self.types.insert(name, SpecType { doc, shape });
    }
}

/// How a difference affects existing integrators. Ordered most severe first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum SpecChangeClass {
    Breaking,
    Additive,
    Cosmetic,
}

impl SpecChangeClass {
    pub fn as_str(&self) -> &'static str {
        match self {
            SpecChangeClass::Breaking => "Breaking",
            SpecChangeClass::Additive => "Additive",
            SpecChangeClass::Cosmetic => "Cosmetic",
        }
    }
}

/// One difference between two specs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpecFinding {
    pub class: SpecChangeClass,
    /// What changed, e.g. ``fn transfer`` or `error enum Error::NotFound`.
    pub subject: String,
    pub detail: String,
    /// The baseline side, when there is one.
    pub baseline: Option<String>,
    /// The candidate side, when there is one.
    pub candidate: Option<String>,
}

/// Compares contract specs.
#[derive(Clone, Copy, Debug, Default)]
pub struct SpecCompatibilityAuditor;

impl SpecCompatibilityAuditor {
    pub fn new() -> Self {
        Self
    }

    /// Compare two spec XDR streams.
    pub fn audit_xdr(
        &self,
        baseline: &[u8],
        candidate: &[u8],
    ) -> Result<SpecCompatibilityReport, SpecDiffError> {
        Ok(self.audit(
            &ContractSpecSnapshot::from_xdr(baseline)?,
            &ContractSpecSnapshot::from_xdr(candidate)?,
        ))
    }

    /// Compare the specs embedded in two compiled contracts.
    pub fn audit_wasm(
        &self,
        baseline: &[u8],
        candidate: &[u8],
    ) -> Result<SpecCompatibilityReport, SpecDiffError> {
        Ok(self.audit(
            &ContractSpecSnapshot::from_wasm(baseline)?,
            &ContractSpecSnapshot::from_wasm(candidate)?,
        ))
    }

    pub fn audit(
        &self,
        baseline: &ContractSpecSnapshot,
        candidate: &ContractSpecSnapshot,
    ) -> SpecCompatibilityReport {
        let mut findings = Findings::default();
        findings.compare_maps(
            &baseline.functions,
            &candidate.functions,
            |name, _| format!("fn {name}"),
            signature,
            compare_functions,
        );
        findings.compare_maps(
            &baseline.types,
            &candidate.types,
            |name, udt| format!("{} {name}", udt.shape.kind()),
            |udt| udt.shape.kind().to_string(),
            compare_types,
        );
        findings.compare_maps(
            &baseline.events,
            &candidate.events,
            |name, _| format!("event {name}"),
            event_shape,
            compare_events,
        );
        let mut findings = findings.0;
        // Stable: within a class, findings keep function, type, event order.
        findings.sort_by_key(|finding| finding.class);
        SpecCompatibilityReport { findings }
    }
}

/// Every difference found, breaking changes first.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpecCompatibilityReport {
    pub findings: Vec<SpecFinding>,
}

impl SpecCompatibilityReport {
    /// Whether existing integrators keep working.
    pub fn is_compatible(&self) -> bool {
        self.count(SpecChangeClass::Breaking) == 0
    }

    /// Whether the two specs are the same, documentation included.
    pub fn is_identical(&self) -> bool {
        self.findings.is_empty()
    }

    pub fn with_class(&self, class: SpecChangeClass) -> impl Iterator<Item = &SpecFinding> {
        self.findings
            .iter()
            .filter(move |finding| finding.class == class)
    }

    pub fn count(&self, class: SpecChangeClass) -> usize {
        self.with_class(class).count()
    }

    pub fn to_json_string(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }

    /// A summary and one table row per finding, for a pull request comment.
    pub fn to_markdown(&self) -> String {
        let mut out = format!(
            "### Contract spec compatibility: {}\n\n",
            if self.is_compatible() {
                "compatible"
            } else {
                "BREAKING"
            }
        );
        if self.is_identical() {
            out.push_str("No differences.\n");
            return out;
        }
        let _ = writeln!(
            out,
            "{} breaking, {} additive, {} cosmetic\n\n\
             | Class | Subject | Change | Baseline | Candidate |\n\
             |-------|---------|--------|----------|-----------|",
            self.count(SpecChangeClass::Breaking),
            self.count(SpecChangeClass::Additive),
            self.count(SpecChangeClass::Cosmetic),
        );
        let code = |side: &Option<String>| {
            side.as_ref()
                .map_or_else(|| "-".to_string(), |text| format!("`{}`", cell(text)))
        };
        for finding in &self.findings {
            let _ = writeln!(
                out,
                "| {} | `{}` | {} | {} | {} |",
                finding.class.as_str(),
                cell(&finding.subject),
                cell(&finding.detail),
                code(&finding.baseline),
                code(&finding.candidate)
            );
        }
        out
    }

    /// Fail the test when the candidate breaks existing integrators.
    #[track_caller]
    pub fn assert_compatible(&self) {
        assert!(self.is_compatible(), "{}", self.to_markdown());
    }
}

#[derive(Default)]
struct Findings(Vec<SpecFinding>);

impl Findings {
    fn push(
        &mut self,
        class: SpecChangeClass,
        subject: impl Into<String>,
        detail: impl Into<String>,
        baseline: Option<String>,
        candidate: Option<String>,
    ) {
        self.0.push(SpecFinding {
            class,
            subject: subject.into(),
            detail: detail.into(),
            baseline,
            candidate,
        });
    }

    /// Report removed and added names, and hand names on both sides to `both`.
    fn compare_maps<T>(
        &mut self,
        baseline: &BTreeMap<String, T>,
        candidate: &BTreeMap<String, T>,
        subject: impl Fn(&str, &T) -> String,
        render: impl Fn(&T) -> String,
        both: impl Fn(&mut Findings, &str, &T, &T),
    ) {
        for (name, was) in baseline {
            let subject = subject(name, was);
            match candidate.get(name) {
                Some(now) => both(self, &subject, was, now),
                None => self.push(
                    SpecChangeClass::Breaking,
                    subject,
                    "removed",
                    Some(render(was)),
                    None,
                ),
            }
        }
        for (name, now) in candidate {
            if !baseline.contains_key(name) {
                self.push(
                    SpecChangeClass::Additive,
                    subject(name, now),
                    "added",
                    None,
                    Some(render(now)),
                );
            }
        }
    }

    fn doc(&mut self, subject: &str, was: &str, now: &str) {
        if was != now {
            self.push(
                SpecChangeClass::Cosmetic,
                subject,
                "documentation changed",
                None,
                None,
            );
        }
    }
}

fn compare_functions(out: &mut Findings, subject: &str, was: &SpecFunction, now: &SpecFunction) {
    use SpecChangeClass::{Breaking, Cosmetic};
    if was.params.len() != now.params.len() {
        out.push(
            Breaking,
            subject,
            format!(
                "parameter count changed from {} to {}",
                was.params.len(),
                now.params.len()
            ),
            Some(signature(was)),
            Some(signature(now)),
        );
    } else {
        for (index, (a, b)) in was.params.iter().zip(&now.params).enumerate() {
            if a.type_name != b.type_name {
                out.push(
                    Breaking,
                    subject,
                    format!("type of parameter {index} changed"),
                    Some(field(a)),
                    Some(field(b)),
                );
            } else if a.name != b.name {
                out.push(
                    Cosmetic,
                    subject,
                    format!("parameter {index} renamed"),
                    Some(a.name.clone()),
                    Some(b.name.clone()),
                );
            }
        }
    }
    if was.returns != now.returns {
        out.push(
            Breaking,
            subject,
            "return type changed",
            Some(was.returns.clone()),
            Some(now.returns.clone()),
        );
    }
    let docs = |function: &SpecFunction| {
        let mut text = vec![function.doc.clone()];
        text.extend(function.params.iter().map(|param| param.doc.clone()));
        text
    };
    // Parameter docs only line up while the arity does.
    if was.doc != now.doc || (was.params.len() == now.params.len() && docs(was) != docs(now)) {
        out.push(Cosmetic, subject, "documentation changed", None, None);
    }
}

fn compare_types(out: &mut Findings, subject: &str, was: &SpecType, now: &SpecType) {
    match (&was.shape, &now.shape) {
        (SpecTypeShape::Struct { fields: a }, SpecTypeShape::Struct { fields: b }) => {
            compare_fields(out, subject, a, b);
        }
        (SpecTypeShape::Union { cases: a }, SpecTypeShape::Union { cases: b }) => {
            compare_cases(out, subject, a, b);
        }
        (SpecTypeShape::Enum { variants: a }, SpecTypeShape::Enum { variants: b })
        | (SpecTypeShape::ErrorEnum { variants: a }, SpecTypeShape::ErrorEnum { variants: b }) => {
            compare_variants(out, subject, a, b);
        }
        (a, b) => out.push(
            SpecChangeClass::Breaking,
            subject,
            "kind of type changed",
            Some(a.kind().to_string()),
            Some(b.kind().to_string()),
        ),
    }
    out.doc(subject, &was.doc, &now.doc);
}

/// Struct fields are strict in both directions: decoding needs exactly the
/// declared fields, so an added one breaks stored values and old callers too.
fn compare_fields(out: &mut Findings, subject: &str, was: &[SpecField], now: &[SpecField]) {
    use SpecChangeClass::{Breaking, Cosmetic};
    for a in was {
        let subject = format!("{subject}.{}", a.name);
        match now.iter().find(|b| b.name == a.name) {
            None => out.push(Breaking, subject, "field removed", Some(field(a)), None),
            Some(b) if a.type_name != b.type_name => out.push(
                Breaking,
                subject,
                "field type changed",
                Some(a.type_name.clone()),
                Some(b.type_name.clone()),
            ),
            Some(b) if a.doc != b.doc => {
                out.push(Cosmetic, subject, "documentation changed", None, None);
            }
            Some(_) => {}
        }
    }
    for b in now {
        if !was.iter().any(|a| a.name == b.name) {
            out.push(
                Breaking,
                format!("{subject}.{}", b.name),
                "field added",
                None,
                Some(field(b)),
            );
        }
    }
    let (a, b) = shared_order(
        was.iter().map(|field| field.name.as_str()),
        now.iter().map(|field| field.name.as_str()),
    );
    if a != b {
        out.push(
            Breaking,
            subject,
            "fields reordered",
            Some(a.join(", ")),
            Some(b.join(", ")),
        );
    }
}

fn compare_cases(out: &mut Findings, subject: &str, was: &[SpecCase], now: &[SpecCase]) {
    use SpecChangeClass::{Additive, Breaking, Cosmetic};
    let payload = |case: &SpecCase| format!("{}({})", case.name, case.payload.join(", "));
    for a in was {
        let subject = format!("{subject}::{}", a.name);
        match now.iter().find(|b| b.name == a.name) {
            None => out.push(Breaking, subject, "case removed", Some(payload(a)), None),
            Some(b) if a.payload != b.payload => out.push(
                Breaking,
                subject,
                "case payload changed",
                Some(payload(a)),
                Some(payload(b)),
            ),
            Some(_) => {}
        }
    }
    for b in now {
        if !was.iter().any(|a| a.name == b.name) {
            out.push(
                Additive,
                format!("{subject}::{}", b.name),
                "case added",
                None,
                Some(payload(b)),
            );
        }
    }
    let (a, b) = shared_order(
        was.iter().map(|case| case.name.as_str()),
        now.iter().map(|case| case.name.as_str()),
    );
    if a != b {
        out.push(
            Cosmetic,
            subject,
            "cases reordered",
            Some(a.join(", ")),
            Some(b.join(", ")),
        );
    }
}

fn compare_variants(out: &mut Findings, subject: &str, was: &[SpecVariant], now: &[SpecVariant]) {
    use SpecChangeClass::{Additive, Breaking};
    for a in was {
        let subject = format!("{subject}::{}", a.name);
        match now.iter().find(|b| b.name == a.name) {
            None => {
                let detail = match now.iter().find(|b| b.value == a.value) {
                    Some(b) => format!("variant removed and its value reused by {}", b.name),
                    None => "variant removed".to_string(),
                };
                out.push(Breaking, subject, detail, Some(a.value.to_string()), None);
            }
            Some(b) if a.value != b.value => out.push(
                Breaking,
                subject,
                "variant renumbered",
                Some(a.value.to_string()),
                Some(b.value.to_string()),
            ),
            Some(_) => {}
        }
    }
    for b in now {
        if !was.iter().any(|a| a.name == b.name) {
            out.push(
                Additive,
                format!("{subject}::{}", b.name),
                "variant added",
                None,
                Some(b.value.to_string()),
            );
        }
    }
}

fn compare_events(out: &mut Findings, subject: &str, was: &SpecEvent, now: &SpecEvent) {
    // Doc strings and nothing else are left out of the rendered shape.
    if event_shape(was) != event_shape(now) {
        out.push(
            SpecChangeClass::Breaking,
            subject,
            "event layout changed",
            Some(event_shape(was)),
            Some(event_shape(now)),
        );
    }
    out.doc(subject, &was.doc, &now.doc);
}

/// Names present on both sides, in each side's own order.
fn shared_order<'a>(
    was: impl Iterator<Item = &'a str> + Clone,
    now: impl Iterator<Item = &'a str> + Clone,
) -> (Vec<&'a str>, Vec<&'a str>) {
    let (a, b): (BTreeSet<_>, BTreeSet<_>) = (was.clone().collect(), now.clone().collect());
    (
        was.filter(|name| b.contains(name)).collect(),
        now.filter(|name| a.contains(name)).collect(),
    )
}

fn field(field: &SpecField) -> String {
    format!("{}: {}", field.name, field.type_name)
}

fn fields(items: &[SpecField]) -> String {
    items.iter().map(field).collect::<Vec<_>>().join(", ")
}

fn signature(function: &SpecFunction) -> String {
    format!("({}) -> {}", fields(&function.params), function.returns)
}

fn event_shape(event: &SpecEvent) -> String {
    format!(
        "[{}] topics({}) data({}) as {}",
        event.prefix_topics.join(", "),
        fields(&event.topics),
        fields(&event.data),
        event.data_format
    )
}

fn cell(text: &str) -> String {
    text.replace('|', "\\|").replace(['\n', '\r'], " ")
}

/// A type the way a contract author would write it.
fn type_name(def: &ScSpecTypeDef) -> String {
    match def {
        ScSpecTypeDef::Option(inner) => format!("Option<{}>", type_name(&inner.value_type)),
        ScSpecTypeDef::Result(inner) => format!(
            "Result<{}, {}>",
            type_name(&inner.ok_type),
            type_name(&inner.error_type)
        ),
        ScSpecTypeDef::Vec(inner) => format!("Vec<{}>", type_name(&inner.element_type)),
        ScSpecTypeDef::Map(inner) => format!(
            "Map<{}, {}>",
            type_name(&inner.key_type),
            type_name(&inner.value_type)
        ),
        ScSpecTypeDef::Tuple(inner) => format!(
            "({})",
            inner
                .value_types
                .iter()
                .map(type_name)
                .collect::<Vec<_>>()
                .join(", ")
        ),
        ScSpecTypeDef::BytesN(inner) => format!("BytesN<{}>", inner.n),
        ScSpecTypeDef::Udt(inner) => inner.name.to_utf8_string_lossy(),
        scalar => scalar.name().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two versions of one contract, compiled by the real SDK macros.
    mod v1 {
        use soroban_sdk::{contract, contracterror, contractimpl, contracttype, Address, Env};

        #[contracterror]
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        #[repr(u32)]
        pub enum Error {
            NotFound = 1,
            Unauthorized = 2,
        }

        #[contracttype]
        pub struct Position {
            pub amount: i128,
            pub owner: Address,
        }

        #[contract]
        pub struct Vault;

        #[contractimpl]
        impl Vault {
            pub fn deposit(_env: Env, _from: Address, _amount: i128) -> Result<i128, Error> {
                Ok(0)
            }

            pub fn sweep(_env: Env) {}
        }

        pub fn spec() -> Vec<u8> {
            [
                &Vault::spec_xdr_deposit()[..],
                &Vault::spec_xdr_sweep()[..],
                &Error::spec_xdr()[..],
                &Position::spec_xdr()[..],
            ]
            .concat()
        }
    }

    mod v2 {
        use soroban_sdk::{contract, contracterror, contractimpl, contracttype, Address, Env};

        #[contracterror]
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        #[repr(u32)]
        pub enum Error {
            NotFound = 1,
            Paused = 2,
            Unauthorized = 3,
        }

        #[contracttype]
        pub struct Position {
            pub amount: u64,
            pub owner: Address,
        }

        #[contract]
        pub struct Vault;

        #[contractimpl]
        impl Vault {
            pub fn deposit(_env: Env, _from: Address, _amount: u64) -> i128 {
                0
            }

            pub fn pause(_env: Env) {}
        }

        pub fn spec() -> Vec<u8> {
            [
                &Vault::spec_xdr_deposit()[..],
                &Vault::spec_xdr_pause()[..],
                &Error::spec_xdr()[..],
                &Position::spec_xdr()[..],
            ]
            .concat()
        }
    }

    fn snapshot(json: &str) -> ContractSpecSnapshot {
        ContractSpecSnapshot::from_json_str(json).unwrap()
    }

    fn types(udt: &str) -> ContractSpecSnapshot {
        snapshot(&format!(
            r#"{{"version":1,"functions":{{}},"types":{{"T":{udt}}},"events":{{}}}}"#
        ))
    }

    fn audit_types(was: &str, now: &str) -> Vec<(SpecChangeClass, String, String)> {
        SpecCompatibilityAuditor::new()
            .audit(&types(was), &types(now))
            .findings
            .into_iter()
            .map(|finding| (finding.class, finding.subject, finding.detail))
            .collect()
    }

    fn row(
        class: SpecChangeClass,
        subject: &str,
        detail: &str,
    ) -> (SpecChangeClass, String, String) {
        (class, subject.to_string(), detail.to_string())
    }

    #[test]
    fn identical_specs_have_no_findings() {
        let report = SpecCompatibilityAuditor::new()
            .audit_xdr(&v1::spec(), &v1::spec())
            .unwrap();
        assert!(report.is_identical() && report.is_compatible());
        assert!(report.to_markdown().contains("No differences."));
        report.assert_compatible();
    }

    #[test]
    fn real_contract_changes_are_classified() {
        let report = SpecCompatibilityAuditor::new()
            .audit_xdr(&v1::spec(), &v2::spec())
            .unwrap();
        let found = |class, subject: &str, detail: &str| {
            report
                .findings
                .iter()
                .any(|f| f.class == class && f.subject == subject && f.detail == detail)
        };
        use SpecChangeClass::{Additive, Breaking};
        assert!(found(Breaking, "fn sweep", "removed"));
        assert!(found(Breaking, "fn deposit", "type of parameter 1 changed"));
        assert!(found(Breaking, "fn deposit", "return type changed"));
        assert!(found(
            Breaking,
            "struct Position.amount",
            "field type changed"
        ));
        assert!(found(
            Breaking,
            "error enum Error::Unauthorized",
            "variant renumbered"
        ));
        assert!(found(Additive, "error enum Error::Paused", "variant added"));
        assert!(found(Additive, "fn pause", "added"));
        assert_eq!(report.findings.len(), 7);
        assert!(!report.is_compatible());

        let markdown = report.to_markdown();
        assert!(markdown.contains("5 breaking, 2 additive, 0 cosmetic"));
        assert!(markdown.contains("Result<I128, Error>"));
    }

    #[test]
    #[should_panic(expected = "BREAKING")]
    fn assert_compatible_panics_on_a_breaking_change() {
        SpecCompatibilityAuditor::new()
            .audit_xdr(&v1::spec(), &v2::spec())
            .unwrap()
            .assert_compatible();
    }

    #[test]
    fn additions_alone_are_compatible() {
        let baseline = ContractSpecSnapshot::from_xdr(&v1::Vault::spec_xdr_sweep()).unwrap();
        let candidate = ContractSpecSnapshot::from_xdr(&v1::spec()).unwrap();
        let report = SpecCompatibilityAuditor::new().audit(&baseline, &candidate);
        assert!(report.is_compatible() && !report.is_identical());
        assert_eq!(report.count(SpecChangeClass::Additive), 3);
    }

    #[test]
    fn arity_changes_break_and_renames_do_not() {
        let function = |params: &str| {
            snapshot(&format!(
                r#"{{"version":1,"types":{{}},"events":{{}},
                    "functions":{{"f":{{"params":[{params}],"returns":"Void"}}}}}}"#
            ))
        };
        let one = function(r#"{"name":"a","type":"U32"}"#);
        let renamed = function(r#"{"name":"b","type":"U32"}"#);
        let two = function(r#"{"name":"a","type":"U32"},{"name":"b","type":"U32"}"#);
        let auditor = SpecCompatibilityAuditor::new();

        let report = auditor.audit(&one, &two);
        assert_eq!(report.count(SpecChangeClass::Breaking), 1);
        assert!(report.findings[0].detail.contains("from 1 to 2"));
        let report = auditor.audit(&one, &renamed);
        assert_eq!(report.findings.len(), 1);
        assert_eq!(report.findings[0].class, SpecChangeClass::Cosmetic);
    }

    #[test]
    fn struct_fields_are_strict() {
        let a =
            r#"{"kind":"struct","fields":[{"name":"x","type":"U32"},{"name":"y","type":"U32"}]}"#;
        let swapped =
            r#"{"kind":"struct","fields":[{"name":"y","type":"U32"},{"name":"x","type":"U32"}]}"#;
        let replaced =
            r#"{"kind":"struct","fields":[{"name":"x","type":"U32"},{"name":"z","type":"U32"}]}"#;
        use SpecChangeClass::Breaking;
        assert_eq!(
            audit_types(a, swapped),
            [row(Breaking, "struct T", "fields reordered")]
        );
        assert_eq!(
            audit_types(a, replaced),
            [
                row(Breaking, "struct T.y", "field removed"),
                row(Breaking, "struct T.z", "field added"),
            ]
        );
    }

    #[test]
    fn unions_are_compared_by_case_name() {
        let a = r#"{"kind":"union","cases":[{"name":"A","payload":[]},{"name":"B","payload":["U32"]}]}"#;
        let moved = r#"{"kind":"union","cases":[{"name":"B","payload":["U32"]},{"name":"A","payload":[]},{"name":"C","payload":[]}]}"#;
        let retyped = r#"{"kind":"union","cases":[{"name":"B","payload":["U64"]}]}"#;
        use SpecChangeClass::{Additive, Breaking, Cosmetic};
        assert_eq!(
            audit_types(a, moved),
            [
                row(Additive, "union T::C", "case added"),
                row(Cosmetic, "union T", "cases reordered"),
            ]
        );
        assert_eq!(
            audit_types(a, retyped),
            [
                row(Breaking, "union T::A", "case removed"),
                row(Breaking, "union T::B", "case payload changed"),
            ]
        );
    }

    #[test]
    fn a_reused_error_code_is_called_out() {
        let a = r#"{"kind":"error_enum","variants":[{"name":"Old","value":4}]}"#;
        let b = r#"{"kind":"error_enum","variants":[{"name":"New","value":4}]}"#;
        assert_eq!(
            audit_types(a, b)[0],
            row(
                SpecChangeClass::Breaking,
                "error enum T::Old",
                "variant removed and its value reused by New"
            )
        );
    }

    #[test]
    fn event_layout_changes_break() {
        let event = |ty: &str, doc: &str| {
            snapshot(&format!(
                r#"{{"version":1,"functions":{{}},"types":{{}},"events":{{"Moved":{{
                    "doc":"{doc}","prefix_topics":["moved"],"topics":[],
                    "data":[{{"name":"n","type":"{ty}"}}],"data_format":"map"}}}}}}"#
            ))
        };
        let auditor = SpecCompatibilityAuditor::new();
        let report = auditor.audit(&event("U32", ""), &event("U64", ""));
        assert_eq!(report.count(SpecChangeClass::Breaking), 1);
        let report = auditor.audit(&event("U32", ""), &event("U32", "new words"));
        assert_eq!(report.count(SpecChangeClass::Cosmetic), 1);
        assert!(report.is_compatible());
    }

    #[test]
    fn snapshots_round_trip_through_json() {
        let snapshot = ContractSpecSnapshot::from_xdr(&v1::spec()).unwrap();
        let json = snapshot.to_json_string().unwrap();
        assert_eq!(
            ContractSpecSnapshot::from_json_str(&json).unwrap(),
            snapshot
        );
        let newer = json.replacen("\"version\": 1", "\"version\": 9", 1);
        assert_eq!(
            ContractSpecSnapshot::from_json_str(&newer),
            Err(SpecDiffError::UnsupportedVersion { found: 9 })
        );
    }

    #[test]
    fn specs_are_read_from_wasm_custom_sections() {
        let leb = |mut n: usize| {
            let mut out = Vec::new();
            while n >= 0x80 {
                out.push((n & 0x7f) as u8 | 0x80);
                n >>= 7;
            }
            out.push(n as u8);
            out
        };
        let mut payload = vec![CONTRACT_SPEC_SECTION_NAME.len() as u8];
        payload.extend_from_slice(CONTRACT_SPEC_SECTION_NAME.as_bytes());
        payload.extend_from_slice(&v1::spec());
        let empty = b"\0asm\x01\0\0\0".to_vec();
        let mut wasm = empty.clone();
        wasm.push(0);
        wasm.extend(leb(payload.len()));
        wasm.extend(payload);

        assert_eq!(
            ContractSpecSnapshot::from_wasm(&wasm),
            ContractSpecSnapshot::from_xdr(&v1::spec())
        );
        assert_eq!(
            ContractSpecSnapshot::from_wasm(&empty),
            Err(SpecDiffError::MissingSpec)
        );
        wasm.pop();
        assert!(matches!(
            ContractSpecSnapshot::from_wasm(&wasm),
            Err(SpecDiffError::Wasm(_))
        ));
        assert!(matches!(
            ContractSpecSnapshot::from_xdr(&[0, 0, 0, 9]),
            Err(SpecDiffError::Xdr(_))
        ));
    }
}
