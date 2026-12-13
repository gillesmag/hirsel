//! Multishot receives over one provided-buffer ring per io_uring ring.
//!
//! A shared receive's socket has one multishot `RECV` armed here instead of a
//! read interest. The kernel picks a buffer from the ring only when bytes
//! arrive, so an idle socket holds none. Each completion is queued, with its
//! buffer, on the arrival queue of the socket's shared receive, and reported
//! to the socket's unit as a readable event under the socket's own tag.
//!
//! A buffer leaves the ring with a completion and comes back exactly once:
//! from the thread that took its bytes, or from the ring's owner when the
//! socket was removed first. Giving a buffer back is a store to the ring's
//! tail, which the kernel only reads, so any thread may do it under the
//! pool's lock. When the ring runs dry the kernel ends the receive with
//! `ENOBUFS` and leaves the bytes in the socket. Such receives wait in a
//! queue, and each buffer given back arms the oldest of them: it takes that
//! buffer and, if it wants more, goes to the back, so a socket that always
//! has bytes cannot keep the buffers from the others.
use super::{REMOVE, Uring, ring::Mapping};
use io_uring::{cqueue, opcode, types};
use std::{
    collections::{HashMap, VecDeque},
    io,
    os::fd::{AsRawFd, OwnedFd},
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicU16, Ordering},
    },
};

/// The completion tag bit of a multishot receive; watch ids stay below it.
pub(in crate::reactor) const RECV: u64 = 1 << 61;
const GROUP: u16 = 0;
/// `struct io_uring_buf`: address, length, buffer id, and a reserved word
/// that in entry 0 is the ring's tail.
const ENTRY_BYTES: usize = 16;
const TAIL_AT: usize = 14;

pub(in crate::reactor) struct Arrival {
    pub(in crate::reactor) socket: u64,
    pub(in crate::reactor) home: usize,
    pub(in crate::reactor) result: i32,
    pub(in crate::reactor) buffer: Option<u16>,
    pub(in crate::reactor) taken: u32,
}

/// A shared receive's arrival queue: pushed by the rings its sockets are
/// homed on, taken by its unit.
#[derive(Default)]
pub(in crate::reactor) struct Arrivals {
    queue: Mutex<VecDeque<Arrival>>,
    notify: Option<crate::SharedReady>,
}

impl Arrivals {
    pub(in crate::reactor) fn new(notify: Option<crate::SharedReady>) -> Self {
        Self {
            queue: Mutex::default(),
            notify,
        }
    }

    pub(in crate::reactor) fn queue(&self) -> MutexGuard<'_, VecDeque<Arrival>> {
        self.queue.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn push(&self, arrival: Arrival) {
        self.queue().push_back(arrival);
        if let Some(notify) = &self.notify {
            notify.mark();
        }
    }
}

struct Pool {
    ring: Mapping,
    data: Mapping,
    entries: u16,
    bytes: u32,
    /// The next tail; its lock orders the threads giving buffers back.
    tail: Mutex<u16>,
}

