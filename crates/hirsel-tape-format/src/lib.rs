#[cfg(test)]
hirsel_guard::install!();

mod arguments;
mod blobs;
mod blocks;
mod exec;
mod observations;
pub use observations::{Deadline, Observation, Phase, WakeReason};
mod frames;
mod grant;
pub use grant::{BareGrant, GrantBody, SlotGrant, StreamGrant};
pub use hirsel_core_ids::launch::GrantKind;
#[cfg(test)]
mod generator_tests;
mod index;
pub mod launch;
pub mod media;
mod payload;
mod port;
mod served_call;
mod served_dir;
pub use blobs::{
    BLOB_CHUNK, BLOB_START, BlobEntry, BlobIndex, BlobKind, BlobSlice, SharedPayload, blob_digest,
    encode_blob_payloads, encode_shared_payload,
};
pub use port::PortCall;
pub use served_call::{CallAction, CallObservation, CallResult};
pub use served_dir::{DirMount, DirName, SERVED_DIR_CAPABILITY, ServedDir, ServedDirGrant};
#[cfg(test)]
mod port_tests;
pub mod prune;
#[cfg(test)]
mod slot_tests;
mod units;
pub mod verify;
pub use arguments::Args;
pub use blocks::{
    Blocks, Chooser, Grants, Header, HeaderTooLarge, ReadError, Stop, TAPE_ID_AT, TapeKind, block,
    cred_snapshot, env_snapshot, net_snapshot, read_net_snapshot, run_route, seal, stream_block,
};
pub use exec::exec_snapshot_rules;
pub use frames::{Decoder, Encoder};
pub use index::{Index, StreamBlocks, StreamState};
pub use payload::{carries_payload, tls_accept_payload, tls_connect_payload, tls_hello_payload};
pub use units::{
    Arrival, CanonicalValue, Cause, CauseDetail, ClockHome, Credit, Entry, EntryBody,
    HOMED_CAPABILITY, HelperEnding, HelperOutcome, MARKER_CAPABILITY, POSTED_PUBLISHER,
    POSTED_READER, PostedRead, PostedReadKind, Sent, Settlement, Survivor, SurvivorKind,
    SurvivorName, TakeBody, TakePoint, Taken, Value,
};

use std::hash::Hasher;
use twox_hash::XxHash3_64;

pub const FORMAT: u16 = 36;
pub const MAGIC: [u8; 3] = *b"HTB";
pub const BLOB_STREAM: u32 = u32::MAX;
pub const END: u8 = 2;
pub const TRUNCATED: u8 = 4;
pub const OPAQUE: u8 = 8;
pub const PRUNED: u8 = 16;
pub const MAX_LEN: usize = 1 << 20;
pub const CLOSE_AT: usize = 64 * 1024;
/// A REPEAT cannot make a writer keep more frames than 64 KiB of CHOOSE.
pub const CLOSE_FRAMES: usize = CLOSE_AT / 3;
pub const MAX_FRAMES: usize = MAX_LEN;
pub const BLOCK_HEAD: usize = 1 + 3 + 4 + 8 + 4;
pub const BLOCK_CHECK: usize = 8;
pub const PAYLOAD_CHUNK: usize = 64 * 1024;
pub const ARGS_LITERAL: usize = 16;

pub const F_ISSUE: u8 = 1;
pub const F_DONE: u8 = 2;
pub const F_OP: u8 = 3;
pub const F_WAKE: u8 = 4;
pub const F_CANCEL: u8 = 5;
pub const F_CHOOSE: u8 = 6;
pub const F_GRANT: u8 = 7;
pub const F_OBSERVE: u8 = 8;
pub const F_DATA: u8 = 9;
pub const F_END: u8 = 10;
pub const F_WAIT: u8 = 11;
pub const F_REPEAT: u8 = 12;
pub const F_RETIRED: u8 = 13;
pub const F_TAKE: u8 = 14;
pub const F_TURN: u8 = 15;
pub const T: u8 = 0x10;
pub const SLICE: u8 = 0x20;
const PUMP: u8 = 0x40;

