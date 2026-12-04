//! Campaign policy cutover admission: baseline, source pins, ownership, KVM
//! parity, and receipt-conditioned selection.

use std::path::Path;

use serde::{Deserialize, Serialize};

pub const CAMPAIGN_REVISION: &str = "796fe3844c91c3060da5ffc573a6f801a214aba7";
pub const CHOREGRAPH_HISTORY_REVISION: &str = "b3e08e19750f53bdbcae970cdf58a47a791ed20b";

// r[impl chaoscontrol.campaign_policy.baseline]
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct BaselineReceipt {
    pub source_revision: String,
    pub commands: Vec<String>,
    pub positive_results: usize,
    pub negative_results: usize,
}

// r[impl chaoscontrol.campaign_policy.baseline.valid]
// r[impl chaoscontrol.campaign_policy.baseline.missing]
pub fn admit_baseline(
    receipt: Option<&BaselineReceipt>,
    current_revision: &str,
) -> Result<(), String> {
    let receipt = receipt.ok_or("focused adaptive-policy baseline is missing")?;
    if receipt.source_revision != current_revision {
        return Err("baseline binds another source revision".to_string());
    }
    if receipt.commands.is_empty() {
        return Err("baseline records no commands".to_string());
    }
    if receipt.positive_results == 0 || receipt.negative_results == 0 {
        return Err("baseline lacks positive or negative results".to_string());
    }
    Ok(())
}

// r[impl chaoscontrol.campaign_policy.source_pins]
// r[impl chaoscontrol.campaign_policy.source_pins.valid]
// r[impl chaoscontrol.campaign_policy.source_pins.invalid]
pub fn admit_source_pins(manifest: &str, lock: &str, flake: &str) -> Result<(), String> {
    for (name, revision) in [
        ("campaign-core", CAMPAIGN_REVISION),
        ("choregraph-history", CHOREGRAPH_HISTORY_REVISION),
    ] {
        let line = manifest
            .lines()
            .find(|line| line.starts_with(name))
            .ok_or_else(|| format!("{name} declaration is missing"))?;
        if line.contains("path =") || line.contains("branch =") || line.contains("tag =") {
            return Err(format!("{name} uses a moving or sibling source"));
        }
        if !line.contains(revision) {
            return Err(format!("{name} revision differs from the reviewed pin"));
        }
        if !lock.contains(revision) || (!flake.trim().is_empty() && !flake.contains(revision)) {
            return Err(format!(
                "{name} is not bound across Cargo.lock and flake.nix"
            ));
        }
    }
    Ok(())
}

// r[impl chaoscontrol.campaign_policy.boundary.seed_runner]
// r[impl chaoscontrol.campaign_policy.boundary.invalid]
// r[impl chaoscontrol.campaign_policy.effects.invalid]
// r[impl chaoscontrol.campaign_policy.product_authority.invalid]
// r[impl chaoscontrol.campaign_policy.progress.invalid]
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SharedApiSurface {
    pub name: String,
    pub ownership: String,
    pub product_types: Vec<String>,
    pub effects: Vec<String>,
}

pub fn admit_shared_api(surfaces: &[SharedApiSurface]) -> Result<(), String> {
    for surface in surfaces {
        if !matches!(
            surface.ownership.as_str(),
            "frontier" | "ranking" | "selection" | "budget" | "pruning" | "stop"
        ) {
            return Err(format!("{} has out-of-bound ownership", surface.name));
        }
        if !surface.product_types.is_empty() {
            return Err(format!(
                "{} requires product types {}",
                surface.name,
                surface.product_types.join(",")
            ));
        }
        if !surface.effects.is_empty() {
            return Err(format!(
                "{} executes effects {}",
                surface.name,
                surface.effects.join(",")
            ));
        }
        if surface.name.contains("seed")
            || surface.name.contains("progress")
            || surface.name.contains("checkpoint")
        {
            return Err(format!(
                "{} moves product lifecycle into Campaign",
                surface.name
            ));
        }
    }
    Ok(())
}

