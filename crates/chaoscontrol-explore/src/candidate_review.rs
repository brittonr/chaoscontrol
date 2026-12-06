//! Reviewer receipt over a failure, its replay, branch, and candidate runs.
//!
//! Binds the original recorded failure, the replay verdict, the disposable
//! branch identity, and positive/negative candidate-validation receipts under
//! one BLAKE3 identity. It summarizes observed bounded facts; it does not prove
//! a fix, replay fidelity, or release eligibility.

use crate::candidate_validation::{CandidateValidationReceipt, OriginalFailure};
pub use crate::replay_verdict::{ReplayClass, SnapshotValidationStatus};
use crate::validated_config::{
    Blake3Digest, Blake3PrefixedDigest, GuestExtraCmdline, NonEmptyNonClaims,
};
pub use crate::validated_config::{CandidateReviewSchemaV1, CANDIDATE_REVIEW_SCHEMA_V1};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;
use std::str::FromStr;

/// Reviewer receipt schema identifier.
pub const CANDIDATE_REVIEW_SCHEMA: &str = CANDIDATE_REVIEW_SCHEMA_V1;

/// Explicit non-claims retained on every candidate review receipt.
pub const CANDIDATE_REVIEW_NON_CLAIMS: [&str; 4] = [
    "A candidate receipt reports one bounded fresh run, not a fix.",
    "Replay facts describe the recorded artifact cohort only.",
    "The reviewer verdict is not release eligibility or correctness proof.",
    "Candidate artifacts and campaign profiles are not interchangeable across cohorts.",
];

/// Closed set of candidate roles in a [`CandidateReviewReceipt`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CandidateRole {
    /// Positive candidate expected to reproduce findings (`"positive"`).
    Positive,
    /// Negative candidate expected to run cleanly (`"negative"`).
    Negative,
}

impl CandidateRole {
    /// Borrow the canonical wire identifier.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Positive => "positive",
            Self::Negative => "negative",
        }
    }

    /// Parse a canonical candidate role string.
    pub fn parse(raw: &str) -> Result<Self, ReviewError> {
        match raw {
            "positive" => Ok(Self::Positive),
            "negative" => Ok(Self::Negative),
            _ => Err(ReviewError::Input(format!(
                "invalid candidate role {raw:?} (expected 'positive' or 'negative')"
            ))),
        }
    }
}

impl AsRef<str> for CandidateRole {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Display for CandidateRole {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl FromStr for CandidateRole {
    type Err = ReviewError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        Self::parse(raw)
    }
}

impl TryFrom<&str> for CandidateRole {
    type Error = ReviewError;

    fn try_from(raw: &str) -> Result<Self, Self::Error> {
        Self::parse(raw)
    }
}

impl PartialEq<&str> for CandidateRole {
    fn eq(&self, other: &&str) -> bool {
        self.as_str() == *other
    }
}

/// Validated non-empty sorted list of `b3:<64 lowercase hex>` candidate artifact digests.
///
/// Direct tuple construction and field access are forbidden because the inner
/// `Vec<Blake3Digest>` is private:
///
/// ```compile_fail
/// use chaoscontrol_explore::candidate_review::CandidateDigestList;
///
/// let _ = CandidateDigestList(Vec::new());
/// ```
///
/// ```compile_fail
/// use chaoscontrol_explore::candidate_review::CandidateDigestList;
/// use chaoscontrol_explore::validated_config::Blake3Digest;
///
/// let list = CandidateDigestList::try_new(vec![
///     Blake3Digest::from_hash(blake3::hash(b"k")),
/// ]).unwrap();
/// let _ = &list.0;
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CandidateDigestList(Vec<Blake3Digest>);

impl CandidateDigestList {
    /// Validate that `digests` is non-empty and sorted in non-decreasing order.
    pub fn try_new(digests: Vec<Blake3Digest>) -> Result<Self, ReviewError> {
        if digests.is_empty() {
            return Err(ReviewError::Input(
                "candidate_digests must not be empty".to_string(),
            ));
        }
        for pair in digests.windows(2) {
            if pair[0] > pair[1] {
                return Err(ReviewError::Input(
                    "candidate_digests must be sorted".to_string(),
                ));
            }
        }
        Ok(Self(digests))
    }

