## Why

OnixOS 3-node fleet deployments combine systemd host management, Iroh-only peer networking (zero Tailscale), Kiln Raft claim fencing, Mantle CAS content-addressed storage, and Aspen/Molten Raft consensus. Today `brittonr/chaoscontrol` provides a 3-guest Molten cohort wrapper (`chaoscontrol-molten-cohort-guest`) and bounded evidence contracts (`contracts/evidence/`), but it lacks a first-class typed contract, Lattice workflow gate, and Cairn specification for the full 3-node OnixOS + Iroh + Kiln + Mantle + Aspen/Molten fleet cohort.

Without an upstream contract and fail-closed runner in `brittonr/chaoscontrol`, downstream fleet workflows in `onix-core` and `aspen` risk inventing ad-hoc flags, skipping zero-Tailscale or fault-window checks, or mistaking missing build artifacts for passing hypervisor gates.

## What Changes

- Add a typed Nickel cohort profile contract (`contracts/onixos-fleet-cohort/profile.ncl`) defining the 3-node OnixOS systemd-host cohort (`node-a`, `node-b`, `node-c`), deterministic hypervisor VM resources, virtualized Iroh network fault profiles (`asymmetric-partition`, `relay-kill`, `packet-reorder`, `tailscale_allowed = false`), deploy/boot-commit/CAS disk fault windows, and all 6 mandatory SDK safety/liveness assertions.
- Add positive and negative Nickel contract fixtures (`fixtures/valid/aspen-fleet-3node.ncl` and `fixtures/invalid/*.invalid.ncl`) verifying fail-closed rejection of invalid cohorts.
- Add a typed 2-node Lattice workflow (`workflows/chaoscontrol-onixos-cohort.ncl`) and pure Nushell scripts (`workflows/scripts/run-onixos-cohort.nu`, `workflows/scripts/verify-cohort-report.nu`) bound strictly to `chaoscontrol-explore run`'s real CLI flags, reporting `artifact_build_required` honestly when kernel/initrd/disk artifacts are absent, and emitting BLAKE3-pinned `chaoscontrol-cohort-report.json` plus `kiln.failure-trace.v1` on failure.
- Document exact upstream gaps in `chaoscontrol-vmm`, `chaoscontrol-molten-cohort-guest`, and `flake.nix` as explicit follow-up implementation tasks.

## Impact

- **Surfaces**: `contracts/onixos-fleet-cohort/`, `workflows/chaoscontrol-onixos-cohort.ncl`, `workflows/scripts/{run-onixos-cohort,verify-cohort-report}.nu`, and `.cairn/changes/add-onixos-iroh-molten-fleet-cohort/`.
- **Scope**: pure Nickel and Nushell contract/workflow/runner foundation in this wave; zero `.py` or `.sh` files; no unrequested Rust VMM or `flake.nix` edits in this wave.
- **Dependencies**: `nickel`, `lattice`, `nu`, `b3sum`, `cairn`; full hypervisor execution additionally requires `/dev/kvm` and built `.#chaoscontrol-vmm`, `.#net-vmlinux`, and cohort initrd/disk artifacts.
- **Claims**: contract validation and dry-run/artifact inspection prove only schema conformance and honest preflight gating. They do not claim guest correctness, deterministic replay, or release authority.
