use super::*;

const TRUE: &str = "81";
// Canonical `<sample 1>` is not needed; canonical `#t` doubles as a request.
const REQUEST: &[u8] = &[0x81];

fn exchange(request: &[u8]) -> Exchange {
    let mut run = fixed_script().start();
    run.answer("assert", request).unwrap();
    let exchange = *run.transcript().next().unwrap();
    exchange
}

fn observation(ending: Ending) -> EngineObservation {
    EngineObservation {
        ending,
        transcript: vec![exchange(REQUEST)],
        memory: vec![0; 65_536],
        globals: vec![GlobalRow {
            value_type: "i32".into(),
            bits: "00000001".into(),
        }],
    }
}

fn fuel(
    slice_fuel: u64,
    segments: u64,
    boundaries: u64,
    granted: u64,
    invocations: u64,
) -> FuelRecord {
    FuelRecord {
        slice_fuel,
        segments,
        fuel_boundaries: boundaries,
        fuel_granted: granted,
        invocations,
    }
}

/// Seven instructions over three invocations: one-instruction segments, and
/// one slice per invocation in the uninterrupted mode.
fn completed_fuel() -> [FuelRecord; 3] {
    let instructionwise = fuel(1, 7, 4, 7, 3);
    [
        fuel(1_000, 3, 0, 3_000, 3),
        instructionwise,
        instructionwise,
    ]
}

fn probe(mode: Mode) -> ProbeReport {
    ProbeReport {
        schema: PROBE_SCHEMA.into(),
        source_revision: SPACEWASM_REVISION.into(),
        source_archive_blake3: SOURCE_ARCHIVE_BLAKE3.into(),
        mode,
        module_bytes: 121,
        input_bytes: 1,
        ending: ProbeEnding::Returned,
        trap_class: None,
        output_hex: TRUE.into(),
        hostcalls: vec![ProbeHostcall {
            name: "assert".into(),
            request_hex: hex(REQUEST),
            reply_hex: TRUE.into(),
        }],
        memory_hex: hex(&[0; 65_536]),
        globals: vec![GlobalRow {
            value_type: "i32".into(),
            bits: "00000001".into(),
        }],
        fuel: fuel(mode.slice_fuel(), 7, 4, 7, 3),
        detail: String::new(),
    }
}

fn matching_report() -> Report {
    let reference = normalize(observation(Ending::Returned(vec![0x81]))).unwrap();
    let [uninterrupted, segmented, streamed] = completed_fuel();
    let record = |fuel| ModeRecord {
        row: reference.clone(),
        fuel,
    };
    report(
        &CaseIdentity {
            full_abi_profile_id: "molten-abi-v1-wasmtime-49-0-5",
            module: b"module",
            input: &[0x81],
            probe: b"probe",
        },
        reference.clone(),
        42,
        Interpreter {
            uninterrupted: record(uninterrupted),
            segmented: record(segmented),
            streamed: record(streamed),
        },
    )
}

// r[verify chaoscontrol.spacewasm_full_abi.evidence]
#[test]
fn bounds_are_the_exact_consumer_cohort() {
    let consumer = serde_json::json!({"module_bytes":65536,"input_bytes":64512,"report_bytes":1048576,
        "process_seconds":30,"reference_fuel":100000,"segment_fuel":1,"uninterrupted_slice_fuel":1000,
        "memory_bytes":65536,"hostcalls":64,"reference_stack_bytes":65536,"segments":100008});
    assert_eq!(serde_json::to_value(BOUNDS).unwrap(), consumer);
    let model = hostcall_model();
    assert_eq!((model.reply_hex.as_str(), model.reply_offset), (TRUE, 4096));
}

