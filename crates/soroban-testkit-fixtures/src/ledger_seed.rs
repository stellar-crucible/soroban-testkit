//! Declarative JSON ledger snapshot import/export for reproducible fixture seeding.
//!
//! [`LedgerSeed`] captures ledger clock metadata (sequence, timestamp, protocol
//! version), named account addresses, and multi-tier contract storage entries
//! (`Instance`, `Persistent`, and `Temporary`) in a versioned JSON artifact.
//! [`LedgerSeedLoader`] validates the artifact and rehydrates a fresh [`Env`] or
//! [`TestContext`] with identical ledger state and storage contents.

use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;

use soroban_sdk::testutils::Ledger as _;
use soroban_sdk::xdr::{
    BytesM, ContractDataDurability, Int128Parts, LedgerEntryData, LedgerKey, Limits, ReadXdr,
    ScAddress, ScBytes, ScString, ScSymbol, ScVal, StringM, UInt128Parts, WriteXdr,
};
use soroban_sdk::{Address, Env, String as SorobanString, TryFromVal, Val};
use soroban_testkit_core::serde_json::{self, Map, Value};
use soroban_testkit_core::storage::StorageTier;

use crate::TestContext;

/// Current schema version supported by [`LedgerSeed`] and [`LedgerSeedLoader`].
pub const LEDGER_SEED_SCHEMA_VERSION: u32 = 1;

/// Errors produced when parsing, validating, loading, or saving a [`LedgerSeed`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LedgerSeedError {
    /// I/O error reading or writing a seed file.
    Io(String),
    /// Invalid JSON syntax or top-level structure.
    Parse(String),
    /// Schema version is zero or newer than [`LEDGER_SEED_SCHEMA_VERSION`].
    UnsupportedSchemaVersion { found: u32, supported: u32 },
    /// A required field is missing from the JSON document.
    MissingField { field: String },
    /// A field has the wrong JSON type or invalid contents.
    InvalidField { field: String, reason: String },
    /// A storage entry specifies an unrecognized storage tier.
    InvalidTier { contract: String, tier: String },
    /// A typed storage key or value could not be decoded or converted.
    InvalidValue { field: String, reason: String },
    /// A named account referenced by `@alias` was not declared in `accounts`.
    UnknownAccountAlias { alias: String },
    /// A requested contract label or address was not found in the seed.
    ContractNotFound { name: String },
}

impl fmt::Display for LedgerSeedError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LedgerSeedError::Io(reason) => write!(f, "ledger seed I/O error: {reason}"),
            LedgerSeedError::Parse(reason) => write!(f, "invalid ledger seed JSON: {reason}"),
            LedgerSeedError::UnsupportedSchemaVersion { found, supported } => write!(
                f,
                "unsupported ledger seed schema_version {found}: supported versions are 1..={supported}"
            ),
            LedgerSeedError::MissingField { field } => {
                write!(f, "missing required ledger seed field `{field}`")
            }
            LedgerSeedError::InvalidField { field, reason } => {
                write!(f, "invalid ledger seed field `{field}`: {reason}")
            }
            LedgerSeedError::InvalidTier { contract, tier } => write!(
                f,
                "invalid storage tier `{tier}` in contract `{contract}`: expected one of \"instance\", \"persistent\", \"temporary\""
            ),
            LedgerSeedError::InvalidValue { field, reason } => {
                write!(f, "invalid storage value in `{field}`: {reason}")
            }
            LedgerSeedError::UnknownAccountAlias { alias } => {
                write!(f, "unknown account alias `@{alias}` in ledger seed")
            }
            LedgerSeedError::ContractNotFound { name } => {
                write!(f, "contract `{name}` not found in ledger seed")
            }
        }
    }
}

impl std::error::Error for LedgerSeedError {}

/// Ledger clock and protocol metadata stored in a [`LedgerSeed`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LedgerSeedMetadata {
    pub sequence: u32,
    pub timestamp: u64,
    pub protocol_version: u32,
}

/// Declarative representation of a Soroban [`ScVal`] for JSON seed files.
///
/// Common primitive types serialize as readable `{ "type": "...", "value": ... }`
/// objects; complex or arbitrary XDR values round-trip losslessly via `XdrHex`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SeedValue {
    Void,
    Bool(bool),
    U32(u32),
    I32(i32),
    U64(u64),
    I64(i64),
    U128(u128),
    I128(i128),
    Symbol(String),
    String(String),
    Bytes(Vec<u8>),
    /// Either a Soroban strkey (`G...` / `C...`) or an `@alias` referencing `accounts`.
    Address(String),
    /// Lossless raw XDR bytes for complex `ScVal`s (Vec, Map, custom structs/enums).
    XdrHex(String),
}

impl SeedValue {
    /// Convert a live [`ScVal`] into a declarative [`SeedValue`].
    pub fn from_scval(scval: &ScVal) -> Self {
        match scval {
            ScVal::Void => SeedValue::Void,
            ScVal::Bool(b) => SeedValue::Bool(*b),
            ScVal::U32(n) => SeedValue::U32(*n),
            ScVal::I32(n) => SeedValue::I32(*n),
            ScVal::U64(n) => SeedValue::U64(*n),
            ScVal::I64(n) => SeedValue::I64(*n),
            ScVal::U128(parts) => {
                let value = ((parts.hi as u128) << 64) | (parts.lo as u128);
                SeedValue::U128(value)
            }
            ScVal::I128(parts) => {
                let hi = (parts.hi as i128) << 64;
                let lo = parts.lo as u128 as i128;
                SeedValue::I128(hi | lo)
            }
            ScVal::Symbol(sym) => {
                if let Ok(s) = std::str::from_utf8(sym.as_slice()) {
                    SeedValue::Symbol(s.to_string())
                } else {
                    Self::encode_xdr_hex(scval)
                }
            }
            ScVal::String(s) => {
                if let Ok(text) = std::str::from_utf8(s.as_slice()) {
                    SeedValue::String(text.to_string())
                } else {
                    Self::encode_xdr_hex(scval)
                }
            }
            ScVal::Bytes(bytes) => SeedValue::Bytes(bytes.as_slice().to_vec()),
            ScVal::Address(addr) => SeedValue::Address(addr.to_string()),
            other => Self::encode_xdr_hex(other),
        }
    }

