//! Tapes: Record and Replay of provider operations (REPLAY-SPEC v2.4).
//!
//! A tape is a provider over the four-state ABI (section 3). `on_tape` turns a
//! capability's (provider, handle) into a substitute: the tape's provider with
//! a handle `(generation << 32) | ordinal`, which the run registers as a
//! dynamic grant like any other (host_file.rs). Every operation on it, and on
//! every HostFile or Dir made through it, reaches the tape at issue.
//!
//! Record forwards operations and records their issue and production, plus
//! records waiting, external cancellation and non-FIFO scheduling at semantic
//! event coordinates. Replay has no inner provider and supplies those inputs
//! at scheduler turns; malformed pairings and positions give Schedule.
//!
//! A process slot table holds tape state (section 8). Ending or dropping a tape advances
//! its cell's generation. Every handle from that tape then fails before issue.
mod arguments;
mod blobs;
pub(crate) mod clock_grants;
mod close_replay;
pub(crate) mod dir_calls;
pub(crate) mod dir_grants;
mod dispatch;
mod error;
mod exec;
mod file;
pub(crate) mod helper;
mod lifetime;
pub(crate) mod managed;
mod observations;
mod pace;
mod panic_trace;
pub use pace::Cell;
pub(crate) mod helper_replay;
pub mod post_pass;
mod reader;
mod record_delivery;
mod recorder;
mod replay_delivery;
mod replayer;
pub(crate) mod retirement;
pub mod run;
pub(crate) mod schedule;
mod secret;
mod tls;
mod typed;
pub(crate) mod units;
mod unix;
mod verdict;
use hirsel_rt_kernel::recording::fault::{Divergence, Fault, Mismatch};
use hirsel_rt_kernel::retention::{RETENTION, Retained};
use hirsel_rt_kernel::{abi_sites, provider::*, run_stop::stop_static, tasks, unit};
use reader::FrameReader;
use verdict::FrameEvidence;
pub(crate) use verdict::format_verdict;
pub(crate) mod writer;
pub(crate) use dispatch::{owns, source};
pub use error::{OpenError, Refusal};
pub use hirsel_tape_format as format;
use schedule::TapeState;
#[cfg(test)]
pub(crate) mod schedule_cases;

#[cfg(test)]
pub(crate) fn test_taped_provider() -> Provider {
    Provider {
        state: std::ptr::null_mut(),
        wait: hirsel_rt_host::provider::immediate::wait,
        issue: dispatch::issue,
        resume: hirsel_rt_host::provider::immediate::resume,
        abort: hirsel_rt_host::provider::immediate::abort,
        deliver: hirsel_rt_host::provider::deliver,
    }
}
#[cfg(test)]
mod tcp_info_record_tests;
#[cfg(test)]
mod tests;

use close_replay::{CloseKey, Closes};
use file::ProviderFile;
use format::*;
use hirsel_rt_host::net::address_bytes;
use hirsel_rt_host::{
    provider::*,
    unix_net::{UnixOperation, UnixReply},
};
use replay_delivery::ReadSpace;
use std::{collections::BTreeMap, ptr, sync::Mutex};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Mode {
    Record,
    Replay,
}

/// What a Replay opener compares with the stored header.
pub struct Expect<'a> {
    pub identity: &'a [u8],
    pub charge_policy: u32,
    pub limit: u64,
    /// None: the opener receives the stored argument.
    pub arg: Option<&'a [u8]>,
    /// Open a tape of another revision (REPLAY-SPEC v2.3's "across" open,
    /// Replay only): it runs, and the tape says its revision differs.
    pub across: bool,
}

/// Internal refusal status returned by the tape provider on fault/divergence.
pub(crate) const STATUS_REFUSED: u8 = 2;

/// An operation that the tape refused.
pub const REFUSED: Outcome = Outcome {
    value: 0,
    error: IoError::OK,
    written: 0,
    status: STATUS_REFUSED,
    kind: 0,
};

