//! Bounded VMM collection of SDK protocol-observation envelopes.
//!
//! Guest workloads emit one opaque envelope per observation through the
//! lifecycle event transport and leave the scheduler position unset. This
//! module owns two transport facts only: the bounded retention of admitted
//! envelopes and the deterministic scheduler position bound at arrival.
//!
//! Projection bytes stay opaque. Protocol meaning, cohort completeness, and
//! oracle results remain consumer-owned.
// r[impl chaoscontrol.protocol_observation.envelope]

use chaoscontrol_protocol::{decode_payload, HypercallPage, PAYLOAD_MAX};
use chaoscontrol_smr::observation::{
    Drain, ProtocolObservation, MAX_BYTES, MAX_PARTICIPANTS, MAX_RECORDS,
};
use serde_json::Value;

/// Lifecycle event name carrying one protocol-observation envelope.
pub const EVENT_NAME: &str = chaoscontrol_smr::observation::SCHEMA;

/// Lifecycle event name carrying one producer drain record.
pub const DRAIN_EVENT_NAME: &str = chaoscontrol_smr::observation::DRAIN_SCHEMA;

/// Retained records and bytes for one VM between evidence drains.
///
/// The default mirrors the published contract ceilings so VMM retention can
/// never exceed the aggregate bound one admitted profile can declare.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProtocolCollectionLimits {
    /// Maximum retained observations for this VM.
    pub records: u64,
    /// Maximum retained canonical envelope bytes for this VM.
    pub bytes: u64,
    /// Maximum retained producer drain records for this VM.
    pub drains: u64,
}

impl Default for ProtocolCollectionLimits {
    fn default() -> Self {
        Self {
            records: MAX_RECORDS,
            bytes: MAX_BYTES,
            drains: MAX_PARTICIPANTS as u64,
        }
    }
}

/// Rejections observed while collecting envelopes.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ProtocolCollectionRejections {
    /// The payload was not a canonical envelope object.
    pub malformed: u64,
    /// The producer supplied a scheduler position the VMM owns.
    pub scheduler_claimed: u64,
    /// The retained record bound was reached.
    pub record_bound: u64,
    /// The retained byte bound was reached.
    pub byte_bound: u64,
    /// The retained drain bound was reached.
    pub drain_bound: u64,
}

/// Retained volume and rejection counts for one VM.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ProtocolObservationState {
    /// Canonical envelope bytes currently retained.
    pub retained_bytes: u64,
    /// Rejections observed since construction or the last reset.
    pub rejections: ProtocolCollectionRejections,
}

/// Bounded per-VM retention for protocol-observation envelopes.
#[derive(Debug, Default)]
pub struct ProtocolObservationCollector {
    limits: ProtocolCollectionLimits,
    records: Vec<ProtocolObservation>,
    drains: Vec<Drain>,
    retained_bytes: u64,
    rejections: ProtocolCollectionRejections,
    /// Highest source sequence a decoded envelope or drain named. Taking the
    /// retained records keeps it; only a reset (restore) clears it.
    highest_sequence: u64,
}

impl ProtocolObservationCollector {
    /// Create a collector with explicit retention limits.
    pub fn with_limits(limits: ProtocolCollectionLimits) -> Self {
        Self {
            limits,
            records: Vec::new(),
            drains: Vec::new(),
            retained_bytes: 0,
            rejections: ProtocolCollectionRejections::default(),
            highest_sequence: 0,
        }
    }

