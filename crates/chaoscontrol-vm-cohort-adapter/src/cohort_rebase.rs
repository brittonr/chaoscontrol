//! Derive-the-World Wave 10: Cached 3-node OnixOS booted setup snapshot keying,
//! deterministic `pack-initrd --bundle-shared-libs` reproducibility verification,
//! fast-path cohort rebase planning, 6 canonical SDK assertion enforcement, and
//! `kiln.failure-trace.v1` regression artifact emission.
//!
//! Strictly enforces single-vCPU determinism (`REQUIRED_VCPUS = 1`) and exact
//! 3-node quorum topology (`ONIXOS_COHORT_NODE_COUNT = 3`).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde::{Deserialize, Serialize};

/// Strict single-vCPU requirement per cohort VM (no silent SMP fallback).
pub const REQUIRED_VCPUS: u32 = 1;

/// Exact quorum size for the 3-node OnixOS + Iroh + GRUB + Kiln + Molten cohort.
pub const ONIXOS_COHORT_NODE_COUNT: usize = 3;

/// Canonical schema identifier for Kiln regression failure traces.
pub const KILN_FAILURE_TRACE_SCHEMA_V1: &str = "kiln.failure-trace.v1";

/// Required CLI flag guaranteeing deterministic shared-library closure in initrds.
pub const PACK_INITRD_BUNDLE_SHARED_LIBS_FLAG: &str = "--bundle-shared-libs";

/// All 6 canonical OnixOS fleet cohort SDK assertion IDs (matching
/// `chaoscontrol-fault/src/onixos_cohort.rs`).
pub const CANONICAL_SDK_ASSERTIONS: [&str; 6] = [
    "kiln-raft-fencing",
    "aspen-molten-raft-consensus-snapshot",
    "grub-trial-rollback",
    "zero-downtime-drain",
    "mantle-cas-blake3-corruption-rejection",
    "iroh-only-liveness",
];

const BLAKE3_HEX_LEN: usize = 64;
const MAX_TEXT_BYTES: usize = 256;
const COHORT_SNAPSHOT_KEY_DOMAIN_V1: &str = "chaoscontrol.cohort-snapshot-key.v1";
const COHORT_REBASE_PLAN_DOMAIN_V1: &str = "chaoscontrol.cohort-rebase-plan.v1";
const COHORT_FAILURE_TRACE_ID_DOMAIN_V1: &str = "kiln.failure-trace.id.v1";
const COHORT_FAILURE_TRACE_DIGEST_DOMAIN_V1: &str = "kiln.failure-trace.digest.v1";

