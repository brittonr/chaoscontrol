//! Pure core of the per-case `spacewasm-molten-abi-differential` contract.
//!
//! A consumer runs `<tool> PROBE MODULE INPUT REPORT` on one exact Mantle
//! member. The Wasmtime reference and three SpaceWasm modes (uninterrupted,
//! segmented at one instruction, streamed one byte at a time) each produce an
//! engine observation. This module normalizes those observations into rows,
//! replays the SpaceWasm hostcall requests through the shared fixed reply
//! model, checks cumulative fuel, and owns the report DTO and its overclaim
//! rejection. Process, file and engine effects stay in the binary shell.

use serde::{Deserialize, Serialize};
use wasmparser::{ExternalKind, Parser, Payload};

use super::host::{Exchange, FixedBounds, RequestTrap, Script};
use super::FULL_ABI_NON_CLAIMS;

pub const REPORT_SCHEMA: &str = "chaoscontrol.spacewasm-molten-abi-differential.v1";
pub const PROBE_SCHEMA: &str = "chaoscontrol.spacewasm-molten-abi-probe.v2";
pub const EVIDENCE_CLASS: &str = "full-molten-abi-runtime-agreement";
/// The Octet/Aspen admission profile name of the consumed members.
pub const PILOT_PROFILE: &str = "spacewasm-molten-abi-pilot";
pub const WASM_FEATURE_PROFILE: &str = "wasm1";
pub const SPACEWASM_REVISION: &str = "e24cf09355a90497148eb5029fdb8e3400bd63e3";
pub const SOURCE_ARCHIVE_BLAKE3: &str =
    "0db57636fb83a8c47f0c55601236cab648dd5edfdd2567cae0619aa74b8c4da3";
pub const WASMTIME_VERSION: &str = "49.0.5";
pub const HOSTCALL_MODEL: &str = "molten-fixed-true-reply.v1";
/// Prefix of the exports the reference adds to observe private globals.
pub const GLOBAL_EXPORT_PREFIX: &str = "__chaoscontrol_global_";

/// The exact resource cohort every consumer checks by equality.
pub const BOUNDS: Bounds = Bounds {
    module_bytes: 65_536,
    input_bytes: 64_512,
    report_bytes: 1_048_576,
    process_seconds: 30,
    reference_fuel: 100_000,
    segment_fuel: 1,
    uninterrupted_slice_fuel: 1_000,
    memory_bytes: 65_536,
    hostcalls: 64,
    // Wasmtime's stack ceiling. The `molten-abi-stack-limit` member must end
    // on its stack bound, not its fuel bound; see the change design.
    reference_stack_bytes: 65_536,
    segments: 100_008,
};

