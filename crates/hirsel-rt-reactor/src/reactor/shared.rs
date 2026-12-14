//! Shared receives: one taker for the bytes of many sockets.
//!
//! A shared receive owns the read half of each socket added to it. Its holder
//! takes `(socket, bytes)` one piece at a time, in the order the pieces
//! became available, and no task waits per socket.
//!
//! On io_uring each member has a multishot receive over the ring's provided
//! buffers ([`super::uring::recv`]); a take copies one completion's bytes out
//! and gives its buffer back. On a readiness poller a member is queued at its
//! readable edge and a take reads it without waiting; a member that filled
//! the caller's buffer goes to the back of the queue, so a socket that always
//! has bytes cannot keep the others from being read.
//!
//! The holder also sends without waiting on the write halves lent to it. A
//! send that would block arms the half, and the half's next writable edge
//! queues its name once, however many edges follow.
use super::*;
use hirsel_core_net::tcp_options::{RxStamp, TimestampConfig, TxStamp};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

mod detach;
mod ready;
mod stamps;
pub use detach::SharedDetached;
pub use ready::{SharedReady, SharedReadyQueue};
use stamps::drain_tx_errqueue_for_set;

pub(super) struct Member {
    set: u32,
    user: u64,
    queued: bool,
    done: bool,
    receive: Option<u64>,
    /// Its bytes pass through a session the holder keeps: a take names the
    /// readable socket and reads nothing.
    layered: bool,
    paused: bool,
}

pub(super) struct Writer {
    pub(super) set: u32,
    pub(super) user: u64,
    /// A send would block: its next writable edge is wanted.
    armed: bool,
    queued: bool,
}

impl Writer {
    /// A writable or failed edge of the write half `key`. An edge nobody
    /// armed is not a wake, and a queued one is not queued again.
    fn writable(&mut self, key: u64, sets: &mut BTreeMap<u32, Set>, waiting: &mut usize) {
        if self.armed && !self.queued {
            self.armed = false;
            self.queued = true;
            *waiting -= 1;
            let set = sets.get_mut(&self.set).unwrap();
            set.writable.push_back(key);
            set.mark_ready();
        }
    }
}

impl Member {
    fn readable(&mut self, key: u64, sets: &mut BTreeMap<u32, Set>) {
        if self.receive.is_none() && !self.queued && !self.done && !self.paused {
            self.queued = true;
            sets.get_mut(&self.set).unwrap().push_readable(key);
        }
    }
}

struct Set {
    notify: Option<SharedReady>,
    ready: VecDeque<u64>,
    writable: VecDeque<u64>,
    tx_stamps: VecDeque<TxStamp>,
    tx_stamps_dropped: u64,
    tx_stamp_queue: usize,
    tx_stamp_batch: usize,
    errqueue_reschedule: VecDeque<u64>,
    #[cfg(target_os = "linux")]
    arrivals: Arc<uring::recv::Arrivals>,
    #[cfg(target_os = "linux")]
    try_ready_first: bool,
}

impl Set {
    fn new(notify: Option<SharedReady>) -> Self {
        let ts = crate::timestamp_settings().unwrap_or(crate::TimestampSettings::DEFAULT);
        Self {
            #[cfg(target_os = "linux")]
            arrivals: Arc::new(uring::recv::Arrivals::new(notify.clone())),
            notify,
            ready: VecDeque::new(),
            writable: VecDeque::new(),
            tx_stamps: VecDeque::new(),
            tx_stamps_dropped: 0,
            tx_stamp_queue: ts.tx_stamp_queue as usize,
            tx_stamp_batch: ts.tx_stamp_batch as usize,
            errqueue_reschedule: VecDeque::new(),
            #[cfg(target_os = "linux")]
            try_ready_first: false,
        }
    }

    fn mark_ready(&self) {
        if let Some(notify) = &self.notify {
            notify.mark();
        }
    }

