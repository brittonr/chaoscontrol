//! Opt-in, uninterrupted Wasmtime 49.0.5 reference execution. No WASI or effects.

use ::wasmtime::{
    Caller, Config, Engine, Extern, Instance, Linker, Memory, Module, Store, StoreLimits,
    StoreLimitsBuilder, Trap, Val,
};

use super::case::span;
use super::differential::{self, Ending, EngineObservation, GlobalRow, TrapClass, BOUNDS};
use super::host::{RequestTrap, Run, Script};
use super::{
    AdmittedCase, DiagnosticObservation, FullAbiAdmission, Terminal, HOSTCALL_MODULE,
    HOSTCALL_NAMES, WASM_PAGE_BYTES,
};

/// Wasmtime's Wasm stack ceiling for every full-ABI run. The per-case report
/// binds it as `bounds.reference_stack_bytes`; at 64 KiB the
/// `molten-abi-stack-limit` recursion overflows far inside the fuel budget.
pub const REFERENCE_STACK_BYTES: usize = BOUNDS.reference_stack_bytes as usize;

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum HarnessIssue {
    #[error("cannot initialize the reference engine")]
    Engine,
    #[error("reference engine could not compile admitted bytes")]
    Compile,
    #[error("reference engine could not link the exact admitted imports")]
    Link,
    #[error("reference engine could not instantiate the admitted actor")]
    Instantiate,
    #[error("reference engine did not expose the admitted ABI")]
    Exports,
    #[error("reference engine failed without a recognized guest outcome")]
    Invocation,
    #[error("reference engine did not retain the configured cumulative fuel")]
    Fuel,
}

struct Host {
    run: Run,
    limits: StoreLimits,
}

/// Runs an admitted diagnostic case. A pause request is observed but does not
/// suspend the uninterrupted reference run. There is one budget for every call.
// r[impl chaoscontrol.spacewasm_full_abi.host]
pub fn run(case: &AdmittedCase<'_>) -> Result<DiagnosticObservation, HarnessIssue> {
    let fuel = case.profile.bounds.wasmtime_fuel;
    let memory_bytes = (case.admission.memory_maximum_pages * WASM_PAGE_BYTES) as usize;
    let (mut store, instance) = instantiate(
        case.module,
        &case.admission,
        &case.script,
        memory_bytes,
        fuel,
    )?;
    let terminal = match invoke_case(case, &instance, &mut store) {
        Ok(terminal) => terminal,
        Err(Stop::Guest(ending)) => scripted_terminal(ending)?,
        Err(Stop::Harness(issue)) => return Err(issue),
    };
    Ok(DiagnosticObservation {
        terminal,
        fuel_consumed: consumed(&store, fuel)?,
        transcript: store.data().run.transcript().copied().collect(),
    })
}

/// The per-case reference: the fixed reply model, the pilot bounds, and a full
/// observation of output, transcript, final memory and every defined global.
/// `module` must already be admitted; globals are observed through exports
/// added to an engine-only copy of the bytes.
// r[impl chaoscontrol.spacewasm_full_abi.host]
pub fn reference(
    module: &[u8],
    admission: &FullAbiAdmission,
    input: &[u8],
) -> Result<(EngineObservation, u64), HarnessIssue> {
    let (observed, globals) =
        differential::export_globals(module).map_err(|_| HarnessIssue::Compile)?;
    let fuel = BOUNDS.reference_fuel;
    let script = differential::fixed_script();
    let (mut store, instance) = instantiate(
        &observed,
        admission,
        &script,
        BOUNDS.memory_bytes as usize,
        fuel,
    )?;
    let memory = instance
        .get_memory(&mut store, "memory")
        .ok_or(HarnessIssue::Exports)?;
    let ending = match call_abi(&instance, memory, &mut store, input) {
        Ok(output) => Ending::Returned(output),
        Err(Stop::Guest(ending)) => ending,
        Err(Stop::Harness(issue)) => return Err(issue),
    };
    let globals = globals
        .iter()
        .map(|name| observe_global(&instance, &mut store, name))
        .collect::<Result<Vec<_>, _>>()?;
    let observation = EngineObservation {
        ending,
        transcript: store.data().run.transcript().copied().collect(),
        memory: memory.data(&store).to_vec(),
        globals,
    };
    Ok((observation, consumed(&store, fuel)?))
}

