use crate::explorer::{AssertionDetail, AssertionIdentityDetail, AssertionStats};
use chaoscontrol_fault::oracle::{AssertionKind, OracleReport, Verdict};
use chaoscontrol_fault::oracle_validation::OracleValidationError;
use chaoscontrol_protocol::admission::CatalogValidationStatus;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;

const FAILED_SORT_RANK: u8 = 0;
const UNEXERCISED_SORT_RANK: u8 = 1;
const PASSED_SORT_RANK: u8 = 2;

/// Closed wire representation for assertion kinds in projected reports.
///
/// Raw strings cannot be passed where an [`AssertionWireKind`] is required,
/// and matches must be exhaustive:
///
/// ```compile_fail
/// use chaoscontrol_explore::assertion_report::AssertionWireKind;
///
/// fn takes_kind(_kind: AssertionWireKind) {}
/// takes_kind("always");
/// ```
///
/// ```compile_fail
/// use chaoscontrol_explore::assertion_report::AssertionWireKind;
///
/// fn incomplete(kind: AssertionWireKind) -> &'static str {
///     match kind {
///         AssertionWireKind::Always => "always",
///         AssertionWireKind::Sometimes => "sometimes",
///         AssertionWireKind::Reachable => "reachable",
///     }
/// }
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssertionWireKind {
    /// Condition must hold on every evaluation.
    Always,
    /// Condition must hold at least once across runs.
    Sometimes,
    /// Site must be reached at least once across runs.
    Reachable,
    /// Site must never be reached.
    Unreachable,
}

impl AssertionWireKind {
    /// Parse an exact canonical lowercase wire string.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "always" => Some(Self::Always),
            "sometimes" => Some(Self::Sometimes),
            "reachable" => Some(Self::Reachable),
            "unreachable" => Some(Self::Unreachable),
            _ => None,
        }
    }

    /// Canonical lowercase wire string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Always => "always",
            Self::Sometimes => "sometimes",
            Self::Reachable => "reachable",
            Self::Unreachable => "unreachable",
        }
    }
}

impl From<AssertionKind> for AssertionWireKind {
    fn from(kind: AssertionKind) -> Self {
        match kind {
            AssertionKind::Always => Self::Always,
            AssertionKind::Sometimes => Self::Sometimes,
            AssertionKind::Reachable => Self::Reachable,
            AssertionKind::Unreachable => Self::Unreachable,
        }
    }
}

impl fmt::Display for AssertionWireKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl FromStr for AssertionWireKind {
    type Err = String;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        Self::parse(raw).ok_or_else(|| format!("invalid assertion kind {raw:?}"))
    }
}

/// Closed wire representation for assertion verdicts in projected reports.
///
/// Raw strings cannot be passed where an [`AssertionWireVerdict`] is required,
/// and matches must be exhaustive:
///
/// ```compile_fail
/// use chaoscontrol_explore::assertion_report::AssertionWireVerdict;
///
/// fn takes_verdict(_verdict: AssertionWireVerdict) {}
/// takes_verdict("failed");
/// ```
///
/// ```compile_fail
/// use chaoscontrol_explore::assertion_report::AssertionWireVerdict;
///
/// fn incomplete(verdict: AssertionWireVerdict) -> u8 {
///     match verdict {
///         AssertionWireVerdict::Failed => 0,
///         AssertionWireVerdict::Passed => 2,
///     }
/// }
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssertionWireVerdict {
    /// Property satisfied.
    Passed,
    /// Property violated.
    Failed,
    /// Property never evaluated.
    Unexercised,
}

impl AssertionWireVerdict {
    /// Parse an exact canonical lowercase wire string.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "passed" => Some(Self::Passed),
            "failed" => Some(Self::Failed),
            "unexercised" => Some(Self::Unexercised),
            _ => None,
        }
    }

    /// Canonical lowercase wire string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Passed => "passed",
            Self::Failed => "failed",
            Self::Unexercised => "unexercised",
        }
    }

    /// Deterministic report sort rank (`failed` < `unexercised` < `passed`).
    #[must_use]
    pub const fn sort_rank(self) -> u8 {
        match self {
            Self::Failed => FAILED_SORT_RANK,
            Self::Unexercised => UNEXERCISED_SORT_RANK,
            Self::Passed => PASSED_SORT_RANK,
        }
    }
}

