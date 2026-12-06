//! Fresh-process explorer repeatability gate.
//!
//! Runs the same bounded exploration configuration twice in separate processes,
//! loads both checkpoints, and compares per-round branch digests with the pure
//! [`crate::repeatability`] core. Operational rounds are excluded, never treated
//! as matches. A passing receipt covers only the recorded inputs.

use crate::bounded_json::read_checkpoint;
use crate::checkpoint::load_checkpoint;
use crate::explorer::RoundHistory;
use crate::repeatability::{compare, RepeatabilityVerdict};
use crate::validated_config::{
    Blake3Digest, DiskImagePath, DistinctOutputPair, GateMode, GuestExtraCmdline, MemoryMb,
    NonEmptyFilePath, NonEmptyNonClaims, PositiveU64, PositiveUsize, WorkloadName,
};
pub use crate::validated_config::{RepeatabilityGateSchemaV1, REPEATABILITY_GATE_SCHEMA_V1};
use chaoscontrol_fault::scenario::ScenarioFamily;
use chaoscontrol_vmm::controller::DEFAULT_RANDOM_FAULTS;
use serde::{Deserialize, Deserializer, Serialize};
use std::path::Path;
use std::process::{Command, Stdio};

/// Default scheduling quantum for repeatability gate runs.
pub const DEFAULT_GATE_QUANTUM: PositiveU64 = match PositiveU64::new(100) {
    Some(value) => value,
    None => unreachable!(),
};

/// Default exploration mode for repeatability gate runs.
pub const DEFAULT_GATE_MODE: GateMode = GateMode::FaultSchedule;

/// Valid exploration modes accepted by the repeatability gate.
pub const VALID_GATE_MODES: [&str; 3] = GateMode::VALID_NAMES;

/// Maximum byte length for a repeatability gate workload identifier.
pub const MAX_WORKLOAD_LEN: usize = WorkloadName::MAX_LEN;

const fn default_quantum() -> PositiveU64 {
    DEFAULT_GATE_QUANTUM
}

const fn default_mode() -> GateMode {
    DEFAULT_GATE_MODE
}

const fn default_random_faults() -> bool {
    DEFAULT_RANDOM_FAULTS
}

/// Gate receipt schema identifier.
pub const REPEATABILITY_GATE_SCHEMA: &str = REPEATABILITY_GATE_SCHEMA_V1;

/// Non-claims retained on every gate receipt.
pub const NON_CLAIMS: [&str; 4] = [
    "The receipt compares two bounded runs of one recorded configuration.",
    "A match does not prove determinism for other seeds, hosts, kernels, or workloads.",
    "Rounds with watchdog firings, discarded branches, or failed branches are excluded.",
    "No coverage-completeness, correctness, replay, or release-eligibility claim follows.",
];

/// One bounded exploration configuration.
///
/// Per-field path hygiene, extra cmdline safety, positivity, workload safety,
/// mode closure, disk image path hygiene, scenario closure, and per-VM memory
/// byte-size bounds are enforced by the field types themselves at construction
/// and JSON deserialization time; cross-field invariants (aggregate VM memory
/// overflow and scenario option pairing) are enforced both during
/// deserialization and in [`validate_config`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GateConfig {
    /// Kernel path.
    pub kernel: NonEmptyFilePath,
    /// Initrd path.
    pub initrd: NonEmptyFilePath,
    /// Workload variant name (`none`, `premature_commit`, ...).
    pub workload: WorkloadName,
    /// Extra guest cmdline, including any `raft_bug=` selector.
    pub extra_cmdline: GuestExtraCmdline,
    /// Gate seed.
    pub seed: u64,
    /// Rounds per run.
    pub rounds: PositiveU64,
    /// Branches per round.
    pub branches: PositiveUsize,
    /// Ticks per branch.
    pub ticks: PositiveU64,
    /// Bootstrap budget.
    pub bootstrap_budget: PositiveU64,
    /// VM count.
    pub vms: PositiveUsize,
    /// Scheduling quantum (exits per VM per round).
    #[serde(default = "default_quantum")]
    pub quantum: PositiveU64,
    /// Exploration mode (`fault-schedule`, `input-tree`, or `hybrid`).
    #[serde(default = "default_mode")]
    pub mode: GateMode,
    /// Inject seed-derived random faults in every branch in addition to its schedule.
    #[serde(default = "default_random_faults")]
    pub random_faults: bool,
    /// Optional guest memory size per VM in MiB (uses `run` default when `None`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_mb: Option<MemoryMb>,
    /// Optional maximum frontier size (uses `run` default when `None`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_frontier: Option<PositiveUsize>,
    /// Optional disk image path for the virtio-blk device.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disk_image: Option<DiskImagePath>,
    /// Optional named helical scenario family (`network-ring`, `volatile-write-ring`, `degraded-io-ring`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scenario: Option<ScenarioFamily>,
    /// Optional phase duration in virtual nanoseconds for helical scenarios (requires `scenario`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scenario_phase_ticks: Option<PositiveU64>,
    /// Optional number of helical turns for helical scenarios (requires `scenario`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scenario_turns: Option<PositiveUsize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawGateConfig {
    kernel: NonEmptyFilePath,
    initrd: NonEmptyFilePath,
    workload: WorkloadName,
    extra_cmdline: GuestExtraCmdline,
    seed: u64,
    rounds: PositiveU64,
    branches: PositiveUsize,
    ticks: PositiveU64,
    bootstrap_budget: PositiveU64,
    vms: PositiveUsize,
    #[serde(default = "default_quantum")]
    quantum: PositiveU64,
    #[serde(default = "default_mode")]
    mode: GateMode,
    #[serde(default = "default_random_faults")]
    random_faults: bool,
    #[serde(default)]
    memory_mb: Option<MemoryMb>,
    #[serde(default)]
    max_frontier: Option<PositiveUsize>,
    #[serde(default)]
    disk_image: Option<DiskImagePath>,
    #[serde(default)]
    scenario: Option<ScenarioFamily>,
    #[serde(default)]
    scenario_phase_ticks: Option<PositiveU64>,
    #[serde(default)]
    scenario_turns: Option<PositiveUsize>,
}

