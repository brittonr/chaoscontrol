use super::{
    encode_with_run, hostcall, profile, roundtrip, AdmittedCase, CaseDenial, DiagnosticObservation,
    Terminal,
};
use crate::full_abi::differential::{
    self, GlobalRow, HostcallRow, Outcome, Row, TrapClass, BOUNDS,
};
use crate::full_abi::host::{DeclaredCall, RequestTrap};
use crate::full_abi::wasmtime;

// local.get input pointer; local.get input length; call the admitted import.
const CALL_ASSERT: &[u8] = &[0x20, 0, 0x20, 1, 0x10, 0, 0x0b];

fn value(text: &str) -> preserves::IOValue {
    preserves::read_iovalue_text(text, false).unwrap()
}

fn assert_case(code: &[u8], expected: &str) -> DiagnosticObservation {
    let request = value("<sample 1>");
    let reply = value("<reply 2>");
    let calls = [DeclaredCall {
        name: "assert",
        request: &request,
        reply: &reply,
        is_pause_requested: true,
    }];
    let module = encode_with_run(&hostcall(), code);
    let profile = profile();
    let case = AdmittedCase::admit(&profile, &module, &request, &value(expected), &calls).unwrap();
    wasmtime::run(&case).unwrap()
}

// r[verify chaoscontrol.spacewasm_full_abi.host]
#[test]
fn selected_import_exchanges_canonical_bytes_with_the_reference_engine() {
    let observation = assert_case(CALL_ASSERT, "<reply 2>");
    let request = preserves::write_iovalue_packed(&value("<sample 1>"), false).unwrap();
    let output = preserves::write_iovalue_packed(&value("<reply 2>"), false).unwrap();
    let [exchange] = observation.transcript.as_slice() else {
        panic!("expected one executed hostcall")
    };
    assert_eq!(exchange.request_blake3, blake3::hash(&request));
    assert_eq!(exchange.reply_blake3, blake3::hash(&output));
    assert!(exchange.is_pause_requested);
    assert_eq!(
        observation.terminal,
        Terminal::Completed {
            output_blake3: blake3::hash(&output),
            output_bytes: output.len() as u32
        }
    );
    assert!(observation.fuel_consumed > 0);
}

#[test]
fn extra_request_byte_traps_without_a_reply_but_output_mismatch_retains_the_call() {
    // Add one to the exact request length before calling the real host import.
    let shifted = [0x20, 0, 0x20, 1, 0x41, 1, 0x6a, 0x10, 0, 0x0b];
    let denied = assert_case(&shifted, "<reply 2>");
    assert_eq!(
        denied.terminal,
        Terminal::Hostcall(RequestTrap::RequestBytes)
    );
    assert!(denied.transcript.is_empty());
    let wrong_output = assert_case(CALL_ASSERT, "<reply 3>");
    assert_eq!(wrong_output.terminal, Terminal::OutputMismatch);
    assert_eq!(
        wrong_output.transcript[0].reply_blake3,
        blake3::hash(&preserves::write_iovalue_packed(&value("<reply 2>"), false).unwrap())
    );
}

#[test]
fn bounded_engine_distinguishes_fuel_stack_memory_and_abi_outcomes() {
    // The diagnostic functions below respectively loop, recurse, load beyond
    // the single page, return a negative pointer, and execute unreachable.
    let cases: &[(&[u8], u64, Terminal)] = &[
        (
            &[0x03, 0x40, 0x0c, 0, 0x0b, 0, 0x0b],
            64,
            Terminal::FuelExhausted,
        ),
        (
            &[0x20, 0, 0x20, 1, 0x10, 2, 0x42, 1, 0x7c, 0x0b],
            10_000_000,
            Terminal::StackLimit,
        ),
        (
            &[0x41, 0x7f, 0x28, 2, 0, 0xad, 0x0b],
            1024,
            Terminal::MemoryTrap,
        ),
        (&[0x42, 0x7f, 0x0b], 1024, Terminal::OutputRange),
        (&[0, 0x0b], 1024, Terminal::GuestTrap),
    ];
    let data = value("true");
    for &(body, fuel, terminal) in cases {
        let mut profile = profile();
        profile.bounds.wasmtime_fuel = fuel;
        let module = encode_with_run(&roundtrip(), body);
        let case = AdmittedCase::admit(&profile, &module, &data, &data, &[]).unwrap();
        let result = wasmtime::run(&case).unwrap();
        assert_eq!(result.terminal, terminal);
        assert!((1..=fuel).contains(&result.fuel_consumed));
    }
}

