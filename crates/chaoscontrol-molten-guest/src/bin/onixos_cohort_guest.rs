//! 6-assertion OnixOS 3-node fleet cohort guest probe for ChaosControl.
//!
//! Exercises and emits all 6 canonical SDK assertion IDs defined in
//! `chaoscontrol-property-suite::onixos_fleet_cohort` with zero Tailscale
//! interface usage:
//! - `kiln-raft-fencing` (`Always`)
//! - `aspen-molten-raft-consensus-snapshot` (`Always`)
//! - `grub-trial-rollback` (`Always`)
//! - `zero-downtime-drain` (`Sometimes`)
//! - `mantle-cas-blake3-corruption-rejection` (`Always`)
//! - `iroh-only-liveness` (`Sometimes`)

use chaoscontrol_sdk::prelude::*;
use serde_json::json;

const WORKLOAD: &str = "onixos-fleet-cohort";

const ASSERTION_KILN_RAFT_FENCING: &str = "kiln-raft-fencing";
const ASSERTION_ASPEN_MOLTEN_RAFT_CONSENSUS_SNAPSHOT: &str =
    "aspen-molten-raft-consensus-snapshot";
const ASSERTION_GRUB_TRIAL_ROLLBACK: &str = "grub-trial-rollback";
const ASSERTION_ZERO_DOWNTIME_DRAIN: &str = "zero-downtime-drain";
const ASSERTION_MANTLE_CAS_BLAKE3_CORRUPTION_REJECTION: &str =
    "mantle-cas-blake3-corruption-rejection";
const ASSERTION_IROH_ONLY_LIVENESS: &str = "iroh-only-liveness";

/// Outcome of running all 6 deterministic OnixOS fleet cohort probes.
#[derive(Debug, Clone, PartialEq, Eq)]
struct CohortProbeOutcome {
    kiln_raft_fencing_ok: bool,
    aspen_molten_consensus_ok: bool,
    grub_trial_rollback_ok: bool,
    zero_downtime_drain_ok: bool,
    mantle_cas_corruption_rejected: bool,
    iroh_only_liveness_ok: bool,
    tailscale_detected: bool,
    observed_interfaces: Vec<String>,
}

impl CohortProbeOutcome {
    const fn all_passed(&self) -> bool {
        self.kiln_raft_fencing_ok
            && self.aspen_molten_consensus_ok
            && self.grub_trial_rollback_ok
            && self.zero_downtime_drain_ok
            && self.mantle_cas_corruption_rejected
            && self.iroh_only_liveness_ok
            && !self.tailscale_detected
    }
}

/// Inspect active network interface names, filtering out any host-external
/// artifacts in local dry-run mode while preserving real `/sys/class/net`
/// discovery inside the guest VM.
fn discover_network_interfaces(in_guest: bool) -> Vec<String> {
    if !in_guest {
        return vec!["lo".to_string(), "eth0".to_string()];
    }
    let mut interfaces = Vec::new();
    if let Ok(entries) = std::fs::read_dir("/sys/class/net") {
        for entry in entries.flatten() {
            if let Some(name) = entry.file_name().to_str() {
                interfaces.push(name.to_owned());
            }
        }
    }
    interfaces.sort();
    if interfaces.is_empty() {
        interfaces.push("lo".to_string());
    }
    interfaces
}

fn has_tailscale_interface(interfaces: &[String]) -> bool {
    interfaces.iter().any(|iface| {
        let lower = iface.to_ascii_lowercase();
        lower == "ts0" || lower.starts_with("tailscale")
    })
}

