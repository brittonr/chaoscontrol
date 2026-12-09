//! Canonical 6-assertion property suite for the 3-node OnixOS + Iroh + Kiln +
//! Mantle + Aspen/Molten fleet cohort.
//!
//! Provides typed constants for the 6 mandatory SDK assertion IDs and a
//! fail-closed evaluator verifying that run assertion telemetry exercises and
//! satisfies all 6 assertions with zero failures and zero Tailscale fallback.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use chaoscontrol_fault::onixos_cohort::{
    ASSERTION_ASPEN_MOLTEN_RAFT_CONSENSUS_SNAPSHOT, ASSERTION_GRUB_TRIAL_ROLLBACK,
    ASSERTION_IROH_ONLY_LIVENESS, ASSERTION_KILN_RAFT_FENCING,
    ASSERTION_MANTLE_CAS_BLAKE3_CORRUPTION_REJECTION, ASSERTION_ZERO_DOWNTIME_DRAIN,
    CANONICAL_COHORT_ASSERTION_IDS,
};
use chaoscontrol_fault::oracle::{AssertionKind, AssertionRecord, OracleReport, PropertyOracle, Verdict};
use serde::{Deserialize, Serialize};

pub use chaoscontrol_fault::onixos_cohort::{
    ASSERTION_ASPEN_MOLTEN_RAFT_CONSENSUS_SNAPSHOT as ASPEN_MOLTEN_RAFT_CONSENSUS_SNAPSHOT_ID,
    ASSERTION_GRUB_TRIAL_ROLLBACK as GRUB_TRIAL_ROLLBACK_ID,
    ASSERTION_IROH_ONLY_LIVENESS as IROH_ONLY_LIVENESS_ID,
    ASSERTION_KILN_RAFT_FENCING as KILN_RAFT_FENCING_ID,
    ASSERTION_MANTLE_CAS_BLAKE3_CORRUPTION_REJECTION as MANTLE_CAS_BLAKE3_CORRUPTION_REJECTION_ID,
    ASSERTION_ZERO_DOWNTIME_DRAIN as ZERO_DOWNTIME_DRAIN_ID,
    CANONICAL_COHORT_ASSERTION_IDS as CANONICAL_ASSERTION_IDS,
};

/// Typed enumeration of the 6 canonical OnixOS fleet cohort assertions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum CanonicalCohortAssertion {
    KilnRaftFencing,
    AspenMoltenRaftConsensusSnapshot,
    GrubTrialRollback,
    ZeroDowntimeDrain,
    MantleCasBlake3CorruptionRejection,
    IrohOnlyLiveness,
}

impl CanonicalCohortAssertion {
    /// All 6 canonical assertions in contract order.
    pub const ALL: [Self; 6] = [
        Self::KilnRaftFencing,
        Self::AspenMoltenRaftConsensusSnapshot,
        Self::GrubTrialRollback,
        Self::ZeroDowntimeDrain,
        Self::MantleCasBlake3CorruptionRejection,
        Self::IrohOnlyLiveness,
    ];

    /// Stable assertion ID string matching `contracts/onixos-fleet-cohort/profile.ncl`.
    pub const fn id(self) -> &'static str {
        match self {
            Self::KilnRaftFencing => ASSERTION_KILN_RAFT_FENCING,
            Self::AspenMoltenRaftConsensusSnapshot => {
                ASSERTION_ASPEN_MOLTEN_RAFT_CONSENSUS_SNAPSHOT
            }
            Self::GrubTrialRollback => ASSERTION_GRUB_TRIAL_ROLLBACK,
            Self::ZeroDowntimeDrain => ASSERTION_ZERO_DOWNTIME_DRAIN,
            Self::MantleCasBlake3CorruptionRejection => {
                ASSERTION_MANTLE_CAS_BLAKE3_CORRUPTION_REJECTION
            }
            Self::IrohOnlyLiveness => ASSERTION_IROH_ONLY_LIVENESS,
        }
    }

    /// Required SDK assertion kind (`Always` for safety, `Sometimes` for liveness).
    pub const fn expected_kind(self) -> AssertionKind {
        match self {
            Self::KilnRaftFencing
            | Self::AspenMoltenRaftConsensusSnapshot
            | Self::GrubTrialRollback
            | Self::MantleCasBlake3CorruptionRejection => AssertionKind::Always,
            Self::ZeroDowntimeDrain | Self::IrohOnlyLiveness => AssertionKind::Sometimes,
        }
    }

    /// Parse a canonical assertion ID string.
    pub fn from_id(id: &str) -> Option<Self> {
        match id {
            ASSERTION_KILN_RAFT_FENCING => Some(Self::KilnRaftFencing),
            ASSERTION_ASPEN_MOLTEN_RAFT_CONSENSUS_SNAPSHOT => {
                Some(Self::AspenMoltenRaftConsensusSnapshot)
            }
            ASSERTION_GRUB_TRIAL_ROLLBACK => Some(Self::GrubTrialRollback),
            ASSERTION_ZERO_DOWNTIME_DRAIN => Some(Self::ZeroDowntimeDrain),
            ASSERTION_MANTLE_CAS_BLAKE3_CORRUPTION_REJECTION => {
                Some(Self::MantleCasBlake3CorruptionRejection)
            }
            ASSERTION_IROH_ONLY_LIVENESS => Some(Self::IrohOnlyLiveness),
            _ => None,
        }
    }
}

