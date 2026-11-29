//! Launch-file admission and per-guest role planning.
// r[impl chaoscontrol.molten_cohort.wrapper]

use chaoscontrol_smr::observation::{Participant, ProtocolProfile};
use chaoscontrol_smr::{admit_profile, SmrWorkloadPlan, SmrWorkloadProfile};
use serde::{Deserialize, Serialize};
use std::net::{Ipv4Addr, SocketAddrV4};

/// Launch-file schema.
pub const LAUNCH_SCHEMA: &str = "chaoscontrol.molten-cohort-launch.v1";
/// Packaged launch-file path inside the initrd.
pub const LAUNCH_PATH: &str = "/etc/molten-cohort/launch.json";
/// Largest accepted launch file.
pub const MAX_LAUNCH_BYTES: usize = 64 * 1024;
/// Smallest cohort that exercises cross-guest transport.
pub const MIN_GUESTS: u32 = 2;
/// Largest cohort this profile admits; one address octet per guest.
pub const MAX_GUESTS: u32 = 8;
/// Largest node restart budget a launch may request.
pub const MAX_RESTARTS: u32 = 8;
/// Largest number of fixed node arguments.
pub const MAX_NODE_ARGS: usize = 64;
/// Guest subnet shared with `chaoscontrol-guest-net`: guest `i` is `10.0.0.(i+1)`.
pub const SUBNET: [u8; 3] = [10, 0, 0];
/// Prefix length of the guest subnet.
pub const SUBNET_PREFIX_LENGTH: u8 = 24;
/// Process-fault target name for the node.
pub const NODE_TARGET: &str = "molten-node";
/// Subdirectory of the data mount that the node owns.
pub const NODE_DATA_SUBDIR: &str = "node";
/// Filesystem types admitted for the per-VM data device.
pub const ADMITTED_FILESYSTEMS: [&str; 1] = ["ext4"];

/// Wrapper mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Mode {
    /// Start one Aspen/Molten node.
    Node,
    /// Start no node; prove kernel TCP and the data device instead.
    KernelTcpProbe,
}

/// Aspen node executable and its fixed leading arguments.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NodeSpec {
    pub executable: String,
    pub args: Vec<String>,
    pub input: String,
}

/// Reviewed per-VM data device mapping.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DataDevice {
    pub device: String,
    pub fstype: String,
    pub mount: String,
}

/// Launch file, identical in every guest of one cohort.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Launch {
    pub schema: String,
    pub mode: Mode,
    pub guest_count: u32,
    pub listen_port: u16,
    pub node: Option<NodeSpec>,
    pub data: DataDevice,
    pub restart_limit: u32,
    pub observation_profile: ProtocolProfile,
    pub probe_workload: Option<SmrWorkloadProfile>,
}

/// One guest's admitted role.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuestPlan {
    pub guest_id: u32,
    pub address: Ipv4Addr,
    pub profile_ref: String,
    pub participant: Participant,
    pub members: Vec<SocketAddrV4>,
    pub data_dir: String,
    pub probe_plan: Option<SmrWorkloadPlan>,
}

/// How the node starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeStart {
    Fresh,
    Recover,
}

/// Subdirectory of `MOLTEN_GUEST_DATA` that holds the node's durable state;
/// the node requires it absent for `fresh` and present for `recover`.
pub const NODE_STATE_SUBDIRECTORY: &str = "molten-guest";

/// How a booting wrapper starts its node. A whole-VM restart reboots the
/// wrapper from the boot snapshot over the data device's durable blocks:
/// retained node state means the node recovers it, and state the restart lost
/// (or a first boot) means a fresh start.
pub fn boot_start(data_dir: &std::path::Path) -> std::io::Result<NodeStart> {
    match std::fs::symlink_metadata(data_dir.join(NODE_STATE_SUBDIRECTORY)) {
        Ok(_) => Ok(NodeStart::Recover),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(NodeStart::Fresh),
        Err(error) => Err(error),
    }
}

/// Launch rejection with a stable class.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchError {
    pub class: &'static str,
    pub detail: String,
}

impl std::fmt::Display for LaunchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.class, self.detail)
    }
}

fn reject(class: &'static str, detail: impl Into<String>) -> LaunchError {
    LaunchError {
        class,
        detail: detail.into(),
    }
}

/// Address of guest `guest_id`.
pub fn guest_address(guest_id: u32) -> Ipv4Addr {
    Ipv4Addr::new(SUBNET[0], SUBNET[1], SUBNET[2], (guest_id + 1) as u8)
}

