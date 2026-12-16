//! Rebaseable single-vCPU KVM fault-schedule execution and fix certification.
//!
//! Rebases a recorded failing virtual-clock/IRQ fault schedule
//! ([`ScheduleDerivationV1`]) onto a candidate fix `guest_tree_id`, re-executing
//! the exact recorded fault sequence under strict `REQUIRED_VCPUS = 1`
//! enforcement and emitting a BLAKE3-pinned [`ScheduleRebaseReceiptV1`].
//!
//! Outcomes:
//! - [`ScheduleRebaseVerdict::FixCertified`]: candidate fix eliminated the
//!   recorded bug oracle while honoring every virtual-clock tick and IRQ event.
//! - [`ScheduleRebaseVerdict::BugPersists`]: candidate fix still reproduced
//!   the recorded bug oracle under the exact fault schedule.
//! - [`ScheduleRebaseVerdict::EarlyCutoffReused`]: candidate's fault-reachable
//!   guest slice matched a verified failing run, reusing the failing verdict
//!   without re-running the full KVM replay.
//! - [`ScheduleRebaseVerdict::ScheduleDiverged`]: candidate fix diverged from
//!   the deterministic virtual-clock/IRQ sequence (fail-closed).
//! - [`ScheduleRebaseVerdict::InvalidSmpNonClaim`]: baseline, request, or
//!   runtime violated `REQUIRED_VCPUS = 1` (fail-closed, never certifies).

use std::collections::BTreeMap;

use chaoscontrol_fault::faults::Fault;
use chaoscontrol_fault::outcomes::NANOSECONDS_PER_SIMULATION_TICK;
use chaoscontrol_fault::schedule::FaultSchedule;
use chaoscontrol_replay_evidence_core::schedule_derivation::{
    is_canonical_blake3_hex, FaultScheduleEvent, ScheduleDerivationError, ScheduleDerivationV1,
    ScheduleRebaseVerdict, ScheduleTraceVerdict, COMMIT_DERIVATION_SCHEMA_V1, REQUIRED_VCPUS,
};
use serde::{Deserialize, Serialize};
use snafu::Snafu;

/// Schema version identifier for [`ScheduleRebaseReceiptV1`].
pub const SCHEDULE_REBASE_RECEIPT_SCHEMA_V1: &str = "chaoscontrol.schedule-rebase-receipt.v1";

/// Domain-separation tag for canonical BLAKE3 [`ScheduleRebaseReceiptV1`] digests.
pub const SCHEDULE_REBASE_RECEIPT_DOMAIN_V1: &str = "chaoscontrol.schedule-rebase-receipt.v1";

/// Default virtual nanoseconds per simulation tick for [`events_from_fault_schedule`].
pub const DEFAULT_NANOSECONDS_PER_TICK: u64 = NANOSECONDS_PER_SIMULATION_TICK;

/// Fail-closed errors returned when preparing, executing, or verifying a schedule rebase.
#[derive(Debug, Snafu)]
#[snafu(visibility(pub))]
pub enum ScheduleRebaseError {
    #[snafu(display("schedule derivation validation failed: {source}"))]
    Derivation { source: ScheduleDerivationError },
    #[snafu(display("baseline trace verdict did not reproduce a bug; nothing to rebase"))]
    BaselineDidNotReproduce,
    #[snafu(display("{field}: expected canonical 64-character lowercase hexadecimal BLAKE3 digest"))]
    InvalidHexDigest { field: &'static str },
    #[snafu(display("tick_ns must be greater than zero"))]
    InvalidTickDuration,
    #[snafu(display("cached failing slice verdict failed verification: {message}"))]
    InvalidCachedSliceVerdict { message: String },
    #[snafu(display("failed to serialize fault payload: {message}"))]
    FaultSerialization { message: String },
    #[snafu(display("schedule rebase executor error: {message}"))]
    Executor { message: String },
    #[snafu(display(
        "receipt_digest mismatch (possible tamper): expected {expected}, found {found}"
    ))]
    ReceiptDigestMismatch { expected: String, found: String },
    #[snafu(display("receipt invariant violation: {message}"))]
    ReceiptInvariantViolation { message: String },
}

impl From<ScheduleDerivationError> for ScheduleRebaseError {
    fn from(source: ScheduleDerivationError) -> Self {
        Self::Derivation { source }
    }
}

/// Convert a [`FaultSchedule`] from `chaoscontrol-fault` into canonical
/// single-vCPU [`FaultScheduleEvent`] entries pinned by BLAKE3 payload digests.
pub fn events_from_fault_schedule(
    schedule: &FaultSchedule,
    tick_ns: u64,
) -> Result<Vec<FaultScheduleEvent>, ScheduleRebaseError> {
    if tick_ns == 0 {
        return Err(ScheduleRebaseError::InvalidTickDuration);
    }
    let mut events = Vec::with_capacity(schedule.total());
    for entry in schedule.faults() {
        let payload_bytes = serde_json::to_vec(&entry.fault).map_err(|err| {
            ScheduleRebaseError::FaultSerialization {
                message: err.to_string(),
            }
        })?;
        let payload_digest = blake3::hash(&payload_bytes).to_hex().to_string();
        let target_vm = entry
            .fault
            .target()
            .map(|idx| u32::try_from(idx).unwrap_or(u32::MAX))
            .unwrap_or(0);
        let irq_vector = match &entry.fault {
            Fault::InjectInterrupt { irq, .. } => Some(*irq),
            _ => None,
        };
        events.push(FaultScheduleEvent {
            virtual_tick: entry.time_ns / tick_ns,
            virtual_time_ns: entry.time_ns,
            target_vm,
            target_vcpu: 0,
            irq_vector,
            fault_kind: entry.fault.type_name().to_string(),
            payload_digest,
            label: entry.label.clone(),
        });
    }
    Ok(events)
}

