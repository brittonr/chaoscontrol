#![allow(
    non_trait_imports,
    reason = "cas_early_cutoff composes snapshot descriptor DTOs and Mantle FastCDC/Bao CAS early-cutoff contracts"
)]

//! Derive-the-World Wave 10: Chunked host-DMA dirty-bitmap overlay snapshot descriptors
//! bound to Mantle FastCDC/Bao CAS content addressing and VM-level early cutoff.
//!
//! Pure in-memory content-addressing, descriptor binding, and early-cutoff decision logic:
//! - Materializes deterministic [`DirtyBitmapChunkRef`] records from a host-DMA dirty page
//!   bitmap with both FastCDC BLAKE3 content hashes and Bao 1 KiB block-tree outboard
//!   commitments.
//! - Binds chunked [`SnapshotDescriptor`] payloads to Mantle FastCDC/Bao CAS locators
//!   under strict single-vCPU enforcement (`REQUIRED_VCPUS = 1`).
//! - Evaluates [`VmOverlayEarlyCutoff`]: skips downstream exploration
//!   ([`VmOverlayEarlyCutoff::SkipExplorationEarlyCutoff`]) whenever a rebased overlay's
//!   canonical `overlay_root_digest` matches a verified prior receipt for the same
//!   `(schedule_seed, fault_recipe_blake3)`.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::canonical::descriptor_identity;
use crate::model::{
    ClosureKind, ClosureRole, DigestAlgorithm, SnapshotDescriptor, TaggedDigest,
    MAX_CLOSURE_MEMBERS,
};
use crate::validation::{validate_descriptor, DescriptorError};

/// Strict single-vCPU requirement for deterministic VM overlay early cutoff.
pub const REQUIRED_VCPUS: u32 = 1;

/// Canonical schema identifier for Mantle FastCDC/Bao CAS overlay bindings.
pub const MANTLE_FASTCDC_BAO_CAS_SCHEMA_V1: &str = "mantle.cas.fastcdc-bao-overlay.v1";

/// Canonical schema identifier for verified VM overlay early-cutoff receipts.
pub const OVERLAY_CUTOFF_RECEIPT_SCHEMA_V1: &str = "chaoscontrol.overlay-cutoff-receipt.v1";

/// Default guest physical page size tracked by host-DMA dirty bitmaps (4 KiB).
pub const DEFAULT_HOST_DMA_PAGE_BYTES: u32 = 4_096;

/// Bao verified-streaming leaf chunk size (1 KiB).
pub const BAO_LEAF_GROUP_BYTES: usize = 1_024;

/// Maximum dirty pages admitted in a single overlay bitmap evaluation.
pub const MAX_DIRTY_PAGES_PER_OVERLAY: usize = 1_048_576;

/// Canonical Mantle FastCDC/Bao CAS URI prefix.
pub const MANTLE_CAS_LOCATOR_PREFIX: &str = "mantle-cas://fastcdc-bao/";

const OVERLAY_ROOT_DOMAIN_V1: &str = "chaoscontrol.cas-overlay-root.v1";
const OVERLAY_RECEIPT_DOMAIN_V1: &str = "chaoscontrol.overlay-cutoff-receipt.v1";
const BAO_LEAF_DOMAIN_V1: &str = "mantle.bao.leaf.v1";
const BAO_PARENT_DOMAIN_V1: &str = "mantle.bao.parent.v1";
const BLAKE3_HEX_LEN: usize = 64;

fn is_canonical_hex64(value: &str) -> bool {
    value.len() == BLAKE3_HEX_LEN
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn require_single_vcpu(vcpu_count: u32) -> Result<(), DescriptorError> {
    if vcpu_count != REQUIRED_VCPUS {
        return Err(DescriptorError::new(
            "invalid-smp-non-claim",
            format!(
                "deterministic VM overlay early cutoff requires vcpu_count == {REQUIRED_VCPUS}, got {vcpu_count}"
            ),
        ));
    }
    Ok(())
}

fn require_blake3_digest(field: &str, digest: &TaggedDigest) -> Result<(), DescriptorError> {
    if digest.algorithm != DigestAlgorithm::Blake3 || !is_canonical_hex64(&digest.hex) {
        return Err(DescriptorError::new(
            "invalid-blake3-digest",
            format!("{field} must be a canonical 64-char lowercase BLAKE3 digest"),
        ));
    }
    Ok(())
}

/// Compute a deterministic Bao-style Merkle outboard root commitment over `data`
/// split into 1 KiB (`BAO_LEAF_GROUP_BYTES`) leaves.
#[must_use]
pub fn compute_bao_outboard_blake3(data: &[u8]) -> String {
    if data.is_empty() {
        let mut hasher = blake3::Hasher::new();
        hasher.update(BAO_LEAF_DOMAIN_V1.as_bytes());
        hasher.update(&0u64.to_le_bytes());
        return hasher.finalize().to_hex().to_string();
    }

    let mut level: Vec<[u8; 32]> = data
        .chunks(BAO_LEAF_GROUP_BYTES)
        .enumerate()
        .map(|(idx, chunk)| {
            let mut hasher = blake3::Hasher::new();
            hasher.update(BAO_LEAF_DOMAIN_V1.as_bytes());
            let idx_u64 = u64::try_from(idx).unwrap_or(u64::MAX);
            hasher.update(&idx_u64.to_le_bytes());
            let len_u64 = u64::try_from(chunk.len()).unwrap_or(u64::MAX);
            hasher.update(&len_u64.to_le_bytes());
            hasher.update(chunk);
            *hasher.finalize().as_bytes()
        })
        .collect();

    while level.len() > 1 {
        let mut next = Vec::with_capacity(level.len().div_ceil(2));
        for pair in level.chunks(2) {
            if let [left, right] = pair {
                let mut hasher = blake3::Hasher::new();
                hasher.update(BAO_PARENT_DOMAIN_V1.as_bytes());
                hasher.update(left);
                hasher.update(right);
                next.push(*hasher.finalize().as_bytes());
            } else if let [only] = pair {
                next.push(*only);
            }
        }
        level = next;
    }

    level
        .first()
        .map(|root| blake3::Hash::from_bytes(*root).to_hex().to_string())
        .unwrap_or_default()
}

/// Host-DMA dirty page bitmap captured over guest physical memory since a base snapshot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostDmaDirtyBitmap {
    pub page_size_bytes: u32,
    pub total_pages: u64,
    pub bitmap_words: Vec<u64>,
}