    fn encode_xdr_hex(scval: &ScVal) -> Self {
        let bytes = scval.to_xdr(Limits::none()).unwrap_or_default();
        SeedValue::XdrHex(encode_hex(&bytes))
    }

    /// Resolve this [`SeedValue`] into an [`ScVal`] using `env` and named account aliases.
    pub fn to_scval(
        &self,
        env: &Env,
        accounts: &BTreeMap<String, String>,
        field: &str,
    ) -> Result<ScVal, LedgerSeedError> {
        match self {
            SeedValue::Void => Ok(ScVal::Void),
            SeedValue::Bool(b) => Ok(ScVal::Bool(*b)),
            SeedValue::U32(n) => Ok(ScVal::U32(*n)),
            SeedValue::I32(n) => Ok(ScVal::I32(*n)),
            SeedValue::U64(n) => Ok(ScVal::U64(*n)),
            SeedValue::I64(n) => Ok(ScVal::I64(*n)),
            SeedValue::U128(n) => Ok(ScVal::U128(UInt128Parts {
                hi: (*n >> 64) as u64,
                lo: *n as u64,
            })),
            SeedValue::I128(n) => Ok(ScVal::I128(Int128Parts {
                hi: (*n >> 64) as i64,
                lo: *n as u64,
            })),
            SeedValue::Symbol(s) => {
                let sym: ScSymbol =
                    s.as_str()
                        .try_into()
                        .map_err(|_| LedgerSeedError::InvalidValue {
                            field: field.to_string(),
                            reason: format!("symbol `{s}` exceeds Soroban symbol limits"),
                        })?;
                Ok(ScVal::Symbol(sym))
            }
            SeedValue::String(s) => {
                let sc_str: StringM =
                    s.as_str()
                        .try_into()
                        .map_err(|_| LedgerSeedError::InvalidValue {
                            field: field.to_string(),
                            reason: "string exceeds XDR limits".to_string(),
                        })?;
                Ok(ScVal::String(ScString(sc_str)))
            }
            SeedValue::Bytes(bytes) => {
                let sc_bytes: BytesM =
                    bytes
                        .as_slice()
                        .try_into()
                        .map_err(|_| LedgerSeedError::InvalidValue {
                            field: field.to_string(),
                            reason: "byte array exceeds XDR limits".to_string(),
                        })?;
                Ok(ScVal::Bytes(ScBytes(sc_bytes)))
            }
            SeedValue::Address(raw) => {
                let resolved = if let Some(alias) = raw.strip_prefix('@') {
                    accounts
                        .get(alias)
                        .ok_or_else(|| LedgerSeedError::UnknownAccountAlias {
                            alias: alias.to_string(),
                        })?
                        .as_str()
                } else {
                    raw.as_str()
                };
                let addr = Address::from_string(&SorobanString::from_str(env, resolved));
                Ok(ScVal::Address(ScAddress::from(&addr)))
            }
            SeedValue::XdrHex(hex) => {
                let bytes = decode_hex(hex).map_err(|reason| LedgerSeedError::InvalidValue {
                    field: field.to_string(),
                    reason,
                })?;
                ScVal::from_xdr(&bytes, Limits::none()).map_err(|err| {
                    LedgerSeedError::InvalidValue {
                        field: field.to_string(),
                        reason: format!("invalid ScVal XDR: {err}"),
                    }
                })
            }
        }
    }

    fn to_json_value(&self) -> Value {
        let mut obj = Map::new();
        match self {
            SeedValue::Void => {
                obj.insert("type".to_string(), Value::String("void".to_string()));
            }
            SeedValue::Bool(b) => {
                obj.insert("type".to_string(), Value::String("bool".to_string()));
                obj.insert("value".to_string(), Value::Bool(*b));
            }
            SeedValue::U32(n) => {
                obj.insert("type".to_string(), Value::String("u32".to_string()));
                obj.insert("value".to_string(), Value::from(*n));
            }
            SeedValue::I32(n) => {
                obj.insert("type".to_string(), Value::String("i32".to_string()));
                obj.insert("value".to_string(), Value::from(*n));
            }
            SeedValue::U64(n) => {
                obj.insert("type".to_string(), Value::String("u64".to_string()));
                obj.insert("value".to_string(), Value::from(*n));
            }
            SeedValue::I64(n) => {
                obj.insert("type".to_string(), Value::String("i64".to_string()));
                obj.insert("value".to_string(), Value::from(*n));
            }
            SeedValue::U128(n) => {
                obj.insert("type".to_string(), Value::String("u128".to_string()));
                obj.insert("value".to_string(), Value::String(n.to_string()));
            }
            SeedValue::I128(n) => {
                obj.insert("type".to_string(), Value::String("i128".to_string()));
                obj.insert("value".to_string(), Value::String(n.to_string()));
            }
            SeedValue::Symbol(s) => {
                obj.insert("type".to_string(), Value::String("symbol".to_string()));
                obj.insert("value".to_string(), Value::String(s.clone()));
            }
            SeedValue::String(s) => {
                obj.insert("type".to_string(), Value::String("string".to_string()));
                obj.insert("value".to_string(), Value::String(s.clone()));
            }
            SeedValue::Bytes(bytes) => {
                obj.insert("type".to_string(), Value::String("bytes".to_string()));
                obj.insert("value".to_string(), Value::String(encode_hex(bytes)));
            }
            SeedValue::Address(addr) => {
                obj.insert("type".to_string(), Value::String("address".to_string()));
                obj.insert("value".to_string(), Value::String(addr.clone()));
            }
            SeedValue::XdrHex(hex) => {
                obj.insert("type".to_string(), Value::String("xdr_hex".to_string()));
                obj.insert("value".to_string(), Value::String(hex.clone()));
            }
        }
        Value::Object(obj)
    }

