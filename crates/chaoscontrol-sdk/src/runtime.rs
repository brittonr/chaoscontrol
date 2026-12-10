//! VM guest environment setup.
//!
//! Handles the filesystem mounts and initialization that every ChaosControl
//! guest binary needs when running as PID 1 inside a VM.  Call [`guest_init`]
//! once at the top of `main()` — it replaces the mount boilerplate that
//! otherwise has to be copy-pasted into every guest.
//!
//! # Example
//!
//! ```rust,ignore
//! use chaoscontrol_sdk::prelude::*;
//!
//! fn main() {
//!     guest_init();
//!     setup_complete(&serde_json::json!({"program": "my-guest"}));
//!
//!     loop {
//!         let action = random_choice_index(3);
//!         cc_assert_always!(action < 3, "bounded", &serde_json::json!({}));
//!     }
//! }
//! ```

use std::ffi::CString;
use std::io;
use std::path::Path;
use std::ptr;

/// Initialize the VM guest environment.
///
/// As guest PID 1, mounts the standard pseudo-filesystems. All processes
/// initialize SDK transport and coverage; kernel coverage is best-effort in
/// the guest only. Ordinary host child processes never attempt mounts.
/// Mount errors other than EBUSY are logged but are not fatal.
///
/// Once `/dev` is mounted, guests may open raw VirtIO block devices such as
/// `/dev/vda` directly via `std::fs::OpenOptions`, or mount a formatted
/// block filesystem with [`mount_block_device`].
///
/// Performs these steps in order:
/// 1. As PID 1, mount devtmpfs on `/dev`
/// 2. As PID 1, mount proc on `/proc`
/// 3. As PID 1, mount sysfs on `/sys`
/// 4. As PID 1, mount debugfs on `/sys/kernel/debug`
/// 5. Initialize SDK transport ([`chaoscontrol_init`](crate::chaoscontrol_init))
/// 6. In a VM or as PID 1, initialize KCOV (no-op on non-KCOV kernels)
/// 7. Initialize coverage bitmap ([`coverage::init`](crate::coverage::init))
pub fn guest_init() {
    let guest_init_process = std::process::id() == 1;
    if guest_init_process {
        mount(c"devtmpfs", c"/dev", c"devtmpfs", 0o755);
        mount(c"proc", c"/proc", c"proc", 0o555);
        mount(c"sysfs", c"/sys", c"sysfs", 0o555);
        mount(c"debugfs", c"/sys/kernel/debug", c"debugfs", 0o555);
    }

    crate::chaoscontrol_init();
    if guest_init_process || crate::is_in_vm() {
        crate::kcov::init();
    }
    crate::coverage::init();
}

/// Safely mount a guest block device (such as `/dev/vda`) onto `target`.
///
/// Allows `#![forbid(unsafe_code)]` guest binaries to mount a VirtIO block
/// filesystem without calling `libc::mount` directly.
///
/// - Validates that `device` is a canonical path under `/dev/`, `target` is a
///   canonical absolute path outside reserved guest control filesystems
///   (`/dev`, `/proc`, `/sys`, `/run`), and `fstype` is a valid filesystem name.
/// - Refuses to execute outside guest PID 1 (`PermissionDenied`) without
///   creating directories or mutating host filesystem state.
/// - Creates `target` if needed and treats `EBUSY` (already mounted) as `Ok(())`.
pub fn mount_block_device(device: &str, target: &str, fstype: &str) -> io::Result<()> {
    let (c_device, c_target, c_fstype) = validate_block_mount_request(device, target, fstype)?;
    if std::process::id() != 1 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "mount_block_device requires guest PID 1",
        ));
    }
    std::fs::create_dir_all(target)?;
    let ret = unsafe {
        libc::mount(
            c_device.as_ptr(),
            c_target.as_ptr(),
            c_fstype.as_ptr(),
            0,
            ptr::null(),
        )
    };
    if ret != 0 {
        let err = io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::EBUSY) {
            return Ok(());
        }
        return Err(err);
    }
    Ok(())
}

