//! Exact XDR sizes of contract values, where the bytes go, and how to spend
//! fewer of them.
//!
//! Rent and write fees are charged per XDR byte, so a value's encoding is its
//! cost. [`XdrSizeProfiler`] measures a value exactly as
//! `soroban_env_host::xdr::WriteXdr` encodes it, splits a map or
//! `#[contracttype]` struct into container header, key and value bytes, and
//! suggests layout changes with the bytes each would save. Two candidate
//! layouts can be compared side by side, with the byte difference priced as a
//! year of persistent rent.
//!
//! Sizes follow the XDR rules the ledger uses:
//!
//! - every `ScVal` starts with a 4-byte type discriminant;
//! - a map or vector adds a 4-byte "present" flag and a 4-byte length;
//! - a symbol, string or byte array adds a 4-byte length and pads its content
//!   to a multiple of 4 bytes;
//! - `u32`/`i32` take 8 bytes in all, `u64`/`i64` 12, `u128`/`i128` 20 and
//!   `u256`/`i256` 36.
//!
//! A `#[contracttype]` struct encodes as a map keyed by its field names (as
//! symbols, sorted), a unit enum variant as a one-element vector holding the
//! variant name, and a `#[repr(u32)]` integer enum as a plain `u32`. That is why
//! the hints below exist: field names are paid for in every stored copy, and an
//! integer enum key is far smaller than a string or a named variant.
//!
//! Hints are read from one sample value, so a hint such as "this `i128` would
//! fit a `u32`" says what the sample holds, not what the field may need to
//! hold. Treat savings as estimates of independent changes; they do not add up
//! when two hints touch the same field.

use std::fmt::Write as _;

use soroban_sdk::xdr::{Limits, ScMap, ScVal, WriteXdr};
use soroban_sdk::{Env, IntoVal, TryFromVal, Val};

use crate::footprint::{FootprintSnapshot, RentParameters};
use crate::storage::{render, StorageTier};

/// Ledgers closed in a 365-day year at the network's 5-second close time.
pub const LEDGERS_PER_YEAR: u32 = 6_307_200;

/// Field names longer than this many bytes draw a [`HintKind::LongKey`] hint.
/// Nine is the most `symbol_short!` accepts.
pub const DEFAULT_MAX_KEY_LEN: usize = 9;

/// The exact XDR length of any ledger value.
pub fn xdr_size(value: &impl WriteXdr) -> u64 {
    value
        .to_xdr(Limits::none())
        .map_or(0, |bytes| bytes.len() as u64)
}

/// The size of one map entry or struct field.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FieldSize {
    /// The key rendered as text: the field name for a struct.
    pub name: String,
    /// The value's `ScVal` type, such as `u32` or `map`.
    pub kind: &'static str,
    pub key_bytes: u64,
    pub value_bytes: u64,
    /// Zero bytes XDR added to pad the key and value to 4-byte boundaries.
    pub padding_bytes: u64,
}

impl FieldSize {
    pub fn total_bytes(&self) -> u64 {
        self.key_bytes + self.value_bytes
    }
}

/// What a [`PackingHint`] suggests.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HintKind {
    /// A field name longer than the configured limit; shorten it to `max_len`.
    LongKey { len: usize, max_len: usize },
    /// A string or bytes map key; a `#[repr(u32)]` enum key encodes in 8 bytes.
    StringKey,
    /// A unit enum variant (a vector holding one symbol); a `#[repr(u32)]` enum
    /// encodes in 8 bytes.
    IntegerEnum,
    /// An integer wider than the sample value needs.
    NarrowInteger {
        from: &'static str,
        to: &'static str,
    },
    /// A field holding `void` (an unset `Option`), which still pays for its
    /// key; move rarely set fields out of the struct.
    SparseField,
    /// The same value as another field; store it once.
    DuplicateValue { of: String },
    /// A map or vector with a single element; inline the element.
    FlattenNesting,
}

impl HintKind {
    fn describe(&self) -> String {
        match self {
            HintKind::LongKey { len, max_len } => {
                format!("{len}-byte key; shorten to {max_len} bytes or fewer")
            }
            HintKind::StringKey => "string key; use a `#[repr(u32)]` enum key".to_string(),
            HintKind::IntegerEnum => {
                "named enum variant; use a `#[repr(u32)]` integer enum".to_string()
            }
            HintKind::NarrowInteger { from, to } => format!("`{from}` value fits in `{to}`"),
            HintKind::SparseField => "unset optional field still pays for its key".to_string(),
            HintKind::DuplicateValue { of } => format!("same value as `{of}`; store it once"),
            HintKind::FlattenNesting => "single-element container; inline it".to_string(),
        }
    }
}

