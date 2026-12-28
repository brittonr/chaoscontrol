//! CLI binary for ChaosControl exploration engine.
//!
//! Runs coverage-guided exploration campaigns to discover bugs in distributed
//! systems running under ChaosControl VMM.
//!
//! # Usage
//!
//! ```bash
//! # Run exploration campaign
//! chaoscontrol-explore run --kernel vmlinux --initrd initrd.gz
//!
//! # Run with custom parameters
//! chaoscontrol-explore run --kernel vmlinux --vms 3 --rounds 200 --branches 16
//!
//! # Save results to directory (enables checkpointing)
//! chaoscontrol-explore run --kernel vmlinux --output results/
//!
//! # Resume from a previous session
//! chaoscontrol-explore resume --corpus results/
//!
//! # Resume with different kernel or more rounds
//! chaoscontrol-explore resume --corpus results/ --kernel vmlinux.new --rounds 500
//!
//! # Diagnostic rollback to the legacy frontier (default: campaign). Requires
//! # --output; outputs are marked release-ineligible and gates refuse them.
//! chaoscontrol-explore run --kernel vmlinux --output diag/ --frontier-policy legacy-diagnostic
//!
//! # Every branch injects seed-derived random faults by default; opt out
//! # explicitly. The checkpoint and every bug record the setting.
//! chaoscontrol-explore run --kernel vmlinux --random-faults false
//! ```
//!
//! `resume` and `campaign-resume` keep the policy recorded in the checkpoint or
//! `campaign_progress.json` (Campaign for files that predate the field) unless
//! `--frontier-policy` is given explicitly. A legacy-diagnostic checkpoint or
//! progress file resumes only with an explicit `--frontier-policy`.
//!
//! # Checkpointing
//!
//! When an `--output` directory is specified for the `run` command, the explorer
//! automatically saves a checkpoint after each round to `{output}/checkpoint.json`.
//! This allows exploration campaigns to be interrupted and resumed later.
//!
//! The checkpoint contains:
//! - Configuration (VMs, seed, rounds, etc.)
//! - Global coverage bitmap (64KB)
//! - Bugs found so far
//! - Progress counters (rounds completed, branches run)
//!
//! Note: The frontier (VM snapshots) is NOT saved, as it contains complex KVM state.
//! On resume, we re-bootstrap the VMs but carry forward the global coverage map,
//! so we don't re-explore known territory.

use chaoscontrol_explore::assertion_summary::AssertionSummaryV2;
use chaoscontrol_explore::assertion_summary_writer::write_assertion_summary;
use chaoscontrol_explore::campaign::{load_campaign_progress, CampaignConfig, CampaignRunner};
use chaoscontrol_explore::checkpoint::{
    export_checkpoint_bugs_with_filter, load_checkpoint, CheckpointBugExportFilter,
};
use chaoscontrol_explore::corpus::BugReport;
use chaoscontrol_explore::explorer::{Explorer, ExplorerConfig, FrontierPolicy};
use chaoscontrol_explore::minimizer::{MinimizeConfig, Minimizer};
use chaoscontrol_explore::mutator::MutationConfig;
use chaoscontrol_explore::report::{
    format_campaign_report, format_report, min_assertion_exercise_failures,
};
use chaoscontrol_explore::validated_config::{
    parse_scenario_family, Blake3Digest, Blake3Hex, CampaignSeedCount, DiskImagePath, GateMode,
    GuestExtraCmdline, MemoryMb, NonEmptyFilePath, PositiveU64, PositiveUsize, ValidatedSeedSet,
    WorkloadName,
};
#[cfg(test)]
use chaoscontrol_explore::validated_config::BYTES_PER_MIB;
use chaoscontrol_fault::scenario::ScenarioFamily;
use chaoscontrol_fault::schedule::FaultSchedule;
use chaoscontrol_protocol::COVERAGE_BITMAP_ADDR;
use chaoscontrol_vmm::controller::DEFAULT_RANDOM_FAULTS;
use chaoscontrol_vmm::scheduler::core::{BoundaryProfileId, ProgressBudget, ProgressMode};
use chaoscontrol_vmm::scheduler::SchedulingStrategy;
use chaoscontrol_vmm::vm::VmConfig;

#[derive(Debug, Clone, Default, clap::Args)]
struct SmpProgressArgs {
    /// Strict by default; coarse execution requires this explicit mode.
    #[arg(long, value_parser = ["exact-single-step", "kvm-debug-boundary"])]
    smp_progress_mode: Option<String>,
    /// Boundary units in the reviewed kvm-debug-exit-boundary-v1 profile.
    #[arg(long, requires = "smp_progress_mode", conflicts_with = "smp_instruction_quantum", value_parser = clap::value_parser!(u64).range(1..))]
    smp_boundary_quantum: Option<u64>,
    /// Required fresh coarse profile: hidden TSC, per-exit virtual time, and
    /// noapictimer/clocksource=jiffies/notsc. Conflicting clock arguments reject.
    #[arg(long, requires = "smp_progress_mode", conflicts_with = "smp_instruction_quantum", value_parser = ["kvm-debug-exit-boundary-v1"])]
    smp_boundary_profile: Option<String>,
    /// Retired instructions; this flag never selects or downgrades to coarse mode.
    #[arg(long, conflicts_with = "smp_boundary_quantum", value_parser = clap::value_parser!(u64).range(1..))]
    smp_instruction_quantum: Option<u64>,
}

// r[impl chaoscontrol.kvm_debug_boundary.admission]
impl SmpProgressArgs {
    fn resolve(&self) -> Result<(ProgressMode, ProgressBudget), String> {
        match self.smp_progress_mode.as_deref() {
            Some("kvm-debug-boundary") => {
                if self.smp_instruction_quantum.is_some() {
                    return Err("instruction quantum is strict-only".into());
                }
                if self.smp_boundary_profile.as_deref() != Some("kvm-debug-exit-boundary-v1") {
                    return Err("coarse execution requires --smp-boundary-profile kvm-debug-exit-boundary-v1".into());
                }
                let count = self
                    .smp_boundary_quantum
                    .ok_or("coarse execution requires --smp-boundary-quantum")?;
                if count == 0 {
                    return Err("boundary quantum must be positive".into());
                }
                Ok((
                    ProgressMode::KvmDebugBoundary,
                    ProgressBudget::KvmBoundaries {
                        profile_id: BoundaryProfileId::KvmDebugExitBoundaryV1,
                        count,
                    },
                ))
            }
            Some("exact-single-step") | None => {
                if self.smp_boundary_quantum.is_some() || self.smp_boundary_profile.is_some() {
                    return Err("boundary quantum requires explicit kvm-debug-boundary mode".into());
                }
                let budget = self
                    .smp_instruction_quantum
                    .map(ProgressBudget::Instructions)
                    .unwrap_or(ProgressBudget::Instructions(
                        chaoscontrol_vmm::scheduler::DEFAULT_SMP_INSTRUCTION_QUANTUM,
                    ));
                if budget.count() == 0 {
                    return Err("instruction quantum must be positive".into());
                }
                Ok((ProgressMode::ExactSingleStep, budget))
            }
            Some(_) => Err("unsupported SMP progress mode".into()),
        }
    }

    fn authorize_retained(&self, vm: &VmConfig) -> Result<(), String> {
        let mode = match self.smp_progress_mode.as_deref() {
            Some("kvm-debug-boundary") => ProgressMode::KvmDebugBoundary,
            Some("exact-single-step") | None => ProgressMode::ExactSingleStep,
            Some(_) => return Err("unsupported SMP progress mode".into()),
        };
        let matches = match (mode, vm.smp_progress_budget) {
            (
                ProgressMode::KvmDebugBoundary,
                ProgressBudget::KvmBoundaries { count, profile_id },
            ) => {
                self.smp_instruction_quantum.is_none()
                    && self
                        .smp_boundary_profile
                        .as_deref()
                        .is_none_or(|name| name == profile_id.name())
                    && self
                        .smp_boundary_quantum
                        .is_none_or(|requested| requested == count)
            }
            (ProgressMode::ExactSingleStep, ProgressBudget::Instructions(count)) => {
                self.smp_boundary_quantum.is_none()
                    && self.smp_boundary_profile.is_none()
                    && self
                        .smp_instruction_quantum
                        .is_none_or(|requested| requested == count)
            }
            _ => false,
        };
        if mode != vm.smp_progress_mode || !matches {
            return Err("explicit progress mode/units/budget must match retained execution configuration; overrides are forbidden".into());
        }
        Ok(())
    }

    fn resolve_or_exit(&self, vcpus: usize) -> (ProgressMode, ProgressBudget) {
        self.resolve()
            .and_then(|selection| {
                if selection.0 == ProgressMode::KvmDebugBoundary && vcpus < 2 {
                    return Err("coarse SMP execution requires at least two vCPUs".into());
                }
                Ok(selection)
            })
            .unwrap_or_else(|error| {
                eprintln!("Error: {error}");
                std::process::exit(EXIT_ERROR);
            })
    }
}

fn scheduling_strategy(name: &str, budget: ProgressBudget) -> SchedulingStrategy {
    match name {
        "round-robin" | "rr" => SchedulingStrategy::RoundRobin,
        "randomized" | "rand" => SchedulingStrategy::Randomized {
            min_budget: budget.with_count((budget.count() / 2).max(1)),
            max_budget: budget.with_count(budget.count().saturating_mul(2).max(2)),
        },
        _ => {
            eprintln!("Error: unknown scheduling strategy '{name}'");
            std::process::exit(EXIT_ERROR);
        }
    }
}

const KVM_BOUNDARY_ENTRY_WATCHDOG_MICROSECONDS: u64 = 250_000;
const KVM_BOUNDARY_SCHEDULE_JOURNAL_LIMIT: usize = 65_536;

fn apply_declared_smp_profile(vm: &mut VmConfig) {
    if let ProgressBudget::KvmBoundaries { profile_id, .. } = vm.smp_progress_budget {
        vm.smp_entry_watchdog_microseconds = KVM_BOUNDARY_ENTRY_WATCHDOG_MICROSECONDS;
        vm.smp_schedule_journal_limit = KVM_BOUNDARY_SCHEDULE_JOURNAL_LIMIT;
        if let Err(error) = vm.apply_kvm_debug_boundary_profile(profile_id) {
            eprintln!("Error: {error}");
            std::process::exit(EXIT_ERROR);
        }
    }
}
use clap::{ArgAction, Parser, Subcommand};
use std::fs;
use std::path::Path;
use std::str::FromStr;

const EXIT_ERROR: i32 = chaoscontrol_explore::outcomes::ExplorerOutcome::Failure.exit_status();
const EXIT_BUGS_FOUND: i32 =
    chaoscontrol_explore::outcomes::ExplorerOutcome::BugsFound.exit_status();
const ENABLED_SCHEDULE_MUTATION_RATIO: f64 = 1.0;

fn mutation_config(schedule_diversity: bool, progress_budget: ProgressBudget) -> MutationConfig {
    MutationConfig {
        schedule_mutation_ratio: if schedule_diversity {
            ENABLED_SCHEDULE_MUTATION_RATIO
        } else {
            0.0
        },
        base_progress_budget: progress_budget,
        ..MutationConfig::default()
    }
}

#[derive(Parser)]
#[command(name = "chaoscontrol-explore")]
#[command(about = "Coverage-guided exploration for ChaosControl VMM")]
#[command(version)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Run an exploration campaign.
    ///
    /// Exit statuses: 0 clean, 1 bugs found, 2 operational failure,
    /// 3 assertion-exercise floor failure..
    Run {
        /// Path to kernel (vmlinux or bzImage).
        #[arg(short, long)]
        kernel: String,

        /// Path to initrd (optional).
        #[arg(short, long)]
        initrd: Option<String>,

        /// Random seed for reproducibility.
        #[arg(short, long, default_value = "42")]
        seed: u64,

        /// Number of VMs per simulation.
        #[arg(short, long, default_value = "2")]
        vms: PositiveUsize,

        /// Total exploration rounds.
        #[arg(short, long, default_value = "100")]
        rounds: PositiveU64,

        /// Branch factor (variants per round).
        #[arg(short, long, default_value = "8")]
        branches: PositiveUsize,

        /// Ticks per branch (ticks_per_branch).
        #[arg(short, long, default_value = "1000")]
        ticks: PositiveU64,

        /// Scheduling quantum (exits per VM per round).
        #[arg(short, long, default_value = "100")]
        quantum: PositiveU64,

        /// Number of vCPUs per VM (1 = single-CPU, 2+ = SMP).
        #[arg(long, default_value = "1")]
        vcpus: PositiveUsize,

        #[command(flatten)]
        smp_progress: SmpProgressArgs,

        /// Scheduling strategy for SMP: "round-robin" or "randomized".
        #[arg(long, default_value = "round-robin")]
        scheduling: String,

        /// Max frontier size.
        #[arg(short, long, default_value = "50")]
        max_frontier: PositiveUsize,

        /// Output directory for reports and bug artifacts.
        #[arg(short, long)]
        output: Option<String>,

        /// Path to a disk image file for the virtio-blk device.
        ///
        /// When provided, each VM's block device is loaded from this file.
        /// The file is read once; copy-on-write makes snapshots cheap.
        #[arg(long)]
        disk_image: Option<String>,

        /// Extra kernel command line parameters (appended to defaults).
        ///
        /// Example: --extra-cmdline "raft_bug=fig8"
        #[arg(long)]
        extra_cmdline: Option<String>,

        /// Exploration mode: "fault-schedule", "input-tree", or "hybrid".
        ///
        /// fault-schedule: mutate fault schedules (original mode).
        /// input-tree:     branch at random_choice_index() decision points.
        /// hybrid:         alternate between both strategies.
        #[arg(long, value_enum, default_value_t = GateMode::FaultSchedule)]
        mode: GateMode,

        /// Bootstrap tick budget (kernel boot + guest init).
        /// Exploration waits for setup_complete or this limit.
        #[arg(long, default_value = "10000")]
        bootstrap_budget: PositiveU64,

        /// Directory for determinism log files.
        ///
        /// When set, each VM writes a binary .dlog file per run.
        /// Use `chaoscontrol-replay dlog diff` to compare two runs.
        #[arg(long)]
        dlog: Option<String>,

        /// Emit a full RegisterDump dlog record every N exits.
        /// 0 (default) disables register dumps.
        #[arg(long, default_value = "0")]
        dlog_register_interval: u64,

        /// Hash guest memory pages at snapshot boundaries and emit
        /// MemoryHash dlog records.
        #[arg(long)]
        dlog_memory_hash: bool,

        /// Number of parallel worker threads for branch execution.
        ///
        /// 1 (default): sequential, identical to previous behavior.
        /// N > 1: N workers run branches in parallel.
        /// 0: auto-detect based on available cores.
        #[arg(short = 'w', long, default_value = "1")]
        workers: usize,

        /// Rare-edge threshold: global hit count at or below which an edge is "rare".
        #[arg(long, default_value = "3")]
        rare_edge_threshold: u8,

        /// Score multiplier per rare edge in frontier prioritization.
        #[arg(long, default_value = "5.0")]
        rare_edge_weight: f64,

        /// Stale rounds before havoc mutations activate (0 = auto: stale_round_limit/2).
        #[arg(long, default_value = "0")]
        havoc_after_stale: u64,

        /// Havoc mutation count range (min,max).
        #[arg(long, default_value = "4,16", value_delimiter = ',')]
        havoc_mutations: Vec<u32>,

        /// Stop after N consecutive rounds with no new edges or bugs (0 = never).
        #[arg(long, default_value = "10")]
        stale_round_limit: u64,

        /// Refuse to start if estimated VM memory exceeds 80% of available RAM.
        #[arg(long)]
        strict_memory: bool,

        /// Guest memory size per VM in MiB.
        #[arg(long, default_value_t = MemoryMb::DEFAULT)]
        memory_mb: MemoryMb,

        /// Run delta-debugging minimizer on each bug after exploration.
        #[arg(long)]
        auto_minimize: bool,

        /// Enable the live web dashboard.
        #[arg(long)]
        dashboard: bool,

        /// Dashboard port (default: 8080).
        #[arg(long, default_value = "8080")]
        dashboard_port: u16,

        /// Dashboard bind host (default: 127.0.0.1, loopback only).
        /// The dashboard has no authentication; bind beyond loopback only
        /// on trusted networks.
        #[arg(long, default_value = "127.0.0.1")]
        dashboard_host: String,

        /// Named helical scenario family. Generates a rotating multi-phase
        /// fault schedule instead of random mutations.
        ///
        /// Built-in families:
        ///   network-ring         Rotating partitions and restarts
        ///   volatile-write-ring  Rotating DiskFsyncLie + kill/restart cycles
        ///   degraded-io-ring     Rotating DiskSlow/DiskPartialRead + restarts
        #[arg(long)]
        scenario: Option<String>,

        /// Phase duration in virtual nanoseconds for helical scenarios.
        #[arg(long, default_value = "1000")]
        scenario_phase_ticks: u64,

        /// Number of helical turns (one turn = one target rotation).
        #[arg(long, default_value = "6")]
        scenario_turns: usize,

        /// Minimum exercised assertions required per guest/category group.
        /// Exits with status 3 after writing artifacts when any group is below the floor.
        #[arg(long, default_value = "0")]
        min_assertion_exercise: usize,

        /// Emit one JSON metrics line after each completed round.
        #[arg(long)]
        emit_metrics: bool,

        /// Write JSON metrics lines to this file instead of stderr.
        #[arg(long)]
        metrics_file: Option<String>,

        /// Frontier policy: "campaign" (default) or the explicit diagnostic
        /// rollback "legacy-diagnostic" (requires --output; its outputs are
        /// never release eligible).
        #[arg(long, default_value_t = FrontierPolicy::default(), value_parser = FrontierPolicy::from_str)]
        frontier_policy: FrontierPolicy,

        /// Inject seed-derived random faults in every branch in addition to
        /// its schedule. Defaults to true; `--random-faults false` is the
        /// explicit opt-out. The checkpoint and every bug record the value.
        #[arg(long, default_value_t = DEFAULT_RANDOM_FAULTS, action = ArgAction::Set)]
        random_faults: bool,

        /// Emit a machine-readable JSON run summary (`chaoscontrol.run-summary.v1`)
        /// on stdout instead of the human-readable report.
        #[arg(long)]
        json: bool,
    },

    /// Minimize a bug-triggering fault schedule.
    ///
    /// Takes a bug report from a previous exploration run and produces
    /// the smallest fault schedule that still triggers the same failure.
    Minimize {
        /// Path to kernel (vmlinux).
        #[arg(short, long)]
        kernel: String,

        /// Path to initrd (optional).
        #[arg(short, long)]
        initrd: Option<String>,

        /// Path to the bug report file (from exploration output).
        #[arg(short, long)]
        bug: String,

        /// Random seed (must match exploration run).
        #[arg(short, long, default_value = "42")]
        seed: u64,

        /// Number of VMs.
        #[arg(short, long, default_value = "2")]
        vms: PositiveUsize,

        /// Ticks per branch.
        #[arg(short, long, default_value = "1000")]
        ticks: PositiveU64,

        /// Scheduling quantum.
        #[arg(short, long, default_value = "100")]
        quantum: PositiveU64,

        /// Number of vCPUs per VM.
        #[arg(long, default_value = "1")]
        vcpus: PositiveUsize,

        #[command(flatten)]
        smp_progress: SmpProgressArgs,

        /// Scheduling strategy: "round-robin" or "randomized".
        #[arg(long, default_value = "round-robin")]
        scheduling: String,

        /// Path to disk image (optional).
        #[arg(long)]
        disk_image: Option<String>,

        /// Extra kernel command line parameters.
        #[arg(long)]
        extra_cmdline: Option<String>,

        /// Bootstrap tick budget.
        #[arg(long, default_value = "10000")]
        bootstrap_budget: PositiveU64,

        /// Guest memory size per VM in MiB.
        #[arg(long, default_value_t = MemoryMb::DEFAULT)]
        memory_mb: MemoryMb,

        /// Output file for minimized schedule.
        #[arg(short, long)]
        output: Option<String>,
    },

    /// Reproduce a bug from a bug report file.
    ///
    /// Boots the simulation, applies the fault schedule from the bug report,
    /// runs for the configured ticks, and reports whether the assertion fails.
    /// Use this to verify a bug after minimization or on a different host.
    Reproduce {
        /// Path to kernel (vmlinux).
        #[arg(short, long)]
        kernel: String,

        /// Path to initrd (optional).
        #[arg(short, long)]
        initrd: Option<String>,

        /// Path to the bug report file (JSON).
        #[arg(short, long)]
        bug: String,

        /// Random seed (must match exploration run).
        #[arg(short, long, default_value = "42")]
        seed: u64,

        /// Number of VMs.
        #[arg(short, long, default_value = "2")]
        vms: PositiveUsize,

        /// Ticks to run after bootstrap.
        #[arg(short, long, default_value = "1000")]
        ticks: u64,

        /// Scheduling quantum.
        #[arg(short, long, default_value = "100")]
        quantum: PositiveU64,

        /// Number of vCPUs per VM.
        #[arg(long, default_value = "1")]
        vcpus: PositiveUsize,

        #[command(flatten)]
        smp_progress: SmpProgressArgs,

        /// Scheduling strategy: "round-robin" or "randomized".
        #[arg(long, default_value = "round-robin")]
        scheduling: String,

        /// Path to disk image (optional).
        #[arg(long)]
        disk_image: Option<String>,

        /// Extra kernel command line parameters.
        #[arg(long)]
        extra_cmdline: Option<String>,

        /// Bootstrap tick budget.
        #[arg(long, default_value = "10000")]
        bootstrap_budget: PositiveU64,

        /// Guest memory size per VM in MiB.
        #[arg(long, default_value_t = MemoryMb::DEFAULT)]
        memory_mb: MemoryMb,

        /// Show serial output from each VM.
        #[arg(long)]
        serial: bool,

        /// Write machine-readable replay verdict JSON to this path.
        #[arg(long)]
        verdict_output: Option<String>,

        /// Retain an exact fresh continuation; the directory must not exist.
        #[arg(long, requires_all = ["debug_recording_profile", "debug_recording_checkpoint_interval"])]
        debug_recording_output: Option<String>,

        /// Reviewed finite recording limits profile (exact-local-v1).
        #[arg(long, requires = "debug_recording_output", value_parser = [chaoscontrol_replay::session::SESSION_LIMITS_PROFILE])]
        debug_recording_profile: Option<String>,

        /// Capture a checkpoint every this many continuation ticks.
        #[arg(long, requires = "debug_recording_output")]
        debug_recording_checkpoint_interval: Option<PositiveU64>,
    },

    /// Run a multi-seed campaign.
    ///
    /// Launches N independent explorations with different seeds in parallel,
    /// then aggregates bugs, coverage, and assertion verdicts into a unified
    /// report. Each seed runs in its own thread with its own KVM VMs.
    ///
    /// Exit statuses: 0 clean, 1 bugs found, 2 operational failure,
    /// 3 assertion-exercise floor failure.
    Campaign {
        /// Path to kernel (vmlinux or bzImage).
        #[arg(short, long)]
        kernel: String,

        /// Path to initrd (optional).
        #[arg(short, long)]
        initrd: Option<String>,

        /// Base random seed. Seeds are base, base+1, ..., base+N-1.
        #[arg(short, long, default_value = "42")]
        seed: u64,

        /// Number of VMs per simulation.
        #[arg(short, long, default_value = "2")]
        vms: PositiveUsize,

        /// Total exploration rounds per seed.
        #[arg(short, long, default_value = "100")]
        rounds: PositiveU64,

        /// Branch factor (variants per round).
        #[arg(short, long, default_value = "8")]
        branches: PositiveUsize,

        /// Ticks per branch.
        #[arg(short, long, default_value = "1000")]
        ticks: PositiveU64,

        /// Scheduling quantum (exits per VM per round).
        #[arg(short, long, default_value = "100")]
        quantum: PositiveU64,

        /// Number of vCPUs per VM.
        #[arg(long, default_value = "1")]
        vcpus: PositiveUsize,

        #[command(flatten)]
        smp_progress: SmpProgressArgs,

        /// Scheduling strategy: "round-robin" or "randomized".
        #[arg(long, default_value = "round-robin")]
        scheduling: String,

        /// Max frontier size.
        #[arg(short, long, default_value = "50")]
        max_frontier: PositiveUsize,

        /// Output directory for reports and per-seed artifacts (required).
        #[arg(short, long)]
        output: String,

        /// Path to a disk image file for the virtio-blk device.
        #[arg(long)]
        disk_image: Option<String>,

        /// Extra kernel command line parameters.
        #[arg(long)]
        extra_cmdline: Option<String>,

        /// Exploration mode: "fault-schedule", "input-tree", or "hybrid".
        #[arg(long, value_enum, default_value_t = GateMode::FaultSchedule)]
        mode: GateMode,

        /// Bootstrap tick budget.
        #[arg(long, default_value = "10000")]
        bootstrap_budget: PositiveU64,

        /// Number of seeds to run in parallel (1..=1024).
        #[arg(long, default_value = "4")]
        campaign_seeds: CampaignSeedCount,

        /// Explicit comma-separated seed list (overrides --seed + --campaign-seeds).
        #[arg(long)]
        seeds: Option<ValidatedSeedSet>,

        /// Parallel workers per seed (legacy, use --workers-per-seed).
        #[arg(short = 'w', long, default_value = "1")]
        workers: usize,

        /// Workers per seed (0 = auto: cores / (seeds × VMs)).
        #[arg(long, default_value = "0")]
        workers_per_seed: usize,

        /// Rare-edge threshold: global hit count at or below which an edge is "rare".
        #[arg(long, default_value = "3")]
        rare_edge_threshold: u8,

        /// Score multiplier per rare edge in frontier prioritization.
        #[arg(long, default_value = "5.0")]
        rare_edge_weight: f64,

        /// Stale rounds before havoc mutations activate (0 = auto: stale_round_limit/2).
        #[arg(long, default_value = "0")]
        havoc_after_stale: u64,

        /// Havoc mutation count range (min,max).
        #[arg(long, default_value = "4,16", value_delimiter = ',')]
        havoc_mutations: Vec<u32>,

        /// Stop after N consecutive rounds with no new edges or bugs (0 = never).
        #[arg(long, default_value = "10")]
        stale_round_limit: u64,

        /// Refuse to start if estimated VM memory exceeds 80% of available RAM.
        #[arg(long)]
        strict_memory: bool,

        /// Guest memory size per VM in MiB.
        #[arg(long, default_value_t = MemoryMb::DEFAULT)]
        memory_mb: MemoryMb,

        /// Run delta-debugging minimizer on each bug after campaign.
        #[arg(long)]
        auto_minimize: bool,

        /// Enable the live web dashboard.
        #[arg(long)]
        dashboard: bool,

        /// Dashboard port (default: 8080).
        #[arg(long, default_value = "8080")]
        dashboard_port: u16,

        /// Dashboard bind host (default: 127.0.0.1, loopback only).
        /// The dashboard has no authentication; bind beyond loopback only
        /// on trusted networks.
        #[arg(long, default_value = "127.0.0.1")]
        dashboard_host: String,

        /// Named helical scenario family.
        #[arg(long)]
        scenario: Option<String>,

        /// Phase duration in virtual nanoseconds for helical scenarios.
        #[arg(long, default_value = "1000")]
        scenario_phase_ticks: u64,

        /// Number of helical turns.
        #[arg(long, default_value = "6")]
        scenario_turns: usize,

        /// Minimum exercised assertions required per guest/category group.
        /// Exits with status 3 after writing artifacts when any group is below the floor.
        #[arg(long, default_value = "0")]
        min_assertion_exercise: usize,

        /// Frontier policy for every seed: "campaign" (default) or the explicit
        /// diagnostic rollback "legacy-diagnostic" (never release eligible).
        #[arg(long, default_value_t = FrontierPolicy::default(), value_parser = FrontierPolicy::from_str)]
        frontier_policy: FrontierPolicy,

        /// Inject seed-derived random faults in every seed's branches in
        /// addition to their schedules. Defaults to true; `--random-faults
        /// false` is the explicit opt-out. Progress, checkpoints, and bugs
        /// record the value.
        #[arg(long, default_value_t = DEFAULT_RANDOM_FAULTS, action = ArgAction::Set)]
        random_faults: bool,

        /// Emit a machine-readable JSON campaign summary (`chaoscontrol.campaign-summary.v1`)
        /// on stdout instead of the human-readable report.
        #[arg(long)]
        json: bool,
    },

    /// Resume a multi-seed campaign from checkpoint.
    ///
    /// Reads campaign_progress.json, skips completed seeds,
    /// runs remaining seeds, then aggregates a final report.
    ///
    /// Exit statuses: 0 clean, 1 bugs found, 2 operational failure,
    /// 3 assertion-exercise floor failure.
    CampaignResume {
        /// Path to campaign output directory (containing campaign_progress.json).
        #[arg(short, long)]
        corpus: String,

        /// Override max rounds per seed.
        #[arg(short, long)]
        rounds: Option<u64>,

        /// Frontier policy for the remaining seeds: "campaign" or
        /// "legacy-diagnostic". An explicit value wins; otherwise the policy
        /// recorded in campaign_progress.json is used (Campaign for pre-policy
        /// progress files). Legacy-diagnostic progress requires this flag.
        #[arg(long, value_parser = FrontierPolicy::from_str)]
        frontier_policy: Option<FrontierPolicy>,

        #[command(flatten)]
        smp_progress: SmpProgressArgs,

        /// Emit a machine-readable JSON campaign summary (`chaoscontrol.campaign-summary.v1`)
        /// on stdout instead of the human-readable report.
        #[arg(long)]
        json: bool,
    },

    /// Resume from saved checkpoint.
    Resume {
        /// Path to corpus directory (containing checkpoint.json).
        #[arg(short, long)]
        corpus: String,

        /// Override kernel path (if different from checkpoint).
        #[arg(short, long)]
        kernel: Option<String>,

        /// Override initrd path (if different from checkpoint).
        #[arg(short, long)]
        initrd: Option<String>,

        /// Override max rounds (continue for more rounds).
        #[arg(short, long)]
        rounds: Option<u64>,

        /// Enable the live web dashboard.
        #[arg(long)]
        dashboard: bool,

        /// Dashboard port (default: 8080).
        #[arg(long, default_value = "8080")]
        dashboard_port: u16,

        /// Dashboard bind host (default: 127.0.0.1, loopback only).
        /// The dashboard has no authentication; bind beyond loopback only
        /// on trusted networks.
        #[arg(long, default_value = "127.0.0.1")]
        dashboard_host: String,

        /// Frontier policy for the resumed rounds: "campaign" or
        /// "legacy-diagnostic". An explicit value wins; otherwise the
        /// checkpoint's recorded policy is used (Campaign for pre-policy
        /// checkpoints). Legacy-diagnostic checkpoints require this flag.
        #[arg(long, value_parser = FrontierPolicy::from_str)]
        frontier_policy: Option<FrontierPolicy>,

        #[command(flatten)]
        smp_progress: SmpProgressArgs,
    },

    /// Export checkpoint-held bugs as standalone bug_N.json artifacts.
    ///
    /// This finalizes interrupted runs whose `checkpoint.json` contains bugs
    /// before the normal end-of-run artifact writer emitted bug files.
    ExportBugs {
        /// Path to checkpoint.json.
        #[arg(short, long)]
        checkpoint: String,

        /// Output directory for bug_N.json artifacts (defaults to checkpoint parent).
        #[arg(short, long)]
        output: Option<String>,

        /// Refuse to overwrite existing bug_N.json files.
        #[arg(long)]
        no_overwrite: bool,

        /// Export only bugs with this assertion id.
        #[arg(long)]
        assertion_id: Option<u64>,

        /// Export only bugs whose replay parent depth is at least this value.
        #[arg(long)]
        min_replay_parent_depth: Option<u32>,

        /// Export only bugs whose stored failure dedup key equals this value.
        #[arg(long)]
        dedup_key: Option<u64>,

        /// Stop after writing this many matching bug artifacts.
        #[arg(long)]
        max_bugs: Option<usize>,
    },

    /// List admitted checkpoint-held bugs as JSON without writing artifacts.
    ListBugs {
        /// Path to checkpoint.json.
        #[arg(short, long)]
        checkpoint: String,

        /// Only bugs with this assertion id.
        #[arg(long)]
        assertion_id: Option<u64>,

        /// Only bugs with this stored failure dedup key.
        #[arg(long)]
        dedup_key: Option<u64>,

        /// Only bugs at or after this tick.
        #[arg(long)]
        min_tick: Option<u64>,

        /// Only bugs at or before this tick.
        #[arg(long)]
        max_tick: Option<u64>,

        /// Only bugs whose runtime owner scope includes this process instance.
        #[arg(long)]
        process_instance: Option<String>,

        /// Only bugs carrying an admitted assertion identity.
        #[arg(long)]
        require_assertion_identity: bool,

        /// Only bugs whose admitted assertion fingerprint matches this lower-hex value.
        #[arg(long)]
        assertion_fingerprint: Option<String>,

        /// Write JSON to this path instead of stdout.
        #[arg(short, long)]
        output: Option<String>,
    },

    /// Inspect exactly one checkpoint-held bug as versioned read-only JSON.
    InspectBug {
        /// Path to checkpoint.json.
        #[arg(short, long)]
        checkpoint: String,

        /// Checkpoint bug index (matches bug_N.json).
        #[arg(long, conflicts_with = "dedup_key")]
        index: Option<usize>,

        /// Stored failure dedup key.
        #[arg(long)]
        dedup_key: Option<u64>,

        /// Exact admitted assertion fingerprint (lower hex).
        #[arg(long)]
        assertion_fingerprint: Option<String>,

        /// Write JSON to this path instead of stdout.
        #[arg(short, long)]
        output: Option<String>,
    },

    /// Emit a read-only restore plan for one checkpoint failure.
    RestorePlan {
        /// Path to checkpoint.json.
        #[arg(short, long)]
        checkpoint: String,

        /// Checkpoint bug index (matches bug_N.json).
        #[arg(long, conflicts_with = "dedup_key")]
        index: Option<usize>,

        /// Stored failure dedup key.
        #[arg(long)]
        dedup_key: Option<u64>,

        /// Verify the snapshot artifact digest and depth (decodes bytes).
        #[arg(long)]
        verify_snapshot: bool,

        /// Write JSON to this path instead of stdout.
        #[arg(short, long)]
        output: Option<String>,
    },

    /// Restore a failure's parent snapshot in fresh VMs and report live state.
    RestoreProbe {
        /// Path to checkpoint.json.
        #[arg(short, long)]
        checkpoint: String,

        /// Checkpoint bug index (matches bug_N.json).
        #[arg(long, conflicts_with = "dedup_key")]
        index: Option<usize>,

        /// Stored failure dedup key.
        #[arg(long)]
        dedup_key: Option<u64>,

        /// Exact admitted assertion fingerprint (lower hex).
        #[arg(long)]
        assertion_fingerprint: Option<String>,

        /// Bounded scheduling rounds to seek forward after restore (capped at 1000).
        #[arg(long, default_value = "0", conflicts_with = "until_tick")]
        rounds: u64,

        /// Seek forward until this simulation tick is reached (capped at 1000 rounds).
        #[arg(long)]
        until_tick: Option<u64>,

        /// Guest physical address for the read-only memory probe.
        #[arg(long, default_value_t = 0x1000)]
        memory_address: u64,

        /// Memory probe length in bytes (1-4096).
        #[arg(long, default_value_t = 16)]
        memory_length: usize,

        /// Serial output tail bytes per VM (0 disables, max 4096).
        #[arg(long, default_value_t = 0)]
        serial_bytes: usize,

        /// Target VM for the diagnostic intervention (default 0).
        #[arg(long, default_value_t = 0)]
        vm_index: usize,

        /// Target vCPU for register intervention and expectation (default 0).
        #[arg(long, default_value_t = 0)]
        vcpu: usize,

        /// Diagnostic register intervention on the disposable branch, e.g. rax=0x2a.
        #[arg(long)]
        set_register: Option<String>,

        /// Require the selected VM's register to equal this value after the seek.
        #[arg(long)]
        expect_register: Option<String>,

        /// Repeat the restore+seek and report trace drift (1-3, default 1).
        #[arg(long, default_value_t = 1)]
        repeat: u64,

        /// Candidate source revision to bind into the receipt.
        #[arg(long)]
        candidate_revision: Option<String>,

        /// Write a candidate-validation receipt to this path.
        #[arg(long)]
        receipt: Option<String>,

        /// Link one diagnostic receipt file into the candidate receipt (repeatable).
        #[arg(long = "diagnostic-receipt")]
        diagnostic_receipt: Vec<String>,

        /// Write JSON to this path instead of stdout.
        #[arg(short, long)]
        output: Option<String>,

        #[command(flatten)]
        smp_progress: SmpProgressArgs,
    },

    /// List unique replay-parent snapshot references without reading artifacts.
    ListSnapshots {
        /// Path to checkpoint.json.
        #[arg(short, long)]
        checkpoint: String,

        /// Write JSON to this path instead of stdout.
        #[arg(short, long)]
        output: Option<String>,
    },

    /// Decode and summarize the replay parent snapshot of one checkpoint failure.
    InspectSnapshot {
        /// Path to checkpoint.json.
        #[arg(short, long)]
        checkpoint: String,

        /// Checkpoint bug index (matches bug_N.json).
        #[arg(long, conflicts_with = "dedup_key")]
        index: Option<usize>,

        /// Stored failure dedup key.
        #[arg(long)]
        dedup_key: Option<u64>,

        /// Write JSON to this path instead of stdout.
        #[arg(short, long)]
        output: Option<String>,
    },

    /// Bind one checkpoint-held failure to a stable read-only moment reference.
    BindMoment {
        /// Path to checkpoint.json.
        #[arg(short, long)]
        checkpoint: String,

        /// Checkpoint bug index (matches bug_N.json).
        #[arg(long, conflicts_with = "dedup_key")]
        index: Option<usize>,

        /// Stored failure dedup key.
        #[arg(long)]
        dedup_key: Option<u64>,

        /// Exact admitted assertion fingerprint (lower hex).
        #[arg(long)]
        assertion_fingerprint: Option<String>,

        /// Require this recorded failure tick.
        #[arg(long)]
        tick: Option<u64>,

        /// Write JSON to this path instead of stdout.
        #[arg(short, long)]
        output: Option<String>,
    },

    /// Run a fresh bounded validation campaign for candidate artifacts.
    ValidateCandidate {
        /// Original failure checkpoint.
        #[arg(long)]
        checkpoint: String,

        /// Original failure bug index.
        #[arg(long, conflicts_with = "dedup_key")]
        index: Option<usize>,

        /// Original failure dedup key.
        #[arg(long)]
        dedup_key: Option<u64>,

        /// Candidate kernel path.
        #[arg(long)]
        kernel: String,

        /// Candidate initrd path.
        #[arg(long)]
        initrd: Option<String>,

        /// Candidate disk image path.
        #[arg(long)]
        disk_image: Option<String>,

        /// Extra guest cmdline for the fresh run.
        #[arg(long)]
        extra_cmdline: Option<String>,

        /// Fresh-run seed.
        #[arg(long, default_value_t = 1)]
        seed: u64,

        /// Fresh-run rounds (bounded by the receipt profile).
        #[arg(long, default_value_t = 1)]
        rounds: u64,

        /// Fresh-run ticks per branch.
        #[arg(long, default_value_t = 100)]
        ticks: u64,

        /// Fresh-run vCPUs per VM.
        #[arg(long, default_value_t = 1)]
        vcpus: usize,

        #[command(flatten)]
        smp_progress: SmpProgressArgs,

        /// Fresh-run output directory.
        #[arg(long)]
        run_output: String,

        /// Write the candidate-validation receipt to this path.
        #[arg(long)]
        receipt: String,
    },

    /// Emit content identities for candidate guest artifacts.
    CandidateIdentity {
        /// Candidate kernel path.
        #[arg(long)]
        kernel: String,

        /// Candidate initrd path.
        #[arg(long)]
        initrd: Option<String>,

        /// Candidate disk image path.
        #[arg(long)]
        disk_image: Option<String>,

        /// Write JSON to this path instead of stdout.
        #[arg(short, long)]
        output: Option<String>,
    },

    /// Validate a retained checkpoint and its referenced snapshot artifacts.
    VerifyCheckpoint {
        /// Path to checkpoint.json.
        #[arg(short, long)]
        checkpoint: String,

        /// Require this exact checkpoint digest (b3:...) before admitting.
        #[arg(long)]
        expected_digest: Option<String>,

        /// Validate structure only; do not read snapshot artifacts.
        #[arg(long)]
        structure_only: bool,

        /// Write JSON to this path instead of stdout.
        #[arg(short, long)]
        output: Option<String>,
    },

    /// Build a reviewer receipt over a failure, replay, branch, and candidates.
    ReviewCandidate {
        /// Checkpoint holding the original failure.
        #[arg(long)]
        checkpoint: String,
        /// Original failure bug index.
        #[arg(long, conflicts_with = "dedup_key")]
        index: Option<usize>,
        /// Original failure dedup key.
        #[arg(long)]
        dedup_key: Option<u64>,
        /// Restore-probe JSON carrying the branch identity.
        #[arg(long)]
        probe: String,
        /// Replay verdict JSON.
        #[arg(long)]
        replay_verdict: String,
        /// Positive candidate-validation receipt JSON.
        #[arg(long)]
        positive: String,
        /// Negative candidate-validation receipt JSON.
        #[arg(long)]
        negative: String,
        /// Receipt path (must not exist).
        #[arg(long)]
        receipt: String,
    },

    /// Run one bounded guest diagnostic operation through the supervisor.
    Diagnose {
        /// Kernel path.
        #[arg(long)]
        kernel: String,
        /// Supervisor initrd path.
        #[arg(long)]
        initrd: String,
        /// VM count.
        #[arg(long, default_value_t = 1)]
        vms: usize,
        /// Seed.
        #[arg(long, default_value_t = 42)]
        seed: u64,
        /// Bootstrap budget.
        #[arg(long, default_value_t = 5000)]
        bootstrap_budget: u64,
        /// Ticks to run after queueing the request.
        #[arg(long, default_value_t = 20)]
        ticks: u64,
        /// Supervisor-chosen guest executable path.
        #[arg(long, default_value = "/init")]
        executable: String,
        /// Observed BLAKE3 identity of the guest executable.
        #[arg(long)]
        executable_digest: String,
        /// Request argument (repeatable).
        #[arg(long = "arg")]
        arguments: Vec<String>,
        /// Guest execution timeout in milliseconds.
        #[arg(long, default_value_t = 1000)]
        timeout_ms: u32,
        /// Receipt path (must not exist).
        #[arg(long)]
        receipt: String,
    },

    /// Compare two fresh-process runs of one explorer configuration.
    RepeatabilityGate {
        /// Kernel path.
        #[arg(long)]
        kernel: NonEmptyFilePath,
        /// Initrd path.
        #[arg(long)]
        initrd: NonEmptyFilePath,
        /// Workload name recorded in the receipt.
        #[arg(long)]
        workload: WorkloadName,
        /// Extra guest cmdline, including any `raft_bug=` selector.
        #[arg(long, default_value = "")]
        extra_cmdline: GuestExtraCmdline,
        /// Gate seed.
        #[arg(long, default_value_t = 42)]
        seed: u64,
        /// Rounds per run.
        #[arg(long, default_value = "3")]
        rounds: PositiveU64,
        /// Branches per round.
        #[arg(long, default_value = "4")]
        branches: PositiveUsize,
        /// Ticks per branch.
        #[arg(long, default_value = "1000")]
        ticks: PositiveU64,
        /// Scheduling quantum (exits per VM per round).
        #[arg(long, default_value_t = chaoscontrol_explore::repeatability_gate::DEFAULT_GATE_QUANTUM)]
        quantum: PositiveU64,
        /// Exploration mode: "fault-schedule", "input-tree", or "hybrid".
        #[arg(long, value_enum, default_value_t = chaoscontrol_explore::repeatability_gate::DEFAULT_GATE_MODE)]
        mode: GateMode,
        /// Inject seed-derived random faults in every branch in addition to
        /// its schedule. Defaults to true; `--random-faults false` is the
        /// explicit opt-out.
        #[arg(long, default_value_t = DEFAULT_RANDOM_FAULTS, action = ArgAction::Set)]
        random_faults: bool,
        /// Bootstrap budget.
        #[arg(long, default_value = "5000")]
        bootstrap_budget: PositiveU64,
        /// VM count.
        #[arg(long, default_value = "1")]
        vms: PositiveUsize,
        /// Optional guest memory size per VM in MiB (falls back to `run` default when omitted).
        #[arg(long)]
        memory_mb: Option<MemoryMb>,
        /// Optional maximum frontier size (falls back to `run` default when omitted).
        #[arg(long)]
        max_frontier: Option<PositiveUsize>,
        /// Optional disk image path for the virtio-blk device.
        #[arg(long)]
        disk_image: Option<DiskImagePath>,
        /// Optional named helical scenario family (`network-ring`, `volatile-write-ring`, `degraded-io-ring`).
        #[arg(long, value_parser = parse_scenario_family)]
        scenario: Option<ScenarioFamily>,
        /// Optional phase duration in virtual nanoseconds for helical scenarios (requires `--scenario`).
        #[arg(long, requires = "scenario")]
        scenario_phase_ticks: Option<PositiveU64>,
        /// Optional number of helical turns for helical scenarios (requires `--scenario`).
        #[arg(long, requires = "scenario")]
        scenario_turns: Option<PositiveUsize>,
        /// Root directory for both run outputs.
        #[arg(long)]
        output_root: String,
        /// Receipt path (must not exist).
        #[arg(long)]
        receipt: String,
        /// Emit canonical pretty JSON of `RepeatabilityGateReceipt` on stdout
        /// instead of human-readable text.
        #[arg(long)]
        json: bool,
    },

    /// Pack an x86_64 ELF guest binary into a deterministic uncompressed
    /// `newc` CPIO initramfs image (static by default; opt-in `--bundle-shared-libs`
    /// for dynamically linked NixOS/glibc guest binaries).
    PackInitrd {
        /// Path to the x86_64 ELF guest binary.
        #[arg(long)]
        guest_bin: String,

        /// Destination path for the packed initrd image.
        #[arg(short, long)]
        output: String,

        /// Bundle `ldd`-resolved runtime shared libraries for dynamically linked guest binaries.
        #[arg(long)]
        bundle_shared_libs: bool,

        /// Emit a machine-readable JSON receipt (`chaoscontrol.initrd-pack.v1`) on stdout.
        #[arg(long)]
        json: bool,
    },
}

