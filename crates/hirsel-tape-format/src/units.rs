//! The format-14 bodies carried by helper headers, TAKE and helper END.
use super::{Corrupt, Cursor, EndKind, PAYLOAD_CHUNK, put_payload, put_varint};

/// Capability snapshot carrying a home stream and object ordinal.
pub const HOMED_CAPABILITY: u8 = 13;
const CLOCK_KIND: u8 = 2;

/// The stream and ordinal assigned to a virtual Clock at construction.
#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
pub struct ClockHome {
    pub stream: u32,
    pub ordinal: u32,
}

impl ClockHome {
    /// Read the body after the receiver-assigned ordinal.
    pub fn read(c: &mut Cursor<'_>) -> Result<Self, Corrupt> {
        if c.u8()? != CLOCK_KIND {
            return Err(Corrupt);
        }
        let stream = c.u32()?;
        let ordinal = u32::try_from(c.varint()?).map_err(|_| Corrupt)?;
        if ordinal == 0 {
            return Err(Corrupt);
        }
        Ok(Self { stream, ordinal })
    }

    pub fn put(self, out: &mut Vec<u8>) {
        out.push(CLOCK_KIND);
        out.extend_from_slice(&self.stream.to_le_bytes());
        put_varint(out, u64::from(self.ordinal));
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TakePoint {
    Operation,
    Pump,
}

impl TakePoint {
    pub(super) fn from_head(head: u8) -> Self {
        if head & super::PUMP == 0 {
            Self::Operation
        } else {
            Self::Pump
        }
    }

    pub(super) const fn bit(self) -> u8 {
        match self {
            Self::Operation => 0,
            Self::Pump => super::PUMP,
        }
    }
}

#[derive(Debug, Eq, PartialEq)]
pub enum Arrival<'a> {
    Item(u64, Value<'a>),
    Close(u64),
    SealAnswer(u64),
    Settlement(u64, Settlement<'a>),
    /// The helper's ordinal, its outcome, its unused step grant (MEM-30),
    /// the run grants its owner keeps charged through its own end, and its
    /// survivors.
    HelperEnd(u64, HelperOutcome<'a>, u64, u64, Vec<Survivor>),
    /// Making stream, connection ordinal there, retained header, unused room.
    LastRelease(u32, u64, u64, u64),
    /// Home stream and node ordinal there.
    SharedRelease(u32, u64),
    Cancel,
    Refund(Credit),
    /// NET-20: the shared receive, by its ordinal among the unit's, has
    /// something to take. Taken at a scheduler pump.
    SharedReady(u64),
    /// NET-20: one take from the shared receive of that ordinal: the
    /// socket's name there and what was taken. Taken in the operation.
    SharedTaken(u64, u64, Taken<'a>),
    /// NET-20: one answer on a write half lent to the shared receive of that
    /// ordinal: the half's name there and what it got. Taken in the operation.
    SharedSent(u64, u64, Sent),
}

impl Arrival<'_> {
    /// Whether a replay takes this arrival at the site that asks for it, not
    /// at a unit's general take.
    pub fn own_site(&self) -> bool {
        matches!(
            self,
            Self::Refund(_) | Self::SharedReady(_) | Self::SharedTaken(..) | Self::SharedSent(..)
        )
    }
}

/// What a lent write half answered. A send that would block is not written:
/// it took nothing.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Sent {
    /// A send or commit took this many of the offered bytes.
    Committed(u64),
    /// A send or commit failed with this errno and took nothing.
    Failed(u32),
    /// The half's wake was taken, with the bytes a pending send committed.
    Woke(u64),
}

/// What one take from a shared receive got.
#[derive(Debug, Eq, PartialEq)]
pub enum Taken<'a> {
    Bytes(&'a [u8]),
    /// The peer ended the stream.
    Ended,
    /// The socket failed with this errno.
    Failed(u32),
}

#[derive(Debug, Eq, PartialEq)]
pub enum Settlement<'a> {
    Accepted,
    Closed(Value<'a>),
    Withdrawn,
}

/// A `refund` take; `counted` marks the release of a counted charge.
#[derive(Debug, Eq, PartialEq)]
pub struct Credit {
    pub limit: u64,
    pub amount: u64,
    pub counted: bool,
}

/// What a helper-end survivor is. A `Secret` designation and sealed bytes
/// carry their designation's origin kind; no other kind has one. The order
/// is the wire's: by kind tag, then origin kind.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum SurvivorKind {
    Connection,
    Shared,
    Designation { origin: u8 },
    KeyObject,
    Agreement,
    UdpPool,
    GroupQueue,
    Sealed { origin: u8 },
}

impl SurvivorKind {
    pub fn tag(self) -> u8 {
        match self {
            Self::Connection => 0,
            Self::Shared => 1,
            Self::Designation { .. } => 2,
            Self::KeyObject => 3,
            Self::Agreement => 4,
            Self::UdpPool => 5,
            Self::GroupQueue => 6,
            Self::Sealed { .. } => 7,
        }
    }

    pub fn origin(self) -> Option<u8> {
        match self {
            Self::Designation { origin } | Self::Sealed { origin } => Some(origin),
            _ => None,
        }
    }

    fn read(c: &mut Cursor<'_>) -> Result<Self, Corrupt> {
        Ok(match c.u8()? {
            0 => Self::Connection,
            1 => Self::Shared,
            2 => Self::Designation { origin: tag(c, 6)? },
            3 => Self::KeyObject,
            4 => Self::Agreement,
            5 => Self::UdpPool,
            6 => Self::GroupQueue,
            7 => Self::Sealed { origin: tag(c, 6)? },
            _ => return Err(Corrupt),
        })
    }
}

/// A survivor's name: what it is, the stream that made it or is its home,
/// and its ordinal in that stream.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct SurvivorName {
    pub kind: SurvivorKind,
    pub stream: u32,
    pub ordinal: u64,
}

/// A charge the owner keeps at a helper's end. The derived order is the
/// wire's: (kind, origin kind, stream, ordinal, amount).
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Survivor {
    pub name: SurvivorName,
    pub amount: u64,
}

impl Survivor {
    fn read(c: &mut Cursor<'_>) -> Result<Self, Corrupt> {
        Ok(Self {
            name: SurvivorName {
                kind: SurvivorKind::read(c)?,
                stream: c.u32()?,
                ordinal: c.varint()?,
            },
            amount: c.u64()?,
        })
    }

