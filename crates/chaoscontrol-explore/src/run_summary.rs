//! Machine-readable exploration run summary (`chaoscontrol.run-summary.v1`).
//!
//! Produced by `chaoscontrol-explore run` for structured downstream consumers
//! such as Lattice DAGs and CI gates. Pure data projection with explicit
//! bounded non-claims.

use std::fmt;

use chaoscontrol_protocol::admission::CatalogValidationStatus;
use serde::{Deserialize, Serialize};

use crate::explorer::{ExplorationReport, ExplorerConfig, FrontierPolicy};
use crate::validated_config::{
    Blake3Digest, GateMode, RunSummarySchemaV1, RUN_SUMMARY_SCHEMA_V1,
};

/// Stable schema identifier for [`RunSummaryV1`].
pub const RUN_SUMMARY_SCHEMA: &str = RUN_SUMMARY_SCHEMA_V1;

/// Explicit bounded non-claims carried by every [`RunSummaryV1`].
pub const RUN_SUMMARY_NON_CLAIMS: [&str; 3] = [
    "Bounded exploration does not prove the absence of bugs outside the explored schedules and fault budgets.",
    "This campaign run summary is not a standalone snapshot-backed replay proof.",
    "Exploration success does not prove production readiness or release eligibility.",
];

/// Terminal outcome classification of an exploration run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunOutcome {
    /// Exploration completed with zero bug findings and satisfied the assertion exercise floor.
    Clean,
    /// Exploration discovered one or more assertion failures (bugs).
    BugsFound,
    /// One or more guest/category groups fell below `--min-assertion-exercise`.
    AssertionFloorFailed,
}

impl RunOutcome {
    /// CLI exit status corresponding to this run outcome.
    #[must_use]
    pub const fn exit_code(self) -> i32 {
        match self {
            Self::Clean => 0,
            Self::BugsFound => 1,
            Self::AssertionFloorFailed => 3,
        }
    }
}

/// Wire-level assertion catalog validation status for `chaoscontrol.run-summary.v1`.
///
/// Serializes in exact `snake_case` (`"pending"`, `"accepted"`,
/// `"legacy_ambiguous"`, `"fatal_conflict"`) to preserve the `v1` wire schema.
///
/// Raw strings cannot be passed where [`AssertionCatalogStatus`] is expected,
/// and matches must be exhaustive:
///
/// ```compile_fail
/// use chaoscontrol_explore::run_summary::AssertionCatalogStatus;
///
/// fn takes_status(_status: AssertionCatalogStatus) {}
/// takes_status("accepted");
/// ```
///
/// ```compile_fail
/// use chaoscontrol_explore::run_summary::AssertionCatalogStatus;
///
/// fn incomplete(status: AssertionCatalogStatus) -> &'static str {
///     match status {
///         AssertionCatalogStatus::Pending => "pending",
///         AssertionCatalogStatus::Accepted => "accepted",
///         AssertionCatalogStatus::LegacyAmbiguous => "legacy_ambiguous",
///     }
/// }
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssertionCatalogStatus {
    /// Assertion catalog admission has not completed.
    Pending,
    /// Strict collision-safe assertion catalog was admitted.
    Accepted,
    /// Legacy assertion catalog with ambiguous identity mapping.
    LegacyAmbiguous,
    /// Fatal conflict detected during catalog admission or report merge.
    FatalConflict,
}

impl AssertionCatalogStatus {
    /// Canonical `v1` wire string representation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Accepted => "accepted",
            Self::LegacyAmbiguous => "legacy_ambiguous",
            Self::FatalConflict => "fatal_conflict",
        }
    }
}

