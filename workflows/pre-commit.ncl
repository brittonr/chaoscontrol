# OnixResearch/chaoscontrol diff-routed concurrent pre-commit verification DAG (Lattice V4).
#
# Auto-discovered and executed by `lattice pre-commit` (with Fleet Nickel Prelude v1,
# zero-fork in-process classify/hygiene/claim-fence builtins, staged-index shadow worktree
# isolation via `LATTICE_STAGED_WORKTREE=1`, per-subtree content-addressed caching via
# `LATTICE_CACHE_SCOPE`, cross-worktree shared CAS, and tree-attested receipts).
#
# Prelude:   lattice pre-commit prelude --check workflows/pre-commit-prelude.ncl
# Validate:  lattice import --check workflows/pre-commit.ncl
# Lint:      lattice lint --strict workflows/pre-commit.ncl
# Simulate:  lattice sim --all-branches workflows/pre-commit.ncl
let P = import "pre-commit-prelude.ncl" in

let classify = 1 in
let hygiene = 2 in
let route_sdk = 3 in
let route_explore = 4 in
let route_octet = 5 in
let route_mneme = 6 in
let claim_fence = 7 in
let check_sdk = 10 in
let check_explore = 11 in
let check_octet = 12 in
let check_mneme = 13 in
let merge_settled = 20 in

let sdk_scope_paths = [
  "crates/chaoscontrol-sdk",
  "crates/chaoscontrol-protocol",
  "Cargo.toml",
  "Cargo.lock",
  ".cargo/config.toml",
] in
let explore_scope_paths = [
  "crates/chaoscontrol-explore",
  "crates/chaoscontrol-evidence",
  "crates/chaoscontrol-fault",
  "crates/chaoscontrol-protocol",
  "crates/chaoscontrol-replay",
  "crates/chaoscontrol-replay-evidence-core",
  "crates/chaoscontrol-sdk",
  "crates/chaoscontrol-sim-core",
  "crates/chaoscontrol-smr",
  "crates/chaoscontrol-snapshot-descriptor",
  "crates/chaoscontrol-vmm",
  "contracts/evidence/fixtures/valid",
  "contracts/persisted-debugger/generated/exact-local-v1.json",
  "dogfood-results/raft-20260506-095025/checkpoint.json",
  "Cargo.toml",
  "Cargo.lock",
  ".cargo/config.toml",
] in
# Pure-core deterministic crates verified to have zero --pure-core I/O or ambient-clock violations
# (chaoscontrol-sdk is intentionally excluded because it owns host std::fs/net/process/env + guest hypercalls).
let octet_core_paths = [
  "crates/chaoscontrol-protocol/src",
  "crates/chaoscontrol-sim-core/src",
  "crates/chaoscontrol-replay-evidence-core/src",
  "crates/chaoscontrol-wasm-exploration-core/src",
  "crates/chaoscontrol-snapshot-descriptor/src",
  "crates/chaoscontrol-smr/src",
] in
let sdk_scope_csv = P.join_csv sdk_scope_paths in
let sdk_scope_args = std.string.join " " sdk_scope_paths in
let explore_scope_csv = P.join_csv explore_scope_paths in
let explore_scope_args = std.string.join " " explore_scope_paths in
let octet_core_rule = P.join_csv (std.array.map (fun p => "%{p}:.rs") octet_core_paths) in
let octet_core_args = std.string.join " " octet_core_paths in

let shadow_env = [{ key = "LATTICE_STAGED_WORKTREE", value = "1" }] in
let shadow_scoped_env = fun scope => [
  { key = "LATTICE_CACHE_SCOPE", value = scope },
  { key = "LATTICE_STAGED_WORKTREE", value = "1" },
] in

