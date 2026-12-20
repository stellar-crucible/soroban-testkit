//! A deterministic SHA-256 root over the live storage of one or more contracts,
//! so two ledger states can be compared for equivalence in one comparison.
//!
//! Refactors and differential implementations are easiest to check by running
//! the same workflow against both and asking whether they left the same state
//! behind. Walking every key of every contract to answer that is verbose and
//! slow to read; [`LedgerStateHasher`] folds the state into a 32-byte root
//! instead, and [`diff_roots`] only walks the keys when the roots disagree.
//!
//! Canonical form:
//!
//! - Every live `ContractData` entry of the chosen contracts is one leaf.
//!   Instance storage is unfolded into one leaf per key, like the other tiers.
//! - Leaves are sorted by contract, then storage tier, then the key's XDR
//!   bytes, so insertion order and capture order never reach the hash.
//! - A leaf hashes the contract identity, the tier, and the key and value as
//!   length-prefixed XDR. Only the stored value is hashed, not the whole ledger
//!   entry, so the `last_modified_ledger_seq` the host stamps on every write is
//!   not part of the state. TTLs are left out unless [`HashOptions::include_ttl`]
//!   asks for them.
//! - Leaves and interior nodes are combined in a binary Merkle tree with
//!   distinct domain prefixes (`0x00` for a leaf, `0x01` for a node). An odd
//!   node at the end of a level is carried up unchanged. The root of an empty
//!   state is the SHA-256 of no bytes.
//!
//! The contract instance's executable (its Wasm hash) is not hashed: two
//! implementations of the same contract hold equivalent state when their
//! storage agrees, whatever code produced it.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use soroban_sdk::xdr::{
    ContractDataDurability, LedgerEntryData, LedgerKey, Limits, ScVal, WriteXdr,
};
use soroban_sdk::{Address, Env, IntoVal, TryFromVal, Val};

use crate::stack_depth::contract_strkey;
use crate::storage::{contract_hash, contract_hash_of, render, StorageTier};

/// Which contract a leaf belongs to, in the form the hash sees.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ContractRef {
    /// The contract's 32-byte id.
    Id([u8; 32]),
    /// The contract's position in the list given to
    /// [`LedgerStateHasher::capture`], used when
    /// [`HashOptions::positional_contracts`] is set so two deployments at
    /// different addresses can be compared.
    Position(u32),
}

impl std::fmt::Display for ContractRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ContractRef::Id(id) => f.write_str(&contract_strkey(id)),
            ContractRef::Position(index) => write!(f, "contract #{index}"),
        }
    }
}

/// One live storage entry in canonical form.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StateEntry {
    pub contract: ContractRef,
    pub tier: StorageTier,
    /// The key's XDR bytes; the sort key within a contract and tier.
    pub key: Vec<u8>,
    /// The stored value's XDR bytes.
    pub value: Vec<u8>,
    /// Ledger sequence the entry dies at; `None` when it never expires.
    pub live_until: Option<u32>,
    /// The key rendered for diagnostics.
    pub key_label: String,
    /// The value rendered for diagnostics.
    pub value_label: String,
}

impl StateEntry {
    /// Build an entry from decoded key and value.
    pub fn new(
        contract: ContractRef,
        tier: StorageTier,
        key: &ScVal,
        value: &ScVal,
        live_until: Option<u32>,
    ) -> Self {
        Self {
            contract,
            tier,
            key: xdr_bytes(key),
            value: xdr_bytes(value),
            live_until,
            key_label: render(key),
            value_label: render(value),
        }
    }

    /// `tier:key`, the form diagnostics quote.
    pub fn qualified(&self) -> String {
        format!("{}:{}", self.tier.as_str(), self.key_label)
    }

    fn identity(&self) -> (ContractRef, StorageTier, &[u8]) {
        (self.contract, self.tier, &self.key)
    }
}

