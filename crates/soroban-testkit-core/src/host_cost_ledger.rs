//! Where a contract call's CPU and memory went, by kind of host work.
//!
//! [`crate::budget::BudgetSnapshot`] says a call is expensive;
//! [`HostCostLedger`] says why. It reads the meter the host keeps for every
//! `ContractCostType` and groups the entries into [`HostCostCategory`]s, and
//! [`HostCostLedger::diff`] names the category that moved between two runs.
//!
//! Two properties of the host's meter shape what the numbers mean:
//!
//! - The host has no cost type for "storage". A storage access is metered as
//!   the key comparisons that search the storage map (`MemCmp`) and the host
//!   objects it touches (`VisitObject`), so those two make up
//!   [`HostCostCategory::Storage`]. Other work that compares or visits objects
//!   lands there too, and the bytes an access copies land in
//!   [`HostCostCategory::Memory`]. Ledger I/O fees are not CPU and are not here.
//! - A contract registered natively in a test runs without the VM, so its
//!   [`HostCostCategory::VmExecution`] omits Wasm parsing, instantiation and
//!   instruction execution. Register the compiled Wasm to see them.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use serde::{Deserialize, Serialize};
use soroban_env_host::budget::Budget;
use soroban_sdk::xdr::ContractCostType;
use soroban_sdk::Env;

/// Width of a full bar in [`HostCostLedger::render_ascii`].
const BAR_WIDTH: u64 = 40;

/// A kind of host work.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum HostCostCategory {
    /// Hashing, signatures, curve and field arithmetic, and the PRNG.
    Crypto,
    /// Key comparison and host object access; see the module documentation.
    Storage,
    /// Host function dispatch, Wasm execution, and 256-bit integer arithmetic.
    VmExecution,
    /// XDR encoding and decoding.
    Serialization,
    /// Host memory allocation and copying.
    Memory,
}

impl HostCostCategory {
    /// Every category, in report order.
    pub const ALL: [HostCostCategory; 5] = [
        HostCostCategory::Crypto,
        HostCostCategory::Storage,
        HostCostCategory::VmExecution,
        HostCostCategory::Serialization,
        HostCostCategory::Memory,
    ];

    pub fn as_str(&self) -> &'static str {
        match self {
            HostCostCategory::Crypto => "Crypto",
            HostCostCategory::Storage => "Storage",
            HostCostCategory::VmExecution => "VmExecution",
            HostCostCategory::Serialization => "Serialization",
            HostCostCategory::Memory => "Memory",
        }
    }

    /// The category a host cost type is reported under.
    pub fn of(cost_type: ContractCostType) -> Self {
        use ContractCostType as C;
        match cost_type {
            C::MemAlloc | C::MemCpy => HostCostCategory::Memory,
            C::MemCmp | C::VisitObject => HostCostCategory::Storage,
            C::ValSer | C::ValDeser => HostCostCategory::Serialization,
            C::WasmInsnExec
            | C::DispatchHostFunction
            | C::VmInstantiation
            | C::VmCachedInstantiation
            | C::InvokeVmFunction
            | C::Int256AddSub
            | C::Int256Mul
            | C::Int256Div
            | C::Int256Pow
            | C::Int256Shift
            | C::ParseWasmInstructions
            | C::ParseWasmFunctions
            | C::ParseWasmGlobals
            | C::ParseWasmTableEntries
            | C::ParseWasmTypes
            | C::ParseWasmDataSegments
            | C::ParseWasmElemSegments
            | C::ParseWasmImports
            | C::ParseWasmExports
            | C::ParseWasmDataSegmentBytes
            | C::InstantiateWasmInstructions
            | C::InstantiateWasmFunctions
            | C::InstantiateWasmGlobals
            | C::InstantiateWasmTableEntries
            | C::InstantiateWasmTypes
            | C::InstantiateWasmDataSegments
            | C::InstantiateWasmElemSegments
            | C::InstantiateWasmImports
            | C::InstantiateWasmExports
            | C::InstantiateWasmDataSegmentBytes => HostCostCategory::VmExecution,
            // Everything else the host meters is a hash, a signature, the PRNG,
            // or curve and field arithmetic.
            _ => HostCostCategory::Crypto,
        }
    }
}

