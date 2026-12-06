//! KVM regressions for base-relative incremental memory across sibling branches.

use super::*;
use crate::snapshot::{SnapshotMemory, VmSnapshot, PAGE_SIZE};
use std::collections::BTreeMap;
use std::sync::Arc;
use vm_memory::{Bytes, GuestAddress};

const TEST_MEMORY_BYTES: usize = 2 * 1024 * 1024;
const TEST_LINEAGE_DEPTH: usize = 4;
const DATA_FIRST_PAGE: usize = 2;
const OUTPUT_PORT: u16 = 0x10;
const GUEST_RFLAGS_RESERVED: u64 = 2;
// mov byte [bx], al; out 0x10, al; jmp 0. Only the guest writes data pages.
const STORE_AND_OUTPUT: [u8; 6] = [0x88, 0x07, 0xe6, 0x10, 0xeb, 0xfa];

fn harness() -> (DeterministicVm, VmSnapshot, Arc<Vec<u8>>) {
    let mut vm = DeterministicVm::new(VmConfig {
        memory_size: TEST_MEMORY_BYTES,
        ..VmConfig::default()
    })
    .expect("create incremental snapshot VM");
    vm.memory
        .inner()
        .write_slice(&STORE_AND_OUTPUT, GuestAddress(0))
        .expect("install fixed guest program");
    vm.memory
        .inner()
        .write_slice(&[0x3c], GuestAddress(PAGE_SIZE as u64))
        .expect("install unchanged base sentinel");
    let mut sregs = vm.vcpus[0].get_sregs().expect("read real-mode state");
    sregs.cs.base = 0;
    sregs.cs.selector = 0;
    sregs.ds.base = 0;
    sregs.ds.selector = 0;
    vm.vcpus[0].set_sregs(&sregs).expect("set real-mode state");
    let mut regs = vm.vcpus[0].get_regs().expect("read guest registers");
    regs.rip = 0;
    regs.rflags = GUEST_RFLAGS_RESERVED;
    vm.vcpus[0].set_regs(&regs).expect("set guest registers");
    let bootstrap = vm.snapshot().expect("capture bootstrap state");
    let base = Arc::new(bootstrap.memory.materialize());
    vm.read_guest_dirty_bitmap()
        .expect("drain initial dirty log before binding the base");
    (vm, bootstrap, base)
}

fn guest_store(vm: &mut DeterministicVm, page: usize, value: u8) {
    let mut regs = vm.vcpus[0].get_regs().expect("read guest registers");
    regs.rip = 0;
    regs.rbx = (page * PAGE_SIZE) as u64;
    regs.rax = u64::from(value);
    vm.vcpus[0].set_regs(&regs).expect("select guest store");
    match vm.vcpus[0].run().expect("execute guest store") {
        VcpuExit::IoOut(port, bytes) => {
            assert_eq!(port, OUTPUT_PORT);
            assert_eq!(bytes, &[value]);
        }
        other => panic!("expected store acknowledgement, got {other:?}"),
    }
    vm.vcpus[0].set_kvm_immediate_exit(1);
    let completed = match vm.vcpus[0].run() {
        Ok(VcpuExit::Intr) => true,
        Err(error) => error.errno() == libc::EINTR,
        Ok(_) => false,
    };
    vm.vcpus[0].set_kvm_immediate_exit(0);
    assert!(completed, "complete pending output before snapshot");
}

// r[verify chaoscontrol.deterministic_snapshots.complete_state]
// r[verify chaoscontrol.deterministic_snapshots.validation]
#[test]
fn incremental_lineage_matches_full_memory_through_depth_four() {
    let (mut vm, bootstrap, base) = harness();
    let mut parent = bootstrap;
    for depth in 1..=TEST_LINEAGE_DEPTH {
        vm.restore_incremental(&parent, &base)
            .expect("restore incremental parent");
        guest_store(&mut vm, DATA_FIRST_PAGE + depth - 1, depth as u8);
        let full = vm.snapshot().expect("capture full reference");
        let (incremental, _) = vm
            .snapshot_incremental(&base)
            .expect("capture complete incremental lineage");
        let actual = incremental.memory.materialize();
        let expected = full.memory.materialize();
        assert!(
            actual == expected,
            "incremental memory differs from full reference at depth {depth}"
        );
        parent = incremental;
    }
}

