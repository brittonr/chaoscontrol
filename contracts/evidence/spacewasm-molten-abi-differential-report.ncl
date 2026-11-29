# Review-boundary contract for the Rust-emitted per-case report of
# `spacewasm-molten-abi-differential PROBE MODULE INPUT REPORT`. Records are
# closed: a report cannot add a correctness, equivalence or release claim.
# Usage: (import "report.json") | (import "spacewasm-molten-abi-differential-report.ncl")
let P = import "profile-primitives.ncl" in
let Blake3Hex = std.contract.from_predicate (fun value =>
  std.is_string value && std.string.is_match "^[0-9a-f]{64}$" value
) in
let LowerHex = std.contract.from_predicate (fun value =>
  std.is_string value && std.string.is_match "^([0-9a-f]{2})*$" value
) in
let Nullable = fun contract => std.contract.custom (fun label value =>
  if value == null then 'Ok value else std.contract.check contract label value
) in
let Outcome = P.closed_enum [
  "completed",
  "invalid-input-pointer",
  "invalid-output-pointer",
  "memory-limit",
  "stack-limit",
  "fuel-exhausted",
  "trap",
  "invalid-output",
] in
let TrapClass = P.closed_enum [
  "unreachable",
  "divide-by-zero",
  "integer-overflow",
  "invalid-conversion-to-integer",
  "memory-out-of-bounds",
  "table-out-of-bounds",
  "indirect-call-null",
  "bad-signature",
] in
let RowShape = {
  outcome | Outcome,
  trap_class | Nullable TrapClass,
  output_hex | LowerHex,
  hostcalls
    | Array {
      name | P.closed_enum ["assert", "send"],
      request_blake3 | Blake3Hex,
      reply_blake3 | Blake3Hex,
    },
  globals
    | Array {
      "type" | P.closed_enum ["i32", "i64", "f32", "f64"],
      bits | LowerHex,
    },
  memory_blake3 | Blake3Hex,
} in
# A trap names exactly one closed class; any other outcome names none.
let Row = std.contract.custom (fun label value =>
  std.contract.check RowShape label value
  |> match {
    'Ok row => if (row.outcome == "trap") == (row.trap_class != null) then 'Ok row else 'Error {},
    'Error error => 'Error error,
  }
) in
let Mode = {
  row | Row,
  fuel | {
    slice_fuel | P.u64,
    segments | P.u64,
    fuel_boundaries | P.u64,
    fuel_granted | P.u64,
    invocations | P.u64,
  },
} in
let RequiredNonClaims = std.contract.from_predicate (fun value =>
  std.array.all (fun claim => std.array.elem claim value) [
    "not-spacewasm-correctness",
    "not-spacewasm-wasmtime-equivalence",
    "not-memory-safety",
    "not-webassembly-conformance",
    "not-molten-runtime-correctness",
    "not-flight-qualification",
    "not-sandbox-effectiveness",
    "not-production-readiness",
    "not-release-eligibility",
    "not-vm-replay",
    "not-assertion-readiness",
    "not-cross-engine-fuel-equivalence",
    "not-bundle-publication",
    "not-hostcall-effect-semantics",
  ]
) in
let Shape = {
  schema | P.exact_string "chaoscontrol.spacewasm-molten-abi-differential.v1",
  evidence_class | P.exact_string "full-molten-abi-runtime-agreement",
  verdict | P.closed_enum ["match", "divergence"],
  profile | P.exact_string "spacewasm-molten-abi-pilot",
  full_abi_profile_id | P.identifier,
  wasm_feature_profile | P.exact_string "wasm1",
  spacewasm_revision | P.exact_string "e24cf09355a90497148eb5029fdb8e3400bd63e3",
  source_archive_blake3
    | P.exact_string "0db57636fb83a8c47f0c55601236cab648dd5edfdd2567cae0619aa74b8c4da3",
  wasmtime_version | P.exact_string "49.0.5",
  hostcall_model
    | P.exact_value {
      name = "molten-fixed-true-reply.v1",
      reply_hex = "81",
      reply_offset = 4096,
      maximum_calls = 64,
    },
  bounds
    | P.exact_value {
      module_bytes = 65536,
      input_bytes = 64512,
      report_bytes = 1048576,
      process_seconds = 30,
      reference_fuel = 100000,
      segment_fuel = 1,
      uninterrupted_slice_fuel = 1000,
      memory_bytes = 65536,
      hostcalls = 64,
      reference_stack_bytes = 65536,
      segments = 100008,
    },
  module_blake3 | Blake3Hex,
  input_blake3 | Blake3Hex,
  probe_blake3 | Blake3Hex,
  reference | Row,
  reference_fuel_consumed | P.u64,
  interpreter | { uninterrupted | Mode, segmented | Mode, streamed | Mode },
  divergence
    | Nullable {
      mode | Nullable (P.closed_enum ["uninterrupted", "segmented", "streamed"]),
      detail | P.non_empty_string,
    },
  non_claims | RequiredNonClaims,
} in
# A match requires identical rows in every mode and no recorded divergence.
let Agreeing = fun report =>
  report.verdict != "match"
  || (
    report.divergence == null
    && report.interpreter.uninterrupted.row == report.reference
    && report.interpreter.segmented.row == report.reference
    && report.interpreter.streamed.row == report.reference
  )
in
std.contract.custom (fun label value =>
  std.contract.check Shape label value
  |> match {
    'Ok checked => if Agreeing checked then 'Ok checked else 'Error {},
    'Error error => 'Error error,
  }
)
