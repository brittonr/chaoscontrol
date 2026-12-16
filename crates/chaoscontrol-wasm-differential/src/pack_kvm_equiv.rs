//! Derive-the-World Wave 10: Differential equivalence verification of Lattice WASM
//! Operation Packs (`b3:<64 hex>`) and `spacewasm-molten-abi-bundle` workloads against
//! native single-vCPU KVM execution (`REQUIRED_VCPUS = 1`).
//!
//! Fails closed on any observable semantic divergence (exit code, return values, trap
//! class, hostcall transcript digest, final linear memory digest, output stream digest,
//! or canonical state digest) and on any SMP non-claim violation (`vcpu_count != 1`).

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::full_abi::MOLTEN_ABI;

/// Strict single-vCPU requirement for native KVM differential execution.
pub const REQUIRED_VCPUS: u32 = 1;

/// Canonical schema identifier for WASM-vs-KVM differential equivalence reports.
pub const PACK_KVM_EQUIV_SCHEMA_V1: &str = "chaoscontrol.wasm-kvm-equiv-report.v1";

/// Required prefix for Lattice WASM Operation Pack content digests (`b3:<64 hex>`).
pub const LATTICE_WASM_PACK_PREFIX: &str = "b3:";

/// Canonical bundle kind tag for `spacewasm-molten-abi-bundle`.
pub const SPACEWASM_MOLTEN_ABI_BUNDLE_KIND: &str = "spacewasm-molten-abi-bundle";

const BLAKE3_HEX_LEN: usize = 64;
const MAX_TEXT_BYTES: usize = 256;
const PACK_KVM_EQUIV_REPORT_DOMAIN_V1: &str = "chaoscontrol.wasm-kvm-equiv-report.v1";

/// Returns `true` iff `value` is a canonical 64-character lowercase hex BLAKE3 digest.
#[must_use]
pub fn is_canonical_hex64(value: &str) -> bool {
    value.len() == BLAKE3_HEX_LEN
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// Returns `true` iff `value` is a canonical `b3:<64 lowercase hex>` Lattice pack digest.
#[must_use]
pub fn is_lattice_pack_digest(value: &str) -> bool {
    value
        .strip_prefix(LATTICE_WASM_PACK_PREFIX)
        .is_some_and(is_canonical_hex64)
}

fn validate_text(field: &'static str, value: &str) -> Result<(), PackKvmEquivError> {
    if value.trim().is_empty()
        || value.len() > MAX_TEXT_BYTES
        || value.bytes().any(|b| b.is_ascii_control())
    {
        return Err(PackKvmEquivError::InvalidField { field });
    }
    Ok(())
}

/// Validation and fail-closed equivalence errors for WASM-vs-KVM verification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PackKvmEquivError {
    /// Input identifier or metadata field was empty, oversized, or contained control bytes.
    InvalidField { field: &'static str },
    /// Lattice WASM Operation Pack digest was not canonical `b3:<64 lowercase hex>`.
    InvalidLatticePackDigest { found: String },
    /// Digest field was not canonical 64-character lowercase hex BLAKE3.
    InvalidHexDigest { field: &'static str },
    /// `spacewasm-molten-abi-bundle` declared an unsupported ABI identifier.
    UnsupportedMoltenAbi { expected: &'static str, found: String },
    /// Report schema version did not match [`PACK_KVM_EQUIV_SCHEMA_V1`].
    UnsupportedSchema { expected: &'static str, found: String },
    /// Report digest did not match the recomputed canonical BLAKE3 commitment.
    ReportDigestMismatch { expected: String, found: String },
    /// Strict SMP non-claim violation (`vcpu_count != REQUIRED_VCPUS`).
    InvalidSmpNonClaim {
        observed_vcpu_count: u32,
        required_vcpus: u32,
    },
    /// Observable divergence between WASM and native KVM execution.
    ExecutionDiverged { divergence_count: usize },
}

impl fmt::Display for PackKvmEquivError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidField { field } => {
                write!(formatter, "invalid field {field}: must be bounded printable text")
            }
            Self::InvalidLatticePackDigest { found } => write!(
                formatter,
                "invalid Lattice WASM Operation Pack digest {found:?}: expected b3:<64 lowercase hex>"
            ),
            Self::InvalidHexDigest { field } => write!(
                formatter,
                "{field}: expected canonical 64-char lowercase hex BLAKE3 digest"
            ),
            Self::UnsupportedMoltenAbi { expected, found } => write!(
                formatter,
                "unsupported Molten ABI {found:?}: expected {expected:?}"
            ),
            Self::UnsupportedSchema { expected, found } => write!(
                formatter,
                "unsupported schema {found:?}: expected {expected:?}"
            ),
            Self::ReportDigestMismatch { expected, found } => write!(
                formatter,
                "report_digest_blake3 mismatch: expected {expected}, found {found}"
            ),
            Self::InvalidSmpNonClaim {
                observed_vcpu_count,
                required_vcpus,
            } => write!(
                formatter,
                "invalid SMP non-claim: WASM-vs-KVM equivalence requires vcpu_count == {required_vcpus}, got {observed_vcpu_count}"
            ),
            Self::ExecutionDiverged { divergence_count } => write!(
                formatter,
                "WASM-vs-KVM execution diverged on {divergence_count} observable field(s)"
            ),
        }
    }
}

impl std::error::Error for PackKvmEquivError {}

/// Admitted Wave 10 workload cross-verified between WASM and native single-vCPU KVM.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum WasmWorkloadTarget {
    /// Content-addressed Lattice WASM Operation Pack (`b3:<64 hex>`).
    LatticeWasmOpPack {
        pack_digest: String,
        pack_name: String,
        op_count: u32,
    },
    /// Pinned `spacewasm-molten-abi-bundle` carrying a `molten.wasm.abi.v1` module.
    SpacewasmMoltenAbiBundle {
        bundle_identity_blake3: String,
        abi_name: String,
        module_digest_blake3: String,
    },
}