/// Non-claims every report carries; a report may add, never drop, one.
pub const NON_CLAIMS: [&str; 14] = [
    FULL_ABI_NON_CLAIMS[0],
    FULL_ABI_NON_CLAIMS[1],
    FULL_ABI_NON_CLAIMS[2],
    FULL_ABI_NON_CLAIMS[3],
    FULL_ABI_NON_CLAIMS[4],
    FULL_ABI_NON_CLAIMS[5],
    FULL_ABI_NON_CLAIMS[6],
    FULL_ABI_NON_CLAIMS[7],
    FULL_ABI_NON_CLAIMS[8],
    "not-vm-replay",
    "not-assertion-readiness",
    "not-cross-engine-fuel-equivalence",
    "not-bundle-publication",
    "not-hostcall-effect-semantics",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Bounds {
    pub module_bytes: u64,
    pub input_bytes: u64,
    pub report_bytes: u64,
    pub process_seconds: u64,
    pub reference_fuel: u64,
    pub segment_fuel: u64,
    pub uninterrupted_slice_fuel: u64,
    pub memory_bytes: u64,
    pub hostcalls: u64,
    pub reference_stack_bytes: u64,
    pub segments: u64,
}

/// The single deterministic reply model: every canonical `assert` or `send`
/// request receives canonical `#t` at the ABI reply offset.
pub fn fixed_script() -> Script {
    let reply = preserves::read_iovalue_text("#t", false).expect("canonical true literal");
    Script::fixed(
        &reply,
        FixedBounds {
            maximum_calls: BOUNDS.hostcalls as usize,
            maximum_request_bytes: BOUNDS.input_bytes as usize,
            maximum_memory_bytes: BOUNDS.memory_bytes as usize,
        },
    )
    .expect("the fixed pilot reply fits its own bounds")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Mode {
    Uninterrupted,
    Segmented,
    Streamed,
}

pub const MODES: [Mode; 3] = [Mode::Uninterrupted, Mode::Segmented, Mode::Streamed];

impl Mode {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Uninterrupted => "uninterrupted",
            Self::Segmented => "segmented",
            Self::Streamed => "streamed",
        }
    }

    pub const fn slice_fuel(self) -> u64 {
        match self {
            Self::Uninterrupted => BOUNDS.uninterrupted_slice_fuel,
            Self::Segmented | Self::Streamed => BOUNDS.segment_fuel,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Outcome {
    Completed,
    InvalidInputPointer,
    InvalidOutputPointer,
    MemoryLimit,
    StackLimit,
    FuelExhausted,
    Trap,
    InvalidOutput,
}

/// The closed WebAssembly trap classes both engines can name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TrapClass {
    Unreachable,
    DivideByZero,
    IntegerOverflow,
    InvalidConversionToInteger,
    MemoryOutOfBounds,
    TableOutOfBounds,
    IndirectCallNull,
    BadSignature,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostcallRow {
    pub name: String,
    pub request_blake3: String,
    pub reply_blake3: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GlobalRow {
    #[serde(rename = "type")]
    pub value_type: String,
    pub bits: String,
}

/// One normalized observation; rows compare by equality only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Row {
    pub outcome: Outcome,
    pub trap_class: Option<TrapClass>,
    pub output_hex: String,
    pub hostcalls: Vec<HostcallRow>,
    pub globals: Vec<GlobalRow>,
    pub memory_blake3: String,
}

/// How one engine stopped, before normalization.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ending {
    /// `molten_run` returned these output bytes and both deallocations ran.
    Returned(Vec<u8>),
    /// The allocated input range does not fit memory.
    InputRange,
    /// The returned descriptor does not fit memory.
    OutputRange,
    /// Denied before instantiation: memory beyond the one-page budget.
    MemoryLimit,
    StackLimit,
    FuelExhausted,
    Trap(TrapClass),
    Hostcall(RequestTrap),
}

/// One engine's raw observation. `memory` is empty when no instance existed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineObservation {
    pub ending: Ending,
    pub transcript: Vec<Exchange>,
    pub memory: Vec<u8>,
    pub globals: Vec<GlobalRow>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Unsupported {
    #[error("hostcall request trap outside the normalized outcomes: {0}")]
    Hostcall(RequestTrap),
    #[error("probe identity mismatch: {0}")]
    ProbeIdentity(&'static str),
    #[error("probe observation is malformed: {0}")]
    ProbeObservation(String),
    #[error("probe reply differs from the fixed reply model")]
    ProbeReply,
}

// r[impl chaoscontrol.spacewasm_full_abi.functional_core]
pub fn normalize(observation: EngineObservation) -> Result<Row, Unsupported> {
    let (outcome, trap_class, output) = match observation.ending {
        Ending::Returned(output) => {
            let outcome = if super::host::is_canonical(&output) {
                Outcome::Completed
            } else {
                Outcome::InvalidOutput
            };
            (outcome, None, output)
        }
        Ending::InputRange | Ending::Hostcall(RequestTrap::RequestRange) => {
            (Outcome::InvalidInputPointer, None, Vec::new())
        }
        Ending::OutputRange => (Outcome::InvalidOutputPointer, None, Vec::new()),
        Ending::MemoryLimit => (Outcome::MemoryLimit, None, Vec::new()),
        Ending::StackLimit => (Outcome::StackLimit, None, Vec::new()),
        Ending::FuelExhausted => (Outcome::FuelExhausted, None, Vec::new()),
        Ending::Trap(class) => (Outcome::Trap, Some(class), Vec::new()),
        Ending::Hostcall(trap) => return Err(Unsupported::Hostcall(trap)),
    };
    Ok(Row {
        outcome,
        trap_class,
        output_hex: hex(&output),
        hostcalls: observation
            .transcript
            .iter()
            .map(|exchange| HostcallRow {
                name: exchange.name.to_owned(),
                request_blake3: exchange.request_blake3.to_hex().to_string(),
                reply_blake3: exchange.reply_blake3.to_hex().to_string(),
            })
            .collect(),
        globals: observation.globals,
        memory_blake3: blake3::hash(&observation.memory).to_hex().to_string(),
    })
}

/// What the SpaceWasm probe prints for one mode. The probe neither hashes nor
/// decodes Preserves: it returns raw request and memory bytes, and this core
/// applies the same model and digests the reference uses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProbeReport {
    pub schema: String,
    pub source_revision: String,
    pub source_archive_blake3: String,
    pub mode: Mode,
    pub module_bytes: u64,
    pub input_bytes: u64,
    pub ending: ProbeEnding,
    pub trap_class: Option<TrapClass>,
    pub output_hex: String,
    pub hostcalls: Vec<ProbeHostcall>,
    pub memory_hex: String,
    pub globals: Vec<GlobalRow>,
    pub fuel: FuelRecord,
    pub detail: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProbeEnding {
    Returned,
    InputRange,
    OutputRange,
    MemoryLimit,
    StackLimit,
    FuelExhausted,
    Trap,
    HostcallRange,
    HostcallBound,
    Unsupported,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProbeHostcall {
    pub name: String,
    pub request_hex: String,
    pub reply_hex: String,
}

/// SpaceWasm execution accounting for one mode. Each segment grants
/// `min(remaining, slice)` from one cumulative budget; a segment that ends
/// without running out of fuel still spends its whole grant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FuelRecord {
    pub slice_fuel: u64,
    pub segments: u64,
    pub fuel_boundaries: u64,
    pub fuel_granted: u64,
    pub invocations: u64,
}

/// Bind a probe report to the exact case and turn it into an engine
/// observation, replaying every request through a fresh fixed-model run.
// r[impl chaoscontrol.spacewasm_full_abi.host]
pub fn probe_observation(
    report: &ProbeReport,
    mode: Mode,
    module_bytes: usize,
    input_bytes: usize,
) -> Result<(EngineObservation, FuelRecord), Unsupported> {
    let identity = [
        (report.schema == PROBE_SCHEMA, "schema"),
        (
            report.source_revision == SPACEWASM_REVISION,
            "source_revision",
        ),
        (
            report.source_archive_blake3 == SOURCE_ARCHIVE_BLAKE3,
            "source_archive_blake3",
        ),
        (report.mode == mode, "mode"),
        (report.module_bytes == module_bytes as u64, "module_bytes"),
        (report.input_bytes == input_bytes as u64, "input_bytes"),
        (report.fuel.slice_fuel == mode.slice_fuel(), "slice_fuel"),
    ];
    if let Some((_, field)) = identity.iter().find(|(matched, _)| !matched) {
        return Err(Unsupported::ProbeIdentity(field));
    }
    if report.trap_class.is_some() != (report.ending == ProbeEnding::Trap) {
        return Err(Unsupported::ProbeObservation(
            "trap class without a trap ending".into(),
        ));
    }
    let script = fixed_script();
    let mut run = script.start();
    let mut replay_trap = None;
    for call in &report.hostcalls {
        let request = unhex(&call.request_hex)?;
        match run.answer(&call.name, &request) {
            Ok(reply) if unhex(&call.reply_hex)? == reply => {}
            Ok(_) => return Err(Unsupported::ProbeReply),
            Err(trap) => {
                replay_trap = Some(trap);
                break;
            }
        }
    }
    let output = unhex(&report.output_hex)?;
    if report.ending != ProbeEnding::Returned && !output.is_empty() {
        return Err(Unsupported::ProbeObservation(
            "output bytes without a returned run".into(),
        ));
    }
    let ending = match (replay_trap, report.ending, report.trap_class) {
        (Some(trap), _, _) => Ending::Hostcall(trap),
        (None, ProbeEnding::Returned, _) => Ending::Returned(output),
        (None, ProbeEnding::InputRange, _) => Ending::InputRange,
        (None, ProbeEnding::OutputRange, _) => Ending::OutputRange,
        (None, ProbeEnding::MemoryLimit, _) => Ending::MemoryLimit,
        (None, ProbeEnding::StackLimit, _) => Ending::StackLimit,
        (None, ProbeEnding::FuelExhausted, _) => Ending::FuelExhausted,
        (None, ProbeEnding::Trap, Some(class)) => Ending::Trap(class),
        (None, ProbeEnding::HostcallRange, _) => Ending::Hostcall(RequestTrap::RequestRange),
        (None, ProbeEnding::HostcallBound, _) => Ending::Hostcall(RequestTrap::CallBound),
        (None, ProbeEnding::Trap, None) | (None, ProbeEnding::Unsupported, _) => {
            return Err(Unsupported::ProbeObservation(format!(
                "unsupported probe ending: {}",
                report.detail
            )));
        }
    };
    let memory = unhex(&report.memory_hex)?;
    if memory.len() as u64 > BOUNDS.memory_bytes {
        return Err(Unsupported::ProbeObservation(
            "memory exceeds the admitted bound".into(),
        ));
    }
    Ok((
        EngineObservation {
            ending,
            transcript: run.transcript().copied().collect(),
            memory,
            globals: report.globals.clone(),
        },
        report.fuel,
    ))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum FuelMismatch {
    #[error("{0}: segment, boundary or grant counts exceed their bounds")]
    Bounds(&'static str),
    #[error("{0}: segments do not end the counted invocations")]
    Invocations(&'static str),
    #[error("instruction-wise modes consumed different fuel")]
    Instructionwise,
    #[error("an exhausted run did not spend exactly the admitted budget")]
    Exhaustion,
    #[error("uninterrupted grants disagree with instruction-wise consumption")]
    Uninterrupted,
}

/// Cumulative fuel across modes. With one-instruction segments the grant total
/// is the exact instruction count; the uninterrupted mode may only exceed it by
/// the unused tail of each invocation's last slice, and never the budget.
// r[impl chaoscontrol.spacewasm_full_abi.fuel]
pub fn check_fuel(
    outcome: Outcome,
    uninterrupted: &FuelRecord,
    segmented: &FuelRecord,
    streamed: &FuelRecord,
) -> Result<(), FuelMismatch> {
    let exhausted = outcome == Outcome::FuelExhausted;
    for (mode, record) in [
        (Mode::Uninterrupted, uninterrupted),
        (Mode::Segmented, segmented),
        (Mode::Streamed, streamed),
    ] {
        let name = mode.name();
        if record.slice_fuel != mode.slice_fuel()
            || record.segments > BOUNDS.segments
            || record.fuel_boundaries > record.segments
            || record.fuel_granted > BOUNDS.reference_fuel
            || record.fuel_granted < record.segments
            || record.fuel_granted > record.segments.saturating_mul(record.slice_fuel)
        {
            return Err(FuelMismatch::Bounds(name));
        }
        let finished = record.invocations - u64::from(exhausted && record.invocations > 0);
        if record.segments - record.fuel_boundaries != finished {
            return Err(FuelMismatch::Invocations(name));
        }
    }
    if segmented != streamed || segmented.fuel_granted != segmented.segments {
        return Err(FuelMismatch::Instructionwise);
    }
    if exhausted {
        if segmented.fuel_granted != BOUNDS.reference_fuel
            || uninterrupted.fuel_granted != BOUNDS.reference_fuel
        {
            return Err(FuelMismatch::Exhaustion);
        }
        return Ok(());
    }
    let slack = uninterrupted.invocations * (BOUNDS.uninterrupted_slice_fuel - 1);
    if uninterrupted.invocations != segmented.invocations
        || uninterrupted.fuel_granted < segmented.fuel_granted
        || uninterrupted.fuel_granted > segmented.fuel_granted + slack
    {
        return Err(FuelMismatch::Uninterrupted);
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Verdict {
    Match,
    Divergence,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostcallModel {
    pub name: String,
    pub reply_hex: String,
    pub reply_offset: u64,
    pub maximum_calls: u64,
}

pub fn hostcall_model() -> HostcallModel {
    HostcallModel {
        name: HOSTCALL_MODEL.to_owned(),
        reply_hex: hex(fixed_script().fixed_reply().expect("fixed model")),
        reply_offset: super::ABI_REPLY_OFFSET,
        maximum_calls: BOUNDS.hostcalls,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModeRecord {
    pub row: Row,
    pub fuel: FuelRecord,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Interpreter {
    pub uninterrupted: ModeRecord,
    pub segmented: ModeRecord,
    pub streamed: ModeRecord,
}

impl Interpreter {
    fn modes(&self) -> [(Mode, &ModeRecord); 3] {
        [
            (Mode::Uninterrupted, &self.uninterrupted),
            (Mode::Segmented, &self.segmented),
            (Mode::Streamed, &self.streamed),
        ]
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Divergence {
    pub mode: Option<Mode>,
    pub detail: String,
}

/// The report a consumer checks. Unknown fields are rejected on read, so a
/// report cannot add a claim the schema does not carry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Report {
    pub schema: String,
    pub evidence_class: String,
    pub verdict: Verdict,
    pub profile: String,
    pub full_abi_profile_id: String,
    pub wasm_feature_profile: String,
    pub spacewasm_revision: String,
    pub source_archive_blake3: String,
    pub wasmtime_version: String,
    pub hostcall_model: HostcallModel,
    pub bounds: Bounds,
    pub module_blake3: String,
    pub input_blake3: String,
    pub probe_blake3: String,
    pub reference: Row,
    pub reference_fuel_consumed: u64,
    pub interpreter: Interpreter,
    pub divergence: Option<Divergence>,
    pub non_claims: Vec<String>,
}

/// Case identities bound into the report.
pub struct CaseIdentity<'a> {
    pub full_abi_profile_id: &'a str,
    pub module: &'a [u8],
    pub input: &'a [u8],
    pub probe: &'a [u8],
}

/// Compare the reference row with every mode and the cumulative fuel, and
/// build the report. The first difference decides a divergence.
// r[impl chaoscontrol.spacewasm_full_abi.evidence]
pub fn report(
    identity: &CaseIdentity<'_>,
    reference: Row,
    reference_fuel_consumed: u64,
    interpreter: Interpreter,
) -> Report {
    let row_divergence = interpreter
        .modes()
        .into_iter()
        .find(|(_, record)| record.row != reference)
        .map(|(mode, _)| Divergence {
            mode: Some(mode),
            detail: "normalized row differs from the Wasmtime reference".into(),
        });
    let divergence = row_divergence.or_else(|| {
        check_fuel(
            reference.outcome,
            &interpreter.uninterrupted.fuel,
            &interpreter.segmented.fuel,
            &interpreter.streamed.fuel,
        )
        .err()
        .map(|mismatch| Divergence {
            mode: None,
            detail: mismatch.to_string(),
        })
    });
    Report {
        schema: REPORT_SCHEMA.to_owned(),
        evidence_class: EVIDENCE_CLASS.to_owned(),
        verdict: if divergence.is_none() {
            Verdict::Match
        } else {
            Verdict::Divergence
        },
        profile: PILOT_PROFILE.to_owned(),
        full_abi_profile_id: identity.full_abi_profile_id.to_owned(),
        wasm_feature_profile: WASM_FEATURE_PROFILE.to_owned(),
        spacewasm_revision: SPACEWASM_REVISION.to_owned(),
        source_archive_blake3: SOURCE_ARCHIVE_BLAKE3.to_owned(),
        wasmtime_version: WASMTIME_VERSION.to_owned(),
        hostcall_model: hostcall_model(),
        bounds: BOUNDS,
        module_blake3: blake3::hash(identity.module).to_hex().to_string(),
        input_blake3: blake3::hash(identity.input).to_hex().to_string(),
        probe_blake3: blake3::hash(identity.probe).to_hex().to_string(),
        reference,
        reference_fuel_consumed,
        interpreter,
        divergence,
        non_claims: NON_CLAIMS.iter().map(|claim| (*claim).to_owned()).collect(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ReportIssue {
    #[error("report does not parse under the closed schema: {0}")]
    Shape(String),
    #[error("report field {0} differs from the per-case contract")]
    Contract(&'static str),
    #[error("report omits non-claim {0}")]
    MissingNonClaim(&'static str),
    #[error("report verdict disagrees with its rows and fuel")]
    Verdict,
}

/// Consumer-side check: the closed schema, the exact contract constants and
/// bounds, every non-claim, and a verdict recomputed from the report's own
/// rows and fuel. Any extra field, such as a correctness or release claim,
/// fails the closed schema.
// r[impl chaoscontrol.spacewasm_full_abi.evidence]
pub fn validate_report(value: &serde_json::Value) -> Result<Report, ReportIssue> {
    let report: Report = serde_json::from_value(value.clone())
        .map_err(|error| ReportIssue::Shape(error.to_string()))?;
    let checks = [
        (report.schema == REPORT_SCHEMA, "schema"),
        (report.evidence_class == EVIDENCE_CLASS, "evidence_class"),
        (report.profile == PILOT_PROFILE, "profile"),
        (
            report.wasm_feature_profile == WASM_FEATURE_PROFILE,
            "wasm_feature_profile",
        ),
        (
            report.spacewasm_revision == SPACEWASM_REVISION,
            "spacewasm_revision",
        ),
        (
            report.source_archive_blake3 == SOURCE_ARCHIVE_BLAKE3,
            "source_archive_blake3",
        ),
        (
            report.wasmtime_version == WASMTIME_VERSION,
            "wasmtime_version",
        ),
        (report.hostcall_model == hostcall_model(), "hostcall_model"),
        (report.bounds == BOUNDS, "bounds"),
    ];
    if let Some((_, field)) = checks.iter().find(|(matched, _)| !matched) {
        return Err(ReportIssue::Contract(field));
    }
    if let Some(claim) = NON_CLAIMS
        .iter()
        .find(|claim| !report.non_claims.iter().any(|value| value == *claim))
    {
        return Err(ReportIssue::MissingNonClaim(claim));
    }
    let recomputed = self::report(
        &CaseIdentity {
            full_abi_profile_id: &report.full_abi_profile_id,
            module: &[],
            input: &[],
            probe: &[],
        },
        report.reference.clone(),
        report.reference_fuel_consumed,
        report.interpreter.clone(),
    );
    if recomputed.verdict != report.verdict
        || (report.verdict == Verdict::Match) != report.divergence.is_none()
    {
        return Err(ReportIssue::Verdict);
    }
    Ok(report)
}

/// Re-export each defined global so the reference can observe private state.
/// Returns the original bytes when the module defines no global.
// r[impl chaoscontrol.spacewasm_full_abi.functional_core]
pub fn export_globals(bytes: &[u8]) -> Result<(Vec<u8>, Vec<String>), String> {
    let mut globals = 0;
    let mut exports = Vec::new();
    for payload in Parser::new(0).parse_all(bytes) {
        match payload.map_err(|error| error.to_string())? {
            Payload::GlobalSection(reader) => globals = reader.count(),
            Payload::ExportSection(reader) => {
                for export in reader {
                    let export = export.map_err(|error| error.to_string())?;
                    let kind = match export.kind {
                        ExternalKind::Func => 0,
                        ExternalKind::Table => 1,
                        ExternalKind::Memory => 2,
                        ExternalKind::Global => 3,
                        _ => return Err("unsupported export kind".into()),
                    };
                    exports.push((export.name.to_owned(), kind, export.index));
                }
            }
            _ => {}
        }
    }
    if globals == 0 {
        return Ok((bytes.to_vec(), Vec::new()));
    }
    let names: Vec<String> = (0..globals)
        .map(|index| format!("{GLOBAL_EXPORT_PREFIX}{index}"))
        .collect();
    if exports
        .iter()
        .any(|(name, _, _)| name.starts_with(GLOBAL_EXPORT_PREFIX))
    {
        return Err("module already uses the reserved observation export prefix".into());
    }
    exports.extend((0..globals).map(|index| (names[index as usize].clone(), 3, index)));
    let mut section = Vec::new();
    leb(exports.len() as u32, &mut section);
    for (name, kind, index) in &exports {
        leb(name.len() as u32, &mut section);
        section.extend_from_slice(name.as_bytes());
        section.push(*kind);
        leb(*index, &mut section);
    }
    Ok((replace_export_section(bytes, &section)?, names))
}

fn replace_export_section(bytes: &[u8], payload: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = bytes.get(..8).ok_or("truncated module header")?.to_vec();
    let mut cursor = 8;
    let mut emitted = false;
    while cursor < bytes.len() {
        let start = cursor;
        let id = bytes[cursor];
        cursor += 1;
        let length = read_leb(bytes, &mut cursor)?;
        let end = cursor
            .checked_add(length)
            .filter(|end| *end <= bytes.len())
            .ok_or("section exceeds module")?;
        // Export (7) precedes start, element, data count, code and data.
        if !emitted && id != 0 && id >= 7 {
            out.push(7);
            leb(payload.len() as u32, &mut out);
            out.extend_from_slice(payload);
            emitted = true;
        }
        if id != 7 {
            out.extend_from_slice(&bytes[start..end]);
        }
        cursor = end;
    }
    if !emitted {
        out.push(7);
        leb(payload.len() as u32, &mut out);
        out.extend_from_slice(payload);
    }
    Ok(out)
}

fn leb(mut value: u32, out: &mut Vec<u8>) {
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        if value == 0 {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

fn read_leb(bytes: &[u8], cursor: &mut usize) -> Result<usize, String> {
    let mut result = 0_usize;
    for shift in (0..35).step_by(7) {
        let byte = *bytes.get(*cursor).ok_or("truncated section length")?;
        *cursor += 1;
        result |= usize::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Ok(result);
        }
    }
    Err("section length overflow".into())
}

pub fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        text.push(DIGITS[usize::from(byte >> 4)] as char);
        text.push(DIGITS[usize::from(byte & 0x0f)] as char);
    }
    text
}

fn unhex(text: &str) -> Result<Vec<u8>, Unsupported> {
    let invalid = || Unsupported::ProbeObservation("invalid lowercase hex".into());
    let (pairs, rest) = text.as_bytes().as_chunks::<2>();
    if !rest.is_empty() {
        return Err(invalid());
    }
    let digit = |byte: u8| match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        _ => None,
    };
    pairs
        .iter()
        .map(|&[high, low]| {
            let high = digit(high).ok_or_else(invalid)?;
            let low = digit(low).ok_or_else(invalid)?;
            Ok(high << 4 | low)
        })
        .collect()
}

#[cfg(test)]
mod tests;
