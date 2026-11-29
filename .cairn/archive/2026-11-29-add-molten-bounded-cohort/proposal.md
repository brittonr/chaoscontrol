## Why

ChaosControl [#19](https://github.com/brittonr/chaoscontrol/issues/19) needs a three-VM Molten cohort: one vCPU per guest and one independently admitted node per guest, with VMM-collected observations an independent oracle can check. Aspen's `add-bounded-chaoscontrol-client` and `add-chaoscontrol-consensus-conformance` changes are blocked on it ([aspen#40](https://github.com/brittonr/aspen/issues/40)).

Two existing changes are related but neither covers this cohort:

- `add-molten-collaboration-guest` runs Aspen's collaboration-native driver as three processes inside **one** VM. Its open cohort task (requirement `chaoscontrol.molten_guest.cohort`) stays scoped to that driver and must not be widened by single-guest evidence.
- `model-guest-storage-flush-failures` owns the storage engine and recovery oracles. Its open candidate-campaign task records that Molten has no workload or cohort yet.

Five ChaosControl gaps block the cohort today:

1. **Inline projections.** The SDK envelope sends `projection: null` with a plain BLAKE3 ref. `validate_guest_history` rejects every such record.
2. **Intake.** `MultiNodeGuestIntake` has no production implementation, and no shell writes a retained guest-execution bundle.
3. **Per-guest role.** The only Molten wrapper starts a three-node driver in one guest over loopback. No wrapper configures kernel IPv4 on `eth0` or starts exactly one node per `vm_id`.
4. **Data device.** Block-backed guest storage is still unreviewed, so no node may keep Redb state on `/dev/vda`.
5. **Transport.** Kernel TCP between guests over the virtio-net fabric is unproven. Iroh's direct transport depends on it.

## What Changes

- **SDK and VMM (G1).**
  - The SDK producer carries projection bytes inline, using the cohort contract's domain-separated projection ref.
  - An envelope that would not fit one hypercall page is counted as dropped, never truncated.
  - Producers emit an explicit drain record. The VMM retains drains next to observations, and carries both across a whole-VM restart.
- **Intake (G2).**
  - `chaoscontrol_smr::observation::bundle` is the production `MultiNodeGuestIntake`. It checks measured artifacts against the declared list, binds a relocation-stable execution identity, runs the consumer oracle, and admits the campaign trust record.
  - `guest-cohort-run` executes a bounded fault-free cohort and retains its observations, drains, serial logs and artifact digests.
  - `guest-execution-bundle` exports and verifies signed bundles.
- **Wrapper (G3, G5, G6).**
  - `chaoscontrol-molten-cohort-guest` selects one role per `vm_id`, configures kernel IPv4 on `eth0`, mounts the reviewed per-VM data device, starts exactly one node, and relays its observations through the SDK producer.
  - Its kernel-TCP probe mode proves cross-guest kernel TCP and the data device under KVM.
- **Signing.**
  - Each campaign generates a disposable experimental ed25519 key and a signed trust record bound to its guest sources (operator decision 3, 2026-11-29).
  - Bundles are signed with that key and non-claim production trust.
- **Guest contract.** [`docs/molten-cohort-guest-contract.md`](../../../docs/molten-cohort-guest-contract.md) defines entry, environment, phases, the record stream, exit codes and process faults. Aspen's guest node implements it; ChaosControl never parses Aspen's cohort input.

## Impact

- **Files**:
  - `crates/chaoscontrol-sdk/src/protocol_observation.rs`;
  - `crates/chaoscontrol-vmm/src/{protocol_observation.rs,vm.rs,controller.rs}`;
  - `crates/chaoscontrol-smr/src/observation/{bundle.rs,bundle_tests.rs,guest.rs}`;
  - `crates/chaoscontrol-evidence/src/{guest_execution.rs,bin/guest-cohort-run.rs,bin/guest-execution-bundle.rs}`;
  - the new crate `crates/chaoscontrol-molten-cohort-guest`;
  - `nix/molten-cohort-initrd.nix`, `flake.nix`, `fixtures/molten-cohort/`;
  - the docs `molten-cohort-guest-contract.md` and `guest-multiprocess-topology.md`.
- **Testing**:
  - focused SDK, VMM, SMR, wrapper and evidence tests;
  - Clippy `-D warnings`;
  - Cairn validation;
  - the KVM Nix check `molten-cohort-kernel-tcp`.
- **Dependencies**:
  - Aspen's `molten-chaoscontrol-guest` package for node campaigns;
  - #14, #15 and #18 for replay, mutation attribution and handoff.
- **Claims**:
  - Bundles carry only `bounded-guest-observations` for their recorded inputs.
  - Production trust, release signing, operator identity, linearizability, exactly-once delivery, physical power-loss durability, SMP determinism and snapshot-backed replay are non-claims.
  - The kernel-TCP probe is ChaosControl transport and storage evidence, not Molten evidence.
