//! Machine-readable replay verdict artifacts.
//!
//! These records are Rust-owned runtime evidence. Nickel/contracts validate the
//! public JSON shape, but replay classification remains here with the executor
//! that observed snapshot validation and assertion outcomes.
//!
//! The DTO definitions, replay classes, snapshot statuses, and validation
//! decisions are owned by `chaoscontrol-replay-evidence-core` and re-exported
//! here for compatibility. This module keeps only shell concerns: binding
//! verdicts to observed bug/oracle state, hashing artifact bytes, generating
//! run IDs from the clock, and writing verdict files.

use crate::checkpoint::SerializableBug;
use crate::validated_config::{Blake3Hex, Sha256Digest};
use chaoscontrol_replay::snapshot_store::{ReplayParentSnapshotRef, SnapshotStoreError};
#[cfg(test)]
use chaoscontrol_vmm::scheduler::core::ProgressBudget;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sha2::{Digest, Sha256};
use std::fmt;
use std::fs;
use std::io::Write;
use std::path::{Component, Path};
use std::time::{SystemTime, UNIX_EPOCH};

use chaoscontrol_replay_evidence_core::classify::classify_replay;
pub use chaoscontrol_replay_evidence_core::dto::{
    ArtifactHash, ReplayClass, ReplayCommandContext, ReplayScheduleVariant,
    ReplaySnapshotValidation, ReplayVerdict, SnapshotValidationStatus, NOT_REPRODUCED_EXIT_STATUS,
    REPLAY_VERDICT_SCHEMA_VERSION, REPRODUCED_EXIT_STATUS,
};

/// Validation error returned when constructing or deserializing a [`ValidatedReplayVerdict`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReplayVerdictValidationError {
    /// `schema_version` did not equal [`REPLAY_VERDICT_SCHEMA_VERSION`].
    UnsupportedSchemaVersion {
        /// Observed schema version.
        found: u32,
        /// Expected schema version.
        expected: u32,
    },
    /// A required non-empty text field was empty, whitespace-only, or contained NUL.
    InvalidTextField(&'static str),
    /// `reproduced` conflicted with `replay_class`.
    ReproducedClassMismatch {
        /// Recorded `replay_class`.
        replay_class: ReplayClass,
        /// Recorded `reproduced` flag.
        reproduced: bool,
    },
    /// `command.exit_status` conflicted with `reproduced`.
    ExitStatusMismatch {
        /// Recorded exit status.
        found: i32,
        /// Expected exit status.
        expected: i32,
    },
    /// An `artifact_hashes` entry had an empty/NUL path or malformed `sha256:<64 hex>` digest.
    InvalidArtifactHash(String),
    /// `schedule_variant.policy_blake3` was not a 64-character lowercase hex BLAKE3 digest.
    InvalidPolicyBlake3(String),
    /// `snapshot.reference` contained an empty field, unsafe path, or malformed verified digest.
    InvalidSnapshotReference(&'static str),
}

impl fmt::Display for ReplayVerdictValidationError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedSchemaVersion { found, expected } => write!(
                formatter,
                "unsupported replay verdict schema_version {found} (expected {expected})"
            ),
            Self::InvalidTextField(field) => {
                write!(formatter, "replay verdict field {field:?} must be non-empty and NUL-free")
            }
            Self::ReproducedClassMismatch {
                replay_class,
                reproduced,
            } => write!(
                formatter,
                "replay verdict reproduced={reproduced} conflicts with replay_class={replay_class:?}"
            ),
            Self::ExitStatusMismatch { found, expected } => write!(
                formatter,
                "replay verdict exit_status={found} conflicts with expected {expected}"
            ),
            Self::InvalidArtifactHash(detail) => {
                write!(formatter, "invalid replay verdict artifact hash: {detail}")
            }
            Self::InvalidPolicyBlake3(raw) => write!(
                formatter,
                "invalid schedule_variant.policy_blake3 {raw:?} (expected 64 lowercase hex)"
            ),
            Self::InvalidSnapshotReference(detail) => {
                write!(formatter, "invalid replay verdict snapshot reference: {detail}")
            }
        }
    }
}

impl std::error::Error for ReplayVerdictValidationError {}

fn is_valid_non_empty_text(raw: &str) -> bool {
    !raw.trim().is_empty() && !raw.contains('\0')
}

fn is_safe_relative_snapshot_path(raw: &str) -> bool {
    if !is_valid_non_empty_text(raw) || raw.starts_with('/') || raw.contains('\\') {
        return false;
    }
    let mut saw_normal = false;
    for component in Path::new(raw).components() {
        match component {
            Component::Normal(_) => saw_normal = true,
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return false,
        }
    }
    saw_normal
}

/// Deserialization-validated wrapper around [`ReplayVerdict`].
///
/// Enforces exact [`REPLAY_VERDICT_SCHEMA_VERSION`], non-empty NUL-free text
/// fields, valid `sha256:<64 hex>` artifact hashes, valid 64-hex
/// `policy_blake3`, safe snapshot reference paths, and consistency between
/// `replay_class`, `reproduced`, and `command.exit_status` while preserving
/// byte-for-byte identical JSON wire format.
///
/// Direct tuple construction and field access are forbidden because the inner
/// [`ReplayVerdict`] is private:
///
/// ```compile_fail
/// use chaoscontrol_explore::replay_verdict::{ReplayVerdict, ValidatedReplayVerdict};
///
/// let raw = ReplayVerdict::no_bug_found("run-1".into(), "cmd".into(), "diag");
/// let _ = ValidatedReplayVerdict(raw);
/// ```
///
/// ```compile_fail
/// use chaoscontrol_explore::replay_verdict::{ReplayVerdict, ValidatedReplayVerdict};
///
/// let raw = ReplayVerdict::no_bug_found("run-1".into(), "cmd".into(), "diag");
/// let valid = ValidatedReplayVerdict::try_new(raw).unwrap();
/// let _ = &valid.0;
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedReplayVerdict(ReplayVerdict);

