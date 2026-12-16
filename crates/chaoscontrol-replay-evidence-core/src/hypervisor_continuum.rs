//! Derive-the-World Wave 10: Deterministic Hypervisor Continuum DTOs and fail-closed
//! validators for `chaoscontrol-replay-evidence-core`.
//!
//! Pure in-memory schemas and integrity checks for:
//! - [`PvhDerivationReceiptV1`] (`pvh-derivation-receipt-v1`): bare-metal static-PVH ELF
//!   execution receipts with deterministic COM1 RX/TX stream BLAKE3 hashes and exit status.
//! - [`RepeatabilityGateReceiptV1`] (`REPEATABILITY_GATE=PASS|FAIL`): runtime determinism
//!   and zero-probe-drift gate receipts.
//! - [`CampaignSummaryV1`] (`chaoscontrol.campaign-summary.v1`): dual-oracle adversarial
//!   shell-attack campaign summaries pairing mutant-`M`, `fsync`-lie, storage-crash, and
//!   helical fault schedules with Vein Lean 4 core invariants.
//! - [`KilnFailureTraceV1`] (`kiln.failure-trace.v1`): bounded regression failure traces
//!   emitted across all 6 canonical OnixOS fleet cohort SDK assertions.
//!
//! Every entrypoint unconditionally enforces [`REQUIRED_VCPUS`] (`1`) with zero silent
//! fallback to non-deterministic SMP execution.

use std::collections::BTreeSet;
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::schedule_derivation::{blake3_hex, is_canonical_blake3_hex, REQUIRED_VCPUS};

/// Canonical schema identifier for direct static-PVH derivation receipts.
pub const PVH_DERIVATION_RECEIPT_SCHEMA_V1: &str = "pvh-derivation-receipt-v1";

/// Canonical schema identifier for runtime repeatability gate receipts.
pub const REPEATABILITY_GATE_RECEIPT_SCHEMA_V1: &str = "chaoscontrol.repeatability-gate-receipt.v1";

/// Canonical schema identifier for Wave 10 dual-oracle adversarial campaign summaries.
pub const CONTINUUM_CAMPAIGN_SUMMARY_SCHEMA_V1: &str = "chaoscontrol.campaign-summary.v1";

/// Canonical schema identifier for Kiln deterministic failure traces.
pub const KILN_FAILURE_TRACE_SCHEMA_V1: &str = "kiln.failure-trace.v1";

/// Exact Lattice condition token emitted when runtime repeatability passes.
pub const REPEATABILITY_GATE_PASS_TOKEN: &str = "REPEATABILITY_GATE=PASS";

/// Exact Lattice condition token emitted when runtime repeatability fails.
pub const REPEATABILITY_GATE_FAIL_TOKEN: &str = "REPEATABILITY_GATE=FAIL";

/// Maximum bounded text length for identifiers and diagnostic labels.
pub const MAX_CONTINUUM_TEXT_BYTES: usize = 256;

/// Maximum number of Vein Lean 4 invariant bindings admitted in a campaign summary.
pub const MAX_VEIN_INVARIANTS: usize = 256;

/// Maximum number of seeds admitted in a campaign summary.
pub const MAX_CAMPAIGN_SEEDS: usize = 1_024;

/// Maximum number of events admitted in a `kiln.failure-trace.v1` record.
pub const MAX_FAILURE_TRACE_EVENTS: usize = 128;

const PVH_RECEIPT_DOMAIN_V1: &str = "chaoscontrol.pvh-derivation-receipt.v1";
const REPEATABILITY_RECEIPT_DOMAIN_V1: &str = "chaoscontrol.repeatability-gate-receipt.v1";
const CAMPAIGN_SUMMARY_DOMAIN_V1: &str = "chaoscontrol.continuum-campaign-summary.v1";
const FAILURE_TRACE_ID_DOMAIN_V1: &str = "kiln.failure-trace.id.v1";
const FAILURE_TRACE_DIGEST_DOMAIN_V1: &str = "kiln.failure-trace.digest.v1";

/// Fail-closed validation and integrity errors for Wave 10 hypervisor continuum DTOs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HypervisorContinuumError {
    /// Strict single-vCPU boundary violated (`vcpu_count != REQUIRED_VCPUS`).
    InvalidSmpNonClaim { vcpu_count: u32 },
    /// Schema string did not match the expected canonical version.
    UnsupportedSchema {
        expected: &'static str,
        found: String,
    },
    /// Digest field was not a canonical 64-character lowercase hex BLAKE3 digest.
    InvalidHexDigest { field: &'static str },
    /// Identifier or bounded text field was empty, oversized, or contained control chars.
    InvalidTextField { field: &'static str },
    /// Collection was empty or exceeded its hard bound.
    InvalidCollectionBound {
        field: &'static str,
        count: usize,
        min: usize,
        max: usize,
    },
    /// Receipt/summary/trace digest did not match the recomputed canonical BLAKE3 digest.
    DigestMismatch {
        field: &'static str,
        expected: String,
        found: String,
    },
    /// Recorded gate status or campaign verdict contradicted the underlying measurements.
    InconsistentVerdict { detail: String },
    /// Canonical SDK assertion set was incomplete or contained duplicate assertions.
    IncompleteSdkAssertionSet { detail: String },
    /// Failure trace event sequence numbers were not strictly increasing from 1.
    NonMonotonicEventSeq { index: usize, seq: u64 },
}

impl fmt::Display for HypervisorContinuumError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidSmpNonClaim { vcpu_count } => write!(
                formatter,
                "invalid SMP non-claim: deterministic hypervisor continuum requires vcpu_count == {REQUIRED_VCPUS}, got {vcpu_count}"
            ),
            Self::UnsupportedSchema { expected, found } => write!(
                formatter,
                "unsupported schema: expected {expected:?}, got {found:?}"
            ),
            Self::InvalidHexDigest { field } => write!(
                formatter,
                "{field}: expected canonical 64-character lowercase hex BLAKE3 digest"
            ),
            Self::InvalidTextField { field } => write!(
                formatter,
                "{field}: must be non-empty, <= {MAX_CONTINUUM_TEXT_BYTES} bytes, and contain no ASCII control chars"
            ),
            Self::InvalidCollectionBound {
                field,
                count,
                min,
                max,
            } => write!(
                formatter,
                "{field}: element count {count} outside admitted range [{min}, {max}]"
            ),
            Self::DigestMismatch {
                field,
                expected,
                found,
            } => write!(
                formatter,
                "{field} mismatch (possible tamper): expected {expected}, found {found}"
            ),
            Self::InconsistentVerdict { detail } => {
                write!(formatter, "inconsistent verdict: {detail}")
            }
            Self::IncompleteSdkAssertionSet { detail } => {
                write!(formatter, "incomplete canonical SDK assertion set: {detail}")
            }
            Self::NonMonotonicEventSeq { index, seq } => write!(
                formatter,
                "failure trace event[{index}] has non-monotonic seq {seq}"
            ),
        }
    }
}

