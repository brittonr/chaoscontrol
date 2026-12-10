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

/// Assemble a freestanding 32-bit protected-mode PVH guest that prints `"READY> "`,
/// polls COM1 LSR/RBR (`0x3FD`/`0x3F8`) for newline-terminated lines stored at
/// `BSS_COUNTER_PADDR`, echoes `"ECHO:<line>\nREADY> "`, and on a line starting
/// with `'Q'` prints `"BYE\n"` and halts cleanly via `cli; hlt`.
fn assemble_pvh_interactive_echo_guest_code() -> Vec<u8> {
    let mut code = Vec::new();

    // cld
    code.push(0xfc);

    // print_ready:
    let print_ready_pos = code.len();
    // mov dx, 0x03f8 (COM1 THR)
    code.extend_from_slice(&[0x66, 0xba, 0xf8, 0x03]);
    // mov esi, ready_str_addr
    code.push(0xbe);
    let ready_imm_pos = code.len();
    code.extend_from_slice(&0u32.to_le_bytes());
    emit_com1_print_cstr(&mut code);

    // mov edi, BSS_COUNTER_PADDR (line buffer)
    code.push(0xbf);
    code.extend_from_slice(&BSS_COUNTER_PADDR.to_le_bytes());

    // read_loop:
    let read_loop_pos = code.len();
    // mov dx, 0x03fd (COM1 LSR)
    code.extend_from_slice(&[0x66, 0xba, 0xfd, 0x03]);
    // in al, dx
    code.push(0xec);
    // test al, 0x01 (Data Ready)
    code.extend_from_slice(&[0xa8, 0x01]);
    // jz read_loop
    let jz_rel = (read_loop_pos as isize) - ((code.len() + 2) as isize);
    code.push(0x74);
    code.push(i8::try_from(jz_rel).unwrap() as u8);

    // mov dx, 0x03f8 (COM1 RBR)
    code.extend_from_slice(&[0x66, 0xba, 0xf8, 0x03]);
    // in al, dx
    code.push(0xec);
    // cmp al, '\n'
    code.extend_from_slice(&[0x3c, b'\n']);
    // je got_line
    code.push(0x74);
    let got_line_patch = code.len();
    code.push(0x00);
    // stosb
    code.push(0xaa);
    // jmp read_loop
    let jmp_read_rel = (read_loop_pos as isize) - ((code.len() + 2) as isize);
    code.push(0xeb);
    code.push(i8::try_from(jmp_read_rel).unwrap() as u8);

    // got_line:
    let got_line_pos = code.len();
    code[got_line_patch] = u8::try_from(got_line_pos - (got_line_patch + 1)).unwrap();
    // mov byte ptr [edi], 0
    code.extend_from_slice(&[0xc6, 0x07, 0x00]);
    // cmp byte ptr [BSS_COUNTER_PADDR], 'Q'
    code.extend_from_slice(&[0x80, 0x3d]);
    code.extend_from_slice(&BSS_COUNTER_PADDR.to_le_bytes());
    code.push(b'Q');
    // je do_bye
    code.push(0x74);
    let do_bye_patch = code.len();
    code.push(0x00);

    // mov dx, 0x03f8
    code.extend_from_slice(&[0x66, 0xba, 0xf8, 0x03]);
    // mov esi, echo_str_addr
    code.push(0xbe);
    let echo_imm_pos = code.len();
    code.extend_from_slice(&0u32.to_le_bytes());
    emit_com1_print_cstr(&mut code);

    // mov esi, BSS_COUNTER_PADDR
    code.push(0xbe);
    code.extend_from_slice(&BSS_COUNTER_PADDR.to_le_bytes());
    emit_com1_print_cstr(&mut code);

    // mov al, '\n'; out dx, al
    code.extend_from_slice(&[0xb0, b'\n', 0xee]);

    // jmp rel32 print_ready
    code.push(0xe9);
    let jmp_ready_rel = (print_ready_pos as isize) - ((code.len() + 4) as isize);
    code.extend_from_slice(&i32::try_from(jmp_ready_rel).unwrap().to_le_bytes());

    // do_bye:
    let do_bye_pos = code.len();
    code[do_bye_patch] = u8::try_from(do_bye_pos - (do_bye_patch + 1)).unwrap();
    // mov dx, 0x03f8
    code.extend_from_slice(&[0x66, 0xba, 0xf8, 0x03]);
    // mov esi, bye_str_addr
    code.push(0xbe);
    let bye_imm_pos = code.len();
    code.extend_from_slice(&0u32.to_le_bytes());
    emit_com1_print_cstr(&mut code);
    // cli; hlt; jmp -4
    code.extend_from_slice(&[0xfa, 0xf4, 0xeb, 0xfc]);

    // Embedded strings
    let ready_addr = (ENTRY_PADDR as u32) + u32::try_from(code.len()).unwrap();
    code.extend_from_slice(b"READY> \0");
    let echo_addr = (ENTRY_PADDR as u32) + u32::try_from(code.len()).unwrap();
    code.extend_from_slice(b"ECHO:\0");
    let bye_addr = (ENTRY_PADDR as u32) + u32::try_from(code.len()).unwrap();
    code.extend_from_slice(b"BYE\n\0");

    code[ready_imm_pos..ready_imm_pos + 4].copy_from_slice(&ready_addr.to_le_bytes());
    code[echo_imm_pos..echo_imm_pos + 4].copy_from_slice(&echo_addr.to_le_bytes());
    code[bye_imm_pos..bye_imm_pos + 4].copy_from_slice(&bye_addr.to_le_bytes());
    code
}

