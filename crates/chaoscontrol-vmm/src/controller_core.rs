//! Pure multi-VM round, fault, and observation commit plans.
//!
//! The controller shell supplies observations and performs effects. This module
//! decides whether a failed operation permanently poisons later execution.

// r[impl chaoscontrol.architecture_modules.controller]
// r[impl chaoscontrol.architecture_modules.boundary]

use chaoscontrol_fault::faults::Fault;
use chaoscontrol_fault::onixos_cohort::{COHORT_NODE_COUNT, VIRTUAL_RELAY_VM_ID};
use chaoscontrol_fault::outcomes::{
    validate_pending_fault_effect, FaultApplicationFailureDisposition,
    FaultApplicationFailureReason, FaultAttemptId, FaultOutcomeLedger, FaultPlanEffect,
    FaultTransitionError, FaultVmStatus,
};
use chaoscontrol_fault::schedule::ScheduledFault;
use chaoscontrol_sim_core::CoreVmStatus;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// Deterministic state of the virtualized Iroh relay slot (`VIRTUAL_RELAY_VM_ID`).
///
/// In a 3-node OnixOS fleet cohort (`num_vms == COHORT_NODE_COUNT`), faults
/// targeting `VIRTUAL_RELAY_VM_ID` (`vm_id == num_vms`) toggle relay forwarding
/// without indexing into the real VM table, forcing direct P2P fallback or
/// relay outage deterministically.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VirtualRelayState {
    forwarding_enabled: bool,
    process_killed: bool,
    partitioned_from_vms: BTreeSet<usize>,
    kill_count: u64,
    restart_count: u64,
    partition_count: u64,
    heal_count: u64,
}

impl Default for VirtualRelayState {
    fn default() -> Self {
        Self::new()
    }
}

impl VirtualRelayState {
    /// Create a healthy virtual relay with forwarding enabled.
    pub fn new() -> Self {
        Self {
            forwarding_enabled: true,
            process_killed: false,
            partitioned_from_vms: BTreeSet::new(),
            kill_count: 0,
            restart_count: 0,
            partition_count: 0,
            heal_count: 0,
        }
    }

    /// Returns `true` when `target` addresses the virtual Iroh relay slot for `num_vms`.
    pub const fn is_virtual_relay_slot(target: usize, num_vms: usize) -> bool {
        target == VIRTUAL_RELAY_VM_ID && num_vms == COHORT_NODE_COUNT
    }

    /// Returns `true` when relay forwarding is globally enabled (not killed and not partitioned).
    pub const fn is_forwarding_enabled(&self) -> bool {
        self.forwarding_enabled
    }

    /// Returns `true` when the virtual relay process is currently killed.
    pub const fn is_process_killed(&self) -> bool {
        self.process_killed
    }

    /// Returns `true` when relay outage forces direct P2P fallback for at least one VM.
    pub fn is_direct_p2p_fallback_active(&self) -> bool {
        self.process_killed || !self.partitioned_from_vms.is_empty()
    }

    /// Returns `true` iff `vm_id` can currently reach the virtual Iroh relay.
    pub fn can_vm_reach_relay(&self, vm_id: usize) -> bool {
        !self.process_killed && !self.partitioned_from_vms.contains(&vm_id)
    }

    /// VMs currently partitioned from the virtual relay.
    pub fn partitioned_vms(&self) -> &BTreeSet<usize> {
        &self.partitioned_from_vms
    }

    pub const fn kill_count(&self) -> u64 {
        self.kill_count
    }

    pub const fn restart_count(&self) -> u64 {
        self.restart_count
    }

    pub const fn partition_count(&self) -> u64 {
        self.partition_count
    }

    pub const fn heal_count(&self) -> u64 {
        self.heal_count
    }

    /// Apply `ProcessKill` to the virtual relay. Returns `false` if already killed.
    pub fn kill(&mut self) -> bool {
        if self.process_killed {
            return false;
        }
        self.process_killed = true;
        self.forwarding_enabled = false;
        self.kill_count = self.kill_count.saturating_add(1);
        true
    }

