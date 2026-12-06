//! Deterministic pure-Rust `newc` CPIO initramfs builder for ChaosControl guest binaries.
//!
//! Linux natively unpacks uncompressed SVR4 `newc` (`070701`) CPIO initramfs
//! images directly without external tools (`cpio`, `gzip`, or shell pipelines).
//! Every header field that could vary across hosts (`mtime`, `uid`, `gid`,
//! `devmajor`, `devminor`, inode numbers, and entry ordering) is fixed so two
//! runs on the same static x86_64 ELF produce byte-identical archives.

use crate::validated_config::{Blake3Digest, PositiveUsize};
pub use crate::validated_config::{InitrdPackSchemaV1, INITRD_PACK_SCHEMA_V1};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::BTreeSet;
use std::fmt::{self, Write as _};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::str::FromStr;

/// Stable schema identifier for [`InitrdPackReceipt`].
pub const INITRD_PACK_SCHEMA: &str = INITRD_PACK_SCHEMA_V1;

/// Maximum accepted guest binary size (128 MiB).
pub const MAX_GUEST_BIN_BYTES: usize = 128 * 1024 * 1024;
/// Maximum number of shared libraries bundled via `--bundle-shared-libs`.
pub const MAX_BUNDLED_SHARED_LIBS: usize = 128;
/// Maximum total bytes across all bundled shared libraries (256 MiB).
pub const MAX_BUNDLED_SHARED_LIBS_BYTES: usize = 256 * 1024 * 1024;

/// Sorted base directories emitted into every packed initramfs image.
pub const INITRD_DIRECTORIES: [&str; 6] = [
    "dev",
    "proc",
    "sys",
    "sys/kernel",
    "sys/kernel/debug",
    "tmp",
];

const CPIO_NEWC_MAGIC: &str = "070701";
const CPIO_TRAILER: &str = "TRAILER!!!";
const MODE_DIR_0755: u32 = 0o040755;
const MODE_REG_0755: u32 = 0o100755;

const ELF_MAGIC: [u8; 4] = [0x7f, b'E', b'L', b'F'];
const ELF64_HEADER_SIZE: usize = 64;
const ELF64_PHDR_MIN_SIZE: usize = 56;
const ELFCLASS64: u8 = 2;
const ELFDATA2LSB: u8 = 1;
const EM_X86_64: u16 = 62;
const PT_INTERP: u32 = 3;
const PN_XNUM: u16 = 0xffff;

/// Validation error for [`InitrdOutputPath`], [`InitrdEntryPath`], and [`InitrdEntryList`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InitrdReceiptValidationError {
    /// Output path was empty or whitespace-only.
    EmptyOutputPath,
    /// Output path contained an embedded NUL byte.
    OutputPathContainsNul,
    /// An initrd CPIO entry path was empty, absolute, non-canonical, or contained traversal / control bytes.
    InvalidEntryPath(String),
    /// The initrd entry list was empty.
    EmptyEntries,
    /// The initrd entry list did not contain the mandatory `"init"` entry.
    MissingInitEntry,
    /// The initrd entry list contained a duplicate entry.
    DuplicateEntry(String),
    /// Entries within the directory prefix or extra-file suffix were not strictly sorted.
    UnsortedEntries {
        /// Preceding entry path.
        previous: String,
        /// Out-of-order entry path.
        next: String,
    },
}

impl fmt::Display for InitrdReceiptValidationError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyOutputPath => write!(formatter, "initrd output path must be non-empty"),
            Self::OutputPathContainsNul => {
                write!(formatter, "initrd output path must not contain NUL bytes")
            }
            Self::InvalidEntryPath(raw) => write!(
                formatter,
                "invalid initrd entry path {raw:?} (expected canonical relative POSIX path without '/', '.', '..', '\\\\', or control bytes)"
            ),
            Self::EmptyEntries => write!(formatter, "initrd entries must be non-empty"),
            Self::MissingInitEntry => {
                write!(formatter, "initrd entries must contain mandatory 'init' entry")
            }
            Self::DuplicateEntry(entry) => {
                write!(formatter, "duplicate initrd entry {entry:?}")
            }
            Self::UnsortedEntries { previous, next } => write!(
                formatter,
                "initrd entries must be strictly sorted within each section ({previous:?} before {next:?})"
            ),
        }
    }
}

impl std::error::Error for InitrdReceiptValidationError {}

/// Validated non-empty, NUL-free output path recorded in [`InitrdPackReceipt`].
///
/// Direct tuple construction and field access are forbidden because the inner
/// `String` is private:
///
/// ```compile_fail
/// use chaoscontrol_explore::initrd::InitrdOutputPath;
///
/// let _ = InitrdOutputPath(String::new());
/// ```
///
/// ```compile_fail
/// use chaoscontrol_explore::initrd::InitrdOutputPath;
///
/// let path = InitrdOutputPath::parse("/tmp/initrd.cpio").unwrap();
/// let _ = &path.0;
/// ```
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct InitrdOutputPath(String);

impl InitrdOutputPath {
    /// Validate and construct an [`InitrdOutputPath`] from a string slice.
    pub fn parse(raw: &str) -> Result<Self, InitrdReceiptValidationError> {
        Self::validate_str(raw)?;
        Ok(Self(raw.to_string()))
    }

    /// Validate and construct an [`InitrdOutputPath`] from an owned or borrowed string.
    pub fn try_new(raw: impl Into<String>) -> Result<Self, InitrdReceiptValidationError> {
        let value = raw.into();
        Self::validate_str(&value)?;
        Ok(Self(value))
    }

    fn validate_str(raw: &str) -> Result<(), InitrdReceiptValidationError> {
        if raw.contains('\0') {
            return Err(InitrdReceiptValidationError::OutputPathContainsNul);
        }
        if raw.trim().is_empty() {
            return Err(InitrdReceiptValidationError::EmptyOutputPath);
        }
        Ok(())
    }

    /// Borrow the validated output path as a `&str`.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Borrow the validated output path as a [`Path`].
    #[must_use]
    pub fn as_path(&self) -> &Path {
        Path::new(&self.0)
    }

    /// Consume and return the validated inner `String`.
    #[must_use]
    pub fn into_inner(self) -> String {
        self.0
    }
}

impl AsRef<str> for InitrdOutputPath {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl AsRef<Path> for InitrdOutputPath {
    fn as_ref(&self) -> &Path {
        self.as_path()
    }
}

impl fmt::Display for InitrdOutputPath {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl FromStr for InitrdOutputPath {
    type Err = InitrdReceiptValidationError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        Self::parse(raw)
    }
}

impl TryFrom<&str> for InitrdOutputPath {
    type Error = InitrdReceiptValidationError;

    fn try_from(raw: &str) -> Result<Self, Self::Error> {
        Self::parse(raw)
    }
}

impl TryFrom<String> for InitrdOutputPath {
    type Error = InitrdReceiptValidationError;