/// Candidate fix rebase request against a recorded failing fault schedule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduleRebaseRequest {
    /// Candidate fix guest tree BLAKE3 digest (64 lowercase hex chars).
    pub candidate_guest_tree_id: String,
    /// Requested vCPU count; anything other than [`REQUIRED_VCPUS`] fails closed
    /// with [`ScheduleRebaseVerdict::InvalidSmpNonClaim`].
    pub candidate_vcpu_count: u32,
    /// Optional replacement initial snapshot hash if the candidate changed boot state.
    pub candidate_initial_snapshot_hash: Option<String>,
    /// Optional BLAKE3 digest of the candidate's fault-reachable guest code/data slice.
    pub candidate_fault_reachable_slice_digest: Option<String>,
    /// Verified failing trace verdicts indexed by `fault_reachable_slice_digest`
    /// for early-cutoff reuse without full KVM replay.
    pub verified_failing_slices: BTreeMap<String, ScheduleTraceVerdict>,
}

impl ScheduleRebaseRequest {
    /// Build a single-vCPU rebase request for `candidate_guest_tree_id`.
    #[must_use]
    pub fn new(candidate_guest_tree_id: String) -> Self {
        Self {
            candidate_guest_tree_id,
            candidate_vcpu_count: REQUIRED_VCPUS,
            candidate_initial_snapshot_hash: None,
            candidate_fault_reachable_slice_digest: None,
            verified_failing_slices: BTreeMap::new(),
        }
    }

    /// Override the requested vCPU count (values != 1 fail closed as `InvalidSmpNonClaim`).
    #[must_use]
    pub fn with_vcpu_count(mut self, vcpu_count: u32) -> Self {
        self.candidate_vcpu_count = vcpu_count;
        self
    }

    /// Attach a candidate-specific initial snapshot hash.
    #[must_use]
    pub fn with_initial_snapshot_hash(mut self, snapshot_hash: String) -> Self {
        self.candidate_initial_snapshot_hash = Some(snapshot_hash);
        self
    }

    /// Attach the candidate's fault-reachable guest slice BLAKE3 digest for early-cutoff lookup.
    #[must_use]
    pub fn with_fault_reachable_slice_digest(mut self, slice_digest: String) -> Self {
        self.candidate_fault_reachable_slice_digest = Some(slice_digest);
        self
    }

    /// Register a previously verified failing trace verdict keyed by its
    /// `fault_reachable_slice_digest`.
    #[must_use]
    pub fn with_verified_failing_slice(
        mut self,
        slice_digest: String,
        verdict: ScheduleTraceVerdict,
    ) -> Self {
        self.verified_failing_slices.insert(slice_digest, verdict);
        self
    }
}

/// Raw deterministic observation returned by a [`ScheduleRebaseExecutor`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScheduleExecutionObservation {
    /// Actual vCPU count executed by the VMM backend.
    pub vcpu_count: u32,
    /// Exact sequence of virtual-clock/IRQ fault events applied during replay.
    pub applied_events: Vec<FaultScheduleEvent>,
    /// True if the recorded bug oracle fired during candidate execution.
    pub bug_reproduced: bool,
    /// Optional failing assertion ID observed when `bug_reproduced` is true.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bug_assertion_id: Option<u64>,
    /// Final virtual-clock tick reached by the candidate run.
    pub final_virtual_tick: u64,
    /// Canonical 64-hex BLAKE3 digest of the observed execution trace.
    pub observed_trace_digest: String,
    /// Optional 64-hex BLAKE3 digest of the fault-reachable guest slice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fault_reachable_slice_digest: Option<String>,
    /// Non-empty diagnostic if the executor detected nondeterministic schedule drift.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub divergence_reason: Option<String>,
}

/// Execution boundary that replays a single-vCPU [`ScheduleDerivationV1`] against a guest tree.
pub trait ScheduleRebaseExecutor {
    /// Re-execute `derivation` and report the exact applied fault sequence and oracle outcome.
    fn execute_schedule(
        &self,
        derivation: &ScheduleDerivationV1,
    ) -> Result<ScheduleExecutionObservation, ScheduleRebaseError>;
}

/// BLAKE3-pinned receipt certifying the outcome of rebasing a recorded failing
/// single-vCPU fault schedule onto a candidate fix `guest_tree_id`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScheduleRebaseReceiptV1 {
    pub schema_version: String,
    pub mantle_schema_version: String,
    pub vcpu_count: u32,
    pub baseline_derivation_id: String,
    pub baseline_guest_tree_id: String,
    pub baseline_verdict_digest: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub candidate_derivation_id: Option<String>,
    pub candidate_guest_tree_id: String,
    pub fault_schedule_digest: String,
    pub seed: u64,
    pub verdict: ScheduleRebaseVerdict,
    pub executor_invoked: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub candidate_trace_verdict: Option<ScheduleTraceVerdict>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reused_verdict_digest: Option<String>,
    pub diagnostic: String,
    pub receipt_digest: String,
}

impl ScheduleRebaseReceiptV1 {
    /// Recompute the canonical domain-separated BLAKE3 digest over all receipt fields.
    #[must_use]
    pub fn compute_receipt_digest(&self) -> String {
        let mut frame = Blake3Frame::new(SCHEDULE_REBASE_RECEIPT_DOMAIN_V1);
        frame.text("schema_version", &self.schema_version);
        frame.text("mantle_schema_version", &self.mantle_schema_version);
        frame.u32_le("vcpu_count", self.vcpu_count);
        frame.text("baseline_derivation_id", &self.baseline_derivation_id);
        frame.text("baseline_guest_tree_id", &self.baseline_guest_tree_id);
        frame.text("baseline_verdict_digest", &self.baseline_verdict_digest);
        frame.opt_text(
            "candidate_derivation_id",
            self.candidate_derivation_id.as_deref(),
        );
        frame.text("candidate_guest_tree_id", &self.candidate_guest_tree_id);
        frame.text("fault_schedule_digest", &self.fault_schedule_digest);
        frame.u64_le("seed", self.seed);
        frame.text("verdict", self.verdict.as_str());
        frame.bytes("executor_invoked", &[u8::from(self.executor_invoked)]);
        frame.opt_text(
            "candidate_trace_verdict_digest",
            self.candidate_trace_verdict
                .as_ref()
                .map(|verdict| verdict.verdict_digest.as_str()),
        );
        frame.opt_text(
            "reused_verdict_digest",
            self.reused_verdict_digest.as_deref(),
        );
        frame.text("diagnostic", &self.diagnostic);
        frame.finish_hex()
    }

