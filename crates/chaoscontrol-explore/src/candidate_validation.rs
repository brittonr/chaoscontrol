// r[impl chaoscontrol.agent_investigation.candidate_validation_campaign]
//! Receipt for a fresh bounded validation run of candidate guest artifacts.
//!
//! The receipt binds the original failure, candidate artifact identities, the bounded
//! run profile, and the observed outcome. It does not prove a fix or replay fidelity.

use crate::validated_config::{
    Blake3Digest, GuestExtraCmdline, NonEmptyNonClaims, PositiveU64,
};
pub use crate::validated_config::{CandidateValidationSchemaV1, CANDIDATE_VALIDATION_SCHEMA_V1};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;
use std::str::FromStr;

/// Receipt schema identifier.
pub const CANDIDATE_VALIDATION_SCHEMA: &str = CANDIDATE_VALIDATION_SCHEMA_V1;

/// Minimum allowed rounds in a [`ValidationProfile`].
pub const MIN_VALIDATION_ROUNDS: u64 = 1;
/// Maximum allowed rounds in a [`ValidationProfile`].
pub const MAX_VALIDATION_ROUNDS: u64 = 1000;
/// Minimum allowed vCPUs in a [`ValidationProfile`].
pub const MIN_VALIDATION_VCPUS: usize = 1;
/// Maximum allowed vCPUs in a [`ValidationProfile`].
pub const MAX_VALIDATION_VCPUS: usize = 8;

/// Explicit non-claims retained on every candidate validation receipt.
pub const CANDIDATE_VALIDATION_NON_CLAIMS: [&str; 3] = [
    "A fresh run does not prove the candidate fixes the original failure.",
    "Artifact identity does not prove a build or boot.",
    "The observed bug count is bounded to this profile and seed.",
];

/// Validated non-empty, edge-whitespace-free, control-character-free bug artifact name.
///
/// Direct tuple construction and field access are forbidden because the inner
/// `String` is private:
///
/// ```compile_fail
/// use chaoscontrol_explore::candidate_validation::ArtifactName;
///
/// let _ = ArtifactName(String::new());
/// ```
///
/// ```compile_fail
/// use chaoscontrol_explore::candidate_validation::ArtifactName;
///
/// let name = ArtifactName::parse("bug_0.json").unwrap();
/// let _ = &name.0;
/// ```
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ArtifactName(String);

impl ArtifactName {
    /// Validate and construct an [`ArtifactName`] from a string slice.
    pub fn parse(raw: &str) -> Result<Self, CandidateValidationError> {
        Self::validate_str(raw)?;
        Ok(Self(raw.to_string()))
    }

    /// Validate and construct an [`ArtifactName`] from an owned string.
    pub fn try_new(raw: impl Into<String>) -> Result<Self, CandidateValidationError> {
        let value = raw.into();
        Self::validate_str(&value)?;
        Ok(Self(value))
    }

    fn validate_str(raw: &str) -> Result<(), CandidateValidationError> {
        if raw.chars().any(char::is_control) {
            return Err(CandidateValidationError::EmptyOriginalArtifact);
        }
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.len() != raw.len() {
            return Err(CandidateValidationError::EmptyOriginalArtifact);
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

impl AsRef<str> for ArtifactName {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Display for ArtifactName {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl FromStr for ArtifactName {
    type Err = CandidateValidationError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        Self::parse(raw)
    }
}

impl TryFrom<&str> for ArtifactName {
    type Error = CandidateValidationError;

    fn try_from(raw: &str) -> Result<Self, Self::Error> {
        Self::parse(raw)
    }
}

impl TryFrom<String> for ArtifactName {
    type Error = CandidateValidationError;

    fn try_from(raw: String) -> Result<Self, Self::Error> {
        Self::try_new(raw)
    }
}

impl PartialEq<&str> for ArtifactName {
    fn eq(&self, other: &&str) -> bool {
        self.0 == *other
    }
}

impl Serialize for ArtifactName {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for ArtifactName {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::try_new(raw).map_err(|_| {
            serde::de::Error::custom(
                "artifact must be non-empty, trimmed, and free of control characters",
            )
        })
    }
}

/// Closed set of candidate guest artifact kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CandidateArtifactKind {
    /// Guest Linux kernel image (`"kernel"`).
    Kernel,
    /// Guest initramfs archive (`"initrd"`).
    Initrd,
    /// Guest virtio-blk disk image (`"disk_image"`).
    DiskImage,
}

impl CandidateArtifactKind {
    /// Borrow the canonical wire identifier.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Kernel => "kernel",
            Self::Initrd => "initrd",
            Self::DiskImage => "disk_image",
        }
    }

    /// Parse a canonical wire identifier.
    pub fn parse(raw: &str) -> Result<Self, CandidateValidationError> {
        match raw {
            "kernel" => Ok(Self::Kernel),
            "initrd" => Ok(Self::Initrd),
            "disk_image" => Ok(Self::DiskImage),
            _ => Err(CandidateValidationError::InvalidArtifactKind),
        }
    }
}

impl AsRef<str> for CandidateArtifactKind {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Display for CandidateArtifactKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl FromStr for CandidateArtifactKind {
    type Err = CandidateValidationError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        Self::parse(raw)
    }
}

impl TryFrom<&str> for CandidateArtifactKind {
    type Error = CandidateValidationError;

