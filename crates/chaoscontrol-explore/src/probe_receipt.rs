//! Candidate-validation receipt for one restore probe.
//!
//! The receipt binds a candidate source revision, the checkpoint's content
//! identity, the probe's bounded result, repeat-drift facts, and expectation
//! result under one BLAKE3 digest. It records observations, not correctness or
//! release eligibility.

use crate::probe_outcome::SeekOutcome;
use crate::validated_config::{Blake3Digest, Blake3Hex};
pub use crate::validated_config::{ProbeReceiptSchemaV1, PROBE_RECEIPT_SCHEMA_V1};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;
use std::str::FromStr;

/// Receipt schema identifier.
pub const PROBE_RECEIPT_SCHEMA: &str = PROBE_RECEIPT_SCHEMA_V1;

/// Minimum allowed repeat run count in a [`ProbeReceipt`].
pub const MIN_PROBE_REPEAT_RUNS: u64 = 1;
/// Maximum allowed repeat run count in a [`ProbeReceipt`].
pub const MAX_PROBE_REPEAT_RUNS: u64 = 3;

/// Validated non-empty, NUL-free candidate source revision.
///
/// Direct tuple construction and field access are forbidden because the inner
/// `String` is private:
///
/// ```compile_fail
/// use chaoscontrol_explore::probe_receipt::CandidateRevision;
///
/// let _ = CandidateRevision(String::new());
/// ```
///
/// ```compile_fail
/// use chaoscontrol_explore::probe_receipt::CandidateRevision;
///
/// let rev = CandidateRevision::parse("abc123").unwrap();
/// let _ = &rev.0;
/// ```
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CandidateRevision(String);

impl CandidateRevision {
    /// Validate and construct a [`CandidateRevision`].
    pub fn parse(raw: &str) -> Result<Self, ProbeReceiptError> {
        Self::validate_str(raw)?;
        Ok(Self(raw.to_string()))
    }

    /// Validate and construct a [`CandidateRevision`] from an owned string.
    pub fn try_new(raw: impl Into<String>) -> Result<Self, ProbeReceiptError> {
        let value = raw.into();
        Self::validate_str(&value)?;
        Ok(Self(value))
    }

    fn validate_str(raw: &str) -> Result<(), ProbeReceiptError> {
        if raw.trim().is_empty() || raw.contains('\0') {
            return Err(ProbeReceiptError::MissingRevision);
        }
        Ok(())
    }

    /// Borrow the validated candidate revision string.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Consume and return the validated inner `String`.
    #[must_use]
    pub fn into_inner(self) -> String {
        self.0
    }
}

impl AsRef<str> for CandidateRevision {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Display for CandidateRevision {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl FromStr for CandidateRevision {
    type Err = ProbeReceiptError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        Self::parse(raw)
    }
}

impl PartialEq<&str> for CandidateRevision {
    fn eq(&self, other: &&str) -> bool {
        self.0 == *other
    }
}

impl Serialize for CandidateRevision {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for CandidateRevision {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::try_new(raw)
            .map_err(|_| serde::de::Error::custom("candidate_revision must be non-empty and NUL-free"))
    }
}

/// Validated non-empty, NUL-free failure artifact name bound into a [`ProbeReceipt`].
///
/// Direct tuple construction and field access are forbidden because the inner
/// `String` is private:
///
/// ```compile_fail
/// use chaoscontrol_explore::probe_receipt::FailureArtifactName;
///
/// let _ = FailureArtifactName(String::new());
/// ```
///
/// ```compile_fail
/// use chaoscontrol_explore::probe_receipt::FailureArtifactName;
///
/// let name = FailureArtifactName::parse("bug_0.json").unwrap();
/// let _ = &name.0;
/// ```
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FailureArtifactName(String);

impl FailureArtifactName {
    /// Validate and construct a [`FailureArtifactName`].
    pub fn parse(raw: &str) -> Result<Self, ProbeReceiptError> {
        Self::validate_str(raw)?;
        Ok(Self(raw.to_string()))
    }

