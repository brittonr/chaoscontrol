//! Rust-first workload harness helpers.
//!
//! This module is intentionally small: it keeps the existing SDK primitives
//! as the source of truth while giving downstream Rust projects a repeatable
//! setup/scenario/report shape.

use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::Path;
use std::time::Instant;

const MAX_LOCAL_JSONL_BYTES: usize = 16 * 1024 * 1024;
const MAX_LOCAL_JSONL_LINE_BYTES: usize = 16 * 1024;
const MAX_LOCAL_JSONL_EVENTS: usize = 65_536;

/// Minimal harness metadata for a Rust workload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkloadAdapterIdentity {
    pub workload: String,
    pub adapter_version: String,
    pub scenario: String,
    pub seed_or_schedule_ref: String,
    pub evidence_class: WorkloadEvidenceClass,
    pub artifact_digests: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkloadEvidenceClass {
    SimulatorLocal,
    VmSnapshotReplay,
}

impl WorkloadEvidenceClass {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SimulatorLocal => "simulator-local",
            Self::VmSnapshotReplay => "vm-snapshot-replay",
        }
    }
}

/// Minimal harness metadata for a Rust workload.
#[derive(Debug, Clone)]
pub struct WorkloadHarness {
    name: String,
    adapter_version: Option<String>,
    artifact_digests: BTreeMap<String, String>,
}

impl WorkloadHarness {
    /// Create a harness for one downstream Rust workload.
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            adapter_version: None,
            artifact_digests: BTreeMap::new(),
        }
    }

    /// Attach a shared simulator/VM adapter version to workload lifecycle metadata.
    pub fn with_adapter_version(mut self, adapter_version: impl Into<String>) -> Self {
        self.adapter_version = Some(adapter_version.into());
        self
    }

    /// Attach a named artifact digest that should appear in simulator/VM bridge metadata.
    pub fn with_artifact_digest(
        mut self,
        name: impl Into<String>,
        digest: impl Into<String>,
    ) -> Self {
        self.artifact_digests.insert(name.into(), digest.into());
        self
    }

    /// Build comparable adapter identity metadata for simulator or VM/hypervisor receipts.
    pub fn adapter_identity(
        &self,
        scenario: impl Into<String>,
        seed_or_schedule_ref: impl Into<String>,
        evidence_class: WorkloadEvidenceClass,
    ) -> WorkloadAdapterIdentity {
        WorkloadAdapterIdentity {
            workload: self.name.clone(),
            adapter_version: self
                .adapter_version
                .clone()
                .unwrap_or_else(|| "unspecified-adapter".to_string()),
            scenario: scenario.into(),
            seed_or_schedule_ref: seed_or_schedule_ref.into(),
            evidence_class,
            artifact_digests: self.artifact_digests.clone(),
        }
    }

    /// Serialize adapter identity metadata for SDK lifecycle event details.
    pub fn adapter_identity_json(
        &self,
        scenario: impl Into<String>,
        seed_or_schedule_ref: impl Into<String>,
        evidence_class: WorkloadEvidenceClass,
    ) -> Value {
        let identity = self.adapter_identity(scenario, seed_or_schedule_ref, evidence_class);
        json!({
            "workload": identity.workload,
            "adapter_version": identity.adapter_version,
            "scenario": identity.scenario,
            "seed_or_schedule_ref": identity.seed_or_schedule_ref,
            "evidence_class": identity.evidence_class.as_str(),
            "artifact_digests": identity.artifact_digests,
        })
    }

    /// Return the workload name used in lifecycle/report metadata.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Initialize ChaosControl SDK transport/catalog emission.
    pub fn init(&self) {
        crate::chaoscontrol_init();
        crate::lifecycle::send_event(
            "workload_init",
            &json!({
                "workload": self.name,
                "adapter_version": self.adapter_version,
                "artifact_digests": self.artifact_digests,
            }),
        );
    }

    /// Mark workload setup complete and attach the workload name to details.
    pub fn setup_complete(&self, mut details: Value) {
        if let Value::Object(ref mut object) = details {
            object
                .entry("workload")
                .or_insert_with(|| Value::String(self.name.clone()));
        }
        crate::lifecycle::setup_complete(&details);
    }

    /// Run a named scenario and emit start/finish lifecycle events.
    pub fn scenario<T>(&self, name: &str, run: impl FnOnce() -> T) -> T {
        crate::lifecycle::send_event(
            "scenario_start",
            &json!({
                "workload": self.name,
                "scenario": name,
                "adapter_version": self.adapter_version,
                "artifact_digests": self.artifact_digests,
            }),
        );
        let started = scenario_clock_now();
        let result = run();
        crate::lifecycle::send_event(
            "scenario_finish",
            &json!({
                "workload": self.name,
                "scenario": name,
                "adapter_version": self.adapter_version,
                "artifact_digests": self.artifact_digests,
                "elapsed_ms": scenario_elapsed_ms(started),
            }),
        );
        result
    }
}

#[allow(unknown_lints)]
#[allow(
    ambient_clock,
    reason = "workload harness shell measures host-side scenario lifecycle duration"
)]
fn scenario_clock_now() -> Instant {
    Instant::now()
}

#[allow(unknown_lints)]
#[allow(
    ambient_clock,
    reason = "workload harness shell measures host-side scenario lifecycle duration"
)]
fn scenario_elapsed_ms(started: Instant) -> u128 {
    started.elapsed().as_millis()
}

/// Per-assertion local dry-run coverage detail.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AssertionCoverage {
    pub id: String,
    pub message: String,
    pub assert_type: String,
    pub category: String,
    pub observed: bool,
    pub observed_hits: usize,
    pub success_count: usize,
    pub failure_count: usize,
    pub adoption_tracks: Vec<String>,
}

/// Parsed local dry-run report from `CHAOSCONTROL_SDK_LOCAL_OUTPUT` JSONL.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LocalDryRunReport {
    /// This compatibility parser is diagnostic-only and never collision-safe.
    pub collision_safe_evidence: bool,
    pub setup_complete: bool,
    pub lifecycle_events: BTreeMap<String, usize>,
    pub cataloged_assertions: usize,
    pub exercised_assertions: usize,
    /// Observed always/unreachable violation hits, not distinct failed properties.
    /// False sometimes hits remain in coverage counters and progress-gap reporting.
    pub failed_assertions: usize,
    pub sometimes_without_success: Vec<String>,
    pub reachable_without_hit: Vec<String>,
    pub uncategorized_assertions: usize,
    pub random_choice_calls: usize,
    pub assertion_coverage: Vec<AssertionCoverage>,
    pub unobserved_assertions: Vec<String>,
    /// Unobserved assertions whose `must_hit` obligation is not explicitly `false`
    /// (excludes `cc_assert_unreachable*` and `cc_assert_always_or_unreachable*`).
    pub required_unobserved_assertions: Vec<String>,
    pub adoption_tracks: BTreeMap<String, usize>,
}

impl LocalDryRunReport {
    /// Parse a local JSONL output file emitted by the SDK.
    pub fn from_path(path: impl AsRef<Path>) -> io::Result<Self> {
        let content = crate::local_json_security::read_bounded_regular_file(
            path.as_ref(),
            MAX_LOCAL_JSONL_BYTES,
        )?;
        Self::from_jsonl(&content)
    }