fn is_canonical_hex64(value: &str) -> bool {
    value.len() == BLAKE3_HEX_LEN
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn validate_text(field: &'static str, value: &str) -> Result<(), CohortRebaseError> {
    if value.trim().is_empty()
        || value.len() > MAX_TEXT_BYTES
        || value.bytes().any(|b| b.is_ascii_control())
    {
        return Err(CohortRebaseError::InvalidTextField { field });
    }
    Ok(())
}

/// Fail-closed errors for Wave 10 OnixOS 3-node cohort rebasing and initrd verification.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CohortRebaseError {
    /// Strict SMP non-claim violated (`vcpus_per_vm != REQUIRED_VCPUS`).
    InvalidSmpNonClaim { vcpus_per_vm: u32 },
    /// Cohort did not specify exactly 3 nodes (`ONIXOS_COHORT_NODE_COUNT`).
    InvalidNodeCount { expected: usize, actual: usize },
    /// Digest field was not canonical 64-character lowercase hex BLAKE3.
    InvalidHexDigest { field: &'static str },
    /// Bounded text field was empty, oversized, or contained ASCII control chars.
    InvalidTextField { field: &'static str },
    /// `pack-initrd` was invoked without `--bundle-shared-libs`.
    MissingBundleSharedLibsFlag { builder_id: String },
    /// Two `pack-initrd --bundle-shared-libs` builds produced divergent outputs.
    InitrdNonDeterministic {
        detail: String,
        digest_a: String,
        digest_b: String,
    },
    /// Canonical SDK assertion set was missing a required assertion or had duplicates.
    IncompleteCanonicalAssertions { detail: String },
    /// Recorded digest did not match the recomputed canonical BLAKE3 commitment.
    DigestMismatch {
        field: &'static str,
        expected: String,
        found: String,
    },
}

impl fmt::Display for CohortRebaseError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidSmpNonClaim { vcpus_per_vm } => write!(
                formatter,
                "invalid SMP non-claim: 3-node OnixOS cohort requires vcpus_per_vm == {REQUIRED_VCPUS}, got {vcpus_per_vm}"
            ),
            Self::InvalidNodeCount { expected, actual } => {
                write!(formatter, "cohort requires exactly {expected} nodes, got {actual}")
            }
            Self::InvalidHexDigest { field } => write!(
                formatter,
                "{field}: expected canonical 64-character lowercase hex BLAKE3 digest"
            ),
            Self::InvalidTextField { field } => {
                write!(formatter, "{field}: expected bounded printable non-empty text")
            }
            Self::MissingBundleSharedLibsFlag { builder_id } => write!(
                formatter,
                "builder {builder_id:?} omitted required {PACK_INITRD_BUNDLE_SHARED_LIBS_FLAG} flag"
            ),
            Self::InitrdNonDeterministic {
                detail,
                digest_a,
                digest_b,
            } => write!(
                formatter,
                "pack-initrd --bundle-shared-libs non-deterministic ({detail}): {digest_a} != {digest_b}"
            ),
            Self::IncompleteCanonicalAssertions { detail } => {
                write!(formatter, "incomplete canonical SDK assertions: {detail}")
            }
            Self::DigestMismatch {
                field,
                expected,
                found,
            } => write!(
                formatter,
                "{field} mismatch: expected {expected}, found {found}"
            ),
        }
    }
}

impl std::error::Error for CohortRebaseError {}

/// Unconditionally enforce `vcpus_per_vm == REQUIRED_VCPUS` (1).
pub const fn enforce_cohort_single_vcpu(vcpus_per_vm: u32) -> Result<(), CohortRebaseError> {
    if vcpus_per_vm != REQUIRED_VCPUS {
        return Err(CohortRebaseError::InvalidSmpNonClaim { vcpus_per_vm });
    }
    Ok(())
}

/// Content-addressed lookup key `(kernel_blake3, initrd_blake3, topology_blake3)`
/// for cached booted 3-node OnixOS cohort setup snapshots.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CohortSnapshotKey {
    pub kernel_blake3: String,
    pub initrd_blake3: String,
    pub topology_blake3: String,
}

impl CohortSnapshotKey {
    /// Construct and validate a canonical `(kernel_blake3, initrd_blake3, topology_blake3)` key.
    pub fn new(
        kernel_blake3: String,
        initrd_blake3: String,
        topology_blake3: String,
    ) -> Result<Self, CohortRebaseError> {
        let key = Self {
            kernel_blake3,
            initrd_blake3,
            topology_blake3,
        };
        key.validate()?;
        Ok(key)
    }

    /// Validate that all three components are canonical 64-char lowercase BLAKE3 digests.
    pub fn validate(&self) -> Result<(), CohortRebaseError> {
        if !is_canonical_hex64(&self.kernel_blake3) {
            return Err(CohortRebaseError::InvalidHexDigest {
                field: "kernel_blake3",
            });
        }
        if !is_canonical_hex64(&self.initrd_blake3) {
            return Err(CohortRebaseError::InvalidHexDigest {
                field: "initrd_blake3",
            });
        }
        if !is_canonical_hex64(&self.topology_blake3) {
            return Err(CohortRebaseError::InvalidHexDigest {
                field: "topology_blake3",
            });
        }
        Ok(())
    }

