//! NET-20: shared receives. One holder takes the bytes of many sockets, and
//! no task waits per socket.
//!
//! A shared receive keeps a sender of its holder's `u64` channel and a note.
//! The scheduler publishes the note there, between tasks, when a take would
//! find something; it does not publish again until a take has found nothing.
//! That publication is an input of the unit's event order (CONC-10), recorded
//! as a `TAKE`, and so is every take that got something: a replay reads no
//! socket.
//!
//! The holder also sends on the write halves lent to it, and no send waits.
//! A send that would block owes the half a wake: its name is the next
//! `shared_writable` once the half can take bytes, and the same note says so.
//! Each answer that took bytes or failed, and each wake, is a `TAKE` too.
use super::*;
use hirsel_core_net::{SharedSent, SharedTaken};
use hirsel_rt_kernel::channel::Channel;
#[cfg(feature = "record")]
use hirsel_rt_kernel::recording::group::Group;
use hirsel_rt_kernel::tasks::shared_receives::SharedReceives;
#[cfg(feature = "record")]
use hirsel_tape_format::Sent;
use std::collections::BTreeMap;

mod local;
mod served;
pub use local::{
    hirsel_core_host_shared_forget, hirsel_core_host_shared_reserve, hirsel_core_host_shared_watch,
};
pub use served::Completions;

/// The carrier tag of a shared receive: above every socket carrier and UDP
/// handle, below a process handle.
const TAG: u64 = 1 << 62;
const TAG_MASK: u64 = 7 << 61;

pub(crate) fn is_shared(key: u64) -> bool {
    key & TAG_MASK == TAG
}

struct Member {
    /// The read half's carrier.
    carrier: u64,
    /// Its end was taken: the failure, or 0 for the peer's end.
    done: Option<u32>,
    /// A served socket's half: its calls stand in for readiness.
    served: Option<served::Reader>,
}

/// TLS-2's guarded commit, which only a lent write half makes.
pub trait Commit {
    /// Seal all of `prefix` then `tail`, or none of it. Some(written) is the
    /// whole input committed, None is nothing sealed while earlier ciphertext
    /// still fills the slot, and `Oversize(max)` is an input the slot can
    /// never hold at once.
    fn commit(&mut self, fd: i32, prefix: &[u8], tail: &[u8]) -> Option<Outcome>;
}

struct Writer {
    /// The write half's carrier.
    carrier: u64,
    /// The holder was told a send would block: a wake is owed.
    blocked: bool,
    /// Committed TLS ciphertext is still on its way to the socket.
    flushing: bool,
    /// A served socket's half: a blocked send's bytes are with its server.
    served: Option<served::Sender>,
}

/// What one send or commit on a lent half got.
enum Answer {
    Committed(u64),
    Blocked,
    Failed(Outcome),
}

/// A failure as one word of a take: an errno, or a `NetError` case that has
/// none with its detail.
fn pack(outcome: Outcome) -> u32 {
    let IoError { tag, code } = outcome.error;
    if tag == 8 {
        code.max(1)
    } else {
        (1 << 31) | (u32::from(tag) << 24) | (code & 0xff_ffff)
    }
}

struct Set {
    files: *mut host_file::Files,
    reactor: u32,
    channel: *mut Channel,
    note: u64,
    /// The next thing to take publishes the note.
    armed: bool,
    members: BTreeMap<u64, Member>,
    writers: BTreeMap<u64, Writer>,
    served: served::Served,
    local: local::Local,
}

/// A run's shared receives by ordinal. An ordinal is never reused, so a
/// replay numbers them as the recording did.
#[derive(Default)]
pub(crate) struct Sets(Vec<Option<Box<Set>>>);

/// The running task's run's sets, made at its first shared receive; null
/// outside a task.
fn sets() -> *mut Sets {
    let slot = hirsel_rt_kernel::tasks::shared_receives();
    if slot.is_null() {
        return std::ptr::null_mut();
    }
    // SAFETY: a running task pins its run, whose shared receives are these.
    let receives = unsafe { &mut (*slot).0 }.get_or_insert_with(|| Box::<Sets>::default());
    // Only this function fills a run's slot, so the value is a `Sets`.
    (&raw mut **receives).cast()
}