    fn from_json_value(value: &Value, field: &str) -> Result<Self, LedgerSeedError> {
        let obj = value
            .as_object()
            .ok_or_else(|| LedgerSeedError::InvalidValue {
                field: field.to_string(),
                reason: "expected a JSON object with `type` and `value`".to_string(),
            })?;
        let ty = obj.get("type").and_then(Value::as_str).ok_or_else(|| {
            LedgerSeedError::InvalidValue {
                field: field.to_string(),
                reason: "missing string field `type`".to_string(),
            }
        })?;

        match ty {
            "void" => Ok(SeedValue::Void),
            "bool" => {
                let b = obj.get("value").and_then(Value::as_bool).ok_or_else(|| {
                    LedgerSeedError::InvalidValue {
                        field: field.to_string(),
                        reason: "expected boolean `value` for type `bool`".to_string(),
                    }
                })?;
                Ok(SeedValue::Bool(b))
            }
            "u32" => {
                let raw = obj.get("value").and_then(Value::as_u64).ok_or_else(|| {
                    LedgerSeedError::InvalidValue {
                        field: field.to_string(),
                        reason: "expected unsigned integer `value` for type `u32`".to_string(),
                    }
                })?;
                let n = u32::try_from(raw).map_err(|_| LedgerSeedError::InvalidValue {
                    field: field.to_string(),
                    reason: format!("value {raw} out of range for `u32`"),
                })?;
                Ok(SeedValue::U32(n))
            }
            "i32" => {
                let raw = obj.get("value").and_then(Value::as_i64).ok_or_else(|| {
                    LedgerSeedError::InvalidValue {
                        field: field.to_string(),
                        reason: "expected signed integer `value` for type `i32`".to_string(),
                    }
                })?;
                let n = i32::try_from(raw).map_err(|_| LedgerSeedError::InvalidValue {
                    field: field.to_string(),
                    reason: format!("value {raw} out of range for `i32`"),
                })?;
                Ok(SeedValue::I32(n))
            }
            "u64" => {
                let n = obj.get("value").and_then(Value::as_u64).ok_or_else(|| {
                    LedgerSeedError::InvalidValue {
                        field: field.to_string(),
                        reason: "expected unsigned integer `value` for type `u64`".to_string(),
                    }
                })?;
                Ok(SeedValue::U64(n))
            }
            "i64" => {
                let n = obj.get("value").and_then(Value::as_i64).ok_or_else(|| {
                    LedgerSeedError::InvalidValue {
                        field: field.to_string(),
                        reason: "expected signed integer `value` for type `i64`".to_string(),
                    }
                })?;
                Ok(SeedValue::I64(n))
            }
            "u128" => {
                let s = obj.get("value").and_then(Value::as_str).ok_or_else(|| {
                    LedgerSeedError::InvalidValue {
                        field: field.to_string(),
                        reason: "expected decimal string `value` for type `u128`".to_string(),
                    }
                })?;
                let n = s
                    .parse::<u128>()
                    .map_err(|_| LedgerSeedError::InvalidValue {
                        field: field.to_string(),
                        reason: format!("invalid u128 decimal `{s}`"),
                    })?;
                Ok(SeedValue::U128(n))
            }
            "i128" => {
                let s = obj.get("value").and_then(Value::as_str).ok_or_else(|| {
                    LedgerSeedError::InvalidValue {
                        field: field.to_string(),
                        reason: "expected decimal string `value` for type `i128`".to_string(),
                    }
                })?;
                let n = s
                    .parse::<i128>()
                    .map_err(|_| LedgerSeedError::InvalidValue {
                        field: field.to_string(),
                        reason: format!("invalid i128 decimal `{s}`"),
                    })?;
                Ok(SeedValue::I128(n))
            }
            "symbol" => {
                let s = obj.get("value").and_then(Value::as_str).ok_or_else(|| {
                    LedgerSeedError::InvalidValue {
                        field: field.to_string(),
                        reason: "expected string `value` for type `symbol`".to_string(),
                    }
                })?;
                Ok(SeedValue::Symbol(s.to_string()))
            }
            "string" => {
                let s = obj.get("value").and_then(Value::as_str).ok_or_else(|| {
                    LedgerSeedError::InvalidValue {
                        field: field.to_string(),
                        reason: "expected string `value` for type `string`".to_string(),
                    }
                })?;
                Ok(SeedValue::String(s.to_string()))
            }
            "bytes" => {
                let s = obj.get("value").and_then(Value::as_str).ok_or_else(|| {
                    LedgerSeedError::InvalidValue {
                        field: field.to_string(),
                        reason: "expected hex string `value` for type `bytes`".to_string(),
                    }
                })?;
                let bytes = decode_hex(s).map_err(|reason| LedgerSeedError::InvalidValue {
                    field: field.to_string(),
                    reason,
                })?;
                Ok(SeedValue::Bytes(bytes))
            }
            "address" => {
                let s = obj.get("value").and_then(Value::as_str).ok_or_else(|| {
                    LedgerSeedError::InvalidValue {
                        field: field.to_string(),
                        reason: "expected strkey or `@alias` for type `address`".to_string(),
                    }
                })?;
                Ok(SeedValue::Address(s.to_string()))
            }
            "xdr_hex" => {
                let s = obj.get("value").and_then(Value::as_str).ok_or_else(|| {
                    LedgerSeedError::InvalidValue {
                        field: field.to_string(),
                        reason: "expected hex string `value` for type `xdr_hex`".to_string(),
                    }
                })?;
                // Validate hex and XDR upfront during load.
                let bytes = decode_hex(s).map_err(|reason| LedgerSeedError::InvalidValue {
                    field: field.to_string(),
                    reason,
                })?;
                ScVal::from_xdr(&bytes, Limits::none()).map_err(|err| {
                    LedgerSeedError::InvalidValue {
                        field: field.to_string(),
                        reason: format!("invalid ScVal XDR: {err}"),
                    }
                })?;
                Ok(SeedValue::XdrHex(s.to_string()))
            }
            other => Err(LedgerSeedError::InvalidValue {
                field: field.to_string(),
                reason: format!("unknown value type `{other}`"),
            }),
        }
    }
}