fn main() {
    env_logger::init();
    if let Err(error) = chaoscontrol_explore::signal::try_install_signal_handlers() {
        eprintln!("warning: failed to install signal handlers: {error}");
    }

    let cli = Cli::parse();

    match cli.command {
        Commands::Run {
            kernel,
            initrd,
            seed,
            vms,
            rounds,
            branches,
            ticks,
            quantum,
            vcpus,
            smp_progress,
            scheduling,
            max_frontier,
            output,
            disk_image,
            extra_cmdline,
            mode,
            bootstrap_budget,
            dlog,
            dlog_register_interval,
            dlog_memory_hash,
            workers,
            rare_edge_threshold,
            rare_edge_weight,
            havoc_after_stale,
            havoc_mutations,
            stale_round_limit,
            strict_memory,
            memory_mb,
            auto_minimize,
            dashboard,
            dashboard_port,
            dashboard_host,
            scenario,
            scenario_phase_ticks,
            scenario_turns,
            min_assertion_exercise,
            emit_metrics,
            metrics_file,
            frontier_policy,
            random_faults,
            json,
        } => cmd_run(
            kernel,
            initrd,
            seed,
            vms,
            rounds,
            branches,
            ticks,
            quantum,
            vcpus,
            smp_progress,
            scheduling,
            max_frontier,
            output,
            disk_image,
            extra_cmdline,
            mode,
            bootstrap_budget,
            dlog,
            dlog_register_interval,
            dlog_memory_hash,
            workers,
            rare_edge_threshold,
            rare_edge_weight,
            havoc_after_stale,
            havoc_mutations,
            stale_round_limit,
            strict_memory,
            memory_mb,
            auto_minimize,
            dashboard,
            dashboard_port,
            dashboard_host,
            scenario,
            scenario_phase_ticks,
            scenario_turns,
            min_assertion_exercise,
            emit_metrics,
            metrics_file,
            frontier_policy,
            random_faults,
            json,
        ),
        Commands::Reproduce {
            kernel,
            initrd,
            bug,
            seed,
            vms,
            ticks,
            quantum,
            vcpus,
            smp_progress,
            scheduling,
            disk_image,
            extra_cmdline,
            bootstrap_budget,
            memory_mb,
            serial,
            verdict_output,
            debug_recording_output,
            debug_recording_profile,
            debug_recording_checkpoint_interval,
        } => cmd_reproduce(
            kernel,
            initrd,
            bug,
            seed,
            vms,
            ticks,
            quantum,
            vcpus,
            smp_progress,
            scheduling,
            disk_image,
            extra_cmdline,
            bootstrap_budget,
            memory_mb,
            serial,
            verdict_output,
            debug_recording_output,
            debug_recording_profile,
            debug_recording_checkpoint_interval,
        ),
        Commands::Campaign {
            kernel,
            initrd,
            seed,
            vms,
            rounds,
            branches,
            ticks,
            quantum,
            vcpus,
            smp_progress,
            scheduling,
            max_frontier,
            output,
            disk_image,
            extra_cmdline,
            mode,
            bootstrap_budget,
            campaign_seeds,
            seeds,
            workers,
            workers_per_seed,
            rare_edge_threshold,
            rare_edge_weight,
            havoc_after_stale,
            havoc_mutations,
            stale_round_limit,
            strict_memory,
            memory_mb,
            auto_minimize,
            dashboard,
            dashboard_port,
            dashboard_host,
            scenario,
            scenario_phase_ticks,
            scenario_turns,
            min_assertion_exercise,
            frontier_policy,
            random_faults,
            json,
        } => cmd_campaign(
            kernel,
            initrd,
            seed,
            vms,
            rounds,
            branches,
            ticks,
            quantum,
            vcpus,
            smp_progress,
            scheduling,
            max_frontier,
            output,
            disk_image,
            extra_cmdline,
            mode,
            bootstrap_budget,
            campaign_seeds,
            seeds,
            workers,
            workers_per_seed,
            rare_edge_threshold,
            rare_edge_weight,
            havoc_after_stale,
            havoc_mutations,
            stale_round_limit,
            strict_memory,
            memory_mb,
            auto_minimize,
            dashboard,
            dashboard_port,
            dashboard_host,
            scenario,
            scenario_phase_ticks,
            scenario_turns,
            min_assertion_exercise,
            frontier_policy,
            random_faults,
            json,
        ),
        Commands::CampaignResume {
            corpus,
            rounds,
            frontier_policy,
            smp_progress,
            json,
        } => cmd_campaign_resume(corpus, rounds, frontier_policy, smp_progress, json),
        Commands::ExportBugs {
            checkpoint,
            output,
            no_overwrite,
            assertion_id,
            min_replay_parent_depth,
            dedup_key,
            max_bugs,
        } => cmd_export_bugs(
            checkpoint,
            output,
            !no_overwrite,
            CheckpointBugExportFilter {
                assertion_id,
                min_replay_parent_depth,
                dedup_key,
                max_bugs,
            },
        ),
        Commands::ListBugs {
            checkpoint,
            assertion_id,
            dedup_key,
            min_tick,
            max_tick,
            process_instance,
            require_assertion_identity,
            assertion_fingerprint,
            output,
        } => cmd_list_bugs(
            checkpoint,
            output,
            chaoscontrol_explore::BugListFilter {
                assertion_id,
                dedup_key,
                min_tick,
                max_tick,
                process_instance,
                require_assertion_identity,
                assertion_fingerprint,
            },
        ),
        Commands::InspectBug {
            checkpoint,
            index,
            dedup_key,
            assertion_fingerprint,
            output,
        } => {
            let selector = match chaoscontrol_explore::resolve_bug_selector(
                &checkpoint,
                index,
                dedup_key,
                assertion_fingerprint.as_deref(),
            ) {
                Ok(selector) => selector,
                Err(error) => {
                    eprintln!("Error: {error}");
                    std::process::exit(1);
                }
            };
            cmd_inspect_bug(checkpoint, output, selector)
        }
        Commands::RestorePlan {
            checkpoint,
            index,
            dedup_key,
            verify_snapshot,
            output,
        } => cmd_restore_plan(
            checkpoint,
            output,
            chaoscontrol_explore::BugSelector { index, dedup_key },
            verify_snapshot,
        ),
        Commands::RestoreProbe {
            checkpoint,
            index,
            dedup_key,
            assertion_fingerprint,
            rounds,
            until_tick,
            memory_address,
            memory_length,
            serial_bytes,
            vm_index,
            vcpu,
            set_register,
            expect_register,
            repeat,
            candidate_revision,
            receipt,
            diagnostic_receipt,
            output,
            smp_progress,
        } => cmd_restore_probe(
            checkpoint,
            output,
            RestoreProbeOptions {
                selector: chaoscontrol_explore::BugSelector { index, dedup_key },
                assertion_fingerprint,
                rounds,
                until_tick,
                memory_address,
                memory_length,
                serial_bytes,
                vm_index,
                vcpu,
                set_register,
                expect_register,
                repeat,
                candidate_revision,
                receipt,
                diagnostic_receipt,
                smp_progress,
            },
        ),
        Commands::ListSnapshots { checkpoint, output } => cmd_list_snapshots(checkpoint, output),
        Commands::InspectSnapshot {
            checkpoint,
            index,
            dedup_key,
            output,
        } => cmd_inspect_snapshot(
            checkpoint,
            output,
            chaoscontrol_explore::BugSelector { index, dedup_key },
        ),
        Commands::BindMoment {
            checkpoint,
            index,
            dedup_key,
            assertion_fingerprint,
            tick,
            output,
        } => {
            let selector = match chaoscontrol_explore::resolve_bug_selector(
                &checkpoint,
                index,
                dedup_key,
                assertion_fingerprint.as_deref(),
            ) {
                Ok(selector) => selector,
                Err(error) => {
                    eprintln!("Error: {error}");
                    std::process::exit(1);
                }
            };
            cmd_bind_moment(checkpoint, output, selector, tick)
        }
        #[allow(clippy::too_many_arguments)]
        Commands::ValidateCandidate {
            checkpoint,
            index,
            dedup_key,
            kernel,
            initrd,
            disk_image,
            extra_cmdline,
            seed,
            rounds,
            ticks,
            vcpus,
            smp_progress,
            run_output,
            receipt,
        } => cmd_validate_candidate(
            checkpoint,
            chaoscontrol_explore::BugSelector { index, dedup_key },
            kernel,
            initrd,
            disk_image,
            extra_cmdline,
            seed,
            rounds,
            ticks,
            vcpus,
            smp_progress,
            run_output,
            receipt,
        ),
        Commands::CandidateIdentity {
            kernel,
            initrd,
            disk_image,
            output,
        } => cmd_candidate_identity(kernel, initrd, disk_image, output),
        Commands::VerifyCheckpoint {
            checkpoint,
            expected_digest,
            structure_only,
            output,
        } => cmd_verify_checkpoint(checkpoint, expected_digest, structure_only, output),
        Commands::ReviewCandidate {
            checkpoint,
            index,
            dedup_key,
            probe,
            replay_verdict,
            positive,
            negative,
            receipt,
        } => cmd_review_candidate(
            checkpoint,
            chaoscontrol_explore::BugSelector { index, dedup_key },
            probe,
            replay_verdict,
            positive,
            negative,
            receipt,
        ),
        Commands::Diagnose {
            kernel,
            initrd,
            vms,
            seed,
            bootstrap_budget,
            ticks,
            executable,
            executable_digest,
            arguments,
            timeout_ms,
            receipt,
        } => cmd_diagnose(
            chaoscontrol_explore::diagnostic_run::DiagnosticSessionConfig {
                kernel,
                initrd,
                vms,
                seed,
                bootstrap_budget,
                ticks,
                executable_path: executable,
                executable_digest,
                argv: arguments,
                timeout_ms,
            },
            receipt,
        ),
        Commands::RepeatabilityGate {
            kernel,
            initrd,
            workload,
            extra_cmdline,
            seed,
            rounds,
            branches,
            ticks,
            quantum,
            mode,
            random_faults,
            bootstrap_budget,
            vms,
            memory_mb,
            max_frontier,
            disk_image,
            scenario,
            scenario_phase_ticks,
            scenario_turns,
            output_root,
            receipt,
            json,
        } => cmd_repeatability_gate(
            chaoscontrol_explore::repeatability_gate::GateConfig {
                kernel,
                initrd,
                workload,
                extra_cmdline,
                seed,
                rounds,
                branches,
                ticks,
                bootstrap_budget,
                vms,
                quantum,
                mode,
                random_faults,
                memory_mb,
                max_frontier,
                disk_image,
                scenario,
                scenario_phase_ticks,
                scenario_turns,
            },
            output_root,
            receipt,
            json,
        ),
        Commands::PackInitrd {
            guest_bin,
            output,
            bundle_shared_libs,
            json,
        } => cmd_pack_initrd(guest_bin, output, bundle_shared_libs, json),
        Commands::Resume {
            corpus,
            kernel,
            initrd,
            rounds,
            dashboard,
            dashboard_port,
            dashboard_host,
            frontier_policy,
            smp_progress,
        } => cmd_resume(
            corpus,
            ResumeOverrides {
                kernel,
                initrd,
                rounds,
                frontier_policy,
                smp_progress,
            },
            dashboard,
            dashboard_port,
            dashboard_host,
        ),
        Commands::Minimize {
            kernel,
            initrd,
            bug,
            seed,
            vms,
            ticks,
            quantum,
            vcpus,
            smp_progress,
            scheduling,
            disk_image,
            extra_cmdline,
            bootstrap_budget,
            memory_mb,
            output,
        } => cmd_minimize(
            kernel,
            initrd,
            bug,
            seed,
            vms,
            ticks,
            quantum,
            vcpus,
            smp_progress,
            scheduling,
            disk_image,
            extra_cmdline,
            bootstrap_budget,
            memory_mb,
            output,
        ),
    }
}

struct RestoreProbeOptions {
    selector: chaoscontrol_explore::BugSelector,
    assertion_fingerprint: Option<String>,
    rounds: u64,
    until_tick: Option<u64>,
    memory_address: u64,
    memory_length: usize,
    serial_bytes: usize,
    vm_index: usize,
    vcpu: usize,
    set_register: Option<String>,
    expect_register: Option<String>,
    repeat: u64,
    candidate_revision: Option<String>,
    receipt: Option<String>,
    diagnostic_receipt: Vec<String>,
    smp_progress: SmpProgressArgs,
}

fn cmd_restore_probe(
    checkpoint_path: String,
    output: Option<String>,
    options: RestoreProbeOptions,
) {
    let RestoreProbeOptions {
        selector,
        assertion_fingerprint,
        rounds,
        until_tick,
        memory_address,
        memory_length,
        serial_bytes,
        vm_index,
        vcpu,
        set_register,
        expect_register,
        repeat,
        candidate_revision,
        receipt,
        diagnostic_receipt,
        smp_progress,
    } = options;
    let selector = match chaoscontrol_explore::resolve_bug_selector(
        &checkpoint_path,
        selector.index,
        selector.dedup_key,
        assertion_fingerprint.as_deref(),
    ) {
        Ok(selector) => selector,
        Err(error) => {
            eprintln!("Error: {error}");
            std::process::exit(1);
        }
    };
    if serial_bytes > 4096 {
        eprintln!("Error: serial tail must be at most 4096 bytes");
        std::process::exit(1);
    }
    if let Err(error) = chaoscontrol_explore::validate_memory_probe(memory_address, memory_length) {
        eprintln!("Error: {error}");
        std::process::exit(1);
    }
    let parsed_register = match set_register
        .as_deref()
        .map(chaoscontrol_explore::parse_register_assignment)
    {
        Some(Ok(parsed)) => Some(parsed),
        Some(Err(error)) => {
            eprintln!("Error: {error}");
            std::process::exit(1);
        }
        None => None,
    };
    let expected_register = match expect_register
        .as_deref()
        .map(chaoscontrol_explore::parse_register_assignment)
    {
        Some(Ok(parsed)) => Some(parsed),
        Some(Err(error)) => {
            eprintln!("Error: {error}");
            std::process::exit(1);
        }
        None => None,
    };
    let repeats = repeat.clamp(1, 3);
    let mut records = Vec::new();
    let mut expectation_failed = false;
    for _ in 0..repeats {
        match run_probe_record(ProbeRunRequest {
            checkpoint_path: &checkpoint_path,
            selector,
            rounds,
            until_tick,
            memory_address,
            memory_length,
            serial_bytes,
            vm_index,
            vcpu,
            parsed_register,
            expected_register,
            smp_progress: &smp_progress,
        }) {
            Ok((record, failed)) => {
                expectation_failed |= failed;
                records.push(record);
            }
            Err(error) => {
                eprintln!("Error: {error}");
                std::process::exit(1);
            }
        }
    }
    let mut record = records.remove(0);
    let mut drift = serde_json::Value::Null;
    let mut drifted = false;
    if let Some(first) = records.first() {
        let same_rounds = record["forward_rounds"] == first["forward_rounds"];
        let same_vms = record["vms"] == first["vms"];
        let same_tick = record["current_tick"] == first["current_tick"];
        drifted = !(same_rounds && same_vms && same_tick);
        drift = serde_json::json!({
            "repeat_runs": repeats,
            "rounds_match": same_rounds,
            "vms_match": same_vms,
            "tick_match": same_tick,
            "drift": drifted,
            "first_difference": chaoscontrol_explore::probe_drift::first_difference(
                &record, first,
            ),
        });
    }
    if let Some(object) = record.as_object_mut() {
        object.insert("repeat".to_string(), drift);
    }
    if let Some(receipt_path) = receipt {
        let Some(revision) = candidate_revision.as_deref() else {
            eprintln!("Error: --receipt requires --candidate-revision");
            std::process::exit(1);
        };
        let checkpoint_digest = match file_digest(std::path::Path::new(&checkpoint_path)) {
            Ok(digest) => digest,
            Err(error) => {
                eprintln!("Error: {error}");
                std::process::exit(1);
            }
        };
        let seek_reached = record["seek_reached"].as_bool().unwrap_or(false);
        let rounds_run = record["forward_rounds_run"].as_u64().unwrap_or(0);
        let drift = if repeats > 1 { Some(drifted) } else { None };
        let expectation_matched = record["expectation"]["matched"].as_bool();
        let mut diagnostic_digests = Vec::new();
        for path in &diagnostic_receipt {
            let bytes = match std::fs::read(path) {
                Ok(bytes) => bytes,
                Err(error) => {
                    eprintln!("Error: {error}");
                    std::process::exit(1);
                }
            };
            let decoded = match chaoscontrol_protocol::diagnostic::decode_receipt(&bytes) {
                Ok(receipt) => receipt,
                Err(error) => {
                    eprintln!("Error: diagnostic receipt {path}: {error:?}");
                    std::process::exit(1);
                }
            };
            match chaoscontrol_protocol::diagnostic::receipt_digest(&decoded) {
                Ok(digest) => diagnostic_digests.push(format!(
                    "b3:{}",
                    chaoscontrol_protocol::identity::encode_lower_hex(&digest)
                )),
                Err(error) => {
                    eprintln!("Error: diagnostic receipt {path}: {error:?}");
                    std::process::exit(1);
                }
            }
        }
        let receipt = match chaoscontrol_explore::probe_receipt::ProbeReceipt::build(
            revision,
            checkpoint_digest.as_str(),
            Some(record["branch_id"].as_str().unwrap_or_default()),
            until_tick,
            seek_reached,
            record["seek_outcome"].as_str().unwrap_or("no_target"),
            rounds_run,
            record["interventions"]
                .as_array()
                .map_or(0, |items| items.len() as u64),
            &diagnostic_digests,
            repeats,
            drift,
            expectation_matched,
        ) {
            Ok(receipt) => receipt,
            Err(error) => {
                eprintln!("Error: {error:?}");
                std::process::exit(1);
            }
        };
        let receipt = match receipt.with_failure(
            record["artifact"].as_str().unwrap_or_default(),
            record["bug_id"].as_u64().unwrap_or_default(),
            record["dedup_key"].as_u64(),
            record["simulation_tick"].as_u64().unwrap_or_default(),
        ) {
            Ok(receipt) => receipt,
            Err(error) => {
                eprintln!("Error: {error:?}");
                std::process::exit(1);
            }
        };
        if let Err(error) = receipt.verify() {
            eprintln!("Error: {error:?}");
            std::process::exit(1);
        }
        let receipt_json = match receipt.to_json() {
            Ok(json) => json,
            Err(error) => {
                eprintln!("Error: {error:?}");
                std::process::exit(1);
            }
        };
        if let Err(error) = std::fs::write(&receipt_path, receipt_json) {
            eprintln!("Error: {error}");
            std::process::exit(1);
        }
        eprintln!("Wrote candidate receipt to {}", receipt_path);
    }
    let mut json = match serde_json::to_string_pretty(&record) {
        Ok(json) => json,
        Err(error) => {
            eprintln!("Error: {error}");
            std::process::exit(1);
        }
    };
    json.push('\n');
    match output {
        Some(path) => {
            if let Err(error) = std::fs::write(&path, json) {
                eprintln!("Error: {error}");
                std::process::exit(1);
            }
            eprintln!("Wrote restore probe to {}", path);
        }
        None => print!("{json}"),
    }
    if expectation_failed || drifted {
        std::process::exit(1);
    }
}