    /// Compute the deterministic domain-separated BLAKE3 cache key digest.
    #[must_use]
    pub fn cache_key_digest(&self) -> String {
        let mut hasher = blake3::Hasher::new();
        hasher.update(COHORT_SNAPSHOT_KEY_DOMAIN_V1.as_bytes());
        hasher.update(b"\0");
        hasher.update(self.kernel_blake3.as_bytes());
        hasher.update(b"\0");
        hasher.update(self.initrd_blake3.as_bytes());
        hasher.update(b"\0");
        hasher.update(self.topology_blake3.as_bytes());
        hasher.finalize().to_hex().to_string()
    }
}

/// Observation of one `pack-initrd --bundle-shared-libs` build used to verify
/// bit-for-bit reproducible initrd packaging prior to cohort setup caching.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackInitrdBuildRecord {
    pub builder_id: String,
    pub bundle_shared_libs: bool,
    pub shared_lib_digests: BTreeMap<String, String>,
    pub initrd_blake3: String,
    pub size_bytes: u64,
}

impl PackInitrdBuildRecord {
    /// Validate that `--bundle-shared-libs` was enabled and all digests are canonical.
    pub fn validate(&self) -> Result<(), CohortRebaseError> {
        validate_text("builder_id", &self.builder_id)?;
        if !self.bundle_shared_libs {
            return Err(CohortRebaseError::MissingBundleSharedLibsFlag {
                builder_id: self.builder_id.clone(),
            });
        }
        if !is_canonical_hex64(&self.initrd_blake3) {
            return Err(CohortRebaseError::InvalidHexDigest {
                field: "initrd_blake3",
            });
        }
        if self.size_bytes == 0 {
            return Err(CohortRebaseError::InvalidTextField {
                field: "size_bytes",
            });
        }
        for (lib_path, digest) in &self.shared_lib_digests {
            validate_text("shared_lib_digests.path", lib_path)?;
            if !is_canonical_hex64(digest) {
                return Err(CohortRebaseError::InvalidHexDigest {
                    field: "shared_lib_digests.digest",
                });
            }
        }
        Ok(())
    }
}

/// Verify deterministic `pack-initrd --bundle-shared-libs` reproducibility across two
/// independent builds, returning the agreed `initrd_blake3` digest on success.
pub fn verify_pack_initrd_reproducibility(
    build_a: &PackInitrdBuildRecord,
    build_b: &PackInitrdBuildRecord,
) -> Result<String, CohortRebaseError> {
    build_a.validate()?;
    build_b.validate()?;

    if build_a.shared_lib_digests != build_b.shared_lib_digests {
        return Err(CohortRebaseError::InitrdNonDeterministic {
            detail: "bundled shared library closure diverged".to_string(),
            digest_a: build_a.initrd_blake3.clone(),
            digest_b: build_b.initrd_blake3.clone(),
        });
    }
    if build_a.size_bytes != build_b.size_bytes || build_a.initrd_blake3 != build_b.initrd_blake3 {
        return Err(CohortRebaseError::InitrdNonDeterministic {
            detail: format!(
                "initrd output diverged (size_a={}, size_b={})",
                build_a.size_bytes, build_b.size_bytes
            ),
            digest_a: build_a.initrd_blake3.clone(),
            digest_b: build_b.initrd_blake3.clone(),
        });
    }
    Ok(build_a.initrd_blake3.clone())
}

/// Cached post-boot 3-node OnixOS setup snapshot indexed by [`CohortSnapshotKey`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CachedBootedCohortSnapshot {
    pub key: CohortSnapshotKey,
    pub snapshot_descriptor_blake3: String,
    pub node_count: usize,
    pub vcpus_per_vm: u32,
    pub boot_virtual_ticks: u64,
}

impl CachedBootedCohortSnapshot {
    /// Validate single-vCPU invariant, 3-node quorum count, and snapshot digests.
    pub fn validate(&self) -> Result<(), CohortRebaseError> {
        enforce_cohort_single_vcpu(self.vcpus_per_vm)?;
        if self.node_count != ONIXOS_COHORT_NODE_COUNT {
            return Err(CohortRebaseError::InvalidNodeCount {
                expected: ONIXOS_COHORT_NODE_COUNT,
                actual: self.node_count,
            });
        }
        self.key.validate()?;
        if !is_canonical_hex64(&self.snapshot_descriptor_blake3) {
            return Err(CohortRebaseError::InvalidHexDigest {
                field: "snapshot_descriptor_blake3",
            });
        }
        Ok(())
    }
}

