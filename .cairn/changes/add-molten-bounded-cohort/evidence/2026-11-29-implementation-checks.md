# Implementation checks, 2026-11-29

Base: `origin/main` `df559e43`, branch `cairn/molten-bounded-cohort-20261129`. Host: leviathan, inside the repository dev shell (`xremote`) or plain Nix (`anix`). Formatting ran locally.

## Focused tests

| Command | Result |
| --- | --- |
| `cargo test --locked -p chaoscontrol-smr` | 47 lib + 9 + 16 `protocol-observation` passed. Covers the 7 bundle intake cases. |
| `cargo test --locked -p chaoscontrol-sdk --lib protocol_observation` | 5 passed: inline projection, page bound, drain, sequences, references. |
| `cargo test --locked -p chaoscontrol-vmm` | 629 lib passed, 25 ignored; integration suites passed. Covers 13 `protocol_observation` cases, including SDK → hypercall → collector → `build_bundle` Pass and the incomplete-without-drain negative. |
| `cargo test --locked -p chaoscontrol-molten-cohort-guest` | 10 passed: launch admission, record framing, drain decision, ifreq ABI, packaged probe launch. |
| `cargo test --locked -p chaoscontrol-evidence --lib` | 310 passed. Covers measurement, location bounds, create-new, and an `ssh-keygen` sign/verify/tamper round trip. |
| `cargo test --locked -p chaoscontrol-sdk` | One run failed `multiprocess_shell::actual_child_exit_restarts_once_with_identical_lifecycle_at_fixed_tick`, a wall-clock wait on the shared host. The isolated rerun passed 3/3. That supervisor test is untouched by this change. |

## Static checks

| Command | Result |
| --- | --- |
| `cargo clippy --locked -p chaoscontrol-sdk -p chaoscontrol-smr -p chaoscontrol-vmm -p chaoscontrol-molten-cohort-guest -p chaoscontrol-evidence --all-targets -- -D warnings` | exit 0 |
| `cargo fmt --all -- --check` | exit 0 |
| `cairn validate --root . --strict` | `valid: true`, 0 issues |
| `cairn readiness add-molten-bounded-cohort` | artifact, proposal, design and tasks ready |
| `rustc tools/check-license-boundary.rs` | Fails at the base only because `chaoscontrol-molten-guest` lacks its policy rows. `origin/main` `fac2a23b` adds them. The new cohort crate's package and LICENSE rows report no error. |

## KVM probe attempts (blocked)

Command: `guest-cohort-run --vms 3 --seed 42 --setup-ticks 200000 --ticks 400000 --stop-when-drained`, using the three store paths above. Runs were retained on leviathan under `/home/brittonr/aspen-swarm/chaos-cohort-runs/`.

| Run | Disk admission | Wall time | Result |
| --- | --- | --- | --- |
| `probe-051128` | path load | 1818 s | Failed. Guests 1 and 2 reached `boot` and `network-ready` (`eth0` at 10.0.0.2 and 10.0.0.3). Every guest then logged `EXT4-fs (vda): unable to read superblock` and rejected the launch with `data device mount failed: I/O error`. 0 observations, 0 drains, `setup_complete=[false, false, false]`. |
| `probe2-054410` | `new_from_files` | ~590 s | Failed with the same superblock I/O error. |

Kernel IPv4 configuration therefore works. The virtio-blk ext4 read fails in this 3-VM net+blk configuration, so the kernel-TCP and storage probe has not yet run. The `kernel_transport` task stays open.

## Nix

`anix build .#net-vmlinux .#initrd-molten-cohort-probe .#molten-cohort-disk-image` succeeded:

- `/nix/store/d1gy1wcxcdh198bnnx2g6bvnwygggibs-chaoscontrol-vmlinux`
- `/nix/store/g31aryj606g6g8pjp0l5li8zwhwzmypp-chaoscontrol-initrd-molten-cohort-probe`
- `/nix/store/89vx4wylknxsxnphb81x9c2ik1954ir0-molten-cohort-disk-image`

The musl wrapper's own `cargo test` passed inside that build.

## Non-claims

None of the above is a Molten execution. The probe proves only ChaosControl kernel TCP, the data device, collection and intake, and only once its KVM run is recorded. Production trust, release signing, replay and every campaign remain open.