impl<'de> Deserialize<'de> for GateConfig {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = RawGateConfig::deserialize(deserializer)?;
        let config = Self {
            kernel: raw.kernel,
            initrd: raw.initrd,
            workload: raw.workload,
            extra_cmdline: raw.extra_cmdline,
            seed: raw.seed,
            rounds: raw.rounds,
            branches: raw.branches,
            ticks: raw.ticks,
            bootstrap_budget: raw.bootstrap_budget,
            vms: raw.vms,
            quantum: raw.quantum,
            mode: raw.mode,
            random_faults: raw.random_faults,
            memory_mb: raw.memory_mb,
            max_frontier: raw.max_frontier,
            disk_image: raw.disk_image,
            scenario: raw.scenario,
            scenario_phase_ticks: raw.scenario_phase_ticks,
            scenario_turns: raw.scenario_turns,
        };
        validate_config(&config).map_err(serde::de::Error::custom)?;
        Ok(config)
    }
}

/// Facts retained for one run of the gate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GateRunFacts {
    /// Output directory.
    pub output: NonEmptyFilePath,
    /// BLAKE3 identity of the checkpoint bytes (`b3:<64 lowercase hex>`).
    pub checkpoint_digest: Blake3Digest,
    /// Rounds present in the checkpoint.
    pub rounds: usize,
    /// Branches recorded across rounds.
    pub branches: usize,
    /// Rounds excluded as operational.
    pub operational_rounds: usize,
    /// Rounds without branch digests.
    pub unavailable_rounds: usize,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawGateRunFacts {
    output: NonEmptyFilePath,
    checkpoint_digest: Blake3Digest,
    rounds: usize,
    branches: usize,
    operational_rounds: usize,
    unavailable_rounds: usize,
}

impl<'de> Deserialize<'de> for GateRunFacts {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = RawGateRunFacts::deserialize(deserializer)?;
        if raw.operational_rounds > raw.rounds {
            return Err(serde::de::Error::custom(format!(
                "operational_rounds ({}) cannot exceed rounds ({})",
                raw.operational_rounds, raw.rounds
            )));
        }
        if raw.unavailable_rounds > raw.rounds {
            return Err(serde::de::Error::custom(format!(
                "unavailable_rounds ({}) cannot exceed rounds ({})",
                raw.unavailable_rounds, raw.rounds
            )));
        }
        Ok(Self {
            output: raw.output,
            checkpoint_digest: raw.checkpoint_digest,
            rounds: raw.rounds,
            branches: raw.branches,
            operational_rounds: raw.operational_rounds,
            unavailable_rounds: raw.unavailable_rounds,
        })
    }
}

/// Gate receipt binding both runs and the comparison verdict.
///
/// Raw schema strings, unvalidated digests, raw file paths, and empty
/// `non_claims` vectors are rejected at compile time:
///
/// ```compile_fail
/// use chaoscontrol_explore::repeatability_gate::{
///     GateConfig, GateRunFacts, RepeatabilityGateReceipt,
/// };
/// use chaoscontrol_explore::repeatability::RepeatabilityVerdict;
///
/// fn bad(config: GateConfig, first: GateRunFacts, second: GateRunFacts) {
///     let _ = RepeatabilityGateReceipt {
///         schema: "forged.schema.v99".to_string(),
///         config,
///         first,
///         second,
///         verdict: RepeatabilityVerdict::Match,
///         non_claims: Vec::new(),
///     };
/// }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RepeatabilityGateReceipt {
    /// Receipt schema identifier (`"chaoscontrol.explorer-repeatability-gate.v1"`).
    pub schema: RepeatabilityGateSchemaV1,
    /// Recorded configuration.
    pub config: GateConfig,
    /// First run facts.
    pub first: GateRunFacts,
    /// Second run facts.
    pub second: GateRunFacts,
    /// Comparison verdict.
    pub verdict: RepeatabilityVerdict,
    /// Explicit boundaries.
    pub non_claims: NonEmptyNonClaims,
}

/// Gate failure before a receipt can be built.
#[derive(Debug)]
pub enum GateError {
    /// The explorer process could not be started or failed.
    Run(String),
    /// A checkpoint could not be read.
    Checkpoint(String),
    /// The receipt could not be written.
    Receipt(String),
}

impl core::fmt::Display for GateError {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Run(message) => write!(formatter, "repeatability run failed: {message}"),
            Self::Checkpoint(message) => write!(formatter, "checkpoint read failed: {message}"),
            Self::Receipt(message) => write!(formatter, "receipt write failed: {message}"),
        }
    }
}

impl std::error::Error for GateError {}

fn run_facts(
    output: &Path,
    history: &[RoundHistory],
    digest: Blake3Digest,
) -> Result<GateRunFacts, GateError> {
    let output = NonEmptyFilePath::from_path(output)
        .map_err(|error| GateError::Receipt(error.to_string()))?;
    Ok(GateRunFacts {
        output,
        checkpoint_digest: digest,
        rounds: history.len(),
        branches: history
            .iter()
            .fold(0usize, |acc, round| acc.saturating_add(round.branches_run)),
        operational_rounds: history
            .iter()
            .filter(|round| {
                round.host_watchdog_timeouts > 0
                    || round.host_watchdog_discarded_branches > 0
                    || round.failed_branches > 0
            })
            .count(),
        unavailable_rounds: history
            .iter()
            .filter(|round| round.branch_digests.is_empty())
            .count(),
    })
}