    fn try_from(raw: String) -> Result<Self, Self::Error> {
        Self::try_new(raw)
    }
}

impl From<InitrdOutputPath> for String {
    fn from(value: InitrdOutputPath) -> Self {
        value.into_inner()
    }
}

impl PartialEq<&str> for InitrdOutputPath {
    fn eq(&self, other: &&str) -> bool {
        self.0 == *other
    }
}

impl PartialEq<str> for InitrdOutputPath {
    fn eq(&self, other: &str) -> bool {
        self.0 == other
    }
}

impl Serialize for InitrdOutputPath {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for InitrdOutputPath {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::try_new(raw).map_err(serde::de::Error::custom)
    }
}

/// Validated canonical relative POSIX CPIO archive entry path.
///
/// Rejects empty paths, leading/trailing `/`, empty segments (`//`), `.` and
/// `..` traversal components, backslashes (`\\`), NUL bytes, and ASCII control
/// characters.
///
/// Direct tuple construction and field access are forbidden because the inner
/// `String` is private:
///
/// ```compile_fail
/// use chaoscontrol_explore::initrd::InitrdEntryPath;
///
/// let _ = InitrdEntryPath("../escape".to_string());
/// ```
///
/// ```compile_fail
/// use chaoscontrol_explore::initrd::InitrdEntryPath;
///
/// let entry = InitrdEntryPath::parse("init").unwrap();
/// let _ = &entry.0;
/// ```
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct InitrdEntryPath(String);

impl InitrdEntryPath {
    /// Validate and construct an [`InitrdEntryPath`] from a string slice.
    pub fn parse(raw: &str) -> Result<Self, InitrdReceiptValidationError> {
        Self::validate_str(raw)?;
        Ok(Self(raw.to_string()))
    }

    /// Validate and construct an [`InitrdEntryPath`] from an owned or borrowed string.
    pub fn try_new(raw: impl Into<String>) -> Result<Self, InitrdReceiptValidationError> {
        let value = raw.into();
        Self::validate_str(&value)?;
        Ok(Self(value))
    }

    fn validate_str(raw: &str) -> Result<(), InitrdReceiptValidationError> {
        if raw.is_empty()
            || raw.starts_with('/')
            || raw.ends_with('/')
            || raw.contains('\\')
            || raw.bytes().any(|byte| byte < 0x20 || byte == 0x7f)
        {
            return Err(InitrdReceiptValidationError::InvalidEntryPath(
                raw.to_string(),
            ));
        }
        for segment in raw.split('/') {
            if segment.is_empty() || segment == "." || segment == ".." {
                return Err(InitrdReceiptValidationError::InvalidEntryPath(
                    raw.to_string(),
                ));
            }
        }
        Ok(())
    }

    /// Borrow the validated CPIO entry path.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Consume and return the validated inner `String`.
    #[must_use]
    pub fn into_inner(self) -> String {
        self.0
    }
}

impl AsRef<str> for InitrdEntryPath {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Display for InitrdEntryPath {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl FromStr for InitrdEntryPath {
    type Err = InitrdReceiptValidationError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        Self::parse(raw)
    }
}

impl TryFrom<&str> for InitrdEntryPath {
    type Error = InitrdReceiptValidationError;

    fn try_from(raw: &str) -> Result<Self, Self::Error> {
        Self::parse(raw)
    }
}

impl TryFrom<String> for InitrdEntryPath {
    type Error = InitrdReceiptValidationError;

    fn try_from(raw: String) -> Result<Self, Self::Error> {
        Self::try_new(raw)
    }
}

impl From<InitrdEntryPath> for String {
    fn from(value: InitrdEntryPath) -> Self {
        value.into_inner()
    }
}

impl PartialEq<&str> for InitrdEntryPath {
    fn eq(&self, other: &&str) -> bool {
        self.0 == *other
    }
}

impl PartialEq<str> for InitrdEntryPath {
    fn eq(&self, other: &str) -> bool {
        self.0 == other
    }
}

impl Serialize for InitrdEntryPath {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for InitrdEntryPath {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::try_new(raw).map_err(serde::de::Error::custom)
    }
}

/// Validated canonical CPIO entry list emitted into an initramfs archive.
///
/// Enforces:
/// - Non-empty entry list containing mandatory `"init"`
/// - Every entry is a validated [`InitrdEntryPath`] (no `..`, leading `/`, or NUL)
/// - All entries are unique
/// - Entries before `"init"` (directories) are strictly sorted lexicographically
/// - Entries after `"init"` (bundled extra files) are strictly sorted lexicographically
///
/// Direct tuple construction and field access are forbidden because the inner
/// `Vec<InitrdEntryPath>` is private:
///
/// ```compile_fail
/// use chaoscontrol_explore::initrd::InitrdEntryList;
///
/// let _ = InitrdEntryList(vec![]);
/// ```
///
/// ```compile_fail
/// use chaoscontrol_explore::initrd::InitrdEntryList;
///
/// let entries = InitrdEntryList::try_from_strings(["dev", "init"]).unwrap();
/// let _ = &entries.0;
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct InitrdEntryList(Vec<InitrdEntryPath>);

impl InitrdEntryList {
    /// Validate an owned vector of [`InitrdEntryPath`] archive entries.
    pub fn try_new(entries: Vec<InitrdEntryPath>) -> Result<Self, InitrdReceiptValidationError> {
        Self::validate_entries(&entries)?;
        Ok(Self(entries))
    }

    /// Validate and construct from any iterable of entry path strings.
    pub fn try_from_strings<I, S>(entries: I) -> Result<Self, InitrdReceiptValidationError>
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let parsed = entries
            .into_iter()
            .map(InitrdEntryPath::try_new)
            .collect::<Result<Vec<_>, _>>()?;
        Self::try_new(parsed)
    }

    fn validate_entries(entries: &[InitrdEntryPath]) -> Result<(), InitrdReceiptValidationError> {
        if entries.is_empty() {
            return Err(InitrdReceiptValidationError::EmptyEntries);
        }
        let mut seen = BTreeSet::new();
        let mut init_index = None;
        for (index, entry) in entries.iter().enumerate() {
            if !seen.insert(entry.as_str()) {
                return Err(InitrdReceiptValidationError::DuplicateEntry(
                    entry.as_str().to_string(),
                ));
            }
            if entry.as_str() == "init" {
                init_index = Some(index);
            }
        }
        let Some(init_pos) = init_index else {
            return Err(InitrdReceiptValidationError::MissingInitEntry);
        };
        for section in [&entries[..init_pos], &entries[init_pos + 1..]] {
            for pair in section.windows(2) {
                if pair[0].as_str() >= pair[1].as_str() {
                    return Err(InitrdReceiptValidationError::UnsortedEntries {
                        previous: pair[0].as_str().to_string(),
                        next: pair[1].as_str().to_string(),
                    });
                }
            }
        }
        Ok(())
    }