// r[verify chaoscontrol.spacewasm_full_abi.functional_core]
#[test]
fn normalization_classifies_output_pointers_and_resource_endings() {
    let completed = normalize(observation(Ending::Returned(vec![0x81]))).unwrap();
    assert_eq!(completed.outcome, Outcome::Completed);
    assert_eq!(completed.output_hex, TRUE);
    assert_eq!(completed.hostcalls[0].name, "assert");
    assert_eq!(
        completed.hostcalls[0].reply_blake3,
        blake3::hash(&[0x81]).to_hex().to_string()
    );
    let invalid = normalize(observation(Ending::Returned(vec![0xff]))).unwrap();
    assert_eq!(
        (invalid.outcome, invalid.output_hex.as_str()),
        (Outcome::InvalidOutput, "ff")
    );
    for (ending, outcome) in [
        (Ending::InputRange, Outcome::InvalidInputPointer),
        (
            Ending::Hostcall(RequestTrap::RequestRange),
            Outcome::InvalidInputPointer,
        ),
        (Ending::OutputRange, Outcome::InvalidOutputPointer),
        (Ending::StackLimit, Outcome::StackLimit),
        (Ending::FuelExhausted, Outcome::FuelExhausted),
    ] {
        let row = normalize(observation(ending)).unwrap();
        assert_eq!(
            (row.outcome, row.trap_class, row.output_hex.as_str()),
            (outcome, None, "")
        );
    }
    let trap = normalize(observation(Ending::Trap(TrapClass::Unreachable))).unwrap();
    assert_eq!(trap.trap_class, Some(TrapClass::Unreachable));
    let denied = normalize(EngineObservation {
        ending: Ending::MemoryLimit,
        transcript: Vec::new(),
        memory: Vec::new(),
        globals: Vec::new(),
    })
    .unwrap();
    assert_eq!(denied.memory_blake3, blake3::hash(&[]).to_hex().to_string());
    for trap in [RequestTrap::NonCanonicalRequest, RequestTrap::CallBound] {
        assert_eq!(
            normalize(observation(Ending::Hostcall(trap))),
            Err(Unsupported::Hostcall(trap))
        );
    }
}

// r[verify chaoscontrol.spacewasm_full_abi.host]
#[test]
fn probe_requests_replay_through_the_reference_model() {
    let reference = normalize(observation(Ending::Returned(vec![0x81]))).unwrap();
    let (replayed, fuel_record) =
        probe_observation(&probe(Mode::Segmented), Mode::Segmented, 121, 1).unwrap();
    assert_eq!(normalize(replayed).unwrap(), reference);
    assert_eq!(fuel_record.segments, 7);

    let mut wrong_reply = probe(Mode::Segmented);
    wrong_reply.hostcalls[0].reply_hex = "80".into();
    assert_eq!(
        probe_observation(&wrong_reply, Mode::Segmented, 121, 1).unwrap_err(),
        Unsupported::ProbeReply
    );
    let mut noncanonical = probe(Mode::Segmented);
    noncanonical.hostcalls[0].request_hex = "8181".into();
    let (observed, _) = probe_observation(&noncanonical, Mode::Segmented, 121, 1).unwrap();
    assert_eq!(
        observed.ending,
        Ending::Hostcall(RequestTrap::NonCanonicalRequest)
    );
    assert!(normalize(observed).is_err());
    let mut undeclared = probe(Mode::Segmented);
    undeclared.hostcalls[0].name = "clock".into();
    let (observed, _) = probe_observation(&undeclared, Mode::Segmented, 121, 1).unwrap();
    assert_eq!(
        observed.ending,
        Ending::Hostcall(RequestTrap::UnexpectedCall)
    );
}

type Change = fn(&mut ProbeReport);

#[test]
fn probe_identity_and_shape_are_bound_to_the_case() {
    let changes: [(Change, &str); 6] = [
        (
            |report| report.schema = "chaoscontrol.spacewasm-molten-abi-probe.v1".into(),
            "schema",
        ),
        (
            |report| report.source_revision = "0".repeat(40),
            "source_revision",
        ),
        (
            |report| report.source_archive_blake3 = "0".repeat(64),
            "source_archive_blake3",
        ),
        (|report| report.mode = Mode::Streamed, "mode"),
        (|report| report.module_bytes = 120, "module_bytes"),
        (|report| report.fuel.slice_fuel = 1_000, "slice_fuel"),
    ];
    for (change, field) in changes {
        let mut report = probe(Mode::Segmented);
        change(&mut report);
        assert_eq!(
            probe_observation(&report, Mode::Segmented, 121, 1).unwrap_err(),
            Unsupported::ProbeIdentity(field)
        );
    }
    let mut classless = probe(Mode::Segmented);
    classless.ending = ProbeEnding::Trap;
    classless.output_hex.clear();
    assert!(probe_observation(&classless, Mode::Segmented, 121, 1).is_err());
    let mut stray_output = probe(Mode::Segmented);
    stray_output.ending = ProbeEnding::StackLimit;
    assert!(probe_observation(&stray_output, Mode::Segmented, 121, 1).is_err());
    let mut unsupported = probe(Mode::Segmented);
    unsupported.ending = ProbeEnding::Unsupported;
    unsupported.output_hex.clear();
    assert!(probe_observation(&unsupported, Mode::Segmented, 121, 1).is_err());
    let mut uppercase = probe(Mode::Segmented);
    uppercase.output_hex = "8A".into();
    assert!(probe_observation(&uppercase, Mode::Segmented, 121, 1).is_err());
}