#[test]
fn name_only_or_ambient_import_is_denied_before_reference_execution() {
    let mut fixture = hostcall();
    fixture.imports[0] = ("wasi_snapshot_preview1", "assert", 0);
    let module = encode_with_run(&fixture, CALL_ASSERT);
    let input = value("true");
    let profile = profile();
    let rejected = AdmittedCase::admit(&profile, &module, &input, &input, &[]);
    assert!(matches!(rejected, Err(CaseDenial::Module(_))));
}

// Mantle's `packInput`: return the input buffer itself as the output descriptor.
const ECHO: &[u8] = &[0x20, 0, 0xad, 0x42, 32, 0x86, 0x20, 1, 0xad, 0x84, 0x0b];
// Mantle's hostcall member: assert the input, drop the reply, echo the input.
const ASSERT_THEN_ECHO: &[u8] = &[
    0x20, 0, 0x20, 1, 0x10, 0, 0x1a, 0x20, 0, 0xad, 0x42, 32, 0x86, 0x20, 1, 0xad, 0x84, 0x0b,
];
// `molten_run` calls itself before adding one: non-tail recursion.
const RECURSE: &[u8] = &[0x20, 0, 0x20, 1, 0x10, 2, 0x42, 1, 0x7c, 0x0b];

fn reference(shape: &super::Shape, run: &[u8]) -> (Row, u64) {
    let module = encode_with_run(shape, run);
    let admission = super::admit_full_abi_module(&profile(), &module).unwrap();
    let (observation, fuel) = wasmtime::reference(&module, &admission, &[0x81]).unwrap();
    (differential::normalize(observation).unwrap(), fuel)
}

// r[verify chaoscontrol.spacewasm_full_abi.host]
#[test]
fn reference_observes_output_transcript_and_final_memory() {
    let (row, fuel) = reference(&roundtrip(), ECHO);
    assert_eq!(
        (row.outcome, row.output_hex.as_str()),
        (Outcome::Completed, "81")
    );
    assert!(row.hostcalls.is_empty() && row.globals.is_empty());
    let mut memory = vec![0_u8; 65_536];
    memory[1024] = 0x81;
    assert_eq!(
        row.memory_blake3,
        blake3::hash(&memory).to_hex().to_string()
    );
    assert!((1..BOUNDS.reference_fuel).contains(&fuel));

    let (row, _) = reference(&hostcall(), ASSERT_THEN_ECHO);
    assert_eq!(row.outcome, Outcome::Completed);
    let digest = blake3::hash(&[0x81]).to_hex().to_string();
    assert_eq!(
        row.hostcalls,
        [HostcallRow {
            name: "assert".into(),
            request_blake3: digest.clone(),
            reply_blake3: digest,
        }]
    );
    memory[4096] = 0x81;
    assert_eq!(
        row.memory_blake3,
        blake3::hash(&memory).to_hex().to_string()
    );
}