impl WasmWorkloadTarget {
    /// Validate workload target digests, ABI identity, and bounds.
    pub fn validate(&self) -> Result<(), PackKvmEquivError> {
        match self {
            Self::LatticeWasmOpPack {
                pack_digest,
                pack_name,
                op_count,
            } => {
                if !is_lattice_pack_digest(pack_digest) {
                    return Err(PackKvmEquivError::InvalidLatticePackDigest {
                        found: pack_digest.clone(),
                    });
                }
                validate_text("pack_name", pack_name)?;
                if *op_count == 0 {
                    return Err(PackKvmEquivError::InvalidField { field: "op_count" });
                }
                Ok(())
            }
            Self::SpacewasmMoltenAbiBundle {
                bundle_identity_blake3,
                abi_name,
                module_digest_blake3,
            } => {
                if !is_canonical_hex64(bundle_identity_blake3) {
                    return Err(PackKvmEquivError::InvalidHexDigest {
                        field: "bundle_identity_blake3",
                    });
                }
                if abi_name != MOLTEN_ABI {
                    return Err(PackKvmEquivError::UnsupportedMoltenAbi {
                        expected: MOLTEN_ABI,
                        found: abi_name.clone(),
                    });
                }
                if !is_canonical_hex64(module_digest_blake3) {
                    return Err(PackKvmEquivError::InvalidHexDigest {
                        field: "module_digest_blake3",
                    });
                }
                Ok(())
            }
        }
    }
}

/// Deterministic observable execution summary from one engine (WASM or native KVM).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExecutionTraceObservation {
    pub engine: String,
    pub vcpu_count: u32,
    pub exit_code: i32,
    pub return_values: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trap_class: Option<String>,
    pub hostcall_transcript_blake3: String,
    pub final_memory_blake3: String,
    pub output_stream_blake3: String,
    pub state_digest_blake3: String,
}

impl ExecutionTraceObservation {
    /// Validate observation metadata and canonical BLAKE3 digests (does not judge SMP
    /// so `verify_wasm_against_kvm` can classify `InvalidSmpNonClaim` explicitly).
    pub fn validate_shape(&self) -> Result<(), PackKvmEquivError> {
        validate_text("observation.engine", &self.engine)?;
        for value in &self.return_values {
            validate_text("observation.return_values", value)?;
        }
        if let Some(trap) = self.trap_class.as_deref() {
            validate_text("observation.trap_class", trap)?;
        }
        if !is_canonical_hex64(&self.hostcall_transcript_blake3) {
            return Err(PackKvmEquivError::InvalidHexDigest {
                field: "hostcall_transcript_blake3",
            });
        }
        if !is_canonical_hex64(&self.final_memory_blake3) {
            return Err(PackKvmEquivError::InvalidHexDigest {
                field: "final_memory_blake3",
            });
        }
        if !is_canonical_hex64(&self.output_stream_blake3) {
            return Err(PackKvmEquivError::InvalidHexDigest {
                field: "output_stream_blake3",
            });
        }
        if !is_canonical_hex64(&self.state_digest_blake3) {
            return Err(PackKvmEquivError::InvalidHexDigest {
                field: "state_digest_blake3",
            });
        }
        Ok(())
    }
}

