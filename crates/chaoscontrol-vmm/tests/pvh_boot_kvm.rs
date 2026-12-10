//! Live deterministic KVM integration tests for direct Static-PVH ELF boot,
//! snapshot/restore, and bit-for-bit identical replay.

use chaoscontrol_vmm::pvh::{
    ElfClass, PvhError, HVM_START_INFO_SIZE, PVH_CMDLINE_ADDR, PVH_MEMMAP_ADDR,
    PVH_START_INFO_ADDR, XEN_ELFNOTE_PHYS32_ENTRY, XEN_HVM_START_MAGIC_VALUE, XEN_NOTE_OWNER,
};
use chaoscontrol_vmm::vm::{DeterministicVm, SerialMirrorTarget, VmConfig, VmError};
use std::path::Path;

const TEST_MEM_SIZE: usize = 16 * 1024 * 1024;
const ENTRY_PADDR: u64 = 0x0010_0000;
const BSS_COUNTER_PADDR: u32 = 0x0010_1000;
const CODE_FILE_OFF: u64 = 0x1000;
const NOTE_FILE_OFF: u64 = 0x2000;

/// Assemble a freestanding 32-bit protected-mode PVH guest binary that:
/// 1. Validates `hvm_start_info` via `EBX` (`magic == 0x336ec578`, `version == 1`, `memmap_entries >= 2`)
/// 2. Prints `"PVH-OK:"` + NUL-terminated `cmdline` + `"\n"` to COM1 (`0x3F8`)
/// 3. Increments a 32-bit counter in zero-filled BSS (`0x0010_1000`) and prints `"<count>:PHASE2\n"`
/// 4. Halts cleanly via `cli; hlt`
fn assemble_pvh_test_guest_code() -> Vec<u8> {
    let mut code = Vec::new();
    let mut fail_patches = Vec::new();

    // cld
    code.push(0xfc);

    // cmp dword ptr [ebx + 0], XEN_HVM_START_MAGIC_VALUE
    code.extend_from_slice(&[0x81, 0x3b]);
    code.extend_from_slice(&XEN_HVM_START_MAGIC_VALUE.to_le_bytes());
    // jne fail
    code.push(0x75);
    fail_patches.push(code.len());
    code.push(0x00);

    // cmp dword ptr [ebx + 4], 1 (version == 1)
    code.extend_from_slice(&[0x83, 0x7b, 0x04, 0x01]);
    // jne fail
    code.push(0x75);
    fail_patches.push(code.len());
    code.push(0x00);

    // cmp dword ptr [ebx + 0x30], 2 (memmap_entries >= 2)
    code.extend_from_slice(&[0x83, 0x7b, 0x30, 0x02]);
    // jb fail
    code.push(0x72);
    fail_patches.push(code.len());
    code.push(0x00);

    // mov dx, 0x03f8 (COM1 THR)
    code.extend_from_slice(&[0x66, 0xba, 0xf8, 0x03]);

    // Print "PVH-OK:"
    code.push(0xbe); // mov esi, imm32 (patched to prefix string address)
    let prefix_imm_pos = code.len();
    code.extend_from_slice(&0u32.to_le_bytes());
    emit_com1_print_cstr(&mut code);

    // Print cmdline from [ebx + 0x18] if non-zero
    code.extend_from_slice(&[0x8b, 0x73, 0x18]); // mov esi, [ebx + 0x18]
    code.extend_from_slice(&[0x85, 0xf6]); // test esi, esi
    code.push(0x74); // jz skip_cmd
    let skip_cmd_patch = code.len();
    code.push(0x00);
    emit_com1_print_cstr(&mut code);
    let after_cmd = code.len();
    code[skip_cmd_patch] = u8::try_from(after_cmd - (skip_cmd_patch + 1)).unwrap();

    // Emit '\n' marking end of Phase 1
    code.extend_from_slice(&[0xb0, b'\n', 0xee]); // mov al, '\n'; out dx, al

    // Increment BSS counter at BSS_COUNTER_PADDR and print ASCII digit ('1')
    code.push(0xa1); // mov eax, [moffs32]
    code.extend_from_slice(&BSS_COUNTER_PADDR.to_le_bytes());
    code.extend_from_slice(&[0x83, 0xc0, 0x01]); // add eax, 1
    code.push(0xa3); // mov [moffs32], eax
    code.extend_from_slice(&BSS_COUNTER_PADDR.to_le_bytes());
    code.extend_from_slice(&[0x04, b'0']); // add al, '0'
    code.push(0xee); // out dx, al

    // Print ":PHASE2\n"
    code.push(0xbe); // mov esi, imm32 (patched to phase2 string address)
    let phase2_imm_pos = code.len();
    code.extend_from_slice(&0u32.to_le_bytes());
    emit_com1_print_cstr(&mut code);

    // Clean halt loop: cli; hlt; jmp -4
    code.extend_from_slice(&[0xfa, 0xf4, 0xeb, 0xfc]);

    // fail: emit '!' to COM1 and halt
    let fail_pos = code.len();
    for patch_idx in fail_patches {
        let rel = fail_pos - (patch_idx + 1);
        code[patch_idx] = u8::try_from(rel).unwrap();
    }
    code.extend_from_slice(&[
        0x66, 0xba, 0xf8, 0x03, 0xb0, b'!', 0xee, 0xfa, 0xf4, 0xeb, 0xfc,
    ]);

    // Embedded NUL-terminated strings right after code
    let prefix_addr = (ENTRY_PADDR as u32) + u32::try_from(code.len()).unwrap();
    code.extend_from_slice(b"PVH-OK:\0");
    let phase2_addr = (ENTRY_PADDR as u32) + u32::try_from(code.len()).unwrap();
    code.extend_from_slice(b":PHASE2\n\0");

    code[prefix_imm_pos..prefix_imm_pos + 4].copy_from_slice(&prefix_addr.to_le_bytes());
    code[phase2_imm_pos..phase2_imm_pos + 4].copy_from_slice(&phase2_addr.to_le_bytes());
    code
}

