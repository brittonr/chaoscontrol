# Release-authority publication of the Mantle SpaceWasm Molten ABI bundle,
# under operator decision 2 of 2026-11-29: the pushed Mantle `main` commit, the
# annotated tag on it, and the bundle identity recorded in its publication file.
let Receipt = import "../mantle-publication-receipt.ncl" in
{
  schema = "chaoscontrol.mantle-publication-receipt.v1",
  release_authority = "operator-decision-2-2026-11-29",
  mantle_repository = "github:OnixResearch/mantle",
  mantle_change = "materialize-molten-spacewasm-abi",
  mantle_revision = "9dd3f5fc10bd2777df7b6ff7b5036f35e4a7d490",
  tag = "spacewasm-molten-abi-bundle-7121cbbbc2d7",
  tag_object = "409ca25502d09edbd81ccdc7e26df0cb1f115784",
  publication_record = ".cairn/changes/materialize-molten-spacewasm-abi/evidence/publication-2026-11-29.md",
  manifest_schema = "mantle-spacewasm-reference-bundle-v1",
  manifest_profile_id = "nasa-spacewasm-e24cf093-reference-v1",
  manifest_blake3 = "d87c401c59be3c386110972e7725f75ffef308a821ceaddbbfba807a2163ec2f",
  bundle_identity_blake3 = "7121cbbbc2d77b0fea6300cfe2583e5bada46e0d1eef87f55516c016b4a63d84",
  cohort_identity_blake3 = "fb2c9e84459271828ad6840093c80af359508f47b06125f6741b14a31c9cc103",
} | Receipt
