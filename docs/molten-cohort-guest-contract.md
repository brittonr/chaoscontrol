# Molten cohort guest contract

Contract id: `chaoscontrol.molten-cohort-guest.v1`.
Cairn change: [`add-molten-bounded-cohort`](../.cairn/archive/2026-11-29-add-molten-bounded-cohort/proposal.md) (archived; accepted spec [`molten-bounded-cohort`](../.cairn/specs/molten-bounded-cohort/spec.md)).
Aspen counterpart: `docs/chaoscontrol-guest-node.md` in brittonr/aspen (guest node
schema `molten.chaoscontrol-guest.v1`).

This contract is the boundary between ChaosControl's per-guest wrapper
(`chaoscontrol-molten-cohort-guest`) and the Aspen/Molten guest node binary.
ChaosControl owns topology, addressing, storage mapping, fault application,
observation transport and retained evidence. Aspen owns the node, its
membership keys, its workload and the semantic projection it emits. Neither
side may substitute fixtures for the other side's real observations.

## Topology

- One VM per participant. Profile v1 has three guests, `--vms 3`.
- One vCPU per guest. SMP is not admitted by this profile.
- Exactly one node process per guest. The wrapper never starts a second node.
- The VMM passes `vm_id=<i>` on the kernel command line; `i` is the guest id.
- The kernel is ChaosControl's `net-vmlinux` at the pinned ChaosControl
  revision: virtio-net, virtio-blk, ext4 and the kernel IPv4/TCP/UDP stack.

## Guest image

The initrd is three concatenated newc archives, which Linux unpacks in order.
They share directories but no file.

1. The cohort input, uncompressed: `/etc/molten-guest/cohort.json`, the path
   named by `launch.node.input`. `scripts/molten-cohort-campaign` generates it
   per campaign from `fixtures/molten-cohort/cohort-input-template.json`, with
   fresh disposable experimental member keys and `protocol` copied from the
   launch file's `observation_profile`.
2. Aspen's archive (`image/molten-guest.cpio` in package
   `molten-chaoscontrol-guest`), uncompressed: the
   `/molten/bin/molten-guest-node` symlink, the runtime-only `/nix/store`
   closure and `/molten/closure.json`.
3. ChaosControl's archive, gzip (`initrd-molten-cohort-node`): `/init` (the
   static musl wrapper) and `/etc/molten-cohort/launch.json`
   (`fixtures/molten-cohort/node-launch.json`).

The uncompressed archives come first because Linux requires each
uncompressed archive to start 4-byte aligned, which a gzip member does not
guarantee. The wrapper reads only the launch file. It never parses the cohort
input or any source trust inside it; the node does.

## Launch file

Schema `chaoscontrol.molten-cohort-launch.v1`, JSON, unknown fields rejected,
at most 64 KiB:

```json
{
  "schema": "chaoscontrol.molten-cohort-launch.v1",
  "mode": "node",
  "guest_count": 3,
  "listen_port": 7400,
  "node": {
    "executable": "/molten/bin/molten-guest-node",
    "args": ["--exact", "fabric_consistency::raft::live_process::guest::chaoscontrol_guest_node",
             "--nocapture", "--test-threads=1"],
    "input": "/etc/molten-guest/cohort.json"
  },
  "data": { "device": "/dev/vda", "fstype": "ext4", "mount": "/var/lib/molten-cohort" },
  "restart_limit": 2,
  "observation_profile": { "...": "chaoscontrol.protocol-observation-profile.v1" }
}
```

- `mode` is `node` for a Molten run or `kernel-tcp-probe` for the
  ChaosControl transport/storage probe (no node is started).
- `observation_profile.participants` lists exactly one participant per guest
  id `0..guest_count`. The wrapper selects the participant whose `guest_id`
  equals `vm_id`.

## Network

The wrapper configures the kernel stack before the node starts:

- `lo` up (`127.0.0.1/8`);
- `eth0` up with `10.0.0.(i+1)/24`, the plan `chaoscontrol-guest-net` uses;
- no default route, no DNS, no relay, no discovery service.

Guest `k` is reachable at `10.0.0.(k+1):<listen_port>`; the Aspen cohort input
names the same unicast addresses. Traffic between guests crosses the
deterministic virtio-net fabric, so ChaosControl's partition, loss, delay and
reorder faults apply to it.

## Storage

