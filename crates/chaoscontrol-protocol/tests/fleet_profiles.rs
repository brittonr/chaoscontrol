#![cfg(feature = "std")]

use chaoscontrol_protocol::fleet_profiles::{
    validate_fleet_profile_spec, validate_mantle_guest_image_manifest,
    validate_mantle_guest_image_manifest_with_policy, validate_rising_tide_verdict, EvidenceClass,
    FleetChaosProfileId, FleetChaosProfileSpec, FleetFaultClass, FleetProfileError,
    MantleGuestImageManifest, MantleImagePolicy, MantleManifestError, PathValidationError,
    RisingTideEvidenceVerdict, RisingTideVerdictError, TcbTamperTarget, VerdictOutcome,
    FLEET_PROFILE_SPEC_SCHEMA, HEX_64_LENGTH, MANTLE_GUEST_IMAGE_SCHEMA, MAX_NON_CLAIMS,
    ONIXOS_RESCUE_BINARY_PATH, ONIXOS_RESCUE_PROTOCOL, RISING_TIDE_VERDICT_SCHEMA,
};
use std::str::FromStr;

fn hex64(ch: char) -> String {
    std::iter::repeat_n(ch, HEX_64_LENGTH).collect()
}

fn sample_manifest() -> MantleGuestImageManifest {
    let mut manifest = MantleGuestImageManifest {
        schema: MANTLE_GUEST_IMAGE_SCHEMA.to_string(),
        kernel_path: "/opt/mantle/guests/vmlinux".to_string(),
        kernel_blake3: hex64('0'),
        initrd_path: "/opt/mantle/guests/initrd.cpio.zst".to_string(),
        initrd_blake3: hex64('1'),
        guest_bin_path: "/opt/mantle/guests/fleet-guest".to_string(),
        guest_bin_blake3: hex64('2'),
        target_arch: "x86_64".to_string(),
        nix_free: true,
        closure_digest_blake3: hex64('3'),
    };
    manifest.closure_digest_blake3 = manifest.compute_closure_digest();
    manifest
}

fn sample_verdict(profile_id: FleetChaosProfileId) -> RisingTideEvidenceVerdict {
    RisingTideEvidenceVerdict {
        schema: RISING_TIDE_VERDICT_SCHEMA.to_string(),
        profile_id,
        evidence_class: EvidenceClass::DeterministicChaosControlVm,
        claimed_qualification: EvidenceClass::DeterministicChaosControlVm,
        outcome: VerdictOutcome::Pass,
        verify_kvm: true,
        single_member_disk_loss_exercised: profile_id.requires_single_member_disk_loss(),
        replay_capsule_blake3: hex64('a'),
        executing_bin_blake3: hex64('b'),
        source_rev: hex64('c'),
        non_claims: vec![
            "Bounded to the exact replay capsule, guest image, and schedule; not universal hardware determinism."
                .to_string(),
        ],
        not_applicable_reason: None,
    }
}

