//! Unit recordings: take points and their `TAKE` frames, the unit operation
//! frames, and the object ordinals of connections, clients, helper handles
//! and `Shared` nodes (docs/recording.md, "Unit recordings").
use super::*;
use format::{TakeBody, TakePoint};
use hirsel_core_layout::cross::{
    CAPABILITY, CLIENT, MEDIA, POSTED_PUBLISHER, POSTED_READER, SECRET, SHARED, SOCKET,
};
use hirsel_rt_kernel::Context;
use hirsel_rt_kernel::recording::group::Group;
use hirsel_rt_kernel::recording::units::{Arrival, SendItem};
use hirsel_rt_kernel::unit::cross::Cross;
use hirsel_rt_kernel::unit::sockets::CrossingSockets;
use item_grants::Granted;
use std::collections::HashMap;

pub(crate) mod crossing;
pub(crate) mod item_grants;
mod posted;
pub(crate) mod replay;
mod shared;
pub(crate) mod verdicts;

pub(in crate::tape) use posted::posted_snapshot;
pub(crate) use shared::shared_new;
pub(super) use shared::{
    HomedReplayNode, SharedSink, StandInNode, UNNAMED_NODE, arrive, encode_shared_snapshot,
    ensure_shared_blob, shared_dir_mounts, shared_sender_snapshot,
};
use shared::{arrive_flattened_ordinal, nodes};

/// One unit's take-point count and the ordinals of its unit objects.
#[derive(Default)]
pub(super) struct Takes {
    /// In-operation take points reached since the unit's last event.
    pub(super) count: u64,
    events: u64,
    pub(super) dir_mounts: u64,
    pub(super) local_dirs: BTreeMap<dir_grants::Mount, dir_grants::mounts::LocalDir>,
    pub(super) dir_bindings: BTreeMap<dir_grants::Dir, dir_grants::mounts::DirBinding>,
    pub(super) dir_objects: std::collections::BTreeSet<usize>,
    pub(super) dir_calls: dir_calls::DirCalls,
    pub(super) virtual_clocks: BTreeMap<clock_grants::Home, clock_grants::Binding>,
    pub(super) clock_hands: BTreeMap<(usize, u64), usize>,
    pub(super) local_clock_sources: BTreeMap<usize, Inner>,
    /// Client ordinal by handle address.
    pub(super) clients: HashMap<usize, u64>,
    /// `Shared` ordinal by node address (`shared.new` or latest arrival).
    pub(super) nodes: HashMap<usize, u64>,
    /// Helper handle ordinal by handle key.
    helpers: HashMap<usize, u64>,
    /// Each waiting send: `(ISSUE position, canonical item)`.
    sends: HashMap<u32, (u64, Vec<u8>)>,
    /// The unit's seals and unwraps so far (recording.md, "Designations across units").
    seals: u64,
    unwraps: u64,
    /// Key object and registry entry charges tracked so far.
    made: u64,
    /// Replay: helper-end survivors kept until release (`LastRelease`, `SharedRelease`, `RETIRED`).
    pub(in super::super) survivors:
        BTreeMap<format::SurvivorName, (hirsel_rt_kernel::funding::Payer, u64)>,
    /// Replay: counted charge cells released at their `refund` take or unit end.
    pub(in super::super) counted:
        Vec<std::sync::Arc<hirsel_rt_kernel::funding::charge::ChargeCell>>,
    /// Replay: waiting sends indexed by `ISSUE` position (`(synthetic_send_id, canonical_item)`).
    pub(super) replay_sends: HashMap<u64, (u32, Vec<u8>)>,
    /// Replay: next synthetic waiting-send id for `LangUnit::sends`.
    pub(super) next_replay_send: u32,
    /// Replay: arrived socket carriers `(key, origin)` pending `files.tcp_routes` install.
    pub(super) arrived_sockets: Vec<(u64, hirsel_rt_host::net::TcpOrigin)>,
    /// Replay: per-unit homed `Shared` nodes (`shared.new`); never touches global `NODES`.
    pub(super) homed_nodes: HashMap<usize, HomedReplayNode>,
    /// Replay: per-unit stand-in `Shared` nodes (avoids parallel replay aliasing).
    pub(super) stand_in_nodes: HashMap<usize, StandInNode>,
    /// Live `Publisher[T]` ordinal by `(home_stream, home_reg_ord)`.
    pub(super) posted_publishers: HashMap<(u32, u64), u64>,
    /// Live `Reader[T]` ordinal stack by `(home_stream, home_reg_ord)`.
    pub(super) posted_readers: HashMap<(u32, u64), Vec<u64>>,
    /// Replay: homed and stand-in `PostedRoot` metadata, kept per-unit.
    pub(super) replay_posted_roots: HashMap<usize, posted::ReplayPostedRoot>,
    /// Replay: active run-length expansion of a coalesced `Arrival::PostedRead`.
    pub(super) posted_replay_run: Option<posted::PostedReplayRun>,
}