    /// Parse local JSONL output content emitted by the SDK.
    ///
    /// This compatibility API rejects conflicting legacy metadata, but it is
    /// diagnostic-only. Use the evidence crate's strict report for promotion.
    pub fn from_jsonl(content: &str) -> io::Result<Self> {
        if content.len() > MAX_LOCAL_JSONL_BYTES {
            return Err(invalid_data("SDK JSONL exceeds the input byte limit"));
        }
        let mut report = LocalDryRunReport::default();
        let mut catalog = BTreeMap::<String, CatalogSite>::new();
        let mut exercised = BTreeSet::<String>::new();

        fn details_track(details: &Value) -> Option<String> {
            details
                .get("adoption_track")
                .or_else(|| details.get("instrumentation_source"))
                .and_then(Value::as_str)
                .map(str::to_string)
        }

        fn note_track(report: &mut LocalDryRunReport, track: Option<String>) -> Option<String> {
            let selected = track?;
            *report.adoption_tracks.entry(selected.clone()).or_default() += 1;
            Some(selected)
        }

        let mut event_count = 0_usize;
        let mut sdk_header_count = 0_usize;
        let mut descriptor_categories: BTreeMap<String, String> = BTreeMap::new();
        for (line_no, line) in content.lines().enumerate() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if trimmed.len() > MAX_LOCAL_JSONL_LINE_BYTES {
                return Err(invalid_data("SDK JSONL line exceeds the byte limit"));
            }
            crate::local_json_security::preflight_json_line(trimmed)?;
            event_count = event_count
                .checked_add(1)
                .ok_or_else(|| invalid_data("SDK JSONL event count overflow"))?;
            if event_count > MAX_LOCAL_JSONL_EVENTS {
                return Err(invalid_data("SDK JSONL event count exceeds the limit"));
            }
            let value: Value = serde_json::from_str(trimmed).map_err(|err| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("invalid SDK JSONL at line {}: {err}", line_no + 1),
                )
            })?;
            let outer = value.as_object().ok_or_else(|| {
                invalid_data(format!(
                    "SDK JSONL line {} must be a JSON object",
                    line_no + 1
                ))
            })?;
            if outer.len() != 1 {
                return Err(invalid_data(format!(
                    "SDK JSONL line {} must be a single-key JSON object (found {} keys)",
                    line_no + 1,
                    outer.len()
                )));
            }
            let (event, payload) = outer.iter().next().expect("checked single-key object");

            if event == "antithesis_assert" {
                if !payload.is_object() {
                    return Err(invalid_data(format!(
                        "antithesis_assert payload must be a JSON object at line {}",
                        line_no + 1
                    )));
                }
                let id = required_string(payload, "id", line_no)?;
                let message = required_string(payload, "message", line_no)?;
                let assert_type = required_string(payload, "assert_type", line_no)?;
                if !matches!(
                    assert_type.as_str(),
                    "always" | "sometimes" | "reachability"
                ) {
                    return Err(invalid_data(format!(
                        "unknown assertion type at line {}",
                        line_no + 1
                    )));
                }
                let hit = required_bool(payload, "hit", line_no)?;
                let condition = required_bool(payload, "condition", line_no)?;
                let must_hit = payload
                    .get("must_hit")
                    .map(|_| required_bool(payload, "must_hit", line_no))
                    .transpose()?;
                let details = payload.get("details").unwrap_or(&Value::Null);
                let details_category = optional_details_category(details, line_no)?;
                let fingerprint = optional_assertion_fingerprint(payload, line_no)?;
                let track = note_track(&mut report, details_track(details));

                if let Some(existing) = catalog.get_mut(&id) {
                    if existing.message != message || existing.assert_type != assert_type {
                        return Err(invalid_data(format!(
                            "conflicting assertion metadata for ID {id} at line {}",
                            line_no + 1
                        )));
                    }
                    if let Some(must_hit) = must_hit {
                        if existing
                            .must_hit
                            .is_some_and(|previous| previous != must_hit)
                        {
                            return Err(invalid_data(format!(
                                "conflicting assertion must_hit for ID {id} at line {}",
                                line_no + 1
                            )));
                        }
                        existing.must_hit = Some(must_hit);
                    }
                    if let Some(explicit) = details_category {
                        if let Some(previous) = &existing.details_category {
                            if *previous != explicit {
                                return Err(invalid_data(format!(
                                    "conflicting assertion category for ID {id} at line {}",
                                    line_no + 1
                                )));
                            }
                        } else {
                            existing.details_category = Some(explicit);
                        }
                    }
                    if let Some(fp) = fingerprint {
                        existing.fingerprints.insert(fp);
                    }
                } else {
                    let mut fingerprints = BTreeSet::new();
                    if let Some(fp) = fingerprint {
                        fingerprints.insert(fp);
                    }
                    catalog.insert(
                        id.clone(),
                        CatalogSite {
                            message: message.clone(),
                            assert_type: assert_type.clone(),
                            category: "uncategorized".to_string(),
                            details_category,
                            fingerprints,
                            must_hit,
                            observed_hits: 0,
                            success_count: 0,
                            failure_count: 0,
                            adoption_tracks: Vec::new(),
                        },
                    );
                }
                let site = catalog
                    .get_mut(&id)
                    .expect("assertion site was inserted or validated");
                if let Some(track) = track {
                    if !site.adoption_tracks.contains(&track) {
                        site.adoption_tracks.push(track);
                    }
                }

                if !hit {
                    continue;
                }

                exercised.insert(id.clone());
                site.observed_hits += 1;
                if condition {
                    site.success_count += 1;
                } else {
                    site.failure_count += 1;
                    // r[impl chaoscontrol.diagnostic_sometimes.observations]
                    if site.assert_type != "sometimes" {
                        report.failed_assertions += 1;
                    }
                }
            } else if event == "antithesis_setup" {
                let setup = exact_setup_record(&value, line_no)?;
                // r[impl chaoscontrol.setup_json_details.first_completion]
                // Keep validation above this guard; malformed repeats remain errors.
                if report.setup_complete {
                    continue;
                }
                report.setup_complete = true;
                *report
                    .lifecycle_events
                    .entry("setup_complete".to_string())
                    .or_default() += 1;
                note_track(&mut report, setup.get("details").and_then(details_track));
            } else if event == "chaoscontrol_random_choice" {
                if !payload.is_object() {
                    return Err(invalid_data(format!(
                        "chaoscontrol_random_choice payload must be a JSON object at line {}",
                        line_no + 1
                    )));
                }
                report.random_choice_calls += 1;
            } else {
                if event == "antithesis_sdk" {
                    if !payload.is_object() {
                        return Err(invalid_data(format!(
                            "antithesis_sdk payload must be a JSON object at line {}",
                            line_no + 1
                        )));
                    }
                    sdk_header_count += 1;
                    if sdk_header_count > 1 {
                        return Err(invalid_data(format!(
                            "multiple antithesis_sdk header records detected at line {} (concatenated/append-mode trace)",
                            line_no + 1
                        )));
                    }
                } else if event == "chaoscontrol_assertion_catalog" {
                    handle_catalog_record(payload, line_no, &mut descriptor_categories)?;
                } else if event == "antithesis_guidance" {
                    let object = payload.as_object().ok_or_else(|| {
                        invalid_data(format!(
                            "antithesis_guidance payload must be a JSON object at line {}",
                            line_no + 1
                        ))
                    })?;
                    let hit = match object.get("hit") {
                        None => None,
                        Some(raw) => Some(raw.as_bool().ok_or_else(|| {
                            invalid_data(format!(
                                "antithesis_guidance hit must be a boolean at line {}",
                                line_no + 1
                            ))
                        })?),
                    };
                    if hit == Some(false) {
                        continue;
                    }
                } else if (event == chaoscontrol_protocol::branch_marker::BRANCH_MARKER_EVENT
                    || event == "branch_marker")
                    && !payload.is_object()
                {
                    return Err(invalid_data(format!(
                        "{event} payload must be a JSON object at line {}",
                        line_no + 1
                    )));
                }
                *report.lifecycle_events.entry(event.clone()).or_default() += 1;
                note_track(&mut report, details_track(payload));
            }
        }

        for (id, site) in &mut catalog {
            let mut raw_descriptor_category: Option<&str> = None;
            let multi_fingerprint = site.fingerprints.len() > 1;
            for fp in &site.fingerprints {
                let fp_cat = descriptor_categories
                    .get(fp)
                    .map(String::as_str)
                    .or_else(|| multi_fingerprint.then_some("uncategorized"));
                if let Some(cat) = fp_cat {
                    if let Some(previous) = raw_descriptor_category {
                        if previous != cat {
                            return Err(invalid_data(format!(
                                "conflicting catalog descriptor categories for ID {id}: {previous:?} vs {cat:?}"
                            )));
                        }
                    } else {
                        raw_descriptor_category = Some(cat);
                    }
                }
            }
            let concrete_descriptor_category =
                raw_descriptor_category.filter(|cat| !cat.eq_ignore_ascii_case("uncategorized"));
            site.category = match (site.details_category.as_deref(), concrete_descriptor_category) {
                (Some(details_cat), Some(desc_cat)) => {
                    if details_cat != desc_cat {
                        return Err(invalid_data(format!(
                            "assertion category mismatch for ID {id}: details.category={details_cat:?} != catalog descriptor category={desc_cat:?}"
                        )));
                    }
                    details_cat.to_string()
                }
                (Some(details_cat), None) => details_cat.to_string(),
                (None, Some(desc_cat)) => desc_cat.to_string(),
                (None, None) => "uncategorized".to_string(),
            };
        }

        report.cataloged_assertions = catalog.len();
        report.exercised_assertions = exercised.len();
        report.uncategorized_assertions = catalog
            .values()
            .filter(|site| site.category.eq_ignore_ascii_case("uncategorized"))
            .count();

        for (id, site) in catalog {
            let observed = site.observed_hits > 0;
            if !observed {
                report.unobserved_assertions.push(site.message.clone());
                if site.must_hit != Some(false) {
                    report
                        .required_unobserved_assertions
                        .push(site.message.clone());
                }
            }
            // r[impl chaoscontrol.diagnostic_optional.progress]
            if site.assert_type == "sometimes"
                && site.success_count == 0
                && (observed || site.must_hit != Some(false))
            {
                report.sometimes_without_success.push(site.message.clone());
            }
            if site.assert_type == "reachability"
                && site.must_hit != Some(false)
                && site.success_count == 0
            {
                report.reachable_without_hit.push(site.message.clone());
            }
            report.assertion_coverage.push(AssertionCoverage {
                id,
                message: site.message,
                assert_type: site.assert_type,
                category: site.category,
                observed,
                observed_hits: site.observed_hits,
                success_count: site.success_count,
                failure_count: site.failure_count,
                adoption_tracks: site.adoption_tracks,
            });
        }

        Ok(report)
    }

    /// Return the total count of observed ChaosControl branch-marker lifecycle events
    /// (`chaoscontrol_branch_marker` and legacy `branch_marker`).
    pub fn branch_marker_events(&self) -> usize {
        self.lifecycle_events
            .get(chaoscontrol_protocol::branch_marker::BRANCH_MARKER_EVENT)
            .copied()
            .unwrap_or(0)
            + self
                .lifecycle_events
                .get("branch_marker")
                .copied()
                .unwrap_or(0)
    }

    /// Return the total count of observed runtime Antithesis/ChaosControl guidance events
    /// (`antithesis_guidance`, excluding `hit: false` catalog declarations).
    pub fn guidance_events(&self) -> usize {
        self.lifecycle_events
            .get("antithesis_guidance")
            .copied()
            .unwrap_or(0)
    }

    /// Evaluate the canonical ChaosControl Tier-0 local dry-run quality gate.
    ///
    /// Fails closed with a non-empty list of violation reasons if any required
    /// lifecycle, assertion coverage, categorization, branch-marker, or
    /// guidance invariant is not satisfied.
    pub fn check_tier0_gate(&self) -> Result<(), Vec<String>> {
        let mut violations = Vec::new();
        if !self.setup_complete {
            violations.push("missing setup_complete lifecycle event".to_string());
        }
        if self.cataloged_assertions == 0 {
            violations.push("no cataloged assertions observed".to_string());
        }
        if self.exercised_assertions == 0 {
            violations.push("no exercised assertions observed".to_string());
        }
        if self.failed_assertions > 0 {
            violations.push(format!("{} failed assertion hit(s)", self.failed_assertions));
        }
        if self.uncategorized_assertions > 0 {
            violations.push(format!(
                "{} uncategorized assertion(s)",
                self.uncategorized_assertions
            ));
        }
        if !self.required_unobserved_assertions.is_empty() {
            violations.push(format!(
                "{} required unobserved assertion(s): {}",
                self.required_unobserved_assertions.len(),
                self.required_unobserved_assertions.join(", ")
            ));
        }
        if !self.sometimes_without_success.is_empty() {
            violations.push(format!(
                "{} sometimes assertion(s) without observed success: {}",
                self.sometimes_without_success.len(),
                self.sometimes_without_success.join(", ")
            ));
        }
        if !self.reachable_without_hit.is_empty() {
            violations.push(format!(
                "{} reachable assertion(s) without observed hit: {}",
                self.reachable_without_hit.len(),
                self.reachable_without_hit.join(", ")
            ));
        }
        if self.branch_marker_events() == 0 {
            violations.push("missing branch marker events".to_string());
        }
        if self.guidance_events() == 0 {
            violations.push("missing guidance events".to_string());
        }
        if violations.is_empty() {
            Ok(())
        } else {
            Err(violations)
        }
    }

    /// Return concise human-facing instrumentation gaps.
    pub fn gaps(&self) -> Vec<String> {
        let mut gaps = Vec::new();
        if !self.setup_complete {
            gaps.push("missing setup_complete lifecycle event".to_string());
        }
        if self.uncategorized_assertions > 0 {
            gaps.push(format!(
                "{} uncategorized assertion(s)",
                self.uncategorized_assertions
            ));
        }
        if !self.sometimes_without_success.is_empty() {
            gaps.push(format!(
                "{} sometimes assertion(s) without observed success",
                self.sometimes_without_success.len()
            ));
        }
        if !self.reachable_without_hit.is_empty() {
            gaps.push(format!(
                "{} reachable assertion(s) without observed hit",
                self.reachable_without_hit.len()
            ));
        }
        gaps
    }
}

