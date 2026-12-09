use super::*;
use crate::snapshot::{SnapshotMemory, PAGE_SIZE};
use crate::vm::diagnostic_fixtures::real_mode_test_vm;
use chaoscontrol_protocol::admission::token_for_descriptors;
use chaoscontrol_protocol::identity::{
    AssertionDescriptor, AssertionKind, AssertionLogicalKey, ASSERTION_IDENTITY_VERSION,
};
use chaoscontrol_protocol::transport::{
    encode_catalog_begin, encode_catalog_complete, encode_descriptor_frame, encode_event_frame,
    EventFrame,
};
use chaoscontrol_protocol::{
    HypercallPage, CMD_ASSERT_CATALOG_BEGIN, CMD_ASSERT_CATALOG_COMPLETE,
    CMD_ASSERT_CATALOG_DESCRIPTOR, CMD_ASSERT_REACHABLE, CMD_LIFECYCLE_SETUP_COMPLETE,
    HYPERCALL_PAGE_ADDR, STATUS_OK,
};
use std::sync::Arc;
use vm_memory::{Bytes, GuestAddress};

const TEST_MEMORY_BYTES: usize = 2 * 1024 * 1024;
const PAGE_A: usize = 2;
const PAGE_B: usize = 3;
const PAGE_C: usize = 4;

// Real-mode guest program at linear address 0x0:
//   mov dx, 0x0510        ; ba 10 05
//   mov byte [0x2000], 11 ; c6 06 00 20 11
//   out dx, al            ; ee              (exit 1: assertion checkpoint #1)
//   mov byte [0x3000], 22 ; c6 06 00 30 22
//   out dx, al            ; ee              (exit 2: assertion checkpoint #2)
//   mov byte [0x4000], 33 ; c6 06 00 40 33
//   out 0x10, al          ; e6 10           (exit 3: branch end marker)
const ASSERTION_CHECKPOINT_PROGRAM: &[u8] = &[
    0xba, 0x10, 0x05, 0xc6, 0x06, 0x00, 0x20, 0x11, 0xee, 0xc6, 0x06, 0x00, 0x30, 0x22, 0xee, 0xc6,
    0x06, 0x00, 0x40, 0x33, 0xe6, 0x10,
];

