# Invalid fixture: network faults are not strictly ordered by `time_ns`.
let Profile = import "../../profile.ncl" in
let base = import "../valid/aspen-fleet-3node.ncl" in
(
  std.record.update "network_fault_profile" (
    std.record.update "faults" (
      std.array.reverse base.network_fault_profile.faults
    ) base.network_fault_profile
  ) base
) | Profile