impl SharedReceives for Sets {
    fn waits(&self) -> bool {
        self.0.iter().flatten().any(|set| {
            // SAFETY: the set holds a sender, which pins the channel.
            // A served member's answer is the program's own to give (FAIL-15).
            set.armed
                && (set
                    .members
                    .values()
                    .any(|member| member.done.is_none() && member.served.is_none())
                    || set.writers.values().any(|writer| {
                        (writer.blocked || writer.flushing) && writer.served.is_none()
                    })
                    || set.local.reserving())
                && unsafe { hirsel_rt_kernel::channel::open(set.channel) }
        })
    }

    unsafe fn publish(&mut self, #[cfg(feature = "record")] group: Option<Group>) -> bool {
        let mut published = false;
        #[cfg(feature = "record")]
        if let Some(group) = group.filter(|group| group.replaying()) {
            while let Some((ordinal, frame)) = crate::recording::shared_ready_due(group) {
                let set = usize::try_from(ordinal)
                    .ok()
                    .and_then(|ordinal| self.0.get_mut(ordinal))
                    .and_then(Option::as_mut);
                // SAFETY: as for a live publication.
                let delivered = set.is_some_and(|set| unsafe {
                    set.armed = false;
                    hirsel_rt_kernel::channel::deliver_note(set.channel, set.note)
                });
                if !delivered {
                    crate::recording::shared_mismatch(
                        group,
                        &frame,
                        "a wake of no shared receive with room",
                    );
                    break;
                }
                published = true;
            }
            return published;
        }
        for (ordinal, set) in self.0.iter_mut().enumerate() {
            let Some(set) = set else { continue };
            // SAFETY: the run pins its files; the set's sender pins the channel.
            unsafe {
                if set.armed
                    && ((*set.files).sockets.shared_pending(set.reactor)
                        || set.served.pending()
                        || set.local.pending())
                    && hirsel_rt_kernel::channel::deliver_note(set.channel, set.note)
                {
                    set.armed = false;
                    published = true;
                    #[cfg(feature = "record")]
                    crate::recording::shared_ready(group, ordinal as u64);
                }
            }
            let _ = ordinal;
        }
        published
    }
}

fn failed(errno: i32) -> Outcome {
    let word = errno as u32;
    if word >> 31 != 0 {
        Outcome {
            error: IoError {
                tag: (word >> 24) as u8 & 0x7f,
                code: word & 0xff_ffff,
            },
            ..Outcome::default()
        }
    } else if matches!(errno, libc::ECONNRESET | libc::EPIPE | libc::ETIMEDOUT) {
        crate::os_net::signal(5)
    } else {
        crate::os_net::error(errno)
    }
}

/// The running task's set of this carrier.
unsafe fn set_of(key: u64) -> &'static mut Set {
    // SAFETY: a live carrier names a live set of the running task's run.
    unsafe {
        (&mut (*sets()).0)[(key & !TAG_MASK) as usize]
            .as_mut()
            .unwrap_or_else(|| hirsel_rt_kernel::run_stop::stop_static(b"HostHandles"))
    }
}

/// The reactor's key for a member's carrier; None in a replay.
unsafe fn source(files: *mut host_file::Files, carrier: u64) -> Option<u64> {
    #[cfg(feature = "record")]
    {
        if hirsel_rt_kernel::tasks::current_group().is_some_and(|group| group.replaying()) {
            return None;
        }
        // SAFETY: the run pins its files.
        if let Some(tape) = unsafe { (*files).net_tape } {
            return tape.source(carrier);
        }
    }
    let _ = files;
    Some(carrier)
}

/// Close a member's read half.
unsafe fn release(files: *mut host_file::Files, carrier: u64) {
    // SAFETY: the set owned this half; the run pins its files.
    unsafe {
        match source(files, carrier) {
            Some(source) => {
                if (*files).sockets.shared_remove(source) {
                    (*files).tcp_routes.remove(&(carrier & !3));
                    (*files).tls_sessions.remove(&(source & !3));
                }
            }
            None => {
                (*files).tcp_routes.remove(&(carrier & !3));
            }
        }
    }
}

/// Close a lent write half, as its drop would.
unsafe fn release_writer(files: *mut host_file::Files, carrier: u64) {
    // SAFETY: the set owned this half; the run pins its files.
    unsafe {
        (*files).tls_writes.remove(&(carrier & !3));
        match source(files, carrier) {
            Some(source) => {
                if let Some(stream) = (*files).tls_sessions.get_mut(&(source & !3)) {
                    stream.shutdown((*files).sockets.fd(source));
                }
                if (*files).sockets.shared_unlend(source) {
                    (*files).tcp_routes.remove(&(carrier & !3));
                    (*files).tls_sessions.remove(&(source & !3));
                }
            }
            None => {
                (*files).tcp_routes.remove(&(carrier & !3));
            }
        }
    }
}

