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
use chaoscontrol_vmm::controller::DEFAULT_RANDOM_FAULTS;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Default scheduling quantum for repeatability gate runs.
pub const DEFAULT_GATE_QUANTUM: u64 = 100;

/// Default exploration mode for repeatability gate runs.
pub const DEFAULT_GATE_MODE: &str = "fault-schedule";

const fn default_quantum() -> u64 {
    DEFAULT_GATE_QUANTUM
}

fn default_mode() -> String {
    DEFAULT_GATE_MODE.to_string()
}

const fn default_random_faults() -> bool {
    DEFAULT_RANDOM_FAULTS
}

/// Gate receipt schema identifier.
pub const REPEATABILITY_GATE_SCHEMA: &str = "chaoscontrol.explorer-repeatability-gate.v1";

/// Non-claims retained on every gate receipt.
pub const NON_CLAIMS: [&str; 4] = [
    "The receipt compares two bounded runs of one recorded configuration.",
    "A match does not prove determinism for other seeds, hosts, kernels, or workloads.",
    "Rounds with watchdog firings, discarded branches, or failed branches are excluded.",
    "No coverage-completeness, correctness, replay, or release-eligibility claim follows.",
];

/// Bytes per MiB for guest memory size validation.
const BYTES_PER_MIB: usize = 1024 * 1024;

/// One bounded exploration configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GateConfig {
    /// Kernel path.
    pub kernel: String,
    /// Initrd path.
    pub initrd: String,
    /// Workload variant name (`none`, `premature_commit`, ...).
    pub workload: String,
    /// Extra guest cmdline, including any `raft_bug=` selector.
    pub extra_cmdline: String,
    /// Gate seed.
    pub seed: u64,
    /// Rounds per run.
    pub rounds: u64,
    /// Branches per round.
    pub branches: usize,
    /// Ticks per branch.
    pub ticks: u64,
    /// Bootstrap budget.
    pub bootstrap_budget: u64,
    /// VM count.
    pub vms: usize,
    /// Scheduling quantum (exits per VM per round).
    #[serde(default = "default_quantum")]
    pub quantum: u64,
    /// Exploration mode (`fault-schedule`, `input-tree`, or `hybrid`).
    #[serde(default = "default_mode")]
    pub mode: String,
    /// Inject seed-derived random faults in every branch in addition to its schedule.
    #[serde(default = "default_random_faults")]
    pub random_faults: bool,
    /// Optional guest memory size per VM in MiB (uses `run` default when `None`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_mb: Option<usize>,
    /// Optional maximum frontier size (uses `run` default when `None`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_frontier: Option<usize>,
}

/// Facts retained for one run of the gate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GateRunFacts {
    /// Output directory.
    pub output: String,
    /// BLAKE3 identity of the checkpoint bytes.
    pub checkpoint_digest: String,
    /// Rounds present in the checkpoint.
    pub rounds: usize,
    /// Branches recorded across rounds.
    pub branches: usize,
    /// Rounds excluded as operational.
    pub operational_rounds: usize,
    /// Rounds without branch digests.
    pub unavailable_rounds: usize,
}

/// Gate receipt binding both runs and the comparison verdict.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepeatabilityGateReceipt {
    /// Receipt schema identifier.
    pub schema: String,
    /// Recorded configuration.
    pub config: GateConfig,
    /// First run facts.
    pub first: GateRunFacts,
    /// Second run facts.
    pub second: GateRunFacts,
    /// Comparison verdict.
    pub verdict: RepeatabilityVerdict,
    /// Explicit boundaries.
    pub non_claims: Vec<String>,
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

fn run_facts(output: &Path, history: &[RoundHistory], digest: String) -> GateRunFacts {
    GateRunFacts {
        output: output.display().to_string(),
        checkpoint_digest: digest,
        rounds: history.len(),
        branches: history.iter().map(|round| round.branches_run).sum(),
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
    }
}

