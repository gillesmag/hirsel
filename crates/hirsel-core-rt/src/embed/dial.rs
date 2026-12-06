//! In-process `Dialer` effect adapter driving `std.wsock.local_server` over
//! `UnitCtx::unfunded()` and `ConnCore` (EMB-3, RUNNER-SPEC §14.11).
//!
//! One lightweight I/O thread per generation owns a single `UnitCtx::unfunded()`
//! and multiplexes all open embedded sessions' `Dial`, `Accepted`, and `Bytes`
//! connections without sockets, environment reads, or polling loops.
pub mod server;

use super::{
    abi::*,
    pipe::{End, Pipe},
    ws,
};
use hirsel_core_layout::cross::{CLIENT, SEQ};
use hirsel_rt_kernel::unit::ledger::{
    Took, UnitCtx,
    conn::{Client, Inbox, Sent},
};
use hirsel_rt_kernel::unit::packing::CrossSend;
use hirsel_rt_kernel::units_lang::ClientH;
use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
};

/// Maximum chunk the host adapter buffers per session.
pub(super) const LOCAL_CHUNK: usize = 16 * 1024;
/// Slots and bytes reserved in the host's receive connection.
pub(super) const LOCAL_ITEMS: u64 = 8;
pub(super) const LOCAL_ROOM: u64 = 64 * 1024;

/// `Bytes` crossing rows: `[0, SEQ, 1, 1]`, flat size 24 (`[ptr, len, cap]`).
const BYTES_ROWS: [[u64; 4]; 1] = [[0, SEQ, 1, 1]];
/// `Accepted` crossing rows: `to: Client[Bytes]` at offset 0 (align 8), `code: u16` at offset 8.
const ACCEPTED_ROWS: [[u64; 4]; 1] = [[0, CLIENT, 0, 0]];
/// Native record layout of `std.wsock.Dial`.
#[repr(C)]
pub(super) struct Dial {
    credential: [u64; 3],
    back: *mut ClientH,
    accept: *mut ClientH,
}

// Crossing rows follow declaration order, while the native fields are size-sorted.
pub(super) const DIAL_ROWS: [[u64; 4]; 3] = [
    [std::mem::offset_of!(Dial, back) as u64, CLIENT, 0, 0],
    [std::mem::offset_of!(Dial, accept) as u64, CLIENT, 0, 0],
    [std::mem::offset_of!(Dial, credential) as u64, SEQ, 1, 1],
];
pub(super) fn is_dialer(client: &Client) -> bool {
    client.0.stride() == size_of::<Dial>() && client.0.rows() == DIAL_ROWS
}

/// Empty wake connection rows.
const EMPTY_ROWS: [[u64; 4]; 0] = [];

#[inline]
fn round8(n: u64) -> u64 {
    n.div_ceil(8) * 8
}

/// Logical owner of a connection client outside a guest unit.
pub(super) struct OwnedClient(Option<Client>);

impl OwnedClient {
    pub fn new(client: Client) -> Self {
        Self(Some(client))
    }
    #[expect(clippy::unwrap_used, reason = "a connected dial holds its client")]
    pub(super) fn client(&self) -> &Client {
        self.0.as_ref().unwrap()
    }
}

impl Drop for OwnedClient {
    fn drop(&mut self) {
        if let Some(client) = self.0.take() {
            UnitCtx::unfunded().drop_client(client);
        }
    }
}

/// Commands sent from host threads into the generation's transport I/O thread.
pub(crate) enum TransportCmd {
    Dial {
        session: u64,
        pipe: Arc<Pipe>,
        /// The dial's `Authorization` value, empty for none.
        credential: Vec<u8>,
    },
    SendBytes {
        session: u64,
        bytes: Vec<u8>,
    },
    ResumeRead {
        session: u64,
    },
    CloseSession {
        session: u64,
    },
    Shutdown,
    /// Gate: drive a session whose reads the gate reopened.
    #[cfg(feature = "embed-gate")]
    Drive {
        session: u64,
    },
    /// Gate: decode these bytes as if the Place had sent them.
    #[cfg(feature = "embed-gate")]
    Inject {
        session: u64,
        bytes: Vec<u8>,
    },
}

