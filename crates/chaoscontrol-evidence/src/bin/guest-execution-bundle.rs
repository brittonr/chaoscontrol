//! Campaign trust, bundle export and offline verification for retained
//! multi-guest executions.
//!
//! - `trust-init` generates one disposable experimental ed25519 key for one
//!   campaign and a signed trust record bound to the guest source list.
//! - `export` re-measures a `guest-cohort-run` directory, validates the guest
//!   history through the consumer oracle, and writes a signed bundle.
//! - `verify` re-measures a bundle and its signatures with no other input.
//! - `trust-retire` deletes the campaign's secret key.
//! - `replay-verdict` compares a retained campaign with a replay of its setup
//!   checkpoint (`guest-cohort-run --replay-bundle`) and writes the replay
//!   class.
//! - `candidate-verdict` judges a newly bound candidate campaign against a
//!   retained finding.
//!
//! Evidence class: `guest-execution`, claim `bounded-guest-observations`.
//! Production trust and release signing are non-claims; a replay verdict is
//! replay evidence for its recorded inputs only.
// r[impl chaoscontrol.molten_cohort.intake]
// r[impl chaoscontrol.molten_cohort.experimental_trust]

use chaoscontrol_evidence::cohort_replay::{
    compare_replay, judge_candidate, CampaignFacts, Outcome, RunFacts, ViolationKey,
    CANDIDATE_VERDICT_SCHEMA, REPLAY_VERDICT_SCHEMA,
};

use chaoscontrol_evidence::guest_execution::{
    generate_campaign_key, measure_artifacts, measure_file, read_json, resolve, sign,
    signature_path, verify_signature, write_json_new, CAMPAIGN_KEY, TRUST_FILE,
};
use chaoscontrol_smr::observation::bundle::{
    admit_trust, build_bundle, verify_bundle, BundleInputs, ExperimentalTrust,
    GuestExecutionBundle, RetainedArtifact, RunManifest, EXPERIMENTAL_KEY_CLASS, RUN_SCHEMA,
    SIGNATURE_NAMESPACE, TRUST_NON_CLAIMS, TRUST_SCHEMA,
};
use chaoscontrol_smr::observation::guest::{sources_ref, GuestHistory, GuestSource};
use chaoscontrol_smr::observation::{Drain, ProtocolObservation, ProtocolProfile};
use chaoscontrol_smr::{admit_profile, SmrWorkloadProfile};
use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

/// Non-claims of every cohort replay and candidate verdict.
const REPLAY_NON_CLAIMS: [&str; 4] = [
    "exact-instruction-replay",
    "whole-campaign-repeatability",
    "production-trust",
    "universal-protocol-correctness",
];

const USAGE: &str = "usage:
  guest-execution-bundle trust-init --campaign-id ID --sources FILE --out DIR
  guest-execution-bundle export --run DIR --profile FILE --workload FILE --sources FILE \
--boundary BLAKE3_REF --trust DIR --out DIR
  guest-execution-bundle verify --bundle DIR
  guest-execution-bundle trust-retire --trust DIR
  guest-execution-bundle replay-verdict --original CAMPAIGN_DIR --replay CAMPAIGN_DIR --out FILE
  guest-execution-bundle candidate-verdict --finding CAMPAIGN_DIR --candidate CAMPAIGN_DIR --out FILE";
const BUNDLE_FILE: &str = "bundle.json";
const HISTORY_FILE: &str = "guest-history.json";
const INPUTS_DIR: &str = "inputs";
const RUN_DIR: &str = "run";
const PROFILE_FILE: &str = "profile.json";
const WORKLOAD_FILE: &str = "workload.json";
const SOURCES_FILE: &str = "sources.json";

type CliResult<T> = Result<T, String>;

fn flags(arguments: Vec<String>) -> CliResult<BTreeMap<String, String>> {
    let mut map = BTreeMap::new();
    let mut iter = arguments.into_iter();
    while let Some(flag) = iter.next() {
        let key = flag
            .strip_prefix("--")
            .ok_or(format!("unexpected argument {flag}\n{USAGE}"))?
            .to_string();
        let value = iter.next().ok_or(format!("{flag} needs a value"))?;
        if map.insert(key, value).is_some() {
            return Err(format!("{flag} repeated"));
        }
    }
    Ok(map)
}