impl fmt::Display for CanonicalCohortAssertion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.id())
    }
}

/// Run-level assertion and transport isolation telemetry evaluated by the suite.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CohortAssertionTelemetry {
    pub records: Vec<AssertionRecord>,
    pub tailscale_fallback_detected: bool,
    pub observed_network_interfaces: Vec<String>,
}

impl CohortAssertionTelemetry {
    /// Construct telemetry from a finalized [`OracleReport`] and observed guest interfaces.
    pub fn from_oracle_report(
        report: &OracleReport,
        tailscale_fallback_detected: bool,
        observed_network_interfaces: Vec<String>,
    ) -> Self {
        let records = report
            .all_records()
            .map(|(_, record)| record.clone())
            .collect();
        Self {
            records,
            tailscale_fallback_detected,
            observed_network_interfaces,
        }
    }

    /// Construct telemetry directly from a [`PropertyOracle`].
    pub fn from_oracle(
        oracle: &PropertyOracle,
        tailscale_fallback_detected: bool,
        observed_network_interfaces: Vec<String>,
    ) -> Self {
        let report = oracle.report();
        Self::from_oracle_report(
            &report,
            tailscale_fallback_detected,
            observed_network_interfaces,
        )
    }

    /// Parse local SDK JSONL output (`CHAOSCONTROL_SDK_LOCAL_OUTPUT`) emitted by
    /// `chaoscontrol-onixos-cohort-guest` into [`CohortAssertionTelemetry`].
    pub fn from_local_sdk_jsonl(jsonl: &str) -> Result<Self, String> {
        let mut records_by_msg: BTreeMap<String, AssertionRecord> = BTreeMap::new();
        let mut tailscale_fallback_detected = false;
        let mut observed_network_interfaces = Vec::new();

        for (idx, line) in jsonl.lines().enumerate() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let value: serde_json::Value = serde_json::from_str(trimmed)
                .map_err(|e| format!("line {}: invalid JSON: {e}", idx + 1))?;

            if let Some(assert_obj) = value.get("antithesis_assert") {
                let hit = assert_obj
                    .get("hit")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false);
                if !hit {
                    continue;
                }
                let message = assert_obj
                    .get("message")
                    .and_then(serde_json::Value::as_str)
                    .ok_or_else(|| format!("line {}: missing antithesis_assert.message", idx + 1))?
                    .to_string();
                let assert_type = assert_obj
                    .get("assert_type")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("always");
                let must_hit = assert_obj
                    .get("must_hit")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(true);
                let kind = match (assert_type, must_hit) {
                    ("always", _) => AssertionKind::Always,
                    ("sometimes", _) => AssertionKind::Sometimes,
                    ("reachability", true) => AssertionKind::Reachable,
                    ("reachability", false) => AssertionKind::Unreachable,
                    _ => AssertionKind::Always,
                };
                let condition = assert_obj
                    .get("condition")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false);