    fn put(&self, out: &mut Vec<u8>) {
        out.push(self.name.kind.tag());
        out.extend(self.name.kind.origin());
        out.extend_from_slice(&self.name.stream.to_le_bytes());
        put_varint(out, self.name.ordinal);
        out.extend_from_slice(&self.amount.to_le_bytes());
    }
}

#[derive(Debug, Eq, PartialEq)]
pub struct Cause<'a> {
    pub kind: u8,
    pub site: u64,
    pub detail: CauseDetail<'a>,
}

impl Cause<'_> {
    fn put(&self, out: &mut Vec<u8>) {
        out.push(self.kind);
        out.extend_from_slice(&self.site.to_le_bytes());
        match self.detail {
            CauseDetail::None => {}
            CauseDetail::Fail { message, capacity } => {
                put_varint(out, message.len() as u64);
                out.extend_from_slice(message);
                put_varint(out, capacity);
            }
            CauseDetail::Capacity {
                requested,
                available,
            } => {
                out.extend_from_slice(&requested.to_le_bytes());
                out.extend_from_slice(&available.to_le_bytes());
            }
        }
    }
}

#[derive(Debug, Eq, PartialEq)]
pub enum CauseDetail<'a> {
    None,
    /// The message's text and its `String` capacity: 0 for static text, which
    /// no limit pays for. The capacity is what the join charges for the text.
    Fail {
        message: &'a [u8],
        capacity: u64,
    },
    Capacity {
        requested: u64,
        available: u64,
    },
}

