# Agent Notes

## Workflow

- Use native Cairn under `.cairn/` for planned product or architecture changes before implementation. Keep spec-only changes active with only foundation tasks checked; do not mark implementation tasks complete until evidence exists.
- `cairn-policy/` owns the Nickel policy sources. Regenerate the projection with `cairn policy export --source cairn-policy/default.ncl --output cairn-policy/generated/cairn-policy.json`. Keep the generated projection committed; the CLI discovers it by default.
- For configuration/evidence work, prefer Nickel contracts at review boundaries: human-authored run configs and receipts are Nickel-backed; runtime-emitted bug/checkpoint/assertion records remain Rust-owned and are validated by contracts or generated schemas.
- Dogfood evidence should include a concise validated receipt that binds commands, git rev, built artifacts, config digest, artifact hashes, assertion coverage, bug files, replay attempts, and known gaps. Raw `run.log`/`reproduce.log` files are debug aids and should stay local/ignored unless deliberately summarized.

## Generated agent guidance

Generated OpenSpec skills and prompts are legacy compatibility guidance. They do not replace the native Cairn workflow or its required gates.
Keep local workflow overrides here. Update shared templates through their owning generator.
For an approved legacy apply task, use these repository rules:

- Diagnose and correct recoverable errors within the approved scope before continuing.
- If an unresolved requirement changes the outcome, resolve it before implementation.
- If a lifecycle review or approval is required, complete it before the protected action.
- If a concrete blocker prevents progress, report its evidence and the next required decision.
- Preserve read-only exploration, ambiguous change selection, and required evidence or archive gates.

## Design references

- Read `docs/references/antithesis-documentation.md` when work concerns deterministic simulation, fuzzing, assertions, faults, exploration, replay, reports, or debugging.
- Use the Antithesis material as a comparison source. Do not treat it as a ChaosControl requirement or parity claim.

## Non-Goals

- **Container runtime**: No Docker, Compose, Kubernetes, registry, or namespace runtime. Bounded OCI, directory, and tar intake may convert reviewed sources into the existing Rust guest bundle.
- **Language-agnostic SDKs**: Rust-only SDK is intentional. No Go/Java/Python/C SDK planned.
- **Nickel-owned runtime traces**: Do not hand-author high-volume checkpoints, raw logs, or VM execution traces as Nickel. Use Nickel for configs/contracts/receipts and Rust for runtime record serialization.

## Cross-Repo Rising-Tide Mandate

- **Never work around upstream bugs locally — fix them upstream:** Whenever an experiment, workflow, or integration uncovers a bug, missing primitive, performance bottleneck, or ergonomic gap in any of our repositories (`OnixResearch/*`, `onixcomputer/*`, `brittonr/*` — including `lattice`, `kiln`, `mneme`, `cairn`, `vein`, `octet`, `noble-lang`, `onix-core`, `OnixOS`, `rsi-lab`, and all `*-lab` repos), spawn a dedicated swarm worker (with a narrow Kiln claim) to fix it upstream in that repository with regression tests and merge to `main`, then immediately update the consuming repository and verify end-to-end.
- **No silent local workarounds:** Do not leave permanent monkey-patches or copy-pasted fallbacks in one repo for defects that belong in another owned repo; every improvement compounds across the entire ecosystem (*rising tides raise all ships*).

## Lattice-First Orchestration Mandate

- **Orchestrate multi-step & multi-lab workflows in Lattice (`*.ncl`), not Python or Bash glue:** Whenever a workflow chains two or more stages, invokes multiple `OnixResearch/*-lab` or fleet binaries, fans out parallel checks/arms, or branches on pass/fail/promotion gates, author and run it as a typed **Lattice Nickel DAG (`*.ncl`)** via `lattice` (calling compiled Rust CLIs directly from Lattice nodes, using native `Condition`, `Merge(All)`, and `Merge(First)` edges) rather than writing sequential Python or Bash orchestrator scripts.
- **Keep leaf helpers thin and atomic:** Python or shell scripts are strictly for single-node atomic compute/adapters (e.g., thin JSON formatting, GPU worker kernels, or single-stage unit logic), never for multi-stage pipeline orchestration, ad-hoc retry loops, or stringing together multiple lab tools.
- **Fix Lattice upstream when orchestration hits a gap:** If a workflow cannot be expressed cleanly in Lattice (e.g., missing node policy, timeout/resume behavior, or conditional merge edge case), apply the **Cross-Repo Rising-Tide Mandate** — fix it upstream in `OnixResearch/lattice` with regression tests and merge to `main` instead of falling back to Python/Bash orchestration.