struct ProbeRunRequest<'a> {
    checkpoint_path: &'a str,
    selector: chaoscontrol_explore::BugSelector,
    rounds: u64,
    until_tick: Option<u64>,
    memory_address: u64,
    memory_length: usize,
    serial_bytes: usize,
    vm_index: usize,
    vcpu: usize,
    parsed_register: Option<(chaoscontrol_explore::ProbeRegister, u64)>,
    expected_register: Option<(chaoscontrol_explore::ProbeRegister, u64)>,
    smp_progress: &'a SmpProgressArgs,
}

fn run_probe_record(request: ProbeRunRequest<'_>) -> Result<(serde_json::Value, bool), String> {
    let ProbeRunRequest {
        checkpoint_path,
        selector,
        rounds,
        until_tick,
        memory_address,
        memory_length,
        serial_bytes,
        vm_index,
        vcpu,
        parsed_register,
        expected_register,
        smp_progress,
    } = request;
    let path = Path::new(checkpoint_path);
    if !path.exists() {
        return Err(format!("checkpoint file not found: {checkpoint_path}"));
    }
    let checkpoint = match chaoscontrol_explore::load_checkpoint(path) {
        Ok(checkpoint) => checkpoint,
        Err(error) => {
            return Err(error.to_string());
        }
    };
    let loaded = match chaoscontrol_explore::load_parent_snapshot(path, selector) {
        Ok(loaded) => loaded,
        Err(error) => {
            return Err(error.to_string());
        }
    };
    if let Err((actual, expected)) = chaoscontrol_explore::validate_snapshot_vm_count(
        &loaded.snapshot,
        checkpoint.config.num_vms,
    ) {
        eprintln!(
            "Error: snapshot VM count {actual} does not match the declared topology {expected}"
        );
        std::process::exit(1);
    }
    if let Err((actual, expected)) = chaoscontrol_explore::validate_snapshot_vcpu_count(
        &loaded.snapshot,
        checkpoint.config.vm_config.num_vcpus,
    ) {
        eprintln!(
            "Error: snapshot vCPU count {actual} does not match the declared topology {expected}"
        );
        std::process::exit(1);
    }
    let vm_config = checkpoint.config.vm_config.clone();
    smp_progress.authorize_retained(&vm_config)?;
    let config = chaoscontrol_vmm::controller::SimulationConfig {
        num_vms: checkpoint.config.num_vms,
        vm_config,
        kernel_path: checkpoint.config.kernel_path.clone(),
        initrd_path: checkpoint.config.initrd_path.clone(),
        seed: checkpoint.seed,
        quantum: checkpoint.config.quantum,
        schedule: chaoscontrol_fault::schedule::FaultSchedule::new(),
        disk_image_path: checkpoint.config.disk_image_path.clone(),
        bootstrap_budget: Some(checkpoint.config.bootstrap_budget),
        base_core: None,
        dlog_dir: None,
        random_faults: checkpoint.config.random_faults,
    };
    let mut controller = match chaoscontrol_explore::new_thread_bound_controller(config) {
        Ok(controller) => controller,
        Err(error) => {
            return Err(error.to_string());
        }
    };
    if let Err(error) = controller.restore_all(&loaded.snapshot) {
        return Err(error.to_string());
    }
    let mut interventions = Vec::new();
    if let Some((register, value)) = parsed_register {
        if vm_index >= controller.num_vms() {
            eprintln!("Error: vm index {vm_index} is out of range");
            std::process::exit(1);
        }
        let slot = controller
            .vm_slot_mut(vm_index)
            .expect("vm index checked against num_vms");
        // r[impl chaoscontrol.agent_investigation.restore_intervention]
        if vcpu >= slot.vm.vcpu_count() {
            return Err(format!(
                "vcpu {vcpu} is out of range for VM {vm_index} ({} vCPUs)",
                slot.vm.vcpu_count()
            ));
        }
        let mut state = match slot.vm.read_vcpu_registers(vcpu) {
            Ok(state) => state,
            Err(error) => {
                eprintln!("Error: {error}");
                std::process::exit(1);
            }
        };
        use chaoscontrol_explore::ProbeRegister;
        let previous = match register {
            ProbeRegister::Rip => state.rip,
            ProbeRegister::Rsp => state.rsp,
            ProbeRegister::Rax => state.rax,
            ProbeRegister::Rbx => state.rbx,
            ProbeRegister::Rcx => state.rcx,
            ProbeRegister::Rdx => state.rdx,
            ProbeRegister::Rsi => state.rsi,
            ProbeRegister::Rdi => state.rdi,
            ProbeRegister::Rbp => state.rbp,
            ProbeRegister::R8 => state.r8,
            ProbeRegister::R9 => state.r9,
            ProbeRegister::R10 => state.r10,
            ProbeRegister::R11 => state.r11,
            ProbeRegister::R12 => state.r12,
            ProbeRegister::R13 => state.r13,
            ProbeRegister::R14 => state.r14,
            ProbeRegister::R15 => state.r15,
            ProbeRegister::Rflags => state.rflags,
        };
        match register {
            ProbeRegister::Rip => state.rip = value,
            ProbeRegister::Rsp => state.rsp = value,
            ProbeRegister::Rax => state.rax = value,
            ProbeRegister::Rbx => state.rbx = value,
            ProbeRegister::Rcx => state.rcx = value,
            ProbeRegister::Rdx => state.rdx = value,
            ProbeRegister::Rsi => state.rsi = value,
            ProbeRegister::Rdi => state.rdi = value,
            ProbeRegister::Rbp => state.rbp = value,
            ProbeRegister::R8 => state.r8 = value,
            ProbeRegister::R9 => state.r9 = value,
            ProbeRegister::R10 => state.r10 = value,
            ProbeRegister::R11 => state.r11 = value,
            ProbeRegister::R12 => state.r12 = value,
            ProbeRegister::R13 => state.r13 = value,
            ProbeRegister::R14 => state.r14 = value,
            ProbeRegister::R15 => state.r15 = value,
            ProbeRegister::Rflags => state.rflags = value,
        }
        if let Err(error) = slot.vm.set_vcpu_registers(vcpu, &state) {
            return Err(error.to_string());
        }
        // r[impl chaoscontrol.agent_investigation.restore_intervention_boundary]
        interventions.push(serde_json::json!({
            "vm_index": vm_index,
            "vcpu": vcpu,
            "register": format!("{register:?}").to_lowercase(),
            "previous": previous,
            "value": value,
            "boundary": "after_restore_before_seek",
        }));
    }
    let restored_tick = controller.tick();
    // r[impl chaoscontrol.agent_investigation.restore_forward_seek]
    // r[impl chaoscontrol.agent_investigation.restore_seek_tick]
    // r[impl chaoscontrol.agent_investigation.restore_seek_event_alignment]
    // r[impl chaoscontrol.agent_investigation.restore_register_expectation]
    // r[impl chaoscontrol.agent_investigation.restore_repeat_drift]
    let rounds_requested = rounds.min(1000);
    let mut last_vms_running = controller.num_vms() as u32;
    let mut round_trace = Vec::new();
    let max_rounds = if until_tick.is_some() {
        1000
    } else {
        rounds_requested
    };
    for _ in 0..max_rounds {
        if let Some(target) = until_tick {
            if controller.tick() >= target {
                break;
            }
        }
        match controller.step_round() {
            Ok(round) => {
                last_vms_running = round.vms_running as u32;
                round_trace.push(serde_json::json!({
                    "tick": round.tick,
                    "vms_running": round.vms_running,
                    "faults_fired": round.faults_fired.len(),
                    "faults": round
                        .faults_fired
                        .iter()
                        .take(20)
                        .map(|fault| format!("{fault:?}"))
                        .collect::<Vec<_>>(),
                }));
                if round.vms_running == 0 {
                    break;
                }
            }
            Err(error) => {
                return Err(format!("seek forward: {error}"));
            }
        }
    }
    let mut vms = Vec::new();
    for index in 0..controller.num_vms() {
        let Some(slot) = controller.vm_slot_mut(index) else {
            continue;
        };
        let registers = match slot.vm.read_vcpu_registers(0) {
            Ok(registers) => serde_json::json!({
                "rip": registers.rip,
                "rsp": registers.rsp,
                "rflags": registers.rflags,
                "rax": registers.rax,
                "rbx": registers.rbx,
                "rcx": registers.rcx,
                "rdx": registers.rdx,
            }),
            Err(error) => serde_json::json!({ "error": error.to_string() }),
        };
        let memory_probe = match slot.vm.read_guest_memory(memory_address, memory_length) {
            Ok(bytes) => serde_json::json!({
                "address": memory_address,
                "length": memory_length,
                "bytes_hex": bytes.iter().map(|byte| format!("{byte:02x}")).collect::<String>(),
            }),
            Err(error) => serde_json::json!({
                "address": memory_address,
                "length": memory_length,
                "error": error.to_string(),
            }),
        };
        // r[impl chaoscontrol.agent_investigation.restore_smp_observations]
        let mut vcpu_states = Vec::new();
        for vcpu_index in 0..slot.vm.vcpu_count() {
            let state = match slot.vm.read_vcpu_registers(vcpu_index) {
                Ok(registers) => serde_json::json!({
                    "rip": registers.rip,
                    "rsp": registers.rsp,
                    "rflags": registers.rflags,
                    "rax": registers.rax,
                    "rbx": registers.rbx,
                    "rcx": registers.rcx,
                    "rdx": registers.rdx,
                }),
                Err(error) => serde_json::json!({ "error": error.to_string() }),
            };
            vcpu_states.push(serde_json::json!({ "index": vcpu_index, "registers": state }));
        }
        // r[impl chaoscontrol.agent_investigation.restore_serial_tail]
        let serial_tail = if serial_bytes == 0 {
            serde_json::Value::Null
        } else {
            let output = slot.vm.take_serial_output();
            let bytes = output.as_bytes();
            let start = bytes.len().saturating_sub(serial_bytes);
            serde_json::json!({
                "bytes": bytes.len(),
                "requested": serial_bytes,
                "truncated": bytes.len() > serial_bytes,
                "tail": String::from_utf8_lossy(&bytes[start..]),
            })
        };
        vms.push(serde_json::json!({
            "index": index,
            "status": format!("{:?}", slot.status),
            "serial": serial_tail,
            "mp_states": slot.vm.vcpu_mp_states(),
            "vcpus": vcpu_states,
            "registers": registers,
            "memory_probe": memory_probe,
        }));
    }
    let mut expectation = serde_json::Value::Null;
    let mut expectation_failed = false;
    if let Some((register, expected)) = expected_register {
        if vm_index >= controller.num_vms() {
            eprintln!("Error: vm index {vm_index} is out of range");
            std::process::exit(1);
        }
        let selected_vm = controller.vm(vm_index);
        if vcpu >= selected_vm.vcpu_count() {
            eprintln!("Error: vcpu {vcpu} is out of range for VM {vm_index}");
            std::process::exit(1);
        }
        let actual = match selected_vm.read_vcpu_registers(vcpu) {
            Ok(state) => match register {
                chaoscontrol_explore::ProbeRegister::Rip => state.rip,
                chaoscontrol_explore::ProbeRegister::Rsp => state.rsp,
                chaoscontrol_explore::ProbeRegister::Rax => state.rax,
                chaoscontrol_explore::ProbeRegister::Rbx => state.rbx,
                chaoscontrol_explore::ProbeRegister::Rcx => state.rcx,
                chaoscontrol_explore::ProbeRegister::Rdx => state.rdx,
                chaoscontrol_explore::ProbeRegister::Rsi => state.rsi,
                chaoscontrol_explore::ProbeRegister::Rdi => state.rdi,
                chaoscontrol_explore::ProbeRegister::Rbp => state.rbp,
                chaoscontrol_explore::ProbeRegister::R8 => state.r8,
                chaoscontrol_explore::ProbeRegister::R9 => state.r9,
                chaoscontrol_explore::ProbeRegister::R10 => state.r10,
                chaoscontrol_explore::ProbeRegister::R11 => state.r11,
                chaoscontrol_explore::ProbeRegister::R12 => state.r12,
                chaoscontrol_explore::ProbeRegister::R13 => state.r13,
                chaoscontrol_explore::ProbeRegister::R14 => state.r14,
                chaoscontrol_explore::ProbeRegister::R15 => state.r15,
                chaoscontrol_explore::ProbeRegister::Rflags => state.rflags,
            },
            Err(error) => {
                eprintln!("Error: {error}");
                std::process::exit(1);
            }
        };
        expectation_failed = actual != expected;
        expectation = serde_json::json!({
            "vm_index": vm_index,
            "vcpu": vcpu,
            "register": format!("{register:?}").to_lowercase(),
            "expected": expected,
            "actual": actual,
            "matched": !expectation_failed,
        });
    }
    let record = serde_json::json!({
        "schema": "chaoscontrol.restore_probe.v1",
        "branch_id": loaded.branch_id,
        "checkpoint_digest": loaded.checkpoint_digest,
        "checkpoint_index": loaded.checkpoint_index,
        "artifact": loaded.artifact,
        "bug_id": loaded.bug_id,
        "assertion_id": loaded.assertion_id,
        "dedup_key": loaded.dedup_key,
        "snapshot_digest": loaded.snapshot_digest,
        "simulation_tick": loaded.tick,
        "replay_parent_depth": loaded.replay_parent_depth,
        "restored_tick": restored_tick,
        "interventions": interventions,
        "counterfactual": !interventions.is_empty(),
        "expectation": expectation,
        "current_tick": controller.tick(),
        "forward_rounds_requested": rounds,
        "seek_target_tick": until_tick,
        "seek_reached": until_tick.map(|target| controller.tick() >= target),
        "seek_outcome": chaoscontrol_explore::probe_outcome::classify(
            until_tick,
            until_tick.map(|target| controller.tick() >= target).unwrap_or(false),
            round_trace.len() as u64,
            rounds_requested,
            last_vms_running,
        )
        .as_str(),
        "forward_rounds_run": round_trace.len(),
        "forward_rounds": round_trace,
        "vm_count": controller.num_vms(),
        "vms": vms,
        "non_claims": [
            "Restoring a parent snapshot is not guest execution, replay, or an accepted verdict.",
            "Register and memory values are a read-only snapshot of the restored state.",
            "A successful restore does not prove the workload reproduces or that a fix works."
        ],
    });
    Ok((record, expectation_failed))
}

fn file_digest(path: &std::path::Path) -> Result<Blake3Hex, String> {
    use std::io::Read;
    let mut file = std::fs::File::open(path).map_err(|error| error.to_string())?;
    let mut hasher = blake3::Hasher::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer).map_err(|error| error.to_string())?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(Blake3Hex::from_hash(hasher.finalize()))
}

fn cmd_restore_plan(
    checkpoint: String,
    output: Option<String>,
    selector: chaoscontrol_explore::BugSelector,
    verify_snapshot: bool,
) {
    let checkpoint_path = Path::new(&checkpoint);
    if !checkpoint_path.exists() {
        eprintln!("Error: checkpoint file not found: {}", checkpoint);
        std::process::exit(1);
    }
    let plan = match chaoscontrol_explore::plan_restore_with_snapshot_check(
        checkpoint_path,
        selector,
        verify_snapshot,
    ) {
        Ok(plan) => plan,
        Err(error) => {
            eprintln!("Error: {error}");
            std::process::exit(1);
        }
    };
    let mut json = match serde_json::to_string_pretty(&plan) {
        Ok(json) => json,
        Err(error) => {
            eprintln!("Error: {error}");
            std::process::exit(1);
        }
    };
    json.push('\n');
    match output {
        Some(path) => {
            if let Err(error) = std::fs::write(&path, json) {
                eprintln!("Error: {error}");
                std::process::exit(1);
            }
            eprintln!(
                "Restore plan ready={} missing={} to {}",
                plan.ready,
                plan.missing.len(),
                path
            );
        }
        None => print!("{json}"),
    }
}

fn cmd_list_snapshots(checkpoint: String, output: Option<String>) {
    let checkpoint_path = Path::new(&checkpoint);
    if !checkpoint_path.exists() {
        eprintln!("Error: checkpoint file not found: {}", checkpoint);
        std::process::exit(1);
    }
    let listing = match chaoscontrol_explore::list_snapshot_references(checkpoint_path) {
        Ok(listing) => listing,
        Err(error) => {
            eprintln!("Error: {error}");
            std::process::exit(1);
        }
    };
    let mut json = match serde_json::to_string_pretty(&listing) {
        Ok(json) => json,
        Err(error) => {
            eprintln!("Error: {error}");
            std::process::exit(1);
        }
    };
    json.push('\n');
    match output {
        Some(path) => {
            if let Err(error) = std::fs::write(&path, json) {
                eprintln!("Error: {error}");
                std::process::exit(1);
            }
            eprintln!(
                "Listed {} snapshot reference(s) to {}",
                listing.snapshots.len(),
                path
            );
        }
        None => print!("{json}"),
    }
}

fn cmd_inspect_snapshot(
    checkpoint: String,
    output: Option<String>,
    selector: chaoscontrol_explore::BugSelector,
) {
    let checkpoint_path = Path::new(&checkpoint);
    if !checkpoint_path.exists() {
        eprintln!("Error: checkpoint file not found: {}", checkpoint);
        std::process::exit(1);
    }
    let inspection = match chaoscontrol_explore::inspect_snapshot(checkpoint_path, selector) {
        Ok(inspection) => inspection,
        Err(error) => {
            eprintln!("Error: {error}");
            std::process::exit(1);
        }
    };
    let mut json = match serde_json::to_string_pretty(&inspection) {
        Ok(json) => json,
        Err(error) => {
            eprintln!("Error: {error}");
            std::process::exit(1);
        }
    };
    json.push('\n');
    match output {
        Some(path) => {
            if let Err(error) = std::fs::write(&path, json) {
                eprintln!("Error: {error}");
                std::process::exit(1);
            }
            eprintln!("Wrote snapshot inspection to {}", path);
        }
        None => print!("{json}"),
    }
}

fn cmd_bind_moment(
    checkpoint: String,
    output: Option<String>,
    selector: chaoscontrol_explore::BugSelector,
    tick: Option<u64>,
) {
    let checkpoint_path = Path::new(&checkpoint);
    if !checkpoint_path.exists() {
        eprintln!("Error: checkpoint file not found: {}", checkpoint);
        std::process::exit(1);
    }
    let moment = match chaoscontrol_explore::bind_moment(checkpoint_path, selector, tick) {
        Ok(moment) => moment,
        Err(error) => {
            eprintln!("Error: {error}");
            std::process::exit(1);
        }
    };
    let mut json = match serde_json::to_string_pretty(&moment) {
        Ok(json) => json,
        Err(error) => {
            eprintln!("Error: {error}");
            std::process::exit(1);
        }
    };
    json.push('\n');
    match output {
        Some(path) => {
            if let Err(error) = std::fs::write(&path, json) {
                eprintln!("Error: {error}");
                std::process::exit(1);
            }
            eprintln!("Wrote moment reference to {}", path);
        }
        None => print!("{json}"),
    }
}

#[allow(clippy::too_many_arguments)]
fn cmd_validate_candidate(
    checkpoint_path: String,
    selector: chaoscontrol_explore::BugSelector,
    kernel: String,
    initrd: Option<String>,
    disk_image: Option<String>,
    extra_cmdline: Option<String>,
    seed: u64,
    rounds: u64,
    ticks: u64,
    vcpus: usize,
    smp_progress: SmpProgressArgs,
    run_output: String,
    receipt_path: String,
) {
    smp_progress.resolve_or_exit(vcpus);
    let inspection = match chaoscontrol_explore::inspect_bug(&checkpoint_path, selector) {
        Ok(inspection) => inspection,
        Err(error) => {
            eprintln!("Error: {error}");
            std::process::exit(1);
        }
    };
    let checkpoint_digest = match file_digest(std::path::Path::new(&checkpoint_path))
        .and_then(|digest| {
            Blake3Digest::parse(&format!("b3:{digest}")).map_err(|error| error.to_string())
        }) {
        Ok(digest) => digest,
        Err(error) => {
            eprintln!("Error: {error}");
            std::process::exit(1);
        }
    };
    let mut candidate = Vec::new();
    for (kind, path) in [
        (
            chaoscontrol_explore::candidate_validation::CandidateArtifactKind::Kernel,
            Some(kernel.clone()),
        ),
        (
            chaoscontrol_explore::candidate_validation::CandidateArtifactKind::Initrd,
            initrd.clone(),
        ),
        (
            chaoscontrol_explore::candidate_validation::CandidateArtifactKind::DiskImage,
            disk_image.clone(),
        ),
    ] {
        let Some(path) = path else { continue };
        let metadata = match std::fs::metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) => {
                eprintln!("Error: {path}: {error}");
                std::process::exit(1);
            }
        };
        let digest = match file_digest(std::path::Path::new(&path)).and_then(|digest| {
            Blake3Digest::parse(&format!("b3:{digest}")).map_err(|error| error.to_string())
        }) {
            Ok(digest) => digest,
            Err(error) => {
                eprintln!("Error: {path}: {error}");
                std::process::exit(1);
            }
        };
        candidate.push(
            chaoscontrol_explore::candidate_validation::CandidateArtifact {
                kind,
                digest,
                size: metadata.len(),
            },
        );
    }
    let current = match std::env::current_exe() {
        Ok(path) => path,
        Err(error) => {
            eprintln!("Error: {error}");
            std::process::exit(1);
        }
    };
    let mut command = std::process::Command::new(current);
    command
        .arg("run")
        .arg("--kernel")
        .arg(&kernel)
        .arg("--vms")
        .arg("1")
        .arg("--branches")
        .arg("1")
        .arg("--vcpus")
        .arg(vcpus.to_string())
        .arg("--seed")
        .arg(seed.to_string())
        .arg("--rounds")
        .arg(rounds.to_string())
        .arg("--ticks")
        .arg(ticks.to_string())
        .arg("--output")
        .arg(&run_output);
    if let Some(mode) = smp_progress.smp_progress_mode.as_deref() {
        command.arg("--smp-progress-mode").arg(mode);
    }
    if let Some(count) = smp_progress.smp_boundary_quantum {
        command.arg("--smp-boundary-quantum").arg(count.to_string());
    }
    if let Some(count) = smp_progress.smp_instruction_quantum {
        command
            .arg("--smp-instruction-quantum")
            .arg(count.to_string());
    }
    if let Some(profile) = smp_progress.smp_boundary_profile.as_deref() {
        command.arg("--smp-boundary-profile").arg(profile);
    }
    if let Some(initrd) = initrd.as_deref() {
        command.arg("--initrd").arg(initrd);
    }
    if let Some(disk_image) = disk_image.as_deref() {
        command.arg("--disk-image").arg(disk_image);
    }
    if let Some(extra_cmdline) = extra_cmdline.as_deref() {
        command.arg("--extra-cmdline").arg(extra_cmdline);
    }
    let status = match command.status() {
        Ok(status) => status,
        Err(error) => {
            eprintln!("Error: {error}");
            std::process::exit(1);
        }
    };
    // r[impl chaoscontrol.agent_investigation.candidate_validation_checkpoint_gate]
    let checkpoint_out = std::path::Path::new(&run_output).join("checkpoint.json");
    let bugs_found = if checkpoint_out.exists() {
        chaoscontrol_explore::load_checkpoint(&checkpoint_out)
            .ok()
            .map(|checkpoint| checkpoint.bugs.len())
    } else {
        None
    };
    let fresh_checkpoint_digest = if checkpoint_out.exists() {
        file_digest(&checkpoint_out)
            .ok()
            .and_then(|digest| Blake3Digest::parse(&format!("b3:{digest}")).ok())
    } else {
        None
    };
    let exit_code = status.code();
    let completed = matches!(exit_code, Some(0 | 1)) && checkpoint_out.exists();
    let outcome = chaoscontrol_explore::candidate_validation::ValidationOutcome {
        exit_code,
        completed,
        bugs_found,
        checkpoint_digest: fresh_checkpoint_digest,
    };
    let original_artifact = match chaoscontrol_explore::candidate_validation::ArtifactName::try_new(
        inspection.artifact,
    ) {
        Ok(artifact) => artifact,
        Err(error) => {
            eprintln!("Error: {error:?}");
            std::process::exit(1);
        }
    };
    let candidate =
        match chaoscontrol_explore::candidate_validation::CandidateArtifactList::try_new(candidate)
        {
            Ok(list) => list,
            Err(error) => {
                eprintln!("Error: {error:?}");
                std::process::exit(1);
            }
        };
    let profile = match chaoscontrol_explore::candidate_validation::ValidationProfile::try_new(
        seed,
        rounds,
        ticks,
        vcpus,
        extra_cmdline.as_deref().unwrap_or(""),
    ) {
        Ok(profile) => profile,
        Err(error) => {
            eprintln!("Error: {error:?}");
            std::process::exit(1);
        }
    };
    let receipt =
        match chaoscontrol_explore::candidate_validation::CandidateValidationReceipt::build(
            chaoscontrol_explore::candidate_validation::OriginalFailure {
                checkpoint_digest,
                artifact: original_artifact,
                bug_id: inspection.bug.bug_id,
                dedup_key: inspection.bug.dedup_key,
                tick: inspection.bug.tick,
            },
            candidate,
            profile,
            outcome,
        ) {
            Ok(receipt) => receipt,
            Err(error) => {
                eprintln!("Error: {error:?}");
                std::process::exit(1);
            }
        };
    if let Err(error) = receipt.verify() {
        eprintln!("Error: {error:?}");
        std::process::exit(1);
    }
    let json = match receipt.to_json() {
        Ok(json) => json,
        Err(error) => {
            eprintln!("Error: {error:?}");
            std::process::exit(1);
        }
    };
    if let Err(error) = std::fs::write(&receipt_path, json) {
        eprintln!("Error: {error}");
        std::process::exit(1);
    }
    eprintln!("Wrote candidate validation receipt to {}", receipt_path);
    if !completed {
        std::process::exit(1);
    }
}

// r[impl chaoscontrol.agent_investigation.candidate_artifact_identity]
fn cmd_candidate_identity(
    kernel: String,
    initrd: Option<String>,
    disk_image: Option<String>,
    output: Option<String>,
) {
    let mut artifacts = Vec::new();
    for (kind, path) in [
        ("kernel", Some(kernel)),
        ("initrd", initrd),
        ("disk_image", disk_image),
    ] {
        let Some(path) = path else { continue };
        let metadata = match std::fs::metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) => {
                eprintln!("Error: {path}: {error}");
                std::process::exit(1);
            }
        };
        let digest = match file_digest(std::path::Path::new(&path)) {
            Ok(digest) => digest,
            Err(error) => {
                eprintln!("Error: {path}: {error}");
                std::process::exit(1);
            }
        };
        artifacts.push(serde_json::json!({
            "kind": kind,
            "path": path,
            "size": metadata.len(),
            "digest": format!("b3:{digest}"),
        }));
    }
    let record = serde_json::json!({
        "schema": "chaoscontrol.candidate_identity.v1",
        "artifacts": artifacts,
        "non_claims": [
            "Content identity does not prove the artifact builds, boots, or fixes anything.",
            "A fresh run with new identities is required before any candidate claim.",
        ],
    });
    let mut json = match serde_json::to_string_pretty(&record) {
        Ok(json) => json,
        Err(error) => {
            eprintln!("Error: {error}");
            std::process::exit(1);
        }
    };
    json.push('\n');
    match output {
        Some(path) => {
            if let Err(error) = std::fs::write(&path, json) {
                eprintln!("Error: {error}");
                std::process::exit(1);
            }
            eprintln!("Wrote candidate identity to {}", path);
        }
        None => print!("{json}"),
    }
}

fn cmd_verify_checkpoint(
    checkpoint: String,
    expected_digest: Option<String>,
    structure_only: bool,
    output: Option<String>,
) {
    let checkpoint_path = Path::new(&checkpoint);
    if !checkpoint_path.exists() {
        eprintln!("Error: checkpoint file not found: {}", checkpoint);
        std::process::exit(1);
    }
    let mode = if structure_only {
        chaoscontrol_explore::CheckpointAdmissionMode::StructureOnly
    } else {
        chaoscontrol_explore::CheckpointAdmissionMode::Full
    };
    let verification = match chaoscontrol_explore::verify_checkpoint_with_options(
        checkpoint_path,
        expected_digest.as_deref(),
        mode,
    ) {
        Ok(verification) => verification,
        Err(error) => {
            eprintln!("Error: {error}");
            std::process::exit(1);
        }
    };
    let mut json = match serde_json::to_string_pretty(&verification) {
        Ok(json) => json,
        Err(error) => {
            eprintln!("Error: {error}");
            std::process::exit(1);
        }
    };
    json.push('\n');
    match output {
        Some(path) => {
            if let Err(error) = std::fs::write(&path, &json) {
                eprintln!("Error: {error}");
                std::process::exit(1);
            }
            eprintln!(
                "Checkpoint admission: valid={} bugs={} snapshots={}/{} to {}",
                verification.valid,
                verification.bugs_total,
                verification.snapshots_validated,
                verification.bugs_with_snapshot_ref,
                path
            );
        }
        None => print!("{json}"),
    }
    if !verification.valid {
        std::process::exit(1);
    }
}

fn cmd_inspect_bug(
    checkpoint: String,
    output: Option<String>,
    selector: chaoscontrol_explore::BugSelector,
) {
    let checkpoint_path = Path::new(&checkpoint);
    if !checkpoint_path.exists() {
        eprintln!("Error: checkpoint file not found: {}", checkpoint);
        std::process::exit(1);
    }
    let inspection = match chaoscontrol_explore::inspect_bug(checkpoint_path, selector) {
        Ok(inspection) => inspection,
        Err(error) => {
            eprintln!("Error: {error}");
            std::process::exit(1);
        }
    };
    let mut json = match serde_json::to_string_pretty(&inspection) {
        Ok(json) => json,
        Err(error) => {
            eprintln!("Error: {error}");
            std::process::exit(1);
        }
    };
    json.push('\n');
    match output {
        Some(path) => {
            if let Err(error) = std::fs::write(&path, json) {
                eprintln!("Error: {error}");
                std::process::exit(1);
            }
            eprintln!("Wrote bug inspection to {}", path);
        }
        None => print!("{json}"),
    }
}

fn cmd_list_bugs(
    checkpoint: String,
    output: Option<String>,
    filter: chaoscontrol_explore::BugListFilter,
) {
    let checkpoint_path = Path::new(&checkpoint);
    if !checkpoint_path.exists() {
        eprintln!("Error: checkpoint file not found: {}", checkpoint);
        std::process::exit(1);
    }
    let entries = match chaoscontrol_explore::list_bugs_with_filter(checkpoint_path, filter) {
        Ok(entries) => entries,
        Err(error) => {
            eprintln!("Error: {error}");
            std::process::exit(1);
        }
    };
    let mut json = match serde_json::to_string_pretty(&entries) {
        Ok(json) => json,
        Err(error) => {
            eprintln!("Error: {error}");
            std::process::exit(1);
        }
    };
    json.push('\n');
    match output {
        Some(path) => {
            if let Err(error) = std::fs::write(&path, json) {
                eprintln!("Error: {error}");
                std::process::exit(1);
            }
            eprintln!("Listed {} bug(s) to {}", entries.len(), path);
        }
        None => print!("{json}"),
    }
}

