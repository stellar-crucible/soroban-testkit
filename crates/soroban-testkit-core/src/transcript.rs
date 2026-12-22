//! Record a sequence of contract calls and replay it against another build.
//!
//! [`TranscriptRecorder`] makes the calls and writes down, for each one, the
//! inputs, the ledger it ran at, who authorized it, what came back, what it
//! cost, and a hash of the contracts' storage afterwards. The resulting
//! [`InvocationTranscript`] is versioned JSON. [`TranscriptReplayVerifier`]
//! repeats the calls in a fresh environment and reports the first step that
//! behaves differently.
//!
//! Contracts are named by label. Wherever a labelled contract's address appears
//! in an argument, a result or storage, the transcript holds an address derived
//! from the label instead, so a replay may deploy the contracts at different
//! addresses. Every other address is recorded as it is, and must exist in the
//! replay environment if a call depends on it.
//!
//! The transcript does not carry the environment's setup. Register the same
//! contracts and apply the same auth mocking before replaying; the state hash
//! taken before the first step catches a setup that left different storage.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use serde::{Deserialize, Serialize};
use soroban_sdk::testutils::{AuthorizedFunction, AuthorizedInvocation, Ledger as _};
use soroban_sdk::xdr::{
    ContractId, Hash, Limits, ReadXdr, ScAddress, ScError, ScMap, ScMapEntry, ScVal, ScVec,
    WriteXdr,
};
use soroban_sdk::{Address, Env, Error, Symbol, TryFromVal, Val, Vec as SorobanVec};

use crate::budget::BudgetSnapshot;
use crate::state_hasher::{sha256, HashOptions, LedgerStateHasher, StateEntry};
use crate::storage::{contract_hash_of, render};

const TRANSCRIPT_VERSION: u32 = 1;

/// Nesting allowed while decoding values from a transcript file.
const MAX_XDR_DEPTH: u32 = 500;

/// Why a transcript could not be recorded, read or replayed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TranscriptError {
    /// A step names a contract no address was given for.
    UnknownContract(String),
    /// The address given for this label is not a contract.
    NotAContract(String),
    /// A value could not be converted to or from XDR.
    Value(String),
    Json(String),
    UnsupportedVersion {
        found: u32,
    },
}

impl std::fmt::Display for TranscriptError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TranscriptError::UnknownContract(label) => {
                write!(f, "no contract is bound to the label `{label}`")
            }
            TranscriptError::NotAContract(label) => {
                write!(f, "the address bound to `{label}` is not a contract")
            }
            TranscriptError::Value(reason) => write!(f, "cannot convert a value: {reason}"),
            TranscriptError::Json(reason) => write!(f, "transcript is not valid: {reason}"),
            TranscriptError::UnsupportedVersion { found } => write!(
                f,
                "transcript version {found} is not supported (expected {TRANSCRIPT_VERSION})"
            ),
        }
    }
}

impl std::error::Error for TranscriptError {}

/// What a call came back with.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum StepOutcome {
    /// The returned value, as hex XDR.
    Returned { value: String },
    /// The contract failed with one of its own error codes.
    ContractError { code: u32 },
    /// The host stopped the call, e.g. a trap or a missing authorization.
    HostError { error: String },
}

impl std::fmt::Display for StepOutcome {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StepOutcome::Returned { value } => match decode(value) {
                Ok(decoded) => write!(f, "returned {}", render(&decoded)),
                Err(_) => write!(f, "returned 0x{value}"),
            },
            StepOutcome::ContractError { code } => write!(f, "contract error #{code}"),
            StepOutcome::HostError { error } => write!(f, "host error {error}"),
        }
    }
}

/// One authorization a step consumed, flattened out of its invocation tree.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordedAuth {
    /// The authorizing address, as hex XDR.
    pub address: String,
    /// `0` for the root invocation the address signed for.
    pub depth: u32,
    /// The authorized contract, as hex XDR; empty for a contract creation.
    pub contract: String,
    pub function: String,
    /// The authorized arguments, as hex XDR.
    pub args: Vec<String>,
}

/// One recorded call.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranscriptStep {
    pub index: usize,
    /// Label of the contract called.
    pub contract: String,
    pub method: String,
    /// Arguments as hex XDR `ScVal`s.
    pub args: Vec<String>,
    pub ledger_sequence: u32,
    pub ledger_timestamp: u64,
    pub auth: Vec<RecordedAuth>,
    pub outcome: StepOutcome,
    /// What this call alone consumed.
    pub budget: BudgetSnapshot,
    /// Root over the labelled contracts' storage after the call.
    pub state_hash: String,
}