    fn push_readable(&mut self, key: u64) {
        self.ready.push_back(key);
        self.mark_ready();
    }

    fn push_tx_stamp(&mut self, stamp: TxStamp) {
        if self.tx_stamps.len() >= self.tx_stamp_queue {
            self.tx_stamps_dropped = self.tx_stamps_dropped.saturating_add(1);
        } else {
            self.tx_stamps.push_back(stamp);
            self.mark_ready();
        }
    }
}

/// Opening the first shared receive installs its edge and teardown code.
/// Before then both indexes are empty and have no storage to release.
#[derive(Default)]
pub(super) struct Sets {
    entries: ManuallyDrop<BTreeMap<u32, Set>>,
    errqueue_pending: ManuallyDrop<BTreeSet<u32>>,
    operations: Option<&'static Operations>,
}

struct Operations {
    readable: fn(&mut Member, u64, &mut BTreeMap<u32, Set>),
    writable: fn(&mut Writer, u64, &mut BTreeMap<u32, Set>, &mut usize),
    drain_tx_errqueue: fn(&mut Sets, u32, u64, u64, i32, TimestampConfig) -> i32,
    drain_rescheduled: fn(&mut Sockets),
    close_all: fn(&mut Sockets),
    release_entries: fn(&mut Sets),
}

impl Sets {
    fn forget_writer(&mut self, writer: &Writer, key: u64) {
        let set = self.entries.get_mut(&writer.set).unwrap();
        if writer.queued {
            set.writable.retain(|&queued| queued != key);
        }
        set.tx_stamps.retain(|stamp| stamp.key != writer.user);
        set.errqueue_reschedule.retain(|&queued| queued != key);
        if set.errqueue_reschedule.is_empty() {
            self.errqueue_pending.remove(&writer.set);
        }
    }

    pub(super) fn readable(&mut self, member: &mut Member, key: u64) {
        let operations = self.operations.unwrap();
        (operations.readable)(member, key, &mut self.entries);
    }

    pub(super) fn writable(&mut self, writer: &mut Writer, key: u64, waiting: &mut usize) {
        let operations = self.operations.unwrap();
        (operations.writable)(writer, key, &mut self.entries, waiting);
    }

    pub(super) fn drain_tx_errqueue(
        &mut self,
        set_id: u32,
        writer_key: u64,
        user: u64,
        fd: i32,
        config: TimestampConfig,
    ) -> i32 {
        let operations = self.operations.unwrap();
        (operations.drain_tx_errqueue)(self, set_id, writer_key, user, fd, config)
    }

    pub(super) fn has_errqueue_pending(&self) -> bool {
        !self.errqueue_pending.is_empty()
    }

    pub(super) fn drain_rescheduled(sockets: &mut Sockets) {
        if let Some(operations) = sockets.sets.operations {
            (operations.drain_rescheduled)(sockets);
        }
    }
}

impl Drop for Sets {
    fn drop(&mut self) {
        if let Some(operations) = self.operations {
            (operations.release_entries)(self);
        }
    }
}

/// One take from a shared receive. `key` is the name the socket was added
/// under.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SharedTaken {
    Empty,
    Bytes {
        key: u64,
        len: usize,
    },
    Ended {
        key: u64,
    },
    Failed {
        key: u64,
        errno: i32,
    },
    /// A layered socket is readable: the holder reads `socket` through its
    /// session, then requeues it if the session may hold more.
    Readable {
        key: u64,
        socket: u64,
    },
}

/// One send on a lent write half. It never waits.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SharedSent {
    Committed(usize),
    /// The socket took nothing. The half is armed: its name is queued when
    /// the socket can take bytes again.
    Blocked,
    Failed(i32),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SharedSentStamped {
    /// Committed `len` bytes; `seq` is the wrapping `u32` byte-offset `tskey` of the last byte.
    Committed {
        len: usize,
        seq: u32,
    },
    Blocked,
    Invalid,
    Unsupported,
    Failed(i32),
}

