#![allow(
    unknown_lints,
    reason = "stable builds must accept lint names that Octet registers only during its analysis pass"
)]

//! Pure portable descriptor contracts for exact ChaosControl snapshots.
//!
//! This crate owns deterministic descriptor identity, closure admission,
//! destination preflight, detached restore observations, locator sidecars, and
//! refs-only consumer projections. It performs no I/O and grants no authority.

mod canonical;
pub mod cas_early_cutoff;
mod model;
mod observations;
mod validation;

pub use canonical::{
    descriptor_identity, destination_identity, digest_bytes, preflight_identity, verify_content,
};
pub use cas_early_cutoff::{
    chunk_dirty_bitmap_to_cas, compute_bao_outboard_blake3, evaluate_vm_early_cutoff,
    CasOverlaySnapshotBinding, DirtyBitmapChunkRef, EarlyCutoffMissReason, HostDmaDirtyBitmap,
    VerifiedOverlayReceipt, VmOverlayEarlyCutoff, BAO_LEAF_GROUP_BYTES,
    DEFAULT_HOST_DMA_PAGE_BYTES, MANTLE_CAS_LOCATOR_PREFIX, MANTLE_FASTCDC_BAO_CAS_SCHEMA_V1,
    MAX_DIRTY_PAGES_PER_OVERLAY, OVERLAY_CUTOFF_RECEIPT_SCHEMA_V1, REQUIRED_VCPUS,
};
pub use model::*;
pub use observations::*;
pub use validation::{
    expected_state_owners, preflight, validate_consumer_reference, validate_descriptor,
    validate_locator_sidecar, validate_payload_closure, validate_restore_receipt, DescriptorError,
};
