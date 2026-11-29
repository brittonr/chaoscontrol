# Fault campaigns and cohort replay, 2026-11-29 (in progress)

Host: leviathan. Inputs for every run: Aspen guest `/nix/store/jwfxk78bgfqlhyqagz4dh5ry7qxvbx35-molten-chaoscontrol-guest` (Aspen `6cb88b1e4`), kernel `/nix/store/d1gy1wcxcdh198bnnx2g6bvnwygggibs-chaoscontrol-vmlinux`, wrapper initrd `/nix/store/8mkf64wp7ffbrh6004vfqp991w916b9n-chaoscontrol-initrd-molten-cohort-node`, disk `/nix/store/89vx4wylknxsxnphb81x9c2ik1954ir0-molten-cohort-disk-image`, seed 42, `--memory-mb 1024`, `--host-watchdog-us 1000`, TSC not hidden, `--setup-ticks 60000 --ticks 6000 --chunk-ticks 10`, outer `timeout 2400`. Run directories: `/home/brittonr/aspen-swarm/chaos-cohort-runs/`.

## Healthy timeline (`ctl10a-044221`, pass)

Nodes ready by run tick 10; requests applied between run ticks 50 and 120; drains between run ticks 150 and 370. The fixtures in `fixtures/molten-cohort/faults/` are placed on this timeline (see design).

## Controls

| Run | Setup checkpoint | Verdict |
| --- | --- | --- |
| `ctl10a-044221`, `ctl10b-044307` | none | pass, pass |
| `ctl11s-044731`, `ctl11t-044748` | captured and restored | pass, pass (checkpoint 265 MB compressed, about 5.24 GB decoded) |
| `control7`, `control8`, `ctl10s` | captured, not restored | runner error: host watchdog timeout in the first run chunk |
| `control9b` | captured, not restored | incomplete, no commit |
| `control9a` | none | stuck in `kvm_vcpu_block` during boot for 8 minutes (lost watchdog signal); released by SIGTERM; fixed by the periodic watchdog |

## Fault campaigns (`f13-*`, with restored setup checkpoint)

| Schedule | Expected | Observed | Observations |
| --- | --- | --- | --- |
| partition-heal | pass | incomplete | 0 |
| partition-no-heal | incomplete | incomplete | 0 |
| process-restart | pass | incomplete | 8 |
| process-kill | incomplete | runner error (host watchdog timeout at the end of setup) | — |
| storage-fsync-flush-restart | pass | incomplete | 0 |
| storage-fsync-lie-restart | fail | incomplete | 0 |

The same six without a checkpoint (`f12-*`) gave the same classes: five `incomplete` (four with no commit at all, the lie run with 4 observations) and `process-kill` a host watchdog timeout. In four of the six, no node committed even before its fault could act, while every fault-free control committed. The cause is not yet attributed; the expectations are unchanged.

## Replay after producer exit

`scripts/molten-cohort-replay --campaign ctl11s-044731` (output `replay-ctl11s-045353`) ran verify, `guest-cohort-run --replay-bundle`, export and `replay-verdict` in fresh processes. It re-derived all 6 observations, the 3 drains and the pass verdict, with equal scheduler refs: `no_bug_found`. No safety finding exists yet, so `snapshot_backed_reproduced` and the still-broken and repaired candidate runs are not recorded.

## Non-claims

Repeatability across boots (the guest reads a host-advancing TSC inside `KVM_RUN`), production trust, physical power-loss durability and protocol correctness beyond the tested prefix property.