/// One contract storage entry captured in a [`LedgerSeed`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeedStorageEntry {
    pub tier: StorageTier,
    pub key: SeedValue,
    pub value: SeedValue,
    pub live_until: Option<u32>,
}

/// Captured storage state for one named contract in a [`LedgerSeed`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContractSeed {
    pub name: String,
    pub address: Option<String>,
    pub entries: Vec<SeedStorageEntry>,
}

/// Versioned declarative ledger fixture containing clock metadata, named
/// accounts, and multi-tier contract storage entries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LedgerSeed {
    pub schema_version: u32,
    pub ledger: LedgerSeedMetadata,
    pub accounts: BTreeMap<String, String>,
    pub contracts: BTreeMap<String, ContractSeed>,
}

impl LedgerSeed {
    /// Create a new empty [`LedgerSeed`] at [`LEDGER_SEED_SCHEMA_VERSION`].
    pub fn new(sequence: u32, timestamp: u64, protocol_version: u32) -> Self {
        Self {
            schema_version: LEDGER_SEED_SCHEMA_VERSION,
            ledger: LedgerSeedMetadata {
                sequence,
                timestamp,
                protocol_version,
            },
            accounts: BTreeMap::new(),
            contracts: BTreeMap::new(),
        }
    }

    /// Register a named account strkey in the seed.
    pub fn with_account(mut self, name: impl Into<String>, address: impl Into<String>) -> Self {
        self.accounts.insert(name.into(), address.into());
        self
    }

    /// Add a contract storage seed entry under `contract_name`.
    pub fn with_contract_entry(
        mut self,
        contract_name: impl Into<String>,
        entry: SeedStorageEntry,
    ) -> Self {
        let name = contract_name.into();
        self.contracts
            .entry(name.clone())
            .or_insert_with(|| ContractSeed {
                name,
                address: None,
                entries: Vec::new(),
            })
            .entries
            .push(entry);
        self
    }

    /// Export a live [`TestContext`] and a list of `(label, contract_address)`
    /// pairs into a [`LedgerSeed`].
    ///
    /// Automatically records `admin` and `user_0..user_N` in `accounts`.
    pub fn export_from_context(ctx: &TestContext, contracts: &[(&str, &Address)]) -> Self {
        let mut named_accounts: Vec<(String, &Address)> = vec![("admin".to_string(), &ctx.admin)];
        for (idx, user) in ctx.users.iter().enumerate() {
            named_accounts.push((format!("user_{idx}"), user));
        }
        let account_refs: Vec<(&str, &Address)> = named_accounts
            .iter()
            .map(|(name, addr)| (name.as_str(), *addr))
            .collect();
        Self::export_from_env(&ctx.env, &account_refs, contracts)
    }

    /// Export a live [`Env`], named accounts, and contracts into a [`LedgerSeed`].
    pub fn export_from_env(
        env: &Env,
        named_accounts: &[(&str, &Address)],
        contracts: &[(&str, &Address)],
    ) -> Self {
        let info = env.ledger().get();
        let mut seed = Self::new(info.sequence_number, info.timestamp, info.protocol_version);

        for (name, addr) in named_accounts {
            seed.accounts
                .insert((*name).to_string(), ScAddress::from(*addr).to_string());
        }

        let snapshot = env.to_ledger_snapshot();
        for (label, contract_addr) in contracts {
            let Some(wanted_hash) = contract_hash_of(env, contract_addr) else {
                continue;
            };
            let mut entries = Vec::new();
            for (key, (entry, live_until)) in snapshot.ledger_entries.iter() {
                let LedgerKey::ContractData(lookup) = &**key else {
                    continue;
                };
                if contract_hash(&lookup.contract) != Some(wanted_hash) {
                    continue;
                }
                let LedgerEntryData::ContractData(stored) = &entry.data else {
                    continue;
                };

                match &stored.key {
                    ScVal::LedgerKeyContractInstance => {
                        let ScVal::ContractInstance(instance) = &stored.val else {
                            continue;
                        };
                        let Some(storage) = &instance.storage else {
                            continue;
                        };
                        for item in storage.0.iter() {
                            entries.push(SeedStorageEntry {
                                tier: StorageTier::Instance,
                                key: SeedValue::from_scval(&item.key),
                                value: SeedValue::from_scval(&item.val),
                                live_until: *live_until,
                            });
                        }
                    }
                    stored_key => {
                        let tier = match stored.durability {
                            ContractDataDurability::Temporary => StorageTier::Temporary,
                            ContractDataDurability::Persistent => StorageTier::Persistent,
                        };
                        entries.push(SeedStorageEntry {
                            tier,
                            key: SeedValue::from_scval(stored_key),
                            value: SeedValue::from_scval(&stored.val),
                            live_until: *live_until,
                        });
                    }
                }
            }

            seed.contracts.insert(
                (*label).to_string(),
                ContractSeed {
                    name: (*label).to_string(),
                    address: Some(ScAddress::from(*contract_addr).to_string()),
                    entries,
                },
            );
        }

        seed
    }