fn cmd_export_bugs(
    checkpoint: String,
    output: Option<String>,
    overwrite: bool,
    filter: CheckpointBugExportFilter,
) {
    let checkpoint_path = Path::new(&checkpoint);
    if !checkpoint_path.exists() {
        eprintln!("Error: checkpoint file not found: {}", checkpoint);
        std::process::exit(EXIT_ERROR);
    }

    let output_dir = output.unwrap_or_else(|| {
        checkpoint_path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .to_string_lossy()
            .into_owned()
    });

    match export_checkpoint_bugs_with_filter(&checkpoint, &output_dir, overwrite, filter) {
        Ok(summary) => {
            eprintln!(
                "Exported {} checkpoint bug artifact(s) to {} (matched {}/{} bug(s))",
                summary.bugs_written, output_dir, summary.bugs_matched, summary.bugs_scanned
            );
            if summary.snapshot_refs_validated > 0 {
                eprintln!(
                    "Validated {} replay parent snapshot reference(s)",
                    summary.snapshot_refs_validated
                );
            }
        }
        Err(e) => {
            eprintln!("Error: failed to export checkpoint bugs: {}", e);
            std::process::exit(EXIT_ERROR);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn cmd_run(
    kernel: String,
    initrd: Option<String>,
    seed: u64,
    vms: PositiveUsize,
    rounds: PositiveU64,
    branches: PositiveUsize,
    ticks: PositiveU64,
    quantum: PositiveU64,
    vcpus: PositiveUsize,
    smp_progress: SmpProgressArgs,
    scheduling: String,
    max_frontier: PositiveUsize,
    output: Option<String>,
    disk_image: Option<String>,
    extra_cmdline: Option<String>,
    mode: GateMode,
    bootstrap_budget: PositiveU64,
    dlog: Option<String>,
    dlog_register_interval: u64,
    dlog_memory_hash: bool,
    workers: usize,
    rare_edge_threshold: u8,
    rare_edge_weight: f64,
    havoc_after_stale: u64,
    havoc_mutations: Vec<u32>,
    stale_round_limit: u64,
    strict_memory: bool,
    memory_mb: MemoryMb,
    auto_minimize: bool,
    dashboard: bool,
    dashboard_port: u16,
    dashboard_host: String,
    scenario: Option<String>,
    scenario_phase_ticks: u64,
    scenario_turns: usize,
    min_assertion_exercise: usize,
    emit_metrics: bool,
    metrics_file: Option<String>,
    frontier_policy: FrontierPolicy,
    random_faults: bool,
    json: bool,
) {
    let (smp_progress_mode, smp_progress_budget) = smp_progress.resolve_or_exit(vcpus.get());
    eprintln!("SMP progress: {smp_progress_mode:?}, budget {smp_progress_budget:?}");
    let scheduling_strategy = scheduling_strategy(&scheduling, smp_progress_budget);
    let memory_size = memory_mb.bytes();
    let mut vm_config = VmConfig {
        memory_size,
        num_vcpus: vcpus.get(),
        smp_progress_mode,
        smp_progress_budget,
        scheduling_strategy,
        extra_cmdline: extra_cmdline.clone(),
        dlog_register_interval,
        dlog_memory_hash,
        serial_mirror: if json {
            chaoscontrol_vmm::vm::SerialMirrorTarget::Stderr
        } else {
            chaoscontrol_vmm::vm::SerialMirrorTarget::Stdout
        },
        ..Default::default()
    };
    apply_declared_smp_profile(&mut vm_config);
    // Parse scenario config
    let scenario_config = scenario.map(|name| {
        let family = chaoscontrol_fault::scenario::ScenarioFamily::from_str_loose(&name)
            .unwrap_or_else(|| {
                eprintln!("Error: unknown scenario family '{}'. Available: network-ring, volatile-write-ring, degraded-io-ring", name);
                std::process::exit(EXIT_ERROR);
            });
        chaoscontrol_fault::scenario::ScenarioConfig::new(family, vms.get(), scenario_phase_ticks, scenario_turns)
    });

    // Validate inputs
    if frontier_policy.is_legacy_diagnostic() && output.is_none() {
        eprintln!(
            "Error: {}",
            chaoscontrol_explore::explorer::ExploreError::LegacyDiagnosticWithoutOutput
        );
        std::process::exit(EXIT_ERROR);
    }
    if !frontier_policy.is_legacy_diagnostic() {
        admit_committed_campaign_cutover();
    }
    if !Path::new(&kernel).exists() {
        eprintln!("Error: kernel file not found: {}", kernel);
        std::process::exit(EXIT_ERROR);
    }

    if let Some(ref initrd_path) = initrd {
        if !Path::new(initrd_path).exists() {
            eprintln!("Error: initrd file not found: {}", initrd_path);
            std::process::exit(EXIT_ERROR);
        }
    }

    let kernel_blake3 = match file_digest(Path::new(&kernel)) {
        Ok(hex) => Blake3Digest::from_hex(&hex),
        Err(error) => {
            eprintln!("Error: failed to hash kernel {}: {error}", kernel);
            std::process::exit(EXIT_ERROR);
        }
    };
    let initrd_blake3 = match initrd.as_deref() {
        Some(path) => match file_digest(Path::new(path)) {
            Ok(hex) => Some(Blake3Digest::from_hex(&hex)),
            Err(error) => {
                eprintln!("Error: failed to hash initrd {}: {error}", path);
                std::process::exit(EXIT_ERROR);
            }
        },
        None => None,
    };

    if let Some(ref disk_image_path) = disk_image {
        if !Path::new(disk_image_path).exists() {
            eprintln!("Error: disk image file not found: {}", disk_image_path);
            std::process::exit(EXIT_ERROR);
        }
    }

    // Create output directory if specified
    if let Some(ref output_dir) = output {
        if let Err(e) = fs::create_dir_all(output_dir) {
            eprintln!("Error: failed to create output directory: {}", e);
            std::process::exit(EXIT_ERROR);
        }
    }

    // Memory check
    let estimated_mb = memory_mb.aggregate_mb(vms).unwrap_or_else(|| {
        eprintln!(
            "Error: estimated VM memory overflows ({vms} VMs * {memory_mb} MiB exceeds usize::MAX)"
        );
        std::process::exit(EXIT_ERROR);
    });
    if let Err(e) = chaoscontrol_explore::memory::check_memory(estimated_mb, strict_memory) {
        eprintln!("Error: {}", e);
        std::process::exit(EXIT_ERROR);
    }

    let exploration_mode = mode.into_exploration_mode();

    // Build configuration
    let smp = vm_config.num_vcpus > 1;
    let config = ExplorerConfig {
        num_vms: vms.get(),
        vm_config,
        kernel_path: kernel.clone(),
        initrd_path: initrd.clone(),
        seed,
        branch_factor: branches.get(),
        ticks_per_branch: ticks.get(),
        max_rounds: rounds.get(),
        max_frontier: max_frontier.get(),
        quantum: quantum.get(),
        scheduling_strategy,
        mutation: mutation_config(smp, smp_progress_budget),
        exploration_mode,
        coverage_gpa: COVERAGE_BITMAP_ADDR,
        output_dir: output.clone(),
        disk_image_path: disk_image.clone(),
        bootstrap_budget: bootstrap_budget.get(),
        dlog_dir: dlog.as_ref().map(std::path::PathBuf::from),
        dlog_register_interval,
        dlog_memory_hash,
        num_workers: workers,
        stale_round_limit,
        schedule_diversity: smp,
        rare_edge_threshold,
        rare_edge_weight,
        havoc_after_stale,
        havoc_mutations: [
            havoc_mutations.first().copied().unwrap_or(4),
            havoc_mutations.get(1).copied().unwrap_or(16),
        ],
        scenario: scenario_config.clone(),
        emit_metrics,
        metrics_file: metrics_file.clone().map(std::path::PathBuf::from),
        frontier_policy,
        random_faults,
    };

    eprintln!("═══════════════════════════════════════════════════════════════════════");
    eprintln!("  ChaosControl Exploration");
    eprintln!("═══════════════════════════════════════════════════════════════════════");
    eprintln!();
    eprintln!("Configuration:");
    eprintln!("  Kernel:         {}", kernel);
    if let Some(ref initrd_path) = initrd {
        eprintln!("  Initrd:         {}", initrd_path);
    }
    eprintln!("  VMs:            {}", vms);
    eprintln!("  Seed:           {}", seed);
    eprintln!("  Rounds:         {}", rounds);
    eprintln!("  Branches/round: {}", branches);
    eprintln!("  Ticks/branch:   {}", ticks);
    eprintln!("  Quantum:        {}", quantum);
    eprintln!("  vCPUs/VM:       {}", vcpus);
    eprintln!("  Scheduling:     {}", scheduling);
    eprintln!("  Mode:           {}", mode);
    eprintln!("  Max frontier:   {}", max_frontier);
    eprintln!("  Frontier policy: {}", frontier_policy);
    eprintln!("  Random faults:  {}", random_faults);
    eprintln!("  Bootstrap:      {} ticks", bootstrap_budget);
    if let Some(ref disk_image_path) = disk_image {
        eprintln!("  Disk image:     {}", disk_image_path);
    }
    if let Some(ref dlog_dir) = dlog {
        eprintln!("  Dlog dir:       {}", dlog_dir);
    }
    if let Some(ref extra) = extra_cmdline {
        eprintln!("  Extra cmdline:  {}", extra);
    }
    if let Some(ref output_dir) = output {
        eprintln!("  Output:         {}", output_dir);
    }
    if emit_metrics {
        eprintln!(
            "  Metrics:        {}",
            metrics_file.as_deref().unwrap_or("stderr")
        );
    }
    if let Some(ref sc) = scenario_config {
        eprintln!(
            "  Scenario:       {} ({} turns, {} ns/phase)",
            sc.family, sc.turns, sc.phase_ticks
        );
    }
    eprintln!();
    eprintln!("Starting exploration...");
    eprintln!();

    // Create explorer and run
    let config_for_minimize = config.clone();
    let mut explorer = Explorer::new(config);

    // Start dashboard if requested
    #[cfg(feature = "dashboard")]
    if dashboard {
        match chaoscontrol_explore::server::start(&dashboard_host, dashboard_port) {
            Some(sink) => {
                eprintln!("Dashboard: http://{}:{}", dashboard_host, dashboard_port);
                explorer.set_event_sink(sink);
            }
            None => {
                eprintln!(
                    "Warning: failed to start dashboard on {}:{}",
                    dashboard_host, dashboard_port
                );
            }
        }
    }
    #[cfg(not(feature = "dashboard"))]
    if dashboard {
        eprintln!("Warning: dashboard feature not enabled. Rebuild with --features dashboard");
    }
    let _ = (dashboard, dashboard_port, dashboard_host);

    // Run with progress tracking
    let report = match run_with_progress(&mut explorer) {
        Ok(r) => r,
        Err(e) => {
            eprintln!();
            eprintln!(
                "Exploration failed: {}",
                chaoscontrol_explore::outcomes::format_error_chain(&e)
            );
            std::process::exit(EXIT_ERROR);
        }
    };

    eprintln!();
    eprintln!("Exploration complete!");
    eprintln!();

    let marker_coverage = match explorer.marker_coverage_report() {
        Ok(coverage) => coverage,
        Err(error) => {
            eprintln!("Branch-marker evidence is invalid: {error:?}");
            std::process::exit(EXIT_ERROR);
        }
    };
    let assertion_summary = match validate_exploration_output(&report, vms.get()) {
        Ok(summary) => summary,
        Err(error) => {
            eprintln!("Exploration evidence is invalid: {error}");
            std::process::exit(EXIT_ERROR);
        }
    };

    let floor_failures =
        min_assertion_exercise_failures(&report.assertion_details, min_assertion_exercise);
    let run_summary = chaoscontrol_explore::run_summary::RunSummaryV1::from_exploration(
        &report,
        &config_for_minimize,
        min_assertion_exercise,
        floor_failures,
        kernel_blake3,
        initrd_blake3,
    );
    let run_summary_json = match serde_json::to_string_pretty(&run_summary) {
        Ok(serialized) => serialized,
        Err(error) => {
            eprintln!("Exploration run summary serialization failed: {error}");
            std::process::exit(EXIT_ERROR);
        }
    };

    // Format and print the validated report (or canonical JSON summary when --json).
    let formatted = format_report(&report);
    if json {
        println!("{run_summary_json}");
    } else {
        println!("{}", formatted);
    }

    // Save output if requested.
    if let Some(ref output_dir) = output {
        if let Err(error) = persist_exploration_outputs(
            output_dir,
            &report,
            &formatted,
            &assertion_summary,
            vms.get(),
        )
        .and_then(|()| persist_marker_coverage(output_dir, &marker_coverage))
        .and_then(|()| persist_run_summary(output_dir, &run_summary_json))
        {
            eprintln!("Exploration output failed: {error}");
            std::process::exit(EXIT_ERROR);
        }
    }

    // Auto-minimize bugs if requested
    if auto_minimize && !report.bugs.is_empty() {
        if chaoscontrol_explore::signal::shutdown_requested() {
            eprintln!("Auto-minimize failed: exploration was interrupted");
            std::process::exit(EXIT_ERROR);
        } else if let Some(ref output_dir) = output {
            if let Err(error) = auto_minimize_bugs(&report.bugs, &config_for_minimize, output_dir) {
                eprintln!("Auto-minimize failed: {error}");
                std::process::exit(EXIT_ERROR);
            }
        } else {
            eprintln!("Auto-minimize requires an output directory");
            std::process::exit(EXIT_ERROR);
        }
    }

    if floor_failures > 0 {
        eprintln!(
            "Assertion exercise floor failed: {} guest/category group(s) below {} exercised assertions",
            floor_failures, min_assertion_exercise
        );
        std::process::exit(3);
    }

    // Exit with the bugs-found status when findings exist.
    if !report.bugs.is_empty() {
        std::process::exit(EXIT_BUGS_FOUND);
    }
}

fn run_with_progress(
    explorer: &mut Explorer,
) -> Result<
    chaoscontrol_explore::explorer::ExplorationReport,
    chaoscontrol_explore::explorer::ExploreError,
> {
    // We need to manually run the exploration loop to inject progress output
    // Since Explorer::run() doesn't expose round-by-round progress, we'll
    // use the stats() method to track progress after each internal step.

    // For now, just call run() and poll stats periodically if we could.
    // But Explorer::run() is blocking, so we'll just run it and report at the end.
    // To get per-round progress, we'd need Explorer to have a callback or iterator.

    // Actually, looking at the Explorer implementation, it uses log::info! internally
    // for progress. So with env_logger, that will show progress automatically.

    // Let's just call run() - the internal logging will show progress
    explorer.run()
}

#[allow(clippy::too_many_arguments)]
fn cmd_campaign(
    kernel: String,
    initrd: Option<String>,
    seed: u64,
    vms: PositiveUsize,
    rounds: PositiveU64,
    branches: PositiveUsize,
    ticks: PositiveU64,
    quantum: PositiveU64,
    vcpus: PositiveUsize,
    smp_progress: SmpProgressArgs,
    scheduling: String,
    max_frontier: PositiveUsize,
    output: String,
    disk_image: Option<String>,
    extra_cmdline: Option<String>,
    mode: GateMode,
    bootstrap_budget: PositiveU64,
    campaign_seeds: CampaignSeedCount,
    seeds: Option<ValidatedSeedSet>,
    workers: usize,
    workers_per_seed: usize,
    rare_edge_threshold: u8,
    rare_edge_weight: f64,
    havoc_after_stale: u64,
    havoc_mutations: Vec<u32>,
    stale_round_limit: u64,
    strict_memory: bool,
    memory_mb: MemoryMb,
    auto_minimize: bool,
    dashboard: bool,
    #[cfg_attr(not(feature = "dashboard"), allow(unused_variables))] dashboard_port: u16,
    #[cfg_attr(not(feature = "dashboard"), allow(unused_variables))] dashboard_host: String,
    scenario: Option<String>,
    scenario_phase_ticks: u64,
    scenario_turns: usize,
    min_assertion_exercise: usize,
    frontier_policy: FrontierPolicy,
    random_faults: bool,
    json: bool,
) {
    let (smp_progress_mode, smp_progress_budget) = smp_progress.resolve_or_exit(vcpus.get());
    eprintln!("SMP progress: {smp_progress_mode:?}, budget {smp_progress_budget:?}");
    let scheduling_strategy = scheduling_strategy(&scheduling, smp_progress_budget);
    let memory_size = memory_mb.bytes();
    let mut vm_config = VmConfig {
        memory_size,
        num_vcpus: vcpus.get(),
        smp_progress_mode,
        smp_progress_budget,
        scheduling_strategy,
        extra_cmdline,
        serial_mirror: if json {
            chaoscontrol_vmm::vm::SerialMirrorTarget::Stderr
        } else {
            chaoscontrol_vmm::vm::SerialMirrorTarget::Stdout
        },
        ..VmConfig::default()
    };
    apply_declared_smp_profile(&mut vm_config);
    // Parse scenario config
    let scenario_config = scenario.map(|name| {
        let family = chaoscontrol_fault::scenario::ScenarioFamily::from_str_loose(&name)
            .unwrap_or_else(|| {
                eprintln!("Error: unknown scenario family '{}'. Available: network-ring, volatile-write-ring, degraded-io-ring", name);
                std::process::exit(EXIT_ERROR);
            });
        chaoscontrol_fault::scenario::ScenarioConfig::new(family, vms.get(), scenario_phase_ticks, scenario_turns)
    });

    // Start dashboard if requested.
    #[cfg(feature = "dashboard")]
    let _dashboard_tx = if dashboard {
        chaoscontrol_explore::server::start(&dashboard_host, dashboard_port)
    } else {
        None
    };
    #[cfg(not(feature = "dashboard"))]
    if dashboard {
        eprintln!("Warning: dashboard feature not enabled, ignoring --dashboard");
    }

    // Validate inputs
    if !Path::new(&kernel).exists() {
        eprintln!("Error: kernel file not found: {}", kernel);
        std::process::exit(EXIT_ERROR);
    }

    if let Some(ref initrd_path) = initrd {
        if !Path::new(initrd_path).exists() {
            eprintln!("Error: initrd file not found: {}", initrd_path);
            std::process::exit(EXIT_ERROR);
        }
    }

    if let Some(ref disk_image_path) = disk_image {
        if !Path::new(disk_image_path).exists() {
            eprintln!("Error: disk image file not found: {}", disk_image_path);
            std::process::exit(EXIT_ERROR);
        }
    }

    let kernel_blake3 = match file_digest(Path::new(&kernel)) {
        Ok(hex) => Blake3Digest::from_hex(&hex),
        Err(error) => {
            eprintln!("Error: failed to hash kernel {}: {error}", kernel);
            std::process::exit(EXIT_ERROR);
        }
    };
    let initrd_blake3 = match initrd.as_deref() {
        Some(path) => match file_digest(Path::new(path)) {
            Ok(hex) => Some(Blake3Digest::from_hex(&hex)),
            Err(error) => {
                eprintln!("Error: failed to hash initrd {}: {error}", path);
                std::process::exit(EXIT_ERROR);
            }
        },
        None => None,
    };
    let disk_image_blake3 = match disk_image.as_deref() {
        Some(path) => match file_digest(Path::new(path)) {
            Ok(hex) => Some(Blake3Digest::from_hex(&hex)),
            Err(error) => {
                eprintln!("Error: failed to hash disk image {}: {error}", path);
                std::process::exit(EXIT_ERROR);
            }
        },
        None => None,
    };

    if workers > 1 {
        eprintln!("Warning: --workers ignored in campaign mode, use --workers-per-seed instead");
    }

    // Resolve and validate the campaign seed set before launching any VMs.
    let validated_seeds = match seeds {
        Some(explicit) => explicit,
        None => {
            match ValidatedSeedSet::from_base_and_count(seed, campaign_seeds.as_positive_usize()) {
                Ok(seed_set) => seed_set,
                Err(error) => {
                    eprintln!("Error: {error}");
                    std::process::exit(EXIT_ERROR);
                }
            }
        }
    };

    // Compute effective workers per seed.
    let seed_list_len = validated_seeds.len();
    let cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1);
    let effective_workers_per_seed = chaoscontrol_explore::campaign::resolve_workers_per_seed(
        workers_per_seed,
        cores,
        seed_list_len,
        vms.get(),
        branches.get(),
    );
    if workers_per_seed == 0 {
        eprintln!(
            "Auto workers-per-seed: {} ({} cores / ({} seeds × {} VMs), capped by {} branches)",
            effective_workers_per_seed, cores, seed_list_len, vms, branches
        );
    }

    // Memory check
    let estimated_mb = memory_mb
        .campaign_aggregate_mb(seed_list_len, vms)
        .unwrap_or_else(|| {
            eprintln!(
                "Error: estimated campaign memory overflows ({seed_list_len} seeds * {vms} VMs * {memory_mb} MiB exceeds usize::MAX)"
            );
            std::process::exit(EXIT_ERROR);
        });
    if let Err(e) = chaoscontrol_explore::memory::check_memory(estimated_mb, strict_memory) {
        eprintln!("Error: {}", e);
        std::process::exit(EXIT_ERROR);
    }

    let exploration_mode = mode.into_exploration_mode();

    let smp = vm_config.num_vcpus > 1;
    let base_config = ExplorerConfig {
        num_vms: vms.get(),
        vm_config,
        kernel_path: kernel,
        initrd_path: initrd,
        seed, // overridden per-seed by CampaignRunner
        branch_factor: branches.get(),
        ticks_per_branch: ticks.get(),
        max_rounds: rounds.get(),
        max_frontier: max_frontier.get(),
        quantum: quantum.get(),
        scheduling_strategy,
        mutation: mutation_config(smp, smp_progress_budget),
        exploration_mode,
        coverage_gpa: COVERAGE_BITMAP_ADDR,
        output_dir: None, // set per-seed by CampaignRunner
        disk_image_path: disk_image,
        bootstrap_budget: bootstrap_budget.get(),
        dlog_dir: None,
        dlog_register_interval: 0,
        dlog_memory_hash: false,
        num_workers: effective_workers_per_seed,
        stale_round_limit,
        schedule_diversity: smp,
        rare_edge_threshold,
        rare_edge_weight,
        havoc_after_stale,
        havoc_mutations: [
            havoc_mutations.first().copied().unwrap_or(4),
            havoc_mutations.get(1).copied().unwrap_or(16),
        ],
        scenario: scenario_config,
        emit_metrics: false,
        metrics_file: None,
        frontier_policy,
        random_faults,
    };

    let base_config_for_minimize = base_config.clone();
    let validated_seeds_for_summary = validated_seeds.clone();
    let campaign_config =
        CampaignConfig::from_validated_seeds(validated_seeds, base_config, output.clone());

    let runner = CampaignRunner::new(campaign_config)
        .with_min_assertion_exercise(min_assertion_exercise);
    match runner.run() {
        Ok(report) => {
            let finalized = match finalize_campaign_report(
                &report,
                &base_config_for_minimize,
                &validated_seeds_for_summary,
                min_assertion_exercise,
                kernel_blake3,
                initrd_blake3,
                disk_image_blake3,
            ) {
                Ok(finalized) => finalized,
                Err(error) => {
                    eprintln!("Error preparing campaign evidence: {error}");
                    std::process::exit(EXIT_ERROR);
                }
            };
            if let Err(error) = persist_campaign_outputs(&output, &finalized.prepared)
                .and_then(|()| persist_campaign_summary(&output, &finalized.summary_json))
            {
                eprintln!("Error writing campaign evidence: {error}");
                std::process::exit(EXIT_ERROR);
            }

            // Auto-minimize campaign bugs
            if auto_minimize && !report.bugs.is_empty() {
                if chaoscontrol_explore::signal::shutdown_requested() {
                    eprintln!("Auto-minimize failed: campaign was interrupted");
                    std::process::exit(EXIT_ERROR);
                } else {
                    let min_dir = format!("{}/minimized", output);
                    if let Err(error) = fs::create_dir_all(&min_dir) {
                        eprintln!("Error creating minimization directory: {error}");
                        std::process::exit(EXIT_ERROR);
                    }
                    if let Err(error) = auto_minimize_bugs(
                        &finalized.prepared.bugs,
                        &base_config_for_minimize,
                        &min_dir,
                    ) {
                        eprintln!("Auto-minimize failed: {error}");
                        std::process::exit(EXIT_ERROR);
                    }
                }
            }

            emit_and_exit_campaign_outcome(
                &finalized,
                min_assertion_exercise,
                report.failed_seeds.len(),
                json,
            );
        }
        Err(e) => {
            eprintln!(
                "Campaign failed: {}",
                chaoscontrol_explore::outcomes::format_error_chain(&e)
            );
            std::process::exit(EXIT_ERROR);
        }
    }
}

fn validate_exploration_output(
    report: &chaoscontrol_explore::explorer::ExplorationReport,
    num_vms: usize,
) -> Result<AssertionSummaryV2, String> {
    let summary = AssertionSummaryV2::from_exploration(report).map_err(|error| {
        format!(
            "invalid assertion summary: {error}; catalog_status={:?}; collision_safe={}; details={}; conflicts={:?}",
            report.assertion_catalog_status,
            report.collision_safe_assertion_evidence,
            report.assertion_details.len(),
            report.assertion_identity_conflicts,
        )
    })?;
    chaoscontrol_explore::bug::identity::validate_reported_bug_identities(
        &report.bugs,
        summary.assertions(),
    )
    .map_err(|error| format!("invalid bug collection: {error}"))?;
    for bug in &report.bugs {
        if bug.replay_parent_depth == 0 {
            if bug.replay_parent_snapshot_ref.is_some() {
                return Err(format!(
                    "bug {} has an unexpected snapshot reference",
                    bug.bug_id
                ));
            }
            continue;
        }
        if let Some(snapshot) = bug.snapshot.as_ref() {
            snapshot
                .validate_assertion_evidence(num_vms, &bug.assertion_identity)
                .map_err(|error| {
                    format!(
                        "bug {} replay parent snapshot is invalid: {error}",
                        bug.bug_id
                    )
                })?;
        } else if bug.replay_parent_snapshot_ref.is_none() {
            return Err(format!("bug {} has no replay parent snapshot", bug.bug_id));
        }
    }
    Ok(summary)
}

fn persist_marker_coverage(
    output: &str,
    coverage: &chaoscontrol_explore::marker_branching::MarkerCoverageReport,
) -> Result<(), String> {
    let bytes = serde_json::to_vec_pretty(coverage)
        .map_err(|error| format!("serialize branch-marker coverage: {error}"))?;
    let path = std::path::Path::new(output).join("branch-marker-coverage.json");
    write_atomic_replacing(&path, &bytes)
}

fn persist_run_summary(output: &str, run_summary_json: &str) -> Result<(), String> {
    let path = std::path::Path::new(output).join("run_summary.json");
    write_atomic_replacing(&path, run_summary_json.as_bytes())
}

fn persist_campaign_summary(output: &str, campaign_summary_json: &str) -> Result<(), String> {
    let path = std::path::Path::new(output).join("campaign_summary.json");
    write_atomic_replacing(&path, campaign_summary_json.as_bytes())
}

fn cmd_pack_initrd(guest_bin: String, output: String, bundle_shared_libs: bool, json: bool) {
    let receipt = match chaoscontrol_explore::initrd::pack_initrd_with_options(
        Path::new(&guest_bin),
        Path::new(&output),
        bundle_shared_libs,
    ) {
        Ok(receipt) => receipt,
        Err(error) => {
            eprintln!("Error: {error}");
            std::process::exit(EXIT_ERROR);
        }
    };
    if json {
        match serde_json::to_string_pretty(&receipt) {
            Ok(serialized) => println!("{serialized}"),
            Err(error) => {
                eprintln!("Error: failed to serialize initrd receipt: {error}");
                std::process::exit(EXIT_ERROR);
            }
        }
    } else {
        println!(
            "Packed initrd {} ({} bytes, guest {} bytes, guest_bin_blake3={}, initrd_blake3={})",
            receipt.output,
            receipt.initrd_bytes,
            receipt.guest_bin_bytes,
            receipt.guest_bin_blake3,
            receipt.initrd_blake3,
        );
    }
}

fn persist_exploration_outputs(
    output: &str,
    report: &chaoscontrol_explore::explorer::ExplorationReport,
    formatted: &str,
    assertion_summary: &AssertionSummaryV2,
    num_vms: usize,
) -> Result<(), String> {
    use chaoscontrol_replay::snapshot_store::SnapshotStore;

    let output = Path::new(output);
    let snapshot_store = chaoscontrol_replay::snapshot_store::FileSnapshotStore::new(output);
    for bug in &report.bugs {
        if let Some(reference) = bug.replay_parent_snapshot_ref.as_ref() {
            let snapshot = snapshot_store
                .get_snapshot(reference)
                .map_err(|error| format!("bug {} snapshot load failed: {error}", bug.bug_id))?;
            snapshot
                .validate_assertion_evidence(num_vms, &bug.assertion_identity)
                .map_err(|error| format!("bug {} snapshot identity: {error}", bug.bug_id))?;
        }
    }

    let assertions_path = output.join("assertions.json");
    match fs::remove_file(&assertions_path) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(format!("cannot remove stale assertion summary: {error}")),
    }

    let mut bug_outputs = Vec::with_capacity(report.bugs.len());
    let mut replay_parents = std::collections::BTreeMap::<
        _,
        chaoscontrol_replay::snapshot_store::ReplayParentSnapshotRef,
    >::new();
    for bug in &report.bugs {
        let mut serialized: chaoscontrol_explore::checkpoint::SerializableBug = bug.into();
        if bug.replay_parent_depth > 0 && serialized.replay_parent_snapshot_ref.is_none() {
            let snapshot = bug
                .snapshot
                .as_ref()
                .ok_or_else(|| format!("bug {} has no replay parent snapshot", bug.bug_id))?;
            let key = (std::sync::Arc::as_ptr(snapshot), bug.replay_parent_depth);
            let reference = if let Some(reference) = replay_parents.get(&key) {
                reference.clone()
            } else {
                let reference = snapshot_store
                    .put_snapshot(snapshot, bug.replay_parent_depth)
                    .map_err(|error| {
                        format!("bug {} snapshot persistence failed: {error}", bug.bug_id)
                    })?;
                replay_parents.insert(key, reference.clone());
                reference
            };
            serialized.replay_parent_snapshot_ref = Some(reference);
        }
        if bug.replay_parent_depth == 0 {
            serialized.replay_parent_snapshot_ref = None;
        }
        chaoscontrol_explore::corpus::BugReport::try_from(&serialized)
            .map_err(|error| format!("bug {} carrier validation failed: {error}", bug.bug_id))?;
        let bytes = serde_json::to_vec_pretty(&serialized)
            .map_err(|error| format!("bug {} serialization failed: {error}", bug.bug_id))?;
        bug_outputs.push((output.join(format!("bug_{}.json", bug.bug_id)), bytes));
    }

    let report_path = output.join("report.txt");
    write_atomic_replacing(&report_path, formatted.as_bytes())?;
    for (path, bytes) in bug_outputs {
        write_new_or_exact_bug(&path, &bytes)?;
    }
    write_assertion_summary(&assertions_path, || Ok(assertion_summary.clone()))?;
    Ok(())
}

struct PreparedCampaignOutputs {
    formatted: String,
    json: String,
    assertions: AssertionSummaryV2,
    bugs: Vec<chaoscontrol_explore::corpus::BugReport>,
}

fn prepare_campaign_outputs(
    report: &chaoscontrol_explore::campaign::CampaignReport,
) -> Result<PreparedCampaignOutputs, String> {
    let bugs = chaoscontrol_explore::campaign::campaign_bugs_for_minimization(report)
        .map_err(|error| format!("invalid bug collection: {error}"))?;
    let assertions = AssertionSummaryV2::from_campaign(report)
        .map_err(|error| format!("invalid assertion summary: {error}"))?;
    let json = serde_json::to_string_pretty(report)
        .map_err(|error| format!("report serialization failed: {error}"))?;
    Ok(PreparedCampaignOutputs {
        formatted: format_campaign_report(report),
        json,
        assertions,
        bugs,
    })
}

fn persist_campaign_outputs(
    output: &str,
    prepared: &PreparedCampaignOutputs,
) -> Result<(), String> {
    fs::create_dir_all(output)
        .map_err(|error| format!("cannot create output directory: {error}"))?;
    let output = Path::new(output);
    let assertions_path = output.join("assertions.json");
    match fs::remove_file(&assertions_path) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(format!("cannot remove stale assertion summary: {error}")),
    }
    let text_path = output.join("campaign_report.txt");
    write_atomic_replacing(&text_path, prepared.formatted.as_bytes())?;
    let json_path = output.join("campaign_report.json");
    write_atomic_replacing(&json_path, prepared.json.as_bytes())?;
    write_assertion_summary(&assertions_path, || Ok(prepared.assertions.clone()))?;
    Ok(())
}

/// A legacy-diagnostic checkpoint or progress file was resumed without an
/// explicit `--frontier-policy`; legacy is never selected implicitly.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct ImplicitLegacyDiagnosticResume;

impl std::fmt::Display for ImplicitLegacyDiagnosticResume {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "the run was recorded under the {legacy} frontier policy, which is never selected implicitly; pass --frontier-policy {legacy} to continue the diagnostic run, or --frontier-policy {campaign} to switch (outputs stay release-ineligible either way)",
            legacy = FrontierPolicy::LegacyDiagnostic,
            campaign = FrontierPolicy::Campaign,
        )
    }
}