/// One observable field mismatch between WASM execution and native single-vCPU KVM execution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ObservableDivergence {
    pub field: String,
    pub wasm_value: String,
    pub kvm_value: String,
}

/// Fail-closed differential equivalence verdict between WASM and native KVM.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "verdict", rename_all = "snake_case")]
pub enum WasmKvmEquivVerdict {
    /// WASM and native single-vCPU KVM agreed bit-for-bit on every observable surface.
    Equivalent { canonical_state_digest_blake3: String },
    /// WASM and native KVM diverged on one or more observable surfaces (fail-closed).
    Diverged {
        differences: Vec<ObservableDivergence>,
    },
    /// Either side attempted multi-vCPU or zero-vCPU execution (`vcpu_count != 1`).
    InvalidSmpNonClaim {
        observed_vcpu_count: u32,
        required_vcpus: u32,
    },
}

impl WasmKvmEquivVerdict {
    /// Returns `true` iff the verdict is [`WasmKvmEquivVerdict::Equivalent`].
    #[must_use]
    pub const fn is_equivalent(&self) -> bool {
        matches!(self, Self::Equivalent { .. })
    }
}

/// Tamper-evident Wave 10 differential report pinning a WASM workload target against
/// native single-vCPU KVM execution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WasmKvmEquivReportV1 {
    pub schema: String,
    pub target: WasmWorkloadTarget,
    pub seed: u64,
    pub wasm_observation: ExecutionTraceObservation,
    pub kvm_observation: ExecutionTraceObservation,
    pub verdict: WasmKvmEquivVerdict,
    pub report_digest_blake3: String,
}

impl WasmKvmEquivReportV1 {
    /// Enforce fail-closed equivalence, returning `Err` on `Diverged` or `InvalidSmpNonClaim`.
    pub fn require_equivalent(&self) -> Result<&str, PackKvmEquivError> {
        self.validate()?;
        match &self.verdict {
            WasmKvmEquivVerdict::Equivalent {
                canonical_state_digest_blake3,
            } => Ok(canonical_state_digest_blake3.as_str()),
            WasmKvmEquivVerdict::Diverged { differences } => {
                Err(PackKvmEquivError::ExecutionDiverged {
                    divergence_count: differences.len(),
                })
            }
            WasmKvmEquivVerdict::InvalidSmpNonClaim {
                observed_vcpu_count,
                required_vcpus,
            } => Err(PackKvmEquivError::InvalidSmpNonClaim {
                observed_vcpu_count: *observed_vcpu_count,
                required_vcpus: *required_vcpus,
            }),
        }
    }