    fn try_from(raw: &str) -> Result<Self, Self::Error> {
        Self::parse(raw)
    }
}

impl PartialEq<&str> for CandidateArtifactKind {
    fn eq(&self, other: &&str) -> bool {
        self.as_str() == *other
    }
}

/// Validated non-empty list of candidate guest artifacts.
///
/// Direct tuple construction and field access are forbidden because the inner
/// `Vec<CandidateArtifact>` is private:
///
/// ```compile_fail
/// use chaoscontrol_explore::candidate_validation::CandidateArtifactList;
///
/// let _ = CandidateArtifactList(Vec::new());
/// ```
///
/// ```compile_fail
/// use chaoscontrol_explore::candidate_validation::{
///     CandidateArtifact, CandidateArtifactKind, CandidateArtifactList,
/// };
/// use chaoscontrol_explore::validated_config::Blake3Digest;
///
/// let list = CandidateArtifactList::try_new(vec![CandidateArtifact {
///     kind: CandidateArtifactKind::Kernel,
///     digest: Blake3Digest::from_hash(blake3::hash(b"k")),
///     size: 1,
/// }]).unwrap();
/// let _ = &list.0;
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CandidateArtifactList(Vec<CandidateArtifact>);

impl CandidateArtifactList {
    /// Validate and construct a non-empty [`CandidateArtifactList`].
    pub fn try_new(artifacts: Vec<CandidateArtifact>) -> Result<Self, CandidateValidationError> {
        if artifacts.is_empty() {
            return Err(CandidateValidationError::NoArtifacts);
        }
        Ok(Self(artifacts))
    }

    /// Borrow the validated artifacts slice.
    #[must_use]
    pub fn as_slice(&self) -> &[CandidateArtifact] {
        &self.0
    }

    /// Number of candidate artifacts (always `>= 1`).
    #[must_use]
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Always returns `false` because [`CandidateArtifactList`] is non-empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Iterate over the validated candidate artifacts.
    pub fn iter(&self) -> std::slice::Iter<'_, CandidateArtifact> {
        self.0.iter()
    }

    /// Consume and return the inner vector.
    #[must_use]
    pub fn into_inner(self) -> Vec<CandidateArtifact> {
        self.0
    }
}

impl AsRef<[CandidateArtifact]> for CandidateArtifactList {
    fn as_ref(&self) -> &[CandidateArtifact] {
        self.as_slice()
    }
}

impl Serialize for CandidateArtifactList {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for CandidateArtifactList {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = Vec::<CandidateArtifact>::deserialize(deserializer)?;
        Self::try_new(raw)
            .map_err(|_| serde::de::Error::custom("candidate artifact list must not be empty"))
    }
}

/// Validated candidate validation rounds count (`1..=1000`).
///
/// Direct tuple construction and field access are forbidden because the inner
/// `u64` is private:
///
/// ```compile_fail
/// use chaoscontrol_explore::candidate_validation::ValidationRounds;
///
/// let _ = ValidationRounds(0);
/// ```
///
/// ```compile_fail
/// use chaoscontrol_explore::candidate_validation::ValidationRounds;
///
/// let rounds = ValidationRounds::try_new(10).unwrap();
/// let _ = rounds.0;
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ValidationRounds(u64);

impl ValidationRounds {
    /// Minimum allowed rounds (`1`).
    pub const MIN: u64 = MIN_VALIDATION_ROUNDS;
    /// Maximum allowed rounds (`1000`).
    pub const MAX: u64 = MAX_VALIDATION_ROUNDS;