impl std::error::Error for HypervisorContinuumError {}

/// Unconditionally enforce `vcpu_count == REQUIRED_VCPUS` (1) with no silent SMP fallback.
pub const fn require_single_vcpu(vcpu_count: u32) -> Result<(), HypervisorContinuumError> {
    if vcpu_count != REQUIRED_VCPUS {
        return Err(HypervisorContinuumError::InvalidSmpNonClaim { vcpu_count });
    }
    Ok(())
}

fn validate_hex_field(field: &'static str, value: &str) -> Result<(), HypervisorContinuumError> {
    if !is_canonical_blake3_hex(value) {
        return Err(HypervisorContinuumError::InvalidHexDigest { field });
    }
    Ok(())
}

fn validate_text_field(field: &'static str, value: &str) -> Result<(), HypervisorContinuumError> {
    if value.trim().is_empty()
        || value.len() > MAX_CONTINUUM_TEXT_BYTES
        || value.bytes().any(|b| b.is_ascii_control())
    {
        return Err(HypervisorContinuumError::InvalidTextField { field });
    }
    Ok(())
}

struct DigestFrame {
    buf: Vec<u8>,
}

impl DigestFrame {
    fn new(domain: &str) -> Self {
        let mut frame = Self {
            buf: Vec::with_capacity(256),
        };
        frame.text("domain", domain);
        frame
    }

    fn part(&mut self, value: &[u8]) {
        let len = u64::try_from(value.len()).unwrap_or(u64::MAX);
        self.buf.extend_from_slice(&len.to_le_bytes());
        self.buf.extend_from_slice(value);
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

    fn i32_le(&mut self, label: &str, value: i32) {
        self.bytes(label, &value.to_le_bytes());
    }

    fn u64_le(&mut self, label: &str, value: u64) {
        self.bytes(label, &value.to_le_bytes());
    }

    fn bool_byte(&mut self, label: &str, value: bool) {
        self.bytes(label, &[u8::from(value)]);
    }

    fn count(&mut self, label: &str, count: usize) {
        let encoded = u64::try_from(count).unwrap_or(u64::MAX);
        self.u64_le(label, encoded);
    }

    fn finish_hex(self) -> String {
        blake3_hex(&self.buf)
    }
}

// ============================================================================
// 1. Direct Static-PVH Functional Sandbox Receipt (`pvh-derivation-receipt-v1`)
// ============================================================================

/// Canonical `pvh-derivation-receipt-v1` schema sealing a bare-metal static-PVH
/// ELF run (`chaoscontrol-pvh-run`) with deterministic COM1 RX/TX stream BLAKE3
/// hashes, exit status, and strict single-vCPU boundary (`REQUIRED_VCPUS = 1`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PvhDerivationReceiptV1 {
    pub schema: String,
    pub elf_blake3: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_snapshot_blake3: Option<String>,
    pub schedule_seed: u64,
    pub vcpu_count: u32,
    pub com1_rx_blake3: String,
    pub com1_rx_bytes: u64,
    pub com1_tx_blake3: String,
    pub com1_tx_bytes: u64,
    pub exit_status: i32,
    pub receipt_digest: String,
}

impl PvhDerivationReceiptV1 {
    /// Construct and seal a `pvh-derivation-receipt-v1` from raw deterministic
    /// static ELF bytes and COM1 RX (stdin) / TX (stdout) byte streams.
    pub fn from_raw_streams(
        elf_bytes: &[u8],
        parent_snapshot_blake3: Option<String>,
        schedule_seed: u64,
        vcpu_count: u32,
        com1_rx: &[u8],
        com1_tx: &[u8],
        exit_status: i32,
    ) -> Result<Self, HypervisorContinuumError> {
        let elf_blake3 = blake3_hex(elf_bytes);
        let com1_rx_blake3 = blake3_hex(com1_rx);
        let com1_tx_blake3 = blake3_hex(com1_tx);
        let com1_rx_bytes = u64::try_from(com1_rx.len()).unwrap_or(u64::MAX);
        let com1_tx_bytes = u64::try_from(com1_tx.len()).unwrap_or(u64::MAX);
        Self::new(
            elf_blake3,
            parent_snapshot_blake3,
            schedule_seed,
            vcpu_count,
            com1_rx_blake3,
            com1_rx_bytes,
            com1_tx_blake3,
            com1_tx_bytes,
            exit_status,
        )
    }

    /// Construct and seal a `pvh-derivation-receipt-v1` from precomputed BLAKE3 digests.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        elf_blake3: String,
        parent_snapshot_blake3: Option<String>,
        schedule_seed: u64,
        vcpu_count: u32,
        com1_rx_blake3: String,
        com1_rx_bytes: u64,
        com1_tx_blake3: String,
        com1_tx_bytes: u64,
        exit_status: i32,
    ) -> Result<Self, HypervisorContinuumError> {
        require_single_vcpu(vcpu_count)?;
        validate_hex_field("elf_blake3", &elf_blake3)?;
        if let Some(parent) = parent_snapshot_blake3.as_deref() {
            validate_hex_field("parent_snapshot_blake3", parent)?;
        }
        validate_hex_field("com1_rx_blake3", &com1_rx_blake3)?;
        validate_hex_field("com1_tx_blake3", &com1_tx_blake3)?;

        let mut receipt = Self {
            schema: PVH_DERIVATION_RECEIPT_SCHEMA_V1.to_string(),
            elf_blake3,
            parent_snapshot_blake3,
            schedule_seed,
            vcpu_count,
            com1_rx_blake3,
            com1_rx_bytes,
            com1_tx_blake3,
            com1_tx_bytes,
            exit_status,
            receipt_digest: String::new(),
        };
        receipt.receipt_digest = receipt.compute_receipt_digest()?;
        Ok(receipt)
    }

    /// Recompute the domain-separated BLAKE3 digest sealing all PVH receipt fields.
    pub fn compute_receipt_digest(&self) -> Result<String, HypervisorContinuumError> {
        require_single_vcpu(self.vcpu_count)?;
        if self.schema != PVH_DERIVATION_RECEIPT_SCHEMA_V1 {
            return Err(HypervisorContinuumError::UnsupportedSchema {
                expected: PVH_DERIVATION_RECEIPT_SCHEMA_V1,
                found: self.schema.clone(),
            });
        }
        validate_hex_field("elf_blake3", &self.elf_blake3)?;
        if let Some(parent) = self.parent_snapshot_blake3.as_deref() {
            validate_hex_field("parent_snapshot_blake3", parent)?;
        }
        validate_hex_field("com1_rx_blake3", &self.com1_rx_blake3)?;
        validate_hex_field("com1_tx_blake3", &self.com1_tx_blake3)?;

        let mut frame = DigestFrame::new(PVH_RECEIPT_DOMAIN_V1);
        frame.text("schema", &self.schema);
        frame.text("elf_blake3", &self.elf_blake3);
        match self.parent_snapshot_blake3.as_deref() {
            None => frame.bool_byte("has_parent_snapshot", false),
            Some(parent) => {
                frame.bool_byte("has_parent_snapshot", true);
                frame.text("parent_snapshot_blake3", parent);
            }
        }
        frame.u64_le("schedule_seed", self.schedule_seed);
        frame.u32_le("vcpu_count", self.vcpu_count);
        frame.text("com1_rx_blake3", &self.com1_rx_blake3);
        frame.u64_le("com1_rx_bytes", self.com1_rx_bytes);
        frame.text("com1_tx_blake3", &self.com1_tx_blake3);
        frame.u64_le("com1_tx_bytes", self.com1_tx_bytes);
        frame.i32_le("exit_status", self.exit_status);
        Ok(frame.finish_hex())
    }

    /// Fail-closed integrity check verifying `REQUIRED_VCPUS = 1`, schema, hex digests,
    /// and tamper-proof `receipt_digest`.
    pub fn validate(&self) -> Result<(), HypervisorContinuumError> {
        require_single_vcpu(self.vcpu_count)?;
        validate_hex_field("receipt_digest", &self.receipt_digest)?;
        let expected = self.compute_receipt_digest()?;
        if self.receipt_digest != expected {
            return Err(HypervisorContinuumError::DigestMismatch {
                field: "receipt_digest",
                expected,
                found: self.receipt_digest.clone(),
            });
        }
        Ok(())
    }
}

