# Invalid fixture: violates zero-Tailscale isolation (`tailscale_allowed = true`).
let Profile = import "../../profile.ncl" in
let base = import "../valid/aspen-fleet-3node.ncl" in
(
  std.record.update "network_fault_profile" (
    std.record.update "tailscale_allowed" true base.network_fault_profile
  ) base
) | Profile