    /// Validate and construct a round count in `1..=1000`.
    pub const fn try_new(value: u64) -> Result<Self, CandidateValidationError> {
        if value < Self::MIN || value > Self::MAX {
            return Err(CandidateValidationError::InvalidProfile);
        }
        Ok(Self(value))
    }

    /// Return the validated round count.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

impl fmt::Display for ValidationRounds {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.0)
    }
}

impl PartialEq<u64> for ValidationRounds {
    fn eq(&self, other: &u64) -> bool {
        self.0 == *other
    }
}

impl Serialize for ValidationRounds {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u64(self.0)
    }
}

impl<'de> Deserialize<'de> for ValidationRounds {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = u64::deserialize(deserializer)?;
        Self::try_new(raw).map_err(|_| {
            serde::de::Error::custom(format!(
                "validation profile rounds must be in {}..={}",
                Self::MIN,
                Self::MAX
            ))
        })
    }
}

/// Validated candidate validation vCPU count (`1..=8`).
///
/// Direct tuple construction and field access are forbidden because the inner
/// `usize` is private:
///
/// ```compile_fail
/// use chaoscontrol_explore::candidate_validation::ValidationVcpus;
///
/// let _ = ValidationVcpus(0);
/// ```
///
/// ```compile_fail
/// use chaoscontrol_explore::candidate_validation::ValidationVcpus;
///
/// let vcpus = ValidationVcpus::try_new(2).unwrap();
/// let _ = vcpus.0;
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ValidationVcpus(usize);

impl ValidationVcpus {
    /// Minimum allowed vCPUs (`1`).
    pub const MIN: usize = MIN_VALIDATION_VCPUS;
    /// Maximum allowed vCPUs (`8`).
    pub const MAX: usize = MAX_VALIDATION_VCPUS;

    /// Validate and construct a vCPU count in `1..=8`.
    pub const fn try_new(value: usize) -> Result<Self, CandidateValidationError> {
        if value < Self::MIN || value > Self::MAX {
            return Err(CandidateValidationError::InvalidProfile);
        }
        Ok(Self(value))
    }

    /// Return the validated vCPU count.
    #[must_use]
    pub const fn get(self) -> usize {
        self.0
    }
}

impl fmt::Display for ValidationVcpus {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.0)
    }
}

impl PartialEq<usize> for ValidationVcpus {
    fn eq(&self, other: &usize) -> bool {
        self.0 == *other
    }
}

impl Serialize for ValidationVcpus {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u64(self.0 as u64)
    }
}

impl<'de> Deserialize<'de> for ValidationVcpus {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = usize::deserialize(deserializer)?;
        Self::try_new(raw).map_err(|_| {
            serde::de::Error::custom(format!(
                "validation profile vcpus must be in {}..={}",
                Self::MIN,
                Self::MAX
            ))
        })
    }
}

/// Original failure facts.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct OriginalFailure {
    /// Checkpoint content identity (lower hex, `b3:` prefixed).
    pub checkpoint_digest: Blake3Digest,
    /// Recorded bug artifact name.
    pub artifact: ArtifactName,
    /// Recorded bug id.
    pub bug_id: u64,
    /// Stored dedup key, when present.
    pub dedup_key: Option<u64>,
    /// Recorded failure tick.
    pub tick: u64,
}

/// One candidate artifact identity.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CandidateArtifact {
    /// Artifact kind (`kernel`, `initrd`, `disk_image`).
    pub kind: CandidateArtifactKind,
    /// BLAKE3 identity with `b3:` prefix.
    pub digest: Blake3Digest,
    /// File size in bytes.
    pub size: u64,
}

/// Bounded fresh-run profile.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ValidationProfile {
    /// Seed used for the fresh run.
    pub seed: u64,
    /// Exploration rounds (`1..=1000`).
    pub rounds: ValidationRounds,
    /// Ticks per branch (`>= 1`).
    pub ticks: PositiveU64,
    /// vCPUs per VM (`1..=8`).
    pub vcpus: ValidationVcpus,
    /// Extra guest cmdline, recording the selected fault/planted variant.
    #[serde(default)]
    pub extra_cmdline: GuestExtraCmdline,
}

