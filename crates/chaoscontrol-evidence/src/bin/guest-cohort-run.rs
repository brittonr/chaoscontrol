//! Run one bounded, fault-free multi-guest cohort and retain its observations.
//!
//! Each VM has one vCPU, its own copy-on-write view of the optional data disk
//! image, and the shared deterministic virtio-net fabric. The runner drains
//! VMM-collected protocol observations and producer drains after every chunk
//! and writes a run directory that `guest-execution-bundle export` consumes.
//! It never synthesizes an observation. Faults come only from an optional
//! admitted `--fault-schedule` (`chaoscontrol.guest-cohort-fault-schedule.v1`),
//! retained with the run together with the engine's fault outcome ledger.
//!
//! Evidence survives an external stop. Setup and the run both advance in
//! `--chunk-ticks` chunks; after each chunk the runner appends every guest's
//! serial output and replaces `progress.json`. SIGTERM, SIGINT or SIGHUP stops
//! the run after the current scheduling round, writes the run directory with
//! `interrupted: true`, and exits with status 3.
//!
//! Setup ends with a barrier: a guest that has signalled `setup_complete` is
//! held until every guest has, so the cohort workload starts together.
//!
//! With `--setup-snapshot` the runner retains one cohort checkpoint taken
//! right after the barrier, before any fault is installed. `--replay-bundle`
//! restores that checkpoint from a retained, verified bundle in a fresh
//! process and runs the same bounded run phase again under the bundle's run
//! configuration and fault schedule; it never boots or runs setup.
//!
//! Every chunk boundary also appends one line to `timeline.jsonl` (debug aid,
//! not a measured artifact) with each guest's cumulative serial bytes,
//! observations and drains, so phase lines map to a run tick within a chunk.
// r[impl chaoscontrol.molten_cohort.intake]

use chaoscontrol_evidence::cohort_faults::{
    admit_schedule, command, due_process_faults, engine_schedule, CohortFaultSchedule,
};
use chaoscontrol_evidence::guest_execution::{
    artifact, read_json, resolve, retained_input, write_json_new,
};
use chaoscontrol_replay::snapshot_store::{
    decode_cohort_snapshot_artifact, encode_cohort_snapshot_artifact, ReplayParentSnapshotRef,
};
use chaoscontrol_smr::observation::bundle::{GuestExecutionBundle, RunManifest, RUN_SCHEMA};
use chaoscontrol_smr::observation::{Drain, ProtocolObservation};
use chaoscontrol_vmm::controller::{
    SimulationConfig, SimulationController, SimulationSnapshot, VmStatus,
};
use chaoscontrol_vmm::vm::VmConfig;
use serde_json::{json, Value};
use std::io::Write;
use std::path::{Path, PathBuf};

const RUN_CONFIG_SCHEMA: &str = "chaoscontrol.guest-cohort-run-config.v1";
const PROGRESS_SCHEMA: &str = "chaoscontrol.guest-cohort-run-progress.v1";
const DEFAULT_QUANTUM: u64 = 100;
const DEFAULT_SETUP_TICKS: u64 = 200_000;
const DEFAULT_CHUNK_TICKS: u64 = 1_000;
const MIB: usize = 1024 * 1024;
/// Exit status of a run stopped by a signal after writing its run directory.
const INTERRUPTED_EXIT: i32 = 3;
const STOP_SIGNALS: [libc::c_int; 3] = [libc::SIGTERM, libc::SIGINT, libc::SIGHUP];
/// The VMM's single-vCPU host watchdog interval. A guest halted inside KVM is
/// observed only when this host timer interrupts `KVM_RUN`, so every idle halt
/// costs one interval of wall time; it never sets a virtual deadline or IRQ.
const HOST_WATCHDOG_ENV: &str = "CHAOSCONTROL_WATCHDOG_US";
const USAGE: &str = "usage: guest-cohort-run --kernel PATH --initrd PATH [--disk-image PATH] \
--vms N --seed S --ticks T [--setup-ticks T] [--chunk-ticks T] [--quantum Q] [--memory-mb M] \
[--cmdline TEXT] [--fault-schedule PATH] [--host-watchdog-us US] [--hide-tsc] [--stop-when-drained] \
[--setup-snapshot] --out DIR
       guest-cohort-run --replay-bundle BUNDLE_DIR [--chunk-ticks T] --out DIR";
const BUNDLE_FILE: &str = "bundle.json";
const TIMELINE_FILE: &str = "timeline.jsonl";

static STOP_REQUESTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

extern "C" fn request_stop(_signal: libc::c_int) {
    STOP_REQUESTED.store(true, std::sync::atomic::Ordering::SeqCst);
}

