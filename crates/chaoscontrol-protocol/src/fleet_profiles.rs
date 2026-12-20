//! Upstream ChaosControl fleet deterministic campaign profiles, zero-Nix Mantle
//! guest-image manifest validation, and Rising-Tide anti-substitution evidence
//! admission contracts.
//!
//! Pure in-memory contract types and fail-closed validators only: no filesystem,
//! process, KVM, environment, or ambient clock effects live here.

use core::fmt;
use core::str::FromStr;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// Canonical schema identifier for [`FleetChaosProfileSpec`].
pub const FLEET_PROFILE_SPEC_SCHEMA: &str = "chaoscontrol.fleet-profile-spec.v1";

/// Canonical schema identifier for [`MantleGuestImageManifest`].
pub const MANTLE_GUEST_IMAGE_SCHEMA: &str = "chaoscontrol.mantle-guest-image.v1";

/// Canonical schema identifier for [`RisingTideEvidenceVerdict`].
pub const RISING_TIDE_VERDICT_SCHEMA: &str = "chaoscontrol.rising-tide-verdict.v1";

/// GC-immune rescue binary path asserted by [`FleetChaosProfileId::OnixosSwitchV1`].
pub const ONIXOS_RESCUE_BINARY_PATH: &str = "/var/lib/onixos-rescue/bin/onixos-rescue";

/// Anti-lockout rescue protocol asserted by [`FleetChaosProfileId::OnixosSwitchV1`].
pub const ONIXOS_RESCUE_PROTOCOL: &str = "/onix/rescue/1";

/// Exact length of a lowercase hex-encoded Git SHA-1 commit revision.
pub const GIT_SHA1_HEX_LENGTH: usize = 40;

/// Exact length of a lowercase hex-encoded BLAKE3-256 / SHA-256 digest.
pub const HEX_64_LENGTH: usize = 64;

/// Upper bound for validated manifest paths in bytes.
pub const MAX_PATH_BYTES: usize = 1024;

/// Upper bound on non-claim statements in one [`RisingTideEvidenceVerdict`].
pub const MAX_NON_CLAIMS: usize = 64;

/// Upper bound on a single non-claim statement in bytes.
pub const MAX_NON_CLAIM_BYTES: usize = 512;

/// Upper bound on an optional `not_applicable_reason` string in bytes.
pub const MAX_REASON_BYTES: usize = 512;

const MANTLE_CLOSURE_HASH_DOMAIN: &[u8] = b"chaoscontrol.mantle-guest-image.closure.v1\0";

const SUPPORTED_TARGET_ARCHS: [&str; 3] = ["x86_64", "aarch64", "riscv64"];

/// Deterministic ChaosControl fleet campaign profile identifiers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum FleetChaosProfileId {
    /// Single-vCPU OnixOS generation switch + `onix gc --require-tcb` under
    /// deterministic mid-switch power-cut, disk-flush reordering, and
    /// `/nix/store` corruption, asserting local TTY + GC-immune
    /// `/var/lib/onixos-rescue/bin/onixos-rescue` (`/onix/rescue/1`) +
    /// `blessed-generation` anti-lockout reachability.
    #[serde(rename = "chaoscontrol-onixos-switch-v1")]
    OnixosSwitchV1,
    /// 3-VM cohort (`aspen` + `kiln` + `mantle` + `onixos-rescue-iroh`) under
    /// network partition, asymmetric drop, clock skew, and mandatory
    /// `single-member-disk-loss` (explicitly distinct from reboot), asserting
    /// claim fencing monotonicity, `aspen_quorum_auth` 2-of-4 failover, and
    /// `fleet_seal_gate` fail-closed QUIC truncation handling.
    #[serde(rename = "chaoscontrol-fleet-quorum-v1")]
    FleetQuorumV1,
    /// 1-bit tamper fault class on `NFAT`/`NPTB`/`NLD1`/`fleet-tcb-pins.json`
    /// on disk and wire, asserting deterministic fail-closed rejection across
    /// `onix verify-tcb` and `mantle store verify-tcb`.
    #[serde(rename = "chaoscontrol-npkg-tcb-v1")]
    NpkgTcbV1,
}

impl FleetChaosProfileId {
    /// Complete ordered list of fleet ChaosControl profiles.
    pub const ALL: [Self; 3] = [Self::OnixosSwitchV1, Self::FleetQuorumV1, Self::NpkgTcbV1];

    /// Canonical wire string for this profile.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OnixosSwitchV1 => "chaoscontrol-onixos-switch-v1",
            Self::FleetQuorumV1 => "chaoscontrol-fleet-quorum-v1",
            Self::NpkgTcbV1 => "chaoscontrol-npkg-tcb-v1",
        }
    }

    /// Whether a passing verdict for this profile requires exercising
    /// `single-member-disk-loss` (explicitly distinct from reboot).
    pub const fn requires_single_member_disk_loss(self) -> bool {
        matches!(self, Self::FleetQuorumV1)
    }

    /// Return the canonical deterministic specification for this profile.
    pub fn canonical_spec(self) -> FleetChaosProfileSpec {
        match self {
            Self::OnixosSwitchV1 => FleetChaosProfileSpec {
                schema: FLEET_PROFILE_SPEC_SCHEMA.to_string(),
                profile_id: self,
                vm_count: 1,
                vcpus_per_vm: 1,
                cohort_roles: vec!["onixos-host".to_string()],
                required_fault_classes: vec![
                    FleetFaultClass::MidSwitchPowerCut,
                    FleetFaultClass::DiskFlushReordering,
                    FleetFaultClass::NixStoreCorruption,
                ],
                tamper_targets: Vec::new(),
                required_assertions: vec![
                    "local-tty-reachable".to_string(),
                    "gc-immune-rescue-binary:/var/lib/onixos-rescue/bin/onixos-rescue".to_string(),
                    "rescue-protocol:/onix/rescue/1".to_string(),
                    "blessed-generation-anti-lockout-reachable".to_string(),
                    "onix-gc-require-tcb-preserves-rescue".to_string(),
                ],
                requires_single_member_disk_loss: false,
                anti_lockout_rescue_binary: Some(ONIXOS_RESCUE_BINARY_PATH.to_string()),
                anti_lockout_protocol: Some(ONIXOS_RESCUE_PROTOCOL.to_string()),
            },
            Self::FleetQuorumV1 => FleetChaosProfileSpec {
                schema: FLEET_PROFILE_SPEC_SCHEMA.to_string(),
                profile_id: self,
                vm_count: 3,
                vcpus_per_vm: 1,
                cohort_roles: vec![
                    "aspen".to_string(),
                    "kiln".to_string(),
                    "mantle".to_string(),
                    "onixos-rescue-iroh".to_string(),
                ],
                required_fault_classes: vec![
                    FleetFaultClass::NetworkPartition,
                    FleetFaultClass::AsymmetricDrop,
                    FleetFaultClass::ClockSkew,
                    FleetFaultClass::SingleMemberDiskLoss,
                ],
                tamper_targets: Vec::new(),
                required_assertions: vec![
                    "claim-fencing-monotonicity".to_string(),
                    "aspen-quorum-auth-2-of-4-failover".to_string(),
                    "fleet-seal-gate-fail-closed-quic-truncation".to_string(),
                    "single-member-disk-loss-recovery-distinct-from-reboot".to_string(),
                ],
                requires_single_member_disk_loss: true,
                anti_lockout_rescue_binary: None,
                anti_lockout_protocol: None,
            },
            Self::NpkgTcbV1 => FleetChaosProfileSpec {
                schema: FLEET_PROFILE_SPEC_SCHEMA.to_string(),
                profile_id: self,
                vm_count: 1,
                vcpus_per_vm: 1,
                cohort_roles: vec!["npkg-tcb-verifier".to_string()],
                required_fault_classes: vec![
                    FleetFaultClass::SingleBitTamperDisk,
                    FleetFaultClass::SingleBitTamperWire,
                ],
                tamper_targets: vec![
                    TcbTamperTarget::Nfat,
                    TcbTamperTarget::Nptb,
                    TcbTamperTarget::Nld1,
                    TcbTamperTarget::FleetTcbPinsJson,
                ],
                required_assertions: vec![
                    "onix-verify-tcb-fail-closed-on-1-bit-tamper".to_string(),
                    "mantle-store-verify-tcb-fail-closed-on-1-bit-tamper".to_string(),
                ],
                requires_single_member_disk_loss: false,
                anti_lockout_rescue_binary: None,
                anti_lockout_protocol: None,
            },
        }
    }
}

