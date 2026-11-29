//! Per-case full Molten ABI differential: the Wasmtime 49.0.5 reference
//! against SpaceWasm in three modes, on one exact module and canonical input.
//!
//! ```text
//! spacewasm-molten-abi-differential PROBE MODULE INPUT REPORT
//! spacewasm-molten-abi-differential --classify-bundle MANIFEST [RECEIPT]
//! spacewasm-molten-abi-differential --validate-report REPORT
//! ```
//!
//! The first form writes a `chaoscontrol.spacewasm-molten-abi-differential.v1`
//! report and exits 0 only on a match. PROBE is the SpaceWasm probe executable
//! built from the Mantle bundle source closure; it is copied, with the module
//! and input, into a private directory before it runs, so the hashed bytes are
//! the executed bytes. Paths may be `/proc/<pid>/fd/<n>` capabilities. No
//! environment, network or clock input reaches either engine.

use std::io::{Read, Seek, SeekFrom};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, ExitCode, Stdio};
use std::time::{Duration, Instant};

use chaoscontrol_wasm_differential::admission::DenialReason;
use chaoscontrol_wasm_differential::full_abi::differential::{
    self as core, CaseIdentity, Ending, EngineObservation, Interpreter, ModeRecord, ProbeReport,
    Verdict, BOUNDS, MODES,
};
use chaoscontrol_wasm_differential::full_abi::publication::{
    classify_bundle, MeasuredManifest, PublicationReceipt,
};
use chaoscontrol_wasm_differential::full_abi::{
    admit_full_abi_module, host, validate_full_abi_profile, wasmtime, FullAbiProfile,
};
use wait_timeout::ChildExt;

/// The admission ruleset: the exact `molten.wasm.abi.v1` surface, a one-page
/// memory budget and the published Mantle bundle pin.
const PROFILE_JSON: &str = include_str!(
    "../../../../contracts/evidence/examples/spacewasm-full-abi-differential-profile.json"
);
const MAXIMUM_PROBE_BYTES: u64 = 67_108_864;
const MAXIMUM_MANIFEST_BYTES: u64 = 16_777_216;
const MAXIMUM_RECEIPT_BYTES: u64 = 65_536;
const STDERR_TAIL_BYTES: usize = 2_048;

fn main() -> ExitCode {
    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    let result = match args.first().and_then(|flag| flag.to_str()) {
        Some("--classify-bundle") if (2..=3).contains(&args.len()) => {
            classify(Path::new(&args[1]), args.get(2).map(Path::new))
        }
        Some("--validate-report") if args.len() == 2 => validate(Path::new(&args[1])),
        _ if args.len() == 4 => run_case(
            Path::new(&args[0]),
            Path::new(&args[1]),
            Path::new(&args[2]),
            Path::new(&args[3]),
        ),
        _ => Err(
            "usage: spacewasm-molten-abi-differential PROBE MODULE INPUT REPORT | \
            --classify-bundle MANIFEST [RECEIPT] | --validate-report REPORT"
                .into(),
        ),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn profile() -> Result<FullAbiProfile, String> {
    let profile: FullAbiProfile =
        serde_json::from_str(PROFILE_JSON).map_err(|error| error.to_string())?;
    validate_full_abi_profile(&profile)?;
    Ok(profile)
}

fn bounded_read(path: &Path, limit: u64) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|file| file.take(limit + 1).read_to_end(&mut bytes))
        .map_err(|error| format!("{}: {error}", path.display()))?;
    if bytes.is_empty() || bytes.len() as u64 > limit {
        return Err(format!(
            "{}: outside the 1..={limit} byte bound",
            path.display()
        ));
    }
    Ok(bytes)
}

