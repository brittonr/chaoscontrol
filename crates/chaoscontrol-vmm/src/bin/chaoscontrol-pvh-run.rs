//! Deterministic Static-PVH ELF64/ELF32 runner CLI for ChaosControl VMM.
//!
//! Usage:
//! ```text
//! chaoscontrol-pvh-run --elf <PATH> [--cmdline <STR>] [--seed <U64>]
//!                      [--memory-mb <N>] [--max-exits <U64>] [--prompt <STR>]
//!                      [--serial-cmd <LINE> ...] [--snapshot-replay] [--json]
//! ```

use chaoscontrol_vmm::pvh::PvhBootInfo;
use chaoscontrol_vmm::registers::RegisterState;
use chaoscontrol_vmm::vm::{DeterministicVm, SerialMirrorTarget, VmConfig};
use serde::Serialize;
use std::io::Read;
use std::process::ExitCode;

const DEFAULT_MEMORY_MB: usize = 64;
const MIN_MEMORY_MB: usize = 2;
const MAX_MEMORY_MB: usize = 4096;
const DEFAULT_MAX_EXITS: u64 = 100_000;
const BYTES_PER_MIB: usize = 1024 * 1024;
const EXEC_DIGEST_DOMAIN: &[u8] = b"chaoscontrol-pvh-exec-digest/v1\0";

