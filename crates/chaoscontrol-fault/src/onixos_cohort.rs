//! Typed OnixOS 3-node fleet cohort profile validation and deterministic
//! lowering into ChaosControl's [`FaultSchedule`] and [`Fault`] types.
//!
//! Matches the Nickel contract `contracts/onixos-fleet-cohort/profile.ncl`
//! (`chaoscontrol.onixos-fleet-cohort-profile.v1`).

use std::collections::BTreeSet;
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::faults::Fault;
use crate::mechanisms::{NetworkDirection, NetworkDisruption};
use crate::schedule::{FaultSchedule, ScheduledFault};

/// Schema identifier for exported OnixOS 3-node fleet cohort profiles.
pub const ONIXOS_FLEET_COHORT_PROFILE_SCHEMA: &str = "chaoscontrol.onixos-fleet-cohort-profile.v1";

/// Required scope declaration matching `contracts/onixos-fleet-cohort/profile.ncl`.
pub const ONIXOS_FLEET_COHORT_SCOPE: &str = "pre-run OnixOS 3-node fleet cohort intent; not KVM availability, artifact build proof, guest correctness, or release authority";

/// Fixed quorum size for the 3-node OnixOS fleet cohort.
pub const COHORT_NODE_COUNT: usize = 3;

/// Virtual VM slot reserved for the virtualized Iroh relay process when
/// lowering `relay-kill` faults alongside the 3 control-plane voters (`0..=2`).
pub const VIRTUAL_RELAY_VM_ID: usize = COHORT_NODE_COUNT;

/// Default bounded queue depth when lowering a `jammed` directional fault.
const DEFAULT_JAMMED_QUEUE_LIMIT: u32 = 16;

const MAX_IDENTIFIER_BYTES: usize = 128;
const MAX_VCPUS_PER_VM: u64 = 8;
const MIN_MEMORY_MIB_PER_VM: u64 = 256;
const MAX_MEMORY_MIB_PER_VM: u64 = 65_536;
const MIN_DISK_MIB_PER_VM: u64 = 64;
const MAX_DISK_MIB_PER_VM: u64 = 65_536;
const MAX_BRANCHES: u64 = 4_096;

const MANDATORY_SERVICES: [&str; 5] = [
    "systemd",
    "iroh-fleet",
    "kiln-raft",
    "mantle-cas",
    "aspen-molten",
];

const VALID_NODE_NAMES: [&str; 3] = ["node-a", "node-b", "node-c"];

/// Canonical assertion ID: Kiln Raft lease fencing under partitions.
pub const ASSERTION_KILN_RAFT_FENCING: &str = "kiln-raft-fencing";
/// Canonical assertion ID: Aspen/Molten Raft log agreement and snapshot integrity.
pub const ASSERTION_ASPEN_MOLTEN_RAFT_CONSENSUS_SNAPSHOT: &str =
    "aspen-molten-raft-consensus-snapshot";
/// Canonical assertion ID: GRUB trial boot rollback on power-cut before boot-commit.
pub const ASSERTION_GRUB_TRIAL_ROLLBACK: &str = "grub-trial-rollback";
/// Canonical assertion ID: zero-downtime rolling node drain.
pub const ASSERTION_ZERO_DOWNTIME_DRAIN: &str = "zero-downtime-drain";
/// Canonical assertion ID: Mantle CAS BLAKE3 corruption rejection.
pub const ASSERTION_MANTLE_CAS_BLAKE3_CORRUPTION_REJECTION: &str =
    "mantle-cas-blake3-corruption-rejection";
/// Canonical assertion ID: 3-node Iroh-only liveness with zero Tailscale fallback.
pub const ASSERTION_IROH_ONLY_LIVENESS: &str = "iroh-only-liveness";

/// Complete set of the 6 canonical OnixOS fleet cohort assertion IDs.
pub const CANONICAL_COHORT_ASSERTION_IDS: [&str; 6] = [
    ASSERTION_KILN_RAFT_FENCING,
    ASSERTION_ASPEN_MOLTEN_RAFT_CONSENSUS_SNAPSHOT,
    ASSERTION_GRUB_TRIAL_ROLLBACK,
    ASSERTION_ZERO_DOWNTIME_DRAIN,
    ASSERTION_MANTLE_CAS_BLAKE3_CORRUPTION_REJECTION,
    ASSERTION_IROH_ONLY_LIVENESS,
];