struct SessionIo {
    /// Set once `Accepted(101, to)` arrives.
    to_place: Option<Client>,
    /// Inbox receiving `Bytes` chunks from the place.
    back_inbox: Inbox,
    /// Pending `Accepted` inbox while dial handshake is in flight.
    accept_inbox: Option<Inbox>,
    /// Outbound raw bytes queued for sending in <= 16 KiB chunks.
    outbound: VecDeque<Outbound>,
    pipe: Arc<Pipe>,
    decoder: ws::Decoder,
    remainder: Vec<u8>,
    cursor: usize,
    pong_pending: bool,
    eof: bool,
    write_failed: bool,
    terminal: bool,
    /// Currently waiting `send_cross` buffer pinned until `Took::Sent`.
    in_flight: Option<InFlightSend>,
    /// True when the engine asked to pause reading `back_inbox` (backpressure).
    read_paused: bool,
    /// True once `Dial` has been accepted.
    accepted: bool,
}

struct Outbound {
    bytes: Vec<u8>,
    offset: usize,
    data: bool,
}

struct InFlightSend {
    send_id: u32,
    /// Heap-pinned chunk + 24-byte `Bytes` carrier so `CrossSend` pointers stay live.
    _carrier: Box<[u64; 3]>,
}

/// Handle to the generation's in-process transport thread.
pub(crate) struct Transport {
    cmds: Arc<Mutex<VecDeque<TransportCmd>>>,
    wake_client: Arc<OwnedClient>,
    stopped: AtomicBool,
    handle: Mutex<Option<JoinHandle<()>>>,
}

impl Transport {
    pub(crate) fn spawn(dialer: OwnedClient) -> std::io::Result<Arc<Self>> {
        let mut unit = UnitCtx::unfunded();
        let (wake_inbox, wake_client) = unit.conn_open(4, 0, 0, 0, &EMPTY_ROWS);
        let wake_for_handle = Arc::new(OwnedClient::new(wake_client));
        let wake_client = wake_for_handle.clone();
        let cmds = Arc::new(Mutex::new(VecDeque::new()));
        let cmds_bg = cmds.clone();
        let join = thread::Builder::new()
            .name("hirsel-embed-io".into())
            .spawn(move || {
                run_io_loop(unit, dialer, wake_inbox, wake_client, cmds_bg);
            })?;
        Ok(Arc::new(Self {
            cmds,
            wake_client: wake_for_handle,
            stopped: AtomicBool::new(false),
            handle: Mutex::new(Some(join)),
        }))
    }

    pub(crate) fn send_cmd(&self, cmd: TransportCmd) -> bool {
        let mut cmds = self
            .cmds
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.stopped.load(Ordering::Acquire) {
            return false;
        }
        cmds.push_back(cmd);
        drop(cmds);
        self.wake();
        true
    }

    pub(crate) fn wake(&self) {
        let dummy: u8 = 0;
        let mut scratch: Option<UnitCtx> = None;
        // SAFETY: zero-byte non-blocking wake item; if the 4-slot wake inbox is
        // already full, `issue_slow` with `blocking = false` returns `Sent::Full`
        // immediately without registering any waiter on `scratch`.
        let _ = unsafe {
            UnitCtx::send_cross(
                &self.wake_client.client().0,
                CrossSend::new(&dummy),
                0,
                false,
                || scratch.get_or_insert_with(UnitCtx::unfunded),
            )
        };
    }