fn slot_of(key: u64) -> usize {
    ((key >> 2) as u32) as usize
}

impl Sockets {
    pub fn shared_open(&mut self) -> u32 {
        self.open_shared(None)
    }

    pub fn shared_open_with_ready(&mut self, ready: SharedReady) -> u32 {
        self.open_shared(Some(ready))
    }

    fn open_shared(&mut self, ready: Option<SharedReady>) -> u32 {
        self.sets.operations = Some(&Operations {
            readable: Member::readable,
            writable: Writer::writable,
            drain_tx_errqueue: drain_tx_errqueue_for_set,
            drain_rescheduled: Self::shared_drain_rescheduled_errqueues,
            close_all: Self::shared_close_all,
            release_entries: |sets| {
                drop(std::mem::take(&mut *sets.entries));
                drop(std::mem::take(&mut *sets.errqueue_pending));
            },
        });
        let entries = &mut self.sets.entries;
        let set = entries
            .last_key_value()
            .map_or(Some(0), |(&last, _)| last.checked_add(1))
            .unwrap_or_else(|| {
                (0..u32::MAX)
                    .find(|id| !entries.contains_key(id))
                    .expect("shared receive slots exhausted")
            });
        entries.insert(set, Set::new(ready));
        set
    }

    pub fn shared_close(&mut self, set: u32) {
        for index in 0..self.slots.len() {
            let slot = &self.slots[index];
            let key = (u64::from(slot.generation) << 34) | ((index as u64) << 2) | 1;
            let member = slot.record.as_ref().and_then(|r| r.shared.as_ref());
            if member.is_some_and(|member| member.set == set) {
                self.shared_remove(key);
            }
            let writer = self.slots[index]
                .record
                .as_ref()
                .and_then(|r| r.lent.as_ref());
            if writer.is_some_and(|writer| writer.set == set) {
                self.shared_unlend(key ^ 3);
            }
        }
        self.sets.errqueue_pending.remove(&set);
        if let Some(entry) = self.sets.entries.remove(&set)
            && let Some(ready) = entry.notify
        {
            ready.close();
        }
    }

    pub(super) fn close_shared(&mut self) {
        if let Some(operations) = self.sets.operations {
            (operations.close_all)(self);
        }
    }

    fn shared_close_all(&mut self) {
        while let Some((&set, _)) = self.sets.entries.last_key_value() {
            self.shared_close(set);
        }
    }

    /// Give the read half `key` to `set` under the name `user`. Bytes already
    /// received on it are taken first.
    pub fn shared_add(&mut self, set: u32, key: u64, user: u64) -> io::Result<()> {
        self.shared_add_member(set, key, user, false, true)
    }

    /// As `shared_add`, for a read half whose bytes the holder reads through
    /// its own session: a take answers `Readable` and reads nothing.
    pub fn shared_add_layered(&mut self, set: u32, key: u64, user: u64) -> io::Result<()> {
        self.shared_add_member(set, key, user, true, false)
    }

    /// Credit-controlled raw and TLS members use readability on every backend.
    /// No receive can run ahead of the taker's current allowance.
    pub fn shared_add_bounded(
        &mut self,
        set: u32,
        key: u64,
        user: u64,
        layered: bool,
    ) -> io::Result<()> {
        self.shared_add_member(set, key, user, layered, false)
    }