fn instantiate(
    module: &[u8],
    admission: &FullAbiAdmission,
    script: &Script,
    memory_bytes: usize,
    fuel: u64,
) -> Result<(Store<Host>, Instance), HarnessIssue> {
    let mut config = Config::new();
    config
        .consume_fuel(true)
        .max_wasm_stack(REFERENCE_STACK_BYTES)
        .wasm_backtrace_max_frames(None);
    let engine = Engine::new(&config).map_err(|_| HarnessIssue::Engine)?;
    let module = Module::new(&engine, module).map_err(|_| HarnessIssue::Compile)?;
    let limits = StoreLimitsBuilder::new()
        .memory_size(memory_bytes)
        .memories(1)
        .instances(1)
        .tables(0)
        .build();
    let mut store = Store::new(
        &engine,
        Host {
            run: script.start(),
            limits,
        },
    );
    store.limiter(|host| &mut host.limits);
    store.set_fuel(fuel).map_err(|_| HarnessIssue::Fuel)?;

    let mut linker = Linker::new(&engine);
    for name in HOSTCALL_NAMES {
        if admission.hostcalls.iter().any(|import| import == name) {
            linker
                .func_wrap(
                    HOSTCALL_MODULE,
                    name,
                    move |mut caller: Caller<'_, Host>, pointer: i32, length: i32| {
                        let memory = caller
                            .get_export("memory")
                            .and_then(Extern::into_memory)
                            .ok_or_else(|| {
                                ::wasmtime::format_err!("admitted guest memory is unavailable")
                            })?;
                        let (memory, host) = memory.data_and_store_mut(&mut caller);
                        host.run
                            .invoke(name, pointer, length, memory)
                            .map(|reply| reply.descriptor)
                            .map_err(::wasmtime::Error::new)
                    },
                )
                .map_err(|_| HarnessIssue::Link)?;
        }
    }
    let instance = linker
        .instantiate(&mut store, &module)
        .map_err(|_| HarnessIssue::Instantiate)?;
    Ok((store, instance))
}

fn consumed(store: &Store<Host>, fuel: u64) -> Result<u64, HarnessIssue> {
    let remaining = store.get_fuel().map_err(|_| HarnessIssue::Fuel)?;
    fuel.checked_sub(remaining).ok_or(HarnessIssue::Fuel)
}

fn invoke_case(
    case: &AdmittedCase<'_>,
    instance: &Instance,
    store: &mut Store<Host>,
) -> Result<Terminal, Stop> {
    let memory = instance
        .get_memory(&mut *store, "memory")
        .ok_or(Stop::Harness(HarnessIssue::Exports))?;
    let output = call_abi(instance, memory, store, &case.input)?;
    if let Err(terminal) = case.match_output(&output) {
        return Ok(terminal);
    }
    if !store.data().run.is_complete() {
        return Ok(Terminal::IncompleteHostcalls);
    }
    Ok(Terminal::Completed {
        output_blake3: blake3::hash(&output),
        output_bytes: output.len() as u32,
    })
}

