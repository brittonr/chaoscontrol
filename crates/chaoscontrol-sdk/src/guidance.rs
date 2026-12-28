//! Antithesis-compatible guidance records.
//!
//! Guidance reports the values behind a property so an explorer can prefer
//! extreme violations. ChaosControl records the same `antithesis_guidance`
//! JSON shape as a structured event and emits linked guidance declarations
//! at initialization.

use core::sync::atomic::{AtomicU64, Ordering};
use serde_json::Value;

/// Guidance record classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum GuidanceType {
    Numeric,
    Boolean,
    Json,
}

/// One guidance site collected at compile time.
pub struct GuidanceCatalogEntry {
    pub id: u32,
    pub kind: crate::assert::AssertionKind,
    pub message: &'static str,
    pub guidance_type: GuidanceType,
    pub maximize: bool,
    pub class: &'static str,
    pub function: fn() -> &'static str,
    pub file: &'static str,
    pub line: u32,
    pub column: u32,
    pub standalone: bool,
}

/// Every guidance site in the linked guest.
#[linkme::distributed_slice]
pub static GUIDANCE_CATALOG: [GuidanceCatalogEntry];

#[doc(hidden)]
#[macro_export]
macro_rules! __cc_register_guidance {
    ($id:expr, $kind:expr, $msg:expr, $guidance_type:expr, $maximize:expr, $class:expr, $file:expr, $line:expr, $column:expr) => {
        fn __cc_guidance_function_name() -> &'static str {
            fn __cc_guidance_probe() {}
            let name = ::core::any::type_name_of_val(&__cc_guidance_probe);
            &name[..name.len() - "::__cc_guidance_function_name::__cc_guidance_probe".len()]
        }
        const _: () = {
            #[$crate::linkme::distributed_slice($crate::guidance::GUIDANCE_CATALOG)]
            #[linkme(crate = $crate::linkme)]
            static _GUIDANCE_ENTRY: $crate::guidance::GuidanceCatalogEntry =
                $crate::guidance::GuidanceCatalogEntry {
                    id: $id,
                    kind: $kind,
                    message: $msg,
                    guidance_type: $guidance_type,
                    maximize: $maximize,
                    class: $class,
                    function: __cc_guidance_function_name as fn() -> &'static str,
                    file: $file,
                    line: $line,
                    column: $column,
                    standalone: false,
                };
        };
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! __cc_register_standalone_guidance {
    ($id:expr, $msg:expr, $guidance_type:expr, $maximize:expr, $class:expr, $file:expr, $line:expr, $column:expr) => {
        const _: &str = $msg;
        fn __cc_guidance_function_name() -> &'static str {
            fn __cc_guidance_probe() {}
            let name = ::core::any::type_name_of_val(&__cc_guidance_probe);
            &name[..name.len() - "::__cc_guidance_function_name::__cc_guidance_probe".len()]
        }
        const _: () = {
            #[$crate::linkme::distributed_slice($crate::guidance::GUIDANCE_CATALOG)]
            #[linkme(crate = $crate::linkme)]
            static _GUIDANCE_ENTRY: $crate::guidance::GuidanceCatalogEntry =
                $crate::guidance::GuidanceCatalogEntry {
                    id: $id,
                    kind: $crate::assert::AssertionKind::Sometimes,
                    message: $msg,
                    guidance_type: $guidance_type,
                    maximize: $maximize,
                    class: $class,
                    function: __cc_guidance_function_name as fn() -> &'static str,
                    file: $file,
                    line: $line,
                    column: $column,
                    standalone: true,
                };
        };
    };
}

/// Difference between two operands, used for numeric guidance watermarks.
pub trait GuidanceDiff {
    /// Signed distance from `other` to `self`.
    fn diff(&self, other: &Self) -> f64;
}

macro_rules! impl_diff_unsigned {
    ($($t:ty)*) => {$(
        impl GuidanceDiff for $t {
            fn diff(&self, other: &Self) -> f64 {
                if self < other {
                    -((*other - *self) as f64)
                } else {
                    (*self - *other) as f64
                }
            }
        }
    )*};
}

