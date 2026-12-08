//! The tape format, byte by byte (REPLAY-SPEC section 5): little-endian
//! fixed-width integers, canonical LEB128 varints, checked blocks, the header
//! (block 0's payload) and the frames of every later block.
//!
//! A tape file is outside input: every byte the reader hands on has passed its
//! block's xxh3-64 check, which covers the tape id, the block's flags, magic,
//! sequence number and length, so a block from another tape or another place
//! fails. Discovery is sequential from offset 0 and never resynchronises.
#[cfg(test)]
hirsel_guard::install!();

mod arguments;
mod blocks;
mod exec;
mod observations;
pub use observations::{Deadline, Observation, Phase, WakeReason};
mod frames;
mod grant;
pub use grant::{BareGrant, GrantBody, StreamGrant};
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
pub use port::PortCall;
pub use served_call::{CallAction, CallObservation, CallResult};
pub use served_dir::{DirMount, DirName, SERVED_DIR_CAPABILITY, ServedDir, ServedDirGrant};
#[cfg(test)]
mod port_tests;
mod units;
pub use arguments::Args;
pub use blocks::{
    Blocks, Chooser, Grants, Header, HeaderTooLarge, ReadError, Stop, TAPE_ID_AT, TapeKind, block,
    cred_snapshot, env_snapshot, net_snapshot, read_net_snapshot, run_route, seal, stream_block,
};
pub use exec::exec_snapshot_rules;
pub use frames::{Decoder, Encoder};
pub use index::{Index, StreamBlocks};
pub use payload::{carries_payload, tls_accept_payload, tls_connect_payload, tls_hello_payload};
pub use units::{
    Arrival, CanonicalValue, Cause, CauseDetail, ClockHome, Credit, Entry, EntryBody,
    HOMED_CAPABILITY, HelperEnding, HelperOutcome, Sent, Settlement, Survivor, SurvivorKind,
    SurvivorName, TakeBody, TakePoint, Taken, Value,
};

use std::hash::Hasher;
use twox_hash::XxHash3_64;

pub const FORMAT: u16 = 33;
pub const MAGIC: [u8; 3] = *b"HTB";
/// The tape's last block.
pub const END: u8 = 2;
/// Block flag: the recording was cut here (its writer could not keep up).
/// The block has an empty payload and ends the recording; a reader stops
/// with `Stop::Truncated`.
pub const TRUNCATED: u8 = 4;
/// The most payload a reader buffers before delivering (section 5.2).
pub const MAX_LEN: usize = 1 << 20;
/// A writer closes its block once this much payload is buffered.
pub const CLOSE_AT: usize = 64 * 1024;
/// A REPEAT cannot make a writer keep more frames than 64 KiB of CHOOSE.
pub const CLOSE_FRAMES: usize = CLOSE_AT / 3;
/// The most frames a reader accepts in one block, after expanding REPEAT.
pub const MAX_FRAMES: usize = MAX_LEN;
/// flags, magic, stream, seq, len.
pub const BLOCK_HEAD: usize = 1 + 3 + 4 + 8 + 4;
pub const BLOCK_CHECK: usize = 8;
/// The most payload one frame carries; the rest continues in DATA frames.
pub const PAYLOAD_CHUNK: usize = 64 * 1024;
/// Arguments longer than this are stored as their xxh3-64 digest.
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
/// A positive count of CHOOSE frames, each equal to the one two frames back.
pub const F_REPEAT: u8 = 12;
pub const F_RETIRED: u8 = 13;
pub const F_TAKE: u8 = 14;
/// The scheduler dispatched a task.
pub const F_TURN: u8 = 15;
/// The head bit saying a task varint follows.
pub const T: u8 = 0x10;
/// The TURN head bit saying the task that ran before this dispatch gave up
/// its turn at a slice end (MEM-30).
pub const SLICE: u8 = 0x20;
const PUMP: u8 = 0x40;

/// END's status: the recording reached the end of the run.
pub const END_COMPLETE: u8 = 0;

/// END's outcome kind (v2.3 R9), shared by root and helper streams.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EndKind {
    Returned,
    Failed,
    Cancelled,
    Deadlock,
}
impl EndKind {
    /// The kind's wire byte.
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

/// How a domain that ran to its end finished.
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

/// What a complete root END frame records (v2.3 R9). Replay compares it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Ending {
    /// The domain ran to its end: how, its outcome bytes in the argument
    /// encoding, and the bytes its limit holds when it ends.
    Finished {
        how: Finish,
        outcome: Args,
        charge: u64,
    },
    /// A deadlocked domain records its total number of committed events.
    /// Its limit charge is 0 on the wire.
    Deadlock { events: u64 },
}
impl Ending {
    /// `Returned`: a Call's returned bytes, or a Run's exit status as u32 LE.
    pub fn returned(bytes: &[u8]) -> Self {
        Self::Finished {
            how: Finish::Returned,
            outcome: Args::of(bytes),
            charge: 0,
        }
    }
    /// A deadlocked domain records its total number of committed events.
    pub fn deadlock(events: u64) -> Self {
        Self::Deadlock { events }
    }
    /// `Failed` with its causes (see [`Ending::causes`]).
    pub fn failed<'a>(causes: impl IntoIterator<Item = (u8, Option<&'a [u8]>)>) -> Self {
        Self::Finished {
            how: Finish::Failed,
            outcome: Self::causes(causes),
            charge: 0,
        }
    }
    /// `Cancelled` with its causes (see [`Ending::causes`]).
    pub fn cancelled<'a>(causes: impl IntoIterator<Item = (u8, Option<&'a [u8]>)>) -> Self {
        Self::Finished {
            how: Finish::Cancelled,
            outcome: Self::causes(causes),
            charge: 0,
        }
    }

    /// A `Failed` or `Cancelled` outcome: `varint count`, then per cause,
    /// primary first, its kind (core.hirsel order) and, for `Fail`, its
    /// text. Sites are not included.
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

    /// The bytes the domain's limit holds when it ends (0 for `Deadlock`).
    pub fn charge(&self) -> u64 {
        match self {
            Self::Finished { charge, .. } => *charge,
            Self::Deadlock { .. } => 0,
        }
    }

    /// The outcome in the argument encoding; a Deadlock's is its event
    /// count as one varint.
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

    /// Kind, outcome and charge, as the END frame carries them.
    pub(crate) fn put(&self, out: &mut Vec<u8>) {
        out.push(self.kind().tag());
        self.outcome().encode(out);
        put_varint(out, self.charge());
    }

    /// The root END's outcome and charge after its `kind`. A Deadlock's
    /// outcome is one canonical varint and its charge is 0.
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