/// An ordered recording of contract calls.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InvocationTranscript {
    version: u32,
    pub name: String,
    /// Every labelled contract. All of them are covered by the state hashes.
    pub contracts: BTreeSet<String>,
    /// State root before the first step.
    pub initial_state_hash: String,
    pub steps: Vec<TranscriptStep>,
}

impl InvocationTranscript {
    pub fn to_json_string(&self) -> Result<String, TranscriptError> {
        serde_json::to_string_pretty(self).map_err(|error| TranscriptError::Json(error.to_string()))
    }

    pub fn from_json_str(text: &str) -> Result<Self, TranscriptError> {
        let transcript: Self =
            serde_json::from_str(text).map_err(|error| TranscriptError::Json(error.to_string()))?;
        if transcript.version != TRANSCRIPT_VERSION {
            return Err(TranscriptError::UnsupportedVersion {
                found: transcript.version,
            });
        }
        Ok(transcript)
    }
}

/// Makes calls and records them.
pub struct TranscriptRecorder {
    session: Session,
    transcript: InvocationTranscript,
}

impl TranscriptRecorder {
    /// Start recording against `contracts`, given as `(label, address)`.
    pub fn new<'a>(
        env: &Env,
        name: impl Into<String>,
        contracts: impl IntoIterator<Item = (&'a str, &'a Address)>,
    ) -> Result<Self, TranscriptError> {
        let bindings = contracts
            .into_iter()
            .map(|(label, address)| (label.to_string(), address.clone()))
            .collect();
        let session = Session::new(env, bindings)?;
        let transcript = InvocationTranscript {
            version: TRANSCRIPT_VERSION,
            name: name.into(),
            contracts: session.bindings.keys().cloned().collect(),
            initial_state_hash: session.state_hash()?,
            steps: Vec::new(),
        };
        Ok(Self {
            session,
            transcript,
        })
    }

    /// Call `method` at the environment's current ledger and record the step.
    ///
    /// A failing call is recorded like any other and returned as an outcome
    /// rather than a panic.
    pub fn invoke(
        &mut self,
        contract: &str,
        method: &str,
        args: SorobanVec<Val>,
    ) -> Result<StepOutcome, TranscriptError> {
        let env = &self.session.env;
        let recorded_args = args
            .iter()
            .map(|arg| Ok(encode(&self.session.canonical(&to_scval(env, &arg)?)?)))
            .collect::<Result<Vec<_>, TranscriptError>>()?;
        let ledger = env.ledger().get();
        let observed = self.session.call(contract, method, args)?;
        let outcome = observed.outcome.clone();
        self.transcript.steps.push(TranscriptStep {
            index: self.transcript.steps.len(),
            contract: contract.to_string(),
            method: method.to_string(),
            args: recorded_args,
            ledger_sequence: ledger.sequence_number,
            ledger_timestamp: ledger.timestamp,
            auth: observed.auth,
            outcome: observed.outcome,
            budget: observed.budget,
            state_hash: observed.state_hash,
        });
        Ok(outcome)
    }

    pub fn transcript(&self) -> &InvocationTranscript {
        &self.transcript
    }

    pub fn finish(self) -> InvocationTranscript {
        self.transcript
    }
}

/// Which part of a step differed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mismatch {
    Outcome,
    StateHash,
    Auth,
    /// The cost moved past the configured tolerance.
    Budget,
}

impl Mismatch {
    pub fn as_str(&self) -> &'static str {
        match self {
            Mismatch::Outcome => "outcome",
            Mismatch::StateHash => "state hash",
            Mismatch::Auth => "authorization",
            Mismatch::Budget => "budget",
        }
    }
}

/// Recorded and observed cost of one step.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BudgetDrift {
    pub step: usize,
    pub expected: BudgetSnapshot,
    pub observed: BudgetSnapshot,
}

impl BudgetDrift {
    /// Observed minus recorded instructions.
    pub fn cpu_delta(&self) -> i64 {
        signed_delta(self.expected.cpu_insns, self.observed.cpu_insns)
    }

    /// Observed minus recorded bytes.
    pub fn mem_delta(&self) -> i64 {
        signed_delta(self.expected.mem_bytes, self.observed.mem_bytes)
    }

