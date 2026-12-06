//! Validated configuration newtypes for `chaoscontrol-explore`.
//!
//! Every type in this module enforces its domain invariants at construction and
//! deserialization time and keeps its inner representation private so invalid
//! configuration states cannot be constructed, deserialized, or passed between
//! CLI subcommands and library entry points.

use crate::explorer::ExplorationMode;
use chaoscontrol_fault::scenario::ScenarioFamily;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::BTreeSet;
use std::ffi::OsStr;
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

/// Maximum number of seeds admitted in a single multi-seed campaign.
pub const MAX_CAMPAIGN_SEEDS: usize = 1024;

/// Expected lowercase hexadecimal character length of a BLAKE3-256 digest.
pub const BLAKE3_HEX_LEN: usize = 64;

/// Canonical prefix for ChaosControl BLAKE3 artifact digests (`b3:<64 hex>`).
pub const BLAKE3_PREFIX: &str = "b3:";

/// Canonical long prefix for ChaosControl BLAKE3 review/envelope digests (`blake3:<64 hex>`).
pub const BLAKE3_LONG_PREFIX: &str = "blake3:";

/// Expected lowercase hexadecimal character length of a SHA-256 digest.
pub const SHA256_HEX_LEN: usize = 64;

/// Canonical prefix for ChaosControl SHA-256 artifact digests (`sha256:<64 hex>`).
pub const SHA256_PREFIX: &str = "sha256:";

/// Canonical schema identifier for `chaoscontrol.run-summary.v1`.
pub const RUN_SUMMARY_SCHEMA_V1: &str = "chaoscontrol.run-summary.v1";

/// Canonical schema identifier for `chaoscontrol.campaign-summary.v1`.
pub const CAMPAIGN_SUMMARY_SCHEMA_V1: &str = "chaoscontrol.campaign-summary.v1";

/// Canonical schema identifier for `chaoscontrol.initrd-pack.v1`.
pub const INITRD_PACK_SCHEMA_V1: &str = "chaoscontrol.initrd-pack.v1";

/// Canonical schema identifier for `chaoscontrol.restore-probe-receipt.v1`.
pub const PROBE_RECEIPT_SCHEMA_V1: &str = "chaoscontrol.restore-probe-receipt.v1";

/// Canonical schema identifier for `chaoscontrol.explorer-repeatability-gate.v1`.
pub const REPEATABILITY_GATE_SCHEMA_V1: &str = "chaoscontrol.explorer-repeatability-gate.v1";

/// Canonical schema identifier for `chaoscontrol.candidate_validation.v1`.
pub const CANDIDATE_VALIDATION_SCHEMA_V1: &str = "chaoscontrol.candidate_validation.v1";

/// Canonical schema identifier for `chaoscontrol.candidate_review.v1`.
pub const CANDIDATE_REVIEW_SCHEMA_V1: &str = "chaoscontrol.candidate_review.v1";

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
    /// A campaign seed set was empty.
    EmptySeedSet,
    /// A campaign seed count exceeded [`MAX_CAMPAIGN_SEEDS`].
    TooManyCampaignSeeds {
        /// Requested seed count.
        count: usize,
        /// Maximum supported seed count.
        max: usize,
    },
    /// A campaign seed list contained a duplicate seed value.
    DuplicateCampaignSeed(u64),
    /// Generating sequential seeds from `base` overflowed `u64`.
    CampaignSeedOverflow {
        /// Starting base seed.
        base: u64,
        /// Requested seed count.
        count: usize,
    },
    /// A raw BLAKE3 hex digest was not 64 lowercase ASCII hex characters.
    InvalidBlake3Hex {
        /// Observed byte length.
        len: usize,
    },
    /// A prefixed BLAKE3 digest did not match `b3:<64 lowercase ASCII hex>`.
    InvalidBlake3Digest(String),
    /// A long-prefixed BLAKE3 digest did not match `blake3:<64 lowercase ASCII hex>`.
    InvalidBlake3PrefixedDigest(String),
    /// A prefixed SHA-256 digest did not match `sha256:<64 lowercase ASCII hex>`.
    InvalidSha256Digest(String),
    /// A run summary schema identifier did not equal [`RUN_SUMMARY_SCHEMA_V1`].
    InvalidRunSummarySchema(String),
    /// A campaign summary schema identifier did not equal [`CAMPAIGN_SUMMARY_SCHEMA_V1`].
    InvalidCampaignSummarySchema(String),
    /// An initrd pack receipt schema identifier did not equal [`INITRD_PACK_SCHEMA_V1`].
    InvalidInitrdPackSchema(String),
    /// A restore probe receipt schema identifier did not equal [`PROBE_RECEIPT_SCHEMA_V1`].
    InvalidProbeReceiptSchema(String),
    /// A repeatability gate receipt schema identifier did not equal [`REPEATABILITY_GATE_SCHEMA_V1`].
    InvalidRepeatabilityGateSchema(String),
    /// A candidate validation receipt schema identifier did not equal [`CANDIDATE_VALIDATION_SCHEMA_V1`].
    InvalidCandidateValidationSchema(String),
    /// A candidate review receipt schema identifier did not equal [`CANDIDATE_REVIEW_SCHEMA_V1`].
    InvalidCandidateReviewSchema(String),
    /// A disk image path was empty or whitespace-only.
    EmptyDiskImagePath,
    /// A disk image path had leading or trailing whitespace.
    DiskImagePathEdgeWhitespace(String),
    /// A disk image path contained an embedded NUL byte.
    DiskImagePathContainsNul,
    /// A file path was empty or whitespace-only.
    EmptyFilePath,
    /// A file path had leading or trailing whitespace.
    FilePathEdgeWhitespace(String),
    /// A file path contained a NUL, newline, or other control character.
    FilePathControlChar,
    /// A guest extra_cmdline string contained a NUL, newline, or other control character.
    ExtraCmdlineControlChar,
    /// A `non_claims` list was empty.
    EmptyNonClaims,
    /// A `non_claims` entry was empty, whitespace-only, or contained control characters.
    InvalidNonClaimEntry(usize),
    /// A helical scenario family string was not one of the built-in families.
    InvalidScenarioFamily(String),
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
            Self::EmptySeedSet => {
                write!(formatter, "campaign must include at least one seed")
            }
            Self::TooManyCampaignSeeds { count, max } => {
                write!(
                    formatter,
                    "campaign seed count ({count}) exceeds maximum of {max}"
                )
            }
            Self::DuplicateCampaignSeed(seed) => {
                write!(formatter, "campaign seeds must be unique (duplicate {seed})")
            }
            Self::CampaignSeedOverflow { base, count } => {
                write!(
                    formatter,
                    "campaign seed sequence overflow (base {base}, count {count})"
                )
            }
            Self::InvalidBlake3Hex { len } => write!(
                formatter,
                "invalid BLAKE3 hex digest (expected {BLAKE3_HEX_LEN} lowercase ASCII hex chars, got {len} bytes)"
            ),
            Self::InvalidBlake3Digest(raw) => write!(
                formatter,
                "invalid BLAKE3 digest {raw:?} (expected '{BLAKE3_PREFIX}<{BLAKE3_HEX_LEN} lowercase hex>')"
            ),
            Self::InvalidBlake3PrefixedDigest(raw) => write!(
                formatter,
                "invalid BLAKE3 digest {raw:?} (expected '{BLAKE3_LONG_PREFIX}<{BLAKE3_HEX_LEN} lowercase hex>')"
            ),
            Self::InvalidSha256Digest(raw) => write!(
                formatter,
                "invalid SHA-256 digest {raw:?} (expected '{SHA256_PREFIX}<{SHA256_HEX_LEN} lowercase hex>')"
            ),
            Self::InvalidRunSummarySchema(raw) => write!(
                formatter,
                "invalid run summary schema {raw:?} (expected {RUN_SUMMARY_SCHEMA_V1:?})"
            ),
            Self::InvalidCampaignSummarySchema(raw) => write!(
                formatter,
                "invalid campaign summary schema {raw:?} (expected {CAMPAIGN_SUMMARY_SCHEMA_V1:?})"
            ),
            Self::InvalidInitrdPackSchema(raw) => write!(
                formatter,
                "invalid initrd pack schema {raw:?} (expected {INITRD_PACK_SCHEMA_V1:?})"
            ),
            Self::InvalidProbeReceiptSchema(raw) => write!(
                formatter,
                "invalid probe receipt schema {raw:?} (expected {PROBE_RECEIPT_SCHEMA_V1:?})"
            ),
            Self::InvalidRepeatabilityGateSchema(raw) => write!(
                formatter,
                "invalid repeatability gate schema {raw:?} (expected {REPEATABILITY_GATE_SCHEMA_V1:?})"
            ),
            Self::InvalidCandidateValidationSchema(raw) => write!(
                formatter,
                "invalid candidate validation schema {raw:?} (expected {CANDIDATE_VALIDATION_SCHEMA_V1:?})"
            ),
            Self::InvalidCandidateReviewSchema(raw) => write!(
                formatter,
                "invalid candidate review schema {raw:?} (expected {CANDIDATE_REVIEW_SCHEMA_V1:?})"
            ),
            Self::EmptyDiskImagePath => {
                write!(formatter, "disk_image must be non-empty and non-whitespace")
            }
            Self::DiskImagePathEdgeWhitespace(raw) => write!(
                formatter,
                "disk_image {raw:?} must not have leading or trailing whitespace"
            ),
            Self::DiskImagePathContainsNul => {
                write!(formatter, "disk_image must not contain NUL bytes")
            }
            Self::EmptyFilePath => {
                write!(formatter, "file path must be non-empty and non-whitespace")
            }
            Self::FilePathEdgeWhitespace(raw) => write!(
                formatter,
                "file path {raw:?} must not have leading or trailing whitespace"
            ),
            Self::FilePathControlChar => {
                write!(formatter, "file path must not contain control characters")
            }
            Self::ExtraCmdlineControlChar => {
                write!(
                    formatter,
                    "extra_cmdline must not contain NUL, newline, or control characters"
                )
            }
            Self::EmptyNonClaims => {
                write!(formatter, "non_claims must contain at least one entry")
            }
            Self::InvalidNonClaimEntry(index) => write!(
                formatter,
                "non_claims[{index}] must be non-empty, non-whitespace, and free of control characters"
            ),
            Self::InvalidScenarioFamily(raw) => write!(
                formatter,
                "unknown scenario family {raw:?} (expected one of: network-ring, volatile-write-ring, degraded-io-ring)"
            ),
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

/// Validated multi-seed campaign count (`1..=MAX_CAMPAIGN_SEEDS`).
///
/// Direct tuple construction is forbidden because the inner field is private:
///
/// ```compile_fail
/// use std::num::NonZeroUsize;
/// use chaoscontrol_explore::validated_config::CampaignSeedCount;
///
/// let _ = CampaignSeedCount(NonZeroUsize::MAX);
/// ```
///
/// ```compile_fail
/// use chaoscontrol_explore::validated_config::CampaignSeedCount;
///
/// let count = CampaignSeedCount::try_new(4).unwrap();
/// let _ = count.0;
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CampaignSeedCount(NonZeroUsize);

