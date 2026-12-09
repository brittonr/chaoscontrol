# Invalid fixture: omits mandatory `grub-trial-rollback` assertion.
let Profile = import "../../profile.ncl" in
let base = import "../valid/aspen-fleet-3node.ncl" in
(
  std.record.update "assertions" (
    std.array.filter (fun a => a.assertion_id != "grub-trial-rollback") base.assertions
  ) base
) | Profile