pub const END_COMPLETE: u8 = 0;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EndKind {
    Returned,
    Failed,
    Cancelled,
    Deadlock,
}
impl EndKind {
    pub const fn tag(self) -> u8 {
        match self {
            Self::Returned => 0,
            Self::Failed => 1,
            Self::Cancelled => 2,
            Self::Deadlock => 3,
        }
    }
    pub(crate) fn read(tag: u8) -> Result<Self, Corrupt> {
        Ok(match tag {
            0 => Self::Returned,
            1 => Self::Failed,
            2 => Self::Cancelled,
            3 => Self::Deadlock,
            _ => return Err(Corrupt),
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Finish {
    Returned,
    Failed,
    Cancelled,
}
impl From<Finish> for EndKind {
    fn from(how: Finish) -> Self {
        match how {
            Finish::Returned => Self::Returned,
            Finish::Failed => Self::Failed,
            Finish::Cancelled => Self::Cancelled,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Ending {
    Finished {
        how: Finish,
        outcome: Args,
        charge: u64,
    },
    Deadlock {
        events: u64,
    },
}
impl Ending {
    pub fn returned(bytes: &[u8]) -> Self {
        Self::Finished {
            how: Finish::Returned,
            outcome: Args::of(bytes),
            charge: 0,
        }
    }
    pub fn deadlock(events: u64) -> Self {
        Self::Deadlock { events }
    }
    pub fn failed<'a>(causes: impl IntoIterator<Item = (u8, Option<&'a [u8]>)>) -> Self {
        Self::Finished {
            how: Finish::Failed,
            outcome: Self::causes(causes),
            charge: 0,
        }
    }
    pub fn cancelled<'a>(causes: impl IntoIterator<Item = (u8, Option<&'a [u8]>)>) -> Self {
        Self::Finished {
            how: Finish::Cancelled,
            outcome: Self::causes(causes),
            charge: 0,
        }
    }

    pub fn causes<'a>(causes: impl IntoIterator<Item = (u8, Option<&'a [u8]>)>) -> Args {
        let causes: Vec<_> = causes.into_iter().collect();
        let mut out = Vec::new();
        put_varint(&mut out, causes.len() as u64);
        for (k, text) in causes {
            out.push(k);
            if let Some(t) = text {
                put_bytes(&mut out, t);
            }
        }
        Args::of(&out)
    }

    pub fn kind(&self) -> EndKind {
        match self {
            Self::Finished { how, .. } => (*how).into(),
            Self::Deadlock { .. } => EndKind::Deadlock,
        }
    }

    pub fn charge(&self) -> u64 {
        match self {
            Self::Finished { charge, .. } => *charge,
            Self::Deadlock { .. } => 0,
        }
    }

    pub fn outcome(&self) -> Args {
        match self {
            Self::Finished { outcome, .. } => outcome.clone(),
            Self::Deadlock { events } => {
                let mut count = Vec::new();
                put_varint(&mut count, *events);
                Args::Literal(count)
            }
        }
    }

    pub(crate) fn put(&self, out: &mut Vec<u8>) {
        out.push(self.kind().tag());
        self.outcome().encode(out);
        put_varint(out, self.charge());
    }

    pub(crate) fn read(kind: EndKind, c: &mut Cursor<'_>) -> Result<Self, Corrupt> {
        let outcome = Args::decode(c)?;
        let charge = c.varint()?;
        let how = match kind {
            EndKind::Returned => Finish::Returned,
            EndKind::Failed => Finish::Failed,
            EndKind::Cancelled => Finish::Cancelled,
            EndKind::Deadlock => {
                let Args::Literal(bytes) = outcome else {
                    return Err(Corrupt);
                };
                let mut count = Cursor::new(&bytes);
                let events = count.varint()?;
                if !count.done() || charge != 0 {
                    return Err(Corrupt);
                }
                return Ok(Self::Deadlock { events });
            }
        };
        Ok(Self::Finished {
            how,
            outcome,
            charge,
        })
    }
}

pub fn xxh3(parts: &[&[u8]]) -> u64 {
    let mut h = XxHash3_64::with_seed(0);
    for p in parts {
        h.write(p);
    }
    h.finish()
}

pub fn put_choose(out: &mut Vec<u8>, gap: u64, index: u64) {
    out.push(F_CHOOSE);
    put_varint(out, gap);
    put_varint(out, index);
}

pub fn put_repeat(out: &mut Vec<u8>, count: u64) {
    out.push(F_REPEAT);
    put_varint(out, count);
}

pub fn put_varint(out: &mut Vec<u8>, mut v: u64) {
    loop {
        let byte = (v & 0x7f) as u8;
        v >>= 7;
        if v == 0 {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}
pub fn zz(d: i64) -> u64 {
    ((d << 1) ^ (d >> 63)) as u64
}
pub fn unzz(v: u64) -> i64 {
    ((v >> 1) as i64) ^ -((v & 1) as i64)
}
fn put_bytes(out: &mut Vec<u8>, b: &[u8]) {
    put_varint(out, b.len() as u64);
    out.extend_from_slice(b);
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Corrupt;

pub struct Cursor<'a> {
    pub bytes: &'a [u8],
    pub at: usize,
}
impl<'a> Cursor<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, at: 0 }
    }
    pub fn done(&self) -> bool {
        self.at == self.bytes.len()
    }
    pub fn u8(&mut self) -> Result<u8, Corrupt> {
        let b = *self.bytes.get(self.at).ok_or(Corrupt)?;
        self.at += 1;
        Ok(b)
    }
    pub fn take(&mut self, n: usize) -> Result<&'a [u8], Corrupt> {
        let end = self.at.checked_add(n).ok_or(Corrupt)?;
        let b = self.bytes.get(self.at..end).ok_or(Corrupt)?;
        self.at = end;
        Ok(b)
    }
    pub fn fixed<const N: usize>(&mut self) -> Result<[u8; N], Corrupt> {
        Ok(self.take(N)?.try_into().unwrap())
    }
    pub fn u32(&mut self) -> Result<u32, Corrupt> {
        Ok(u32::from_le_bytes(self.fixed()?))
    }
    pub fn u64(&mut self) -> Result<u64, Corrupt> {
        Ok(u64::from_le_bytes(self.fixed()?))
    }
    pub fn varint(&mut self) -> Result<u64, Corrupt> {
        let mut v = 0u64;
        for i in 0..10 {
            let b = self.u8()?;
            if i == 9 && b > 1 {
                return Err(Corrupt);
            }
            v |= u64::from(b & 0x7f) << (7 * i);
            if b & 0x80 == 0 {
                if i > 0 && b == 0 {
                    return Err(Corrupt);
                }
                return Ok(v);
            }
        }
        Err(Corrupt)
    }
    pub fn bytes(&mut self) -> Result<&'a [u8], Corrupt> {
        let n = self.varint()?;
        self.take(usize::try_from(n).map_err(|_| Corrupt)?)
    }
}

