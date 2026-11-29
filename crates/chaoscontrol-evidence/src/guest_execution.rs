//! File and signing shell for retained guest-execution runs and bundles.
//!
//! The pure intake lives in `chaoscontrol_smr::observation::bundle`. This
//! module measures files, resolves bounded locations, writes new files, and
//! drives `ssh-keygen` for the per-campaign disposable experimental key.
// r[impl chaoscontrol.molten_cohort.intake]
// r[impl chaoscontrol.molten_cohort.experimental_trust]

use chaoscontrol_smr::observation::bundle::{
    artifact_digest, MeasuredArtifact, RetainedArtifact, SIGNATURE_NAMESPACE,
};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::Command;

/// Largest JSON input the intake shell reads.
pub const MAX_JSON_BYTES: u64 = 64 * 1024 * 1024;
/// Read buffer for streaming measurement.
const MEASURE_CHUNK_BYTES: usize = 1 << 20;
/// Secret key file inside a campaign trust directory.
pub const CAMPAIGN_KEY: &str = "campaign-key";
/// Trust record inside a campaign trust directory.
pub const TRUST_FILE: &str = "trust.json";
/// Detached signature suffix.
pub const SIGNATURE_SUFFIX: &str = ".sig";

/// Stream one file through BLAKE3.
pub fn measure_file(path: &Path) -> io::Result<(String, u64)> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = blake3::Hasher::new();
    let mut buffer = vec![0u8; MEASURE_CHUNK_BYTES];
    let mut bytes = 0u64;
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
        bytes += read as u64;
    }
    Ok((artifact_digest(&hasher.finalize()), bytes))
}

/// Resolve an absolute location or a location under `base`. Relative
/// locations may not leave `base`.
pub fn resolve(base: &Path, location: &str) -> io::Result<PathBuf> {
    let path = Path::new(location);
    if path.is_absolute() {
        return Ok(path.to_path_buf());
    }
    if location.is_empty()
        || path
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("artifact location {location:?} leaves its directory"),
        ));
    }
    Ok(base.join(path))
}

/// Measure one file as a retained artifact.
pub fn artifact(
    base: &Path,
    role: &str,
    name: &str,
    location: &str,
) -> io::Result<RetainedArtifact> {
    let (digest, bytes) = measure_file(&resolve(base, location)?)?;
    Ok(RetainedArtifact {
        role: role.into(),
        name: name.into(),
        digest,
        bytes,
        location: location.into(),
    })
}

/// Re-measure every declared artifact. A missing file is an error, never a
/// skipped measurement.
pub fn measure_artifacts(
    base: &Path,
    artifacts: &[RetainedArtifact],
) -> io::Result<Vec<MeasuredArtifact>> {
    artifacts
        .iter()
        .map(|artifact| {
            let path = resolve(base, &artifact.location)?;
            let (digest, bytes) = measure_file(&path).map_err(|error| {
                io::Error::new(
                    error.kind(),
                    format!("artifact {} at {}: {error}", artifact.name, path.display()),
                )
            })?;
            Ok(MeasuredArtifact {
                name: artifact.name.clone(),
                digest,
                bytes,
            })
        })
        .collect()
}

/// Resolve and re-measure the one declared artifact of `role`. `None` when no
/// artifact has the role; a duplicated role, a missing file or bytes that
/// differ from the declared digest or size reject.
pub fn retained_input(
    base: &Path,
    artifacts: &[RetainedArtifact],
    role: &str,
) -> io::Result<Option<PathBuf>> {
    let mut matching = artifacts.iter().filter(|artifact| artifact.role == role);
    let Some(artifact) = matching.next() else {
        return Ok(None);
    };
    if matching.next().is_some() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("more than one {role} artifact is declared"),
        ));
    }
    let path = resolve(base, &artifact.location)?;
    let (digest, bytes) = measure_file(&path).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("artifact {} at {}: {error}", artifact.name, path.display()),
        )
    })?;
    if digest != artifact.digest || bytes != artifact.bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "artifact {} at {} differs from its declaration",
                artifact.name,
                path.display()
            ),
        ));
    }
    Ok(Some(path))
}