    /// Retain one opaque envelope with the VMM-bound scheduler position.
    ///
    /// A producer-supplied non-empty `scheduler_ref` is rejected; the VMM never
    /// accepts a scheduler claim from the guest.
    pub fn collect(&mut self, json_details: &[u8], scheduler_ref: &str) {
        let Some(mut value) = serde_json::from_slice::<Value>(json_details).ok() else {
            self.reject_malformed();
            return;
        };
        let Some(object) = value.as_object_mut() else {
            self.reject_malformed();
            return;
        };
        match object.get("scheduler_ref") {
            None => {}
            Some(Value::String(existing)) if existing.is_empty() => {}
            Some(Value::String(_)) => {
                self.rejections.scheduler_claimed =
                    self.rejections.scheduler_claimed.saturating_add(1);
                return;
            }
            Some(_) => {
                self.reject_malformed();
                return;
            }
        }
        object.insert(
            "scheduler_ref".to_string(),
            Value::String(scheduler_ref.to_string()),
        );
        let Ok(observation) = serde_json::from_value::<ProtocolObservation>(value) else {
            self.reject_malformed();
            return;
        };
        self.highest_sequence = self.highest_sequence.max(observation.source_sequence);
        let Ok(encoded) = serde_json::to_vec(&observation) else {
            self.reject_malformed();
            return;
        };
        let record_bytes = encoded.len() as u64;
        if self.records.len() as u64 >= self.limits.records {
            self.rejections.record_bound = self.rejections.record_bound.saturating_add(1);
            return;
        }
        if self.retained_bytes.saturating_add(record_bytes) > self.limits.bytes {
            self.rejections.byte_bound = self.rejections.byte_bound.saturating_add(1);
            return;
        }
        self.retained_bytes += record_bytes;
        self.records.push(observation);
    }

    /// Retain one producer drain record exactly as the producer stated it.
    ///
    /// Drain semantics (finality, loss, last sequence) stay consumer-owned:
    /// cohort assembly decides whether the drain closes its source.
    pub fn collect_drain(&mut self, json_details: &[u8]) {
        let Ok(drain) = serde_json::from_slice::<Drain>(json_details) else {
            self.reject_malformed();
            return;
        };
        self.highest_sequence = self.highest_sequence.max(drain.last_sequence);
        if self.drains.len() as u64 >= self.limits.drains {
            self.rejections.drain_bound = self.rejections.drain_bound.saturating_add(1);
            return;
        }
        self.drains.push(drain);
    }

    /// Retained observations in arrival order.
    pub fn records(&self) -> &[ProtocolObservation] {
        &self.records
    }

    /// Retained drain records in arrival order.
    pub fn drains(&self) -> &[Drain] {
        &self.drains
    }

    /// Take retained drain records in arrival order.
    pub fn take_drains(&mut self) -> Vec<Drain> {
        std::mem::take(&mut self.drains)
    }

    /// Re-admit records and drains retained before a whole-VM restart.
    ///
    /// A controller restart restores the boot snapshot, which clears the
    /// collector. Carrying the earlier records keeps the pre-restart stream
    /// visible, and carrying `highest_sequence` (the pre-restart
    /// [`Self::highest_sequence`], which outlives records the runner already
    /// took) lets the restarted producer resume after it through
    /// [`Self::resume_sequence`]. A producer that still repeats source
    /// sequences under the same generation assembles as conflicting instead
    /// of silently replacing its history. Earlier rejection counts are added
    /// back, and retention bounds still apply.
    pub fn carry(
        &mut self,
        records: Vec<ProtocolObservation>,
        drains: Vec<Drain>,
        rejections: ProtocolCollectionRejections,
        highest_sequence: u64,
    ) {
        self.highest_sequence = self.highest_sequence.max(highest_sequence);
        let carried = &mut self.rejections;
        carried.malformed = carried.malformed.saturating_add(rejections.malformed);
        carried.scheduler_claimed = carried
            .scheduler_claimed
            .saturating_add(rejections.scheduler_claimed);
        carried.record_bound = carried.record_bound.saturating_add(rejections.record_bound);
        carried.byte_bound = carried.byte_bound.saturating_add(rejections.byte_bound);
        carried.drain_bound = carried.drain_bound.saturating_add(rejections.drain_bound);
        for record in records {
            let Ok(encoded) = serde_json::to_vec(&record) else {
                self.reject_malformed();
                continue;
            };
            let record_bytes = encoded.len() as u64;
            if self.records.len() as u64 >= self.limits.records {
                self.rejections.record_bound = self.rejections.record_bound.saturating_add(1);
                continue;
            }
            if self.retained_bytes.saturating_add(record_bytes) > self.limits.bytes {
                self.rejections.byte_bound = self.rejections.byte_bound.saturating_add(1);
                continue;
            }
            self.retained_bytes += record_bytes;
            self.records.push(record);
        }
        for drain in drains {
            if self.drains.len() as u64 >= self.limits.drains {
                self.rejections.drain_bound = self.rejections.drain_bound.saturating_add(1);
                continue;
            }
            self.drains.push(drain);
        }
    }

