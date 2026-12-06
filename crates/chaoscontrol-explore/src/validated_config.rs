//! Validated configuration newtypes for `chaoscontrol-explore`.
//!
//! Every type in this module enforces its domain invariants at construction and
//! deserialization time and keeps its inner representation private so invalid
//! configuration states cannot be constructed, deserialized, or passed between
//! CLI subcommands and library entry points.

use crate::explorer::ExplorationMode;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;
use std::num::{NonZeroU64, NonZeroUsize};
use std::path::{Component, Path, PathBuf};
use std::str::FromStr;

/// Number of bytes per MiB (`1024 * 1024`).
pub const BYTES_PER_MIB: usize = 1024 * 1024;

/// Maximum guest memory per VM in MiB whose byte representation fits in `usize`.
pub const MAX_MEMORY_MB: usize = usize::MAX / BYTES_PER_MIB;

/// Maximum byte length for a [`WorkloadName`].
pub const MAX_WORKLOAD_LEN: usize = 128;

/// Validation error returned when constructing or parsing a validated config type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigValidationError {
    /// A strictly positive integer parameter was given `0`.
    ZeroValue(&'static str),
    /// An integer string failed to parse.
    InvalidInteger {
        /// Raw input text.
        raw: String,
        /// Underlying parser diagnostic.
        detail: String,
    },
    /// A guest memory size in MiB overflows byte representation.
    MemoryMbByteOverflow(usize),
    /// A workload name was empty.
    EmptyWorkload,
    /// A workload name exceeded [`MAX_WORKLOAD_LEN`] bytes.
    WorkloadTooLong {
        /// Observed byte length.
        len: usize,
        /// Allowed maximum byte length.
        max: usize,
    },
    /// A workload name was `.` or `..`.
    WorkloadDotSegment(String),
    /// A workload name contained disallowed characters.
    WorkloadInvalidCharacters(String),
    /// An exploration / gate mode string was not one of the closed variants.
    InvalidGateMode(String),
    /// An output directory path was empty.
    EmptyOutputPath(&'static str),
    /// An output directory path contained a parent traversal (`..`) component.
    ParentTraversal {
        /// Role label for the rejected path.
        label: &'static str,
        /// Original path text.
        path: String,
    },
    /// The two output directories alias the same destination.
    AliasedOutputDirs,
}

impl fmt::Display for ConfigValidationError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ZeroValue(name) => write!(formatter, "{name} must be at least 1"),
            Self::InvalidInteger { raw, detail } => {
                write!(formatter, "invalid integer '{raw}': {detail}")
            }
            Self::MemoryMbByteOverflow(mb) => {
                write!(formatter, "memory_mb ({mb}) overflows byte size")
            }
            Self::EmptyWorkload => write!(formatter, "workload must be non-empty"),
            Self::WorkloadTooLong { max, .. } => {
                write!(formatter, "workload exceeds maximum length of {max} bytes")
            }
            Self::WorkloadDotSegment(raw) => {
                write!(formatter, "workload {raw:?} must not be '.' or '..'")
            }
            Self::WorkloadInvalidCharacters(raw) => write!(
                formatter,
                "workload {raw:?} contains invalid characters (allowed: ASCII alphanumeric, '.', '_', '-')"
            ),
            Self::InvalidGateMode(raw) => write!(
                formatter,
                "mode {raw:?} must be one of: {}",
                GateMode::VALID_NAMES.join(", ")
            ),
            Self::EmptyOutputPath(label) => write!(formatter, "{label} must be non-empty"),
            Self::ParentTraversal { label, path } => {
                write!(formatter, "{label} ({path}) must not contain '..'")
            }
            Self::AliasedOutputDirs => {
                write!(
                    formatter,
                    "first_output and second_output must be distinct directories"
                )
            }
        }
    }
}

impl std::error::Error for ConfigValidationError {}

/// Strictly positive `usize` (`>= 1`), backed by [`NonZeroUsize`].
///
/// Direct tuple construction is forbidden because the inner field is private:
///
/// ```compile_fail
/// use std::num::NonZeroUsize;
/// use chaoscontrol_explore::validated_config::PositiveUsize;
///
/// let _ = PositiveUsize(NonZeroUsize::MIN);
/// ```
///
/// ```compile_fail
/// use chaoscontrol_explore::validated_config::PositiveUsize;
///
/// let value = PositiveUsize::try_new(4).unwrap();
/// let _ = value.0;
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PositiveUsize(NonZeroUsize);