/// Route stop signals to a flag checked at chunk boundaries. No `SA_RESTART`:
/// an interrupted `KVM_RUN` returns to the VMM, which retries a runnable vCPU
/// without changing guest-visible state.
fn install_stop_handlers() -> Result<(), String> {
    for signal in STOP_SIGNALS {
        // SAFETY: the handler only stores to an atomic, which is
        // async-signal-safe; the action struct is fully initialized.
        let installed = unsafe {
            let mut action: libc::sigaction = std::mem::zeroed();
            action.sa_sigaction = request_stop as extern "C" fn(libc::c_int) as usize;
            libc::sigemptyset(&mut action.sa_mask);
            libc::sigaction(signal, &action, std::ptr::null_mut())
        };
        if installed != 0 {
            return Err(format!(
                "install handler for signal {signal}: {}",
                std::io::Error::last_os_error()
            ));
        }
    }
    Ok(())
}

fn stop_requested() -> bool {
    STOP_REQUESTED.load(std::sync::atomic::Ordering::SeqCst)
}

struct Options {
    kernel: PathBuf,
    initrd: PathBuf,
    disk_image: Option<PathBuf>,
    vms: usize,
    seed: u64,
    ticks: u64,
    setup_ticks: u64,
    chunk_ticks: u64,
    quantum: u64,
    memory_mb: Option<usize>,
    cmdline: String,
    fault_schedule: Option<PathBuf>,
    host_watchdog_us: Option<u64>,
    hide_tsc: bool,
    stop_when_drained: bool,
    setup_snapshot: bool,
    replay: Option<Replay>,
    out: PathBuf,
}

/// A replay restores a retained bundle's setup checkpoint instead of booting.
struct Replay {
    execution_ref: String,
    snapshot: PathBuf,
    reference: ReplayParentSnapshotRef,
    setup_ticks_run: u64,
}

fn parse(mut arguments: impl Iterator<Item = String>) -> Result<Options, String> {
    let mut kernel = None;
    let mut initrd = None;
    let mut disk_image = None;
    let mut vms = None;
    let mut seed = None;
    let mut ticks = None;
    let mut setup_ticks = DEFAULT_SETUP_TICKS;
    let mut chunk_ticks = DEFAULT_CHUNK_TICKS;
    let mut quantum = DEFAULT_QUANTUM;
    let mut memory_mb = None;
    let mut cmdline = String::new();
    let mut fault_schedule = None;
    let mut host_watchdog_us = None;
    let mut hide_tsc = false;
    let mut stop_when_drained = false;
    let mut setup_snapshot = false;
    let mut replay_bundle = None;
    let mut chunk_override = None;
    let mut out = None;
    while let Some(flag) = arguments.next() {
        let mut value = || arguments.next().ok_or(format!("{flag} needs a value"));
        let number = |text: String| text.parse::<u64>().map_err(|e| format!("{flag}: {e}"));
        match flag.as_str() {
            "--kernel" => kernel = Some(PathBuf::from(value()?)),
            "--initrd" => initrd = Some(PathBuf::from(value()?)),
            "--disk-image" => disk_image = Some(PathBuf::from(value()?)),
            "--vms" => vms = Some(number(value()?)? as usize),
            "--seed" => seed = Some(number(value()?)?),
            "--ticks" => ticks = Some(number(value()?)?),
            "--setup-ticks" => setup_ticks = number(value()?)?,
            "--chunk-ticks" => {
                chunk_ticks = number(value()?)?;
                chunk_override = Some(chunk_ticks);
            }
            "--quantum" => quantum = number(value()?)?,
            "--memory-mb" => memory_mb = Some(number(value()?)? as usize),
            "--cmdline" => cmdline = value()?,
            "--fault-schedule" => fault_schedule = Some(PathBuf::from(value()?)),
            "--host-watchdog-us" => host_watchdog_us = Some(number(value()?)?),
            "--hide-tsc" => hide_tsc = true,
            "--stop-when-drained" => stop_when_drained = true,
            "--setup-snapshot" => setup_snapshot = true,
            "--replay-bundle" => replay_bundle = Some(PathBuf::from(value()?)),
            "--out" => out = Some(PathBuf::from(value()?)),
            "--help" | "-h" => return Err(USAGE.into()),
            other => return Err(format!("unknown argument {other}\n{USAGE}")),
        }
    }
    if let Some(bundle) = replay_bundle {
        // A replay takes every execution input from the retained bundle.
        let run_inputs = kernel.is_some()
            || initrd.is_some()
            || disk_image.is_some()
            || vms.is_some()
            || seed.is_some()
            || ticks.is_some()
            || memory_mb.is_some()
            || fault_schedule.is_some()
            || host_watchdog_us.is_some()
            || !cmdline.is_empty()
            || hide_tsc
            || stop_when_drained
            || setup_snapshot;
        if run_inputs {
            return Err(format!("--replay-bundle takes no run inputs\n{USAGE}"));
        }
        return replay_options(&bundle, out.ok_or(USAGE)?, chunk_override);
    }
    let options = Options {
        kernel: kernel.ok_or(USAGE)?,
        initrd: initrd.ok_or(USAGE)?,
        disk_image,
        vms: vms.ok_or(USAGE)?,
        seed: seed.ok_or(USAGE)?,
        ticks: ticks.ok_or(USAGE)?,
        setup_ticks,
        chunk_ticks,
        quantum,
        memory_mb,
        cmdline,
        fault_schedule,
        host_watchdog_us,
        hide_tsc,
        stop_when_drained,
        setup_snapshot,
        replay: None,
        out: out.ok_or(USAGE)?,
    };
    if options.vms == 0 || options.chunk_ticks == 0 || options.ticks == 0 {
        return Err("--vms, --ticks and --chunk-ticks must be positive".into());
    }
    if options.host_watchdog_us == Some(0) {
        return Err("--host-watchdog-us must be positive".into());
    }
    Ok(options)
}