/// What goes into the root.
///
/// The default hashes every key and value of every tier, identifies contracts
/// by id, and leaves TTLs out, so extending an entry's lifetime does not change
/// the state root.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HashOptions {
    include_ttl: bool,
    positional_contracts: bool,
    excluded_tiers: BTreeSet<StorageTier>,
    excluded_keys: BTreeSet<Vec<u8>>,
}

impl HashOptions {
    pub fn new() -> Self {
        Self::default()
    }

    /// Hash each entry's `live_until` ledger too, so a TTL-only change moves the
    /// root and shows up in a diff.
    pub fn include_ttl(mut self, include: bool) -> Self {
        self.include_ttl = include;
        self
    }

    /// Identify contracts by their position in the captured list rather than
    /// by address.
    pub fn positional_contracts(mut self, positional: bool) -> Self {
        self.positional_contracts = positional;
        self
    }

    /// Leave a whole storage tier out of the root.
    pub fn exclude_tier(mut self, tier: StorageTier) -> Self {
        self.excluded_tiers.insert(tier);
        self
    }

    /// Leave every entry stored under `key` out of the root, in any tier of
    /// any contract. Use it for volatile values such as a last-updated
    /// timestamp or a nonce.
    pub fn exclude_scval_key(mut self, key: &ScVal) -> Self {
        self.excluded_keys.insert(xdr_bytes(key));
        self
    }

    /// [`HashOptions::exclude_scval_key`] for an SDK value such as a
    /// `Symbol` or a `#[contracttype]` key.
    pub fn exclude_key<K: IntoVal<Env, Val>>(self, env: &Env, key: &K) -> Self {
        let val: Val = key.into_val(env);
        match ScVal::try_from_val(env, &val) {
            Ok(scval) => self.exclude_scval_key(&scval),
            Err(_) => self,
        }
    }

    fn keeps(&self, entry: &StateEntry) -> bool {
        !self.excluded_tiers.contains(&entry.tier) && !self.excluded_keys.contains(&entry.key)
    }
}

/// Builds [`LedgerStateSnapshot`]s under one set of [`HashOptions`].
#[derive(Clone, Debug, Default)]
pub struct LedgerStateHasher {
    options: HashOptions,
}

impl LedgerStateHasher {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_options(options: HashOptions) -> Self {
        Self { options }
    }

    pub fn options(&self) -> &HashOptions {
        &self.options
    }

    /// Read the live storage of every contract in `contracts` out of a test
    /// environment and hash it.
    ///
    /// An address that is not a contract owns no data and adds nothing.
    pub fn capture(&self, env: &Env, contracts: &[Address]) -> LedgerStateSnapshot {
        let mut wanted: BTreeMap<[u8; 32], ContractRef> = BTreeMap::new();
        for (position, address) in contracts.iter().enumerate() {
            let Some(hash) = contract_hash_of(env, address) else {
                continue;
            };
            let identity = if self.options.positional_contracts {
                ContractRef::Position(u32::try_from(position).unwrap_or(u32::MAX))
            } else {
                ContractRef::Id(hash)
            };
            wanted.entry(hash).or_insert(identity);
        }

        let mut entries = Vec::new();
        for (key, (entry, live_until)) in env.to_ledger_snapshot().ledger_entries.iter() {
            let LedgerKey::ContractData(lookup) = &**key else {
                continue;
            };
            let Some(contract) = contract_hash(&lookup.contract).and_then(|h| wanted.get(&h))
            else {
                continue;
            };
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
                        entries.push(StateEntry::new(
                            *contract,
                            StorageTier::Instance,
                            &item.key,
                            &item.val,
                            *live_until,
                        ));
                    }
                }
                stored_key => {
                    let tier = match stored.durability {
                        ContractDataDurability::Temporary => StorageTier::Temporary,
                        ContractDataDurability::Persistent => StorageTier::Persistent,
                    };
                    entries.push(StateEntry::new(
                        *contract,
                        tier,
                        stored_key,
                        &stored.val,
                        *live_until,
                    ));
                }
            }
        }
        self.hash_entries(entries)
    }

    /// Hash entries gathered some other way. Their order does not matter.
    pub fn hash_entries(
        &self,
        entries: impl IntoIterator<Item = StateEntry>,
    ) -> LedgerStateSnapshot {
        let mut entries: Vec<StateEntry> = entries
            .into_iter()
            .filter(|entry| self.options.keeps(entry))
            .collect();
        entries.sort_by(|a, b| {
            a.identity()
                .cmp(&b.identity())
                .then_with(|| a.value.cmp(&b.value))
                .then_with(|| a.live_until.cmp(&b.live_until))
        });
        let leaves: Vec<[u8; 32]> = entries
            .iter()
            .map(|entry| leaf_hash(entry, self.options.include_ttl))
            .collect();
        LedgerStateSnapshot {
            root: merkle_root(leaves),
            entries,
            options: self.options.clone(),
        }
    }
}