#[derive(Debug, Eq, PartialEq)]
pub enum HelperOutcome<'a, ResultValue = Value<'a>> {
    Returned(ResultValue),
    Failed(Vec<Cause<'a>>),
    Cancelled(Vec<Cause<'a>>),
    Deadlock(u64),
}

impl<'a, V> HelperOutcome<'a, V> {
    pub fn kind(&self) -> EndKind {
        match self {
            Self::Returned(_) => EndKind::Returned,
            Self::Failed(_) => EndKind::Failed,
            Self::Cancelled(_) => EndKind::Cancelled,
            Self::Deadlock(_) => EndKind::Deadlock,
        }
    }

    /// The same outcome with its result, if any, as `f` gives it.
    pub fn map<W>(self, f: impl FnOnce(V) -> W) -> HelperOutcome<'a, W> {
        match self {
            Self::Returned(v) => HelperOutcome::Returned(f(v)),
            Self::Failed(c) => HelperOutcome::Failed(c),
            Self::Cancelled(c) => HelperOutcome::Cancelled(c),
            Self::Deadlock(n) => HelperOutcome::Deadlock(n),
        }
    }

    /// The outcome's body after its kind; `value` writes a result.
    fn put(&self, out: &mut Vec<u8>, value: impl FnOnce(&V) -> &[u8]) {
        match self {
            Self::Returned(v) => out.extend_from_slice(value(v)),
            Self::Failed(causes) | Self::Cancelled(causes) => {
                put_varint(out, causes.len() as u64);
                for cause in causes {
                    cause.put(out);
                }
            }
            Self::Deadlock(events) => put_varint(out, *events),
        }
    }
}

/// A value's checked wire bytes. Part order and the layout of plain bytes
/// are interpreted only once the receiver knows their type.
#[derive(Debug, Eq, PartialEq)]
pub struct Value<'a>(&'a [u8]);

impl<'a> Value<'a> {
    pub fn decode(bytes: &'a [u8]) -> Result<Self, Corrupt> {
        decode(bytes, read_value)
    }

    pub fn bytes(&self) -> &'a [u8] {
        self.0
    }

    /// The served Dir mounts held by this value, in part order.
    pub fn dir_mounts(&self) -> Vec<super::DirMount> {
        dir_mounts(self.0, true)
    }

    pub fn canonical(&self) -> Vec<u8> {
        let mut c = Cursor::new(self.0);
        let mut canonical = Vec::new();
        let mut start = 0;
        scan_value(
            &mut c,
            true,
            |ordinal_start, ordinal_end| {
                canonical.extend_from_slice(&self.0[start..ordinal_start]);
                start = ordinal_end;
            },
            |_| {},
        )
        .ok()
        .expect("a checked value");
        canonical.extend_from_slice(&self.0[start..]);
        canonical
    }

    /// This value with its snapshot ordinals, in the order they are written,
    /// replaced by `ordinals`: the receiving unit's form of a value whose
    /// sender wrote ordinal 0 in each.
    pub fn with_ordinals(&self, ordinals: &[u64]) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.0.len());
        let mut start = 0;
        let mut next = ordinals.iter();
        scan_value(
            &mut Cursor::new(self.0),
            true,
            |ordinal_start, ordinal_end| {
                out.extend_from_slice(&self.0[start..ordinal_start]);
                put_varint(&mut out, *next.next().expect("an ordinal per snapshot"));
                start = ordinal_end;
            },
            |_| {},
        )
        .ok()
        .expect("a checked value");
        out.extend_from_slice(&self.0[start..]);
        out
    }
}

/// A crossed value without receiver-assigned snapshot ordinals.
#[derive(Debug, Eq, PartialEq)]
pub struct CanonicalValue<'a>(&'a [u8]);