/// Take a replay's whole execution input from one retained bundle: its
/// kernel, initrd, data image, fault schedule, run configuration and setup
/// checkpoint. Only the chunk size, which changes where the runner looks and
/// never what runs, may be overridden.
fn replay_options(
    bundle_dir: &Path,
    out: PathBuf,
    chunk_override: Option<u64>,
) -> Result<Options, String> {
    let bundle: GuestExecutionBundle =
        read_json(&bundle_dir.join(BUNDLE_FILE)).map_err(|error| format!("bundle: {error}"))?;
    // Every input the replay executes is re-measured against the bundle's
    // declaration; a changed, missing or duplicated artifact rejects before
    // any VM exists.
    let input = |role: &str| {
        retained_input(bundle_dir, &bundle.artifacts, role)
            .map_err(|error| format!("bundle {role}: {error}"))
    };
    let required =
        |role: &str| input(role)?.ok_or_else(|| format!("bundle retains no {role} artifact"));
    let kernel = required("kernel")?;
    let initrd = required("initrd")?;
    let run_config_path = required("run-config")?;
    let snapshot = required("setup-snapshot")?;
    let disk_image = input("disk-image")?;
    let fault_schedule = input("fault-schedule")?;
    let config: Value =
        read_json(&run_config_path).map_err(|error| format!("run config: {error}"))?;
    if config["schema"] != RUN_CONFIG_SCHEMA {
        return Err("unknown run configuration schema".into());
    }
    let number = |field: &str| {
        config[field]
            .as_u64()
            .ok_or_else(|| format!("run config {field} is not a count"))
    };
    let flag = |field: &str| {
        config[field]
            .as_bool()
            .ok_or_else(|| format!("run config {field} is not a flag"))
    };
    let reference: ReplayParentSnapshotRef =
        serde_json::from_value(config["setup_snapshot"].clone())
            .map_err(|error| format!("run config setup_snapshot: {error}"))?;
    let memory_mb = match &config["memory_mb"] {
        Value::Null => None,
        value => Some(
            value
                .as_u64()
                .ok_or("run config memory_mb is not a count")? as usize,
        ),
    };
    let host_watchdog_us = match &config["host_watchdog_us"] {
        Value::Null => None,
        value => Some(
            value
                .as_str()
                .and_then(|text| text.parse::<u64>().ok())
                .ok_or("run config host_watchdog_us is not a count")?,
        ),
    };
    Ok(Options {
        kernel,
        initrd,
        disk_image,
        vms: number("vms")? as usize,
        seed: number("seed")?,
        ticks: number("ticks_requested")?,
        setup_ticks: number("setup_ticks")?,
        chunk_ticks: match chunk_override {
            Some(chunk) => chunk,
            None => number("chunk_ticks")?,
        },
        quantum: number("quantum")?,
        memory_mb,
        cmdline: config["cmdline"]
            .as_str()
            .ok_or("run config cmdline is not text")?
            .into(),
        fault_schedule,
        host_watchdog_us,
        hide_tsc: flag("hide_tsc")?,
        stop_when_drained: flag("stop_when_drained")?,
        setup_snapshot: false,
        replay: Some(Replay {
            execution_ref: bundle.execution_ref,
            snapshot,
            reference,
            setup_ticks_run: number("setup_ticks_run")?,
        }),
        out,
    })
}

