//! Rebaseable single-vCPU KVM fault-schedule Mantle derivations
//! (`mantle.vcs.commit-derivation.v1`).
//!
//! Pure deterministic DTOs, canonical domain-separated BLAKE3 identity framing,
//! strict SMP non-claim enforcement (`REQUIRED_VCPUS = 1`), and fail-closed
//! tamper/ordering validators for ChaosControl fault-schedule derivations.
//!
//! Boundaries:
//! - Pure in-memory validation and hashing only. No filesystem, KVM, clock,
//!   process, or environment effects live here.
//! - Multi-vCPU (`vcpu_count != 1`) derivations are unconditionally rejected
//!   fail-closed with [`ScheduleDerivationError::InvalidSmpNonClaim`].

use std::fmt;

use serde::{Deserialize, Serialize};

/// Strict single-vCPU requirement honoring ChaosControl's SMP non-claim.
///
/// Any fault-schedule derivation with `vcpu_count != REQUIRED_VCPUS` MUST fail
/// closed (`InvalidSmpNonClaim`) and must never execute or certify a fix.
pub const REQUIRED_VCPUS: u32 = 1;

/// Wire-compatible Mantle commit-derivation schema identifier.
pub const COMMIT_DERIVATION_SCHEMA_V1: &str = "mantle.vcs.commit-derivation.v1";

/// Domain-separation tag matching `mantle.vcs.commit-derivation.v1` `drv_id` framing.
pub const COMMIT_DERIVATION_DOMAIN_V1: &str = "mantle.vcs.commit-derivation.v1";

/// Mantle execution mode emitted for deterministic KVM fault-schedule derivations.
pub const SCHEDULE_DERIVATION_MODE_V1: &str = "hermetic_recipe";

/// Domain-separation tag for canonical fault-schedule recipe digests.
pub const SCHEDULE_RECIPE_DOMAIN_V1: &str = "chaoscontrol.schedule-derivation.recipe.v1";

/// Domain-separation tag for canonical ordered fault-schedule event digests.
pub const FAULT_SCHEDULE_DOMAIN_V1: &str = "chaoscontrol.fault-schedule.v1";

/// Domain-separation tag for BLAKE3-pinned trace verdicts.
pub const SCHEDULE_TRACE_VERDICT_DOMAIN_V1: &str = "chaoscontrol.schedule-trace-verdict.v1";

/// Exact lowercase hexadecimal length of a canonical 256-bit BLAKE3 digest.
pub const BLAKE3_HEX_LENGTH: usize = 64;

/// Maximum number of scheduled fault/IRQ events admitted in one derivation.
pub const MAX_FAULT_SCHEDULE_EVENTS: usize = 65_536;

/// Maximum byte length of a fault kind identifier or optional human label.
pub const MAX_EVENT_TEXT_BYTES: usize = 256;

/// Returns `true` iff `value` is a canonical 64-character lowercase hex BLAKE3 digest.
#[must_use]
pub fn is_canonical_blake3_hex(value: &str) -> bool {
    value.len() == BLAKE3_HEX_LENGTH
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn validate_event_text(value: &str, allow_empty: bool) -> bool {
    let non_empty_ok = allow_empty || !value.is_empty();
    non_empty_ok
        && value.len() <= MAX_EVENT_TEXT_BYTES
        && !value.bytes().any(|byte| byte.is_ascii_control())
}

/// Fail-closed validation and integrity errors for fault-schedule derivations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScheduleDerivationError {
    /// Strict SMP non-claim violation: `vcpu_count != REQUIRED_VCPUS`.
    InvalidSmpNonClaim { vcpu_count: u32 },
    /// Schema version did not equal [`COMMIT_DERIVATION_SCHEMA_V1`].
    UnsupportedSchemaVersion { found: String },
    /// A digest field was not a canonical 64-char lowercase hex BLAKE3 digest.
    InvalidHexDigest { field: &'static str },
    /// Fault schedule exceeded [`MAX_FAULT_SCHEDULE_EVENTS`].
    FaultScheduleLimitExceeded { count: usize, max: usize },
    /// Virtual-clock ticks regressed between consecutive fault schedule events.
    OutOfOrderVirtualTick {
        index: usize,
        previous_tick: u64,
        current_tick: u64,
    },
    /// Virtual-clock nanoseconds regressed between consecutive fault schedule events.
    OutOfOrderVirtualTimeNs {
        index: usize,
        previous_time_ns: u64,
        current_time_ns: u64,
    },
    /// Event targeted a vCPU outside the admitted single-vCPU boundary (`target_vcpu != 0`).
    InvalidTargetVcpu {
        index: usize,
        target_vcpu: u32,
        required_vcpus: u32,
    },
    /// Event `fault_kind` was empty, oversized, or contained ASCII control bytes.
    InvalidFaultKind { index: usize },
    /// Event `label` was oversized or contained ASCII control bytes.
    InvalidLabel { index: usize },
    /// Recorded `fault_schedule_digest` did not match the recomputed canonical digest.
    FaultScheduleDigestMismatch { expected: String, found: String },
    /// Recorded `derivation_id` did not match the recomputed Mantle `drv_id`.
    DerivationIdMismatch { expected: String, found: String },
    /// Recorded `verdict_digest` did not match the recomputed canonical trace verdict digest.
    TraceVerdictDigestMismatch { expected: String, found: String },
    /// Trace verdict field conflicted with its parent [`ScheduleDerivationV1`].
    TraceVerdictBindingMismatch { field: &'static str },
}

impl ScheduleDerivationError {
    /// Map SMP non-claim errors directly to [`ScheduleRebaseVerdict::InvalidSmpNonClaim`].
    #[must_use]
    pub const fn rebase_verdict_hint(&self) -> Option<ScheduleRebaseVerdict> {
        match self {
            Self::InvalidSmpNonClaim { .. } | Self::InvalidTargetVcpu { .. } => {
                Some(ScheduleRebaseVerdict::InvalidSmpNonClaim)
            }
            _ => None,
        }
    }
}

impl fmt::Display for ScheduleDerivationError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidSmpNonClaim { vcpu_count } => write!(
                formatter,
                "invalid SMP non-claim: single-vCPU KVM schedule derivations require vcpu_count == {REQUIRED_VCPUS}, got {vcpu_count}"
            ),
            Self::UnsupportedSchemaVersion { found } => write!(
                formatter,
                "unsupported schema_version: expected {COMMIT_DERIVATION_SCHEMA_V1}, got {found:?}"
            ),
            Self::InvalidHexDigest { field } => write!(
                formatter,
                "{field}: expected canonical 64-character lowercase hexadecimal BLAKE3 digest"
            ),
            Self::FaultScheduleLimitExceeded { count, max } => write!(
                formatter,
                "fault_schedule exceeds maximum event bound ({count} > {max})"
            ),
            Self::OutOfOrderVirtualTick {
                index,
                previous_tick,
                current_tick,
            } => write!(
                formatter,
                "fault_schedule[{index}]: virtual_tick {current_tick} regressed below previous tick {previous_tick}"
            ),
            Self::OutOfOrderVirtualTimeNs {
                index,
                previous_time_ns,
                current_time_ns,
            } => write!(
                formatter,
                "fault_schedule[{index}]: virtual_time_ns {current_time_ns} regressed below previous time {previous_time_ns}"
            ),
            Self::InvalidTargetVcpu {
                index,
                target_vcpu,
                required_vcpus,
            } => write!(
                formatter,
                "fault_schedule[{index}]: target_vcpu {target_vcpu} violates single-vCPU non-claim (required_vcpus={required_vcpus})"
            ),
            Self::InvalidFaultKind { index } => write!(
                formatter,
                "fault_schedule[{index}].fault_kind: must be non-empty, <= {MAX_EVENT_TEXT_BYTES} bytes, and contain no ASCII control chars"
            ),
            Self::InvalidLabel { index } => write!(
                formatter,
                "fault_schedule[{index}].label: must be <= {MAX_EVENT_TEXT_BYTES} bytes and contain no ASCII control chars"
            ),
            Self::FaultScheduleDigestMismatch { expected, found } => write!(
                formatter,
                "fault_schedule_digest mismatch (possible tamper): expected {expected}, found {found}"
            ),
            Self::DerivationIdMismatch { expected, found } => write!(
                formatter,
                "derivation_id mismatch (possible tamper): expected {expected}, found {found}"
            ),
            Self::TraceVerdictDigestMismatch { expected, found } => write!(
                formatter,
                "verdict_digest mismatch (possible tamper): expected {expected}, found {found}"
            ),
            Self::TraceVerdictBindingMismatch { field } => write!(
                formatter,
                "schedule trace verdict field {field} does not match its pinned derivation"
            ),
        }
    }
}