fn take(map: &mut BTreeMap<String, String>, key: &str) -> CliResult<String> {
    map.remove(key)
        .ok_or(format!("--{key} is required\n{USAGE}"))
}

fn finish(map: BTreeMap<String, String>) -> CliResult<()> {
    match map.keys().next() {
        Some(key) => Err(format!("unknown flag --{key}\n{USAGE}")),
        None => Ok(()),
    }
}

fn io<T>(result: std::io::Result<T>) -> CliResult<T> {
    result.map_err(|error| error.to_string())
}

fn smr<T>(result: chaoscontrol_smr::SmrResult<T>) -> CliResult<T> {
    result.map_err(|error| error.to_string())
}

fn trust_init(mut map: BTreeMap<String, String>) -> CliResult<()> {
    let campaign_id = take(&mut map, "campaign-id")?;
    let sources_path = PathBuf::from(take(&mut map, "sources")?);
    let out = PathBuf::from(take(&mut map, "out")?);
    finish(map)?;
    let sources: Vec<GuestSource> = io(read_json(&sources_path))?;
    io(std::fs::create_dir(&out))?;
    io(std::fs::set_permissions(
        &out,
        std::fs::Permissions::from_mode(0o700),
    ))?;
    let public_key = io(generate_campaign_key(&out, &campaign_id))?;
    let trust = ExperimentalTrust {
        schema: TRUST_SCHEMA.into(),
        campaign_id,
        key_class: EXPERIMENTAL_KEY_CLASS.into(),
        public_key,
        signature_namespace: SIGNATURE_NAMESPACE.into(),
        sources_ref: smr(sources_ref(&sources))?,
        non_claims: TRUST_NON_CLAIMS.iter().map(|s| s.to_string()).collect(),
    };
    let trust_ref = smr(admit_trust(&trust, &trust.sources_ref))?;
    let trust_path = out.join(TRUST_FILE);
    io(write_json_new(&trust_path, &trust))?;
    io(sign(&out.join(CAMPAIGN_KEY), &trust_path))?;
    println!("trust_ref={trust_ref}\ntrust={}", trust_path.display());
    Ok(())
}

fn load_trust(path: &Path, scratch: &Path) -> CliResult<ExperimentalTrust> {
    let trust: ExperimentalTrust = io(read_json(path))?;
    io(verify_signature(
        &trust.public_key,
        &trust.campaign_id,
        path,
        scratch,
    ))
    .map_err(|e| format!("trust signature: {e}"))?;
    Ok(trust)
}

fn copy_into(source: &Path, destination: &Path) -> CliResult<()> {
    if let Some(parent) = destination.parent() {
        io(std::fs::create_dir_all(parent))?;
    }
    io(std::fs::copy(source, destination).map(|_| ()))
}

fn role_location<'a>(artifacts: &'a [RetainedArtifact], role: &str) -> CliResult<&'a str> {
    let mut matching = artifacts.iter().filter(|a| a.role == role);
    match (matching.next(), matching.next()) {
        (Some(artifact), None) => Ok(&artifact.location),
        _ => Err(format!("expected exactly one {role} artifact")),
    }
}

