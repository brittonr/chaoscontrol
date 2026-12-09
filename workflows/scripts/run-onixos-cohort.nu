#!/usr/bin/env nu
# Deterministic OnixOS 3-node fleet cohort runner for ChaosControl.
# Validates `contracts/onixos-fleet-cohort/profile.ncl`, checks real ChaosControl
# hypervisor artifacts honestly (never faking PASS), runs `chaoscontrol-explore run`
# when artifacts and /dev/kvm exist, and writes a BLAKE3-pinned report plus a
# `kiln.failure-trace.v1` envelope on failure.

def find-nickel [] {
    let from_path = (which nickel | get -o 0.path)
    if ($from_path != null) and ($from_path | is-not-empty) {
        return $from_path
    }
    let store_matches = (glob /nix/store/*-nickel-*/bin/nickel | sort)
    if ($store_matches | is-not-empty) {
        return ($store_matches | last)
    }
    error make { msg: "nickel binary not found in PATH or /nix/store" }
}

def blake3-of-file [path: string]: nothing -> string {
    let out = (^b3sum --no-names $path | complete)
    if $out.exit_code != 0 {
        error make { msg: $"b3sum failed on ($path): ($out.stderr)" }
    }
    $"blake3:($out.stdout | str trim)"
}

def resolve-candidate [env_name: string, fallbacks: list<string>]: nothing -> record<found: bool, path: string> {
    let from_env = ($env | get -o $env_name | default "")
    if ($from_env | is-not-empty) and ($from_env | path exists) {
        return { found: true, path: $from_env }
    }
    for cand in $fallbacks {
        if ($cand | is-not-empty) and ($cand | path exists) {
            return { found: true, path: $cand }
        }
    }
    { found: false, path: "" }
}

def write-failure-trace [
    out_path: string,
    reason_code: string,
    summary: string,
    profile_path: string,
    profile_blake3: string,
    command_line: string,
    exit_code: int,
    missing_artifacts: list<string>
] {
    let envelope = {
        schema: "kiln.failure-trace.v1",
        producer: "chaoscontrol.onixos-fleet-cohort-runner",
        timestamp_utc: (date now | format date "%Y-%m-%dT%H:%M:%SZ"),
        reason_code: $reason_code,
        summary: $summary,
        profile_path: $profile_path,
        profile_blake3: $profile_blake3,
        command: $command_line,
        exit_code: $exit_code,
        missing_artifacts: $missing_artifacts,
        remediation: "Build required artifacts with: nix build .#chaoscontrol-vmm .#net-vmlinux .#initrd-molten-cohort-node .#molten-cohort-disk-image",
    }
    $envelope | to json --indent 2 | save --force $out_path
}

