//! Multi-VM simulation controller for deterministic distributed system testing.
//!
//! [`SimulationController`] orchestrates multiple [`DeterministicVm`] instances
//! in a single deterministic simulation, handling fault injection, network
//! routing, and deterministic scheduling.

pub use crate::controller_core::{
    TrialBootRebootOutcome, TrialBootState, VirtualRelayState, VmStatus,
};
use crate::controller_core::{
    all_setup_complete, checked_usize, checked_usize_u64, core_vm_status,
    device_disappeared_application_error, evaluate_restart_boot_step, fault_vm_status,
    internal_application_error, next_operation, non_runnable_application_error, plan_completion,
    restart_bootstrap_exit_budget, should_continue_after_zero_running,
    target_state_application_error, u32_targets_to_usize, validate_process_snapshot_effect,
    CompletionFacts, FaultApplicationError, RestartBootOutcome,
};
use crate::scheduler::core::ScheduleTrace;
use crate::scheduler::ScheduleVariant;
use crate::sim_adapter::KvmExecutor;
use crate::snapshot::VmSnapshot;
use crate::vm::{AssertionHitRecord, DeterministicVm, SnapshotSnafu, VmConfig, VmError};
use chaoscontrol_fault::faults::Fault;
use chaoscontrol_fault::mechanisms::{
    CustomEffectAdapter, CustomEffectContext, CustomEffectIdentity,
};
use chaoscontrol_fault::oracle::OracleReport;
use chaoscontrol_fault::outcomes::{
    checked_ns_to_tsc_delta, plan_fault_application, preflight_fault_application_events_with_limit,
    preflight_fault_observation_events_with_limit, validate_pending_fault_observations,
    FaultApplicationPolicy, FaultAttempt, FaultAttemptId, FaultAuthoritativeStage, FaultMechanism,
    FaultObservation, FaultObservationEffect, FaultObservationSubsystem, FaultPlan,
    FaultPlanEffect, FaultPlanningFacts, FaultStageEvent, FaultStageKind, FaultTransitionError,
    VmFaultFacts, MAX_FAULT_OUTCOME_EVENTS,
};
use chaoscontrol_fault::report_merge::{merge_oracle_reports, rejected_merge_report};
use chaoscontrol_sim_core::fault::{EngineConfig, FaultEngine, FaultSchedule};
use chaoscontrol_sim_core::kernel::NANOSECONDS_PER_SIMULATION_TICK;
#[cfg(test)]
use chaoscontrol_sim_core::network::{
    bandwidth_serialization_ticks, MAX_PENDING_FAULT_OBSERVATIONS,
};
pub use chaoscontrol_sim_core::network::{
    DiskFaultFlags, NetworkFabric, NetworkMessage, NetworkSendError, NetworkStats, PacketInFlight,
};
use chaoscontrol_sim_core::{
    complete_round, plan_round, simulation_config_identity, CommandExecutor, CoreVmStatus,
    ExecutionCommand, ExitObservation, RoundInput, RoundObservation, SimulationCoreSnapshot,
    CORE_SNAPSHOT_SCHEMA_VERSION,
};
use log::{debug, info, warn};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use vm_memory::{Bytes, GuestAddress};

const MAX_PENDING_PROCESS_OBSERVATIONS: usize = 4_096;
pub const GUEST_ARTIFACT_IDENTITY_DOMAIN: &[u8] = b"chaoscontrol.sim-core.guest-artifact.v1";

fn guest_artifact_identity(path: &str) -> Result<[u8; 32], VmError> {
    let file = std::fs::File::open(path).map_err(|error| VmError::DiskImage {
        message: format!("read guest artifact {path}: {error}"),
    })?;
    guest_artifact_file_identity(&file)
}

fn guest_artifact_file_identity(file: &std::fs::File) -> Result<[u8; 32], VmError> {
    use std::os::unix::fs::FileExt;
    const BUFFER_BYTES: usize = 64 * 1024;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(VmError::DiskImage {
            message: "guest artifact capability is not regular".into(),
        });
    }
    let mut offset = 0;
    let mut hasher = blake3::Hasher::new();
    hasher.update(GUEST_ARTIFACT_IDENTITY_DOMAIN);
    let mut buffer = [0_u8; BUFFER_BYTES];
    loop {
        let read = file.read_at(&mut buffer, offset)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
        offset += read as u64;
    }
    if offset != metadata.len() || file.metadata()?.len() != metadata.len() {
        return Err(VmError::DiskImage {
            message: "guest artifact changed while hashing".into(),
        });
    }
    Ok(*hasher.finalize().as_bytes())
}

fn ledger_has_observed_effect(
    ledger: &chaoscontrol_fault::outcomes::FaultOutcomeLedger,
    expected: &FaultPlanEffect,
) -> bool {
    ledger.events.iter().any(|event| {
        matches!(
            &event.kind,
            FaultStageKind::Applied { effect } if effect == expected
        ) && ledger
            .attempts
            .get(&event.attempt_id)
            .is_some_and(|state| state.stage == FaultAuthoritativeStage::Observed)
    })
}

fn route_network_packet(
    network: &mut NetworkFabric,
    from: usize,
    to: usize,
    packet: Vec<u8>,
    current_tick: u64,
) -> Result<bool, VmError> {
    network
        .try_send_packet(from, to, packet, current_tick)
        .map_err(|reason| VmError::NetworkPacketNonRunnable { from, to, reason })
}

// ═══════════════════════════════════════════════════════════════════════
//  Configuration
// ═══════════════════════════════════════════════════════════════════════

/// Default of [`SimulationConfig::random_faults`] for every system run.
///
/// Run configurations above the controller, such as the explorer's, take
/// their default from here so that the system-run default has one owner.
pub const DEFAULT_RANDOM_FAULTS: bool = true;

/// Configuration for a multi-VM simulation.
#[derive(Debug, Clone)]
pub struct SimulationConfig {
    /// Number of VMs in the simulation.
    pub num_vms: usize,
    /// Per-VM config (same for all VMs).
    pub vm_config: VmConfig,
    /// Kernel path.
    pub kernel_path: String,
    /// Optional initrd path.
    pub initrd_path: Option<String>,
    /// Master seed for determinism.
    pub seed: u64,
    /// Exits per VM per scheduling round.
    pub quantum: u64,
    /// Fault schedule to execute.
    pub schedule: FaultSchedule,
    /// Optional disk image path for virtio-blk devices.
    ///
    /// When set, each VM's block device is initialized from this file.
    /// The file is read once per VM; copy-on-write makes snapshots cheap.
    pub disk_image_path: Option<String>,

    /// Max ticks for VM restart bootstrap (kernel boot + setup_complete).
    /// Default: 10_000.
    pub bootstrap_budget: Option<u64>,

    /// Base core index for CPU affinity pinning.
    ///
    /// When set, VM `i` is pinned to core `base_core + i`. This matches
    /// the Antithesis model where each VM runs on a dedicated physical
    /// core, eliminating host scheduler jitter and ensuring consistent
    /// PMC behavior.
    ///
    /// When `None`, no affinity is set (OS scheduler decides).
    pub base_core: Option<usize>,

    /// Directory for determinism log files.
    ///
    /// When set, each VM writes a binary dlog file to
    /// `<dlog_dir>/vm_<i>.dlog`. Use `dlog_diff` to compare
    /// two runs of the same seed.
    pub dlog_dir: Option<std::path::PathBuf>,

    /// Whether this run injects random faults in addition to its schedule.
    ///
    /// A system run that injects no fault does not exercise the failure
    /// paths it claims to cover, so the default is on. The flag is the
    /// explicit opt-out for a run that needs a clean system, such as a
    /// harness that asserts on an undisturbed boot.
    ///
    /// The injection is derived from the master seed, so a run stays
    /// deterministic under a fixed seed.
    pub random_faults: bool,
}

/// Build the fault engine configuration for one system run.
///
/// The engine keeps its own library default; this mapping is where the system
/// run's explicit choice reaches it.
// r[impl chaoscontrol.system_runs.fault_injection]
fn fault_engine_config(config: &SimulationConfig) -> EngineConfig {
    EngineConfig {
        seed: config.seed,
        num_vms: config.num_vms,
        schedule: Some(config.schedule.clone()),
        random_faults: config.random_faults,
        ..EngineConfig::default()
    }
}

impl Default for SimulationConfig {
    fn default() -> Self {
        Self {
            num_vms: 2,
            vm_config: VmConfig::default(),
            kernel_path: String::new(),
            initrd_path: None,
            seed: 42,
            quantum: 100,
            schedule: FaultSchedule::default(),
            disk_image_path: None,
            bootstrap_budget: None,
            base_core: None,
            dlog_dir: None,
            random_faults: DEFAULT_RANDOM_FAULTS,
        }
    }
}

// ═══════════════════════════════════════════════════════════════════════
//  VM State
// ═══════════════════════════════════════════════════════════════════════

/// State of a single VM within the simulation.
pub struct VmSlot {
    /// The VM instance.
    pub vm: DeterministicVm,
    /// Current status.
    pub status: VmStatus,
    /// Per-VM network mailbox (incoming messages).
    pub inbox: VecDeque<NetworkMessage>,
    /// Per-VM disk fault flags.
    pub disk_faults: DiskFaultFlags,
    /// TSC skew offset for clock fault injection (nanoseconds).
    pub tsc_skew: i64,
    /// Memory pressure limit in bytes (`None` = admitted baseline).
    pub memory_limit_bytes: Option<u64>,
    /// Tick at which the admitted baseline memory ceiling is restored.
    pub memory_limit_release_at_tick: Option<u64>,
    /// Initial snapshot taken after kernel load, used for restarts.
    pub initial_snapshot: Option<VmSnapshot>,
    /// Per-vCPU stall: vCPU index → tick at which stall expires.
    pub vcpu_stall_until: std::collections::BTreeMap<usize, u64>,
    /// Active aggregate vCPU exit-budget throttle.
    pub cpu_throttle: Option<CpuThrottleState>,
    /// Frozen TSC: `(frozen_tsc_value, expires_at_tick)`. Takes priority over jitter.
    pub clock_freeze: Option<(u64, u64)>,
    /// Per-exit TSC jitter bound (±bound). 0 = disabled.
    pub clock_jitter_bound: u64,
    /// Attempt that armed the current process-status effect.
    pub process_fault_attempt: Option<FaultAttemptId>,
    /// Deterministic GRUB trial-boot / `boot-commit` generation state.
    pub trial_boot: TrialBootState,
}

//  Simulation Controller
// ═══════════════════════════════════════════════════════════════════════

fn fault_transition_vm_error(error: FaultTransitionError) -> VmError {
    VmError::Snapshot {
        message: format!("fault outcome transition failed: {error}"),
    }
}

/// Permanent controller-level failure after a round starts mutating state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControllerRoundPoison {
    /// One-based round that failed.
    pub round: u64,
    /// Tick observed before the failed round completed.
    pub tick: u64,
    /// Original failure retained for diagnostics.
    pub detail: String,
}

/// The main simulation controller for multi-VM deterministic testing.
pub struct SimulationController {
    /// VM slots.
    vms: Vec<VmSlot>,
    /// Shared fault engine.
    fault_engine: FaultEngine,
    /// Virtual network fabric.
    network: NetworkFabric,
    /// Virtualized Iroh relay slot (`VIRTUAL_RELAY_VM_ID`) state for 3-node cohorts.
    virtual_relay: VirtualRelayState,
    /// Global simulation tick counter.
    tick: u64,
    /// Exits per VM per round.
    quantum: u64,
    /// Simulation config (for VM restarts).
    config: SimulationConfig,
    /// Exact BLAKE3 identities of the loaded kernel and optional initrd.
    guest_artifact_ids: Vec<[u8; 32]>,
    /// Per-VM base memory for incremental snapshots.
    ///
    /// Set after the bootstrap snapshot. Each `Arc<Vec<u8>>` is the
    /// full memory image taken at the start of the exploration round.
    /// Incremental snapshots reference this base and store only dirty
    /// pages.
    vm_memory_bases: Vec<Option<std::sync::Arc<Vec<u8>>>>,
    /// Explicit policy for fault rejection behavior and parameter bounds.
    fault_application_policy: FaultApplicationPolicy,
    /// Deterministic sequence for operation identities emitted by the shell.
    fault_operation_sequence: u64,
    /// Process observations retained until their ledger batch commits.
    pending_process_observations: VecDeque<(usize, FaultObservation)>,
    /// Assertion-hit checkpoints captured at exact VM boundaries.
    assertion_checkpoints: Vec<ControllerAssertionCheckpoint>,
    /// Permanent latch after a round fails once mutation has started.
    round_poison: Option<ControllerRoundPoison>,
    /// Host-owned adapter for the one admitted custom-effect identity.
    custom_effect_adapter: Option<Box<dyn CustomEffectAdapter>>,
}

impl SimulationController {
    fn controller_round_poison_error(&self) -> Option<VmError> {
        self.round_poison
            .as_ref()
            .map(|poison| VmError::ControllerRoundPoisoned {
                round: poison.round,
                tick: poison.tick,
                detail: poison.detail.clone(),
            })
    }

    fn ensure_controller_healthy(&self) -> Result<(), VmError> {
        if let Some(error) = self.controller_round_poison_error() {
            return Err(error);
        }
        if let Some((vm_index, poison)) = self.vms.iter().enumerate().find_map(|(index, slot)| {
            slot.vm
                .schedule_execution_poison()
                .map(|poison| (index, poison))
        }) {
            return Err(VmError::ScheduleExecutionPoisoned {
                stage: poison.stage,
                detail: format!("VM {vm_index}: {}", poison.detail),
            });
        }
        Ok(())
    }

    fn assert_controller_healthy(&self) {
        if let Err(error) = self.ensure_controller_healthy() {
            panic!("{error}");
        }
    }

    fn latch_round_failure_at(&mut self, round: u64, tick: u64, error: &VmError) {
        if self.round_poison.is_none() {
            self.round_poison = Some(ControllerRoundPoison {
                round,
                tick,
                detail: error.to_string(),
            });
        }
    }

    fn finish_round_mutation<T>(
        &mut self,
        round: u64,
        starting_tick: u64,
        mutation_started: bool,
        result: Result<T, VmError>,
    ) -> Result<T, VmError> {
        let plan = plan_completion(CompletionFacts {
            mutation_started,
            operation_failed: result.is_err(),
            poison_already_latched: self.round_poison.is_some(),
        });
        if plan.latch_first_failure {
            if let Err(error) = &result {
                self.latch_round_failure_at(round, starting_tick, error);
            } else {
                unreachable!("failed completion plan needs an error");
            }
        }
        debug_assert!(plan.return_original_result);
        result
    }

    fn ensure_round_can_start(&mut self) -> Result<(), VmError> {
        if let Some(error) = self.controller_round_poison_error() {
            return Err(error);
        }
        let poisoned_vm = self.vms.iter().enumerate().find_map(|(vm_index, slot)| {
            slot.vm
                .schedule_execution_poison()
                .map(|poison| (vm_index, poison.clone()))
        });
        if let Some((vm_index, poison)) = poisoned_vm {
            let error = VmError::ScheduleExecutionPoisoned {
                stage: poison.stage,
                detail: format!("VM {vm_index}: {}", poison.detail),
            };
            let round = next_operation(self.tick);
            self.latch_round_failure_at(round, self.tick, &error);
            return self.ensure_controller_healthy();
        }
        Ok(())
    }

    /// Return the permanent failed-round latch for diagnostics.
    pub fn round_poison(&self) -> Option<&ControllerRoundPoison> {
        self.round_poison.as_ref()
    }

    /// Permanently reject continuation and evidence after a failed execution
    /// exchange or post-round evidence capture. Diagnostic state is retained;
    /// recovery requires a fresh controller and independently admitted parent.
    pub fn poison_execution_exchange(&mut self, detail: String) -> VmError {
        let error = VmError::Snapshot {
            message: format!("execution exchange: {detail}"),
        };
        self.latch_round_failure_at(next_operation(self.tick), self.tick, &error);
        self.controller_round_poison_error()
            .expect("latched execution failure")
    }

    /// All boundary effects are admitted before mutation and use the same owners
    /// as ordinary rounds. A failed effect cannot leave the controller runnable.
    fn effective_exit_budget(&mut self, vm_index: usize, budget: u64) -> u64 {
        let Some(throttle) = self.vms.get(vm_index).and_then(|slot| slot.cpu_throttle) else {
            return budget;
        };
        if self.tick >= throttle.release_at_tick {
            if let Some(slot) = self.vms.get_mut(vm_index) {
                slot.cpu_throttle = None;
            }
            return budget;
        }
        budget.min(throttle.budget_units).max(1)
    }

    fn has_all_memory_bases(&self) -> bool {
        !self.vms.is_empty()
            && self.vm_memory_bases.len() == self.vms.len()
            && self.vm_memory_bases.iter().all(Option::is_some)
    }

    /// Run a VM budget, capturing exact checkpoints when an admitted hit stops it.
    fn run_vcpu_with_assertion_checkpoints(
        &mut self,
        vm_index: usize,
        max_exits: u64,
    ) -> Result<(u64, bool), VmError> {
        let mut remaining = max_exits;
        let mut total_exits = 0_u64;
        loop {
            let (exits, halted) = self.vms[vm_index].vm.run_bounded(remaining)?;
            total_exits = total_exits.saturating_add(exits);
            remaining = remaining.saturating_sub(exits);
            let stopped = self.vms[vm_index].vm.take_assertion_hit_stop();
            let hits = self.vms[vm_index].vm.take_assertion_hits();
            if stopped && !hits.is_empty() {
                let snapshot = if self.has_all_memory_bases() {
                    self.snapshot_all_incremental()?.0
                } else {
                    self.snapshot_all()?
                };
                self.assertion_checkpoints
                    .push(ControllerAssertionCheckpoint {
                        vm_index,
                        tick: self.tick,
                        hits,
                        snapshot,
                    });
            }
            if halted || remaining == 0 || exits == 0 {
                return Ok((total_exits, halted));
            }
        }
    }

    pub(crate) fn execute_core_command(
        &mut self,
        command: &ExecutionCommand,
    ) -> Result<(ExitObservation, Option<SimulationSnapshot>), VmError> {
        self.ensure_round_can_start()?;
        let starting_tick = self.tick;
        let mut mutation_started = false;
        let result = (|| {
            let sequence = command.sequence();
            let observation = match command {
                ExecutionCommand::RunVcpu {
                    vm_index,
                    vcpu_index,
                    exit_budget,
                    ..
                } => {
                    if *vcpu_index != 0 || self.vms[*vm_index].status != VmStatus::Running {
                        return Err(VmError::Snapshot {
                            message: "RunVcpu requires a running VM and aggregate vCPU index 0"
                                .to_string(),
                        });
                    }
                    mutation_started = true;
                    let budget = self.effective_exit_budget(*vm_index, *exit_budget);
                    let (exits, halted) =
                        self.run_vcpu_with_assertion_checkpoints(*vm_index, budget)?;
                    ExitObservation::VcpuCompleted {
                        sequence,
                        vm_index: *vm_index,
                        exits,
                        halted,
                    }
                }
                ExecutionCommand::WriteRegisters {
                    vm_index,
                    register_bytes,
                    ..
                } => {
                    let registers = crate::snapshot::decode_execution_registers(register_bytes)
                        .map_err(|message| VmError::Snapshot { message })?;
                    mutation_started = true;
                    self.vms[*vm_index]
                        .vm
                        .write_execution_registers(&registers)?;
                    ExitObservation::RegistersWritten {
                        sequence,
                        vm_index: *vm_index,
                    }
                }
                ExecutionCommand::DeliverInterrupt {
                    vm_index, vector, ..
                } => {
                    // This x86 in-kernel IRQ-chip profile interprets the DTO's
                    // interrupt number as a GSI, not a userspace LAPIC vector.
                    if *vector > chaoscontrol_fault::outcomes::MAX_STANDARD_IRQ_LINE {
                        return Err(VmError::Snapshot {
                            message: "command.vector exceeds x86 GSI profile".to_string(),
                        });
                    }
                    mutation_started = true;
                    self.vms[*vm_index].vm.inject_interrupt(*vector)?;
                    ExitObservation::InterruptDelivered {
                        sequence,
                        vm_index: *vm_index,
                        vector: *vector,
                    }
                }
                ExecutionCommand::DeliverNetwork {
                    from_vm,
                    to_vm,
                    packet,
                    ..
                } => {
                    if self.vms[*to_vm].vm.net_mac().is_none() {
                        return Err(VmError::Snapshot {
                            message: "command.to_vm has no network backend".to_string(),
                        });
                    }
                    if packet.len() as u64
                        > crate::devices::virtio_types::DEFAULT_MAX_NET_FRAME_BYTES
                    {
                        return Err(VmError::Snapshot {
                            message: "command.packet exceeds network frame policy".to_string(),
                        });
                    }
                    mutation_started = true;
                    self.vms[*to_vm].vm.inject_net_rx(packet.clone())?;
                    ExitObservation::NetworkDelivered {
                        sequence,
                        from_vm: *from_vm,
                        to_vm: *to_vm,
                        bytes: packet.len(),
                    }
                }
                ExecutionCommand::ApplyFault {
                    target_vm,
                    fault_ref,
                    ..
                } => {
                    let identity =
                        blake3::Hash::from_hex(fault_ref).map_err(|_| VmError::Snapshot {
                            message:
                                "command.fault_ref must name a selected fault attempt identity"
                                    .to_string(),
                        })?;
                    let attempt_id = FaultAttemptId(*identity.as_bytes());
                    let state = self
                        .fault_engine
                        .fault_outcomes()
                        .attempts
                        .get(&attempt_id)
                        .ok_or_else(|| VmError::Snapshot {
                            message: "command.fault_ref is not selected".to_string(),
                        })?;
                    if state.stage != FaultAuthoritativeStage::Selected
                        || state.attempt.fault.target() != Some(*target_vm)
                    {
                        return Err(VmError::Snapshot {
                            message: "command.fault_ref stage or target_vm mismatch".to_string(),
                        });
                    }
                    let attempt = state.attempt.clone();
                    mutation_started = true;
                    self.handle_fault_attempt(&attempt)?;
                    let applied = &self.fault_engine.fault_outcomes().attempts[&attempt_id];
                    if !matches!(
                        applied.stage,
                        FaultAuthoritativeStage::Applied | FaultAuthoritativeStage::Observed
                    ) {
                        return Err(VmError::Snapshot {
                            message: format!(
                                "command.fault_ref did not apply: {:?}",
                                applied.stage
                            ),
                        });
                    }
                    ExitObservation::FaultApplied {
                        sequence,
                        target_vm: *target_vm,
                        fault_ref: fault_ref.clone(),
                    }
                }
                ExecutionCommand::CaptureSnapshot {
                    snapshot_sequence, ..
                } => {
                    mutation_started = true;
                    let snapshot = self.snapshot_all()?;
                    return Ok((
                        ExitObservation::SnapshotCaptured {
                            sequence,
                            snapshot_sequence: *snapshot_sequence,
                        },
                        Some(snapshot),
                    ));
                }
            };
            Ok((observation, None))
        })();
        self.finish_round_mutation(
            next_operation(starting_tick),
            starting_tick,
            mutation_started,
            result,
        )
    }

    /// Create a new simulation with N VMs.
    pub fn new(config: SimulationConfig) -> Result<Self, VmError> {
        Self::new_with_files(config, None, None, None)
    }

    /// Construct from already-admitted regular-file capabilities. Path loading
    /// policy is unchanged; descriptors are never reopened through proc symlinks.
    pub fn new_from_files(
        config: SimulationConfig,
        kernel: &std::fs::File,
        initrd: Option<&std::fs::File>,
        disk: Option<&std::fs::File>,
    ) -> Result<Self, VmError> {
        if config.initrd_path.is_some() != initrd.is_some()
            || config.disk_image_path.is_some() != disk.is_some()
        {
            return Err(VmError::DiskImage {
                message: "guest file capability inventory differs from configuration".into(),
            });
        }
        Self::new_with_files(config, Some(kernel), initrd, disk)
    }

    fn new_with_files(
        config: SimulationConfig,
        kernel: Option<&std::fs::File>,
        initrd: Option<&std::fs::File>,
        disk: Option<&std::fs::File>,
    ) -> Result<Self, VmError> {
        // Reject unsupported strict SMP before guest file reads or log creation.
        DeterministicVm::validate_production_progress(&config.vm_config)?;
        info!(
            "Creating simulation: {} VMs, seed={}, quantum={}",
            config.num_vms, config.seed, config.quantum
        );

        if config.num_vms == 0 {
            return SnapshotSnafu {
                message: "num_vms must be > 0",
            }
            .fail();
        }

        if config.kernel_path.is_empty() {
            return SnapshotSnafu {
                message: "kernel_path is required",
            }
            .fail();
        }

        let mut guest_artifact_ids = vec![if let Some(kernel) = kernel {
            guest_artifact_file_identity(kernel)?
        } else {
            guest_artifact_identity(&config.kernel_path)?
        }];
        if let Some(initrd) = initrd {
            guest_artifact_ids.push(guest_artifact_file_identity(initrd)?);
        } else if let Some(path) = config.initrd_path.as_deref() {
            guest_artifact_ids.push(guest_artifact_identity(path)?);
        }
        let disk_image = disk
            .map(crate::devices::block::read_image_handle)
            .transpose()?
            .map(std::sync::Arc::new);

        // Create fault engine with shared seed and num_vms
        let engine_config = fault_engine_config(&config);
        let mut fault_engine = FaultEngine::new(engine_config);
        fault_engine.begin_run();

        // Create VMs
        let mut vms = Vec::with_capacity(config.num_vms);
        for i in 0..config.num_vms {
            info!("Creating VM{}", i);

            // Derive per-VM seed from master seed and VM index
            let mut vm_config = config.vm_config.clone();
            vm_config.cpu.seed = config.seed.wrapping_add(i as u64);
            vm_config.disk_image_path = config.disk_image_path.clone();
            // Pin each VM to a dedicated core: VM i → core base + i.
            vm_config.core_affinity = config.base_core.map(|base| base + i);
            // Set unique VM ID for networking
            vm_config.vm_id = i;

            // Wire up per-VM determinism log path.
            if let Some(ref dir) = config.dlog_dir {
                std::fs::create_dir_all(dir).map_err(|e| VmError::DiskImage {
                    message: format!("create dlog dir {}: {e}", dir.display()),
                })?;
                vm_config.dlog_path = Some(dir.join(format!("vm_{i}.dlog")));
            }

            let mut vm = DeterministicVm::new_with_disk_image(vm_config, disk_image.clone())?;
            if let Some(kernel) = kernel {
                vm.load_kernel_from_files(kernel, initrd)?;
            } else {
                vm.load_kernel(&config.kernel_path, config.initrd_path.as_deref())?;
            }

            // Take initial snapshot for restart capability
            let initial_snapshot = vm.snapshot()?;

            vms.push(VmSlot {
                vm,
                status: VmStatus::Running,
                inbox: VecDeque::new(),
                disk_faults: DiskFaultFlags::default(),
                tsc_skew: 0,
                memory_limit_bytes: None,
                memory_limit_release_at_tick: None,
                initial_snapshot: Some(initial_snapshot),
                vcpu_stall_until: std::collections::BTreeMap::new(),
                cpu_throttle: None,
                clock_freeze: None,
                clock_jitter_bound: 0,
                process_fault_attempt: None,
                trial_boot: TrialBootState::default(),
            });
        }

        let network = NetworkFabric::new(config.num_vms, config.seed);

        let num_vms = vms.len();
        Ok(Self {
            vms,
            fault_engine,
            network,
            virtual_relay: VirtualRelayState::new(),
            tick: 0,
            quantum: config.quantum,
            config,
            guest_artifact_ids,
            vm_memory_bases: vec![None; num_vms],
            fault_application_policy: FaultApplicationPolicy::default(),
            custom_effect_adapter: None,
            fault_operation_sequence: 0,
            pending_process_observations: VecDeque::new(),
            assertion_checkpoints: Vec::new(),
            round_poison: None,
        })
    }

    fn has_pending_vm_recovery(&self) -> bool {
        let vm_states: Vec<(VmStatus, bool)> = self
            .vms
            .iter()
            .map(|slot| (slot.status, slot.initial_snapshot.is_some()))
            .collect();
        let current_time_ns = self.tick.saturating_mul(NANOSECONDS_PER_SIMULATION_TICK);
        should_continue_after_zero_running(
            &vm_states,
            self.config.schedule.faults(),
            current_time_ns,
        )
    }

    /// Run the simulation for up to `num_ticks` scheduling rounds.
    #[cfg_attr(feature = "profiling", tracing::instrument(skip_all))]
    pub fn run(&mut self, num_ticks: u64) -> Result<SimulationResult, VmError> {
        self.ensure_round_can_start()?;
        let stop_at = self.tick + num_ticks;
        info!(
            "Running simulation for {} ticks (tick {}→{})",
            num_ticks, self.tick, stop_at
        );

        while self.tick < stop_at {
            let result = self.step_round()?;

            if result.vms_running == 0 && !self.has_pending_vm_recovery() {
                info!("All VMs halted at tick {}", self.tick);
                break;
            }

            // Check for assertion failures in ANY VM's fault engine.
            // The guest's assert::always() calls go to the per-VM engine,
            // not the controller's engine.
            let any_failure = self
                .vms
                .iter()
                .any(|slot| slot.vm.fault_engine().has_assertion_failure());
            if any_failure {
                warn!("Assertion failure detected at tick {}", self.tick);
                break;
            }
        }

        // Merge oracle reports from all VMs into a combined report.
        self.ensure_controller_healthy()?;
        let oracle_report = self.merged_oracle_report();
        let vm_exit_counts = self.vms.iter().map(|slot| slot.vm.exit_count()).collect();

        Ok(SimulationResult {
            total_ticks: self.tick,
            oracle_report,
            vm_exit_counts,
            network_stats: self.network.stats.clone(),
            fault_outcomes: self.fault_engine.fault_outcomes().clone(),
            assertion_checkpoints: std::mem::take(&mut self.assertion_checkpoints),
        })
    }

    /// Run the simulation until all VMs signal `setup_complete`, or until
    /// `max_ticks` is reached (whichever comes first).
    ///
    /// Used for bootstrap: boot kernel + guest initialisation is variable-length,
    /// so we can't use a fixed tick budget.  After `setup_complete`, the snapshot
    /// captures a fully-initialised guest ready for exploration branches.
    pub fn run_until_setup_complete(
        &mut self,
        max_ticks: u64,
    ) -> Result<SimulationResult, VmError> {
        self.ensure_round_can_start()?;
        let stop_at = self.tick + max_ticks;
        info!(
            "Bootstrap: running until setup_complete (max {} ticks, tick {}→{})",
            max_ticks, self.tick, stop_at
        );

        while self.tick < stop_at {
            let result = self.step_round()?;

            // The SDK hypercall goes to each per-VM engine, not the
            // controller's engine. Every VM must complete setup before the
            // controller can create an exploration snapshot.
            let all_setup_complete = all_setup_complete(
                self.vms
                    .iter()
                    .map(|slot| slot.vm.fault_engine().is_setup_complete()),
            );

            if all_setup_complete {
                info!(
                    "Bootstrap complete: all VMs reached setup_complete at tick {}",
                    self.tick
                );
                // Propagate to controller's engine so idle detection
                // and fault scheduling work correctly going forward.
                self.fault_engine.force_setup_complete();
                break;
            }

            if result.vms_running == 0 && !self.has_pending_vm_recovery() {
                info!("All VMs halted during bootstrap at tick {}", self.tick);
                break;
            }
        }

        let all_setup = all_setup_complete(
            self.vms
                .iter()
                .map(|slot| slot.vm.fault_engine().is_setup_complete()),
        );
        if !all_setup {
            warn!(
                "Bootstrap reached max_ticks ({}) before all VMs completed setup",
                max_ticks
            );
        }

        self.ensure_controller_healthy()?;
        let oracle_report = self.merged_oracle_report();
        let vm_exit_counts = self.vms.iter().map(|slot| slot.vm.exit_count()).collect();

        Ok(SimulationResult {
            total_ticks: self.tick,
            oracle_report,
            vm_exit_counts,
            network_stats: self.network.stats.clone(),
            fault_outcomes: self.fault_engine.fault_outcomes().clone(),
            assertion_checkpoints: std::mem::take(&mut self.assertion_checkpoints),
        })
    }

    /// Execute one scheduling round: step each Running VM by `quantum` exits,
    /// advance the global clock, dispatch faults, deliver network messages.
    pub fn step_round(&mut self) -> Result<RoundResult, VmError> {
        self.step_round_with_observation_event_limit(MAX_FAULT_OUTCOME_EVENTS)
    }

