// r[impl chaoscontrol.protocol_observation.envelope]
//! Bounded guest-side protocol-observation producer.
//!
//! Emits opaque envelope events through the existing lifecycle hypercall. The
//! producer owns only sequence and loss accounting; workloads own protocol
//! meaning and the VMM owns scheduler-position binding and cohort assembly.
//!
//! Inline projection bytes travel inside the envelope so a consumer oracle can
//! read the exact projection the workload emitted. An envelope that would not
//! fit one hypercall page is never sent truncated: it is counted as dropped.

use serde_json::json;

/// Lifecycle event name carrying one protocol observation envelope.
pub const PROTOCOL_OBSERVATION_EVENT: &str = "chaoscontrol.protocol-observation.v1";

/// Lifecycle event name carrying one producer drain record.
pub const PROTOCOL_OBSERVATION_DRAIN_EVENT: &str = "chaoscontrol.protocol-observation-drain.v1";

/// Maximum reference length mirrored from the cohort contract.
pub const MAX_REFERENCE_LENGTH: usize = 256;

/// Maximum optional projection bytes accepted as an inline projection.
///
/// The encoded envelope must also fit one hypercall page; see
/// [`envelope_fits`].
pub const MAX_PROJECTION_BYTES: usize = 4096;

/// Domain mirrored from `chaoscontrol_smr::observation::projection_ref`.
const PROJECTION_DOMAIN: &[u8] = b"chaoscontrol.protocol-projection.v1\0";

/// Two little-endian `u16` length fields frame the event name and details.
const PAYLOAD_LENGTH_FIELDS: usize = 2 * core::mem::size_of::<u16>();

/// Guest-side producer for one participant stream.
#[derive(Debug, Clone)]
pub struct ProtocolObservationProducer {
    profile_ref: String,
    protocol_ref: String,
    projection_schema_ref: String,
    participant_ref: String,
    producer_ref: String,
    guest_id: u32,
    generation: u64,
    next_sequence: u64,
    dropped: u64,
}

/// Rejection for producer construction or emission.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProtocolObservationError {
    /// A reference is empty, too long, or not a lowercase BLAKE3 reference.
    InvalidReference,
    /// The projection exceeds the inline bound.
    ProjectionTooLarge,
    /// The encoded envelope does not fit one hypercall page.
    EnvelopeTooLarge,
    /// The source sequence cannot advance.
    SequenceOverflow,
}

fn valid_ref(value: &str) -> bool {
    value.len() <= MAX_REFERENCE_LENGTH
        && value.strip_prefix("blake3:").is_some_and(|hex| {
            hex.len() == 64
                && hex
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        })
}

/// Domain-separated projection reference, identical to the cohort contract's
/// `chaoscontrol_smr::observation::projection_ref`.
pub fn projection_ref(bytes: &[u8]) -> String {
    let mut hash = blake3::Hasher::new();
    hash.update(PROJECTION_DOMAIN);
    hash.update(&(bytes.len() as u64).to_be_bytes());
    hash.update(bytes);
    format!("blake3:{}", hash.finalize().to_hex())
}

/// Whether one lifecycle event with these details fits one hypercall page.
pub fn envelope_fits(event: &str, details: &serde_json::Value) -> bool {
    serde_json::to_vec(details).is_ok_and(|bytes| {
        PAYLOAD_LENGTH_FIELDS + event.len() + bytes.len() <= chaoscontrol_protocol::PAYLOAD_MAX
    })
}