/// One suggested layout change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackingHint {
    /// Dotted path to the field (`outer.inner`), or `<value>` for the value
    /// itself.
    pub path: String,
    pub kind: HintKind,
    /// Bytes the change would save on this value.
    pub savings_bytes: u64,
}

/// The measured layout of one value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SizeProfile {
    /// The value's `ScVal` type.
    pub kind: &'static str,
    /// Exact XDR length.
    pub total_bytes: u64,
    /// Bytes outside the fields: the type tag, plus a container's present flag
    /// and length. For a scalar this is the type tag alone.
    pub header_bytes: u64,
    /// Bytes spent on map keys (struct field names).
    pub key_bytes: u64,
    /// Bytes spent on the values themselves.
    pub value_bytes: u64,
    /// Padding inside the value, at any depth.
    pub padding_bytes: u64,
    /// One row per map entry or struct field, in encoded order. Empty for a
    /// value that is not a map.
    pub fields: Vec<FieldSize>,
    pub hints: Vec<PackingHint>,
}

impl SizeProfile {
    /// The share of the encoding that is header and keys rather than values.
    pub fn overhead_ratio(&self) -> f64 {
        if self.total_bytes == 0 {
            return 0.0;
        }
        (self.header_bytes + self.key_bytes) as f64 / self.total_bytes as f64
    }

    /// The sum of every hint's savings.
    pub fn potential_savings(&self) -> u64 {
        self.hints.iter().map(|hint| hint.savings_bytes).sum()
    }

    /// A Markdown report: totals, one row per field, then the hints.
    pub fn to_markdown(&self) -> String {
        let mut md = format!("## XDR size profile (`{}`)\n\n", self.kind);
        md.push_str("| Total bytes | Header | Keys | Values | Padding | Overhead |\n");
        md.push_str("|---|---|---|---|---|---|\n");
        let _ = writeln!(
            md,
            "| {} | {} | {} | {} | {} | {:.1}% |",
            self.total_bytes,
            self.header_bytes,
            self.key_bytes,
            self.value_bytes,
            self.padding_bytes,
            self.overhead_ratio() * 100.0
        );
        if !self.fields.is_empty() {
            md.push_str("\n| Field | Type | Key bytes | Value bytes | Padding | Total |\n");
            md.push_str("|---|---|---|---|---|---|\n");
            for field in &self.fields {
                let _ = writeln!(
                    md,
                    "| {} | {} | {} | {} | {} | {} |",
                    cell(&field.name),
                    field.kind,
                    field.key_bytes,
                    field.value_bytes,
                    field.padding_bytes,
                    field.total_bytes()
                );
            }
        }
        if !self.hints.is_empty() {
            md.push_str("\n### Packing hints\n\n");
            md.push_str("| Field | Suggestion | Saves (bytes) |\n|---|---|---|\n");
            for hint in &self.hints {
                let _ = writeln!(
                    md,
                    "| {} | {} | {} |",
                    cell(&hint.path),
                    hint.kind.describe(),
                    hint.savings_bytes
                );
            }
        }
        md
    }
}

/// Two layouts of the same data, measured and priced.
#[derive(Clone, Debug, PartialEq)]
pub struct LayoutComparison {
    pub baseline: SizeProfile,
    pub candidate: SizeProfile,
    /// `baseline - candidate`; positive when the candidate is smaller.
    pub byte_savings: i64,
    /// Ledgers the rent figures cover.
    pub ledgers: u32,
    /// Stroops to keep the baseline as a persistent entry for `ledgers`.
    pub baseline_rent: u64,
    /// The same for the candidate.
    pub candidate_rent: u64,
}

impl LayoutComparison {
    /// `baseline_rent - candidate_rent`; positive when the candidate is cheaper.
    pub fn rent_savings(&self) -> i64 {
        self.baseline_rent as i64 - self.candidate_rent as i64
    }