/// Whether `half`, of direction `direction`, is a stream socket's own half:
/// not a served socket's, a process pipe's or a datagram socket's.
unsafe fn stream_half(
    context: *mut Context,
    files: *mut host_file::Files,
    half: u64,
    direction: u64,
) -> bool {
    // SAFETY: the task pins its run's files.
    unsafe {
        half & 3 == direction
            && !crate::udp_net::is_socket(half)
            && !crate::exec_runtime::is_proc(half)
            && !is_shared(half)
            && served_socket(context, half).is_none()
            && !(*files).exec_pipes.contains_key(&half)
            && !(*files).datagrams.contains_key(&half)
    }
}

/// # Safety
/// A running task's context and a live, borrowed sender of a `u64` channel.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_host_shared_receive(
    context: *mut Context,
    channel: *mut Channel,
    note: u64,
    _site: u64,
) -> Outcome {
    // SAFETY: the task pins its run, its files and the borrowed sender.
    unsafe {
        let sets = sets();
        if sets.is_null() || (*context).host_files.open().is_null() {
            return DENIED;
        }
        let files = host_file::files(context);
        let set = Set {
            files,
            reactor: (*files).sockets.shared_open(),
            channel: hirsel_rt_kernel::channel::hirsel_core_channel_sender(channel),
            note,
            armed: true,
            members: BTreeMap::new(),
            writers: BTreeMap::new(),
            served: served::Served::new(),
            local: Default::default(),
        };
        let sets = &mut (*sets).0;
        sets.push(Some(Box::new(set)));
        Outcome {
            value: TAG | (sets.len() as u64 - 1),
            ..Outcome::default()
        }
    }
}

/// # Safety
/// A live shared receive and a uniquely owned read half, which is consumed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_host_shared_add(
    context: *mut Context,
    shared: u64,
    half: u64,
    name: u64,
    _site: u64,
) -> Outcome {
    // SAFETY: the task owns the half and pins its run's files.
    unsafe {
        let set = set_of(shared);
        let files = set.files;
        if let Some(provider) = served::half(context, files, half, 1)
            && !set.members.contains_key(&name)
        {
            return match set.add_served(provider, half, name) {
                Ok(reader) => {
                    set.members.insert(
                        name,
                        Member {
                            carrier: half,
                            done: None,
                            served: Some(reader),
                        },
                    );
                    Outcome::default()
                }
                Err(outcome) => {
                    hirsel_core_socket_drop(context, half);
                    outcome
                }
            };
        }
        // A pipe and a datagram socket have no stream in this registry.
        if !stream_half(context, files, half, 1) || set.members.contains_key(&name) {
            hirsel_core_socket_drop(context, half);
            return crate::os_net::error(libc::EINVAL);
        }
        if let Some(source) = source(files, half) {
            let poller = match (*files).sockets.poller() {
                Ok(poller) => poller,
                Err(e) => {
                    hirsel_core_socket_drop(context, half);
                    return crate::os_net::error(e.raw_os_error().unwrap_or(libc::EIO));
                }
            };
            // A TLS stream's bytes are its session's to open.
            let added = if (*files).tls_sessions.contains_key(&(source & !3)) {
                (*files)
                    .sockets
                    .shared_add_layered(set.reactor, source, name)
            } else {
                (*files).sockets.shared_add(set.reactor, source, name)
            };
            if let Err(e) = added {
                hirsel_core_socket_drop(context, half);
                return crate::os_net::error(e.raw_os_error().unwrap_or(libc::EIO));
            }
            hirsel_rt_kernel::tasks::attach_net(&raw mut (*files).sockets, poller);
        }
        set.members.insert(
            name,
            Member {
                carrier: half,
                done: None,
                served: None,
            },
        );
        Outcome::default()
    }
}

