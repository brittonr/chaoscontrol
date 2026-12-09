# Invalid fixture: only 2 cohort nodes instead of the mandatory 3-node quorum.
let Profile = import "../../profile.ncl" in
let base = import "../valid/aspen-fleet-3node.ncl" in
(
  std.record.update "cohort" {
    nodes = std.array.slice 0 2 base.cohort.nodes,
  } base
) | Profile