/// A CHOOSE carries no task, so it needs no encoder state.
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

/// Bytes inside a validated block that break the grammar: `Corrupt`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Corrupt;

/// A cursor over one validated payload. Running out of bytes is `Corrupt`:
/// the block's length already said where the payload ends.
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
    /// Canonical unsigned LEB128 with at most 10 bytes.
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

/// The nine call words that lead a delivered call's `PORT_NEXT` payload.
const PORT_CALL_WORDS: usize = 9 * 8;

/// Append the DATA frame continuing a payload with `chunk`.
pub fn put_data(out: &mut Vec<u8>, chunk: &[u8]) {
    out.push(F_DATA);
    put_bytes(out, chunk);
}

/// Whether an outcome of `op` with `status` stores its written count: an
/// extra count or presence bit, or a secret exchange's progress on failure.
/// Encode and decode both lay the field out by this table.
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

/// An outcome's status. Only an error carries a tag and code.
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
    /// The status's wire byte.
    pub const fn tag(self) -> u8 {
        match self {
            Self::Ok => 0,
            Self::Error { .. } => 1,
            Self::Aborted => 2,
            Self::TimedOut => 3,
        }
    }
    /// The error's tag and code, or (0, 0) for any other status.
    pub const fn error(self) -> (u8, u64) {
        match self {
            Self::Error { tag, code } => (tag, code),
            _ => (0, 0),
        }
    }
}

/// An outcome as the tape stores it. `value` is stored as given: the recorder
/// passes a clock reading as its zig-zag delta and a new handle as its ordinal.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Out {
    pub status: Status,
    pub value: u64,
    /// Present exactly when `has_written` says the op's outcome stores it.
    pub written: Option<u64>,
    /// Delivered bytes, directory records, metadata, socket or TLS data.
    pub payload: Vec<u8>,
}
impl Out {
    /// The frame bytes, then the payload chunks its DATA frames continue with.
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
        if op == op::PORT_NEXT {
            units::put_carrier(out, &self.payload, rest);
        } else if carries_payload(op) {
            put_payload(out, &self.payload, rest);
        }
    }
    /// Refuses an outcome whose encoding would not read back as it: a
    /// payload `op` does not record, or a written count present where
    /// `has_written` says its status does not store one (it would be
    /// dropped) or missing where it does (it would be invented).
    fn encodable(&self, op: u8) -> Result<(), Corrupt> {
        let keeps_payload = self.payload.is_empty() || op == op::PORT_NEXT || carries_payload(op);
        if keeps_payload && self.written.is_some() == has_written(op, self.status) {
            Ok(())
        } else {
            Err(Corrupt)
        }
    }
    /// The per-op rules for an outcome's status, value and written count,
    /// which decode applies to every stored outcome.
    pub fn check(&self, op: u8) -> Result<(), Corrupt> {
        use Status::{Error, Ok as Done};
        let (status, value) = (self.status, self.value);
        if self.written.is_some() != has_written(op, status) {
            return Err(Corrupt);
        }
        let lit_max = match op {
            op::UNIT_SPAWN if value == 0 => return Err(Corrupt),
            op::UNIT_SPAWN => u64::from(u32::MAX),
            op::CONN_SEND => 1,
            op::CONN_TRY_SEND => 2,
            op::UNIT_CANCEL => 0,
            _ => u64::MAX,
        };
        let refused = (lit_max != u64::MAX && (status != Done || value > lit_max))
            || match op {
                op::MEDIA_SIGN_KEY | op::MEDIA_KEY_SHARE => status != Done || value == 0,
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
                // A prompted secret is designated by its delivery position; a
                // failure is one of the read's own cases or Other(errno), never
                // a length.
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
        let mut out = Self {
            status,
            value,
            written,
            payload: vec![],
        };
        out.check(op)?;
        let port_total = (op == op::PORT_NEXT)
            .then(|| usize::try_from(c.varint()?).map_err(|_| Corrupt))
            .transpose()?;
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
        if port_total.is_some() || carries_payload(op) {
            let b = c.bytes()?;
            if b.len() > PAYLOAD_CHUNK
                || port_total.is_some_and(|total| b.len() > total || b.is_empty() != (total == 0))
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
        let total = match port_total {
            Some(total) => total,
            None => out.needs(op)?,
        };
        Ok((out, total))
    }
    /// Total payload length determines whether DATA frames follow.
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
    /// A task dispatched by the unit scheduler. `slice` says the task that
    /// ran before this dispatch gave up its turn at a slice end.
    Turn {
        gap: u64,
        task: u64,
        slice: bool,
    },
    Cancel {
        gap: u64,
        task: u64,
    },
    /// A UDP pool's retirement folded here, naming the pool by its home
    /// stream and the pool id there.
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
    /// Physical output only. Replay sees the CHOOSE frames it represents.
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