/// Fail-closed validation and lowering errors for [`OnixosFleetCohortProfile`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CohortProfileError {
    JsonParse(String),
    InvalidSchema(String),
    InvalidProfileId(String),
    InvalidScope(String),
    InvalidNodeCount { expected: usize, actual: usize },
    InvalidNode(String),
    InvalidHypervisorConfig(String),
    TailscaleForbidden,
    IrohOnlyRequired,
    InvalidRelaySimulationMode(String),
    InsufficientNetworkFaults { min: usize, actual: usize },
    UnorderedNetworkFaults { index: usize, previous_ns: u64, current_ns: u64 },
    MissingRequiredNetworkFaultKind(&'static str),
    InvalidNetworkFault(String),
    OutOfRangeVmTarget { field: &'static str, target: u64, max_exclusive: usize },
    TimeOverflow { time_ns: u64, duration_ns: u64 },
    InsufficientDiskFaultWindows { min: usize, actual: usize },
    DuplicateDiskWindowId(String),
    UnorderedDiskFaultWindows { index: usize, previous_ns: u64, current_ns: u64 },
    MissingRequiredDiskPhase(&'static str),
    InvalidDiskFaultWindow(String),
    InvalidAssertionCount { expected: usize, actual: usize },
    DuplicateAssertionId(String),
    MissingCanonicalAssertion(&'static str),
    InvalidAssertion(String),
    InvalidNonClaims(String),
}

impl fmt::Display for CohortProfileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::JsonParse(msg) => write!(f, "cohort profile JSON parse error: {msg}"),
            Self::InvalidSchema(s) => write!(
                f,
                "invalid cohort profile schema '{s}', expected '{ONIXOS_FLEET_COHORT_PROFILE_SCHEMA}'"
            ),
            Self::InvalidProfileId(id) => write!(f, "invalid cohort profile_id '{id}'"),
            Self::InvalidScope(scope) => write!(f, "invalid cohort profile scope '{scope}'"),
            Self::InvalidNodeCount { expected, actual } => {
                write!(f, "cohort must have exactly {expected} nodes, got {actual}")
            }
            Self::InvalidNode(msg) => write!(f, "invalid cohort node: {msg}"),
            Self::InvalidHypervisorConfig(msg) => write!(f, "invalid hypervisor config: {msg}"),
            Self::TailscaleForbidden => {
                write!(f, "tailscale_allowed must be false for Iroh-only cohort")
            }
            Self::IrohOnlyRequired => {
                write!(f, "iroh_only_transport must be true for OnixOS fleet cohort")
            }
            Self::InvalidRelaySimulationMode(mode) => {
                write!(f, "unsupported relay_simulation_mode '{mode}'")
            }
            Self::InsufficientNetworkFaults { min, actual } => {
                write!(f, "network_fault_profile requires at least {min} faults, got {actual}")
            }
            Self::UnorderedNetworkFaults {
                index,
                previous_ns,
                current_ns,
            } => write!(
                f,
                "network fault at index {index} ({current_ns}ns) is not strictly after previous ({previous_ns}ns)"
            ),
            Self::MissingRequiredNetworkFaultKind(kind) => {
                write!(f, "network_fault_profile is missing required fault kind '{kind}'")
            }
            Self::InvalidNetworkFault(msg) => write!(f, "invalid network fault: {msg}"),
            Self::OutOfRangeVmTarget {
                field,
                target,
                max_exclusive,
            } => write!(
                f,
                "VM target {field}={target} is out of range (must be < {max_exclusive})"
            ),
            Self::TimeOverflow {
                time_ns,
                duration_ns,
            } => write!(
                f,
                "fault window time_ns ({time_ns}) + duration_ns ({duration_ns}) overflows u64"
            ),
            Self::InsufficientDiskFaultWindows { min, actual } => {
                write!(f, "deploy_disk_fault_windows requires at least {min} entries, got {actual}")
            }
            Self::DuplicateDiskWindowId(id) => write!(f, "duplicate deploy disk window_id '{id}'"),
            Self::UnorderedDiskFaultWindows {
                index,
                previous_ns,
                current_ns,
            } => write!(
                f,
                "disk fault window at index {index} ({current_ns}ns) is not strictly after previous ({previous_ns}ns)"
            ),
            Self::MissingRequiredDiskPhase(phase) => {
                write!(f, "deploy_disk_fault_windows is missing required phase '{phase}'")
            }
            Self::InvalidDiskFaultWindow(msg) => write!(f, "invalid deploy disk fault window: {msg}"),
            Self::InvalidAssertionCount { expected, actual } => {
                write!(f, "cohort must declare exactly {expected} assertions, got {actual}")
            }
            Self::DuplicateAssertionId(id) => write!(f, "duplicate assertion_id '{id}'"),
            Self::MissingCanonicalAssertion(id) => {
                write!(f, "missing mandatory canonical assertion '{id}'")
            }
            Self::InvalidAssertion(msg) => write!(f, "invalid assertion requirement: {msg}"),
            Self::InvalidNonClaims(msg) => write!(f, "invalid non_claims: {msg}"),
        }
    }
}

impl std::error::Error for CohortProfileError {}

