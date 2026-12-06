#![allow(unknown_lints)]
#![allow(
    explicit_defaults,
    reason = "exploration shell preserves serde backward-compat defaults and external VMM config defaults"
)]
#![allow(
    ambient_clock,
    reason = "exploration shell measures host-side run and round durations"
)]

//! Coverage-guided exploration engine for ChaosControl.
//!
//! This crate implements the core "multiverse" exploration loop that makes
//! ChaosControl valuable for distributed system testing:
//!
//! 1. **Fork-from-snapshot** to create parallel simulation branches
//! 2. **Coverage collection** from guest VMs
//! 3. **Coverage-guided search** to explore the state space efficiently
//!
//! # Architecture
//!
//! The exploration loop works like AFL/libFuzzer applied to distributed systems:
//!
//! ```text
//! 1. Boot simulation → run until interesting state → SNAPSHOT
//! 2. From snapshot, create N branches with different:
//!    - Fault schedules (different network partitions, crashes, etc.)
//!    - Random seeds (different guest-visible randomness)
//!    - Input sequences (different client requests)
//! 3. Run each branch for M ticks
//! 4. Collect: coverage bitmaps, assertion results, crashes
//! 5. Score each branch by coverage novelty
//! 6. Keep branches that found new coverage → add to frontier
//! 7. From frontier, select highest-scoring snapshots → go to step 2
//! 8. Repeat until time budget exhausted
//! ```
//!
//! # Example Usage
//!
//! ```no_run
//! use chaoscontrol_explore::explorer::{Explorer, ExplorerConfig};
//! use chaoscontrol_explore::report::format_report;
//! use chaoscontrol_vmm::vm::VmConfig;
//!
//! let config = ExplorerConfig {
//!     num_vms: 3,
//!     vm_config: VmConfig::default(),
//!     kernel_path: "/path/to/vmlinux".to_string(),
//!     initrd_path: Some("/path/to/initrd".to_string()),
//!     seed: 42,
//!     branch_factor: 8,
//!     ticks_per_branch: 1000,
//!     max_rounds: 100,
//!     ..Default::default()
//! };
//!
//! let mut explorer = Explorer::new(config);
//! let report = explorer.run().unwrap();
//!
//! println!("{}", format_report(&report));
//! ```
//!
//! # Module Structure
//!
//! - [`coverage`] — Coverage bitmap collection and comparison (AFL-style)
//! - [`frontier`] — Priority queue of interesting simulation states
//! - [`mutator`] — Generates variant fault schedules from a base
//! - [`corpus`] — Stores interesting inputs/schedules found so far
//! - [`explorer`] — The main exploration loop
//! - [`report`] — Exploration session reports
//!
//! # Determinism
//!
//! All exploration is deterministic given the same seed. The explorer uses
//! seeded RNGs throughout and avoids HashMaps (using BTreeMap instead).

pub mod assertion_checkpoints;
pub mod assertion_report;
pub mod assertion_summary;
mod assertion_summary_validation;
pub mod assertion_summary_writer;
pub mod bounded_json;
pub mod branch_recovery;
pub mod bug;
pub mod campaign;
pub mod campaign_adapter;
pub mod candidate_review;
pub mod candidate_validation;
pub mod checkpoint;
pub mod corpus;
pub mod coverage;
pub mod dashboard_types;
pub mod diagnostic_run;
pub mod explorer;
pub mod findings;
pub mod frontier;
pub mod frontier_timeline;
pub mod initrd;
pub mod input_tree;
pub mod investigation;
pub mod marker_branching;
pub mod memory;
pub mod minimizer;
pub mod mutator;
mod non_null_option;
pub mod outcomes;
pub mod probe_drift;
pub mod probe_outcome;
pub mod probe_receipt;
pub mod profile;
pub mod protocol_novelty;
pub mod repeatability;
pub mod repeatability_gate;
pub mod replay_verdict;
pub mod report;
pub mod run_summary;
#[cfg(feature = "dashboard")]
pub mod server;
pub mod signal;
pub mod symbolized_coverage;
#[cfg(test)]
mod test_support;
pub mod validated_config;
pub mod worker;

// Re-export main types for convenience
pub use campaign::{
    load_campaign_progress, resolve_auto_workers_per_seed, resolve_workers_per_seed,
    save_campaign_progress, CampaignConfig, CampaignProgress, CampaignReport, CampaignRunner,
    SerializableCampaignConfig,
};