impl std::error::Error for ImplicitLegacyDiagnosticResume {}

/// Frontier policy for a resumed run: an explicit `--frontier-policy` wins;
/// otherwise the recorded policy (Campaign for files written before the
/// policy existed), except that a recorded legacy-diagnostic policy is
/// refused without an explicit selection.
// r[impl chaoscontrol.campaign_policy.rollback]
fn resume_frontier_policy(
    explicit: Option<FrontierPolicy>,
    recorded: FrontierPolicy,
) -> Result<FrontierPolicy, ImplicitLegacyDiagnosticResume> {
    match (explicit, recorded) {
        (Some(explicit), _) => Ok(explicit),
        (None, FrontierPolicy::LegacyDiagnostic) => Err(ImplicitLegacyDiagnosticResume),
        (None, FrontierPolicy::Campaign) => Ok(FrontierPolicy::Campaign),
    }
}

fn campaign_exit_outcome(
    report: &chaoscontrol_explore::campaign::CampaignReport,
    floor_failures: usize,
) -> chaoscontrol_explore::outcomes::ExplorerOutcome {
    use chaoscontrol_explore::outcomes::ExplorerOutcome;

    if !report.failed_seeds.is_empty() {
        ExplorerOutcome::Failure
    } else if floor_failures > 0 {
        ExplorerOutcome::AssertionFloor
    } else if !report.bugs.is_empty() {
        ExplorerOutcome::BugsFound
    } else {
        ExplorerOutcome::Clean
    }
}

struct FinalizedCampaignOutputs {
    prepared: PreparedCampaignOutputs,
    #[cfg_attr(not(test), allow(dead_code))]
    summary: chaoscontrol_explore::run_summary::CampaignSummaryV1,
    summary_json: String,
    floor_failures: usize,
    outcome: chaoscontrol_explore::outcomes::ExplorerOutcome,
}

#[allow(clippy::too_many_arguments)]
fn finalize_campaign_report(
    report: &chaoscontrol_explore::campaign::CampaignReport,
    base_config: &ExplorerConfig,
    validated_seeds: &ValidatedSeedSet,
    min_assertion_exercise: usize,
    kernel_blake3: Blake3Digest,
    initrd_blake3: Option<Blake3Digest>,
    disk_image_blake3: Option<Blake3Digest>,
) -> Result<FinalizedCampaignOutputs, String> {
    let prepared = prepare_campaign_outputs(report)?;
    let floor_failures =
        min_assertion_exercise_failures(&report.assertion_details, min_assertion_exercise);
    let summary = chaoscontrol_explore::run_summary::CampaignSummaryV1::from_campaign(
        report,
        base_config,
        validated_seeds,
        min_assertion_exercise,
        floor_failures,
        kernel_blake3,
        initrd_blake3,
        disk_image_blake3,
    );
    let summary_json = serde_json::to_string_pretty(&summary)
        .map_err(|error| format!("campaign summary serialization failed: {error}"))?;
    let outcome = campaign_exit_outcome(report, floor_failures);
    Ok(FinalizedCampaignOutputs {
        prepared,
        summary,
        summary_json,
        floor_failures,
        outcome,
    })
}

fn emit_and_exit_campaign_outcome(
    finalized: &FinalizedCampaignOutputs,
    min_assertion_exercise: usize,
    failed_seed_count: usize,
    json: bool,
) {
    if json {
        println!("{}", finalized.summary_json);
    } else {
        println!("{}\n", finalized.prepared.formatted);
    }

    if finalized.floor_failures > 0 {
        eprintln!(
            "Assertion exercise floor failed: {} guest/category group(s) below {} exercised assertions",
            finalized.floor_failures, min_assertion_exercise
        );
    }
    if failed_seed_count > 0 {
        eprintln!("Campaign operational failure: {failed_seed_count} seed(s) failed");
    }

    let exit_code = finalized.outcome.exit_status();
    if exit_code != 0 {
        std::process::exit(exit_code);
    }
}

fn explorer_config_from_campaign_progress(
    cfg: &chaoscontrol_explore::campaign::SerializableCampaignConfig,
    rounds_override: Option<u64>,
    frontier_policy: FrontierPolicy,
    json: bool,
) -> Result<ExplorerConfig, String> {
    if rounds_override == Some(0) {
        return Err("--rounds must be at least 1".to_string());
    }
    let exploration_mode = GateMode::parse(&cfg.exploration_mode)
        .map_err(|error| format!("invalid exploration mode in campaign progress: {error}"))?
        .into_exploration_mode();
    let mut vm_config = cfg.vm_config.clone();
    if json {
        vm_config.serial_mirror = chaoscontrol_vmm::vm::SerialMirrorTarget::Stderr;
    }
    let smp = vm_config.num_vcpus > 1;
    Ok(ExplorerConfig {
        num_vms: cfg.num_vms,
        vm_config,
        kernel_path: cfg.kernel_path.clone(),
        initrd_path: cfg.initrd_path.clone(),
        seed: cfg.seed,
        branch_factor: cfg.branch_factor,
        ticks_per_branch: cfg.ticks_per_branch,
        max_rounds: rounds_override.unwrap_or(cfg.max_rounds),
        quantum: cfg.quantum,
        scheduling_strategy: cfg.scheduling_strategy,
        mutation: cfg.mutation.clone(),
        exploration_mode,
        disk_image_path: cfg.disk_image_path.clone(),
        bootstrap_budget: cfg.bootstrap_budget,
        stale_round_limit: cfg.stale_round_limit,
        num_workers: 1,
        schedule_diversity: smp,
        output_dir: None,
        scenario: cfg.scenario.clone(),
        frontier_policy,
        random_faults: cfg.random_faults,
        ..ExplorerConfig::default()
    })
}

fn hash_campaign_artifacts(
    kernel: &str,
    initrd: Option<&str>,
    disk_image: Option<&str>,
) -> Result<(Blake3Digest, Option<Blake3Digest>, Option<Blake3Digest>), String> {
    let kernel_blake3 = file_digest(Path::new(kernel))
        .map(|hex| Blake3Digest::from_hex(&hex))
        .map_err(|error| format!("failed to hash kernel {kernel}: {error}"))?;
    let initrd_blake3 = match initrd {
        Some(path) => Some(
            file_digest(Path::new(path))
                .map(|hex| Blake3Digest::from_hex(&hex))
                .map_err(|error| format!("failed to hash initrd {path}: {error}"))?,
        ),
        None => None,
    };
    let disk_image_blake3 = match disk_image {
        Some(path) => Some(
            file_digest(Path::new(path))
                .map(|hex| Blake3Digest::from_hex(&hex))
                .map_err(|error| format!("failed to hash disk image {path}: {error}"))?,
        ),
        None => None,
    };
    Ok((kernel_blake3, initrd_blake3, disk_image_blake3))
}

fn resolve_resume_artifact_digests(
    corpus: &str,
    cfg: &chaoscontrol_explore::campaign::SerializableCampaignConfig,
    allow_summary_fallback: bool,
) -> Result<(Blake3Digest, Option<Blake3Digest>, Option<Blake3Digest>), String> {
    match hash_campaign_artifacts(
        &cfg.kernel_path,
        cfg.initrd_path.as_deref(),
        cfg.disk_image_path.as_deref(),
    ) {
        Ok(digests) => Ok(digests),
        Err(hash_error) if allow_summary_fallback => {
            let summary_path = Path::new(corpus).join("campaign_summary.json");
            let raw = fs::read_to_string(&summary_path).map_err(|_| hash_error.clone())?;
            let existing: chaoscontrol_explore::run_summary::CampaignSummaryV1 =
                serde_json::from_str(&raw).map_err(|_| hash_error)?;
            Ok((
                existing.kernel_blake3,
                existing.initrd_blake3,
                existing.disk_image_blake3,
            ))
        }
        Err(hash_error) => Err(hash_error),
    }
}

fn load_completed_seed_reports(
    corpus: &str,
    completed: &std::collections::BTreeMap<u64, chaoscontrol_explore::campaign::SeedSummary>,
) -> Result<Vec<(u64, chaoscontrol_explore::explorer::ExplorationReport, f64)>, String> {
    let mut reports = Vec::with_capacity(completed.len());
    for (seed, summary) in completed {
        let seed_dir = format!("{}/seed_{}", corpus, seed);
        let cp_path = format!("{}/checkpoint.json", seed_dir);
        let cp = load_checkpoint(&cp_path)
            .map_err(|error| format!("campaign aggregation failed to load {cp_path}: {error}"))?;
        let bugs = chaoscontrol_explore::checkpoint::replay_bug_set(
            &cp.bugs,
            cp.assertion_report.as_ref(),
        )
        .map_err(|error| format!("campaign aggregation rejected {cp_path}: {error}"))?;
        let projection = match cp.assertion_report.as_ref() {
            Some(assertion_report) => {
                match chaoscontrol_explore::assertion_report::strict_projection(assertion_report) {
                    Ok(projection) => Some(projection),
                    Err(error) => {
                        return Err(format!(
                            "campaign aggregation rejected assertion report in {cp_path}: {error:?}"
                        ));
                    }
                }
            }
            None => None,
        };
        let (assertion_stats, assertion_details, assertion_catalog_status, collision_safe) =
            projection.map_or_else(
                || {
                    (
                        Default::default(),
                        Vec::new(),
                        chaoscontrol_protocol::admission::CatalogValidationStatus::Pending,
                        false,
                    )
                },
                |projection| {
                    (
                        projection.stats,
                        projection.details,
                        projection.catalog_status,
                        projection.collision_safe_evidence,
                    )
                },
            );
        let report = chaoscontrol_explore::explorer::ExplorationReport {
            rounds: cp.rounds_completed,
            total_branches: cp.total_branches_run,
            failed_branches: 0,
            total_edges: cp.total_edges,
            bugs,
            corpus_size: 0,
            coverage_stats: chaoscontrol_explore::coverage::CoverageStats {
                total_edges: cp.total_edges,
                total_runs: cp.total_branches_run,
                edges_per_run_avg: if cp.total_branches_run > 0 {
                    cp.total_edges as f64 / cp.total_branches_run as f64
                } else {
                    0.0
                },
            },
            network_stats: Default::default(),
            assertion_stats,
            assertion_details,
            guidance: Vec::new(),
            assertion_catalog_status,
            collision_safe_assertion_evidence: collision_safe,
            assertion_identity_conflicts: Vec::new(),
            campaign_liveness_gaps: Vec::new(),
            distinct_failing_assertions: 0,
            round_history: cp.round_history.unwrap_or_default(),
            wall_clock_seconds: summary.wall_clock_seconds,
            branches_per_second: if summary.wall_clock_seconds > 0.0 {
                cp.total_branches_run as f64 / summary.wall_clock_seconds
            } else {
                0.0
            },
            edges_per_second: if summary.wall_clock_seconds > 0.0 {
                cp.total_edges as f64 / summary.wall_clock_seconds
            } else {
                0.0
            },
            scenario_config: cp.scenario.clone(),
            scenario_summary: cp.scenario_summary.clone(),
            frontier_policy: cp.config.frontier_policy,
            release_eligible: cp.release_eligible,
            stop: summary.stop,
        };
        reports.push((*seed, report, summary.wall_clock_seconds));
    }
    Ok(reports)
}

fn aggregate_completed_campaign_resume(
    corpus: &str,
    progress: &chaoscontrol_explore::campaign::CampaignProgress,
    rounds_override: Option<u64>,
    json: bool,
) -> Result<(FinalizedCampaignOutputs, usize), String> {
    let validated_all_seeds = ValidatedSeedSet::try_new(progress.seeds.clone())
        .map_err(|error| format!("invalid campaign seeds in progress: {error}"))?;
    let base_config = explorer_config_from_campaign_progress(
        &progress.config,
        rounds_override,
        progress.config.frontier_policy,
        json,
    )?;
    let (kernel_blake3, initrd_blake3, disk_image_blake3) =
        resolve_resume_artifact_digests(corpus, &progress.config, true)?;
    let mut reports = load_completed_seed_reports(corpus, &progress.completed)?;
    let seed_order: std::collections::HashMap<u64, usize> = progress
        .seeds
        .iter()
        .enumerate()
        .map(|(index, &seed)| (seed, index))
        .collect();
    reports.sort_by_key(|(seed, _, _)| seed_order.get(seed).copied().unwrap_or(usize::MAX));
    let mut campaign_report = chaoscontrol_explore::campaign::aggregate_reports(reports, 0.0);
    campaign_report.failed_seeds = progress
        .failed
        .iter()
        .map(|(&seed, error)| (seed, error.clone()))
        .collect();
    let failed_seed_count = campaign_report.failed_seeds.len();
    let finalized = finalize_campaign_report(
        &campaign_report,
        &base_config,
        &validated_all_seeds,
        progress.config.min_assertion_exercise,
        kernel_blake3,
        initrd_blake3,
        disk_image_blake3,
    )?;
    persist_campaign_outputs(corpus, &finalized.prepared)
        .and_then(|()| persist_campaign_summary(corpus, &finalized.summary_json))?;
    Ok((finalized, failed_seed_count))
}

fn cmd_campaign_resume(
    corpus: String,
    rounds_override: Option<u64>,
    frontier_policy_override: Option<FrontierPolicy>,
    smp_progress: SmpProgressArgs,
    json: bool,
) {
    if !Path::new(&corpus).is_dir() {
        eprintln!("Error: campaign directory not found: {}", corpus);
        std::process::exit(EXIT_ERROR);
    }

    let progress = match load_campaign_progress(&corpus) {
        Ok(p) => p,
        Err(e) => {
            eprintln!(
                "Error: failed to load campaign_progress.json from {}: {}",
                corpus, e
            );
            std::process::exit(EXIT_ERROR);
        }
    };

    let remaining: Vec<u64> = progress
        .seeds
        .iter()
        .filter(|s| !progress.completed.contains_key(s))
        .copied()
        .collect();

    if remaining.is_empty() {
        eprintln!("All {} seeds already complete.", progress.seeds.len());
        if frontier_policy_override.is_some() {
            eprintln!("Note: --frontier-policy ignored; no seed remains to run.");
        }
        let (finalized, failed_seed_count) =
            match aggregate_completed_campaign_resume(&corpus, &progress, rounds_override, json) {
                Ok(result) => result,
                Err(error) => {
                    eprintln!("Campaign aggregation failed: {error}");
                    std::process::exit(EXIT_ERROR);
                }
            };
        emit_and_exit_campaign_outcome(
            &finalized,
            progress.config.min_assertion_exercise,
            failed_seed_count,
            json,
        );
        return;
    }

    let frontier_policy =
        match resume_frontier_policy(frontier_policy_override, progress.config.frontier_policy) {
            Ok(policy) => policy,
            Err(error) => {
                eprintln!("Error: {error}");
                std::process::exit(EXIT_ERROR);
            }
        };
    eprintln!(
        "Resuming campaign: {} of {} seeds remaining ({:?}), frontier policy {}",
        remaining.len(),
        progress.seeds.len(),
        remaining,
        frontier_policy,
    );

    // Authorize retained SMP configuration before constructing ExplorerConfig.
    if let Err(error) = smp_progress.authorize_retained(&progress.config.vm_config) {
        eprintln!("Error: {error}");
        std::process::exit(EXIT_ERROR);
    }

    let base_config = match explorer_config_from_campaign_progress(
        &progress.config,
        rounds_override,
        frontier_policy,
        json,
    ) {
        Ok(cfg) => cfg,
        Err(error) => {
            eprintln!("Error: {error}");
            std::process::exit(EXIT_ERROR);
        }
    };

    let (kernel_blake3, initrd_blake3, disk_image_blake3) =
        match resolve_resume_artifact_digests(&corpus, &progress.config, false) {
            Ok(digests) => digests,
            Err(error) => {
                eprintln!("Error: {error}");
                std::process::exit(EXIT_ERROR);
            }
        };

    let validated_all_seeds = match ValidatedSeedSet::try_new(progress.seeds.clone()) {
        Ok(seed_set) => seed_set,
        Err(error) => {
            eprintln!("Error: invalid campaign seeds in progress: {error}");
            std::process::exit(EXIT_ERROR);
        }
    };

    let prior_reports = match load_completed_seed_reports(&corpus, &progress.completed) {
        Ok(reports) => reports,
        Err(error) => {
            eprintln!("Error: {error}");
            std::process::exit(EXIT_ERROR);
        }
    };

    let remaining_seeds = match ValidatedSeedSet::try_new(remaining) {
        Ok(seed_set) => seed_set,
        Err(error) => {
            eprintln!("Error: invalid remaining campaign seeds: {error}");
            std::process::exit(EXIT_ERROR);
        }
    };
    let base_config_for_summary = base_config.clone();
    let campaign_config =
        CampaignConfig::from_validated_seeds(remaining_seeds, base_config, corpus.clone());

    let min_assertion_exercise = progress.config.min_assertion_exercise;
    let runner = CampaignRunner::new(campaign_config)
        .with_min_assertion_exercise(min_assertion_exercise);
    match runner.run_resumed(&progress, prior_reports) {
        Ok(report) => {
            let finalized = match finalize_campaign_report(
                &report,
                &base_config_for_summary,
                &validated_all_seeds,
                min_assertion_exercise,
                kernel_blake3,
                initrd_blake3,
                disk_image_blake3,
            ) {
                Ok(finalized) => finalized,
                Err(error) => {
                    eprintln!("Resumed campaign evidence is invalid: {error}");
                    std::process::exit(EXIT_ERROR);
                }
            };
            if let Err(error) = persist_campaign_outputs(&corpus, &finalized.prepared)
                .and_then(|()| persist_campaign_summary(&corpus, &finalized.summary_json))
            {
                eprintln!("Resumed campaign evidence write failed: {error}");
                std::process::exit(EXIT_ERROR);
            }
            emit_and_exit_campaign_outcome(
                &finalized,
                min_assertion_exercise,
                report.failed_seeds.len(),
                json,
            );
        }
        Err(e) => {
            eprintln!("Campaign resume failed: {}", e);
            std::process::exit(EXIT_ERROR);
        }
    }
}

/// Explicit `resume` overrides; each one wins over the checkpoint's value.
struct ResumeOverrides {
    kernel: Option<String>,
    initrd: Option<String>,
    rounds: Option<u64>,
    frontier_policy: Option<FrontierPolicy>,
    smp_progress: SmpProgressArgs,
}

fn cmd_resume(
    corpus: String,
    overrides: ResumeOverrides,
    dashboard: bool,
    dashboard_port: u16,
    dashboard_host: String,
) {
    let ResumeOverrides {
        kernel: kernel_override,
        initrd: initrd_override,
        rounds: rounds_override,
        frontier_policy: frontier_policy_override,
        smp_progress,
    } = overrides;
    // Validate corpus directory exists
    if !Path::new(&corpus).is_dir() {
        eprintln!("Error: corpus directory not found: {}", corpus);
        std::process::exit(EXIT_ERROR);
    }

    // Load checkpoint
    let checkpoint_path = format!("{}/checkpoint.json", corpus);
    if !Path::new(&checkpoint_path).exists() {
        eprintln!("Error: checkpoint file not found: {}", checkpoint_path);
        eprintln!("Expected: {}", checkpoint_path);
        std::process::exit(EXIT_ERROR);
    }

    let mut checkpoint = match load_checkpoint(&checkpoint_path) {
        Ok(cp) => cp,
        Err(e) => {
            eprintln!("Error: failed to load checkpoint: {}", e);
            std::process::exit(EXIT_ERROR);
        }
    };
    if let Err(error) = smp_progress.authorize_retained(&checkpoint.config.vm_config) {
        eprintln!("Error: {error}");
        std::process::exit(EXIT_ERROR);
    }
    checkpoint.config.frontier_policy =
        match resume_frontier_policy(frontier_policy_override, checkpoint.config.frontier_policy) {
            Ok(policy) => policy,
            Err(error) => {
                eprintln!("Error: {error}");
                std::process::exit(EXIT_ERROR);
            }
        };

    // Determine actual paths (overrides take precedence)
    let kernel_path = kernel_override
        .clone()
        .unwrap_or_else(|| checkpoint.config.kernel_path.clone());
    let initrd_path = initrd_override
        .clone()
        .or(checkpoint.config.initrd_path.clone());

    // Validate kernel/initrd paths
    if !Path::new(&kernel_path).exists() {
        eprintln!("Error: kernel file not found: {}", kernel_path);
        std::process::exit(EXIT_ERROR);
    }

    if let Some(ref initrd) = initrd_path {
        if !Path::new(initrd).exists() {
            eprintln!("Error: initrd file not found: {}", initrd);
            std::process::exit(EXIT_ERROR);
        }
    }

    // Calculate remaining rounds.
    let num_vms = checkpoint.config.num_vms;
    let max_rounds = rounds_override.unwrap_or(checkpoint.config.max_rounds);
    let rounds_to_run = max_rounds.saturating_sub(checkpoint.rounds_completed);

    if rounds_to_run == 0 {
        eprintln!(
            "Error: checkpoint already completed {} rounds (max: {})",
            checkpoint.rounds_completed, max_rounds
        );
        eprintln!("Use --rounds to increase the round limit");
        std::process::exit(EXIT_ERROR);
    }

    eprintln!("═══════════════════════════════════════════════════════════════════════");
    eprintln!("  ChaosControl Exploration (RESUME)");
    eprintln!("═══════════════════════════════════════════════════════════════════════");
    eprintln!();
    eprintln!("Checkpoint loaded from: {}", checkpoint_path);
    eprintln!();
    eprintln!("Previous progress:");
    eprintln!("  Rounds completed:  {}", checkpoint.rounds_completed);
    eprintln!("  Branches run:      {}", checkpoint.total_branches_run);
    eprintln!("  Edges discovered:  {}", checkpoint.total_edges);
    eprintln!("  Bugs found:        {}", checkpoint.bugs.len());
    eprintln!();
    eprintln!("Configuration:");
    eprintln!("  Kernel:            {}", kernel_path);
    if let Some(ref initrd) = initrd_path {
        eprintln!("  Initrd:            {}", initrd);
    }
    eprintln!("  VMs:               {}", checkpoint.config.num_vms);
    eprintln!("  Seed:              {}", checkpoint.config.seed);
    eprintln!("  Max rounds:        {}", max_rounds);
    eprintln!("  Remaining rounds:  {}", rounds_to_run);
    eprintln!("  Branches/round:    {}", checkpoint.config.branch_factor);
    eprintln!(
        "  Ticks/branch:      {}",
        checkpoint.config.ticks_per_branch
    );
    eprintln!("  Output:            {}", corpus);
    eprintln!("  Frontier policy:   {}", checkpoint.config.frontier_policy);
    eprintln!();
    eprintln!("Resuming exploration...");
    eprintln!();

    // Create explorer from checkpoint
    let mut explorer = match Explorer::from_checkpoint(
        checkpoint,
        kernel_override,
        initrd_override,
        Some(max_rounds),
    ) {
        Ok(explorer) => explorer,
        Err(error) => {
            eprintln!("Error: checkpoint contains invalid assertion identity: {error}");
            std::process::exit(EXIT_ERROR);
        }
    };

    // Update output directory to continue saving checkpoints
    explorer.config_mut().output_dir = Some(corpus.clone());

    // Start dashboard if requested
    #[cfg(feature = "dashboard")]
    if dashboard {
        match chaoscontrol_explore::server::start(&dashboard_host, dashboard_port) {
            Some(sink) => {
                eprintln!("Dashboard: http://{}:{}", dashboard_host, dashboard_port);
                explorer.set_event_sink(sink);
            }
            None => {
                eprintln!(
                    "Warning: failed to start dashboard on {}:{}",
                    dashboard_host, dashboard_port
                );
            }
        }
    }
    #[cfg(not(feature = "dashboard"))]
    if dashboard {
        eprintln!("Warning: dashboard feature not enabled. Rebuild with --features dashboard");
    }
    let _ = (dashboard, dashboard_port, dashboard_host);

    // Run exploration
    let report = match run_with_progress(&mut explorer) {
        Ok(r) => r,
        Err(e) => {
            eprintln!();
            eprintln!(
                "Exploration failed: {}",
                chaoscontrol_explore::outcomes::format_error_chain(&e)
            );
            std::process::exit(EXIT_ERROR);
        }
    };

    eprintln!();
    eprintln!("Exploration complete!");
    eprintln!();

    let assertion_summary = match validate_exploration_output(&report, num_vms) {
        Ok(summary) => summary,
        Err(error) => {
            eprintln!("Resumed exploration evidence is invalid: {error}");
            std::process::exit(EXIT_ERROR);
        }
    };
    let formatted = format_report(&report);
    println!("{}", formatted);
    if let Err(error) =
        persist_exploration_outputs(&corpus, &report, &formatted, &assertion_summary, num_vms)
    {
        eprintln!("Resumed exploration output failed: {error}");
        std::process::exit(EXIT_ERROR);
    }

    // Exit with the bugs-found status when findings exist.
    if !report.bugs.is_empty() {
        std::process::exit(EXIT_BUGS_FOUND);
    }
}

fn load_replay_parent_snapshot(
    bug_path: &str,
    serialized_bug: &chaoscontrol_explore::checkpoint::SerializableBug,
) -> Option<chaoscontrol_vmm::controller::SimulationSnapshot> {
    let (snapshot, validation) = load_replay_parent_snapshot_for_verdict(bug_path, serialized_bug);
    if validation.status != chaoscontrol_explore::replay_verdict::SnapshotValidationStatus::Valid
        && validation.status
            != chaoscontrol_explore::replay_verdict::SnapshotValidationStatus::NotRequired
    {
        if let Some(diagnostic) = validation.diagnostic {
            eprintln!("Error: {diagnostic}");
        }
        std::process::exit(1);
    }
    snapshot
}

fn load_replay_parent_snapshot_for_verdict(
    bug_path: &str,
    serialized_bug: &chaoscontrol_explore::checkpoint::SerializableBug,
) -> (
    Option<chaoscontrol_vmm::controller::SimulationSnapshot>,
    chaoscontrol_explore::replay_verdict::ReplaySnapshotValidation,
) {
    use chaoscontrol_explore::replay_verdict::{
        snapshot_validation_from_error, ReplaySnapshotValidation,
    };
    use chaoscontrol_replay::snapshot_store::{FileSnapshotStore, SnapshotStore};

    match serialized_bug.replay_parent_snapshot_ref.as_ref() {
        Some(reference) => {
            let root = Path::new(bug_path)
                .parent()
                .unwrap_or_else(|| Path::new("."));
            let store = FileSnapshotStore::new(root);
            match store.get_snapshot_artifact(reference) {
                Ok(artifact)
                    if artifact.replay_parent_depth == serialized_bug.replay_parent_depth =>
                {
                    eprintln!(
                        "Loaded replay parent snapshot artifact: {} ({})",
                        reference.path, reference.digest
                    );
                    (
                        Some(artifact.snapshot),
                        ReplaySnapshotValidation::valid(reference.clone()),
                    )
                }
                Ok(_) => {
                    let error = chaoscontrol_replay::snapshot_store::SnapshotStoreError::MetadataMismatch {
                        field: "replay_parent_depth",
                    };
                    (
                        None,
                        snapshot_validation_from_error(reference.clone(), &error),
                    )
                }
                Err(error) => (
                    None,
                    snapshot_validation_from_error(reference.clone(), &error),
                ),
            }
        }
        None if serialized_bug.replay_parent_depth > 0 => (
            None,
            ReplaySnapshotValidation::missing_ref(format!(
                "bug requires replay parent snapshot context (depth {}) but has no replay_parent_snapshot_ref",
                serialized_bug.replay_parent_depth
            )),
        ),
        None => (None, ReplaySnapshotValidation::not_required()),
    }
}

#[allow(clippy::too_many_arguments)]
fn cmd_minimize(
    kernel: String,
    initrd: Option<String>,
    bug_path: String,
    seed: u64,
    vms: PositiveUsize,
    ticks: PositiveU64,
    quantum: PositiveU64,
    vcpus: PositiveUsize,
    smp_progress: SmpProgressArgs,
    scheduling: String,
    disk_image: Option<String>,
    extra_cmdline: Option<String>,
    bootstrap_budget: PositiveU64,
    memory_mb: MemoryMb,
    output: Option<String>,
) {
    let (smp_progress_mode, smp_progress_budget) = smp_progress.resolve_or_exit(vcpus.get());
    let scheduling_strategy = scheduling_strategy(&scheduling, smp_progress_budget);
    let memory_size = memory_mb.bytes();
    let mut vm_config = VmConfig {
        memory_size,
        num_vcpus: vcpus.get(),
        smp_progress_mode,
        smp_progress_budget,
        scheduling_strategy,
        extra_cmdline: extra_cmdline.clone(),
        ..Default::default()
    };
    apply_declared_smp_profile(&mut vm_config);
    // Validate inputs
    if !Path::new(&kernel).exists() {
        eprintln!("Error: kernel file not found: {}", kernel);
        std::process::exit(EXIT_ERROR);
    }
    if !Path::new(&bug_path).exists() {
        eprintln!("Error: bug file not found: {}", bug_path);
        std::process::exit(EXIT_ERROR);
    }

    // Load the untrusted bug carrier with bounded regular-file handling.
    let serialized_bug = match chaoscontrol_explore::checkpoint::load_serializable_bug(&bug_path) {
        Ok(bug) => bug,
        Err(error) => {
            eprintln!("Error: failed to load bug file: {error}");
            std::process::exit(EXIT_ERROR);
        }
    };

    let mut bug = match BugReport::try_from(&serialized_bug) {
        Ok(bug) => bug,
        Err(error) => {
            eprintln!("Error: {error}");
            std::process::exit(EXIT_ERROR);
        }
    };
    bug.snapshot = load_replay_parent_snapshot(&bug_path, &serialized_bug).map(std::sync::Arc::new);

    let config = MinimizeConfig {
        num_vms: vms.get(),
        vm_config,
        kernel_path: kernel.clone(),
        initrd_path: initrd.clone(),
        seed,
        quantum: quantum.get(),
        scheduling_strategy,
        ticks_per_branch: ticks.get(),
        disk_image_path: disk_image.clone(),
        bootstrap_budget: bootstrap_budget.get(),
        coverage_gpa: COVERAGE_BITMAP_ADDR,
    };

    eprintln!("═══════════════════════════════════════════════════════════════════════");
    eprintln!("  ChaosControl Schedule Minimizer");
    eprintln!("═══════════════════════════════════════════════════════════════════════");
    eprintln!();
    eprintln!("Bug report:       {}", bug_path);
    eprintln!("Assertion ID:     {}", bug.assertion_id);
    eprintln!("Assertion:        {}", bug.assertion_location);
    eprintln!("Original faults:  {}", bug.schedule.total());
    eprintln!("Bug tick:         {}", bug.tick);
    eprintln!();
    eprintln!("Configuration:");
    eprintln!("  Kernel:         {}", kernel);
    if let Some(ref initrd_path) = initrd {
        eprintln!("  Initrd:         {}", initrd_path);
    }
    eprintln!("  VMs:            {}", vms);
    eprintln!("  Seed:           {}", seed);
    eprintln!("  Ticks/branch:   {}", ticks);
    eprintln!("  Quantum:        {}", quantum);
    eprintln!(
        "  Random faults:  {} (recorded with the bug)",
        bug.random_faults
    );
    eprintln!();
    eprintln!("Minimizing...");
    eprintln!();

    let mut minimizer = Minimizer::new(config, bug);

    let result = match minimizer.minimize() {
        Ok(r) => r,
        Err(e) => {
            eprintln!("Minimization failed: {}", e);
            std::process::exit(EXIT_ERROR);
        }
    };

    eprintln!();
    eprintln!("═══════════════════════════════════════════════════════════════════════");
    eprintln!("  Minimization Result");
    eprintln!("═══════════════════════════════════════════════════════════════════════");
    eprintln!();
    eprintln!("  Original faults:   {}", result.original_faults);
    eprintln!("  Minimized faults:  {}", result.minimized_faults);
    let reduction = if result.original_faults > 0 {
        (1.0 - result.minimized_faults as f64 / result.original_faults as f64) * 100.0
    } else {
        0.0
    };
    eprintln!("  Reduction:         {:.1}%", reduction);
    eprintln!("  Candidates tested: {}", result.candidates_tested);
    eprintln!();

    // Print minimized schedule
    let faults = result.schedule.faults();
    if faults.is_empty() {
        eprintln!("  No faults needed (bug triggers without fault injection)");
    } else {
        eprintln!("  Minimized fault schedule:");
        for (i, fault) in faults.iter().enumerate() {
            eprintln!("    [{}] @ {}ns: {:?}", i + 1, fault.time_ns, fault.fault);
        }
    }
    eprintln!();

    // Preserve the admitted bug carrier and replace only schedule-derived fields.
    if let Some(ref output_path) = output {
        if result.schedule.total() == 0 {
            eprintln!("Error: an empty minimized schedule is not a replayable bug carrier");
            std::process::exit(EXIT_ERROR);
        }
        let mut minimized_bug = serialized_bug.clone();
        minimized_bug.schedule = (&result.schedule).into();
        minimized_bug.dedup_key = None;
        let json = match serde_json::to_string_pretty(&minimized_bug) {
            Ok(json) => json,
            Err(error) => {
                eprintln!("Error: failed to serialize minimized bug: {error}");
                std::process::exit(EXIT_ERROR);
            }
        };
        if let Err(error) = write_atomic_replacing(Path::new(output_path), json.as_bytes()) {
            eprintln!("Error: failed to save minimized bug: {error}");
            std::process::exit(EXIT_ERROR);
        }
        eprintln!("Saved minimized bug to: {output_path}");
    }
}