impl PositiveUsize {
    /// Smallest representable positive `usize` (`1`).
    pub const ONE: Self = Self(NonZeroUsize::MIN);

    /// Construct from an existing [`NonZeroUsize`].
    #[must_use]
    pub const fn from_non_zero(value: NonZeroUsize) -> Self {
        Self(value)
    }

    /// Construct from a `usize`, returning `None` if `0`.
    #[must_use]
    pub const fn new(value: usize) -> Option<Self> {
        match NonZeroUsize::new(value) {
            Some(non_zero) => Some(Self(non_zero)),
            None => None,
        }
    }

    /// Validate and construct a positive `usize`, rejecting `0`.
    pub const fn try_new(value: usize) -> Result<Self, ConfigValidationError> {
        match Self::new(value) {
            Some(valid) => Ok(valid),
            None => Err(ConfigValidationError::ZeroValue("value")),
        }
    }

    /// Parse a decimal string into a [`PositiveUsize`].
    pub fn parse(raw: &str) -> Result<Self, ConfigValidationError> {
        let value =
            raw.parse::<usize>()
                .map_err(|error| ConfigValidationError::InvalidInteger {
                    raw: raw.to_string(),
                    detail: error.to_string(),
                })?;
        Self::try_new(value)
    }

    /// Return the validated positive `usize`.
    #[must_use]
    pub const fn get(self) -> usize {
        self.0.get()
    }

    /// Return the underlying [`NonZeroUsize`].
    #[must_use]
    pub const fn as_non_zero(self) -> NonZeroUsize {
        self.0
    }
}

impl fmt::Display for PositiveUsize {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.0)
    }
}

impl FromStr for PositiveUsize {
    type Err = ConfigValidationError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        Self::parse(raw)
    }
}

impl TryFrom<usize> for PositiveUsize {
    type Error = ConfigValidationError;

    fn try_from(value: usize) -> Result<Self, Self::Error> {
        Self::try_new(value)
    }
}

impl From<NonZeroUsize> for PositiveUsize {
    fn from(value: NonZeroUsize) -> Self {
        Self::from_non_zero(value)
    }
}

impl From<PositiveUsize> for usize {
    fn from(value: PositiveUsize) -> Self {
        value.get()
    }
}

impl From<PositiveUsize> for NonZeroUsize {
    fn from(value: PositiveUsize) -> Self {
        value.as_non_zero()
    }
}

impl Serialize for PositiveUsize {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.get().serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for PositiveUsize {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = usize::deserialize(deserializer)?;
        Self::try_new(raw).map_err(serde::de::Error::custom)
    }
}

/// Strictly positive `u64` (`>= 1`), backed by [`NonZeroU64`].
///
/// Direct tuple construction is forbidden because the inner field is private:
///
/// ```compile_fail
/// use std::num::NonZeroU64;
/// use chaoscontrol_explore::validated_config::PositiveU64;
///
/// let _ = PositiveU64(NonZeroU64::MIN);
/// ```
///
/// ```compile_fail
/// use chaoscontrol_explore::validated_config::PositiveU64;
///
/// let value = PositiveU64::try_new(100).unwrap();
/// let _ = value.0;
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PositiveU64(NonZeroU64);

impl PositiveU64 {
    /// Smallest representable positive `u64` (`1`).
    pub const ONE: Self = Self(NonZeroU64::MIN);

    /// Construct from an existing [`NonZeroU64`].
    #[must_use]
    pub const fn from_non_zero(value: NonZeroU64) -> Self {
        Self(value)
    }

    /// Construct from a `u64`, returning `None` if `0`.
    #[must_use]
    pub const fn new(value: u64) -> Option<Self> {
        match NonZeroU64::new(value) {
            Some(non_zero) => Some(Self(non_zero)),
            None => None,
        }
    }

    /// Validate and construct a positive `u64`, rejecting `0`.
    pub const fn try_new(value: u64) -> Result<Self, ConfigValidationError> {
        match Self::new(value) {
            Some(valid) => Ok(valid),
            None => Err(ConfigValidationError::ZeroValue("value")),
        }
    }

    /// Parse a decimal string into a [`PositiveU64`].
    pub fn parse(raw: &str) -> Result<Self, ConfigValidationError> {
        let value = raw
            .parse::<u64>()
            .map_err(|error| ConfigValidationError::InvalidInteger {
                raw: raw.to_string(),
                detail: error.to_string(),
            })?;
        Self::try_new(value)
    }

