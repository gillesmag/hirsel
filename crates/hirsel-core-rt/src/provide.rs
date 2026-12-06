//! Virtual clock, random and process cells (CAP-2, CAP-5). A dynamic grant admits each
//! cell through the ordinary provider path. Reads answer in `issue` without switching
//! tasks or allocating. Sleep, network deadlines, idle and stopped waits park on the cell
//! until clock advance, process trigger or scheduler quiescence. Cells never read host time.
//! Construction charges `charge::PROVIDE_CELL` to the current limit (MEM-24).
//! Ending that limit withdraws its cells.
mod calls;
mod cells;
mod fields;
use fields::field_bytes;
pub(crate) mod clock;
mod net;
mod next;
use next::next_step;
#[cfg(feature = "record")]
pub(crate) use next::record_dir_next;
pub(crate) mod payload;
mod quiet;
use calls::{Calls, PortCall, collect, settle};
use cells::{Cells, cell, live, provide_port};
#[cfg(feature = "record")]
pub(crate) use cells::{
    dir_crossable, dir_objects_of, live_clock, parked_dir_nexts, retire_dir_next, served_dir,
};
use hirsel_rt_kernel::{readiness, run_stop, tasks};
use quiet::{IDLE, SERVERS, register};
#[cfg(feature = "record")]
pub(crate) use wake::deliver_cancel;
use wake::{deliver, ready_all, ready_servers};
pub(crate) mod random;
mod replies;
mod transport;
pub use transport::*;
pub(crate) mod udp;
mod wake;
#[cfg(all(test, feature = "record"))]
pub(crate) use clock::next_call_id;
use clock::{ClockCell, IDLE_ARMED, call_until, deadline};
#[cfg(test)]
pub(crate) use clock::{
    first_channel_arm, hirsel_core_clock_advance_to, hirsel_core_clock_idle,
    hirsel_core_provide_clock,
};
use hirsel_core_ids::dir_port::DirOp;
use hirsel_core_layout::charge::PROVIDE_CELL;
use hirsel_core_net::{
    exec::{ExecRules, served as exec},
    random_stream::RandomStream,
};
use hirsel_rt_host::unix_net::{
    SERVED_DATAGRAM_RECV, SERVED_UNIX_LISTEN, UnixField, UnixHandle, UnixOperation, UnixReply,
    UnixRequest,
};
use hirsel_rt_host::{
    exec_runtime::{Call, ProcCall, SpawnCall},
    host_file,
    provider::*,
};
use hirsel_rt_kernel::provider::deadline::{DeadlineSite, Due, retire_deadline};
use hirsel_rt_kernel::{Context, cause, causes, cell::owns, provider::*};
use net::net_port;
use replies::{answer, unix_reply};
use std::{
    collections::{BTreeMap, BTreeSet},
    ptr,
    sync::{Mutex, MutexGuard, OnceLock},
};
enum Cell {
    Clock(Mutex<ClockCell>),
    Random(Mutex<RandomStream>),
    Process(Mutex<ProcessCell>),
    Port(Box<Mutex<Port>>),
}

#[derive(Default)]
struct ProcessCell {
    stopped: bool,
    waiters: Vec<u64>,
}