impl HostDmaDirtyBitmap {
    /// Validate page geometry and extract sorted dirty page indices.
    pub fn dirty_page_indices(&self) -> Result<Vec<u64>, DescriptorError> {
        if self.page_size_bytes < DEFAULT_HOST_DMA_PAGE_BYTES
            || !self.page_size_bytes.is_power_of_two()
        {
            return Err(DescriptorError::new(
                "invalid-page-size",
                format!(
                    "page_size_bytes must be a power of two >= {DEFAULT_HOST_DMA_PAGE_BYTES}, got {}",
                    self.page_size_bytes
                ),
            ));
        }
        let required_words = self.total_pages.div_ceil(64);
        let actual_words = u64::try_from(self.bitmap_words.len()).unwrap_or(u64::MAX);
        if actual_words < required_words {
            return Err(DescriptorError::new(
                "truncated-dirty-bitmap",
                format!(
                    "bitmap_words has {actual_words} words, need at least {required_words} for {} pages",
                    self.total_pages
                ),
            ));
        }

        let mut dirty = Vec::new();
        for (word_idx, &word) in self.bitmap_words.iter().enumerate() {
            if word == 0 {
                continue;
            }
            let base_page = u64::try_from(word_idx)
                .unwrap_or(u64::MAX)
                .saturating_mul(64);
            for bit in 0u64..64 {
                if (word & (1u64 << bit)) != 0 {
                    let page = base_page.saturating_add(bit);
                    if page >= self.total_pages {
                        return Err(DescriptorError::new(
                            "dirty-bitmap-out-of-range",
                            format!(
                                "dirty bit at page {page} exceeds total_pages {}",
                                self.total_pages
                            ),
                        ));
                    }
                    dirty.push(page);
                    if dirty.len() > MAX_DIRTY_PAGES_PER_OVERLAY {
                        return Err(DescriptorError::new(
                            "dirty-page-limit-exceeded",
                            format!(
                                "dirty page count exceeds MAX_DIRTY_PAGES_PER_OVERLAY ({MAX_DIRTY_PAGES_PER_OVERLAY})"
                            ),
                        ));
                    }
                }
            }
        }
        Ok(dirty)
    }
}

/// One content-addressed host-DMA dirty memory/block overlay chunk pinned to
/// Mantle's FastCDC/Bao CAS.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DirtyBitmapChunkRef {
    pub chunk_index: u32,
    pub page_offset: u64,
    pub page_count: u32,
    pub byte_length: u64,
    pub fastcdc_blake3: String,
    pub bao_outboard_blake3: String,
    pub cas_locator: String,
}

impl DirtyBitmapChunkRef {
    /// Validate canonical hex digests, non-zero extents, and Mantle FastCDC/Bao CAS locator.
    pub fn validate(&self, page_size_bytes: u32) -> Result<(), DescriptorError> {
        if self.page_count == 0 {
            return Err(DescriptorError::new(
                "empty-dirty-chunk",
                format!("chunk {} has zero page_count", self.chunk_index),
            ));
        }
        let expected_bytes = u64::from(self.page_count).saturating_mul(u64::from(page_size_bytes));
        if self.byte_length != expected_bytes {
            return Err(DescriptorError::new(
                "chunk-length-mismatch",
                format!(
                    "chunk {} byte_length {} != page_count * page_size ({expected_bytes})",
                    self.chunk_index, self.byte_length
                ),
            ));
        }
        if !is_canonical_hex64(&self.fastcdc_blake3) {
            return Err(DescriptorError::new(
                "invalid-fastcdc-digest",
                format!("chunk {} has malformed fastcdc_blake3", self.chunk_index),
            ));
        }
        if !is_canonical_hex64(&self.bao_outboard_blake3) {
            return Err(DescriptorError::new(
                "invalid-bao-digest",
                format!(
                    "chunk {} has malformed bao_outboard_blake3",
                    self.chunk_index
                ),
            ));
        }
        let expected_locator = format!("{MANTLE_CAS_LOCATOR_PREFIX}{}", self.fastcdc_blake3);
        if self.cas_locator != expected_locator {
            return Err(DescriptorError::new(
                "invalid-cas-locator",
                format!(
                    "chunk {} cas_locator {:?} != {expected_locator:?}",
                    self.chunk_index, self.cas_locator
                ),
            ));
        }
        Ok(())
    }
}

