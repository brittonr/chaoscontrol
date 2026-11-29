# Fault campaigns and cohort replay, 2026-11-29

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
| `/nix/store/r11mmgxj8g14glj46bmrwsfv18bv0n2y-molten-chaoscontrol-guest` (P) | `git archive 6ee37bbf5` plus mutant patch P below, path flake | `unavailable`; executable `blake3:68c2f606e65d67ffdc8a2ddd6ae20441bbaf9faa29b208a2a276c741428625fc` |
| `/nix/store/5m1xgn30qiigbsvdk1fd86d24qdnrr6v-molten-chaoscontrol-guest` (Q) | `git archive 6ee37bbf5` plus mutant patch Q below, path flake | `unavailable`; executable `blake3:02d1a09bb3f9ec24648e5c7cc72f9ced0bbdd6e01cf9f038c1683e8f97290985` |
| `/nix/store/3kpmv9768lvq04g4ypwgb1xsiv2rh873-molten-chaoscontrol-guest` (R2) | `c7648afb3`, final reviewed build, git flake from a shallow clone | `c7648afb3b22da4b1a401a36e545e4a9e2c64346`; executable `blake3:f0ee134721ec34ec71237ea6cf640f1f42a06069fffe6897e87b9f877ebcdd65` |
| `/nix/store/n6q4v1n5zch7ppdmgf7yx9jhhd3fg0mp-molten-chaoscontrol-guest` (Q2) | `git archive c7648afb3` plus mutant patch Q below (same sha256), path flake | `unavailable`; executable `blake3:28626f13374f12ff1857cbee488ff345a4a333d8d6152654b8be3abd2d9a5ab0` |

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

P is the partition-class negative-control mutant: Raft's quorum is one, so a candidate wins on any vote response, granted or not, and a leader commits on any successful append response. A node elected without a majority can then lead from a stale log. It is never committed. Patch (sha256 `18108f95f05baf56144afec6b7490841453e98624b1f7622009e9a6326a9daa1`), applied with `patch -p1`:

```diff
--- a/crates/molten-raft-core/src/model.rs
+++ b/crates/molten-raft-core/src/model.rs
@@ -11,7 +11,7 @@
 pub use status::*;
 
 pub const STATIC_VOTER_COUNT: usize = 3;
-pub const STATIC_QUORUM_COUNT: usize = 2;
+pub const STATIC_QUORUM_COUNT: usize = 1;
 pub const MAX_REPLICA_LOG_ENTRIES: usize = 4_096;
 pub const MAX_REPLICA_MESSAGE_ENTRIES: usize = 128;
 pub const MAX_REPLICA_EFFECTS: usize = 256;
```

Q is the process-class negative-control mutant: every Redb write transaction commits with `Durability::None`, so the node acknowledges appends, hard state and commits that are not persisted. Redb keeps a non-durable commit's header only in memory, so a process kill returns the store to its last durable commit (the empty tables). It is never committed. Patch (sha256 `0f76fa5e7e213e1692a77de014492752bc15bcb0f9b6c7bd881fbfbfb62c7e0b`), applied with `patch -p1`:

