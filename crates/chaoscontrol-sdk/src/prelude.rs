//! Prelude — convenient re-exports for ChaosControl SDK.
//!
//! ```rust,ignore
//! use chaoscontrol_sdk::prelude::*;
//! use serde_json::json;
//!
//! chaoscontrol_init();
//! setup_complete(&json!({"nodes": 3}));
//!
//! cc_assert_always!(leader_id < 3, "valid leader");
//! cc_assert_sometimes!(write_ok, "write succeeded");
//!
//! let choice = random_choice_index(10);
//! ```

// ── Init ─────────────────────────────────────────────────────────────
pub use crate::chaoscontrol_init as antithesis_init;
pub use crate::{chaoscontrol_init, is_in_vm, is_local_output};

// ── Guest runtime ────────────────────────────────────────────────────
#[cfg(feature = "full")]
pub use crate::runtime::guest_init;

// ── Assertion functions ──────────────────────────────────────────────
pub use crate::assert::assert_raw;
pub use crate::assert::{AssertType, AssertionKind};
#[cfg(feature = "full")]
pub use crate::cc_branch_marker;
#[cfg(feature = "full")]
pub use crate::cc_guidance_json;
pub use crate::{cc_guidance_maximize, cc_guidance_minimize};

// ── Assertion macros ─────────────────────────────────────────────────
pub use crate::{
    // Core
    cc_assert_always,
    cc_assert_always_any,
    cc_assert_always_category,
    // Always comparisons
    cc_assert_always_eq,
    cc_assert_always_err,
    cc_assert_always_ge,
    cc_assert_always_greater_than,
    cc_assert_always_greater_than_or_equal_to,
    cc_assert_always_gt,
    cc_assert_always_le,
    cc_assert_always_less_than,
    cc_assert_always_less_than_or_equal_to,
    cc_assert_always_lt,
    cc_assert_always_ne,
    // Result assertions
    cc_assert_always_ok,
    cc_assert_always_or_unreachable,
    cc_assert_always_some,
    cc_assert_always_stable,
    // Implication
    cc_assert_implies,
    cc_assert_raw,
    cc_assert_reachable,
    cc_assert_reachable_category,
    cc_assert_reachable_stable,
    cc_assert_sometimes,
    cc_assert_sometimes_all,
    cc_assert_sometimes_category,
    // Sometimes comparisons
    cc_assert_sometimes_eq,
    cc_assert_sometimes_err,
    cc_assert_sometimes_ge,
    cc_assert_sometimes_greater_than,
    cc_assert_sometimes_greater_than_or_equal_to,
    cc_assert_sometimes_gt,
    cc_assert_sometimes_le,
    cc_assert_sometimes_less_than,
    cc_assert_sometimes_less_than_or_equal_to,
    cc_assert_sometimes_lt,
    cc_assert_sometimes_ne,
    cc_assert_sometimes_ok,
    cc_assert_sometimes_some,
    cc_assert_sometimes_stable,
    cc_assert_unreachable,
    cc_assert_unreachable_category,
    cc_assert_unreachable_stable,
};

// ── Antithesis-named aliases ─────────────────────────────────────────
pub use crate::{
    cc_assert_always as assert_always, cc_assert_always_greater_than as assert_always_greater_than,
    cc_assert_always_greater_than_or_equal_to as assert_always_greater_than_or_equal_to,
    cc_assert_always_less_than as assert_always_less_than,
    cc_assert_always_less_than_or_equal_to as assert_always_less_than_or_equal_to,
    cc_assert_always_or_unreachable as assert_always_or_unreachable,
    cc_assert_always_some as assert_always_some, cc_assert_reachable as assert_reachable,
    cc_assert_sometimes as assert_sometimes, cc_assert_sometimes_all as assert_sometimes_all,
    cc_assert_sometimes_greater_than as assert_sometimes_greater_than,
    cc_assert_sometimes_greater_than_or_equal_to as assert_sometimes_greater_than_or_equal_to,
    cc_assert_sometimes_less_than as assert_sometimes_less_than,
    cc_assert_sometimes_less_than_or_equal_to as assert_sometimes_less_than_or_equal_to,
    cc_assert_unreachable as assert_unreachable,
};

// ── Lifecycle and random modules ─────────────────────────────────────
pub use crate::lifecycle::{send_event, setup_complete};
#[cfg(feature = "full")]
pub use crate::marker::branch_marker;
pub use crate::resources::memory_ceiling_bytes;
#[cfg(all(feature = "full", target_os = "linux"))]
pub use crate::{fs, net};
pub use crate::{lifecycle, random};

// ── Random ───────────────────────────────────────────────────────────
pub use crate::random::{
    fill_bytes, get_random, random_choice, random_choice_index, ChaosControlRng,
};

// ── Workload harness ─────────────────────────────────────────────────
#[cfg(feature = "full")]
pub use crate::workload::{
    LocalDryRunReport, WorkloadAdapterIdentity, WorkloadEvidenceClass, WorkloadHarness,
};

// ── Re-export serde_json for json!() macro convenience ───────────────
#[cfg(feature = "full")]
pub use serde_json;
#[cfg(feature = "full")]
pub use serde_json::json;