/// What every unit of the run knows of a connection made while recording: the
/// stream that made it and its ordinal there, the item's layout, and its
/// retained charge once cleaned. Keyed by the connection's address; a newer
/// connection at the same address replaces the entry. A replay's stand-in
/// for a client that arrived from another unit has an entry of its own,
/// naming the connection it stands for, which no take of that stream finds.
struct Conn {
    stream: u32,
    ordinal: u64,
    cap: u64,
    room: u64,
    logical: u64,
    bytes: u64,
    owners: Vec<[u64; 4]>,
    header: u64,
    retained: u64,
    stand_in: bool,
}

static CONNS: Mutex<Option<HashMap<usize, Conn>>> = Mutex::new(None);

fn conns<R>(f: impl FnOnce(&mut HashMap<usize, Conn>) -> R) -> R {
    f(CONNS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(HashMap::new))
}

impl Live {
    pub(in crate::tape) fn recording(&self) -> bool {
        matches!(self.side, Side::Record(_)) && self.fault.is_none()
    }

    pub(in crate::tape) fn opaque(&self) -> bool {
        self.side.is_opaque() && self.fault.is_none()
    }

    /// Start a new count when an event or another frame came since the last:
    /// one written, or one a replay took.
    pub(super) fn fresh_takes(&mut self) {
        if self.takes.events != self.schedule.events {
            self.takes.count = 0;
            self.takes.events = self.schedule.events;
        }
    }

    pub(super) fn unit_object(&mut self) -> u64 {
        self.objects.push(Object {
            inner: None,
            open_resource: false,
        });
        self.objects.len() as u64
    }

    pub(in crate::tape) fn take(&mut self, point: TakePoint, body: TakeBody) {
        self.fresh_takes();
        let gap = self.schedule.events - self.schedule.last;
        self.schedule.last = self.schedule.events;
        let count = self.takes.count;
        let Some(rec) = self.side.record() else {
            return;
        };
        let _ = rec.frame(&Frame::Take {
            gap,
            point,
            count,
            body,
        });
    }

    fn cut(&mut self, why: &'static str) {
        if let Some(rec) = self.side.record() {
            rec.cut(why);
        }
    }

    /// A unit operation's commit, as a host operation's.
    fn unit_commit(&mut self, task: u64) {
        let position = self.schedule.events;
        self.commit(task, hirsel_rt_kernel::tasks::group_index);
        self.schedule.last = position;
    }

    fn unit_op(
        &mut self,
        task: u64,
        op: u8,
        object: u64,
        args: Args,
        value: u64,
        send: Option<format::SendMeta>,
    ) {
        self.unit_commit(task);
        let out = Out {
            status: Status::Ok,
            value,
            send,
            ..Out::default()
        };
        let frame = Frame::Op {
            task,
            op,
            object,
            args,
            out,
        };
        if let Some(rec) = self.side.record() {
            let _ = rec.frame(&frame);
        }
        self.schedule.events += 1;
    }
}

fn recording<R>(group: Option<Group>, f: impl FnOnce(&mut Live) -> R) -> Option<R> {
    group?
        .with(|live| live.recording().then(|| f(live)))
        .flatten()
}

/// What a unit's recording and its replay both number: its object ordinals
/// and the items its sends hold.
fn noting<R>(group: Option<Group>, f: impl FnOnce(&mut Live) -> R) -> Option<R> {
    group?
        .with(|live| (live.recording() || live.replaying()).then(|| f(live)))
        .flatten()
}

/// What a unit's recording, replay, and opaque metadata all number:
/// `Shared` nodes and connections whose snapshots a recorded neighbor reads.
fn noting_metadata<R>(group: Option<Group>, f: impl FnOnce(&mut Live) -> R) -> Option<R> {
    group?
        .with(|live| (live.recording() || live.replaying() || live.opaque()).then(|| f(live)))
        .flatten()
}