fn load(output: &Path) -> Result<(Vec<RoundHistory>, String), GateError> {
    let checkpoint_path = output.join("checkpoint.json");
    let checkpoint = load_checkpoint(&checkpoint_path)
        .map_err(|error| GateError::Checkpoint(error.to_string()))?;
    let bytes = read_checkpoint(&checkpoint_path)
        .map_err(|error| GateError::Checkpoint(error.to_string()))?;
    let digest = format!("b3:{}", blake3::hash(bytes.as_bytes()).to_hex());
    Ok((checkpoint.round_history.unwrap_or_default(), digest))
}

/// Validate optional `GateConfig` bounds before spawning explorer subprocesses.
pub fn validate_config(config: &GateConfig) -> Result<(), GateError> {
    if let Some(memory_mb) = config.memory_mb {
        if memory_mb == 0 {
            return Err(GateError::Run(
                "memory_mb must be at least 1 MiB".to_string(),
            ));
        }
        if memory_mb.checked_mul(BYTES_PER_MIB).is_none() {
            return Err(GateError::Run(format!(
                "memory_mb ({memory_mb}) overflows byte size"
            )));
        }
        if config.vms.checked_mul(memory_mb).is_none() {
            return Err(GateError::Run(format!(
                "aggregate VM memory ({} * {memory_mb} MiB) overflows",
                config.vms
            )));
        }
    }
    if let Some(max_frontier) = config.max_frontier {
        if max_frontier == 0 {
            return Err(GateError::Run(
                "max_frontier must be at least 1".to_string(),
            ));
        }
    }
    Ok(())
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
        .arg(&config.mode)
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
pub fn run_gate(
    explorer: &Path,
    config: &GateConfig,
    first_output: &Path,
    second_output: &Path,
) -> Result<RepeatabilityGateReceipt, GateError> {
    validate_config(config)?;
    run_once(explorer, config, first_output)?;
    run_once(explorer, config, second_output)?;
    let (first_history, first_digest) = load(first_output)?;
    let (second_history, second_digest) = load(second_output)?;
    let verdict = compare(&first_history, &second_history);
    Ok(RepeatabilityGateReceipt {
        schema: REPEATABILITY_GATE_SCHEMA.to_string(),
        config: config.clone(),
        first: run_facts(first_output, &first_history, first_digest),
        second: run_facts(second_output, &second_history, second_digest),
        verdict,
        non_claims: NON_CLAIMS
            .iter()
            .map(|claim| (*claim).to_string())
            .collect(),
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

/// Default output directories for one gate invocation.
pub fn default_outputs(root: &Path, workload: &str) -> (PathBuf, PathBuf) {
    (
        root.join(format!("{workload}-first")),
        root.join(format!("{workload}-second")),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn run_facts_account_for_rounds_and_exclusions() {
        let history = vec![
            history(1, &[1, 2], 0, 0),
            history(2, &[], 1, 0),
            history(3, &[3], 0, 2),
        ];
        let facts = run_facts(Path::new("/tmp/out"), &history, "b3:digest".to_string());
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
        let (first, second) = default_outputs(Path::new("/tmp/root"), "none");
        assert_eq!(first, PathBuf::from("/tmp/root/none-first"));
        assert_eq!(second, PathBuf::from("/tmp/root/none-second"));
    }

    fn sample_config() -> GateConfig {
        GateConfig {
            kernel: "kernel".into(),
            initrd: "initrd".into(),
            workload: "none".into(),
            extra_cmdline: String::new(),
            seed: 42,
            rounds: 1,
            branches: 1,
            ticks: 10,
            bootstrap_budget: 100,
            vms: 1,
            quantum: DEFAULT_GATE_QUANTUM,
            mode: DEFAULT_GATE_MODE.into(),
            random_faults: DEFAULT_RANDOM_FAULTS,
            memory_mb: None,
            max_frontier: None,
        }
    }

    #[test]
    fn gate_config_deserializes_legacy_and_full_json() {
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
        assert_eq!(legacy.quantum, 100);
        assert_eq!(legacy.mode, "fault-schedule");
        assert_eq!(legacy.random_faults, DEFAULT_RANDOM_FAULTS);
        assert_eq!(legacy.memory_mb, None);
        assert_eq!(legacy.max_frontier, None);

        let legacy_serialized =
            serde_json::to_value(&legacy).expect("legacy GateConfig must serialize");
        assert!(
            legacy_serialized.get("memory_mb").is_none(),
            "memory_mb must be omitted when None"
        );
        assert!(
            legacy_serialized.get("max_frontier").is_none(),
            "max_frontier must be omitted when None"
        );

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
            "max_frontier": 16
        }"#;
        let full: GateConfig =
            serde_json::from_str(full_json).expect("full GateConfig JSON must deserialize");
        assert_eq!(full.quantum, 250);
        assert_eq!(full.mode, "hybrid");
        assert!(!full.random_faults);
        assert_eq!(full.extra_cmdline, "raft_bug=none");
        assert_eq!(full.memory_mb, Some(512));
        assert_eq!(full.max_frontier, Some(16));

        let full_serialized = serde_json::to_value(&full).expect("full GateConfig must serialize");
        assert_eq!(full_serialized["memory_mb"], serde_json::json!(512));
        assert_eq!(full_serialized["max_frontier"], serde_json::json!(16));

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
    }

    #[test]
    fn command_passes_quantum_mode_random_faults_json_and_optional_extra_cmdline() {
        let mut config = sample_config();
        config.quantum = 250;
        config.mode = "hybrid".into();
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
        assert!(!args_without_extra.iter().any(|arg| arg == "--memory-mb"));
        assert!(!args_without_extra.iter().any(|arg| arg == "--max-frontier"));

        config.extra_cmdline = "raft_bug=fig8".into();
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

        config.memory_mb = Some(512);
        config.max_frontier = Some(16);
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
    }

    #[test]
    fn validate_config_rejects_zero_or_overflow_optional_bounds() {
        let mut config = sample_config();
        assert!(validate_config(&config).is_ok());

        config.memory_mb = Some(512);
        config.max_frontier = Some(16);
        assert!(validate_config(&config).is_ok());

        let mut zero_memory = sample_config();
        zero_memory.memory_mb = Some(0);
        assert!(validate_config(&zero_memory).is_err());

        let mut overflow_memory = sample_config();
        overflow_memory.memory_mb = Some(usize::MAX);
        assert!(validate_config(&overflow_memory).is_err());

        let mut zero_frontier = sample_config();
        zero_frontier.max_frontier = Some(0);
        assert!(validate_config(&zero_frontier).is_err());
    }

    #[test]
    fn receipt_round_trips_refuses_overwrite_and_encodes_match_verdict_shape() {
        let config = sample_config();
        let receipt = RepeatabilityGateReceipt {
            schema: REPEATABILITY_GATE_SCHEMA.to_string(),
            config,
            first: run_facts(
                Path::new("/tmp/a"),
                &[history(1, &[1], 0, 0)],
                "b3:a".into(),
            ),
            second: run_facts(
                Path::new("/tmp/b"),
                &[history(1, &[1], 0, 0)],
                "b3:b".into(),
            ),
            verdict: RepeatabilityVerdict::Match,
            non_claims: NON_CLAIMS
                .iter()
                .map(|claim| (*claim).to_string())
                .collect(),
        };
        // `RepeatabilityVerdict` is internally tagged with `#[serde(tag = "verdict", rename_all = "kebab-case")]`,
        // so `receipt.verdict` serializes as `{"verdict": "match"}`.
        let value = serde_json::to_value(&receipt).expect("serialize receipt to Value");
        assert_eq!(value["verdict"], serde_json::json!({ "verdict": "match" }));
        assert_eq!(value["config"]["quantum"], serde_json::json!(100));
        assert_eq!(value["config"]["mode"], serde_json::json!("fault-schedule"));
        assert_eq!(
            value["config"]["random_faults"],
            serde_json::json!(DEFAULT_RANDOM_FAULTS)
        );

        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("receipt.json");
        write_receipt(&path, &receipt).expect("receipt writes");
        assert!(write_receipt(&path, &receipt).is_err());
        let decoded: RepeatabilityGateReceipt =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(decoded, receipt);
    }
}