    /// Recompute the canonical domain-separated BLAKE3 digest over all report fields.
    pub fn compute_report_digest(&self) -> Result<String, PackKvmEquivError> {
        if self.schema != PACK_KVM_EQUIV_SCHEMA_V1 {
            return Err(PackKvmEquivError::UnsupportedSchema {
                expected: PACK_KVM_EQUIV_SCHEMA_V1,
                found: self.schema.clone(),
            });
        }
        self.target.validate()?;
        self.wasm_observation.validate_shape()?;
        self.kvm_observation.validate_shape()?;

        let mut hasher = blake3::Hasher::new();
        hasher.update(PACK_KVM_EQUIV_REPORT_DOMAIN_V1.as_bytes());
        hasher.update(b"\0");
        hasher.update(self.schema.as_bytes());
        hasher.update(&self.seed.to_le_bytes());

        match &self.target {
            WasmWorkloadTarget::LatticeWasmOpPack {
                pack_digest,
                pack_name,
                op_count,
            } => {
                hasher.update(b"lattice-wasm-op-pack\0");
                hasher.update(pack_digest.as_bytes());
                hasher.update(b"\0");
                hasher.update(pack_name.as_bytes());
                hasher.update(&op_count.to_le_bytes());
            }
            WasmWorkloadTarget::SpacewasmMoltenAbiBundle {
                bundle_identity_blake3,
                abi_name,
                module_digest_blake3,
            } => {
                hasher.update(SPACEWASM_MOLTEN_ABI_BUNDLE_KIND.as_bytes());
                hasher.update(b"\0");
                hasher.update(bundle_identity_blake3.as_bytes());
                hasher.update(b"\0");
                hasher.update(abi_name.as_bytes());
                hasher.update(b"\0");
                hasher.update(module_digest_blake3.as_bytes());
            }
        }

        hash_observation(&mut hasher, "wasm", &self.wasm_observation);
        hash_observation(&mut hasher, "kvm", &self.kvm_observation);

        match &self.verdict {
            WasmKvmEquivVerdict::Equivalent {
                canonical_state_digest_blake3,
            } => {
                hasher.update(b"equivalent\0");
                hasher.update(canonical_state_digest_blake3.as_bytes());
            }
            WasmKvmEquivVerdict::Diverged { differences } => {
                hasher.update(b"diverged\0");
                let count = u64::try_from(differences.len()).unwrap_or(u64::MAX);
                hasher.update(&count.to_le_bytes());
                for diff in differences {
                    hasher.update(diff.field.as_bytes());
                    hasher.update(b"\0");
                    hasher.update(diff.wasm_value.as_bytes());
                    hasher.update(b"\0");
                    hasher.update(diff.kvm_value.as_bytes());
                    hasher.update(b"\0");
                }
            }
            WasmKvmEquivVerdict::InvalidSmpNonClaim {
                observed_vcpu_count,
                required_vcpus,
            } => {
                hasher.update(b"invalid-smp-non-claim\0");
                hasher.update(&observed_vcpu_count.to_le_bytes());
                hasher.update(&required_vcpus.to_le_bytes());
            }
        }

        Ok(hasher.finalize().to_hex().to_string())
    }

    /// Fail-closed validation verifying schema, target, observations, verdict derivation,
    /// and `report_digest_blake3`.
    pub fn validate(&self) -> Result<(), PackKvmEquivError> {
        if !is_canonical_hex64(&self.report_digest_blake3) {
            return Err(PackKvmEquivError::InvalidHexDigest {
                field: "report_digest_blake3",
            });
        }
        let expected_verdict = classify_verdict(&self.wasm_observation, &self.kvm_observation);
        if self.verdict != expected_verdict {
            return Err(PackKvmEquivError::InvalidField { field: "verdict" });
        }
        let expected_digest = self.compute_report_digest()?;
        if self.report_digest_blake3 != expected_digest {
            return Err(PackKvmEquivError::ReportDigestMismatch {
                expected: expected_digest,
                found: self.report_digest_blake3.clone(),
            });
        }
        Ok(())
    }
}

fn hash_observation(hasher: &mut blake3::Hasher, tag: &str, obs: &ExecutionTraceObservation) {
    hasher.update(tag.as_bytes());
    hasher.update(b"\0");
    hasher.update(obs.engine.as_bytes());
    hasher.update(&obs.vcpu_count.to_le_bytes());
    hasher.update(&obs.exit_code.to_le_bytes());
    let ret_count = u64::try_from(obs.return_values.len()).unwrap_or(u64::MAX);
    hasher.update(&ret_count.to_le_bytes());
    for rv in &obs.return_values {
        hasher.update(rv.as_bytes());
        hasher.update(b"\0");
    }
    match obs.trap_class.as_deref() {
        None => {
            hasher.update(&[0]);
        }
        Some(trap) => {
            hasher.update(&[1]);
            hasher.update(trap.as_bytes());
            hasher.update(b"\0");
        }
    }
    hasher.update(obs.hostcall_transcript_blake3.as_bytes());
    hasher.update(obs.final_memory_blake3.as_bytes());
    hasher.update(obs.output_stream_blake3.as_bytes());
    hasher.update(obs.state_digest_blake3.as_bytes());
}

