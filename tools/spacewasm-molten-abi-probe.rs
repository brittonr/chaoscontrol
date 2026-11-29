//! Consumer-owned SpaceWasm host for one `molten.wasm.abi.v1` case. Built
//! offline from the Mantle bundle's source closure as an example of the NASA
//! crate at e24cf09355a90497148eb5029fdb8e3400bd63e3 (src/{module,store,
//! interpreter,memory,host}.rs APIs).
//!
//! It runs Molten's call order (alloc, input write, run, output copy, dealloc
//! of the input, dealloc of a distinct output) under one cumulative fuel
//! budget, in one of three modes, and prints one JSON observation. It never
//! decodes Preserves or hashes: ChaosControl applies the shared hostcall model
//! and digests to the raw request and memory bytes this probe returns. The
//! hostcall places the reply ChaosControl passes as `--reply-hex`.

use std::alloc::Layout;
use std::cell::RefCell;
use std::ops::ControlFlow;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicUsize, Ordering};

use spacewasm::{
    AllocError, Allocator, CodeBuilder, CompilerOptions, ExportDesc, HostFunction,
    HostFunctionBreak, HostModule, InnerVec, Interpreter, InterpreterResult, InterpreterRunner,
    InterpreterState, MemoryKind, MemoryStatistics, Module, ModuleRef, Rc, Ref, Store, TrapReason,
    ValType, Value, WasmMemoryAllocator, WasmRef, WasmStream,
};

const PROBE_SCHEMA: &str = "chaoscontrol.spacewasm-molten-abi-probe.v2";
const SOURCE_REVISION: &str = "e24cf09355a90497148eb5029fdb8e3400bd63e3";
const SOURCE_ARCHIVE_BLAKE3: &str =
    "0db57636fb83a8c47f0c55601236cab648dd5edfdd2567cae0619aa74b8c4da3";
const MAXIMUM_ALLOCATION_BYTES: usize = 16_777_216;
const MAXIMUM_FILE_BYTES: usize = 65_536;
const PAGE_BYTES: usize = 65_536;
const MAXIMUM_PAGES: u32 = 1;
const MAXIMUM_FUEL: usize = 1_000_000;
const MAXIMUM_HOSTCALLS: usize = 1_024;
const REPLY_OFFSET: usize = 4_096;
const STACK_WORDS: usize = 1_024;

include!("spacewasm-probe-allocator.rs");

struct Options {
    module: String,
    input: String,
    mode: String,
    fuel: usize,
    slice: usize,
    reply: Vec<u8>,
    maximum_hostcalls: usize,
    maximum_request_bytes: usize,
}

fn debug(error: impl std::fmt::Debug) -> String {
    format!("{error:?}")
}

fn unhex(text: &str) -> Result<Vec<u8>, String> {
    if text.len() % 2 != 0 {
        return Err("odd hex length".into());
    }
    (0..text.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&text[index..index + 2], 16).map_err(debug))
        .collect()
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        write!(&mut text, "{byte:02x}").expect("writing to a String");
    }
    text
}