/// The unit's stream number: its recorder's, its opaque stream's, or the
/// stream its replay reads.
pub(super) fn stream(live: &Live) -> u32 {
    match &live.side {
        Side::Record(r) => r.stream,
        Side::Replay(r) => r.stream,
        Side::Opaque(o) => o.stream,
        Side::Entering(_) => 0,
    }
}

/// The running unit's stream: 0 for the root or no tape.
#[unsafe(export_name = "hirsel_rt_recording_current_stream")]
pub(crate) fn current_stream() -> u32 {
    hirsel_rt_kernel::tasks::running::current_group()
        .and_then(|group| group.with(|live| stream(live)))
        .unwrap_or(0)
}

/// The running unit's stream and its next seal (or unwrap) ordinal, counted
/// in record and replay alike, so a replay designates as its recording did.
#[unsafe(export_name = "hirsel_rt_recording_next_designation")]
pub(crate) fn next_designation(unwrap: bool) -> (u32, u64) {
    hirsel_rt_kernel::tasks::provider_group()
        .and_then(|group| {
            group.with(|live| {
                let stream = stream(live);
                let count = if unwrap {
                    &mut live.takes.unwraps
                } else {
                    &mut live.takes.seals
                };
                *count += 1;
                (stream, *count - 1)
            })
        })
        .unwrap_or((0, 0))
}

/// The running unit's stream and the number of its next tracked key object
/// or registry entry charge, counted in record and replay alike: the name
/// of its helper-end survivor (recording.md, "Unit stream format").
#[unsafe(export_name = "hirsel_rt_recording_next_made")]
pub(crate) fn next_made() -> Option<(u32, u64)> {
    hirsel_rt_kernel::tasks::running::current_group()?.with(|live| {
        live.takes.made += 1;
        (stream(live), live.takes.made - 1)
    })
}

pub(super) fn point(pump: bool) -> TakePoint {
    if pump {
        TakePoint::Pump
    } else {
        TakePoint::Operation
    }
}

/// `conn.new`: the connection's ordinal, then its first client's.
#[unsafe(export_name = "hirsel_rt_recording_conn_new")]
pub(crate) fn conn_new(
    group: Option<Group>,
    conn: usize,
    client: usize,
    item: &Cross,
    (cap, room, logical): (u64, u64, u64),
) {
    noting_metadata(group, |live| {
        let ordinal = live.unit_object();
        let entry = Conn {
            stream: stream(live),
            ordinal,
            cap,
            room,
            logical,
            bytes: item.bytes,
            owners: item.owners().to_vec(),
            header: 0,
            retained: 0,
            stand_in: false,
        };
        conns(|c| c.insert(conn, entry));
        let client_ordinal = live.unit_object();
        live.takes.clients.insert(client, client_ordinal);
    });
}

/// `conn.client`: a new client ordinal.
#[unsafe(export_name = "hirsel_rt_recording_client_new")]
pub(crate) fn client_new(group: Option<Group>, client: usize) {
    noting(group, |live| {
        let ordinal = live.unit_object();
        live.takes.clients.insert(client, ordinal);
    });
}

/// A drop's `CLOSE`: written, or in a replay checked.
fn close_frame(live: &mut Live, object: u64) {
    let args = Args::Literal(Vec::new());
    if live.replaying() {
        live.closed(object, &args);
        return;
    }
    let frame = Frame::Op {
        task: 0,
        op: op::CLOSE,
        object,
        args,
        out: Out::default(),
    };
    if let Some(rec) = live.side.record() {
        let _ = rec.frame(&frame);
    }
}

/// A client's drop: its `CLOSE`.
#[unsafe(export_name = "hirsel_rt_recording_client_drop")]
pub(crate) fn client_drop(group: Option<Group>, client: usize) {
    noting(group, |live| {
        if let Some(ordinal) = live.takes.clients.remove(&client) {
            close_frame(live, ordinal);
        }
    });
}

/// An inbox's drop: its `CLOSE`.
#[unsafe(export_name = "hirsel_rt_recording_inbox_drop")]
pub(crate) fn inbox_drop(group: Option<Group>, conn: usize) {
    noting(group, |live| {
        let own = stream(live);
        if let Some(ordinal) = conns(|c| {
            c.get(&conn)
                .filter(|e| e.stream == own && !e.stand_in)
                .map(|e| e.ordinal)
        }) {
            close_frame(live, ordinal);
        }
    });
}

