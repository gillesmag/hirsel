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
use super::*;
use std::collections::VecDeque;

/// A socket's membership of a shared receive.
pub(super) struct Member {
    set: u32,
    /// The holder's name for the socket.
    user: u64,
    /// In the set's ready queue.
    queued: bool,
    /// Its end or failure was taken.
    done: bool,
    /// Its multishot receive, on an io_uring poller.
    receive: Option<u64>,
}

impl Member {
    /// A readable or terminal edge of the member whose read half is `key`.
    fn readable(&mut self, key: u64, sets: &mut [Option<Set>]) {
        if self.receive.is_none() && !self.queued && !self.done {
            self.queued = true;
            sets[self.set as usize]
                .as_mut()
                .unwrap()
                .ready
                .push_back(key);
        }
    }
}

#[derive(Default)]
struct Set {
    /// Read halves to try, oldest edge first.
    ready: VecDeque<u64>,
    #[cfg(target_os = "linux")]
    arrivals: Arc<uring::recv::Arrivals>,
}

/// Opening the first shared receive installs its edge and teardown code.
/// Before then the entries are an empty vector with no storage to release.
#[derive(Default)]
pub(super) struct Sets {
    entries: ManuallyDrop<Vec<Option<Set>>>,
    operations: Option<&'static Operations>,
}

struct Operations {
    readable: fn(&mut Member, u64, &mut [Option<Set>]),
    close_all: fn(&mut Sockets),
    release_entries: fn(&mut Vec<Option<Set>>),
}

impl Sets {
    pub(super) fn readable(&mut self, member: &mut Member, key: u64) {
        let operations = self.operations.unwrap();
        (operations.readable)(member, key, &mut self.entries);
    }
}

impl Drop for Sets {
    fn drop(&mut self) {
        if let Some(operations) = self.operations {
            (operations.release_entries)(&mut self.entries);
        }
    }
}

/// One take from a shared receive. `key` is the name the socket was added
/// under.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SharedTaken {
    /// Nothing is available now.
    Empty,
    Bytes {
        key: u64,
        len: usize,
    },
    /// The peer ended the stream. Nothing more is taken from this socket.
    Ended {
        key: u64,
    },
    /// The socket failed with `errno`. Nothing more is taken from it.
    Failed {
        key: u64,
        errno: i32,
    },
}

fn slot_of(key: u64) -> usize {
    ((key >> 2) as u32) as usize
}

impl Sockets {
    /// A new shared receive with no sockets.
    pub fn shared_open(&mut self) -> u32 {
        self.sets.operations = Some(&Operations {
            readable: Member::readable,
            close_all: Self::shared_close_all,
            release_entries: |entries| drop(std::mem::take(entries)),
        });
        let entries = &mut self.sets.entries;
        let set = match entries.iter().position(Option::is_none) {
            Some(set) => set,
            None => {
                entries.push(None);
                entries.len() - 1
            }
        };
        entries[set] = Some(Set::default());
        set as u32
    }

    /// Close `set` and the read half of every socket in it.
    pub fn shared_close(&mut self, set: u32) {
        for index in 0..self.slots.len() {
            let slot = &self.slots[index];
            let key = (u64::from(slot.generation) << 34) | ((index as u64) << 2) | 1;
            let member = slot.record.as_ref().and_then(|r| r.shared.as_ref());
            if member.is_some_and(|member| member.set == set) {
                self.shared_remove(key);
            }
        }
        self.sets.entries[set as usize] = None;
    }

    pub(super) fn close_shared(&mut self) {
        if let Some(operations) = self.sets.operations {
            (operations.close_all)(self);
        }
    }

    fn shared_close_all(&mut self) {
        for set in 0..self.sets.entries.len() {
            if self.sets.entries[set].is_some() {
                self.shared_close(set as u32);
            }
        }
    }

