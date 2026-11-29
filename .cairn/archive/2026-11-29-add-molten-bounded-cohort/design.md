## Context

The protocol-observation contract (`.cairn/specs/protocol-observation-cohorts`) already defines profiles, envelopes, cohort assembly and the guest-history oracle boundary. The VMM already binds a scheduler position to each lifecycle-event envelope. `SimulationController` gives each VM its own copy-on-write `DeterministicBlock` from one shared image, and its virtio-net fabric already carries partition, loss and delay faults between VMs.

What is missing is the path from a real per-guest node to an admitted guest history. Today that path breaks at five points:

- the SDK never sends projection bytes;
- no producer drain reaches the VMM;
- no production intake or bundle exists;
- no wrapper runs one node per guest over kernel networking;
- the block device has never been reviewed as node storage.

## Decisions

### Decision: Carry projections inline, bounded by the hypercall page

**Choice:** `ProtocolObservationProducer::envelope` embeds the projection bytes and computes `projection_ref` exactly as `chaoscontrol_smr::observation::projection_ref` does. An envelope whose encoded lifecycle payload exceeds `PAYLOAD_MAX` returns `EnvelopeTooLarge`, and `observe` counts it as dropped. `drain(final)` emits `chaoscontrol.protocol-observation-drain.v1` with the `Drain` fields only. The VMM collector retains drains under their own bound.

**Rationale:** The SDK transport encodes a payload that does not fit as length zero, so an oversized observation would vanish silently. Counting it as dropped makes cohort assembly report incomplete instead. The old plain-BLAKE3 ref never matched the contract's domain-separated ref, so any inline bytes would have assembled as conflicting. A drain must be the producer's own statement; the intake must never infer one from silence.

### Decision: Carry protocol evidence across a whole-VM restart

**Choice:** `restart_vm` takes the VM's records, drains, rejection counts and highest source sequence before restoring the boot snapshot and re-admits them afterwards. The collector's highest sequence outlives records the runner already took. A rebooted wrapper reads it through `CMD_PROTOCOL_RESUME_SEQUENCE` (`vmm_resume_sequence`) and continues its producer after it under the same generation, and it starts the node with `recover` when the node's `molten-guest` state survived on the data device, `fresh` when the restart lost it. Snapshot restore for exploration branches still clears the stream and the mark.

**Rationale:** Before the resume command, a rebooted wrapper restarted its source sequence under the same generation, and profile v1 assembled every whole-VM restart as conflicting, so no storage campaign could pass or fail. The mark comes from the VMM because a guest-persisted sequence would itself be lost under a lying write cache. Keeping the earlier stream visible still turns a repeated sequence into a conflicting cohort instead of silently replacing history.

### Decision: The production intake is a pure bundle core plus a thin shell

**Choice:**

- `observation::bundle::build_bundle` takes declared artifacts with their measurements, the run's observations and drains, the protocol profile, the workload plan, the guest sources and the campaign trust record.
- The execution ref covers role, name, digest and size, never location. A relocated bundle therefore keeps its identity, while a changed, missing or undeclared artifact rejects.
- A failing safety verdict is retained in the bundle, not hidden.
- `verify_bundle` rebuilds the bundle from re-measured inputs and requires equality.
- The `guest-execution-bundle` shell measures files, copies run-relative artifacts into the bundle, and leaves absolute guest artifacts at their Nix store paths.

**Rationale:** This keeps the functional core pure, so positive and negative fixtures need no files. Retention of the large kernel, initrd and disk artifacts belongs to Nix GC roots and #14's relocation work, not to copying them into every bundle.

### Decision: A dedicated straight-line runner for fault-free cohort runs

**Choice:** `guest-cohort-run` boots N single-vCPU VMs with `random_faults: false`, runs to setup-complete, then runs bounded chunks. After each chunk it drains observations, drains and serial output. It can stop once every VM has drained. It writes `run.json`, a `RunManifest` of measured artifacts.

**Rationale:** The explorer restores snapshots between branches, and a restore clears VM-held observations. A healthy-control run and the transport probe need one unbranched execution. Fault campaigns need a bound fault schedule (`FaultSchedule` has no serialized form today). They belong to the campaign slice and must not be approximated here.