impl ProtocolObservationProducer {
    /// Create a producer for one participant stream.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        profile_ref: &str,
        protocol_ref: &str,
        projection_schema_ref: &str,
        participant_ref: &str,
        producer_ref: &str,
        guest_id: u32,
        generation: u64,
    ) -> Result<Self, ProtocolObservationError> {
        for reference in [
            profile_ref,
            protocol_ref,
            projection_schema_ref,
            participant_ref,
            producer_ref,
        ] {
            if !valid_ref(reference) {
                return Err(ProtocolObservationError::InvalidReference);
            }
        }
        Ok(Self {
            profile_ref: profile_ref.to_string(),
            protocol_ref: protocol_ref.to_string(),
            projection_schema_ref: projection_schema_ref.to_string(),
            participant_ref: participant_ref.to_string(),
            producer_ref: producer_ref.to_string(),
            guest_id,
            generation,
            next_sequence: 1,
            dropped: 0,
        })
    }

    /// Next source sequence that will be assigned.
    pub fn next_sequence(&self) -> u64 {
        self.next_sequence
    }

    /// Continue the stream at `next_sequence`, never moving it backward.
    ///
    /// A producer rebuilt after a whole-VM restart passes
    /// [`vmm_resume_sequence`], so it does not repeat the sequences the VMM
    /// carried across the restart under the same generation.
    pub fn resume_at(&mut self, next_sequence: u64) {
        self.next_sequence = self.next_sequence.max(next_sequence);
    }

    /// Losses recorded since construction.
    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    /// Record observations that could not be emitted.
    pub fn record_dropped(&mut self, count: u64) {
        self.dropped = self.dropped.saturating_add(count);
    }

    /// Build one envelope without emitting it.
    ///
    /// The envelope carries the projection bytes inline when supplied and
    /// leaves `scheduler_ref` empty; the VMM binds the deterministic scheduler
    /// position at collection time.
    pub fn envelope(
        &self,
        transition_class_ref: &str,
        boundary_ref: &str,
        projection: Option<&[u8]>,
        sequence: u64,
    ) -> Result<serde_json::Value, ProtocolObservationError> {
        if !valid_ref(transition_class_ref) || !valid_ref(boundary_ref) {
            return Err(ProtocolObservationError::InvalidReference);
        }
        if projection.is_some_and(|bytes| bytes.len() > MAX_PROJECTION_BYTES) {
            return Err(ProtocolObservationError::ProjectionTooLarge);
        }
        let envelope = json!({
            "schema": PROTOCOL_OBSERVATION_EVENT,
            "profile_ref": self.profile_ref,
            "protocol_ref": self.protocol_ref,
            "projection_schema_ref": self.projection_schema_ref,
            "participant_ref": self.participant_ref,
            "producer_ref": self.producer_ref,
            "guest_id": self.guest_id,
            "generation": self.generation,
            "source_sequence": sequence,
            "transition_class_ref": transition_class_ref,
            "boundary_ref": boundary_ref,
            "projection_ref": projection_ref(projection.unwrap_or_default()),
            "projection": projection,
            "scheduler_ref": "",
            "dropped": self.dropped,
        });
        if !envelope_fits(PROTOCOL_OBSERVATION_EVENT, &envelope) {
            return Err(ProtocolObservationError::EnvelopeTooLarge);
        }
        Ok(envelope)
    }

    /// Emit one observation and return its assigned source sequence.
    ///
    /// Source sequences begin at 1 and increase by one per emitted envelope;
    /// the cohort contract reserves 0 for "no observation". A rejected
    /// envelope is counted as dropped and consumes no sequence.
    pub fn observe(
        &mut self,
        transition_class_ref: &str,
        boundary_ref: &str,
        projection: Option<&[u8]>,
    ) -> Result<u64, ProtocolObservationError> {
        let sequence = self.next_sequence;
        let envelope = match self.envelope(transition_class_ref, boundary_ref, projection, sequence)
        {
            Ok(envelope) => envelope,
            Err(error) => {
                self.record_dropped(1);
                return Err(error);
            }
        };
        let next = sequence
            .checked_add(1)
            .ok_or(ProtocolObservationError::SequenceOverflow)?;
        crate::lifecycle::send_event(PROTOCOL_OBSERVATION_EVENT, &envelope);
        self.next_sequence = next;
        Ok(sequence)
    }

    /// Build the drain record that closes this producer's stream.
    ///
    /// `final_drain` is the producer's statement that no further observation
    /// will follow. The cohort contract treats a non-final drain, a nonzero
    /// loss count, or a sequence mismatch as incomplete.
    pub fn drain_record(&self, final_drain: bool) -> serde_json::Value {
        json!({
            "participant_ref": self.participant_ref,
            "producer_ref": self.producer_ref,
            "generation": self.generation,
            "last_sequence": self.next_sequence - 1,
            "dropped": self.dropped,
            "final_drain": final_drain,
        })
    }

    /// Emit the drain record that closes this producer's stream.
    pub fn drain(&self, final_drain: bool) {
        crate::lifecycle::send_event(
            PROTOCOL_OBSERVATION_DRAIN_EVENT,
            &self.drain_record(final_drain),
        );
    }
}

/// The next source sequence after this VM's retained protocol stream, which
/// the VMM carries across a whole-VM restart: 1 on a first boot, and one after
/// the highest sequence used before the restart afterwards. `None` when the
/// SDK is disabled or the VMM did not answer; a producer then keeps its own
/// count.
pub fn vmm_resume_sequence() -> Option<u64> {
    let (next_sequence, status) =
        crate::transport::hypercall_simple(chaoscontrol_protocol::CMD_PROTOCOL_RESUME_SEQUENCE, 0);
    (status == chaoscontrol_protocol::STATUS_OK && next_sequence > 0).then_some(next_sequence)
}