    /// Whether either metric moved, in either direction, by more than
    /// `percent` of the recorded value.
    pub fn exceeds(&self, percent: u64) -> bool {
        let moved = |expected: u64, observed: u64| {
            u128::from(expected.abs_diff(observed)) * 100
                > u128::from(expected) * u128::from(percent)
        };
        moved(self.expected.cpu_insns, self.observed.cpu_insns)
            || moved(self.expected.mem_bytes, self.observed.mem_bytes)
    }
}

/// The first step that behaved differently.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepDivergence {
    /// Index of the step in the transcript.
    pub step: usize,
    pub contract: String,
    pub method: String,
    /// Everything that differed at this step; never empty.
    pub mismatches: Vec<Mismatch>,
    pub expected_outcome: StepOutcome,
    pub observed_outcome: StepOutcome,
    pub expected_state_hash: String,
    pub observed_state_hash: String,
    pub expected_auth: Vec<RecordedAuth>,
    pub observed_auth: Vec<RecordedAuth>,
    pub budget: BudgetDrift,
}

/// The result of a replay.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplayReport {
    pub transcript: String,
    pub total_steps: usize,
    /// Steps that ran, the diverging one included.
    pub steps_replayed: usize,
    /// Whether storage already matched before the first step. When it did not,
    /// nothing was replayed.
    pub initial_state_matches: bool,
    pub divergence: Option<StepDivergence>,
    /// Cost of every replayed step against the recording.
    pub budget: Vec<BudgetDrift>,
}

impl ReplayReport {
    pub fn matches(&self) -> bool {
        self.initial_state_matches && self.divergence.is_none()
    }

    pub fn to_json_string(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }

    /// A one-line verdict, then the details of the diverging step.
    pub fn render(&self) -> String {
        if !self.initial_state_matches {
            return format!(
                "transcript `{}`: contract storage differs before step 0; \
                 check that the replay performs the same setup\n",
                self.transcript
            );
        }
        let Some(divergence) = &self.divergence else {
            return format!(
                "transcript `{}`: all {} steps match\n",
                self.transcript, self.total_steps
            );
        };
        let kinds: Vec<&str> = divergence.mismatches.iter().map(Mismatch::as_str).collect();
        let mut out = format!(
            "transcript `{}`: diverged at step {} of {} ({}.{}): {}\n",
            self.transcript,
            divergence.step,
            self.total_steps,
            divergence.contract,
            divergence.method,
            kinds.join(", ")
        );
        let _ = writeln!(out, "  expected outcome: {}", divergence.expected_outcome);
        let _ = writeln!(out, "  observed outcome: {}", divergence.observed_outcome);
        let _ = writeln!(
            out,
            "  expected state:   {}",
            divergence.expected_state_hash
        );
        let _ = writeln!(
            out,
            "  observed state:   {}",
            divergence.observed_state_hash
        );
        if divergence.mismatches.contains(&Mismatch::Auth) {
            for (side, auth) in [
                ("expected auth:   ", &divergence.expected_auth),
                ("observed auth:   ", &divergence.observed_auth),
            ] {
                let calls: Vec<&str> = auth.iter().map(|entry| entry.function.as_str()).collect();
                let _ = writeln!(out, "  {side} {} [{}]", auth.len(), calls.join(", "));
            }
        }
        let _ = writeln!(
            out,
            "  budget drift:     cpu {:+}, mem {:+}",
            divergence.budget.cpu_delta(),
            divergence.budget.mem_delta()
        );
        out
    }

    /// Fail the test with [`ReplayReport::render`] when the replay diverged.
    #[track_caller]
    pub fn assert_matches(&self) {
        assert!(self.matches(), "{}", self.render());
    }
}

/// Replays transcripts in a prepared environment.
///
/// Budget drift is always reported, but only counts as a divergence when a
/// tolerance is set: a rebuilt contract is expected to cost something different.
pub struct TranscriptReplayVerifier {
    env: Env,
    bindings: BTreeMap<String, Address>,
    budget_tolerance_percent: Option<u64>,
}

impl TranscriptReplayVerifier {
    pub fn new(env: &Env) -> Self {
        Self {
            env: env.clone(),
            bindings: BTreeMap::new(),
            budget_tolerance_percent: None,
        }
    }