/// A canonical, hashed view of contract storage.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LedgerStateSnapshot {
    entries: Vec<StateEntry>,
    root: [u8; 32],
    options: HashOptions,
}

impl LedgerStateSnapshot {
    /// The 32-byte SHA-256 state root.
    pub fn root(&self) -> [u8; 32] {
        self.root
    }

    /// The root as lowercase hex.
    pub fn root_hex(&self) -> String {
        hex(&self.root)
    }

    /// The hashed entries in canonical order.
    pub fn entries(&self) -> &[StateEntry] {
        &self.entries
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The options the root was computed under.
    pub fn options(&self) -> &HashOptions {
        &self.options
    }
}

/// How one key differs between two snapshots.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StateChangeKind {
    /// Only the second snapshot holds the key.
    Added,
    /// Only the first snapshot holds the key.
    Removed,
    /// Both hold the key with different values.
    ValueChanged,
    /// Same value, different `live_until`; reported only when both snapshots
    /// hashed TTLs.
    TtlChanged,
}

impl StateChangeKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            StateChangeKind::Added => "added",
            StateChangeKind::Removed => "removed",
            StateChangeKind::ValueChanged => "value changed",
            StateChangeKind::TtlChanged => "ttl changed",
        }
    }
}

/// One differing key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StateChange {
    pub contract: ContractRef,
    pub tier: StorageTier,
    pub key: String,
    pub kind: StateChangeKind,
    /// The first snapshot's value (or `live_until` for a TTL change).
    pub before: Option<String>,
    /// The second snapshot's value (or `live_until` for a TTL change).
    pub after: Option<String>,
}

/// The outcome of comparing two snapshots.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StateDiff {
    pub root_a: [u8; 32],
    pub root_b: [u8; 32],
    /// The two snapshots were hashed under different [`HashOptions`], so their
    /// roots are not comparable.
    pub options_differ: bool,
    changes: Vec<StateChange>,
}

impl StateDiff {
    /// The roots agree, so the states are equivalent.
    pub fn is_equal(&self) -> bool {
        self.root_a == self.root_b
    }

    /// Every differing key, in canonical order. Empty when the roots match.
    pub fn changes(&self) -> &[StateChange] {
        &self.changes
    }

    /// A Markdown report: both roots, then one table row per differing key.
    pub fn to_markdown(&self) -> String {
        let mut md = String::from("## Ledger state comparison\n\n");
        let _ = writeln!(md, "- root A: `{}`", hex(&self.root_a));
        let _ = writeln!(md, "- root B: `{}`", hex(&self.root_b));
        md.push('\n');
        if self.is_equal() {
            md.push_str("The states are identical.\n");
            return md;
        }
        if self.options_differ {
            md.push_str(
                "The snapshots were hashed with different options, so their roots are not \
                 comparable. Hash both with the same `HashOptions`.\n\n",
            );
        }
        if self.changes.is_empty() {
            md.push_str("No key differs under the options both snapshots share.\n");
            return md;
        }
        let _ = writeln!(md, "{} key(s) differ:\n", self.changes.len());
        md.push_str("| Contract | Tier | Key | Change | Before | After |\n");
        md.push_str("|---|---|---|---|---|---|\n");
        for change in &self.changes {
            let _ = writeln!(
                md,
                "| {} | {} | {} | {} | {} | {} |",
                change.contract,
                change.tier.as_str(),
                cell(&change.key),
                change.kind.as_str(),
                change.before.as_deref().map(cell).unwrap_or_default(),
                change.after.as_deref().map(cell).unwrap_or_default(),
            );
        }
        md
    }
}

