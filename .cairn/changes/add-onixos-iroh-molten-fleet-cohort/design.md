## Context

`brittonr/chaoscontrol` already implements:
- A 3-VM deterministic KVM hypervisor and exploration engine (`crates/chaoscontrol-vmm`, `crates/chaoscontrol-explore`) supporting `chaoscontrol-explore run` with real flags (`--kernel`, `--initrd`, `--disk-image`, `--vms`, `--vcpus`, `--memory-mb`, `--seed`, `--rounds`, `--branches`, `--ticks`, `--quantum`, `--bootstrap-budget`, `--mode`, `--scenario`, `--extra-cmdline`, `--output`) and exit codes `0` (clean), `1` (bugs found), `2` (operational failure), `3` (assertion-exercise floor failure).
- 36 typed fault variants in `crates/chaoscontrol-fault/src/faults.rs`, including `NetworkDirectional`, `NetworkPartition`, `PacketReorder`, `DiskTornWrite`, `DiskCorruption`, `DiskFsyncLie`, `DiskWriteError`, `ProcessKill`, and `ProcessRestart`.
- SDK assertion macros in `crates/chaoscontrol-sdk/src/prelude.rs` (`cc_assert_always!`, `cc_assert_sometimes!`, `cc_assert_reachable!`, `cc_assert_always_or_unreachable!`).
- A 3-guest Molten cohort wrapper (`crates/chaoscontrol-molten-cohort-guest`, `docs/molten-cohort-guest-contract.md`) on `10.0.0.(i+1)/24` with `net-vmlinux` and copy-on-write per-VM `/dev/vda` ext4 storage.

## Goals / Non-Goals

- **Goals**:
  - Establish `chaoscontrol.onixos-fleet-cohort-profile.v1` in `contracts/onixos-fleet-cohort/profile.ncl` reusing `contracts/evidence/profile-primitives.ncl`.
  - Enforce zero-Tailscale isolation (`tailscale_allowed = false`, `iroh_only_transport = true`), 3-node quorum topology (`node-a`, `node-b`, `node-c`), strictly ordered network and deploy/disk fault windows mapped to real `FaultVariant` names, and all 6 mandatory assertions.
  - Provide a typed Lattice workflow (`workflows/chaoscontrol-onixos-cohort.ncl`) and pure Nushell runner (`workflows/scripts/run-onixos-cohort.nu`) that never fakes PASS when hypervisor artifacts are missing, pins reports with BLAKE3, and emits `kiln.failure-trace.v1` on failure.
- **Non-Goals**:
  - Modifying `crates/chaoscontrol-vmm` or `flake.nix` in this wave (tracked below as explicit follow-up Rust/Nix tasks).
  - Treating contract validation or dry-run output as hypervisor execution proof or release authority.

## Decisions

1. **Contract Reuse**: `contracts/onixos-fleet-cohort/profile.ncl` imports `../evidence/profile-primitives.ncl` so identifier, BLAKE3, integer-range, closed-enum, and uniqueness semantics remain consistent across `contracts/`.
2. **Real CLI & Fault Binding**: Every fault variant (`NetworkDirectional`, `PacketReorder`, `NetworkPartition`, `DiskTornWrite`, `DiskCorruption`, `DiskFsyncLie`, `DiskWriteError`, `ProcessKill`, `ProcessRestart`), SDK macro (`cc_assert_always`, `cc_assert_sometimes`, etc.), and `chaoscontrol-explore run` flag in the runner is verified directly against `crates/chaoscontrol-fault`, `crates/chaoscontrol-sdk`, and `crates/chaoscontrol-explore`.
3. **Fail-Closed Artifact Honesty**: `run-onixos-cohort.nu` checks `chaoscontrol-explore`, `vmlinux`, `initrd`, `disk-image`, and `/dev/kvm`. When any required artifact is absent outside `--dry-run`, it writes `status: "artifact_build_required"`, emits `kiln.failure-trace.v1`, and `verify-cohort-report.nu` exits non-zero (`2`) with the exact `nix build` remediation command.

## Upstream Gaps Discovered (Follow-Up Wave)

Inspection of the current `brittonr/chaoscontrol` codebase surfaced 5 concrete upstream gaps that must be addressed in follow-up Rust/Nix waves before full end-to-end OnixOS cohort execution can pass all 6 assertions:

1. **OnixOS systemd-host cohort initrd/rootfs (`flake.nix`, guest crate)**: `chaoscontrol-molten-cohort-guest` currently runs a single static musl PID 1 wrapper launching one Molten test binary per VM (`initrd-molten-cohort-node`). A full OnixOS systemd-host cohort initrd (or multi-service supervisor closure running `systemd`, `iroh-fleet`, `kiln-raft`, `mantle-cas`, and `aspen-molten`) and corresponding `.#initrd-onixos-fleet-cohort` / `.#onixos-fleet-cohort-disk-image` flake packages do not yet exist.
2. **Virtualized Iroh relay / DERP simulation (`crates/chaoscontrol-vmm/src/devices/net.rs`)**: The deterministic virtio-net fabric currently models direct L2 unicast between VMs (`10.0.0.(i+1)/24`) with no relay node, DNS, or NAT/DERP fault hook (`docs/molten-cohort-guest-contract.md` explicitly notes "no relay, no discovery service"). Simulating `relay-kill` with direct peer fallback requires either a 4th virtualized Iroh relay VM or an in-VMM relay/STUN fault hook.
3. **GRUB trial-boot / `boot-commit` generation rollback (`crates/chaoscontrol-vmm`)**: `chaoscontrol-vmm` boots `vmlinux` directly via the Linux boot protocol with no GRUB/UEFI bootloader stage. `ProcessKill` + `ProcessRestart` restores the boot snapshot while preserving virtio-blk writes, which does not evaluate GRUB trial generation fallback on reboot. Testing `grub-trial-rollback` requires a VMM restart hook that inspects a persisted boot-generation marker on virtio-blk (or bootloader-stage emulation) and boots the committed generation when the trial generation is uncommitted.
4. **Evidence fault-schedule schema coverage (`contracts/evidence/fault-schedule-profile.ncl`)**: The shared `chaoscontrol.fault-schedule-profile.v1` contract currently admits only 6 fault kinds (`process-kill`, `network-partition`, `network-latency`, `packet-loss`, `disk-write-error`, `clock-skew`), whereas `crates/chaoscontrol-fault/src/faults.rs` implements 36 variants including `NetworkDirectional`, `PacketReorder`, `DiskTornWrite`, `DiskCorruption`, and `DiskFsyncLie`. Extending `fault-schedule-profile.ncl` (or adding a compiler pass from `onixos-fleet-cohort-profile.v1` to `FaultSchedule` JSON) is needed for direct schedule ingestion by `chaoscontrol-explore`.
5. **Cross-service SDK assertion emitter**: Guest services (`kiln-raft`, `mantle-cas`, `aspen-molten`, `iroh-fleet`, `boot-commit`) need a shared cohort assertion emitter (via `chaoscontrol-sdk`) that emits all 6 mandatory assertion IDs into the VMM hypercall assertion table during a 3-node run.

## Risks / Trade-offs

- **No silent downgrade**: Running the Lattice workflow before the follow-up guest initrd and VMM hooks land will fail closed with `ARTIFACT_BUILD_REQUIRED` (exit `2`) unless `--dry-run` is explicitly passed. This is intentional to prevent false-green gates.