// r[verify chaoscontrol.deterministic_snapshots.complete_state]
#[test]
fn sibling_restore_reverts_guest_writes_without_an_intervening_capture() {
    let (mut vm, mut parent, base) = harness();
    parent.memory = SnapshotMemory::Overlay {
        base: Arc::clone(&base),
        dirty_pages: BTreeMap::new(),
    };
    vm.restore_incremental(&parent, &base)
        .expect("restore empty parent");
    guest_store(&mut vm, DATA_FIRST_PAGE, 0xa5);
    vm.restore_incremental(&parent, &base)
        .expect("restore sibling from same parent");
    let actual = vm.snapshot().expect("capture restored sibling");
    assert!(
        actual.memory.materialize() == *base,
        "sibling retained a guest-written page outside its parent overlay"
    );
}

#[test]
fn rejected_base_sizes_preserve_guest_memory_and_pending_dirty_pages() {
    let (mut vm, parent, base) = harness();
    guest_store(&mut vm, DATA_FIRST_PAGE, 0xa5);
    let short_base = Arc::new(base[..base.len() - PAGE_SIZE].to_vec());
    assert!(matches!(
        vm.snapshot_incremental(&short_base),
        Err(VmError::Snapshot { .. })
    ));
    let (captured, _) = vm
        .snapshot_incremental(&base)
        .expect("capture after rejection");
    assert_eq!(
        captured.memory.materialize()[DATA_FIRST_PAGE * PAGE_SIZE],
        0xa5
    );
    assert!(matches!(
        vm.restore_incremental(&parent, &short_base),
        Err(VmError::Snapshot { .. })
    ));
    let unchanged = vm.snapshot().expect("capture after rejected restore");
    assert!(unchanged.memory.materialize() == captured.memory.materialize());
    vm.restore_incremental(&parent, &base)
        .expect("valid restore remains admitted");
    assert!(
        vm.snapshot()
            .expect("capture restored base")
            .memory
            .materialize()
            == *base
    );
}

#[test]
fn full_restore_of_overlay_installs_its_base_on_a_fresh_vm() {
    let (mut source, _, base) = harness();
    guest_store(&mut source, DATA_FIRST_PAGE, 0xa5);
    let (parent, _) = source
        .snapshot_incremental(&base)
        .expect("capture overlay parent");
    let mut fresh = DeterministicVm::new(VmConfig {
        memory_size: TEST_MEMORY_BYTES,
        ..VmConfig::default()
    })
    .expect("create fresh restore target");
    fresh
        .restore(&parent)
        .expect("restore complete overlay on fresh VM");
    let actual = fresh.snapshot().expect("capture fresh restored memory");
    assert!(actual.memory.materialize() == parent.memory.materialize());
}

#[test]
fn incremental_capture_after_full_overlay_restore_retains_parent_pages() {
    let (mut vm, _, base) = harness();
    guest_store(&mut vm, DATA_FIRST_PAGE, 0xa5);
    let (parent, _) = vm
        .snapshot_incremental(&base)
        .expect("capture overlay parent");
    vm.restore(&parent).expect("full restore of overlay parent");
    let (child, _) = vm
        .snapshot_incremental(&base)
        .expect("capture unchanged child");
    assert!(child.memory.materialize() == parent.memory.materialize());
}

#[test]
fn incremental_capture_and_sibling_restore_after_full_image_keep_exact_memory() {
    let (mut vm, bootstrap, base) = harness();
    guest_store(&mut vm, DATA_FIRST_PAGE, 0xa5);
    let parent = vm.snapshot().expect("capture non-base full parent");
    vm.restore(&parent).expect("restore non-base full parent");
    let (child, _) = vm
        .snapshot_incremental(&base)
        .expect("capture full-parent child");
    assert!(child.memory.materialize() == parent.memory.materialize());
    vm.restore_incremental(&bootstrap, &base)
        .expect("restore bootstrap sibling");
    assert!(
        vm.snapshot()
            .expect("capture bootstrap sibling")
            .memory
            .materialize()
            == *base
    );
    vm.restore_incremental(&parent, &base)
        .expect("incremental restore of full parent");
    let (child, _) = vm
        .snapshot_incremental(&base)
        .expect("capture incrementally restored full parent");
    assert!(child.memory.materialize() == parent.memory.materialize());
}