fn export(mut map: BTreeMap<String, String>) -> CliResult<()> {
    let run_dir = PathBuf::from(take(&mut map, "run")?);
    let profile_path = PathBuf::from(take(&mut map, "profile")?);
    let workload_path = PathBuf::from(take(&mut map, "workload")?);
    let sources_path = PathBuf::from(take(&mut map, "sources")?);
    let boundary_ref = take(&mut map, "boundary")?;
    let trust_dir = PathBuf::from(take(&mut map, "trust")?);
    let out = PathBuf::from(take(&mut map, "out")?);
    finish(map)?;

    let manifest: RunManifest = io(read_json(&run_dir.join("run.json")))?;
    if manifest.schema != RUN_SCHEMA {
        return Err("unknown run manifest schema".into());
    }
    let measured = io(measure_artifacts(&run_dir, &manifest.artifacts))?;
    let observations: Vec<ProtocolObservation> = io(read_json(&io(resolve(
        &run_dir,
        role_location(&manifest.artifacts, "observations")?,
    ))?))?;
    let drains: Vec<Drain> = io(read_json(&io(resolve(
        &run_dir,
        role_location(&manifest.artifacts, "drains")?,
    ))?))?;
    let profile: ProtocolProfile = io(read_json(&profile_path))?;
    let workload: SmrWorkloadProfile = io(read_json(&workload_path))?;
    let plan = smr(admit_profile(&workload))?;
    let sources: Vec<GuestSource> = io(read_json(&sources_path))?;

    io(std::fs::create_dir(&out))?;
    let trust_path = trust_dir.join(TRUST_FILE);
    let trust = load_trust(&trust_path, &out)?;

    // Relocate run-relative artifacts under the bundle; absolute guest
    // artifacts stay where their Nix store identity lives.
    let mut artifacts = manifest.artifacts.clone();
    for artifact in &mut artifacts {
        if !Path::new(&artifact.location).is_absolute() {
            let relocated = format!("{RUN_DIR}/{}", artifact.location);
            copy_into(
                &io(resolve(&run_dir, &artifact.location))?,
                &io(resolve(&out, &relocated))?,
            )?;
            artifact.location = relocated;
        }
    }
    let inputs = out.join(INPUTS_DIR);
    for (source, name) in [
        (&profile_path, PROFILE_FILE),
        (&workload_path, WORKLOAD_FILE),
        (&sources_path, SOURCES_FILE),
    ] {
        copy_into(source, &inputs.join(name))?;
    }
    copy_into(&trust_path, &inputs.join(TRUST_FILE))?;
    copy_into(
        &signature_path(&trust_path),
        &signature_path(&inputs.join(TRUST_FILE)),
    )?;

    let (bundle, history) = smr(build_bundle(BundleInputs {
        profile: &profile,
        boundary_ref: &boundary_ref,
        plan: &plan,
        sources,
        observations,
        drains,
        artifacts: &artifacts,
        measured: &measured,
        trust: &trust,
    }))?;
    let bundle_path = out.join(BUNDLE_FILE);
    io(write_json_new(&bundle_path, &bundle))?;
    io(write_json_new(&out.join(HISTORY_FILE), &history))?;
    io(sign(&trust_dir.join(CAMPAIGN_KEY), &bundle_path))?;
    println!(
        "verdict={:?}\nexecution_ref={}\ncohort_ref={}\nbundle={}",
        bundle.verdict,
        bundle.execution_ref,
        bundle.cohort_ref,
        bundle_path.display()
    );
    Ok(())
}

fn verify(mut map: BTreeMap<String, String>) -> CliResult<()> {
    let bundle_dir = PathBuf::from(take(&mut map, "bundle")?);
    finish(map)?;
    let scratch = tempfile::tempdir().map_err(|e| e.to_string())?;
    let inputs = bundle_dir.join(INPUTS_DIR);
    let trust = load_trust(&inputs.join(TRUST_FILE), scratch.path())?;
    let bundle_path = bundle_dir.join(BUNDLE_FILE);
    io(verify_signature(
        &trust.public_key,
        &trust.campaign_id,
        &bundle_path,
        scratch.path(),
    ))
    .map_err(|e| format!("bundle signature: {e}"))?;
    let bundle: GuestExecutionBundle = io(read_json(&bundle_path))?;
    let measured = io(measure_artifacts(&bundle_dir, &bundle.artifacts))?;
    let observations: Vec<ProtocolObservation> = io(read_json(&io(resolve(
        &bundle_dir,
        role_location(&bundle.artifacts, "observations")?,
    ))?))?;
    let drains: Vec<Drain> = io(read_json(&io(resolve(
        &bundle_dir,
        role_location(&bundle.artifacts, "drains")?,
    ))?))?;
    let profile: ProtocolProfile = io(read_json(&inputs.join(PROFILE_FILE)))?;
    let workload: SmrWorkloadProfile = io(read_json(&inputs.join(WORKLOAD_FILE)))?;
    let plan = smr(admit_profile(&workload))?;
    let sources: Vec<GuestSource> = io(read_json(&inputs.join(SOURCES_FILE)))?;
    let history = smr(verify_bundle(
        &bundle,
        BundleInputs {
            profile: &profile,
            boundary_ref: &bundle.boundary_ref,
            plan: &plan,
            sources,
            observations,
            drains,
            artifacts: &bundle.artifacts,
            measured: &measured,
            trust: &trust,
        },
    ))?;
    println!(
        "verified bundle={} verdict={:?} claim={} execution_ref={}",
        bundle_path.display(),
        history.history.verdict,
        bundle.claim,
        bundle.execution_ref
    );
    Ok(())
}