thread_local! {
    /// The reason of the latest refusal on this thread (a run's tasks share
    /// one): the printed `Tape` cause renders it (D-B4).
    static LAST: std::cell::Cell<Option<Fault>> = const { std::cell::Cell::new(None) };
}
/// Refuse with `f`, keeping it as the reason a printed `Tape` cause names.
pub(crate) fn refuse(f: Fault) -> Fault {
    LAST.set(Some(f));
    f
}
/// The reason of the latest refusal on this thread.
pub(crate) fn last_fault() -> Option<Fault> {
    LAST.get()
}
/// The inner (provider, provider-local handle) an object designates.
#[derive(Clone, Copy)]
struct Inner {
    provider: Provider,
    handle: u64,
}
// SAFETY: providers are run-pinned; the tape calls them only from the run.
unsafe impl Send for Inner {}

struct Object {
    /// Record: the source. Replay: none, so nothing can reach the host.
    inner: Option<Inner>,
    /// A file or listing still owned by its mechanical carrier.
    open_resource: bool,
}

/// Where a recorder's closed blocks go: the writer thread for a file of the
/// OS provider, else the Dir's provider, in the recording task.
enum Sink {
    Provider(ProviderFile),
    Writer(std::sync::Arc<writer::Stream>),
}

/// Why a stream records nothing more, once it has stopped.
enum Stopped {
    /// The stream was cut: the writer's queue was full at a block (a
    /// TRUNCATED marker is its last block) or a crossing it cannot record
    /// ended it.
    Truncated,
    /// The sink refused bytes; `frame` is the last complete frame it holds.
    /// The program keeps running unchanged, and the run reports the failure.
    Failed { frame: u64, error: IoError },
}

struct PendingPostedRead {
    gap: u64,
    count: u64,
    read: format::PostedRead,
}

struct Recorder {
    /// None once `finish` has closed it.
    sink: Option<Sink>,
    /// The stream number every block's head carries: 0 for the root.
    stream: u32,
    /// The helpers this unit's spawns started, numbering the next one's index.
    spawns: u64,
    tape_id: [u8; 16],
    encoder: Encoder,
    /// The block being filled: `BLOCK_HEAD` reserved bytes, then frames.
    buffer: Vec<u8>,
    seq: u64,
    /// The two most recent consecutive, literal CHOOSE frames, newest last.
    chooses: [Option<(u64, u64)>; 2],
    repeat: u64,
    frames: usize,
    /// Complete frames written to `sink` before any storage failure.
    written_frames: u64,
    /// Set once: the stream writes nothing after it.
    stopped: Option<Stopped>,
    /// Blob deduplication state used only for in-memory `Sink::Provider` tests.
    provider_blobs: (std::collections::HashSet<[u8; 32]>, u64),
    /// Coalesced consecutive `Arrival::PostedRead` polls awaiting flush.
    pending_posted_read: Option<PendingPostedRead>,
}

/// Launcher replay abort hook: ends the replay process immediately at the first
/// divergence or fault, writing one verdict line and exiting 1 without running
/// any further program code, cleanup or finalizer.
#[derive(Clone, Copy)]
pub(crate) struct ReplayAbort {
    pub(crate) stderr: i32,
    pub(crate) sources: *const abi_sites::SourceTable,
    pub(crate) diagnose: bool,
}
// SAFETY: `sources` is immutable and pinned for the replay process's lifetime.
unsafe impl Send for ReplayAbort {}
// SAFETY: `sources` is immutable and pinned for the replay process's lifetime.
unsafe impl Sync for ReplayAbort {}

struct Replayer {
    reader: FrameReader,
    closes: Closes,
    lookahead: Option<Frame>,
    /// Frames taken so far: the position the next divergence names.
    taken: u64,
    comparison: Option<String>,
    pending_reads: BTreeMap<usize, ReadSpace>,
    /// The stream this replayer reads: 0 for the root.
    stream: u32,
    /// The unit name derived from the index: `root` for stream 0.
    unit: String,
    /// Every stream the tape's index holds, by number, with its unit name:
    /// a replayed `UNIT_SPAWN` delivery names one of them.
    streams: BTreeMap<u32, String>,
    /// Opaque and pruned streams skipped on replay.
    skipped_streams: std::collections::BTreeSet<u32>,
    /// Shared content-addressed blob reader for `BLOB_STREAM`.
    blobs: std::sync::Arc<blobs::BlobStore>,
    /// Replay of this stream alone (`--unit`): no check for other streams.
    alone: bool,
    /// The `UNIT_SPAWN`s replayed so far, numbering the next one's index.
    spawns: u64,
}