    /// Serialize this seed to pretty-printed JSON.
    pub fn to_json_string(&self) -> String {
        let mut root = Map::new();
        root.insert(
            "schema_version".to_string(),
            Value::from(self.schema_version),
        );

        let mut ledger_obj = Map::new();
        ledger_obj.insert("sequence".to_string(), Value::from(self.ledger.sequence));
        ledger_obj.insert("timestamp".to_string(), Value::from(self.ledger.timestamp));
        ledger_obj.insert(
            "protocol_version".to_string(),
            Value::from(self.ledger.protocol_version),
        );
        root.insert("ledger".to_string(), Value::Object(ledger_obj));

        let mut accounts_obj = Map::new();
        for (name, addr) in &self.accounts {
            accounts_obj.insert(name.clone(), Value::String(addr.clone()));
        }
        root.insert("accounts".to_string(), Value::Object(accounts_obj));

        let mut contracts_obj = Map::new();
        for (name, contract) in &self.contracts {
            let mut contract_obj = Map::new();
            if let Some(addr) = &contract.address {
                contract_obj.insert("address".to_string(), Value::String(addr.clone()));
            }
            let entries_arr = contract
                .entries
                .iter()
                .map(|entry| {
                    let mut entry_obj = Map::new();
                    entry_obj.insert(
                        "tier".to_string(),
                        Value::String(entry.tier.as_str().to_string()),
                    );
                    entry_obj.insert("key".to_string(), entry.key.to_json_value());
                    entry_obj.insert("value".to_string(), entry.value.to_json_value());
                    if let Some(live_until) = entry.live_until {
                        entry_obj.insert("live_until".to_string(), Value::from(live_until));
                    }
                    Value::Object(entry_obj)
                })
                .collect();
            contract_obj.insert("entries".to_string(), Value::Array(entries_arr));
            contracts_obj.insert(name.clone(), Value::Object(contract_obj));
        }
        root.insert("contracts".to_string(), Value::Object(contracts_obj));

        serde_json::to_string_pretty(&Value::Object(root)).unwrap_or_default()
    }

    /// Write this seed to a JSON file on disk.
    pub fn save_to_file(&self, path: &Path) -> Result<(), LedgerSeedError> {
        let mut text = self.to_json_string();
        text.push('\n');
        std::fs::write(path, text.as_bytes()).map_err(|err| LedgerSeedError::Io(err.to_string()))
    }
}

/// Rehydrated environment and named actors produced by [`LedgerSeedLoader`].
pub struct RehydratedSeed {
    pub env: Env,
    pub accounts: BTreeMap<String, Address>,
    pub seed: LedgerSeed,
}

impl RehydratedSeed {
    /// Look up a rehydrated named account address.
    pub fn account(&self, name: &str) -> Option<&Address> {
        self.accounts.get(name)
    }

    /// Apply all storage entries for `contract_name` from the loaded seed onto
    /// `contract_id` inside `self.env`.
    pub fn apply_contract(
        &self,
        contract_name: &str,
        contract_id: &Address,
    ) -> Result<usize, LedgerSeedError> {
        LedgerSeedLoader::apply_contract(&self.env, &self.seed, contract_name, contract_id)
    }

    /// Build a [`TestContext`] from the rehydrated environment, using the
    /// `"admin"` account (if present) and sorted `"user_*"` accounts.
    pub fn into_test_context(self) -> TestContext {
        let mut ctx = TestContext::with_env(self.env);
        if let Some(admin) = self.accounts.get("admin") {
            ctx.admin = admin.clone();
        }
        let mut indexed_users: Vec<(usize, Address)> = self
            .accounts
            .iter()
            .filter_map(|(name, addr)| {
                let suffix = name.strip_prefix("user_")?;
                let idx = suffix.parse::<usize>().ok()?;
                Some((idx, addr.clone()))
            })
            .collect();
        indexed_users.sort_by_key(|(idx, _)| *idx);
        ctx.users = indexed_users.into_iter().map(|(_, addr)| addr).collect();
        ctx
    }
}

/// Validates and loads [`LedgerSeed`] artifacts into fresh Soroban environments.
#[derive(Debug, Clone, Default)]
pub struct LedgerSeedLoader {
    mock_all_auths: bool,
}

impl LedgerSeedLoader {
    /// Create a loader that enables `mock_all_auths` on rehydrated environments.
    pub fn new() -> Self {
        Self {
            mock_all_auths: true,
        }
    }

    /// Disable automatic `mock_all_auths` on rehydrated environments.
    pub fn without_mock_auths(mut self) -> Self {
        self.mock_all_auths = false;
        self
    }