fn trust_retire(mut map: BTreeMap<String, String>) -> CliResult<()> {
    let trust_dir = PathBuf::from(take(&mut map, "trust")?);
    finish(map)?;
    io(std::fs::remove_file(trust_dir.join(CAMPAIGN_KEY)))?;
    println!("retired {}", trust_dir.join(CAMPAIGN_KEY).display());
    Ok(())
}

/// One campaign directory as the verdict commands read it: `bundle/` when
/// export succeeded, otherwise the export error class in `export.txt`, and
/// the run directory `run/` for the schedule, its outcomes and the
/// observations of an unexported run.
struct Campaign {
    facts: CampaignFacts,
    observations: Vec<ProtocolObservation>,
    drains: Vec<Drain>,
    setup_snapshot: serde_json::Value,
}

fn load_campaign(dir: &Path) -> CliResult<Campaign> {
    let run_dir = dir.join(RUN_DIR);
    let bundle_dir = dir.join("bundle");
    let bundle_path = bundle_dir.join(BUNDLE_FILE);
    let (base, artifacts, bundle) = if bundle_path.exists() {
        let bundle: GuestExecutionBundle = io(read_json(&bundle_path))?;
        (bundle_dir.clone(), bundle.artifacts.clone(), Some(bundle))
    } else {
        let manifest: RunManifest = io(read_json(&run_dir.join("run.json")))?;
        (run_dir.clone(), manifest.artifacts, None)
    };
    let located =
        |role: &str| -> CliResult<PathBuf> { io(resolve(&base, role_location(&artifacts, role)?)) };
    let observations: Vec<ProtocolObservation> = io(read_json(&located("observations")?))?;
    let drains: Vec<Drain> = io(read_json(&located("drains")?))?;
    let run_config: serde_json::Value = io(read_json(&located("run-config")?))?;
    let outcome = match &bundle {
        Some(bundle) => {
            let history: GuestHistory = io(read_json(&bundle_dir.join(HISTORY_FILE)))?;
            Outcome::Verdict {
                verdict: bundle.verdict.clone(),
                violations: history
                    .history
                    .violations
                    .into_iter()
                    .map(|violation| ViolationKey {
                        class: violation.class,
                        replica_id: violation.replica_id,
                    })
                    .collect(),
            }
        }
        None => {
            let export = io(std::fs::read_to_string(dir.join("export.txt")))?;
            let class = export
                .lines()
                .find_map(|line| line.strip_prefix("guest-execution-bundle: "))
                .and_then(|rest| rest.split(": ").next())
                .unwrap_or("export-error");
            Outcome::Rejected {
                class: class.into(),
            }
        }
    };
    let schedule_path = run_dir.join("fault-schedule.json");
    let (fault_schedule_ref, faults_reached) = if schedule_path.exists() {
        let schedule: serde_json::Value = io(read_json(&schedule_path))?;
        let outcomes: serde_json::Value = io(read_json(&run_dir.join("fault-outcomes.json")))?;
        let scheduled = |field: &str| schedule[field].as_array().map_or(0, Vec::len) as u64;
        let reached = outcomes["counters"]["applied"].as_u64() == Some(scheduled("faults"))
            && run_config["process_faults_queued"].as_u64() == Some(scheduled("process_faults"));
        (Some(io(measure_file(&schedule_path))?.0), reached)
    } else {
        (None, true)
    };
    Ok(Campaign {
        facts: CampaignFacts {
            execution_ref: bundle.as_ref().map(|b| b.execution_ref.clone()),
            profile_ref: bundle.as_ref().map(|b| b.profile_ref.clone()),
            workload_profile_ref: bundle.as_ref().map(|b| b.workload_profile_ref.clone()),
            fault_schedule_ref,
            outcome,
            faults_reached,
        },
        observations,
        drains,
        setup_snapshot: run_config["setup_snapshot"].clone(),
    })
}