// r[verify chaoscontrol.spacewasm_full_abi.fuel]
#[test]
fn cumulative_fuel_is_exact_instructionwise_and_never_replenished() {
    let [uninterrupted, segmented, streamed] = completed_fuel();
    check_fuel(Outcome::Completed, &uninterrupted, &segmented, &streamed).unwrap();
    // The allocation finishes in one instruction; the run spends the rest.
    let exhausted = fuel(1, 100_000, 99_999, 100_000, 2);
    let exhausted_slices = fuel(1_000, 100, 99, 100_000, 2);
    check_fuel(
        Outcome::FuelExhausted,
        &exhausted_slices,
        &exhausted,
        &exhausted,
    )
    .unwrap();
    let denied = fuel(1, 0, 0, 0, 0);
    check_fuel(
        Outcome::MemoryLimit,
        &fuel(1_000, 0, 0, 0, 0),
        &denied,
        &denied,
    )
    .unwrap();

    let streamed_more = fuel(1, 8, 5, 8, 3);
    assert_eq!(
        check_fuel(
            Outcome::Completed,
            &uninterrupted,
            &segmented,
            &streamed_more
        ),
        Err(FuelMismatch::Instructionwise)
    );
    let replenished = fuel(1_000, 101, 100, 100_001, 1);
    assert_eq!(
        check_fuel(Outcome::Completed, &replenished, &segmented, &streamed),
        Err(FuelMismatch::Bounds("uninterrupted"))
    );
    let undercounted = fuel(1_000, 3, 0, 6, 3);
    assert_eq!(
        check_fuel(Outcome::Completed, &undercounted, &segmented, &streamed),
        Err(FuelMismatch::Uninterrupted)
    );
    // Seven instructions cannot cross a 1,000-fuel slice boundary.
    let overcounted = fuel(1_000, 4, 1, 4_000, 3);
    assert_eq!(
        check_fuel(Outcome::Completed, &overcounted, &segmented, &streamed),
        Err(FuelMismatch::Uninterrupted)
    );
    let unfinished = fuel(1, 7, 5, 7, 3);
    assert_eq!(
        check_fuel(Outcome::Completed, &uninterrupted, &unfinished, &unfinished),
        Err(FuelMismatch::Invocations("segmented"))
    );
    let early = fuel(1, 99_999, 99_998, 99_999, 2);
    assert_eq!(
        check_fuel(Outcome::FuelExhausted, &exhausted_slices, &early, &early),
        Err(FuelMismatch::Exhaustion)
    );
}

// r[verify chaoscontrol.spacewasm_full_abi.evidence]
// r[verify chaoscontrol.spacewasm_full_abi.consumer_report]
#[test]
fn matching_report_validates_and_carries_the_consumer_fields() {
    let report = matching_report();
    assert_eq!(report.verdict, Verdict::Match);
    let value = serde_json::to_value(&report).unwrap();
    validate_report(&value).unwrap();
    for (pointer, expected) in [
        ("/schema", REPORT_SCHEMA),
        ("/evidence_class", EVIDENCE_CLASS),
        ("/profile", PILOT_PROFILE),
        ("/wasm_feature_profile", "wasm1"),
        ("/verdict", "match"),
        ("/wasmtime_version", "49.0.5"),
        ("/source_archive_blake3", SOURCE_ARCHIVE_BLAKE3),
        ("/spacewasm_revision", SPACEWASM_REVISION),
    ] {
        assert_eq!(
            value.pointer(pointer).and_then(|v| v.as_str()),
            Some(expected)
        );
    }
    assert_eq!(
        value.pointer("/input_blake3").and_then(|v| v.as_str()),
        Some(blake3::hash(&[0x81]).to_hex().as_str())
    );
    for mode in ["uninterrupted", "segmented", "streamed"] {
        assert_eq!(
            value.pointer(&format!("/interpreter/{mode}/row")),
            value.get("reference")
        );
    }
    let row = &value["reference"];
    assert_eq!(row["trap_class"], serde_json::Value::Null);
    assert!(row["hostcalls"].is_array() && row["globals"].is_array());
}

// r[verify chaoscontrol.spacewasm_full_abi.evidence]
#[test]
fn divergent_rows_or_fuel_never_match() {
    let mut row_divergence = matching_report();
    row_divergence.interpreter.streamed.row.memory_blake3 = "0".repeat(64);
    let recomputed = report(
        &CaseIdentity {
            full_abi_profile_id: "p",
            module: &[],
            input: &[],
            probe: &[],
        },
        row_divergence.reference.clone(),
        0,
        row_divergence.interpreter.clone(),
    );
    assert_eq!(recomputed.verdict, Verdict::Divergence);
    assert_eq!(recomputed.divergence.unwrap().mode, Some(Mode::Streamed));
    let mut fuel_divergence = matching_report();
    fuel_divergence.interpreter.streamed.fuel.fuel_granted += 1;
    let recomputed = report(
        &CaseIdentity {
            full_abi_profile_id: "p",
            module: &[],
            input: &[],
            probe: &[],
        },
        fuel_divergence.reference.clone(),
        0,
        fuel_divergence.interpreter.clone(),
    );
    assert_eq!(recomputed.verdict, Verdict::Divergence);
    assert_eq!(recomputed.divergence.unwrap().mode, None);
}