    /// Borrow the validated archive entries as a slice.
    #[must_use]
    pub fn as_slice(&self) -> &[InitrdEntryPath] {
        &self.0
    }

    /// Return the number of entries (always `>= 1`).
    #[must_use]
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Always returns `false` because [`InitrdEntryList`] is non-empty by construction.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Iterate over validated archive entries.
    pub fn iter(&self) -> std::slice::Iter<'_, InitrdEntryPath> {
        self.0.iter()
    }

    /// Return whether `entry` is present in this archive entry list.
    #[must_use]
    pub fn contains(&self, entry: &str) -> bool {
        self.0.iter().any(|item| item.as_str() == entry)
    }

    /// Borrow entries as a `Vec<&str>` in archive order.
    #[must_use]
    pub fn as_str_vec(&self) -> Vec<&str> {
        self.0.iter().map(InitrdEntryPath::as_str).collect()
    }

    /// Consume and return the underlying `Vec<InitrdEntryPath>`.
    #[must_use]
    pub fn into_inner(self) -> Vec<InitrdEntryPath> {
        self.0
    }
}

impl AsRef<[InitrdEntryPath]> for InitrdEntryList {
    fn as_ref(&self) -> &[InitrdEntryPath] {
        self.as_slice()
    }
}

impl Serialize for InitrdEntryList {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for InitrdEntryList {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = Vec::<InitrdEntryPath>::deserialize(deserializer)?;
        Self::try_new(raw).map_err(serde::de::Error::custom)
    }
}

/// Machine-readable receipt emitted by `chaoscontrol-explore pack-initrd`.
///
/// Every field is strongly typed and validated on construction and
/// deserialization while preserving the exact `chaoscontrol.initrd-pack.v1`
/// JSON wire format.
///
/// Raw strings and zero-capable integers cannot bypass validated field types:
///
/// ```compile_fail
/// use chaoscontrol_explore::initrd::{
///     InitrdEntryList, InitrdOutputPath, InitrdPackReceipt, InitrdPackSchemaV1,
/// };
/// use chaoscontrol_explore::validated_config::{Blake3Digest, PositiveUsize};
///
/// let _ = InitrdPackReceipt {
///     schema: "chaoscontrol.initrd-pack.v1".to_string(),
///     output: InitrdOutputPath::parse("/tmp/initrd.cpio").unwrap(),
///     guest_bin_bytes: PositiveUsize::ONE,
///     initrd_bytes: PositiveUsize::ONE,
///     guest_bin_blake3: Blake3Digest::from_hash(blake3::hash(b"g")),
///     initrd_blake3: Blake3Digest::from_hash(blake3::hash(b"i")),
///     entries: InitrdEntryList::try_from_strings(["dev", "init"]).unwrap(),
/// };
/// ```
///
/// ```compile_fail
/// use chaoscontrol_explore::initrd::{
///     InitrdEntryList, InitrdOutputPath, InitrdPackReceipt, InitrdPackSchemaV1,
/// };
/// use chaoscontrol_explore::validated_config::Blake3Digest;
///
/// let _ = InitrdPackReceipt {
///     schema: InitrdPackSchemaV1::INSTANCE,
///     output: InitrdOutputPath::parse("/tmp/initrd.cpio").unwrap(),
///     guest_bin_bytes: 0usize,
///     initrd_bytes: 0usize,
///     guest_bin_blake3: Blake3Digest::from_hash(blake3::hash(b"g")),
///     initrd_blake3: Blake3Digest::from_hash(blake3::hash(b"i")),
///     entries: InitrdEntryList::try_from_strings(["dev", "init"]).unwrap(),
/// };
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InitrdPackReceipt {
    pub schema: InitrdPackSchemaV1,
    pub output: InitrdOutputPath,
    pub guest_bin_bytes: PositiveUsize,
    pub initrd_bytes: PositiveUsize,
    pub guest_bin_blake3: Blake3Digest,
    pub initrd_blake3: Blake3Digest,
    pub entries: InitrdEntryList,
}

/// Validate that `bytes` is a bounded, statically linked x86_64 ELF64 binary.
///
/// Rejects non-ELF files, non-64-bit / non-little-endian / non-x86_64 binaries,
/// malformed or truncated program header tables, and any dynamically linked
/// binary carrying a `PT_INTERP` program header.
pub fn validate_static_x86_64_elf(bytes: &[u8]) -> Result<(), String> {
    let _ = validate_x86_64_elf(bytes, false)?;
    Ok(())
}

/// Validate a bounded 64-bit little-endian x86_64 ELF64 binary, returning
/// `Ok(true)` if the binary contains a `PT_INTERP` dynamic linker header.
pub fn validate_x86_64_elf(bytes: &[u8], allow_dynamic: bool) -> Result<bool, String> {
    if bytes.is_empty() {
        return Err("guest binary is empty".to_string());
    }
    if bytes.len() > MAX_GUEST_BIN_BYTES {
        return Err(format!(
            "guest binary size {} exceeds maximum allowed {} bytes",
            bytes.len(),
            MAX_GUEST_BIN_BYTES
        ));
    }
    if bytes.len() < ELF64_HEADER_SIZE {
        return Err(format!(
            "guest binary is too small to be an ELF64 executable ({} bytes < {})",
            bytes.len(),
            ELF64_HEADER_SIZE
        ));
    }
    if bytes[0..4] != ELF_MAGIC {
        return Err("guest binary is not an ELF file (missing \\x7fELF magic)".to_string());
    }
    if bytes[4] != ELFCLASS64 {
        return Err(format!(
            "guest binary must be 64-bit ELF (ELFCLASS64 = 2), found class {}",
            bytes[4]
        ));
    }
    if bytes[5] != ELFDATA2LSB {
        return Err(format!(
            "guest binary must be little-endian ELF (ELFDATA2LSB = 1), found data encoding {}",
            bytes[5]
        ));
    }
    let e_machine = u16::from_le_bytes([bytes[18], bytes[19]]);
    if e_machine != EM_X86_64 {
        return Err(format!(
            "guest binary must target x86_64 (EM_X86_64 = {EM_X86_64}), found e_machine = {e_machine}"
        ));
    }

    let e_phoff = u64::from_le_bytes([
        bytes[32], bytes[33], bytes[34], bytes[35], bytes[36], bytes[37], bytes[38], bytes[39],
    ]);
    let e_phentsize = u16::from_le_bytes([bytes[54], bytes[55]]);
    let e_phnum = u16::from_le_bytes([bytes[56], bytes[57]]);

    if e_phnum == PN_XNUM {
        return Err(
            "guest binary uses extended program header count (PN_XNUM), which is unsupported"
                .to_string(),
        );
    }
    if e_phnum == 0 {
        return Err("guest binary has no ELF program headers".to_string());
    }
    let phentsize = usize::from(e_phentsize);
    if phentsize < ELF64_PHDR_MIN_SIZE {
        return Err(format!(
            "guest binary has invalid ELF64 program header entry size {phentsize} (< {ELF64_PHDR_MIN_SIZE})"
        ));
    }
    let phoff = usize::try_from(e_phoff)
        .map_err(|_| "guest binary ELF program header offset overflows usize".to_string())?;
    let phnum = usize::from(e_phnum);
    let table_bytes = phnum
        .checked_mul(phentsize)
        .ok_or_else(|| "guest binary ELF program header table size overflows usize".to_string())?;
    let table_end = phoff
        .checked_add(table_bytes)
        .ok_or_else(|| "guest binary ELF program header table end overflows usize".to_string())?;
    if table_end > bytes.len() {
        return Err(format!(
            "guest binary ELF program header table ({phoff}..{table_end}) exceeds file size {}",
            bytes.len()
        ));
    }

    let mut has_pt_interp = false;
    for index in 0..phnum {
        let entry_offset = phoff + index * phentsize;
        let p_type = u32::from_le_bytes([
            bytes[entry_offset],
            bytes[entry_offset + 1],
            bytes[entry_offset + 2],
            bytes[entry_offset + 3],
        ]);
        if p_type == PT_INTERP {
            has_pt_interp = true;
            if !allow_dynamic {
                return Err(
                    "guest binary contains a PT_INTERP program header (dynamically linked); \
                     pass --bundle-shared-libs to bundle runtime shared libraries, or build a \
                     statically linked binary (for example, x86_64-unknown-linux-musl)"
                        .to_string(),
                );
            }
        }
    }

    Ok(has_pt_interp)
}