/// # Safety
/// A live shared receive.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_host_shared_remove(
    _context: *mut Context,
    shared: u64,
    name: u64,
    _site: u64,
) -> Outcome {
    // SAFETY: the task pins its run's files.
    unsafe {
        let set = set_of(shared);
        let Some(mut member) = set.members.remove(&name) else {
            return crate::os_net::error(libc::ENOENT);
        };
        match member.served.take() {
            Some(reader) => set.remove_served_reader(name, member.carrier, reader),
            None => release(set.files, member.carrier),
        }
        match member.done {
            Some(errno) if errno != 0 => failed(errno as i32),
            _ => Outcome::default(),
        }
    }
}

/// # Safety
/// A live shared receive and a live Bytes carrier.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_host_shared_take(
    _context: *mut Context,
    shared: u64,
    operand: *mut Buffer,
    _site: u64,
) -> Outcome {
    // SAFETY: the task pins its run's files and the carrier.
    unsafe {
        let set = set_of(shared);
        let buffer = (*operand).appendable();
        let room = buffer.capacity.saturating_sub(buffer.len);
        if room == 0 {
            return crate::os_net::error(libc::ENOBUFS);
        }
        #[cfg(any(feature = "charge-observation", feature = "unit-check"))]
        if hirsel_rt_kernel::io_sweep::synchronous(SHARED_TAKE, _site) {
            return crate::os_net::error(libc::EIO);
        }
        let out = std::slice::from_raw_parts_mut(buffer.data.add(buffer.len), room);
        #[cfg(feature = "record")]
        let group = hirsel_rt_kernel::tasks::current_group();
        // Each take is an in-operation take point, whatever it finds.
        #[cfg(feature = "record")]
        Group::reach(group);
        // A served member's server answers a replay too: nothing is recorded.
        let served = set.take_served(out);
        #[cfg(feature = "record")]
        let replayed = group
            .filter(|group| served.is_none() && group.replaying())
            .map(|group| {
                use crate::recording::Piece;
                let ordinal = shared_ordinal(shared);
                match crate::recording::shared_taken_due(group, ordinal) {
                    None => SharedTaken::Empty,
                    Some((key, Piece::Bytes(bytes), frame)) => {
                        if bytes.len() > room || !set.members.contains_key(&key) {
                            crate::recording::shared_mismatch(
                                group,
                                &frame,
                                "a take that does not fit this run",
                            );
                            return SharedTaken::Empty;
                        }
                        out[..bytes.len()].copy_from_slice(&bytes);
                        SharedTaken::Bytes {
                            key,
                            len: bytes.len(),
                        }
                    }
                    Some((key, Piece::Ended, _)) => SharedTaken::Ended { key },
                    Some((key, Piece::Failed(errno), _)) => SharedTaken::Failed {
                        key,
                        errno: errno as i32,
                    },
                }
            });
        #[cfg(not(feature = "record"))]
        let replayed: Option<SharedTaken> = None;
        let taken = match served.or(replayed) {
            Some(taken) => taken,
            None => {
                let taken = take_live(set, out);
                #[cfg(feature = "record")]
                {
                    use hirsel_tape_format::Taken;
                    let ordinal = shared_ordinal(shared);
                    let record = crate::recording::shared_taken;
                    match taken {
                        SharedTaken::Empty | SharedTaken::Readable { .. } => {}
                        SharedTaken::Bytes { key, len } => {
                            record(group, ordinal, key, Taken::Bytes(&out[..len]));
                        }
                        SharedTaken::Ended { key } => record(group, ordinal, key, Taken::Ended),
                        SharedTaken::Failed { key, errno } => {
                            record(group, ordinal, key, Taken::Failed(errno as u32));
                        }
                    }
                }
                taken
            }
        };
        let finish = |set: &mut Set, key: u64, errno: u32| {
            if let Some(member) = set.members.get_mut(&key) {
                member.done = Some(errno);
            }
            Outcome {
                value: key,
                ..Outcome::default()
            }
        };
        match taken {
            SharedTaken::Empty | SharedTaken::Readable { .. } => {
                set.armed = true;
                crate::os_net::signal(6)
            }
            SharedTaken::Bytes { key, len } => {
                (*operand).len = buffer.len + len;
                Outcome {
                    value: key,
                    written: len as u64,
                    ..Outcome::default()
                }
            }
            SharedTaken::Ended { key } => finish(set, key, 0),
            // A failure is never errno 0.
            SharedTaken::Failed { key, errno } => finish(set, key, (errno as u32).max(1)),
        }
    }
}