impl From<Verdict> for AssertionWireVerdict {
    fn from(verdict: Verdict) -> Self {
        match verdict {
            Verdict::Passed => Self::Passed,
            Verdict::Failed => Self::Failed,
            Verdict::Unexercised => Self::Unexercised,
        }
    }
}

impl fmt::Display for AssertionWireVerdict {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl FromStr for AssertionWireVerdict {
    type Err = String;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        Self::parse(raw).ok_or_else(|| format!("invalid assertion verdict {raw:?}"))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AssertionReportProjection {
    pub stats: AssertionStats,
    pub details: Vec<AssertionDetail>,
    pub catalog_status: CatalogValidationStatus,
    pub collision_safe_evidence: bool,
}

pub fn strict_projection(
    report: &OracleReport,
) -> Result<AssertionReportProjection, OracleValidationError> {
    chaoscontrol_fault::oracle_validation::validate_oracle_report_claim(report)?;
    let mut passed = 0_usize;
    let mut failed = 0_usize;
    let mut unexercised = 0_usize;
    let mut ranked_details = Vec::with_capacity(report.structured_assertions.len());
    for record in report.structured_assertions.values() {
        let verdict = AssertionWireVerdict::from(record.verdict());
        match verdict {
            AssertionWireVerdict::Passed => passed += 1,
            AssertionWireVerdict::Failed => failed += 1,
            AssertionWireVerdict::Unexercised => unexercised += 1,
        }
        let kind = AssertionWireKind::from(record.kind);
        let admitted = record
            .identity
            .as_ref()
            .ok_or(OracleValidationError::Record)?;
        let failure_details = record
            .last_failure_details
            .as_ref()
            .and_then(|bytes| std::str::from_utf8(bytes).ok().map(str::to_string));
        ranked_details.push((
            verdict,
            AssertionDetail {
                id: record.compatibility_id.unwrap_or_default(),
                process_instances: record.process_instances.clone(),
                identity: Some(AssertionIdentityDetail {
                    descriptor: admitted.descriptor.clone(),
                    fingerprint: admitted.fingerprint,
                    canonical_descriptor: chaoscontrol_protocol::identity::encode_lower_hex(
                        &admitted.canonical_bytes,
                    ),
                    catalog_tokens: record.catalog_tokens.iter().copied().collect(),
                }),
                message: record.message.clone(),
                kind: kind.as_str().to_string(),
                must_hit: record.must_hit,
                guest: record.guest.clone(),
                category: record.category.clone(),
                verdict: verdict.as_str().to_string(),
                hit_count: record.hit_count,
                true_count: record.true_count,
                false_count: record.false_count,
                last_failure_details: failure_details,
            },
        ));
    }
    ranked_details.sort_by(|(left_verdict, left), (right_verdict, right)| {
        left_verdict
            .sort_rank()
            .cmp(&right_verdict.sort_rank())
            .then(
                left.identity
                    .as_ref()
                    .map(|identity| identity.fingerprint)
                    .cmp(&right.identity.as_ref().map(|identity| identity.fingerprint)),
            )
            .then(left.id.cmp(&right.id))
    });
    let details: Vec<AssertionDetail> = ranked_details
        .into_iter()
        .map(|(_, detail)| detail)
        .collect();
    Ok(AssertionReportProjection {
        stats: AssertionStats {
            catalog_size: details.len(),
            passed,
            failed,
            unexercised,
        },
        details,
        catalog_status: CatalogValidationStatus::Accepted,
        collision_safe_evidence: true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use chaoscontrol_fault::oracle::PropertyOracle;
    use chaoscontrol_protocol::admission::{token_for_descriptors, CatalogBuilder};
    use chaoscontrol_protocol::identity::{
        AssertionDescriptor, AssertionKind, AssertionLogicalKey, ASSERTION_IDENTITY_VERSION,
    };

    const TEST_ALIAS: u32 = 7;

    fn accepted_report() -> OracleReport {
        let descriptor = AssertionDescriptor {
            identity_version: ASSERTION_IDENTITY_VERSION,
            namespace: "org.example.report".to_string(),
            logical_key: AssertionLogicalKey::Stable {
                key: "report-assertion".to_string(),
            },
            compatibility_id: Some(TEST_ALIAS),
            kind: AssertionKind::Always,
            message: "report assertion".to_string(),
            source_file: "src/report.rs".to_string(),
            source_line: 1,
            source_column: 1,
            guest: "guest".to_string(),
            category: "invariant".to_string(),
        };
        let token = token_for_descriptors(std::slice::from_ref(&descriptor)).expect("token");
        let mut builder = CatalogBuilder::begin(1).expect("catalog begins");
        builder.insert(descriptor).expect("descriptor inserts");
        let catalog = builder.complete(token).expect("catalog completes");
        let mut oracle = PropertyOracle::new();
        oracle.activate_catalog(catalog).expect("catalog activates");
        oracle.report()
    }

    #[test]
    fn projects_a_validated_accepted_report() {
        let projection = strict_projection(&accepted_report()).expect("report projects");

        assert_eq!(projection.catalog_status, CatalogValidationStatus::Accepted);
        assert!(projection.collision_safe_evidence);
        assert_eq!(projection.details.len(), 1);
        assert_eq!(projection.details[0].id, TEST_ALIAS);
    }

    #[test]
    fn rejects_forged_report_metadata() {
        let mut report = accepted_report();
        let record = report
            .structured_assertions
            .values_mut()
            .next()
            .expect("record");
        record.message = "forged".to_string();

        assert!(strict_projection(&report).is_err());
    }

    #[test]
    fn assertion_wire_enums_preserve_exact_wire_strings_and_reject_forged_values() {
        for (kind, wire) in [
            (AssertionKind::Always, "always"),
            (AssertionKind::Sometimes, "sometimes"),
            (AssertionKind::Reachable, "reachable"),
            (AssertionKind::Unreachable, "unreachable"),
        ] {
            let mapped = AssertionWireKind::from(kind);
            assert_eq!(mapped.as_str(), wire);
            assert_eq!(AssertionWireKind::parse(wire), Some(mapped));
            let json = serde_json::to_string(&mapped).expect("serialize kind");
            assert_eq!(json, format!("\"{wire}\""));
            assert_eq!(
                serde_json::from_str::<AssertionWireKind>(&json).expect("deserialize kind"),
                mapped
            );
        }
        for bad in ["", "ALWAYS", "always ", "never", "custom"] {
            assert!(AssertionWireKind::parse(bad).is_none());
            let json = serde_json::to_string(bad).expect("json");
            assert!(serde_json::from_str::<AssertionWireKind>(&json).is_err());
        }

        for (verdict, wire) in [
            (Verdict::Failed, "failed"),
            (Verdict::Unexercised, "unexercised"),
            (Verdict::Passed, "passed"),
        ] {
            let mapped = AssertionWireVerdict::from(verdict);
            assert_eq!(mapped.as_str(), wire);
            assert_eq!(AssertionWireVerdict::parse(wire), Some(mapped));
            let json = serde_json::to_string(&mapped).expect("serialize verdict");
            assert_eq!(json, format!("\"{wire}\""));
            assert_eq!(
                serde_json::from_str::<AssertionWireVerdict>(&json).expect("deserialize verdict"),
                mapped
            );
        }
        assert!(AssertionWireVerdict::Failed.sort_rank() < AssertionWireVerdict::Unexercised.sort_rank());
        assert!(AssertionWireVerdict::Unexercised.sort_rank() < AssertionWireVerdict::Passed.sort_rank());

        for bad in ["", "FAILED", "passed ", "skipped", "unknown"] {
            assert!(AssertionWireVerdict::parse(bad).is_none());
            let json = serde_json::to_string(bad).expect("json");
            assert!(serde_json::from_str::<AssertionWireVerdict>(&json).is_err());
        }
    }
}
