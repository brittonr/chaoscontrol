# ChaosControl — Deterministic VMM

A deterministic Virtual Machine Monitor (VMM) for x86_64 built with KVM
and the rust-vmm crate ecosystem. Designed for simulation testing of
distributed systems where reproducibility is essential.

**Release status: not ready for public distribution or production use.**
This is a local-machine Rust simulation and replay tool, not a hostile-guest
sandbox or hosted service. The flake still has private/nonportable dependencies;
a successful build from a populated developer cache does not prove public installation.

See [release preparation and remaining prerequisites](docs/release-preparation.md),
[security and reporting boundaries](SECURITY.md), and [licensing](docs/licensing.md).
Current-source release checks must pass before any production claim; dated
receipts below retain their original verdicts and are not current release approval.

**Current strict SMP execution is blocked.** Portable KVM does not provide exact
guest-instruction boundaries across IRQ/NMI/synchronous exception entry. Both
exact-single-step and PMU exact-remainder configurations reject before KVM or guest
mutation; single-vCPU execution and the pure scheduler are unchanged. Passing
portable rejection tests or bounded low-level KVM diagnostics is not positive SMP
execution evidence and cannot make the required release matrix eligible.

The [2026-11-04 receipt](dogfood-results/kvm-release-evidence-20261104/release-receipt.json)
and [summary](dogfood-results/kvm-release-evidence-20261104/release-summary.md)
retain their original seven-row `ReleaseEligible` verdict on
`3c90ca7832a14fd2c5d79e47cb16a19e8393db6b`. They are historical observations of
the recorded worker, commands, bounds, and artifacts, not proof of exact event-entry
boundaries or current release eligibility. Private/nonportable dependencies, MCP
smoke applicability, the original planted-finding initrd, and the absent
authenticated release profile also block public distribution and production use.

<details>
<summary>Historical production-readiness evidence (2026-10-15 through 2026-10-25)</summary>

