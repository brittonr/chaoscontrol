//! Replay and candidate verdicts for retained guest cohorts (#14, #19).
//!
//! A replay restores a retained bundle's setup checkpoint in a fresh process
//! and runs the same bounded run phase again. It reproduces the bundle when
//! it re-derives the same observation stream (every envelope field except the
//! VMM-bound `scheduler_ref`), the same producer drains and the same outcome.
//! Only a reproduced run whose outcome is a safety failure is a reproduced
//! finding (`snapshot_backed_reproduced`); a reproduced run without a finding
//! is `no_bug_found`.
//!
//! A candidate is a newly bound run (new execution identity) under the same
//! protocol profile, workload profile and fault schedule as a retained
//! finding. It is still broken when it fails with every violation class of the
//! finding, repaired when it passes after every scheduled fault was reached,
//! and inconclusive otherwise. Pure comparison; the shell reads the files.
// r[impl chaoscontrol.molten_cohort.campaigns]

use chaoscontrol_replay_evidence_core::dto::ReplayClass;
use chaoscontrol_smr::observation::{Drain, ProtocolObservation};
use chaoscontrol_smr::{SafetyVerdict, SafetyViolationClass};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub const REPLAY_VERDICT_SCHEMA: &str = "chaoscontrol.guest-cohort-replay-verdict.v1";
pub const CANDIDATE_VERDICT_SCHEMA: &str = "chaoscontrol.guest-cohort-candidate-verdict.v1";

/// What the intake made of one retained run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Outcome {
    /// A bundle was exported with this safety verdict and violation classes.
    Verdict {
        verdict: SafetyVerdict,
        violations: BTreeSet<ViolationKey>,
    },
    /// Export rejected the run with this intake error class.
    Rejected { class: String },
}

/// One violation's identity: class and replica. The command index is left
/// out on purpose: it is a coordinate of one execution, not of the defect.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ViolationKey {
    pub class: SafetyViolationClass,
    pub replica_id: Option<String>,
}

impl Outcome {
    fn finding(&self) -> bool {
        matches!(
            self,
            Self::Verdict {
                verdict: SafetyVerdict::Fail,
                ..
            }
        )
    }
}

/// The retained facts of one run that a replay must re-derive.
pub struct RunFacts<'a> {
    pub observations: &'a [ProtocolObservation],
    pub drains: &'a [Drain],
    pub outcome: &'a Outcome,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplayComparison {
    pub replay_class: ReplayClass,
    pub observations_compared: usize,
    /// Whether the VMM-bound scheduler positions also matched. Informational:
    /// with a host-advancing guest TSC they are not expected to.
    pub scheduler_refs_equal: bool,
    pub first_divergence: Option<String>,
}

/// Every envelope field except the VMM-bound scheduler position.
fn semantic_key(observation: &ProtocolObservation) -> impl PartialEq + '_ {
    (
        (
            &observation.schema,
            &observation.profile_ref,
            &observation.protocol_ref,
            &observation.projection_schema_ref,
            &observation.participant_ref,
            &observation.producer_ref,
        ),
        observation.guest_id,
        observation.generation,
        observation.source_sequence,
        (
            &observation.transition_class_ref,
            &observation.boundary_ref,
            &observation.projection_ref,
            &observation.projection,
        ),
        observation.dropped,
    )
}

/// Observations ordered per participant stream, as the cohort assembles them.
fn ordered(observations: &[ProtocolObservation]) -> Vec<&ProtocolObservation> {
    let mut ordered: Vec<_> = observations.iter().collect();
    ordered.sort_by(|a, b| {
        (a.guest_id, a.generation, a.source_sequence).cmp(&(
            b.guest_id,
            b.generation,
            b.source_sequence,
        ))
    });
    ordered
}

