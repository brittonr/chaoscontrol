// r[verify chaoscontrol.molten_cohort.intake]
// r[verify chaoscontrol.molten_cohort.experimental_trust]
// r[verify chaoscontrol.molten_cohort.validation]
use super::*;
use crate::observation::{
    projection_ref, Bounds, MarkerPolicy, Participant, PROFILE_SCHEMA, SCHEMA,
};
use crate::{
    admit_profile, chain_transition, ChainObservation, LivenessProfile, ObservationMode,
    SmrWorkloadProfile, WorkloadBounds,
};

const GUESTS: u32 = 3;

fn reference(label: &str) -> String {
    projection_ref(label.as_bytes())
}

fn profile() -> ProtocolProfile {
    ProtocolProfile {
        schema: PROFILE_SCHEMA.into(),
        protocol_ref: reference("protocol"),
        projection_schema_ref: reference("chain-json"),
        boundary_schema_ref: reference("command-index"),
        oracle_adapter_ref: reference("adapter"),
        independent_oracle_ref: reference("independent"),
        novelty_selection_ref: reference("projection-refs"),
        marker_policy: MarkerPolicy::Disabled,
        participants: (0..GUESTS)
            .map(|guest_id| Participant {
                participant_ref: reference(&format!("participant-{guest_id}")),
                producer_ref: reference(&format!("producer-{guest_id}")),
                guest_id,
                generation: 1,
            })
            .collect(),
        bounds: Bounds {
            records: 16,
            record_bytes: 4096,
            total_bytes: 65536,
            boundaries: 4,
            cohort_backlog: 4,
            oracle_work: 16,
        },
        non_claims: NON_CLAIMS.iter().map(|s| s.to_string()).collect(),
    }
}

fn plan() -> SmrWorkloadPlan {
    admit_profile(&SmrWorkloadProfile {
        schema: crate::PROFILE_SCHEMA.into(),
        profile_id: "molten-cohort-fixture".into(),
        initial_state_ref: reference("empty-state"),
        observation_mode: ObservationMode::Lossless,
        bounds: WorkloadBounds {
            maximum_commands: 4,
            maximum_command_bytes: 128,
            maximum_clients: 1,
            maximum_concurrency: 1,
            maximum_virtual_progress: 100,
            maximum_trace_events: 16,
            maximum_fault_actions: 4,
            maximum_replay_events: 32,
            maximum_evidence_bytes: 65536,
            maximum_reduction_attempts: 8,
        },
        liveness: LivenessProfile {
            profile_id: "stable".into(),
            required_progress: 1,
            virtual_progress_horizon: 20,
        },
    })
    .unwrap()
}

fn record(
    profile: &ProtocolProfile,
    plan: &SmrWorkloadPlan,
    participant: &Participant,
    state: &str,
) -> ProtocolObservation {
    let observation = ChainObservation {
        event_sequence: 1,
        profile_ref: plan.profile_ref.clone(),
        replica_id: participant.participant_ref[7..].into(),
        command_index: 1,
        prior_digest: plan.genesis_digest.clone(),
        digest: chain_transition(&plan.profile_ref, 1, &plan.genesis_digest, b"put k v").unwrap(),
        application_state_ref: reference(state),
    };
    let bytes = serde_json::to_vec(&observation).unwrap();
    ProtocolObservation {
        schema: SCHEMA.into(),
        profile_ref: profile.admit().unwrap(),
        protocol_ref: profile.protocol_ref.clone(),
        projection_schema_ref: profile.projection_schema_ref.clone(),
        participant_ref: participant.participant_ref.clone(),
        producer_ref: participant.producer_ref.clone(),
        guest_id: participant.guest_id,
        generation: participant.generation,
        source_sequence: 1,
        transition_class_ref: reference("committed-apply"),
        boundary_ref: reference("command-index:1"),
        projection_ref: projection_ref(&bytes),
        projection: Some(bytes),
        scheduler_ref: reference(&format!("scheduler-{}", participant.guest_id)),
        dropped: 0,
    }
}

struct Fixture {
    profile: ProtocolProfile,
    plan: SmrWorkloadPlan,
    sources: Vec<GuestSource>,
    observations: Vec<ProtocolObservation>,
    drains: Vec<Drain>,
    artifacts: Vec<RetainedArtifact>,
    measured: Vec<MeasuredArtifact>,
    trust: ExperimentalTrust,
}