#[test]
fn all_three_fleet_profiles_expose_expected_wire_ids_and_specs() {
    let onixos = FleetChaosProfileId::OnixosSwitchV1.canonical_spec();
    assert_eq!(onixos.schema, FLEET_PROFILE_SPEC_SCHEMA);
    assert_eq!(onixos.profile_id.as_str(), "chaoscontrol-onixos-switch-v1");
    assert_eq!(onixos.vm_count, 1);
    assert_eq!(onixos.vcpus_per_vm, 1);
    assert_eq!(
        onixos.anti_lockout_rescue_binary.as_deref(),
        Some(ONIXOS_RESCUE_BINARY_PATH)
    );
    assert_eq!(
        onixos.anti_lockout_protocol.as_deref(),
        Some(ONIXOS_RESCUE_PROTOCOL)
    );
    assert!(onixos
        .required_fault_classes
        .contains(&FleetFaultClass::MidSwitchPowerCut));
    assert!(onixos
        .required_fault_classes
        .contains(&FleetFaultClass::DiskFlushReordering));
    assert!(onixos
        .required_fault_classes
        .contains(&FleetFaultClass::NixStoreCorruption));
    validate_fleet_profile_spec(&onixos).expect("onixos spec validates");

    let quorum = FleetChaosProfileId::FleetQuorumV1.canonical_spec();
    assert_eq!(quorum.profile_id.as_str(), "chaoscontrol-fleet-quorum-v1");
    assert_eq!(quorum.vm_count, 3);
    assert_eq!(quorum.vcpus_per_vm, 1);
    assert!(quorum.requires_single_member_disk_loss);
    assert!(quorum.cohort_roles.iter().any(|r| r == "aspen"));
    assert!(quorum.cohort_roles.iter().any(|r| r == "kiln"));
    assert!(quorum.cohort_roles.iter().any(|r| r == "mantle"));
    assert!(quorum
        .cohort_roles
        .iter()
        .any(|r| r == "onixos-rescue-iroh"));
    assert!(quorum
        .required_fault_classes
        .contains(&FleetFaultClass::SingleMemberDiskLoss));
    validate_fleet_profile_spec(&quorum).expect("quorum spec validates");

    let tcb = FleetChaosProfileId::NpkgTcbV1.canonical_spec();
    assert_eq!(tcb.profile_id.as_str(), "chaoscontrol-npkg-tcb-v1");
    assert_eq!(tcb.vm_count, 1);
    assert_eq!(tcb.vcpus_per_vm, 1);
    assert_eq!(tcb.tamper_targets.len(), 4);
    for target in TcbTamperTarget::ALL {
        assert!(tcb.tamper_targets.contains(&target));
    }
    validate_fleet_profile_spec(&tcb).expect("npkg tcb spec validates");

    assert_eq!(
        FleetChaosProfileId::from_str("chaoscontrol-three-guest-raft-v1"),
        Err(FleetProfileError::UnknownProfileId)
    );
}

#[test]
fn profile_spec_rejects_multi_vcpu_and_duplicate_entries() {
    let mut multi_vcpu = FleetChaosProfileId::OnixosSwitchV1.canonical_spec();
    multi_vcpu.vcpus_per_vm = 2;
    assert_eq!(
        validate_fleet_profile_spec(&multi_vcpu),
        Err(FleetProfileError::DeterministicSingleVcpuRequired { actual: 2 })
    );

    let mut dup_fault = FleetChaosProfileId::NpkgTcbV1.canonical_spec();
    dup_fault
        .required_fault_classes
        .push(FleetFaultClass::SingleBitTamperDisk);
    assert_eq!(
        validate_fleet_profile_spec(&dup_fault),
        Err(FleetProfileError::DuplicateFaultClass)
    );

    let mut dup_target = FleetChaosProfileId::NpkgTcbV1.canonical_spec();
    dup_target.tamper_targets.push(TcbTamperTarget::Nfat);
    assert_eq!(
        validate_fleet_profile_spec(&dup_target),
        Err(FleetProfileError::DuplicateTamperTarget)
    );

    let mut bad_disk_loss_flag = FleetChaosProfileId::FleetQuorumV1.canonical_spec();
    bad_disk_loss_flag.requires_single_member_disk_loss = false;
    assert_eq!(
        validate_fleet_profile_spec(&bad_disk_loss_flag),
        Err(FleetProfileError::DiskLossRequirementMismatch)
    );

    let mut blank_role = FleetChaosProfileId::OnixosSwitchV1.canonical_spec();
    blank_role.cohort_roles = vec!["\t  ".to_string()];
    assert_eq!(
        validate_fleet_profile_spec(&blank_role),
        Err(FleetProfileError::InvalidCohortRole)
    );

    let mut ctrl_role = FleetChaosProfileId::OnixosSwitchV1.canonical_spec();
    ctrl_role.cohort_roles = vec!["onixos\0host".to_string()];
    assert_eq!(
        validate_fleet_profile_spec(&ctrl_role),
        Err(FleetProfileError::InvalidCohortRole)
    );
}