fn ordered_drains(drains: &[Drain]) -> Vec<&Drain> {
    let mut ordered: Vec<_> = drains.iter().collect();
    ordered.sort_by(|a, b| {
        (&a.participant_ref, a.generation, a.last_sequence).cmp(&(
            &b.participant_ref,
            b.generation,
            b.last_sequence,
        ))
    });
    ordered
}

fn first_observation_divergence(
    original: &[&ProtocolObservation],
    replayed: &[&ProtocolObservation],
) -> Option<String> {
    for (index, (left, right)) in original.iter().zip(replayed).enumerate() {
        if semantic_key(left) != semantic_key(right) {
            return Some(format!(
                "observation {index}: guest {} sequence {} differs from replayed guest {} sequence {}",
                left.guest_id, left.source_sequence, right.guest_id, right.source_sequence
            ));
        }
    }
    (original.len() != replayed.len()).then(|| {
        format!(
            "observation count: retained {} replayed {}",
            original.len(),
            replayed.len()
        )
    })
}

/// Compare a retained run with its replay.
pub fn compare_replay(original: &RunFacts<'_>, replayed: &RunFacts<'_>) -> ReplayComparison {
    let left = ordered(original.observations);
    let right = ordered(replayed.observations);
    let observations = first_observation_divergence(&left, &right);
    let drains = (ordered_drains(original.drains) != ordered_drains(replayed.drains))
        .then(|| "producer drains differ".to_string());
    let outcome = (original.outcome != replayed.outcome).then(|| {
        format!(
            "outcome: retained {:?} replayed {:?}",
            original.outcome, replayed.outcome
        )
    });
    let first_divergence = observations.or(drains).or(outcome);
    let replay_class = match (&first_divergence, original.outcome.finding()) {
        (Some(_), _) => ReplayClass::SnapshotBackedNotReproduced,
        (None, true) => ReplayClass::SnapshotBackedReproduced,
        (None, false) => ReplayClass::NoBugFound,
    };
    ReplayComparison {
        replay_class,
        observations_compared: left.len().min(right.len()),
        scheduler_refs_equal: left.len() == right.len()
            && left
                .iter()
                .zip(&right)
                .all(|(a, b)| a.scheduler_ref == b.scheduler_ref),
        first_divergence,
    }
}