/// Exit status: 0 for a reproduced finding, 1 for any other replay class.
fn replay_verdict(mut map: BTreeMap<String, String>) -> CliResult<ExitCode> {
    let original_dir = PathBuf::from(take(&mut map, "original")?);
    let replay_dir = PathBuf::from(take(&mut map, "replay")?);
    let out = PathBuf::from(take(&mut map, "out")?);
    finish(map)?;
    let original = load_campaign(&original_dir)?;
    let replay = load_campaign(&replay_dir)?;
    let replay_config: serde_json::Value =
        io(read_json(&replay_dir.join(RUN_DIR).join("run-config.json")))?;
    if original.setup_snapshot.is_null()
        || replay_config["origin"] != "setup-snapshot"
        || replay_config["replay_of"].as_str() != original.facts.execution_ref.as_deref()
        || replay.setup_snapshot != original.setup_snapshot
    {
        return Err("the replay did not restore this bundle's setup snapshot".into());
    }
    let comparison = compare_replay(
        &RunFacts {
            observations: &original.observations,
            drains: &original.drains,
            outcome: &original.facts.outcome,
        },
        &RunFacts {
            observations: &replay.observations,
            drains: &replay.drains,
            outcome: &replay.facts.outcome,
        },
    );
    let class = io(serde_json::to_value(comparison.replay_class).map_err(std::io::Error::other))?;
    io(write_json_new(
        &out,
        &serde_json::json!({
            "schema": REPLAY_VERDICT_SCHEMA,
            "original_execution_ref": original.facts.execution_ref,
            "replay_execution_ref": replay.facts.execution_ref,
            "setup_snapshot": original.setup_snapshot,
            "original_outcome": original.facts.outcome,
            "replay_outcome": replay.facts.outcome,
            "comparison": comparison,
            "non_claims": REPLAY_NON_CLAIMS,
        }),
    ))?;
    println!(
        "replay_class={} first_divergence={:?} verdict={}",
        class.as_str().unwrap_or_default(),
        comparison.first_divergence,
        out.display()
    );
    Ok(
        if comparison.replay_class
            == chaoscontrol_replay_evidence_core::dto::ReplayClass::SnapshotBackedReproduced
        {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        },
    )
}

fn candidate_verdict(mut map: BTreeMap<String, String>) -> CliResult<ExitCode> {
    let finding_dir = PathBuf::from(take(&mut map, "finding")?);
    let candidate_dir = PathBuf::from(take(&mut map, "candidate")?);
    let out = PathBuf::from(take(&mut map, "out")?);
    finish(map)?;
    let finding = load_campaign(&finding_dir)?;
    let candidate = load_campaign(&candidate_dir)?;
    let judgement = judge_candidate(&finding.facts, &candidate.facts);
    io(write_json_new(
        &out,
        &serde_json::json!({
            "schema": CANDIDATE_VERDICT_SCHEMA,
            "finding": finding.facts,
            "candidate": candidate.facts,
            "judgement": judgement,
            "non_claims": REPLAY_NON_CLAIMS,
        }),
    ))?;
    println!(
        "candidate={:?} reason={} verdict={}",
        judgement.class,
        judgement.reason,
        out.display()
    );
    Ok(ExitCode::SUCCESS)
}

fn main() -> ExitCode {
    let mut arguments: Vec<String> = std::env::args().skip(1).collect();
    if arguments.is_empty() {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    }
    let command = arguments.remove(0);
    let done = |result: CliResult<()>| result.map(|()| ExitCode::SUCCESS);
    let result = flags(arguments).and_then(|map| match command.as_str() {
        "trust-init" => done(trust_init(map)),
        "export" => done(export(map)),
        "verify" => done(verify(map)),
        "trust-retire" => done(trust_retire(map)),
        "replay-verdict" => replay_verdict(map),
        "candidate-verdict" => candidate_verdict(map),
        other => Err(format!("unknown command {other}\n{USAGE}")),
    });
    match result {
        Ok(code) => code,
        Err(error) => {
            eprintln!("guest-execution-bundle: {error}");
            ExitCode::FAILURE
        }
    }
}