// r[verify chaoscontrol.spacewasm_full_abi.evidence]
#[test]
fn overclaiming_or_drifted_reports_are_rejected() {
    let base = serde_json::to_value(matching_report()).unwrap();
    let mut claims = base.clone();
    claims["claims"] = serde_json::json!(["spacewasm-correctness"]);
    assert!(matches!(
        validate_report(&claims),
        Err(ReportIssue::Shape(_))
    ));
    let mut release = base.clone();
    release["reference"]["release_eligible"] = serde_json::json!(true);
    assert!(matches!(
        validate_report(&release),
        Err(ReportIssue::Shape(_))
    ));
    let mut stack = base.clone();
    stack["bounds"]["reference_stack_bytes"] = serde_json::json!(524_288);
    assert_eq!(
        validate_report(&stack),
        Err(ReportIssue::Contract("bounds"))
    );
    let mut class = base.clone();
    class["evidence_class"] = serde_json::json!("spacewasm-wasmtime-equivalence");
    assert_eq!(
        validate_report(&class),
        Err(ReportIssue::Contract("evidence_class"))
    );
    let mut engine = base.clone();
    engine["wasmtime_version"] = serde_json::json!("45.0.0");
    assert_eq!(
        validate_report(&engine),
        Err(ReportIssue::Contract("wasmtime_version"))
    );
    let mut dropped = base.clone();
    dropped["non_claims"]
        .as_array_mut()
        .unwrap()
        .retain(|claim| claim != "not-release-eligibility");
    assert_eq!(
        validate_report(&dropped),
        Err(ReportIssue::MissingNonClaim("not-release-eligibility"))
    );
    let mut forged = base.clone();
    forged["interpreter"]["segmented"]["row"]["outcome"] = serde_json::json!("trap");
    forged["interpreter"]["segmented"]["row"]["trap_class"] = serde_json::json!("unreachable");
    assert_eq!(validate_report(&forged), Err(ReportIssue::Verdict));
}

#[test]
fn global_observation_exports_are_added_only_to_the_engine_copy() {
    // (memory (export "memory") 1 1) (global (mut i32) (i32.const 7))
    let module = [
        b"\0asm\x01\0\0\0".as_slice(),
        &[5, 4, 1, 1, 1, 1],
        &[6, 6, 1, 0x7f, 1, 0x41, 7, 0x0b],
        &[7, 10, 1, 6],
        b"memory",
        &[2, 0],
    ]
    .concat();
    let (observed, names) = export_globals(&module).unwrap();
    assert_eq!(names, ["__chaoscontrol_global_0"]);
    wasmparser::Validator::new()
        .validate_all(&observed)
        .unwrap();
    let exported: Vec<(String, ExternalKind, u32)> = Parser::new(0)
        .parse_all(&observed)
        .filter_map(|payload| match payload.unwrap() {
            Payload::ExportSection(reader) => Some(
                reader
                    .into_iter()
                    .map(|export| {
                        let export = export.unwrap();
                        (export.name.to_owned(), export.kind, export.index)
                    })
                    .collect::<Vec<_>>(),
            ),
            _ => None,
        })
        .flatten()
        .collect();
    assert_eq!(
        exported,
        [
            ("memory".to_owned(), ExternalKind::Memory, 0),
            (
                "__chaoscontrol_global_0".to_owned(),
                ExternalKind::Global,
                0
            )
        ]
    );
    let without_globals = [
        b"\0asm\x01\0\0\0".as_slice(),
        &[5, 4, 1, 1, 1, 1],
        &[7, 10, 1, 6],
        b"memory",
        &[2, 0],
    ]
    .concat();
    assert_eq!(
        export_globals(&without_globals).unwrap(),
        (without_globals, Vec::new())
    );
    let reserved = [
        b"\0asm\x01\0\0\0".as_slice(),
        &[6, 6, 1, 0x7f, 1, 0x41, 7, 0x0b],
        &[7, 27, 1, 23],
        b"__chaoscontrol_global_9",
        &[3, 0],
    ]
    .concat();
    assert!(export_globals(&reserved).is_err());
}