fn debug_capture_plan(
    start: u64,
    ticks: u64,
    interval: u64,
    vm_count: usize,
    memory_bytes: usize,
    limits: chaoscontrol_replay::session::SessionLimits,
) -> Result<u64, String> {
    limits.validate().map_err(|error| error.to_string())?;
    if interval == 0 || ticks > limits.max_replay_ticks {
        return Err("debug recording cadence/ticks exceed the named profile".into());
    }
    let end = start
        .checked_add(ticks)
        .ok_or("debug recording target overflow")?;
    let checkpoints = ticks
        .checked_div(interval)
        .and_then(|count| count.checked_add(1))
        .ok_or("debug recording checkpoint count overflow")?;
    let retained = checkpoints
        .checked_mul(vm_count as u64)
        .and_then(|count| count.checked_mul(memory_bytes as u64))
        .ok_or("debug recording retained memory overflow")?;
    if checkpoints > limits.max_checkpoints as u64 || retained > limits.max_total_bytes {
        return Err("debug recording checkpoints exceed the named profile".into());
    }
    Ok(end)
}

/// A recording failure invalidates the entire capture, not the guest run.
fn fail_debug_capture<T>(capture: &mut Option<T>, error: &mut Option<String>, reason: String) {
    *capture = None;
    if error.is_none() {
        *error = Some(reason);
    }
}

fn expire_debug_capture<T>(capture: &mut Option<T>, error: &mut Option<String>, expired: bool) {
    if expired && capture.is_some() {
        fail_debug_capture(
            capture,
            error,
            "debug recording host execution deadline exhausted (operational capture failure)"
                .into(),
        );
    }
}

fn reproduction_status_after_recording(exit_status: i32, recording_error: Option<&str>) -> i32 {
    if let Some(error) = recording_error {
        eprintln!(
            "Error: debug recording failed: {error}; reproduction verdict remains {}",
            if exit_status == 0 {
                "reproduced"
            } else {
                "not reproduced"
            }
        );
    }
    exit_status
}

// Mirrors controller.run's guest stop policy while retaining every completed
// round before deciding to stop. Capture failure never changes the guest verdict.
fn run_recorded_reproduction(
    controller: &mut chaoscontrol_vmm::controller::SimulationController,
    recorder: &mut Option<chaoscontrol_replay::recording::Recorder>,
    recording_error: &mut Option<String>,
    ticks: u64,
    limits: chaoscontrol_replay::session::SessionLimits,
) -> Result<(), String> {
    let end = controller
        .tick()
        .checked_add(ticks)
        .ok_or("reproduction target overflow")?;
    let deadline = std::time::Instant::now()
        .checked_add(std::time::Duration::from_millis(limits.host_deadline_ms));
    while controller.tick() < end {
        expire_debug_capture(
            recorder,
            recording_error,
            deadline.is_none_or(|deadline| std::time::Instant::now() >= deadline),
        );
        let round = controller.step_round().map_err(|error| error.to_string())?;
        expire_debug_capture(
            recorder,
            recording_error,
            deadline.is_none_or(|deadline| std::time::Instant::now() >= deadline),
        );
        if let Some(capture) = recorder.as_mut() {
            let captured = capture
                .record_round(&round, controller.fault_outcomes())
                .map_err(|error| format!("completed-round capture: {error:?}"))
                .and_then(|()| {
                    let start = capture.recording().checkpoints.all()[0].tick;
                    chaoscontrol_replay::session::validate_session_recording(
                        capture.recording(),
                        start,
                        limits,
                    )
                    .map_err(|error| error.to_string())
                })
                .and_then(|()| {
                    capture
                        .on_controller_tick(controller, Vec::new())
                        .map_err(|error| error.to_string())
                });
            if let Err(error) = captured {
                fail_debug_capture(recorder, recording_error, error);
            }
        }
        if round.vms_running == 0
            || (0..controller.num_vms()).any(|index| {
                controller
                    .vm_mut(index)
                    .fault_engine()
                    .has_assertion_failure()
            })
        {
            break;
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn cmd_reproduce(
    kernel: String,
    initrd: Option<String>,
    bug_path: String,
    seed: u64,
    vms: PositiveUsize,
    ticks: u64,
    quantum: PositiveU64,
    vcpus: PositiveUsize,
    smp_progress: SmpProgressArgs,
    scheduling: String,
    disk_image: Option<String>,
    extra_cmdline: Option<String>,
    bootstrap_budget: PositiveU64,
    memory_mb: MemoryMb,
    show_serial: bool,
    verdict_output: Option<String>,
    debug_recording_output: Option<String>,
    debug_recording_profile: Option<String>,
    debug_recording_checkpoint_interval: Option<PositiveU64>,
) {
    use chaoscontrol_fault::oracle::Verdict;
    use chaoscontrol_vmm::controller::SimulationConfig;
    let (smp_progress_mode, smp_progress_budget) = smp_progress.resolve_or_exit(vcpus.get());
    let scheduling_strategy = scheduling_strategy(&scheduling, smp_progress_budget);
    let memory_size = memory_mb.bytes();
    let mut vm_config = VmConfig {
        memory_size,
        num_vcpus: vcpus.get(),
        smp_progress_mode,
        smp_progress_budget,
        scheduling_strategy,
        extra_cmdline,
        ..Default::default()
    };
    apply_declared_smp_profile(&mut vm_config);
    chaoscontrol_explore::explorer::admit_guest_determinism_policy(&mut vm_config);

    // Validate inputs
    if !Path::new(&kernel).exists() {
        eprintln!("Error: kernel file not found: {}", kernel);
        std::process::exit(1);
    }
    // Load the untrusted bug carrier with bounded regular-file handling.
    let (serialized_bug, bug_artifact_bytes) =
        match chaoscontrol_explore::checkpoint::load_serializable_bug_artifact(&bug_path) {
            Ok(artifact) => artifact,
            Err(error) => {
                eprintln!("Error: failed to load bug file: {error}");
                std::process::exit(EXIT_ERROR);
            }
        };
    let bug_artifact_hash =
        chaoscontrol_explore::replay_verdict::hash_bytes(bug_path.clone(), &bug_artifact_bytes);

    let target_identity = match serialized_bug.require_replay_identity() {
        Ok(identity) => identity.clone(),
        Err(error) => {
            eprintln!("Error: {error}");
            std::process::exit(1);
        }
    };
    let command_context = std::env::args().collect::<Vec<_>>().join(" ");
    let (replay_parent_snapshot, mut snapshot_validation) =
        load_replay_parent_snapshot_for_verdict(&bug_path, &serialized_bug);
    if let Some(snapshot) = replay_parent_snapshot.as_ref() {
        if let Err(error) = snapshot.validate_assertion_evidence(vms.get(), &target_identity) {
            snapshot_validation.status =
                chaoscontrol_explore::replay_verdict::SnapshotValidationStatus::InvalidRef;
            snapshot_validation.diagnostic = Some(format!(
                "replay parent snapshot does not admit the exact assertion identity: {error:?}"
            ));
        }
    }
    if matches!(
        snapshot_validation.status,
        chaoscontrol_explore::replay_verdict::SnapshotValidationStatus::MissingRef
            | chaoscontrol_explore::replay_verdict::SnapshotValidationStatus::MissingArtifact
            | chaoscontrol_explore::replay_verdict::SnapshotValidationStatus::InvalidDigest
            | chaoscontrol_explore::replay_verdict::SnapshotValidationStatus::InvalidRef
    ) {
        let diagnostic = snapshot_validation
            .diagnostic
            .clone()
            .unwrap_or_else(|| "invalid replay parent snapshot evidence".to_string());
        let verdict = match chaoscontrol_explore::replay_verdict::verdict_from_reproduce(
            chaoscontrol_explore::replay_verdict::ReproduceVerdictInput {
                run_id: chaoscontrol_explore::replay_verdict::new_run_id(),
                command: command_context,
                exit_status: 1,
                bug_path: bug_path.clone(),
                bug_artifact_hash: bug_artifact_hash.clone(),
                bug: &serialized_bug,
                snapshot: snapshot_validation,
                admitted_report: None,
                executed_schedule_matches: false,
                replay_parent_context: None,
                target_failed: false,
                diagnostic: diagnostic.clone(),
            },
        ) {
            Ok(verdict) => verdict,
            Err(error) => {
                eprintln!("Error: replay verdict rejected bug identity: {error}");
                std::process::exit(EXIT_ERROR);
            }
        };
        if let Some(path) = verdict_output.as_ref() {
            if let Err(error) = chaoscontrol_explore::replay_verdict::write_verdict(path, &verdict)
            {
                eprintln!("Error: failed to write replay verdict {path}: {error}");
                std::process::exit(EXIT_ERROR);
            }
            eprintln!("Replay verdict: {path}");
        }
        eprintln!("Error: {diagnostic}");
        std::process::exit(1);
    }
    let recording_limits = chaoscontrol_replay::session::SessionLimits::default();
    if debug_recording_output.is_some() {
        if debug_recording_profile.as_deref()
            != Some(chaoscontrol_replay::session::SESSION_LIMITS_PROFILE)
            || replay_parent_snapshot.is_none()
            || serialized_bug.replay_parent_snapshot_ref.is_none()
        {
            eprintln!("Error: debug recording requires the named profile and a validated original replay parent; boot fallback is not permitted");
            std::process::exit(EXIT_ERROR);
        }
        let recording_memory_bytes = memory_size;
        if let Err(error) = debug_capture_plan(
            replay_parent_snapshot
                .as_ref()
                .expect("validated parent")
                .tick,
            ticks,
            debug_recording_checkpoint_interval.map_or(0, PositiveU64::get),
            vms.get(),
            recording_memory_bytes,
            recording_limits,
        ) {
            eprintln!("Error: {error}");
            std::process::exit(EXIT_ERROR);
        }
    }

    let schedule: FaultSchedule = (&serialized_bug.schedule).into();
    let target_assertion = serialized_bug.assertion_id;

    eprintln!("SMP progress: {smp_progress_mode:?}, budget {smp_progress_budget:?}");

    eprintln!("═══════════════════════════════════════════════════════════════════════");
    eprintln!("  ChaosControl Bug Reproducer");
    eprintln!("═══════════════════════════════════════════════════════════════════════");
    eprintln!();
    eprintln!("Bug report:       {}", bug_path);
    eprintln!("Assertion ID:     {}", target_assertion);
    eprintln!("Assertion:        {}", serialized_bug.assertion_location);
    eprintln!("Faults:           {}", schedule.total());
    eprintln!();
    eprintln!("Configuration:");
    eprintln!("  Kernel:         {}", kernel);
    if let Some(ref initrd_path) = initrd {
        eprintln!("  Initrd:         {}", initrd_path);
    }
    eprintln!("  VMs:            {}", vms);
    eprintln!("  Seed:           {}", seed);
    eprintln!("  Ticks:          {}", ticks);
    eprintln!("  Quantum:        {}", quantum);
    eprintln!(
        "  Random faults:  {} (recorded with the bug)",
        serialized_bug.random_faults
    );
    if let Some(ref di) = disk_image {
        eprintln!("  Disk image:     {}", di);
    }
    eprintln!();

    // Print fault schedule
    let faults = schedule.faults();
    if !faults.is_empty() {
        eprintln!("Fault schedule:");
        for (i, fault) in faults.iter().enumerate() {
            eprintln!("  [{}] @ {}ns: {:?}", i + 1, fault.time_ns, fault.fault);
        }
        eprintln!();
    }

    if replay_parent_snapshot.is_some() {
        eprintln!("Loading persisted replay parent snapshot...");
    } else {
        eprintln!("Bootstrapping...");
    }

    // Create simulation controller
    let sim_config = SimulationConfig {
        num_vms: vms.get(),
        vm_config,
        kernel_path: kernel.clone(),
        initrd_path: initrd.clone(),
        seed,
        quantum: quantum.get(),
        schedule: FaultSchedule::new(), // empty during bootstrap
        disk_image_path: disk_image,
        bootstrap_budget: None,
        base_core: None,
        dlog_dir: None,
        // The bug records the setting of the run that found it; reproducing
        // under any other setting would replay a different run.
        // r[impl chaoscontrol.system_runs.fault_injection.exploration]
        random_faults: serialized_bug.random_faults,
    };

    let mut controller = match chaoscontrol_explore::new_thread_bound_controller(sim_config) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("Error: failed to create simulation: {}", e);
            std::process::exit(1);
        }
    };

    let snapshot = if let Some(snapshot) = replay_parent_snapshot {
        eprintln!("Replay parent snapshot loaded at tick {}", snapshot.tick);
        eprintln!();
        snapshot
    } else {
        // Bootstrap
        if let Err(e) = controller.run_until_setup_complete(bootstrap_budget.get()) {
            eprintln!("Error: bootstrap failed: {}", e);
            std::process::exit(1);
        }

        let bootstrap_tick = controller.tick();
        eprintln!("Bootstrap complete at tick {}", bootstrap_tick);
        eprintln!();

        // Snapshot, then restore with fault schedule
        match controller.snapshot_all() {
            Ok(s) => s,
            Err(e) => {
                eprintln!("Error: snapshot failed: {}", e);
                std::process::exit(1);
            }
        }
    };

    if let Err(error) = snapshot.validate_assertion_evidence(vms.get(), &target_identity) {
        eprintln!("Error: replay snapshot assertion identity mismatch: {error:?}");
        std::process::exit(EXIT_ERROR);
    }

    if let Err(e) = controller.restore_all(&snapshot) {
        eprintln!("Error: restore failed: {}", e);
        std::process::exit(1);
    }
    let restored_report = controller.report();
    if let Err(error) = chaoscontrol_explore::bug::identity::resolve_restored_report(
        target_assertion,
        Some(&target_identity),
        &restored_report,
    ) {
        eprintln!("Error: {error}");
        std::process::exit(1);
    }
    let replay_parent_tick = controller.tick();
    if let Some(marker) = serialized_bug.marker_context.as_ref() {
        if let Err(error) = chaoscontrol_explore::marker_branching::validate_parent_context(
            marker,
            &restored_report,
            replay_parent_tick,
        ) {
            eprintln!("Error: replay parent marker differs from retained evidence: {error:?}");
            std::process::exit(EXIT_ERROR);
        }
    }
    if let Some(variant) = serialized_bug.schedule_variant.as_ref() {
        if let Err(error) = controller.apply_schedule_variant(variant) {
            eprintln!("Error: recorded scheduling variant cannot be applied: {error}");
            std::process::exit(EXIT_ERROR);
        }
    }
    controller.reset_vm_statuses();
    let fresh_run = if debug_recording_output.is_some() {
        controller.begin_recorded_counterfactual_fault_run(schedule)
    } else {
        controller.begin_counterfactual_fault_run(schedule)
    };
    if let Err(e) = fresh_run {
        eprintln!("Error: counterfactual fault run failed: {}", e);
        std::process::exit(1);
    }
    controller.clear_all_coverage();
    let mut recording_error = None;
    let mut recorder = debug_recording_output.as_ref().and_then(|_| {
        let config = controller.config();
        let Some(run_sequence) = snapshot.fault_engine_snapshot.run_sequence().checked_add(1)
        else {
            recording_error = Some("counterfactual run sequence overflow".into());
            return None;
        };
        let mut recorder = chaoscontrol_replay::recording::Recorder::new_for_run(
            chaoscontrol_replay::recording::RecordingConfig {
                num_vms: config.num_vms,
                smp_progress_mode: config.vm_config.smp_progress_mode,
                smp_progress_budget: config.vm_config.smp_progress_budget,
                vm_memory_size: config.vm_config.memory_size,
                tsc_khz: config.vm_config.cpu.tsc_khz,
                kernel_path: config.kernel_path.clone(),
                initrd_path: config.initrd_path.clone(),
                quantum: config.quantum,
                checkpoint_interval: debug_recording_checkpoint_interval
                    .expect("required recording cadence")
                    .get(),
                disk_image_path: config.disk_image_path.clone(),
                random_faults: config.random_faults,
            },
            config.schedule.clone(),
            config.seed,
            run_sequence,
        );
        match recorder.start_controller_session(&mut controller) {
            Ok(()) => Some(recorder),
            Err(error) => {
                recording_error = Some(format!("session-start checkpoint: {error}"));
                None
            }
        }
    });

    eprintln!("Running {} ticks with fault schedule...", ticks);

    let run_result = if debug_recording_output.is_some() {
        run_recorded_reproduction(
            &mut controller,
            &mut recorder,
            &mut recording_error,
            ticks,
            recording_limits,
        )
    } else {
        controller
            .run(ticks)
            .map(|_| ())
            .map_err(|error| error.to_string())
    };
    if let Err(error) = run_result {
        eprintln!("Error: simulation failed: {error}");
        std::process::exit(1);
    }
    let executed_schedule_matches = match serialized_bug.schedule_variant.as_ref() {
        Some(variant) => match controller.matches_schedule_variant(variant) {
            Ok(matches) => matches,
            Err(error) => {
                eprintln!("Error: cannot observe executed scheduling policy: {error}");
                std::process::exit(EXIT_ERROR);
            }
        },
        None => true,
    };
    if !executed_schedule_matches {
        eprintln!("Error: recorded scheduling variant differs from executed policy");
        std::process::exit(EXIT_ERROR);
    }

    eprintln!();
    eprintln!("═══════════════════════════════════════════════════════════════════════");
    eprintln!("  Reproduction Result");
    eprintln!("═══════════════════════════════════════════════════════════════════════");
    eprintln!();

    let report = controller.report();
    let target_record = match chaoscontrol_explore::bug::identity::resolve_restored_report(
        target_assertion,
        Some(&target_identity),
        &report,
    ) {
        Ok(record) => record,
        Err(error) => {
            eprintln!("Error: replay result assertion identity mismatch: {error}");
            std::process::exit(EXIT_ERROR);
        }
    };
    let target_failed = target_record.verdict() == Verdict::Failed;
    let all_assertions = report
        .all_records()
        .map(|(identity, record)| {
            (
                format!("{identity:?}"),
                record.message.clone(),
                record.kind,
                record.verdict(),
            )
        })
        .collect::<Vec<_>>();

    let diagnostic = if target_failed {
        let message = format!("BUG REPRODUCED — assertion {} failed", target_assertion);
        eprintln!("  ✗ {}", message);
        message
    } else {
        let message = format!(
            "Bug NOT reproduced — assertion {} did not fail",
            target_assertion
        );
        eprintln!("  ○ {}", message);
        message
    };
    eprintln!();

    // Show all assertion verdicts
    if !all_assertions.is_empty() {
        eprintln!("  Assertion results:");
        for (id, message, _kind, verdict) in &all_assertions {
            let icon = match verdict {
                Verdict::Failed => "✗",
                Verdict::Passed => "✓",
                Verdict::Unexercised => "○",
            };
            eprintln!("    {} [{}] {}", icon, id, message);
        }
        eprintln!();
    }

    // Show serial output if requested
    if show_serial {
        for i in 0..controller.num_vms() {
            let serial = controller.vm_mut(i).take_serial_output();
            if !serial.is_empty() {
                eprintln!(
                    "─── VM {} Serial Output ──────────────────────────────────────────────",
                    i
                );
                eprintln!("{}", serial);
                eprintln!();
            }
        }
    }

    // Exit code: 0 if bug reproduced, 1 if not
    let exit_status = if target_failed { 0 } else { 1 };
    if let Some(path) = verdict_output.as_ref() {
        let verdict = match chaoscontrol_explore::replay_verdict::verdict_from_reproduce(
            chaoscontrol_explore::replay_verdict::ReproduceVerdictInput {
                run_id: chaoscontrol_explore::replay_verdict::new_run_id(),
                command: command_context.clone(),
                exit_status,
                bug_path: bug_path.clone(),
                bug_artifact_hash,
                bug: &serialized_bug,
                snapshot: snapshot_validation,
                admitted_report: Some(&report),
                executed_schedule_matches,
                replay_parent_context: Some((&restored_report, replay_parent_tick)),
                target_failed,
                diagnostic,
            },
        ) {
            Ok(verdict) => verdict,
            Err(error) => {
                eprintln!("Error: replay verdict rejected bug identity: {error}");
                std::process::exit(EXIT_ERROR);
            }
        };
        if let Err(error) = chaoscontrol_explore::replay_verdict::write_verdict(path, &verdict) {
            eprintln!("Error: failed to write replay verdict {path}: {error}");
            std::process::exit(EXIT_ERROR);
        }
        eprintln!("Replay verdict: {path}");
    }
    if let Some(output) = debug_recording_output.as_ref() {
        if let Some(capture) = recorder.as_ref() {
            let finding = chaoscontrol_replay::session::SessionFinding {
                bug_artifact: chaoscontrol_replay::session::SessionArtifact {
                    path: "finding.json".into(),
                    digest: chaoscontrol_replay::session::digest_bytes(&bug_artifact_bytes),
                    bytes: bug_artifact_bytes.len() as u64,
                },
                bug_id: serialized_bug.bug_id,
                assertion_id: target_assertion,
                assertion_identity: target_identity,
                original_parent: serialized_bug
                    .replay_parent_snapshot_ref
                    .clone()
                    .expect("validated parent reference"),
                original_parent_depth: serialized_bug.replay_parent_depth,
                original_parent_tick: replay_parent_tick,
                command: command_context,
                requested_ticks: ticks,
                target_failed,
                reproduction_exit_status: exit_status,
            };
            match chaoscontrol_replay::session::save_recorder_with_finding(
                capture,
                &controller,
                Path::new(output),
                recording_limits,
                &finding,
                &bug_artifact_bytes,
            ) {
                Ok(manifest) => eprintln!(
                    "Debug recording: {output}/session.json ({})",
                    manifest.session_id
                ),
                Err(error) => recording_error = Some(error.to_string()),
            }
        }
        // Capture/publication errors are secondary to the established guest verdict.
    }

    std::process::exit(reproduction_status_after_recording(
        exit_status,
        recording_error.as_deref(),
    ));
}

/// Run delta-debugging minimization on each bug.
fn auto_minimize_bugs(
    bugs: &[chaoscontrol_explore::corpus::BugReport],
    config: &ExplorerConfig,
    output_dir: &str,
) -> Result<(), String> {
    use chaoscontrol_explore::minimizer::{MinimizeConfig, Minimizer};

    let min_config = MinimizeConfig {
        num_vms: config.num_vms,
        vm_config: config.vm_config.clone(),
        kernel_path: config.kernel_path.clone(),
        initrd_path: config.initrd_path.clone(),
        seed: config.seed,
        quantum: config.quantum,
        scheduling_strategy: config.scheduling_strategy,
        ticks_per_branch: config.ticks_per_branch,
        disk_image_path: config.disk_image_path.clone(),
        bootstrap_budget: config.bootstrap_budget,
        coverage_gpa: config.coverage_gpa,
    };

    auto_minimize_bugs_with(bugs, output_dir, |bug| {
        let mut minimizer = Minimizer::new(min_config.clone(), bug.clone());
        minimizer
            .minimize()
            .map_err(|error| format!("bug {} minimization failed: {error}", bug.bug_id))
    })
}

fn auto_minimize_bugs_with<F>(
    bugs: &[chaoscontrol_explore::corpus::BugReport],
    output_dir: &str,
    mut minimize_one: F,
) -> Result<(), String>
where
    F: FnMut(
        &chaoscontrol_explore::corpus::BugReport,
    ) -> Result<chaoscontrol_explore::minimizer::MinimizeResult, String>,
{
    use std::time::Instant;

    eprintln!(
        "\nAuto-minimizing {} bug{}...",
        bugs.len(),
        if bugs.len() == 1 { "" } else { "s" }
    );

    let mut prepared = Vec::with_capacity(bugs.len());
    for bug in bugs {
        if chaoscontrol_explore::signal::shutdown_requested() {
            return Err("minimization was interrupted".to_string());
        }
        let original_faults = bug.schedule.total();
        if original_faults == 0 {
            eprintln!(
                "  Skipping bug {}: deterministic 0-fault bug (non-fault-minimizable; skipping empty minimized schedule)",
                bug.bug_id
            );
            continue;
        }
        eprintln!(
            "Minimizing bug {} ({} faults)...",
            bug.bug_id, original_faults
        );
        let start = Instant::now();
        let result = minimize_one(bug)?;
        if result.schedule.total() == 0 {
            eprintln!(
                "  Skipping bug {}: deterministic 0-fault bug after minimization ({} \u{2192} 0 faults; non-fault-minimizable, skipping empty minimized schedule)",
                bug.bug_id, result.original_faults
            );
            continue;
        }
        eprintln!(
            "  Bug {}: {} \u{2192} {} faults ({:.1}s)",
            bug.bug_id,
            result.original_faults,
            result.minimized_faults,
            start.elapsed().as_secs_f64()
        );
        let mut minimized_bug = chaoscontrol_explore::checkpoint::SerializableBug::from(bug);
        minimized_bug.schedule = (&result.schedule).into();
        minimized_bug.dedup_key = None;
        let bytes = serde_json::to_vec_pretty(&minimized_bug)
            .map_err(|error| format!("bug {} serialization failed: {error}", bug.bug_id))?;
        let path = std::path::Path::new(output_dir).join(format!("bug_{}_min.json", bug.bug_id));
        prepared.push((path, bytes));
    }

    let mut written = Vec::with_capacity(prepared.len());
    for (path, bytes) in prepared {
        if let Err(error) = write_new_synced(&path, &bytes) {
            return rollback_minimized_bugs(
                &written,
                format!("failed to commit {}: {error}", path.display()),
            );
        }
        eprintln!("  Saved to {}", path.display());
        written.push(path);
    }
    Ok(())
}

fn output_parent(path: &Path) -> &Path {
    path.parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

fn write_atomic_replacing(path: &Path, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write;

    let parent = output_parent(path);
    let mut temporary =
        tempfile::NamedTempFile::new_in(parent).map_err(|error| error.to_string())?;
    temporary
        .write_all(bytes)
        .and_then(|()| temporary.as_file().sync_all())
        .map_err(|error| error.to_string())?;
    temporary
        .persist(path)
        .map_err(|error| error.error.to_string())?;
    fs::File::open(parent)
        .and_then(|directory| directory.sync_all())
        .map_err(|error| error.to_string())?;
    Ok(())
}

fn write_new_or_exact_bug(path: &Path, bytes: &[u8]) -> Result<(), String> {
    match write_new_atomic(path, bytes) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            let (_bug, existing) =
                chaoscontrol_explore::checkpoint::load_serializable_bug_artifact(path)
                    .map_err(|load_error| load_error.to_string())?;
            if existing == bytes {
                Ok(())
            } else {
                Err(format!("existing bug carrier differs: {}", path.display()))
            }
        }
        Err(error) => Err(error.to_string()),
    }
}

fn write_new_synced(path: &Path, bytes: &[u8]) -> Result<(), String> {
    write_new_atomic(path, bytes).map_err(|error| error.to_string())
}

fn write_new_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;

    let parent = output_parent(path);
    let directory = fs::File::open(parent)?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    temporary.write_all(bytes)?;
    temporary.as_file().sync_all()?;
    temporary
        .persist_noclobber(path)
        .map_err(|error| error.error)?;
    directory.sync_all()
}

fn rollback_minimized_bugs(paths: &[std::path::PathBuf], reason: String) -> Result<(), String> {
    let mut cleanup_failures = Vec::new();
    for path in paths {
        if let Err(error) = fs::remove_file(path) {
            cleanup_failures.push(format!("{}: {error}", path.display()));
        }
    }
    if cleanup_failures.is_empty() {
        Err(reason)
    } else {
        Err(format!(
            "{reason}; rollback failed for {}",
            cleanup_failures.join(", ")
        ))
    }
}

const EMBEDDED_CUTOVER_RECEIPT_JSON: &str =
    include_str!("../../../../contracts/campaign-cutover/receipt.json");
const EMBEDDED_EXPLORE_MANIFEST: &str = include_str!("../../Cargo.toml");
const EMBEDDED_WORKSPACE_LOCK: &str = include_str!("../../../../Cargo.lock");

fn admit_committed_campaign_cutover() {
    let root = std::env::current_dir().unwrap_or_else(|error| {
        eprintln!("Error: cannot resolve repository root: {error}");
        std::process::exit(1);
    });
    let explicit_receipt = std::env::var_os("CHAOSCONTROL_CUTOVER_RECEIPT");
    let repo_receipt_path = root.join("contracts/campaign-cutover/receipt.json");
    let has_repo_receipt = std::fs::symlink_metadata(&repo_receipt_path).is_ok();
    if explicit_receipt.is_none() && !has_repo_receipt {
        chaoscontrol_evidence::campaign_policy_readiness::admit_embedded_cutover_receipt(
            EMBEDDED_CUTOVER_RECEIPT_JSON,
            EMBEDDED_EXPLORE_MANIFEST,
            EMBEDDED_WORKSPACE_LOCK,
        )
        .unwrap_or_else(|error| {
            eprintln!("Error: embedded Campaign cutover blocked: {error}");
            std::process::exit(1);
        });
        return;
    }
    let receipt_path = explicit_receipt
        .map(std::path::PathBuf::from)
        .unwrap_or(repo_receipt_path);
    let text = chaoscontrol_explore::bounded_json::read_bounded_json(
        &receipt_path,
        chaoscontrol_explore::bounded_json::MAX_CHECKPOINT_BYTES,
    )
    .unwrap_or_else(|error| {
        eprintln!(
            "Error: Campaign cutover receipt is missing at {}: {error}",
            receipt_path.display()
        );
        std::process::exit(1);
    });
    let receipt: chaoscontrol_evidence::campaign_policy_readiness::CutoverReceipt =
        serde_json::from_str(&text).unwrap_or_else(|error| {
            eprintln!("Error: invalid Campaign cutover receipt: {error}");
            std::process::exit(1);
        });
    let revision = std::process::Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(&root)
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
        .unwrap_or_default();
    if revision.is_empty() {
        // Packaged Nix checks have no .git; the committed receipt is the
        // source authority and must still pass every other gate.
        chaoscontrol_evidence::campaign_policy_readiness::admit_cutover_receipt(
            &root,
            &receipt,
            &receipt.source_revision,
        )
        .unwrap_or_else(|error| {
            eprintln!("Error: Campaign cutover blocked: {error}");
            std::process::exit(1);
        });
        return;
    }
    if receipt.source_revision != revision {
        let status = std::process::Command::new("git")
            .args([
                "merge-base",
                "--is-ancestor",
                &receipt.source_revision,
                &revision,
            ])
            .current_dir(&root)
            .status()
            .unwrap_or_else(|error| {
                eprintln!("Error: cannot check cutover ancestry: {error}");
                std::process::exit(1);
            });
        if !status.success() {
            eprintln!(
                "Error: Campaign cutover receipt binds {}, which is not an ancestor of {}",
                receipt.source_revision, revision
            );
            std::process::exit(1);
        }
    }
    chaoscontrol_evidence::campaign_policy_readiness::admit_cutover_receipt(
        &root,
        &receipt,
        &receipt.source_revision,
    )
    .unwrap_or_else(|error| {
        eprintln!("Error: Campaign cutover blocked: {error}");
        std::process::exit(1);
    });
}