    fn shared_add_member(
        &mut self,
        set: u32,
        key: u64,
        user: u64,
        layered: bool,
        prefetch: bool,
    ) -> io::Result<()> {
        assert_eq!(key & 3, 1, "a shared receive takes a read half");
        self.register(key)?;
        // `io_uring` `RecvMulti` cannot return `cmsg` ancillary timestamps, so RX-stamped
        // members use readiness mode (`recvmsg`) identically across io_uring and epoll.
        let rx_stamped = self
            .record(key)
            .tcp
            .as_ref()
            .and_then(|tcp| tcp.options.stamps)
            .is_some_and(|stamps| stamps.mask.rx);
        let prefetch = prefetch && !rx_stamped;
        let mut member = Member {
            set,
            user,
            queued: false,
            done: false,
            receive: None,
            layered,
            paused: false,
        };
        #[cfg(not(target_os = "linux"))]
        let _ = prefetch;
        #[cfg(target_os = "linux")]
        if prefetch {
            let index = slot_of(key);
            let tag =
                Self::registration_tag(self.shared_unit(), index, self.slots[index].generation);
            let record = self.record(key);
            let (poller, owner) = self.home(record.home);
            if let Backend::Uring(ring) = &poller.backend {
                let arrivals = self.sets.entries[&set].arrivals.clone();
                member.receive =
                    Some(ring.receive_add(tag, key, record.home, record.fd.clone(), arrivals)?);
                // The receive reports what arrives; the poll keeps the rest.
                ring.set_interest(tag, crate::ready::Ready::WRITABLE.poll_mask());
                poller.submit_or_wake(owner);
            }
        }
        if member.receive.is_none() {
            member.queued = true;
            self.sets.entries.get_mut(&set).unwrap().push_readable(key);
        }
        self.record_mut(key).shared = Some(member);
        self.waiting += 1;
        Ok(())
    }

    fn take_shared_member(&mut self, key: u64) -> Option<Member> {
        let member = self.record_mut(key).shared.take()?;
        self.waiting -= 1;
        if member.queued {
            let set = self.sets.entries.get_mut(&member.set).unwrap();
            set.ready.retain(|&queued| queued != key);
        }
        Some(member)
    }

    /// Take the read half `key` out of its shared receive and close it. Bytes
    /// received on it and not yet taken are dropped. Returns whether the
    /// socket's last half closed.
    pub fn shared_remove(&mut self, key: u64) -> bool {
        let Some(member) = self.take_shared_member(key) else {
            return false;
        };
        #[cfg(not(target_os = "linux"))]
        let _ = member;
        #[cfg(target_os = "linux")]
        if let Some(receive) = member.receive {
            let index = slot_of(key);
            let tag =
                Self::registration_tag(self.shared_unit(), index, self.slots[index].generation);
            let record = self.record(key);
            let (poller, owner) = self.home(record.home);
            let Backend::Uring(ring) = &poller.backend else {
                unreachable!()
            };
            ring.receive_remove(receive);
            // The ring gives back every buffer it completes from here on, so
            // this drops the socket's last queued arrivals.
            let arrivals = &self.sets.entries[&member.set].arrivals;
            let mut dropped = Vec::new();
            arrivals.queue().retain(|arrival| {
                if arrival.socket == key {
                    dropped.extend(arrival.buffer);
                }
                arrival.socket != key
            });
            for buffer in dropped {
                ring.receive_return(buffer);
            }
            if record.owners & !(1 << 1) != 0 {
                ring.set_interest(tag, sys::INTEREST);
            }
            poller.submit_or_wake(owner);
        }
        self.release(key)
    }

    pub fn shared_pending(&self, set: u32) -> bool {
        let set = &self.sets.entries[&set];
        #[cfg(target_os = "linux")]
        if !set.arrivals.queue().is_empty() {
            return true;
        }
        !set.ready.is_empty()
            || !set.writable.is_empty()
            || !set.tx_stamps.is_empty()
            || !set.errqueue_reschedule.is_empty()
    }

    /// Take the next available piece from `set` into `out`, which is not
    /// empty. Never waits.
    pub fn shared_take(&mut self, set: u32, out: &mut [u8]) -> SharedTaken {
        self.shared_take_with_credit(set, out, |_| usize::MAX)
    }

    /// The caller owns the byte allowance. A paused half is absent from both queues.
    pub fn shared_take_with_credit(
        &mut self,
        set: u32,
        out: &mut [u8],
        room: impl Fn(u64) -> usize,
    ) -> SharedTaken {
        self.shared_take_inner(set, out, room, false).0
    }