#[test]
fn public_dirty_log_observation_preserves_incremental_memory() {
    let (mut vm, _, base) = harness();
    guest_store(&mut vm, DATA_FIRST_PAGE, 0xa5);
    let expected = vm
        .snapshot()
        .expect("capture full reference before dirty read");
    let bitmap = vm.get_dirty_bitmap().expect("observe guest dirty pages");
    assert_ne!(
        bitmap[DATA_FIRST_PAGE / 64] & (1 << (DATA_FIRST_PAGE % 64)),
        0
    );
    let (child, _) = vm
        .snapshot_incremental(&base)
        .expect("capture after public dirty read");
    assert!(child.memory.materialize() == expected.memory.materialize());
}

#[test]
fn single_vcpu_run_bounded_reaches_real_output_and_commits_guest_store() {
    const STORED_VALUE: u8 = 0xa5;
    // A leaked SMP single-step returns after MOV instead of the caller's OUT bound.
    let (mut vm, _, _) = harness();
    let address = (DATA_FIRST_PAGE * PAGE_SIZE) as u64;
    let mut regs = vm.vcpus[0].get_regs().expect("read initial registers");
    regs.rbx = address;
    regs.rax = u64::from(STORED_VALUE);
    vm.vcpus[0].set_regs(&regs).expect("select guest store");

    let (exits, halted) = vm.run_bounded(1).expect("run to one ordinary guest exit");

    assert_eq!(
        vm.io_exit_count, 1,
        "one-real-exit budget stopped before OUT"
    );
    assert_eq!(exits, 1);
    assert!(!halted);
    assert_eq!(
        vm.read_guest_memory(address, 1)
            .expect("read committed guest store"),
        [STORED_VALUE],
    );
}

#[test]
fn uart_restore_does_not_reassert_an_already_delivered_interrupt() {
    const SERVICE_EXITS: u64 = 1000;
    const ISR_ADDRESS: u16 = 0x100;
    const IRQ4_VECTOR: u64 = 0x24;
    // Initialize the master PIC, unmask IRQ4, enable UART THRE, write one byte,
    // then acknowledge guest I/O forever. The ISR deliberately leaves IIR pending.
    const PROGRAM: &[u8] = &[
        0xfa, 0xb0, 0x11, 0xe6, 0x20, 0xb0, 0x20, 0xe6, 0x21, 0xb0, 0x04, 0xe6, 0x21, 0xb0, 0x01,
        0xe6, 0x21, 0xb0, 0xef, 0xe6, 0x21, 0xba, 0xf9, 0x03, 0xb0, 0x02, 0xee, 0xba, 0xf8, 0x03,
        0xb0, b'a', 0xee, 0xfb, 0x90, 0xe6, 0x10, 0xeb, 0xfb,
    ];
    // push ax; inc byte [bx]; send EOI; pop ax; iret.
    const ISR: &[u8] = &[0x50, 0xfe, 0x07, 0xb0, 0x20, 0xe6, 0x20, 0x58, 0xcf];
    let (mut vm, _, _) = harness();
    vm.write_guest_memory(0, PROGRAM)
        .expect("install serial guest");
    vm.write_guest_memory(u64::from(ISR_ADDRESS), ISR)
        .expect("install IRQ4 handler");
    vm.write_guest_memory(
        IRQ4_VECTOR * 4,
        &[ISR_ADDRESS as u8, (ISR_ADDRESS >> 8) as u8, 0, 0],
    )
    .expect("install IRQ4 vector");
    let address = (DATA_FIRST_PAGE * PAGE_SIZE) as u64;
    let mut regs = vm.vcpus[0].get_regs().expect("read guest registers");
    regs.rbx = address;
    vm.vcpus[0].set_regs(&regs).expect("select IRQ counter");
    vm.run_bounded(SERVICE_EXITS)
        .expect("service original UART interrupt");
    assert_eq!(
        vm.read_guest_memory(address, 1).expect("read ISR counter"),
        [1]
    );
    let parent = vm
        .snapshot()
        .expect("capture acknowledged IRQ with pending UART condition");
    let mut fresh = DeterministicVm::new(VmConfig {
        memory_size: TEST_MEMORY_BYTES,
        ..VmConfig::default()
    })
    .expect("create fresh serial VM");
    for controller in [&mut vm, &mut fresh] {
        controller.restore(&parent).expect("restore serial parent");
        controller
            .run_bounded(SERVICE_EXITS)
            .expect("continue serial parent");
        assert_eq!(
            controller
                .read_guest_memory(address, 1)
                .expect("read restored ISR counter"),
            [1],
            "restoring a pending UART condition fabricated another interrupt edge"
        );
    }
}

