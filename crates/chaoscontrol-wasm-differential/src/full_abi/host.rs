//! Deterministic hostcalls for an exact differential scenario. Declared
//! scenarios compare guest bytes with the canonical encoding of the declared
//! request; the fixed reply model admits any canonical request and answers it
//! with one reply. Neither decodes guest bytes into effects.

use super::{
    validate_full_abi_profile, FullAbiProfile, ABI_REPLY_OFFSET, HOSTCALL_NAMES, WASM_PAGE_BYTES,
};
use std::sync::Arc;

/// Already typed scenario values; no guest memory or effect ports enter admission.
pub struct DeclaredCall<'a> {
    pub name: &'a str,
    pub request: &'a preserves::IOValue,
    pub reply: &'a preserves::IOValue,
    pub is_pause_requested: bool,
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum ScriptIssue {
    #[error("invalid full-ABI profile: {0}")]
    Profile(String),
    #[error("scenario exceeds configured call or byte bounds")]
    Bounds,
    #[error("scenario names an undeclared hostcall")]
    Name,
    #[error("cannot encode a bounded canonical scenario value")]
    Encoding,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum RequestTrap {
    #[error("unexpected hostcall")]
    UnexpectedCall,
    #[error("hostcall exceeds the fixed reply model's call bound")]
    CallBound,
    #[error("guest memory is outside the admitted bound")]
    Memory,
    #[error("hostcall request pointer or length is outside its bound")]
    RequestRange,
    #[error("hostcall request is not the declared canonical packet")]
    RequestBytes,
    #[error("hostcall request is not canonical Preserves")]
    NonCanonicalRequest,
    #[error("hostcall reply does not fit guest memory")]
    ReplyRange,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Exchange {
    pub name: &'static str,
    pub request_blake3: blake3::Hash,
    pub reply_blake3: blake3::Hash,
    pub is_pause_requested: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reply {
    /// ABI `i64`: offset in the high 32 bits, length in the low 32 bits.
    pub descriptor: i64,
    pub is_pause_requested: bool,
}

struct Call {
    request: Vec<u8>,
    reply: Vec<u8>,
    exchange: Exchange,
}

pub struct Script {
    data: Arc<ScriptData>,
}

struct ScriptData {
    replies: Replies,
    maximum_call_bytes: usize,
    maximum_memory_bytes: usize,
}

enum Replies {
    /// Exact declared request and reply packets, in call order.
    Declared(Vec<Call>),
    /// One reply for every canonical request, up to a call bound.
    Fixed {
        reply: Vec<u8>,
        reply_blake3: blake3::Hash,
        maximum_calls: usize,
    },
}

/// Bounds of a fixed reply model; the reply always lands at the ABI offset.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FixedBounds {
    pub maximum_calls: usize,
    pub maximum_request_bytes: usize,
    pub maximum_memory_bytes: usize,
}

impl Script {
    // r[impl chaoscontrol.spacewasm_full_abi.functional_core]
    pub fn admit(
        profile: &FullAbiProfile,
        calls: &[DeclaredCall<'_>],
    ) -> Result<Self, ScriptIssue> {
        validate_full_abi_profile(profile).map_err(ScriptIssue::Profile)?;
        let mut remaining =
            usize::try_from(profile.bounds.maximum_input_bytes).map_err(|_| ScriptIssue::Bounds)?;
        Self::for_checked_profile(profile, calls, &mut remaining)
    }

    pub(super) fn for_checked_profile(
        profile: &FullAbiProfile,
        calls: &[DeclaredCall<'_>],
        remaining: &mut usize,
    ) -> Result<Self, ScriptIssue> {
        if calls.len() > profile.bounds.maximum_hostcalls_per_run {
            return Err(ScriptIssue::Bounds);
        }
        let maximum_call_bytes = usize::try_from(profile.bounds.maximum_hostcall_bytes)
            .map_err(|_| ScriptIssue::Bounds)?;
        let maximum_memory_bytes =
            usize::try_from(profile.abi.maximum_memory_pages * WASM_PAGE_BYTES)
                .map_err(|_| ScriptIssue::Bounds)?;
        let calls = calls
            .iter()
            .map(|call| compile(call, maximum_call_bytes, remaining))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self {
            data: Arc::new(ScriptData {
                replies: Replies::Declared(calls),
                maximum_call_bytes,
                maximum_memory_bytes,
            }),
        })
    }

    /// Answer every canonical request to a declared hostcall with `reply`,
    /// for consumers that supply no scenario. The reply must fit after the
    /// ABI offset in the admitted memory.
    // r[impl chaoscontrol.spacewasm_full_abi.functional_core]
    pub fn fixed(reply: &preserves::IOValue, bounds: FixedBounds) -> Result<Self, ScriptIssue> {
        let FixedBounds {
            maximum_calls,
            maximum_request_bytes,
            maximum_memory_bytes,
        } = bounds;
        let reply_room = maximum_memory_bytes
            .checked_sub(ABI_REPLY_OFFSET as usize)
            .ok_or(ScriptIssue::Bounds)?;
        if maximum_calls == 0 || maximum_request_bytes == 0 {
            return Err(ScriptIssue::Bounds);
        }
        let mut remaining = reply_room;
        let reply = packet(reply, reply_room, &mut remaining)?;
        Ok(Self {
            data: Arc::new(ScriptData {
                replies: Replies::Fixed {
                    reply_blake3: blake3::hash(&reply),
                    reply,
                    maximum_calls,
                },
                maximum_call_bytes: maximum_request_bytes,
                maximum_memory_bytes,
            }),
        })
    }

    /// The fixed reply packet, if this is a fixed reply model.
    pub fn fixed_reply(&self) -> Option<&[u8]> {
        match &self.data.replies {
            Replies::Fixed { reply, .. } => Some(reply),
            Replies::Declared(_) => None,
        }
    }

    /// Each engine gets independent progress over the same admitted packets.
    pub fn start(&self) -> Run {
        Run {
            script: Arc::clone(&self.data),
            transcript: Vec::new(),
            trap: None,
        }
    }
}

fn compile(
    declared: &DeclaredCall<'_>,
    per_value: usize,
    remaining: &mut usize,
) -> Result<Call, ScriptIssue> {
    let name = HOSTCALL_NAMES
        .into_iter()
        .find(|name| *name == declared.name)
        .ok_or(ScriptIssue::Name)?;
    let request = packet(declared.request, per_value, remaining)?;
    let reply = packet(declared.reply, per_value, remaining)?;
    let exchange = Exchange {
        name,
        request_blake3: blake3::hash(&request),
        reply_blake3: blake3::hash(&reply),
        is_pause_requested: declared.is_pause_requested,
    };
    Ok(Call {
        request,
        reply,
        exchange,
    })
}

/// Canonical bytes decode to one value whose packed re-encoding is identical.
pub fn is_canonical(bytes: &[u8]) -> bool {
    preserves::read_iovalue_packed(bytes, false)
        .ok()
        .and_then(|value| preserves::write_iovalue_packed(&value, false).ok())
        .is_some_and(|encoded| encoded == bytes)
}

pub(super) fn packet(
    value: &preserves::IOValue,
    per_value: usize,
    remaining: &mut usize,
) -> Result<Vec<u8>, ScriptIssue> {
    let mut sink = PacketSink {
        capacity: per_value.min(*remaining),
        bytes: Vec::new(),
    };
    let mut writer = preserves::PackedWriter::new(&mut sink).set_write_annotations(false);
    value
        .write(&mut writer, &mut preserves::IOValueDomainEncode)
        .map_err(|_| ScriptIssue::Encoding)?;
    *remaining -= sink.bytes.len();
    Ok(sink.bytes)
}

struct PacketSink {
    capacity: usize,
    bytes: Vec<u8>,
}

impl std::io::Write for PacketSink {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if bytes.len() > self.capacity - self.bytes.len() {
            return Err(std::io::ErrorKind::FileTooLarge.into());
        }
        self.bytes
            .try_reserve(bytes.len())
            .map_err(std::io::Error::other)?;
        self.bytes.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

pub struct Run {
    script: Arc<ScriptData>,
    transcript: Vec<Exchange>,
    trap: Option<RequestTrap>,
}

impl Run {
    // r[impl chaoscontrol.spacewasm_full_abi.host]
    pub fn invoke(
        &mut self,
        name: &str,
        pointer: i32,
        length: i32,
        memory: &mut [u8],
    ) -> Result<Reply, RequestTrap> {
        if let Some(trap) = self.trap {
            return Err(trap);
        }
        let placed = self.place_reply(name, pointer, length, memory);
        self.record(placed)
    }

    /// Apply the model to request bytes another engine already read from its
    /// own memory, and return the reply that engine had to place.
    // r[impl chaoscontrol.spacewasm_full_abi.host]
    pub fn answer(&mut self, name: &str, request: &[u8]) -> Result<&[u8], RequestTrap> {
        if let Some(trap) = self.trap {
            return Err(trap);
        }
        let answered = self
            .admit_call(name)
            .and_then(|()| self.exchange(name, request))
            .map(|(exchange, reply)| (exchange, reply.len()));
        let length = match answered {
            Ok((exchange, length)) => {
                self.transcript.push(exchange);
                length
            }
            Err(trap) => {
                self.trap = Some(trap);
                return Err(trap);
            }
        };
        Ok(&self.reply_packet()[..length])
    }

    pub fn transcript(&self) -> impl ExactSizeIterator<Item = &Exchange> {
        self.transcript.iter()
    }

    pub const fn trap(&self) -> Option<RequestTrap> {
        self.trap
    }

    pub fn is_complete(&self) -> bool {
        self.trap.is_none()
            && match &self.script.replies {
                Replies::Declared(calls) => self.transcript.len() == calls.len(),
                Replies::Fixed { .. } => true,
            }
    }

    fn record(
        &mut self,
        placed: Result<(Exchange, Reply), RequestTrap>,
    ) -> Result<Reply, RequestTrap> {
        match placed {
            Ok((exchange, reply)) => {
                self.transcript.push(exchange);
                Ok(reply)
            }
            Err(trap) => {
                self.trap = Some(trap);
                Err(trap)
            }
        }
    }

    /// The reply of the most recently recorded exchange.
    fn reply_packet(&self) -> &[u8] {
        match &self.script.replies {
            Replies::Declared(calls) => &calls[self.transcript.len() - 1].reply,
            Replies::Fixed { reply, .. } => reply,
        }
    }

    /// Reject an out-of-order or excess call before reading guest memory.
    fn admit_call(&self, name: &str) -> Result<(), RequestTrap> {
        match &self.script.replies {
            Replies::Declared(calls) => calls
                .get(self.transcript.len())
                .filter(|call| call.exchange.name == name)
                .map(|_| ())
                .ok_or(RequestTrap::UnexpectedCall),
            Replies::Fixed { maximum_calls, .. } => {
                if self.transcript.len() >= *maximum_calls {
                    return Err(RequestTrap::CallBound);
                }
                fixed_name(name).map(|_| ())
            }
        }
    }

    /// Request bytes of an admitted call; no memory is touched.
    fn exchange(&self, name: &str, request: &[u8]) -> Result<(Exchange, &[u8]), RequestTrap> {
        if request.len() > self.script.maximum_call_bytes {
            return Err(RequestTrap::RequestRange);
        }
        match &self.script.replies {
            Replies::Declared(calls) => {
                let call = &calls[self.transcript.len()];
                if request != call.request {
                    return Err(RequestTrap::RequestBytes);
                }
                Ok((call.exchange, &call.reply))
            }
            Replies::Fixed {
                reply,
                reply_blake3,
                ..
            } => {
                if !is_canonical(request) {
                    return Err(RequestTrap::NonCanonicalRequest);
                }
                let exchange = Exchange {
                    name: fixed_name(name)?,
                    request_blake3: blake3::hash(request),
                    reply_blake3: *reply_blake3,
                    is_pause_requested: false,
                };
                Ok((exchange, reply))
            }
        }
    }

    fn place_reply(
        &self,
        name: &str,
        pointer: i32,
        length: i32,
        memory: &mut [u8],
    ) -> Result<(Exchange, Reply), RequestTrap> {
        self.admit_call(name)?;
        if memory.len() > self.script.maximum_memory_bytes {
            return Err(RequestTrap::Memory);
        }
        let length = usize::try_from(length).map_err(|_| RequestTrap::RequestRange)?;
        if length > self.script.maximum_call_bytes {
            return Err(RequestTrap::RequestRange);
        }
        let request = view(
            memory,
            usize::try_from(pointer).map_err(|_| RequestTrap::RequestRange)?,
            length,
        )
        .ok_or(RequestTrap::RequestRange)?;
        let (exchange, packet) = self.exchange(name, request)?;
        let reply_offset = ABI_REPLY_OFFSET as usize;
        let reply_end = reply_offset
            .checked_add(packet.len())
            .ok_or(RequestTrap::ReplyRange)?;
        let reply = memory
            .get_mut(reply_offset..reply_end)
            .ok_or(RequestTrap::ReplyRange)?;
        reply.copy_from_slice(packet);
        // Both fields fit in u32 by profile admission; offset 4096 keeps the signed result positive.
        let descriptor = ((ABI_REPLY_OFFSET as i64) << 32) | packet.len() as i64;
        Ok((
            exchange,
            Reply {
                descriptor,
                is_pause_requested: exchange.is_pause_requested,
            },
        ))
    }
}

fn fixed_name(name: &str) -> Result<&'static str, RequestTrap> {
    HOSTCALL_NAMES
        .into_iter()
        .find(|declared| *declared == name)
        .ok_or(RequestTrap::UnexpectedCall)
}

fn view(memory: &[u8], offset: usize, length: usize) -> Option<&[u8]> {
    memory.get(offset..offset.checked_add(length)?)
}

#[cfg(test)]
mod tests;