impl ValidatedReplayVerdict {
    /// Validate a [`ReplayVerdict`] against schema, digest, path, and verdict-consistency invariants.
    pub fn try_new(verdict: ReplayVerdict) -> Result<Self, ReplayVerdictValidationError> {
        if verdict.schema_version != REPLAY_VERDICT_SCHEMA_VERSION {
            return Err(ReplayVerdictValidationError::UnsupportedSchemaVersion {
                found: verdict.schema_version,
                expected: REPLAY_VERDICT_SCHEMA_VERSION,
            });
        }
        if !is_valid_non_empty_text(&verdict.run_id) {
            return Err(ReplayVerdictValidationError::InvalidTextField("run_id"));
        }
        if !is_valid_non_empty_text(&verdict.command.command) {
            return Err(ReplayVerdictValidationError::InvalidTextField(
                "command.command",
            ));
        }
        if !is_valid_non_empty_text(&verdict.diagnostic) {
            return Err(ReplayVerdictValidationError::InvalidTextField("diagnostic"));
        }
        if let Some(bug_path) = verdict.bug_path.as_deref() {
            if !is_valid_non_empty_text(bug_path) {
                return Err(ReplayVerdictValidationError::InvalidTextField("bug_path"));
            }
        }
        let expected_reproduced = verdict.replay_class == ReplayClass::SnapshotBackedReproduced;
        if verdict.reproduced != expected_reproduced {
            return Err(ReplayVerdictValidationError::ReproducedClassMismatch {
                replay_class: verdict.replay_class,
                reproduced: verdict.reproduced,
            });
        }
        let expected_exit_status = if expected_reproduced {
            REPRODUCED_EXIT_STATUS
        } else {
            NOT_REPRODUCED_EXIT_STATUS
        };
        if verdict.command.exit_status != expected_exit_status {
            return Err(ReplayVerdictValidationError::ExitStatusMismatch {
                found: verdict.command.exit_status,
                expected: expected_exit_status,
            });
        }
        for artifact in &verdict.artifact_hashes {
            if !is_valid_non_empty_text(&artifact.path) {
                return Err(ReplayVerdictValidationError::InvalidArtifactHash(
                    "empty or NUL artifact path".to_string(),
                ));
            }
            Sha256Digest::parse(&artifact.sha256)
                .map_err(|error| ReplayVerdictValidationError::InvalidArtifactHash(error.to_string()))?;
        }
        if let Some(variant) = verdict.schedule_variant.as_ref() {
            Blake3Hex::parse(&variant.policy_blake3).map_err(|_| {
                ReplayVerdictValidationError::InvalidPolicyBlake3(variant.policy_blake3.clone())
            })?;
        }
        if let Some(reference) = verdict.snapshot.reference.as_ref() {
            if !is_valid_non_empty_text(&reference.store) {
                return Err(ReplayVerdictValidationError::InvalidSnapshotReference(
                    "empty or NUL store",
                ));
            }
            if !is_valid_non_empty_text(&reference.codec) {
                return Err(ReplayVerdictValidationError::InvalidSnapshotReference(
                    "empty or NUL codec",
                ));
            }
            if !is_safe_relative_snapshot_path(&reference.path) {
                return Err(ReplayVerdictValidationError::InvalidSnapshotReference(
                    "unsafe or empty snapshot path",
                ));
            }
            if verdict.snapshot.digest_verified && Sha256Digest::parse(&reference.digest).is_err() {
                return Err(ReplayVerdictValidationError::InvalidSnapshotReference(
                    "verified snapshot reference has malformed sha256 digest",
                ));
            }
        }
        Ok(Self(verdict))
    }

    /// Borrow the validated [`ReplayVerdict`].
    #[must_use]
    pub fn as_verdict(&self) -> &ReplayVerdict {
        &self.0
    }

    /// Consume and return the validated [`ReplayVerdict`].
    #[must_use]
    pub fn into_inner(self) -> ReplayVerdict {
        self.0
    }
}

impl AsRef<ReplayVerdict> for ValidatedReplayVerdict {
    fn as_ref(&self) -> &ReplayVerdict {
        self.as_verdict()
    }
}

impl From<ValidatedReplayVerdict> for ReplayVerdict {
    fn from(value: ValidatedReplayVerdict) -> Self {
        value.into_inner()
    }
}

impl Serialize for ValidatedReplayVerdict {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for ValidatedReplayVerdict {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = ReplayVerdict::deserialize(deserializer)?;
        Self::try_new(raw).map_err(serde::de::Error::custom)
    }
}

pub struct ReproduceVerdictInput<'a> {
    pub run_id: String,
    pub command: String,
    pub exit_status: i32,
    pub bug_path: String,
    pub bug_artifact_hash: ArtifactHash,
    pub bug: &'a SerializableBug,
    pub snapshot: ReplaySnapshotValidation,
    pub admitted_report: Option<&'a chaoscontrol_fault::oracle::OracleReport>,
    /// Result of comparing every live VM scheduler to the selected variant.
    pub executed_schedule_matches: bool,
    /// Independently restored parent observations, before the fault run starts.
    pub replay_parent_context: Option<(&'a chaoscontrol_fault::oracle::OracleReport, u64)>,
    pub target_failed: bool,
    pub diagnostic: String,
}

fn replay_schedule_variant(
    variant: &chaoscontrol_vmm::scheduler::ScheduleVariant,
) -> Result<ReplayScheduleVariant, crate::bug::identity::BugIdentityError> {
    let bytes = serde_json::to_vec(variant)
        .map_err(|_error| crate::bug::identity::BugIdentityError::MalformedCarrier)?;
    let policy_hash = blake3::derive_key("chaoscontrol.replay.schedule-variant-policy.v2", &bytes);
    Ok(ReplayScheduleVariant {
        scheduler_seed: variant.scheduler_seed,
        strategy: variant.strategy_override,
        progress_budget_override: variant.progress_budget_override,
        policy_blake3: blake3::Hash::from_bytes(policy_hash).to_hex().to_string(),
    })
}