    /// Replay the calls recorded for `label` against `address`.
    pub fn bind(mut self, label: impl Into<String>, address: &Address) -> Self {
        self.bindings.insert(label.into(), address.clone());
        self
    }

    /// Treat a CPU or memory change beyond `percent` of the recording, up or
    /// down, as a divergence.
    pub fn with_budget_tolerance(mut self, percent: u64) -> Self {
        self.budget_tolerance_percent = Some(percent);
        self
    }

    /// Run the transcript, stopping at the first step that differs.
    ///
    /// This sets the environment's ledger sequence and timestamp and leaves the
    /// calls' effects behind, so replay each transcript in its own `Env`.
    pub fn verify(
        &self,
        transcript: &InvocationTranscript,
    ) -> Result<ReplayReport, TranscriptError> {
        // Hash exactly the contracts the recording did.
        let mut bindings = BTreeMap::new();
        for label in &transcript.contracts {
            let address = self
                .bindings
                .get(label)
                .ok_or_else(|| TranscriptError::UnknownContract(label.clone()))?;
            bindings.insert(label.clone(), address.clone());
        }
        let session = Session::new(&self.env, bindings)?;
        let mut report = ReplayReport {
            transcript: transcript.name.clone(),
            total_steps: transcript.steps.len(),
            steps_replayed: 0,
            initial_state_matches: session.state_hash()? == transcript.initial_state_hash,
            divergence: None,
            budget: Vec::new(),
        };
        if !report.initial_state_matches {
            return Ok(report);
        }

        for (index, step) in transcript.steps.iter().enumerate() {
            self.env.ledger().with_mut(|ledger| {
                ledger.sequence_number = step.ledger_sequence;
                ledger.timestamp = step.ledger_timestamp;
            });
            let mut args = SorobanVec::new(&self.env);
            for arg in &step.args {
                let value = session.localized(&decode(arg)?)?;
                args.push_back(
                    Val::try_from_val(&self.env, &value)
                        .map_err(|error| TranscriptError::Value(format!("{error:?}")))?,
                );
            }
            let observed = session.call(&step.contract, &step.method, args)?;
            let drift = BudgetDrift {
                step: index,
                expected: step.budget,
                observed: observed.budget,
            };
            report.steps_replayed += 1;
            report.budget.push(drift);

            let checks = [
                (Mismatch::Outcome, observed.outcome != step.outcome),
                (Mismatch::StateHash, observed.state_hash != step.state_hash),
                (Mismatch::Auth, observed.auth != step.auth),
                (
                    Mismatch::Budget,
                    self.budget_tolerance_percent
                        .is_some_and(|percent| drift.exceeds(percent)),
                ),
            ];
            let mismatches: Vec<Mismatch> = checks
                .into_iter()
                .filter_map(|(kind, differs)| differs.then_some(kind))
                .collect();
            if !mismatches.is_empty() {
                report.divergence = Some(StepDivergence {
                    step: index,
                    contract: step.contract.clone(),
                    method: step.method.clone(),
                    mismatches,
                    expected_outcome: step.outcome.clone(),
                    observed_outcome: observed.outcome,
                    expected_state_hash: step.state_hash.clone(),
                    observed_state_hash: observed.state_hash,
                    expected_auth: step.auth.clone(),
                    observed_auth: observed.auth,
                    budget: drift,
                });
                break;
            }
        }
        Ok(report)
    }
}

/// What one call did, in canonical form.
struct Observation {
    outcome: StepOutcome,
    auth: Vec<RecordedAuth>,
    budget: BudgetSnapshot,
    state_hash: String,
}

/// An environment plus the mapping between its addresses and the labels' own.
struct Session {
    env: Env,
    bindings: BTreeMap<String, Address>,
    to_canonical: BTreeMap<ScAddress, ScAddress>,
    to_local: BTreeMap<ScAddress, ScAddress>,
}

impl Session {
    fn new(env: &Env, bindings: BTreeMap<String, Address>) -> Result<Self, TranscriptError> {
        let mut to_canonical = BTreeMap::new();
        let mut to_local = BTreeMap::new();
        for (label, address) in &bindings {
            let local = contract_hash_of(env, address)
                .map(|hash| ScAddress::Contract(ContractId(Hash(hash))))
                .ok_or_else(|| TranscriptError::NotAContract(label.clone()))?;
            let hash = sha256(format!("soroban-testkit transcript contract:{label}").as_bytes());
            let canonical = ScAddress::Contract(ContractId(Hash(hash)));
            to_canonical.insert(local.clone(), canonical.clone());
            to_local.insert(canonical, local);
        }
        Ok(Self {
            env: env.clone(),
            bindings,
            to_canonical,
            to_local,
        })
    }