fn pad_to_4(buf: &mut Vec<u8>) {
    let rem = buf.len() % 4;
    if rem != 0 {
        buf.resize(buf.len() + (4 - rem), 0);
    }
}

fn push_newc_entry(
    buf: &mut Vec<u8>,
    ino: u32,
    mode: u32,
    nlink: u32,
    name: &str,
    data: &[u8],
) -> Result<(), String> {
    let namesize =
        u32::try_from(name.len() + 1).map_err(|_| format!("CPIO entry name too long: {name}"))?;
    let filesize = u32::try_from(data.len())
        .map_err(|_| format!("CPIO entry payload exceeds u32 length: {name}"))?;

    let mut header = String::with_capacity(110);
    write!(
        &mut header,
        "{CPIO_NEWC_MAGIC}{ino:08X}{mode:08X}{uid:08X}{gid:08X}{nlink:08X}{mtime:08X}\
         {filesize:08X}{devmajor:08X}{devminor:08X}{rdevmajor:08X}{rdevminor:08X}\
         {namesize:08X}{check:08X}",
        uid = 0u32,
        gid = 0u32,
        mtime = 0u32,
        devmajor = 0u32,
        devminor = 0u32,
        rdevmajor = 0u32,
        rdevminor = 0u32,
        check = 0u32,
    )
    .map_err(|error| format!("format CPIO header: {error}"))?;

    buf.extend_from_slice(header.as_bytes());
    buf.extend_from_slice(name.as_bytes());
    buf.push(0);
    pad_to_4(buf);
    buf.extend_from_slice(data);
    pad_to_4(buf);
    Ok(())
}

/// Build a deterministic uncompressed `newc` CPIO initramfs image containing the
/// base directories and `/init` populated with `guest_elf`.
pub fn build_deterministic_initrd_cpio(guest_elf: &[u8]) -> Result<Vec<u8>, String> {
    let (archive, _entries) = build_deterministic_initrd_cpio_with_files(guest_elf, &[], false)?;
    Ok(archive)
}

/// Build a deterministic uncompressed `newc` CPIO initramfs image containing the
/// base directories, sorted ancestor directories for `extra_files`, `/init`,
/// and every extra file sorted by relative path.
pub fn build_deterministic_initrd_cpio_with_files(
    guest_elf: &[u8],
    extra_files: &[(&str, &[u8])],
    allow_dynamic: bool,
) -> Result<(Vec<u8>, Vec<String>), String> {
    let _ = validate_x86_64_elf(guest_elf, allow_dynamic)?;

    let mut dirs: BTreeSet<String> = INITRD_DIRECTORIES.iter().map(|d| (*d).to_string()).collect();
    let mut normalized_files: Vec<(String, &[u8])> = Vec::with_capacity(extra_files.len());
    let mut seen_files: BTreeSet<String> = BTreeSet::new();

    for (raw_rel, data) in extra_files {
        let rel = normalize_relative_cpio_path(raw_rel)?;
        if rel == "init" {
            return Err("bundled shared library path collides with /init".to_string());
        }
        if !seen_files.insert(rel.clone()) {
            return Err(format!("duplicate initrd file entry: {rel}"));
        }
        let mut prefix = String::new();
        let parts: Vec<&str> = rel.split('/').collect();
        if parts.len() > 1 {
            for part in &parts[..parts.len() - 1] {
                if !prefix.is_empty() {
                    prefix.push('/');
                }
                prefix.push_str(part);
                dirs.insert(prefix.clone());
            }
        }
        normalized_files.push((rel, *data));
    }
    normalized_files.sort_by(|a, b| a.0.cmp(&b.0));
    for (rel, _) in &normalized_files {
        if dirs.contains(rel) {
            return Err(format!(
                "bundled shared library path collides with directory entry: {rel}"
            ));
        }
    }

    let extra_bytes: usize = normalized_files.iter().map(|(_, d)| d.len()).sum();
    let mut archive = Vec::with_capacity(
        guest_elf
            .len()
            .saturating_add(extra_bytes)
            .saturating_add(4096),
    );
    let mut entries = Vec::with_capacity(dirs.len() + 1 + normalized_files.len());
    let mut next_ino: u32 = 1;

    for dir in &dirs {
        push_newc_entry(&mut archive, next_ino, MODE_DIR_0755, 2, dir, &[])?;
        entries.push(dir.clone());
        next_ino = next_ino
            .checked_add(1)
            .ok_or_else(|| "CPIO inode counter overflow".to_string())?;
    }

    push_newc_entry(&mut archive, next_ino, MODE_REG_0755, 1, "init", guest_elf)?;
    entries.push("init".to_string());
    next_ino = next_ino
        .checked_add(1)
        .ok_or_else(|| "CPIO inode counter overflow".to_string())?;

    for (rel, data) in &normalized_files {
        push_newc_entry(&mut archive, next_ino, MODE_REG_0755, 1, rel, data)?;
        entries.push(rel.clone());
        next_ino = next_ino
            .checked_add(1)
            .ok_or_else(|| "CPIO inode counter overflow".to_string())?;
    }

    push_newc_entry(&mut archive, 0, 0, 1, CPIO_TRAILER, &[])?;

    Ok((archive, entries))
}