#[derive(Debug, Clone, PartialEq, Eq)]
struct CliArgs {
    elf: String,
    cmdline: Option<String>,
    seed: u64,
    memory_mb: usize,
    max_exits: u64,
    prompt: Option<String>,
    serial_cmds: Vec<String>,
    snapshot_replay: bool,
    json: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ParseOutcome {
    Help,
    Run(CliArgs),
}

#[derive(Debug, Clone, Serialize)]
struct SnapshotReplayReport {
    enabled: bool,
    matched: Option<bool>,
    replay_execution_digest: Option<String>,
    replay_serial_blake3: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
struct PvhRunReceipt {
    status: String,
    seed: u64,
    elf_blake3: String,
    boot_info: PvhBootInfo,
    serial_output: String,
    serial_blake3: String,
    exit_count: u64,
    io_exit_count: u64,
    virtual_tsc: u64,
    halted: bool,
    panic_detected: bool,
    final_regs: RegisterState,
    ram_blake3: String,
    execution_digest: String,
    snapshot_replay: SnapshotReplayReport,
}

#[derive(Debug, Clone, Serialize)]
struct PvhErrorReceipt {
    status: String,
    error: String,
}

struct RunMetrics {
    serial_output: String,
    serial_blake3: String,
    exit_count: u64,
    io_exit_count: u64,
    virtual_tsc: u64,
    halted: bool,
    panic_detected: bool,
    final_regs: RegisterState,
    ram_blake3: String,
    execution_digest: String,
}

fn usage_text() -> &'static str {
    "Usage: chaoscontrol-pvh-run --elf <PATH> [OPTIONS]\n\
     \n\
     Options:\n\
       --elf <PATH>           Path to a Static-PVH ELF64/ELF32 image (required)\n\
       --cmdline <STR>        Optional guest kernel command line\n\
       --seed <U64>           Deterministic PRNG/entropy seed (default: 0)\n\
       --memory-mb <N>        Guest RAM size in MiB (default: 64, range: 2..=4096)\n\
       --max-exits <U64>      Maximum guest VM exit budget (default: 100000)\n\
       --prompt <STR>         Serial prompt substring to wait for before/after commands\n\
       --serial-cmd <LINE>    Command line to inject over COM1 RX (repeatable; appends \\n)\n\
       --snapshot-replay      Capture VmSnapshot, restore, replay, and verify digest parity\n\
       --json                 Emit deterministic JSON receipt on stdout\n\
       -h, --help             Print this help message\n"
}

fn parse_args<I>(args: I) -> Result<ParseOutcome, String>
where
    I: IntoIterator<Item = String>,
{
    let mut iter = args.into_iter();
    let _program = iter.next();

    let mut elf: Option<String> = None;
    let mut cmdline: Option<String> = None;
    let mut seed: u64 = 0;
    let mut memory_mb: usize = DEFAULT_MEMORY_MB;
    let mut max_exits: u64 = DEFAULT_MAX_EXITS;
    let mut prompt: Option<String> = None;
    let mut serial_cmds: Vec<String> = Vec::new();
    let mut snapshot_replay = false;
    let mut json = false;

    while let Some(arg) = iter.next() {
        let (flag, inline_value) = match arg.split_once('=') {
            Some((f, v)) => (f, Some(v.to_string())),
            None => (arg.as_str(), None),
        };

        let mut next_value = |flag_name: &str| -> Result<String, String> {
            if let Some(v) = inline_value.clone() {
                Ok(v)
            } else {
                iter.next()
                    .ok_or_else(|| format!("missing value for {flag_name}"))
            }
        };

        match flag {
            "-h" | "--help" => return Ok(ParseOutcome::Help),
            "--elf" => {
                elf = Some(next_value("--elf")?);
            }
            "--cmdline" => {
                cmdline = Some(next_value("--cmdline")?);
            }
            "--seed" => {
                let raw = next_value("--seed")?;
                seed = raw
                    .parse::<u64>()
                    .map_err(|e| format!("invalid --seed {raw:?}: {e}"))?;
            }
            "--memory-mb" => {
                let raw = next_value("--memory-mb")?;
                let parsed = raw
                    .parse::<usize>()
                    .map_err(|e| format!("invalid --memory-mb {raw:?}: {e}"))?;
                if !(MIN_MEMORY_MB..=MAX_MEMORY_MB).contains(&parsed) {
                    return Err(format!(
                        "--memory-mb must be in {MIN_MEMORY_MB}..={MAX_MEMORY_MB}, got {parsed}"
                    ));
                }
                memory_mb = parsed;
            }
            "--max-exits" => {
                let raw = next_value("--max-exits")?;
                let parsed = raw
                    .parse::<u64>()
                    .map_err(|e| format!("invalid --max-exits {raw:?}: {e}"))?;
                if parsed == 0 {
                    return Err("--max-exits must be >= 1".to_string());
                }
                max_exits = parsed;
            }
            "--prompt" => {
                let val = next_value("--prompt")?;
                if val.is_empty() {
                    return Err("--prompt must not be empty".to_string());
                }
                prompt = Some(val);
            }
            "--serial-cmd" => {
                serial_cmds.push(next_value("--serial-cmd")?);
            }
            "--snapshot-replay" => {
                if inline_value.is_some() {
                    return Err("--snapshot-replay does not take a value".to_string());
                }
                snapshot_replay = true;
            }
            "--json" => {
                if inline_value.is_some() {
                    return Err("--json does not take a value".to_string());
                }
                json = true;
            }
            other => {
                return Err(format!("unknown argument: {other}"));
            }
        }
    }

    let elf = elf.ok_or_else(|| "missing required argument: --elf <PATH>".to_string())?;
    if elf.is_empty() {
        return Err("--elf path must not be empty".to_string());
    }

    Ok(ParseOutcome::Run(CliArgs {
        elf,
        cmdline,
        seed,
        memory_mb,
        max_exits,
        prompt,
        serial_cmds,
        snapshot_replay,
        json,
    }))
}

fn hash_file_blake3(path: &str) -> Result<String, String> {
    let mut file =
        std::fs::File::open(path).map_err(|e| format!("failed to open ELF {path:?}: {e}"))?;
    let mut hasher = blake3::Hasher::new();
    let mut buf = [0u8; 16 * 1024];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| format!("failed to read ELF {path:?}: {e}"))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize().to_hex().to_string())
}