impl CampaignSeedCount {
    /// Maximum supported seed count for a single campaign.
    pub const MAX: usize = MAX_CAMPAIGN_SEEDS;

    /// Validate and construct a campaign seed count in `1..=MAX_CAMPAIGN_SEEDS`.
    pub const fn try_new(value: usize) -> Result<Self, ConfigValidationError> {
        let Some(non_zero) = NonZeroUsize::new(value) else {
            return Err(ConfigValidationError::ZeroValue("campaign_seeds"));
        };
        if value > Self::MAX {
            return Err(ConfigValidationError::TooManyCampaignSeeds {
                count: value,
                max: Self::MAX,
            });
        }
        Ok(Self(non_zero))
    }

    /// Parse a decimal string into a [`CampaignSeedCount`].
    pub fn parse(raw: &str) -> Result<Self, ConfigValidationError> {
        let value =
            raw.parse::<usize>()
                .map_err(|error| ConfigValidationError::InvalidInteger {
                    raw: raw.to_string(),
                    detail: error.to_string(),
                })?;
        Self::try_new(value)
    }

    /// Return the validated seed count.
    #[must_use]
    pub const fn get(self) -> usize {
        self.0.get()
    }

    /// Widen to a [`PositiveUsize`].
    #[must_use]
    pub const fn as_positive_usize(self) -> PositiveUsize {
        PositiveUsize::from_non_zero(self.0)
    }
}

impl fmt::Display for CampaignSeedCount {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.0)
    }
}

impl FromStr for CampaignSeedCount {
    type Err = ConfigValidationError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        Self::parse(raw)
    }
}

impl TryFrom<usize> for CampaignSeedCount {
    type Error = ConfigValidationError;

    fn try_from(value: usize) -> Result<Self, Self::Error> {
        Self::try_new(value)
    }
}

impl From<CampaignSeedCount> for PositiveUsize {
    fn from(value: CampaignSeedCount) -> Self {
        value.as_positive_usize()
    }
}

impl From<CampaignSeedCount> for usize {
    fn from(value: CampaignSeedCount) -> Self {
        value.get()
    }
}

impl Serialize for CampaignSeedCount {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.get().serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for CampaignSeedCount {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = usize::deserialize(deserializer)?;
        Self::try_new(raw).map_err(serde::de::Error::custom)
    }
}

/// Validated non-empty, duplicate-free, bounded list of campaign seeds.
///
/// Guarantees:
/// - `1 <= len() <= MAX_CAMPAIGN_SEEDS`
/// - Every seed in the sequence is unique (preserving caller order).
///
/// Direct tuple construction and field access are forbidden because the inner
/// `Vec<u64>` is private:
///
/// ```compile_fail
/// use chaoscontrol_explore::validated_config::ValidatedSeedSet;
///
/// let _ = ValidatedSeedSet(vec![]);
/// ```
///
/// ```compile_fail
/// use chaoscontrol_explore::validated_config::ValidatedSeedSet;
///
/// let seeds = ValidatedSeedSet::try_new(vec![1, 2]).unwrap();
/// let _ = &seeds.0;
/// ```
///
/// Sequential seed generation requires a validated [`PositiveUsize`] count,
/// preventing zero-seed callers at compile time:
///
/// ```compile_fail
/// use chaoscontrol_explore::validated_config::ValidatedSeedSet;
///
/// let _ = ValidatedSeedSet::from_base_and_count(42, 0usize);
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ValidatedSeedSet(Vec<u64>);

impl ValidatedSeedSet {
    /// Maximum number of seeds allowed in a campaign seed set.
    pub const MAX_SEEDS: usize = MAX_CAMPAIGN_SEEDS;

    /// Validate an owned vector of campaign seeds.
    pub fn try_new(seeds: Vec<u64>) -> Result<Self, ConfigValidationError> {
        Self::validate_slice(&seeds)?;
        Ok(Self(seeds))
    }

    /// Validate a borrowed slice of campaign seeds.
    pub fn from_slice(seeds: &[u64]) -> Result<Self, ConfigValidationError> {
        Self::validate_slice(seeds)?;
        Ok(Self(seeds.to_vec()))
    }

    /// Generate `count` consecutive seeds starting at `base` (`base..base+count`).
    ///
    /// Rejects `count > MAX_CAMPAIGN_SEEDS` and `u64` addition overflow.
    pub fn from_base_and_count(
        base: u64,
        count: PositiveUsize,
    ) -> Result<Self, ConfigValidationError> {
        let count_usize = count.get();
        if count_usize > Self::MAX_SEEDS {
            return Err(ConfigValidationError::TooManyCampaignSeeds {
                count: count_usize,
                max: Self::MAX_SEEDS,
            });
        }
        let count_u64 = u64::try_from(count_usize).map_err(|_| {
            ConfigValidationError::CampaignSeedOverflow {
                base,
                count: count_usize,
            }
        })?;
        let mut seeds = Vec::with_capacity(count_usize);
        for offset in 0..count_u64 {
            let seed = base.checked_add(offset).ok_or(
                ConfigValidationError::CampaignSeedOverflow {
                    base,
                    count: count_usize,
                },
            )?;
            seeds.push(seed);
        }
        Self::try_new(seeds)
    }

    /// Parse a comma-separated list of `u64` seeds (e.g. `"42,43,44"`).
    pub fn parse_csv(raw: &str) -> Result<Self, ConfigValidationError> {
        if raw.is_empty() {
            return Err(ConfigValidationError::EmptySeedSet);
        }
        let mut seeds = Vec::new();
        for part in raw.split(',') {
            let value = part.parse::<u64>().map_err(|error| {
                ConfigValidationError::InvalidInteger {
                    raw: part.to_string(),
                    detail: error.to_string(),
                }
            })?;
            seeds.push(value);
        }
        Self::try_new(seeds)
    }

    fn validate_slice(seeds: &[u64]) -> Result<(), ConfigValidationError> {
        if seeds.is_empty() {
            return Err(ConfigValidationError::EmptySeedSet);
        }
        if seeds.len() > Self::MAX_SEEDS {
            return Err(ConfigValidationError::TooManyCampaignSeeds {
                count: seeds.len(),
                max: Self::MAX_SEEDS,
            });
        }
        let mut seen = BTreeSet::new();
        for &seed in seeds {
            if !seen.insert(seed) {
                return Err(ConfigValidationError::DuplicateCampaignSeed(seed));
            }
        }
        Ok(())
    }

    /// Borrow the validated seed slice.
    #[must_use]
    pub fn as_slice(&self) -> &[u64] {
        &self.0
    }

    /// Consume and return the validated `Vec<u64>`.
    #[must_use]
    pub fn into_vec(self) -> Vec<u64> {
        self.0
    }

    /// Number of seeds in the set (`1..=MAX_CAMPAIGN_SEEDS`).
    #[must_use]
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Always returns `false` because a [`ValidatedSeedSet`] is non-empty by construction.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Number of seeds as a validated [`PositiveUsize`].
    #[must_use]
    pub fn count(&self) -> PositiveUsize {
        match PositiveUsize::new(self.0.len()) {
            Some(count) => count,
            None => PositiveUsize::ONE,
        }
    }

    /// Return the first seed in the set (guaranteed to exist).
    #[must_use]
    pub fn first(&self) -> u64 {
        self.0[0]
    }

    /// Iterate over seeds in order.
    pub fn iter(&self) -> std::slice::Iter<'_, u64> {
        self.0.iter()
    }
}

impl AsRef<[u64]> for ValidatedSeedSet {
    fn as_ref(&self) -> &[u64] {
        self.as_slice()
    }
}

impl FromStr for ValidatedSeedSet {
    type Err = ConfigValidationError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        Self::parse_csv(raw)
    }
}

impl TryFrom<Vec<u64>> for ValidatedSeedSet {
    type Error = ConfigValidationError;

    fn try_from(seeds: Vec<u64>) -> Result<Self, Self::Error> {
        Self::try_new(seeds)
    }
}

impl TryFrom<&[u64]> for ValidatedSeedSet {
    type Error = ConfigValidationError;

    fn try_from(seeds: &[u64]) -> Result<Self, Self::Error> {
        Self::from_slice(seeds)
    }
}

impl From<ValidatedSeedSet> for Vec<u64> {
    fn from(seeds: ValidatedSeedSet) -> Self {
        seeds.into_vec()
    }
}

impl Serialize for ValidatedSeedSet {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for ValidatedSeedSet {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = Vec::<u64>::deserialize(deserializer)?;
        Self::try_new(raw).map_err(serde::de::Error::custom)
    }
}

/// Validated 64-character lowercase ASCII hexadecimal BLAKE3 digest.
///
/// Direct tuple construction and field access are forbidden because the inner
/// `String` is private:
///
/// ```compile_fail
/// use chaoscontrol_explore::validated_config::Blake3Hex;
///
/// let _ = Blake3Hex("not-a-digest".to_string());
/// ```
///
/// ```compile_fail
/// use chaoscontrol_explore::validated_config::Blake3Hex;
///
/// let hex = Blake3Hex::parse(&"a".repeat(64)).unwrap();
/// let _ = &hex.0;
/// ```
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Blake3Hex(String);

impl Blake3Hex {
    /// Required length in ASCII bytes (`64`).
    pub const LEN: usize = BLAKE3_HEX_LEN;

    /// Validate and construct a [`Blake3Hex`] from a string slice.
    pub fn parse(raw: &str) -> Result<Self, ConfigValidationError> {
        Self::validate_str(raw)?;
        Ok(Self(raw.to_string()))
    }

    /// Validate and construct a [`Blake3Hex`] from an owned or borrowed string.
    pub fn try_new(raw: impl Into<String>) -> Result<Self, ConfigValidationError> {
        let value = raw.into();
        Self::validate_str(&value)?;
        Ok(Self(value))
    }

    /// Construct from a computed [`blake3::Hash`].
    #[must_use]
    pub fn from_hash(hash: blake3::Hash) -> Self {
        Self(hash.to_hex().to_string())
    }

    fn validate_str(raw: &str) -> Result<(), ConfigValidationError> {
        if raw.len() != Self::LEN
            || !raw
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(ConfigValidationError::InvalidBlake3Hex { len: raw.len() });
        }
        Ok(())
    }

    /// Borrow the validated 64-character lowercase hex string.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Consume and return the inner `String`.
    #[must_use]
    pub fn into_inner(self) -> String {
        self.0
    }

    /// Format as a canonical `b3:<64 hex>` [`Blake3Digest`].
    #[must_use]
    pub fn to_prefixed(&self) -> Blake3Digest {
        Blake3Digest::from_hex(self)
    }
}

impl AsRef<str> for Blake3Hex {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Display for Blake3Hex {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl FromStr for Blake3Hex {
    type Err = ConfigValidationError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        Self::parse(raw)
    }
}

impl TryFrom<&str> for Blake3Hex {
    type Error = ConfigValidationError;

    fn try_from(raw: &str) -> Result<Self, Self::Error> {
        Self::parse(raw)
    }
}

impl TryFrom<String> for Blake3Hex {
    type Error = ConfigValidationError;