struct Live {
    tape_id: [u8; 16],
    schedule: schedule::Schedule,
    waiting: BTreeMap<usize, u64>,
    pending: BTreeMap<usize, Pending>,
    side: Side,
    fault: Option<Fault>,
    replay_abort: Option<ReplayAbort>,
    /// Index ordinal - 1 (section 4.3: one sequence per tape, from 1).
    objects: Vec<Object>,
    /// Replay Net grants retain an inert rule list without an inner provider.
    replay_net_rules: BTreeMap<usize, u64>,
    exec_rules: BTreeMap<usize, std::sync::Arc<hirsel_core_net::exec::ExecRules>>,
    typed_resources: BTreeMap<usize, Resource>,
    udp_retirements: BTreeMap<u64, retirement::Pool>,

    /// The previous value of each clock op on each object (section 5.4).
    clocks: BTreeMap<(u8, u64), u64>,
    /// Record: each grant's kind and stored snapshot by ordinal, which a
    /// helper's entry writes for a capability it holds.
    grants: BTreeMap<usize, units::item_grants::CrossGrant>,
    /// Record: the unit's take-point count and unit-object ordinals.
    takes: units::Takes,
    /// Record: each TCP socket's and listener's snapshot by ordinal, as a
    /// unit operation that carries it to another unit writes it.
    sockets: BTreeMap<usize, unit::sockets::Snapshot>,
}

/// Lightweight state for a native-reaching opaque helper unit (`FFI-8`):
/// writes zero tape frames and installs no scheduler hooks, while still
/// populating crossing metadata (`NODES`, `CONNS`, `BLOB_STREAM`) and allowing
/// pure-Hirsel children spawned by the opaque unit to record normally.
struct Opaque {
    stream: u32,
    spawns: u64,
    writer_stream: Option<std::sync::Arc<writer::Stream>>,
}

/// The side of the tape this stream is on. A helper's stream is `Entering`
/// while its entry's capabilities arrive, before its recorder or replayer.
enum Side {
    Record(Box<Recorder>),
    Replay(Box<Replayer>),
    Entering(Mode),
    Opaque(Box<Opaque>),
}

impl Side {
    fn mode(&self) -> Mode {
        match self {
            Self::Record(_) => Mode::Record,
            Self::Replay(_) => Mode::Replay,
            Self::Entering(mode) => *mode,
            Self::Opaque(_) => Mode::Record,
        }
    }

    fn is_opaque(&self) -> bool {
        matches!(self, Self::Opaque(_))
    }

    fn record(&mut self) -> Option<&mut Recorder> {
        match self {
            Self::Record(rec) => Some(rec),
            _ => None,
        }
    }

    fn replay(&mut self) -> Option<&mut Replayer> {
        match self {
            Self::Replay(rep) => Some(rep),
            _ => None,
        }
    }

    fn replay_ref(&self) -> Option<&Replayer> {
        match self {
            Self::Replay(rep) => Some(rep),
            _ => None,
        }
    }
}

/// A Record operation between issue and deliver: deliver runs the inner
/// provider's own deliver on its own outcome, then maps a new handle.
struct Pending {
    inner: Inner,
    task: u64,
    before: usize,
    port_next: Option<u64>,
}

struct Delivery {
    inner: Inner,
    outcome: Outcome,
    created: Option<u64>,
    /// The wrapper refused the call: the inner provider still gets its own
    /// outcome once, and the caller gets the refusal.
    refused: bool,
}

struct State {
    generation: u32,
    live: Option<Live>,
    /// Recorded files and listings still owned at tape end. Their cleanup
    /// closes the inner resource without writing a frame.
    orphans: BTreeMap<u64, Inner>,
    /// Record's SYNC and SYNC_DIR the inner provider accepted, by request
    /// address. An issued sync cannot be aborted, so its result is consumed
    /// even after a fault or the tape's end; only then does it refuse.
    accepted: BTreeMap<usize, Inner>,
    /// By request address: a request is pinned through its delivery.
    delivering: BTreeMap<usize, Delivery>,
}