fn options() -> Result<Options, String> {
    let mut result = Options {
        module: String::new(),
        input: String::new(),
        mode: String::new(),
        fuel: 0,
        slice: 0,
        reply: Vec::new(),
        maximum_hostcalls: 0,
        maximum_request_bytes: 0,
    };
    let mut args = std::env::args().skip(1);
    while let Some(flag) = args.next() {
        let value = args.next().ok_or("missing flag value")?;
        match flag.as_str() {
            "--module" => result.module = value,
            "--input" => result.input = value,
            "--mode" => result.mode = value,
            "--fuel" => result.fuel = value.parse().map_err(debug)?,
            "--slice-fuel" => result.slice = value.parse().map_err(debug)?,
            "--reply-hex" => result.reply = unhex(&value)?,
            "--maximum-hostcalls" => result.maximum_hostcalls = value.parse().map_err(debug)?,
            "--maximum-request-bytes" => {
                result.maximum_request_bytes = value.parse().map_err(debug)?
            }
            _ => return Err(format!("unknown flag {flag}")),
        }
    }
    let slice_matches_mode = match result.mode.as_str() {
        "uninterrupted" => result.slice >= 1,
        "segmented" | "streamed" => result.slice == 1,
        _ => false,
    };
    if result.module.is_empty()
        || result.input.is_empty()
        || !slice_matches_mode
        || !(1..=MAXIMUM_FUEL).contains(&result.fuel)
        || result.slice > result.fuel
        || result.reply.is_empty()
        || REPLY_OFFSET + result.reply.len() > PAGE_BYTES
        || !(1..=MAXIMUM_HOSTCALLS).contains(&result.maximum_hostcalls)
        || !(1..=PAGE_BYTES).contains(&result.maximum_request_bytes)
    {
        return Err("usage: --module PATH --input PATH --mode uninterrupted|segmented|streamed \
            --fuel 1..1000000 --slice-fuel N (1 unless uninterrupted) --reply-hex HEX \
            --maximum-hostcalls 1..1024 --maximum-request-bytes 1..65536"
            .into());
    }
    Ok(result)
}

fn bounded_read(path: &str) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .map_err(debug)?
        .take(MAXIMUM_FILE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(debug)?;
    if bytes.len() > MAXIMUM_FILE_BYTES {
        return Err("file byte bound exceeded".into());
    }
    Ok(bytes)
}

/// Lends the module bytes in fixed chunks and checks every chunk comes back.
struct Stream<'a> {
    bytes: &'a mut [u8],
    next: usize,
    chunk: usize,
    outstanding: Option<(*mut u8, usize)>,
    violated: bool,
}

impl WasmStream for Stream<'_> {
    fn read(&mut self) -> Result<Option<InnerVec<u8>>, u8> {
        if self.outstanding.is_some() {
            self.violated = true;
            return Err(1);
        }
        if self.next == self.bytes.len() {
            return Ok(None);
        }
        let length = self.chunk.min(self.bytes.len() - self.next);
        // SAFETY: `next + length` is within `bytes`, which outlives the stream.
        let pointer = unsafe { self.bytes.as_mut_ptr().add(self.next) };
        self.next += length;
        self.outstanding = Some((pointer, length));
        Ok(Some(InnerVec {
            ptr: pointer,
            len: length as u32,
            capacity: length as u32,
        }))
    }

    fn return_(&mut self, returned: InnerVec<u8>) {
        match self.outstanding.take() {
            Some((pointer, length))
                if pointer == returned.ptr
                    && length == returned.len as usize
                    && length == returned.capacity as usize => {}
            _ => self.violated = true,
        }
    }
}

static MEMORY_DENIED: AtomicUsize = AtomicUsize::new(0);

/// Linear memory beyond one page is denied, as in the one-page Molten budget.
struct PageAllocator;

impl WasmMemoryAllocator for PageAllocator {
    fn allocate(&self, layout: Layout) -> Result<NonNull<u8>, AllocError> {
        if layout.size() > PAGE_BYTES * MAXIMUM_PAGES as usize {
            MEMORY_DENIED.fetch_add(1, Ordering::SeqCst);
            return Err(AllocError::OutOfMemory);
        }
        WasmMemoryAllocator::allocate(&ProbeAllocator, layout)
    }

    fn reallocate(
        &self,
        pointer: NonNull<u8>,
        old: Layout,
        new: Layout,
    ) -> Result<NonNull<u8>, AllocError> {
        if new.size() > PAGE_BYTES * MAXIMUM_PAGES as usize {
            MEMORY_DENIED.fetch_add(1, Ordering::SeqCst);
            return Err(AllocError::OutOfMemory);
        }
        WasmMemoryAllocator::reallocate(&ProbeAllocator, pointer, old, new)
    }