// ============================================================================
// 2. Runtime Repeatability Gate Receipt (`REPEATABILITY_GATE=PASS|FAIL`)
// ============================================================================

/// Closed-world runtime repeatability gate verdict consumed by Lattice Condition nodes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum RepeatabilityGateStatus {
    Pass,
    Fail,
}

impl RepeatabilityGateStatus {
    /// Exact Lattice stdout token (`REPEATABILITY_GATE=PASS` or `REPEATABILITY_GATE=FAIL`).
    #[must_use]
    pub const fn as_lattice_token(self) -> &'static str {
        match self {
            Self::Pass => REPEATABILITY_GATE_PASS_TOKEN,
            Self::Fail => REPEATABILITY_GATE_FAIL_TOKEN,
        }
    }

    /// Parse an exact Lattice repeatability gate token.
    #[must_use]
    pub fn from_lattice_token(token: &str) -> Option<Self> {
        match token.trim() {
            REPEATABILITY_GATE_PASS_TOKEN => Some(Self::Pass),
            REPEATABILITY_GATE_FAIL_TOKEN => Some(Self::Fail),
            _ => None,
        }
    }
}

/// Sealed runtime determinism and probe-drift gate receipt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RepeatabilityGateReceiptV1 {
    pub schema: String,
    pub status: RepeatabilityGateStatus,
    pub lattice_token: String,
    pub vcpu_count: u32,
    pub seed: u64,
    pub snapshot_descriptor_blake3: String,
    pub run_a_digest_blake3: String,
    pub run_b_digest_blake3: String,
    pub probe_drift_count: u64,
    pub rounds_compared: u64,
    pub receipt_digest: String,
}

impl RepeatabilityGateReceiptV1 {
    /// Evaluate two repeated single-vCPU KVM runs under identical `(seed, snapshot_descriptor)`
    /// and seal `REPEATABILITY_GATE=PASS` iff both run digests match, `probe_drift_count == 0`,
    /// and `rounds_compared > 0`.
    pub fn evaluate(
        vcpu_count: u32,
        seed: u64,
        snapshot_descriptor_blake3: String,
        run_a_digest_blake3: String,
        run_b_digest_blake3: String,
        probe_drift_count: u64,
        rounds_compared: u64,
    ) -> Result<Self, HypervisorContinuumError> {
        require_single_vcpu(vcpu_count)?;
        validate_hex_field("snapshot_descriptor_blake3", &snapshot_descriptor_blake3)?;
        validate_hex_field("run_a_digest_blake3", &run_a_digest_blake3)?;
        validate_hex_field("run_b_digest_blake3", &run_b_digest_blake3)?;

        let status = if run_a_digest_blake3 == run_b_digest_blake3
            && probe_drift_count == 0
            && rounds_compared > 0
        {
            RepeatabilityGateStatus::Pass
        } else {
            RepeatabilityGateStatus::Fail
        };

        let mut receipt = Self {
            schema: REPEATABILITY_GATE_RECEIPT_SCHEMA_V1.to_string(),
            status,
            lattice_token: status.as_lattice_token().to_string(),
            vcpu_count,
            seed,
            snapshot_descriptor_blake3,
            run_a_digest_blake3,
            run_b_digest_blake3,
            probe_drift_count,
            rounds_compared,
            receipt_digest: String::new(),
        };
        receipt.receipt_digest = receipt.compute_receipt_digest()?;
        Ok(receipt)
    }

    /// Recompute the domain-separated BLAKE3 digest sealing the repeatability receipt.
    pub fn compute_receipt_digest(&self) -> Result<String, HypervisorContinuumError> {
        require_single_vcpu(self.vcpu_count)?;
        if self.schema != REPEATABILITY_GATE_RECEIPT_SCHEMA_V1 {
            return Err(HypervisorContinuumError::UnsupportedSchema {
                expected: REPEATABILITY_GATE_RECEIPT_SCHEMA_V1,
                found: self.schema.clone(),
            });
        }
        validate_hex_field(
            "snapshot_descriptor_blake3",
            &self.snapshot_descriptor_blake3,
        )?;
        validate_hex_field("run_a_digest_blake3", &self.run_a_digest_blake3)?;
        validate_hex_field("run_b_digest_blake3", &self.run_b_digest_blake3)?;

        let mut frame = DigestFrame::new(REPEATABILITY_RECEIPT_DOMAIN_V1);
        frame.text("schema", &self.schema);
        frame.text("lattice_token", self.status.as_lattice_token());
        frame.u32_le("vcpu_count", self.vcpu_count);
        frame.u64_le("seed", self.seed);
        frame.text(
            "snapshot_descriptor_blake3",
            &self.snapshot_descriptor_blake3,
        );
        frame.text("run_a_digest_blake3", &self.run_a_digest_blake3);
        frame.text("run_b_digest_blake3", &self.run_b_digest_blake3);
        frame.u64_le("probe_drift_count", self.probe_drift_count);
        frame.u64_le("rounds_compared", self.rounds_compared);
        Ok(frame.finish_hex())
    }