#[test]
fn multiple_mid_branch_incremental_snapshots_preserve_all_earlier_dirty_pages() {
    let (mut vm, bootstrap, base) = harness();
    vm.restore_incremental(&bootstrap, &base)
        .expect("restore bootstrap base");

    guest_store(&mut vm, DATA_FIRST_PAGE, 0x11);
    let expected_cp1 = vm.snapshot().expect("full reference at checkpoint 1");
    let (cp1, _) = vm
        .snapshot_incremental(&base)
        .expect("incremental snapshot at checkpoint 1");
    match &cp1.memory {
        SnapshotMemory::Overlay {
            base: snap_base, ..
        } => assert!(Arc::ptr_eq(snap_base, &base)),
        SnapshotMemory::Full(_) => panic!("checkpoint 1 must be an incremental overlay"),
    }
    assert!(cp1.memory.materialize() == expected_cp1.memory.materialize());

    guest_store(&mut vm, DATA_FIRST_PAGE + 1, 0x22);
    let expected_cp2 = vm.snapshot().expect("full reference at checkpoint 2");
    let (cp2, _) = vm
        .snapshot_incremental(&base)
        .expect("incremental snapshot at checkpoint 2");
    match &cp2.memory {
        SnapshotMemory::Overlay {
            base: snap_base, ..
        } => assert!(Arc::ptr_eq(snap_base, &base)),
        SnapshotMemory::Full(_) => panic!("checkpoint 2 must be an incremental overlay"),
    }
    let cp2_mem = cp2.memory.materialize();
    assert_eq!(cp2_mem[DATA_FIRST_PAGE * PAGE_SIZE], 0x11);
    assert_eq!(cp2_mem[(DATA_FIRST_PAGE + 1) * PAGE_SIZE], 0x22);
    assert!(cp2_mem == expected_cp2.memory.materialize());

    guest_store(&mut vm, DATA_FIRST_PAGE + 2, 0x33);
    let expected_end = vm.snapshot().expect("full reference at branch end");
    let (end_snap, _) = vm
        .snapshot_incremental(&base)
        .expect("incremental snapshot at branch end");
    let end_mem = end_snap.memory.materialize();
    assert_eq!(end_mem[DATA_FIRST_PAGE * PAGE_SIZE], 0x11);
    assert_eq!(end_mem[(DATA_FIRST_PAGE + 1) * PAGE_SIZE], 0x22);
    assert_eq!(end_mem[(DATA_FIRST_PAGE + 2) * PAGE_SIZE], 0x33);
    assert!(end_mem == expected_end.memory.materialize());

    vm.restore_incremental(&cp1, &base)
        .expect("restore mid-branch checkpoint 1");
    let restored_cp1 = vm.snapshot().expect("capture restored checkpoint 1");
    assert!(restored_cp1.memory.materialize() == expected_cp1.memory.materialize());

    vm.restore_incremental(&cp2, &base)
        .expect("restore mid-branch checkpoint 2");
    let restored_cp2 = vm.snapshot().expect("capture restored checkpoint 2");
    assert!(restored_cp2.memory.materialize() == expected_cp2.memory.materialize());
}