impl std::error::Error for ScheduleDerivationError {}

/// Outcome of rebasing a recorded failing single-vCPU fault schedule onto a candidate fix.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScheduleRebaseVerdict {
    /// Candidate fix eliminated the recorded bug oracle while honoring the exact fault schedule.
    FixCertified,
    /// Candidate fix still reproduced the recorded bug oracle under the exact fault schedule.
    BugPersists,
    /// Candidate fix diverged from the deterministic virtual-clock/IRQ fault schedule (fail-closed).
    ScheduleDiverged,
    /// Fault-reachable guest slice matched a verified failing run; verdict reused without KVM replay.
    EarlyCutoffReused,
    /// Strict SMP non-claim violation (`vcpu_count != 1`); refused fail-closed without executing.
    InvalidSmpNonClaim,
}

impl ScheduleRebaseVerdict {
    /// Canonical lowercase snake_case wire label.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::FixCertified => "fix_certified",
            Self::BugPersists => "bug_persists",
            Self::ScheduleDiverged => "schedule_diverged",
            Self::EarlyCutoffReused => "early_cutoff_reused",
            Self::InvalidSmpNonClaim => "invalid_smp_non_claim",
        }
    }

    /// True when the verdict represents a fail-closed refusal or nondeterminism abort.
    #[must_use]
    pub const fn is_fail_closed(self) -> bool {
        matches!(self, Self::ScheduleDiverged | Self::InvalidSmpNonClaim)
    }
}

/// One deterministic virtual-clock / IRQ fault event inside a replayable fault schedule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FaultScheduleEvent {
    /// Deterministic simulation virtual-clock tick at which this fault fires.
    pub virtual_tick: u64,
    /// Deterministic virtual clock timestamp in nanoseconds.
    pub virtual_time_ns: u64,
    /// Target VM index within the simulation cohort.
    pub target_vm: u32,
    /// Target vCPU index; must be `0` under [`REQUIRED_VCPUS`] = 1.
    pub target_vcpu: u32,
    /// Optional IRQ line or vector injected at this virtual-clock boundary.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub irq_vector: Option<u32>,
    /// Canonical fault kind identifier (e.g. `inject_interrupt`, `disk_torn_write`).
    pub fault_kind: String,
    /// Canonical 64-char lowercase BLAKE3 hex digest of the serialized fault payload.
    pub payload_digest: String,
    /// Optional bounded human-readable diagnostic label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

impl FaultScheduleEvent {
    /// Validate one fault schedule event against the single-vCPU boundary.
    pub fn validate(&self, index: usize) -> Result<(), ScheduleDerivationError> {
        if self.target_vcpu >= REQUIRED_VCPUS {
            return Err(ScheduleDerivationError::InvalidTargetVcpu {
                index,
                target_vcpu: self.target_vcpu,
                required_vcpus: REQUIRED_VCPUS,
            });
        }
        if !validate_event_text(&self.fault_kind, false) {
            return Err(ScheduleDerivationError::InvalidFaultKind { index });
        }
        if !is_canonical_blake3_hex(&self.payload_digest) {
            return Err(ScheduleDerivationError::InvalidHexDigest {
                field: "fault_schedule.payload_digest",
            });
        }
        if let Some(label) = self.label.as_deref() {
            if !validate_event_text(label, true) {
                return Err(ScheduleDerivationError::InvalidLabel { index });
            }
        }
        Ok(())
    }
}

/// Validate a fault schedule's ordering, bounds, digests, and single-vCPU targeting,
/// returning its canonical domain-separated BLAKE3 hex digest.
pub fn canonical_fault_schedule_digest(
    events: &[FaultScheduleEvent],
) -> Result<String, ScheduleDerivationError> {
    if events.len() > MAX_FAULT_SCHEDULE_EVENTS {
        return Err(ScheduleDerivationError::FaultScheduleLimitExceeded {
            count: events.len(),
            max: MAX_FAULT_SCHEDULE_EVENTS,
        });
    }

    let mut previous_tick: Option<u64> = None;
    let mut previous_time_ns: Option<u64> = None;
    let mut frame = CanonicalFrame::new(FAULT_SCHEDULE_DOMAIN_V1);
    frame.count("event_count", events.len());

    for (index, event) in events.iter().enumerate() {
        event.validate(index)?;
        if let Some(prev_tick) = previous_tick {
            if event.virtual_tick < prev_tick {
                return Err(ScheduleDerivationError::OutOfOrderVirtualTick {
                    index,
                    previous_tick: prev_tick,
                    current_tick: event.virtual_tick,
                });
            }
        }
        if let Some(prev_time) = previous_time_ns {
            if event.virtual_time_ns < prev_time {
                return Err(ScheduleDerivationError::OutOfOrderVirtualTimeNs {
                    index,
                    previous_time_ns: prev_time,
                    current_time_ns: event.virtual_time_ns,
                });
            }
        }
        previous_tick = Some(event.virtual_tick);
        previous_time_ns = Some(event.virtual_time_ns);

        frame.u64_le("virtual_tick", event.virtual_tick);
        frame.u64_le("virtual_time_ns", event.virtual_time_ns);
        frame.u32_le("target_vm", event.target_vm);
        frame.u32_le("target_vcpu", event.target_vcpu);
        match event.irq_vector {
            None => frame.bytes("has_irq_vector", &[0]),
            Some(vector) => {
                frame.bytes("has_irq_vector", &[1]);
                frame.u32_le("irq_vector", vector);
            }
        }
        frame.text("fault_kind", &event.fault_kind);
        frame.text("payload_digest", &event.payload_digest);
        match event.label.as_deref() {
            None => frame.bytes("has_label", &[0]),
            Some(label) => {
                frame.bytes("has_label", &[1]);
                frame.text("label", label);
            }
        }
    }

    Ok(frame.finish_hex())
}