/// Parse a bounded launch file.
pub fn parse_launch(bytes: &[u8]) -> Result<Launch, LaunchError> {
    if bytes.len() > MAX_LAUNCH_BYTES {
        return Err(reject("launch-bound", "launch file exceeds its bound"));
    }
    serde_json::from_slice(bytes).map_err(|e| reject("launch-malformed", e.to_string()))
}

/// Parse `vm_id=<n>` from a kernel command line.
pub fn vm_id_from_cmdline(cmdline: &str) -> Option<u32> {
    cmdline
        .split_whitespace()
        .find_map(|token| token.strip_prefix("vm_id="))?
        .parse()
        .ok()
}

fn absolute(path: &str) -> bool {
    path.starts_with('/') && !path.split('/').any(|part| part == "..")
}

/// Admit the launch file and plan the role of guest `vm_id`.
pub fn admit(launch: &Launch, vm_id: u32) -> Result<GuestPlan, LaunchError> {
    if launch.schema != LAUNCH_SCHEMA {
        return Err(reject("launch-schema", "unknown launch schema"));
    }
    if !(MIN_GUESTS..=MAX_GUESTS).contains(&launch.guest_count) {
        return Err(reject("launch-topology", "guest count outside bounds"));
    }
    if vm_id >= launch.guest_count {
        return Err(reject("launch-topology", "vm_id outside the cohort"));
    }
    if launch.listen_port == 0 {
        return Err(reject("launch-network", "listen port must be nonzero"));
    }
    if launch.restart_limit > MAX_RESTARTS {
        return Err(reject("launch-bound", "restart limit exceeds its bound"));
    }
    let data = &launch.data;
    if !absolute(&data.device)
        || !absolute(&data.mount)
        || data.mount == "/"
        || !ADMITTED_FILESYSTEMS.contains(&data.fstype.as_str())
    {
        return Err(reject(
            "launch-storage",
            "data device mapping is not the reviewed absolute ext4 mapping",
        ));
    }
    let probe_plan = match (launch.mode, &launch.node, &launch.probe_workload) {
        (Mode::Node, Some(node), None) => {
            if !absolute(&node.executable)
                || !absolute(&node.input)
                || node.args.len() > MAX_NODE_ARGS
            {
                return Err(reject(
                    "launch-node",
                    "node executable or input is not absolute",
                ));
            }
            None
        }
        (Mode::KernelTcpProbe, None, Some(workload)) => {
            Some(admit_profile(workload).map_err(|e| reject("launch-probe", e.to_string()))?)
        }
        _ => {
            return Err(reject(
                "launch-mode",
                "node mode needs a node and no probe workload; probe mode the reverse",
            ))
        }
    };
    let profile = &launch.observation_profile;
    let profile_ref = profile
        .admit()
        .map_err(|e| reject("launch-profile", e.to_string()))?;
    let mut guest_ids: Vec<u32> = profile.participants.iter().map(|p| p.guest_id).collect();
    guest_ids.sort_unstable();
    if guest_ids != (0..launch.guest_count).collect::<Vec<_>>() {
        return Err(reject(
            "launch-profile",
            "profile must name exactly one participant per guest",
        ));
    }
    let participant = profile
        .participants
        .iter()
        .find(|p| p.guest_id == vm_id)
        .cloned()
        .ok_or_else(|| reject("launch-profile", "no participant for this guest"))?;
    Ok(GuestPlan {
        guest_id: vm_id,
        address: guest_address(vm_id),
        profile_ref,
        participant,
        members: (0..launch.guest_count)
            .map(|id| SocketAddrV4::new(guest_address(id), launch.listen_port))
            .collect(),
        data_dir: format!("{}/{NODE_DATA_SUBDIR}", data.mount.trim_end_matches('/')),
        probe_plan,
    })
}

/// Environment for one node start, per the guest contract.
pub fn node_environment(
    launch: &Launch,
    plan: &GuestPlan,
    start: NodeStart,
    first_sequence: u64,
) -> Vec<(&'static str, String)> {
    let input = launch
        .node
        .as_ref()
        .map(|node| node.input.clone())
        .unwrap_or_default();
    vec![
        ("MOLTEN_GUEST_INPUT", input),
        ("MOLTEN_GUEST_ID", plan.guest_id.to_string()),
        (
            "MOLTEN_GUEST_MODE",
            match start {
                NodeStart::Fresh => "fresh",
                NodeStart::Recover => "recover",
            }
            .to_string(),
        ),
        ("MOLTEN_GUEST_DATA", plan.data_dir.clone()),
        ("MOLTEN_GUEST_FIRST_SEQUENCE", first_sequence.to_string()),
        ("HOME", "/root".into()),
        ("USER", "root".into()),
        ("LOGNAME", "root".into()),
    ]
}

