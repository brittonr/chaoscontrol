//! Safe Linux KVM guest filesystem bring-up helpers.
//!
//! Provides pure-Rust `libc::mount` / `libc::statfs` helpers so ChaosControl
//! KVM guests can mount `virtio-blk` ext4 disks while keeping
//! `#![forbid(unsafe_code)]` in guest application crates.

use std::ffi::CString;
use std::io;

/// Linux `EXT4_SUPER_MAGIC` filesystem magic number (`statfs::f_type`).
pub const EXT4_SUPER_MAGIC: u64 = 0x0000_ef53;

const MOUNT_MAX_ATTEMPTS: usize = 100;
const MOUNT_SPIN_ITERS: usize = 100_000;

fn validate_c_path(path: &str, label: &str) -> io::Result<CString> {
    if path.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{label} path must not be empty"),
        ));
    }
    CString::new(path).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{label} path must not contain interior NUL bytes"),
        )
    })
}

/// Check whether `mountpoint` is backed by a mounted ext4 filesystem.
///
/// Returns `false` if `mountpoint` is empty, contains a NUL byte, cannot be
/// queried with `statfs(2)`, or has a filesystem magic other than
/// [`EXT4_SUPER_MAGIC`].
pub fn verify_ext4_mount(mountpoint: &str) -> bool {
    let Ok(c_mountpoint) = validate_c_path(mountpoint, "mountpoint") else {
        return false;
    };
    let mut stat: libc::statfs = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::statfs(c_mountpoint.as_ptr(), &mut stat) };
    rc == 0 && (stat.f_type as u64) == EXT4_SUPER_MAGIC
}

/// Mount a Linux `virtio-blk` ext4 `device` (e.g. `"/dev/vda"`) at `mountpoint`
/// (e.g. `"/data"`).
///
/// Validates both paths are non-empty and NUL-free, creates `mountpoint` if it
/// does not already exist, and retries `mount(2)` up to 100 times with spin
/// backoff while the kernel finishes probing `virtio-blk`. Treats `EBUSY` as
/// already mounted and returns `Ok(verify_ext4_mount(mountpoint))`.
pub fn mount_virtio_ext4(device: &str, mountpoint: &str) -> io::Result<bool> {
    let c_device = validate_c_path(device, "device")?;
    let c_mountpoint = validate_c_path(mountpoint, "mountpoint")?;

    std::fs::create_dir_all(mountpoint)?;

    let mut last_err = io::Error::other("virtio-blk ext4 mount did not succeed");
    for attempt in 0..MOUNT_MAX_ATTEMPTS {
        let rc = unsafe {
            libc::mount(
                c_device.as_ptr(),
                c_mountpoint.as_ptr(),
                c"ext4".as_ptr(),
                0,
                std::ptr::null(),
            )
        };
        if rc == 0 {
            return Ok(verify_ext4_mount(mountpoint));
        }
        let err = io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::EBUSY) {
            return Ok(verify_ext4_mount(mountpoint));
        }
        last_err = err;
        if attempt + 1 < MOUNT_MAX_ATTEMPTS {
            for _ in 0..MOUNT_SPIN_ITERS {
                core::hint::spin_loop();
            }
        }
    }
    Err(last_err)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mount_virtio_ext4_rejects_empty_and_nul_paths() {
        let err = mount_virtio_ext4("", "/tmp/cc-fs-unused").unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);

        let err = mount_virtio_ext4("/dev/vda", "").unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);

        let err = mount_virtio_ext4("/dev/vda\0bad", "/tmp/cc-fs-unused").unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);

        let err = mount_virtio_ext4("/dev/vda", "/tmp/cc-fs\0bad").unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    }

    #[test]
    fn verify_ext4_mount_rejects_invalid_and_nonexistent_paths() {
        assert!(!verify_ext4_mount(""));
        assert!(!verify_ext4_mount("/tmp/\0invalid"));
        assert!(!verify_ext4_mount(
            "/nonexistent-chaoscontrol-sdk-ext4-mountpoint-check"
        ));
    }
}