    /// Fail-closed validation enforcing `REQUIRED_VCPUS = 1`, exact token consistency,
    /// anti-forgery verdict check, and `receipt_digest` integrity.
    pub fn validate(&self) -> Result<(), HypervisorContinuumError> {
        require_single_vcpu(self.vcpu_count)?;
        validate_hex_field("receipt_digest", &self.receipt_digest)?;
        if self.lattice_token != self.status.as_lattice_token() {
            return Err(HypervisorContinuumError::InconsistentVerdict {
                detail: format!(
                    "lattice_token {:?} does not match status {}",
                    self.lattice_token,
                    self.status.as_lattice_token()
                ),
            });
        }
        let expected_status = if self.run_a_digest_blake3 == self.run_b_digest_blake3
            && self.probe_drift_count == 0
            && self.rounds_compared > 0
        {
            RepeatabilityGateStatus::Pass
        } else {
            RepeatabilityGateStatus::Fail
        };
        if self.status != expected_status {
            return Err(HypervisorContinuumError::InconsistentVerdict {
                detail: format!(
                    "recorded status {} contradicts observed digests/drift/rounds (expected {})",
                    self.status.as_lattice_token(),
                    expected_status.as_lattice_token()
                ),
            });
        }
        let expected = self.compute_receipt_digest()?;
        if self.receipt_digest != expected {
            return Err(HypervisorContinuumError::DigestMismatch {
                field: "receipt_digest",
                expected,
                found: self.receipt_digest.clone(),
            });
        }
        Ok(())
    }
}

// ============================================================================
// 3. Dual-Oracle Adversarial Campaign Summary (`CampaignSummaryV1`)
// ============================================================================

/// Adversarial fault schedule family exercised against imperative storage/network shells.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AdversarialFaultClass {
    /// Mutant-`M` injected bug oracle verifying campaign detection sensitivity.
    MutantM,
    /// `fsync`-lie fault where acknowledged durable flushes drop or reorder writes.
    FsyncLie,
    /// Torn-write / sudden power-cut storage crash schedule.
    StorageCrash,
    /// Multi-turn helical fault schedule (`network-ring`, `volatile-write-ring`, `degraded-io-ring`).
    HelicalSchedule,
}

impl AdversarialFaultClass {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::MutantM => "mutant-m",
            Self::FsyncLie => "fsync-lie",
            Self::StorageCrash => "storage-crash",
            Self::HelicalSchedule => "helical-schedule",
        }
    }
}

/// Pure core Vein Lean 4 theorem paired with an adversarial shell-attack campaign.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VeinInvariantBinding {
    pub theorem_name: String,
    pub lean_module: String,
    pub verified: bool,
    pub proof_digest_blake3: String,
}

impl VeinInvariantBinding {
    pub fn validate(&self) -> Result<(), HypervisorContinuumError> {
        validate_text_field("vein_invariants.theorem_name", &self.theorem_name)?;
        validate_text_field("vein_invariants.lean_module", &self.lean_module)?;
        validate_hex_field(
            "vein_invariants.proof_digest_blake3",
            &self.proof_digest_blake3,
        )?;
        Ok(())
    }
}

/// Terminal outcome classification of a Wave 10 dual-oracle campaign.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CampaignOutcome {
    Clean,
    BugsFound,
    AssertionFloorFailed,
}

impl CampaignOutcome {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Clean => "clean",
            Self::BugsFound => "bugs_found",
            Self::AssertionFloorFailed => "assertion_floor_failed",
        }
    }
}

/// Canonical `CampaignSummaryV1` pairing mutant-`M`, `fsync`-lie, storage-crash,
/// and helical adversarial fault schedules with Vein Lean 4 core invariants.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CampaignSummaryV1 {
    pub schema: String,
    pub campaign_id: String,
    pub vcpu_count: u32,
    pub outcome: CampaignOutcome,
    pub seeds: Vec<u64>,
    pub fault_classes: Vec<AdversarialFaultClass>,
    pub vein_invariants: Vec<VeinInvariantBinding>,
    pub total_rounds: u64,
    pub total_branches: u64,
    pub bugs_found: u64,
    pub assertions_passed: u64,
    pub assertions_failed: u64,
    pub assertion_floor_failures: u64,
    pub kernel_blake3: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub initrd_blake3: Option<String>,
    pub summary_digest: String,
}