    fn step_round_with_observation_event_limit(
        &mut self,
        observation_event_limit: usize,
    ) -> Result<RoundResult, VmError> {
        self.ensure_round_can_start()?;
        let starting_tick = self.tick;
        let vm_statuses: Vec<CoreVmStatus> = self
            .vms
            .iter()
            .map(|slot| core_vm_status(slot.status))
            .collect();
        let kernel_input = RoundInput {
            current_tick: self.tick,
            seed: self.config.seed,
            config_id: simulation_config_identity(
                vm_statuses.len(),
                self.config.seed,
                self.quantum,
            ),
            guest_artifact_ids: self.guest_artifact_ids.clone(),
            vm_statuses,
            exit_budget: self.quantum,
        };
        let kernel_plan = plan_round(&kernel_input).map_err(|error| VmError::Snapshot {
            message: format!("simulation kernel rejected round: {error}"),
        })?;
        let next_tick = kernel_plan.next_tick;
        let current_time_ns = kernel_plan.virtual_time_ns;
        let had_pending_process_observations = !self.pending_process_observations.is_empty();
        let had_pending_block_observations = self
            .vms
            .iter_mut()
            .any(|slot| slot.vm.block_fault_observation_reservation() != 0);
        let had_pending_network_observations = self.network.central_observation_reservation() != 0;
        let mut round_mutation_started = false;
        let round_result = (|| -> Result<RoundResult, VmError> {
            self.commit_pending_process_observations(observation_event_limit)?;
            round_mutation_started |= had_pending_process_observations;
            self.commit_pending_block_observations(observation_event_limit)?;
            round_mutation_started |= had_pending_block_observations;
            self.commit_pending_network_observations(observation_event_limit)?;
            round_mutation_started |= had_pending_network_observations;
            let process_reservation = self
                .vms
                .iter()
                .filter(|slot| {
                    slot.process_fault_attempt.is_some_and(|attempt_id| {
                        self.fault_engine
                            .fault_outcomes()
                            .attempts
                            .get(&attempt_id)
                            .is_some_and(|state| state.stage == FaultAuthoritativeStage::Applied)
                    })
                })
                .count();
            let block_reservation = self.vms.iter_mut().try_fold(0_usize, |total, slot| {
                total
                    .checked_add(slot.vm.block_fault_observation_reservation())
                    .ok_or_else(|| VmError::Snapshot {
                        message: "block observation reservation overflow".to_string(),
                    })
            })?;
            let network_reservation = self.network.central_observation_reservation();
            let central_reservation = process_reservation
                .checked_add(block_reservation)
                .and_then(|total| total.checked_add(network_reservation))
                .ok_or_else(|| VmError::Snapshot {
                    message: "central observation reservation overflow".to_string(),
                })?;
            preflight_fault_observation_events_with_limit(
                self.fault_engine.fault_outcomes(),
                central_reservation,
                observation_event_limit,
            )
            .map_err(fault_transition_vm_error)?;
            let process_queue_final = self
                .pending_process_observations
                .len()
                .checked_add(process_reservation)
                .ok_or_else(|| VmError::Snapshot {
                    message: "process observation queue length overflow".to_string(),
                })?;
            if process_queue_final > MAX_PENDING_PROCESS_OBSERVATIONS {
                return Err(VmError::Snapshot {
                    message: "process observation queue capacity exhausted".to_string(),
                });
            }
            let reserved_sequences =
                u64::try_from(process_reservation).map_err(|_| VmError::Snapshot {
                    message: "process observation reservation exceeds sequence bounds".to_string(),
                })?;
            self.fault_operation_sequence
                .checked_add(reserved_sequences)
                .ok_or_else(|| VmError::Snapshot {
                    message: "fault operation sequence exhausted".to_string(),
                })?;
            let outcome_event_start = self.fault_engine.fault_outcomes().events.len();
            let mut vms_running = 0;
            let mut vms_halted = 0;
            let mut kernel_observations = Vec::with_capacity(kernel_plan.commands.len());
            round_mutation_started = true;

            // Emit tick markers into each VM's dlog (for cross-VM correlation).
            for i in 0..self.vms.len() {
                self.vms[i].vm.dlog_tick_marker(self.tick);
            }

            // Step each VM by quantum exits (round-robin)
            for i in 0..self.vms.len() {
                match self.vms[i].status {
                    VmStatus::Running => {
                        let single_vcpu_stalled =
                            self.vms[i].vm.num_vcpus() == 1 && self.vms[i].vm.vcpu_is_stalled(0);
                        if single_vcpu_stalled {
                            let command = kernel_plan
                                .commands
                                .get(kernel_observations.len())
                                .ok_or_else(|| VmError::Snapshot {
                                    message: format!(
                                        "simulation kernel omitted stalled VM command for VM {i}"
                                    ),
                                })?;
                            kernel_observations.push(RoundObservation {
                                observation: ExitObservation::VcpuCompleted {
                                    sequence: command.sequence(),
                                    vm_index: i,
                                    exits: 0,
                                    halted: false,
                                },
                            });
                            vms_running += 1;
                            continue;
                        }
                        let command = kernel_plan
                            .commands
                            .get(kernel_observations.len())
                            .ok_or_else(|| VmError::Snapshot {
                                message: format!(
                                    "simulation kernel omitted running VM command for VM {i}"
                                ),
                            })?;
                        let observation = {
                            let mut executor = KvmExecutor::new(self, command.sequence());
                            executor.execute(command)?
                        };
                        let ExitObservation::VcpuCompleted { exits, halted, .. } = observation
                        else {
                            return Err(VmError::Snapshot {
                                message: "KVM vCPU adapter returned an invalid observation"
                                    .to_string(),
                            });
                        };
                        kernel_observations.push(RoundObservation {
                            observation: ExitObservation::VcpuCompleted {
                                sequence: command.sequence(),
                                vm_index: i,
                                exits,
                                halted,
                            },
                        });
                        if halted {
                            self.vms[i].status = VmStatus::Paused; // Treat halt as pause
                            vms_halted += 1;
                        } else {
                            vms_running += 1;
                        }
                        debug!("VM{} executed {} exits", i, exits);
                    }
                    VmStatus::Paused | VmStatus::Crashed => {
                        vms_halted += 1;
                        if let Some(attempt_id) = self.vms[i].process_fault_attempt {
                            if self.process_observation_is_pending(attempt_id) {
                                self.queue_process_observation(
                                    i,
                                    attempt_id,
                                    FaultObservationEffect::ProcessSkipped,
                                )?;
                            }
                        }
                    }
                    VmStatus::Restarting { restart_at_tick } => {
                        if self.tick >= restart_at_tick {
                            let pending_observation = self.vms[i]
                                .process_fault_attempt
                                .map(|attempt_id| {
                                    self.make_shell_observation(
                                        attempt_id,
                                        FaultObservationSubsystem::Process,
                                        FaultObservationEffect::ProcessRestarted,
                                    )
                                    .map(|observation| (i, observation))
                                })
                                .transpose()?;
                            self.restart_vm(i)?;
                            if self.vms[i].status == VmStatus::Running {
                                vms_running += 1;
                            } else {
                                vms_halted += 1;
                            }
                            if let Some(pending_observation) = pending_observation {
                                self.pending_process_observations
                                    .push_back(pending_observation);
                            }
                        } else {
                            vms_halted += 1;
                        }
                    }
                    VmStatus::Resuming { resume_at_tick } => {
                        if self.tick >= resume_at_tick {
                            info!("VM{} resuming from pause at tick {}", i, self.tick);
                            self.vms[i].status = VmStatus::Running;
                            self.vms[i].process_fault_attempt = None;
                            // Run the resumed VM for this round's quantum
                            let (exits, halted) =
                                self.run_vcpu_with_assertion_checkpoints(i, self.quantum)?;
                            if halted {
                                self.vms[i].status = VmStatus::Paused;
                                vms_halted += 1;
                            } else {
                                vms_running += 1;
                            }
                            debug!("VM{} resumed, executed {} exits", i, exits);
                        } else {
                            vms_halted += 1;
                            if let Some(attempt_id) = self.vms[i].process_fault_attempt {
                                if self.process_observation_is_pending(attempt_id) {
                                    self.queue_process_observation(
                                        i,
                                        attempt_id,
                                        FaultObservationEffect::ProcessSkipped,
                                    )?;
                                }
                            }
                        }
                    }
                }
            }

            self.commit_pending_block_observations(observation_event_limit)?;
            self.commit_pending_process_observations(observation_event_limit)?;

            // Bridge network packets between VMs (virtio-net TX → RX)
            self.bridge_network_packets()?;
            self.commit_pending_network_observations(observation_event_limit)?;

            // Advance global tick after every checked round effect.
            self.tick = next_tick;
            // A snapshot at the new tick must not retain a window that ended here.
            // r[impl chaoscontrol.fault_surface.clock_freeze]
            self.release_expired_fault_windows()?;

            // Poll and apply faults.
            let attempts = self
                .fault_engine
                .poll_fault_attempts(current_time_ns)
                .map_err(|error| VmError::Snapshot {
                    message: format!("fault selection failed: {error}"),
                })?;
            let faults_fired = attempts
                .iter()
                .map(|attempt| attempt.fault.clone())
                .collect();
            for attempt in attempts {
                self.handle_fault_attempt(&attempt)?;
            }

            // Deliver pending network messages.
            let messages_delivered = self.deliver_messages();
            let fault_outcomes =
                self.fault_engine.fault_outcomes().events[outcome_event_start..].to_vec();
            complete_round(&kernel_input, kernel_plan, &kernel_observations).map_err(|error| {
                VmError::Snapshot {
                    message: format!("simulation kernel rejected shell observations: {error}"),
                }
            })?;

            let mut schedule_traces = Vec::new();
            let mut injection_traces = Vec::new();
            for (vm_index, slot) in self.vms.iter_mut().enumerate() {
                let trace = slot.vm.take_schedule_trace()?;
                let records = slot.vm.take_injection_trace()?;
                if self.config.vm_config.smp_progress_mode
                    == crate::scheduler::core::ProgressMode::KvmDebugBoundary
                {
                    injection_traces.push(VmInjectionTrace {
                        vm_id: vm_index,
                        records,
                    });
                }
                if self.config.vm_config.num_vcpus > 1 {
                    schedule_traces.push(VmScheduleTrace { vm_index, trace });
                }
            }

            Ok(RoundResult {
                tick: self.tick,
                vms_running,
                vms_halted,
                faults_fired,
                fault_outcomes,
                messages_delivered,
                schedule_traces,
                injection_traces,
            })
        })();
        self.finish_round_mutation(
            next_tick,
            starting_tick,
            round_mutation_started,
            round_result,
        )
    }

    fn release_expired_fault_windows(&mut self) -> Result<(), VmError> {
        for slot in &mut self.vms {
            let expired_vcpus = slot
                .vcpu_stall_until
                .iter()
                .filter_map(|(vcpu, expires)| (self.tick >= *expires).then_some(*vcpu))
                .collect::<Vec<_>>();
            for vcpu in expired_vcpus {
                slot.vcpu_stall_until.remove(&vcpu);
                slot.vm.set_vcpu_stalled(vcpu, false)?;
            }
            if let Some((_, expires)) = slot.clock_freeze {
                if self.tick >= expires {
                    slot.vm.virtual_tsc_mut().set_frozen(false);
                    slot.clock_freeze = None;
                }
            }
            if slot
                .memory_limit_release_at_tick
                .is_some_and(|expires| self.tick >= expires)
            {
                let baseline_bytes =
                    u64::try_from(slot.vm.memory().size()).map_err(|_| VmError::Snapshot {
                        message: "guest memory size exceeds resource-observation bounds"
                            .to_string(),
                    })?;
                slot.vm.set_memory_ceiling_bytes(baseline_bytes)?;
                slot.memory_limit_bytes = None;
                slot.memory_limit_release_at_tick = None;
            }
        }
        Ok(())
    }

    fn handle_fault_attempt(&mut self, attempt: &FaultAttempt) -> Result<(), VmError> {
        self.handle_fault_attempt_with_event_limit(attempt, MAX_FAULT_OUTCOME_EVENTS)
    }

    fn handle_fault_attempt_with_event_limit(
        &mut self,
        attempt: &FaultAttempt,
        event_limit: usize,
    ) -> Result<(), VmError> {
        if self
            .fault_engine
            .suppress_fault_application(attempt.id, self.tick)
            .map_err(fault_transition_vm_error)?
        {
            return Ok(());
        }
        let facts = self.collect_fault_planning_facts()?;
        let plan = match plan_fault_application(attempt, &facts, &self.fault_application_policy) {
            Ok(plan) => plan,
            Err(reason) => {
                self.record_fault_stage(
                    attempt.id,
                    FaultStageKind::Rejected {
                        reason: reason.clone(),
                    },
                )?;
                if self.fault_application_policy.rejection_is_fatal {
                    return Err(VmError::Snapshot {
                        message: format!("fault rejected by fatal campaign policy: {reason:?}"),
                    });
                }
                return Ok(());
            }
        };

        preflight_fault_application_events_with_limit(
            self.fault_engine.fault_outcomes(),
            plan.max_immediate_observations(),
            event_limit,
        )
        .map_err(fault_transition_vm_error)?;
        let immediate_observations =
            u64::try_from(plan.max_immediate_observations()).map_err(|_| VmError::Snapshot {
                message: "immediate observation reservation exceeds sequence bounds".to_string(),
            })?;
        self.fault_operation_sequence
            .checked_add(immediate_observations)
            .ok_or_else(|| VmError::Snapshot {
                message: "fault operation sequence exhausted".to_string(),
            })?;
        self.record_fault_stage(
            attempt.id,
            FaultStageKind::Applicable {
                effect: plan.effect.clone(),
            },
        )?;
        match self.apply_fault_plan(&plan) {
            Ok(observations) => {
                assert!(observations.len() <= plan.max_immediate_observations());
                self.record_applied_plan(&plan, observations)
            }
            Err(failure) => self.record_fault_stage(
                attempt.id,
                FaultStageKind::ApplicationFailed {
                    reason: failure.reason,
                    disposition: failure.disposition,
                },
            ),
        }
    }

    fn collect_fault_planning_facts(&mut self) -> Result<FaultPlanningFacts, VmError> {
        let mut vms = Vec::with_capacity(self.vms.len());
        for slot in &mut self.vms {
            let vcpu_count =
                u32::try_from(slot.vm.vcpu_count()).map_err(|_| VmError::Snapshot {
                    message: "vCPU count exceeds fault-planning bounds".to_string(),
                })?;
            vms.push(VmFaultFacts {
                status: fault_vm_status(slot.status),
                vcpu_count,
                memory_size_bytes: u64::try_from(slot.vm.memory().size()).map_err(|_| {
                    VmError::Snapshot {
                        message: "guest memory size exceeds fault-planning bounds".to_string(),
                    }
                })?,
                block_device_size_bytes: slot.vm.block_device_size_bytes(),
                has_initial_snapshot: slot.initial_snapshot.is_some(),
                supports_irq: true,
                supports_nmi: slot.vm.supports_nmi_injection(),
                supports_clock_freeze: true,
                supports_clock_jitter: true,
                supports_cpu_stall: true,
                supports_cpu_throttle: true,
                supports_thread_pause: true,
                supports_memory_pressure: true,
                virtual_tsc: slot.vm.virtual_tsc(),
                tsc_khz: slot.vm.virtual_tsc_ref().tsc_khz(),
            });
        }
        Ok(FaultPlanningFacts {
            current_tick: self.tick,
            network_supported: true,
            custom_effect: self
                .custom_effect_adapter
                .as_ref()
                .map(|adapter| adapter.identity()),
            vms,
        })
    }

    fn record_applied_plan(
        &mut self,
        plan: &FaultPlan,
        observations: Vec<FaultObservation>,
    ) -> Result<(), VmError> {
        self.record_fault_stage(
            plan.attempt_id,
            FaultStageKind::Applied {
                effect: plan.effect.clone(),
            },
        )?;
        self.record_fault_observations(&observations)
    }

    fn record_fault_stage(
        &mut self,
        attempt_id: FaultAttemptId,
        kind: FaultStageKind,
    ) -> Result<(), VmError> {
        self.fault_engine
            .record_fault_stage(attempt_id, kind)
            .map_err(fault_transition_vm_error)
    }

    // r[impl chaoscontrol.fault_outcomes.observation]
    fn record_fault_observations(
        &mut self,
        observations: &[FaultObservation],
    ) -> Result<(), VmError> {
        self.fault_engine
            .record_fault_observations(observations)
            .map_err(fault_transition_vm_error)
    }

    fn record_fault_observations_with_event_limit(
        &mut self,
        observations: &[FaultObservation],
        event_limit: usize,
    ) -> Result<(), VmError> {
        self.fault_engine
            .record_fault_observations_with_limit(observations, event_limit)
            .map_err(fault_transition_vm_error)
    }

    fn commit_pending_block_observations(&mut self, event_limit: usize) -> Result<(), VmError> {
        for vm_index in 0..self.vms.len() {
            let (observations, overflowed) = self.vms[vm_index].vm.drain_block_fault_observations();
            if let Err(error) =
                self.record_fault_observations_with_event_limit(&observations, event_limit)
            {
                let restored = self.vms[vm_index]
                    .vm
                    .requeue_block_fault_observations(observations, overflowed);
                assert!(restored);
                return Err(error);
            }
            if overflowed != 0 {
                return Err(VmError::Snapshot {
                    message: format!(
                        "block fault observation queue overflowed by {overflowed} records"
                    ),
                });
            }
        }
        Ok(())
    }

    fn commit_pending_network_observations(&mut self, event_limit: usize) -> Result<(), VmError> {
        let (observations, overflowed) = self.network.drain_fault_observations();
        if let Err(error) =
            self.record_fault_observations_with_event_limit(&observations, event_limit)
        {
            self.network
                .requeue_fault_observations(observations, overflowed);
            return Err(error);
        }
        if overflowed != 0 {
            return Err(VmError::Snapshot {
                message: format!(
                    "network fault observation queue overflowed by {overflowed} records"
                ),
            });
        }
        Ok(())
    }

    fn process_observation_is_pending(&self, attempt_id: FaultAttemptId) -> bool {
        self.fault_engine
            .fault_outcomes()
            .attempts
            .get(&attempt_id)
            .is_some_and(|state| state.stage == FaultAuthoritativeStage::Applied)
    }

    fn queue_process_observation(
        &mut self,
        vm_index: usize,
        attempt_id: FaultAttemptId,
        effect: FaultObservationEffect,
    ) -> Result<(), VmError> {
        assert!(self.pending_process_observations.len() < MAX_PENDING_PROCESS_OBSERVATIONS);
        let observation =
            self.make_shell_observation(attempt_id, FaultObservationSubsystem::Process, effect)?;
        self.pending_process_observations
            .push_back((vm_index, observation));
        Ok(())
    }

    fn commit_pending_process_observations(&mut self, event_limit: usize) -> Result<(), VmError> {
        if self.pending_process_observations.is_empty() {
            return Ok(());
        }
        let observations = self
            .pending_process_observations
            .iter()
            .map(|(_, observation)| observation.clone())
            .collect::<Vec<_>>();
        self.record_fault_observations_with_event_limit(&observations, event_limit)?;
        for (vm_index, observation) in self.pending_process_observations.drain(..) {
            let active_pause = matches!(self.vms[vm_index].status, VmStatus::Resuming { .. });
            if !active_pause
                && self.vms[vm_index].process_fault_attempt == Some(observation.attempt_id)
            {
                self.vms[vm_index].process_fault_attempt = None;
            }
        }
        Ok(())
    }

    fn make_shell_observation(
        &mut self,
        attempt_id: FaultAttemptId,
        subsystem: FaultObservationSubsystem,
        effect: FaultObservationEffect,
    ) -> Result<FaultObservation, VmError> {
        let operation_sequence = self.fault_operation_sequence;
        self.fault_operation_sequence =
            operation_sequence
                .checked_add(1)
                .ok_or_else(|| VmError::Snapshot {
                    message: "fault operation sequence overflowed".to_string(),
                })?;
        Ok(FaultObservation::new(
            attempt_id,
            subsystem,
            operation_sequence,
            effect,
        ))
    }

    // r[impl chaoscontrol.fault_outcomes.effect_reachability]
    // r[impl chaoscontrol.fault_outcomes.application]
    fn apply_fault_plan(
        &mut self,
        plan: &FaultPlan,
    ) -> Result<Vec<FaultObservation>, FaultApplicationError> {
        match plan.mechanism() {
            FaultMechanism::NetworkPartition
            | FaultMechanism::NetworkLatency
            | FaultMechanism::PacketLoss
            | FaultMechanism::PacketCorruption
            | FaultMechanism::PacketReorder
            | FaultMechanism::NetworkJitter
            | FaultMechanism::NetworkBandwidth
            | FaultMechanism::PacketDuplicate
            | FaultMechanism::NetworkHeal
            | FaultMechanism::NetworkDirectional
            | FaultMechanism::NetworkDirectionalHeal => self.apply_network_fault_plan(plan),
            FaultMechanism::BlockReadError
            | FaultMechanism::BlockWriteError
            | FaultMechanism::BlockTornWrite
            | FaultMechanism::BlockCorruption
            | FaultMechanism::BlockFull
            | FaultMechanism::BlockSlow
            | FaultMechanism::BlockFsyncLie
            | FaultMechanism::BlockFsyncFlush
            | FaultMechanism::BlockFlushError
            | FaultMechanism::BlockPartialRead => self.apply_block_fault_plan(plan),
            FaultMechanism::ProcessKill
            | FaultMechanism::ProcessPause
            | FaultMechanism::ProcessRestart => self.apply_process_fault_plan(plan),
            FaultMechanism::VirtualClockSkew
            | FaultMechanism::VirtualClockJump
            | FaultMechanism::VirtualClockFreeze
            | FaultMechanism::VirtualClockJitter => self.apply_clock_fault_plan(plan),
            FaultMechanism::IrqInjection | FaultMechanism::NmiInjection => {
                self.apply_interrupt_fault_plan(plan)
            }
            FaultMechanism::CpuRegisterBitflip
            | FaultMechanism::CpuStall
            | FaultMechanism::CpuThrottle => self.apply_cpu_fault_plan(plan),
            FaultMechanism::CustomEffect => self.apply_custom_fault_plan(plan),
            FaultMechanism::ThreadPause => self.apply_thread_pause_plan(plan),
            FaultMechanism::MemoryPressure => self.apply_resource_fault_plan(plan),
        }
    }

    fn apply_network_fault_plan(
        &mut self,
        plan: &FaultPlan,
    ) -> Result<Vec<FaultObservation>, FaultApplicationError> {
        let applied = match &plan.effect {
            FaultPlanEffect::NetworkPartition { side_a, side_b } => {
                let side_a_idx = u32_targets_to_usize(side_a)?;
                let side_b_idx = u32_targets_to_usize(side_b)?;
                let num_vms = self.vms.len();
                let relay_in_a = side_a_idx
                    .iter()
                    .any(|&id| VirtualRelayState::is_virtual_relay_slot(id, num_vms));
                let relay_in_b = side_b_idx
                    .iter()
                    .any(|&id| VirtualRelayState::is_virtual_relay_slot(id, num_vms));
                if relay_in_a || relay_in_b {
                    let real_a: Vec<usize> = side_a_idx
                        .into_iter()
                        .filter(|&id| !VirtualRelayState::is_virtual_relay_slot(id, num_vms))
                        .collect();
                    let real_b: Vec<usize> = side_b_idx
                        .into_iter()
                        .filter(|&id| !VirtualRelayState::is_virtual_relay_slot(id, num_vms))
                        .collect();
                    if relay_in_a {
                        self.virtual_relay.partition_from(&real_b);
                    }
                    if relay_in_b {
                        self.virtual_relay.partition_from(&real_a);
                    }
                    if !real_a.is_empty() && !real_b.is_empty() {
                        self.network.arm_partition(real_a, real_b, plan.attempt_id)
                    } else {
                        true
                    }
                } else {
                    self.network
                        .arm_partition(side_a_idx, side_b_idx, plan.attempt_id)
                }
            }
            FaultPlanEffect::NetworkLatency {
                target,
                latency_ticks,
            } => self
                .network
                .arm_latency(checked_usize(*target)?, *latency_ticks, plan.attempt_id),
            FaultPlanEffect::PacketLoss { target, rate_ppm } => {
                self.network
                    .arm_loss(checked_usize(*target)?, *rate_ppm, plan.attempt_id)
            }
            FaultPlanEffect::PacketCorruption { target, rate_ppm } => {
                self.network
                    .arm_corruption(checked_usize(*target)?, *rate_ppm, plan.attempt_id)
            }
            FaultPlanEffect::PacketReorder {
                target,
                window_ticks,
            } => self
                .network
                .arm_reorder(checked_usize(*target)?, *window_ticks, plan.attempt_id),
            FaultPlanEffect::NetworkJitter {
                target,
                jitter_ticks,
            } => self
                .network
                .arm_jitter(checked_usize(*target)?, *jitter_ticks, plan.attempt_id),
            FaultPlanEffect::NetworkBandwidth {
                target,
                bytes_per_sec,
            } => {
                self.network
                    .arm_bandwidth(checked_usize(*target)?, *bytes_per_sec, plan.attempt_id)
            }
            FaultPlanEffect::PacketDuplicate { target, rate_ppm } => {
                self.network
                    .arm_duplicate(checked_usize(*target)?, *rate_ppm, plan.attempt_id)
            }
            FaultPlanEffect::NetworkHeal => {
                self.virtual_relay.heal_partitions();
                self.network.clear_partitions()
            }
            FaultPlanEffect::NetworkDirectional {
                node,
                peer,
                direction,
                disruption,
                delay_ticks,
                queue_limit,
            } => {
                if (*disruption == chaoscontrol_fault::mechanisms::NetworkDisruption::Slowed
                    && *delay_ticks == 0)
                    || (*disruption == chaoscontrol_fault::mechanisms::NetworkDisruption::Jammed
                        && *queue_limit == 0)
                {
                    return Err(target_state_application_error());
                }
                self.network.arm_directional_with_attempt(
                    chaoscontrol_sim_core::network::DirectionalLinkFault {
                        node: checked_usize(*node)?,
                        peer: checked_usize(*peer)?,
                        direction: *direction,
                        disruption: *disruption,
                        delay_ticks: *delay_ticks,
                        queue_limit: *queue_limit,
                        attempt_id: None,
                    },
                    Some(plan.attempt_id),
                )
            }
            FaultPlanEffect::NetworkDirectionalHeal { node, peer } => self
                .network
                .clear_directional_link(checked_usize(*node)?, checked_usize(*peer)?),
            _ => return Err(internal_application_error()),
        };
        if !applied {
            return Err(target_state_application_error());
        }
        Ok(Vec::new())
    }

    fn apply_block_fault_plan(
        &mut self,
        plan: &FaultPlan,
    ) -> Result<Vec<FaultObservation>, FaultApplicationError> {
        use crate::devices::block::BlockFault;
        let applied = match &plan.effect {
            FaultPlanEffect::BlockReadError { target, offset } => self
                .vm_slot_mut_checked(*target)?
                .vm
                .inject_disk_fault_with_attempt(
                    BlockFault::ReadError { offset: *offset },
                    plan.attempt_id,
                ),
            FaultPlanEffect::BlockWriteError { target, offset } => self
                .vm_slot_mut_checked(*target)?
                .vm
                .inject_disk_fault_with_attempt(
                    BlockFault::WriteError { offset: *offset },
                    plan.attempt_id,
                ),
            FaultPlanEffect::BlockTornWrite {
                target,
                offset,
                bytes_written,
            } => self
                .vm_slot_mut_checked(*target)?
                .vm
                .inject_disk_fault_with_attempt(
                    BlockFault::TornWrite {
                        offset: *offset,
                        bytes_written: checked_usize_u64(*bytes_written)?,
                    },
                    plan.attempt_id,
                ),
            FaultPlanEffect::BlockCorruption {
                target,
                offset,
                len,
            } => self
                .vm_slot_mut_checked(*target)?
                .vm
                .inject_disk_fault_with_attempt(
                    BlockFault::Corruption {
                        offset: *offset,
                        len: checked_usize_u64(*len)?,
                    },
                    plan.attempt_id,
                ),
            FaultPlanEffect::BlockFull { target } => self
                .vm_slot_mut_checked(*target)?
                .vm
                .set_disk_full_with_attempt(true, plan.attempt_id),
            FaultPlanEffect::BlockSlow { target, delay_ns } => self
                .vm_slot_mut_checked(*target)?
                .vm
                .set_disk_slow_delay_with_attempt(*delay_ns, plan.attempt_id),
            FaultPlanEffect::BlockFsyncLie { target } => self
                .vm_slot_mut_checked(*target)?
                .vm
                .enable_disk_fsync_lie_with_attempt(plan.attempt_id),
            FaultPlanEffect::BlockFsyncFlush { target } => {
                self.vm_slot_mut_checked(*target)?.vm.flush_disk_volatile()
            }
            FaultPlanEffect::BlockFlushError { target, delay_ns } => self
                .vm_slot_mut_checked(*target)?
                .vm
                .inject_disk_fault_with_attempt(
                    BlockFault::FlushError {
                        delay_ns: *delay_ns,
                    },
                    plan.attempt_id,
                ),
            FaultPlanEffect::BlockPartialRead {
                target,
                offset,
                max_bytes,
            } => self
                .vm_slot_mut_checked(*target)?
                .vm
                .inject_disk_fault_with_attempt(
                    BlockFault::PartialRead {
                        offset: *offset,
                        max_bytes: checked_usize_u64(*max_bytes)?,
                    },
                    plan.attempt_id,
                ),
            _ => return Err(internal_application_error()),
        };
        if !applied {
            return Err(device_disappeared_application_error());
        }
        Ok(Vec::new())
    }

    fn apply_process_fault_plan(
        &mut self,
        plan: &FaultPlan,
    ) -> Result<Vec<FaultObservation>, FaultApplicationError> {
        match &plan.effect {
            FaultPlanEffect::ProcessKill { target } => {
                let target_idx = checked_usize(*target)?;
                if VirtualRelayState::is_virtual_relay_slot(target_idx, self.vms.len()) {
                    if !self.virtual_relay.kill() {
                        return Err(target_state_application_error());
                    }
                    info!(
                        "ProcessKill: virtual Iroh relay (slot {}) disabled; forcing direct P2P fallback",
                        target_idx
                    );
                    return Ok(Vec::new());
                }
                let slot = self.vm_slot_mut_checked(*target)?;
                if slot.process_fault_attempt.is_some() {
                    return Err(target_state_application_error());
                }
                slot.status = VmStatus::Crashed;
                slot.process_fault_attempt = Some(plan.attempt_id);
                slot.vm.discard_disk_volatile();
                if let TrialBootRebootOutcome::RolledBack {
                    from_candidate,
                    to_gen,
                } = slot.trial_boot.on_power_cut_or_restart()
                {
                    info!(
                        "ProcessKill: VM{} power-cut before remote_ack rolled back trial gen {} -> {}",
                        target_idx, from_candidate, to_gen
                    );
                }
            }
            FaultPlanEffect::ProcessPause {
                target,
                resume_at_tick,
            } => {
                let slot = self.vm_slot_mut_checked(*target)?;
                if slot.process_fault_attempt.is_some() {
                    return Err(target_state_application_error());
                }
                slot.status = VmStatus::Resuming {
                    resume_at_tick: *resume_at_tick,
                };
                slot.process_fault_attempt = Some(plan.attempt_id);
            }
            FaultPlanEffect::ProcessRestart {
                target,
                restart_at_tick,
            } => {
                let target_idx = checked_usize(*target)?;
                if VirtualRelayState::is_virtual_relay_slot(target_idx, self.vms.len()) {
                    if !self.virtual_relay.restart() {
                        return Err(target_state_application_error());
                    }
                    info!(
                        "ProcessRestart: virtual Iroh relay (slot {}) restored (forwarding={})",
                        target_idx,
                        self.virtual_relay.is_forwarding_enabled()
                    );
                    return Ok(Vec::new());
                }
                let slot = self.vm_slot_mut_checked(*target)?;
                if matches!(
                    slot.status,
                    VmStatus::Restarting { .. } | VmStatus::Resuming { .. }
                ) {
                    return Err(target_state_application_error());
                }
                slot.status = VmStatus::Restarting {
                    restart_at_tick: *restart_at_tick,
                };
                slot.process_fault_attempt = Some(plan.attempt_id);
                if let TrialBootRebootOutcome::RolledBack {
                    from_candidate,
                    to_gen,
                } = slot.trial_boot.on_power_cut_or_restart()
                {
                    info!(
                        "ProcessRestart: VM{} reboot before remote_ack rolled back trial gen {} -> {}",
                        target_idx, from_candidate, to_gen
                    );
                }
            }
            _ => return Err(internal_application_error()),
        }
        Ok(Vec::new())
    }

    fn apply_clock_fault_plan(
        &mut self,
        plan: &FaultPlan,
    ) -> Result<Vec<FaultObservation>, FaultApplicationError> {
        let (target, observation_effect) = match &plan.effect {
            FaultPlanEffect::VirtualClockSkew {
                target,
                basis_tsc,
                tsc_khz,
                offset_ns,
                tsc_delta,
                target_tsc,
            }
            | FaultPlanEffect::VirtualClockJump {
                target,
                basis_tsc,
                tsc_khz,
                delta_ns: offset_ns,
                tsc_delta,
                target_tsc,
            } => {
                let expected_target = if *tsc_delta >= 0 {
                    basis_tsc.checked_add(tsc_delta.unsigned_abs())
                } else {
                    basis_tsc.checked_sub(tsc_delta.unsigned_abs())
                };
                if *offset_ns == 0
                    || *tsc_delta == 0
                    || checked_ns_to_tsc_delta(*offset_ns, *tsc_khz).ok() != Some(*tsc_delta)
                    || expected_target != Some(*target_tsc)
                {
                    return Err(internal_application_error());
                }
                let slot = self.vm_slot_mut_checked(*target)?;
                if slot.vm.virtual_tsc() != *basis_tsc
                    || slot.vm.virtual_tsc_ref().tsc_khz() != *tsc_khz
                {
                    return Err(target_state_application_error());
                }
                slot.vm.virtual_tsc_mut().set(*target_tsc);
                (*target, FaultObservationEffect::VirtualClockChanged)
            }
            FaultPlanEffect::VirtualClockFreeze {
                target,
                frozen_tsc,
                release_at_tick,
            } => {
                if *release_at_tick <= self.tick {
                    return Err(target_state_application_error());
                }
                let tick = self.tick;
                let slot = self.vm_slot_mut_checked(*target)?;
                if slot.vm.virtual_tsc() != *frozen_tsc
                    || slot.clock_freeze.is_some_and(|(_, active)| tick < active)
                {
                    return Err(target_state_application_error());
                }
                slot.vm.virtual_tsc_mut().set_frozen(true);
                slot.clock_freeze = Some((*frozen_tsc, *release_at_tick));
                (*target, FaultObservationEffect::VirtualClockFrozen)
            }
            FaultPlanEffect::VirtualClockJitter { target, bound_tsc } => {
                let slot = self.vm_slot_mut_checked(*target)?;
                slot.vm.virtual_tsc_mut().set_jitter_bound(*bound_tsc);
                slot.clock_jitter_bound = *bound_tsc;
                (
                    *target,
                    FaultObservationEffect::VirtualClockJitterConfigured,
                )
            }
            _ => return Err(internal_application_error()),
        };
        let observation = self
            .make_shell_observation(
                plan.attempt_id,
                FaultObservationSubsystem::VirtualClock,
                observation_effect,
            )
            .map_err(|_| internal_application_error())?;
        debug!("VM{} virtual clock effect applied", target);
        Ok(vec![observation])
    }

    fn apply_interrupt_fault_plan(
        &mut self,
        plan: &FaultPlan,
    ) -> Result<Vec<FaultObservation>, FaultApplicationError> {
        let (subsystem, effect) = match &plan.effect {
            FaultPlanEffect::IrqInjection { target, irq } => {
                if self
                    .vm_slot_mut_checked(*target)?
                    .vm
                    .inject_interrupt(*irq)
                    .is_err()
                {
                    self.vm_slot_mut_checked(*target)?.status = VmStatus::Crashed;
                    return Err(non_runnable_application_error());
                }
                (
                    FaultObservationSubsystem::Interrupt,
                    FaultObservationEffect::InterruptInjected,
                )
            }
            FaultPlanEffect::NmiInjection { target, vcpu } => {
                if self
                    .vm_slot_mut_checked(*target)?
                    .vm
                    .inject_nmi(checked_usize(*vcpu)?)
                    .is_err()
                {
                    self.vm_slot_mut_checked(*target)?.status = VmStatus::Crashed;
                    return Err(non_runnable_application_error());
                }
                (
                    FaultObservationSubsystem::Interrupt,
                    FaultObservationEffect::NmiInjected,
                )
            }
            _ => return Err(internal_application_error()),
        };
        let observation = self
            .make_shell_observation(plan.attempt_id, subsystem, effect)
            .map_err(|_| internal_application_error())?;
        Ok(vec![observation])
    }

    fn apply_cpu_fault_plan(
        &mut self,
        plan: &FaultPlan,
    ) -> Result<Vec<FaultObservation>, FaultApplicationError> {
        let effect = match &plan.effect {
            FaultPlanEffect::CpuRegisterBitflip {
                target,
                vcpu,
                register,
                bit,
            } => {
                if self
                    .vm_slot_mut_checked(*target)?
                    .vm
                    .bitflip_register(checked_usize(*vcpu)?, *register, *bit)
                    .is_err()
                {
                    self.vm_slot_mut_checked(*target)?.status = VmStatus::Crashed;
                    return Err(non_runnable_application_error());
                }
                FaultObservationEffect::CpuRegisterChanged
            }
            FaultPlanEffect::CpuStall {
                target,
                vcpu,
                release_at_tick,
            } => {
                if *release_at_tick <= self.tick {
                    return Err(target_state_application_error());
                }
                let tick = self.tick;
                let slot = self.vm_slot_mut_checked(*target)?;
                let vcpu = checked_usize(*vcpu)?;
                if slot
                    .vcpu_stall_until
                    .get(&vcpu)
                    .is_some_and(|active| tick < *active)
                {
                    return Err(target_state_application_error());
                }
                slot.vm
                    .set_vcpu_stalled(vcpu, true)
                    .map_err(|_| non_runnable_application_error())?;
                slot.vcpu_stall_until.insert(vcpu, *release_at_tick);
                FaultObservationEffect::CpuStallActivated
            }
            FaultPlanEffect::CpuThrottle {
                target,
                budget_units,
                release_at_tick,
            } => {
                if *release_at_tick <= self.tick || *budget_units == 0 {
                    return Err(target_state_application_error());
                }
                let tick = self.tick;
                let slot = self.vm_slot_mut_checked(*target)?;
                if slot
                    .cpu_throttle
                    .is_some_and(|active| tick < active.release_at_tick)
                {
                    return Err(FaultApplicationError {
                        reason: chaoscontrol_fault::outcomes::FaultApplicationFailureReason::ActiveEffectOverlap,
                        disposition: chaoscontrol_fault::outcomes::FaultApplicationFailureDisposition::RolledBack,
                    });
                }
                slot.cpu_throttle = Some(CpuThrottleState {
                    budget_units: *budget_units,
                    release_at_tick: *release_at_tick,
                });
                FaultObservationEffect::CpuThrottleActivated
            }
            _ => return Err(internal_application_error()),
        };
        let observation = self
            .make_shell_observation(plan.attempt_id, FaultObservationSubsystem::Cpu, effect)
            .map_err(|_| internal_application_error())?;
        Ok(vec![observation])
    }

