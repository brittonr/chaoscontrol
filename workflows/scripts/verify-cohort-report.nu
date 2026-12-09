#!/usr/bin/env nu
# Fail-closed Lattice verdict node for the OnixOS 3-node ChaosControl cohort report.
# Reads the runner handoff JSON from stdin, verifies the report file and its
# BLAKE3 pins, and exits non-zero on failure or missing artifacts.

def main [] {
    let raw = ($in | default "" | str trim)
    if ($raw | is-empty) {
        print "CHAOSCONTROL_COHORT_VERDICT=FAIL reason=empty_runner_handoff"
        exit 1
    }

    let handoff = ($raw | from json)
    let report_path = ($handoff.report_path? | default "")
    if ($report_path | is-empty) or (not ($report_path | path exists)) {
        print $"CHAOSCONTROL_COHORT_VERDICT=FAIL reason=missing_report path=($report_path)"
        exit 1
    }

    let report = (open $report_path)
    if ($report.schema? | default "") != "chaoscontrol.onixos-fleet-cohort-report.v1" {
        print $"CHAOSCONTROL_COHORT_VERDICT=FAIL reason=invalid_report_schema"
        exit 1
    }

    let pin = ($report.report_blake3? | default "")
    if not ($pin | str starts-with "blake3:") {
        print $"CHAOSCONTROL_COHORT_VERDICT=FAIL reason=missing_blake3_pin"
        exit 1
    }

    let status = ($report.status? | default "unknown")
    match $status {
        "passed" => {
            print $"CHAOSCONTROL_COHORT_VERDICT=PASS report=($report_path) report_blake3=($pin)"
        },
        "dry_run_validated" => {
            print $"CHAOSCONTROL_COHORT_VERDICT=DRY_RUN_VALIDATED report=($report_path) report_blake3=($pin)"
        },
        "artifact_build_required" => {
            print $"CHAOSCONTROL_COHORT_VERDICT=ARTIFACT_BUILD_REQUIRED report=($report_path) build='($report.build_command)'"
            exit 2
        },
        _ => {
            print $"CHAOSCONTROL_COHORT_VERDICT=FAIL status=($status) report=($report_path) trace=($report.failure_trace_path?)"
            exit 1
        },
    }
}
