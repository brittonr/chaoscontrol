# OnixOS 3-Node Fleet Cohort Specification

## Purpose

Define a typed, fail-closed deterministic hypervisor fault-injection contract and Lattice gate for a 3-node OnixOS + Iroh + Kiln + Mantle + Aspen/Molten fleet cohort in `brittonr/chaoscontrol`.

## Requirements

### Requirement: Typed 3-node OnixOS fleet cohort contract

r[chaoscontrol.onixos_fleet_cohort.contract] The cohort contract `contracts/onixos-fleet-cohort/profile.ncl` MUST enforce a 3-node quorum (`node-a`, `node-b`, `node-c` with `vm_id` 0..2), deterministic hypervisor parameters, zero-Tailscale isolation (`tailscale_allowed = false`, `iroh_only_transport = true`), strictly ordered Iroh network fault profiles (`asymmetric-partition`, `relay-kill`, `packet-reorder`), strictly ordered deploy/boot-commit/CAS disk fault windows mapped to real `chaoscontrol-fault::FaultVariant`s, and all 6 mandatory safety/liveness assertions (`kiln-raft-fencing`, `aspen-molten-raft-consensus-snapshot`, `grub-trial-rollback`, `zero-downtime-drain`, `mantle-cas-blake3-corruption-rejection`, `iroh-only-liveness`).

#### Scenario: Valid 3-node cohort profile is accepted
- GIVEN `contracts/onixos-fleet-cohort/fixtures/valid/aspen-fleet-3node.ncl` defines 3 unique nodes, zero Tailscale, ordered network and disk fault windows, and all 6 mandatory assertions
- WHEN `nickel typecheck` and `nickel export` evaluate the fixture
- THEN evaluation MUST succeed and emit canonical JSON matching schema `chaoscontrol.onixos-fleet-cohort-profile.v1`.

#### Scenario: Invalid cohort profile is rejected fail-closed
- GIVEN a fixture enables Tailscale (`tailscale_allowed = true`), omits any mandatory assertion, provides fewer than 3 nodes, uses unordered `time_ns`, or targets an out-of-range VM index
- WHEN `nickel export` evaluates the fixture against `profile.ncl`
- THEN evaluation MUST fail with a contract error.

### Requirement: Positive and negative contract fixture coverage

r[chaoscontrol.onixos_fleet_cohort.fixtures] The contract directory MUST ship both a valid 3-node reference fixture and negative `.invalid.ncl` fixtures covering isolation, assertion completeness, node cardinality, fault ordering, and target bounds.

#### Scenario: Negative fixture suite rejects every violation
- GIVEN all fixtures under `contracts/onixos-fleet-cohort/fixtures/invalid/*.invalid.ncl`
- WHEN each fixture is evaluated with `nickel export`
- THEN every invalid fixture MUST exit non-zero.

### Requirement: Honest fail-closed Lattice workflow and Nushell runner

r[chaoscontrol.onixos_fleet_cohort.workflow] `workflows/chaoscontrol-onixos-cohort.ncl` and `workflows/scripts/run-onixos-cohort.nu` MUST validate the Nickel profile, invoke only real `chaoscontrol-explore run` CLI flags, emit a BLAKE3-pinned `chaoscontrol-cohort-report.json`, and MUST report `artifact_build_required` with an exact `nix build` command and `kiln.failure-trace.v1` envelope rather than faking PASS when kernel, initrd, disk image, explorer binary, or `/dev/kvm` are unavailable.

#### Scenario: Missing hypervisor artifacts fail closed without faking PASS
- GIVEN a valid cohort profile but one or more missing built artifacts (`vmlinux`, `initrd`, `disk-image`, or `chaoscontrol-explore`)
- WHEN `run-onixos-cohort.nu` runs without `--dry-run` and hands off to `verify-cohort-report.nu`
- THEN the report MUST record `status = "artifact_build_required"` with a `blake3:` report pin, write `kiln.failure-trace.v1`, and exit non-zero (`2`).

#### Scenario: Dry-run validates profile and pins report without invoking KVM
- GIVEN a valid cohort profile
- WHEN `run-onixos-cohort.nu --dry-run` runs and hands off to `verify-cohort-report.nu`
- THEN the runner MUST typecheck and export the profile, write a BLAKE3-pinned report with `status = "dry_run_validated"`, and emit `CHAOSCONTROL_COHORT_VERDICT=DRY_RUN_VALIDATED`.

### Requirement: OnixOS cohort guest image closure (follow-up wave)

r[chaoscontrol.onixos_fleet_cohort.guest_image] A follow-up Nix/Rust wave MUST package an OnixOS 3-node cohort initrd and disk image running `systemd`, `iroh-fleet`, `kiln-raft`, `mantle-cas`, and `aspen-molten` with `chaoscontrol-sdk` assertion emission for all 6 mandatory assertion IDs.

#### Scenario: Guest cohort emits all 6 mandatory assertions
- GIVEN `.#initrd-onixos-fleet-cohort` and `.#onixos-fleet-cohort-disk-image` are built
- WHEN a 3-VM cohort boots under `chaoscontrol-explore run`
- THEN all 6 mandatory assertion IDs MUST be registered and exercised in the VMM assertion summary.

### Requirement: VMM hooks for Iroh relay kill and GRUB trial rollback (follow-up wave)

r[chaoscontrol.onixos_fleet_cohort.vmm_hooks] A follow-up VMM wave MUST provide deterministic virtualized Iroh relay-kill simulation and a restart-time boot-generation hook for `grub-trial-rollback`, plus `FaultSchedule` lowering for `NetworkDirectional`, `PacketReorder`, `DiskTornWrite`, and `DiskCorruption`.

#### Scenario: Power-cut before boot-commit triggers deterministic rollback
- GIVEN a node applies an uncommitted trial generation and experiences `ProcessKill` followed by `ProcessRestart`
- WHEN the VMM boot-generation hook selects the next boot generation
- THEN the guest MUST boot the last committed generation and satisfy `grub-trial-rollback`.

### Requirement: Bounded live 3-node KVM smoke evidence (follow-up wave)

r[chaoscontrol.onixos_fleet_cohort.live_smoke] Once guest image and VMM hooks land, the workflow MUST execute a live 3-node KVM smoke campaign and retain BLAKE3-pinned bounded evidence without widening non-claims to global correctness or release authority.

#### Scenario: Live smoke produces pinned bounded report
- GIVEN all required built artifacts and `/dev/kvm` are present
- WHEN `workflows/chaoscontrol-onixos-cohort.ncl` executes
- THEN `chaoscontrol-explore run` MUST execute with real flags and produce a BLAKE3-pinned `chaoscontrol-cohort-report.json` recording the exact exit status and non-claims.