struct Retained {
    observations: Vec<ProtocolObservation>,
    drains: Vec<Drain>,
    /// Serial console, appended after every chunk so a long run is observable.
    serial: std::fs::File,
    /// Serial bytes written so far, for the timeline.
    serial_bytes: u64,
}

fn drain_vms(
    controller: &mut SimulationController,
    retained: &mut [Retained],
) -> Result<(), String> {
    for (index, slot) in retained.iter_mut().enumerate() {
        let vm = controller.vm_mut(index);
        slot.observations.extend(vm.take_protocol_observations());
        slot.drains.extend(vm.take_protocol_drains());
        let serial = vm.take_serial_output();
        slot.serial_bytes += serial.len() as u64;
        slot.serial
            .write_all(serial.as_bytes())
            .and_then(|()| slot.serial.flush())
            .map_err(|e| format!("serial vm {index}: {e}"))?;
    }
    Ok(())
}

/// Where the run stood at its last chunk boundary.
struct Position<'a> {
    phase: &'a str,
    setup_ticks_run: u64,
    ticks_run: u64,
}

/// Replace `progress.json` with the state at the last chunk boundary, so a
/// run killed without a chance to finalize still names its phase, ticks and
/// per-VM state. Written to a temporary name first, then renamed. Also
/// append the boundary to `timeline.jsonl`.
fn write_progress(
    out: &Path,
    controller: &SimulationController,
    retained: &[Retained],
    position: &Position<'_>,
) -> Result<(), String> {
    let vms: Vec<_> = retained
        .iter()
        .enumerate()
        .map(|(index, slot)| {
            let vm = controller.vm(index);
            json!({
                "vm": index,
                "status": controller.vm_slot(index).map(|slot| format!("{:?}", slot.status)),
                "setup_complete": vm.fault_engine().is_setup_complete(),
                "exits": vm.exit_count(),
                "virtual_tsc": vm.virtual_tsc(),
                "serial_dropped_bytes": vm.serial_dropped_byte_count(),
                "observations": slot.observations.len(),
                "drains": slot.drains.len(),
                "final_drain": slot.drains.iter().any(|drain| drain.final_drain),
            })
        })
        .collect();
    let progress = json!({
        "schema": PROGRESS_SCHEMA,
        "phase": position.phase,
        "tick": controller.tick(),
        "setup_ticks_run": position.setup_ticks_run,
        "ticks_run": position.ticks_run,
        "network": controller.network_stats(),
        "vms": vms,
    });
    let temporary = out.join("progress.json.tmp");
    let bytes = serde_json::to_vec_pretty(&progress).map_err(|e| e.to_string())?;
    std::fs::write(&temporary, bytes)
        .and_then(|()| std::fs::rename(&temporary, out.join("progress.json")))
        .map_err(|e| format!("progress: {e}"))?;
    let boundary = json!({
        "phase": position.phase,
        "tick": controller.tick(),
        "ticks_run": position.ticks_run,
        "serial_bytes": retained.iter().map(|slot| slot.serial_bytes).collect::<Vec<_>>(),
        "observations": retained.iter().map(|slot| slot.observations.len()).collect::<Vec<_>>(),
        "drains": retained.iter().map(|slot| slot.drains.len()).collect::<Vec<_>>(),
        "status": (0..retained.len())
            .map(|index| controller.vm_slot(index).map(|slot| format!("{:?}", slot.status)))
            .collect::<Vec<_>>(),
    });
    let mut line = serde_json::to_vec(&boundary).map_err(|e| e.to_string())?;
    line.push(b'\n');
    std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(out.join(TIMELINE_FILE))
        .and_then(|mut timeline| timeline.write_all(&line))
        .map_err(|e| format!("timeline: {e}"))
}

/// Queue every due guest process fault to its VM's supervisor once.
fn queue_due_process_faults(
    controller: &mut SimulationController,
    schedule: &CohortFaultSchedule,
    queued: &mut [bool],
    run_tick: u64,
) -> Result<(), String> {
    for index in due_process_faults(schedule, queued, run_tick) {
        let fault = &schedule.process_faults[index];
        controller
            .queue_guest_process_fault(fault.vm, command(fault)?)
            .map_err(|e| format!("process fault {}: {e:?}", fault.request_id))?;
        queued[index] = true;
    }
    Ok(())
}

