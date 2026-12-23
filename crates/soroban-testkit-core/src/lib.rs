pub mod access_matrix;
pub mod archival_economics;
pub mod audit_dashboard;
pub mod auth_auditor;
pub mod bench_stats;
pub mod budget;
pub mod budget_report;
pub mod call_tree_export;
pub mod compatibility;
pub mod conservation;
pub mod corpus_minimizer;
pub mod coverage;
pub mod crypto_profiler;
pub mod diagnostic_event;
pub mod error;
pub mod error_coverage;
pub mod event_compat;
pub mod event_volume_auditor;
pub mod fee_estimator;
pub mod flamegraph;
pub mod footprint;
pub mod footprint_validator;
pub mod host_cost_ledger;
pub mod instance_bloat;
pub mod instruction_profiler;
pub mod invariant_runner;
pub mod key_lifecycle;
pub mod memory;
pub mod memory_profiler;
pub mod namespace_auditor;
pub mod profiler;
pub mod reentrancy;
pub mod rounding_auditor;
pub mod scaling_analyzer;
pub mod spec_diff;
pub mod stack_depth;
pub mod state_hasher;
pub mod storage;
pub mod storage_fragmentation;
pub mod tier_advisor;

#[doc(hidden)]
pub use serde_json;
pub mod tracer;
pub mod transcript;
pub mod ttl;
pub mod upgrade_preflight;
pub mod wasm;
pub mod wasm_abi;
pub mod xdr_size_profiler;

pub use archival_economics::{
    ArchivalEconomicsAnalyzer, ArchivalFeeParameters, Breakeven, EconomicsReport, EntryEconomics,
    ProtocolPreset, Recommendation, StrategyProjection, DEFAULT_LEDGERS_PER_DAY,
    DEFAULT_RENEWAL_INTERVAL, STANDARD_ENTRY_SIZES,
};
pub use audit_dashboard::{
    AuditExitStatus, AuditFinding, AuditGrade, AuditKind, AuditMetric, AuditSection, AuditSummary,
    Severity, SeverityPolicy, SuiteAuditDashboard,
};
pub use auth_auditor::{
    AuthPathStep, AuthPolicy, AuthReport, AuthSurfaceAuditor, AuthViolation, AuthViolationKind,
    PrivilegeEntry, DEFAULT_ADMIN_ROLE, DEFAULT_MAX_NESTING_DEPTH, WILDCARD_ARGUMENT_TOKENS,
};
pub use bench_stats::{
    BudgetDistribution, MetricStats, PercentileShift, StatisticalBudgetReport,
    StatisticalComparison, WelchTest,
};
pub use budget_report::{BudgetComparison, DiffStatus, FunctionBudgetDiff};
pub use call_tree_export::{CallTreeExporter, CallTreeNode, DEFAULT_HOT_THRESHOLD_PERCENT};
pub use compatibility::{
    CompatibilityAuditor, CompatibilityGrade, CompatibilityScorecard, DeprecationItem,
    DeprecationSeverity, DEFAULT_TARGET_PROTOCOL,
};
pub use conservation::{ConservationReport, ConservationVerifier, ReconciliationRow};
pub use coverage::{
    ClientDefinition, ContractCoverageReport, CoverageAuditor, CoverageError, CoverageReport,
    FunctionCoverageRecord, FunctionCoverageStatus,
};
pub use diagnostic_event::{
    assert_clean_diagnostics, diagnostic_log, diagnostics_contain_address, DiagnosticEventAuditor,
    DiagnosticEventCategory, DiagnosticEventRecord, DiagnosticEventReport, SensitivePayloadFinding,
};
pub use error_coverage::{
    ErrorCoverageMatrix, ErrorCoverageReport, UndeclaredError, VariantCoverage,
};
pub use event_compat::{
    scval_type_name, CompatMode, EventChange, EventCompatibilityChecker, EventCompatibilityReport,
    EventDataSchema, EventFieldSchema, EventSchema, EventSchemaRegistry, EventTopicSchema,
    RegistryError,
};
pub use event_volume_auditor::{
    EventMeasurement, EventVolumeAuditor, EventVolumeBreach, EventVolumeLimits, EventVolumeReport,
};
pub use flamegraph::{FlamegraphHotspot, GasFlamegraphGenerator};
pub use footprint::{
    FootprintSnapshot, RentEstimate, RentParameters, StorageFootprint, StorageFootprintDiff,
    DEFAULT_PROJECTION_LEDGERS,
};