    /// Validate and construct a [`FailureArtifactName`] from an owned string.
    pub fn try_new(raw: impl Into<String>) -> Result<Self, ProbeReceiptError> {
        let value = raw.into();
        Self::validate_str(&value)?;
        Ok(Self(value))
    }

    fn validate_str(raw: &str) -> Result<(), ProbeReceiptError> {
        if raw.trim().is_empty() || raw.contains('\0') {
            return Err(ProbeReceiptError::MissingFailureArtifact);
        }
        Ok(())
    }

    /// Borrow the validated artifact name.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Consume and return the validated inner `String`.
    #[must_use]
    pub fn into_inner(self) -> String {
        self.0
    }
}

impl AsRef<str> for FailureArtifactName {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Display for FailureArtifactName {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl PartialEq<&str> for FailureArtifactName {
    fn eq(&self, other: &&str) -> bool {
        self.0 == *other
    }
}

impl Serialize for FailureArtifactName {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for FailureArtifactName {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::try_new(raw)
            .map_err(|_| serde::de::Error::custom("failure_artifact must be non-empty and NUL-free"))
    }
}

/// Validated probe repeat-run count (`1..=3`).
///
/// Direct tuple construction and field access are forbidden because the inner
/// `u64` is private:
///
/// ```compile_fail
/// use chaoscontrol_explore::probe_receipt::ProbeRepeatCount;
///
/// let _ = ProbeRepeatCount(0);
/// ```
///
/// ```compile_fail
/// use chaoscontrol_explore::probe_receipt::ProbeRepeatCount;
///
/// let count = ProbeRepeatCount::try_new(2).unwrap();
/// let _ = count.0;
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ProbeRepeatCount(u64);

impl ProbeRepeatCount {
    /// Minimum allowed repeat run count (`1`).
    pub const MIN: u64 = MIN_PROBE_REPEAT_RUNS;
    /// Maximum allowed repeat run count (`3`).
    pub const MAX: u64 = MAX_PROBE_REPEAT_RUNS;

    /// Validate and construct a repeat count in `1..=3`.
    pub const fn try_new(value: u64) -> Result<Self, ProbeReceiptError> {
        if value < Self::MIN || value > Self::MAX {
            return Err(ProbeReceiptError::InvalidRepeatCount);
        }
        Ok(Self(value))
    }

    /// Return the validated repeat count.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

impl fmt::Display for ProbeRepeatCount {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.0)
    }
}

impl PartialEq<u64> for ProbeRepeatCount {
    fn eq(&self, other: &u64) -> bool {
        self.0 == *other
    }
}

impl From<ProbeRepeatCount> for u64 {
    fn from(value: ProbeRepeatCount) -> Self {
        value.get()
    }
}

impl Serialize for ProbeRepeatCount {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for ProbeRepeatCount {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = u64::deserialize(deserializer)?;
        Self::try_new(raw).map_err(|_| {
            serde::de::Error::custom(format!(
                "repeat_runs ({raw}) must be within {MIN_PROBE_REPEAT_RUNS}..={MAX_PROBE_REPEAT_RUNS}"
            ))
        })
    }
}

/// Closed bounded verdict recorded in a [`ProbeReceipt`].
///
/// Raw strings cannot be passed where a [`ProbeVerdict`] is required, and
/// matches must be exhaustive:
///
/// ```compile_fail
/// use chaoscontrol_explore::probe_receipt::ProbeVerdict;
///
/// fn takes_verdict(_verdict: ProbeVerdict) {}
/// takes_verdict("pass");
/// ```
///
/// ```compile_fail
/// use chaoscontrol_explore::probe_receipt::ProbeVerdict;
///
/// fn incomplete(verdict: ProbeVerdict) -> &'static str {
///     match verdict {
///         ProbeVerdict::Pass => "pass",
///     }
/// }
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProbeVerdict {
    /// No drift, expectation matched (if checked), and target reached (if requested).
    Pass,
    /// Drift detected, expectation failed, or target tick was not reached.
    Fail,
}

impl ProbeVerdict {
    /// Canonical lowercase wire string (`"pass"` or `"fail"`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pass => "pass",
            Self::Fail => "fail",
        }
    }
}