    /// Fail-closed verification of receipt schema, BLAKE3 integrity, SMP non-claim,
    /// and verdict-specific proof invariants.
    pub fn verify(&self) -> Result<(), ScheduleRebaseError> {
        if self.schema_version != SCHEDULE_REBASE_RECEIPT_SCHEMA_V1 {
            return Err(ScheduleRebaseError::ReceiptInvariantViolation {
                message: format!(
                    "unsupported receipt schema_version {:?}, expected {SCHEDULE_REBASE_RECEIPT_SCHEMA_V1}",
                    self.schema_version
                ),
            });
        }
        if self.mantle_schema_version != COMMIT_DERIVATION_SCHEMA_V1 {
            return Err(ScheduleRebaseError::ReceiptInvariantViolation {
                message: format!(
                    "unsupported mantle_schema_version {:?}, expected {COMMIT_DERIVATION_SCHEMA_V1}",
                    self.mantle_schema_version
                ),
            });
        }
        require_hex("baseline_derivation_id", &self.baseline_derivation_id)?;
        require_hex("baseline_guest_tree_id", &self.baseline_guest_tree_id)?;
        require_hex("baseline_verdict_digest", &self.baseline_verdict_digest)?;
        require_hex("candidate_guest_tree_id", &self.candidate_guest_tree_id)?;
        require_hex("fault_schedule_digest", &self.fault_schedule_digest)?;
        require_hex("receipt_digest", &self.receipt_digest)?;

        if let Some(candidate_id) = self.candidate_derivation_id.as_deref() {
            require_hex("candidate_derivation_id", candidate_id)?;
        }
        if let Some(reused) = self.reused_verdict_digest.as_deref() {
            require_hex("reused_verdict_digest", reused)?;
        }

        let expected = self.compute_receipt_digest();
        if self.receipt_digest != expected {
            return Err(ScheduleRebaseError::ReceiptDigestMismatch {
                expected,
                found: self.receipt_digest.clone(),
            });
        }

        match self.verdict {
            ScheduleRebaseVerdict::FixCertified => {
                self.require_single_vcpu_receipt("fix_certified")?;
                if !self.executor_invoked {
                    return Err(ScheduleRebaseError::ReceiptInvariantViolation {
                        message: "fix_certified requires actual single-vCPU replay execution"
                            .to_string(),
                    });
                }
                let trace = self.require_valid_candidate_trace("fix_certified")?;
                if trace.bug_reproduced {
                    return Err(ScheduleRebaseError::ReceiptInvariantViolation {
                        message: "fix_certified conflicts with bug_reproduced == true".to_string(),
                    });
                }
            }
            ScheduleRebaseVerdict::BugPersists => {
                self.require_single_vcpu_receipt("bug_persists")?;
                if !self.executor_invoked {
                    return Err(ScheduleRebaseError::ReceiptInvariantViolation {
                        message: "bug_persists requires actual single-vCPU replay execution"
                            .to_string(),
                    });
                }
                let trace = self.require_valid_candidate_trace("bug_persists")?;
                if !trace.bug_reproduced {
                    return Err(ScheduleRebaseError::ReceiptInvariantViolation {
                        message: "bug_persists conflicts with bug_reproduced == false".to_string(),
                    });
                }
            }
            ScheduleRebaseVerdict::EarlyCutoffReused => {
                self.require_single_vcpu_receipt("early_cutoff_reused")?;
                if self.executor_invoked {
                    return Err(ScheduleRebaseError::ReceiptInvariantViolation {
                        message: "early_cutoff_reused must not claim full replay execution"
                            .to_string(),
                    });
                }
                if self.reused_verdict_digest.is_none() {
                    return Err(ScheduleRebaseError::ReceiptInvariantViolation {
                        message: "early_cutoff_reused requires reused_verdict_digest".to_string(),
                    });
                }
            }
            ScheduleRebaseVerdict::ScheduleDiverged => {
                self.require_single_vcpu_receipt("schedule_diverged")?;
                if self.candidate_trace_verdict.is_some() {
                    return Err(ScheduleRebaseError::ReceiptInvariantViolation {
                        message: "schedule_diverged must fail closed without a trace verdict"
                            .to_string(),
                    });
                }
                if self.diagnostic.is_empty() {
                    return Err(ScheduleRebaseError::ReceiptInvariantViolation {
                        message: "schedule_diverged requires a non-empty diagnostic".to_string(),
                    });
                }
            }
            ScheduleRebaseVerdict::InvalidSmpNonClaim => {
                if self.vcpu_count == REQUIRED_VCPUS {
                    return Err(ScheduleRebaseError::ReceiptInvariantViolation {
                        message: "invalid_smp_non_claim requires vcpu_count != 1".to_string(),
                    });
                }
                if self.candidate_trace_verdict.is_some() {
                    return Err(ScheduleRebaseError::ReceiptInvariantViolation {
                        message: "invalid_smp_non_claim must never emit a certified trace verdict"
                            .to_string(),
                    });
                }
            }
        }

        Ok(())
    }

    fn require_single_vcpu_receipt(&self, label: &str) -> Result<(), ScheduleRebaseError> {
        if self.vcpu_count != REQUIRED_VCPUS {
            return Err(ScheduleRebaseError::ReceiptInvariantViolation {
                message: format!(
                    "{label} requires vcpu_count == {REQUIRED_VCPUS}, got {}",
                    self.vcpu_count
                ),
            });
        }
        Ok(())
    }

    fn require_valid_candidate_trace(
        &self,
        label: &str,
    ) -> Result<&ScheduleTraceVerdict, ScheduleRebaseError> {
        let trace = self.candidate_trace_verdict.as_ref().ok_or_else(|| {
            ScheduleRebaseError::ReceiptInvariantViolation {
                message: format!("{label} requires a sealed candidate_trace_verdict"),
            }
        })?;
        trace.validate_self()?;
        if let Some(candidate_id) = self.candidate_derivation_id.as_deref() {
            if trace.derivation_id != candidate_id {
                return Err(ScheduleRebaseError::ReceiptInvariantViolation {
                    message: format!(
                        "{label}: candidate_trace_verdict.derivation_id conflicts with candidate_derivation_id"
                    ),
                });
            }
        }
        if trace.guest_tree_id != self.candidate_guest_tree_id {
            return Err(ScheduleRebaseError::ReceiptInvariantViolation {
                message: format!(
                    "{label}: candidate_trace_verdict.guest_tree_id conflicts with candidate_guest_tree_id"
                ),
            });
        }
        if trace.fault_schedule_digest != self.fault_schedule_digest {
            return Err(ScheduleRebaseError::ReceiptInvariantViolation {
                message: format!(
                    "{label}: candidate_trace_verdict.fault_schedule_digest conflicts with fault_schedule_digest"
                ),
            });
        }
        Ok(trace)
    }

