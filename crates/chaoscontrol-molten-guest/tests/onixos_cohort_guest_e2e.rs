//! Host-side integration test verifying `chaoscontrol-onixos-cohort-guest`
//! emits all 6 canonical cohort assertions with zero Tailscale interfaces.

#[test]
fn local_sdk_output_emits_all_six_canonical_assertions() {
    let dir = std::env::temp_dir().join(format!(
        "chaoscontrol-onixos-cohort-guest-e2e-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    let output_path = dir.join("sdk-local.jsonl");
    let _ = std::fs::remove_file(&output_path);

    let status = std::process::Command::new(env!("CARGO_BIN_EXE_chaoscontrol-onixos-cohort-guest"))
        .env("CHAOSCONTROL_SDK_LOCAL_OUTPUT", &output_path)
        .status()
        .expect("spawn chaoscontrol-onixos-cohort-guest");
    assert!(status.success(), "guest binary exited with {status:?}");

    let jsonl = std::fs::read_to_string(&output_path).expect("read local SDK JSONL");
    for expected_id in [
        "kiln-raft-fencing",
        "aspen-molten-raft-consensus-snapshot",
        "grub-trial-rollback",
        "zero-downtime-drain",
        "mantle-cas-blake3-corruption-rejection",
        "iroh-only-liveness",
    ] {
        assert!(
            jsonl.contains(expected_id),
            "expected canonical assertion '{expected_id}' in local SDK JSONL"
        );
    }
    assert!(!jsonl.contains("tailscale0"));
    assert!(!jsonl.contains("ts0"));
    let _ = std::fs::remove_dir_all(&dir);
}