impl CampaignSummaryV1 {
    /// Construct and seal a `CampaignSummaryV1` enforcing `REQUIRED_VCPUS = 1`.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        campaign_id: String,
        vcpu_count: u32,
        seeds: Vec<u64>,
        fault_classes: Vec<AdversarialFaultClass>,
        vein_invariants: Vec<VeinInvariantBinding>,
        total_rounds: u64,
        total_branches: u64,
        bugs_found: u64,
        assertions_passed: u64,
        assertions_failed: u64,
        assertion_floor_failures: u64,
        kernel_blake3: String,
        initrd_blake3: Option<String>,
    ) -> Result<Self, HypervisorContinuumError> {
        require_single_vcpu(vcpu_count)?;
        validate_text_field("campaign_id", &campaign_id)?;
        if seeds.is_empty() || seeds.len() > MAX_CAMPAIGN_SEEDS {
            return Err(HypervisorContinuumError::InvalidCollectionBound {
                field: "seeds",
                count: seeds.len(),
                min: 1,
                max: MAX_CAMPAIGN_SEEDS,
            });
        }
        if fault_classes.is_empty() {
            return Err(HypervisorContinuumError::InvalidCollectionBound {
                field: "fault_classes",
                count: 0,
                min: 1,
                max: 4,
            });
        }
        if vein_invariants.is_empty() || vein_invariants.len() > MAX_VEIN_INVARIANTS {
            return Err(HypervisorContinuumError::InvalidCollectionBound {
                field: "vein_invariants",
                count: vein_invariants.len(),
                min: 1,
                max: MAX_VEIN_INVARIANTS,
            });
        }
        for invariant in &vein_invariants {
            invariant.validate()?;
        }
        validate_hex_field("kernel_blake3", &kernel_blake3)?;
        if let Some(initrd) = initrd_blake3.as_deref() {
            validate_hex_field("initrd_blake3", initrd)?;
        }

        let all_invariants_verified = vein_invariants.iter().all(|inv| inv.verified);
        let outcome = if assertion_floor_failures > 0 {
            CampaignOutcome::AssertionFloorFailed
        } else if bugs_found > 0 || assertions_failed > 0 || !all_invariants_verified {
            CampaignOutcome::BugsFound
        } else {
            CampaignOutcome::Clean
        };

        let mut summary = Self {
            schema: CONTINUUM_CAMPAIGN_SUMMARY_SCHEMA_V1.to_string(),
            campaign_id,
            vcpu_count,
            outcome,
            seeds,
            fault_classes,
            vein_invariants,
            total_rounds,
            total_branches,
            bugs_found,
            assertions_passed,
            assertions_failed,
            assertion_floor_failures,
            kernel_blake3,
            initrd_blake3,
            summary_digest: String::new(),
        };
        summary.summary_digest = summary.compute_summary_digest()?;
        Ok(summary)
    }

    /// Recompute the domain-separated BLAKE3 digest over all campaign summary fields.
    pub fn compute_summary_digest(&self) -> Result<String, HypervisorContinuumError> {
        require_single_vcpu(self.vcpu_count)?;
        if self.schema != CONTINUUM_CAMPAIGN_SUMMARY_SCHEMA_V1 {
            return Err(HypervisorContinuumError::UnsupportedSchema {
                expected: CONTINUUM_CAMPAIGN_SUMMARY_SCHEMA_V1,
                found: self.schema.clone(),
            });
        }
        validate_text_field("campaign_id", &self.campaign_id)?;
        validate_hex_field("kernel_blake3", &self.kernel_blake3)?;
        if let Some(initrd) = self.initrd_blake3.as_deref() {
            validate_hex_field("initrd_blake3", initrd)?;
        }

        let mut frame = DigestFrame::new(CAMPAIGN_SUMMARY_DOMAIN_V1);
        frame.text("schema", &self.schema);
        frame.text("campaign_id", &self.campaign_id);
        frame.u32_le("vcpu_count", self.vcpu_count);
        frame.text("outcome", self.outcome.as_str());
        frame.count("seed_count", self.seeds.len());
        for &seed in &self.seeds {
            frame.u64_le("seed", seed);
        }
        frame.count("fault_class_count", self.fault_classes.len());
        for &fc in &self.fault_classes {
            frame.text("fault_class", fc.as_str());
        }
        frame.count("vein_invariant_count", self.vein_invariants.len());
        for inv in &self.vein_invariants {
            inv.validate()?;
            frame.text("theorem_name", &inv.theorem_name);
            frame.text("lean_module", &inv.lean_module);
            frame.bool_byte("verified", inv.verified);
            frame.text("proof_digest_blake3", &inv.proof_digest_blake3);
        }
        frame.u64_le("total_rounds", self.total_rounds);
        frame.u64_le("total_branches", self.total_branches);
        frame.u64_le("bugs_found", self.bugs_found);
        frame.u64_le("assertions_passed", self.assertions_passed);
        frame.u64_le("assertions_failed", self.assertions_failed);
        frame.u64_le("assertion_floor_failures", self.assertion_floor_failures);
        frame.text("kernel_blake3", &self.kernel_blake3);
        match self.initrd_blake3.as_deref() {
            None => frame.bool_byte("has_initrd", false),
            Some(initrd) => {
                frame.bool_byte("has_initrd", true);
                frame.text("initrd_blake3", initrd);
            }
        }
        Ok(frame.finish_hex())
    }

    /// Fail-closed validation of `REQUIRED_VCPUS = 1`, bounds, invariants, outcome
    /// consistency, and `summary_digest` integrity.
    pub fn validate(&self) -> Result<(), HypervisorContinuumError> {
        require_single_vcpu(self.vcpu_count)?;
        if self.seeds.is_empty() || self.seeds.len() > MAX_CAMPAIGN_SEEDS {
            return Err(HypervisorContinuumError::InvalidCollectionBound {
                field: "seeds",
                count: self.seeds.len(),
                min: 1,
                max: MAX_CAMPAIGN_SEEDS,
            });
        }
        if self.fault_classes.is_empty() {
            return Err(HypervisorContinuumError::InvalidCollectionBound {
                field: "fault_classes",
                count: 0,
                min: 1,
                max: 4,
            });
        }
        if self.vein_invariants.is_empty() || self.vein_invariants.len() > MAX_VEIN_INVARIANTS {
            return Err(HypervisorContinuumError::InvalidCollectionBound {
                field: "vein_invariants",
                count: self.vein_invariants.len(),
                min: 1,
                max: MAX_VEIN_INVARIANTS,
            });
        }
        validate_hex_field("summary_digest", &self.summary_digest)?;

        let all_invariants_verified = self.vein_invariants.iter().all(|inv| inv.verified);
        let expected_outcome = if self.assertion_floor_failures > 0 {
            CampaignOutcome::AssertionFloorFailed
        } else if self.bugs_found > 0 || self.assertions_failed > 0 || !all_invariants_verified {
            CampaignOutcome::BugsFound
        } else {
            CampaignOutcome::Clean
        };
        if self.outcome != expected_outcome {
            return Err(HypervisorContinuumError::InconsistentVerdict {
                detail: format!(
                    "campaign outcome {:?} contradicts counts/invariants (expected {:?})",
                    self.outcome, expected_outcome
                ),
            });
        }

        let expected = self.compute_summary_digest()?;
        if self.summary_digest != expected {
            return Err(HypervisorContinuumError::DigestMismatch {
                field: "summary_digest",
                expected,
                found: self.summary_digest.clone(),
            });
        }
        Ok(())
    }

    /// Returns `true` iff the campaign passed cleanly with zero bugs, zero failed
    /// assertions, zero floor failures, and every paired Vein Lean 4 invariant verified.
    #[must_use]
    pub fn is_clean(&self) -> bool {
        self.outcome == CampaignOutcome::Clean
            && self.vcpu_count == REQUIRED_VCPUS
            && self.bugs_found == 0
            && self.assertions_failed == 0
            && self.assertion_floor_failures == 0
            && self.vein_invariants.iter().all(|inv| inv.verified)
    }
}

// ============================================================================
// 4. 6 Canonical SDK Assertions & `kiln.failure-trace.v1` Emission
// ============================================================================

/// The 6 canonical OnixOS fleet cohort SDK assertions enforced across cohort rebases.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CanonicalSdkAssertion {
    KilnRaftFencing,
    AspenMoltenRaftConsensusSnapshot,
    GrubTrialRollback,
    ZeroDowntimeDrain,
    MantleCasBlake3CorruptionRejection,
    IrohOnlyLiveness,
}

impl CanonicalSdkAssertion {
    /// Complete ordered set of all 6 canonical SDK assertions.
    pub const ALL: [Self; 6] = [
        Self::KilnRaftFencing,
        Self::AspenMoltenRaftConsensusSnapshot,
        Self::GrubTrialRollback,
        Self::ZeroDowntimeDrain,
        Self::MantleCasBlake3CorruptionRejection,
        Self::IrohOnlyLiveness,
    ];