impl<'a> CanonicalValue<'a> {
    pub fn decode(bytes: &'a [u8]) -> Result<Self, Corrupt> {
        decode(bytes, read_canonical_value)
    }

    pub fn bytes(&self) -> &'a [u8] {
        self.0
    }

    pub fn dir_mounts(&self) -> Vec<super::DirMount> {
        dir_mounts(self.0, false)
    }
}

fn dir_mounts(bytes: &[u8], with_ordinals: bool) -> Vec<super::DirMount> {
    let mut mounts = Vec::new();
    scan_value(
        &mut Cursor::new(bytes),
        with_ordinals,
        |_, _| {},
        |mount| mounts.push(mount),
    )
    .expect("a checked value");
    mounts
}

fn read_canonical_value<'a>(c: &mut Cursor<'a>) -> Result<CanonicalValue<'a>, Corrupt> {
    let start = c.at;
    scan_value(c, false, |_, _| {}, |_| {})?;
    Ok(CanonicalValue(&c.bytes[start..c.at]))
}

fn read_value<'a>(c: &mut Cursor<'a>) -> Result<Value<'a>, Corrupt> {
    let start = c.at;
    scan_value(c, true, |_, _| {}, |_| {})?;
    Ok(Value(&c.bytes[start..c.at]))
}

fn scan_value(
    c: &mut Cursor<'_>,
    with_ordinals: bool,
    mut skip_ordinal: impl FnMut(usize, usize),
    mut mount: impl FnMut(super::DirMount),
) -> Result<(), Corrupt> {
    c.bytes()?;
    let mut left = c.varint()?;
    let mut parents = Vec::new();
    loop {
        if left == 0 {
            let Some(parent) = parents.pop() else {
                return Ok(());
            };
            left = parent;
            continue;
        }
        left -= 1;
        match c.u8()? {
            0 => {
                c.bytes()?;
            }
            2 => {
                if c.bytes()?.first() != Some(&hirsel_core_ids::CODE_IDENTITY_VERSION) {
                    return Err(Corrupt);
                }
            }
            1 => {
                let kind = c.u8()?;
                if with_ordinals {
                    let ordinal = c.at;
                    c.varint()?;
                    skip_ordinal(ordinal, c.at);
                }
                if kind == super::SERVED_DIR_CAPABILITY {
                    mount(super::ServedDirGrant::read(c)?.dir.mount);
                    continue;
                }
                if snapshot(c, kind)? {
                    c.bytes()?;
                    if left != 0 {
                        parents.push(left);
                    }
                    left = c.varint()?;
                }
            }
            _ => return Err(Corrupt),
        }
    }
}

fn tag(c: &mut Cursor<'_>, max: u8) -> Result<u8, Corrupt> {
    let tag = c.u8()?;
    (tag <= max).then_some(tag).ok_or(Corrupt)
}

fn address(c: &mut Cursor<'_>) -> Result<(), Corrupt> {
    super::payload::address(c.take(19)?)
}

fn origin(c: &mut Cursor<'_>) -> Result<(), Corrupt> {
    c.u32()?;
    c.varint()?;
    Ok(())
}

fn media_origin(c: &mut Cursor<'_>) -> Result<(), Corrupt> {
    c.u32()?;
    if c.varint()? == 0 {
        c.varint()?;
    }
    Ok(())
}

fn profile(c: &mut Cursor<'_>) -> Result<u8, Corrupt> {
    let family = tag(c, 8)?;
    tag(c, if matches!(family, 6 | 7) { 0 } else { 2 })?;
    Ok(family)
}

fn grant(c: &mut Cursor<'_>) -> Result<super::GrantKind, Corrupt> {
    let kind = super::GrantKind::from_tag(c.u8()?).ok_or(Corrupt)?;
    super::grant::crosses(kind).then_some(kind).ok_or(Corrupt)
}