impl fmt::Display for ProbeVerdict {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl PartialEq<&str> for ProbeVerdict {
    fn eq(&self, other: &&str) -> bool {
        self.as_str() == *other
    }
}

/// Validated sorted, duplicate-free list of linked `b3:<64 hex>` diagnostic digests.
///
/// Direct tuple construction and field access are forbidden because the inner
/// `Vec<Blake3Digest>` is private:
///
/// ```compile_fail
/// use chaoscontrol_explore::probe_receipt::DiagnosticDigestList;
///
/// let _ = DiagnosticDigestList(vec![]);
/// ```
///
/// ```compile_fail
/// use chaoscontrol_explore::probe_receipt::DiagnosticDigestList;
///
/// let list = DiagnosticDigestList::empty();
/// let _ = &list.0;
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct DiagnosticDigestList(Vec<Blake3Digest>);

impl DiagnosticDigestList {
    /// Construct an empty [`DiagnosticDigestList`].
    #[must_use]
    pub const fn empty() -> Self {
        Self(Vec::new())
    }

    /// Canonicalize (sort and deduplicate) validated [`Blake3Digest`] items.
    #[must_use]
    pub fn from_unsorted(mut digests: Vec<Blake3Digest>) -> Self {
        digests.sort();
        digests.dedup();
        Self(digests)
    }

    /// Validate that `digests` is already strictly sorted and duplicate-free.
    pub fn try_new(digests: Vec<Blake3Digest>) -> Result<Self, ProbeReceiptError> {
        for pair in digests.windows(2) {
            if pair[0] >= pair[1] {
                return Err(ProbeReceiptError::InvalidDiagnosticDigest);
            }
        }
        Ok(Self(digests))
    }

    /// Borrow the validated digests slice.
    #[must_use]
    pub fn as_slice(&self) -> &[Blake3Digest] {
        &self.0
    }

    /// Return the digests as `&str` slices.
    #[must_use]
    pub fn as_str_vec(&self) -> Vec<&str> {
        self.0.iter().map(Blake3Digest::as_str).collect()
    }
}

impl AsRef<[Blake3Digest]> for DiagnosticDigestList {
    fn as_ref(&self) -> &[Blake3Digest] {
        self.as_slice()
    }
}

impl Serialize for DiagnosticDigestList {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for DiagnosticDigestList {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = Vec::<Blake3Digest>::deserialize(deserializer)?;
        Self::try_new(raw).map_err(|_| {
            serde::de::Error::custom(
                "diagnostic_receipt_digests must be strictly sorted and duplicate-free b3:<64 hex> digests",
            )
        })
    }
}

/// Facts bound into a probe receipt.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ProbeReceiptBody {
    /// Receipt schema identifier (`"chaoscontrol.restore-probe-receipt.v1"`).
    pub schema: ProbeReceiptSchemaV1,
    /// Exact source revision under test.
    pub candidate_revision: CandidateRevision,
    /// BLAKE3 identity of the checkpoint file bytes (64 lowercase hex).
    pub checkpoint_digest: Blake3Hex,
    /// Deterministic branch identity of the inspected moment, when bound.
    pub branch_id: Option<String>,
    /// Requested target tick, when a seek target was supplied.
    pub target_tick: Option<u64>,
    /// Whether the seek reached its target tick.
    pub seek_reached: bool,
    // r[impl chaoscontrol.agent_investigation.receipt_seek_intervention_facts]
    /// Classified seek stop reason.
    pub seek_outcome: SeekOutcome,
    /// Number of executed seek rounds.
    pub rounds_run: u64,
    /// Number of register interventions applied to the branch.
    pub intervention_count: u64,
    /// Bug artifact name, when failure identity is bound.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failure_artifact: Option<FailureArtifactName>,
    /// Recorded bug id, when failure identity is bound.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failure_bug_id: Option<u64>,
    /// Stored dedup key, when present.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failure_dedup_key: Option<u64>,
    /// Recorded failure tick, when failure identity is bound.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failure_tick: Option<u64>,
    // r[impl chaoscontrol.agent_investigation.receipt_diagnostic_links]
    /// Sorted unique `b3:` digests of diagnostic receipts linked to this candidate.
    pub diagnostic_receipt_digests: DiagnosticDigestList,
    /// Number of probe runs compared (`1..=3`).
    pub repeat_runs: ProbeRepeatCount,
    /// Whether compared runs drifted; `None` when only one run executed.
    pub drift: Option<bool>,
    /// Whether the expected register matched; `None` when not checked.
    pub expectation_matched: Option<bool>,
    /// Bounded verdict: `pass` or `fail`.
    pub verdict: ProbeVerdict,
}