Production readiness remains blocked. Native Cairn traceability now passes
382/382 requirements with zero dangling references on
`7594be4e034ea757ad5d132596a3b5475b88008d`; the
[native closure receipt](dogfood-results/production-readiness-native-closure-20261019/receipt.ncl)
binds the current Cargo, evidence, cutover, and release-gate observations.
The MCP integration selects verified Cairn cohort
`a1e8a0d2d0af0b8b10f63e70fe4a674f5885b127` through the
[repository-owned update procedure](cairn-policy/UPSTREAM.md#verified-mcp-cohort-cutover).
Its consumer-owned completion contract retains all four full portable commands. On a
clean source revision, all four execute through the bounded producer under unchanged
bounds; the original completion and read-only MCP verdicts pass, and selected-policy
readiness passes every check it declares. The authenticated release profile is
optional and absent, so `onix_release_ready` remains false; that is not a failed
check. The seven-row KVM matrix and its Rust validator report `release-eligible` on
the exact tested revision. The
[MCP correction receipt](dogfood-results/production-readiness-mcp53-20261020/receipt.ncl)
binds the cohort, source, dependency, command, result and matrix identities.
Copying upstream self-fixtures or accepting process exit zero is not a remedy.
The historical original planted finding and the sixteen builder-owned failed-build
payloads remain unrecovered. The operator approved reselecting a current-source
finding and recording those payloads as unattainable. The
[replacement receipt](dogfood-results/production-readiness-planted-20261025/receipt.ncl)
binds that disposition: unchanged 600-second control, planted and deliberate-probe
campaigns on clean `ef778be7ecc0467f176857dac779a262b9b741d1`, measured overlays
through depth four, and eight retained depth-three safety findings that reproduced
with valid digest-verified parents. `production_ready` remains false; no historical
receipt, failed verdict or tested release revision is relabeled. Native traceability
first failed on this head because the merged
`default-fault-injection-for-system-runs` requirements were marked only in archived
tasks; their implementation and tests now carry the markers, and coverage is
393/393 with zero missing or dangling links. That repair adds seven comment
markers and no behavior, so the release gates stay bound to `ef778be` rather
than to this marker-only head. See the
[replacement evidence boundary](docs/snapshot-fidelity.md#approved-replacement-planted-finding-cohort-2026-10-25)
and the [focused attempt47 receipt](dogfood-results/production-readiness-attempt47-20261018/receipt.ncl)
for exact sources, measured limits and non-claims.

The [2026-10-20 gate receipt](dogfood-results/production-readiness-gates-20261020/receipt.ncl)
records all seven KVM release rows passing on clean
`29329c854338702457eb9967c4830b79487a8901`, with independent receipt validation.
The [focused source-policy receipt](dogfood-results/production-readiness-attempt48-20261020/receipt.ncl)
verifies the obsolete-allowlist correction on clean
`17b8abdbb294f7fdb4da7e680a05e74c8e0542a0`. Native coverage remains 382/382;
Clippy and formatting pass. The complete no-fail-fast workspace run passes
2224 tests, but the initial shutdown-flag test failure remains recorded.
On that correction revision, full Nix checks fail at the Octet nightly Cargo
integration and the matrix passes six rows; fresh replay fails with a direct-child
teardown timeout, an operational failure rather than a guest bug. The earlier
seven-row pass is not a pass on that revision. Cairn MCP smoke applicability and the
original planted-finding replay with its exact historical initrd remain blockers.
Fresh probe replay is not a substitute. Later evidence-only commits are not
release-tested revisions.

The authorized attempts49–51 isolate shutdown-state tests, retain the exact
Octet nightly compiler/Dylint cohort while selecting the repaired Cargo client,
and remove repeated replay-parent copies/encodes. The actual fresh probe now
reproduces from a persisted parent under unchanged bounds. See the
[shared-parent retention notes](docs/snapshot-fidelity.md#shared-replay-parent-retention-attempt51)
and `dogfood-results/production-readiness-attempts49-51-20261020/` for the new
command/artifact evidence. Scoped correction proof is not production readiness.

The [attempts49–51 receipt](dogfood-results/production-readiness-attempts49-51-20261020/receipt.ncl)
binds clean `ab006a79ce6de78ca40cbdde60d35efce07513a9`: 2223 workspace tests,
denied-warning Clippy, formatting, 382/382 native traceability, and all seven KVM
rows pass, including independent `release-eligible` validation. Full Nix fails
at `local-multi-hypervisor-kvm-smoke`: Raft passes, but all six Rust-workload
attempts stop with an operational bootstrap `HostWatchdogTimeout`. Native
readiness still reports `fail` at MCP smoke. The selected original planted
finding still lacks its exact historical initrd and accepted current-source
replay. The computed overall verdict remains **blocked**; all 51 authorized
corrective slots are consumed. No failed or historical source is relabeled.

</details>

<!-- product-scope-facts:start -->
> **Product scope:** 4 supported, 6 experimental, 1 deferred, 1 blocked, and 3 non-goal capabilities.
>
> The workspace has 25 crates from `Cargo.toml`. The replay manifest has 4 historical workload rows.
>
> The selected Cargo command owns the test inventory. This projection does not copy a test count. The authority is `cargo test --workspace --all-targets -- --list`.
>
> Generated facts do not prove correctness, release eligibility, hosted support, or universal determinism.
<!-- product-scope-facts:end -->

## Campaign source acquisition

Use the Nix development shell for the pinned Campaign dependency. It supplies a scoped Cargo transport repair without changing the Rust compiler. See [the source contract and checks](docs/campaign-source-acquisition.md).

## Local event queries

`query-events` (built by `chaoscontrol-explore`, with its pure query core in
`chaoscontrol-replay`) exposes bounded queries, receipt validation, and static Markdown
or DOT timelines over recordings, dlogs, event envelopes, branch markers, and
canonical fault-stage traces. Queries include canonical tick, exact elapsed-tick, ratio and difference projections, numeric field
ratios and thresholds, global or explicitly keyed running match counts, numeric totals and extrema, projection narrowing, priority-preserving tick deduplication,
intersection/difference, regex selection, temporal witness correlation and nearest earlier/later-witness value annotation with optional explicit key matching. See the [local event query guide](docs/local-event-query.md)
for inputs, limits, receipt fields, and non-claims.

The same CLI explicitly captures exact local sessions, admits checkpoint/tick/branch
moments, and runs reviewed, allowlisted observation profiles only inside restored
guests. Checkpoints bind to the controller's actually loaded guest inputs; missing
or corrupt state never triggers a default boot. Observation receipts are always
counterfactual, including read-only commands. The guide includes the immutable
`debug-observation-bundle`, command/receipt validation, limits, and compatibility
boundaries. This does not change the release status above.

## Design comparisons

[`docs/capsem-comparison.md`](docs/capsem-comparison.md) compares Capsem's
OCI-in-a-hardened-Linux-VM hypervisor with ChaosControl's device model, kernel
hardening, bundle isolation, and determinism posture, at a pinned upstream commit.
[`docs/fuzzing.md`](docs/fuzzing.md) covers the guest-boundary fuzz targets and
their bounded smoke rail. [`docs/tar-codec-evaluation.md`](docs/tar-codec-evaluation.md)
compares `tar 0.4` with `tar-codec` 0.0.16 on the OCI intake corpus, with a
no-switch recommendation and a reusable harness.
[`docs/isop-evaluation.md`](docs/isop-evaluation.md) records the controlled ISOP
fault-cover experiment, its independent checker, and the no-go decision for an
operator surface while branch-local outcomes remain unverified.
[`docs/guest-seccomp-evaluation.md`](docs/guest-seccomp-evaluation.md) records the
gated evaluation of uid-map and syscall admission for lowered OCI bundles.
[`docs/counter-time-model.md`](docs/counter-time-model.md) records the
model-level per-exit versus counter-time evaluation behind the gated TSC design.

## Features

### Deterministic Execution
- **CPUID filtering**: Comprehensive filtering removes RDRAND, RDSEED,
  RDTSCP, optionally AVX2/AVX-512, and hides hypervisor presence
- **Pinned TSC**: Fixed time stamp counter frequency (default 3.0 GHz)
  for reproducible timing across hosts
- **Virtual TSC**: Software TSC counter that advances only on VM exits,
  enabling fully deterministic time progression
- **Fixed processor identity**: Optional model/family/stepping override
  for cross-host reproducibility
- **Serialized SMP policy**: One round-robin or seeded randomized policy core,
  with distinct instruction and explicit KVM-boundary execution contracts

### Deterministic SMP Progress

`ProgressMode::ExactSingleStep` remains the default SMP request. It requires exact guest-instruction boundaries through IRQ, NMI and synchronous exception entry. The current portable KVM provider cannot establish that guarantee and rejects the request before VM creation or guest/output mutation. Accepting guest-debug controls is not capability evidence: interrupt entry can hide an entire handler before the next debug return.

`ProgressMode::PmuAccelerated` also requires the same exact primitive for its remainder, plus admitted guest-only PMU counting and overflow delivery. It remains unavailable on this provider; no timer or coarse-mode fallback is selected automatically.

The separate coarse request requires all three flags: `--smp-progress-mode kvm-debug-boundary`, `--smp-boundary-profile kvm-debug-exit-boundary-v1`, and `--smp-boundary-quantum <count>`. Budgets count validated settled Debug/PIO/MMIO/HLT boundaries, not retired instructions. Hidden handler work between boundaries is scheduler-atomic; targets inside it are not representable. The declared profile uses hidden TSC/hypervisor interfaces, per-exit virtual time with `IA32_TSC` overwritten before every guest entry, an absent in-kernel PIT with all PIT PIO and IRQ deadlines owned by the virtual-time software device, `noapictimer clocksource=jiffies notsc`, an enforced `KvmCoarseClockDenyV1` guest-clock MSR deny filter and finite thread-targeted entry recovery. Merely inhibiting the kernel PIT timer is insufficient: its counter and speaker reads still expose host time. Hiding CPUID TSC features does not trap arbitrary `RDTSC`; this is a trusted, bounded guest-cohort profile, not arbitrary-guest clock isolation. Conflicting profile inputs reject instead of being overwritten.

Snapshots/session identities bind mode, typed budget, boundary/filter/projection tables, host and pending device/delivery state. Coarse replay and executable inspection require explicit matching coarse opt-in even when a retained manifest names the mode. They do not override the retained budget/profile. The guarded `ExcludeGuardedCoarseClockSamplesV2` continuation projection permits differences only in raw `KVM_GET_CLOCK` samples and each vCPU's captured MSR data at exactly `0x10` (`IA32_TSC`), `0x40000010` (Hyper-V VP runtime), and `0x40000020` (Hyper-V reference time count). Original raw values remain retained; MSR indices, order and count and every other captured field remain exact. Equal eligible measured descriptors alone are insufficient: the actual healthy coarse runner must have installed the declared deny filter and must overwrite TSC from virtual time before every guest entry. Static artifact inspection or a portable fixture grants no execution or replay authority.

`SIGALRM`, unrelated `VcpuExit::Intr`, and unrelated `EINTR` have no scheduling authority.
A runnable single-vCPU guest is retried across consecutive host watchdog intervals, so ordinary compute without a VM exit does not fail. Only an uninterrupted run of host timer interrupts with no guest exit at all is an operational timeout (about five seconds at the default 100 ms interval).

A watchdog timeout is an operational result. It does not prove a guest crash, deadlock, or deterministic replay result.

`VmConfig::smp_schedule_journal_limit` sets the in-memory evidence bound. The value cannot exceed `DEFAULT_SCHEDULE_JOURNAL_LIMIT`.
Each accepted record contains canonical pre-state and post-state BLAKE3 identities.
Recordings preserve these traces by VM and simulation tick. Exact replay rejects missing, forged, reordered, or divergent traces.

The VM becomes permanently poisoned if guest work may have occurred without verified evidence, a coarse host interruption/timeout occurs, or post-commit exit handling fails.
A failed controller round also creates a permanent controller poison after mutation starts.
The controller then rejects execution, mutation, snapshots, restores, recording output, and success results.
Partial VM journals remain available only as diagnostics. The controller never publishes the failed round as complete.

`KVM_EXIT_HLT` leaves the userspace MP state runnable on the tested KVM host.
ChaosControl therefore keeps a replay-stable HLT latch and clears it only after an explicit deterministic wake.

Strict instruction-exact SMP acceptance remains blocked on a capable backend. Coarse results cannot satisfy it or qualify the strict SMP release row. Coarse replay claims require the actual repeated controls for the same admitted host/profile/guest/horizon; they do not establish nested NMI/fault-collision determinism, instruction-level delivery, cross-host portability or universal guest correctness. See the active [coarse execution contract](.cairn/changes/plan-kvm-debug-boundary-scheduling/specs/kvm-debug-boundary-scheduling/spec.md).

Coarse boundaries are TF single-step boundaries, so one boundary retires one instruction or one `rep` iteration. The first actual Linux coarse probe exhausted 1,000,000 exits inside `clear_bss` (`rep stosb` over 3,940,352 bytes) with no serial output, and a 5,010,000-boundary run still had not reached the guest supervisor at about 10,300 boundaries/s; the same artifacts under strict single-vCPU control completed setup in 120,000 exits. Reaching userspace therefore needs roughly 10^8 to 10^9 boundaries. Coarse campaign, persisted-reload and negative-control qualification are blocked on a coarser-than-instruction boundary source; no batching, hidden `rep` suppression or natural-exit-only scheduling is admissible. The `ryzen9950x3d-linux61850-rust-observer-paired-v2` input cohort and its 100,000-tick bootstrap remain reviewed inputs and retained failed outcomes, not qualification evidence. See [the coarse clock and qualification boundary](docs/snapshot-fidelity.md#guarded-coarse-clock-projection-and-qualification-boundary) for exact comparison scope and unchanged bounds.

### Runtime capacity

ChaosControl admits selected runtime capacity before VM activation. The plan covers schedule records, virtio scratch buffers, retained TX packet slots, and TX queue metadata.

The pure core validates the plan and its BLAKE3 identity. The VM reports bounded startup, usage, high-water, exhaustion, release, and leak observations.

This evidence does not claim deterministic latency, complete process-wide allocation removal, zero-copy I/O, or host memory guarantees. See [deterministic runtime capacity](docs/runtime-capacity.md).

Run the focused KVM evidence test with:

```bash
nix develop -c cargo test -p chaoscontrol-vmm --test deterministic_smp_kvm
```

### VM Infrastructure
- **x86_64 boot**: Full long mode setup with GDT, identity-mapped page
  tables (1 GB via 2 MB pages), and Linux boot protocol support
- **In-kernel IRQ chip**: PIC, IOAPIC, and LAPIC via KVM
- **Serial console**: COM1 with interrupt-driven I/O and output capture
- **Linux kernel support**: Loads ELF kernels via linux-loader
- **ACPI tables**: RSDP/RSDT/MADT for SMP CPU topology

### Snapshot / Restore
- **Complete state capture**: CPU registers, FPU, debug registers, LAPIC,
  XCRs, IRQ chip (PIC master/slave, IOAPIC), PIT, KVM clock, and full
  guest memory
- **Instant restore**: Resume execution from any captured checkpoint
- **Fork support**: Create divergent execution paths from a single
  snapshot point
- **Copy-on-write block device**: Snapshots share the base disk image
  via `Arc`; only dirty 4 KB pages are cloned — a 512 MB disk with 1 MB
  of writes costs ~1 MB per snapshot, not 512 MB

### Shared cohort mechanics

ChaosControl selects VM Cohort for retained initialized bases, private overlays, clone lifecycle, KVM descriptors, and cleanup.

ChaosControl keeps snapshot, fault, scheduler, assertion, coverage, exploration, replay, guest, evidence, and release meaning.

The old duplicate path is diagnostic rollback only. It is not an automatic or release fallback.

See [the VM Cohort adoption boundary](docs/vm-cohort-adoption.md) for pins, mapping, parity, verification, and non-claims.

### Deterministic Devices
- **Entropy**: Seeded ChaCha20 PRNG replacing hardware RNG, with
  snapshot/restore and reseed for exploration
- **Block**: Copy-on-write block device with optional disk image file
  backing (`--disk-image`). Supports fault injection (read errors,
  write errors, torn writes, corruption)
- **Network**: Simulated network with RX/TX queues, latency, jitter,
  bandwidth limiting, packet loss/corruption/reorder/duplication for
  fully controlled packet delivery between VMs

### Exploration & Bug Finding
- **Coverage-guided exploration**: AFL-style edge coverage bitmaps,
  fork-from-snapshot branching, frontier-based search
- **Three exploration modes**: fault-schedule mutation, input-tree
  branching at `random_choice_index()` points, or hybrid
- **Deterministic schedule diversity**: SMP branches can carry explicit seeded scheduler variants. Bug and replay evidence binds the exact policy. See [`docs/schedule-diversity.md`](docs/schedule-diversity.md).
- **SUT-declared event branching**: Guests can declare stable branch markers. The explorer prioritizes new and rare markers, binds them to replay parents, and reports unreached declarations. See [`docs/sut-declared-event-branching.md`](docs/sut-declared-event-branching.md).
- **Fault schedule minimization**: Delta debugging (ddmin) to find
  the smallest schedule that triggers a bug
- **Bug reproduction**: Replay a bug report to verify it still triggers
- **Guest multiprocess topology**: A typed manifest and PID-1 supervisor own bounded child lifetimes, shared guest directories, process faults, transport locking, and process-scoped evidence. See [`docs/guest-multiprocess-topology.md`](docs/guest-multiprocess-topology.md).
- **Bounded OCI intake**: Reviewed OCI layers, directories, and tar archives can lower into the existing guest process bundle without a container runtime. See [`docs/oci-container-intake.md`](docs/oci-container-intake.md).
- **Assertion catalog**: Compile-time registration of all assertion sites
  via `linkme`; reports show which assertions are exercised/unexercised
- **Fallback assertion transport**: Non-SDK guest processes can emit bounded,
  ordered, process-scoped assertion and lifecycle records. See
  [`docs/fallback-assertion-transport.md`](docs/fallback-assertion-transport.md).
- **Per-round history**: Coverage growth curves, plateau detection,
  bug discovery timeline
- **History phenomena checker**: A pure bounded core classifies aborted,
  intermediate, garbage, stale, lost-write, and write-cycle observations. See
  [`docs/history-phenomena.md`](docs/history-phenomena.md).
- **Findability statistics**: First-bug-per-subtree observations produce a
  bounded exponential fit and conservative Lomax survival projection. See
  [`docs/findability-statistics.md`](docs/findability-statistics.md).
- **Causality analysis**: Bounded delta debugging minimizes reproduced
  interleavings, while neutralization outcomes rank probable causes. See
  [`docs/causality-analysis.md`](docs/causality-analysis.md).

### Pure Simulation Core
- **Machine-independent decisions**: `chaoscontrol-sim-core` owns scheduling, virtual time, network transitions, fault selection, and canonical round traces.
- **Typed shell boundary**: The core emits commands and validates observations. `chaoscontrol-vmm` retains KVM, device, filesystem, and snapshot effects.
- **Bound identities**: Round traces bind the seed, deterministic configuration, and exact BLAKE3 guest artifact identities.

### Determinism Logging
- **Binary dlog format**: Per-exit event log for diagnosing non-determinism
- **Structural diff**: Compare two runs ignoring data payloads
- **Register dumps**: Periodic full-register snapshots in dlog
- **Memory hashing**: CRC32 page hashes at snapshot boundaries

## Project Structure

```
chaoscontrol/
├── flake.nix                              # Nix development environment
├── Cargo.toml                             # Workspace root
└── crates/
    ├── chaoscontrol-protocol/             # SDK ↔ VMM wire protocol (no_std)
    ├── chaoscontrol-sdk/                  # Guest-side SDK (Antithesis-style)
    ├── chaoscontrol-fault/                # Host-side fault injection engine
    ├── chaoscontrol-sim-core/             # Pure simulation decisions and traces
    ├── chaoscontrol-vmm/                  # KVM and machine-effect shell
    ├── chaoscontrol-vm-cohort-adapter/    # VM Cohort consumer and exact restore adapter
    ├── chaoscontrol-dashboard/            # Web dashboard backend and static UI
    ├── chaoscontrol-explore/              # Coverage-guided exploration engine
    ├── chaoscontrol-replay/               # Recording, replay, time-travel debugger
    ├── chaoscontrol-snapshot-descriptor/  # Pure portable snapshot identity and preflight
    ├── chaoscontrol-evidence/             # Typed evidence/readiness models and gates
    ├── chaoscontrol-trace/                # eBPF/ftrace tracing
    ├── chaoscontrol-guest/                # Minimal SDK-instrumented guest binary
    ├── chaoscontrol-raft-guest/           # 3-node Raft consensus guest (35 assertions)
    ├── chaoscontrol-guest-net/            # Network guest library (smoltcp)
    └── chaoscontrol-net-guest/            # Network demo guest binary
```

### Kernel Coverage (KCOV)

When the guest kernel is built with `CONFIG_KCOV=y`, the SDK
automatically collects kernel code coverage and merges it into the
same AFL-style bitmap used by userspace SanCov.  This gives the
explorer visibility into kernel code paths exercised by different
fault schedules — filesystem error handling, network stack branches,
scheduler decisions, etc.

```bash
# Build KCOV-enabled kernel (first time takes ~20 min)
nix build .#kcov-vmlinux -o result-kcov

# Run exploration with kernel coverage
cargo run --release --bin chaoscontrol-explore -- run \
  --kernel result-kcov/vmlinux --initrd guest/initrd-raft.gz \
  --vms 3 --rounds 200 --branches 16

# Guest SDK auto-detects KCOV — no code changes needed
```

On a standard kernel (without `CONFIG_KCOV`), the SDK gracefully
falls back to userspace-only coverage — no crash, no error.

## Building

```bash
# Enter development environment
nix develop

# Build VMM + tools
cargo build

# Run the current test inventory
cargo test

# Build guest binaries (statically linked, musl)
nix build .#guest-sdk            # → result/bin/chaoscontrol-guest
nix build .#guest-raft           # → result/bin/chaoscontrol-raft-guest
nix build .#guest-net            # → result/bin/chaoscontrol-net-guest
nix build .#guest-rust-workload  # → result/bin/chaoscontrol-rust-workload-guest

# Build initrd images (from guest binaries)
nix build .#initrd-sdk   # → result (gzipped cpio)
nix build .#initrd-raft
nix build .#initrd-net
nix build .#initrd-rust-workload

# Build custom kernels
nix build .#net-vmlinux       # virtio-net enabled
nix build .#kcov-vmlinux      # KCOV coverage
nix build .#kcov-net-vmlinux  # both
nix build .#hardened-vmlinux  # opt-in hardening profile; default unchanged
nix build .#hardened-minimal-vmlinux  # allnoconfig variant (experimental)

# Boot a kernel
cargo run --bin boot -- <kernel-path> [initrd-path]

# Snapshot demo
cargo run --release --bin snapshot_demo -- <kernel-path> <initrd-path>

# Fuzz guest-controlled protocol frames and virtio planners (bounded smoke,
# nightly toolchain, network for crate fetching; not part of flake check)
nix run .#fuzz-smoke

# Shorter local budget per target
FUZZ_SECONDS=10 nix run .#fuzz-smoke
```

See [guest-boundary fuzzing](docs/fuzzing.md) for targets, invariants, corpora,
and non-claims, and [the hardened kernel profile](docs/hardened-kernel-profile.md)
for its pinned options, exclusions, and trade-offs.

## Kernel-bundle compatibility smoke

ChaosControl has an opt-in, bounded KVM rail for one exact admitted Onix/Mantle
kernel-bundle cohort. It builds a repo-owned initrd, verifies expected versus
measured kernel/initrd BLAKE3 identities before launch, and records structured
boot, module, BPF, and cleanup observations. Transcript-only markers cannot pass
this behavior rail. Bounded Tree observes and revalidates initrd source trees,
while ChaosControl retains Newc and evidence semantics. See
[the kernel-bundle validation runbook](docs/kernel-bundle-validation.md) and
[the Bounded Tree adoption boundary](docs/bounded-tree-adoption.md) for
supported inputs, reproduction, retention, rollback, and non-claims.

## CLI Tools

### Quick Start (Nix)

```bash
# Run Raft exploration with one command (builds kernel + guest + initrd)
nix run .#explore-raft

# Run the Rust workload harness as a local instrumentation dry-run.
# This writes sdk.jsonl plus report.json with registered-vs-observed
# per-assertion coverage and does not claim replay proof.
nix run .#rust-workload-local-report -- /tmp/cc-rust-workload-local

# Run the Rust workload harness in a bounded VM campaign.
# This writes campaign output plus evidence-classification.json.
nix run .#explore-rust-workload -- /tmp/cc-rust-workload-vm

# Run with non-duplicate custom args (the wrapper already sets rounds/branches/ticks)
nix run .#explore-raft -- --output results/ --extra-cmdline 'raft_bug=fig8_commit'

# To override wrapper defaults, call the explorer directly with explicit kernel/initrd paths.
```

### Exploration

```bash
# Coverage-guided exploration
cargo run --release --bin chaoscontrol-explore -- run \
  --kernel <kernel-path> --initrd <initrd-path> \
  --vms 3 --rounds 200 --branches 16 --output results/

# With persistent disk image
cargo run --release --bin chaoscontrol-explore -- run \
  --kernel <kernel-path> --initrd <initrd-path> \
  --disk-image <path-to-ext4.img> \
  --vms 3 --rounds 200 --branches 16 --output results/

# Input-tree mode (branch at random_choice_index() points)
cargo run --release --bin chaoscontrol-explore -- run \
  --kernel <kernel-path> --initrd <initrd-path> \
  --mode input-tree --output results/

# The Campaign-backed frontier policy is the default (`--frontier-policy campaign`).
# Selections are durably journaled before any expansion effect.
# Diagnostic rollback to the legacy frontier needs the explicit value and an
# output directory; its outputs are never release eligible (see below).
cargo run --release --bin chaoscontrol-explore -- run \
  --kernel <kernel-path> --initrd <initrd-path> \
  --frontier-policy legacy-diagnostic --output diagnostic-results/

# Resume from checkpoint
cargo run --release --bin chaoscontrol-explore -- resume \
  --corpus results/ --rounds 500

# Finalize an interrupted checkpoint that already contains bugs but no bug_N.json files
cargo run --release --bin chaoscontrol-explore -- export-bugs \
  --checkpoint results/checkpoint.json --output results/

# Finalize only targeted snapshot-backed replay candidates. The checkpoint and
# every bug identity are validated before filtering or writing any bug file.
cargo run --release --bin chaoscontrol-explore -- export-bugs \
  --checkpoint results/checkpoint.json --output results/ \
  --assertion-id <current-v2-compatibility-id> --min-replay-parent-depth 1 --max-bugs 1

# Locate checkpoint-held failures as stable JSON without writing artifacts.
# Filters compose: assertion id, dedup key, and an inclusive tick range.
cargo run --release --bin chaoscontrol-explore -- list-bugs \
  --checkpoint results/checkpoint.json \
  --dedup-key <u64> --min-tick <start> --max-tick <end>
```
Each `list-bugs` record carries its checkpoint index and `bug_N.json` artifact name,
assertion id, dedup key, tick, replay parent depth and snapshot digest, identity
presence, and process instances. It is a locator, not replay evidence.

Inspect exactly one stored failure by index or dedup key; the result is a versioned
record with the exact report and its non-claims, without loading snapshots or
running a VM:

```bash
cargo run --release --bin chaoscontrol-explore -- inspect-bug \
  --checkpoint results/checkpoint.json --dedup-key <u64> --output inspection.json

# Admit a retained checkpoint before using it: structure plus every unique
# referenced snapshot artifact (digest and depth). Missing/invalid artifacts
# make the verdict invalid; nothing is repaired. Exits nonzero when invalid.
cargo run --release --bin chaoscontrol-explore -- verify-checkpoint \
  --checkpoint results/checkpoint.json --output checkpoint-admission.json

# Bind admission to an exact session digest before reading snapshots.
cargo run --release --bin chaoscontrol-explore -- verify-checkpoint \
  --checkpoint results/checkpoint.json --expected-digest b3:<digest>

# Structure-only admission when snapshot artifacts are not local. This reports
# snapshots_checked=false and is not snapshot admission or replay evidence.
cargo run --release --bin chaoscontrol-explore -- verify-checkpoint \
  --checkpoint results/checkpoint.json --structure-only

# Bind one failure to a stable read-only moment reference. A supplied --tick must
# equal the recorded failure tick; a present snapshot reference is validated.
cargo run --release --bin chaoscontrol-explore -- bind-moment \
  --checkpoint results/checkpoint.json --dedup-key <u64> --tick <recorded-tick>

# Decode and summarize a failure's replay-parent snapshot. This proves identity
# and shape, not VM execution or replay admissibility.
cargo run --release --bin chaoscontrol-explore -- inspect-snapshot \
  --checkpoint results/checkpoint.json --index 0 --output snapshot-summary.json

# List unique snapshot references and the bugs that share them without reading
# artifacts; conflicting path/digest metadata is rejected.
cargo run --release --bin chaoscontrol-explore -- list-snapshots \
  --checkpoint results/checkpoint.json --output snapshot-references.json

# Plan a parent restore: check declared kernel/initrd/disk and the snapshot path
# without executing a VM, and emit a deterministic disposable-branch identity.
# Add --verify-snapshot to validate the artifact digest and depth (decodes).
cargo run --release --bin chaoscontrol-explore -- restore-plan \
  --checkpoint results/checkpoint.json --index 0 --verify-snapshot \
  --output restore-plan.json

# Restore the parent into fresh VMs and report read-only live state (statuses,
# registers, bounded memory probe). Add --rounds N to seek forward by bounded
# scheduling rounds, or --until-tick T to seek to a target tick (capped at 1000
# rounds; reports reached). Memory inspection defaults to 16 bytes at 0x1000;
# --memory-address/--memory-length select a bounded window (1..=4096 bytes).
# Each seek round lists its tick, running count, and fired-fault descriptions.
# --set-register NAME=VALUE applies one typed nudge to the selected VM and marks
# the record counterfactual; --expect-register NAME=VALUE checks the post-seek value
# and exits non-zero on mismatch. --vm-index/--vcpu select the target, and every VM
# record lists per-vCPU registers. --repeat 2-3 reruns the same probe and reports
# round/VM/tick trace drift. --candidate-revision plus --receipt writes a digest-bound
# candidate-validation receipt. Guest serial shares stdout; use --output for JSON.
cargo run --release --bin chaoscontrol-explore -- restore-probe \
  --checkpoint results/checkpoint.json --index 0 --until-tick 1181 \
  --memory-address 0x1000 --memory-length 32 --set-register rax=0x2a \
  --output restore-probe.json
```

Machine-readable investigation helpers:

```bash
# Address one failure exactly: index, dedup key, or admitted assertion fingerprint.
# The same --assertion-fingerprint selector is accepted by inspect-bug, bind-moment,
# and restore-probe; ambiguous or missing matches fail distinctly.
cargo run --release --bin chaoscontrol-explore -- inspect-bug \
  --checkpoint results/checkpoint.json \
  --assertion-fingerprint 0a70d7c53160be2a08cf7fe5b5ec6bd4901e27b5429aabb65f433eee81aad540

# Filter failures without writing artifacts. Identity listings include the exact
# admitted fingerprint; --process-instance and --require-assertion-identity compose
# with assertion id, dedup key, and tick bounds.
cargo run --release --bin chaoscontrol-explore -- list-bugs \
  --checkpoint results/checkpoint.json --require-assertion-identity --min-tick 100

# Identify candidate artifacts before any claim.
cargo run --release --bin chaoscontrol-explore -- candidate-identity \
  --kernel candidate/vmlinux --initrd candidate/initrd --output candidate-identity.json

# Run a fresh bounded campaign for candidate artifacts and write a failure-bound
# receipt. Exit 1 from the exploration means bugs were found, not that validation
# failed; completion additionally requires a fresh checkpoint.
cargo run --release --bin chaoscontrol-explore -- validate-candidate \
  --checkpoint results/checkpoint.json --index 0 \
  --kernel candidate/vmlinux --initrd candidate/initrd \
  --seed 5 --rounds 1 --ticks 100 --vcpus 2 \
  --run-output candidate-run --receipt candidate-receipt.json
```

`restore-probe --serial-bytes N` adds a bounded (0-4096) per-VM serial tail;
`--repeat` compares the full per-vCPU observations plus round, tick, and serial state.

# One read-only investigation step in a fresh process. Requests are versioned;
# locate/seek/inspect never execute a VM or write artifacts. Request rejections
# exit 2; operational failures exit 3 and emit a bounded JSON failure document.
printf '%s' '{
  "schema": "chaoscontrol.investigation.request.v1",
  "checkpoint": "results/checkpoint.json",
  "operation": {"kind": "locate", "filter": {"min_tick": 100}}
}' | cargo run --release --bin chaoscontrol-investigate -- --request -

Exploration commands use stable exit statuses: `0` clean, `1` bugs found,
`2` operational failure, `3` assertion-exercise floor failure. `reproduce` keeps its
separate verdict contract.

Output directory contains:
- `checkpoint.json` — resumable exploration state with required retained VM/scheduling/mutation inputs, topology, frontier policy and random-fault setting; absent execution inputs are rejected rather than defaulted. Checkpoint saves persist replay parent snapshot refs for bugs when a parent snapshot is available
- `report.txt` — human-readable report with per-round history
- `assertions.json` — a closed v2 summary with exact descriptors, fingerprints, catalog tokens, verdicts, and counters
- `bug_N.json` — catalog-bound bug reports for minimize/reproduce; ID-only historical bugs are diagnostic-only
- `snapshots/<sha256>.snapshot.bin` — bounded, hash-addressed, zstd-compressed CBOR v2 `SimulationSnapshot` artifacts; live replay rejects legacy codecs
- `run-config.json` and `receipt.json` — contract-backed review inputs generated with `materialize-dogfood-receipt`
- `replay-verdict.json` — optional Rust-owned machine-readable reproduce/smoke verdict emitted by `reproduce --verdict-output`
- `frontier-policy.json` — `legacy-diagnostic` only: `chaoscontrol.frontier-policy-receipt.v1` receipt with `release_eligible: false`, written before bootstrap
- `frontier-trace.jsonl` — product frontier decision trace written by both policies (header with the stale-round limit, root proposals and retained set, one record per round with recorded draws, selection, the selection's planning work, branch facts with score bits, admitted/pruned entries and the retained set, stop); input for parity replay, not VM evidence
- `campaign-journal/` — `campaign` policy only: exclusive `LOCK` plus `epoch-NNNN/seg-NNNNNNNN.cbor` segments. Each round commits its selection segment before mutation, restore, dispatch, or KVM work, and its settlement segment before `checkpoint.json`; resume closes the previous epoch and starts a new one. Structural only: never product evidence. The current genesis schema is `chaoscontrol.campaign-genesis.v4`, binding the typed execution contract. Journals naming `.v1`, `.v2` or `.v3` cannot resume: recovery refuses at genesis with `EarlierStateFraming` before replaying any moment or control record. Rerun such a configuration into a fresh output directory

The Campaign policy is the default for the CLI, `ExplorerConfig`, and run and campaign profiles. Resumable checkpoints and campaign progress configuration retain frontier policy and random-fault selection explicitly; historical inputs lacking the execution contract are not promoted to executable inputs. Per-seed diagnostic summaries do not supply those execution choices. Campaign rejects configurations it cannot represent before KVM work: `--max-frontier 0`, a non-finite or negative `--rare-edge-weight`, and a bootstrap without a restorable snapshot. With `--rounds 0` it plans no selection. Reports name the frontier policy and state that no stop claims exhaustive search.

#### Legacy-diagnostic rollback

The legacy in-process frontier remains only as explicit diagnostic rollback, for example to compare a suspected Campaign regression against the old selection loop. It is never selected implicitly:

- Select it with `--frontier-policy legacy-diagnostic` (or `frontier_policy = "legacy-diagnostic"` in a run profile). The retired spellings `legacy` and `campaign-candidate` are rejected with an error that names `legacy-diagnostic` or `campaign`.
- A diagnostic run requires `--output`. Before bootstrap it prints a diagnostic banner and writes `frontier-policy.json` with `release_eligible: false`. Its `checkpoint.json` records `frontier_policy: "legacy-diagnostic"` and `release_eligible: false`, and `report.txt` carries `Release eligible:       no (legacy-diagnostic frontier policy; diagnostic rollback output)`.
- `resume` and `campaign-resume` refuse a legacy-diagnostic checkpoint or progress file unless `--frontier-policy` is given. Resuming it with `--frontier-policy campaign` keeps `release_eligible: false`, because the checkpoint carries diagnostic rounds and findings. The receipt stays in the output directory.
- `materialize-dogfood-receipt`, `check-accepted-dogfood-config`, and the KVM release matrix (`check-kvm-release-matrix`, `run-kvm-release-matrix`) refuse any output that carries one of these marks. A matrix row that selects `legacy-diagnostic` is also refused. Each refusal starts with `legacy-diagnostic-frontier-policy:`.

Rollback procedure:

1. Rerun the failing configuration into a fresh output directory with `--frontier-policy legacy-diagnostic`.
2. Compare the two runs with `check-frontier-parity`, and keep the diagnostic outputs local.
3. Fix the Campaign path, then produce release and dogfood evidence from a fresh default (`campaign`) run. Diagnostic outputs never become evidence.

Frontier policy parity for two runs of the same seed and configuration:

```bash
cargo run --bin check-frontier-parity -- \
  --legacy legacy-run/frontier-trace.jsonl \
  --campaign campaign-run/frontier-trace.jsonl \
  --receipt frontier-parity.json
```

Each run's recorded observations and selection draws are replayed through the other policy, and every structural decision (draws, selected entry, explore flag, parent moment, admitted and pruned entries, retained set with selection counts and scores, selection budget use, stop class) is compared after every round. The receipt (`chaoscontrol.frontier-parity-receipt.v1`) binds both trace digests and reports decision-field equality and semantic planning work (`candidates_examined`, `eligible_candidates`) as separate facts; time and memory are not measured. Exit status: 0 when every decision agrees, 1 on decision drift (receipt still written), 2 for input errors; an existing receipt is never replaced. Live coverage drift between the two runs is a recorded non-claim, and the receipt is structural only, never VM evidence.

### Assertion identity and migration

Automatic assertion macros use the namespace `build:<package>:<version>`.
Their logical keys include the exact source file, line, and column. A package
version change or source move creates a new automatic identity.

Use the `*_stable` assertion macros when an assertion needs an explicit
namespace and logical key. The namespace and key remain the logical identity.
Changes to the kind, message, source site, guest, or category change the full
fingerprint. Two different descriptors for one logical identity are a fatal
catalog conflict.

The old public `u32` assertion APIs and compatibility wire aliases are removed.
Use automatic macros or explicit stable namespace/key macros. Old compiled
clients and unbound assertion events are unsupported and fail closed. Removed
commands `0x05` and `0x07` return the unknown-command error.

Bounded readers can still identify `legacy_u32` in historical serialized input.
They quarantine or reject that input. A legacy identity cannot enter strict
catalogs, counters, readiness, replay, merges, or accepted v2 summaries.

The unbound guidance API and command `0x07` are also removed. Future guidance
must bind to an exact catalog token and descriptor fingerprint.

The live oracle has no integer recording path. It updates counters only for
catalog-bound fingerprints. Integer aliases can select one record only after
the complete structured report and its collision-safe claim validate.

Runtime restore accepts only pristine pre-catalog state or validated structured
state. Diagnostic legacy and fatal snapshots remain readable but not restorable.

ChaosControl uses BLAKE3 fingerprints to bind canonical descriptor bytes. This
binding detects known mismatches and collisions. It does not prove that a hash
collision is impossible.

### Contract-backed evidence

Nickel contracts live under `contracts/evidence/` and `contracts/kvm-release/`. Nickel owns human-authored VM run, simulator, campaign, fault-schedule, SMR workload, eBPF capture, and KVM release profiles. Rust revalidates external projections and owns runtime records, outcomes, reports, receipts, execution, and replay.

Use `check-profile-projections --root .` to check projection freshness. Use `--write` only during the explicit preparation workflow. The receipt binds source, imports, contract, evaluator, profile, and projection identities with BLAKE3. Nickel is not invoked in simulator, campaign, or replay hot paths. See [`docs/nickel-toolchain.md`](docs/nickel-toolchain.md) for the exact evaluator cohort and `docs/simulator-campaign-profile-boundary.md` for the field inventory and non-claims.

Raw `run.log` and `reproduce.log` files are debug-only. They are excluded from the acceptance record. Replay parent snapshot references are Rust-derived refs with a store, digest, codec, schema version, and confined path. The optional redb store or index is host-side only. It is not a public evidence format.

Acceptance statuses are:
- `accepted` — the receipt and replay evidence are complete and the reported bug reproduces.
- `snapshot-backed-proof` — a retained bug has `replay_parent_depth > 0`, a valid `replay_parent_snapshot_ref`, and reproduce/minimize evidence loaded the persisted parent snapshot.
- `schedule-only-gap` — exported bugs have `replay_parent_depth = 0`; useful as replay-gap evidence but not proof of snapshot-backed replay.
- `no-bug-coverage-gap` — the workload ran without bugs; useful only when paired with bounded run configuration and assertion coverage.
- `missing-artifact-skip` — reproduce/minimize was skipped or failed early because a required snapshot artifact was absent or invalid.
- `partial` — the run is useful but does not satisfy every acceptance condition.
- `known-gap` — the run exposed a documented product/evidence gap; the Raft dogfood receipt uses this for the non-replaying `bug_0.json`.
- `invalid` — the receipt or artifacts fail contract validation.
- `raw-log-only` — only debug logs exist; this is not acceptance evidence.

The repeatable KVM smoke gate for this rail is:

```bash
nix build .#checks.x86_64-linux.snapshot-replay-smoke --no-link -L
```

It runs one bounded Raft `snapshot_replay_probe` branch. It validates all checkpoint bugs before filtered export. A Rust validator checks exact bug identity, schema-v2 verdict semantics, current snapshot format, artifact hashes, and replay linkage. Raw logs remain temporary.

### Required KVM release matrix

Portable CI does not establish KVM behavior. The separate KVM release lane runs the typed matrix in `contracts/kvm-release/matrix.ncl` on an admitted worker.

```bash
revision="$(git rev-parse HEAD)"
nix run .#kvm-release-matrix -- \
  --root . \
  --matrix contracts/kvm-release/matrix.json \
  --out target/kvm-release \
  --expected-revision "$revision"
```

Every required row must pass. Missing, stale, dirty, skipped, unsupported, timed-out, failed, or tampered evidence blocks the verdict. The validated seven-row run is summarized in `dogfood-results/kvm-release-evidence-20260809/validation-receipt.json`. See [the KVM release evidence guide](docs/kvm-release-evidence.md).

### State-machine property lanes

Portable CI runs bounded generated command sequences against independent scheduler, snapshot, fault, assertion, virtio, and evidence models. A scheduled deep lane uses larger finite limits. Both lanes retain typed receipts and stable minimized regression fixtures.

```bash
nix build .#checks.x86_64-linux.property-coverage -L
```

These lanes report only bounded model agreement. They do not prove complete correctness or KVM behavior. See [the state-machine property guide](docs/state-machine-property-coverage.md).

For a single operator-facing readiness button, run:

<!-- replay-readiness-status:start -->
> **Replay readiness checks:** `replay-readiness status=passed exit=0 static_gates=12/12 failed_gates=none dogfood=skipped failed_phase=none scope=bounded`
>
> This status reports bounded static gate execution. Historical workload rows remain blocked until fresh admitted v2 KVM evidence exists. A passed status does not promote a workload. It is not a claim of universal determinism.
<!-- replay-readiness-status:end -->

```bash
nix run .#replay-readiness
```

This checks the contract registry, evidence contracts, historical proof manifest, current promotion classifications, consistency fixtures, generated reports, artifact limits, and dogfood wrapper configuration. CI and dashboards can request a machine-readable operator receipt:

The consistency-checker fixture gate validates typed operation histories and bounded semantic reports under `dogfood-results/consistency-checker-fixtures/`; these reports are semantic workload evidence only and explicitly do not imply deterministic replay proof, assertion-readiness coverage, or hosted-product parity.

```bash
nix run .#replay-readiness -- --receipt "$PWD/target/replay-readiness-receipt.json"
```

The receipt records final status, static gate outcomes, optional selected dogfood workload, dogfood output path plus compact post-run summary when available, the selected workload expectation and expectation match status, failure phase when applicable, and the scoped anti-claim that this is bounded committed replay/evidence readiness rather than universal determinism or hosted-product parity. To emit a one-line CI/dashboard summary from a saved receipt, run:

```bash
nix run .#replay-readiness-summary -- "$PWD/target/replay-readiness-receipt.json"
```

It prints a stable line such as `replay-readiness status=passed exit=0 static_gates=12/12 failed_gates=none dogfood=skipped failed_phase=none scope=bounded` and fails closed on malformed receipts. The README status block above is generated from the same receipt summary and can be refreshed with:

```bash
nix run .#replay-readiness-readme-status -- "$PWD/target/replay-readiness-receipt.json" --readme README.md
```

When a dogfood run emitted wrapper summaries, the `dogfood=` token expands with accepted/seed/fail-after/replay-class/depth fields so operators can triage the KVM proof without opening raw attempt dirs. To render the same receipt as a static operator dashboard, run:

```bash
nix run .#replay-readiness-dashboard -- "$PWD/target/replay-readiness-receipt.json" \
  --output "$PWD/target/replay-readiness-dashboard.html"
```

The dashboard is a self-contained HTML artifact that shows final status, static gates, selected dogfood expectation/replay-class details, raw receipt JSON, and the bounded-readiness scope string. To render the same receipt into a local operator triage runbook that opens committed bug/replay artifacts, gives reproduce/minimize commands, and records decisions without raw-log scraping, run:

```bash
nix run .#replay-readiness-triage -- "$PWD/target/replay-readiness-receipt.json" \
  --root "$PWD" \
  --output "$PWD/target/operator-triage-runbook.md"
```

The committed baseline runbook lives at `docs/operator-triage-runbook.md` and can be checked with `cargo run -p chaoscontrol-evidence --bin replay-readiness-triage -- --root . --sample-receipt --check docs/operator-triage-runbook.md`. For multi-run artifact review, render a static fleet triage index from one or more saved replay-readiness receipts without promoting it to hosted UI or shared decision-store status:

```bash
nix run .#replay-readiness-fleet-index -- --output "$PWD/target/fleet-triage-index.html" \
  "$PWD/target/replay-readiness-receipt.json"
```


To persist a bounded local operator decision next to that artifact, write and validate a decision receipt. This is a review artifact format, not a hosted/shared decision store:

```bash
nix run .#replay-readiness-decision-receipt -- --sample \
  --output "$PWD/target/replay-readiness-decision-receipt.json"
nix run .#replay-readiness-decision-receipt -- --check \
  "$PWD/target/replay-readiness-decision-receipt.json"
```

The CI/check surface packages the receipt, summary, dashboard, triage runbook, fleet index, and local decision receipt artifacts with:

```bash
nix build .#checks.x86_64-linux.replay-readiness --no-link -L
```

For real local KVM multi-hypervisor evidence, run the packaged smoke rail:

```bash
nix run .#local-multi-hypervisor-kvm-smoke
```

That rail drives at least two replay-readiness dogfood workloads through the bounded local multi-hypervisor campaign runner, persists queue state and per-run receipts, and validates the campaign receipt. It covers local multi-hypervisor KVM proof only; it is not a hosted service, shared remote queue, cross-machine scheduler, or Antithesis parity claim.

The smoke exits zero only when the bounded scheduler succeeds and every validated workload report passes. A `failed` or `partial` campaign, failed workload report, or invalid receipt is not success merely because the scheduler emitted files and exited zero. Proof children share the existing 900-second enclosing campaign budget; the selected proof's guest and per-phase bounds remain unchanged. `metadata.json` retains the scheduler's raw exit and typed command observation separately from the smoke verdict.

Replay-readiness scheduler plans now use typed executable, argument, environment, input, limit, and teardown facts. Rust passes the executable and arguments directly to the pinned `bounded-exec` mechanism. Legacy command text remains diagnostic-only and cannot execute. See [`docs/typed-operator-commands.md`](docs/typed-operator-commands.md).

Compiled Rust tools also own dogfood, receipt, summary, audit, scaffold, and local KVM product automation. See [`docs/rust-product-automation.md`](docs/rust-product-automation.md).

GitHub Actions builds that check, prints the saved summary line, and uploads `replay-readiness-receipt.json`, `replay-readiness-summary.txt`, `replay-readiness-dashboard.html`, `operator-triage-runbook.md`, `fleet-triage-index.html`, `decision-receipt.json`, and `decision-receipt-summary.txt` as the `replay-readiness-receipt` artifact.

For the VM drift gate specifically, run the bounded hide-TSC operator profile:

```bash
nix run .#vm-determinism-drift -- --out "$PWD/dogfood-results/vm-determinism-drift-latest" --runs 5
```

This is the current passing DST VM confidence rail for the selected single-VM and controller cases. It emits `receipt.json` plus dlogs and remains a bounded drift check; it does not promote arbitrary guest/device/timing determinism. For legacy A/B diagnosis, call `determinism_stress` directly with `--single-clock-profile tsc`.

The guest OS drift gate separately observes snapshot-backed CRNG output, monotonic jiffies deltas, fixed process layout, and guest signal order. It injects a run-derived Linux `SETUP_RNG_SEED` node, captures one quiescent snapshot, and accepts only bit-exact restored continuations. See [`docs/guest-os-determinism-boundary.md`](docs/guest-os-determinism-boundary.md). This is not a fresh-boot, universal Linux, closed-binary, host, or cross-machine replay claim.

To run exactly one slow KVM accepted-verdict proof rail after static checks pass, select a workload explicitly and pass any dogfood wrapper args after `--`:

```bash
nix run .#replay-readiness -- --receipt "$PWD/target/replay-readiness-raft.json" --dogfood raft -- \
  --output dogfood-results/raft-accepted-verdict-dogfood-<timestamp>
```

Selected dogfood may build kernel/initrd/runtime artifacts if they are not cached; checks-only is the default, and receipt emission does not curate or promote dogfood evidence. If `--output` is omitted, `replay-readiness` supplies a timestamped `dogfood-results/replay-readiness-<workload>-<timestamp>` output under the caller's working directory before invoking the selected dogfood wrapper. Wrapper defaults such as `--fail-after-values` and `--max-attempts` derive from `dogfood-results/accepted-dogfood-expectations.json`, so changing the live proof probe requires updating the lockfile and passing the static drift gate first.

For durable dogfood bundles outside the Nix smoke wrapper, use the packaged bounded retry apps and then curate/commit only the concise evidence boundary plus the referenced snapshot artifact:

```bash
nix run .#raft-accepted-verdict-dogfood -- \
  --output dogfood-results/raft-accepted-verdict-dogfood-<timestamp>
```

The helper can also exercise non-Raft workloads by parameterizing the assertion ID, cmdline template, and optional disk image. The redb proof uses:

```bash
nix run .#redb-accepted-verdict-dogfood -- \
  --output dogfood-results/redb-accepted-verdict-dogfood-<timestamp>
```

The net proof uses the virtio-net kernel/initrd and no disk image:

```bash
nix run .#net-accepted-verdict-dogfood -- \
  --output dogfood-results/net-accepted-verdict-dogfood-<timestamp>
```

The Rust workload proof attempt uses the packaged initrd, a KCOV-enabled kernel, one VM, and the explicit harness assertion identity. This slow rail can build a Linux kernel when no cached kernel exists:

```bash
nix run .#rust-workload-accepted-verdict-dogfood -- \
  --output dogfood-results/rust-workload-accepted-verdict-dogfood-<timestamp>
```

Replay verdict classes are stable strings: `snapshot_backed_reproduced`, `snapshot_backed_not_reproduced`, `schedule_only_replay_gap`, `missing_snapshot_ref`, `missing_snapshot_artifact`, `invalid_snapshot_digest`, `no_bug_found`, and `replay_error`. Only `snapshot_backed_reproduced` is accepted as proof of the selected snapshot-backed replay rail. It does not prove global deterministic hypervisor correctness across arbitrary workloads, devices, host timing, or all replay paths. See [`docs/snapshot-fidelity.md`](docs/snapshot-fidelity.md) for the exact state boundary, restore rules, and compatibility policy.

External consumers can use the stable exact-cohort descriptor in [`docs/portable-snapshot-descriptors.md`](docs/portable-snapshot-descriptors.md). The descriptor excludes host locators and grants no restore authority.

Historical workload-proof inventory and current promotion status are tracked in `docs/replay-proof-coverage.md`, `docs/replay-readiness-status.md`, `docs/assertion-readiness-status.md`, and `dogfood-results/accepted-workload-proofs.json`. Legacy schema-v1 rows are historical input, not current promotion authority. New claims require the typed cohort in `contracts/fresh-workload-proofs/cohort.ncl`, admitted v2 identity, committed evidence, and passing coverage and readiness checks. Oversized snapshots can use a chunks manifest plus ordered parts. The coverage gate verifies the stream against its logical digest.

Rust workload authoring is `supported-bounded-rust-cohort` for the admitted downstream-shaped cohort. Run `nix run .#fresh-rust-workload-proof -- --scaffold /tmp/my-service --output /tmp/my-service-proof --name my-service` for this bounded onboarding flow. It builds the scaffold and runs the KVM replay cohort. Its result is cohort-scoped. It is not proof for arbitrary scaffold code.

The assertion-readiness report may show zero ordinary assertion blockers after local harness coverage and replay-probe signal separation. Read that as an instrumentation-readiness signal only: it does not establish hosted-product parity, universal determinism, workload onboarding completeness, or operator triage UX readiness without the separate replay/readiness gates above.

Validate the committed evidence bundle with:

```bash
check-contract-registry .
check-evidence-contracts --root .
cargo run -p chaoscontrol-evidence --bin check-replay-proof-coverage -- .
cargo run -p chaoscontrol-evidence --bin check-replay-proof-coverage -- --check-doc .
cargo run -p chaoscontrol-evidence --bin materialize-snapshot-chunks -- --selftest
cargo run -p chaoscontrol-evidence --bin generate-replay-readiness-report -- --check .
cargo run -p chaoscontrol-evidence --bin generate-assertion-readiness-report -- --check .
cargo run -p chaoscontrol-evidence --bin check-assertion-readiness-promotion-gate -- .
cargo run -p chaoscontrol-evidence --bin check-dogfood-artifact-sizes --
cargo run -p chaoscontrol-evidence --bin check-accepted-dogfood-config -- \
  --config $(nix build .#accepted-verdict-dogfood-config --print-out-paths --no-link) \
  --expectations dogfood-results/accepted-dogfood-expectations.json
nix build .#checks.x86_64-linux.dependency-audit --no-link -L
nix build .#checks.x86_64-linux.dependency-policy --no-link -L
nix build .#checks.x86_64-linux.evidence-contracts --no-link -L
```

The dependency audit fails on vulnerabilities and on any untriaged cargo-audit warning. Current warning dispositions live in `audits/cargo-audit-warning-allowlist.json`, and the Nix check copies both the raw audit JSON and the allowlist into its output for review. The dependency policy check runs `cargo-deny` offline over license, ban, and source provenance rules from `deny.toml`.

### Bug Workflow

```bash
# 1. Explore — find bugs
cargo run --release --bin chaoscontrol-explore -- run \
  --kernel vmlinux --initrd initrd.gz \
  --vms 3 --rounds 100 --output results/

# 2. Minimize — shrink the fault schedule
cargo run --release --bin chaoscontrol-explore -- minimize \
  --kernel vmlinux --initrd initrd.gz \
  --bug results/bug_0.json --output minimized.json

# 3. Reproduce — verify the bug
cargo run --release --bin chaoscontrol-explore -- reproduce \
  --kernel vmlinux --initrd initrd.gz \
  --bug minimized.json --serial \
  --verdict-output replay-verdict.json
```

### Replay & Debugging

Inspect a recorded session at a tick as bounded JSON (recording digest, session
config, inclusive event window, nearest checkpoint, serial tail, non-claims):

```bash
cargo run --release --bin chaoscontrol-replay -- debug \
  --recording results/session.json --tick 150 --format json
```

```bash
# Replay a recorded session
cargo run --release --bin chaoscontrol-replay -- replay \
  --recording session.json --ticks 5000

# Triage — generate bug report from recording
cargo run --release --bin chaoscontrol-replay -- triage \
  --recording session.json --bug-id 1 --format markdown

# Show recording metadata
cargo run --release --bin chaoscontrol-replay -- info \
  --recording session.json

# Determinism log tools
cargo run --release --bin chaoscontrol-replay -- dlog diff a.dlog b.dlog
cargo run --release --bin chaoscontrol-replay -- dlog dump run.dlog
cargo run --release --bin chaoscontrol-replay -- dlog stats run.dlog
```

### Live Dashboard

```bash
# Run exploration with live web dashboard
cargo run --release --bin chaoscontrol-explore --features dashboard -- run \
  --kernel vmlinux --initrd initrd.gz \
  --vms 3 --rounds 100 --dashboard

# Custom dashboard port
cargo run --release --bin chaoscontrol-explore --features dashboard -- run \
  --kernel vmlinux --initrd initrd.gz \
  --dashboard --dashboard-port 9090

# Review past results (standalone mode)
cargo run --release --bin chaoscontrol-dashboard -- serve --corpus results/
```

The dashboard shows:
- Coverage growth chart with bug discovery markers
- Per-assertion status table (failed/passed/unexercised)
- Round-by-round progress table
- Network fabric statistics
- Live updates via Server-Sent Events

Open `http://localhost:8080` in a browser while exploration runs.

Mid-run `bug` events also carry `dedup_key` and `replay_parent_depth`, matching the
checkpoint bug report for the same failure. That lets a subscriber correlate a live
event with `checkpoint.json` and materialize only that record while the campaign
continues:

```bash
cargo run --release --bin chaoscontrol-explore -- export-bugs \
  --checkpoint results/checkpoint.json --output results/ --dedup-key <u64>
```

The key is a correlation field: it does not prove that two runs, VMs, or histories
are identical, that a snapshot is admissible, or that a replay will reproduce.

### eBPF tracing

```console
# Collect a legacy debug trace. This is not complete eBPF evidence.
sudo chaoscontrol-trace live --pid <VMM_PID> --output trace.json

# Run pure evidence fixtures.
cargo run -q -p chaoscontrol-trace --bin ebpf-trace-evidence-selftest

# Run the strict privileged attachment smoke against an existing VMM TGID.
sudo cargo run -q -p chaoscontrol-trace \
  --bin ebpf-trace-evidence-selftest -- \
  --privileged-smoke-pid <VMM_PID> --require-privileged

# Generate real KVM exit and IRQ trace traffic in one target process.
sudo cargo test -p chaoscontrol-trace \
  --test ebpf_kvm_smoke -- --ignored --nocapture
```

Complete evidence requires an admitted Nickel profile, exact runtime cohort,
producer and userspace accounting, stable target identity, and cleanup evidence.
See [`docs/ebpf-trace-evidence.md`](docs/ebpf-trace-evidence.md).

### SpaceWasm MVP differential evidence

`chaoscontrol-wasm-differential` remeasures the exact Mantle reference bundle. It then compares bounded SpaceWasm and Wasmtime observations for the admitted WebAssembly 1.0 core-module corpus.

```bash
nix build .#checks.x86_64-linux.spacewasm-mvp-differential -L
```

See [the SpaceWasm MVP differential guide](docs/spacewasm-mvp-differential.md) for the profile, command, evidence fields, and non-claims.

### SpaceWasm full Molten ABI differential

`spacewasm-molten-abi-differential PROBE MODULE INPUT REPORT` runs one `molten.wasm.abi.v1` module and one canonical Preserves input. The Wasmtime 49.0.5 reference runs once, and SpaceWasm runs uninterrupted, in one-instruction segments, and streamed one byte at a time. Every hostcall receives canonical `#t` from one fixed reply model. The tool writes a closed `chaoscontrol.spacewasm-molten-abi-differential.v1` report and exits 0 only when all four normalized rows and the cumulative fuel agree. PROBE is the SpaceWasm host built offline from the published Mantle bundle (`.#spacewasm-molten-abi-probe`).

```bash
nix build .#checks.x86_64-linux.spacewasm-full-abi-differential -L
```

The check admits the bundle only through its release-authority receipt (`contracts/evidence/receipts/`). It then runs every Molten ABI member through the tool and applies the report contract `contracts/evidence/spacewasm-molten-abi-differential-report.ncl`. A match does not prove SpaceWasm correctness, engine equivalence, sandbox effectiveness or release eligibility.

`semantic-history-contract` exposes deterministic import/readback, register
checking and proof validation with distinct valid/invalid/unknown reports; see
[semantic history v2](docs/semantic-history-v2.md). Source-bound protocol-cohort
schemas and real external multi-node guest intake hooks live in
`chaoscontrol_smr::observation`; see [SMR chain workload](docs/smr-chain-workload.md).
Marker binding, the consumer oracle boundary, receipts, and operator status are
published as the [protocol observation cohort contract](docs/protocol-observation-cohorts.md).
These provider contracts are not fabricated guest or replay execution receipts.

## Architecture

### VM Setup (`vm.rs`)

`DeterministicVm` is the main entry point, configured via `VmConfig`:

```rust
use chaoscontrol_vmm::vm::{DeterministicVm, VmConfig};
use chaoscontrol_vmm::cpu::CpuConfig;

let config = VmConfig {
    memory_size: 256 * 1024 * 1024,
    cpu: CpuConfig {
        tsc_khz: 3_000_000,
        seed: 42,
        ..CpuConfig::default()
    },
    ..VmConfig::default()
};

let mut vm = DeterministicVm::new(config)?;
vm.load_kernel("vmlinux", Some("initrd.gz"))?;
vm.run()?;
```

### CPU Determinism (`cpu.rs`)

Comprehensive CPUID filtering:

| CPUID Leaf | What's Filtered | Why |
|------------|----------------|-----|
| 0x1 | RDRAND, TSC-Deadline, hypervisor bit | Hardware RNG, timer jitter |
| 0x7 | RDSEED, AVX2, AVX-512 | Hardware RNG, ISA variation |
| 0x15 | TSC frequency info | Fixed crystal clock ratio |
| 0x16 | Processor frequency | Consistent MHz reporting |
| 0x40000000+ | KVM paravirt leaves | Hide hypervisor presence |
| 0x80000001 | RDTSCP | Bypasses MSR-trap path |
| 0x80000007 | Invariant TSC | Guest shouldn't assume host TSC |

Virtual TSC for fully deterministic time:

```rust
use chaoscontrol_vmm::cpu::VirtualTsc;

let mut vtsc = VirtualTsc::new(3_000_000, 1_000);
vtsc.tick();                    // Advance by 1000 counts
let ns = vtsc.elapsed_ns();    // Convert to nanoseconds
let snap = vtsc.snapshot();    // Serialize for checkpoints
```

### Guest SDK (Antithesis-style)

The `chaoscontrol-sdk` crate provides a guest-side testing API inspired by
[Antithesis](https://antithesis.com). Guest code uses these to annotate
properties and receive guided random values:

```rust
use chaoscontrol_sdk::prelude::*;

chaoscontrol_init();

// Signal setup complete — faults may begin
lifecycle::setup_complete(&[("nodes", "3")]);

// Safety property: must always hold
cc_assert_always!(leader < num_nodes, "valid leader");

// Liveness property: must hold at least once across all runs
cc_assert_sometimes!(write_ok, "write succeeded");

// Reachability
cc_assert_reachable!("leader elected");
cc_assert_unreachable!("split brain");

// Guided random choice for exploration
let action = random::random_choice_index(3);
```

Because execution is serialized at VM exits, a guest that busy-polls for work
from a peer or device must yield one boundary per wait iteration:

```rust
loop {
    network.poll();
    chaoscontrol_sdk::lifecycle::progress();
}
```

`lifecycle::progress()` is one VMCALL with no state, randomness, or assertion
output. It advances guest-visible time and lets other VMs run; without it a
non-blocking poll loop emits no exit and the runnable watchdog aborts the run.

All assertion sites are registered at compile time via `linkme` and
reported to the VMM at startup. The exploration report shows which
assertions were exercised, passed, failed, or never reached.

Code ported from `antithesis_sdk` can import
`chaoscontrol_sdk::compat` for the unprefixed Antithesis assertion names.
Runtime raw assertions remain unsupported because every emitted assertion
must bind to a compiled catalog descriptor.

For Rust projects that need a repeatable setup/scenario shape, see
[`docs/rust-workload-harness.md`](docs/rust-workload-harness.md). The harness
keeps the existing SDK APIs intact while adding local dry-run reports for
setup-complete, assertion exercise, sometimes/reachable progress, and guided
random-choice observations. The in-tree Nix rail packages that harness shape as
`.#guest-rust-workload` / `.#initrd-rust-workload`; `nix run
.#rust-workload-local-report` produces instrumentation-only JSON, and `nix run
.#explore-rust-workload` runs a bounded VM campaign with a separate evidence
classification file.

### Fault Injection Engine

```rust
use chaoscontrol_fault::schedule::FaultScheduleBuilder;
use chaoscontrol_fault::faults::Fault;

let schedule = FaultScheduleBuilder::new()
    .at_ns(1_000_000_000, Fault::NetworkPartition {
        side_a: vec![0],
        side_b: vec![1, 2],
    })
    .at_ns(5_000_000_000, Fault::NetworkHeal)
    .at_ns(8_000_000_000, Fault::ProcessKill { target: 1 })
    .at_ns(10_000_000_000, Fault::InjectInterrupt { target: 0, irq: 5 })
    .build();
```

**32 fault types** across 7 categories: network, disk, process, clock,
resource, interrupt, and CPU. Directional network faults apply inbound,
outbound, or both-direction disruptions to one link with a scoped heal.
Clock freeze, bounded clock jitter, vCPU stall, and finite memory pressure
use deterministic release behavior.
See [`docs/fault-surface.md`](docs/fault-surface.md).

Fault evidence uses six distinct stages:

1. `Selected` means that the schedule or random source chose the fault.
2. `Applicable` means that the pure planner accepted the fault and produced an exact effect plan.
3. `Rejected` means that planning failed before an effect occurred.
4. `Applied` means that the adapter completed an immediate effect or armed a reachable mechanism.
5. `ApplicationFailed` means that the adapter did not complete the plan.
6. `Observed` means that a real execution or data path consumed the effect.

Selection does not prove application. Application does not prove workload impact.
An armed mechanism can remain applied and unobserved.

`faults_injected`, `faults_fired`, and `FaultFired` are legacy selected-only projections.
New acceptance logic must use the stage ledger and counters.
The default campaign policy records a rejection and continues.
Set `rejection_is_fatal` to stop the campaign after a rejection.

Memory pressure, CPU stall, clock freeze, and clock jitter execute when the selected profile supports them.
Unsupported profiles and invalid windows return typed rejections without an observed stage.
Other invalid targets, parameters, ranges, devices, and state transitions return typed rejection or application-failure records.

Snapshots preserve the stage ledger, pending mechanisms, operation ordering, and exact attempt attribution.
Exact replay rejects malformed, mixed-run, or out-of-horizon evidence.
Counterfactual replay starts a new run group and retains valid prefix attribution.

### Run Loop

The VM run loop handles exits and advances the virtual TSC deterministically:

- **IoIn/IoOut**: Serial port I/O, device access, SDK hypercalls
- **Hlt**: VM halted — fast-forward TSC + inject timer IRQ
- **MmioRead/MmioWrite**: Virtio MMIO, HPET, ACPI PM timer
- **Hypercall**: VMCALL-based SDK transport (preferred over port I/O)
- Every exit increments the virtual TSC by a fixed amount

Execution modes:
- `run()` — run until halt/shutdown
- `run_until(pattern)` — run until serial output matches
- `run_bounded(max_exits)` — run for N exits (deterministic scheduling)

## Dependencies

```toml
kvm-ioctls = "0.19"       # KVM API
kvm-bindings = "0.10"     # KVM structures
vm-memory = "0.17"        # Guest memory management
linux-loader = "0.13"     # Kernel loading (ELF)
vm-superio = "0.8"        # Serial port emulation
vmm-sys-util = "0.12"     # EventFd, utilities
rand_chacha = "0.3"       # Seeded PRNG
linkme = "0.3"            # Compile-time assertion catalog
snafu = "0.8"             # Error handling
```

## Roadmap

Current baseline: replay artifacts for `raft`, `redb`, `net`, and `rust-workload` are historical diagnostics. Fresh admitted v2 KVM evidence is still required. The product target remains Rust-only workload support on one machine with multiple local ChaosControl hypervisors.

### Current missing features

**SDK / workload surface**

- [ ] Promote new Rust workload authoring from experimental to supported: scaffold → local dry-run → assertion-quality gate → VM dogfood → accepted verdict/manifest/snapshot curation should be a repeatable product path per workload.
- [ ] Add more first-party Rust adapter/checker examples for common service shapes (storage state machines, RPC/queue systems, and consistency histories) without raw-log scraping.
- [ ] Tighten simulator-to-VM bridge automation so SDK workload metadata, simulator-local receipts, and VM snapshot replay receipts can be compared per workload without merging evidence classes.
- [ ] Improve local artifact hygiene for SDK users: bounded retention, chunking, promotion receipts, and clear failure diagnostics when a workload is not promotable.

**Hypervisor / local control plane**

- [x] Promote the local multi-hypervisor control plane beyond the KVM smoke rail: durable worker state, resource budgets, artifact roots/indexes, queue transitions, and follow-up reproduce/minimize jobs as one supported local workflow.
- [ ] Broaden bounded determinism matrix coverage for named product profiles while preserving visible failing/unsupported rows and rejecting universal guest/device/timing claims.
- [ ] Expand structured deterministic fault coverage across the local campaign rail with per-workload observed/not-observed/unsupported fault-class evidence.
- [ ] Keep hosted UI, SaaS, cross-machine scheduling, non-Rust SDKs, and full Antithesis parity as non-goals unless product scope is explicitly reopened.

### Completed baseline

- [x] Boot Linux kernel in single-vCPU KVM VM
- [x] CPUID filtering (RDRAND, RDSEED, RDTSCP, AVX, hypervisor)
- [x] TSC pinning + virtual TSC tracking
- [x] Complete snapshot/restore (CPU + memory + devices)
- [x] Deterministic entropy (seeded ChaCha20)
- [x] Deterministic block device with fault injection
- [x] Deterministic network (simulated queues)
- [x] Guest SDK (Antithesis-style assertions + guided randomness)
- [x] Fault injection engine (network, disk, process, clock faults)
- [x] Property oracle (cross-run assertion tracking + verdicts)
- [x] VMM ↔ SDK hypercall integration (VMCALL + port I/O fallback)
- [x] Virtio transport layer (MMIO-based, blk + net + rng)
- [x] Multi-VM simulation controller with network fabric
- [x] Deterministic scheduling across VMs
- [x] SMP — multi-vCPU with serialized execution
- [x] Coverage-guided exploration (AFL-style edge bitmaps)
- [x] Input tree exploration — branch at random_choice_index() decision points
- [x] Network simulation fidelity (jitter, bandwidth, duplication)
- [x] Kernel coverage (KCOV) — kernel code path visibility
- [x] Assertion catalog — compile-time registration via linkme
- [x] Fault schedule minimization — delta debugging
- [x] Bug reproduction from JSON reports
- [x] Determinism logging (dlog) — binary event log + diff + stats
- [x] Time-travel debugger with counterfactual analysis
- [x] Per-round exploration history and plateau detection
- [x] Per-assertion detail reports with JSON export
- [x] Multi-VM networking (virtio-net + smoltcp TCP/IP)
- [x] Interrupt injection faults (IRQ + NMI)
- [x] Core pinning for reduced scheduling jitter
- [x] Nix-native build pipeline (guest packages, initrd builder, kernel composer)
- [x] Declarative simulation tests via `mkChaosTest`
- [x] Experimental bounded guest multiprocess manifest, supervisor, shared directory, process-fault, and process-evidence path
- [x] Experimental bounded OCI, directory, and tar intake into the guest multiprocess bundle

## Using ChaosControl from Your Flake

Add ChaosControl as a flake input and define simulation tests for your
own guest binaries:

```nix
{
  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    chaoscontrol.url = "github:brittonr/chaoscontrol";
  };

  outputs = { self, nixpkgs, chaoscontrol, ... }:
    let
      system = "x86_64-linux";
      cc = chaoscontrol.lib.${system};
      pkgs = nixpkgs.legacyPackages.${system};
    in {
      # Define a simulation test as a flake check
      checks.${system}.my-consensus-test = cc.mkChaosTest {
        name = "my-consensus";
        kernel = cc.mkChaosKernel { virtioNet = true; };
        initrd = cc.mkChaosInitrd {
          init = self.packages.${system}.my-guest;
        };
        vms = 3;
        rounds = 100;
        branches = 8;
        seed = 42;
      };

      # Use pre-built kernels to skip kernel compilation
      checks.${system}.quick-test = cc.mkChaosTest {
        name = "quick";
        kernel = chaoscontrol.packages.${system}.net-vmlinux;
        initrd = cc.mkChaosInitrd {
          init = self.packages.${system}.my-guest;
        };
        rounds = 10;
      };
    };
}
```

Run with `nix flake check` (requires `system-features = kvm` in
`nix.conf` for the builder).

## License

Future revisions of repository-owned ChaosControl crates, tools, templates, configuration, lifecycle material, and documentation are `AGPL-3.0-or-later`. Each package and copyable template includes the complete license text.

Earlier Apache-2.0 grants remain valid for revisions published before this policy. Third-party and upstream-derived material retains its governing terms. Running a workload does not relicense unrelated workload source or output. See [LICENSES](LICENSES) and [docs/licensing.md](docs/licensing.md) for the exact path and prior-grant map.

## References

- [Bounded Tree](https://seed.radicle.garden/zqhtZvsteJhxCJE96dMAZSZ9y1PX.git) at `b0fd0103bc9eed2c1b6d852045959462d105d8f1` — bounded directory observation, revalidation, and copy mechanics used by kernel-bundle and OCI intake shells.
- [VM Cohort](rad:z2QJLUqyAZnnHPiZQ1BFjLsX9ush3) at `ab123e3673b6dd616b3df5d044026b5e85755149` — product-neutral retained-base, private-overlay, KVM clone, lifecycle, cleanup, and conformance mechanics.
- [NASA SpaceWasm](https://github.com/nasa/spacewasm) at `e24cf09355a90497148eb5029fdb8e3400bd63e3` — exact experimental core-MVP interpreter used by the bounded diagnostic rail.
- [Mantle](https://github.com/OnixResearch/mantle/tree/57fa0f5c2f8fb1edeed6d6113b57d32357612e34) at `57fa0f5c2f8fb1edeed6d6113b57d32357612e34` — producer of the remeasured SpaceWasm source, runner, fixture, toolchain, report, and non-claim bundle.
- [Mantle](https://github.com/OnixResearch/mantle/tree/spacewasm-molten-abi-bundle-7121cbbbc2d7) at `9dd3f5fc10bd2777df7b6ff7b5036f35e4a7d490` (tag `spacewasm-molten-abi-bundle-7121cbbbc2d7`) — release-authority-published Molten ABI bundle `7121cbbbc2d77b0fea6300cfe2583e5bada46e0d1eef87f55516c016b4a63d84` for the full-ABI differential.
- [Wasmtime](https://github.com/bytecodealliance/wasmtime) — independent reference engine for normalized bounded observations; a match does not prove engine equivalence.
- [Antithesis documentation index](docs/references/antithesis-documentation.md) — design reference for deterministic simulation, fault injection, assertions, exploration, replay, and debugging.
- [WalTier](https://github.com/danthegoodman1/waltier/tree/d5dda89fb176d590d03c7812d047ced2712bba94) — bounded object-store DST reference for seeded faults, crash cycles, and oracle invariants.
- [antithesishq/antithesis-skills](https://github.com/antithesishq/antithesis-skills) — workflow-design prior art for staged agent research, workload onboarding, launch gates, and receipt-first triage. ChaosControl does not depend on Antithesis, Snouty, Docker Compose, Kubernetes, or hosted services.
- [Cilium](https://github.com/cilium/cilium) at `8c0423e970e62706bcd5dd3a57e1ffaee697439c` — connectivity-matrix, identity-aware policy, and loss-aware Hubble flow design reference. ChaosControl retains simulation, fault, replay, trace, and evidence semantics.
- [WalTier](https://github.com/danthegoodman1/waltier) — MIT reference for seeded store simulation, fault injection, crash/reopen cycles, and invariant oracles. It is not a parity requirement.