/// Returns true when a Shared snapshot continues with a value.
fn snapshot(c: &mut Cursor<'_>, kind: u8) -> Result<bool, Corrupt> {
    match kind {
        0 => {
            origin(c)?;
            // `cap`, room `b`, the item's logical size and flat bytes.
            c.take(32)?;
            for _ in 0..c.varint()? {
                for _ in 0..4 {
                    c.varint()?;
                }
            }
        }
        1 => {
            origin(c)?;
            return Ok(true);
        }
        2 => {
            let accepted = tag(c, 1)? == 1;
            address(c)?;
            let local = u16::from_le_bytes(c.fixed()?);
            if !accepted && local != 0 {
                return Err(Corrupt);
            }
            if tag(c, 1)? == 1 {
                super::tls_connect_payload(c.bytes()?)?;
            }
            tag(c, 3)?;
        }
        3 | 4 => {
            tag(c, 0)?;
            address(c)?;
            if kind == 4 && tag(c, 1)? == 1 {
                address(c)?;
            }
        }
        5 => {
            let kind = grant(c)?;
            super::blocks::capability_snapshot(kind, c.bytes()?)?;
        }
        6 => {
            grant(c)?;
            c.u32()?;
        }
        7 => {
            tag(c, 6)?;
            origin(c)?;
            let text = std::str::from_utf8(c.bytes()?).map_err(|_| Corrupt)?;
            let policy = hirsel_core_net::SecretPolicy::parse(text).ok_or(Corrupt)?;
            if policy.text() != text {
                return Err(Corrupt);
            }
        }
        8 => {
            media_origin(c)?;
            tag(c, 1)?;
        }
        9 => {
            media_origin(c)?;
            let family = profile(c)?;
            let side = tag(c, 3)?;
            tag(c, 1)?;
            c.take(16)?;
            tag(c, 31)?;
            tag(c, 1)?;
            for _ in 0..c.varint()? {
                hirsel_core_net::packet_schedule::Space::from_tag(u64::from(c.u8()?))
                    .map_err(|_| Corrupt)?;
                c.u64()?;
            }
            if family == 7 && side == 2 {
                let kid = c.u64()?;
                let bits = tag(c, hirsel_core_net::SframeDirection::MAX_BITS)?;
                if kid & ((1 << bits) - 1) != 0 {
                    return Err(Corrupt);
                }
            }
        }
        10..=12 => {
            media_origin(c)?;
            profile(c)?;
            hirsel_core_net::packet_schedule::Space::from_tag(u64::from(c.u8()?))
                .map_err(|_| Corrupt)?;
            match kind {
                10 => {
                    c.take(16)?;
                    if tag(c, 1)? == 1 {
                        c.u64()?;
                    }
                }
                12 => {
                    tag(c, 1)?;
                }
                _ => {}
            }
        }
        HOMED_CAPABILITY => {
            ClockHome::read(c)?;
        }
        _ => return Err(Corrupt),
    }
    Ok(false)
}

fn credit(c: &mut Cursor<'_>) -> Result<Credit, Corrupt> {
    let counted = tag(c, 1)? == 1;
    Ok(Credit {
        limit: c.varint()?,
        amount: c.u64()?,
        counted,
    })
}

fn causes<'a>(c: &mut Cursor<'a>) -> Result<Vec<Cause<'a>>, Corrupt> {
    let count = c.varint()?;
    if count == 0 {
        return Err(Corrupt);
    }
    (0..count)
        .map(|_| {
            let kind = tag(c, 8)?;
            let site = c.u64()?;
            let detail = match kind {
                4 => CauseDetail::Fail {
                    message: c.bytes()?,
                    capacity: c.varint()?,
                },
                6 => CauseDetail::Capacity {
                    requested: c.u64()?,
                    available: c.u64()?,
                },
                _ => CauseDetail::None,
            };
            Ok(Cause { kind, site, detail })
        })
        .collect()
}