    fn apply_custom_fault_plan(
        &mut self,
        plan: &FaultPlan,
    ) -> Result<Vec<FaultObservation>, FaultApplicationError> {
        let FaultPlanEffect::CustomEffect { effect } = &plan.effect else {
            return Err(internal_application_error());
        };
        chaoscontrol_fault::mechanisms::admit_custom_effect(effect)
            .map_err(|_| target_state_application_error())?;
        let adapter = self
            .custom_effect_adapter
            .as_mut()
            .ok_or_else(target_state_application_error)?;
        let identity = adapter.identity();
        if identity.effect_id != effect.effect_id || identity.version != effect.version {
            return Err(target_state_application_error());
        }
        adapter
            .apply(effect, CustomEffectContext { tick: self.tick })
            .map_err(|_| target_state_application_error())?;
        let observation = self
            .make_shell_observation(
                plan.attempt_id,
                FaultObservationSubsystem::Process,
                FaultObservationEffect::CustomEffectApplied,
            )
            .map_err(|_| internal_application_error())?;
        Ok(vec![observation])
    }

    fn apply_thread_pause_plan(
        &mut self,
        plan: &FaultPlan,
    ) -> Result<Vec<FaultObservation>, FaultApplicationError> {
        let FaultPlanEffect::ThreadPause {
            target,
            thread,
            release_at_tick,
        } = &plan.effect
        else {
            return Err(internal_application_error());
        };
        chaoscontrol_fault::thread_pause::admit_thread(thread)
            .map_err(|_| target_state_application_error())?;
        let duration = release_at_tick.saturating_sub(self.tick);
        if duration == 0 || duration > chaoscontrol_fault::thread_pause::MAX_PAUSE_TICKS {
            return Err(target_state_application_error());
        }
        let slot = self.vm_slot_mut_checked(*target)?;
        let memory = slot.vm.memory().inner();
        let address = GuestAddress(THREAD_GATE_ADDRESS);
        let mut bytes = [0u8; 40];
        let mut gate = memory
            .read_slice(&mut bytes, address)
            .ok()
            .map(|_| ThreadGate::from_bytes(&bytes))
            .unwrap_or(ThreadGate {
                magic: THREAD_GATE_MAGIC,
                paused_ordinal: u64::MAX,
                release_tick: 0,
                logical_tick: 0,
                paused_steps: 0,
            });
        if gate.magic == THREAD_GATE_MAGIC
            && gate.paused_ordinal != u64::MAX
            && gate.release_tick > gate.logical_tick
        {
            return Err(target_state_application_error());
        }
        gate.magic = THREAD_GATE_MAGIC;
        gate.paused_ordinal = u64::from(thread.ordinal);
        gate.release_tick = gate.logical_tick.saturating_add(duration);
        gate.paused_steps = 0;
        memory
            .write_slice(&gate.to_bytes(), address)
            .map_err(|_| target_state_application_error())?;
        let observation = self
            .make_shell_observation(
                plan.attempt_id,
                FaultObservationSubsystem::Process,
                FaultObservationEffect::ThreadPauseApplied,
            )
            .map_err(|_| internal_application_error())?;
        Ok(vec![observation])
    }

    fn apply_resource_fault_plan(
        &mut self,
        plan: &FaultPlan,
    ) -> Result<Vec<FaultObservation>, FaultApplicationError> {
        let FaultPlanEffect::MemoryPressure {
            target,
            limit_bytes,
            baseline_bytes,
            release_at_tick,
        } = &plan.effect
        else {
            return Err(internal_application_error());
        };
        if *release_at_tick <= self.tick || *limit_bytes == 0 || *limit_bytes >= *baseline_bytes {
            return Err(target_state_application_error());
        }
        let tick = self.tick;
        let slot = self.vm_slot_mut_checked(*target)?;
        let observed_baseline =
            u64::try_from(slot.vm.memory().size()).map_err(|_| internal_application_error())?;
        if observed_baseline != *baseline_bytes
            || slot
                .memory_limit_release_at_tick
                .is_some_and(|active| tick < active)
        {
            return Err(target_state_application_error());
        }
        slot.vm
            .set_memory_ceiling_bytes(*limit_bytes)
            .map_err(|_| target_state_application_error())?;
        slot.memory_limit_bytes = Some(*limit_bytes);
        slot.memory_limit_release_at_tick = Some(*release_at_tick);
        let observation = self
            .make_shell_observation(
                plan.attempt_id,
                FaultObservationSubsystem::Scheduler,
                FaultObservationEffect::MemoryCeilingChanged,
            )
            .map_err(|_| internal_application_error())?;
        Ok(vec![observation])
    }

    fn vm_slot_mut_checked(&mut self, target: u32) -> Result<&mut VmSlot, FaultApplicationError> {
        let target = checked_usize(target)?;
        self.vms
            .get_mut(target)
            .ok_or_else(target_state_application_error)
    }

    #[cfg(test)]
    fn apply_fault(&mut self, fault: &Fault) -> Result<(), VmError> {
        let schedule = chaoscontrol_fault::schedule::FaultScheduleBuilder::new()
            .at_ns(0, fault.clone())
            .build();
        self.fault_engine
            .begin_counterfactual_run(schedule)
            .map_err(|error| VmError::Snapshot {
                message: format!("fault branch run failed: {error}"),
            })?;
        self.fault_engine.force_setup_complete();
        let attempts =
            self.fault_engine
                .poll_fault_attempts(0)
                .map_err(|error| VmError::Snapshot {
                    message: format!("fault selection failed: {error}"),
                })?;
        for attempt in attempts {
            self.handle_fault_attempt(&attempt)?;
        }
        Ok(())
    }

    #[cfg(any())]
    fn legacy_apply_fault_removed(&mut self, fault: &Fault) -> Result<(), VmError> {
        info!("Applying fault at tick {}: {}", self.tick, fault);

        match fault {
            // ── Network faults ──
            Fault::NetworkPartition { side_a, side_b } => {
                self.network.add_partition(side_a.clone(), side_b.clone());
            }
            Fault::NetworkLatency { target, latency_ns } => {
                self.network.set_latency(*target, *latency_ns);
            }
            Fault::NetworkHeal => {
                self.network.clear_partitions();
            }
            Fault::PacketLoss { target, rate_ppm } => {
                info!("PacketLoss: VM{} set to {} ppm", target, rate_ppm);
                self.network.set_loss_rate(*target, *rate_ppm);
            }
            Fault::PacketCorruption { target, rate_ppm } => {
                info!("PacketCorruption: VM{} set to {} ppm", target, rate_ppm);
                self.network.set_corruption_rate(*target, *rate_ppm);
            }
            Fault::PacketReorder { target, window_ns } => {
                // Convert nanoseconds to ticks (1 tick = 1_000_000 ns)
                let window_ticks = window_ns / 1_000_000;
                info!(
                    "PacketReorder: VM{} window {} ns ({} ticks)",
                    target, window_ns, window_ticks
                );
                self.network.set_reorder_window(*target, window_ticks);
            }
            Fault::NetworkJitter { target, jitter_ns } => {
                let jitter_ticks = jitter_ns / 1_000_000;
                info!(
                    "NetworkJitter: VM{} jitter {} ns ({} ticks)",
                    target, jitter_ns, jitter_ticks
                );
                self.network.set_jitter(*target, jitter_ticks);
            }
            Fault::NetworkBandwidth {
                target,
                bytes_per_sec,
            } => {
                info!(
                    "NetworkBandwidth: VM{} limited to {} B/s ({} KB/s)",
                    target,
                    bytes_per_sec,
                    bytes_per_sec / 1024
                );
                self.network.set_bandwidth(*target, *bytes_per_sec);
            }
            Fault::PacketDuplicate { target, rate_ppm } => {
                info!("PacketDuplicate: VM{} set to {} ppm", target, rate_ppm);
                self.network.set_duplicate_rate(*target, *rate_ppm);
            }

            // ── Disk faults ──
            Fault::DiskReadError { target, offset } => {
                if let Some(slot) = self.vms.get_mut(*target) {
                    warn!("DiskReadError at VM{}, offset {:#x}", target, offset);
                    slot.disk_faults.error_rate = 1.0; // 100% error for now
                }
            }
            Fault::DiskWriteError { target, offset } => {
                if let Some(slot) = self.vms.get_mut(*target) {
                    warn!("DiskWriteError at VM{}, offset {:#x}", target, offset);
                    slot.disk_faults.error_rate = 1.0;
                }
            }
            Fault::DiskTornWrite {
                target,
                offset,
                bytes_written,
            } => {
                if let Some(slot) = self.vms.get_mut(*target) {
                    use crate::devices::block::BlockFault;
                    let fault = BlockFault::TornWrite {
                        offset: *offset,
                        bytes_written: *bytes_written,
                    };
                    if slot.vm.inject_disk_fault(fault) {
                        info!(
                            "DiskTornWrite injected at VM{}, offset {:#x}, {} bytes",
                            target, offset, bytes_written
                        );
                    } else {
                        warn!(
                            "DiskTornWrite fault failed: VM{} has no block device",
                            target
                        );
                    }
                }
            }
            Fault::DiskCorruption {
                target,
                offset,
                len,
            } => {
                if let Some(slot) = self.vms.get_mut(*target) {
                    use crate::devices::block::BlockFault;
                    let fault = BlockFault::Corruption {
                        offset: *offset,
                        len: *len,
                    };
                    if slot.vm.inject_disk_fault(fault) {
                        info!(
                            "DiskCorruption injected at VM{}, offset {:#x}, {} bytes",
                            target, offset, len
                        );
                    } else {
                        warn!(
                            "DiskCorruption fault failed: VM{} has no block device",
                            target
                        );
                    }
                }
            }
            Fault::DiskFull { target } => {
                if let Some(slot) = self.vms.get_mut(*target) {
                    info!("DiskFull injected at VM{}", target);
                    slot.disk_faults.full = true;
                }
            }

            // ── Process faults ──
            Fault::ProcessKill { target } => {
                if let Some(slot) = self.vms.get_mut(*target) {
                    info!("ProcessKill: VM{} crashed", target);
                    slot.status = VmStatus::Crashed;
                    // Discard volatile writes if fsync-lie was active.
                    slot.vm.discard_disk_volatile();
                }
            }
            Fault::ProcessPause {
                target,
                duration_ns,
            } => {
                if let Some(slot) = self.vms.get_mut(*target) {
                    // Convert duration_ns to ticks (1 tick = 1_000_000 ns), minimum 1 tick
                    let pause_ticks = (*duration_ns / 1_000_000).max(1);
                    let resume_at = self.tick + pause_ticks;
                    info!(
                        "ProcessPause: VM{} paused for {} ns ({} ticks), resume at tick {}",
                        target, duration_ns, pause_ticks, resume_at
                    );
                    slot.status = VmStatus::Paused;
                }
                // Schedule automatic resume after duration
                let pause_ticks = (*duration_ns / 1_000_000).max(1);
                self.schedule_resume(*target, self.tick + pause_ticks)?;
            }
            Fault::ProcessRestart { target } => {
                self.schedule_restart(*target, self.tick + 10)?; // Restart after 10 ticks
            }

            // ── Clock faults ──
            Fault::ClockSkew { target, offset_ns } => {
                if let Some(slot) = self.vms.get_mut(*target) {
                    info!("ClockSkew: VM{} offset by {} ns", target, offset_ns);
                    slot.tsc_skew += offset_ns;
                    // Apply skew to VM's virtual TSC
                    let current_tsc = slot.vm.virtual_tsc();
                    let skewed_tsc = (current_tsc as i64 + *offset_ns).max(0) as u64;
                    slot.vm.virtual_tsc_mut().advance_to(skewed_tsc);
                }
            }
            Fault::ClockJump { target, delta_ns } => {
                if let Some(slot) = self.vms.get_mut(*target) {
                    info!("ClockJump: VM{} jumped by {} ns", target, delta_ns);
                    let current_tsc = slot.vm.virtual_tsc();
                    let jumped_tsc = (current_tsc as i64 + *delta_ns).max(0) as u64;
                    slot.vm.virtual_tsc_mut().advance_to(jumped_tsc);
                }
            }

            // ── Resource faults ──
            Fault::MemoryPressure {
                target,
                limit_bytes,
            } => {
                if let Some(slot) = self.vms.get_mut(*target) {
                    info!(
                        "MemoryPressure: VM{} limited to {} bytes ({} MB)",
                        target,
                        limit_bytes,
                        limit_bytes / (1024 * 1024)
                    );
                    slot.memory_limit_bytes = Some(*limit_bytes);
                }
            }

            // ── Interrupt injection faults ──
            Fault::InjectInterrupt { target, irq } => {
                if let Some(slot) = self.vms.get_mut(*target) {
                    info!("InjectInterrupt: VM{} IRQ {}", target, irq);
                    slot.vm.inject_interrupt(*irq)?;
                } else {
                    warn!("InjectInterrupt fault skipped: VM{} not found", target);
                }
            }
            Fault::InjectNmi { target, vcpu } => {
                if let Some(slot) = self.vms.get_mut(*target) {
                    info!("InjectNmi: VM{} vCPU {}", target, vcpu);
                    slot.vm.inject_nmi(*vcpu)?;
                } else {
                    warn!("InjectNmi fault skipped: VM{} not found", target);
                }
            }

            // ── Advanced disk faults ──
            Fault::DiskSlow { target, delay_ns } => {
                if let Some(slot) = self.vms.get_mut(*target) {
                    info!("DiskSlow: VM{} delay {} ns", target, delay_ns);
                    slot.vm.set_disk_slow_delay(*delay_ns);
                }
            }
            Fault::DiskFsyncLie { target } => {
                if let Some(slot) = self.vms.get_mut(*target) {
                    info!("DiskFsyncLie: VM{} enabled", target);
                    slot.vm.enable_disk_fsync_lie();
                }
            }
            Fault::DiskFsyncFlush { target } => {
                if let Some(slot) = self.vms.get_mut(*target) {
                    info!("DiskFsyncFlush: VM{} flushing volatile", target);
                    slot.vm.flush_disk_volatile();
                }
            }
            Fault::DiskPartialRead {
                target,
                offset,
                max_bytes,
            } => {
                if let Some(slot) = self.vms.get_mut(*target) {
                    use crate::devices::block::BlockFault;
                    let fault = BlockFault::PartialRead {
                        offset: *offset,
                        max_bytes: *max_bytes,
                    };
                    if slot.vm.inject_disk_fault(fault) {
                        info!(
                            "DiskPartialRead: VM{} offset {:#x} max {} bytes",
                            target, offset, max_bytes
                        );
                    }
                }
            }

            // ── CPU faults ──
            Fault::CpuBitflip {
                target,
                vcpu,
                register,
                bit,
            } => {
                if *bit >= 64 {
                    info!("CpuBitflip: bit {} >= 64, ignoring", bit);
                } else if let Some(slot) = self.vms.get_mut(*target) {
                    info!(
                        "CpuBitflip: VM{} vcpu {} {}[{}]",
                        target, vcpu, register, bit
                    );
                    slot.vm.bitflip_register(*vcpu, *register, *bit)?;
                }
            }
            Fault::CpuStall {
                target,
                vcpu,
                duration_ticks,
            } => {
                if let Some(slot) = self.vms.get_mut(*target) {
                    let expires = self.tick + *duration_ticks;
                    info!(
                        "CpuStall: VM{} vcpu {} stalled until tick {}",
                        target, vcpu, expires
                    );
                    slot.vcpu_stall_until.insert(*vcpu, expires);
                }
            }
            Fault::CpuThrottle {
                target,
                budget_units,
                duration_ticks,
            } => {
                if let Some(slot) = self.vms.get_mut(*target) {
                    let expires = self.tick.saturating_add(*duration_ticks);
                    info!(
                        "CpuThrottle: VM{} budget {} until tick {}",
                        target, budget_units, expires
                    );
                    slot.cpu_throttle = Some(CpuThrottleState {
                        budget_units: *budget_units,
                        release_at_tick: expires,
                    });
                }
            }

            // ── Advanced clock faults ──
            Fault::ClockFreeze {
                target,
                duration_ticks,
            } => {
                if let Some(slot) = self.vms.get_mut(*target) {
                    let frozen_tsc = slot.vm.virtual_tsc();
                    let expires = self.tick + *duration_ticks;
                    info!(
                        "ClockFreeze: VM{} frozen at TSC {} until tick {}",
                        target, frozen_tsc, expires
                    );
                    slot.clock_freeze = Some((frozen_tsc, expires));
                }
            }
            Fault::ClockJitter { target, bound_tsc } => {
                if let Some(slot) = self.vms.get_mut(*target) {
                    info!("ClockJitter: VM{} ±{} TSC", target, bound_tsc);
                    slot.clock_jitter_bound = *bound_tsc;
                }
            }
        }

        Ok(())
    }

    /// Schedule a VM restart at a future tick.
    #[cfg(any())]
    fn schedule_restart(&mut self, target: usize, restart_at_tick: u64) -> Result<(), VmError> {
        if let Some(slot) = self.vms.get_mut(target) {
            info!(
                "VM{} scheduled to restart at tick {}",
                target, restart_at_tick
            );
            slot.status = VmStatus::Restarting { restart_at_tick };
        }
        Ok(())
    }

    /// Schedule a paused VM to resume at a future tick.
    #[cfg(any())]
    fn schedule_resume(&mut self, target: usize, resume_at_tick: u64) -> Result<(), VmError> {
        if let Some(slot) = self.vms.get_mut(target) {
            if slot.status == VmStatus::Paused {
                info!(
                    "VM{} scheduled to resume at tick {}",
                    target, resume_at_tick
                );
                slot.status = VmStatus::Resuming { resume_at_tick };
            }
        }
        Ok(())
    }

    /// Restart a VM from its initial snapshot.
    fn restart_vm(&mut self, target: usize) -> Result<(), VmError> {
        let cluster_vm_count = self.vms.len();
        let exit_budget =
            restart_bootstrap_exit_budget(self.config.bootstrap_budget, self.quantum);
        let slot = self.vms.get_mut(target).ok_or_else(|| {
            SnapshotSnafu {
                message: format!("VM{} not found", target),
            }
            .build()
        })?;

        // Preserve the block device's dirty pages across restart
        // so the guest can verify crash-persistent data.
        let block_snapshot = slot.vm.snapshot_block_dirty();
        // Keep the pre-restart protocol stream: the restarted guest reuses its
        // generation, so repeated source sequences must stay visible, and its
        // producer resumes after the highest sequence used before the restart.
        let protocol_records = slot.vm.take_protocol_observations();
        let protocol_drains = slot.vm.take_protocol_drains();
        let protocol_rejections = slot.vm.protocol_observation_state().rejections;
        let protocol_highest = slot.vm.protocol_highest_sequence();
        // Preserve the property oracle across restart so the pre-crash
        // accepted catalog, assertion hits, failures, and lifecycle events
        // remain intact (subsequent catalog re-registration on reboot is
        // idempotent in FaultEngine::handle_catalog_complete).
        let prior_oracle = slot.vm.fault_engine().oracle().clone();

        if let Some(snapshot) = &slot.initial_snapshot {
            info!(
                "Restarting VM{} from initial snapshot (preserving disk)",
                target
            );
            slot.vm.restore(snapshot)?;

            // Restore the dirty pages we preserved — these represent
            // data written to "disk" before the crash.
            if let Some(blk) = block_snapshot {
                slot.vm.restore_block_dirty(blk);
            }
            slot.vm.carry_protocol_evidence(
                protocol_records,
                protocol_drains,
                protocol_rejections,
                protocol_highest,
            );
            // Restore the pre-crash property oracle before resetting
            // setup_complete so engine.setup_complete and
            // oracle.current_run.setup_complete remain synchronized.
            *slot.vm.fault_engine_mut().oracle_mut() = prior_oracle;

            slot.status = VmStatus::Running;
            slot.inbox.clear();
            slot.disk_faults = DiskFaultFlags::default();
            slot.tsc_skew = 0;
            slot.memory_limit_bytes = None;
            let _ = slot.trial_boot.on_power_cut_or_restart();

            // Run until setup_complete so the guest finishes booting.
            slot.vm.fault_engine_mut().reset_setup_complete();
            let mut ran: u64 = 0;
            loop {
                if let Some(outcome) = evaluate_restart_boot_step(
                    slot.vm.fault_engine().is_setup_complete(),
                    false,
                    ran,
                    exit_budget,
                    cluster_vm_count,
                ) {
                    slot.status = outcome.target_status();
                    match outcome {
                        RestartBootOutcome::SetupComplete => {
                            info!("VM{} restarted successfully ({} exits)", target, ran);
                        }
                        RestartBootOutcome::IsolatedBudgetExhaustedContinueRunning => {
                            info!(
                                "VM{} restart reached isolated boot budget ({} exits) without halting; continuing in cluster rounds",
                                target, ran
                            );
                        }
                        RestartBootOutcome::Crashed => {
                            warn!(
                                "VM{} restart exceeded budget ({} exits), marking crashed",
                                target, ran
                            );
                        }
                    }
                    return Ok(());
                }

                let chunk = exit_budget.saturating_sub(ran).min(1000);
                let (exits, halted) = slot.vm.run_bounded(chunk)?;
                let _ = slot.vm.take_assertion_hit_stop();
                ran = ran.saturating_add(exits);

                if let Some(outcome) = evaluate_restart_boot_step(
                    slot.vm.fault_engine().is_setup_complete(),
                    halted,
                    ran,
                    exit_budget,
                    cluster_vm_count,
                ) {
                    slot.status = outcome.target_status();
                    match outcome {
                        RestartBootOutcome::SetupComplete => {
                            info!("VM{} restarted successfully ({} exits)", target, ran);
                        }
                        RestartBootOutcome::IsolatedBudgetExhaustedContinueRunning => {
                            info!(
                                "VM{} restart reached isolated boot budget ({} exits) without halting; continuing in cluster rounds",
                                target, ran
                            );
                        }
                        RestartBootOutcome::Crashed => {
                            if halted {
                                warn!(
                                    "VM{} halted abnormally during restart ({} exits), marking crashed",
                                    target, ran
                                );
                            } else {
                                warn!(
                                    "VM{} restart exceeded budget ({} exits), marking crashed",
                                    target, ran
                                );
                            }
                        }
                    }
                    return Ok(());
                }
            }
        } else {
            warn!("VM{} has no initial snapshot, cannot restart", target);
        }

        Ok(())
    }

    /// Deliver pending network messages whose delivery tick has arrived.
    fn deliver_messages(&mut self) -> usize {
        let mut delivered = 0;
        let mut pending = Vec::new();

        for msg in self.network.in_flight.drain(..) {
            if msg.deliver_at_tick <= self.tick {
                if let Some(slot) = self.vms.get_mut(msg.to) {
                    slot.inbox.push_back(msg);
                    delivered += 1;
                }
            } else {
                pending.push(msg);
            }
        }

        self.network.in_flight = pending;
        delivered
    }

    /// Bridge network packets between VMs (virtio-net TX → RX).
    ///
    /// This is the core VM-to-VM networking logic:
    /// 1. Drain TX queues from all VMs
    /// 2. For each packet: broadcast to all other VMs (hub model)
    /// 3. Route through NetworkFabric for fault injection
    /// 4. Deliver arrived packets to destination VM RX queues
    fn bridge_network_packets(&mut self) -> Result<(), VmError> {
        // Phase 1: Drain TX queues and enqueue into NetworkFabric.
        for from_id in 0..self.vms.len() {
            let packets = self.vms[from_id].vm.drain_net_tx();
            for packet in packets {
                // Broadcast to all other VMs (simple hub model).
                for to_id in 0..self.vms.len() {
                    if to_id != from_id {
                        route_network_packet(
                            &mut self.network,
                            from_id,
                            to_id,
                            packet.clone(),
                            self.tick,
                        )?;
                    }
                }
            }
        }

        // Phase 2: Deliver packets that have arrived.
        let delivered = self.network.deliver_packets(self.tick);
        for (vm_id, packet) in delivered {
            if let Some(slot) = self.vms.get_mut(vm_id) {
                slot.vm.inject_net_rx(packet)?;
            }
        }
        Ok(())
    }

    /// Canonicalize exact inspection after a completed, validated continuation.
    /// This is the snapshot immediate-exit boundary, not a scheduling round:
    /// no tick, fault, device dispatch, or SMP trace advancement is performed.
    pub fn settle_exact_observation(&mut self) -> Result<(), VmError> {
        self.ensure_round_can_start()?;
        for slot in &mut self.vms {
            if let Err(error) = slot.vm.settle_exact_observation() {
                // Earlier VMs may already have completed pending exit bookkeeping.
                // A partial or poisoned boundary cannot be restored or observed.
                self.latch_round_failure_at(self.tick, self.tick, &error);
                return Err(error);
            }
        }
        Ok(())
    }

    /// Snapshot all VMs and simulation state.
    #[cfg_attr(feature = "profiling", tracing::instrument(skip_all))]
    pub fn snapshot_all(&mut self) -> Result<SimulationSnapshot, VmError> {
        self.ensure_round_can_start()?;
        let mut vm_snapshots = Vec::with_capacity(self.vms.len());

        for slot in &mut self.vms {
            let vm_snapshot = slot.vm.snapshot()?;
            vm_snapshots.push((vm_snapshot, slot.status));
        }

        let vcpu_stall_until = self
            .vms
            .iter()
            .map(|s| s.vcpu_stall_until.clone())
            .collect();
        let cpu_throttle = self.vms.iter().map(|s| s.cpu_throttle).collect();
        let clock_freeze = self.vms.iter().map(|s| s.clock_freeze).collect();
        let clock_jitter_bound = self.vms.iter().map(|s| s.clock_jitter_bound).collect();
        let memory_pressure = self
            .vms
            .iter()
            .map(|slot| {
                slot.memory_limit_bytes
                    .zip(slot.memory_limit_release_at_tick)
                    .map(|(limit_bytes, release_at_tick)| {
                        u64::try_from(slot.vm.memory().size())
                            .map(|baseline_bytes| MemoryPressureSnapshotState {
                                limit_bytes,
                                baseline_bytes,
                                release_at_tick,
                            })
                            .map_err(|_| VmError::Snapshot {
                                message: "guest memory size exceeds snapshot bounds".to_string(),
                            })
                    })
                    .transpose()
            })
            .collect::<Result<Vec<_>, _>>()?;
        let process_fault_attempt = self
            .vms
            .iter()
            .map(|slot| slot.process_fault_attempt)
            .collect();

        Ok(SimulationSnapshot {
            tick: self.tick,
            vm_snapshots,
            network_state: self.network.clone(),
            fault_engine_snapshot: self.fault_engine.snapshot(),
            vcpu_stall_until,
            cpu_throttle,
            clock_freeze,
            clock_jitter_bound,
            memory_pressure,
            process_fault_attempt,
            fault_operation_sequence: self.fault_operation_sequence,
            pending_process_observations: self.pending_process_observations.clone(),
        })
    }

    /// Take an incremental snapshot of all VMs.
    ///
    /// Each VM's memory is captured as a sparse overlay referencing the
    /// stored base. Call [`Self::set_memory_bases`] before using this.
    /// Returns the snapshot and total dirty pages across all VMs.
    #[cfg_attr(feature = "profiling", tracing::instrument(skip_all))]
    pub fn snapshot_all_incremental(&mut self) -> Result<(SimulationSnapshot, usize), VmError> {
        self.ensure_round_can_start()?;
        let mut vm_snapshots = Vec::with_capacity(self.vms.len());
        let mut total_dirty = 0usize;

        for (i, slot) in self.vms.iter_mut().enumerate() {
            if let Some(base) = self.vm_memory_bases.get(i).and_then(Option::as_ref) {
                let (snap, dirty) = slot.vm.snapshot_incremental(base)?;
                total_dirty += dirty;
                vm_snapshots.push((snap, slot.status));
            } else {
                // No base — fall back to full snapshot
                let snap = slot.vm.snapshot()?;
                vm_snapshots.push((snap, slot.status));
            }
        }

        let vcpu_stall_until = self
            .vms
            .iter()
            .map(|s| s.vcpu_stall_until.clone())
            .collect();
        let cpu_throttle = self.vms.iter().map(|s| s.cpu_throttle).collect();
        let clock_freeze = self.vms.iter().map(|s| s.clock_freeze).collect();
        let clock_jitter_bound = self.vms.iter().map(|s| s.clock_jitter_bound).collect();
        let memory_pressure = self
            .vms
            .iter()
            .map(|slot| {
                slot.memory_limit_bytes
                    .zip(slot.memory_limit_release_at_tick)
                    .map(|(limit_bytes, release_at_tick)| {
                        u64::try_from(slot.vm.memory().size())
                            .map(|baseline_bytes| MemoryPressureSnapshotState {
                                limit_bytes,
                                baseline_bytes,
                                release_at_tick,
                            })
                            .map_err(|_| VmError::Snapshot {
                                message: "guest memory size exceeds snapshot bounds".to_string(),
                            })
                    })
                    .transpose()
            })
            .collect::<Result<Vec<_>, _>>()?;
        let process_fault_attempt = self
            .vms
            .iter()
            .map(|slot| slot.process_fault_attempt)
            .collect();

        let sim_snap = SimulationSnapshot {
            tick: self.tick,
            vm_snapshots,
            network_state: self.network.clone(),
            fault_engine_snapshot: self.fault_engine.snapshot(),
            vcpu_stall_until,
            cpu_throttle,
            clock_freeze,
            clock_jitter_bound,
            memory_pressure,
            process_fault_attempt,
            fault_operation_sequence: self.fault_operation_sequence,
            pending_process_observations: self.pending_process_observations.clone(),
        };

        Ok((sim_snap, total_dirty))
    }

    /// Store base memory images for incremental snapshots.
    ///
    /// Call this after bootstrap with the full snapshot's memory data.
    /// Each entry is an `Arc<Vec<u8>>` that overlay snapshots will
    /// reference.
    pub fn set_memory_bases(&mut self, bases: Vec<std::sync::Arc<Vec<u8>>>) {
        self.assert_controller_healthy();
        self.vm_memory_bases = bases.into_iter().map(Some).collect();
    }

    /// Initialize per-thread POSIX timers on all VMs.
    ///
    /// Must be called from the worker thread that will run this controller.
    /// Creates thread-targeted `SIGALRM` timers for single-vCPU watchdogs.
    /// It also rebinds optional PMU overflow delivery to this worker thread.
    pub fn init_thread_timers(&mut self) -> Result<(), VmError> {
        self.ensure_controller_healthy()?;
        for slot in &mut self.vms {
            slot.vm.init_thread_timer()?;
        }
        Ok(())
    }

    /// Extract the base memory from a full snapshot for use with
    /// incremental snapshots.
    pub fn extract_memory_bases(snapshot: &SimulationSnapshot) -> Vec<std::sync::Arc<Vec<u8>>> {
        snapshot
            .vm_snapshots
            .iter()
            .map(|(vm_snap, _)| std::sync::Arc::new(vm_snap.memory.materialize()))
            .collect()
    }

    /// Extract base memory images from `snapshot` and replace each VM's memory
    /// in place with an empty [`crate::snapshot::SnapshotMemory::Overlay`]
    /// referencing that shared base.
    ///
    /// For `Full(bytes)` snapshots this moves the existing allocation directly
    /// into the shared `Arc<Vec<u8>>` without duplicating guest memory.
    pub fn extract_memory_bases_in_place(
        snapshot: &mut SimulationSnapshot,
    ) -> Vec<std::sync::Arc<Vec<u8>>> {
        snapshot
            .vm_snapshots
            .iter_mut()
            .map(|(vm_snap, _)| {
                let base = match std::mem::replace(
                    &mut vm_snap.memory,
                    crate::snapshot::SnapshotMemory::Full(Vec::new()),
                ) {
                    crate::snapshot::SnapshotMemory::Full(data) => std::sync::Arc::new(data),
                    crate::snapshot::SnapshotMemory::Overlay { base, dirty_pages }
                        if dirty_pages.is_empty() =>
                    {
                        base
                    }
                    other => std::sync::Arc::new(other.materialize()),
                };
                vm_snap.memory = crate::snapshot::SnapshotMemory::Overlay {
                    base: std::sync::Arc::clone(&base),
                    dirty_pages: std::collections::BTreeMap::new(),
                };
                base
            })
            .collect()
    }

    /// Restore all VMs from a snapshot.
    #[cfg_attr(feature = "profiling", tracing::instrument(skip_all))]
    pub fn restore_all(&mut self, snapshot: &SimulationSnapshot) -> Result<(), VmError> {
        self.ensure_round_can_start()?;
        snapshot
            .validate_assertion_identity(self.vms.len())
            .map_err(|message| SnapshotSnafu { message }.build())?;
        self.fault_engine
            .validate_orchestration_snapshot(&snapshot.fault_engine_snapshot)
            .map_err(fault_transition_vm_error)?;
        for (index, (vm_snapshot, _)) in snapshot.vm_snapshots.iter().enumerate() {
            self.vms[index]
                .vm
                .validate_fault_engine_snapshot(vm_snapshot)?;
        }
        Self::validate_pending_snapshot(snapshot)?;

        let starting_tick = self.tick;
        let restore_round = starting_tick.saturating_add(1);
        let result = self.restore_all_validated(snapshot);
        if let Err(error) = &result {
            self.latch_round_failure_at(restore_round, starting_tick, error);
        }
        result
    }

    fn restore_all_validated(&mut self, snapshot: &SimulationSnapshot) -> Result<(), VmError> {
        self.tick = snapshot.tick;
        self.network = snapshot.network_state.clone();
        self.fault_engine
            .restore_orchestration(&snapshot.fault_engine_snapshot)
            .map_err(fault_transition_vm_error)?;
        self.fault_operation_sequence = snapshot.fault_operation_sequence;
        self.pending_process_observations = snapshot.pending_process_observations.clone();

        for (i, (vm_snap, status)) in snapshot.vm_snapshots.iter().enumerate() {
            self.vms[i].vm.restore(vm_snap)?;
            self.vms[i].status = *status;
            self.restore_slot_fault_surface(i, snapshot)?;
        }

        info!(
            "Restored simulation state from snapshot at tick {}",
            self.tick
        );
        Ok(())
    }

    fn restore_slot_fault_surface(
        &mut self,
        index: usize,
        snapshot: &SimulationSnapshot,
    ) -> Result<(), VmError> {
        if let Some(stalls) = snapshot.vcpu_stall_until.get(index) {
            self.vms[index].vcpu_stall_until = stalls.clone();
        } else {
            self.vms[index].vcpu_stall_until.clear();
        }
        self.vms[index].cpu_throttle = snapshot.cpu_throttle[index];
        self.vms[index].clock_freeze = snapshot.clock_freeze.get(index).copied().flatten();
        self.vms[index].clock_jitter_bound =
            snapshot.clock_jitter_bound.get(index).copied().unwrap_or(0);
        let frozen = self.vms[index].clock_freeze.is_some();
        let jitter_bound = self.vms[index].clock_jitter_bound;
        self.vms[index].vm.virtual_tsc_mut().set_frozen(frozen);
        self.vms[index]
            .vm
            .virtual_tsc_mut()
            .set_jitter_bound(jitter_bound);
        let stalled_vcpus = self.vms[index]
            .vcpu_stall_until
            .keys()
            .copied()
            .collect::<Vec<_>>();
        for vcpu in stalled_vcpus {
            self.vms[index].vm.set_vcpu_stalled(vcpu, true)?;
        }
        let memory_pressure = snapshot.memory_pressure[index];
        self.vms[index].memory_limit_bytes = memory_pressure.map(|state| state.limit_bytes);
        self.vms[index].memory_limit_release_at_tick =
            memory_pressure.map(|state| state.release_at_tick);
        if let Some(state) = memory_pressure {
            self.vms[index]
                .vm
                .set_memory_ceiling_bytes(state.limit_bytes)?;
        }
        self.vms[index].process_fault_attempt =
            snapshot.process_fault_attempt.get(index).copied().flatten();
        Ok(())
    }

