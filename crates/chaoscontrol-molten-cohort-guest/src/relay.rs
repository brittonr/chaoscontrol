//! Node record stream: line framing, classification and drain decisions.
// r[impl chaoscontrol.molten_cohort.wrapper]

use serde_json::Value;

/// Prefix of a node record line on stdout.
pub const RECORD_PREFIX: &[u8] = b"molten-guest-v1 ";
/// Longest accepted stdout line, including the prefix.
pub const MAX_LINE_BYTES: usize = 8192;

/// One complete stdout line, classified.
#[derive(Debug, Clone, PartialEq)]
pub enum Line {
    /// Not a record: forward to the console.
    Console(Vec<u8>),
    /// A parsed node record.
    Record(Record),
    /// A record line that cannot be admitted.
    Malformed(&'static str),
}

/// Node records the wrapper acts on.
#[derive(Debug, Clone, PartialEq)]
pub enum Record {
    Ready {
        profile: Value,
    },
    Observation {
        envelope: Value,
    },
    /// The drain counts plus the whole record, which the wrapper retains on
    /// the console with the other non-observation records.
    Terminal {
        exported: u64,
        dropped: u64,
        value: Value,
    },
    Other {
        kind: String,
        value: Value,
    },
}

/// Pieces of a node envelope the SDK producer needs to rebuild it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnvelopeParts {
    pub transition_class_ref: String,
    pub boundary_ref: String,
    pub projection: Vec<u8>,
}

/// Classify one complete line without its trailing newline.
pub fn classify(line: &[u8]) -> Line {
    let Some(body) = line.strip_prefix(RECORD_PREFIX) else {
        return Line::Console(line.to_vec());
    };
    let Ok(value) = serde_json::from_slice::<Value>(body) else {
        return Line::Malformed("record is not JSON");
    };
    let Some(kind) = value.get("record").and_then(Value::as_str) else {
        return Line::Malformed("record kind missing");
    };
    let record = match kind {
        "ready" => match value.get("profile") {
            Some(profile) if profile.is_object() => Record::Ready {
                profile: profile.clone(),
            },
            _ => return Line::Malformed("ready record without a profile"),
        },
        "observation" => match value.get("envelope") {
            Some(envelope) if envelope.is_object() => Record::Observation {
                envelope: envelope.clone(),
            },
            _ => return Line::Malformed("observation record without an envelope"),
        },
        "terminal" => match (
            value.get("exported").and_then(Value::as_u64),
            value.get("dropped").and_then(Value::as_u64),
        ) {
            (Some(exported), Some(dropped)) => Record::Terminal {
                exported,
                dropped,
                value,
            },
            _ => return Line::Malformed("terminal record without counts"),
        },
        other => Record::Other {
            kind: other.to_string(),
            value,
        },
    };
    Line::Record(record)
}

/// Extract the fields the SDK producer rebuilds an envelope from.
///
/// The caller compares the rebuilt envelope with the node's envelope for
/// exact equality; this function only refuses envelopes that cannot carry an
/// inline projection.
pub fn envelope_parts(envelope: &Value) -> Result<EnvelopeParts, &'static str> {
    let text = |key: &str| {
        envelope
            .get(key)
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or("envelope reference missing")
    };
    let projection = envelope
        .get("projection")
        .and_then(Value::as_array)
        .ok_or("envelope has no inline projection")?
        .iter()
        .map(|byte| {
            byte.as_u64()
                .and_then(|value| u8::try_from(value).ok())
                .ok_or("projection is not a byte array")
        })
        .collect::<Result<Vec<u8>, _>>()?;
    Ok(EnvelopeParts {
        transition_class_ref: text("transition_class_ref")?,
        boundary_ref: text("boundary_ref")?,
        projection,
    })
}

/// Line framing over a non-blocking pipe.
#[derive(Debug, Default)]
pub struct LineBuffer {
    pending: Vec<u8>,
    overflowing: bool,
}

impl LineBuffer {
    /// Append bytes and return complete lines. A line longer than
    /// [`MAX_LINE_BYTES`] is returned as malformed, never truncated.
    pub fn push(&mut self, bytes: &[u8]) -> Vec<Line> {
        let mut lines = Vec::new();
        for &byte in bytes {
            if byte == b'\n' {
                if std::mem::take(&mut self.overflowing) {
                    lines.push(Line::Malformed("line exceeds its bound"));
                } else {
                    lines.push(classify(&self.pending));
                }
                self.pending.clear();
            } else if !self.overflowing {
                if self.pending.len() == MAX_LINE_BYTES {
                    self.overflowing = true;
                    self.pending.clear();
                } else {
                    self.pending.push(byte);
                }
            }
        }
        lines
    }

    /// Discard an unterminated line, as left by a killed node. Returns
    /// whether anything was discarded.
    pub fn discard_partial(&mut self) -> bool {
        let discarded = !self.pending.is_empty() || self.overflowing;
        self.pending.clear();
        self.overflowing = false;
        discarded
    }
}

/// Facts the wrapper holds when its node stops for good.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamEnd {
    /// Node exit code; `None` when killed by a signal.
    pub exit_code: Option<i32>,
    /// The last terminal record since the latest node start.
    pub terminal: Option<(u64, u64)>,
    /// Observations relayed since the latest node start.
    pub relayed_since_start: u64,
    /// Observations the wrapper's producer counted as dropped.
    pub producer_dropped: u64,
    /// Whether the node's ready profile matched the launch profile.
    pub profile_matched: bool,
    /// Whether an unsupported fault or wrapper error affected the stream.
    pub disturbed: bool,
}