    /// Return the validated positive `u64`.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0.get()
    }

    /// Return the underlying [`NonZeroU64`].
    #[must_use]
    pub const fn as_non_zero(self) -> NonZeroU64 {
        self.0
    }
}

impl fmt::Display for PositiveU64 {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.0)
    }
}

impl FromStr for PositiveU64 {
    type Err = ConfigValidationError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        Self::parse(raw)
    }
}

impl TryFrom<u64> for PositiveU64 {
    type Error = ConfigValidationError;

    fn try_from(value: u64) -> Result<Self, Self::Error> {
        Self::try_new(value)
    }
}

impl From<NonZeroU64> for PositiveU64 {
    fn from(value: NonZeroU64) -> Self {
        Self::from_non_zero(value)
    }
}

impl From<PositiveU64> for u64 {
    fn from(value: PositiveU64) -> Self {
        value.get()
    }
}

impl From<PositiveU64> for NonZeroU64 {
    fn from(value: PositiveU64) -> Self {
        value.as_non_zero()
    }
}

impl Serialize for PositiveU64 {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.get().serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for PositiveU64 {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = u64::deserialize(deserializer)?;
        Self::try_new(raw).map_err(serde::de::Error::custom)
    }
}

/// Validated guest memory size per VM in MiB (`1..=MAX_MEMORY_MB`).
///
/// Guarantees both `>= 1 MiB` and overflow-free conversion to bytes via
/// [`MemoryMb::bytes`]. Direct tuple construction is forbidden:
///
/// ```compile_fail
/// use std::num::NonZeroUsize;
/// use chaoscontrol_explore::validated_config::MemoryMb;
///
/// let _ = MemoryMb(NonZeroUsize::MAX);
/// ```
///
/// Aggregate memory estimation requires a validated [`PositiveUsize`] VM count,
/// preventing zero-VM callers at compile time:
///
/// ```compile_fail
/// use chaoscontrol_explore::validated_config::MemoryMb;
///
/// let mem = MemoryMb::DEFAULT;
/// let _ = mem.aggregate_mb(0usize);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct MemoryMb(NonZeroUsize);

impl MemoryMb {
    /// Default per-VM guest memory size (`256` MiB).
    pub const DEFAULT_MB: usize = 256;

    /// Default validated [`MemoryMb`] (`256` MiB).
    pub const DEFAULT: Self = match Self::new(Self::DEFAULT_MB) {
        Some(value) => value,
        None => unreachable!(),
    };

    /// Construct from a MiB count, returning `None` if `0` or byte-overflowing.
    #[must_use]
    pub const fn new(mb: usize) -> Option<Self> {
        let Some(non_zero) = NonZeroUsize::new(mb) else {
            return None;
        };
        if mb.checked_mul(BYTES_PER_MIB).is_none() {
            return None;
        }
        Some(Self(non_zero))
    }

    /// Validate and construct a per-VM guest memory size in MiB.
    ///
    /// Rejects `0` and any value whose byte count (`mb * 1024 * 1024`) overflows
    /// `usize`.
    pub const fn try_new(mb: usize) -> Result<Self, ConfigValidationError> {
        let Some(non_zero) = NonZeroUsize::new(mb) else {
            return Err(ConfigValidationError::ZeroValue("memory_mb"));
        };
        if mb.checked_mul(BYTES_PER_MIB).is_none() {
            return Err(ConfigValidationError::MemoryMbByteOverflow(mb));
        }
        Ok(Self(non_zero))
    }

    /// Parse a decimal MiB string into a validated [`MemoryMb`].
    pub fn parse(raw: &str) -> Result<Self, ConfigValidationError> {
        let value =
            raw.parse::<usize>()
                .map_err(|error| ConfigValidationError::InvalidInteger {
                    raw: raw.to_string(),
                    detail: error.to_string(),
                })?;
        Self::try_new(value)
    }

    /// Return the validated memory size in MiB.
    #[must_use]
    pub const fn get(self) -> usize {
        self.0.get()
    }

    /// Return the underlying [`NonZeroUsize`] MiB count.
    #[must_use]
    pub const fn as_non_zero(self) -> NonZeroUsize {
        self.0
    }

    /// Convert to bytes without possibility of overflow.
    ///
    /// Type invariant: `self.0.get() <= usize::MAX / BYTES_PER_MIB`, so the
    /// exact product fits in `usize`.
    #[must_use]
    pub const fn bytes(self) -> usize {
        self.0.get().saturating_mul(BYTES_PER_MIB)
    }