    /// A Markdown table with both layouts side by side.
    pub fn to_markdown(&self) -> String {
        let (a, b) = (&self.baseline, &self.candidate);
        let mut md = String::from("## Layout comparison\n\n");
        md.push_str("| | Baseline | Candidate | Savings |\n|---|---|---|---|\n");
        for (label, x, y) in [
            ("Total bytes", a.total_bytes, b.total_bytes),
            ("Header bytes", a.header_bytes, b.header_bytes),
            ("Key bytes", a.key_bytes, b.key_bytes),
            ("Value bytes", a.value_bytes, b.value_bytes),
            ("Padding bytes", a.padding_bytes, b.padding_bytes),
        ] {
            let _ = writeln!(md, "| {label} | {x} | {y} | {} |", x as i64 - y as i64);
        }
        let _ = writeln!(
            md,
            "| Rent over {} ledgers (stroops) | {} | {} | {} |",
            self.ledgers,
            self.baseline_rent,
            self.candidate_rent,
            self.rent_savings()
        );
        md
    }
}

/// Measures values and compares layouts.
#[derive(Clone, Debug)]
pub struct XdrSizeProfiler {
    max_key_len: usize,
    rent: RentParameters,
    ledgers: u32,
}

impl Default for XdrSizeProfiler {
    fn default() -> Self {
        Self {
            max_key_len: DEFAULT_MAX_KEY_LEN,
            rent: RentParameters::default(),
            ledgers: LEDGERS_PER_YEAR,
        }
    }
}

impl XdrSizeProfiler {
    pub fn new() -> Self {
        Self::default()
    }

    /// Field names longer than `len` bytes draw a [`HintKind::LongKey`] hint.
    pub fn with_max_key_len(mut self, len: usize) -> Self {
        self.max_key_len = len;
        self
    }

    /// Price comparisons with these fee parameters instead of the protocol 23
    /// defaults.
    pub fn with_rent_parameters(mut self, rent: RentParameters) -> Self {
        self.rent = rent;
        self
    }

    /// Price comparisons over `ledgers` instead of [`LEDGERS_PER_YEAR`].
    pub fn with_ledgers(mut self, ledgers: u32) -> Self {
        self.ledgers = ledgers;
        self
    }

    /// Profile any SDK value: a primitive, `Map`, `Vec` or `#[contracttype]`.
    pub fn profile<T: IntoVal<Env, Val>>(&self, env: &Env, value: &T) -> SizeProfile {
        self.profile_scval(&to_scval(env, value))
    }

    /// Profile an already decoded value.
    pub fn profile_scval(&self, value: &ScVal) -> SizeProfile {
        let total_bytes = xdr_size(value);
        let mut fields = Vec::new();
        let (header_bytes, key_bytes, value_bytes) = match value {
            ScVal::Map(Some(map)) => {
                for entry in map.iter() {
                    fields.push(FieldSize {
                        name: label(&entry.key),
                        kind: kind(&entry.val),
                        key_bytes: xdr_size(&entry.key),
                        value_bytes: xdr_size(&entry.val),
                        padding_bytes: padding(&entry.key) + padding(&entry.val),
                    });
                }
                let keys: u64 = fields.iter().map(|field| field.key_bytes).sum();
                let values: u64 = fields.iter().map(|field| field.value_bytes).sum();
                (total_bytes - keys - values, keys, values)
            }
            ScVal::Vec(Some(items)) => {
                let values: u64 = items.iter().map(xdr_size).sum();
                (total_bytes - values, 0, values)
            }
            _ => {
                let header = total_bytes.min(TYPE_TAG_BYTES);
                (header, 0, total_bytes - header)
            }
        };
        let mut hints = Vec::new();
        self.value_hints("<value>", "", value, &mut hints);
        SizeProfile {
            kind: kind(value),
            total_bytes,
            header_bytes,
            key_bytes,
            value_bytes,
            padding_bytes: padding(value),
            fields,
            hints,
        }
    }

    /// Compare two layouts of the same data.
    pub fn compare<A, B>(&self, env: &Env, baseline: &A, candidate: &B) -> LayoutComparison
    where
        A: IntoVal<Env, Val>,
        B: IntoVal<Env, Val>,
    {
        self.compare_scvals(&to_scval(env, baseline), &to_scval(env, candidate))
    }

    /// [`XdrSizeProfiler::compare`] for decoded values.
    pub fn compare_scvals(&self, baseline: &ScVal, candidate: &ScVal) -> LayoutComparison {
        let baseline = self.profile_scval(baseline);
        let candidate = self.profile_scval(candidate);
        LayoutComparison {
            byte_savings: baseline.total_bytes as i64 - candidate.total_bytes as i64,
            ledgers: self.ledgers,
            baseline_rent: self.price(baseline.total_bytes),
            candidate_rent: self.price(candidate.total_bytes),
            baseline,
            candidate,
        }
    }