/// A served port (NOTES 15, 21): its calls by id, in issue order, each Queued
/// (not taken), Taken (the server holds its `Call`) or Settled.
#[derive(Default)]
struct Port {
    vocab: Vocab,
    root: u64,
    #[cfg(feature = "record")]
    mount: Option<crate::tape::dir_grants::Mount>,
    grants: BTreeSet<u64>,
    first_call: u64,
    derived_words: Vec<host_file::CellWords>,
    denials: hirsel_rt_host::net::Counts,
    /// Cleaning the `Served` end seals the port: every unsettled and later
    /// call completes as `sealed` answers.
    sealed: bool,
    /// Its limit ended (MEM-24), with the keys of split sockets the caller still
    /// holds whole: sealed, calls settled, all but a close failing with Bounds.
    withdrawn: Option<BTreeSet<u64>>,
    /// The outcome a sealed port gives: `Closed` for Dir and the streams.
    closed: Outcome,
    /// The order of calls and Released notices: a call's id is its stamp.
    next_id: u64,
    calls: Calls,
    /// `next` waits: the token and whether quiescence answered it `None`.
    servers: Vec<(u64, bool)>,
    /// The server's live objects by id (id 0 is the root Dir).
    handles: BTreeMap<u64, Handle>,
    /// The room admitted at construction and the bytes of it in use.
    room: u64,
    used: u64,
    /// A Net port's caller socket and listener keys (direction bits clear)
    /// and the server ids they name (NOTES 31).
    keys: BTreeMap<u64, u64>,
    udp_retired: BTreeMap<u64, hirsel_rt_host::udp_net::served::Retirement>,
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Vocab {
    #[default]
    Stream,
    Dir,
    Net,
    Exec,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Dir,
    File,
    Entries,
    Socket,
    Listener,
    UnixListener,
    Datagram,
    Udp,
    Proc,
    PipeRead,
    PipeWrite,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Live,
    /// An explicit close was issued: the caller's handle is gone.
    Closing,
    /// Dropped: `next` delivers `Released(id)` in stamp order (FAIL-13).
    Released(u64),
    /// A split socket half whose `Released` the server has taken.
    Gone,
}

#[derive(Clone, Copy)]
struct Handle {
    kind: Kind,
    /// The object's state, or a split socket's read half.
    state: State,
    /// A split socket's write half; None until `net.split`.
    write: Option<State>,
}

impl Handle {
    fn new(kind: Kind) -> Self {
        Self {
            kind,
            state: State::Live,
            write: None,
        }
    }
    /// Every part's notice has been taken: the record leaves the room.
    fn done(&self) -> bool {
        self.state == State::Gone && self.write.is_none_or(|w| w == State::Gone)
    }
}

/// A live handle record's share of the room, with its release notice.
const HANDLE_ROOM: u64 = 32;
/// NetOp variants in declaration order.
const NET_CONNECT: u64 = 0;
const NET_RESOLVE: u64 = 1;
const NET_LISTEN: u64 = 2;
const NET_ACCEPT: u64 = 3;
const NET_RECV: u64 = 4;
const NET_SEND: u64 = 5;
const NET_HANDSHAKE: u64 = 6;
const NET_SEND_SECRET: u64 = 7;
const NET_RELEASED: u64 = 8;
/// After the Unix variants (9 to 17).
const NET_READY: u64 = 18;
const NET_LOCAL_ADDR: u64 = 19;
const NET_PEER_ADDR: u64 = 20;
/// After the UDP variants (21 to 25): TLS-9's server handshake.
const NET_HELLO: u64 = 26;
const NET_SERVE: u64 = 27;
/// `accept_verified`'s server handshake: the client's name is staged.
const NET_VERIFY: u64 = 28;
/// `connect_presenting`'s client handshake: `Handshake`'s fields, then the
/// chain; the key is never sent (TLS-1).
const NET_PRESENT: u64 = 30;
/// DirReply and StreamReply variants as `Reply[Op]` tags; NetReply shares
/// Done, Failed and Count.
use hirsel_core_ids::dir_port::reply::{
    COUNT as R_COUNT, DIR as R_DIR, DONE as R_DONE, ENTRIES as R_ENTRIES, FAILED as R_FAILED,
    FILE as R_FILE, LOCKED as R_LOCKED, STAT as R_STAT, WRITE_FAILED as R_WRITE_FAILED,
};
/// NetReply's own variants after the shared Done, Failed and Count.
const R_SOCKET: u64 = 9;
const R_LISTENER: u64 = 10;
const R_SECURED: u64 = 11;
const R_UNIX_SOCKET: u64 = 12;
const R_UNIX_LISTENING: u64 = 13;
const R_DATAGRAM: u64 = 14;
const R_PACKET: u64 = 15;
const R_ADDRESS: u64 = 16;
/// After UdpSockets (17) and UdpPackets (18).
const R_ACCEPTED: u64 = 19;

/// A port caller's socket and listener keys: the registry's generation-0
/// band with bit 33 set, so they never meet a registry key (generation 1 and
/// up) or a model key (small and sequential). Allocated once per run (NOTES 31).
const PORT_KEYS: u64 = 1 << 33;

enum Queued {
    Call(u64),
    /// A handle's notice: its id, and whether it is a split socket's write half.
    Released(u64, bool),
}

/// The words of a Released notice for `id`'s `part` (Whole 0, Read 1, Write 2).
fn notice(vocab: Vocab, id: u64, part: u64) -> [u64; 11] {
    let mut words = [0; 11];
    match vocab {
        Vocab::Net => words[..3].copy_from_slice(&[NET_RELEASED, id, part]),
        Vocab::Exec => words[..3].copy_from_slice(&[exec::RELEASED, id, part]),
        _ => words[..2].copy_from_slice(&[DirOp::Released.word(), id]),
    }
    words
}

fn is_notice(vocab: Vocab, op: u64) -> bool {
    match vocab {
        Vocab::Stream => false,
        Vocab::Dir => op == DirOp::Released.word(),
        Vocab::Net => op == NET_RELEASED,
        Vocab::Exec => op == exec::RELEASED,
    }
}

impl Port {
    fn closed_for(&self, op: u64) -> Outcome {
        if self.vocab == Vocab::Exec && exec::exec_error_op(op) {
            hirsel_rt_host::exec_runtime::failure(4, 0)
        } else {
            self.closed
        }
    }
    fn close_call(&mut self, id: u64) -> Option<u64> {
        let op = self.calls.get(&id)?.words[0];
        self.settle(id, self.closed_for(op))
    }
    fn issue_key(&mut self, id: u64, seq: u64) -> u64 {
        let key = PORT_KEYS | (seq << 2);
        self.keys.insert(key, id);
        key
    }
    fn free_staged(&mut self, id: u64) {
        if let Some(call) = self.calls.get_mut(&id) {
            self.used -= call.staged.len() as u64 + udp::packet_charge(call.staged_packets.len());
            call.staged = Vec::new();
            call.staged_packets = Vec::new();
        }
    }
    /// A Close call ends: a server that took it knows the file is gone; one
    /// that never saw it learns by `Released`.
    fn closed_call(&mut self, id: u64) {
        let Some(call) = self.calls.get(&id) else {
            return;
        };
        if self.vocab != Vocab::Dir || call.words[0] != DirOp::Close.word() {
            return;
        }
        let (taken, file) = (call.taken, call.words[1]);
        let key = call.source_handle;
        self.keys.remove(&key);
        if taken {
            if self.handles.remove(&file).is_some() {
                self.used -= HANDLE_ROOM;
            }
        } else if let Some(h) = self.handles.get_mut(&file) {
            h.state = State::Released(self.next_id);
            self.next_id += 1;
        }
    }
    /// Settle an unsettled call; returns its caller's token to ready.
    fn settle(&mut self, id: u64, outcome: Outcome) -> Option<u64> {
        let call = self.calls.get_mut(&id)?;
        if call.answer.is_some() || call.finished {
            return None;
        }
        call.answer = Some(outcome);
        let token = call.token;
        self.free_staged(id);
        self.closed_call(id);
        Some(token)
    }
    /// Forget a call once neither its caller nor a `Call` refers to it.
    fn prune(&mut self, id: u64) {
        if self.calls.get(&id).is_some_and(|c| c.finished && !c.held) {
            self.free_staged(id);
            self.calls.remove(&id);
        }
    }
    fn by_token(&self, token: u64) -> Option<u64> {
        self.calls
            .iter()
            .find(|(_, c)| c.token == token && c.token != 0 && !c.finished)
            .map(|(&id, _)| id)
    }
    /// The oldest queued call or Released notice.
    fn queued(&self) -> Option<Queued> {
        let call = self
            .calls
            .iter()
            .find(|(_, c)| !c.taken && !c.finished && c.answer.is_none())
            .map(|(&id, _)| id);
        let released = self
            .handles
            .iter()
            .flat_map(|(&h, r)| {
                let read = match r.state {
                    State::Released(at) => Some((at, h, false)),
                    _ => None,
                };
                let write = match r.write {
                    Some(State::Released(at)) => Some((at, h, true)),
                    _ => None,
                };
                read.into_iter().chain(write)
            })
            .min();
        match (call, released) {
            (Some(c), Some((at, h, w))) if at < c => Some(Queued::Released(h, w)),
            (Some(c), _) => Some(Queued::Call(c)),
            (None, Some((_, h, w))) => Some(Queued::Released(h, w)),
            (None, None) => None,
        }
    }
    fn live(&self, handle: u64, kind: Kind) -> bool {
        self.handles
            .get(&handle)
            .is_some_and(|h| h.kind == kind && h.state == State::Live)
    }
    /// A Net caller's socket or listener: its server id, when the key's part
    /// (whole, read or write half) is live and of the operation's kind.
    fn socket(&self, key: u64, kind: Kind) -> Option<u64> {
        let id = *self.keys.get(&(key & !3))?;
        let h = self.handles.get(&id)?;
        let state = match key & 3 {
            0 if h.write.is_none() => h.state,
            1 if h.write.is_some() || kind == Kind::PipeRead => h.state,
            2 if kind == Kind::PipeWrite => h.state,
            2 => h.write?,
            _ => return None,
        };
        (h.kind == kind && state == State::Live).then_some(id)
    }
    /// The call's words for a caller's request, or None when its handle is
    /// not one of this port's live objects of the operation's kind.
    fn words(&self, request: &Request) -> Option<[u64; 11]> {
        match self.vocab {
            Vocab::Net => return self.net_words(request),
            Vocab::Exec => return self.exec_words(request),
            _ => {}
        }
        let h = if request.handle == self.root {
            0
        } else {
            *self.keys.get(&request.handle)?
        };
        let b = request.buffer;
        let spare = (b.capacity.saturating_sub(b.len)) as u64;
        let path = request.path_len as u64;
        let op = DirOp::from_host(request.operation)?;
        use DirOp::*;
        let (kind, fields) = match op {
            Open => (Kind::Dir, [h, path, request.mode as u64]),
            OpenDir | Stat | Mkdir | Remove | RemoveTree | Entries => (Kind::Dir, [h, path, 0]),
            Mkdtemp | Mkstemp => (Kind::Dir, [h, b.len as u64, spare]),
            Rename | RenameDir => {
                let split = rename_split(request) as u64;
                (Kind::Dir, [h, split, path.saturating_sub(split + 1)])
            }
            SyncDir | ZeroExtension | DirWindowsBacked => (Kind::Dir, [h, 0, 0]),
            Read => (Kind::File, [h, spare, 0]),
            ReadAt => (Kind::File, [h, unsafe { request.offset() }, spare]),
            Write => (Kind::File, [h, b.len as u64, 0]),
            WriteAt => (Kind::File, [h, unsafe { request.offset() }, b.len as u64]),
            // SAFETY: ZERO_AT pins both words for the lifetime of the call.
            ZeroAt => (Kind::File, unsafe {
                [h, request.offset(), request.zero_len()]
            }),
            StatFile | Sync | TryLock | TryLockShared | Unlock | Close => (Kind::File, [h, 0, 0]),
            NextEntries => (Kind::Entries, [h, spare, 0]),
            // A notice is queued at a drop, never issued by a caller.
            Released => return None,
        };
        let [f1, f2, f3] = fields;
        self.live(h, kind)
            .then_some([op.word(), f1, f2, f3, 0, 0, 0, 0, 0, 0, 0])
    }
}

/// Rename's combined path is `from`, NUL, `to` (host_ops.rs).
fn rename_split(request: &Request) -> usize {
    // SAFETY: the caller's adapter keeps its combined path across `drive`.
    let path = unsafe { request_bytes(request.path, request.path_len) };
    path.iter().position(|&b| b == 0).unwrap_or(path.len())
}

unsafe fn request_bytes<'a>(data: *const u8, len: usize) -> &'a [u8] {
    if len == 0 {
        &[]
    } else {
        // SAFETY: the caller pins its request views while the call is unsettled.
        unsafe { std::slice::from_raw_parts(data, len) }
    }
}

/// The spare capacity a call offers for reply bytes.
fn call_room(vocab: Vocab, words: &[u64; 11]) -> u64 {
    if vocab == Vocab::Dir {
        return dir_room(words);
    }
    match (vocab, words[0]) {
        (Vocab::Exec, exec::RECV) => words[2].min(words[3]),
        (Vocab::Net, NET_RECV | NET_RESOLVE | NET_HELLO | SERVED_DATAGRAM_RECV) => words[2],
        (Vocab::Net, udp::RECV | udp::TRY_RECV) => words[2],
        (Vocab::Net, NET_VERIFY) => words[5],
        _ => 0,
    }
}

pub(crate) fn dir_room(words: &[u64]) -> u64 {
    match DirOp::from_word(words[0]) {
        Some(DirOp::Read | DirOp::NextEntries) => words[2],
        Some(DirOp::Mkdtemp | DirOp::ReadAt | DirOp::Mkstemp) => words[3],
        _ => 0,
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

const PROVIDER: Provider = Provider {
    state: ptr::null_mut(),
    wait,
    issue,
    resume,
    abort,
    deliver,
};

fn park() -> Wait {
    Wait {
        kind: WAIT_PARK,
        deadline_ns: 0,
    }
}

/// W: a deadline that is reached, a woken idle wait and a stopped process are
/// ready; any other wait registers its token and parks on the cell.
unsafe extern "C" fn wait(state: *mut u8, request: *mut Request, token: u64) -> Wait {
    // SAFETY: the scheduler passes this cell's pinned state and request.
    let (cell, request) = unsafe { (cell(state), &*request) };
    match (cell, request.operation) {
        (Cell::Clock(clock), SLEEP_UNTIL) => {
            let at = deadline(request);
            let mut clock = lock(clock);
            if at <= clock.mono || !live(state, request.handle) {
                return Wait::default();
            }
            if !clock.timers.iter().any(|&(_, _, t)| t == token) {
                let registration = clock.next_registration();
                clock.timers.push((at, registration, token));
            }
            park()
        }
        (Cell::Clock(clock), SLEEP_UNTIL_WALL) => {
            let at = deadline(request);
            let mut clock = lock(clock);
            if at <= clock.wall || !live(state, request.handle) {
                return Wait::default();
            }
            if !clock.wall_timers.iter().any(|&(_, t)| t == token) {
                clock.wall_timers.push((at, token));
            }
            park()
        }
        (Cell::Clock(c), CLOCK_IDLE) => {
            let mut clock = lock(c);
            if !live(state, request.handle) {
                return Wait::default();
            }
            if let Some(i) = clock.idle.iter().position(|&(t, _, _)| t == token) {
                if clock.idle[i].1 {
                    clock.idle.remove(i);
                    return Wait::default();
                }
            } else {
                clock.idle.push((token, false, request.mode == IDLE_ARMED));
                register(&IDLE, token, state);
            }
            park()
        }
        (Cell::Process(process), STOPPED) => {
            let mut process = lock(process);
            if process.stopped || !live(state, request.handle) {
                return Wait::default();
            }
            if !process.waiters.contains(&token) {
                process.waiters.push(token);
            }
            park()
        }
        // Port operations wait in I: a caller's issue queues its call, and
        // `next` parks in issue until a call is queued or the run quiesces.
        _ => Wait::default(),
    }
}

fn pending() -> Step {
    Step {
        kind: STEP_PENDING,
        ..Step::default()
    }
}

/// NetError TimedOut (tag 6).
const TIMED_OUT: Outcome = Outcome {
    value: 0,
    error: IoError { tag: 6, code: 0 },
    written: 0,
    status: 0,
    kind: 0,
};

fn timed_out(operation: u8) -> Outcome {
    if operation == EXEC_WAIT {
        hirsel_rt_host::exec_runtime::failure(2, 0)
    } else {
        TIMED_OUT
    }
}

fn done(outcome: Outcome) -> Step {
    Step {
        outcome,
        ..Step::default()
    }
}

/// I: every cell operation finishes here.
unsafe extern "C" fn issue(state: *mut u8, request: *mut Request, token: u64) -> Step {
    // SAFETY: as `wait`; RANDOM's buffer owns its spare capacity.
    let (cell, request) = unsafe { (cell(state), &mut *request) };
    let mut outcome = Outcome::default();
    let handle = request.handle;
    match (cell, request.operation) {
        (Cell::Clock(clock), MONO_NS | BOOT_NS | WALL_MS | CLOCK_IDLE) => {
            // A withdrawn cell's reads fail under the lock its withdrawal holds.
            let clock = lock(clock);
            if !live(state, handle) {
                return done(WITHDRAWN);
            }
            match request.operation {
                MONO_NS => outcome.value = clock.mono,
                BOOT_NS => outcome.value = clock.boot,
                WALL_MS => outcome.value = clock.wall,
                // The earliest deadline a task still waits on, if any.
                _ => {
                    if let Some(at) = clock.next_deadline() {
                        outcome.value = at;
                        outcome.written = 1;
                    }
                }
            }
        }
        (Cell::Random(random), RANDOM) => {
            let mut random = lock(random);
            if !live(state, handle) {
                return done(WITHDRAWN);
            }
            // SAFETY: the request pins its exclusively writable spare.
            outcome = unsafe { random::draw_request(&mut random, &mut request.buffer) };
        }
        // A sleep or stop wait that ended because its cell was withdrawn. A
        // dropped hand's close never fails.
        (Cell::Clock(clock), SLEEP_UNTIL | SLEEP_UNTIL_WALL) => {
            let _held = lock(clock);
            if !live(state, handle) {
                return done(WITHDRAWN);
            }
        }
        (Cell::Process(process), STOPPED) => {
            let _held = lock(process);
            if !live(state, handle) {
                return done(WITHDRAWN);
            }
        }
        (Cell::Port(port), PORT_NEXT) => return next_step(state, port, request.handle, token),
        (Cell::Port(port), RELEASE | CLOSE)
            if request.operation == RELEASE || lock(port).vocab == Vocab::Exec =>
        {
            // A dropped derived handle (FAIL-13): mark it, allocating nothing;
            // `next` delivers the notice. A sealed port's server never asks.
            let mut p = lock(port);
            let stamp = p.next_id;
            let id = p.keys.remove(&request.handle);
            let live = match id.and_then(|id| p.handles.get_mut(&id)) {
                Some(h) if h.state == State::Live => {
                    h.state = State::Released(stamp);
                    true
                }
                _ => false,
            };
            if live {
                p.next_id += 1;
                ready_servers(p);
            }
        }
        (Cell::Port(port), operation) if operation != CLOSE_CALL && operation != CLOSE_SERVED => {
            // SAFETY: a caller's operation pins its request through delivery.
            let until = unsafe { call_until(lock(port).vocab, request) };
            let passed = unsafe {
                DeadlineSite::Served {
                    operation,
                    resume: false,
                }
                .query(until, token)
            } == Due::Passed;
            let mut p = lock(port);
            if p.withdrawn.is_some() || p.stale(request) {
                drop(p);
                unsafe { retire_deadline(until, token) };
                return done(if operation == CLOSE {
                    Outcome::default()
                } else {
                    WITHDRAWN
                });
            }
            let words = match p.vocab {
                Vocab::Stream => {
                    let mut w = [0; 11];
                    w[1] = request.buffer.len as u64;
                    Some(w)
                }
                Vocab::Dir | Vocab::Net | Vocab::Exec => p.words(request),
            };
            if p.sealed {
                outcome = match request.operation {
                    EXEC_SPAWN | EXEC_WAIT | EXEC_SIGNAL | EXEC_RESIZE => {
                        hirsel_rt_host::exec_runtime::failure(4, 0)
                    }
                    _ => p.closed,
                };
            } else if words.is_some() && passed {
                // A deadline already reached times out before queueing.
                outcome = timed_out(request.operation);
            } else if let Some(words) = words {
                // Scalars are copied now; the bytes stay the caller's until
                // `payload` copies them out of an unsettled call (NOTES 15).
                if p.vocab == Vocab::Dir && words[0] == DirOp::Close.word() {
                    if let Some(h) = p.handles.get_mut(&words[1]) {
                        h.state = State::Closing;
                    }
                }
                let id = p.next_id;
                p.next_id += 1;
                let secret = if p.vocab == Vocab::Net && words[0] == NET_SEND_SECRET {
                    // SAFETY: SEND_SECRET pins its SendRequest in `path`.
                    unsafe {
                        (*request
                            .path
                            .cast_mut()
                            .cast::<hirsel_rt_host::secret::SendRequest>())
                        .narrowed
                        .take()
                    }
                } else {
                    None
                };
                p.calls.insert(
                    id,
                    PortCall {
                        token,
                        request: &raw mut *request,
                        source_handle: handle,
                        words,
                        taken: false,
                        held: false,
                        answer: None,
                        finished: false,
                        staged: Vec::new(),
                        staged_packets: Vec::new(),
                        secret,
                    },
                );
                ready_servers(p);
                // SAFETY: as above.
                return unsafe { clock::await_call(port, request, token, false) };
            } else {
                // Not this port's live object of the operation's kind: Denied
                // (IoError tag 2, NetError tag 1).
                let tag = if matches!(p.vocab, Vocab::Net | Vocab::Exec) {
                    1
                } else {
                    2
                };
                outcome.error = IoError { tag, code: 0 };
            }
            drop(p);
            // The deadline check can arm the clock even if no call was queued.
            // SAFETY: the request still pins the clock.
            unsafe { retire_deadline(until, token) };
        }
        (Cell::Port(port), CLOSE_CALL) => {
            let id = request.handle;
            #[cfg(feature = "record")]
            let recorded =
                crate::tape::dir_calls::recorded(&unsafe { cells::slot(state) }.provider, id);
            let mut p = lock(port);
            if let Some(call) = p.calls.get_mut(&id) {
                call.held = false;
            }
            let token = p.close_call(id);
            p.prune(id);
            drop(p);
            ready_all(token);
            #[cfg(feature = "record")]
            if let Some(call) = recorded {
                use hirsel_tape_format::{Args, CallAction, CallResult};
                call.observe(
                    CallAction::Drop,
                    Args::Literal(vec![]),
                    CallResult::Success(0),
                );
            }
        }
        (Cell::Port(port), CLOSE_SERVED) => {
            let mut p = lock(port);
            if p.root != handle {
                return done(Outcome::default());
            }
            p.sealed = true;
            let ids: Vec<u64> = p.calls.keys().copied().collect();
            let tokens: Vec<u64> = ids.into_iter().filter_map(|id| p.close_call(id)).collect();
            let retired = std::mem::take(&mut p.udp_retired);
            for id in retired.keys() {
                p.handles.remove(id);
                p.used -= HANDLE_ROOM;
            }
            drop(p);
            drop(retired);
            ready_all(tokens);
        }
        _ => {}
    }
    done(outcome)
}

/// R: a caller collects its answer; a readied `next` looks again.
unsafe extern "C" fn resume(state: *mut u8, request: *mut Request, token: u64) -> Step {
    // SAFETY: as `wait`.
    let (cell, request) = unsafe { (cell(state), &*request) };
    match (cell, request.operation) {
        (Cell::Port(port), PORT_NEXT) => next_step(state, port, request.handle, token),
        // SAFETY: the caller's request is pinned through delivery.
        (Cell::Port(port), _) => match unsafe { collect(port, request, token, None) } {
            Some(outcome) => done(outcome),
            // SAFETY: the caller's request stays pinned while it waits.
            None => unsafe { clock::await_call(port, request, token, true) },
        },
        _ => Step::default(),
    }
}

/// A: an answered call keeps its answer (the reply committed first); an
/// unanswered one ends timed out at its deadline and cancelled otherwise, and
/// a `next` ends cancelled.
unsafe extern "C" fn abort(
    state: *mut u8,
    request: *mut Request,
    token: u64,
    reason: u8,
) -> Outcome {
    // SAFETY: as `wait`.
    let (cell, request) = unsafe { (cell(state), &*request) };
    let cancelled = Outcome {
        status: 1,
        ..Outcome::default()
    };
    match (cell, request.operation) {
        (Cell::Port(port), PORT_NEXT) => {
            lock(port).servers.retain(|&(t, _)| t != token);
            lock(&SERVERS).remove(&token);
            cancelled
        }
        (Cell::Port(port), _) => {
            // A host deadline that fired times the call out (NOTES 35).
            let end = if reason == ABORT_DEADLINE {
                timed_out(request.operation)
            } else {
                match (lock(port).vocab, request.operation) {
                    (Vocab::Exec, EXEC_SPAWN | EXEC_WAIT | EXEC_SIGNAL | EXEC_RESIZE) => {
                        hirsel_rt_host::exec_runtime::failure(3, 0)
                    }
                    (Vocab::Net | Vocab::Exec, _) => hirsel_rt_host::os_net::signal(7),
                    _ => cancelled,
                }
            };
            // SAFETY: the caller's request is pinned through delivery.
            unsafe { collect(port, request, token, Some(end)) }.unwrap_or(end)
        }
        (cell, _) => {
            quiet::forget_wait(cell, token);
            Outcome::default()
        }
    }
}

unsafe fn files<'a>(context: *mut Context) -> &'a host_file::Files {
    // SAFETY: a running context pins its run's files.
    unsafe { &*host_file::files(context) }
}

/// The cell a live hand designates, its state and the hand's generation.
/// None once a withdrawal forgot the hand.
unsafe fn held<'a>(context: *mut Context, key: u64) -> Option<(&'a Cell, *mut u8, u64)> {
    // SAFETY: source typing supplies a live ClockHand or StopTrigger.
    unsafe {
        let (provider, handle) = files(context).registry.resolve(key);
        let state = provider.state;
        (!state.is_null()).then(|| (cell(state), state, handle))
    }
}

/// `provide.random(seed) -> Random`.
/// # Safety
/// Context is running.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_provide_random(
    context: *mut Context,
    seed: u64,
    _site: u64,
) -> Outcome {
    // SAFETY: forwarded.
    let files = unsafe { files(context) };
    // SAFETY: forwarded.
    let (cells, provider) = match unsafe {
        Cells::add(
            files.registry.run_grants(),
            context,
            || Cell::Random(Mutex::new(RandomStream::Seeded(seed))),
            PROVIDE_CELL,
        )
    } {
        Ok(provider) => provider,
        Err(refused) => return refused,
    };
    cells.designate(files, provider, None)
}

/// `provide.process() -> (Process, StopTrigger)`.
/// # Safety
/// Context is running.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_provide_process(context: *mut Context, _site: u64) -> Outcome {
    // SAFETY: forwarded.
    let files = unsafe { files(context) };
    // SAFETY: forwarded.
    let (cells, provider) = match unsafe {
        Cells::add(
            files.registry.run_grants(),
            context,
            || Cell::Process(Mutex::new(ProcessCell::default())),
            PROVIDE_CELL,
        )
    } {
        Ok(provider) => provider,
        Err(refused) => return refused,
    };
    cells.designate(files, provider, Some(CLOSE_CELL))
}