/// Group dirty pages from `bitmap` into contiguous runs (capped at `max_pages_per_chunk`),
/// slice them from `memory_bytes`, and produce deterministic Mantle FastCDC/Bao CAS
/// [`DirtyBitmapChunkRef`] records.
pub fn chunk_dirty_bitmap_to_cas(
    bitmap: &HostDmaDirtyBitmap,
    memory_bytes: &[u8],
    max_pages_per_chunk: u32,
) -> Result<Vec<DirtyBitmapChunkRef>, DescriptorError> {
    if max_pages_per_chunk == 0 {
        return Err(DescriptorError::new(
            "invalid-max-pages-per-chunk",
            "max_pages_per_chunk must be positive".to_string(),
        ));
    }
    let dirty_pages = bitmap.dirty_page_indices()?;
    let page_size = usize::try_from(bitmap.page_size_bytes).map_err(|_| {
        DescriptorError::new(
            "page-size-overflow",
            "page_size_bytes exceeds usize".to_string(),
        )
    })?;
    let expected_mem_bytes = bitmap
        .total_pages
        .checked_mul(u64::from(bitmap.page_size_bytes))
        .ok_or_else(|| {
            DescriptorError::new("memory-size-overflow", "total memory size overflow".to_string())
        })?;
    if u64::try_from(memory_bytes.len()).unwrap_or(u64::MAX) < expected_mem_bytes {
        return Err(DescriptorError::new(
            "truncated-guest-memory",
            format!(
                "memory_bytes length {} < expected {expected_mem_bytes}",
                memory_bytes.len()
            ),
        ));
    }

    let mut chunks = Vec::new();
    let mut i = 0usize;
    while i < dirty_pages.len() {
        let start_page = dirty_pages[i];
        let mut run_pages = 1u32;
        while i + usize::try_from(run_pages).unwrap_or(usize::MAX) < dirty_pages.len()
            && run_pages < max_pages_per_chunk
        {
            let next_page = dirty_pages[i + usize::try_from(run_pages).unwrap_or(0)];
            if next_page != start_page.saturating_add(u64::from(run_pages)) {
                break;
            }
            run_pages += 1;
        }

        let start_byte = usize::try_from(start_page)
            .ok()
            .and_then(|p| p.checked_mul(page_size))
            .ok_or_else(|| {
                DescriptorError::new("offset-overflow", "chunk byte offset overflow".to_string())
            })?;
        let byte_len = usize::try_from(run_pages)
            .ok()
            .and_then(|p| p.checked_mul(page_size))
            .ok_or_else(|| {
                DescriptorError::new("length-overflow", "chunk byte length overflow".to_string())
            })?;
        let end_byte = start_byte.checked_add(byte_len).ok_or_else(|| {
            DescriptorError::new("slice-overflow", "chunk end offset overflow".to_string())
        })?;
        let slice = memory_bytes.get(start_byte..end_byte).ok_or_else(|| {
            DescriptorError::new(
                "chunk-out-of-bounds",
                format!("chunk byte range {start_byte}..{end_byte} exceeds memory buffer"),
            )
        })?;

        let fastcdc_blake3 = blake3::hash(slice).to_hex().to_string();
        let bao_outboard_blake3 = compute_bao_outboard_blake3(slice);
        let cas_locator = format!("{MANTLE_CAS_LOCATOR_PREFIX}{fastcdc_blake3}");
        let chunk_index = u32::try_from(chunks.len()).map_err(|_| {
            DescriptorError::new("chunk-index-overflow", "chunk count exceeds u32".to_string())
        })?;

        chunks.push(DirtyBitmapChunkRef {
            chunk_index,
            page_offset: start_page,
            page_count: run_pages,
            byte_length: u64::try_from(byte_len).unwrap_or(u64::MAX),
            fastcdc_blake3,
            bao_outboard_blake3,
            cas_locator,
        });
        if chunks.len() > MAX_CLOSURE_MEMBERS {
            return Err(DescriptorError::new(
                "closure-member-limit",
                format!("overlay chunk count exceeds MAX_CLOSURE_MEMBERS ({MAX_CLOSURE_MEMBERS})"),
            ));
        }
        i += usize::try_from(run_pages).unwrap_or(1);
    }

    Ok(chunks)
}

