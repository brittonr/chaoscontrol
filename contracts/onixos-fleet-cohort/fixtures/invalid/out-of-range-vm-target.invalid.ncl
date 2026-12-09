# Invalid fixture: deploy disk fault window targets out-of-range VM index 3.
let Profile = import "../../profile.ncl" in
let base = import "../valid/aspen-fleet-3node.ncl" in
(
  std.record.update "deploy_disk_fault_windows" [
    std.record.update "target" 3 (std.array.at 0 base.deploy_disk_fault_windows),
    std.array.at 2 base.deploy_disk_fault_windows,
  ] base
) | Profile