/// Molten's call order: allocate and fill the input, run, copy the output,
/// release the input, then release a distinct output buffer exactly once.
fn call_abi(
    instance: &Instance,
    memory: Memory,
    store: &mut Store<Host>,
    input: &[u8],
) -> Result<Vec<u8>, Stop> {
    let missing_export = |_| Stop::Harness(HarnessIssue::Exports);
    let alloc = instance
        .get_typed_func::<i32, i32>(&mut *store, "molten_alloc")
        .map_err(missing_export)?;
    let dealloc = instance
        .get_typed_func::<(i32, i32), ()>(&mut *store, "molten_dealloc")
        .map_err(missing_export)?;
    let entry = instance
        .get_typed_func::<(i32, i32), i64>(&mut *store, "molten_run")
        .map_err(missing_export)?;

    let input_length = input.len() as i32;
    let input_pointer = alloc.call(&mut *store, input_length)?;
    // The pointer is an unsigned guest address.
    memory
        .write(&mut *store, input_pointer as u32 as usize, input)
        .map_err(|_| Stop::Guest(Ending::InputRange))?;
    let descriptor = entry.call(&mut *store, (input_pointer, input_length))? as u64;
    let output_pointer = (descriptor >> 32) as u32;
    let output_length = descriptor as u32;
    let output = span(output_pointer, output_length as usize)
        .and_then(|range| memory.data(&*store).get(range))
        .ok_or(Stop::Guest(Ending::OutputRange))?
        .to_vec();
    dealloc.call(&mut *store, (input_pointer, input_length))?;
    if output_pointer != input_pointer as u32 {
        dealloc.call(&mut *store, (output_pointer as i32, output_length as i32))?;
    }
    Ok(output)
}

fn observe_global(
    instance: &Instance,
    store: &mut Store<Host>,
    name: &str,
) -> Result<GlobalRow, HarnessIssue> {
    let value = instance
        .get_global(&mut *store, name)
        .ok_or(HarnessIssue::Exports)?
        .get(&mut *store);
    let (value_type, bits) = match value {
        Val::I32(value) => ("i32", format!("{:08x}", value as u32)),
        Val::I64(value) => ("i64", format!("{:016x}", value as u64)),
        Val::F32(bits) => ("f32", format!("{bits:08x}")),
        Val::F64(bits) => ("f64", format!("{bits:016x}")),
        _ => return Err(HarnessIssue::Exports),
    };
    Ok(GlobalRow {
        value_type: value_type.to_owned(),
        bits,
    })
}

/// The diagnostic scripted lane keeps its coarser terminal classes.
fn scripted_terminal(ending: Ending) -> Result<Terminal, HarnessIssue> {
    Ok(match ending {
        Ending::InputRange => Terminal::InputRange,
        Ending::OutputRange => Terminal::OutputRange,
        Ending::Hostcall(trap) => Terminal::Hostcall(trap),
        Ending::StackLimit => Terminal::StackLimit,
        Ending::FuelExhausted => Terminal::FuelExhausted,
        Ending::Trap(TrapClass::MemoryOutOfBounds) => Terminal::MemoryTrap,
        Ending::Trap(TrapClass::Unreachable) => Terminal::GuestTrap,
        Ending::Trap(_) | Ending::Returned(_) | Ending::MemoryLimit => {
            return Err(HarnessIssue::Invocation)
        }
    })
}

#[derive(Clone)]
enum Stop {
    Guest(Ending),
    Harness(HarnessIssue),
}

impl From<::wasmtime::Error> for Stop {
    fn from(error: ::wasmtime::Error) -> Self {
        if let Some(trap) = error.downcast_ref::<RequestTrap>() {
            return Self::Guest(Ending::Hostcall(*trap));
        }
        let ending = match error.downcast_ref::<Trap>() {
            Some(Trap::OutOfFuel) => Ending::FuelExhausted,
            Some(Trap::StackOverflow) => Ending::StackLimit,
            Some(Trap::UnreachableCodeReached) => Ending::Trap(TrapClass::Unreachable),
            Some(Trap::IntegerDivisionByZero) => Ending::Trap(TrapClass::DivideByZero),
            Some(Trap::IntegerOverflow) => Ending::Trap(TrapClass::IntegerOverflow),
            Some(Trap::BadConversionToInteger) => {
                Ending::Trap(TrapClass::InvalidConversionToInteger)
            }
            Some(Trap::MemoryOutOfBounds) => Ending::Trap(TrapClass::MemoryOutOfBounds),
            Some(Trap::TableOutOfBounds) => Ending::Trap(TrapClass::TableOutOfBounds),
            Some(Trap::IndirectCallToNull) => Ending::Trap(TrapClass::IndirectCallNull),
            Some(Trap::BadSignature) => Ending::Trap(TrapClass::BadSignature),
            _ => return Self::Harness(HarnessIssue::Invocation),
        };
        Self::Guest(ending)
    }
}