fn load(output: &Path) -> Result<(Vec<RoundHistory>, Blake3Digest), GateError> {
    let checkpoint_path = output.join("checkpoint.json");
    let checkpoint = load_checkpoint(&checkpoint_path)
        .map_err(|error| GateError::Checkpoint(error.to_string()))?;
    let bytes = read_checkpoint(&checkpoint_path)
        .map_err(|error| GateError::Checkpoint(error.to_string()))?;
    let digest = Blake3Digest::from_hash(blake3::hash(bytes.as_bytes()));
    Ok((checkpoint.round_history.unwrap_or_default(), digest))
}

/// Validate a repeatability gate workload identifier so it can safely scope
/// output directory names under an output root without path traversal.
pub fn validate_workload(workload: &str) -> Result<WorkloadName, GateError> {
    WorkloadName::parse(workload).map_err(|error| GateError::Run(error.to_string()))
}

/// Validate cross-field `GateConfig` invariants (aggregate VM memory overflow
/// and helical scenario option pairing) before creating output directories or
/// spawning explorer subprocesses.
pub fn validate_config(config: &GateConfig) -> Result<(), GateError> {
    if let Some(memory_mb) = config.memory_mb {
        if memory_mb.aggregate_mb(config.vms).is_none() {
            return Err(GateError::Run(format!(
                "aggregate VM memory ({} * {} MiB) overflows",
                config.vms, memory_mb
            )));
        }
    }
    if config.scenario.is_none() {
        if config.scenario_phase_ticks.is_some() {
            return Err(GateError::Run(
                "scenario_phase_ticks requires scenario to be set".to_string(),
            ));
        }
        if config.scenario_turns.is_some() {
            return Err(GateError::Run(
                "scenario_turns requires scenario to be set".to_string(),
            ));
        }
    }
    Ok(())
}

/// Validate that both output directories are well-formed (no `..`, non-empty)
/// and resolve to distinct directories so run 2 cannot overwrite run 1's
/// checkpoint and produce a false self-comparison match.
pub fn validate_output_dirs(
    first_output: &Path,
    second_output: &Path,
) -> Result<DistinctOutputPair, GateError> {
    DistinctOutputPair::try_new(first_output, second_output)
        .map_err(|error| GateError::Run(error.to_string()))
}

fn command(explorer: &Path, config: &GateConfig, output: &Path) -> Command {
    let mut command = Command::new(explorer);
    command
        .arg("run")
        .arg("--kernel")
        .arg(&config.kernel)
        .arg("--initrd")
        .arg(&config.initrd)
        .arg("--vms")
        .arg(config.vms.to_string())
        .arg("--seed")
        .arg(config.seed.to_string())
        .arg("--rounds")
        .arg(config.rounds.to_string())
        .arg("--branches")
        .arg(config.branches.to_string())
        .arg("--ticks")
        .arg(config.ticks.to_string())
        .arg("--quantum")
        .arg(config.quantum.to_string())
        .arg("--mode")
        .arg(config.mode.as_str())
        .arg("--random-faults")
        .arg(config.random_faults.to_string())
        .arg("--bootstrap-budget")
        .arg(config.bootstrap_budget.to_string())
        .arg("--output")
        .arg(output)
        .arg("--json");
    if let Some(memory_mb) = config.memory_mb {
        command.arg("--memory-mb").arg(memory_mb.to_string());
    }
    if let Some(max_frontier) = config.max_frontier {
        command.arg("--max-frontier").arg(max_frontier.to_string());
    }
    if let Some(ref disk_image) = config.disk_image {
        command.arg("--disk-image").arg(disk_image.as_str());
    }
    if let Some(scenario) = config.scenario {
        command.arg("--scenario").arg(scenario.name());
    }
    if let Some(scenario_phase_ticks) = config.scenario_phase_ticks {
        command
            .arg("--scenario-phase-ticks")
            .arg(scenario_phase_ticks.to_string());
    }
    if let Some(scenario_turns) = config.scenario_turns {
        command
            .arg("--scenario-turns")
            .arg(scenario_turns.to_string());
    }
    if !config.extra_cmdline.is_empty() {
        command.arg("--extra-cmdline").arg(&config.extra_cmdline);
    }
    command
}

fn run_once(explorer: &Path, config: &GateConfig, output: &Path) -> Result<(), GateError> {
    std::fs::create_dir_all(output)
        .map_err(|error| GateError::Run(format!("create {}: {error}", output.display())))?;
    let status = command(explorer, config, output)
        .stdout(Stdio::null())
        .status()
        .map_err(|error| GateError::Run(format!("spawn explorer: {error}")))?;
    // Explorer exit 1 means safety bugs were found; the gate compares
    // trajectories, so only operational failures (2, 3) and signals fail here.
    if matches!(status.code(), Some(0 | 1)) {
        Ok(())
    } else {
        Err(GateError::Run(format!(
            "explorer exited with {status} for {}",
            output.display()
        )))
    }
}

