# Typed Nickel contract for a 3-node OnixOS + Iroh + Kiln + Mantle + Aspen/Molten
# deterministic hypervisor fault-injection cohort in ChaosControl.
#
# Describes pre-run cohort intent, fault profiles, and mandatory SDK assertions;
# it does not claim KVM availability, built guest artifacts, or runtime pass evidence.
let P = import "../evidence/profile-primitives.ncl" in

let NodeName = P.closed_enum ["node-a", "node-b", "node-c"] in
let ServiceName = P.closed_enum [
  "systemd",
  "iroh-fleet",
  "kiln-raft",
  "mantle-cas",
  "aspen-molten",
] in
let MandatoryServices = [
  "systemd",
  "iroh-fleet",
  "kiln-raft",
  "mantle-cas",
  "aspen-molten",
] in
let Ipv4Host = std.contract.from_predicate (fun value =>
  std.is_string value && std.string.is_match "^10\\.0\\.0\\.[1-9][0-9]*$" value
) in

let CohortNode = {
  vm_id | P.integer_between 0 2,
  name | NodeName,
  ipv4 | Ipv4Host,
  role | P.exact_string "control-plane-voter",
  services | Array ServiceName,
} in

let HypervisorConfig = {
  vcpus_per_vm | P.bounded_positive 8,
  memory_mib_per_vm | P.integer_between 256 65536,
  disk_mib_per_vm | P.integer_between 64 65536,
  progress_mode | P.closed_enum ["ExactSingleStep", "KvmDebugBoundary"],
  kernel_package | P.exact_string ".#net-vmlinux",
  explorer_package | P.exact_string ".#chaoscontrol-vmm",
  initrd_package | P.non_empty_string,
  disk_image_package | P.non_empty_string,
  seed | P.u64,
  rounds | P.positive_u64,
  branches | P.bounded_positive 4096,
  ticks | P.positive_u64,
  quantum | P.positive_u64,
  bootstrap_budget | P.positive_u64,
  mode | P.closed_enum ["fault-schedule", "input-tree", "hybrid"],
  scenario | std.contract.custom (fun label value =>
    if value == null then 'Ok value
    else std.contract.check (P.closed_enum ["network-ring", "volatile-write-ring", "degraded-io-ring"]) label value
  ),
} in

# Network fault descriptors aligned to real `chaoscontrol_fault::FaultVariant`s.
let AsymmetricPartitionFault = {
  kind | P.exact_string "asymmetric-partition",
  fault_variant | P.exact_string "NetworkDirectional",
  time_ns | P.u64,
  duration_ns | P.positive_u64,
  node | P.integer_between 0 2,
  peer | P.integer_between 0 2,
  direction | P.closed_enum ["ingress", "egress", "both"],
  disruption | P.closed_enum ["drop", "slowed", "jammed"],
  label | P.non_empty_string,
} in

let RelayKillFault = {
  kind | P.exact_string "relay-kill",
  fault_variant | P.closed_enum ["ProcessKill", "NetworkPartition"],
  time_ns | P.u64,
  duration_ns | P.positive_u64,
  relay_target | P.non_empty_string,
  direct_fallback_required | P.exact_value true,
  label | P.non_empty_string,
} in

let PacketReorderFault = {
  kind | P.exact_string "packet-reorder",
  fault_variant | P.exact_string "PacketReorder",
  time_ns | P.u64,
  target | P.integer_between 0 2,
  window_ns | P.positive_u64,
  label | P.non_empty_string,
} in

let SymmetricPartitionFault = {
  kind | P.exact_string "symmetric-partition",
  fault_variant | P.exact_string "NetworkPartition",
  time_ns | P.u64,
  side_a | Array (P.integer_between 0 2),
  side_b | Array (P.integer_between 0 2),
  label | P.non_empty_string,
} in

let NetworkFaultDescriptor = std.contract.custom (fun label value =>
  if !(std.is_record value) || !(std.record.has_field "kind" value) then 'Error {}
  else if value.kind == "asymmetric-partition" then std.contract.check AsymmetricPartitionFault label value
  else if value.kind == "relay-kill" then std.contract.check RelayKillFault label value
  else if value.kind == "packet-reorder" then std.contract.check PacketReorderFault label value
  else if value.kind == "symmetric-partition" then std.contract.check SymmetricPartitionFault label value
  else 'Error {}
) in

let NetworkFaultProfile = {
  tailscale_allowed | P.exact_value false,
  iroh_only_transport | P.exact_value true,
  relay_simulation_mode | P.closed_enum [
    "virtio-net-direct-plus-relay-vm",
    "virtio-net-direct-only",
  ],
  faults | Array NetworkFaultDescriptor,
} in

# Disk / power-cut fault windows aligned to real `chaoscontrol_fault::FaultVariant`s.
let DeployDiskFaultWindow = {
  window_id | P.identifier,
  phase | P.closed_enum [
    "onix-deploy-stage",
    "onix-deploy-switch",
    "boot-commit-trial",
    "boot-commit-finalize",
    "mantle-cas-write",
  ],
  target | P.integer_between 0 2,
  fault_variant | P.closed_enum [
    "DiskTornWrite",
    "DiskCorruption",
    "DiskFsyncLie",
    "DiskWriteError",
    "ProcessKill",
    "ProcessRestart",
  ],
  time_ns | P.u64,
  offset_bytes | P.u64,
  length_bytes | P.u32,
  label | P.non_empty_string,
} in