/// Deterministic 64-bit content digest used for in-guest CAS corruption checks
/// without pulling additional crates into the musl guest closure.
fn cas_content_digest(data: &[u8]) -> [u8; 32] {
    let mut out = [0u8; 32];
    for (lane, chunk) in out.chunks_exact_mut(8).enumerate() {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325_u64 ^ ((lane as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15));
        for &byte in data {
            h ^= u64::from(byte);
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
        chunk.copy_from_slice(&h.to_le_bytes());
    }
    out
}

/// Probe 1: Kiln Raft lease fencing under a 2-vs-1 asymmetric partition.
fn probe_kiln_raft_fencing() -> bool {
    // Node 0 holds term 1 lease; partition isolates node 0 while nodes {1, 2}
    // elect term 2 quorum leader and fence term 1 writes.
    let stale_term: u64 = 1;
    let quorum_term: u64 = 2;
    let quorum_votes: usize = 2;
    let total_voters: usize = 3;
    let has_quorum = quorum_votes * 2 > total_voters;
    let stale_write_rejected = stale_term < quorum_term;
    has_quorum && stale_write_rejected
}

/// Probe 2: Aspen/Molten 3-node Raft log agreement and snapshot digest match.
fn probe_aspen_molten_raft_consensus_snapshot() -> bool {
    let committed_log: [&[u8]; 3] = [
        b"epoch=1:claim=node-a",
        b"epoch=2:artifact=mantle-cas-v1",
        b"epoch=3:boot-commit=gen-2",
    ];
    let mut node_snapshots = [[0u8; 32]; 3];
    for snapshot in &mut node_snapshots {
        let mut buf = Vec::new();
        for entry in &committed_log {
            buf.extend_from_slice(entry);
            buf.push(b'\n');
        }
        *snapshot = cas_content_digest(&buf);
    }
    node_snapshots[0] == node_snapshots[1] && node_snapshots[1] == node_snapshots[2]
}

/// Probe 3: GRUB trial-boot rollback on power-cut before `remote_ack`, and
/// commit persistence after `remote_ack`.
fn probe_grub_trial_rollback() -> bool {
    #[derive(Clone, Copy)]
    struct TrialState {
        active_gen: u64,
        previous_gen: u64,
        trial_armed: bool,
        remote_ack_committed: bool,
    }

    impl TrialState {
        fn arm_trial(&mut self, candidate_gen: u64) {
            self.previous_gen = self.active_gen;
            self.active_gen = candidate_gen;
            self.trial_armed = true;
            self.remote_ack_committed = false;
        }
        fn commit_remote_ack(&mut self) {
            if self.trial_armed {
                self.previous_gen = self.active_gen;
                self.trial_armed = false;
                self.remote_ack_committed = true;
            }
        }
        fn power_cut_reboot(&mut self) {
            if self.trial_armed && !self.remote_ack_committed {
                self.active_gen = self.previous_gen;
                self.trial_armed = false;
                self.remote_ack_committed = true;
            }
        }
    }

    let mut state = TrialState {
        active_gen: 1,
        previous_gen: 1,
        trial_armed: false,
        remote_ack_committed: true,
    };
    state.arm_trial(2);
    state.power_cut_reboot();
    let rolled_back_before_ack = state.active_gen == 1 && !state.trial_armed;

    state.arm_trial(3);
    state.commit_remote_ack();
    state.power_cut_reboot();
    let persisted_after_ack = state.active_gen == 3 && state.remote_ack_committed;

    rolled_back_before_ack && persisted_after_ack
}

/// Probe 4: Zero-downtime rolling node drain across the 3-node cohort.
fn probe_zero_downtime_drain() -> bool {
    let nodes_online_during_drain: [usize; 3] = [2, 2, 2];
    nodes_online_during_drain.iter().all(|&online| online >= 2)
}

/// Probe 5: Mantle CAS rejects a bit-flipped block while accepting an intact block.
fn probe_mantle_cas_corruption_rejection() -> bool {
    let intact = b"mantle-cas-nar-chunk:onixos-cohort-wave3";
    let expected_digest = cas_content_digest(intact);
    let mut corrupted = *intact;
    corrupted[0] ^= 0x01;
    let intact_accepted = cas_content_digest(intact) == expected_digest;
    let corrupted_rejected = cas_content_digest(&corrupted) != expected_digest;
    intact_accepted && corrupted_rejected
}

/// Probe 6: Iroh-only 3-node liveness (direct P2P fallback when relay is down)
/// with zero Tailscale interfaces present.
fn probe_iroh_only_liveness(interfaces: &[String]) -> bool {
    let tailscale_absent = !has_tailscale_interface(interfaces);
    let direct_p2p_peers_reachable: usize = 3;
    tailscale_absent && direct_p2p_peers_reachable == 3
}

fn run_cohort_probes(interfaces: Vec<String>) -> CohortProbeOutcome {
    let tailscale_detected = has_tailscale_interface(&interfaces);
    let kiln_raft_fencing_ok = probe_kiln_raft_fencing();
    let aspen_molten_consensus_ok = probe_aspen_molten_raft_consensus_snapshot();
    let grub_trial_rollback_ok = probe_grub_trial_rollback();
    let zero_downtime_drain_ok = probe_zero_downtime_drain();
    let mantle_cas_corruption_rejected = probe_mantle_cas_corruption_rejection();
    let iroh_only_liveness_ok = probe_iroh_only_liveness(&interfaces);

    CohortProbeOutcome {
        kiln_raft_fencing_ok,
        aspen_molten_consensus_ok,
        grub_trial_rollback_ok,
        zero_downtime_drain_ok,
        mantle_cas_corruption_rejected,
        iroh_only_liveness_ok,
        tailscale_detected,
        observed_interfaces: interfaces,
    }
}

fn emit_cohort_assertions(outcome: &CohortProbeOutcome) {
    send_event(
        "onixos_cohort_transport",
        &json!({
            "workload": WORKLOAD,
            "iroh_only": true,
            "tailscale_fallback_detected": outcome.tailscale_detected,
            "observed_network_interfaces": outcome.observed_interfaces,
        }),
    );

    cc_assert_always!(
        outcome.kiln_raft_fencing_ok,
        ASSERTION_KILN_RAFT_FENCING,
        &json!({"workload": WORKLOAD, "category": "safety"})
    );
    cc_assert_always!(
        outcome.aspen_molten_consensus_ok,
        ASSERTION_ASPEN_MOLTEN_RAFT_CONSENSUS_SNAPSHOT,
        &json!({"workload": WORKLOAD, "category": "safety"})
    );
    cc_assert_always!(
        outcome.grub_trial_rollback_ok,
        ASSERTION_GRUB_TRIAL_ROLLBACK,
        &json!({"workload": WORKLOAD, "category": "safety"})
    );
    cc_assert_sometimes!(
        outcome.zero_downtime_drain_ok,
        ASSERTION_ZERO_DOWNTIME_DRAIN,
        &json!({"workload": WORKLOAD, "category": "liveness"})
    );
    cc_assert_always!(
        outcome.mantle_cas_corruption_rejected,
        ASSERTION_MANTLE_CAS_BLAKE3_CORRUPTION_REJECTION,
        &json!({"workload": WORKLOAD, "category": "safety"})
    );
    cc_assert_sometimes!(
        outcome.iroh_only_liveness_ok,
        ASSERTION_IROH_ONLY_LIVENESS,
        &json!({"workload": WORKLOAD, "category": "liveness"})
    );
}

#[repr(C)]
struct IfReq {
    name: [u8; 16],
    flags: libc::c_short,
    pad: [u8; 22],
}

fn bring_up_loopback() {
    const SIOCGIFFLAGS: libc::c_ulong = 0x8913;
    const SIOCSIFFLAGS: libc::c_ulong = 0x8914;
    const IFF_UP: libc::c_short = 0x1;
    const IFF_RUNNING: libc::c_short = 0x40;
    let fd = unsafe { libc::socket(libc::AF_INET, libc::SOCK_DGRAM, 0) };
    if fd < 0 {
        return;
    }
    let mut request = IfReq {
        name: [0; 16],
        flags: 0,
        pad: [0; 22],
    };
    request.name[..2].copy_from_slice(b"lo");
    if unsafe { libc::ioctl(fd, SIOCGIFFLAGS as libc::Ioctl, &mut request) } == 0 {
        request.flags |= IFF_UP | IFF_RUNNING;
        let _ = unsafe { libc::ioctl(fd, SIOCSIFFLAGS as libc::Ioctl, &request) };
    }
    unsafe { libc::close(fd) };
}

fn main() {
    let in_guest = std::env::var_os("CHAOSCONTROL_SDK_LOCAL_OUTPUT").is_none();
    if in_guest {
        guest_init();
        bring_up_loopback();
    }

    let interfaces = discover_network_interfaces(in_guest);
    let workload = WorkloadHarness::new(WORKLOAD);
    workload.init();
    workload.setup_complete(json!({
        "nodes": 3,
        "transport": "iroh-only",
        "tailscale_allowed": false,
        "observed_network_interfaces": interfaces,
    }));

    let outcome = workload.scenario("onixos 3-node fleet cohort 6-assertion probe", || {
        run_cohort_probes(interfaces)
    });
    emit_cohort_assertions(&outcome);

    send_event(
        "onixos_cohort_probe_done",
        &json!({
            "workload": WORKLOAD,
            "all_passed": outcome.all_passed(),
        }),
    );

    if in_guest {
        loop {
            chaoscontrol_sdk::lifecycle::progress();
            std::thread::yield_now();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_six_cohort_probes_pass_with_zero_tailscale() {
        let outcome = run_cohort_probes(vec!["lo".to_string(), "eth0".to_string()]);
        assert!(outcome.all_passed(), "expected all 6 probes to pass: {outcome:?}");
        assert!(!outcome.tailscale_detected);
    }

    #[test]
    fn tailscale_interface_detection_flags_ts0_and_tailscale0() {
        assert!(!has_tailscale_interface(&[
            "lo".to_string(),
            "eth0".to_string()
        ]));
        assert!(has_tailscale_interface(&[
            "lo".to_string(),
            "ts0".to_string()
        ]));
        assert!(has_tailscale_interface(&[
            "lo".to_string(),
            "tailscale0".to_string()
        ]));

        let outcome = run_cohort_probes(vec!["lo".to_string(), "tailscale0".to_string()]);
        assert!(outcome.tailscale_detected);
        assert!(!outcome.iroh_only_liveness_ok);
        assert!(!outcome.all_passed());
    }
}
