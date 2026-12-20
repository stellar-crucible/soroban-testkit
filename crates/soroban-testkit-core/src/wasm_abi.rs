//! Raw WASM ABI and environment-metadata auditing for Soroban contracts.
//!
//! [`WasmEnvMetaAuditor`] parses a compiled contract artifact directly from
//! its bytes — no WASM parser dependency is involved — and answers the
//! questions that matter before deployment:
//!
//! * Which protocol interface version does the `contractenvmetav0` custom
//!   section declare, and is it inside the target protocol bounds?
//! * Which functions does the artifact export?
//! * Which host modules/functions does it import, and are any of those
//!   imports unexpected, floating-point flavoured, or non-deterministic
//!   (randomness, clocks, timestamps, ...)? Soroban execution must be
//!   deterministic and integer-only, so such imports indicate the artifact
//!   was linked against the wrong environment.
//! * Is the artifact within the deployment size limit (64 KiB by default)?
//!
//! The result is a structured [`WasmAbiReport`] with one pass/fail
//! [`WasmAbiCheck`] per rule, serialisable to JSON for CI. Two artifacts can
//! also be compared with [`WasmEnvMetaAuditor::diff`] (or the free function
//! [`diff_wasm_abi`]) to surface added/removed function exports and binary
//! growth between builds.
//!
//! Parsing is deliberately tolerant about section *ordering* and unknown
//! section ids (their payloads are skipped), but strict about structure:
//! truncated sections, invalid LEB128, non-UTF-8 names, unknown import/export
//! kinds, duplicate import/export/environment-metadata sections, and
//! malformed `contractenvmetav0` payloads all produce a typed
//! [`WasmAbiError`] rather than a partial report.
//!
//! # Example
//!
//! ```
//! use soroban_testkit_core::wasm_abi::WasmEnvMetaAuditor;
//!
//! // Minimal module: header plus a `contractenvmetav0` custom section
//! // declaring protocol interface version 22, pre-release 0.
//! let mut wasm = b"\0asm\x01\0\0\0".to_vec();
//! let name = b"contractenvmetav0";
//! let mut payload = vec![name.len() as u8];
//! payload.extend_from_slice(name);
//! payload.extend_from_slice(&0u32.to_be_bytes()); // SCEnvMetaEntry discriminant
//! payload.extend_from_slice(&22u32.to_be_bytes()); // protocol version
//! payload.extend_from_slice(&0u32.to_be_bytes()); // pre-release version
//! wasm.push(0); // custom section id
//! wasm.push(payload.len() as u8);
//! wasm.extend_from_slice(&payload);
//!
//! let report = WasmEnvMetaAuditor::new()
//!     .with_protocol_bounds(21, 23)
//!     .audit(&wasm)
//!     .unwrap();
//! assert!(report.passed());
//! assert_eq!(report.protocol_version(), Some(22));
//! ```

use std::collections::BTreeSet;
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::wasm::DEFAULT_MAX_WASM_SIZE_BYTES;

/// Name of the Soroban custom section carrying environment metadata.
pub const CONTRACT_ENV_META_SECTION_NAME: &str = "contractenvmetav0";

/// Default maximum artifact size: the 64 KiB Soroban deployment limit, shared
/// with [`crate::wasm::WasmSectionAnalyzer`].
pub const DEFAULT_MAX_WASM_ABI_SIZE_BYTES: u64 = DEFAULT_MAX_WASM_SIZE_BYTES;

/// Import modules allowed by default. Soroban host functions are imported
/// from the `env` module; anything else (for example a WASI snapshot module)
/// is reported as unexpected unless the caller extends the allowlist with
/// [`WasmEnvMetaAuditor::with_allowed_modules`].
pub const DEFAULT_ALLOWED_IMPORT_MODULES: &[&str] = &["env"];

const WASM_MAGIC: &[u8; 4] = b"\0asm";
const WASM_VERSION_1: [u8; 4] = [0x01, 0x00, 0x00, 0x00];

const SECTION_CUSTOM: u8 = 0;
const SECTION_IMPORT: u8 = 2;
const SECTION_EXPORT: u8 = 7;

/// `SCEnvMetaEntry` XDR union discriminant for the interface-version entry.
const ENV_META_INTERFACE_VERSION_DISCRIMINANT: u32 = 0;

/// Substrings (matched case-insensitively) that mark an import name as
/// floating-point flavoured. These are distinctive enough that substring
/// matching does not produce false positives on ordinary identifiers.
const FLOATING_POINT_MARKERS: &[&str] = &["f32", "f64", "float"];

/// Substrings (matched case-insensitively) that mark an import name as
/// non-deterministic. Kept to distinctive words for the same reason as
/// [`FLOATING_POINT_MARKERS`].
const NON_DETERMINISTIC_MARKERS: &[&str] = &["random", "entropy", "clock", "urandom"];

/// Whole identifier tokens (split on `_`/`-`/camelCase boundaries, matched
/// case-insensitively) that mark an import as floating-point flavoured.
/// Token matching avoids flagging unrelated names that merely contain these
/// letters, such as `validate` (which contains `date`) or `sometimes`
/// (which contains `time`).
const FLOATING_POINT_TOKENS: &[&str] = &["double"];

/// Whole identifier tokens that mark an import as non-deterministic.
const NON_DETERMINISTIC_TOKENS: &[&str] = &[
    "time",
    "timestamp",
    "now",
    "seed",
    "uuid",
    "rand",
    "srand",
    "instant",
];

/// Protocol interface version extracted from the `contractenvmetav0` custom
/// section.
///
/// The section payload after its name is a sequence of XDR-encoded
/// `SCEnvMetaEntry` unions. The interface-version entry is discriminant `0`
/// (big-endian `u32`) followed by the protocol version and the pre-release
/// version, each a big-endian `u32`. A non-zero `pre_release_version` means
/// the contract was built against a pre-release interface.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvMetaVersion {
    /// Protocol (interface) version the contract was built for.
    pub protocol_version: u32,
    /// Pre-release version; `0` for a release interface.
    pub pre_release_version: u32,
}

/// Kind of a WASM import.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ImportKind {
    /// Imported function (kind byte `0x00`).
    Function,
    /// Imported table (kind byte `0x01`).
    Table,
    /// Imported memory (kind byte `0x02`).
    Memory,
    /// Imported global (kind byte `0x03`).
    Global,
    /// Imported tag (kind byte `0x04`, exception-handling proposal).
    Tag,
}

impl ImportKind {
    fn from_byte(byte: u8) -> Result<Self, WasmAbiError> {
        match byte {
            0 => Ok(Self::Function),
            1 => Ok(Self::Table),
            2 => Ok(Self::Memory),
            3 => Ok(Self::Global),
            4 => Ok(Self::Tag),
            other => Err(WasmAbiError::InvalidImportKind(other)),
        }
    }

    /// Lowercase name of the kind, as used in reports.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Function => "function",
            Self::Table => "table",
            Self::Memory => "memory",
            Self::Global => "global",
            Self::Tag => "tag",
        }
    }
}

impl fmt::Display for ImportKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Kind of a WASM export.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExportKind {
    /// Exported function (kind byte `0x00`).
    Function,
    /// Exported table (kind byte `0x01`).
    Table,
    /// Exported memory (kind byte `0x02`).
    Memory,
    /// Exported global (kind byte `0x03`).
    Global,
    /// Exported tag (kind byte `0x04`, exception-handling proposal).
    Tag,
}

impl ExportKind {
    fn from_byte(byte: u8) -> Result<Self, WasmAbiError> {
        match byte {
            0 => Ok(Self::Function),
            1 => Ok(Self::Table),
            2 => Ok(Self::Memory),
            3 => Ok(Self::Global),
            4 => Ok(Self::Tag),
            other => Err(WasmAbiError::InvalidExportKind(other)),
        }
    }

    /// Lowercase name of the kind, as used in reports.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Function => "function",
            Self::Table => "table",
            Self::Memory => "memory",
            Self::Global => "global",
            Self::Tag => "tag",
        }
    }
}

impl fmt::Display for ExportKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// One imported item: the module it comes from, its name, and its kind.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WasmImport {
    /// Module the item is imported from (for Soroban host functions, `env`).
    pub module: String,
    /// Name of the imported item within its module.
    pub name: String,
    /// Kind of the imported item.
    pub kind: ImportKind,
}

impl WasmImport {
    /// `module.name` rendering, as used in diffs and check details.
    pub fn qualified_name(&self) -> String {
        format!("{}.{}", self.module, self.name)
    }
}

/// One exported item: its name, kind, and index within its index space.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WasmExport {
    /// Export name.
    pub name: String,
    /// Kind of the exported item.
    pub kind: ExportKind,
    /// Index of the item within its kind's index space.
    pub index: u32,
}

/// Why an import was flagged as disallowed for deterministic,
/// integer-only Soroban execution.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DisallowedImportReason {
    /// The import name suggests floating-point arithmetic (`f32`/`f64`/
    /// `float`/`double`), which Soroban contracts must not rely on.
    FloatingPoint,
    /// The import name suggests a non-deterministic source (randomness,
    /// entropy, clocks, timestamps, ...), which would break consensus
    /// determinism.
    NonDeterministic,
}

impl DisallowedImportReason {
    /// Human-readable explanation of the reason.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::FloatingPoint => "floating-point import",
            Self::NonDeterministic => "non-deterministic import",
        }
    }
}

impl fmt::Display for DisallowedImportReason {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// An import flagged as floating-point or non-deterministic.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisallowedImport {
    /// Module the flagged item is imported from.
    pub module: String,
    /// Name of the flagged item.
    pub name: String,
    /// Why the import was flagged.
    pub reason: DisallowedImportReason,
}

impl DisallowedImport {
    /// `module.name` rendering, as used in check details.
    pub fn qualified_name(&self) -> String {
        format!("{}.{}", self.module, self.name)
    }
}

/// One pass/fail rule evaluated by an audit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WasmAbiCheck {
    /// Stable machine-readable check name, e.g. `protocol_version_bounds`.
    pub name: String,
    /// Whether the artifact satisfied this check.
    pub passed: bool,
    /// Human-readable detail, including the offending values on failure.
    pub detail: String,
}