thread_local! {
    /// Ended cells, reused by the next open on this thread (a run's tasks
    /// share one thread).
    static FREE: std::cell::RefCell<Vec<&'static Cell>> = const { std::cell::RefCell::new(Vec::new()) };
}

fn cell() -> &'static Cell {
    if let Some(c) = FREE.with_borrow_mut(Vec::pop) {
        return c;
    }
    let c = Box::into_raw(Box::new(Cell {
        state: Mutex::new(State {
            generation: 0,
            live: None,
            orphans: BTreeMap::new(),
            accepted: BTreeMap::new(),
            delivering: BTreeMap::new(),
        }),
        panic_stream: Mutex::new(None),
        pace: Cell::new_pace(),
        delivering: std::sync::atomic::AtomicUsize::new(0),
        provider: Provider {
            state: ptr::null_mut(),
            wait: schedule::wait,
            issue: dispatch::issue,
            resume: dispatch::resume,
            abort: dispatch::abort,
            deliver: record_delivery::deliver,
        },
        hooks: &schedule::TapeHooks,
    }));
    // SAFETY: leaked; writing via `c`, not a `&mut`, keeps `cell_of`'s copy valid.
    unsafe { ((*c).provider.state = c.cast(), &*c).1 }
}

/// An open tape. Dropping it without `end` writes its buffered frames and
/// nothing else (section 8: equivalent to a crash at that point).
pub struct Tape {
    cell: &'static Cell,
    generation: u32,
    /// An across open of a tape whose revision is not the opener's.
    differs: bool,
    // The common registry can drop an open tape without linking the codec.
    drop_unsealed: fn(&Self),
}

enum TapeInput<'a> {
    Record {
        dir: Inner,
        name: &'a [u8],
        header: &'a Header,
    },
    Replay(ReplayInput),
}

struct ReplayInput {
    source: ProviderFile,
    index: Index,
    /// Every indexed stream's unit name, by stream number.
    streams: BTreeMap<u32, String>,
    /// Opaque and pruned stream numbers (never started on replay).
    skipped_streams: std::collections::BTreeSet<u32>,
    /// Opaque unit names in the tape, for partial replay verdicts.
    opaque_units: Vec<String>,
    /// Pruned unit names in the tape, for partial replay verdicts.
    pruned_units: Vec<String>,
    blobs: std::sync::Arc<blobs::BlobStore>,
    stored: Header,
    origin: (Inner, Vec<u8>),
    /// The one unit `--unit` replays, by name; None replays the root with
    /// every stream's check.
    unit: Option<Vec<u8>>,
}

impl ReplayInput {
    unsafe fn open(dir: Inner, name: &[u8]) -> Result<Self, OpenError> {
        writer::flush();
        // SAFETY: forwarded.
        let source = unsafe { ProviderFile::open(dir, 0, name) }.map_err(OpenError::Io)?;
        let (index, stored) = match Index::open(|offset, bytes| source.read_at(offset, bytes)) {
            Ok(b) => b,
            Err(ReadError::Source(e)) => return Err(OpenError::Io(e)),
            Err(ReadError::Format(Stop::Damaged(k))) => {
                return Err(OpenError::Refused(Refusal::Damaged(k)));
            }
            Err(ReadError::Format(s)) => {
                return Err(OpenError::Unreadable(Fault::stopped(s, 0)));
            }
        };
        let streams: BTreeMap<u32, String> = index.paths().collect();
        let mut skipped_streams = std::collections::BTreeSet::new();
        let mut opaque_units = Vec::new();
        let mut pruned_units = Vec::new();
        for (&id, unit) in &streams {
            match index.stream_state(id) {
                Some(format::StreamState::Opaque { .. }) => {
                    skipped_streams.insert(id);
                    opaque_units.push(unit.clone());
                }
                Some(format::StreamState::Pruned { .. }) => {
                    skipped_streams.insert(id);
                    pruned_units.push(unit.clone());
                }
                Some(format::StreamState::Recorded { .. }) | None => {}
            }
        }
        let origin = (dir, name.to_vec());
        let blobs = blobs::BlobStore::new(index.blob_index(), origin.clone());
        Ok(Self {
            source,
            index,
            streams,
            skipped_streams,
            opaque_units,
            pruned_units,
            blobs,
            stored,
            origin,
            unit: None,
        })
    }