    /// Checked total memory in MiB across `vms` VMs (`vms * self`).
    #[must_use]
    pub const fn aggregate_mb(self, vms: PositiveUsize) -> Option<usize> {
        vms.get().checked_mul(self.0.get())
    }

    /// Checked total memory in MiB across a multi-seed campaign (`seeds * vms * self`).
    #[must_use]
    pub const fn campaign_aggregate_mb(self, seeds: usize, vms: PositiveUsize) -> Option<usize> {
        match seeds.checked_mul(vms.get()) {
            Some(total_vms) => total_vms.checked_mul(self.0.get()),
            None => None,
        }
    }
}

impl Default for MemoryMb {
    fn default() -> Self {
        Self::DEFAULT
    }
}

impl fmt::Display for MemoryMb {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.0)
    }
}

impl FromStr for MemoryMb {
    type Err = ConfigValidationError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        Self::parse(raw)
    }
}

impl TryFrom<usize> for MemoryMb {
    type Error = ConfigValidationError;

    fn try_from(value: usize) -> Result<Self, Self::Error> {
        Self::try_new(value)
    }
}

impl From<MemoryMb> for usize {
    fn from(value: MemoryMb) -> Self {
        value.get()
    }
}

impl Serialize for MemoryMb {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.get().serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for MemoryMb {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = usize::deserialize(deserializer)?;
        Self::try_new(raw).map_err(serde::de::Error::custom)
    }
}

/// Validated workload identifier safe for directory naming under an output root.
///
/// Enforces:
/// - `1..=128` bytes
/// - not `.` or `..`
/// - only ASCII alphanumeric characters and `'.'`, `'_'`, `'-'`
///
/// Direct tuple construction is forbidden because the inner `String` is private:
///
/// ```compile_fail
/// use chaoscontrol_explore::validated_config::WorkloadName;
///
/// let _ = WorkloadName("../escape".to_string());
/// ```
///
/// ```compile_fail
/// use chaoscontrol_explore::validated_config::WorkloadName;
///
/// let name = WorkloadName::parse("none").unwrap();
/// let _ = &name.0;
/// ```
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct WorkloadName(String);

impl WorkloadName {
    /// Maximum byte length for a valid workload identifier.
    pub const MAX_LEN: usize = MAX_WORKLOAD_LEN;

    /// Validate and construct a [`WorkloadName`] from a string slice.
    pub fn parse(raw: &str) -> Result<Self, ConfigValidationError> {
        Self::validate_str(raw)?;
        Ok(Self(raw.to_string()))
    }

    /// Validate and construct a [`WorkloadName`] from an owned or borrowed string.
    pub fn try_new(raw: impl Into<String>) -> Result<Self, ConfigValidationError> {
        let value = raw.into();
        Self::validate_str(&value)?;
        Ok(Self(value))
    }

    fn validate_str(raw: &str) -> Result<(), ConfigValidationError> {
        if raw.is_empty() {
            return Err(ConfigValidationError::EmptyWorkload);
        }
        if raw.len() > Self::MAX_LEN {
            return Err(ConfigValidationError::WorkloadTooLong {
                len: raw.len(),
                max: Self::MAX_LEN,
            });
        }
        if raw == "." || raw == ".." {
            return Err(ConfigValidationError::WorkloadDotSegment(raw.to_string()));
        }
        if !raw
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
        {
            return Err(ConfigValidationError::WorkloadInvalidCharacters(
                raw.to_string(),
            ));
        }
        Ok(())
    }

    /// Borrow the validated workload identifier.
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

impl AsRef<str> for WorkloadName {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Display for WorkloadName {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl FromStr for WorkloadName {
    type Err = ConfigValidationError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        Self::parse(raw)
    }
}

impl TryFrom<&str> for WorkloadName {
    type Error = ConfigValidationError;

    fn try_from(raw: &str) -> Result<Self, Self::Error> {
        Self::parse(raw)
    }
}

impl TryFrom<String> for WorkloadName {
    type Error = ConfigValidationError;