struct DigestInputs<'a> {
    seed: u64,
    elf_blake3: &'a str,
    serial_blake3: &'a str,
    ram_blake3: &'a str,
    exit_count: u64,
    io_exit_count: u64,
    virtual_tsc: u64,
    halted: bool,
    panic_detected: bool,
    regs: &'a RegisterState,
}

fn compute_execution_digest(inputs: &DigestInputs<'_>) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(EXEC_DIGEST_DOMAIN);
    hasher.update(&inputs.seed.to_le_bytes());
    hasher.update(inputs.elf_blake3.as_bytes());
    hasher.update(inputs.serial_blake3.as_bytes());
    hasher.update(inputs.ram_blake3.as_bytes());
    hasher.update(&inputs.exit_count.to_le_bytes());
    hasher.update(&inputs.io_exit_count.to_le_bytes());
    hasher.update(&inputs.virtual_tsc.to_le_bytes());
    hasher.update(&[u8::from(inputs.halted), u8::from(inputs.panic_detected)]);

    let regs = inputs.regs;
    let reg_words: [u64; 27] = [
        regs.rip,
        regs.rsp,
        regs.rax,
        regs.rbx,
        regs.rcx,
        regs.rdx,
        regs.rsi,
        regs.rdi,
        regs.rbp,
        regs.r8,
        regs.r9,
        regs.r10,
        regs.r11,
        regs.r12,
        regs.r13,
        regs.r14,
        regs.r15,
        regs.rflags,
        regs.cs,
        regs.ss,
        regs.ds,
        regs.es,
        regs.fs,
        regs.gs,
        regs.cr0,
        regs.cr3,
        regs.cr4,
    ];
    for word in reg_words {
        hasher.update(&word.to_le_bytes());
    }
    hasher.finalize().to_hex().to_string()
}

fn capture_run_metrics(
    vm: &DeterministicVm,
    elf_blake3: &str,
    seed: u64,
    serial_output: String,
    halted: bool,
) -> Result<RunMetrics, String> {
    let serial_blake3 = blake3::hash(serial_output.as_bytes()).to_hex().to_string();
    let ram_blake3 = blake3::hash(&vm.memory().dump()).to_hex().to_string();
    let exit_count = vm.exit_count();
    let io_exit_count = vm.io_exit_count();
    let virtual_tsc = vm.virtual_tsc();
    let panic_detected = vm.is_panic_detected();
    let final_regs = vm
        .read_vcpu_registers(0)
        .map_err(|e| format!("failed to read final vCPU registers: {e}"))?;
    let execution_digest = compute_execution_digest(&DigestInputs {
        seed,
        elf_blake3,
        serial_blake3: &serial_blake3,
        ram_blake3: &ram_blake3,
        exit_count,
        io_exit_count,
        virtual_tsc,
        halted,
        panic_detected,
        regs: &final_regs,
    });

    Ok(RunMetrics {
        serial_output,
        serial_blake3,
        exit_count,
        io_exit_count,
        virtual_tsc,
        halted,
        panic_detected,
        final_regs,
        ram_blake3,
        execution_digest,
    })
}

fn run_scripted_commands(
    vm: &mut DeterministicVm,
    prompt: Option<&str>,
    serial_cmds: &[String],
    max_exits: u64,
) -> Result<(String, bool), String> {
    let mut remaining = max_exits;
    let mut output = String::new();
    let mut halted = false;

    for (idx, cmd) in serial_cmds.iter().enumerate() {
        if halted {
            return Err(format!(
                "VM halted before scripted command #{} ({cmd:?}) could be sent",
                idx + 1
            ));
        }
        let line = if cmd.ends_with('\n') {
            cmd.clone()
        } else {
            format!("{cmd}\n")
        };
        let outcome = vm
            .send_serial_input_bounded(line.as_bytes(), prompt, remaining)
            .map_err(|e| format!("failed while sending command #{} ({cmd:?}): {e}", idx + 1))?;
        output.push_str(&outcome.serial_output);
        remaining = remaining.saturating_sub(outcome.exits_executed);
        halted = outcome.halted;

        if let Some(pat) = prompt {
            if !halted && !outcome.pattern_matched {
                return Err(format!(
                    "exhausted exit budget waiting for prompt {pat:?} after command #{} ({cmd:?})",
                    idx + 1
                ));
            }
        }
    }

    if prompt.is_none() && !halted && remaining > 0 {
        let (_exits, post_halted) = vm
            .run_bounded(remaining)
            .map_err(|e| format!("VM run failed after scripted commands: {e}"))?;
        output.push_str(&vm.take_serial_output());
        halted = post_halted;
    }

    Ok((output, halted))
}

