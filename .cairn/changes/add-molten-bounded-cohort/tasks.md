## Tasks

Issue: [#19](https://github.com/brittonr/chaoscontrol/issues/19). Client side: [aspen#40](https://github.com/brittonr/aspen/issues/40). Related: `add-molten-collaboration-guest` (single-guest driver; its cohort task stays scoped to that driver) and `model-guest-storage-flush-failures` (storage engine and recovery oracles; its Molten candidate campaign runs through this change).

## Contract and transport

- [x] [serial] Carry bounded inline projections with the contract projection ref, drop oversized envelopes, emit producer drains, retain drains in the VMM, and carry protocol evidence across whole-VM restarts. r[chaoscontrol.molten_cohort.inline_projection]
  - Evidence: [implementation checks](evidence/2026-11-29-implementation-checks.md). The SDK and VMM tests cover the envelope through the collector to a passing `build_bundle`, the page-bound drop, drain bounds, and restart carry.
- [x] [depends:inline-projection] Add the production `MultiNodeGuestIntake` bundle core, the `guest-cohort-run` runner and `guest-execution-bundle` export/verify. r[chaoscontrol.molten_cohort.intake]
  - Evidence: [implementation checks](evidence/2026-11-29-implementation-checks.md). Seven bundle cases cover pass, relocation, artifact drift, trust, incomplete cohorts, retained failure and tamper. A KVM run of the runner is not yet recorded here.
- [x] [parallel] Generate a disposable experimental campaign key and signed source trust per campaign; sign bundles; reject other key classes. r[chaoscontrol.molten_cohort.experimental_trust]
  - Evidence: `admit_trust` negatives cover key class, non-claim, key type, namespace and sources. The `ssh-keygen` round trip rejects tampered bytes, an unsigned file and a foreign key.

## Guest

- [x] [serial] Write the guest contract and the `chaoscontrol-molten-cohort-guest` wrapper: launch admission, one role per `vm_id`, one node, envelope relay, process faults, drain decision. r[chaoscontrol.molten_cohort.wrapper]
  - Evidence: [contract](../../../docs/molten-cohort-guest-contract.md), agreed with Aspen's `docs/chaoscontrol-guest-node.md`; the wrapper unit tests. No real node has run under the wrapper yet; that is the campaign task.
- [x] [depends:molten-cohort-wrapper] Review and implement the per-VM data device mapping and the cohort disk image. r[chaoscontrol.molten_cohort.data_device]
  - Evidence: [reviewed mapping](../../../docs/guest-multiprocess-topology.md#reviewed-per-vm-data-device), launch-admission negatives, and the `molten-cohort-disk-image` build. The in-guest write/flush/read probe is retained by the open KVM task below.
- [x] [depends:molten-cohort-wrapper] Configure kernel IPv4 on `eth0` and prove kernel TCP and the data device between three guests with the KVM check `molten-cohort-kernel-tcp`. r[chaoscontrol.molten_cohort.kernel_transport]
  - Evidence: `anix build .#checks.x86_64-linux.molten-cohort-kernel-tcp` passed on leviathan (2026-11-29, output `/nix/store/5qp41skbcfynd4fajzhyy6aznvi1j26f-molten-cohort-kernel-tcp-check`): three guests report `tcp=ok storage=ok`, the bundle verifies, and both tamper controls are rejected. Fixes it needed: RX delivery with an interrupt (`injected_packet_fills_posted_rx_buffer_and_interrupts_without_kick`), a 1 ms host watchdog with a wall-time runnable bound (`runnable_watchdog_bound_is_a_duration_not_an_interrupt_count`), and the runner's setup barrier.

## Campaigns

- [x] [depends:aspen-molten-chaoscontrol-guest] Build the node initrd from Aspen's measured `molten-chaoscontrol-guest` image and run the healthy three-guest control with a verified bundle. r[chaoscontrol.molten_cohort.campaigns]
  - Evidence: campaign `molten-cohort-healthy-6` on leviathan (2026-11-29), run directory `/home/brittonr/aspen-swarm/chaos-cohort-runs/healthy6-040342`. Aspen guest `/nix/store/jwfxk78bgfqlhyqagz4dh5ry7qxvbx35-molten-chaoscontrol-guest` (Aspen `6cb88b1e4`), seed 42, `--memory-mb 1024`, `--host-watchdog-us 1000`, TSC not hidden. Three nodes exited 0 with final lossless drains, 6 observations, bundle verdict `pass` (`execution_ref` `blake3:fe5ac8261319d28e2315a9fe8b7f4761d00a66b5a4dcd4cf2b419ccf2da045d2`), verified under a disposable campaign key. Non-claim: repeatability, because the guest reads the host-advancing TSC.
- [ ] [depends:molten-cohort-healthy-control] Add a bound fault schedule to the runner and run partition, process crash/restart, storage flush/cache/reboot, recovery-class and mutant campaigns with fault-off recovery horizons. r[chaoscontrol.molten_cohort.campaigns]
  - Open: on post-review Aspen R `6ee37bbf5` ([evidence](evidence/2026-11-29-fault-campaigns-and-replay.md#recovery-class-controls-r-and-mutants-p-and-q-120-s-run)), the controls pass. Every recovery class now has positive, negative and incomplete controls, each run with its measured recovery horizon; process and storage match all three. Two partition controls mismatch. Partition-heal is `incomplete`: an Aspen catch-up append hits `ByteLimitExceeded` (1254 > 1024). Quorum-of-one mutant P is `incomplete`, not `fail`: the same Aspen append bug ends node-c, and with one proposer a quorum-less commit cannot reach the chain oracle as a complete cohort. After every fault the cohort is leaderless for 9–42 s; the runs use the 120 s diagnostic. Waits on the Aspen fix and a rerun, and a partition `fail` control needs a workload change.
- [x] [depends:chaoscontrol-14] Reproduce a retained finding from the original build after producer exit (`snapshot_backed_reproduced`); fail a still-broken candidate and validate a repaired candidate in a newly bound run. r[chaoscontrol.molten_cohort.campaigns]
  - Evidence: [mutant M finding](evidence/2026-11-29-fault-campaigns-and-replay.md#retained-finding-replay-and-candidates-mutant-m-120-s-run) on R `6ee37bbf5`. M (R without the recovery-export skip) gives a `rollback` finding (`xm-flush-a-070555`). Two fresh replays after producer exit are `snapshot_backed_reproduced` (`replay-xm-flush-a-2`, `-3`). A first replay was `snapshot_backed_not_reproduced` because node-c, which never restarted, ran out of Aspen's election entropy budget after more churn. The executions diverged from run tick 100, before any fault: this is the TSC repeatability non-claim, not the restart path. `candidate-verdict` judges M `still-broken` and R `repaired`. The fsync-lie negative control also replays as `snapshot_backed_reproduced`.

## Validation

- [x] [serial] Run focused tests, Clippy `-D warnings`, formatting, Cairn validation and the KVM check; record the evidence. r[chaoscontrol.molten_cohort.validation]
  - Evidence: [validation](evidence/2026-11-29-fault-campaigns-and-replay.md#validation-task-10) on `4e5421ea`: workspace Clippy `-D warnings`, `cargo fmt --check`, strict Cairn validation, seven focused suites and `molten-cohort-kernel-tcp` all pass.