    /// The stream `--unit` names, or the root's: its number and name.
    fn chosen(&self) -> Result<(u32, String), OpenError> {
        let Some(unit) = &self.unit else {
            return Ok((0, String::from("root")));
        };
        let Some((&stream, name)) = self
            .streams
            .iter()
            .find(|(_, name)| name.as_bytes() == unit.as_slice())
        else {
            return Err(OpenError::Refused(Refusal::NoUnit));
        };
        match self.index.stream_state(stream) {
            Some(format::StreamState::Opaque { .. }) => {
                Err(OpenError::Refused(Refusal::OpaqueUnit))
            }
            Some(format::StreamState::Pruned { .. }) => {
                Err(OpenError::Refused(Refusal::PrunedUnit))
            }
            _ => Ok((stream, name.clone())),
        }
    }
}

struct Startup {
    arg: Vec<u8>,
    /// A replayed Run's recorded grants; none when recording or for a Call.
    grants: format::Grants,
}

fn handle(generation: u32, ordinal: usize) -> u64 {
    (u64::from(generation) << 32) | ordinal as u64
}
fn empty_buffer() -> Buffer {
    Buffer {
        data: ptr::null_mut(),
        len: 0,
        capacity: 0,
    }
}
fn request(operation: u8, mode: u8, handle: u64, path: &[u8], buffer: Buffer) -> Request {
    Request {
        operation,
        mode,
        handle,
        path: path.as_ptr(),
        path_len: path.len(),
        buffer,
        site: 0,
    }
}
/// The recorder's own I/O through the Dir's provider (section 6.1): never
/// recorded. It runs in the opener's task; a provider that does not answer
/// at once is refused as an I/O failure.
unsafe fn sink(p: Inner, mut r: Request) -> Outcome {
    r.handle = p.handle;
    // SAFETY: the provider is the run's; the request's operands are pinned.
    unsafe {
        let w = (p.provider.wait)(p.provider.state, &mut r, 0);
        if w.kind != WAIT_READY {
            return Outcome {
                error: IoError { tag: 5, code: 0 },
                ..Outcome::default()
            };
        }
        let step = (p.provider.issue)(p.provider.state, &mut r, 0);
        if step.kind != STEP_DONE {
            stop_static(b"TapePending");
        }
        (p.provider.deliver)(p.provider.state, &mut r, step.outcome)
    }
}
impl Live {
    /// The unit this stream belongs to, as verdict lines name it: `root`
    /// unless a replay named it from the tape's index.
    pub(super) fn unit(&self) -> &str {
        self.side.replay_ref().map_or("root", |r| r.unit.as_str())
    }

