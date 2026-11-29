use super::*;

const MANIFEST: &str = r#"{"schema":"mantle-spacewasm-reference-bundle-v1","profile_id":"nasa-spacewasm-e24cf093-reference-v1","bundle_identity_blake3":"7121cbbbc2d77b0fea6300cfe2583e5bada46e0d1eef87f55516c016b4a63d84","cohort_identity_blake3":"fb2c9e84459271828ad6840093c80af359508f47b06125f6741b14a31c9cc103","members":[]}"#;

fn profile() -> FullAbiProfile {
    serde_json::from_str(include_str!(
        "../../../../../contracts/evidence/examples/spacewasm-full-abi-differential-profile.json"
    ))
    .unwrap()
}

fn manifest() -> MeasuredManifest {
    MeasuredManifest::measure(MANIFEST.as_bytes()).unwrap()
}

/// The published receipt, bound to this synthetic manifest's digest.
fn receipt() -> PublicationReceipt {
    PublicationReceipt {
        schema: PUBLICATION_RECEIPT_SCHEMA.into(),
        release_authority: "operator-decision-2-2026-11-29".into(),
        mantle_repository: MANTLE_REPOSITORY.into(),
        mantle_change: "materialize-molten-spacewasm-abi".into(),
        mantle_revision: "9dd3f5fc10bd2777df7b6ff7b5036f35e4a7d490".into(),
        tag: "spacewasm-molten-abi-bundle-7121cbbbc2d7".into(),
        tag_object: "409ca25502d09edbd81ccdc7e26df0cb1f115784".into(),
        publication_record: "evidence/publication-2026-11-29.md".into(),
        manifest_schema: MANTLE_MANIFEST_SCHEMA.into(),
        manifest_profile_id: MANTLE_PROFILE_ID.into(),
        manifest_blake3: blake3::hash(MANIFEST.as_bytes()).to_hex().to_string(),
        bundle_identity_blake3: "7121cbbbc2d77b0fea6300cfe2583e5bada46e0d1eef87f55516c016b4a63d84"
            .into(),
        cohort_identity_blake3: "fb2c9e84459271828ad6840093c80af359508f47b06125f6741b14a31c9cc103"
            .into(),
    }
}

fn diagnostic(reason: DiagnosticReason) -> BundleAdmission {
    BundleAdmission::DiagnosticOnly { reason }
}

// r[verify chaoscontrol.spacewasm_full_abi.materialization]
#[test]
fn a_matching_release_receipt_admits_evidence() {
    assert_eq!(
        classify_bundle(&profile(), Some(&receipt()), &manifest()),
        BundleAdmission::EvidenceBearing
    );
}

// r[verify chaoscontrol.spacewasm_full_abi.materialization]
#[test]
fn identical_bytes_without_a_matching_receipt_stay_diagnostic() {
    assert_eq!(
        classify_bundle(&profile(), None, &manifest()),
        diagnostic(DiagnosticReason::NoReceipt)
    );
    let mut unpublished = receipt();
    unpublished.tag_object = "not-a-git-object".into();
    let mut wrong_authority = receipt();
    wrong_authority.release_authority.clear();
    let mut other_repository = receipt();
    other_repository.mantle_repository = "github:someone/mantle".into();
    for shape in [unpublished, wrong_authority, other_repository] {
        assert_eq!(
            classify_bundle(&profile(), Some(&shape), &manifest()),
            diagnostic(DiagnosticReason::ReceiptShape)
        );
    }
    let mut stale_profile = profile();
    stale_profile.bundle.mantle_revision = "67fe04fe88edce20cc1bdf3faa7e51fcd8bfbeef".into();
    assert_eq!(
        classify_bundle(&stale_profile, Some(&receipt()), &manifest()),
        diagnostic(DiagnosticReason::ProfileUnbound)
    );
    let local_build = MeasuredManifest {
        cohort_identity_blake3: "0".repeat(64),
        ..manifest()
    };
    assert_eq!(
        classify_bundle(&profile(), Some(&receipt()), &local_build),
        diagnostic(DiagnosticReason::ManifestMismatch)
    );
    let reserialized = MeasuredManifest::measure(format!("{MANIFEST}\n").as_bytes()).unwrap();
    assert_eq!(
        classify_bundle(&profile(), Some(&receipt()), &reserialized),
        diagnostic(DiagnosticReason::ManifestMismatch)
    );
}

#[test]
fn malformed_manifests_are_not_measured() {
    assert!(MeasuredManifest::measure(b"not json").is_err());
    assert!(
        MeasuredManifest::measure(br#"{"schema":"mantle-spacewasm-reference-bundle-v1"}"#).is_err()
    );
    let receipt: Result<PublicationReceipt, _> = serde_json::from_value(
        serde_json::json!({"schema": PUBLICATION_RECEIPT_SCHEMA, "extra": 1}),
    );
    assert!(receipt.is_err());
}
