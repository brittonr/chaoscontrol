# Consumer differential, 2026-11-29

Worktree branch `cairn/molten-spacewasm-differential-20261129`, from `origin/main` `df559e43f8493c0103591417be5120400ebfbd7e`. It fast-forwards to `cairn/full-abi-host-model-20261122` (`a2b85741c341863798850fa3c82d19a22e4912b3`) for tasks 3 and 4. The unmerged `cairn/molten-spacewasm-abi-20261029` (`7cc31348`) was used as design input only. It pinned Wasmtime 45.0.0 and Mantle `67fe04fe`, and its probe called `b3sum` at runtime, which a cleared environment breaks.

Builds ran on leviathan. Rust ran through `xremote`, Nix through the same synced copy. Cargo and Nix fetched the three `rad://` sources through `url.<seed HTTPS>.insteadOf` environment rewrites, because leviathan has no Radicle remote helper.

## Published inputs

Release authority published the bundle under operator decision 2 of 2026-11-29.

| Item | Value |
| --- | --- |
| Mantle revision | `9dd3f5fc10bd2777df7b6ff7b5036f35e4a7d490` (flake input `mantle-molten-abi`) |
| Tag | `spacewasm-molten-abi-bundle-7121cbbbc2d7`, object `409ca25502d09edbd81ccdc7e26df0cb1f115784` |
| Bundle | `/nix/store/938i1dqs5b54s7fm485wzgadspps66fn-mantle-spacewasm-reference-bundle-e24cf09355a90497148eb5029fdb8e3400bd63e3` |
| Manifest BLAKE3 | `d87c401c59be3c386110972e7725f75ffef308a821ceaddbbfba807a2163ec2f` |
| Bundle identity | `7121cbbbc2d77b0fea6300cfe2583e5bada46e0d1eef87f55516c016b4a63d84` |
| Cohort identity | `fb2c9e84459271828ad6840093c80af359508f47b06125f6741b14a31c9cc103` |

The receipt `contracts/evidence/receipts/mantle-spacewasm-molten-abi-7121cbbbc2d7.ncl` records these values. The full-ABI profile example now pins this revision and identity.

## Built artifacts

| Artifact | Store path | BLAKE3 of the executable |
| --- | --- | --- |
| `spacewasm-molten-abi-differential` | `/nix/store/cipvjrcz5ilp010bf3ij6dkyvaxpl7h1-chaoscontrol-spacewasm-molten-abi-differential-0.1.0` | `dc982af5011467c11baa8fc5dde516eaf15d1883dcfaceb1fc9efb0b86d5198f` |
| `spacewasm-molten-abi-probe` | `/nix/store/a6rn3v0vxa8w6nxgd4q1xly47yry4xpl-chaoscontrol-spacewasm-molten-abi-probe` | `0f2d5f3081207864750e11a64199bc8d58161e49c057a1979cf54e62ccf611c8` |

Both are GC-rooted under `/home/brittonr/aspen-swarm/gcroots/`.

## Scenario matrix

`nix build .#checks.x86_64-linux.spacewasm-full-abi-differential` passed:
`/nix/store/vdja5shfmjxwa6fbsbbfj64s69wwyigl-spacewasm-full-abi-differential-check` (final tree; the first run, before documentation-only edits, was `cw02gc8z…`).

For each member, the check matches its BLAKE3 against the manifest. It runs the tool as the consumer does, through `/proc/$$/fd` paths and `env -i`. It then checks every field the consumer checks, runs `--validate-report`, and applies the Nickel report contract. The input is canonical `#t` (`81`). Every row below has `verdict` `match`, and the reference row equals the uninterrupted, segmented and streamed rows.

