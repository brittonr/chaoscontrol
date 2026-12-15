# ChaosControl Deterministic Hypervisor Continuum Specification

## Purpose

Defines the functional derivation contracts, snapshot early-cutoff semantics, full-fleet cohort rebasing guarantees, runtime determinism gating, WASM-vs-KVM differential equivalence, and honest single-vCPU safety boundaries for Wave 10 of Derive-the-World.

## Requirements

### Requirement: Direct Static-PVH Functional Execution
`chaoscontrol-pvh-run` MUST execute static bare-metal ELF payloads over KVM PVH with deterministic COM1 serial RX/TX I/O and produce a reproducible BLAKE3 receipt keyed by `(elf_blake3, com1_rx_blake3, seed)`.

#### Scenario: Bit-identical PVH receipt across repeated runs
- **GIVEN** a static bare-metal ELF payload and a fixed COM1 RX byte stream
- **WHEN** `chaoscontrol-pvh-run` executes the payload twice with identical seed
- **THEN** both runs produce identical COM1 TX digests, exit codes, and `pvh-derivation-receipt-v1` BLAKE3 hashes without booting Linux or mounting an initrd.

### Requirement: Chunked Overlay VM Snapshot Early Cutoff
Incremental overlay VM snapshots produced via host-DMA dirty bitmaps (`chaoscontrol-snapshot-descriptor`, `chaoscontrol-replay/src/snapshot_store.rs`, `materialize-snapshot-chunks`) MUST address every dirty memory and disk chunk by cryptographic hash and support VM-level early cutoff.

#### Scenario: No-op upstream change triggers VM early cutoff
- **GIVEN** a verified `(parent_snapshot_descriptor, recipe_a)` producing overlay root digest `D`
- **WHEN** a rebased derivation `(parent_snapshot_descriptor, recipe_b)` materializes an identical overlay root digest `D`
- **THEN** downstream exploration and property verification reuse the cached receipt for `D` without re-running the fault schedule.

### Requirement: Cached 3-Node OnixOS Fleet Cohort Rebasing
3-node OnixOS + Virtual Iroh Relay + GRUB trial-boot + Kiln + Molten cohorts (`chaoscontrol-fault/src/onixos_cohort.rs`, `chaoscontrol-property-suite/src/onixos_fleet_cohort.rs`) MUST reuse cached booted setup snapshots whenever `(kernel_blake3, initrd_blake3, topology_blake3)` is unchanged, enforce all 6 canonical SDK assertions, and emit `kiln.failure-trace.v1` on any failure.

#### Scenario: Cohort rebase reuses cached setup snapshot and catches regression
- **GIVEN** a deterministic `pack-initrd --bundle-shared-libs` archive and a cached post-boot setup snapshot for its BLAKE3 digest
- **WHEN** a workload or fault recipe is rebased on top of the unchanged OS image
- **THEN** the cohort restores directly from the cached setup snapshot, evaluates all 6 canonical SDK assertions, and emits `kiln.failure-trace.v1` if any invariant fails.

### Requirement: Runtime Repeatability Gate and Probe-Drift Detection
`chaoscontrol-explore` (`repeatability_gate.rs`, `probe_drift.rs`) and `chaoscontrol-guest-determinism-probe` MUST gate Wave 10 promotion on zero runtime drift (`REPEATABILITY_GATE=PASS`).

#### Scenario: Nondeterministic guest fails repeatability gate
- **GIVEN** a guest workload exhibiting probe drift or divergent state hashes across two identical-seed runs
- **WHEN** the repeatability gate runs
- **THEN** it emits `REPEATABILITY_GATE=FAIL` with the exact diverging probe/step evidence and blocks promotion.

### Requirement: Differential WASM vs. Native KVM Equivalence
`chaoscontrol-wasm-differential` and `chaoscontrol-wasm-exploration-core` MUST cross-check WASM component execution against native KVM execution on shared deterministic schedules.

#### Scenario: ABI or semantic mismatch between WASM and KVM is rejected
- **GIVEN** a Lattice WASM Operation Pack or `spacewasm-molten-abi-bundle` evaluated on a shared fault schedule
- **WHEN** WASM execution and native KVM execution diverge in output digest or assertion trace
- **THEN** the differential harness fails and outputs the minimal diverging step trace.

### Requirement: Adversarial Shell-Attack Campaign Summary & Strict Single-vCPU Boundary
Adversarial mutant-`M`, `fsync`-lie, storage-crash, and helical campaigns MUST emit `CampaignSummaryV1` manifests paired with Vein Lean 4 core invariants, and MUST reject `vcpus > 1` (`REQUIRED_VCPUS = 1`).

#### Scenario: Multi-vCPU deterministic derivation request is refused
- **GIVEN** a Wave 10 functional derivation configuration requesting `vcpus > 1`
- **WHEN** ChaosControl validates the configuration
- **THEN** validation fails deterministically citing the `REQUIRED_VCPUS = 1` boundary without claiming portable strict SMP determinism.