fn all_setup_complete(controller: &SimulationController) -> bool {
    (0..controller.num_vms()).all(|index| controller.vm(index).fault_engine().is_setup_complete())
}

/// Hold every guest that has signalled `setup_complete` until all have, so
/// the cohort workload starts together.
///
/// Rounds give each VM the same exit budget, but an idle guest's virtual clock
/// jumps to its next timer at every halt while a booting guest's advances only
/// with its exits. Without the hold, a guest that finished booting spends its
/// guest-time retry or election budget before a slower peer has configured
/// its network. A held VM is paused by the runner, not the guest: it executes
/// nothing, and its virtual clock stands still until release. Without
/// `--hide-tsc` the guest reads the host TSC, so a held guest's clock keeps
/// advancing and its timers are already due at release; the Molten node keeps
/// its election timeout above its send bound so such a burst still elects.
struct SetupBarrier {
    held: Vec<bool>,
}

impl SetupBarrier {
    fn hold_ready(&mut self, controller: &mut SimulationController) {
        for (index, held) in self.held.iter_mut().enumerate() {
            let ready = controller.vm(index).fault_engine().is_setup_complete();
            if let Some(slot) = controller.vm_slot_mut(index) {
                if ready && !*held && slot.status == VmStatus::Running {
                    slot.status = VmStatus::Paused;
                    *held = true;
                }
            }
        }
    }

    fn release(&mut self, controller: &mut SimulationController) {
        for (index, held) in self.held.iter_mut().enumerate() {
            if let Some(slot) = controller.vm_slot_mut(index) {
                if std::mem::take(held) && slot.status == VmStatus::Paused {
                    slot.status = VmStatus::Running;
                }
            }
        }
    }
}

/// Step up to `rounds` scheduling rounds. Stops after the round in which a
/// stop signal arrived (returning `true`), after the round that completes
/// bootstrap when a setup barrier is given, or when no VM is running. The
/// rounds are the controller's own; only the points at which the runner looks
/// differ.
fn advance(
    controller: &mut SimulationController,
    rounds: u64,
    mut barrier: Option<&mut SetupBarrier>,
) -> Result<bool, String> {
    for _ in 0..rounds {
        if stop_requested() {
            return Ok(true);
        }
        let round = controller.step_round().map_err(|e| e.to_string())?;
        if let Some(barrier) = barrier.as_deref_mut() {
            if all_setup_complete(controller) {
                barrier.release(controller);
                // As `run_until_setup_complete`: idle detection and fault
                // scheduling count from here.
                controller.force_setup_complete();
                break;
            }
            barrier.hold_ready(controller);
            if barrier.held.iter().any(|held| *held) {
                continue;
            }
        }
        if round.vms_running == 0 {
            break;
        }
    }
    Ok(stop_requested())
}

fn absolute(path: &Path) -> Result<String, String> {
    std::fs::canonicalize(path)
        .map(|path| path.display().to_string())
        .map_err(|e| format!("{}: {e}", path.display()))
}

/// Boot every guest and advance setup in chunks to the barrier. Returns the
/// setup ticks run and whether a stop signal ended setup.
fn boot_and_setup(
    controller: &mut SimulationController,
    retained: &mut [Retained],
    options: &Options,
) -> Result<(u64, bool), String> {
    let out = options.out.as_path();
    let setup_start = controller.tick();
    let mut interrupted = false;
    let mut barrier = SetupBarrier {
        held: vec![false; options.vms],
    };
    // Setup and the run advance in chunks, with the serial console and
    // progress retained at every chunk boundary and a stop signal honored
    // after the current round.
    loop {
        let setup_ticks_run = controller.tick() - setup_start;
        if all_setup_complete(controller) || setup_ticks_run >= options.setup_ticks {
            break;
        }
        let chunk = (options.setup_ticks - setup_ticks_run).min(options.chunk_ticks);
        interrupted = advance(controller, chunk, Some(&mut barrier))?;
        drain_vms(controller, retained)?;
        write_progress(
            out,
            controller,
            retained,
            &Position {
                phase: "setup",
                setup_ticks_run: controller.tick() - setup_start,
                ticks_run: 0,
            },
        )?;
        if interrupted {
            break;
        }
    }
    // A guest that never signalled leaves the others held; the run decides.
    barrier.release(controller);
    Ok((controller.tick() - setup_start, interrupted))
}