/// Run both gate passes in fresh processes and compare their checkpoints.
///
/// Requires a validated [`DistinctOutputPair`] so unvalidated or aliased raw
/// paths cannot be passed at compile time:
///
/// ```compile_fail
/// use std::path::Path;
/// use chaoscontrol_explore::repeatability_gate::{run_gate, GateConfig};
///
/// fn bad(config: &GateConfig) {
///     let _ = run_gate(Path::new("bin"), config, Path::new("/tmp/a"), Path::new("/tmp/a"));
/// }
/// ```
pub fn run_gate(
    explorer: &Path,
    config: &GateConfig,
    outputs: &DistinctOutputPair,
) -> Result<RepeatabilityGateReceipt, GateError> {
    validate_config(config)?;
    run_once(explorer, config, outputs.first())?;
    run_once(explorer, config, outputs.second())?;
    let (first_history, first_digest) = load(outputs.first())?;
    let (second_history, second_digest) = load(outputs.second())?;
    let verdict = compare(&first_history, &second_history);
    let first = run_facts(outputs.first(), &first_history, first_digest)?;
    let second = run_facts(outputs.second(), &second_history, second_digest)?;
    let non_claims = NonEmptyNonClaims::from_static(&NON_CLAIMS)
        .map_err(|error| GateError::Receipt(error.to_string()))?;
    Ok(RepeatabilityGateReceipt {
        schema: RepeatabilityGateSchemaV1::INSTANCE,
        config: config.clone(),
        first,
        second,
        verdict,
        non_claims,
    })
}

/// Write one receipt as pretty JSON, refusing to overwrite.
pub fn write_receipt(path: &Path, receipt: &RepeatabilityGateReceipt) -> Result<(), GateError> {
    let mut bytes = serde_json::to_vec_pretty(receipt)
        .map_err(|error| GateError::Receipt(error.to_string()))?;
    bytes.push(b'\n');
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|error| GateError::Receipt(format!("create {}: {error}", path.display())))?;
    use std::io::Write;
    file.write_all(&bytes)
        .and_then(|()| file.sync_all())
        .map_err(|error| GateError::Receipt(format!("write {}: {error}", path.display())))
}

/// Suggested process exit status for a gate verdict.
pub fn exit_status(verdict: RepeatabilityVerdict) -> i32 {
    match verdict {
        RepeatabilityVerdict::Match => 0,
        RepeatabilityVerdict::Mismatch { .. } | RepeatabilityVerdict::RoundCountMismatch { .. } => {
            1
        }
        RepeatabilityVerdict::Operational { .. } => 2,
        RepeatabilityVerdict::Unavailable { .. } => 3,
    }
}