    fn try_from(raw: String) -> Result<Self, Self::Error> {
        Self::try_new(raw)
    }
}

impl From<WorkloadName> for String {
    fn from(value: WorkloadName) -> Self {
        value.into_inner()
    }
}

impl Serialize for WorkloadName {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for WorkloadName {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::try_new(raw).map_err(serde::de::Error::custom)
    }
}

/// Closed exploration / repeatability gate mode.
///
/// Raw strings cannot be passed where a [`GateMode`] is required, and matches
/// over [`GateMode`] must handle all three variants:
///
/// ```compile_fail
/// use chaoscontrol_explore::validated_config::GateMode;
///
/// fn takes_mode(_mode: GateMode) {}
/// takes_mode("fault-schedule");
/// ```
///
/// ```compile_fail
/// use chaoscontrol_explore::validated_config::GateMode;
///
/// fn incomplete(mode: GateMode) -> &'static str {
///     match mode {
///         GateMode::FaultSchedule => "fs",
///         GateMode::InputTree => "it",
///     }
/// }
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, clap::ValueEnum)]
pub enum GateMode {
    /// Mutate fault schedules.
    #[default]
    #[value(name = "fault-schedule")]
    FaultSchedule,
    /// Branch at random choice decision points in the input tree.
    #[value(name = "input-tree")]
    InputTree,
    /// Alternate between fault schedule mutation and input-tree exploration.
    #[value(name = "hybrid")]
    Hybrid,
}

impl GateMode {
    /// All closed variants in canonical order.
    pub const ALL: [Self; 3] = [Self::FaultSchedule, Self::InputTree, Self::Hybrid];

    /// Wire / CLI string spellings accepted by [`GateMode::parse`].
    pub const VALID_NAMES: [&'static str; 3] = ["fault-schedule", "input-tree", "hybrid"];

    /// Parse an exact canonical mode string.
    pub fn parse(raw: &str) -> Result<Self, ConfigValidationError> {
        match raw {
            "fault-schedule" => Ok(Self::FaultSchedule),
            "input-tree" => Ok(Self::InputTree),
            "hybrid" => Ok(Self::Hybrid),
            other => Err(ConfigValidationError::InvalidGateMode(other.to_string())),
        }
    }

    /// Canonical wire / CLI string representation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::FaultSchedule => "fault-schedule",
            Self::InputTree => "input-tree",
            Self::Hybrid => "hybrid",
        }
    }

    /// Convert to [`ExplorationMode`].
    #[must_use]
    pub const fn into_exploration_mode(self) -> ExplorationMode {
        match self {
            Self::FaultSchedule => ExplorationMode::FaultSchedule,
            Self::InputTree => ExplorationMode::InputTree,
            Self::Hybrid => ExplorationMode::Hybrid,
        }
    }
}

impl From<GateMode> for ExplorationMode {
    fn from(mode: GateMode) -> Self {
        mode.into_exploration_mode()
    }
}

impl From<ExplorationMode> for GateMode {
    fn from(mode: ExplorationMode) -> Self {
        match mode {
            ExplorationMode::FaultSchedule => Self::FaultSchedule,
            ExplorationMode::InputTree => Self::InputTree,
            ExplorationMode::Hybrid => Self::Hybrid,
        }
    }
}

impl fmt::Display for GateMode {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl FromStr for GateMode {
    type Err = ConfigValidationError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        Self::parse(raw)
    }
}

impl Serialize for GateMode {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for GateMode {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::parse(&raw).map_err(serde::de::Error::custom)
    }
}

fn normalize_output_dir(
    label: &'static str,
    path: &Path,
) -> Result<PathBuf, ConfigValidationError> {
    if path.as_os_str().is_empty() {
        return Err(ConfigValidationError::EmptyOutputPath(label));
    }
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir => {
                return Err(ConfigValidationError::ParentTraversal {
                    label,
                    path: path.display().to_string(),
                });
            }
            Component::CurDir => {}
            Component::Prefix(prefix) => normalized.push(prefix.as_os_str()),
            Component::RootDir => normalized.push(Component::RootDir.as_os_str()),
            Component::Normal(part) => normalized.push(part),
        }
    }
    if normalized.as_os_str().is_empty() {
        normalized.push(".");
    }
    Ok(normalized)
}