impl std::fmt::Display for HostCostCategory {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.pad(self.as_str())
    }
}

/// What the host metered under one `ContractCostType`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostCostEntry {
    /// The `ContractCostType` name, e.g. `VerifyEd25519Sig`.
    pub cost_type: String,
    pub category: HostCostCategory,
    /// How many times the host charged this type.
    pub iterations: u64,
    pub cpu_insns: u64,
    pub mem_bytes: u64,
}

/// One category's total and its share of the whole ledger.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CategoryCost {
    pub category: HostCostCategory,
    pub cpu_insns: u64,
    pub mem_bytes: u64,
    /// Percentage of the ledger's CPU; `0` when the ledger is empty.
    pub cpu_share_percent: f64,
    /// Percentage of the ledger's memory; `0` when the ledger is empty.
    pub mem_share_percent: f64,
}

/// The host's per-cost-type meter, read at one moment.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HostCostLedger {
    entries: Vec<HostCostEntry>,
}

impl HostCostLedger {
    /// Read the meter of the most recent top-level contract invocation.
    ///
    /// The SDK resets the meter before every top-level call, so read it right
    /// after the call you mean to measure.
    pub fn capture(env: &Env) -> Self {
        Self::from_budget(&env.host().budget_cloned())
    }

    /// Run `invocation` and read the meter it leaves behind.
    pub fn measure<T>(env: &Env, invocation: impl FnOnce() -> T) -> (T, Self) {
        let value = invocation();
        (value, Self::capture(env))
    }

    /// Read a host budget directly. Cost types that were never charged are
    /// left out.
    pub fn from_budget(budget: &Budget) -> Self {
        let entries = ContractCostType::variants()
            .iter()
            .filter_map(|cost_type| {
                let tracker = budget.get_tracker(*cost_type).ok()?;
                let charged = tracker.iterations > 0 || tracker.cpu > 0 || tracker.mem > 0;
                charged.then(|| HostCostEntry {
                    cost_type: cost_type.name().to_string(),
                    category: HostCostCategory::of(*cost_type),
                    iterations: tracker.iterations,
                    cpu_insns: tracker.cpu,
                    mem_bytes: tracker.mem,
                })
            })
            .collect();
        Self { entries }
    }

    /// Every charged cost type, in the host's own order.
    pub fn entries(&self) -> &[HostCostEntry] {
        &self.entries
    }

    pub fn total_cpu_insns(&self) -> u64 {
        self.entries.iter().map(|entry| entry.cpu_insns).sum()
    }

    pub fn total_mem_bytes(&self) -> u64 {
        self.entries.iter().map(|entry| entry.mem_bytes).sum()
    }

    /// One category's total and share.
    pub fn category(&self, category: HostCostCategory) -> CategoryCost {
        let (cpu_insns, mem_bytes) = self
            .entries
            .iter()
            .filter(|entry| entry.category == category)
            .fold((0, 0), |(cpu, mem), entry| {
                (cpu + entry.cpu_insns, mem + entry.mem_bytes)
            });
        CategoryCost {
            category,
            cpu_insns,
            mem_bytes,
            cpu_share_percent: share(cpu_insns, self.total_cpu_insns()),
            mem_share_percent: share(mem_bytes, self.total_mem_bytes()),
        }
    }

    /// Every category in [`HostCostCategory::ALL`] order, including empty ones.
    pub fn categories(&self) -> Vec<CategoryCost> {
        HostCostCategory::ALL
            .iter()
            .map(|category| self.category(*category))
            .collect()
    }