impl fmt::Display for FleetChaosProfileId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl FromStr for FleetChaosProfileId {
    type Err = FleetProfileError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "chaoscontrol-onixos-switch-v1" => Ok(Self::OnixosSwitchV1),
            "chaoscontrol-fleet-quorum-v1" => Ok(Self::FleetQuorumV1),
            "chaoscontrol-npkg-tcb-v1" => Ok(Self::NpkgTcbV1),
            _ => Err(FleetProfileError::UnknownProfileId),
        }
    }
}

/// Deterministic fault classes declared by fleet ChaosControl profiles.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FleetFaultClass {
    /// Abrupt power loss mid-generation switch.
    MidSwitchPowerCut,
    /// Deterministic virtio-blk flush/write reordering across crash boundaries.
    DiskFlushReordering,
    /// Targeted corruption under `/nix/store` during switch or GC.
    NixStoreCorruption,
    /// Symmetric or quorum-splitting network partition across VMs.
    NetworkPartition,
    /// Directional packet drop between cohort peers.
    AsymmetricDrop,
    /// Deterministic guest clock skew across cohort members.
    ClockSkew,
    /// Full persistent disk loss on a single quorum member (distinct from reboot).
    SingleMemberDiskLoss,
    /// Clean or abrupt member reboot preserving disk state (never satisfies disk loss).
    MemberReboot,
    /// Deterministic 1-bit tamper on TCB artifacts stored on disk.
    SingleBitTamperDisk,
    /// Deterministic 1-bit tamper on TCB artifacts in flight over the wire.
    SingleBitTamperWire,
}

/// TCB artifact formats covered by [`FleetChaosProfileId::NpkgTcbV1`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum TcbTamperTarget {
    #[serde(rename = "NFAT")]
    Nfat,
    #[serde(rename = "NPTB")]
    Nptb,
    #[serde(rename = "NLD1")]
    Nld1,
    #[serde(rename = "fleet-tcb-pins.json")]
    FleetTcbPinsJson,
}

impl TcbTamperTarget {
    /// All four TCB artifact targets required for `chaoscontrol-npkg-tcb-v1`.
    pub const ALL: [Self; 4] = [Self::Nfat, Self::Nptb, Self::Nld1, Self::FleetTcbPinsJson];

    /// Canonical wire label for this TCB target.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Nfat => "NFAT",
            Self::Nptb => "NPTB",
            Self::Nld1 => "NLD1",
            Self::FleetTcbPinsJson => "fleet-tcb-pins.json",
        }
    }
}

/// Strongly-typed deterministic profile specification contract.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FleetChaosProfileSpec {
    pub schema: String,
    pub profile_id: FleetChaosProfileId,
    pub vm_count: u8,
    pub vcpus_per_vm: u8,
    pub cohort_roles: Vec<String>,
    pub required_fault_classes: Vec<FleetFaultClass>,
    #[serde(default)]
    pub tamper_targets: Vec<TcbTamperTarget>,
    pub required_assertions: Vec<String>,
    pub requires_single_member_disk_loss: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anti_lockout_rescue_binary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anti_lockout_protocol: Option<String>,
}

/// Validation errors for [`FleetChaosProfileSpec`] and [`FleetChaosProfileId`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FleetProfileError {
    UnknownProfileId,
    InvalidSchema,
    InvalidVmCount { expected: u8, actual: u8 },
    DeterministicSingleVcpuRequired { actual: u8 },
    EmptyCohortRoles,
    InvalidCohortRole,
    DuplicateCohortRole,
    MissingRequiredCohortRole { role: &'static str },
    DuplicateFaultClass,
    MissingRequiredFaultClass { fault: FleetFaultClass },
    DuplicateTamperTarget,
    MissingRequiredTamperTarget { target: TcbTamperTarget },
    EmptyRequiredAssertions,
    InvalidAssertionLabel,
    DiskLossRequirementMismatch,
    InvalidAntiLockoutContract,
}

impl fmt::Display for FleetProfileError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownProfileId => formatter.write_str("unknown fleet chaos profile id"),
            Self::InvalidSchema => formatter.write_str("invalid fleet profile spec schema"),
            Self::InvalidVmCount { expected, actual } => {
                write!(
                    formatter,
                    "invalid vm_count: expected {expected}, got {actual}"
                )
            }
            Self::DeterministicSingleVcpuRequired { actual } => {
                write!(
                    formatter,
                    "deterministic fleet profile requires vcpus_per_vm == 1, got {actual}"
                )
            }
            Self::EmptyCohortRoles => formatter.write_str("cohort_roles must not be empty"),
            Self::InvalidCohortRole => {
                formatter.write_str("cohort_roles contains an empty, oversized, or control entry")
            }
            Self::DuplicateCohortRole => formatter.write_str("cohort_roles contains a duplicate"),
            Self::MissingRequiredCohortRole { role } => {
                write!(formatter, "missing required cohort role: {role}")
            }
            Self::DuplicateFaultClass => {
                formatter.write_str("required_fault_classes contains a duplicate")
            }
            Self::MissingRequiredFaultClass { fault } => {
                write!(formatter, "missing required fault class: {fault:?}")
            }
            Self::DuplicateTamperTarget => {
                formatter.write_str("tamper_targets contains a duplicate")
            }
            Self::MissingRequiredTamperTarget { target } => {
                write!(
                    formatter,
                    "missing required TCB tamper target: {}",
                    target.as_str()
                )
            }
            Self::EmptyRequiredAssertions => {
                formatter.write_str("required_assertions must not be empty")
            }
            Self::InvalidAssertionLabel => {
                formatter.write_str("required_assertions contains an empty or malformed entry")
            }
            Self::DiskLossRequirementMismatch => formatter
                .write_str("requires_single_member_disk_loss does not match profile contract"),
            Self::InvalidAntiLockoutContract => formatter.write_str(
                "onixos-switch profile requires exact GC-immune rescue binary and protocol",
            ),
        }
    }
}