fn validate_canonical_absolute_path(path: &str, label: &str) -> io::Result<()> {
    if !path.starts_with('/') || path == "/" {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{label} must be a non-root absolute path"),
        ));
    }
    if path
        .split('/')
        .skip(1)
        .any(|component| component.is_empty() || matches!(component, "." | ".."))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{label} must be canonical without '.' or '..' components"),
        ));
    }
    Ok(())
}

fn validate_block_mount_request(
    device: &str,
    target: &str,
    fstype: &str,
) -> io::Result<(CString, CString, CString)> {
    validate_canonical_absolute_path(device, "block device path")?;
    if !device.starts_with("/dev/") {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "block device path must be under /dev/",
        ));
    }

    validate_canonical_absolute_path(target, "mount target path")?;
    let target_path = Path::new(target);
    if ["/dev", "/proc", "/sys", "/run"]
        .iter()
        .any(|reserved| target_path.starts_with(reserved))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "mount target overlaps a reserved guest control filesystem",
        ));
    }

    if fstype.is_empty()
        || !fstype
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "filesystem type must be non-empty ASCII alphanumeric/._-",
        ));
    }

    let c_device = CString::new(device.as_bytes())
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidInput, err))?;
    let c_target = CString::new(target.as_bytes())
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidInput, err))?;
    let c_fstype = CString::new(fstype.as_bytes())
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidInput, err))?;

    Ok((c_device, c_target, c_fstype))
}

/// Mount a pseudo-filesystem, creating the mount point if needed.
///
/// EBUSY (already mounted) is silently ignored.  Other errors are
/// logged to stderr but do not panic.
fn mount(fstype: &std::ffi::CStr, target: &std::ffi::CStr, source: &std::ffi::CStr, mode: u32) {
    unsafe {
        libc::mkdir(target.as_ptr().cast(), mode);
        let ret = libc::mount(
            source.as_ptr().cast(),
            target.as_ptr().cast(),
            fstype.as_ptr().cast(),
            0,
            ptr::null(),
        );
        if ret != 0 {
            let err = *libc::__errno_location();
            if err != libc::EBUSY {
                eprintln!(
                    "chaoscontrol: mount {} on {} failed (errno={})",
                    fstype.to_str().unwrap_or("?"),
                    target.to_str().unwrap_or("?"),
                    err,
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_block_mount_request_accepts_canonical_vda_ext4() {
        let (device, target, fstype) =
            validate_block_mount_request("/dev/vda", "/data", "ext4").expect("valid request");
        assert_eq!(device.as_c_str(), c"/dev/vda");
        assert_eq!(target.as_c_str(), c"/data");
        assert_eq!(fstype.as_c_str(), c"ext4");
    }

    #[test]
    fn mount_block_device_refuses_host_process_without_filesystem_effects() {
        let dir = tempfile::tempdir().expect("tempdir");
        let target = dir.path().join("mountpoint");
        let target_str = target.to_str().expect("utf8 path");

        let err = mount_block_device("/dev/vda", target_str, "ext4")
            .expect_err("host process must not mount block devices");
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        assert!(!target.exists());
    }

    #[test]
    fn mount_block_device_rejects_invalid_inputs() {
        let cases = [
            ("vda", "/data", "ext4"),
            ("/tmp/vda", "/data", "ext4"),
            ("/dev/../etc/passwd", "/data", "ext4"),
            ("/dev/vda", "/", "ext4"),
            ("/dev/vda", "data", "ext4"),
            ("/dev/vda", "/data/../escape", "ext4"),
            ("/dev/vda", "/dev/data", "ext4"),
            ("/dev/vda", "/proc/data", "ext4"),
            ("/dev/vda", "/sys/data", "ext4"),
            ("/dev/vda", "/run/data", "ext4"),
            ("/dev/vda", "/data", ""),
            ("/dev/vda", "/data", "ext4\0bad"),
            ("/dev/vda", "/data", "ext4;rm"),
        ];

        for (device, target, fstype) in cases {
            let err = mount_block_device(device, target, fstype)
                .expect_err("malformed block mount request must fail");
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        }
    }
}