    /// How this run differs from `baseline`: positive deltas cost more now.
    pub fn diff(&self, baseline: &HostCostLedger) -> HostCostDiff {
        let categories = HostCostCategory::ALL
            .iter()
            .map(|category| {
                let (was, now) = (baseline.category(*category), self.category(*category));
                CategoryDelta {
                    category: *category,
                    cpu: MetricDelta::new(was.cpu_insns, now.cpu_insns),
                    mem: MetricDelta::new(was.mem_bytes, now.mem_bytes),
                }
            })
            .collect();

        let mut costs: BTreeMap<&str, (HostCostCategory, [u64; 4])> = BTreeMap::new();
        for (entries, offset) in [(&baseline.entries, 0), (&self.entries, 1)] {
            for entry in entries {
                let (_, cost) = costs
                    .entry(&entry.cost_type)
                    .or_insert((entry.category, [0; 4]));
                cost[offset] = entry.cpu_insns;
                cost[offset + 2] = entry.mem_bytes;
            }
        }
        let cost_types = costs
            .into_iter()
            .map(|(name, (category, cost))| CostTypeDelta {
                cost_type: name.to_string(),
                category,
                cpu: MetricDelta::new(cost[0], cost[1]),
                mem: MetricDelta::new(cost[2], cost[3]),
            })
            .filter(|delta| delta.cpu.delta != 0 || delta.mem.delta != 0)
            .collect();

        HostCostDiff {
            categories,
            cost_types,
        }
    }

    /// A bar chart of CPU and memory share per category.
    pub fn render_ascii(&self) -> String {
        let categories = self.categories();
        let mut out = String::new();
        for (title, total, rows) in [
            (
                "cpu_insns",
                self.total_cpu_insns(),
                categories
                    .iter()
                    .map(|c| (c.category, c.cpu_insns, c.cpu_share_percent))
                    .collect::<Vec<_>>(),
            ),
            (
                "mem_bytes",
                self.total_mem_bytes(),
                categories
                    .iter()
                    .map(|c| (c.category, c.mem_bytes, c.mem_share_percent))
                    .collect(),
            ),
        ] {
            let _ = writeln!(out, "{title} (total {total})");
            for (category, cost, percent) in rows {
                let filled = bar_length(cost, total);
                let _ = writeln!(
                    out,
                    "  {category:<13} |{:<width$}| {percent:>6.2}% {cost}",
                    "#".repeat(filled),
                    width = BAR_WIDTH as usize,
                );
            }
        }
        out
    }

    /// Totals, categories with shares, and the raw cost types, as pretty JSON.
    pub fn to_json_string(&self) -> Result<String, serde_json::Error> {
        #[derive(Serialize)]
        struct Report<'a> {
            total_cpu_insns: u64,
            total_mem_bytes: u64,
            categories: Vec<CategoryCost>,
            cost_types: &'a [HostCostEntry],
        }
        serde_json::to_string_pretty(&Report {
            total_cpu_insns: self.total_cpu_insns(),
            total_mem_bytes: self.total_mem_bytes(),
            categories: self.categories(),
            cost_types: &self.entries,
        })
    }

    /// Read back what [`HostCostLedger::to_json_string`] wrote, so a stored run
    /// can serve as a baseline.
    pub fn from_json_str(text: &str) -> Result<Self, serde_json::Error> {
        #[derive(Deserialize)]
        struct Report {
            cost_types: Vec<HostCostEntry>,
        }
        let report: Report = serde_json::from_str(text)?;
        Ok(Self {
            entries: report.cost_types,
        })
    }
}

/// One metric before and after.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct MetricDelta {
    pub baseline: u64,
    pub current: u64,
    /// `current - baseline`.
    pub delta: i64,
    /// Signed change relative to the baseline; `None` when the baseline is zero
    /// and the current cost is not, where no percentage is meaningful.
    pub percent: Option<f64>,
}

impl MetricDelta {
    fn new(baseline: u64, current: u64) -> Self {
        let delta = i128::from(current) - i128::from(baseline);
        let percent = match (baseline, current) {
            (0, 0) => Some(0.0),
            (0, _) => None,
            _ => Some(delta as f64 * 100.0 / baseline as f64),
        };
        Self {
            baseline,
            current,
            delta: delta.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64,
            percent,
        }
    }

    /// Whether the cost grew by more than `tolerance_percent`. Growth from zero
    /// always counts.
    pub fn regressed(&self, tolerance_percent: f64) -> bool {
        self.delta > 0
            && self
                .percent
                .is_none_or(|percent| percent > tolerance_percent)
    }

    fn render(&self) -> String {
        match self.percent {
            Some(percent) => format!("{:+} ({percent:+.2}%)", self.delta),
            None => format!("{:+} (new)", self.delta),
        }
    }
}