#[test]
fn pvh_serial_rx_interactive_chunked_and_snapshot_replay() {
    let elf = build_pvh_test_elf(&assemble_pvh_interactive_echo_guest_code());
    let mut vm = DeterministicVm::new(pvh_vm_config()).expect("create deterministic VM");
    vm.load_pvh_kernel(&elf, None).expect("load PVH echo ELF");

    // Empty enqueue is a no-op; oversized enqueue fails closed atomically.
    assert_eq!(vm.enqueue_serial_input(&[]).expect("empty enqueue"), 0);
    let cap = vm.serial_input_fifo_capacity();
    assert!(cap >= 16);
    let overflow = vec![b'x'; cap + 1];
    let overflow_err = vm.enqueue_serial_input(&overflow).unwrap_err();
    assert!(
        matches!(overflow_err, VmError::SerialInput { .. }),
        "expected SerialInput overflow error, got {overflow_err:?}"
    );
    assert_eq!(
        vm.serial_input_pending_bytes(),
        0,
        "failed overflow enqueue must not partially mutate FIFO"
    );

    // Empty wait pattern must fail closed.
    assert!(matches!(
        vm.run_until_bounded("", 100),
        Err(VmError::SerialInput { .. })
    ));

    // Boot to initial interactive prompt.
    let boot = vm
        .run_until_bounded("READY> ", 5_000)
        .expect("boot to READY> prompt");
    assert!(boot.pattern_matched, "must observe initial READY> prompt");
    assert!(!boot.halted);
    assert_eq!(boot.serial_output, "READY> ");

    // Capture snapshot right after initial prompt.
    let post_boot_snap = vm.snapshot().expect("capture post-boot snapshot");

    // Run a >16-byte command (31 bytes, spans two 16-byte 16550 chunks) + quit.
    let long_cmd = b"LONG_CMD_0123456789_ABCDEFGHIJ\n";
    assert!(long_cmd.len() > 16);

    let run_script = |vm: &mut DeterministicVm| {
        let r1 = vm
            .send_serial_input_bounded(long_cmd, Some("READY> "), 10_000)
            .expect("send >16B chunked command");
        assert!(r1.pattern_matched, "must return to READY> after echo");
        assert!(!r1.halted);

        let r2 = vm
            .send_serial_input_bounded(b"Q\n", Some("READY> "), 10_000)
            .expect("send quit command");
        assert!(r2.halted, "Q command must halt via cli; hlt");
        assert!(!r2.pattern_matched);

        let full_serial = format!("{}{}", r1.serial_output, r2.serial_output);
        let regs = vm.read_vcpu_registers(0).expect("read final regs");
        let ram_hash = blake3::hash(&vm.memory().dump());
        (
            full_serial,
            vm.exit_count(),
            vm.io_exit_count(),
            vm.virtual_tsc(),
            regs,
            ram_hash,
        )
    };

    let (serial_a, exits_a, io_a, tsc_a, regs_a, ram_a) = run_script(&mut vm);
    assert_eq!(
        serial_a,
        "ECHO:LONG_CMD_0123456789_ABCDEFGHIJ\nREADY> BYE\n"
    );

    // Restore snapshot and replay exact same scripted commands.
    vm.restore(&post_boot_snap)
        .expect("restore post-boot snapshot");
    let _ = vm.take_serial_output();
    let (serial_b, exits_b, io_b, tsc_b, regs_b, ram_b) = run_script(&mut vm);

    assert_eq!(serial_a, serial_b, "interactive serial replay must match");
    assert_eq!(exits_a, exits_b, "interactive exit count must match");
    assert_eq!(io_a, io_b, "interactive I/O exit count must match");
    assert_eq!(tsc_a, tsc_b, "interactive virtual TSC must match");
    assert_eq!(regs_a, regs_b, "interactive final regs must match");
    assert_eq!(ram_a, ram_b, "interactive RAM hash must match");
}