| Member | Outcome | Wasmtime fuel | SpaceWasm instructions (segmented = streamed) | Uninterrupted grants |
| --- | --- | --- | --- | --- |
| roundtrip | completed, output `81` | 11 | 11 | 3,000 |
| hostcall | completed, one `assert` exchange | 14 | 15 | 3,000 |
| invalid-pointer | invalid-output-pointer | 4 | 4 | 2,000 |
| invalid-output | invalid-output, output `ff` | 6 | 6 | 4,000 |
| memory-limit | memory-limit, denied before instantiation | 0 | 0 | 0 |
| stack-limit | stack-limit | 4,080 | 511 | 2,000 |
| trap | trap `unreachable` | 3 | 3 | 2,000 |
| out-of-fuel | fuel-exhausted | 100,000 | 100,000 | 100,000 |
| post-dealloc-state (not consumer-admitted) | completed, global `i32 00000001` | 18 | 18 | 3,000 |

The publication controls classified the bundle as follows:

- with the receipt: `evidence-bearing`;
- without a receipt: `diagnostic-only`/`no-receipt`;
- with a receipt for the stale revision: `profile-unbound`;
- with a changed cohort identity: `manifest-mismatch`.

`mantle-spacewasm-reference verify` reported the bundle valid.

The negative controls failed as required: a two-value input, the hostless `mvp-positive` module, and the resume probe used as PROBE. Reports that added `claims`, set `reference_stack_bytes` to 524,288, dropped `not-release-eligibility`, or forged a streamed row each failed both `--validate-report` and the Nickel contract.

On leviathan, with `env -i` and procfs paths, the built tool returned `match` for out-of-fuel, stack-limit and hostcall in under 5 seconds of wall time combined.

## Stack bound

The decision is the consumer's 65,536-byte `reference_stack_bytes` (design decision 10). The focused test `stack_limit_member_ends_on_the_stack_bound_not_on_fuel` measured the Mantle-shaped recursion:

| Stack | Wasmtime fuel at overflow |
| --- | --- |
| 64 KiB | 5,414 |
| 512 KiB, the prior default (scratch copy only) | 43,642, which failed the test's quarter-budget margin |

On the published member, the reference overflowed at 4,080 fuel.

## Focused checks

| Command | Result |
| --- | --- |
| `cargo test --locked -p chaoscontrol-wasm-differential --features full-abi-wasmtime` | 67 library and 13 binary tests passed |
| `cargo test --locked -p chaoscontrol-wasm-differential` | 59 library and 13 binary tests passed |
| `cargo clippy --locked -p chaoscontrol-wasm-differential --all-targets [--features full-abi-wasmtime] -- -D warnings` | passed in both configurations |
| `cargo fmt -p chaoscontrol-wasm-differential -- --check` (local) | passed |
| `nix build .#checks.x86_64-linux.nickel-cohort-exact` | passed; it exports the receipt and rejects the unpinned-repository receipt |
| `nix build .#checks.x86_64-linux.nixfmt` | passed |
| `cairn validate --root . --strict` | valid, 0 issues (before and after archive) |
| `cairn gate proposal\|design\|tasks add-spacewasm-full-abi-differential-rail --root .` | PASS, 0 findings each |
| `cairn sync … --execute`, then `cairn archive … --execute` | spec synced to `.cairn/specs/spacewasm-full-abi-differential/`; the archive directory was renamed from the tool's `1970-01-01-` epoch prefix to the archive date |

The new tests cover the following:

- the fixed reply model's acceptance, replay identity, non-canonical, undeclared, over-length and over-count traps;
- normalization of every outcome;
- binding of the probe identity, mode and shape, and replay through the model;
- cumulative-fuel acceptance and each fuel mismatch;
- report validation against overclaim, bound, engine, non-claim and verdict forgery;
- engine-only global exports;
- publication classification for each diagnostic reason;
- Wasmtime reference rows for the Mantle member shapes.

## Not shown

- The pre-existing `spacewasm-mvp-differential` check fails identically at `origin/main` `df559e43` (built as `github:brittonr/chaoscontrol/df559e43…`). It fails with `bundle manifest digest mismatch: expected=2de0a78c… actual=f245c74b…`, where the old Mantle `57fa0f5c` bundle is compared with the MVP profile pin. This change leaves the MVP profile and every pre-existing lock path untouched, so that failure is outside this change.
- No Octet receipt and no consumer (Aspen) verification ran here.
- A match proves agreement of these two engine builds on these bounded cases only (see Non-claims).