/// Wire-compatible `mantle.vcs.commit-derivation.v1` JSON envelope projection.
///
/// Mirrors `mantle_build_contract::commit_derivation::CommitDerivationV1`
/// field-for-field and hashes to the exact same canonical `drv_id`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MantleCommitDerivationWireV1 {
    pub schema_version: String,
    pub parent_tree_ids: Vec<String>,
    pub mode: String,
    pub recipe_digest: String,
    pub tool_closure_digest: String,
}

impl MantleCommitDerivationWireV1 {
    /// Compute the canonical `mantle.vcs.commit-derivation.v1` `drv_id` (64-char BLAKE3 hex).
    pub fn drv_id(&self) -> Result<String, ScheduleDerivationError> {
        if self.schema_version != COMMIT_DERIVATION_SCHEMA_V1 {
            return Err(ScheduleDerivationError::UnsupportedSchemaVersion {
                found: self.schema_version.clone(),
            });
        }
        for parent in &self.parent_tree_ids {
            if !is_canonical_blake3_hex(parent) {
                return Err(ScheduleDerivationError::InvalidHexDigest {
                    field: "parent_tree_ids",
                });
            }
        }
        if !is_canonical_blake3_hex(&self.recipe_digest) {
            return Err(ScheduleDerivationError::InvalidHexDigest {
                field: "recipe_digest",
            });
        }
        if !is_canonical_blake3_hex(&self.tool_closure_digest) {
            return Err(ScheduleDerivationError::InvalidHexDigest {
                field: "tool_closure_digest",
            });
        }

        let mut frame = CanonicalFrame::new(COMMIT_DERIVATION_DOMAIN_V1);
        frame.text("schema_version", &self.schema_version);
        frame.count("parent_tree_id_count", self.parent_tree_ids.len());
        for parent in &self.parent_tree_ids {
            frame.text("parent_tree_id", parent);
        }
        frame.text("mode", &self.mode);
        frame.text("recipe_digest", &self.recipe_digest);
        frame.text("tool_closure_digest", &self.tool_closure_digest);
        frame.bytes("has_fod_provenance", &[0]);
        Ok(frame.finish_hex())
    }
}

/// Deterministic single-vCPU KVM fault-schedule derivation pinned to
/// `mantle.vcs.commit-derivation.v1`.
///
/// Explicitly pins `(guest_tree_id, seed, vcpu_count, fault_schedule_digest,
/// initial_snapshot_hash)` plus `tool_closure_digest` to a deterministic
/// `derivation_id`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScheduleDerivationV1 {
    pub schema_version: String,
    pub guest_tree_id: String,
    pub seed: u64,
    pub vcpu_count: u32,
    pub fault_schedule_digest: String,
    pub fault_schedule: Vec<FaultScheduleEvent>,
    pub initial_snapshot_hash: String,
    pub tool_closure_digest: String,
    pub derivation_id: String,
}

impl ScheduleDerivationV1 {
    /// Construct and validate a deterministic single-vCPU KVM fault-schedule derivation.
    ///
    /// Fails closed with [`ScheduleDerivationError::InvalidSmpNonClaim`] whenever
    /// `vcpu_count != REQUIRED_VCPUS` (1).
    pub fn new(
        guest_tree_id: String,
        seed: u64,
        vcpu_count: u32,
        fault_schedule: Vec<FaultScheduleEvent>,
        initial_snapshot_hash: String,
        tool_closure_digest: String,
    ) -> Result<Self, ScheduleDerivationError> {
        enforce_single_vcpu(vcpu_count)?;
        if !is_canonical_blake3_hex(&guest_tree_id) {
            return Err(ScheduleDerivationError::InvalidHexDigest {
                field: "guest_tree_id",
            });
        }
        if !is_canonical_blake3_hex(&initial_snapshot_hash) {
            return Err(ScheduleDerivationError::InvalidHexDigest {
                field: "initial_snapshot_hash",
            });
        }
        if !is_canonical_blake3_hex(&tool_closure_digest) {
            return Err(ScheduleDerivationError::InvalidHexDigest {
                field: "tool_closure_digest",
            });
        }

        let fault_schedule_digest = canonical_fault_schedule_digest(&fault_schedule)?;
        let mut derivation = Self {
            schema_version: COMMIT_DERIVATION_SCHEMA_V1.to_string(),
            guest_tree_id,
            seed,
            vcpu_count,
            fault_schedule_digest,
            fault_schedule,
            initial_snapshot_hash,
            tool_closure_digest,
            derivation_id: String::new(),
        };
        derivation.derivation_id = derivation.compute_derivation_id()?;
        Ok(derivation)
    }

    /// Compute the deterministic recipe digest pinning
    /// `(seed, vcpu_count, fault_schedule_digest, initial_snapshot_hash)`.
    pub fn compute_recipe_digest(&self) -> Result<String, ScheduleDerivationError> {
        enforce_single_vcpu(self.vcpu_count)?;
        if !is_canonical_blake3_hex(&self.fault_schedule_digest) {
            return Err(ScheduleDerivationError::InvalidHexDigest {
                field: "fault_schedule_digest",
            });
        }
        if !is_canonical_blake3_hex(&self.initial_snapshot_hash) {
            return Err(ScheduleDerivationError::InvalidHexDigest {
                field: "initial_snapshot_hash",
            });
        }
        let mut frame = CanonicalFrame::new(SCHEDULE_RECIPE_DOMAIN_V1);
        frame.u64_le("seed", self.seed);
        frame.u32_le("vcpu_count", self.vcpu_count);
        frame.text("fault_schedule_digest", &self.fault_schedule_digest);
        frame.text("initial_snapshot_hash", &self.initial_snapshot_hash);
        Ok(frame.finish_hex())
    }