impl WasmAbiCheck {
    fn new(name: &str, passed: bool, detail: String) -> Self {
        Self {
            name: name.to_string(),
            passed,
            detail,
        }
    }
}

/// Structured result of auditing one WASM artifact.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WasmAbiReport {
    /// Total artifact size in bytes.
    pub size_bytes: u64,
    /// Size limit the artifact was checked against.
    pub max_size_bytes: u64,
    /// Whether a `contractenvmetav0` custom section was present at all
    /// (it may still contain no interface-version entry).
    pub env_meta_present: bool,
    /// Interface version from `contractenvmetav0`, if declared.
    pub env_meta: Option<EnvMetaVersion>,
    /// Inclusive lower protocol bound the artifact was checked against.
    pub min_protocol_version: u32,
    /// Inclusive upper protocol bound the artifact was checked against.
    pub max_protocol_version: u32,
    /// Names of all custom sections, in artifact order.
    pub custom_sections: Vec<String>,
    /// Every import, in artifact order.
    pub imports: Vec<WasmImport>,
    /// Distinct imported module names, sorted.
    pub imported_modules: Vec<String>,
    /// Imports whose module is outside the auditor's allowlist.
    pub unexpected_imports: Vec<WasmImport>,
    /// Imports flagged as floating-point or non-deterministic.
    pub disallowed_imports: Vec<DisallowedImport>,
    /// Every export, in artifact order.
    pub exports: Vec<WasmExport>,
    /// Names of exported functions only, in artifact order.
    pub exported_functions: Vec<String>,
    /// Number of exported functions (`exported_functions.len()`).
    pub function_export_count: usize,
    /// Per-rule pass/fail results.
    pub checks: Vec<WasmAbiCheck>,
}

impl WasmAbiReport {
    /// Whether every check passed.
    pub fn passed(&self) -> bool {
        self.checks.iter().all(|check| check.passed)
    }

    /// The checks that failed, in evaluation order.
    pub fn failed_checks(&self) -> Vec<&WasmAbiCheck> {
        self.checks.iter().filter(|check| !check.passed).collect()
    }

    /// Declared protocol interface version, if the artifact carries one.
    pub fn protocol_version(&self) -> Option<u32> {
        self.env_meta.map(|meta| meta.protocol_version)
    }

    /// Render the report as pretty-printed JSON.
    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }

    /// Render a compact Markdown summary suitable for CI logs or PR comments.
    pub fn to_markdown(&self) -> String {
        let mut output = String::new();
        output.push_str(&format!(
            "WASM ABI audit: {} ({} / {} bytes)\n\n",
            if self.passed() { "PASS" } else { "FAIL" },
            self.size_bytes,
            self.max_size_bytes
        ));
        match self.env_meta {
            Some(meta) => output.push_str(&format!(
                "- Protocol interface version: {} (pre-release {}), target bounds {}..={}\n",
                meta.protocol_version,
                meta.pre_release_version,
                self.min_protocol_version,
                self.max_protocol_version
            )),
            None => output.push_str("- Protocol interface version: not declared\n"),
        }
        output.push_str(&format!(
            "- Exported functions ({}): {}\n",
            self.function_export_count,
            if self.exported_functions.is_empty() {
                "(none)".to_string()
            } else {
                self.exported_functions.join(", ")
            }
        ));
        output.push_str(&format!(
            "- Imported modules: {}\n\n",
            if self.imported_modules.is_empty() {
                "(none)".to_string()
            } else {
                self.imported_modules.join(", ")
            }
        ));
        output.push_str("| Check | Result | Detail |\n| --- | --- | --- |\n");
        for check in &self.checks {
            output.push_str(&format!(
                "| {} | {} | {} |\n",
                check.name,
                if check.passed { "pass" } else { "FAIL" },
                check.detail
            ));
        }
        output
    }
}

/// Difference between two WASM artifacts, focused on the exported function
/// ABI and binary growth.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WasmAbiDiff {
    /// Size of the older artifact in bytes.
    pub old_size_bytes: u64,
    /// Size of the newer artifact in bytes.
    pub new_size_bytes: u64,
    /// Signed size change (`new - old`); positive means growth.
    pub size_delta_bytes: i64,
    /// Size change as a percentage of the old size; positive means growth.
    pub size_growth_percent: f64,
    /// Protocol interface version of the older artifact, if declared.
    pub old_protocol_version: Option<u32>,
    /// Protocol interface version of the newer artifact, if declared.
    pub new_protocol_version: Option<u32>,
    /// Function exports present only in the newer artifact, sorted.
    pub added_function_exports: Vec<String>,
    /// Function exports present only in the older artifact, sorted.
    /// Removing an export is a breaking ABI change for callers.
    pub removed_function_exports: Vec<String>,
    /// Function exports present in both artifacts, sorted.
    pub unchanged_function_exports: Vec<String>,
    /// Imports (`module.name`) present only in the newer artifact, sorted.
    pub added_imports: Vec<String>,
    /// Imports (`module.name`) present only in the older artifact, sorted.
    pub removed_imports: Vec<String>,
}

impl WasmAbiDiff {
    /// Function exports added by the newer artifact.
    pub fn added_exports(&self) -> &[String] {
        &self.added_function_exports
    }

    /// Function exports removed by the newer artifact.
    pub fn removed_exports(&self) -> &[String] {
        &self.removed_function_exports
    }

    /// Whether the newer artifact removed any function export, which breaks
    /// existing callers of those functions.
    pub fn has_breaking_changes(&self) -> bool {
        !self.removed_function_exports.is_empty()
    }

    /// Whether the newer artifact is larger than the older one.
    pub fn grew(&self) -> bool {
        self.size_delta_bytes > 0
    }

    /// Render the diff as pretty-printed JSON.
    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }

    /// Render a compact Markdown summary suitable for CI logs or PR comments.
    pub fn to_markdown(&self) -> String {
        let mut output = String::new();
        output.push_str(&format!(
            "WASM ABI diff: {} -> {} bytes ({:+} bytes, {:+.2}%)\n",
            self.old_size_bytes,
            self.new_size_bytes,
            self.size_delta_bytes,
            self.size_growth_percent
        ));
        let list = |names: &[String]| {
            if names.is_empty() {
                "(none)".to_string()
            } else {
                names.join(", ")
            }
        };
        output.push_str(&format!(
            "- Added function exports: {}\n",
            list(&self.added_function_exports)
        ));
        output.push_str(&format!(
            "- Removed function exports: {}\n",
            list(&self.removed_function_exports)
        ));
        output.push_str(&format!("- Added imports: {}\n", list(&self.added_imports)));
        output.push_str(&format!(
            "- Removed imports: {}\n",
            list(&self.removed_imports)
        ));
        output
    }
}

/// Typed failures for malformed artifacts and invalid auditor configuration.
///
/// A well-formed artifact that merely violates a rule (oversized, wrong
/// protocol version, unexpected imports) is *not* an error: it produces a
/// [`WasmAbiReport`] whose checks fail. Errors are reserved for bytes that
/// cannot be parsed as a WASM module at all, and for nonsensical auditor
/// configuration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WasmAbiError {
    /// Input is shorter than the 8-byte WASM header.
    TooShort {
        /// Actual input length in bytes.
        len: usize,
    },
    /// Input does not start with the `\0asm` magic bytes.
    InvalidMagic,
    /// Input is a WASM binary but not version 1.0.
    UnsupportedVersion {
        /// The four version bytes found after the magic.
        version: [u8; 4],
    },
    /// Input ended in the middle of a structure.
    UnexpectedEof {
        /// What was being read when the input ran out.
        context: &'static str,
    },
    /// A LEB128 value was overlong or overflowed its target type.
    InvalidLeb128 {
        /// What was being read.
        context: &'static str,
    },
    /// A section declared a payload extending past the end of the input.
    SectionTooLarge {
        /// Section id byte.
        section_id: u8,
        /// Declared payload length in bytes.
        declared_bytes: u32,
        /// Bytes actually remaining after the section header.
        remaining_bytes: usize,
    },
    /// A name (custom section, import, or export) was not valid UTF-8.
    InvalidUtf8Name {
        /// Which name was being read.
        context: &'static str,
    },
    /// An import entry carried an unknown kind byte.
    InvalidImportKind(u8),
    /// An export entry carried an unknown kind byte.
    InvalidExportKind(u8),
    /// A table/memory limits descriptor carried unknown flag bits.
    InvalidLimitsFlags(u32),
    /// A global import carried an unknown value-type byte.
    InvalidValueType(u8),
    /// A global import carried an unknown mutability byte.
    InvalidMutability(u8),
    /// A tag import carried a non-zero attribute byte.
    InvalidTagAttribute(u8),
    /// The same singleton section appeared more than once.
    DuplicateSection {
        /// Human-readable section name.
        section: &'static str,
    },
    /// Bytes remained after the last entry of a section that must be
    /// consumed exactly (import/export sections).
    TrailingBytes {
        /// Which section had trailing bytes.
        context: &'static str,
        /// Number of unconsumed bytes.
        remaining_bytes: usize,
    },
    /// The `contractenvmetav0` payload ended mid-entry.
    TruncatedEnvMeta {
        /// Bytes remaining when a complete entry was expected.
        remaining_bytes: usize,
    },
    /// The `contractenvmetav0` payload carried an `SCEnvMetaEntry`
    /// discriminant this auditor does not understand, so the entry length
    /// (and therefore the rest of the payload) cannot be determined.
    UnsupportedEnvMetaEntry {
        /// The unknown discriminant value.
        discriminant: u32,
    },
    /// The `contractenvmetav0` payload declared the interface version twice.
    DuplicateEnvMetaEntry,
    /// Auditor configuration was invalid (for example inverted protocol
    /// bounds or a zero size limit).
    InvalidConfiguration(String),
}