/// Compare two snapshots. Matching roots return at once without walking any
/// entry; differing roots fall back to an exact key-level diff.
pub fn diff_roots(a: &LedgerStateSnapshot, b: &LedgerStateSnapshot) -> StateDiff {
    let mut diff = StateDiff {
        root_a: a.root,
        root_b: b.root,
        options_differ: a.options != b.options,
        changes: Vec::new(),
    };
    if diff.is_equal() {
        return diff;
    }

    let compare_ttl = a.options.include_ttl && b.options.include_ttl;
    let (left, right) = (index(a), index(b));
    let keys: BTreeSet<_> = left.keys().chain(right.keys()).cloned().collect();
    for key in keys {
        let (before, after) = (left.get(&key), right.get(&key));
        let any = before.or(after).copied();
        let Some(any) = any else { continue };
        let change = |kind, before: Option<String>, after: Option<String>| StateChange {
            contract: any.contract,
            tier: any.tier,
            key: any.key_label.clone(),
            kind,
            before,
            after,
        };
        match (before, after) {
            (Some(x), None) => diff.changes.push(change(
                StateChangeKind::Removed,
                Some(x.value_label.clone()),
                None,
            )),
            (None, Some(y)) => diff.changes.push(change(
                StateChangeKind::Added,
                None,
                Some(y.value_label.clone()),
            )),
            (Some(x), Some(y)) if x.value != y.value => diff.changes.push(change(
                StateChangeKind::ValueChanged,
                Some(x.value_label.clone()),
                Some(y.value_label.clone()),
            )),
            (Some(x), Some(y)) if compare_ttl && x.live_until != y.live_until => {
                diff.changes.push(change(
                    StateChangeKind::TtlChanged,
                    Some(ttl_label(x.live_until)),
                    Some(ttl_label(y.live_until)),
                ))
            }
            _ => {}
        }
    }
    diff
}

type EntryIndex<'a> = BTreeMap<(ContractRef, StorageTier, &'a [u8]), &'a StateEntry>;

fn index(snapshot: &LedgerStateSnapshot) -> EntryIndex<'_> {
    snapshot
        .entries
        .iter()
        .map(|entry| (entry.identity(), entry))
        .collect()
}

fn ttl_label(live_until: Option<u32>) -> String {
    live_until.map_or_else(|| "never".to_string(), |ledger| ledger.to_string())
}

fn cell(text: &str) -> String {
    text.replace('|', "\\|").replace('\n', " ")
}

const LEAF_PREFIX: u8 = 0x00;
const NODE_PREFIX: u8 = 0x01;

fn leaf_hash(entry: &StateEntry, include_ttl: bool) -> [u8; 32] {
    let mut buf = Vec::with_capacity(48 + entry.key.len() + entry.value.len());
    buf.push(LEAF_PREFIX);
    match entry.contract {
        ContractRef::Id(id) => {
            buf.push(0);
            buf.extend_from_slice(&id);
        }
        ContractRef::Position(index) => {
            buf.push(1);
            buf.extend_from_slice(&index.to_be_bytes());
        }
    }
    buf.push(match entry.tier {
        StorageTier::Instance => 0,
        StorageTier::Persistent => 1,
        StorageTier::Temporary => 2,
    });
    for part in [&entry.key, &entry.value] {
        buf.extend_from_slice(&(part.len() as u64).to_be_bytes());
        buf.extend_from_slice(part);
    }
    if include_ttl {
        match entry.live_until {
            Some(ledger) => {
                buf.push(1);
                buf.extend_from_slice(&ledger.to_be_bytes());
            }
            None => buf.push(0),
        }
    }
    sha256(&buf)
}