    /// Stroops to keep `bytes` alive as one persistent entry for the horizon,
    /// priced exactly as a [`FootprintSnapshot`] prices it.
    fn price(&self, bytes: u64) -> u64 {
        let mut snapshot = FootprintSnapshot::default();
        snapshot.insert(StorageTier::Persistent, "layout", bytes);
        snapshot
            .rent_estimate(&self.rent, self.ledgers)
            .total_stroops()
    }

    /// Hints about `value` itself, reported under `label`, then about its
    /// fields, reported under `prefix.field`.
    fn value_hints(&self, label: &str, prefix: &str, value: &ScVal, out: &mut Vec<PackingHint>) {
        let mut push = |kind, savings_bytes| {
            if savings_bytes > 0 {
                out.push(PackingHint {
                    path: label.to_string(),
                    kind,
                    savings_bytes,
                });
            }
        };
        if let Some((from, to)) = narrower_integer(value) {
            push(
                HintKind::NarrowInteger { from, to },
                int_size(from) - int_size(to),
            );
        }
        match value {
            ScVal::Vec(Some(items)) if items.len() == 1 => {
                if matches!(items[0], ScVal::Symbol(_)) {
                    push(
                        HintKind::IntegerEnum,
                        xdr_size(value).saturating_sub(INTEGER_ENUM_BYTES),
                    );
                } else {
                    push(
                        HintKind::FlattenNesting,
                        xdr_size(value) - xdr_size(&items[0]),
                    );
                }
            }
            ScVal::Map(Some(map)) => {
                if map.len() == 1 {
                    push(
                        HintKind::FlattenNesting,
                        xdr_size(value) - xdr_size(&map[0].val),
                    );
                }
                self.map_hints(prefix, map, out);
            }
            _ => {}
        }
    }

    fn map_hints(&self, prefix: &str, map: &ScMap, out: &mut Vec<PackingHint>) {
        let mut seen: Vec<(Vec<u8>, String)> = Vec::new();
        for entry in map.iter() {
            let name = label(&entry.key);
            let path = if prefix.is_empty() {
                name.clone()
            } else {
                format!("{prefix}.{name}")
            };
            let key_bytes = xdr_size(&entry.key);
            let value_bytes = xdr_size(&entry.val);
            let mut push = |kind, savings_bytes| {
                if savings_bytes > 0 {
                    out.push(PackingHint {
                        path: path.clone(),
                        kind,
                        savings_bytes,
                    });
                }
            };

            match &entry.key {
                ScVal::Symbol(symbol) if symbol.len() > self.max_key_len => push(
                    HintKind::LongKey {
                        len: symbol.len(),
                        max_len: self.max_key_len,
                    },
                    padded(symbol.len()).saturating_sub(padded(self.max_key_len)),
                ),
                ScVal::String(_) | ScVal::Bytes(_) => push(
                    HintKind::StringKey,
                    key_bytes.saturating_sub(INTEGER_ENUM_BYTES),
                ),
                _ => {}
            }

            if matches!(entry.val, ScVal::Void) {
                push(HintKind::SparseField, key_bytes + value_bytes);
            } else if value_bytes > INTEGER_ENUM_BYTES {
                let encoded = entry.val.to_xdr(Limits::none()).unwrap_or_default();
                match seen.iter().find(|(bytes, _)| *bytes == encoded) {
                    Some((_, first)) => push(
                        HintKind::DuplicateValue { of: first.clone() },
                        key_bytes + value_bytes,
                    ),
                    None => seen.push((encoded, name.clone())),
                }
            }

            self.value_hints(&path, &path, &entry.val, out);
        }
    }
}

/// Every `ScVal` begins with its 4-byte type discriminant.
const TYPE_TAG_BYTES: u64 = 4;

/// A `#[repr(u32)]` enum, or any `u32`, encodes in 8 bytes.
const INTEGER_ENUM_BYTES: u64 = 8;

/// The content length XDR pads `len` bytes to.
fn padded(len: usize) -> u64 {
    len.div_ceil(4) as u64 * 4
}

fn pad(len: usize) -> u64 {
    padded(len) - len as u64
}