// r[impl chaoscontrol.spacewasm_full_abi.scenarios]
// r[impl chaoscontrol.spacewasm_full_abi.consumer_report]
fn run_case(probe: &Path, module: &Path, input: &Path, report_path: &Path) -> Result<(), String> {
    let deadline = Instant::now() + Duration::from_secs(BOUNDS.process_seconds);
    let module = bounded_read(module, BOUNDS.module_bytes)?;
    let input = bounded_read(input, BOUNDS.input_bytes)?;
    if !host::is_canonical(&input) {
        return Err("input is not canonical Preserves".into());
    }
    let probe = bounded_read(probe, MAXIMUM_PROBE_BYTES)?;
    let profile = profile()?;
    let (reference, reference_fuel_consumed) = match admit_full_abi_module(&profile, &module) {
        Ok(admission) => {
            let (observation, fuel) = wasmtime::reference(&module, &admission, &input)
                .map_err(|issue| format!("reference: {issue}"))?;
            (core::normalize(observation), fuel)
        }
        // Denied before instantiation: no memory, globals or hostcalls exist.
        Err(denial) if denial.reason == DenialReason::MemoryBudget => (
            core::normalize(EngineObservation {
                ending: Ending::MemoryLimit,
                transcript: Vec::new(),
                memory: Vec::new(),
                globals: Vec::new(),
            }),
            0,
        ),
        Err(denial) => return Err(format!("module is outside molten.wasm.abi.v1: {denial}")),
    };
    let reference = reference.map_err(|issue| format!("reference: {issue}"))?;

    let private = tempfile::tempdir().map_err(|error| error.to_string())?;
    let retained = |name: &str, bytes: &[u8]| -> Result<std::path::PathBuf, String> {
        let path = private.path().join(name);
        std::fs::write(&path, bytes).map_err(|error| error.to_string())?;
        Ok(path)
    };
    let module_copy = retained("module.wasm", &module)?;
    let input_copy = retained("input.preserves", &input)?;
    // Written and closed before exec, so no writable descriptor causes ETXTBSY.
    let probe_copy = retained("probe", &probe)?;
    std::fs::set_permissions(&probe_copy, std::fs::Permissions::from_mode(0o700))
        .map_err(|error| error.to_string())?;
    let reply_hex = core::hostcall_model().reply_hex;

    let mut records = Vec::with_capacity(MODES.len());
    for mode in MODES {
        let mut command = Command::new(&probe_copy);
        command
            .env_clear()
            .arg("--module")
            .arg(&module_copy)
            .arg("--input")
            .arg(&input_copy)
            .arg("--mode")
            .arg(mode.name())
            .arg("--fuel")
            .arg(BOUNDS.reference_fuel.to_string())
            .arg("--slice-fuel")
            .arg(mode.slice_fuel().to_string())
            .arg("--reply-hex")
            .arg(&reply_hex)
            .arg("--maximum-hostcalls")
            .arg(BOUNDS.hostcalls.to_string())
            .arg("--maximum-request-bytes")
            .arg(BOUNDS.input_bytes.to_string());
        let output = run_probe(command, deadline)?;
        let report: ProbeReport = serde_json::from_slice(&output)
            .map_err(|error| format!("{}: probe report: {error}", mode.name()))?;
        let (observation, fuel) = core::probe_observation(&report, mode, module.len(), input.len())
            .map_err(|issue| format!("{}: {issue}", mode.name()))?;
        let row =
            core::normalize(observation).map_err(|issue| format!("{}: {issue}", mode.name()))?;
        records.push(ModeRecord { row, fuel });
    }
    let [uninterrupted, segmented, streamed]: [ModeRecord; 3] =
        records.try_into().map_err(|_| "missing interpreter mode")?;
    let report = core::report(
        &CaseIdentity {
            full_abi_profile_id: &profile.profile_id,
            module: &module,
            input: &input,
            probe: &probe,
        },
        reference,
        reference_fuel_consumed,
        Interpreter {
            uninterrupted,
            segmented,
            streamed,
        },
    );
    let value = serde_json::to_value(&report).map_err(|error| error.to_string())?;
    core::validate_report(&value).map_err(|issue| format!("self-check: {issue}"))?;
    let bytes = serde_json::to_vec_pretty(&value).map_err(|error| error.to_string())?;
    if bytes.len() as u64 > BOUNDS.report_bytes {
        return Err("report exceeds its byte bound".into());
    }
    std::fs::write(report_path, bytes)
        .map_err(|error| format!("{}: {error}", report_path.display()))?;
    match (report.verdict, report.divergence) {
        (Verdict::Match, _) => Ok(()),
        (Verdict::Divergence, divergence) => Err(format!("divergence: {divergence:?}")),
    }
}