#[test]
fn mantle_manifest_negative_controls_cover_all_path_digest_and_nix_free_failures() {
    let valid = sample_manifest();
    validate_mantle_guest_image_manifest(&valid).expect("valid manifest admits");
    let json = serde_json::to_string(&valid).expect("serialize manifest");
    let decoded: MantleGuestImageManifest =
        serde_json::from_str(&json).expect("deserialize manifest");
    assert_eq!(decoded, valid);

    // Relative path
    for field in ["kernel_path", "initrd_path", "guest_bin_path"] {
        let mut m = sample_manifest();
        match field {
            "kernel_path" => m.kernel_path = "vmlinux".to_string(),
            "initrd_path" => m.initrd_path = "./initrd".to_string(),
            "guest_bin_path" => m.guest_bin_path = "bin/guest".to_string(),
            _ => unreachable!(),
        }
        assert_eq!(
            validate_mantle_guest_image_manifest(&m),
            Err(MantleManifestError::InvalidPath {
                field,
                reason: PathValidationError::RelativePath
            })
        );
    }

    // Traversal `..` and `.` and empty segment `//` and trailing `/` and NUL
    let path_cases = [
        (
            "/opt/mantle/../../etc/passwd",
            PathValidationError::TraversalComponent,
        ),
        (
            "/opt/mantle/./vmlinux",
            PathValidationError::TraversalComponent,
        ),
        ("/opt//mantle/vmlinux", PathValidationError::EmptySegment),
        ("/opt/mantle/", PathValidationError::TrailingSlash),
        ("/opt/mantle/\0vmlinux", PathValidationError::ControlByte),
        ("", PathValidationError::Empty),
    ];
    for (bad_path, expected_reason) in path_cases {
        let mut m = sample_manifest();
        m.kernel_path = bad_path.to_string();
        assert_eq!(
            validate_mantle_guest_image_manifest(&m),
            Err(MantleManifestError::InvalidPath {
                field: "kernel_path",
                reason: expected_reason
            })
        );
    }

    // Non-64-hex digests on all 4 digest fields
    for field in [
        "kernel_blake3",
        "initrd_blake3",
        "guest_bin_blake3",
        "closure_digest_blake3",
    ] {
        let mut m = sample_manifest();
        let bad = format!("b3:{}", hex64('a'));
        match field {
            "kernel_blake3" => m.kernel_blake3 = bad,
            "initrd_blake3" => m.initrd_blake3 = bad,
            "guest_bin_blake3" => m.guest_bin_blake3 = bad,
            "closure_digest_blake3" => m.closure_digest_blake3 = bad,
            _ => unreachable!(),
        }
        assert_eq!(
            validate_mantle_guest_image_manifest(&m),
            Err(MantleManifestError::InvalidBlake3Digest { field })
        );
    }

    // Zero-Nix enforcement: admits Mantle `--nix-compat --store /nix/store` and `/mantle/store`
    // while rejecting `nix_free == false` and Nix daemon/DB/profile runtime paths.
    let mut nix_compat_manifest = sample_manifest();
    nix_compat_manifest.kernel_path =
        "/nix/store/8ki40sdb3cb8zyg7zsvjlmybgir46z6b-chaoscontrol-vmlinux".to_string();
    nix_compat_manifest.initrd_path =
        "/mantle/store/d6vq1pg2m33sgz3w3ycysnwkvf7ghn2n-initrd/initrd.cpio.zst".to_string();
    nix_compat_manifest.guest_bin_path = "/nix/store/00000-guest/bin/guest".to_string();
    validate_mantle_guest_image_manifest(&nix_compat_manifest)
        .expect("ZeroNix admits immutable Mantle --nix-compat /nix/store CA paths");
    assert_eq!(
        validate_mantle_guest_image_manifest_with_policy(
            &nix_compat_manifest,
            MantleImagePolicy::MantleNativePrefixOnly,
        ),
        Err(MantleManifestError::ForbiddenNixPath {
            field: "kernel_path"
        })
    );

    let mut non_zero_nix = sample_manifest();
    non_zero_nix.nix_free = false;
    assert_eq!(
        validate_mantle_guest_image_manifest(&non_zero_nix),
        Err(MantleManifestError::NixFreeRequired)
    );
    validate_mantle_guest_image_manifest_with_policy(
        &non_zero_nix,
        MantleImagePolicy::AllowNixTransition,
    )
    .expect("transition policy admits nix_free=false");

    for forbidden_nix_runtime in [
        "/nix/var/nix/daemon-socket/socket",
        "/nix/var/nix/db/db.sqlite",
        "/nix/var/nix/profiles/default/bin/guest",
        "/nix/store/.links/abc123",
    ] {
        let mut forbidden = sample_manifest();
        forbidden.guest_bin_path = forbidden_nix_runtime.to_string();
        assert_eq!(
            validate_mantle_guest_image_manifest(&forbidden),
            Err(MantleManifestError::ForbiddenNixPath {
                field: "guest_bin_path"
            })
        );
    }

    // Unsupported target architecture
    let mut bad_arch = sample_manifest();
    bad_arch.target_arch = "wasm32".to_string();
    assert_eq!(
        validate_mantle_guest_image_manifest(&bad_arch),
        Err(MantleManifestError::UnsupportedTargetArch)
    );
}