    /// Take the next available piece from `set` into `out`, extracting `RxStamp`
    /// for RX-stamped members (`None` for unstamped members and EOF).
    pub fn shared_take_stamped_with_credit(
        &mut self,
        set: u32,
        out: &mut [u8],
        room: impl Fn(u64) -> usize,
    ) -> (SharedTaken, Option<RxStamp>) {
        self.shared_take_inner(set, out, room, true)
    }

    fn shared_take_inner(
        &mut self,
        set: u32,
        out: &mut [u8],
        room: impl Fn(u64) -> usize,
        want_stamp: bool,
    ) -> (SharedTaken, Option<RxStamp>) {
        debug_assert!(!out.is_empty());
        #[cfg(target_os = "linux")]
        if std::mem::take(&mut self.sets.entries.get_mut(&set).unwrap().try_ready_first) {
            let taken = self.take_ready(set, out, &room, want_stamp);
            if taken.0 != SharedTaken::Empty {
                return taken;
            }
        }
        #[cfg(target_os = "linux")]
        if let Some(taken) = self.take_arrival(set, out) {
            self.sets.entries.get_mut(&set).unwrap().try_ready_first = true;
            return (taken, None);
        }
        self.take_ready(set, out, &room, want_stamp)
    }

    #[cfg(target_os = "linux")]
    fn take_arrival(&mut self, set: u32, out: &mut [u8]) -> Option<SharedTaken> {
        loop {
            let arrivals = &self.sets.entries[&set].arrivals;
            let mut arrival = arrivals.queue().pop_front()?;
            let (poller, owner) = match &self.shared {
                Some(shared) => (
                    shared.slots.slot_ref(arrival.home),
                    (shared.slots.here)().is_some_and(|here| here.slot == arrival.home),
                ),
                None => (self.poller.as_ref().unwrap(), true),
            };
            let Backend::Uring(ring) = &poller.backend else {
                unreachable!()
            };
            let give = |buffer: u16| {
                if ring.receive_return(buffer) {
                    poller.submit_or_wake(owner);
                }
            };
            let member = self.slots[slot_of(arrival.socket)]
                .record
                .as_mut()
                .and_then(|record| record.shared.as_mut())
                .filter(|member| !member.done);
            let Some(member) = member else {
                if let Some(buffer) = arrival.buffer {
                    give(buffer);
                }
                continue;
            };
            let key = member.user;
            if arrival.result <= 0 {
                member.done = true;
                if let Some(buffer) = arrival.buffer {
                    give(buffer);
                }
                return Some(if arrival.result == 0 {
                    SharedTaken::Ended { key }
                } else {
                    SharedTaken::Failed {
                        key,
                        errno: -arrival.result,
                    }
                });
            }
            let buffer = arrival.buffer.unwrap();
            let left = arrival.result as usize - arrival.taken as usize;
            let len = left.min(out.len());
            // SAFETY: the arrival holds its buffer out of the ring, the
            // kernel wrote `result` bytes of it, and `len` fits `out`.
            unsafe {
                std::ptr::copy_nonoverlapping(
                    ring.receive_buffer(buffer).add(arrival.taken as usize),
                    out.as_mut_ptr(),
                    len,
                );
            }
            if len == left {
                give(buffer);
            } else {
                arrival.taken += len as u32;
                // Only this taker removes arrivals, so the front is its place.
                arrivals.queue().push_front(arrival);
            }
            return Some(SharedTaken::Bytes { key, len });
        }
    }