### Decision: One wrapper, one node, one role per `vm_id`

**Choice:** The `chaoscontrol-molten-cohort-guest` wrapper runs as PID 1 in every guest of a cohort:

1. It admits one launch file, identical in all guests, and selects the profile participant whose `guest_id` is `vm_id`.
2. It brings `lo` up and gives `eth0` the address `10.0.0.(vm_id+1)/24` through `SIOCSIFADDR` and `SIOCSIFNETMASK`, with no default route.
3. It mounts the data device and starts exactly one node with the contract environment.
4. It rebuilds every node envelope through its own SDK producer and relays it only when the rebuilt envelope is equal.
5. It handles `molten-node` kill and restart process faults.
6. It drains final only for a lossless, complete, undisturbed stream.

**Rationale:**

- Membership and keys come from Aspen's cohort input, never from a shared directory or host signal file.
- Faults stay ChaosControl's: the network fabric, process faults and VM restarts.
- Rebuilding each envelope keeps sequence and loss accounting with the producer while Aspen owns the projection.
- An unequal envelope is never relayed as if it were admitted.

### Decision: Review `/dev/vda` as a per-VM data device

**Choice:** The launch file names the data device, its filesystem and its mount point.

- Admission accepts only an absolute device, an absolute non-root mount point and `ext4`.
- Each VM sees its own copy-on-write view of `molten-cohort-disk-image`, an empty 256 MiB ext4 image.
- The node owns `<mount>/node`.
- The image is never shared between guests and never mounted as a shared directory.
- The flake builds the image with `moltenCohortDiskMiB`.

**Rationale:** Per-VM copy-on-write already exists in the controller. The block model already distinguishes write, flush and cache-restart outcomes. Bounding the mapping to one admitted shape is the reviewed mapping `guest-multiprocess-topology.md` required. Shared block-backed directories stay rejected.

### Decision: Prove kernel TCP and the data device with a probe mode under KVM

**Choice:** In `kernel-tcp-probe` mode each guest runs three probes:

1. It writes 4 KiB to its data device, calls `fsync`, and reads the bytes back.
2. Guest 0 accepts one non-blocking kernel TCP exchange from each peer and checks the peer's source address. Every other guest connects to `10.0.0.1`.
3. Each guest emits one committed-command `ChainObservation` and a final drain.

The KVM Nix check `molten-cohort-kernel-tcp` then:

1. runs three VMs with `guest-cohort-run`;
2. requires the three serial probe lines;
3. exports, verifies and negatively verifies a signed bundle under a fresh campaign key.

**Rationale:** This exercises everything except the node: the same wrapper, network setup, mount, SDK producer, VMM collection, drains, intake and signing. Iroh direct transport needs kernel sockets, and this check proves they cross the fabric. The probe's observations are ChaosControl's own fixture projection, so the probe makes no Molten claim.

### Decision: Disposable experimental trust per campaign

**Choice:** `guest-execution-bundle trust-init` works as follows:

1. It generates a fresh ed25519 key with `ssh-keygen` in a 0700 directory.
2. It writes `chaoscontrol.campaign-experimental-trust.v1` with:
   - key class `disposable-experimental`;
   - namespace `chaoscontrol-guest-execution-v1`;
   - the guest `sources_ref`;
   - the non-claims `production-trust`, `operator-identity`, `release-signing` and `long-term-key-custody`.
3. It signs the trust record.

Two more commands use the same key:

- `export` signs the bundle with the campaign key.
- `trust-retire` deletes the secret.

Admission rejects every other key class, a missing non-claim, a non-ed25519 key and a trust record bound to different sources.

**Rationale:** Operator decision 3 (2026-11-29) asks for exactly this. The secret never enters a bundle. A bundle can only claim that a disposable key bound these sources and bytes for one campaign.

### Decision: Fault schedules count run ticks on the measured healthy timeline