    /// Apply `ProcessRestart` to the virtual relay. Returns `false` if not killed.
    pub fn restart(&mut self) -> bool {
        if !self.process_killed {
            return false;
        }
        self.process_killed = false;
        self.forwarding_enabled = self.partitioned_from_vms.is_empty();
        self.restart_count = self.restart_count.saturating_add(1);
        true
    }

    /// Partition the given cohort VMs from the virtual relay.
    pub fn partition_from(&mut self, vms: &[usize]) {
        for &vm_id in vms {
            self.partitioned_from_vms.insert(vm_id);
        }
        if !self.partitioned_from_vms.is_empty() {
            self.forwarding_enabled = false;
        }
        self.partition_count = self.partition_count.saturating_add(1);
    }

    /// Clear all network partitions involving the virtual relay.
    pub fn heal_partitions(&mut self) {
        let had_partitions = !self.partitioned_from_vms.is_empty();
        self.partitioned_from_vms.clear();
        self.forwarding_enabled = !self.process_killed;
        if had_partitions {
            self.heal_count = self.heal_count.saturating_add(1);
        }
    }
}

/// Outcome of a deterministic reboot / power-cut evaluated against [`TrialBootState`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TrialBootRebootOutcome {
    /// Uncommitted trial generation rolled back to the previous committed generation.
    RolledBack {
        from_candidate: u64,
        to_gen: u64,
    },
    /// Already committed generation preserved across reboot/power-cut.
    PreservedCommitted {
        active_gen: u64,
    },
}

/// Deterministic GRUB trial-boot / `boot-commit` generation state for one VM.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrialBootState {
    /// Currently booted generation.
    pub active_gen: u64,
    /// Last committed fallback generation.
    pub previous_gen: u64,
    /// Candidate generation staged for an armed trial boot.
    pub candidate_gen: Option<u64>,
    /// Whether GRUB one-shot trial boot is armed and awaiting `remote_ack`.
    pub trial_armed: bool,
    /// Whether `boot-commit` has received `remote_ack` for the active generation.
    pub remote_ack_committed: bool,
    /// Total automatic GRUB rollbacks triggered by reboot/power-cut before `remote_ack`.
    pub rollback_count: u64,
    /// Total committed upgrades finalized after `remote_ack`.
    pub commit_count: u64,
}

impl Default for TrialBootState {
    fn default() -> Self {
        Self::new(1)
    }
}

impl TrialBootState {
    /// Initialize committed generation state for a VM.
    pub const fn new(initial_gen: u64) -> Self {
        Self {
            active_gen: initial_gen,
            previous_gen: initial_gen,
            candidate_gen: None,
            trial_armed: false,
            remote_ack_committed: true,
            rollback_count: 0,
            commit_count: 0,
        }
    }

    /// Arm a one-shot GRUB trial boot for `candidate_gen` (uncommitted until `remote_ack`).
    pub fn arm_trial(&mut self, candidate_gen: u64) -> Result<(), &'static str> {
        if candidate_gen == 0 {
            return Err("candidate generation must be >= 1");
        }
        if self.trial_armed {
            return Err("trial boot is already armed");
        }
        if candidate_gen == self.active_gen {
            return Err("candidate generation must differ from active generation");
        }
        self.previous_gen = self.active_gen;
        self.active_gen = candidate_gen;
        self.candidate_gen = Some(candidate_gen);
        self.trial_armed = true;
        self.remote_ack_committed = false;
        Ok(())
    }

    /// Commit the armed trial generation once `boot-commit` receives `remote_ack`.
    pub fn commit_remote_ack(&mut self) -> Result<u64, &'static str> {
        if !self.trial_armed || self.remote_ack_committed {
            return Err("no armed uncommitted trial boot to commit");
        }
        let committed_gen = self
            .candidate_gen
            .ok_or("armed trial boot missing candidate generation")?;
        self.active_gen = committed_gen;
        self.previous_gen = committed_gen;
        self.candidate_gen = None;
        self.trial_armed = false;
        self.remote_ack_committed = true;
        self.commit_count = self.commit_count.saturating_add(1);
        Ok(committed_gen)
    }

    /// Apply a deterministic power-cut or `ProcessRestart` transition.
    ///
    /// If a trial is armed without `remote_ack`, GRUB automatically rolls back
    /// `active_gen` to `previous_gen`. If already committed, `active_gen` is preserved.
    pub fn on_power_cut_or_restart(&mut self) -> TrialBootRebootOutcome {
        if self.trial_armed && !self.remote_ack_committed {
            let from_candidate = self.candidate_gen.unwrap_or(self.active_gen);
            self.active_gen = self.previous_gen;
            self.candidate_gen = None;
            self.trial_armed = false;
            self.remote_ack_committed = true;
            self.rollback_count = self.rollback_count.saturating_add(1);
            TrialBootRebootOutcome::RolledBack {
                from_candidate,
                to_gen: self.active_gen,
            }
        } else {
            TrialBootRebootOutcome::PreservedCommitted {
                active_gen: self.active_gen,
            }
        }
    }
}