/// Selected restore path for rebasing a 3-node OnixOS cohort onto a new workload layer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum CohortRebaseMode {
    /// Cached booted setup snapshot matched `(kernel_blake3, initrd_blake3, topology_blake3)`:
    /// restore directly in milliseconds without cold-booting 3 VMs.
    FastPathCachedRestore {
        cached_snapshot_descriptor_blake3: String,
        cache_key_digest: String,
    },
    /// No cached booted setup snapshot matched the key: cold-boot 3 VMs and populate cache.
    ColdBootRequired {
        cache_key_digest: String,
        reason: String,
    },
}

/// Tamper-evident cohort rebase plan binding `(kernel_blake3, initrd_blake3, topology_blake3)`
/// and the candidate `workload_layer_blake3` to either fast-path restore or cold boot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CohortRebasePlan {
    pub key: CohortSnapshotKey,
    pub node_count: usize,
    pub vcpus_per_vm: u32,
    pub workload_layer_blake3: String,
    pub mode: CohortRebaseMode,
    pub plan_digest_blake3: String,
}

impl CohortRebasePlan {
    /// Plan a 3-node OnixOS cohort rebase, selecting [`CohortRebaseMode::FastPathCachedRestore`]
    /// when a validated cached booted snapshot matches `key`.
    pub fn plan(
        key: CohortSnapshotKey,
        node_count: usize,
        vcpus_per_vm: u32,
        workload_layer_blake3: String,
        cached_snapshots: &[CachedBootedCohortSnapshot],
    ) -> Result<Self, CohortRebaseError> {
        enforce_cohort_single_vcpu(vcpus_per_vm)?;
        if node_count != ONIXOS_COHORT_NODE_COUNT {
            return Err(CohortRebaseError::InvalidNodeCount {
                expected: ONIXOS_COHORT_NODE_COUNT,
                actual: node_count,
            });
        }
        key.validate()?;
        if !is_canonical_hex64(&workload_layer_blake3) {
            return Err(CohortRebaseError::InvalidHexDigest {
                field: "workload_layer_blake3",
            });
        }

        let cache_key_digest = key.cache_key_digest();
        let mut matched_descriptor: Option<String> = None;
        for cached in cached_snapshots {
            cached.validate()?;
            if cached.key == key && matched_descriptor.is_none() {
                matched_descriptor = Some(cached.snapshot_descriptor_blake3.clone());
            }
        }

        let mode = match matched_descriptor {
            Some(cached_snapshot_descriptor_blake3) => CohortRebaseMode::FastPathCachedRestore {
                cached_snapshot_descriptor_blake3,
                cache_key_digest,
            },
            None => CohortRebaseMode::ColdBootRequired {
                cache_key_digest,
                reason: "no cached booted setup snapshot for (kernel, initrd, topology)".to_string(),
            },
        };

        let mut plan = Self {
            key,
            node_count,
            vcpus_per_vm,
            workload_layer_blake3,
            mode,
            plan_digest_blake3: String::new(),
        };
        plan.plan_digest_blake3 = plan.compute_plan_digest()?;
        Ok(plan)
    }