impl Fixture {
    fn new() -> Self {
        let profile = profile();
        let plan = plan();
        let observations = profile
            .participants
            .iter()
            .map(|p| record(&profile, &plan, p, "state-1"))
            .collect();
        let drains = profile
            .participants
            .iter()
            .map(|p| Drain {
                participant_ref: p.participant_ref.clone(),
                producer_ref: p.producer_ref.clone(),
                generation: p.generation,
                last_sequence: 1,
                dropped: 0,
                final_drain: true,
            })
            .collect();
        let sources: Vec<GuestSource> = (0..GUESTS)
            .map(|guest_id| GuestSource {
                guest_id,
                executable_ref: reference("molten-guest-node"),
                source_revision_ref: reference("aspen-revision"),
                adapter_ref: reference("chaoscontrol-molten-cohort-guest"),
                launch_contract_ref: reference("chaoscontrol.molten-cohort-guest.v1"),
            })
            .collect();
        let artifacts: Vec<RetainedArtifact> = [
            ("kernel", "vmlinux", "/nix/store/k/vmlinux"),
            ("initrd", "initrd", "/nix/store/i/initrd"),
            ("disk-image", "disk", "/nix/store/d/disk"),
            ("run-config", "run-config.json", "run-config.json"),
            ("observations", "observations.json", "observations.json"),
            ("drains", "drains.json", "drains.json"),
            ("serial", "serial-vm-0.log", "serial/vm-0.log"),
        ]
        .iter()
        .map(|(role, name, location)| RetainedArtifact {
            role: role.to_string(),
            name: name.to_string(),
            digest: artifact_digest(&blake3::hash(name.as_bytes())),
            bytes: name.len() as u64,
            location: location.to_string(),
        })
        .collect();
        let measured = artifacts
            .iter()
            .map(|a| MeasuredArtifact {
                name: a.name.clone(),
                digest: a.digest.clone(),
                bytes: a.bytes,
            })
            .collect();
        let trust = ExperimentalTrust {
            schema: TRUST_SCHEMA.into(),
            campaign_id: "molten-cohort-fixture-1".into(),
            key_class: EXPERIMENTAL_KEY_CLASS.into(),
            public_key: "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIFixtureKeyOnly".into(),
            signature_namespace: SIGNATURE_NAMESPACE.into(),
            sources_ref: sources_ref(&sources).unwrap(),
            non_claims: TRUST_NON_CLAIMS.iter().map(|s| s.to_string()).collect(),
        };
        Self {
            profile,
            plan,
            sources,
            observations,
            drains,
            artifacts,
            measured,
            trust,
        }
    }

    fn inputs(&self) -> BundleInputs<'_> {
        BundleInputs {
            profile: &self.profile,
            boundary_ref: "",
            plan: &self.plan,
            sources: self.sources.clone(),
            observations: self.observations.clone(),
            drains: self.drains.clone(),
            artifacts: &self.artifacts,
            measured: &self.measured,
            trust: &self.trust,
        }
    }

    fn build(&self) -> SmrResult<(GuestExecutionBundle, GuestHistory)> {
        let boundary = reference("command-index:1");
        build_bundle(BundleInputs {
            boundary_ref: &boundary,
            ..self.inputs()
        })
    }
}

#[test]
fn measured_three_guest_run_becomes_a_bounded_guest_execution_bundle() {
    let fixture = Fixture::new();
    let (bundle, history) = fixture.build().unwrap();
    assert_eq!(bundle.verdict, SafetyVerdict::Pass);
    assert_eq!(bundle.claim, BUNDLE_CLAIM);
    assert_eq!(bundle.evidence_class, EvidenceClass::GuestExecution);
    assert_eq!(history.execution_ref, bundle.execution_ref);
    for claim in [
        "production-trust",
        "snapshot-backed-replay",
        "linearizability",
    ] {
        assert!(bundle.non_claims.iter().any(|c| c == claim), "{claim}");
    }
    let boundary = reference("command-index:1");
    verify_bundle(
        &bundle,
        BundleInputs {
            boundary_ref: &boundary,
            ..fixture.inputs()
        },
    )
    .unwrap();
    for promoted in ["snapshot_backed_reproduced", "production-readiness"] {
        assert!(validate_claim(bundle.evidence_class, promoted).is_err());
    }
}

#[test]
fn relocation_keeps_the_execution_identity() {
    let fixture = Fixture::new();
    let mut moved = Fixture::new();
    for artifact in &mut moved.artifacts {
        artifact.location = format!("/relocated/{}", artifact.location);
    }
    assert_eq!(
        admit_artifacts(&fixture.artifacts, &fixture.measured).unwrap(),
        admit_artifacts(&moved.artifacts, &moved.measured).unwrap()
    );
}

#[test]
fn changed_missing_or_undeclared_artifacts_reject() {
    let fixture = Fixture::new();
    let mut changed = fixture.measured.clone();
    changed[0].digest = artifact_digest(&blake3::hash(b"other kernel"));
    assert_eq!(
        admit_artifacts(&fixture.artifacts, &changed)
            .unwrap_err()
            .class,
        "guest-artifact"
    );
    let mut resized = fixture.measured.clone();
    resized[1].bytes += 1;
    assert!(admit_artifacts(&fixture.artifacts, &resized).is_err());
    let mut missing = fixture.measured.clone();
    missing.pop();
    assert!(admit_artifacts(&fixture.artifacts, &missing).is_err());
    let mut renamed = fixture.measured.clone();
    renamed[0].name = "unexpected".into();
    assert_eq!(
        admit_artifacts(&fixture.artifacts, &renamed)
            .unwrap_err()
            .class,
        "guest-artifact-missing"
    );
    let mut no_kernel = fixture.artifacts.clone();
    no_kernel.retain(|a| a.role != "kernel");
    let measured: Vec<_> = fixture
        .measured
        .iter()
        .filter(|m| m.name != "vmlinux")
        .cloned()
        .collect();
    assert!(admit_artifacts(&no_kernel, &measured)
        .unwrap_err()
        .detail
        .contains("kernel"));
    let mut unknown = fixture.artifacts.clone();
    unknown[0].role = "anything".into();
    assert!(admit_artifacts(&unknown, &fixture.measured).is_err());
    let mut duplicate = fixture.artifacts.clone();
    duplicate[1].name = duplicate[0].name.clone();
    assert!(admit_artifacts(&duplicate, &fixture.measured).is_err());
    assert!(admit_artifacts(&[], &[]).is_err());
}