/// Top-level typed profile matching `chaoscontrol.onixos-fleet-cohort-profile.v1`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OnixosFleetCohortProfile {
    pub schema: String,
    pub profile_id: String,
    pub cohort: CohortTopology,
    pub hypervisor: CohortHypervisorConfig,
    pub network_fault_profile: NetworkFaultProfile,
    pub deploy_disk_fault_windows: Vec<DeployDiskFaultWindow>,
    pub assertions: Vec<AssertionRequirement>,
    pub scope: String,
    pub non_claims: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CohortTopology {
    pub nodes: Vec<CohortNode>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CohortNode {
    pub vm_id: u64,
    pub name: String,
    pub ipv4: String,
    pub role: String,
    pub services: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CohortHypervisorConfig {
    pub vcpus_per_vm: u64,
    pub memory_mib_per_vm: u64,
    pub disk_mib_per_vm: u64,
    pub progress_mode: String,
    pub kernel_package: String,
    pub explorer_package: String,
    pub initrd_package: String,
    pub disk_image_package: String,
    pub seed: u64,
    pub rounds: u64,
    pub branches: u64,
    pub ticks: u64,
    pub quantum: u64,
    pub bootstrap_budget: u64,
    pub mode: String,
    pub scenario: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NetworkFaultProfile {
    pub tailscale_allowed: bool,
    pub iroh_only_transport: bool,
    pub relay_simulation_mode: String,
    pub faults: Vec<NetworkFaultDescriptor>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AsymmetricDirection {
    Ingress,
    Egress,
    Both,
}

impl AsymmetricDirection {
    const fn to_network_direction(self) -> NetworkDirection {
        match self {
            Self::Ingress => NetworkDirection::Inbound,
            Self::Egress => NetworkDirection::Outbound,
            Self::Both => NetworkDirection::Both,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AsymmetricDisruption {
    Drop,
    Slowed,
    Jammed,
}

impl AsymmetricDisruption {
    const fn to_network_disruption(self, duration_ns: u64) -> (NetworkDisruption, u64, u32) {
        match self {
            Self::Drop => (NetworkDisruption::Stopped, 0, 0),
            Self::Slowed => (NetworkDisruption::Slowed, duration_ns, 0),
            Self::Jammed => (
                NetworkDisruption::Jammed,
                duration_ns,
                DEFAULT_JAMMED_QUEUE_LIMIT,
            ),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RelayKillFaultVariant {
    ProcessKill,
    NetworkPartition,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum NetworkFaultDescriptor {
    AsymmetricPartition {
        fault_variant: String,
        time_ns: u64,
        duration_ns: u64,
        node: u64,
        peer: u64,
        direction: AsymmetricDirection,
        disruption: AsymmetricDisruption,
        label: String,
    },
    RelayKill {
        fault_variant: RelayKillFaultVariant,
        time_ns: u64,
        duration_ns: u64,
        relay_target: String,
        direct_fallback_required: bool,
        label: String,
    },
    PacketReorder {
        fault_variant: String,
        time_ns: u64,
        target: u64,
        window_ns: u64,
        label: String,
    },
    SymmetricPartition {
        fault_variant: String,
        time_ns: u64,
        side_a: Vec<u64>,
        side_b: Vec<u64>,
        label: String,
    },
}

impl NetworkFaultDescriptor {
    pub const fn time_ns(&self) -> u64 {
        match self {
            Self::AsymmetricPartition { time_ns, .. }
            | Self::RelayKill { time_ns, .. }
            | Self::PacketReorder { time_ns, .. }
            | Self::SymmetricPartition { time_ns, .. } => *time_ns,
        }
    }

    pub const fn kind_name(&self) -> &'static str {
        match self {
            Self::AsymmetricPartition { .. } => "asymmetric-partition",
            Self::RelayKill { .. } => "relay-kill",
            Self::PacketReorder { .. } => "packet-reorder",
            Self::SymmetricPartition { .. } => "symmetric-partition",
        }
    }

    fn validate(&self) -> Result<(), CohortProfileError> {
        match self {
            Self::AsymmetricPartition {
                fault_variant,
                time_ns,
                duration_ns,
                node,
                peer,
                label,
                ..
            } => {
                if fault_variant != "NetworkDirectional" {
                    return Err(CohortProfileError::InvalidNetworkFault(format!(
                        "asymmetric-partition requires fault_variant NetworkDirectional, got '{fault_variant}'"
                    )));
                }
                if *duration_ns == 0 {
                    return Err(CohortProfileError::InvalidNetworkFault(
                        "asymmetric-partition duration_ns must be > 0".to_string(),
                    ));
                }
                checked_end_time(*time_ns, *duration_ns)?;
                validate_cohort_vm_target("node", *node)?;
                validate_cohort_vm_target("peer", *peer)?;
                if node == peer {
                    return Err(CohortProfileError::InvalidNetworkFault(format!(
                        "asymmetric-partition node ({node}) and peer ({peer}) must differ"
                    )));
                }
                if label.is_empty() {
                    return Err(CohortProfileError::InvalidNetworkFault(
                        "asymmetric-partition label must be non-empty".to_string(),
                    ));
                }
            }
            Self::RelayKill {
                time_ns,
                duration_ns,
                relay_target,
                direct_fallback_required,
                label,
                ..
            } => {
                if *duration_ns == 0 {
                    return Err(CohortProfileError::InvalidNetworkFault(
                        "relay-kill duration_ns must be > 0".to_string(),
                    ));
                }
                checked_end_time(*time_ns, *duration_ns)?;
                if relay_target.is_empty() {
                    return Err(CohortProfileError::InvalidNetworkFault(
                        "relay-kill relay_target must be non-empty".to_string(),
                    ));
                }
                if !*direct_fallback_required {
                    return Err(CohortProfileError::InvalidNetworkFault(
                        "relay-kill direct_fallback_required must be true".to_string(),
                    ));
                }
                if label.is_empty() {
                    return Err(CohortProfileError::InvalidNetworkFault(
                        "relay-kill label must be non-empty".to_string(),
                    ));
                }
            }
            Self::PacketReorder {
                fault_variant,
                target,
                window_ns,
                label,
                ..
            } => {
                if fault_variant != "PacketReorder" {
                    return Err(CohortProfileError::InvalidNetworkFault(format!(
                        "packet-reorder requires fault_variant PacketReorder, got '{fault_variant}'"
                    )));
                }
                validate_cohort_vm_target("target", *target)?;
                if *window_ns == 0 {
                    return Err(CohortProfileError::InvalidNetworkFault(
                        "packet-reorder window_ns must be > 0".to_string(),
                    ));
                }
                if label.is_empty() {
                    return Err(CohortProfileError::InvalidNetworkFault(
                        "packet-reorder label must be non-empty".to_string(),
                    ));
                }
            }
            Self::SymmetricPartition {
                fault_variant,
                side_a,
                side_b,
                label,
                ..
            } => {
                if fault_variant != "NetworkPartition" {
                    return Err(CohortProfileError::InvalidNetworkFault(format!(
                        "symmetric-partition requires fault_variant NetworkPartition, got '{fault_variant}'"
                    )));
                }
                if side_a.is_empty() || side_b.is_empty() {
                    return Err(CohortProfileError::InvalidNetworkFault(
                        "symmetric-partition sides must be non-empty".to_string(),
                    ));
                }
                let set_a: BTreeSet<u64> = side_a.iter().copied().collect();
                let set_b: BTreeSet<u64> = side_b.iter().copied().collect();
                if set_a.len() != side_a.len() || set_b.len() != side_b.len() {
                    return Err(CohortProfileError::InvalidNetworkFault(
                        "symmetric-partition sides must not contain duplicates".to_string(),
                    ));
                }
                if !set_a.is_disjoint(&set_b) {
                    return Err(CohortProfileError::InvalidNetworkFault(
                        "symmetric-partition side_a and side_b must be disjoint".to_string(),
                    ));
                }
                for &vm in side_a {
                    validate_cohort_vm_target("side_a", vm)?;
                }
                for &vm in side_b {
                    validate_cohort_vm_target("side_b", vm)?;
                }
                if label.is_empty() {
                    return Err(CohortProfileError::InvalidNetworkFault(
                        "symmetric-partition label must be non-empty".to_string(),
                    ));
                }
            }
        }
        Ok(())
    }

    fn lower_into(&self, schedule: &mut FaultSchedule) -> Result<(), CohortProfileError> {
        match self {
            Self::AsymmetricPartition {
                time_ns,
                duration_ns,
                node,
                peer,
                direction,
                disruption,
                label,
                ..
            } => {
                let node_idx = vm_index("node", *node)?;
                let peer_idx = vm_index("peer", *peer)?;
                let heal_time_ns = checked_end_time(*time_ns, *duration_ns)?;
                let (disruption_mode, delay_ns, queue_limit) =
                    disruption.to_network_disruption(*duration_ns);
                schedule.add(
                    ScheduledFault::new(
                        *time_ns,
                        Fault::NetworkDirectional {
                            node: node_idx,
                            peer: peer_idx,
                            direction: direction.to_network_direction(),
                            disruption: disruption_mode,
                            delay_ns,
                            queue_limit,
                        },
                    )
                    .with_label(label.clone()),
                );
                schedule.add(
                    ScheduledFault::new(
                        heal_time_ns,
                        Fault::NetworkDirectionalHeal {
                            node: node_idx,
                            peer: peer_idx,
                        },
                    )
                    .with_label(format!("heal: {label}")),
                );
            }
            Self::RelayKill {
                fault_variant,
                time_ns,
                duration_ns,
                relay_target,
                label,
                ..
            } => {
                let recover_time_ns = checked_end_time(*time_ns, *duration_ns)?;
                match fault_variant {
                    RelayKillFaultVariant::ProcessKill => {
                        schedule.add(
                            ScheduledFault::new(
                                *time_ns,
                                Fault::ProcessKill {
                                    target: VIRTUAL_RELAY_VM_ID,
                                },
                            )
                            .with_label(format!("[relay:{relay_target}] {label}")),
                        );
                        schedule.add(
                            ScheduledFault::new(
                                recover_time_ns,
                                Fault::ProcessRestart {
                                    target: VIRTUAL_RELAY_VM_ID,
                                },
                            )
                            .with_label(format!("[relay:{relay_target}:restart] {label}")),
                        );
                    }
                    RelayKillFaultVariant::NetworkPartition => {
                        schedule.add(
                            ScheduledFault::new(
                                *time_ns,
                                Fault::NetworkPartition {
                                    side_a: vec![0, 1, 2],
                                    side_b: vec![VIRTUAL_RELAY_VM_ID],
                                },
                            )
                            .with_label(format!("[relay:{relay_target}] {label}")),
                        );
                        schedule.add(
                            ScheduledFault::new(recover_time_ns, Fault::NetworkHeal)
                                .with_label(format!("[relay:{relay_target}:heal] {label}")),
                        );
                    }
                }
            }
            Self::PacketReorder {
                time_ns,
                target,
                window_ns,
                label,
                ..
            } => {
                let target_idx = vm_index("target", *target)?;
                schedule.add(
                    ScheduledFault::new(
                        *time_ns,
                        Fault::PacketReorder {
                            target: target_idx,
                            window_ns: *window_ns,
                        },
                    )
                    .with_label(label.clone()),
                );
            }
            Self::SymmetricPartition {
                time_ns,
                side_a,
                side_b,
                label,
                ..
            } => {
                let lowered_a = side_a
                    .iter()
                    .map(|vm| vm_index("side_a", *vm))
                    .collect::<Result<Vec<_>, _>>()?;
                let lowered_b = side_b
                    .iter()
                    .map(|vm| vm_index("side_b", *vm))
                    .collect::<Result<Vec<_>, _>>()?;
                schedule.add(
                    ScheduledFault::new(
                        *time_ns,
                        Fault::NetworkPartition {
                            side_a: lowered_a,
                            side_b: lowered_b,
                        },
                    )
                    .with_label(label.clone()),
                );
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DeployDiskPhase {
    OnixDeployStage,
    OnixDeploySwitch,
    BootCommitTrial,
    BootCommitFinalize,
    MantleCasWrite,
}

impl DeployDiskPhase {
    const fn is_deploy_or_boot_commit(self) -> bool {
        matches!(
            self,
            Self::OnixDeployStage
                | Self::OnixDeploySwitch
                | Self::BootCommitTrial
                | Self::BootCommitFinalize
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DeployDiskFaultVariant {
    DiskTornWrite,
    DiskCorruption,
    DiskFsyncLie,
    DiskWriteError,
    ProcessKill,
    ProcessRestart,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeployDiskFaultWindow {
    pub window_id: String,
    pub phase: DeployDiskPhase,
    pub target: u64,
    pub fault_variant: DeployDiskFaultVariant,
    pub time_ns: u64,
    pub offset_bytes: u64,
    pub length_bytes: u32,
    pub label: String,
}

impl DeployDiskFaultWindow {
    fn validate(&self) -> Result<(), CohortProfileError> {
        if !valid_identifier(&self.window_id) {
            return Err(CohortProfileError::InvalidDiskFaultWindow(format!(
                "invalid window_id '{}'",
                self.window_id
            )));
        }
        validate_cohort_vm_target("target", self.target)?;
        if self.label.is_empty() {
            return Err(CohortProfileError::InvalidDiskFaultWindow(format!(
                "window '{}' label must be non-empty",
                self.window_id
            )));
        }
        Ok(())
    }

    fn lower_into(&self, schedule: &mut FaultSchedule) -> Result<(), CohortProfileError> {
        let target = vm_index("target", self.target)?;
        let len = usize::try_from(self.length_bytes).map_err(|_| {
            CohortProfileError::InvalidDiskFaultWindow(format!(
                "window '{}' length_bytes exceeds usize",
                self.window_id
            ))
        })?;
        let fault = match self.fault_variant {
            DeployDiskFaultVariant::DiskTornWrite => Fault::DiskTornWrite {
                target,
                offset: self.offset_bytes,
                bytes_written: len,
            },
            DeployDiskFaultVariant::DiskCorruption => Fault::DiskCorruption {
                target,
                offset: self.offset_bytes,
                len,
            },
            DeployDiskFaultVariant::DiskFsyncLie => Fault::DiskFsyncLie { target },
            DeployDiskFaultVariant::DiskWriteError => Fault::DiskWriteError {
                target,
                offset: self.offset_bytes,
            },
            DeployDiskFaultVariant::ProcessKill => Fault::ProcessKill { target },
            DeployDiskFaultVariant::ProcessRestart => Fault::ProcessRestart { target },
        };
        schedule.add(
            ScheduledFault::new(self.time_ns, fault)
                .with_label(format!("[{}] {}", self.window_id, self.label)),
        );
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssertionSdkMacro {
    CcAssertAlways,
    CcAssertSometimes,
    CcAssertReachable,
    CcAssertAlwaysOrUnreachable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AssertionCategory {
    Safety,
    Liveness,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssertionRequirement {
    pub assertion_id: String,
    pub sdk_macro: AssertionSdkMacro,
    pub category: AssertionCategory,
    pub required: bool,
    pub description: String,
}

impl OnixosFleetCohortProfile {
    /// Deserialize and fail-closed validate an exported JSON cohort profile.
    pub fn from_json_str(input: &str) -> Result<Self, CohortProfileError> {
        let profile: Self =
            serde_json::from_str(input).map_err(|e| CohortProfileError::JsonParse(e.to_string()))?;
        profile.validate()?;
        Ok(profile)
    }

    /// Fail-closed validation matching `contracts/onixos-fleet-cohort/profile.ncl`.
    pub fn validate(&self) -> Result<(), CohortProfileError> {
        if self.schema != ONIXOS_FLEET_COHORT_PROFILE_SCHEMA {
            return Err(CohortProfileError::InvalidSchema(self.schema.clone()));
        }
        if !valid_identifier(&self.profile_id) {
            return Err(CohortProfileError::InvalidProfileId(
                self.profile_id.clone(),
            ));
        }
        if self.scope != ONIXOS_FLEET_COHORT_SCOPE {
            return Err(CohortProfileError::InvalidScope(self.scope.clone()));
        }

        self.validate_cohort_nodes()?;
        self.validate_hypervisor()?;
        self.validate_network_faults()?;
        self.validate_disk_fault_windows()?;
        self.validate_assertions()?;
        self.validate_non_claims()?;

        Ok(())
    }

    /// Validate and deterministically lower the cohort profile into a [`FaultSchedule`].
    pub fn lower_to_fault_schedule(&self) -> Result<FaultSchedule, CohortProfileError> {
        self.validate()?;
        let mut schedule = FaultSchedule::new();
        for fault in &self.network_fault_profile.faults {
            fault.lower_into(&mut schedule)?;
        }
        for window in &self.deploy_disk_fault_windows {
            window.lower_into(&mut schedule)?;
        }
        Ok(schedule)
    }

    fn validate_cohort_nodes(&self) -> Result<(), CohortProfileError> {
        let nodes = &self.cohort.nodes;
        if nodes.len() != COHORT_NODE_COUNT {
            return Err(CohortProfileError::InvalidNodeCount {
                expected: COHORT_NODE_COUNT,
                actual: nodes.len(),
            });
        }
        let mut vm_ids = BTreeSet::new();
        let mut names = BTreeSet::new();
        let mut ipv4s = BTreeSet::new();
        for node in nodes {
            validate_cohort_vm_target("vm_id", node.vm_id)?;
            if !vm_ids.insert(node.vm_id) {
                return Err(CohortProfileError::InvalidNode(format!(
                    "duplicate vm_id {}",
                    node.vm_id
                )));
            }
            if !VALID_NODE_NAMES.contains(&node.name.as_str()) {
                return Err(CohortProfileError::InvalidNode(format!(
                    "unsupported node name '{}'",
                    node.name
                )));
            }
            if !names.insert(node.name.as_str()) {
                return Err(CohortProfileError::InvalidNode(format!(
                    "duplicate node name '{}'",
                    node.name
                )));
            }
            if !valid_cohort_ipv4(&node.ipv4) {
                return Err(CohortProfileError::InvalidNode(format!(
                    "invalid cohort ipv4 '{}'",
                    node.ipv4
                )));
            }
            if !ipv4s.insert(node.ipv4.as_str()) {
                return Err(CohortProfileError::InvalidNode(format!(
                    "duplicate ipv4 '{}'",
                    node.ipv4
                )));
            }
            if node.role != "control-plane-voter" {
                return Err(CohortProfileError::InvalidNode(format!(
                    "node '{}' role must be 'control-plane-voter', got '{}'",
                    node.name, node.role
                )));
            }
            let mut seen_services = BTreeSet::new();
            for svc in &node.services {
                if !MANDATORY_SERVICES.contains(&svc.as_str()) {
                    return Err(CohortProfileError::InvalidNode(format!(
                        "node '{}' declares unknown service '{svc}'",
                        node.name
                    )));
                }
                if !seen_services.insert(svc.as_str()) {
                    return Err(CohortProfileError::InvalidNode(format!(
                        "node '{}' duplicates service '{svc}'",
                        node.name
                    )));
                }
            }
            for req in MANDATORY_SERVICES {
                if !seen_services.contains(req) {
                    return Err(CohortProfileError::InvalidNode(format!(
                        "node '{}' missing mandatory service '{req}'",
                        node.name
                    )));
                }
            }
        }
        Ok(())
    }

    fn validate_hypervisor(&self) -> Result<(), CohortProfileError> {
        let hv = &self.hypervisor;
        if hv.vcpus_per_vm == 0 || hv.vcpus_per_vm > MAX_VCPUS_PER_VM {
            return Err(CohortProfileError::InvalidHypervisorConfig(
                "vcpus_per_vm must be in 1..=8".to_string(),
            ));
        }
        if !(MIN_MEMORY_MIB_PER_VM..=MAX_MEMORY_MIB_PER_VM).contains(&hv.memory_mib_per_vm) {
            return Err(CohortProfileError::InvalidHypervisorConfig(
                "memory_mib_per_vm out of bounds".to_string(),
            ));
        }
        if !(MIN_DISK_MIB_PER_VM..=MAX_DISK_MIB_PER_VM).contains(&hv.disk_mib_per_vm) {
            return Err(CohortProfileError::InvalidHypervisorConfig(
                "disk_mib_per_vm out of bounds".to_string(),
            ));
        }
        if !matches!(
            hv.progress_mode.as_str(),
            "ExactSingleStep" | "KvmDebugBoundary"
        ) {
            return Err(CohortProfileError::InvalidHypervisorConfig(format!(
                "invalid progress_mode '{}'",
                hv.progress_mode
            )));
        }
        if hv.kernel_package != ".#net-vmlinux" || hv.explorer_package != ".#chaoscontrol-vmm" {
            return Err(CohortProfileError::InvalidHypervisorConfig(
                "kernel_package or explorer_package does not match contract".to_string(),
            ));
        }
        if hv.initrd_package.is_empty() || hv.disk_image_package.is_empty() {
            return Err(CohortProfileError::InvalidHypervisorConfig(
                "initrd_package and disk_image_package must be non-empty".to_string(),
            ));
        }
        if hv.rounds == 0
            || hv.branches == 0
            || hv.branches > MAX_BRANCHES
            || hv.ticks == 0
            || hv.quantum == 0
            || hv.bootstrap_budget == 0
        {
            return Err(CohortProfileError::InvalidHypervisorConfig(
                "hypervisor exploration budgets must be positive and within bounds".to_string(),
            ));
        }
        if !matches!(hv.mode.as_str(), "fault-schedule" | "input-tree" | "hybrid") {
            return Err(CohortProfileError::InvalidHypervisorConfig(format!(
                "invalid exploration mode '{}'",
                hv.mode
            )));
        }
        if let Some(scenario) = hv.scenario.as_deref() {
            if !matches!(
                scenario,
                "network-ring" | "volatile-write-ring" | "degraded-io-ring"
            ) {
                return Err(CohortProfileError::InvalidHypervisorConfig(format!(
                    "invalid scenario '{scenario}'"
                )));
            }
        }
        Ok(())
    }

    fn validate_network_faults(&self) -> Result<(), CohortProfileError> {
        let net = &self.network_fault_profile;
        if net.tailscale_allowed {
            return Err(CohortProfileError::TailscaleForbidden);
        }
        if !net.iroh_only_transport {
            return Err(CohortProfileError::IrohOnlyRequired);
        }
        if !matches!(
            net.relay_simulation_mode.as_str(),
            "virtio-net-direct-plus-relay-vm" | "virtio-net-direct-only"
        ) {
            return Err(CohortProfileError::InvalidRelaySimulationMode(
                net.relay_simulation_mode.clone(),
            ));
        }
        if net.faults.len() < 3 {
            return Err(CohortProfileError::InsufficientNetworkFaults {
                min: 3,
                actual: net.faults.len(),
            });
        }
        let mut prev_time: Option<u64> = None;
        let mut kinds = BTreeSet::new();
        for (idx, fault) in net.faults.iter().enumerate() {
            fault.validate()?;
            let t = fault.time_ns();
            if let Some(prev) = prev_time {
                if t <= prev {
                    return Err(CohortProfileError::UnorderedNetworkFaults {
                        index: idx,
                        previous_ns: prev,
                        current_ns: t,
                    });
                }
            }
            prev_time = Some(t);
            kinds.insert(fault.kind_name());
        }
        for required in ["asymmetric-partition", "relay-kill", "packet-reorder"] {
            if !kinds.contains(required) {
                return Err(CohortProfileError::MissingRequiredNetworkFaultKind(required));
            }
        }
        Ok(())
    }

    fn validate_disk_fault_windows(&self) -> Result<(), CohortProfileError> {
        let windows = &self.deploy_disk_fault_windows;
        if windows.len() < 2 {
            return Err(CohortProfileError::InsufficientDiskFaultWindows {
                min: 2,
                actual: windows.len(),
            });
        }
        let mut seen_ids = BTreeSet::new();
        let mut prev_time: Option<u64> = None;
        let mut has_deploy_or_boot = false;
        let mut has_mantle_cas = false;
        for (idx, win) in windows.iter().enumerate() {
            win.validate()?;
            if !seen_ids.insert(win.window_id.as_str()) {
                return Err(CohortProfileError::DuplicateDiskWindowId(
                    win.window_id.clone(),
                ));
            }
            if let Some(prev) = prev_time {
                if win.time_ns <= prev {
                    return Err(CohortProfileError::UnorderedDiskFaultWindows {
                        index: idx,
                        previous_ns: prev,
                        current_ns: win.time_ns,
                    });
                }
            }
            prev_time = Some(win.time_ns);
            if win.phase.is_deploy_or_boot_commit() {
                has_deploy_or_boot = true;
            }
            if win.phase == DeployDiskPhase::MantleCasWrite {
                has_mantle_cas = true;
            }
        }
        if !has_deploy_or_boot {
            return Err(CohortProfileError::MissingRequiredDiskPhase(
                "onix-deploy/boot-commit",
            ));
        }
        if !has_mantle_cas {
            return Err(CohortProfileError::MissingRequiredDiskPhase(
                "mantle-cas-write",
            ));
        }
        Ok(())
    }

    fn validate_assertions(&self) -> Result<(), CohortProfileError> {
        if self.assertions.len() != CANONICAL_COHORT_ASSERTION_IDS.len() {
            return Err(CohortProfileError::InvalidAssertionCount {
                expected: CANONICAL_COHORT_ASSERTION_IDS.len(),
                actual: self.assertions.len(),
            });
        }
        let mut seen = BTreeSet::new();
        for assertion in &self.assertions {
            if !CANONICAL_COHORT_ASSERTION_IDS.contains(&assertion.assertion_id.as_str()) {
                return Err(CohortProfileError::InvalidAssertion(format!(
                    "unknown assertion_id '{}'",
                    assertion.assertion_id
                )));
            }
            if !seen.insert(assertion.assertion_id.as_str()) {
                return Err(CohortProfileError::DuplicateAssertionId(
                    assertion.assertion_id.clone(),
                ));
            }
            if !assertion.required {
                return Err(CohortProfileError::InvalidAssertion(format!(
                    "assertion '{}' must have required = true",
                    assertion.assertion_id
                )));
            }
            if assertion.description.is_empty() {
                return Err(CohortProfileError::InvalidAssertion(format!(
                    "assertion '{}' description must be non-empty",
                    assertion.assertion_id
                )));
            }
        }
        for canonical in CANONICAL_COHORT_ASSERTION_IDS {
            if !seen.contains(canonical) {
                return Err(CohortProfileError::MissingCanonicalAssertion(canonical));
            }
        }
        Ok(())
    }

    fn validate_non_claims(&self) -> Result<(), CohortProfileError> {
        if self.non_claims.len() < 3 || self.non_claims.iter().any(String::is_empty) {
            return Err(CohortProfileError::InvalidNonClaims(
                "must provide at least 3 non-empty non_claims".to_string(),
            ));
        }
        let joined = self.non_claims.join(" ");
        if !joined.contains("artifact") || !joined.contains("authority") {
            return Err(CohortProfileError::InvalidNonClaims(
                "non_claims must mention both 'artifact' and 'authority'".to_string(),
            ));
        }
        Ok(())
    }
}

fn validate_cohort_vm_target(field: &'static str, target: u64) -> Result<(), CohortProfileError> {
    if target >= COHORT_NODE_COUNT as u64 {
        return Err(CohortProfileError::OutOfRangeVmTarget {
            field,
            target,
            max_exclusive: COHORT_NODE_COUNT,
        });
    }
    Ok(())
}

fn vm_index(field: &'static str, target: u64) -> Result<usize, CohortProfileError> {
    validate_cohort_vm_target(field, target)?;
    usize::try_from(target).map_err(|_| CohortProfileError::OutOfRangeVmTarget {
        field,
        target,
        max_exclusive: COHORT_NODE_COUNT,
    })
}

fn checked_end_time(time_ns: u64, duration_ns: u64) -> Result<u64, CohortProfileError> {
    time_ns
        .checked_add(duration_ns)
        .ok_or(CohortProfileError::TimeOverflow {
            time_ns,
            duration_ns,
        })
}

fn valid_identifier(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_IDENTIFIER_BYTES
        && value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-'))
}

fn valid_cohort_ipv4(value: &str) -> bool {
    let Some(octet) = value.strip_prefix("10.0.0.") else {
        return false;
    };
    !octet.is_empty()
        && !octet.starts_with('0')
        && octet.bytes().all(|b| b.is_ascii_digit())
        && octet.parse::<u8>().is_ok_and(|n| n > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID_EXPORTED_JSON: &str =
        include_str!("../tests/fixtures/aspen-fleet-3node.exported.json");

    #[test]
    fn loads_and_lowers_real_exported_aspen_fleet_3node_profile() {
        let profile = OnixosFleetCohortProfile::from_json_str(VALID_EXPORTED_JSON)
            .expect("valid exported aspen-fleet-3node profile must pass validation");
        assert_eq!(profile.profile_id, "aspen-fleet-3node-v1");
        assert_eq!(profile.cohort.nodes.len(), 3);
        assert!(!profile.network_fault_profile.tailscale_allowed);
        assert!(profile.network_fault_profile.iroh_only_transport);

        let schedule = profile
            .lower_to_fault_schedule()
            .expect("valid profile must lower into FaultSchedule");

        // 3 network faults:
        //   asymmetric-partition -> NetworkDirectional (100ms) + NetworkDirectionalHeal (150ms)
        //   relay-kill (ProcessKill) -> ProcessKill(3) (200ms) + ProcessRestart(3) (275ms)
        //   packet-reorder -> PacketReorder(1, 25ms) (300ms)
        // 3 deploy/disk windows:
        //   deploy-switch-torn-write -> DiskTornWrite(1, 4096, 512) (400ms)
        //   boot-commit-power-cut -> ProcessKill(1) (450ms)
        //   mantle-cas-bitflip -> DiskCorruption(2, 8192, 64) (550ms)
        assert_eq!(schedule.total(), 8);

        let entries = schedule.faults();
        assert_eq!(entries[0].time_ns, 100_000_000);
        assert_eq!(
            entries[0].fault,
            Fault::NetworkDirectional {
                node: 0,
                peer: 2,
                direction: NetworkDirection::Outbound,
                disruption: NetworkDisruption::Stopped,
                delay_ns: 0,
                queue_limit: 0,
            }
        );
        assert_eq!(entries[1].time_ns, 150_000_000);
        assert_eq!(
            entries[1].fault,
            Fault::NetworkDirectionalHeal { node: 0, peer: 2 }
        );
        assert_eq!(entries[2].time_ns, 200_000_000);
        assert_eq!(
            entries[2].fault,
            Fault::ProcessKill {
                target: VIRTUAL_RELAY_VM_ID
            }
        );
        assert_eq!(entries[3].time_ns, 275_000_000);
        assert_eq!(
            entries[3].fault,
            Fault::ProcessRestart {
                target: VIRTUAL_RELAY_VM_ID
            }
        );
        assert_eq!(entries[4].time_ns, 300_000_000);
        assert_eq!(
            entries[4].fault,
            Fault::PacketReorder {
                target: 1,
                window_ns: 25_000_000,
            }
        );
        assert_eq!(entries[5].time_ns, 400_000_000);
        assert_eq!(
            entries[5].fault,
            Fault::DiskTornWrite {
                target: 1,
                offset: 4096,
                bytes_written: 512,
            }
        );
        assert_eq!(entries[6].time_ns, 450_000_000);
        assert_eq!(entries[6].fault, Fault::ProcessKill { target: 1 });
        assert_eq!(entries[7].time_ns, 550_000_000);
        assert_eq!(
            entries[7].fault,
            Fault::DiskCorruption {
                target: 2,
                offset: 8192,
                len: 64,
            }
        );
    }

    #[test]
    fn lowering_is_deterministic_across_json_roundtrip() {
        let profile = OnixosFleetCohortProfile::from_json_str(VALID_EXPORTED_JSON)
            .expect("valid profile");
        let schedule_a = profile.lower_to_fault_schedule().expect("first lowering");

        let reserialized = serde_json::to_string(&profile).expect("serialize profile");
        let roundtripped = OnixosFleetCohortProfile::from_json_str(&reserialized)
            .expect("roundtripped profile");
        let schedule_b = roundtripped
            .lower_to_fault_schedule()
            .expect("second lowering");

        assert_eq!(schedule_a.faults(), schedule_b.faults());
        assert_eq!(schedule_a.identity(), schedule_b.identity());
    }

    #[test]
    fn lowers_relay_kill_network_partition_and_all_disk_variants() {
        let mut profile = OnixosFleetCohortProfile::from_json_str(VALID_EXPORTED_JSON)
            .expect("valid profile");
        if let NetworkFaultDescriptor::RelayKill { fault_variant, .. } =
            &mut profile.network_fault_profile.faults[1]
        {
            *fault_variant = RelayKillFaultVariant::NetworkPartition;
        }
        profile.deploy_disk_fault_windows.push(DeployDiskFaultWindow {
            window_id: "fsync-lie-stage".to_string(),
            phase: DeployDiskPhase::OnixDeployStage,
            target: 0,
            fault_variant: DeployDiskFaultVariant::DiskFsyncLie,
            time_ns: 600_000_000,
            offset_bytes: 0,
            length_bytes: 0,
            label: "fsync lie on node-a".to_string(),
        });
        profile.deploy_disk_fault_windows.push(DeployDiskFaultWindow {
            window_id: "write-error-finalize".to_string(),
            phase: DeployDiskPhase::BootCommitFinalize,
            target: 2,
            fault_variant: DeployDiskFaultVariant::DiskWriteError,
            time_ns: 650_000_000,
            offset_bytes: 16384,
            length_bytes: 4096,
            label: "write error on node-c".to_string(),
        });
        profile.deploy_disk_fault_windows.push(DeployDiskFaultWindow {
            window_id: "restart-after-power-cut".to_string(),
            phase: DeployDiskPhase::BootCommitTrial,
            target: 1,
            fault_variant: DeployDiskFaultVariant::ProcessRestart,
            time_ns: 700_000_000,
            offset_bytes: 0,
            length_bytes: 0,
            label: "restart node-b into rollback".to_string(),
        });

        let schedule = profile
            .lower_to_fault_schedule()
            .expect("extended variants must lower cleanly");
        assert!(schedule.faults().iter().any(|f| {
            f.fault
                == Fault::NetworkPartition {
                    side_a: vec![0, 1, 2],
                    side_b: vec![VIRTUAL_RELAY_VM_ID],
                }
        }));
        assert!(schedule
            .faults()
            .iter()
            .any(|f| f.fault == Fault::NetworkHeal));
        assert!(schedule
            .faults()
            .iter()
            .any(|f| f.fault == Fault::DiskFsyncLie { target: 0 }));
        assert!(schedule.faults().iter().any(|f| {
            f.fault
                == Fault::DiskWriteError {
                    target: 2,
                    offset: 16384,
                }
        }));
        assert!(schedule
            .faults()
            .iter()
            .any(|f| f.fault == Fault::ProcessRestart { target: 1 }));
    }

    #[test]
    fn rejects_tailscale_enabled_profile() {
        let mut value: serde_json::Value =
            serde_json::from_str(VALID_EXPORTED_JSON).expect("valid JSON");
        value["network_fault_profile"]["tailscale_allowed"] = serde_json::json!(true);
        let raw = serde_json::to_string(&value).expect("serialize");
        let err = OnixosFleetCohortProfile::from_json_str(&raw).expect_err("must reject tailscale");
        assert_eq!(err, CohortProfileError::TailscaleForbidden);
    }

    #[test]
    fn rejects_iroh_only_disabled_profile() {
        let mut value: serde_json::Value =
            serde_json::from_str(VALID_EXPORTED_JSON).expect("valid JSON");
        value["network_fault_profile"]["iroh_only_transport"] = serde_json::json!(false);
        let raw = serde_json::to_string(&value).expect("serialize");
        let err = OnixosFleetCohortProfile::from_json_str(&raw).expect_err("must reject non-iroh");
        assert_eq!(err, CohortProfileError::IrohOnlyRequired);
    }

    #[test]
    fn rejects_missing_assertion_profile() {
        let mut value: serde_json::Value =
            serde_json::from_str(VALID_EXPORTED_JSON).expect("valid JSON");
        value["assertions"]
            .as_array_mut()
            .expect("assertions array")
            .pop();
        let raw = serde_json::to_string(&value).expect("serialize");
        let err =
            OnixosFleetCohortProfile::from_json_str(&raw).expect_err("must reject missing assertion");
        assert_eq!(
            err,
            CohortProfileError::InvalidAssertionCount {
                expected: 6,
                actual: 5
            }
        );
    }

    #[test]
    fn rejects_out_of_range_vm_target_profile() {
        let mut value: serde_json::Value =
            serde_json::from_str(VALID_EXPORTED_JSON).expect("valid JSON");
        value["deploy_disk_fault_windows"][0]["target"] = serde_json::json!(3);
        let raw = serde_json::to_string(&value).expect("serialize");
        let err = OnixosFleetCohortProfile::from_json_str(&raw)
            .expect_err("must reject out-of-range VM target");
        assert_eq!(
            err,
            CohortProfileError::OutOfRangeVmTarget {
                field: "target",
                target: 3,
                max_exclusive: 3,
            }
        );
    }

    #[test]
    fn rejects_wrong_node_count_profile() {
        let mut value: serde_json::Value =
            serde_json::from_str(VALID_EXPORTED_JSON).expect("valid JSON");
        value["cohort"]["nodes"]
            .as_array_mut()
            .expect("nodes array")
            .pop();
        let raw = serde_json::to_string(&value).expect("serialize");
        let err =
            OnixosFleetCohortProfile::from_json_str(&raw).expect_err("must reject 2-node cohort");
        assert_eq!(
            err,
            CohortProfileError::InvalidNodeCount {
                expected: 3,
                actual: 2
            }
        );
    }

    #[test]
    fn rejects_unordered_network_faults() {
        let mut value: serde_json::Value =
            serde_json::from_str(VALID_EXPORTED_JSON).expect("valid JSON");
        value["network_fault_profile"]["faults"][1]["time_ns"] = serde_json::json!(50_000_000);
        let raw = serde_json::to_string(&value).expect("serialize");
        let err = OnixosFleetCohortProfile::from_json_str(&raw)
            .expect_err("must reject unordered network faults");
        assert_eq!(
            err,
            CohortProfileError::UnorderedNetworkFaults {
                index: 1,
                previous_ns: 100_000_000,
                current_ns: 50_000_000,
            }
        );
    }
}
