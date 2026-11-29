# SpaceWasm MVP differential rail

This rail compares bounded WebAssembly 1.0 core-module observations from SpaceWasm and Wasmtime. It is diagnostic evidence only.

## Admitted cohort

The Nickel profile binds these inputs:

- Mantle commit `57fa0f5c2f8fb1edeed6d6113b57d32357612e34`, the stable-evidence producer, checked against the locked Mantle flake input;
- NASA SpaceWasm commit `e24cf09355a90497148eb5029fdb8e3400bd63e3`;
- Mantle bundle identity `86142d4286235ab4c6e8fbf8b08daafa2c921363d7968ea0302ed5212b649896`;
- bundle manifest BLAKE3 `2de0a78cb1655918e2c42880b21bf03f71aa36152382ef416ce56ab625180d5e` and exact member BLAKE3 values;
- SpaceWasm runner BLAKE3 `732da9b7276cb2c36dc0e5e308e8fd8e6bc88ddd665346c5afb1f351eda2a579`;
- Wasmtime `41.0.3` from the ChaosControl Nix lock;
- the `wasm1` and `mutable-globals` feature intersection;
- a hostless `run: () -> ()` ABI with no imports, memory, table, or `memory.grow` admission;
- complete-byte and one-byte chunk schedules;
- fixed process, input, output, member, fuel, resume, case, generator, and shrink bounds.

The shell remeasures all bundle members before execution. It does not use a fallback source, runtime, module, or profile.

These digests were measured from the bundle built in the locked ChaosControl Nix environment. They depend on that environment: a different lock can produce different bytes.

## Stable producer evidence

Mantle binds each upstream test run to a canonical stable report (`mantle-spacewasm-stable-report-v1`) and a receipt. Raw stdout, stderr, and run records stay in Mantle's separate run archive. The consumer admits a bundle only when:

- both suites, `upstream-unit-tests` and `upstream-spectest-address`, carry a stable report and a receipt at the exact `reports/checks/` paths with role `check-receipt`;
- no member is a raw capture or run record: `stdout.txt`, `stderr.txt` or `run-record.json` suffixes, the `runs/` prefix, or a raw-capture role;
- each stable report parses under the pinned schema with encoding version 1 and has unique, canonically ordered, passed tests;
- each stable identity recomputes from the report's facts;
- each receipt records `passed` status and binds the same report and command.

## Execution and comparison

The fixed corpus covers completion, malformed input, truncated streaming input, unreachable traps, and fuel exhaustion. A fixed seed also produces bounded valid modules and malformed-magic variants.

The Nix rail builds a consumer-owned resume probe offline from the bundle source, dependency closure, and Rust toolchain. The probe compares uninterrupted execution with repeated one-instruction segments across out-of-fuel boundaries. It also compares complete-byte and one-byte streaming decode of the same generated module.

SpaceWasm runs through the exact Mantle host runner. Wasmtime runs with all post-MVP proposals disabled, explicit fuel, and a timeout. Neither engine receives WASI, filesystem, network, environment, clock, random, or host-function authority from the guest profile.

The pure core normalizes these facts:

- completion or module rejection;
- trap class;
- return values;
- state identity when the profile exposes state;
- resource exhaustion or timeout.

The initial hostless corpus has no return values or observable guest state. The report records `null` state identity instead of inventing a state claim. A mismatch records the first differing normalized field and retains both engine observations. Generated mismatches use bounded typed shrinking. The report retains the minimized bytes, identities, attempt count, and preserved first-difference predicate.

The authored bounds also cap functions, types, exports, globals, interpreter
allocation, hostcall bytes, chunks, retained artifacts, samples and concurrency.
Pure module admission validates the exact profile before execution; it does
not expand the admitted ABI or add post-MVP authority.

The supported interpreter-allocation ceiling is 16 MiB, matching the owned
resume probe. The exact Mantle runner subprocess receives a Linux `RLIMIT_DATA`
cap before execution; this includes host allocator overhead, so it is stricter
than an interpreter-only heap cap. Failure to install the cap denies launch;
unsupported hosts do not run uncapped. The resume probe receives the authored
limit explicitly, and its emitted limit must match the profile. An exhausted
runner is a failed diagnostic execution, not a guest safety finding.

Each retained `CaseManifest` binds its profile, generator inputs, module bytes,
admission class and chunk schedules. The standalone verifier is:

```text
cargo run -p chaoscontrol-wasm-differential --example mvp_corpus_replay -- PROFILE CASE_MANIFEST MODULE
```

This command checks retained-corpus regeneration, not VM replay. The Nix resume
consumer requires `chaoscontrol.spacewasm-resume-probe.v2`; a successful process
exit or a previous probe schema cannot substitute for its nested comparison
verdicts and exact cohort identities.

## Run the rail

Use the Nix check for the exact producer and reference-engine cohort:

```sh
nix build .#checks.x86_64-linux.spacewasm-mvp-differential -L
```

For a local diagnostic run, provide a verified Mantle bundle and an exact Wasmtime binary:

```sh
chaoscontrol-wasm-differential \
  --profile contracts/evidence/examples/spacewasm-mvp-differential-profile.json \
  --mantle-revision 57fa0f5c2f8fb1edeed6d6113b57d32357612e34 \
  --bundle /path/to/mantle-spacewasm-reference-bundle \
  --wasmtime /path/to/wasmtime \
  --out report.json \
  --artifacts generated-modules
```

The command fails closed for profile drift, producer revision drift, bundle drift, missing members, missing or tampered stable reports, raw run captures, failed or skipped producer tests, post-MVP features, timeouts, malformed reports, and comparison mismatches. The Nix check also runs admission denial controls against the pinned bundle for a wrong producer pin and for stale manifest, identity, and runner digests.

## Evidence boundary

A matching report proves only that the two selected engine builds produced the same normalized observations for the admitted bounded corpus. It does not prove SpaceWasm correctness, SpaceWasm/Wasmtime equivalence, memory safety, WebAssembly conformance, flight qualification, sandbox effectiveness, production readiness, or release eligibility.

## Full-ABI lane

The archived `add-spacewasm-full-abi-differential-rail` change (spec `.cairn/specs/spacewasm-full-abi-differential/spec.md`) extends this comparison to Molten's `molten.wasm.abi.v1` actor surface on the patched Wasmtime 49.0.5 cohort. Its typed profile (`contracts/evidence/spacewasm-full-abi-differential-profile.ncl`) and pure module admission (`chaoscontrol_wasm_differential::full_abi`) require exactly the declared `molten:hostcall` imports, one bounded memory and the four ABI exports, and deny tables, start functions and `memory.grow`. The MVP profile never admits these modules.

`spacewasm-molten-abi-differential PROBE MODULE INPUT REPORT` (`.#spacewasm-molten-abi-differential`) runs one case. It runs the Wasmtime reference at a 64 KiB stack and the bundle-built SpaceWasm probe (`.#spacewasm-molten-abi-probe`) uninterrupted, in one-instruction segments, and streamed. Both engines use the fixed `#t` reply model. It writes a closed `chaoscontrol.spacewasm-molten-abi-differential.v1` report. `nix build .#checks.x86_64-linux.spacewasm-full-abi-differential` admits the published Mantle bundle (tag `spacewasm-molten-abi-bundle-7121cbbbc2d7`) only through its release-authority receipt, then runs every Molten ABI member and the negative controls.
