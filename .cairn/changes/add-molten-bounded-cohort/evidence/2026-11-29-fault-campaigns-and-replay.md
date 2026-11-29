# Fault campaigns and cohort replay, 2026-11-29 (in progress)

Host: leviathan. Run directories: `/home/brittonr/aspen-swarm/chaos-cohort-runs/`. Unless a row says otherwise, every run used seed 42, `--memory-mb 1024`, `--host-watchdog-us 1000`, TSC not hidden, `--setup-ticks 60000 --ticks 6000 --chunk-ticks 10`, `--setup-snapshot` (captured and restored), outer `timeout 2400`, and these ChaosControl inputs built from `0692b932` with a git flake reference:

- kernel `/nix/store/d1gy1wcxcdh198bnnx2g6bvnwygggibs-chaoscontrol-vmlinux`;
- wrapper initrd `/nix/store/yl42h116n7cvplxz34r0lgz966fpp5fq-chaoscontrol-initrd-molten-cohort-node`;
- wrapper `/nix/store/71wzff56qhkdybkcrq4cghb6ga7cxvgk-chaoscontrol-molten-cohort-guest-0.1.0`;
- disk `/nix/store/89vx4wylknxsxnphb81x9c2ik1954ir0-molten-cohort-disk-image`.

The runner and bundle tools were built from the working tree that became `4e5421ea` (the TSC fix below).

Aspen guest images. R and the two earlier commits were built from a shallow git clone, so the manifest's `source_revision` is the commit:

| Image | Aspen source | `source_revision` |
| --- | --- | --- |
| `/nix/store/dym278xlgczdka96s49zrl1bpp1hfv7z-molten-chaoscontrol-guest` | `d882c6625` | `d882c6625f276c8800b45e824feedbd1649c7c74` |
| `/nix/store/61s0sl6l3zbm2pacymr4g3ql4zglpksx-molten-chaoscontrol-guest` | `6171c5932` | `6171c5932f3d4c11bcbd760e43a6c189e8650c0e` |
| `/nix/store/1y1d29hfh85yzfckj4x7ygsdbmk1d5nq-molten-chaoscontrol-guest` (R) | `6ee37bbf5`, post-review | `6ee37bbf50f7a669eb3cfaef84cfc86c829c4c50` |
| `/nix/store/h32zj0az0mqksr3i5arjfxrh9yb85hh7-molten-chaoscontrol-guest` (M) | `git archive 6ee37bbf5` plus the mutant patch below, path flake | `unavailable` (no git metadata); executable `blake3:d8b940c1769b1c7e6cec0bc61bc759b0ea4201d12513f6610418ca1a8e0b2087` |

M is a mutant that reintroduces the real bug the `g2` runs found: a recovered node re-exports the commands it replays from disk, as before `d882c6625`. It is never committed. Patch (sha256 `77be8ecfc46802ae68df756cbc266f280fc1c614f470cdadb084312a0713098a`), applied with `patch -p1`:

```diff
--- a/src/fabric_consistency/raft/live_process/guest/run.rs
+++ b/src/fabric_consistency/raft/live_process/guest/run.rs
@@ -25,7 +25,7 @@
         let reopen_term = (launch.mode == GuestMode::Recover).then(|| node.service.state().current_term);
         let workload = Workload::new(input, &node.service.state().node_id)?;
         let mut exporter = Exporter::new(input, launch, &group)?;
-        if reopen_term.is_some() {
+        if false && reopen_term.is_some() {
             exporter.resume_after_recovery(node.service.ports().application.handler().applied_request_refs.len());
         }
         Ok(Self {
```

## Host watchdog at the end of setup (fixed in `4e5421ea`)

Before the fix, about a third of runs died right after the setup barrier with `Host watchdog interrupted vCPU 0` (`g1`: 3 of 10; `g2`: 5 of 10). Batch `w1` (six controls, `d882c6625`-era image `jn1xcc2s…`, concurrency 6) reproduced it twice with the new timeout log:

