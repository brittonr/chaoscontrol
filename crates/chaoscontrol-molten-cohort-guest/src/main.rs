//! PID 1 of one guest in a ChaosControl Molten cohort.
//!
//! The wrapper admits the packaged launch file, selects this guest's role from
//! `vm_id`, configures kernel IPv4 on `eth0`, mounts the per-VM data device,
//! and then either starts exactly one Molten node and relays its observations,
//! or runs the kernel TCP and storage probe. Contract:
//! `docs/molten-cohort-guest-contract.md`.

mod net;

use chaoscontrol_molten_cohort_guest::launch::{
    admit, boot_start, node_environment, parse_launch, vm_id_from_cmdline, GuestPlan, Launch, Mode,
    NodeStart, LAUNCH_PATH, NODE_TARGET, SUBNET_PREFIX_LENGTH,
};
use chaoscontrol_molten_cohort_guest::relay::{
    envelope_parts, final_drain, Line, LineBuffer, Record, StreamEnd,
};
use chaoscontrol_protocol::process::ProcessFaultAction;
use chaoscontrol_sdk::prelude::*;
use chaoscontrol_sdk::protocol_observation::{vmm_resume_sequence, ProtocolObservationProducer};
use serde_json::{json, Value};
use std::io::{self, Read, Write};
use std::net::{SocketAddrV4, TcpListener, TcpStream};
use std::os::fd::{AsRawFd, FromRawFd};
use std::process::{Child, Command, Stdio};

const PHASE_EVENT: &str = "molten-cohort.phase";
const NODE_RECORD_EVENT: &str = "molten-cohort.node-record";
/// Mount attempts while the data device node appears in devtmpfs.
const MOUNT_ATTEMPTS: u32 = 200;
/// Bytes read from the node's stdout per poll.
const READ_CHUNK_BYTES: usize = 4096;
/// Longest the relay sleeps between node output, exit and fault polls.
const NODE_POLL_INTERVAL: std::time::Duration = std::time::Duration::from_millis(10);
/// Sleep between PID 1's scheduler boundaries once its work is done.
const IDLE_INTERVAL: std::time::Duration = std::time::Duration::from_millis(10);
/// Retries the probe may spend on one TCP exchange: 60 guest seconds at
/// `PROBE_RETRY_DELAY`.
const PROBE_RETRY_BUDGET: u64 = 6_000;
/// Command applied by every probe guest; one committed command per guest.
const PROBE_COMMAND: &[u8] = b"chaoscontrol-kernel-tcp-probe";
/// Guest sleep before every probe retry. Closed sockets are freed after an
/// RCU grace period, and a PID 1 that retries in a tight loop on one vCPU
/// never lets one pass: freed socket inodes then pile up until the guest runs
/// out of memory. Sleeping also lets the idle guest yield simulated time.
const PROBE_RETRY_DELAY: std::time::Duration = std::time::Duration::from_millis(10);
/// Probe storage payload written, flushed and read back on the data device.
const PROBE_STORAGE_BYTES: usize = 4096;

fn phase(name: &str, guest_id: u32, details: Value) {
    send_event(
        PHASE_EVENT,
        &json!({"phase": name, "guest_id": guest_id, "details": details}),
    );
    eprintln!("molten-cohort: guest={guest_id} phase={name} {details}");
}

fn progress() {
    chaoscontrol_sdk::lifecycle::progress();
    std::thread::yield_now();
}

/// PID 1 never returns; keep scheduler boundaries available until the VMM
/// run ends, sleeping between them so other guest work and peers progress.
fn idle() -> ! {
    loop {
        progress();
        std::thread::sleep(IDLE_INTERVAL);
    }
}

fn reject_launch(detail: String) -> ! {
    eprintln!("molten-cohort: launch rejected: {detail}");
    cc_assert_unreachable!(
        "the molten cohort launch file was rejected",
        &json!({"detail": detail})
    );
    idle()
}