    /// If this is a launcher replay, end this unit's replay at its verdict
    /// `replay: VERDICT at N in UNIT` (plus the source position under
    /// `--diagnose`) so no program code, cleanup or finalizer of the unit runs
    /// after the divergence or fault. A helper's thread stops there; the
    /// root's waits for every other started stream's verdict, writes the lines
    /// and exits 1.
    pub(super) fn abort_replay(&self, fault: Fault, site: u64) {
        let Some(abort) = self.replay_abort else {
            return;
        };
        let mut line = format_verdict(
            fault,
            self.side.replay_ref().map_or(0, |r| r.taken + 1),
            self.unit(),
        );
        if abort.diagnose {
            // SAFETY: `abort.sources` is pinned for the process lifetime.
            if let Some(pos) =
                unsafe { hirsel_rt_host::abi_sites::format_site(site, abort.sources) }
            {
                line.push_str(" (");
                line.push_str(&pos);
                line.push(')');
            }
        }
        if let Fault::Diverged(_) = fault {
            use std::fmt::Write as _;
            let _ = write!(line, " [event {}: ", self.schedule.events);
            line.push_str(
                self.side
                    .replay_ref()
                    .and_then(|r| r.comparison.as_deref())
                    .unwrap_or("frame unavailable; expected unavailable; observed unavailable"),
            );
            line.push(']');
        }
        if self.side.replay_ref().is_some_and(|r| r.stream != 0) {
            units::verdicts::ended(self.unit(), Some(line));
            units::verdicts::park();
        }
        units::verdicts::conclude(abort.stderr, units::verdicts::RootVerdict::Failed(line));
        // SAFETY: the replay ends here.
        unsafe { libc::_exit(1) };
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum ResourceKind {
    Proc,
    Pipe,
    UnixStream,
    UnixListener,
    Datagram,
    Udp,
}

struct Resource {
    kind: ResourceKind,
    parts: u8,
}

impl Resource {
    fn new(kind: ResourceKind, part: u8) -> Self {
        Self {
            kind,
            parts: 1 << part,
        }
    }
}

fn socket_op(op: u8) -> bool {
    matches!(
        op,
        CONNECT
            | LISTEN
            | ACCEPT
            | LOCAL_ADDR
            | PEER_ADDR
            | RECV_BOUNDED
            | RECV_READY
            | SEND_PAIR
            | TLS_CONNECT
            | TLS_CONNECT_PROFILED
            | TLS_HELLO
            | TLS_ACCEPT
            | TLS_ACCEPT_PROFILED
            | SEND_SECRET
            | RESOLVE
            | SCRAM
    )
}

fn creates_object(op: u8) -> bool {
    matches!(
        op,
        OPEN | OPEN_DIR
            | ENTRIES
            | MKDTEMP
            | MKSTEMP
            | LISTEN
            | CONNECT
            | ACCEPT
            | TLS_CONNECT
            | TLS_CONNECT_PROFILED
            | TLS_ACCEPT
            | TLS_ACCEPT_PROFILED
            | SCRAM
            | EXEC_SPAWN
    )
}

fn waiting_io(op: u8) -> bool {
    socket_op(op) || unix_operation(op) || udp_operation(op) || stream_wait(op)
}

/// A standard input read or a child's exit, which wait after issue.
fn stream_wait(op: u8) -> bool {
    matches!(op, STDIN_READ | STDIN_SECRET | EXEC_WAIT)
}

unsafe fn buffer_bytes(buffer: &Buffer) -> &[u8] {
    if buffer.len == 0 {
        &[]
    } else {
        // SAFETY: the caller pins the buffer's initialized prefix.
        unsafe { std::slice::from_raw_parts(buffer.data, buffer.len) }
    }
}

unsafe fn socket_args(request: &Request) -> Args {
    // SAFETY: the network adapter pins the address, deadline and carriers.
    unsafe {
        let n = &*request.path.cast::<hirsel_rt_host::net::NetworkRequest>();
        let mut args = Vec::new();
        if matches!(request.operation, CONNECT | LISTEN) {
            args.extend_from_slice(&address_bytes(n.address));
        }
        if request.operation == LISTEN {
            args.extend_from_slice(&n.backlog.to_le_bytes());
            return Args::of(&args);
        }
        if request.operation == RESOLVE {
            let resolve = &*request
                .path
                .cast::<hirsel_rt_host::resolve::ResolveRequest>();
            let name = buffer_bytes(&resolve.raw_name);
            put_varint(&mut args, name.len() as u64);
            args.extend_from_slice(name);
        }
        tls::args(request, &mut args);
        if let Some((_, clock, at)) = n.until {
            put_varint(&mut args, ordinal_of(clock) as u64);
            args.extend_from_slice(&at.to_le_bytes());
        } else {
            args.push(0);
        }
        if request.operation == SCRAM {
            let scram = &*request
                .path
                .cast::<hirsel_rt_host::scram::ScramRequest<'_>>();
            let (origin, patterns) = &scram.send.designations[0];
            origin.put(&mut args);
            let patterns = hirsel_core_net::Pattern::list_text(patterns);
            let pieces = [
                patterns.as_bytes(),
                scram.client_first,
                scram.server_first,
                buffer_bytes(&request.buffer),
                buffer_bytes(&*n.send_tail),
            ];
            for piece in pieces {
                put_varint(&mut args, piece.len() as u64);
            }
            return Args::of_parts(&[&args, pieces[0], pieces[1], pieces[2], pieces[3], pieces[4]]);
        }
        if matches!(request.operation, SEND_PAIR | SEND_SECRET) {
            if request.operation == SEND_SECRET {
                // Each secret's designation in `secrets` order; the wire and
                // the marks follow as the buffer and the tail.
                let send = &*request.path.cast::<hirsel_rt_host::secret::SendRequest>();
                put_varint(&mut args, send.designations.len() as u64);
                for (origin, patterns) in &send.designations {
                    origin.put(&mut args);
                    let patterns = hirsel_core_net::Pattern::list_text(patterns);
                    put_varint(&mut args, patterns.len() as u64);
                    args.extend_from_slice(patterns.as_bytes());
                }
            }
            let tail = &*n.send_tail;
            let mut tail_len = Vec::new();
            put_varint(&mut args, request.buffer.len as u64);
            put_varint(&mut tail_len, tail.len as u64);
            return Args::of_parts(&[
                &args,
                buffer_bytes(&request.buffer),
                &tail_len,
                buffer_bytes(tail),
            ]);
        }
        Args::of(&args)
    }
}

/// Clock operations use the canonical argument representation in REPLAY-SPEC §4.1.
fn clock(op: u8) -> bool {
    matches!(op, WALL_MS | MONO_NS | BOOT_NS)
}

impl Tape {
    fn secret_mac(&self) -> hirsel_rt_host::secret::sink::MacTape {
        // Object zero is the run-owned sink. Each request names its Secret in the arguments.
        hirsel_rt_host::secret::sink::MacTape::new(self.cell.provider, handle(self.generation, 0))
    }

    #[expect(clippy::unwrap_used, reason = "an armed tape holds its live state")]
    fn bind_replay_net_rules(&self, handle: u64, rules: u64) {
        let mut state = self.cell.lock();
        let live = state.live.as_mut().unwrap();
        live.replay_net_rules.insert(ordinal_of(handle), rules);
    }

    pub(crate) fn set_replay_abort(&self, abort: ReplayAbort) {
        let mut state = self.cell.lock();
        if let Some(live) = state.live.as_mut() {
            live.replay_abort = Some(abort);
        }
    }

    /// `std.<kind>.on_tape`: the substitute for the capability `source`, as
    /// (provider, provider-local handle). Record writes `GRANT{kind}`;
    /// Replay checks it is the next frame.
    pub fn on_tape(
        &self,
        body: impl Into<GrantBody>,
        source: (Provider, u64),
    ) -> Result<(Provider, u64), Fault> {
        self.grant(body.into(), Some(source))
            .map(|(p, h, _)| (p, h))
    }

    pub fn on_tape_stream(
        &self,
        kind: StreamGrant,
        source: (Provider, u64),
        terminal: bool,
    ) -> Result<(Provider, u64, bool), Fault> {
        let (p, h, stored) = self.grant(GrantBody::Stream { kind, terminal }, Some(source))?;
        Ok((p, h, stored == [1]))
    }
    /// The label of an across open: the tape's revision is not the
    /// opener's. False for every other open.
    pub fn revision_differs(&self) -> bool {
        self.differs
    }
    /// `std.args.on_tape`: Record writes the whole vector into the GRANT
    /// frame and returns it; Replay returns the recorded vector.
    pub fn on_tape_args(&self, args: &[&[u8]]) -> Result<Vec<Vec<u8>>, Fault> {
        let mut vector = Vec::new();
        for a in args {
            put_varint(&mut vector, a.len() as u64);
            vector.extend_from_slice(a);
        }
        let (_, _, stored) = self.grant(GrantBody::Args(vector), None)?;
        let mut c = Cursor::new(&stored);
        let mut out = Vec::new();
        while !c.done() {
            out.push(c.bytes().map_err(|_| Fault::Corrupt)?.to_vec());
        }
        Ok(out)
    }
    /// Record writes `body`; Replay checks the next frame grants its kind
    /// and returns the recorded body's stored bytes.
    #[expect(
        clippy::unwrap_used,
        reason = "a replaying run holds its replayer and the peeked frame"
    )]
    fn grant(
        &self,
        body: GrantBody,
        source: Option<(Provider, u64)>,
    ) -> Result<(Provider, u64, Vec<u8>), Fault> {
        let kind = body.kind();
        tasks::before_tape_frame(self.group(), false);
        let mut s = self.cell.lock();
        if s.generation != self.generation {
            return Err(refuse(Fault::Ended));
        }
        let generation = s.generation;
        let live = s.live.as_mut().unwrap();
        if let Some(f) = live.fault {
            return Err(refuse(f));
        }
        let stored = match live.side.mode() {
            Mode::Record => {
                let stored = body.stored();
                live.write_input(Frame::Grant { gap: 0, body });
                if let Some(fault) = live.fault {
                    return Err(fault);
                }
                stored
            }
            Mode::Replay => {
                let rep = live.side.replay().ok_or(Fault::Corrupt)?;
                let stored = match rep.next() {
                    Ok(Frame::Grant { gap, body })
                        if body.kind() == kind && live.schedule.at(gap) =>
                    {
                        live.schedule.last = live.schedule.events;
                        Ok(body.stored())
                    }
                    Ok(frame) => {
                        let mismatch = match frame {
                            Frame::End { .. } => Mismatch::Missing,
                            Frame::Grant { ref body, .. } if body.kind() == kind => {
                                Mismatch::Schedule
                            }
                            Frame::Wake { .. }
                            | Frame::Turn { .. }
                            | Frame::Cancel { .. }
                            | Frame::Retired { .. }
                            | Frame::Done { .. }
                            | Frame::Choose { .. }
                            | Frame::Wait { .. } => Mismatch::Schedule,
                            _ => Mismatch::Op,
                        };
                        Err(rep.compared(mismatch, &frame, format_args!("GRANT kind={kind:?}")))
                    }
                    Err(f) => Err(f),
                };
                stored.inspect_err(|&f| {
                    live.fault = Some(refuse(f));
                    live.abort_replay(f, 0);
                })?
            }
        };
        if kind == GrantKind::Exec {
            let rules = exec_snapshot_rules(&stored).map_err(|_| {
                live.fault = Some(refuse(Fault::Corrupt));
                live.abort_replay(Fault::Corrupt, 0);
                Fault::Corrupt
            })?;
            live.exec_rules
                .insert(live.objects.len() + 1, std::sync::Arc::new(rules));
        }
        let inner = match live.side.mode() {
            Mode::Record => source.map(|(provider, handle)| Inner { provider, handle }),
            Mode::Replay => None,
        };
        live.objects.push(Object {
            inner,
            open_resource: false,
        });
        // A value that carries the grant to another unit snapshots it, on
        // replay as when recorded.
        let grant = units::item_grants::CrossGrant::granted(kind, stored.clone());
        live.grants.insert(live.objects.len(), grant);
        let h = handle(generation, live.objects.len());
        Ok((self.cell.provider, h, stored))
    }
}