/// Receipt with its canonical identity.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ProbeReceipt {
    /// Bound facts.
    #[serde(flatten)]
    pub body: ProbeReceiptBody,
    /// BLAKE3 identity of the canonical body encoding (64 lowercase hex).
    pub receipt_digest: Blake3Hex,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawProbeReceipt {
    schema: ProbeReceiptSchemaV1,
    candidate_revision: CandidateRevision,
    checkpoint_digest: Blake3Hex,
    branch_id: Option<String>,
    target_tick: Option<u64>,
    seek_reached: bool,
    seek_outcome: SeekOutcome,
    rounds_run: u64,
    intervention_count: u64,
    #[serde(default)]
    failure_artifact: Option<FailureArtifactName>,
    #[serde(default)]
    failure_bug_id: Option<u64>,
    #[serde(default)]
    failure_dedup_key: Option<u64>,
    #[serde(default)]
    failure_tick: Option<u64>,
    diagnostic_receipt_digests: DiagnosticDigestList,
    repeat_runs: ProbeRepeatCount,
    drift: Option<bool>,
    expectation_matched: Option<bool>,
    verdict: ProbeVerdict,
    receipt_digest: Blake3Hex,
}

impl<'de> Deserialize<'de> for ProbeReceipt {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = RawProbeReceipt::deserialize(deserializer)?;
        Ok(Self {
            body: ProbeReceiptBody {
                schema: raw.schema,
                candidate_revision: raw.candidate_revision,
                checkpoint_digest: raw.checkpoint_digest,
                branch_id: raw.branch_id,
                target_tick: raw.target_tick,
                seek_reached: raw.seek_reached,
                seek_outcome: raw.seek_outcome,
                rounds_run: raw.rounds_run,
                intervention_count: raw.intervention_count,
                failure_artifact: raw.failure_artifact,
                failure_bug_id: raw.failure_bug_id,
                failure_dedup_key: raw.failure_dedup_key,
                failure_tick: raw.failure_tick,
                diagnostic_receipt_digests: raw.diagnostic_receipt_digests,
                repeat_runs: raw.repeat_runs,
                drift: raw.drift,
                expectation_matched: raw.expectation_matched,
                verdict: raw.verdict,
            },
            receipt_digest: raw.receipt_digest,
        })
    }
}

/// Rejection for a receipt that cannot bind the supplied facts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeReceiptError {
    /// The candidate revision is empty.
    MissingRevision,
    /// The checkpoint digest is not a 64-character lower-hex BLAKE3 value.
    InvalidCheckpointDigest,
    /// The repeat count is outside 1-3.
    InvalidRepeatCount,
    /// The receipt digest does not match the body.
    DigestMismatch,
    /// The seek outcome is not a known classification.
    InvalidSeekOutcome,
    /// A linked diagnostic digest is not a `b3:` BLAKE3 value.
    InvalidDiagnosticDigest,
    /// The failure artifact name is empty.
    MissingFailureArtifact,
}

