# OnixResearch/chaoscontrol diff-routed concurrent pre-commit verification DAG (Lattice V3).
#
# Auto-discovered and executed by `lattice pre-commit` (with Step-1 in-process workflow
# simulation/planning, per-subtree content-addressed caching via `LATTICE_CACHE_SCOPE`,
# and tree-attested receipts under `<git-dir>/lattice-precommit-store/receipts/`).
#
# Validate:  lattice import --check workflows/pre-commit.ncl
# Lint:      lattice lint --strict workflows/pre-commit.ncl
# Simulate:  lattice sim --all-branches workflows/pre-commit.ncl
let Port = { id | Number, label | String, type_tag | String } in
let Node = {
  id | Number,
  label | String,
  x | Number,
  y | Number,
  input_ports | Array Port,
  output_ports | Array Port,
} in
let Edge = { source | Number, target | Number } in
let EnvVar = { key | String, value | String } in
let SecretEnvVar = {
  name | String,
  provider | String,
  key | String,
  field | Array String,
} in
let ConditionBranch = { label | String, predicate | String } in
let NodeConfig = {
  node_id | Number,
  kind | String,
  command | String,
  cwd | Array String,
  env | Array EnvVar,
  secret_env | Array SecretEnvVar,
  http_method | String,
  url | String,
  headers | Array EnvVar,
  body | Array String,
  file_operation | String,
  file_path | String,
  file_content | Array String,
  overwrite | Bool,
  allowed_roots | Array String,
  timeout_secs | Number,
  pipe_stdin | Bool,
  condition_branches | Array ConditionBranch | default = [],
  merge_policy | String | default = "",
  merge_required_inputs | Array String | default = [],
} in
let Meta = {
  name | String,
  description | String,
  created | String,
  modified | String,
} in
let Workflow = {
  meta | Meta,
  nodes | Array Node,
  edges | Array Edge,
  configs | Array NodeConfig,
} in

let shell_node = fun nid node_label px py => {
  id = nid,
  label = node_label,
  x = px,
  y = py,
  input_ports = [
    { id = nid * 10, label = "stdin", type_tag = "string" },
  ],
  output_ports = [
    { id = nid * 10 + 1, label = "stdout", type_tag = "string" },
    { id = nid * 10 + 2, label = "stderr", type_tag = "string" },
    { id = nid * 10 + 3, label = "exit", type_tag = "exitcode" },
  ],
} in

let root_shell_node = fun nid node_label px py => {
  id = nid,
  label = node_label,
  x = px,
  y = py,
  input_ports = [],
  output_ports = [
    { id = nid * 10 + 1, label = "stdout", type_tag = "string" },
    { id = nid * 10 + 2, label = "stderr", type_tag = "string" },
    { id = nid * 10 + 3, label = "exit", type_tag = "exitcode" },
  ],
} in

let route_node = fun nid node_label px py branch_label => {
  id = nid,
  label = node_label,
  x = px,
  y = py,
  input_ports = [
    { id = nid * 10, label = "value", type_tag = "string" },
  ],
  output_ports = [
    { id = nid * 10 + 1, label = branch_label, type_tag = "string" },
  ],
} in

let shell_config = fun nid timeout node_env cmd => {
  node_id = nid,
  kind = "shell",
  command = cmd,
  cwd = [],
  env = node_env,
  secret_env = [],
  http_method = "",
  url = "",
  headers = [],
  body = [],
  file_operation = "",
  file_path = "",
  file_content = [],
  overwrite = false,
  allowed_roots = [],
  timeout_secs = timeout,
  pipe_stdin = false,
  condition_branches = [],
  merge_policy = "",
  merge_required_inputs = [],
} in

let route_config = fun nid branch_label pred => {
  node_id = nid,
  kind = "condition",
  command = "",
  cwd = [],
  env = [],
  secret_env = [],
  http_method = "",
  url = "",
  headers = [],
  body = [],
  file_operation = "",
  file_path = "",
  file_content = [],
  overwrite = false,
  allowed_roots = [],
  timeout_secs = 0,
  pipe_stdin = false,
  condition_branches = [
    { label = branch_label, predicate = pred },
  ],
  merge_policy = "",
  merge_required_inputs = [],
} in

let classify = 1 in
let hygiene = 2 in
let route_sdk = 3 in
let route_explore = 4 in
let route_octet = 5 in
let route_mneme = 6 in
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
let sdk_scope_csv = std.string.join "," sdk_scope_paths in
let sdk_scope_args = std.string.join " " sdk_scope_paths in
let explore_scope_csv = std.string.join "," explore_scope_paths in
let explore_scope_args = std.string.join " " explore_scope_paths in
let octet_core_rule =
  std.string.join "," (std.array.map (fun p => "%{p}:.rs") octet_core_paths) in
let octet_core_args = std.string.join " " octet_core_paths in