/// Current status of one VM in a controller round.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum VmStatus {
    /// VM is running normally.
    Running,
    /// VM is paused and will resume after its bounded fault effect.
    Paused,
    /// VM has crashed because a process-kill effect was applied.
    Crashed,
    /// Crashed VM will restart after this simulation tick.
    Restarting { restart_at_tick: u64 },
    /// Paused VM will resume without restore at this tick.
    Resuming { resume_at_tick: u64 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FaultApplicationError {
    pub(crate) reason: FaultApplicationFailureReason,
    pub(crate) disposition: FaultApplicationFailureDisposition,
}

pub(crate) fn all_setup_complete(statuses: impl Iterator<Item = bool>) -> bool {
    let mut saw_vm = false;
    for status in statuses {
        saw_vm = true;
        if !status {
            return false;
        }
    }
    saw_vm
}

pub(crate) fn fault_vm_status(status: VmStatus) -> FaultVmStatus {
    match status {
        VmStatus::Running => FaultVmStatus::Running,
        VmStatus::Paused => FaultVmStatus::Paused,
        VmStatus::Crashed => FaultVmStatus::Crashed,
        VmStatus::Restarting { .. } => FaultVmStatus::Restarting,
        VmStatus::Resuming { .. } => FaultVmStatus::Resuming,
    }
}

pub(crate) fn core_vm_status(status: VmStatus) -> CoreVmStatus {
    match status {
        VmStatus::Running => CoreVmStatus::Running,
        VmStatus::Paused => CoreVmStatus::Paused,
        VmStatus::Crashed => CoreVmStatus::Crashed,
        VmStatus::Restarting { .. } => CoreVmStatus::Restarting,
        VmStatus::Resuming { .. } => CoreVmStatus::Resuming,
    }
}

pub(crate) fn checked_usize(value: u32) -> Result<usize, FaultApplicationError> {
    usize::try_from(value).map_err(|_| internal_application_error())
}

pub(crate) fn checked_usize_u64(value: u64) -> Result<usize, FaultApplicationError> {
    usize::try_from(value).map_err(|_| internal_application_error())
}

pub(crate) fn u32_targets_to_usize(values: &[u32]) -> Result<Vec<usize>, FaultApplicationError> {
    values.iter().copied().map(checked_usize).collect()
}

pub(crate) fn internal_application_error() -> FaultApplicationError {
    FaultApplicationError {
        reason: FaultApplicationFailureReason::InternalInvariant,
        disposition: FaultApplicationFailureDisposition::RolledBack,
    }
}

pub(crate) fn target_state_application_error() -> FaultApplicationError {
    FaultApplicationError {
        reason: FaultApplicationFailureReason::TargetStateChanged,
        disposition: FaultApplicationFailureDisposition::RolledBack,
    }
}

pub(crate) fn device_disappeared_application_error() -> FaultApplicationError {
    FaultApplicationError {
        reason: FaultApplicationFailureReason::DeviceDisappeared,
        disposition: FaultApplicationFailureDisposition::RolledBack,
    }
}

pub(crate) fn non_runnable_application_error() -> FaultApplicationError {
    FaultApplicationError {
        reason: FaultApplicationFailureReason::BackendRejected,
        disposition: FaultApplicationFailureDisposition::NonRunnable,
    }
}

pub(crate) fn validate_process_snapshot_effect(
    ledger: &FaultOutcomeLedger,
    target: u32,
    status: VmStatus,
    attempt_id: Option<FaultAttemptId>,
    has_pending_observation: bool,
) -> Result<(), FaultTransitionError> {
    let effect = match (status, attempt_id) {
        (VmStatus::Crashed, Some(attempt_id)) => {
            Some((attempt_id, FaultPlanEffect::ProcessKill { target }))
        }
        (VmStatus::Restarting { restart_at_tick }, Some(attempt_id)) => Some((
            attempt_id,
            FaultPlanEffect::ProcessRestart {
                target,
                restart_at_tick,
            },
        )),
        (VmStatus::Resuming { resume_at_tick }, Some(attempt_id)) => Some((
            attempt_id,
            FaultPlanEffect::ProcessPause {
                target,
                resume_at_tick,
            },
        )),
        (VmStatus::Running | VmStatus::Paused, Some(attempt_id)) if has_pending_observation => {
            let state = ledger
                .attempts
                .get(&attempt_id)
                .ok_or(FaultTransitionError::UnknownAttempt)?;
            match state.applicable_effect.as_ref() {
                Some(FaultPlanEffect::ProcessRestart {
                    target: effect_target,
                    ..
                }) if *effect_target == target => None,
                _ => return Err(FaultTransitionError::SnapshotPendingStateMismatch),
            }
        }
        (VmStatus::Restarting { .. } | VmStatus::Resuming { .. }, None)
        | (VmStatus::Running | VmStatus::Paused, Some(_)) => {
            return Err(FaultTransitionError::SnapshotPendingStateMismatch);
        }
        (VmStatus::Running | VmStatus::Paused | VmStatus::Crashed, None) => None,
    };
    if let Some((attempt_id, effect)) = effect {
        validate_pending_fault_effect(ledger, attempt_id, &effect)?;
    }
    Ok(())
}

/// Facts available when one controller operation finishes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CompletionFacts {
    pub(crate) mutation_started: bool,
    pub(crate) operation_failed: bool,
    pub(crate) poison_already_latched: bool,
}