/// Emit 32-bit loop: print NUL-terminated string at `esi` to port `dx`.
fn emit_com1_print_cstr(code: &mut Vec<u8>) {
    let loop_start = code.len();
    code.push(0xac); // lodsb
    code.extend_from_slice(&[0x84, 0xc0]); // test al, al
    code.extend_from_slice(&[0x74, 0x03]); // jz +3 (skips out + jmp)
    code.push(0xee); // out dx, al
    let jmp_end = code.len() + 2;
    let rel = (loop_start as isize) - (jmp_end as isize);
    code.push(0xeb); // jmp rel8
    code.push(i8::try_from(rel).unwrap() as u8);
}

/// Wrap `code` into a valid ELF64 Static-PVH binary with `XEN_ELFNOTE_PHYS32_ENTRY`
/// and a 4 KiB BSS region starting at `0x0010_1000`.
fn build_pvh_test_elf(code: &[u8]) -> Vec<u8> {
    assert!(code.len() <= 0x1000);
    let mut elf = vec![0u8; 0x3000];

    // ELF64 header
    elf[0..4].copy_from_slice(&[0x7f, b'E', b'L', b'F']);
    elf[4] = 2; // ELFCLASS64
    elf[5] = 1; // ELFDATA2LSB
    elf[6] = 1; // EV_CURRENT
    elf[16..18].copy_from_slice(&2u16.to_le_bytes()); // ET_EXEC
    elf[18..20].copy_from_slice(&62u16.to_le_bytes()); // EM_X86_64
    elf[20..24].copy_from_slice(&1u32.to_le_bytes());
    elf[24..32].copy_from_slice(&ENTRY_PADDR.to_le_bytes());
    elf[32..40].copy_from_slice(&64u64.to_le_bytes()); // e_phoff
    elf[52..54].copy_from_slice(&64u16.to_le_bytes()); // e_ehsize
    elf[54..56].copy_from_slice(&56u16.to_le_bytes()); // e_phentsize
    elf[56..58].copy_from_slice(&2u16.to_le_bytes()); // e_phnum = 2 (PT_LOAD + PT_NOTE)

    // PHDR 0: PT_LOAD (code + BSS covering 0x0010_0000..0x0010_2000)
    let ph0 = 64usize;
    elf[ph0..ph0 + 4].copy_from_slice(&1u32.to_le_bytes()); // PT_LOAD
    elf[ph0 + 4..ph0 + 8].copy_from_slice(&7u32.to_le_bytes()); // PF_R | PF_W | PF_X
    elf[ph0 + 8..ph0 + 16].copy_from_slice(&CODE_FILE_OFF.to_le_bytes());
    elf[ph0 + 16..ph0 + 24].copy_from_slice(&ENTRY_PADDR.to_le_bytes());
    elf[ph0 + 24..ph0 + 32].copy_from_slice(&ENTRY_PADDR.to_le_bytes());
    elf[ph0 + 32..ph0 + 40].copy_from_slice(&(code.len() as u64).to_le_bytes());
    elf[ph0 + 40..ph0 + 48].copy_from_slice(&0x2000u64.to_le_bytes()); // includes BSS at 0x10_1000
    elf[ph0 + 48..ph0 + 56].copy_from_slice(&0x1000u64.to_le_bytes());

    // PHDR 1: PT_NOTE (XEN_ELFNOTE_PHYS32_ENTRY)
    let ph1 = ph0 + 56;
    elf[ph1..ph1 + 4].copy_from_slice(&4u32.to_le_bytes()); // PT_NOTE
    elf[ph1 + 4..ph1 + 8].copy_from_slice(&4u32.to_le_bytes()); // PF_R
    elf[ph1 + 8..ph1 + 16].copy_from_slice(&NOTE_FILE_OFF.to_le_bytes());
    elf[ph1 + 16..ph1 + 24].copy_from_slice(&NOTE_FILE_OFF.to_le_bytes());
    elf[ph1 + 24..ph1 + 32].copy_from_slice(&NOTE_FILE_OFF.to_le_bytes());
    elf[ph1 + 32..ph1 + 40].copy_from_slice(&20u64.to_le_bytes());
    elf[ph1 + 40..ph1 + 48].copy_from_slice(&20u64.to_le_bytes());
    elf[ph1 + 48..ph1 + 56].copy_from_slice(&4u64.to_le_bytes());

    // Code payload
    let code_start = CODE_FILE_OFF as usize;
    elf[code_start..code_start + code.len()].copy_from_slice(code);

    // Xen PVH note payload
    let n = NOTE_FILE_OFF as usize;
    elf[n..n + 4].copy_from_slice(&4u32.to_le_bytes());
    elf[n + 4..n + 8].copy_from_slice(&4u32.to_le_bytes());
    elf[n + 8..n + 12].copy_from_slice(&XEN_ELFNOTE_PHYS32_ENTRY.to_le_bytes());
    elf[n + 12..n + 16].copy_from_slice(XEN_NOTE_OWNER);
    elf[n + 16..n + 20].copy_from_slice(&(ENTRY_PADDR as u32).to_le_bytes());

    elf
}