#[test]
fn pvh_noble_os_interactive_commands_and_snapshot_replay_if_present() {
    let default_path = "/tmp/cc-noble-pvh-test.elf";
    let elf_path =
        std::env::var("CHAOSCONTROL_PVH_NOBLE_ELF").unwrap_or_else(|_| default_path.to_string());
    if !Path::new(&elf_path).exists() {
        eprintln!(
            "Skipping real Noble OS interactive PVH check ({elf_path} not present; set CHAOSCONTROL_PVH_NOBLE_ELF to run)"
        );
        return;
    }

    let mut vm = DeterministicVm::new(pvh_vm_config()).expect("create deterministic VM");
    vm.load_pvh_kernel_file(&elf_path, None)
        .expect("load Noble OS Static-PVH ELF");

    let boot = vm
        .run_until_bounded("noble> ", 20_000)
        .expect("boot Noble OS to prompt");
    assert!(boot.pattern_matched, "must reach noble> prompt");
    assert!(!boot.halted);
    assert!(boot.serial_output.contains("NOBLE_PURE_OS_READY"));

    let boot_snap = vm.snapshot().expect("snapshot Noble OS at noble> prompt");

    let commands = [
        "ps\n",
        "mem\n",
        "set alpha beta\n",
        "get alpha\n",
        "hotswap escalate\n", // 17 bytes (>16-byte 16550 FIFO chunk boundary)
        "mesh deny\n",
        "shutdown\n",
    ];

    let run_commands = |vm: &mut DeterministicVm| {
        let mut combined = String::new();
        let mut halted = false;
        for cmd in commands {
            let outcome = vm
                .send_serial_input_bounded(cmd.as_bytes(), Some("noble> "), 50_000)
                .unwrap_or_else(|e| panic!("command {cmd:?} failed: {e}"));
            combined.push_str(&outcome.serial_output);
            halted = outcome.halted;
            if cmd != "shutdown\n" {
                assert!(
                    outcome.pattern_matched,
                    "expected noble> prompt after {cmd:?}, got {:?}",
                    outcome.serial_output
                );
                assert!(!halted);
            }
        }
        assert!(halted, "shutdown command must halt Noble OS cleanly");
        assert!(!vm.is_panic_detected());
        let regs = vm.read_vcpu_registers(0).expect("read final regs");
        let ram_hash = blake3::hash(&vm.memory().dump());
        (
            combined,
            vm.exit_count(),
            vm.io_exit_count(),
            vm.virtual_tsc(),
            regs,
            ram_hash,
        )
    };

    let (serial_a, exits_a, io_a, tsc_a, regs_a, ram_a) = run_commands(&mut vm);
    assert!(
        serial_a.contains("ERR_HOTSWAP_ESCALATION"),
        "expected ERR_HOTSWAP_ESCALATION in serial output: {serial_a:?}"
    );
    assert!(
        serial_a.contains("ERR_CAP_DENIED"),
        "expected ERR_CAP_DENIED in serial output: {serial_a:?}"
    );
    assert!(
        serial_a.contains("NOBLE_PURE_OS_SHUTDOWN"),
        "expected NOBLE_PURE_OS_SHUTDOWN in serial output: {serial_a:?}"
    );

    vm.restore(&boot_snap)
        .expect("restore Noble OS post-boot snapshot");
    let _ = vm.take_serial_output();
    let (serial_b, exits_b, io_b, tsc_b, regs_b, ram_b) = run_commands(&mut vm);

    assert_eq!(serial_a, serial_b);
    assert_eq!(exits_a, exits_b);
    assert_eq!(io_a, io_b);
    assert_eq!(tsc_a, tsc_b);
    assert_eq!(regs_a, regs_b);
    assert_eq!(ram_a, ram_b);
}