    pub(crate) fn shutdown_and_join(&self) {
        if !self.stopped.swap(true, Ordering::AcqRel) {
            self.cmds
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push_back(TransportCmd::Shutdown);
            self.wake();
        }
        if let Some(join) = self
            .handle
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            #[expect(
                clippy::disallowed_methods,
                reason = "teardown: the worker's panic was already reported on its own thread"
            )]
            let _ = join.join();
        }
    }
}

fn push_released(
    pending: &mut VecDeque<(Took, usize)>,
    released: Vec<hirsel_rt_kernel::unit::ledger::LedgerTake>,
) {
    for (took, ident, _) in released {
        pending.push_back((took, ident));
    }
}

fn next_take(unit: &mut UnitCtx, pending: &mut VecDeque<(Took, usize)>) -> Option<(Took, usize)> {
    if let Some(pair) = pending.pop_front() {
        return Some(pair);
    }
    unit.take().map(|(t, id, _)| (t, id))
}

fn wait_on_thread(unit: &mut UnitCtx, pending: &mut VecDeque<(Took, usize)>) -> (Took, usize) {
    loop {
        if let Some(pair) = next_take(unit, pending) {
            return pair;
        }
        // The armed port's thread wake unparks this thread's host parker.
        if unit.port.arm() {
            hirsel_rt_kernel::host::park::park(None);
        }
    }
}