    /// Canonicalize (sort) a non-empty list of validated [`Blake3Digest`] items.
    pub fn from_unsorted(mut digests: Vec<Blake3Digest>) -> Result<Self, ReviewError> {
        if digests.is_empty() {
            return Err(ReviewError::Input(
                "candidate_digests must not be empty".to_string(),
            ));
        }
        digests.sort();
        Ok(Self(digests))
    }

    /// Borrow the validated digests slice.
    #[must_use]
    pub fn as_slice(&self) -> &[Blake3Digest] {
        &self.0
    }

    /// Number of candidate digests (always `>= 1`).
    #[must_use]
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Always returns `false` because [`CandidateDigestList`] is non-empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Iterate over the validated candidate digests.
    pub fn iter(&self) -> std::slice::Iter<'_, Blake3Digest> {
        self.0.iter()
    }

    /// Consume and return the validated inner vector.
    #[must_use]
    pub fn into_inner(self) -> Vec<Blake3Digest> {
        self.0
    }
}

impl AsRef<[Blake3Digest]> for CandidateDigestList {
    fn as_ref(&self) -> &[Blake3Digest] {
        self.as_slice()
    }
}

impl Serialize for CandidateDigestList {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for CandidateDigestList {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = Vec::<Blake3Digest>::deserialize(deserializer)?;
        Self::try_new(raw).map_err(serde::de::Error::custom)
    }
}

/// Replay facts extracted from a verdict document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReplayFacts {
    /// BLAKE3 identity of the verdict document bytes (`blake3:<64 lowercase hex>`).
    pub verdict_digest: Blake3PrefixedDigest,
    /// Recorded replay class.
    pub replay_class: ReplayClass,
    /// Whether the failure reproduced.
    pub reproduced: bool,
    /// Recorded snapshot status.
    pub snapshot_status: SnapshotValidationStatus,
}

/// One candidate campaign summarized for review.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CandidateRow {
    /// Positive or negative role.
    pub role: CandidateRole,
    /// BLAKE3 identity of the candidate-validation receipt bytes (`blake3:<64 lowercase hex>`).
    pub receipt_digest: Blake3PrefixedDigest,
    /// Candidate artifact identities from the receipt (`b3:<64 lowercase hex>`).
    pub candidate_digests: CandidateDigestList,
    /// Recorded extra cmdline.
    pub extra_cmdline: GuestExtraCmdline,
    /// Whether the fresh run completed with a checkpoint.
    pub completed: bool,
    /// Bugs found in the fresh checkpoint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bugs_found: Option<usize>,
    /// Fresh checkpoint identity (`b3:<64 lowercase hex>`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkpoint_digest: Option<Blake3Digest>,
}

/// Reviewer verdict.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ReviewVerdict {
    /// Replay reproduced, positive found findings, negative found none.
    Ready,
    /// Required evidence is missing or incomplete.
    Incomplete,
    /// Evidence contradicts the expected candidate roles.
    Fail,
}