#[test]
fn pvh_cli_binary_interactive_json_and_snapshot_replay() {
    let bin_path = env!("CARGO_BIN_EXE_chaoscontrol-pvh-run");
    let dir = tempfile::tempdir().expect("create tempdir");
    let elf_path = dir.path().join("interactive_echo.elf");
    let elf = build_pvh_test_elf(&assemble_pvh_interactive_echo_guest_code());
    std::fs::write(&elf_path, &elf).expect("write test PVH ELF");

    let output = std::process::Command::new(bin_path)
        .args([
            "--elf",
            elf_path.to_str().expect("utf8 path"),
            "--seed",
            "12345",
            "--memory-mb",
            "16",
            "--max-exits",
            "50000",
            "--prompt",
            "READY> ",
            "--serial-cmd",
            "LONG_CLI_LINE_0123456789_XYZ",
            "--serial-cmd",
            "Q",
            "--snapshot-replay",
            "--json",
        ])
        .output()
        .expect("run chaoscontrol-pvh-run");

    assert!(
        output.status.success(),
        "chaoscontrol-pvh-run failed: stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );

    let receipt: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("parse JSON receipt");
    assert_eq!(receipt["status"], "ok");
    assert_eq!(receipt["seed"], 12345);
    assert_eq!(
        receipt["elf_blake3"].as_str().unwrap(),
        blake3::hash(&elf).to_hex().as_str()
    );
    assert_eq!(receipt["boot_info"]["class"], "Elf64");
    assert_eq!(receipt["halted"], true);
    assert_eq!(receipt["panic_detected"], false);
    assert_eq!(
        receipt["serial_output"],
        "READY> ECHO:LONG_CLI_LINE_0123456789_XYZ\nREADY> BYE\n"
    );
    assert_eq!(receipt["snapshot_replay"]["enabled"], true);
    assert_eq!(receipt["snapshot_replay"]["matched"], true);
    assert_eq!(
        receipt["snapshot_replay"]["replay_execution_digest"],
        receipt["execution_digest"]
    );
    assert_eq!(
        receipt["snapshot_replay"]["replay_serial_blake3"],
        receipt["serial_blake3"]
    );
    assert!(receipt["final_regs"]["rip"].is_u64());
    assert!(receipt["ram_blake3"]
        .as_str()
        .is_some_and(|s| s.len() == 64));
}