/// Padding XDR adds inside `value`, at any depth.
fn padding(value: &ScVal) -> u64 {
    match value {
        ScVal::Symbol(symbol) => pad(symbol.len()),
        ScVal::String(text) => pad(text.len()),
        ScVal::Bytes(bytes) => pad(bytes.len()),
        ScVal::Vec(Some(items)) => items.iter().map(padding).sum(),
        ScVal::Map(Some(map)) => map
            .iter()
            .map(|entry| padding(&entry.key) + padding(&entry.val))
            .sum(),
        _ => 0,
    }
}

fn kind(value: &ScVal) -> &'static str {
    match value {
        ScVal::Bool(_) => "bool",
        ScVal::Void => "void",
        ScVal::Error(_) => "error",
        ScVal::U32(_) => "u32",
        ScVal::I32(_) => "i32",
        ScVal::U64(_) => "u64",
        ScVal::I64(_) => "i64",
        ScVal::Timepoint(_) => "timepoint",
        ScVal::Duration(_) => "duration",
        ScVal::U128(_) => "u128",
        ScVal::I128(_) => "i128",
        ScVal::U256(_) => "u256",
        ScVal::I256(_) => "i256",
        ScVal::Bytes(_) => "bytes",
        ScVal::String(_) => "string",
        ScVal::Symbol(_) => "symbol",
        ScVal::Vec(_) => "vec",
        ScVal::Map(_) => "map",
        ScVal::Address(_) => "address",
        ScVal::ContractInstance(_) => "contract_instance",
        ScVal::LedgerKeyContractInstance => "ledger_key_contract_instance",
        ScVal::LedgerKeyNonce(_) => "ledger_key_nonce",
        ScVal::ExecutableTag(_) => "executable_tag",
    }
}

/// Encoded size of an integer type.
fn int_size(name: &str) -> u64 {
    match name {
        "u32" | "i32" => 8,
        "u64" | "i64" => 12,
        "u128" | "i128" => 20,
        _ => 36,
    }
}

/// The narrowest integer type that holds the sample, when it is narrower than
/// the one used.
fn narrower_integer(value: &ScVal) -> Option<(&'static str, &'static str)> {
    let unsigned = |n: u128| {
        if n <= u128::from(u32::MAX) {
            Some("u32")
        } else if n <= u128::from(u64::MAX) {
            Some("u64")
        } else {
            None
        }
    };
    let signed = |n: i128| {
        if n >= 0 {
            unsigned(n as u128)
        } else if n >= i128::from(i32::MIN) {
            Some("i32")
        } else if n >= i128::from(i64::MIN) {
            Some("i64")
        } else {
            None
        }
    };
    let (from, to) = match value {
        ScVal::U64(n) => ("u64", unsigned(u128::from(*n))),
        ScVal::I64(n) => ("i64", signed(i128::from(*n))),
        ScVal::U128(parts) => (
            "u128",
            unsigned((u128::from(parts.hi) << 64) | u128::from(parts.lo)),
        ),
        ScVal::I128(parts) => (
            "i128",
            signed((i128::from(parts.hi) << 64) | i128::from(parts.lo)),
        ),
        ScVal::U256(parts) if parts.hi_hi == 0 && parts.hi_lo == 0 && parts.lo_hi == 0 => {
            ("u256", unsigned(u128::from(parts.lo_lo)))
        }
        ScVal::I256(parts) if parts.hi_hi == 0 && parts.hi_lo == 0 && parts.lo_hi == 0 => {
            ("i256", unsigned(u128::from(parts.lo_lo)))
        }
        _ => return None,
    };
    let to = to?;
    (int_size(to) < int_size(from)).then_some((from, to))
}

/// A map key as text: string keys as their content, anything else the way
/// storage diagnostics render it.
fn label(key: &ScVal) -> String {
    match key {
        ScVal::String(text) => String::from_utf8_lossy(text.as_slice()).into_owned(),
        other => render(other),
    }
}

fn cell(text: &str) -> String {
    text.replace('|', "\\|").replace('\n', " ")
}

fn to_scval<T: IntoVal<Env, Val>>(env: &Env, value: &T) -> ScVal {
    let val: Val = value.into_val(env);
    ScVal::try_from_val(env, &val).unwrap_or(ScVal::Void)
}

#[cfg(test)]
mod tests {
    use super::*;
    use soroban_sdk::testutils::Address as _;
    use soroban_sdk::{contracttype, map, symbol_short, Address, Map, String, Symbol};

    #[contracttype]
    #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
    #[repr(u32)]
    pub enum IntKey {
        Balance = 1,
        Allowance = 2,
        Nonce = 3,
    }