fn assertion_checkpoint_controller() -> SimulationController {
    let config = SimulationConfig {
        num_vms: 1,
        vm_config: VmConfig {
            memory_size: TEST_MEMORY_BYTES,
            ..VmConfig::default()
        },
        quantum: 64,
        kernel_path: dummy_kernel_path(),
        random_faults: false,
        ..SimulationConfig::default()
    };
    let mut vm = real_mode_test_vm(TEST_MEMORY_BYTES, ASSERTION_CHECKPOINT_PROGRAM);

    let descriptor = AssertionDescriptor {
        identity_version: ASSERTION_IDENTITY_VERSION,
        namespace: "org.onixresearch.vmm-tests".to_string(),
        logical_key: AssertionLogicalKey::Stable {
            key: "checkpoint-hit".to_string(),
        },
        compatibility_id: Some(1),
        kind: AssertionKind::Reachable,
        message: "checkpoint-hit".to_string(),
        source_file: "assertion_checkpoint_memory.rs".to_string(),
        source_line: 1,
        source_column: 1,
        guest: "test-guest".to_string(),
        category: "checkpoint".to_string(),
    };
    let token = token_for_descriptors(core::slice::from_ref(&descriptor)).expect("catalog token");
    let fingerprint = descriptor.fingerprint().expect("descriptor fingerprint");

    let mut begin = HypercallPage::zeroed();
    begin.command = CMD_ASSERT_CATALOG_BEGIN;
    begin.id = 1;
    begin.payload_len = encode_catalog_begin(&mut begin.payload).expect("encode begin") as u16;
    assert_eq!(vm.fault_engine_mut().handle_hypercall(&begin).1, STATUS_OK);

    let mut desc_page = HypercallPage::zeroed();
    desc_page.command = CMD_ASSERT_CATALOG_DESCRIPTOR;
    desc_page.id = 1;
    desc_page.payload_len =
        encode_descriptor_frame(&descriptor, &mut desc_page.payload).expect("encode desc") as u16;
    assert_eq!(
        vm.fault_engine_mut().handle_hypercall(&desc_page).1,
        STATUS_OK
    );

    let mut complete = HypercallPage::zeroed();
    complete.command = CMD_ASSERT_CATALOG_COMPLETE;
    complete.id = 1;
    complete.payload_len =
        encode_catalog_complete(token, &mut complete.payload).expect("encode complete") as u16;
    assert_eq!(
        vm.fault_engine_mut().handle_hypercall(&complete).1,
        STATUS_OK
    );

    let mut setup = HypercallPage::zeroed();
    setup.command = CMD_LIFECYCLE_SETUP_COMPLETE;
    assert_eq!(vm.fault_engine_mut().handle_hypercall(&setup).1, STATUS_OK);

    let mut event_page = HypercallPage::zeroed();
    event_page.command = CMD_ASSERT_REACHABLE;
    event_page.id = 1;
    let frame = EventFrame {
        catalog_token: token,
        fingerprint,
        kind: AssertionKind::Reachable,
        details: Vec::new(),
    };
    event_page.payload_len =
        encode_event_frame(&frame, &mut event_page.payload).expect("encode event") as u16;
    let page_bytes = unsafe {
        core::slice::from_raw_parts(
            &event_page as *const HypercallPage as *const u8,
            core::mem::size_of::<HypercallPage>(),
        )
    };
    vm.memory()
        .inner()
        .write_slice(page_bytes, GuestAddress(HYPERCALL_PAGE_ADDR))
        .expect("write hypercall page");

    let mut fault_engine = FaultEngine::new(fault_engine_config(&config));
    fault_engine.begin_run();
    fault_engine.force_setup_complete();

    SimulationController {
        vms: vec![VmSlot {
            vm,
            status: VmStatus::Running,
            inbox: VecDeque::new(),
            disk_faults: DiskFaultFlags::default(),
            tsc_skew: 0,
            memory_limit_bytes: None,
            memory_limit_release_at_tick: None,
            initial_snapshot: None,
            vcpu_stall_until: std::collections::BTreeMap::new(),
            cpu_throttle: None,
            clock_freeze: None,
            clock_jitter_bound: 0,
            process_fault_attempt: None,
            trial_boot: TrialBootState::default(),
        }],
        fault_engine,
        network: NetworkFabric::new(1, config.seed),
        virtual_relay: VirtualRelayState::new(),
        tick: 0,
        quantum: config.quantum,
        config,
        guest_artifact_ids: Vec::new(),
        vm_memory_bases: vec![None],
        fault_application_policy: FaultApplicationPolicy::default(),
        custom_effect_adapter: None,
        fault_operation_sequence: 0,
        pending_process_observations: VecDeque::new(),
        assertion_checkpoints: Vec::new(),
        round_poison: None,
    }
}