fn normalize_relative_cpio_path(raw: &str) -> Result<String, String> {
    if raw.contains('\\') || raw.bytes().any(|byte| byte < 0x20 || byte == 0x7f) {
        return Err(format!("unsafe initrd entry path: {raw}"));
    }
    let trimmed = raw.trim_start_matches('/');
    if trimmed.is_empty() {
        return Err("initrd file entry path must not be empty".to_string());
    }
    let mut parts = Vec::new();
    for component in Path::new(trimmed).components() {
        match component {
            Component::Normal(seg) => {
                let s = seg
                    .to_str()
                    .ok_or_else(|| format!("non-UTF-8 initrd path: {raw}"))?;
                parts.push(s);
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(format!("unsafe initrd entry path: {raw}"));
            }
        }
    }
    if parts.is_empty() {
        return Err(format!("invalid initrd entry path: {raw}"));
    }
    Ok(parts.join("/"))
}

/// Parse `ldd` output into sorted absolute shared-library paths.
pub fn parse_ldd_library_paths(stdout: &str) -> Vec<PathBuf> {
    let mut paths = BTreeSet::new();
    for line in stdout.lines() {
        for token in line.split_whitespace() {
            if token.starts_with('/') && !token.contains('\0') {
                paths.insert(PathBuf::from(token));
            }
        }
    }
    paths.into_iter().collect()
}

fn resolve_shared_libraries(guest_bin: &Path) -> Result<Vec<(String, Vec<u8>)>, String> {
    let output = Command::new("ldd")
        .arg(guest_bin)
        .output()
        .map_err(|error| format!("failed to run ldd on {}: {error}", guest_bin.display()))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "ldd failed on {}: {}",
            guest_bin.display(),
            stderr.trim()
        ));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let paths = parse_ldd_library_paths(&stdout);
    if paths.len() > MAX_BUNDLED_SHARED_LIBS {
        return Err(format!(
            "guest binary requires {} shared libraries (exceeds cap {})",
            paths.len(),
            MAX_BUNDLED_SHARED_LIBS
        ));
    }

    let mut total_bytes: usize = 0;
    let mut bundled = Vec::with_capacity(paths.len());
    for lib_path in paths {
        if !lib_path.exists() {
            return Err(format!(
                "resolved shared library does not exist: {}",
                lib_path.display()
            ));
        }
        let rel = normalize_relative_cpio_path(&lib_path.to_string_lossy())?;
        let data = fs::read(&lib_path).map_err(|error| {
            format!(
                "cannot read shared library {}: {error}",
                lib_path.display()
            )
        })?;
        total_bytes = total_bytes
            .checked_add(data.len())
            .ok_or_else(|| "bundled shared libraries total size overflow".to_string())?;
        if total_bytes > MAX_BUNDLED_SHARED_LIBS_BYTES {
            return Err(format!(
                "bundled shared libraries exceed maximum allowed {} bytes",
                MAX_BUNDLED_SHARED_LIBS_BYTES
            ));
        }
        bundled.push((rel, data));
    }
    Ok(bundled)
}

fn read_regular_guest_binary(path: &Path) -> Result<Vec<u8>, String> {
    let link_meta = fs::symlink_metadata(path)
        .map_err(|error| format!("cannot inspect guest binary {}: {error}", path.display()))?;
    if link_meta.file_type().is_symlink() {
        return Err(format!("refusing symlink guest binary: {}", path.display()));
    }
    if !link_meta.file_type().is_file() {
        return Err(format!(
            "guest binary is not a regular file: {}",
            path.display()
        ));
    }

    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(|error| format!("cannot open guest binary {}: {error}", path.display()))?;
    let meta = file
        .metadata()
        .map_err(|error| format!("cannot stat guest binary {}: {error}", path.display()))?;
    if !meta.file_type().is_file() {
        return Err(format!(
            "guest binary is not a regular file: {}",
            path.display()
        ));
    }
    let max_bytes = MAX_GUEST_BIN_BYTES as u64;
    if meta.len() == 0 {
        return Err(format!("guest binary is empty: {}", path.display()));
    }
    if meta.len() > max_bytes {
        return Err(format!(
            "guest binary {} ({} bytes) exceeds maximum allowed {} bytes",
            path.display(),
            meta.len(),
            MAX_GUEST_BIN_BYTES
        ));
    }

    let capacity = usize::try_from(meta.len())
        .unwrap_or(MAX_GUEST_BIN_BYTES)
        .min(MAX_GUEST_BIN_BYTES);
    let mut bytes = Vec::with_capacity(capacity);
    Read::by_ref(&mut file)
        .take(max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|error| format!("cannot read guest binary {}: {error}", path.display()))?;
    if bytes.len() > MAX_GUEST_BIN_BYTES {
        return Err(format!(
            "guest binary {} exceeds maximum allowed {} bytes",
            path.display(),
            MAX_GUEST_BIN_BYTES
        ));
    }
    if bytes.len() as u64 != meta.len() {
        return Err(format!(
            "guest binary {} changed size while reading",
            path.display()
        ));
    }
    Ok(bytes)
}

fn ensure_output_not_symlink_or_dir(output: &Path) -> Result<(), String> {
    if output.as_os_str().is_empty() {
        return Err("output path must not be empty".to_string());
    }
    match fs::symlink_metadata(output) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(format!(
                    "refusing to write initrd through existing symlink: {}",
                    output.display()
                ));
            }
            if meta.file_type().is_dir() {
                return Err(format!(
                    "output path is a directory, not a file: {}",
                    output.display()
                ));
            }
            Ok(())
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!(
            "cannot inspect output path {}: {error}",
            output.display()
        )),
    }
}

fn write_initrd_atomic(output: &Path, bytes: &[u8]) -> Result<(), String> {
    ensure_output_not_symlink_or_dir(output)?;

    let parent = output
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|error| {
        format!(
            "cannot create output directory {}: {error}",
            parent.display()
        )
    })?;

    let mut temporary = tempfile::NamedTempFile::new_in(parent).map_err(|error| {
        format!(
            "cannot create temporary initrd in {}: {error}",
            parent.display()
        )
    })?;
    temporary
        .write_all(bytes)
        .and_then(|()| temporary.as_file().sync_all())
        .map_err(|error| format!("cannot write temporary initrd: {error}"))?;

    ensure_output_not_symlink_or_dir(output)?;

    temporary.persist(output).map_err(|error| {
        format!(
            "cannot persist initrd to {}: {}",
            output.display(),
            error.error
        )
    })?;
    File::open(parent)
        .and_then(|directory| directory.sync_all())
        .map_err(|error| format!("cannot sync output directory {}: {error}", parent.display()))?;
    Ok(())
}

/// Validate `guest_bin`, pack it into a deterministic `newc` CPIO initramfs
/// archive at `output`, and return a structured [`InitrdPackReceipt`].
pub fn pack_initrd(guest_bin: &Path, output: &Path) -> Result<InitrdPackReceipt, String> {
    pack_initrd_with_options(guest_bin, output, false)
}