#[test]
fn host_dma_multipage_writes_are_captured_and_reverted_across_incremental_branches() {
    let (mut vm, mut parent, base) = harness();
    parent.memory = SnapshotMemory::Overlay {
        base: Arc::clone(&base),
        dirty_pages: BTreeMap::new(),
    };
    vm.restore_incremental(&parent, &base)
        .expect("restore clean overlay parent");

    // Host write starting near the end of page 10 and spanning pages 10, 11, and 12.
    const START_PAGE: usize = 10;
    let start_addr = (START_PAGE * PAGE_SIZE + 3072) as u64;
    let payload = vec![0x5Du8; 2 * PAGE_SIZE];
    vm.write_guest_memory(start_addr, &payload)
        .expect("host write spanning three pages");

    let dirty = vm
        .get_dirty_bitmap()
        .expect("dirty bitmap includes host writes");
    let dirty_indices: Vec<usize> = crate::vm_core::dirty_page_indices(&dirty).collect();
    assert_eq!(
        dirty_indices,
        vec![START_PAGE, START_PAGE + 1, START_PAGE + 2],
        "multi-page host write must mark every touched 4 KiB page dirty"
    );

    let full = vm.snapshot().expect("capture full reference");
    let (incremental, _) = vm
        .snapshot_incremental(&base)
        .expect("capture incremental snapshot with host writes");
    assert!(
        incremental.memory.materialize() == full.memory.materialize(),
        "incremental snapshot omitted host-written pages"
    );

    // Sibling restore back to clean parent must revert all host-written pages.
    vm.restore_incremental(&parent, &base)
        .expect("restore sibling parent");
    assert!(
        vm.snapshot()
            .expect("capture reverted sibling")
            .memory
            .materialize()
            == *base,
        "sibling restore retained host-written pages outside parent overlay"
    );
}