    #[allow(clippy::too_many_arguments)]
    fn seal(
        vcpu_count: u32,
        baseline_derivation: &ScheduleDerivationV1,
        baseline_verdict: &ScheduleTraceVerdict,
        candidate_derivation_id: Option<String>,
        candidate_guest_tree_id: String,
        verdict: ScheduleRebaseVerdict,
        executor_invoked: bool,
        candidate_trace_verdict: Option<ScheduleTraceVerdict>,
        reused_verdict_digest: Option<String>,
        diagnostic: String,
    ) -> Self {
        let mut receipt = Self {
            schema_version: SCHEDULE_REBASE_RECEIPT_SCHEMA_V1.to_string(),
            mantle_schema_version: COMMIT_DERIVATION_SCHEMA_V1.to_string(),
            vcpu_count,
            baseline_derivation_id: baseline_derivation.derivation_id.clone(),
            baseline_guest_tree_id: baseline_derivation.guest_tree_id.clone(),
            baseline_verdict_digest: baseline_verdict.verdict_digest.clone(),
            candidate_derivation_id,
            candidate_guest_tree_id,
            fault_schedule_digest: baseline_derivation.fault_schedule_digest.clone(),
            seed: baseline_derivation.seed,
            verdict,
            executor_invoked,
            candidate_trace_verdict,
            reused_verdict_digest,
            diagnostic,
            receipt_digest: String::new(),
        };
        receipt.receipt_digest = receipt.compute_receipt_digest();
        receipt
    }
}

/// Rebase a recorded failing single-vCPU KVM fault schedule onto a candidate fix
/// `guest_tree_id`, emitting a BLAKE3-pinned [`ScheduleRebaseReceiptV1`].
///
/// Enforcement order:
/// 1. Validate request digest syntax.
/// 2. Enforce strict `REQUIRED_VCPUS = 1` SMP non-claim across request, baseline
///    derivation, and baseline verdict BEFORE invoking the executor.
/// 3. Verify untampered baseline derivation and failing trace verdict.
/// 4. Check early-cutoff slice cache: if the candidate's fault-reachable slice
///    digest matches a verified failing verdict for the same fault schedule,
///    emit [`ScheduleRebaseVerdict::EarlyCutoffReused`] without KVM replay.
/// 5. Execute the exact recorded fault schedule via `executor`, enforce
///    post-execution `REQUIRED_VCPUS = 1` and event-by-event schedule fidelity
///    (`ScheduleDiverged` on any drift), and emit `FixCertified` or `BugPersists`.
pub fn rebase_fault_schedule<E: ScheduleRebaseExecutor>(
    baseline_derivation: &ScheduleDerivationV1,
    baseline_verdict: &ScheduleTraceVerdict,
    request: &ScheduleRebaseRequest,
    executor: &E,
) -> Result<ScheduleRebaseReceiptV1, ScheduleRebaseError> {
    require_hex("candidate_guest_tree_id", &request.candidate_guest_tree_id)?;
    if let Some(snapshot_hash) = request.candidate_initial_snapshot_hash.as_deref() {
        require_hex("candidate_initial_snapshot_hash", snapshot_hash)?;
    }
    if let Some(slice_digest) = request.candidate_fault_reachable_slice_digest.as_deref() {
        require_hex("candidate_fault_reachable_slice_digest", slice_digest)?;
    }

    // Strict SMP non-claim pre-checks: fail closed BEFORE invoking the executor.
    if let Some((bad_vcpus, source)) = first_smp_violation(
        request.candidate_vcpu_count,
        baseline_derivation.vcpu_count,
        baseline_verdict.vcpu_count,
    ) {
        // Ensure receipt digest fields are well-formed hex even on fail-closed SMP refusal.
        require_hex(
            "baseline_derivation.derivation_id",
            &baseline_derivation.derivation_id,
        )?;
        require_hex(
            "baseline_derivation.guest_tree_id",
            &baseline_derivation.guest_tree_id,
        )?;
        require_hex(
            "baseline_derivation.fault_schedule_digest",
            &baseline_derivation.fault_schedule_digest,
        )?;
        require_hex(
            "baseline_verdict.verdict_digest",
            &baseline_verdict.verdict_digest,
        )?;
        let receipt = ScheduleRebaseReceiptV1::seal(
            bad_vcpus,
            baseline_derivation,
            baseline_verdict,
            None,
            request.candidate_guest_tree_id.clone(),
            ScheduleRebaseVerdict::InvalidSmpNonClaim,
            false,
            None,
            None,
            format!(
                "refused fail-closed before execution: {source} vcpu_count={bad_vcpus} violates strict single-vCPU non-claim (REQUIRED_VCPUS={REQUIRED_VCPUS})"
            ),
        );
        receipt.verify()?;
        return Ok(receipt);
    }

    // Validate baseline integrity and ensure the baseline actually reproduced a bug.
    baseline_derivation.validate()?;
    baseline_verdict.verify_against(baseline_derivation)?;
    if !baseline_verdict.bug_reproduced {
        return Err(ScheduleRebaseError::BaselineDidNotReproduce);
    }

    let candidate_derivation = baseline_derivation.rebase_for_candidate(
        request.candidate_guest_tree_id.clone(),
        request.candidate_initial_snapshot_hash.clone(),
    )?;

    // Early cutoff: if the candidate's fault-reachable guest slice digest matches
    // an already-verified failing run for the exact same fault schedule, skip replay.
    if let Some(slice_digest) = request.candidate_fault_reachable_slice_digest.as_deref() {
        if let Some(reused_digest) = find_verified_failing_slice_verdict(
            slice_digest,
            baseline_derivation,
            baseline_verdict,
            &request.verified_failing_slices,
        )? {
            let receipt = ScheduleRebaseReceiptV1::seal(
                REQUIRED_VCPUS,
                baseline_derivation,
                baseline_verdict,
                Some(candidate_derivation.derivation_id.clone()),
                request.candidate_guest_tree_id.clone(),
                ScheduleRebaseVerdict::EarlyCutoffReused,
                false,
                None,
                Some(reused_digest),
                format!(
                    "early-cutoff hit: fault_reachable_slice_digest {slice_digest} matches verified failing run; skipped full KVM replay"
                ),
            );
            receipt.verify()?;
            return Ok(receipt);
        }
    }

    // Re-execute the exact recorded fault schedule against the candidate fix guest.
    let observation = executor.execute_schedule(&candidate_derivation)?;

    // Post-execution strict SMP non-claim guard: never certify if backend violated vcpu_count == 1.
    if observation.vcpu_count != REQUIRED_VCPUS {
        let receipt = ScheduleRebaseReceiptV1::seal(
            observation.vcpu_count,
            baseline_derivation,
            baseline_verdict,
            Some(candidate_derivation.derivation_id.clone()),
            request.candidate_guest_tree_id.clone(),
            ScheduleRebaseVerdict::InvalidSmpNonClaim,
            true,
            None,
            None,
            format!(
                "refused fail-closed after execution: executor observed vcpu_count={} violating REQUIRED_VCPUS={REQUIRED_VCPUS}",
                observation.vcpu_count
            ),
        );
        receipt.verify()?;
        return Ok(receipt);
    }

    // Fail closed if executor reported schedule divergence or applied events drifted.
    if let Some(divergence) = detect_schedule_divergence(&candidate_derivation, &observation) {
        let receipt = ScheduleRebaseReceiptV1::seal(
            REQUIRED_VCPUS,
            baseline_derivation,
            baseline_verdict,
            Some(candidate_derivation.derivation_id.clone()),
            request.candidate_guest_tree_id.clone(),
            ScheduleRebaseVerdict::ScheduleDiverged,
            true,
            None,
            None,
            divergence,
        );
        receipt.verify()?;
        return Ok(receipt);
    }

    require_hex("observed_trace_digest", &observation.observed_trace_digest)?;
    if let Some(slice_digest) = observation.fault_reachable_slice_digest.as_deref() {
        require_hex("fault_reachable_slice_digest", slice_digest)?;
    }

    let executed_events = u64::try_from(observation.applied_events.len()).unwrap_or(u64::MAX);
    let candidate_verdict = ScheduleTraceVerdict::new(
        &candidate_derivation,
        observation.bug_reproduced,
        observation.bug_assertion_id,
        executed_events,
        observation.final_virtual_tick,
        observation.observed_trace_digest,
        observation.fault_reachable_slice_digest,
    )?;

    let (verdict, diagnostic) = if candidate_verdict.bug_reproduced {
        (
            ScheduleRebaseVerdict::BugPersists,
            format!(
                "candidate {} still reproduced recorded bug under exact fault schedule ({executed_events} events)",
                candidate_derivation.guest_tree_id
            ),
        )
    } else {
        (
            ScheduleRebaseVerdict::FixCertified,
            format!(
                "candidate {} eliminated recorded bug while honoring exact single-vCPU fault schedule ({executed_events} events)",
                candidate_derivation.guest_tree_id
            ),
        )
    };

    let receipt = ScheduleRebaseReceiptV1::seal(
        REQUIRED_VCPUS,
        baseline_derivation,
        baseline_verdict,
        Some(candidate_derivation.derivation_id),
        request.candidate_guest_tree_id.clone(),
        verdict,
        true,
        Some(candidate_verdict),
        None,
        diagnostic,
    );
    receipt.verify()?;
    Ok(receipt)
}