    /// Recompute the domain-separated BLAKE3 digest over the cohort rebase plan.
    pub fn compute_plan_digest(&self) -> Result<String, CohortRebaseError> {
        enforce_cohort_single_vcpu(self.vcpus_per_vm)?;
        if self.node_count != ONIXOS_COHORT_NODE_COUNT {
            return Err(CohortRebaseError::InvalidNodeCount {
                expected: ONIXOS_COHORT_NODE_COUNT,
                actual: self.node_count,
            });
        }
        self.key.validate()?;
        if !is_canonical_hex64(&self.workload_layer_blake3) {
            return Err(CohortRebaseError::InvalidHexDigest {
                field: "workload_layer_blake3",
            });
        }

        let mut hasher = blake3::Hasher::new();
        hasher.update(COHORT_REBASE_PLAN_DOMAIN_V1.as_bytes());
        hasher.update(b"\0");
        hasher.update(self.key.cache_key_digest().as_bytes());
        let node_u64 = u64::try_from(self.node_count).unwrap_or(u64::MAX);
        hasher.update(&node_u64.to_le_bytes());
        hasher.update(&self.vcpus_per_vm.to_le_bytes());
        hasher.update(self.workload_layer_blake3.as_bytes());
        match &self.mode {
            CohortRebaseMode::FastPathCachedRestore {
                cached_snapshot_descriptor_blake3,
                cache_key_digest,
            } => {
                hasher.update(b"fast_path\0");
                hasher.update(cached_snapshot_descriptor_blake3.as_bytes());
                hasher.update(cache_key_digest.as_bytes());
            }
            CohortRebaseMode::ColdBootRequired {
                cache_key_digest,
                reason,
            } => {
                hasher.update(b"cold_boot\0");
                hasher.update(cache_key_digest.as_bytes());
                hasher.update(reason.as_bytes());
            }
        }
        Ok(hasher.finalize().to_hex().to_string())
    }

    /// Fail-closed integrity check for this cohort rebase plan.
    pub fn validate(&self) -> Result<(), CohortRebaseError> {
        enforce_cohort_single_vcpu(self.vcpus_per_vm)?;
        if !is_canonical_hex64(&self.plan_digest_blake3) {
            return Err(CohortRebaseError::InvalidHexDigest {
                field: "plan_digest_blake3",
            });
        }
        let expected = self.compute_plan_digest()?;
        if self.plan_digest_blake3 != expected {
            return Err(CohortRebaseError::DigestMismatch {
                field: "plan_digest_blake3",
                expected,
                found: self.plan_digest_blake3.clone(),
            });
        }
        Ok(())
    }
}

/// Outcome of one of the 6 canonical SDK assertions evaluated during a cohort rebase.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CohortSdkAssertionResult {
    pub assertion_id: String,
    pub passed: bool,
    pub node_name: String,
    pub virtual_tick: u64,
    pub detail: String,
}

/// One failure event recorded inside a cohort `kiln.failure-trace.v1` artifact.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CohortFailureTraceEventV1 {
    pub seq: u64,
    pub at_ms: u64,
    pub host: String,
    pub assertion_id: String,
    pub virtual_tick: u64,
    pub detail: String,
}

/// Deterministic `kiln.failure-trace.v1` bundle emitted on any cohort SDK assertion regression.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CohortKilnFailureTraceV1 {
    pub schema: String,
    pub trace_id: String,
    pub repository: String,
    pub hosts: Vec<String>,
    pub captured_at_ms: u64,
    pub vcpu_count: u32,
    pub cache_key_digest: String,
    pub plan_digest_blake3: String,
    pub failing_assertion_ids: Vec<String>,
    pub events: Vec<CohortFailureTraceEventV1>,
    pub trace_digest_blake3: String,
}

/// Final verdict of evaluating all 6 canonical SDK assertions on a [`CohortRebasePlan`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "verdict", rename_all = "snake_case")]
pub enum CohortRebaseVerdict {
    /// All 6 canonical SDK assertions passed under `REQUIRED_VCPUS = 1`.
    PassedAllCanonicalAssertions {
        plan_digest_blake3: String,
        assertions_verified: usize,
    },
    /// One or more canonical SDK assertions regressed; emitted `kiln.failure-trace.v1`.
    RegressionBlocked {
        plan_digest_blake3: String,
        failure_trace: Box<CohortKilnFailureTraceV1>,
    },
}