impl ValidationProfile {
    /// Validate raw numeric bounds and extra cmdline to construct a [`ValidationProfile`].
    pub fn try_new(
        seed: u64,
        rounds: u64,
        ticks: u64,
        vcpus: usize,
        extra_cmdline: &str,
    ) -> Result<Self, CandidateValidationError> {
        let rounds = ValidationRounds::try_new(rounds)?;
        let ticks = PositiveU64::try_new(ticks)
            .map_err(|_| CandidateValidationError::InvalidProfile)?;
        let vcpus = ValidationVcpus::try_new(vcpus)?;
        let extra_cmdline = GuestExtraCmdline::parse(extra_cmdline)
            .map_err(|_| CandidateValidationError::InvalidProfile)?;
        Ok(Self {
            seed,
            rounds,
            ticks,
            vcpus,
            extra_cmdline,
        })
    }
}

/// Observed fresh-run outcome.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ValidationOutcome {
    /// Process exit code, when available.
    pub exit_code: Option<i32>,
    /// Whether the run exited successfully.
    pub completed: bool,
    /// Bugs found in the fresh run checkpoint, when one was written.
    pub bugs_found: Option<usize>,
    // r[impl chaoscontrol.agent_investigation.candidate_validation_counterexamples]
    /// BLAKE3 identity of the fresh checkpoint (retained counterexamples).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkpoint_digest: Option<Blake3Digest>,
}

/// Bound facts of one candidate validation.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CandidateValidationBody {
    /// Schema identifier (`"chaoscontrol.candidate_validation.v1"`).
    pub schema: CandidateValidationSchemaV1,
    /// Original failure facts.
    pub original: OriginalFailure,
    /// Candidate artifact identities.
    pub candidate: CandidateArtifactList,
    /// Bounded profile.
    pub profile: ValidationProfile,
    /// Observed outcome.
    pub outcome: ValidationOutcome,
    /// Explicit limits.
    pub non_claims: NonEmptyNonClaims,
}

/// Receipt with its canonical identity.
///
/// Raw schema strings, unvalidated digests, raw artifact kinds, and empty
/// candidate lists are rejected at compile time:
///
/// ```compile_fail
/// use chaoscontrol_explore::candidate_validation::{
///     CandidateValidationBody, CandidateValidationReceipt, OriginalFailure, ValidationOutcome,
///     ValidationProfile,
/// };
///
/// fn bad(original: OriginalFailure, profile: ValidationProfile, outcome: ValidationOutcome) {
///     let _ = CandidateValidationReceipt {
///         body: CandidateValidationBody {
///             schema: "forged".to_string(),
///             original,
///             candidate: Vec::new(),
///             profile,
///             outcome,
///             non_claims: Vec::new(),
///         },
///         receipt_digest: "not-a-digest".to_string(),
///     };
/// }
/// ```
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct CandidateValidationReceipt {
    /// Bound facts.
    #[serde(flatten)]
    pub body: CandidateValidationBody,
    /// BLAKE3 identity of the canonical body encoding (`b3:<64 lowercase hex>`).
    pub receipt_digest: Blake3Digest,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawCandidateValidationReceipt {
    schema: CandidateValidationSchemaV1,
    original: OriginalFailure,
    candidate: CandidateArtifactList,
    profile: ValidationProfile,
    outcome: ValidationOutcome,
    non_claims: NonEmptyNonClaims,
    receipt_digest: Blake3Digest,
}

impl<'de> Deserialize<'de> for CandidateValidationReceipt {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = RawCandidateValidationReceipt::deserialize(deserializer)?;
        Ok(Self {
            body: CandidateValidationBody {
                schema: raw.schema,
                original: raw.original,
                candidate: raw.candidate,
                profile: raw.profile,
                outcome: raw.outcome,
                non_claims: raw.non_claims,
            },
            receipt_digest: raw.receipt_digest,
        })
    }
}

/// Rejection for invalid receipt inputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CandidateValidationError {
    /// An artifact digest is not a `b3:` BLAKE3 value.
    InvalidDigest,
    /// The artifact list is empty.
    NoArtifacts,
    /// The original artifact name is empty, whitespace-padded, or contains control characters.
    EmptyOriginalArtifact,
    /// A candidate artifact kind is not `kernel`, `initrd`, or `disk_image`.
    InvalidArtifactKind,
    /// The profile exceeds the bounded run limits.
    InvalidProfile,
    /// The receipt digest does not match the body.
    DigestMismatch,
}

fn body_digest(body: &CandidateValidationBody) -> Result<Blake3Digest, CandidateValidationError> {
    let bytes = serde_json::to_vec(body).map_err(|_| CandidateValidationError::DigestMismatch)?;
    Ok(Blake3Digest::from_hash(blake3::hash(&bytes)))
}