fn require_hex(field: &'static str, value: &str) -> Result<(), ScheduleRebaseError> {
    if !is_canonical_blake3_hex(value) {
        return Err(ScheduleRebaseError::InvalidHexDigest { field });
    }
    Ok(())
}

fn first_smp_violation(
    candidate_vcpus: u32,
    baseline_derivation_vcpus: u32,
    baseline_verdict_vcpus: u32,
) -> Option<(u32, &'static str)> {
    if candidate_vcpus != REQUIRED_VCPUS {
        return Some((candidate_vcpus, "candidate_request"));
    }
    if baseline_derivation_vcpus != REQUIRED_VCPUS {
        return Some((baseline_derivation_vcpus, "baseline_derivation"));
    }
    if baseline_verdict_vcpus != REQUIRED_VCPUS {
        return Some((baseline_verdict_vcpus, "baseline_verdict"));
    }
    None
}

fn find_verified_failing_slice_verdict(
    slice_digest: &str,
    baseline_derivation: &ScheduleDerivationV1,
    baseline_verdict: &ScheduleTraceVerdict,
    verified_failing_slices: &BTreeMap<String, ScheduleTraceVerdict>,
) -> Result<Option<String>, ScheduleRebaseError> {
    if baseline_verdict.fault_reachable_slice_digest.as_deref() == Some(slice_digest) {
        return Ok(Some(baseline_verdict.verdict_digest.clone()));
    }
    let Some(cached) = verified_failing_slices.get(slice_digest) else {
        return Ok(None);
    };
    cached.validate_self().map_err(|err| {
        ScheduleRebaseError::InvalidCachedSliceVerdict {
            message: format!("cached verdict failed integrity validation: {err}"),
        }
    })?;
    if !cached.bug_reproduced {
        return Err(ScheduleRebaseError::InvalidCachedSliceVerdict {
            message: "cached slice entry does not record a failing run".to_string(),
        });
    }
    if cached.fault_schedule_digest != baseline_derivation.fault_schedule_digest {
        return Err(ScheduleRebaseError::InvalidCachedSliceVerdict {
            message: "cached slice entry was recorded under a different fault_schedule_digest"
                .to_string(),
        });
    }
    if cached.fault_reachable_slice_digest.as_deref() != Some(slice_digest) {
        return Err(ScheduleRebaseError::InvalidCachedSliceVerdict {
            message: "cached slice entry fault_reachable_slice_digest does not match cache key"
                .to_string(),
        });
    }
    Ok(Some(cached.verdict_digest.clone()))
}