    fn try_from(raw: String) -> Result<Self, Self::Error> {
        Self::try_new(raw)
    }
}

impl From<blake3::Hash> for Blake3Hex {
    fn from(hash: blake3::Hash) -> Self {
        Self::from_hash(hash)
    }
}

impl From<Blake3Hex> for String {
    fn from(value: Blake3Hex) -> Self {
        value.into_inner()
    }
}

impl Serialize for Blake3Hex {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for Blake3Hex {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::try_new(raw).map_err(serde::de::Error::custom)
    }
}

/// Validated canonical ChaosControl BLAKE3 artifact digest (`b3:<64 lowercase hex>`).
///
/// Backed by [`Blake3Hex`] validation so wire digests such as
/// `RunSummaryV1::kernel_blake3` and `RunSummaryV1::initrd_blake3` preserve
/// the exact `b3:<64 hex>` format required by downstream consumers while
/// rejecting malformed, unprefixed, or non-BLAKE3 strings at parse and
/// deserialization time.
///
/// Direct tuple construction and field access are forbidden because the inner
/// `String` is private:
///
/// ```compile_fail
/// use chaoscontrol_explore::validated_config::Blake3Digest;
///
/// let _ = Blake3Digest("sha256:0000".to_string());
/// ```
///
/// ```compile_fail
/// use chaoscontrol_explore::validated_config::Blake3Digest;
///
/// let digest = Blake3Digest::parse(&format!("b3:{}", "a".repeat(64))).unwrap();
/// let _ = &digest.0;
/// ```
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Blake3Digest(String);

impl Blake3Digest {
    /// Validate and construct a prefixed `b3:<64 lowercase hex>` digest.
    pub fn parse(raw: &str) -> Result<Self, ConfigValidationError> {
        Self::validate_str(raw)?;
        Ok(Self(raw.to_string()))
    }

    /// Validate and construct a prefixed `b3:<64 lowercase hex>` digest from an owned string.
    pub fn try_new(raw: impl Into<String>) -> Result<Self, ConfigValidationError> {
        let value = raw.into();
        Self::validate_str(&value)?;
        Ok(Self(value))
    }

    /// Construct from a validated [`Blake3Hex`].
    #[must_use]
    pub fn from_hex(hex: &Blake3Hex) -> Self {
        Self(format!("{BLAKE3_PREFIX}{}", hex.as_str()))
    }

    /// Construct directly from a computed [`blake3::Hash`].
    #[must_use]
    pub fn from_hash(hash: blake3::Hash) -> Self {
        Self(format!("{BLAKE3_PREFIX}{}", hash.to_hex()))
    }

    fn validate_str(raw: &str) -> Result<(), ConfigValidationError> {
        let Some(hex) = raw.strip_prefix(BLAKE3_PREFIX) else {
            return Err(ConfigValidationError::InvalidBlake3Digest(raw.to_string()));
        };
        Blake3Hex::validate_str(hex)
            .map_err(|_| ConfigValidationError::InvalidBlake3Digest(raw.to_string()))
    }

    /// Borrow the canonical `b3:<64 lowercase hex>` wire string.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Borrow the 64-character lowercase hex payload after `b3:`.
    #[must_use]
    pub fn hex_str(&self) -> &str {
        &self.0[BLAKE3_PREFIX.len()..]
    }

    /// Extract the underlying 64-character [`Blake3Hex`].
    #[must_use]
    pub fn to_hex(&self) -> Blake3Hex {
        Blake3Hex(self.hex_str().to_string())
    }

    /// Consume and return the canonical `b3:<64 lowercase hex>` `String`.
    #[must_use]
    pub fn into_inner(self) -> String {
        self.0
    }
}

impl AsRef<str> for Blake3Digest {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Display for Blake3Digest {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl FromStr for Blake3Digest {
    type Err = ConfigValidationError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        Self::parse(raw)
    }
}

impl TryFrom<&str> for Blake3Digest {
    type Error = ConfigValidationError;

    fn try_from(raw: &str) -> Result<Self, Self::Error> {
        Self::parse(raw)
    }
}

impl TryFrom<String> for Blake3Digest {
    type Error = ConfigValidationError;

    fn try_from(raw: String) -> Result<Self, Self::Error> {
        Self::try_new(raw)
    }
}

impl From<Blake3Hex> for Blake3Digest {
    fn from(hex: Blake3Hex) -> Self {
        Self::from_hex(&hex)
    }
}

impl From<blake3::Hash> for Blake3Digest {
    fn from(hash: blake3::Hash) -> Self {
        Self::from_hash(hash)
    }
}

impl From<Blake3Digest> for String {
    fn from(value: Blake3Digest) -> Self {
        value.into_inner()
    }
}

impl Serialize for Blake3Digest {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for Blake3Digest {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::try_new(raw).map_err(serde::de::Error::custom)
    }
}

/// Exact schema witness for `"chaoscontrol.run-summary.v1"`.
///
/// Serializes as `"chaoscontrol.run-summary.v1"` and rejects any other schema
/// string during deserialization. Direct tuple construction and field access
/// are forbidden because the inner unit field is private:
///
/// ```compile_fail
/// use chaoscontrol_explore::validated_config::RunSummarySchemaV1;
///
/// let _ = RunSummarySchemaV1(());
/// ```
///
/// ```compile_fail
/// use chaoscontrol_explore::validated_config::RunSummarySchemaV1;
///
/// let schema = RunSummarySchemaV1::new();
/// let _ = schema.0;
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct RunSummarySchemaV1(());

impl RunSummarySchemaV1 {
    /// Canonical singleton instance.
    pub const INSTANCE: Self = Self(());

    /// Construct the validated `chaoscontrol.run-summary.v1` schema witness.
    #[must_use]
    pub const fn new() -> Self {
        Self(())
    }

    /// Parse and validate that `raw` equals `"chaoscontrol.run-summary.v1"`.
    pub fn parse(raw: &str) -> Result<Self, ConfigValidationError> {
        if raw == RUN_SUMMARY_SCHEMA_V1 {
            Ok(Self(()))
        } else {
            Err(ConfigValidationError::InvalidRunSummarySchema(
                raw.to_string(),
            ))
        }
    }

    /// Return the exact schema identifier string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        RUN_SUMMARY_SCHEMA_V1
    }
}

impl AsRef<str> for RunSummarySchemaV1 {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Display for RunSummarySchemaV1 {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl FromStr for RunSummarySchemaV1 {
    type Err = ConfigValidationError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        Self::parse(raw)
    }
}

impl TryFrom<&str> for RunSummarySchemaV1 {
    type Error = ConfigValidationError;

    fn try_from(raw: &str) -> Result<Self, Self::Error> {
        Self::parse(raw)
    }
}

impl Serialize for RunSummarySchemaV1 {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(RUN_SUMMARY_SCHEMA_V1)
    }
}

impl<'de> Deserialize<'de> for RunSummarySchemaV1 {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::parse(&raw).map_err(serde::de::Error::custom)
    }
}

/// Exact schema witness for `"chaoscontrol.campaign-summary.v1"`.
///
/// Serializes as `"chaoscontrol.campaign-summary.v1"` and rejects any other
/// schema string during deserialization. Direct tuple construction and field
/// access are forbidden because the inner unit field is private:
///
/// ```compile_fail
/// use chaoscontrol_explore::validated_config::CampaignSummarySchemaV1;
///
/// let _ = CampaignSummarySchemaV1(());
/// ```
///
/// ```compile_fail
/// use chaoscontrol_explore::validated_config::CampaignSummarySchemaV1;
///
/// let schema = CampaignSummarySchemaV1::new();
/// let _ = schema.0;
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct CampaignSummarySchemaV1(());

impl CampaignSummarySchemaV1 {
    /// Canonical singleton instance.
    pub const INSTANCE: Self = Self(());

    /// Construct the validated `chaoscontrol.campaign-summary.v1` schema witness.
    #[must_use]
    pub const fn new() -> Self {
        Self(())
    }

    /// Parse and validate that `raw` equals `"chaoscontrol.campaign-summary.v1"`.
    pub fn parse(raw: &str) -> Result<Self, ConfigValidationError> {
        if raw == CAMPAIGN_SUMMARY_SCHEMA_V1 {
            Ok(Self(()))
        } else {
            Err(ConfigValidationError::InvalidCampaignSummarySchema(
                raw.to_string(),
            ))
        }
    }

    /// Return the exact schema identifier string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        CAMPAIGN_SUMMARY_SCHEMA_V1
    }
}

impl AsRef<str> for CampaignSummarySchemaV1 {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Display for CampaignSummarySchemaV1 {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl FromStr for CampaignSummarySchemaV1 {
    type Err = ConfigValidationError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        Self::parse(raw)
    }
}

impl TryFrom<&str> for CampaignSummarySchemaV1 {
    type Error = ConfigValidationError;

    fn try_from(raw: &str) -> Result<Self, Self::Error> {
        Self::parse(raw)
    }
}

impl Serialize for CampaignSummarySchemaV1 {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(CAMPAIGN_SUMMARY_SCHEMA_V1)
    }
}

impl<'de> Deserialize<'de> for CampaignSummarySchemaV1 {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::parse(&raw).map_err(serde::de::Error::custom)
    }
}

/// Validated canonical ChaosControl SHA-256 artifact digest (`sha256:<64 lowercase hex>`).
///
/// Direct tuple construction and field access are forbidden because the inner
/// `String` is private:
///
/// ```compile_fail
/// use chaoscontrol_explore::validated_config::Sha256Digest;
///
/// let _ = Sha256Digest("b3:0000".to_string());
/// ```
///
/// ```compile_fail
/// use chaoscontrol_explore::validated_config::Sha256Digest;
///
/// let digest = Sha256Digest::parse(&format!("sha256:{}", "a".repeat(64))).unwrap();
/// let _ = &digest.0;
/// ```
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Sha256Digest(String);

impl Sha256Digest {
    /// Validate and construct a prefixed `sha256:<64 lowercase hex>` digest.
    pub fn parse(raw: &str) -> Result<Self, ConfigValidationError> {
        Self::validate_str(raw)?;
        Ok(Self(raw.to_string()))
    }

    /// Validate and construct a prefixed `sha256:<64 lowercase hex>` digest from an owned string.
    pub fn try_new(raw: impl Into<String>) -> Result<Self, ConfigValidationError> {
        let value = raw.into();
        Self::validate_str(&value)?;
        Ok(Self(value))
    }

    fn validate_str(raw: &str) -> Result<(), ConfigValidationError> {
        let Some(hex) = raw.strip_prefix(SHA256_PREFIX) else {
            return Err(ConfigValidationError::InvalidSha256Digest(raw.to_string()));
        };
        if hex.len() != SHA256_HEX_LEN
            || !hex
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(ConfigValidationError::InvalidSha256Digest(raw.to_string()));
        }
        Ok(())
    }

    /// Borrow the canonical `sha256:<64 lowercase hex>` wire string.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Borrow the 64-character lowercase hex payload after `sha256:`.
    #[must_use]
    pub fn hex_str(&self) -> &str {
        &self.0[SHA256_PREFIX.len()..]
    }

    /// Consume and return the canonical `sha256:<64 lowercase hex>` `String`.
    #[must_use]
    pub fn into_inner(self) -> String {
        self.0
    }
}