fn cell_of(state: *mut u8) -> &'static Cell {
    // SAFETY: a tape provider's state is its leaked cell.
    unsafe { &*state.cast::<Cell>() }
}
fn generation_of(h: u64) -> u32 {
    (h >> 32) as u32
}
fn ordinal_of(h: u64) -> usize {
    (h & 0xffff_ffff) as usize
}

unsafe fn source_handle(request: &Request, inner: Inner) -> u64 {
    let direction = if matches!(
        request.operation,
        RECV_BOUNDED | RECV_READY | SEND_PAIR | SEND_SECRET | SCRAM
    ) {
        // SAFETY: owned network operations pin this operand through delivery.
        unsafe { (*request.path.cast::<hirsel_rt_host::net::NetworkRequest>()).direction }
    } else if request.operation == CLOSE && request.mode & !3 == hirsel_rt_host::net::SOCKET_CLOSE {
        request.mode & 3
    } else {
        0
    };
    inner.handle | u64::from(direction)
}

/// A first non-ready answer opens W explicitly. Subsequent callbacks keep
/// that WAIT open until the scheduler records WAKE, or cancellation closes W.

fn done(outcome: Outcome) -> Step {
    Step {
        kind: STEP_DONE,
        outcome,
        deadline_ns: 0,
    }
}
fn pending() -> Step {
    Step {
        kind: STEP_PENDING,
        outcome: Outcome::default(),
        deadline_ns: 0,
    }
}

/// `HIRSEL_TAPE_ORDER_ONLY` records large payloads as their
/// length only (a cost bound; such a tape cannot replay).
fn order_only() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("HIRSEL_TAPE_ORDER_ONLY").is_some())
}