impl Pool {
    fn new(uring: &Uring) -> io::Result<Self> {
        let (entries, bytes) = (uring.plan.recv_buffers, uring.plan.recv_buffer_bytes);
        debug_assert!(entries.is_power_of_two());
        // SAFETY: sysconf has no preconditions.
        let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) } as usize;
        let round = |bytes: usize| bytes.div_ceil(page) * page;
        let ring = Mapping::new(round(entries as usize * ENTRY_BYTES))?;
        let data = Mapping::new(round(entries as usize * bytes as usize))?;
        // SAFETY: the kernel pins the ring mapping, which outlives the ring's
        // use of it: both are dropped with the `Uring`.
        unsafe {
            uring
                .ring
                .register_buffer_ring(ring.base as u64, u32::from(entries), GROUP)?
        };
        let pool = Pool {
            ring,
            data,
            entries,
            bytes,
            tail: Mutex::new(0),
        };
        for id in 0..entries {
            pool.give(id);
        }
        Ok(pool)
    }

    fn give(&self, id: u16) {
        let mut tail = self.tail.lock().unwrap_or_else(|e| e.into_inner());
        let at = (*tail & (self.entries - 1)) as usize * ENTRY_BYTES;
        // SAFETY: the entry lies inside the ring mapping, the kernel reads it
        // only after the tail store below, and the lock excludes other
        // writers. Entry 0's reserved word is the tail and is not written.
        unsafe {
            let entry = self.ring.base.add(at);
            entry
                .cast::<u64>()
                .write(self.data.base.add(id as usize * self.bytes as usize) as u64);
            entry.add(8).cast::<u32>().write(self.bytes);
            entry.add(12).cast::<u16>().write(id);
            *tail = tail.wrapping_add(1);
            (*self.ring.base.add(TAIL_AT).cast::<AtomicU16>()).store(*tail, Ordering::Release);
        }
    }

    fn buffer(&self, id: u16) -> *const u8 {
        debug_assert!(id < self.entries);
        // SAFETY: the buffer lies inside the data mapping.
        unsafe { self.data.base.add(id as usize * self.bytes as usize) }
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum ReceiveState {
    Active,
    Removing,
    Detaching,
}

struct Receive {
    fd: Option<Arc<OwnedFd>>,
    tag: u64,
    socket: u64,
    home: usize,
    arrivals: Arc<Arrivals>,
    armed: bool,
    state: ReceiveState,
    cancel_queued: bool,
}

#[derive(Default)]
pub(in crate::reactor) struct Receives {
    pool: Option<Pool>,
    live: HashMap<u64, Receive>,
    next: u64,
    starved: VecDeque<u64>,
    last_dropped: u32,
    out: usize,
}

impl Receives {
    fn give(&mut self, id: u16) {
        self.out -= 1;
        self.pool.as_ref().unwrap().give(id);
    }
}

impl Uring {
    pub(in crate::reactor) fn receives(&self) -> MutexGuard<'_, Receives> {
        self.received.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn arm_receive(&self, id: u64, receive: &mut Receive) {
        let fd = receive.fd.as_ref().unwrap();
        let entry = opcode::RecvMulti::new(types::Fd(fd.as_raw_fd()), GROUP)
            .build()
            .user_data(RECV | id);
        self.push(entry, Some(fd.clone()));
        receive.armed = true;
    }

    /// Arm a multishot receive on `fd`, whose completions queue on `arrivals`
    /// under `socket` and are reported under `tag` by the ring of slot `home`. The caller submits the
    /// mailbox or wakes the owner.
    pub(in crate::reactor) fn receive_add(
        &self,
        tag: u64,
        socket: u64,
        home: usize,
        fd: Arc<OwnedFd>,
        arrivals: Arc<Arrivals>,
    ) -> io::Result<u64> {
        let mut receives = self.receives();
        if receives.pool.is_none() {
            receives.pool = Some(Pool::new(self)?);
        }
        let id = receives.next + 1;
        if id == RECV {
            return Err(io::Error::from_raw_os_error(libc::ENOSPC));
        }
        receives.next = id;
        let mut receive = Receive {
            fd: Some(fd),
            tag,
            socket,
            home,
            arrivals,
            armed: false,
            state: ReceiveState::Active,
            cancel_queued: false,
        };
        self.arm_receive(id, &mut receive);
        receives.live.insert(id, receive);
        Ok(id)
    }

    /// Stop receive `id`. Its queued arrivals stay with the caller, who gives
    /// their buffers back; a completion still in the kernel returns its
    /// buffer here. The caller submits the mailbox or wakes the owner.
    pub(in crate::reactor) fn receive_remove(&self, id: u64) {
        let mut receives = self.receives();
        receives.starved.retain(|&starved| starved != id);
        let Some(receive) = receives.live.get_mut(&id) else {
            return;
        };
        receive.fd = None;
        receive.state = ReceiveState::Removing;
        if receive.armed {
            if !receive.cancel_queued {
                receive.cancel_queued = true;
                let cancel = opcode::AsyncCancel::new(RECV | id)
                    .build()
                    .user_data(REMOVE | RECV | id);
                self.push(cancel, None);
            }
        } else {
            receives.live.remove(&id);
        }
    }

    /// Begin detaching receive `id`: cancel any armed multishot receive while
    /// preserving every in-flight positive-byte/EOF/error completion in
    /// `arrivals` until the terminal `!F_MORE` completion arrives.
    ///
    /// Returns `true` when already quiescent (no completion can arrive from the
    /// kernel), or `false` when the caller must wait for `!receive_is_live(id)`.
    pub(in crate::reactor) fn receive_begin_detach(&self, id: u64) -> bool {
        let mut receives = self.receives();
        receives.starved.retain(|&starved| starved != id);
        let Some(receive) = receives.live.get_mut(&id) else {
            return true;
        };
        if !receive.armed {
            receives.live.remove(&id);
            return true;
        }
        receive.state = ReceiveState::Detaching;
        if !receive.cancel_queued {
            receive.cancel_queued = true;
            let cancel = opcode::AsyncCancel::new(RECV | id)
                .build()
                .user_data(REMOVE | RECV | id);
            self.push(cancel, None);
        }
        false
    }

    pub(in crate::reactor) fn receive_is_live(&self, id: u64) -> bool {
        self.receives().live.contains_key(&id)
    }

    /// Handle completion of `AsyncCancel(RECV | id)`. On `-EALREADY`, the
    /// multishot receive may have posted `F_MORE` and stayed armed, so re-queue
    /// the cancel while the receive remains live and non-active.
    pub(super) fn receive_cancel_completed(&self, id: u64, result: i32) {
        if result != -libc::EALREADY {
            return;
        }
        let mut receives = self.receives();
        if let Some(receive) = receives.live.get_mut(&id)
            && receive.armed
            && receive.state != ReceiveState::Active
        {
            let cancel = opcode::AsyncCancel::new(RECV | id)
                .build()
                .user_data(REMOVE | RECV | id);
            self.push(cancel, None);
        }
    }

    pub(in crate::reactor) fn receive_buffer(&self, buffer: u16) -> *const u8 {
        self.receives().pool.as_ref().unwrap().buffer(buffer)
    }

    /// Give a taken arrival's buffer back, and arm the oldest receive that
    /// ended for want of one. True when the mailbox gained an entry, which
    /// the caller submits or wakes the owner for.
    pub(in crate::reactor) fn receive_return(&self, buffer: u16) -> bool {
        let mut receives = self.receives();
        receives.give(buffer);
        self.arm_starved(&mut receives)
    }

    /// One buffer came back: arm one starved receive, or all of them once
    /// every buffer is back, since no later return would arm the rest.
    fn arm_starved(&self, receives: &mut Receives) -> bool {
        let mut armed = false;
        while let Some(id) = receives.starved.pop_front() {
            if let Some(receive) = receives.live.get_mut(&id)
                && receive.state == ReceiveState::Active
                && receive.fd.is_some()
                && !receive.armed
            {
                self.arm_receive(id, receive);
                armed = true;
                if receives.out != 0 {
                    break;
                }
            }
        }
        armed
    }

    pub(super) fn receive_completed(&self, cqe: &cqueue::Entry) -> Option<u64> {
        let id = cqe.user_data() & !RECV;
        let more = cqueue::more(cqe.flags());
        let buffer = cqueue::buffer_select(cqe.flags());
        let result = cqe.result();
        let mut receives = self.receives();
        receives.out += usize::from(buffer.is_some());
        match receives.live.get(&id).map(|r| r.state) {
            None | Some(ReceiveState::Removing) => {
                if let Some(buffer) = buffer {
                    receives.give(buffer);
                    self.arm_starved(&mut receives);
                }
                if !more {
                    receives.live.remove(&id);
                }
                return None;
            }
            Some(ReceiveState::Detaching) => {
                let receive = receives.live.get_mut(&id).unwrap();
                receive.armed = more;
                let tag = receive.tag;
                if result > 0 {
                    receive.arrivals.push(Arrival {
                        socket: receive.socket,
                        home: receive.home,
                        result,
                        buffer,
                        taken: 0,
                    });
                } else {
                    if result == 0
                        || !matches!(
                            -result,
                            libc::ECANCELED | libc::EINTR | libc::EAGAIN | libc::ENOBUFS
                        )
                    {
                        receive.arrivals.push(Arrival {
                            socket: receive.socket,
                            home: receive.home,
                            result,
                            buffer: None,
                            taken: 0,
                        });
                    }
                    if let Some(buffer) = buffer {
                        receives.give(buffer);
                        self.arm_starved(&mut receives);
                    }
                }
                if !more {
                    receives.live.remove(&id);
                    return Some(tag);
                }
                return None;
            }
            Some(ReceiveState::Active) => {}
        }
        let receive = receives.live.get_mut(&id).unwrap();
        receive.armed = more;
        if result == -libc::ENOBUFS {
            receives.starved.push_back(id);
            return None;
        }
        if result == -libc::ECANCELED || result == -libc::EINTR || result == -libc::EAGAIN {
            // The kernel cancels a multishot request when its arming thread
            // exits. The bytes are still in the socket.
            self.arm_receive(id, receive);
            return None;
        }
        if result > 0 && !more {
            // An ended receive that still delivered bytes is armed again.
            self.arm_receive(id, receive);
        }
        let tag = receive.tag;
        receive.arrivals.push(Arrival {
            socket: receive.socket,
            home: receive.home,
            result,
            buffer,
            taken: 0,
        });
        Some(tag)
    }

    /// The kernel dropped completions it could not hold: a receive's bytes
    /// may be among them, so every armed receive fails. The watches' own
    /// recovery reports each socket to its unit.
    pub(super) fn fail_receives_if_dropped(&self, dropped: u32) {
        let mut receives = self.receives();
        if receives.last_dropped == dropped {
            return;
        }
        receives.last_dropped = dropped;
        let mut detached = Vec::new();
        for (&id, receive) in &receives.live {
            if receive.state != ReceiveState::Removing {
                receive.arrivals.push(Arrival {
                    socket: receive.socket,
                    home: receive.home,
                    result: -libc::EIO,
                    buffer: None,
                    taken: 0,
                });
                if receive.state == ReceiveState::Detaching {
                    detached.push(id);
                }
            }
        }
        for id in detached {
            receives.live.remove(&id);
        }
    }

    #[cfg(test)]
    pub(in crate::reactor) fn receive_buffers_out(&self) -> usize {
        self.receives().out
    }
}