    /// Take retained observations in arrival order.
    pub fn take_records(&mut self) -> Vec<ProtocolObservation> {
        self.retained_bytes = 0;
        std::mem::take(&mut self.records)
    }

    /// Highest source sequence named by any envelope or drain this collector
    /// decoded or carried since construction or the last reset; 0 for none.
    pub fn highest_sequence(&self) -> u64 {
        self.highest_sequence
    }

    /// The next source sequence a producer on this VM must use: one after
    /// [`Self::highest_sequence`].
    pub fn resume_sequence(&self) -> u64 {
        self.highest_sequence.saturating_add(1)
    }

    /// Canonical bytes currently retained for this VM.
    pub fn retained_bytes(&self) -> u64 {
        self.retained_bytes
    }

    /// Rejections observed since construction or the last reset.
    pub fn rejections(&self) -> ProtocolCollectionRejections {
        self.rejections
    }

    /// Drop retained observations, drains and rejection counters.
    ///
    /// Snapshot and incremental restore call this because observations recorded
    /// on the abandoned branch are not facts about the restored state.
    pub fn reset(&mut self) {
        self.records.clear();
        self.drains.clear();
        self.retained_bytes = 0;
        self.rejections = ProtocolCollectionRejections::default();
        self.highest_sequence = 0;
    }

    fn reject_malformed(&mut self) {
        self.rejections.malformed = self.rejections.malformed.saturating_add(1);
    }
}

/// Collect one lifecycle hypercall payload when it carries an observation or
/// a producer drain.
///
/// Other lifecycle events are ignored. Decoded payloads that are not protocol
/// observations never touch the collector.
pub fn collect_hypercall(
    collector: &mut ProtocolObservationCollector,
    page: &HypercallPage,
    scheduler_ref: &str,
) {
    let payload_len = (page.payload_len as usize).min(PAYLOAD_MAX);
    let Some(decoded) = decode_payload(&page.payload[..payload_len]) else {
        return;
    };
    if decoded.message == EVENT_NAME {
        collector.collect(&decoded.json_details, scheduler_ref);
    } else if decoded.message == DRAIN_EVENT_NAME {
        collector.collect_drain(&decoded.json_details);
    }
}

/// Canonical `blake3:` reference for a deterministic scheduler position.
pub fn scheduler_position_ref(state_id: &crate::scheduler::core::ScheduleStateId) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut reference = String::with_capacity(7 + 64);
    reference.push_str("blake3:");
    for byte in state_id.0 {
        reference.push(HEX[(byte >> 4) as usize] as char);
        reference.push(HEX[(byte & 0x0f) as usize] as char);
    }
    reference
}

#[cfg(test)]
// r[verify chaoscontrol.protocol_observation.validation]
mod tests {
    use super::*;
    use serde_json::json;

    const REFERENCE: &str =
        "blake3:0000000000000000000000000000000000000000000000000000000000000001";
    const SCHEDULER: &str =
        "blake3:0000000000000000000000000000000000000000000000000000000000000002";

    fn envelope() -> Value {
        json!({
            "schema": EVENT_NAME,
            "profile_ref": REFERENCE,
            "protocol_ref": REFERENCE,
            "projection_schema_ref": REFERENCE,
            "participant_ref": REFERENCE,
            "producer_ref": REFERENCE,
            "guest_id": 0,
            "generation": 1,
            "source_sequence": 1,
            "transition_class_ref": REFERENCE,
            "boundary_ref": REFERENCE,
            "projection_ref": REFERENCE,
            "projection": [1, 2, 3],
            "scheduler_ref": "",
            "dropped": 0,
        })
    }