#[test]
fn virtio_block_dma_used_ring_survives_multi_round_incremental_snapshot_restore() {
    use crate::devices::virtio_block::VirtioBlock;
    use crate::devices::virtio_chain::{VIRTQ_DESC_F_NEXT, VIRTQ_DESC_F_WRITE};
    use crate::devices::virtio_mmio::{
        VIRTIO_MMIO_DRIVER_FEATURES, VIRTIO_MMIO_DRIVER_FEATURES_SEL, VIRTIO_MMIO_QUEUE_DESC_HIGH,
        VIRTIO_MMIO_QUEUE_DESC_LOW, VIRTIO_MMIO_QUEUE_DEVICE_HIGH, VIRTIO_MMIO_QUEUE_DEVICE_LOW,
        VIRTIO_MMIO_QUEUE_DRIVER_HIGH, VIRTIO_MMIO_QUEUE_DRIVER_LOW, VIRTIO_MMIO_QUEUE_NUM,
        VIRTIO_MMIO_QUEUE_READY, VIRTIO_MMIO_QUEUE_SEL, VIRTIO_MMIO_STATUS,
    };
    use crate::devices::virtio_request::{BLOCK_HEADER_BYTES, VIRTIO_BLK_T_IN};

    const QUEUE_SIZE: u32 = 8;
    const DESC_ADDR: u64 = 16 * PAGE_SIZE as u64;
    const AVAIL_ADDR: u64 = 17 * PAGE_SIZE as u64;
    const USED_ADDR: u64 = 18 * PAGE_SIZE as u64;
    const HEADER_ADDR: u64 = 19 * PAGE_SIZE as u64;
    // Start at offset +3072 on page 20 so a 6144-byte read crosses pages 20, 21, and 22.
    const DATA_ADDR: u64 = 20 * PAGE_SIZE as u64 + 3072;
    const DATA_LEN: usize = 6144;
    const STATUS_ADDR: u64 = 23 * PAGE_SIZE as u64;

    let (mut vm, _, _) = harness();

    // Populate two distinct multi-page regions on the virtio-blk disk.
    let disk_pattern_a: Vec<u8> = (0..DATA_LEN)
        .map(|i| ((i * 3 + 0x11) & 0xFF) as u8)
        .collect();
    let disk_pattern_b: Vec<u8> = (0..DATA_LEN)
        .map(|i| ((i * 7 + 0xA5) & 0xFF) as u8)
        .collect();
    {
        let block = vm.virtio_devices[0]
            .backend_mut()
            .as_any_mut()
            .downcast_mut::<VirtioBlock>()
            .expect("device 0 is virtio-blk");
        block
            .disk_mut()
            .write(0, &disk_pattern_a)
            .expect("seed sector 0..12");
        block
            .disk_mut()
            .write(DATA_LEN as u64, &disk_pattern_b)
            .expect("seed sector 12..24");
    }

    // Configure and activate virtio-blk queue 0 through MMIO registers.
    let write_mmio = |vm: &mut DeterministicVm, offset: u64, value: u32| {
        let mem = vm.memory.inner();
        vm.virtio_devices[0]
            .write(offset, &value.to_le_bytes(), mem)
            .expect("virtio mmio register write");
    };
    write_mmio(&mut vm, VIRTIO_MMIO_STATUS, 1); // ACKNOWLEDGE
    write_mmio(&mut vm, VIRTIO_MMIO_STATUS, 3); // DRIVER
    write_mmio(&mut vm, VIRTIO_MMIO_DRIVER_FEATURES_SEL, 0);
    write_mmio(&mut vm, VIRTIO_MMIO_DRIVER_FEATURES, 0);
    write_mmio(&mut vm, VIRTIO_MMIO_DRIVER_FEATURES_SEL, 1);
    write_mmio(&mut vm, VIRTIO_MMIO_DRIVER_FEATURES, 1); // VIRTIO_F_VERSION_1
    write_mmio(&mut vm, VIRTIO_MMIO_STATUS, 11); // FEATURES_OK
    write_mmio(&mut vm, VIRTIO_MMIO_QUEUE_SEL, 0);
    write_mmio(&mut vm, VIRTIO_MMIO_QUEUE_NUM, QUEUE_SIZE);
    write_mmio(&mut vm, VIRTIO_MMIO_QUEUE_DESC_LOW, DESC_ADDR as u32);
    write_mmio(
        &mut vm,
        VIRTIO_MMIO_QUEUE_DESC_HIGH,
        (DESC_ADDR >> 32) as u32,
    );
    write_mmio(&mut vm, VIRTIO_MMIO_QUEUE_DRIVER_LOW, AVAIL_ADDR as u32);
    write_mmio(
        &mut vm,
        VIRTIO_MMIO_QUEUE_DRIVER_HIGH,
        (AVAIL_ADDR >> 32) as u32,
    );
    write_mmio(&mut vm, VIRTIO_MMIO_QUEUE_DEVICE_LOW, USED_ADDR as u32);
    write_mmio(
        &mut vm,
        VIRTIO_MMIO_QUEUE_DEVICE_HIGH,
        (USED_ADDR >> 32) as u32,
    );
    write_mmio(&mut vm, VIRTIO_MMIO_QUEUE_READY, 1);
    write_mmio(&mut vm, VIRTIO_MMIO_STATUS, 15); // DRIVER_OK

    // Install descriptor chain: 0 = header (RO) -> 1 = data buffer (WO, 6144 B) -> 2 = status (WO).
    let write_desc =
        |vm: &DeterministicVm, idx: u64, addr: u64, len: u32, flags: u16, next: u16| {
            let base = DESC_ADDR + idx * 16;
            let mem = vm.memory.inner();
            mem.write_obj(addr, GuestAddress(base)).unwrap();
            mem.write_obj(len, GuestAddress(base + 8)).unwrap();
            mem.write_obj(flags, GuestAddress(base + 12)).unwrap();
            mem.write_obj(next, GuestAddress(base + 14)).unwrap();
        };
    write_desc(
        &vm,
        0,
        HEADER_ADDR,
        BLOCK_HEADER_BYTES,
        VIRTQ_DESC_F_NEXT,
        1,
    );
    write_desc(
        &vm,
        1,
        DATA_ADDR,
        DATA_LEN as u32,
        VIRTQ_DESC_F_WRITE | VIRTQ_DESC_F_NEXT,
        2,
    );
    write_desc(&vm, 2, STATUS_ADDR, 1, VIRTQ_DESC_F_WRITE, 0);

    let submit_block_read = |vm: &mut DeterministicVm, sector: u64, next_avail_idx: u16| {
        {
            let mem = vm.memory.inner();
            mem.write_obj(VIRTIO_BLK_T_IN, GuestAddress(HEADER_ADDR))
                .unwrap();
            mem.write_obj(0u32, GuestAddress(HEADER_ADDR + 4)).unwrap();
            mem.write_obj(sector, GuestAddress(HEADER_ADDR + 8))
                .unwrap();
            mem.write_obj(0xFFu8, GuestAddress(STATUS_ADDR)).unwrap();
            let ring_slot = u64::from((next_avail_idx - 1) % (QUEUE_SIZE as u16));
            mem.write_obj(0u16, GuestAddress(AVAIL_ADDR + 4 + ring_slot * 2))
                .unwrap();
            mem.write_obj(next_avail_idx, GuestAddress(AVAIL_ADDR + 2))
                .unwrap();
        }
        let completed = vm.virtio_devices[0].process_queue(0, vm.memory.inner());
        assert!(completed, "virtio-blk read must complete");
        let status: u8 = vm
            .memory
            .inner()
            .read_obj(GuestAddress(STATUS_ADDR))
            .unwrap();
        assert_eq!(status, 0, "virtio-blk status must be VIRTIO_BLK_S_OK");
    };

    // Bootstrap with one completed DMA read (used->idx == 1), then establish `base`.
    submit_block_read(&mut vm, 0, 1);
    let bootstrap = vm
        .snapshot()
        .expect("capture bootstrap with active virtio-blk");
    let base = Arc::new(bootstrap.memory.materialize());
    let mut round0 = bootstrap;
    round0.memory = SnapshotMemory::Overlay {
        base: Arc::clone(&base),
        dirty_pages: BTreeMap::new(),
    };

    // Restore overlay round0 (sets incremental_base_needs_reconcile = false,
    // matching multi-round exploration after Round 1).
    vm.restore_incremental(&round0, &base)
        .expect("restore overlay round0");

    // Round 1: host DMA reads pattern B across pages 20..=22 and advances used->idx to 2.
    submit_block_read(&mut vm, (DATA_LEN / 512) as u64, 2);
    let full_round1 = vm.snapshot().expect("capture full reference for round1");
    let (round1, _) = vm
        .snapshot_incremental(&base)
        .expect("capture incremental round1 after virtio-blk DMA");
    assert!(
        round1.memory.materialize() == full_round1.memory.materialize(),
        "round1 incremental snapshot diverged from full snapshot after virtio-blk DMA"
    );

    // Round 2: another host DMA read advances used->idx to 3 and writes pattern A back.
    submit_block_read(&mut vm, 0, 3);
    let (round2, _) = vm
        .snapshot_incremental(&base)
        .expect("capture incremental round2 after second virtio-blk DMA");

    // Restoring round1 must NOT fail with SnapshotUsedIndexMismatch and must restore
    // both used->idx == 2 and the multi-page DMA buffer bytes (pattern B).
    vm.restore_incremental(&round1, &base)
        .expect("restore incremental round1 must match VirtQueue used->idx");
    let used_idx_r1: u16 = vm
        .memory
        .inner()
        .read_obj(GuestAddress(USED_ADDR + 2))
        .unwrap();
    assert_eq!(used_idx_r1, 2);
    assert_eq!(
        vm.read_guest_memory(DATA_ADDR, DATA_LEN).unwrap(),
        disk_pattern_b
    );

    // Restoring round2 must advance cleanly to used->idx == 3 and pattern A.
    vm.restore_incremental(&round2, &base)
        .expect("restore incremental round2 must match VirtQueue used->idx");
    let used_idx_r2: u16 = vm
        .memory
        .inner()
        .read_obj(GuestAddress(USED_ADDR + 2))
        .unwrap();
    assert_eq!(used_idx_r2, 3);
    assert_eq!(
        vm.read_guest_memory(DATA_ADDR, DATA_LEN).unwrap(),
        disk_pattern_a
    );

    // Restoring round0 after round1 (pattern B) and after an uncaptured host-DMA
    // mutation must revert both used->idx and all multi-page DMA buffer pages.
    vm.restore_incremental(&round1, &base)
        .expect("restore round1 before sibling revert");
    vm.restore_incremental(&round0, &base)
        .expect("restore incremental round0 sibling from round1");
    let used_idx_r0: u16 = vm
        .memory
        .inner()
        .read_obj(GuestAddress(USED_ADDR + 2))
        .unwrap();
    assert_eq!(used_idx_r0, 1);
    assert_eq!(
        vm.read_guest_memory(DATA_ADDR, DATA_LEN).unwrap(),
        disk_pattern_a
    );

    // Uncaptured host-DMA mutation (no intervening snapshot_incremental).
    submit_block_read(&mut vm, (DATA_LEN / 512) as u64, 2);
    assert_eq!(
        vm.read_guest_memory(DATA_ADDR, DATA_LEN).unwrap(),
        disk_pattern_b
    );
    vm.restore_incremental(&round0, &base)
        .expect("restore round0 must revert uncaptured host-DMA pages");
    let used_idx_reverted: u16 = vm
        .memory
        .inner()
        .read_obj(GuestAddress(USED_ADDR + 2))
        .unwrap();
    assert_eq!(used_idx_reverted, 1);
    assert_eq!(
        vm.read_guest_memory(DATA_ADDR, DATA_LEN).unwrap(),
        disk_pattern_a
    );
}