fn run_unscripted_phase(
    vm: &mut DeterministicVm,
    prompt: Option<&str>,
    max_exits: u64,
) -> Result<(String, bool), String> {
    if let Some(pat) = prompt {
        let outcome = vm
            .run_until_bounded(pat, max_exits)
            .map_err(|e| format!("VM failed while waiting for prompt {pat:?}: {e}"))?;
        if !outcome.pattern_matched && !outcome.halted {
            return Err(format!(
                "prompt {pat:?} not observed within {max_exits} exits"
            ));
        }
        Ok((outcome.serial_output, outcome.halted))
    } else {
        let (_exits, halted) = vm
            .run_bounded(max_exits)
            .map_err(|e| format!("VM bounded execution failed: {e}"))?;
        Ok((vm.take_serial_output(), halted))
    }
}

fn execute_pvh_run(args: &CliArgs) -> Result<PvhRunReceipt, String> {
    let memory_size = args
        .memory_mb
        .checked_mul(BYTES_PER_MIB)
        .ok_or_else(|| "guest memory size overflow".to_string())?;

    let mut config = VmConfig::single_vcpu(args.seed, false);
    config.memory_size = memory_size;
    config.serial_mirror = SerialMirrorTarget::CaptureOnly;

    let mut vm = DeterministicVm::new(config).map_err(|e| format!("failed to create VM: {e}"))?;
    let boot_info = vm
        .load_pvh_kernel_file(&args.elf, args.cmdline.as_deref())
        .map_err(|e| format!("failed to load Static-PVH ELF {:?}: {e}", args.elf))?;
    let elf_blake3 = hash_file_blake3(&args.elf)?;

    let (primary, snapshot_replay) = if !args.serial_cmds.is_empty() && args.prompt.is_some() {
        let prompt = args.prompt.as_deref().unwrap_or_default();
        let boot_outcome = vm
            .run_until_bounded(prompt, args.max_exits)
            .map_err(|e| format!("VM failed before initial prompt {prompt:?}: {e}"))?;
        if !boot_outcome.pattern_matched && !boot_outcome.halted {
            return Err(format!(
                "initial prompt {prompt:?} not observed within {} exits",
                args.max_exits
            ));
        }
        if boot_outcome.halted {
            return Err(format!(
                "VM halted before scripted serial commands could be sent (serial: {:?})",
                boot_outcome.serial_output
            ));
        }

        let boot_serial = boot_outcome.serial_output;
        let post_boot_budget = args.max_exits.saturating_sub(boot_outcome.exits_executed);

        let boot_snapshot = if args.snapshot_replay {
            Some(
                vm.snapshot()
                    .map_err(|e| format!("failed to capture post-boot VmSnapshot: {e}"))?,
            )
        } else {
            None
        };

        let (cmd_serial, halted) =
            run_scripted_commands(&mut vm, Some(prompt), &args.serial_cmds, post_boot_budget)?;
        let full_serial = format!("{boot_serial}{cmd_serial}");
        let primary = capture_run_metrics(&vm, &elf_blake3, args.seed, full_serial, halted)?;

        let replay_report = if let Some(snapshot) = boot_snapshot {
            vm.restore(&snapshot)
                .map_err(|e| format!("failed to restore post-boot VmSnapshot: {e}"))?;
            let _ = vm.take_serial_output();
            let (replay_cmd_serial, replay_halted) =
                run_scripted_commands(&mut vm, Some(prompt), &args.serial_cmds, post_boot_budget)?;
            let replay_full_serial = format!("{boot_serial}{replay_cmd_serial}");
            let replay = capture_run_metrics(
                &vm,
                &elf_blake3,
                args.seed,
                replay_full_serial,
                replay_halted,
            )?;
            let matched = replay.execution_digest == primary.execution_digest
                && replay.serial_blake3 == primary.serial_blake3;
            SnapshotReplayReport {
                enabled: true,
                matched: Some(matched),
                replay_execution_digest: Some(replay.execution_digest),
                replay_serial_blake3: Some(replay.serial_blake3),
            }
        } else {
            SnapshotReplayReport {
                enabled: false,
                matched: None,
                replay_execution_digest: None,
                replay_serial_blake3: None,
            }
        };

        (primary, replay_report)
    } else {
        let initial_snapshot = if args.snapshot_replay {
            Some(
                vm.snapshot()
                    .map_err(|e| format!("failed to capture initial VmSnapshot: {e}"))?,
            )
        } else {
            None
        };

        let (serial_output, halted) = if args.serial_cmds.is_empty() {
            run_unscripted_phase(&mut vm, args.prompt.as_deref(), args.max_exits)?
        } else {
            run_scripted_commands(
                &mut vm,
                args.prompt.as_deref(),
                &args.serial_cmds,
                args.max_exits,
            )?
        };
        let primary = capture_run_metrics(&vm, &elf_blake3, args.seed, serial_output, halted)?;

        let replay_report = if let Some(snapshot) = initial_snapshot {
            vm.restore(&snapshot)
                .map_err(|e| format!("failed to restore initial VmSnapshot: {e}"))?;
            let _ = vm.take_serial_output();
            let (replay_serial, replay_halted) = if args.serial_cmds.is_empty() {
                run_unscripted_phase(&mut vm, args.prompt.as_deref(), args.max_exits)?
            } else {
                run_scripted_commands(
                    &mut vm,
                    args.prompt.as_deref(),
                    &args.serial_cmds,
                    args.max_exits,
                )?
            };
            let replay =
                capture_run_metrics(&vm, &elf_blake3, args.seed, replay_serial, replay_halted)?;
            let matched = replay.execution_digest == primary.execution_digest
                && replay.serial_blake3 == primary.serial_blake3;
            SnapshotReplayReport {
                enabled: true,
                matched: Some(matched),
                replay_execution_digest: Some(replay.execution_digest),
                replay_serial_blake3: Some(replay.serial_blake3),
            }
        } else {
            SnapshotReplayReport {
                enabled: false,
                matched: None,
                replay_execution_digest: None,
                replay_serial_blake3: None,
            }
        };

        (primary, replay_report)
    };

    let status = if snapshot_replay.enabled && snapshot_replay.matched != Some(true) {
        "replay_mismatch".to_string()
    } else {
        "ok".to_string()
    };

    Ok(PvhRunReceipt {
        status,
        seed: args.seed,
        elf_blake3,
        boot_info,
        serial_output: primary.serial_output,
        serial_blake3: primary.serial_blake3,
        exit_count: primary.exit_count,
        io_exit_count: primary.io_exit_count,
        virtual_tsc: primary.virtual_tsc,
        halted: primary.halted,
        panic_detected: primary.panic_detected,
        final_regs: primary.final_regs,
        ram_blake3: primary.ram_blake3,
        execution_digest: primary.execution_digest,
        snapshot_replay,
    })
}