#[cfg(test)]
fn replay_schedule_variant_matches(
    variant: &chaoscontrol_vmm::scheduler::ScheduleVariant,
    evidence: &ReplayScheduleVariant,
) -> bool {
    replay_schedule_variant(variant).is_ok_and(|expected| expected == *evidence)
}

/// Bind a replay verdict to the observed bug, oracle report, and command
/// outcome. Fails closed when the claimed outcome conflicts with the admitted
/// evidence carriers.
pub fn verdict_from_reproduce(
    input: ReproduceVerdictInput<'_>,
) -> Result<ReplayVerdict, crate::bug::identity::BugIdentityError> {
    let ReproduceVerdictInput {
        run_id,
        command,
        exit_status,
        bug_path,
        bug_artifact_hash,
        bug,
        snapshot,
        admitted_report,
        executed_schedule_matches,
        replay_parent_context,
        target_failed,
        diagnostic,
    } = input;
    if !is_valid_non_empty_text(&run_id)
        || !is_valid_non_empty_text(&command)
        || !is_valid_non_empty_text(&bug_path)
        || !is_valid_non_empty_text(&diagnostic)
        || Sha256Digest::parse(&bug_artifact_hash.sha256).is_err()
    {
        return Err(crate::bug::identity::BugIdentityError::MalformedCarrier);
    }
    let assertion_identity = bug.require_replay_identity()?.clone();
    let replay_class = classify_reproduce(bug, &snapshot, target_failed);
    let reproduced = replay_class == ReplayClass::SnapshotBackedReproduced;
    let expected_exit_status = if reproduced {
        REPRODUCED_EXIT_STATUS
    } else {
        NOT_REPRODUCED_EXIT_STATUS
    };
    if exit_status != expected_exit_status {
        return Err(crate::bug::identity::BugIdentityError::MalformedCarrier);
    }
    if matches!(
        replay_class,
        ReplayClass::SnapshotBackedReproduced | ReplayClass::SnapshotBackedNotReproduced
    ) {
        if !executed_schedule_matches {
            return Err(crate::bug::identity::BugIdentityError::ReportMismatch);
        }
        if let Some(marker) = bug.marker_context.as_ref() {
            let (parent_report, tick) = replay_parent_context
                .ok_or(crate::bug::identity::BugIdentityError::ReportMismatch)?;
            crate::marker_branching::validate_parent_context(marker, parent_report, tick)
                .map_err(|_| crate::bug::identity::BugIdentityError::ReportMismatch)?;
        }
        let report =
            admitted_report.ok_or(crate::bug::identity::BugIdentityError::ReportMismatch)?;
        let record = crate::bug::identity::resolve_restored_report(
            bug.assertion_id,
            Some(&assertion_identity),
            report,
        )?;
        if record.fallback_scope != bug.fallback_scope
            || record.process_instances != bug.process_instances
        {
            return Err(crate::bug::identity::BugIdentityError::ReportMismatch);
        }
        let report_failed = record.verdict() == chaoscontrol_fault::oracle::Verdict::Failed;
        if report_failed != target_failed {
            return Err(crate::bug::identity::BugIdentityError::ReportMismatch);
        }
    }
    if bug_artifact_hash.path != bug_path {
        return Err(crate::bug::identity::BugIdentityError::ArtifactMismatch);
    }
    let mut artifact_hashes = vec![bug_artifact_hash];
    if snapshot.digest_verified {
        if let Some(reference) = snapshot.reference.as_ref() {
            if !is_safe_relative_snapshot_path(&reference.path)
                || Sha256Digest::parse(&reference.digest).is_err()
            {
                return Err(crate::bug::identity::BugIdentityError::MalformedCarrier);
            }
            let bug_parent = Path::new(&bug_path)
                .parent()
                .unwrap_or_else(|| Path::new("."));
            artifact_hashes.push(ArtifactHash {
                path: bug_parent
                    .join(&reference.path)
                    .to_string_lossy()
                    .into_owned(),
                sha256: reference.digest.clone(),
            });
        }
    }

    let schedule_variant = bug
        .schedule_variant
        .as_ref()
        .map(replay_schedule_variant)
        .transpose()?;

    Ok(ReplayVerdict {
        schema_version: REPLAY_VERDICT_SCHEMA_VERSION,
        run_id,
        replay_class,
        reproduced,
        command: ReplayCommandContext {
            command,
            exit_status,
        },
        diagnostic,
        bug_path: Some(bug_path),
        bug_id: Some(bug.bug_id),
        assertion_id: Some(bug.assertion_id),
        assertion_identity: Some(assertion_identity),
        fallback_scope: bug.fallback_scope.clone(),
        process_instances: bug.process_instances.clone(),
        marker_context: bug.marker_context.clone(),
        replay_parent_depth: Some(bug.replay_parent_depth),
        schedule_variant,
        snapshot,
        artifact_hashes,
    })
}

/// Map a snapshot store failure onto the public snapshot validation status.
pub fn snapshot_validation_from_error(
    reference: ReplayParentSnapshotRef,
    error: &SnapshotStoreError,
) -> ReplaySnapshotValidation {
    let status = match error {
        SnapshotStoreError::Missing { .. } => SnapshotValidationStatus::MissingArtifact,
        SnapshotStoreError::DigestMismatch { .. } | SnapshotStoreError::InvalidDigest { .. } => {
            SnapshotValidationStatus::InvalidDigest
        }
        SnapshotStoreError::UnsupportedStore { .. }
        | SnapshotStoreError::UnsupportedCodec { .. }
        | SnapshotStoreError::UnsupportedSchema { .. }
        | SnapshotStoreError::PathEscape { .. }
        | SnapshotStoreError::NotRegular { .. }
        | SnapshotStoreError::NotDirectory { .. }
        | SnapshotStoreError::TooLarge { .. }
        | SnapshotStoreError::DecompressedTooLarge { .. }
        | SnapshotStoreError::MetadataMismatch { .. }
        | SnapshotStoreError::Io { .. }
        | SnapshotStoreError::Json { .. }
        | SnapshotStoreError::CborEncode { .. }
        | SnapshotStoreError::CborDecode { .. } => SnapshotValidationStatus::InvalidRef,
    };
    ReplaySnapshotValidation {
        status,
        present: false,
        digest_verified: false,
        reference: Some(reference),
        diagnostic: Some(error.to_string()),
    }
}