/// A cleaned connection's retained charge, which its last release names.
#[unsafe(export_name = "hirsel_rt_recording_retained")]
pub(crate) fn retained(conn: usize, (header, retained): (u64, u64)) {
    conns(|c| {
        if let Some(e) = c.get_mut(&conn) {
            e.header = header;
            e.retained = retained;
        }
    });
}

/// A freed connection's entry ends with it, as a `Shared` node's ends at its
/// release, so a recording that churns connections holds only the live ones.
#[unsafe(export_name = "hirsel_rt_recording_conn_freed")]
pub(crate) fn conn_freed(conn: usize) {
    conns(|c| c.remove(&conn));
}

/// The capability and `Secret` words of an item, by row kind, in the order
/// its value holds them: what `item_grants::resolve` reads before any cell
/// is locked.
/// # Safety
/// `item` holds the connection's flat item; `content` its packed sequences.
unsafe fn item_words(conn: usize, item: *const u8, content: Option<*const u8>) -> Vec<(u64, u64)> {
    let Some((bytes, owners)) = layout(conn) else {
        return Vec::new();
    };
    let x = Cross {
        bytes,
        owners: owners.as_ptr(),
        count: owners.len() as u64,
        at: 0,
        len: bytes,
    };
    // SAFETY: by the contract.
    unsafe { helper::capability_words(item, &x, content) }
}

/// The grants of an item's capability words, read before any cell is
/// locked. A unit without host files resolves none.
/// # Safety
/// As `item_words`; `context` is live and `files` is null or its unit's
/// host files.
unsafe fn item_grants(
    context: *const Context,
    files: *mut hirsel_rt_reactor::Sockets,
    conn: usize,
    item: *const u8,
    content: Option<*const u8>,
) -> Vec<Granted> {
    // SAFETY: by the contract.
    let words = unsafe { item_words(conn, item, content) };
    if words.is_empty() || files.is_null() {
        return Vec::new();
    }
    // SAFETY: by the contract.
    unsafe {
        let files = hirsel_rt_host::host_file::Files::from_handle(files);
        item_grants::resolve(context, &(*files).registry, &words)
    }
}

/// A send's item as a value, from the sender's live item; with the client's
/// ordinal, or why the send is not recorded. Its capability words resolve
/// through `context`, the sending unit's own: a context without host files
/// (a model unit) resolves none, and a capability word left unresolved cuts
/// the send.
/// # Safety
/// `item` is the client's connection's initialized item; `context` is live.
#[unsafe(export_name = "hirsel_rt_recording_send_item")]
pub(crate) unsafe fn send_item(
    group: Option<Group>,
    context: *const Context,
    client: usize,
    conn: usize,
    item: *const u8,
    sockets: Option<&CrossingSockets>,
) -> Option<Result<SendItem, &'static str>> {
    // SAFETY: by the contract.
    let grants = unsafe { item_grants(context, (*context).host_files.open(), conn, item, None) };
    let grants = &grants[..];
    noting(group, |live| {
        let Some(&client_ordinal) = live.takes.clients.get(&client) else {
            return Err(UNNAMED);
        };
        let (inbox_stream, conn_ordinal, layout) = conns(|c| {
            c.get(&conn)
                .map(|e| (e.stream, e.ordinal, (e.bytes, e.owners.clone())))
        })
        .ok_or(UNNAMED)?;
        let replaying = live.replaying();
        // The canonical form leaves out each snapshot's ordinal; a returned
        // item names the sender's own clients.
        let mut handle = |kind, word: u64| match kind {
            CLIENT => client_snapshot(
                word,
                live.takes
                    .clients
                    .get(&(word as usize))
                    .copied()
                    .unwrap_or(0),
            ),
            SHARED => {
                let ord = live.takes.nodes.get(&(word as usize)).copied().unwrap_or(0);
                let mut sink = if replaying {
                    SharedSink::Replay(live)
                } else {
                    SharedSink::Live { live, handle: None }
                };
                shared_sender_snapshot(word, ord, grants, &mut sink)
            }
            CAPABILITY | SECRET => item_grants::sent(grants, kind, word),
            // SAFETY: the caller pins and owns the sending item.
            MEDIA => unsafe { hirsel_rt_host::media::snapshot(word, None) },
            SOCKET => crossing::sent(sockets, word, None),
            POSTED_PUBLISHER => posted::posted_snapshot(Some(live), word, 0, true),
            POSTED_READER => posted::posted_snapshot(Some(live), word, 0, false),
            _ => Err(CAPABILITY_ITEM),
        };
        // SAFETY: by the contract.
        unsafe { item_value(&layout, item, None, &mut handle) }.map(|value| SendItem {
            client_ordinal,
            inbox_stream,
            conn_ordinal,
            value,
        })
    })
}