fn cmd_repeatability_gate(
    config: chaoscontrol_explore::repeatability_gate::GateConfig,
    output_root: String,
    receipt_path: String,
    json: bool,
) {
    use chaoscontrol_explore::repeatability_gate::{
        default_outputs, exit_status, run_gate, validate_config, write_receipt,
    };
    if let Err(error) = validate_config(&config) {
        eprintln!("Error: {error}");
        std::process::exit(2);
    }
    let explorer = match std::env::current_exe() {
        Ok(path) => path,
        Err(error) => {
            eprintln!("Error: current executable unavailable: {error}");
            std::process::exit(2);
        }
    };
    let outputs = match default_outputs(std::path::Path::new(&output_root), &config.workload) {
        Ok(outputs) => outputs,
        Err(error) => {
            eprintln!("Error: {error}");
            std::process::exit(2);
        }
    };
    for output in [outputs.first(), outputs.second()] {
        if output.exists() {
            if let Err(error) = std::fs::remove_dir_all(output) {
                eprintln!("Error: clear {}: {error}", output.display());
                std::process::exit(2);
            }
        }
    }
    let receipt = match run_gate(&explorer, &config, &outputs) {
        Ok(receipt) => receipt,
        Err(error) => {
            eprintln!("Error: {error}");
            std::process::exit(2);
        }
    };
    if let Err(error) = write_receipt(std::path::Path::new(&receipt_path), &receipt) {
        eprintln!("Error: {error}");
        std::process::exit(2);
    }
    if json {
        match serde_json::to_string_pretty(&receipt) {
            Ok(serialized) => println!("{serialized}"),
            Err(error) => {
                eprintln!("Error: encode receipt: {error}");
                std::process::exit(2);
            }
        }
    } else {
        println!(
            "Repeatability gate ({}/seed {}): {:?}",
            config.workload, config.seed, receipt.verdict
        );
        println!("Receipt: {receipt_path}");
    }
    std::process::exit(exit_status(receipt.verdict));
}

fn cmd_diagnose(
    config: chaoscontrol_explore::diagnostic_run::DiagnosticSessionConfig,
    receipt_path: String,
) {
    let receipt = match chaoscontrol_explore::diagnostic_run::run_session(&config) {
        Ok(receipt) => receipt,
        Err(error) => {
            eprintln!("Error: {error}");
            std::process::exit(2);
        }
    };
    let mut bytes = match serde_json::to_vec_pretty(&receipt) {
        Ok(bytes) => bytes,
        Err(error) => {
            eprintln!("Error: encode receipt: {error}");
            std::process::exit(2);
        }
    };
    bytes.push(b'\n');
    if let Err(error) = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&receipt_path)
        .and_then(|mut file| {
            use std::io::Write;
            file.write_all(&bytes).and_then(|()| file.sync_all())
        })
    {
        eprintln!("Error: write {receipt_path}: {error}");
        std::process::exit(2);
    }
    println!(
        "Diagnostic session: receipts={} pending={} digest={}",
        receipt.receipts.len(),
        receipt.pending_requests,
        receipt.session_digest
    );
    println!("Receipt: {receipt_path}");
    if receipt.receipts.is_empty() {
        std::process::exit(3);
    }
}