impl_diff_unsigned! { usize u8 u16 u32 u64 u128 }

macro_rules! impl_diff_signed {
    ($(($t:ty, $unsigned:ty))*) => {$(
        impl GuidanceDiff for $t {
            fn diff(&self, other: &Self) -> f64 {
                if self < other {
                    -((*other as $unsigned).wrapping_sub(*self as $unsigned) as f64)
                } else {
                    ((*self as $unsigned).wrapping_sub(*other as $unsigned)) as f64
                }
            }
        }
    )*};
}

impl_diff_signed! { (isize, usize) (i8, u8) (i16, u16) (i32, u32) (i64, u64) (i128, u128) }

macro_rules! impl_diff_float {
    ($($t:ty)*) => {$(
        impl GuidanceDiff for $t {
            fn diff(&self, other: &Self) -> f64 {
                ((*self - *other) as f64)
            }
        }
    )*};
}

impl_diff_float! { f32 f64 }

/// Zero baseline for single-operand numeric guidance macros
/// (`cc_guidance_maximize!(value, "msg")` / `cc_guidance_minimize!(value, "msg")`).
pub trait GuidanceZero: GuidanceDiff + Sized {
    /// Return the zero baseline value of the same numeric type as `self`.
    fn zero_for(&self) -> Self;
}

macro_rules! impl_zero_int {
    ($($t:ty)*) => {$(
        impl GuidanceZero for $t {
            fn zero_for(&self) -> Self {
                0
            }
        }
    )*};
}

impl_zero_int! { usize u8 u16 u32 u64 u128 isize i8 i16 i32 i64 i128 }

macro_rules! impl_zero_float {
    ($($t:ty)*) => {$(
        impl GuidanceZero for $t {
            fn zero_for(&self) -> Self {
                0.0
            }
        }
    )*};
}

impl_zero_float! { f32 f64 }

/// Per-site watermark that emits only new extremal values.
pub struct NumericGuard<const MAXIMIZE: bool> {
    bits: AtomicU64,
}

impl<const MAXIMIZE: bool> NumericGuard<MAXIMIZE> {
    /// Create a guard initialized to the opposite extreme.
    pub const fn new() -> Self {
        let initial = if MAXIMIZE {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        };
        Self {
            bits: AtomicU64::new(initial.to_bits()),
        }
    }

    /// Return true when `value` is a finite new extreme for this site.
    ///
    /// Non-finite values (`NaN`, `+inf`, `-inf`) are rejected without updating
    /// the watermark so they cannot cause emission storms or emit JSON `null`.
    pub fn should_emit(&self, value: f64) -> bool {
        if !value.is_finite() {
            return false;
        }
        loop {
            let current_bits = self.bits.load(Ordering::Relaxed);
            let current = f64::from_bits(current_bits);
            let more_extreme = if MAXIMIZE {
                value > current
            } else {
                value < current
            };
            if !more_extreme {
                return false;
            }
            if self
                .bits
                .compare_exchange_weak(
                    current_bits,
                    value.to_bits(),
                    Ordering::SeqCst,
                    Ordering::Relaxed,
                )
                .is_ok()
            {
                return true;
            }
        }
    }
}

impl<const MAXIMIZE: bool> Default for NumericGuard<MAXIMIZE> {
    fn default() -> Self {
        Self::new()
    }
}

/// Emit one numeric guidance record.
#[allow(clippy::too_many_arguments)]
pub fn emit_numeric(
    id: u32,
    kind: crate::assert::AssertionKind,
    message: &str,
    class: &str,
    function: &str,
    file: &str,
    begin_line: u32,
    begin_column: u32,
    maximize: bool,
    guidance_data: Value,
) {
    emit(
        id,
        kind,
        GuidanceType::Numeric,
        message,
        class,
        function,
        file,
        begin_line,
        begin_column,
        maximize,
        guidance_data,
        true,
    );
}