// r[impl chaoscontrol.campaign_policy.kvm_parity]
// r[impl chaoscontrol.campaign_policy.kvm_parity.valid]
// r[impl chaoscontrol.campaign_policy.kvm_parity.missing]
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct KvmParityReceipt {
    pub source_revision: String,
    pub policy: String,
    pub seed: u64,
    pub legacy_digest: String,
    pub campaign_digest: String,
    pub passed: bool,
}

pub fn admit_kvm_parity(
    receipt: Option<&KvmParityReceipt>,
    current_revision: &str,
) -> Result<(), String> {
    let receipt = receipt.ok_or("adaptive KVM parity receipt is missing")?;
    if receipt.source_revision != current_revision {
        return Err("KVM parity receipt is stale".to_string());
    }
    if receipt.policy != "campaign" || receipt.seed != 42 {
        return Err("KVM parity receipt binds another policy or seed".to_string());
    }
    if receipt.legacy_digest.is_empty() || receipt.campaign_digest.is_empty() {
        return Err("KVM parity receipt lacks both run identities".to_string());
    }
    if receipt.legacy_digest != receipt.campaign_digest {
        return Err("KVM parity decision fields drifted".to_string());
    }
    if !receipt.passed {
        return Err("KVM parity receipt did not pass".to_string());
    }
    Ok(())
}

// r[impl chaoscontrol.campaign_policy.cutover]
// r[impl chaoscontrol.campaign_policy.cutover.invalid]
pub struct CutoverFacts {
    pub baseline: bool,
    pub source_pins: bool,
    pub conformance: bool,
    pub parity: bool,
    pub kvm_parity: bool,
    pub architecture: bool,
}

pub fn admit_cutover(facts: &CutoverFacts) -> Result<(), String> {
    for (name, passed) in [
        ("baseline", facts.baseline),
        ("source pins", facts.source_pins),
        ("conformance", facts.conformance),
        ("model parity", facts.parity),
        ("KVM parity", facts.kvm_parity),
        ("architecture ownership", facts.architecture),
    ] {
        if !passed {
            return Err(format!("Campaign cutover blocked by {name}"));
        }
    }
    Ok(())
}

fn read_policy_source(path: &Path, label: &str) -> Result<String, String> {
    crate::bounded_file::read_bounded_regular_file(path, crate::MAX_EVIDENCE_JSON_BYTES)
        .map_err(|error| format!("{label}: {error}"))
}