fn cmd_review_candidate(
    checkpoint: String,
    selector: chaoscontrol_explore::BugSelector,
    probe: String,
    replay_verdict: String,
    positive: String,
    negative: String,
    receipt_path: String,
) {
    use chaoscontrol_explore::candidate_review;
    let read = |path: &str| -> Vec<u8> {
        match std::fs::read(path) {
            Ok(bytes) if bytes.len() <= 16 * 1024 * 1024 => bytes,
            Ok(_) => {
                eprintln!("Error: {path} exceeds 16 MiB");
                std::process::exit(2);
            }
            Err(error) => {
                eprintln!("Error: read {path}: {error}");
                std::process::exit(2);
            }
        }
    };
    let inspection = match chaoscontrol_explore::inspect_bug(&checkpoint, selector) {
        Ok(inspection) => inspection,
        Err(error) => {
            eprintln!("Error: {error}");
            std::process::exit(2);
        }
    };
    let checkpoint_bytes = match chaoscontrol_explore::bounded_json::read_checkpoint(
        std::path::Path::new(&checkpoint),
    ) {
        Ok(bytes) => bytes,
        Err(error) => {
            eprintln!("Error: read checkpoint: {error}");
            std::process::exit(2);
        }
    };
    let original_artifact = match chaoscontrol_explore::candidate_validation::ArtifactName::try_new(
        inspection.artifact.clone(),
    ) {
        Ok(artifact) => artifact,
        Err(error) => {
            eprintln!("Error: invalid bug artifact name: {error:?}");
            std::process::exit(2);
        }
    };
    let original = chaoscontrol_explore::candidate_validation::OriginalFailure {
        checkpoint_digest: Blake3Digest::from_hash(blake3::hash(checkpoint_bytes.as_bytes())),
        artifact: original_artifact,
        bug_id: inspection.bug.bug_id,
        dedup_key: inspection.bug.dedup_key,
        tick: inspection.bug.tick,
    };
    let branch_id = match candidate_review::branch_identity(&read(&probe)) {
        Ok(branch_id) => branch_id,
        Err(error) => {
            eprintln!("Error: {error}");
            std::process::exit(2);
        }
    };
    let replay = match candidate_review::replay_facts(&read(&replay_verdict)) {
        Ok(replay) => replay,
        Err(error) => {
            eprintln!("Error: {error}");
            std::process::exit(2);
        }
    };
    let positive_row = match candidate_review::candidate_row(
        candidate_review::CandidateRole::Positive,
        &read(&positive),
    ) {
        Ok(row) => row,
        Err(error) => {
            eprintln!("Error: {error}");
            std::process::exit(2);
        }
    };
    let negative_row = match candidate_review::candidate_row(
        candidate_review::CandidateRole::Negative,
        &read(&negative),
    ) {
        Ok(row) => row,
        Err(error) => {
            eprintln!("Error: {error}");
            std::process::exit(2);
        }
    };
    let receipt =
        match candidate_review::build(original, branch_id, replay, positive_row, negative_row) {
            Ok(receipt) => receipt,
            Err(error) => {
                eprintln!("Error: {error}");
                std::process::exit(2);
            }
        };
    let mut bytes = match serde_json::to_vec_pretty(&receipt) {
        Ok(bytes) => bytes,
        Err(error) => {
            eprintln!("Error: encode receipt: {error}");
            std::process::exit(2);
        }
    };
    bytes.push(b'\n');
    if let Err(error) = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&receipt_path)
        .and_then(|mut file| {
            use std::io::Write;
            file.write_all(&bytes).and_then(|()| file.sync_all())
        })
    {
        eprintln!("Error: write {receipt_path}: {error}");
        std::process::exit(2);
    }
    println!(
        "Candidate review: {:?} digest={}",
        receipt.verdict, receipt.review_digest
    );
    println!("Receipt: {receipt_path}");
    if receipt.verdict != chaoscontrol_explore::candidate_review::ReviewVerdict::Ready {
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BIN: &str = "chaoscontrol-explore";
    const POLICY_FLAG: &str = "--frontier-policy";
    const CAMPAIGN: &str = "campaign";
    const LEGACY_DIAGNOSTIC: &str = "legacy-diagnostic";
    const UNKNOWN_POLICIES: [&str; 3] = ["bogus", "campaign_candidate", "Legacy"];
    const RETIRED_POLICIES: [&str; 2] = ["legacy", "campaign-candidate"];

    #[test]
    fn relative_output_paths_use_the_current_directory() {
        assert_eq!(output_parent(Path::new("report.json")), Path::new("."));
        assert_eq!(
            output_parent(Path::new("out/report.json")),
            Path::new("out")
        );
    }

    #[test]
    fn new_file_publication_is_atomic_and_never_overwrites() {
        let root = tempfile::tempdir().expect("temporary directory");
        let path = root.path().join("minimized.json");
        write_new_synced(&path, b"first").expect("publish first");
        assert_eq!(fs::read(&path).unwrap(), b"first");

        assert!(write_new_synced(&path, b"second").is_err());
        assert_eq!(fs::read(&path).unwrap(), b"first");
    }

    #[test]
    fn atomic_replacement_does_not_follow_symlinks() {
        let root = tempfile::tempdir().expect("temporary directory");
        let target = root.path().join("target.json");
        fs::write(&target, b"original").unwrap();
        let link = root.path().join("bug.json");
        std::os::unix::fs::symlink(&target, &link).unwrap();

        write_atomic_replacing(&link, b"replacement").expect("replace link path");
        assert_eq!(fs::read(&target).unwrap(), b"original");
        assert_eq!(fs::read(&link).unwrap(), b"replacement");
    }

    /// Every subcommand that takes `--frontier-policy`, with `value` as the policy.
    fn policy_commands(value: &str) -> [Vec<&str>; 4] {
        [
            vec!["run", "-k", "k", POLICY_FLAG, value],
            vec!["campaign", "-k", "k", "-o", "out", POLICY_FLAG, value],
            vec!["resume", "-c", "dir", POLICY_FLAG, value],
            vec!["campaign-resume", "-c", "dir", POLICY_FLAG, value],
        ]
    }

    fn parse(args: &[&str]) -> Result<Box<Cli>, clap::Error> {
        Cli::try_parse_from(std::iter::once(BIN).chain(args.iter().copied())).map(Box::new)
    }

    // r[verify chaoscontrol.replay_debugger.producer]
    #[test]
    fn reproduce_recording_requires_named_profile_and_positive_explicit_cadence() {
        let base = ["reproduce", "--kernel", "kernel", "--bug", "finding.json"];
        assert!(parse(&base).is_ok(), "ordinary reproduction is unchanged");
        for extra in [
            vec!["--debug-recording-output", "session"],
            vec!["--debug-recording-profile", "exact-local-v1"],
            vec![
                "--debug-recording-output",
                "session",
                "--debug-recording-profile",
                "unbounded",
                "--debug-recording-checkpoint-interval",
                "10",
            ],
            vec![
                "--debug-recording-output",
                "session",
                "--debug-recording-profile",
                "exact-local-v1",
                "--debug-recording-checkpoint-interval",
                "0",
            ],
        ] {
            assert!(parse(&base.iter().copied().chain(extra).collect::<Vec<_>>()).is_err());
        }
        let args = base
            .into_iter()
            .chain([
                "--debug-recording-output",
                "session",
                "--debug-recording-profile",
                "exact-local-v1",
                "--debug-recording-checkpoint-interval",
                "7",
                "--vcpus",
                "2",
                "--quantum",
                "37",
            ])
            .collect::<Vec<_>>();
        match parse(&args).unwrap().command {
            Commands::Reproduce {
                debug_recording_output,
                debug_recording_profile,
                debug_recording_checkpoint_interval,
                vcpus,
                quantum,
                ..
            } => {
                assert_eq!(debug_recording_output.as_deref(), Some("session"));
                assert_eq!(debug_recording_profile.as_deref(), Some("exact-local-v1"));
                assert_eq!(
                    debug_recording_checkpoint_interval.map(PositiveU64::get),
                    Some(7)
                );
                assert_eq!((vcpus.get(), quantum.get()), (2, 37));
            }
            _ => panic!("expected reproduction"),
        }
    }

    // r[verify chaoscontrol.replay_debugger.producer]
    #[test]
    fn recording_plan_admits_start_and_end_and_rejects_overflow_and_exhaustion() {
        let mut limits = chaoscontrol_replay::session::SessionLimits::default();
        const MEMORY: usize = 1024 * 1024;
        assert_eq!(
            debug_capture_plan(50, 20, 10, 1, MEMORY, limits).unwrap(),
            70
        );
        assert_eq!(
            debug_capture_plan(50, 0, 10, 1, MEMORY, limits).unwrap(),
            50
        );
        assert!(debug_capture_plan(u64::MAX, 1, 10, 1, MEMORY, limits).is_err());
        assert!(debug_capture_plan(50, 20, 0, 1, MEMORY, limits).is_err());
        assert!(
            debug_capture_plan(50, limits.max_replay_ticks + 1, 10, 1, MEMORY, limits).is_err()
        );
        limits.max_checkpoints = 2;
        assert!(debug_capture_plan(50, 20, 10, 1, MEMORY, limits).is_err());
        limits.max_checkpoints = 3;
        limits.max_total_bytes = 2 * MEMORY as u64;
        assert!(debug_capture_plan(50, 20, 10, 1, MEMORY, limits).is_err());
    }

    // r[verify chaoscontrol.replay_debugger.producer]
    #[test]
    fn recording_deadline_invalidates_capture_without_stopping_reproduction() {
        const ROUNDS: u64 = 5;
        for expires_at in [None, Some(2)] {
            let mut capture = Some(Vec::new());
            let mut recording_error = None;
            let mut executed = 0;
            while executed < ROUNDS {
                expire_debug_capture(
                    &mut capture,
                    &mut recording_error,
                    expires_at.is_some_and(|tick| executed >= tick),
                );
                executed += 1;
                if let Some(rounds) = capture.as_mut() {
                    rounds.push(executed);
                }
            }
            assert_eq!(executed, ROUNDS);
            if expires_at.is_some() {
                assert!(capture.is_none(), "partial capture must not be publishable");
                assert!(recording_error.as_deref().unwrap().contains("deadline"));
            } else {
                assert_eq!(capture.unwrap(), vec![1, 2, 3, 4, 5]);
                assert!(recording_error.is_none());
            }
        }
    }

    #[test]
    fn capture_and_publication_failure_preserve_both_reproduction_statuses() {
        let root = tempfile::tempdir().unwrap();
        let retained = root.path().join("completed.json");
        write_new_synced(&retained, b"previous completed session").unwrap();
        let publication_error = write_new_synced(&retained, b"replacement")
            .unwrap_err()
            .to_string();
        assert_eq!(
            std::fs::read(&retained).unwrap(),
            b"previous completed session"
        );
        for status in [0, 1] {
            assert_eq!(reproduction_status_after_recording(status, None), status);
            assert_eq!(
                reproduction_status_after_recording(status, Some(&publication_error)),
                status
            );
            let mut capture = Some(vec![1, 2]);
            let mut error = None;
            fail_debug_capture(
                &mut capture,
                &mut error,
                "completed-round capture failed".into(),
            );
            assert!(capture.is_none());
            assert_eq!(
                reproduction_status_after_recording(status, error.as_deref()),
                status
            );
            // Later timeout handling must not erase the original capture failure.
            expire_debug_capture(&mut capture, &mut error, true);
            assert_eq!(error.as_deref(), Some("completed-round capture failed"));
        }
    }

    fn run_policy(args: &[&str]) -> FrontierPolicy {
        match parse(args).expect("run parses").command {
            Commands::Run {
                frontier_policy, ..
            } => frontier_policy,
            _ => panic!("expected run"),
        }
    }

    fn campaign_policy(args: &[&str]) -> FrontierPolicy {
        match parse(args).expect("campaign parses").command {
            Commands::Campaign {
                frontier_policy, ..
            } => frontier_policy,
            _ => panic!("expected campaign"),
        }
    }

    fn resume_policy(args: &[&str]) -> Option<FrontierPolicy> {
        match parse(args).expect("resume parses").command {
            Commands::Resume {
                frontier_policy, ..
            }
            | Commands::CampaignResume {
                frontier_policy, ..
            } => frontier_policy,
            _ => panic!("expected a resume command"),
        }
    }

    const RANDOM_FAULTS_FLAG: &str = "--random-faults";

    /// `random_faults` parsed from a `run` or `campaign` command line.
    fn random_faults(args: &[&str]) -> Result<bool, clap::Error> {
        match parse(args)?.command {
            Commands::Run { random_faults, .. } | Commands::Campaign { random_faults, .. } => {
                Ok(random_faults)
            }
            _ => panic!("expected run or campaign"),
        }
    }

    // r[verify chaoscontrol.system_runs.fault_injection.scenario.exploration]
    #[test]
    fn run_and_campaign_inject_random_faults_unless_explicitly_opted_out() {
        for command in [
            vec!["run", "-k", "k"],
            vec!["campaign", "-k", "k", "-o", "out"],
        ] {
            assert!(random_faults(&command).expect("default parses"));
            for (value, expected) in [("true", true), ("false", false)] {
                let mut explicit = command.clone();
                explicit.extend([RANDOM_FAULTS_FLAG, value]);
                assert_eq!(random_faults(&explicit).expect("explicit parses"), expected);
            }
            for value in ["off", "no", "0", ""] {
                let mut malformed = command.clone();
                malformed.extend([RANDOM_FAULTS_FLAG, value]);
                assert!(
                    random_faults(&malformed).is_err(),
                    "{value:?} must not parse"
                );
            }
            let mut bare = command.clone();
            bare.push(RANDOM_FAULTS_FLAG);
            assert!(random_faults(&bare).is_err(), "the setting needs a value");
        }
    }

    // r[verify chaoscontrol.campaign_policy.cutover.valid]
    // r[verify chaoscontrol.campaign_policy.rollback.invalid]
    #[test]
    fn run_and_campaign_default_to_campaign_without_a_flag() {
        assert_eq!(run_policy(&["run", "-k", "k"]), FrontierPolicy::Campaign);
        assert_eq!(
            campaign_policy(&["campaign", "-k", "k", "-o", "out"]),
            FrontierPolicy::Campaign
        );
        assert_eq!(
            run_policy(&["run", "-k", "k", POLICY_FLAG, CAMPAIGN]),
            FrontierPolicy::Campaign
        );
    }

    // r[verify chaoscontrol.campaign_policy.rollback.valid]
    #[test]
    fn legacy_diagnostic_is_selected_only_by_its_explicit_value() {
        assert_eq!(
            run_policy(&["run", "-k", "k", POLICY_FLAG, LEGACY_DIAGNOSTIC]),
            FrontierPolicy::LegacyDiagnostic
        );
        assert_eq!(
            campaign_policy(&[
                "campaign",
                "-k",
                "k",
                "-o",
                "out",
                POLICY_FLAG,
                LEGACY_DIAGNOSTIC
            ]),
            FrontierPolicy::LegacyDiagnostic
        );
    }

    #[test]
    fn resume_commands_record_only_an_explicit_policy() {
        assert_eq!(resume_policy(&["resume", "-c", "dir"]), None);
        assert_eq!(
            resume_policy(&["resume", "-c", "dir", POLICY_FLAG, LEGACY_DIAGNOSTIC]),
            Some(FrontierPolicy::LegacyDiagnostic)
        );
        assert_eq!(resume_policy(&["campaign-resume", "-c", "dir"]), None);
        assert_eq!(
            resume_policy(&["campaign-resume", "-c", "dir", POLICY_FLAG, CAMPAIGN]),
            Some(FrontierPolicy::Campaign)
        );
    }

    #[test]
    fn unknown_frontier_policies_are_rejected_by_every_subcommand() {
        for unknown in UNKNOWN_POLICIES {
            for args in policy_commands(unknown) {
                let error = match parse(&args) {
                    Ok(_) => panic!("{args:?} must be rejected"),
                    Err(error) => error,
                };
                assert_eq!(error.kind(), clap::error::ErrorKind::ValueValidation);
            }
        }
    }

    // r[verify chaoscontrol.campaign_policy.rollback.invalid]
    #[test]
    fn retired_policy_spellings_are_rejected_and_name_the_replacement() {
        for (retired, replacement) in RETIRED_POLICIES.into_iter().zip([
            format!("\"{LEGACY_DIAGNOSTIC}\""),
            format!("\"{CAMPAIGN}\""),
        ]) {
            for args in policy_commands(retired) {
                let error = match parse(&args) {
                    Ok(_) => panic!("{args:?} must be rejected"),
                    Err(error) => error,
                };
                assert_eq!(error.kind(), clap::error::ErrorKind::ValueValidation);
                assert!(
                    error.to_string().contains(&replacement),
                    "{args:?}: {error}"
                );
            }
        }
    }

    // r[verify chaoscontrol.campaign_policy.cutover.valid]
    // r[verify chaoscontrol.campaign_policy.rollback.invalid]
    #[test]
    fn resume_never_selects_legacy_diagnostic_implicitly() {
        assert_eq!(
            resume_frontier_policy(None, FrontierPolicy::Campaign),
            Ok(FrontierPolicy::Campaign)
        );
        assert_eq!(
            resume_frontier_policy(None, FrontierPolicy::LegacyDiagnostic),
            Err(ImplicitLegacyDiagnosticResume)
        );
        assert!(ImplicitLegacyDiagnosticResume
            .to_string()
            .contains("--frontier-policy legacy-diagnostic"));
        for recorded in FrontierPolicy::ALL {
            for explicit in FrontierPolicy::ALL {
                assert_eq!(
                    resume_frontier_policy(Some(explicit), recorded),
                    Ok(explicit)
                );
            }
        }
    }

    fn run_progress(extra: &[&str]) -> Result<SmpProgressArgs, clap::Error> {
        match parse(&[&["run", "--kernel", "kernel"][..], extra].concat())?.command {
            Commands::Run { smp_progress, .. } => Ok(smp_progress),
            _ => unreachable!(),
        }
    }

    // r[verify chaoscontrol.kvm_debug_boundary.admission]
    #[test]
    fn coarse_run_requires_explicit_mode_profile_and_boundary_budget() {
        let explicit = [
            "--smp-progress-mode",
            "kvm-debug-boundary",
            "--smp-boundary-profile",
            "kvm-debug-exit-boundary-v1",
            "--smp-boundary-quantum",
            "37",
        ];
        let (mode, budget) = run_progress(&explicit).unwrap().resolve().unwrap();
        assert_eq!(mode, ProgressMode::KvmDebugBoundary);
        assert_eq!(
            budget,
            ProgressBudget::KvmBoundaries {
                profile_id: BoundaryProfileId::KvmDebugExitBoundaryV1,
                count: 37,
            }
        );
        for missing in [
            vec!["--smp-progress-mode", "kvm-debug-boundary"],
            vec![
                "--smp-progress-mode",
                "kvm-debug-boundary",
                "--smp-boundary-quantum",
                "37",
            ],
            vec![
                "--smp-progress-mode",
                "kvm-debug-boundary",
                "--smp-boundary-profile",
                "kvm-debug-exit-boundary-v1",
            ],
            vec![
                "--smp-progress-mode",
                "exact-single-step",
                "--smp-boundary-quantum",
                "37",
            ],
        ] {
            assert!(run_progress(&missing).unwrap().resolve().is_err());
        }
        for malformed in [
            vec!["--smp-progress-mode", "automatic"],
            vec!["--smp-boundary-quantum", "37"],
            vec![
                "--smp-progress-mode",
                "kvm-debug-boundary",
                "--smp-boundary-profile",
                "unknown",
            ],
            vec![
                "--smp-progress-mode",
                "kvm-debug-boundary",
                "--smp-boundary-quantum",
                "0",
            ],
            vec![
                "--smp-progress-mode",
                "kvm-debug-boundary",
                "--smp-boundary-quantum",
                "37",
                "--smp-instruction-quantum",
                "37",
            ],
        ] {
            assert!(run_progress(&malformed).is_err());
        }
        assert_eq!(
            run_progress(&[]).unwrap().resolve().unwrap().0,
            ProgressMode::ExactSingleStep
        );
        assert_eq!(
            run_progress(&["--smp-instruction-quantum", "37"])
                .unwrap()
                .resolve()
                .unwrap(),
            (
                ProgressMode::ExactSingleStep,
                ProgressBudget::Instructions(37)
            )
        );
    }

    // r[verify chaoscontrol.kvm_debug_boundary.persistence]
    #[test]
    fn retained_coarse_execution_requires_optin_and_never_overrides_budget_or_profile() {
        let vm = VmConfig {
            num_vcpus: 2,
            smp_progress_mode: ProgressMode::KvmDebugBoundary,
            smp_progress_budget: ProgressBudget::KvmBoundaries {
                profile_id: BoundaryProfileId::KvmDebugExitBoundaryV1,
                count: 37,
            },
            ..Default::default()
        };
        assert!(SmpProgressArgs::default().authorize_retained(&vm).is_err());
        let mut explicit = SmpProgressArgs {
            smp_progress_mode: Some("kvm-debug-boundary".into()),
            ..Default::default()
        };
        assert!(explicit.authorize_retained(&vm).is_ok());
        explicit.smp_boundary_quantum = Some(38);
        assert!(explicit.authorize_retained(&vm).is_err());
        explicit.smp_boundary_quantum = Some(37);
        explicit.smp_boundary_profile = Some("kvm-debug-exit-boundary-v1".into());
        assert!(explicit.authorize_retained(&vm).is_ok());
        explicit.smp_boundary_profile = Some("unknown".into());
        assert!(explicit.authorize_retained(&vm).is_err());
        explicit.smp_boundary_profile = None;
        explicit.smp_instruction_quantum = Some(37);
        assert!(explicit.authorize_retained(&vm).is_err());
        let randomized = scheduling_strategy("randomized", vm.smp_progress_budget);
        let SchedulingStrategy::Randomized {
            min_budget,
            max_budget,
        } = randomized
        else {
            panic!("randomized strategy");
        };
        assert!(min_budget.same_unit(vm.smp_progress_budget));
        assert!(max_budget.same_unit(vm.smp_progress_budget));
        assert!(min_budget.count() < max_budget.count());
    }

    #[test]
    fn embedded_cutover_constants_pass_admission() {
        chaoscontrol_evidence::campaign_policy_readiness::admit_embedded_cutover_receipt(
            EMBEDDED_CUTOVER_RECEIPT_JSON,
            EMBEDDED_EXPLORE_MANIFEST,
            EMBEDDED_WORKSPACE_LOCK,
        )
        .expect("compile-time embedded cutover sources must admit");
    }

    #[test]
    fn run_json_flag_and_pack_initrd_subcommand_parse() {
        match parse(&["run", "-k", "vmlinux"])
            .expect("run without --json")
            .command
        {
            Commands::Run { json, .. } => assert!(!json),
            _ => panic!("expected run"),
        }
        match parse(&["run", "-k", "vmlinux", "--json"])
            .expect("run with --json")
            .command
        {
            Commands::Run { json, .. } => assert!(json),
            _ => panic!("expected run"),
        }
        match parse(&[
            "pack-initrd",
            "--guest-bin",
            "guest.elf",
            "--output",
            "initrd.cpio",
            "--bundle-shared-libs",
            "--json",
        ])
        .expect("pack-initrd parses")
        .command
        {
            Commands::PackInitrd {
                guest_bin,
                output,
                bundle_shared_libs,
                json,
            } => {
                assert_eq!(guest_bin, "guest.elf");
                assert_eq!(output, "initrd.cpio");
                assert!(bundle_shared_libs);
                assert!(json);
            }
            _ => panic!("expected pack-initrd"),
        }
    }

    #[test]
    fn repeatability_gate_parses_defaults_and_lattice_flags() {
        let base = [
            "repeatability-gate",
            "--kernel",
            "vmlinux",
            "--initrd",
            "initrd.cpio",
            "--workload",
            "none",
            "--output-root",
            "/tmp/gate",
            "--receipt",
            "/tmp/gate/receipt.json",
        ];
        match parse(&base)
            .expect("repeatability-gate defaults parse")
            .command
        {
            Commands::RepeatabilityGate {
                quantum,
                mode,
                random_faults,
                memory_mb,
                max_frontier,
                disk_image,
                scenario,
                scenario_phase_ticks,
                scenario_turns,
                json,
                ..
            } => {
                assert_eq!(quantum.get(), 100);
                assert_eq!(mode, GateMode::FaultSchedule);
                assert_eq!(random_faults, DEFAULT_RANDOM_FAULTS);
                assert_eq!(memory_mb, None);
                assert_eq!(max_frontier, None);
                assert_eq!(disk_image, None);
                assert_eq!(scenario, None);
                assert_eq!(scenario_phase_ticks, None);
                assert_eq!(scenario_turns, None);
                assert!(!json);
            }
            _ => panic!("expected repeatability-gate"),
        }

        let mut explicit = base.to_vec();
        explicit.extend([
            "--quantum",
            "250",
            "--mode",
            "hybrid",
            "--random-faults",
            "false",
            "--memory-mb",
            "512",
            "--max-frontier",
            "16",
            "--disk-image",
            "/tmp/workday-chaos-storage.ext4",
            "--scenario",
            "volatile_write_ring",
            "--scenario-phase-ticks",
            "250",
            "--scenario-turns",
            "4",
            "--json",
        ]);
        match parse(&explicit)
            .expect("repeatability-gate explicit flags parse")
            .command
        {
            Commands::RepeatabilityGate {
                quantum,
                mode,
                random_faults,
                memory_mb,
                max_frontier,
                disk_image,
                scenario,
                scenario_phase_ticks,
                scenario_turns,
                json,
                ..
            } => {
                assert_eq!(quantum.get(), 250);
                assert_eq!(mode, GateMode::Hybrid);
                assert!(!random_faults);
                assert_eq!(memory_mb.map(MemoryMb::get), Some(512));
                assert_eq!(max_frontier.map(PositiveUsize::get), Some(16));
                assert_eq!(
                    disk_image.as_ref().map(DiskImagePath::as_str),
                    Some("/tmp/workday-chaos-storage.ext4")
                );
                assert_eq!(scenario, Some(ScenarioFamily::VolatileWriteRing));
                assert_eq!(scenario_phase_ticks.map(PositiveU64::get), Some(250));
                assert_eq!(scenario_turns.map(PositiveUsize::get), Some(4));
                assert!(json);
            }
            _ => panic!("expected repeatability-gate"),
        }

        for (raw_scenario, expected) in [
            ("network-ring", ScenarioFamily::NetworkRing),
            ("NetworkRing", ScenarioFamily::NetworkRing),
            ("volatile-write-ring", ScenarioFamily::VolatileWriteRing),
            ("degraded-io-ring", ScenarioFamily::DegradedIoRing),
            ("degraded_io_ring", ScenarioFamily::DegradedIoRing),
        ] {
            let mut args = base.to_vec();
            args.extend(["--scenario", raw_scenario]);
            match parse(&args).expect("scenario family parses").command {
                Commands::RepeatabilityGate { scenario, .. } => {
                    assert_eq!(scenario, Some(expected));
                }
                _ => panic!("expected repeatability-gate"),
            }
        }

        for orphan in [
            ["--scenario-phase-ticks", "250"],
            ["--scenario-turns", "4"],
        ] {
            let mut args = base.to_vec();
            args.extend(orphan);
            let error = parse(&args)
                .err()
                .unwrap_or_else(|| panic!("{orphan:?} without --scenario must fail"));
            assert_eq!(error.kind(), clap::error::ErrorKind::MissingRequiredArgument);
        }

        for invalid in [
            ["--memory-mb", "0"],
            ["--memory-mb", "18446744073709551615"],
            ["--max-frontier", "0"],
            ["--disk-image", ""],
            ["--disk-image", "   "],
            ["--disk-image", " /tmp/disk.ext4"],
            ["--disk-image", "/tmp/disk.ext4 "],
            ["--extra-cmdline", "bad\nline"],
            ["--extra-cmdline", "bad\rline"],
            ["--scenario", ""],
            ["--scenario", "unknown-scenario"],
        ] {
            let mut args = base.to_vec();
            args.extend(invalid);
            let error = parse(&args)
                .err()
                .unwrap_or_else(|| panic!("invalid optional arg {invalid:?} must fail"));
            assert_eq!(error.kind(), clap::error::ErrorKind::ValueValidation);
        }

        for bad_required in [
            [
                "repeatability-gate",
                "--kernel",
                "",
                "--initrd",
                "initrd.cpio",
                "--workload",
                "none",
                "--output-root",
                "/tmp/gate",
                "--receipt",
                "/tmp/gate/receipt.json",
            ],
            [
                "repeatability-gate",
                "--kernel",
                "vmlinux",
                "--initrd",
                "   ",
                "--workload",
                "none",
                "--output-root",
                "/tmp/gate",
                "--receipt",
                "/tmp/gate/receipt.json",
            ],
            [
                "repeatability-gate",
                "--kernel",
                "vm\nlinux",
                "--initrd",
                "initrd.cpio",
                "--workload",
                "none",
                "--output-root",
                "/tmp/gate",
                "--receipt",
                "/tmp/gate/receipt.json",
            ],
        ] {
            let error = parse(&bad_required)
                .err()
                .unwrap_or_else(|| panic!("invalid required path {bad_required:?} must fail"));
            assert_eq!(error.kind(), clap::error::ErrorKind::ValueValidation);
        }

        for invalid_scenario_bound in [
            ["--scenario", "network-ring", "--scenario-phase-ticks", "0"],
            ["--scenario", "network-ring", "--scenario-turns", "0"],
        ] {
            let mut args = base.to_vec();
            args.extend(invalid_scenario_bound);
            let error = parse(&args)
                .err()
                .unwrap_or_else(|| panic!("invalid bound {invalid_scenario_bound:?} must fail"));
            assert_eq!(error.kind(), clap::error::ErrorKind::ValueValidation);
        }

        let mut bare_random_faults = base.to_vec();
        bare_random_faults.push("--random-faults");
        assert!(
            parse(&bare_random_faults).is_err(),
            "--random-faults requires an explicit boolean value"
        );

        for invalid in [
            ["--vms", "0"],
            ["--rounds", "0"],
            ["--branches", "0"],
            ["--ticks", "0"],
            ["--quantum", "0"],
            ["--bootstrap-budget", "0"],
        ] {
            let mut args = base.to_vec();
            args.extend(invalid);
            let error = parse(&args)
                .err()
                .unwrap_or_else(|| panic!("invalid bound {invalid:?} must fail"));
            assert_eq!(error.kind(), clap::error::ErrorKind::ValueValidation);
        }

        let mut bad_mode = base.to_vec();
        bad_mode.extend(["--mode", "invalid-mode"]);
        let mode_err = parse(&bad_mode).err().expect("invalid --mode must fail");
        assert_eq!(mode_err.kind(), clap::error::ErrorKind::InvalidValue);

        for bad_workload in ["../escape", "/abs", "", ".", "..", "a/b", "bad space"] {
            let args = [
                "repeatability-gate",
                "--kernel",
                "vmlinux",
                "--initrd",
                "initrd.cpio",
                "--workload",
                bad_workload,
                "--output-root",
                "/tmp/gate",
                "--receipt",
                "/tmp/gate/receipt.json",
            ];
            let error = parse(&args)
                .err()
                .unwrap_or_else(|| panic!("bad workload {bad_workload:?} must fail"));
            assert_eq!(error.kind(), clap::error::ErrorKind::ValueValidation);
        }
    }

    #[test]
    fn memory_mb_rejects_zero_and_overflow_across_subcommands() {
        let subcommands: &[&[&str]] = &[
            &["run", "--kernel", "vmlinux"],
            &["campaign", "--kernel", "vmlinux", "--output", "/tmp/out"],
            &["minimize", "--kernel", "vmlinux", "--bug", "bug.json"],
            &["reproduce", "--kernel", "vmlinux", "--bug", "bug.json"],
        ];

        for base in subcommands {
            assert!(
                parse(base).is_ok(),
                "default --memory-mb should parse for {base:?}"
            );

            for invalid in ["0", "17592186044416", "18014398509481984"] {
                let mut args = base.to_vec();
                args.extend(["--memory-mb", invalid]);
                let error = parse(&args).err().unwrap_or_else(|| {
                    panic!("{base:?} must reject --memory-mb {invalid}");
                });
                assert_eq!(
                    error.kind(),
                    clap::error::ErrorKind::ValueValidation,
                    "{base:?} --memory-mb {invalid} should fail ValueValidation"
                );
            }

            let mut valid = base.to_vec();
            valid.extend(["--memory-mb", "512"]);
            assert!(
                parse(&valid).is_ok(),
                "{base:?} should accept positive non-overflowing --memory-mb"
            );
        }
    }

    #[test]
    fn max_frontier_rejects_zero_on_run_and_campaign() {
        let subcommands: &[&[&str]] = &[
            &["run", "--kernel", "vmlinux"],
            &["campaign", "--kernel", "vmlinux", "--output", "/tmp/out"],
        ];

        for base in subcommands {
            assert!(
                parse(base).is_ok(),
                "default --max-frontier should parse for {base:?}"
            );

            let mut invalid = base.to_vec();
            invalid.extend(["--max-frontier", "0"]);
            let error = parse(&invalid)
                .err()
                .unwrap_or_else(|| panic!("{base:?} must reject --max-frontier 0"));
            assert_eq!(error.kind(), clap::error::ErrorKind::ValueValidation);

            let mut valid = base.to_vec();
            valid.extend(["--max-frontier", "16"]);
            assert!(
                parse(&valid).is_ok(),
                "{base:?} should accept positive --max-frontier"
            );
        }
    }

    #[test]
    fn checked_memory_helpers_reject_overflow_and_zero() {
        let mem_256 = MemoryMb::try_new(256).expect("256 MiB is valid");
        assert_eq!(mem_256.bytes(), 256 * BYTES_PER_MIB);
        assert!(MemoryMb::try_new(0).is_err());
        assert!(MemoryMb::try_new(usize::MAX / BYTES_PER_MIB + 1).is_err());
        assert!(MemoryMb::try_new(usize::MAX).is_err());

        assert_eq!(
            mem_256.aggregate_mb(PositiveUsize::try_new(4).unwrap()),
            Some(1024)
        );
        assert_eq!(
            MemoryMb::try_new(2)
                .unwrap()
                .aggregate_mb(PositiveUsize::try_new(usize::MAX / 2 + 1).unwrap()),
            None
        );
        assert_eq!(
            mem_256.aggregate_mb(PositiveUsize::try_new(usize::MAX).unwrap()),
            None
        );

        assert_eq!(
            mem_256.campaign_aggregate_mb(4, PositiveUsize::try_new(3).unwrap()),
            Some(3072)
        );
        assert_eq!(
            MemoryMb::try_new(1)
                .unwrap()
                .campaign_aggregate_mb(usize::MAX / 2 + 1, PositiveUsize::try_new(2).unwrap()),
            None
        );
        assert_eq!(
            MemoryMb::try_new(usize::MAX / BYTES_PER_MIB)
                .unwrap()
                .campaign_aggregate_mb(2, PositiveUsize::try_new(BYTES_PER_MIB).unwrap()),
            None
        );
    }

    #[test]
    fn shared_validated_bounds_and_gate_mode_enforce_across_subcommands() {
        for base in [
            &["run", "--kernel", "vmlinux"][..],
            &["campaign", "--kernel", "vmlinux", "--output", "/tmp/out"][..],
        ] {
            for invalid in [
                ["--vms", "0"],
                ["--rounds", "0"],
                ["--branches", "0"],
                ["--ticks", "0"],
                ["--quantum", "0"],
                ["--vcpus", "0"],
                ["--bootstrap-budget", "0"],
            ] {
                let mut args = base.to_vec();
                args.extend(invalid);
                let error = parse(&args)
                    .err()
                    .unwrap_or_else(|| panic!("{base:?} must reject {invalid:?}"));
                assert_eq!(error.kind(), clap::error::ErrorKind::ValueValidation);
            }

            let mut bad_mode = base.to_vec();
            bad_mode.extend(["--mode", "invalid-mode"]);
            let error = parse(&bad_mode)
                .err()
                .unwrap_or_else(|| panic!("{base:?} must reject invalid --mode"));
            assert_eq!(error.kind(), clap::error::ErrorKind::InvalidValue);
        }

        for base in [
            &["minimize", "--kernel", "vmlinux", "--bug", "bug.json"][..],
            &["reproduce", "--kernel", "vmlinux", "--bug", "bug.json"][..],
        ] {
            for invalid in [
                ["--vms", "0"],
                ["--quantum", "0"],
                ["--vcpus", "0"],
                ["--bootstrap-budget", "0"],
            ] {
                let mut args = base.to_vec();
                args.extend(invalid);
                let error = parse(&args)
                    .err()
                    .unwrap_or_else(|| panic!("{base:?} must reject {invalid:?}"));
                assert_eq!(error.kind(), clap::error::ErrorKind::ValueValidation);
            }
        }
    }

    #[test]
    fn campaign_cli_validates_seed_count_and_explicit_seed_set() {
        let base = ["campaign", "--kernel", "vmlinux", "--output", "/tmp/out"];
        let max_seeds = chaoscontrol_explore::validated_config::MAX_CAMPAIGN_SEEDS;
        let over_max = (max_seeds + 1).to_string();
        let at_max = max_seeds.to_string();

        for bad_count in ["0", over_max.as_str()] {
            let mut args = base.to_vec();
            args.extend(["--campaign-seeds", bad_count]);
            let error = parse(&args)
                .err()
                .unwrap_or_else(|| panic!("--campaign-seeds {bad_count} must fail"));
            assert_eq!(error.kind(), clap::error::ErrorKind::ValueValidation);
        }

        let mut valid_max = base.to_vec();
        valid_max.extend(["--campaign-seeds", at_max.as_str()]);
        match parse(&valid_max)
            .expect("MAX_CAMPAIGN_SEEDS parses")
            .command
        {
            Commands::Campaign { campaign_seeds, .. } => {
                assert_eq!(campaign_seeds.get(), max_seeds);
            }
            _ => panic!("expected campaign"),
        }

        let too_many_csv = (0..=max_seeds as u64)
            .map(|seed| seed.to_string())
            .collect::<Vec<_>>()
            .join(",");
        for bad_seeds in ["", "42,42", "1,,2", "abc", too_many_csv.as_str()] {
            let mut args = base.to_vec();
            args.extend(["--seeds", bad_seeds]);
            let error = parse(&args)
                .err()
                .unwrap_or_else(|| panic!("--seeds {bad_seeds:?} must fail"));
            assert_eq!(error.kind(), clap::error::ErrorKind::ValueValidation);
        }

        let mut valid_seeds = base.to_vec();
        valid_seeds.extend(["--seeds", "0,42,99"]);
        match parse(&valid_seeds)
            .expect("explicit seed list parses")
            .command
        {
            Commands::Campaign { seeds, .. } => {
                assert_eq!(
                    seeds.expect("validated seeds").as_slice(),
                    &[0, 42, 99]
                );
            }
            _ => panic!("expected campaign"),
        }
    }

    #[test]
    fn campaign_cli_parses_memory_mb_and_json_flags() {
        let base = ["campaign", "--kernel", "vmlinux", "--output", "/tmp/out"];

        match parse(&base).expect("campaign defaults parse").command {
            Commands::Campaign {
                memory_mb, json, ..
            } => {
                assert_eq!(memory_mb, MemoryMb::DEFAULT);
                assert_eq!(memory_mb.get(), 256);
                assert!(!json);
            }
            _ => panic!("expected campaign"),
        }

        let mut explicit = base.to_vec();
        explicit.extend(["--memory-mb", "128", "--json"]);
        match parse(&explicit)
            .expect("campaign --memory-mb 128 --json parses")
            .command
        {
            Commands::Campaign {
                memory_mb, json, ..
            } => {
                assert_eq!(memory_mb.get(), 128);
                assert_eq!(memory_mb.bytes(), 128 * BYTES_PER_MIB);
                assert!(json);
            }
            _ => panic!("expected campaign"),
        }

        let mut zero_memory = base.to_vec();
        zero_memory.extend(["--memory-mb", "0"]);
        let error = parse(&zero_memory)
            .err()
            .expect("campaign --memory-mb 0 must fail");
        assert_eq!(error.kind(), clap::error::ErrorKind::ValueValidation);
    }

    fn test_admitted_assertion(
        alias: u64,
        observation: bool,
    ) -> (
        chaoscontrol_protocol::admission::AssertionEvidenceIdentity,
        chaoscontrol_fault::oracle::OracleReport,
    ) {
        use chaoscontrol_protocol::admission::{
            token_for_descriptors, AssertionEvidenceIdentity, BoundAssertionEvent, CatalogBuilder,
        };
        use chaoscontrol_protocol::identity::{
            AssertionDescriptor, AssertionKind, AssertionLogicalKey, ASSERTION_IDENTITY_VERSION,
        };

        let descriptor = AssertionDescriptor {
            identity_version: ASSERTION_IDENTITY_VERSION,
            namespace: "org.example.explore".to_string(),
            logical_key: AssertionLogicalKey::Stable {
                key: format!("assertion-{alias}"),
            },
            kind: AssertionKind::Always,
            message: format!("assertion {alias}"),
            source_file: "src/test.rs".to_string(),
            source_line: 1,
            source_column: 1,
            guest: "guest".to_string(),
            category: "invariant".to_string(),
            compatibility_id: Some(u32::try_from(alias).expect("alias fits u32")),
        };
        let token =
            token_for_descriptors(std::slice::from_ref(&descriptor)).expect("catalog token");
        let mut builder = CatalogBuilder::begin(1).expect("catalog begins");
        builder.insert(descriptor).expect("descriptor inserts");
        let catalog = builder.complete(token).expect("catalog completes");
        let admitted = catalog
            .assertions
            .values()
            .next()
            .expect("admitted assertion");
        let identity =
            AssertionEvidenceIdentity::from_admitted(admitted, token).expect("evidence identity");
        let mut oracle = chaoscontrol_fault::oracle::PropertyOracle::new();
        oracle.activate_catalog(catalog).expect("catalog activates");
        oracle.begin_run();
        oracle
            .record_bound_event(
                &BoundAssertionEvent {
                    catalog_token: identity.catalog_token,
                    fingerprint: identity.fingerprint,
                    kind: identity.descriptor.kind,
                },
                observation,
                None,
            )
            .expect("observation records");
        oracle.end_run();
        (identity, oracle.report())
    }

    fn test_bug_report(
        bug_id: u64,
        identity: chaoscontrol_protocol::admission::AssertionEvidenceIdentity,
        schedule: FaultSchedule,
    ) -> BugReport {
        BugReport {
            bug_id,
            assertion_id: u64::from(identity.descriptor.compatibility_id.unwrap_or(1)),
            assertion_identity: identity,
            process_instances: Default::default(),
            fallback_scope: None,
            marker_context: None,
            assertion_location: format!("assertion {bug_id}"),
            schedule,
            snapshot: None,
            tick: 100,
            replay_parent_depth: 0,
            replay_parent_snapshot_ref: None,
            dedup_key: bug_id + 1,
            schedule_variant: None,
            scenario_config: None,
            scenario_summary: None,
            random_faults: false,
        }
    }

    #[test]
    fn campaign_resume_cli_parses_json_flag_and_documents_canonical_exit_statuses() {
        match parse(&["campaign-resume", "--corpus", "/tmp/campaign"])
            .expect("campaign-resume defaults parse")
            .command
        {
            Commands::CampaignResume { corpus, json, .. } => {
                assert_eq!(corpus, "/tmp/campaign");
                assert!(!json);
            }
            _ => panic!("expected campaign-resume"),
        }

        match parse(&["campaign-resume", "--corpus", "/tmp/campaign", "--json"])
            .expect("campaign-resume --json parses")
            .command
        {
            Commands::CampaignResume { corpus, json, .. } => {
                assert_eq!(corpus, "/tmp/campaign");
                assert!(json);
            }
            _ => panic!("expected campaign-resume"),
        }

        let mut command = <Cli as clap::CommandFactory>::command();
        let sub = command
            .find_subcommand_mut("campaign-resume")
            .expect("campaign-resume subcommand");
        let help = sub.render_long_help().to_string();
        assert!(help.contains("--json"), "help must list --json:\n{help}");
        assert!(
            help.contains("0 clean, 1 bugs found, 2 operational failure"),
            "help must document canonical exit statuses:\n{help}"
        );
        assert!(
            help.contains("3 assertion-exercise floor failure"),
            "help must document floor failure exit status:\n{help}"
        );
    }

    #[test]
    fn campaign_resume_preserves_scenario_mode_random_faults_and_json_serial_mirror() {
        use chaoscontrol_explore::campaign::SerializableCampaignConfig;
        use chaoscontrol_explore::explorer::ExplorationMode;
        use chaoscontrol_fault::scenario::ScenarioConfig;

        let scenario = ScenarioConfig::new(ScenarioFamily::VolatileWriteRing, 2, 250, 4);
        let base = ExplorerConfig {
            kernel_path: "vmlinux".into(),
            initrd_path: Some("initrd.cpio".into()),
            disk_image_path: Some("disk.ext4".into()),
            num_vms: 2,
            exploration_mode: ExplorationMode::InputTree,
            scenario: Some(scenario.clone()),
            frontier_policy: FrontierPolicy::Campaign,
            random_faults: false,
            ..ExplorerConfig::default()
        };
        let mut persisted = SerializableCampaignConfig::from_explorer_config(&base);
        persisted.min_assertion_exercise = 3;

        let restored_human = explorer_config_from_campaign_progress(
            &persisted,
            None,
            FrontierPolicy::Campaign,
            false,
        )
        .expect("human config restores");
        assert_eq!(
            restored_human.scenario.as_ref().map(|s| s.family),
            Some(ScenarioFamily::VolatileWriteRing)
        );
        assert_eq!(
            restored_human.scenario.as_ref().map(|s| s.phase_ticks),
            Some(250)
        );
        assert_eq!(restored_human.scenario.as_ref().map(|s| s.turns), Some(4));
        assert_eq!(restored_human.exploration_mode, ExplorationMode::InputTree);
        assert!(!restored_human.random_faults);
        assert_eq!(
            restored_human.vm_config.serial_mirror,
            chaoscontrol_vmm::vm::SerialMirrorTarget::Stdout
        );

        let restored_json = explorer_config_from_campaign_progress(
            &persisted,
            Some(12),
            FrontierPolicy::Campaign,
            true,
        )
        .expect("json config restores");
        assert_eq!(restored_json.max_rounds, 12);
        assert_eq!(
            restored_json.scenario.as_ref().map(|s| s.family),
            Some(ScenarioFamily::VolatileWriteRing)
        );
        assert_eq!(
            restored_json.vm_config.serial_mirror,
            chaoscontrol_vmm::vm::SerialMirrorTarget::Stderr
        );

        assert!(
            explorer_config_from_campaign_progress(
                &persisted,
                Some(0),
                FrontierPolicy::Campaign,
                false
            )
            .is_err(),
            "rounds override of 0 must be rejected"
        );
    }

    #[test]
    fn campaign_resume_exit_code_contract_for_clean_bugs_failed_seeds_and_floor() {
        use chaoscontrol_explore::campaign::{aggregate_reports, CampaignReport};
        use chaoscontrol_explore::explorer::ExplorationReport;
        use chaoscontrol_explore::outcomes::ExplorerOutcome;
        use chaoscontrol_explore::run_summary::RunOutcome;

        let (identity, oracle_clean) = test_admitted_assertion(1, true);
        let projection_clean =
            chaoscontrol_explore::assertion_report::strict_projection(&oracle_clean)
                .expect("strict projection");
        let clean_seed = ExplorationReport {
            rounds: 2,
            total_branches: 4,
            failed_branches: 0,
            total_edges: 16,
            bugs: Vec::new(),
            corpus_size: 1,
            coverage_stats: chaoscontrol_explore::coverage::CoverageStats {
                total_edges: 16,
                total_runs: 4,
                edges_per_run_avg: 4.0,
            },
            network_stats: Default::default(),
            assertion_stats: projection_clean.stats,
            assertion_details: projection_clean.details,
            guidance: Vec::new(),
            assertion_catalog_status: projection_clean.catalog_status,
            collision_safe_assertion_evidence: projection_clean.collision_safe_evidence,
            assertion_identity_conflicts: Vec::new(),
            campaign_liveness_gaps: Vec::new(),
            distinct_failing_assertions: 0,
            round_history: Vec::new(),
            wall_clock_seconds: 1.0,
            branches_per_second: 4.0,
            edges_per_second: 16.0,
            scenario_config: None,
            scenario_summary: None,
            frontier_policy: FrontierPolicy::Campaign,
            release_eligible: true,
            stop: None,
        };

        let clean_report: CampaignReport = aggregate_reports(vec![(42, clean_seed, 1.0)], 1.0);
        let seeds = ValidatedSeedSet::try_new(vec![42]).expect("valid seed");
        let base_cfg = ExplorerConfig::default();
        let digest = Blake3Digest::parse(&format!("b3:{}", "a".repeat(64))).expect("digest");

        // 0 = clean
        let finalized_clean = finalize_campaign_report(
            &clean_report,
            &base_cfg,
            &seeds,
            0,
            digest.clone(),
            None,
            None,
        )
        .expect("clean campaign finalizes");
        assert_eq!(finalized_clean.outcome, ExplorerOutcome::Clean);
        assert_eq!(finalized_clean.outcome.exit_status(), 0);
        assert_eq!(finalized_clean.summary.outcome, RunOutcome::Clean);
        assert_eq!(finalized_clean.summary.exit_code, 0);

        // 3 = assertion-exercise floor failure (1 assertion exercised < floor of 2)
        let finalized_floor = finalize_campaign_report(
            &clean_report,
            &base_cfg,
            &seeds,
            2,
            digest.clone(),
            None,
            None,
        )
        .expect("floor-failed campaign finalizes");
        assert_eq!(finalized_floor.outcome, ExplorerOutcome::AssertionFloor);
        assert_eq!(finalized_floor.outcome.exit_status(), 3);
        assert_eq!(
            finalized_floor.summary.outcome,
            RunOutcome::AssertionFloorFailed
        );
        assert_eq!(finalized_floor.summary.exit_code, 3);

        // 2 = failed seeds (operational failure takes precedence over clean/bugs)
        let mut failed_seed_report = clean_report.clone();
        failed_seed_report
            .failed_seeds
            .push((43, "VM error: simulated panic".to_string()));
        let finalized_failed = finalize_campaign_report(
            &failed_seed_report,
            &base_cfg,
            &ValidatedSeedSet::try_new(vec![42, 43]).expect("valid seeds"),
            0,
            digest.clone(),
            None,
            None,
        )
        .expect("partially failed campaign finalizes");
        assert_eq!(finalized_failed.outcome, ExplorerOutcome::Failure);
        assert_eq!(finalized_failed.outcome.exit_status(), 2);
        assert_eq!(
            finalized_failed.summary.outcome,
            RunOutcome::OperationalFailure
        );
        assert_eq!(finalized_failed.summary.exit_code, 2);

        // 1 = bugs found
        let (_, oracle_fail) = test_admitted_assertion(1, false);
        let projection_fail =
            chaoscontrol_explore::assertion_report::strict_projection(&oracle_fail)
                .expect("strict projection");
        let bug = test_bug_report(0, identity, FaultSchedule::new());
        let buggy_seed = ExplorationReport {
            rounds: 2,
            total_branches: 4,
            failed_branches: 0,
            total_edges: 16,
            bugs: vec![bug],
            corpus_size: 1,
            coverage_stats: chaoscontrol_explore::coverage::CoverageStats {
                total_edges: 16,
                total_runs: 4,
                edges_per_run_avg: 4.0,
            },
            network_stats: Default::default(),
            assertion_stats: projection_fail.stats,
            assertion_details: projection_fail.details,
            guidance: Vec::new(),
            assertion_catalog_status: projection_fail.catalog_status,
            collision_safe_assertion_evidence: projection_fail.collision_safe_evidence,
            assertion_identity_conflicts: Vec::new(),
            campaign_liveness_gaps: Vec::new(),
            distinct_failing_assertions: 1,
            round_history: Vec::new(),
            wall_clock_seconds: 1.0,
            branches_per_second: 4.0,
            edges_per_second: 16.0,
            scenario_config: None,
            scenario_summary: None,
            frontier_policy: FrontierPolicy::Campaign,
            release_eligible: true,
            stop: None,
        };
        let buggy_report = aggregate_reports(vec![(42, buggy_seed, 1.0)], 1.0);
        let finalized_bugs = finalize_campaign_report(
            &buggy_report,
            &base_cfg,
            &seeds,
            0,
            digest.clone(),
            None,
            None,
        )
        .expect("buggy campaign finalizes");
        assert_eq!(finalized_bugs.outcome, ExplorerOutcome::BugsFound);
        assert_eq!(finalized_bugs.outcome.exit_status(), 1);
        assert_eq!(finalized_bugs.summary.outcome, RunOutcome::BugsFound);
        assert_eq!(finalized_bugs.summary.exit_code, 1);
        assert_eq!(finalized_bugs.summary.bugs_found, 1);

        // 2 = failed seeds still takes precedence even when another seed found bugs
        let mut buggy_with_failed = buggy_report;
        buggy_with_failed
            .failed_seeds
            .push((43, "panic: host error".to_string()));
        assert_eq!(
            campaign_exit_outcome(&buggy_with_failed, 0),
            ExplorerOutcome::Failure
        );
        assert_eq!(campaign_exit_outcome(&buggy_with_failed, 0).exit_status(), 2);
    }

    #[test]
    fn campaign_resume_completed_aggregation_honors_clean_and_bugs_found_outcomes_and_json() {
        use chaoscontrol_explore::campaign::{
            save_campaign_progress, CampaignProgress, SeedSummary, SerializableCampaignConfig,
        };
        use chaoscontrol_explore::checkpoint::{
            save_checkpoint, CheckpointConfig, ExplorationCheckpoint, SerializableBug,
        };
        use chaoscontrol_explore::outcomes::ExplorerOutcome;
        use chaoscontrol_explore::run_summary::{CampaignSummaryV1, RunOutcome};
        use chaoscontrol_fault::scenario::ScenarioConfig;

        for with_bug in [false, true] {
            let temp = tempfile::tempdir().expect("tempdir");
            let corpus_dir = temp.path().join("corpus");
            let seed_dir = corpus_dir.join("seed_42");
            fs::create_dir_all(&seed_dir).expect("create seed dir");
            let kernel_path = temp.path().join("vmlinux");
            fs::write(&kernel_path, b"fake-kernel-image").expect("write kernel");

            let scenario = ScenarioConfig::new(ScenarioFamily::NetworkRing, 2, 500, 3);
            let (identity, oracle_report) = test_admitted_assertion(7, !with_bug);
            let bugs = if with_bug {
                vec![SerializableBug::from(&test_bug_report(
                    0,
                    identity,
                    FaultSchedule::new(),
                ))]
            } else {
                Vec::new()
            };

            let base_explorer = ExplorerConfig {
                kernel_path: kernel_path.to_string_lossy().into_owned(),
                num_vms: 2,
                seed: 42,
                scenario: Some(scenario.clone()),
                frontier_policy: FrontierPolicy::Campaign,
                random_faults: false,
                ..ExplorerConfig::default()
            };
            let checkpoint = ExplorationCheckpoint {
                config: CheckpointConfig {
                    num_vms: base_explorer.num_vms,
                    vm_config: base_explorer.vm_config.clone(),
                    scheduling_strategy: base_explorer.scheduling_strategy,
                    mutation: base_explorer.mutation.clone(),
                    num_vcpus: base_explorer.vm_config.num_vcpus,
                    kernel_path: base_explorer.kernel_path.clone(),
                    initrd_path: None,
                    extra_cmdline: None,
                    seed: 42,
                    branch_factor: base_explorer.branch_factor,
                    ticks_per_branch: base_explorer.ticks_per_branch,
                    max_rounds: base_explorer.max_rounds,
                    max_frontier: base_explorer.max_frontier,
                    quantum: base_explorer.quantum,
                    coverage_gpa: base_explorer.coverage_gpa,
                    disk_image_path: None,
                    bootstrap_budget: base_explorer.bootstrap_budget,
                    schedule_diversity: false,
                    schedule_mutation_ratio: 0.0,
                    rare_edge_threshold: None,
                    rare_edge_weight: None,
                    havoc_after_stale: None,
                    havoc_mutations: None,
                    scenario: Some(scenario.clone()),
                    frontier_policy: FrontierPolicy::Campaign,
                    random_faults: false,
                },
                global_coverage: Vec::new(),
                bugs,
                assertion_report: Some(oracle_report),
                rounds_completed: 3,
                total_branches_run: 12,
                total_edges: 48,
                seed: 42,
                round_history: None,
                seen_dedup_keys: None,
                scenario: Some(scenario.clone()),
                scenario_summary: None,
                campaign_journal: None,
                release_eligible: true,
                assertion_checkpoint_selector: None,
            };
            save_checkpoint(seed_dir.join("checkpoint.json"), &checkpoint)
                .expect("save seed checkpoint");

            let corpus_str = corpus_dir.to_string_lossy().into_owned();
            let progress = CampaignProgress {
                seeds: vec![42],
                config: SerializableCampaignConfig::from_explorer_config(&base_explorer),
                output_dir: corpus_str.clone(),
                completed: std::collections::BTreeMap::from([(
                    42,
                    SeedSummary {
                        seed: 42,
                        rounds: 3,
                        total_branches: 12,
                        total_edges: 48,
                        bugs_found: usize::from(with_bug),
                        wall_clock_seconds: 2.0,
                        scenario_summary: None,
                        frontier_policy: FrontierPolicy::Campaign,
                        release_eligible: true,
                        stop: None,
                    },
                )]),
                failed: std::collections::BTreeMap::new(),
            };
            save_campaign_progress(&progress, &corpus_str).expect("save progress");

            let (finalized, failed_count) =
                aggregate_completed_campaign_resume(&corpus_str, &progress, None, true)
                    .expect("completed campaign-resume aggregation succeeds");
            assert_eq!(failed_count, 0);

            let parsed_summary: CampaignSummaryV1 =
                serde_json::from_str(&finalized.summary_json).expect("valid CampaignSummaryV1");
            assert_eq!(parsed_summary.scenario, Some(ScenarioFamily::NetworkRing));
            assert!(!parsed_summary.random_faults);
            assert_eq!(parsed_summary.seeds, vec![42]);
            assert_eq!(parsed_summary.seeds_completed, 1);

            let persisted_summary_text =
                fs::read_to_string(corpus_dir.join("campaign_summary.json"))
                    .expect("campaign_summary.json written");
            let persisted_summary: CampaignSummaryV1 =
                serde_json::from_str(&persisted_summary_text).expect("valid persisted summary");
            assert_eq!(persisted_summary, parsed_summary);

            if with_bug {
                assert_eq!(finalized.outcome, ExplorerOutcome::BugsFound);
                assert_eq!(finalized.outcome.exit_status(), 1);
                assert_eq!(parsed_summary.outcome, RunOutcome::BugsFound);
                assert_eq!(parsed_summary.exit_code, 1);
                assert_eq!(parsed_summary.bugs_found, 1);
            } else {
                assert_eq!(finalized.outcome, ExplorerOutcome::Clean);
                assert_eq!(finalized.outcome.exit_status(), 0);
                assert_eq!(parsed_summary.outcome, RunOutcome::Clean);
                assert_eq!(parsed_summary.exit_code, 0);
                assert_eq!(parsed_summary.bugs_found, 0);
            }
        }
    }

    #[test]
    fn auto_minimize_bugs_skips_zero_fault_and_minimized_to_zero_bugs_without_error() {
        use chaoscontrol_explore::minimizer::MinimizeResult;
        use chaoscontrol_fault::faults::Fault;
        use chaoscontrol_fault::schedule::FaultScheduleBuilder;

        let (identity, _) = test_admitted_assertion(11, false);
        let temp = tempfile::tempdir().expect("tempdir");
        let out_dir = temp.path().to_string_lossy().into_owned();

        // Case 1: original_faults == 0 (deterministic / input-tree bug).
        let zero_fault_bug = test_bug_report(0, identity.clone(), FaultSchedule::new());
        auto_minimize_bugs(
            std::slice::from_ref(&zero_fault_bug),
            &ExplorerConfig::default(),
            &out_dir,
        )
        .expect("0-fault bug must skip cleanly instead of returning Err");
        assert!(
            !temp.path().join("bug_0_min.json").exists(),
            "must not write an empty minimized schedule for a 0-fault bug"
        );

        // Case 2: mixed batch — 0-fault bug + bug minimizing to 0 faults + bug minimizing to 1 fault.
        let one_fault_schedule = FaultScheduleBuilder::new()
            .at_ns(1_000, Fault::ProcessKill { target: 0 })
            .build();
        let two_fault_schedule = FaultScheduleBuilder::new()
            .at_ns(1_000, Fault::ProcessKill { target: 0 })
            .at_ns(2_000, Fault::ProcessRestart { target: 0 })
            .build();
        let minimizes_to_zero_bug =
            test_bug_report(1, identity.clone(), one_fault_schedule.clone());
        let minimizes_to_one_bug = test_bug_report(2, identity, two_fault_schedule);

        let batch = vec![zero_fault_bug, minimizes_to_zero_bug, minimizes_to_one_bug];
        let mut invoked_bug_ids = Vec::new();
        auto_minimize_bugs_with(&batch, &out_dir, |bug| {
            invoked_bug_ids.push(bug.bug_id);
            if bug.bug_id == 1 {
                Ok(MinimizeResult {
                    schedule: FaultSchedule::new(),
                    original_faults: 1,
                    minimized_faults: 0,
                    candidates_tested: 2,
                    assertion_id: bug.assertion_id,
                })
            } else {
                Ok(MinimizeResult {
                    schedule: one_fault_schedule.clone(),
                    original_faults: 2,
                    minimized_faults: 1,
                    candidates_tested: 3,
                    assertion_id: bug.assertion_id,
                })
            }
        })
        .expect("mixed batch must skip 0-fault bugs and persist faultful minimized bug");

        assert_eq!(invoked_bug_ids, vec![1, 2]);
        assert!(!temp.path().join("bug_0_min.json").exists());
        assert!(!temp.path().join("bug_1_min.json").exists());
        assert!(temp.path().join("bug_2_min.json").exists());

        // Case 3: real operational minimization errors still propagate as Err.
        let err = auto_minimize_bugs_with(&batch[2..3], &out_dir, |bug| {
            Err(format!("bug {} minimization failed: synthetic kvm error", bug.bug_id))
        })
        .expect_err("real minimization failures must still return Err");
        assert!(err.contains("synthetic kvm error"), "unexpected error: {err}");
    }
}