    /// Project this schedule derivation onto the exact wire-compatible
    /// `mantle.vcs.commit-derivation.v1` envelope.
    pub fn to_mantle_wire(&self) -> Result<MantleCommitDerivationWireV1, ScheduleDerivationError> {
        enforce_single_vcpu(self.vcpu_count)?;
        if self.schema_version != COMMIT_DERIVATION_SCHEMA_V1 {
            return Err(ScheduleDerivationError::UnsupportedSchemaVersion {
                found: self.schema_version.clone(),
            });
        }
        if !is_canonical_blake3_hex(&self.guest_tree_id) {
            return Err(ScheduleDerivationError::InvalidHexDigest {
                field: "guest_tree_id",
            });
        }
        if !is_canonical_blake3_hex(&self.tool_closure_digest) {
            return Err(ScheduleDerivationError::InvalidHexDigest {
                field: "tool_closure_digest",
            });
        }
        let recipe_digest = self.compute_recipe_digest()?;
        Ok(MantleCommitDerivationWireV1 {
            schema_version: COMMIT_DERIVATION_SCHEMA_V1.to_string(),
            parent_tree_ids: vec![self.guest_tree_id.clone()],
            mode: SCHEDULE_DERIVATION_MODE_V1.to_string(),
            recipe_digest,
            tool_closure_digest: self.tool_closure_digest.clone(),
        })
    }

    /// Recompute the canonical `mantle.vcs.commit-derivation.v1` `derivation_id`
    /// without trusting `self.derivation_id`.
    pub fn compute_derivation_id(&self) -> Result<String, ScheduleDerivationError> {
        let wire = self.to_mantle_wire()?;
        wire.drv_id()
    }

    /// Fail-closed validation of schema, strict SMP non-claim, hex digests,
    /// fault-schedule monotonicity, and digest tamper checks.
    pub fn validate(&self) -> Result<(), ScheduleDerivationError> {
        enforce_single_vcpu(self.vcpu_count)?;
        if self.schema_version != COMMIT_DERIVATION_SCHEMA_V1 {
            return Err(ScheduleDerivationError::UnsupportedSchemaVersion {
                found: self.schema_version.clone(),
            });
        }
        if !is_canonical_blake3_hex(&self.guest_tree_id) {
            return Err(ScheduleDerivationError::InvalidHexDigest {
                field: "guest_tree_id",
            });
        }
        if !is_canonical_blake3_hex(&self.fault_schedule_digest) {
            return Err(ScheduleDerivationError::InvalidHexDigest {
                field: "fault_schedule_digest",
            });
        }
        if !is_canonical_blake3_hex(&self.initial_snapshot_hash) {
            return Err(ScheduleDerivationError::InvalidHexDigest {
                field: "initial_snapshot_hash",
            });
        }
        if !is_canonical_blake3_hex(&self.tool_closure_digest) {
            return Err(ScheduleDerivationError::InvalidHexDigest {
                field: "tool_closure_digest",
            });
        }
        if !is_canonical_blake3_hex(&self.derivation_id) {
            return Err(ScheduleDerivationError::InvalidHexDigest {
                field: "derivation_id",
            });
        }

        let expected_schedule_digest = canonical_fault_schedule_digest(&self.fault_schedule)?;
        if self.fault_schedule_digest != expected_schedule_digest {
            return Err(ScheduleDerivationError::FaultScheduleDigestMismatch {
                expected: expected_schedule_digest,
                found: self.fault_schedule_digest.clone(),
            });
        }

        let expected_derivation_id = self.compute_derivation_id()?;
        if self.derivation_id != expected_derivation_id {
            return Err(ScheduleDerivationError::DerivationIdMismatch {
                expected: expected_derivation_id,
                found: self.derivation_id.clone(),
            });
        }
        Ok(())
    }

    /// Rebase this fault-schedule derivation onto a candidate fix `guest_tree_id`,
    /// preserving the exact seed, `REQUIRED_VCPUS`, fault schedule, and tool closure.
    pub fn rebase_for_candidate(
        &self,
        candidate_guest_tree_id: String,
        candidate_initial_snapshot_hash: Option<String>,
    ) -> Result<Self, ScheduleDerivationError> {
        self.validate()?;
        let snapshot_hash =
            candidate_initial_snapshot_hash.unwrap_or_else(|| self.initial_snapshot_hash.clone());
        Self::new(
            candidate_guest_tree_id,
            self.seed,
            self.vcpu_count,
            self.fault_schedule.clone(),
            snapshot_hash,
            self.tool_closure_digest.clone(),
        )
    }
}

/// BLAKE3-pinned trace verdict emitted by a single-vCPU KVM fault-schedule execution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScheduleTraceVerdict {
    pub derivation_id: String,
    pub guest_tree_id: String,
    pub vcpu_count: u32,
    pub bug_reproduced: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bug_assertion_id: Option<u64>,
    pub fault_schedule_digest: String,
    pub executed_events: u64,
    pub final_virtual_tick: u64,
    pub observed_trace_digest: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fault_reachable_slice_digest: Option<String>,
    pub verdict_digest: String,
}