fn read_optional_policy_source(path: &Path, label: &str) -> Result<String, String> {
    match read_policy_source(path, label) {
        Ok(text) => Ok(text),
        Err(error) => match std::fs::symlink_metadata(path) {
            Err(metadata_error) if metadata_error.kind() == std::io::ErrorKind::NotFound => {
                Ok(String::new())
            }
            _ => Err(error),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn optional_policy_source_distinguishes_absence_from_bad_input() {
        let root = tempfile::tempdir().unwrap();
        let missing = root.path().join("missing.nix");
        assert_eq!(
            read_optional_policy_source(&missing, "flake.nix").unwrap(),
            ""
        );

        let target = root.path().join("target.nix");
        std::fs::write(&target, b"{}").unwrap();
        let link = root.path().join("flake.nix");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(read_optional_policy_source(&link, "flake.nix").is_err());
        assert_eq!(
            read_optional_policy_source(&target, "flake.nix").unwrap(),
            "{}"
        );
    }

    #[test]
    fn policy_source_reads_reject_symlinks() {
        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("target.toml");
        std::fs::write(&target, b"[package]\nname = \"x\"").unwrap();
        let link = root.path().join("Cargo.toml");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(read_policy_source(&link, "manifest").is_err());
        assert!(read_policy_source(&target, "manifest").is_ok());
    }

    // r[verify chaoscontrol.campaign_policy.baseline]
    #[test]
    fn baseline_requires_current_revision_commands_and_both_result_classes() {
        let revision = "abc";
        let receipt = BaselineReceipt {
            source_revision: revision.to_string(),
            commands: vec!["focused baseline".to_string()],
            positive_results: 1,
            negative_results: 1,
        };
        admit_baseline(Some(&receipt), revision).expect("complete baseline");
        assert!(admit_baseline(None, revision).is_err());
        let mut stale = receipt.clone();
        stale.source_revision = "other".to_string();
        assert!(admit_baseline(Some(&stale), revision).is_err());
        let mut incomplete = receipt;
        incomplete.negative_results = 0;
        assert!(admit_baseline(Some(&incomplete), revision).is_err());
    }

    // r[verify chaoscontrol.campaign_policy.source_pins]
    #[test]
    fn source_pins_require_matching_immutable_cargo_and_nix_revisions() {
        let manifest = format!(
            "campaign-core = {{ git = \"x\", rev = \"{CAMPAIGN_REVISION}\" }}\nchoregraph-history = {{ git = \"y\", rev = \"{CHOREGRAPH_HISTORY_REVISION}\" }}\n"
        );
        let lock = format!("{CAMPAIGN_REVISION}{CHOREGRAPH_HISTORY_REVISION}");
        let flake = lock.clone();
        admit_source_pins(&manifest, &lock, &flake).expect("matching pins");
        assert!(admit_source_pins(
            &manifest.replace("git = \"x\"", "path = \"../campaign\""),
            &lock,
            &flake
        )
        .is_err());
        assert!(admit_source_pins(
            &manifest,
            &lock.replace(CAMPAIGN_REVISION, "deadbeef"),
            &flake
        )
        .is_err());
    }

    // r[verify chaoscontrol.campaign_policy.boundary.invalid]
    // r[verify chaoscontrol.campaign_policy.effects.invalid]
    // r[verify chaoscontrol.campaign_policy.product_authority.invalid]
    // r[verify chaoscontrol.campaign_policy.progress.invalid]
    #[test]
    fn shared_api_rejects_product_types_effects_and_lifecycle_ownership() {
        let allowed = SharedApiSurface {
            name: "frontier".to_string(),
            ownership: "frontier".to_string(),
            product_types: Vec::new(),
            effects: Vec::new(),
        };
        admit_shared_api(std::slice::from_ref(&allowed)).expect("bounded frontier API");
        let mut product = allowed.clone();
        product.product_types = vec!["Snapshot".to_string()];
        assert!(admit_shared_api(&[product]).is_err());
        let mut effect = allowed.clone();
        effect.effects = vec!["write_receipt".to_string()];
        assert!(admit_shared_api(&[effect]).is_err());
        let mut seed = allowed.clone();
        seed.name = "seed_dispatch".to_string();
        assert!(admit_shared_api(&[seed]).is_err());
        let mut progress = allowed.clone();
        progress.name = "progress_checkpoint".to_string();
        assert!(admit_shared_api(&[progress]).is_err());
        let mut ownership = allowed;
        ownership.ownership = "vm_lifecycle".to_string();
        assert!(admit_shared_api(&[ownership]).is_err());
    }

    // r[verify chaoscontrol.campaign_policy.kvm_parity]
    #[test]
    fn kvm_parity_requires_current_matching_passing_receipt() {
        let revision = "abc";
        let receipt = KvmParityReceipt {
            source_revision: revision.to_string(),
            policy: "campaign".to_string(),
            seed: 42,
            legacy_digest: "same".to_string(),
            campaign_digest: "same".to_string(),
            passed: true,
        };
        admit_kvm_parity(Some(&receipt), revision).expect("fresh parity");
        assert!(admit_kvm_parity(None, revision).is_err());
        let mut stale = receipt.clone();
        stale.source_revision = "other".to_string();
        assert!(admit_kvm_parity(Some(&stale), revision).is_err());
        let mut drift = receipt;
        drift.campaign_digest = "different".to_string();
        assert!(admit_kvm_parity(Some(&drift), revision).is_err());
    }

    // r[verify chaoscontrol.campaign_policy.cutover]
    #[test]
    fn cutover_requires_every_named_gate() {
        let all = CutoverFacts {
            baseline: true,
            source_pins: true,
            conformance: true,
            parity: true,
            kvm_parity: true,
            architecture: true,
        };
        admit_cutover(&all).expect("complete cutover");
        for field in [
            "baseline",
            "source_pins",
            "conformance",
            "parity",
            "kvm_parity",
            "architecture",
        ] {
            let mut facts = CutoverFacts {
                baseline: true,
                source_pins: true,
                conformance: true,
                parity: true,
                kvm_parity: true,
                architecture: true,
            };
            match field {
                "baseline" => facts.baseline = false,
                "source_pins" => facts.source_pins = false,
                "conformance" => facts.conformance = false,
                "parity" => facts.parity = false,
                "kvm_parity" => facts.kvm_parity = false,
                "architecture" => facts.architecture = false,
                _ => unreachable!(),
            }
            assert!(admit_cutover(&facts).is_err(), "{field}");
        }
    }
}

/// Committed cutover receipt. The shell loads this file and admits it before
/// selecting the Campaign policy.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CutoverReceipt {
    pub source_revision: String,
    pub baseline: BaselineReceipt,
    pub kvm_parity: KvmParityReceipt,
    pub conformance: bool,
    pub parity: bool,
    pub architecture: Vec<SharedApiSurface>,
}

// r[impl chaoscontrol.campaign_policy.cutover]
pub fn admit_cutover_receipt(
    root: &Path,
    receipt: &CutoverReceipt,
    current_revision: &str,
) -> Result<(), String> {
    let manifest = read_policy_source(
        &root.join("crates/chaoscontrol-explore/Cargo.toml"),
        "campaign manifest",
    )?;
    let lock = read_policy_source(&root.join("Cargo.lock"), "Cargo.lock")?;
    // Packaged Nix sources intentionally omit flake.nix; the committed
    // receipt and Cargo lock are the authority there. Any present but
    // unreadable or non-regular flake is a hard error.
    let flake = read_optional_policy_source(&root.join("flake.nix"), "flake.nix")?;
    admit_source_pins(&manifest, &lock, &flake)?;
    admit_baseline(Some(&receipt.baseline), current_revision)?;
    admit_kvm_parity(Some(&receipt.kvm_parity), current_revision)?;
    admit_shared_api(&receipt.architecture)?;
    admit_cutover(&CutoverFacts {
        baseline: true,
        source_pins: true,
        conformance: receipt.conformance,
        parity: receipt.parity,
        kvm_parity: true,
        architecture: true,
    })
}

/// Pure admission check for compile-time embedded cutover sources.
///
/// Downstream callers invoking `chaoscontrol-explore` outside a ChaosControl
/// repository checkout have no local `contracts/campaign-cutover/receipt.json`
/// or `flake.nix`; this verifies the embedded receipt, manifest, and lockfile
/// against every cutover gate.
// r[impl chaoscontrol.campaign_policy.cutover]
pub fn admit_embedded_cutover_receipt(
    receipt_json: &str,
    manifest: &str,
    lock: &str,
) -> Result<(), String> {
    let receipt: CutoverReceipt = serde_json::from_str(receipt_json)
        .map_err(|error| format!("invalid embedded Campaign cutover receipt: {error}"))?;
    if receipt.source_revision.trim().is_empty() {
        return Err("embedded Campaign cutover receipt lacks source revision".to_string());
    }
    admit_source_pins(manifest, lock, "")?;
    admit_baseline(Some(&receipt.baseline), &receipt.source_revision)?;
    admit_kvm_parity(Some(&receipt.kvm_parity), &receipt.source_revision)?;
    admit_shared_api(&receipt.architecture)?;
    admit_cutover(&CutoverFacts {
        baseline: true,
        source_pins: true,
        conformance: receipt.conformance,
        parity: receipt.parity,
        kvm_parity: true,
        architecture: true,
    })
}

#[cfg(test)]
mod embedded_tests {
    use super::*;

    const REPO_RECEIPT_JSON: &str =
        include_str!("../../../contracts/campaign-cutover/receipt.json");
    const REPO_EXPLORE_MANIFEST: &str = include_str!("../../chaoscontrol-explore/Cargo.toml");
    const REPO_WORKSPACE_LOCK: &str = include_str!("../../../Cargo.lock");

    // r[verify chaoscontrol.campaign_policy.cutover]
    // r[verify chaoscontrol.campaign_policy.cutover.invalid]
    #[test]
    fn embedded_cutover_receipt_admits_committed_sources() {
        admit_embedded_cutover_receipt(
            REPO_RECEIPT_JSON,
            REPO_EXPLORE_MANIFEST,
            REPO_WORKSPACE_LOCK,
        )
        .expect("committed embedded cutover receipt must pass");
    }

    #[test]
    fn embedded_cutover_receipt_fails_closed_on_tampered_inputs() {
        // Malformed JSON
        assert!(admit_embedded_cutover_receipt(
            "{not valid json",
            REPO_EXPLORE_MANIFEST,
            REPO_WORKSPACE_LOCK
        )
        .is_err());

        let base: CutoverReceipt =
            serde_json::from_str(REPO_RECEIPT_JSON).expect("valid repo receipt");

        // Empty source revision
        let mut empty_rev = base.clone();
        empty_rev.source_revision = "   ".to_string();
        empty_rev.baseline.source_revision = "   ".to_string();
        empty_rev.kvm_parity.source_revision = "   ".to_string();
        assert!(admit_embedded_cutover_receipt(
            &serde_json::to_string(&empty_rev).unwrap(),
            REPO_EXPLORE_MANIFEST,
            REPO_WORKSPACE_LOCK
        )
        .is_err());

        // Conformance false
        let mut bad_conformance = base.clone();
        bad_conformance.conformance = false;
        assert!(admit_embedded_cutover_receipt(
            &serde_json::to_string(&bad_conformance).unwrap(),
            REPO_EXPLORE_MANIFEST,
            REPO_WORKSPACE_LOCK
        )
        .is_err());

        // Parity false
        let mut bad_parity = base.clone();
        bad_parity.parity = false;
        assert!(admit_embedded_cutover_receipt(
            &serde_json::to_string(&bad_parity).unwrap(),
            REPO_EXPLORE_MANIFEST,
            REPO_WORKSPACE_LOCK
        )
        .is_err());

        // Stale baseline revision
        let mut stale_baseline = base.clone();
        stale_baseline.baseline.source_revision = "0000000000000000000000000000000000000000".into();
        assert!(admit_embedded_cutover_receipt(
            &serde_json::to_string(&stale_baseline).unwrap(),
            REPO_EXPLORE_MANIFEST,
            REPO_WORKSPACE_LOCK
        )
        .is_err());

        // Drifted KVM parity digest
        let mut drifted_kvm = base.clone();
        drifted_kvm.kvm_parity.campaign_digest = format!("b3:{}", "0".repeat(64));
        assert!(admit_embedded_cutover_receipt(
            &serde_json::to_string(&drifted_kvm).unwrap(),
            REPO_EXPLORE_MANIFEST,
            REPO_WORKSPACE_LOCK
        )
        .is_err());

        // Leaked shared API surface
        let mut leaked_api = base;
        leaked_api.architecture[0]
            .effects
            .push("write_disk".to_string());
        assert!(admit_embedded_cutover_receipt(
            &serde_json::to_string(&leaked_api).unwrap(),
            REPO_EXPLORE_MANIFEST,
            REPO_WORKSPACE_LOCK
        )
        .is_err());

        // Tampered manifest pin
        let tampered_manifest = REPO_EXPLORE_MANIFEST.replace(CAMPAIGN_REVISION, "deadbeef");
        assert!(admit_embedded_cutover_receipt(
            REPO_RECEIPT_JSON,
            &tampered_manifest,
            REPO_WORKSPACE_LOCK
        )
        .is_err());

        // Tampered Cargo.lock pin
        let tampered_lock = REPO_WORKSPACE_LOCK.replace(CHOREGRAPH_HISTORY_REVISION, "deadbeef");
        assert!(admit_embedded_cutover_receipt(
            REPO_RECEIPT_JSON,
            REPO_EXPLORE_MANIFEST,
            &tampered_lock
        )
        .is_err());
    }
}