fn detect_schedule_divergence(
    expected: &ScheduleDerivationV1,
    observation: &ScheduleExecutionObservation,
) -> Option<String> {
    if let Some(reason) = observation.divergence_reason.as_deref() {
        let trimmed = reason.trim();
        let detail = if trimmed.is_empty() {
            "executor reported unspecified schedule divergence"
        } else {
            trimmed
        };
        return Some(format!("schedule divergence reported by executor: {detail}"));
    }

    if observation.applied_events.len() != expected.fault_schedule.len() {
        return Some(format!(
            "applied fault schedule length diverged: expected {} events, observed {}",
            expected.fault_schedule.len(),
            observation.applied_events.len()
        ));
    }

    for (index, (want, got)) in expected
        .fault_schedule
        .iter()
        .zip(observation.applied_events.iter())
        .enumerate()
    {
        if want.virtual_tick != got.virtual_tick
            || want.virtual_time_ns != got.virtual_time_ns
            || want.target_vm != got.target_vm
            || want.target_vcpu != got.target_vcpu
            || want.irq_vector != got.irq_vector
            || want.fault_kind != got.fault_kind
            || want.payload_digest != got.payload_digest
        {
            return Some(format!(
                "fault_schedule[{index}] diverged: expected (tick={}, time_ns={}, vm={}, vcpu={}, irq={:?}, kind={}) got (tick={}, time_ns={}, vm={}, vcpu={}, irq={:?}, kind={})",
                want.virtual_tick,
                want.virtual_time_ns,
                want.target_vm,
                want.target_vcpu,
                want.irq_vector,
                want.fault_kind,
                got.virtual_tick,
                got.virtual_time_ns,
                got.target_vm,
                got.target_vcpu,
                got.irq_vector,
                got.fault_kind,
            ));
        }
    }

    None
}

struct Blake3Frame(blake3::Hasher);

impl Blake3Frame {
    fn new(domain: &str) -> Self {
        let mut hasher = blake3::Hasher::new();
        hasher.update(domain.as_bytes());
        Self(hasher)
    }

    fn bytes(&mut self, label: &str, value: &[u8]) {
        self.part(label.as_bytes());
        self.part(value);
    }

    fn text(&mut self, label: &str, value: &str) {
        self.bytes(label, value.as_bytes());
    }

    fn opt_text(&mut self, label: &str, value: Option<&str>) {
        match value {
            None => self.bytes(label, &[0]),
            Some(text) => {
                self.bytes(label, &[1]);
                self.text(label, text);
            }
        }
    }

    fn u32_le(&mut self, label: &str, value: u32) {
        self.bytes(label, &value.to_le_bytes());
    }

    fn u64_le(&mut self, label: &str, value: u64) {
        self.bytes(label, &value.to_le_bytes());
    }

    fn part(&mut self, value: &[u8]) {
        let length = u64::try_from(value.len()).unwrap_or(u64::MAX);
        self.0.update(&length.to_le_bytes());
        self.0.update(value);
    }