impl AsRef<str> for Sha256Digest {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Display for Sha256Digest {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl FromStr for Sha256Digest {
    type Err = ConfigValidationError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        Self::parse(raw)
    }
}

impl TryFrom<&str> for Sha256Digest {
    type Error = ConfigValidationError;

    fn try_from(raw: &str) -> Result<Self, Self::Error> {
        Self::parse(raw)
    }
}

impl TryFrom<String> for Sha256Digest {
    type Error = ConfigValidationError;

    fn try_from(raw: String) -> Result<Self, Self::Error> {
        Self::try_new(raw)
    }
}

impl From<Sha256Digest> for String {
    fn from(value: Sha256Digest) -> Self {
        value.into_inner()
    }
}

impl Serialize for Sha256Digest {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for Sha256Digest {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::try_new(raw).map_err(serde::de::Error::custom)
    }
}

/// Exact schema witness for `"chaoscontrol.initrd-pack.v1"`.
///
/// Serializes as `"chaoscontrol.initrd-pack.v1"` and rejects any other schema
/// string during deserialization. Direct tuple construction and field access
/// are forbidden because the inner unit field is private:
///
/// ```compile_fail
/// use chaoscontrol_explore::validated_config::InitrdPackSchemaV1;
///
/// let _ = InitrdPackSchemaV1(());
/// ```
///
/// ```compile_fail
/// use chaoscontrol_explore::validated_config::InitrdPackSchemaV1;
///
/// let schema = InitrdPackSchemaV1::new();
/// let _ = schema.0;
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct InitrdPackSchemaV1(());

impl InitrdPackSchemaV1 {
    /// Canonical singleton instance.
    pub const INSTANCE: Self = Self(());

    /// Construct the validated `chaoscontrol.initrd-pack.v1` schema witness.
    #[must_use]
    pub const fn new() -> Self {
        Self(())
    }

    /// Parse and validate that `raw` equals `"chaoscontrol.initrd-pack.v1"`.
    pub fn parse(raw: &str) -> Result<Self, ConfigValidationError> {
        if raw == INITRD_PACK_SCHEMA_V1 {
            Ok(Self(()))
        } else {
            Err(ConfigValidationError::InvalidInitrdPackSchema(
                raw.to_string(),
            ))
        }
    }

    /// Return the exact schema identifier string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        INITRD_PACK_SCHEMA_V1
    }
}

impl AsRef<str> for InitrdPackSchemaV1 {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Display for InitrdPackSchemaV1 {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl FromStr for InitrdPackSchemaV1 {
    type Err = ConfigValidationError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        Self::parse(raw)
    }
}

impl TryFrom<&str> for InitrdPackSchemaV1 {
    type Error = ConfigValidationError;

    fn try_from(raw: &str) -> Result<Self, Self::Error> {
        Self::parse(raw)
    }
}

impl Serialize for InitrdPackSchemaV1 {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(INITRD_PACK_SCHEMA_V1)
    }
}

impl<'de> Deserialize<'de> for InitrdPackSchemaV1 {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::parse(&raw).map_err(serde::de::Error::custom)
    }
}

/// Exact schema witness for `"chaoscontrol.restore-probe-receipt.v1"`.
///
/// Serializes as `"chaoscontrol.restore-probe-receipt.v1"` and rejects any
/// other schema string during deserialization. Direct tuple construction and
/// field access are forbidden because the inner unit field is private:
///
/// ```compile_fail
/// use chaoscontrol_explore::validated_config::ProbeReceiptSchemaV1;
///
/// let _ = ProbeReceiptSchemaV1(());
/// ```
///
/// ```compile_fail
/// use chaoscontrol_explore::validated_config::ProbeReceiptSchemaV1;
///
/// let schema = ProbeReceiptSchemaV1::new();
/// let _ = schema.0;
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct ProbeReceiptSchemaV1(());

impl ProbeReceiptSchemaV1 {
    /// Canonical singleton instance.
    pub const INSTANCE: Self = Self(());

    /// Construct the validated `chaoscontrol.restore-probe-receipt.v1` schema witness.
    #[must_use]
    pub const fn new() -> Self {
        Self(())
    }

    /// Parse and validate that `raw` equals `"chaoscontrol.restore-probe-receipt.v1"`.
    pub fn parse(raw: &str) -> Result<Self, ConfigValidationError> {
        if raw == PROBE_RECEIPT_SCHEMA_V1 {
            Ok(Self(()))
        } else {
            Err(ConfigValidationError::InvalidProbeReceiptSchema(
                raw.to_string(),
            ))
        }
    }

    /// Return the exact schema identifier string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        PROBE_RECEIPT_SCHEMA_V1
    }
}

impl AsRef<str> for ProbeReceiptSchemaV1 {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Display for ProbeReceiptSchemaV1 {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl FromStr for ProbeReceiptSchemaV1 {
    type Err = ConfigValidationError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        Self::parse(raw)
    }
}

impl TryFrom<&str> for ProbeReceiptSchemaV1 {
    type Error = ConfigValidationError;

    fn try_from(raw: &str) -> Result<Self, Self::Error> {
        Self::parse(raw)
    }
}

impl Serialize for ProbeReceiptSchemaV1 {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(PROBE_RECEIPT_SCHEMA_V1)
    }
}

impl<'de> Deserialize<'de> for ProbeReceiptSchemaV1 {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::parse(&raw).map_err(serde::de::Error::custom)
    }
}

/// Validated non-empty, whitespace-trimmed, NUL-free disk image path.
///
/// Direct tuple construction and field access are forbidden because the inner
/// `String` is private:
///
/// ```compile_fail
/// use chaoscontrol_explore::validated_config::DiskImagePath;
///
/// let _ = DiskImagePath(String::new());
/// ```
///
/// ```compile_fail
/// use chaoscontrol_explore::validated_config::DiskImagePath;
///
/// let path = DiskImagePath::parse("/tmp/disk.ext4").unwrap();
/// let _ = &path.0;
/// ```
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DiskImagePath(String);

impl DiskImagePath {
    /// Validate and construct a [`DiskImagePath`] from a string slice.
    pub fn parse(raw: &str) -> Result<Self, ConfigValidationError> {
        Self::validate_str(raw)?;
        Ok(Self(raw.to_string()))
    }

    /// Validate and construct a [`DiskImagePath`] from an owned or borrowed string.
    pub fn try_new(raw: impl Into<String>) -> Result<Self, ConfigValidationError> {
        let value = raw.into();
        Self::validate_str(&value)?;
        Ok(Self(value))
    }

    fn validate_str(raw: &str) -> Result<(), ConfigValidationError> {
        if raw.contains('\0') {
            return Err(ConfigValidationError::DiskImagePathContainsNul);
        }
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(ConfigValidationError::EmptyDiskImagePath);
        }
        if trimmed.len() != raw.len() {
            return Err(ConfigValidationError::DiskImagePathEdgeWhitespace(
                raw.to_string(),
            ));
        }
        Ok(())
    }

    /// Borrow the validated disk image path string.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Borrow the validated disk image path as a [`Path`].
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

impl AsRef<str> for DiskImagePath {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl AsRef<Path> for DiskImagePath {
    fn as_ref(&self) -> &Path {
        self.as_path()
    }
}

impl fmt::Display for DiskImagePath {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl FromStr for DiskImagePath {
    type Err = ConfigValidationError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        Self::parse(raw)
    }
}

impl TryFrom<&str> for DiskImagePath {
    type Error = ConfigValidationError;

    fn try_from(raw: &str) -> Result<Self, Self::Error> {
        Self::parse(raw)
    }
}

impl TryFrom<String> for DiskImagePath {
    type Error = ConfigValidationError;

    fn try_from(raw: String) -> Result<Self, Self::Error> {
        Self::try_new(raw)
    }
}

impl From<DiskImagePath> for String {
    fn from(value: DiskImagePath) -> Self {
        value.into_inner()
    }
}

impl Serialize for DiskImagePath {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for DiskImagePath {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::try_new(raw).map_err(serde::de::Error::custom)
    }
}

/// Validated long-prefixed BLAKE3 digest (`blake3:<64 lowercase hex>`).
///
/// Used by reviewer and envelope receipts that emit the `blake3:` prefix on the wire.
/// Direct tuple construction and field access are forbidden because the inner
/// `String` is private:
///
/// ```compile_fail
/// use chaoscontrol_explore::validated_config::Blake3PrefixedDigest;
///
/// let _ = Blake3PrefixedDigest("b3:0000".to_string());
/// ```
///
/// ```compile_fail
/// use chaoscontrol_explore::validated_config::Blake3PrefixedDigest;
///
/// let digest = Blake3PrefixedDigest::parse(&format!("blake3:{}", "a".repeat(64))).unwrap();
/// let _ = &digest.0;
/// ```
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Blake3PrefixedDigest(String);

impl Blake3PrefixedDigest {
    /// Validate and construct a prefixed `blake3:<64 lowercase hex>` digest.
    pub fn parse(raw: &str) -> Result<Self, ConfigValidationError> {
        Self::validate_str(raw)?;
        Ok(Self(raw.to_string()))
    }

    /// Validate and construct a prefixed `blake3:<64 lowercase hex>` digest from an owned string.
    pub fn try_new(raw: impl Into<String>) -> Result<Self, ConfigValidationError> {
        let value = raw.into();
        Self::validate_str(&value)?;
        Ok(Self(value))
    }

    /// Construct from a validated [`Blake3Hex`].
    #[must_use]
    pub fn from_hex(hex: &Blake3Hex) -> Self {
        Self(format!("{BLAKE3_LONG_PREFIX}{}", hex.as_str()))
    }

    /// Construct directly from a computed [`blake3::Hash`].
    #[must_use]
    pub fn from_hash(hash: blake3::Hash) -> Self {
        Self(format!("{BLAKE3_LONG_PREFIX}{}", hash.to_hex()))
    }

    fn validate_str(raw: &str) -> Result<(), ConfigValidationError> {
        let Some(hex) = raw.strip_prefix(BLAKE3_LONG_PREFIX) else {
            return Err(ConfigValidationError::InvalidBlake3PrefixedDigest(
                raw.to_string(),
            ));
        };
        Blake3Hex::validate_str(hex)
            .map_err(|_| ConfigValidationError::InvalidBlake3PrefixedDigest(raw.to_string()))
    }

    /// Borrow the canonical `blake3:<64 lowercase hex>` wire string.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Borrow the 64-character lowercase hex payload after `blake3:`.
    #[must_use]
    pub fn hex_str(&self) -> &str {
        &self.0[BLAKE3_LONG_PREFIX.len()..]
    }

    /// Extract the underlying 64-character [`Blake3Hex`].
    #[must_use]
    pub fn to_hex(&self) -> Blake3Hex {
        Blake3Hex(self.hex_str().to_string())
    }

    /// Consume and return the canonical `blake3:<64 lowercase hex>` `String`.
    #[must_use]
    pub fn into_inner(self) -> String {
        self.0
    }
}

impl AsRef<str> for Blake3PrefixedDigest {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Display for Blake3PrefixedDigest {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl FromStr for Blake3PrefixedDigest {
    type Err = ConfigValidationError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        Self::parse(raw)
    }
}

impl TryFrom<&str> for Blake3PrefixedDigest {
    type Error = ConfigValidationError;