impl ScheduleTraceVerdict {
    /// Construct and seal a BLAKE3-pinned trace verdict for `derivation`.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        derivation: &ScheduleDerivationV1,
        bug_reproduced: bool,
        bug_assertion_id: Option<u64>,
        executed_events: u64,
        final_virtual_tick: u64,
        observed_trace_digest: String,
        fault_reachable_slice_digest: Option<String>,
    ) -> Result<Self, ScheduleDerivationError> {
        derivation.validate()?;
        if !is_canonical_blake3_hex(&observed_trace_digest) {
            return Err(ScheduleDerivationError::InvalidHexDigest {
                field: "observed_trace_digest",
            });
        }
        if let Some(slice_digest) = fault_reachable_slice_digest.as_deref() {
            if !is_canonical_blake3_hex(slice_digest) {
                return Err(ScheduleDerivationError::InvalidHexDigest {
                    field: "fault_reachable_slice_digest",
                });
            }
        }
        let mut verdict = Self {
            derivation_id: derivation.derivation_id.clone(),
            guest_tree_id: derivation.guest_tree_id.clone(),
            vcpu_count: derivation.vcpu_count,
            bug_reproduced,
            bug_assertion_id,
            fault_schedule_digest: derivation.fault_schedule_digest.clone(),
            executed_events,
            final_virtual_tick,
            observed_trace_digest,
            fault_reachable_slice_digest,
            verdict_digest: String::new(),
        };
        verdict.verdict_digest = verdict.compute_verdict_digest()?;
        Ok(verdict)
    }

    /// Recompute the canonical BLAKE3 `verdict_digest` over all verdict fields.
    pub fn compute_verdict_digest(&self) -> Result<String, ScheduleDerivationError> {
        enforce_single_vcpu(self.vcpu_count)?;
        if !is_canonical_blake3_hex(&self.derivation_id) {
            return Err(ScheduleDerivationError::InvalidHexDigest {
                field: "derivation_id",
            });
        }
        if !is_canonical_blake3_hex(&self.guest_tree_id) {
            return Err(ScheduleDerivationError::InvalidHexDigest {
                field: "guest_tree_id",
            });
        }
        if !is_canonical_blake3_hex(&self.fault_schedule_digest) {
            return Err(ScheduleDerivationError::InvalidHexDigest {
                field: "fault_schedule_digest",
            });
        }
        if !is_canonical_blake3_hex(&self.observed_trace_digest) {
            return Err(ScheduleDerivationError::InvalidHexDigest {
                field: "observed_trace_digest",
            });
        }
        if let Some(slice_digest) = self.fault_reachable_slice_digest.as_deref() {
            if !is_canonical_blake3_hex(slice_digest) {
                return Err(ScheduleDerivationError::InvalidHexDigest {
                    field: "fault_reachable_slice_digest",
                });
            }
        }

        let mut frame = CanonicalFrame::new(SCHEDULE_TRACE_VERDICT_DOMAIN_V1);
        frame.text("derivation_id", &self.derivation_id);
        frame.text("guest_tree_id", &self.guest_tree_id);
        frame.u32_le("vcpu_count", self.vcpu_count);
        frame.bytes("bug_reproduced", &[u8::from(self.bug_reproduced)]);
        match self.bug_assertion_id {
            None => frame.bytes("has_bug_assertion_id", &[0]),
            Some(assertion_id) => {
                frame.bytes("has_bug_assertion_id", &[1]);
                frame.u64_le("bug_assertion_id", assertion_id);
            }
        }
        frame.text("fault_schedule_digest", &self.fault_schedule_digest);
        frame.u64_le("executed_events", self.executed_events);
        frame.u64_le("final_virtual_tick", self.final_virtual_tick);
        frame.text("observed_trace_digest", &self.observed_trace_digest);
        match self.fault_reachable_slice_digest.as_deref() {
            None => frame.bytes("has_fault_reachable_slice_digest", &[0]),
            Some(slice_digest) => {
                frame.bytes("has_fault_reachable_slice_digest", &[1]);
                frame.text("fault_reachable_slice_digest", slice_digest);
            }
        }
        Ok(frame.finish_hex())
    }

    /// Validate this trace verdict's internal digest integrity and single-vCPU invariant.
    pub fn validate_self(&self) -> Result<(), ScheduleDerivationError> {
        enforce_single_vcpu(self.vcpu_count)?;
        if !is_canonical_blake3_hex(&self.verdict_digest) {
            return Err(ScheduleDerivationError::InvalidHexDigest {
                field: "verdict_digest",
            });
        }
        let expected = self.compute_verdict_digest()?;
        if self.verdict_digest != expected {
            return Err(ScheduleDerivationError::TraceVerdictDigestMismatch {
                expected,
                found: self.verdict_digest.clone(),
            });
        }
        Ok(())
    }

    /// Validate that this trace verdict is untampered and binds to `derivation`.
    pub fn verify_against(
        &self,
        derivation: &ScheduleDerivationV1,
    ) -> Result<(), ScheduleDerivationError> {
        derivation.validate()?;
        self.validate_self()?;
        if self.derivation_id != derivation.derivation_id {
            return Err(ScheduleDerivationError::TraceVerdictBindingMismatch {
                field: "derivation_id",
            });
        }
        if self.guest_tree_id != derivation.guest_tree_id {
            return Err(ScheduleDerivationError::TraceVerdictBindingMismatch {
                field: "guest_tree_id",
            });
        }
        if self.fault_schedule_digest != derivation.fault_schedule_digest {
            return Err(ScheduleDerivationError::TraceVerdictBindingMismatch {
                field: "fault_schedule_digest",
            });
        }
        Ok(())
    }
}

/// Fail closed unless `vcpu_count == REQUIRED_VCPUS` (1).
pub const fn enforce_single_vcpu(vcpu_count: u32) -> Result<(), ScheduleDerivationError> {
    if vcpu_count != REQUIRED_VCPUS {
        return Err(ScheduleDerivationError::InvalidSmpNonClaim { vcpu_count });
    }
    Ok(())
}

/// Compute a canonical 64-character lowercase hexadecimal BLAKE3 digest over `bytes`.
#[must_use]
pub fn blake3_hex(bytes: &[u8]) -> String {
    let mut hasher = blake3_pure::Hasher::new();
    hasher.update(bytes);
    hasher.finalize_hex()
}

struct CanonicalFrame(blake3_pure::Hasher);

impl CanonicalFrame {
    fn new(domain: &str) -> Self {
        let mut hasher = blake3_pure::Hasher::new();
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

    fn u32_le(&mut self, label: &str, value: u32) {
        self.bytes(label, &value.to_le_bytes());
    }

    fn u64_le(&mut self, label: &str, value: u64) {
        self.bytes(label, &value.to_le_bytes());
    }

    fn count(&mut self, label: &str, count: usize) {
        let encoded = u64::try_from(count).unwrap_or(u64::MAX);
        self.bytes(label, &encoded.to_le_bytes());
    }

    fn part(&mut self, value: &[u8]) {
        let length = u64::try_from(value.len()).unwrap_or(u64::MAX);
        self.0.update(&length.to_le_bytes());
        self.0.update(value);
    }

    fn finish_hex(self) -> String {
        self.0.finalize_hex()
    }
}

/// Zero-dependency, safe-Rust BLAKE3 reference implementation matching the
/// official BLAKE3 specification bit-for-bit so `chaoscontrol-replay-evidence-core`
/// needs no additional Cargo dependencies.
mod blake3_pure {
    const OUT_LEN: usize = 32;
    const BLOCK_LEN: usize = 64;
    const CHUNK_LEN: usize = 1024;

    const CHUNK_START: u32 = 1 << 0;
    const CHUNK_END: u32 = 1 << 1;
    const PARENT: u32 = 1 << 2;
    const ROOT: u32 = 1 << 3;

    const IV: [u32; 8] = [
        0x6A09_E667,
        0xBB67_AE85,
        0x3C6E_F372,
        0xA54F_F53A,
        0x510E_527F,
        0x9B05_688C,
        0x1F83_D9AB,
        0x5BE0_CD19,
    ];

    const MSG_PERMUTATION: [usize; 16] = [2, 6, 3, 10, 7, 0, 4, 13, 1, 11, 12, 5, 9, 14, 15, 8];