    fn finish_hex(self) -> String {
        self.0.finalize().to_hex().to_string()
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use chaoscontrol_fault::schedule::ScheduledFault;
    use chaoscontrol_replay_evidence_core::schedule_derivation::{
        blake3_hex, BLAKE3_HEX_LENGTH, COMMIT_DERIVATION_DOMAIN_V1, SCHEDULE_DERIVATION_MODE_V1,
    };

    use super::*;

    fn hex_of(ch: char) -> String {
        ch.to_string().repeat(BLAKE3_HEX_LENGTH)
    }

    fn sample_schedule() -> FaultSchedule {
        let mut schedule = FaultSchedule::new();
        schedule.add(
            ScheduledFault::new(
                10_000_000,
                Fault::InjectInterrupt { target: 0, irq: 4 },
            )
            .with_label("uart-irq"),
        );
        schedule.add(
            ScheduledFault::new(
                25_000_000,
                Fault::DiskFsyncLie { target: 0 },
            )
            .with_label("fsync-lie"),
        );
        schedule
    }

    fn baseline_pair() -> (ScheduleDerivationV1, ScheduleTraceVerdict) {
        let events = events_from_fault_schedule(&sample_schedule(), DEFAULT_NANOSECONDS_PER_TICK)
            .expect("convert fault schedule");
        let derivation = ScheduleDerivationV1::new(
            hex_of('1'),
            99,
            REQUIRED_VCPUS,
            events,
            hex_of('2'),
            hex_of('3'),
        )
        .expect("baseline derivation");
        let verdict = ScheduleTraceVerdict::new(
            &derivation,
            true,
            Some(404),
            2,
            1_000,
            hex_of('4'),
            Some(hex_of('5')),
        )
        .expect("baseline verdict");
        (derivation, verdict)
    }

    struct StubExecutor<F> {
        calls: Cell<u32>,
        handler: F,
    }

    impl<F> StubExecutor<F>
    where
        F: Fn(&ScheduleDerivationV1) -> Result<ScheduleExecutionObservation, ScheduleRebaseError>,
    {
        fn new(handler: F) -> Self {
            Self {
                calls: Cell::new(0),
                handler,
            }
        }

        fn call_count(&self) -> u32 {
            self.calls.get()
        }
    }

    impl<F> ScheduleRebaseExecutor for StubExecutor<F>
    where
        F: Fn(&ScheduleDerivationV1) -> Result<ScheduleExecutionObservation, ScheduleRebaseError>,
    {
        fn execute_schedule(
            &self,
            derivation: &ScheduleDerivationV1,
        ) -> Result<ScheduleExecutionObservation, ScheduleRebaseError> {
            self.calls.set(self.calls.get() + 1);
            (self.handler)(derivation)
        }
    }

    #[test]
    fn pure_blake3_and_mantle_drv_id_match_reference_blake3_crate() {
        for len in [0usize, 1, 63, 64, 65, 1023, 1024, 1025, 2048, 4097] {
            let input: Vec<u8> = (0..len).map(|i| ((i * 37) % 251) as u8).collect();
            let expected = blake3::hash(&input).to_hex().to_string();
            assert_eq!(blake3_hex(&input), expected);
        }

        let (derivation, _) = baseline_pair();
        let wire = derivation.to_mantle_wire().expect("mantle wire");
        let mut frame = Blake3Frame::new(COMMIT_DERIVATION_DOMAIN_V1);
        frame.text("schema_version", COMMIT_DERIVATION_SCHEMA_V1);
        frame.u64_le("parent_tree_id_count", 1);
        frame.text("parent_tree_id", &derivation.guest_tree_id);
        frame.text("mode", SCHEDULE_DERIVATION_MODE_V1);
        frame.text("recipe_digest", &wire.recipe_digest);
        frame.text("tool_closure_digest", &wire.tool_closure_digest);
        frame.bytes("has_fod_provenance", &[0]);
        assert_eq!(derivation.derivation_id, frame.finish_hex());
    }

    #[test]
    fn rebase_certifies_fix_and_detects_receipt_tampering() {
        let (baseline_derivation, baseline_verdict) = baseline_pair();
        let executor = StubExecutor::new(|derivation| {
            Ok(ScheduleExecutionObservation {
                vcpu_count: REQUIRED_VCPUS,
                applied_events: derivation.fault_schedule.clone(),
                bug_reproduced: false,
                bug_assertion_id: None,
                final_virtual_tick: 1_200,
                observed_trace_digest: hex_of('a'),
                fault_reachable_slice_digest: Some(hex_of('b')),
                divergence_reason: None,
            })
        });

        let request = ScheduleRebaseRequest::new(hex_of('9'))
            .with_fault_reachable_slice_digest(hex_of('b'));
        let receipt =
            rebase_fault_schedule(&baseline_derivation, &baseline_verdict, &request, &executor)
                .expect("fix certification rebase");

        assert_eq!(executor.call_count(), 1);
        assert_eq!(receipt.verdict, ScheduleRebaseVerdict::FixCertified);
        assert!(receipt.executor_invoked);
        assert_eq!(receipt.vcpu_count, REQUIRED_VCPUS);
        assert!(receipt.candidate_trace_verdict.is_some());
        receipt.verify().expect("untampered receipt verifies");

        let mut tampered = receipt.clone();
        tampered.verdict = ScheduleRebaseVerdict::BugPersists;
        assert!(matches!(
            tampered.verify().expect_err("tampered verdict"),
            ScheduleRebaseError::ReceiptDigestMismatch { .. }
        ));

        let mut tampered_trace = receipt;
        tampered_trace
            .candidate_trace_verdict
            .as_mut()
            .expect("trace verdict")
            .bug_reproduced = true;
        assert!(tampered_trace.verify().is_err());
    }

    #[test]
    fn rebase_reports_bug_persists_when_oracle_still_fires() {
        let (baseline_derivation, baseline_verdict) = baseline_pair();
        let executor = StubExecutor::new(|derivation| {
            Ok(ScheduleExecutionObservation {
                vcpu_count: REQUIRED_VCPUS,
                applied_events: derivation.fault_schedule.clone(),
                bug_reproduced: true,
                bug_assertion_id: Some(404),
                final_virtual_tick: 1_000,
                observed_trace_digest: hex_of('c'),
                fault_reachable_slice_digest: Some(hex_of('d')),
                divergence_reason: None,
            })
        });

        let request = ScheduleRebaseRequest::new(hex_of('8'));
        let receipt =
            rebase_fault_schedule(&baseline_derivation, &baseline_verdict, &request, &executor)
                .expect("bug persists rebase");

        assert_eq!(executor.call_count(), 1);
        assert_eq!(receipt.verdict, ScheduleRebaseVerdict::BugPersists);
        assert!(receipt.executor_invoked);
        assert!(
            receipt
                .candidate_trace_verdict
                .as_ref()
                .expect("trace verdict")
                .bug_reproduced
        );
        receipt.verify().expect("receipt verifies");
    }

    #[test]
    fn rebase_reuses_early_cutoff_without_invoking_executor() {
        let (baseline_derivation, baseline_verdict) = baseline_pair();
        let executor = StubExecutor::new(|_| {
            panic!("executor must not run on early-cutoff reuse");
        });

        // Case 1: candidate's fault-reachable slice matches baseline's verified failing slice.
        let baseline_slice = baseline_verdict
            .fault_reachable_slice_digest
            .clone()
            .expect("baseline slice");
        let request = ScheduleRebaseRequest::new(hex_of('7'))
            .with_fault_reachable_slice_digest(baseline_slice);
        let receipt =
            rebase_fault_schedule(&baseline_derivation, &baseline_verdict, &request, &executor)
                .expect("baseline early-cutoff reuse");

        assert_eq!(executor.call_count(), 0);
        assert_eq!(receipt.verdict, ScheduleRebaseVerdict::EarlyCutoffReused);
        assert!(!receipt.executor_invoked);
        assert_eq!(
            receipt.reused_verdict_digest.as_deref(),
            Some(baseline_verdict.verdict_digest.as_str())
        );
        receipt.verify().expect("early-cutoff receipt verifies");

        // Case 2: candidate's slice matches an earlier verified failing sibling in cache.
        let sibling_derivation = baseline_derivation
            .rebase_for_candidate(hex_of('6'), None)
            .expect("sibling derivation");
        let sibling_slice = hex_of('e');
        let sibling_verdict = ScheduleTraceVerdict::new(
            &sibling_derivation,
            true,
            Some(404),
            2,
            1_000,
            hex_of('f'),
            Some(sibling_slice.clone()),
        )
        .expect("sibling failing verdict");

        let cached_request = ScheduleRebaseRequest::new(hex_of('7'))
            .with_fault_reachable_slice_digest(sibling_slice.clone())
            .with_verified_failing_slice(sibling_slice.clone(), sibling_verdict.clone());
        let cached_receipt = rebase_fault_schedule(
            &baseline_derivation,
            &baseline_verdict,
            &cached_request,
            &executor,
        )
        .expect("cached sibling early-cutoff reuse");
        assert_eq!(executor.call_count(), 0);
        assert_eq!(
            cached_receipt.verdict,
            ScheduleRebaseVerdict::EarlyCutoffReused
        );
        assert_eq!(
            cached_receipt.reused_verdict_digest.as_deref(),
            Some(sibling_verdict.verdict_digest.as_str())
        );

        // Case 3: forged/tampered cached verdict fails closed.
        let mut forged_verdict = sibling_verdict;
        forged_verdict.verdict_digest = hex_of('0');
        let forged_request = ScheduleRebaseRequest::new(hex_of('7'))
            .with_fault_reachable_slice_digest(sibling_slice.clone())
            .with_verified_failing_slice(sibling_slice, forged_verdict);
        let forged_err = rebase_fault_schedule(
            &baseline_derivation,
            &baseline_verdict,
            &forged_request,
            &executor,
        )
        .expect_err("forged cached slice verdict must fail closed");
        assert!(matches!(
            forged_err,
            ScheduleRebaseError::InvalidCachedSliceVerdict { .. }
        ));
    }

    #[test]
    fn rebase_fails_closed_on_schedule_divergence() {
        let (baseline_derivation, baseline_verdict) = baseline_pair();

        // Case 1: IRQ/tick drift in applied events.
        let drifted_executor = StubExecutor::new(|derivation| {
            let mut drifted = derivation.fault_schedule.clone();
            drifted[0].virtual_tick += 1;
            Ok(ScheduleExecutionObservation {
                vcpu_count: REQUIRED_VCPUS,
                applied_events: drifted,
                bug_reproduced: false,
                bug_assertion_id: None,
                final_virtual_tick: 1_200,
                observed_trace_digest: hex_of('a'),
                fault_reachable_slice_digest: None,
                divergence_reason: None,
            })
        });
        let request = ScheduleRebaseRequest::new(hex_of('9'));
        let receipt = rebase_fault_schedule(
            &baseline_derivation,
            &baseline_verdict,
            &request,
            &drifted_executor,
        )
        .expect("schedule diverged receipt");
        assert_eq!(receipt.verdict, ScheduleRebaseVerdict::ScheduleDiverged);
        assert!(receipt.verdict.is_fail_closed());
        assert!(receipt.candidate_trace_verdict.is_none());
        assert!(receipt.diagnostic.contains("fault_schedule[0] diverged"));
        receipt.verify().expect("diverged receipt verifies");

        // Case 2: executor explicitly flags nondeterministic divergence.
        let explicit_executor = StubExecutor::new(|derivation| {
            Ok(ScheduleExecutionObservation {
                vcpu_count: REQUIRED_VCPUS,
                applied_events: derivation.fault_schedule.clone(),
                bug_reproduced: false,
                bug_assertion_id: None,
                final_virtual_tick: 500,
                observed_trace_digest: hex_of('a'),
                fault_reachable_slice_digest: None,
                divergence_reason: Some("unexpected host TSC drift at tick 100".to_string()),
            })
        });
        let explicit_receipt = rebase_fault_schedule(
            &baseline_derivation,
            &baseline_verdict,
            &request,
            &explicit_executor,
        )
        .expect("explicit divergence receipt");
        assert_eq!(
            explicit_receipt.verdict,
            ScheduleRebaseVerdict::ScheduleDiverged
        );
        assert!(explicit_receipt.candidate_trace_verdict.is_none());
        assert!(explicit_receipt.diagnostic.contains("host TSC drift"));
    }

    #[test]
    fn rebase_fails_closed_on_smp_non_claim_before_and_after_execution() {
        let (baseline_derivation, baseline_verdict) = baseline_pair();
        let uncalled_executor = StubExecutor::new(|_| {
            panic!("executor must never be invoked for invalid SMP vcpu_count");
        });

        // Pre-execution refusal for candidate vcpu_count == 0 and vcpu_count == 2.
        for bad_vcpus in [0u32, 2u32] {
            let request = ScheduleRebaseRequest::new(hex_of('9')).with_vcpu_count(bad_vcpus);
            let receipt = rebase_fault_schedule(
                &baseline_derivation,
                &baseline_verdict,
                &request,
                &uncalled_executor,
            )
            .expect("SMP non-claim fail-closed receipt");
            assert_eq!(uncalled_executor.call_count(), 0);
            assert_eq!(receipt.verdict, ScheduleRebaseVerdict::InvalidSmpNonClaim);
            assert!(receipt.verdict.is_fail_closed());
            assert!(!receipt.executor_invoked);
            assert_eq!(receipt.vcpu_count, bad_vcpus);
            assert!(receipt.candidate_trace_verdict.is_none());
            receipt.verify().expect("SMP refusal receipt verifies");
        }

        // Pre-execution refusal when baseline derivation carries vcpu_count == 2.
        let mut smp_baseline = baseline_derivation.clone();
        smp_baseline.vcpu_count = 2;
        let single_request = ScheduleRebaseRequest::new(hex_of('9'));
        let baseline_smp_receipt = rebase_fault_schedule(
            &smp_baseline,
            &baseline_verdict,
            &single_request,
            &uncalled_executor,
        )
        .expect("baseline SMP refusal receipt");
        assert_eq!(uncalled_executor.call_count(), 0);
        assert_eq!(
            baseline_smp_receipt.verdict,
            ScheduleRebaseVerdict::InvalidSmpNonClaim
        );
        assert!(baseline_smp_receipt.candidate_trace_verdict.is_none());

        // Post-execution refusal if an executor backend unexpectedly reports vcpu_count == 2.
        let rogue_executor = StubExecutor::new(|derivation| {
            Ok(ScheduleExecutionObservation {
                vcpu_count: 2,
                applied_events: derivation.fault_schedule.clone(),
                bug_reproduced: false,
                bug_assertion_id: None,
                final_virtual_tick: 1_200,
                observed_trace_digest: hex_of('a'),
                fault_reachable_slice_digest: None,
                divergence_reason: None,
            })
        });
        let post_receipt = rebase_fault_schedule(
            &baseline_derivation,
            &baseline_verdict,
            &single_request,
            &rogue_executor,
        )
        .expect("post-execution SMP refusal receipt");
        assert_eq!(rogue_executor.call_count(), 1);
        assert_eq!(
            post_receipt.verdict,
            ScheduleRebaseVerdict::InvalidSmpNonClaim
        );
        assert_eq!(post_receipt.vcpu_count, 2);
        assert!(post_receipt.candidate_trace_verdict.is_none());
        post_receipt.verify().expect("post SMP refusal receipt verifies");
    }
}