fn pvh_vm_config() -> VmConfig {
    VmConfig {
        memory_size: TEST_MEM_SIZE,
        num_vcpus: 1,
        serial_mirror: SerialMirrorTarget::CaptureOnly,
        ..VmConfig::default()
    }
}

#[test]
fn pvh_direct_boot_serial_and_bit_identical_replay() {
    let elf = build_pvh_test_elf(&assemble_pvh_test_guest_code());
    let cmdline = "pvh-test=1";

    let run_once = || {
        let mut vm = DeterministicVm::new(pvh_vm_config()).expect("create deterministic VM");
        let boot_info = vm
            .load_pvh_kernel(&elf, Some(cmdline))
            .expect("load PVH kernel");
        assert_eq!(boot_info.class, ElfClass::Elf64);
        assert_eq!(boot_info.phys32_entry, ENTRY_PADDR as u32);
        assert_eq!(boot_info.hvm_start_info_paddr, PVH_START_INFO_ADDR);
        assert_eq!(boot_info.memmap_paddr, PVH_MEMMAP_ADDR);
        assert_eq!(boot_info.cmdline_paddr, PVH_CMDLINE_ADDR);

        // Verify initial 32-bit protected-mode PVH register contract before first run.
        let init_regs = vm.read_vcpu_registers(0).expect("read initial regs");
        assert_eq!(init_regs.rip, ENTRY_PADDR);
        assert_eq!(init_regs.rbx, PVH_START_INFO_ADDR);
        assert_eq!(init_regs.rflags, 0x2);
        assert_eq!(init_regs.cr0 & 0x8000_0001, 0x1, "CR0.PE=1, CR0.PG=0");
        assert_eq!(init_regs.cr3, 0);
        assert_eq!(init_regs.cr4, 0);

        vm.run().expect("run PVH guest to halt");
        let serial = vm.take_serial_output();
        let snap = vm.snapshot().expect("capture post-run snapshot");
        assert!(!snap.panic_detected, "PVH guest must not trigger panic");
        let mem_hash = blake3::hash(&vm.memory().dump());
        let final_regs = vm.read_vcpu_registers(0).expect("read final regs");
        (
            serial,
            vm.exit_count(),
            vm.io_exit_count(),
            vm.virtual_tsc(),
            final_regs,
            mem_hash,
        )
    };

    let (serial1, exits1, io1, tsc1, regs1, hash1) = run_once();
    let (serial2, exits2, io2, tsc2, regs2, hash2) = run_once();

    assert_eq!(serial1, "PVH-OK:pvh-test=1\n1:PHASE2\n");
    assert_eq!(serial1, serial2, "serial output must replay identically");
    assert_eq!(exits1, exits2, "exit count must replay identically");
    assert_eq!(io1, io2, "I/O exit count must replay identically");
    assert_eq!(tsc1, tsc2, "virtual TSC must replay identically");
    assert_eq!(regs1, regs2, "final registers must replay identically");
    assert_eq!(hash1, hash2, "guest RAM hash must replay identically");
}