/// The next piece of a live set. A TLS member's bytes come through its
/// session, which may hold more than one take's worth.
unsafe fn take_live(set: &mut Set, out: &mut [u8]) -> SharedTaken {
    // SAFETY: the run pins its files, and a layered member has a session.
    unsafe {
        let files = set.files;
        loop {
            let (key, socket) = match (*files).sockets.shared_take(set.reactor, out) {
                SharedTaken::Readable { key, socket } => (key, socket),
                taken => return taken,
            };
            let fd = (*files).sockets.fd(socket);
            let stream = (*files).tls_sessions.get_mut(&(socket & !3)).unwrap();
            match stream.receive(fd, out) {
                // It read the socket dry: its next edge queues it again.
                None => {}
                Some(got) if got.error == IoError::OK && got.status == 0 && got.value != 0 => {
                    (*files).sockets.shared_requeue(socket);
                    return SharedTaken::Bytes {
                        key,
                        len: got.value as usize,
                    };
                }
                Some(got) => {
                    (*files).sockets.shared_finish(socket);
                    return if got.error == IoError::OK && got.status == 0 {
                        SharedTaken::Ended { key }
                    } else {
                        SharedTaken::Failed {
                            key,
                            errno: pack(got) as i32,
                        }
                    };
                }
            }
        }
    }
}

/// # Safety
/// A live shared receive and a uniquely owned write half, which is consumed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_host_shared_add_writer(
    context: *mut Context,
    shared: u64,
    half: u64,
    name: u64,
    _site: u64,
) -> Outcome {
    // SAFETY: the task owns the half and pins its run's files.
    unsafe {
        let set = set_of(shared);
        let files = set.files;
        if let Some(provider) = served::half(context, files, half, 2)
            && !set.writers.contains_key(&name)
        {
            set.writers.insert(
                name,
                Writer {
                    carrier: half,
                    blocked: false,
                    flushing: false,
                    served: Some(Set::lend_served(provider)),
                },
            );
            return Outcome::default();
        }
        if !stream_half(context, files, half, 2) || set.writers.contains_key(&name) {
            hirsel_core_socket_drop(context, half);
            return crate::os_net::error(libc::EINVAL);
        }
        if let Some(source) = source(files, half) {
            let lent = (*files).sockets.poller().and_then(|poller| {
                (*files).sockets.shared_lend(set.reactor, source, name)?;
                Ok(poller)
            });
            match lent {
                Ok(poller) => {
                    hirsel_rt_kernel::tasks::attach_net(&raw mut (*files).sockets, poller);
                }
                Err(e) => {
                    hirsel_core_socket_drop(context, half);
                    return crate::os_net::error(e.raw_os_error().unwrap_or(libc::EIO));
                }
            }
        }
        set.writers.insert(
            name,
            Writer {
                carrier: half,
                blocked: false,
                flushing: false,
                served: None,
            },
        );
        Outcome::default()
    }
}

/// # Safety
/// A live shared receive.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_host_shared_remove_writer(
    _context: *mut Context,
    shared: u64,
    name: u64,
    _site: u64,
) -> Outcome {
    // SAFETY: the task pins its run's files.
    unsafe {
        let set = set_of(shared);
        let Some(mut writer) = set.writers.remove(&name) else {
            return crate::os_net::error(libc::ENOENT);
        };
        match writer.served.take() {
            Some(sender) => set.remove_served_writer(name, writer.carrier, sender),
            None => release_writer(set.files, writer.carrier),
        }
        Outcome::default()
    }
}

/// One live send or commit on the lent half `name`, which the set holds.
unsafe fn send_live(set: &mut Set, name: u64, whole: bool, prefix: &[u8], tail: &[u8]) -> Answer {
    // SAFETY: the run pins its files; a live set's writer is in the registry.
    unsafe {
        let files = set.files;
        let writer = set.writers.get_mut(&name).unwrap();
        let source = source(files, writer.carrier).unwrap();
        let Some(stream) = (*files).tls_sessions.get_mut(&(source & !3)) else {
            if whole {
                return Answer::Failed(crate::os_net::error(libc::EINVAL));
            }
            return match (*files).sockets.shared_send(source, prefix, tail) {
                SharedSent::Committed(n) => Answer::Committed(n as u64),
                SharedSent::Blocked => Answer::Blocked,
                SharedSent::Failed(errno) => Answer::Failed(failed(errno)),
            };
        };
        if write_spent(files, writer.carrier) {
            return Answer::Failed(RESET);
        }
        let fd = (*files).sockets.fd(source);
        let got = if whole {
            stream.commit(fd, prefix, tail)
        } else {
            stream.send(fd, None, prefix, tail)
        };
        match got {
            None => {
                (*files).sockets.shared_arm(source);
                Answer::Blocked
            }
            Some(got) if got.error == IoError::OK && got.status == 0 => {
                // Committed plaintext is counted once, here (TLS-2). Its
                // ciphertext goes on at the half's writable edges.
                writer.flushing = stream.send(fd, None, &[], &[]).is_none();
                if writer.flushing {
                    (*files).sockets.shared_arm(source);
                }
                Answer::Committed(got.value)
            }
            Some(got) => Answer::Failed(got),
        }
    }
}