    fn try_from(raw: &str) -> Result<Self, Self::Error> {
        Self::parse(raw)
    }
}

impl TryFrom<String> for Blake3PrefixedDigest {
    type Error = ConfigValidationError;

    fn try_from(raw: String) -> Result<Self, Self::Error> {
        Self::try_new(raw)
    }
}

impl From<Blake3Hex> for Blake3PrefixedDigest {
    fn from(hex: Blake3Hex) -> Self {
        Self::from_hex(&hex)
    }
}

impl From<blake3::Hash> for Blake3PrefixedDigest {
    fn from(hash: blake3::Hash) -> Self {
        Self::from_hash(hash)
    }
}

impl From<Blake3PrefixedDigest> for String {
    fn from(value: Blake3PrefixedDigest) -> Self {
        value.into_inner()
    }
}

impl PartialEq<&str> for Blake3PrefixedDigest {
    fn eq(&self, other: &&str) -> bool {
        self.0 == *other
    }
}

impl Serialize for Blake3PrefixedDigest {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for Blake3PrefixedDigest {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::try_new(raw).map_err(serde::de::Error::custom)
    }
}

/// Exact schema witness for `"chaoscontrol.explorer-repeatability-gate.v1"`.
///
/// Serializes as `"chaoscontrol.explorer-repeatability-gate.v1"` and rejects any
/// other schema string during deserialization. Direct tuple construction and field
/// access are forbidden because the inner unit field is private:
///
/// ```compile_fail
/// use chaoscontrol_explore::validated_config::RepeatabilityGateSchemaV1;
///
/// let _ = RepeatabilityGateSchemaV1(());
/// ```
///
/// ```compile_fail
/// use chaoscontrol_explore::validated_config::RepeatabilityGateSchemaV1;
///
/// let schema = RepeatabilityGateSchemaV1::new();
/// let _ = schema.0;
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct RepeatabilityGateSchemaV1(());

impl RepeatabilityGateSchemaV1 {
    /// Canonical singleton instance.
    pub const INSTANCE: Self = Self(());

    /// Construct the validated `chaoscontrol.explorer-repeatability-gate.v1` schema witness.
    #[must_use]
    pub const fn new() -> Self {
        Self(())
    }

    /// Validate that `raw` equals [`REPEATABILITY_GATE_SCHEMA_V1`].
    pub fn parse(raw: &str) -> Result<Self, ConfigValidationError> {
        if raw == REPEATABILITY_GATE_SCHEMA_V1 {
            Ok(Self(()))
        } else {
            Err(ConfigValidationError::InvalidRepeatabilityGateSchema(
                raw.to_string(),
            ))
        }
    }

    /// Borrow the canonical schema string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        REPEATABILITY_GATE_SCHEMA_V1
    }
}

impl AsRef<str> for RepeatabilityGateSchemaV1 {
    fn as_ref(&self) -> &str {
        REPEATABILITY_GATE_SCHEMA_V1
    }
}

impl fmt::Display for RepeatabilityGateSchemaV1 {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(REPEATABILITY_GATE_SCHEMA_V1)
    }
}

impl FromStr for RepeatabilityGateSchemaV1 {
    type Err = ConfigValidationError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        Self::parse(raw)
    }
}

impl TryFrom<&str> for RepeatabilityGateSchemaV1 {
    type Error = ConfigValidationError;

    fn try_from(raw: &str) -> Result<Self, Self::Error> {
        Self::parse(raw)
    }
}

impl PartialEq<&str> for RepeatabilityGateSchemaV1 {
    fn eq(&self, other: &&str) -> bool {
        REPEATABILITY_GATE_SCHEMA_V1 == *other
    }
}

impl Serialize for RepeatabilityGateSchemaV1 {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(REPEATABILITY_GATE_SCHEMA_V1)
    }
}

impl<'de> Deserialize<'de> for RepeatabilityGateSchemaV1 {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::parse(&raw).map_err(serde::de::Error::custom)
    }
}

/// Exact schema witness for `"chaoscontrol.candidate_validation.v1"`.
///
/// Serializes as `"chaoscontrol.candidate_validation.v1"` and rejects any
/// other schema string during deserialization. Direct tuple construction and field
/// access are forbidden because the inner unit field is private:
///
/// ```compile_fail
/// use chaoscontrol_explore::validated_config::CandidateValidationSchemaV1;
///
/// let _ = CandidateValidationSchemaV1(());
/// ```
///
/// ```compile_fail
/// use chaoscontrol_explore::validated_config::CandidateValidationSchemaV1;
///
/// let schema = CandidateValidationSchemaV1::new();
/// let _ = schema.0;
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct CandidateValidationSchemaV1(());

impl CandidateValidationSchemaV1 {
    /// Canonical singleton instance.
    pub const INSTANCE: Self = Self(());

    /// Construct the validated `chaoscontrol.candidate_validation.v1` schema witness.
    #[must_use]
    pub const fn new() -> Self {
        Self(())
    }

    /// Validate that `raw` equals [`CANDIDATE_VALIDATION_SCHEMA_V1`].
    pub fn parse(raw: &str) -> Result<Self, ConfigValidationError> {
        if raw == CANDIDATE_VALIDATION_SCHEMA_V1 {
            Ok(Self(()))
        } else {
            Err(ConfigValidationError::InvalidCandidateValidationSchema(
                raw.to_string(),
            ))
        }
    }

    /// Borrow the canonical schema string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        CANDIDATE_VALIDATION_SCHEMA_V1
    }
}

impl AsRef<str> for CandidateValidationSchemaV1 {
    fn as_ref(&self) -> &str {
        CANDIDATE_VALIDATION_SCHEMA_V1
    }
}

impl fmt::Display for CandidateValidationSchemaV1 {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(CANDIDATE_VALIDATION_SCHEMA_V1)
    }
}

impl FromStr for CandidateValidationSchemaV1 {
    type Err = ConfigValidationError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        Self::parse(raw)
    }
}

impl TryFrom<&str> for CandidateValidationSchemaV1 {
    type Error = ConfigValidationError;

    fn try_from(raw: &str) -> Result<Self, Self::Error> {
        Self::parse(raw)
    }
}

impl PartialEq<&str> for CandidateValidationSchemaV1 {
    fn eq(&self, other: &&str) -> bool {
        CANDIDATE_VALIDATION_SCHEMA_V1 == *other
    }
}

impl Serialize for CandidateValidationSchemaV1 {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(CANDIDATE_VALIDATION_SCHEMA_V1)
    }
}

impl<'de> Deserialize<'de> for CandidateValidationSchemaV1 {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::parse(&raw).map_err(serde::de::Error::custom)
    }
}

/// Exact schema witness for `"chaoscontrol.candidate_review.v1"`.
///
/// Serializes as `"chaoscontrol.candidate_review.v1"` and rejects any
/// other schema string during deserialization. Direct tuple construction and field
/// access are forbidden because the inner unit field is private:
///
/// ```compile_fail
/// use chaoscontrol_explore::validated_config::CandidateReviewSchemaV1;
///
/// let _ = CandidateReviewSchemaV1(());
/// ```
///
/// ```compile_fail
/// use chaoscontrol_explore::validated_config::CandidateReviewSchemaV1;
///
/// let schema = CandidateReviewSchemaV1::new();
/// let _ = schema.0;
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct CandidateReviewSchemaV1(());

impl CandidateReviewSchemaV1 {
    /// Canonical singleton instance.
    pub const INSTANCE: Self = Self(());

    /// Construct the validated `chaoscontrol.candidate_review.v1` schema witness.
    #[must_use]
    pub const fn new() -> Self {
        Self(())
    }

    /// Validate that `raw` equals [`CANDIDATE_REVIEW_SCHEMA_V1`].
    pub fn parse(raw: &str) -> Result<Self, ConfigValidationError> {
        if raw == CANDIDATE_REVIEW_SCHEMA_V1 {
            Ok(Self(()))
        } else {
            Err(ConfigValidationError::InvalidCandidateReviewSchema(
                raw.to_string(),
            ))
        }
    }

    /// Borrow the canonical schema string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        CANDIDATE_REVIEW_SCHEMA_V1
    }
}

impl AsRef<str> for CandidateReviewSchemaV1 {
    fn as_ref(&self) -> &str {
        CANDIDATE_REVIEW_SCHEMA_V1
    }
}

impl fmt::Display for CandidateReviewSchemaV1 {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(CANDIDATE_REVIEW_SCHEMA_V1)
    }
}

impl FromStr for CandidateReviewSchemaV1 {
    type Err = ConfigValidationError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        Self::parse(raw)
    }
}

impl TryFrom<&str> for CandidateReviewSchemaV1 {
    type Error = ConfigValidationError;

    fn try_from(raw: &str) -> Result<Self, Self::Error> {
        Self::parse(raw)
    }
}

impl PartialEq<&str> for CandidateReviewSchemaV1 {
    fn eq(&self, other: &&str) -> bool {
        CANDIDATE_REVIEW_SCHEMA_V1 == *other
    }
}

impl Serialize for CandidateReviewSchemaV1 {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(CANDIDATE_REVIEW_SCHEMA_V1)
    }
}

impl<'de> Deserialize<'de> for CandidateReviewSchemaV1 {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::parse(&raw).map_err(serde::de::Error::custom)
    }
}

/// Validated non-empty, edge-whitespace-free, control-character-free file or directory path.
///
/// Rejects empty strings, whitespace-only strings, leading/trailing whitespace,
/// NUL bytes, CR/LF newlines, and any other control characters.
/// Direct tuple construction and field access are forbidden because the inner
/// `String` is private:
///
/// ```compile_fail
/// use chaoscontrol_explore::validated_config::NonEmptyFilePath;
///
/// let _ = NonEmptyFilePath(String::new());
/// ```
///
/// ```compile_fail
/// use chaoscontrol_explore::validated_config::NonEmptyFilePath;
///
/// let path = NonEmptyFilePath::parse("/tmp/vmlinux").unwrap();
/// let _ = &path.0;
/// ```
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NonEmptyFilePath(String);

impl NonEmptyFilePath {
    /// Validate and construct a [`NonEmptyFilePath`] from a string slice.
    pub fn parse(raw: &str) -> Result<Self, ConfigValidationError> {
        Self::validate_str(raw)?;
        Ok(Self(raw.to_string()))
    }

    /// Validate and construct a [`NonEmptyFilePath`] from an owned or borrowed string.
    pub fn try_new(raw: impl Into<String>) -> Result<Self, ConfigValidationError> {
        let value = raw.into();
        Self::validate_str(&value)?;
        Ok(Self(value))
    }

    /// Validate and construct a [`NonEmptyFilePath`] from a [`Path`].
    pub fn from_path(path: &Path) -> Result<Self, ConfigValidationError> {
        Self::try_new(path.display().to_string())
    }