/// Pure completion decision for a controller operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CompletionPlan {
    pub(crate) latch_first_failure: bool,
    pub(crate) return_original_result: bool,
}

/// Preserve the first failed mutation and never replace its diagnostic.
pub(crate) fn plan_completion(facts: CompletionFacts) -> CompletionPlan {
    CompletionPlan {
        latch_first_failure: facts.mutation_started
            && facts.operation_failed
            && !facts.poison_already_latched,
        return_original_result: true,
    }
}

/// Return the next bounded operation number without integer wraparound.
pub(crate) fn next_operation(current: u64) -> u64 {
    current.saturating_add(1)
}

/// Default bootstrap budget in simulation ticks when `SimulationConfig::bootstrap_budget` is unset.
pub(crate) const DEFAULT_BOOTSTRAP_BUDGET_TICKS: u64 = 10_000;

/// Convert a bootstrap budget expressed in simulation ticks into an exit budget
/// using the controller's scheduling quantum (`exits_per_tick = quantum.max(1)`).
pub(crate) fn restart_bootstrap_exit_budget(
    bootstrap_budget_ticks: Option<u64>,
    quantum: u64,
) -> u64 {
    bootstrap_budget_ticks
        .unwrap_or(DEFAULT_BOOTSTRAP_BUDGET_TICKS)
        .saturating_mul(quantum.max(1))
}