fn run_probe(mut command: Command, deadline: Instant) -> Result<Vec<u8>, String> {
    let mut stdout = tempfile::tempfile().map_err(|error| error.to_string())?;
    let mut stderr = tempfile::tempfile().map_err(|error| error.to_string())?;
    let mut child = command
        .stdin(Stdio::null())
        .stdout(stdout.try_clone().map_err(|error| error.to_string())?)
        .stderr(stderr.try_clone().map_err(|error| error.to_string())?)
        .spawn()
        .map_err(|error| format!("probe launch: {error}"))?;
    let remaining = deadline.saturating_duration_since(Instant::now());
    let status = child
        .wait_timeout(remaining)
        .map_err(|error| error.to_string())?;
    let Some(status) = status else {
        let _ = child.kill();
        let _ = child.wait();
        return Err(format!(
            "probe exceeded the {}-second bound",
            BOUNDS.process_seconds
        ));
    };
    if !status.success() {
        let mut text = Vec::new();
        stderr
            .seek(SeekFrom::Start(0))
            .and_then(|_| stderr.read_to_end(&mut text))
            .map_err(|error| error.to_string())?;
        let tail = &text[text.len().saturating_sub(STDERR_TAIL_BYTES)..];
        return Err(format!(
            "probe failed ({status}): {}",
            String::from_utf8_lossy(tail).trim()
        ));
    }
    let mut output = Vec::new();
    stdout
        .seek(SeekFrom::Start(0))
        .map_err(|error| error.to_string())?;
    stdout
        .take(BOUNDS.report_bytes + 1)
        .read_to_end(&mut output)
        .map_err(|error| error.to_string())?;
    if output.len() as u64 > BOUNDS.report_bytes {
        return Err("probe report exceeds its byte bound".into());
    }
    Ok(output)
}

// r[impl chaoscontrol.spacewasm_full_abi.materialization]
fn classify(manifest: &Path, receipt: Option<&Path>) -> Result<(), String> {
    let profile = profile()?;
    let manifest = MeasuredManifest::measure(&bounded_read(manifest, MAXIMUM_MANIFEST_BYTES)?)
        .map_err(|issue| issue.to_string())?;
    let receipt: Option<PublicationReceipt> = receipt
        .map(|path| {
            serde_json::from_slice(&bounded_read(path, MAXIMUM_RECEIPT_BYTES)?)
                .map_err(|error| format!("publication receipt: {error}"))
        })
        .transpose()?;
    let admission = classify_bundle(&profile, receipt.as_ref(), &manifest);
    let summary = serde_json::json!({
        "bundle_admission": admission,
        "manifest_blake3": manifest.manifest_blake3,
        "bundle_identity_blake3": manifest.bundle_identity_blake3,
        "cohort_identity_blake3": manifest.cohort_identity_blake3,
        "profile_bundle": profile.bundle,
    });
    println!("{summary}");
    Ok(())
}

// r[impl chaoscontrol.spacewasm_full_abi.evidence]
fn validate(report: &Path) -> Result<(), String> {
    let value: serde_json::Value =
        serde_json::from_slice(&bounded_read(report, BOUNDS.report_bytes)?)
            .map_err(|error| error.to_string())?;
    let report = core::validate_report(&value).map_err(|issue| issue.to_string())?;
    match report.verdict {
        Verdict::Match => Ok(()),
        Verdict::Divergence => Err("report records a divergence".into()),
    }
}
