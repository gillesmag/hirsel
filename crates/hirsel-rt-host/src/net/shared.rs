//! NET-20: shared receives. One holder takes the bytes of many sockets, and
//! no task waits per socket.
//!
//! A shared receive keeps a sender of its holder's `u64` channel and a note.
//! The scheduler publishes the note there, between tasks, when a take would
//! find something; it does not publish again until a take has found nothing.
//! That publication is an input of the unit's event order (CONC-10), recorded
//! as a `TAKE`, and so is every take that got something: a replay reads no
//! socket.
use super::*;
use hirsel_core_net::SharedTaken;
use hirsel_rt_kernel::channel::Channel;
#[cfg(feature = "record")]
use hirsel_rt_kernel::recording::group::Group;
use hirsel_rt_kernel::tasks::shared_receives::SharedReceives;
use std::collections::BTreeMap;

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
    /// Its end was taken: errno, or 0 for the peer's end.
    done: Option<u32>,
}

struct Set {
    files: *mut host_file::Files,
    reactor: u32,
    channel: *mut Channel,
    note: u64,
    /// The next thing to take publishes the note.
    armed: bool,
    members: BTreeMap<u64, Member>,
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
            set.armed
                && set.members.values().any(|member| member.done.is_none())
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
                    && (*set.files).sockets.shared_pending(set.reactor)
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
    if matches!(errno, libc::ECONNRESET | libc::EPIPE | libc::ETIMEDOUT) {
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
                }
            }
            None => {
                (*files).tcp_routes.remove(&(carrier & !3));
            }
        }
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
        let plain = half & 3 == 1
            && !crate::udp_net::is_socket(half)
            && !crate::exec_runtime::is_proc(half)
            && !is_shared(half)
            && served_socket(context, half).is_none()
            && !(*files).tls_writes.contains_key(&(half & !3))
            && !(*files).exec_pipes.contains_key(&half)
            && !(*files).datagrams.contains_key(&half);
        let source = source(files, half);
        // A TLS stream keeps record state per half; a served socket and a
        // pipe have no descriptor in this registry.
        let plain = plain
            && source.is_none_or(|source| !(*files).tls_sessions.contains_key(&(source & !3)));
        if !plain || set.members.contains_key(&name) {
            hirsel_core_socket_drop(context, half);
            return crate::os_net::error(libc::EINVAL);
        }
        if let Some(source) = source {
            let poller = match (*files).sockets.poller() {
                Ok(poller) => poller,
                Err(e) => {
                    hirsel_core_socket_drop(context, half);
                    return crate::os_net::error(e.raw_os_error().unwrap_or(libc::EIO));
                }
            };
            if let Err(e) = (*files).sockets.shared_add(set.reactor, source, name) {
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
        let Some(member) = set.members.remove(&name) else {
            return crate::os_net::error(libc::ENOENT);
        };
        release(set.files, member.carrier);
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
        let out = std::slice::from_raw_parts_mut(buffer.data.add(buffer.len), room);
        #[cfg(feature = "record")]
        let group = hirsel_rt_kernel::tasks::current_group();
        // Each take is an in-operation take point, whatever it finds.
        #[cfg(feature = "record")]
        Group::reach(group);
        #[cfg(feature = "record")]
        let replayed = group.filter(|group| group.replaying()).map(|group| {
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
        let taken = match replayed {
            Some(taken) => taken,
            None => {
                let taken = (*set.files).sockets.shared_take(set.reactor, out);
                #[cfg(feature = "record")]
                {
                    use hirsel_tape_format::Taken;
                    let ordinal = shared_ordinal(shared);
                    let record = crate::recording::shared_taken;
                    match taken {
                        SharedTaken::Empty => {}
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
            SharedTaken::Empty => {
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
        let Some(set) = (&mut (*sets).0)[(key & !TAG_MASK) as usize].take() else {
            return;
        };
        for member in set.members.values() {
            release(set.files, member.carrier);
        }
        (*set.files).sockets.shared_close(set.reactor);
        hirsel_rt_kernel::channel::hirsel_core_sender_drop(set.channel);
    }
}