**Choice:** Every fault time is a run tick counted from the end of setup. The schedules in `fixtures/molten-cohort/faults/` sit on the healthy control's timeline, measured from `timeline.jsonl` at a 10-tick chunk: nodes are ready by run tick 10, apply the two requests between run ticks 50 and 120, and drain between run ticks 150 and 370.

- **Partition.** Isolate follower `node-c` (guest 2) at run tick 20, before any commit. The positive control heals at run tick 150; the incomplete control never heals. The client `node-a` is not the isolated side: Aspen's client proposes only while it is the observed leader, so isolating it tests that client rule, not peer repair.
- **Process.** Kill or restart `node-b`'s process (guest 1) at run tick 100, after it has durable Raft state and usually one applied command.
- **Storage.** The model's power loss is a volatile write cache, a crash that discards it, and a reboot from the boot snapshot that keeps durable blocks. Both storage schedules enable `DiskFsyncLie` on guest 1 at run tick 0 and crash (`ProcessKill`) and reboot (`ProcessRestart`) it at run tick 100. The positive control flushes (`DiskFsyncFlush`) in the same tick, before the crash; the negative control does not.
- `guest-cohort-run` gives a scheduled whole-VM restart the setup budget in exits (`bootstrap_budget`), not the controller's 10,000-exit default, which is far below one guest boot.
- Each node runs for 120 s (`run_millis` in `fixtures/molten-cohort/cohort-input-template.json`). The faulted runs on Aspen `6ee37bbf5` had no leader for about 9 to 42 s after every fault, so a 60 s run left no reliable room for a post-fault election. Every run records its measured recovery horizon, and the leaderless gap stays a recorded Aspen non-claim (`docs/chaoscontrol-guest-node.md`), not a property the longer run hides.

**Rationale:** The earlier ticks were chosen before any healthy run existed. Faults placed after the earliest healthy drain test nothing. Faults in the wrong class, such as a partition that removes the only proposer, would not separate recovery from the workload's own rules.

### Decision: The run phase starts from a restored setup checkpoint

**Choice:** With `--setup-snapshot`, `guest-cohort-run` captures one `SimulationSnapshot` after the setup barrier and before the fault schedule is installed, restores it at once, and runs the run phase from the restored state. After the run it encodes the checkpoint with the replay store's CBOR/zstd codec under named cohort ceilings (2 GiB compressed, 8 GiB decoded), writes it as `snapshots/<sha256>.snapshot.bin`, and declares it as artifact role `setup-snapshot`. `run-config.json` binds its reference.

**Rationale:**