#[expect(clippy::unreachable, reason = "a non-blocking dial send never waits")]
fn run_io_loop(
    mut unit: UnitCtx,
    dialer: OwnedClient,
    wake_inbox: Inbox,
    wake_client: Arc<OwnedClient>,
    cmds: Arc<Mutex<VecDeque<TransportCmd>>>,
) {
    hirsel_rt_kernel::readiness::Readies::bind(
        unit.port.clone(),
        hirsel_rt_kernel::unit::UnitKey::NONE,
        None,
    );
    let wake_key = Arc::as_ptr(&wake_inbox.0) as usize;
    let mut sessions: BTreeMap<u64, SessionIo> = BTreeMap::new();
    let mut inbox_to_session: HashMap<usize, (u64, bool)> = HashMap::new(); // (sid, is_accept)
    let mut send_to_session: HashMap<u32, u64> = HashMap::new();
    let mut sealing = Retiring::default();
    let mut pending_takes: VecDeque<(Took, usize)> = VecDeque::new();
    let mut shutting_down = false;

    loop {
        // 1. Drain pending host commands.
        loop {
            let cmd = cmds
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .pop_front();
            let Some(cmd) = cmd else { break };
            match cmd {
                TransportCmd::Shutdown => {
                    shutting_down = true;
                    break;
                }
                TransportCmd::Dial {
                    session,
                    pipe,
                    credential,
                } => {
                    let (back_inbox, back_client) =
                        unit.conn_open(LOCAL_ITEMS, 24, LOCAL_ROOM, 24, &BYTES_ROWS);
                    let (accept_inbox, accept_client) =
                        unit.conn_open(1, 16, 0, 16, &ACCEPTED_ROWS);
                    let back_ptr = ClientH::publish(back_client);
                    let accept_ptr = ClientH::publish(accept_client);
                    let dial = Dial {
                        credential: [
                            credential.as_ptr() as u64,
                            credential.len() as u64,
                            credential.capacity() as u64,
                        ],
                        back: back_ptr,
                        accept: accept_ptr,
                    };
                    // SAFETY: the published clients and credential remain live through
                    // this non-blocking send on the captured Dial connection.
                    let sent = unsafe {
                        UnitCtx::send_cross(
                            &dialer.client().0,
                            CrossSend::new(std::ptr::from_ref(&dial).cast()),
                            round8(credential.len() as u64),
                            false,
                            || &mut unit,
                        )
                    };
                    match sent {
                        Sent::Accepted => {
                            let back_key = Arc::as_ptr(&back_inbox.0) as usize;
                            let acc_key = Arc::as_ptr(&accept_inbox.0) as usize;
                            inbox_to_session.insert(back_key, (session, false));
                            inbox_to_session.insert(acc_key, (session, true));
                            sessions.insert(
                                session,
                                SessionIo {
                                    to_place: None,
                                    back_inbox,
                                    accept_inbox: Some(accept_inbox),
                                    outbound: VecDeque::new(),
                                    decoder: ws::Decoder::new(pipe.max),
                                    pipe,
                                    remainder: Vec::new(),
                                    cursor: 0,
                                    eof: false,
                                    write_failed: false,
                                    terminal: false,
                                    pong_pending: false,
                                    in_flight: None,
                                    read_paused: false,
                                    accepted: false,
                                },
                            );
                        }
                        Sent::Closed(_) | Sent::Full(_) | Sent::Bounds => {
                            // Release both unsent clients.
                            // SAFETY: `send_cross` did not take ownership on refusal.
                            unsafe {
                                let b = ClientH::take(back_ptr);
                                let a = ClientH::take(accept_ptr);
                                push_released(&mut pending_takes, unit.drop_client(b));
                                push_released(&mut pending_takes, unit.drop_client(a));
                            }
                            sealing.seal(&mut unit, accept_inbox, true, Some(pipe.clone()));
                            sealing.seal(&mut unit, back_inbox, false, Some(pipe.clone()));
                            pipe.end(End::new(HIRSEL_END_REFUSED, 503), false);
                        }
                        Sent::Waiting(_) => unreachable!("non-blocking dial send"),
                    }
                }
                TransportCmd::SendBytes { session, bytes } => {
                    if let Some(sio) = sessions.get_mut(&session) {
                        sio.outbound.push_back(Outbound {
                            bytes,
                            offset: 0,
                            data: true,
                        });
                        drive(
                            &mut unit,
                            session,
                            sio,
                            &mut send_to_session,
                            &mut pending_takes,
                        );
                    }
                }
                TransportCmd::ResumeRead { session } => {
                    if let Some(sio) = sessions.get_mut(&session) {
                        sio.read_paused = false;
                        drive(
                            &mut unit,
                            session,
                            sio,
                            &mut send_to_session,
                            &mut pending_takes,
                        );
                    }
                }
                #[cfg(feature = "embed-gate")]
                TransportCmd::Drive { session } => {
                    if let Some(sio) = sessions.get_mut(&session) {
                        drive(
                            &mut unit,
                            session,
                            sio,
                            &mut send_to_session,
                            &mut pending_takes,
                        );
                    }
                }
                #[cfg(feature = "embed-gate")]
                TransportCmd::Inject { session, bytes } => {
                    if let Some(sio) = sessions.get_mut(&session) {
                        sio.remainder.extend_from_slice(&bytes);
                        drive(
                            &mut unit,
                            session,
                            sio,
                            &mut send_to_session,
                            &mut pending_takes,
                        );
                    }
                }
                TransportCmd::CloseSession { session } => {
                    if let Some(mut sio) = sessions.remove(&session) {
                        if sio.in_flight.is_none()
                            && sio.outbound.front().is_none_or(|frame| frame.offset == 0)
                            && let Ok(bytes) = ws::encode(ws::OP_CLOSE, &1000u16.to_be_bytes())
                        {
                            sio.outbound.clear();
                            sio.outbound.push_back(Outbound {
                                bytes,
                                offset: 0,
                                data: false,
                            });
                            pump_outbound(
                                &mut unit,
                                session,
                                &mut sio,
                                &mut send_to_session,
                                &mut pending_takes,
                            );
                        }
                        cleanup_session(
                            &mut unit,
                            sio,
                            &mut inbox_to_session,
                            &mut send_to_session,
                            &mut sealing,
                            &mut pending_takes,
                        );
                    }
                }
            }
        }
        if shutting_down {
            break;
        }

        // 2. Drain any ready arrivals on `unit` non-blockingly, then wait for next arrival.
        let mut progressed = false;
        while let Some((took, ident)) = next_take(&mut unit, &mut pending_takes) {
            progressed = true;
            handle_took(
                &mut unit,
                took,
                ident,
                wake_key,
                &wake_inbox,
                &mut sessions,
                &mut inbox_to_session,
                &mut send_to_session,
                &mut sealing,
                &mut pending_takes,
            );
        }
        // A failed write terminates even if the peer keeps its return channel.
        // Earlier close-frame arrivals have now reached their inbox.
        for (&sid, sio) in sessions.iter_mut().filter(|(_, sio)| sio.write_failed) {
            sio.write_failed = false;
            sio.eof = true;
            drive(
                &mut unit,
                sid,
                sio,
                &mut send_to_session,
                &mut pending_takes,
            );
        }
        // End records remain available in the host table. Release the peer
        // connection immediately, even when the host retains the handle.
        for (_, sio) in sessions.extract_if(.., |_, sio| sio.terminal) {
            cleanup_session(
                &mut unit,
                sio,
                &mut inbox_to_session,
                &mut send_to_session,
                &mut sealing,
                &mut pending_takes,
            );
        }
        if progressed || !pending_takes.is_empty() {
            continue;
        }
        // Check if any command arrived while draining.
        if !cmds
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_empty()
        {
            continue;
        }
        let (took, ident) = wait_on_thread(&mut unit, &mut pending_takes);
        handle_took(
            &mut unit,
            took,
            ident,
            wake_key,
            &wake_inbox,
            &mut sessions,
            &mut inbox_to_session,
            &mut send_to_session,
            &mut sealing,
            &mut pending_takes,
        );
    }

    // Teardown: close every remaining session, wake inbox, and dialer client.
    for (_, sio) in sessions {
        cleanup_session(
            &mut unit,
            sio,
            &mut inbox_to_session,
            &mut send_to_session,
            &mut sealing,
            &mut pending_takes,
        );
    }
    sealing.seal(&mut unit, wake_inbox, false, None);
    // The wake inbox has no retained pipe. The dialer's release is posted to its Place owner.
    drop(wake_client);
    drop(dialer);
    while !sealing.pending.is_empty() {
        let (took, ident) = wait_on_thread(&mut unit, &mut pending_takes);
        if matches!(took, Took::SealAnswer) {
            sealing.clean(&mut unit, ident, &mut pending_takes);
        }
    }
}