    fn deallocate(&self, pointer: NonNull<u8>, layout: Layout) {
        WasmMemoryAllocator::deallocate(&ProbeAllocator, pointer, layout);
    }
}

#[derive(Default)]
struct Host {
    reply: Vec<u8>,
    maximum_hostcalls: usize,
    maximum_request_bytes: usize,
    calls: Vec<serde_json::Value>,
    fault: Option<&'static str>,
}

thread_local! {
    static HOST: RefCell<Host> = RefCell::new(Host::default());
}

/// Call bound, then request range, then reply placement: the order of the
/// shared hostcall model. Canonical-request checks happen in ChaosControl.
fn hostcall(name: &'static str, state: &InterpreterState, values: &[Value])
    -> ControlFlow<HostFunctionBreak, Option<Value>> {
    HOST.with(|cell| {
        let mut host = cell.borrow_mut();
        let [Value::I32(pointer), Value::I32(length)] = values else {
            host.fault = Some("unsupported");
            return ControlFlow::Break(HostFunctionBreak::Trap);
        };
        if host.calls.len() >= host.maximum_hostcalls {
            host.fault = Some("hostcall-bound");
            return ControlFlow::Break(HostFunctionBreak::Trap);
        }
        let (Ok(pointer), Ok(length)) = (usize::try_from(*pointer), usize::try_from(*length))
        else {
            host.fault = Some("hostcall-range");
            return ControlFlow::Break(HostFunctionBreak::Trap);
        };
        if length > host.maximum_request_bytes {
            host.fault = Some("hostcall-range");
            return ControlFlow::Break(HostFunctionBreak::Trap);
        }
        let Ok(request) = state.memory.load(pointer, length) else {
            host.fault = Some("hostcall-range");
            return ControlFlow::Break(HostFunctionBreak::Trap);
        };
        let request = hex(request);
        let reply = host.reply.clone();
        if state.memory.store(REPLY_OFFSET, &reply).is_err() {
            host.fault = Some("unsupported");
            return ControlFlow::Break(HostFunctionBreak::Trap);
        }
        host.calls.push(serde_json::json!({
            "name": name,
            "request_hex": request,
            "reply_hex": hex(&reply),
        }));
        let descriptor = ((REPLY_OFFSET as u64) << 32) | reply.len() as u64;
        ControlFlow::Continue(Some(Value::I64(descriptor as i64)))
    })
}

fn host_module() -> Result<HostModule, String> {
    let assert = HostFunction::new("assert", "ii".into(), "I".into(), |state, values| {
        hostcall("assert", state, values)
    });
    let send = HostFunction::new("send", "ii".into(), "I".into(), |state, values| {
        hostcall("send", state, values)
    });
    Ok(HostModule {
        name: "molten:hostcall",
        globals: spacewasm::Vec::new(0).map_err(debug)?,
        functions: spacewasm::Vec::from_array([assert, send]).map_err(debug)?,
        memory: spacewasm::Vec::new(0).map_err(debug)?,
        table: spacewasm::Vec::new(0).map_err(debug)?,
    })
}

fn function(module: &Module, name: &str, params: &[ValType], returns: &[ValType])
    -> Result<WasmRef, String> {
    let export = module
        .exports
        .iter()
        .find(|export| export.name == name)
        .ok_or_else(|| format!("missing {name}"))?;
    let ExportDesc::Func(index) = export.desc else {
        return Err(format!("{name} is not a function"));
    };
    let Some(Ref::Module(index)) = module.get_func_ref(index) else {
        return Err(format!("{name} must be a local function"));
    };
    let ty = &module.types[module.functions[index as usize].ty.0 as usize];
    if &ty.params[..] != params || &ty.returns[..] != returns {
        return Err(format!("{name} signature mismatch"));
    }
    Ok(WasmRef { module: ModuleRef(0), index })
}

/// Why execution stopped, before ChaosControl normalizes it.
enum Stop {
    InputRange,
    OutputRange,
    MemoryLimit,
    StackLimit,
    FuelExhausted,
    Trap(&'static str),
    Host(&'static str),
    Unsupported(String),
}

impl Stop {
    fn ending(&self) -> &'static str {
        match self {
            Self::InputRange => "input-range",
            Self::OutputRange => "output-range",
            Self::MemoryLimit => "memory-limit",
            Self::StackLimit => "stack-limit",
            Self::FuelExhausted => "fuel-exhausted",
            Self::Trap(_) => "trap",
            Self::Host("hostcall-range") => "hostcall-range",
            Self::Host("hostcall-bound") => "hostcall-bound",
            Self::Host(_) | Self::Unsupported(_) => "unsupported",
        }
    }
}

/// One cumulative budget. Each segment grants `min(remaining, slice)`; the
/// whole grant is spent even when the segment ends early, so resumption never
/// replenishes the admitted budget.
struct Budget {
    remaining: usize,
    slice: usize,
    segments: usize,
    boundaries: usize,
    granted: usize,
    invocations: usize,
}

impl Budget {
    fn invoke(
        &mut self,
        state: &mut InterpreterState,
        text: &[spacewasm::Box<spacewasm::TextPage>],
        function: WasmRef,
        params: &[Value],
    ) -> Result<(), Stop> {
        state.reset();
        state.invoke(function, params).map_err(|error| Stop::Unsupported(debug(error)))?;
        self.invocations += 1;
        loop {
            if self.remaining == 0 {
                return Err(Stop::FuelExhausted);
            }
            let grant = self.remaining.min(self.slice);
            self.remaining -= grant;
            self.granted += grant;
            self.segments += 1;
            match Interpreter::default().run(text, state, grant) {
                InterpreterResult::Finished => return Ok(()),
                InterpreterResult::OutOfFuel => self.boundaries += 1,
                InterpreterResult::Trap(reason) => return Err(trap(reason)),
                other => return Err(Stop::Unsupported(debug(other))),
            }
        }
    }
}

fn trap(reason: TrapReason) -> Stop {
    match reason {
        TrapReason::StackOverflow => Stop::StackLimit,
        TrapReason::OutOfMemory => Stop::MemoryLimit,
        TrapReason::Host => Stop::Host(HOST.with(|cell| cell.borrow().fault.unwrap_or("host"))),
        TrapReason::Unreachable => Stop::Trap("unreachable"),
        TrapReason::DivideByZero => Stop::Trap("divide-by-zero"),
        // Out-of-range float-to-integer is the WebAssembly integer-overflow trap.
        TrapReason::IntegerOverflow | TrapReason::UnrepresentableResult => {
            Stop::Trap("integer-overflow")
        }
        TrapReason::BadConversionToInteger => Stop::Trap("invalid-conversion-to-integer"),
        TrapReason::MemoryOutOfBounds => Stop::Trap("memory-out-of-bounds"),
        TrapReason::InvalidTableIndex => Stop::Trap("table-out-of-bounds"),
        TrapReason::UninitializedTableElement => Stop::Trap("indirect-call-null"),
        TrapReason::InvalidTableFunctionType => Stop::Trap("bad-signature"),
        other => Stop::Unsupported(debug(other)),
    }
}

fn abi_calls(
    state: &mut InterpreterState,
    text: &[spacewasm::Box<spacewasm::TextPage>],
    input: &[u8],
    [alloc, run, dealloc]: [WasmRef; 3],
    budget: &mut Budget,
) -> Result<Vec<u8>, Stop> {
    let input_length = input.len() as i32;
    budget.invoke(state, text, alloc, &[Value::I32(input_length)])?;
    let pointer = state.result.ok_or(Stop::Unsupported("no allocation".into()))?.read_32();
    state.memory.store(pointer as usize, input).map_err(|_| Stop::InputRange)?;
    budget.invoke(state, text, run, &[Value::I32(pointer as i32), Value::I32(input_length)])?;
    let descriptor = state.result.ok_or(Stop::Unsupported("no descriptor".into()))?.read_64();
    let output_pointer = (descriptor >> 32) as u32;
    let output_length = descriptor as u32;
    let output = state
        .memory
        .load(output_pointer as usize, output_length as usize)
        .map_err(|_| Stop::OutputRange)?
        .to_vec();
    budget.invoke(state, text, dealloc, &[Value::I32(pointer as i32), Value::I32(input_length)])?;
    if output_pointer != pointer {
        budget.invoke(
            state,
            text,
            dealloc,
            &[Value::I32(output_pointer as i32), Value::I32(output_length as i32)],
        )?;
    }
    Ok(output)
}

fn admit(module: &Module) -> Result<[WasmRef; 3], Stop> {
    let Some(MemoryKind::Owned(memory)) = &module.memory else {
        return Err(Stop::Unsupported("no owned memory".into()));
    };
    if module.start.is_some()
        || module.table.is_some()
        || module
            .imports
            .iter()
            .any(|import| !matches!(import, spacewasm::Import::HostFunc { .. }))
        || !module.exports.iter().any(|export| {
            export.name == "memory" && matches!(export.desc, ExportDesc::Mem(index) if index.0 == 0)
        })
    {
        return Err(Stop::Unsupported("module outside molten.wasm.abi.v1".into()));
    }
    if memory.size() > MAXIMUM_PAGES || memory.mem_type().can_hold(MAXIMUM_PAGES + 1) {
        return Err(Stop::MemoryLimit);
    }
    let functions = [
        function(module, "molten_alloc", &[ValType::I32], &[ValType::I32]),
        function(module, "molten_run", &[ValType::I32, ValType::I32], &[ValType::I64]),
        function(module, "molten_dealloc", &[ValType::I32, ValType::I32], &[]),
    ];
    let [Ok(alloc), Ok(run), Ok(dealloc)] = functions else {
        return Err(Stop::Unsupported("ABI exports differ".into()));
    };
    Ok([alloc, run, dealloc])
}

fn globals(module: &Module) -> Vec<serde_json::Value> {
    module
        .globals
        .iter()
        .map(|global| {
            let (value_type, bits) = match global.type_.ty {
                ValType::I32 => ("i32", format!("{:08x}", global.value.read_32())),
                ValType::I64 => ("i64", format!("{:016x}", global.value.read_64())),
                ValType::F32 => ("f32", format!("{:08x}", global.value.read_32())),
                ValType::F64 => ("f64", format!("{:016x}", global.value.read_64())),
            };
            serde_json::json!({ "type": value_type, "bits": bits })
        })
        .collect()
}

struct Observation {
    stop: Option<Stop>,
    output: Vec<u8>,
    memory: Vec<u8>,
    globals: Vec<serde_json::Value>,
}

fn observe(state: Option<&InterpreterState>, stop: Option<Stop>, output: Vec<u8>)
    -> Result<Observation, String> {
    let (memory, globals) = match state {
        Some(state) => {
            let module = &state.store.modules()[0];
            let Some(MemoryKind::Owned(memory)) = &module.memory else {
                return Err("admitted instance lost its owned memory".into());
            };
            let bytes = memory
                .load(0, memory.size() as usize * PAGE_BYTES)
                .map_err(debug)?
                .to_vec();
            (bytes, globals(module))
        }
        None => (Vec::new(), Vec::new()),
    };
    Ok(Observation { stop, output, memory, globals })
}

fn execute(bytes: &mut [u8], input: &[u8], options: &Options, budget: &mut Budget)
    -> Result<Observation, String> {
    HOST.with(|cell| {
        *cell.borrow_mut() = Host {
            reply: options.reply.clone(),
            maximum_hostcalls: options.maximum_hostcalls,
            maximum_request_bytes: options.maximum_request_bytes,
            ..Host::default()
        }
    });
    let mut store = Store::new(1, [host_module()?]).map_err(debug)?;
    let mut builder = CodeBuilder::<64>::default();
    let allocator = Rc::new(PageAllocator).map_err(debug)?.into_wasm_memory_allocator();
    let chunk = if options.mode == "streamed" { 1 } else { bytes.len().max(1) };
    let mut stream = Stream { bytes, next: 0, chunk, outstanding: None, violated: false };
    let parsed = Module::new::<64, 64, 1024>(
        "molten-abi-probe",
        &mut stream,
        &mut store,
        &mut builder,
        allocator,
        CompilerOptions::default(),
    );
    if stream.violated || stream.outstanding.is_some() {
        return Err("stream ownership violation".into());
    }
    let module = match parsed {
        Ok(module) => module,
        Err(_) if MEMORY_DENIED.load(Ordering::SeqCst) > 0 => {
            return observe(None, Some(Stop::MemoryLimit), Vec::new());
        }
        Err(error) => return observe(None, Some(Stop::Unsupported(debug(error))), Vec::new()),
    };
    if stream.next != stream.bytes.len() {
        return Err("module stream was not consumed".into());
    }
    let functions = match admit(&module) {
        Ok(functions) => functions,
        Err(stop) => return observe(None, Some(stop), Vec::new()),
    };
    let (text, _) = builder.finish().map_err(debug)?;
    let mut state = store.allocate(STACK_WORDS).map_err(debug)?;
    // Start functions are rejected, so initialization runs no guest code.
    let initialized = state.initialize_module(module, &text, 0);
    if initialized != InterpreterResult::Finished {
        return Err(format!("unexpected initialization {initialized:?}"));
    }
    match abi_calls(&mut state, &text, input, functions, budget) {
        Ok(output) => observe(Some(&state), None, output),
        Err(stop) => observe(Some(&state), Some(stop), Vec::new()),
    }
}

fn entry() -> Result<(), String> {
    let options = options()?;
    let mut bytes = bounded_read(&options.module)?;
    let input = bounded_read(&options.input)?;
    let module_bytes = bytes.len();
    let slice = if options.mode == "uninterrupted" { options.slice } else { 1 };
    let mut budget = Budget {
        remaining: options.fuel,
        slice,
        segments: 0,
        boundaries: 0,
        granted: 0,
        invocations: 0,
    };
    let observation = execute(&mut bytes, &input, &options, &mut budget)?;
    if LIVE.load(Ordering::SeqCst) != 0 {
        return Err("SpaceWasm allocation leak".into());
    }
    let (ending, trap_class, detail) = match &observation.stop {
        None => ("returned", None, String::new()),
        Some(stop @ Stop::Trap(class)) => (stop.ending(), Some(*class), String::new()),
        Some(stop @ Stop::Unsupported(detail)) => (stop.ending(), None, detail.clone()),
        Some(stop @ Stop::Host(fault)) => (stop.ending(), None, (*fault).to_owned()),
        Some(stop) => (stop.ending(), None, String::new()),
    };
    let hostcalls = HOST.with(|cell| std::mem::take(&mut cell.borrow_mut().calls));
    let report = serde_json::json!({
        "schema": PROBE_SCHEMA,
        "source_revision": SOURCE_REVISION,
        "source_archive_blake3": SOURCE_ARCHIVE_BLAKE3,
        "mode": options.mode,
        "module_bytes": module_bytes,
        "input_bytes": input.len(),
        "ending": ending,
        "trap_class": trap_class,
        "output_hex": hex(&observation.output),
        "hostcalls": hostcalls,
        "memory_hex": hex(&observation.memory),
        "globals": observation.globals,
        "fuel": {
            "slice_fuel": slice,
            "segments": budget.segments,
            "fuel_boundaries": budget.boundaries,
            "fuel_granted": budget.granted,
            "invocations": budget.invocations,
        },
        "detail": detail,
    });
    println!("{report}");
    Ok(())
}

fn main() {
    if let Err(error) = entry() {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