                let record = records_by_msg
                    .entry(message.clone())
                    .or_insert_with(|| AssertionRecord {
                        message,
                        kind,
                        hit_count: 0,
                        true_count: 0,
                        false_count: 0,
                        runs_hit: 1,
                        runs_satisfied: 0,
                        first_failure_run: None,
                        last_failure_details: None,
                        guest: "onixos-fleet-cohort".to_string(),
                        category: match kind {
                            AssertionKind::Always => "safety".to_string(),
                            _ => "liveness".to_string(),
                        },
                        identity: None,
                        compatibility_id: None,
                        must_hit: Some(must_hit),
                        catalog_tokens: BTreeSet::new(),
                        vm_instances: BTreeSet::from([0]),
                        process_instances: BTreeSet::new(),
                        fallback_scope: None,
                    });
                record.hit_count = record.hit_count.saturating_add(1);
                if condition {
                    record.true_count = record.true_count.saturating_add(1);
                    record.runs_satisfied = 1;
                } else {
                    record.false_count = record.false_count.saturating_add(1);
                    if record.first_failure_run.is_none() {
                        record.first_failure_run = Some(1);
                    }
                }
            }

            if let Some(event_obj) = value.get("chaoscontrol_event").or_else(|| value.get("event")) {
                let details = event_obj.get("details").unwrap_or(event_obj);
                if details
                    .get("tailscale_fallback_detected")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false)
                {
                    tailscale_fallback_detected = true;
                }
                if let Some(ifaces) = details
                    .get("observed_network_interfaces")
                    .and_then(serde_json::Value::as_array)
                {
                    for iface in ifaces.iter().filter_map(serde_json::Value::as_str) {
                        if !observed_network_interfaces.iter().any(|existing| existing == iface) {
                            observed_network_interfaces.push(iface.to_string());
                        }
                    }
                }
            }
        }

        Ok(Self {
            records: records_by_msg.into_values().collect(),
            tailscale_fallback_detected,
            observed_network_interfaces,
        })
    }
}

/// Detailed reason an individual assertion failed fail-closed evaluation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailedCohortAssertion {
    pub assertion_id: String,
    pub reason: String,
}

/// Fail-closed evaluation verdict for the 6-assertion OnixOS fleet cohort suite.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CohortPropertyVerdict {
    pub passed: bool,
    pub evaluated_canonical_count: usize,
    pub missing_assertions: Vec<CanonicalCohortAssertion>,
    pub failed_assertions: Vec<FailedCohortAssertion>,
    pub tailscale_violation: Option<String>,
}

impl CohortPropertyVerdict {
    /// Returns `true` iff all 6 canonical assertions passed with zero failures
    /// and zero Tailscale fallback.
    pub const fn is_pass(&self) -> bool {
        self.passed
    }
}

/// Evaluate run telemetry fail-closed against the 6 canonical fleet cohort
/// assertions and zero-Tailscale isolation requirement.
pub fn evaluate_cohort_assertions(telemetry: &CohortAssertionTelemetry) -> CohortPropertyVerdict {
    let tailscale_violation = detect_tailscale_violation(telemetry);

    let mut canonical_records: BTreeMap<CanonicalCohortAssertion, Vec<&AssertionRecord>> =
        BTreeMap::new();
    let mut failed_assertions = Vec::new();

    for record in &telemetry.records {
        if let Some(canonical) = CanonicalCohortAssertion::from_id(&record.message) {
            canonical_records.entry(canonical).or_default().push(record);
        } else if record.verdict() == Verdict::Failed {
            failed_assertions.push(FailedCohortAssertion {
                assertion_id: record.message.clone(),
                reason: format!(
                    "non-canonical assertion failed (hits={}, true={}, false={})",
                    record.hit_count, record.true_count, record.false_count
                ),
            });
        }
    }

    let mut missing_assertions = Vec::new();
    let mut evaluated_canonical_count = 0usize;

    for canonical in CanonicalCohortAssertion::ALL {
        let Some(matches) = canonical_records.get(&canonical) else {
            missing_assertions.push(canonical);
            continue;
        };
        evaluated_canonical_count += 1;

        if matches.len() > 1 {
            failed_assertions.push(FailedCohortAssertion {
                assertion_id: canonical.id().to_string(),
                reason: format!(
                    "duplicate assertion records ({}) for canonical id '{}'",
                    matches.len(),
                    canonical.id()
                ),
            });
            continue;
        }

        let record = matches[0];
        if record.kind != canonical.expected_kind() {
            failed_assertions.push(FailedCohortAssertion {
                assertion_id: canonical.id().to_string(),
                reason: format!(
                    "assertion kind mismatch: expected {:?}, got {:?}",
                    canonical.expected_kind(),
                    record.kind
                ),
            });
            continue;
        }

        if record.hit_count == 0 {
            failed_assertions.push(FailedCohortAssertion {
                assertion_id: canonical.id().to_string(),
                reason: "canonical assertion was never exercised (hit_count == 0)".to_string(),
            });
            continue;
        }

        let verdict = record.verdict();
        if verdict != Verdict::Passed {
            failed_assertions.push(FailedCohortAssertion {
                assertion_id: canonical.id().to_string(),
                reason: format!(
                    "canonical assertion verdict is {verdict:?} (hits={}, true={}, false={})",
                    record.hit_count, record.true_count, record.false_count
                ),
            });
        }
    }

    let passed = tailscale_violation.is_none()
        && missing_assertions.is_empty()
        && failed_assertions.is_empty()
        && evaluated_canonical_count == CANONICAL_COHORT_ASSERTION_IDS.len();

    CohortPropertyVerdict {
        passed,
        evaluated_canonical_count,
        missing_assertions,
        failed_assertions,
        tailscale_violation,
    }
}