    /// Canonical wire assertion ID matching `chaoscontrol-fault/src/onixos_cohort.rs`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::KilnRaftFencing => "kiln-raft-fencing",
            Self::AspenMoltenRaftConsensusSnapshot => "aspen-molten-raft-consensus-snapshot",
            Self::GrubTrialRollback => "grub-trial-rollback",
            Self::ZeroDowntimeDrain => "zero-downtime-drain",
            Self::MantleCasBlake3CorruptionRejection => "mantle-cas-blake3-corruption-rejection",
            Self::IrohOnlyLiveness => "iroh-only-liveness",
        }
    }

    /// Parse a canonical wire assertion ID.
    #[must_use]
    pub fn parse(id: &str) -> Option<Self> {
        match id {
            "kiln-raft-fencing" => Some(Self::KilnRaftFencing),
            "aspen-molten-raft-consensus-snapshot" => Some(Self::AspenMoltenRaftConsensusSnapshot),
            "grub-trial-rollback" => Some(Self::GrubTrialRollback),
            "zero-downtime-drain" => Some(Self::ZeroDowntimeDrain),
            "mantle-cas-blake3-corruption-rejection" => {
                Some(Self::MantleCasBlake3CorruptionRejection)
            }
            "iroh-only-liveness" => Some(Self::IrohOnlyLiveness),
            _ => None,
        }
    }
}

/// Outcome of one canonical SDK assertion observed inside a single-vCPU cohort run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SdkAssertionOutcome {
    pub assertion: CanonicalSdkAssertion,
    pub passed: bool,
    pub host: String,
    pub vm_id: u32,
    pub virtual_tick: u64,
    pub detail: String,
}

/// One ordered regression event inside a `kiln.failure-trace.v1` artifact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KilnFailureTraceEventV1 {
    pub seq: u64,
    pub at_ms: u64,
    pub host: String,
    pub assertion: CanonicalSdkAssertion,
    pub vm_id: u32,
    pub virtual_tick: u64,
    pub fault_schedule_digest: String,
    pub detail: String,
}

/// Bounded, deterministic `kiln.failure-trace.v1` regression artifact emitted
/// whenever one or more of the 6 canonical SDK assertions fail.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KilnFailureTraceV1 {
    pub schema: String,
    pub trace_id: String,
    pub repository: String,
    pub hosts: Vec<String>,
    pub captured_at_ms: u64,
    pub vcpu_count: u32,
    pub seed: u64,
    pub failing_assertions: Vec<CanonicalSdkAssertion>,
    pub events: Vec<KilnFailureTraceEventV1>,
    pub trace_digest: String,
}

impl KilnFailureTraceV1 {
    /// Enforce all 6 canonical SDK assertions under `REQUIRED_VCPUS = 1`.
    ///
    /// Returns:
    /// - `Ok(None)` when all 6 canonical assertions are present and passed.
    /// - `Ok(Some(trace))` (`schema = "kiln.failure-trace.v1"`) when any canonical
    ///   assertion regressed.
    /// - `Err(...)` fail-closed on `vcpu_count != 1`, missing/duplicate canonical
    ///   assertions, or malformed identifiers/digests.
    pub fn emit_on_regression(
        repository: String,
        captured_at_ms: u64,
        vcpu_count: u32,
        seed: u64,
        fault_schedule_digest: String,
        outcomes: &[SdkAssertionOutcome],
    ) -> Result<Option<Self>, HypervisorContinuumError> {
        require_single_vcpu(vcpu_count)?;
        validate_text_field("repository", &repository)?;
        validate_hex_field("fault_schedule_digest", &fault_schedule_digest)?;

        let mut seen = BTreeSet::new();
        for outcome in outcomes {
            validate_text_field("outcomes.host", &outcome.host)?;
            validate_text_field("outcomes.detail", &outcome.detail)?;
            if !seen.insert(outcome.assertion) {
                return Err(HypervisorContinuumError::IncompleteSdkAssertionSet {
                    detail: format!("duplicate canonical assertion {:?}", outcome.assertion.as_str()),
                });
            }
        }
        for required in CanonicalSdkAssertion::ALL {
            if !seen.contains(&required) {
                return Err(HypervisorContinuumError::IncompleteSdkAssertionSet {
                    detail: format!("missing mandatory canonical assertion {:?}", required.as_str()),
                });
            }
        }

        let failing: Vec<&SdkAssertionOutcome> = outcomes.iter().filter(|o| !o.passed).collect();
        if failing.is_empty() {
            return Ok(None);
        }

        let mut host_set = BTreeSet::new();
        let mut failing_assertions = Vec::with_capacity(failing.len());
        let mut events = Vec::with_capacity(failing.len());
        let mut id_frame = DigestFrame::new(FAILURE_TRACE_ID_DOMAIN_V1);
        id_frame.text("repository", &repository);
        id_frame.u64_le("captured_at_ms", captured_at_ms);
        id_frame.u64_le("seed", seed);
        id_frame.text("fault_schedule_digest", &fault_schedule_digest);

        for (index, outcome) in failing.iter().enumerate() {
            let seq = u64::try_from(index + 1).unwrap_or(u64::MAX);
            host_set.insert(outcome.host.clone());
            failing_assertions.push(outcome.assertion);
            id_frame.text("assertion", outcome.assertion.as_str());
            id_frame.text("host", &outcome.host);
            id_frame.u64_le("virtual_tick", outcome.virtual_tick);

            events.push(KilnFailureTraceEventV1 {
                seq,
                at_ms: captured_at_ms,
                host: outcome.host.clone(),
                assertion: outcome.assertion,
                vm_id: outcome.vm_id,
                virtual_tick: outcome.virtual_tick,
                fault_schedule_digest: fault_schedule_digest.clone(),
                detail: outcome.detail.clone(),
            });
        }

        let id_hex = id_frame.finish_hex();
        let short_id = id_hex.get(..16).unwrap_or(&id_hex);
        let trace_id = format!("ft-{short_id}");
        let hosts: Vec<String> = host_set.into_iter().collect();

        let mut trace = Self {
            schema: KILN_FAILURE_TRACE_SCHEMA_V1.to_string(),
            trace_id,
            repository,
            hosts,
            captured_at_ms,
            vcpu_count,
            seed,
            failing_assertions,
            events,
            trace_digest: String::new(),
        };
        trace.trace_digest = trace.compute_trace_digest()?;
        Ok(Some(trace))
    }