impl CandidateValidationReceipt {
    /// Bind the supplied facts and compute the canonical digest.
    pub fn build(
        original: OriginalFailure,
        candidate: CandidateArtifactList,
        profile: ValidationProfile,
        outcome: ValidationOutcome,
    ) -> Result<Self, CandidateValidationError> {
        let non_claims = NonEmptyNonClaims::from_static(&CANDIDATE_VALIDATION_NON_CLAIMS)
            .map_err(|_| CandidateValidationError::DigestMismatch)?;
        let body = CandidateValidationBody {
            schema: CandidateValidationSchemaV1::INSTANCE,
            original,
            candidate,
            profile,
            outcome,
            non_claims,
        };
        let receipt_digest = body_digest(&body)?;
        Ok(Self {
            body,
            receipt_digest,
        })
    }

    /// Verify the receipt digest.
    pub fn verify(&self) -> Result<(), CandidateValidationError> {
        if body_digest(&self.body)? == self.receipt_digest {
            Ok(())
        } else {
            Err(CandidateValidationError::DigestMismatch)
        }
    }

    /// Canonical JSON with trailing newline.
    pub fn to_json(&self) -> Result<String, CandidateValidationError> {
        serde_json::to_string_pretty(self)
            .map(|mut json| {
                json.push('\n');
                json
            })
            .map_err(|_| CandidateValidationError::DigestMismatch)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIGEST: &str = "b3:0000000000000000000000000000000000000000000000000000000000000001";
    const OTHER_DIGEST: &str =
        "b3:0000000000000000000000000000000000000000000000000000000000000002";

    fn sample_digest(raw: &str) -> Blake3Digest {
        Blake3Digest::parse(raw).expect("valid sample digest")
    }

    fn receipt() -> CandidateValidationReceipt {
        CandidateValidationReceipt::build(
            OriginalFailure {
                checkpoint_digest: sample_digest(DIGEST),
                artifact: ArtifactName::parse("bug_0.json").expect("valid artifact"),
                bug_id: 0,
                dedup_key: Some(9),
                tick: 1181,
            },
            CandidateArtifactList::try_new(vec![CandidateArtifact {
                kind: CandidateArtifactKind::Kernel,
                digest: sample_digest(DIGEST),
                size: 10,
            }])
            .expect("non-empty candidate list"),
            ValidationProfile::try_new(1, 1, 100, 2, "").expect("valid profile"),
            ValidationOutcome {
                exit_code: Some(0),
                completed: true,
                bugs_found: Some(0),
                checkpoint_digest: Some(sample_digest(DIGEST)),
            },
        )
        .unwrap()
    }

    #[test]
    fn receipt_binds_and_verifies() {
        let receipt = receipt();
        receipt.verify().unwrap();
        let json = receipt.to_json().unwrap();
        let decoded: CandidateValidationReceipt = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, receipt);
        decoded.verify().unwrap();
        assert_eq!(receipt.body.schema, CANDIDATE_VALIDATION_SCHEMA);
        assert_eq!(receipt.body.non_claims.len(), 3);
        assert_eq!(
            receipt
                .body
                .outcome
                .checkpoint_digest
                .as_ref()
                .map(Blake3Digest::as_str),
            Some(DIGEST)
        );
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(value["schema"], serde_json::json!(CANDIDATE_VALIDATION_SCHEMA));
        assert_eq!(value["candidate"][0]["kind"], serde_json::json!("kernel"));
        assert_eq!(
            value["non_claims"],
            serde_json::json!(CANDIDATE_VALIDATION_NON_CLAIMS)
        );
    }