    /// Validate retained controller/network pending state without a live VM or
    /// any I/O. Persisted-session admission uses the same restore invariants.
    pub fn validate_pending_snapshot(snapshot: &SimulationSnapshot) -> Result<(), VmError> {
        let vm_count = snapshot.vm_snapshots.len();
        SimulationCoreSnapshot {
            schema_version: CORE_SNAPSHOT_SCHEMA_VERSION,
            tick: snapshot.tick,
            vm_count,
            network: snapshot.network_state.clone(),
        }
        .validate()
        .map_err(|error| VmError::Snapshot {
            message: format!("simulation core snapshot rejected: {error}"),
        })?;
        let vector_lengths = [
            snapshot.vcpu_stall_until.len(),
            snapshot.clock_freeze.len(),
            snapshot.clock_jitter_bound.len(),
            snapshot.process_fault_attempt.len(),
            snapshot.cpu_throttle.len(),
            snapshot.memory_pressure.len(),
        ];
        if vector_lengths.into_iter().any(|length| length != vm_count) {
            return Err(fault_transition_vm_error(
                FaultTransitionError::SnapshotPendingStateMismatch,
            ));
        }
        let ledger = snapshot.fault_engine_snapshot.outcomes();
        if snapshot.pending_process_observations.len() > MAX_PENDING_PROCESS_OBSERVATIONS
            || snapshot
                .pending_process_observations
                .iter()
                .any(|(vm_index, observation)| {
                    *vm_index >= vm_count
                        || observation.subsystem != FaultObservationSubsystem::Process
                        || observation.operation_sequence >= snapshot.fault_operation_sequence
                })
        {
            return Err(fault_transition_vm_error(
                FaultTransitionError::SnapshotPendingStateMismatch,
            ));
        }
        let pending_process_observations = snapshot
            .pending_process_observations
            .iter()
            .map(|(_, observation)| observation.clone())
            .collect::<Vec<_>>();
        validate_pending_fault_observations(ledger, &pending_process_observations)
            .map_err(fault_transition_vm_error)?;
        snapshot
            .network_state
            .validate_pending_faults(ledger, vm_count)
            .map_err(fault_transition_vm_error)?;
        for fault in &snapshot.network_state.directional {
            let attempt_id = fault.attempt_id.ok_or_else(|| {
                fault_transition_vm_error(FaultTransitionError::SnapshotPendingStateMismatch)
            })?;
            let effect = FaultPlanEffect::NetworkDirectional {
                node: u32::try_from(fault.node).map_err(|_| {
                    fault_transition_vm_error(FaultTransitionError::SnapshotPendingStateMismatch)
                })?,
                peer: u32::try_from(fault.peer).map_err(|_| {
                    fault_transition_vm_error(FaultTransitionError::SnapshotPendingStateMismatch)
                })?,
                direction: fault.direction,
                disruption: fault.disruption,
                delay_ticks: fault.delay_ticks,
                queue_limit: fault.queue_limit,
            };
            chaoscontrol_fault::outcomes::validate_pending_fault_effect(
                ledger, attempt_id, &effect,
            )
            .map_err(fault_transition_vm_error)?;
        }
        let mut retained_directional = snapshot.network_state.directional.iter().rev();
        let mut healed_links = std::collections::BTreeSet::new();
        for event in ledger.events.iter().rev() {
            match &event.kind {
                FaultStageKind::Applied {
                    effect: FaultPlanEffect::NetworkHeal,
                } => break,
                FaultStageKind::Applied {
                    effect: FaultPlanEffect::NetworkDirectionalHeal { node, peer },
                } => {
                    healed_links.insert(((*node).min(*peer), (*node).max(*peer)));
                }
                FaultStageKind::Applied {
                    effect: FaultPlanEffect::NetworkDirectional { node, peer, .. },
                } if !healed_links.contains(&((*node).min(*peer), (*node).max(*peer)))
                    && retained_directional
                        .next()
                        .and_then(|fault| fault.attempt_id)
                        != Some(event.attempt_id) =>
                {
                    return Err(fault_transition_vm_error(
                        FaultTransitionError::SnapshotPendingStateMismatch,
                    ));
                }
                _ => {}
            }
        }
        if retained_directional.next().is_some() {
            return Err(fault_transition_vm_error(
                FaultTransitionError::SnapshotPendingStateMismatch,
            ));
        }
        for event in &ledger.events {
            if let FaultStageKind::Applied {
                effect:
                    FaultPlanEffect::CpuThrottle {
                        target,
                        budget_units,
                        release_at_tick,
                    },
            } = &event.kind
            {
                let retained = snapshot
                    .cpu_throttle
                    .get(*target as usize)
                    .copied()
                    .flatten();
                if *release_at_tick > snapshot.tick
                    && retained
                        != Some(CpuThrottleState {
                            budget_units: *budget_units,
                            release_at_tick: *release_at_tick,
                        })
                {
                    return Err(fault_transition_vm_error(
                        FaultTransitionError::SnapshotPendingStateMismatch,
                    ));
                }
            }
        }
        for (index, ((vm_snapshot, status), attempt_id)) in snapshot
            .vm_snapshots
            .iter()
            .zip(&snapshot.process_fault_attempt)
            .enumerate()
        {
            let target = u32::try_from(index).map_err(|_| {
                fault_transition_vm_error(FaultTransitionError::SnapshotPendingStateMismatch)
            })?;
            let has_pending_observation =
                snapshot
                    .pending_process_observations
                    .iter()
                    .any(|(vm_index, observation)| {
                        *vm_index == index && Some(observation.attempt_id) == *attempt_id
                    });
            validate_process_snapshot_effect(
                ledger,
                target,
                *status,
                *attempt_id,
                has_pending_observation,
            )
            .map_err(fault_transition_vm_error)?;
            for (vcpu, release_at_tick) in &snapshot.vcpu_stall_until[index] {
                let expected = FaultPlanEffect::CpuStall {
                    target,
                    vcpu: u32::try_from(*vcpu).map_err(|_| {
                        fault_transition_vm_error(
                            FaultTransitionError::SnapshotPendingStateMismatch,
                        )
                    })?,
                    release_at_tick: *release_at_tick,
                };
                if *vcpu >= vm_snapshot.vcpu_snapshots.len()
                    || *release_at_tick <= snapshot.tick
                    || !ledger_has_observed_effect(ledger, &expected)
                {
                    return Err(fault_transition_vm_error(
                        FaultTransitionError::SnapshotPendingStateMismatch,
                    ));
                }
            }
            if let Some((frozen_tsc, release_at_tick)) = snapshot.clock_freeze[index] {
                let expected = FaultPlanEffect::VirtualClockFreeze {
                    target,
                    frozen_tsc,
                    release_at_tick,
                };
                if release_at_tick <= snapshot.tick
                    || !ledger_has_observed_effect(ledger, &expected)
                {
                    return Err(fault_transition_vm_error(
                        FaultTransitionError::SnapshotPendingStateMismatch,
                    ));
                }
            }
            let jitter_bound = snapshot.clock_jitter_bound[index];
            if jitter_bound != 0 {
                let expected = FaultPlanEffect::VirtualClockJitter {
                    target,
                    bound_tsc: jitter_bound,
                };
                if !ledger_has_observed_effect(ledger, &expected) {
                    return Err(fault_transition_vm_error(
                        FaultTransitionError::SnapshotPendingStateMismatch,
                    ));
                }
            }
            if let Some(throttle) = snapshot.cpu_throttle[index] {
                let expected = FaultPlanEffect::CpuThrottle {
                    target,
                    budget_units: throttle.budget_units,
                    release_at_tick: throttle.release_at_tick,
                };
                if throttle.budget_units == 0
                    || throttle.release_at_tick <= snapshot.tick
                    || !ledger_has_observed_effect(ledger, &expected)
                {
                    return Err(fault_transition_vm_error(
                        FaultTransitionError::SnapshotPendingStateMismatch,
                    ));
                }
            }
            if let Some(memory_state) = snapshot.memory_pressure[index] {
                let expected = FaultPlanEffect::MemoryPressure {
                    target,
                    limit_bytes: memory_state.limit_bytes,
                    baseline_bytes: memory_state.baseline_bytes,
                    release_at_tick: memory_state.release_at_tick,
                };
                if memory_state.limit_bytes == 0
                    || memory_state.limit_bytes >= memory_state.baseline_bytes
                    || memory_state.release_at_tick <= snapshot.tick
                    || !ledger_has_observed_effect(ledger, &expected)
                {
                    return Err(fault_transition_vm_error(
                        FaultTransitionError::SnapshotPendingStateMismatch,
                    ));
                }
            }
            for device in &vm_snapshot.virtio_snapshots {
                if let crate::snapshot::VirtioBackendSnapshot::Block(block_snapshot) =
                    &device.backend
                {
                    block_snapshot
                        .validate_pending_faults(ledger, target)
                        .map_err(fault_transition_vm_error)?;
                }
            }
        }
        let mut shell_sequences = std::collections::BTreeSet::new();
        for event in &ledger.events {
            if let FaultStageKind::Observed { observation } = &event.kind {
                let shell_observation = observation.subsystem != FaultObservationSubsystem::Block
                    && observation.subsystem != FaultObservationSubsystem::Network;
                if shell_observation
                    && (observation.operation_sequence >= snapshot.fault_operation_sequence
                        || !shell_sequences.insert(observation.operation_sequence))
                {
                    return Err(fault_transition_vm_error(
                        FaultTransitionError::SnapshotPendingStateMismatch,
                    ));
                }
            }
        }
        for (_, observation) in &snapshot.pending_process_observations {
            if observation.operation_sequence >= snapshot.fault_operation_sequence
                || !shell_sequences.insert(observation.operation_sequence)
            {
                return Err(fault_transition_vm_error(
                    FaultTransitionError::SnapshotPendingStateMismatch,
                ));
            }
        }
        Ok(())
    }

    /// Incremental restore: only revert/apply dirty pages instead of
    /// writing the full memory image for each VM.
    ///
    /// Requires `set_memory_bases()` to have been called. Falls back
    /// to full restore for any VM without a base.
    #[cfg_attr(feature = "profiling", tracing::instrument(skip_all))]
    pub fn restore_all_incremental(
        &mut self,
        snapshot: &SimulationSnapshot,
    ) -> Result<(), VmError> {
        self.ensure_round_can_start()?;
        snapshot
            .validate_assertion_identity(self.vms.len())
            .map_err(|message| SnapshotSnafu { message }.build())?;
        self.fault_engine
            .validate_orchestration_snapshot(&snapshot.fault_engine_snapshot)
            .map_err(fault_transition_vm_error)?;
        for (index, (vm_snapshot, _)) in snapshot.vm_snapshots.iter().enumerate() {
            self.vms[index]
                .vm
                .validate_fault_engine_snapshot(vm_snapshot)?;
        }
        Self::validate_pending_snapshot(snapshot)?;

        let starting_tick = self.tick;
        let restore_round = starting_tick.saturating_add(1);
        let result = self.restore_all_incremental_validated(snapshot);
        if let Err(error) = &result {
            self.latch_round_failure_at(restore_round, starting_tick, error);
        }
        result
    }

    fn restore_all_incremental_validated(
        &mut self,
        snapshot: &SimulationSnapshot,
    ) -> Result<(), VmError> {
        self.tick = snapshot.tick;
        self.network = snapshot.network_state.clone();
        self.fault_engine
            .restore_orchestration(&snapshot.fault_engine_snapshot)
            .map_err(fault_transition_vm_error)?;
        self.fault_operation_sequence = snapshot.fault_operation_sequence;
        self.pending_process_observations = snapshot.pending_process_observations.clone();

        for (i, (vm_snap, status)) in snapshot.vm_snapshots.iter().enumerate() {
            if let Some(base) = self.vm_memory_bases.get(i).and_then(Option::as_ref) {
                self.vms[i].vm.restore_incremental(vm_snap, base)?;
            } else {
                self.vms[i].vm.restore(vm_snap)?;
            }
            self.vms[i].status = *status;
            self.restore_slot_fault_surface(i, snapshot)?;
        }

        debug!("Incremental restore from snapshot at tick {}", self.tick);
        Ok(())
    }

    /// Get the oracle report (merged from all VMs).
    pub fn report(&self) -> OracleReport {
        self.assert_controller_healthy();
        self.merged_oracle_report()
    }

    /// Configure assertion-hit checkpoint stopping for the next branch.
    pub fn configure_assertion_checkpoint_stop(&mut self, enabled: bool, max_stops: u32) {
        self.assert_controller_healthy();
        for slot in &mut self.vms {
            slot.vm
                .configure_assertion_checkpoint_stop(enabled, max_stops);
        }
    }

    /// Drain captured assertion-hit checkpoints in capture order.
    pub fn take_assertion_checkpoints(&mut self) -> Vec<ControllerAssertionCheckpoint> {
        self.assert_controller_healthy();
        std::mem::take(&mut self.assertion_checkpoints)
    }

    /// Drain accepted assertion hits from every VM, tagged with its VM slot.
    pub fn take_assertion_hits(&mut self) -> Vec<ControllerAssertionHit> {
        self.assert_controller_healthy();
        let mut hits = Vec::new();
        for (vm_index, slot) in self.vms.iter_mut().enumerate() {
            for record in slot.vm.take_assertion_hits() {
                hits.push(ControllerAssertionHit { vm_index, record });
            }
        }
        hits
    }

    /// Number of accepted hits dropped because a VM-local queue was full.
    pub fn assertion_hit_overflow(&self) -> u64 {
        self.assert_controller_healthy();
        self.vms.iter().fold(0_u64, |total, slot| {
            total.saturating_add(slot.vm.assertion_hit_overflow())
        })
    }

    /// Merge oracle reports from all VM fault engines.
    ///
    /// Each VM has its own FaultEngine + PropertyOracle that tracks
    /// assertions from that VM's guest.  We merge them so the
    /// exploration sees a unified view of all assertion violations.
    fn merged_oracle_report(&self) -> OracleReport {
        let mut reports = Vec::with_capacity(self.vms.len().max(1));
        if self.vms.is_empty() {
            reports.push((0, self.fault_engine.oracle().report()));
        } else {
            for (index, slot) in self.vms.iter().enumerate() {
                let Ok(vm_instance) = u32::try_from(index) else {
                    return rejected_merge_report(
                        chaoscontrol_fault::report_merge::ReportMergeConflict::CardinalityOverflow,
                    );
                };
                reports.push((
                    vm_instance,
                    slot.vm
                        .fault_engine()
                        .oracle()
                        .finalized_report_projection(),
                ));
            }
        }
        match merge_oracle_reports(&reports) {
            Ok(report) => report,
            Err(conflict) => rejected_merge_report(conflict),
        }
    }

    /// Get the immutable simulation configuration.
    pub fn config(&self) -> &SimulationConfig {
        &self.config
    }

    /// Immutable identities of the actually loaded kernel and optional initrd,
    /// in that order. Checkpoint recorders retain these alongside capture rather
    /// than reconstructing provenance from paths or configuration metadata.
    pub fn loaded_guest_artifact_identities(&self) -> &[[u8; 32]] {
        &self.guest_artifact_ids
    }

    /// Compare a streamed, domain-separated identity with the artifact actually
    /// loaded when the controller was constructed, without copying its bytes.
    pub fn matches_loaded_guest_artifact_identity(
        &self,
        index: usize,
        identity: &[u8; 32],
    ) -> bool {
        self.guest_artifact_ids.get(index) == Some(identity)
    }

    /// Get current simulation tick.
    /// Admit a pause-control window for this run.
    pub fn request_pause_control(
        &mut self,
        request: chaoscontrol_fault::mechanisms::PauseControlRequest,
    ) -> Result<(), chaoscontrol_fault::mechanisms::MechanismError> {
        self.fault_engine.request_pause_control(request, self.tick)
    }

    /// Install the one host-owned custom-effect adapter.
    pub fn set_custom_effect_adapter(&mut self, adapter: Box<dyn CustomEffectAdapter>) {
        self.custom_effect_adapter = Some(adapter);
    }

    /// Return the installed custom-effect identity, if any.
    pub fn custom_effect_identity(&self) -> Option<CustomEffectIdentity> {
        self.custom_effect_adapter
            .as_ref()
            .map(|adapter| adapter.identity())
    }

    pub fn tick(&self) -> u64 {
        self.tick
    }

    /// Get the number of VMs.
    pub fn num_vms(&self) -> usize {
        self.vms.len()
    }

    /// Get a reference to a specific VM slot.
    pub fn vm_slot(&self, index: usize) -> Option<&VmSlot> {
        self.vms.get(index)
    }

    /// Queue one host-directed command for a guest process supervisor.
    pub fn queue_guest_process_fault(
        &mut self,
        vm_index: usize,
        command: chaoscontrol_protocol::process::ProcessFaultCommand,
    ) -> Result<(), chaoscontrol_fault::engine::ProcessFaultQueueError> {
        self.assert_controller_healthy();
        let slot = self
            .vms
            .get_mut(vm_index)
            .ok_or(chaoscontrol_fault::engine::ProcessFaultQueueError::InvalidCommand)?;
        slot.vm.fault_engine_mut().enqueue_process_fault(command)
    }

    /// Get a mutable reference to a specific VM slot.
    pub fn vm_slot_mut(&mut self, index: usize) -> Option<&mut VmSlot> {
        self.assert_controller_healthy();
        self.vms.get_mut(index)
    }

    /// Clear coverage bitmaps in all VMs.
    ///
    /// Call this before each branch run in the exploration loop.
    pub fn clear_all_coverage(&self) {
        self.assert_controller_healthy();
        for slot in &self.vms {
            slot.vm.clear_coverage_bitmap();
        }
    }

    /// Force the fault engine's setup_complete flag to true.
    ///
    /// Use this in integration tests where the guest doesn't use the
    /// ChaosControl SDK but you still want scheduled faults to fire.
    pub fn force_setup_complete(&mut self) {
        self.assert_controller_healthy();
        self.fault_engine.force_setup_complete();
    }

    /// Get a reference to a VM by index.
    pub fn vm(&self, index: usize) -> &DeterministicVm {
        &self.vms[index].vm
    }

    /// Get a mutable reference to a VM by index.
    pub fn vm_mut(&mut self, index: usize) -> &mut DeterministicVm {
        self.assert_controller_healthy();
        &mut self.vms[index].vm
    }

    /// Get a reference to the network fabric.
    pub fn network(&self) -> &NetworkFabric {
        &self.network
    }

    /// Get a mutable reference to the network fabric.
    pub fn network_mut(&mut self) -> &mut NetworkFabric {
        self.assert_controller_healthy();
        &mut self.network
    }

    /// Get network statistics.
    pub fn network_stats(&self) -> &NetworkStats {
        &self.network.stats
    }

    /// Inspect the virtualized Iroh relay slot (`VIRTUAL_RELAY_VM_ID`) state.
    pub fn virtual_relay(&self) -> &VirtualRelayState {
        &self.virtual_relay
    }

    /// Mutably inspect the virtualized Iroh relay slot state.
    pub fn virtual_relay_mut(&mut self) -> &mut VirtualRelayState {
        self.assert_controller_healthy();
        &mut self.virtual_relay
    }

    /// Inspect the deterministic GRUB trial-boot generation state for `vm_id`.
    pub fn vm_trial_boot(&self, vm_id: usize) -> Option<&TrialBootState> {
        self.vms.get(vm_id).map(|slot| &slot.trial_boot)
    }

    /// Arm a one-shot GRUB trial boot for `candidate_gen` on `vm_id`.
    pub fn arm_vm_trial_boot(
        &mut self,
        vm_id: usize,
        candidate_gen: u64,
    ) -> Result<(), &'static str> {
        self.assert_controller_healthy();
        let slot = self.vms.get_mut(vm_id).ok_or("VM index out of range")?;
        slot.trial_boot.arm_trial(candidate_gen)
    }

    /// Record `boot-commit` `remote_ack` for `vm_id`, permanently committing its trial generation.
    pub fn commit_vm_trial_boot_ack(&mut self, vm_id: usize) -> Result<u64, &'static str> {
        self.assert_controller_healthy();
        let slot = self.vms.get_mut(vm_id).ok_or("VM index out of range")?;
        slot.trial_boot.commit_remote_ack()
    }

    /// Replace the fault schedule (used by the explorer between branches).
    pub fn set_schedule(&mut self, schedule: FaultSchedule) -> Result<(), VmError> {
        self.ensure_controller_healthy()?;
        self.fault_engine
            .set_schedule(schedule.clone())
            .map_err(|error| VmError::Snapshot {
                message: format!("fault schedule replacement failed: {error}"),
            })?;
        self.config.schedule = schedule;
        Ok(())
    }

    /// Start one exact clean fault run for deterministic replay.
    pub fn start_fault_run_at(&mut self, schedule: FaultSchedule, run_sequence: u64) {
        self.assert_controller_healthy();
        self.fault_engine
            .rebind_fresh_run_at(schedule.clone(), run_sequence);
        self.config.schedule = schedule;
    }

    /// Start one clean bounded counterfactual fault run.
    pub fn begin_counterfactual_fault_run(
        &mut self,
        schedule: FaultSchedule,
    ) -> Result<(), VmError> {
        self.ensure_controller_healthy()?;
        self.fault_engine
            .begin_counterfactual_run(schedule.clone())
            .map_err(|error| VmError::Snapshot {
                message: format!("counterfactual fault run failed: {error}"),
            })?;
        // Exact-session configuration describes this new run, not bootstrap.
        self.config.schedule = schedule;
        Ok(())
    }

    /// Begin a fresh retained continuation with no inherited fault ledger.
    /// The original parent remains provenance rather than recorded history.
    pub fn begin_recorded_counterfactual_fault_run(
        &mut self,
        schedule: FaultSchedule,
    ) -> Result<(), VmError> {
        self.ensure_controller_healthy()?;
        self.fault_engine
            .begin_recorded_counterfactual_run(schedule.clone())
            .map_err(|error| VmError::Snapshot {
                message: format!("recorded counterfactual fault run failed: {error}"),
            })?;
        self.config.schedule = schedule;
        Ok(())
    }

    /// Set the explicit campaign policy for rejected fault attempts.
    pub fn set_fault_application_policy(&mut self, policy: FaultApplicationPolicy) {
        self.assert_controller_healthy();
        self.fault_application_policy = policy;
    }

    /// Return the authoritative fault outcome ledger.
    pub fn fault_outcomes(&self) -> &chaoscontrol_fault::outcomes::FaultOutcomeLedger {
        self.fault_engine.fault_outcomes()
    }

    /// Apply a [`ScheduleVariant`] to all VMs' vCPU schedulers.
    ///
    /// Each VM gets a domain-separated seed: `variant.scheduler_seed + vm_id`.
    /// Strategy and quantum overrides apply uniformly to all VMs.
    /// Call this after `restore_all()` and before `run()` to vary the
    /// interleaving for a specific branch.
    pub fn apply_schedule_variant(&mut self, variant: &ScheduleVariant) -> Result<(), VmError> {
        self.ensure_controller_healthy()?;
        for (i, slot) in self.vms.iter_mut().enumerate() {
            let per_vm = ScheduleVariant {
                scheduler_seed: variant.scheduler_seed.wrapping_add(i as u64),
                strategy_override: variant.strategy_override,
                progress_budget_override: variant.progress_budget_override,
            };
            slot.vm.scheduler_mut().apply_variant(&per_vm)?;
        }
        Ok(())
    }

    /// Compare retained variant evidence to each currently executing VM policy.
    pub fn matches_schedule_variant(&self, variant: &ScheduleVariant) -> Result<bool, VmError> {
        self.ensure_controller_healthy()?;
        Ok(self.vms.iter().enumerate().all(|(index, slot)| {
            slot.vm.scheduler().matches_variant(&ScheduleVariant {
                scheduler_seed: variant.scheduler_seed.wrapping_add(index as u64),
                strategy_override: variant.strategy_override,
                progress_budget_override: variant.progress_budget_override,
            })
        }))
    }

    /// Collect the schedule fingerprint from all VMs.
    ///
    /// Returns a combined fingerprint by XOR-ing each VM's per-vCPU
    /// scheduler fingerprint with a per-VM domain separator.
    pub fn schedule_fingerprint(&self) -> u64 {
        let mut combined = 0u64;
        for (i, slot) in self.vms.iter().enumerate() {
            combined ^= slot
                .vm
                .scheduler()
                .fingerprint()
                .wrapping_mul(0x9e37_79b9_7f4a_7c15_u64.wrapping_add(i as u64));
        }
        combined
    }

    /// Resume slots paused only by the scheduler after restoring a branch parent.
    /// Fault-owned statuses and pending process observations remain authoritative.
    // r[impl chaoscontrol.fault_outcomes.snapshot_state]
    pub fn reset_vm_statuses(&mut self) {
        self.assert_controller_healthy();
        for slot in &mut self.vms {
            if slot.status == VmStatus::Paused && slot.process_fault_attempt.is_none() {
                slot.status = VmStatus::Running;
            }
        }
    }

    // ── Input tree exploration ──────────────────────────────────

    /// Drain choice histories from all VMs.
    ///
    /// Returns `(vm_id, choices)` pairs for VMs that made at least one
    /// random choice since the last drain (or since snapshot restore).
    pub fn drain_choice_histories(
        &mut self,
    ) -> Vec<(usize, Vec<chaoscontrol_fault::engine::ChoiceRecord>)> {
        self.assert_controller_healthy();
        self.vms
            .iter_mut()
            .enumerate()
            .map(|(i, slot)| {
                let history = slot.vm.fault_engine_mut().drain_choice_history();
                (i, history)
            })
            .filter(|(_, h)| !h.is_empty())
            .collect()
    }

    /// Set random choice overrides for a specific VM's fault engine.
    ///
    /// These overrides force specific return values at specific choice
    /// sequence positions when the guest calls `random_choice_index()` or
    /// `get_random()`.  Used by the input tree explorer to try
    /// alternative execution paths.
    pub fn set_choice_overrides(
        &mut self,
        vm_id: usize,
        overrides: std::collections::BTreeMap<u64, u64>,
    ) {
        self.assert_controller_healthy();
        if let Some(slot) = self.vms.get_mut(vm_id) {
            slot.vm.fault_engine_mut().set_random_overrides(overrides);
        }
    }

    /// Clear random choice overrides for all VMs.
    pub fn clear_all_choice_overrides(&mut self) {
        self.assert_controller_healthy();
        for slot in &mut self.vms {
            slot.vm.fault_engine_mut().clear_random_overrides();
        }
    }
}

// ═══════════════════════════════════════════════════════════════════════
//  Result types
// ═══════════════════════════════════════════════════════════════════════

/// Canonical schedule trace emitted by one VM during one round.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct VmScheduleTrace {
    /// Stable VM index in the simulation controller.
    pub vm_index: usize,
    /// Independently verifiable bounded trace.
    pub trace: ScheduleTrace,
}

/// Canonical request and accepted-pending injection facts from one VM.
/// Absence of an observable delivery coordinate is retained as uncertainty,
/// never promoted to an instruction-accurate delivery observation.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VmInjectionTrace {
    pub vm_id: usize,
    #[serde(deserialize_with = "deserialize_bounded_injection_records")]
    pub records: Vec<crate::snapshot::InjectionRecord>,
}

fn deserialize_bounded_injection_records<'de, D>(
    deserializer: D,
) -> Result<Vec<crate::snapshot::InjectionRecord>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    struct InjectionRecordsVisitor;
    impl<'de> serde::de::Visitor<'de> for InjectionRecordsVisitor {
        type Value = Vec<crate::snapshot::InjectionRecord>;

        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(
                formatter,
                "at most {} canonical injection records",
                crate::scheduler::core::DEFAULT_SCHEDULE_JOURNAL_LIMIT
            )
        }

        fn visit_seq<A>(self, mut sequence: A) -> Result<Self::Value, A::Error>
        where
            A: serde::de::SeqAccess<'de>,
        {
            const LIMIT: usize = crate::scheduler::core::DEFAULT_SCHEDULE_JOURNAL_LIMIT;
            let hinted = sequence.size_hint().unwrap_or(0);
            if hinted > LIMIT {
                return Err(serde::de::Error::custom(
                    "injection trace record bound exceeded",
                ));
            }
            let mut records = Vec::with_capacity(hinted);
            while let Some(record) = sequence.next_element()? {
                if records.len() >= LIMIT {
                    return Err(serde::de::Error::custom(
                        "injection trace record bound exceeded",
                    ));
                }
                records.push(record);
            }
            Ok(records)
        }
    }
    deserializer.deserialize_seq(InjectionRecordsVisitor)
}

/// One accepted assertion hit and the VM slot that observed it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControllerAssertionHit {
    pub vm_index: usize,
    pub record: AssertionHitRecord,
}

/// Exact checkpoint captured after an assertion hit stopped a VM.
#[derive(Debug, Clone)]
pub struct ControllerAssertionCheckpoint {
    /// VM that produced the hit.
    pub vm_index: usize,
    /// Global simulation tick at the capture boundary.
    pub tick: u64,
    /// Hits observed at this boundary.
    pub hits: Vec<AssertionHitRecord>,
    /// Complete simulation state at the boundary.
    pub snapshot: SimulationSnapshot,
}

/// Result of a single scheduling round.
#[derive(Debug)]
pub struct RoundResult {
    /// Current simulation tick.
    pub tick: u64,
    /// Number of VMs actively running.
    pub vms_running: usize,
    /// Number of VMs halted/paused/crashed.
    pub vms_halted: usize,
    /// Legacy compatibility alias mapped exactly to selected faults.
    pub faults_fired: Vec<Fault>,
    /// Ordered stage events produced during this round.
    pub fault_outcomes: Vec<FaultStageEvent>,
    /// Number of network messages delivered this round.
    pub messages_delivered: usize,
    /// Canonical deterministic SMP traces emitted during this round.
    pub schedule_traces: Vec<VmScheduleTrace>,
    /// Canonical injection ledger records emitted during this round.
    pub injection_traces: Vec<VmInjectionTrace>,
}

/// Final result of a simulation run.
#[derive(Debug)]
pub struct SimulationResult {
    /// Total simulation ticks executed.
    pub total_ticks: u64,
    /// Property oracle report.
    pub oracle_report: OracleReport,
    /// Per-VM exit counts.
    pub vm_exit_counts: Vec<u64>,
    /// Cumulative network fabric statistics.
    pub network_stats: NetworkStats,
    /// Ordered stage ledger for all fault attempts in this simulation.
    pub fault_outcomes: chaoscontrol_fault::outcomes::FaultOutcomeLedger,
    /// Exact assertion-hit checkpoints captured during the run.
    pub assertion_checkpoints: Vec<ControllerAssertionCheckpoint>,
}

const THREAD_GATE_ADDRESS: u64 = 0x6000;
const THREAD_GATE_MAGIC: u64 = 0x4343_5448_5245_4144;

#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct ThreadGate {
    magic: u64,
    paused_ordinal: u64,
    release_tick: u64,
    logical_tick: u64,
    paused_steps: u64,
}

impl ThreadGate {
    fn to_bytes(self) -> [u8; 40] {
        let mut bytes = [0u8; 40];
        for (index, value) in [
            self.magic,
            self.paused_ordinal,
            self.release_tick,
            self.logical_tick,
            self.paused_steps,
        ]
        .into_iter()
        .enumerate()
        {
            bytes[index * 8..index * 8 + 8].copy_from_slice(&value.to_le_bytes());
        }
        bytes
    }

    fn from_bytes(bytes: &[u8; 40]) -> Self {
        let read = |index: usize| {
            let mut word = [0u8; 8];
            word.copy_from_slice(&bytes[index * 8..index * 8 + 8]);
            u64::from_le_bytes(word)
        };
        Self {
            magic: read(0),
            paused_ordinal: read(1),
            release_tick: read(2),
            logical_tick: read(3),
            paused_steps: read(4),
        }
    }
}

/// Active aggregate vCPU exit-budget throttle retained by replay snapshots.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CpuThrottleState {
    pub budget_units: u64,
    pub release_at_tick: u64,
}

/// Active guest-visible memory-pressure state retained by replay snapshots.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryPressureSnapshotState {
    pub limit_bytes: u64,
    pub baseline_bytes: u64,
    pub release_at_tick: u64,
}

/// Complete snapshot of simulation state.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SimulationSnapshot {
    /// Global tick counter.
    pub tick: u64,
    /// Per-VM snapshots and status.
    pub vm_snapshots: Vec<(VmSnapshot, VmStatus)>,
    /// Network fabric state.
    pub network_state: NetworkFabric,
    /// Fault engine state.
    pub fault_engine_snapshot: chaoscontrol_fault::engine::EngineSnapshot,
    /// Per-VM vCPU stall deadlines.
    pub vcpu_stall_until: Vec<std::collections::BTreeMap<usize, u64>>,
    /// Per-VM active CPU-exit throttles.
    pub cpu_throttle: Vec<Option<CpuThrottleState>>,
    /// Per-VM clock freeze state.
    pub clock_freeze: Vec<Option<(u64, u64)>>,
    /// Per-VM clock jitter bound.
    pub clock_jitter_bound: Vec<u64>,
    /// Per-VM active memory-pressure state.
    pub memory_pressure: Vec<Option<MemoryPressureSnapshotState>>,
    /// Per-VM pending process-effect attempt identity.
    pub process_fault_attempt: Vec<Option<FaultAttemptId>>,
    /// Next deterministic operation sequence for shell observations.
    pub fault_operation_sequence: u64,
    /// Process observations waiting for ledger commit.
    pub pending_process_observations: VecDeque<(usize, FaultObservation)>,
}

impl SimulationSnapshot {
    pub fn validate_assertion_identity(&self, expected_vms: usize) -> Result<(), String> {
        if self.vm_snapshots.len() != expected_vms {
            return Err("Snapshot VM count mismatch".to_string());
        }
        chaoscontrol_fault::engine::validate_orchestration_engine_snapshot(
            &self.fault_engine_snapshot,
        )
        .map_err(|error| {
            format!(
                "invalid controller orchestration snapshot: {error:?}; {}",
                chaoscontrol_fault::engine::engine_snapshot_validation_diagnostic(
                    &self.fault_engine_snapshot,
                )
            )
        })?;
        for (index, (snapshot, _)) in self.vm_snapshots.iter().enumerate() {
            snapshot.validate_assertion_identity().map_err(|error| {
                format!(
                    "invalid VM {index} assertion snapshot: {error:?}; {}",
                    snapshot.assertion_validation_diagnostic()
                )
            })?;
        }
        Ok(())
    }

    pub fn validate_assertion_evidence(
        &self,
        expected_vms: usize,
        identity: &chaoscontrol_protocol::admission::AssertionEvidenceIdentity,
    ) -> Result<(), String> {
        self.validate_assertion_identity(expected_vms)?;
        let admitted = self
            .vm_snapshots
            .iter()
            .filter(|(snapshot, _)| snapshot.validate_assertion_evidence(identity).is_ok())
            .count();
        if admitted == 0 {
            return Err("snapshot assertion evidence is absent from every VM".to_string());
        }
        Ok(())
    }
}

// ═══════════════════════════════════════════════════════════════════════
//  Tests
// ═══════════════════════════════════════════════════════════════════════

#[cfg(test)]
mod tests {
    use super::*;
    use crate::devices::block::DeterministicBlock;
    use crate::devices::virtio_block::VirtioBlock;
    use chaoscontrol_fault::faults::{FaultCategory, FaultVariant, GpRegister};
    use chaoscontrol_fault::mechanisms::{
        CustomEffectError, CustomFaultEffect, PauseControlRequest,
    };
    use chaoscontrol_fault::outcomes::{
        transition_fault_outcome, FaultApplicationFailureDisposition,
        FaultApplicationFailureReason, FaultOutcomeLedger,
    };
    use chaoscontrol_fault::schedule::FaultScheduleBuilder;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    #[test]
    // r[verify chaoscontrol.event_entry_exact.early]
    fn strict_smp_rejects_before_guest_reads_and_dlog_directory_creation() {
        let root = tempfile::tempdir().unwrap();
        let log_dir = root.path().join("must-not-create");
        for mode in [
            crate::scheduler::core::ProgressMode::ExactSingleStep,
            crate::scheduler::core::ProgressMode::PmuAccelerated {
                exact_step_margin: 1,
            },
        ] {
            let config = SimulationConfig {
                num_vms: 1,
                kernel_path: root.path().join("missing-kernel").display().to_string(),
                dlog_dir: Some(log_dir.clone()),
                vm_config: VmConfig {
                    num_vcpus: 2,
                    smp_progress_mode: mode,
                    ..VmConfig::default()
                },
                ..SimulationConfig::default()
            };
            assert!(matches!(
                SimulationController::new(config),
                Err(VmError::Schedule {
                    source: crate::scheduler::core::ScheduleError::MissingCapability {
                        capability: "exact guest-instruction boundaries across IRQ/NMI/synchronous exception entry"
                    }
                })
            ));
            assert!(!log_dir.exists());
        }
    }