impl ProbeReceipt {
    // r[impl chaoscontrol.agent_investigation.restore_candidate_receipt]
    /// Bind the supplied facts and compute the canonical receipt digest.
    #[allow(clippy::too_many_arguments)]
    pub fn build(
        candidate_revision: &str,
        checkpoint_digest: &str,
        branch_id: Option<&str>,
        target_tick: Option<u64>,
        seek_reached: bool,
        seek_outcome: &str,
        rounds_run: u64,
        intervention_count: u64,
        diagnostic_receipt_digests: &[String],
        repeat_runs: u64,
        drift: Option<bool>,
        expectation_matched: Option<bool>,
    ) -> Result<Self, ProbeReceiptError> {
        let candidate_revision = CandidateRevision::parse(candidate_revision)?;
        let checkpoint_digest = Blake3Hex::parse(checkpoint_digest)
            .map_err(|_| ProbeReceiptError::InvalidCheckpointDigest)?;
        let repeat_runs = ProbeRepeatCount::try_new(repeat_runs)?;
        let seek_outcome =
            SeekOutcome::parse(seek_outcome).ok_or(ProbeReceiptError::InvalidSeekOutcome)?;
        let parsed_digests = diagnostic_receipt_digests
            .iter()
            .map(|digest| {
                Blake3Digest::parse(digest).map_err(|_| ProbeReceiptError::InvalidDiagnosticDigest)
            })
            .collect::<Result<Vec<_>, _>>()?;
        let linked = DiagnosticDigestList::from_unsorted(parsed_digests);
        let verdict = if drift == Some(true)
            || expectation_matched == Some(false)
            || (target_tick.is_some() && !seek_reached)
        {
            ProbeVerdict::Fail
        } else {
            ProbeVerdict::Pass
        };
        let body = ProbeReceiptBody {
            schema: ProbeReceiptSchemaV1::INSTANCE,
            candidate_revision,
            checkpoint_digest,
            branch_id: branch_id.map(str::to_string),
            target_tick,
            seek_reached,
            seek_outcome,
            rounds_run,
            intervention_count,
            diagnostic_receipt_digests: linked,
            failure_artifact: None,
            failure_bug_id: None,
            failure_dedup_key: None,
            failure_tick: None,
            repeat_runs,
            drift,
            expectation_matched,
            verdict,
        };
        let receipt_digest = body_digest(&body)?;
        Ok(Self {
            body,
            receipt_digest,
        })
    }

    // r[impl chaoscontrol.agent_investigation.receipt_failure_identity]
    /// Bind the recorded failure identity and recompute the digest.
    pub fn with_failure(
        mut self,
        artifact: &str,
        bug_id: u64,
        dedup_key: Option<u64>,
        tick: u64,
    ) -> Result<Self, ProbeReceiptError> {
        let artifact = FailureArtifactName::parse(artifact)?;
        self.body.failure_artifact = Some(artifact);
        self.body.failure_bug_id = Some(bug_id);
        self.body.failure_dedup_key = dedup_key;
        self.body.failure_tick = Some(tick);
        self.receipt_digest = body_digest(&self.body)?;
        Ok(self)
    }

    /// Verify the receipt digest against its body.
    pub fn verify(&self) -> Result<(), ProbeReceiptError> {
        if body_digest(&self.body)? == self.receipt_digest {
            Ok(())
        } else {
            Err(ProbeReceiptError::DigestMismatch)
        }
    }

    /// Canonical JSON encoding, terminated by a newline.
    pub fn to_json(&self) -> Result<String, ProbeReceiptError> {
        serde_json::to_string_pretty(self)
            .map(|mut json| {
                json.push('\n');
                json
            })
            .map_err(|_| ProbeReceiptError::DigestMismatch)
    }
}