    fn collect(collector: &mut ProtocolObservationCollector, value: &Value) {
        let bytes = serde_json::to_vec(value).unwrap();
        collector.collect(&bytes, SCHEDULER);
    }

    fn hypercall_page(message: &str, details: &[u8]) -> HypercallPage {
        let mut page = HypercallPage::zeroed();
        let length = chaoscontrol_protocol::encode_payload(&mut page.payload, message, details)
            .expect("encoded hypercall payload fits the page");
        page.payload_len = length as u16;
        page
    }

    #[test]
    fn envelope_retains_opaque_projection_with_bound_scheduler_position() {
        let mut collector = ProtocolObservationCollector::default();
        collect(&mut collector, &envelope());
        assert_eq!(collector.records().len(), 1);
        assert!(collector.retained_bytes() > 0);
        let record = &collector.records()[0];
        assert_eq!(record.scheduler_ref, SCHEDULER);
        assert_eq!(record.projection, Some(vec![1, 2, 3]));
        assert_eq!(record.projection_ref, REFERENCE);
        assert_eq!(
            collector.rejections(),
            ProtocolCollectionRejections::default()
        );
    }

    #[test]
    fn missing_scheduler_slot_is_bound_by_the_vmm() {
        let mut collector = ProtocolObservationCollector::default();
        let mut value = envelope();
        value.as_object_mut().unwrap().remove("scheduler_ref");
        collect(&mut collector, &value);
        assert_eq!(collector.records().len(), 1);
        assert_eq!(collector.records()[0].scheduler_ref, SCHEDULER);
    }

    #[test]
    fn producer_scheduler_claims_and_malformed_envelopes_are_rejected() {
        let mut collector = ProtocolObservationCollector::default();
        let mut claimed = envelope();
        claimed["scheduler_ref"] = json!(SCHEDULER);
        collect(&mut collector, &claimed);

        let mut unknown = envelope();
        unknown["unexpected"] = json!(true);
        collect(&mut collector, &unknown);

        let mut wrong_type = envelope();
        wrong_type["scheduler_ref"] = json!(7);
        collect(&mut collector, &wrong_type);

        collector.collect(b"not-json", SCHEDULER);
        collector.collect(b"[]", SCHEDULER);

        assert!(collector.records().is_empty());
        assert_eq!(collector.retained_bytes(), 0);
        assert_eq!(collector.rejections().scheduler_claimed, 1);
        assert_eq!(collector.rejections().malformed, 4);
    }

    #[test]
    fn retention_bounds_fail_closed_and_count_rejections() {
        let mut collector = ProtocolObservationCollector::with_limits(ProtocolCollectionLimits {
            records: 1,
            bytes: u64::MAX,
            drains: 1,
        });
        collect(&mut collector, &envelope());
        collect(&mut collector, &envelope());
        assert_eq!(collector.records().len(), 1);
        assert_eq!(collector.rejections().record_bound, 1);

        let mut collector = ProtocolObservationCollector::with_limits(ProtocolCollectionLimits {
            records: u64::MAX,
            bytes: 1,
            drains: 1,
        });
        collect(&mut collector, &envelope());
        assert!(collector.records().is_empty());
        assert_eq!(collector.retained_bytes(), 0);
        assert_eq!(collector.rejections().byte_bound, 1);
    }

    #[test]
    fn take_and_reset_clear_retained_state() {
        let mut collector = ProtocolObservationCollector::default();
        collect(&mut collector, &envelope());
        let taken = collector.take_records();
        assert_eq!(taken.len(), 1);
        assert!(collector.records().is_empty());
        assert_eq!(collector.retained_bytes(), 0);

        collect(&mut collector, &envelope());
        collector.collect(b"not-json", SCHEDULER);
        collector.reset();
        assert!(collector.records().is_empty());
        assert_eq!(
            collector.rejections(),
            ProtocolCollectionRejections::default()
        );
    }