The wrapper mounts `data.device` with `data.fstype` read-write at `data.mount`
and creates `<data.mount>/node`, which becomes `MOLTEN_GUEST_DATA`. Each VM
receives its own copy-on-write view of one shared base image, so guests never
share block state. Writes and flushes follow ChaosControl's deterministic block
model. A controller VM restart restores the boot snapshot and keeps the guest's
block writes; that is a model restart, not physical power loss. See the
[reviewed per-VM data device](guest-multiprocess-topology.md#reviewed-per-vm-data-device).

The node keeps all durable state (Redb databases, endpoint state) under
`$MOLTEN_GUEST_DATA/molten-guest`. The wrapper creates `MOLTEN_GUEST_DATA`;
the node requires `molten-guest` to be absent for `fresh` and present for
`recover`. Everything else is initramfs memory.

## Node invocation

```text
<node.executable> <node.args...>
```

Environment set by the wrapper:

| Variable | Value |
| --- | --- |
| `MOLTEN_GUEST_INPUT` | `node.input` |
| `MOLTEN_GUEST_ID` | `vm_id` |
| `MOLTEN_GUEST_MODE` | `recover` after a process restart, or at boot when `<MOLTEN_GUEST_DATA>/molten-guest` survived a whole-VM restart; `fresh` otherwise |
| `MOLTEN_GUEST_DATA` | `<data.mount>/node` |
| `MOLTEN_GUEST_FIRST_SEQUENCE` | the next unused source sequence (decimal, starts at 1; after a whole-VM restart, the VMM's `CMD_PROTOCOL_RESUME_SEQUENCE`) |
| `HOME`, `USER`, `LOGNAME` | `/root`, `root`, `root` |

Working directory: `MOLTEN_GUEST_DATA`. stderr goes to the guest console as a
debug aid. stdout is the record stream below.

## Phases

Wrapper phases, emitted as SDK lifecycle event `molten-cohort.phase`:

1. `boot` — pseudo-filesystems mounted, launch file admitted;
2. `network-ready` — `lo` and `eth0` configured;
3. `storage-ready` — data device mounted;
4. `node-started` — node spawned (repeated after a restart);
5. `node-ready` — the node's `ready` record matched the launch profile;
6. `node-exited` — the node exited or was killed;
7. `drained` — the wrapper emitted its final or non-final drain.

After `drained` the wrapper keeps yielding SDK progress boundaries until the
VMM run ends. It never exits PID 1.

The node advances by its own Raft state and timers. The ChaosControl schedule
applies every fault. The node never reads a host signal file and never
coordinates through a shared directory.

## Record stream

Each stdout line that starts with `molten-guest-v1 ` carries one JSON record;
other lines are forwarded to the console. A line is at most 8192 bytes.

| `record` | Fields the wrapper reads | Wrapper action |
| --- | --- | --- |
| `ready` | `profile` | require equality with `launch.observation_profile`, then phase `node-ready` |
| `observation` | `envelope` | relay through the SDK producer (below) |
| `terminal` | `exported`, `dropped` | remembered for the drain |
| others (`reopen`, `leader`, `transport-loss`, `read`, `horizon`) | — | forwarded as SDK lifecycle event `molten-cohort.node-record` |

Unknown record kinds are forwarded, never interpreted as success.

### Observation relay

`envelope` is a `chaoscontrol_smr::observation::ProtocolObservation` with an
inline projection that is a serialized `chaoscontrol_smr::ChainObservation`.
The wrapper rebuilds the envelope with its own SDK producer and requires every
field to be equal:

- `profile_ref` is `ProtocolProfile::admit()` of the launch profile;
- `participant_ref`, `producer_ref`, `guest_id` and `generation` belong to the
  participant whose `guest_id` is `vm_id`; `generation` does not change on
  `recover`;
- `source_sequence` is the producer's next sequence; it starts at
  `MOLTEN_GUEST_FIRST_SEQUENCE` and increases by one;
- `projection_ref` is `chaoscontrol_smr::observation::projection_ref(bytes)`
  (domain-separated BLAKE3, not a plain BLAKE3 of the bytes);
- `scheduler_ref` is empty: the VMM binds the scheduler position;
- `dropped` is 0;
- the serialized envelope fits the SDK hypercall page (`envelope_fits`).

A mismatch, a malformed line or an oversized envelope is counted as dropped
and is never relayed. A dropped observation makes the cohort incomplete. A
partial line left by a killed node is discarded.

## Exit codes

| Code | Meaning | Drain |
| --- | --- | --- |
| 0 | complete | final, if `terminal.dropped` is 0, `terminal.exported` equals the relayed count, and the wrapper dropped nothing |
| 2 | input or launch rejected before effects | non-final, `unreachable` assertion |
| 3 | bounded run ended incomplete | non-final |
| 4 | runtime failure | non-final |
| 101 | harness panic | non-final |
| signal | killed | restart if a process fault requested it, else non-final |

Any non-final drain makes the cohort incomplete. Silence is never a pass.

## Process faults

The wrapper polls `chaoscontrol_sdk::process::poll_fault`. The target is
`molten-node`.

- `Kill`: SIGKILL; the node stays down and the drain is non-final.
- `Restart`: SIGKILL, then respawn with `MOLTEN_GUEST_MODE=recover` and the
  next `MOLTEN_GUEST_FIRST_SEQUENCE`, up to `launch.restart_limit`.
- `Pause` is unsupported in v1. It is reported as a lifecycle event and the
  drain becomes non-final.

A whole-VM restart by the controller is a different fault. It reboots the
wrapper from the boot snapshot over the data device's durable blocks; volatile
cache pages are lost. The VMM carries the earlier protocol stream and its
highest source sequence across the restart, and the rebooted wrapper reads
`CMD_PROTOCOL_RESUME_SEQUENCE` (`chaoscontrol_sdk::protocol_observation::vmm_resume_sequence`)
so its producer continues that stream under the same generation. The wrapper
starts the node with `recover` when `molten-guest` survived on the data device
and with `fresh` when the restart lost it. A node that lost state and applies
an exported command again repeats an older command index, which the chain
oracle reports as rollback. A producer that still repeats a source sequence
assembles as conflicting.

## Evidence produced

- Per guest: VMM-collected `ProtocolObservation` records with inline
  projections and VMM-bound scheduler refs, plus one producer drain.
- Per run: the `guest-cohort-run` directory (run manifest, observations,
  drains, serial logs, artifact digests).
- Per bundle: `guest-execution-bundle export` output, class `guest-execution`,
  claim `bounded-guest-observations` only, signed with a per-campaign
  disposable experimental key.

## Non-claims

The contract and its evidence do not claim production trust, operator
identity, release signing, linearizability, exactly-once delivery, physical
power-loss durability, SMP determinism, or snapshot-backed replay. Replay is a
separate verdict (`snapshot_backed_reproduced`) under ChaosControl #14.