    fn g(state: &mut [u32; 16], a: usize, b: usize, c: usize, d: usize, mx: u32, my: u32) {
        state[a] = state[a].wrapping_add(state[b]).wrapping_add(mx);
        state[d] = (state[d] ^ state[a]).rotate_right(16);
        state[c] = state[c].wrapping_add(state[d]);
        state[b] = (state[b] ^ state[c]).rotate_right(12);
        state[a] = state[a].wrapping_add(state[b]).wrapping_add(my);
        state[d] = (state[d] ^ state[a]).rotate_right(8);
        state[c] = state[c].wrapping_add(state[d]);
        state[b] = (state[b] ^ state[c]).rotate_right(7);
    }

    fn round(state: &mut [u32; 16], m: &[u32; 16]) {
        g(state, 0, 4, 8, 12, m[0], m[1]);
        g(state, 1, 5, 9, 13, m[2], m[3]);
        g(state, 2, 6, 10, 14, m[4], m[5]);
        g(state, 3, 7, 11, 15, m[6], m[7]);
        g(state, 0, 5, 10, 15, m[8], m[9]);
        g(state, 1, 6, 11, 12, m[10], m[11]);
        g(state, 2, 7, 8, 13, m[12], m[13]);
        g(state, 3, 4, 9, 14, m[14], m[15]);
    }

    fn permute(m: &mut [u32; 16]) {
        let mut permuted = [0u32; 16];
        for (dst, &src_index) in permuted.iter_mut().zip(MSG_PERMUTATION.iter()) {
            *dst = m[src_index];
        }
        *m = permuted;
    }

    fn compress(
        chaining_value: &[u32; 8],
        block_words: &[u32; 16],
        counter: u64,
        block_len: u32,
        flags: u32,
    ) -> [u32; 16] {
        let counter_low = counter as u32;
        let counter_high = (counter >> 32) as u32;
        let mut state = [
            chaining_value[0],
            chaining_value[1],
            chaining_value[2],
            chaining_value[3],
            chaining_value[4],
            chaining_value[5],
            chaining_value[6],
            chaining_value[7],
            IV[0],
            IV[1],
            IV[2],
            IV[3],
            counter_low,
            counter_high,
            block_len,
            flags,
        ];
        let mut block = *block_words;

        round(&mut state, &block);
        permute(&mut block);
        round(&mut state, &block);
        permute(&mut block);
        round(&mut state, &block);
        permute(&mut block);
        round(&mut state, &block);
        permute(&mut block);
        round(&mut state, &block);
        permute(&mut block);
        round(&mut state, &block);
        permute(&mut block);
        round(&mut state, &block);

        for index in 0..8 {
            state[index] ^= state[index + 8];
            state[index + 8] ^= chaining_value[index];
        }
        state
    }

    fn first_8_words(compression_output: [u32; 16]) -> [u32; 8] {
        [
            compression_output[0],
            compression_output[1],
            compression_output[2],
            compression_output[3],
            compression_output[4],
            compression_output[5],
            compression_output[6],
            compression_output[7],
        ]
    }

    fn words_from_little_endian_bytes(bytes: &[u8; BLOCK_LEN]) -> [u32; 16] {
        let mut words = [0u32; 16];
        for (word, chunk) in words.iter_mut().zip(bytes.chunks_exact(4)) {
            *word = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        }
        words
    }

    struct Output {
        input_chaining_value: [u32; 8],
        block_words: [u32; 16],
        counter: u64,
        block_len: u32,
        flags: u32,
    }

    impl Output {
        fn chaining_value(&self) -> [u32; 8] {
            first_8_words(compress(
                &self.input_chaining_value,
                &self.block_words,
                self.counter,
                self.block_len,
                self.flags,
            ))
        }

        fn root_hash_bytes(&self) -> [u8; OUT_LEN] {
            let words = first_8_words(compress(
                &self.input_chaining_value,
                &self.block_words,
                0,
                self.block_len,
                self.flags | ROOT,
            ));
            let mut out = [0u8; OUT_LEN];
            for (chunk, word) in out.chunks_exact_mut(4).zip(words.iter()) {
                chunk.copy_from_slice(&word.to_le_bytes());
            }
            out
        }
    }

    struct ChunkState {
        chaining_value: [u32; 8],
        chunk_counter: u64,
        block: [u8; BLOCK_LEN],
        block_len: u8,
        blocks_compressed: u8,
    }

    impl ChunkState {
        fn new(chunk_counter: u64) -> Self {
            Self {
                chaining_value: IV,
                chunk_counter,
                block: [0u8; BLOCK_LEN],
                block_len: 0,
                blocks_compressed: 0,
            }
        }

        fn len(&self) -> usize {
            BLOCK_LEN * usize::from(self.blocks_compressed) + usize::from(self.block_len)
        }

        fn start_flag(&self) -> u32 {
            if self.blocks_compressed == 0 {
                CHUNK_START
            } else {
                0
            }
        }

        fn update(&mut self, mut input: &[u8]) {
            while !input.is_empty() {
                if usize::from(self.block_len) == BLOCK_LEN {
                    let block_words = words_from_little_endian_bytes(&self.block);
                    self.chaining_value = first_8_words(compress(
                        &self.chaining_value,
                        &block_words,
                        self.chunk_counter,
                        BLOCK_LEN as u32,
                        self.start_flag(),
                    ));
                    self.blocks_compressed += 1;
                    self.block = [0u8; BLOCK_LEN];
                    self.block_len = 0;
                }

                let want = BLOCK_LEN - usize::from(self.block_len);
                let take = want.min(input.len());
                let start = usize::from(self.block_len);
                self.block[start..start + take].copy_from_slice(&input[..take]);
                self.block_len += take as u8;
                input = &input[take..];
            }
        }

        fn output(&self) -> Output {
            let block_words = words_from_little_endian_bytes(&self.block);
            Output {
                input_chaining_value: self.chaining_value,
                block_words,
                counter: self.chunk_counter,
                block_len: u32::from(self.block_len),
                flags: self.start_flag() | CHUNK_END,
            }
        }
    }

    fn parent_output(left_child_cv: [u32; 8], right_child_cv: [u32; 8]) -> Output {
        let mut block_words = [0u32; 16];
        block_words[..8].copy_from_slice(&left_child_cv);
        block_words[8..].copy_from_slice(&right_child_cv);
        Output {
            input_chaining_value: IV,
            block_words,
            counter: 0,
            block_len: BLOCK_LEN as u32,
            flags: PARENT,
        }
    }

    fn parent_cv(left_child_cv: [u32; 8], right_child_cv: [u32; 8]) -> [u32; 8] {
        parent_output(left_child_cv, right_child_cv).chaining_value()
    }