impl fmt::Display for WasmAbiError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooShort { len } => write!(
                formatter,
                "input is {len} bytes, shorter than the 8-byte WASM header"
            ),
            Self::InvalidMagic => {
                formatter.write_str("input does not start with the WASM magic bytes (\\0asm)")
            }
            Self::UnsupportedVersion { version } => write!(
                formatter,
                "unsupported WASM version bytes {:02x} {:02x} {:02x} {:02x} (expected 01 00 00 00)",
                version[0], version[1], version[2], version[3]
            ),
            Self::UnexpectedEof { context } => {
                write!(formatter, "unexpected end of input while reading {context}")
            }
            Self::InvalidLeb128 { context } => {
                write!(formatter, "invalid LEB128 value while reading {context}")
            }
            Self::SectionTooLarge {
                section_id,
                declared_bytes,
                remaining_bytes,
            } => write!(
                formatter,
                "section {section_id} declares {declared_bytes} payload bytes but only \
                 {remaining_bytes} remain"
            ),
            Self::InvalidUtf8Name { context } => {
                write!(formatter, "{context} name is not valid UTF-8")
            }
            Self::InvalidImportKind(byte) => {
                write!(formatter, "invalid import kind byte 0x{byte:02x}")
            }
            Self::InvalidExportKind(byte) => {
                write!(formatter, "invalid export kind byte 0x{byte:02x}")
            }
            Self::InvalidLimitsFlags(flags) => {
                write!(formatter, "invalid table/memory limits flags 0x{flags:02x}")
            }
            Self::InvalidValueType(byte) => {
                write!(formatter, "invalid global value type byte 0x{byte:02x}")
            }
            Self::InvalidMutability(byte) => {
                write!(formatter, "invalid global mutability byte 0x{byte:02x}")
            }
            Self::InvalidTagAttribute(byte) => {
                write!(formatter, "invalid tag attribute byte 0x{byte:02x}")
            }
            Self::DuplicateSection { section } => {
                write!(formatter, "duplicate {section} section")
            }
            Self::TrailingBytes {
                context,
                remaining_bytes,
            } => write!(
                formatter,
                "{remaining_bytes} trailing bytes after last entry in {context} section"
            ),
            Self::TruncatedEnvMeta { remaining_bytes } => write!(
                formatter,
                "contractenvmetav0 payload ends mid-entry ({remaining_bytes} bytes remain)"
            ),
            Self::UnsupportedEnvMetaEntry { discriminant } => write!(
                formatter,
                "unsupported SCEnvMetaEntry discriminant {discriminant} in contractenvmetav0"
            ),
            Self::DuplicateEnvMetaEntry => formatter
                .write_str("contractenvmetav0 declares the interface version more than once"),
            Self::InvalidConfiguration(message) => {
                write!(formatter, "invalid auditor configuration: {message}")
            }
        }
    }
}

impl std::error::Error for WasmAbiError {}

/// Audits raw Soroban WASM artifacts: environment metadata, imports, exports,
/// and size.
///
/// Defaults: any declared protocol version is accepted (bounds
/// `0..=u32::MAX`, but the version must be declared), the size limit is
/// [`DEFAULT_MAX_WASM_ABI_SIZE_BYTES`] (64 KiB), and only the `env` import
/// module is allowed. Tighten them with the builder methods:
///
/// ```
/// use soroban_testkit_core::wasm_abi::WasmEnvMetaAuditor;
///
/// let auditor = WasmEnvMetaAuditor::new()
///     .with_protocol_bounds(21, 23)
///     .with_max_size_bytes(64 * 1024)
///     .with_allowed_modules(["env"]);
/// let report = auditor.audit(b"\0asm\x01\0\0\0").unwrap();
/// // Header-only module: no contractenvmetav0, so the audit fails cleanly
/// // instead of erroring.
/// assert!(!report.passed());
/// assert_eq!(report.function_export_count, 0);
/// ```
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WasmEnvMetaAuditor {
    min_protocol_version: u32,
    max_protocol_version: u32,
    max_size_bytes: u64,
    allowed_modules: Vec<String>,
    require_env_meta: bool,
}

impl Default for WasmEnvMetaAuditor {
    fn default() -> Self {
        Self {
            min_protocol_version: 0,
            max_protocol_version: u32::MAX,
            max_size_bytes: DEFAULT_MAX_WASM_ABI_SIZE_BYTES,
            allowed_modules: DEFAULT_ALLOWED_IMPORT_MODULES
                .iter()
                .map(|module| (*module).to_string())
                .collect(),
            require_env_meta: true,
        }
    }
}

impl WasmEnvMetaAuditor {
    /// Create an auditor with default bounds, size limit, and allowlist.
    pub fn new() -> Self {
        Self::default()
    }

    /// Require the declared protocol interface version to lie within the
    /// inclusive range `min..=max`. An inverted range is reported as
    /// [`WasmAbiError::InvalidConfiguration`] when auditing.
    pub fn with_protocol_bounds(mut self, min: u32, max: u32) -> Self {
        self.min_protocol_version = min;
        self.max_protocol_version = max;
        self
    }

    /// Require exactly this protocol interface version.
    pub fn with_target_protocol(self, protocol_version: u32) -> Self {
        self.with_protocol_bounds(protocol_version, protocol_version)
    }

    /// Set only the inclusive lower protocol bound.
    pub fn with_min_protocol_version(mut self, min: u32) -> Self {
        self.min_protocol_version = min;
        self
    }

    /// Set only the inclusive upper protocol bound.
    pub fn with_max_protocol_version(mut self, max: u32) -> Self {
        self.max_protocol_version = max;
        self
    }

    /// Set the maximum artifact size in bytes (default 64 KiB). Zero is
    /// reported as [`WasmAbiError::InvalidConfiguration`] when auditing.
    pub fn with_max_size_bytes(mut self, max_size_bytes: u64) -> Self {
        self.max_size_bytes = max_size_bytes;
        self
    }

    /// Replace the import-module allowlist. Imports from any other module
    /// are flagged as unexpected. Pass an empty iterator to flag every
    /// import.
    pub fn with_allowed_modules<I, S>(mut self, modules: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.allowed_modules = modules.into_iter().map(Into::into).collect();
        self
    }

    /// Add one module to the import-module allowlist.
    pub fn with_allowed_module(mut self, module: impl Into<String>) -> Self {
        self.allowed_modules.push(module.into());
        self
    }

    /// Whether a missing `contractenvmetav0` interface version fails the
    /// audit (default `true`). Disable for artifacts that legitimately carry
    /// no environment metadata; a version that *is* declared is still
    /// checked against the protocol bounds.
    pub fn with_require_env_meta(mut self, require: bool) -> Self {
        self.require_env_meta = require;
        self
    }

    /// Inclusive lower protocol bound.
    pub fn min_protocol_version(&self) -> u32 {
        self.min_protocol_version
    }

    /// Inclusive upper protocol bound.
    pub fn max_protocol_version(&self) -> u32 {
        self.max_protocol_version
    }

    /// Maximum artifact size in bytes.
    pub fn max_size_bytes(&self) -> u64 {
        self.max_size_bytes
    }

    /// Import modules on the allowlist.
    pub fn allowed_modules(&self) -> &[String] {
        &self.allowed_modules
    }