#[cfg(test)]
// r[verify chaoscontrol.molten_cohort.wrapper]
// r[verify chaoscontrol.molten_cohort.data_device]
// r[verify chaoscontrol.molten_cohort.validation]
mod tests {
    use super::*;
    use chaoscontrol_smr::observation::{
        projection_ref, Bounds, MarkerPolicy, NON_CLAIMS, PROFILE_SCHEMA,
    };
    use chaoscontrol_smr::{LivenessProfile, ObservationMode, WorkloadBounds};

    pub(crate) fn reference(label: &str) -> String {
        projection_ref(label.as_bytes())
    }

    pub(crate) fn launch(mode: Mode) -> Launch {
        Launch {
            schema: LAUNCH_SCHEMA.into(),
            mode,
            guest_count: 3,
            listen_port: 7400,
            node: (mode == Mode::Node).then(|| NodeSpec {
                executable: "/nix/store/x-molten/bin/molten-guest-node".into(),
                args: vec!["--exact".into(), "case".into()],
                input: "/etc/molten-guest/cohort.json".into(),
            }),
            data: DataDevice {
                device: "/dev/vda".into(),
                fstype: "ext4".into(),
                mount: "/var/lib/molten-cohort".into(),
            },
            restart_limit: 2,
            observation_profile: ProtocolProfile {
                schema: PROFILE_SCHEMA.into(),
                protocol_ref: reference("protocol"),
                projection_schema_ref: reference("chain-json"),
                boundary_schema_ref: reference("command-index"),
                oracle_adapter_ref: reference("adapter"),
                independent_oracle_ref: reference("independent"),
                novelty_selection_ref: reference("projection-refs"),
                marker_policy: MarkerPolicy::Disabled,
                participants: (0..3)
                    .map(|guest_id| Participant {
                        participant_ref: reference(&format!("participant-{guest_id}")),
                        producer_ref: reference(&format!("producer-{guest_id}")),
                        guest_id,
                        generation: 1,
                    })
                    .collect(),
                bounds: Bounds {
                    records: 16,
                    record_bytes: 4096,
                    total_bytes: 65536,
                    boundaries: 4,
                    cohort_backlog: 4,
                    oracle_work: 16,
                },
                non_claims: NON_CLAIMS.iter().map(|s| s.to_string()).collect(),
            },
            probe_workload: (mode == Mode::KernelTcpProbe).then(|| SmrWorkloadProfile {
                schema: chaoscontrol_smr::PROFILE_SCHEMA.into(),
                profile_id: "kernel-tcp-probe".into(),
                initial_state_ref: reference("empty"),
                observation_mode: ObservationMode::Lossless,
                bounds: WorkloadBounds {
                    maximum_commands: 1,
                    maximum_command_bytes: 64,
                    maximum_clients: 1,
                    maximum_concurrency: 1,
                    maximum_virtual_progress: 100,
                    maximum_trace_events: 8,
                    maximum_fault_actions: 1,
                    maximum_replay_events: 8,
                    maximum_evidence_bytes: 65536,
                    maximum_reduction_attempts: 1,
                },
                liveness: LivenessProfile {
                    profile_id: "stable".into(),
                    required_progress: 1,
                    virtual_progress_horizon: 20,
                },
            }),
        }
    }

    #[test]
    fn each_vm_id_selects_its_own_participant_address_and_data_dir() {
        let launch = launch(Mode::Node);
        for vm_id in 0..3 {
            let plan = admit(&launch, vm_id).unwrap();
            assert_eq!(plan.participant.guest_id, vm_id);
            assert_eq!(plan.address, Ipv4Addr::new(10, 0, 0, vm_id as u8 + 1));
            assert_eq!(plan.members.len(), 3);
            assert_eq!(plan.data_dir, "/var/lib/molten-cohort/node");
            assert!(plan.probe_plan.is_none());
        }
        let probe = admit(&super::tests::launch(Mode::KernelTcpProbe), 2).unwrap();
        assert!(probe.probe_plan.is_some());
    }

    #[test]
    fn node_environment_follows_the_guest_contract() {
        let launch = launch(Mode::Node);
        let plan = admit(&launch, 1).unwrap();
        let env = node_environment(&launch, &plan, NodeStart::Recover, 7);
        let get = |key: &str| env.iter().find(|(k, _)| *k == key).unwrap().1.clone();
        assert_eq!(get("MOLTEN_GUEST_ID"), "1");
        assert_eq!(get("MOLTEN_GUEST_MODE"), "recover");
        assert_eq!(get("MOLTEN_GUEST_FIRST_SEQUENCE"), "7");
        assert_eq!(get("MOLTEN_GUEST_DATA"), "/var/lib/molten-cohort/node");
        assert_eq!(get("MOLTEN_GUEST_INPUT"), "/etc/molten-guest/cohort.json");
    }