/// Persist one cohort checkpoint under the reviewed cohort ceilings, in the
/// snapshot store's content-addressed layout (`snapshots/<sha256>.snapshot.bin`).
///
/// The runner captures the checkpoint at the end of setup but encodes it only
/// after the run: with a host-advancing guest TSC, guests that wait out a
/// long encode resume after a wall-time gap that a run without a checkpoint
/// never sees.
fn persist_setup_snapshot(
    snapshot: SimulationSnapshot,
    out: &Path,
) -> Result<(ReplayParentSnapshotRef, u64), String> {
    let (reference, bytes, decoded_bytes) =
        encode_cohort_snapshot_artifact(&snapshot).map_err(|e| format!("setup snapshot: {e}"))?;
    drop(snapshot);
    let path = resolve(out, &reference.path).map_err(|e| format!("setup snapshot: {e}"))?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("setup snapshot: {e}"))?;
    }
    chaoscontrol_evidence::guest_execution::write_new(&path, &bytes)
        .map_err(|e| format!("setup snapshot {}: {e}", path.display()))?;
    Ok((reference, decoded_bytes))
}

/// Run the cohort; `Ok(true)` means a stop signal ended it early.
fn run(options: Options) -> Result<bool, String> {
    std::fs::create_dir(&options.out)
        .map_err(|e| format!("create {}: {e}", options.out.display()))?;
    std::fs::create_dir(options.out.join("serial")).map_err(|e| e.to_string())?;
    let kernel = absolute(&options.kernel)?;
    let initrd = absolute(&options.initrd)?;
    let disk_image = options.disk_image.as_deref().map(absolute).transpose()?;
    let fault_schedule = options
        .fault_schedule
        .as_deref()
        .map(|path| {
            let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
            admit_schedule(&bytes, options.vms, options.ticks).map(|schedule| (path, schedule))
        })
        .transpose()?;
    let mut vm_config = VmConfig {
        extra_cmdline: (!options.cmdline.is_empty()).then(|| options.cmdline.clone()),
        ..VmConfig::default()
    };
    if let Some(memory_mb) = options.memory_mb {
        vm_config.memory_size = memory_mb * MIB;
    }
    // `--hide-tsc` applies the explorer's guest determinism policy
    // (`chaoscontrol_explore::explorer::admit_guest_determinism_policy`): the
    // guest keeps time with jiffies from the virtual PIT. Without it the guest
    // uses `clocksource=tsc` and reads the host-advancing hardware TSC between
    // exits, so identical runs can diverge. Off by default: Aspen's node does
    // not commit within its run under the jiffies clocksource.
    vm_config.cpu.hide_tsc = options.hide_tsc;
    let config = SimulationConfig {
        num_vms: options.vms,
        vm_config,
        kernel_path: kernel.clone(),
        initrd_path: Some(initrd.clone()),
        disk_image_path: disk_image.clone(),
        seed: options.seed,
        quantum: options.quantum,
        // Faults come only from the admitted schedule, installed at the end
        // of setup so its ticks count from the same point in every run.
        random_faults: false,
        // A scheduled whole-VM restart reboots the guest inline until it
        // signals setup_complete again; give it the same exit budget as setup.
        bootstrap_budget: Some(options.setup_ticks.saturating_mul(options.quantum)),
        ..Default::default()
    };
    // Admit the kernel, initrd and data image as opened file capabilities, the
    // path through which the controller loads the shared disk image into each
    // VM's copy-on-write block device.
    let open = |path: &str| std::fs::File::open(path).map_err(|e| format!("{path}: {e}"));
    let kernel_file = open(&kernel)?;
    let initrd_file = open(&initrd)?;
    let disk_file = disk_image.as_deref().map(open).transpose()?;
    if let Some(interval) = options.host_watchdog_us {
        // Read by each VM at construction; set before any VMM thread exists.
        std::env::set_var(HOST_WATCHDOG_ENV, interval.to_string());
    }
    let host_watchdog_us = std::env::var(HOST_WATCHDOG_ENV).ok();
    let mut controller = SimulationController::new_from_files(
        config,
        &kernel_file,
        Some(&initrd_file),
        disk_file.as_ref(),
    )
    .map_err(|e| e.to_string())?;
    let mut retained: Vec<Retained> = (0..options.vms)
        .map(|index| {
            std::fs::OpenOptions::new()
                .append(true)
                .create_new(true)
                .open(options.out.join(format!("serial/vm-{index}.log")))
                .map(|serial| Retained {
                    observations: Vec::new(),
                    drains: Vec::new(),
                    serial,
                    serial_bytes: 0,
                })
                .map_err(|e| e.to_string())
        })
        .collect::<Result<_, _>>()?;
    let out = options.out.as_path();
    let (setup_ticks_run, mut interrupted) = match &options.replay {
        None => boot_and_setup(&mut controller, &mut retained, &options)?,
        Some(replay) => {
            let bytes = std::fs::read(&replay.snapshot)
                .map_err(|e| format!("{}: {e}", replay.snapshot.display()))?;
            let retained_snapshot = decode_cohort_snapshot_artifact(&replay.reference, &bytes)
                .map_err(|e| format!("setup snapshot: {e}"))?;
            drop(bytes);
            controller
                .restore_all(&retained_snapshot.snapshot)
                .map_err(|e| format!("restore setup snapshot: {e}"))?;
            (replay.setup_ticks_run, stop_requested())
        }
    };
    let setup_complete: Vec<bool> = (0..options.vms)
        .map(|index| controller.vm(index).fault_engine().is_setup_complete())
        .collect();
    // The checkpoint is captured after the barrier and before the fault
    // schedule is installed, so a replay installs the same schedule at the
    // same tick. The retaining run then restores its own checkpoint, so the
    // original run phase and every replay start from the same restore path.
    let setup_capture = if options.setup_snapshot && !interrupted {
        let snapshot = controller
            .snapshot_all()
            .map_err(|e| format!("setup snapshot: {e}"))?;
        controller
            .restore_all(&snapshot)
            .map_err(|e| format!("restore setup snapshot: {e}"))?;
        Some(snapshot)
    } else {
        None
    };
    let start_tick = controller.tick();
    if let Some((_, schedule)) = &fault_schedule {
        controller
            .set_schedule(engine_schedule(schedule, start_tick)?)
            .map_err(|e| e.to_string())?;
    }
    let process_fault_count = fault_schedule
        .as_ref()
        .map_or(0, |(_, schedule)| schedule.process_faults.len());
    let mut queued = vec![false; process_fault_count];
    let mut stopped_early = false;
    while !interrupted && controller.tick() - start_tick < options.ticks {
        let run_tick = controller.tick() - start_tick;
        let mut chunk = (options.ticks - run_tick).min(options.chunk_ticks);
        if let Some((_, schedule)) = &fault_schedule {
            queue_due_process_faults(&mut controller, schedule, &mut queued, run_tick)?;
            if let Some(next) = schedule
                .process_faults
                .iter()
                .zip(&queued)
                .filter(|(_, queued)| !**queued)
                .map(|(fault, _)| fault.at_tick)
                .min()
            {
                chunk = chunk.min(next - run_tick);
            }
        }
        interrupted = advance(&mut controller, chunk, None)?;
        drain_vms(&mut controller, &mut retained)?;
        write_progress(
            out,
            &controller,
            &retained,
            &Position {
                phase: "run",
                setup_ticks_run,
                ticks_run: controller.tick() - start_tick,
            },
        )?;
        if options.stop_when_drained && retained.iter().all(|vm| !vm.drains.is_empty()) {
            stopped_early = true;
            break;
        }
    }
    let rejections: Vec<_> = (0..options.vms)
        .map(|index| {
            let state = controller.vm(index).protocol_observation_state();
            json!({
                "vm": index,
                "malformed": state.rejections.malformed,
                "scheduler_claimed": state.rejections.scheduler_claimed,
                "record_bound": state.rejections.record_bound,
                "byte_bound": state.rejections.byte_bound,
                "drain_bound": state.rejections.drain_bound,
            })
        })
        .collect();

    let mut observations = Vec::new();
    let mut drains = Vec::new();
    for vm in &mut retained {
        observations.append(&mut vm.observations);
        drains.append(&mut vm.drains);
        vm.serial.sync_all().map_err(|e| e.to_string())?;
    }
    write_json_new(&out.join("observations.json"), &observations).map_err(|e| e.to_string())?;
    write_json_new(&out.join("drains.json"), &drains).map_err(|e| e.to_string())?;
    if let Some((path, _)) = &fault_schedule {
        std::fs::copy(path, out.join("fault-schedule.json"))
            .map_err(|e| format!("retain fault schedule: {e}"))?;
        // The ledger keys attempts by a structured id, which JSON objects
        // cannot carry; retain them as an ordered list of pairs instead.
        let outcomes = controller.fault_outcomes();
        let attempts: Vec<_> = outcomes
            .attempts
            .iter()
            .map(|(id, state)| json!({"attempt": id, "state": state}))
            .collect();
        write_json_new(
            &out.join("fault-outcomes.json"),
            &json!({
                "attempts": attempts,
                "events": outcomes.events,
                "counters": outcomes.counters,
                "control_events": outcomes.control_events,
            }),
        )
        .map_err(|e| e.to_string())?;
    }
    let setup_snapshot = setup_capture
        .map(|snapshot| persist_setup_snapshot(snapshot, out))
        .transpose()?;
    // The checkpoint a replay can restore: retained by this run, or restored
    // from the replayed bundle.
    let checkpoint = match (&setup_snapshot, &options.replay) {
        (Some((reference, decoded_bytes)), _) => Some((
            reference.clone(),
            Some(*decoded_bytes),
            reference.path.clone(),
        )),
        (None, Some(replay)) => Some((replay.reference.clone(), None, absolute(&replay.snapshot)?)),
        (None, None) => None,
    };
    write_json_new(
        &out.join("run-config.json"),
        &json!({
            "schema": RUN_CONFIG_SCHEMA,
            "vms": options.vms,
            "vcpus_per_vm": 1,
            "seed": options.seed,
            "quantum": options.quantum,
            "memory_mb": options.memory_mb,
            "cmdline": options.cmdline,
            "setup_ticks": options.setup_ticks,
            "setup_ticks_run": setup_ticks_run,
            "chunk_ticks": options.chunk_ticks,
            "ticks_requested": options.ticks,
            "ticks_run": controller.tick() - start_tick,
            "stop_when_drained": options.stop_when_drained,
            "stopped_early": stopped_early,
            "interrupted": interrupted,
            "setup_complete": setup_complete,
            "setup_barrier": true,
            "hide_tsc": options.hide_tsc,
            "random_faults": false,
            // Host-operational only: changes wall time, never guest state.
            "host_watchdog_us": host_watchdog_us,
            "fault_schedule": fault_schedule.as_ref().map(|_| "fault-schedule.json"),
            "process_faults_queued": queued.iter().filter(|queued| **queued).count(),
            "protocol_rejections": rejections,
            "observations": observations.len(),
            "drains": drains.len(),
            "origin": if options.replay.is_some() { "setup-snapshot" } else { "boot" },
            "replay_of": options.replay.as_ref().map(|replay| &replay.execution_ref),
            "setup_snapshot": checkpoint.as_ref().map(|(reference, _, _)| reference),
            "setup_snapshot_decoded_bytes": checkpoint.as_ref().and_then(|(_, bytes, _)| *bytes),
        }),
    )
    .map_err(|e| e.to_string())?;

    let measure = |role: &str, name: &str, location: &str| {
        artifact(out, role, name, location).map_err(|e| format!("{location}: {e}"))
    };
    let mut artifacts = vec![
        measure("kernel", "vmlinux", &kernel)?,
        measure("initrd", "initrd", &initrd)?,
        measure("run-config", "run-config.json", "run-config.json")?,
        measure("observations", "observations.json", "observations.json")?,
        measure("drains", "drains.json", "drains.json")?,
    ];
    if let Some(disk) = &disk_image {
        artifacts.push(measure("disk-image", "disk-image", disk)?);
    }
    if fault_schedule.is_some() {
        artifacts.push(measure(
            "fault-schedule",
            "fault-schedule.json",
            "fault-schedule.json",
        )?);
        artifacts.push(measure(
            "fault-outcomes",
            "fault-outcomes.json",
            "fault-outcomes.json",
        )?);
    }
    for index in 0..options.vms {
        artifacts.push(measure(
            "serial",
            &format!("serial-vm-{index}.log"),
            &format!("serial/vm-{index}.log"),
        )?);
    }
    if let Some((_, _, location)) = &checkpoint {
        artifacts.push(measure("setup-snapshot", "setup-snapshot", location)?);
    }
    write_json_new(
        &out.join("run.json"),
        &RunManifest {
            schema: RUN_SCHEMA.into(),
            artifacts,
        },
    )
    .map_err(|e| e.to_string())?;
    println!(
        "guest-cohort-run: vms={} observations={} drains={} setup_complete={:?} ticks_run={} interrupted={} out={}",
        options.vms,
        observations.len(),
        drains.len(),
        setup_complete,
        controller.tick() - start_tick,
        interrupted,
        out.display()
    );
    Ok(interrupted)
}

fn main() {
    // VMM warnings (guest panic, crash, unhandled exit) reach stderr; RUST_LOG
    // raises the level for diagnosis.
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    let result = install_stop_handlers()
        .and_then(|()| parse(std::env::args().skip(1)))
        .and_then(run);
    match result {
        Ok(false) => {}
        Ok(true) => {
            eprintln!("guest-cohort-run: stopped by signal; partial run directory retained");
            std::process::exit(INTERRUPTED_EXIT);
        }
        Err(error) => {
            eprintln!("guest-cohort-run: {error}");
            std::process::exit(2);
        }
    }
}