impl std::error::Error for FleetProfileError {}

/// Fail-closed validator for a [`FleetChaosProfileSpec`].
pub fn validate_fleet_profile_spec(spec: &FleetChaosProfileSpec) -> Result<(), FleetProfileError> {
    if spec.schema != FLEET_PROFILE_SPEC_SCHEMA {
        return Err(FleetProfileError::InvalidSchema);
    }
    if spec.vcpus_per_vm != 1 {
        return Err(FleetProfileError::DeterministicSingleVcpuRequired {
            actual: spec.vcpus_per_vm,
        });
    }
    if spec.cohort_roles.is_empty() {
        return Err(FleetProfileError::EmptyCohortRoles);
    }
    let mut role_set = BTreeSet::new();
    for role in &spec.cohort_roles {
        if role.trim().is_empty()
            || role.len() > MAX_NON_CLAIM_BYTES
            || has_forbidden_control_bytes(role)
        {
            return Err(FleetProfileError::InvalidCohortRole);
        }
        if !role_set.insert(role.as_str()) {
            return Err(FleetProfileError::DuplicateCohortRole);
        }
    }
    let mut fault_set = BTreeSet::new();
    for fault in &spec.required_fault_classes {
        if !fault_set.insert(*fault) {
            return Err(FleetProfileError::DuplicateFaultClass);
        }
    }
    let mut target_set = BTreeSet::new();
    for target in &spec.tamper_targets {
        if !target_set.insert(*target) {
            return Err(FleetProfileError::DuplicateTamperTarget);
        }
    }
    if spec.required_assertions.is_empty() {
        return Err(FleetProfileError::EmptyRequiredAssertions);
    }
    for assertion in &spec.required_assertions {
        if assertion.trim().is_empty()
            || assertion.len() > MAX_NON_CLAIM_BYTES
            || has_forbidden_control_bytes(assertion)
        {
            return Err(FleetProfileError::InvalidAssertionLabel);
        }
    }
    if spec.requires_single_member_disk_loss != spec.profile_id.requires_single_member_disk_loss() {
        return Err(FleetProfileError::DiskLossRequirementMismatch);
    }

    match spec.profile_id {
        FleetChaosProfileId::OnixosSwitchV1 => {
            if spec.vm_count != 1 {
                return Err(FleetProfileError::InvalidVmCount {
                    expected: 1,
                    actual: spec.vm_count,
                });
            }
            for required in [
                FleetFaultClass::MidSwitchPowerCut,
                FleetFaultClass::DiskFlushReordering,
                FleetFaultClass::NixStoreCorruption,
            ] {
                if !fault_set.contains(&required) {
                    return Err(FleetProfileError::MissingRequiredFaultClass { fault: required });
                }
            }
            if spec.anti_lockout_rescue_binary.as_deref() != Some(ONIXOS_RESCUE_BINARY_PATH)
                || spec.anti_lockout_protocol.as_deref() != Some(ONIXOS_RESCUE_PROTOCOL)
            {
                return Err(FleetProfileError::InvalidAntiLockoutContract);
            }
        }
        FleetChaosProfileId::FleetQuorumV1 => {
            if spec.vm_count != 3 {
                return Err(FleetProfileError::InvalidVmCount {
                    expected: 3,
                    actual: spec.vm_count,
                });
            }
            for role in ["aspen", "kiln", "mantle", "onixos-rescue-iroh"] {
                if !role_set.contains(role) {
                    return Err(FleetProfileError::MissingRequiredCohortRole { role });
                }
            }
            for required in [
                FleetFaultClass::NetworkPartition,
                FleetFaultClass::AsymmetricDrop,
                FleetFaultClass::ClockSkew,
                FleetFaultClass::SingleMemberDiskLoss,
            ] {
                if !fault_set.contains(&required) {
                    return Err(FleetProfileError::MissingRequiredFaultClass { fault: required });
                }
            }
        }
        FleetChaosProfileId::NpkgTcbV1 => {
            if spec.vm_count != 1 {
                return Err(FleetProfileError::InvalidVmCount {
                    expected: 1,
                    actual: spec.vm_count,
                });
            }
            for required in [
                FleetFaultClass::SingleBitTamperDisk,
                FleetFaultClass::SingleBitTamperWire,
            ] {
                if !fault_set.contains(&required) {
                    return Err(FleetProfileError::MissingRequiredFaultClass { fault: required });
                }
            }
            for target in TcbTamperTarget::ALL {
                if !target_set.contains(&target) {
                    return Err(FleetProfileError::MissingRequiredTamperTarget { target });
                }
            }
        }
    }

    Ok(())
}

/// Admission policy for [`MantleGuestImageManifest`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MantleImagePolicy {
    /// Enforce zero-Nix admission (`nix_free == true`): admits immutable Mantle
    /// CA store paths under `/nix/store/<entry>` (from `--nix-compat --store /nix/store`),
    /// `/mantle/store/...`, and `/var/lib/mantle/...`, while rejecting Nix
    /// daemon/DB/profile runtime paths (`/nix/var/...`, `/nix/store/.links/...`,
    /// `/nix/profile/...`, etc.) and any `nix_free == false` manifest.
    ZeroNix,
    /// Stricter zero-Nix admission requiring native Mantle paths only: rejects
    /// `nix_free == false` and any `/nix` or `/nix/...` path (including
    /// `/nix/store/...`).
    MantleNativePrefixOnly,
    /// Allow transitional Nix-backed images while still enforcing path hygiene
    /// and 64-hex BLAKE3 digests.
    AllowNixTransition,
}

/// Pure zero-Nix Mantle guest image descriptor (`chaoscontrol.mantle-guest-image.v1`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MantleGuestImageManifest {
    pub schema: String,
    pub kernel_path: String,
    pub kernel_blake3: String,
    pub initrd_path: String,
    pub initrd_blake3: String,
    pub guest_bin_path: String,
    pub guest_bin_blake3: String,
    pub target_arch: String,
    pub nix_free: bool,
    pub closure_digest_blake3: String,
}

impl MantleGuestImageManifest {
    /// Validate this manifest under the default fail-closed zero-Nix policy.
    pub fn validate(&self) -> Result<(), MantleManifestError> {
        validate_mantle_guest_image_manifest(self)
    }

    /// Deterministically compute a domain-separated 64-hex BLAKE3 closure
    /// digest from the image's target architecture, paths, and artifact hashes.
    pub fn compute_closure_digest(&self) -> String {
        let mut hasher = blake3::Hasher::new();
        hasher.update(MANTLE_CLOSURE_HASH_DOMAIN);
        let fields = [
            self.target_arch.as_bytes(),
            self.kernel_path.as_bytes(),
            self.kernel_blake3.as_bytes(),
            self.initrd_path.as_bytes(),
            self.initrd_blake3.as_bytes(),
            self.guest_bin_path.as_bytes(),
            self.guest_bin_blake3.as_bytes(),
        ];
        for field in fields {
            hasher.update(&(field.len() as u64).to_le_bytes());
            hasher.update(field);
        }
        hasher.finalize().to_hex().to_string()
    }
}