unsafe fn send(
    shared: u64,
    name: u64,
    whole: bool,
    prefix: *const Buffer,
    tail: *const Buffer,
    _site: u64,
) -> Outcome {
    // SAFETY: the task pins its run's files and both carriers for the call.
    unsafe {
        let set = set_of(shared);
        if !set.writers.contains_key(&name) {
            return crate::os_net::error(libc::ENOENT);
        }
        #[cfg(any(feature = "charge-observation", feature = "unit-check"))]
        if hirsel_rt_kernel::io_sweep::synchronous(
            if whole { SHARED_COMMIT } else { SHARED_SEND },
            _site,
        ) {
            return crate::os_net::error(libc::EIO);
        }
        let (prefix, tail) = (crate::tls::bytes(&*prefix), crate::tls::bytes(&*tail));
        #[cfg(feature = "record")]
        let group = hirsel_rt_kernel::tasks::current_group();
        // Each send is an in-operation take point, whatever it gets.
        #[cfg(feature = "record")]
        Group::reach(group);
        // A served half's server answers a replay too: nothing is recorded.
        if set.writers[&name].served.is_some() {
            return match set.send_served(name, whole, prefix, tail) {
                Answer::Committed(n) => Outcome {
                    value: n,
                    ..Outcome::default()
                },
                Answer::Blocked => {
                    set.writers.get_mut(&name).unwrap().blocked = true;
                    crate::os_net::signal(6)
                }
                Answer::Failed(outcome) => outcome,
            };
        }
        #[cfg(feature = "record")]
        let replayed = group.filter(|group| group.replaying()).map(|group| {
            let due =
                crate::recording::shared_sent_due(group, shared_ordinal(shared), |_, sent| {
                    !matches!(sent, Sent::Woke(_))
                });
            match due {
                None => Answer::Blocked,
                Some((key, Sent::Committed(n), _))
                    if key == name && n <= (prefix.len() + tail.len()) as u64 =>
                {
                    Answer::Committed(n)
                }
                Some((key, Sent::Failed(word), _)) if key == name => {
                    Answer::Failed(failed(word as i32))
                }
                Some((_, _, frame)) => {
                    crate::recording::shared_mismatch(
                        group,
                        &frame,
                        "a send that does not fit this run",
                    );
                    Answer::Blocked
                }
            }
        });
        #[cfg(not(feature = "record"))]
        let replayed: Option<Answer> = None;
        let answer = match replayed {
            Some(answer) => answer,
            None => {
                let answer = send_live(set, name, whole, prefix, tail);
                #[cfg(feature = "record")]
                {
                    let sent = match answer {
                        Answer::Committed(n) => Some(Sent::Committed(n)),
                        Answer::Blocked => None,
                        Answer::Failed(outcome) => Some(Sent::Failed(pack(outcome))),
                    };
                    if let Some(sent) = sent {
                        crate::recording::shared_sent(group, shared_ordinal(shared), name, sent);
                    }
                }
                answer
            }
        };
        match answer {
            Answer::Committed(n) => Outcome {
                value: n,
                ..Outcome::default()
            },
            Answer::Blocked => {
                set.writers.get_mut(&name).unwrap().blocked = true;
                crate::os_net::signal(6)
            }
            Answer::Failed(outcome) => outcome,
        }
    }
}

/// # Safety
/// A live shared receive and two live Bytes carriers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_host_shared_send(
    _context: *mut Context,
    shared: u64,
    name: u64,
    prefix: *const Buffer,
    tail: *const Buffer,
    _site: u64,
) -> Outcome {
    // SAFETY: as the caller promises.
    unsafe { send(shared, name, false, prefix, tail, _site) }
}