    #[test]
    fn invalid_inputs_and_forged_json_are_rejected() {
        assert_eq!(
            ArtifactName::parse(""),
            Err(CandidateValidationError::EmptyOriginalArtifact)
        );
        assert_eq!(
            ArtifactName::parse("   "),
            Err(CandidateValidationError::EmptyOriginalArtifact)
        );
        assert_eq!(
            ArtifactName::parse(" bug_0.json"),
            Err(CandidateValidationError::EmptyOriginalArtifact)
        );
        assert_eq!(
            ArtifactName::parse("bug_0\n.json"),
            Err(CandidateValidationError::EmptyOriginalArtifact)
        );
        assert_eq!(
            CandidateArtifactList::try_new(Vec::new()),
            Err(CandidateValidationError::NoArtifacts)
        );
        assert_eq!(
            CandidateArtifactKind::parse("firmware"),
            Err(CandidateValidationError::InvalidArtifactKind)
        );
        assert_eq!(
            ValidationProfile::try_new(1, 0, 100, 2, ""),
            Err(CandidateValidationError::InvalidProfile)
        );
        assert_eq!(
            ValidationProfile::try_new(1, 1001, 100, 2, ""),
            Err(CandidateValidationError::InvalidProfile)
        );
        assert_eq!(
            ValidationProfile::try_new(1, 1, 0, 2, ""),
            Err(CandidateValidationError::InvalidProfile)
        );
        assert_eq!(
            ValidationProfile::try_new(1, 1, 100, 0, ""),
            Err(CandidateValidationError::InvalidProfile)
        );
        assert_eq!(
            ValidationProfile::try_new(1, 1, 100, 9, ""),
            Err(CandidateValidationError::InvalidProfile)
        );
        assert_eq!(
            ValidationProfile::try_new(1, 1, 100, 2, "bad\nline"),
            Err(CandidateValidationError::InvalidProfile)
        );

        let mut bad = receipt();
        bad.receipt_digest = sample_digest(OTHER_DIGEST);
        assert_eq!(bad.verify(), Err(CandidateValidationError::DigestMismatch));

        let valid_value: serde_json::Value =
            serde_json::from_str(&receipt().to_json().unwrap()).unwrap();

        let forged_cases: Vec<(&str, serde_json::Value)> = vec![
            ("wrong_schema", {
                let mut v = valid_value.clone();
                v["schema"] = serde_json::json!("chaoscontrol.candidate_validation.v2");
                v
            }),
            ("unknown_top_level_field", {
                let mut v = valid_value.clone();
                v["injected"] = serde_json::json!(true);
                v
            }),
            ("bad_original_digest", {
                let mut v = valid_value.clone();
                v["original"]["checkpoint_digest"] = serde_json::json!("sha256:bad");
                v
            }),
            ("empty_original_artifact", {
                let mut v = valid_value.clone();
                v["original"]["artifact"] = serde_json::json!("   ");
                v
            }),
            ("unknown_original_field", {
                let mut v = valid_value.clone();
                v["original"]["extra"] = serde_json::json!(1);
                v
            }),
            ("empty_candidate_list", {
                let mut v = valid_value.clone();
                v["candidate"] = serde_json::json!([]);
                v
            }),
            ("unknown_artifact_kind", {
                let mut v = valid_value.clone();
                v["candidate"][0]["kind"] = serde_json::json!("bios");
                v
            }),
            ("bad_candidate_digest", {
                let mut v = valid_value.clone();
                v["candidate"][0]["digest"] = serde_json::json!("b3:short");
                v
            }),
            ("profile_rounds_zero", {
                let mut v = valid_value.clone();
                v["profile"]["rounds"] = serde_json::json!(0);
                v
            }),
            ("profile_rounds_over_max", {
                let mut v = valid_value.clone();
                v["profile"]["rounds"] = serde_json::json!(1001);
                v
            }),
            ("profile_ticks_zero", {
                let mut v = valid_value.clone();
                v["profile"]["ticks"] = serde_json::json!(0);
                v
            }),
            ("profile_vcpus_over_max", {
                let mut v = valid_value.clone();
                v["profile"]["vcpus"] = serde_json::json!(9);
                v
            }),
            ("profile_extra_cmdline_newline", {
                let mut v = valid_value.clone();
                v["profile"]["extra_cmdline"] = serde_json::json!("a\nb");
                v
            }),
            ("bad_outcome_checkpoint_digest", {
                let mut v = valid_value.clone();
                v["outcome"]["checkpoint_digest"] = serde_json::json!("b3:xyz");
                v
            }),
            ("empty_non_claims", {
                let mut v = valid_value.clone();
                v["non_claims"] = serde_json::json!([]);
                v
            }),
            ("blank_non_claim", {
                let mut v = valid_value.clone();
                v["non_claims"] = serde_json::json!(["valid", "  "]);
                v
            }),
            ("bad_receipt_digest", {
                let mut v = valid_value;
                v["receipt_digest"] = serde_json::json!("blake3:0000");
                v
            }),
        ];

        for (label, forged) in forged_cases {
            assert!(
                serde_json::from_value::<CandidateValidationReceipt>(forged).is_err(),
                "forged candidate validation receipt ({label}) must fail Deserialize"
            );
        }
    }
}
