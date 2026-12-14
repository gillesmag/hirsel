//! HC-6 link carriers. Every link end is two frame queues, one per direction. A Tier 0
//! link's two ends share their queues inside one process, met through a token the
//! launcher minted; a Tier 1 end pumps its queues over the socket the launcher passed,
//! one record per frame: inline through 4 KiB, one sealed `memfd` above.
//!
//! Each queue holds at most `room` frame bytes, counting a frame from the reservation
//! that admits it (before any copy) until its storage is freed: a taken frame keeps its
//! bytes until the receive has installed it, a write thread keeps an inline frame's bytes
//! until its record is written and a sealed frame's until the peer has taken its `memfd`,
//! and a read thread keeps a body's bytes, reserved before it takes the record, until the
//! body is queued. The opening or accepting task's limit pays [`carrier_room`] for an end
//! at bind; the end and its pump threads each hold that charge, and the last of them to
//! retire refunds it once.
mod record;

use super::link::{Rights, Waiter};
use hirsel_rt_kernel::funding::charge::ChargeCell;
pub(super) use record::{INLINE_LIMIT, SEALED, write_frame_parts, write_frame_parts_with};
use record::{
    RECEIPT_POLL_FIRST, RECEIPT_POLL_LAST, ReadFrame, Sent, peer_hung_up, read_frame, write_frame,
};
use std::{
    collections::VecDeque,
    os::{fd::OwnedFd, unix::net::UnixStream},
    sync::{
        Arc, Condvar, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU8, AtomicU64, Ordering},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

/// The largest frame either tier carries; a longer Tier 1 record breaks the link.
pub(super) const FRAME_LIMIT: usize = 1 << 24;
/// Frames one direction holds before `send` parks.
const QUEUE_LIMIT: usize = 256;
/// What the frame slots of an end's two queues occupy beyond their frame bytes.
pub(super) const SLOT_OVERHEAD: u64 = 2 * QUEUE_LIMIT as u64 * size_of::<Vec<u8>>() as u64;
const GONE: u8 = 3;
const BUSY: u8 = 10;
/// Half-close bitmask for op 229 (`PLACE_LINK_CLOSE`).
pub(super) const CLOSE_IN: u8 = 1;
pub(super) const CLOSE_OUT: u8 = 2;
pub(super) const CLOSE_BOTH: u8 = CLOSE_IN | CLOSE_OUT;

/// The bytes an end with `room` bytes a direction charges its owner's limit: both
/// directions' frame bytes and both queues' slots. None when it does not fit a u64.
pub(super) fn carrier_room(room: u64) -> Option<u64> {
    room.checked_mul(2)?.checked_add(SLOT_OVERHEAD)
}

/// An end's room a direction, and the charge its owner paid for it.
pub(super) struct Room {
    pub(super) bytes: u64,
    pub(super) paid: Option<Arc<ChargeCell>>,
}

impl Room {
    #[cfg(feature = "unit-check")]
    pub(super) fn unpaid(bytes: u64) -> Self {
        Self { bytes, paid: None }
    }
}

struct QueueState {
    frames: VecDeque<Vec<u8>>,
    /// Frame bytes admitted and not yet freed: queued, taken or staged.
    used: u64,
    room: u64,
    /// Slots reserved by a read thread for a body it is still reading.
    staged: usize,
    /// Slots of sealed frames written whose `memfd` the peer has not yet taken.
    sent: usize,
    closed: bool,
    /// The run's end stopped the pump: sealed frames written stop holding room.
    stopped: bool,
    /// The one task parked on an empty queue; it is woken, never handed a frame.
    waiter: Option<Waiter>,
    /// The one task parked on a full queue; it is woken, never takes ownership of the frame.
    send_waiter: Option<Waiter>,
}

impl QueueState {
    fn fits(&self, len: u64) -> bool {
        self.frames.len() + self.staged + self.sent < QUEUE_LIMIT && self.used + len <= self.room
    }
}

pub(super) struct Queue {
    state: Mutex<QueueState>,
    ready: Condvar,
}

pub(super) enum Pushed {
    Queued,
    Closed,
    Parked,
    Busy,
    TooLarge,
}

enum Next {
    Frame(Frame),
    Closed,
    Idle,
}

pub(super) enum Taken {
    Frame(Frame),
    Closed,
    Parked,
    Busy,
}

/// Admitted frame bytes in a queue's room; dropping it frees them and wakes a sender.
pub(super) struct Lease {
    queue: Option<Arc<Queue>>,
    len: u64,
    staged: bool,
}

impl Drop for Lease {
    fn drop(&mut self) {
        if let Some(queue) = self.queue.take() {
            queue.release(self.len, self.staged);
        }
    }
}

/// A frame taken from a queue. Its bytes stay in the queue's room until it drops.
pub(super) struct Frame {
    bytes: Vec<u8>,
    _lease: Lease,
}

impl Frame {
    pub(super) fn bytes(&self) -> &[u8] {
        &self.bytes
    }
}

impl Queue {
    fn new(room: u64) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(QueueState {
                frames: VecDeque::new(),
                used: 0,
                room,
                staged: 0,
                sent: 0,
                closed: false,
                stopped: false,
                waiter: None,
                send_waiter: None,
            }),
            ready: Condvar::new(),
        })
    }

    fn lock(&self) -> MutexGuard<'_, QueueState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn wake(&self, state: &mut QueueState) {
        if let Some(waiter) = state.waiter.take() {
            waiter.finish((0, Vec::new()));
        }
        self.ready.notify_all();
    }

    fn wake_sender(&self, state: &mut QueueState) {
        if let Some(waiter) = state.send_waiter.take() {
            waiter.finish((0, Vec::new()));
        }
        self.ready.notify_all();
    }

    fn release(&self, len: u64, staged: bool) {
        let mut state = self.lock();
        state.used -= len;
        if staged {
            state.staged -= 1;
        }
        self.wake_sender(&mut state);
    }

    /// Keep a written sealed frame's bytes and slot after its lease, until [`Self::release_sent`].
    fn hold_sent(&self, mut lease: Lease) -> u64 {
        lease.queue = None;
        self.lock().sent += 1;
        lease.len
    }

    fn release_sent(&self, len: u64, frames: usize) {
        let mut state = self.lock();
        state.used -= len;
        state.sent -= frames;
        self.wake_sender(&mut state);
    }

    fn lease(self: &Arc<Self>, len: u64) -> Lease {
        Lease {
            queue: Some(self.clone()),
            len,
            staged: false,
        }
    }

    /// The frame bytes this queue holds now: queued, taken or staged.
    #[cfg(feature = "unit-check")]
    pub(super) fn used(&self) -> u64 {
        self.lock().used
    }

    /// Lower the room to `room` once both ends of a Tier 0 link are known.
    fn narrow(&self, room: u64) {
        let mut state = self.lock();
        state.room = state.room.min(room);
    }

    /// Queue one frame toward the peer without parking: `Gone` once closed, `Busy` when full.
    #[cfg(feature = "unit-check")]
    pub(super) fn push(&self, frame: Vec<u8>) -> Result<(), u8> {
        let mut state = self.lock();
        if state.closed {
            return Err(GONE);
        }
        if !state.fits(frame.len() as u64) {
            return Err(BUSY);
        }
        state.used += frame.len() as u64;
        state.frames.push_back(frame);
        self.wake(&mut state);
        Ok(())
    }

    /// Copy one frame toward the peer once its bytes fit the room, or park `waiter`
    /// holding no copy until room opens or the queue closes. A frame longer than the
    /// whole room is `TooLarge`; a second send while one is already parked is `Busy`.
    pub(super) fn push_or_park(&self, frame: &[u8], waiter: impl FnOnce() -> Waiter) -> Pushed {
        let len = frame.len() as u64;
        let mut state = self.lock();
        if state.closed {
            return Pushed::Closed;
        }
        if len > state.room {
            return Pushed::TooLarge;
        }
        if state.fits(len) {
            state.used += len;
            state.frames.push_back(frame.to_vec());
            self.wake(&mut state);
            return Pushed::Queued;
        }
        if state.send_waiter.is_some() {
            return Pushed::Busy;
        }
        state.send_waiter = Some(waiter());
        Pushed::Parked
    }

    /// Take the oldest frame, or park `waiter` until one arrives. Frames queued before
    /// the close are still delivered.
    pub(super) fn take(self: &Arc<Self>, waiter: impl FnOnce() -> Waiter) -> Taken {
        let mut state = self.lock();
        if let Some(bytes) = state.frames.pop_front() {
            self.wake_sender(&mut state);
            drop(state);
            let lease = self.lease(bytes.len() as u64);
            return Taken::Frame(Frame {
                bytes,
                _lease: lease,
            });
        }
        if state.closed {
            return Taken::Closed;
        }
        if state.waiter.is_some() {
            return Taken::Busy;
        }
        state.waiter = Some(waiter());
        Taken::Parked
    }

    /// The task parked on `completion` stopped waiting to receive; its frames stay queued,
    /// and a task that parked after it keeps its place.
    pub(super) fn unpark(&self, completion: &Arc<super::Completion>) {
        let mut state = self.lock();
        if state
            .waiter
            .as_ref()
            .is_some_and(|w| Arc::ptr_eq(&w.completion, completion))
        {
            state.waiter = None;
        }
    }

    /// The task parked on `completion` stopped waiting to send; no frame is queued, and
    /// a task that parked after it keeps its place.
    pub(super) fn unpark_send(&self, completion: &Arc<super::Completion>) {
        let mut state = self.lock();
        if state
            .send_waiter
            .as_ref()
            .is_some_and(|w| Arc::ptr_eq(&w.completion, completion))
        {
            state.send_waiter = None;
        }
    }

    pub(super) fn close(&self) {
        let mut state = self.lock();
        state.closed = true;
        self.wake(&mut state);
        self.wake_sender(&mut state);
    }

    /// Close, and wake a write thread waiting for its peer to take sealed frames.
    fn stop(&self) {
        let mut state = self.lock();
        state.stopped = true;
        state.closed = true;
        self.wake(&mut state);
        self.wake_sender(&mut state);
    }

    /// Whether the pump was stopped, waiting up to `within` for it.
    fn stopped_within(&self, within: Duration) -> bool {
        let state = self.lock();
        if state.stopped {
            return true;
        }
        self.ready
            .wait_timeout(state, within)
            .unwrap_or_else(PoisonError::into_inner)
            .0
            .stopped
    }

    /// A read thread's reservation of `len` body bytes and one slot, before it reads the
    /// body: it waits for room rather than refuse. None once closed.
    fn stage_blocking(self: &Arc<Self>, len: u64) -> Option<Lease> {
        let mut state = self.lock();
        loop {
            if state.closed {
                return None;
            }
            if state.fits(len) {
                state.used += len;
                state.staged += 1;
                return Some(Lease {
                    queue: Some(self.clone()),
                    len,
                    staged: true,
                });
            }
            state = self
                .ready
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// Queue the body a staged lease reserved. False once closed; the lease then frees it.
    fn push_staged(&self, mut lease: Lease, frame: Vec<u8>) -> bool {
        let mut state = self.lock();
        if state.closed {
            return false;
        }
        state.staged -= 1;
        state.frames.push_back(frame);
        lease.queue = None;
        self.wake(&mut state);
        true
    }

    /// A write thread's take: the next frame, `Closed` once closed and drained, or `Idle`
    /// when `within` passes first.
    fn next(self: &Arc<Self>, within: Option<Duration>) -> Next {
        let until = within.map(|within| Instant::now() + within);
        let mut state = self.lock();
        loop {
            if let Some(bytes) = state.frames.pop_front() {
                self.wake_sender(&mut state);
                drop(state);
                let lease = self.lease(bytes.len() as u64);
                return Next::Frame(Frame {
                    bytes,
                    _lease: lease,
                });
            }
            if state.closed {
                return Next::Closed;
            }
            state = match until {
                None => self
                    .ready
                    .wait(state)
                    .unwrap_or_else(PoisonError::into_inner),
                Some(until) => {
                    let Some(left) = until.checked_duration_since(Instant::now()) else {
                        return Next::Idle;
                    };
                    self.ready
                        .wait_timeout(state, left)
                        .unwrap_or_else(PoisonError::into_inner)
                        .0
                }
            };
        }
    }
}

/// A Tier 1 end's two pump threads. The run's link service holds it from bind until the
/// threads exit, and stops and joins it when the run ends.
pub(super) struct Pump {
    threads: Vec<JoinHandle<()>>,
    control: Arc<UnixStream>,
    inbound: Arc<Queue>,
    outbound: Arc<Queue>,
}

impl Pump {
    /// Stop both threads without waiting on the peer: a write or read in progress fails
    /// and a thread waiting for room or frames wakes; queued frames are dropped.
    pub(super) fn stop(&self) {
        self.inbound.close();
        self.outbound.stop();
        let _ = self.control.shutdown(std::net::Shutdown::Both);
    }

    pub(super) fn finished(&self) -> bool {
        self.threads.iter().all(JoinHandle::is_finished)
    }

    pub(super) fn join(self) {
        for thread in self.threads {
            let _ = thread.join();
        }
    }
}

/// One end of a link. Dropping it closes both directions, so the peer drains what was
/// sent and then hears `Gone`.
pub(super) struct Endpoint {
    pub(super) inbound: Arc<Queue>,
    pub(super) outbound: Arc<Queue>,
    /// Tier 1 control handle for non-blocking `SHUT_RD` on inbound half-close.
    socket: Option<Arc<UnixStream>>,
    pump: Option<Pump>,
    /// The token of a Tier 0 end that reached [`MEETINGS`] first.
    token: Option<[u8; 16]>,
    /// Bitmask of locally closed halves (`CLOSE_IN` | `CLOSE_OUT`).
    closed: AtomicU8,
    _paid: Option<Arc<ChargeCell>>,
}

impl Drop for Endpoint {
    fn drop(&mut self) {
        self.inbound.close();
        self.outbound.close();
        if let Some(socket) = &self.socket {
            let _ = socket.shutdown(std::net::Shutdown::Read);
        }
        if let Some(token) = self.token {
            withdraw(token);
        }
    }
}

impl Endpoint {
    fn new(inbound: Arc<Queue>, outbound: Arc<Queue>, paid: Option<Arc<ChargeCell>>) -> Self {
        Self {
            inbound,
            outbound,
            socket: None,
            pump: None,
            token: None,
            closed: AtomicU8::new(0),
            _paid: paid,
        }
    }

    fn closed() -> Self {
        let end = Self::new(Queue::new(0), Queue::new(0), None);
        end.inbound.close();
        end.outbound.close();
        end.closed.store(CLOSE_BOTH, Ordering::Release);
        end
    }

    /// The pump threads, for the run's link service to stop and join.
    pub(super) fn take_pump(&mut self) -> Option<Pump> {
        self.pump.take()
    }

    pub(super) fn mark_closed(&self, mask: u8) -> bool {
        let prev = self.closed.fetch_or(mask & CLOSE_BOTH, Ordering::AcqRel);
        (prev | (mask & CLOSE_BOTH)) == CLOSE_BOTH
    }

    pub(super) fn is_closed(&self, bit: u8) -> bool {
        (self.closed.load(Ordering::Acquire) & bit) != 0
    }

    pub(super) fn apply_close(&self, mask: u8) {
        if mask & CLOSE_IN != 0 {
            self.inbound.close();
            if let Some(socket) = &self.socket {
                let _ = socket.shutdown(std::net::Shutdown::Read);
            }
        }
        if mask & CLOSE_OUT != 0 {
            self.outbound.close();
        }
    }
}

/// The state of a Tier 0 token waiting in [`MEETINGS`]: either one side arrived first and
/// left the shared queues, or an unclaimed offer was dropped before the peer arrived.
enum MeetingState {
    Waiting {
        opener: bool,
        toward_opener: Arc<Queue>,
        toward_holder: Arc<Queue>,
    },
    Abandoned,
}

/// A half-met or abandoned Tier 0 link and when it entered [`MEETINGS`].
struct Meeting {
    token: [u8; 16],
    state: MeetingState,
    at: Instant,
}

/// Tier 0 tokens one side has claimed or abandoned and the other has not, process-wide.
static MEETINGS: Mutex<Vec<Meeting>> = Mutex::new(Vec::new());

fn sweep_meetings(meetings: &mut Vec<Meeting>, now: Instant) {
    let limit = Duration::from_millis(u64::from(hirsel_core_ids::launch::exchange::MAX_TIMEOUT_MS));
    meetings.retain(|m| {
        let live = now.saturating_duration_since(m.at) < limit;
        if !live
            && let MeetingState::Waiting {
                toward_opener,
                toward_holder,
                ..
            } = &m.state
        {
            toward_opener.close();
            toward_holder.close();
        }
        live
    });
}

/// The end of the Tier 0 link `token` for the opener or the holder. Whichever side comes
/// first leaves the shared queues at its own room; the second narrows both to the lesser
/// room and takes them. A token left unclaimed past `MAX_TIMEOUT_MS` is dropped and its
/// waiting side hears `Gone`; a token whose offer was already abandoned or that the same
/// side claims twice gets a closed end immediately.
pub(super) fn meet(token: [u8; 16], opener: bool, room: Room) -> Endpoint {
    let now = Instant::now();
    let mut meetings = MEETINGS.lock().unwrap_or_else(PoisonError::into_inner);
    sweep_meetings(&mut meetings, now);
    let found = meetings.iter().position(|m| m.token == token);
    match found {
        Some(at) => match &meetings[at].state {
            MeetingState::Abandoned => {
                meetings.swap_remove(at);
                Endpoint::closed()
            }
            MeetingState::Waiting {
                opener: existing, ..
            } if *existing == opener => Endpoint::closed(),
            MeetingState::Waiting { .. } => {
                let MeetingState::Waiting {
                    toward_opener,
                    toward_holder,
                    ..
                } = meetings.swap_remove(at).state
                else {
                    return Endpoint::closed();
                };
                toward_opener.narrow(room.bytes);
                toward_holder.narrow(room.bytes);
                side(opener, toward_opener, toward_holder, room.paid)
            }
        },
        None => {
            let (toward_opener, toward_holder) = (Queue::new(room.bytes), Queue::new(room.bytes));
            meetings.push(Meeting {
                token,
                state: MeetingState::Waiting {
                    opener,
                    toward_opener: toward_opener.clone(),
                    toward_holder: toward_holder.clone(),
                },
                at: now,
            });
            let mut end = side(opener, toward_opener, toward_holder, room.paid);
            end.token = Some(token);
            end
        }
    }
}

/// The first end of Tier 0 link `token` retired: if the peer has not met it, the token
/// is abandoned with the frames that end sent, so they never outlive its charge.
fn withdraw(token: [u8; 16]) {
    let mut meetings = MEETINGS.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(meeting) = meetings
        .iter_mut()
        .find(|m| m.token == token && matches!(m.state, MeetingState::Waiting { .. }))
    {
        meeting.state = MeetingState::Abandoned;
    }
}

/// A Tier 0 offer (or cancelled open answer) was dropped before claiming `token`. If the
/// peer is already waiting in [`MEETINGS`], close both directions immediately so it hears
/// `Gone` without waiting for `MAX_TIMEOUT_MS`; otherwise record a tombstone so a peer
/// that calls [`meet`] later gets an immediately closed end.
pub(super) fn abandon(token: [u8; 16]) {
    let now = Instant::now();
    let waiting = {
        let mut meetings = MEETINGS.lock().unwrap_or_else(PoisonError::into_inner);
        sweep_meetings(&mut meetings, now);
        if let Some(at) = meetings.iter().position(|m| m.token == token) {
            match meetings.swap_remove(at).state {
                MeetingState::Waiting {
                    toward_opener,
                    toward_holder,
                    ..
                } => Some((toward_opener, toward_holder)),
                MeetingState::Abandoned => None,
            }
        } else {
            meetings.push(Meeting {
                token,
                state: MeetingState::Abandoned,
                at: now,
            });
            None
        }
    };
    if let Some((toward_opener, toward_holder)) = waiting {
        toward_opener.close();
        toward_holder.close();
    }
}

/// One `0c` flight of a split Hub pair (`split_hub_places`), from its issue until the
/// Hub's link settles it, and the Tier 1 carrier the pair's relay read for it, if any.
struct Relayed {
    pair: u64,
    id: u64,
    carrier: Option<(u64, OwnedFd)>,
}

/// Tier 1 carriers of split Hub pairs, process-wide beside [`MEETINGS`], keyed by pair
/// and flight id. A link registers each `0c` before it can be written and releases it at
/// its answer, cancel, cutoff or close; the relay parks a carrier only into a registered,
/// empty entry, before it forwards the answer's bytes.
static RELAYED: Mutex<Vec<Relayed>> = Mutex::new(Vec::new());
static RELAY_PAIRS: AtomicU64 = AtomicU64::new(1);

fn relayed() -> MutexGuard<'static, Vec<Relayed>> {
    RELAYED.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A fresh pair key: flight ids restart at 1 on every link.
pub(super) fn relay_pair() -> u64 {
    RELAY_PAIRS.fetch_add(1, Ordering::Relaxed)
}

/// The link on `pair` issued `0c` flight `id`.
pub(super) fn relay_expect(pair: u64, id: u64) {
    relayed().push(Relayed {
        pair,
        id,
        carrier: None,
    });
}

/// The relay read Tier 1 carrier `fd` for `registration` on answer `id`. It is parked
/// for the link's claim, or handed back to be closed when no flight waits for one.
pub(super) fn relay_park(pair: u64, id: u64, registration: u64, fd: OwnedFd) -> Option<OwnedFd> {
    let mut table = relayed();
    match table
        .iter_mut()
        .find(|r| r.pair == pair && r.id == id && r.carrier.is_none())
    {
        Some(entry) => {
            entry.carrier = Some((registration, fd));
            None
        }
        None => Some(fd),
    }
}

/// Settle flight `id` at its answer: its parked carrier and the registration it was
/// parked for.
pub(super) fn relay_claim(pair: u64, id: u64) -> Option<(u64, OwnedFd)> {
    let mut table = relayed();
    let at = table.iter().position(|r| r.pair == pair && r.id == id)?;
    table.swap_remove(at).carrier
}

/// Settle flight `id`, or every flight of `pair`, without an answer; their carriers close.
pub(super) fn relay_release(pair: u64, id: Option<u64>) {
    let mut dropped = Vec::new();
    relayed().retain_mut(|r| {
        let gone = r.pair == pair && id.is_none_or(|id| r.id == id);
        if gone {
            dropped.push(r.carrier.take());
        }
        !gone
    });
    drop(dropped);
}

fn side(
    opener: bool,
    toward_opener: Arc<Queue>,
    toward_holder: Arc<Queue>,
    paid: Option<Arc<ChargeCell>>,
) -> Endpoint {
    if opener {
        Endpoint::new(toward_opener, toward_holder, paid)
    } else {
        Endpoint::new(toward_holder, toward_opener, paid)
    }
}

/// The end of a Tier 1 link over `socket`: one thread writes the outbound queue, one
/// reads into the inbound queue. A frame up to `INLINE_LIMIT` rides inline as
/// `u64 len ‖ frame`; a longer one rides as `u64 (len | SEALED)` with one sealed `memfd`
/// of exactly `len` bytes on its first byte, or inline where no sealed `memfd` can be
/// made. The read thread peeks a record's header, waits for `len` bytes of inbound room
/// and only then takes the record, so a full queue backs up into the socket and a
/// sealed frame's `memfd` reaches it only once its room is reserved. The write thread
/// keeps a sealed frame's bytes in the outbound room until the peer has taken it, even
/// past a close of its direction, until the peer is gone or the run's end stops it. A record
/// longer than the room breaks the link. A clean half-close shuts down only its
/// direction; a broken socket or invalid record closes both directions.
pub(super) fn pump(socket: OwnedFd, room: Room) -> Endpoint {
    let socket = UnixStream::from(socket);
    let Ok(reader) = socket.try_clone() else {
        return Endpoint::closed();
    };
    let Ok(control) = socket.try_clone() else {
        return Endpoint::closed();
    };
    let control = Arc::new(control);
    let mut end = Endpoint::new(Queue::new(room.bytes), Queue::new(room.bytes), room.paid);
    end.socket = Some(control.clone());
    let (inbound, outbound) = (end.inbound.clone(), end.outbound.clone());
    let said = end.outbound.clone();
    let write_paid = end._paid.clone();
    let wrote = std::thread::Builder::new()
        .name("hirsel-link-write".into())
        .spawn(move || {
            let _paid = write_paid;
            let mut sent = Sent::new(outbound.clone());
            let mut idle = RECEIPT_POLL_FIRST;
            loop {
                sent.settle(&socket);
                let within = (!sent.frames.is_empty()).then_some(idle);
                match outbound.next(within) {
                    Next::Frame(frame) => {
                        idle = RECEIPT_POLL_FIRST;
                        if write_frame(&socket, frame, &mut sent).is_err() {
                            break;
                        }
                    }
                    Next::Idle => idle = (idle * 2).min(RECEIPT_POLL_LAST),
                    Next::Closed => break,
                }
            }
            outbound.close();
            let _ = socket.shutdown(std::net::Shutdown::Write);
            loop {
                sent.settle(&socket);
                if sent.frames.is_empty() || outbound.stopped_within(idle) {
                    break;
                }
                idle = (idle * 2).min(RECEIPT_POLL_LAST);
            }
        });
    let Ok(wrote) = wrote else {
        return Endpoint::closed();
    };
    let read_paid = end._paid.clone();
    let read = std::thread::Builder::new()
        .name("hirsel-link-read".into())
        .spawn(move || {
            let _paid = read_paid;
            let mut reader = Rights {
                stream: reader,
                fds: Vec::new(),
            };
            let broken = loop {
                match read_frame(&mut reader, &inbound) {
                    ReadFrame::Queued => {}
                    ReadFrame::Closed | ReadFrame::Eof => break false,
                    ReadFrame::Broken => break true,
                }
            };
            inbound.close();
            if broken || peer_hung_up(&reader.stream) {
                said.close();
                let _ = reader.stream.shutdown(std::net::Shutdown::Both);
            } else {
                let _ = reader.stream.shutdown(std::net::Shutdown::Read);
            }
        });
    let Ok(read) = read else {
        let pump = Pump {
            threads: vec![wrote],
            control,
            inbound: end.inbound.clone(),
            outbound: end.outbound.clone(),
        };
        pump.stop();
        pump.join();
        return Endpoint::closed();
    };
    end.pump = Some(Pump {
        threads: vec![wrote, read],
        control,
        inbound: end.inbound.clone(),
        outbound: end.outbound.clone(),
    });
    end
}