    #[test]
    fn hypercall_payload_round_trip_binds_scheduler_position() {
        let mut collector = ProtocolObservationCollector::default();
        let details = serde_json::to_vec(&envelope()).unwrap();
        let page = hypercall_page(EVENT_NAME, &details);
        collect_hypercall(&mut collector, &page, SCHEDULER);
        assert_eq!(collector.records().len(), 1);
        assert_eq!(collector.records()[0].scheduler_ref, SCHEDULER);
        assert_eq!(
            collector.rejections(),
            ProtocolCollectionRejections::default()
        );
    }

    #[test]
    fn unrelated_or_empty_lifecycle_events_are_ignored() {
        let mut collector = ProtocolObservationCollector::default();
        let setup = hypercall_page("setup_complete", b"{}");
        collect_hypercall(&mut collector, &setup, SCHEDULER);
        let empty = HypercallPage::zeroed();
        collect_hypercall(&mut collector, &empty, SCHEDULER);
        assert!(collector.records().is_empty());
        assert_eq!(
            collector.rejections(),
            ProtocolCollectionRejections::default()
        );
    }

    #[test]
    fn sdk_producer_envelopes_collect_with_one_based_sequences() {
        let producer = chaoscontrol_sdk::protocol_observation::ProtocolObservationProducer::new(
            REFERENCE, REFERENCE, REFERENCE, REFERENCE, REFERENCE, 0, 1,
        )
        .expect("valid producer references");
        let value = producer
            .envelope(REFERENCE, REFERENCE, Some(b"opaque"), 1)
            .expect("bounded envelope");
        let bytes = serde_json::to_vec(&value).unwrap();
        let mut collector = ProtocolObservationCollector::default();
        collector.collect(&bytes, SCHEDULER);
        assert_eq!(collector.records().len(), 1);
        assert_eq!(collector.records()[0].source_sequence, 1);
        assert_eq!(collector.records()[0].scheduler_ref, SCHEDULER);
    }

    #[test]
    fn scheduler_position_references_are_canonical_and_distinct() {
        let first = crate::scheduler::core::ScheduleStateId([1; 32]);
        let second = crate::scheduler::core::ScheduleStateId([2; 32]);
        let reference = scheduler_position_ref(&first);
        assert_eq!(reference.len(), 71);
        assert_eq!(reference, scheduler_position_ref(&first));
        assert!(reference.starts_with("blake3:"));
        assert_ne!(reference, scheduler_position_ref(&second));
    }

    fn drain_value() -> Value {
        json!({
            "participant_ref": REFERENCE,
            "producer_ref": REFERENCE,
            "generation": 1,
            "last_sequence": 1,
            "dropped": 0,
            "final_drain": true,
        })
    }

    // r[verify chaoscontrol.molten_cohort.inline_projection]
    #[test]
    fn drains_are_retained_bounded_and_cleared_with_records() {
        let mut collector = ProtocolObservationCollector::with_limits(ProtocolCollectionLimits {
            records: u64::MAX,
            bytes: u64::MAX,
            drains: 1,
        });
        let bytes = serde_json::to_vec(&drain_value()).unwrap();
        let page = hypercall_page(DRAIN_EVENT_NAME, &bytes);
        collect_hypercall(&mut collector, &page, SCHEDULER);
        collect_hypercall(&mut collector, &page, SCHEDULER);
        assert_eq!(collector.drains().len(), 1);
        assert_eq!(collector.rejections().drain_bound, 1);
        assert!(collector.drains()[0].final_drain);

        let mut unknown = drain_value();
        unknown["claimed_complete"] = json!(true);
        collector.collect_drain(&serde_json::to_vec(&unknown).unwrap());
        collector.collect_drain(b"[]");
        assert_eq!(collector.rejections().malformed, 2);
        assert!(collector.records().is_empty());

        assert_eq!(collector.take_drains().len(), 1);
        collector.collect_drain(&bytes);
        collector.reset();
        assert!(collector.drains().is_empty());
    }

