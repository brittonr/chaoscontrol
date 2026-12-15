# Change: Derive-the-World Wave 10 — Deterministic Hypervisor Continuum (ChaosControl)

## Why

Waves 0–9 derived versioned files, build stores, formal proofs, workflow fabrics, fleet factories, and Silicon-to-World cluster states (`mantle`, `cairn`, `vein`, `lattice`, `kiln`, `aspen`). Yet real distributed failures happen **below the application boundary**: kernel page-cache lies, `fsync` reordering, Iroh NAT/relay partitions, GRUB trial-boot rollbacks, non-deterministic clocks, and subtle divergence between WASM components and native KVM execution.

`brittonr/chaoscontrol` (`origin/main@71201ec8`) already ships the exact low-level hypervisor primitives to close the loop from bare-metal CPU registers all the way up to fleet commits:

1. **Direct Static-PVH Bare-Metal Execution (`3163dee3`, `2d98c3b1`)**: `chaoscontrol-pvh-run` and `crates/chaoscontrol-vmm` boot static ELF binaries directly via KVM PVH with deterministic COM1 serial RX/TX I/O — zero Linux kernel, zero initrd, zero glibc.
2. **DMA-Tracked Incremental Chunked Overlay VM Snapshots (`7b957a89`, `39869880`)**: `chaoscontrol-snapshot-descriptor`, `chaoscontrol-evidence/src/bin/materialize-snapshot-chunks.rs`, and `chaoscontrol-replay/src/snapshot_store.rs` turn full VM memory + disk states into content-addressed overlay trees.
3. **Deterministic 3-Node OnixOS + Virtual Iroh Relay + GRUB Trial-Boot + Kiln + Molten Fleet Cohort (`978f5226`, `103634e5`, `1f886a90`)**: `chaoscontrol-molten-cohort-guest`, `chaoscontrol-molten-guest/src/bin/onixos_cohort_guest.rs`, `chaoscontrol-fault/src/onixos_cohort.rs`, `chaoscontrol-property-suite/src/onixos_fleet_cohort.rs`, and `workflows/chaoscontrol-onixos-cohort.ncl` exercise the entire Onix stack inside deterministic KVM with 6 canonical SDK assertions and `kiln.failure-trace.v1`.
4. **Cached Booted Cohort Setup Snapshots & Deterministic Initrds (`bbe5b9bb`, `376cc62b`, `4d605431`, `527f9ded`, `455dbfcb`)**: `pack-initrd --bundle-shared-libs` and cached booted setup snapshots allow zero-boot-time cohort rebasing whenever the kernel + initrd BLAKE3 digest is unchanged.
5. **Runtime Determinism & Probe-Drift Gate (`f6db31ad`, `b15fc477`, `3ac2b5e9`)**: `crates/chaoscontrol-explore/src/{repeatability_gate,repeatability,probe_drift}.rs` and `crates/chaoscontrol-guest-determinism-probe` pair with Mantle's build-time `perturb-check` to prove bit-for-bit runtime determinism.
6. **Differential WASM vs. Native KVM Equivalence (`chaoscontrol-wasm-differential`, `chaoscontrol-wasm-exploration-core`)**: cross-checks Lattice WASM Operation Packs and `spacewasm-molten-abi-bundle` against native KVM execution on identical deterministic schedules.
7. **Dual-Oracle Proof + Adversarial Shell-Attack Campaigns (`71201ec8`, `17c35b1c`, `ee4472e`, `ec8e0b69`, `e0bdd2b8`, `71f973eb`, `6d72e92e`)**: combines Vein Lean 4 proof invariants (57/57 `compiler-lab` 3-axiom theorems) with mutant-`M`, `fsync`-lie, storage-crash, and helical adversarial campaigns (`CampaignSummaryV1`).

## What Changes

Turn ChaosControl from a standalone DST tool into the **Deterministic Hypervisor Continuum** for the Derive-the-World stack:

- **Static-PVH Functional Sandbox Runner**: Run Noble `.npkg`/ELFs and Mantle `#![no_std]` trust kernels inside `chaoscontrol-pvh-run` with content-addressed COM1 stdin/stdout transcripts and BLAKE3 output receipts.
- **Chunked Overlay VM Trees in Mantle CAS**: Export `chaoscontrol-snapshot-descriptor` overlay descriptors and dirty-page chunks directly into Mantle's FastCDC/Bao CAS so identical VM memory/disk deltas trigger VM-level early cutoff across rebases.
- **Full-Fleet Cohort Rebase Gate**: Treat 3-node OnixOS + Virtual Iroh Relay + GRUB trial-boot + Kiln + Molten cohort runs as functional derivations keyed by `(kernel_blake3, initrd_blake3, cohort_recipe_blake3, seed)`, reusing cached booted setup snapshots on cache hit and emitting `kiln.failure-trace.v1` on regression.
- **Runtime Determinism & WASM-vs-KVM Equivalence Operations**: Expose `chaoscontrol.repeatability_gate`, `chaoscontrol.explore`, and `chaoscontrol.wasm_differential` as typed Lattice operations gated by `probe_drift` and `CampaignSummaryV1`.
- **Dual-Oracle Adversarial Shell-Attack Rail**: Couple Vein Lean 4 core invariants with ChaosControl's mutant-`M`, `fsync`-lie, storage-crash, and helical campaigns so shell bugs are falsified at hypervisor speed.

## Strict Non-Claims & Honest Boundaries

- **Single-vCPU Strict Determinism (`REQUIRED_VCPUS = 1`)**: This change explicitly preserves ChaosControl's honest single-vCPU determinism boundary (`require-event-entry-exact-smp-capability`). It makes **no claim** of portable strict SMP (`vcpus > 1`) deterministic execution.

## Impact

- Affected crates: `chaoscontrol-vmm`, `chaoscontrol-snapshot-descriptor`, `chaoscontrol-replay`, `chaoscontrol-evidence`, `chaoscontrol-explore`, `chaoscontrol-guest-determinism-probe`, `chaoscontrol-wasm-differential`, `chaoscontrol-wasm-exploration-core`, `chaoscontrol-fault`, `chaoscontrol-property-suite`, `chaoscontrol-molten-guest`, `chaoscontrol-molten-cohort-guest`, `chaoscontrol-vm-cohort-adapter`.
- Upstream dependencies: `add-onixos-iroh-molten-fleet-cohort`, `add-adversarial-wasm-component-rail`, `evaluate-page-addressed-snapshots`, `repair-incremental-snapshot-lineage`.
- Downstream consumers: `OnixResearch/kiln` (`derive-world-chaoscontrol-hypervisor`, `derive-world-wave10-chaoscontrol-hypervisor.ncl`, `derive-world-master.ncl`), `OnixResearch/mantle`, `OnixResearch/lattice`, `brittonr/aspen`, `OnixResearch/vein`.