/// How one category moved between two runs.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CategoryDelta {
    pub category: HostCostCategory,
    pub cpu: MetricDelta,
    pub mem: MetricDelta,
}

/// How one `ContractCostType` moved between two runs.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CostTypeDelta {
    pub cost_type: String,
    pub category: HostCostCategory,
    pub cpu: MetricDelta,
    pub mem: MetricDelta,
}

/// The difference between two [`HostCostLedger`]s.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HostCostDiff {
    /// Every category, unchanged ones included.
    pub categories: Vec<CategoryDelta>,
    /// Only the cost types that changed.
    pub cost_types: Vec<CostTypeDelta>,
}

impl HostCostDiff {
    pub fn category(&self, category: HostCostCategory) -> Option<&CategoryDelta> {
        self.categories.iter().find(|row| row.category == category)
    }

    /// Categories whose CPU or memory grew by more than `tolerance_percent`,
    /// largest CPU growth first.
    pub fn regressions(&self, tolerance_percent: f64) -> Vec<&CategoryDelta> {
        let mut rows: Vec<&CategoryDelta> = self
            .categories
            .iter()
            .filter(|row| {
                row.cpu.regressed(tolerance_percent) || row.mem.regressed(tolerance_percent)
            })
            .collect();
        rows.sort_by_key(|row| std::cmp::Reverse((row.cpu.delta, row.mem.delta)));
        rows
    }

    /// A fixed-width table of signed deltas per category.
    pub fn render_ascii(&self) -> String {
        let mut out = format!(
            "{:<13} {:>28} {:>28}\n",
            "category", "cpu_insns", "mem_bytes"
        );
        for row in &self.categories {
            let _ = writeln!(
                out,
                "{:<13} {:>28} {:>28}",
                row.category,
                row.cpu.render(),
                row.mem.render()
            );
        }
        out
    }

    pub fn to_json_string(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }
}

fn share(part: u64, whole: u64) -> f64 {
    if whole == 0 {
        0.0
    } else {
        part as f64 * 100.0 / whole as f64
    }
}