fn detect_tailscale_violation(telemetry: &CohortAssertionTelemetry) -> Option<String> {
    if telemetry.tailscale_fallback_detected {
        return Some("telemetry flagged tailscale_fallback_detected = true".to_string());
    }
    for iface in &telemetry.observed_network_interfaces {
        let lower = iface.to_ascii_lowercase();
        if lower == "ts0" || lower.starts_with("tailscale") {
            return Some(format!(
                "forbidden Tailscale interface '{iface}' observed in Iroh-only cohort"
            ));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn passing_record(canonical: CanonicalCohortAssertion) -> AssertionRecord {
        AssertionRecord {
            message: canonical.id().to_string(),
            kind: canonical.expected_kind(),
            hit_count: 10,
            true_count: 10,
            false_count: 0,
            runs_hit: 3,
            runs_satisfied: 3,
            first_failure_run: None,
            last_failure_details: None,
            guest: "onixos-fleet-cohort".to_string(),
            category: match canonical.expected_kind() {
                AssertionKind::Always => "safety".to_string(),
                _ => "liveness".to_string(),
            },
            identity: None,
            compatibility_id: None,
            must_hit: Some(true),
            catalog_tokens: BTreeSet::new(),
            vm_instances: BTreeSet::from([0, 1, 2]),
            process_instances: BTreeSet::new(),
            fallback_scope: None,
        }
    }

    fn all_passing_telemetry() -> CohortAssertionTelemetry {
        CohortAssertionTelemetry {
            records: CanonicalCohortAssertion::ALL
                .into_iter()
                .map(passing_record)
                .collect(),
            tailscale_fallback_detected: false,
            observed_network_interfaces: vec!["lo".to_string(), "eth0".to_string()],
        }
    }

    #[test]
    fn canonical_assertion_ids_match_contract_order() {
        let ids: Vec<&str> = CanonicalCohortAssertion::ALL
            .into_iter()
            .map(CanonicalCohortAssertion::id)
            .collect();
        assert_eq!(ids.as_slice(), &CANONICAL_ASSERTION_IDS);
    }

    #[test]
    fn passes_when_all_six_canonical_assertions_pass_and_zero_tailscale() {
        let telemetry = all_passing_telemetry();
        let verdict = evaluate_cohort_assertions(&telemetry);
        assert!(verdict.is_pass(), "expected PASS, got {verdict:?}");
        assert_eq!(verdict.evaluated_canonical_count, 6);
        assert!(verdict.missing_assertions.is_empty());
        assert!(verdict.failed_assertions.is_empty());
        assert!(verdict.tailscale_violation.is_none());
    }

    #[test]
    fn fails_when_any_canonical_assertion_is_missing() {
        for missing in CanonicalCohortAssertion::ALL {
            let mut telemetry = all_passing_telemetry();
            telemetry.records.retain(|r| r.message != missing.id());
            let verdict = evaluate_cohort_assertions(&telemetry);
            assert!(!verdict.is_pass(), "must fail when {missing} is missing");
            assert_eq!(verdict.missing_assertions, vec![missing]);
            assert_eq!(verdict.evaluated_canonical_count, 5);
        }
    }

    #[test]
    fn fails_when_any_safety_assertion_has_false_hit() {
        let mut telemetry = all_passing_telemetry();
        let target = telemetry
            .records
            .iter_mut()
            .find(|r| r.message == KILN_RAFT_FENCING_ID)
            .expect("kiln-raft-fencing record");
        target.false_count = 1;
        target.true_count = 9;
        target.first_failure_run = Some(1);

        let verdict = evaluate_cohort_assertions(&telemetry);
        assert!(!verdict.is_pass());
        assert_eq!(verdict.failed_assertions.len(), 1);
        assert_eq!(verdict.failed_assertions[0].assertion_id, KILN_RAFT_FENCING_ID);
    }

    #[test]
    fn fails_when_liveness_assertion_never_satisfied() {
        let mut telemetry = all_passing_telemetry();
        let target = telemetry
            .records
            .iter_mut()
            .find(|r| r.message == IROH_ONLY_LIVENESS_ID)
            .expect("iroh-only-liveness record");
        target.true_count = 0;
        target.false_count = 10;

        let verdict = evaluate_cohort_assertions(&telemetry);
        assert!(!verdict.is_pass());
        assert_eq!(verdict.failed_assertions.len(), 1);
        assert_eq!(
            verdict.failed_assertions[0].assertion_id,
            IROH_ONLY_LIVENESS_ID
        );
    }

    #[test]
    fn fails_when_canonical_assertion_is_unexercised() {
        let mut telemetry = all_passing_telemetry();
        let target = telemetry
            .records
            .iter_mut()
            .find(|r| r.message == GRUB_TRIAL_ROLLBACK_ID)
            .expect("grub-trial-rollback record");
        target.hit_count = 0;
        target.true_count = 0;

        let verdict = evaluate_cohort_assertions(&telemetry);
        assert!(!verdict.is_pass());
        assert_eq!(verdict.failed_assertions.len(), 1);
        assert_eq!(
            verdict.failed_assertions[0].assertion_id,
            GRUB_TRIAL_ROLLBACK_ID
        );
    }

    #[test]
    fn fails_when_tailscale_fallback_or_interface_is_detected() {
        let mut flagged = all_passing_telemetry();
        flagged.tailscale_fallback_detected = true;
        let verdict = evaluate_cohort_assertions(&flagged);
        assert!(!verdict.is_pass());
        assert!(verdict.tailscale_violation.is_some());

        let mut iface = all_passing_telemetry();
        iface
            .observed_network_interfaces
            .push("tailscale0".to_string());
        let verdict_iface = evaluate_cohort_assertions(&iface);
        assert!(!verdict_iface.is_pass());
        assert!(verdict_iface
            .tailscale_violation
            .as_deref()
            .is_some_and(|v| v.contains("tailscale0")));
    }

    #[test]
    fn fails_when_canonical_assertion_has_wrong_kind() {
        let mut telemetry = all_passing_telemetry();
        let target = telemetry
            .records
            .iter_mut()
            .find(|r| r.message == MANTLE_CAS_BLAKE3_CORRUPTION_REJECTION_ID)
            .expect("mantle record");
        target.kind = AssertionKind::Sometimes;

        let verdict = evaluate_cohort_assertions(&telemetry);
        assert!(!verdict.is_pass());
        assert_eq!(verdict.failed_assertions.len(), 1);
        assert_eq!(
            verdict.failed_assertions[0].assertion_id,
            MANTLE_CAS_BLAKE3_CORRUPTION_REJECTION_ID
        );
    }

    #[test]
    fn guest_local_sdk_jsonl_passes_evaluate_cohort_assertions() {
        let jsonl = [
            serde_json::json!({
                "chaoscontrol_event": {
                    "name": "onixos_cohort_transport",
                    "details": {
                        "tailscale_fallback_detected": false,
                        "observed_network_interfaces": ["lo", "eth0"]
                    }
                }
            }),
            serde_json::json!({"antithesis_assert": {"assert_type": "always", "condition": true, "hit": true, "must_hit": true, "message": KILN_RAFT_FENCING_ID}}),
            serde_json::json!({"antithesis_assert": {"assert_type": "always", "condition": true, "hit": true, "must_hit": true, "message": ASPEN_MOLTEN_RAFT_CONSENSUS_SNAPSHOT_ID}}),
            serde_json::json!({"antithesis_assert": {"assert_type": "always", "condition": true, "hit": true, "must_hit": true, "message": GRUB_TRIAL_ROLLBACK_ID}}),
            serde_json::json!({"antithesis_assert": {"assert_type": "sometimes", "condition": true, "hit": true, "must_hit": true, "message": ZERO_DOWNTIME_DRAIN_ID}}),
            serde_json::json!({"antithesis_assert": {"assert_type": "always", "condition": true, "hit": true, "must_hit": true, "message": MANTLE_CAS_BLAKE3_CORRUPTION_REJECTION_ID}}),
            serde_json::json!({"antithesis_assert": {"assert_type": "sometimes", "condition": true, "hit": true, "must_hit": true, "message": IROH_ONLY_LIVENESS_ID}}),
        ]
        .into_iter()
        .map(|v| v.to_string())
        .collect::<Vec<_>>()
        .join("\n");

        let telemetry = CohortAssertionTelemetry::from_local_sdk_jsonl(&jsonl)
            .expect("parse guest local SDK JSONL");
        assert_eq!(telemetry.observed_network_interfaces, vec!["lo", "eth0"]);
        let verdict = evaluate_cohort_assertions(&telemetry);
        assert!(verdict.is_pass(), "expected PASS, got {verdict:?}");
        assert_eq!(verdict.evaluated_canonical_count, 6);
    }
}