/// Cryptographic binding of a chunked [`SnapshotDescriptor`] + host-DMA dirty-bitmap
/// overlay chunks to Mantle FastCDC/Bao CAS content addressing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CasOverlaySnapshotBinding {
    pub schema: String,
    pub vcpu_count: u32,
    pub base_descriptor_id: TaggedDigest,
    pub rebased_descriptor_id: TaggedDigest,
    pub page_size_bytes: u32,
    pub dirty_page_count: u64,
    pub chunks: Vec<DirtyBitmapChunkRef>,
    pub overlay_root_digest: TaggedDigest,
}

impl CasOverlaySnapshotBinding {
    /// Bind a validated chunked [`SnapshotDescriptor`] and its host-DMA dirty-bitmap chunks
    /// to Mantle FastCDC/Bao CAS content addressing, computing the canonical `overlay_root_digest`.
    ///
    /// Fails closed unless:
    /// - `descriptor.topology.vcpu_count == REQUIRED_VCPUS` (1)
    /// - `descriptor` passes full `validate_descriptor`
    /// - `descriptor.payload.kind == ClosureKind::Chunked`
    /// - every `DirtyBitmapChunkRef` matches a `ClosureRole::SnapshotChunk` member in
    ///   `descriptor.payload.members` (by exact BLAKE3 digest and byte length).
    pub fn bind_descriptor(
        base_descriptor_id: TaggedDigest,
        descriptor: &SnapshotDescriptor,
        page_size_bytes: u32,
        chunks: Vec<DirtyBitmapChunkRef>,
    ) -> Result<Self, DescriptorError> {
        require_single_vcpu(descriptor.topology.vcpu_count)?;
        require_blake3_digest("base_descriptor_id", &base_descriptor_id)?;
        if page_size_bytes < DEFAULT_HOST_DMA_PAGE_BYTES || !page_size_bytes.is_power_of_two() {
            return Err(DescriptorError::new(
                "invalid-page-size",
                format!("invalid page_size_bytes {page_size_bytes}"),
            ));
        }

        validate_descriptor(descriptor)?;
        if descriptor.payload.kind != ClosureKind::Chunked {
            return Err(DescriptorError::new(
                "non-chunked-overlay-descriptor",
                "CAS overlay binding requires ClosureKind::Chunked payload closure".to_string(),
            ));
        }

        // Index descriptor chunk members by (digest_hex, length_bytes) to verify binding.
        let mut descriptor_chunks: BTreeMap<(&str, u64), usize> = BTreeMap::new();
        for member in &descriptor.payload.members {
            if member.role == ClosureRole::SnapshotChunk
                && member.content.digest.algorithm == DigestAlgorithm::Blake3
            {
                *descriptor_chunks
                    .entry((member.content.digest.hex.as_str(), member.content.length_bytes))
                    .or_insert(0) += 1;
            }
        }

        let mut dirty_page_count = 0u64;
        for (expected_idx, chunk) in chunks.iter().enumerate() {
            chunk.validate(page_size_bytes)?;
            let expected_idx_u32 = u32::try_from(expected_idx).unwrap_or(u32::MAX);
            if chunk.chunk_index != expected_idx_u32 {
                return Err(DescriptorError::new(
                    "unordered-overlay-chunks",
                    format!(
                        "chunk_index {} out of sequential order (expected {expected_idx_u32})",
                        chunk.chunk_index
                    ),
                ));
            }
            if !descriptor_chunks.contains_key(&(chunk.fastcdc_blake3.as_str(), chunk.byte_length))
            {
                return Err(DescriptorError::new(
                    "unbound-cas-chunk",
                    format!(
                        "chunk {} ({}) is not present in descriptor chunk closure",
                        chunk.chunk_index, chunk.fastcdc_blake3
                    ),
                ));
            }
            dirty_page_count = dirty_page_count.saturating_add(u64::from(chunk.page_count));
        }

        let rebased_descriptor_id = descriptor_identity(descriptor)?;
        let mut binding = Self {
            schema: MANTLE_FASTCDC_BAO_CAS_SCHEMA_V1.to_string(),
            vcpu_count: descriptor.topology.vcpu_count,
            base_descriptor_id,
            rebased_descriptor_id,
            page_size_bytes,
            dirty_page_count,
            chunks,
            overlay_root_digest: TaggedDigest {
                algorithm: DigestAlgorithm::Blake3,
                hex: String::new(),
            },
        };
        binding.overlay_root_digest = binding.compute_overlay_root_digest()?;
        Ok(binding)
    }

