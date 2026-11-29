//! Retained guest-execution bundles: the production `MultiNodeGuestIntake`.
//!
//! The shell measures retained run artifacts and supplies the measurements;
//! this pure core checks them against the declared artifact list, binds the
//! execution identity, validates the guest history through the consumer
//! oracle, and admits the per-campaign disposable experimental trust record.
//! Nothing here reads files, runs a guest, or signs bytes.
use super::guest::{
    sources_ref, validate_claim, validate_guest_history, EvidenceClass, GuestHistory, GuestSource,
    MultiNodeGuestIntake,
};
use super::{error, Drain, ProtocolObservation, ProtocolProfile, NON_CLAIMS};
use crate::{
    canonical_value_ref, history_report_ref, validate_digest_ref, validate_identifier,
    SafetyVerdict, SmrResult, SmrWorkloadPlan,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Run-directory manifest written by the guest-cohort runner.
pub const RUN_SCHEMA: &str = "chaoscontrol.guest-cohort-run.v1";
/// Retained guest-execution bundle.
pub const BUNDLE_SCHEMA: &str = "chaoscontrol.guest-execution-bundle.v1";
/// Per-campaign disposable experimental trust record.
pub const TRUST_SCHEMA: &str = "chaoscontrol.campaign-experimental-trust.v1";
/// The only admitted key class: generated for one campaign, then discarded.
pub const EXPERIMENTAL_KEY_CLASS: &str = "disposable-experimental";
/// SSH signature namespace for trust and bundle signatures.
pub const SIGNATURE_NAMESPACE: &str = "chaoscontrol-guest-execution-v1";
/// The one claim a guest-execution bundle can carry.
pub const BUNDLE_CLAIM: &str = "bounded-guest-observations";
/// Maximum retained artifacts per run.
pub const MAX_ARTIFACTS: usize = 4096;
/// Maximum public-key line length.
pub const MAX_PUBLIC_KEY_BYTES: usize = 256;
/// Required artifact roles for a guest-execution run.
pub const REQUIRED_ROLES: [&str; 5] = ["kernel", "initrd", "run-config", "observations", "drains"];
/// Every other admitted artifact role. `setup-snapshot` is the cohort
/// checkpoint at the end of setup that a later replay restores.
pub const OPTIONAL_ROLES: [&str; 5] = [
    "disk-image",
    "serial",
    "fault-schedule",
    "fault-outcomes",
    "setup-snapshot",
];
/// Trust non-claims every experimental trust record must state.
pub const TRUST_NON_CLAIMS: [&str; 4] = [
    "production-trust",
    "operator-identity",
    "release-signing",
    "long-term-key-custody",
];
/// Execution non-claims added to the profile's non-claims.
pub const EXECUTION_NON_CLAIMS: [&str; 4] = [
    "linearizability",
    "exactly-once-delivery",
    "physical-power-loss-durability",
    "smp-determinism",
];

/// One retained artifact. Identity covers role, name, digest and size only,
/// so a relocated bundle keeps its execution identity; `location` is where the
/// shell finds the bytes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetainedArtifact {
    pub role: String,
    pub name: String,
    pub digest: String,
    pub bytes: u64,
    pub location: String,
}

/// One shell measurement of an artifact named in the declared list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MeasuredArtifact {
    pub name: String,
    pub digest: String,
    pub bytes: u64,
}

/// Run-directory manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunManifest {
    pub schema: String,
    pub artifacts: Vec<RetainedArtifact>,
}

/// Per-campaign disposable experimental trust.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExperimentalTrust {
    pub schema: String,
    pub campaign_id: String,
    pub key_class: String,
    pub public_key: String,
    pub signature_namespace: String,
    pub sources_ref: String,
    pub non_claims: Vec<String>,
}

/// The retained guest run as a `MultiNodeGuestIntake`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuestExecutionInput {
    sources: Vec<GuestSource>,
    execution_ref: String,
    observations: Vec<ProtocolObservation>,
    drains: Vec<Drain>,
}

impl MultiNodeGuestIntake for GuestExecutionInput {
    fn sources(&self) -> &[GuestSource] {
        &self.sources
    }
    fn execution_ref(&self) -> &str {
        &self.execution_ref
    }
    fn observations(&self) -> &[ProtocolObservation] {
        &self.observations
    }
    fn drains(&self) -> &[Drain] {
        &self.drains
    }
}