    fn validate_str(raw: &str) -> Result<(), ConfigValidationError> {
        if raw.chars().any(char::is_control) {
            return Err(ConfigValidationError::FilePathControlChar);
        }
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(ConfigValidationError::EmptyFilePath);
        }
        if trimmed.len() != raw.len() {
            return Err(ConfigValidationError::FilePathEdgeWhitespace(
                raw.to_string(),
            ));
        }
        Ok(())
    }

    /// Borrow the validated file path string.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Borrow the validated file path as a [`Path`].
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

impl AsRef<str> for NonEmptyFilePath {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl AsRef<Path> for NonEmptyFilePath {
    fn as_ref(&self) -> &Path {
        self.as_path()
    }
}

impl AsRef<OsStr> for NonEmptyFilePath {
    fn as_ref(&self) -> &OsStr {
        OsStr::new(&self.0)
    }
}

impl fmt::Display for NonEmptyFilePath {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl FromStr for NonEmptyFilePath {
    type Err = ConfigValidationError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        Self::parse(raw)
    }
}

impl TryFrom<&str> for NonEmptyFilePath {
    type Error = ConfigValidationError;

    fn try_from(raw: &str) -> Result<Self, Self::Error> {
        Self::parse(raw)
    }
}

impl TryFrom<String> for NonEmptyFilePath {
    type Error = ConfigValidationError;

    fn try_from(raw: String) -> Result<Self, Self::Error> {
        Self::try_new(raw)
    }
}

impl TryFrom<&Path> for NonEmptyFilePath {
    type Error = ConfigValidationError;

    fn try_from(path: &Path) -> Result<Self, Self::Error> {
        Self::from_path(path)
    }
}

impl From<NonEmptyFilePath> for String {
    fn from(value: NonEmptyFilePath) -> Self {
        value.into_inner()
    }
}

impl PartialEq<&str> for NonEmptyFilePath {
    fn eq(&self, other: &&str) -> bool {
        self.0 == *other
    }
}

impl Serialize for NonEmptyFilePath {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for NonEmptyFilePath {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::try_new(raw).map_err(serde::de::Error::custom)
    }
}

/// Validated guest `extra_cmdline` string (allows empty string, rejects NUL/CR/LF/control chars).
///
/// Direct tuple construction and field access are forbidden because the inner
/// `String` is private:
///
/// ```compile_fail
/// use chaoscontrol_explore::validated_config::GuestExtraCmdline;
///
/// let _ = GuestExtraCmdline("bad\ncmd".to_string());
/// ```
///
/// ```compile_fail
/// use chaoscontrol_explore::validated_config::GuestExtraCmdline;
///
/// let cmd = GuestExtraCmdline::parse("raft_bug=none").unwrap();
/// let _ = &cmd.0;
/// ```
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct GuestExtraCmdline(String);

impl GuestExtraCmdline {
    /// Construct an empty [`GuestExtraCmdline`].
    #[must_use]
    pub const fn empty() -> Self {
        Self(String::new())
    }

    /// Validate and construct a [`GuestExtraCmdline`] from a string slice.
    pub fn parse(raw: &str) -> Result<Self, ConfigValidationError> {
        Self::validate_str(raw)?;
        Ok(Self(raw.to_string()))
    }

    /// Validate and construct a [`GuestExtraCmdline`] from an owned string.
    pub fn try_new(raw: impl Into<String>) -> Result<Self, ConfigValidationError> {
        let value = raw.into();
        Self::validate_str(&value)?;
        Ok(Self(value))
    }

    fn validate_str(raw: &str) -> Result<(), ConfigValidationError> {
        if raw.chars().any(char::is_control) {
            return Err(ConfigValidationError::ExtraCmdlineControlChar);
        }
        Ok(())
    }

    /// Borrow the validated command-line string.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Return `true` if no extra guest command-line arguments are set.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Consume and return the validated inner `String`.
    #[must_use]
    pub fn into_inner(self) -> String {
        self.0
    }
}

impl AsRef<str> for GuestExtraCmdline {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl AsRef<OsStr> for GuestExtraCmdline {
    fn as_ref(&self) -> &OsStr {
        OsStr::new(&self.0)
    }
}

impl fmt::Display for GuestExtraCmdline {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl FromStr for GuestExtraCmdline {
    type Err = ConfigValidationError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        Self::parse(raw)
    }
}

impl TryFrom<&str> for GuestExtraCmdline {
    type Error = ConfigValidationError;

    fn try_from(raw: &str) -> Result<Self, Self::Error> {
        Self::parse(raw)
    }
}

impl TryFrom<String> for GuestExtraCmdline {
    type Error = ConfigValidationError;

    fn try_from(raw: String) -> Result<Self, Self::Error> {
        Self::try_new(raw)
    }
}

impl From<GuestExtraCmdline> for String {
    fn from(value: GuestExtraCmdline) -> Self {
        value.into_inner()
    }
}

impl PartialEq<&str> for GuestExtraCmdline {
    fn eq(&self, other: &&str) -> bool {
        self.0 == *other
    }
}

impl Serialize for GuestExtraCmdline {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for GuestExtraCmdline {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::try_new(raw).map_err(serde::de::Error::custom)
    }
}

/// Validated non-empty list of receipt `non_claims` boundary statements.
///
/// Rejects an empty list and rejects any entry that is empty, whitespace-only,
/// or contains NUL/newline/control characters.
/// Direct tuple construction and field access are forbidden because the inner
/// `Vec<String>` is private:
///
/// ```compile_fail
/// use chaoscontrol_explore::validated_config::NonEmptyNonClaims;
///
/// let _ = NonEmptyNonClaims(Vec::new());
/// ```
///
/// ```compile_fail
/// use chaoscontrol_explore::validated_config::NonEmptyNonClaims;
///
/// let claims = NonEmptyNonClaims::from_static(&["Bounded observation only."]).unwrap();
/// let _ = &claims.0;
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct NonEmptyNonClaims(Vec<String>);

impl NonEmptyNonClaims {
    /// Validate and construct a [`NonEmptyNonClaims`] from an owned vector.
    pub fn try_new(entries: Vec<String>) -> Result<Self, ConfigValidationError> {
        if entries.is_empty() {
            return Err(ConfigValidationError::EmptyNonClaims);
        }
        for (index, entry) in entries.iter().enumerate() {
            if entry.trim().is_empty() || entry.chars().any(char::is_control) {
                return Err(ConfigValidationError::InvalidNonClaimEntry(index));
            }
        }
        Ok(Self(entries))
    }

    /// Validate and construct a [`NonEmptyNonClaims`] from string slices.
    pub fn from_static(entries: &[&str]) -> Result<Self, ConfigValidationError> {
        Self::try_new(entries.iter().map(|entry| (*entry).to_string()).collect())
    }

    /// Borrow the validated `non_claims` entries as a slice.
    #[must_use]
    pub fn as_slice(&self) -> &[String] {
        &self.0
    }

    /// Number of boundary statements (always `>= 1`).
    #[must_use]
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Always returns `false` because [`NonEmptyNonClaims`] is guaranteed non-empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Iterate over the validated `non_claims` entries.
    pub fn iter(&self) -> std::slice::Iter<'_, String> {
        self.0.iter()
    }