impl fmt::Display for AssertionCatalogStatus {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl From<CatalogValidationStatus> for AssertionCatalogStatus {
    fn from(status: CatalogValidationStatus) -> Self {
        match status {
            CatalogValidationStatus::Pending => Self::Pending,
            CatalogValidationStatus::Accepted => Self::Accepted,
            CatalogValidationStatus::LegacyAmbiguous => Self::LegacyAmbiguous,
            CatalogValidationStatus::FatalConflict => Self::FatalConflict,
        }
    }
}

impl From<AssertionCatalogStatus> for CatalogValidationStatus {
    fn from(status: AssertionCatalogStatus) -> Self {
        match status {
            AssertionCatalogStatus::Pending => Self::Pending,
            AssertionCatalogStatus::Accepted => Self::Accepted,
            AssertionCatalogStatus::LegacyAmbiguous => Self::LegacyAmbiguous,
            AssertionCatalogStatus::FatalConflict => Self::FatalConflict,
        }
    }
}

/// Structured, machine-readable summary of a single `chaoscontrol-explore run`.
///
/// Every protocol-bearing field (`schema`, `outcome`, `assertion_catalog_status`,
/// `frontier_policy`, `exploration_mode`, `kernel_blake3`, `initrd_blake3`) is
/// strongly typed and validated on deserialization while preserving the exact
/// `chaoscontrol.run-summary.v1` JSON wire format.
///
/// Raw unvalidated strings cannot be passed as artifact digests:
///
/// ```compile_fail
/// use chaoscontrol_explore::explorer::{ExplorationReport, ExplorerConfig};
/// use chaoscontrol_explore::run_summary::RunSummaryV1;
///
/// fn build(report: &ExplorationReport, config: &ExplorerConfig) -> RunSummaryV1 {
///     RunSummaryV1::from_exploration(report, config, 0, 0, "not-a-digest".to_string(), None)
/// }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunSummaryV1 {
    pub schema: RunSummarySchemaV1,
    pub outcome: RunOutcome,
    pub exit_code: i32,
    pub seed: u64,
    pub num_vms: usize,
    pub rounds_completed: u64,
    pub total_branches: u64,
    pub total_edges: usize,
    pub bugs_found: usize,
    pub distinct_failing_assertions: usize,
    pub liveness_gaps_count: usize,
    pub assertion_catalog_status: AssertionCatalogStatus,
    pub collision_safe_assertion_evidence: bool,
    pub assertions_total: usize,
    pub assertions_passed: usize,
    pub assertions_failed: usize,
    pub assertions_unexercised: usize,
    pub min_assertion_exercise: usize,
    pub assertion_floor_failures: usize,
    pub frontier_policy: FrontierPolicy,
    pub random_faults: bool,
    pub exploration_mode: GateMode,
    pub kernel_blake3: Blake3Digest,
    pub initrd_blake3: Option<Blake3Digest>,
    pub non_claims: Vec<String>,
}

