# Tasks: Derive-the-World Wave 10 — Deterministic Hypervisor Continuum

## 1. Direct Static-PVH Functional Sandboxes
- [x] 1.1 Define canonical `pvh-derivation-receipt-v1` schema wrapping `chaoscontrol-pvh-run` ELF digest, deterministic COM1 RX/TX stream BLAKE3 hashes, and exit status (`crates/chaoscontrol-replay-evidence-core/src/hypervisor_continuum.rs`).
- [x] 1.2 Add deterministic COM1 stdin/stdout fixture tests exercising bare-metal static ELF execution with zero host nondeterminism.

## 2. Chunked Overlay VM Trees & Early Cutoff
- [x] 2.1 Bind `chaoscontrol-snapshot-descriptor` and host-DMA dirty-bitmap chunking (`crates/chaoscontrol-snapshot-descriptor/src/cas_early_cutoff.rs`) to Mantle FastCDC/Bao CAS content addressing.
- [x] 2.2 Implement VM-level early cutoff check: skip downstream exploration when rebased overlay snapshot descriptor root digest matches a verified prior receipt (`VmOverlayEarlyCutoff::{SkipExplorationEarlyCutoff, RunExploration}`).

## 3. Full-Fleet 3-Node OnixOS + Iroh + GRUB + Kiln + Molten Cohort Rebasing
- [x] 3.1 Wire `chaoscontrol-vm-cohort-adapter` (`crates/chaoscontrol-vm-cohort-adapter/src/cohort_rebase.rs`) to key cached booted setup snapshots by `(kernel_blake3, initrd_blake3, topology_blake3)` (`CohortSnapshotKey`, `CohortRebasePlan`).
- [x] 3.2 Verify deterministic `pack-initrd --bundle-shared-libs` reproducibility and cached setup snapshot fast-path restore across cohort rebases.
- [x] 3.3 Enforce all 6 canonical SDK assertions and emit `kiln.failure-trace.v1` artifacts on regression.

## 4. Runtime Determinism Gate & WASM-vs-KVM Equivalence
- [x] 4.1 Expose runtime repeatability and probe-drift gate receipt (`RepeatabilityGateReceiptV1`) emitting `REPEATABILITY_GATE=PASS|FAIL`.
- [x] 4.2 Wire `chaoscontrol-wasm-differential` (`crates/chaoscontrol-wasm-differential/src/pack_kvm_equiv.rs`) to verify Lattice WASM Operation Packs (`b3:<64 hex>`) and `spacewasm-molten-abi-bundle` against native single-vCPU KVM execution.

## 5. Dual-Oracle Adversarial Shell-Attack Campaigns & Boundaries
- [x] 5.1 Integrate `CampaignSummaryV1` emission across mutant-`M`, `fsync`-lie, storage-crash, and helical fault schedules paired with Vein Lean 4 core invariants.
- [x] 5.2 Assert `REQUIRED_VCPUS = 1` rejection guard in all functional derivation entrypoints (no silent fallback to non-deterministic SMP).