pub fn classify_reproduce(
    bug: &SerializableBug,
    snapshot: &ReplaySnapshotValidation,
    target_failed: bool,
) -> ReplayClass {
    classify_replay(
        bug.require_replay_identity().is_ok(),
        bug.replay_parent_depth,
        snapshot.status,
        target_failed,
    )
}

pub fn write_verdict(
    path: impl AsRef<Path>,
    verdict: &ReplayVerdict,
) -> Result<(), std::io::Error> {
    let path = path.as_ref();
    let mut bytes = serde_json::to_vec_pretty(verdict)
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
    bytes.push(b'\n');
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let directory = fs::File::open(parent)?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    temporary.write_all(&bytes)?;
    temporary.as_file().sync_all()?;
    temporary
        .persist_noclobber(path)
        .map_err(|error| error.error)?;
    directory.sync_all()?;
    Ok(())
}

pub fn hash_bytes(path: impl Into<String>, bytes: &[u8]) -> ArtifactHash {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    ArtifactHash {
        path: path.into(),
        sha256: format!("sha256:{:x}", hasher.finalize()),
    }
}

pub fn new_run_id() -> String {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    format!("replay-{millis}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checkpoint::SerializableSchedule;
    use chaoscontrol_fault::oracle::PropertyOracle;
    use chaoscontrol_protocol::admission::{BoundAssertionEvent, CatalogBuilder};

    const TEST_RUN_ID: &str = "replay-test";
    const TEST_VARIANT_SEED: u64 = 73;
    const TEST_MINIMUM_QUANTUM: u64 = 2;
    const TEST_MAXIMUM_QUANTUM: u64 = 9;
    const TEST_QUANTUM_OVERRIDE: u64 = 5;

    fn snapshot_ref() -> ReplayParentSnapshotRef {
        ReplayParentSnapshotRef {
            store: "file-content-addressed".to_string(),
            digest: "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
                .to_string(),
            codec: chaoscontrol_replay_evidence_core::CURRENT_SNAPSHOT_CODEC.to_string(),
            schema_version: chaoscontrol_replay_evidence_core::CURRENT_SNAPSHOT_SCHEMA_VERSION,
            path: "snapshots/0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef.snapshot.bin"
                .to_string(),
        }
    }

    fn bug_hash() -> ArtifactHash {
        hash_bytes("bug_2.json", b"bounded bug fixture")
    }

    fn bug(depth: u32, has_ref: bool) -> SerializableBug {
        SerializableBug {
            bug_id: 7,
            assertion_id: 1806003755,
            assertion_identity: Some(crate::test_support::assertion_identity(1806003755)),
            fallback_scope: None,
            process_instances: Default::default(),
            marker_context: None,
            assertion_location: "raft probe".to_string(),
            schedule: SerializableSchedule { faults: Vec::new() },
            tick: 123,
            replay_parent_depth: depth,
            replay_parent_snapshot_ref: if has_ref { Some(snapshot_ref()) } else { None },
            dedup_key: Some(99),
            schedule_variant: None,
            scenario_config: None,
            scenario_summary: None,
            random_faults: false,
        }
    }

    fn report_for_bug(
        bug: &SerializableBug,
        observation: bool,
    ) -> chaoscontrol_fault::oracle::OracleReport {
        report_for_process(bug, observation, None)
    }

    fn report_for_process(
        bug: &SerializableBug,
        observation: bool,
        process: Option<&str>,
    ) -> chaoscontrol_fault::oracle::OracleReport {
        let identity = bug.require_replay_identity().expect("test identity");
        let mut builder = CatalogBuilder::begin(1).expect("catalog begins");
        builder
            .insert(identity.descriptor.clone())
            .expect("descriptor inserts");
        let catalog = builder
            .complete(identity.catalog_token)
            .expect("catalog completes");
        let mut oracle = PropertyOracle::new();
        oracle.activate_catalog(catalog).expect("catalog activates");
        oracle.begin_run();
        let details = process.map(|process| {
            serde_json::to_vec(&serde_json::json!({
                "chaoscontrol_process_identity": process,
            }))
            .unwrap()
        });
        oracle
            .record_bound_event(
                &BoundAssertionEvent {
                    catalog_token: identity.catalog_token,
                    fingerprint: identity.fingerprint,
                    kind: identity.descriptor.kind,
                },
                observation,
                details.as_deref(),
            )
            .expect("observation records");
        oracle.end_run();
        oracle.report()
    }

    #[test]
    fn classifies_snapshot_backed_reproduction() {
        let bug = bug(1, true);
        let snapshot = ReplaySnapshotValidation::valid(
            bug.replay_parent_snapshot_ref
                .clone()
                .expect("snapshot ref"),
        );
        assert_eq!(
            classify_reproduce(&bug, &snapshot, true),
            ReplayClass::SnapshotBackedReproduced
        );
        assert_eq!(
            classify_reproduce(&bug, &snapshot, false),
            ReplayClass::SnapshotBackedNotReproduced
        );
    }

    #[test]
    fn classifies_schedule_only_as_gap_even_when_reproduced() {
        let bug = bug(0, false);
        assert_eq!(
            classify_reproduce(&bug, &ReplaySnapshotValidation::not_required(), true),
            ReplayClass::ScheduleOnlyReplayGap
        );
    }

    #[test]
    fn classifies_zero_depth_snapshot_ref_as_schedule_only_gap() {
        let bug = bug(0, true);
        let snapshot = ReplaySnapshotValidation::valid(
            bug.replay_parent_snapshot_ref
                .clone()
                .expect("snapshot ref"),
        );
        assert_eq!(
            classify_reproduce(&bug, &snapshot, false),
            ReplayClass::ScheduleOnlyReplayGap
        );
    }

    #[test]
    fn classifies_snapshot_validation_failures_as_distinct_negative_classes() {
        let bug = bug(2, true);
        let reference = snapshot_ref();

        assert_eq!(
            classify_reproduce(
                &bug,
                &ReplaySnapshotValidation::missing_ref("missing replay_parent_snapshot_ref"),
                true,
            ),
            ReplayClass::MissingSnapshotRef
        );
        assert_eq!(
            classify_reproduce(
                &bug,
                &snapshot_validation_from_error(
                    reference.clone(),
                    &SnapshotStoreError::Missing {
                        path: reference.path.clone(),
                    },
                ),
                true,
            ),
            ReplayClass::MissingSnapshotArtifact
        );
        assert_eq!(
            classify_reproduce(
                &bug,
                &snapshot_validation_from_error(
                    reference.clone(),
                    &SnapshotStoreError::DigestMismatch {
                        path: reference.path.clone(),
                        expected: reference.digest.clone(),
                        actual: "sha256:ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff"
                            .to_string(),
                    },
                ),
                true,
            ),
            ReplayClass::InvalidSnapshotDigest
        );
        assert_eq!(
            classify_reproduce(
                &bug,
                &snapshot_validation_from_error(
                    reference.clone(),
                    &SnapshotStoreError::InvalidDigest {
                        digest: "sha256:not-hex".to_string(),
                    },
                ),
                true,
            ),
            ReplayClass::InvalidSnapshotDigest
        );
        assert_eq!(
            classify_reproduce(
                &bug,
                &snapshot_validation_from_error(
                    reference,
                    &SnapshotStoreError::UnsupportedCodec {
                        codec: "other-codec".to_string(),
                    },
                ),
                true,
            ),
            ReplayClass::InvalidSnapshotDigest
        );
    }

    #[test]
    fn verdict_writer_leaves_no_temp_on_failure() {
        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("verdict.json");
        std::fs::create_dir(&target).unwrap();
        let before = std::fs::read_dir(root.path()).unwrap().count();
        let verdict = ReplayVerdict::no_bug_found(
            TEST_RUN_ID.to_string(),
            "chaoscontrol-explore reproduce".to_string(),
            "none",
        );

        assert!(write_verdict(&target, &verdict).is_err());
        let after = std::fs::read_dir(root.path()).unwrap().count();
        assert_eq!(before, after);
    }

    #[test]
    fn verdict_writer_is_atomic_and_never_overwrites_or_follows_links() {
        let root = tempfile::tempdir().unwrap();
        let verdict = ReplayVerdict::no_bug_found(
            TEST_RUN_ID.to_string(),
            "chaoscontrol-explore reproduce".to_string(),
            "none",
        );
        let path = root.path().join("verdict.json");
        write_verdict(&path, &verdict).unwrap();
        let first = std::fs::read(&path).unwrap();
        assert!(write_verdict(&path, &verdict).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), first);

        let target = root.path().join("target.json");
        std::fs::write(&target, b"original").unwrap();
        let link = root.path().join("linked.json");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(write_verdict(&link, &verdict).is_err());
        assert_eq!(std::fs::read(&target).unwrap(), b"original");
    }

    #[test]
    fn no_bug_found_verdict_is_not_reproduced_and_has_no_bug_context() {
        let verdict = ReplayVerdict::no_bug_found(
            TEST_RUN_ID.to_string(),
            "chaoscontrol-explore reproduce --bug missing.json".to_string(),
            "bug file not found",
        );
        assert_eq!(verdict.replay_class, ReplayClass::NoBugFound);
        assert!(!verdict.reproduced);
        assert_eq!(verdict.command.exit_status, 1);
        assert!(verdict.bug_path.is_none());
        assert_eq!(
            verdict.snapshot.status,
            SnapshotValidationStatus::NotRequired
        );
        assert!(verdict.artifact_hashes.is_empty());
    }

    #[test]
    fn serializes_stable_snake_case_class() {
        let bug = bug(2, true);
        let report = report_for_bug(&bug, false);
        let verdict = verdict_from_reproduce(ReproduceVerdictInput {
            run_id: TEST_RUN_ID.to_string(),
            command: "chaoscontrol-explore reproduce ...".to_string(),
            exit_status: 0,
            bug_path: "bug_2.json".to_string(),
            bug_artifact_hash: bug_hash(),
            bug: &bug,
            snapshot: ReplaySnapshotValidation::valid(
                bug.replay_parent_snapshot_ref
                    .clone()
                    .expect("snapshot ref"),
            ),
            admitted_report: Some(&report),
            executed_schedule_matches: true,
            replay_parent_context: None,
            target_failed: true,
            diagnostic: "BUG REPRODUCED — assertion 1806003755 failed".to_string(),
        })
        .expect("strict identity produces verdict");
        let json = serde_json::to_string(&verdict).unwrap();
        assert!(json.contains("snapshot_backed_reproduced"));
        assert!(json.contains("digest_verified"));
        assert!(json.contains("assertion_identity"));
    }

    #[test]
    fn replay_verdict_binds_variant_and_rejects_identity_drift() {
        let mut bug = bug(2, true);
        bug.schedule_variant = Some(chaoscontrol_vmm::scheduler::ScheduleVariant {
            scheduler_seed: TEST_VARIANT_SEED,
            strategy_override: Some(
                chaoscontrol_vmm::scheduler::SchedulingStrategy::Randomized {
                    min_budget: ProgressBudget::Instructions(TEST_MINIMUM_QUANTUM),
                    max_budget: ProgressBudget::Instructions(TEST_MAXIMUM_QUANTUM),
                },
            ),
            progress_budget_override: Some(ProgressBudget::Instructions(TEST_QUANTUM_OVERRIDE)),
        });
        let report = report_for_bug(&bug, false);
        let verdict = verdict_from_reproduce(ReproduceVerdictInput {
            run_id: TEST_RUN_ID.to_string(),
            command: "chaoscontrol-explore reproduce ...".to_string(),
            exit_status: REPRODUCED_EXIT_STATUS,
            bug_path: "bug_2.json".to_string(),
            bug_artifact_hash: bug_hash(),
            bug: &bug,
            snapshot: ReplaySnapshotValidation::valid(
                bug.replay_parent_snapshot_ref
                    .clone()
                    .expect("snapshot ref"),
            ),
            admitted_report: Some(&report),
            executed_schedule_matches: true,
            replay_parent_context: None,
            target_failed: true,
            diagnostic: "variant-bound replay".to_string(),
        })
        .expect("variant-bound verdict");
        let evidence = verdict
            .schedule_variant
            .as_ref()
            .expect("schedule variant evidence");
        assert!(replay_schedule_variant_matches(
            bug.schedule_variant.as_ref().expect("bug variant"),
            evidence,
        ));
        assert!(!evidence.policy_blake3.is_empty());

        let mut drifted = evidence.clone();
        drifted.scheduler_seed = drifted.scheduler_seed.wrapping_add(1);
        assert!(!replay_schedule_variant_matches(
            bug.schedule_variant.as_ref().expect("bug variant"),
            &drifted,
        ));
    }

    #[test]
    fn rejects_legacy_bug_before_verdict_generation() {
        let mut legacy = bug(2, true);
        legacy.assertion_identity = None;
        let result = verdict_from_reproduce(ReproduceVerdictInput {
            run_id: TEST_RUN_ID.to_string(),
            command: "chaoscontrol-explore reproduce ...".to_string(),
            exit_status: 1,
            bug_path: "bug_2.json".to_string(),
            bug_artifact_hash: bug_hash(),
            bug: &legacy,
            snapshot: ReplaySnapshotValidation::missing_ref("missing ref"),
            admitted_report: None,
            executed_schedule_matches: false,
            replay_parent_context: None,
            target_failed: false,
            diagnostic: "legacy bug".to_string(),
        });

        assert!(result.is_err());
    }

    #[test]
    fn rejects_exit_status_that_conflicts_with_the_replay_class() {
        let bug = bug(2, true);
        let report = report_for_bug(&bug, false);
        let result = verdict_from_reproduce(ReproduceVerdictInput {
            run_id: TEST_RUN_ID.to_string(),
            command: "chaoscontrol-explore reproduce ...".to_string(),
            exit_status: NOT_REPRODUCED_EXIT_STATUS,
            bug_path: "bug_2.json".to_string(),
            bug_artifact_hash: bug_hash(),
            bug: &bug,
            snapshot: ReplaySnapshotValidation::valid(
                bug.replay_parent_snapshot_ref
                    .clone()
                    .expect("snapshot ref"),
            ),
            admitted_report: Some(&report),
            executed_schedule_matches: true,
            replay_parent_context: None,
            target_failed: true,
            diagnostic: "forged command status".to_string(),
        });

        assert_eq!(
            result,
            Err(crate::bug::identity::BugIdentityError::MalformedCarrier)
        );
    }

    #[test]
    fn rejects_a_reproduced_claim_that_conflicts_with_the_admitted_report() {
        let bug = bug(2, true);
        let report = report_for_bug(&bug, true);
        let result = verdict_from_reproduce(ReproduceVerdictInput {
            run_id: TEST_RUN_ID.to_string(),
            command: "chaoscontrol-explore reproduce ...".to_string(),
            exit_status: 0,
            bug_path: "bug_2.json".to_string(),
            bug_artifact_hash: bug_hash(),
            bug: &bug,
            snapshot: ReplaySnapshotValidation::valid(
                bug.replay_parent_snapshot_ref
                    .clone()
                    .expect("snapshot ref"),
            ),
            admitted_report: Some(&report),
            executed_schedule_matches: true,
            replay_parent_context: None,
            target_failed: true,
            diagnostic: "forged failure".to_string(),
        });

        assert_eq!(
            result,
            Err(crate::bug::identity::BugIdentityError::ReportMismatch)
        );
    }

    fn reproduced_input<'a>(
        bug: &'a SerializableBug,
        report: &'a chaoscontrol_fault::oracle::OracleReport,
    ) -> ReproduceVerdictInput<'a> {
        ReproduceVerdictInput {
            run_id: TEST_RUN_ID.to_string(),
            command: "reproduce retained parent".to_string(),
            exit_status: REPRODUCED_EXIT_STATUS,
            bug_path: "bug_2.json".to_string(),
            bug_artifact_hash: bug_hash(),
            bug,
            snapshot: ReplaySnapshotValidation::valid(
                bug.replay_parent_snapshot_ref.clone().unwrap(),
            ),
            admitted_report: Some(report),
            executed_schedule_matches: true,
            replay_parent_context: None,
            target_failed: true,
            diagnostic: "retained parent reproduced".to_string(),
        }
    }

    #[test]
    fn replay_owner_scope_rejects_process_substitution_and_whole_guest_promotion() {
        let mut retained = bug(2, true);
        retained.process_instances.insert("writer".to_string());
        let executed = report_for_process(&retained, false, Some("writer"));
        let other_process = report_for_process(&retained, false, Some("checkpoint"));
        let verdict = verdict_from_reproduce(reproduced_input(&retained, &executed)).unwrap();
        assert_eq!(
            verdict.process_instances,
            std::collections::BTreeSet::from(["writer".to_string()])
        );
        assert_eq!(
            verdict_from_reproduce(reproduced_input(&retained, &other_process)),
            Err(crate::bug::identity::BugIdentityError::ReportMismatch)
        );
        retained.process_instances.clear();
        assert_eq!(
            verdict_from_reproduce(reproduced_input(&retained, &executed)),
            Err(crate::bug::identity::BugIdentityError::ReportMismatch)
        );
    }

    #[test]
    fn production_verdict_rejects_live_scheduler_policy_drift() {
        use chaoscontrol_vmm::scheduler::core::ProgressMode;
        use chaoscontrol_vmm::scheduler::{ScheduleVariant, SchedulerConfig, VcpuScheduler};
        let mut bug = bug(2, true);
        let variant = ScheduleVariant {
            scheduler_seed: TEST_VARIANT_SEED,
            strategy_override: None,
            progress_budget_override: Some(ProgressBudget::Instructions(TEST_QUANTUM_OVERRIDE)),
        };
        let config = SchedulerConfig {
            num_vcpus: 2,
            ..SchedulerConfig::default()
        };
        let mut scheduler =
            VcpuScheduler::try_new(&config, ProgressMode::ExactSingleStep, vec![true; 2]).unwrap();
        scheduler.apply_variant(&variant).unwrap();
        bug.schedule_variant = Some(variant.clone());
        let report = report_for_bug(&bug, false);
        let mut input = reproduced_input(&bug, &report);
        input.executed_schedule_matches = scheduler.matches_variant(&variant);
        assert_eq!(
            verdict_from_reproduce(input)
                .unwrap()
                .schedule_variant
                .as_ref()
                .unwrap()
                .scheduler_seed,
            TEST_VARIANT_SEED
        );
        let changed = ScheduleVariant {
            scheduler_seed: TEST_VARIANT_SEED.wrapping_add(1),
            ..variant.clone()
        };
        scheduler.apply_variant(&changed).unwrap();
        let mut input = reproduced_input(&bug, &report);
        input.executed_schedule_matches = scheduler.matches_variant(&variant);
        assert_eq!(
            verdict_from_reproduce(input),
            Err(crate::bug::identity::BugIdentityError::ReportMismatch)
        );
    }

    #[test]
    fn marker_verdict_requires_exact_restored_parent_instance() {
        use chaoscontrol_protocol::branch_marker::{BranchMarker, BRANCH_MARKER_EVENT};
        let marker = BranchMarker::new(
            "raft",
            "leader-elected",
            "guest-0",
            serde_json::json!({}),
            Some(format!("b3:{}", "a".repeat(64))),
            Some("term:3".to_string()),
        )
        .unwrap();
        let mut parent_oracle = PropertyOracle::new();
        parent_oracle.begin_run();
        parent_oracle
            .record_event(BRANCH_MARKER_EVENT, serde_json::to_value(marker).unwrap())
            .unwrap();
        parent_oracle.end_run();
        let parent_report = parent_oracle.report();
        let parent_tick = 41;
        let context = crate::marker_branching::frontier_metadata(
            &crate::marker_branching::observations(&parent_report).unwrap()[0],
            parent_tick,
        );
        let mut bug = bug(2, true);
        bug.marker_context = Some(context.clone());
        let report = report_for_bug(&bug, false);
        let mut input = reproduced_input(&bug, &report);
        input.replay_parent_context = Some((&parent_report, parent_tick));
        assert_eq!(
            verdict_from_reproduce(input).unwrap().marker_context,
            Some(context.clone())
        );
        assert!(verdict_from_reproduce(reproduced_input(&bug, &report)).is_err());
        for field in [
            "marker_identity",
            "owner",
            "state_ref",
            "logical_position_ref",
            "run_id",
            "observed_tick",
        ] {
            let mut drifted = context.clone();
            match field {
                "marker_identity" => drifted.marker_identity = format!("b3:{}", "b".repeat(64)),
                "owner" => drifted.owner = "guest-1".to_string(),
                "state_ref" => drifted.state_ref = Some(format!("b3:{}", "b".repeat(64))),
                "logical_position_ref" => drifted.logical_position_ref = Some("term:4".to_string()),
                "run_id" => drifted.run_id += 1,
                "observed_tick" => drifted.observed_tick += 1,
                _ => unreachable!(),
            }
            bug.marker_context = Some(drifted);
            let mut input = reproduced_input(&bug, &report);
            input.replay_parent_context = Some((&parent_report, parent_tick));
            assert!(
                verdict_from_reproduce(input).is_err(),
                "accepted drift in {field}"
            );
        }
    }

    #[test]
    fn replay_compares_independently_valid_fallback_sink_order() {
        use chaoscontrol_protocol::fallback::{
            FallbackProcessIdentity, FallbackRecord, FallbackRecordType, FallbackSink,
            FALLBACK_RECORD_SCHEMA_VERSION,
        };
        fn executed_report(reverse: bool) -> chaoscontrol_fault::oracle::OracleReport {
            let base = crate::test_support::assertion_identity(41);
            let mut builder = CatalogBuilder::begin(1).unwrap();
            builder.insert(base.descriptor).unwrap();
            let base_catalog = builder.complete(base.catalog_token).unwrap();
            let assertion = FallbackRecord {
                schema_version: FALLBACK_RECORD_SCHEMA_VERSION,
                sequence: u64::from(reverse),
                process: FallbackProcessIdentity {
                    guest: "guest-a".to_string(),
                    process: "wal-worker".to_string(),
                },
                namespace: "org.example.store".to_string(),
                logical_key: "wal-safe".to_string(),
                record_type: FallbackRecordType::Always,
                condition: Some(false),
                message: "WAL remains safe".to_string(),
                details: serde_json::json!({}),
            };
            let lifecycle = FallbackRecord {
                sequence: u64::from(!reverse),
                logical_key: "wal-flushed".to_string(),
                record_type: FallbackRecordType::Lifecycle,
                condition: None,
                ..assertion.clone()
            };
            let ordered = if reverse {
                [lifecycle, assertion]
            } else {
                [assertion, lifecycle]
            };
            let mut sink = FallbackSink::new(2).unwrap();
            for record in ordered {
                sink.admit_line(&serde_json::to_string(&record).unwrap())
                    .unwrap();
            }
            let evidence = sink.evidence().unwrap();
            let mut oracle = PropertyOracle::new();
            oracle
                .activate_catalog_with_fallback(&base_catalog, &evidence)
                .unwrap();
            oracle.begin_run();
            oracle.record_fallback_sink(&evidence).unwrap();
            oracle.end_run();
            let report = oracle.report();
            chaoscontrol_fault::oracle_validation::validate_oracle_report_claim(&report).unwrap();
            report
        }
        let retained = executed_report(false);
        let same_execution = executed_report(false);
        let reordered_execution = executed_report(true);
        let record = retained
            .structured_assertions
            .values()
            .find(|record| record.fallback_scope.is_some())
            .unwrap();
        let facts =
            chaoscontrol_fault::oracle_validation::validate_oracle_report_claim(&retained).unwrap();
        let mut bug = bug(2, true);
        bug.assertion_id = 0;
        bug.assertion_identity = Some(
            chaoscontrol_protocol::admission::AssertionEvidenceIdentity::from_admitted(
                record.identity.as_ref().unwrap(),
                facts.catalog_token,
            )
            .unwrap(),
        );
        bug.fallback_scope = record.fallback_scope.clone();
        let verdict = verdict_from_reproduce(reproduced_input(&bug, &same_execution)).unwrap();
        assert_eq!(verdict.fallback_scope, bug.fallback_scope);
        assert_eq!(
            verdict_from_reproduce(reproduced_input(&bug, &reordered_execution)),
            Err(crate::bug::identity::BugIdentityError::ReportMismatch)
        );
    }

    #[test]
    fn verdict_from_reproduce_rejects_empty_text_malformed_hashes_and_traversal_snapshot_refs() {
        let bug = bug(2, true);
        let report = report_for_bug(&bug, false);

        let mut empty_run = reproduced_input(&bug, &report);
        empty_run.run_id = "   ".to_string();
        assert_eq!(
            verdict_from_reproduce(empty_run),
            Err(crate::bug::identity::BugIdentityError::MalformedCarrier)
        );

        let mut empty_cmd = reproduced_input(&bug, &report);
        empty_cmd.command = String::new();
        assert_eq!(
            verdict_from_reproduce(empty_cmd),
            Err(crate::bug::identity::BugIdentityError::MalformedCarrier)
        );

        let mut empty_diag = reproduced_input(&bug, &report);
        empty_diag.diagnostic = " \n ".to_string();
        assert_eq!(
            verdict_from_reproduce(empty_diag),
            Err(crate::bug::identity::BugIdentityError::MalformedCarrier)
        );

        let mut bad_hash = reproduced_input(&bug, &report);
        bad_hash.bug_artifact_hash.sha256 = "sha256:not-hex".to_string();
        assert_eq!(
            verdict_from_reproduce(bad_hash),
            Err(crate::bug::identity::BugIdentityError::MalformedCarrier)
        );

        let mut bad_snap_path = reproduced_input(&bug, &report);
        bad_snap_path.snapshot.reference.as_mut().unwrap().path =
            "../escape/snap.bin".to_string();
        assert_eq!(
            verdict_from_reproduce(bad_snap_path),
            Err(crate::bug::identity::BugIdentityError::MalformedCarrier)
        );

        let mut bad_snap_digest = reproduced_input(&bug, &report);
        bad_snap_digest.snapshot.reference.as_mut().unwrap().digest =
            "b3:0000".to_string();
        assert_eq!(
            verdict_from_reproduce(bad_snap_digest),
            Err(crate::bug::identity::BugIdentityError::MalformedCarrier)
        );
    }

    #[test]
    fn validated_replay_verdict_round_trips_and_rejects_forged_wire_documents() {
        let mut bug = bug(2, true);
        bug.schedule_variant = Some(chaoscontrol_vmm::scheduler::ScheduleVariant {
            scheduler_seed: TEST_VARIANT_SEED,
            strategy_override: None,
            progress_budget_override: Some(ProgressBudget::Instructions(TEST_QUANTUM_OVERRIDE)),
        });
        let report = report_for_bug(&bug, false);
        let raw = verdict_from_reproduce(reproduced_input(&bug, &report)).expect("verdict");
        let valid = ValidatedReplayVerdict::try_new(raw.clone()).expect("valid verdict");

        let raw_json = serde_json::to_string_pretty(&raw).expect("raw json");
        let valid_json = serde_json::to_string_pretty(&valid).expect("valid json");
        assert_eq!(raw_json, valid_json, "wire JSON must be byte-for-byte identical");

        let decoded: ValidatedReplayVerdict =
            serde_json::from_str(&valid_json).expect("deserialize validated verdict");
        assert_eq!(decoded, valid);

        let base: serde_json::Value = serde_json::from_str(&valid_json).expect("json value");
        let bad_cases: Vec<(&str, serde_json::Value)> = vec![
            ("forged schema_version", {
                let mut v = base.clone();
                v["schema_version"] = serde_json::json!(99);
                v
            }),
            ("empty run_id", {
                let mut v = base.clone();
                v["run_id"] = serde_json::json!("   ");
                v
            }),
            ("nul diagnostic", {
                let mut v = base.clone();
                v["diagnostic"] = serde_json::json!("ok\0bad");
                v
            }),
            ("empty command", {
                let mut v = base.clone();
                v["command"]["command"] = serde_json::json!("");
                v
            }),
            ("mismatched exit_status", {
                let mut v = base.clone();
                v["command"]["exit_status"] = serde_json::json!(1);
                v
            }),
            ("mismatched reproduced flag", {
                let mut v = base.clone();
                v["reproduced"] = serde_json::json!(false);
                v
            }),
            ("malformed artifact sha256", {
                let mut v = base.clone();
                v["artifact_hashes"][0]["sha256"] = serde_json::json!("sha256:short");
                v
            }),
            ("malformed policy_blake3", {
                let mut v = base.clone();
                v["schedule_variant"]["policy_blake3"] = serde_json::json!("not-hex");
                v
            }),
            ("traversal snapshot path", {
                let mut v = base.clone();
                v["snapshot"]["reference"]["path"] = serde_json::json!("../escape.bin");
                v
            }),
            ("unknown top-level field", {
                let mut v = base.clone();
                v["forged_extra"] = serde_json::json!(1);
                v
            }),
        ];

        for (label, mutated) in bad_cases {
            assert!(
                serde_json::from_value::<ValidatedReplayVerdict>(mutated).is_err(),
                "{label} must fail ValidatedReplayVerdict Deserialize"
            );
        }
    }
}