fn exact_setup_record(
    value: &Value,
    line_no: usize,
) -> io::Result<&serde_json::Map<String, Value>> {
    let outer = value
        .as_object()
        .filter(|outer| outer.len() == 1)
        .ok_or_else(|| invalid_data(format!("invalid setup record at line {}", line_no + 1)))?;
    let setup = outer
        .get("antithesis_setup")
        .and_then(Value::as_object)
        .filter(|setup| setup.len() == 2)
        .ok_or_else(|| invalid_data(format!("invalid setup record at line {}", line_no + 1)))?;
    if setup.get("status").and_then(Value::as_str) != Some("complete")
        || !setup.contains_key("details")
    {
        return Err(invalid_data(format!(
            "invalid setup record at line {}",
            line_no + 1
        )));
    }
    Ok(setup)
}

fn invalid_data(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

fn required_string(value: &Value, field: &str, line_no: usize) -> io::Result<String> {
    let selected = value
        .get(field)
        .and_then(Value::as_str)
        .filter(|selected| !selected.is_empty())
        .ok_or_else(|| {
            invalid_data(format!(
                "assertion {field} must be a non-empty string at line {}",
                line_no + 1
            ))
        })?;
    Ok(selected.to_string())
}

fn required_bool(value: &Value, field: &str, line_no: usize) -> io::Result<bool> {
    value.get(field).and_then(Value::as_bool).ok_or_else(|| {
        invalid_data(format!(
            "assertion {field} must be a boolean at line {}",
            line_no + 1
        ))
    })
}

fn validate_category(raw: &Value, field_name: &str, line_no: usize) -> io::Result<String> {
    let category = raw
        .as_str()
        .filter(|cat| {
            !cat.is_empty() && cat.trim() == *cat && !cat.bytes().any(|b| b.is_ascii_control())
        })
        .ok_or_else(|| {
            invalid_data(format!(
                "{field_name} must be a non-empty trimmed string without ASCII control characters at line {}",
                line_no + 1
            ))
        })?;
    if category.eq_ignore_ascii_case("uncategorized") {
        Ok("uncategorized".to_string())
    } else {
        Ok(category.to_string())
    }
}

fn optional_details_category(details: &Value, line_no: usize) -> io::Result<Option<String>> {
    let Some(raw) = details.as_object().and_then(|object| object.get("category")) else {
        return Ok(None);
    };
    validate_category(raw, "assertion details.category", line_no).map(Some)
}

fn optional_assertion_fingerprint(payload: &Value, line_no: usize) -> io::Result<Option<String>> {
    let Some(raw) = payload.get("assertion_fingerprint") else {
        return Ok(None);
    };
    let fingerprint = raw
        .as_str()
        .filter(|fp| !fp.trim().is_empty())
        .ok_or_else(|| {
            invalid_data(format!(
                "assertion_fingerprint must be a non-empty string at line {}",
                line_no + 1
            ))
        })?;
    Ok(Some(fingerprint.to_string()))
}

fn handle_catalog_record(
    payload: &Value,
    line_no: usize,
    descriptor_categories: &mut BTreeMap<String, String>,
) -> io::Result<()> {
    let object = payload.as_object().ok_or_else(|| {
        invalid_data(format!(
            "chaoscontrol_assertion_catalog payload must be a JSON object at line {}",
            line_no + 1
        ))
    })?;
    let record = object
        .get("record")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            invalid_data(format!(
                "chaoscontrol_assertion_catalog record must be a string at line {}",
                line_no + 1
            ))
        })?;
    match record {
        "conflict" => {
            let detail = object
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("unspecified catalog conflict");
            Err(invalid_data(format!(
                "assertion catalog conflict at line {}: {detail}",
                line_no + 1
            )))
        }
        "begin" => {
            if object.get("valid").and_then(Value::as_bool) != Some(true) {
                return Err(invalid_data(format!(
                    "invalid assertion catalog begin record at line {}",
                    line_no + 1
                )));
            }
            Ok(())
        }
        "descriptor" => {
            let fingerprint = object
                .get("fingerprint")
                .and_then(Value::as_str)
                .filter(|fp| !fp.trim().is_empty())
                .ok_or_else(|| {
                    invalid_data(format!(
                        "catalog descriptor fingerprint must be a non-empty string at line {}",
                        line_no + 1
                    ))
                })?;
            let descriptor = object
                .get("descriptor")
                .and_then(Value::as_object)
                .ok_or_else(|| {
                    invalid_data(format!(
                        "catalog descriptor payload must be a JSON object at line {}",
                        line_no + 1
                    ))
                })?;
            let category = match descriptor.get("category") {
                Some(raw_category) => {
                    validate_category(raw_category, "catalog descriptor category", line_no)?
                }
                None => "uncategorized".to_string(),
            };
            if let Some(existing) = descriptor_categories.get(fingerprint) {
                if existing != &category {
                    return Err(invalid_data(format!(
                        "conflicting catalog descriptor category for fingerprint {fingerprint} at line {}",
                        line_no + 1
                    )));
                }
            } else {
                descriptor_categories.insert(fingerprint.to_string(), category);
            }
            Ok(())
        }
        "complete" => Ok(()),
        other => Err(invalid_data(format!(
            "unknown chaoscontrol_assertion_catalog record {other:?} at line {}",
            line_no + 1
        ))),
    }
}

#[derive(Debug, Clone)]
struct CatalogSite {
    message: String,
    assert_type: String,
    category: String,
    details_category: Option<String>,
    fingerprints: BTreeSet<String>,
    must_hit: Option<bool>,
    observed_hits: usize,
    success_count: usize,
    failure_count: usize,
    adoption_tracks: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_flags_missing_setup_and_unexercised_assertions() {
        let content = r#"
{"antithesis_assert":{"assert_type":"sometimes","condition":false,"hit":false,"must_hit":true,"id":"00000001","message":"write succeeds","display_type":"sometimes","details":{"category":"operation"}}}
{"antithesis_assert":{"assert_type":"reachability","condition":false,"hit":false,"must_hit":true,"id":"00000002","message":"leader elected","display_type":"reachability","details":{"category":"branch"}}}
{"antithesis_assert":{"assert_type":"always","condition":true,"hit":false,"must_hit":false,"id":"00000003","message":"single leader","display_type":"always","details":{"category":"uncategorized"}}}
{"chaoscontrol_random_choice":{"n":3,"choice":1}}
"#;
        let report = LocalDryRunReport::from_jsonl(content).unwrap();
        assert!(!report.setup_complete);
        assert_eq!(report.cataloged_assertions, 3);
        assert_eq!(report.exercised_assertions, 0);
        assert_eq!(report.random_choice_calls, 1);
        assert_eq!(report.uncategorized_assertions, 1);
        assert_eq!(report.unobserved_assertions.len(), 3);
        assert_eq!(report.assertion_coverage.len(), 3);
        assert!(report
            .assertion_coverage
            .iter()
            .all(|coverage| !coverage.observed && coverage.observed_hits == 0));
        assert_eq!(report.sometimes_without_success, vec!["write succeeds"]);
        assert_eq!(report.reachable_without_hit, vec!["leader elected"]);
        assert!(report
            .gaps()
            .contains(&"missing setup_complete lifecycle event".to_string()));
    }

