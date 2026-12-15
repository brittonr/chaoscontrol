# Design: Derive-the-World Wave 10 — Deterministic Hypervisor Continuum

## Architecture Overview

Every higher-level derivation in Waves 0–9 terminates in machine execution. Wave 10 models a ChaosControl VM run as a pure content-addressed derivation:

```text
vm_commit_blake3 = H_hypervisor(
    parent_snapshot_descriptor_blake3,
    boot_image_or_pvh_elf_blake3,
    deterministic_schedule_seed,
    fault_recipe_blake3,
    com1_input_stream_blake3
) -> (overlay_snapshot_descriptor, dirty_chunk_hashes, com1_output_stream, campaign_summary_v1, kiln_failure_trace_v1?)
```

## Seven Core Capabilities

### 1. Direct Static-PVH Functional Sandboxes (`chaoscontrol-pvh-run`)
- Grounded in commits `3163dee3` and `2d98c3b1` (`crates/chaoscontrol-vmm`).
- Boots static bare-metal ELF binaries (Noble `.npkg` kernels, Mantle `#![no_std]` trust kernels) directly via KVM PVH without Linux, initrd, or glibc.
- Deterministic COM1 serial RX/TX streams act as pure `(stdin_blob -> stdout_blob)` derivation I/O; exit state and serial digest are sealed into a BLAKE3 execution receipt.

### 2. Chunked Overlay VM Trees & Early Cutoff
- Grounded in commits `7b957a89` and `39869880`, plus `chaoscontrol-snapshot-descriptor`, `chaoscontrol-evidence/src/bin/materialize-snapshot-chunks.rs`, and `chaoscontrol-replay/src/snapshot_store.rs`.
- Host-DMA dirty page bitmaps produce incremental overlay snapshot descriptors referencing content-addressed memory and block chunks.
- Chunks are indexed in Mantle's FastCDC/Bao CAS. When an upstream recipe changes (e.g., doc/comment edit or equivalent IR) and produces an identical `overlay_snapshot_descriptor` root digest, downstream fault exploration and cohort assertions take **VM-level early cutoff**.

### 3. Deterministic 3-Node OnixOS + Virtual Iroh Relay + GRUB + Kiln + Molten Cohort Rebasing
- Grounded in commits `978f5226`, `103634e5`, `1f886a90`, `workflows/chaoscontrol-onixos-cohort.ncl`, `chaoscontrol-molten-cohort-guest`, `chaoscontrol-molten-guest/src/bin/onixos_cohort_guest.rs`, `chaoscontrol-fault/src/onixos_cohort.rs`, and `chaoscontrol-property-suite/src/onixos_fleet_cohort.rs`.
- Replays full 3-node OnixOS cohorts with virtual Iroh relay partitions, GRUB trial-boot rollback faults, Kiln claim/merge-train orchestration, and Molten storage replication.
- Enforces the 6 canonical SDK assertions and emits structured `kiln.failure-trace.v1` bundles on any property violation so Kiln's autonomous factory can replay, minimize, and block regressions.

### 4. Cached Booted Cohort Setup Snapshots & Deterministic Initrds
- Grounded in commits `bbe5b9bb`, `376cc62b`, `4d605431` (`pack-initrd --bundle-shared-libs`), `527f9ded`, and `455dbfcb`.
- Keys cached post-boot setup snapshots by `(kernel_blake3, initrd_blake3, cohort_topology_blake3)`.
- When only guest workload/policy layers change above the booted OS snapshot, cohort rebasing restores the cached setup snapshot in milliseconds instead of cold-booting 3 VMs.

### 5. Runtime Determinism & Probe-Drift Gate
- Grounded in commits `f6db31ad`, `b15fc477`, `3ac2b5e9`, `crates/chaoscontrol-explore/src/{repeatability_gate,repeatability,probe_drift}.rs`, and `crates/chaoscontrol-guest-determinism-probe`.
- Executes repeated runs under identical `(seed, snapshot_descriptor)` and asserts zero `probe_drift` and identical exit/coverage/assertion digests.
- Pairs directly with Mantle's build-time `perturb-check` (Wave 7): build-time determinism + runtime KVM determinism close the end-to-end reproducibility gap.

### 6. Differential WASM vs. Native KVM Equivalence
- Grounded in `crates/chaoscontrol-wasm-differential` and `crates/chaoscontrol-wasm-exploration-core`.
- Runs Lattice WASM Operation Packs and `spacewasm-molten-abi-bundle` workloads simultaneously under the WASM engine and native KVM deterministic schedule, asserting trace and state-hash equivalence and failing fast on ABI or semantic drift.

### 7. Dual-Oracle Proof + Adversarial Shell-Attack Loop
- Grounded in commit `71201ec8` (Vein Lean 4 verified, 57/57 `compiler-lab` 3-axiom theorems) and adversarial campaign commits `17c35b1c`, `ee4472e`, `ec8e0b69`, `e0bdd2b8`, `71f973eb` (`CampaignSummaryV1`), and `6d72e92e` (helical scenarios).
- Pure core state machines carry Vein Lean 4 proofs, while imperative storage/network shells face mutant-`M`, `fsync`-lie, storage-crash, and helical fault schedules.
- Produces canonical `CampaignSummaryV1` JSON manifests consumed by Kiln's merge train and Lattice Wave 10 gates.

## Non-Goals & Safety Boundaries

- **Single-vCPU Constraint (`REQUIRED_VCPUS = 1`)**: Strict deterministic scheduling requires `vcpus == 1`. Multi-vCPU SMP execution remains explicitly out-of-scope until hardware-enforced exact event-entry SMP capability is proven (`require-event-entry-exact-smp-capability`).
- **No Unbounded Wall-Clock Dependencies**: All guest clocks, entropy sources, and virtio-blk/net completions remain strictly virtualized under `chaoscontrol-vmm` and `chaoscontrol-fault`.