impl RunSummaryV1 {
    /// Build a [`RunSummaryV1`] from a completed [`ExplorationReport`] and its
    /// configuration and precomputed floor-failure count / validated artifact digests.
    #[must_use]
    pub fn from_exploration(
        report: &ExplorationReport,
        config: &ExplorerConfig,
        min_assertion_exercise: usize,
        assertion_floor_failures: usize,
        kernel_blake3: Blake3Digest,
        initrd_blake3: Option<Blake3Digest>,
    ) -> Self {
        let outcome = if assertion_floor_failures > 0 {
            RunOutcome::AssertionFloorFailed
        } else if !report.bugs.is_empty() {
            RunOutcome::BugsFound
        } else {
            RunOutcome::Clean
        };

        Self {
            schema: RunSummarySchemaV1::INSTANCE,
            outcome,
            exit_code: outcome.exit_code(),
            seed: config.seed,
            num_vms: config.num_vms,
            rounds_completed: report.rounds,
            total_branches: report.total_branches,
            total_edges: report.total_edges,
            bugs_found: report.bugs.len(),
            distinct_failing_assertions: report.distinct_failing_assertions,
            liveness_gaps_count: report.campaign_liveness_gaps.len(),
            assertion_catalog_status: AssertionCatalogStatus::from(report.assertion_catalog_status),
            collision_safe_assertion_evidence: report.collision_safe_assertion_evidence,
            assertions_total: report.assertion_stats.catalog_size,
            assertions_passed: report.assertion_stats.passed,
            assertions_failed: report.assertion_stats.failed,
            assertions_unexercised: report.assertion_stats.unexercised,
            min_assertion_exercise,
            assertion_floor_failures,
            frontier_policy: report.frontier_policy,
            random_faults: config.random_faults,
            exploration_mode: GateMode::from(config.exploration_mode),
            kernel_blake3,
            initrd_blake3,
            non_claims: RUN_SUMMARY_NON_CLAIMS
                .iter()
                .map(|claim| (*claim).to_string())
                .collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::corpus::BugReport;
    use crate::coverage::CoverageStats;
    use crate::explorer::{AssertionStats, ExplorationMode, FrontierPolicy};
    use chaoscontrol_fault::schedule::FaultSchedule;

    fn sample_digest(ch: char) -> Blake3Digest {
        Blake3Digest::parse(&format!("b3:{}", ch.to_string().repeat(64)))
            .expect("valid test digest")
    }

    fn sample_config() -> ExplorerConfig {
        ExplorerConfig {
            num_vms: 2,
            seed: 42,
            exploration_mode: ExplorationMode::Hybrid,
            frontier_policy: FrontierPolicy::Campaign,
            random_faults: true,
            ..ExplorerConfig::default()
        }
    }

    fn sample_report() -> ExplorationReport {
        ExplorationReport {
            rounds: 5,
            total_branches: 40,
            failed_branches: 0,
            total_edges: 128,
            bugs: Vec::new(),
            corpus_size: 4,
            coverage_stats: CoverageStats {
                total_edges: 128,
                total_runs: 40,
                edges_per_run_avg: 3.2,
            },
            network_stats: Default::default(),
            assertion_stats: AssertionStats {
                catalog_size: 10,
                passed: 8,
                failed: 0,
                unexercised: 2,
            },
            assertion_details: Vec::new(),
            guidance: Vec::new(),
            assertion_catalog_status: CatalogValidationStatus::Accepted,
            collision_safe_assertion_evidence: true,
            assertion_identity_conflicts: Vec::new(),
            campaign_liveness_gaps: Vec::new(),
            distinct_failing_assertions: 0,
            round_history: Vec::new(),
            wall_clock_seconds: 1.5,
            branches_per_second: 26.6,
            edges_per_second: 85.3,
            scenario_config: None,
            scenario_summary: None,
            frontier_policy: FrontierPolicy::Campaign,
            release_eligible: true,
            stop: None,
        }
    }

    fn sample_bug(id: u64) -> BugReport {
        BugReport {
            bug_id: id,
            assertion_id: 7,
            assertion_identity: crate::test_support::assertion_identity(7),
            fallback_scope: None,
            process_instances: Default::default(),
            marker_context: None,
            assertion_location: "invariant holds".to_string(),
            schedule: FaultSchedule::new(),
            snapshot: None,
            tick: 500,
            replay_parent_depth: 0,
            replay_parent_snapshot_ref: None,
            dedup_key: 1,
            schedule_variant: None,
            scenario_config: None,
            scenario_summary: None,
            random_faults: true,
        }
    }

    #[test]
    fn clean_outcome_round_trips_and_matches_exact_v1_wire_format() {
        let config = sample_config();
        let report = sample_report();
        let kernel_digest = sample_digest('a');
        let initrd_digest = Some(sample_digest('b'));

        let summary = RunSummaryV1::from_exploration(
            &report,
            &config,
            3,
            0,
            kernel_digest.clone(),
            initrd_digest.clone(),
        );

        assert_eq!(summary.schema, RunSummarySchemaV1::INSTANCE);
        assert_eq!(summary.schema.as_str(), RUN_SUMMARY_SCHEMA);
        assert_eq!(summary.outcome, RunOutcome::Clean);
        assert_eq!(summary.exit_code, 0);
        assert_eq!(summary.seed, 42);
        assert_eq!(summary.num_vms, 2);
        assert_eq!(summary.rounds_completed, 5);
        assert_eq!(summary.total_branches, 40);
        assert_eq!(summary.total_edges, 128);
        assert_eq!(summary.bugs_found, 0);
        assert_eq!(summary.distinct_failing_assertions, 0);
        assert_eq!(summary.liveness_gaps_count, 0);
        assert_eq!(
            summary.assertion_catalog_status,
            AssertionCatalogStatus::Accepted
        );
        assert!(summary.collision_safe_assertion_evidence);
        assert_eq!(summary.assertions_total, 10);
        assert_eq!(summary.assertions_passed, 8);
        assert_eq!(summary.assertions_failed, 0);
        assert_eq!(summary.assertions_unexercised, 2);
        assert_eq!(summary.min_assertion_exercise, 3);
        assert_eq!(summary.assertion_floor_failures, 0);
        assert_eq!(summary.frontier_policy, FrontierPolicy::Campaign);
        assert!(summary.random_faults);
        assert_eq!(summary.exploration_mode, GateMode::Hybrid);
        assert_eq!(summary.kernel_blake3, kernel_digest);
        assert_eq!(summary.initrd_blake3, initrd_digest);
        assert_eq!(summary.non_claims.len(), 3);

        let json = serde_json::to_string_pretty(&summary).expect("serialize summary");
        let parsed: RunSummaryV1 = serde_json::from_str(&json).expect("deserialize summary");
        assert_eq!(parsed, summary);

        let value: serde_json::Value = serde_json::from_str(&json).expect("parse json value");
        assert_eq!(value["schema"], "chaoscontrol.run-summary.v1");
        assert_eq!(value["outcome"], "clean");
        assert_eq!(value["exit_code"], 0);
        assert_eq!(value["assertion_catalog_status"], "accepted");
        assert_eq!(value["frontier_policy"], "campaign");
        assert_eq!(value["exploration_mode"], "hybrid");
        assert_eq!(value["kernel_blake3"], format!("b3:{}", "a".repeat(64)));
        assert_eq!(value["initrd_blake3"], format!("b3:{}", "b".repeat(64)));
    }

    #[test]
    fn bugs_found_outcome_sets_exit_code_1() {
        let config = sample_config();
        let mut report = sample_report();
        report.bugs.push(sample_bug(0));
        report.distinct_failing_assertions = 1;
        report.assertion_stats.failed = 1;
        report.assertion_catalog_status = CatalogValidationStatus::LegacyAmbiguous;
        report.collision_safe_assertion_evidence = false;

        let summary = RunSummaryV1::from_exploration(
            &report,
            &config,
            0,
            0,
            sample_digest('c'),
            None,
        );

        assert_eq!(summary.outcome, RunOutcome::BugsFound);
        assert_eq!(summary.exit_code, 1);
        assert_eq!(summary.bugs_found, 1);
        assert_eq!(summary.distinct_failing_assertions, 1);
        assert_eq!(
            summary.assertion_catalog_status,
            AssertionCatalogStatus::LegacyAmbiguous
        );
        assert!(!summary.collision_safe_assertion_evidence);
        assert_eq!(summary.initrd_blake3, None);

        let json = serde_json::to_string(&summary).expect("serialize");
        let value: serde_json::Value = serde_json::from_str(&json).expect("parse");
        assert_eq!(value["outcome"], "bugs_found");
        assert_eq!(value["assertion_catalog_status"], "legacy_ambiguous");
        assert!(value["initrd_blake3"].is_null());
    }

    #[test]
    fn assertion_floor_failure_takes_precedence_with_exit_code_3() {
        let config = sample_config();
        let mut report = sample_report();
        report.bugs.push(sample_bug(0));
        report.assertion_catalog_status = CatalogValidationStatus::FatalConflict;

        let summary = RunSummaryV1::from_exploration(
            &report,
            &config,
            5,
            2,
            sample_digest('d'),
            None,
        );

        assert_eq!(summary.outcome, RunOutcome::AssertionFloorFailed);
        assert_eq!(summary.exit_code, 3);
        assert_eq!(summary.min_assertion_exercise, 5);
        assert_eq!(summary.assertion_floor_failures, 2);
        assert_eq!(
            summary.assertion_catalog_status,
            AssertionCatalogStatus::FatalConflict
        );

        let json = serde_json::to_string(&summary).expect("serialize");
        let value: serde_json::Value = serde_json::from_str(&json).expect("parse");
        assert_eq!(value["outcome"], "assertion_floor_failed");
        assert_eq!(value["exit_code"], 3);
        assert_eq!(value["assertion_catalog_status"], "fatal_conflict");
    }

    #[test]
    fn all_catalog_statuses_and_exploration_modes_match_v1_wire_spellings() {
        for (proto, wire) in [
            (CatalogValidationStatus::Pending, "pending"),
            (CatalogValidationStatus::Accepted, "accepted"),
            (
                CatalogValidationStatus::LegacyAmbiguous,
                "legacy_ambiguous",
            ),
            (CatalogValidationStatus::FatalConflict, "fatal_conflict"),
        ] {
            let status = AssertionCatalogStatus::from(proto);
            assert_eq!(status.as_str(), wire);
            assert_eq!(CatalogValidationStatus::from(status), proto);
            let encoded = serde_json::to_string(&status).expect("encode status");
            assert_eq!(encoded, format!("\"{wire}\""));
            assert_eq!(
                serde_json::from_str::<AssertionCatalogStatus>(&encoded).expect("decode status"),
                status
            );
        }

        for (mode, wire) in [
            (ExplorationMode::FaultSchedule, "fault-schedule"),
            (ExplorationMode::InputTree, "input-tree"),
            (ExplorationMode::Hybrid, "hybrid"),
        ] {
            let mut config = sample_config();
            config.exploration_mode = mode;
            let summary = RunSummaryV1::from_exploration(
                &sample_report(),
                &config,
                0,
                0,
                sample_digest('f'),
                None,
            );
            let value = serde_json::to_value(&summary).expect("to_value");
            assert_eq!(value["exploration_mode"], wire);
            let decoded: RunSummaryV1 = serde_json::from_value(value).expect("from_value");
            assert_eq!(decoded.exploration_mode, GateMode::from(mode));
        }
    }

    #[test]
    fn forged_schema_digests_status_mode_policy_and_unknown_fields_are_rejected() {
        let summary = RunSummaryV1::from_exploration(
            &sample_report(),
            &sample_config(),
            0,
            0,
            sample_digest('e'),
            Some(sample_digest('f')),
        );
        let base = serde_json::to_value(&summary).expect("to_value");

        let forged_cases: [(&str, serde_json::Value); 12] = [
            ("schema", serde_json::json!("chaoscontrol.run-summary.v2")),
            ("schema", serde_json::json!("")),
            ("outcome", serde_json::json!("passed")),
            (
                "assertion_catalog_status",
                serde_json::json!("legacy-ambiguous"),
            ),
            ("assertion_catalog_status", serde_json::json!("unknown")),
            ("frontier_policy", serde_json::json!("legacy")),
            ("exploration_mode", serde_json::json!("random")),
            ("kernel_blake3", serde_json::json!("sha256:0000")),
            ("kernel_blake3", serde_json::json!("e".repeat(64))),
            (
                "kernel_blake3",
                serde_json::json!(format!("b3:{}", "E".repeat(64))),
            ),
            ("initrd_blake3", serde_json::json!("b3:short")),
            ("unexpected", serde_json::json!(true)),
        ];

        for (field, forged_value) in forged_cases {
            let mut mutated = base.clone();
            mutated
                .as_object_mut()
                .expect("object")
                .insert(field.to_string(), forged_value.clone());
            assert!(
                serde_json::from_value::<RunSummaryV1>(mutated).is_err(),
                "forged {field}={forged_value} must be rejected on deserialize"
            );
        }
    }
}