    pub(super) struct Hasher {
        chunk_state: ChunkState,
        cv_stack: [[u32; 8]; 54],
        cv_stack_len: u8,
    }

    impl Hasher {
        pub(super) fn new() -> Self {
            Self {
                chunk_state: ChunkState::new(0),
                cv_stack: [[0u32; 8]; 54],
                cv_stack_len: 0,
            }
        }

        fn push_stack(&mut self, cv: [u32; 8]) {
            self.cv_stack[usize::from(self.cv_stack_len)] = cv;
            self.cv_stack_len += 1;
        }

        fn pop_stack(&mut self) -> [u32; 8] {
            self.cv_stack_len -= 1;
            self.cv_stack[usize::from(self.cv_stack_len)]
        }

        fn add_chunk_chaining_value(&mut self, mut new_cv: [u32; 8], mut total_chunks: u64) {
            while total_chunks & 1 == 0 {
                new_cv = parent_cv(self.pop_stack(), new_cv);
                total_chunks >>= 1;
            }
            self.push_stack(new_cv);
        }

        pub(super) fn update(&mut self, mut input: &[u8]) {
            while !input.is_empty() {
                if self.chunk_state.len() == CHUNK_LEN {
                    let chunk_cv = self.chunk_state.output().chaining_value();
                    let total_chunks = self.chunk_state.chunk_counter + 1;
                    self.add_chunk_chaining_value(chunk_cv, total_chunks);
                    self.chunk_state = ChunkState::new(total_chunks);
                }

                let want = CHUNK_LEN - self.chunk_state.len();
                let take = want.min(input.len());
                self.chunk_state.update(&input[..take]);
                input = &input[take..];
            }
        }

        pub(super) fn finalize_bytes(&self) -> [u8; OUT_LEN] {
            let mut output = self.chunk_state.output();
            let mut parent_nodes_remaining = usize::from(self.cv_stack_len);
            while parent_nodes_remaining > 0 {
                parent_nodes_remaining -= 1;
                output = parent_output(
                    self.cv_stack[parent_nodes_remaining],
                    output.chaining_value(),
                );
            }
            output.root_hash_bytes()
        }