let cargo_gate_cmd = fun gate_name scope_args body => m%"
  set -eu
  if [ -n "${LATTICE_REAL_REPO_ROOT:-}" ]; then
    case "${CARGO_TARGET_DIR:-}" in
      /*) export CARGO_TARGET_DIR ;;
      *) export CARGO_TARGET_DIR="$LATTICE_REAL_REPO_ROOT/target" ;;
    esac
  else
    if ! git diff --quiet -- %{scope_args}; then
      echo "%{gate_name}: FAIL — unstaged working-tree edits detected in gate scope:" >&2
      git diff --name-only -- %{scope_args} >&2
      echo "Stage all edits in scope (git add) or stash unstaged changes before committing to prevent partial-staging cache/receipt poisoning." >&2
      exit 1
    fi
    untracked="$(git ls-files --others --exclude-standard -- %{scope_args})"
    if [ -n "$untracked" ]; then
      echo "%{gate_name}: FAIL — untracked files detected in gate scope:" >&2
      printf '%s\n' "$untracked" >&2
      echo "Stage or remove untracked files in scope before committing so the tested tree matches the staged snapshot." >&2
      exit 1
    fi
  fi
  lock_file="$(git rev-parse --git-common-dir)/precommit-cargo.lock"
  if command -v flock >/dev/null 2>&1; then
    exec 9>"$lock_file"
    flock 9
  fi
  %{body}
  echo "%{gate_name}: PASS"
"% in

let merge_inputs = ["claim_fence", "hygiene", "sdk", "explore", "octet_guard", "mneme_check"] in

(
  {
    meta = {
      name = "chaoscontrol-pre-commit",
      description = "Diff-routed concurrent pre-commit DAG for ChaosControl (V4): Fleet Nickel Prelude v1, zero-fork in-process classify/hygiene/claim-fence builtins, staged-index shadow worktree isolation (LATTICE_STAGED_WORKTREE=1) with flock-serialized sdk/explore unit gates, pure-core Tier-0 octet-guard, and zero-write mneme-check.",
      created = "2026-12-28T00:00:00Z",
      modified = "2026-12-28T12:15:00Z",
    },
    nodes = [
      P.root_shell_node classify "classify-staged" 0 200,
      P.root_shell_node claim_fence "claim-fence-guard" 0 0,
      P.shell_node hygiene "hygiene-shield" 260 40,
      P.route_node route_sdk "route-sdk" 220 135 "run_sdk",
      P.route_node route_explore "route-explore" 220 270 "run_explore",
      P.route_node route_octet "route-octet-guard" 220 405 "run_octet_guard",
      P.route_node route_mneme "route-mneme-check" 220 540 "run_mneme_check",
      P.shell_node check_sdk "sdk-nostd-and-unit" 480 135,
      P.shell_node check_explore "explore-unit-gate" 480 270,
      P.shell_node check_octet "octet-guard" 480 405,
      P.shell_node check_mneme "mneme-check" 480 540,
      P.merge_node merge_settled "merge-pre-commit-settled" 760 200 merge_inputs,
    ],
    edges = [
      { source = classify * 10 + 1, target = hygiene * 10 },
      { source = classify * 10 + 1, target = route_sdk * 10 },
      { source = classify * 10 + 1, target = route_explore * 10 },
      { source = classify * 10 + 1, target = route_octet * 10 },
      { source = classify * 10 + 1, target = route_mneme * 10 },
      { source = route_sdk * 10 + 1, target = check_sdk * 10 },
      { source = route_explore * 10 + 1, target = check_explore * 10 },
      { source = route_octet * 10 + 1, target = check_octet * 10 },
      { source = route_mneme * 10 + 1, target = check_mneme * 10 },
      { source = claim_fence * 10 + 1, target = merge_settled * 10 + 0 },
      { source = hygiene * 10 + 1, target = merge_settled * 10 + 1 },
      { source = check_sdk * 10 + 1, target = merge_settled * 10 + 2 },
      { source = check_explore * 10 + 1, target = merge_settled * 10 + 3 },
      { source = check_octet * 10 + 1, target = merge_settled * 10 + 4 },
      { source = check_mneme * 10 + 1, target = merge_settled * 10 + 5 },
    ],
    configs = [
      P.shell_cfg_env classify 30 shadow_env (
        "lattice pre-commit classify --rule "
        ++ P.sh_quote ("sdk=" ++ sdk_scope_csv)
        ++ " --rule "
        ++ P.sh_quote ("explore=" ++ explore_scope_csv)
        ++ " --rule "
        ++ P.sh_quote ("octet_core=" ++ octet_core_rule)
        ++ " --rule 'mneme_docs=*.mneme,*.adoc' --json"
      ),
      P.shell_cfg_env claim_fence 30 shadow_env "lattice pre-commit claim-fence",
      P.shell_cfg_env hygiene 30 shadow_env
        "lattice pre-commit hygiene --ban-host-paths --ban-lock-ssh --ban-secrets --check-vault-policy --exclude-path fixtures/",
      P.cond_cfg route_sdk "run_sdk" "json_eq:/has_sdk=true",
      P.cond_cfg route_explore "run_explore" "json_eq:/has_explore=true",
      P.cond_cfg route_octet "run_octet_guard" "json_eq:/has_octet_core=true",
      P.cond_cfg route_mneme "run_mneme_check" "json_eq:/has_mneme_docs=true",
      P.shell_cfg_env check_sdk 300 (shadow_scoped_env sdk_scope_csv) (
        cargo_gate_cmd "sdk-nostd-and-unit" sdk_scope_args m%"
          cargo check --locked -j 4 -p chaoscontrol-sdk --no-default-features
          cargo test --locked -j 4 -p chaoscontrol-sdk --lib
        "%
      ),
      P.shell_cfg_env check_explore 300 (shadow_scoped_env explore_scope_csv) (
        cargo_gate_cmd "explore-unit-gate" explore_scope_args m%"
          cargo test --locked -j 4 -p chaoscontrol-explore --lib run_summary::
          cargo test --locked -j 4 -p chaoscontrol-explore --lib campaign::
        "%
      ),
      P.shell_cfg_env check_octet 60 shadow_env m%"
        set -eu
        if ! command -v cargo-octet >/dev/null 2>&1; then
          echo "octet-guard: FAIL — 'cargo-octet' binary not found on PATH" >&2
          exit 1
        fi
        SOCK="${XDG_RUNTIME_DIR:-/run/user/$(id -u)}/octet-guardd.sock"
        if [ ! -S "$SOCK" ] && [ -S "/run/user/$(id -u)/octet-guardd.sock" ]; then
          SOCK="/run/user/$(id -u)/octet-guardd.sock"
        fi
        tmp="$(mktemp -d "${TMPDIR:-/tmp}/chaoscontrol-octet.XXXXXX")"
        trap 'rm -rf "$tmp"' EXIT HUP INT TERM
        staged="$(git -c core.quotepath=false -c diff.renames=false diff --cached --name-only --no-renames --diff-filter=ACMT -- %{octet_core_args})"
        count=0
        nl="$(printf '\n_')"
        set -f
        old_ifs="$IFS"
        IFS="${nl%_}"
        for rel in $staged; do
          [ -n "$rel" ] || continue
          case "$rel" in
            *.rs)
              git show ":$rel" > "$tmp/blob.rs"
              if [ -S "$SOCK" ]; then
                cargo-octet guard "$rel" --stdin --pure-core --daemon-socket "$SOCK" --fail-on-findings < "$tmp/blob.rs"
              else
                cargo-octet guard "$rel" --stdin --pure-core --fail-on-findings < "$tmp/blob.rs"
              fi
              count=$((count + 1))
              ;;
          esac
        done
        IFS="$old_ifs"
        set +f
        echo "octet-guard: PASS ($count file(s) checked)"
      "%,
      P.shell_cfg_env check_mneme 60 shadow_env m%"
        set -eu
        if ! command -v mneme >/dev/null 2>&1; then
          echo "mneme-check: FAIL — 'mneme' binary not found on PATH" >&2
          exit 1
        fi
        tmp="$(mktemp -d "${TMPDIR:-/tmp}/chaoscontrol-mneme.XXXXXX")"
        trap 'rm -rf "$tmp"' EXIT HUP INT TERM
        staged="$(git -c core.quotepath=false -c diff.renames=false diff --cached --name-only --no-renames --diff-filter=ACMT -- '*.mneme' '*.adoc')"
        count=0
        nl="$(printf '\n_')"
        set -f
        old_ifs="$IFS"
        IFS="${nl%_}"
        for rel in $staged; do
          [ -n "$rel" ] || continue
          target="$tmp/$rel"
          mkdir -p "$(dirname "$target")"
          git show ":$rel" > "$target"
          if [ -n "${MNEME_VAULT:-}" ] && [ -d "$MNEME_VAULT" ]; then
            mneme check --strict --json --vault "$MNEME_VAULT" "$target"
          else
            mneme check --strict --json "$target"
          fi
          count=$((count + 1))
        done
        IFS="$old_ifs"
        set +f
        echo "mneme-check: PASS ($count file(s) checked)"
      "%,
      P.merge_cfg merge_settled "settled" merge_inputs,
    ],
  } | P.Workflow
)