    fn take_ready(
        &mut self,
        set: u32,
        out: &mut [u8],
        room: &impl Fn(u64) -> usize,
        want_stamp: bool,
    ) -> (SharedTaken, Option<RxStamp>) {
        loop {
            let ready = &mut self.sets.entries.get_mut(&set).unwrap().ready;
            let Some(socket) = ready.pop_front() else {
                return (SharedTaken::Empty, None);
            };
            let record = self.slots[slot_of(socket)].record.as_mut().unwrap();
            let fd = record.fd.as_raw_fd();
            let rx_domain = if want_stamp {
                record
                    .tcp
                    .as_ref()
                    .and_then(|tcp| tcp.options.stamps)
                    .filter(|stamps| stamps.mask.rx)
                    .map(|stamps| stamps.domain)
            } else {
                None
            };
            let member = record.shared.as_mut().unwrap();
            let key = member.user;
            if member.layered {
                member.queued = false;
                return (SharedTaken::Readable { key, socket }, None);
            }
            let limit = room(key).min(out.len());
            let out = &mut out[..limit];
            debug_assert!(!out.is_empty());
            let read_result = if let Some(domain) = rx_domain {
                super::tcp::stamps::recv_stamped_fd(fd, out, domain, libc::MSG_DONTWAIT)
            } else {
                // SAFETY: a live socket and a writable buffer of `out.len()`.
                let n = unsafe {
                    libc::recv(fd, out.as_mut_ptr().cast(), out.len(), libc::MSG_DONTWAIT)
                };
                if n >= 0 {
                    Ok((n as usize, None))
                } else {
                    Err(io::Error::last_os_error().raw_os_error().unwrap_or(0))
                }
            };
            match read_result {
                Ok((len, stamp)) if len > 0 => {
                    if len == out.len() || record.read_terminal {
                        // It may hold more, or EOF/error already arrived on this
                        // edge: keep it queued behind peers until recv observes it.
                        ready.push_back(socket);
                    } else {
                        // A short read drained it; the next byte is a new edge.
                        member.queued = false;
                    }
                    return (SharedTaken::Bytes { key, len }, stamp);
                }
                Ok(_) => {
                    member.queued = false;
                    member.done = true;
                    if let Some(errno) =
                        record.tcp.as_mut().and_then(|tcp| tcp.pending_error.take())
                    {
                        return (SharedTaken::Failed { key, errno }, None);
                    }
                    return (SharedTaken::Ended { key }, None);
                }
                Err(libc::EINTR) => ready.push_front(socket),
                Err(libc::EAGAIN) => {
                    member.queued = false;
                    if let Some(errno) =
                        record.tcp.as_mut().and_then(|tcp| tcp.pending_error.take())
                    {
                        member.done = true;
                        return (SharedTaken::Failed { key, errno }, None);
                    }
                }
                Err(errno) => {
                    member.queued = false;
                    member.done = true;
                    return (SharedTaken::Failed { key, errno }, None);
                }
            }
        }
    }

    /// Stop publishing readable edges while a member has no credit. Resume
    /// probes once, including when its last edge occurred during the pause.
    pub fn shared_pause(&mut self, socket: u64, paused: bool) {
        let member = self.record_mut(socket).shared.as_mut().unwrap();
        member.paused = paused;
        if paused && member.queued {
            member.queued = false;
            let set = member.set;
            self.sets
                .entries
                .get_mut(&set)
                .unwrap()
                .ready
                .retain(|&key| key != socket);
        } else if !paused {
            self.shared_requeue(socket);
        }
    }

    /// The holder read the layered read half `socket` and its session may
    /// hold more: it is taken again after every member queued behind it.
    pub fn shared_requeue(&mut self, socket: u64) {
        let member = self.record_mut(socket).shared.as_mut().unwrap();
        if !member.queued && !member.done && !member.paused {
            member.queued = true;
            let set = member.set;
            self.sets
                .entries
                .get_mut(&set)
                .unwrap()
                .push_readable(socket);
        }
    }

    pub fn shared_finish(&mut self, socket: u64) {
        self.record_mut(socket).shared.as_mut().unwrap().done = true;
    }

    pub fn shared_lend(&mut self, set: u32, key: u64, user: u64) -> io::Result<()> {
        assert_eq!(key & 3, 2, "a shared receive is lent a write half");
        self.register(key)?;
        self.record_mut(key).lent = Some(Writer {
            set,
            user,
            armed: false,
            queued: false,
        });
        Ok(())
    }

