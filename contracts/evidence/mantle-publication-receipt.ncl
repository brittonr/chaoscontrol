# Human-authored release-authority publication receipt for a Mantle SpaceWasm
# bundle. Only a bundle whose remeasured manifest matches a receipt like this
# may feed evidence-bearing full-ABI runs; any other bundle is diagnostic-only.
let P = import "profile-primitives.ncl" in
let GitObject = std.contract.from_predicate (fun value =>
  std.is_string value && std.string.is_match "^[0-9a-f]{40}$" value
) in
let Blake3Hex = std.contract.from_predicate (fun value =>
  std.is_string value && std.string.is_match "^[0-9a-f]{64}$" value
) in
let TagName = std.contract.from_predicate (fun value =>
  std.is_string value && std.string.is_match "^[a-z0-9][a-z0-9._-]{0,126}[a-z0-9]$" value
) in
{
  schema | P.exact_string "chaoscontrol.mantle-publication-receipt.v1",
  release_authority | P.non_empty_string,
  mantle_repository | P.exact_string "github:OnixResearch/mantle",
  mantle_change | P.exact_string "materialize-molten-spacewasm-abi",
  mantle_revision | GitObject,
  tag | TagName,
  tag_object | GitObject,
  publication_record | P.non_empty_string,
  manifest_schema | P.exact_string "mantle-spacewasm-reference-bundle-v1",
  manifest_profile_id | P.exact_string "nasa-spacewasm-e24cf093-reference-v1",
  manifest_blake3 | Blake3Hex,
  bundle_identity_blake3 | Blake3Hex,
  cohort_identity_blake3 | Blake3Hex,
}