/// Enforce all 6 canonical SDK assertions on a validated [`CohortRebasePlan`] and emit
/// a deterministic `kiln.failure-trace.v1` artifact if any assertion regresses.
pub fn evaluate_cohort_rebase_assertions(
    plan: &CohortRebasePlan,
    repository: &str,
    captured_at_ms: u64,
    results: &[CohortSdkAssertionResult],
) -> Result<CohortRebaseVerdict, CohortRebaseError> {
    plan.validate()?;
    validate_text("repository", repository)?;

    let canonical_set: BTreeSet<&str> = CANONICAL_SDK_ASSERTIONS.iter().copied().collect();
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    for result in results {
        validate_text("assertion_id", &result.assertion_id)?;
        validate_text("node_name", &result.node_name)?;
        validate_text("detail", &result.detail)?;
        if !canonical_set.contains(result.assertion_id.as_str()) {
            return Err(CohortRebaseError::IncompleteCanonicalAssertions {
                detail: format!("unknown non-canonical assertion {:?}", result.assertion_id),
            });
        }
        if !seen.insert(result.assertion_id.as_str()) {
            return Err(CohortRebaseError::IncompleteCanonicalAssertions {
                detail: format!("duplicate canonical assertion {:?}", result.assertion_id),
            });
        }
    }
    for &required in &CANONICAL_SDK_ASSERTIONS {
        if !seen.contains(required) {
            return Err(CohortRebaseError::IncompleteCanonicalAssertions {
                detail: format!("missing mandatory canonical assertion {required:?}"),
            });
        }
    }

    let failing: Vec<&CohortSdkAssertionResult> = results.iter().filter(|r| !r.passed).collect();
    if failing.is_empty() {
        return Ok(CohortRebaseVerdict::PassedAllCanonicalAssertions {
            plan_digest_blake3: plan.plan_digest_blake3.clone(),
            assertions_verified: CANONICAL_SDK_ASSERTIONS.len(),
        });
    }

    let cache_key_digest = plan.key.cache_key_digest();
    let mut hosts_set = BTreeSet::new();
    let mut failing_assertion_ids = Vec::with_capacity(failing.len());
    let mut events = Vec::with_capacity(failing.len());

    let mut id_hasher = blake3::Hasher::new();
    id_hasher.update(COHORT_FAILURE_TRACE_ID_DOMAIN_V1.as_bytes());
    id_hasher.update(b"\0");
    id_hasher.update(repository.as_bytes());
    id_hasher.update(&captured_at_ms.to_le_bytes());
    id_hasher.update(plan.plan_digest_blake3.as_bytes());

    for (index, item) in failing.iter().enumerate() {
        let seq = u64::try_from(index + 1).unwrap_or(u64::MAX);
        hosts_set.insert(item.node_name.clone());
        failing_assertion_ids.push(item.assertion_id.clone());
        id_hasher.update(b"\0");
        id_hasher.update(item.assertion_id.as_bytes());
        id_hasher.update(b"\0");
        id_hasher.update(item.node_name.as_bytes());
        id_hasher.update(&item.virtual_tick.to_le_bytes());

        events.push(CohortFailureTraceEventV1 {
            seq,
            at_ms: captured_at_ms,
            host: item.node_name.clone(),
            assertion_id: item.assertion_id.clone(),
            virtual_tick: item.virtual_tick,
            detail: item.detail.clone(),
        });
    }

    let id_hex = id_hasher.finalize().to_hex().to_string();
    let short_id = id_hex.get(..16).unwrap_or(&id_hex);
    let trace_id = format!("ft-{short_id}");
    let hosts: Vec<String> = hosts_set.into_iter().collect();

    let mut digest_hasher = blake3::Hasher::new();
    digest_hasher.update(COHORT_FAILURE_TRACE_DIGEST_DOMAIN_V1.as_bytes());
    digest_hasher.update(b"\0");
    digest_hasher.update(KILN_FAILURE_TRACE_SCHEMA_V1.as_bytes());
    digest_hasher.update(trace_id.as_bytes());
    digest_hasher.update(repository.as_bytes());
    digest_hasher.update(&captured_at_ms.to_le_bytes());
    digest_hasher.update(&plan.vcpus_per_vm.to_le_bytes());
    digest_hasher.update(cache_key_digest.as_bytes());
    digest_hasher.update(plan.plan_digest_blake3.as_bytes());
    for event in &events {
        digest_hasher.update(&event.seq.to_le_bytes());
        digest_hasher.update(event.host.as_bytes());
        digest_hasher.update(event.assertion_id.as_bytes());
        digest_hasher.update(&event.virtual_tick.to_le_bytes());
        digest_hasher.update(event.detail.as_bytes());
    }
    let trace_digest_blake3 = digest_hasher.finalize().to_hex().to_string();

    Ok(CohortRebaseVerdict::RegressionBlocked {
        plan_digest_blake3: plan.plan_digest_blake3.clone(),
        failure_trace: Box::new(CohortKilnFailureTraceV1 {
            schema: KILN_FAILURE_TRACE_SCHEMA_V1.to_string(),
            trace_id,
            repository: repository.to_string(),
            hosts,
            captured_at_ms,
            vcpu_count: plan.vcpus_per_vm,
            cache_key_digest,
            plan_digest_blake3: plan.plan_digest_blake3.clone(),
            failing_assertion_ids,
            events,
            trace_digest_blake3,
        }),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex64(ch: char) -> String {
        std::iter::repeat_n(ch, 64).collect()
    }

    fn all_six_passing() -> Vec<CohortSdkAssertionResult> {
        CANONICAL_SDK_ASSERTIONS
            .iter()
            .enumerate()
            .map(|(idx, &id)| CohortSdkAssertionResult {
                assertion_id: id.to_string(),
                passed: true,
                node_name: format!("node-{}", ['a', 'b', 'c'][idx % 3]),
                virtual_tick: 500 + u64::try_from(idx).unwrap_or(0) * 50,
                detail: "canonical assertion satisfied".to_string(),
            })
            .collect()
    }

    #[test]
    fn pack_initrd_bundle_shared_libs_reproducibility_passes_and_rejects_drift() {
        let mut libs = BTreeMap::new();
        libs.insert("/lib/libc.so.6".to_string(), hex64('1'));
        libs.insert("/lib/libgcc_s.so.1".to_string(), hex64('2'));

        let build_a = PackInitrdBuildRecord {
            builder_id: "aspen1".to_string(),
            bundle_shared_libs: true,
            shared_lib_digests: libs.clone(),
            initrd_blake3: hex64('a'),
            size_bytes: 8_388_608,
        };
        let build_b = PackInitrdBuildRecord {
            builder_id: "aspen2".to_string(),
            bundle_shared_libs: true,
            shared_lib_digests: libs,
            initrd_blake3: hex64('a'),
            size_bytes: 8_388_608,
        };

        let verified =
            verify_pack_initrd_reproducibility(&build_a, &build_b).expect("reproducible initrd");
        assert_eq!(verified, hex64('a'));

        // Missing --bundle-shared-libs fails closed.
        let mut unbundled = build_b.clone();
        unbundled.bundle_shared_libs = false;
        assert!(matches!(
            verify_pack_initrd_reproducibility(&build_a, &unbundled),
            Err(CohortRebaseError::MissingBundleSharedLibsFlag { .. })
        ));

        // Divergent initrd BLAKE3 fails closed.
        let mut drifted = build_b;
        drifted.initrd_blake3 = hex64('b');
        assert!(matches!(
            verify_pack_initrd_reproducibility(&build_a, &drifted),
            Err(CohortRebaseError::InitrdNonDeterministic { .. })
        ));
    }

    #[test]
    fn cohort_rebase_uses_fast_path_cached_setup_snapshot_when_key_matches() {
        let key = CohortSnapshotKey::new(hex64('1'), hex64('2'), hex64('3')).expect("key");
        let cached = CachedBootedCohortSnapshot {
            key: key.clone(),
            snapshot_descriptor_blake3: hex64('9'),
            node_count: ONIXOS_COHORT_NODE_COUNT,
            vcpus_per_vm: REQUIRED_VCPUS,
            boot_virtual_ticks: 42_000,
        };

        // Rebase with a new workload layer still hits the cached booted setup snapshot!
        let fast_plan = CohortRebasePlan::plan(
            key.clone(),
            ONIXOS_COHORT_NODE_COUNT,
            REQUIRED_VCPUS,
            hex64('f'),
            std::slice::from_ref(&cached),
        )
        .expect("fast-path plan");
        assert!(matches!(
            fast_plan.mode,
            CohortRebaseMode::FastPathCachedRestore {
                ref cached_snapshot_descriptor_blake3,
                ..
            } if cached_snapshot_descriptor_blake3 == &hex64('9')
        ));
        assert!(fast_plan.validate().is_ok());

        // Different initrd digest requires cold boot.
        let new_key = CohortSnapshotKey::new(hex64('1'), hex64('4'), hex64('3')).expect("key");
        let cold_plan = CohortRebasePlan::plan(
            new_key,
            ONIXOS_COHORT_NODE_COUNT,
            REQUIRED_VCPUS,
            hex64('f'),
            &[cached],
        )
        .expect("cold-boot plan");
        assert!(matches!(
            cold_plan.mode,
            CohortRebaseMode::ColdBootRequired { .. }
        ));
    }

    #[test]
    fn cohort_rebase_rejects_smp_and_emits_kiln_failure_trace_v1_on_regression() {
        let key = CohortSnapshotKey::new(hex64('a'), hex64('b'), hex64('c')).expect("key");

        // Strict single-vCPU boundary enforced.
        assert_eq!(
            CohortRebasePlan::plan(key.clone(), ONIXOS_COHORT_NODE_COUNT, 2, hex64('d'), &[]),
            Err(CohortRebaseError::InvalidSmpNonClaim { vcpus_per_vm: 2 })
        );

        let plan = CohortRebasePlan::plan(
            key,
            ONIXOS_COHORT_NODE_COUNT,
            REQUIRED_VCPUS,
            hex64('d'),
            &[],
        )
        .expect("valid plan");

        // All 6 canonical SDK assertions passing -> PassedAllCanonicalAssertions.
        let pass_verdict = evaluate_cohort_rebase_assertions(
            &plan,
            "brittonr/chaoscontrol",
            1_700_000_000_000,
            &all_six_passing(),
        )
        .expect("pass");
        assert_eq!(
            pass_verdict,
            CohortRebaseVerdict::PassedAllCanonicalAssertions {
                plan_digest_blake3: plan.plan_digest_blake3.clone(),
                assertions_verified: 6,
            }
        );

        // Missing canonical assertion fails closed.
        let mut missing = all_six_passing();
        missing.pop();
        assert!(matches!(
            evaluate_cohort_rebase_assertions(
                &plan,
                "brittonr/chaoscontrol",
                1_700_000_000_000,
                &missing,
            ),
            Err(CohortRebaseError::IncompleteCanonicalAssertions { .. })
        ));

        // Regression on Mantle CAS corruption rejection -> kiln.failure-trace.v1 emitted.
        let mut regressed = all_six_passing();
        regressed[4].passed = false;
        regressed[4].detail = "corrupted CAS chunk was accepted without BLAKE3 error".to_string();
        let blocked = evaluate_cohort_rebase_assertions(
            &plan,
            "brittonr/chaoscontrol",
            1_700_000_000_000,
            &regressed,
        )
        .expect("regression verdict");
        match blocked {
            CohortRebaseVerdict::RegressionBlocked { failure_trace, .. } => {
                assert_eq!(failure_trace.schema, KILN_FAILURE_TRACE_SCHEMA_V1);
                assert_eq!(failure_trace.vcpu_count, REQUIRED_VCPUS);
                assert!(failure_trace.trace_id.starts_with("ft-"));
                assert_eq!(
                    failure_trace.failing_assertion_ids,
                    vec!["mantle-cas-blake3-corruption-rejection"]
                );
                assert_eq!(failure_trace.events.len(), 1);
            }
            other => panic!("expected RegressionBlocked, got {other:?}"),
        }
    }
}