#[test]
fn pvh_deterministic_snapshot_and_restore_replay() {
    let elf = build_pvh_test_elf(&assemble_pvh_test_guest_code());
    let mut vm = DeterministicVm::new(pvh_vm_config()).expect("create deterministic VM");
    vm.load_pvh_kernel(&elf, Some("pvh-snap=1"))
        .expect("load PVH kernel");

    // Stop mid-execution right after Phase 1 banner, before BSS counter increment & Phase 2.
    let phase1 = vm
        .run_until("PVH-OK:pvh-snap=1\n")
        .expect("run until phase 1 banner");
    assert_eq!(phase1, "PVH-OK:pvh-snap=1\n");
    let _ = vm.take_serial_output();

    let mid_snapshot = vm.snapshot().expect("capture mid-execution PVH snapshot");
    assert!(!mid_snapshot.panic_detected);

    // Complete Run A from snapshot point.
    vm.run().expect("run A to halt");
    let phase2_a = vm.take_serial_output();
    let exits_a = vm.exit_count();
    let io_a = vm.io_exit_count();
    let tsc_a = vm.virtual_tsc();
    let regs_a = vm.read_vcpu_registers(0).expect("read run A regs");
    let hash_a = blake3::hash(&vm.memory().dump());
    assert_eq!(phase2_a, "1:PHASE2\n");

    // Restore mid-execution snapshot and replay Run B.
    vm.restore(&mid_snapshot)
        .expect("restore mid-execution PVH snapshot");
    let _ = vm.take_serial_output();
    vm.run().expect("run B to halt");
    let phase2_b = vm.take_serial_output();
    let exits_b = vm.exit_count();
    let io_b = vm.io_exit_count();
    let tsc_b = vm.virtual_tsc();
    let regs_b = vm.read_vcpu_registers(0).expect("read run B regs");
    let hash_b = blake3::hash(&vm.memory().dump());

    assert_eq!(
        phase2_a, phase2_b,
        "snapshot replay must emit identical phase 2 serial"
    );
    assert_eq!(
        exits_a, exits_b,
        "snapshot replay must have identical exit count"
    );
    assert_eq!(
        io_a, io_b,
        "snapshot replay must have identical I/O exit count"
    );
    assert_eq!(
        tsc_a, tsc_b,
        "snapshot replay must have identical virtual TSC"
    );
    assert_eq!(
        regs_a, regs_b,
        "snapshot replay must have identical final registers"
    );
    assert_eq!(
        hash_a, hash_b,
        "snapshot replay must have identical final RAM hash"
    );
}