fn outcome<'a, V>(
    c: &mut Cursor<'a>,
    kind: EndKind,
    value: impl FnOnce(&mut Cursor<'a>) -> Result<V, Corrupt>,
) -> Result<HelperOutcome<'a, V>, Corrupt> {
    Ok(match kind {
        EndKind::Returned => HelperOutcome::Returned(value(c)?),
        EndKind::Failed => HelperOutcome::Failed(causes(c)?),
        EndKind::Cancelled => HelperOutcome::Cancelled(causes(c)?),
        EndKind::Deadlock => HelperOutcome::Deadlock(c.varint()?),
    })
}

fn read_arrival<'a>(c: &mut Cursor<'a>) -> Result<Arrival<'a>, Corrupt> {
    Ok(match c.u8()? {
        0 => Arrival::Item(c.varint()?, read_value(c)?),
        1 => Arrival::Close(c.varint()?),
        2 => Arrival::SealAnswer(c.varint()?),
        3 => Arrival::Settlement(
            c.varint()?,
            match c.u8()? {
                0 => Settlement::Accepted,
                1 => Settlement::Closed(read_value(c)?),
                2 => Settlement::Withdrawn,
                _ => return Err(Corrupt),
            },
        ),
        4 => {
            let ordinal = c.varint()?;
            let kind = EndKind::read(c.u8()?)?;
            let outcome = outcome(c, kind, read_value)?;
            let residual = c.varint()?;
            let run_grants = c.varint()?;
            let survivors = (0..c.varint()?)
                .map(|_| Survivor::read(c))
                .collect::<Result<_, Corrupt>>()?;
            Arrival::HelperEnd(ordinal, outcome, residual, run_grants, survivors)
        }
        5 => Arrival::SharedReady(c.varint()?),
        6 => Arrival::LastRelease(c.u32()?, c.varint()?, c.u64()?, c.u64()?),
        7 => Arrival::SharedRelease(c.u32()?, c.varint()?),
        8 => Arrival::Cancel,
        9 => Arrival::Refund(credit(c)?),
        10 => Arrival::SharedTaken(
            c.varint()?,
            c.varint()?,
            match c.u8()? {
                0 => match c.bytes()? {
                    [] => return Err(Corrupt),
                    bytes => Taken::Bytes(bytes),
                },
                1 => Taken::Ended,
                2 => Taken::Failed(c.u32()?),
                _ => return Err(Corrupt),
            },
        ),
        11 => Arrival::SharedSent(
            c.varint()?,
            c.varint()?,
            match c.u8()? {
                0 => Sent::Committed(c.varint()?),
                1 => Sent::Failed(c.u32()?),
                2 => Sent::Woke(c.varint()?),
                _ => return Err(Corrupt),
            },
        ),
        _ => return Err(Corrupt),
    })
}