/// Resolve symlinks on the deepest existing ancestor of `path` and re-attach
/// any non-existent trailing segments so symlink-aliased parents are caught
/// even before the leaf directories are created.
fn canonicalize_best_effort(path: &Path) -> Option<PathBuf> {
    if let Ok(canon) = std::fs::canonicalize(path) {
        return Some(canon);
    }
    let mut suffix = Vec::new();
    let mut cursor = path;
    loop {
        let name = cursor.file_name()?;
        suffix.push(name.to_os_string());
        let parent = cursor.parent()?;
        if parent.as_os_str().is_empty() {
            let mut resolved = std::env::current_dir()
                .ok()
                .and_then(|cwd| std::fs::canonicalize(cwd).ok())?;
            for segment in suffix.into_iter().rev() {
                resolved.push(segment);
            }
            return Some(resolved);
        }
        if let Ok(mut resolved) = std::fs::canonicalize(parent) {
            for segment in suffix.into_iter().rev() {
                resolved.push(segment);
            }
            return Some(resolved);
        }
        cursor = parent;
    }
}

/// Validated pair of lexically normalized, traversal-free, non-aliasing output
/// directories for a two-pass repeatability gate run.
///
/// Guarantees:
/// - Both paths are non-empty and contain no `..` traversal components.
/// - Both paths are lexically normalized and distinct.
/// - Mixed relative/absolute paths are checked against `current_dir()`.
/// - Symlink-aliased directories (and symlink-aliased existing parent directories)
///   are rejected.
///
/// Direct struct construction is forbidden because both fields are private:
///
/// ```compile_fail
/// use std::path::PathBuf;
/// use chaoscontrol_explore::validated_config::DistinctOutputPair;
///
/// let _ = DistinctOutputPair {
///     first: PathBuf::from("/tmp/same"),
///     second: PathBuf::from("/tmp/same"),
/// };
/// ```
///
/// ```compile_fail
/// use chaoscontrol_explore::validated_config::DistinctOutputPair;
///
/// let pair = DistinctOutputPair::try_new("/tmp/a", "/tmp/b").unwrap();
/// let _ = pair.first;
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DistinctOutputPair {
    first: PathBuf,
    second: PathBuf,
}

impl DistinctOutputPair {
    /// Validate and construct a pair of distinct, traversal-free output directories.
    pub fn try_new(
        first_output: impl AsRef<Path>,
        second_output: impl AsRef<Path>,
    ) -> Result<Self, ConfigValidationError> {
        let first_raw = first_output.as_ref();
        let second_raw = second_output.as_ref();
        let first_norm = normalize_output_dir("first_output", first_raw)?;
        let second_norm = normalize_output_dir("second_output", second_raw)?;

        if first_norm == second_norm {
            return Err(ConfigValidationError::AliasedOutputDirs);
        }

        if first_norm.is_absolute() != second_norm.is_absolute() {
            if let Ok(cwd) = std::env::current_dir() {
                let first_abs = if first_norm.is_absolute() {
                    first_norm.clone()
                } else {
                    normalize_output_dir("first_output", &cwd.join(&first_norm))?
                };
                let second_abs = if second_norm.is_absolute() {
                    second_norm.clone()
                } else {
                    normalize_output_dir("second_output", &cwd.join(&second_norm))?
                };
                if first_abs == second_abs {
                    return Err(ConfigValidationError::AliasedOutputDirs);
                }
            }
        }

        if let (Some(first_canon), Some(second_canon)) = (
            canonicalize_best_effort(first_raw),
            canonicalize_best_effort(second_raw),
        ) {
            if first_canon == second_canon {
                return Err(ConfigValidationError::AliasedOutputDirs);
            }
        }

        Ok(Self {
            first: first_norm,
            second: second_norm,
        })
    }

    /// Construct the default workload-scoped `(root/<workload>-first, root/<workload>-second)`
    /// pair and validate it.
    pub fn for_workload_root(
        root: impl AsRef<Path>,
        workload: &WorkloadName,
    ) -> Result<Self, ConfigValidationError> {
        let root_path = root.as_ref();
        if root_path.as_os_str().is_empty() {
            return Err(ConfigValidationError::EmptyOutputPath("output_root"));
        }
        Self::try_new(
            root_path.join(format!("{workload}-first")),
            root_path.join(format!("{workload}-second")),
        )
    }

    /// Normalized path of the first pass output directory.
    #[must_use]
    pub fn first(&self) -> &Path {
        &self.first
    }

    /// Normalized path of the second pass output directory.
    #[must_use]
    pub fn second(&self) -> &Path {
        &self.second
    }