    fn canonical(&self, value: &ScVal) -> Result<ScVal, TranscriptError> {
        substitute(value, &self.to_canonical)
    }

    fn localized(&self, value: &ScVal) -> Result<ScVal, TranscriptError> {
        substitute(value, &self.to_local)
    }

    fn call(
        &self,
        contract: &str,
        method: &str,
        args: SorobanVec<Val>,
    ) -> Result<Observation, TranscriptError> {
        let address = self
            .bindings
            .get(contract)
            .ok_or_else(|| TranscriptError::UnknownContract(contract.to_string()))?;
        let method = Symbol::new(&self.env, method);
        let result = self
            .env
            .try_invoke_contract::<Val, Error>(address, &method, args);
        // Read the meter before anything else touches the host.
        let budget = BudgetSnapshot::capture(&self.env.cost_estimate().budget());
        let auth = self.recorded_auth()?;

        let outcome = match result {
            Ok(Ok(value)) => StepOutcome::Returned {
                value: encode(&self.canonical(&to_scval(&self.env, &value)?)?),
            },
            Ok(Err(error)) => return Err(TranscriptError::Value(format!("{error:?}"))),
            Err(Ok(error)) => match to_scval(&self.env, &error.to_val())? {
                ScVal::Error(ScError::Contract(code)) => StepOutcome::ContractError { code },
                ScVal::Error(error) => StepOutcome::HostError {
                    error: format!("{error:?}"),
                },
                other => StepOutcome::HostError {
                    error: render(&other),
                },
            },
            Err(Err(error)) => StepOutcome::HostError {
                error: format!("{error:?}"),
            },
        };
        Ok(Observation {
            outcome,
            auth,
            budget,
            state_hash: self.state_hash()?,
        })
    }

    fn recorded_auth(&self) -> Result<Vec<RecordedAuth>, TranscriptError> {
        let mut recorded = Vec::new();
        for (address, root) in self.env.auths() {
            let address = encode(&self.canonical(&to_scval(&self.env, &address.to_val())?)?);
            self.flatten_auth(&address, 0, &root, &mut recorded)?;
        }
        Ok(recorded)
    }

    fn flatten_auth(
        &self,
        address: &str,
        depth: u32,
        invocation: &AuthorizedInvocation,
        out: &mut Vec<RecordedAuth>,
    ) -> Result<(), TranscriptError> {
        let (contract, function, args) = match &invocation.function {
            AuthorizedFunction::Contract((contract, function, args)) => (
                encode(&self.canonical(&to_scval(&self.env, &contract.to_val())?)?),
                function.to_string(),
                args.iter()
                    .map(|arg| Ok(encode(&self.canonical(&to_scval(&self.env, &arg)?)?)))
                    .collect::<Result<Vec<_>, TranscriptError>>()?,
            ),
            _ => (String::new(), "create_contract".to_string(), Vec::new()),
        };
        out.push(RecordedAuth {
            address: address.to_string(),
            depth,
            contract,
            function,
            args,
        });
        for child in &invocation.sub_invocations {
            self.flatten_auth(address, depth + 1, child, out)?;
        }
        Ok(())
    }

    /// Root over the bound contracts' storage, with their addresses replaced.
    fn state_hash(&self) -> Result<String, TranscriptError> {
        // Position in label order identifies each contract, not its address.
        let hasher = LedgerStateHasher::with_options(HashOptions::new().positional_contracts(true));
        let addresses: Vec<Address> = self.bindings.values().cloned().collect();
        let mut entries = Vec::new();
        for entry in hasher.capture(&self.env, &addresses).entries() {
            let key = from_xdr(&entry.key)?;
            // The host's own replay protection, not contract state.
            if matches!(key, ScVal::LedgerKeyNonce(_)) {
                continue;
            }
            entries.push(StateEntry::new(
                entry.contract,
                entry.tier,
                &self.canonical(&key)?,
                &self.canonical(&from_xdr(&entry.value)?)?,
                entry.live_until,
            ));
        }
        Ok(hasher.hash_entries(entries).root_hex())
    }
}