fn decode<'a, T>(
    bytes: &'a [u8],
    read: impl FnOnce(&mut Cursor<'a>) -> Result<T, Corrupt>,
) -> Result<T, Corrupt> {
    let mut c = Cursor::new(bytes);
    let value = read(&mut c)?;
    if !c.done() {
        return Err(Corrupt);
    }
    Ok(value)
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TakeBody(Vec<u8>);

impl TakeBody {
    /// The body of a `TAKE` of `arrival`. A helper end's survivors are
    /// written in their wire order, whatever order they come in.
    pub fn encode(arrival: &Arrival<'_>) -> Self {
        let mut out = Vec::new();
        match arrival {
            Arrival::Item(ordinal, value) => {
                out.push(0);
                put_varint(&mut out, *ordinal);
                out.extend_from_slice(value.bytes());
            }
            Arrival::Close(ordinal) | Arrival::SealAnswer(ordinal) => {
                out.push(if matches!(arrival, Arrival::Close(_)) {
                    1
                } else {
                    2
                });
                put_varint(&mut out, *ordinal);
            }
            Arrival::Settlement(position, settlement) => {
                out.push(3);
                put_varint(&mut out, *position);
                match settlement {
                    Settlement::Accepted => out.push(0),
                    Settlement::Closed(value) => {
                        out.push(1);
                        out.extend_from_slice(value.bytes());
                    }
                    Settlement::Withdrawn => out.push(2),
                }
            }
            Arrival::HelperEnd(ordinal, outcome, residual, run_grants, survivors) => {
                out.push(4);
                put_varint(&mut out, *ordinal);
                out.push(outcome.kind().tag());
                outcome.put(&mut out, |v| v.bytes());
                put_varint(&mut out, *residual);
                put_varint(&mut out, *run_grants);
                let mut survivors = survivors.clone();
                survivors.sort_unstable();
                put_varint(&mut out, survivors.len() as u64);
                for survivor in &survivors {
                    survivor.put(&mut out);
                }
            }
            Arrival::LastRelease(stream, ordinal, header, unused) => {
                out.push(6);
                out.extend_from_slice(&stream.to_le_bytes());
                put_varint(&mut out, *ordinal);
                out.extend_from_slice(&header.to_le_bytes());
                out.extend_from_slice(&unused.to_le_bytes());
            }
            Arrival::SharedRelease(stream, ordinal) => {
                out.push(7);
                out.extend_from_slice(&stream.to_le_bytes());
                put_varint(&mut out, *ordinal);
            }
            Arrival::SharedReady(set) => {
                out.push(5);
                put_varint(&mut out, *set);
            }
            Arrival::SharedTaken(set, key, taken) => {
                out.push(10);
                put_varint(&mut out, *set);
                put_varint(&mut out, *key);
                match taken {
                    Taken::Bytes(bytes) => {
                        out.push(0);
                        put_varint(&mut out, bytes.len() as u64);
                        out.extend_from_slice(bytes);
                    }
                    Taken::Ended => out.push(1),
                    Taken::Failed(errno) => {
                        out.push(2);
                        out.extend_from_slice(&errno.to_le_bytes());
                    }
                }
            }
            Arrival::SharedSent(set, key, sent) => {
                out.push(11);
                put_varint(&mut out, *set);
                put_varint(&mut out, *key);
                match sent {
                    Sent::Committed(n) => {
                        out.push(0);
                        put_varint(&mut out, *n);
                    }
                    Sent::Failed(errno) => {
                        out.push(1);
                        out.extend_from_slice(&errno.to_le_bytes());
                    }
                    Sent::Woke(n) => {
                        out.push(2);
                        put_varint(&mut out, *n);
                    }
                }
            }
            Arrival::Cancel => out.push(8),
            Arrival::Refund(credit) => {
                out.push(9);
                out.push(u8::from(credit.counted));
                put_varint(&mut out, credit.limit);
                out.extend_from_slice(&credit.amount.to_le_bytes());
            }
        }
        Self(out)
    }

    pub fn arrival(&self) -> Arrival<'_> {
        decode(&self.0, read_arrival).ok().expect("a checked TAKE")
    }

    pub fn decode(bytes: Vec<u8>) -> Result<Self, Corrupt> {
        decode(&bytes, read_arrival)?;
        Ok(Self(bytes))
    }

    pub(super) fn settlement(&self) -> Option<u64> {
        let mut c = Cursor::new(&self.0);
        (c.u8().ok()? == 3).then(|| c.varint().expect("a checked settlement"))
    }

    pub fn bytes(&self) -> &[u8] {
        &self.0
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HelperEnding {
    kind: EndKind,
    /// The outcome, then the unused step grant and the unit's charge, each
    /// as a varint.
    body: Vec<u8>,
}

impl HelperEnding {
    /// The `END` of a helper whose outcome is `outcome`, whose step grant
    /// has `residual` unused (MEM-30; 0 for an unbounded helper) and whose
    /// limit holds `charge` bytes before its owner takes its survivors over.
    pub fn encode(
        outcome: &HelperOutcome<'_, CanonicalValue<'_>>,
        residual: u64,
        charge: u64,
    ) -> Self {
        let mut body = Vec::new();
        outcome.put(&mut body, |v| v.bytes());
        put_varint(&mut body, residual);
        put_varint(&mut body, charge);
        Self {
            kind: outcome.kind(),
            body,
        }
    }

    pub fn decode(kind: EndKind, body: Vec<u8>) -> Result<Self, Corrupt> {
        decode(&body, |c| {
            let outcome = outcome(c, kind, read_canonical_value)?;
            c.varint()?;
            c.varint()?;
            Ok(outcome)
        })?;
        Ok(Self { kind, body })
    }

    /// The helper's unused step grant.
    pub fn residual(&self) -> u64 {
        self.accounts().0
    }

    /// The bytes the helper's limit held at its end, before its owner took
    /// its survivors over.
    pub fn charge(&self) -> u64 {
        self.accounts().1
    }

    fn accounts(&self) -> (u64, u64) {
        decode(&self.body, |c| {
            outcome(c, self.kind, read_canonical_value)?;
            Ok((c.varint()?, c.varint()?))
        })
        .ok()
        .expect("a checked helper END")
    }

    pub fn kind(&self) -> EndKind {
        self.kind
    }

    pub fn body(&self) -> &[u8] {
        &self.body
    }

    pub fn outcome(&self) -> HelperOutcome<'_, CanonicalValue<'_>> {
        decode(&self.body, |c| {
            let outcome = outcome(c, self.kind, read_canonical_value)?;
            c.varint()?;
            c.varint()?;
            Ok(outcome)
        })
        .ok()
        .expect("a checked helper END")
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Entry {
    pub parent: u32,
    pub spawn: u64,
    body: Vec<u8>,
}

#[derive(Debug, Eq, PartialEq)]
pub struct EntryBody<'a> {
    pub descriptor: &'a [u8],
    pub n: u64,
    pub bound: Option<u64>,
    pub value: Value<'a>,
}

fn read_entry<'a>(c: &mut Cursor<'a>) -> Result<EntryBody<'a>, Corrupt> {
    let descriptor = c.bytes()?;
    if descriptor.first() != Some(&hirsel_core_ids::CODE_IDENTITY_VERSION) {
        return Err(Corrupt);
    }
    let n = c.u64()?;
    let bound = if tag(c, 1)? == 1 {
        Some(c.u64()?)
    } else {
        None
    };
    Ok(EntryBody {
        descriptor,
        n,
        bound,
        value: read_value(c)?,
    })
}

impl Entry {
    pub fn decode(parent: u32, spawn: u64, body: Vec<u8>) -> Result<Self, Corrupt> {
        decode(&body, read_entry)?;
        Ok(Self {
            parent,
            spawn,
            body,
        })
    }

    pub fn body(&self) -> EntryBody<'_> {
        decode(&self.body, read_entry)
            .ok()
            .expect("a checked helper entry")
    }

    pub fn encode(&self, out: &mut Vec<u8>) -> Vec<&[u8]> {
        out.extend_from_slice(&self.parent.to_le_bytes());
        out.extend_from_slice(&self.spawn.to_le_bytes());
        let mut rest = Vec::new();
        put_carrier(out, &self.body, &mut rest);
        rest
    }
}

pub(super) fn put_carrier<'a>(out: &mut Vec<u8>, body: &'a [u8], rest: &mut Vec<&'a [u8]>) {
    put_varint(out, body.len() as u64);
    put_payload(out, body, rest);
}

pub(super) fn carrier<'a>(c: &mut Cursor<'a>) -> Result<(usize, &'a [u8]), Corrupt> {
    let total = usize::try_from(c.varint()?).map_err(|_| Corrupt)?;
    let first = c.bytes()?;
    if first.is_empty() || first.len() > total.min(PAYLOAD_CHUNK) {
        return Err(Corrupt);
    }
    Ok((total, first))
}
