//! Pure deterministic replay/evidence core for ChaosControl.
//!
//! This crate is the single Rust-owned authority for replay verdict DTOs,
//! artifact hash DTOs, snapshot reference DTOs, replay class values, snapshot
//! validation status values, and the fail-closed validation decisions shared
//! by `chaoscontrol-explore` (emitter) and `chaoscontrol-evidence` (gates).
//!
//! Boundaries (see `.cairn/archive/2026-08-04-extract-replay-evidence-core/`):
//!
//! - Pure logic over in-memory DTOs only. No filesystem, VM, clock, process,
//!   KVM, environment, or receipt-writing effects live here.
//! - Public JSON field names are stable. Shell crates re-export these DTOs or
//!   adapt their stricter views onto them.
//! - Validation proves DTO syntax, artifact-reference consistency, replay
//!   class admissibility, and bounded anti-claim wording. It does not prove
//!   global deterministic hypervisor behavior or release readiness.

pub mod claims;
pub mod classify;
pub mod dto;
pub mod hypervisor_continuum;
pub mod non_null_option;
pub mod schedule_derivation;
pub mod validate;

pub use dto::{
    ArtifactHash, ReplayClass, ReplayCommandContext, ReplayParentSnapshotRef,
    ReplayScheduleVariant, ReplaySnapshotValidation, ReplayVerdict, SnapshotValidationStatus,
    NOT_REPRODUCED_EXIT_STATUS, REPLAY_VERDICT_SCHEMA_VERSION, REPRODUCED_EXIT_STATUS,
};
pub use hypervisor_continuum::{
    require_single_vcpu, AdversarialFaultClass, CampaignOutcome, CampaignSummaryV1,
    CanonicalSdkAssertion, HypervisorContinuumError, KilnFailureTraceEventV1, KilnFailureTraceV1,
    PvhDerivationReceiptV1, RepeatabilityGateReceiptV1, RepeatabilityGateStatus,
    SdkAssertionOutcome, VeinInvariantBinding, CONTINUUM_CAMPAIGN_SUMMARY_SCHEMA_V1,
    KILN_FAILURE_TRACE_SCHEMA_V1, PVH_DERIVATION_RECEIPT_SCHEMA_V1, REPEATABILITY_GATE_FAIL_TOKEN,
    REPEATABILITY_GATE_PASS_TOKEN, REPEATABILITY_GATE_RECEIPT_SCHEMA_V1,
};
pub use schedule_derivation::{
    canonical_fault_schedule_digest, enforce_single_vcpu, is_canonical_blake3_hex,
    FaultScheduleEvent, MantleCommitDerivationWireV1, ScheduleDerivationError,
    ScheduleDerivationV1, ScheduleRebaseVerdict, ScheduleTraceVerdict,
    COMMIT_DERIVATION_DOMAIN_V1, COMMIT_DERIVATION_SCHEMA_V1, REQUIRED_VCPUS,
};
pub use validate::{
    ValidationError, CURRENT_SNAPSHOT_CODEC, CURRENT_SNAPSHOT_SCHEMA_VERSION, FILE_STORE_KIND,
    REPLAY_CLASSES, REQUIRED_REPLAY_CLASS, SNAPSHOT_STATUSES, SUPPORTED_SNAPSHOT_CODECS,
    SUPPORTED_SNAPSHOT_SCHEMA_VERSIONS,
};