    #[test]
    fn restart_carry_keeps_the_earlier_stream_and_rejections() {
        let mut collector = ProtocolObservationCollector::default();
        collect(&mut collector, &envelope());
        collector.collect_drain(&serde_json::to_vec(&drain_value()).unwrap());
        collector.collect(b"not-json", SCHEDULER);
        let records = collector.take_records();
        let drains = collector.take_drains();
        let rejections = collector.rejections();
        let highest = collector.highest_sequence();
        collector.reset();
        collector.carry(records, drains, rejections, highest);
        collect(&mut collector, &envelope());
        // The restarted producer repeated sequence 1: both stay visible.
        assert_eq!(collector.records().len(), 2);
        assert_eq!(collector.drains().len(), 1);
        assert_eq!(collector.rejections().malformed, 1);

        let mut bounded = ProtocolObservationCollector::with_limits(ProtocolCollectionLimits {
            records: 1,
            bytes: u64::MAX,
            drains: 0,
        });
        let carried = collector.take_records();
        let carried_drains = collector.take_drains();
        bounded.carry(
            carried,
            carried_drains,
            ProtocolCollectionRejections::default(),
            0,
        );
        assert_eq!(bounded.records().len(), 1);
        assert_eq!(bounded.rejections().record_bound, 1);
        assert_eq!(bounded.rejections().drain_bound, 1);
    }

    // r[verify chaoscontrol.molten_cohort.inline_projection]
    #[test]
    fn resume_sequence_outlives_taken_records_and_carries_across_restart() {
        let mut collector = ProtocolObservationCollector::default();
        assert_eq!(
            collector.resume_sequence(),
            1,
            "an empty stream starts at 1"
        );
        let mut third = envelope();
        third["source_sequence"] = json!(3);
        collect(&mut collector, &third);
        assert_eq!(collector.take_records().len(), 1);
        assert_eq!(
            collector.resume_sequence(),
            4,
            "taking records keeps the mark"
        );
        let mut drain = drain_value();
        drain["last_sequence"] = json!(5);
        collector.collect_drain(&serde_json::to_vec(&drain).unwrap());
        assert_eq!(
            collector.resume_sequence(),
            6,
            "a drain's last sequence counts"
        );

        // A whole-VM restart resets the collector, then carries the mark.
        let highest = collector.highest_sequence();
        collector.reset();
        assert_eq!(
            collector.resume_sequence(),
            1,
            "a restore forgets the abandoned branch"
        );
        collector.carry(
            Vec::new(),
            Vec::new(),
            ProtocolCollectionRejections::default(),
            highest,
        );
        assert_eq!(collector.resume_sequence(), 6);
        // A malformed envelope names no sequence and moves nothing.
        collector.collect(b"not-json", SCHEDULER);
        assert_eq!(collector.resume_sequence(), 6);
    }

    mod guest_history {
        use super::*;
        use chaoscontrol_sdk::protocol_observation::{
            ProtocolObservationError, ProtocolObservationProducer,
        };
        use chaoscontrol_smr::observation::bundle::{
            artifact_digest, build_bundle, BundleInputs, ExperimentalTrust, MeasuredArtifact,
            RetainedArtifact, EXPERIMENTAL_KEY_CLASS, SIGNATURE_NAMESPACE, TRUST_NON_CLAIMS,
            TRUST_SCHEMA,
        };
        use chaoscontrol_smr::observation::guest::{sources_ref, GuestSource};
        use chaoscontrol_smr::observation::{
            assemble_cohort, projection_ref, Bounds, Completeness, MarkerPolicy, Participant,
            ProtocolProfile, NON_CLAIMS, PROFILE_SCHEMA,
        };
        use chaoscontrol_smr::{
            admit_profile, chain_transition, ChainObservation, LivenessProfile, ObservationMode,
            SafetyVerdict, SmrWorkloadPlan, SmrWorkloadProfile, WorkloadBounds,
        };

        const GUESTS: u32 = 3;

        fn reference(label: &str) -> String {
            projection_ref(label.as_bytes())
        }