    /// Consume and return the normalized `(first, second)` `PathBuf` pair.
    #[must_use]
    pub fn into_paths(self) -> (PathBuf, PathBuf) {
        (self.first, self.second)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawDistinctOutputPair {
    first: PathBuf,
    second: PathBuf,
}

impl<'de> Deserialize<'de> for DistinctOutputPair {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = RawDistinctOutputPair::deserialize(deserializer)?;
        Self::try_new(raw.first, raw.second).map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positive_integers_reject_zero_and_validate_serde() {
        assert!(PositiveUsize::try_new(0).is_err());
        assert!(PositiveUsize::parse("0").is_err());
        assert!(PositiveUsize::parse("-1").is_err());
        assert!(PositiveUsize::parse("abc").is_err());
        assert_eq!(PositiveUsize::parse("16").unwrap().get(), 16);
        assert!(serde_json::from_str::<PositiveUsize>("0").is_err());
        let decoded: PositiveUsize = serde_json::from_str("42").unwrap();
        assert_eq!(decoded.get(), 42);
        assert_eq!(serde_json::to_string(&decoded).unwrap(), "42");

        assert!(PositiveU64::try_new(0).is_err());
        assert!(PositiveU64::parse("0").is_err());
        assert!(PositiveU64::parse("-5").is_err());
        assert_eq!(PositiveU64::parse("1000").unwrap().get(), 1000);
        assert!(serde_json::from_str::<PositiveU64>("0").is_err());
        let decoded64: PositiveU64 = serde_json::from_str("250").unwrap();
        assert_eq!(decoded64.get(), 250);
        assert_eq!(serde_json::to_string(&decoded64).unwrap(), "250");
    }

    #[test]
    fn memory_mb_enforces_positive_and_checked_byte_and_aggregate_bounds() {
        assert!(MemoryMb::try_new(0).is_err());
        assert!(MemoryMb::parse("0").is_err());
        assert!(MemoryMb::try_new(MAX_MEMORY_MB + 1).is_err());
        assert!(MemoryMb::try_new(usize::MAX).is_err());
        assert!(serde_json::from_str::<MemoryMb>("0").is_err());
        assert!(serde_json::from_str::<MemoryMb>(&usize::MAX.to_string()).is_err());

        let mem = MemoryMb::try_new(256).unwrap();
        assert_eq!(mem.get(), 256);
        assert_eq!(mem.bytes(), 256 * BYTES_PER_MIB);
        assert_eq!(serde_json::to_string(&mem).unwrap(), "256");
        assert_eq!(serde_json::from_str::<MemoryMb>("256").unwrap(), mem);

        let max_mem = MemoryMb::try_new(MAX_MEMORY_MB).unwrap();
        assert_eq!(max_mem.bytes(), MAX_MEMORY_MB * BYTES_PER_MIB);

        let four_vms = PositiveUsize::try_new(4).unwrap();
        assert_eq!(mem.aggregate_mb(four_vms), Some(1024));
        assert_eq!(
            max_mem.aggregate_mb(PositiveUsize::try_new(2 * BYTES_PER_MIB).unwrap()),
            None
        );
        assert_eq!(
            mem.campaign_aggregate_mb(4, PositiveUsize::try_new(3).unwrap()),
            Some(3072)
        );
        assert_eq!(
            MemoryMb::try_new(1)
                .unwrap()
                .campaign_aggregate_mb(usize::MAX / 2 + 1, PositiveUsize::try_new(2).unwrap()),
            None
        );
    }

    #[test]
    fn workload_name_rejects_traversal_and_invalid_chars_and_validates_serde() {
        let too_long = "w".repeat(MAX_WORKLOAD_LEN + 1);
        for bad in [
            "",
            ".",
            "..",
            "../escape",
            "../../victim",
            "/abs",
            "a/b",
            "a\\b",
            "bad space",
            "bad\tchar",
            "bad\nline",
            "non-ascii-\u{00e9}",
            too_long.as_str(),
        ] {
            assert!(
                WorkloadName::parse(bad).is_err(),
                "workload {bad:?} must fail parse"
            );
            let json = serde_json::to_string(bad).unwrap();
            assert!(
                serde_json::from_str::<WorkloadName>(&json).is_err(),
                "workload {bad:?} must fail Deserialize"
            );
        }

        let max_len = "w".repeat(MAX_WORKLOAD_LEN);
        for good in [
            "none",
            "workday.v1_alpha-2",
            "premature_commit",
            max_len.as_str(),
        ] {
            let parsed = WorkloadName::parse(good).expect("valid workload");
            assert_eq!(parsed.as_str(), good);
            let json = serde_json::to_string(&parsed).unwrap();
            let round_tripped: WorkloadName = serde_json::from_str(&json).unwrap();
            assert_eq!(round_tripped, parsed);
        }
    }

    #[test]
    fn gate_mode_parses_converts_and_validates_serde() {
        for (raw, expected, expected_exp) in [
            (
                "fault-schedule",
                GateMode::FaultSchedule,
                ExplorationMode::FaultSchedule,
            ),
            (
                "input-tree",
                GateMode::InputTree,
                ExplorationMode::InputTree,
            ),
            ("hybrid", GateMode::Hybrid, ExplorationMode::Hybrid),
        ] {
            let mode = GateMode::parse(raw).unwrap();
            assert_eq!(mode, expected);
            assert_eq!(mode.as_str(), raw);
            assert_eq!(mode.to_string(), raw);
            assert_eq!(mode.into_exploration_mode(), expected_exp);
            assert_eq!(GateMode::from(expected_exp), mode);
            let json = serde_json::to_string(&mode).unwrap();
            assert_eq!(json, format!("\"{raw}\""));
            assert_eq!(serde_json::from_str::<GateMode>(&json).unwrap(), mode);
        }

        for bad in ["", "faults", "random", "HYBRID", "fault-schedule "] {
            assert!(GateMode::parse(bad).is_err());
            let json = serde_json::to_string(bad).unwrap();
            assert!(serde_json::from_str::<GateMode>(&json).is_err());
        }
    }

    #[test]
    fn distinct_output_pair_rejects_empty_traversal_lexical_relative_and_symlink_aliases() {
        assert!(DistinctOutputPair::try_new("", "/tmp/b").is_err());
        assert!(DistinctOutputPair::try_new("/tmp/a", "").is_err());
        assert!(DistinctOutputPair::try_new("/tmp/a/../b", "/tmp/c").is_err());
        assert!(DistinctOutputPair::try_new("/tmp/a", "/tmp/c/../d").is_err());

        let dir = tempfile::tempdir().expect("tempdir");
        let same = dir.path().join("same");
        let same_dot = same.join(".");
        let same_slash = PathBuf::from(format!("{}/", same.display()));
        let same_mid_dot = dir.path().join(".").join("same");

        for (first, second) in [
            (same.as_path(), same.as_path()),
            (same.as_path(), same_dot.as_path()),
            (same.as_path(), same_slash.as_path()),
            (same_mid_dot.as_path(), same_slash.as_path()),
            (Path::new("rel-out"), Path::new("rel-out")),
            (Path::new("rel-out"), Path::new("./rel-out/")),
            (Path::new("."), Path::new("./.")),
        ] {
            assert_eq!(
                DistinctOutputPair::try_new(first, second),
                Err(ConfigValidationError::AliasedOutputDirs)
            );
        }

        let cwd = std::env::current_dir().expect("cwd");
        assert_eq!(
            DistinctOutputPair::try_new(Path::new("rel-alias"), cwd.join("rel-alias")),
            Err(ConfigValidationError::AliasedOutputDirs)
        );

        #[cfg(unix)]
        {
            let real_dir = dir.path().join("real");
            std::fs::create_dir(&real_dir).expect("create real");
            let link_dir = dir.path().join("link");
            std::os::unix::fs::symlink(&real_dir, &link_dir).expect("create symlink");
            assert_eq!(
                DistinctOutputPair::try_new(&real_dir, &link_dir),
                Err(ConfigValidationError::AliasedOutputDirs)
            );
            assert_eq!(
                DistinctOutputPair::try_new(real_dir.join("sub"), link_dir.join("sub")),
                Err(ConfigValidationError::AliasedOutputDirs)
            );
        }

        let valid = DistinctOutputPair::try_new(dir.path().join("./a/"), dir.path().join("b/."))
            .expect("distinct paths");
        assert_eq!(valid.first(), dir.path().join("a"));
        assert_eq!(valid.second(), dir.path().join("b"));

        let json = serde_json::to_string(&valid).unwrap();
        let decoded: DistinctOutputPair = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, valid);

        let aliased_json = serde_json::json!({
            "first": "/tmp/same",
            "second": "/tmp/same/."
        })
        .to_string();
        assert!(serde_json::from_str::<DistinctOutputPair>(&aliased_json).is_err());

        let traversal_json = serde_json::json!({
            "first": "/tmp/a/../b",
            "second": "/tmp/c"
        })
        .to_string();
        assert!(serde_json::from_str::<DistinctOutputPair>(&traversal_json).is_err());
    }
}