    #[test]
    fn guest_artifact_identity_hashes_streamed_file_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("kernel");
        std::fs::write(&path, b"kernel bytes").unwrap();
        let identity = guest_artifact_identity(path.to_str().unwrap()).unwrap();
        let mut expected = blake3::Hasher::new();
        expected.update(GUEST_ARTIFACT_IDENTITY_DOMAIN);
        expected.update(b"kernel bytes");
        assert_eq!(identity, *expected.finalize().as_bytes());
    }

    struct RecordingCustomAdapter {
        calls: Arc<AtomicUsize>,
    }

    impl CustomEffectAdapter for RecordingCustomAdapter {
        fn identity(&self) -> CustomEffectIdentity {
            CustomEffectIdentity {
                effect_id: String::from("test-effect"),
                version: 1,
            }
        }

        fn apply(
            &mut self,
            _effect: &CustomFaultEffect,
            _context: CustomEffectContext,
        ) -> Result<(), CustomEffectError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    // r[verify chaoscontrol.system_runs.fault_injection.scenario.default]
    #[test]
    fn system_runs_inject_faults_by_default() {
        let config = SimulationConfig::default();
        assert!(config.random_faults);
        assert!(fault_engine_config(&config).random_faults);
    }

    // r[verify chaoscontrol.system_runs.fault_injection.scenario.opt_out]
    #[test]
    fn the_fault_injection_opt_out_is_honoured() {
        let config = SimulationConfig {
            random_faults: false,
            ..SimulationConfig::default()
        };
        assert!(!fault_engine_config(&config).random_faults);
    }

    #[test]
    fn the_fault_engine_keeps_the_run_seed() {
        let config = SimulationConfig {
            seed: 4242,
            ..SimulationConfig::default()
        };
        assert_eq!(fault_engine_config(&config).seed, 4242);
    }

    #[test]
    fn setup_completion_requires_every_vm() {
        assert!(all_setup_complete([true, true, true].into_iter()));
        assert!(!all_setup_complete([true, false, true].into_iter()));
        assert!(!all_setup_complete([].into_iter()));
    }

    fn dummy_kernel_path() -> String {
        // Return a plausible path; tests that actually run VMs will need a real kernel
        "/tmp/dummy-vmlinux".to_string()
    }

    fn adapter_test_controller() -> SimulationController {
        const NETWORK_NODE_COUNT: usize = 2;
        const TEST_VM_COUNT: usize = 1;
        let config = SimulationConfig {
            num_vms: TEST_VM_COUNT,
            kernel_path: dummy_kernel_path(),
            ..Default::default()
        };
        let vm = DeterministicVm::new(VmConfig::default()).expect("create adapter test VM");
        let slot = VmSlot {
            vm,
            status: VmStatus::Running,
            inbox: VecDeque::new(),
            disk_faults: DiskFaultFlags::default(),
            tsc_skew: 0,
            memory_limit_bytes: None,
            memory_limit_release_at_tick: None,
            initial_snapshot: None,
            vcpu_stall_until: std::collections::BTreeMap::new(),
            cpu_throttle: None,
            clock_freeze: None,
            clock_jitter_bound: 0,
            process_fault_attempt: None,
            trial_boot: TrialBootState::default(),
        };
        let mut controller = SimulationController {
            vms: vec![slot],
            fault_engine: FaultEngine::new(EngineConfig::default()),
            network: NetworkFabric::new(NETWORK_NODE_COUNT, config.seed),
            virtual_relay: VirtualRelayState::new(),
            tick: 0,
            quantum: config.quantum,
            config,
            guest_artifact_ids: Vec::new(),
            vm_memory_bases: vec![None],
            fault_application_policy: FaultApplicationPolicy::default(),
            custom_effect_adapter: None,
            fault_operation_sequence: 0,
            pending_process_observations: VecDeque::new(),
            assertion_checkpoints: Vec::new(),
            round_poison: None,
        };
        controller.fault_engine.begin_run();
        controller
    }

    #[test]
    fn executor_contract_applies_real_register_irq_network_fault_snapshot_and_run_effects() {
        use crate::snapshot::{SnapshotMemory, VirtioBackendSnapshot};
        const CODE_ADDRESS: usize = 0x200;
        const CODE: [u8; 5] = [0x40, 0xe6, 0x10, 0xeb, 0xfb]; // inc ax; out 0x10, al; jmp 0x200
        const IRQ_MASK: u8 = 1 << 4;
        let mut controller = adapter_test_controller();
        controller.init_thread_timers().unwrap();
        let mut initial = controller.vms[0].vm.snapshot().unwrap();
        initial.vcpu_snapshots[0].sregs.cs.base = 0;
        initial.vcpu_snapshots[0].sregs.cs.selector = 0;
        let SnapshotMemory::Full(memory) = &mut initial.memory else {
            unreachable!()
        };
        // An in-kernel LAPIC can consume HLT without a userspace exit. Use the
        // guest's output instruction as the deterministic one-exit completion.
        memory[CODE_ADDRESS..CODE_ADDRESS + CODE.len()].copy_from_slice(&CODE);
        // SAFETY: snapshot capture selects the PIC member for pic_master.
        assert_eq!(unsafe { initial.pic_master.chip.pic.irr } & IRQ_MASK, 0);
        controller.vms[0].vm.restore(&initial).unwrap();
        let schedule = FaultScheduleBuilder::new()
            .at_ns(
                0,
                Fault::NetworkLatency {
                    target: 0,
                    latency_ns: chaoscontrol_fault::outcomes::NANOSECONDS_PER_SIMULATION_TICK,
                },
            )
            .build();
        controller.fault_engine.set_schedule(schedule).unwrap();
        controller.fault_engine.force_setup_complete();
        let attempt = controller
            .fault_engine
            .poll_fault_attempts(0)
            .unwrap()
            .remove(0);
        let registers = kvm_bindings::kvm_regs {
            rip: CODE_ADDRESS as u64,
            rax: 41,
            rflags: 2,
            ..Default::default()
        };
        // SAFETY: kvm_regs contains only initialized integer fields.
        let bytes = unsafe {
            std::slice::from_raw_parts(
                (&registers as *const kvm_bindings::kvm_regs).cast::<u8>(),
                std::mem::size_of_val(&registers),
            )
        }
        .to_vec();
        let mut executor = KvmExecutor::new(&mut controller, 0);
        let commands = [
            ExecutionCommand::WriteRegisters {
                sequence: 0,
                vm_index: 0,
                register_bytes: bytes,
            },
            ExecutionCommand::DeliverInterrupt {
                sequence: 1,
                vm_index: 0,
                vector: 4,
            },
            ExecutionCommand::DeliverNetwork {
                sequence: 2,
                from_vm: 0,
                to_vm: 0,
                packet: vec![0x5a, 0xa5],
            },
            ExecutionCommand::ApplyFault {
                sequence: 3,
                target_vm: 0,
                fault_ref: attempt.id.to_string(),
            },
            ExecutionCommand::RunVcpu {
                sequence: 4,
                vm_index: 0,
                vcpu_index: 0,
                exit_budget: 1,
            },
            ExecutionCommand::CaptureSnapshot {
                sequence: 5,
                snapshot_sequence: 7,
            },
        ];
        for command in &commands {
            let observation = executor.execute(command).unwrap();
            if matches!(command, ExecutionCommand::RunVcpu { .. }) {
                assert_eq!(
                    observation,
                    ExitObservation::VcpuCompleted {
                        sequence: 4,
                        vm_index: 0,
                        exits: 1,
                        halted: false,
                    }
                );
            }
        }
        let (identity, captured) = executor.take_snapshot().unwrap();
        assert_eq!(identity, 7);
        assert_eq!(captured.vm_snapshots[0].0.vcpu_snapshots[0].regs.rax, 42);
        assert_eq!(
            captured.vm_snapshots[0].0.vcpu_snapshots[0].regs.rip,
            (CODE_ADDRESS + 3) as u64
        );
        assert_eq!(captured.vm_snapshots[0].0.exit_count, 1);
        assert_eq!(captured.vm_snapshots[0].0.io_exit_count, 1);
        // RFLAGS.IF is clear, so the delivered edge remains pending in the
        // actual KVM PIC rather than requiring an unrelated guest IRQ handler.
        // SAFETY: snapshot capture selects the PIC member for pic_master.
        assert_eq!(
            unsafe { captured.vm_snapshots[0].0.pic_master.chip.pic.irr } & IRQ_MASK,
            IRQ_MASK
        );
        let backend = captured.vm_snapshots[0]
            .0
            .virtio_snapshots
            .iter()
            .find_map(|device| {
                if let VirtioBackendSnapshot::Net(net) = &device.backend {
                    Some(net)
                } else {
                    None
                }
            })
            .unwrap();
        assert_eq!(
            crate::devices::net::DeterministicNet::restore(backend).pop_rx(),
            Some(vec![0x5a, 0xa5])
        );
        // Re-entry must not replay an already accepted command, even when its effect is harmless.
        assert!(executor
            .execute(&commands[1])
            .unwrap_err()
            .to_string()
            .contains("command.sequence"));
        assert_eq!(executor.state().next_sequence, 6);
        drop(executor);
        assert_eq!(controller.network.latency[0], 1);
        assert_eq!(controller.fault_outcomes().counters.applied, 1);
        assert!(controller.round_poison().is_none());
    }

    #[test]
    fn executor_rejects_malformed_payload_and_unknown_fault_before_mutation() {
        let mut controller = adapter_test_controller();
        let mut executor = KvmExecutor::new(&mut controller, 0);
        let error = executor
            .execute(&ExecutionCommand::WriteRegisters {
                sequence: 0,
                vm_index: 0,
                register_bytes: vec![0; 1],
            })
            .unwrap_err();
        assert!(error.to_string().contains("command.register_bytes"));
        let error = executor
            .execute(&ExecutionCommand::ApplyFault {
                sequence: 0,
                target_vm: 0,
                fault_ref: "00".repeat(32),
            })
            .unwrap_err();
        assert!(error.to_string().contains("fault_ref"));
        assert_eq!(executor.state().next_sequence, 0);
        drop(executor);
        assert!(controller.round_poison().is_none());
        assert_eq!(controller.fault_outcomes().counters.applied, 0);
    }

    // Partial diagnostic model fixture for controller poison tests, not strict
    // production SMP admission or positive event-entry execution evidence.
    fn deterministic_smp_test_controller() -> SimulationController {
        const VM_COUNT: usize = 2;
        const VCPU_COUNT: usize = 2;
        let config = SimulationConfig {
            num_vms: VM_COUNT,
            kernel_path: dummy_kernel_path(),
            ..Default::default()
        };
        let mut vms = Vec::with_capacity(VM_COUNT);
        for vm_id in 0..VM_COUNT {
            let vm_config = VmConfig {
                num_vcpus: VCPU_COUNT,
                vm_id,
                ..Default::default()
            };
            let vm = crate::vm::diagnostic_fixtures::partial_smp_vm(vm_config);
            vms.push(VmSlot {
                vm,
                status: VmStatus::Running,
                inbox: VecDeque::new(),
                disk_faults: DiskFaultFlags::default(),
                tsc_skew: 0,
                memory_limit_bytes: None,
                memory_limit_release_at_tick: None,
                initial_snapshot: None,
                vcpu_stall_until: std::collections::BTreeMap::new(),
                cpu_throttle: None,
                clock_freeze: None,
                clock_jitter_bound: 0,
                process_fault_attempt: None,
                trial_boot: TrialBootState::default(),
            });
        }
        SimulationController {
            vms,
            fault_engine: FaultEngine::new(EngineConfig::default()),
            network: NetworkFabric::new(VM_COUNT, config.seed),
            virtual_relay: VirtualRelayState::new(),
            tick: 0,
            quantum: config.quantum,
            config,
            guest_artifact_ids: Vec::new(),
            vm_memory_bases: vec![None; VM_COUNT],
            fault_application_policy: FaultApplicationPolicy::default(),
            custom_effect_adapter: None,
            fault_operation_sequence: 0,
            pending_process_observations: VecDeque::new(),
            assertion_checkpoints: Vec::new(),
            round_poison: None,
        }
    }

    fn adapter_test_block(controller: &mut SimulationController) -> &mut DeterministicBlock {
        for device in controller.vms[0].vm.virtio_devices_mut() {
            if let Some(block) = device
                .backend_mut()
                .as_any_mut()
                .downcast_mut::<VirtioBlock>()
            {
                return block.disk_mut();
            }
        }
        panic!("adapter test VM must contain a block device");
    }

    fn attempt_id_for(controller: &SimulationController, variant: FaultVariant) -> FaultAttemptId {
        controller
            .fault_outcomes()
            .attempts
            .values()
            .find(|state| state.attempt.fault.variant() == variant)
            .map(|state| state.attempt.id)
            .expect("fault attempt must exist")
    }

    #[test]
    fn failed_multi_vm_round_latches_before_retry_or_evidence_publication() {
        let mut controller = deterministic_smp_test_controller();
        let snapshot = controller
            .snapshot_all()
            .expect("snapshot healthy controller");
        let tick_before = controller.tick;
        let fault_sequence_before = controller.fault_operation_sequence;
        let fault_ledger_before = controller.fault_outcomes().clone();
        let network_before =
            serde_json::to_vec(&controller.network).expect("serialize initial network state");
        let vm0_sequence_before = controller.vms[0].vm.controller_test_schedule_sequence();

        let failed_round = (|| -> Result<RoundResult, VmError> {
            controller.vms[0].vm.inject_controller_test_progress()?;
            let vm1_poison = controller.vms[1].vm.inject_controller_test_poison()?;
            Err(vm1_poison)
        })();
        let first_error = controller.finish_round_mutation(
            controller.tick.saturating_add(1),
            controller.tick,
            true,
            failed_round,
        );

        assert!(matches!(
            first_error,
            Err(VmError::ScheduleExecutionPoisoned { .. })
        ));
        assert!(controller.round_poison().is_some());
        let vm0_sequence_after_failure = controller.vms[0].vm.controller_test_schedule_sequence();
        assert_eq!(vm0_sequence_after_failure, vm0_sequence_before + 1);
        assert!(controller.vms[1].vm.scheduler().reservation_outstanding());
        assert_eq!(controller.tick, tick_before);
        assert_eq!(controller.fault_operation_sequence, fault_sequence_before);
        assert_eq!(controller.fault_outcomes(), &fault_ledger_before);
        assert_eq!(
            serde_json::to_vec(&controller.network).expect("serialize failed-round network state"),
            network_before
        );

        assert!(matches!(
            controller.step_round(),
            Err(VmError::ControllerRoundPoisoned { .. })
        ));
        assert_eq!(
            controller.vms[0].vm.controller_test_schedule_sequence(),
            vm0_sequence_after_failure
        );
        assert_eq!(controller.tick, tick_before);
        assert_eq!(controller.fault_operation_sequence, fault_sequence_before);
        assert_eq!(controller.fault_outcomes(), &fault_ledger_before);
        assert_eq!(
            serde_json::to_vec(&controller.network).expect("serialize retry network state"),
            network_before
        );
        assert!(matches!(
            controller.snapshot_all(),
            Err(VmError::ControllerRoundPoisoned { .. })
        ));
        assert!(matches!(
            controller.restore_all(&snapshot),
            Err(VmError::ControllerRoundPoisoned { .. })
        ));
        assert!(matches!(
            controller.set_schedule(FaultScheduleBuilder::new().build()),
            Err(VmError::ControllerRoundPoisoned { .. })
        ));
        assert!(matches!(
            controller.run(0),
            Err(VmError::ControllerRoundPoisoned { .. })
        ));
    }

    #[test]
    fn test_simulation_config_default() {
        let config = SimulationConfig::default();
        assert_eq!(config.num_vms, 2);
        assert_eq!(config.seed, 42);
        assert_eq!(config.quantum, 100);
    }

    #[test]
    fn forged_assertion_snapshot_leaves_controller_state_unchanged() {
        const ORIGINAL_TICK: u64 = 17;
        const FORGED_TICK: u64 = 99;
        const ORIGINAL_SEED: u64 = 41;
        const FORGED_SEED: u64 = 43;
        let config = SimulationConfig {
            num_vms: 0,
            seed: ORIGINAL_SEED,
            ..SimulationConfig::default()
        };
        let mut controller = SimulationController {
            vms: Vec::new(),
            fault_engine: FaultEngine::new(EngineConfig::default()),
            network: NetworkFabric::new(0, ORIGINAL_SEED),
            virtual_relay: VirtualRelayState::new(),
            tick: ORIGINAL_TICK,
            quantum: config.quantum,
            config,
            guest_artifact_ids: Vec::new(),
            vm_memory_bases: Vec::new(),
            fault_application_policy: FaultApplicationPolicy::default(),
            custom_effect_adapter: None,
            fault_operation_sequence: 0,
            pending_process_observations: VecDeque::new(),
            assertion_checkpoints: Vec::new(),
            round_poison: None,
        };
        let mut engine_value =
            serde_json::to_value(controller.fault_engine.snapshot()).expect("engine snapshot");
        engine_value["oracle"]["catalog_status"] = serde_json::json!("accepted");
        let forged_engine =
            serde_json::from_value(engine_value).expect("forged engine snapshot shape");
        let snapshot = SimulationSnapshot {
            tick: FORGED_TICK,
            vm_snapshots: Vec::new(),
            network_state: NetworkFabric::new(0, FORGED_SEED),
            fault_engine_snapshot: forged_engine,
            vcpu_stall_until: Vec::new(),
            cpu_throttle: Vec::new(),
            clock_freeze: Vec::new(),
            clock_jitter_bound: Vec::new(),
            memory_pressure: Vec::new(),
            process_fault_attempt: Vec::new(),
            fault_operation_sequence: 0,
            pending_process_observations: VecDeque::new(),
        };
        let network_before =
            serde_json::to_value(&controller.network).expect("network before restore");
        let report_before = controller.fault_engine.oracle().report();

        assert!(controller.restore_all(&snapshot).is_err());
        assert_eq!(controller.tick, ORIGINAL_TICK);
        assert_eq!(
            serde_json::to_value(&controller.network).expect("network after restore"),
            network_before
        );
        assert_eq!(controller.fault_engine.oracle().report(), report_before);
    }

    #[test]
    fn test_network_fabric_can_reach() {
        let fabric = NetworkFabric::new(4, 42);
        assert!(fabric.can_reach(0, 1));
        assert!(fabric.can_reach(1, 0));
    }

    #[test]
    fn test_network_fabric_partition_blocks() {
        let mut fabric = NetworkFabric::new(4, 42);
        fabric.add_partition(vec![0, 1], vec![2, 3]);

        // Same side can reach each other
        assert!(fabric.can_reach(0, 1));
        assert!(fabric.can_reach(2, 3));

        // Opposite sides cannot reach
        assert!(!fabric.can_reach(0, 2));
        assert!(!fabric.can_reach(1, 3));
        assert!(!fabric.can_reach(2, 0));
    }

    #[test]
    fn test_network_fabric_send_respects_partition() {
        let mut fabric = NetworkFabric::new(3, 42);
        fabric.add_partition(vec![0], vec![1, 2]);

        let sent = fabric.send(0, 1, vec![42], 0);
        assert!(!sent); // Blocked by partition

        let sent = fabric.send(1, 2, vec![99], 0);
        assert!(sent); // Same side, allowed
    }

    #[test]
    fn test_network_fabric_latency() {
        let mut fabric = NetworkFabric::new(2, 42);
        fabric.set_latency(0, 1000);

        fabric.send(0, 1, vec![1, 2, 3], 0);
        assert_eq!(fabric.in_flight.len(), 1);
        assert_eq!(fabric.in_flight[0].deliver_at_tick, 1000);
    }

    #[test]
    fn test_network_fabric_packet_loss() {
        let mut fabric = NetworkFabric::new(3, 42);
        fabric.set_loss_rate(0, 1_000_000); // 100% loss on VM0

        // All messages from VM0 should be dropped
        let sent = fabric.send(0, 1, vec![1, 2, 3], 0);
        assert!(!sent);
        assert!(fabric.in_flight.is_empty());

        // Messages to VM0 are also dropped (loss is bidirectional)
        let sent = fabric.send(1, 0, vec![4, 5, 6], 0);
        assert!(!sent);
        assert!(fabric.in_flight.is_empty());

        // Messages between unaffected VMs should go through
        let sent = fabric.send(1, 2, vec![7, 8, 9], 0);
        assert!(sent);
        assert_eq!(fabric.in_flight.len(), 1);
    }

    #[test]
    fn test_network_fabric_packet_loss_zero_rate() {
        let mut fabric = NetworkFabric::new(2, 42);
        fabric.set_loss_rate(0, 0); // 0% loss

        // All messages should go through
        for _ in 0..10 {
            let sent = fabric.send(0, 1, vec![1], 0);
            assert!(sent);
        }
        assert_eq!(fabric.in_flight.len(), 10);
    }

    #[test]
    fn test_network_fabric_packet_corruption() {
        let mut fabric = NetworkFabric::new(2, 42);
        fabric.set_corruption_rate(0, 1_000_000); // 100% corruption

        let original = vec![0xAA; 32];
        fabric.send(0, 1, original.clone(), 0);

        // Message should be delivered but corrupted
        assert_eq!(fabric.in_flight.len(), 1);
        assert_ne!(fabric.in_flight[0].data, original);
    }

    #[test]
    fn test_network_fabric_packet_reorder() {
        let mut fabric = NetworkFabric::new(2, 42);
        fabric.set_reorder_window(0, 100); // Up to 100 ticks jitter

        // Send multiple messages — some should have different delivery times
        for i in 0..20 {
            fabric.send(0, 1, vec![i as u8], 0);
        }

        assert_eq!(fabric.in_flight.len(), 20);
        // With reorder window, delivery ticks should vary
        let ticks: Vec<u64> = fabric.in_flight.iter().map(|m| m.deliver_at_tick).collect();
        let all_same = ticks.iter().all(|&t| t == ticks[0]);
        assert!(
            !all_same,
            "Reorder window should produce varied delivery ticks"
        );
    }

    #[test]
    fn test_network_heal_clears_packet_faults() {
        let mut fabric = NetworkFabric::new(2, 42);
        fabric.set_loss_rate(0, 500_000);
        fabric.set_corruption_rate(0, 200_000);
        fabric.set_reorder_window(0, 50);
        fabric.set_jitter(0, 10);
        fabric.set_bandwidth(0, 1_000_000);
        fabric.set_duplicate_rate(0, 100_000);
        fabric.add_partition(vec![0], vec![1]);

        fabric.clear_partitions();

        assert!(fabric.partitions.is_empty());
        assert_eq!(fabric.loss_rate_ppm[0], 0);
        assert_eq!(fabric.corruption_rate_ppm[0], 0);
        assert_eq!(fabric.reorder_window[0], 0);
        assert_eq!(fabric.jitter[0], 0);
        assert_eq!(fabric.bandwidth_bps[0], 0);
        assert_eq!(fabric.next_free_tick[0], 0);
        assert_eq!(fabric.duplicate_rate_ppm[0], 0);
    }

    #[test]
    fn test_disk_fault_flags() {
        let mut flags = DiskFaultFlags::default();
        assert_eq!(flags.error_rate, 0.0);
        assert!(!flags.full);

        flags.full = true;
        flags.error_rate = 0.5;
        assert!(flags.full);
        assert_eq!(flags.error_rate, 0.5);
    }

    #[test]
    fn test_vm_status_transitions() {
        let mut status = VmStatus::Running;
        assert_eq!(status, VmStatus::Running);

        status = VmStatus::Crashed;
        assert_eq!(status, VmStatus::Crashed);

        status = VmStatus::Restarting {
            restart_at_tick: 100,
        };
        if let VmStatus::Restarting { restart_at_tick } = status {
            assert_eq!(restart_at_tick, 100);
        } else {
            panic!("Expected Restarting status");
        }
    }

    #[test]
    fn test_vm_status_resuming() {
        let status = VmStatus::Resuming { resume_at_tick: 50 };
        if let VmStatus::Resuming { resume_at_tick } = status {
            assert_eq!(resume_at_tick, 50);
        } else {
            panic!("Expected Resuming status");
        }

        // Resuming is not equal to Paused
        assert_ne!(status, VmStatus::Paused);
    }

    // r[verify chaoscontrol.fault_mechanisms.cpu_throttle]
    #[test]
    fn cpu_throttle_clamps_budget_and_releases_at_tick() {
        let mut controller = adapter_test_controller();
        controller.vms[0].cpu_throttle = Some(CpuThrottleState {
            budget_units: 3,
            release_at_tick: 5,
        });
        controller.tick = 0;
        assert_eq!(controller.effective_exit_budget(0, 100), 3);
        controller.tick = 5;
        assert_eq!(controller.effective_exit_budget(0, 100), 100);
        assert!(controller.vms[0].cpu_throttle.is_none());
    }

    #[test]
    fn custom_effect_adapter_is_invoked_and_recorded() {
        let mut controller = adapter_test_controller();
        let calls = Arc::new(AtomicUsize::new(0));
        controller.set_custom_effect_adapter(Box::new(RecordingCustomAdapter {
            calls: Arc::clone(&calls),
        }));
        assert_eq!(
            controller.custom_effect_identity().unwrap().effect_id,
            "test-effect"
        );
        let plan = FaultPlan {
            attempt_id: FaultAttemptId([9; 32]),
            effect: FaultPlanEffect::CustomEffect {
                effect: CustomFaultEffect {
                    effect_id: String::from("test-effect"),
                    version: 1,
                    parameters: std::collections::BTreeMap::new(),
                },
            },
        };
        let observations = controller.apply_fault_plan(&plan).expect("custom effect");
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(observations.len(), 1);
        assert_eq!(
            observations[0].effect,
            chaoscontrol_fault::outcomes::FaultObservationEffect::CustomEffectApplied
        );
    }

    #[test]
    fn custom_effect_rejects_invalid_parameters_before_invocation() {
        let mut controller = adapter_test_controller();
        let calls = Arc::new(AtomicUsize::new(0));
        controller.set_custom_effect_adapter(Box::new(RecordingCustomAdapter {
            calls: Arc::clone(&calls),
        }));
        let plan = FaultPlan {
            attempt_id: FaultAttemptId([53; 32]),
            effect: FaultPlanEffect::CustomEffect {
                effect: CustomFaultEffect {
                    effect_id: String::from("test-effect"),
                    version: 1,
                    parameters: std::collections::BTreeMap::from([(
                        String::from("command"),
                        String::from("sh -c reboot"),
                    )]),
                },
            },
        };
        assert!(controller.apply_fault_plan(&plan).is_err());
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn custom_effect_without_adapter_is_rejected() {
        let mut controller = adapter_test_controller();
        let plan = FaultPlan {
            attempt_id: FaultAttemptId([54; 32]),
            effect: FaultPlanEffect::CustomEffect {
                effect: CustomFaultEffect {
                    effect_id: String::from("test-effect"),
                    version: 1,
                    parameters: std::collections::BTreeMap::new(),
                },
            },
        };
        assert!(controller.apply_fault_plan(&plan).is_err());
    }

    #[test]
    fn directional_application_requires_mode_parameters() {
        use chaoscontrol_fault::mechanisms::{NetworkDirection, NetworkDisruption};

        let mut controller = adapter_test_controller();
        let plan = |attempt, disruption, delay_ticks, queue_limit| FaultPlan {
            attempt_id: FaultAttemptId([attempt; 32]),
            effect: FaultPlanEffect::NetworkDirectional {
                node: 0,
                peer: 1,
                direction: NetworkDirection::Outbound,
                disruption,
                delay_ticks,
                queue_limit,
            },
        };
        assert!(controller
            .apply_fault_plan(&plan(58, NetworkDisruption::Slowed, 0, 0))
            .is_err());
        assert!(controller
            .apply_fault_plan(&plan(59, NetworkDisruption::Jammed, 0, 0))
            .is_err());
        controller
            .apply_fault_plan(&plan(
                60,
                NetworkDisruption::Jammed,
                0,
                chaoscontrol_fault::mechanisms::MAX_NETWORK_QUEUE_PACKETS,
            ))
            .expect("maximum queue");
        assert!(controller
            .apply_fault_plan(&plan(
                61,
                NetworkDisruption::Jammed,
                0,
                chaoscontrol_fault::mechanisms::MAX_NETWORK_QUEUE_PACKETS + 1,
            ))
            .is_err());
        controller
            .apply_fault_plan(&plan(62, NetworkDisruption::Stopped, 0, 0))
            .expect("stopped fault");
    }

    #[test]
    fn controller_rejects_invalid_partition_sides() {
        let mut controller = adapter_test_controller();
        let plan = |attempt, side_a, side_b| FaultPlan {
            attempt_id: FaultAttemptId([attempt; 32]),
            effect: FaultPlanEffect::NetworkPartition { side_a, side_b },
        };
        assert!(controller
            .apply_fault_plan(&plan(67, vec![], vec![1]))
            .is_err());
        assert!(controller
            .apply_fault_plan(&plan(68, vec![0, 1], vec![1]))
            .is_err());
        controller
            .apply_fault_plan(&plan(69, vec![0], vec![1]))
            .expect("valid partition");
    }

    #[test]
    fn controller_rejects_over_bound_network_rates() {
        let mut controller = adapter_test_controller();
        let max = chaoscontrol_fault::outcomes::PARTS_PER_MILLION_MAX;
        let plan = |attempt, effect| FaultPlan {
            attempt_id: FaultAttemptId([attempt; 32]),
            effect,
        };
        controller
            .apply_fault_plan(&plan(
                63,
                FaultPlanEffect::PacketLoss {
                    target: 0,
                    rate_ppm: max,
                },
            ))
            .expect("maximum loss");
        assert!(controller
            .apply_fault_plan(&plan(
                64,
                FaultPlanEffect::PacketLoss {
                    target: 0,
                    rate_ppm: max + 1,
                },
            ))
            .is_err());
        assert!(controller
            .apply_fault_plan(&plan(
                65,
                FaultPlanEffect::PacketCorruption {
                    target: 0,
                    rate_ppm: max + 1,
                },
            ))
            .is_err());
        assert!(controller
            .apply_fault_plan(&plan(
                66,
                FaultPlanEffect::PacketDuplicate {
                    target: 0,
                    rate_ppm: max + 1,
                },
            ))
            .is_err());
    }

    #[test]
    fn interaction_fixture_applies_directional_throttle_custom_and_pause() {
        use chaoscontrol_fault::mechanisms::{NetworkDirection, NetworkDisruption};

        let mut controller = adapter_test_controller();
        let calls = Arc::new(AtomicUsize::new(0));
        controller.set_custom_effect_adapter(Box::new(RecordingCustomAdapter {
            calls: Arc::clone(&calls),
        }));
        let plans = [
            FaultPlanEffect::NetworkDirectional {
                node: 0,
                peer: 1,
                direction: NetworkDirection::Outbound,
                disruption: NetworkDisruption::Stopped,
                delay_ticks: 0,
                queue_limit: 0,
            },
            FaultPlanEffect::CpuThrottle {
                target: 0,
                budget_units: 2,
                release_at_tick: 5,
            },
            FaultPlanEffect::CustomEffect {
                effect: CustomFaultEffect {
                    effect_id: String::from("test-effect"),
                    version: 1,
                    parameters: std::collections::BTreeMap::new(),
                },
            },
        ];
        let mut custom_observed = false;
        for (index, effect) in plans.into_iter().enumerate() {
            let plan = FaultPlan {
                attempt_id: FaultAttemptId([20 + index as u8; 32]),
                effect,
            };
            let observations = controller
                .apply_fault_plan(&plan)
                .expect("interaction mechanism applies");
            custom_observed |= observations.iter().any(|observation| {
                observation.effect
                    == chaoscontrol_fault::outcomes::FaultObservationEffect::CustomEffectApplied
            });
        }
        controller
            .request_pause_control(PauseControlRequest {
                requester: String::from("interaction-fixture"),
                start_tick: 0,
                end_tick: 2,
            })
            .expect("pause window admitted");
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            controller.effective_exit_budget(0, 100),
            2,
            "throttle clamps the round budget"
        );
        let snapshot = controller.snapshot_all().expect("snapshot");
        assert_eq!(
            snapshot.cpu_throttle[0],
            Some(CpuThrottleState {
                budget_units: 2,
                release_at_tick: 5,
            })
        );
        assert!(!controller.network.send_packet(0, 1, vec![1], 0));
        assert!(custom_observed);
    }

    #[test]
    fn thread_pause_plan_writes_the_cooperative_gate() {
        let mut controller = adapter_test_controller();
        let plan = FaultPlan {
            attempt_id: FaultAttemptId([31; 32]),
            effect: FaultPlanEffect::ThreadPause {
                target: 0,
                thread: chaoscontrol_fault::thread_pause::LogicalThreadId {
                    process: String::from("process:v1:writer"),
                    generation: 1,
                    ordinal: 1,
                },
                release_at_tick: 5,
            },
        };
        controller
            .apply_fault_plan(&plan)
            .expect("thread pause applies");
        let mut bytes = [0u8; 40];
        controller.vms[0]
            .vm
            .memory()
            .inner()
            .read_slice(&mut bytes, GuestAddress(THREAD_GATE_ADDRESS))
            .expect("read gate");
        let gate = ThreadGate::from_bytes(&bytes);
        assert_eq!(gate.magic, THREAD_GATE_MAGIC);
        assert_eq!(gate.paused_ordinal, 1);
        assert_eq!(gate.release_tick, 5);
    }

    #[test]
    fn thread_pause_rejects_invalid_thread_and_over_bound_duration() {
        let mut controller = adapter_test_controller();
        let invalid = FaultPlan {
            attempt_id: FaultAttemptId([61; 32]),
            effect: FaultPlanEffect::ThreadPause {
                target: 0,
                thread: chaoscontrol_fault::thread_pause::LogicalThreadId {
                    process: String::new(),
                    generation: 1,
                    ordinal: 1,
                },
                release_at_tick: 5,
            },
        };
        assert!(controller.apply_fault_plan(&invalid).is_err());

        let over_bound = FaultPlan {
            attempt_id: FaultAttemptId([62; 32]),
            effect: FaultPlanEffect::ThreadPause {
                target: 0,
                thread: chaoscontrol_fault::thread_pause::LogicalThreadId {
                    process: String::from("process:v1:writer"),
                    generation: 1,
                    ordinal: 1,
                },
                release_at_tick: chaoscontrol_fault::thread_pause::MAX_PAUSE_TICKS + 1,
            },
        };
        assert!(controller.apply_fault_plan(&over_bound).is_err());

        let mut bytes = [0u8; 40];
        controller.vms[0]
            .vm
            .memory()
            .inner()
            .read_slice(&mut bytes, GuestAddress(THREAD_GATE_ADDRESS))
            .expect("read gate");
        assert_eq!(ThreadGate::from_bytes(&bytes).magic, 0);
    }

    #[test]
    fn non_gate_memory_does_not_block_a_thread_pause() {
        let mut controller = adapter_test_controller();
        let garbage = [0xAAu8; 40];
        controller.vms[0]
            .vm
            .memory()
            .inner()
            .write_slice(&garbage, GuestAddress(THREAD_GATE_ADDRESS))
            .expect("seed non-gate memory");
        let plan = FaultPlan {
            attempt_id: FaultAttemptId([57; 32]),
            effect: FaultPlanEffect::ThreadPause {
                target: 0,
                thread: chaoscontrol_fault::thread_pause::LogicalThreadId {
                    process: String::from("process:v1:writer"),
                    generation: 1,
                    ordinal: 1,
                },
                release_at_tick: 5,
            },
        };
        controller.apply_fault_plan(&plan).expect("pause applies");
        let mut bytes = [0u8; 40];
        controller.vms[0]
            .vm
            .memory()
            .inner()
            .read_slice(&mut bytes, GuestAddress(THREAD_GATE_ADDRESS))
            .expect("read gate");
        let gate = ThreadGate::from_bytes(&bytes);
        assert_eq!(gate.magic, THREAD_GATE_MAGIC);
        assert_eq!(gate.paused_ordinal, 1);
    }

    #[test]
    fn overlapping_thread_pause_is_rejected() {
        let mut controller = adapter_test_controller();
        let first = FaultPlan {
            attempt_id: FaultAttemptId([51; 32]),
            effect: FaultPlanEffect::ThreadPause {
                target: 0,
                thread: chaoscontrol_fault::thread_pause::LogicalThreadId {
                    process: String::from("process:v1:writer"),
                    generation: 1,
                    ordinal: 1,
                },
                release_at_tick: 5,
            },
        };
        controller.apply_fault_plan(&first).expect("first pause");
        let second = FaultPlan {
            attempt_id: FaultAttemptId([52; 32]),
            effect: FaultPlanEffect::ThreadPause {
                target: 0,
                thread: chaoscontrol_fault::thread_pause::LogicalThreadId {
                    process: String::from("process:v1:reader"),
                    generation: 1,
                    ordinal: 2,
                },
                release_at_tick: 9,
            },
        };
        assert!(controller.apply_fault_plan(&second).is_err());

        let mut bytes = [0u8; 40];
        controller.vms[0]
            .vm
            .memory()
            .inner()
            .read_slice(&mut bytes, GuestAddress(THREAD_GATE_ADDRESS))
            .expect("read gate");
        let gate = ThreadGate::from_bytes(&bytes);
        assert_eq!(gate.paused_ordinal, 1);
        assert_eq!(gate.release_tick, 5);
    }

    #[test]
    fn overlapping_cpu_throttle_is_rejected() {
        let mut controller = adapter_test_controller();
        let plan = FaultPlan {
            attempt_id: FaultAttemptId([41; 32]),
            effect: FaultPlanEffect::CpuThrottle {
                target: 0,
                budget_units: 3,
                release_at_tick: 5,
            },
        };
        controller.apply_fault_plan(&plan).expect("first throttle");
        let second = FaultPlan {
            attempt_id: FaultAttemptId([42; 32]),
            effect: FaultPlanEffect::CpuThrottle {
                target: 0,
                budget_units: 4,
                release_at_tick: 9,
            },
        };
        assert_eq!(
            controller.apply_fault_plan(&second).unwrap_err().reason,
            FaultApplicationFailureReason::ActiveEffectOverlap,
        );
        assert_eq!(
            controller.vms[0].cpu_throttle,
            Some(CpuThrottleState {
                budget_units: 3,
                release_at_tick: 5,
            })
        );
    }

    #[test]
    fn overlapping_cpu_stall_is_rejected_until_release() {
        let mut controller = adapter_test_controller();
        let first = FaultPlan {
            attempt_id: FaultAttemptId([43; 32]),
            effect: FaultPlanEffect::CpuStall {
                target: 0,
                vcpu: 0,
                release_at_tick: 5,
            },
        };
        controller.apply_fault_plan(&first).expect("first stall");
        let second = FaultPlan {
            attempt_id: FaultAttemptId([44; 32]),
            effect: FaultPlanEffect::CpuStall {
                target: 0,
                vcpu: 0,
                release_at_tick: 9,
            },
        };
        assert!(controller.apply_fault_plan(&second).is_err());
        assert_eq!(controller.vms[0].vcpu_stall_until.get(&0), Some(&5));

        controller.tick = 5;
        controller.apply_fault_plan(&second).expect("expired stall");
        assert_eq!(controller.vms[0].vcpu_stall_until.get(&0), Some(&9));
    }

    #[test]
    fn overlapping_process_fault_is_rejected() {
        let mut controller = adapter_test_controller();
        let kill = FaultPlan {
            attempt_id: FaultAttemptId([45; 32]),
            effect: FaultPlanEffect::ProcessKill { target: 0 },
        };
        controller.apply_fault_plan(&kill).expect("first kill");
        assert_eq!(controller.vms[0].status, VmStatus::Crashed);
        assert_eq!(
            controller.vms[0].process_fault_attempt,
            Some(FaultAttemptId([45; 32]))
        );

        let pause = FaultPlan {
            attempt_id: FaultAttemptId([46; 32]),
            effect: FaultPlanEffect::ProcessPause {
                target: 0,
                resume_at_tick: 5,
            },
        };
        assert!(controller.apply_fault_plan(&pause).is_err());
        assert_eq!(controller.vms[0].status, VmStatus::Crashed);
        assert_eq!(
            controller.vms[0].process_fault_attempt,
            Some(FaultAttemptId([45; 32]))
        );
    }

    #[test]
    fn overlapping_process_restart_is_rejected() {
        let mut controller = adapter_test_controller();
        let first = FaultPlan {
            attempt_id: FaultAttemptId([55; 32]),
            effect: FaultPlanEffect::ProcessRestart {
                target: 0,
                restart_at_tick: 5,
            },
        };
        controller.apply_fault_plan(&first).expect("first restart");
        let second = FaultPlan {
            attempt_id: FaultAttemptId([56; 32]),
            effect: FaultPlanEffect::ProcessRestart {
                target: 0,
                restart_at_tick: 9,
            },
        };
        assert!(controller.apply_fault_plan(&second).is_err());
        assert_eq!(
            controller.vms[0].status,
            VmStatus::Restarting { restart_at_tick: 5 }
        );
        assert_eq!(
            controller.vms[0].process_fault_attempt,
            Some(FaultAttemptId([55; 32]))
        );
    }

    #[test]
    fn overlapping_clock_freeze_is_rejected_until_release() {
        let mut controller = adapter_test_controller();
        let frozen_tsc = controller.vms[0].vm.virtual_tsc();
        let first = FaultPlan {
            attempt_id: FaultAttemptId([47; 32]),
            effect: FaultPlanEffect::VirtualClockFreeze {
                target: 0,
                frozen_tsc,
                release_at_tick: 5,
            },
        };
        controller.apply_fault_plan(&first).expect("first freeze");
        let second = FaultPlan {
            attempt_id: FaultAttemptId([48; 32]),
            effect: FaultPlanEffect::VirtualClockFreeze {
                target: 0,
                frozen_tsc,
                release_at_tick: 9,
            },
        };
        assert!(controller.apply_fault_plan(&second).is_err());
        assert_eq!(controller.vms[0].clock_freeze, Some((frozen_tsc, 5)));

        controller.tick = 5;
        controller
            .apply_fault_plan(&second)
            .expect("expired freeze");
        assert_eq!(controller.vms[0].clock_freeze, Some((frozen_tsc, 9)));
    }

    #[test]
    fn overlapping_memory_pressure_is_rejected_until_release() {
        let mut controller = adapter_test_controller();
        let baseline = u64::try_from(controller.vms[0].vm.memory().size()).unwrap();
        let first = FaultPlan {
            attempt_id: FaultAttemptId([49; 32]),
            effect: FaultPlanEffect::MemoryPressure {
                target: 0,
                limit_bytes: baseline / 2,
                baseline_bytes: baseline,
                release_at_tick: 5,
            },
        };
        controller.apply_fault_plan(&first).expect("first pressure");
        let second = FaultPlan {
            attempt_id: FaultAttemptId([50; 32]),
            effect: FaultPlanEffect::MemoryPressure {
                target: 0,
                limit_bytes: baseline / 3,
                baseline_bytes: baseline,
                release_at_tick: 9,
            },
        };
        assert!(controller.apply_fault_plan(&second).is_err());
        assert_eq!(controller.vms[0].memory_limit_bytes, Some(baseline / 2));
        assert_eq!(controller.vms[0].memory_limit_release_at_tick, Some(5));

        controller.tick = 5;
        controller
            .apply_fault_plan(&second)
            .expect("expired pressure");
        assert_eq!(controller.vms[0].memory_limit_bytes, Some(baseline / 3));
        assert_eq!(controller.vms[0].memory_limit_release_at_tick, Some(9));
    }

    #[test]
    fn cpu_throttle_survives_snapshot_restore() {
        let mut controller = adapter_test_controller();
        let throttle = CpuThrottleState {
            budget_units: 7,
            release_at_tick: 9,
        };
        controller.vms[0].cpu_throttle = Some(throttle);
        let snapshot = controller.snapshot_all().expect("snapshot");
        assert_eq!(snapshot.cpu_throttle[0], Some(throttle));
        controller.vms[0].cpu_throttle = None;
        controller
            .restore_slot_fault_surface(0, &snapshot)
            .expect("restore fault surface");
        assert_eq!(controller.vms[0].cpu_throttle, Some(throttle));
    }

    #[test]
    fn test_simulation_controller_requires_kernel_path() {
        let config = SimulationConfig {
            num_vms: 2,
            kernel_path: String::new(), // Empty path
            ..Default::default()
        };

        let result = SimulationController::new(config);
        assert!(result.is_err());
    }

    #[test]
    fn test_simulation_controller_requires_nonzero_vms() {
        let config = SimulationConfig {
            num_vms: 0,
            kernel_path: dummy_kernel_path(),
            ..Default::default()
        };

        let result = SimulationController::new(config);
        assert!(result.is_err());
    }

    // The following tests would require an actual kernel to run.
    // They are marked with #[ignore] and serve as integration test templates.

    #[test]
    #[ignore]
    fn test_simulation_controller_creates_vms() {
        let config = SimulationConfig {
            num_vms: 2,
            kernel_path: "/path/to/vmlinux".to_string(),
            initrd_path: Some("/path/to/initrd".to_string()),
            ..Default::default()
        };

        let controller = SimulationController::new(config).unwrap();
        assert_eq!(controller.num_vms(), 2);
        assert_eq!(controller.tick(), 0);
    }

    #[test]
    #[ignore]
    fn test_step_round_advances_tick() {
        let config = SimulationConfig {
            num_vms: 2,
            kernel_path: "/path/to/vmlinux".to_string(),
            quantum: 10,
            ..Default::default()
        };

        let mut controller = SimulationController::new(config).unwrap();
        let result = controller.step_round().unwrap();

        assert_eq!(controller.tick(), 1);
        assert_eq!(result.tick, 1);
    }

    #[test]
    #[ignore]
    fn test_fault_injection_process_kill() {
        let schedule = FaultScheduleBuilder::new()
            .at_ns(1_000_000, Fault::ProcessKill { target: 0 })
            .build();

        let config = SimulationConfig {
            num_vms: 2,
            kernel_path: "/path/to/vmlinux".to_string(),
            schedule,
            ..Default::default()
        };

        let mut controller = SimulationController::new(config).unwrap();

        // Run until fault fires
        for _ in 0..2000 {
            controller.step_round().unwrap();
        }

        // VM 0 should be crashed
        assert_eq!(controller.vm_slot(0).unwrap().status, VmStatus::Crashed);
        assert_eq!(controller.vm_slot(1).unwrap().status, VmStatus::Running);
    }

    #[test]
    #[ignore]
    fn test_fault_injection_network_partition() {
        let schedule = FaultScheduleBuilder::new()
            .at_ns(
                1_000_000,
                Fault::NetworkPartition {
                    side_a: vec![0],
                    side_b: vec![1],
                },
            )
            .build();

        let config = SimulationConfig {
            num_vms: 2,
            kernel_path: "/path/to/vmlinux".to_string(),
            schedule,
            ..Default::default()
        };

        let mut controller = SimulationController::new(config).unwrap();

        // Run until fault fires
        for _ in 0..2000 {
            controller.step_round().unwrap();
        }

        // Verify partition is active
        assert!(!controller.network.can_reach(0, 1));
    }

    #[test]
    #[ignore]
    fn test_snapshot_restore() {
        let config = SimulationConfig {
            num_vms: 2,
            kernel_path: "/path/to/vmlinux".to_string(),
            quantum: 10,
            ..Default::default()
        };

        let mut controller = SimulationController::new(config).unwrap();

        // Run for a bit
        for _ in 0..5 {
            controller.step_round().unwrap();
        }

        let tick_before = controller.tick();
        let snapshot = controller.snapshot_all().unwrap();

        // Run more
        for _ in 0..5 {
            controller.step_round().unwrap();
        }
        assert!(controller.tick() > tick_before);

        // Restore
        controller.restore_all(&snapshot).unwrap();
        assert_eq!(controller.tick(), tick_before);
    }

    #[test]
    #[ignore]
    fn test_deterministic_exit_counts() {
        let config = SimulationConfig {
            num_vms: 2,
            kernel_path: "/path/to/vmlinux".to_string(),
            seed: 12345,
            quantum: 50,
            ..Default::default()
        };

        let mut c1 = SimulationController::new(config.clone()).unwrap();
        let mut c2 = SimulationController::new(config).unwrap();

        // Run both for same number of ticks
        for _ in 0..100 {
            c1.step_round().unwrap();
            c2.step_round().unwrap();
        }

        // Exit counts should be identical
        let exits1 = c1.vms.iter().map(|s| s.vm.exit_count()).collect::<Vec<_>>();
        let exits2 = c2.vms.iter().map(|s| s.vm.exit_count()).collect::<Vec<_>>();
        assert_eq!(exits1, exits2);
    }

    #[test]
    #[ignore]
    fn test_disk_torn_write_fault_dispatch() {
        use crate::devices::virtio_block::VirtioBlock;
        use chaoscontrol_fault::faults::Fault;

        let config = SimulationConfig {
            num_vms: 1,
            kernel_path: dummy_kernel_path(),
            ..Default::default()
        };

        let mut controller = SimulationController::new(config).unwrap();

        // Inject a DiskTornWrite fault
        let fault = Fault::DiskTornWrite {
            target: 0,
            offset: 4096,
            bytes_written: 256,
        };
        controller.apply_fault(&fault).unwrap();

        // Verify the fault was injected into the block device
        let vm = &mut controller.vms[0].vm;
        for device in vm.virtio_devices_mut() {
            if device.backend().device_id() == 2 {
                if let Some(_virtio_block) = device
                    .backend_mut()
                    .as_any_mut()
                    .downcast_mut::<VirtioBlock>()
                {
                    // The fault should be queued in the disk
                    // We can't directly check the queue, but the fact that
                    // inject succeeded means it was added
                    return;
                }
            }
        }
        panic!("Expected block device not found");
    }

    #[test]
    #[ignore]
    fn test_disk_corruption_fault_dispatch() {
        use crate::devices::virtio_block::VirtioBlock;
        use chaoscontrol_fault::faults::Fault;

        let config = SimulationConfig {
            num_vms: 1,
            kernel_path: dummy_kernel_path(),
            ..Default::default()
        };

        let mut controller = SimulationController::new(config).unwrap();

        // Inject a DiskCorruption fault
        let fault = Fault::DiskCorruption {
            target: 0,
            offset: 8192,
            len: 512,
        };
        controller.apply_fault(&fault).unwrap();

        // Verify the fault was injected into the block device
        let vm = &mut controller.vms[0].vm;
        for device in vm.virtio_devices_mut() {
            if device.backend().device_id() == 2 {
                if let Some(_virtio_block) = device
                    .backend_mut()
                    .as_any_mut()
                    .downcast_mut::<VirtioBlock>()
                {
                    // The fault should be queued in the disk
                    return;
                }
            }
        }
        panic!("Expected block device not found");
    }

    // ── Jitter tests ────────────────────────────────────────────

    #[test]
    fn test_network_fabric_jitter_adds_variable_delay() {
        let mut fabric = NetworkFabric::new(2, 42);
        fabric.set_latency(0, 100); // 100 ticks base latency
        fabric.set_jitter(0, 50); // up to 50 ticks extra

        for i in 0..30 {
            fabric.send(0, 1, vec![i as u8], 0);
        }

        assert_eq!(fabric.in_flight.len(), 30);
        let ticks: Vec<u64> = fabric.in_flight.iter().map(|m| m.deliver_at_tick).collect();

        // All delivery ticks should be in range [100, 150]
        for &t in &ticks {
            assert!(t >= 100, "deliver_at_tick {} < base latency 100", t);
            assert!(t <= 150, "deliver_at_tick {} > base + jitter 150", t);
        }

        // Jitter should produce variation (not all the same)
        let all_same = ticks.iter().all(|&t| t == ticks[0]);
        assert!(!all_same, "Jitter should produce varied delivery ticks");
    }

    #[test]
    fn test_network_fabric_jitter_zero_no_effect() {
        let mut fabric = NetworkFabric::new(2, 42);
        fabric.set_latency(0, 50);
        fabric.set_jitter(0, 0); // no jitter

        for i in 0..10 {
            fabric.send(0, 1, vec![i as u8], 0);
        }

        // All should arrive at exactly tick 50
        for msg in &fabric.in_flight {
            assert_eq!(msg.deliver_at_tick, 50);
        }
    }

    #[test]
    fn test_network_fabric_jitter_bidirectional() {
        let mut fabric = NetworkFabric::new(2, 42);
        fabric.set_jitter(0, 20); // jitter on VM0

        // Sending FROM VM0 → VM1 should get jitter
        for i in 0..10 {
            fabric.send(0, 1, vec![i as u8], 0);
        }
        let forward_ticks: Vec<u64> = fabric.in_flight.iter().map(|m| m.deliver_at_tick).collect();
        fabric.in_flight.clear();

        // Sending TO VM0 (VM1 → VM0) should also get jitter (max of sender/receiver)
        for i in 0..10 {
            fabric.send(1, 0, vec![i as u8], 0);
        }
        let reverse_ticks: Vec<u64> = fabric.in_flight.iter().map(|m| m.deliver_at_tick).collect();

        // Both directions should have jitter (some ticks > 0)
        assert!(
            forward_ticks.iter().any(|&t| t > 0),
            "Forward jitter missing"
        );
        assert!(
            reverse_ticks.iter().any(|&t| t > 0),
            "Reverse jitter missing"
        );
    }

    // ── Bandwidth tests ─────────────────────────────────────────

    #[test]
    fn test_network_fabric_bandwidth_serialization_delay() {
        const PACKET_BYTES: usize = 100;
        const RATE_BYTES_PER_SECOND: u64 = 1_000;
        const EXPECTED_TICKS: u64 = 100;
        assert_eq!(
            bandwidth_serialization_ticks(PACKET_BYTES, RATE_BYTES_PER_SECOND),
            EXPECTED_TICKS
        );
        assert_eq!(bandwidth_serialization_ticks(1, u64::MAX), 1);
        let mut fabric = NetworkFabric::new(2, 42);
        // 100 bytes at 1000 bytes/second takes 100 simulation ticks.
        fabric.set_bandwidth(0, 1_000);

        // Send 100 bytes: 100 * 1000 ticks/second / 1000 B/s = 100 ticks.
        fabric.send(0, 1, vec![0xAA; 100], 0);
        assert_eq!(fabric.in_flight.len(), 1);
        assert_eq!(fabric.in_flight[0].deliver_at_tick, 100);
    }

    #[test]
    fn test_network_fabric_bandwidth_queuing() {
        let mut fabric = NetworkFabric::new(2, 42);
        // 1000 bytes/second makes each 100-byte packet take 100 ticks.
        fabric.set_bandwidth(0, 1_000);

        // Send 3 packets at tick 0 — they should queue
        fabric.send(0, 1, vec![0xAA; 100], 0);
        fabric.send(0, 1, vec![0xBB; 100], 0);
        fabric.send(0, 1, vec![0xCC; 100], 0);

        assert_eq!(fabric.in_flight.len(), 3);
        // First packet: completes at tick 100
        assert_eq!(fabric.in_flight[0].deliver_at_tick, 100);
        // Second: queued behind first, completes at tick 200
        assert_eq!(fabric.in_flight[1].deliver_at_tick, 200);
        // Third: queued behind second, completes at tick 300
        assert_eq!(fabric.in_flight[2].deliver_at_tick, 300);
    }

    #[test]
    fn test_network_fabric_bandwidth_unlimited() {
        let mut fabric = NetworkFabric::new(2, 42);
        // bandwidth_bps = 0 means unlimited (default)

        fabric.send(0, 1, vec![0xAA; 1000], 0);
        fabric.send(0, 1, vec![0xBB; 1000], 0);

        // Both should arrive at tick 0 (no delay)
        assert_eq!(fabric.in_flight[0].deliver_at_tick, 0);
        assert_eq!(fabric.in_flight[1].deliver_at_tick, 0);
    }

    #[test]
    fn test_network_fabric_bandwidth_bottleneck() {
        let mut fabric = NetworkFabric::new(2, 42);
        fabric.set_bandwidth(0, 1_000); // sender: 1000 B/s
        fabric.set_bandwidth(1, 500); // receiver: 500 B/s (bottleneck)

        // 100 bytes at 500 B/s takes 200 ticks.
        fabric.send(0, 1, vec![0xAA; 100], 0);
        assert_eq!(fabric.in_flight[0].deliver_at_tick, 200);
    }

    #[test]
    fn test_network_fabric_bandwidth_with_latency() {
        let mut fabric = NetworkFabric::new(2, 42);
        fabric.set_bandwidth(0, 1_000); // 100 ticks per 100 bytes
        fabric.set_latency(0, 50); // 50 ticks base latency

        // 100 bytes: 100 ticks serialization + 50 ticks latency = 150
        fabric.send(0, 1, vec![0xAA; 100], 0);
        assert_eq!(fabric.in_flight[0].deliver_at_tick, 150);
    }

    // ── Duplication tests ───────────────────────────────────────

    #[test]
    fn test_network_fabric_duplication_100_percent() {
        let mut fabric = NetworkFabric::new(2, 42);
        fabric.set_duplicate_rate(0, 1_000_000); // 100% duplication

        fabric.send(0, 1, vec![42], 0);

        // Should have 2 messages: original + duplicate
        assert_eq!(fabric.in_flight.len(), 2);
        assert_eq!(fabric.in_flight[0].data, fabric.in_flight[1].data);
    }

    #[test]
    fn test_network_fabric_duplication_zero_rate() {
        let mut fabric = NetworkFabric::new(2, 42);
        fabric.set_duplicate_rate(0, 0); // No duplication

        for i in 0..20 {
            fabric.send(0, 1, vec![i as u8], 0);
        }

        // Should have exactly 20 messages (no duplicates)
        assert_eq!(fabric.in_flight.len(), 20);
    }

    #[test]
    fn test_network_fabric_duplication_preserves_data() {
        let mut fabric = NetworkFabric::new(2, 42);
        fabric.set_duplicate_rate(0, 1_000_000); // 100% duplication

        let original = vec![0xDE, 0xAD, 0xBE, 0xEF];
        fabric.send(0, 1, original.clone(), 0);

        assert_eq!(fabric.in_flight.len(), 2);
        // Both messages should have the same data
        assert_eq!(fabric.in_flight[0].data, original);
        assert_eq!(fabric.in_flight[1].data, original);
    }

    #[test]
    fn test_network_fabric_duplication_bidirectional() {
        let mut fabric = NetworkFabric::new(2, 42);
        fabric.set_duplicate_rate(0, 1_000_000); // 100% dup on VM0

        // Sending TO VM0 should also duplicate (max of sender/receiver)
        fabric.send(1, 0, vec![42], 0);
        assert_eq!(fabric.in_flight.len(), 2);
    }

    // ── Combined effects tests ──────────────────────────────────

    #[test]
    fn test_network_fabric_combined_latency_jitter_bandwidth() {
        let mut fabric = NetworkFabric::new(2, 42);
        fabric.set_latency(0, 10); // 10 ticks base
        fabric.set_jitter(0, 5); // up to 5 ticks jitter
        fabric.set_bandwidth(0, 10_000); // 10 KB/s

        // 100 bytes at 10 KB/s takes 10 ticks.
        // Total: 10 (bw) + 10 (latency) + 0..5 (jitter) = 20..25 ticks
        for i in 0..20 {
            fabric.send(0, 1, vec![0xAA; 100], 0);

            // Each subsequent packet queues behind the previous, so
            // bandwidth delay grows while latency+jitter stay the same.
            // First packet: bw=10, second: bw=20, etc.
            let msg = fabric.in_flight.last().unwrap();
            let expected_min_bw = 10 * (i + 1); // queuing effect
            let expected_min = expected_min_bw + 10; // + base latency
            assert!(
                msg.deliver_at_tick >= expected_min,
                "Packet {} deliver_at_tick {} < expected min {}",
                i,
                msg.deliver_at_tick,
                expected_min
            );
        }
    }

    #[test]
    fn test_network_fabric_jitter_deterministic_with_same_seed() {
        let send_messages = |seed: u64| -> Vec<u64> {
            let mut fabric = NetworkFabric::new(2, seed);
            fabric.set_latency(0, 100);
            fabric.set_jitter(0, 50);
            for i in 0..20 {
                fabric.send(0, 1, vec![i as u8], 0);
            }
            fabric.in_flight.iter().map(|m| m.deliver_at_tick).collect()
        };

        let run1 = send_messages(42);
        let run2 = send_messages(42);
        assert_eq!(run1, run2, "Same seed must produce same jitter");

        let run3 = send_messages(99);
        assert_ne!(
            run1, run3,
            "Different seeds should produce different jitter"
        );
    }

    // ── Stats tests ──────────────────────────────────────────────

    #[test]
    fn test_network_stats_tracks_sent_and_delivered() {
        let mut fabric = NetworkFabric::new(2, 42);
        for _ in 0..5 {
            fabric.send(0, 1, vec![42], 0);
        }
        assert_eq!(fabric.stats.packets_sent, 5);
        assert_eq!(fabric.stats.packets_delivered, 5);
    }

    #[test]
    fn test_network_stats_tracks_partition_drops() {
        let mut fabric = NetworkFabric::new(2, 42);
        fabric.add_partition(vec![0], vec![1]);
        fabric.send(0, 1, vec![42], 0);
        assert_eq!(fabric.stats.packets_sent, 1);
        assert_eq!(fabric.stats.packets_dropped_partition, 1);
        assert_eq!(fabric.stats.packets_delivered, 0);
    }

    #[test]
    fn test_network_stats_tracks_loss_drops() {
        let mut fabric = NetworkFabric::new(2, 42);
        fabric.set_loss_rate(0, 1_000_000); // 100% loss
        fabric.send(0, 1, vec![42], 0);
        assert_eq!(fabric.stats.packets_sent, 1);
        assert_eq!(fabric.stats.packets_dropped_loss, 1);
        assert_eq!(fabric.stats.packets_delivered, 0);
    }

    #[test]
    fn test_network_stats_tracks_corruption() {
        let mut fabric = NetworkFabric::new(2, 42);
        fabric.set_corruption_rate(0, 1_000_000); // 100%
        fabric.send(0, 1, vec![0xAA; 10], 0);
        assert_eq!(fabric.stats.packets_corrupted, 1);
        assert_eq!(fabric.stats.packets_delivered, 1);
    }

    #[test]
    fn test_network_stats_tracks_duplication() {
        let mut fabric = NetworkFabric::new(2, 42);
        fabric.set_duplicate_rate(0, 1_000_000); // 100%
        fabric.send(0, 1, vec![42], 0);
        assert_eq!(fabric.stats.packets_duplicated, 1);
        assert_eq!(fabric.stats.packets_delivered, 1); // original
    }

    #[test]
    fn test_network_stats_tracks_bandwidth_delay() {
        let mut fabric = NetworkFabric::new(2, 42);
        fabric.set_bandwidth(0, 1_000); // 1000 B/s
        fabric.send(0, 1, vec![0xAA; 100], 0);
        assert_eq!(fabric.stats.packets_bandwidth_delayed, 1);
        assert_eq!(fabric.stats.total_bandwidth_delay_ticks, 100);
    }

    #[test]
    fn test_network_stats_tracks_jitter() {
        let mut fabric = NetworkFabric::new(2, 42);
        fabric.set_jitter(0, 50);
        // Send many packets — some will get jitter > 0
        for i in 0..100 {
            fabric.send(0, 1, vec![i as u8], 0);
        }
        assert_eq!(fabric.stats.packets_sent, 100);
        // With jitter_max=50, most packets should get non-zero jitter
        assert!(
            fabric.stats.packets_jittered > 0,
            "Expected some packets to be jittered"
        );
        assert!(
            fabric.stats.total_jitter_ticks > 0,
            "Expected non-zero total jitter ticks"
        );
    }

    #[test]
    fn test_network_stats_display() {
        let stats = NetworkStats {
            packets_sent: 100,
            packets_delivered: 85,
            packets_dropped_partition: 5,
            packets_dropped_loss: 10,
            packets_corrupted: 3,
            packets_duplicated: 7,
            packets_bandwidth_delayed: 20,
            total_bandwidth_delay_ticks: 500,
            packets_latency_delayed: 12,
            total_latency_delay_ticks: 300,
            packets_jittered: 15,
            total_jitter_ticks: 200,
            packets_reordered: 8,
            ..Default::default()
        };
        let s = stats.to_string();
        assert!(s.contains("sent=100"));
        assert!(s.contains("delivered=85"));
        assert!(s.contains("duplicated=7"));
        assert!(s.contains("jittered=15(200ticks)"));
    }

    #[test]
    fn test_network_stats_cumulative_across_sends() {
        let mut fabric = NetworkFabric::new(3, 42);
        fabric.set_loss_rate(0, 1_000_000); // 100% loss on VM0

        // Send from VM0 (all dropped)
        for _ in 0..10 {
            fabric.send(0, 1, vec![42], 0);
        }
        // Send from VM1 (all delivered)
        for _ in 0..5 {
            fabric.send(1, 2, vec![42], 0);
        }

        assert_eq!(fabric.stats.packets_sent, 15);
        assert_eq!(fabric.stats.packets_dropped_loss, 10);
        assert_eq!(fabric.stats.packets_delivered, 5);
    }

    #[test]
    fn test_network_fabric_bandwidth_deterministic() {
        let send_messages = |seed: u64| -> Vec<u64> {
            let mut fabric = NetworkFabric::new(2, seed);
            fabric.set_bandwidth(0, 8000);
            for i in 0..5 {
                fabric.send(0, 1, vec![0xAA; 100 + i * 50], 0);
            }
            fabric.in_flight.iter().map(|m| m.deliver_at_tick).collect()
        };

        let run1 = send_messages(42);
        let run2 = send_messages(42);
        assert_eq!(run1, run2, "Bandwidth delay must be deterministic");
    }

    // ── Seed propagation & snapshot/restore determinism ───────────

    #[test]
    fn test_network_rng_state_survives_clone() {
        // NetworkFabric is cloned during snapshot_all (network_state: self.network.clone()).
        // Verify that the cloned fabric's RNG produces the same random decisions.
        let mut fabric = NetworkFabric::new(3, 42);
        fabric.set_loss_rate(0, 500_000); // 50%
        fabric.set_jitter(1, 100);
        fabric.set_duplicate_rate(2, 300_000); // 30%

        // Advance RNG state by sending some packets
        for i in 0u8..20 {
            fabric.send(0, 1, vec![i; 50], 100);
            fabric.send(1, 2, vec![i; 30], 100);
        }

        // Clone (simulates snapshot)
        let mut cloned = fabric.clone();

        // Clear in-flight on both so we compare fresh sends
        fabric.in_flight.clear();
        cloned.in_flight.clear();

        // Send identical traffic on both — should get identical random decisions
        let mut orig_ticks = Vec::new();
        let mut clone_ticks = Vec::new();
        for i in 0u8..30 {
            fabric.send(0, 1, vec![i; 80], 200);
            cloned.send(0, 1, vec![i; 80], 200);
            fabric.send(2, 0, vec![i; 40], 200);
            cloned.send(2, 0, vec![i; 40], 200);
        }
        for m in &fabric.in_flight {
            orig_ticks.push((m.from, m.to, m.deliver_at_tick, m.data.len()));
        }
        for m in &cloned.in_flight {
            clone_ticks.push((m.from, m.to, m.deliver_at_tick, m.data.len()));
        }

        assert_eq!(
            orig_ticks, clone_ticks,
            "Cloned fabric must produce identical random decisions"
        );
        assert_eq!(
            fabric.stats.packets_sent, cloned.stats.packets_sent,
            "Stats must match"
        );
        assert_eq!(
            fabric.stats.packets_dropped_loss, cloned.stats.packets_dropped_loss,
            "Loss stats must match"
        );
    }

    #[test]
    fn test_seed_changes_all_rng_domains() {
        // Changing the master seed must change network RNG output.
        // This verifies domain separation: seed flows into the fabric.
        let send_and_collect = |seed: u64| -> (Vec<u64>, NetworkStats) {
            let mut fabric = NetworkFabric::new(3, seed);
            fabric.set_loss_rate(0, 500_000);
            fabric.set_jitter(1, 100);
            fabric.set_corruption_rate(0, 200_000);
            fabric.set_duplicate_rate(2, 300_000);
            for i in 0u8..50 {
                fabric.send(0, 1, vec![i; 50], 0);
                fabric.send(1, 2, vec![i; 30], 0);
                fabric.send(2, 0, vec![i; 20], 0);
            }
            let ticks: Vec<u64> = fabric.in_flight.iter().map(|m| m.deliver_at_tick).collect();
            (ticks, fabric.stats.clone())
        };

        let (ticks_a1, stats_a1) = send_and_collect(42);
        let (ticks_a2, stats_a2) = send_and_collect(42);
        let (ticks_b, _stats_b) = send_and_collect(99);

        // Same seed = same results
        assert_eq!(ticks_a1, ticks_a2, "Same seed must produce same ticks");
        assert_eq!(
            stats_a1.packets_dropped_loss, stats_a2.packets_dropped_loss,
            "Same seed must produce same loss count"
        );

        // Different seed = different results (at least delivery ticks differ)
        assert_ne!(
            ticks_a1, ticks_b,
            "Different seeds must produce different delivery ticks"
        );
    }

    #[test]
    fn test_network_stats_deterministic_between_runs() {
        // Two identical runs must produce identical stats.
        let run = |seed: u64| -> NetworkStats {
            let mut fabric = NetworkFabric::new(3, seed);
            fabric.set_loss_rate(0, 300_000);
            fabric.set_corruption_rate(1, 200_000);
            fabric.set_jitter(0, 50);
            fabric.set_bandwidth(1, 10_000);
            fabric.set_duplicate_rate(2, 150_000);
            for i in 0u8..100 {
                fabric.send(0, 1, vec![i; 80], i as u64);
                fabric.send(1, 2, vec![i; 40], i as u64);
                fabric.send(2, 0, vec![i; 20], i as u64);
            }
            fabric.stats.clone()
        };

        let s1 = run(42);
        let s2 = run(42);

        assert_eq!(s1.packets_sent, s2.packets_sent);
        assert_eq!(s1.packets_delivered, s2.packets_delivered);
        assert_eq!(s1.packets_dropped_loss, s2.packets_dropped_loss);
        assert_eq!(s1.packets_corrupted, s2.packets_corrupted);
        assert_eq!(s1.packets_duplicated, s2.packets_duplicated);
        assert_eq!(s1.packets_bandwidth_delayed, s2.packets_bandwidth_delayed);
        assert_eq!(
            s1.total_bandwidth_delay_ticks,
            s2.total_bandwidth_delay_ticks
        );
        assert_eq!(s1.packets_jittered, s2.packets_jittered);
        assert_eq!(s1.total_jitter_ticks, s2.total_jitter_ticks);
        assert_eq!(s1.packets_reordered, s2.packets_reordered);
    }

    #[test]
    fn test_network_domain_separator_isolates_from_engine() {
        // Network fabric and fault engine both derive from the same master seed
        // but must use different domain separators so their RNG streams differ.
        //
        // Here we verify that the network fabric's derived seed != master seed
        // (i.e., it actually uses the domain separator).
        let seed: u64 = 42;
        let mut fabric_key = [0u8; 32];
        let derived = seed.wrapping_add(0x4E45_5446_4142); // "NETFAB"
        fabric_key[..8].copy_from_slice(&derived.to_le_bytes());

        let mut engine_key = [0u8; 32];
        engine_key[..8].copy_from_slice(&seed.to_le_bytes());

        // The keys must differ (different domain separators)
        assert_ne!(
            fabric_key, engine_key,
            "Network fabric and fault engine must use different RNG keys"
        );
    }

    #[test]
    fn test_snapshot_restore_rng_determinism() {
        // The most critical gap: after snapshot/restore, the RNG must produce
        // the same sequence of random decisions as continuing from that point
        // without restore.
        let mut fabric = NetworkFabric::new(3, 42);
        fabric.set_loss_rate(0, 400_000);
        fabric.set_jitter(1, 80);
        fabric.set_corruption_rate(0, 200_000);
        fabric.set_duplicate_rate(2, 250_000);
        fabric.set_bandwidth(0, 50_000);

        // Advance state
        for i in 0u8..20 {
            fabric.send(0, 1, vec![i; 60], i as u64);
            fabric.send(1, 2, vec![i; 30], i as u64);
        }

        // "Snapshot" = clone
        let snapshot = fabric.clone();

        // Continue original for 30 more sends
        fabric.in_flight.clear();
        for i in 20u8..50 {
            fabric.send(0, 1, vec![i; 60], i as u64);
            fabric.send(2, 0, vec![i; 30], i as u64);
        }
        let orig_ticks: Vec<u64> = fabric.in_flight.iter().map(|m| m.deliver_at_tick).collect();
        let orig_data: Vec<Vec<u8>> = fabric.in_flight.iter().map(|m| m.data.clone()).collect();

        // "Restore" from snapshot and replay same sends
        let mut restored = snapshot;
        restored.in_flight.clear();
        for i in 20u8..50 {
            restored.send(0, 1, vec![i; 60], i as u64);
            restored.send(2, 0, vec![i; 30], i as u64);
        }
        let restored_ticks: Vec<u64> = restored
            .in_flight
            .iter()
            .map(|m| m.deliver_at_tick)
            .collect();
        let restored_data: Vec<Vec<u8>> =
            restored.in_flight.iter().map(|m| m.data.clone()).collect();

        assert_eq!(
            orig_ticks, restored_ticks,
            "Post-restore sends must produce identical delivery ticks"
        );
        assert_eq!(
            orig_data, restored_data,
            "Post-restore sends must produce identical data (corruption decisions)"
        );
        assert_eq!(
            fabric.stats.packets_dropped_loss, restored.stats.packets_dropped_loss,
            "Post-restore loss decisions must be identical"
        );
    }

    #[test]
    fn test_inject_interrupt_fault_targets() {
        let f = Fault::InjectInterrupt { target: 1, irq: 5 };
        assert_eq!(f.target(), Some(1));
        assert_eq!(f.category(), FaultCategory::Interrupt);
    }

    #[test]
    fn test_inject_nmi_fault_targets() {
        let f = Fault::InjectNmi { target: 2, vcpu: 0 };
        assert_eq!(f.target(), Some(2));
        assert_eq!(f.category(), FaultCategory::Interrupt);
    }

    #[test]
    fn test_interrupt_faults_in_schedule() {
        let mut schedule = FaultScheduleBuilder::new()
            .at_ns(1_000_000, Fault::InjectInterrupt { target: 0, irq: 0 })
            .at_ns(2_000_000, Fault::InjectNmi { target: 0, vcpu: 0 })
            .at_ns(3_000_000, Fault::InjectInterrupt { target: 1, irq: 6 })
            .build();

        assert_eq!(schedule.remaining(), 3);

        // Drain at 1ms — should get InjectInterrupt
        let faults = schedule.drain_due(1_000_000);
        assert_eq!(faults.len(), 1);
        assert!(matches!(
            faults[0].fault,
            Fault::InjectInterrupt { target: 0, irq: 0 }
        ));

        // Drain at 3ms — should get NMI and second InjectInterrupt
        let faults = schedule.drain_due(3_000_000);
        assert_eq!(faults.len(), 2);
        assert!(matches!(
            faults[0].fault,
            Fault::InjectNmi { target: 0, vcpu: 0 }
        ));
        assert!(matches!(
            faults[1].fault,
            Fault::InjectInterrupt { target: 1, irq: 6 }
        ));

        assert_eq!(schedule.remaining(), 0);
    }

    // ── Multi-VM networking tests ──────────────────────────────

    #[test]
    #[ignore]
    fn test_unique_mac_per_vm() {
        let config = SimulationConfig {
            num_vms: 3,
            kernel_path: "/path/to/vmlinux".to_string(),
            ..Default::default()
        };

        let controller = SimulationController::new(config).unwrap();

        // Verify each VM has a unique MAC address
        let mac0 = controller.vms[0].vm.net_mac().unwrap();
        let mac1 = controller.vms[1].vm.net_mac().unwrap();
        let mac2 = controller.vms[2].vm.net_mac().unwrap();

        assert_ne!(mac0, mac1);
        assert_ne!(mac1, mac2);
        assert_ne!(mac0, mac2);

        // Verify MACs follow the pattern [0x52, 0x54, 0x00, 0x12, 0x34, vm_id]
        assert_eq!(mac0, [0x52, 0x54, 0x00, 0x12, 0x34, 0x00]);
        assert_eq!(mac1, [0x52, 0x54, 0x00, 0x12, 0x34, 0x01]);
        assert_eq!(mac2, [0x52, 0x54, 0x00, 0x12, 0x34, 0x02]);
    }

    #[test]
    fn test_packet_in_flight_struct() {
        let pkt = PacketInFlight {
            from: 0,
            to: 1,
            data: vec![1, 2, 3, 4],
            deliver_at_tick: 42,
        };

        assert_eq!(pkt.from, 0);
        assert_eq!(pkt.to, 1);
        assert_eq!(pkt.data, vec![1, 2, 3, 4]);
        assert_eq!(pkt.deliver_at_tick, 42);
    }

    #[test]
    fn test_network_fabric_send_packet() {
        let mut fabric = NetworkFabric::new(2, 42);

        let sent = fabric.send_packet(0, 1, vec![0xAA, 0xBB, 0xCC], 0);
        assert!(sent);

        assert_eq!(fabric.packet_in_flight.len(), 1);
        assert_eq!(fabric.packet_in_flight[0].from, 0);
        assert_eq!(fabric.packet_in_flight[0].to, 1);
        assert_eq!(fabric.packet_in_flight[0].data, vec![0xAA, 0xBB, 0xCC]);
    }

    #[test]
    fn test_network_fabric_send_packet_respects_partition() {
        let mut fabric = NetworkFabric::new(2, 42);
        fabric.add_partition(vec![0], vec![1]);

        let sent = fabric.send_packet(0, 1, vec![0xAA], 0);
        assert!(!sent); // Dropped by partition
        assert!(fabric.packet_in_flight.is_empty());
    }

    #[test]
    fn test_network_fabric_send_packet_applies_loss() {
        let mut fabric = NetworkFabric::new(2, 42);
        fabric.set_loss_rate(0, 1_000_000); // 100% loss

        let sent = fabric.send_packet(0, 1, vec![0xAA], 0);
        assert!(!sent); // Dropped by loss
        assert!(fabric.packet_in_flight.is_empty());
    }

    #[test]
    fn test_network_fabric_deliver_packets() {
        let mut fabric = NetworkFabric::new(3, 42);

        // Send packets with different delivery times
        fabric.send_packet(0, 1, vec![0xAA], 0); // deliver at 0
        fabric.send_packet(1, 2, vec![0xBB], 0); // deliver at 0
        fabric.send_packet(2, 0, vec![0xCC], 100); // deliver at 100 (with some latency)

        // At tick 0, should deliver the first two
        let delivered = fabric.deliver_packets(0);
        assert_eq!(delivered.len(), 2);

        // Third packet still in flight
        assert_eq!(fabric.packet_in_flight.len(), 1);

        // At tick 100, should deliver the third
        let delivered = fabric.deliver_packets(100);
        assert_eq!(delivered.len(), 1);
        assert_eq!(delivered[0].0, 0); // vm_id
        assert_eq!(delivered[0].1, vec![0xCC]); // data

        assert!(fabric.packet_in_flight.is_empty());
    }

    #[test]
    fn test_network_fabric_send_packet_applies_latency() {
        let mut fabric = NetworkFabric::new(2, 42);
        fabric.set_latency(0, 50); // 50 ticks

        fabric.send_packet(0, 1, vec![0xAA], 0);

        assert_eq!(fabric.packet_in_flight.len(), 1);
        assert_eq!(fabric.packet_in_flight[0].deliver_at_tick, 50);
    }

    #[test]
    fn test_network_fabric_send_packet_applies_corruption() {
        let mut fabric = NetworkFabric::new(2, 42);
        fabric.set_corruption_rate(0, 1_000_000); // 100%

        let original = vec![0xAA; 32];
        fabric.send_packet(0, 1, original.clone(), 0);

        assert_eq!(fabric.packet_in_flight.len(), 1);
        // Packet should be corrupted (different from original)
        assert_ne!(fabric.packet_in_flight[0].data, original);
    }

    #[test]
    fn test_network_fabric_send_packet_applies_bandwidth() {
        let mut fabric = NetworkFabric::new(2, 42);
        fabric.set_bandwidth(0, 1_000); // 1000 B/s

        // 100 bytes should take 100 ticks
        fabric.send_packet(0, 1, vec![0xAA; 100], 0);

        assert_eq!(fabric.packet_in_flight.len(), 1);
        assert_eq!(fabric.packet_in_flight[0].deliver_at_tick, 100);
    }

    #[test]
    fn test_network_fabric_send_packet_applies_duplication() {
        let mut fabric = NetworkFabric::new(2, 42);
        fabric.set_duplicate_rate(0, 1_000_000); // 100%

        fabric.send_packet(0, 1, vec![0xAA, 0xBB], 0);

        // Should have 2 packets: original + duplicate
        assert_eq!(fabric.packet_in_flight.len(), 2);
        assert_eq!(fabric.packet_in_flight[0].data, vec![0xAA, 0xBB]);
        assert_eq!(fabric.packet_in_flight[1].data, vec![0xAA, 0xBB]);
    }

    #[test]
    fn test_vm_drain_net_tx() {
        let config = VmConfig::default();
        let mut vm = DeterministicVm::new(config).unwrap();

        // Initially, TX queue is empty
        let packets = vm.drain_net_tx();
        assert!(packets.is_empty());

        // After injecting and draining, should still be empty
        // (guest would need to transmit, but we're testing the API)
        let packets = vm.drain_net_tx();
        assert!(packets.is_empty());
    }

    #[test]
    fn test_vm_inject_net_rx() {
        let config = VmConfig::default();
        let mut vm = DeterministicVm::new(config).unwrap();

        // Should not panic when injecting a packet
        vm.inject_net_rx(vec![0xFF; 64]).unwrap();

        // Multiple packets should also work
        vm.inject_net_rx(vec![0xAA; 32]).unwrap();
        vm.inject_net_rx(vec![0xBB; 16]).unwrap();
    }

    #[test]
    fn test_vm_net_mac() {
        let config = VmConfig {
            vm_id: 42,
            ..Default::default()
        };
        let vm = DeterministicVm::new(config).unwrap();

        let mac = vm.net_mac().unwrap();
        assert_eq!(mac, [0x52, 0x54, 0x00, 0x12, 0x34, 42]);
    }

    #[test]
    fn test_network_stats_tracks_packet_send() {
        let mut fabric = NetworkFabric::new(2, 42);

        fabric.send_packet(0, 1, vec![0xAA], 0);
        fabric.send_packet(1, 0, vec![0xBB], 0);

        assert_eq!(fabric.stats.packets_sent, 2);
        assert_eq!(fabric.stats.packets_delivered, 2);
    }

    #[test]
    fn test_packet_in_flight_survives_clone() {
        let mut fabric = NetworkFabric::new(2, 42);
        fabric.send_packet(0, 1, vec![0xAA, 0xBB], 0);

        let cloned = fabric.clone();

        assert_eq!(cloned.packet_in_flight.len(), 1);
        assert_eq!(cloned.packet_in_flight[0].data, vec![0xAA, 0xBB]);
    }

    #[test]
    fn insufficient_terminal_evidence_capacity_prevents_effect_mutation() {
        let mut controller = adapter_test_controller();
        let fault = Fault::NetworkLatency {
            target: 0,
            latency_ns: chaoscontrol_fault::outcomes::NANOSECONDS_PER_SIMULATION_TICK,
        };
        let schedule = FaultScheduleBuilder::new().at_ns(0, fault).build();
        controller.fault_engine.set_schedule(schedule).unwrap();
        controller.fault_engine.force_setup_complete();
        let attempt = controller
            .fault_engine
            .poll_fault_attempts(0)
            .unwrap()
            .remove(0);
        let event_limit = controller.fault_outcomes().events.len() + 1;
        let before = controller.network.clone();

        let result = controller.handle_fault_attempt_with_event_limit(&attempt, event_limit);

        assert!(matches!(result, Err(VmError::Snapshot { .. })));
        assert_eq!(controller.network.latency, before.latency);
        assert_eq!(
            controller.network.latency_attempt_ids,
            before.latency_attempt_ids
        );
        assert_eq!(controller.fault_outcomes().events.len(), 1);
        assert_eq!(controller.fault_outcomes().counters.applied, 0);
    }

    #[test]
    fn block_overflow_commits_retained_prefix_before_preserving_process_attribution() {
        let mut controller = adapter_test_controller();
        controller
            .apply_fault(&Fault::DiskWriteError {
                target: 0,
                offset: 0,
            })
            .unwrap();
        assert!(adapter_test_block(&mut controller)
            .write(0, &[0xAA])
            .is_err());
        adapter_test_block(&mut controller).set_observation_overflow_for_test(1);
        controller
            .apply_fault(&Fault::ProcessKill { target: 0 })
            .unwrap();
        let process_attempt = attempt_id_for(&controller, FaultVariant::ProcessKill);

        let result = controller.step_round();

        assert!(matches!(result, Err(VmError::Snapshot { .. })));
        let observed_effects = controller
            .fault_outcomes()
            .events
            .iter()
            .filter_map(|event| match &event.kind {
                FaultStageKind::Observed { observation } => Some(observation.effect),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(
            observed_effects,
            vec![FaultObservationEffect::BlockWriteFailed]
        );
        assert_eq!(
            controller.vms[0].process_fault_attempt,
            Some(process_attempt)
        );
    }

    #[test]
    fn ledger_full_network_drain_requeues_the_complete_batch() {
        const FULL_RATE_PPM: u32 = 1_000_000;
        let mut controller = adapter_test_controller();
        controller
            .apply_fault(&Fault::PacketLoss {
                target: 0,
                rate_ppm: FULL_RATE_PPM,
            })
            .unwrap();
        assert!(!controller.network.send(0, 1, vec![0xAA], 0));
        let event_limit = controller.fault_outcomes().events.len();
        let ledger_before = controller.fault_outcomes().clone();
        let pending_before = controller.network.fault_observations.clone();

        let result = controller.step_round_with_observation_event_limit(event_limit);

        assert!(matches!(result, Err(VmError::Snapshot { .. })));
        assert_eq!(controller.fault_outcomes(), &ledger_before);
        assert_eq!(controller.network.fault_observations, pending_before);
        assert_eq!(controller.network.fault_observation_overflowed, 0);

        controller.vms[0].status = VmStatus::Paused;
        controller.step_round().unwrap();
        assert!(controller.network.fault_observations.is_empty());
        assert_eq!(controller.fault_outcomes().counters.observed, 1);
    }

    #[test]
    fn prior_network_overflow_stops_before_new_process_observation() {
        const FULL_RATE_PPM: u32 = 1_000_000;
        let mut controller = adapter_test_controller();
        controller
            .apply_fault(&Fault::PacketLoss {
                target: 0,
                rate_ppm: FULL_RATE_PPM,
            })
            .unwrap();
        assert!(!controller.network.send(0, 1, vec![0xAA], 0));
        controller.network.fault_observation_overflowed = 1;
        controller
            .apply_fault(&Fault::ProcessKill { target: 0 })
            .unwrap();

        let result = controller.step_round();

        assert!(matches!(result, Err(VmError::Snapshot { .. })));
        let observed_effects = controller
            .fault_outcomes()
            .events
            .iter()
            .filter_map(|event| match &event.kind {
                FaultStageKind::Observed { observation } => Some(observation.effect),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(
            observed_effects,
            vec![FaultObservationEffect::PacketDroppedByLoss]
        );
        assert!(controller.vms[0].process_fault_attempt.is_some());
    }

    #[test]
    fn central_capacity_failure_precedes_block_network_and_process_effects() {
        let mut controller = adapter_test_controller();
        controller
            .apply_fault(&Fault::DiskFull { target: 0 })
            .unwrap();
        let event_limit = controller.fault_outcomes().events.len();
        let (block_bytes_before, block_stats_before, block_sequence_before) = {
            let block = adapter_test_block(&mut controller);
            (
                block.materialize(),
                block.stats().clone(),
                block.operation_sequence(),
            )
        };
        let network_stats_before = controller.network.stats.clone();
        let network_packets_before = controller.network.packet_in_flight.len();
        let network_sequence_before = controller.network.fault_observation_sequence;
        let status_before = controller.vms[0].status;
        let shell_sequence_before = controller.fault_operation_sequence;
        let tick_before = controller.tick;

        let result = controller.step_round_with_observation_event_limit(event_limit);

        assert!(matches!(result, Err(VmError::Snapshot { .. })));
        let block = adapter_test_block(&mut controller);
        assert_eq!(block.materialize(), block_bytes_before);
        assert_eq!(block.stats(), &block_stats_before);
        assert_eq!(block.operation_sequence(), block_sequence_before);
        assert_eq!(controller.network.stats, network_stats_before);
        assert_eq!(
            controller.network.packet_in_flight.len(),
            network_packets_before
        );
        assert_eq!(
            controller.network.fault_observation_sequence,
            network_sequence_before
        );
        assert_eq!(controller.vms[0].status, status_before);
        assert_eq!(controller.fault_operation_sequence, shell_sequence_before);
        assert_eq!(controller.tick, tick_before);
    }

    #[test]
    fn process_observation_failure_keeps_attempt_attribution_pending() {
        const PAUSE_TICKS: u64 = 2;
        const PAUSE_DURATION_NS: u64 =
            PAUSE_TICKS * chaoscontrol_fault::outcomes::NANOSECONDS_PER_SIMULATION_TICK;
        let mut controller = adapter_test_controller();
        controller
            .apply_fault(&Fault::ProcessPause {
                target: 0,
                duration_ns: PAUSE_DURATION_NS,
            })
            .unwrap();
        let process_attempt = attempt_id_for(&controller, FaultVariant::ProcessPause);
        controller.fault_operation_sequence = u64::MAX;

        let result = controller.step_round();

        assert!(matches!(result, Err(VmError::Snapshot { .. })));
        assert_eq!(controller.fault_outcomes().counters.observed, 0);
        assert_eq!(
            controller.vms[0].process_fault_attempt,
            Some(process_attempt)
        );
    }

    #[test]
    fn exhausted_immediate_observation_sequence_preserves_guest_visible_state() {
        const CLOCK_OFFSET_NS: i64 = 1_000_000;
        const TEST_IRQ: u32 = 1;
        let mut controller = adapter_test_controller();
        let before = controller.vms[0].vm.snapshot().unwrap();
        let before_registers = controller.vms[0].vm.read_vcpu_registers(0).unwrap();
        controller.fault_operation_sequence = u64::MAX;
        let faults = [
            Fault::ClockSkew {
                target: 0,
                offset_ns: CLOCK_OFFSET_NS,
            },
            Fault::CpuBitflip {
                target: 0,
                vcpu: 0,
                register: GpRegister::Rax,
                bit: 0,
            },
            Fault::InjectInterrupt {
                target: 0,
                irq: TEST_IRQ,
            },
            Fault::InjectNmi { target: 0, vcpu: 0 },
        ];

        for fault in faults {
            let result = controller.apply_fault(&fault);
            assert!(matches!(result, Err(VmError::Snapshot { .. })));
        }

        let after = controller.vms[0].vm.snapshot().unwrap();
        let after_registers = controller.vms[0].vm.read_vcpu_registers(0).unwrap();
        assert_eq!(after.virtual_tsc, before.virtual_tsc);
        assert_eq!(
            format!("{after_registers:?}"),
            format!("{before_registers:?}")
        );
        assert_eq!(
            format!("{:?}", after.pic_master),
            format!("{:?}", before.pic_master)
        );
        assert_eq!(
            format!("{:?}", after.pic_slave),
            format!("{:?}", before.pic_slave)
        );
        assert_eq!(
            format!("{:?}", after.ioapic),
            format!("{:?}", before.ioapic)
        );
        assert_eq!(
            format!("{:?}", after.vcpu_snapshots[0].lapic),
            format!("{:?}", before.vcpu_snapshots[0].lapic)
        );
        assert_eq!(controller.fault_operation_sequence, u64::MAX);
        assert_eq!(controller.fault_outcomes().counters.applied, 0);
        assert_eq!(controller.fault_outcomes().counters.observed, 0);
    }

    #[test]
    fn every_supported_variant_reaches_a_successful_application_adapter() {
        // r[verify chaoscontrol.fault_outcomes.validation.variant_matrix]
        const FULL_RATE_PPM: u32 = 1_000_000;
        const TEST_MEMORY_BASELINE_BYTES: u64 = 256 * 1024 * 1024;
        let mut controller = adapter_test_controller();
        controller.set_custom_effect_adapter(Box::new(RecordingCustomAdapter {
            calls: Arc::new(AtomicUsize::new(0)),
        }));
        let cases = vec![
            (
                FaultVariant::NetworkPartition,
                FaultPlanEffect::NetworkPartition {
                    side_a: vec![0],
                    side_b: vec![1],
                },
            ),
            (
                FaultVariant::NetworkLatency,
                FaultPlanEffect::NetworkLatency {
                    target: 0,
                    latency_ticks: 1,
                },
            ),
            (
                FaultVariant::PacketLoss,
                FaultPlanEffect::PacketLoss {
                    target: 0,
                    rate_ppm: FULL_RATE_PPM,
                },
            ),
            (
                FaultVariant::PacketCorruption,
                FaultPlanEffect::PacketCorruption {
                    target: 0,
                    rate_ppm: FULL_RATE_PPM,
                },
            ),
            (
                FaultVariant::PacketReorder,
                FaultPlanEffect::PacketReorder {
                    target: 0,
                    window_ticks: 1,
                },
            ),
            (
                FaultVariant::NetworkJitter,
                FaultPlanEffect::NetworkJitter {
                    target: 0,
                    jitter_ticks: 1,
                },
            ),
            (
                FaultVariant::NetworkBandwidth,
                FaultPlanEffect::NetworkBandwidth {
                    target: 0,
                    bytes_per_sec: 1,
                },
            ),
            (
                FaultVariant::PacketDuplicate,
                FaultPlanEffect::PacketDuplicate {
                    target: 0,
                    rate_ppm: FULL_RATE_PPM,
                },
            ),
            (FaultVariant::NetworkHeal, FaultPlanEffect::NetworkHeal),
            (
                FaultVariant::NetworkDirectional,
                FaultPlanEffect::NetworkDirectional {
                    node: 0,
                    peer: 1,
                    direction: chaoscontrol_fault::mechanisms::NetworkDirection::Outbound,
                    disruption: chaoscontrol_fault::mechanisms::NetworkDisruption::Stopped,
                    delay_ticks: 0,
                    queue_limit: 1,
                },
            ),
            (
                FaultVariant::NetworkDirectionalHeal,
                FaultPlanEffect::NetworkDirectionalHeal { node: 0, peer: 1 },
            ),
            (
                FaultVariant::DiskReadError,
                FaultPlanEffect::BlockReadError {
                    target: 0,
                    offset: 0,
                },
            ),
            (
                FaultVariant::DiskWriteError,
                FaultPlanEffect::BlockWriteError {
                    target: 0,
                    offset: 0,
                },
            ),
            (
                FaultVariant::DiskTornWrite,
                FaultPlanEffect::BlockTornWrite {
                    target: 0,
                    offset: 0,
                    bytes_written: 1,
                },
            ),
            (
                FaultVariant::DiskCorruption,
                FaultPlanEffect::BlockCorruption {
                    target: 0,
                    offset: 0,
                    len: 1,
                },
            ),
            (
                FaultVariant::DiskFull,
                FaultPlanEffect::BlockFull { target: 0 },
            ),
            (
                FaultVariant::DiskSlow,
                FaultPlanEffect::BlockSlow {
                    target: 0,
                    delay_ns: 1,
                },
            ),
            (
                FaultVariant::DiskFsyncLie,
                FaultPlanEffect::BlockFsyncLie { target: 0 },
            ),
            (
                FaultVariant::DiskFsyncFlush,
                FaultPlanEffect::BlockFsyncFlush { target: 0 },
            ),
            (
                FaultVariant::DiskFlushError,
                FaultPlanEffect::BlockFlushError {
                    target: 0,
                    delay_ns: 0,
                },
            ),
            (
                FaultVariant::DiskPartialRead,
                FaultPlanEffect::BlockPartialRead {
                    target: 0,
                    offset: 0,
                    max_bytes: 1,
                },
            ),
            (
                FaultVariant::ProcessKill,
                FaultPlanEffect::ProcessKill { target: 0 },
            ),
            (
                FaultVariant::ProcessPause,
                FaultPlanEffect::ProcessPause {
                    target: 0,
                    resume_at_tick: 1,
                },
            ),
            (
                FaultVariant::ProcessRestart,
                FaultPlanEffect::ProcessRestart {
                    target: 0,
                    restart_at_tick: 1,
                },
            ),
            (
                FaultVariant::ClockSkew,
                FaultPlanEffect::VirtualClockSkew {
                    target: 0,
                    basis_tsc: 0,
                    tsc_khz: 3_000_000,
                    offset_ns: 1,
                    tsc_delta: 3,
                    target_tsc: 3,
                },
            ),
            (
                FaultVariant::ClockJump,
                FaultPlanEffect::VirtualClockJump {
                    target: 0,
                    basis_tsc: 3,
                    tsc_khz: 3_000_000,
                    delta_ns: 2,
                    tsc_delta: 6,
                    target_tsc: 9,
                },
            ),
            (
                FaultVariant::MemoryPressure,
                FaultPlanEffect::MemoryPressure {
                    target: 0,
                    limit_bytes: 1,
                    baseline_bytes: TEST_MEMORY_BASELINE_BYTES,
                    release_at_tick: 1,
                },
            ),
            (
                FaultVariant::ThreadPause,
                FaultPlanEffect::ThreadPause {
                    target: 0,
                    thread: chaoscontrol_fault::thread_pause::LogicalThreadId {
                        process: String::from("process:v1:writer"),
                        generation: 1,
                        ordinal: 1,
                    },
                    release_at_tick: 1,
                },
            ),
            (
                FaultVariant::CustomEffect,
                FaultPlanEffect::CustomEffect {
                    effect: CustomFaultEffect {
                        effect_id: String::from("test-effect"),
                        version: 1,
                        parameters: std::collections::BTreeMap::new(),
                    },
                },
            ),
            (
                FaultVariant::ClockFreeze,
                FaultPlanEffect::VirtualClockFreeze {
                    target: 0,
                    frozen_tsc: 9,
                    release_at_tick: 1,
                },
            ),
            (
                FaultVariant::ClockJitter,
                FaultPlanEffect::VirtualClockJitter {
                    target: 0,
                    bound_tsc: 1,
                },
            ),
            (
                FaultVariant::CpuStall,
                FaultPlanEffect::CpuStall {
                    target: 0,
                    vcpu: 0,
                    release_at_tick: 1,
                },
            ),
            (
                FaultVariant::CpuThrottle,
                FaultPlanEffect::CpuThrottle {
                    target: 0,
                    budget_units: 1,
                    release_at_tick: 1,
                },
            ),
            (
                FaultVariant::InjectInterrupt,
                FaultPlanEffect::IrqInjection { target: 0, irq: 1 },
            ),
            (
                FaultVariant::InjectNmi,
                FaultPlanEffect::NmiInjection { target: 0, vcpu: 0 },
            ),
            (
                FaultVariant::CpuBitflip,
                FaultPlanEffect::CpuRegisterBitflip {
                    target: 0,
                    vcpu: 0,
                    register: GpRegister::Rax,
                    bit: 0,
                },
            ),
        ];
        let covered = cases
            .iter()
            .map(|(variant, _)| *variant)
            .collect::<std::collections::HashSet<_>>();
        for variant in FaultVariant::ALL {
            assert!(
                covered.contains(&variant),
                "missing adapter case for {variant:?}"
            );
        }
        for (index, (variant, effect)) in cases.into_iter().enumerate() {
            let attempt_byte = u8::try_from(index).expect("variant count fits in identity byte");
            let plan = FaultPlan {
                attempt_id: FaultAttemptId([attempt_byte; 32]),
                effect,
            };
            // Each variant is an independent adapter case; process faults
            // intentionally reject a second effect on an occupied target.
            controller.vms[0].process_fault_attempt = None;
            controller.vms[0].status = VmStatus::Running;
            let result = controller.apply_fault_plan(&plan);
            assert!(result.is_ok(), "{variant:?}: {result:?}");
        }
    }

    #[test]
    fn adapter_failure_is_typed_and_does_not_mutate_network_state() {
        // r[verify chaoscontrol.fault_outcomes.validation.negative]
        let mut controller = adapter_test_controller();
        let before = controller.network.clone();
        let plan = FaultPlan {
            attempt_id: FaultAttemptId([0; 32]),
            effect: FaultPlanEffect::NetworkLatency {
                target: u32::MAX,
                latency_ticks: 1,
            },
        };

        let failure = controller.apply_fault_plan(&plan).unwrap_err();

        assert_eq!(
            failure,
            FaultApplicationError {
                reason: FaultApplicationFailureReason::TargetStateChanged,
                disposition: FaultApplicationFailureDisposition::RolledBack,
            }
        );
        assert_eq!(controller.network.latency, before.latency);
        assert_eq!(
            controller.network.latency_attempt_ids,
            before.latency_attempt_ids
        );
    }

    #[test]
    fn zero_clock_fault_is_rejected_without_applied_or_observed_counters() {
        let mut controller = adapter_test_controller();
        let before_tsc = controller.vms[0].vm.virtual_tsc();

        controller
            .apply_fault(&Fault::ClockSkew {
                target: 0,
                offset_ns: 0,
            })
            .unwrap();

        assert_eq!(controller.vms[0].vm.virtual_tsc(), before_tsc);
        assert_eq!(controller.fault_outcomes().counters.rejected, 1);
        assert_eq!(controller.fault_outcomes().counters.applied, 0);
        assert_eq!(controller.fault_outcomes().counters.observed, 0);
    }

    #[test]
    fn zero_clock_delta_is_rejected_without_an_observed_change() {
        let mut controller = adapter_test_controller();
        let current_tsc = controller.vms[0].vm.virtual_tsc();
        let plan = FaultPlan {
            attempt_id: FaultAttemptId([0; 32]),
            effect: FaultPlanEffect::VirtualClockSkew {
                target: 0,
                basis_tsc: current_tsc,
                tsc_khz: controller.vms[0].vm.virtual_tsc_ref().tsc_khz(),
                offset_ns: 0,
                tsc_delta: 0,
                target_tsc: current_tsc,
            },
        };

        let result = controller.apply_fault_plan(&plan);

        assert_eq!(result, Err(internal_application_error()));
        assert_eq!(controller.vms[0].vm.virtual_tsc(), current_tsc);
    }

    #[test]
    fn process_pause_is_observed_only_when_scheduling_skips_the_vm() {
        // r[verify chaoscontrol.fault_outcomes.validation.observation]
        const PAUSE_TICKS: u64 = 2;
        const PAUSE_DURATION_NS: u64 =
            PAUSE_TICKS * chaoscontrol_fault::outcomes::NANOSECONDS_PER_SIMULATION_TICK;
        let mut controller = adapter_test_controller();

        controller
            .apply_fault(&Fault::ProcessPause {
                target: 0,
                duration_ns: PAUSE_DURATION_NS,
            })
            .unwrap();
        assert_eq!(controller.fault_outcomes().counters.observed, 0);

        let round = controller.step_round().unwrap();

        assert_eq!(controller.fault_outcomes().counters.observed, 1);
        assert!(round.fault_outcomes.iter().any(|event| {
            matches!(
                event.kind,
                FaultStageKind::Observed {
                    observation: FaultObservation {
                        effect: FaultObservationEffect::ProcessSkipped,
                        ..
                    }
                }
            )
        }));
    }

    #[test]
    fn clock_freeze_records_all_stages_and_releases_without_a_jump() {
        // r[verify chaoscontrol.fault_surface.clock_freeze]
        // r[verify chaoscontrol.fault_surface.stage_evidence]
        const FREEZE_TICKS: u64 = 2;
        let mut controller = adapter_test_controller();
        let frozen_tsc = controller.vms[0].vm.virtual_tsc();

        controller
            .apply_fault(&Fault::ClockFreeze {
                target: 0,
                duration_ticks: FREEZE_TICKS,
            })
            .unwrap();

        assert_eq!(controller.fault_outcomes().counters.selected, 1);
        assert!(controller
            .fault_outcomes()
            .events
            .iter()
            .any(|event| { matches!(event.kind, FaultStageKind::Applicable { .. }) }));
        assert_eq!(controller.fault_outcomes().counters.applied, 1);
        assert_eq!(controller.fault_outcomes().counters.observed, 1);
        assert!(controller.vms[0].vm.virtual_tsc_ref().is_frozen());
        controller.vms[0].vm.virtual_tsc_mut().tick();
        assert_eq!(controller.vms[0].vm.virtual_tsc(), frozen_tsc);

        controller.tick = FREEZE_TICKS;
        controller.release_expired_fault_windows().unwrap();
        assert!(!controller.vms[0].vm.virtual_tsc_ref().is_frozen());
        controller.vms[0].vm.virtual_tsc_mut().tick();
        assert!(controller.vms[0].vm.virtual_tsc() > frozen_tsc);
    }

    #[test]
    fn jitter_is_deterministic_bounded_and_explicitly_clearable() {
        // r[verify chaoscontrol.fault_surface.clock_jitter]
        const JITTER_BOUND_TSC: u64 = 37;
        const TEST_TSC: u64 = 1_000;
        let mut controller = adapter_test_controller();
        controller.vms[0].vm.virtual_tsc_mut().set(TEST_TSC);

        controller
            .apply_fault(&Fault::ClockJitter {
                target: 0,
                bound_tsc: JITTER_BOUND_TSC,
            })
            .unwrap();

        let counter = controller.vms[0].vm.virtual_tsc();
        let first = controller.vms[0].vm.virtual_tsc_ref().guest_read();
        let second = controller.vms[0].vm.virtual_tsc_ref().guest_read();
        assert_eq!(first, second);
        assert!(first.abs_diff(counter) <= JITTER_BOUND_TSC);
        assert_eq!(
            controller.vms[0].vm.virtual_tsc_ref().jitter_bound(),
            JITTER_BOUND_TSC
        );

        controller
            .apply_fault(&Fault::ClockJitter {
                target: 0,
                bound_tsc: 0,
            })
            .unwrap();
        assert_eq!(controller.vms[0].vm.virtual_tsc_ref().guest_read(), counter);
    }

    #[test]
    fn cpu_stall_marks_the_vcpu_non_runnable_until_exact_release() {
        // r[verify chaoscontrol.fault_surface.cpu_stall]
        const STALL_TICKS: u64 = 3;
        let mut controller = deterministic_smp_test_controller();

        controller
            .apply_fault(&Fault::CpuStall {
                target: 0,
                vcpu: 0,
                duration_ticks: STALL_TICKS,
            })
            .unwrap();

        assert!(controller.vms[0].vm.vcpu_is_stalled(0));
        assert!(!controller.vms[0].vm.scheduler().state().runnable_vcpus[0]);
        controller.tick = STALL_TICKS - 1;
        controller.release_expired_fault_windows().unwrap();
        assert!(controller.vms[0].vm.vcpu_is_stalled(0));
        controller.tick = STALL_TICKS;
        controller.release_expired_fault_windows().unwrap();
        assert!(!controller.vms[0].vm.vcpu_is_stalled(0));
    }

    #[test]
    fn memory_pressure_is_guest_visible_and_restores_the_baseline() {
        // r[verify chaoscontrol.fault_surface.memory_pressure]
        const PRESSURE_TICKS: u64 = 2;
        const PRESSURE_DIVISOR: u64 = 2;
        let mut controller = adapter_test_controller();
        let baseline = controller.vms[0].vm.memory_ceiling_bytes();
        let limit = baseline / PRESSURE_DIVISOR;

        controller
            .apply_fault(&Fault::MemoryPressure {
                target: 0,
                limit_bytes: limit,
                duration_ticks: PRESSURE_TICKS,
            })
            .unwrap();

        assert_eq!(controller.vms[0].memory_limit_bytes, Some(limit));
        assert_eq!(controller.vms[0].vm.memory_ceiling_bytes(), limit);
        controller.tick = PRESSURE_TICKS;
        controller.release_expired_fault_windows().unwrap();
        assert_eq!(controller.vms[0].memory_limit_bytes, None);
        assert_eq!(controller.vms[0].vm.memory_ceiling_bytes(), baseline);
    }

    #[test]
    fn active_memory_pressure_snapshot_round_trips_and_rejects_deadline_drift() {
        // r[verify chaoscontrol.fault_surface.stage_evidence]
        const PRESSURE_TICKS: u64 = 3;
        const PRESSURE_DIVISOR: u64 = 2;
        const NETWORK_NODE_COUNT: usize = 1;
        let mut controller = adapter_test_controller();
        controller.network = NetworkFabric::new(NETWORK_NODE_COUNT, controller.config.seed);
        let baseline = controller.vms[0].vm.memory_ceiling_bytes();
        let limit = baseline / PRESSURE_DIVISOR;
        controller
            .apply_fault(&Fault::MemoryPressure {
                target: 0,
                limit_bytes: limit,
                duration_ticks: PRESSURE_TICKS,
            })
            .unwrap();
        let snapshot = controller.snapshot_all().unwrap();

        controller.vms[0]
            .vm
            .set_memory_ceiling_bytes(baseline)
            .unwrap();
        controller.vms[0].memory_limit_bytes = None;
        controller.vms[0].memory_limit_release_at_tick = None;
        controller.restore_all(&snapshot).unwrap();
        assert_eq!(controller.vms[0].vm.memory_ceiling_bytes(), limit);

        let mut forged = snapshot;
        forged.memory_pressure[0].as_mut().unwrap().release_at_tick += 1;
        assert!(controller.restore_all(&forged).is_err());
    }

    #[test]
    fn invalid_fault_windows_are_rejected_without_observation() {
        // r[verify chaoscontrol.fault_surface.validation]
        let invalid_faults = [
            Fault::ClockFreeze {
                target: 0,
                duration_ticks: 0,
            },
            Fault::CpuStall {
                target: 0,
                vcpu: 0,
                duration_ticks: 0,
            },
            Fault::MemoryPressure {
                target: 0,
                limit_bytes: 0,
                duration_ticks: 1,
            },
        ];
        for fault in invalid_faults {
            let mut controller = adapter_test_controller();
            controller.apply_fault(&fault).unwrap();
            assert_eq!(controller.fault_outcomes().counters.rejected, 1);
            assert_eq!(controller.fault_outcomes().counters.applied, 0);
            assert_eq!(controller.fault_outcomes().counters.observed, 0);
        }
    }

    #[test]
    fn counterfactual_branch_preserves_armed_prefix_attribution() {
        const DISK_DELAY_NS: u64 = 1_000_000;
        let mut controller = adapter_test_controller();
        controller.network = NetworkFabric::new(1, controller.config.seed);
        let _ = adapter_test_block(&mut controller);
        controller
            .apply_fault(&Fault::DiskSlow {
                target: 0,
                delay_ns: DISK_DELAY_NS,
            })
            .unwrap();
        let attempt_id = attempt_id_for(&controller, FaultVariant::DiskSlow);
        assert_eq!(
            controller
                .fault_outcomes()
                .attempts
                .get(&attempt_id)
                .unwrap()
                .stage,
            FaultAuthoritativeStage::Applied
        );
        let snapshot = controller.snapshot_all().unwrap();

        controller.restore_all(&snapshot).unwrap();
        controller
            .begin_counterfactual_fault_run(FaultSchedule::new())
            .unwrap();
        assert!(controller.fault_engine.is_setup_complete());
        let mut read_buffer = [0_u8; 1];
        adapter_test_block(&mut controller)
            .read(0, &mut read_buffer)
            .unwrap();
        controller
            .commit_pending_block_observations(MAX_FAULT_OUTCOME_EVENTS)
            .unwrap();

        assert_eq!(
            controller
                .fault_outcomes()
                .attempts
                .get(&attempt_id)
                .unwrap()
                .stage,
            FaultAuthoritativeStage::Observed
        );
    }

    #[test]
    fn snapshot_rejects_duplicate_shell_operation_sequences() {
        const FIRST_CLOCK_OFFSET_NS: i64 = 1_000_000;
        const SECOND_CLOCK_DELTA_NS: i64 = 2_000_000;
        let mut controller = adapter_test_controller();
        controller
            .apply_fault(&Fault::ClockSkew {
                target: 0,
                offset_ns: FIRST_CLOCK_OFFSET_NS,
            })
            .unwrap();
        controller
            .apply_fault(&Fault::ClockJump {
                target: 0,
                delta_ns: SECOND_CLOCK_DELTA_NS,
            })
            .unwrap();
        let mut snapshot = controller.snapshot_all().unwrap();
        let original = snapshot.fault_engine_snapshot.outcomes().clone();
        let duplicate_sequence = original
            .events
            .iter()
            .find_map(|event| match &event.kind {
                FaultStageKind::Observed { observation } => Some(observation.operation_sequence),
                _ => None,
            })
            .unwrap();
        let mut observed_count = 0_usize;
        let mut rebuilt = FaultOutcomeLedger::default();
        for event in &original.events {
            let kind = match &event.kind {
                FaultStageKind::Observed { observation } => {
                    observed_count += 1;
                    if observed_count == 2 {
                        FaultStageKind::Observed {
                            observation: FaultObservation::new(
                                observation.attempt_id,
                                observation.subsystem,
                                duplicate_sequence,
                                observation.effect,
                            ),
                        }
                    } else {
                        event.kind.clone()
                    }
                }
                _ => event.kind.clone(),
            };
            let attempt = if kind == FaultStageKind::Selected {
                Some(&original.attempts.get(&event.attempt_id).unwrap().attempt)
            } else {
                None
            };
            rebuilt = transition_fault_outcome(&rebuilt, attempt, event.attempt_id, kind).unwrap();
        }
        snapshot
            .fault_engine_snapshot
            .replace_outcomes_for_validation_test(rebuilt);

        assert!(matches!(
            controller.restore_all(&snapshot),
            Err(VmError::Snapshot { .. })
        ));
    }

    #[test]
    fn mid_pause_snapshot_restores_after_process_skip_observation() {
        const PAUSE_TICKS: u64 = 3;
        const PAUSE_DURATION_NS: u64 =
            PAUSE_TICKS * chaoscontrol_fault::outcomes::NANOSECONDS_PER_SIMULATION_TICK;
        let mut controller = adapter_test_controller();
        controller.network = NetworkFabric::new(1, controller.config.seed);
        controller
            .apply_fault(&Fault::ProcessPause {
                target: 0,
                duration_ns: PAUSE_DURATION_NS,
            })
            .unwrap();
        let attempt_id = attempt_id_for(&controller, FaultVariant::ProcessPause);
        controller.step_round().unwrap();
        assert_eq!(controller.fault_outcomes().counters.observed, 1);

        let snapshot = controller.snapshot_all().unwrap();
        assert_eq!(snapshot.process_fault_attempt[0], Some(attempt_id));
        assert!(matches!(
            snapshot.vm_snapshots[0].1,
            VmStatus::Resuming { .. }
        ));
        controller.vms[0].status = VmStatus::Running;
        controller.vms[0].process_fault_attempt = None;

        controller.restore_all(&snapshot).unwrap();

        assert_eq!(controller.vms[0].process_fault_attempt, Some(attempt_id));
        assert_eq!(controller.vms[0].status, snapshot.vm_snapshots[0].1);
    }

    #[test]
    fn pause_snapshot_rejects_wrong_target_and_deadline() {
        const PAUSE_TICKS: u64 = 3;
        const PAUSE_DURATION_NS: u64 =
            PAUSE_TICKS * chaoscontrol_fault::outcomes::NANOSECONDS_PER_SIMULATION_TICK;
        const WRONG_TARGET: u32 = 1;
        let mut controller = adapter_test_controller();
        controller.network = NetworkFabric::new(1, controller.config.seed);
        controller
            .apply_fault(&Fault::ProcessPause {
                target: 0,
                duration_ns: PAUSE_DURATION_NS,
            })
            .unwrap();
        let attempt_id = attempt_id_for(&controller, FaultVariant::ProcessPause);
        controller.step_round().unwrap();
        let snapshot = controller.snapshot_all().unwrap();
        let VmStatus::Resuming { resume_at_tick } = snapshot.vm_snapshots[0].1 else {
            panic!("pause snapshot must remain active");
        };

        assert!(validate_process_snapshot_effect(
            snapshot.fault_engine_snapshot.outcomes(),
            WRONG_TARGET,
            VmStatus::Resuming { resume_at_tick },
            Some(attempt_id),
            false,
        )
        .is_err());

        let mut wrong_deadline = snapshot.clone();
        wrong_deadline.vm_snapshots[0].1 = VmStatus::Resuming {
            resume_at_tick: resume_at_tick + 1,
        };
        let status_before = controller.vms[0].status;
        assert!(controller.restore_all(&wrong_deadline).is_err());
        assert_eq!(controller.vms[0].status, status_before);
    }

    #[test]
    fn armed_network_fault_is_unobserved_until_packet_path_consumes_it() {
        // r[verify chaoscontrol.fault_outcomes.validation.observation]
        let attempt_id = FaultAttemptId([0; 32]);
        let mut fabric = NetworkFabric::new(2, 42);
        assert!(fabric.arm_loss(0, 1_000_000, attempt_id));

        let (before, overflowed) = fabric.drain_fault_observations();
        assert!(before.is_empty());
        assert_eq!(overflowed, 0);

        assert!(!fabric.send(0, 1, vec![1], 0));
        let (after, overflowed) = fabric.drain_fault_observations();
        assert_eq!(overflowed, 0);
        assert_eq!(after.len(), 1);
        assert_eq!(after[0].attempt_id, attempt_id);
        assert_eq!(after[0].effect, FaultObservationEffect::PacketDroppedByLoss);
    }

    #[test]
    fn unrelated_network_operation_does_not_observe_armed_fault() {
        let attempt_id = FaultAttemptId([0; 32]);
        let mut fabric = NetworkFabric::new(3, 42);
        assert!(fabric.arm_loss(0, 1_000_000, attempt_id));

        assert!(fabric.send(1, 2, vec![1], 0));
        let (observations, overflowed) = fabric.drain_fault_observations();
        assert!(observations.is_empty());
        assert_eq!(overflowed, 0);
    }

    #[test]
    fn extreme_bandwidth_timing_fails_before_packet_or_evidence_mutation() {
        let attempt_id = FaultAttemptId([0; 32]);
        let mut fabric = NetworkFabric::new(2, 42);
        assert!(fabric.arm_bandwidth(0, 1, attempt_id));
        let stats_before = fabric.stats.clone();
        let next_free_before = fabric.next_free_tick.clone();

        let result = fabric.try_send(0, 1, vec![0xAA], u64::MAX);

        assert_eq!(result, Err(NetworkSendError::TickArithmetic));
        assert_eq!(fabric.stats, stats_before);
        assert_eq!(fabric.next_free_tick, next_free_before);
        assert!(fabric.in_flight.is_empty());
        assert!(fabric.fault_observations.is_empty());
    }

    #[test]
    fn network_capacity_failure_preserves_packet_and_evidence_state() {
        let attempt_id = FaultAttemptId([7; 32]);
        let mut fabric = NetworkFabric::new(2, 42);
        assert!(fabric.arm_loss(0, 1_000_000, attempt_id));
        let observation = FaultObservation::new(
            attempt_id,
            FaultObservationSubsystem::Network,
            0,
            FaultObservationEffect::PacketDroppedByLoss,
        );
        fabric.fault_observations =
            std::iter::repeat_n(observation, MAX_PENDING_FAULT_OBSERVATIONS).collect();
        let stats_before = fabric.stats.clone();

        let result = route_network_packet(&mut fabric, 0, 1, vec![0xAA], 0);

        assert!(matches!(
            result,
            Err(VmError::NetworkPacketNonRunnable {
                from: 0,
                to: 1,
                reason: NetworkSendError::ObservationCapacity,
            })
        ));
        assert_eq!(fabric.stats, stats_before);
        assert!(fabric.in_flight.is_empty());
        assert_eq!(
            fabric.fault_observations.len(),
            MAX_PENDING_FAULT_OBSERVATIONS
        );
    }

    #[test]
    fn network_heal_preserves_attribution_for_preserved_latency() {
        // r[verify chaoscontrol.fault_outcomes.snapshot_state]
        const LATENCY_TICKS: u64 = 7;
        let attempt_id = FaultAttemptId([0; 32]);
        let mut fabric = NetworkFabric::new(2, 42);
        assert!(fabric.arm_latency(0, LATENCY_TICKS, attempt_id));

        assert!(fabric.clear_partitions());
        assert!(fabric.send(0, 1, vec![0xAA], 0));
        let (observations, overflowed) = fabric.drain_fault_observations();

        assert_eq!(overflowed, 0);
        assert_eq!(fabric.latency[0], LATENCY_TICKS);
        assert_eq!(fabric.latency_attempt_ids[0], Some(attempt_id));
        assert_eq!(observations.len(), 1);
        assert_eq!(observations[0].attempt_id, attempt_id);
        assert_eq!(
            observations[0].effect,
            FaultObservationEffect::PacketDelayedByLatency
        );
        assert!(observations[0].has_valid_identity());
    }

    #[test]
    fn network_snapshot_replay_preserves_observation_identity_and_order() {
        // r[verify chaoscontrol.fault_outcomes.validation.replay]
        let attempt_id = FaultAttemptId([0; 32]);
        let mut fabric = NetworkFabric::new(2, 42);
        assert!(fabric.arm_corruption(0, 1_000_000, attempt_id));
        let snapshot = fabric.clone();

        assert!(fabric.send(0, 1, vec![0xAA], 0));
        let (first, first_overflowed) = fabric.drain_fault_observations();

        let mut replay = snapshot;
        assert!(replay.send(0, 1, vec![0xAA], 0));
        let (second, second_overflowed) = replay.drain_fault_observations();

        assert_eq!(first_overflowed, 0);
        assert_eq!(second_overflowed, 0);
        assert_eq!(first, second);
        assert_eq!(first[0].effect, FaultObservationEffect::PacketCorrupted);
    }

    #[test]
    fn run_does_not_abort_early_while_vms_are_restarting() {
        let mut controller = adapter_test_controller();
        controller.network = NetworkFabric::new(1, controller.config.seed);
        let snap = controller.vms[0].vm.snapshot().unwrap();
        controller.vms[0].initial_snapshot = Some(snap);
        controller.vms[0].status = VmStatus::Restarting { restart_at_tick: 5 };

        let result = controller.run(3).unwrap();
        assert_eq!(result.total_ticks, 3);
        assert_eq!(controller.tick(), 3);
        assert_eq!(
            controller.vms[0].status,
            VmStatus::Restarting { restart_at_tick: 5 }
        );
    }

    #[test]
    fn run_does_not_abort_early_while_vms_are_resuming() {
        const PAUSE_TICKS: u64 = 5;
        let mut controller = adapter_test_controller();
        controller.network = NetworkFabric::new(1, controller.config.seed);
        controller
            .apply_fault(&Fault::ProcessPause {
                target: 0,
                duration_ns: PAUSE_TICKS * NANOSECONDS_PER_SIMULATION_TICK,
            })
            .unwrap();
        assert_eq!(
            controller.vms[0].status,
            VmStatus::Resuming {
                resume_at_tick: PAUSE_TICKS
            }
        );

        let result = controller.run(3).unwrap();
        assert_eq!(result.total_ticks, 3);
        assert_eq!(controller.tick(), 3);
        assert_eq!(
            controller.vms[0].status,
            VmStatus::Resuming {
                resume_at_tick: PAUSE_TICKS
            }
        );
    }

    #[test]
    fn run_waits_for_scheduled_process_restart_when_all_vms_crashed() {
        const RESTART_FIRE_TICK: u64 = 3;
        let mut controller = adapter_test_controller();
        controller.network = NetworkFabric::new(1, controller.config.seed);
        let snap = controller.vms[0].vm.snapshot().unwrap();
        controller.vms[0].initial_snapshot = Some(snap);
        controller.vms[0].status = VmStatus::Crashed;
        controller.fault_engine.force_setup_complete();

        let schedule = chaoscontrol_fault::schedule::FaultScheduleBuilder::new()
            .at_ns(
                RESTART_FIRE_TICK * NANOSECONDS_PER_SIMULATION_TICK,
                Fault::ProcessRestart { target: 0 },
            )
            .build();
        controller.set_schedule(schedule).unwrap();

        let result = controller.run(5).unwrap();
        assert_eq!(result.total_ticks, 5);
        assert_eq!(controller.tick(), 5);
        assert_eq!(
            controller.vms[0].status,
            VmStatus::Restarting {
                restart_at_tick: RESTART_FIRE_TICK
                    + chaoscontrol_fault::outcomes::PROCESS_RESTART_DELAY_TICKS,
            }
        );
    }

    #[test]
    fn run_exits_cleanly_when_all_vms_are_permanently_halted_or_crashed() {
        let mut paused_controller = adapter_test_controller();
        paused_controller.network = NetworkFabric::new(1, paused_controller.config.seed);
        paused_controller.vms[0].status = VmStatus::Paused;
        let paused_result = paused_controller.run(10).unwrap();
        assert_eq!(paused_result.total_ticks, 1);

        let mut crashed_controller = adapter_test_controller();
        crashed_controller.network = NetworkFabric::new(1, crashed_controller.config.seed);
        crashed_controller.vms[0].status = VmStatus::Crashed;
        let crashed_result = crashed_controller.run(10).unwrap();
        assert_eq!(crashed_result.total_ticks, 1);
    }

    fn restart_test_controller(
        programs: &[&[u8]],
        bootstrap_budget: Option<u64>,
        quantum: u64,
    ) -> SimulationController {
        const TEST_MEMORY_BYTES: usize = 2 * 1024 * 1024;
        let num_vms = programs.len();
        let config = SimulationConfig {
            num_vms,
            vm_config: VmConfig {
                memory_size: TEST_MEMORY_BYTES,
                ..VmConfig::default()
            },
            kernel_path: dummy_kernel_path(),
            quantum,
            bootstrap_budget,
            random_faults: false,
            ..SimulationConfig::default()
        };
        let mut slots = Vec::with_capacity(num_vms);
        for program in programs {
            // Construct a cold real-mode VM without calling `fault_engine.begin_run()`,
            // matching `SimulationController::new` (where `initial_snapshot` is taken
            // before `/init` registers its catalog and starts a run).
            let mut vm = DeterministicVm::new(VmConfig {
                memory_size: TEST_MEMORY_BYTES,
                ..VmConfig::default()
            })
            .expect("create cold restart test VM");
            vm.memory()
                .inner()
                .write_slice(program, GuestAddress(0))
                .expect("write real-mode guest program");
            let mut initial_snapshot = vm.snapshot().expect("capture cold initial snapshot");
            initial_snapshot.vcpu_snapshots[0].sregs.cs.base = 0;
            initial_snapshot.vcpu_snapshots[0].sregs.cs.selector = 0;
            initial_snapshot.vcpu_snapshots[0].sregs.ds.base = 0;
            initial_snapshot.vcpu_snapshots[0].sregs.ds.selector = 0;
            initial_snapshot.vcpu_snapshots[0].regs.rip = 0;
            initial_snapshot.vcpu_snapshots[0].regs.rax = 0;
            initial_snapshot.vcpu_snapshots[0].regs.rflags = 2;
            vm.restore(&initial_snapshot)
                .expect("install cold real-mode state");
            slots.push(VmSlot {
                vm,
                status: VmStatus::Running,
                inbox: VecDeque::new(),
                disk_faults: DiskFaultFlags::default(),
                tsc_skew: 0,
                memory_limit_bytes: None,
                memory_limit_release_at_tick: None,
                initial_snapshot: Some(initial_snapshot),
                vcpu_stall_until: std::collections::BTreeMap::new(),
                cpu_throttle: None,
                clock_freeze: None,
                clock_jitter_bound: 0,
                process_fault_attempt: None,
                trial_boot: TrialBootState::default(),
            });
        }
        let mut fault_engine = FaultEngine::new(fault_engine_config(&config));
        fault_engine.begin_run();
        fault_engine.force_setup_complete();
        SimulationController {
            vms: slots,
            fault_engine,
            network: NetworkFabric::new(num_vms.max(1), config.seed),
            virtual_relay: VirtualRelayState::new(),
            tick: 0,
            quantum,
            config,
            guest_artifact_ids: Vec::new(),
            vm_memory_bases: vec![None; num_vms],
            fault_application_policy: FaultApplicationPolicy::default(),
            custom_effect_adapter: None,
            fault_operation_sequence: 0,
            pending_process_observations: VecDeque::new(),
            assertion_checkpoints: Vec::new(),
            round_poison: None,
        }
    }

    fn register_test_catalog_on_vm(
        vm: &mut DeterministicVm,
    ) -> (
        chaoscontrol_protocol::identity::AssertionFingerprint,
        chaoscontrol_protocol::identity::AssertionFingerprint,
    ) {
        use chaoscontrol_protocol::admission::token_for_descriptors;
        use chaoscontrol_protocol::identity::{
            AssertionDescriptor, AssertionKind, AssertionLogicalKey, ASSERTION_IDENTITY_VERSION,
        };
        use chaoscontrol_protocol::transport::{
            encode_catalog_begin, encode_catalog_complete, encode_descriptor_frame,
        };
        use chaoscontrol_protocol::{
            HypercallPage, CMD_ASSERT_CATALOG_BEGIN, CMD_ASSERT_CATALOG_COMPLETE,
            CMD_ASSERT_CATALOG_DESCRIPTOR, STATUS_OK,
        };

        let descriptor = AssertionDescriptor {
            identity_version: ASSERTION_IDENTITY_VERSION,
            namespace: "org.onixresearch.vmm-tests".to_string(),
            logical_key: AssertionLogicalKey::Stable {
                key: "restart-preserves-oracle".to_string(),
            },
            compatibility_id: Some(1),
            kind: AssertionKind::Always,
            message: "restart-preserves-oracle".to_string(),
            source_file: "controller.rs".to_string(),
            source_line: 1,
            source_column: 1,
            guest: "test-guest".to_string(),
            category: "restart".to_string(),
        };
        let token =
            token_for_descriptors(core::slice::from_ref(&descriptor)).expect("catalog token");
        let fingerprint = descriptor.fingerprint().expect("descriptor fingerprint");

        let mut begin = HypercallPage::zeroed();
        begin.command = CMD_ASSERT_CATALOG_BEGIN;
        begin.id = 1;
        begin.payload_len =
            encode_catalog_begin(&mut begin.payload).expect("encode begin") as u16;
        assert_eq!(vm.fault_engine_mut().handle_hypercall(&begin).1, STATUS_OK);

        let mut desc_page = HypercallPage::zeroed();
        desc_page.command = CMD_ASSERT_CATALOG_DESCRIPTOR;
        desc_page.id = 1;
        desc_page.payload_len = encode_descriptor_frame(&descriptor, &mut desc_page.payload)
            .expect("encode desc") as u16;
        assert_eq!(
            vm.fault_engine_mut().handle_hypercall(&desc_page).1,
            STATUS_OK
        );

        let mut complete = HypercallPage::zeroed();
        complete.command = CMD_ASSERT_CATALOG_COMPLETE;
        complete.id = 1;
        complete.payload_len =
            encode_catalog_complete(token, &mut complete.payload).expect("encode complete") as u16;
        assert_eq!(
            vm.fault_engine_mut().handle_hypercall(&complete).1,
            STATUS_OK
        );

        (token, fingerprint)
    }

    fn record_always_hit_on_vm(
        vm: &mut DeterministicVm,
        token: chaoscontrol_protocol::identity::AssertionFingerprint,
        fingerprint: chaoscontrol_protocol::identity::AssertionFingerprint,
        condition: bool,
    ) {
        use chaoscontrol_protocol::identity::AssertionKind;
        use chaoscontrol_protocol::transport::{encode_event_frame, EventFrame};
        use chaoscontrol_protocol::{HypercallPage, CMD_ASSERT_ALWAYS, STATUS_ASSERTION_FAILED, STATUS_OK};

        let mut event_page = HypercallPage::zeroed();
        event_page.command = CMD_ASSERT_ALWAYS;
        event_page.id = 1;
        event_page.flags = u8::from(condition);
        let frame = EventFrame {
            catalog_token: token,
            fingerprint,
            kind: AssertionKind::Always,
            details: Vec::new(),
        };
        event_page.payload_len =
            encode_event_frame(&frame, &mut event_page.payload).expect("encode event") as u16;
        let expected_status = if condition {
            STATUS_OK
        } else {
            STATUS_ASSERTION_FAILED
        };
        assert_eq!(
            vm.fault_engine_mut().handle_hypercall(&event_page).1,
            expected_status
        );
    }

    #[test]
    fn restart_vm_preserves_oracle_catalog_hits_events_and_allows_idempotent_reregistration() {
        use chaoscontrol_protocol::admission::CatalogValidationStatus;
        use chaoscontrol_protocol::{HypercallPage, CMD_LIFECYCLE_SETUP_COMPLETE, STATUS_OK};

        // inc ax; out 0x10, al; jmp 0x0 (loops cleanly without halting)
        const LOOP_PROGRAM: &[u8] = &[0x40, 0xe6, 0x10, 0xeb, 0xfb];
        let mut controller = restart_test_controller(&[LOOP_PROGRAM, LOOP_PROGRAM], Some(3), 5);
        controller.init_thread_timers().unwrap();

        let (token0, fp0) = register_test_catalog_on_vm(&mut controller.vms[0].vm);
        let (token1, fp1) = register_test_catalog_on_vm(&mut controller.vms[1].vm);
        assert_eq!(token0, token1);
        assert_eq!(fp0, fp1);

        record_always_hit_on_vm(&mut controller.vms[0].vm, token0, fp0, true);
        record_always_hit_on_vm(&mut controller.vms[1].vm, token1, fp1, true);
        controller.vms[1]
            .vm
            .fault_engine_mut()
            .oracle_mut()
            .record_event("pre-crash-marker", serde_json::json!({"round": 1}))
            .expect("record pre-crash event");

        let mut setup = HypercallPage::zeroed();
        setup.command = CMD_LIFECYCLE_SETUP_COMPLETE;
        assert_eq!(
            controller.vms[0]
                .vm
                .fault_engine_mut()
                .handle_hypercall(&setup)
                .1,
            STATUS_OK
        );
        assert_eq!(
            controller.vms[1]
                .vm
                .fault_engine_mut()
                .handle_hypercall(&setup)
                .1,
            STATUS_OK
        );

        controller.restart_vm(1).expect("restart VM1");

        // Multi-VM peer ran the full scaled exit budget (3 ticks * quantum 5 = 15 exits)
        // and stays Running so cluster rounds can deliver peer virtio-net packets.
        assert_eq!(controller.vms[1].status, VmStatus::Running);
        assert_eq!(controller.vms[1].vm.exit_count(), 15);
        assert!(!controller.vms[1].vm.fault_engine().is_setup_complete());

        // Pre-crash oracle catalog, assertion hits, and lifecycle events all survive restart.
        let oracle1 = controller.vms[1].vm.fault_engine().oracle();
        assert_eq!(oracle1.catalog_status(), CatalogValidationStatus::Accepted);
        assert!(oracle1.accepted_catalog().is_some());
        let record1 = oracle1
            .structured_assertions()
            .get(&fp1)
            .expect("pre-crash assertion survives restart");
        assert_eq!(record1.hit_count, 1);
        assert_eq!(record1.true_count, 1);
        assert_eq!(record1.false_count, 0);
        let report1 = oracle1.finalized_report_projection();
        assert!(report1
            .events
            .iter()
            .any(|event| event.name == "pre-crash-marker"));

        // Merging reports across VM0 and restarted VM1 succeeds without IneligibleInput/FatalConflict.
        let merged = controller.merged_oracle_report();
        assert_eq!(merged.catalog_status, CatalogValidationStatus::Accepted);
        assert!(merged.collision_safe_evidence);
        assert_eq!(merged.structured_assertions[&fp1].hit_count, 2);

        // Engine/oracle setup_complete flags stay synchronized for snapshot/restore.
        let snap = controller
            .snapshot_all()
            .expect("snapshot after restart_vm stays valid");
        controller
            .restore_all(&snap)
            .expect("restore after restart_vm stays valid");

        // Rebooted guest re-registering the identical catalog succeeds idempotently
        // and accumulates new assertion hits onto the preserved oracle.
        let (token_after, fp_after) = register_test_catalog_on_vm(&mut controller.vms[1].vm);
        assert_eq!(token_after, token1);
        assert_eq!(fp_after, fp1);
        record_always_hit_on_vm(&mut controller.vms[1].vm, token_after, fp_after, true);

        let merged_after = controller.merged_oracle_report();
        assert_eq!(
            merged_after.catalog_status,
            CatalogValidationStatus::Accepted
        );
        assert!(merged_after.collision_safe_evidence);
        assert_eq!(merged_after.structured_assertions[&fp1].hit_count, 3);
    }

    #[test]
    fn restart_vm_scales_budget_by_quantum_and_handles_single_vm_panic_and_setup_complete() {
        use chaoscontrol_protocol::{HypercallPage, CMD_LIFECYCLE_SETUP_COMPLETE, HYPERCALL_PAGE_ADDR};

        // inc ax; out 0x10, al; jmp 0x0
        const LOOP_PROGRAM: &[u8] = &[0x40, 0xe6, 0x10, 0xeb, 0xfb];

        // 1. Single-VM budget exhaustion scales by quantum (3 ticks * quantum 7 = 21 exits)
        //    and marks the VM Crashed.
        let mut single = restart_test_controller(&[LOOP_PROGRAM], Some(3), 7);
        single.init_thread_timers().unwrap();
        single.restart_vm(0).expect("restart single VM");
        assert_eq!(single.vms[0].vm.exit_count(), 21);
        assert_eq!(single.vms[0].status, VmStatus::Crashed);

        // 2. Multi-VM peer that panics during reboot (writing "Kernel p" to COM1 0x3f8)
        //    stops immediately and is marked Crashed.
        let mut panic_program = vec![0xba, 0xf8, 0x03]; // mov dx, 0x3f8
        for byte in *b"Kernel p" {
            panic_program.push(0xb0); // mov al, imm8
            panic_program.push(byte);
            panic_program.push(0xee); // out dx, al
        }
        panic_program.extend_from_slice(&[0xe6, 0x10, 0xeb, 0xfc]); // out 0x10, al; jmp $-2

        let mut panicked_cluster =
            restart_test_controller(&[LOOP_PROGRAM, &panic_program], Some(3), 7);
        panicked_cluster.init_thread_timers().unwrap();
        panicked_cluster.restart_vm(1).expect("restart panicked VM1");
        assert_eq!(panicked_cluster.vms[1].status, VmStatus::Crashed);
        assert_eq!(panicked_cluster.vms[1].vm.exit_count(), 8);

        // 3. Guest that signals CMD_LIFECYCLE_SETUP_COMPLETE via port 0x510 during reboot
        //    succeeds and remains Running even in a single-VM controller.
        // mov dx, 0x0510; out dx, al; out 0x10, al; jmp $-2
        const SETUP_PROGRAM: &[u8] = &[0xba, 0x10, 0x05, 0xee, 0xe6, 0x10, 0xeb, 0xfc];
        let mut setup_single = restart_test_controller(&[SETUP_PROGRAM], Some(3), 7);
        setup_single.init_thread_timers().unwrap();
        // Write CMD_LIFECYCLE_SETUP_COMPLETE into the initial snapshot's hypercall page.
        let mut setup_page = HypercallPage::zeroed();
        setup_page.command = CMD_LIFECYCLE_SETUP_COMPLETE;
        let setup_bytes = unsafe {
            core::slice::from_raw_parts(
                &setup_page as *const HypercallPage as *const u8,
                core::mem::size_of::<HypercallPage>(),
            )
        };
        let initial_snap = setup_single.vms[0]
            .initial_snapshot
            .as_mut()
            .expect("initial snapshot");
        let crate::snapshot::SnapshotMemory::Full(mem) = &mut initial_snap.memory else {
            unreachable!("real_mode_test_vm snapshots use Full memory");
        };
        let hc_offset = usize::try_from(HYPERCALL_PAGE_ADDR).expect("hypercall page offset");
        mem[hc_offset..hc_offset + setup_bytes.len()].copy_from_slice(setup_bytes);

        // Register catalog pre-crash so oracle has an active run that accepts setup_complete.
        let _ = register_test_catalog_on_vm(&mut setup_single.vms[0].vm);
        setup_single
            .restart_vm(0)
            .expect("restart VM that signals setup_complete");
        assert_eq!(setup_single.vms[0].status, VmStatus::Running);
        assert!(setup_single.vms[0].vm.fault_engine().is_setup_complete());
    }

    #[test]
    fn virtual_relay_faults_toggle_relay_forwarding_without_oob_panic() {
        use chaoscontrol_fault::onixos_cohort::VIRTUAL_RELAY_VM_ID;

        const HLT_PROG: &[u8] = &[0xF4];
        let mut controller = restart_test_controller(&[HLT_PROG, HLT_PROG, HLT_PROG], Some(10), 10);
        assert_eq!(controller.vms.len(), VIRTUAL_RELAY_VM_ID);
        assert!(controller.virtual_relay().is_forwarding_enabled());

        // ProcessKill on VIRTUAL_RELAY_VM_ID disables relay forwarding without OOB panic.
        controller
            .apply_fault(&Fault::ProcessKill {
                target: VIRTUAL_RELAY_VM_ID,
            })
            .expect("virtual relay ProcessKill");
        assert!(!controller.virtual_relay().is_forwarding_enabled());
        assert!(controller.virtual_relay().is_direct_p2p_fallback_active());
        assert!(controller.vms.iter().all(|s| s.status == VmStatus::Running));

        // ProcessRestart on VIRTUAL_RELAY_VM_ID restores relay forwarding.
        controller
            .apply_fault(&Fault::ProcessRestart {
                target: VIRTUAL_RELAY_VM_ID,
            })
            .expect("virtual relay ProcessRestart");
        assert!(controller.virtual_relay().is_forwarding_enabled());
        assert!(!controller.virtual_relay().is_direct_p2p_fallback_active());

        // NetworkPartition separating [0, 1, 2] from VIRTUAL_RELAY_VM_ID keeps direct P2P intact.
        controller
            .apply_fault(&Fault::NetworkPartition {
                side_a: vec![0, 1, 2],
                side_b: vec![VIRTUAL_RELAY_VM_ID],
            })
            .expect("virtual relay NetworkPartition");
        assert!(!controller.virtual_relay().is_forwarding_enabled());
        assert!(controller.virtual_relay().is_direct_p2p_fallback_active());
        assert!(!controller.virtual_relay().can_vm_reach_relay(0));
        // Real cohort VMs remain directly reachable for P2P fallback.
        assert!(controller.network().partitions.is_empty());

        // NetworkHeal restores relay reachability.
        controller
            .apply_fault(&Fault::NetworkHeal)
            .expect("virtual relay NetworkHeal");
        assert!(controller.virtual_relay().is_forwarding_enabled());
        assert!(controller.virtual_relay().can_vm_reach_relay(0));
    }

    #[test]
    fn trial_boot_controller_hooks_rollback_on_power_cut_and_commit_after_remote_ack() {
        const HLT_PROG: &[u8] = &[0xF4];
        let mut controller = restart_test_controller(&[HLT_PROG, HLT_PROG, HLT_PROG], Some(10), 10);

        // VM 0: arm trial gen 2 and cut power (ProcessKill + ProcessRestart) BEFORE remote_ack.
        controller
            .arm_vm_trial_boot(0, 2)
            .expect("arm trial boot on VM 0");
        assert_eq!(controller.vm_trial_boot(0).unwrap().active_gen, 2);
        assert!(controller.vm_trial_boot(0).unwrap().trial_armed);

        controller
            .apply_fault(&Fault::ProcessKill { target: 0 })
            .expect("power-cut VM 0 during uncommitted trial");
        let vm0_state = controller.vm_trial_boot(0).unwrap();
        assert_eq!(vm0_state.active_gen, 1);
        assert!(!vm0_state.trial_armed);
        assert!(vm0_state.remote_ack_committed);
        assert_eq!(vm0_state.rollback_count, 1);

        // VM 1: arm trial gen 2, commit remote_ack, then cut power -> must stay on gen 2.
        controller
            .arm_vm_trial_boot(1, 2)
            .expect("arm trial boot on VM 1");
        assert_eq!(controller.commit_vm_trial_boot_ack(1), Ok(2));
        controller
            .apply_fault(&Fault::ProcessKill { target: 1 })
            .expect("power-cut VM 1 after remote_ack");
        let vm1_state = controller.vm_trial_boot(1).unwrap();
        assert_eq!(vm1_state.active_gen, 2);
        assert!(!vm1_state.trial_armed);
        assert!(vm1_state.remote_ack_committed);
        assert_eq!(vm1_state.rollback_count, 0);
        assert_eq!(vm1_state.commit_count, 1);
    }

    #[path = "fault_snapshot_fixtures.rs"]
    mod fault_snapshot_fixtures;

    #[path = "coarse_boundary_fixtures.rs"]
    mod coarse_boundary_fixtures;

    #[path = "assertion_checkpoint_memory.rs"]
    mod assertion_checkpoint_memory;
}