- `w1-n4-061013`: VM 1, 5001 interrupts over 5158 ms with no exit, RIP `0x7ffff7fc2bb8` at start and end (CPL 3, just after `rdtsc` in the guest's `__vdso_clock_gettime`), guest TSC 17.42e9, virtual TSC 0.73e9.
- `w1-n6-061034`: VM 2, 5165 ms, RIP from tokio's timer `Handle::reregister` to `noq_proto` `Retransmits::is_empty` (CPL 3), guest TSC 55.63e9, virtual TSC 39.33e9.

Both VMs had just been released from the setup barrier, and in both the guest TSC equals the virtual TSC plus the spin's wall time at the guest's 3.0 GHz. Cause: KVM ignores a host `IA32_TSC` write within one second of the TSC it expects, so the guest TSC normally runs with the host, seconds ahead of the virtual counter. After the hold, a gap of more than a second, KVM applied the per-entry write and rewound the guest TSC by the whole drift. The guest's TSC clocksource then stood still and the node polled its clock without an exit for more than the 5 s runnable bound. Load and concurrency only lengthen the drift and the gaps; they are not the cause.

Fix: a single-vCPU, non-coarse entry writes the virtual counter only when it is ahead of the guest TSC. Regression test `single_vcpu_entry_sync_never_rewinds_the_guest_tsc` fails on the old entry path and passes on the fix. Batch `c1`/`f1` then ran 12 campaigns at once on the `d882c6625` image with no watchdog timeout.

## Controls (`d882c6625` image, 12 concurrent campaigns)

| Run | Setup checkpoint | Verdict (expected pass) |
| --- | --- | --- |
| `c1-n2-062012`, `c1-n4-062012`, `c1-n6-062012` | none | pass, pass, pass (6 observations, 3 drains each) |
| `c1-s1-062012`, `c1-s3-062012`, `c1-s5-062012` | captured and restored (about 5.24 GB decoded) | pass, pass, pass |

## Fault schedules (`d882c6625` image, same batch)

| Schedule | Expected | Observed | Run |
| --- | --- | --- | --- |
| partition-heal | pass | incomplete, 0 observations | `f1-partition-heal-061918` |
| partition-no-heal | incomplete | incomplete | `f1-partition-no-heal-062012` |
| process-restart | pass | pass | `f1-process-restart-062012` |
| process-kill | incomplete | incomplete | `f1-process-kill-062012` |
| storage-fsync-flush-restart | pass | incomplete | `f1-flush-062012` |
| storage-fsync-lie-restart | fail | fail (8 observations) | `f1-lie-062145` |

The two mismatches are not attributed yet. Both show the leader deposed while a peer is down (node-a `leader` only at term 1; terms rise to 20 and 8). The Aspen election-margin review finding predicts that churn; the expectations stand until the post-review image reruns them.

Recovery-class coverage on this image: partition has positive and incomplete controls, process has positive and incomplete controls, and storage has positive and negative controls. No fixture yet supplies a partition or process negative control or a storage incomplete control.

## Replay after producer exit

- `scripts/molten-cohort-replay --campaign f1-lie-062145 --out replay-f1-lie --chunk-ticks 10` ran verify, `guest-cohort-run --replay-bundle`, export and `replay-verdict` in fresh processes after the producer exited: `snapshot_backed_reproduced`, 8 observations compared, scheduler refs equal, no divergence.
- `f2-lie-candidate-062622`, a newly bound run of the same schedule on the same image, failed again: the negative control holds. A lying disk loses state on any build, so no candidate is expected to repair it.
- Earlier (`replay-ctl11s-045353`, Aspen `6cb88b1e4` image): `no_bug_found` on a passing control.

## Candidate finding: recovery re-export on Aspen `6171c5932`

The intended finding is the node bug that `d882c6625` repairs: a recovered node re-exports commands it replays from disk. On `6171c5932` none of four recovery runs (expected `fail`) reached that verdict:

| Run | Schedule | Verdict | Why |
| --- | --- | --- | --- |
| `o1-flush-a-063510`, `o1-flush-b-063529` | fsync-flush-restart | incomplete | Guest 1 recovers and re-exports both commands (8 observations), but never emits `horizon`, so its own terminal is `incomplete` and intake stops before the oracle. Node-a was deposed (terminal role candidate, term 5 and 6). |
| `o1-restart-a-063436` | process-restart | incomplete | Same pattern; node-a candidate at term 8. |
| `o1-restart-b-063449` | process-restart | pass | Guest 1 rejoined (horizon at term 8), but it had exported one command before the restart, so the re-export is an exact duplicate of its newest entry (`exact_duplicates: 1`), not a rollback. |

Election churn masks the re-export bug on this build: in three runs the recovered node never rejoins as a voter, and in the fourth the re-export is an exact duplicate. The broken/repaired pair below uses mutant M instead.

## Post-review image R, 60 s node run

Same inputs, 12 concurrent campaigns (4 controls, 6 schedules, 2 M runs).

| Run | Expected | Observed |
| --- | --- | --- |
| `rc-n2-065926`, `rc-n4-065954` (no checkpoint) | pass | pass, pass |
| `rc-s1-065913`, `rc-s3-065935` (checkpoint) | pass | pass, pass |
| `r1-partition-heal-065913` | pass | **incomplete** (mismatch) |
| `r1-partition-no-heal-065930` | incomplete | incomplete |
| `r1-process-restart-065933` | pass | pass |
| `r1-process-kill-065956` | incomplete | incomplete |
| `r1-flush-070026` (fsync-flush-restart) | pass | pass |
| `r1-lie-070033` (fsync-lie-restart) | fail | fail |
| `m1-flush-a-065913`, `m1-flush-b-065935` (M) | fail | incomplete, incomplete |

The partition-heal mismatch is a real Aspen node bug on R. After the heal, node-c's node exits 4 with `guest effect persist-entries failed: … durable adapter append denied: [ByteLimitExceeded { actual: 1254, maximum: 1024 }]`, and it writes no terminal record: a catch-up append exceeds the node's 1024-byte durable append bound. The same error ends both 120 s partition-heal runs below. It stays a mismatch until the Aspen fix lands.

The 60 s node run leaves no reliable room for the post-fault election. The first leader is elected by run tick 30–50, but after a fault the cohort is leaderless for hundreds of run ticks (one run tick is about 70 ms of guest time). In `r1-partition-heal` the heal is at 150 and the next leader at 650. In `r1-process-restart` the restart is at 100 and the next leader at 730. Unfaulted nodes reach their 60 s deadline around run ticks 760–850. In both M runs no new leader appeared before node-a and node-c stopped, so the recovered node-b never emitted `horizon`, its terminal was `incomplete`, and intake stopped before the chain oracle, although node-b had re-exported both commands (8 observations).

## Diagnostic: 120 s node run

`run_millis` 120 000 in the cohort input template, same images, 7 concurrent campaigns. This is a diagnostic. It does not hide the leaderless gap, which is measured below for every faulted run.

| Run | Image | Expected | Observed | Fault (run tick) | Next leader | Recovered node's `horizon` |
| --- | --- | --- | --- | --- | --- | --- |
| `x1-ctl-070555` | R | pass | pass | none | — | — |
| `x1-partition-heal-a-070608` | R | pass | incomplete (ByteLimitExceeded on node-c at 930) | heal 150 | 730 | — |
| `x1-partition-heal-b-070622` | R | pass | incomplete (ByteLimitExceeded on node-c at 330) | heal 150 | 280 | — |
| `x1-process-restart-070623` | R | pass | pass | restart 100 | 700 | 900 |
| `x1-flush-070638` | R | pass | pass | crash 200, reboot 220 | 780 | 990 |
| `xm-flush-a-070555` | M | fail | **fail**: `rollback` at command index 1 by node-b (2 exact duplicates) | crash 200, reboot 220 | 740 | 880 |
| `xm-flush-b-070612` | M | fail | fail | crash 200, reboot 220 | 760 | 890 |

Post-fault leaderless gaps were 130–600 run ticks (about 9–42 s of guest time). GuestElectionFix is investigating the gap.

## Retained finding, replay and candidates (mutant M, 120 s run)

- **Finding:** `xm-flush-a-070555`, M on fsync-flush-restart. The recovered node-b re-exports both replayed commands, and the chain oracle reports `rollback` at command index 1: `fail`.
- **Replay:** `scripts/molten-cohort-replay --campaign xm-flush-a-070555 --out replay-xm-flush-a --chunk-ticks 10`, in fresh processes after the producer exited: **`snapshot_backed_not_reproduced`**. All 8 observations matched with equal scheduler refs. The first divergence was "producer drains differ": the rebooted node-b's drain was final in the original run (at run tick 1810) and not final in the replay, so the replay export stopped at "consumer oracle requires a complete cohort". This is not attributed yet. The rebooted guest reads a host-advancing TSC, which is the standing repeatability non-claim.
- **Still-broken candidate:** `guest-execution-bundle candidate-verdict --finding xm-flush-a-070555 --candidate xm-flush-b-070612`: `still-broken` ("the candidate fails with every violation of the finding").
- **Repaired candidate:** `candidate-verdict --finding xm-flush-a-070555 --candidate x1-flush-070638` (R, same profile, workload and fault schedule): `repaired` ("the candidate passes after every scheduled fault was reached").

The pair is recorded on the R that still has the partition-heal append bug. It is rerun on the next post-review R.

## Validation (task 10)

On the tree committed as `4e5421ea` (`0692b932` plus the TSC fix), on leviathan through `xremote` unless noted:

| Command | Result |
| --- | --- |
| `cargo clippy --locked --workspace --all-targets -- -D warnings` | exit 0 |
| `cargo fmt --all -- --check` (local) | exit 0 |
| `cairn validate --root . --strict` (local) | `valid: true`, 0 issues |
| `cargo test --locked -p chaoscontrol-vmm --lib` | 636 passed, 25 ignored |
| `cargo test --locked -p chaoscontrol-smr --lib` | 48 passed |
| `cargo test --locked -p chaoscontrol-evidence --lib` | 318 passed |
| `cargo test --locked -p chaoscontrol-replay --lib` | 274 passed |
| `cargo test --locked -p chaoscontrol-sdk --lib` | 104 passed |
| `cargo test --locked -p chaoscontrol-molten-cohort-guest` | 11 + 1 passed |
| `cargo test --locked -p chaoscontrol-protocol` | 15 passed |
| `anix build .#checks.x86_64-linux.molten-cohort-kernel-tcp` | `/nix/store/rqxawm9znzb97rb62g0485h3ydjjwm8m-molten-cohort-kernel-tcp-check`; three guests `tcp=ok storage=ok` |

## Non-claims

Repeatability across boots (the guest reads a host-advancing TSC inside `KVM_RUN`), production trust, physical power-loss durability and protocol correctness beyond the tested prefix property.