/// Outcome of the isolated reboot loop in `SimulationController::restart_vm`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RestartBootOutcome {
    /// Guest signaled `setup_complete` during the isolated reboot window.
    SetupComplete,
    /// Multi-VM peer exhausted its isolated reboot window without halting or
    /// panicking; leave it `Running` so it can finish boot/handshake during
    /// normal cluster rounds (`step_round` + `bridge_network_packets`).
    IsolatedBudgetExhaustedContinueRunning,
    /// Guest halted/panicked abnormally during reboot, or a single-VM guest
    /// exhausted its reboot budget without reaching `setup_complete`.
    Crashed,
}

impl RestartBootOutcome {
    pub(crate) fn target_status(self) -> VmStatus {
        match self {
            Self::SetupComplete | Self::IsolatedBudgetExhaustedContinueRunning => VmStatus::Running,
            Self::Crashed => VmStatus::Crashed,
        }
    }
}

/// Pure decision after one bounded reboot step in `restart_vm`.
///
/// Returns `None` while the isolated reboot loop should continue stepping, or
/// `Some(RestartBootOutcome)` when the loop should terminate.
pub(crate) fn evaluate_restart_boot_step(
    setup_complete: bool,
    halted: bool,
    exits_run: u64,
    exit_budget: u64,
    cluster_vm_count: usize,
) -> Option<RestartBootOutcome> {
    if setup_complete {
        return Some(RestartBootOutcome::SetupComplete);
    }
    if halted {
        return Some(RestartBootOutcome::Crashed);
    }
    if exits_run >= exit_budget {
        if cluster_vm_count > 1 {
            return Some(RestartBootOutcome::IsolatedBudgetExhaustedContinueRunning);
        }
        return Some(RestartBootOutcome::Crashed);
    }
    None
}