    /// Recompute the domain-separated canonical `overlay_root_digest` over
    /// `(base_descriptor_id, rebased_descriptor_id, page_size_bytes, chunks)`.
    pub fn compute_overlay_root_digest(&self) -> Result<TaggedDigest, DescriptorError> {
        require_single_vcpu(self.vcpu_count)?;
        if self.schema != MANTLE_FASTCDC_BAO_CAS_SCHEMA_V1 {
            return Err(DescriptorError::new(
                "unsupported-cas-overlay-schema",
                format!("unexpected schema {:?}", self.schema),
            ));
        }
        require_blake3_digest("base_descriptor_id", &self.base_descriptor_id)?;
        require_blake3_digest("rebased_descriptor_id", &self.rebased_descriptor_id)?;

        let mut hasher = blake3::Hasher::new();
        hasher.update(OVERLAY_ROOT_DOMAIN_V1.as_bytes());
        hasher.update(&self.vcpu_count.to_le_bytes());
        hasher.update(self.base_descriptor_id.hex.as_bytes());
        hasher.update(self.rebased_descriptor_id.hex.as_bytes());
        hasher.update(&self.page_size_bytes.to_le_bytes());
        hasher.update(&self.dirty_page_count.to_le_bytes());
        let count = u64::try_from(self.chunks.len()).unwrap_or(u64::MAX);
        hasher.update(&count.to_le_bytes());
        for chunk in &self.chunks {
            chunk.validate(self.page_size_bytes)?;
            hasher.update(&chunk.chunk_index.to_le_bytes());
            hasher.update(&chunk.page_offset.to_le_bytes());
            hasher.update(&chunk.page_count.to_le_bytes());
            hasher.update(&chunk.byte_length.to_le_bytes());
            hasher.update(chunk.fastcdc_blake3.as_bytes());
            hasher.update(chunk.bao_outboard_blake3.as_bytes());
        }
        Ok(TaggedDigest {
            algorithm: DigestAlgorithm::Blake3,
            hex: hasher.finalize().to_hex().to_string(),
        })
    }

    /// Fail-closed integrity check verifying `REQUIRED_VCPUS = 1`, chunks, and `overlay_root_digest`.
    pub fn validate(&self) -> Result<(), DescriptorError> {
        require_single_vcpu(self.vcpu_count)?;
        require_blake3_digest("overlay_root_digest", &self.overlay_root_digest)?;
        let expected = self.compute_overlay_root_digest()?;
        if self.overlay_root_digest != expected {
            return Err(DescriptorError::new(
                "overlay-root-digest-mismatch",
                format!(
                    "overlay_root_digest mismatch: expected {}, found {}",
                    expected.hex, self.overlay_root_digest.hex
                ),
            ));
        }
        Ok(())
    }
}

/// Verified prior exploration receipt keyed by `overlay_root_digest`, `schedule_seed`,
/// and `fault_recipe_blake3`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VerifiedOverlayReceipt {
    pub schema: String,
    pub vcpu_count: u32,
    pub overlay_root_digest: TaggedDigest,
    pub schedule_seed: u64,
    pub fault_recipe_blake3: String,
    pub verified_verdict_digest: String,
    pub receipt_digest: String,
}

impl VerifiedOverlayReceipt {
    /// Construct and seal a verified prior overlay exploration receipt.
    pub fn new(
        vcpu_count: u32,
        overlay_root_digest: TaggedDigest,
        schedule_seed: u64,
        fault_recipe_blake3: String,
        verified_verdict_digest: String,
    ) -> Result<Self, DescriptorError> {
        require_single_vcpu(vcpu_count)?;
        require_blake3_digest("overlay_root_digest", &overlay_root_digest)?;
        if !is_canonical_hex64(&fault_recipe_blake3) {
            return Err(DescriptorError::new(
                "invalid-fault-recipe-digest",
                "fault_recipe_blake3 must be canonical 64-char lowercase hex".to_string(),
            ));
        }
        if !is_canonical_hex64(&verified_verdict_digest) {
            return Err(DescriptorError::new(
                "invalid-verdict-digest",
                "verified_verdict_digest must be canonical 64-char lowercase hex".to_string(),
            ));
        }
        let mut receipt = Self {
            schema: OVERLAY_CUTOFF_RECEIPT_SCHEMA_V1.to_string(),
            vcpu_count,
            overlay_root_digest,
            schedule_seed,
            fault_recipe_blake3,
            verified_verdict_digest,
            receipt_digest: String::new(),
        };
        receipt.receipt_digest = receipt.compute_receipt_digest()?;
        Ok(receipt)
    }