    /// Audit one artifact.
    ///
    /// Returns a typed [`WasmAbiError`] for malformed bytes or invalid
    /// auditor configuration; rule violations on a well-formed artifact are
    /// reported as failing checks in the [`WasmAbiReport`].
    pub fn audit(&self, wasm: &[u8]) -> Result<WasmAbiReport, WasmAbiError> {
        self.validate_configuration()?;
        let parsed = parse_artifact(wasm)?;

        let size_bytes = wasm.len() as u64;
        let imported_modules: Vec<String> = parsed
            .imports
            .iter()
            .map(|import| import.module.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let unexpected_imports: Vec<WasmImport> = parsed
            .imports
            .iter()
            .filter(|import| !self.allowed_modules.contains(&import.module))
            .cloned()
            .collect();
        let disallowed_imports: Vec<DisallowedImport> = parsed
            .imports
            .iter()
            .filter_map(|import| {
                disallowed_reason(import).map(|reason| DisallowedImport {
                    module: import.module.clone(),
                    name: import.name.clone(),
                    reason,
                })
            })
            .collect();
        let exported_functions: Vec<String> = parsed
            .exports
            .iter()
            .filter(|export| export.kind == ExportKind::Function)
            .map(|export| export.name.clone())
            .collect();

        let checks = vec![
            self.size_check(size_bytes),
            self.env_meta_check(&parsed),
            self.protocol_bounds_check(&parsed),
            allowed_modules_check(&unexpected_imports),
            disallowed_imports_check(&disallowed_imports),
        ];

        Ok(WasmAbiReport {
            size_bytes,
            max_size_bytes: self.max_size_bytes,
            env_meta_present: parsed.env_meta_present,
            env_meta: parsed.env_meta,
            min_protocol_version: self.min_protocol_version,
            max_protocol_version: self.max_protocol_version,
            custom_sections: parsed.custom_sections,
            imports: parsed.imports,
            imported_modules,
            unexpected_imports,
            disallowed_imports,
            function_export_count: exported_functions.len(),
            exports: parsed.exports,
            exported_functions,
            checks,
        })
    }

    /// Compare two artifacts: added/removed function exports and imports,
    /// protocol versions, and binary growth. Auditor bounds and allowlists
    /// do not affect the diff; it is purely structural.
    pub fn diff(&self, old: &[u8], new: &[u8]) -> Result<WasmAbiDiff, WasmAbiError> {
        let old_parsed = parse_artifact(old)?;
        let new_parsed = parse_artifact(new)?;

        let old_functions = function_export_names(&old_parsed);
        let new_functions = function_export_names(&new_parsed);
        let old_imports = import_names(&old_parsed);
        let new_imports = import_names(&new_parsed);

        let old_size_bytes = old.len() as u64;
        let new_size_bytes = new.len() as u64;
        let size_delta_bytes = new_size_bytes as i64 - old_size_bytes as i64;
        // A valid artifact is at least the 8-byte header, so old_size > 0.
        let size_growth_percent = size_delta_bytes as f64 * 100.0 / old_size_bytes as f64;

        Ok(WasmAbiDiff {
            old_size_bytes,
            new_size_bytes,
            size_delta_bytes,
            size_growth_percent,
            old_protocol_version: old_parsed.env_meta.map(|meta| meta.protocol_version),
            new_protocol_version: new_parsed.env_meta.map(|meta| meta.protocol_version),
            added_function_exports: new_functions.difference(&old_functions).cloned().collect(),
            removed_function_exports: old_functions.difference(&new_functions).cloned().collect(),
            unchanged_function_exports: old_functions
                .intersection(&new_functions)
                .cloned()
                .collect(),
            added_imports: new_imports.difference(&old_imports).cloned().collect(),
            removed_imports: old_imports.difference(&new_imports).cloned().collect(),
        })
    }

    fn validate_configuration(&self) -> Result<(), WasmAbiError> {
        if self.min_protocol_version > self.max_protocol_version {
            return Err(WasmAbiError::InvalidConfiguration(format!(
                "minimum protocol version {} exceeds maximum {}",
                self.min_protocol_version, self.max_protocol_version
            )));
        }
        if self.max_size_bytes == 0 {
            return Err(WasmAbiError::InvalidConfiguration(
                "maximum WASM size must be greater than zero".to_string(),
            ));
        }
        Ok(())
    }

    fn size_check(&self, size_bytes: u64) -> WasmAbiCheck {
        let passed = size_bytes <= self.max_size_bytes;
        let detail = if passed {
            format!(
                "{size_bytes} bytes within {} byte limit",
                self.max_size_bytes
            )
        } else {
            format!(
                "{size_bytes} bytes exceeds {} byte limit by {} bytes",
                self.max_size_bytes,
                size_bytes - self.max_size_bytes
            )
        };
        WasmAbiCheck::new("size_limit", passed, detail)
    }

    fn env_meta_check(&self, parsed: &ParsedArtifact) -> WasmAbiCheck {
        match parsed.env_meta {
            Some(meta) => WasmAbiCheck::new(
                "env_meta_present",
                true,
                format!(
                    "contractenvmetav0 declares protocol {} (pre-release {})",
                    meta.protocol_version, meta.pre_release_version
                ),
            ),
            None if !self.require_env_meta => WasmAbiCheck::new(
                "env_meta_present",
                true,
                "no contractenvmetav0 interface version declared (not required)".to_string(),
            ),
            None if parsed.env_meta_present => WasmAbiCheck::new(
                "env_meta_present",
                false,
                "contractenvmetav0 section present but declares no interface version".to_string(),
            ),
            None => WasmAbiCheck::new(
                "env_meta_present",
                false,
                "contractenvmetav0 section is missing".to_string(),
            ),
        }
    }

    fn protocol_bounds_check(&self, parsed: &ParsedArtifact) -> WasmAbiCheck {
        match parsed.env_meta {
            Some(meta) => {
                let passed = (self.min_protocol_version..=self.max_protocol_version)
                    .contains(&meta.protocol_version);
                let detail = if passed {
                    format!(
                        "protocol {} within target bounds {}..={}",
                        meta.protocol_version, self.min_protocol_version, self.max_protocol_version
                    )
                } else {
                    format!(
                        "protocol {} outside target bounds {}..={} (version mismatch)",
                        meta.protocol_version, self.min_protocol_version, self.max_protocol_version
                    )
                };
                WasmAbiCheck::new("protocol_version_bounds", passed, detail)
            }
            None if !self.require_env_meta => WasmAbiCheck::new(
                "protocol_version_bounds",
                true,
                "no protocol version declared (not required)".to_string(),
            ),
            None => WasmAbiCheck::new(
                "protocol_version_bounds",
                false,
                format!(
                    "no protocol version declared to check against target bounds {}..={}",
                    self.min_protocol_version, self.max_protocol_version
                ),
            ),
        }
    }
}

/// Compare two artifacts with a default [`WasmEnvMetaAuditor`]; see
/// [`WasmEnvMetaAuditor::diff`].
pub fn diff_wasm_abi(old: &[u8], new: &[u8]) -> Result<WasmAbiDiff, WasmAbiError> {
    WasmEnvMetaAuditor::new().diff(old, new)
}

fn allowed_modules_check(unexpected: &[WasmImport]) -> WasmAbiCheck {
    if unexpected.is_empty() {
        WasmAbiCheck::new(
            "allowed_import_modules",
            true,
            "all imports come from allowed modules".to_string(),
        )
    } else {
        let names: Vec<String> = unexpected
            .iter()
            .map(|import| import.qualified_name())
            .collect();
        WasmAbiCheck::new(
            "allowed_import_modules",
            false,
            format!("unexpected imports: {}", names.join(", ")),
        )
    }
}

fn disallowed_imports_check(disallowed: &[DisallowedImport]) -> WasmAbiCheck {
    if disallowed.is_empty() {
        WasmAbiCheck::new(
            "no_disallowed_imports",
            true,
            "no floating-point or non-deterministic imports".to_string(),
        )
    } else {
        let names: Vec<String> = disallowed
            .iter()
            .map(|import| format!("{} ({})", import.qualified_name(), import.reason))
            .collect();
        WasmAbiCheck::new(
            "no_disallowed_imports",
            false,
            format!("disallowed imports: {}", names.join(", ")),
        )
    }
}

/// Classify an import name (and module) as floating-point or
/// non-deterministic, if it looks like either. This is a heuristic over
/// identifiers — the import section carries no type signatures to inspect —
/// so it favours distinctive markers and whole-token matches to avoid
/// flagging ordinary host functions.
fn disallowed_reason(import: &WasmImport) -> Option<DisallowedImportReason> {
    let haystacks = [
        import.name.to_ascii_lowercase(),
        import.module.to_ascii_lowercase(),
    ];
    let tokens: Vec<String> = identifier_tokens(&import.name)
        .into_iter()
        .chain(identifier_tokens(&import.module))
        .collect();

    let floating_point = haystacks
        .iter()
        .any(|text| FLOATING_POINT_MARKERS.iter().any(|m| text.contains(m)))
        || tokens
            .iter()
            .any(|token| FLOATING_POINT_TOKENS.contains(&token.as_str()));
    if floating_point {
        return Some(DisallowedImportReason::FloatingPoint);
    }

    let non_deterministic = haystacks
        .iter()
        .any(|text| NON_DETERMINISTIC_MARKERS.iter().any(|m| text.contains(m)))
        || tokens
            .iter()
            .any(|token| NON_DETERMINISTIC_TOKENS.contains(&token.as_str()));
    if non_deterministic {
        return Some(DisallowedImportReason::NonDeterministic);
    }

    None
}

/// Split an identifier into lowercase tokens on non-alphanumeric separators
/// and lower-to-upper camelCase boundaries: `getRandomBytes` and
/// `get_random_bytes` both yield `["get", "random", "bytes"]`.
fn identifier_tokens(identifier: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut previous_was_lower_or_digit = false;
    for ch in identifier.chars() {
        if ch.is_ascii_alphanumeric() {
            if ch.is_ascii_uppercase() && previous_was_lower_or_digit && !current.is_empty() {
                tokens.push(std::mem::take(&mut current));
            }
            current.push(ch.to_ascii_lowercase());
            previous_was_lower_or_digit = ch.is_ascii_lowercase() || ch.is_ascii_digit();
        } else {
            if !current.is_empty() {
                tokens.push(std::mem::take(&mut current));
            }
            previous_was_lower_or_digit = false;
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

fn function_export_names(parsed: &ParsedArtifact) -> BTreeSet<String> {
    parsed
        .exports
        .iter()
        .filter(|export| export.kind == ExportKind::Function)
        .map(|export| export.name.clone())
        .collect()
}

fn import_names(parsed: &ParsedArtifact) -> BTreeSet<String> {
    parsed
        .imports
        .iter()
        .map(|import| import.qualified_name())
        .collect()
}

/// Structural facts extracted from one artifact, before rules are applied.
#[derive(Debug, Default)]
struct ParsedArtifact {
    env_meta_present: bool,
    env_meta: Option<EnvMetaVersion>,
    custom_sections: Vec<String>,
    imports: Vec<WasmImport>,
    exports: Vec<WasmExport>,
}

fn parse_artifact(wasm: &[u8]) -> Result<ParsedArtifact, WasmAbiError> {
    if wasm.len() < 8 {
        return Err(WasmAbiError::TooShort { len: wasm.len() });
    }
    if &wasm[..4] != WASM_MAGIC {
        return Err(WasmAbiError::InvalidMagic);
    }
    let version: [u8; 4] = [wasm[4], wasm[5], wasm[6], wasm[7]];
    if version != WASM_VERSION_1 {
        return Err(WasmAbiError::UnsupportedVersion { version });
    }

    let mut parsed = ParsedArtifact::default();
    let mut seen_import_section = false;
    let mut seen_export_section = false;
    let mut reader = Reader::new(&wasm[8..]);

    while !reader.is_empty() {
        let section_id = reader.read_byte("section id")?;
        let payload_len = reader.read_var_u32("section size")?;
        let payload = reader.read_bytes(payload_len as usize, section_id)?;
        match section_id {
            SECTION_CUSTOM => {
                let mut section = Reader::new(payload);
                let name = section.read_name("custom section")?;
                if name == CONTRACT_ENV_META_SECTION_NAME {
                    if parsed.env_meta_present {
                        return Err(WasmAbiError::DuplicateSection {
                            section: CONTRACT_ENV_META_SECTION_NAME,
                        });
                    }
                    parsed.env_meta_present = true;
                    parsed.env_meta = parse_env_meta(section.remaining_bytes())?;
                }
                parsed.custom_sections.push(name);
            }
            SECTION_IMPORT => {
                if seen_import_section {
                    return Err(WasmAbiError::DuplicateSection { section: "import" });
                }
                seen_import_section = true;
                parsed.imports = parse_imports(payload)?;
            }
            SECTION_EXPORT => {
                if seen_export_section {
                    return Err(WasmAbiError::DuplicateSection { section: "export" });
                }
                seen_export_section = true;
                parsed.exports = parse_exports(payload)?;
            }
            // Every other section (type, function, code, data, unknown or
            // future ids) is skipped by length; the ABI surface this
            // auditor reports does not depend on their contents.
            _ => {}
        }
    }

    Ok(parsed)
}

/// Parse the XDR `SCEnvMetaEntry` sequence that follows the
/// `contractenvmetav0` section name. An empty payload declares nothing and
/// yields `None`; the caller reports that as a failed check, not an error.
fn parse_env_meta(payload: &[u8]) -> Result<Option<EnvMetaVersion>, WasmAbiError> {
    let mut offset = 0usize;
    let mut version = None;
    while offset < payload.len() {
        let discriminant = read_be_u32(payload, &mut offset)?;
        if discriminant != ENV_META_INTERFACE_VERSION_DISCRIMINANT {
            return Err(WasmAbiError::UnsupportedEnvMetaEntry { discriminant });
        }
        if version.is_some() {
            return Err(WasmAbiError::DuplicateEnvMetaEntry);
        }
        let protocol_version = read_be_u32(payload, &mut offset)?;
        let pre_release_version = read_be_u32(payload, &mut offset)?;
        version = Some(EnvMetaVersion {
            protocol_version,
            pre_release_version,
        });
    }
    Ok(version)
}

fn read_be_u32(bytes: &[u8], offset: &mut usize) -> Result<u32, WasmAbiError> {
    let end = offset.checked_add(4).filter(|end| *end <= bytes.len());
    let Some(end) = end else {
        return Err(WasmAbiError::TruncatedEnvMeta {
            remaining_bytes: bytes.len() - *offset,
        });
    };
    let value = u32::from_be_bytes([
        bytes[*offset],
        bytes[*offset + 1],
        bytes[*offset + 2],
        bytes[*offset + 3],
    ]);
    *offset = end;
    Ok(value)
}

fn parse_imports(payload: &[u8]) -> Result<Vec<WasmImport>, WasmAbiError> {
    let mut reader = Reader::new(payload);
    let count = reader.read_var_u32("import count")?;
    // Deliberately not pre-sized from `count`: a corrupt count must fail on
    // the first missing entry, not trigger a huge allocation.
    let mut imports = Vec::new();
    for _ in 0..count {
        let module = reader.read_name("import module")?;
        let name = reader.read_name("import")?;
        let kind = ImportKind::from_byte(reader.read_byte("import kind")?)?;
        skip_import_description(&mut reader, kind)?;
        imports.push(WasmImport { module, name, kind });
    }
    reader.finish("import")?;
    Ok(imports)
}

/// Consume the kind-specific description that follows an import's kind byte,
/// so the next entry starts at the right offset.
fn skip_import_description(reader: &mut Reader<'_>, kind: ImportKind) -> Result<(), WasmAbiError> {
    match kind {
        ImportKind::Function => {
            reader.read_var_u32("imported function type index")?;
        }
        ImportKind::Table => {
            // Element (reference) type: a signed LEB128 heap type.
            reader.read_var_i64("imported table element type")?;
            skip_limits(reader)?;
        }
        ImportKind::Memory => {
            skip_limits(reader)?;
        }
        ImportKind::Global => {
            skip_value_type(reader)?;
            let mutability = reader.read_byte("imported global mutability")?;
            // 0x00 const, 0x01 var; 0x02/0x03 are the shared variants from
            // the threads proposal.
            if mutability > 0x03 {
                return Err(WasmAbiError::InvalidMutability(mutability));
            }
        }
        ImportKind::Tag => {
            let attribute = reader.read_byte("imported tag attribute")?;
            if attribute != 0 {
                return Err(WasmAbiError::InvalidTagAttribute(attribute));
            }
            reader.read_var_u32("imported tag type index")?;
        }
    }
    Ok(())
}

/// Consume a limits descriptor: flag bits (has-max `0x01`, shared `0x02`,
/// 64-bit `0x04`), a minimum, and a maximum when the has-max bit is set.
fn skip_limits(reader: &mut Reader<'_>) -> Result<(), WasmAbiError> {
    let flags = reader.read_var_u32("limits flags")?;
    if flags & !0x07 != 0 {
        return Err(WasmAbiError::InvalidLimitsFlags(flags));
    }
    let is_64_bit = flags & 0x04 != 0;
    let read_bound = |reader: &mut Reader<'_>| -> Result<(), WasmAbiError> {
        if is_64_bit {
            reader.read_var_u64("limits bound")?;
        } else {
            reader.read_var_u32("limits bound")?;
        }
        Ok(())
    };
    read_bound(reader)?;
    if flags & 0x01 != 0 {
        read_bound(reader)?;
    }
    Ok(())
}

/// Consume a value type: a single type byte, plus a heap type for the
/// `ref`/`ref null` forms (`0x64`/`0x63`).
fn skip_value_type(reader: &mut Reader<'_>) -> Result<(), WasmAbiError> {
    let byte = reader.read_byte("global value type")?;
    match byte {
        // i32, i64, f32, f64, v128, i8, i16, funcref, externref.
        0x7f | 0x7e | 0x7d | 0x7c | 0x7b | 0x7a | 0x79 | 0x70 | 0x6f => Ok(()),
        // ref / ref null followed by a heap type (signed LEB128).
        0x64 | 0x63 => reader.read_var_i64("global heap type").map(|_| ()),
        other => Err(WasmAbiError::InvalidValueType(other)),
    }
}

fn parse_exports(payload: &[u8]) -> Result<Vec<WasmExport>, WasmAbiError> {
    let mut reader = Reader::new(payload);
    let count = reader.read_var_u32("export count")?;
    let mut exports = Vec::new();
    for _ in 0..count {
        let name = reader.read_name("export")?;
        let kind = ExportKind::from_byte(reader.read_byte("export kind")?)?;
        let index = reader.read_var_u32("export index")?;
        exports.push(WasmExport { name, kind, index });
    }
    reader.finish("export")?;
    Ok(exports)
}

/// Bounds-checked cursor over a byte slice. Every read either consumes
/// exactly the structure it names or returns a typed error; no panics on
/// malformed input.
struct Reader<'a> {
    bytes: &'a [u8],
    offset: usize,
}

impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, offset: 0 }
    }

    fn is_empty(&self) -> bool {
        self.offset >= self.bytes.len()
    }

    fn remaining(&self) -> usize {
        self.bytes.len() - self.offset
    }

    fn remaining_bytes(&self) -> &'a [u8] {
        &self.bytes[self.offset..]
    }

    fn finish(&self, context: &'static str) -> Result<(), WasmAbiError> {
        if self.is_empty() {
            Ok(())
        } else {
            Err(WasmAbiError::TrailingBytes {
                context,
                remaining_bytes: self.remaining(),
            })
        }
    }

    fn read_byte(&mut self, context: &'static str) -> Result<u8, WasmAbiError> {
        let byte = *self
            .bytes
            .get(self.offset)
            .ok_or(WasmAbiError::UnexpectedEof { context })?;
        self.offset += 1;
        Ok(byte)
    }

    /// Read a section payload of `len` bytes.
    fn read_bytes(&mut self, len: usize, section_id: u8) -> Result<&'a [u8], WasmAbiError> {
        let end = self
            .offset
            .checked_add(len)
            .filter(|end| *end <= self.bytes.len())
            .ok_or(WasmAbiError::SectionTooLarge {
                section_id,
                declared_bytes: len as u32,
                remaining_bytes: self.remaining(),
            })?;
        let slice = &self.bytes[self.offset..end];
        self.offset = end;
        Ok(slice)
    }

    fn read_var_u32(&mut self, context: &'static str) -> Result<u32, WasmAbiError> {
        let mut value = 0u32;
        for shift in (0..35).step_by(7) {
            let byte = self.read_byte(context)?;
            if shift == 28 && byte & 0xf0 != 0 {
                return Err(WasmAbiError::InvalidLeb128 { context });
            }
            value |= u32::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return Ok(value);
            }
        }
        Err(WasmAbiError::InvalidLeb128 { context })
    }

    fn read_var_u64(&mut self, context: &'static str) -> Result<u64, WasmAbiError> {
        let mut value = 0u64;
        for shift in (0..70).step_by(7) {
            let byte = self.read_byte(context)?;
            if shift == 63 && byte & 0x7e != 0 {
                return Err(WasmAbiError::InvalidLeb128 { context });
            }
            value |= u64::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return Ok(value);
            }
        }
        Err(WasmAbiError::InvalidLeb128 { context })
    }

    /// Read a signed LEB128 (used for heap types, an s33 in the spec; five
    /// bytes maximum). The value itself is not needed, only its length.
    fn read_var_i64(&mut self, context: &'static str) -> Result<i64, WasmAbiError> {
        let mut value = 0i64;
        let mut shift = 0u32;
        loop {
            if shift >= 35 {
                return Err(WasmAbiError::InvalidLeb128 { context });
            }
            let byte = self.read_byte(context)?;
            value |= i64::from(byte & 0x7f) << shift;
            shift += 7;
            if byte & 0x80 == 0 {
                if shift < 64 && byte & 0x40 != 0 {
                    value |= -1i64 << shift;
                }
                return Ok(value);
            }
        }
    }

    /// Read a WASM name: LEB128 length followed by UTF-8 bytes.
    fn read_name(&mut self, context: &'static str) -> Result<String, WasmAbiError> {
        let len = self.read_var_u32(context)? as usize;
        let end = self
            .offset
            .checked_add(len)
            .filter(|end| *end <= self.bytes.len())
            .ok_or(WasmAbiError::UnexpectedEof { context })?;
        let name = std::str::from_utf8(&self.bytes[self.offset..end])
            .map_err(|_| WasmAbiError::InvalidUtf8Name { context })?
            .to_string();
        self.offset = end;
        Ok(name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ---- Synthetic WASM builders -------------------------------------------

    fn leb128(mut value: u32) -> Vec<u8> {
        let mut bytes = Vec::new();
        loop {
            let mut byte = (value & 0x7f) as u8;
            value >>= 7;
            if value != 0 {
                byte |= 0x80;
            }
            bytes.push(byte);
            if value == 0 {
                return bytes;
            }
        }
    }

    fn name_bytes(name: &str) -> Vec<u8> {
        let mut bytes = leb128(name.len() as u32);
        bytes.extend_from_slice(name.as_bytes());
        bytes
    }

    fn section(id: u8, payload: &[u8]) -> Vec<u8> {
        let mut bytes = vec![id];
        bytes.extend(leb128(payload.len() as u32));
        bytes.extend_from_slice(payload);
        bytes
    }

    fn custom_section(name: &str, content: &[u8]) -> Vec<u8> {
        let mut payload = name_bytes(name);
        payload.extend_from_slice(content);
        section(SECTION_CUSTOM, &payload)
    }

    fn env_meta_entry(protocol: u32, pre_release: u32) -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&0u32.to_be_bytes());
        bytes.extend_from_slice(&protocol.to_be_bytes());
        bytes.extend_from_slice(&pre_release.to_be_bytes());
        bytes
    }

    fn env_meta_section(protocol: u32, pre_release: u32) -> Vec<u8> {
        custom_section(
            CONTRACT_ENV_META_SECTION_NAME,
            &env_meta_entry(protocol, pre_release),
        )
    }

    /// Import entries as `(module, name, kind-and-description bytes)`.
    fn import_section(entries: &[(&str, &str, &[u8])]) -> Vec<u8> {
        let mut payload = leb128(entries.len() as u32);
        for (module, name, description) in entries {
            payload.extend(name_bytes(module));
            payload.extend(name_bytes(name));
            payload.extend_from_slice(description);
        }
        section(SECTION_IMPORT, &payload)
    }

    fn func_import(type_index: u32) -> Vec<u8> {
        let mut bytes = vec![0x00];
        bytes.extend(leb128(type_index));
        bytes
    }

    /// Export entries as `(name, kind byte, index)`.
    fn export_section(entries: &[(&str, u8, u32)]) -> Vec<u8> {
        let mut payload = leb128(entries.len() as u32);
        for (name, kind, index) in entries {
            payload.extend(name_bytes(name));
            payload.push(*kind);
            payload.extend(leb128(*index));
        }
        section(SECTION_EXPORT, &payload)
    }

    fn module(sections: &[Vec<u8>]) -> Vec<u8> {
        let mut bytes = b"\0asm\x01\0\0\0".to_vec();
        for section in sections {
            bytes.extend_from_slice(section);
        }
        bytes
    }

    /// A realistic, fully passing artifact: env-meta protocol 22, two `env`
    /// host-function imports, two function exports plus a memory export.
    fn valid_module() -> Vec<u8> {
        let host_a = func_import(0);
        let host_b = func_import(1);
        module(&[
            import_section(&[("env", "_", &host_a), ("env", "host_fn", &host_b)]),
            export_section(&[("transfer", 0, 0), ("balance", 0, 1), ("memory", 2, 0)]),
            env_meta_section(22, 0),
        ])
    }

    fn check<'a>(report: &'a WasmAbiReport, name: &str) -> &'a WasmAbiCheck {
        report
            .checks
            .iter()
            .find(|check| check.name == name)
            .unwrap_or_else(|| panic!("no check named {name}"))
    }

    // ---- Happy paths --------------------------------------------------------

    #[test]
    fn valid_module_passes_all_checks() {
        let wasm = valid_module();
        let report = WasmEnvMetaAuditor::new()
            .with_protocol_bounds(21, 23)
            .audit(&wasm)
            .unwrap();

        assert!(report.passed(), "checks: {:?}", report.checks);
        assert!(report.failed_checks().is_empty());
        assert_eq!(report.size_bytes, wasm.len() as u64);
        assert_eq!(report.max_size_bytes, 64 * 1024);
        assert!(report.env_meta_present);
        assert_eq!(
            report.env_meta,
            Some(EnvMetaVersion {
                protocol_version: 22,
                pre_release_version: 0
            })
        );
        assert_eq!(report.protocol_version(), Some(22));
        assert_eq!(report.function_export_count, 2);
        assert_eq!(report.exported_functions, ["transfer", "balance"]);
        assert_eq!(report.exports.len(), 3);
        assert_eq!(report.imports.len(), 2);
        assert_eq!(report.imported_modules, ["env"]);
        assert!(report.unexpected_imports.is_empty());
        assert!(report.disallowed_imports.is_empty());
        assert_eq!(report.custom_sections, [CONTRACT_ENV_META_SECTION_NAME]);
        assert_eq!(report.checks.len(), 5);
    }

    #[test]
    fn report_serializes_to_json_and_markdown() {
        let report = WasmEnvMetaAuditor::new().audit(&valid_module()).unwrap();
        let json = report.to_json().unwrap();
        assert!(json.contains("\"protocol_version\": 22"));
        assert!(json.contains("\"function_export_count\": 2"));
        assert!(json.contains("\"name\": \"protocol_version_bounds\""));
        let round_tripped: WasmAbiReport = serde_json::from_str(&json).unwrap();
        assert_eq!(round_tripped, report);

        let markdown = report.to_markdown();
        assert!(markdown.contains("WASM ABI audit: PASS"));
        assert!(markdown.contains("transfer, balance"));
    }

    #[test]
    fn minimal_header_only_module_fails_env_meta_checks_without_erroring() {
        let report = WasmEnvMetaAuditor::new().audit(b"\0asm\x01\0\0\0").unwrap();
        assert!(!report.passed());
        assert!(!report.env_meta_present);
        assert_eq!(report.env_meta, None);
        assert_eq!(report.function_export_count, 0);
        assert!(check(&report, "size_limit").passed);
        assert!(!check(&report, "env_meta_present").passed);
        assert!(check(&report, "env_meta_present")
            .detail
            .contains("missing"));
        assert!(!check(&report, "protocol_version_bounds").passed);
        assert!(check(&report, "allowed_import_modules").passed);
        assert!(check(&report, "no_disallowed_imports").passed);
    }

    #[test]
    fn env_meta_not_required_when_disabled() {
        let report = WasmEnvMetaAuditor::new()
            .with_require_env_meta(false)
            .audit(b"\0asm\x01\0\0\0")
            .unwrap();
        assert!(report.passed(), "checks: {:?}", report.checks);
    }

    #[test]
    fn empty_env_meta_section_is_reported_as_declaring_nothing() {
        let wasm = module(&[custom_section(CONTRACT_ENV_META_SECTION_NAME, &[])]);
        let report = WasmEnvMetaAuditor::new().audit(&wasm).unwrap();
        assert!(report.env_meta_present);
        assert_eq!(report.env_meta, None);
        assert!(!check(&report, "env_meta_present").passed);
        assert!(check(&report, "env_meta_present")
            .detail
            .contains("declares no interface version"));
    }

    #[test]
    fn pre_release_version_is_extracted() {
        let wasm = module(&[env_meta_section(23, 7)]);
        let report = WasmEnvMetaAuditor::new()
            .with_target_protocol(23)
            .audit(&wasm)
            .unwrap();
        assert!(report.passed(), "checks: {:?}", report.checks);
        assert_eq!(report.env_meta.unwrap().pre_release_version, 7);
    }

    #[test]
    fn other_custom_sections_are_listed_and_skipped() {
        let wasm = module(&[
            custom_section("name", &[1, 2, 3]),
            custom_section("contractspecv0", &[9; 16]),
            env_meta_section(22, 0),
            export_section(&[("run", 0, 0)]),
        ]);
        let report = WasmEnvMetaAuditor::new().audit(&wasm).unwrap();
        assert!(report.passed(), "checks: {:?}", report.checks);
        assert_eq!(
            report.custom_sections,
            ["name", "contractspecv0", CONTRACT_ENV_META_SECTION_NAME]
        );
        assert_eq!(report.exported_functions, ["run"]);
    }

    #[test]
    fn non_function_exports_are_not_counted_as_functions() {
        let wasm = module(&[
            export_section(&[("memory", 2, 0), ("table", 1, 0), ("run", 0, 3)]),
            env_meta_section(22, 0),
        ]);
        let report = WasmEnvMetaAuditor::new().audit(&wasm).unwrap();
        assert_eq!(report.function_export_count, 1);
        assert_eq!(report.exported_functions, ["run"]);
        assert_eq!(report.exports[2].index, 3);
        assert_eq!(report.exports[0].kind, ExportKind::Memory);
    }

    #[test]
    fn all_import_kinds_are_skipped_correctly() {
        // Table: funcref (0x70), limits flags 0x01 (has max), min 1, max 10.
        let table = [0x01, 0x70, 0x01, 0x01, 0x0a];
        // Memory: limits flags 0x03 (has max + shared), min 1, max 2.
        let memory = [0x02, 0x03, 0x01, 0x02];
        // Memory64: flags 0x05 (has max + 64-bit), min/max as u64 LEB128.
        let memory64 = [0x02, 0x05, 0x01, 0x02];
        // Global: i64 (0x7e), mutable.
        let global = [0x03, 0x7e, 0x01];
        // Global ref type: ref null (0x63) + heap type funcref (0x70), const.
        let ref_global = [0x03, 0x63, 0x70, 0x00];
        // Tag: attribute 0, type index 0.
        let tag = [0x04, 0x00, 0x00];
        let func = func_import(0);
        let wasm = module(&[
            import_section(&[
                ("env", "tbl", &table),
                ("env", "mem", &memory),
                ("env", "mem64", &memory64),
                ("env", "glob", &global),
                ("env", "ref_glob", &ref_global),
                ("env", "tag", &tag),
                // A trailing function import proves every description above
                // was consumed at exactly the right length.
                ("env", "after", &func),
            ]),
            env_meta_section(22, 0),
        ]);
        let report = WasmEnvMetaAuditor::new().audit(&wasm).unwrap();
        assert!(report.passed(), "checks: {:?}", report.checks);
        let kinds: Vec<ImportKind> = report.imports.iter().map(|i| i.kind).collect();
        assert_eq!(
            kinds,
            [
                ImportKind::Table,
                ImportKind::Memory,
                ImportKind::Memory,
                ImportKind::Global,
                ImportKind::Global,
                ImportKind::Tag,
                ImportKind::Function,
            ]
        );
        assert_eq!(report.imports[6].qualified_name(), "env.after");
    }

    #[test]
    fn imported_modules_are_deduplicated_and_sorted() {
        let func = func_import(0);
        let wasm = module(&[
            import_section(&[
                ("zeta", "a", &func),
                ("env", "b", &func),
                ("zeta", "c", &func),
                ("alpha", "d", &func),
            ]),
            env_meta_section(22, 0),
        ]);
        let report = WasmEnvMetaAuditor::new()
            .with_allowed_modules(["env", "zeta", "alpha"])
            .audit(&wasm)
            .unwrap();
        assert_eq!(report.imported_modules, ["alpha", "env", "zeta"]);
        assert!(report.passed(), "checks: {:?}", report.checks);
    }

    // ---- Rule violations ----------------------------------------------------

    #[test]
    fn oversized_module_fails_size_check() {
        let padding = vec![0u8; 70 * 1024];
        let wasm = module(&[
            custom_section("pad", &padding),
            env_meta_section(22, 0),
            export_section(&[("run", 0, 0)]),
        ]);
        assert!(wasm.len() as u64 > DEFAULT_MAX_WASM_ABI_SIZE_BYTES);
        let report = WasmEnvMetaAuditor::new().audit(&wasm).unwrap();
        assert!(!report.passed());
        let size = check(&report, "size_limit");
        assert!(!size.passed);
        assert!(size.detail.contains("exceeds 65536 byte limit"), "{size:?}");
        // The rest of the artifact still parses and passes its own checks.
        assert!(check(&report, "protocol_version_bounds").passed);
        assert_eq!(report.exported_functions, ["run"]);
    }

    #[test]
    fn custom_size_limit_is_enforced() {
        let wasm = valid_module();
        let report = WasmEnvMetaAuditor::new()
            .with_max_size_bytes(wasm.len() as u64 - 1)
            .audit(&wasm)
            .unwrap();
        assert!(!check(&report, "size_limit").passed);

        let exact = WasmEnvMetaAuditor::new()
            .with_max_size_bytes(wasm.len() as u64)
            .audit(&wasm)
            .unwrap();
        assert!(check(&exact, "size_limit").passed);
    }

    #[test]
    fn protocol_version_outside_bounds_is_a_mismatch() {
        for (protocol, bounds) in [(20, (21, 23)), (24, (21, 23)), (22, (23, 23))] {
            let wasm = module(&[env_meta_section(protocol, 0)]);
            let report = WasmEnvMetaAuditor::new()
                .with_protocol_bounds(bounds.0, bounds.1)
                .audit(&wasm)
                .unwrap();
            assert!(!report.passed(), "protocol {protocol} bounds {bounds:?}");
            let bounds_check = check(&report, "protocol_version_bounds");
            assert!(!bounds_check.passed);
            assert!(
                bounds_check.detail.contains("version mismatch"),
                "{bounds_check:?}"
            );
            // Presence itself is fine; only the bounds fail.
            assert!(check(&report, "env_meta_present").passed);
        }
    }

    #[test]
    fn protocol_bounds_are_inclusive() {
        for protocol in [21, 22, 23] {
            let wasm = module(&[env_meta_section(protocol, 0)]);
            let report = WasmEnvMetaAuditor::new()
                .with_protocol_bounds(21, 23)
                .audit(&wasm)
                .unwrap();
            assert!(report.passed(), "protocol {protocol}: {:?}", report.checks);
        }
    }

    #[test]
    fn unexpected_import_modules_are_flagged() {
        let func = func_import(0);
        let wasm = module(&[
            import_section(&[
                ("env", "host_fn", &func),
                ("wasi_snapshot_preview1", "fd_write", &func),
                ("G", "legacy", &func),
            ]),
            env_meta_section(22, 0),
        ]);
        let report = WasmEnvMetaAuditor::new().audit(&wasm).unwrap();
        assert!(!report.passed());
        let unexpected: Vec<String> = report
            .unexpected_imports
            .iter()
            .map(|import| import.qualified_name())
            .collect();
        assert_eq!(unexpected, ["wasi_snapshot_preview1.fd_write", "G.legacy"]);
        let modules_check = check(&report, "allowed_import_modules");
        assert!(!modules_check.passed);
        assert!(modules_check
            .detail
            .contains("wasi_snapshot_preview1.fd_write"));

        // Extending the allowlist clears the failure.
        let allowed = WasmEnvMetaAuditor::new()
            .with_allowed_module("wasi_snapshot_preview1")
            .with_allowed_module("G")
            .audit(&wasm)
            .unwrap();
        assert!(allowed.passed(), "checks: {:?}", allowed.checks);
    }

    #[test]
    fn floating_point_and_non_deterministic_imports_are_flagged() {
        let func = func_import(0);
        let wasm = module(&[
            import_section(&[
                ("env", "f64_add", &func),
                ("env", "float_to_int", &func),
                ("env", "get_random_bytes", &func),
                ("env", "clock_time_get", &func),
                ("env", "ledger_timestamp", &func),
                ("env", "host_fn", &func),
            ]),
            env_meta_section(22, 0),
        ]);
        let report = WasmEnvMetaAuditor::new().audit(&wasm).unwrap();
        assert!(!report.passed());
        let flagged: Vec<(&str, DisallowedImportReason)> = report
            .disallowed_imports
            .iter()
            .map(|import| (import.name.as_str(), import.reason))
            .collect();
        assert_eq!(
            flagged,
            [
                ("f64_add", DisallowedImportReason::FloatingPoint),
                ("float_to_int", DisallowedImportReason::FloatingPoint),
                ("get_random_bytes", DisallowedImportReason::NonDeterministic),
                ("clock_time_get", DisallowedImportReason::NonDeterministic),
                ("ledger_timestamp", DisallowedImportReason::NonDeterministic),
            ]
        );
        assert!(!check(&report, "no_disallowed_imports").passed);
        // They still come from the allowed module.
        assert!(check(&report, "allowed_import_modules").passed);
    }

    #[test]
    fn disallowed_matching_avoids_substring_false_positives() {
        let func = func_import(0);
        let wasm = module(&[
            import_section(&[
                ("env", "validate", &func),
                ("env", "candidate_count", &func),
                ("env", "sometimes", &func),
                ("env", "seedling", &func),
                ("env", "_", &func),
            ]),
            env_meta_section(22, 0),
        ]);
        let report = WasmEnvMetaAuditor::new().audit(&wasm).unwrap();
        assert!(
            report.disallowed_imports.is_empty(),
            "{:?}",
            report.disallowed_imports
        );
        assert!(report.passed(), "checks: {:?}", report.checks);
    }

    #[test]
    fn camel_case_disallowed_names_are_flagged() {
        let func = func_import(0);
        let wasm = module(&[
            import_section(&[
                ("env", "getRandomBytes", &func),
                ("env", "currentTime", &func),
            ]),
            env_meta_section(22, 0),
        ]);
        let report = WasmEnvMetaAuditor::new().audit(&wasm).unwrap();
        assert_eq!(report.disallowed_imports.len(), 2);
    }

    // ---- Malformed input ----------------------------------------------------

    #[test]
    fn malformed_headers_are_typed_errors() {
        let auditor = WasmEnvMetaAuditor::new();
        assert_eq!(
            auditor.audit(b"").unwrap_err(),
            WasmAbiError::TooShort { len: 0 }
        );
        assert_eq!(
            auditor.audit(b"\0asm\x01").unwrap_err(),
            WasmAbiError::TooShort { len: 5 }
        );
        assert_eq!(
            auditor.audit(b"not wasm at all").unwrap_err(),
            WasmAbiError::InvalidMagic
        );
        assert_eq!(
            auditor.audit(b"\0asm\x02\0\0\0").unwrap_err(),
            WasmAbiError::UnsupportedVersion {
                version: [2, 0, 0, 0]
            }
        );
    }

    #[test]
    fn truncated_and_oversized_sections_are_typed_errors() {
        let auditor = WasmEnvMetaAuditor::new();
        // Section declares 5 payload bytes, only 1 follows.
        let truncated = b"\0asm\x01\0\0\0\x01\x05\x00";
        assert_eq!(
            auditor.audit(truncated).unwrap_err(),
            WasmAbiError::SectionTooLarge {
                section_id: 1,
                declared_bytes: 5,
                remaining_bytes: 1
            }
        );
        // Section id with no size byte at all.
        let dangling = b"\0asm\x01\0\0\0\x01";
        assert!(matches!(
            auditor.audit(dangling).unwrap_err(),
            WasmAbiError::UnexpectedEof { .. }
        ));
        // Overlong LEB128 section size.
        let bad_leb = b"\0asm\x01\0\0\0\x01\xff\xff\xff\xff\x7f\x00";
        assert!(matches!(
            auditor.audit(bad_leb).unwrap_err(),
            WasmAbiError::InvalidLeb128 { .. }
        ));
    }

    #[test]
    fn malformed_names_and_kinds_are_typed_errors() {
        let auditor = WasmEnvMetaAuditor::new();

        // Custom section name is not UTF-8.
        let bad_name = module(&[section(0, &[2, 0xff, 0xfe])]);
        assert!(matches!(
            auditor.audit(&bad_name).unwrap_err(),
            WasmAbiError::InvalidUtf8Name { .. }
        ));

        // Custom section name length runs past the payload.
        let long_name = module(&[section(0, &[9, b'x'])]);
        assert!(matches!(
            auditor.audit(&long_name).unwrap_err(),
            WasmAbiError::UnexpectedEof { .. }
        ));

        // Unknown import kind.
        let bad_import = module(&[import_section(&[("env", "x", &[0x09, 0x00])])]);
        assert_eq!(
            auditor.audit(&bad_import).unwrap_err(),
            WasmAbiError::InvalidImportKind(0x09)
        );

        // Unknown export kind.
        let bad_export = module(&[export_section(&[("x", 0x09, 0)])]);
        assert_eq!(
            auditor.audit(&bad_export).unwrap_err(),
            WasmAbiError::InvalidExportKind(0x09)
        );

        // Import count promises an entry that is not there.
        let short_imports = module(&[section(SECTION_IMPORT, &[2])]);
        assert!(matches!(
            auditor.audit(&short_imports).unwrap_err(),
            WasmAbiError::UnexpectedEof { .. }
        ));

        // Trailing garbage after the last export entry.
        let mut payload = leb128(1);
        payload.extend(name_bytes("run"));
        payload.extend_from_slice(&[0x00, 0x00, 0xaa]);
        let trailing = module(&[section(SECTION_EXPORT, &payload)]);
        assert_eq!(
            auditor.audit(&trailing).unwrap_err(),
            WasmAbiError::TrailingBytes {
                context: "export",
                remaining_bytes: 1
            }
        );
    }

    #[test]
    fn malformed_import_descriptions_are_typed_errors() {
        let auditor = WasmEnvMetaAuditor::new();
        // Memory limits with unknown flag bits.
        let bad_limits = module(&[import_section(&[("env", "mem", &[0x02, 0x08, 0x01])])]);
        assert_eq!(
            auditor.audit(&bad_limits).unwrap_err(),
            WasmAbiError::InvalidLimitsFlags(0x08)
        );
        // Global with unknown value type.
        let bad_global = module(&[import_section(&[("env", "g", &[0x03, 0x00, 0x00])])]);
        assert_eq!(
            auditor.audit(&bad_global).unwrap_err(),
            WasmAbiError::InvalidValueType(0x00)
        );
        // Global with unknown mutability.
        let bad_mutability = module(&[import_section(&[("env", "g", &[0x03, 0x7f, 0x09])])]);
        assert_eq!(
            auditor.audit(&bad_mutability).unwrap_err(),
            WasmAbiError::InvalidMutability(0x09)
        );
    }

    #[test]
    fn malformed_env_meta_is_a_typed_error() {
        let auditor = WasmEnvMetaAuditor::new();

        // Discriminant only, versions missing.
        let truncated = module(&[custom_section(
            CONTRACT_ENV_META_SECTION_NAME,
            &0u32.to_be_bytes(),
        )]);
        assert!(matches!(
            auditor.audit(&truncated).unwrap_err(),
            WasmAbiError::TruncatedEnvMeta { .. }
        ));

        // Unknown SCEnvMetaEntry discriminant.
        let mut unknown = Vec::new();
        unknown.extend_from_slice(&9u32.to_be_bytes());
        unknown.extend_from_slice(&22u32.to_be_bytes());
        let unknown = module(&[custom_section(CONTRACT_ENV_META_SECTION_NAME, &unknown)]);
        assert_eq!(
            auditor.audit(&unknown).unwrap_err(),
            WasmAbiError::UnsupportedEnvMetaEntry { discriminant: 9 }
        );

        // Interface version declared twice in one section.
        let mut twice = env_meta_entry(22, 0);
        twice.extend(env_meta_entry(22, 0));
        let twice = module(&[custom_section(CONTRACT_ENV_META_SECTION_NAME, &twice)]);
        assert_eq!(
            auditor.audit(&twice).unwrap_err(),
            WasmAbiError::DuplicateEnvMetaEntry
        );

        // Two contractenvmetav0 sections.
        let duplicated = module(&[env_meta_section(22, 0), env_meta_section(22, 0)]);
        assert!(matches!(
            auditor.audit(&duplicated).unwrap_err(),
            WasmAbiError::DuplicateSection { .. }
        ));
    }

    #[test]
    fn duplicate_import_and_export_sections_are_typed_errors() {
        let auditor = WasmEnvMetaAuditor::new();
        let func = func_import(0);
        let imports = module(&[
            import_section(&[("env", "a", &func)]),
            import_section(&[("env", "b", &func)]),
        ]);
        assert!(matches!(
            auditor.audit(&imports).unwrap_err(),
            WasmAbiError::DuplicateSection { section: "import" }
        ));
        let exports = module(&[
            export_section(&[("a", 0, 0)]),
            export_section(&[("b", 0, 1)]),
        ]);
        assert!(matches!(
            auditor.audit(&exports).unwrap_err(),
            WasmAbiError::DuplicateSection { section: "export" }
        ));
    }

    #[test]
    fn invalid_configuration_is_a_typed_error() {
        let wasm = valid_module();
        assert!(matches!(
            WasmEnvMetaAuditor::new()
                .with_protocol_bounds(23, 21)
                .audit(&wasm)
                .unwrap_err(),
            WasmAbiError::InvalidConfiguration(_)
        ));
        assert!(matches!(
            WasmEnvMetaAuditor::new()
                .with_max_size_bytes(0)
                .audit(&wasm)
                .unwrap_err(),
            WasmAbiError::InvalidConfiguration(_)
        ));
    }

    #[test]
    fn error_messages_are_descriptive() {
        assert!(WasmAbiError::InvalidMagic.to_string().contains("magic"));
        assert!(WasmAbiError::SectionTooLarge {
            section_id: 2,
            declared_bytes: 100,
            remaining_bytes: 3
        }
        .to_string()
        .contains("section 2 declares 100"));
        // Errors compose with the standard error trait.
        let error: Box<dyn std::error::Error> = Box::new(WasmAbiError::DuplicateEnvMetaEntry);
        assert!(error.to_string().contains("contractenvmetav0"));
    }

    // ---- Diffing ------------------------------------------------------------

    #[test]
    fn diff_reports_added_removed_exports_and_growth() {
        let func = func_import(0);
        let old = module(&[
            import_section(&[("env", "host_fn", &func)]),
            export_section(&[("transfer", 0, 0), ("balance", 0, 1), ("memory", 2, 0)]),
            env_meta_section(21, 0),
        ]);
        let padding = vec![0u8; 1024];
        let new = module(&[
            import_section(&[("env", "host_fn", &func), ("env", "new_host_fn", &func)]),
            export_section(&[("balance", 0, 0), ("mint", 0, 1), ("memory", 2, 0)]),
            custom_section("pad", &padding),
            env_meta_section(22, 0),
        ]);

        let diff = diff_wasm_abi(&old, &new).unwrap();
        assert_eq!(diff.added_exports(), ["mint"]);
        assert_eq!(diff.removed_exports(), ["transfer"]);
        assert_eq!(diff.unchanged_function_exports, ["balance"]);
        assert_eq!(diff.added_imports, ["env.new_host_fn"]);
        assert!(diff.removed_imports.is_empty());
        assert_eq!(diff.old_protocol_version, Some(21));
        assert_eq!(diff.new_protocol_version, Some(22));
        assert_eq!(diff.old_size_bytes, old.len() as u64);
        assert_eq!(diff.new_size_bytes, new.len() as u64);
        assert_eq!(diff.size_delta_bytes, new.len() as i64 - old.len() as i64);
        assert!(diff.size_delta_bytes > 1024);
        assert!(diff.size_growth_percent > 0.0);
        assert!(diff.grew());
        assert!(diff.has_breaking_changes());

        let json = diff.to_json().unwrap();
        assert!(json.contains("\"added_function_exports\""));
        assert!(diff
            .to_markdown()
            .contains("Removed function exports: transfer"));
    }

    #[test]
    fn diff_of_identical_artifacts_is_empty() {
        let wasm = valid_module();
        let diff = WasmEnvMetaAuditor::new().diff(&wasm, &wasm).unwrap();
        assert!(diff.added_function_exports.is_empty());
        assert!(diff.removed_function_exports.is_empty());
        assert_eq!(diff.unchanged_function_exports, ["balance", "transfer"]);
        assert_eq!(diff.size_delta_bytes, 0);
        assert!(diff.size_growth_percent.abs() < f64::EPSILON);
        assert!(!diff.grew());
        assert!(!diff.has_breaking_changes());
    }

    #[test]
    fn diff_reports_shrinkage_as_negative_growth() {
        let padding = vec![0u8; 2048];
        let big = module(&[
            custom_section("pad", &padding),
            export_section(&[("run", 0, 0)]),
            env_meta_section(22, 0),
        ]);
        let small = module(&[export_section(&[("run", 0, 0)]), env_meta_section(22, 0)]);
        let diff = diff_wasm_abi(&big, &small).unwrap();
        assert!(diff.size_delta_bytes < 0);
        assert!(diff.size_growth_percent < 0.0);
        assert!(!diff.grew());
        assert!(!diff.has_breaking_changes());
    }

    #[test]
    fn diff_rejects_malformed_artifacts() {
        let wasm = valid_module();
        assert_eq!(
            diff_wasm_abi(b"junk", &wasm).unwrap_err(),
            WasmAbiError::TooShort { len: 4 }
        );
        assert_eq!(
            diff_wasm_abi(&wasm, b"\0asm\x09\0\0\0").unwrap_err(),
            WasmAbiError::UnsupportedVersion {
                version: [9, 0, 0, 0]
            }
        );
    }

    #[test]
    fn auditor_defaults_and_getters() {
        let auditor = WasmEnvMetaAuditor::default();
        assert_eq!(auditor.min_protocol_version(), 0);
        assert_eq!(auditor.max_protocol_version(), u32::MAX);
        assert_eq!(auditor.max_size_bytes(), DEFAULT_MAX_WASM_ABI_SIZE_BYTES);
        assert_eq!(auditor.allowed_modules(), ["env"]);

        let configured = WasmEnvMetaAuditor::new()
            .with_min_protocol_version(20)
            .with_max_protocol_version(23)
            .with_allowed_modules(Vec::<String>::new());
        assert_eq!(configured.min_protocol_version(), 20);
        assert_eq!(configured.max_protocol_version(), 23);
        assert!(configured.allowed_modules().is_empty());
        // With an empty allowlist every import is unexpected.
        let report = configured.audit(&valid_module()).unwrap();
        assert_eq!(report.unexpected_imports.len(), 2);
    }
}