def main [
    --profile: string = "contracts/onixos-fleet-cohort/fixtures/valid/aspen-fleet-3node.ncl",
    --output-dir: string = ".chaoscontrol-cohort-run",
    --dry-run
] {
    mkdir $output_dir
    let nickel_bin = (find-nickel)

    let tc = (^$nickel_bin typecheck $profile | complete)
    if $tc.exit_code != 0 {
        let trace_path = ($output_dir | path join "kiln-failure-trace.json")
        write-failure-trace $trace_path "profile_typecheck_failed" ($tc.stderr | str trim) $profile "blake3:0000000000000000000000000000000000000000000000000000000000000000" $"($nickel_bin) typecheck ($profile)" $tc.exit_code []
        error make { msg: $"nickel typecheck failed for ($profile): ($tc.stderr)" }
    }

    let exported = (^$nickel_bin export --format json $profile | complete)
    if $exported.exit_code != 0 {
        let trace_path = ($output_dir | path join "kiln-failure-trace.json")
        write-failure-trace $trace_path "profile_contract_rejected" ($exported.stderr | str trim) $profile "blake3:0000000000000000000000000000000000000000000000000000000000000000" $"($nickel_bin) export --format json ($profile)" $exported.exit_code []
        error make { msg: $"nickel export failed for ($profile): ($exported.stderr)" }
    }

    let canonical_profile_path = ($output_dir | path join "profile.exported.json")
    $exported.stdout | save --force $canonical_profile_path
    let profile_blake3 = (blake3-of-file $canonical_profile_path)
    let prof = ($exported.stdout | from json)

    if ($prof.schema? | default "") != "chaoscontrol.onixos-fleet-cohort-profile.v1" {
        error make { msg: $"unexpected profile schema: ($prof.schema?)" }
    }

    let explore_from_path = (which chaoscontrol-explore | get -o 0.path | default "")
    let explorer = (resolve-candidate "CHAOSCONTROL_EXPLORE_BIN" [
        $explore_from_path,
        "result-cc/bin/chaoscontrol-explore",
        "target/release/chaoscontrol-explore",
        "target/debug/chaoscontrol-explore"
    ])
    let kernel = (resolve-candidate "CHAOSCONTROL_KERNEL" [
        "result-net-vmlinux/vmlinux",
        "result-blk-kernel/vmlinux"
    ])
    let initrd = (resolve-candidate "CHAOSCONTROL_INITRD" [
        "result-initrd-molten-cohort-node",
        "result-initrd-raft"
    ])
    let disk_img = (resolve-candidate "CHAOSCONTROL_DISK_IMAGE" [
        "result-molten-cohort-disk-image",
        "result-redb-disk"
    ])
    let kvm_available = ("/dev/kvm" | path exists)

    mut missing = []
    if not $explorer.found { $missing = ($missing | append $"chaoscontrol-explore (($prof.hypervisor.explorer_package))") }
    if not $kernel.found { $missing = ($missing | append $"vmlinux (($prof.hypervisor.kernel_package))") }
    if not $initrd.found { $missing = ($missing | append $"initrd (($prof.hypervisor.initrd_package))") }
    if not $disk_img.found { $missing = ($missing | append $"disk-image (($prof.hypervisor.disk_image_package))") }
    if not $kvm_available { $missing = ($missing | append "/dev/kvm") }

    let explore_out = ($output_dir | path join "explore-output")
    let hyp = $prof.hypervisor
    let node_count = ($prof.cohort.nodes | length)

    mut explore_args = [
        "run",
        "--kernel", (if $kernel.found { $kernel.path } else { "<vmlinux>" }),
        "--initrd", (if $initrd.found { $initrd.path } else { "<initrd>" }),
        "--disk-image", (if $disk_img.found { $disk_img.path } else { "<disk-image>" }),
        "--vms", ($node_count | into string),
        "--vcpus", ($hyp.vcpus_per_vm | into string),
        "--memory-mb", ($hyp.memory_mib_per_vm | into string),
        "--seed", ($hyp.seed | into string),
        "--rounds", ($hyp.rounds | into string),
        "--branches", ($hyp.branches | into string),
        "--ticks", ($hyp.ticks | into string),
        "--quantum", ($hyp.quantum | into string),
        "--bootstrap-budget", ($hyp.bootstrap_budget | into string),
        "--mode", $hyp.mode,
        "--output", $explore_out
    ]
    if ($hyp.scenario != null) {
        $explore_args = ($explore_args | append ["--scenario", $hyp.scenario])
    }

    let build_command = $"nix build ($hyp.explorer_package) ($hyp.kernel_package) ($hyp.initrd_package) ($hyp.disk_image_package)"
    let rendered_cmd = $"((if $explorer.found { $explorer.path } else { 'chaoscontrol-explore' })) (($explore_args | str join ' '))"

    mut status = "dry_run_validated"
    mut explore_exit = 0
    mut failure_trace_path = ""

    if $dry_run {
        $status = "dry_run_validated"
    } else if ($missing | is-not-empty) {
        $status = "artifact_build_required"
        $explore_exit = 2
        let trace_path = ($output_dir | path join "kiln-failure-trace.json")
        write-failure-trace $trace_path "artifact_build_required" $"Missing required hypervisor artifacts: (($missing | str join ', '))" $profile $profile_blake3 $rendered_cmd $explore_exit $missing
        $failure_trace_path = $trace_path
    } else {
        mkdir $explore_out
        let run_res = (^$explorer.path ...$explore_args | complete)
        $explore_exit = $run_res.exit_code
        $run_res.stdout | save --force ($output_dir | path join "explore.stdout.log")
        $run_res.stderr | save --force ($output_dir | path join "explore.stderr.log")
        if $explore_exit == 0 {
            $status = "passed"
        } else {
            $status = match $explore_exit {
                1 => "bugs_found",
                3 => "assertion_exercise_floor_failure",
                _ => "operational_failure",
            }
            let trace_path = ($output_dir | path join "kiln-failure-trace.json")
            write-failure-trace $trace_path $status $"chaoscontrol-explore exited with status ($explore_exit)" $profile $profile_blake3 $rendered_cmd $explore_exit []
            $failure_trace_path = $trace_path
        }
    }

    let report_body = {
        schema: "chaoscontrol.onixos-fleet-cohort-report.v1",
        timestamp_utc: (date now | format date "%Y-%m-%dT%H:%M:%SZ"),
        status: $status,
        profile_id: $prof.profile_id,
        profile_path: $profile,
        profile_blake3: $profile_blake3,
        cohort_nodes: ($prof.cohort.nodes | each {|n| { vm_id: $n.vm_id, name: $n.name, ipv4: $n.ipv4 } }),
        mandatory_assertions: ($prof.assertions | get assertion_id),
        artifacts: {
            explorer: $explorer,
            kernel: $kernel,
            initrd: $initrd,
            disk_image: $disk_img,
            kvm_available: $kvm_available,
            missing: $missing,
        },
        build_command: $build_command,
        explore_command: $rendered_cmd,
        explore_exit_code: $explore_exit,
        failure_trace_path: (if ($failure_trace_path | is-empty) { null } else { $failure_trace_path }),
        non_claims: $prof.non_claims,
    }

    let body_tmp = ($output_dir | path join "chaoscontrol-cohort-report.body.json")
    $report_body | to json --indent 2 | save --force $body_tmp
    let report_blake3 = (blake3-of-file $body_tmp)
    rm -f $body_tmp

    let pinned_report = ($report_body | insert report_blake3 $report_blake3)
    let report_path = ($output_dir | path join "chaoscontrol-cohort-report.json")
    $pinned_report | to json --indent 2 | save --force $report_path

    # Emit compact handoff JSON on stdout for downstream Lattice verdict node.
    {
        report_path: $report_path,
        status: $status,
        profile_blake3: $profile_blake3,
        report_blake3: $report_blake3,
        failure_trace_path: (if ($failure_trace_path | is-empty) { null } else { $failure_trace_path }),
        build_command: $build_command,
    } | to json
}