        pub(super) fn finalize_hex(&self) -> String {
            const HEX_DIGITS: &[u8; 16] = b"0123456789abcdef";
            let bytes = self.finalize_bytes();
            let mut hex = String::with_capacity(OUT_LEN * 2);
            for byte in bytes {
                hex.push(HEX_DIGITS[usize::from(byte >> 4)] as char);
                hex.push(HEX_DIGITS[usize::from(byte & 0x0f)] as char);
            }
            hex
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex_of(ch: char) -> String {
        ch.to_string().repeat(BLAKE3_HEX_LENGTH)
    }

    fn sample_events() -> Vec<FaultScheduleEvent> {
        vec![
            FaultScheduleEvent {
                virtual_tick: 100,
                virtual_time_ns: 1_000_000,
                target_vm: 0,
                target_vcpu: 0,
                irq_vector: Some(4),
                fault_kind: "inject_interrupt".to_string(),
                payload_digest: hex_of('1'),
                label: Some("uart-irq".to_string()),
            },
            FaultScheduleEvent {
                virtual_tick: 250,
                virtual_time_ns: 2_500_000,
                target_vm: 0,
                target_vcpu: 0,
                irq_vector: None,
                fault_kind: "disk_torn_write".to_string(),
                payload_digest: hex_of('2'),
                label: None,
            },
        ]
    }

    fn sample_derivation() -> ScheduleDerivationV1 {
        ScheduleDerivationV1::new(
            hex_of('a'),
            42,
            REQUIRED_VCPUS,
            sample_events(),
            hex_of('b'),
            hex_of('c'),
        )
        .expect("valid single-vCPU derivation")
    }

    #[test]
    fn blake3_matches_official_test_vectors() {
        assert_eq!(
            blake3_hex(b""),
            "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262"
        );
        assert_eq!(
            blake3_hex(b"abc"),
            "6437b3ac38465133ffb63b75273a8db548c558465d79db03fd359c6cd5bd9d85"
        );
        // Multi-chunk vectors verified against `b3sum` (1025B, 2048B, 3500B, and byte[i] = i % 251).
        assert_eq!(
            blake3_hex(&vec![0u8; 1025]),
            "d2beb49d87e59db174cb3ff1440f1899422968df670d060fd7ce759e8cc160e7"
        );
        assert_eq!(
            blake3_hex(&vec![0u8; 2048]),
            "be2a8de3dcf46c94ce85cdc8e07ac308f4d8a95490d956c38d780fd610db0813"
        );
        assert_eq!(
            blake3_hex(&vec![0u8; 3500]),
            "41f764b3da047135cd0aba2c140859d8a1ead89aeae37fefc37c132061b5d11e"
        );
        let multi_chunk: Vec<u8> = (0..2048usize).map(|i| (i % 251) as u8).collect();
        assert_eq!(
            blake3_hex(&multi_chunk),
            "e776b6028c7cd22a4d0ba182a8bf62205d2ef576467e838ed6f2529b85fba24a"
        );
    }

    #[test]
    fn deterministic_derivation_id_and_mantle_wire_projection() {
        let first = sample_derivation();
        let second = sample_derivation();
        assert_eq!(first.derivation_id, second.derivation_id);
        assert!(is_canonical_blake3_hex(&first.derivation_id));
        assert_eq!(first.schema_version, COMMIT_DERIVATION_SCHEMA_V1);

        let wire = first.to_mantle_wire().expect("mantle wire projection");
        assert_eq!(wire.schema_version, COMMIT_DERIVATION_SCHEMA_V1);
        assert_eq!(wire.parent_tree_ids, vec![hex_of('a')]);
        assert_eq!(wire.mode, SCHEDULE_DERIVATION_MODE_V1);
        assert_eq!(wire.drv_id().expect("wire drv_id"), first.derivation_id);

        // Changing seed, guest_tree_id, or initial_snapshot_hash changes derivation_id.
        let different_seed = ScheduleDerivationV1::new(
            hex_of('a'),
            43,
            REQUIRED_VCPUS,
            sample_events(),
            hex_of('b'),
            hex_of('c'),
        )
        .expect("different seed derivation");
        assert_ne!(first.derivation_id, different_seed.derivation_id);

        let rebased = first
            .rebase_for_candidate(hex_of('d'), None)
            .expect("rebased candidate derivation");
        assert_ne!(first.derivation_id, rebased.derivation_id);
        assert_eq!(first.fault_schedule_digest, rebased.fault_schedule_digest);
        assert_eq!(first.seed, rebased.seed);
        assert_eq!(rebased.vcpu_count, REQUIRED_VCPUS);
    }

    #[test]
    fn strict_smp_non_claim_rejects_zero_and_multi_vcpu() {
        let zero_err = ScheduleDerivationV1::new(
            hex_of('a'),
            42,
            0,
            sample_events(),
            hex_of('b'),
            hex_of('c'),
        )
        .expect_err("vcpu_count == 0 must fail closed");
        assert_eq!(
            zero_err,
            ScheduleDerivationError::InvalidSmpNonClaim { vcpu_count: 0 }
        );
        assert_eq!(
            zero_err.rebase_verdict_hint(),
            Some(ScheduleRebaseVerdict::InvalidSmpNonClaim)
        );

        let smp_err = ScheduleDerivationV1::new(
            hex_of('a'),
            42,
            2,
            sample_events(),
            hex_of('b'),
            hex_of('c'),
        )
        .expect_err("vcpu_count == 2 must fail closed");
        assert_eq!(
            smp_err,
            ScheduleDerivationError::InvalidSmpNonClaim { vcpu_count: 2 }
        );
        assert_eq!(
            smp_err.rebase_verdict_hint(),
            Some(ScheduleRebaseVerdict::InvalidSmpNonClaim)
        );

        // Mutating an existing valid derivation to vcpu_count == 2 also fails closed on validate().
        let mut tampered = sample_derivation();
        tampered.vcpu_count = 2;
        assert_eq!(
            tampered.validate().expect_err("mutated vcpu_count"),
            ScheduleDerivationError::InvalidSmpNonClaim { vcpu_count: 2 }
        );

        // Targeting vCPU 1 in an event fails closed even when vcpu_count == 1.
        let mut bad_events = sample_events();
        bad_events[0].target_vcpu = 1;
        let target_err = ScheduleDerivationV1::new(
            hex_of('a'),
            42,
            REQUIRED_VCPUS,
            bad_events,
            hex_of('b'),
            hex_of('c'),
        )
        .expect_err("target_vcpu == 1 must fail closed");
        assert_eq!(
            target_err,
            ScheduleDerivationError::InvalidTargetVcpu {
                index: 0,
                target_vcpu: 1,
                required_vcpus: REQUIRED_VCPUS,
            }
        );
    }

    #[test]
    fn rejects_out_of_order_virtual_ticks_and_times() {
        let mut regressed_ticks = sample_events();
        regressed_ticks[1].virtual_tick = 99;
        let tick_err = ScheduleDerivationV1::new(
            hex_of('a'),
            42,
            REQUIRED_VCPUS,
            regressed_ticks,
            hex_of('b'),
            hex_of('c'),
        )
        .expect_err("out-of-order virtual tick must fail closed");
        assert_eq!(
            tick_err,
            ScheduleDerivationError::OutOfOrderVirtualTick {
                index: 1,
                previous_tick: 100,
                current_tick: 99,
            }
        );

        let mut regressed_time = sample_events();
        regressed_time[1].virtual_time_ns = 999_999;
        let time_err = ScheduleDerivationV1::new(
            hex_of('a'),
            42,
            REQUIRED_VCPUS,
            regressed_time,
            hex_of('b'),
            hex_of('c'),
        )
        .expect_err("out-of-order virtual_time_ns must fail closed");
        assert_eq!(
            time_err,
            ScheduleDerivationError::OutOfOrderVirtualTimeNs {
                index: 1,
                previous_time_ns: 1_000_000,
                current_time_ns: 999_999,
            }
        );
    }

    #[test]
    fn rejects_malformed_hex_digests() {
        let uppercase = "A".repeat(BLAKE3_HEX_LENGTH);
        let err = ScheduleDerivationV1::new(
            uppercase,
            42,
            REQUIRED_VCPUS,
            sample_events(),
            hex_of('b'),
            hex_of('c'),
        )
        .expect_err("uppercase hex must fail closed");
        assert_eq!(
            err,
            ScheduleDerivationError::InvalidHexDigest {
                field: "guest_tree_id",
            }
        );

        let short = "deadbeef".to_string();
        let snap_err = ScheduleDerivationV1::new(
            hex_of('a'),
            42,
            REQUIRED_VCPUS,
            sample_events(),
            short,
            hex_of('c'),
        )
        .expect_err("short snapshot hash must fail closed");
        assert_eq!(
            snap_err,
            ScheduleDerivationError::InvalidHexDigest {
                field: "initial_snapshot_hash",
            }
        );
    }

    #[test]
    fn detects_derivation_and_trace_verdict_digest_tampering() {
        let derivation = sample_derivation();
        derivation.validate().expect("untampered derivation validates");

        let mut tampered_id = derivation.clone();
        tampered_id.derivation_id = hex_of('f');
        assert!(matches!(
            tampered_id.validate().expect_err("tampered derivation_id"),
            ScheduleDerivationError::DerivationIdMismatch { .. }
        ));

        let mut tampered_schedule = derivation.clone();
        tampered_schedule.fault_schedule[0].irq_vector = Some(9);
        assert!(matches!(
            tampered_schedule
                .validate()
                .expect_err("tampered fault_schedule"),
            ScheduleDerivationError::FaultScheduleDigestMismatch { .. }
        ));

        let verdict = ScheduleTraceVerdict::new(
            &derivation,
            true,
            Some(7),
            2,
            500,
            hex_of('9'),
            Some(hex_of('8')),
        )
        .expect("sealed trace verdict");
        verdict
            .verify_against(&derivation)
            .expect("untampered verdict verifies");

        let mut tampered_verdict = verdict.clone();
        tampered_verdict.bug_reproduced = false;
        assert!(matches!(
            tampered_verdict
                .verify_against(&derivation)
                .expect_err("tampered bug_reproduced"),
            ScheduleDerivationError::TraceVerdictDigestMismatch { .. }
        ));

        let mut tampered_vcpu_verdict = verdict;
        tampered_vcpu_verdict.vcpu_count = 2;
        assert_eq!(
            tampered_vcpu_verdict
                .verify_against(&derivation)
                .expect_err("tampered verdict vcpu_count"),
            ScheduleDerivationError::InvalidSmpNonClaim { vcpu_count: 2 }
        );
    }

    #[test]
    fn serde_roundtrip_and_unknown_field_rejection() {
        let derivation = sample_derivation();
        let json = serde_json::to_string(&derivation).expect("serialize derivation");
        let parsed: ScheduleDerivationV1 =
            serde_json::from_str(&json).expect("deserialize derivation");
        parsed.validate().expect("roundtripped derivation validates");
        assert_eq!(parsed, derivation);

        let with_rogue = format!("{},\"rogue\":true}}", &json[..json.len() - 1]);
        assert!(serde_json::from_str::<ScheduleDerivationV1>(&with_rogue).is_err());
    }
}