    /// Recompute the domain-separated BLAKE3 receipt digest.
    pub fn compute_receipt_digest(&self) -> Result<String, DescriptorError> {
        require_single_vcpu(self.vcpu_count)?;
        if self.schema != OVERLAY_CUTOFF_RECEIPT_SCHEMA_V1 {
            return Err(DescriptorError::new(
                "unsupported-overlay-receipt-schema",
                format!("unexpected schema {:?}", self.schema),
            ));
        }
        require_blake3_digest("overlay_root_digest", &self.overlay_root_digest)?;
        if !is_canonical_hex64(&self.fault_recipe_blake3) {
            return Err(DescriptorError::new(
                "invalid-fault-recipe-digest",
                "fault_recipe_blake3 must be canonical 64-char lowercase hex".to_string(),
            ));
        }
        if !is_canonical_hex64(&self.verified_verdict_digest) {
            return Err(DescriptorError::new(
                "invalid-verdict-digest",
                "verified_verdict_digest must be canonical 64-char lowercase hex".to_string(),
            ));
        }
        let mut hasher = blake3::Hasher::new();
        hasher.update(OVERLAY_RECEIPT_DOMAIN_V1.as_bytes());
        hasher.update(self.schema.as_bytes());
        hasher.update(&self.vcpu_count.to_le_bytes());
        hasher.update(self.overlay_root_digest.hex.as_bytes());
        hasher.update(&self.schedule_seed.to_le_bytes());
        hasher.update(self.fault_recipe_blake3.as_bytes());
        hasher.update(self.verified_verdict_digest.as_bytes());
        Ok(hasher.finalize().to_hex().to_string())
    }

    /// Fail-closed integrity check for a prior verified receipt.
    pub fn validate(&self) -> Result<(), DescriptorError> {
        require_single_vcpu(self.vcpu_count)?;
        if !is_canonical_hex64(&self.receipt_digest) {
            return Err(DescriptorError::new(
                "invalid-receipt-digest",
                "receipt_digest must be canonical 64-char lowercase hex".to_string(),
            ));
        }
        let expected = self.compute_receipt_digest()?;
        if self.receipt_digest != expected {
            return Err(DescriptorError::new(
                "receipt-digest-mismatch",
                format!(
                    "receipt_digest mismatch: expected {expected}, found {}",
                    self.receipt_digest
                ),
            ));
        }
        Ok(())
    }
}

/// Diagnostic reason why VM-level early cutoff did not trigger.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "reason", rename_all = "snake_case")]
pub enum EarlyCutoffMissReason {
    NoPriorReceipt,
    OverlayRootDigestChanged,
    ScheduleOrFaultRecipeChanged,
}

/// VM-level early cutoff decision for a rebased chunked overlay snapshot descriptor.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum VmOverlayEarlyCutoff {
    /// Rebased overlay root digest matches a verified prior receipt for the same
    /// `(schedule_seed, fault_recipe_blake3)`: skip downstream KVM exploration.
    SkipExplorationEarlyCutoff {
        overlay_root_digest: TaggedDigest,
        matched_receipt_digest: String,
        verified_verdict_digest: String,
    },
    /// No verified prior receipt matched the rebased overlay root digest + schedule/fault
    /// tuple: downstream exploration must execute.
    RunExploration {
        overlay_root_digest: TaggedDigest,
        miss_reason: EarlyCutoffMissReason,
    },
}