#[test]
fn assertion_checkpoints_capture_incremental_overlays_preserving_cumulative_dirty_pages() {
    let mut controller = assertion_checkpoint_controller();
    let mut bootstrap = controller.snapshot_all().expect("capture bootstrap");
    let expected_base = bootstrap.vm_snapshots[0].0.memory.materialize();

    let bases = SimulationController::extract_memory_bases_in_place(&mut bootstrap);
    assert_eq!(bases.len(), 1);
    assert!(bases[0].as_slice() == expected_base.as_slice());
    match &bootstrap.vm_snapshots[0].0.memory {
        SnapshotMemory::Overlay { base, dirty_pages } => {
            assert!(Arc::ptr_eq(base, &bases[0]));
            assert!(dirty_pages.is_empty());
        }
        SnapshotMemory::Full(_) => panic!("bootstrap snapshot must be converted to an overlay"),
    }

    controller.set_memory_bases(bases.clone());
    controller
        .restore_all_incremental(&bootstrap)
        .expect("restore bootstrap overlay");
    controller.configure_assertion_checkpoint_stop(true, 8);

    let (exits, halted) = controller
        .run_vcpu_with_assertion_checkpoints(0, 3)
        .expect("run guest through two assertion checkpoints");
    assert!(!halted);
    assert_eq!(exits, 3);

    let checkpoints = controller.take_assertion_checkpoints();
    assert_eq!(checkpoints.len(), 2);

    // Checkpoint 1: Overlay sharing bases[0], with page A dirtied and B/C clean.
    match &checkpoints[0].snapshot.vm_snapshots[0].0.memory {
        SnapshotMemory::Overlay { base, dirty_pages } => {
            assert!(Arc::ptr_eq(base, &bases[0]));
            assert!(dirty_pages.contains_key(&PAGE_A));
            assert!(!dirty_pages.contains_key(&PAGE_B));
            assert!(!dirty_pages.contains_key(&PAGE_C));
        }
        SnapshotMemory::Full(_) => panic!("checkpoint 1 must use incremental overlay"),
    }
    let cp1_mem = checkpoints[0].snapshot.vm_snapshots[0]
        .0
        .memory
        .materialize();
    assert_eq!(cp1_mem[PAGE_A * PAGE_SIZE], 0x11);
    assert_eq!(cp1_mem[PAGE_B * PAGE_SIZE], 0x00);
    assert_eq!(cp1_mem[PAGE_C * PAGE_SIZE], 0x00);

    // Checkpoint 2: Overlay sharing bases[0], preserving page A AND page B.
    match &checkpoints[1].snapshot.vm_snapshots[0].0.memory {
        SnapshotMemory::Overlay { base, dirty_pages } => {
            assert!(Arc::ptr_eq(base, &bases[0]));
            assert!(dirty_pages.contains_key(&PAGE_A));
            assert!(dirty_pages.contains_key(&PAGE_B));
            assert!(!dirty_pages.contains_key(&PAGE_C));
        }
        SnapshotMemory::Full(_) => panic!("checkpoint 2 must use incremental overlay"),
    }
    let cp2_mem = checkpoints[1].snapshot.vm_snapshots[0]
        .0
        .memory
        .materialize();
    assert_eq!(cp2_mem[PAGE_A * PAGE_SIZE], 0x11);
    assert_eq!(cp2_mem[PAGE_B * PAGE_SIZE], 0x22);
    assert_eq!(cp2_mem[PAGE_C * PAGE_SIZE], 0x00);

    // End-of-branch incremental capture preserves all three pages and matches full snapshot.
    let full_end = controller.snapshot_all().expect("full end snapshot");
    let (incr_end, _) = controller
        .snapshot_all_incremental()
        .expect("incremental end snapshot");
    assert!(
        incr_end.vm_snapshots[0].0.memory.materialize()
            == full_end.vm_snapshots[0].0.memory.materialize()
    );
    let end_mem = incr_end.vm_snapshots[0].0.memory.materialize();
    assert_eq!(end_mem[PAGE_A * PAGE_SIZE], 0x11);
    assert_eq!(end_mem[PAGE_B * PAGE_SIZE], 0x22);
    assert_eq!(end_mem[PAGE_C * PAGE_SIZE], 0x33);

    // Restoring checkpoint 1 incrementally reverts pages B and C while keeping page A.
    controller
        .restore_all_incremental(&checkpoints[0].snapshot)
        .expect("restore assertion checkpoint 1");
    let restored_cp1 = controller
        .snapshot_all()
        .expect("snapshot restored checkpoint 1");
    assert!(restored_cp1.vm_snapshots[0].0.memory.materialize() == cp1_mem);
}

#[test]
fn assertion_checkpoints_fall_back_to_full_snapshot_when_memory_bases_unset() {
    let mut controller = assertion_checkpoint_controller();
    controller.configure_assertion_checkpoint_stop(true, 8);

    let (exits, halted) = controller
        .run_vcpu_with_assertion_checkpoints(0, 3)
        .expect("run guest without memory bases");
    assert!(!halted);
    assert_eq!(exits, 3);

    let checkpoints = controller.take_assertion_checkpoints();
    assert_eq!(checkpoints.len(), 2);
    for checkpoint in &checkpoints {
        assert!(matches!(
            checkpoint.snapshot.vm_snapshots[0].0.memory,
            SnapshotMemory::Full(_)
        ));
    }
    let cp1_mem = checkpoints[0].snapshot.vm_snapshots[0]
        .0
        .memory
        .materialize();
    assert_eq!(cp1_mem[PAGE_A * PAGE_SIZE], 0x11);
    assert_eq!(cp1_mem[PAGE_B * PAGE_SIZE], 0x00);

    let cp2_mem = checkpoints[1].snapshot.vm_snapshots[0]
        .0
        .memory
        .materialize();
    assert_eq!(cp2_mem[PAGE_A * PAGE_SIZE], 0x11);
    assert_eq!(cp2_mem[PAGE_B * PAGE_SIZE], 0x22);
    assert_eq!(cp2_mem[PAGE_C * PAGE_SIZE], 0x00);
}