/// A connection's item layout: its flat bytes and owner rows.
fn layout(conn: usize) -> Option<(u64, Vec<[u64; 4]>)> {
    conns(|c| c.get(&conn).map(|e| (e.bytes, e.owners.clone())))
}

/// A client's snapshot as a value part holds it after its tag: kind 0, the
/// ordinal, the stream that made its connection and the connection's ordinal
/// there, then `cap`, room `b`, the item's logical size, its flat bytes and
/// its owner rows, from which a replay builds the client's stand-in.
pub(super) fn client_snapshot(word: u64, ordinal: u64) -> Result<Vec<u8>, &'static str> {
    let conn = hirsel_rt_kernel::units_lang::takes::client_conn(word);
    conns(|c| {
        let e = c.get(&conn).ok_or(UNNAMED)?;
        let mut out = vec![0];
        put_varint(&mut out, ordinal);
        out.extend_from_slice(&e.stream.to_le_bytes());
        put_varint(&mut out, e.ordinal);
        for word in [e.cap, e.room, e.logical, e.bytes] {
            out.extend_from_slice(&word.to_le_bytes());
        }
        put_varint(&mut out, e.owners.len() as u64);
        for row in &e.owners {
            for &word in row {
                put_varint(&mut out, word);
            }
        }
        Ok(out)
    })
}

/// A replay's stand-in for a client that arrived from another unit: its own
/// connection `conn`, with the layout of the connection it stands for, and
/// its client `client`, numbered `ordinal` in the receiving unit.
pub(super) fn stand_in(live: &mut Live, conn: usize, client: usize, ordinal: u64, of: StandIn) {
    live.takes.clients.insert(client, ordinal);
    let entry = Conn {
        stream: of.stream,
        ordinal: of.ordinal,
        cap: of.cap,
        room: of.room,
        logical: of.logical,
        bytes: of.bytes,
        owners: of.owners,
        header: 0,
        retained: 0,
        stand_in: true,
    };
    conns(|c| c.insert(conn, entry));
}

/// The connection a client snapshot names, with its item's layout.
pub(super) struct StandIn {
    pub(super) stream: u32,
    pub(super) ordinal: u64,
    pub(super) cap: u64,
    pub(super) room: u64,
    pub(super) logical: u64,
    pub(super) bytes: u64,
    pub(super) owners: Vec<[u64; 4]>,
}

const UNNAMED: &str = "a send on a client the recording did not name";

/// # Safety
/// `item` holds the connection's flat item; `content` its packed sequences.
unsafe fn item_value(
    (bytes, owners): &(u64, Vec<[u64; 4]>),
    item: *const u8,
    content: Option<*const u8>,
    handle: &mut dyn FnMut(u64, u64) -> Result<Vec<u8>, &'static str>,
) -> Result<Vec<u8>, &'static str> {
    let x = Cross {
        bytes: *bytes,
        owners: owners.as_ptr(),
        count: owners.len() as u64,
        at: 0,
        len: *bytes,
    };
    // SAFETY: forwarded.
    unsafe { helper::value(item, &x, content, handle) }
}

const CAPABILITY_ITEM: &str = "an item holds a handle whose snapshot this build does not write";