(
  {
    meta = {
      name = "chaoscontrol-pre-commit",
      description = "Diff-routed concurrent pre-commit DAG for ChaosControl (V3): native staged classifier with full transitive crate closures, hygiene shield (host paths, Cargo.lock SSH URLs, secrets, offline vault policy), pure-core Tier-0 octet-guard, zero-write mneme-check on staged .mneme/.adoc docs, and clean-worktree guarded flock-serialized sdk/explore unit gates with per-subtree caching.",
      created = "2026-12-28T00:00:00Z",
      modified = "2026-12-28T06:15:00Z",
    },
    nodes = [
      root_shell_node classify "classify-staged" 0 200,
      shell_node hygiene "hygiene-shield" 260 0,
      route_node route_sdk "route-sdk" 220 135 "run_sdk",
      route_node route_explore "route-explore" 220 270 "run_explore",
      route_node route_octet "route-octet-guard" 220 405 "run_octet_guard",
      route_node route_mneme "route-mneme-check" 220 540 "run_mneme_check",
      shell_node check_sdk "sdk-nostd-and-unit" 480 135,
      shell_node check_explore "explore-unit-gate" 480 270,
      shell_node check_octet "octet-guard" 480 405,
      shell_node check_mneme "mneme-check" 480 540,
      {
        id = merge_settled,
        label = "merge-pre-commit-settled",
        x = 760,
        y = 200,
        input_ports = [
          { id = 200, label = "hygiene", type_tag = "string" },
          { id = 201, label = "sdk", type_tag = "string" },
          { id = 202, label = "explore", type_tag = "string" },
          { id = 203, label = "octet_guard", type_tag = "string" },
          { id = 204, label = "mneme_check", type_tag = "string" },
        ],
        output_ports = [
          { id = 209, label = "merged", type_tag = "string" },
        ],
      },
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
      { source = hygiene * 10 + 1, target = 200 },
      { source = check_sdk * 10 + 1, target = 201 },
      { source = check_explore * 10 + 1, target = 202 },
      { source = check_octet * 10 + 1, target = 203 },
      { source = check_mneme * 10 + 1, target = 204 },
    ],
    configs = [
      shell_config classify 30 [] m%"
        set -eu
        lattice pre-commit classify \
          --rule sdk=%{sdk_scope_csv} \
          --rule explore=%{explore_scope_csv} \
          --rule octet_core=%{octet_core_rule} \
          --rule 'mneme_docs=*.mneme,*.adoc' \
          --json
      "%,
      shell_config hygiene 30 [] m%"
        set -eu
        lattice pre-commit hygiene \
          --ban-host-paths \
          --ban-lock-ssh \
          --ban-secrets \
          --check-vault-policy \
          --exclude-path fixtures/
      "%,
      route_config route_sdk "run_sdk" "json_eq:/has_sdk=true",
      route_config route_explore "run_explore" "json_eq:/has_explore=true",
      route_config route_octet "run_octet_guard" "json_eq:/has_octet_core=true",
      route_config route_mneme "run_mneme_check" "json_eq:/has_mneme_docs=true",
      shell_config check_sdk 300 [
        { key = "LATTICE_CACHE_SCOPE", value = sdk_scope_csv },
      ] m%"
        set -eu
        if ! git diff --quiet -- %{sdk_scope_args}; then
          echo "sdk-nostd-and-unit: FAIL — unstaged working-tree edits detected in gate scope:" >&2
          git diff --name-only -- %{sdk_scope_args} >&2
          echo "Stage all edits in scope (git add) or stash unstaged changes before committing to prevent partial-staging cache/receipt poisoning." >&2
          exit 1
        fi
        untracked="$(git ls-files --others --exclude-standard -- %{sdk_scope_args})"
        if [ -n "$untracked" ]; then
          echo "sdk-nostd-and-unit: FAIL — untracked files detected in gate scope:" >&2
          printf '%s\n' "$untracked" >&2
          echo "Stage or remove untracked files in scope before committing so the tested tree matches the staged snapshot." >&2
          exit 1
        fi
        lock_file="$(git rev-parse --git-common-dir)/precommit-cargo.lock"
        if command -v flock >/dev/null 2>&1; then
          exec 9>"$lock_file"
          flock 9
        fi
        cargo check --locked -j 4 -p chaoscontrol-sdk --no-default-features
        cargo test --locked -j 4 -p chaoscontrol-sdk --lib
        echo "sdk-nostd-and-unit: PASS"
      "%,
      shell_config check_explore 300 [
        { key = "LATTICE_CACHE_SCOPE", value = explore_scope_csv },
      ] m%"
        set -eu
        if ! git diff --quiet -- %{explore_scope_args}; then
          echo "explore-unit-gate: FAIL — unstaged working-tree edits detected in gate scope:" >&2
          git diff --name-only -- %{explore_scope_args} >&2
          echo "Stage all edits in scope (git add) or stash unstaged changes before committing to prevent partial-staging cache/receipt poisoning." >&2
          exit 1
        fi
        untracked="$(git ls-files --others --exclude-standard -- %{explore_scope_args})"
        if [ -n "$untracked" ]; then
          echo "explore-unit-gate: FAIL — untracked files detected in gate scope:" >&2
          printf '%s\n' "$untracked" >&2
          echo "Stage or remove untracked files in scope before committing so the tested tree matches the staged snapshot." >&2
          exit 1
        fi
        lock_file="$(git rev-parse --git-common-dir)/precommit-cargo.lock"
        if command -v flock >/dev/null 2>&1; then
          exec 9>"$lock_file"
          flock 9
        fi
        cargo test --locked -j 4 -p chaoscontrol-explore --lib run_summary::
        cargo test --locked -j 4 -p chaoscontrol-explore --lib campaign::
        echo "explore-unit-gate: PASS"
      "%,
      shell_config check_octet 60 [] m%"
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
      shell_config check_mneme 60 [] m%"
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
      {
        node_id = merge_settled,
        kind = "merge",
        command = "",
        cwd = [],
        env = [],
        secret_env = [],
        http_method = "",
        url = "",
        headers = [],
        body = [],
        file_operation = "",
        file_path = "",
        file_content = [],
        overwrite = false,
        allowed_roots = [],
        timeout_secs = 0,
        pipe_stdin = false,
        condition_branches = [],
        merge_policy = "settled",
        merge_required_inputs = [
          "hygiene",
          "sdk",
          "explore",
          "octet_guard",
          "mneme_check",
        ],
      },
    ],
  } | Workflow
)
