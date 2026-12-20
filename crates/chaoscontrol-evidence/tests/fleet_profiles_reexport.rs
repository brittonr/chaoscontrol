use chaoscontrol_evidence::{
    fleet_profiles, validate_fleet_profile_spec, validate_mantle_guest_image_manifest,
    validate_rising_tide_verdict, FleetChaosProfileId, MantleGuestImageManifest,
    RisingTideEvidenceClass, RisingTideEvidenceVerdict, RisingTideVerdictError, VerdictOutcome,
    MANTLE_GUEST_IMAGE_SCHEMA, RISING_TIDE_VERDICT_SCHEMA,
};

fn hex64(ch: char) -> String {
    std::iter::repeat_n(ch, fleet_profiles::HEX_64_LENGTH).collect()
}

#[test]
fn chaoscontrol_evidence_reexports_fleet_profiles_and_rising_tide_boundary() {
    for profile in FleetChaosProfileId::ALL {
        let spec = profile.canonical_spec();
        validate_fleet_profile_spec(&spec).expect("canonical spec validates via evidence reexport");
    }

    let manifest = MantleGuestImageManifest {
        schema: MANTLE_GUEST_IMAGE_SCHEMA.to_string(),
        kernel_path: "/var/lib/mantle/vmlinux".to_string(),
        kernel_blake3: hex64('a'),
        initrd_path: "/var/lib/mantle/initrd.cpio.zst".to_string(),
        initrd_blake3: hex64('b'),
        guest_bin_path: "/var/lib/mantle/guest".to_string(),
        guest_bin_blake3: hex64('c'),
        target_arch: "x86_64".to_string(),
        nix_free: true,
        closure_digest_blake3: hex64('d'),
    };
    validate_mantle_guest_image_manifest(&manifest).expect("zero-Nix manifest admits");

    let forged = RisingTideEvidenceVerdict {
        schema: RISING_TIDE_VERDICT_SCHEMA.to_string(),
        profile_id: FleetChaosProfileId::FleetQuorumV1,
        evidence_class: RisingTideEvidenceClass::LoopbackUnit,
        claimed_qualification: RisingTideEvidenceClass::DeterministicChaosControlVm,
        outcome: VerdictOutcome::Pass,
        verify_kvm: true,
        single_member_disk_loss_exercised: true,
        replay_capsule_blake3: hex64('1'),
        executing_bin_blake3: hex64('2'),
        source_rev: hex64('3'),
        non_claims: vec!["Not a KVM run.".to_string()],
        not_applicable_reason: None,
    };
    assert_eq!(
        validate_rising_tide_verdict(&forged),
        Err(RisingTideVerdictError::EvidenceSubstitution {
            observed: RisingTideEvidenceClass::LoopbackUnit,
            claimed: RisingTideEvidenceClass::DeterministicChaosControlVm,
        })
    );
}