/// Construct a [`SimulationController`] and immediately bind per-thread POSIX
/// timers (`SIGEV_THREAD_ID`) on the calling thread.
///
/// Multi-threaded callers (parallel campaign seeds and worker pools) must
/// never fall back to process-wide `setitimer(ITIMER_REAL)`, because sibling
/// threads overwrite the shared timer and Linux may deliver `SIGALRM` to an
/// idle coordinator thread instead of a vCPU parked in `kvm_vcpu_block`.
pub fn new_thread_bound_controller(
    config: chaoscontrol_vmm::controller::SimulationConfig,
) -> Result<chaoscontrol_vmm::controller::SimulationController, chaoscontrol_vmm::vm::VmError> {
    let mut controller = chaoscontrol_vmm::controller::SimulationController::new(config)?;
    controller.init_thread_timers()?;
    Ok(controller)
}
pub use checkpoint::{
    bind_moment, branch_identity, export_checkpoint_bugs, export_checkpoint_bugs_with_filter,
    inspect_bug, inspect_snapshot, list_bugs_with_filter, list_snapshot_references,
    load_checkpoint, load_parent_snapshot, load_serializable_bug, load_serializable_bug_artifact,
    parse_register_assignment, plan_restore, plan_restore_with_snapshot_check,
    resolve_bug_selector, save_checkpoint, validate_memory_probe, validate_snapshot_vcpu_count,
    validate_snapshot_vm_count, verify_checkpoint, verify_checkpoint_with_digest,
    verify_checkpoint_with_options, BugInspection, BugListEntry, BugListFilter, BugSelector,
    CampaignJournalBinding, CheckpointAdmissionMode, CheckpointBugExportError,
    CheckpointBugExportFilter, CheckpointBugExportSummary, CheckpointConfig, CheckpointError,
    CheckpointVerification, CheckpointVerificationIssue, ExplorationCheckpoint,
    LoadedParentSnapshot, MomentReference, ProbeRegister, RestorePlan, SerializableBug,
    SerializableFault, SerializableSchedule, SerializableScheduledFault, SnapshotInspection,
    SnapshotReferenceList, SnapshotReferenceSummary,
};
pub use corpus::{BugReport, Corpus, CorpusEntry, CorpusStats};
pub use coverage::{CoverageBitmap, CoverageCollector, CoverageStats};
pub use dashboard_types::{
    DashboardBug, DashboardConfig, DashboardEvent, DashboardNetworkStats, DashboardState,
};
pub use explorer::{
    AssertionDetail, AssertionStats, BranchResult, ExplorationMode, ExplorationReport,
    ExplorationStats, ExploreError, Explorer, ExplorerConfig, RoundHistory, RoundReport,
};
pub use frontier::{Frontier, FrontierEntry};
pub use input_tree::{alternatives_to_overrides, select_alternatives, ChoiceAlternative};
pub use minimizer::{MinimizeConfig, MinimizeResult, Minimizer};
pub use mutator::{MutationConfig, ScheduleMutator};
pub use initrd::{InitrdPackReceipt, InitrdPackSchemaV1, INITRD_PACK_SCHEMA};
pub use repeatability_gate::{
    RepeatabilityGateReceipt, RepeatabilityGateSchemaV1, REPEATABILITY_GATE_SCHEMA,
};
pub use candidate_review::{
    CandidateReviewReceipt, CandidateReviewSchemaV1, CANDIDATE_REVIEW_SCHEMA,
};
pub use candidate_validation::{
    CandidateValidationReceipt, CandidateValidationSchemaV1, CANDIDATE_VALIDATION_SCHEMA,
};
pub use run_summary::{
    CampaignSummarySchemaV1, CampaignSummaryV1, RunOutcome, RunSummarySchemaV1, RunSummaryV1,
    CAMPAIGN_SUMMARY_SCHEMA, RUN_SUMMARY_SCHEMA,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_module_exports() {
        // Verify all main types are accessible
        let _ = CoverageBitmap::new();
        let _ = CoverageCollector::new(0);
        let _ = Corpus::new();
        let _ = Frontier::new(10);
        let _ = ScheduleMutator::new(42);
        let _ = ExplorerConfig::default();
    }
}