/// A send, or why it is not recorded: `CONN_SEND` or `CONN_TRY_SEND` as an
/// `OP` with its `(outcome, send_seq)`, or a waiting `CONN_SEND`'s `ISSUE` (`waiting` its id).
#[unsafe(export_name = "hirsel_rt_recording_send")]
pub(crate) fn send(
    group: Option<Group>,
    op: u8,
    item: Result<SendItem, &'static str>,
    outcome: Option<(u64, u64)>,
    waiting: Option<u32>,
) {
    let mut mounts = Vec::new();
    recording(group, |live| {
        let SendItem {
            client_ordinal: object,
            inbox_stream,
            conn_ordinal,
            value,
        } = match item {
            Ok(item) => item,
            Err(why) => return live.cut(why),
        };
        let canonical = format::Value::decode(&value)
            .map(|v| {
                mounts = v.dir_mounts();
                mounts.extend(shared_dir_mounts(&v.shared_digests()));
                v.canonical()
            })
            .unwrap_or_default();
        let args = Args::of_parts(&[&canonical]);
        let task = group.map_or(0, |g| g.task);
        if let Some((status_value, send_seq)) = outcome {
            live.unit_op(
                task,
                op,
                object,
                args,
                status_value,
                Some(format::SendMeta {
                    inbox_stream,
                    conn_ordinal,
                    send_seq,
                }),
            );
            return;
        }
        let Some(id) = waiting else { return };
        live.unit_commit(task);
        let frame = Frame::Issue {
            task,
            op,
            object,
            args,
            send_target: Some(format::SendTarget {
                inbox_stream,
                conn_ordinal,
            }),
        };
        let Some(rec) = live.side.record() else {
            return;
        };
        let _ = rec.frame(&frame);
        let position = rec.encoder.position();
        live.takes.sends.insert(id, (position, value));
    });
    dir_grants::mounts::crossed(group, &mounts);
}

/// `UNIT_SPAWN`: the helper handle's ordinal; the `OP` names its stream.
pub(crate) fn spawn(group: Option<Group>, key: usize, helper_stream: u32, args: Option<&[u8]>) {
    let mut mounts = Vec::new();
    recording(group, |live| {
        let Some(args) = args else {
            return live.cut("a spawn whose helper's entry is not recorded");
        };
        let (direct_mounts, digests) = super::helper::spawn_mounts_and_digests(args);
        mounts = direct_mounts;
        mounts.extend(shared_dir_mounts(&digests));
        let args = Args::of_parts(&[args]);
        let ordinal = live.unit_object();
        live.takes.helpers.insert(key, ordinal);
        let task = group.map_or(0, |g| g.task);
        live.unit_op(
            task,
            op::UNIT_SPAWN,
            0,
            args,
            u64::from(helper_stream),
            None,
        );
    });
    dir_grants::mounts::crossed(group, &mounts);
}

/// `UNIT_CANCEL` on a helper handle.
#[unsafe(export_name = "hirsel_rt_recording_cancel")]
pub(crate) fn cancel(group: Option<Group>, key: usize) {
    recording(group, |live| {
        if let Some(&ordinal) = live.takes.helpers.get(&key) {
            let task = group.map_or(0, |g| g.task);
            live.unit_op(
                task,
                op::UNIT_CANCEL,
                ordinal,
                Args::Literal(Vec::new()),
                0,
                None,
            );
        }
    });
}

/// A unit's cell as a socket's arrival names it.
fn cell_at(group: Option<Group>) -> usize {
    group.map_or(0, |g| g.cell().provider.state as usize)
}