#[test]
fn rising_tide_anti_substitution_negative_controls() {
    // 1. FreshPhysicalHost admitted only when observed == FreshPhysicalHost
    let mut physical = sample_verdict(FleetChaosProfileId::OnixosSwitchV1);
    physical.evidence_class = EvidenceClass::FreshPhysicalHost;
    physical.claimed_qualification = EvidenceClass::FreshPhysicalHost;
    physical.verify_kvm = false;
    validate_rising_tide_verdict(&physical)
        .expect("fresh physical host pass does not require verify_kvm");

    // 2. LoopbackUnit / CassetteReplay / HermeticLocalVm cannot claim KVM or physical host
    for observed in [
        EvidenceClass::LoopbackUnit,
        EvidenceClass::CassetteReplay,
        EvidenceClass::HermeticLocalVm,
    ] {
        for claimed in [
            EvidenceClass::DeterministicChaosControlVm,
            EvidenceClass::FreshPhysicalHost,
        ] {
            let mut substituted = sample_verdict(FleetChaosProfileId::FleetQuorumV1);
            substituted.evidence_class = observed;
            substituted.claimed_qualification = claimed;
            assert_eq!(
                validate_rising_tide_verdict(&substituted),
                Err(RisingTideVerdictError::EvidenceSubstitution { observed, claimed })
            );
        }
    }

    // 3. verify_kvm=false cannot claim DeterministicChaosControlVm Pass, must use NotApplicable
    let mut forged_kvm_pass = sample_verdict(FleetChaosProfileId::NpkgTcbV1);
    forged_kvm_pass.verify_kvm = false;
    forged_kvm_pass.outcome = VerdictOutcome::Pass;
    assert_eq!(
        validate_rising_tide_verdict(&forged_kvm_pass),
        Err(RisingTideVerdictError::KvmRequiredForDeterministicVmPass)
    );

    let mut honest_na = forged_kvm_pass;
    honest_na.outcome = VerdictOutcome::NotApplicable;
    honest_na.not_applicable_reason = Some("KVM disabled on non-KVM host".to_string());
    validate_rising_tide_verdict(&honest_na).expect("honest NotApplicable admits");

    // 4. Unexpected not_applicable_reason on Pass is rejected
    let mut bad_reason = sample_verdict(FleetChaosProfileId::OnixosSwitchV1);
    bad_reason.not_applicable_reason = Some("should not be set on pass".to_string());
    assert_eq!(
        validate_rising_tide_verdict(&bad_reason),
        Err(RisingTideVerdictError::UnexpectedNotApplicableReason)
    );

    // 5. Missing single_member_disk_loss_exercised on FleetQuorumV1 Pass is rejected
    let mut reboot_only_quorum = sample_verdict(FleetChaosProfileId::FleetQuorumV1);
    reboot_only_quorum.single_member_disk_loss_exercised = false;
    assert_eq!(
        validate_rising_tide_verdict(&reboot_only_quorum),
        Err(RisingTideVerdictError::MissingSingleMemberDiskLoss)
    );

    // 6. Too many non_claims rejected
    let mut bloated = sample_verdict(FleetChaosProfileId::OnixosSwitchV1);
    bloated.non_claims = (0..=MAX_NON_CLAIMS)
        .map(|i| format!("non-claim #{i}"))
        .collect();
    assert_eq!(
        validate_rising_tide_verdict(&bloated),
        Err(RisingTideVerdictError::TooManyNonClaims)
    );

    // 7. 40-lower-hex Git SHA-1 source_rev is admitted; malformed revisions fail closed
    let mut git_sha1 = sample_verdict(FleetChaosProfileId::OnixosSwitchV1);
    git_sha1.source_rev = "d8d4851f0123456789abcdef0123456789abcdef".to_string();
    validate_rising_tide_verdict(&git_sha1).expect("40-hex Git SHA-1 source_rev admits");

    let mut bad_rev = sample_verdict(FleetChaosProfileId::OnixosSwitchV1);
    bad_rev.source_rev = "d8d4851f".to_string();
    assert_eq!(
        validate_rising_tide_verdict(&bad_rev),
        Err(RisingTideVerdictError::InvalidSourceRev)
    );
}