    /// Take the write half `key` back and close it. Its queued name and any
    /// uncollected TX timestamps are forgotten, so a later socket under its
    /// slot or key never sees stale completions. Returns whether the socket's
    /// last half closed.
    pub fn shared_unlend(&mut self, key: u64) -> bool {
        let Some(writer) = self.record_mut(key).lent.take() else {
            return false;
        };
        if writer.armed {
            self.waiting -= 1;
        }
        self.sets.forget_writer(&writer, key);
        self.release(key)
    }

    /// Want the next writable edge of the lent write half `key`. The socket
    /// is asked once more after the interest is in place, so room that was
    /// freed in between is a wake too.
    pub fn shared_arm(&mut self, key: u64) {
        let record = self.slots[slot_of(key)].record.as_mut().unwrap();
        let fd = record.fd.as_raw_fd();
        let writer = record.lent.as_mut().unwrap();
        if writer.queued {
            return;
        }
        if !writer.armed {
            writer.armed = true;
            self.waiting += 1;
        }
        let mut poll = libc::pollfd {
            fd,
            events: libc::POLLOUT,
            revents: 0,
        };
        // SAFETY: one live descriptor, asked without waiting.
        if unsafe { libc::poll(&mut poll, 1, 0) } > 0 {
            (self.sets.operations.unwrap().writable)(
                writer,
                key,
                &mut self.sets.entries,
                &mut self.waiting,
            );
        }
    }

    /// Send `prefix` then `tail` on the lent write half `key` without
    /// waiting. Nothing of either slice is kept past the call.
    pub fn shared_send(&mut self, key: u64, prefix: &[u8], tail: &[u8]) -> SharedSent {
        if let Some(errno) = self.take_pending_error(key) {
            return SharedSent::Failed(errno);
        }
        let fd = self.record(key).fd.as_raw_fd();
        let flags = libc::MSG_NOSIGNAL | libc::MSG_DONTWAIT;
        loop {
            // SAFETY: a live socket; sendmsg reads both slices before it
            // returns and keeps no pointer.
            let n = unsafe {
                if prefix.is_empty() || tail.is_empty() {
                    let bytes = if prefix.is_empty() { tail } else { prefix };
                    libc::send(fd, bytes.as_ptr().cast(), bytes.len(), flags)
                } else {
                    let mut parts = [prefix, tail].map(|slice| libc::iovec {
                        iov_base: slice.as_ptr().cast_mut().cast(),
                        iov_len: slice.len(),
                    });
                    let mut message: libc::msghdr = std::mem::zeroed();
                    message.msg_iov = parts.as_mut_ptr();
                    message.msg_iovlen = parts.len() as _;
                    libc::sendmsg(fd, &message, flags)
                }
            };
            if n >= 0 {
                let committed = n as usize;
                if committed > 0 {
                    self.advance_tx_cursor(key, committed);
                }
                return SharedSent::Committed(committed);
            }
            match io::Error::last_os_error().raw_os_error().unwrap_or(0) {
                libc::EINTR => {}
                libc::EAGAIN => {
                    self.shared_arm(key);
                    return SharedSent::Blocked;
                }
                errno => return SharedSent::Failed(errno),
            }
        }
    }

    pub fn shared_writable(&mut self, set: u32) -> Option<u64> {
        let key = self
            .sets
            .entries
            .get_mut(&set)
            .unwrap()
            .writable
            .pop_front()?;
        let writer = self.record_mut(key).lent.as_mut().unwrap();
        writer.queued = false;
        Some(writer.user)
    }

    #[cfg(test)]
    pub(super) fn shared_buffers_out(&self) -> usize {
        match &self.poller.as_ref().unwrap().backend {
            #[cfg(target_os = "linux")]
            Backend::Uring(ring) => ring.receive_buffers_out(),
            _ => 0,
        }
    }
}