#[cfg(test)]
mod tests {
    use super::*;

    const REF: &str = "blake3:0000000000000000000000000000000000000000000000000000000000000001";

    fn producer() -> ProtocolObservationProducer {
        ProtocolObservationProducer::new(REF, REF, REF, REF, REF, 0, 1).unwrap()
    }

    #[test]
    fn envelopes_assign_sequences_and_account_losses() {
        let mut producer = producer();
        let first = producer.observe(REF, REF, Some(b"projection")).unwrap();
        let second = producer.observe(REF, REF, None).unwrap();
        assert_eq!((first, second), (1, 2));
        assert_eq!(producer.next_sequence(), 3);
        let envelope = producer.envelope(REF, REF, Some(b"x"), 3).unwrap();
        assert_eq!(envelope["source_sequence"], 3);
        assert_eq!(envelope["dropped"], 0);
        assert_eq!(envelope["projection_ref"], projection_ref(b"x").as_str());
        assert!(producer
            .observe(REF, REF, Some(&[0u8; MAX_PROJECTION_BYTES + 1]))
            .is_err());
        assert_eq!(producer.dropped(), 1);
        producer.record_dropped(2);
        assert_eq!(producer.dropped(), 3);
    }

    #[test]
    fn resume_continues_the_stream_and_never_rewinds() {
        let mut producer = producer();
        producer.resume_at(5);
        assert_eq!(producer.observe(REF, REF, None).unwrap(), 5);
        producer.resume_at(2);
        assert_eq!(
            producer.next_sequence(),
            6,
            "a lower resume point never rewinds"
        );
        if !crate::is_in_vm() {
            assert_eq!(
                vmm_resume_sequence(),
                None,
                "a disabled SDK invents no sequence"
            );
        }
    }

    #[test]
    fn inline_projection_bytes_travel_with_a_domain_separated_ref() {
        let producer = producer();
        let envelope = producer.envelope(REF, REF, Some(&[1, 2, 255]), 1).unwrap();
        assert_eq!(envelope["projection"], json!([1, 2, 255]));
        assert_ne!(
            envelope["projection_ref"],
            format!("blake3:{}", blake3::hash(&[1, 2, 255]).to_hex()).as_str()
        );
        let absent = producer.envelope(REF, REF, None, 1).unwrap();
        assert!(absent["projection"].is_null());
        assert_eq!(absent["projection_ref"], projection_ref(&[]).as_str());
    }

    #[test]
    fn envelopes_beyond_one_hypercall_page_are_dropped_not_truncated() {
        let mut producer = producer();
        // Within the inline bound but far beyond one page once JSON-encoded.
        let large = [255u8; MAX_PROJECTION_BYTES];
        assert_eq!(
            producer.envelope(REF, REF, Some(&large), 1),
            Err(ProtocolObservationError::EnvelopeTooLarge)
        );
        assert_eq!(
            producer.observe(REF, REF, Some(&large)),
            Err(ProtocolObservationError::EnvelopeTooLarge)
        );
        assert_eq!((producer.dropped(), producer.next_sequence()), (1, 1));
        let small = [7u8; 256];
        let envelope = producer.envelope(REF, REF, Some(&small), 1).unwrap();
        assert!(envelope_fits(PROTOCOL_OBSERVATION_EVENT, &envelope));
    }

    #[test]
    fn drain_closes_the_stream_with_loss_accounting() {
        let mut producer = producer();
        assert_eq!(producer.drain_record(true)["last_sequence"], 0);
        producer.observe(REF, REF, Some(b"a")).unwrap();
        producer.record_dropped(1);
        let record = producer.drain_record(false);
        assert_eq!(record["last_sequence"], 1);
        assert_eq!(record["dropped"], 1);
        assert_eq!(record["final_drain"], false);
        assert_eq!(record["generation"], 1);
        assert_eq!(record.as_object().unwrap().len(), 6);
    }

    #[test]
    fn malformed_references_are_rejected() {
        assert!(matches!(
            ProtocolObservationProducer::new("not-a-ref", REF, REF, REF, REF, 0, 0),
            Err(ProtocolObservationError::InvalidReference)
        ));
        assert_eq!(
            producer().envelope("short", REF, None, 0),
            Err(ProtocolObservationError::InvalidReference)
        );
    }
}