    /// Recompute the domain-separated BLAKE3 digest over all trace fields.
    pub fn compute_trace_digest(&self) -> Result<String, HypervisorContinuumError> {
        require_single_vcpu(self.vcpu_count)?;
        if self.schema != KILN_FAILURE_TRACE_SCHEMA_V1 {
            return Err(HypervisorContinuumError::UnsupportedSchema {
                expected: KILN_FAILURE_TRACE_SCHEMA_V1,
                found: self.schema.clone(),
            });
        }
        validate_text_field("trace_id", &self.trace_id)?;
        validate_text_field("repository", &self.repository)?;

        let mut frame = DigestFrame::new(FAILURE_TRACE_DIGEST_DOMAIN_V1);
        frame.text("schema", &self.schema);
        frame.text("trace_id", &self.trace_id);
        frame.text("repository", &self.repository);
        frame.count("host_count", self.hosts.len());
        for host in &self.hosts {
            validate_text_field("hosts", host)?;
            frame.text("host", host);
        }
        frame.u64_le("captured_at_ms", self.captured_at_ms);
        frame.u32_le("vcpu_count", self.vcpu_count);
        frame.u64_le("seed", self.seed);
        frame.count("failing_assertion_count", self.failing_assertions.len());
        for assertion in &self.failing_assertions {
            frame.text("failing_assertion", assertion.as_str());
        }
        frame.count("event_count", self.events.len());
        for event in &self.events {
            validate_text_field("events.host", &event.host)?;
            validate_hex_field("events.fault_schedule_digest", &event.fault_schedule_digest)?;
            validate_text_field("events.detail", &event.detail)?;
            frame.u64_le("seq", event.seq);
            frame.u64_le("at_ms", event.at_ms);
            frame.text("host", &event.host);
            frame.text("assertion", event.assertion.as_str());
            frame.u32_le("vm_id", event.vm_id);
            frame.u64_le("virtual_tick", event.virtual_tick);
            frame.text("fault_schedule_digest", &event.fault_schedule_digest);
            frame.text("detail", &event.detail);
        }
        Ok(frame.finish_hex())
    }