/// Reason why a manifest path failed fail-closed validation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathValidationError {
    Empty,
    TooLong,
    RelativePath,
    TrailingSlash,
    ControlByte,
    TraversalComponent,
    EmptySegment,
}

/// Validation errors for [`MantleGuestImageManifest`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MantleManifestError {
    InvalidSchema,
    NixFreeRequired,
    ForbiddenNixPath {
        field: &'static str,
    },
    InvalidPath {
        field: &'static str,
        reason: PathValidationError,
    },
    InvalidBlake3Digest {
        field: &'static str,
    },
    UnsupportedTargetArch,
}

impl fmt::Display for MantleManifestError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidSchema => {
                formatter.write_str("invalid mantle guest image manifest schema")
            }
            Self::NixFreeRequired => formatter
                .write_str("mantle guest image must set nix_free == true under zero-Nix policy"),
            Self::ForbiddenNixPath { field } => {
                write!(
                    formatter,
                    "mantle guest image field {field} references a forbidden Nix runtime/store path under the active policy"
                )
            }
            Self::InvalidPath { field, reason } => {
                write!(formatter, "invalid path for {field}: {reason:?}")
            }
            Self::InvalidBlake3Digest { field } => {
                write!(
                    formatter,
                    "invalid 64-hex lowercase BLAKE3 digest for {field}"
                )
            }
            Self::UnsupportedTargetArch => {
                formatter.write_str("unsupported target_arch in mantle guest image manifest")
            }
        }
    }
}

impl std::error::Error for MantleManifestError {}

/// Validate a [`MantleGuestImageManifest`] under the default fail-closed
/// zero-Nix policy.
pub fn validate_mantle_guest_image_manifest(
    manifest: &MantleGuestImageManifest,
) -> Result<(), MantleManifestError> {
    validate_mantle_guest_image_manifest_with_policy(manifest, MantleImagePolicy::ZeroNix)
}

/// Validate a [`MantleGuestImageManifest`] under an explicit [`MantleImagePolicy`].
pub fn validate_mantle_guest_image_manifest_with_policy(
    manifest: &MantleGuestImageManifest,
    policy: MantleImagePolicy,
) -> Result<(), MantleManifestError> {
    if manifest.schema != MANTLE_GUEST_IMAGE_SCHEMA {
        return Err(MantleManifestError::InvalidSchema);
    }
    if matches!(
        policy,
        MantleImagePolicy::ZeroNix | MantleImagePolicy::MantleNativePrefixOnly
    ) && !manifest.nix_free
    {
        return Err(MantleManifestError::NixFreeRequired);
    }
    if !SUPPORTED_TARGET_ARCHS.contains(&manifest.target_arch.as_str()) {
        return Err(MantleManifestError::UnsupportedTargetArch);
    }

    for (field, path) in [
        ("kernel_path", manifest.kernel_path.as_str()),
        ("initrd_path", manifest.initrd_path.as_str()),
        ("guest_bin_path", manifest.guest_bin_path.as_str()),
    ] {
        validate_clean_absolute_file_path(path)
            .map_err(|reason| MantleManifestError::InvalidPath { field, reason })?;
        let forbidden = match policy {
            MantleImagePolicy::ZeroNix => is_forbidden_nix_runtime_path(path),
            MantleImagePolicy::MantleNativePrefixOnly => is_any_nix_prefixed_path(path),
            MantleImagePolicy::AllowNixTransition => {
                manifest.nix_free && is_forbidden_nix_runtime_path(path)
            }
        };
        if forbidden {
            return Err(MantleManifestError::ForbiddenNixPath { field });
        }
    }

    for (field, digest) in [
        ("kernel_blake3", manifest.kernel_blake3.as_str()),
        ("initrd_blake3", manifest.initrd_blake3.as_str()),
        ("guest_bin_blake3", manifest.guest_bin_blake3.as_str()),
        (
            "closure_digest_blake3",
            manifest.closure_digest_blake3.as_str(),
        ),
    ] {
        if !is_lower_hex_64(digest) {
            return Err(MantleManifestError::InvalidBlake3Digest { field });
        }
    }

    Ok(())
}

/// Rising-Tide evidence tier taxonomy.
///
/// Lower tiers (`LoopbackUnit`, `CassetteReplay`, `HermeticLocalVm`) can never
/// substitute for `DeterministicChaosControlVm` or `FreshPhysicalHost`
/// qualification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceClass {
    DeterministicChaosControlVm,
    FreshPhysicalHost,
    HermeticLocalVm,
    CassetteReplay,
    LoopbackUnit,
}

impl EvidenceClass {
    /// Canonical snake_case identifier for this evidence class.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DeterministicChaosControlVm => "deterministic_chaos_control_vm",
            Self::FreshPhysicalHost => "fresh_physical_host",
            Self::HermeticLocalVm => "hermetic_local_vm",
            Self::CassetteReplay => "cassette_replay",
            Self::LoopbackUnit => "loopback_unit",
        }
    }

    /// Whether this class is a high-assurance qualification tier.
    pub const fn is_qualified_tier(self) -> bool {
        matches!(
            self,
            Self::DeterministicChaosControlVm | Self::FreshPhysicalHost
        )
    }

    /// Whether observed evidence of `self` is permitted to satisfy `claimed`.
    ///
    /// Rising-Tide enforces strict anti-substitution: no tier may silently
    /// impersonate another tier, and lower tiers may never satisfy
    /// `DeterministicChaosControlVm` or `FreshPhysicalHost`.
    pub const fn satisfies_qualification(self, claimed: Self) -> bool {
        matches!(
            (self, claimed),
            (
                Self::DeterministicChaosControlVm,
                Self::DeterministicChaosControlVm
            ) | (Self::FreshPhysicalHost, Self::FreshPhysicalHost)
                | (Self::HermeticLocalVm, Self::HermeticLocalVm)
                | (Self::CassetteReplay, Self::CassetteReplay)
                | (Self::LoopbackUnit, Self::LoopbackUnit)
        )
    }
}

/// Outcome recorded in a [`RisingTideEvidenceVerdict`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerdictOutcome {
    Pass,
    Fail,
    NotApplicable,
}

/// Rising-Tide evidence verdict contract (`chaoscontrol.rising-tide-verdict.v1`)
/// enforcing strict anti-substitution, explicit non-claims, KVM honesty,
/// mandatory disk-loss coverage for quorum profiles, and 64-hex cryptographic
/// provenance bindings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RisingTideEvidenceVerdict {
    pub schema: String,
    pub profile_id: FleetChaosProfileId,
    pub evidence_class: EvidenceClass,
    pub claimed_qualification: EvidenceClass,
    pub outcome: VerdictOutcome,
    pub verify_kvm: bool,
    pub single_member_disk_loss_exercised: bool,
    pub replay_capsule_blake3: String,
    pub executing_bin_blake3: String,
    pub source_rev: String,
    pub non_claims: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not_applicable_reason: Option<String>,
}