/// Reviewer receipt with its canonical identity.
///
/// Raw schema strings, unvalidated digests, raw branch IDs, and empty
/// `non_claims` vectors are rejected at compile time:
///
/// ```compile_fail
/// use chaoscontrol_explore::candidate_review::{
///     CandidateReviewReceipt, CandidateRow, ReplayFacts, ReviewVerdict,
/// };
/// use chaoscontrol_explore::candidate_validation::OriginalFailure;
///
/// fn bad(
///     original: OriginalFailure,
///     replay: ReplayFacts,
///     positive: CandidateRow,
///     negative: CandidateRow,
/// ) {
///     let _ = CandidateReviewReceipt {
///         schema: "forged".to_string(),
///         original,
///         branch_id: "bad".to_string(),
///         replay,
///         positive,
///         negative,
///         verdict: ReviewVerdict::Ready,
///         review_digest: String::new(),
///         non_claims: Vec::new(),
///     };
/// }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CandidateReviewReceipt {
    /// Schema identifier (`"chaoscontrol.candidate_review.v1"`).
    pub schema: CandidateReviewSchemaV1,
    /// Original recorded failure.
    pub original: OriginalFailure,
    /// Disposable branch identity from the probe (`b3:<64 lowercase hex>`).
    pub branch_id: Blake3Digest,
    /// Replay verdict facts.
    pub replay: ReplayFacts,
    /// Positive candidate row.
    pub positive: CandidateRow,
    /// Negative candidate row.
    pub negative: CandidateRow,
    /// Reviewer verdict.
    pub verdict: ReviewVerdict,
    /// BLAKE3 identity of the canonical body (excluding this field; `blake3:<64 lowercase hex>`).
    pub review_digest: Blake3PrefixedDigest,
    /// Explicit boundaries.
    pub non_claims: NonEmptyNonClaims,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawCandidateReviewReceipt {
    schema: CandidateReviewSchemaV1,
    original: OriginalFailure,
    branch_id: Blake3Digest,
    replay: ReplayFacts,
    positive: CandidateRow,
    negative: CandidateRow,
    verdict: ReviewVerdict,
    review_digest: Blake3PrefixedDigest,
    non_claims: NonEmptyNonClaims,
}

impl<'de> Deserialize<'de> for CandidateReviewReceipt {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = RawCandidateReviewReceipt::deserialize(deserializer)?;
        validate_roles(&raw.positive, &raw.negative).map_err(serde::de::Error::custom)?;
        let expected_verdict = verdict(&raw.positive, &raw.negative, &raw.replay);
        if raw.verdict != expected_verdict {
            return Err(serde::de::Error::custom(format!(
                "review verdict {:?} conflicts with bound facts (expected {:?})",
                raw.verdict, expected_verdict
            )));
        }
        Ok(Self {
            schema: raw.schema,
            original: raw.original,
            branch_id: raw.branch_id,
            replay: raw.replay,
            positive: raw.positive,
            negative: raw.negative,
            verdict: raw.verdict,
            review_digest: raw.review_digest,
            non_claims: raw.non_claims,
        })
    }
}

/// Reviewer receipt failure.
#[derive(Debug)]
pub enum ReviewError {
    /// An input document is malformed or has the wrong schema.
    Input(String),
    /// The receipt could not be encoded.
    Encode(String),
}

impl fmt::Display for ReviewError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Input(message) => write!(formatter, "candidate review input: {message}"),
            Self::Encode(message) => write!(formatter, "candidate review encode: {message}"),
        }
    }
}

impl std::error::Error for ReviewError {}

fn digest(bytes: &[u8]) -> Blake3PrefixedDigest {
    Blake3PrefixedDigest::from_hash(blake3::hash(bytes))
}

fn validate_roles(positive: &CandidateRow, negative: &CandidateRow) -> Result<(), ReviewError> {
    if positive.role != CandidateRole::Positive {
        return Err(ReviewError::Input(format!(
            "positive row must have role 'positive', got '{}'",
            positive.role
        )));
    }
    if negative.role != CandidateRole::Negative {
        return Err(ReviewError::Input(format!(
            "negative row must have role 'negative', got '{}'",
            negative.role
        )));
    }
    Ok(())
}

/// Parse one candidate-validation receipt into a review row.
pub fn candidate_row(role: CandidateRole, bytes: &[u8]) -> Result<CandidateRow, ReviewError> {
    let receipt: CandidateValidationReceipt = serde_json::from_slice(bytes)
        .map_err(|error| ReviewError::Input(format!("candidate receipt JSON: {error}")))?;
    receipt
        .verify()
        .map_err(|error| ReviewError::Input(format!("candidate receipt invalid: {error:?}")))?;
    let candidate_digests = CandidateDigestList::from_unsorted(
        receipt
            .body
            .candidate
            .iter()
            .map(|artifact| artifact.digest.clone())
            .collect(),
    )?;
    Ok(CandidateRow {
        role,
        receipt_digest: digest(bytes),
        candidate_digests,
        extra_cmdline: receipt.body.profile.extra_cmdline.clone(),
        completed: receipt.body.outcome.completed,
        bugs_found: receipt.body.outcome.bugs_found,
        checkpoint_digest: receipt.body.outcome.checkpoint_digest.clone(),
    })
}