    /// Fail-closed validation of `REQUIRED_VCPUS = 1`, schema, event monotonicity,
    /// non-empty regression records, and `trace_digest` integrity.
    pub fn validate(&self) -> Result<(), HypervisorContinuumError> {
        require_single_vcpu(self.vcpu_count)?;
        if self.events.is_empty() || self.events.len() > MAX_FAILURE_TRACE_EVENTS {
            return Err(HypervisorContinuumError::InvalidCollectionBound {
                field: "events",
                count: self.events.len(),
                min: 1,
                max: MAX_FAILURE_TRACE_EVENTS,
            });
        }
        if self.failing_assertions.is_empty() {
            return Err(HypervisorContinuumError::InvalidCollectionBound {
                field: "failing_assertions",
                count: 0,
                min: 1,
                max: CanonicalSdkAssertion::ALL.len(),
            });
        }
        let mut prev_seq = 0u64;
        for (index, event) in self.events.iter().enumerate() {
            if event.seq <= prev_seq {
                return Err(HypervisorContinuumError::NonMonotonicEventSeq {
                    index,
                    seq: event.seq,
                });
            }
            prev_seq = event.seq;
        }
        validate_hex_field("trace_digest", &self.trace_digest)?;
        let expected = self.compute_trace_digest()?;
        if self.trace_digest != expected {
            return Err(HypervisorContinuumError::DigestMismatch {
                field: "trace_digest",
                expected,
                found: self.trace_digest.clone(),
            });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex64(ch: char) -> String {
        std::iter::repeat_n(ch, 64).collect()
    }

    fn all_passing_sdk_outcomes() -> Vec<SdkAssertionOutcome> {
        CanonicalSdkAssertion::ALL
            .iter()
            .enumerate()
            .map(|(i, &assertion)| SdkAssertionOutcome {
                assertion,
                passed: true,
                host: format!("node-{}", ['a', 'b', 'c'][i % 3]),
                vm_id: u32::try_from(i % 3).unwrap_or(0),
                virtual_tick: 100 + u64::try_from(i).unwrap_or(0) * 10,
                detail: "assertion satisfied".to_string(),
            })
            .collect()
    }

    #[test]
    fn pvh_derivation_receipt_com1_io_is_deterministic_and_tamper_evident() {
        let elf = b"\x7fELF\x02\x01\x01\x00static-pvh-noble-kernel";
        let rx = b"derive:input:com1-rx-stream\n";
        let tx = b"derive:output:com1-tx-stream=ok\n";

        let r1 = PvhDerivationReceiptV1::from_raw_streams(
            elf,
            Some(hex64('a')),
            42,
            REQUIRED_VCPUS,
            rx,
            tx,
            0,
        )
        .expect("valid PVH receipt");
        let r2 = PvhDerivationReceiptV1::from_raw_streams(
            elf,
            Some(hex64('a')),
            42,
            REQUIRED_VCPUS,
            rx,
            tx,
            0,
        )
        .expect("identical replay");

        assert_eq!(r1.schema, PVH_DERIVATION_RECEIPT_SCHEMA_V1);
        assert_eq!(r1, r2);
        assert!(r1.validate().is_ok());

        // Flipping one COM1 TX byte changes com1_tx_blake3 and receipt_digest.
        let r_diff = PvhDerivationReceiptV1::from_raw_streams(
            elf,
            Some(hex64('a')),
            42,
            REQUIRED_VCPUS,
            rx,
            b"derive:output:com1-tx-stream=NO\n",
            0,
        )
        .expect("alternate TX");
        assert_ne!(r1.com1_tx_blake3, r_diff.com1_tx_blake3);
        assert_ne!(r1.receipt_digest, r_diff.receipt_digest);

        // Tampering exit_status invalidates receipt_digest.
        let mut tampered = r1.clone();
        tampered.exit_status = 1;
        assert!(matches!(
            tampered.validate(),
            Err(HypervisorContinuumError::DigestMismatch { .. })
        ));
    }

    #[test]
    fn strict_single_vcpu_guard_rejects_smp_in_every_entrypoint() {
        for bad_vcpus in [0u32, 2, 4, 16] {
            assert_eq!(
                PvhDerivationReceiptV1::from_raw_streams(
                    b"elf",
                    None,
                    1,
                    bad_vcpus,
                    b"in",
                    b"out",
                    0,
                ),
                Err(HypervisorContinuumError::InvalidSmpNonClaim {
                    vcpu_count: bad_vcpus
                })
            );

            assert_eq!(
                RepeatabilityGateReceiptV1::evaluate(
                    bad_vcpus,
                    7,
                    hex64('1'),
                    hex64('2'),
                    hex64('2'),
                    0,
                    10,
                ),
                Err(HypervisorContinuumError::InvalidSmpNonClaim {
                    vcpu_count: bad_vcpus
                })
            );

            assert_eq!(
                CampaignSummaryV1::new(
                    "camp-smp".to_string(),
                    bad_vcpus,
                    vec![1],
                    vec![AdversarialFaultClass::HelicalSchedule],
                    vec![VeinInvariantBinding {
                        theorem_name: "raft_election_safety".to_string(),
                        lean_module: "Vein.Raft.Safety".to_string(),
                        verified: true,
                        proof_digest_blake3: hex64('9'),
                    }],
                    10,
                    20,
                    0,
                    6,
                    0,
                    0,
                    hex64('a'),
                    None,
                ),
                Err(HypervisorContinuumError::InvalidSmpNonClaim {
                    vcpu_count: bad_vcpus
                })
            );

            assert_eq!(
                KilnFailureTraceV1::emit_on_regression(
                    "brittonr/chaoscontrol".to_string(),
                    1_700_000_000_000,
                    bad_vcpus,
                    9,
                    hex64('f'),
                    &all_passing_sdk_outcomes(),
                ),
                Err(HypervisorContinuumError::InvalidSmpNonClaim {
                    vcpu_count: bad_vcpus
                })
            );
        }
    }

    #[test]
    fn repeatability_gate_emits_pass_and_fail_tokens_and_blocks_forgery() {
        let pass = RepeatabilityGateReceiptV1::evaluate(
            REQUIRED_VCPUS,
            99,
            hex64('a'),
            hex64('b'),
            hex64('b'),
            0,
            16,
        )
        .expect("pass receipt");
        assert_eq!(pass.status, RepeatabilityGateStatus::Pass);
        assert_eq!(pass.lattice_token, REPEATABILITY_GATE_PASS_TOKEN);
        assert_eq!(
            RepeatabilityGateStatus::from_lattice_token(&pass.lattice_token),
            Some(RepeatabilityGateStatus::Pass)
        );
        assert!(pass.validate().is_ok());

        let fail_drift = RepeatabilityGateReceiptV1::evaluate(
            REQUIRED_VCPUS,
            99,
            hex64('a'),
            hex64('b'),
            hex64('b'),
            1,
            16,
        )
        .expect("drift fail receipt");
        assert_eq!(fail_drift.status, RepeatabilityGateStatus::Fail);
        assert_eq!(fail_drift.lattice_token, REPEATABILITY_GATE_FAIL_TOKEN);
        assert!(fail_drift.validate().is_ok());

        // Attempting to forge Pass when probe_drift_count > 0 must fail closed.
        let mut forged = fail_drift;
        forged.status = RepeatabilityGateStatus::Pass;
        forged.lattice_token = REPEATABILITY_GATE_PASS_TOKEN.to_string();
        forged.receipt_digest = forged.compute_receipt_digest().expect("recompute");
        assert!(matches!(
            forged.validate(),
            Err(HypervisorContinuumError::InconsistentVerdict { .. })
        ));
    }

    #[test]
    fn campaign_summary_pairs_adversarial_faults_and_vein_invariants() {
        let invariants = vec![VeinInvariantBinding {
            theorem_name: "commit_index_monotonic".to_string(),
            lean_module: "Vein.Consensus.Raft".to_string(),
            verified: true,
            proof_digest_blake3: hex64('c'),
        }];
        let clean = CampaignSummaryV1::new(
            "wave10-dual-oracle".to_string(),
            REQUIRED_VCPUS,
            vec![1, 2, 3],
            vec![
                AdversarialFaultClass::MutantM,
                AdversarialFaultClass::FsyncLie,
                AdversarialFaultClass::StorageCrash,
                AdversarialFaultClass::HelicalSchedule,
            ],
            invariants.clone(),
            120,
            480,
            0,
            60,
            0,
            0,
            hex64('d'),
            Some(hex64('e')),
        )
        .expect("clean campaign");
        assert!(clean.is_clean());
        assert!(clean.validate().is_ok());

        // Unverified Vein invariant forces BugsFound even with 0 runtime bugs.
        let mut unverified_invariants = invariants;
        unverified_invariants[0].verified = false;
        let failed = CampaignSummaryV1::new(
            "wave10-unverified-lean".to_string(),
            REQUIRED_VCPUS,
            vec![1],
            vec![AdversarialFaultClass::FsyncLie],
            unverified_invariants,
            10,
            20,
            0,
            6,
            0,
            0,
            hex64('d'),
            None,
        )
        .expect("bugs found campaign");
        assert_eq!(failed.outcome, CampaignOutcome::BugsFound);
        assert!(!failed.is_clean());
        assert!(failed.validate().is_ok());
    }

    #[test]
    fn kiln_failure_trace_enforces_all_six_canonical_sdk_assertions() {
        // All 6 passing -> None emitted.
        let clean = KilnFailureTraceV1::emit_on_regression(
            "brittonr/chaoscontrol".to_string(),
            1_700_000_000_000,
            REQUIRED_VCPUS,
            1234,
            hex64('5'),
            &all_passing_sdk_outcomes(),
        )
        .expect("all pass");
        assert!(clean.is_none());

        // Missing 1 canonical assertion -> fail-closed error.
        let mut incomplete = all_passing_sdk_outcomes();
        incomplete.pop();
        assert!(matches!(
            KilnFailureTraceV1::emit_on_regression(
                "brittonr/chaoscontrol".to_string(),
                1_700_000_000_000,
                REQUIRED_VCPUS,
                1234,
                hex64('5'),
                &incomplete,
            ),
            Err(HypervisorContinuumError::IncompleteSdkAssertionSet { .. })
        ));

        // Failing 2 assertions -> deterministic kiln.failure-trace.v1 emitted.
        let mut regressed = all_passing_sdk_outcomes();
        regressed[0].passed = false;
        regressed[0].detail = "stale lease accepted during partition".to_string();
        regressed[2].passed = false;
        regressed[2].detail = "GRUB trial boot failed to rollback".to_string();

        let trace = KilnFailureTraceV1::emit_on_regression(
            "brittonr/chaoscontrol".to_string(),
            1_700_000_000_000,
            REQUIRED_VCPUS,
            1234,
            hex64('5'),
            &regressed,
        )
        .expect("trace emitted")
        .expect("Some trace");

        assert_eq!(trace.schema, KILN_FAILURE_TRACE_SCHEMA_V1);
        assert!(trace.trace_id.starts_with("ft-"));
        assert_eq!(
            trace.failing_assertions,
            vec![
                CanonicalSdkAssertion::KilnRaftFencing,
                CanonicalSdkAssertion::GrubTrialRollback,
            ]
        );
        assert_eq!(trace.events.len(), 2);
        assert!(trace.validate().is_ok());

        // JSON round-trip preserves validity.
        let json = serde_json::to_string(&trace).expect("serialize");
        let parsed: KilnFailureTraceV1 = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(parsed, trace);
        assert!(parsed.validate().is_ok());
    }
}