fn emit_error(json: bool, error: &str) -> ExitCode {
    if json {
        let receipt = PvhErrorReceipt {
            status: "error".to_string(),
            error: error.to_string(),
        };
        if let Ok(rendered) = serde_json::to_string_pretty(&receipt) {
            println!("{rendered}");
        }
    }
    eprintln!("error: {error}");
    ExitCode::FAILURE
}

fn main() -> ExitCode {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();

    let raw_args: Vec<String> = std::env::args().collect();
    let wants_json = raw_args.iter().any(|a| a == "--json");

    let args = match parse_args(raw_args) {
        Ok(ParseOutcome::Help) => {
            print!("{}", usage_text());
            return ExitCode::SUCCESS;
        }
        Ok(ParseOutcome::Run(parsed)) => parsed,
        Err(err) => return emit_error(wants_json, &err),
    };

    let receipt = match execute_pvh_run(&args) {
        Ok(receipt) => receipt,
        Err(err) => return emit_error(args.json, &err),
    };

    let exit_code = if receipt.status == "ok" {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    };

    if args.json {
        match serde_json::to_string_pretty(&receipt) {
            Ok(rendered) => println!("{rendered}"),
            Err(e) => return emit_error(false, &format!("failed to serialize JSON receipt: {e}")),
        }
    } else {
        print!("{}", receipt.serial_output);
        if !receipt.serial_output.ends_with('\n') && !receipt.serial_output.is_empty() {
            println!();
        }
        eprintln!(
            "chaoscontrol-pvh-run: status={} exits={} io={} vtsc={} halted={} panic={} exec_digest={}",
            receipt.status,
            receipt.exit_count,
            receipt.io_exit_count,
            receipt.virtual_tsc,
            receipt.halted,
            receipt.panic_detected,
            receipt.execution_digest,
        );
        if receipt.snapshot_replay.enabled {
            eprintln!(
                "chaoscontrol-pvh-run: snapshot_replay matched={:?} replay_digest={:?}",
                receipt.snapshot_replay.matched, receipt.snapshot_replay.replay_execution_digest,
            );
        }
    }

    exit_code
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|v| (*v).to_string()).collect()
    }

    #[test]
    fn parse_args_accepts_full_flag_contract() {
        let parsed = parse_args(s(&[
            "chaoscontrol-pvh-run",
            "--elf",
            "/path/to/kernel.elf",
            "--cmdline",
            "noble=1",
            "--seed",
            "42",
            "--memory-mb",
            "32",
            "--max-exits",
            "25000",
            "--prompt",
            "noble> ",
            "--serial-cmd",
            "ps",
            "--serial-cmd=set k v",
            "--serial-cmd",
            "shutdown",
            "--snapshot-replay",
            "--json",
        ]))
        .expect("parse valid flags");

        assert_eq!(
            parsed,
            ParseOutcome::Run(CliArgs {
                elf: "/path/to/kernel.elf".to_string(),
                cmdline: Some("noble=1".to_string()),
                seed: 42,
                memory_mb: 32,
                max_exits: 25_000,
                prompt: Some("noble> ".to_string()),
                serial_cmds: vec![
                    "ps".to_string(),
                    "set k v".to_string(),
                    "shutdown".to_string()
                ],
                snapshot_replay: true,
                json: true,
            })
        );
    }

    #[test]
    fn parse_args_rejects_missing_elf_and_invalid_bounds() {
        assert!(parse_args(s(&["chaoscontrol-pvh-run", "--json"])).is_err());
        assert!(parse_args(s(&[
            "chaoscontrol-pvh-run",
            "--elf",
            "k.elf",
            "--max-exits",
            "0"
        ]))
        .is_err());
        assert!(parse_args(s(&[
            "chaoscontrol-pvh-run",
            "--elf",
            "k.elf",
            "--memory-mb",
            "1"
        ]))
        .is_err());
        assert!(parse_args(s(&[
            "chaoscontrol-pvh-run",
            "--elf",
            "k.elf",
            "--prompt",
            ""
        ]))
        .is_err());
        assert!(parse_args(s(&["chaoscontrol-pvh-run", "--unknown"])).is_err());
    }
}