/// Retained guest-execution evidence. A failing safety verdict is retained
/// as evidence; it is never hidden or promoted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GuestExecutionBundle {
    pub schema: String,
    pub evidence_class: EvidenceClass,
    pub claim: String,
    pub profile_ref: String,
    pub workload_profile_ref: String,
    pub boundary_ref: String,
    pub sources_ref: String,
    pub execution_ref: String,
    pub cohort_ref: String,
    pub oracle_ref: String,
    pub history_ref: String,
    pub verdict: SafetyVerdict,
    pub trust_ref: String,
    pub artifacts: Vec<RetainedArtifact>,
    pub non_claims: Vec<String>,
}

/// Inputs to one bundle build, all already parsed by the shell.
pub struct BundleInputs<'a> {
    pub profile: &'a ProtocolProfile,
    pub boundary_ref: &'a str,
    pub plan: &'a SmrWorkloadPlan,
    pub sources: Vec<GuestSource>,
    pub observations: Vec<ProtocolObservation>,
    pub drains: Vec<Drain>,
    pub artifacts: &'a [RetainedArtifact],
    pub measured: &'a [MeasuredArtifact],
    pub trust: &'a ExperimentalTrust,
}

/// `blake3:` reference over raw bytes, matching `b3sum`.
pub fn artifact_digest(hash: &blake3::Hash) -> String {
    format!("blake3:{}", hash.to_hex())
}

/// Check every declared artifact against its measurement and return the
/// execution identity.
// r[impl chaoscontrol.molten_cohort.intake]
pub fn admit_artifacts(
    declared: &[RetainedArtifact],
    measured: &[MeasuredArtifact],
) -> SmrResult<String> {
    if declared.is_empty() || declared.len() > MAX_ARTIFACTS {
        return Err(error("guest-artifact", "artifact count outside bounds"));
    }
    let mut names = BTreeSet::new();
    let mut roles = BTreeSet::new();
    for artifact in declared {
        validate_identifier("artifact name", &artifact.name)?;
        validate_digest_ref("artifact digest", &artifact.digest)?;
        if !REQUIRED_ROLES.contains(&artifact.role.as_str())
            && !OPTIONAL_ROLES.contains(&artifact.role.as_str())
        {
            return Err(error("guest-artifact", "unknown artifact role"));
        }
        if artifact.location.is_empty() || !names.insert(artifact.name.as_str()) {
            return Err(error(
                "guest-artifact",
                "duplicate artifact name or empty location",
            ));
        }
        roles.insert(artifact.role.as_str());
    }
    if let Some(role) = REQUIRED_ROLES.iter().find(|role| !roles.contains(*role)) {
        return Err(error(
            "guest-artifact",
            format!("required artifact role missing: {role}"),
        ));
    }
    let mut measurements: BTreeMap<&str, &MeasuredArtifact> = BTreeMap::new();
    for measurement in measured {
        if measurements
            .insert(measurement.name.as_str(), measurement)
            .is_some()
        {
            return Err(error("guest-artifact", "duplicate measurement"));
        }
    }
    if measurements.len() != declared.len() {
        return Err(error(
            "guest-artifact",
            "measurements differ from the declared artifact set",
        ));
    }
    for artifact in declared {
        let measurement = measurements.get(artifact.name.as_str()).ok_or_else(|| {
            error(
                "guest-artifact-missing",
                format!("artifact {} was not measured", artifact.name),
            )
        })?;
        if measurement.digest != artifact.digest || measurement.bytes != artifact.bytes {
            return Err(error(
                "guest-artifact",
                format!(
                    "artifact {} differs from its retained identity",
                    artifact.name
                ),
            ));
        }
    }
    let mut identity: Vec<_> = declared
        .iter()
        .map(|a| (&a.role, &a.name, &a.digest, a.bytes))
        .collect();
    identity.sort();
    canonical_value_ref(b"chaoscontrol.guest-execution.v1\0", &identity)
}

