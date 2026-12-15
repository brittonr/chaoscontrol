# Tasks: Derive-the-World Wave 10 — Deterministic Hypervisor Continuum

## 1. Direct Static-PVH Functional Sandboxes
- [ ] 1.1 Define canonical `pvh-derivation-receipt-v1` schema wrapping `chaoscontrol-pvh-run` ELF digest, deterministic COM1 RX/TX stream BLAKE3 hashes, and exit status (`crates/chaoscontrol-vmm`).
- [ ] 1.2 Add deterministic COM1 stdin/stdout fixture tests exercising bare-metal static ELF execution with zero host nondeterminism.

## 2. Chunked Overlay VM Trees & Early Cutoff
- [ ] 2.1 Bind `chaoscontrol-snapshot-descriptor` and host-DMA dirty-bitmap chunking (`chaoscontrol-evidence/src/bin/materialize-snapshot-chunks.rs`, `chaoscontrol-replay/src/snapshot_store.rs`) to Mantle FastCDC/Bao CAS content addressing.
- [ ] 2.2 Implement VM-level early cutoff check: skip downstream exploration when rebased overlay snapshot descriptor root digest matches a verified prior receipt.

## 3. Full-Fleet 3-Node OnixOS + Iroh + GRUB + Kiln + Molten Cohort Rebasing
- [ ] 3.1 Wire `chaoscontrol-molten-cohort-guest`, `chaoscontrol-fault/src/onixos_cohort.rs`, and `chaoscontrol-property-suite/src/onixos_fleet_cohort.rs` to key cached booted setup snapshots by `(kernel_blake3, initrd_blake3, topology_blake3)`.
- [ ] 3.2 Verify deterministic `pack-initrd --bundle-shared-libs` reproducibility and cached setup snapshot fast-path restore across cohort rebases.
- [ ] 3.3 Enforce all 6 canonical SDK assertions and emit `kiln.failure-trace.v1` artifacts on regression.

## 4. Runtime Determinism Gate & WASM-vs-KVM Equivalence
- [ ] 4.1 Expose `chaoscontrol-explore` (`repeatability_gate.rs`, `probe_drift.rs`) and `chaoscontrol-guest-determinism-probe` as typed Lattice gate emitting `REPEATABILITY_GATE=PASS|FAIL`.
- [ ] 4.2 Wire `chaoscontrol-wasm-differential` and `chaoscontrol-wasm-exploration-core` to verify Lattice WASM Operation Packs and `spacewasm-molten-abi-bundle` against native KVM execution.

## 5. Dual-Oracle Adversarial Shell-Attack Campaigns & Boundaries
- [ ] 5.1 Integrate `CampaignSummaryV1` emission across mutant-`M`, `fsync`-lie, storage-crash, and helical fault schedules paired with Vein Lean 4 core invariants.
- [ ] 5.2 Assert `REQUIRED_VCPUS = 1` rejection guard in all functional derivation entrypoints (no silent fallback to non-deterministic SMP).