- Three 1 GiB guests decode to about 5.2 GB, above the exploration store's 2 GiB ceiling. The exploration ceilings stay unchanged; only the cohort codec entry points raise them.
- Runs that continued from a capture without restoring it failed (`control7`, `control8`, `ctl10s`: host watchdog timeout in the first run chunk; `control9b`: no commit). Runs that restored their own capture passed (`ctl11s`, `ctl11t`). The original run and every replay therefore share one restore path.
- The watchdog timeouts at the end of setup in batches `g1`, `g2` and `w1` share one signature. In `w1`, which logged the guest state, the cause was the VMM's per-entry guest TSC write. KVM ignores a host `IA32_TSC` write within one second of the TSC it expects, so the guest TSC normally advances with the host and runs seconds ahead of the virtual counter. After a host gap of more than a second (here a VM held at the setup barrier) KVM applied the write and rewound the guest TSC by all of that drift. The guest's TSC clocksource then stood still, and the node spun in user space polling its clock until the runnable watchdog fired (`w1-n4`, `w1-n6`: a released guest spinning in `__vdso_clock_gettime` or in the QUIC driver for 5 s, its TSC at the virtual counter plus the spin's wall time). Load and concurrency only lengthen the drift and the gaps. A single-vCPU entry now writes the virtual counter only when it is ahead of the guest TSC (`single_vcpu_entry_sync_never_rewinds_the_guest_tsc`). The capture-gap timeouts above fit the same mechanism but were not re-run to confirm it.
- Encoding takes tens of seconds, so it happens after the run, outside guest execution.

### Decision: Replay restores a verified bundle's checkpoint in a fresh process

**Choice:** `scripts/molten-cohort-replay` runs four fresh processes after the producer has exited:

1. `guest-execution-bundle verify` re-measures the retained bundle.
2. `guest-cohort-run --replay-bundle` re-measures the bundle's kernel, initrd, data image, run configuration, fault schedule and setup checkpoint, rejects any difference, restores the checkpoint and runs the same bounded run phase. It takes no other run input.
3. The replay run is exported under a fresh disposable campaign key with the bundle's own profile, workload, sources and boundary.
4. `guest-execution-bundle replay-verdict` compares the two.

The replay reproduces the bundle when it re-derives every envelope field except the VMM-bound `scheduler_ref`, the same producer drains and the same outcome. A reproduced safety failure is `snapshot_backed_reproduced`; a reproduced pass is `no_bug_found`; anything else is `snapshot_backed_not_reproduced`, with the first divergence. `candidate-verdict` judges a newly bound candidate run, under the same profile, workload and fault schedule digests, as `still-broken`, `repaired` or `inconclusive`.

**Rationale:** Replay previously existed only on the explorer's snapshot path, inside the producing process. The guest reads a host-advancing TSC while it runs, so instruction-level equality is not claimed. The replay claim is semantic: the same observations, drains and verdict from the same retained checkpoint.

### Decision: The single-vCPU host watchdog repeats while armed

**Choice:** The single-vCPU watchdog timer repeats at its interval while armed and is disarmed after `KVM_RUN` returns.

**Rationale:** A one-shot signal that lands after arming but before `KVM_RUN` enters the guest is consumed in user space. A guest that then halts inside KVM, with every timer interrupt virtual, blocks forever. `control9a` stopped in `kvm_vcpu_block` for eight minutes during boot with no CPU time, and an external SIGTERM released it. Regression test: `armed_single_vcpu_watchdog_repeats_until_disarmed`.

## Guest contract

The full contract is in [`docs/molten-cohort-guest-contract.md`](../../../docs/molten-cohort-guest-contract.md) (`chaoscontrol.molten-cohort-guest.v1`). Its main terms:

- **Entry:** `/molten/bin/molten-guest-node` plus fixed libtest arguments.
- **Environment:** `MOLTEN_GUEST_INPUT`, `MOLTEN_GUEST_ID`, `MOLTEN_GUEST_MODE`, `MOLTEN_GUEST_DATA` and `MOLTEN_GUEST_FIRST_SEQUENCE`.
- **Output:** `molten-guest-v1 <json>` record lines carrying `ready`, `observation`, `terminal` and the other kinds.
- **Exit codes:** 0, 2, 3, 4 and 101.
- **Process fault target:** `molten-node`.

Aspen's counterpart is `docs/chaoscontrol-guest-node.md` in brittonr/aspen.

## Risks / Trade-offs

- **Envelope size.** Inline projections are JSON byte arrays, so roughly 800 projection bytes fit one hypercall page. A `ChainObservation` fits. Larger projections count as dropped, never truncated.
- **VM restarts.** A whole-VM restart assembles under profile v1 only because the VMM carries the highest producer sequence across the restart and the rebooted wrapper resumes after it. A producer that restarts its sequence under the same generation still assembles as conflicting.
- **Partition negative control.** Only `node-a` proposes, and the node drops duplicate requests, so a leader that commits without a majority cannot show up as `fail` in a complete cohort. The partition class therefore has positive and incomplete controls only. The quorum-of-one mutant came back `incomplete`. A partition negative control would need a second proposer, which is an Aspen workload change.
- **Timing.** The guest reads a host-advancing TSC inside `KVM_RUN`, so how far a node has got at a given run tick varies between runs. A fault tick fixes the scheduler position, not the node's protocol phase; each run's `timeline.jsonl` records which phase it hit.
- **Disk image identity.** `mkfs.ext4` embeds a UUID and timestamps, so each image build has its own digest. Runs bind the measured image, not a reproducible one.
- **Probe scope.** The probe proves kernel TCP and the data device for its own traffic. It does not prove Iroh, Molten or Raft behaviour.