/// Validate `guest_bin`, optionally bundling `ldd`-resolved runtime shared
/// libraries when `bundle_shared_libs` is true, pack it into a deterministic
/// `newc` CPIO initramfs archive at `output`, and return a structured
/// [`InitrdPackReceipt`].
pub fn pack_initrd_with_options(
    guest_bin: &Path,
    output: &Path,
    bundle_shared_libs: bool,
) -> Result<InitrdPackReceipt, String> {
    ensure_output_not_symlink_or_dir(output)?;
    let guest_bytes = read_regular_guest_binary(guest_bin)?;
    let has_pt_interp = validate_x86_64_elf(&guest_bytes, bundle_shared_libs)?;
    let bundled_libs = if bundle_shared_libs && has_pt_interp {
        resolve_shared_libraries(guest_bin)?
    } else {
        Vec::new()
    };
    let extra_refs: Vec<(&str, &[u8])> = bundled_libs
        .iter()
        .map(|(rel, bytes)| (rel.as_str(), bytes.as_slice()))
        .collect();
    let (initrd_bytes, entries) =
        build_deterministic_initrd_cpio_with_files(&guest_bytes, &extra_refs, bundle_shared_libs)?;
    write_initrd_atomic(output, &initrd_bytes)?;

    let guest_bin_bytes =
        PositiveUsize::try_new(guest_bytes.len()).map_err(|error| error.to_string())?;
    let initrd_len =
        PositiveUsize::try_new(initrd_bytes.len()).map_err(|error| error.to_string())?;
    let output_path =
        InitrdOutputPath::try_new(output.display().to_string()).map_err(|error| error.to_string())?;
    let validated_entries =
        InitrdEntryList::try_from_strings(entries).map_err(|error| error.to_string())?;
    let guest_bin_blake3 = Blake3Digest::from_hash(blake3::hash(&guest_bytes));
    let initrd_blake3 = Blake3Digest::from_hash(blake3::hash(&initrd_bytes));

    Ok(InitrdPackReceipt {
        schema: InitrdPackSchemaV1::INSTANCE,
        output: output_path,
        guest_bin_bytes,
        initrd_bytes: initrd_len,
        guest_bin_blake3,
        initrd_blake3,
        entries: validated_entries,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a minimal syntactically valid ELF64 little-endian x86_64 image
    /// with the requested program header `p_type` entries.
    fn synthetic_elf64(phdr_types: &[u32]) -> Vec<u8> {
        let phoff: u64 = ELF64_HEADER_SIZE as u64;
        let phentsize: u16 = ELF64_PHDR_MIN_SIZE as u16;
        let phnum: u16 = u16::try_from(phdr_types.len()).expect("phnum fits u16");
        let total_len = ELF64_HEADER_SIZE + phdr_types.len() * ELF64_PHDR_MIN_SIZE + 16;
        let mut bytes = vec![0u8; total_len];

        bytes[0..4].copy_from_slice(&ELF_MAGIC);
        bytes[4] = ELFCLASS64;
        bytes[5] = ELFDATA2LSB;
        bytes[6] = 1; // EV_CURRENT
        bytes[16..18].copy_from_slice(&2u16.to_le_bytes()); // ET_EXEC
        bytes[18..20].copy_from_slice(&EM_X86_64.to_le_bytes());
        bytes[20..24].copy_from_slice(&1u32.to_le_bytes()); // EV_CURRENT
        bytes[32..40].copy_from_slice(&phoff.to_le_bytes());
        bytes[52..54].copy_from_slice(&(ELF64_HEADER_SIZE as u16).to_le_bytes());
        bytes[54..56].copy_from_slice(&phentsize.to_le_bytes());
        bytes[56..58].copy_from_slice(&phnum.to_le_bytes());

        for (index, &p_type) in phdr_types.iter().enumerate() {
            let offset = ELF64_HEADER_SIZE + index * ELF64_PHDR_MIN_SIZE;
            bytes[offset..offset + 4].copy_from_slice(&p_type.to_le_bytes());
        }
        bytes
    }

    #[derive(Debug, PartialEq, Eq)]
    struct ParsedCpioEntry {
        ino: u32,
        mode: u32,
        nlink: u32,
        mtime: u32,
        uid: u32,
        gid: u32,
        name: String,
        data: Vec<u8>,
    }

    fn parse_newc_cpio(bytes: &[u8]) -> Vec<ParsedCpioEntry> {
        let mut offset = 0usize;
        let mut entries = Vec::new();
        while offset < bytes.len() {
            assert!(offset + 110 <= bytes.len(), "truncated CPIO header");
            let header = std::str::from_utf8(&bytes[offset..offset + 110]).expect("ascii header");
            assert_eq!(&header[0..6], CPIO_NEWC_MAGIC);
            let field = |idx: usize| -> u32 {
                let start = 6 + idx * 8;
                u32::from_str_radix(&header[start..start + 8], 16).expect("hex field")
            };
            let ino = field(0);
            let mode = field(1);
            let uid = field(2);
            let gid = field(3);
            let nlink = field(4);
            let mtime = field(5);
            let filesize = field(6) as usize;
            let namesize = field(11) as usize;
            let check = field(12);
            assert_eq!(check, 0);

            let name_start = offset + 110;
            let name_end = name_start + namesize;
            assert!(name_end <= bytes.len(), "truncated CPIO name");
            assert_eq!(bytes[name_end - 1], 0, "CPIO name must be NUL-terminated");
            let name = std::str::from_utf8(&bytes[name_start..name_end - 1])
                .expect("utf8 name")
                .to_string();

            let data_start = (name_end + 3) & !3;
            let data_end = data_start + filesize;
            assert!(data_end <= bytes.len(), "truncated CPIO payload");
            let data = bytes[data_start..data_end].to_vec();

            offset = (data_end + 3) & !3;
            let is_trailer = name == CPIO_TRAILER;
            entries.push(ParsedCpioEntry {
                ino,
                mode,
                nlink,
                mtime,
                uid,
                gid,
                name,
                data,
            });
            if is_trailer {
                break;
            }
        }
        assert_eq!(offset, bytes.len(), "trailing bytes after TRAILER!!!");
        entries
    }

    #[test]
    fn static_elf_packs_deterministically_with_valid_newc_cpio_structure() {
        let elf = synthetic_elf64(&[1 /* PT_LOAD */]);

        let first = build_deterministic_initrd_cpio(&elf).expect("first build");
        let second = build_deterministic_initrd_cpio(&elf).expect("second build");
        assert_eq!(first, second, "initrd output must be byte-identical");

        let parsed = parse_newc_cpio(&first);
        assert_eq!(parsed.len(), INITRD_DIRECTORIES.len() + 2);

        for (index, dir) in INITRD_DIRECTORIES.iter().enumerate() {
            let entry = &parsed[index];
            assert_eq!(entry.name, *dir);
            assert_eq!(entry.ino, (index + 1) as u32);
            assert_eq!(entry.mode, MODE_DIR_0755);
            assert_eq!(entry.nlink, 2);
            assert_eq!(entry.uid, 0);
            assert_eq!(entry.gid, 0);
            assert_eq!(entry.mtime, 0);
            assert!(entry.data.is_empty());
        }

        let init = &parsed[INITRD_DIRECTORIES.len()];
        assert_eq!(init.name, "init");
        assert_eq!(init.ino, (INITRD_DIRECTORIES.len() + 1) as u32);
        assert_eq!(init.mode, MODE_REG_0755);
        assert_eq!(init.nlink, 1);
        assert_eq!(init.uid, 0);
        assert_eq!(init.gid, 0);
        assert_eq!(init.mtime, 0);
        assert_eq!(init.data, elf);

        let trailer = parsed.last().expect("trailer");
        assert_eq!(trailer.name, CPIO_TRAILER);
        assert_eq!(trailer.ino, 0);
        assert_eq!(trailer.mode, 0);
        assert!(trailer.data.is_empty());
    }

    #[test]
    fn pack_initrd_is_byte_identical_across_two_runs_and_emits_valid_receipt() {
        let dir = tempfile::tempdir().expect("tempdir");
        let guest_bin = dir.path().join("guest-static");
        let elf = synthetic_elf64(&[1 /* PT_LOAD */]);
        fs::write(&guest_bin, &elf).expect("write guest elf");

        let out_a = dir.path().join("a/initrd.cpio");
        let out_b = dir.path().join("b/initrd.cpio");

        let receipt_a = pack_initrd(&guest_bin, &out_a).expect("pack a");
        let receipt_b = pack_initrd(&guest_bin, &out_b).expect("pack b");

        let bytes_a = fs::read(&out_a).expect("read a");
        let bytes_b = fs::read(&out_b).expect("read b");
        assert_eq!(bytes_a, bytes_b, "packed initrd files must be identical");

        assert_eq!(receipt_a.schema, InitrdPackSchemaV1::INSTANCE);
        assert_eq!(receipt_a.schema.as_str(), INITRD_PACK_SCHEMA);
        assert_eq!(receipt_a.guest_bin_bytes.get(), elf.len());
        assert_eq!(receipt_a.initrd_bytes.get(), bytes_a.len());
        assert_eq!(receipt_a.guest_bin_blake3, receipt_b.guest_bin_blake3);
        assert_eq!(receipt_a.initrd_blake3, receipt_b.initrd_blake3);
        assert!(receipt_a.guest_bin_blake3.as_str().starts_with("b3:"));
        assert!(receipt_a.initrd_blake3.as_str().starts_with("b3:"));
        assert_eq!(
            receipt_a.entries.as_str_vec(),
            vec![
                "dev",
                "proc",
                "sys",
                "sys/kernel",
                "sys/kernel/debug",
                "tmp",
                "init"
            ]
        );

        let json = serde_json::to_string_pretty(&receipt_a).expect("serialize receipt");
        let value: serde_json::Value = serde_json::from_str(&json).expect("json value");
        assert_eq!(value["schema"], "chaoscontrol.initrd-pack.v1");
        assert_eq!(value["output"], out_a.display().to_string());
        assert_eq!(value["guest_bin_bytes"], elf.len());
        assert_eq!(value["initrd_bytes"], bytes_a.len());
        assert_eq!(value["guest_bin_blake3"], receipt_a.guest_bin_blake3.as_str());
        assert_eq!(value["initrd_blake3"], receipt_a.initrd_blake3.as_str());
        assert_eq!(
            value["entries"],
            serde_json::json!([
                "dev",
                "proc",
                "sys",
                "sys/kernel",
                "sys/kernel/debug",
                "tmp",
                "init"
            ])
        );
        let round_trip: InitrdPackReceipt = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(round_trip, receipt_a);
    }

    #[test]
    fn initrd_pack_receipt_deserialize_enforces_schema_digests_counts_paths_and_denies_unknown_fields()
    {
        let digest_a = format!("b3:{}", "a".repeat(64));
        let digest_b = format!("b3:{}", "b".repeat(64));
        let base = serde_json::json!({
            "schema": "chaoscontrol.initrd-pack.v1",
            "output": "/tmp/out/initrd.cpio",
            "guest_bin_bytes": 136,
            "initrd_bytes": 1024,
            "guest_bin_blake3": digest_a,
            "initrd_blake3": digest_b,
            "entries": [
                "dev",
                "nix",
                "nix/store",
                "proc",
                "sys",
                "sys/kernel",
                "sys/kernel/debug",
                "tmp",
                "init",
                "nix/store/ld-linux-x86-64.so.2",
                "nix/store/libc.so.6"
            ]
        });

        let parsed: InitrdPackReceipt =
            serde_json::from_value(base.clone()).expect("canonical receipt must deserialize");
        assert_eq!(serde_json::to_value(&parsed).expect("re-serialize"), base);

        let mut cases: Vec<(&str, serde_json::Value)> = Vec::new();
        for (field, bad_value) in [
            ("schema", serde_json::json!("")),
            ("schema", serde_json::json!("chaoscontrol.initrd-pack.v2")),
            ("schema", serde_json::json!("chaoscontrol.run-summary.v1")),
            ("output", serde_json::json!("")),
            ("output", serde_json::json!("   \t")),
            ("output", serde_json::json!("/tmp/bad\0initrd.cpio")),
            ("guest_bin_bytes", serde_json::json!(0)),
            ("initrd_bytes", serde_json::json!(0)),
            ("guest_bin_blake3", serde_json::json!("")),
            ("guest_bin_blake3", serde_json::json!("a".repeat(64))),
            ("guest_bin_blake3", serde_json::json!(format!("sha256:{}", "a".repeat(64)))),
            ("guest_bin_blake3", serde_json::json!("b3:short")),
            ("guest_bin_blake3", serde_json::json!(format!("b3:{}", "A".repeat(64)))),
            ("initrd_blake3", serde_json::json!("b3:not-hex")),
            ("entries", serde_json::json!([])),
            ("entries", serde_json::json!(["dev", "proc", "tmp"])),
            ("entries", serde_json::json!(["tmp", "dev", "init"])),
            ("entries", serde_json::json!(["dev", "dev", "init"])),
            ("entries", serde_json::json!(["dev", "init", "z/b.so", "a/a.so"])),
            ("entries", serde_json::json!(["dev", "init", "dev"])),
            ("entries", serde_json::json!(["../escape", "init"])),
            ("entries", serde_json::json!(["dev/../etc", "init"])),
            ("entries", serde_json::json!(["./dev", "init"])),
            ("entries", serde_json::json!(["/dev", "init"])),
            ("entries", serde_json::json!(["dev/", "init"])),
            ("entries", serde_json::json!(["dev//sub", "init"])),
            ("entries", serde_json::json!(["dev\\sub", "init"])),
            ("entries", serde_json::json!(["dev\0sub", "init"])),
            ("entries", serde_json::json!(["", "init"])),
        ] {
            let mut mutated = base.clone();
            mutated[field] = bad_value;
            cases.push((field, mutated));
        }

        for (field, mutated) in cases {
            assert!(
                serde_json::from_value::<InitrdPackReceipt>(mutated.clone()).is_err(),
                "mutated field {field} must fail Deserialize: {mutated}"
            );
        }

        let mut with_unknown = base.clone();
        with_unknown["forged_extra"] = serde_json::json!(true);
        assert!(
            serde_json::from_value::<InitrdPackReceipt>(with_unknown).is_err(),
            "unknown field must be rejected"
        );
    }

    #[test]
    fn rejects_dynamic_elf_with_pt_interp() {
        let dynamic_elf = synthetic_elf64(&[1 /* PT_LOAD */, PT_INTERP]);
        let err = validate_static_x86_64_elf(&dynamic_elf).expect_err("must reject PT_INTERP");
        assert!(
            err.contains("PT_INTERP") && err.contains("x86_64-unknown-linux-musl"),
            "unexpected error message: {err}"
        );
    }

    #[test]
    fn rejects_non_elf_and_wrong_architecture_or_truncated_binaries() {
        assert!(validate_static_x86_64_elf(b"").is_err());
        assert!(validate_static_x86_64_elf(b"#!/bin/sh\necho hi\n").is_err());

        let mut elf32 = synthetic_elf64(&[1]);
        elf32[4] = 1; // ELFCLASS32
        assert!(validate_static_x86_64_elf(&elf32).is_err());

        let mut big_endian = synthetic_elf64(&[1]);
        big_endian[5] = 2; // ELFDATA2MSB
        assert!(validate_static_x86_64_elf(&big_endian).is_err());

        let mut aarch64 = synthetic_elf64(&[1]);
        aarch64[18..20].copy_from_slice(&183u16.to_le_bytes()); // EM_AARCH64
        assert!(validate_static_x86_64_elf(&aarch64).is_err());

        let no_phdrs = synthetic_elf64(&[]);
        assert!(validate_static_x86_64_elf(&no_phdrs).is_err());

        let mut truncated = synthetic_elf64(&[1]);
        truncated.truncate(ELF64_HEADER_SIZE + 8);
        assert!(validate_static_x86_64_elf(&truncated).is_err());
    }

    #[test]
    fn rejects_symlink_guest_binary_and_symlink_output_target() {
        let dir = tempfile::tempdir().expect("tempdir");
        let real_bin = dir.path().join("real-guest");
        fs::write(&real_bin, synthetic_elf64(&[1])).expect("write real guest");

        let guest_link = dir.path().join("guest-link");
        std::os::unix::fs::symlink(&real_bin, &guest_link).expect("create guest symlink");
        let out_file = dir.path().join("initrd.cpio");
        let err = pack_initrd(&guest_link, &out_file).expect_err("must reject symlink guest");
        assert!(err.contains("symlink"), "unexpected error: {err}");
        assert!(!out_file.exists());

        // Directory as guest binary is also rejected.
        let subdir = dir.path().join("not-a-file");
        fs::create_dir(&subdir).expect("create subdir");
        assert!(pack_initrd(&subdir, &out_file).is_err());

        // Existing symlink at output path must be refused without touching its target.
        let sentinel = dir.path().join("sentinel.bin");
        fs::write(&sentinel, b"do-not-overwrite").expect("write sentinel");
        let out_link = dir.path().join("out-link.cpio");
        std::os::unix::fs::symlink(&sentinel, &out_link).expect("create output symlink");
        let err = pack_initrd(&real_bin, &out_link).expect_err("must reject symlink output");
        assert!(err.contains("symlink"), "unexpected error: {err}");
        assert_eq!(
            fs::read(&sentinel).expect("read sentinel"),
            b"do-not-overwrite"
        );
    }

    #[test]
    fn bundle_shared_libs_packs_dynamic_elf_deterministically_with_ancestor_dirs() {
        let dynamic_elf = synthetic_elf64(&[1, PT_INTERP]);
        assert!(build_deterministic_initrd_cpio(&dynamic_elf).is_err());

        let lib_a = b"fake-ld-linux-x86-64.so.2";
        let lib_b = b"fake-libc.so.6";
        let (first, entries_a) = build_deterministic_initrd_cpio_with_files(
            &dynamic_elf,
            &[
                ("/nix/store/abc-glibc/lib/libc.so.6", lib_b.as_slice()),
                (
                    "/nix/store/abc-glibc/lib/ld-linux-x86-64.so.2",
                    lib_a.as_slice(),
                ),
            ],
            true,
        )
        .expect("dynamic initrd builds");
        let (second, entries_b) = build_deterministic_initrd_cpio_with_files(
            &dynamic_elf,
            &[
                (
                    "/nix/store/abc-glibc/lib/ld-linux-x86-64.so.2",
                    lib_a.as_slice(),
                ),
                ("/nix/store/abc-glibc/lib/libc.so.6", lib_b.as_slice()),
            ],
            true,
        )
        .expect("second dynamic initrd builds");

        assert_eq!(first, second, "input ordering must not affect output bytes");
        assert_eq!(entries_a, entries_b);
        assert!(entries_a.contains(&"nix".to_string()));
        assert!(entries_a.contains(&"nix/store".to_string()));
        assert!(entries_a.contains(&"nix/store/abc-glibc".to_string()));
        assert!(entries_a.contains(&"nix/store/abc-glibc/lib".to_string()));
        assert!(entries_a.contains(&"nix/store/abc-glibc/lib/libc.so.6".to_string()));
        assert!(entries_a.contains(&"init".to_string()));

        let parsed = parse_newc_cpio(&first);
        let libc_entry = parsed
            .iter()
            .find(|e| e.name == "nix/store/abc-glibc/lib/libc.so.6")
            .expect("libc entry present");
        assert_eq!(libc_entry.data, lib_b);
        assert_eq!(libc_entry.mtime, 0);

        let ldd_sample = "\tlinux-vdso.so.1 (0x00007fff)\n\tlibc.so.6 => /nix/store/abc-glibc/lib/libc.so.6 (0x00007f00)\n\t/nix/store/abc-glibc/lib64/ld-linux-x86-64.so.2 (0x00007f01)\n";
        let resolved = parse_ldd_library_paths(ldd_sample);
        assert_eq!(
            resolved,
            vec![
                PathBuf::from("/nix/store/abc-glibc/lib/libc.so.6"),
                PathBuf::from("/nix/store/abc-glibc/lib64/ld-linux-x86-64.so.2"),
            ]
        );
    }
}
