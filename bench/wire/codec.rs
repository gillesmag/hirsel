//! RUNNER-SPEC §3 and core/std/api/codec.md. Values are LE; logical keys are BE.
use crate::{MAX_FRAME, Result};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Want {
    pub identity: Vec<u8>,
    pub args_fp: u64,
    pub result_fp: u64,
    pub recovery: Option<Recovery>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Recovery {
    Recovered,
    Unrecovered,
    Participating,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WindowWant {
    pub calls: u32,
    pub byte_count: u64,
    pub head_bytes: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CallCredit {
    pub calls: u64,
    pub byte_count: u64,
    pub share_calls: u32,
    pub share_bytes: u64,
}

/// Queue progress a Batch states (RUNNER-SPEC §3): per queue handle, the terminal
/// position its inclusion reached, and the subscriptions whose images are due.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Round {
    pub advances: Vec<(u64, Option<u64>)>,
    pub due: Vec<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallItem {
    pub stream: StreamId,
    pub p: u64,
    pub slot: u32,
    pub deadline_ms: u32,
    pub arg: Vec<u8>,
    pub trace: Option<[u8; 25]>,
}

impl CallItem {
    /// The bytes this item spends from the call credit (RUNNER-SPEC §3): its tagged StreamStart size.
    pub fn credit_bytes(&self) -> u64 {
        48 + self.arg.len() as u64 + if self.trace.is_some() { 25 } else { 0 }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalItem {
    pub id: u64,
    pub slot: u32,
    pub deadline_ms: u32,
    pub arg: Vec<u8>,
    pub trace: Option<[u8; 25]>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalDone {
    pub id: u64,
    pub outcome: Outcome,
}

pub const CALLS_MAX: u32 = 256;
pub const CALL_FRAME_HEADER_BYTES: u64 = 12;
pub const BATCH_BYTES: usize = 48;
pub const SUBPROTOCOL: &str = "hirsel.16";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Entry {
    Ready(u32),
    Resolve(u32, Vec<u8>),
    Gone,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Room {
    pub requested: u64,
    pub available: u64,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplyOver {
    pub reply_max: u64,
    pub size: u64,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bad {
    pub kind: u32,
    pub at: u64,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    NoEntry,
    Malformed(Bad),
    Overloaded,
    Deadline,
    Budget(Room),
    NotAllowed,
    RequestMismatch,
    HistoryUnavailable,
    StreamFuture(u64),
    Behind(Position),
    RoomMembershipQuota(u32),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StoreId {
    pub hi: u64,
    pub lo: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Position {
    pub store: StoreId,
    pub branch: u32,
    pub version: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Freshness {
    Primary,
    AtLeast(Position),
    BoundedStale(u64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Server {
    Holder,
    Reader,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fault {
    Raised(u32),
    OutOfBytes(Room),
    OutOfTime(u64),
    Gone,
    Conflict(String),
    ReplyMax(ReplyOver),
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Returned(Vec<u8>),
    Failed(Fault),
    Refused(Refusal),
    Abandoned,
    InDoubt,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct StreamId {
    pub t: u64,
    pub n: u64,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Done {
    pub stream: StreamId,
    pub p: u64,
    pub outcome: Outcome,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub slot: u16,
    pub key: Vec<u8>,
    pub value: Option<Vec<u8>>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GroupEvent {
    pub order: u32,
    pub payload: Vec<u8>,
}
/// A half-open range `[lo, hi)` of row keys; an absent bound is unbounded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeySpan {
    pub lo: Option<Vec<u8>>,
    pub hi: Option<Vec<u8>>,
}
/// What an image certifies about a slot's absent keys (RUNNER-SPEC §3 Coverage).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Coverage {
    Opaque,
    Covered(Vec<KeySpan>, Option<u64>),
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SlotCover {
    pub slot: u16,
    pub cover: Coverage,
}
/// One subscription's part of a Batch (RUNNER-SPEC §3). `Complete` replaces the image and every
/// slot's boundary from empty. `Delta` applies to the image the subscription holds, replaces the
/// boundaries it lists, and only it carries occurrences.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Group {
    Complete(u32, Vec<u8>, Vec<Row>, Vec<SlotCover>),
    Delta(u32, Option<Vec<u8>>, Vec<Row>, Vec<GroupEvent>, Vec<SlotCover>),
}

impl Group {
    pub fn sub(&self) -> u32 {
        match self {
            Self::Complete(sub, ..) | Self::Delta(sub, ..) => *sub,
        }
    }
    pub fn rows(&self) -> &[Row] {
        match self {
            Self::Complete(_, _, rows, _) | Self::Delta(_, _, rows, _, _) => rows,
        }
    }
    pub fn whole(sub: u32, rows: Vec<Row>) -> Self {
        Self::Complete(sub, Vec::new(), rows, Vec::new())
    }
    pub fn changed(sub: u32, rows: Vec<Row>) -> Self {
        Self::Delta(sub, None, rows, Vec::new(), Vec::new())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Caller {
    pub issuer: u8,
    pub subject: Vec<u8>,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum RoomFullReason {
    RoomSeats,
    RosterBytes,
    PeerIds,
    AdmissionIds,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoomUpdate {
    pub incarnation: (u64, u64),
    pub revision: u64,
    pub snapshot: bool,
    pub joined: Vec<(u32, Caller)>,
    pub states: Vec<(u32, Option<Vec<u8>>)>,
    pub msgs: Vec<(u32, bool, Vec<u8>)>,
    pub left: Vec<u32>,
    pub gap: u32,
    pub lost: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Part {
    Waiting(u32, RoomFullReason),
    Complete(u32, Option<u32>, RoomUpdate),
    Delta(u32, RoomUpdate),
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CallStart {
    StreamStart(u32, CallItem),
    LocalStart(u32, LocalItem),
    NumberedStart(u32, QueueCallItem),
    OnceStart(u32, QueueCallItem),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueueCallItem {
    pub handle: u64,
    pub epoch: u64,
    pub key: Vec<u8>,
    pub position: u64,
    pub slot: u32,
    pub deadline_ms: u32,
    pub arg: Vec<u8>,
    pub trace: Option<[u8; 25]>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettledCursor {
    pub handle: u64,
    pub epoch: u64,
    pub through: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueueLimits {
    pub item_bytes: u32,
    pub positions: u32,
    pub retained_bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueueReply {
    pub send_id: u64,
    pub handle: u64,
    pub epoch: u64,
    pub position: u64,
    pub result: QueueResult,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QueueResult {
    Decided(Outcome),
    OnceDecided(Outcome),
    RetryNumbered(Outcome),
    RetryOnce(Outcome),
    Settled(u64),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResumeQueue {
    pub history: StoreId,
    pub branch: u32,
    pub stream: StreamId,
    pub binding: QueueBinding,
    pub epoch: u64,
    pub settled: Option<u64>,
    pub allocated: Option<u64>,
    pub genesis: bool,
    pub pending: Vec<QueuePendingSize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueueBinding {
    pub generation: [u8; 16],
    pub token: [u8; 16],
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueuePendingSize {
    pub slot: u32,
    pub argument_bytes: u32,
    pub request_bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QueuePlacementStatus {
    Owned(u64, Option<u64>, Option<u64>),
    OwnershipLost,
    HistoryMissing,
    InvalidCursor,
    QueueFull,
    TooEarly(u64),
    QueueCapacity(u64, u64, u64),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Frame {
    Hello(Vec<Want>, WindowWant, Option<Position>),
    Call(Vec<CallStart>, Vec<SettledCursor>),
    Subscribe(
        u32,
        u32,
        Vec<u8>,
        Option<Vec<u8>>,
        Option<Freshness>,
        Option<[u8; 25]>,
    ),
    Unsubscribe(u32),
    Welcome(
        Caller,
        u64,
        CallCredit,
        u32,
        u64,
        Vec<u8>,
        String,
        u64,
        u64,
        u64,
        StoreId,
        u32,
        QueueLimits,
    ),
    Placed(Entry),
    Batch(
        u64,
        Server,
        u64,
        Vec<Group>,
        Vec<Done>,
        Vec<LocalDone>,
        Vec<QueueReply>,
        Option<CallCredit>,
        Option<Round>,
    ),
    Ended(u32, Outcome),
    Reset(u64, Server, u64, Vec<Done>, Vec<LocalDone>, Vec<QueueReply>),
    Set(u32, Option<Vec<u8>>),
    Send(u32, Option<u32>, Vec<u8>),
    Live(Vec<Part>),
    Window(u64, WindowWant, u64, u64, Vec<SettledCursor>),
    Credit(u64, CallCredit),
    WindowRefused(u64, u32, u32),
    SubjectTooLong(u64, u64),
    SendCredit(u64),
    Ping(u64),
    Pong(u64),
    Latest(StreamId),
    LatestPosition(StreamId, Option<(u64, Vec<u8>)>),
    RefusedOpen(Refusal),
    QueueResume(ResumeQueue),
    QueueReady(StreamId, u64, QueuePlacementStatus),
    CallPiece(u64, u32, Vec<u8>),
    Revoked(u64),
}

impl Frame {
    pub fn call(stream: StreamId, p: u64, slot: u32, deadline_ms: u32, arg: Vec<u8>) -> Self {
        Self::Call(
            vec![CallStart::StreamStart(
                arg.len().try_into().unwrap(),
                CallItem {
                    stream,
                    p,
                    slot,
                    deadline_ms,
                    arg,
                    trace: None,
                },
            )],
            vec![],
        )
    }
}

trait Wire: Sized {
    fn put(&self, b: &mut Vec<u8>);
    fn get(r: &mut Reader<'_>) -> Result<Self>;
}
struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}
impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        if n > self.bytes.len() - self.at {
            return Err("truncated codec value".into());
        }
        let bytes = &self.bytes[self.at..self.at + n];
        self.at += n;
        Ok(bytes)
    }
}
macro_rules! integer {
    ($t:ty, $n:literal) => {
        impl Wire for $t {
            fn put(&self, b: &mut Vec<u8>) {
                b.extend(self.to_le_bytes());
            }
            fn get(r: &mut Reader<'_>) -> Result<Self> {
                Ok(Self::from_le_bytes(r.take($n)?.try_into()?))
            }
        }
    };
}
integer!(u8, 1);
integer!(u16, 2);
integer!(u32, 4);
integer!(u64, 8);
impl<T: Wire> Wire for Vec<T> {
    fn put(&self, b: &mut Vec<u8>) {
        u32::try_from(self.len())
            .expect("wire count fits u32")
            .put(b);
        for x in self {
            x.put(b);
        }
    }
    fn get(r: &mut Reader<'_>) -> Result<Self> {
        let n = u32::get(r)? as usize;
        // Every Wire element used here occupies at least one byte. Check before allocating.
        if n > r.bytes.len() - r.at {
            return Err("invalid codec count".into());
        }
        (0..n).map(|_| T::get(r)).collect()
    }
}
impl<const N: usize> Wire for [u8; N] {
    fn put(&self, b: &mut Vec<u8>) {
        b.extend_from_slice(self);
    }
    fn get(r: &mut Reader<'_>) -> Result<Self> {
        Ok(r.take(N)?.try_into()?)
    }
}
impl<T: Wire> Wire for Option<T> {
    fn put(&self, b: &mut Vec<u8>) {
        match self {
            None => 0u32.put(b),
            Some(x) => {
                1u32.put(b);
                x.put(b);
            }
        }
    }
    fn get(r: &mut Reader<'_>) -> Result<Self> {
        match u32::get(r)? {
            0 => Ok(None),
            1 => Ok(Some(T::get(r)?)),
            _ => Err("unknown Option tag".into()),
        }
    }
}
impl Wire for bool {
    fn put(&self, b: &mut Vec<u8>) {
        b.push(u8::from(*self));
    }
    fn get(r: &mut Reader<'_>) -> Result<Self> {
        match u8::get(r)? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err("invalid bool".into()),
        }
    }
}
impl<A: Wire, B: Wire> Wire for (A, B) {
    fn put(&self, b: &mut Vec<u8>) {
        self.0.put(b);
        self.1.put(b);
    }
    fn get(r: &mut Reader<'_>) -> Result<Self> {
        Ok((A::get(r)?, B::get(r)?))
    }
}
impl<A: Wire, B: Wire, C: Wire> Wire for (A, B, C) {
    fn put(&self, b: &mut Vec<u8>) {
        self.0.put(b);
        self.1.put(b);
        self.2.put(b);
    }
    fn get(r: &mut Reader<'_>) -> Result<Self> {
        Ok((A::get(r)?, B::get(r)?, C::get(r)?))
    }
}
impl Wire for String {
    fn put(&self, b: &mut Vec<u8>) {
        u32::try_from(self.len())
            .expect("wire string fits u32")
            .put(b);
        b.extend_from_slice(self.as_bytes());
    }
    fn get(r: &mut Reader<'_>) -> Result<Self> {
        Ok(String::from_utf8(Vec::<u8>::get(r)?)?)
    }
}
macro_rules! record {
    ($t:ident { $($field:ident),* }) => { impl Wire for $t {
        fn put(&self, b: &mut Vec<u8>) { $(self.$field.put(b);)* }
        fn get(r: &mut Reader<'_>) -> Result<Self> { Ok(Self { $($field: Wire::get(r)?),* }) }
    }};
}
record!(Want {
    identity,
    args_fp,
    result_fp,
    recovery
});
record!(WindowWant {
    calls,
    byte_count,
    head_bytes
});
record!(CallCredit {
    calls,
    byte_count,
    share_calls,
    share_bytes
});
record!(Round { advances, due });
record!(CallItem {
    stream,
    p,
    slot,
    deadline_ms,
    arg,
    trace
});
record!(LocalItem {
    id,
    slot,
    deadline_ms,
    arg,
    trace
});
record!(LocalDone { id, outcome });
record!(Room {
    requested,
    available
});
record!(ReplyOver { reply_max, size });
record!(Caller { issuer, subject });
record!(Bad { kind, at });
record!(Row { slot, key, value });
record!(GroupEvent { order, payload });
record!(KeySpan { lo, hi });
record!(SlotCover { slot, cover });
record!(StreamId { t, n });
record!(StoreId { hi, lo });
record!(Position {
    store,
    branch,
    version
});
record!(Done { stream, p, outcome });
record!(RoomUpdate {
    incarnation,
    revision,
    snapshot,
    joined,
    states,
    msgs,
    left,
    gap,
    lost
});
macro_rules! sum {
    ($t:ident { $($tag:literal => $variant:ident $(($($field:ident),+))?),* $(,)? }) => { impl Wire for $t {
        fn put(&self, b: &mut Vec<u8>) { match self { $(Self::$variant $(($($field),+))? => { ($tag as u32).put(b); $($($field.put(b);)+)? }),* } }
        fn get(r: &mut Reader<'_>) -> Result<Self> { match u32::get(r)? { $($tag => Ok(Self::$variant $(( $( { let $field = Wire::get(r)?; $field } ),+ ))?)),*, _ => Err(concat!("unknown ", stringify!($t), " tag").into()) } }
    }};
}
sum!(Recovery { 0 => Recovered, 1 => Unrecovered, 2 => Participating });
sum!(RoomFullReason { 0 => RoomSeats, 1 => RosterBytes, 2 => PeerIds, 3 => AdmissionIds });
sum!(Part { 0 => Waiting(sub, reason), 1 => Complete(sub, you, update), 2 => Delta(sub, update) });
sum!(Coverage { 0 => Opaque, 1 => Covered(spans, tail) });
sum!(Group { 0 => Complete(sub, value, rows, covers), 1 => Delta(sub, value, rows, events, covers) });
sum!(Entry { 0 => Ready(slot), 1 => Resolve(slot, args), 2 => Gone });
sum!(Refusal { 0 => NoEntry, 1 => Malformed(bad), 2 => Overloaded, 3 => Deadline, 4 => Budget(room), 5 => NotAllowed, 6 => RequestMismatch, 7 => HistoryUnavailable, 8 => StreamFuture(at), 9 => Behind(applied), 10 => RoomMembershipQuota(limit) });
sum!(Freshness { 0 => Primary, 1 => AtLeast(position), 2 => BoundedStale(ms) });
sum!(Server { 0 => Holder, 1 => Reader });
sum!(Fault { 0 => Raised(kind), 1 => OutOfBytes(room), 2 => OutOfTime(ticks), 3 => Gone, 4 => Conflict(index), 5 => ReplyMax(over) });
sum!(Outcome { 0 => Returned(bytes), 1 => Failed(fault), 2 => Refused(refusal), 3 => Abandoned, 4 => InDoubt });
sum!(CallStart { 0 => StreamStart(f0, f1), 1 => LocalStart(f0, f1), 2 => NumberedStart(f0, f1), 3 => OnceStart(f0, f1), });
record!(QueueCallItem {
    handle,
    epoch,
    key,
    position,
    slot,
    deadline_ms,
    arg,
    trace
});
record!(SettledCursor {
    handle,
    epoch,
    through
});
record!(QueueLimits {
    item_bytes,
    positions,
    retained_bytes
});
record!(QueueReply {
    send_id,
    handle,
    epoch,
    position,
    result
});
sum!(QueueResult { 0 => Decided(f0), 1 => OnceDecided(f0), 2 => RetryNumbered(f0), 3 => RetryOnce(f0), 4 => Settled(f0), });
record!(ResumeQueue {
    history,
    branch,
    stream,
    binding,
    epoch,
    settled,
    allocated,
    genesis,
    pending
});
record!(QueueBinding { generation, token });
record!(QueuePendingSize {
    slot,
    argument_bytes,
    request_bytes
});
sum!(QueuePlacementStatus { 0 => Owned(f0, f1, f2), 1 => OwnershipLost, 2 => HistoryMissing, 3 => InvalidCursor, 4 => QueueFull, 5 => TooEarly(f0), 6 => QueueCapacity(f0, f1, f2), });
sum!(Frame {
    0 => Hello(wants, demand, bookmark), 1 => Call(starts, cursors),
    2 => Subscribe(sub, slot, arg, resume, freshness, trace), 3 => Unsubscribe(sub),
    4 => Welcome(caller, epoch, credit, frame_max, budget, executable, target, n_place, keyed_at, retention, store, branch, limits),
    5 => Placed(entry),
    6 => Batch(version, by, age_ms, groups, done, local, ordered, grant, round), 7 => Ended(sub, outcome),
    8 => Reset(version, by, age_ms, done, local, ordered),
    9 => Set(sub, state), 10 => Send(sub, to, message), 11 => Live(parts),
    12 => Window(epoch, demand, spent_calls, spent_bytes, cursors), 13 => Credit(epoch, credit),
    14 => WindowRefused(epoch, head_bytes, maximum),
    15 => SubjectTooLong(limit, actual),
    16 => SendCredit(total), 17 => Ping(nonce), 18 => Pong(nonce),
    19 => Latest(stream), 20 => LatestPosition(stream, latest),
    21 => RefusedOpen(refusal),
    22 => QueueResume(claim), 23 => QueueReady(stream, epoch, status),
    24 => CallPiece(send, offset, bytes), 25 => Revoked(send),
});

pub fn encode(frame: &Frame) -> Vec<u8> {
    let mut b = Vec::new();
    frame.put(&mut b);
    b
}
pub fn decode(bytes: &[u8]) -> Result<Frame> {
    if bytes.len() > MAX_FRAME {
        return Err("frame exceeds max_frame".into());
    }
    let mut r = Reader { bytes, at: 0 };
    let f = Frame::get(&mut r)?;
    if r.at != bytes.len() {
        return Err("trailing codec bytes".into());
    }
    Ok(f)
}

/// The upgrade's bearer token for `credential`: lowercase hex, which is header text for
/// any bytes. The Runner fixtures' binding and the reference server both decode it.
pub fn bearer_token(credential: &[u8]) -> String {
    credential
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

pub fn bearer_credential(authorization: &str) -> Option<Vec<u8>> {
    let hex = authorization.strip_prefix("Bearer ")?;
    if hex.len() % 2 != 0 || !hex.is_ascii() {
        return None;
    }
    (0..hex.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&hex[at..at + 2], 16).ok())
        .collect()
}

/// A Hello file lets W4/W6 supply the real generated identities and fingerprints.
pub fn wants_file(path: &std::path::Path) -> Result<Vec<Want>> {
    match decode(&std::fs::read(path)?)? {
        Frame::Hello(wants, _, None) if wants.len() == 2 => Ok(wants),
        _ => Err("wants file must be Hello with no bookmark and [toggle, board]".into()),
    }
}
pub fn checkbox_wants() -> Vec<Want> {
    fn fp(op: u8) -> u64 {
        [3, 0, 0, 0, 0, op]
            .iter()
            .fold(0xc15d213aa4d7a795, |mut f, b| {
                f ^= u64::from(*b);
                for _ in 0..8 {
                    f = (f >> 1) ^ (0xc15d213aa4d7a795 & 0u64.wrapping_sub(f & 1));
                }
                f
            })
    }
    vec![
        Want {
            identity: b"\x03checkbox@1/main/toggle".to_vec(),
            args_fp: fp(5),
            result_fp: fp(1),
            recovery: Some(Recovery::Recovered),
        },
        // Cover is erased into rows, and its nominal schema is supplied by --wants for Hirsel.
        Want {
            identity: b"\x03checkbox@1/main/board".to_vec(),
            args_fp: fp(0),
            result_fp: 0,
            recovery: None,
        },
    ]
}

pub fn chunk_row(chunk: u32, bitmap: &[u8]) -> Row {
    let mut key = 0u32.to_be_bytes().to_vec();
    key.extend(chunk.to_be_bytes());
    let mut value = 64u32.to_le_bytes().to_vec();
    let at = chunk as usize * 64;
    let end = (at + 64).min(bitmap.len());
    value.extend(&bitmap[at..end]);
    value.resize(68, 0);
    Row {
        slot: 0,
        key,
        value: Some(value),
    }
}

/// The table id is assigned by the place; clients only need its chunk key suffix.
pub fn apply_row(image: &mut [u8], row: &Row) -> Result<u32> {
    if row.slot != 0 || row.key.len() != 8 {
        return Err("checkbox row key must be table-id + u32-BE".into());
    }
    let chunk = u32::from_be_bytes(row.key[4..].try_into()?);
    if chunk >= crate::CHUNKS {
        return Err("checkbox chunk out of range".into());
    }
    let at = chunk as usize * 64;
    let end = (at + 64).min(image.len());
    match &row.value {
        None => image[at..end].fill(0),
        Some(v) => {
            if v.len() != 68
                || v[..4] != 64u32.to_le_bytes()
                || v[4 + end - at..].iter().any(|b| *b != 0)
            {
                return Err("invalid checkbox chunk value or tail".into());
            }
            image[at..end].copy_from_slice(&v[4..4 + end - at]);
        }
    }
    Ok(chunk)
}