#[test]
fn json_unknown_fields_and_missing_required_fields_fail_closed() {
    let manifest_with_unknown = serde_json::json!({
        "schema": MANTLE_GUEST_IMAGE_SCHEMA,
        "kernel_path": "/opt/mantle/vmlinux",
        "kernel_blake3": hex64('a'),
        "initrd_path": "/opt/mantle/initrd",
        "initrd_blake3": hex64('b'),
        "guest_bin_path": "/opt/mantle/guest",
        "guest_bin_blake3": hex64('c'),
        "target_arch": "x86_64",
        "nix_free": true,
        "closure_digest_blake3": hex64('d'),
        "unknown_field": 1
    });
    assert!(serde_json::from_value::<MantleGuestImageManifest>(manifest_with_unknown).is_err());

    let verdict_with_unknown = serde_json::json!({
        "schema": RISING_TIDE_VERDICT_SCHEMA,
        "profile_id": "chaoscontrol-onixos-switch-v1",
        "evidence_class": "deterministic_chaos_control_vm",
        "claimed_qualification": "deterministic_chaos_control_vm",
        "outcome": "pass",
        "verify_kvm": true,
        "single_member_disk_loss_exercised": false,
        "replay_capsule_blake3": hex64('1'),
        "executing_bin_blake3": hex64('2'),
        "source_rev": hex64('3'),
        "non_claims": ["bounded"],
        "unexpected": "reject"
    });
    assert!(serde_json::from_value::<RisingTideEvidenceVerdict>(verdict_with_unknown).is_err());

    let spec_with_unknown = serde_json::json!({
        "schema": FLEET_PROFILE_SPEC_SCHEMA,
        "profile_id": "chaoscontrol-npkg-tcb-v1",
        "vm_count": 1,
        "vcpus_per_vm": 1,
        "cohort_roles": ["npkg-tcb-verifier"],
        "required_fault_classes": ["single-bit-tamper-disk", "single-bit-tamper-wire"],
        "tamper_targets": ["NFAT", "NPTB", "NLD1", "fleet-tcb-pins.json"],
        "required_assertions": ["onix-verify-tcb-fail-closed-on-1-bit-tamper"],
        "requires_single_member_disk_loss": false,
        "shadow_flag": true
    });
    assert!(serde_json::from_value::<FleetChaosProfileSpec>(spec_with_unknown).is_err());
}