/// Admit a per-campaign experimental trust record for one source list.
// r[impl chaoscontrol.molten_cohort.experimental_trust]
pub fn admit_trust(trust: &ExperimentalTrust, sources_ref: &str) -> SmrResult<String> {
    if trust.schema != TRUST_SCHEMA {
        return Err(error("trust", "unknown trust schema"));
    }
    if trust.key_class != EXPERIMENTAL_KEY_CLASS {
        return Err(error(
            "trust",
            "only a disposable experimental campaign key is admitted",
        ));
    }
    validate_identifier("campaign_id", &trust.campaign_id)?;
    let key_body = trust
        .public_key
        .strip_prefix("ssh-ed25519 ")
        .filter(|body| !body.is_empty() && !body.contains(char::is_whitespace));
    if trust.public_key.len() > MAX_PUBLIC_KEY_BYTES || key_body.is_none() {
        return Err(error("trust", "public key must be one ssh-ed25519 key"));
    }
    if trust.signature_namespace != SIGNATURE_NAMESPACE {
        return Err(error("trust", "unexpected signature namespace"));
    }
    if trust.sources_ref != sources_ref {
        return Err(error("trust", "trust binds a different guest source list"));
    }
    if TRUST_NON_CLAIMS
        .iter()
        .any(|claim| !trust.non_claims.iter().any(|value| value == claim))
    {
        return Err(error("claim", "required trust non-claim missing"));
    }
    canonical_value_ref(b"chaoscontrol.campaign-experimental-trust.v1\0", trust)
}

/// Build one bundle from retained, measured inputs.
// r[impl chaoscontrol.molten_cohort.intake]
pub fn build_bundle(inputs: BundleInputs<'_>) -> SmrResult<(GuestExecutionBundle, GuestHistory)> {
    let execution_ref = admit_artifacts(inputs.artifacts, inputs.measured)?;
    let intake = GuestExecutionInput {
        sources: inputs.sources,
        execution_ref: execution_ref.clone(),
        observations: inputs.observations,
        drains: inputs.drains,
    };
    let history =
        validate_guest_history(inputs.profile, inputs.boundary_ref, inputs.plan, &intake)?;
    if history.sources_ref != sources_ref(intake.sources())? {
        return Err(error(
            "guest-intake",
            "source identity changed during intake",
        ));
    }
    let trust_ref = admit_trust(inputs.trust, &history.sources_ref)?;
    validate_claim(EvidenceClass::GuestExecution, BUNDLE_CLAIM)?;
    let mut non_claims: Vec<String> = NON_CLAIMS
        .iter()
        .chain(TRUST_NON_CLAIMS.iter())
        .chain(EXECUTION_NON_CLAIMS.iter())
        .map(|claim| claim.to_string())
        .collect();
    non_claims.sort();
    non_claims.dedup();
    let mut artifacts = inputs.artifacts.to_vec();
    artifacts.sort_by(|a, b| a.name.cmp(&b.name));
    let bundle = GuestExecutionBundle {
        schema: BUNDLE_SCHEMA.into(),
        evidence_class: EvidenceClass::GuestExecution,
        claim: BUNDLE_CLAIM.into(),
        profile_ref: inputs.profile.admit()?,
        workload_profile_ref: inputs.plan.profile_ref.clone(),
        boundary_ref: inputs.boundary_ref.into(),
        sources_ref: history.sources_ref.clone(),
        execution_ref,
        cohort_ref: history.cohort_ref.clone(),
        oracle_ref: history.oracle_ref.clone(),
        history_ref: history_report_ref(&history.history)?,
        verdict: history.history.verdict.clone(),
        trust_ref,
        artifacts,
        non_claims,
    };
    Ok((bundle, history))
}

/// Rebuild a bundle from re-measured inputs and require exact equality.
pub fn verify_bundle(
    retained: &GuestExecutionBundle,
    inputs: BundleInputs<'_>,
) -> SmrResult<GuestHistory> {
    if retained.schema != BUNDLE_SCHEMA {
        return Err(error("unsupported", "unknown bundle schema"));
    }
    validate_claim(retained.evidence_class, &retained.claim)?;
    let (rebuilt, history) = build_bundle(inputs)?;
    if &rebuilt != retained {
        return Err(error(
            "conflicting",
            "retained bundle differs from its re-measured inputs",
        ));
    }
    Ok(history)
}

#[cfg(test)]
#[path = "bundle_tests.rs"]
mod tests;