/// `process.trigger(take t)`: the process stays stopped; every `stopped` wait on it is readied.
/// # Safety
/// Context is running and `trigger` is a live StopTrigger, consumed here.
#[unsafe(no_mangle)]
#[expect(clippy::unreachable, reason = "a StopTrigger is a process cell")]
pub unsafe extern "C" fn hirsel_core_process_trigger(
    context: *mut Context,
    trigger: u64,
    site: u64,
) -> Outcome {
    // SAFETY: forwarded; the trigger's carrier is consumed, never closed.
    let (provider, handle) = unsafe { files(context).registry.take_held(trigger) };
    if provider.state.is_null() {
        // SAFETY: forwarded.
        return unsafe { withdrawn(context, site) };
    }
    // SAFETY: the run pins the cell.
    let Cell::Process(process) = (unsafe { cell(provider.state) }) else {
        unreachable!("a StopTrigger designates a process cell")
    };
    let waiters = {
        let mut process = lock(process);
        if !live(provider.state, handle) {
            drop(process);
            // SAFETY: forwarded.
            return unsafe { withdrawn(context, site) };
        }
        process.stopped = true;
        std::mem::take(&mut process.waiters)
    };
    for token in waiters {
        readiness::hirsel_core_ready(token);
    }
    Outcome::default()
}