    // r[verify chaoscontrol.diagnostic_sometimes.observations]
    #[test]
    fn report_records_setup_and_successful_sometimes() {
        let content = r#"
{"antithesis_setup":{"status":"complete","details":{"workload":"sample"}}}
{"antithesis_assert":{"assert_type":"sometimes","condition":false,"hit":false,"must_hit":true,"id":"00000001","message":"write succeeds","display_type":"sometimes","details":{"category":"operation"}}}
{"antithesis_assert":{"assert_type":"sometimes","condition":false,"hit":true,"must_hit":true,"id":"00000001","message":"write succeeds","display_type":"sometimes","details":{}}}
{"antithesis_assert":{"assert_type":"sometimes","condition":true,"hit":true,"must_hit":true,"id":"00000001","message":"write succeeds","display_type":"sometimes","details":{}}}
{"antithesis_assert":{"assert_type":"sometimes","condition":false,"hit":true,"must_hit":true,"id":"00000001","message":"write succeeds","display_type":"sometimes","details":{}}}
"#;
        let report = LocalDryRunReport::from_jsonl(content).unwrap();
        assert!(report.setup_complete);
        assert_eq!(report.lifecycle_events.get("setup_complete"), Some(&1));
        assert_eq!(report.cataloged_assertions, 1);
        assert_eq!(report.exercised_assertions, 1);
        assert!(report.sometimes_without_success.is_empty());
        assert!(report.unobserved_assertions.is_empty());
        assert_eq!(report.assertion_coverage[0].observed_hits, 3);
        assert_eq!(report.assertion_coverage[0].success_count, 1);
        assert_eq!(report.assertion_coverage[0].failure_count, 2);
        assert_eq!(report.failed_assertions, 0);
        assert!(report.gaps().is_empty());
    }