/// Default validated output directories for one gate invocation.
pub fn default_outputs(
    root: &Path,
    workload: &WorkloadName,
) -> Result<DistinctOutputPair, GateError> {
    DistinctOutputPair::for_workload_root(root, workload)
        .map_err(|error| GateError::Run(error.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::validated_config::{BYTES_PER_MIB, MAX_MEMORY_MB};
    use std::path::PathBuf;

    fn history(round: u64, digests: &[u8], watchdog: usize, failed: usize) -> RoundHistory {
        RoundHistory {
            round,
            branches_run: digests.len(),
            failed_branches: failed,
            new_edges: 0,
            cumulative_edges: 0,
            bugs_found: 0,
            cumulative_bugs: 0,
            frontier_size: 0,
            corpus_size: 0,
            restore_ms: 0.0,
            run_ms: 0.0,
            snapshot_ms: 0.0,
            coverage_ms: 0.0,
            wall_clock_seconds: 0.0,
            host_watchdog_timeouts: watchdog,
            host_watchdog_discarded_branches: 0,
            branch_digests: digests
                .iter()
                .map(|value| format!("b3:{}", format!("{value:02x}").repeat(32)))
                .collect(),
        }
    }

    fn sample_digest(byte: u8) -> Blake3Digest {
        Blake3Digest::parse(&format!("b3:{}", format!("{byte:02x}").repeat(32)))
            .expect("valid sample digest")
    }

    #[test]
    fn run_facts_account_for_rounds_and_exclusions() {
        let history = vec![
            history(1, &[1, 2], 0, 0),
            history(2, &[], 1, 0),
            history(3, &[3], 0, 2),
        ];
        let facts = run_facts(Path::new("/tmp/out"), &history, sample_digest(0xaa))
            .expect("valid run facts");
        assert_eq!(facts.rounds, 3);
        assert_eq!(facts.branches, 3);
        assert_eq!(facts.operational_rounds, 2);
        assert_eq!(facts.unavailable_rounds, 1);
    }

    #[test]
    fn exit_status_distinguishes_verdicts() {
        assert_eq!(exit_status(RepeatabilityVerdict::Match), 0);
        assert_eq!(
            exit_status(RepeatabilityVerdict::RoundCountMismatch {
                first: 1,
                second: 2
            }),
            1
        );
        assert_eq!(
            exit_status(RepeatabilityVerdict::Operational {
                round: 1,
                reason: crate::repeatability::OperationalReason::WatchdogFirings,
            }),
            2
        );
        assert_eq!(
            exit_status(RepeatabilityVerdict::Unavailable { round: 1 }),
            3
        );
    }

    #[test]
    fn default_outputs_are_workload_scoped() {
        let workload = WorkloadName::parse("none").expect("valid workload");
        let outputs = default_outputs(Path::new("/tmp/root"), &workload).expect("valid outputs");
        assert_eq!(outputs.first(), Path::new("/tmp/root/none-first"));
        assert_eq!(outputs.second(), Path::new("/tmp/root/none-second"));
    }

    fn sample_config() -> GateConfig {
        GateConfig {
            kernel: NonEmptyFilePath::parse("kernel").expect("valid kernel"),
            initrd: NonEmptyFilePath::parse("initrd").expect("valid initrd"),
            workload: WorkloadName::parse("none").expect("valid workload"),
            extra_cmdline: GuestExtraCmdline::empty(),
            seed: 42,
            rounds: PositiveU64::ONE,
            branches: PositiveUsize::ONE,
            ticks: PositiveU64::try_new(10).expect("positive"),
            bootstrap_budget: PositiveU64::try_new(100).expect("positive"),
            vms: PositiveUsize::ONE,
            quantum: DEFAULT_GATE_QUANTUM,
            mode: DEFAULT_GATE_MODE,
            random_faults: DEFAULT_RANDOM_FAULTS,
            memory_mb: None,
            max_frontier: None,
            disk_image: None,
            scenario: None,
            scenario_phase_ticks: None,
            scenario_turns: None,
        }
    }

    #[test]
    fn gate_config_deserializes_legacy_and_full_json_and_rejects_invalid_values() {
        let legacy_json = r#"{
            "kernel": "vmlinux",
            "initrd": "initrd.cpio",
            "workload": "none",
            "extra_cmdline": "",
            "seed": 42,
            "rounds": 3,
            "branches": 4,
            "ticks": 1000,
            "bootstrap_budget": 5000,
            "vms": 1
        }"#;
        let legacy: GateConfig =
            serde_json::from_str(legacy_json).expect("legacy GateConfig JSON must deserialize");
        assert_eq!(legacy.quantum.get(), 100);
        assert_eq!(legacy.mode, GateMode::FaultSchedule);
        assert_eq!(legacy.random_faults, DEFAULT_RANDOM_FAULTS);
        assert_eq!(legacy.memory_mb, None);
        assert_eq!(legacy.max_frontier, None);
        assert_eq!(legacy.disk_image, None);
        assert_eq!(legacy.scenario, None);
        assert_eq!(legacy.scenario_phase_ticks, None);
        assert_eq!(legacy.scenario_turns, None);

        let legacy_serialized =
            serde_json::to_value(&legacy).expect("legacy GateConfig must serialize");
        assert_eq!(legacy_serialized["quantum"], serde_json::json!(100));
        assert_eq!(
            legacy_serialized["mode"],
            serde_json::json!("fault-schedule")
        );
        for omitted in [
            "memory_mb",
            "max_frontier",
            "disk_image",
            "scenario",
            "scenario_phase_ticks",
            "scenario_turns",
        ] {
            assert!(
                legacy_serialized.get(omitted).is_none(),
                "{omitted} must be omitted when None"
            );
        }

        let full_json = r#"{
            "kernel": "vmlinux",
            "initrd": "initrd.cpio",
            "workload": "workday",
            "extra_cmdline": "raft_bug=none",
            "seed": 7,
            "rounds": 2,
            "branches": 2,
            "ticks": 500,
            "bootstrap_budget": 2000,
            "vms": 2,
            "quantum": 250,
            "mode": "hybrid",
            "random_faults": false,
            "memory_mb": 512,
            "max_frontier": 16,
            "disk_image": "/tmp/workday-chaos-storage.ext4",
            "scenario": "volatile-write-ring",
            "scenario_phase_ticks": 250,
            "scenario_turns": 4
        }"#;
        let full: GateConfig =
            serde_json::from_str(full_json).expect("full GateConfig JSON must deserialize");
        assert_eq!(full.quantum.get(), 250);
        assert_eq!(full.mode, GateMode::Hybrid);
        assert!(!full.random_faults);
        assert_eq!(full.extra_cmdline, "raft_bug=none");
        assert_eq!(full.memory_mb.map(MemoryMb::get), Some(512));
        assert_eq!(full.max_frontier.map(PositiveUsize::get), Some(16));
        assert_eq!(
            full.disk_image.as_ref().map(DiskImagePath::as_str),
            Some("/tmp/workday-chaos-storage.ext4")
        );
        assert_eq!(full.scenario, Some(ScenarioFamily::VolatileWriteRing));
        assert_eq!(full.scenario_phase_ticks.map(PositiveU64::get), Some(250));
        assert_eq!(full.scenario_turns.map(PositiveUsize::get), Some(4));

        let full_serialized = serde_json::to_value(&full).expect("full GateConfig must serialize");
        assert_eq!(full_serialized["memory_mb"], serde_json::json!(512));
        assert_eq!(full_serialized["max_frontier"], serde_json::json!(16));
        assert_eq!(full_serialized["mode"], serde_json::json!("hybrid"));
        assert_eq!(full_serialized["workload"], serde_json::json!("workday"));
        assert_eq!(
            full_serialized["disk_image"],
            serde_json::json!("/tmp/workday-chaos-storage.ext4")
        );
        assert_eq!(
            full_serialized["scenario"],
            serde_json::json!("volatile-write-ring")
        );
        assert_eq!(
            full_serialized["scenario_phase_ticks"],
            serde_json::json!(250)
        );
        assert_eq!(full_serialized["scenario_turns"], serde_json::json!(4));

        for (family, wire) in [
            (ScenarioFamily::NetworkRing, "network-ring"),
            (ScenarioFamily::VolatileWriteRing, "volatile-write-ring"),
            (ScenarioFamily::DegradedIoRing, "degraded-io-ring"),
        ] {
            let mut mutated = full_serialized.clone();
            mutated["scenario"] = serde_json::json!(wire);
            let decoded: GateConfig =
                serde_json::from_value(mutated).expect("canonical scenario must deserialize");
            assert_eq!(decoded.scenario, Some(family));
            let reencoded = serde_json::to_value(&decoded).expect("re-serialize");
            assert_eq!(reencoded["scenario"], serde_json::json!(wire));
        }

        let unknown_field_json = r#"{
            "kernel": "vmlinux",
            "initrd": "initrd.cpio",
            "workload": "none",
            "extra_cmdline": "",
            "seed": 42,
            "rounds": 3,
            "branches": 4,
            "ticks": 1000,
            "bootstrap_budget": 5000,
            "vms": 1,
            "unexpected": true
        }"#;
        assert!(
            serde_json::from_str::<GateConfig>(unknown_field_json).is_err(),
            "GateConfig must continue rejecting unknown fields"
        );

        let invalid_overrides = [
            ("kernel", serde_json::json!("")),
            ("kernel", serde_json::json!("   ")),
            ("kernel", serde_json::json!(" vmlinux")),
            ("kernel", serde_json::json!("vmlinux\n")),
            ("kernel", serde_json::json!("vm\0linux")),
            ("initrd", serde_json::json!("")),
            ("initrd", serde_json::json!("initrd\r.cpio")),
            ("extra_cmdline", serde_json::json!("raft_bug=a\nb")),
            ("extra_cmdline", serde_json::json!("raft_bug=a\0b")),
            ("workload", serde_json::json!("../escape")),
            ("workload", serde_json::json!("")),
            ("vms", serde_json::json!(0)),
            ("rounds", serde_json::json!(0)),
            ("branches", serde_json::json!(0)),
            ("ticks", serde_json::json!(0)),
            ("quantum", serde_json::json!(0)),
            ("bootstrap_budget", serde_json::json!(0)),
            ("mode", serde_json::json!("faults")),
            ("memory_mb", serde_json::json!(0)),
            ("memory_mb", serde_json::json!(usize::MAX)),
            ("max_frontier", serde_json::json!(0)),
            ("disk_image", serde_json::json!("")),
            ("disk_image", serde_json::json!("   ")),
            ("disk_image", serde_json::json!(" /tmp/disk.ext4")),
            ("disk_image", serde_json::json!("/tmp/disk\0.ext4")),
            ("scenario", serde_json::json!("unknown-scenario")),
            ("scenario", serde_json::json!("")),
            ("scenario_phase_ticks", serde_json::json!(0)),
            ("scenario_turns", serde_json::json!(0)),
        ];
        for (field, bad_value) in invalid_overrides {
            let mut mutated = full_serialized.clone();
            mutated[field] = bad_value.clone();
            assert!(
                serde_json::from_value::<GateConfig>(mutated).is_err(),
                "GateConfig deserialization must reject {field}={bad_value}"
            );
        }

        // Cross-field invariant: scenario_phase_ticks or scenario_turns without scenario must fail.
        for orphan_field in ["scenario_phase_ticks", "scenario_turns"] {
            let mut mutated = legacy_serialized.clone();
            mutated[orphan_field] = serde_json::json!(5);
            assert!(
                serde_json::from_value::<GateConfig>(mutated).is_err(),
                "GateConfig deserialization must reject {orphan_field} without scenario"
            );
        }
    }

    #[test]
    fn command_passes_quantum_mode_random_faults_json_and_optional_extra_cmdline() {
        let mut config = sample_config();
        config.quantum = PositiveU64::try_new(250).expect("positive");
        config.mode = GateMode::Hybrid;
        config.random_faults = false;

        let without_extra = command(
            Path::new("/usr/bin/chaoscontrol-explore"),
            &config,
            Path::new("/tmp/out-first"),
        );
        let args_without_extra: Vec<String> = without_extra
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            args_without_extra,
            vec![
                "run",
                "--kernel",
                "kernel",
                "--initrd",
                "initrd",
                "--vms",
                "1",
                "--seed",
                "42",
                "--rounds",
                "1",
                "--branches",
                "1",
                "--ticks",
                "10",
                "--quantum",
                "250",
                "--mode",
                "hybrid",
                "--random-faults",
                "false",
                "--bootstrap-budget",
                "100",
                "--output",
                "/tmp/out-first",
                "--json",
            ]
        );
        for omitted_flag in [
            "--memory-mb",
            "--max-frontier",
            "--disk-image",
            "--scenario",
            "--scenario-phase-ticks",
            "--scenario-turns",
        ] {
            assert!(
                !args_without_extra.iter().any(|arg| arg == omitted_flag),
                "{omitted_flag} must be omitted when None"
            );
        }

        config.extra_cmdline = GuestExtraCmdline::parse("raft_bug=fig8").expect("valid cmdline");
        let with_extra = command(
            Path::new("/usr/bin/chaoscontrol-explore"),
            &config,
            Path::new("/tmp/out-second"),
        );
        let args_with_extra: Vec<String> = with_extra
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert!(args_with_extra.ends_with(&[
            "--output".to_string(),
            "/tmp/out-second".to_string(),
            "--json".to_string(),
            "--extra-cmdline".to_string(),
            "raft_bug=fig8".to_string(),
        ]));

        config.memory_mb = Some(MemoryMb::try_new(512).expect("valid memory"));
        config.max_frontier = Some(PositiveUsize::try_new(16).expect("positive"));
        let with_memory_and_frontier = command(
            Path::new("/usr/bin/chaoscontrol-explore"),
            &config,
            Path::new("/tmp/out-third"),
        );
        let args_with_memory_and_frontier: Vec<String> = with_memory_and_frontier
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert!(args_with_memory_and_frontier.ends_with(&[
            "--output".to_string(),
            "/tmp/out-third".to_string(),
            "--json".to_string(),
            "--memory-mb".to_string(),
            "512".to_string(),
            "--max-frontier".to_string(),
            "16".to_string(),
            "--extra-cmdline".to_string(),
            "raft_bug=fig8".to_string(),
        ]));

        config.disk_image =
            Some(DiskImagePath::parse("/tmp/workday-chaos-storage.ext4").expect("valid disk"));
        config.scenario = Some(ScenarioFamily::DegradedIoRing);
        config.scenario_phase_ticks = Some(PositiveU64::try_new(250).expect("positive"));
        config.scenario_turns = Some(PositiveUsize::try_new(4).expect("positive"));
        let with_disk_and_scenario = command(
            Path::new("/usr/bin/chaoscontrol-explore"),
            &config,
            Path::new("/tmp/out-fourth"),
        );
        let args_with_disk_and_scenario: Vec<String> = with_disk_and_scenario
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert!(args_with_disk_and_scenario.ends_with(&[
            "--output".to_string(),
            "/tmp/out-fourth".to_string(),
            "--json".to_string(),
            "--memory-mb".to_string(),
            "512".to_string(),
            "--max-frontier".to_string(),
            "16".to_string(),
            "--disk-image".to_string(),
            "/tmp/workday-chaos-storage.ext4".to_string(),
            "--scenario".to_string(),
            "degraded-io-ring".to_string(),
            "--scenario-phase-ticks".to_string(),
            "250".to_string(),
            "--scenario-turns".to_string(),
            "4".to_string(),
            "--extra-cmdline".to_string(),
            "raft_bug=fig8".to_string(),
        ]));
    }

    #[test]
    fn validate_config_rejects_aggregate_memory_overflow_and_orphan_scenario_options() {
        let mut config = sample_config();
        assert!(validate_config(&config).is_ok());

        config.memory_mb = Some(MemoryMb::try_new(512).expect("valid"));
        config.max_frontier = Some(PositiveUsize::try_new(16).expect("valid"));
        config.disk_image =
            Some(DiskImagePath::parse("/tmp/workday-chaos-storage.ext4").expect("valid"));
        assert!(validate_config(&config).is_ok());

        config.scenario = Some(ScenarioFamily::NetworkRing);
        assert!(validate_config(&config).is_ok());
        config.scenario_phase_ticks = Some(PositiveU64::try_new(500).expect("valid"));
        config.scenario_turns = Some(PositiveUsize::try_new(3).expect("valid"));
        assert!(validate_config(&config).is_ok());

        let mut orphan_phase_ticks = sample_config();
        orphan_phase_ticks.scenario_phase_ticks = Some(PositiveU64::try_new(500).expect("valid"));
        let err = validate_config(&orphan_phase_ticks)
            .expect_err("scenario_phase_ticks without scenario must fail");
        assert!(err.to_string().contains("scenario_phase_ticks"));

        let mut orphan_turns = sample_config();
        orphan_turns.scenario_turns = Some(PositiveUsize::try_new(3).expect("valid"));
        let err = validate_config(&orphan_turns)
            .expect_err("scenario_turns without scenario must fail");
        assert!(err.to_string().contains("scenario_turns"));

        let mut overflow_aggregate = sample_config();
        overflow_aggregate.memory_mb = Some(MemoryMb::try_new(MAX_MEMORY_MB).expect("max valid"));
        overflow_aggregate.vms =
            PositiveUsize::try_new(2 * BYTES_PER_MIB).expect("positive vm count");
        assert!(validate_config(&overflow_aggregate).is_err());
    }

    #[test]
    fn validate_workload_rejects_traversal_and_invalid_workloads() {
        let too_long = "w".repeat(MAX_WORKLOAD_LEN + 1);
        for bad in [
            "../escape",
            "../../victim",
            "/abs",
            "",
            ".",
            "..",
            "a/b",
            "a\\b",
            "bad space",
            "bad\tchar",
            "bad\nline",
            "non-ascii-\u{00e9}",
            too_long.as_str(),
        ] {
            let err =
                validate_workload(bad).expect_err(&format!("workload {bad:?} must be rejected"));
            assert!(
                matches!(err, GateError::Run(_)),
                "expected GateError::Run for workload {bad:?}, got {err:?}"
            );
        }

        let max_len = "w".repeat(MAX_WORKLOAD_LEN);
        for good in [
            "none",
            "workday.v1_alpha-2",
            "premature_commit",
            max_len.as_str(),
        ] {
            let validated = validate_workload(good).expect("valid workload should pass");
            assert_eq!(validated.as_str(), good);
        }
    }

    #[test]
    fn run_facts_saturates_branch_sum_on_overflow() {
        let mut round_a = history(1, &[], 0, 0);
        round_a.branches_run = usize::MAX;
        let mut round_b = history(2, &[], 0, 0);
        round_b.branches_run = 7;

        let facts = run_facts(
            Path::new("/tmp/out"),
            &[round_a, round_b],
            sample_digest(0xbb),
        )
        .expect("valid run facts");
        assert_eq!(facts.branches, usize::MAX);
    }

    #[test]
    fn validate_output_dirs_rejects_identical_aliased_or_traversal_outputs() {
        let dir = tempfile::tempdir().expect("temp dir");
        let target = dir.path().join("same-out");
        let target_dot = target.join(".");
        let target_slash = PathBuf::from(format!("{}/", target.display()));
        let target_mid_dot = dir.path().join(".").join("same-out");

        let aliased_pairs: Vec<(&Path, &Path)> = vec![
            (&target, &target),
            (&target, &target_dot),
            (&target, &target_slash),
            (&target_mid_dot, &target_slash),
            (Path::new("rel-out"), Path::new("rel-out")),
            (Path::new("rel-out"), Path::new("./rel-out/")),
            (Path::new("rel-out"), Path::new("rel-out/.")),
            (Path::new("."), Path::new("./.")),
        ];

        for (first, second) in aliased_pairs {
            let err = validate_output_dirs(first, second).expect_err(&format!(
                "aliased pair ({}, {}) must be rejected",
                first.display(),
                second.display()
            ));
            match err {
                GateError::Run(message) => {
                    assert_eq!(
                        message,
                        "first_output and second_output must be distinct directories",
                        "unexpected error for ({}, {}): {message}",
                        first.display(),
                        second.display()
                    );
                }
                other => panic!("expected GateError::Run, got {other:?}"),
            }
        }
        assert!(
            !target.exists(),
            "validate_output_dirs must reject aliased outputs before creating directories"
        );

        let traversal = dir.path().join("a").join("..").join("b");
        let distinct = dir.path().join("c");
        let traversal_err = validate_output_dirs(&traversal, &distinct)
            .expect_err("parent traversal '..' in output dir must be rejected");
        match traversal_err {
            GateError::Run(message) => assert!(
                message.contains("must not contain '..'"),
                "unexpected traversal error: {message}"
            ),
            other => panic!("expected GateError::Run, got {other:?}"),
        }
        assert!(
            !distinct.exists(),
            "validate_output_dirs must reject traversal outputs before creating directories"
        );

        #[cfg(unix)]
        {
            let real_dir = dir.path().join("real");
            std::fs::create_dir(&real_dir).expect("create real dir");
            let link_dir = dir.path().join("link");
            std::os::unix::fs::symlink(&real_dir, &link_dir).expect("create symlink");
            let err = validate_output_dirs(&real_dir, &link_dir)
                .expect_err("symlink-aliased outputs must be rejected");
            match err {
                GateError::Run(message) => assert_eq!(
                    message,
                    "first_output and second_output must be distinct directories"
                ),
                other => panic!("expected GateError::Run, got {other:?}"),
            }
        }
    }

    #[test]
    fn receipt_round_trips_refuses_overwrite_and_encodes_match_verdict_shape() {
        let config = sample_config();
        let receipt = RepeatabilityGateReceipt {
            schema: RepeatabilityGateSchemaV1::INSTANCE,
            config,
            first: run_facts(
                Path::new("/tmp/a"),
                &[history(1, &[1], 0, 0)],
                sample_digest(0xaa),
            )
            .expect("first run facts"),
            second: run_facts(
                Path::new("/tmp/b"),
                &[history(1, &[1], 0, 0)],
                sample_digest(0xbb),
            )
            .expect("second run facts"),
            verdict: RepeatabilityVerdict::Match,
            non_claims: NonEmptyNonClaims::from_static(&NON_CLAIMS).expect("valid non_claims"),
        };
        // `RepeatabilityVerdict` is internally tagged with `#[serde(tag = "verdict", rename_all = "kebab-case")]`,
        // so `receipt.verdict` serializes as `{"verdict": "match"}`.
        let value = serde_json::to_value(&receipt).expect("serialize receipt to Value");
        assert_eq!(value["schema"], serde_json::json!(REPEATABILITY_GATE_SCHEMA));
        assert_eq!(value["verdict"], serde_json::json!({ "verdict": "match" }));
        assert_eq!(value["config"]["quantum"], serde_json::json!(100));
        assert_eq!(value["config"]["mode"], serde_json::json!("fault-schedule"));
        assert_eq!(
            value["config"]["random_faults"],
            serde_json::json!(DEFAULT_RANDOM_FAULTS)
        );
        assert_eq!(value["non_claims"], serde_json::json!(NON_CLAIMS));

        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("receipt.json");
        write_receipt(&path, &receipt).expect("receipt writes");
        assert!(write_receipt(&path, &receipt).is_err());
        let decoded: RepeatabilityGateReceipt =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(decoded, receipt);

        // Forged receipt JSON must be rejected during deserialization.
        let mut wrong_schema = value.clone();
        wrong_schema["schema"] = serde_json::json!("chaoscontrol.explorer-repeatability-gate.v2");
        assert!(serde_json::from_value::<RepeatabilityGateReceipt>(wrong_schema).is_err());

        let mut extra_field = value.clone();
        extra_field["injected"] = serde_json::json!(true);
        assert!(serde_json::from_value::<RepeatabilityGateReceipt>(extra_field).is_err());

        let mut empty_claims = value.clone();
        empty_claims["non_claims"] = serde_json::json!([]);
        assert!(serde_json::from_value::<RepeatabilityGateReceipt>(empty_claims).is_err());

        let mut blank_claim = value.clone();
        blank_claim["non_claims"] = serde_json::json!(["   "]);
        assert!(serde_json::from_value::<RepeatabilityGateReceipt>(blank_claim).is_err());

        let mut bad_digest = value.clone();
        bad_digest["first"]["checkpoint_digest"] = serde_json::json!("b3:not-hex");
        assert!(serde_json::from_value::<RepeatabilityGateReceipt>(bad_digest).is_err());

        let mut bad_output = value.clone();
        bad_output["first"]["output"] = serde_json::json!("/tmp/a\n");
        assert!(serde_json::from_value::<RepeatabilityGateReceipt>(bad_output).is_err());

        let mut bad_facts_extra = value.clone();
        bad_facts_extra["second"]["unknown"] = serde_json::json!(1);
        assert!(serde_json::from_value::<RepeatabilityGateReceipt>(bad_facts_extra).is_err());

        let mut bad_operational = value.clone();
        bad_operational["first"]["operational_rounds"] = serde_json::json!(2);
        assert!(serde_json::from_value::<RepeatabilityGateReceipt>(bad_operational).is_err());

        let mut bad_unavailable = value;
        bad_unavailable["second"]["unavailable_rounds"] = serde_json::json!(2);
        assert!(serde_json::from_value::<RepeatabilityGateReceipt>(bad_unavailable).is_err());
    }
}