/// Evaluate VM-level early cutoff for `binding` against `prior_receipts`.
///
/// Fails closed if `binding` or any receipt in `prior_receipts` fails integrity validation
/// or violates `REQUIRED_VCPUS = 1`.
pub fn evaluate_vm_early_cutoff(
    binding: &CasOverlaySnapshotBinding,
    schedule_seed: u64,
    fault_recipe_blake3: &str,
    prior_receipts: &[VerifiedOverlayReceipt],
) -> Result<VmOverlayEarlyCutoff, DescriptorError> {
    binding.validate()?;
    if !is_canonical_hex64(fault_recipe_blake3) {
        return Err(DescriptorError::new(
            "invalid-fault-recipe-digest",
            "fault_recipe_blake3 must be canonical 64-char lowercase hex".to_string(),
        ));
    }

    let mut saw_same_root = false;
    for receipt in prior_receipts {
        receipt.validate()?;
        if receipt.overlay_root_digest == binding.overlay_root_digest {
            saw_same_root = true;
            if receipt.schedule_seed == schedule_seed
                && receipt.fault_recipe_blake3 == fault_recipe_blake3
            {
                return Ok(VmOverlayEarlyCutoff::SkipExplorationEarlyCutoff {
                    overlay_root_digest: binding.overlay_root_digest.clone(),
                    matched_receipt_digest: receipt.receipt_digest.clone(),
                    verified_verdict_digest: receipt.verified_verdict_digest.clone(),
                });
            }
        }
    }

    let miss_reason = if prior_receipts.is_empty() {
        EarlyCutoffMissReason::NoPriorReceipt
    } else if saw_same_root {
        EarlyCutoffMissReason::ScheduleOrFaultRecipeChanged
    } else {
        EarlyCutoffMissReason::OverlayRootDigestChanged
    };

    Ok(VmOverlayEarlyCutoff::RunExploration {
        overlay_root_digest: binding.overlay_root_digest.clone(),
        miss_reason,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::canonical::digest_bytes;
    use crate::model::{
        ClosureMember, ContentIdentity, DeviceBackend, DeviceCohort, DeviceIdentity,
        GuestArtifact, GuestArtifactRole, PayloadClosure, RuntimeCohort, SnapshotTopology,
        CHUNK_MANIFEST_CODEC, CURRENT_PAYLOAD_CODEC, DESCRIPTOR_SCHEMA, DESCRIPTOR_VERSION,
        EXACT_ARCHITECTURE, EXACT_SNAPSHOT_PROFILE, EXACT_STATE_SCHEMA_VERSION,
        REQUIRED_KVM_OPERATIONS, SNAPSHOT_CHUNK_CODEC, VIRTIO_BLOCK_DEVICE_ID,
    };
    use crate::validation::expected_state_owners;

    fn sample_chunked_descriptor(
        vcpu_count: u32,
        chunks: &[DirtyBitmapChunkRef],
    ) -> SnapshotDescriptor {
        let topology = SnapshotTopology {
            vcpu_count,
            memory_bytes: 64 * 1024 * 1024,
            msr_indices: vec![0x10],
            devices: vec![DeviceCohort {
                identity: DeviceIdentity {
                    base_address: 0xd000_0000,
                    irq: 5,
                    device_id: VIRTIO_BLOCK_DEVICE_ID,
                },
                queue_count: 1,
                backend: DeviceBackend::Block,
            }],
        };
        let state_owners = expected_state_owners(&topology);
        let logical_bytes: u64 = chunks.iter().map(|c| c.byte_length).sum();
        let members: Vec<ClosureMember> = chunks
            .iter()
            .map(|chunk| ClosureMember {
                order: chunk.chunk_index,
                role: ClosureRole::SnapshotChunk,
                content: ContentIdentity {
                    digest: TaggedDigest {
                        algorithm: DigestAlgorithm::Blake3,
                        hex: chunk.fastcdc_blake3.clone(),
                    },
                    length_bytes: chunk.byte_length,
                    codec: SNAPSHOT_CHUNK_CODEC.to_string(),
                },
            })
            .collect();

        SnapshotDescriptor {
            schema: DESCRIPTOR_SCHEMA.to_string(),
            descriptor_version: DESCRIPTOR_VERSION,
            completeness_profile: EXACT_SNAPSHOT_PROFILE.to_string(),
            state_schema_version: EXACT_STATE_SCHEMA_VERSION,
            architecture: EXACT_ARCHITECTURE.to_string(),
            runtime: RuntimeCohort {
                runtime_build: digest_bytes(DigestAlgorithm::Blake3, b"vmm-build-wave10"),
                kvm_operations: REQUIRED_KVM_OPERATIONS
                    .iter()
                    .map(|op| (*op).to_string())
                    .collect(),
                scheduler_profile: "deterministic-round-robin-v1".to_string(),
                time_profile: "virtual-tsc-v1".to_string(),
                entropy_profile: "seeded-chacha20-v1".to_string(),
            },
            topology,
            state_owners,
            guest_artifacts: vec![GuestArtifact {
                role: GuestArtifactRole::Kernel,
                content: ContentIdentity {
                    digest: digest_bytes(DigestAlgorithm::Blake3, b"onixos-kernel-v1"),
                    length_bytes: 16,
                    codec: "elf-pvh-v1".to_string(),
                },
            }],
            payload: PayloadClosure {
                kind: ClosureKind::Chunked,
                logical_payload: ContentIdentity {
                    digest: digest_bytes(DigestAlgorithm::Blake3, b"logical-snapshot-payload"),
                    length_bytes: logical_bytes.max(1),
                    codec: CURRENT_PAYLOAD_CODEC.to_string(),
                },
                manifest: Some(ContentIdentity {
                    digest: digest_bytes(DigestAlgorithm::Blake3, b"chunk-manifest"),
                    length_bytes: 128,
                    codec: CHUNK_MANIFEST_CODEC.to_string(),
                }),
                members,
            },
        }
    }

    #[test]
    fn host_dma_dirty_bitmap_chunks_bind_to_mantle_cas_and_trigger_early_cutoff() {
        let mut memory = vec![0u8; 8 * 4096];
        // Dirty pages 1, 2 (contiguous run) and page 6 (second run).
        memory[4096..2 * 4096].fill(0xAA);
        memory[2 * 4096..3 * 4096].fill(0xBB);
        memory[6 * 4096..7 * 4096].fill(0xCC);

        let bitmap = HostDmaDirtyBitmap {
            page_size_bytes: DEFAULT_HOST_DMA_PAGE_BYTES,
            total_pages: 8,
            bitmap_words: vec![(1u64 << 1) | (1u64 << 2) | (1u64 << 6)],
        };
        let chunks = chunk_dirty_bitmap_to_cas(&bitmap, &memory, 4).expect("chunk dirty pages");
        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[0].page_offset, 1);
        assert_eq!(chunks[0].page_count, 2);
        assert_eq!(chunks[1].page_offset, 6);
        assert_eq!(chunks[1].page_count, 1);
        assert!(chunks[0].cas_locator.starts_with(MANTLE_CAS_LOCATOR_PREFIX));

        let descriptor = sample_chunked_descriptor(REQUIRED_VCPUS, &chunks);
        let base_id = digest_bytes(DigestAlgorithm::Blake3, b"base-booted-snapshot");
        let binding = CasOverlaySnapshotBinding::bind_descriptor(
            base_id.clone(),
            &descriptor,
            DEFAULT_HOST_DMA_PAGE_BYTES,
            chunks.clone(),
        )
        .expect("bind descriptor to CAS");
        assert!(binding.validate().is_ok());

        let fault_recipe = digest_bytes(DigestAlgorithm::Blake3, b"helical-recipe-1").hex;
        let verdict_digest = digest_bytes(DigestAlgorithm::Blake3, b"clean-verdict").hex;

        // Without prior receipts -> RunExploration(NoPriorReceipt).
        let miss = evaluate_vm_early_cutoff(&binding, 77, &fault_recipe, &[]).expect("miss");
        assert_eq!(
            miss,
            VmOverlayEarlyCutoff::RunExploration {
                overlay_root_digest: binding.overlay_root_digest.clone(),
                miss_reason: EarlyCutoffMissReason::NoPriorReceipt,
            }
        );

        // With matching verified prior receipt -> SkipExplorationEarlyCutoff!
        let prior = VerifiedOverlayReceipt::new(
            REQUIRED_VCPUS,
            binding.overlay_root_digest.clone(),
            77,
            fault_recipe.clone(),
            verdict_digest.clone(),
        )
        .expect("prior receipt");

        let hit = evaluate_vm_early_cutoff(&binding, 77, &fault_recipe, std::slice::from_ref(&prior))
            .expect("early cutoff hit");
        assert_eq!(
            hit,
            VmOverlayEarlyCutoff::SkipExplorationEarlyCutoff {
                overlay_root_digest: binding.overlay_root_digest.clone(),
                matched_receipt_digest: prior.receipt_digest.clone(),
                verified_verdict_digest: verdict_digest,
            }
        );

        // Changing a single dirty page byte produces a different overlay_root_digest -> RunExploration.
        let mut modified_memory = memory;
        modified_memory[6 * 4096] ^= 0x01;
        let changed_chunks =
            chunk_dirty_bitmap_to_cas(&bitmap, &modified_memory, 4).expect("rechunk");
        let changed_descriptor = sample_chunked_descriptor(REQUIRED_VCPUS, &changed_chunks);
        let changed_binding = CasOverlaySnapshotBinding::bind_descriptor(
            base_id,
            &changed_descriptor,
            DEFAULT_HOST_DMA_PAGE_BYTES,
            changed_chunks,
        )
        .expect("rebind");
        assert_ne!(
            changed_binding.overlay_root_digest,
            binding.overlay_root_digest
        );
        let changed_eval =
            evaluate_vm_early_cutoff(&changed_binding, 77, &fault_recipe, &[prior]).expect("eval");
        assert_eq!(
            changed_eval,
            VmOverlayEarlyCutoff::RunExploration {
                overlay_root_digest: changed_binding.overlay_root_digest,
                miss_reason: EarlyCutoffMissReason::OverlayRootDigestChanged,
            }
        );
    }

    #[test]
    fn cas_overlay_binding_rejects_smp_and_unbound_chunks_fail_closed() {
        let memory = vec![0x42u8; 4 * 4096];
        let bitmap = HostDmaDirtyBitmap {
            page_size_bytes: DEFAULT_HOST_DMA_PAGE_BYTES,
            total_pages: 4,
            bitmap_words: vec![1u64],
        };
        let chunks = chunk_dirty_bitmap_to_cas(&bitmap, &memory, 4).expect("chunks");
        let base_id = digest_bytes(DigestAlgorithm::Blake3, b"base");

        // Multi-vCPU descriptor fails closed with invalid-smp-non-claim.
        let smp_descriptor = sample_chunked_descriptor(2, &chunks);
        let smp_err = CasOverlaySnapshotBinding::bind_descriptor(
            base_id.clone(),
            &smp_descriptor,
            DEFAULT_HOST_DMA_PAGE_BYTES,
            chunks.clone(),
        )
        .expect_err("SMP must fail closed");
        assert_eq!(smp_err.code(), "invalid-smp-non-claim");

        // Unbound chunk digest not present in descriptor fails closed.
        let descriptor = sample_chunked_descriptor(REQUIRED_VCPUS, &chunks);
        let mut rogue_chunks = chunks;
        let rogue_digest = digest_bytes(DigestAlgorithm::Blake3, b"rogue").hex;
        rogue_chunks[0].fastcdc_blake3 = rogue_digest.clone();
        rogue_chunks[0].cas_locator = format!("{MANTLE_CAS_LOCATOR_PREFIX}{rogue_digest}");
        let err = CasOverlaySnapshotBinding::bind_descriptor(
            base_id,
            &descriptor,
            DEFAULT_HOST_DMA_PAGE_BYTES,
            rogue_chunks,
        )
        .expect_err("unbound chunk must fail closed");
        assert_eq!(err.code(), "unbound-cas-chunk");
    }
}