// r[impl chaoscontrol.molten_cohort.data_device]
fn mount_data(launch: &Launch, plan: &GuestPlan) -> io::Result<()> {
    let device = std::ffi::CString::new(launch.data.device.clone())?;
    let target = std::ffi::CString::new(launch.data.mount.clone())?;
    let fstype = std::ffi::CString::new(launch.data.fstype.clone())?;
    std::fs::create_dir_all(&launch.data.mount)?;
    let mut last = io::Error::other("data device never appeared");
    for _ in 0..MOUNT_ATTEMPTS {
        let rc = unsafe {
            libc::mount(
                device.as_ptr(),
                target.as_ptr(),
                fstype.as_ptr(),
                0,
                std::ptr::null(),
            )
        };
        if rc == 0 {
            std::fs::create_dir_all(&plan.data_dir)?;
            return Ok(());
        }
        last = io::Error::last_os_error();
        progress();
    }
    Err(last)
}

fn producer(plan: &GuestPlan, launch: &Launch) -> ProtocolObservationProducer {
    let profile = &launch.observation_profile;
    ProtocolObservationProducer::new(
        &plan.profile_ref,
        &profile.protocol_ref,
        &profile.projection_schema_ref,
        &plan.participant.participant_ref,
        &plan.participant.producer_ref,
        plan.guest_id,
        plan.participant.generation,
    )
    .expect("admitted profile references are canonical")
}

fn set_nonblocking(fd: libc::c_int) -> io::Result<()> {
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

// ─── Node mode ─────────────────────────────────────────────────────────

struct NodeRelay<'a> {
    launch: &'a Launch,
    plan: &'a GuestPlan,
    producer: ProtocolObservationProducer,
    buffer: LineBuffer,
    expected_profile: Value,
    profile_matched: bool,
    relayed_since_start: u64,
    terminal: Option<(u64, u64)>,
    disturbed: bool,
}