/// Replace addresses throughout a value. Maps are sorted by key, so replacing
/// a key means sorting again.
fn substitute(
    value: &ScVal,
    addresses: &BTreeMap<ScAddress, ScAddress>,
) -> Result<ScVal, TranscriptError> {
    let invalid = |error: soroban_sdk::xdr::Error| TranscriptError::Value(error.to_string());
    Ok(match value {
        ScVal::Address(address) => {
            ScVal::Address(addresses.get(address).unwrap_or(address).clone())
        }
        ScVal::Vec(Some(items)) => {
            let items = items
                .iter()
                .map(|item| substitute(item, addresses))
                .collect::<Result<Vec<_>, _>>()?;
            ScVal::Vec(Some(ScVec(items.try_into().map_err(invalid)?)))
        }
        ScVal::Map(Some(map)) => {
            let entries = map
                .iter()
                .map(|entry| {
                    Ok(ScMapEntry {
                        key: substitute(&entry.key, addresses)?,
                        val: substitute(&entry.val, addresses)?,
                    })
                })
                .collect::<Result<Vec<_>, TranscriptError>>()?;
            ScVal::Map(Some(ScMap::sorted_from(entries).map_err(invalid)?))
        }
        other => other.clone(),
    })
}

fn to_scval(env: &Env, value: &Val) -> Result<ScVal, TranscriptError> {
    ScVal::try_from_val(env, value).map_err(|error| TranscriptError::Value(format!("{error:?}")))
}

fn signed_delta(expected: u64, observed: u64) -> i64 {
    let delta = i128::from(observed) - i128::from(expected);
    delta.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64
}

