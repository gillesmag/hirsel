//! HC-6 link carriers. Every link end is two frame queues, one per direction. A Tier 0
//! link's two ends share their queues inside one process, met through a token the
//! launcher minted; a Tier 1 end pumps its queues over the socket the launcher passed,
//! one record per frame: inline through 4 KiB, one sealed `memfd` above.
use super::link::{Rights, Waiter};
use crate::host::link_rights;
use std::{
    collections::VecDeque,
    io::{self, IoSlice, Write},
    os::{
        fd::{AsFd, AsRawFd, OwnedFd},
        unix::net::UnixStream,
    },
    sync::{
        Arc, Condvar, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU8, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

/// The largest frame either tier carries; a longer Tier 1 record breaks the link.
pub(super) const FRAME_LIMIT: usize = 1 << 24;
/// Frames one direction holds before `send` parks.
const QUEUE_LIMIT: usize = 256;
const GONE: u8 = 3;
const BUSY: u8 = 10;
/// Half-close bitmask for op 229 (`PLACE_LINK_CLOSE`).
pub(super) const CLOSE_IN: u8 = 1;
pub(super) const CLOSE_OUT: u8 = 2;
pub(super) const CLOSE_BOTH: u8 = CLOSE_IN | CLOSE_OUT;

struct QueueState {
    frames: VecDeque<Vec<u8>>,
    closed: bool,
    /// The one task parked on an empty queue; it is woken, never handed a frame.
    waiter: Option<Waiter>,
    /// The one task parked on a full queue; it is woken, never takes ownership of the frame.
    send_waiter: Option<Waiter>,
}

pub(super) struct Queue {
    state: Mutex<QueueState>,
    ready: Condvar,
}

pub(super) enum Pushed {
    Queued,
    Closed,
    Parked(Vec<u8>),
    Busy,
}

pub(super) enum Taken {
    Frame(Vec<u8>),
    Closed,
    Parked,
    Busy,
}

impl Queue {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(QueueState {
                frames: VecDeque::new(),
                closed: false,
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

    /// Queue one frame toward the peer without parking: `Gone` once closed, `Busy` when full.
    #[cfg(feature = "unit-check")]
    pub(super) fn push(&self, frame: Vec<u8>) -> Result<(), u8> {
        let mut state = self.lock();
        if state.closed {
            return Err(GONE);
        }
        if state.frames.len() >= QUEUE_LIMIT {
            return Err(BUSY);
        }
        state.frames.push_back(frame);
        self.wake(&mut state);
        Ok(())
    }

    /// Queue one frame toward the peer, or park `waiter` when full until room opens or
    /// the queue closes. A second send while one is already parked answers `Busy`.
    pub(super) fn push_or_park(&self, frame: Vec<u8>, waiter: impl FnOnce() -> Waiter) -> Pushed {
        let mut state = self.lock();
        if state.closed {
            return Pushed::Closed;
        }
        if state.frames.len() < QUEUE_LIMIT {
            state.frames.push_back(frame);
            self.wake(&mut state);
            return Pushed::Queued;
        }
        if state.send_waiter.is_some() {
            return Pushed::Busy;
        }
        state.send_waiter = Some(waiter());
        Pushed::Parked(frame)
    }

    /// Take the oldest frame, or park `waiter` until one arrives. Frames queued before
    /// the close are still delivered.
    pub(super) fn take(&self, waiter: impl FnOnce() -> Waiter) -> Taken {
        let mut state = self.lock();
        if let Some(frame) = state.frames.pop_front() {
            self.wake_sender(&mut state);
            return Taken::Frame(frame);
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

    /// A pump thread's push: wait for room rather than refuse. False once closed.
    fn push_blocking(&self, frame: Vec<u8>) -> bool {
        let mut state = self.lock();
        loop {
            if state.closed {
                return false;
            }
            if state.frames.len() < QUEUE_LIMIT {
                state.frames.push_back(frame);
                self.wake(&mut state);
                return true;
            }
            state = self
                .ready
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// A pump thread's take: the next frame, or None once closed and drained.
    fn take_blocking(&self) -> Option<Vec<u8>> {
        let mut state = self.lock();
        loop {
            if let Some(frame) = state.frames.pop_front() {
                self.wake_sender(&mut state);
                return Some(frame);
            }
            if state.closed {
                return None;
            }
            state = self
                .ready
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }
}

/// One end of a link. Dropping it closes both directions, so the peer drains what was
/// sent and then hears `Gone`.
pub(super) struct Endpoint {
    pub(super) inbound: Arc<Queue>,
    pub(super) outbound: Arc<Queue>,
    /// Tier 1 control handle for non-blocking `SHUT_RD` on inbound half-close.
    socket: Option<UnixStream>,
    /// Bitmask of locally closed halves (`CLOSE_IN` | `CLOSE_OUT`).
    closed: AtomicU8,
}

impl Drop for Endpoint {
    fn drop(&mut self) {
        self.inbound.close();
        self.outbound.close();
        if let Some(socket) = &self.socket {
            let _ = socket.shutdown(std::net::Shutdown::Read);
        }
    }
}

impl Endpoint {
    fn new(inbound: Arc<Queue>, outbound: Arc<Queue>, socket: Option<UnixStream>) -> Self {
        Self {
            inbound,
            outbound,
            socket,
            closed: AtomicU8::new(0),
        }
    }

    fn closed() -> Self {
        let end = Self::new(Queue::new(), Queue::new(), None);
        end.inbound.close();
        end.outbound.close();
        end.closed.store(CLOSE_BOTH, Ordering::Release);
        end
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
/// first leaves the shared queues; the second takes them. A token left unclaimed past
/// `MAX_TIMEOUT_MS` is dropped and its waiting side hears `Gone`; a token whose offer was
/// already abandoned or that the same side claims twice gets a closed end immediately.
pub(super) fn meet(token: [u8; 16], opener: bool) -> Endpoint {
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
                side(opener, toward_opener, toward_holder)
            }
        },
        None => {
            let (toward_opener, toward_holder) = (Queue::new(), Queue::new());
            meetings.push(Meeting {
                token,
                state: MeetingState::Waiting {
                    opener,
                    toward_opener: toward_opener.clone(),
                    toward_holder: toward_holder.clone(),
                },
                at: now,
            });
            side(opener, toward_opener, toward_holder)
        }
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

fn side(opener: bool, toward_opener: Arc<Queue>, toward_holder: Arc<Queue>) -> Endpoint {
    if opener {
        Endpoint::new(toward_opener, toward_holder, None)
    } else {
        Endpoint::new(toward_holder, toward_opener, None)
    }
}

/// The end of a Tier 1 link over `socket`: one thread writes the outbound queue, one
/// reads into the inbound queue. A frame up to `INLINE_LIMIT` rides inline as
/// `u64 len ‖ frame`; a longer one rides as `u64 (len | SEALED)` with one sealed `memfd`
/// of exactly `len` bytes on its first byte, or inline where no sealed `memfd` can be
/// made. A clean half-close shuts down only its direction; a broken socket or invalid
/// record closes both directions.
pub(super) fn pump(socket: OwnedFd) -> Endpoint {
    let socket = UnixStream::from(socket);
    let Ok(reader) = socket.try_clone() else {
        return Endpoint::closed();
    };
    let Ok(control) = socket.try_clone() else {
        return Endpoint::closed();
    };
    let end = Endpoint::new(Queue::new(), Queue::new(), Some(control));
    let (inbound, outbound) = (end.inbound.clone(), end.outbound.clone());
    let said = end.outbound.clone();
    let wrote = std::thread::Builder::new()
        .name("hirsel-link-write".into())
        .spawn(move || {
            let mut socket = socket;
            while let Some(frame) = outbound.take_blocking() {
                if write_frame(&mut socket, &frame).is_err() {
                    break;
                }
            }
            outbound.close();
            let _ = socket.shutdown(std::net::Shutdown::Write);
        });
    if wrote.is_err() {
        return Endpoint::closed();
    }
    let read = std::thread::Builder::new()
        .name("hirsel-link-read".into())
        .spawn(move || {
            let mut reader = Rights {
                stream: reader,
                fds: Vec::new(),
            };
            let broken = loop {
                match read_frame(&mut reader) {
                    ReadFrame::Frame(frame) => {
                        if !inbound.push_blocking(frame) {
                            break false;
                        }
                    }
                    ReadFrame::Eof => break false,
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
    if read.is_err() {
        return Endpoint::closed();
    }
    end
}

/// Whether the peer has closed its socket entirely (both directions), as opposed to a
/// half-close (`SHUT_WR` on the peer or `SHUT_RD` locally).
fn peer_hung_up(stream: &UnixStream) -> bool {
    let mut pfd = libc::pollfd {
        fd: stream.as_raw_fd(),
        events: 0,
        revents: 0,
    };
    // SAFETY: `pfd` is a valid single-element array for the live fd.
    let rc = unsafe { libc::poll(&raw mut pfd, 1, 0) };
    rc > 0 && (pfd.revents & (libc::POLLHUP | libc::POLLERR)) != 0
}

enum ReadFrame {
    Frame(Vec<u8>),
    Eof,
    Broken,
}

/// The longest frame a Tier 1 record carries inline when a sealed `memfd` can be made.
pub(super) const INLINE_LIMIT: usize = 4096;
/// The record-header bit that says the frame rides in the record's sealed `memfd`.
pub(super) const SEALED: u64 = 1 << 63;

fn write_frame(socket: &mut UnixStream, frame: &[u8]) -> std::io::Result<()> {
    if frame.len() > INLINE_LIMIT
        && let Some(fd) = link_rights::sealed(frame)
    {
        let header = (frame.len() as u64 | SEALED).to_le_bytes();
        let n = link_rights::send_with_right(socket, &header, fd.as_fd())?;
        return socket.write_all(&header[n..]);
    }
    write_frame_parts(socket, &(frame.len() as u64).to_le_bytes(), frame)
}

pub(super) fn write_frame_parts(
    socket: &UnixStream,
    header: &[u8; 8],
    body: &[u8],
) -> io::Result<()> {
    write_frame_parts_with(header, body, |parts| link_rights::send(socket, parts, None))
}

pub(super) fn write_frame_parts_with(
    header: &[u8; 8],
    body: &[u8],
    mut send: impl FnMut(&[IoSlice<'_>]) -> io::Result<usize>,
) -> io::Result<()> {
    let mut parts = [IoSlice::new(header), IoSlice::new(body)];
    let mut remaining = parts.as_mut_slice();
    while !remaining.is_empty() {
        let written = send(remaining)?;
        if written == 0 {
            return Err(io::ErrorKind::WriteZero.into());
        }
        IoSlice::advance_slices(&mut remaining, written);
    }
    Ok(())
}

fn read_frame(reader: &mut Rights) -> ReadFrame {
    let mut word = [0; 8];
    let Some(first) = reader.receive(&mut word) else {
        return if reader.fds.is_empty() {
            ReadFrame::Eof
        } else {
            ReadFrame::Broken
        };
    };
    if first < word.len() && reader.read_exact(&mut word[first..]).is_none() {
        return ReadFrame::Broken;
    }
    let word = u64::from_le_bytes(word);
    let fd = reader.fds.pop();
    let Ok(len) = usize::try_from(word & !SEALED) else {
        return ReadFrame::Broken;
    };
    if len > FRAME_LIMIT {
        return ReadFrame::Broken;
    }
    if word & SEALED != 0 {
        return if len > INLINE_LIMIT {
            match fd.and_then(|fd| link_rights::unseal(fd, len)) {
                Some(frame) => ReadFrame::Frame(frame),
                None => ReadFrame::Broken,
            }
        } else {
            ReadFrame::Broken
        };
    }
    if fd.is_some() {
        return ReadFrame::Broken;
    }
    let mut frame = vec![0; len];
    if reader.read_exact(&mut frame).is_none() || !reader.fds.is_empty() {
        return ReadFrame::Broken;
    }
    ReadFrame::Frame(frame)
}