fn empty_request(operation: u8, handle: u64, site: u64) -> Request {
    Request {
        operation,
        mode: 0,
        handle,
        path: ptr::null(),
        path_len: 0,
        buffer: Buffer {
            data: ptr::null_mut(),
            len: 0,
            capacity: 0,
        },
        site,
    }
}

/// # Safety
/// Context is running.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_provide_dir(
    context: *mut Context,
    n: u64,
    _site: u64,
) -> Outcome {
    // SAFETY: forwarded.
    unsafe { provide_port(context, n, Vocab::Dir, host_file::Terminal::No) }
}

/// # Safety
/// Context is running.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_provide_net(
    context: *mut Context,
    n: u64,
    _site: u64,
) -> Outcome {
    // SAFETY: forwarded.
    unsafe { provide_port(context, n, Vocab::Net, host_file::Terminal::No) }
}

/// # Safety
/// Context is running.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_provide_exec(
    context: *mut Context,
    n: u64,
    _site: u64,
) -> Outcome {
    // SAFETY: forwarded.
    unsafe { provide_port(context, n, Vocab::Exec, host_file::Terminal::No) }
}

/// # Safety
/// Context is running.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_provide_stdout(
    context: *mut Context,
    n: u64,
    size: u64,
    _site: u64,
) -> Outcome {
    // SAFETY: forwarded.
    unsafe { provide_port(context, n, Vocab::Stream, host_file::Terminal::fixed(size)) }
}

/// # Safety
/// Context is running.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_provide_stderr(
    context: *mut Context,
    n: u64,
    size: u64,
    _site: u64,
) -> Outcome {
    // SAFETY: forwarded.
    unsafe { provide_port(context, n, Vocab::Stream, host_file::Terminal::fixed(size)) }
}

/// A Capacity refusal of `requested` room bytes: error tag 1, `written` the
/// bytes available, from which the server raises Capacity (MEM-21).
fn refused(requested: u64, available: u64) -> Outcome {
    Outcome {
        value: requested,
        error: IoError { tag: 1, code: 0 },
        written: available,
        ..Outcome::default()
    }
}

#[cfg(test)]
#[path = "provide_tests.rs"]
mod tests;
