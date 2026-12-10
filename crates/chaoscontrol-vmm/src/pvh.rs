//! Direct Static-PVH (Xen PVH v1) bare-metal ELF boot support.
//!
//! This module parses and validates statically linked x86 ELF32/ELF64 images
//! carrying a `PT_NOTE` entry of owner `"Xen\0"` and type `18`
//! (`XEN_ELFNOTE_PHYS32_ENTRY`), loads their `PT_LOAD` segments (with BSS
//! zero-fill) into guest physical memory, writes the Xen PVH `hvm_start_info`
//! and `hvm_memmap_table` structures, and constructs the 32-bit flat protected
//! mode vCPU segment descriptors required by the Xen PVH boot protocol.
//!
//! All parsing and bounds checks are pure Rust and fail-closed with typed
//! [`PvhError`] variants.

use crate::memory::{
    build_e820_map, gdt_entry, kvm_segment_from_gdt, tss_segment, GuestMemoryManager,
    BOOT_GDT_OFFSET, CMDLINE_MAX_SIZE, CMDLINE_START, E820_RAM, GDT_FLAGS_DATA, GDT_FLAGS_TSS,
    GDT_INDEX_CODE, GDT_INDEX_DATA, HIMEM_START, ZERO_PAGE_START,
};
use kvm_bindings::kvm_segment;
use snafu::Snafu;
use vm_memory::{Bytes, GuestAddress};

// ═══════════════════════════════════════════════════════════════════════
//  Xen PVH v1 ABI constants
// ═══════════════════════════════════════════════════════════════════════

/// Magic value in [`HvmStartInfo::magic`] (`"xEn3"` in little-endian).
pub const XEN_HVM_START_MAGIC_VALUE: u32 = 0x336e_c578;

/// Xen PVH `hvm_start_info` ABI version supporting `memmap_paddr`/`memmap_entries`.
pub const XEN_HVM_START_INFO_VERSION: u32 = 1;

/// ELF note type for the 32-bit physical PVH entry point (`XEN_ELFNOTE_PHYS32_ENTRY`).
pub const XEN_ELFNOTE_PHYS32_ENTRY: u32 = 18;

/// Expected NUL-terminated owner name for Xen PVH ELF notes.
pub const XEN_NOTE_OWNER: &[u8; 4] = b"Xen\0";

/// Serialized size of `struct hvm_start_info` (version 1) in bytes.
pub const HVM_START_INFO_SIZE: usize = 56;

/// Serialized size of `struct hvm_memmap_table_entry` in bytes.
pub const HVM_MEMMAP_ENTRY_SIZE: usize = 24;

/// Deterministic guest physical address for `struct hvm_start_info`.
pub const PVH_START_INFO_ADDR: u64 = ZERO_PAGE_START;

/// Deterministic guest physical address for the `hvm_memmap_table_entry` array.
pub const PVH_MEMMAP_ADDR: u64 = 0x8000;

/// Deterministic guest physical address for the optional NUL-terminated command line.
pub const PVH_CMDLINE_ADDR: u64 = CMDLINE_START;

/// GDT descriptor flags for flat 32-bit protected-mode code segment.
///
/// - Access byte `0x9B`: present (`P=1`), `DPL=0`, code/data (`S=1`),
///   type `0xB` (execute/read, accessed).
/// - Flags nibble `0xC`: granularity (`G=1`), default 32-bit (`D/B=1`),
///   non-long (`L=0`), `AVL=0`.
pub const GDT_FLAGS_CODE32: u16 = 0xc09b;

/// GDT descriptor flags for flat 32-bit protected-mode data segment (`0xC093`).
pub const GDT_FLAGS_DATA32: u16 = GDT_FLAGS_DATA;

// ELF header / program header constants
const ELF_MAGIC: [u8; 4] = [0x7f, b'E', b'L', b'F'];
const ELFCLASS32: u8 = 1;
const ELFCLASS64: u8 = 2;
const ELFDATA2LSB: u8 = 1;
const EV_CURRENT: u8 = 1;
const ET_EXEC: u16 = 2;
const EM_386: u16 = 3;
const EM_X86_64: u16 = 62;

const ELF32_EHDR_SIZE: usize = 52;
const ELF64_EHDR_SIZE: usize = 64;
const ELF32_PHDR_SIZE: usize = 32;
const ELF64_PHDR_SIZE: usize = 56;

const PT_LOAD: u32 = 1;
const PT_INTERP: u32 = 3;
const PT_NOTE: u32 = 4;

const BOOT_GDT_BYTES: u64 = 32;
const BSS_ZERO_CHUNK_BYTES: usize = 64 * 1024;

// ═══════════════════════════════════════════════════════════════════════
//  Public types & errors
// ═══════════════════════════════════════════════════════════════════════

/// ELF address-width class of a validated PVH image.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ElfClass {
    /// 32-bit ELF (`ELFCLASS32`).
    Elf32,
    /// 64-bit ELF (`ELFCLASS64`).
    Elf64,
}

/// A validated `PT_LOAD` program header from a Static-PVH ELF image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PvhLoadSegment {
    /// Byte offset of segment payload within the ELF image.
    pub file_offset: u64,
    /// Guest physical load address (`p_paddr`).
    pub paddr: u64,
    /// Virtual address (`p_vaddr`).
    pub vaddr: u64,
    /// Number of bytes copied from the ELF image (`p_filesz`).
    pub filesz: u64,
    /// Total byte size in guest memory (`p_memsz`; `filesz..memsz` is zeroed).
    pub memsz: u64,
    /// ELF segment permission flags (`PF_R`, `PF_W`, `PF_X`).
    pub flags: u32,
    /// ELF segment alignment (`p_align`).
    pub align: u64,
}

/// Validated Static-PVH ELF metadata ready to be mapped into guest memory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedPvhElf {
    /// ELF32 or ELF64 class.
    pub class: ElfClass,
    /// Physical 32-bit entry address from `XEN_ELFNOTE_PHYS32_ENTRY`.
    pub phys32_entry: u32,
    /// Validated, non-overlapping `PT_LOAD` segments in program-header order.
    pub load_segments: Vec<PvhLoadSegment>,
    /// Highest exclusive physical address (`max(p_paddr + p_memsz)`).
    pub highest_paddr_end: u64,
}

/// Single entry in the Xen PVH `hvm_memmap_table` (`struct hvm_memmap_table_entry`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HvmMemmapEntry {
    /// Base guest physical address of the region.
    pub addr: u64,
    /// Size of the region in bytes.
    pub size: u64,
    /// E820 / Xen memory type (`1` = RAM, `2` = reserved, etc.).
    pub entry_type: u32,
    /// Reserved padding (must be 0).
    pub reserved: u32,
}

impl HvmMemmapEntry {
    /// Serialize to the exact 24-byte little-endian Xen PVH ABI layout.
    #[must_use]
    pub fn to_le_bytes(&self) -> [u8; HVM_MEMMAP_ENTRY_SIZE] {
        let mut out = [0u8; HVM_MEMMAP_ENTRY_SIZE];
        out[0..8].copy_from_slice(&self.addr.to_le_bytes());
        out[8..16].copy_from_slice(&self.size.to_le_bytes());
        out[16..20].copy_from_slice(&self.entry_type.to_le_bytes());
        out[20..24].copy_from_slice(&self.reserved.to_le_bytes());
        out
    }
}

/// Xen PVH v1 boot information table (`struct hvm_start_info`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HvmStartInfo {
    /// Must equal [`XEN_HVM_START_MAGIC_VALUE`] (`0x336ec578`).
    pub magic: u32,
    /// ABI version (`1` for memmap support).
    pub version: u32,
    /// SIF flags (`0`).
    pub flags: u32,
    /// Number of boot modules (`0`).
    pub nr_modules: u32,
    /// Physical address of module list (`0` if `nr_modules == 0`).
    pub modlist_paddr: u64,
    /// Physical address of NUL-terminated command line (`0` if none).
    pub cmdline_paddr: u64,
    /// Physical address of ACPI RSDP (`0` if none).
    pub rsdp_paddr: u64,
    /// Physical address of the `hvm_memmap_table_entry` array.
    pub memmap_paddr: u64,
    /// Number of entries in the memory map table.
    pub memmap_entries: u32,
    /// Reserved padding (`0`).
    pub reserved: u32,
}

impl HvmStartInfo {
    /// Construct a standard version-1 `hvm_start_info` table.
    #[must_use]
    pub const fn new_v1(
        cmdline_paddr: u64,
        rsdp_paddr: u64,
        memmap_paddr: u64,
        memmap_entries: u32,
    ) -> Self {
        Self {
            magic: XEN_HVM_START_MAGIC_VALUE,
            version: XEN_HVM_START_INFO_VERSION,
            flags: 0,
            nr_modules: 0,
            modlist_paddr: 0,
            cmdline_paddr,
            rsdp_paddr,
            memmap_paddr,
            memmap_entries,
            reserved: 0,
        }
    }