    /// Give the read half `key` to `set` under the name `user`. Bytes already
    /// received on it are taken first.
    pub fn shared_add(&mut self, set: u32, key: u64, user: u64) -> io::Result<()> {
        assert_eq!(key & 3, 1, "a shared receive takes a read half");
        self.register(key)?;
        let mut member = Member {
            set,
            user,
            queued: false,
            done: false,
            receive: None,
        };
        #[cfg(target_os = "linux")]
        {
            let index = slot_of(key);
            let tag =
                Self::registration_tag(self.shared_unit(), index, self.slots[index].generation);
            let record = self.record(key);
            let (poller, owner) = self.home(record.home);
            if let Backend::Uring(ring) = &poller.backend {
                let arrivals = self.sets.entries[set as usize]
                    .as_ref()
                    .unwrap()
                    .arrivals
                    .clone();
                member.receive =
                    Some(ring.receive_add(tag, key, record.home, record.fd.clone(), arrivals)?);
                // The receive reports what arrives; the poll keeps the rest.
                ring.set_interest(tag, crate::ready::Ready::WRITABLE.poll_mask());
                poller.submit_or_wake(owner);
            }
        }
        if member.receive.is_none() {
            member.queued = true;
            self.sets.entries[set as usize]
                .as_mut()
                .unwrap()
                .ready
                .push_back(key);
        }
        self.record_mut(key).shared = Some(member);
        Ok(())
    }

    /// Take the read half `key` out of its shared receive and close it. Bytes
    /// received on it and not yet taken are dropped. Returns whether the
    /// socket's last half closed.
    pub fn shared_remove(&mut self, key: u64) -> bool {
        let Some(member) = self.record_mut(key).shared.take() else {
            return false;
        };
        if member.queued {
            let set = self.sets.entries[member.set as usize].as_mut().unwrap();
            set.ready.retain(|&queued| queued != key);
        }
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
            let arrivals = &self.sets.entries[member.set as usize]
                .as_ref()
                .unwrap()
                .arrivals;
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

    /// Whether a take from `set` would find something to try.
    pub fn shared_pending(&self, set: u32) -> bool {
        let set = self.sets.entries[set as usize].as_ref().unwrap();
        #[cfg(target_os = "linux")]
        if !set.arrivals.queue().is_empty() {
            return true;
        }
        !set.ready.is_empty()
    }

    /// Take the next available piece from `set` into `out`, which is not
    /// empty. Never waits.
    pub fn shared_take(&mut self, set: u32, out: &mut [u8]) -> SharedTaken {
        debug_assert!(!out.is_empty());
        #[cfg(target_os = "linux")]
        if let Some(taken) = self.take_arrival(set, out) {
            return taken;
        }
        self.take_ready(set, out)
    }

    #[cfg(target_os = "linux")]
    fn take_arrival(&mut self, set: u32, out: &mut [u8]) -> Option<SharedTaken> {
        loop {
            let arrivals = &self.sets.entries[set as usize].as_ref().unwrap().arrivals;
            let mut arrival = arrivals.queue().pop_front()?;
            let (poller, owner) = match &self.shared {
                Some(shared) => (
                    &shared.slots.pollers[arrival.home],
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

    fn take_ready(&mut self, set: u32, out: &mut [u8]) -> SharedTaken {
        loop {
            let ready = &mut self.sets.entries[set as usize].as_mut().unwrap().ready;
            let Some(socket) = ready.pop_front() else {
                return SharedTaken::Empty;
            };
            let record = self.slots[slot_of(socket)].record.as_mut().unwrap();
            let fd = record.fd.as_raw_fd();
            let member = record.shared.as_mut().unwrap();
            let key = member.user;
            // SAFETY: a live socket and a writable buffer of `out.len()`.
            let n =
                unsafe { libc::recv(fd, out.as_mut_ptr().cast(), out.len(), libc::MSG_DONTWAIT) };
            if n > 0 {
                let len = n as usize;
                if len == out.len() {
                    // It may hold more: after every member queued behind it.
                    ready.push_back(socket);
                } else {
                    // A short read drained it; the next byte is a new edge.
                    member.queued = false;
                }
                return SharedTaken::Bytes { key, len };
            }
            let errno = if n == 0 {
                0
            } else {
                io::Error::last_os_error().raw_os_error().unwrap_or(0)
            };
            match errno {
                libc::EINTR => ready.push_front(socket),
                libc::EAGAIN => member.queued = false,
                _ => {
                    member.queued = false;
                    member.done = true;
                    return if n == 0 {
                        SharedTaken::Ended { key }
                    } else {
                        SharedTaken::Failed { key, errno }
                    };
                }
            }
        }
    }

    /// Receive buffers of this registry's ring that are out of it.
    #[cfg(all(test, target_os = "linux"))]
    pub(super) fn shared_buffers_out(&self) -> usize {
        match &self.poller.as_ref().unwrap().backend {
            Backend::Uring(ring) => ring.receive_buffers_out(),
            _ => 0,
        }
    }
}