/// Validation errors returned by [`validate_rising_tide_verdict`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RisingTideVerdictError {
    InvalidSchema,
    EmptyNonClaims,
    TooManyNonClaims,
    InvalidNonClaim,
    EvidenceSubstitution {
        observed: EvidenceClass,
        claimed: EvidenceClass,
    },
    KvmRequiredForDeterministicVmPass,
    MissingSingleMemberDiskLoss,
    InvalidHex64Field {
        field: &'static str,
    },
    InvalidSourceRev,
    UnexpectedNotApplicableReason,
    InvalidNotApplicableReason,
}

impl fmt::Display for RisingTideVerdictError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidSchema => formatter.write_str("invalid rising-tide verdict schema"),
            Self::EmptyNonClaims => {
                formatter.write_str("explicit non_claims are mandatory and must not be empty")
            }
            Self::TooManyNonClaims => formatter.write_str("non_claims exceeds maximum entry count"),
            Self::InvalidNonClaim => {
                formatter.write_str("non_claims contains an empty, oversized, or control entry")
            }
            Self::EvidenceSubstitution { observed, claimed } => write!(
                formatter,
                "anti-substitution violation: observed {} cannot claim {} qualification",
                observed.as_str(),
                claimed.as_str()
            ),
            Self::KvmRequiredForDeterministicVmPass => formatter.write_str(
                "verify_kvm == false cannot claim DeterministicChaosControlVm pass; emit NotApplicable instead",
            ),
            Self::MissingSingleMemberDiskLoss => formatter.write_str(
                "chaoscontrol-fleet-quorum-v1 pass requires single_member_disk_loss_exercised == true (reboot does not satisfy disk-loss)",
            ),
            Self::InvalidHex64Field { field } => {
                write!(
                    formatter,
                    "missing or non-64-hex lowercase digest for {field}"
                )
            }
            Self::InvalidSourceRev => formatter.write_str(
                "missing or invalid source_rev (expected 40-hex Git SHA-1 or 64-hex Git SHA-256/BLAKE3 lowercase)",
            ),
            Self::UnexpectedNotApplicableReason => formatter.write_str(
                "not_applicable_reason is only valid when outcome is not_applicable",
            ),
            Self::InvalidNotApplicableReason => {
                formatter.write_str("not_applicable_reason must be non-empty and bounded")
            }
        }
    }
}

impl std::error::Error for RisingTideVerdictError {}

/// Strict Rising-Tide anti-substitution admission validator.
///
/// Enforces:
/// 1. Exact schema `"chaoscontrol.rising-tide-verdict.v1"`.
/// 2. Non-empty, bounded explicit `non_claims`.
/// 3. Strict anti-substitution between `evidence_class` and
///    `claimed_qualification` (in particular, `LoopbackUnit`,
///    `CassetteReplay`, and `HermeticLocalVm` can never claim
///    `DeterministicChaosControlVm` or `FreshPhysicalHost`).
/// 4. `verify_kvm == false` cannot claim a `DeterministicChaosControlVm` pass
///    (must emit `VerdictOutcome::NotApplicable` instead).
/// 5. Passing `FleetQuorumV1` verdicts must have
///    `single_member_disk_loss_exercised == true` (reboot does not satisfy
///    disk loss).
/// 6. Mandatory 64-hex lowercase bindings for `replay_capsule_blake3` and
///    `executing_bin_blake3`, and 40-hex (Git SHA-1) or 64-hex (Git SHA-256 /
///    BLAKE3) lowercase binding for `source_rev`.
pub fn validate_rising_tide_verdict(
    verdict: &RisingTideEvidenceVerdict,
) -> Result<(), RisingTideVerdictError> {
    if verdict.schema != RISING_TIDE_VERDICT_SCHEMA {
        return Err(RisingTideVerdictError::InvalidSchema);
    }

    if verdict.non_claims.is_empty() {
        return Err(RisingTideVerdictError::EmptyNonClaims);
    }
    if verdict.non_claims.len() > MAX_NON_CLAIMS {
        return Err(RisingTideVerdictError::TooManyNonClaims);
    }
    for non_claim in &verdict.non_claims {
        if non_claim.trim().is_empty()
            || non_claim.len() > MAX_NON_CLAIM_BYTES
            || has_forbidden_control_bytes(non_claim)
        {
            return Err(RisingTideVerdictError::InvalidNonClaim);
        }
    }

    if !verdict
        .evidence_class
        .satisfies_qualification(verdict.claimed_qualification)
    {
        return Err(RisingTideVerdictError::EvidenceSubstitution {
            observed: verdict.evidence_class,
            claimed: verdict.claimed_qualification,
        });
    }

    if !verdict.verify_kvm
        && verdict.outcome == VerdictOutcome::Pass
        && (verdict.evidence_class == EvidenceClass::DeterministicChaosControlVm
            || verdict.claimed_qualification == EvidenceClass::DeterministicChaosControlVm)
    {
        return Err(RisingTideVerdictError::KvmRequiredForDeterministicVmPass);
    }

    if verdict.profile_id.requires_single_member_disk_loss()
        && verdict.outcome == VerdictOutcome::Pass
        && !verdict.single_member_disk_loss_exercised
    {
        return Err(RisingTideVerdictError::MissingSingleMemberDiskLoss);
    }

    for (field, value) in [
        (
            "replay_capsule_blake3",
            verdict.replay_capsule_blake3.as_str(),
        ),
        (
            "executing_bin_blake3",
            verdict.executing_bin_blake3.as_str(),
        ),
    ] {
        if !is_lower_hex_64(value) {
            return Err(RisingTideVerdictError::InvalidHex64Field { field });
        }
    }

    if !is_valid_source_rev(&verdict.source_rev) {
        return Err(RisingTideVerdictError::InvalidSourceRev);
    }

    if let Some(reason) = &verdict.not_applicable_reason {
        if verdict.outcome != VerdictOutcome::NotApplicable {
            return Err(RisingTideVerdictError::UnexpectedNotApplicableReason);
        }
        if reason.trim().is_empty()
            || reason.len() > MAX_REASON_BYTES
            || has_forbidden_control_bytes(reason)
        {
            return Err(RisingTideVerdictError::InvalidNotApplicableReason);
        }
    }

    Ok(())
}

fn is_lower_hex_len(value: &str, expected_len: usize) -> bool {
    value.len() == expected_len
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
}

fn is_lower_hex_40(value: &str) -> bool {
    is_lower_hex_len(value, GIT_SHA1_HEX_LENGTH)
}

fn is_lower_hex_64(value: &str) -> bool {
    is_lower_hex_len(value, HEX_64_LENGTH)
}

fn is_valid_source_rev(value: &str) -> bool {
    is_lower_hex_40(value) || is_lower_hex_64(value)
}

fn has_forbidden_control_bytes(value: &str) -> bool {
    value
        .bytes()
        .any(|byte| byte == 0 || (byte.is_ascii_control() && byte != b'\t'))
}

fn is_any_nix_prefixed_path(path: &str) -> bool {
    path == "/nix" || path.starts_with("/nix/")
}