/// Parse a replay verdict document into review facts.
pub fn replay_facts(bytes: &[u8]) -> Result<ReplayFacts, ReviewError> {
    let value: serde_json::Value = serde_json::from_slice(bytes)
        .map_err(|error| ReviewError::Input(format!("replay verdict JSON: {error}")))?;
    let replay_class_value = value
        .get("replay_class")
        .ok_or_else(|| ReviewError::Input("replay verdict lacks replay_class".to_string()))?;
    let replay_class: ReplayClass = serde_json::from_value(replay_class_value.clone())
        .map_err(|error| ReviewError::Input(format!("replay verdict replay_class: {error}")))?;
    let reproduced = value
        .get("reproduced")
        .and_then(serde_json::Value::as_bool)
        .ok_or_else(|| ReviewError::Input("replay verdict lacks reproduced".to_string()))?;
    let snapshot_status_value = value
        .get("snapshot")
        .and_then(|snapshot| snapshot.get("status"))
        .ok_or_else(|| ReviewError::Input("replay verdict lacks snapshot.status".to_string()))?;
    let snapshot_status: SnapshotValidationStatus =
        serde_json::from_value(snapshot_status_value.clone()).map_err(|error| {
            ReviewError::Input(format!("replay verdict snapshot.status: {error}"))
        })?;
    Ok(ReplayFacts {
        verdict_digest: digest(bytes),
        replay_class,
        reproduced,
        snapshot_status,
    })
}

/// Read and validate the `b3:<64 lowercase hex>` branch identity from a probe document.
pub fn branch_identity(bytes: &[u8]) -> Result<Blake3Digest, ReviewError> {
    let value: serde_json::Value = serde_json::from_slice(bytes)
        .map_err(|error| ReviewError::Input(format!("probe JSON: {error}")))?;
    let raw = value
        .get("branch_id")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| ReviewError::Input("probe lacks branch_id".to_string()))?;
    Blake3Digest::parse(raw)
        .map_err(|error| ReviewError::Input(format!("probe invalid branch_id: {error}")))
}

fn verdict(
    positive: &CandidateRow,
    negative: &CandidateRow,
    replay: &ReplayFacts,
) -> ReviewVerdict {
    if negative.completed && negative.bugs_found.unwrap_or_default() > 0 {
        return ReviewVerdict::Fail;
    }
    if positive.completed && positive.bugs_found == Some(0) {
        return ReviewVerdict::Fail;
    }
    if replay.reproduced
        && replay.replay_class == ReplayClass::SnapshotBackedReproduced
        && replay.snapshot_status == SnapshotValidationStatus::Valid
        && positive.completed
        && positive.bugs_found.unwrap_or_default() > 0
        && negative.completed
        && negative.bugs_found == Some(0)
    {
        ReviewVerdict::Ready
    } else {
        ReviewVerdict::Incomplete
    }
}

#[derive(Serialize)]
struct ReviewDigestBody<'a> {
    schema: CandidateReviewSchemaV1,
    original: &'a OriginalFailure,
    branch_id: &'a Blake3Digest,
    replay: &'a ReplayFacts,
    positive: &'a CandidateRow,
    negative: &'a CandidateRow,
    verdict: ReviewVerdict,
    review_digest: &'static str,
    non_claims: &'a NonEmptyNonClaims,
}

fn body_digest_for(body: &ReviewDigestBody<'_>) -> Result<Blake3PrefixedDigest, ReviewError> {
    let bytes =
        serde_json::to_vec(body).map_err(|error| ReviewError::Encode(format!("{error}")))?;
    Ok(digest(&bytes))
}

fn body_digest(receipt: &CandidateReviewReceipt) -> Result<Blake3PrefixedDigest, ReviewError> {
    body_digest_for(&ReviewDigestBody {
        schema: receipt.schema,
        original: &receipt.original,
        branch_id: &receipt.branch_id,
        replay: &receipt.replay,
        positive: &receipt.positive,
        negative: &receipt.negative,
        verdict: receipt.verdict,
        review_digest: "",
        non_claims: &receipt.non_claims,
    })
}