fn body_digest(body: &ProbeReceiptBody) -> Result<Blake3Hex, ProbeReceiptError> {
    let encoded = serde_json::to_vec(body).map_err(|_| ProbeReceiptError::DigestMismatch)?;
    Ok(Blake3Hex::from_hash(blake3::hash(&encoded)))
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIGEST: &str = "0000000000000000000000000000000000000000000000000000000000000001";

    fn receipt() -> ProbeReceipt {
        ProbeReceipt::build(
            "0123456789abcdef0123456789abcdef01234567",
            DIGEST,
            None,
            Some(1181),
            true,
            "reached",
            3,
            0,
            &[],
            2,
            Some(false),
            Some(true),
        )
        .unwrap()
    }

    #[test]
    fn receipt_binds_facts_and_verifies() {
        let receipt = receipt();
        assert_eq!(receipt.body.verdict, "pass");
        assert_eq!(receipt.body.rounds_run, 3);
        assert_eq!(receipt.body.repeat_runs, 2);
        receipt.verify().unwrap();
        let bound = receipt
            .clone()
            .with_failure("bug_0.json", 7, Some(9), 1181)
            .unwrap();
        assert_eq!(bound.body.failure_bug_id, Some(7));
        assert_eq!(bound.body.failure_dedup_key, Some(9));
        assert_eq!(bound.body.failure_tick, Some(1181));
        bound.verify().unwrap();
        assert_eq!(
            receipt.clone().with_failure("", 1, None, 1),
            Err(ProbeReceiptError::MissingFailureArtifact)
        );
        let json = receipt.to_json().unwrap();
        let decoded: ProbeReceipt = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, receipt);
        decoded.verify().unwrap();
    }

    #[test]
    fn drift_or_mismatch_fails_the_verdict() {
        let drifted = ProbeReceipt::build(
            "rev",
            DIGEST,
            None,
            None,
            false,
            "round_cap",
            0,
            0,
            &[],
            2,
            Some(true),
            None,
        )
        .unwrap();
        assert_eq!(drifted.body.verdict, "fail");
        let mismatched = ProbeReceipt::build(
            "rev",
            DIGEST,
            None,
            Some(5),
            true,
            "reached",
            1,
            0,
            &[],
            1,
            None,
            Some(false),
        )
        .unwrap();
        assert_eq!(mismatched.body.verdict, "fail");
    }

    #[test]
    fn unreached_target_fails_the_verdict() {
        let receipt = ProbeReceipt::build(
            "rev",
            DIGEST,
            None,
            Some(1181),
            false,
            "round_cap",
            0,
            0,
            &[],
            1,
            None,
            None,
        )
        .unwrap();
        assert_eq!(receipt.body.verdict, "fail");
        let absent = ProbeReceipt::build(
            "rev",
            DIGEST,
            None,
            None,
            false,
            "no_target",
            0,
            0,
            &[],
            1,
            None,
            None,
        )
        .unwrap();
        assert_eq!(absent.body.verdict, "pass");
    }

    #[test]
    fn diagnostic_links_are_sorted_and_validated() {
        let first = format!("b3:{}", "a".repeat(64));
        let second = format!("b3:{}", "b".repeat(64));
        let receipt = ProbeReceipt::build(
            "rev",
            DIGEST,
            None,
            None,
            false,
            "no_target",
            0,
            0,
            &[second.clone(), first.clone(), second.clone()],
            1,
            None,
            None,
        )
        .unwrap();
        assert_eq!(
            receipt.body.diagnostic_receipt_digests.as_str_vec(),
            vec![first.as_str(), second.as_str()]
        );
        assert_eq!(
            ProbeReceipt::build(
                "rev",
                DIGEST,
                None,
                None,
                false,
                "no_target",
                0,
                0,
                &["sha256:dead".to_string()],
                1,
                None,
                None
            ),
            Err(ProbeReceiptError::InvalidDiagnosticDigest)
        );
    }

    #[test]
    fn invalid_facts_are_rejected() {
        assert_eq!(
            ProbeReceipt::build(
                "",
                DIGEST,
                None,
                None,
                true,
                "reached",
                1,
                0,
                &[],
                1,
                None,
                None
            ),
            Err(ProbeReceiptError::MissingRevision)
        );
        assert_eq!(
            ProbeReceipt::build(
                "rev",
                "abcd",
                None,
                None,
                true,
                "reached",
                1,
                0,
                &[],
                1,
                None,
                None,
            ),
            Err(ProbeReceiptError::InvalidCheckpointDigest)
        );
        assert_eq!(
            ProbeReceipt::build(
                "rev",
                DIGEST,
                None,
                None,
                true,
                "reached",
                1,
                0,
                &[],
                4,
                None,
                None,
            ),
            Err(ProbeReceiptError::InvalidRepeatCount)
        );
    }

    #[test]
    fn tampered_digest_is_rejected() {
        let mut receipt = receipt();
        receipt.receipt_digest = Blake3Hex::parse(&"0".repeat(64)).unwrap();
        assert_eq!(receipt.verify(), Err(ProbeReceiptError::DigestMismatch));
    }

    #[test]
    fn probe_receipt_deserialize_rejects_forged_schema_digests_enums_bounds_and_unknown_fields() {
        let receipt = receipt()
            .with_failure("bug_0.json", 7, Some(9), 1181)
            .expect("bind failure");
        let base: serde_json::Value =
            serde_json::from_str(&receipt.to_json().expect("serialize")).expect("json value");

        assert_eq!(base["schema"], "chaoscontrol.restore-probe-receipt.v1");
        assert_eq!(base["seek_outcome"], "reached");
        assert_eq!(base["verdict"], "pass");
        assert_eq!(base["repeat_runs"], 2);
        assert_eq!(base["failure_artifact"], "bug_0.json");

        let round_trip: ProbeReceipt =
            serde_json::from_value(base.clone()).expect("canonical receipt must deserialize");
        assert_eq!(round_trip, receipt);
        round_trip.verify().expect("round-tripped receipt verifies");

        let d1 = format!("b3:{}", "a".repeat(64));
        let d2 = format!("b3:{}", "b".repeat(64));
        for (field, bad_value) in [
            ("schema", serde_json::json!("")),
            ("schema", serde_json::json!("chaoscontrol.restore-probe-receipt.v2")),
            ("schema", serde_json::json!("chaoscontrol.initrd-pack.v1")),
            ("candidate_revision", serde_json::json!("")),
            ("candidate_revision", serde_json::json!("   ")),
            ("candidate_revision", serde_json::json!("rev\0bad")),
            ("checkpoint_digest", serde_json::json!("abcd")),
            ("checkpoint_digest", serde_json::json!(format!("b3:{DIGEST}"))),
            ("checkpoint_digest", serde_json::json!("A".repeat(64))),
            ("seek_outcome", serde_json::json!("bogus")),
            ("seek_outcome", serde_json::json!("")),
            ("failure_artifact", serde_json::json!("")),
            ("failure_artifact", serde_json::json!("   ")),
            ("failure_artifact", serde_json::json!("bug\0.json")),
            ("diagnostic_receipt_digests", serde_json::json!(["sha256:dead"])),
            ("diagnostic_receipt_digests", serde_json::json!([DIGEST])),
            ("diagnostic_receipt_digests", serde_json::json!([d2.clone(), d1.clone()])),
            ("diagnostic_receipt_digests", serde_json::json!([d1.clone(), d1.clone()])),
            ("repeat_runs", serde_json::json!(0)),
            ("repeat_runs", serde_json::json!(4)),
            ("verdict", serde_json::json!("maybe")),
            ("verdict", serde_json::json!("PASS")),
            ("receipt_digest", serde_json::json!("not-hex")),
            ("receipt_digest", serde_json::json!(format!("b3:{DIGEST}"))),
        ] {
            let mut mutated = base.clone();
            mutated[field] = bad_value;
            assert!(
                serde_json::from_value::<ProbeReceipt>(mutated.clone()).is_err(),
                "mutated field {field} must fail Deserialize: {mutated}"
            );
        }

        let mut with_unknown = base.clone();
        with_unknown["forged_extra"] = serde_json::json!("bypass");
        assert!(
            serde_json::from_value::<ProbeReceipt>(with_unknown).is_err(),
            "unknown top-level field must fail Deserialize"
        );
    }
}