fn encode(value: &ScVal) -> String {
    let bytes = value.to_xdr(Limits::none()).unwrap_or_default();
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn decode(text: &str) -> Result<ScVal, TranscriptError> {
    let invalid = || TranscriptError::Value(format!("`{text}` is not hex"));
    let digits = text
        .chars()
        .map(|digit| digit.to_digit(16).map(|digit| digit as u8))
        .collect::<Option<Vec<u8>>>()
        .filter(|digits| digits.len() % 2 == 0)
        .ok_or_else(invalid)?;
    let bytes: Vec<u8> = digits
        .chunks(2)
        .map(|pair| pair[0] << 4 | pair[1])
        .collect();
    from_xdr(&bytes)
}

fn from_xdr(bytes: &[u8]) -> Result<ScVal, TranscriptError> {
    let limits = Limits {
        depth: MAX_XDR_DEPTH,
        len: bytes.len(),
    };
    ScVal::from_xdr(bytes, limits).map_err(|error| TranscriptError::Value(error.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use soroban_sdk::testutils::Address as _;
    use soroban_sdk::{
        contract, contracterror, contractimpl, panic_with_error, symbol_short, vec, IntoVal, Map,
    };

    #[contracterror]
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    #[repr(u32)]
    pub enum BankError {
        Overdrawn = 3,
    }

    /// The contract, with one switch per way a build can go wrong.
    fn withdraw(env: &Env, who: &Address, amount: u32, fee: u32) -> u32 {
        let balance: u32 = env.storage().persistent().get(who).unwrap_or(0);
        if amount > balance {
            panic_with_error!(env, BankError::Overdrawn);
        }
        env.storage()
            .persistent()
            .set(who, &(balance - amount - fee));
        balance - amount
    }

    fn deposit(env: &Env, who: &Address, amount: u32) -> u32 {
        let balance: u32 = env.storage().persistent().get(who).unwrap_or(0) + amount;
        env.storage().persistent().set(who, &balance);
        // An address-keyed map and a timestamp, so both reach the state hash.
        let me = env.current_contract_address();
        let seen = Map::from_array(env, [(me, env.ledger().timestamp()), (who.clone(), 1u64)]);
        env.storage().instance().set(&symbol_short!("seen"), &seen);
        balance
    }

    mod good {
        use super::*;
        #[contract]
        pub struct Bank;
        #[contractimpl]
        impl Bank {
            pub fn deposit(env: Env, who: Address, amount: u32) -> u32 {
                who.require_auth();
                super::deposit(&env, &who, amount)
            }
            pub fn withdraw(env: Env, who: Address, amount: u32) -> u32 {
                who.require_auth();
                super::withdraw(&env, &who, amount, 0)
            }
            pub fn whoami(env: Env, _peer: Address) -> Address {
                env.current_contract_address()
            }
        }
    }

    /// Returns the right balance but stores one less.
    mod leaky {
        use super::*;
        #[contract]
        pub struct Bank;
        #[contractimpl]
        impl Bank {
            pub fn deposit(env: Env, who: Address, amount: u32) -> u32 {
                who.require_auth();
                super::deposit(&env, &who, amount)
            }
            pub fn withdraw(env: Env, who: Address, amount: u32) -> u32 {
                who.require_auth();
                super::withdraw(&env, &who, amount, 1)
            }
        }
    }

    /// Forgets to check who is withdrawing, and pays out nothing.
    mod open {
        use super::*;
        #[contract]
        pub struct Bank;
        #[contractimpl]
        impl Bank {
            pub fn deposit(env: Env, who: Address, amount: u32) -> u32 {
                who.require_auth();
                super::deposit(&env, &who, amount)
            }
            pub fn withdraw(env: Env, who: Address, amount: u32) -> u32 {
                super::withdraw(&env, &who, amount, 0)
            }
        }
    }

    fn fresh() -> Env {
        let env = Env::default();
        env.mock_all_auths();
        env
    }

    fn record() -> InvocationTranscript {
        let env = fresh();
        let user = Address::generate(&env);
        let bank = env.register(good::Bank, ());
        let mut recorder = TranscriptRecorder::new(&env, "bank", [("bank", &bank)]).unwrap();
        for (at, method, amount) in [
            (10, "deposit", 100u32),
            (25, "withdraw", 30),
            (90, "withdraw", 500),
            (91, "deposit", 5),
        ] {
            env.ledger().with_mut(|ledger| {
                ledger.sequence_number = at;
                ledger.timestamp = u64::from(at) * 5;
            });
            let args = vec![&env, user.to_val(), amount.into_val(&env)];
            recorder.invoke("bank", method, args).unwrap();
        }
        recorder.finish()
    }

    /// A replay environment whose bank lives at a different address.
    fn elsewhere() -> Env {
        let env = fresh();
        for _ in 0..3 {
            Address::generate(&env);
        }
        env
    }

    #[test]
    fn steps_record_inputs_ledger_auth_and_outcome() {
        let transcript = record();
        assert_eq!(transcript.steps.len(), 4);
        let step = &transcript.steps[1];
        assert_eq!((step.index, step.method.as_str()), (1, "withdraw"));
        assert_eq!((step.ledger_sequence, step.ledger_timestamp), (25, 125));
        assert_eq!(step.auth.len(), 1);
        assert_eq!(step.auth[0].function, "withdraw");
        assert_eq!(step.args.len(), 2);
        assert_eq!(step.outcome.to_string(), "returned 70");
        assert!(step.budget.cpu_insns > 0);
        assert_eq!(
            transcript.steps[2].outcome,
            StepOutcome::ContractError { code: 3 }
        );
        // A failed call rolls back; a successful one moves the hash.
        assert_eq!(transcript.steps[2].state_hash, step.state_hash);
        assert_ne!(transcript.steps[3].state_hash, step.state_hash);
    }

    #[test]
    fn json_round_trip_keeps_everything() {
        let transcript = record();
        let json = transcript.to_json_string().unwrap();
        let back = InvocationTranscript::from_json_str(&json).unwrap();
        assert_eq!(back, transcript);
        assert_eq!(record(), transcript, "recording is deterministic");

        let newer = json.replacen("\"version\": 1", "\"version\": 2", 1);
        assert_eq!(
            InvocationTranscript::from_json_str(&newer),
            Err(TranscriptError::UnsupportedVersion { found: 2 })
        );
    }

    #[test]
    fn identical_logic_at_another_address_matches() {
        let transcript = record();
        let env = elsewhere();
        let bank = env.register(good::Bank, ());
        let report = TranscriptReplayVerifier::new(&env)
            .bind("bank", &bank)
            .verify(&transcript)
            .unwrap();
        report.assert_matches();
        assert_eq!((report.steps_replayed, report.budget.len()), (4, 4));
    }

    #[test]
    fn a_silent_state_change_is_pinned_to_its_step() {
        let transcript = record();
        let env = elsewhere();
        let bank = env.register(leaky::Bank, ());
        let report = TranscriptReplayVerifier::new(&env)
            .bind("bank", &bank)
            .verify(&transcript)
            .unwrap();
        let divergence = report.divergence.as_ref().unwrap();
        assert_eq!(divergence.step, 1);
        assert_eq!(divergence.mismatches, [Mismatch::StateHash]);
        assert_eq!(divergence.expected_outcome, divergence.observed_outcome);
        assert_eq!(report.steps_replayed, 2);
        assert!(report
            .render()
            .contains("diverged at step 1 of 4 (bank.withdraw)"));
        assert!(report.render().contains("budget drift"));
        assert!(std::panic::catch_unwind(|| report.assert_matches()).is_err());
    }

    #[test]
    fn missing_authorization_is_a_divergence() {
        let transcript = record();
        let env = elsewhere();
        let bank = env.register(open::Bank, ());
        let report = TranscriptReplayVerifier::new(&env)
            .bind("bank", &bank)
            .verify(&transcript)
            .unwrap();
        let divergence = report.divergence.unwrap();
        assert_eq!(divergence.step, 1);
        assert_eq!(divergence.mismatches, [Mismatch::Auth]);
        assert!(divergence.observed_auth.is_empty());
        assert_ne!(divergence.budget.cpu_delta(), 0);
    }

    #[test]
    fn changed_outcomes_report_both_sides() {
        let mut transcript = record();
        transcript.steps[2].outcome = StepOutcome::ContractError { code: 9 };
        let env = elsewhere();
        let bank = env.register(good::Bank, ());
        let report = TranscriptReplayVerifier::new(&env)
            .bind("bank", &bank)
            .verify(&transcript)
            .unwrap();
        let text = report.render();
        assert_eq!(report.divergence.unwrap().step, 2);
        assert!(text.contains("expected outcome: contract error #9"));
        assert!(text.contains("observed outcome: contract error #3"));
    }

    #[test]
    fn budget_drift_diverges_only_under_a_tolerance() {
        let mut transcript = record();
        transcript.steps[3].budget.cpu_insns /= 2;
        for (tolerance, diverges) in [(None, false), (Some(10), true)] {
            let env = elsewhere();
            let bank = env.register(good::Bank, ());
            let mut verifier = TranscriptReplayVerifier::new(&env).bind("bank", &bank);
            if let Some(percent) = tolerance {
                verifier = verifier.with_budget_tolerance(percent);
            }
            let report = verifier.verify(&transcript).unwrap();
            assert_eq!(!report.matches(), diverges);
            assert!(report.budget[3].cpu_delta() > 0);
            if let Some(divergence) = report.divergence {
                assert_eq!(divergence.step, 3);
                assert_eq!(divergence.mismatches, [Mismatch::Budget]);
            }
        }
    }

    #[test]
    fn different_setup_is_reported_before_any_step() {
        let transcript = record();
        let env = elsewhere();
        let bank = env.register(good::Bank, ());
        good::BankClient::new(&env, &bank).deposit(&Address::generate(&env), &1);
        let report = TranscriptReplayVerifier::new(&env)
            .bind("bank", &bank)
            .verify(&transcript)
            .unwrap();
        assert!(!report.matches());
        assert_eq!(report.steps_replayed, 0);
        assert!(report.render().contains("before step 0"));
    }

    #[test]
    fn labelled_addresses_are_replaced_in_arguments_and_results() {
        let env = fresh();
        let bank = env.register(good::Bank, ());
        let mut recorder = TranscriptRecorder::new(&env, "ids", [("bank", &bank)]).unwrap();
        recorder
            .invoke("bank", "whoami", vec![&env, bank.to_val()])
            .unwrap();
        let transcript = recorder.finish();
        let local = encode(&to_scval(&env, &bank.to_val()).unwrap());
        assert!(!transcript.to_json_string().unwrap().contains(&local));

        let env = elsewhere();
        env.register(leaky::Bank, ());
        let moved = env.register(good::Bank, ());
        assert_ne!(encode(&to_scval(&env, &moved.to_val()).unwrap()), local);
        TranscriptReplayVerifier::new(&env)
            .bind("bank", &moved)
            .verify(&transcript)
            .unwrap()
            .assert_matches();
    }

    #[test]
    fn bad_bindings_and_values_are_typed_errors() {
        let transcript = record();
        let env = fresh();
        assert_eq!(
            TranscriptReplayVerifier::new(&env).verify(&transcript),
            Err(TranscriptError::UnknownContract("bank".to_string()))
        );
        for text in ["zz", "abc", "00000063", "é"] {
            assert!(matches!(decode(text), Err(TranscriptError::Value(_))));
        }
    }
}