#[derive(Default)]
struct Retiring {
    pending: HashMap<usize, (Inbox, bool)>,
    retained: HashMap<usize, (Inbox, Arc<Pipe>)>,
}

impl Retiring {
    fn seal(&mut self, unit: &mut UnitCtx, inbox: Inbox, accept: bool, pipe: Option<Arc<Pipe>>) {
        let key = Arc::as_ptr(&inbox.0) as usize;
        if let Some(pipe) = pipe {
            self.retained.insert(key, (Inbox(inbox.0.clone()), pipe));
        }
        unit.seal(&inbox);
        self.pending.insert(key, (inbox, accept));
    }

    fn clean(&mut self, unit: &mut UnitCtx, key: usize, pending: &mut VecDeque<(Took, usize)>) {
        let Some((inbox, accept)) = self.pending.remove(&key) else {
            return;
        };
        if accept {
            while inbox
                .receive_cross(|_, flat, _, _| {
                    // SAFETY: a queued Accepted transfers its client to this reader.
                    let client =
                        unsafe { ClientH::take(flat.cast::<*mut ClientH>().read_unaligned()) };
                    push_released(pending, unit.drop_client(client));
                    Ok::<(), ()>(())
                })
                .is_some()
            {}
        }
        let (_, released) = unit.clean(&inbox);
        push_released(pending, released);
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_took(
    unit: &mut UnitCtx,
    took: Took,
    ident: usize,
    wake_key: usize,
    wake_inbox: &Inbox,
    sessions: &mut BTreeMap<u64, SessionIo>,
    inbox_to_session: &mut HashMap<usize, (u64, bool)>,
    send_to_session: &mut HashMap<u32, u64>,
    sealing: &mut Retiring,
    pending_takes: &mut VecDeque<(Took, usize)>,
) {
    match took {
        Took::SealAnswer => {
            sealing.clean(unit, ident, pending_takes);
        }
        Took::LastRelease => {
            sealing.retained.remove(&ident);
        }
        Took::Item => {
            let conn = ident;
            if conn == wake_key {
                while wake_inbox
                    .receive_cross(|_, _, _, _| Ok::<(), ()>(()))
                    .is_some()
                {}
                return;
            }
            let Some(&(sid, is_accept)) = inbox_to_session.get(&conn) else {
                return;
            };
            if is_accept {
                let outcome = {
                    let Some(sio) = sessions.get_mut(&sid) else {
                        return;
                    };
                    let Some(acc) = sio.accept_inbox.as_ref() else {
                        return;
                    };
                    let mut parsed: Option<(u16, Client)> = None;
                    let _ = acc.receive_cross(|_, flat, _, _| {
                        // SAFETY: `std.wsock.Accepted` has `to: *mut ClientH` at 0, `code: u16` at 8.
                        unsafe {
                            let to_ptr = flat.cast::<*mut ClientH>().read_unaligned();
                            let code = flat.add(8).cast::<u16>().read_unaligned();
                            let client = ClientH::take(to_ptr);
                            parsed = Some((code, client));
                        }
                        Ok::<(), ()>(())
                    });
                    parsed
                };
                if let Some((code, to_client)) = outcome {
                    if code == 101 {
                        if let Some(sio) = sessions.get_mut(&sid) {
                            sio.to_place = Some(to_client);
                            sio.accepted = true;
                            sio.pipe.connected();
                            if let Some(acc) = sio.accept_inbox.take() {
                                let acc_key = Arc::as_ptr(&acc.0) as usize;
                                inbox_to_session.remove(&acc_key);
                                sealing.seal(unit, acc, true, Some(sio.pipe.clone()));
                            }
                            drive(unit, sid, sio, send_to_session, pending_takes);
                        } else {
                            push_released(pending_takes, unit.drop_client(to_client));
                        }
                    } else {
                        push_released(pending_takes, unit.drop_client(to_client));
                        if let Some(sio) = sessions.remove(&sid) {
                            sio.pipe
                                .end(End::new(HIRSEL_END_REFUSED, u32::from(code)), false);
                            cleanup_session(
                                unit,
                                sio,
                                inbox_to_session,
                                send_to_session,
                                sealing,
                                pending_takes,
                            );
                        }
                    }
                }
            } else if let Some(sio) = sessions.get_mut(&sid) {
                drive(unit, sid, sio, send_to_session, pending_takes);
            }
        }
        Took::Close => {
            let conn = ident;
            let Some(&(sid, is_accept)) = inbox_to_session.get(&conn) else {
                return;
            };
            if is_accept {
                let not_accepted = sessions.get(&sid).is_some_and(|s| !s.accepted);
                if not_accepted && let Some(sio) = sessions.remove(&sid) {
                    sio.pipe.end(End::new(HIRSEL_END_REFUSED, 503), false);
                    cleanup_session(
                        unit,
                        sio,
                        inbox_to_session,
                        send_to_session,
                        sealing,
                        pending_takes,
                    );
                }
            } else if let Some(sio) = sessions.get_mut(&sid) {
                sio.eof = true;
                drive(unit, sid, sio, send_to_session, pending_takes);
            }
        }
        Took::Accepted(id) => {
            if let Some(sid) = send_to_session.remove(&id) {
                if let Some(sio) = sessions.get_mut(&sid) {
                    sio.in_flight = None;
                    drive(unit, sid, sio, send_to_session, pending_takes);
                }
            }
        }
        Took::Closed(id) => {
            // A rejected crossing has an empty ledger value even after hangup.
            drop(unit.closed_value(id));
            if let Some(sid) = send_to_session.remove(&id) {
                if let Some(sio) = sessions.get_mut(&sid) {
                    sio.in_flight = None;
                    sio.fail_write(unit, pending_takes);
                    drive(unit, sid, sio, send_to_session, pending_takes);
                }
            }
        }
        _ => {}
    }
}

impl SessionIo {
    fn fail_write(&mut self, unit: &mut UnitCtx, pending_takes: &mut VecDeque<(Took, usize)>) {
        self.outbound.clear();
        self.pong_pending = false;
        self.pipe.close_writer();
        self.write_failed = true;
        if let Some(client) = self.to_place.take() {
            push_released(pending_takes, unit.drop_client(client));
        }
    }
}

fn drive(
    unit: &mut UnitCtx,
    sid: u64,
    sio: &mut SessionIo,
    sends: &mut HashMap<u32, u64>,
    pending_takes: &mut VecDeque<(Took, usize)>,
) {
    step(unit, sid, sio, sends, pending_takes);
    #[cfg(feature = "embed-gate")]
    {
        let outbound: usize = sio.outbound.iter().map(|o| o.bytes.capacity()).sum();
        let held = sio.remainder.capacity() + sio.decoder.held() + outbound;
        sio.pipe
            .gate
            .observe(held as u64 + sio.pipe.staged_capacity());
    }
}

fn step(
    unit: &mut UnitCtx,
    sid: u64,
    sio: &mut SessionIo,
    sends: &mut HashMap<u32, u64>,
    pending_takes: &mut VecDeque<(Took, usize)>,
) {
    if !sio.accepted || sio.terminal {
        return;
    }
    loop {
        pump_outbound(unit, sid, sio, sends, pending_takes);
        if sio.read_paused || sio.pong_pending || sio.terminal || sio.pipe.reads_closed() {
            return;
        }
        if sio.cursor == sio.remainder.len() {
            sio.remainder.clear();
            sio.cursor = 0;
            let received = sio.back_inbox.receive_cross(|_, flat, content, _| {
                // SAFETY: the crossing row describes a Bytes value with its length at offset 8.
                let len = unsafe { flat.add(8).cast::<u64>().read_unaligned() } as usize;
                if len > LOCAL_CHUNK {
                    return Err(1009u16);
                }
                if len != 0 {
                    sio.remainder.try_reserve_exact(len).map_err(|_| 1011u16)?;
                    // SAFETY: the connection owns len bytes for this receive.
                    sio.remainder
                        .extend_from_slice(unsafe { std::slice::from_raw_parts(content, len) });
                }
                Ok(())
            });
            match received {
                None => {
                    if sio.eof {
                        sio.pipe.end(End::new(HIRSEL_END_PEER, 1006), false);
                        sio.terminal = true;
                    }
                    return;
                }
                Some(Err(code)) => {
                    sio.pipe
                        .end(End::new(HIRSEL_END_PROTOCOL, u32::from(code)), false);
                    sio.terminal = true;
                    return;
                }
                Some(Ok(_)) => {}
            }
        }
        let mut input = &sio.remainder[sio.cursor..];
        let event = sio.decoder.next(&mut input);
        sio.cursor = sio.remainder.len() - input.len();
        match event {
            Ok(None) => {}
            Ok(Some(ws::Event::Binary(bytes))) => {
                sio.pipe.stage(bytes);
                sio.read_paused = true;
            }
            Ok(Some(ws::Event::Ping(_))) if sio.to_place.is_none() => {}
            Ok(Some(ws::Event::Ping(payload))) => match ws::encode(ws::OP_PONG, &payload) {
                Ok(bytes) => {
                    sio.pong_pending = true;
                    sio.outbound.push_back(Outbound {
                        bytes,
                        offset: 0,
                        data: false,
                    });
                }
                Err(()) => {
                    sio.pipe.end(End::new(HIRSEL_END_PROTOCOL, 1011), false);
                    sio.terminal = true;
                }
            },
            Ok(Some(ws::Event::Close(code, reason))) => {
                let mut end = End::new(HIRSEL_END_PEER, code.into());
                if !reason.is_empty() {
                    end.reason = Some(reason.into());
                }
                sio.pipe.end(end, false);
                sio.terminal = true;
            }
            Err(code) => {
                sio.pipe
                    .end(End::new(HIRSEL_END_PROTOCOL, code.into()), false);
                sio.terminal = true;
            }
        }
    }
}

fn pump_outbound(
    unit: &mut UnitCtx,
    sid: u64,
    sio: &mut SessionIo,
    sends: &mut HashMap<u32, u64>,
    pending_takes: &mut VecDeque<(Took, usize)>,
) {
    if sio.in_flight.is_some() {
        return;
    }
    let Some(to) = &sio.to_place else {
        return;
    };
    // The Place chooses the receive connection's room. Each send occupies
    // a whole number of eight-byte words in it.
    let limit = (to.0.room() & !7).min(LOCAL_CHUNK as u64) as usize;
    if limit == 0 {
        sio.fail_write(unit, pending_takes);
        return;
    }
    while let Some(frame) = sio.outbound.front_mut() {
        if frame.offset == frame.bytes.len() {
            if frame.data {
                sio.pipe.sent();
            } else {
                sio.pong_pending = false;
            }
            sio.outbound.pop_front();
            continue;
        }
        let chunk = &frame.bytes[frame.offset..];
        let len = chunk.len().min(limit);
        let carrier = Box::new([chunk.as_ptr() as u64, len as u64, len as u64]);
        // SAFETY: the outbound frame owns this allocation until completion or withdrawal.
        let sent = unsafe {
            UnitCtx::send_cross(
                &to.0,
                CrossSend::new(carrier.as_ptr().cast()),
                round8(len as u64),
                true,
                || unit,
            )
        };
        frame.offset += len;
        match sent {
            Sent::Accepted => {}
            Sent::Waiting(send_id) => {
                sends.insert(send_id, sid);
                sio.in_flight = Some(InFlightSend {
                    send_id,
                    _carrier: carrier,
                });
                return;
            }
            Sent::Closed(_) | Sent::Full(_) | Sent::Bounds => {
                // Synchronous rejection returns the value directly. Only a waiting send has a settlement ID.
                sio.fail_write(unit, pending_takes);
                return;
            }
        }
    }
}

fn cleanup_session(
    unit: &mut UnitCtx,
    mut sio: SessionIo,
    inbox_to_session: &mut HashMap<usize, (u64, bool)>,
    send_to_session: &mut HashMap<u32, u64>,
    sealing: &mut Retiring,
    pending_takes: &mut VecDeque<(Took, usize)>,
) {
    if let Some(inflight) = sio.in_flight.take() {
        if let Some(to) = sio.to_place.as_ref() {
            let _ = unit.withdraw(&to.0, inflight.send_id);
        }
        send_to_session.remove(&inflight.send_id);
    }
    if let Some(to) = sio.to_place.take() {
        push_released(pending_takes, unit.drop_client(to));
    }
    if let Some(acc) = sio.accept_inbox.take() {
        let k = Arc::as_ptr(&acc.0) as usize;
        inbox_to_session.remove(&k);
        sealing.seal(unit, acc, true, Some(sio.pipe.clone()));
    }
    let bk = Arc::as_ptr(&sio.back_inbox.0) as usize;
    inbox_to_session.remove(&bk);
    sealing.seal(unit, sio.back_inbox, false, Some(sio.pipe));
}