    /// Parse and validate a [`LedgerSeed`] from a JSON string.
    pub fn from_json_str(json: &str) -> Result<LedgerSeed, LedgerSeedError> {
        let root: Value =
            serde_json::from_str(json).map_err(|err| LedgerSeedError::Parse(err.to_string()))?;
        let obj = root.as_object().ok_or_else(|| {
            LedgerSeedError::Parse("top-level JSON must be an object".to_string())
        })?;

        let schema_raw = obj
            .get("schema_version")
            .ok_or_else(|| LedgerSeedError::MissingField {
                field: "schema_version".to_string(),
            })?
            .as_u64()
            .ok_or_else(|| LedgerSeedError::InvalidField {
                field: "schema_version".to_string(),
                reason: "expected positive integer".to_string(),
            })?;
        let schema_version =
            u32::try_from(schema_raw).map_err(|_| LedgerSeedError::InvalidField {
                field: "schema_version".to_string(),
                reason: format!("value {schema_raw} exceeds u32"),
            })?;
        if schema_version == 0 || schema_version > LEDGER_SEED_SCHEMA_VERSION {
            return Err(LedgerSeedError::UnsupportedSchemaVersion {
                found: schema_version,
                supported: LEDGER_SEED_SCHEMA_VERSION,
            });
        }

        let ledger_obj = obj
            .get("ledger")
            .ok_or_else(|| LedgerSeedError::MissingField {
                field: "ledger".to_string(),
            })?
            .as_object()
            .ok_or_else(|| LedgerSeedError::InvalidField {
                field: "ledger".to_string(),
                reason: "expected JSON object".to_string(),
            })?;

        let sequence = parse_required_u32(ledger_obj, "sequence", "ledger.sequence")?;
        let timestamp = parse_required_u64(ledger_obj, "timestamp", "ledger.timestamp")?;
        let protocol_version =
            parse_required_u32(ledger_obj, "protocol_version", "ledger.protocol_version")?;

        let mut accounts = BTreeMap::new();
        if let Some(accounts_val) = obj.get("accounts") {
            let accounts_obj =
                accounts_val
                    .as_object()
                    .ok_or_else(|| LedgerSeedError::InvalidField {
                        field: "accounts".to_string(),
                        reason: "expected JSON object mapping names to addresses".to_string(),
                    })?;
            for (name, addr_val) in accounts_obj {
                let addr = addr_val
                    .as_str()
                    .ok_or_else(|| LedgerSeedError::InvalidField {
                        field: format!("accounts.{name}"),
                        reason: "expected address string".to_string(),
                    })?;
                accounts.insert(name.clone(), addr.to_string());
            }
        }

        let mut contracts = BTreeMap::new();
        if let Some(contracts_val) = obj.get("contracts") {
            let contracts_obj =
                contracts_val
                    .as_object()
                    .ok_or_else(|| LedgerSeedError::InvalidField {
                        field: "contracts".to_string(),
                        reason: "expected JSON object mapping contract names to definitions"
                            .to_string(),
                    })?;
            for (contract_name, contract_val) in contracts_obj {
                let contract_obj =
                    contract_val
                        .as_object()
                        .ok_or_else(|| LedgerSeedError::InvalidField {
                            field: format!("contracts.{contract_name}"),
                            reason: "expected JSON object".to_string(),
                        })?;

                let address = match contract_obj.get("address") {
                    None | Some(Value::Null) => None,
                    Some(Value::String(s)) => Some(s.clone()),
                    Some(_) => {
                        return Err(LedgerSeedError::InvalidField {
                            field: format!("contracts.{contract_name}.address"),
                            reason: "expected string".to_string(),
                        })
                    }
                };

                let entries_val =
                    contract_obj
                        .get("entries")
                        .ok_or_else(|| LedgerSeedError::MissingField {
                            field: format!("contracts.{contract_name}.entries"),
                        })?;
                let entries_arr =
                    entries_val
                        .as_array()
                        .ok_or_else(|| LedgerSeedError::InvalidField {
                            field: format!("contracts.{contract_name}.entries"),
                            reason: "expected JSON array".to_string(),
                        })?;

                let mut entries = Vec::with_capacity(entries_arr.len());
                for (idx, item) in entries_arr.iter().enumerate() {
                    let entry_field = format!("contracts.{contract_name}.entries[{idx}]");
                    let entry_obj =
                        item.as_object()
                            .ok_or_else(|| LedgerSeedError::InvalidField {
                                field: entry_field.clone(),
                                reason: "expected JSON object".to_string(),
                            })?;

                    let tier_str = entry_obj
                        .get("tier")
                        .ok_or_else(|| LedgerSeedError::MissingField {
                            field: format!("{entry_field}.tier"),
                        })?
                        .as_str()
                        .ok_or_else(|| LedgerSeedError::InvalidField {
                            field: format!("{entry_field}.tier"),
                            reason: "expected string".to_string(),
                        })?;
                    let tier = parse_tier(tier_str, contract_name)?;

                    let key_val =
                        entry_obj
                            .get("key")
                            .ok_or_else(|| LedgerSeedError::MissingField {
                                field: format!("{entry_field}.key"),
                            })?;
                    let key = SeedValue::from_json_value(key_val, &format!("{entry_field}.key"))?;

                    let value_val =
                        entry_obj
                            .get("value")
                            .ok_or_else(|| LedgerSeedError::MissingField {
                                field: format!("{entry_field}.value"),
                            })?;
                    let value =
                        SeedValue::from_json_value(value_val, &format!("{entry_field}.value"))?;

                    let live_until = match entry_obj.get("live_until") {
                        None | Some(Value::Null) => None,
                        Some(v) => {
                            let raw = v.as_u64().ok_or_else(|| LedgerSeedError::InvalidField {
                                field: format!("{entry_field}.live_until"),
                                reason: "expected unsigned integer".to_string(),
                            })?;
                            let n =
                                u32::try_from(raw).map_err(|_| LedgerSeedError::InvalidField {
                                    field: format!("{entry_field}.live_until"),
                                    reason: format!("value {raw} exceeds u32"),
                                })?;
                            Some(n)
                        }
                    };

                    entries.push(SeedStorageEntry {
                        tier,
                        key,
                        value,
                        live_until,
                    });
                }

                contracts.insert(
                    contract_name.clone(),
                    ContractSeed {
                        name: contract_name.clone(),
                        address,
                        entries,
                    },
                );
            }
        }

        Ok(LedgerSeed {
            schema_version,
            ledger: LedgerSeedMetadata {
                sequence,
                timestamp,
                protocol_version,
            },
            accounts,
            contracts,
        })
    }

    /// Read, parse, and validate a [`LedgerSeed`] from a JSON file on disk.
    pub fn from_json_file(path: &Path) -> Result<LedgerSeed, LedgerSeedError> {
        let text =
            std::fs::read_to_string(path).map_err(|err| LedgerSeedError::Io(err.to_string()))?;
        Self::from_json_str(&text)
    }

    /// Rehydrate a fresh [`Env`] and named accounts from a validated [`LedgerSeed`].
    ///
    /// After registering contracts on `rehydrated.env`, call
    /// [`RehydratedSeed::apply_contract`] to populate each contract's Instance,
    /// Persistent, and Temporary storage entries.
    pub fn rehydrate(&self, seed: &LedgerSeed) -> Result<RehydratedSeed, LedgerSeedError> {
        let env = Env::default();
        if self.mock_all_auths {
            env.mock_all_auths();
        }
        env.ledger().with_mut(|li| {
            li.sequence_number = seed.ledger.sequence;
            li.timestamp = seed.ledger.timestamp;
            li.protocol_version = seed.ledger.protocol_version;
        });

        let mut accounts = BTreeMap::new();
        for (name, addr_str) in &seed.accounts {
            let addr = Address::from_string(&SorobanString::from_str(&env, addr_str));
            accounts.insert(name.clone(), addr);
        }

        Ok(RehydratedSeed {
            env,
            accounts,
            seed: seed.clone(),
        })
    }