impl NodeRelay<'_> {
    fn spawn(&mut self, start: NodeStart) -> io::Result<Child> {
        let node = self
            .launch
            .node
            .as_ref()
            .expect("node mode was admitted with a node");
        let mut command = Command::new(&node.executable);
        command
            .args(&node.args)
            .env_clear()
            .current_dir(&self.plan.data_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        for (key, value) in
            node_environment(self.launch, self.plan, start, self.producer.next_sequence())
        {
            command.env(key, value);
        }
        let child = command.spawn()?;
        if let Some(stdout) = child.stdout.as_ref() {
            set_nonblocking(stdout.as_raw_fd())?;
        }
        self.relayed_since_start = 0;
        self.terminal = None;
        self.profile_matched = false;
        phase(
            "node-started",
            self.plan.guest_id,
            json!({"start": format!("{start:?}"), "first_sequence": self.producer.next_sequence()}),
        );
        Ok(child)
    }

    fn pump(&mut self, child: &mut Child) {
        let Some(stdout) = child.stdout.as_mut() else {
            return;
        };
        let mut chunk = [0u8; READ_CHUNK_BYTES];
        loop {
            match stdout.read(&mut chunk) {
                Ok(0) => return,
                Ok(read) => {
                    for line in self.buffer.push(&chunk[..read]) {
                        self.handle(line);
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => return,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => {
                    eprintln!("molten-cohort: node stdout failed: {error}");
                    self.disturbed = true;
                    return;
                }
            }
        }
    }

    fn handle(&mut self, line: Line) {
        match line {
            Line::Console(bytes) => {
                let mut console = io::stderr().lock();
                let _ = console.write_all(&bytes);
                let _ = console.write_all(b"\n");
            }
            Line::Malformed(reason) => {
                // The line may have carried an observation: fail closed.
                eprintln!("molten-cohort: malformed node record: {reason}");
                self.producer.record_dropped(1);
            }
            Line::Record(Record::Ready { profile }) => {
                self.profile_matched = profile == self.expected_profile;
                if self.profile_matched {
                    phase("node-ready", self.plan.guest_id, json!({}));
                    cc_assert_reachable!(
                        "a molten cohort node reported ready with the launch profile"
                    );
                } else {
                    eprintln!("molten-cohort: node profile differs from the launch profile");
                    self.disturbed = true;
                }
            }
            Line::Record(Record::Observation { envelope }) => self.relay(&envelope),
            Line::Record(Record::Terminal {
                exported,
                dropped,
                value,
            }) => {
                self.terminal = Some((exported, dropped));
                self.retain_record("terminal", &value);
            }
            Line::Record(Record::Other { kind, value }) => {
                send_event(
                    NODE_RECORD_EVENT,
                    &json!({"guest_id": self.plan.guest_id, "record": kind}),
                );
                self.retain_record(&kind, &value);
            }
        }
    }

    /// Retain a node's non-observation record (`leader`, `transport-loss`,
    /// `reopen`, `horizon`, `read`, `terminal`) on the serial console, so a
    /// campaign can attribute an incomplete run to the node's own view of its
    /// role, term and commit progress. The line is bounded by `MAX_LINE_BYTES`.
    fn retain_record(&self, kind: &str, value: &Value) {
        eprintln!(
            "molten-cohort: guest={} record={kind} {value}",
            self.plan.guest_id
        );
    }

    fn relay(&mut self, envelope: &Value) {
        if !self.profile_matched {
            self.producer.record_dropped(1);
            return;
        }
        let Ok(parts) = envelope_parts(envelope) else {
            self.producer.record_dropped(1);
            return;
        };
        let expected = self.producer.envelope(
            &parts.transition_class_ref,
            &parts.boundary_ref,
            Some(&parts.projection),
            self.producer.next_sequence(),
        );
        if expected.as_ref().ok() != Some(envelope) {
            eprintln!("molten-cohort: node envelope differs from the admitted producer envelope");
            self.producer.record_dropped(1);
            return;
        }
        if self
            .producer
            .observe(
                &parts.transition_class_ref,
                &parts.boundary_ref,
                Some(&parts.projection),
            )
            .is_ok()
        {
            self.relayed_since_start += 1;
        }
    }
}

fn kill(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

/// Sleep until the node writes output or `NODE_POLL_INTERVAL` passes. PID 1
/// shares the guest's one vCPU with the node, so it must not spin: a busy
/// relay steals the node's time and burns simulated exits.
fn wait_for_output(child: &Child) {
    let Some(stdout) = child.stdout.as_ref() else {
        std::thread::sleep(NODE_POLL_INTERVAL);
        return;
    };
    let mut poll = libc::pollfd {
        fd: stdout.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    let timeout = libc::c_int::try_from(NODE_POLL_INTERVAL.as_millis()).unwrap_or(libc::c_int::MAX);
    // Readiness, timeout and EINTR all return to the relay loop.
    let _ = unsafe { libc::poll(&mut poll, 1, timeout) };
}

fn run_node(launch: &Launch, plan: &GuestPlan, in_guest: bool) {
    let mut relay = NodeRelay {
        launch,
        plan,
        producer: producer(plan, launch),
        buffer: LineBuffer::default(),
        expected_profile: serde_json::to_value(&launch.observation_profile)
            .expect("admitted profile serializes"),
        profile_matched: false,
        relayed_since_start: 0,
        terminal: None,
        disturbed: false,
    };
    // A whole-VM restart reboots this wrapper from the boot snapshot: the VMM
    // carried the earlier stream, so the producer continues after it, and the
    // node recovers whatever state the data device kept.
    if in_guest {
        if let Some(next_sequence) = vmm_resume_sequence() {
            relay.producer.resume_at(next_sequence);
        }
    }
    // An unreadable data directory falls back to a fresh start, which the
    // node's own admission rejects if state is in fact retained.
    let start = boot_start(std::path::Path::new(&plan.data_dir)).unwrap_or(NodeStart::Fresh);
    let mut restarts = 0u32;
    let mut child = match relay.spawn(start) {
        Ok(child) => child,
        Err(error) => {
            cc_assert_unreachable!(
                "the molten cohort node could not be started",
                &json!({"error": error.to_string()})
            );
            relay.producer.drain(false);
            phase("drained", plan.guest_id, json!({"final": false}));
            return;
        }
    };
    let exit_code = loop {
        relay.pump(&mut child);
        match child.try_wait() {
            Ok(Some(status)) => {
                relay.pump(&mut child);
                break status.code();
            }
            Ok(None) => {}
            Err(error) => {
                eprintln!("molten-cohort: wait failed: {error}");
                relay.disturbed = true;
                kill(&mut child);
                break None;
            }
        }
        if in_guest {
            match chaoscontrol_sdk::process::poll_fault() {
                Ok(None) => {}
                Ok(Some(command)) if command.target == NODE_TARGET => {
                    send_event(
                        "molten-cohort.process-fault",
                        &json!({"guest_id": plan.guest_id, "request_id": command.request_id,
                                "action": format!("{:?}", command.action)}),
                    );
                    match command.action {
                        ProcessFaultAction::Kill => {
                            kill(&mut child);
                            break None;
                        }
                        ProcessFaultAction::Restart if restarts < launch.restart_limit => {
                            kill(&mut child);
                            relay.buffer.discard_partial();
                            restarts += 1;
                            match relay.spawn(NodeStart::Recover) {
                                Ok(next) => child = next,
                                Err(error) => {
                                    eprintln!("molten-cohort: restart failed: {error}");
                                    relay.disturbed = true;
                                    break None;
                                }
                            }
                        }
                        ProcessFaultAction::Restart | ProcessFaultAction::Pause => {
                            relay.disturbed = true;
                        }
                    }
                }
                Ok(Some(command)) => {
                    eprintln!("molten-cohort: unknown fault target {}", command.target);
                    relay.disturbed = true;
                }
                Err(error) => {
                    eprintln!("molten-cohort: process fault poll failed: {error}");
                    relay.disturbed = true;
                }
            }
        }
        progress();
        wait_for_output(&child);
    };
    relay.buffer.discard_partial();
    phase(
        "node-exited",
        plan.guest_id,
        json!({"exit_code": exit_code, "restarts": restarts}),
    );
    if exit_code == Some(2) {
        cc_assert_unreachable!(
            "the molten cohort node rejected its input before effects",
            &json!({"guest_id": plan.guest_id})
        );
    }
    let end = StreamEnd {
        exit_code,
        terminal: relay.terminal,
        relayed_since_start: relay.relayed_since_start,
        producer_dropped: relay.producer.dropped(),
        profile_matched: relay.profile_matched,
        disturbed: relay.disturbed,
    };
    let is_final = final_drain(end);
    relay.producer.drain(is_final);
    phase(
        "drained",
        plan.guest_id,
        json!({"final": is_final, "last_sequence": relay.producer.next_sequence() - 1,
               "dropped": relay.producer.dropped()}),
    );
    if is_final {
        cc_assert_reachable!("a molten cohort guest closed its stream with a final lossless drain");
    }
}

// ─── Kernel TCP and storage probe ──────────────────────────────────────

// r[impl chaoscontrol.molten_cohort.data_device]
fn storage_probe(plan: &GuestPlan) -> io::Result<()> {
    let path = format!("{}/probe-{}.bin", plan.data_dir, plan.guest_id);
    let payload: Vec<u8> = (0..PROBE_STORAGE_BYTES)
        .map(|index| (index as u32 ^ plan.guest_id) as u8)
        .collect();
    {
        let mut file = std::fs::File::create(&path)?;
        file.write_all(&payload)?;
        file.sync_all()?;
    }
    if std::fs::read(&path)? != payload {
        return Err(io::Error::other("data device read back different bytes"));
    }
    Ok(())
}

fn spend(budget: &mut u64) -> io::Result<()> {
    if *budget == 0 {
        return Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "probe budget spent",
        ));
    }
    *budget -= 1;
    progress();
    std::thread::sleep(PROBE_RETRY_DELAY);
    Ok(())
}

fn connect(address: SocketAddrV4, budget: &mut u64) -> io::Result<TcpStream> {
    loop {
        let fd = unsafe {
            libc::socket(
                libc::AF_INET,
                libc::SOCK_STREAM | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC,
                0,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let stream = unsafe { TcpStream::from_raw_fd(fd) };
        let mut sockaddr: libc::sockaddr_in = unsafe { std::mem::zeroed() };
        sockaddr.sin_family = libc::AF_INET as libc::sa_family_t;
        sockaddr.sin_port = address.port().to_be();
        sockaddr.sin_addr.s_addr = u32::from_ne_bytes(address.ip().octets());
        let rc = unsafe {
            libc::connect(
                fd,
                (&sockaddr as *const libc::sockaddr_in).cast(),
                std::mem::size_of::<libc::sockaddr_in>() as libc::socklen_t,
            )
        };
        if rc == 0 {
            return Ok(stream);
        }
        if io::Error::last_os_error().raw_os_error() != Some(libc::EINPROGRESS) {
            drop(stream);
            spend(budget)?;
            continue;
        }
        loop {
            let mut poll = libc::pollfd {
                fd,
                events: libc::POLLOUT,
                revents: 0,
            };
            if unsafe { libc::poll(&mut poll, 1, 0) } > 0 {
                break;
            }
            spend(budget)?;
        }
        match stream.take_error()? {
            None => return Ok(stream),
            Some(_) => {
                drop(stream);
                spend(budget)?;
            }
        }
    }
}

fn read_line(stream: &mut TcpStream, budget: &mut u64) -> io::Result<String> {
    let mut line = Vec::new();
    let mut byte = [0u8; 1];
    loop {
        match stream.read(&mut byte) {
            Ok(0) => return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "peer closed")),
            Ok(_) if byte[0] == b'\n' => {
                return String::from_utf8(line).map_err(|_| io::Error::other("probe line"))
            }
            Ok(_) => line.push(byte[0]),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => spend(budget)?,
            Err(error) => return Err(error),
        }
    }
}

fn write_line(stream: &mut TcpStream, line: &str, budget: &mut u64) -> io::Result<()> {
    let bytes = format!("{line}\n").into_bytes();
    let mut written = 0;
    while written < bytes.len() {
        match stream.write(&bytes[written..]) {
            Ok(count) => written += count,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => spend(budget)?,
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

/// Guest 0 serves one exchange per peer; every other guest connects once.
// r[impl chaoscontrol.molten_cohort.kernel_transport]
fn tcp_probe(launch: &Launch, plan: &GuestPlan) -> io::Result<Vec<u32>> {
    let mut budget = PROBE_RETRY_BUDGET;
    let server = plan.members[0];
    if plan.guest_id == 0 {
        let listener = TcpListener::bind(SocketAddrV4::new(plan.address, server.port()))?;
        listener.set_nonblocking(true)?;
        let mut peers = Vec::new();
        while peers.len() + 1 < launch.guest_count as usize {
            match listener.accept() {
                Ok((mut stream, from)) => {
                    stream.set_nonblocking(true)?;
                    let hello = read_line(&mut stream, &mut budget)?;
                    let peer: u32 = hello
                        .strip_prefix("probe ")
                        .and_then(|id| id.parse().ok())
                        .ok_or_else(|| io::Error::other("probe greeting"))?;
                    let expected = plan.members.get(peer as usize).map(|member| *member.ip());
                    if peer == 0
                        || peers.contains(&peer)
                        || expected.map(std::net::IpAddr::V4) != Some(from.ip())
                    {
                        return Err(io::Error::other("probe peer identity"));
                    }
                    write_line(&mut stream, &format!("ack {peer}"), &mut budget)?;
                    peers.push(peer);
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => spend(&mut budget)?,
                Err(error) => return Err(error),
            }
        }
        peers.sort_unstable();
        Ok(peers)
    } else {
        let mut stream = connect(server, &mut budget)?;
        write_line(
            &mut stream,
            &format!("probe {}", plan.guest_id),
            &mut budget,
        )?;
        let reply = read_line(&mut stream, &mut budget)?;
        if reply != format!("ack {}", plan.guest_id) {
            return Err(io::Error::other("probe acknowledgement"));
        }
        Ok(vec![0])
    }
}

/// Emit one committed-command chain observation per guest, so the probe
/// exercises the same VMM collection and intake path a Molten node uses.
fn probe_observation(plan: &GuestPlan, producer: &mut ProtocolObservationProducer) -> bool {
    use chaoscontrol_smr::observation::projection_ref;
    let workload = plan.probe_plan.as_ref().expect("probe mode has a workload");
    let Ok(digest) = chaoscontrol_smr::chain_transition(
        &workload.profile_ref,
        1,
        &workload.genesis_digest,
        PROBE_COMMAND,
    ) else {
        return false;
    };
    let projection = chaoscontrol_smr::ChainObservation {
        event_sequence: producer.next_sequence(),
        profile_ref: workload.profile_ref.clone(),
        replica_id: plan.participant.participant_ref["blake3:".len()..].to_string(),
        command_index: 1,
        prior_digest: workload.genesis_digest.clone(),
        digest,
        application_state_ref: projection_ref(PROBE_COMMAND),
    };
    let Ok(bytes) = serde_json::to_vec(&projection) else {
        return false;
    };
    producer
        .observe(
            &projection_ref(b"committed-apply"),
            &projection_ref(b"command-index:1"),
            Some(&bytes),
        )
        .is_ok()
}

fn run_probe(launch: &Launch, plan: &GuestPlan) {
    let mut producer = producer(plan, launch);
    let storage = storage_probe(plan);
    let tcp = tcp_probe(launch, plan);
    let storage_ok = storage.is_ok();
    let tcp_ok = tcp.is_ok();
    println!(
        "molten-cohort-probe guest={} tcp={} storage={} peers={:?}",
        plan.guest_id,
        if tcp_ok { "ok" } else { "failed" },
        if storage_ok { "ok" } else { "failed" },
        tcp.as_ref().ok()
    );
    if let Err(error) = &storage {
        eprintln!("molten-cohort: storage probe failed: {error}");
    }
    if let Err(error) = &tcp {
        eprintln!("molten-cohort: tcp probe failed: {error}");
    }
    cc_assert_always!(
        storage_ok,
        "the per-VM data device kept flushed probe bytes"
    );
    cc_assert_always!(
        tcp_ok,
        "kernel TCP crossed the virtio-net fabric between guests"
    );
    let observed = storage_ok && tcp_ok && probe_observation(plan, &mut producer);
    let is_final = observed && producer.dropped() == 0;
    producer.drain(is_final);
    phase(
        "drained",
        plan.guest_id,
        json!({"final": is_final, "mode": "kernel-tcp-probe"}),
    );
}

fn main() {
    let in_guest = std::env::var_os("CHAOSCONTROL_SDK_LOCAL_OUTPUT").is_none();
    if in_guest {
        guest_init();
    }
    let cmdline = std::fs::read_to_string("/proc/cmdline").unwrap_or_default();
    let Some(vm_id) = vm_id_from_cmdline(&cmdline) else {
        reject_launch("kernel command line has no vm_id".into())
    };
    let launch_path =
        std::env::var("MOLTEN_COHORT_LAUNCH").unwrap_or_else(|_| LAUNCH_PATH.to_owned());
    let launch = match std::fs::read(&launch_path)
        .map_err(|error| error.to_string())
        .and_then(|bytes| parse_launch(&bytes).map_err(|error| error.to_string()))
    {
        Ok(launch) => launch,
        Err(error) => reject_launch(error),
    };
    let plan = match admit(&launch, vm_id) {
        Ok(plan) => plan,
        Err(error) => reject_launch(error.to_string()),
    };
    phase(
        "boot",
        vm_id,
        json!({"mode": launch.mode, "guest_count": launch.guest_count}),
    );
    if let Err(error) = net::bring_up("lo")
        .and_then(|()| net::configure_ipv4("eth0", plan.address, SUBNET_PREFIX_LENGTH))
    {
        reject_launch(format!("network configuration failed: {error}"));
    }
    phase(
        "network-ready",
        vm_id,
        json!({"address": plan.address.to_string()}),
    );
    if let Err(error) = mount_data(&launch, &plan) {
        reject_launch(format!("data device mount failed: {error}"));
    }
    phase("storage-ready", vm_id, json!({"data_dir": plan.data_dir}));
    setup_complete(&json!({
        "workload": "molten-cohort",
        "guest_id": vm_id,
        "mode": launch.mode,
        "contract": "chaoscontrol.molten-cohort-guest.v1",
        "profile_ref": plan.profile_ref,
    }));
    match launch.mode {
        Mode::Node => run_node(&launch, &plan, in_guest),
        Mode::KernelTcpProbe => run_probe(&launch, &plan),
    }
    if in_guest {
        idle();
    }
}