/// Rejects Nix daemon/DB/profile/state paths under `/nix/` (such as
/// `/nix/var/nix/...`, `/nix/var/nix/db/...`, `/nix/var/nix/daemon-socket/...`,
/// `/nix/store/.links/...`, or bare `/nix/store`), while admitting immutable
/// Mantle CA store entries materialized at `/nix/store/<hash>-<name>` via
/// `--nix-compat --store /nix/store`.
fn is_forbidden_nix_runtime_path(path: &str) -> bool {
    if !is_any_nix_prefixed_path(path) {
        return false;
    }
    let Some(store_entry) = path.strip_prefix("/nix/store/") else {
        return true;
    };
    store_entry.is_empty() || store_entry.starts_with('.')
}

fn validate_clean_absolute_file_path(value: &str) -> Result<(), PathValidationError> {
    if value.is_empty() {
        return Err(PathValidationError::Empty);
    }
    if value.len() > MAX_PATH_BYTES {
        return Err(PathValidationError::TooLong);
    }
    if value
        .bytes()
        .any(|byte| byte == 0 || byte.is_ascii_control())
    {
        return Err(PathValidationError::ControlByte);
    }
    if !value.starts_with('/') {
        return Err(PathValidationError::RelativePath);
    }
    if value.ends_with('/') {
        return Err(PathValidationError::TrailingSlash);
    }
    let remainder = &value[1..];
    for component in remainder.split('/') {
        if component.is_empty() {
            return Err(PathValidationError::EmptySegment);
        }
        if component == ".." || component == "." {
            return Err(PathValidationError::TraversalComponent);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex40(ch: char) -> String {
        std::iter::repeat_n(ch, GIT_SHA1_HEX_LENGTH).collect()
    }

    fn hex64(ch: char) -> String {
        std::iter::repeat_n(ch, HEX_64_LENGTH).collect()
    }

    fn valid_mantle_manifest() -> MantleGuestImageManifest {
        let mut manifest = MantleGuestImageManifest {
            schema: MANTLE_GUEST_IMAGE_SCHEMA.to_string(),
            kernel_path: "/var/lib/mantle/images/x86_64/vmlinux".to_string(),
            kernel_blake3: hex64('a'),
            initrd_path: "/var/lib/mantle/images/x86_64/initrd.cpio.zst".to_string(),
            initrd_blake3: hex64('b'),
            guest_bin_path: "/var/lib/mantle/images/x86_64/onixos-guest".to_string(),
            guest_bin_blake3: hex64('c'),
            target_arch: "x86_64".to_string(),
            nix_free: true,
            closure_digest_blake3: hex64('d'),
        };
        manifest.closure_digest_blake3 = manifest.compute_closure_digest();
        manifest
    }

    fn valid_verdict(profile_id: FleetChaosProfileId) -> RisingTideEvidenceVerdict {
        RisingTideEvidenceVerdict {
            schema: RISING_TIDE_VERDICT_SCHEMA.to_string(),
            profile_id,
            evidence_class: EvidenceClass::DeterministicChaosControlVm,
            claimed_qualification: EvidenceClass::DeterministicChaosControlVm,
            outcome: VerdictOutcome::Pass,
            verify_kvm: true,
            single_member_disk_loss_exercised: profile_id.requires_single_member_disk_loss(),
            replay_capsule_blake3: hex64('1'),
            executing_bin_blake3: hex64('2'),
            source_rev: hex64('3'),
            non_claims: vec![
                "Does not prove arbitrary physical hardware determinism outside the tested KVM profile."
                    .to_string(),
            ],
            not_applicable_reason: None,
        }
    }

    #[test]
    fn fleet_profile_ids_roundtrip_and_canonical_specs_validate() {
        let expected = [
            (
                FleetChaosProfileId::OnixosSwitchV1,
                "chaoscontrol-onixos-switch-v1",
            ),
            (
                FleetChaosProfileId::FleetQuorumV1,
                "chaoscontrol-fleet-quorum-v1",
            ),
            (FleetChaosProfileId::NpkgTcbV1, "chaoscontrol-npkg-tcb-v1"),
        ];

        assert_eq!(FleetChaosProfileId::ALL.len(), 3);
        for (profile, wire) in expected {
            assert_eq!(profile.as_str(), wire);
            assert_eq!(profile.to_string(), wire);
            assert_eq!(
                FleetChaosProfileId::from_str(wire).expect("parse profile"),
                profile
            );
            let encoded = serde_json::to_string(&profile).expect("serialize profile id");
            assert_eq!(encoded, format!("\"{wire}\""));
            let decoded: FleetChaosProfileId =
                serde_json::from_str(&encoded).expect("deserialize profile id");
            assert_eq!(decoded, profile);

            let spec = profile.canonical_spec();
            validate_fleet_profile_spec(&spec).expect("canonical spec must validate");
            let spec_json = serde_json::to_string(&spec).expect("serialize spec");
            let spec_roundtrip: FleetChaosProfileSpec =
                serde_json::from_str(&spec_json).expect("deserialize spec");
            assert_eq!(spec_roundtrip, spec);
        }
    }

    #[test]
    fn onixos_switch_spec_enforces_anti_lockout_and_fault_classes() {
        let mut bad_rescue = FleetChaosProfileId::OnixosSwitchV1.canonical_spec();
        bad_rescue.anti_lockout_rescue_binary = Some("/nix/store/abc-rescue".to_string());
        assert_eq!(
            validate_fleet_profile_spec(&bad_rescue),
            Err(FleetProfileError::InvalidAntiLockoutContract)
        );

        let mut bad_proto = FleetChaosProfileId::OnixosSwitchV1.canonical_spec();
        bad_proto.anti_lockout_protocol = Some("/onix/rescue/0".to_string());
        assert_eq!(
            validate_fleet_profile_spec(&bad_proto),
            Err(FleetProfileError::InvalidAntiLockoutContract)
        );

        let mut missing_fault = FleetChaosProfileId::OnixosSwitchV1.canonical_spec();
        missing_fault
            .required_fault_classes
            .retain(|fault| *fault != FleetFaultClass::DiskFlushReordering);
        assert_eq!(
            validate_fleet_profile_spec(&missing_fault),
            Err(FleetProfileError::MissingRequiredFaultClass {
                fault: FleetFaultClass::DiskFlushReordering
            })
        );
    }

    #[test]
    fn fleet_quorum_spec_distinguishes_disk_loss_from_reboot() {
        let mut reboot_only = FleetChaosProfileId::FleetQuorumV1.canonical_spec();
        reboot_only
            .required_fault_classes
            .retain(|fault| *fault != FleetFaultClass::SingleMemberDiskLoss);
        reboot_only
            .required_fault_classes
            .push(FleetFaultClass::MemberReboot);
        assert_eq!(
            validate_fleet_profile_spec(&reboot_only),
            Err(FleetProfileError::MissingRequiredFaultClass {
                fault: FleetFaultClass::SingleMemberDiskLoss
            })
        );

        let mut wrong_vm_count = FleetChaosProfileId::FleetQuorumV1.canonical_spec();
        wrong_vm_count.vm_count = 1;
        assert_eq!(
            validate_fleet_profile_spec(&wrong_vm_count),
            Err(FleetProfileError::InvalidVmCount {
                expected: 3,
                actual: 1
            })
        );

        let mut missing_role = FleetChaosProfileId::FleetQuorumV1.canonical_spec();
        missing_role
            .cohort_roles
            .retain(|role| role != "onixos-rescue-iroh");
        assert_eq!(
            validate_fleet_profile_spec(&missing_role),
            Err(FleetProfileError::MissingRequiredCohortRole {
                role: "onixos-rescue-iroh"
            })
        );
    }

    #[test]
    fn npkg_tcb_spec_requires_all_four_targets_and_both_tamper_faults() {
        let mut missing_target = FleetChaosProfileId::NpkgTcbV1.canonical_spec();
        missing_target
            .tamper_targets
            .retain(|target| *target != TcbTamperTarget::FleetTcbPinsJson);
        assert_eq!(
            validate_fleet_profile_spec(&missing_target),
            Err(FleetProfileError::MissingRequiredTamperTarget {
                target: TcbTamperTarget::FleetTcbPinsJson
            })
        );

        let mut missing_wire = FleetChaosProfileId::NpkgTcbV1.canonical_spec();
        missing_wire
            .required_fault_classes
            .retain(|fault| *fault != FleetFaultClass::SingleBitTamperWire);
        assert_eq!(
            validate_fleet_profile_spec(&missing_wire),
            Err(FleetProfileError::MissingRequiredFaultClass {
                fault: FleetFaultClass::SingleBitTamperWire
            })
        );
    }

    #[test]
    fn cohort_roles_reject_blank_control_and_duplicate_entries_distinctly() {
        let mut blank_role = FleetChaosProfileId::OnixosSwitchV1.canonical_spec();
        blank_role.cohort_roles = vec!["   ".to_string()];
        assert_eq!(
            validate_fleet_profile_spec(&blank_role),
            Err(FleetProfileError::InvalidCohortRole)
        );

        let mut control_role = FleetChaosProfileId::OnixosSwitchV1.canonical_spec();
        control_role.cohort_roles = vec!["onixos\nhost".to_string()];
        assert_eq!(
            validate_fleet_profile_spec(&control_role),
            Err(FleetProfileError::InvalidCohortRole)
        );

        let mut dup_role = FleetChaosProfileId::OnixosSwitchV1.canonical_spec();
        dup_role.cohort_roles.push("onixos-host".to_string());
        assert_eq!(
            validate_fleet_profile_spec(&dup_role),
            Err(FleetProfileError::DuplicateCohortRole)
        );
    }

    #[test]
    fn mantle_guest_image_manifest_validates_zero_nix_and_rejects_violations() {
        let valid = valid_mantle_manifest();
        valid.validate().expect("valid zero-Nix manifest");

        // Zero-Nix OnixOS Mantle `--nix-compat --store /nix/store` and `/mantle/store/`
        // paths are admitted under ZeroNix when nix_free == true.
        let mut nix_compat_mantle = valid_mantle_manifest();
        nix_compat_mantle.kernel_path =
            "/nix/store/8ki40sdb3cb8zyg7zsvjlmybgir46z6b-chaoscontrol-vmlinux".to_string();
        nix_compat_mantle.initrd_path =
            "/mantle/store/d6vq1pg2m33sgz3w3ycysnwkvf7ghn2n-initrd/initrd.cpio.zst".to_string();
        nix_compat_mantle.guest_bin_path = "/var/lib/mantle/images/x86_64/onixos-guest".to_string();
        validate_mantle_guest_image_manifest(&nix_compat_mantle)
            .expect("zero-Nix Mantle --nix-compat /nix/store CA path must admit");

        // Stricter native-only mode rejects /nix/store paths while admitting /mantle/store.
        assert_eq!(
            validate_mantle_guest_image_manifest_with_policy(
                &nix_compat_mantle,
                MantleImagePolicy::MantleNativePrefixOnly,
            ),
            Err(MantleManifestError::ForbiddenNixPath {
                field: "kernel_path"
            })
        );
        validate_mantle_guest_image_manifest_with_policy(
            &valid,
            MantleImagePolicy::MantleNativePrefixOnly,
        )
        .expect("native-only policy admits /var/lib/mantle paths");

        let mut not_nix_free = valid_mantle_manifest();
        not_nix_free.nix_free = false;
        assert_eq!(
            validate_mantle_guest_image_manifest(&not_nix_free),
            Err(MantleManifestError::NixFreeRequired)
        );
        assert_eq!(
            validate_mantle_guest_image_manifest_with_policy(
                &not_nix_free,
                MantleImagePolicy::MantleNativePrefixOnly,
            ),
            Err(MantleManifestError::NixFreeRequired)
        );
        validate_mantle_guest_image_manifest_with_policy(
            &not_nix_free,
            MantleImagePolicy::AllowNixTransition,
        )
        .expect("explicit transition policy allows nix_free=false");

        // Nix daemon, DB, profile, and internal store paths are rejected under ZeroNix.
        for forbidden_path in [
            "/nix/var/nix/profiles/system/kernel",
            "/nix/var/nix/db/db.sqlite",
            "/nix/var/nix/daemon-socket/socket",
            "/nix/store/.links/deadbeef",
            "/nix/store",
        ] {
            let mut bad_nix_runtime = valid_mantle_manifest();
            bad_nix_runtime.kernel_path = forbidden_path.to_string();
            assert_eq!(
                validate_mantle_guest_image_manifest(&bad_nix_runtime),
                Err(MantleManifestError::ForbiddenNixPath {
                    field: "kernel_path"
                })
            );
        }

        let mut relative_path = valid_mantle_manifest();
        relative_path.initrd_path = "images/initrd.cpio.zst".to_string();
        assert_eq!(
            validate_mantle_guest_image_manifest(&relative_path),
            Err(MantleManifestError::InvalidPath {
                field: "initrd_path",
                reason: PathValidationError::RelativePath
            })
        );

        let mut traversal_path = valid_mantle_manifest();
        traversal_path.guest_bin_path = "/var/lib/mantle/../etc/shadow".to_string();
        assert_eq!(
            validate_mantle_guest_image_manifest(&traversal_path),
            Err(MantleManifestError::InvalidPath {
                field: "guest_bin_path",
                reason: PathValidationError::TraversalComponent
            })
        );

        let mut bad_digest = valid_mantle_manifest();
        bad_digest.kernel_blake3 = "deadbeef".to_string();
        assert_eq!(
            validate_mantle_guest_image_manifest(&bad_digest),
            Err(MantleManifestError::InvalidBlake3Digest {
                field: "kernel_blake3"
            })
        );

        let mut uppercase_digest = valid_mantle_manifest();
        uppercase_digest.closure_digest_blake3 = hex64('A');
        assert_eq!(
            validate_mantle_guest_image_manifest(&uppercase_digest),
            Err(MantleManifestError::InvalidBlake3Digest {
                field: "closure_digest_blake3"
            })
        );

        let mut bad_schema = valid_mantle_manifest();
        bad_schema.schema = "chaoscontrol.mantle-guest-image.v2".to_string();
        assert_eq!(
            validate_mantle_guest_image_manifest(&bad_schema),
            Err(MantleManifestError::InvalidSchema)
        );
    }

    #[test]
    fn rising_tide_valid_verdicts_admit_all_profiles_and_honest_not_applicable() {
        for profile in FleetChaosProfileId::ALL {
            let verdict = valid_verdict(profile);
            validate_rising_tide_verdict(&verdict).expect("valid KVM pass must admit");
        }

        let mut honest_na = valid_verdict(FleetChaosProfileId::FleetQuorumV1);
        honest_na.verify_kvm = false;
        honest_na.outcome = VerdictOutcome::NotApplicable;
        honest_na.single_member_disk_loss_exercised = false;
        honest_na.not_applicable_reason = Some("/dev/kvm unavailable on CI runner".to_string());
        validate_rising_tide_verdict(&honest_na)
            .expect("verify_kvm=false with NotApplicable is honest and must admit");
    }

    #[test]
    fn rising_tide_rejects_empty_non_claims() {
        let mut verdict = valid_verdict(FleetChaosProfileId::OnixosSwitchV1);
        verdict.non_claims.clear();
        assert_eq!(
            validate_rising_tide_verdict(&verdict),
            Err(RisingTideVerdictError::EmptyNonClaims)
        );

        let mut blank = valid_verdict(FleetChaosProfileId::OnixosSwitchV1);
        blank.non_claims = vec!["   ".to_string()];
        assert_eq!(
            validate_rising_tide_verdict(&blank),
            Err(RisingTideVerdictError::InvalidNonClaim)
        );
    }

    #[test]
    fn rising_tide_rejects_verify_kvm_false_claiming_deterministic_vm_pass() {
        let mut verdict = valid_verdict(FleetChaosProfileId::OnixosSwitchV1);
        verdict.verify_kvm = false;
        verdict.outcome = VerdictOutcome::Pass;
        assert_eq!(
            validate_rising_tide_verdict(&verdict),
            Err(RisingTideVerdictError::KvmRequiredForDeterministicVmPass)
        );
    }

    #[test]
    fn rising_tide_rejects_lower_tier_evidence_substitution() {
        let lower_tiers = [
            EvidenceClass::LoopbackUnit,
            EvidenceClass::CassetteReplay,
            EvidenceClass::HermeticLocalVm,
        ];
        let qualified_tiers = [
            EvidenceClass::DeterministicChaosControlVm,
            EvidenceClass::FreshPhysicalHost,
        ];

        for observed in lower_tiers {
            for claimed in qualified_tiers {
                let mut verdict = valid_verdict(FleetChaosProfileId::NpkgTcbV1);
                verdict.evidence_class = observed;
                verdict.claimed_qualification = claimed;
                assert_eq!(
                    validate_rising_tide_verdict(&verdict),
                    Err(RisingTideVerdictError::EvidenceSubstitution { observed, claimed })
                );
            }
        }

        let mut cross_tier = valid_verdict(FleetChaosProfileId::OnixosSwitchV1);
        cross_tier.evidence_class = EvidenceClass::DeterministicChaosControlVm;
        cross_tier.claimed_qualification = EvidenceClass::FreshPhysicalHost;
        assert_eq!(
            validate_rising_tide_verdict(&cross_tier),
            Err(RisingTideVerdictError::EvidenceSubstitution {
                observed: EvidenceClass::DeterministicChaosControlVm,
                claimed: EvidenceClass::FreshPhysicalHost,
            })
        );
    }

    #[test]
    fn rising_tide_rejects_fleet_quorum_pass_without_single_member_disk_loss() {
        let mut verdict = valid_verdict(FleetChaosProfileId::FleetQuorumV1);
        verdict.single_member_disk_loss_exercised = false;
        assert_eq!(
            validate_rising_tide_verdict(&verdict),
            Err(RisingTideVerdictError::MissingSingleMemberDiskLoss)
        );
    }

    #[test]
    fn rising_tide_rejects_missing_or_malformed_provenance_fields_and_admits_git_sha1() {
        let mut sha1_verdict = valid_verdict(FleetChaosProfileId::OnixosSwitchV1);
        sha1_verdict.source_rev = hex40('d');
        validate_rising_tide_verdict(&sha1_verdict)
            .expect("40-lower-hex Git SHA-1 source_rev must admit");

        let bad_hex64_values = [
            "",
            "deadbeef",
            &"a".repeat(40),
            &"g".repeat(64),
            &"A".repeat(64),
            &"a".repeat(63),
        ];

        for field in ["replay_capsule_blake3", "executing_bin_blake3"] {
            for bad in bad_hex64_values {
                let mut verdict = valid_verdict(FleetChaosProfileId::OnixosSwitchV1);
                match field {
                    "replay_capsule_blake3" => verdict.replay_capsule_blake3 = bad.to_string(),
                    "executing_bin_blake3" => verdict.executing_bin_blake3 = bad.to_string(),
                    _ => unreachable!(),
                }
                assert_eq!(
                    validate_rising_tide_verdict(&verdict),
                    Err(RisingTideVerdictError::InvalidHex64Field { field })
                );
            }
        }

        let bad_source_revs = [
            "",
            "deadbeef",
            &"a".repeat(39),
            &"a".repeat(41),
            &"A".repeat(40),
            &"g".repeat(40),
            &"g".repeat(64),
            &"A".repeat(64),
            &"a".repeat(63),
        ];
        for bad in bad_source_revs {
            let mut verdict = valid_verdict(FleetChaosProfileId::OnixosSwitchV1);
            verdict.source_rev = bad.to_string();
            assert_eq!(
                validate_rising_tide_verdict(&verdict),
                Err(RisingTideVerdictError::InvalidSourceRev)
            );
        }
    }

    #[test]
    fn deny_unknown_fields_rejects_injected_json_keys() {
        let mut spec_value =
            serde_json::to_value(FleetChaosProfileId::OnixosSwitchV1.canonical_spec())
                .expect("spec to value");
        spec_value
            .as_object_mut()
            .expect("spec object")
            .insert("injected".to_string(), serde_json::json!(true));
        assert!(serde_json::from_value::<FleetChaosProfileSpec>(spec_value).is_err());

        let mut manifest_value =
            serde_json::to_value(valid_mantle_manifest()).expect("manifest to value");
        manifest_value
            .as_object_mut()
            .expect("manifest object")
            .insert("extra_nix_hook".to_string(), serde_json::json!("bad"));
        assert!(serde_json::from_value::<MantleGuestImageManifest>(manifest_value).is_err());

        let mut verdict_value =
            serde_json::to_value(valid_verdict(FleetChaosProfileId::FleetQuorumV1))
                .expect("verdict to value");
        verdict_value
            .as_object_mut()
            .expect("verdict object")
            .insert("bypass_gate".to_string(), serde_json::json!(true));
        assert!(serde_json::from_value::<RisingTideEvidenceVerdict>(verdict_value).is_err());
    }
}