    // r[verify chaoscontrol.diagnostic_sometimes.observations]
    #[test]
    fn diagnostic_progress_gaps_and_safety_violations_remain_distinct() {
        for (assert_type, conditions, expected_violations) in [
            ("sometimes", &[false, false][..], 0),
            ("always", &[true, false, false][..], 2),
            ("reachability", &[false][..], 1),
        ] {
            let mut lines =
                vec![r#"{"antithesis_setup":{"status":"complete","details":{}}}"#.to_string()];
            for condition in conditions {
                lines.push(
                    serde_json::json!({"antithesis_assert": {
                        "assert_type": assert_type,
                        "condition": condition,
                        "hit": true,
                        "id": "property",
                        "message": "checked property",
                        "details": {"category": "invariant"},
                    }})
                    .to_string(),
                );
            }
            let report = LocalDryRunReport::from_jsonl(&lines.join("\n")).unwrap();
            assert_eq!(
                report.failed_assertions, expected_violations,
                "{assert_type}"
            );
            let site = &report.assertion_coverage[0];
            assert_eq!(site.observed_hits, conditions.len());
            assert_eq!(
                site.failure_count,
                conditions.iter().filter(|&&condition| !condition).count()
            );
            if assert_type == "sometimes" {
                assert_eq!(report.sometimes_without_success, ["checked property"]);
                assert!(report.gaps().iter().any(|gap| gap.contains("sometimes")));
            } else {
                assert!(report.sometimes_without_success.is_empty());
            }
        }
    }

    // r[verify chaoscontrol.diagnostic_optional.progress]
    #[test]
    fn quiet_progress_requires_hits_only_when_not_explicitly_optional() {
        for assert_type in ["reachability", "sometimes"] {
            for (must_hit, expected_gap) in [(None, true), (Some(true), true), (Some(false), false)]
            {
                let mut assertion = json!({
                    "assert_type": assert_type, "condition": false, "hit": false,
                    "id": "quiet", "message": "quiet property", "details": {"category": "branch"}
                });
                if let Some(must_hit) = must_hit {
                    assertion["must_hit"] = json!(must_hit);
                }
                let content = format!(
                    "{}\n{}",
                    json!({"antithesis_setup": {"status": "complete", "details": {}}}),
                    json!({"antithesis_assert": assertion})
                );
                let report = LocalDryRunReport::from_jsonl(&content).unwrap();
                assert_eq!(
                    !report.gaps().is_empty(),
                    expected_gap,
                    "{assert_type} {must_hit:?}"
                );
                assert_eq!(report.unobserved_assertions, ["quiet property"]);
                let site = &report.assertion_coverage[0];
                assert!(!site.observed);
                assert_eq!(
                    (site.observed_hits, site.success_count, site.failure_count),
                    (0, 0, 0)
                );
                assert_eq!(report.failed_assertions, 0);
            }
        }
    }

    // r[verify chaoscontrol.diagnostic_optional.progress]
    #[test]
    fn optional_execution_retains_violations_and_unsuccessful_progress() {
        for (assert_type, conditions, violations, progress_gap, counts) in [
            ("reachability", &[false][..], 1, false, (1, 0, 1)),
            ("always", &[false][..], 1, false, (1, 0, 1)),
            ("sometimes", &[false, false][..], 0, true, (2, 0, 2)),
            ("sometimes", &[false, true, false][..], 0, false, (3, 1, 2)),
        ] {
            let lines = conditions
                .iter()
                .map(|condition| {
                    json!({"antithesis_assert": {
                        "assert_type": assert_type, "condition": condition, "hit": true,
                        "must_hit": false, "id": "optional", "message": "optional property",
                        "details": {"category": "invariant"}
                    }})
                    .to_string()
                })
                .collect::<Vec<_>>()
                .join("\n");
            let report = LocalDryRunReport::from_jsonl(&lines).unwrap();
            assert_eq!(report.failed_assertions, violations, "{assert_type}");
            assert_eq!(!report.sometimes_without_success.is_empty(), progress_gap);
            assert!(report.reachable_without_hit.is_empty());
            assert!(report.unobserved_assertions.is_empty());
            let site = &report.assertion_coverage[0];
            assert_eq!(
                (site.observed_hits, site.success_count, site.failure_count),
                counts
            );
        }
    }

    // r[verify chaoscontrol.diagnostic_optional.progress]
    #[test]
    fn diagnostic_must_hit_metadata_cannot_silently_change_obligations() {
        let base = json!({"antithesis_assert": {
            "assert_type": "reachability", "condition": false, "hit": false,
            "id": "same", "message": "required path", "details": {"category": "branch"}
        }});
        for invalid in [Value::Null, json!("false"), json!(0), json!({})] {
            let mut record = base.clone();
            record["antithesis_assert"]["must_hit"] = invalid;
            assert!(LocalDryRunReport::from_jsonl(&record.to_string()).is_err());
        }
        for first in [false, true] {
            let mut declaration = base.clone();
            declaration["antithesis_assert"]["must_hit"] = json!(first);
            let mut conflicting = base.clone();
            conflicting["antithesis_assert"]["must_hit"] = json!(!first);
            assert!(
                LocalDryRunReport::from_jsonl(&format!("{declaration}\n{conflicting}")).is_err()
            );
            for compatible in [&base, &declaration] {
                let report = LocalDryRunReport::from_jsonl(&format!(
                    "{compatible}\n{declaration}\n{compatible}"
                ))
                .unwrap();
                assert_eq!(!report.reachable_without_hit.is_empty(), first);
                assert_eq!(report.assertion_coverage[0].observed_hits, 0);
            }
        }
    }

    #[test]
    fn report_records_adoption_tracks() {
        let content = r#"
{"antithesis_setup":{"status":"complete","details":{"workload":"sample","adoption_track":"external-harness"}}}
{"scenario_start":{"workload":"sample","scenario":"drive","adoption_track":"external-harness"}}
{"antithesis_assert":{"assert_type":"always","condition":true,"hit":true,"must_hit":false,"id":"00000001","message":"driver invariant","display_type":"always","details":{"category":"operation","adoption_track":"external-harness"}}}
{"antithesis_assert":{"assert_type":"always","condition":true,"hit":true,"must_hit":false,"id":"00000002","message":"internal invariant","display_type":"always","details":{"category":"service-invariant","instrumentation_source":"in-process-service"}}}
"#;
        let report = LocalDryRunReport::from_jsonl(content).unwrap();
        assert_eq!(report.adoption_tracks.get("external-harness"), Some(&3));
        assert_eq!(report.adoption_tracks.get("in-process-service"), Some(&1));
        assert_eq!(
            report.assertion_coverage[0].adoption_tracks,
            vec!["external-harness"]
        );
        assert_eq!(
            report.assertion_coverage[1].adoption_tracks,
            vec!["in-process-service"]
        );
    }
    #[test]
    fn legacy_diagnostic_parser_rejects_identity_conflicts() {
        let base = r#"{"antithesis_assert":{"assert_type":"always","condition":true,"hit":true,"id":"same-id","message":"base","details":{"category":"invariant"}}}"#;
        let conflicts = [
            r#"{"antithesis_assert":{"assert_type":"always","condition":true,"hit":true,"id":"same-id","message":"other","details":{"category":"invariant"}}}"#,
            r#"{"antithesis_assert":{"assert_type":"sometimes","condition":true,"hit":true,"id":"same-id","message":"base","details":{"category":"invariant"}}}"#,
            r#"{"antithesis_assert":{"assert_type":"always","condition":true,"hit":true,"id":"same-id","message":"base","details":{"category":"recovery"}}}"#,
        ];
        for conflict in conflicts {
            assert!(LocalDryRunReport::from_jsonl(&format!("{base}\n{conflict}\n")).is_err());
        }
        let malformed_id = r#"{"antithesis_assert":{"assert_type":"always","condition":true,"hit":true,"id":"","message":"base","details":{}}}"#;
        assert!(LocalDryRunReport::from_jsonl(malformed_id).is_err());
        let diagnostic = LocalDryRunReport::from_jsonl(&format!("{base}\n{base}\n"))
            .expect("exact duplicate legacy records");
        assert!(!diagnostic.collision_safe_evidence);
    }

    #[test]
    fn diagnostic_setup_and_json_shape_fail_closed() {
        const OVER_DEEP_LEVELS: usize = 65;
        const OVER_STRING_BUDGET: usize = 13 * 1024;
        let valid_prefix = "{\"antithesis_setup\":{\"status\":\"complete\",\"details\":null}}\n";
        for invalid in [
            r#"{"antithesis_setup":null}"#,
            r#"{"antithesis_setup":{"status":"pending","details":{}}}"#,
            r#"{"antithesis_setup":{"status":"complete"}}"#,
            r#"{"antithesis_setup":{"status":"complete","details":{},"extra":true}}"#,
        ] {
            assert!(LocalDryRunReport::from_jsonl(invalid).is_err());
            assert!(LocalDryRunReport::from_jsonl(&format!("{valid_prefix}{invalid}\n")).is_err());
        }
        let deep = format!(
            "{}0{}",
            "[".repeat(OVER_DEEP_LEVELS),
            "]".repeat(OVER_DEEP_LEVELS)
        );
        assert!(LocalDryRunReport::from_jsonl(&deep).is_err());
        assert!(LocalDryRunReport::from_jsonl(&format!("{valid_prefix}{deep}\n")).is_err());
        let strings = format!(r#"{{"value":"{}"}}"#, "x".repeat(OVER_STRING_BUDGET));
        assert!(LocalDryRunReport::from_jsonl(&strings).is_err());
        assert!(LocalDryRunReport::from_jsonl(&format!("{valid_prefix}{strings}\n")).is_err());
    }

    #[test]
    fn diagnostic_setup_keeps_first_completion_and_its_metadata() {
        for first in [
            serde_json::json!({"adoption_track": "first"}),
            Value::Null,
            serde_json::json!(false),
            serde_json::json!(7),
            serde_json::json!("ready"),
            serde_json::json!([{"adoption_track": "nested"}]),
        ] {
            let mut input = String::new();
            for details in [
                first.clone(),
                first.clone(),
                serde_json::json!({"adoption_track": "replacement"}),
                Value::Null,
            ] {
                input.push_str(
                    &serde_json::json!({"antithesis_setup": {
                        "status": "complete", "details": details
                    }})
                    .to_string(),
                );
                input.push('\n');
            }
            input.push_str("{\"after_setup\":{}}\n");
            input.push_str(concat!(
                r#"{"antithesis_assert":{"assert_type":"always","condition":true,"hit":true,"id":"1","message":"after setup","details":{"category":"invariant"}}}"#,
                "\n"
            ));
            let report = LocalDryRunReport::from_jsonl(&input).expect("valid repeated setup");
            assert!(report.setup_complete);
            assert_eq!(report.lifecycle_events.get("setup_complete"), Some(&1));
            assert_eq!(report.lifecycle_events.get("after_setup"), Some(&1));
            assert_eq!(
                report.adoption_tracks,
                if first.is_object() {
                    BTreeMap::from([("first".to_string(), 1)])
                } else {
                    BTreeMap::new()
                }
            );
            assert_eq!(report.exercised_assertions, 1);
        }
    }

    #[cfg(unix)]
    #[test]
    fn diagnostic_path_rejects_symlinks_and_non_regular_files() {
        use std::os::unix::fs::symlink;
        let root =
            std::env::temp_dir().join(format!("chaoscontrol-sdk-workload-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("create fixture directory");
        let target = root.join("report.jsonl");
        let link = root.join("report-link.jsonl");
        std::fs::write(
            &target,
            r#"{"antithesis_setup":{"status":"complete","details":{}}}"#,
        )
        .expect("write fixture");
        symlink(&target, &link).expect("create symlink");
        assert!(LocalDryRunReport::from_path(&link).is_err());
        assert!(LocalDryRunReport::from_path(&root).is_err());
        std::fs::remove_dir_all(root).expect("remove fixtures");
    }

    #[test]
    fn workload_harness_builds_shared_simulator_vm_adapter_identity() {
        let harness = WorkloadHarness::new("sample-rust-service")
            .with_adapter_version("sample-adapter-v1")
            .with_artifact_digest(
                "workload-adapter",
                "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
            );
        let simulator = harness.adapter_identity(
            "writes survive failover",
            "seed:42 schedule:no-faults",
            WorkloadEvidenceClass::SimulatorLocal,
        );
        let vm = harness.adapter_identity(
            "writes survive failover",
            "seed:42 schedule:no-faults",
            WorkloadEvidenceClass::VmSnapshotReplay,
        );
        assert_eq!(simulator.workload, vm.workload);
        assert_eq!(simulator.adapter_version, "sample-adapter-v1");
        assert_eq!(simulator.scenario, vm.scenario);
        assert_eq!(simulator.seed_or_schedule_ref, vm.seed_or_schedule_ref);
        assert_ne!(simulator.evidence_class, vm.evidence_class);
        assert_eq!(simulator.evidence_class.as_str(), "simulator-local");
        assert_eq!(vm.evidence_class.as_str(), "vm-snapshot-replay");
    }

    #[test]
    fn dry_run_report_exposes_branch_marker_and_guidance_counts() {
        let jsonl = concat!(
            r#"{"antithesis_setup":{"status":"complete","details":{}}}"#,
            "\n",
            r#"{"chaoscontrol_branch_marker":{"namespace":"demo","key":"cp1","owner":"demo","details":{}}}"#,
            "\n",
            r#"{"branch_marker":{"key":"legacy"}}"#,
            "\n",
            r#"{"antithesis_guidance":{"message":"watermark","guidance_type":"numeric","maximize":true,"data":{"v":7}}}"#,
            "\n",
            r#"{"chaoscontrol_assertion_catalog":{"record":"descriptor","fingerprint":"fp-cat-1","descriptor":{"category":"invariant","message":"categorized decl"}}}"#,
            "\n",
            r#"{"antithesis_assert":{"assert_type":"always","condition":false,"hit":false,"id":"cat-1","message":"categorized decl","details":{},"assertion_fingerprint":"fp-cat-1"}}"#,
            "\n",
            r#"{"antithesis_assert":{"assert_type":"always","condition":true,"hit":true,"id":"cat-1","message":"categorized decl","details":{},"assertion_fingerprint":"fp-cat-1"}}"#,
            "\n",
        );
        let report = LocalDryRunReport::from_jsonl(jsonl).expect("parse dry-run report");
        assert_eq!(report.branch_marker_events(), 2);
        assert_eq!(report.guidance_events(), 1);
        assert_eq!(report.uncategorized_assertions, 0);
        assert_eq!(report.exercised_assertions, 1);
        assert_eq!(report.failed_assertions, 0);
        assert!(report.gaps().is_empty());
        assert_eq!(report.check_tier0_gate(), Ok(()));
    }

    #[test]
    fn from_jsonl_rejects_empty_whitespace_and_non_string_details_category() {
        for bad_category in [
            json!(""),
            json!("   "),
            json!("\t\n"),
            Value::Null,
            json!(42),
            json!(true),
            json!([]),
            json!({}),
        ] {
            let line = json!({
                "antithesis_assert": {
                    "assert_type": "always",
                    "condition": true,
                    "hit": true,
                    "id": "cat-bad",
                    "message": "bad category",
                    "assertion_fingerprint": "fp-bad",
                    "details": {"category": bad_category}
                }
            })
            .to_string();
            let err = LocalDryRunReport::from_jsonl(&line)
                .expect_err("empty/whitespace/non-string details.category must fail closed");
            assert_eq!(err.kind(), io::ErrorKind::InvalidData);

            // Even with a valid catalog descriptor present, empty details.category must fail
            // instead of shadowing the descriptor or bypassing uncategorized_assertions.
            let with_descriptor = format!(
                "{}\n{}\n",
                json!({
                    "chaoscontrol_assertion_catalog": {
                        "record": "descriptor",
                        "fingerprint": "fp-bad",
                        "descriptor": {"category": "invariant"}
                    }
                }),
                line
            );
            let err = LocalDryRunReport::from_jsonl(&with_descriptor)
                .expect_err("empty details.category must not shadow catalog descriptor");
            assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        }
    }

    #[test]
    fn from_jsonl_resolves_catalog_descriptors_order_independently_and_rejects_conflicts() {
        // Descriptor emitted AFTER assertions still categorizes them.
        let descriptor_after = concat!(
            r#"{"antithesis_setup":{"status":"complete","details":{}}}"#,
            "\n",
            r#"{"antithesis_assert":{"assert_type":"always","condition":false,"hit":false,"id":"late-1","message":"late descriptor","details":{},"assertion_fingerprint":"fp-late"}}"#,
            "\n",
            r#"{"antithesis_assert":{"assert_type":"always","condition":true,"hit":true,"id":"late-1","message":"late descriptor","details":{},"assertion_fingerprint":"fp-late"}}"#,
            "\n",
            r#"{"chaoscontrol_assertion_catalog":{"record":"descriptor","fingerprint":"fp-late","descriptor":{"category":"invariant","message":"late descriptor"}}}"#,
            "\n",
        );
        let report =
            LocalDryRunReport::from_jsonl(descriptor_after).expect("late descriptor backfill");
        assert_eq!(report.uncategorized_assertions, 0);
        assert_eq!(report.assertion_coverage[0].category, "invariant");

        // Duplicate identical descriptor for the same fingerprint succeeds.
        let duplicate_same = format!(
            "{descriptor_after}{}\n",
            r#"{"chaoscontrol_assertion_catalog":{"record":"descriptor","fingerprint":"fp-late","descriptor":{"category":"invariant","message":"late descriptor"}}}"#
        );
        let report = LocalDryRunReport::from_jsonl(&duplicate_same)
            .expect("identical duplicate descriptor");
        assert_eq!(report.uncategorized_assertions, 0);

        // Conflicting duplicate descriptor categories for the same fingerprint fail closed.
        for conflicting_cat in ["recovery", "uncategorized"] {
            let conflicting_desc = format!(
                "{descriptor_after}{}\n",
                json!({
                    "chaoscontrol_assertion_catalog": {
                        "record": "descriptor",
                        "fingerprint": "fp-late",
                        "descriptor": {"category": conflicting_cat}
                    }
                })
            );
            let err = LocalDryRunReport::from_jsonl(&conflicting_desc)
                .expect_err("conflicting duplicate descriptor categories must fail");
            assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        }

        // Empty/whitespace descriptor category fails closed.
        for bad_desc_cat in [json!(""), json!("  "), Value::Null, json!(123)] {
            let bad = json!({
                "chaoscontrol_assertion_catalog": {
                    "record": "descriptor",
                    "fingerprint": "fp-bad-desc",
                    "descriptor": {"category": bad_desc_cat}
                }
            })
            .to_string();
            assert_eq!(
                LocalDryRunReport::from_jsonl(&bad).unwrap_err().kind(),
                io::ErrorKind::InvalidData
            );
        }

        // Matching details.category and descriptor category succeeds (in either order).
        let matching = concat!(
            r#"{"antithesis_assert":{"assert_type":"always","condition":true,"hit":true,"id":"match-1","message":"matching","details":{"category":"invariant"},"assertion_fingerprint":"fp-match"}}"#,
            "\n",
            r#"{"chaoscontrol_assertion_catalog":{"record":"descriptor","fingerprint":"fp-match","descriptor":{"category":"invariant"}}}"#,
            "\n",
        );
        let report = LocalDryRunReport::from_jsonl(matching).expect("matching categories");
        assert_eq!(report.uncategorized_assertions, 0);
        assert_eq!(report.assertion_coverage[0].category, "invariant");

        // Legacy macro compatibility: uncategorized descriptor + concrete details.category succeeds.
        let legacy_compat = concat!(
            r#"{"chaoscontrol_assertion_catalog":{"record":"descriptor","fingerprint":"fp-legacy","descriptor":{"category":"uncategorized"}}}"#,
            "\n",
            r#"{"antithesis_assert":{"assert_type":"always","condition":true,"hit":true,"id":"legacy-1","message":"legacy","details":{"category":"operation"},"assertion_fingerprint":"fp-legacy"}}"#,
            "\n",
        );
        let report = LocalDryRunReport::from_jsonl(legacy_compat)
            .expect("uncategorized descriptor with explicit details.category");
        assert_eq!(report.uncategorized_assertions, 0);
        assert_eq!(report.assertion_coverage[0].category, "operation");

        // Mismatch between details.category and concrete descriptor category fails closed
        // regardless of record order (including details.category="uncategorized" vs concrete).
        for details_cat in ["recovery", "uncategorized"] {
            let assert_line = json!({
                "antithesis_assert": {
                    "assert_type": "always",
                    "condition": true,
                    "hit": true,
                    "id": "mismatch-1",
                    "message": "mismatch",
                    "details": {"category": details_cat},
                    "assertion_fingerprint": "fp-mismatch"
                }
            });
            let desc_line = json!({
                "chaoscontrol_assertion_catalog": {
                    "record": "descriptor",
                    "fingerprint": "fp-mismatch",
                    "descriptor": {"category": "invariant"}
                }
            });
            for ordered in [
                format!("{desc_line}\n{assert_line}\n"),
                format!("{assert_line}\n{desc_line}\n"),
            ] {
                let err = LocalDryRunReport::from_jsonl(&ordered)
                    .expect_err("details.category vs descriptor category mismatch must fail");
                assert_eq!(err.kind(), io::ErrorKind::InvalidData);
            }
        }
    }

    #[test]
    fn from_jsonl_fails_closed_on_catalog_conflict_and_invalid_begin() {
        let valid_begin = concat!(
            r#"{"chaoscontrol_assertion_catalog":{"record":"begin","catalog_version":1,"expected_descriptors":0,"valid":true}}"#,
            "\n",
            r#"{"chaoscontrol_assertion_catalog":{"record":"complete","catalog_version":1,"descriptor_count":0,"catalog_token":"abc"}}"#,
            "\n",
        );
        assert!(LocalDryRunReport::from_jsonl(valid_begin).is_ok());

        for invalid in [
            r#"{"chaoscontrol_assertion_catalog":{"record":"conflict","error":"duplicate id"}}"#,
            r#"{"chaoscontrol_assertion_catalog":{"record":"begin","valid":false,"expected_descriptors":1}}"#,
            r#"{"chaoscontrol_assertion_catalog":{"record":"begin","expected_descriptors":1}}"#,
            r#"{"chaoscontrol_assertion_catalog":{"record":"begin","valid":"true"}}"#,
            r#"{"chaoscontrol_assertion_catalog":{"record":"unknown"}}"#,
            r#"{"chaoscontrol_assertion_catalog":null}"#,
            r#"{"chaoscontrol_assertion_catalog":123}"#,
        ] {
            let err = LocalDryRunReport::from_jsonl(invalid)
                .expect_err("invalid catalog record must fail closed");
            assert_eq!(err.kind(), io::ErrorKind::InvalidData, "{invalid}");
        }
    }

    #[test]
    fn from_jsonl_rejects_non_object_empty_multi_key_and_non_object_payloads() {
        for invalid in [
            "null",
            "123",
            "true",
            r#""just a string""#,
            "[]",
            "[1,2,3]",
            "{}",
            r#"{"a":{},"b":{}}"#,
            r#"{"antithesis_assert":{"assert_type":"always","condition":true,"hit":true,"id":"1","message":"m","details":{"category":"invariant"}},"extra":true}"#,
            r#"{"chaoscontrol_branch_marker":{"namespace":"n","key":"k"},"extra":1}"#,
            r#"{"antithesis_guidance":{"message":"g"},"extra":1}"#,
            r#"{"chaoscontrol_branch_marker":null}"#,
            r#"{"chaoscontrol_branch_marker":123}"#,
            r#"{"chaoscontrol_branch_marker":[]}"#,
            r#"{"branch_marker":null}"#,
            r#"{"branch_marker":"bad"}"#,
            r#"{"antithesis_guidance":null}"#,
            r#"{"antithesis_guidance":123}"#,
            r#"{"antithesis_guidance":[]}"#,
            r#"{"chaoscontrol_random_choice":null}"#,
            r#"{"antithesis_assert":null}"#,
            r#"{"antithesis_sdk":null}"#,
        ] {
            let err = LocalDryRunReport::from_jsonl(invalid)
                .expect_err("malformed JSONL shape must fail closed");
            assert_eq!(err.kind(), io::ErrorKind::InvalidData, "{invalid}");
        }
    }

    #[test]
    fn from_jsonl_rejects_concatenated_multi_session_traces() {
        let single_session = concat!(
            r#"{"antithesis_sdk":{"language":{"name":"Rust","version":"1.85"},"sdk_version":"0.1.0","protocol_version":"1.0.0"}}"#,
            "\n",
            r#"{"antithesis_setup":{"status":"complete","details":{}}}"#,
            "\n",
        );
        let report =
            LocalDryRunReport::from_jsonl(single_session).expect("single session trace succeeds");
        assert!(report.setup_complete);
        assert_eq!(report.lifecycle_events.get("antithesis_sdk"), Some(&1));

        let concatenated = format!("{single_session}{single_session}");
        let err = LocalDryRunReport::from_jsonl(&concatenated)
            .expect_err("concatenated multi-session trace must fail closed");
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        let msg = err.to_string().to_lowercase();
        assert!(
            msg.contains("concatenated") || msg.contains("append"),
            "expected concatenated/append-mode error message, got: {err}"
        );
    }

    #[test]
    fn check_tier0_gate_enforces_every_required_invariant() {
        let valid_report = || {
            let mut report = LocalDryRunReport {
                setup_complete: true,
                cataloged_assertions: 1,
                exercised_assertions: 1,
                failed_assertions: 0,
                uncategorized_assertions: 0,
                unobserved_assertions: Vec::new(),
                sometimes_without_success: Vec::new(),
                reachable_without_hit: Vec::new(),
                ..LocalDryRunReport::default()
            };
            report
                .lifecycle_events
                .insert("chaoscontrol_branch_marker".to_string(), 1);
            report
                .lifecycle_events
                .insert("antithesis_guidance".to_string(), 1);
            report
        };

        assert_eq!(valid_report().check_tier0_gate(), Ok(()));

        // Legacy `branch_marker` also satisfies branch_marker_events() > 0.
        let mut legacy_marker = valid_report();
        legacy_marker
            .lifecycle_events
            .remove("chaoscontrol_branch_marker");
        legacy_marker
            .lifecycle_events
            .insert("branch_marker".to_string(), 1);
        assert_eq!(legacy_marker.check_tier0_gate(), Ok(()));

        // 1. !setup_complete
        let mut r = valid_report();
        r.setup_complete = false;
        let errs = r.check_tier0_gate().unwrap_err();
        assert_eq!(errs.len(), 1);
        assert!(errs[0].contains("setup_complete"));

        // 2. cataloged_assertions == 0
        let mut r = valid_report();
        r.cataloged_assertions = 0;
        let errs = r.check_tier0_gate().unwrap_err();
        assert_eq!(errs.len(), 1);
        assert!(errs[0].contains("cataloged"));

        // 3. exercised_assertions == 0
        let mut r = valid_report();
        r.exercised_assertions = 0;
        let errs = r.check_tier0_gate().unwrap_err();
        assert_eq!(errs.len(), 1);
        assert!(errs[0].contains("exercised"));

        // 4. failed_assertions > 0
        let mut r = valid_report();
        r.failed_assertions = 2;
        let errs = r.check_tier0_gate().unwrap_err();
        assert_eq!(errs.len(), 1);
        assert!(errs[0].contains("failed"));

        // 5. uncategorized_assertions > 0
        let mut r = valid_report();
        r.uncategorized_assertions = 1;
        let errs = r.check_tier0_gate().unwrap_err();
        assert_eq!(errs.len(), 1);
        assert!(errs[0].contains("uncategorized"));

        // 6. !required_unobserved_assertions.is_empty()
        let mut r = valid_report();
        r.unobserved_assertions
            .push("optional unreachable branch".to_string());
        assert_eq!(r.check_tier0_gate(), Ok(()));
        r.required_unobserved_assertions
            .push("quiet invariant".to_string());
        let errs = r.check_tier0_gate().unwrap_err();
        assert_eq!(errs.len(), 1);
        assert!(errs[0].contains("unobserved"));

        // 7. !sometimes_without_success.is_empty()
        let mut r = valid_report();
        r.sometimes_without_success
            .push("sometimes progress".to_string());
        let errs = r.check_tier0_gate().unwrap_err();
        assert_eq!(errs.len(), 1);
        assert!(errs[0].contains("sometimes"));

        // 8. !reachable_without_hit.is_empty()
        let mut r = valid_report();
        r.reachable_without_hit.push("reachable branch".to_string());
        let errs = r.check_tier0_gate().unwrap_err();
        assert_eq!(errs.len(), 1);
        assert!(errs[0].contains("reachable"));

        // 9. branch_marker_events() == 0
        let mut r = valid_report();
        r.lifecycle_events.remove("chaoscontrol_branch_marker");
        let errs = r.check_tier0_gate().unwrap_err();
        assert_eq!(errs.len(), 1);
        assert!(errs[0].contains("branch marker"));

        // 10. guidance_events() == 0
        let mut r = valid_report();
        r.lifecycle_events.remove("antithesis_guidance");
        let errs = r.check_tier0_gate().unwrap_err();
        assert_eq!(errs.len(), 1);
        assert!(errs[0].contains("guidance"));

        // Empty report collects all applicable failures.
        let empty_errs = LocalDryRunReport::default().check_tier0_gate().unwrap_err();
        assert_eq!(empty_errs.len(), 5);
    }

    #[test]
    fn tier0_gate_allows_unobserved_must_hit_false_and_fails_required_unobserved() {
        let base_prefix = concat!(
            r#"{"antithesis_setup":{"status":"complete","details":{}}}"#,
            "\n",
            r#"{"chaoscontrol_branch_marker":{"namespace":"demo","key":"cp1","owner":"demo","details":{}}}"#,
            "\n",
            r#"{"antithesis_guidance":{"message":"watermark","guidance_type":"numeric","maximize":true,"hit":true,"guidance_data":{"left":5,"right":1}}}"#,
            "\n",
            r#"{"antithesis_assert":{"assert_type":"always","condition":true,"hit":true,"must_hit":true,"id":"inv-1","message":"observed invariant","details":{"category":"invariant"}}}"#,
            "\n",
        );

        // Unobserved cc_assert_unreachable! and cc_assert_always_or_unreachable! declarations
        // emit hit=false, must_hit=false and must PASS check_tier0_gate().
        let with_optional_unobserved = format!(
            "{base_prefix}{}\n{}\n",
            r#"{"antithesis_assert":{"assert_type":"reachability","condition":false,"hit":false,"must_hit":false,"id":"unreach-1","message":"forbidden path never reached","details":{"category":"invariant"}}}"#,
            r#"{"antithesis_assert":{"assert_type":"always","condition":true,"hit":false,"must_hit":false,"id":"aou-1","message":"optional invariant","details":{"category":"invariant"}}}"#,
        );
        let report = LocalDryRunReport::from_jsonl(&with_optional_unobserved)
            .expect("parse optional unobserved trace");
        assert_eq!(report.cataloged_assertions, 3);
        assert_eq!(report.exercised_assertions, 1);
        assert_eq!(report.unobserved_assertions.len(), 2);
        assert!(report.required_unobserved_assertions.is_empty());
        assert_eq!(report.check_tier0_gate(), Ok(()));

        // Unobserved must_hit=true or omitted must_hit (None) MUST FAIL check_tier0_gate().
        for (id, must_hit_field) in [
            ("req-true", Some(true)),
            ("req-none", None),
        ] {
            let mut decl = json!({
                "assert_type": "always",
                "condition": true,
                "hit": false,
                "id": id,
                "message": format!("required {id}"),
                "details": {"category": "invariant"}
            });
            if let Some(must_hit) = must_hit_field {
                decl["must_hit"] = json!(must_hit);
            }
            let trace = format!("{base_prefix}{}\n", json!({"antithesis_assert": decl}));
            let report = LocalDryRunReport::from_jsonl(&trace).expect("parse required unobserved");
            assert_eq!(report.unobserved_assertions, vec![format!("required {id}")]);
            assert_eq!(
                report.required_unobserved_assertions,
                vec![format!("required {id}")]
            );
            let errs = report
                .check_tier0_gate()
                .expect_err("required unobserved assertion must fail tier0 gate");
            assert!(
                errs.iter().any(|err| err.contains("unobserved")),
                "expected unobserved error for {id}, got: {errs:?}"
            );
        }
    }

    #[test]
    fn guidance_events_excludes_hit_false_declarations_and_validates_hit_type() {
        let base_prefix = concat!(
            r#"{"antithesis_setup":{"status":"complete","details":{}}}"#,
            "\n",
            r#"{"chaoscontrol_branch_marker":{"namespace":"demo","key":"cp1","owner":"demo","details":{}}}"#,
            "\n",
            r#"{"antithesis_assert":{"assert_type":"always","condition":true,"hit":true,"must_hit":true,"id":"inv-1","message":"observed invariant","details":{"category":"invariant"}}}"#,
            "\n",
        );

        let catalog_guidance_decl = r#"{"antithesis_guidance":{"guidance_type":"numeric","message":"watermark","id":"watermark","maximize":true,"guidance_data":null,"hit":false}}"#;
        let runtime_guidance_hit = r#"{"antithesis_guidance":{"guidance_type":"numeric","message":"watermark","id":"watermark","maximize":true,"guidance_data":{"left":9,"right":2},"hit":true}}"#;
        let legacy_guidance_no_hit = r#"{"antithesis_guidance":{"guidance_type":"numeric","message":"watermark","maximize":true,"data":{"v":7}}}"#;

        // Declaration-only guidance (hit: false) must NOT satisfy guidance_events() or check_tier0_gate().
        let decl_only = format!("{base_prefix}{catalog_guidance_decl}\n");
        let report = LocalDryRunReport::from_jsonl(&decl_only).expect("parse decl-only guidance");
        assert_eq!(report.guidance_events(), 0);
        let errs = report
            .check_tier0_gate()
            .expect_err("declaration-only guidance must fail tier0 gate");
        assert_eq!(errs, vec!["missing guidance events".to_string()]);

        // Catalog declaration + runtime hit=true counts only the runtime observation.
        let decl_and_hit = format!("{base_prefix}{catalog_guidance_decl}\n{runtime_guidance_hit}\n");
        let report = LocalDryRunReport::from_jsonl(&decl_and_hit).expect("parse runtime guidance");
        assert_eq!(report.guidance_events(), 1);
        assert_eq!(report.check_tier0_gate(), Ok(()));

        // Legacy guidance record omitting hit still counts as an observed guidance event.
        let legacy = format!("{base_prefix}{legacy_guidance_no_hit}\n");
        let report = LocalDryRunReport::from_jsonl(&legacy).expect("parse legacy guidance");
        assert_eq!(report.guidance_events(), 1);
        assert_eq!(report.check_tier0_gate(), Ok(()));

        // Non-boolean hit on antithesis_guidance must fail closed with InvalidData.
        for bad_hit in [
            Value::Null,
            json!("true"),
            json!("false"),
            json!(0),
            json!(1),
            json!([]),
            json!({}),
        ] {
            let line = json!({
                "antithesis_guidance": {
                    "message": "watermark",
                    "guidance_type": "numeric",
                    "maximize": true,
                    "hit": bad_hit
                }
            })
            .to_string();
            let err = LocalDryRunReport::from_jsonl(&line)
                .expect_err("non-boolean antithesis_guidance hit must fail closed");
            assert_eq!(err.kind(), io::ErrorKind::InvalidData, "hit={bad_hit}");
        }
    }

    #[test]
    fn from_jsonl_rejects_untrimmed_categories_and_multi_fingerprint_id_collisions() {
        // Untrimmed whitespace categories in details.category and catalog descriptors
        // must fail closed so `" uncategorized "` cannot bypass uncategorized_assertions.
        for untrimmed in [
            " uncategorized ",
            " uncategorized",
            "uncategorized ",
            "\tuncategorized",
            "invariant\n",
            " invariant ",
        ] {
            let assert_line = json!({
                "antithesis_assert": {
                    "assert_type": "always",
                    "condition": true,
                    "hit": true,
                    "id": "untrimmed-1",
                    "message": "untrimmed category",
                    "details": {"category": untrimmed}
                }
            })
            .to_string();
            let err = LocalDryRunReport::from_jsonl(&assert_line)
                .expect_err("untrimmed details.category must fail closed");
            assert_eq!(err.kind(), io::ErrorKind::InvalidData, "{untrimmed:?}");

            let desc_line = json!({
                "chaoscontrol_assertion_catalog": {
                    "record": "descriptor",
                    "fingerprint": "fp-untrimmed",
                    "descriptor": {"category": untrimmed}
                }
            })
            .to_string();
            let err = LocalDryRunReport::from_jsonl(&desc_line)
                .expect_err("untrimmed descriptor category must fail closed");
            assert_eq!(err.kind(), io::ErrorKind::InvalidData, "{untrimmed:?}");
        }

        // Two distinct assertion_fingerprints sharing the same compact id with disagreeing
        // catalog descriptor categories (including concrete "invariant" vs "uncategorized")
        // must fail closed in either order.
        for (cat_a, cat_b) in [
            ("invariant", "uncategorized"),
            ("uncategorized", "invariant"),
            ("invariant", "recovery"),
        ] {
            let trace = format!(
                "{}\n{}\n{}\n{}\n",
                json!({
                    "chaoscontrol_assertion_catalog": {
                        "record": "descriptor",
                        "fingerprint": "fp-a",
                        "descriptor": {"category": cat_a}
                    }
                }),
                json!({
                    "chaoscontrol_assertion_catalog": {
                        "record": "descriptor",
                        "fingerprint": "fp-b",
                        "descriptor": {"category": cat_b}
                    }
                }),
                json!({
                    "antithesis_assert": {
                        "assert_type": "always",
                        "condition": true,
                        "hit": true,
                        "id": "shared-id",
                        "message": "colliding site",
                        "details": {},
                        "assertion_fingerprint": "fp-a"
                    }
                }),
                json!({
                    "antithesis_assert": {
                        "assert_type": "always",
                        "condition": true,
                        "hit": true,
                        "id": "shared-id",
                        "message": "colliding site",
                        "details": {},
                        "assertion_fingerprint": "fp-b"
                    }
                }),
            );
            let err = LocalDryRunReport::from_jsonl(&trace)
                .expect_err("colliding multi-fingerprint descriptor categories must fail closed");
            assert_eq!(
                err.kind(),
                io::ErrorKind::InvalidData,
                "pair=({cat_a}, {cat_b})"
            );
        }
    }

    #[test]
    fn from_jsonl_rejects_colliding_fingerprint_with_omitted_or_missing_descriptor_category() {
        let assert_fp_a = json!({
            "antithesis_assert": {
                "assert_type": "always",
                "condition": true,
                "hit": true,
                "id": "shared-id",
                "message": "colliding site",
                "details": {},
                "assertion_fingerprint": "fp-a"
            }
        });
        let assert_fp_b = json!({
            "antithesis_assert": {
                "assert_type": "always",
                "condition": true,
                "hit": true,
                "id": "shared-id",
                "message": "colliding site",
                "details": {},
                "assertion_fingerprint": "fp-b"
            }
        });

        // 1. Second colliding fingerprint has a catalog descriptor that omits "category".
        // Must fail closed in either order so it cannot inherit fp-a's concrete category.
        for (categorized_fp, omitted_fp) in [("fp-a", "fp-b"), ("fp-b", "fp-a")] {
            let trace = format!(
                "{}\n{}\n{assert_fp_a}\n{assert_fp_b}\n",
                json!({
                    "chaoscontrol_assertion_catalog": {
                        "record": "descriptor",
                        "fingerprint": categorized_fp,
                        "descriptor": {"category": "invariant"}
                    }
                }),
                json!({
                    "chaoscontrol_assertion_catalog": {
                        "record": "descriptor",
                        "fingerprint": omitted_fp,
                        "descriptor": {"message": "colliding site"}
                    }
                }),
            );
            let err = LocalDryRunReport::from_jsonl(&trace)
                .expect_err("colliding fingerprint with omitted descriptor category must fail closed");
            assert_eq!(
                err.kind(),
                io::ErrorKind::InvalidData,
                "omitted category pair=({categorized_fp}, {omitted_fp})"
            );
        }

        // 2. Second colliding fingerprint has NO catalog descriptor at all.
        // Must fail closed regardless of which fingerprint has the descriptor.
        for categorized_fp in ["fp-a", "fp-b"] {
            let trace = format!(
                "{}\n{assert_fp_a}\n{assert_fp_b}\n",
                json!({
                    "chaoscontrol_assertion_catalog": {
                        "record": "descriptor",
                        "fingerprint": categorized_fp,
                        "descriptor": {"category": "invariant"}
                    }
                }),
            );
            let err = LocalDryRunReport::from_jsonl(&trace)
                .expect_err("colliding fingerprint missing catalog descriptor must fail closed");
            assert_eq!(
                err.kind(),
                io::ErrorKind::InvalidData,
                "missing descriptor categorized_fp={categorized_fp}"
            );
        }

        // 3. Same fingerprint with conflicting concrete vs omitted descriptor category fails closed.
        let desc_concrete = json!({
            "chaoscontrol_assertion_catalog": {
                "record": "descriptor",
                "fingerprint": "fp-same",
                "descriptor": {"category": "invariant"}
            }
        });
        let desc_omitted = json!({
            "chaoscontrol_assertion_catalog": {
                "record": "descriptor",
                "fingerprint": "fp-same",
                "descriptor": {"message": "same site"}
            }
        });
        for trace in [
            format!("{desc_concrete}\n{desc_omitted}\n"),
            format!("{desc_omitted}\n{desc_concrete}\n"),
        ] {
            let err = LocalDryRunReport::from_jsonl(&trace)
                .expect_err("duplicate fingerprint descriptor concrete vs omitted must fail closed");
            assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        }
    }

    #[test]
    fn from_jsonl_normalizes_uncategorized_case_variants_and_rejects_control_chars() {
        let base_prefix = concat!(
            r#"{"antithesis_setup":{"status":"complete","details":{}}}"#,
            "\n",
            r#"{"chaoscontrol_branch_marker":{"namespace":"demo","key":"cp1","owner":"demo","details":{}}}"#,
            "\n",
            r#"{"antithesis_guidance":{"message":"watermark","guidance_type":"numeric","maximize":true,"hit":true,"guidance_data":{"left":5,"right":1}}}"#,
            "\n",
        );

        // 1. Case variants of "uncategorized" in details.category and catalog descriptors must
        // be counted as uncategorized and fail check_tier0_gate().
        for variant in ["Uncategorized", "UNCATEGORIZED", "UnCaTeGoRiZeD"] {
            let via_details = format!(
                "{base_prefix}{}\n",
                json!({
                    "antithesis_assert": {
                        "assert_type": "always",
                        "condition": true,
                        "hit": true,
                        "must_hit": true,
                        "id": "case-details",
                        "message": "case variant details",
                        "details": {"category": variant}
                    }
                })
            );
            let report = LocalDryRunReport::from_jsonl(&via_details)
                .expect("case-variant details.category parses as uncategorized");
            assert_eq!(report.uncategorized_assertions, 1, "details={variant}");
            assert_eq!(
                report.assertion_coverage[0].category, "uncategorized",
                "details={variant}"
            );
            let errs = report
                .check_tier0_gate()
                .expect_err("case-variant uncategorized details must fail tier0 gate");
            assert!(
                errs.iter().any(|err| err.contains("uncategorized")),
                "details={variant} errs={errs:?}"
            );

            let via_descriptor = format!(
                "{base_prefix}{}\n{}\n",
                json!({
                    "chaoscontrol_assertion_catalog": {
                        "record": "descriptor",
                        "fingerprint": "fp-case",
                        "descriptor": {"category": variant}
                    }
                }),
                json!({
                    "antithesis_assert": {
                        "assert_type": "always",
                        "condition": true,
                        "hit": true,
                        "must_hit": true,
                        "id": "case-desc",
                        "message": "case variant descriptor",
                        "details": {},
                        "assertion_fingerprint": "fp-case"
                    }
                })
            );
            let report = LocalDryRunReport::from_jsonl(&via_descriptor)
                .expect("case-variant descriptor category parses as uncategorized");
            assert_eq!(report.uncategorized_assertions, 1, "descriptor={variant}");
            assert_eq!(
                report.assertion_coverage[0].category, "uncategorized",
                "descriptor={variant}"
            );
            let errs = report
                .check_tier0_gate()
                .expect_err("case-variant uncategorized descriptor must fail tier0 gate");
            assert!(
                errs.iter().any(|err| err.contains("uncategorized")),
                "descriptor={variant} errs={errs:?}"
            );
        }

        // Legacy compatibility: "Uncategorized" descriptor + concrete details.category succeeds,
        // while concrete descriptor + "Uncategorized" details.category fails closed.
        let legacy_case = format!(
            "{}\n{}\n",
            json!({
                "chaoscontrol_assertion_catalog": {
                    "record": "descriptor",
                    "fingerprint": "fp-legacy-case",
                    "descriptor": {"category": "Uncategorized"}
                }
            }),
            json!({
                "antithesis_assert": {
                    "assert_type": "always",
                    "condition": true,
                    "hit": true,
                    "id": "legacy-case",
                    "message": "legacy case",
                    "details": {"category": "operation"},
                    "assertion_fingerprint": "fp-legacy-case"
                }
            })
        );
        let report = LocalDryRunReport::from_jsonl(&legacy_case)
            .expect("Uncategorized descriptor allows explicit details.category");
        assert_eq!(report.uncategorized_assertions, 0);
        assert_eq!(report.assertion_coverage[0].category, "operation");

        let mismatch_case = format!(
            "{}\n{}\n",
            json!({
                "chaoscontrol_assertion_catalog": {
                    "record": "descriptor",
                    "fingerprint": "fp-mismatch-case",
                    "descriptor": {"category": "invariant"}
                }
            }),
            json!({
                "antithesis_assert": {
                    "assert_type": "always",
                    "condition": true,
                    "hit": true,
                    "id": "mismatch-case",
                    "message": "mismatch case",
                    "details": {"category": "Uncategorized"},
                    "assertion_fingerprint": "fp-mismatch-case"
                }
            })
        );
        let err = LocalDryRunReport::from_jsonl(&mismatch_case)
            .expect_err("concrete descriptor vs Uncategorized details must fail closed");
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);

        // 2. ASCII control characters in details.category and catalog descriptors must fail closed.
        for control_cat in [
            "uncategorized\u{0000}",
            "\u{0000}uncategorized",
            "in\u{0000}variant",
            "in\tvariant",
            "in\nvariant",
            "invariant\u{0007}",
            "invariant\u{007f}",
            "\u{001b}invariant",
        ] {
            let assert_line = json!({
                "antithesis_assert": {
                    "assert_type": "always",
                    "condition": true,
                    "hit": true,
                    "id": "ctrl-assert",
                    "message": "control char category",
                    "details": {"category": control_cat}
                }
            })
            .to_string();
            let err = LocalDryRunReport::from_jsonl(&assert_line)
                .expect_err("control chars in details.category must fail closed");
            assert_eq!(err.kind(), io::ErrorKind::InvalidData, "{control_cat:?}");

            let desc_line = json!({
                "chaoscontrol_assertion_catalog": {
                    "record": "descriptor",
                    "fingerprint": "fp-ctrl",
                    "descriptor": {"category": control_cat}
                }
            })
            .to_string();
            let err = LocalDryRunReport::from_jsonl(&desc_line)
                .expect_err("control chars in descriptor category must fail closed");
            assert_eq!(err.kind(), io::ErrorKind::InvalidData, "{control_cat:?}");
        }
    }
}