```diff
--- a/src/fabric_durability/parts/adapters/p005/body.rs
+++ b/src/fabric_durability/parts/adapters/p005/body.rs
@@ -110,10 +110,11 @@
     database: &redb::Database,
     fill: impl FnOnce(&redb::WriteTransaction) -> crate::error::Result<()>,
 ) -> PersistenceAttempt {
-    let write = match database.begin_write() {
+    let mut write = match database.begin_write() {
         Ok(write) => write,
         Err(error) => return PersistenceAttempt::not_applied(adapter_error(error)),
     };
+    let _ = write.set_durability(redb::Durability::None);
     if let Err(error) = fill(&write) {
         drop(write);
         return PersistenceAttempt::not_applied(error);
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
- **Replay:** `scripts/molten-cohort-replay --campaign xm-flush-a-070555 --out <out> --chunk-ticks 10`, each time in fresh processes after the producer exited, three times from the same bundle and setup checkpoint:

  | Execution | Verdict | Next leader after the crash (run tick) | node-b `horizon` | Stopped at |
  | --- | --- | --- | --- | --- |
  | original run `xm-flush-a-070555` | `fail` (the finding) | 740 (term 5) | 880 (term 7) | 1810 |
  | `replay-xm-flush-a` | **`snapshot_backed_not_reproduced`**, first divergence "producer drains differ" | 750 (term 4) | 880 (term 6) | 1870 |
  | `replay-xm-flush-a-2` | `snapshot_backed_reproduced`, 8 observations, scheduler refs equal | 700 (term 4) | 830 (term 6) | 1700 |
  | `replay-xm-flush-a-3` | `snapshot_backed_reproduced`, 8 observations, scheduler refs equal | 690 (term 4) | 800 (term 6) | 1690 |

  Attribution of the first replay: run-to-run execution nondeterminism (the standing TSC non-claim), not the replay's whole-VM restart path. The earlier note that the rebooted node-b's drain was missing was wrong: the non-final drain is participant index 2, node-c (guest 2), which never restarted.
  - The restart path replayed identically in all four executions. Node-b rebooted at run tick 220, reopened at term 1 with `last_applied` 3, resumed at `first_sequence` 3, reached `horizon` and drained finally at `last_sequence` 4. Its 4 observations match.
  - The executions diverge before any fault. At run tick 100 the original had observations `[2, 0, 1]` and the first replay `[2, 1, 0]`. The fsync-lie replay that reproduced (`replay-f1-lie` against `f1-lie-062145`) also has different per-tick observation counts from run tick 100 on. Leader terms and times after the crash differ in every execution (table above).
  - In the first replay node-c saw more election churn (50 `transport-loss` records against 30 in the original) and exited 4 at about run tick 1530: `guest effect arm-election-timer failed: … consume production entropy: TotalLimitExceeded { actual: 1032, maximum: 1024 }`. Each election-timer arm draws from the node's 1024-byte entropy budget, which a long churning run can exhaust. This is an Aspen node limit, reported to GuestElectionFix; no other retained run hit it.
  - No ChaosControl code changed for this. Replay compares semantic outcomes, and two of three replays reproduced the finding.
- **Still-broken candidate:** `guest-execution-bundle candidate-verdict --finding xm-flush-a-070555 --candidate xm-flush-b-070612`: `still-broken` ("the candidate fails with every violation of the finding").
- **Repaired candidate:** `candidate-verdict --finding xm-flush-a-070555 --candidate x1-flush-070638` (R, same profile, workload and fault schedule): `repaired` ("the candidate passes after every scheduled fault was reached").

The pair is recorded on the R that still has the partition-heal append bug. On R2 the repaired side was judged again (below).

## Recovery-class controls (R and mutants P and Q, 120 s run)

Same inputs and flags as the 120 s diagnostic, with the runner and bundle tools built from the working tree after `ee44472e` (runner code unchanged since `4e5421ea`). Two new fixtures, each covered by `committed_campaign_schedules_admit` and `recovery_class_control_schedules_keep_their_shapes`:

- `process-restart-after-apply.json` restarts node-b's process at run tick 200, after a healthy node-b has exported both requests (by run tick 150), so a node that lost acknowledged state re-exports below its highest command index.
- `storage-fsync-flush-crash-no-reboot.json` is `storage-fsync-flush-restart.json` without its reboot: node-b's VM crashes at run tick 200 and stays down.

| Run | Image | Schedule | Expected | Observed | Fault (run tick) | Next leader (run tick, term) | Recovered node |
| --- | --- | --- | --- | --- | --- | --- | --- |
| `y1-restart-after-apply-073147` | R | process-restart-after-apply | pass | pass | restart 200 | 810 (4) | node-b reopened at term 1, `last_applied` 3; `horizon` 920 (term 6) |
| `q1-restart-after-apply-a-073905` | Q | process-restart-after-apply | fail | **fail**: `rollback` at command index 1, 2 exact duplicates | restart 200 | 870 (6) | node-b reopened at term 0, `last_applied` 0; `horizon` 870 (term 6) |
| `q1-restart-after-apply-b-073913` | Q | process-restart-after-apply | fail | **fail**: `rollback` at command index 1, 2 exact duplicates | restart 200 | 830 (5) | node-b reopened at term 0, `last_applied` 0; `horizon` 980 (term 7) |
| `y1-crash-no-reboot-a-073147` | R | storage-fsync-flush-crash-no-reboot | incomplete | incomplete ("consumer oracle requires a complete cohort"; 2 of 3 drains; ran all 6000 ticks) | crash 200 | no election: node-a stays leader (term 1) | none; node-b never returns |
| `y1-crash-no-reboot-b-073147` | R | storage-fsync-flush-crash-no-reboot | incomplete | incomplete (same) | crash 200 | no election: node-a stays leader (term 2) | none |
| `p1-partition-heal-a-073905` | P | partition-heal | fail | **incomplete** (mismatch) | isolate c 20, heal 150 | node-c 200 (4); node-a 260 (5) | node-c exits 4 at about 340 |
| `p1-partition-heal-b-073905` | P | partition-heal | fail | **incomplete** (mismatch) | isolate c 20, heal 150 | node-a 740 (10) and node-c 780 (10), two leaders of one term; node-b 840 (11) | node-c exits 4 at about 930 |

Process negative: under Q the process kill loses every acknowledged entry and vote. Node-b recovers at term 0 with nothing applied, rejoins, applies both requests again and re-exports command 1 below its highest index, which the chain oracle reports as rollback. The same fixture passes on R.

Storage incomplete: the surviving majority keeps its leader and drains, but node-b never drains, so intake stops before the oracle, as expected.

Partition negative (a mismatch; the expectation is not relaxed). P's unsafe election shows in both runs: node-c, isolated until the heal, led term 4 at run tick 200 (`p1-a`), and node-a and node-c both led term 10 (`p1-b`). Neither run reached the oracle:

- Node-c then exited 4 with the Aspen catch-up bug that also ends R's partition-heal: `durable adapter append denied: [ByteLimitExceeded { actual: 1257, maximum: 1024 }]`. In `p1-a`, node-a and node-b also refused 4 and 5 events (`terminal.denied`). Molten's Raft core refuses an append that would overwrite a committed entry and an append from a second leader of the same term; which refusal fired is not logged.
- [INFERENCE from Aspen's workload and Raft core] Even without that bug, this workload cannot turn a commit without a majority into a chain-oracle `fail`. Only node-a proposes, in a fixed order, and the core deduplicates committed request refs, so every replica that completes applies the same command sequence. A divergent minority is either refused or never applies the requests, and a cohort with a non-final participant stops at intake as `incomplete`. A partition negative control that fails needs a second proposer or another oracle input, which is a workload change, not a schedule.

Recovery-class coverage on R after these runs:

| Class | Positive | Negative | Incomplete |
| --- | --- | --- | --- |
| Partition | partition-heal: **mismatch** (Aspen `ByteLimitExceeded`) | P on partition-heal: **mismatch** (`incomplete`, above) | partition-no-heal: matches |
| Process | process-restart and process-restart-after-apply: match | Q on process-restart-after-apply: matches (2 of 2) | process-kill: matches |
| Storage | fsync-flush-restart: matches | fsync-lie-restart: matches | fsync-flush-crash-no-reboot: matches (2 of 2) |

## Final reviewed image R2 (120 s run)

R2 is Aspen `c7648afb3`: R plus `4b89f7433` (pages oversized Raft log writes within the durable append bound, the partition-heal catch-up fix) and `c7648afb3` (draws a new election delay only after a fired timer, a term change or a role change, the entropy `TotalLimitExceeded` fix). Same flags and wrapper artifacts as above: ChaosControl `0692b932..1a5629b3` changes no kernel, initrd, wrapper or disk source, only the runner (`vm.rs`, the TSC fix), fixtures, the 120 s cohort input template and Cairn files. Runner and bundle tools built from `1a5629b3`. Batch `z1`: 13 campaigns at once, 20 s stagger, host load average about 300–355 on 256 cores. Every run used `scripts/molten-cohort-campaign --expect`, and every one exited 0 (verdict equals expectation).

| Run | Image | Schedule | Expected | Observed | Fault (run tick) | Next leader (run tick, term) | Recovered node |
| --- | --- | --- | --- | --- | --- | --- | --- |
| `z1-ctl-n-085624` | R2 | none, no checkpoint | pass | pass (6 observations, 3 drains) | — | node-a 30 (1), never deposed | — |
| `z1-ctl-s-085646` | R2 | none, checkpoint captured and restored | pass | pass (6 observations, 3 drains) | — | node-a 30 (1), never deposed | — |
| `z1-partition-heal-a-085645` | R2 | partition-heal | pass | pass (6 observations, 3 drains) | isolate c 20, heal 150 | node-b 760 (11) | node-c follows term 11 at 780, applies 4 and drains finally |
| `z1-partition-heal-b-085658` | R2 | partition-heal | pass | pass (6 observations, 3 drains) | isolate c 20, heal 150 | node-a 690 (9) | node-c at term 9 by 640, applies 4 and drains finally |
| `z1-partition-no-heal-085719` | R2 | partition-no-heal | incomplete | incomplete ("consumer oracle requires a complete cohort"; 4 observations) | isolate c 20 | no election: node-a stays leader (1) | none: node-c is a candidate up to term 24, applies nothing, terminal `incomplete` |
| `z1-process-restart-085740` | R2 | process-restart | pass | pass | restart 100 | node-a 750 (3), again 850 (5) | node-b reopened at term 1, `last_applied` 2 (120); `horizon` 840 (5) |
| `z1-restart-after-apply-085757` | R2 | process-restart-after-apply | pass | pass | restart 200 | node-a 910 (5) | node-b reopened at term 1, `last_applied` 3 (220); `horizon` 1060 (6), then leader 1090 (6) |
| `z1-process-kill-085817` | R2 | process-kill | incomplete | incomplete (same intake error; 4 observations) | kill 100 | no election: node-a stays leader (1) | none: node-b exits at 110 and never returns |
| `z1-flush-085836` | R2 | storage-fsync-flush-restart | pass | pass | crash and reboot 200 | node-a 770 (4), again 890 (6) | node-b reopened at term 1, `last_applied` 3 (220); `horizon` 810 (5) |
| `z1-crash-no-reboot-085855` | R2 | storage-fsync-flush-crash-no-reboot | incomplete | incomplete (same intake error; 2 of 3 drains; ran all 6000 ticks) | crash 200 | no election: node-a stays leader (1) | none: node-b never returns |
| `z1-lie-085915` | R2 | storage-fsync-lie-restart | fail | fail: `rollback` at command index 1, 2 exact duplicates (8 observations) | crash and reboot 200 | no election: node-a stays leader (1) | node-b restarts fresh at 220 and re-exports both commands |
| `z1-q-restart-after-apply-a-085935` | Q2 | process-restart-after-apply | fail | fail: `rollback` at command index 1, 2 exact duplicates (8 observations) | restart 200 | node-a 880 (5) | node-b reopened at term 0, `last_applied` 0 (220); `horizon` 1050 (6), then leader 1070 (6) |
| `z1-q-restart-after-apply-b-090136` | Q2 | process-restart-after-apply | fail | fail: `rollback` at command index 1, 2 exact duplicates (8 observations) | restart 200 | node-a 850 (5) | node-b reopened at term 0, `last_applied` 0 (220); `horizon` 910 (6) |

Every row matches its expectation, including both partition-heal runs, the mismatch on R. No serial log of the 13 runs contains `ByteLimitExceeded`, `TotalLimitExceeded` or a `guest effect … failed` exit, and every node its schedule did not leave down wrote a terminal record. The rollback in all three `fail` runs is by participant `649c7ee0…`, guest 1 (node-b). Process negative pair on R2: Q2 loses node-b's acknowledged state (reopen at term 0 with nothing applied) and fails, and the same fixture passes on R2.

Post-fault leaderless gaps are 540–710 run ticks (about 38–50 s of guest time at about 70 ms per run tick): heal 150 to 690 and 760, restart 100 to 750, restart 200 to 910, crash 200 to 770, Q2 restart 200 to 850 and 880. They still fit the 120 s node run: every recovered node reached `horizon` by run tick 1060 and every complete cohort drained by run tick 1880. Faults that leave the leader's majority intact (partition-no-heal, process-kill, crash-no-reboot, fsync-lie) cause no election.

Repaired candidate on R2: `guest-execution-bundle candidate-verdict --finding xm-flush-a-070555 --candidate z1-flush-085836` gives `repaired` ("the candidate passes after every scheduled fault was reached"), with equal profile and fault-schedule refs (`candidate-z1-flush-085836.json`). The still-broken side is M (`xm-flush-b-070612`) and is unchanged.

Recovery-class coverage on R2:

| Class | Positive | Negative | Incomplete |
| --- | --- | --- | --- |
| Partition | partition-heal: matches (2 of 2) | none: recorded design risk below | partition-no-heal: matches |
| Process | process-restart and process-restart-after-apply: match | Q2 on process-restart-after-apply: matches (2 of 2) | process-kill: matches |
| Storage | fsync-flush-restart: matches | fsync-lie-restart: matches | fsync-flush-crash-no-reboot: matches |

Partition has no negative control. This is a recorded design risk, not a match: with a single proposer, a commit without a majority cannot surface as a chain-oracle `fail` (mutant P, above). A partition `fail` control needs a second proposer or another oracle input, which is a workload change.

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

For the two new fixtures and `recovery_class_control_schedules_keep_their_shapes`, on the working tree after `ee44472e`: `cargo test --locked -p chaoscontrol-evidence --lib` 319 passed; `cargo clippy --locked -p chaoscontrol-evidence --all-targets -- -D warnings` exit 0; `cargo fmt --all -- --check` (local) exit 0; `cairn validate --root . --strict` (local) `valid: true`, 0 issues.

## Non-claims

Repeatability across boots and across replays: the guest reads a host-advancing TSC inside `KVM_RUN`, so executions from one setup checkpoint diverge in timing (two of three `xm-flush-a` replays reproduced). Also production trust, physical power-loss durability and protocol correctness beyond the tested prefix property.