    /// Serialize to the exact 56-byte little-endian Xen PVH v1 ABI layout.
    #[must_use]
    pub fn to_le_bytes(&self) -> [u8; HVM_START_INFO_SIZE] {
        let mut out = [0u8; HVM_START_INFO_SIZE];
        out[0..4].copy_from_slice(&self.magic.to_le_bytes());
        out[4..8].copy_from_slice(&self.version.to_le_bytes());
        out[8..12].copy_from_slice(&self.flags.to_le_bytes());
        out[12..16].copy_from_slice(&self.nr_modules.to_le_bytes());
        out[16..24].copy_from_slice(&self.modlist_paddr.to_le_bytes());
        out[24..32].copy_from_slice(&self.cmdline_paddr.to_le_bytes());
        out[32..40].copy_from_slice(&self.rsdp_paddr.to_le_bytes());
        out[40..48].copy_from_slice(&self.memmap_paddr.to_le_bytes());
        out[48..52].copy_from_slice(&self.memmap_entries.to_le_bytes());
        out[52..56].copy_from_slice(&self.reserved.to_le_bytes());
        out
    }
}

/// Summary of a loaded Static-PVH kernel returned by `DeterministicVm::load_pvh_kernel`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PvhBootInfo {
    /// ELF32 or ELF64 class of the loaded image.
    pub class: ElfClass,
    /// Physical 32-bit entry point (`EIP`/`RIP` initial value).
    pub phys32_entry: u32,
    /// Physical address of `struct hvm_start_info` (`EBX`/`RBX` initial value).
    pub hvm_start_info_paddr: u64,
    /// Physical address of `hvm_memmap_table`.
    pub memmap_paddr: u64,
    /// Number of memory-map entries written at `memmap_paddr`.
    pub memmap_entries: u32,
    /// Physical address of the NUL-terminated command line (`0` if omitted).
    pub cmdline_paddr: u64,
    /// Physical address of ACPI RSDP (`0` if omitted).
    pub rsdp_paddr: u64,
    /// Number of `PT_LOAD` segments loaded into guest memory.
    pub load_segment_count: usize,
    /// Highest exclusive physical address occupied by loaded segments.
    pub highest_paddr_end: u64,
}

/// Fail-closed validation and loading errors for Static-PVH ELF images.
#[derive(Debug, Snafu, PartialEq, Eq)]
pub enum PvhError {
    #[snafu(display("Invalid ELF header: {reason}"))]
    InvalidElfHeader { reason: &'static str },

    #[snafu(display("Unsupported ELF class {class} (expected ELF32=1 or ELF64=2)"))]
    UnsupportedElfClass { class: u8 },

    #[snafu(display("Unsupported ELF endianness {data} (expected little-endian=1)"))]
    UnsupportedElfEndianness { data: u8 },

    #[snafu(display("Unsupported ELF type {elf_type} (expected ET_EXEC=2)"))]
    UnsupportedElfType { elf_type: u16 },

    #[snafu(display("Unsupported ELF machine {machine} for PVH boot"))]
    UnsupportedElfMachine { machine: u16 },

    #[snafu(display("Invalid ELF program header table: {reason}"))]
    InvalidProgramHeaderTable { reason: &'static str },

    #[snafu(display("Static-PVH ELF must not contain a PT_INTERP dynamic interpreter segment"))]
    DynamicInterpreterNotAllowed,

    #[snafu(display("Invalid ELF PT_NOTE segment: {reason}"))]
    InvalidNoteSegment { reason: &'static str },

    #[snafu(display(
        "Invalid XEN_ELFNOTE_PHYS32_ENTRY descriptor size {descsz} (expected 4 or 8 bytes)"
    ))]
    InvalidPvhNoteDescriptorSize { descsz: u32 },

    #[snafu(display(
        "XEN_ELFNOTE_PHYS32_ENTRY address {entry:#x} does not fit in a 32-bit physical address"
    ))]
    InvalidEntryAddress { entry: u64 },

    #[snafu(display("Conflicting XEN_ELFNOTE_PHYS32_ENTRY notes: {first:#x} vs {second:#x}"))]
    ConflictingPvhEntryNotes { first: u32, second: u32 },

    #[snafu(display(
        "Missing required XEN_ELFNOTE_PHYS32_ENTRY (owner=\"Xen\\0\", type=18) note"
    ))]
    MissingPvhEntryNote,

    #[snafu(display("Static-PVH ELF contains no PT_LOAD segments"))]
    NoLoadSegments,

    #[snafu(display("PT_LOAD[{index}] has p_filesz ({filesz:#x}) > p_memsz ({memsz:#x})"))]
    FileSizeExceedsMemSize {
        index: usize,
        filesz: u64,
        memsz: u64,
    },

    #[snafu(display(
        "PT_LOAD[{index}] range [{offset:#x}..+{filesz:#x}) exceeds ELF file size ({file_len:#x})"
    ))]
    SegmentOutOfFileBounds {
        index: usize,
        offset: u64,
        filesz: u64,
        file_len: usize,
    },

    #[snafu(display("PT_LOAD[{index}] physical range {paddr:#x} + {memsz:#x} overflows u64"))]
    SegmentAddressOverflow {
        index: usize,
        paddr: u64,
        memsz: u64,
    },

    #[snafu(display(
        "PT_LOAD[{index}] end address {end:#x} exceeds guest RAM size {memory_size:#x}"
    ))]
    SegmentOutOfMemoryBounds {
        index: usize,
        end: u64,
        memory_size: u64,
    },

    #[snafu(display(
        "PT_LOAD[{first_index}] and PT_LOAD[{second_index}] overlap in guest physical memory"
    ))]
    OverlappingLoadSegments {
        first_index: usize,
        second_index: usize,
    },

    #[snafu(display(
        "PVH phys32 entry point {phys32_entry:#x} is not covered by any PT_LOAD segment"
    ))]
    EntryPointNotMapped { phys32_entry: u32 },

    #[snafu(display(
        "PT_LOAD[{segment_index}] overlaps PVH boot structure '{region}' [{region_start:#x}..{region_end:#x})"
    ))]
    BootStructOverlap {
        segment_index: usize,
        region: &'static str,
        region_start: u64,
        region_end: u64,
    },

    #[snafu(display("PVH command line contains an interior NUL byte"))]
    CmdlineContainsInteriorNul,

    #[snafu(display("PVH command line length {len} exceeds maximum {max} bytes"))]
    CmdlineTooLong { len: usize, max: usize },

    #[snafu(display(
        "Guest memory size {memory_size:#x} is too small for PVH boot structures (need {required:#x})"
    ))]
    InsufficientGuestMemory { memory_size: u64, required: u64 },

    #[snafu(display("Failed to write PVH image data to guest memory at {address:#x}"))]
    GuestMemoryWrite { address: u64 },
}

// ═══════════════════════════════════════════════════════════════════════
//  32-bit protected-mode segment & memmap helpers
// ═══════════════════════════════════════════════════════════════════════

/// Build the flat 32-bit protected-mode code segment (`CS`, selector `0x08`).
///
/// Matches the Xen PVH entry specification: base `0`, 4 GiB effective limit
/// (`0xFFFFF` with 4 KiB granularity `G=1` → `0xFFFF_FFFF`), `D/B=1`, `L=0`,
/// `type=0xB`, `P=1`, `S=1`, `DPL=0`.
#[must_use]
pub fn pvh_code32_segment() -> kvm_segment {
    kvm_segment_from_gdt(gdt_entry(GDT_FLAGS_CODE32, 0, 0xfffff), GDT_INDEX_CODE)
}

/// Build the flat 32-bit protected-mode data segment (`DS`/`ES`/`FS`/`GS`/`SS`, selector `0x10`).
///
/// Matches the Xen PVH entry specification: base `0`, 4 GiB effective limit
/// (`0xFFFFF` with 4 KiB granularity `G=1` → `0xFFFF_FFFF`), `D/B=1`, `L=0`,
/// `type=0x3`, `P=1`, `S=1`, `DPL=0`.
#[must_use]
pub fn pvh_data32_segment() -> kvm_segment {
    kvm_segment_from_gdt(gdt_entry(GDT_FLAGS_DATA32, 0, 0xfffff), GDT_INDEX_DATA)
}

/// Build the flat 32-bit boot TSS segment (`TR`, selector `0x18`).
#[must_use]
pub fn pvh_tss_segment() -> kvm_segment {
    tss_segment()
}

/// Build the Xen PVH memory map entries covering guest physical RAM.
#[must_use]
pub fn build_pvh_memmap(guest_memory_size: u64) -> Vec<HvmMemmapEntry> {
    if guest_memory_size > HIMEM_START {
        build_e820_map(guest_memory_size)
            .into_iter()
            .map(|entry| HvmMemmapEntry {
                addr: entry.addr,
                size: entry.size,
                entry_type: entry.type_,
                reserved: 0,
            })
            .collect()
    } else if guest_memory_size > 0 {
        vec![HvmMemmapEntry {
            addr: 0,
            size: guest_memory_size,
            entry_type: E820_RAM,
            reserved: 0,
        }]
    } else {
        Vec::new()
    }
}