/// The retained facts of one campaign that a candidate judgement reads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CampaignFacts {
    /// Bundle execution identity; `None` when export rejected the run.
    pub execution_ref: Option<String>,
    pub profile_ref: Option<String>,
    pub workload_profile_ref: Option<String>,
    pub fault_schedule_ref: Option<String>,
    pub outcome: Outcome,
    /// Every scheduled engine fault was applied and every process fault queued.
    pub faults_reached: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CandidateClass {
    StillBroken,
    Repaired,
    Inconclusive,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CandidateJudgement {
    pub class: CandidateClass,
    pub reason: String,
}

fn judgement(class: CandidateClass, reason: impl Into<String>) -> CandidateJudgement {
    CandidateJudgement {
        class,
        reason: reason.into(),
    }
}

/// Judge a newly bound candidate run against a retained finding.
pub fn judge_candidate(finding: &CampaignFacts, candidate: &CampaignFacts) -> CandidateJudgement {
    let Outcome::Verdict {
        verdict: SafetyVerdict::Fail,
        violations: finding_violations,
    } = &finding.outcome
    else {
        return judgement(
            CandidateClass::Inconclusive,
            "the retained run is not a safety finding",
        );
    };
    if finding.execution_ref.is_none() {
        return judgement(CandidateClass::Inconclusive, "the finding has no bundle");
    }
    if candidate.execution_ref.is_none() {
        return judgement(
            CandidateClass::Inconclusive,
            format!("the candidate was not exported: {:?}", candidate.outcome),
        );
    }
    if candidate.execution_ref == finding.execution_ref {
        return judgement(
            CandidateClass::Inconclusive,
            "the candidate is not a newly bound run",
        );
    }
    if candidate.profile_ref != finding.profile_ref
        || candidate.workload_profile_ref != finding.workload_profile_ref
        || candidate.fault_schedule_ref != finding.fault_schedule_ref
    {
        return judgement(
            CandidateClass::Inconclusive,
            "the candidate ran under different protocol, workload or fault conditions",
        );
    }
    match &candidate.outcome {
        Outcome::Verdict {
            verdict: SafetyVerdict::Fail,
            violations,
        } if violations.is_superset(finding_violations) => judgement(
            CandidateClass::StillBroken,
            "the candidate fails with every violation of the finding",
        ),
        Outcome::Verdict {
            verdict: SafetyVerdict::Pass,
            ..
        } if candidate.faults_reached => judgement(
            CandidateClass::Repaired,
            "the candidate passes after every scheduled fault was reached",
        ),
        Outcome::Verdict {
            verdict: SafetyVerdict::Pass,
            ..
        } => judgement(
            CandidateClass::Inconclusive,
            "the candidate passed without reaching every scheduled fault",
        ),
        Outcome::Verdict { .. } => judgement(
            CandidateClass::Inconclusive,
            "the candidate fails with a different violation identity",
        ),
        Outcome::Rejected { class } => judgement(
            CandidateClass::Inconclusive,
            format!("the candidate run was rejected as {class}"),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn observation(guest_id: u32, sequence: u64, projection: &str) -> ProtocolObservation {
        ProtocolObservation {
            schema: "chaoscontrol.protocol-observation.v1".into(),
            profile_ref: "blake3:profile".into(),
            protocol_ref: "blake3:protocol".into(),
            projection_schema_ref: "blake3:schema".into(),
            participant_ref: format!("blake3:participant-{guest_id}"),
            producer_ref: format!("blake3:producer-{guest_id}"),
            guest_id,
            generation: 1,
            source_sequence: sequence,
            transition_class_ref: "blake3:transition".into(),
            boundary_ref: "blake3:boundary".into(),
            projection_ref: format!("blake3:{projection}"),
            projection: Some(projection.as_bytes().to_vec()),
            scheduler_ref: format!("blake3:position-{guest_id}-{sequence}"),
            dropped: 0,
        }
    }

    fn drain(guest_id: u32, last_sequence: u64, final_drain: bool) -> Drain {
        Drain {
            participant_ref: format!("blake3:participant-{guest_id}"),
            producer_ref: format!("blake3:producer-{guest_id}"),
            generation: 1,
            last_sequence,
            dropped: 0,
            final_drain,
        }
    }

    fn fail(class: SafetyViolationClass) -> Outcome {
        Outcome::Verdict {
            verdict: SafetyVerdict::Fail,
            violations: [ViolationKey {
                class,
                replica_id: Some("participant-1".into()),
            }]
            .into(),
        }
    }

    fn pass() -> Outcome {
        Outcome::Verdict {
            verdict: SafetyVerdict::Pass,
            violations: BTreeSet::new(),
        }
    }

    fn stream() -> Vec<ProtocolObservation> {
        vec![
            observation(0, 1, "a"),
            observation(1, 1, "a"),
            observation(0, 2, "b"),
            observation(1, 2, "b"),
        ]
    }

    #[test]
    fn replay_reproduces_a_finding_regardless_of_order_and_scheduler_positions() {
        let original = stream();
        let mut replayed: Vec<_> = stream().into_iter().rev().collect();
        for record in &mut replayed {
            record.scheduler_ref = "blake3:other-position".into();
        }
        let drains = [drain(0, 2, true), drain(1, 2, true)];
        let outcome = fail(SafetyViolationClass::Rollback);
        let comparison = compare_replay(
            &RunFacts {
                observations: &original,
                drains: &drains,
                outcome: &outcome,
            },
            &RunFacts {
                observations: &replayed,
                drains: &drains,
                outcome: &outcome,
            },
        );
        assert_eq!(
            comparison.replay_class,
            ReplayClass::SnapshotBackedReproduced
        );
        assert!(!comparison.scheduler_refs_equal);
        assert_eq!(comparison.first_divergence, None);
    }

    #[test]
    fn a_reproduced_passing_run_is_not_a_finding() {
        let original = stream();
        let drains = [drain(0, 2, true)];
        let outcome = pass();
        let facts = RunFacts {
            observations: &original,
            drains: &drains,
            outcome: &outcome,
        };
        let comparison = compare_replay(&facts, &facts);
        assert_eq!(comparison.replay_class, ReplayClass::NoBugFound);
        assert!(comparison.scheduler_refs_equal);
    }

    #[test]
    fn changed_projection_missing_record_drain_or_outcome_is_not_reproduced() {
        let original = stream();
        let drains = [drain(0, 2, true), drain(1, 2, true)];
        let outcome = fail(SafetyViolationClass::Rollback);
        let retained = RunFacts {
            observations: &original,
            drains: &drains,
            outcome: &outcome,
        };

        let mut changed = stream();
        changed[3] = observation(1, 2, "c");
        let missing = &original[..3];
        let other_drains = [drain(0, 2, true), drain(1, 2, false)];
        let other_outcome = fail(SafetyViolationClass::Divergence);
        for replayed in [
            RunFacts {
                observations: &changed,
                drains: &drains,
                outcome: &outcome,
            },
            RunFacts {
                observations: missing,
                drains: &drains,
                outcome: &outcome,
            },
            RunFacts {
                observations: &original,
                drains: &other_drains,
                outcome: &outcome,
            },
            RunFacts {
                observations: &original,
                drains: &drains,
                outcome: &other_outcome,
            },
        ] {
            let comparison = compare_replay(&retained, &replayed);
            assert_eq!(
                comparison.replay_class,
                ReplayClass::SnapshotBackedNotReproduced
            );
            assert!(comparison.first_divergence.is_some());
        }
    }

    fn facts(execution: &str, outcome: Outcome, faults_reached: bool) -> CampaignFacts {
        CampaignFacts {
            execution_ref: Some(execution.into()),
            profile_ref: Some("blake3:profile".into()),
            workload_profile_ref: Some("blake3:workload".into()),
            fault_schedule_ref: Some("blake3:schedule".into()),
            outcome,
            faults_reached,
        }
    }

    #[test]
    fn candidates_are_still_broken_repaired_or_inconclusive() {
        let finding = facts("blake3:a", fail(SafetyViolationClass::Rollback), true);
        let broken = facts("blake3:b", fail(SafetyViolationClass::Rollback), true);
        assert_eq!(
            judge_candidate(&finding, &broken).class,
            CandidateClass::StillBroken
        );
        let repaired = facts("blake3:c", pass(), true);
        assert_eq!(
            judge_candidate(&finding, &repaired).class,
            CandidateClass::Repaired
        );

        let unreached = facts("blake3:d", pass(), false);
        let same_run = facts("blake3:a", pass(), true);
        let other_failure = facts("blake3:e", fail(SafetyViolationClass::Divergence), true);
        let mut other_schedule = facts("blake3:f", pass(), true);
        other_schedule.fault_schedule_ref = Some("blake3:other".into());
        let mut rejected = facts("blake3:g", pass(), true);
        rejected.execution_ref = None;
        rejected.outcome = Outcome::Rejected {
            class: "incomplete".into(),
        };
        for candidate in [unreached, same_run, other_failure, other_schedule, rejected] {
            assert_eq!(
                judge_candidate(&finding, &candidate).class,
                CandidateClass::Inconclusive,
                "{candidate:?}"
            );
        }
        let not_a_finding = facts("blake3:a", pass(), true);
        assert_eq!(
            judge_candidate(&not_a_finding, &broken).class,
            CandidateClass::Inconclusive
        );
    }
}