        fn profile() -> ProtocolProfile {
            ProtocolProfile {
                schema: PROFILE_SCHEMA.into(),
                protocol_ref: reference("protocol"),
                projection_schema_ref: reference("chain-json"),
                boundary_schema_ref: reference("command-index"),
                oracle_adapter_ref: reference("adapter"),
                independent_oracle_ref: reference("independent"),
                novelty_selection_ref: reference("projection-refs"),
                marker_policy: MarkerPolicy::Disabled,
                participants: (0..GUESTS)
                    .map(|guest_id| Participant {
                        participant_ref: reference(&format!("participant-{guest_id}")),
                        producer_ref: reference(&format!("producer-{guest_id}")),
                        guest_id,
                        generation: 1,
                    })
                    .collect(),
                bounds: Bounds {
                    records: 16,
                    record_bytes: 4096,
                    total_bytes: 65536,
                    boundaries: 4,
                    cohort_backlog: 4,
                    oracle_work: 16,
                },
                non_claims: NON_CLAIMS.iter().map(|s| s.to_string()).collect(),
            }
        }

        fn plan() -> SmrWorkloadPlan {
            admit_profile(&SmrWorkloadProfile {
                schema: chaoscontrol_smr::PROFILE_SCHEMA.into(),
                profile_id: "vmm-collected".into(),
                initial_state_ref: reference("empty"),
                observation_mode: ObservationMode::Lossless,
                bounds: WorkloadBounds {
                    maximum_commands: 4,
                    maximum_command_bytes: 128,
                    maximum_clients: 1,
                    maximum_concurrency: 1,
                    maximum_virtual_progress: 100,
                    maximum_trace_events: 16,
                    maximum_fault_actions: 4,
                    maximum_replay_events: 32,
                    maximum_evidence_bytes: 65536,
                    maximum_reduction_attempts: 8,
                },
                liveness: LivenessProfile {
                    profile_id: "stable".into(),
                    required_progress: 1,
                    virtual_progress_horizon: 20,
                },
            })
            .unwrap()
        }

        /// One VM: an SDK producer emits a real inline ChainObservation and its
        /// drain through the hypercall page; the VMM collector retains both.
        fn collect_guest(
            profile: &ProtocolProfile,
            plan: &SmrWorkloadPlan,
            participant: &Participant,
        ) -> ProtocolObservationCollector {
            let mut producer = ProtocolObservationProducer::new(
                &profile.admit().unwrap(),
                &profile.protocol_ref,
                &profile.projection_schema_ref,
                &participant.participant_ref,
                &participant.producer_ref,
                participant.guest_id,
                participant.generation,
            )
            .unwrap();
            let projection = serde_json::to_vec(&ChainObservation {
                event_sequence: producer.next_sequence(),
                profile_ref: plan.profile_ref.clone(),
                replica_id: participant.participant_ref[7..].into(),
                command_index: 1,
                prior_digest: plan.genesis_digest.clone(),
                digest: chain_transition(&plan.profile_ref, 1, &plan.genesis_digest, b"put")
                    .unwrap(),
                application_state_ref: reference("state-1"),
            })
            .unwrap();
            let sequence = producer.next_sequence();
            let envelope = producer
                .envelope(
                    &reference("committed-apply"),
                    &reference("command-index:1"),
                    Some(&projection),
                    sequence,
                )
                .unwrap();
            producer
                .observe(
                    &reference("committed-apply"),
                    &reference("command-index:1"),
                    Some(&projection),
                )
                .unwrap();
            let scheduler = reference(&format!("scheduler-{}", participant.guest_id));
            let mut collector = ProtocolObservationCollector::default();
            let details = serde_json::to_vec(&envelope).unwrap();
            collect_hypercall(
                &mut collector,
                &hypercall_page(EVENT_NAME, &details),
                &scheduler,
            );
            let drain = serde_json::to_vec(&producer.drain_record(true)).unwrap();
            collect_hypercall(
                &mut collector,
                &hypercall_page(DRAIN_EVENT_NAME, &drain),
                &scheduler,
            );
            assert_eq!(
                collector.rejections(),
                ProtocolCollectionRejections::default()
            );
            collector
        }

