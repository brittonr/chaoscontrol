//! Release-bound bundle admission for the full-ABI lane.
//!
//! A Mantle bundle may feed evidence-bearing runs only when a release-authority
//! publication receipt binds its producer revision and identities, the profile
//! pins the same bundle, and the remeasured manifest matches both. Every other
//! bundle, including a local build with identical bytes but no receipt, is
//! diagnostic-only.

use serde::{Deserialize, Serialize};

use super::{FullAbiProfile, MANTLE_CHANGE};
use crate::MANTLE_MANIFEST_SCHEMA;

pub const PUBLICATION_RECEIPT_SCHEMA: &str = "chaoscontrol.mantle-publication-receipt.v1";
pub const MANTLE_REPOSITORY: &str = "github:OnixResearch/mantle";
pub const MANTLE_PROFILE_ID: &str = "nasa-spacewasm-e24cf093-reference-v1";

/// The Nickel-checked receipt (`contracts/evidence/mantle-publication-receipt.ncl`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublicationReceipt {
    pub schema: String,
    pub release_authority: String,
    pub mantle_repository: String,
    pub mantle_change: String,
    pub mantle_revision: String,
    pub tag: String,
    pub tag_object: String,
    pub publication_record: String,
    pub manifest_schema: String,
    pub manifest_profile_id: String,
    pub manifest_blake3: String,
    pub bundle_identity_blake3: String,
    pub cohort_identity_blake3: String,
}

/// The manifest fields that bind a bundle, remeasured from its bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MeasuredManifest {
    pub manifest_blake3: String,
    pub schema: String,
    pub profile_id: String,
    pub bundle_identity_blake3: String,
    pub cohort_identity_blake3: String,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("bundle manifest is not a Mantle SpaceWasm manifest: {0}")]
pub struct ManifestIssue(pub String);

impl MeasuredManifest {
    pub fn measure(bytes: &[u8]) -> Result<Self, ManifestIssue> {
        let value: serde_json::Value =
            serde_json::from_slice(bytes).map_err(|error| ManifestIssue(error.to_string()))?;
        let field = |name: &str| {
            value
                .get(name)
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
                .ok_or_else(|| ManifestIssue(format!("missing string field {name}")))
        };
        Ok(Self {
            manifest_blake3: blake3::hash(bytes).to_hex().to_string(),
            schema: field("schema")?,
            profile_id: field("profile_id")?,
            bundle_identity_blake3: field("bundle_identity_blake3")?,
            cohort_identity_blake3: field("cohort_identity_blake3")?,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "class", rename_all = "kebab-case")]
pub enum BundleAdmission {
    EvidenceBearing,
    DiagnosticOnly { reason: DiagnosticReason },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DiagnosticReason {
    NoReceipt,
    ReceiptShape,
    ProfileUnbound,
    ManifestMismatch,
}

/// Classify a remeasured bundle. Pure: the caller reads the manifest bytes.
// r[impl chaoscontrol.spacewasm_full_abi.materialization]
pub fn classify_bundle(
    profile: &FullAbiProfile,
    receipt: Option<&PublicationReceipt>,
    manifest: &MeasuredManifest,
) -> BundleAdmission {
    let diagnostic = |reason| BundleAdmission::DiagnosticOnly { reason };
    let Some(receipt) = receipt else {
        return diagnostic(DiagnosticReason::NoReceipt);
    };
    let hex = |value: &str, length: usize| {
        value.len() == length
            && value
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    };
    let shaped = receipt.schema == PUBLICATION_RECEIPT_SCHEMA
        && !receipt.release_authority.is_empty()
        && receipt.mantle_repository == MANTLE_REPOSITORY
        && receipt.mantle_change == MANTLE_CHANGE
        && hex(&receipt.mantle_revision, 40)
        && hex(&receipt.tag_object, 40)
        && !receipt.tag.is_empty()
        && !receipt.publication_record.is_empty()
        && receipt.manifest_schema == MANTLE_MANIFEST_SCHEMA
        && receipt.manifest_profile_id == MANTLE_PROFILE_ID
        && hex(&receipt.manifest_blake3, 64)
        && hex(&receipt.bundle_identity_blake3, 64)
        && hex(&receipt.cohort_identity_blake3, 64);
    if !shaped {
        return diagnostic(DiagnosticReason::ReceiptShape);
    }
    let bundle = &profile.bundle;
    if bundle.mantle_change != receipt.mantle_change
        || bundle.mantle_revision != receipt.mantle_revision
        || bundle.bundle_identity_blake3 != receipt.bundle_identity_blake3
    {
        return diagnostic(DiagnosticReason::ProfileUnbound);
    }
    if manifest.manifest_blake3 != receipt.manifest_blake3
        || manifest.schema != receipt.manifest_schema
        || manifest.profile_id != receipt.manifest_profile_id
        || manifest.bundle_identity_blake3 != receipt.bundle_identity_blake3
        || manifest.cohort_identity_blake3 != receipt.cohort_identity_blake3
    {
        return diagnostic(DiagnosticReason::ManifestMismatch);
    }
    BundleAdmission::EvidenceBearing
}

#[cfg(test)]
mod tests;