/// Emit one boolean guidance record.
#[allow(clippy::too_many_arguments)]
pub fn emit_boolean(
    id: u32,
    kind: crate::assert::AssertionKind,
    message: &str,
    class: &str,
    function: &str,
    file: &str,
    begin_line: u32,
    begin_column: u32,
    maximize: bool,
    guidance_data: Value,
) {
    emit(
        id,
        kind,
        GuidanceType::Boolean,
        message,
        class,
        function,
        file,
        begin_line,
        begin_column,
        maximize,
        guidance_data,
        true,
    );
}

/// Emit one JSON guidance record bound to a catalog assertion site.
#[allow(clippy::too_many_arguments)]
pub fn emit_json(
    id: u32,
    kind: crate::assert::AssertionKind,
    message: &str,
    class: &str,
    function: &str,
    file: &str,
    begin_line: u32,
    begin_column: u32,
    maximize: bool,
    guidance_data: Value,
) {
    emit(
        id,
        kind,
        GuidanceType::Json,
        message,
        class,
        function,
        file,
        begin_line,
        begin_column,
        maximize,
        guidance_data,
        true,
    );
}

/// Emit JSON guidance bound to a stable namespace/key assertion identity.
///
/// The namespace, key, kind and message must match an accepted assertion.
/// Compact alias collisions do not affect this lookup; unresolved sites emit
/// no observation.
// r[impl chaoscontrol.stable_json_guidance.binding]
// r[impl chaoscontrol.stable_json_guidance.rejection]
#[allow(clippy::too_many_arguments)]
pub fn emit_json_with_key(
    namespace: &str,
    key: &str,
    kind: crate::assert::AssertionKind,
    message: &str,
    class: &str,
    function: &str,
    file: &str,
    begin_line: u32,
    begin_column: u32,
    maximize: bool,
    guidance_data: Value,
) {
    crate::internal::init();
    let Some(identity) = crate::assertion_catalog::resolve_stable(namespace, key, kind, message)
    else {
        return;
    };
    emit_bound(
        identity,
        GuidanceType::Json,
        message,
        class,
        function,
        file,
        begin_line,
        begin_column,
        maximize,
        guidance_data,
        true,
    );
}

/// Emit JSON guidance for an existing stable assertion site.
///
/// The `namespace`/`key` pair must match a compiled stable assertion with
/// the same kind and message.
#[doc(hidden)]
#[macro_export]
macro_rules! cc_guidance_json {
    ($namespace:expr, $key:expr, $kind:expr, $message:expr, $maximize:expr, $data:expr) => {{
        fn __cc_json_guidance_function_name() -> &'static str {
            fn __cc_json_guidance_probe() {}
            let name = ::core::any::type_name_of_val(&__cc_json_guidance_probe);
            &name[..name.len()
                - "::__cc_json_guidance_function_name::__cc_json_guidance_probe".len()]
        }
        $crate::guidance::emit_json_with_key(
            $namespace,
            $key,
            $kind,
            $message,
            module_path!(),
            __cc_json_guidance_function_name(),
            file!(),
            line!(),
            column!(),
            $maximize,
            $data,
        );
    }};
}

/// Emit one standalone numeric guidance record (not bound to an assertion site).
#[allow(clippy::too_many_arguments)]
pub fn emit_standalone_numeric(
    message: &str,
    class: &str,
    function: &str,
    file: &str,
    begin_line: u32,
    begin_column: u32,
    maximize: bool,
    guidance_data: Value,
) {
    crate::internal::init();
    emit_standalone(
        GuidanceType::Numeric,
        message,
        class,
        function,
        file,
        begin_line,
        begin_column,
        maximize,
        guidance_data,
        true,
    );
}

