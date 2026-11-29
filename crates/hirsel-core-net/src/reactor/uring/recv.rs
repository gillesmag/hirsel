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

/// One completion of a shared receive's socket, in arrival order.
pub(in crate::reactor) struct Arrival {
    /// The registry key of the socket's read half.
    pub(in crate::reactor) socket: u64,
    /// The pool slot of the ring that holds `buffer`.
    pub(in crate::reactor) home: usize,
    /// Bytes received, 0 at the end of the stream, or `-errno`.
    pub(in crate::reactor) result: i32,
    pub(in crate::reactor) buffer: Option<u16>,
    /// Bytes of the buffer already taken.
    pub(in crate::reactor) taken: u32,
}

/// A shared receive's arrival queue: pushed by the rings its sockets are
/// homed on, taken by its unit.
#[derive(Default)]
pub(in crate::reactor) struct Arrivals(Mutex<VecDeque<Arrival>>);

impl Arrivals {
    pub(in crate::reactor) fn queue(&self) -> MutexGuard<'_, VecDeque<Arrival>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// The ring's receive buffers: `entries` of `bytes` each.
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

    /// Put buffer `id` back in the ring.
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

    /// The bytes of buffer `id`.
    fn buffer(&self, id: u16) -> *const u8 {
        debug_assert!(id < self.entries);
        // SAFETY: the buffer lies inside the data mapping.
        unsafe { self.data.base.add(id as usize * self.bytes as usize) }
    }
}

struct Receive {
    /// None once the socket left its shared receive.
    fd: Option<Arc<OwnedFd>>,
    /// The socket's event tag.
    tag: u64,
    socket: u64,
    home: usize,
    arrivals: Arc<Arrivals>,
    /// A multishot receive is in the kernel or the mailbox.
    armed: bool,
}

#[derive(Default)]
pub(in crate::reactor) struct Receives {
    pool: Option<Pool>,
    live: HashMap<u64, Receive>,
    next: u64,
    /// Receives the kernel ended for want of a buffer, oldest first.
    starved: VecDeque<u64>,
    last_dropped: u32,
    /// Buffers out of the ring: with a queued arrival, or being taken.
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
        if receive.armed {
            let cancel = opcode::AsyncCancel::new(RECV | id)
                .build()
                .user_data(REMOVE | RECV | id);
            self.push(cancel, None);
        } else {
            receives.live.remove(&id);
        }
    }

    /// The bytes of a queued arrival's buffer.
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

    /// One receive completion on the owner's turn: the socket's event tag
    /// when it queued an arrival.
    pub(super) fn receive_completed(&self, cqe: &cqueue::Entry) -> Option<u64> {
        let id = cqe.user_data() & !RECV;
        let more = cqueue::more(cqe.flags());
        let buffer = cqueue::buffer_select(cqe.flags());
        let result = cqe.result();
        let mut receives = self.receives();
        receives.out += usize::from(buffer.is_some());
        let removed = receives.live.get(&id).is_none_or(|r| r.fd.is_none());
        if removed {
            if let Some(buffer) = buffer {
                receives.give(buffer);
                self.arm_starved(&mut receives);
            }
            if !more {
                receives.live.remove(&id);
            }
            return None;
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
        receive.arrivals.queue().push_back(Arrival {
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
        for receive in receives.live.values().filter(|r| r.fd.is_some()) {
            receive.arrivals.queue().push_back(Arrival {
                socket: receive.socket,
                home: receive.home,
                result: -libc::EIO,
                buffer: None,
                taken: 0,
            });
        }
    }

    #[cfg(test)]
    pub(in crate::reactor) fn receive_buffers_out(&self) -> usize {
        self.receives().out
    }
}