        // r[verify chaoscontrol.molten_cohort.inline_projection]
        // r[verify chaoscontrol.molten_cohort.intake]
        #[test]
        fn sdk_inline_projections_collected_by_the_vmm_pass_guest_history() {
            let profile = profile();
            let plan = plan();
            let mut observations = Vec::new();
            let mut drains = Vec::new();
            for participant in &profile.participants {
                let mut collector = collect_guest(&profile, &plan, participant);
                observations.extend(collector.take_records());
                drains.extend(collector.take_drains());
            }
            for record in &observations {
                let bytes = record.projection.as_ref().expect("inline projection");
                assert_eq!(record.projection_ref, projection_ref(bytes));
            }
            let boundary = reference("command-index:1");
            let cohort = assemble_cohort(&profile, &boundary, &observations, &drains).unwrap();
            assert_eq!(
                cohort.completeness,
                Completeness::Complete,
                "{:?}",
                cohort.blockers
            );

            let sources: Vec<GuestSource> = (0..GUESTS)
                .map(|guest_id| GuestSource {
                    guest_id,
                    executable_ref: reference("node"),
                    source_revision_ref: reference("revision"),
                    adapter_ref: reference("wrapper"),
                    launch_contract_ref: reference("contract"),
                })
                .collect();
            let artifacts: Vec<RetainedArtifact> = [
                ("kernel", "vmlinux"),
                ("initrd", "initrd"),
                ("run-config", "run-config.json"),
                ("observations", "observations.json"),
                ("drains", "drains.json"),
            ]
            .iter()
            .map(|(role, name)| RetainedArtifact {
                role: role.to_string(),
                name: name.to_string(),
                digest: artifact_digest(&blake3::hash(name.as_bytes())),
                bytes: 1,
                location: name.to_string(),
            })
            .collect();
            let measured: Vec<MeasuredArtifact> = artifacts
                .iter()
                .map(|a| MeasuredArtifact {
                    name: a.name.clone(),
                    digest: a.digest.clone(),
                    bytes: a.bytes,
                })
                .collect();
            let trust = ExperimentalTrust {
                schema: TRUST_SCHEMA.into(),
                campaign_id: "vmm-collected".into(),
                key_class: EXPERIMENTAL_KEY_CLASS.into(),
                public_key: "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAITest".into(),
                signature_namespace: SIGNATURE_NAMESPACE.into(),
                sources_ref: sources_ref(&sources).unwrap(),
                non_claims: TRUST_NON_CLAIMS.iter().map(|s| s.to_string()).collect(),
            };
            let (bundle, _) = build_bundle(BundleInputs {
                profile: &profile,
                boundary_ref: &boundary,
                plan: &plan,
                sources,
                observations: observations.clone(),
                drains: drains.clone(),
                artifacts: &artifacts,
                measured: &measured,
                trust: &trust,
            })
            .unwrap();
            assert_eq!(bundle.verdict, SafetyVerdict::Pass);

            // Without the guest's final drain the same records stay incomplete.
            drains.pop();
            let cohort = assemble_cohort(&profile, &boundary, &observations, &drains).unwrap();
            assert_eq!(cohort.completeness, Completeness::Incomplete);
        }

        #[test]
        fn oversized_inline_projection_never_reaches_the_collector() {
            let profile = profile();
            let participant = &profile.participants[0];
            let mut producer = ProtocolObservationProducer::new(
                &profile.admit().unwrap(),
                &profile.protocol_ref,
                &profile.projection_schema_ref,
                &participant.participant_ref,
                &participant.producer_ref,
                participant.guest_id,
                participant.generation,
            )
            .unwrap();
            let large = vec![b'x'; 3000];
            assert_eq!(
                producer.observe(
                    &reference("committed-apply"),
                    &reference("command-index:1"),
                    Some(&large)
                ),
                Err(ProtocolObservationError::EnvelopeTooLarge)
            );
            let drain = producer.drain_record(true);
            assert_eq!(drain["dropped"], 1);
            let mut collector = ProtocolObservationCollector::default();
            collector.collect_drain(&serde_json::to_vec(&drain).unwrap());
            assert_eq!(collector.drains()[0].dropped, 1);
        }
    }
}