const PORT_CALL_WORDS: usize = 9 * 8;

pub fn put_data(out: &mut Vec<u8>, chunk: &[u8]) {
    out.push(F_DATA);
    put_bytes(out, chunk);
}

pub fn has_written(op: u8, status: Status) -> bool {
    use crate::op::*;
    matches!(
        op,
        WRITE
            | WRITE_AT
            | STDOUT
            | STDERR
            | RANDOM
            | NEXT_ENTRIES
            | DATAGRAM_RECV
            | UDP_RECV
            | UDP_TRY_RECV
            | PORT_NEXT
            | CLOCK_IDLE
    ) || (matches!(op, SEND_SECRET | SCRAM) && status != Status::Ok)
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Status {
    #[default]
    Ok,
    Error {
        tag: u8,
        code: u64,
    },
    Aborted,
    TimedOut,
}
impl Status {
    pub const fn tag(self) -> u8 {
        match self {
            Self::Ok => 0,
            Self::Error { .. } => 1,
            Self::Aborted => 2,
            Self::TimedOut => 3,
        }
    }
    pub const fn error(self) -> (u8, u64) {
        match self {
            Self::Error { tag, code } => (tag, code),
            _ => (0, 0),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SendTarget {
    pub inbox_stream: u32,
    pub conn_ordinal: u64,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SendMeta {
    pub inbox_stream: u32,
    pub conn_ordinal: u64,
    pub send_seq: u64,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PostPublishMeta {
    pub home_stream: u32,
    pub home_reg_ord: u64,
    pub blob_digest: [u8; 32],
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Out {
    pub status: Status,
    pub value: u64,
    pub written: Option<u64>,
    pub payload: Vec<u8>,
    pub send: Option<SendMeta>,
    pub post_publish: Option<PostPublishMeta>,
}
impl Out {
    fn encode<'a>(&'a self, op: u8, out: &mut Vec<u8>, rest: &mut Vec<&'a [u8]>) {
        out.push(self.status.tag());
        put_varint(out, self.value);
        if let Status::Error { tag, code } = self.status {
            out.push(tag);
            put_varint(out, code);
        }
        if let Some(written) = self.written {
            put_varint(out, written);
        }
        if let Some(send) = self.send {
            out.extend_from_slice(&send.inbox_stream.to_le_bytes());
            put_varint(out, send.conn_ordinal);
            put_varint(out, send.send_seq);
        }
        if let Some(post) = self.post_publish {
            out.extend_from_slice(&post.home_stream.to_le_bytes());
            put_varint(out, post.home_reg_ord);
            out.extend_from_slice(&post.blob_digest);
        }
        if op == op::PORT_NEXT || payload::slot_op(op) {
            units::put_carrier(out, &self.payload, rest);
        } else if carries_payload(op) {
            put_payload(out, &self.payload, rest);
        }
    }
    fn encodable(&self, op: u8) -> Result<(), Corrupt> {
        let keeps_payload = self.payload.is_empty() || op == op::PORT_NEXT || carries_payload(op);
        let is_send = matches!(op, op::CONN_SEND | op::CONN_TRY_SEND);
        let is_post = op == op::POST_PUBLISH;
        if keeps_payload
            && self.written.is_some() == has_written(op, self.status)
            && self.send.is_some() == is_send
            && self.post_publish.is_some() == is_post
        {
            Ok(())
        } else {
            Err(Corrupt)
        }
    }
    pub fn check(&self, op: u8) -> Result<(), Corrupt> {
        use Status::{Error, Ok as Done};
        let (status, value) = (self.status, self.value);
        let is_send = matches!(op, op::CONN_SEND | op::CONN_TRY_SEND);
        let is_post = op == op::POST_PUBLISH;
        if self.written.is_some() != has_written(op, status)
            || self.send.is_some() != is_send
            || self.post_publish.is_some() != is_post
        {
            return Err(Corrupt);
        }
        if let Some(send) = self.send
            && (send.conn_ordinal == 0 || (value != 0 && send.send_seq != 0))
        {
            return Err(Corrupt);
        }
        if let Some(post) = self.post_publish
            && (status != Done || value < 2 || post.home_reg_ord == 0)
        {
            return Err(Corrupt);
        }
        let lit_max = match op {
            op::UNIT_SPAWN if value == 0 || value >= u64::from(BLOB_STREAM) => {
                return Err(Corrupt);
            }
            op::UNIT_SPAWN => u64::from(BLOB_STREAM - 1),
            op::CONN_SEND => 1,
            op::CONN_TRY_SEND => 2,
            op::UNIT_CANCEL => 0,
            _ => u64::MAX,
        };
        let refused = (lit_max != u64::MAX && (status != Done || value > lit_max))
            || match op {
                op::MEDIA_SIGN_KEY | op::MEDIA_KEY_SHARE => status != Done || value == 0,
                _ if payload::slot_op(op) => value != 0,
                op::MEDIA_CAPTURE => !matches!(status, Done | Error { .. }),
                op::MEDIA_AGREEMENT => status != Done || value > 2,
                op::SCRAM_VERIFY => status != Done || value > 1,
                op::SCRAM => (status == Done) != (value != 0),
                op::SECRET_KDF => !matches!(
                    (status, value),
                    (Done, 1..) | (Error { tag: 1, code: 0 }, 0)
                ),
                op::STDIN_READ => {
                    status != Done
                        && (value != 0
                            || matches!(status, Error { tag, code }
                                if tag != 8 || u32::try_from(code).is_err()))
                }
                op::STDIN_SECRET => {
                    (status == Done) != (value != 0)
                        || matches!(status, Error { tag, code }
                            if !((1..=5).contains(&tag) && code == 0
                                || tag == 8 && u32::try_from(code).is_ok()))
                }
                op::CLOCK_IDLE => match (status, self.written) {
                    (Done, Some(1)) => false,
                    (Done | Error { .. }, Some(0)) => value != 0,
                    _ => true,
                },
                _ => false,
            }
            || matches!(status, Error { tag: 10, .. } if op != op::UNIX_LISTEN)
            || matches!(status, Error { tag: 11, .. });
        if refused { Err(Corrupt) } else { Ok(()) }
    }
    fn decode(op: u8, c: &mut Cursor) -> Result<(Self, usize), Corrupt> {
        let tag = c.u8()?;
        let value = c.varint()?;
        let status = match tag {
            0 => Status::Ok,
            1 => Status::Error {
                tag: c.u8()?,
                code: c.varint()?,
            },
            2 => Status::Aborted,
            3 => Status::TimedOut,
            _ => return Err(Corrupt),
        };
        let written = has_written(op, status).then(|| c.varint()).transpose()?;
        let send = matches!(op, op::CONN_SEND | op::CONN_TRY_SEND)
            .then(|| -> Result<SendMeta, Corrupt> {
                Ok(SendMeta {
                    inbox_stream: c.u32()?,
                    conn_ordinal: c.varint()?,
                    send_seq: c.varint()?,
                })
            })
            .transpose()?;
        let post_publish = (op == op::POST_PUBLISH)
            .then(|| -> Result<PostPublishMeta, Corrupt> {
                Ok(PostPublishMeta {
                    home_stream: c.u32()?,
                    home_reg_ord: c.varint()?,
                    blob_digest: c.fixed()?,
                })
            })
            .transpose()?;
        let mut out = Self {
            status,
            value,
            written,
            payload: vec![],
            send,
            post_publish,
        };
        out.check(op)?;
        let carried = (op == op::PORT_NEXT || payload::slot_op(op))
            .then(|| usize::try_from(c.varint()?).map_err(|_| Corrupt))
            .transpose()?;
        let port_total = carried.filter(|_| op == op::PORT_NEXT);
        // A cancelled next has no call, even if a caller readied its waiter
        // before cancellation won. A normal delivery can carry one call.
        if let Some(total) = port_total
            && match (status, written) {
                (Status::Ok | Status::Aborted, Some(0)) => value != 0 || total != 0,
                (Status::Error { tag, code }, Some(0)) => {
                    value != 0 || total != 0 || (tag, code) != (255, 0)
                }
                (Status::Ok, Some(1)) => total < PORT_CALL_WORDS,
                _ => true,
            }
        {
            return Err(Corrupt);
        }
        let ok = status == Status::Ok;
        if carried.is_some() || carries_payload(op) {
            let b = c.bytes()?;
            if b.len() > PAYLOAD_CHUNK
                || carried.is_some_and(|total| b.len() > total || b.is_empty() != (total == 0))
            {
                return Err(Corrupt);
            }
            if let Some(total) = port_total
                && written == Some(1)
            {
                port::call_header(b, total)?;
            }
            if matches!(op, op::LISTEN | op::ACCEPT | op::LOCAL_ADDR | op::PEER_ADDR) {
                if ok {
                    payload::address(b)?;
                } else if !b.is_empty() {
                    return Err(Corrupt);
                }
            }
            if op == op::MKSTEMP
                && if ok {
                    !hirsel_core_ids::host_op::valid_temp_suffix(b)
                } else {
                    !b.is_empty()
                }
            {
                return Err(Corrupt);
            }
            if matches!(
                op,
                op::TLS_CONNECT
                    | op::TLS_HELLO
                    | op::TLS_ACCEPT
                    | op::TLS_CONNECT_PROFILED
                    | op::TLS_ACCEPT_PROFILED
            ) {
                if ok {
                    let b = if matches!(op, op::TLS_CONNECT_PROFILED | op::TLS_ACCEPT_PROFILED) {
                        hirsel_core_net::tls::negotiation::Negotiation::decode(b)
                            .ok_or(Corrupt)?
                            .1
                    } else {
                        b
                    };
                    let valid = match op {
                        op::TLS_CONNECT | op::TLS_CONNECT_PROFILED => {
                            tls_connect_payload(b).is_ok()
                        }
                        op::TLS_HELLO => tls_hello_payload(b).is_ok(),
                        _ => tls_accept_payload(b).is_ok(),
                    };
                    if !valid {
                        return Err(Corrupt);
                    }
                } else if !b.is_empty() {
                    return Err(Corrupt);
                }
            }
            out.payload = b.to_vec();
        }
        let total = match carried {
            Some(total) => total,
            None => out.needs(op)?,
        };
        Ok((out, total))
    }
    fn needs(&self, op: u8) -> Result<usize, Corrupt> {
        let ok = self.status == Status::Ok;
        let written = || {
            self.written
                .and_then(|w| usize::try_from(w).ok())
                .ok_or(Corrupt)
        };
        match op {
            op::READ | op::READ_AT | op::RECV_BOUNDED | op::STDIN_READ if ok => {
                usize::try_from(self.value).map_err(|_| Corrupt)
            }
            op::RESOLVE if ok => usize::try_from(self.value)
                .ok()
                .and_then(|n| n.checked_mul(hirsel_core_net::IP_RECORD_LEN))
                .ok_or(Corrupt),
            op::RESOLVE if self.value != 0 => Err(Corrupt),
            op::DATAGRAM_RECV if ok => written()?.checked_add(1).ok_or(Corrupt),
            op::UDP_RECV | op::UDP_TRY_RECV if ok => usize::try_from(self.value)
                .ok()
                .and_then(|count| count.checked_mul(36))
                .and_then(|records| records.checked_add(written().ok()?))
                .ok_or(Corrupt),
            op::UDP_RECV | op::UDP_TRY_RECV => Ok(0),
            op::DATAGRAM_RECV | op::RECV_BOUNDED | op::RESOLVE | op::STDIN_READ => Ok(0),
            op::RANDOM | op::NEXT_ENTRIES => written(),
            _ => Ok(self.payload.len()),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Frame {
    Wait {
        gap: u64,
        task: u64,
    },
    Issue {
        task: u64,
        op: u8,
        object: u64,
        args: Args,
        send_target: Option<SendTarget>,
    },
    Done {
        gap: u64,
        task: u64,
        out: Out,
    },
    Op {
        task: u64,
        op: u8,
        object: u64,
        args: Args,
        out: Out,
    },
    Wake {
        gap: u64,
        task: u64,
        reason: WakeReason,
    },
    Turn {
        gap: u64,
        task: u64,
        slice: bool,
    },
    Cancel {
        gap: u64,
        task: u64,
    },
    Retired {
        gap: u64,
        task: u64,
        stream: u32,
        pool: u64,
        point: TakePoint,
        count: u64,
    },
    Observe {
        gap: u64,
        task: u64,
        point: TakePoint,
        phase: Phase,
        observation: Observation,
    },
    Choose {
        gap: u64,
        index: u64,
    },
    Grant {
        gap: u64,
        body: GrantBody,
    },
    Repeat {
        count: u64,
    },
    Take {
        gap: u64,
        point: TakePoint,
        count: u64,
        body: TakeBody,
    },
    End {
        gap: u64,
        ending: Ending,
    },
    HelperEnd {
        gap: u64,
        ending: HelperEnding,
    },
}

fn put_payload<'a>(out: &mut Vec<u8>, payload: &'a [u8], rest: &mut Vec<&'a [u8]>) {
    let first = payload.len().min(PAYLOAD_CHUNK);
    put_bytes(out, &payload[..first]);
    rest.extend(payload[first..].chunks(PAYLOAD_CHUNK));
}

pub use hirsel_core_ids::host_op as op;