fn merkle_root(mut level: Vec<[u8; 32]>) -> [u8; 32] {
    if level.is_empty() {
        return sha256(&[]);
    }
    while level.len() > 1 {
        level = level
            .chunks(2)
            .map(|pair| match pair {
                [left, right] => {
                    let mut buf = [0u8; 65];
                    buf[0] = NODE_PREFIX;
                    buf[1..33].copy_from_slice(left);
                    buf[33..].copy_from_slice(right);
                    sha256(&buf)
                }
                [odd] => *odd,
                _ => unreachable!("chunks(2) yields one or two items"),
            })
            .collect();
    }
    level[0]
}

fn xdr_bytes(value: &impl WriteXdr) -> Vec<u8> {
    value.to_xdr(Limits::none()).unwrap_or_default()
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// SHA-256 (FIPS 180-4).
///
/// Written out here rather than taken from a crate so the testkit gains no
/// dependency for it; the tests pin it to the FIPS vectors and to the Soroban
/// host's own `sha256`.
pub fn sha256(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut state: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];

    let mut message = data.to_vec();
    let bit_len = (data.len() as u64).wrapping_mul(8);
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&bit_len.to_be_bytes());

    for block in message.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for (i, word) in block.as_chunks::<4>().0.iter().enumerate() {
            w[i] = u32::from_be_bytes(*word);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = state;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ (!e & g);
            let t1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (slot, value) in state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
            *slot = slot.wrapping_add(value);
        }
    }

    let mut out = [0u8; 32];
    for (chunk, word) in out.as_chunks_mut::<4>().0.iter_mut().zip(state) {
        chunk.copy_from_slice(&word.to_be_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use soroban_sdk::{contract, contractimpl, symbol_short, Bytes, Env, Symbol};

    #[contract]
    pub struct Ledger;

    #[contractimpl]
    impl Ledger {
        pub fn put(env: Env, key: Symbol, value: u64) {
            env.storage().persistent().set(&key, &value);
        }

        pub fn put_temp(env: Env, key: Symbol, value: u64) {
            env.storage().temporary().set(&key, &value);
        }

        pub fn put_inst(env: Env, key: Symbol, value: u64) {
            env.storage().instance().set(&key, &value);
        }

        pub fn drop_key(env: Env, key: Symbol) {
            env.storage().persistent().remove(&key);
        }

        pub fn bump(env: Env, key: Symbol, ledgers: u32) {
            env.storage()
                .persistent()
                .extend_ttl(&key, ledgers, ledgers);
        }
    }

    fn id(byte: u8) -> ContractRef {
        ContractRef::Id([byte; 32])
    }

    fn sym(name: &str) -> ScVal {
        ScVal::Symbol(name.try_into().unwrap())
    }

    fn entry(contract: ContractRef, tier: StorageTier, key: &str, value: u64) -> StateEntry {
        StateEntry::new(contract, tier, &sym(key), &ScVal::U64(value), Some(100))
    }

    fn sample() -> Vec<StateEntry> {
        vec![
            entry(id(1), StorageTier::Persistent, "alpha", 1),
            entry(id(1), StorageTier::Instance, "admin", 7),
            entry(id(2), StorageTier::Temporary, "nonce", 9),
            entry(id(2), StorageTier::Persistent, "beta", 2),
            entry(id(1), StorageTier::Persistent, "gamma", 3),
        ]
    }

    fn unhex(text: &str) -> Vec<u8> {
        (0..text.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
            .collect()
    }

    #[test]
    fn sha256_matches_the_fips_vectors() {
        assert_eq!(
            sha256(b"").to_vec(),
            unhex("e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855")
        );
        assert_eq!(
            sha256(b"abc").to_vec(),
            unhex("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad")
        );
        assert_eq!(
            sha256(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq").to_vec(),
            unhex("248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1")
        );
        assert_eq!(
            sha256(&vec![b'a'; 1_000_000]).to_vec(),
            unhex("cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0")
        );
    }

    #[test]
    fn sha256_agrees_with_the_host_at_every_padding_boundary() {
        let env = Env::default();
        for len in 0..200usize {
            let data: Vec<u8> = (0..len).map(|i| (i * 31 + 7) as u8).collect();
            let host = env.crypto().sha256(&Bytes::from_slice(&env, &data));
            assert_eq!(sha256(&data), host.to_array(), "length {len}");
        }
    }

    #[test]
    fn root_is_independent_of_insertion_order() {
        let hasher = LedgerStateHasher::new();
        let forward = hasher.hash_entries(sample());
        let mut reversed = sample();
        reversed.reverse();
        let backward = hasher.hash_entries(reversed);
        let mut rotated = sample();
        rotated.rotate_left(2);
        let shuffled = hasher.hash_entries(rotated);

        assert_eq!(forward.root(), backward.root());
        assert_eq!(forward.root(), shuffled.root());
        assert_eq!(forward.entries(), backward.entries());
        assert_eq!(forward.len(), 5);
    }

    #[test]
    fn captured_root_is_independent_of_write_order() {
        let env = Env::default();
        let first = env.register(Ledger, ());
        let second = env.register(Ledger, ());
        let a = LedgerClient::new(&env, &first);
        let b = LedgerClient::new(&env, &second);
        a.put(&symbol_short!("x"), &1);
        a.put(&symbol_short!("y"), &2);
        a.put_inst(&symbol_short!("cfg"), &3);
        b.put_inst(&symbol_short!("cfg"), &3);
        b.put(&symbol_short!("y"), &2);
        b.put(&symbol_short!("x"), &1);

        let hasher = LedgerStateHasher::with_options(HashOptions::new().positional_contracts(true));
        let root_a = hasher.capture(&env, std::slice::from_ref(&first));
        let root_b = hasher.capture(&env, std::slice::from_ref(&second));
        assert_eq!(root_a.root(), root_b.root());
        assert_eq!(root_a.len(), 3);

        // By id, the same storage under two addresses is two different states.
        let by_id = LedgerStateHasher::new();
        assert_ne!(
            by_id.capture(&env, std::slice::from_ref(&first)).root(),
            by_id.capture(&env, std::slice::from_ref(&second)).root()
        );
        // And the order the contracts are listed in does not matter by id.
        assert_eq!(
            by_id.capture(&env, &[first.clone(), second.clone()]).root(),
            by_id.capture(&env, &[second, first]).root()
        );
    }

    #[test]
    fn tier_is_part_of_the_root() {
        let hasher = LedgerStateHasher::new();
        let persistent = hasher.hash_entries([entry(id(1), StorageTier::Persistent, "k", 1)]);
        let temporary = hasher.hash_entries([entry(id(1), StorageTier::Temporary, "k", 1)]);
        let instance = hasher.hash_entries([entry(id(1), StorageTier::Instance, "k", 1)]);
        assert_ne!(persistent.root(), temporary.root());
        assert_ne!(persistent.root(), instance.root());
        assert_ne!(temporary.root(), instance.root());

        let diff = diff_roots(&persistent, &temporary);
        let kinds: Vec<_> = diff
            .changes()
            .iter()
            .map(|change| (change.tier, change.kind))
            .collect();
        assert_eq!(
            kinds,
            vec![
                (StorageTier::Persistent, StateChangeKind::Removed),
                (StorageTier::Temporary, StateChangeKind::Added),
            ]
        );
    }

    #[test]
    fn captured_tier_is_part_of_the_root() {
        let env = Env::default();
        let first = env.register(Ledger, ());
        let second = env.register(Ledger, ());
        LedgerClient::new(&env, &first).put(&symbol_short!("k"), &1);
        LedgerClient::new(&env, &second).put_temp(&symbol_short!("k"), &1);
        let hasher = LedgerStateHasher::with_options(HashOptions::new().positional_contracts(true));
        assert_ne!(
            hasher.capture(&env, &[first]).root(),
            hasher.capture(&env, &[second]).root()
        );
    }

    #[test]
    fn single_bit_value_change_flips_the_root_and_names_the_key() {
        let hasher = LedgerStateHasher::new();
        let base = hasher.hash_entries(sample());
        let mut flipped = sample();
        flipped[4] = entry(id(1), StorageTier::Persistent, "gamma", 3 ^ 1);
        let changed = hasher.hash_entries(flipped);

        assert_ne!(base.root(), changed.root());
        let diff = diff_roots(&base, &changed);
        assert!(!diff.is_equal());
        assert_eq!(
            diff.changes(),
            &[StateChange {
                contract: id(1),
                tier: StorageTier::Persistent,
                key: "gamma".to_string(),
                kind: StateChangeKind::ValueChanged,
                before: Some("3".to_string()),
                after: Some("2".to_string()),
            }]
        );
        let markdown = diff.to_markdown();
        assert!(markdown.contains(&base.root_hex()));
        assert!(markdown.contains(&changed.root_hex()));
        assert!(markdown.contains("| persistent | gamma | value changed | 3 | 2 |"));
    }

    #[test]
    fn captured_change_is_reported_with_its_key() {
        let env = Env::default();
        let contract = env.register(Ledger, ());
        let client = LedgerClient::new(&env, &contract);
        client.put(&symbol_short!("a"), &10);
        client.put(&symbol_short!("b"), &20);
        let hasher = LedgerStateHasher::new();
        let before = hasher.capture(&env, std::slice::from_ref(&contract));

        client.put(&symbol_short!("b"), &21);
        client.drop_key(&symbol_short!("a"));
        client.put(&symbol_short!("c"), &30);
        let after = hasher.capture(&env, std::slice::from_ref(&contract));

        let diff = diff_roots(&before, &after);
        let summary: Vec<_> = diff
            .changes()
            .iter()
            .map(|change| (change.key.as_str(), change.kind))
            .collect();
        assert_eq!(
            summary,
            vec![
                ("a", StateChangeKind::Removed),
                ("b", StateChangeKind::ValueChanged),
                ("c", StateChangeKind::Added),
            ]
        );
        let strkey = ContractRef::Id(contract_hash_of(&env, &contract).unwrap()).to_string();
        assert!(strkey.starts_with('C') && strkey.len() == 56);
        assert!(diff.to_markdown().contains(&strkey));
    }

    #[test]
    fn matching_roots_short_circuit() {
        let hasher = LedgerStateHasher::new();
        let a = hasher.hash_entries(sample());
        let b = hasher.hash_entries(sample());
        let diff = diff_roots(&a, &b);
        assert!(diff.is_equal());
        assert!(diff.changes().is_empty());
        assert!(!diff.options_differ);
        assert!(diff.to_markdown().contains("identical"));
    }

    #[test]
    fn ttl_is_ignored_unless_asked_for() {
        let mut later = sample();
        for item in &mut later {
            item.live_until = Some(5_000);
        }

        let default = LedgerStateHasher::new();
        assert_eq!(
            default.hash_entries(sample()).root(),
            default.hash_entries(later.clone()).root()
        );

        let with_ttl = LedgerStateHasher::with_options(HashOptions::new().include_ttl(true));
        let a = with_ttl.hash_entries(sample());
        let b = with_ttl.hash_entries(later);
        assert_ne!(a.root(), b.root());
        let diff = diff_roots(&a, &b);
        assert_eq!(diff.changes().len(), 5);
        assert!(diff
            .changes()
            .iter()
            .all(|change| change.kind == StateChangeKind::TtlChanged
                && change.before.as_deref() == Some("100")
                && change.after.as_deref() == Some("5000")));
    }

    #[test]
    fn captured_ttl_bump_moves_only_a_ttl_aware_root() {
        let env = Env::default();
        let contract = env.register(Ledger, ());
        let client = LedgerClient::new(&env, &contract);
        client.put(&symbol_short!("k"), &1);
        let plain = LedgerStateHasher::new();
        let ttl = LedgerStateHasher::with_options(HashOptions::new().include_ttl(true));
        let plain_before = plain.capture(&env, std::slice::from_ref(&contract));
        let ttl_before = ttl.capture(&env, std::slice::from_ref(&contract));

        client.bump(&symbol_short!("k"), &50_000);
        assert_eq!(
            plain_before.root(),
            plain.capture(&env, std::slice::from_ref(&contract)).root()
        );
        let ttl_after = ttl.capture(&env, &[contract]);
        let diff = diff_roots(&ttl_before, &ttl_after);
        assert_eq!(diff.changes().len(), 1);
        assert_eq!(diff.changes()[0].kind, StateChangeKind::TtlChanged);
    }

    #[test]
    fn excluded_keys_and_tiers_stay_out_of_the_root() {
        let env = Env::default();
        let hasher = LedgerStateHasher::new();
        let mut noisy = sample();
        noisy.push(entry(id(1), StorageTier::Persistent, "updated", 1));
        let mut noisier = sample();
        noisier.push(entry(id(1), StorageTier::Persistent, "updated", 2));
        assert_ne!(
            hasher.hash_entries(noisy.clone()).root(),
            hasher.hash_entries(noisier.clone()).root()
        );

        let quiet = LedgerStateHasher::with_options(
            HashOptions::new().exclude_key(&env, &symbol_short!("updated")),
        );
        assert_eq!(
            quiet.hash_entries(noisy).root(),
            quiet.hash_entries(noisier).root()
        );
        assert_eq!(
            quiet.hash_entries(sample()).root(),
            hasher.hash_entries(sample()).root()
        );

        let mut more_temp = sample();
        more_temp.push(entry(id(2), StorageTier::Temporary, "session", 4));
        let no_temp = LedgerStateHasher::with_options(
            HashOptions::new().exclude_tier(StorageTier::Temporary),
        );
        assert_eq!(
            no_temp.hash_entries(sample()).root(),
            no_temp.hash_entries(more_temp).root()
        );
        assert_eq!(no_temp.hash_entries(sample()).len(), 4);
    }

    #[test]
    fn different_options_are_flagged() {
        let a = LedgerStateHasher::new().hash_entries(sample());
        let b = LedgerStateHasher::with_options(HashOptions::new().include_ttl(true))
            .hash_entries(sample());
        let diff = diff_roots(&a, &b);
        assert!(diff.options_differ);
        assert!(!diff.is_equal());
        assert!(diff.changes().is_empty());
        assert!(diff.to_markdown().contains("different options"));
    }

    #[test]
    fn empty_state_hashes_to_the_empty_digest() {
        let empty = LedgerStateHasher::new().hash_entries(Vec::new());
        assert!(empty.is_empty());
        assert_eq!(empty.root(), sha256(b""));

        let env = Env::default();
        let contract = env.register(Ledger, ());
        let captured = LedgerStateHasher::new().capture(&env, &[contract]);
        assert!(captured.is_empty());
        assert_eq!(captured.root(), sha256(b""));
    }

    #[test]
    fn odd_and_even_leaf_counts_give_distinct_roots() {
        let hasher = LedgerStateHasher::new();
        let mut seen = BTreeSet::new();
        let mut entries = Vec::new();
        for n in 0..9u64 {
            entries.push(entry(id(1), StorageTier::Persistent, &format!("k{n}"), n));
            assert!(seen.insert(hasher.hash_entries(entries.clone()).root()));
        }
    }

    #[test]
    fn non_contract_addresses_add_nothing() {
        use soroban_sdk::testutils::Address as _;
        let env = Env::default();
        let account = Address::generate(&env);
        assert!(LedgerStateHasher::new()
            .capture(&env, &[account])
            .is_empty());
    }
}