/// One `TAKE`, at a scheduler pump or the in-operation point last reached.
/// # Safety
/// An item's `flat` and `content` are its connection's live packed item, and
/// its `files` are null or the receiving unit's host files, reached only
/// from that unit's thread.
#[unsafe(export_name = "hirsel_rt_recording_take")]
#[expect(clippy::expect_used, reason = "a recording run holds its recorder")]
pub(crate) unsafe fn take(group: Option<Group>, pump: bool, arrival: Arrival<'_>) {
    let registry_of = |files: *mut hirsel_rt_reactor::Sockets| {
        if files.is_null() {
            std::ptr::null_mut()
        } else {
            // SAFETY: the unit's own host files, live while it runs.
            unsafe { &raw mut (*hirsel_rt_host::host_file::Files::from_handle(files)).registry }
        }
    };
    let is_opaque = group.is_some_and(|g| g.with(|live| live.opaque()).unwrap_or(false));
    if is_opaque {
        match arrival {
            Arrival::SharedRelease(node) => {
                nodes(|n| n.remove(&node));
            }
            Arrival::Item {
                conn,
                flat,
                content,
                files,
                ..
            } if !files.is_null() => {
                // SAFETY: by the contract; unwrap any taped capabilities arriving
                // from a recorded neighbor to their live host sources so the
                // opaque unit executes them without touching the neighbor's cell.
                unsafe {
                    let context = hirsel_rt_kernel::tasks::current_context();
                    let words = item_words(conn, flat, Some(content));
                    let registry =
                        &mut (*hirsel_rt_host::host_file::Files::from_handle(files)).registry;
                    for (kind, word) in words {
                        if kind != CAPABILITY {
                            continue;
                        }
                        let provider =
                            hirsel_rt_host::entry::hirsel_core_capability_provider(context, word);
                        if provider.is_null() || !dispatch::owns(&*provider) {
                            continue;
                        }
                        let h = hirsel_rt_host::entry::hirsel_core_capability_handle(context, word);
                        if let Some((source, at)) = dispatch::source(&*provider, h) {
                            registry.designate_in_unit(word, &source, at);
                        }
                    }
                }
            }
            _ => {}
        }
        return;
    }
    let grants = match arrival {
        // SAFETY: by the contract; this unit's running task's context is
        // the run's.
        Arrival::Item {
            conn,
            flat,
            content,
            files,
            ..
        } if group.is_some() => unsafe {
            item_grants(
                hirsel_rt_kernel::tasks::current_context(),
                files,
                conn,
                flat,
                Some(content),
            )
        },
        _ => Vec::new(),
    };
    let grants = &grants[..];
    recording(group, |live| {
        let own = stream(live);
        let ordinal = |conn: usize| {
            conns(|c| {
                c.get(&conn)
                    .filter(|e| e.stream == own && !e.stand_in)
                    .map(|e| e.ordinal)
            })
        };
        let mut value = Vec::new();
        let body = match arrival {
            Arrival::Item {
                conn,
                flat,
                content,
                files,
                sockets,
                sender_stream,
                send_seq,
            } => {
                let registry = registry_of(files);
                let generation = group.map_or(0, |g| g.generation);
                let at = cell_at(group);
                let mut designations = Vec::new();
                let written = ordinal(conn).zip(layout(conn)).map(|(ordinal, layout)| {
                    let mut handle = |kind, word: u64| {
                        arrive(
                            live,
                            at,
                            generation,
                            grants,
                            &mut designations,
                            sockets,
                            None,
                            kind,
                            word,
                        )
                    };
                    // SAFETY: by the contract.
                    (ordinal, unsafe {
                        item_value(&layout, flat, Some(content), &mut handle)
                    })
                });
                let ordinal = match written {
                    Some((ordinal, Ok(written))) => {
                        value = written;
                        ordinal
                    }
                    Some((_, Err(why))) => return live.cut(why),
                    None => return live.cut(UNNAMED_INBOX),
                };
                if let Some(group) = group.filter(|_| !designations.is_empty()) {
                    // SAFETY: the receiving unit's own registry, which only
                    // its thread reaches (the arrival's contract).
                    item_grants::designate(group, unsafe { &mut *registry }, &designations);
                }
                let Ok(value) = format::Value::decode(&value) else {
                    return live.cut(UNDECODED);
                };
                TakeBody::encode(&format::Arrival::Item(
                    ordinal,
                    sender_stream,
                    send_seq,
                    value,
                ))
            }
            Arrival::Close(conn) | Arrival::SealAnswer(conn) => {
                let Some(ordinal) = ordinal(conn) else {
                    return live.cut(UNNAMED_INBOX);
                };
                TakeBody::encode(&if matches!(arrival, Arrival::Close(_)) {
                    format::Arrival::Close(ordinal)
                } else {
                    format::Arrival::SealAnswer(ordinal)
                })
            }
            Arrival::Settlement(id, outcome, send_seq) => {
                let Some((position, closed)) = live.takes.sends.remove(&id) else {
                    return;
                };
                value = closed;
                let settlement = match outcome {
                    0 => format::Settlement::Accepted(send_seq),
                    1 => match format::Value::decode(&value) {
                        Ok(value) => format::Settlement::Closed(value),
                        Err(_) => return live.cut(UNDECODED),
                    },
                    _ => format::Settlement::Withdrawn,
                };
                TakeBody::encode(&format::Arrival::Settlement(position, settlement))
            }
            Arrival::HelperEnd {
                key,
                outcome,
                files,
                survivors,
                charges,
                unnamed,
            } => {
                let registry = registry_of(files);
                let Some(ordinal) = live.takes.helpers.remove(&key) else {
                    return;
                };
                if let Some(why) = unnamed {
                    return live.cut(why);
                }
                let end = match outcome {
                    Ok(end) => end
                        .0
                        .downcast_ref::<helper::EndTake>()
                        .expect("an end take this recorder wrote"),
                    Err(why) => return live.cut(why),
                };
                if let Some(written) = &end.written {
                    // Each handle in the result takes its ordinal here, in
                    // the order the helper wrote them, each 0 in its END.
                    let generation = group.map_or(0, |g| g.generation);
                    let mut designations = Vec::new();
                    let mut ordinals = Vec::with_capacity(end.handles.len());
                    let at = cell_at(group);
                    for &(kind, word) in &end.handles {
                        let ordinal = match arrive_flattened_ordinal(
                            live,
                            at,
                            generation,
                            &end.grants,
                            &mut designations,
                            end.sockets.as_ref(),
                            kind,
                            word,
                        ) {
                            Ok(ordinal) => ordinal,
                            Err(why) => return live.cut(why),
                        };
                        ordinals.push(ordinal);
                    }
                    let written = format::Value::decode(written).expect("a written result");
                    value = written.with_ordinals(&ordinals);
                    if let Some(group) =
                        group.filter(|_| !designations.is_empty() && !registry.is_null())
                    {
                        // SAFETY: the owner's own registry (the arrival's contract).
                        item_grants::designate(group, unsafe { &mut *registry }, &designations);
                    }
                }
                // Each survivor by its address: a `Shared` node, whose entry
                // ends at its release, else a connection; then the named
                // charges.
                let mut named = Vec::with_capacity(survivors.len() + charges.len());
                for &(key, amount) in survivors {
                    let name = |kind, stream, ordinal| format::SurvivorName {
                        kind,
                        stream,
                        ordinal,
                    };
                    let node = nodes(|n| {
                        n.get(&key)
                            .map(|e| name(format::SurvivorKind::Shared, e.stream, e.ordinal))
                    });
                    let posted_reg = || {
                        posted::roots(|r| {
                            r.get(&key).map(|e| {
                                name(format::SurvivorKind::Posted, e.home_stream, e.home_reg_ord)
                            })
                        })
                    };
                    let conn = || {
                        conns(|c| {
                            c.get(&key).map(|e| {
                                name(format::SurvivorKind::Connection, e.stream, e.ordinal)
                            })
                        })
                    };
                    let Some(name) = node.or_else(posted_reg).or_else(conn) else {
                        return live.cut(UNNAMED_SURVIVOR);
                    };
                    named.push(format::Survivor { name, amount });
                }
                named.extend_from_slice(charges);
                let result = format::Value::decode(&value);
                let outcome = end
                    .ending
                    .outcome()
                    .map(|_| result.expect("a written result"));
                TakeBody::encode(&format::Arrival::HelperEnd(
                    ordinal,
                    outcome,
                    end.ending.residual(),
                    end.run_grants,
                    named,
                ))
            }
            Arrival::LastRelease(conn) => {
                let Some((stream, ordinal, header, retained)) = conns(|c| {
                    c.get(&conn)
                        .map(|e| (e.stream, e.ordinal, e.header, e.retained))
                }) else {
                    return live.cut(UNNAMED_INBOX);
                };
                let unused = retained.saturating_sub(header);
                TakeBody::encode(&format::Arrival::LastRelease(
                    stream, ordinal, header, unused,
                ))
            }
            Arrival::SharedRelease(node) => {
                // The release ends the node: nothing names it after.
                let Some((stream, ordinal)) =
                    nodes(|n| n.remove(&node).map(|e| (e.stream, e.ordinal)))
                else {
                    return live.cut(UNNAMED_NODE);
                };
                live.takes.nodes.remove(&node);
                TakeBody::encode(&format::Arrival::SharedRelease(stream, ordinal))
            }
            Arrival::PostedRelease(root) => {
                let Some((home_stream, home_reg_ord)) = posted::take_posted_release(live, root)
                else {
                    return live.cut(posted::UNNAMED_POSTED);
                };
                TakeBody::encode(&format::Arrival::PostedRelease(home_stream, home_reg_ord))
            }
            Arrival::Cancel => TakeBody::encode(&format::Arrival::Cancel),
            Arrival::Unrecorded(why) => return live.cut(why),
        };
        live.take(point(pump), body);
    });
}

const UNNAMED_INBOX: &str = "a take for a connection the recording did not name";
const UNDECODED: &str = "a take whose value does not decode";
const UNNAMED_SURVIVOR: &str =
    "a helper end keeps a connection or Shared node the recording did not name";