/// Decide whether the simulation loop should continue stepping after a round
/// observed `vms_running == 0`.
///
/// Stepping continues while any VM is running, has an in-flight restart or
/// resume transition (`Restarting` / `Resuming`), or is `Crashed` with an
/// initial snapshot and a future scheduled `ProcessRestart` after
/// `current_time_ns`. Permanently halted (`Paused`) or dead (`Crashed`) VMs
/// with no pending recovery still terminate cleanly.
pub(crate) fn should_continue_after_zero_running(
    vm_states: &[(VmStatus, bool)],
    schedule_faults: &[ScheduledFault],
    current_time_ns: u64,
) -> bool {
    if vm_states.iter().any(|(status, _)| {
        matches!(
            status,
            VmStatus::Running | VmStatus::Restarting { .. } | VmStatus::Resuming { .. }
        )
    }) {
        return true;
    }

    schedule_faults.iter().any(|scheduled| {
        scheduled.time_ns > current_time_ns
            && matches!(
                scheduled.fault,
                Fault::ProcessRestart { target }
                    if vm_states
                        .get(target)
                        .is_some_and(|&(status, has_initial_snapshot)| {
                            status == VmStatus::Crashed && has_initial_snapshot
                        })
            )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_mutation_latches_the_first_failure() {
        let plan = plan_completion(CompletionFacts {
            mutation_started: true,
            operation_failed: true,
            poison_already_latched: false,
        });
        assert!(plan.latch_first_failure);
        assert!(plan.return_original_result);
    }

    #[test]
    fn preflight_failure_does_not_poison_future_rounds() {
        let plan = plan_completion(CompletionFacts {
            mutation_started: false,
            operation_failed: true,
            poison_already_latched: false,
        });
        assert!(!plan.latch_first_failure);
        assert!(plan.return_original_result);
    }

    #[test]
    fn later_failure_cannot_replace_the_first_failure() {
        let plan = plan_completion(CompletionFacts {
            mutation_started: true,
            operation_failed: true,
            poison_already_latched: true,
        });
        assert!(!plan.latch_first_failure);
    }

    #[test]
    fn operation_numbers_saturate_instead_of_wrapping() {
        assert_eq!(next_operation(0), 1);
        assert_eq!(next_operation(u64::MAX), u64::MAX);
    }

    #[test]
    fn zero_running_continues_while_any_vm_is_restarting_or_resuming() {
        assert!(should_continue_after_zero_running(
            &[
                (VmStatus::Crashed, true),
                (
                    VmStatus::Restarting {
                        restart_at_tick: 12
                    },
                    true
                ),
            ],
            &[],
            1_000_000,
        ));
        assert!(should_continue_after_zero_running(
            &[
                (VmStatus::Paused, true),
                (VmStatus::Resuming { resume_at_tick: 8 }, true),
            ],
            &[],
            1_000_000,
        ));
    }

    #[test]
    fn zero_running_continues_for_future_scheduled_process_restart_of_crashed_vm() {
        let future_restart = [ScheduledFault::new(
            5_000_000,
            Fault::ProcessRestart { target: 1 },
        )];
        assert!(should_continue_after_zero_running(
            &[(VmStatus::Crashed, true), (VmStatus::Crashed, true)],
            &future_restart,
            2_000_000,
        ));
        // Already polled at current_time_ns -> must stop.
        assert!(!should_continue_after_zero_running(
            &[(VmStatus::Crashed, true), (VmStatus::Crashed, true)],
            &future_restart,
            5_000_000,
        ));
        // Missing initial snapshot cannot restart -> must stop.
        assert!(!should_continue_after_zero_running(
            &[(VmStatus::Crashed, true), (VmStatus::Crashed, false)],
            &future_restart,
            2_000_000,
        ));
        // Paused VM is not eligible for ProcessRestart -> must stop.
        assert!(!should_continue_after_zero_running(
            &[(VmStatus::Paused, true), (VmStatus::Paused, true)],
            &future_restart,
            2_000_000,
        ));
    }

    #[test]
    fn zero_running_stops_when_all_vms_are_permanently_halted_or_crashed() {
        assert!(!should_continue_after_zero_running(
            &[(VmStatus::Paused, true), (VmStatus::Paused, true)],
            &[],
            1_000_000,
        ));
        assert!(!should_continue_after_zero_running(
            &[(VmStatus::Crashed, true), (VmStatus::Crashed, true)],
            &[],
            1_000_000,
        ));
    }

    #[test]
    fn restart_bootstrap_exit_budget_scales_ticks_by_quantum() {
        assert_eq!(restart_bootstrap_exit_budget(None, 50), 500_000);
        assert_eq!(restart_bootstrap_exit_budget(Some(10_000), 50), 500_000);
        assert_eq!(restart_bootstrap_exit_budget(Some(250), 0), 250);
        assert_eq!(restart_bootstrap_exit_budget(Some(u64::MAX), 2), u64::MAX);
    }

    #[test]
    fn restart_boot_step_leaves_healthy_multi_vm_peer_running_and_crashes_on_halt() {
        assert_eq!(
            evaluate_restart_boot_step(true, false, 100, 100, 1),
            Some(RestartBootOutcome::SetupComplete)
        );
        assert_eq!(RestartBootOutcome::SetupComplete.target_status(), VmStatus::Running);

        assert_eq!(
            evaluate_restart_boot_step(false, false, 99, 100, 2),
            None
        );

        assert_eq!(
            evaluate_restart_boot_step(false, false, 100, 100, 2),
            Some(RestartBootOutcome::IsolatedBudgetExhaustedContinueRunning)
        );
        assert_eq!(
            RestartBootOutcome::IsolatedBudgetExhaustedContinueRunning.target_status(),
            VmStatus::Running
        );

        assert_eq!(
            evaluate_restart_boot_step(false, false, 100, 100, 1),
            Some(RestartBootOutcome::Crashed)
        );
        assert_eq!(
            evaluate_restart_boot_step(false, true, 12, 100, 2),
            Some(RestartBootOutcome::Crashed)
        );
        assert_eq!(RestartBootOutcome::Crashed.target_status(), VmStatus::Crashed);
    }

    #[test]
    fn virtual_relay_state_toggles_forwarding_and_direct_p2p_fallback() {
        assert!(VirtualRelayState::is_virtual_relay_slot(
            VIRTUAL_RELAY_VM_ID,
            COHORT_NODE_COUNT
        ));
        assert!(!VirtualRelayState::is_virtual_relay_slot(0, COHORT_NODE_COUNT));
        assert!(!VirtualRelayState::is_virtual_relay_slot(
            VIRTUAL_RELAY_VM_ID,
            2
        ));

        let mut relay = VirtualRelayState::new();
        assert!(relay.is_forwarding_enabled());
        assert!(!relay.is_direct_p2p_fallback_active());
        assert!(relay.can_vm_reach_relay(0));

        assert!(relay.kill());
        assert!(!relay.kill());
        assert!(!relay.is_forwarding_enabled());
        assert!(relay.is_process_killed());
        assert!(relay.is_direct_p2p_fallback_active());
        assert!(!relay.can_vm_reach_relay(0));
        assert_eq!(relay.kill_count(), 1);

        assert!(relay.restart());
        assert!(!relay.restart());
        assert!(relay.is_forwarding_enabled());
        assert!(!relay.is_direct_p2p_fallback_active());
        assert!(relay.can_vm_reach_relay(0));
        assert_eq!(relay.restart_count(), 1);

        relay.partition_from(&[0, 1, 2]);
        assert!(!relay.is_forwarding_enabled());
        assert!(relay.is_direct_p2p_fallback_active());
        assert!(!relay.can_vm_reach_relay(2));
        assert_eq!(relay.partition_count(), 1);

        relay.heal_partitions();
        assert!(relay.is_forwarding_enabled());
        assert!(!relay.is_direct_p2p_fallback_active());
        assert!(relay.can_vm_reach_relay(2));
        assert_eq!(relay.heal_count(), 1);
    }

    #[test]
    fn trial_boot_rolls_back_before_remote_ack_and_commits_after_remote_ack() {
        let mut state = TrialBootState::new(1);
        assert_eq!(state.active_gen, 1);
        assert!(state.remote_ack_committed);
        assert!(!state.trial_armed);

        state.arm_trial(2).expect("arm candidate gen 2");
        assert_eq!(state.active_gen, 2);
        assert_eq!(state.previous_gen, 1);
        assert_eq!(state.candidate_gen, Some(2));
        assert!(state.trial_armed);
        assert!(!state.remote_ack_committed);

        // Power-cut before remote_ack must automatically roll back to gen 1.
        assert_eq!(
            state.on_power_cut_or_restart(),
            TrialBootRebootOutcome::RolledBack {
                from_candidate: 2,
                to_gen: 1,
            }
        );
        assert_eq!(state.active_gen, 1);
        assert_eq!(state.candidate_gen, None);
        assert!(!state.trial_armed);
        assert!(state.remote_ack_committed);
        assert_eq!(state.rollback_count, 1);

        // Second reboot after rollback is idempotent and stays on gen 1.
        assert_eq!(
            state.on_power_cut_or_restart(),
            TrialBootRebootOutcome::PreservedCommitted { active_gen: 1 }
        );
        assert_eq!(state.rollback_count, 1);

        // Arm candidate gen 3 and receive remote_ack before reboot.
        state.arm_trial(3).expect("arm candidate gen 3");
        assert_eq!(state.commit_remote_ack(), Ok(3));
        assert_eq!(state.active_gen, 3);
        assert_eq!(state.previous_gen, 3);
        assert_eq!(state.candidate_gen, None);
        assert!(!state.trial_armed);
        assert!(state.remote_ack_committed);
        assert_eq!(state.commit_count, 1);

        // Subsequent power-cut / restart must preserve committed gen 3.
        assert_eq!(
            state.on_power_cut_or_restart(),
            TrialBootRebootOutcome::PreservedCommitted { active_gen: 3 }
        );
        assert_eq!(state.active_gen, 3);
        assert_eq!(state.rollback_count, 1);
    }
}