fn classify_verdict(
    wasm: &ExecutionTraceObservation,
    kvm: &ExecutionTraceObservation,
) -> WasmKvmEquivVerdict {
    if kvm.vcpu_count != REQUIRED_VCPUS {
        return WasmKvmEquivVerdict::InvalidSmpNonClaim {
            observed_vcpu_count: kvm.vcpu_count,
            required_vcpus: REQUIRED_VCPUS,
        };
    }
    if wasm.vcpu_count != REQUIRED_VCPUS {
        return WasmKvmEquivVerdict::InvalidSmpNonClaim {
            observed_vcpu_count: wasm.vcpu_count,
            required_vcpus: REQUIRED_VCPUS,
        };
    }

    let mut differences = Vec::new();
    if wasm.exit_code != kvm.exit_code {
        differences.push(ObservableDivergence {
            field: "exit_code".to_string(),
            wasm_value: wasm.exit_code.to_string(),
            kvm_value: kvm.exit_code.to_string(),
        });
    }
    if wasm.return_values != kvm.return_values {
        differences.push(ObservableDivergence {
            field: "return_values".to_string(),
            wasm_value: wasm.return_values.join(","),
            kvm_value: kvm.return_values.join(","),
        });
    }
    if wasm.trap_class != kvm.trap_class {
        differences.push(ObservableDivergence {
            field: "trap_class".to_string(),
            wasm_value: wasm.trap_class.clone().unwrap_or_else(|| "none".to_string()),
            kvm_value: kvm.trap_class.clone().unwrap_or_else(|| "none".to_string()),
        });
    }
    if wasm.hostcall_transcript_blake3 != kvm.hostcall_transcript_blake3 {
        differences.push(ObservableDivergence {
            field: "hostcall_transcript_blake3".to_string(),
            wasm_value: wasm.hostcall_transcript_blake3.clone(),
            kvm_value: kvm.hostcall_transcript_blake3.clone(),
        });
    }
    if wasm.final_memory_blake3 != kvm.final_memory_blake3 {
        differences.push(ObservableDivergence {
            field: "final_memory_blake3".to_string(),
            wasm_value: wasm.final_memory_blake3.clone(),
            kvm_value: kvm.final_memory_blake3.clone(),
        });
    }
    if wasm.output_stream_blake3 != kvm.output_stream_blake3 {
        differences.push(ObservableDivergence {
            field: "output_stream_blake3".to_string(),
            wasm_value: wasm.output_stream_blake3.clone(),
            kvm_value: kvm.output_stream_blake3.clone(),
        });
    }
    if wasm.state_digest_blake3 != kvm.state_digest_blake3 {
        differences.push(ObservableDivergence {
            field: "state_digest_blake3".to_string(),
            wasm_value: wasm.state_digest_blake3.clone(),
            kvm_value: kvm.state_digest_blake3.clone(),
        });
    }

    if differences.is_empty() {
        WasmKvmEquivVerdict::Equivalent {
            canonical_state_digest_blake3: kvm.state_digest_blake3.clone(),
        }
    } else {
        WasmKvmEquivVerdict::Diverged { differences }
    }
}