// r[verify chaoscontrol.spacewasm_full_abi.scenarios]
#[test]
fn reference_classifies_the_negative_member_shapes() {
    // molten-abi-invalid-pointer: i64.const -4294967295 (pointer u32::MAX, length 1).
    let invalid_pointer = [0x42, 0x81, 0x80, 0x80, 0x80, 0x70, 0x0b];
    // molten-abi-invalid-output: i64.const 1 (pointer 0, length 1; byte 0 is not Preserves).
    let invalid_output = [0x42, 1, 0x0b];
    let loop_forever = [0x03, 0x40, 0x0c, 0, 0x0b, 0, 0x0b];
    let divide = [0x42, 1, 0x42, 0, 0x7f, 0x0b];
    for (run, outcome, trap_class) in [
        (&invalid_pointer[..], Outcome::InvalidOutputPointer, None),
        (&invalid_output[..], Outcome::InvalidOutput, None),
        (&loop_forever[..], Outcome::FuelExhausted, None),
        (
            &[0x00, 0x0b][..],
            Outcome::Trap,
            Some(TrapClass::Unreachable),
        ),
        (&divide[..], Outcome::Trap, Some(TrapClass::DivideByZero)),
    ] {
        let (row, fuel) = reference(&roundtrip(), run);
        assert_eq!((row.outcome, row.trap_class), (outcome, trap_class));
        if outcome == Outcome::FuelExhausted {
            assert_eq!(fuel, BOUNDS.reference_fuel);
        }
    }
    let (row, _) = reference(&roundtrip(), &invalid_output);
    assert_eq!(row.output_hex, "00");
    let mut request_range = hostcall();
    request_range.imports = vec![("molten:hostcall", "send", 0)];
    // send(pointer 65535, length 2) leaves guest memory.
    let (row, _) = reference(
        &request_range,
        &[0x41, 0xff, 0xff, 3, 0x41, 2, 0x10, 0, 0x0b],
    );
    assert_eq!(row.outcome, Outcome::InvalidInputPointer);
    assert!(row.hostcalls.is_empty());
}

// The stack-bound decision: at the bound's 64 KiB the recursion member
// overflows well inside the 100,000-unit fuel budget.
// r[verify chaoscontrol.spacewasm_full_abi.scenarios]
#[test]
fn stack_limit_member_ends_on_the_stack_bound_not_on_fuel() {
    assert_eq!(wasmtime::REFERENCE_STACK_BYTES, 65_536);
    let (row, fuel) = reference(&roundtrip(), RECURSE);
    eprintln!(
        "stack-limit reference: {} bytes of Wasm stack, {fuel} of {} fuel",
        wasmtime::REFERENCE_STACK_BYTES,
        BOUNDS.reference_fuel
    );
    assert_eq!((row.outcome, row.trap_class), (Outcome::StackLimit, None));
    assert!(fuel < BOUNDS.reference_fuel / 4, "{fuel}");
}

// r[verify chaoscontrol.spacewasm_full_abi.scenarios]
#[test]
fn private_globals_are_observed_after_both_deallocations() {
    // Mantle's post-dealloc-state member: dealloc bumps a private counter.
    let module = encode_with_globals(ECHO);
    let admission = super::admit_full_abi_module(&profile(), &module).unwrap();
    let (observation, _) = wasmtime::reference(&module, &admission, &[0x81]).unwrap();
    let row = differential::normalize(observation).unwrap();
    assert_eq!(row.outcome, Outcome::Completed);
    assert_eq!(
        row.globals,
        [GlobalRow {
            value_type: "i32".into(),
            bits: "00000001".into(),
        }]
    );
}

/// The roundtrip shape plus `(global (mut i32) (i32.const 0))`, whose dealloc
/// increments the global; the output aliases the input, so it runs once.
fn encode_with_globals(run: &[u8]) -> Vec<u8> {
    let plain = encode_with_run(&roundtrip(), run);
    let mut out = plain[..8].to_vec();
    let mut cursor = 8;
    while cursor < plain.len() {
        let id = plain[cursor];
        let length = usize::from(plain[cursor + 1]);
        let section = &plain[cursor..cursor + 2 + length];
        cursor += 2 + length;
        match id {
            7 => {
                out.extend_from_slice(&[6, 6, 1, 0x7f, 1, 0x41, 0, 0x0b]);
                out.extend_from_slice(section);
            }
            10 => {
                // Replace dealloc's empty body with: global.get 0, i32.const 1, i32.add, global.set 0.
                let dealloc = [0x00, 0x23, 0, 0x41, 1, 0x6a, 0x24, 0, 0x0b];
                let alloc = [0x00, 0x41, 0x80, 0x08, 0x0b];
                let mut body = vec![3];
                for function in [&alloc[..], &dealloc[..], &[&[0x00][..], run].concat()[..]] {
                    body.push(function.len() as u8);
                    body.extend_from_slice(function);
                }
                out.push(10);
                out.push(body.len() as u8);
                out.extend(body);
            }
            _ => out.extend_from_slice(section),
        }
    }
    out
}