/// Emit the initialization-time record for one guidance site.
pub fn emit_catalog_record(entry: &GuidanceCatalogEntry) {
    if entry.standalone {
        emit_standalone(
            entry.guidance_type,
            entry.message,
            entry.class,
            (entry.function)(),
            entry.file,
            entry.line,
            entry.column,
            entry.maximize,
            Value::Null,
            false,
        );
    } else {
        emit(
            entry.id,
            entry.kind,
            entry.guidance_type,
            entry.message,
            entry.class,
            (entry.function)(),
            entry.file,
            entry.line,
            entry.column,
            entry.maximize,
            Value::Null,
            false,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_standalone(
    guidance_type: GuidanceType,
    message: &str,
    class: &str,
    function: &str,
    file: &str,
    begin_line: u32,
    begin_column: u32,
    maximize: bool,
    guidance_data: Value,
    hit: bool,
) {
    let record = serde_json::json!({
        "guidance_type": guidance_type,
        "message": message,
        "id": message,
        "location": {
            "class": class,
            "function": function,
            "file": file,
            "begin_line": begin_line,
            "begin_column": begin_column,
        },
        "maximize": maximize,
        "guidance_data": guidance_data,
        "hit": hit,
    });
    crate::lifecycle::send_event_uninitialized("antithesis_guidance", &record);
}

#[allow(clippy::too_many_arguments)]
fn emit(
    id: u32,
    kind: crate::assert::AssertionKind,
    guidance_type: GuidanceType,
    message: &str,
    class: &str,
    function: &str,
    file: &str,
    begin_line: u32,
    begin_column: u32,
    maximize: bool,
    guidance_data: Value,
    hit: bool,
) {
    if hit {
        crate::internal::init();
    }
    let Some(identity) = crate::assertion_catalog::resolve_compatibility(id, kind, message) else {
        return;
    };
    emit_bound(
        identity,
        guidance_type,
        message,
        class,
        function,
        file,
        begin_line,
        begin_column,
        maximize,
        guidance_data,
        hit,
    );
}

#[allow(clippy::too_many_arguments)]
fn emit_bound(
    identity: crate::assertion_catalog::BoundIdentity,
    guidance_type: GuidanceType,
    message: &str,
    class: &str,
    function: &str,
    file: &str,
    begin_line: u32,
    begin_column: u32,
    maximize: bool,
    guidance_data: Value,
    hit: bool,
) {
    let record = serde_json::json!({
        "guidance_type": guidance_type,
        "message": message,
        "id": message,
        "location": {
            "class": class,
            "function": function,
            "file": file,
            "begin_line": begin_line,
            "begin_column": begin_column,
        },
        "maximize": maximize,
        "guidance_data": guidance_data,
        "hit": hit,
        "identity_version": chaoscontrol_protocol::identity::ASSERTION_IDENTITY_VERSION,
        "catalog_token": identity.catalog_token,
        "assertion_fingerprint": identity.fingerprint,
        "catalog_status": "accepted",
    });
    crate::lifecycle::send_event_uninitialized("antithesis_guidance", &record);
}

/// Emit numeric guidance when the per-site watermark accepts `value`.
#[doc(hidden)]
#[macro_export]
macro_rules! __cc_numeric_guidance {
    ($left:ident, $right:ident, $message:expr, $maximize:literal, $file:expr, $line:expr, $column:expr, $class:expr, $kind:expr, $id:expr) => {{
        static __CC_GUARD: $crate::guidance::NumericGuard<$maximize> =
            $crate::guidance::NumericGuard::new();
        let __cc_diff = $crate::guidance::GuidanceDiff::diff(&$left, &$right);
        if __CC_GUARD.should_emit(__cc_diff) {
            $crate::guidance::emit_numeric(
                $id,
                $kind,
                $message,
                $class,
                __cc_guidance_function_name(),
                $file,
                $line,
                $column,
                $maximize,
                $crate::serde_json::json!({
                    "left": $left,
                    "right": $right,
                }),
            );
        }
    }};
}

/// Emit boolean guidance for named conditions.
#[doc(hidden)]
#[macro_export]
macro_rules! __cc_boolean_guidance {
    ($message:expr, $maximize:literal, {$($name:ident: $cond:expr),* $(,)?}, $file:expr, $line:expr, $column:expr, $class:expr, $kind:expr, $id:expr) => {{
        let __cc_guidance = $crate::serde_json::json!({
            $(::core::stringify!($name): $cond,)*
        });
        $crate::guidance::emit_boolean(
            $id,
            $kind,
            $message,
            $class,
            __cc_guidance_function_name(),
            $file,
            $line,
            $column,
            $maximize,
            __cc_guidance,
        );
    }};
}

#[doc(hidden)]
#[macro_export]
macro_rules! __cc_standalone_numeric_guidance {
    ($left:ident, $right:ident, $message:expr, $maximize:literal, $file:expr, $line:expr, $column:expr, $class:expr) => {{
        static __CC_GUARD: $crate::guidance::NumericGuard<$maximize> =
            $crate::guidance::NumericGuard::new();
        let __cc_diff = $crate::guidance::GuidanceDiff::diff(&$left, &$right);
        if __CC_GUARD.should_emit(__cc_diff) {
            $crate::guidance::emit_standalone_numeric(
                $message,
                $class,
                __cc_guidance_function_name(),
                $file,
                $line,
                $column,
                $maximize,
                $crate::serde_json::json!({
                    "left": $left,
                    "right": $right,
                }),
            );
        }
    }};
}

/// Emit standalone numeric hill-climbing guidance instructing the explorer to
/// maximize `value` (2-arg form, compared against `0`) or `left - right`
/// (3-arg form).
///
/// Registers the guidance site in [`GUIDANCE_CATALOG`] and uses a per-site
/// [`NumericGuard`] watermark so only strictly larger values emit runtime
/// `antithesis_guidance` (`hit: true`) records.
///
/// ```rust,ignore
/// cc_guidance_maximize!(ledger_generations, "max persisted ledger generations");
/// cc_guidance_maximize!(inflight_ops, baseline_ops, "max concurrent inflight delta");
/// ```
#[macro_export]
macro_rules! cc_guidance_maximize {
    ($value:expr, $message:expr $(,)?) => {{
        const _ID: u32 =
            $crate::assert::location_id(concat!(file!(), ":", line!(), ":", column!()));
        $crate::__cc_register_standalone_guidance!(
            _ID,
            $message,
            $crate::guidance::GuidanceType::Numeric,
            true,
            module_path!(),
            file!(),
            line!(),
            column!()
        );
        let __cc_left = $value;
        let __cc_right = $crate::guidance::GuidanceZero::zero_for(&__cc_left);
        $crate::__cc_standalone_numeric_guidance!(
            __cc_left,
            __cc_right,
            $message,
            true,
            file!(),
            line!(),
            column!(),
            module_path!()
        );
    }};
    ($left:expr, $right:expr, $message:expr $(,)?) => {{
        const _ID: u32 =
            $crate::assert::location_id(concat!(file!(), ":", line!(), ":", column!()));
        $crate::__cc_register_standalone_guidance!(
            _ID,
            $message,
            $crate::guidance::GuidanceType::Numeric,
            true,
            module_path!(),
            file!(),
            line!(),
            column!()
        );
        let __cc_left = $left;
        let __cc_right = $right;
        $crate::__cc_standalone_numeric_guidance!(
            __cc_left,
            __cc_right,
            $message,
            true,
            file!(),
            line!(),
            column!(),
            module_path!()
        );
    }};
}

/// Emit standalone numeric hill-climbing guidance instructing the explorer to
/// minimize `value` (2-arg form, compared against `0`) or `left - right`
/// (3-arg form).
///
/// Registers the guidance site in [`GUIDANCE_CATALOG`] and uses a per-site
/// [`NumericGuard`] watermark so only strictly smaller values emit runtime
/// `antithesis_guidance` (`hit: true`) records.
///
/// ```rust,ignore
/// cc_guidance_minimize!(retry_budget_remaining, "min remaining retry budget");
/// cc_guidance_minimize!(free_slots, total_slots, "min free slot headroom");
/// ```
#[macro_export]
macro_rules! cc_guidance_minimize {
    ($value:expr, $message:expr $(,)?) => {{
        const _ID: u32 =
            $crate::assert::location_id(concat!(file!(), ":", line!(), ":", column!()));
        $crate::__cc_register_standalone_guidance!(
            _ID,
            $message,
            $crate::guidance::GuidanceType::Numeric,
            false,
            module_path!(),
            file!(),
            line!(),
            column!()
        );
        let __cc_left = $value;
        let __cc_right = $crate::guidance::GuidanceZero::zero_for(&__cc_left);
        $crate::__cc_standalone_numeric_guidance!(
            __cc_left,
            __cc_right,
            $message,
            false,
            file!(),
            line!(),
            column!(),
            module_path!()
        );
    }};
    ($left:expr, $right:expr, $message:expr $(,)?) => {{
        const _ID: u32 =
            $crate::assert::location_id(concat!(file!(), ":", line!(), ":", column!()));
        $crate::__cc_register_standalone_guidance!(
            _ID,
            $message,
            $crate::guidance::GuidanceType::Numeric,
            false,
            module_path!(),
            file!(),
            line!(),
            column!()
        );
        let __cc_left = $left;
        let __cc_right = $right;
        $crate::__cc_standalone_numeric_guidance!(
            __cc_left,
            __cc_right,
            $message,
            false,
            file!(),
            line!(),
            column!(),
            module_path!()
        );
    }};
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guidance_zero_and_diff_cover_all_numeric_primitives() {
        assert_eq!(GuidanceZero::zero_for(&7usize), 0usize);
        assert_eq!(GuidanceZero::zero_for(&7u64), 0u64);
        assert_eq!(GuidanceZero::zero_for(&7u32), 0u32);
        assert_eq!(GuidanceZero::zero_for(&-7i64), 0i64);
        assert_eq!(GuidanceZero::zero_for(&-7i32), 0i32);
        assert_eq!(GuidanceZero::zero_for(&3.5f64), 0.0f64);
        assert_eq!(GuidanceZero::zero_for(&3.5f32), 0.0f32);

        assert_eq!(GuidanceDiff::diff(&5usize, &0usize), 5.0);
        assert_eq!(GuidanceDiff::diff(&-4i64, &0i64), -4.0);
        assert_eq!(GuidanceDiff::diff(&2.25f64, &0.0f64), 2.25);
    }

    #[test]
    fn numeric_guard_rejects_non_finite_without_corrupting_watermarks() {
        let max_guard = NumericGuard::<true>::new();
        assert!(!max_guard.should_emit(f64::NAN));
        assert!(!max_guard.should_emit(f64::INFINITY));
        assert!(!max_guard.should_emit(f64::NEG_INFINITY));

        assert!(max_guard.should_emit(-10.0));
        assert!(!max_guard.should_emit(-10.0));
        assert!(!max_guard.should_emit(-20.0));
        assert!(!max_guard.should_emit(f64::NAN));
        assert!(!max_guard.should_emit(f64::INFINITY));
        assert!(!max_guard.should_emit(f64::NEG_INFINITY));
        assert!(max_guard.should_emit(0.0));
        assert!(!max_guard.should_emit(0.0));
        assert!(max_guard.should_emit(42.5));

        let min_guard = NumericGuard::<false>::new();
        assert!(!min_guard.should_emit(f64::NAN));
        assert!(!min_guard.should_emit(f64::INFINITY));
        assert!(!min_guard.should_emit(f64::NEG_INFINITY));

        assert!(min_guard.should_emit(10.0));
        assert!(!min_guard.should_emit(10.0));
        assert!(!min_guard.should_emit(20.0));
        assert!(!min_guard.should_emit(f64::NAN));
        assert!(!min_guard.should_emit(f64::INFINITY));
        assert!(!min_guard.should_emit(f64::NEG_INFINITY));
        assert!(min_guard.should_emit(0.0));
        assert!(!min_guard.should_emit(0.0));
        assert!(min_guard.should_emit(-42.5));
    }
}