#[test]
fn pvh_load_rejects_malformed_elf_fail_closed() {
    let mut vm = DeterministicVm::new(pvh_vm_config()).expect("create deterministic VM");

    // Strip PT_NOTE from a valid ELF -> MissingPvhEntryNote
    let mut no_note = build_pvh_test_elf(&[0xfa, 0xf4]);
    no_note[56..58].copy_from_slice(&1u16.to_le_bytes()); // e_phnum = 1 (PT_LOAD only)
    let err = vm.load_pvh_kernel(&no_note, None).unwrap_err();
    assert!(
        matches!(
            err,
            VmError::Pvh {
                source: PvhError::MissingPvhEntryNote
            }
        ),
        "expected MissingPvhEntryNote, got {err:?}"
    );

    // Verify hvm_start_info was NOT written after failed load.
    let start_info_bytes = vm
        .read_guest_memory(PVH_START_INFO_ADDR, HVM_START_INFO_SIZE)
        .expect("read zero page");
    assert!(
        start_info_bytes.iter().all(|&b| b == 0),
        "failed PVH load must not mutate guest boot memory"
    );
}

#[test]
fn pvh_boots_real_noble_os_unikernel_if_present() {
    let default_path = "/tmp/cc-noble-pvh-test.elf";
    let elf_path =
        std::env::var("CHAOSCONTROL_PVH_NOBLE_ELF").unwrap_or_else(|_| default_path.to_string());
    if !Path::new(&elf_path).exists() {
        eprintln!(
            "Skipping real Noble OS PVH boot check ({elf_path} not present; set CHAOSCONTROL_PVH_NOBLE_ELF to run)"
        );
        return;
    }

    let run_noble_boot = || {
        let mut vm = DeterministicVm::new(pvh_vm_config()).expect("create deterministic VM");
        let boot_info = vm
            .load_pvh_kernel_file(&elf_path, None)
            .expect("load Noble OS Static-PVH ELF");
        assert_eq!(boot_info.class, ElfClass::Elf64);
        assert_eq!(boot_info.phys32_entry, 0x0020_0000);

        // Boot Noble OS until it drains its boot banner over COM1 and enters the serial prompt.
        let (exits, _halted) = vm
            .run_bounded(2_000)
            .expect("run Noble OS PVH boot sequence");
        assert!(exits > 0, "Noble OS must execute COM1 I/O exits");

        let serial = vm.take_serial_output();
        let regs = vm.read_vcpu_registers(0).expect("read Noble OS regs");
        let snap = vm.snapshot().expect("snapshot running Noble OS");
        assert!(!snap.panic_detected, "Noble OS must boot without panic");
        // Noble OS transitions from 32-bit PVH entry into 64-bit long mode with CR0.PG=1 & CR4.PAE=1.
        assert_ne!(regs.cr0 & 0x8000_0000, 0, "Noble OS must enable CR0.PG");
        assert_ne!(regs.cr4 & 0x20, 0, "Noble OS must enable CR4.PAE");
        assert_ne!(
            regs.cr3, 0,
            "Noble OS must load its static W^X PML4 into CR3"
        );
        assert!(
            serial.contains("NOBLE_PURE_OS_READY"),
            "Noble OS must emit its real COM1 boot banner, got: {serial:?}"
        );
        assert!(
            serial.contains("noble>"),
            "Noble OS must reach its interactive prompt, got: {serial:?}"
        );
        (
            serial,
            vm.exit_count(),
            vm.io_exit_count(),
            vm.virtual_tsc(),
            regs,
        )
    };

    let (serial1, exits1, io1, tsc1, regs1) = run_noble_boot();
    let (serial2, exits2, io2, tsc2, regs2) = run_noble_boot();

    eprintln!(
        "Noble OS PVH KVM boot banner ({} bytes, exits={exits1}, io={io1}, vtsc={tsc1}, cr0={:#x}, cr3={:#x}, cr4={:#x}):\n{}",
        serial1.len(),
        regs1.cr0,
        regs1.cr3,
        regs1.cr4,
        serial1
    );
    assert_eq!(
        serial1, serial2,
        "Noble OS boot banner must replay bit-identically"
    );
    assert_eq!(exits1, exits2);
    assert_eq!(io1, io2);
    assert_eq!(tsc1, tsc2);
    assert_eq!(regs1, regs2);
}