pub use access_matrix::{
    AccessKind, AccessMatrixReport, HotKey, KeyAccess, MethodAccessRecord, MethodContention,
    MethodId, StorageAccessMatrix,
};
pub use fee_estimator::{
    FeeBreakdown, NetworkFeeConfig, ResourceFeeEstimator, ResourceUsage, STROOPS_PER_XLM,
};
pub use footprint_validator::{
    FootprintDimensionReport, FootprintLimitValidator, FootprintUsage, FootprintValidationReport,
    LimitStatus, NetworkLimits,
};
pub use host_cost_ledger::{
    CategoryCost, CategoryDelta, CostTypeDelta, HostCostCategory, HostCostDiff, HostCostEntry,
    HostCostLedger, MetricDelta,
};
pub use instance_bloat::{InstanceBloatDetector, InstanceBloatWarning, InstanceBloatWarningKind};
pub use instruction_profiler::{InstructionProfiler, InstructionStep};
pub use invariant_runner::*;
pub use memory::{AllocationProfile, AllocationReport, MemoryPressureAuditor};
pub use memory_profiler::{MemoryProfileReport, MemoryProfiler, MemoryStep};
pub use namespace_auditor::{NamespaceAuditor, NamespaceReport};
pub use reentrancy::{
    emit_external_call, emit_reentry_attempt, emit_storage_read, emit_storage_write, ActionKind,
    DetectorViolation, DetectorViolationKind, LockState, MockReentrantAttacker, ReentrancyDetector,
    ReentrancyGuardAuditor, ReentrancyReport, ReentrancyViolation, ReentrancyViolationKind,
    TimelineStep, REENTRANCY_EVENT_TOPIC, REENTRANCY_EXTERNAL_CALL, REENTRANCY_REENTRY_ATTEMPT,
    REENTRANCY_STORAGE_READ, REENTRANCY_STORAGE_WRITE,
};
pub use rounding_auditor::{
    DriftFraction, DriftStep, RoundingDriftAuditor, RoundingDriftReport, RoundingVerdict,
};
pub use spec_diff::{
    ContractSpecSnapshot, SpecChangeClass, SpecCompatibilityAuditor, SpecCompatibilityReport,
    SpecDiffError, SpecFinding,
};
pub use stack_depth::{
    CallFrame, StackDepthAuditor, StackDepthBreach, DEFAULT_WARNING_THRESHOLD,
    HOST_CALL_STACK_LIMIT,
};
pub use state_hasher::{
    diff_roots, ContractRef, HashOptions, LedgerStateHasher, LedgerStateSnapshot, StateChange,
    StateChangeKind, StateDiff, StateEntry,
};
pub use storage::{assert_storage_tier, StorageTier};
pub use storage_fragmentation::{
    ConsolidationOpportunity, FragmentationReport, StorageEntryMetrics,
    StorageFragmentationAnalyzer, TierFragmentationSummary,
};
pub use tier_advisor::{
    KeyUsage, PlacementRecommendation, RecommendedTier, StorageTierAdvisor, TierAdvisorConfig,
    TierAdvisorReport,
};
pub use tracer::{CallOutcome, CallTracer, TraceFrame};
pub use transcript::{
    BudgetDrift, InvocationTranscript, Mismatch, RecordedAuth, ReplayReport, StepDivergence,
    StepOutcome, TranscriptError, TranscriptRecorder, TranscriptReplayVerifier, TranscriptStep,
};
pub use ttl::{RentThresholds, TtlExtension, TtlInspector, TtlStatus};
pub use upgrade_preflight::{
    PreflightItem, PreflightReport, PreflightRule, PreflightStatus, UpgradePreflightAuditor,
    DEFAULT_MAX_ENTRY_BYTES, DEFAULT_MIN_INSTANCE_TTL,
};
pub use xdr_size_profiler::{
    xdr_size, FieldSize, HintKind, LayoutComparison, PackingHint, SizeProfile, XdrSizeProfiler,
    DEFAULT_MAX_KEY_LEN, LEDGERS_PER_YEAR,
};

pub use corpus_minimizer::{
    MinimizationResult, MinimizationStats, MinimizedReproducer, MinimizedStep, SequenceMinimizer,
    DEFAULT_MAX_ATTEMPTS,
};
pub use crypto_profiler::{
    comparison_table, profile_all, CryptoCost, CryptoCostProfiler, CryptoScheme, CryptoSchemeCosts,
};
pub use key_lifecycle::{
    KeyLifecycleCounts, KeyLifecycleEvent, KeyLifecycleEventKind, KeyLifecycleFinding,
    KeyLifecycleFindingKind, KeyLifecycleKey, KeyLifecycleReport, KeyLifecycleState,
    KeyLifecycleTimeline, KeyLifecycleTracker, DEFAULT_REPEATED_WRITE_THRESHOLD,
};
pub use scaling_analyzer::{
    ComplexityScalingAnalyzer, GrowthModel, ModelFit, ScalingError, ScalingReport, ScalingSample,
    DEFAULT_CPU_LIMIT, DEFAULT_MEM_LIMIT, MAX_N_CAP,
};
pub use wasm_abi::{
    diff_wasm_abi, DisallowedImport, DisallowedImportReason, EnvMetaVersion, ExportKind,
    ImportKind, WasmAbiCheck, WasmAbiDiff, WasmAbiError, WasmAbiReport, WasmEnvMetaAuditor,
    WasmExport, WasmImport, CONTRACT_ENV_META_SECTION_NAME, DEFAULT_ALLOWED_IMPORT_MODULES,
    DEFAULT_MAX_WASM_ABI_SIZE_BYTES,
};