#[test]
fn only_disposable_experimental_trust_for_the_same_sources_is_admitted() {
    let fixture = Fixture::new();
    let sources = fixture.trust.sources_ref.clone();
    assert!(admit_trust(&fixture.trust, &sources).is_ok());
    let mut production = fixture.trust.clone();
    production.key_class = "production".into();
    assert_eq!(
        admit_trust(&production, &sources).unwrap_err().class,
        "trust"
    );
    let mut no_non_claim = fixture.trust.clone();
    no_non_claim.non_claims.retain(|c| c != "production-trust");
    assert_eq!(
        admit_trust(&no_non_claim, &sources).unwrap_err().class,
        "claim"
    );
    let mut rsa = fixture.trust.clone();
    rsa.public_key = "ssh-rsa AAAA".into();
    assert!(admit_trust(&rsa, &sources).is_err());
    let mut two_keys = fixture.trust.clone();
    two_keys.public_key = "ssh-ed25519 AAAA BBBB".into();
    assert!(admit_trust(&two_keys, &sources).is_err());
    let mut namespace = fixture.trust.clone();
    namespace.signature_namespace = "git".into();
    assert!(admit_trust(&namespace, &sources).is_err());
    assert!(admit_trust(&fixture.trust, &reference("other-sources")).is_err());

    let mut other_sources = Fixture::new();
    other_sources.sources[0].executable_ref = reference("other-binary");
    assert_eq!(other_sources.build().unwrap_err().class, "trust");
}

#[test]
fn incomplete_cohorts_do_not_become_bundles() {
    let mut fixture = Fixture::new();
    fixture.drains[2].final_drain = false;
    assert_eq!(fixture.build().unwrap_err().class, "incomplete");
    let mut fixture = Fixture::new();
    fixture.observations.pop();
    assert_eq!(fixture.build().unwrap_err().class, "incomplete");
    let mut fixture = Fixture::new();
    for record in &mut fixture.observations {
        record.projection = None;
    }
    assert_eq!(fixture.build().unwrap_err().class, "unsupported");
}

#[test]
fn divergent_history_is_retained_as_a_failing_bundle() {
    let mut fixture = Fixture::new();
    let participant = fixture.profile.participants[2].clone();
    fixture.observations[2] = record(&fixture.profile, &fixture.plan, &participant, "diverged");
    let (bundle, history) = fixture.build().unwrap();
    assert_eq!(bundle.verdict, SafetyVerdict::Fail);
    assert_eq!(history.history.verdict, SafetyVerdict::Fail);
}

/// A participant that reports the boundary command twice fails only when the
/// chain oracle proves a violation; an idempotent repeat stays conflicting.
#[test]
fn repeated_boundary_fails_only_with_a_proven_violation() {
    let repeat = |state: &str| {
        let mut fixture = Fixture::new();
        let participant = fixture.profile.participants[2].clone();
        let mut again = record(&fixture.profile, &fixture.plan, &participant, state);
        let mut chain: ChainObservation =
            serde_json::from_slice(again.projection.as_ref().unwrap()).unwrap();
        chain.event_sequence = 2;
        let bytes = serde_json::to_vec(&chain).unwrap();
        again.source_sequence = 2;
        again.projection_ref = projection_ref(&bytes);
        again.projection = Some(bytes);
        fixture.observations.push(again);
        fixture.drains[2].last_sequence = 2;
        fixture.build()
    };
    let (bundle, history) = repeat("changed").unwrap();
    assert_eq!(bundle.verdict, SafetyVerdict::Fail);
    assert_eq!(history.history.verdict, SafetyVerdict::Fail);
    assert_eq!(repeat("state-1").unwrap_err().class, "conflicting");
}

#[test]
fn tampered_retained_bundles_fail_verification() {
    let fixture = Fixture::new();
    let (mut bundle, _) = fixture.build().unwrap();
    bundle.verdict = SafetyVerdict::Fail;
    let boundary = reference("command-index:1");
    assert_eq!(
        verify_bundle(
            &bundle,
            BundleInputs {
                boundary_ref: &boundary,
                ..fixture.inputs()
            }
        )
        .unwrap_err()
        .class,
        "conflicting"
    );
    let (mut bundle, _) = fixture.build().unwrap();
    bundle.claim = "snapshot_backed_reproduced".into();
    assert_eq!(
        verify_bundle(
            &bundle,
            BundleInputs {
                boundary_ref: &boundary,
                ..fixture.inputs()
            }
        )
        .unwrap_err()
        .class,
        "claim"
    );
}