# Mandatory assertions aligned to real `chaoscontrol_sdk::prelude` macros.
let MandatoryAssertionIds = [
  "kiln-raft-fencing",
  "aspen-molten-raft-consensus-snapshot",
  "grub-trial-rollback",
  "zero-downtime-drain",
  "mantle-cas-blake3-corruption-rejection",
  "iroh-only-liveness",
] in

let AssertionRequirement = {
  assertion_id | P.closed_enum MandatoryAssertionIds,
  sdk_macro | P.closed_enum [
    "cc_assert_always",
    "cc_assert_sometimes",
    "cc_assert_reachable",
    "cc_assert_always_or_unreachable",
  ],
  category | P.closed_enum ["safety", "liveness"],
  required | P.exact_value true,
  description | P.non_empty_string,
} in

let Shape = {
  schema | P.exact_string "chaoscontrol.onixos-fleet-cohort-profile.v1",
  profile_id | P.identifier,
  cohort | {
    nodes | Array CohortNode,
  },
  hypervisor | HypervisorConfig,
  network_fault_profile | NetworkFaultProfile,
  deploy_disk_fault_windows | Array DeployDiskFaultWindow,
  assertions | Array AssertionRequirement,
  scope | P.exact_string "pre-run OnixOS 3-node fleet cohort intent; not KVM availability, artifact build proof, guest correctness, or release authority",
  non_claims | Array P.non_empty_string,
} in

let rec StrictlyOrderedByTime = fun index values =>
  if index + 1 >= std.array.length values then true
  else (std.array.at index values).time_ns < (std.array.at (index + 1) values).time_ns
    && StrictlyOrderedByTime (index + 1) values
in

let HasElement = fun arr target =>
  std.array.length (std.array.filter (fun item => item == target) arr) > 0
in

let NodeServicesComplete = fun node =>
  P.unique_by (fun s => s) node.services
  && std.array.all (fun req => HasElement node.services req) MandatoryServices
in

let NetworkFaultCoherent = fun fault =>
  if fault.kind == "asymmetric-partition" then fault.node != fault.peer
  else if fault.kind == "symmetric-partition" then
    std.array.length fault.side_a > 0
    && std.array.length fault.side_b > 0
    && P.unique_by (fun t => t) fault.side_a
    && P.unique_by (fun t => t) fault.side_b
    && std.array.all (fun a => !(HasElement fault.side_b a)) fault.side_a
  else true
in

let Coherent = fun value =>
  let nodes = value.cohort.nodes in
  let net_faults = value.network_fault_profile.faults in
  let disk_windows = value.deploy_disk_fault_windows in
  let assertions = value.assertions in
  let assertion_ids = std.array.map (fun a => a.assertion_id) assertions in
  let net_kinds = std.array.map (fun f => f.kind) net_faults in
  let disk_phases = std.array.map (fun w => w.phase) disk_windows in
  let claims_text = std.string.join " " value.non_claims in

  # Exactly 3 unique nodes: node-a (vm_id 0), node-b (vm_id 1), node-c (vm_id 2)
  std.array.length nodes == 3
  && P.unique_by (fun n => n.vm_id) nodes
  && P.unique_by (fun n => n.name) nodes
  && P.unique_by (fun n => n.ipv4) nodes
  && std.array.all NodeServicesComplete nodes

  # Network faults: ordered, valid targets, must include asymmetric-partition, relay-kill, packet-reorder
  && std.array.length net_faults >= 3
  && StrictlyOrderedByTime 0 net_faults
  && std.array.all NetworkFaultCoherent net_faults
  && HasElement net_kinds "asymmetric-partition"
  && HasElement net_kinds "relay-kill"
  && HasElement net_kinds "packet-reorder"

  # Deploy/disk fault windows: unique ids, ordered, must cover deploy/boot-commit and mantle-cas-write
  && std.array.length disk_windows >= 2
  && P.unique_by (fun w => w.window_id) disk_windows
  && StrictlyOrderedByTime 0 disk_windows
  && (HasElement disk_phases "onix-deploy-stage"
    || HasElement disk_phases "onix-deploy-switch"
    || HasElement disk_phases "boot-commit-trial"
    || HasElement disk_phases "boot-commit-finalize")
  && HasElement disk_phases "mantle-cas-write"

  # All 6 mandatory safety/liveness assertions present and unique
  && std.array.length assertions == 6
  && P.unique_by (fun a => a.assertion_id) assertions
  && std.array.all (fun req_id => HasElement assertion_ids req_id) MandatoryAssertionIds

  # Non-claims completeness
  && std.array.length value.non_claims >= 3
  && std.string.is_match "artifact" claims_text
  && std.string.is_match "authority" claims_text
in

std.contract.custom (fun label value =>
  std.contract.check Shape label value
  |> match {
    'Ok checked => if Coherent checked then 'Ok checked else 'Error {},
    'Error error => 'Error error,
  }
)