/// # Safety
/// A live shared receive and two live Bytes carriers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_host_shared_commit(
    _context: *mut Context,
    shared: u64,
    name: u64,
    prefix: *const Buffer,
    tail: *const Buffer,
    _site: u64,
) -> Outcome {
    // SAFETY: as the caller promises.
    unsafe { send(shared, name, true, prefix, tail, _site) }
}

/// The next owed wake of a live set. A TLS half's writable edge first moves
/// its committed ciphertext on, and is a wake only once the slot is empty.
unsafe fn writable_live(set: &mut Set) -> Option<u64> {
    // SAFETY: the run pins its files; a queued half is a live writer.
    unsafe {
        let files = set.files;
        loop {
            let name = (*files).sockets.shared_writable(set.reactor)?;
            let writer = set.writers.get_mut(&name).unwrap();
            let source = source(files, writer.carrier).unwrap();
            if let Some(stream) = (*files).tls_sessions.get_mut(&(source & !3)) {
                let fd = (*files).sockets.fd(source);
                if stream.send(fd, None, &[], &[]).is_none() {
                    (*files).sockets.shared_arm(source);
                    continue;
                }
                writer.flushing = false;
            }
            if writer.blocked {
                writer.blocked = false;
                return Some(name);
            }
        }
    }
}

/// # Safety
/// A live shared receive.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_host_shared_writable(
    _context: *mut Context,
    shared: u64,
    _site: u64,
) -> Outcome {
    // SAFETY: the task pins its run's files.
    unsafe {
        let set = set_of(shared);
        #[cfg(feature = "record")]
        let group = hirsel_rt_kernel::tasks::current_group();
        #[cfg(feature = "record")]
        Group::reach(group);
        // A served half's wake carries what its server said the send committed.
        if let Some((name, committed)) = set.woke_served() {
            return Outcome {
                value: name,
                written: committed,
                ..Outcome::default()
            };
        }
        #[cfg(feature = "record")]
        let replayed = group.filter(|group| group.replaying()).map(|group| {
            let due =
                crate::recording::shared_sent_due(group, shared_ordinal(shared), |_, sent| {
                    matches!(sent, Sent::Woke(_))
                });
            let (key, _, frame) = due?;
            match set.writers.get_mut(&key) {
                Some(writer) => writer.blocked = false,
                None if set.local.replayed(key) => {}
                None => {
                    crate::recording::shared_mismatch(group, &frame, "a wake of no lent half");
                    return None;
                }
            }
            Some(key)
        });
        #[cfg(not(feature = "record"))]
        let replayed: Option<Option<u64>> = None;
        let woke = match replayed {
            Some(woke) => woke,
            None => {
                let woke = set.local.wake().or_else(|| writable_live(set));
                #[cfg(feature = "record")]
                if let Some(name) = woke {
                    crate::recording::shared_sent(
                        group,
                        shared_ordinal(shared),
                        name,
                        Sent::Woke(0),
                    );
                }
                woke
            }
        };
        match woke {
            Some(name) => Outcome {
                value: name,
                ..Outcome::default()
            },
            None => {
                set.armed = true;
                crate::os_net::signal(6)
            }
        }
    }
}

#[cfg(feature = "record")]
fn shared_ordinal(key: u64) -> u64 {
    key & !TAG_MASK
}

/// A shared receive's drop: every member's read half closes and its sender
/// is released.
/// # Safety
/// The carrier's one owner, consumed here.
pub(crate) unsafe fn drop_shared(key: u64) {
    // SAFETY: the task pins its run's files; the set held one sender.
    unsafe {
        let sets = sets();
        let Some(mut set) = (&mut (*sets).0)[(key & !TAG_MASK) as usize].take() else {
            return;
        };
        for (name, mut member) in std::mem::take(&mut set.members) {
            match member.served.take() {
                Some(reader) => set.remove_served_reader(name, member.carrier, reader),
                None => release(set.files, member.carrier),
            }
        }
        for (name, mut writer) in std::mem::take(&mut set.writers) {
            match writer.served.take() {
                Some(sender) => set.remove_served_writer(name, writer.carrier, sender),
                None => release_writer(set.files, writer.carrier),
            }
        }
        set.local.clear();
        (*set.files).sockets.shared_close(set.reactor);
        hirsel_rt_kernel::channel::hirsel_core_sender_drop(set.channel);
    }
}