    #[test]
    fn malformed_or_unsafe_launches_are_rejected() {
        assert_eq!(
            admit(&launch(Mode::Node), 3).unwrap_err().class,
            "launch-topology"
        );
        let mut single = launch(Mode::Node);
        single.guest_count = 1;
        assert!(admit(&single, 0).is_err());
        let mut schema = launch(Mode::Node);
        schema.schema = "other".into();
        assert_eq!(admit(&schema, 0).unwrap_err().class, "launch-schema");
        let mut shared = launch(Mode::Node);
        shared.data.fstype = "tmpfs".into();
        assert_eq!(admit(&shared, 0).unwrap_err().class, "launch-storage");
        let mut relative = launch(Mode::Node);
        relative.node.as_mut().unwrap().executable = "bin/molten".into();
        assert_eq!(admit(&relative, 0).unwrap_err().class, "launch-node");
        let mut mixed = launch(Mode::Node);
        mixed.probe_workload = launch(Mode::KernelTcpProbe).probe_workload;
        assert_eq!(admit(&mixed, 0).unwrap_err().class, "launch-mode");
        let mut missing = launch(Mode::Node);
        missing.observation_profile.participants.pop();
        assert_eq!(admit(&missing, 0).unwrap_err().class, "launch-profile");
        let mut restarts = launch(Mode::Node);
        restarts.restart_limit = MAX_RESTARTS + 1;
        assert!(admit(&restarts, 0).is_err());
        let mut port = launch(Mode::Node);
        port.listen_port = 0;
        assert!(admit(&port, 0).is_err());
        let mut self_oracle = launch(Mode::Node);
        self_oracle.observation_profile.independent_oracle_ref =
            self_oracle.observation_profile.oracle_adapter_ref.clone();
        assert_eq!(admit(&self_oracle, 0).unwrap_err().class, "launch-profile");

        let mut json = serde_json::to_value(launch(Mode::Node)).unwrap();
        json["shared_directory"] = "/data".into();
        assert_eq!(
            parse_launch(&serde_json::to_vec(&json).unwrap())
                .unwrap_err()
                .class,
            "launch-malformed"
        );
        assert_eq!(
            parse_launch(&vec![b' '; MAX_LAUNCH_BYTES + 1])
                .unwrap_err()
                .class,
            "launch-bound"
        );
    }

    #[test]
    fn vm_id_comes_from_the_kernel_command_line() {
        assert_eq!(vm_id_from_cmdline("console=ttyS0 vm_id=2 quiet"), Some(2));
        assert_eq!(vm_id_from_cmdline("console=ttyS0"), None);
        assert_eq!(vm_id_from_cmdline("vm_id=two"), None);
    }

    /// The packaged probe launch admits for every guest, and its boundary ref
    /// equals the literal the KVM Nix check passes to bundle export.
    #[test]
    fn packaged_probe_launch_admits_for_every_guest() {
        let launch = parse_launch(include_bytes!(
            "../../../fixtures/molten-cohort/probe-launch.json"
        ))
        .unwrap();
        assert_eq!(launch.mode, Mode::KernelTcpProbe);
        for vm_id in 0..launch.guest_count {
            assert!(admit(&launch, vm_id).unwrap().probe_plan.is_some());
        }
        assert!(admit(&launch, launch.guest_count).is_err());
        assert_eq!(
            projection_ref(b"command-index:1"),
            "blake3:0c71b4e13c08837deebd5ee6f57d7510543f4b8fff3c18e88d1b3e5ced5d401f"
        );
    }

    #[test]
    fn boot_recovers_only_retained_node_state() {
        let data = std::env::temp_dir().join(format!("molten-cohort-boot-{}", std::process::id()));
        std::fs::create_dir_all(&data).unwrap();
        assert_eq!(boot_start(&data).unwrap(), NodeStart::Fresh);
        std::fs::create_dir(data.join(NODE_STATE_SUBDIRECTORY)).unwrap();
        assert_eq!(boot_start(&data).unwrap(), NodeStart::Recover);
        std::fs::remove_dir_all(&data).unwrap();
        // A data directory that cannot be read is an error, not a fresh start.
        let file =
            std::env::temp_dir().join(format!("molten-cohort-boot-file-{}", std::process::id()));
        std::fs::write(&file, b"not a directory").unwrap();
        assert!(boot_start(&file).is_err());
        std::fs::remove_file(&file).unwrap();
    }
}