    /// Apply a contract's storage entries from `seed` directly into `contract_id`
    /// on `env`, returning the number of entries written.
    pub fn apply_contract(
        env: &Env,
        seed: &LedgerSeed,
        contract_name: &str,
        contract_id: &Address,
    ) -> Result<usize, LedgerSeedError> {
        let contract =
            seed.contracts
                .get(contract_name)
                .ok_or_else(|| LedgerSeedError::ContractNotFound {
                    name: contract_name.to_string(),
                })?;

        let current_seq = env.ledger().sequence();
        let mut prepared: Vec<(StorageTier, ScVal, ScVal, Option<u32>)> =
            Vec::with_capacity(contract.entries.len());
        for (idx, entry) in contract.entries.iter().enumerate() {
            let key_scval = entry.key.to_scval(
                env,
                &seed.accounts,
                &format!("contracts.{contract_name}.entries[{idx}].key"),
            )?;
            let val_scval = entry.value.to_scval(
                env,
                &seed.accounts,
                &format!("contracts.{contract_name}.entries[{idx}].value"),
            )?;
            prepared.push((entry.tier, key_scval, val_scval, entry.live_until));
        }

        let count = prepared.len();
        env.as_contract(contract_id, || {
            let mut instance_ttl: Option<u32> = None;
            for (tier, key_scval, val_scval, live_until) in &prepared {
                let key_val = Val::try_from_val(env, key_scval).unwrap();
                let val_val = Val::try_from_val(env, val_scval).unwrap();
                match tier {
                    StorageTier::Instance => {
                        env.storage().instance().set(&key_val, &val_val);
                        if let Some(target) = live_until {
                            let ttl = target.saturating_sub(current_seq);
                            if ttl > 0 {
                                instance_ttl = Some(instance_ttl.map_or(ttl, |cur| cur.max(ttl)));
                            }
                        }
                    }
                    StorageTier::Persistent => {
                        env.storage().persistent().set(&key_val, &val_val);
                        if let Some(target) = live_until {
                            let ttl = target.saturating_sub(current_seq);
                            if ttl > 0 {
                                env.storage().persistent().extend_ttl(&key_val, ttl, ttl);
                            }
                        }
                    }
                    StorageTier::Temporary => {
                        env.storage().temporary().set(&key_val, &val_val);
                        if let Some(target) = live_until {
                            let ttl = target.saturating_sub(current_seq);
                            if ttl > 0 {
                                env.storage().temporary().extend_ttl(&key_val, ttl, ttl);
                            }
                        }
                    }
                }
            }
            if let Some(ttl) = instance_ttl {
                env.storage().instance().extend_ttl(ttl, ttl);
            }
        });

        Ok(count)
    }
}

fn parse_required_u32(
    obj: &Map<String, Value>,
    key: &str,
    full_path: &str,
) -> Result<u32, LedgerSeedError> {
    let raw = obj
        .get(key)
        .ok_or_else(|| LedgerSeedError::MissingField {
            field: full_path.to_string(),
        })?
        .as_u64()
        .ok_or_else(|| LedgerSeedError::InvalidField {
            field: full_path.to_string(),
            reason: "expected unsigned integer".to_string(),
        })?;
    u32::try_from(raw).map_err(|_| LedgerSeedError::InvalidField {
        field: full_path.to_string(),
        reason: format!("value {raw} exceeds u32"),
    })
}

fn parse_required_u64(
    obj: &Map<String, Value>,
    key: &str,
    full_path: &str,
) -> Result<u64, LedgerSeedError> {
    obj.get(key)
        .ok_or_else(|| LedgerSeedError::MissingField {
            field: full_path.to_string(),
        })?
        .as_u64()
        .ok_or_else(|| LedgerSeedError::InvalidField {
            field: full_path.to_string(),
            reason: "expected unsigned integer".to_string(),
        })
}

fn parse_tier(raw: &str, contract: &str) -> Result<StorageTier, LedgerSeedError> {
    match raw.to_ascii_lowercase().as_str() {
        "instance" => Ok(StorageTier::Instance),
        "persistent" => Ok(StorageTier::Persistent),
        "temporary" => Ok(StorageTier::Temporary),
        _ => Err(LedgerSeedError::InvalidTier {
            contract: contract.to_string(),
            tier: raw.to_string(),
        }),
    }
}

fn contract_hash(address: &ScAddress) -> Option<[u8; 32]> {
    let ScAddress::Contract(id) = address else {
        return None;
    };
    Some(id.0 .0)
}

fn contract_hash_of(env: &Env, address: &Address) -> Option<[u8; 32]> {
    let ScVal::Address(sc_address) =
        soroban_sdk::TryFromVal::try_from_val(env, &address.to_val()).ok()?
    else {
        return None;
    };
    contract_hash(&sc_address)
}

fn encode_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn decode_hex(hex: &str) -> Result<Vec<u8>, String> {
    if !hex.len().is_multiple_of(2) {
        return Err("hex string must have an even number of characters".to_string());
    }
    let bytes = hex.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    let mut i = 0;
    while i < bytes.len() {
        let hi = hex_nibble(bytes[i])?;
        let lo = hex_nibble(bytes[i + 1])?;
        out.push((hi << 4) | lo);
        i += 2;
    }
    Ok(out)
}