// ═══════════════════════════════════════════════════════════════════════
//  ELF32 / ELF64 Static-PVH parser & validator
// ═══════════════════════════════════════════════════════════════════════

#[inline]
fn read_u16_le(bytes: &[u8], offset: usize) -> Option<u16> {
    let slice = bytes.get(offset..offset.checked_add(2)?)?;
    Some(u16::from_le_bytes([slice[0], slice[1]]))
}

#[inline]
fn read_u32_le(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice = bytes.get(offset..offset.checked_add(4)?)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

#[inline]
fn read_u64_le(bytes: &[u8], offset: usize) -> Option<u64> {
    let slice = bytes.get(offset..offset.checked_add(8)?)?;
    Some(u64::from_le_bytes([
        slice[0], slice[1], slice[2], slice[3], slice[4], slice[5], slice[6], slice[7],
    ]))
}

#[inline]
fn align_up_4(value: usize) -> Option<usize> {
    value.checked_add(3).map(|v| v & !3)
}

#[inline]
fn ranges_overlap(a_start: u64, a_end: u64, b_start: u64, b_end: u64) -> bool {
    a_start < b_end && b_start < a_end
}

struct RawPhdr {
    p_type: u32,
    p_flags: u32,
    p_offset: u64,
    p_vaddr: u64,
    p_paddr: u64,
    p_filesz: u64,
    p_memsz: u64,
    p_align: u64,
}

fn parse_elf_header_and_phdrs(elf_bytes: &[u8]) -> Result<(ElfClass, Vec<RawPhdr>), PvhError> {
    if elf_bytes.len() < 16 {
        return Err(PvhError::InvalidElfHeader {
            reason: "image is shorter than the 16-byte ELF identification header",
        });
    }
    if elf_bytes[0..4] != ELF_MAGIC {
        return Err(PvhError::InvalidElfHeader {
            reason: "missing ELF magic bytes (\\x7fELF)",
        });
    }

    let class = match elf_bytes[4] {
        ELFCLASS32 => ElfClass::Elf32,
        ELFCLASS64 => ElfClass::Elf64,
        other => return Err(PvhError::UnsupportedElfClass { class: other }),
    };

    if elf_bytes[5] != ELFDATA2LSB {
        return Err(PvhError::UnsupportedElfEndianness { data: elf_bytes[5] });
    }
    if elf_bytes[6] != EV_CURRENT {
        return Err(PvhError::InvalidElfHeader {
            reason: "unsupported ELF ident version",
        });
    }

    let (e_type, e_machine, e_version, e_phoff, e_phentsize, e_phnum) = match class {
        ElfClass::Elf32 => {
            if elf_bytes.len() < ELF32_EHDR_SIZE {
                return Err(PvhError::InvalidElfHeader {
                    reason: "image is shorter than the 52-byte ELF32 header",
                });
            }
            let e_type = read_u16_le(elf_bytes, 16).ok_or(PvhError::InvalidElfHeader {
                reason: "truncated e_type",
            })?;
            let e_machine = read_u16_le(elf_bytes, 18).ok_or(PvhError::InvalidElfHeader {
                reason: "truncated e_machine",
            })?;
            let e_version = read_u32_le(elf_bytes, 20).ok_or(PvhError::InvalidElfHeader {
                reason: "truncated e_version",
            })?;
            let e_phoff = u64::from(read_u32_le(elf_bytes, 28).ok_or(
                PvhError::InvalidElfHeader {
                    reason: "truncated e_phoff",
                },
            )?);
            let e_phentsize = read_u16_le(elf_bytes, 42).ok_or(PvhError::InvalidElfHeader {
                reason: "truncated e_phentsize",
            })?;
            let e_phnum = read_u16_le(elf_bytes, 44).ok_or(PvhError::InvalidElfHeader {
                reason: "truncated e_phnum",
            })?;
            (e_type, e_machine, e_version, e_phoff, e_phentsize, e_phnum)
        }
        ElfClass::Elf64 => {
            if elf_bytes.len() < ELF64_EHDR_SIZE {
                return Err(PvhError::InvalidElfHeader {
                    reason: "image is shorter than the 64-byte ELF64 header",
                });
            }
            let e_type = read_u16_le(elf_bytes, 16).ok_or(PvhError::InvalidElfHeader {
                reason: "truncated e_type",
            })?;
            let e_machine = read_u16_le(elf_bytes, 18).ok_or(PvhError::InvalidElfHeader {
                reason: "truncated e_machine",
            })?;
            let e_version = read_u32_le(elf_bytes, 20).ok_or(PvhError::InvalidElfHeader {
                reason: "truncated e_version",
            })?;
            let e_phoff = read_u64_le(elf_bytes, 32).ok_or(PvhError::InvalidElfHeader {
                reason: "truncated e_phoff",
            })?;
            let e_phentsize = read_u16_le(elf_bytes, 54).ok_or(PvhError::InvalidElfHeader {
                reason: "truncated e_phentsize",
            })?;
            let e_phnum = read_u16_le(elf_bytes, 56).ok_or(PvhError::InvalidElfHeader {
                reason: "truncated e_phnum",
            })?;
            (e_type, e_machine, e_version, e_phoff, e_phentsize, e_phnum)
        }
    };

    if e_version != 1 {
        return Err(PvhError::InvalidElfHeader {
            reason: "unsupported ELF header version",
        });
    }
    if e_type != ET_EXEC {
        return Err(PvhError::UnsupportedElfType { elf_type: e_type });
    }
    let machine_ok = match class {
        ElfClass::Elf32 => e_machine == EM_386 || e_machine == EM_X86_64,
        ElfClass::Elf64 => e_machine == EM_X86_64,
    };
    if !machine_ok {
        return Err(PvhError::UnsupportedElfMachine { machine: e_machine });
    }

    let expected_phentsize = match class {
        ElfClass::Elf32 => ELF32_PHDR_SIZE,
        ElfClass::Elf64 => ELF64_PHDR_SIZE,
    };
    if e_phnum == 0 {
        return Err(PvhError::InvalidProgramHeaderTable {
            reason: "ELF image has zero program headers",
        });
    }
    if usize::from(e_phentsize) != expected_phentsize {
        return Err(PvhError::InvalidProgramHeaderTable {
            reason: "unexpected program header entry size",
        });
    }

    let phoff = usize::try_from(e_phoff).map_err(|_| PvhError::InvalidProgramHeaderTable {
        reason: "e_phoff exceeds addressable file offset",
    })?;
    let ph_table_bytes = usize::from(e_phnum).checked_mul(expected_phentsize).ok_or(
        PvhError::InvalidProgramHeaderTable {
            reason: "program header table size overflow",
        },
    )?;
    let ph_table_end =
        phoff
            .checked_add(ph_table_bytes)
            .ok_or(PvhError::InvalidProgramHeaderTable {
                reason: "program header table end overflow",
            })?;
    if ph_table_end > elf_bytes.len() {
        return Err(PvhError::InvalidProgramHeaderTable {
            reason: "program header table extends past end of file",
        });
    }

    let mut phdrs = Vec::with_capacity(usize::from(e_phnum));
    for idx in 0..usize::from(e_phnum) {
        let base = phoff + idx * expected_phentsize;
        let phdr = match class {
            ElfClass::Elf32 => RawPhdr {
                p_type: read_u32_le(elf_bytes, base).ok_or(
                    PvhError::InvalidProgramHeaderTable {
                        reason: "truncated Elf32_Phdr.p_type",
                    },
                )?,
                p_offset: u64::from(read_u32_le(elf_bytes, base + 4).ok_or(
                    PvhError::InvalidProgramHeaderTable {
                        reason: "truncated Elf32_Phdr.p_offset",
                    },
                )?),
                p_vaddr: u64::from(read_u32_le(elf_bytes, base + 8).ok_or(
                    PvhError::InvalidProgramHeaderTable {
                        reason: "truncated Elf32_Phdr.p_vaddr",
                    },
                )?),
                p_paddr: u64::from(read_u32_le(elf_bytes, base + 12).ok_or(
                    PvhError::InvalidProgramHeaderTable {
                        reason: "truncated Elf32_Phdr.p_paddr",
                    },
                )?),
                p_filesz: u64::from(read_u32_le(elf_bytes, base + 16).ok_or(
                    PvhError::InvalidProgramHeaderTable {
                        reason: "truncated Elf32_Phdr.p_filesz",
                    },
                )?),
                p_memsz: u64::from(read_u32_le(elf_bytes, base + 20).ok_or(
                    PvhError::InvalidProgramHeaderTable {
                        reason: "truncated Elf32_Phdr.p_memsz",
                    },
                )?),
                p_flags: read_u32_le(elf_bytes, base + 24).ok_or(
                    PvhError::InvalidProgramHeaderTable {
                        reason: "truncated Elf32_Phdr.p_flags",
                    },
                )?,
                p_align: u64::from(read_u32_le(elf_bytes, base + 28).ok_or(
                    PvhError::InvalidProgramHeaderTable {
                        reason: "truncated Elf32_Phdr.p_align",
                    },
                )?),
            },
            ElfClass::Elf64 => RawPhdr {
                p_type: read_u32_le(elf_bytes, base).ok_or(
                    PvhError::InvalidProgramHeaderTable {
                        reason: "truncated Elf64_Phdr.p_type",
                    },
                )?,
                p_flags: read_u32_le(elf_bytes, base + 4).ok_or(
                    PvhError::InvalidProgramHeaderTable {
                        reason: "truncated Elf64_Phdr.p_flags",
                    },
                )?,
                p_offset: read_u64_le(elf_bytes, base + 8).ok_or(
                    PvhError::InvalidProgramHeaderTable {
                        reason: "truncated Elf64_Phdr.p_offset",
                    },
                )?,
                p_vaddr: read_u64_le(elf_bytes, base + 16).ok_or(
                    PvhError::InvalidProgramHeaderTable {
                        reason: "truncated Elf64_Phdr.p_vaddr",
                    },
                )?,
                p_paddr: read_u64_le(elf_bytes, base + 24).ok_or(
                    PvhError::InvalidProgramHeaderTable {
                        reason: "truncated Elf64_Phdr.p_paddr",
                    },
                )?,
                p_filesz: read_u64_le(elf_bytes, base + 32).ok_or(
                    PvhError::InvalidProgramHeaderTable {
                        reason: "truncated Elf64_Phdr.p_filesz",
                    },
                )?,
                p_memsz: read_u64_le(elf_bytes, base + 40).ok_or(
                    PvhError::InvalidProgramHeaderTable {
                        reason: "truncated Elf64_Phdr.p_memsz",
                    },
                )?,
                p_align: read_u64_le(elf_bytes, base + 48).ok_or(
                    PvhError::InvalidProgramHeaderTable {
                        reason: "truncated Elf64_Phdr.p_align",
                    },
                )?,
            },
        };
        phdrs.push(phdr);
    }

    Ok((class, phdrs))
}

fn scan_pvh_note_segment(
    note_bytes: &[u8],
    phys32_entry: &mut Option<u32>,
) -> Result<(), PvhError> {
    let mut cursor = 0usize;
    while cursor < note_bytes.len() {
        let remaining = note_bytes.len() - cursor;
        if remaining < 12 {
            return Err(PvhError::InvalidNoteSegment {
                reason: "truncated ELF note header",
            });
        }
        let namesz = read_u32_le(note_bytes, cursor).ok_or(PvhError::InvalidNoteSegment {
            reason: "truncated note n_namesz",
        })?;
        let descsz = read_u32_le(note_bytes, cursor + 4).ok_or(PvhError::InvalidNoteSegment {
            reason: "truncated note n_descsz",
        })?;
        let n_type = read_u32_le(note_bytes, cursor + 8).ok_or(PvhError::InvalidNoteSegment {
            reason: "truncated note n_type",
        })?;

        let namesz_usize = usize::try_from(namesz).map_err(|_| PvhError::InvalidNoteSegment {
            reason: "note n_namesz overflows usize",
        })?;
        let descsz_usize = usize::try_from(descsz).map_err(|_| PvhError::InvalidNoteSegment {
            reason: "note n_descsz overflows usize",
        })?;
        let namesz_aligned = align_up_4(namesz_usize).ok_or(PvhError::InvalidNoteSegment {
            reason: "aligned note n_namesz overflows usize",
        })?;
        let descsz_aligned = align_up_4(descsz_usize).ok_or(PvhError::InvalidNoteSegment {
            reason: "aligned note n_descsz overflows usize",
        })?;

        let name_start = cursor.checked_add(12).ok_or(PvhError::InvalidNoteSegment {
            reason: "note name offset overflow",
        })?;
        let name_end =
            name_start
                .checked_add(namesz_usize)
                .ok_or(PvhError::InvalidNoteSegment {
                    reason: "note name end overflow",
                })?;
        let desc_start =
            name_start
                .checked_add(namesz_aligned)
                .ok_or(PvhError::InvalidNoteSegment {
                    reason: "note desc offset overflow",
                })?;
        let desc_end =
            desc_start
                .checked_add(descsz_usize)
                .ok_or(PvhError::InvalidNoteSegment {
                    reason: "note desc end overflow",
                })?;
        let next_cursor =
            desc_start
                .checked_add(descsz_aligned)
                .ok_or(PvhError::InvalidNoteSegment {
                    reason: "note entry end overflow",
                })?;

        if next_cursor > note_bytes.len() {
            return Err(PvhError::InvalidNoteSegment {
                reason: "ELF note entry extends past PT_NOTE segment bounds",
            });
        }

        let name = &note_bytes[name_start..name_end];
        let desc = &note_bytes[desc_start..desc_end];

        if name == XEN_NOTE_OWNER && n_type == XEN_ELFNOTE_PHYS32_ENTRY {
            let entry = match descsz {
                4 => u32::from_le_bytes([desc[0], desc[1], desc[2], desc[3]]),
                8 => {
                    let entry64 = u64::from_le_bytes([
                        desc[0], desc[1], desc[2], desc[3], desc[4], desc[5], desc[6], desc[7],
                    ]);
                    u32::try_from(entry64)
                        .map_err(|_| PvhError::InvalidEntryAddress { entry: entry64 })?
                }
                _ => return Err(PvhError::InvalidPvhNoteDescriptorSize { descsz }),
            };
            if let Some(prev) = *phys32_entry {
                if prev != entry {
                    return Err(PvhError::ConflictingPvhEntryNotes {
                        first: prev,
                        second: entry,
                    });
                }
            }
            *phys32_entry = Some(entry);
        }

        cursor = next_cursor;
    }
    Ok(())
}

/// Inspect whether `elf_bytes` carries a valid `XEN_ELFNOTE_PHYS32_ENTRY` note.
#[must_use]
pub fn has_pvh_note(elf_bytes: &[u8]) -> bool {
    let Ok((_class, phdrs)) = parse_elf_header_and_phdrs(elf_bytes) else {
        return false;
    };
    let mut entry = None;
    for phdr in phdrs {
        if phdr.p_type == PT_NOTE {
            let Ok(off) = usize::try_from(phdr.p_offset) else {
                return false;
            };
            let Ok(len) = usize::try_from(phdr.p_filesz) else {
                return false;
            };
            let Some(end) = off.checked_add(len) else {
                return false;
            };
            let Some(slice) = elf_bytes.get(off..end) else {
                return false;
            };
            if scan_pvh_note_segment(slice, &mut entry).is_err() {
                return false;
            }
        }
    }
    entry.is_some()
}

/// Parse and fail-closed validate a Static-PVH ELF32/ELF64 image against
/// `guest_memory_size` bytes of contiguous guest physical RAM.
pub fn parse_pvh_elf(elf_bytes: &[u8], guest_memory_size: u64) -> Result<ParsedPvhElf, PvhError> {
    let (class, phdrs) = parse_elf_header_and_phdrs(elf_bytes)?;
    let mut phys32_entry: Option<u32> = None;
    let mut load_segments = Vec::new();
    let file_len_u64 = elf_bytes.len() as u64;

    for phdr in phdrs {
        match phdr.p_type {
            PT_INTERP => return Err(PvhError::DynamicInterpreterNotAllowed),
            PT_NOTE => {
                let off =
                    usize::try_from(phdr.p_offset).map_err(|_| PvhError::InvalidNoteSegment {
                        reason: "PT_NOTE p_offset overflows usize",
                    })?;
                let len =
                    usize::try_from(phdr.p_filesz).map_err(|_| PvhError::InvalidNoteSegment {
                        reason: "PT_NOTE p_filesz overflows usize",
                    })?;
                let end = off.checked_add(len).ok_or(PvhError::InvalidNoteSegment {
                    reason: "PT_NOTE offset + filesz overflow",
                })?;
                let slice = elf_bytes
                    .get(off..end)
                    .ok_or(PvhError::InvalidNoteSegment {
                        reason: "PT_NOTE extends past end of file",
                    })?;
                scan_pvh_note_segment(slice, &mut phys32_entry)?;
            }
            PT_LOAD => {
                let index = load_segments.len();
                if phdr.p_filesz > phdr.p_memsz {
                    return Err(PvhError::FileSizeExceedsMemSize {
                        index,
                        filesz: phdr.p_filesz,
                        memsz: phdr.p_memsz,
                    });
                }
                let file_end = phdr.p_offset.checked_add(phdr.p_filesz).ok_or(
                    PvhError::SegmentOutOfFileBounds {
                        index,
                        offset: phdr.p_offset,
                        filesz: phdr.p_filesz,
                        file_len: elf_bytes.len(),
                    },
                )?;
                if file_end > file_len_u64 {
                    return Err(PvhError::SegmentOutOfFileBounds {
                        index,
                        offset: phdr.p_offset,
                        filesz: phdr.p_filesz,
                        file_len: elf_bytes.len(),
                    });
                }
                let mem_end = phdr.p_paddr.checked_add(phdr.p_memsz).ok_or(
                    PvhError::SegmentAddressOverflow {
                        index,
                        paddr: phdr.p_paddr,
                        memsz: phdr.p_memsz,
                    },
                )?;
                if mem_end > guest_memory_size {
                    return Err(PvhError::SegmentOutOfMemoryBounds {
                        index,
                        end: mem_end,
                        memory_size: guest_memory_size,
                    });
                }
                load_segments.push(PvhLoadSegment {
                    file_offset: phdr.p_offset,
                    paddr: phdr.p_paddr,
                    vaddr: phdr.p_vaddr,
                    filesz: phdr.p_filesz,
                    memsz: phdr.p_memsz,
                    flags: phdr.p_flags,
                    align: phdr.p_align,
                });
            }
            _ => {}
        }
    }

    let phys32_entry = phys32_entry.ok_or(PvhError::MissingPvhEntryNote)?;
    if load_segments.is_empty() {
        return Err(PvhError::NoLoadSegments);
    }

    // Reject overlapping non-empty PT_LOAD segments in guest physical memory.
    for (i, seg_a) in load_segments.iter().enumerate() {
        if seg_a.memsz == 0 {
            continue;
        }
        let a_end = seg_a.paddr + seg_a.memsz;
        for (j, seg_b) in load_segments.iter().enumerate().skip(i + 1) {
            if seg_b.memsz == 0 {
                continue;
            }
            let b_end = seg_b.paddr + seg_b.memsz;
            if ranges_overlap(seg_a.paddr, a_end, seg_b.paddr, b_end) {
                return Err(PvhError::OverlappingLoadSegments {
                    first_index: i,
                    second_index: j,
                });
            }
        }
    }

    // Verify phys32_entry lands inside a loaded PT_LOAD segment.
    let entry_u64 = u64::from(phys32_entry);
    let entry_mapped = load_segments
        .iter()
        .any(|seg| seg.memsz > 0 && entry_u64 >= seg.paddr && entry_u64 < seg.paddr + seg.memsz);
    if !entry_mapped {
        return Err(PvhError::EntryPointNotMapped { phys32_entry });
    }

    let highest_paddr_end = load_segments
        .iter()
        .map(|seg| seg.paddr + seg.memsz)
        .max()
        .unwrap_or(0);

    Ok(ParsedPvhElf {
        class,
        phys32_entry,
        load_segments,
        highest_paddr_end,
    })
}

// ═══════════════════════════════════════════════════════════════════════
//  Guest memory loader (PT_LOAD + BSS zero-fill + hvm_start_info)
// ═══════════════════════════════════════════════════════════════════════

fn write_zeroes_to_guest(
    memory: &GuestMemoryManager,
    mut paddr: u64,
    mut remaining: u64,
) -> Result<(), PvhError> {
    let zeros = [0u8; BSS_ZERO_CHUNK_BYTES];
    while remaining > 0 {
        let chunk = usize::try_from(remaining.min(BSS_ZERO_CHUNK_BYTES as u64))
            .unwrap_or(BSS_ZERO_CHUNK_BYTES);
        memory
            .inner()
            .write_slice(&zeros[..chunk], GuestAddress(paddr))
            .map_err(|_| PvhError::GuestMemoryWrite { address: paddr })?;
        paddr += chunk as u64;
        remaining -= chunk as u64;
    }
    Ok(())
}

/// Write a flat 32-bit protected-mode boot GDT at [`BOOT_GDT_OFFSET`].
fn write_pvh_boot_gdt(memory: &GuestMemoryManager) -> Result<(), PvhError> {
    let entries: [u64; 4] = [
        0,
        gdt_entry(GDT_FLAGS_CODE32, 0, 0xfffff),
        gdt_entry(GDT_FLAGS_DATA32, 0, 0xfffff),
        gdt_entry(GDT_FLAGS_TSS, 0, 0xfffff),
    ];
    for (idx, entry) in entries.iter().enumerate() {
        let addr = BOOT_GDT_OFFSET + (idx as u64) * 8;
        memory
            .inner()
            .write_slice(&entry.to_le_bytes(), GuestAddress(addr))
            .map_err(|_| PvhError::GuestMemoryWrite { address: addr })?;
    }
    Ok(())
}

/// Validate and load a Static-PVH ELF image and its Xen PVH v1 boot structures
/// into `memory`.
///
/// Writes:
/// - Flat 32-bit boot GDT at [`BOOT_GDT_OFFSET`] (`0x500`)
/// - All `PT_LOAD` segments at their `p_paddr` with BSS zero-filled
/// - Optional NUL-terminated command line at [`PVH_CMDLINE_ADDR`] (`0x20000`)
/// - Xen PVH `hvm_memmap_table` at [`PVH_MEMMAP_ADDR`] (`0x8000`)
/// - Xen PVH `hvm_start_info` (`magic = 0x336ec578`, `version = 1`) at
///   [`PVH_START_INFO_ADDR`] (`0x7000`)
pub fn load_pvh_into_memory(
    memory: &GuestMemoryManager,
    elf_bytes: &[u8],
    cmdline: Option<&str>,
    rsdp_paddr: u64,
) -> Result<PvhBootInfo, PvhError> {
    load_pvh_into_memory_with_segments(memory, elf_bytes, cmdline, rsdp_paddr)
        .map(|(info, _segments)| info)
}

pub(crate) fn load_pvh_into_memory_with_segments(
    memory: &GuestMemoryManager,
    elf_bytes: &[u8],
    cmdline: Option<&str>,
    rsdp_paddr: u64,
) -> Result<(PvhBootInfo, Vec<PvhLoadSegment>), PvhError> {
    let memory_size = memory.size() as u64;
    let parsed = parse_pvh_elf(elf_bytes, memory_size)?;

    // Validate optional command line before mutating guest memory.
    let cmdline_bytes_with_nul: Option<Vec<u8>> = if let Some(cmd) = cmdline {
        if cmd.as_bytes().contains(&0) {
            return Err(PvhError::CmdlineContainsInteriorNul);
        }
        let len_with_nul = cmd.len().checked_add(1).ok_or(PvhError::CmdlineTooLong {
            len: usize::MAX,
            max: CMDLINE_MAX_SIZE,
        })?;
        if len_with_nul > CMDLINE_MAX_SIZE {
            return Err(PvhError::CmdlineTooLong {
                len: len_with_nul,
                max: CMDLINE_MAX_SIZE,
            });
        }
        let mut buf = Vec::with_capacity(len_with_nul);
        buf.extend_from_slice(cmd.as_bytes());
        buf.push(0);
        Some(buf)
    } else {
        None
    };

    let memmap = build_pvh_memmap(memory_size);
    let memmap_entries =
        u32::try_from(memmap.len()).map_err(|_| PvhError::InsufficientGuestMemory {
            memory_size,
            required: u64::MAX,
        })?;
    let memmap_bytes_len = (memmap.len() as u64) * (HVM_MEMMAP_ENTRY_SIZE as u64);

    // Check guest memory capacity for all fixed PVH boot structures.
    let gdt_end = BOOT_GDT_OFFSET + BOOT_GDT_BYTES;
    let start_info_end = PVH_START_INFO_ADDR + HVM_START_INFO_SIZE as u64;
    let memmap_end = PVH_MEMMAP_ADDR + memmap_bytes_len;
    let cmdline_end = cmdline_bytes_with_nul
        .as_ref()
        .map_or(0, |b| PVH_CMDLINE_ADDR + b.len() as u64);
    let required_memory = gdt_end.max(start_info_end).max(memmap_end).max(cmdline_end);
    if memory_size < required_memory {
        return Err(PvhError::InsufficientGuestMemory {
            memory_size,
            required: required_memory,
        });
    }

    // Reject PT_LOAD segments overlapping PVH boot structures.
    let mut reserved_regions: Vec<(&'static str, u64, u64)> = vec![
        ("pvh_gdt", BOOT_GDT_OFFSET, gdt_end),
        ("hvm_start_info", PVH_START_INFO_ADDR, start_info_end),
        ("hvm_memmap_table", PVH_MEMMAP_ADDR, memmap_end),
    ];
    if let Some(ref cmd_buf) = cmdline_bytes_with_nul {
        reserved_regions.push((
            "pvh_cmdline",
            PVH_CMDLINE_ADDR,
            PVH_CMDLINE_ADDR + cmd_buf.len() as u64,
        ));
    }
    for (seg_idx, seg) in parsed.load_segments.iter().enumerate() {
        if seg.memsz == 0 {
            continue;
        }
        let seg_end = seg.paddr + seg.memsz;
        for &(region, region_start, region_end) in &reserved_regions {
            if ranges_overlap(seg.paddr, seg_end, region_start, region_end) {
                return Err(PvhError::BootStructOverlap {
                    segment_index: seg_idx,
                    region,
                    region_start,
                    region_end,
                });
            }
        }
    }

    // All validation passed; write boot structures and PT_LOAD segments.
    write_pvh_boot_gdt(memory)?;

    for seg in &parsed.load_segments {
        if seg.filesz > 0 {
            let file_start = usize::try_from(seg.file_offset)
                .map_err(|_| PvhError::GuestMemoryWrite { address: seg.paddr })?;
            let file_len = usize::try_from(seg.filesz)
                .map_err(|_| PvhError::GuestMemoryWrite { address: seg.paddr })?;
            let file_end = file_start
                .checked_add(file_len)
                .ok_or(PvhError::GuestMemoryWrite { address: seg.paddr })?;
            let data = elf_bytes
                .get(file_start..file_end)
                .ok_or(PvhError::GuestMemoryWrite { address: seg.paddr })?;
            memory
                .inner()
                .write_slice(data, GuestAddress(seg.paddr))
                .map_err(|_| PvhError::GuestMemoryWrite { address: seg.paddr })?;
        }
        let bss_len = seg.memsz - seg.filesz;
        if bss_len > 0 {
            write_zeroes_to_guest(memory, seg.paddr + seg.filesz, bss_len)?;
        }
    }

    let cmdline_paddr = if let Some(ref cmd_buf) = cmdline_bytes_with_nul {
        memory
            .inner()
            .write_slice(cmd_buf, GuestAddress(PVH_CMDLINE_ADDR))
            .map_err(|_| PvhError::GuestMemoryWrite {
                address: PVH_CMDLINE_ADDR,
            })?;
        PVH_CMDLINE_ADDR
    } else {
        0
    };

    for (idx, entry) in memmap.iter().enumerate() {
        let addr = PVH_MEMMAP_ADDR + (idx as u64) * (HVM_MEMMAP_ENTRY_SIZE as u64);
        memory
            .inner()
            .write_slice(&entry.to_le_bytes(), GuestAddress(addr))
            .map_err(|_| PvhError::GuestMemoryWrite { address: addr })?;
    }

    let start_info =
        HvmStartInfo::new_v1(cmdline_paddr, rsdp_paddr, PVH_MEMMAP_ADDR, memmap_entries);
    memory
        .inner()
        .write_slice(&start_info.to_le_bytes(), GuestAddress(PVH_START_INFO_ADDR))
        .map_err(|_| PvhError::GuestMemoryWrite {
            address: PVH_START_INFO_ADDR,
        })?;

    Ok((
        PvhBootInfo {
            class: parsed.class,
            phys32_entry: parsed.phys32_entry,
            hvm_start_info_paddr: PVH_START_INFO_ADDR,
            memmap_paddr: PVH_MEMMAP_ADDR,
            memmap_entries,
            cmdline_paddr,
            rsdp_paddr,
            load_segment_count: parsed.load_segments.len(),
            highest_paddr_end: parsed.highest_paddr_end,
        },
        parsed.load_segments,
    ))
}

/// Check whether `parsed` has any `PT_LOAD` segment overlapping `[start, end)`.
#[must_use]
pub fn load_segments_overlap_range(segments: &[PvhLoadSegment], start: u64, end: u64) -> bool {
    segments
        .iter()
        .any(|seg| seg.memsz > 0 && ranges_overlap(seg.paddr, seg.paddr + seg.memsz, start, end))
}

// ═══════════════════════════════════════════════════════════════════════
//  Unit tests
// ═══════════════════════════════════════════════════════════════════════

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::LOW_MEMORY_END;

    /// Build a minimal valid ELF64 Static-PVH binary for unit tests.
    fn build_test_elf64_pvh(
        paddr: u64,
        code: &[u8],
        memsz: u64,
        include_pvh_note: bool,
        include_interp: bool,
        entry_override: Option<u32>,
    ) -> Vec<u8> {
        let mut ph_count: u16 = 1; // PT_LOAD
        if include_pvh_note {
            ph_count += 1;
        }
        if include_interp {
            ph_count += 1;
        }
        let code_file_off: u64 = 0x1000;
        let note_file_off: u64 = 0x2000;
        let total_len = (note_file_off as usize) + 0x1000;
        let mut elf = vec![0u8; total_len];

        // ELF64 header
        elf[0..4].copy_from_slice(&ELF_MAGIC);
        elf[4] = ELFCLASS64;
        elf[5] = ELFDATA2LSB;
        elf[6] = EV_CURRENT;
        elf[16..18].copy_from_slice(&ET_EXEC.to_le_bytes());
        elf[18..20].copy_from_slice(&EM_X86_64.to_le_bytes());
        elf[20..24].copy_from_slice(&1u32.to_le_bytes());
        elf[24..32].copy_from_slice(&paddr.to_le_bytes());
        elf[32..40].copy_from_slice(&64u64.to_le_bytes()); // e_phoff
        elf[52..54].copy_from_slice(&(ELF64_EHDR_SIZE as u16).to_le_bytes());
        elf[54..56].copy_from_slice(&(ELF64_PHDR_SIZE as u16).to_le_bytes());
        elf[56..58].copy_from_slice(&ph_count.to_le_bytes());

        let mut ph_off = 64usize;
        // PHDR 0: PT_LOAD
        elf[ph_off..ph_off + 4].copy_from_slice(&PT_LOAD.to_le_bytes());
        elf[ph_off + 4..ph_off + 8].copy_from_slice(&5u32.to_le_bytes()); // PF_R | PF_X
        elf[ph_off + 8..ph_off + 16].copy_from_slice(&code_file_off.to_le_bytes());
        elf[ph_off + 16..ph_off + 24].copy_from_slice(&paddr.to_le_bytes());
        elf[ph_off + 24..ph_off + 32].copy_from_slice(&paddr.to_le_bytes());
        elf[ph_off + 32..ph_off + 40].copy_from_slice(&(code.len() as u64).to_le_bytes());
        elf[ph_off + 40..ph_off + 48].copy_from_slice(&memsz.to_le_bytes());
        elf[ph_off + 48..ph_off + 56].copy_from_slice(&0x1000u64.to_le_bytes());
        ph_off += ELF64_PHDR_SIZE;

        if include_pvh_note {
            elf[ph_off..ph_off + 4].copy_from_slice(&PT_NOTE.to_le_bytes());
            elf[ph_off + 4..ph_off + 8].copy_from_slice(&4u32.to_le_bytes());
            elf[ph_off + 8..ph_off + 16].copy_from_slice(&note_file_off.to_le_bytes());
            elf[ph_off + 16..ph_off + 24].copy_from_slice(&note_file_off.to_le_bytes());
            elf[ph_off + 24..ph_off + 32].copy_from_slice(&note_file_off.to_le_bytes());
            elf[ph_off + 32..ph_off + 40].copy_from_slice(&20u64.to_le_bytes());
            elf[ph_off + 40..ph_off + 48].copy_from_slice(&20u64.to_le_bytes());
            elf[ph_off + 48..ph_off + 56].copy_from_slice(&4u64.to_le_bytes());
            ph_off += ELF64_PHDR_SIZE;

            let n = note_file_off as usize;
            elf[n..n + 4].copy_from_slice(&4u32.to_le_bytes());
            elf[n + 4..n + 8].copy_from_slice(&4u32.to_le_bytes());
            elf[n + 8..n + 12].copy_from_slice(&XEN_ELFNOTE_PHYS32_ENTRY.to_le_bytes());
            elf[n + 12..n + 16].copy_from_slice(XEN_NOTE_OWNER);
            let entry = entry_override.unwrap_or(paddr as u32);
            elf[n + 16..n + 20].copy_from_slice(&entry.to_le_bytes());
        }

        if include_interp {
            elf[ph_off..ph_off + 4].copy_from_slice(&PT_INTERP.to_le_bytes());
            elf[ph_off + 8..ph_off + 16].copy_from_slice(&0x1000u64.to_le_bytes());
            elf[ph_off + 32..ph_off + 40].copy_from_slice(&4u64.to_le_bytes());
            elf[ph_off + 40..ph_off + 48].copy_from_slice(&4u64.to_le_bytes());
        }

        let start = code_file_off as usize;
        elf[start..start + code.len()].copy_from_slice(code);
        elf
    }

    /// Build a minimal valid ELF32 Static-PVH binary with two sequential notes in PT_NOTE.
    fn build_test_elf32_pvh(paddr: u32, code: &[u8], memsz: u32) -> Vec<u8> {
        let code_file_off: u32 = 0x1000;
        let note_file_off: u32 = 0x2000;
        let mut elf = vec![0u8; 0x3000];

        // ELF32 header
        elf[0..4].copy_from_slice(&ELF_MAGIC);
        elf[4] = ELFCLASS32;
        elf[5] = ELFDATA2LSB;
        elf[6] = EV_CURRENT;
        elf[16..18].copy_from_slice(&ET_EXEC.to_le_bytes());
        elf[18..20].copy_from_slice(&EM_386.to_le_bytes());
        elf[20..24].copy_from_slice(&1u32.to_le_bytes());
        elf[24..28].copy_from_slice(&paddr.to_le_bytes());
        elf[28..32].copy_from_slice(&(ELF32_EHDR_SIZE as u32).to_le_bytes()); // e_phoff
        elf[40..42].copy_from_slice(&(ELF32_EHDR_SIZE as u16).to_le_bytes());
        elf[42..44].copy_from_slice(&(ELF32_PHDR_SIZE as u16).to_le_bytes());
        elf[44..46].copy_from_slice(&2u16.to_le_bytes()); // e_phnum

        // Note 1: unrelated GNU note (namesz=4, descsz=3 -> padded to 4, total 20 bytes)
        // Note 2: Xen PVH note (namesz=4, descsz=4, total 20 bytes)
        let note_total: u32 = 40;
        let ph0 = ELF32_EHDR_SIZE;
        elf[ph0..ph0 + 4].copy_from_slice(&PT_LOAD.to_le_bytes());
        elf[ph0 + 4..ph0 + 8].copy_from_slice(&code_file_off.to_le_bytes());
        elf[ph0 + 8..ph0 + 12].copy_from_slice(&paddr.to_le_bytes());
        elf[ph0 + 12..ph0 + 16].copy_from_slice(&paddr.to_le_bytes());
        elf[ph0 + 16..ph0 + 20].copy_from_slice(&(code.len() as u32).to_le_bytes());
        elf[ph0 + 20..ph0 + 24].copy_from_slice(&memsz.to_le_bytes());
        elf[ph0 + 24..ph0 + 28].copy_from_slice(&5u32.to_le_bytes());
        elf[ph0 + 28..ph0 + 32].copy_from_slice(&0x1000u32.to_le_bytes());

        let ph1 = ph0 + ELF32_PHDR_SIZE;
        elf[ph1..ph1 + 4].copy_from_slice(&PT_NOTE.to_le_bytes());
        elf[ph1 + 4..ph1 + 8].copy_from_slice(&note_file_off.to_le_bytes());
        elf[ph1 + 8..ph1 + 12].copy_from_slice(&note_file_off.to_le_bytes());
        elf[ph1 + 12..ph1 + 16].copy_from_slice(&note_file_off.to_le_bytes());
        elf[ph1 + 16..ph1 + 20].copy_from_slice(&note_total.to_le_bytes());
        elf[ph1 + 20..ph1 + 24].copy_from_slice(&note_total.to_le_bytes());
        elf[ph1 + 24..ph1 + 28].copy_from_slice(&4u32.to_le_bytes());
        elf[ph1 + 28..ph1 + 32].copy_from_slice(&4u32.to_le_bytes());

        let n1 = note_file_off as usize;
        elf[n1..n1 + 4].copy_from_slice(&4u32.to_le_bytes());
        elf[n1 + 4..n1 + 8].copy_from_slice(&3u32.to_le_bytes());
        elf[n1 + 8..n1 + 12].copy_from_slice(&1u32.to_le_bytes());
        elf[n1 + 12..n1 + 16].copy_from_slice(b"GNU\0");
        elf[n1 + 16..n1 + 19].copy_from_slice(&[1, 2, 3]);

        let n2 = n1 + 20;
        elf[n2..n2 + 4].copy_from_slice(&4u32.to_le_bytes());
        elf[n2 + 4..n2 + 8].copy_from_slice(&4u32.to_le_bytes());
        elf[n2 + 8..n2 + 12].copy_from_slice(&XEN_ELFNOTE_PHYS32_ENTRY.to_le_bytes());
        elf[n2 + 12..n2 + 16].copy_from_slice(XEN_NOTE_OWNER);
        elf[n2 + 16..n2 + 20].copy_from_slice(&paddr.to_le_bytes());

        let start = code_file_off as usize;
        elf[start..start + code.len()].copy_from_slice(code);
        elf
    }

    #[test]
    fn parses_valid_elf64_pvh_and_loads_with_bss_zero_fill() {
        let code = [0xfa, 0xf4, 0x90, 0x90];
        let elf = build_test_elf64_pvh(0x0020_0000, &code, 0x2000, true, false, None);
        assert!(has_pvh_note(&elf));

        let mem = GuestMemoryManager::new(16 * 1024 * 1024).unwrap();
        // Pre-poison BSS region to prove zero-fill actually clears it.
        let poison = [0xAAu8; 64];
        mem.inner()
            .write_slice(&poison, GuestAddress(0x0020_0000 + code.len() as u64))
            .unwrap();

        let info = load_pvh_into_memory(&mem, &elf, Some("console=ttyS0 noble=1"), 0).unwrap();
        assert_eq!(info.class, ElfClass::Elf64);
        assert_eq!(info.phys32_entry, 0x0020_0000);
        assert_eq!(info.hvm_start_info_paddr, PVH_START_INFO_ADDR);
        assert_eq!(info.memmap_paddr, PVH_MEMMAP_ADDR);
        assert_eq!(info.memmap_entries, 2);
        assert_eq!(info.cmdline_paddr, PVH_CMDLINE_ADDR);
        assert_eq!(info.load_segment_count, 1);
        assert_eq!(info.highest_paddr_end, 0x0020_2000);

        // Verify loaded code bytes and zero-filled BSS.
        let mut loaded = [0u8; 68];
        mem.inner()
            .read_slice(&mut loaded, GuestAddress(0x0020_0000))
            .unwrap();
        assert_eq!(&loaded[..4], &code);
        assert!(loaded[4..].iter().all(|&b| b == 0));

        // Verify hvm_start_info binary layout in guest RAM.
        let mut raw_start_info = [0u8; HVM_START_INFO_SIZE];
        mem.inner()
            .read_slice(&mut raw_start_info, GuestAddress(PVH_START_INFO_ADDR))
            .unwrap();
        assert_eq!(
            u32::from_le_bytes(raw_start_info[0..4].try_into().unwrap()),
            XEN_HVM_START_MAGIC_VALUE
        );
        assert_eq!(
            u32::from_le_bytes(raw_start_info[4..8].try_into().unwrap()),
            XEN_HVM_START_INFO_VERSION
        );
        assert_eq!(
            u64::from_le_bytes(raw_start_info[24..32].try_into().unwrap()),
            PVH_CMDLINE_ADDR
        );
        assert_eq!(
            u64::from_le_bytes(raw_start_info[40..48].try_into().unwrap()),
            PVH_MEMMAP_ADDR
        );
        assert_eq!(
            u32::from_le_bytes(raw_start_info[48..52].try_into().unwrap()),
            2
        );

        // Verify memmap entries match E820 layout (low RAM + high RAM).
        let mut raw_memmap = [0u8; 2 * HVM_MEMMAP_ENTRY_SIZE];
        mem.inner()
            .read_slice(&mut raw_memmap, GuestAddress(PVH_MEMMAP_ADDR))
            .unwrap();
        assert_eq!(u64::from_le_bytes(raw_memmap[0..8].try_into().unwrap()), 0);
        assert_eq!(
            u64::from_le_bytes(raw_memmap[8..16].try_into().unwrap()),
            LOW_MEMORY_END
        );
        assert_eq!(
            u32::from_le_bytes(raw_memmap[16..20].try_into().unwrap()),
            E820_RAM
        );
        assert_eq!(
            u64::from_le_bytes(raw_memmap[24..32].try_into().unwrap()),
            HIMEM_START
        );
        assert_eq!(
            u64::from_le_bytes(raw_memmap[32..40].try_into().unwrap()),
            16 * 1024 * 1024 - HIMEM_START
        );
        assert_eq!(
            u32::from_le_bytes(raw_memmap[40..44].try_into().unwrap()),
            E820_RAM
        );

        // Verify NUL-terminated command line.
        let mut cmd_buf = [0u8; 22];
        mem.inner()
            .read_slice(&mut cmd_buf, GuestAddress(PVH_CMDLINE_ADDR))
            .unwrap();
        assert_eq!(&cmd_buf, b"console=ttyS0 noble=1\0");
    }

    #[test]
    fn parses_valid_elf32_pvh_with_multiple_notes() {
        let code = [0xb0, 0x41, 0xf4];
        let elf = build_test_elf32_pvh(0x0010_0000, &code, 0x1000);
        assert!(has_pvh_note(&elf));

        let parsed = parse_pvh_elf(&elf, 16 * 1024 * 1024).unwrap();
        assert_eq!(parsed.class, ElfClass::Elf32);
        assert_eq!(parsed.phys32_entry, 0x0010_0000);
        assert_eq!(parsed.load_segments.len(), 1);
        assert_eq!(parsed.highest_paddr_end, 0x0010_1000);
    }

    #[test]
    fn pvh_32bit_segment_descriptors_match_xen_spec() {
        let cs = pvh_code32_segment();
        assert_eq!(cs.base, 0);
        assert_eq!(cs.limit, 0xffff_ffff);
        assert_eq!(cs.selector, 0x08);
        assert_eq!(cs.type_, 0xb);
        assert_eq!(cs.present, 1);
        assert_eq!(cs.s, 1);
        assert_eq!(cs.db, 1);
        assert_eq!(cs.l, 0);
        assert_eq!(cs.g, 1);
        assert_eq!(cs.dpl, 0);
        assert_eq!(cs.unusable, 0);

        let ds = pvh_data32_segment();
        assert_eq!(ds.base, 0);
        assert_eq!(ds.limit, 0xffff_ffff);
        assert_eq!(ds.selector, 0x10);
        assert_eq!(ds.type_, 0x3);
        assert_eq!(ds.present, 1);
        assert_eq!(ds.s, 1);
        assert_eq!(ds.db, 1);
        assert_eq!(ds.l, 0);
        assert_eq!(ds.g, 1);
        assert_eq!(ds.dpl, 0);
        assert_eq!(ds.unusable, 0);
    }

    #[test]
    fn rejects_missing_pvh_note() {
        let elf = build_test_elf64_pvh(0x0020_0000, &[0xf4], 0x1000, false, false, None);
        assert!(!has_pvh_note(&elf));
        let err = parse_pvh_elf(&elf, 16 * 1024 * 1024).unwrap_err();
        assert_eq!(err, PvhError::MissingPvhEntryNote);
    }

    #[test]
    fn rejects_pt_interp_segment() {
        let elf = build_test_elf64_pvh(0x0020_0000, &[0xf4], 0x1000, true, true, None);
        let err = parse_pvh_elf(&elf, 16 * 1024 * 1024).unwrap_err();
        assert_eq!(err, PvhError::DynamicInterpreterNotAllowed);
    }

    #[test]
    fn rejects_filesz_greater_than_memsz() {
        let elf = build_test_elf64_pvh(0x0020_0000, &[0xf4; 16], 8, true, false, None);
        let err = parse_pvh_elf(&elf, 16 * 1024 * 1024).unwrap_err();
        assert_eq!(
            err,
            PvhError::FileSizeExceedsMemSize {
                index: 0,
                filesz: 16,
                memsz: 8,
            }
        );
    }

    #[test]
    fn rejects_segment_out_of_guest_ram() {
        let elf = build_test_elf64_pvh(0x00ff_f000, &[0xf4; 4], 0x2000, true, false, None);
        let err = parse_pvh_elf(&elf, 16 * 1024 * 1024).unwrap_err();
        assert_eq!(
            err,
            PvhError::SegmentOutOfMemoryBounds {
                index: 0,
                end: 0x0100_1000,
                memory_size: 16 * 1024 * 1024,
            }
        );
    }

    #[test]
    fn rejects_segment_paddr_overflow() {
        let elf = build_test_elf64_pvh(u64::MAX - 0x10, &[0xf4; 4], 0x100, true, false, Some(0));
        let err = parse_pvh_elf(&elf, 16 * 1024 * 1024).unwrap_err();
        assert_eq!(
            err,
            PvhError::SegmentAddressOverflow {
                index: 0,
                paddr: u64::MAX - 0x10,
                memsz: 0x100,
            }
        );
    }

    #[test]
    fn rejects_entry_outside_loaded_segments() {
        let elf = build_test_elf64_pvh(
            0x0020_0000,
            &[0xf4; 4],
            0x1000,
            true,
            false,
            Some(0x0030_0000),
        );
        let err = parse_pvh_elf(&elf, 16 * 1024 * 1024).unwrap_err();
        assert_eq!(
            err,
            PvhError::EntryPointNotMapped {
                phys32_entry: 0x0030_0000
            }
        );
    }

    #[test]
    fn rejects_segment_overlapping_hvm_start_info() {
        let elf = build_test_elf64_pvh(PVH_START_INFO_ADDR, &[0xf4; 4], 0x100, true, false, None);
        let mem = GuestMemoryManager::new(16 * 1024 * 1024).unwrap();
        let err = load_pvh_into_memory(&mem, &elf, None, 0).unwrap_err();
        assert_eq!(
            err,
            PvhError::BootStructOverlap {
                segment_index: 0,
                region: "hvm_start_info",
                region_start: PVH_START_INFO_ADDR,
                region_end: PVH_START_INFO_ADDR + HVM_START_INFO_SIZE as u64,
            }
        );
    }

    #[test]
    fn rejects_cmdline_with_interior_nul() {
        let elf = build_test_elf64_pvh(0x0020_0000, &[0xf4; 4], 0x1000, true, false, None);
        let mem = GuestMemoryManager::new(16 * 1024 * 1024).unwrap();
        let err = load_pvh_into_memory(&mem, &elf, Some("bad\0arg"), 0).unwrap_err();
        assert_eq!(err, PvhError::CmdlineContainsInteriorNul);
    }

    #[test]
    fn accepts_8byte_pvh_entry_descriptor_and_rejects_high_bits() {
        let mut elf = build_test_elf64_pvh(0x0020_0000, &[0xf4; 4], 0x1000, true, false, None);
        // Expand PT_NOTE filesz/memsz from 20 to 24 bytes for an 8-byte descriptor.
        let ph1 = 64 + ELF64_PHDR_SIZE;
        elf[ph1 + 32..ph1 + 40].copy_from_slice(&24u64.to_le_bytes());
        elf[ph1 + 40..ph1 + 48].copy_from_slice(&24u64.to_le_bytes());
        let n = 0x2000usize;
        elf[n + 4..n + 8].copy_from_slice(&8u32.to_le_bytes());
        elf[n + 16..n + 24].copy_from_slice(&0x0000_0000_0020_0000u64.to_le_bytes());

        let parsed = parse_pvh_elf(&elf, 16 * 1024 * 1024).unwrap();
        assert_eq!(parsed.phys32_entry, 0x0020_0000);

        // Non-zero upper 32 bits must fail closed.
        elf[n + 16..n + 24].copy_from_slice(&0x0000_0001_0020_0000u64.to_le_bytes());
        let err = parse_pvh_elf(&elf, 16 * 1024 * 1024).unwrap_err();
        assert_eq!(
            err,
            PvhError::InvalidEntryAddress {
                entry: 0x0000_0001_0020_0000
            }
        );
    }

    #[test]
    fn rejects_wrong_note_owner_and_conflicting_pvh_notes() {
        // Owner "GNU\0" with type 18 must NOT satisfy XEN_ELFNOTE_PHYS32_ENTRY.
        let mut wrong_owner =
            build_test_elf64_pvh(0x0020_0000, &[0xf4; 4], 0x1000, true, false, None);
        wrong_owner[0x2000 + 12..0x2000 + 16].copy_from_slice(b"GNU\0");
        let err = parse_pvh_elf(&wrong_owner, 16 * 1024 * 1024).unwrap_err();
        assert_eq!(err, PvhError::MissingPvhEntryNote);

        // Two Xen PVH notes with differing entry points must fail closed.
        let mut conflicting =
            build_test_elf64_pvh(0x0020_0000, &[0xf4; 4], 0x1000, true, false, None);
        let ph1 = 64 + ELF64_PHDR_SIZE;
        conflicting[ph1 + 32..ph1 + 40].copy_from_slice(&40u64.to_le_bytes());
        conflicting[ph1 + 40..ph1 + 48].copy_from_slice(&40u64.to_le_bytes());
        let n2 = 0x2000usize + 20;
        conflicting[n2..n2 + 4].copy_from_slice(&4u32.to_le_bytes());
        conflicting[n2 + 4..n2 + 8].copy_from_slice(&4u32.to_le_bytes());
        conflicting[n2 + 8..n2 + 12].copy_from_slice(&XEN_ELFNOTE_PHYS32_ENTRY.to_le_bytes());
        conflicting[n2 + 12..n2 + 16].copy_from_slice(XEN_NOTE_OWNER);
        conflicting[n2 + 16..n2 + 20].copy_from_slice(&0x0020_0004u32.to_le_bytes());
        let err = parse_pvh_elf(&conflicting, 16 * 1024 * 1024).unwrap_err();
        assert_eq!(
            err,
            PvhError::ConflictingPvhEntryNotes {
                first: 0x0020_0000,
                second: 0x0020_0004,
            }
        );
    }

    #[test]
    fn rejects_overlapping_pt_load_segments() {
        let mut elf = build_test_elf64_pvh(0x0020_0000, &[0xf4; 4], 0x2000, true, false, None);
        // Add a second PT_LOAD at phdr index 2 overlapping [0x20_1000..0x20_3000).
        elf[56..58].copy_from_slice(&3u16.to_le_bytes());
        let ph2 = 64 + 2 * ELF64_PHDR_SIZE;
        elf[ph2..ph2 + 4].copy_from_slice(&PT_LOAD.to_le_bytes());
        elf[ph2 + 4..ph2 + 8].copy_from_slice(&6u32.to_le_bytes());
        elf[ph2 + 8..ph2 + 16].copy_from_slice(&0x1000u64.to_le_bytes());
        elf[ph2 + 16..ph2 + 24].copy_from_slice(&0x0020_1000u64.to_le_bytes());
        elf[ph2 + 24..ph2 + 32].copy_from_slice(&0x0020_1000u64.to_le_bytes());
        elf[ph2 + 32..ph2 + 40].copy_from_slice(&4u64.to_le_bytes());
        elf[ph2 + 40..ph2 + 48].copy_from_slice(&0x2000u64.to_le_bytes());
        elf[ph2 + 48..ph2 + 56].copy_from_slice(&0x1000u64.to_le_bytes());

        let err = parse_pvh_elf(&elf, 16 * 1024 * 1024).unwrap_err();
        assert_eq!(
            err,
            PvhError::OverlappingLoadSegments {
                first_index: 0,
                second_index: 1,
            }
        );
    }
}