    #[contracttype]
    #[derive(Clone, Debug)]
    pub enum Status {
        Active,
        Frozen,
    }

    #[contracttype]
    #[derive(Clone, Debug)]
    pub struct Sparse {
        pub balance: i128,
        pub frozen: Option<bool>,
        pub limit: Option<i128>,
        pub memo: Option<Symbol>,
        pub owner_tag: Option<u32>,
    }

    #[contracttype]
    #[derive(Clone, Debug)]
    pub struct Dense {
        pub bal: u64,
        pub tag: u32,
    }

    #[contracttype]
    #[derive(Clone, Debug)]
    pub struct One {
        pub a: u32,
    }

    #[contracttype]
    #[derive(Clone, Debug)]
    pub struct Wasteful {
        pub backup: Address,
        pub inner: One,
        pub primary: Address,
        pub status: Status,
        pub withdrawal_limit_per_day: u32,
    }

    fn sparse() -> Sparse {
        Sparse {
            balance: 500,
            frozen: None,
            limit: None,
            memo: None,
            owner_tag: None,
        }
    }

    fn hint<'a>(profile: &'a SizeProfile, path: &str) -> &'a PackingHint {
        profile
            .hints
            .iter()
            .find(|hint| hint.path == path)
            .unwrap_or_else(|| panic!("no hint for {path}: {:?}", profile.hints))
    }

    #[test]
    fn sizes_match_write_xdr_exactly() {
        let env = Env::default();
        let profiler = XdrSizeProfiler::new();
        let samples: [Val; 8] = [
            7u32.into_val(&env),
            (-7i64).into_val(&env),
            12_345i128.into_val(&env),
            symbol_short!("abc").into_val(&env),
            String::from_str(&env, "hello").into_val(&env),
            One { a: 1 }.into_val(&env),
            sparse().into_val(&env),
            Status::Frozen.into_val(&env),
        ];
        for val in samples {
            let scval = ScVal::try_from_val(&env, &val).unwrap();
            let encoded = scval.to_xdr(Limits::none()).unwrap().len() as u64;
            let profile = profiler.profile_scval(&scval);
            assert_eq!(profile.total_bytes, encoded, "{scval:?}");
            assert_eq!(xdr_size(&scval), encoded);
            assert_eq!(
                profile.header_bytes + profile.key_bytes + profile.value_bytes,
                profile.total_bytes
            );
        }
    }

    #[test]
    fn known_encodings_have_their_documented_sizes() {
        let env = Env::default();
        let profiler = XdrSizeProfiler::new();
        assert_eq!(profiler.profile(&env, &7u32).total_bytes, 8);
        assert_eq!(profiler.profile(&env, &7u64).total_bytes, 12);
        assert_eq!(profiler.profile(&env, &7i128).total_bytes, 20);
        assert_eq!(
            profiler.profile(&env, &symbol_short!("abc")).total_bytes,
            12
        );
        assert_eq!(profiler.profile(&env, &IntKey::Nonce).total_bytes, 8);
        assert_eq!(profiler.profile(&env, &Status::Active).total_bytes, 28);

        // A one-field struct: tag, present flag and length (12), the symbol key
        // "a" (4 + 4 + 1 padded to 4 = 12) and a u32 (8).
        let one = profiler.profile(&env, &One { a: 1 });
        assert_eq!(one.kind, "map");
        assert_eq!(
            (
                one.total_bytes,
                one.header_bytes,
                one.key_bytes,
                one.value_bytes
            ),
            (32, 12, 12, 8)
        );
        assert_eq!(one.padding_bytes, 3);
    }

    #[test]
    fn struct_fields_break_down_into_keys_and_values() {
        let env = Env::default();
        let profile = XdrSizeProfiler::new().profile(&env, &sparse());
        assert_eq!(profile.total_bytes, 128);
        assert_eq!(profile.header_bytes, 12);
        assert_eq!(profile.key_bytes, 80);
        assert_eq!(profile.value_bytes, 36);
        // Field names pad 1 + 2 + 3 + 0 + 3 bytes.
        assert_eq!(profile.padding_bytes, 9);
        let rows: Vec<_> = profile
            .fields
            .iter()
            .map(|field| {
                (
                    field.name.as_str(),
                    field.kind,
                    field.key_bytes,
                    field.value_bytes,
                )
            })
            .collect();
        assert_eq!(
            rows,
            vec![
                ("balance", "i128", 16, 20),
                ("frozen", "void", 16, 4),
                ("limit", "void", 16, 4),
                ("memo", "void", 12, 4),
                ("owner_tag", "void", 20, 4),
            ]
        );
        assert!((profile.overhead_ratio() - 92.0 / 128.0).abs() < 1e-9);
    }

    #[test]
    fn string_keyed_map_against_enum_keyed_map() {
        let env = Env::default();
        let profiler = XdrSizeProfiler::new();
        let by_string: Map<String, u64> = map![
            &env,
            (String::from_str(&env, "balance"), 10),
            (String::from_str(&env, "allowance"), 20),
            (String::from_str(&env, "nonce"), 30),
        ];
        let by_enum: Map<IntKey, u64> = map![
            &env,
            (IntKey::Balance, 10),
            (IntKey::Allowance, 20),
            (IntKey::Nonce, 30),
        ];

        let strings = profiler.profile(&env, &by_string);
        // "allowance" 4 + 4 + 12, "balance" 4 + 4 + 8, "nonce" 4 + 4 + 8.
        assert_eq!(strings.key_bytes, 52);
        let savings: Vec<_> = strings
            .hints
            .iter()
            .filter(|hint| hint.kind == HintKind::StringKey)
            .map(|hint| (hint.path.as_str(), hint.savings_bytes))
            .collect();
        assert_eq!(
            savings,
            vec![("allowance", 12), ("balance", 8), ("nonce", 8)]
        );

        let enums = profiler.profile(&env, &by_enum);
        assert_eq!(enums.key_bytes, 24);
        assert!(enums
            .hints
            .iter()
            .all(|hint| hint.kind != HintKind::StringKey));

        let comparison = profiler.compare(&env, &by_string, &by_enum);
        assert_eq!(comparison.byte_savings, 28);
        assert_eq!(
            comparison.byte_savings,
            strings.total_bytes as i64 - enums.total_bytes as i64
        );
        assert_eq!(comparison.ledgers, LEDGERS_PER_YEAR);
        assert!(comparison.rent_savings() > 0);
    }

    #[test]
    fn dense_struct_against_sparse_struct() {
        let env = Env::default();
        let profiler = XdrSizeProfiler::new();
        let dense = Dense {
            bal: 5_000_000_000,
            tag: 0,
        };

        let sparse_profile = profiler.profile(&env, &sparse());
        for (path, savings) in [
            ("frozen", 20),
            ("limit", 20),
            ("memo", 16),
            ("owner_tag", 24),
        ] {
            let found = hint(&sparse_profile, path);
            assert_eq!(found.kind, HintKind::SparseField);
            assert_eq!(found.savings_bytes, savings, "{path}");
        }
        let narrow = hint(&sparse_profile, "balance");
        assert_eq!(
            narrow.kind,
            HintKind::NarrowInteger {
                from: "i128",
                to: "u32"
            }
        );
        assert_eq!(narrow.savings_bytes, 12);
        assert_eq!(sparse_profile.potential_savings(), 92);

        let dense_profile = profiler.profile(&env, &dense);
        assert_eq!(dense_profile.total_bytes, 56);
        assert!(dense_profile.hints.is_empty(), "{:?}", dense_profile.hints);

        let comparison = profiler.compare(&env, &sparse(), &dense);
        assert_eq!(comparison.byte_savings, 72);
        assert!(comparison.rent_savings() > 0);

        // The reverse comparison costs exactly what the forward one saves.
        let reverse = profiler.compare(&env, &dense, &sparse());
        assert_eq!(reverse.byte_savings, -72);
        assert_eq!(reverse.rent_savings(), -comparison.rent_savings());
    }

    #[test]
    fn annual_rent_savings_are_priced_like_a_footprint() {
        let env = Env::default();
        let profiler = XdrSizeProfiler::new();
        let comparison = profiler.compare(
            &env,
            &sparse(),
            &Dense {
                bal: 5_000_000_000,
                tag: 0,
            },
        );

        let price = |bytes: u64| {
            let mut snapshot = FootprintSnapshot::default();
            snapshot.insert(StorageTier::Persistent, "layout", bytes);
            snapshot
                .rent_estimate(&RentParameters::default(), LEDGERS_PER_YEAR)
                .total_stroops()
        };
        assert_eq!(comparison.baseline_rent, price(128));
        assert_eq!(comparison.candidate_rent, price(56));
        assert_eq!(
            comparison.rent_savings(),
            price(128) as i64 - price(56) as i64
        );

        let monthly = profiler.clone().with_ledgers(518_400);
        let short = monthly.compare(
            &env,
            &sparse(),
            &Dense {
                bal: 5_000_000_000,
                tag: 0,
            },
        );
        assert!(short.rent_savings() < comparison.rent_savings());

        let markdown = comparison.to_markdown();
        assert!(markdown.contains("| Total bytes | 128 | 56 | 72 |"));
        assert!(markdown.contains(&format!("{}", comparison.rent_savings())));
    }

    #[test]
    fn wasteful_layout_draws_every_structural_hint() {
        let env = Env::default();
        let shared = Address::generate(&env);
        let value = Wasteful {
            backup: shared.clone(),
            inner: One { a: 1 },
            primary: shared,
            status: Status::Active,
            withdrawal_limit_per_day: 10,
        };
        let profile = XdrSizeProfiler::new().profile(&env, &value);

        let long = hint(&profile, "withdrawal_limit_per_day");
        assert_eq!(
            long.kind,
            HintKind::LongKey {
                len: 24,
                max_len: 9
            }
        );
        // 24 bytes of name against 12 for a 9-byte name.
        assert_eq!(long.savings_bytes, 12);

        let duplicate = hint(&profile, "primary");
        assert_eq!(
            duplicate.kind,
            HintKind::DuplicateValue {
                of: "backup".to_string()
            }
        );
        // The key "primary" (16) plus a contract address (40).
        assert_eq!(duplicate.savings_bytes, 56);

        let status = hint(&profile, "status");
        assert_eq!(status.kind, HintKind::IntegerEnum);
        assert_eq!(status.savings_bytes, 20);

        let nested = hint(&profile, "inner");
        assert_eq!(nested.kind, HintKind::FlattenNesting);
        // The nested map's header (12) and its only key, "a" (12).
        assert_eq!(nested.savings_bytes, 24);

        let markdown = profile.to_markdown();
        assert!(markdown.contains("| withdrawal_limit_per_day | u32 | 32 | 8 |"));
        assert!(markdown.contains("same value as `backup`"));

        let relaxed = XdrSizeProfiler::new()
            .with_max_key_len(32)
            .profile(&env, &value);
        assert!(relaxed
            .hints
            .iter()
            .all(|hint| !matches!(hint.kind, HintKind::LongKey { .. })));
    }

    #[test]
    fn nested_fields_are_reported_by_path() {
        let env = Env::default();
        let inner: Map<Symbol, i128> = map![
            &env,
            (symbol_short!("x"), 1i128),
            (symbol_short!("y"), 2i128)
        ];
        let outer: Map<Symbol, Map<Symbol, i128>> = map![&env, (symbol_short!("pos"), inner)];
        let profile = XdrSizeProfiler::new().profile(&env, &outer);
        let x = hint(&profile, "pos.x");
        assert_eq!(
            x.kind,
            HintKind::NarrowInteger {
                from: "i128",
                to: "u32"
            }
        );
        // `pos` holds two entries, so only the one-entry outer map is flagged:
        // its header (12) and its only key, "pos" (12).
        assert!(profile.hints.iter().all(|hint| hint.path != "pos"));
        let outer_hint = hint(&profile, "<value>");
        assert_eq!(outer_hint.kind, HintKind::FlattenNesting);
        assert_eq!(outer_hint.savings_bytes, 24);
    }

    #[test]
    fn scalar_values_get_value_level_hints() {
        let env = Env::default();
        let profiler = XdrSizeProfiler::new();
        let wide = profiler.profile(&env, &(-5i128));
        assert!(wide.fields.is_empty());
        assert_eq!(wide.header_bytes, 4);
        assert_eq!(wide.value_bytes, 16);
        let narrow = hint(&wide, "<value>");
        assert_eq!(
            narrow.kind,
            HintKind::NarrowInteger {
                from: "i128",
                to: "i32"
            }
        );
        assert_eq!(narrow.savings_bytes, 12);

        let big = profiler.profile(&env, &(u64::MAX as u128 + 1));
        assert!(big.hints.is_empty());
        let mid = profiler.profile(&env, &(u32::MAX as u64 + 1));
        assert!(mid.hints.is_empty());
        let small = profiler.profile(&env, &7u64);
        assert_eq!(hint(&small, "<value>").savings_bytes, 4);
    }
}