fn hex_nibble(byte: u8) -> Result<u8, String> {
    match byte {
        b'0'..=b'9' => Ok(byte - b'0'),
        b'a'..=b'f' => Ok(byte - b'a' + 10),
        b'A'..=b'F' => Ok(byte - b'A' + 10),
        other => Err(format!("invalid hex character `{}`", other as char)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::builder::TestContextBuilder;
    use soroban_sdk::{contract, contractimpl, symbol_short, Address, Env, Symbol};

    #[contract]
    pub struct VaultContract;

    #[contractimpl]
    impl VaultContract {
        pub fn init(env: Env, admin: Address, fee_bps: u32, balance: i128, nonce: u64) {
            env.storage()
                .instance()
                .set(&symbol_short!("admin"), &admin);
            env.storage()
                .instance()
                .set(&symbol_short!("fee_bps"), &fee_bps);
            env.storage()
                .persistent()
                .set(&Symbol::new(&env, "balance"), &balance);
            env.storage()
                .temporary()
                .set(&Symbol::new(&env, "nonce"), &nonce);
        }

        pub fn admin(env: Env) -> Address {
            env.storage()
                .instance()
                .get(&symbol_short!("admin"))
                .unwrap()
        }

        pub fn fee_bps(env: Env) -> u32 {
            env.storage()
                .instance()
                .get(&symbol_short!("fee_bps"))
                .unwrap()
        }

        pub fn balance(env: Env) -> i128 {
            env.storage()
                .persistent()
                .get(&Symbol::new(&env, "balance"))
                .unwrap()
        }

        pub fn nonce(env: Env) -> u64 {
            env.storage()
                .temporary()
                .get(&Symbol::new(&env, "nonce"))
                .unwrap()
        }

        #[allow(deprecated)]
        pub fn clock(env: Env) -> (u32, u64, u32) {
            (
                env.ledger().sequence(),
                env.ledger().timestamp(),
                env.ledger().protocol_version(),
            )
        }
    }

    #[test]
    fn export_and_rehydrate_round_trip_reproduces_contract_reads_and_clock() {
        let ctx = TestContextBuilder::new().with_users(2).build();
        ctx.env.ledger().with_mut(|li| {
            li.sequence_number = 42_000;
            li.timestamp = 1_735_000_000;
            li.protocol_version = 22;
        });

        let contract_id = ctx.env.register(VaultContract, ());
        let client = VaultContractClient::new(&ctx.env, &contract_id);
        client.init(&ctx.admin, &35u32, &9_500_000i128, &77u64);

        let exported = LedgerSeed::export_from_context(&ctx, &[("vault", &contract_id)]);
        let json = exported.to_json_string();

        let loaded = LedgerSeedLoader::from_json_str(&json).expect("valid seed JSON");
        assert_eq!(loaded, exported);

        let rehydrated = LedgerSeedLoader::new()
            .rehydrate(&loaded)
            .expect("rehydrate env");
        let new_contract = rehydrated.env.register(VaultContract, ());
        let written = rehydrated
            .apply_contract("vault", &new_contract)
            .expect("apply contract storage");
        assert_eq!(written, 4);

        let new_client = VaultContractClient::new(&rehydrated.env, &new_contract);
        assert_eq!(new_client.fee_bps(), 35);
        assert_eq!(new_client.balance(), 9_500_000);
        assert_eq!(new_client.nonce(), 77);
        assert_eq!(new_client.clock(), (42_000, 1_735_000_000, 22));
        assert_eq!(
            ScAddress::from(&new_client.admin()).to_string(),
            ScAddress::from(&ctx.admin).to_string()
        );
    }

    #[test]
    fn declarative_json_with_account_alias_rehydrates_cleanly() {
        let ctx = TestContext::new();
        let admin_str = ScAddress::from(&ctx.admin).to_string();

        let json = format!(
            r#"{{
                "schema_version": 1,
                "ledger": {{
                    "sequence": 100,
                    "timestamp": 1700000500,
                    "protocol_version": 21
                }},
                "accounts": {{
                    "admin": "{admin_str}"
                }},
                "contracts": {{
                    "vault": {{
                        "entries": [
                            {{
                                "tier": "instance",
                                "key": {{ "type": "symbol", "value": "admin" }},
                                "value": {{ "type": "address", "value": "@admin" }}
                            }},
                            {{
                                "tier": "instance",
                                "key": {{ "type": "symbol", "value": "fee_bps" }},
                                "value": {{ "type": "u32", "value": 50 }}
                            }},
                            {{
                                "tier": "persistent",
                                "key": {{ "type": "symbol", "value": "balance" }},
                                "value": {{ "type": "i128", "value": "1234567890" }},
                                "live_until": 5000
                            }},
                            {{
                                "tier": "temporary",
                                "key": {{ "type": "symbol", "value": "nonce" }},
                                "value": {{ "type": "u64", "value": 9 }},
                                "live_until": 200
                            }}
                        ]
                    }}
                }}
            }}"#
        );

        let seed = LedgerSeedLoader::from_json_str(&json).expect("valid declarative seed");
        let rehydrated = LedgerSeedLoader::new().rehydrate(&seed).unwrap();
        let contract_id = rehydrated.env.register(VaultContract, ());
        rehydrated.apply_contract("vault", &contract_id).unwrap();

        let client = VaultContractClient::new(&rehydrated.env, &contract_id);
        assert_eq!(client.fee_bps(), 50);
        assert_eq!(client.balance(), 1_234_567_890);
        assert_eq!(client.nonce(), 9);
        assert_eq!(client.clock(), (100, 1_700_000_500, 21));
    }

    #[test]
    fn malformed_seed_reports_clear_diagnostics() {
        // Unsupported schema version
        let bad_version = r#"{
            "schema_version": 99,
            "ledger": { "sequence": 1, "timestamp": 1, "protocol_version": 22 }
        }"#;
        assert_eq!(
            LedgerSeedLoader::from_json_str(bad_version),
            Err(LedgerSeedError::UnsupportedSchemaVersion {
                found: 99,
                supported: LEDGER_SEED_SCHEMA_VERSION,
            })
        );

        // Invalid storage tier
        let bad_tier = r#"{
            "schema_version": 1,
            "ledger": { "sequence": 1, "timestamp": 1, "protocol_version": 22 },
            "contracts": {
                "vault": {
                    "entries": [
                        {
                            "tier": "ephemeral",
                            "key": { "type": "symbol", "value": "k" },
                            "value": { "type": "u32", "value": 1 }
                        }
                    ]
                }
            }
        }"#;
        assert_eq!(
            LedgerSeedLoader::from_json_str(bad_tier),
            Err(LedgerSeedError::InvalidTier {
                contract: "vault".to_string(),
                tier: "ephemeral".to_string(),
            })
        );

        // Missing required ledger field
        let missing_ts = r#"{
            "schema_version": 1,
            "ledger": { "sequence": 1, "protocol_version": 22 }
        }"#;
        assert_eq!(
            LedgerSeedLoader::from_json_str(missing_ts),
            Err(LedgerSeedError::MissingField {
                field: "ledger.timestamp".to_string(),
            })
        );

        // Invalid JSON syntax
        assert!(matches!(
            LedgerSeedLoader::from_json_str("{ not json"),
            Err(LedgerSeedError::Parse(_))
        ));
    }
}
