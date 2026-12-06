//! Pure multi-VM round, fault, and observation commit plans.
//!
//! The controller shell supplies observations and performs effects. This module
//! decides whether a failed operation permanently poisons later execution.

// r[impl chaoscontrol.architecture_modules.controller]
// r[impl chaoscontrol.architecture_modules.boundary]

use chaoscontrol_fault::faults::Fault;
use chaoscontrol_fault::outcomes::{
    validate_pending_fault_effect, FaultApplicationFailureDisposition,
    FaultApplicationFailureReason, FaultAttemptId, FaultOutcomeLedger, FaultPlanEffect,
    FaultTransitionError, FaultVmStatus,
};
use chaoscontrol_fault::schedule::ScheduledFault;
use chaoscontrol_sim_core::CoreVmStatus;
use serde::{Deserialize, Serialize};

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
}