    /// Consume and return the validated inner `Vec<String>`.
    #[must_use]
    pub fn into_inner(self) -> Vec<String> {
        self.0
    }
}

impl AsRef<[String]> for NonEmptyNonClaims {
    fn as_ref(&self) -> &[String] {
        self.as_slice()
    }
}

impl Serialize for NonEmptyNonClaims {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for NonEmptyNonClaims {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = Vec::<String>::deserialize(deserializer)?;
        Self::try_new(raw).map_err(serde::de::Error::custom)
    }
}

/// Parse a built-in helical [`ScenarioFamily`] using [`ScenarioFamily::from_str_loose`].
pub fn parse_scenario_family(raw: &str) -> Result<ScenarioFamily, ConfigValidationError> {
    ScenarioFamily::from_str_loose(raw)
        .ok_or_else(|| ConfigValidationError::InvalidScenarioFamily(raw.to_string()))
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

    #[test]
    fn campaign_seed_count_enforces_positive_and_upper_bound_and_serde() {
        assert!(CampaignSeedCount::try_new(0).is_err());
        assert!(CampaignSeedCount::parse("0").is_err());
        assert!(CampaignSeedCount::try_new(MAX_CAMPAIGN_SEEDS + 1).is_err());
        assert!(CampaignSeedCount::parse(&(MAX_CAMPAIGN_SEEDS + 1).to_string()).is_err());
        assert!(serde_json::from_str::<CampaignSeedCount>("0").is_err());
        assert!(
            serde_json::from_str::<CampaignSeedCount>(&(MAX_CAMPAIGN_SEEDS + 1).to_string())
                .is_err()
        );

        let one = CampaignSeedCount::try_new(1).expect("1 is valid");
        assert_eq!(one.get(), 1);
        assert_eq!(one.as_positive_usize().get(), 1);

        let max = CampaignSeedCount::parse(&MAX_CAMPAIGN_SEEDS.to_string()).expect("max is valid");
        assert_eq!(max.get(), MAX_CAMPAIGN_SEEDS);
        let json = serde_json::to_string(&max).expect("serialize");
        assert_eq!(json, MAX_CAMPAIGN_SEEDS.to_string());
        assert_eq!(
            serde_json::from_str::<CampaignSeedCount>(&json).expect("deserialize"),
            max
        );
    }

    #[test]
    fn validated_seed_set_rejects_empty_duplicates_overflow_and_excess_and_validates_serde() {
        assert_eq!(
            ValidatedSeedSet::try_new(Vec::new()),
            Err(ConfigValidationError::EmptySeedSet)
        );
        assert_eq!(
            ValidatedSeedSet::try_new(vec![7, 9, 7]),
            Err(ConfigValidationError::DuplicateCampaignSeed(7))
        );
        let too_many: Vec<u64> = (0..=MAX_CAMPAIGN_SEEDS as u64).collect();
        assert_eq!(
            ValidatedSeedSet::try_new(too_many.clone()),
            Err(ConfigValidationError::TooManyCampaignSeeds {
                count: MAX_CAMPAIGN_SEEDS + 1,
                max: MAX_CAMPAIGN_SEEDS,
            })
        );
        assert_eq!(
            ValidatedSeedSet::from_base_and_count(
                u64::MAX,
                PositiveUsize::try_new(2).expect("positive"),
            ),
            Err(ConfigValidationError::CampaignSeedOverflow {
                base: u64::MAX,
                count: 2,
            })
        );
        assert_eq!(
            ValidatedSeedSet::from_base_and_count(
                0,
                PositiveUsize::try_new(MAX_CAMPAIGN_SEEDS + 1).expect("positive"),
            ),
            Err(ConfigValidationError::TooManyCampaignSeeds {
                count: MAX_CAMPAIGN_SEEDS + 1,
                max: MAX_CAMPAIGN_SEEDS,
            })
        );

        let seq = ValidatedSeedSet::from_base_and_count(
            42,
            PositiveUsize::try_new(4).expect("positive"),
        )
        .expect("sequence");
        assert_eq!(seq.as_slice(), &[42, 43, 44, 45]);
        assert_eq!(seq.len(), 4);
        assert!(!seq.is_empty());
        assert_eq!(seq.count().get(), 4);
        assert_eq!(seq.first(), 42);

        let max_seq = ValidatedSeedSet::from_base_and_count(
            0,
            PositiveUsize::try_new(MAX_CAMPAIGN_SEEDS).expect("positive"),
        )
        .expect("max sequence");
        assert_eq!(max_seq.len(), MAX_CAMPAIGN_SEEDS);

        // Single seed at u64::MAX does not overflow (offset 0).
        let edge = ValidatedSeedSet::from_base_and_count(u64::MAX, PositiveUsize::ONE)
            .expect("single u64::MAX");
        assert_eq!(edge.as_slice(), &[u64::MAX]);

        // CSV parsing for CLI `--seeds`.
        assert_eq!(
            ValidatedSeedSet::parse_csv("0").expect("seed 0").as_slice(),
            &[0]
        );
        assert_eq!(
            ValidatedSeedSet::parse_csv("10,99,200")
                .expect("csv")
                .as_slice(),
            &[10, 99, 200]
        );
        for bad_csv in ["", ",", "1,,2", "1,1", "abc", "1,-2", "1, 2"] {
            assert!(
                ValidatedSeedSet::parse_csv(bad_csv).is_err(),
                "csv {bad_csv:?} must fail"
            );
        }

        // Validating serde round-trip and rejection of forged JSON arrays.
        let json = serde_json::to_string(&seq).expect("serialize");
        assert_eq!(json, "[42,43,44,45]");
        assert_eq!(
            serde_json::from_str::<ValidatedSeedSet>(&json).expect("deserialize"),
            seq
        );
        assert!(serde_json::from_str::<ValidatedSeedSet>("[]").is_err());
        assert!(serde_json::from_str::<ValidatedSeedSet>("[1,1]").is_err());
        let too_many_json = serde_json::to_string(&too_many).expect("serialize too many");
        assert!(serde_json::from_str::<ValidatedSeedSet>(&too_many_json).is_err());
    }

    #[test]
    fn blake3_hex_and_digest_enforce_lowercase_64_hex_and_validate_serde() {
        let good_hex = "0123456789abcdef".repeat(4);
        let parsed_hex = Blake3Hex::parse(&good_hex).expect("valid hex");
        assert_eq!(parsed_hex.as_str(), good_hex);
        let hex_json = serde_json::to_string(&parsed_hex).expect("serialize hex");
        assert_eq!(hex_json, format!("\"{good_hex}\""));
        assert_eq!(
            serde_json::from_str::<Blake3Hex>(&hex_json).expect("deserialize hex"),
            parsed_hex
        );

        let from_hash = Blake3Hex::from_hash(blake3::hash(b"chaoscontrol"));
        assert_eq!(from_hash.as_str().len(), BLAKE3_HEX_LEN);
        assert_eq!(
            Blake3Hex::parse(from_hash.as_str()).expect("reparse"),
            from_hash
        );

        let upper_hex = good_hex.to_ascii_uppercase();
        let short_hex = "a".repeat(63);
        let long_hex = "a".repeat(65);
        let non_hex = format!("{}g", "a".repeat(63));
        let prefixed = format!("b3:{good_hex}");
        for bad in [
            "",
            short_hex.as_str(),
            long_hex.as_str(),
            upper_hex.as_str(),
            non_hex.as_str(),
            prefixed.as_str(),
        ] {
            assert!(Blake3Hex::parse(bad).is_err(), "hex {bad:?} must fail");
            let json = serde_json::to_string(bad).expect("json");
            assert!(
                serde_json::from_str::<Blake3Hex>(&json).is_err(),
                "hex {bad:?} must fail Deserialize"
            );
        }

        let digest = Blake3Digest::from_hex(&parsed_hex);
        assert_eq!(digest.as_str(), prefixed);
        assert_eq!(digest.hex_str(), good_hex);
        assert_eq!(digest.to_hex(), parsed_hex);
        let digest_json = serde_json::to_string(&digest).expect("serialize digest");
        assert_eq!(digest_json, format!("\"{prefixed}\""));
        assert_eq!(
            serde_json::from_str::<Blake3Digest>(&digest_json).expect("deserialize digest"),
            digest
        );

        let bad_sha = format!("sha256:{good_hex}");
        let bad_upper = format!("b3:{upper_hex}");
        let bad_short = format!("b3:{short_hex}");
        for bad in [
            "",
            good_hex.as_str(),
            bad_sha.as_str(),
            bad_upper.as_str(),
            bad_short.as_str(),
            "b3:",
        ] {
            assert!(
                Blake3Digest::parse(bad).is_err(),
                "digest {bad:?} must fail"
            );
            let json = serde_json::to_string(bad).expect("json");
            assert!(
                serde_json::from_str::<Blake3Digest>(&json).is_err(),
                "digest {bad:?} must fail Deserialize"
            );
        }
    }

    #[test]
    fn run_summary_schema_v1_validates_exact_identifier_and_serde() {
        let schema = RunSummarySchemaV1::parse(RUN_SUMMARY_SCHEMA_V1).expect("exact schema");
        assert_eq!(schema, RunSummarySchemaV1::INSTANCE);
        assert_eq!(schema.as_str(), "chaoscontrol.run-summary.v1");

        let json = serde_json::to_string(&schema).expect("serialize");
        assert_eq!(json, "\"chaoscontrol.run-summary.v1\"");
        assert_eq!(
            serde_json::from_str::<RunSummarySchemaV1>(&json).expect("deserialize"),
            schema
        );

        for bad in [
            "",
            "chaoscontrol.run-summary.v0",
            "chaoscontrol.run-summary.v2",
            "chaoscontrol.run-summary.v1 ",
            "CHAOSCONTROL.RUN-SUMMARY.V1",
        ] {
            assert!(
                RunSummarySchemaV1::parse(bad).is_err(),
                "schema {bad:?} must fail"
            );
            let bad_json = serde_json::to_string(bad).expect("json");
            assert!(
                serde_json::from_str::<RunSummarySchemaV1>(&bad_json).is_err(),
                "schema {bad:?} must fail Deserialize"
            );
        }
    }

    #[test]
    fn campaign_summary_schema_v1_validates_exact_identifier_and_serde() {
        let schema =
            CampaignSummarySchemaV1::parse(CAMPAIGN_SUMMARY_SCHEMA_V1).expect("exact schema");
        assert_eq!(schema, CampaignSummarySchemaV1::INSTANCE);
        assert_eq!(schema.as_str(), "chaoscontrol.campaign-summary.v1");

        let json = serde_json::to_string(&schema).expect("serialize");
        assert_eq!(json, "\"chaoscontrol.campaign-summary.v1\"");
        assert_eq!(
            serde_json::from_str::<CampaignSummarySchemaV1>(&json).expect("deserialize"),
            schema
        );

        for bad in [
            "",
            "chaoscontrol.run-summary.v1",
            "chaoscontrol.campaign-summary.v0",
            "chaoscontrol.campaign-summary.v2",
            "chaoscontrol.campaign-summary.v1 ",
            "CHAOSCONTROL.CAMPAIGN-SUMMARY.V1",
        ] {
            assert!(
                CampaignSummarySchemaV1::parse(bad).is_err(),
                "schema {bad:?} must fail"
            );
            let bad_json = serde_json::to_string(bad).expect("json");
            assert!(
                serde_json::from_str::<CampaignSummarySchemaV1>(&bad_json).is_err(),
                "schema {bad:?} must fail Deserialize"
            );
        }
    }

    #[test]
    fn disk_image_path_validates_and_round_trips_serde() {
        for good in [
            "/tmp/workday-chaos-storage.ext4",
            "relative/disk.img",
            "/tmp/my disk image.ext4",
        ] {
            let parsed = DiskImagePath::parse(good).expect("valid disk image path");
            assert_eq!(parsed.as_str(), good);
            assert_eq!(parsed.as_path(), Path::new(good));
            let json = serde_json::to_string(&parsed).expect("serialize");
            assert_eq!(
                serde_json::from_str::<DiskImagePath>(&json).expect("deserialize"),
                parsed
            );
        }

        assert_eq!(
            DiskImagePath::parse(""),
            Err(ConfigValidationError::EmptyDiskImagePath)
        );
        assert_eq!(
            DiskImagePath::parse("   \t\n "),
            Err(ConfigValidationError::EmptyDiskImagePath)
        );
        assert!(matches!(
            DiskImagePath::parse(" /tmp/disk.ext4"),
            Err(ConfigValidationError::DiskImagePathEdgeWhitespace(_))
        ));
        assert!(matches!(
            DiskImagePath::parse("/tmp/disk.ext4\n"),
            Err(ConfigValidationError::DiskImagePathEdgeWhitespace(_))
        ));
        assert_eq!(
            DiskImagePath::parse("/tmp/disk\0.ext4"),
            Err(ConfigValidationError::DiskImagePathContainsNul)
        );

        for bad in ["", "   ", "\t", " /tmp/a.ext4", "/tmp/a.ext4 ", "/tmp/a\0.ext4"] {
            let bad_json = serde_json::to_string(bad).expect("json");
            assert!(
                serde_json::from_str::<DiskImagePath>(&bad_json).is_err(),
                "disk_image {bad:?} must fail Deserialize"
            );
        }
    }

    #[test]
    fn parse_scenario_family_accepts_canonical_and_loose_and_rejects_unknown() {
        for (raw, expected) in [
            ("network-ring", ScenarioFamily::NetworkRing),
            ("network_ring", ScenarioFamily::NetworkRing),
            ("NetworkRing", ScenarioFamily::NetworkRing),
            ("volatile-write-ring", ScenarioFamily::VolatileWriteRing),
            ("volatile_write_ring", ScenarioFamily::VolatileWriteRing),
            ("VolatileWriteRing", ScenarioFamily::VolatileWriteRing),
            ("degraded-io-ring", ScenarioFamily::DegradedIoRing),
            ("degraded_io_ring", ScenarioFamily::DegradedIoRing),
            ("DegradedIoRing", ScenarioFamily::DegradedIoRing),
        ] {
            let parsed = parse_scenario_family(raw).expect("valid scenario family");
            assert_eq!(parsed, expected);
        }

        for bad in ["", "   ", "network", "disk-ring", "network-ring ", "unknown"] {
            assert!(
                matches!(
                    parse_scenario_family(bad),
                    Err(ConfigValidationError::InvalidScenarioFamily(_))
                ),
                "scenario {bad:?} must be rejected"
            );
        }
    }

    #[test]
    fn sha256_digest_validates_exact_prefix_and_64_lower_hex_and_serde() {
        let good_hex = "0123456789abcdef".repeat(4);
        let good = format!("sha256:{good_hex}");
        let parsed = Sha256Digest::parse(&good).expect("valid sha256 digest");
        assert_eq!(parsed.as_str(), good);
        assert_eq!(parsed.hex_str(), good_hex);
        let json = serde_json::to_string(&parsed).expect("serialize");
        assert_eq!(json, format!("\"{good}\""));
        assert_eq!(
            serde_json::from_str::<Sha256Digest>(&json).expect("deserialize"),
            parsed
        );

        let upper = format!("sha256:{}", good_hex.to_ascii_uppercase());
        let short = format!("sha256:{}", "a".repeat(63));
        let long = format!("sha256:{}", "a".repeat(65));
        let non_hex = format!("sha256:{}g", "a".repeat(63));
        let wrong_prefix = format!("b3:{good_hex}");
        for bad in [
            "",
            good_hex.as_str(),
            "sha256:",
            upper.as_str(),
            short.as_str(),
            long.as_str(),
            non_hex.as_str(),
            wrong_prefix.as_str(),
        ] {
            assert!(
                Sha256Digest::parse(bad).is_err(),
                "sha256 {bad:?} must fail"
            );
            let bad_json = serde_json::to_string(bad).expect("json");
            assert!(
                serde_json::from_str::<Sha256Digest>(&bad_json).is_err(),
                "sha256 {bad:?} must fail Deserialize"
            );
        }
    }

    #[test]
    fn initrd_pack_and_probe_receipt_schema_witnesses_validate_exact_identifiers() {
        let initrd = InitrdPackSchemaV1::parse(INITRD_PACK_SCHEMA_V1).expect("exact initrd schema");
        assert_eq!(initrd, InitrdPackSchemaV1::INSTANCE);
        assert_eq!(initrd.as_str(), "chaoscontrol.initrd-pack.v1");
        let initrd_json = serde_json::to_string(&initrd).expect("serialize initrd schema");
        assert_eq!(initrd_json, "\"chaoscontrol.initrd-pack.v1\"");
        assert_eq!(
            serde_json::from_str::<InitrdPackSchemaV1>(&initrd_json).expect("deserialize"),
            initrd
        );
        for bad in [
            "",
            "chaoscontrol.initrd-pack.v0",
            "chaoscontrol.initrd-pack.v2",
            "chaoscontrol.initrd-pack.v1 ",
            "CHAOSCONTROL.INITRD-PACK.V1",
            "chaoscontrol.run-summary.v1",
        ] {
            assert!(InitrdPackSchemaV1::parse(bad).is_err());
            let bad_json = serde_json::to_string(bad).expect("json");
            assert!(serde_json::from_str::<InitrdPackSchemaV1>(&bad_json).is_err());
        }

        let probe =
            ProbeReceiptSchemaV1::parse(PROBE_RECEIPT_SCHEMA_V1).expect("exact probe schema");
        assert_eq!(probe, ProbeReceiptSchemaV1::INSTANCE);
        assert_eq!(probe.as_str(), "chaoscontrol.restore-probe-receipt.v1");
        let probe_json = serde_json::to_string(&probe).expect("serialize probe schema");
        assert_eq!(probe_json, "\"chaoscontrol.restore-probe-receipt.v1\"");
        assert_eq!(
            serde_json::from_str::<ProbeReceiptSchemaV1>(&probe_json).expect("deserialize"),
            probe
        );
        for bad in [
            "",
            "chaoscontrol.restore-probe-receipt.v0",
            "chaoscontrol.restore-probe-receipt.v2",
            "chaoscontrol.restore-probe-receipt.v1 ",
            "CHAOSCONTROL.RESTORE-PROBE-RECEIPT.V1",
            "chaoscontrol.initrd-pack.v1",
        ] {
            assert!(ProbeReceiptSchemaV1::parse(bad).is_err());
            let bad_json = serde_json::to_string(bad).expect("json");
            assert!(serde_json::from_str::<ProbeReceiptSchemaV1>(&bad_json).is_err());
        }
    }

    #[test]
    fn blake3_prefixed_digest_validates_exact_prefix_and_64_lower_hex_and_serde() {
        let good_hex = "0123456789abcdef".repeat(4);
        let good = format!("blake3:{good_hex}");
        let parsed = Blake3PrefixedDigest::parse(&good).expect("valid blake3: digest");
        assert_eq!(parsed.as_str(), good);
        assert_eq!(parsed.hex_str(), good_hex);
        assert_eq!(parsed.to_hex().as_str(), good_hex);
        let json = serde_json::to_string(&parsed).expect("serialize");
        assert_eq!(json, format!("\"{good}\""));
        assert_eq!(
            serde_json::from_str::<Blake3PrefixedDigest>(&json).expect("deserialize"),
            parsed
        );

        let upper = format!("blake3:{}", good_hex.to_ascii_uppercase());
        let short = format!("blake3:{}", "a".repeat(63));
        let long = format!("blake3:{}", "a".repeat(65));
        let non_hex = format!("blake3:{}g", "a".repeat(63));
        let wrong_prefix = format!("b3:{good_hex}");
        for bad in [
            "",
            good_hex.as_str(),
            "blake3:",
            upper.as_str(),
            short.as_str(),
            long.as_str(),
            non_hex.as_str(),
            wrong_prefix.as_str(),
        ] {
            assert!(
                Blake3PrefixedDigest::parse(bad).is_err(),
                "blake3: {bad:?} must fail"
            );
            let bad_json = serde_json::to_string(bad).expect("json");
            assert!(
                serde_json::from_str::<Blake3PrefixedDigest>(&bad_json).is_err(),
                "blake3: {bad:?} must fail Deserialize"
            );
        }
    }

    #[test]
    fn repeatability_candidate_validation_and_review_schema_witnesses_validate() {
        let gate = RepeatabilityGateSchemaV1::parse(REPEATABILITY_GATE_SCHEMA_V1)
            .expect("exact repeatability gate schema");
        assert_eq!(gate, RepeatabilityGateSchemaV1::INSTANCE);
        assert_eq!(gate.as_str(), "chaoscontrol.explorer-repeatability-gate.v1");
        let gate_json = serde_json::to_string(&gate).expect("serialize");
        assert_eq!(gate_json, "\"chaoscontrol.explorer-repeatability-gate.v1\"");
        assert_eq!(
            serde_json::from_str::<RepeatabilityGateSchemaV1>(&gate_json).expect("deserialize"),
            gate
        );
        for bad in [
            "",
            "chaoscontrol.explorer-repeatability-gate.v2",
            "chaoscontrol.explorer-repeatability-gate.v1 ",
            "chaoscontrol.run-summary.v1",
        ] {
            assert!(RepeatabilityGateSchemaV1::parse(bad).is_err());
            let bad_json = serde_json::to_string(bad).expect("json");
            assert!(serde_json::from_str::<RepeatabilityGateSchemaV1>(&bad_json).is_err());
        }

        let validation = CandidateValidationSchemaV1::parse(CANDIDATE_VALIDATION_SCHEMA_V1)
            .expect("exact candidate validation schema");
        assert_eq!(validation, CandidateValidationSchemaV1::INSTANCE);
        assert_eq!(validation.as_str(), "chaoscontrol.candidate_validation.v1");
        let validation_json = serde_json::to_string(&validation).expect("serialize");
        assert_eq!(validation_json, "\"chaoscontrol.candidate_validation.v1\"");
        assert_eq!(
            serde_json::from_str::<CandidateValidationSchemaV1>(&validation_json)
                .expect("deserialize"),
            validation
        );
        for bad in [
            "",
            "chaoscontrol.candidate_validation.v2",
            "chaoscontrol.candidate_validation.v1 ",
            "chaoscontrol.candidate_review.v1",
        ] {
            assert!(CandidateValidationSchemaV1::parse(bad).is_err());
            let bad_json = serde_json::to_string(bad).expect("json");
            assert!(serde_json::from_str::<CandidateValidationSchemaV1>(&bad_json).is_err());
        }

        let review = CandidateReviewSchemaV1::parse(CANDIDATE_REVIEW_SCHEMA_V1)
            .expect("exact candidate review schema");
        assert_eq!(review, CandidateReviewSchemaV1::INSTANCE);
        assert_eq!(review.as_str(), "chaoscontrol.candidate_review.v1");
        let review_json = serde_json::to_string(&review).expect("serialize");
        assert_eq!(review_json, "\"chaoscontrol.candidate_review.v1\"");
        assert_eq!(
            serde_json::from_str::<CandidateReviewSchemaV1>(&review_json).expect("deserialize"),
            review
        );
        for bad in [
            "",
            "chaoscontrol.candidate_review.v2",
            "chaoscontrol.candidate_review.v1 ",
            "chaoscontrol.candidate_validation.v1",
        ] {
            assert!(CandidateReviewSchemaV1::parse(bad).is_err());
            let bad_json = serde_json::to_string(bad).expect("json");
            assert!(serde_json::from_str::<CandidateReviewSchemaV1>(&bad_json).is_err());
        }
    }

    #[test]
    fn non_empty_file_path_extra_cmdline_and_non_claims_validate_and_roundtrip() {
        for good in ["vmlinux", "/tmp/my dir/initrd.cpio", "./out/first"] {
            let path = NonEmptyFilePath::parse(good).expect("valid file path");
            assert_eq!(path.as_str(), good);
            let json = serde_json::to_string(&path).expect("serialize");
            assert_eq!(
                serde_json::from_str::<NonEmptyFilePath>(&json).expect("deserialize"),
                path
            );
        }
        for bad in [
            "",
            "   ",
            " /tmp/vmlinux",
            "/tmp/vmlinux ",
            "/tmp/vm\0linux",
            "/tmp/vm\nlinux",
            "/tmp/vm\rlinux",
            "/tmp/vm\tlinux",
            "/tmp/vm\x1blinux",
        ] {
            assert!(
                NonEmptyFilePath::parse(bad).is_err(),
                "file path {bad:?} must fail"
            );
            let bad_json = serde_json::to_string(bad).expect("json");
            assert!(serde_json::from_str::<NonEmptyFilePath>(&bad_json).is_err());
        }

        for good in ["", "raft_bug=none", "console=ttyS0 raft_bug=fig8"] {
            let cmd = GuestExtraCmdline::parse(good).expect("valid extra_cmdline");
            assert_eq!(cmd.as_str(), good);
            let json = serde_json::to_string(&cmd).expect("serialize");
            assert_eq!(
                serde_json::from_str::<GuestExtraCmdline>(&json).expect("deserialize"),
                cmd
            );
        }
        for bad in ["bad\0arg", "bad\narg", "bad\rarg", "bad\targ", "bad\x1barg"] {
            assert!(
                GuestExtraCmdline::parse(bad).is_err(),
                "extra_cmdline {bad:?} must fail"
            );
            let bad_json = serde_json::to_string(bad).expect("json");
            assert!(serde_json::from_str::<GuestExtraCmdline>(&bad_json).is_err());
        }

        let claims =
            NonEmptyNonClaims::from_static(&["Bounded observation only.", "Not a proof."])
                .expect("valid non_claims");
        assert_eq!(claims.len(), 2);
        assert!(!claims.is_empty());
        let claims_json = serde_json::to_string(&claims).expect("serialize");
        assert_eq!(
            serde_json::from_str::<NonEmptyNonClaims>(&claims_json).expect("deserialize"),
            claims
        );
        for bad in [
            serde_json::json!([]),
            serde_json::json!([""]),
            serde_json::json!(["   "]),
            serde_json::json!(["valid", ""]),
            serde_json::json!(["valid", "bad\nline"]),
            serde_json::json!(["bad\0claim"]),
        ] {
            assert!(
                serde_json::from_value::<NonEmptyNonClaims>(bad.clone()).is_err(),
                "non_claims {bad} must fail Deserialize"
            );
        }
    }
}