/// Bar cells for `cost`, rounded to nearest, with at least one for any cost.
fn bar_length(cost: u64, total: u64) -> usize {
    if cost == 0 || total == 0 {
        return 0;
    }
    let (cost, total) = (u128::from(cost), u128::from(total));
    let cells = (cost * u128::from(BAR_WIDTH) + total / 2) / total;
    cells.clamp(1, u128::from(BAR_WIDTH)) as usize
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::budget::BudgetSnapshot;
    use soroban_sdk::{contract, contractimpl, Address, Bytes};

    #[contract]
    struct Workload;

    #[contractimpl]
    impl Workload {
        pub fn store(env: Env, count: u32) {
            for key in 0..count {
                env.storage().persistent().set(&key, &key);
            }
            for key in 0..count {
                let _: Option<u32> = env.storage().persistent().get(&key);
            }
        }

        pub fn hash(env: Env, rounds: u32) {
            let mut data = Bytes::from_array(&env, &[7; 1024]);
            for _ in 0..rounds {
                data = env.crypto().keccak256(&data).into();
                data.append(&Bytes::from_array(&env, &[7; 992]));
            }
        }
    }

    fn setup() -> (Env, Address) {
        let env = Env::default();
        let id = env.register(Workload, ());
        (env, id)
    }

    fn store(count: u32) -> HostCostLedger {
        let (env, id) = setup();
        HostCostLedger::measure(&env, || WorkloadClient::new(&env, &id).store(&count)).1
    }

    fn hash(rounds: u32) -> HostCostLedger {
        let (env, id) = setup();
        HostCostLedger::measure(&env, || WorkloadClient::new(&env, &id).hash(&rounds)).1
    }

    #[test]
    fn entries_account_for_the_whole_budget() {
        let (env, id) = setup();
        WorkloadClient::new(&env, &id).store(&5);
        let ledger = HostCostLedger::capture(&env);
        let budget = BudgetSnapshot::capture(&env.cost_estimate().budget());
        assert!(budget.cpu_insns > 0);
        assert_eq!(ledger.total_cpu_insns(), budget.cpu_insns);
        assert_eq!(ledger.total_mem_bytes(), budget.mem_bytes);
    }

    #[test]
    fn storage_and_crypto_heavy_calls_are_told_apart() {
        let (storage, crypto) = (store(20), hash(20));
        let cpu = |ledger: &HostCostLedger, category| ledger.category(category).cpu_share_percent;

        assert!(cpu(&storage, HostCostCategory::Storage) > cpu(&crypto, HostCostCategory::Storage));
        assert!(cpu(&crypto, HostCostCategory::Crypto) > cpu(&storage, HostCostCategory::Crypto));
        assert!(cpu(&crypto, HostCostCategory::Crypto) > 50.0);
        assert!(storage.category(HostCostCategory::Memory).cpu_insns > 0);
    }

    #[test]
    fn shares_add_up_and_empty_ledgers_have_none() {
        let ledger = store(3);
        let total: f64 = ledger
            .categories()
            .iter()
            .map(|c| c.cpu_share_percent)
            .sum();
        assert!((total - 100.0).abs() < 1e-9);

        let empty = HostCostLedger::default();
        assert!(empty
            .categories()
            .iter()
            .all(|c| c.cpu_share_percent == 0.0 && c.mem_share_percent == 0.0));
        assert!(empty.render_ascii().contains("total 0"));
    }

    #[test]
    fn diff_isolates_the_category_that_regressed() {
        let (baseline, current) = (hash(5), hash(10));
        let diff = current.diff(&baseline);
        assert_eq!(diff.regressions(10.0)[0].category, HostCostCategory::Crypto);
        let crypto = diff.category(HostCostCategory::Crypto).unwrap();
        assert!((crypto.cpu.percent.unwrap() - 100.0).abs() < 1.0);
        assert!(diff
            .cost_types
            .iter()
            .any(|row| row.cost_type == "ComputeKeccak256Hash" && row.cpu.delta > 0));

        // The other direction is an improvement with a negative sign.
        let improved = baseline.diff(&current);
        let crypto = improved.category(HostCostCategory::Crypto).unwrap();
        assert!(crypto.cpu.delta < 0 && crypto.cpu.percent.unwrap() < 0.0);
        assert!(improved.regressions(0.0).is_empty());
        assert!(improved.render_ascii().contains("(-"));
    }

    #[test]
    fn growth_from_zero_is_a_regression_without_a_percentage() {
        let delta = MetricDelta::new(0, 10);
        assert_eq!((delta.delta, delta.percent), (10, None));
        assert!(delta.regressed(1_000.0));
        assert!(!MetricDelta::new(0, 0).regressed(0.0));
        assert!(!MetricDelta::new(100, 110).regressed(10.0));
        assert!(MetricDelta::new(100, 111).regressed(10.0));
    }

    #[test]
    fn json_round_trips_and_the_chart_lists_every_category() {
        let ledger = store(4);
        let json = ledger.to_json_string().unwrap();
        assert!(json.contains("cpu_share_percent"));
        assert_eq!(HostCostLedger::from_json_str(&json).unwrap(), ledger);

        let chart = ledger.render_ascii();
        for category in HostCostCategory::ALL {
            assert_eq!(chart.matches(category.as_str()).count(), 2);
        }
        assert_eq!(bar_length(1, 1_000_000), 1);
        assert_eq!(bar_length(5, 5), BAR_WIDTH as usize);
    }

    #[test]
    fn cost_types_map_to_the_expected_category() {
        for (cost_type, category) in [
            (ContractCostType::Bn254G1Msm, HostCostCategory::Crypto),
            (
                ContractCostType::ChaCha20DrawBytes,
                HostCostCategory::Crypto,
            ),
            (ContractCostType::VisitObject, HostCostCategory::Storage),
            (
                ContractCostType::WasmInsnExec,
                HostCostCategory::VmExecution,
            ),
            (ContractCostType::ValDeser, HostCostCategory::Serialization),
            (ContractCostType::MemCpy, HostCostCategory::Memory),
        ] {
            assert_eq!(HostCostCategory::of(cost_type), category);
        }
    }
}