/// Read one bounded JSON document.
pub fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> io::Result<T> {
    let file = std::fs::File::open(path)?;
    if file.metadata()?.len() > MAX_JSON_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{} exceeds the JSON bound", path.display()),
        ));
    }
    serde_json::from_reader(io::BufReader::new(file)).map_err(|error| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{}: {error}", path.display()),
        )
    })
}

/// Write one new file; never replace an existing one.
pub fn write_new(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

/// Write one new pretty JSON file.
pub fn write_json_new<T: serde::Serialize>(path: &Path, value: &T) -> io::Result<()> {
    let mut bytes = serde_json::to_vec_pretty(value).map_err(io::Error::other)?;
    bytes.push(b'\n');
    write_new(path, &bytes)
}

fn ssh_keygen(arguments: &[&std::ffi::OsStr], stdin: Option<&Path>) -> io::Result<String> {
    let mut command = Command::new("ssh-keygen");
    command.args(arguments);
    if let Some(path) = stdin {
        command.stdin(std::fs::File::open(path)?);
    }
    let output = command.output()?;
    if !output.status.success() {
        return Err(io::Error::other(format!(
            "ssh-keygen failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Signer identity for one campaign.
pub fn signer_identity(campaign_id: &str) -> String {
    format!("chaoscontrol-campaign:{campaign_id}")
}

/// Generate a fresh ed25519 key for one campaign and return its public key
/// as `ssh-ed25519 <base64>`. The secret never leaves `directory`.
pub fn generate_campaign_key(directory: &Path, campaign_id: &str) -> io::Result<String> {
    let key = directory.join(CAMPAIGN_KEY);
    let comment = signer_identity(campaign_id);
    ssh_keygen(
        &[
            "-q".as_ref(),
            "-t".as_ref(),
            "ed25519".as_ref(),
            "-N".as_ref(),
            "".as_ref(),
            "-C".as_ref(),
            comment.as_ref(),
            "-f".as_ref(),
            key.as_os_str(),
        ],
        None,
    )?;
    let public = std::fs::read_to_string(key.with_extension("pub"))?;
    let mut fields = public.split_whitespace();
    match (fields.next(), fields.next()) {
        (Some(kind @ "ssh-ed25519"), Some(body)) => Ok(format!("{kind} {body}")),
        _ => Err(io::Error::other(
            "ssh-keygen produced an unexpected public key",
        )),
    }
}

/// Sign one file with the campaign key; writes `<file>.sig`.
pub fn sign(key: &Path, file: &Path) -> io::Result<PathBuf> {
    ssh_keygen(
        &[
            "-Y".as_ref(),
            "sign".as_ref(),
            "-q".as_ref(),
            "-f".as_ref(),
            key.as_os_str(),
            "-n".as_ref(),
            SIGNATURE_NAMESPACE.as_ref(),
            file.as_os_str(),
        ],
        None,
    )?;
    Ok(signature_path(file))
}

/// Detached signature path for one file.
pub fn signature_path(file: &Path) -> PathBuf {
    let mut path = file.as_os_str().to_owned();
    path.push(SIGNATURE_SUFFIX);
    PathBuf::from(path)
}

/// Verify one detached signature against exactly one public key.
pub fn verify_signature(
    public_key: &str,
    campaign_id: &str,
    file: &Path,
    scratch: &Path,
) -> io::Result<()> {
    let identity = signer_identity(campaign_id);
    let allowed = scratch.join("allowed-signers");
    std::fs::write(&allowed, format!("{identity} {public_key}\n"))?;
    let signature = signature_path(file);
    let result = ssh_keygen(
        &[
            "-Y".as_ref(),
            "verify".as_ref(),
            "-f".as_ref(),
            allowed.as_os_str(),
            "-I".as_ref(),
            identity.as_ref(),
            "-n".as_ref(),
            SIGNATURE_NAMESPACE.as_ref(),
            "-s".as_ref(),
            signature.as_os_str(),
        ],
        Some(file),
    );
    std::fs::remove_file(&allowed)?;
    result.map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn measurement_matches_blake3_and_missing_files_reject() {
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(directory.path().join("observations.json"), b"[]").unwrap();
        let measured = artifact(
            directory.path(),
            "observations",
            "observations.json",
            "observations.json",
        )
        .unwrap();
        assert_eq!(measured.digest, artifact_digest(&blake3::hash(b"[]")));
        assert_eq!(measured.bytes, 2);
        assert_eq!(
            measure_artifacts(directory.path(), std::slice::from_ref(&measured)).unwrap()[0].digest,
            measured.digest
        );
        std::fs::remove_file(directory.path().join("observations.json")).unwrap();
        assert!(measure_artifacts(directory.path(), &[measured]).is_err());
    }

    #[test]
    fn retained_inputs_rematch_their_declaration_or_reject() {
        let directory = tempfile::tempdir().unwrap();
        let base = directory.path();
        std::fs::create_dir(base.join("snapshots")).unwrap();
        std::fs::write(base.join("snapshots/setup.bin"), b"checkpoint").unwrap();
        let declared = artifact(
            base,
            "setup-snapshot",
            "setup-snapshot",
            "snapshots/setup.bin",
        )
        .unwrap();
        let artifacts = vec![declared.clone()];
        assert_eq!(
            retained_input(base, &artifacts, "setup-snapshot").unwrap(),
            Some(base.join("snapshots/setup.bin"))
        );
        assert_eq!(
            retained_input(base, &artifacts, "fault-schedule").unwrap(),
            None
        );

        let duplicated = vec![declared.clone(), declared];
        assert!(retained_input(base, &duplicated, "setup-snapshot").is_err());
        std::fs::write(base.join("snapshots/setup.bin"), b"checkpoinT").unwrap();
        assert!(retained_input(base, &artifacts, "setup-snapshot").is_err());
        std::fs::remove_file(base.join("snapshots/setup.bin")).unwrap();
        assert!(retained_input(base, &artifacts, "setup-snapshot").is_err());
    }

    #[test]
    fn relative_locations_cannot_escape_their_directory() {
        let base = Path::new("/bundle");
        assert_eq!(
            resolve(base, "run/serial/vm-0.log").unwrap(),
            PathBuf::from("/bundle/run/serial/vm-0.log")
        );
        assert_eq!(
            resolve(base, "/nix/store/x/vmlinux").unwrap(),
            PathBuf::from("/nix/store/x/vmlinux")
        );
        for escaping in ["../secret", "run/../../x", "./x", ""] {
            assert!(resolve(base, escaping).is_err(), "{escaping}");
        }
    }

    #[test]
    fn new_files_are_never_replaced() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("bundle.json");
        write_json_new(&path, &serde_json::json!({"a": 1})).unwrap();
        assert!(write_json_new(&path, &serde_json::json!({"a": 2})).is_err());
        assert_eq!(
            read_json::<serde_json::Value>(&path).unwrap(),
            serde_json::json!({"a": 1})
        );
    }

    /// Exercises the real ssh-keygen path when the tool is installed. The Nix
    /// check provides it; a host without it skips with a visible message.
    #[test]
    fn campaign_signatures_verify_and_tampering_rejects() {
        if Command::new("ssh-keygen").arg("-?").output().is_err() {
            eprintln!("ssh-keygen unavailable; signing round trip not exercised");
            return;
        }
        let directory = tempfile::tempdir().unwrap();
        let public = generate_campaign_key(directory.path(), "unit-campaign").unwrap();
        assert!(public.starts_with("ssh-ed25519 "));
        let file = directory.path().join("bundle.json");
        std::fs::write(&file, b"{\"verdict\":\"pass\"}").unwrap();
        sign(&directory.path().join(CAMPAIGN_KEY), &file).unwrap();
        verify_signature(&public, "unit-campaign", &file, directory.path()).unwrap();
        // The campaign identity is bound by the signed trust record's
        // `campaign_id`; the signature binds the key and namespace.
        let unsigned = directory.path().join("unsigned.json");
        std::fs::write(&unsigned, b"{}").unwrap();
        assert!(verify_signature(&public, "unit-campaign", &unsigned, directory.path()).is_err());
        std::fs::write(&file, b"{\"verdict\":\"fail\"}").unwrap();
        assert!(verify_signature(&public, "unit-campaign", &file, directory.path()).is_err());
        let other = tempfile::tempdir().unwrap();
        let other_public = generate_campaign_key(other.path(), "unit-campaign").unwrap();
        std::fs::write(&file, b"{\"verdict\":\"pass\"}").unwrap();
        assert!(verify_signature(&other_public, "unit-campaign", &file, directory.path()).is_err());
    }
}