/// A drain may be final only for a complete, lossless, undisturbed stream.
// r[impl chaoscontrol.molten_cohort.wrapper]
pub fn final_drain(end: StreamEnd) -> bool {
    end.exit_code == Some(0)
        && end.terminal == Some((end.relayed_since_start, 0))
        && end.producer_dropped == 0
        && end.profile_matched
        && !end.disturbed
}

#[cfg(test)]
// r[verify chaoscontrol.molten_cohort.wrapper]
mod tests {
    use super::*;
    use serde_json::json;

    fn record_line(value: Value) -> Vec<u8> {
        let mut line = RECORD_PREFIX.to_vec();
        line.extend(serde_json::to_vec(&value).unwrap());
        line
    }

    #[test]
    fn records_are_classified_and_other_output_is_console() {
        assert_eq!(
            classify(b"leader elected"),
            Line::Console(b"leader elected".to_vec())
        );
        let terminal = json!({"record": "terminal", "exported": 3, "dropped": 0});
        assert_eq!(
            classify(&record_line(terminal.clone())),
            Line::Record(Record::Terminal {
                exported: 3,
                dropped: 0,
                value: terminal
            })
        );
        // Aspen `f1d091968` adds `abandoned_sessions` next to
        // `listener_cleanup`; the drain decision reads neither, and the whole
        // record is kept for the console.
        let terminal = json!({
            "record": "terminal", "status": "complete", "exported": 2, "dropped": 0,
            "listener_cleanup": "clean", "abandoned_sessions": 0
        });
        assert_eq!(
            classify(&record_line(terminal.clone())),
            Line::Record(Record::Terminal {
                exported: 2,
                dropped: 0,
                value: terminal
            })
        );
        assert!(matches!(
            classify(&record_line(
                json!({"record": "ready", "profile": {"schema": "p"}})
            )),
            Line::Record(Record::Ready { .. })
        ));
        assert!(matches!(
            classify(&record_line(json!({"record": "leader", "term": 2}))),
            Line::Record(Record::Other { .. })
        ));
    }

    #[test]
    fn malformed_records_are_never_admitted() {
        for value in [
            json!({"record": "ready"}),
            json!({"record": "observation", "envelope": 7}),
            json!({"record": "terminal", "exported": 1}),
            json!({"kind": "observation"}),
        ] {
            assert!(matches!(classify(&record_line(value)), Line::Malformed(_)));
        }
        assert!(matches!(
            classify(b"molten-guest-v1 {not json"),
            Line::Malformed(_)
        ));
    }

    #[test]
    fn envelope_parts_require_an_inline_byte_projection() {
        let envelope = json!({
            "transition_class_ref": "blake3:aa",
            "boundary_ref": "blake3:bb",
            "projection": [1, 2, 255],
        });
        assert_eq!(
            envelope_parts(&envelope).unwrap(),
            EnvelopeParts {
                transition_class_ref: "blake3:aa".into(),
                boundary_ref: "blake3:bb".into(),
                projection: vec![1, 2, 255],
            }
        );
        let mut absent = envelope.clone();
        absent["projection"] = Value::Null;
        assert!(envelope_parts(&absent).is_err());
        let mut wide = envelope.clone();
        wide["projection"] = json!([256]);
        assert!(envelope_parts(&wide).is_err());
        let mut no_boundary = envelope;
        no_boundary.as_object_mut().unwrap().remove("boundary_ref");
        assert!(envelope_parts(&no_boundary).is_err());
    }

    #[test]
    fn line_buffer_frames_bounds_and_discards_partial_lines() {
        let mut buffer = LineBuffer::default();
        assert!(buffer.push(b"first par").is_empty());
        assert_eq!(
            buffer.push(b"t\nsecond\nthi"),
            vec![
                Line::Console(b"first part".to_vec()),
                Line::Console(b"second".to_vec())
            ]
        );
        assert!(buffer.discard_partial());
        assert!(!buffer.discard_partial());
        assert_eq!(buffer.push(b"x\n"), vec![Line::Console(b"x".to_vec())]);

        let long = vec![b'a'; MAX_LINE_BYTES + 10];
        assert!(buffer.push(&long).is_empty());
        assert_eq!(
            buffer.push(b"tail\nok\n"),
            vec![
                Line::Malformed("line exceeds its bound"),
                Line::Console(b"ok".to_vec())
            ]
        );
    }

    #[test]
    fn only_complete_lossless_streams_drain_final() {
        let complete = StreamEnd {
            exit_code: Some(0),
            terminal: Some((4, 0)),
            relayed_since_start: 4,
            producer_dropped: 0,
            profile_matched: true,
            disturbed: false,
        };
        assert!(final_drain(complete));
        for end in [
            StreamEnd {
                exit_code: Some(3),
                ..complete
            },
            StreamEnd {
                exit_code: None,
                ..complete
            },
            StreamEnd {
                terminal: None,
                ..complete
            },
            StreamEnd {
                terminal: Some((4, 1)),
                ..complete
            },
            StreamEnd {
                relayed_since_start: 3,
                ..complete
            },
            StreamEnd {
                producer_dropped: 1,
                ..complete
            },
            StreamEnd {
                profile_matched: false,
                ..complete
            },
            StreamEnd {
                disturbed: true,
                ..complete
            },
        ] {
            assert!(!final_drain(end), "{end:?}");
        }
    }
}