/// Verify a Lattice WASM Operation Pack (`b3:<64 hex>`) or `spacewasm-molten-abi-bundle`
/// against native single-vCPU KVM execution, producing a tamper-evident [`WasmKvmEquivReportV1`].
pub fn verify_wasm_against_kvm(
    target: WasmWorkloadTarget,
    seed: u64,
    wasm_observation: ExecutionTraceObservation,
    kvm_observation: ExecutionTraceObservation,
) -> Result<WasmKvmEquivReportV1, PackKvmEquivError> {
    target.validate()?;
    wasm_observation.validate_shape()?;
    kvm_observation.validate_shape()?;

    let verdict = classify_verdict(&wasm_observation, &kvm_observation);
    let mut report = WasmKvmEquivReportV1 {
        schema: PACK_KVM_EQUIV_SCHEMA_V1.to_string(),
        target,
        seed,
        wasm_observation,
        kvm_observation,
        verdict,
        report_digest_blake3: String::new(),
    };
    report.report_digest_blake3 = report.compute_report_digest()?;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex64(ch: char) -> String {
        std::iter::repeat_n(ch, 64).collect()
    }

    fn matching_observation(engine: &str, vcpu_count: u32) -> ExecutionTraceObservation {
        ExecutionTraceObservation {
            engine: engine.to_string(),
            vcpu_count,
            exit_code: 0,
            return_values: vec!["i32:0".to_string()],
            trap_class: None,
            hostcall_transcript_blake3: hex64('1'),
            final_memory_blake3: hex64('2'),
            output_stream_blake3: hex64('3'),
            state_digest_blake3: hex64('4'),
        }
    }

    #[test]
    fn lattice_wasm_op_pack_matches_native_single_vcpu_kvm() {
        let target = WasmWorkloadTarget::LatticeWasmOpPack {
            pack_digest: format!("b3:{}", hex64('a')),
            pack_name: "lattice-op-pack-transform".to_string(),
            op_count: 12,
        };
        let report = verify_wasm_against_kvm(
            target,
            2026,
            matching_observation("wasm-spacewasm", REQUIRED_VCPUS),
            matching_observation("kvm-single-vcpu", REQUIRED_VCPUS),
        )
        .expect("valid report");

        assert!(report.verdict.is_equivalent());
        assert_eq!(
            report.require_equivalent().expect("equivalent"),
            hex64('4')
        );
        assert!(report.validate().is_ok());
    }

    #[test]
    fn spacewasm_molten_abi_bundle_detects_observable_divergence_fail_closed() {
        let target = WasmWorkloadTarget::SpacewasmMoltenAbiBundle {
            bundle_identity_blake3: hex64('b'),
            abi_name: MOLTEN_ABI.to_string(),
            module_digest_blake3: hex64('c'),
        };
        let wasm = matching_observation("wasm-spacewasm", REQUIRED_VCPUS);
        let mut kvm = matching_observation("kvm-single-vcpu", REQUIRED_VCPUS);
        kvm.hostcall_transcript_blake3 = hex64('9');
        kvm.final_memory_blake3 = hex64('8');

        let report = verify_wasm_against_kvm(target, 7, wasm, kvm).expect("report");
        match &report.verdict {
            WasmKvmEquivVerdict::Diverged { differences } => {
                assert_eq!(differences.len(), 2);
                assert_eq!(differences[0].field, "hostcall_transcript_blake3");
                assert_eq!(differences[1].field, "final_memory_blake3");
            }
            other => panic!("expected Diverged verdict, got {other:?}"),
        }
        assert_eq!(
            report.require_equivalent(),
            Err(PackKvmEquivError::ExecutionDiverged {
                divergence_count: 2
            })
        );
    }

    #[test]
    fn smp_vcpu_count_not_one_fails_closed_with_invalid_smp_non_claim() {
        let target = WasmWorkloadTarget::LatticeWasmOpPack {
            pack_digest: format!("b3:{}", hex64('e')),
            pack_name: "lattice-op-pack-smp-test".to_string(),
            op_count: 3,
        };
        let report = verify_wasm_against_kvm(
            target,
            1,
            matching_observation("wasm-spacewasm", REQUIRED_VCPUS),
            matching_observation("kvm-smp", 4),
        )
        .expect("report built with InvalidSmpNonClaim verdict");

        assert_eq!(
            report.verdict,
            WasmKvmEquivVerdict::InvalidSmpNonClaim {
                observed_vcpu_count: 4,
                required_vcpus: REQUIRED_VCPUS,
            }
        );
        assert_eq!(
            report.require_equivalent(),
            Err(PackKvmEquivError::InvalidSmpNonClaim {
                observed_vcpu_count: 4,
                required_vcpus: REQUIRED_VCPUS,
            })
        );
    }

    #[test]
    fn rejects_malformed_lattice_pack_digest_without_b3_prefix() {
        let bad_target = WasmWorkloadTarget::LatticeWasmOpPack {
            pack_digest: hex64('a'), // missing b3: prefix
            pack_name: "bad-pack".to_string(),
            op_count: 1,
        };
        let err = verify_wasm_against_kvm(
            bad_target,
            1,
            matching_observation("wasm-spacewasm", REQUIRED_VCPUS),
            matching_observation("kvm-single-vcpu", REQUIRED_VCPUS),
        )
        .expect_err("must reject unprefixed digest");
        assert!(matches!(
            err,
            PackKvmEquivError::InvalidLatticePackDigest { .. }
        ));
    }
}