impl CandidateReviewReceipt {
    /// Verify candidate roles, verdict consistency, and canonical `review_digest`.
    pub fn verify(&self) -> Result<(), ReviewError> {
        validate_roles(&self.positive, &self.negative)?;
        let expected_verdict = verdict(&self.positive, &self.negative, &self.replay);
        if self.verdict != expected_verdict {
            return Err(ReviewError::Input(format!(
                "review verdict {:?} conflicts with bound facts (expected {:?})",
                self.verdict, expected_verdict
            )));
        }
        let expected_digest = body_digest(self)?;
        if self.review_digest != expected_digest {
            return Err(ReviewError::Input(
                "review_digest does not match canonical body".to_string(),
            ));
        }
        Ok(())
    }
}

/// Build one reviewer receipt.
pub fn build(
    original: OriginalFailure,
    branch_id: Blake3Digest,
    replay: ReplayFacts,
    positive: CandidateRow,
    negative: CandidateRow,
) -> Result<CandidateReviewReceipt, ReviewError> {
    validate_roles(&positive, &negative)?;
    let verdict = verdict(&positive, &negative, &replay);
    let non_claims = NonEmptyNonClaims::from_static(&CANDIDATE_REVIEW_NON_CLAIMS)
        .map_err(|error| ReviewError::Encode(error.to_string()))?;
    let schema = CandidateReviewSchemaV1::INSTANCE;
    let review_digest = body_digest_for(&ReviewDigestBody {
        schema,
        original: &original,
        branch_id: &branch_id,
        replay: &replay,
        positive: &positive,
        negative: &negative,
        verdict,
        review_digest: "",
        non_claims: &non_claims,
    })?;
    Ok(CandidateReviewReceipt {
        schema,
        original,
        branch_id,
        replay,
        positive,
        negative,
        verdict,
        review_digest,
        non_claims,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::candidate_validation::ArtifactName;

    fn b3(byte: u8) -> Blake3Digest {
        Blake3Digest::parse(&format!("b3:{}", format!("{byte:02x}").repeat(32)))
            .expect("valid b3 digest")
    }

    fn blake3_prefixed(byte: u8) -> Blake3PrefixedDigest {
        Blake3PrefixedDigest::parse(&format!("blake3:{}", format!("{byte:02x}").repeat(32)))
            .expect("valid blake3: digest")
    }

    fn original() -> OriginalFailure {
        OriginalFailure {
            checkpoint_digest: b3(0x0a),
            artifact: ArtifactName::parse("bug_0.json").expect("valid artifact"),
            bug_id: 0,
            dedup_key: Some(1),
            tick: 10,
        }
    }

    fn row(role: CandidateRole, completed: bool, bugs: Option<usize>) -> CandidateRow {
        let receipt_byte = match role {
            CandidateRole::Positive => 0x11,
            CandidateRole::Negative => 0x22,
        };
        CandidateRow {
            role,
            receipt_digest: blake3_prefixed(receipt_byte),
            candidate_digests: CandidateDigestList::try_new(vec![b3(0x0c)])
                .expect("non-empty candidate digests"),
            extra_cmdline: GuestExtraCmdline::empty(),
            completed,
            bugs_found: bugs,
            checkpoint_digest: Some(b3(0x0d)),
        }
    }

    fn replay(
        reproduced: bool,
        class: ReplayClass,
        status: SnapshotValidationStatus,
    ) -> ReplayFacts {
        ReplayFacts {
            verdict_digest: blake3_prefixed(0x33),
            replay_class: class,
            reproduced,
            snapshot_status: status,
        }
    }

    #[test]
    fn ready_requires_replay_positive_findings_and_a_clean_negative() {
        let receipt = build(
            original(),
            b3(0x0b),
            replay(
                true,
                ReplayClass::SnapshotBackedReproduced,
                SnapshotValidationStatus::Valid,
            ),
            row(CandidateRole::Positive, true, Some(2)),
            row(CandidateRole::Negative, true, Some(0)),
        )
        .unwrap();
        assert_eq!(receipt.verdict, ReviewVerdict::Ready);
        assert!(receipt.review_digest.as_str().starts_with("blake3:"));
        receipt.verify().unwrap();

        let json = serde_json::to_string_pretty(&receipt).unwrap();
        let decoded: CandidateReviewReceipt = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, receipt);
        decoded.verify().unwrap();
    }

    #[test]
    fn contradictory_candidates_fail() {
        for (positive, negative, replay) in [
            (
                row(CandidateRole::Positive, true, Some(2)),
                row(CandidateRole::Negative, true, Some(1)),
                replay(
                    true,
                    ReplayClass::SnapshotBackedReproduced,
                    SnapshotValidationStatus::Valid,
                ),
            ),
            (
                row(CandidateRole::Positive, true, Some(0)),
                row(CandidateRole::Negative, true, Some(0)),
                replay(
                    true,
                    ReplayClass::SnapshotBackedReproduced,
                    SnapshotValidationStatus::Valid,
                ),
            ),
        ] {
            let receipt = build(original(), b3(0x0b), replay, positive, negative).unwrap();
            assert_eq!(receipt.verdict, ReviewVerdict::Fail);
            receipt.verify().unwrap();
        }
    }

    #[test]
    fn missing_replay_or_runs_is_incomplete() {
        for replay in [
            replay(
                false,
                ReplayClass::SnapshotBackedReproduced,
                SnapshotValidationStatus::Valid,
            ),
            replay(
                true,
                ReplayClass::ScheduleOnlyReplayGap,
                SnapshotValidationStatus::Valid,
            ),
            replay(
                true,
                ReplayClass::SnapshotBackedReproduced,
                SnapshotValidationStatus::MissingArtifact,
            ),
        ] {
            let receipt = build(
                original(),
                b3(0x0b),
                replay,
                row(CandidateRole::Positive, true, Some(1)),
                row(CandidateRole::Negative, true, Some(0)),
            )
            .unwrap();
            assert_eq!(receipt.verdict, ReviewVerdict::Incomplete);
            receipt.verify().unwrap();
        }
        let receipt = build(
            original(),
            b3(0x0b),
            replay(
                true,
                ReplayClass::SnapshotBackedReproduced,
                SnapshotValidationStatus::Valid,
            ),
            row(CandidateRole::Positive, false, None),
            row(CandidateRole::Negative, false, None),
        )
        .unwrap();
        assert_eq!(receipt.verdict, ReviewVerdict::Incomplete);
        receipt.verify().unwrap();
    }

    #[test]
    fn review_digest_changes_with_any_bound_fact() {
        let mut receipt = build(
            original(),
            b3(0x0b),
            replay(
                true,
                ReplayClass::SnapshotBackedReproduced,
                SnapshotValidationStatus::Valid,
            ),
            row(CandidateRole::Positive, true, Some(1)),
            row(CandidateRole::Negative, true, Some(0)),
        )
        .unwrap();
        let first = receipt.review_digest.clone();
        receipt.positive.bugs_found = Some(3);
        assert_ne!(first, body_digest(&receipt).unwrap());
        assert!(receipt.verify().is_err());
    }

    #[test]
    fn swapped_roles_and_forged_json_are_rejected() {
        assert!(build(
            original(),
            b3(0x0b),
            replay(
                true,
                ReplayClass::SnapshotBackedReproduced,
                SnapshotValidationStatus::Valid,
            ),
            row(CandidateRole::Negative, true, Some(1)),
            row(CandidateRole::Negative, true, Some(0)),
        )
        .is_err());

        let probe_ok = serde_json::json!({ "branch_id": b3(0xaa).as_str() });
        assert_eq!(
            branch_identity(&serde_json::to_vec(&probe_ok).unwrap()).unwrap(),
            b3(0xaa)
        );
        let probe_bad = serde_json::json!({ "branch_id": "not-a-digest" });
        assert!(branch_identity(&serde_json::to_vec(&probe_bad).unwrap()).is_err());

        let replay_ok = serde_json::json!({
            "replay_class": "snapshot_backed_reproduced",
            "reproduced": true,
            "snapshot": { "status": "valid" },
        });
        let parsed_replay = replay_facts(&serde_json::to_vec(&replay_ok).unwrap()).unwrap();
        assert_eq!(
            parsed_replay.replay_class,
            ReplayClass::SnapshotBackedReproduced
        );
        assert_eq!(
            parsed_replay.snapshot_status,
            SnapshotValidationStatus::Valid
        );
        let replay_bad_class = serde_json::json!({
            "replay_class": "invented_class",
            "reproduced": true,
            "snapshot": { "status": "valid" },
        });
        assert!(replay_facts(&serde_json::to_vec(&replay_bad_class).unwrap()).is_err());
        let replay_bad_status = serde_json::json!({
            "replay_class": "snapshot_backed_reproduced",
            "reproduced": true,
            "snapshot": { "status": "invented_status" },
        });
        assert!(replay_facts(&serde_json::to_vec(&replay_bad_status).unwrap()).is_err());

        let receipt = build(
            original(),
            b3(0x0b),
            replay(
                true,
                ReplayClass::SnapshotBackedReproduced,
                SnapshotValidationStatus::Valid,
            ),
            row(CandidateRole::Positive, true, Some(2)),
            row(CandidateRole::Negative, true, Some(0)),
        )
        .unwrap();
        let valid_value = serde_json::to_value(&receipt).unwrap();

        let forged_cases: Vec<(&str, serde_json::Value)> = vec![
            ("wrong_schema", {
                let mut v = valid_value.clone();
                v["schema"] = serde_json::json!("chaoscontrol.candidate_review.v2");
                v
            }),
            ("unknown_top_level_field", {
                let mut v = valid_value.clone();
                v["injected"] = serde_json::json!(true);
                v
            }),
            ("bad_branch_id", {
                let mut v = valid_value.clone();
                v["branch_id"] = serde_json::json!("b3:short");
                v
            }),
            ("bad_replay_verdict_digest", {
                let mut v = valid_value.clone();
                v["replay"]["verdict_digest"] = serde_json::json!(b3(0x01).as_str());
                v
            }),
            ("unknown_replay_class", {
                let mut v = valid_value.clone();
                v["replay"]["replay_class"] = serde_json::json!("bounded_smoke");
                v
            }),
            ("unknown_snapshot_status", {
                let mut v = valid_value.clone();
                v["replay"]["snapshot_status"] = serde_json::json!("unknown");
                v
            }),
            ("unknown_candidate_role", {
                let mut v = valid_value.clone();
                v["positive"]["role"] = serde_json::json!("control");
                v
            }),
            ("swapped_positive_role", {
                let mut v = valid_value.clone();
                v["positive"]["role"] = serde_json::json!("negative");
                v
            }),
            ("empty_candidate_digests", {
                let mut v = valid_value.clone();
                v["positive"]["candidate_digests"] = serde_json::json!([]);
                v
            }),
            ("unsorted_candidate_digests", {
                let mut v = valid_value.clone();
                v["positive"]["candidate_digests"] =
                    serde_json::json!([b3(0x0f).as_str(), b3(0x01).as_str()]);
                v
            }),
            ("bad_extra_cmdline", {
                let mut v = valid_value.clone();
                v["negative"]["extra_cmdline"] = serde_json::json!("bad\ncmd");
                v
            }),
            ("forged_verdict", {
                let mut v = valid_value.clone();
                v["verdict"] = serde_json::json!("fail");
                v
            }),
            ("bad_review_digest", {
                let mut v = valid_value.clone();
                v["review_digest"] = serde_json::json!("blake3:short");
                v
            }),
            ("empty_non_claims", {
                let mut v = valid_value.clone();
                v["non_claims"] = serde_json::json!([]);
                v
            }),
            ("blank_non_claim", {
                let mut v = valid_value;
                v["non_claims"] = serde_json::json!(["   "]);
                v
            }),
        ];

        for (label, forged) in forged_cases {
            assert!(
                serde_json::from_value::<CandidateReviewReceipt>(forged).is_err(),
                "forged candidate review receipt ({label}) must fail Deserialize"
            );
        }
    }
}
