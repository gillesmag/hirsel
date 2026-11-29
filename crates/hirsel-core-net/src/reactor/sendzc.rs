//! io_uring SEND_ZC from runtime-owned transmit slots.
//!
//! The ring owns every slot whose bytes the kernel may still read. A slot
//! counts the sends it has in the kernel (`outstanding`) and the zero-copy
//! notifications still owed for them (`notifs`), and its bytes are reused or
//! freed only when both are 0: after the last `IORING_CQE_F_NOTIF`. A
//! holder's [`TxSlot`] is only a claim; dropping it (cancel, abort, a closed
//! connection) leaves a busy slot to the ring, which recycles it at its last
//! notification. A ring dropped with notifications owed leaks those slots'
//! bytes rather than free memory the kernel may still read.
//!
//! Each slot is registered as a fixed buffer while it holds bytes, at its own
//! index of a sparse table, so a send pins no pages per call. A slot that
//! ends idle keeps its bytes for the next send while sends continue, as many
//! as the busiest moment needed (a stalled peer holds a socket buffer's worth
//! awaiting notifications), so steady sending allocates nothing. Once a full
//! [`TRIM`] passes with no slot taken, the driver turn unregisters and frees
//! every idle slot: a ring that stopped sending holds no slot bytes, and a
//! connection that is not sending never holds a slot. A refused registration (a memory-lock limit) leaves the slot
//! unregistered, and its sends name its bytes directly.
use super::{Backend, Poller, TxState, Uring};
use std::{
    collections::HashMap,
    io,
    ops::Range,
    os::fd::AsRawFd,
    sync::{Arc, MutexGuard},
};

/// Reserve the remaining high bits of completion data for other operations.
const SEND_ID_LIMIT: u64 = 1 << 62;
/// Registered-buffer table entries; slots above it send unregistered.
pub(super) const REGISTERED: u32 = 64;
/// `IORING_SEND_ZC_REPORT_USAGE`, and the notification bit it sets when the
/// kernel copied the data after all (`IORING_NOTIF_USAGE_ZC_COPIED`).
const REPORT_USAGE: u16 = 1 << 3;
const ZC_COPIED: u32 = 1 << 31;
/// How long idle slots outlive the last slot taken; a blocking driver turn
/// waits at most this long while any are kept.
pub(super) const TRIM: std::time::Duration = std::time::Duration::from_secs(1);

#[derive(Default)]
struct Entry {
    bytes: Box<[u8]>,
    registered: bool,
    outstanding: u8,
    notifs: usize,
    held: bool,
    send_id: u64,
    cancel_queued: bool,
    /// The owning socket's registration tag, readied at each completion.
    tag: u64,
    /// The first completion of the latest send, once it has arrived.
    result: Option<i32>,
}

impl Entry {
    fn busy(&self) -> bool {
        self.outstanding != 0 || self.notifs != 0
    }
}

#[derive(Default)]
pub(super) struct Table {
    entries: Vec<Entry>,
    next_send: u64,
    sends: HashMap<u64, u32>,
    /// Entries with no bytes and nothing in the kernel.
    free: Vec<u32>,
    /// Idle entries that keep their (registered) bytes.
    idle: Vec<u32>,
    /// Slots taken so far, and the count and time at the last trim check.
    taken: u64,
    trim_seen: u64,
    trim_since: Option<std::time::Instant>,
    /// Notifications whose data the kernel copied after all.
    pub(super) copied: u64,
    pub(super) notified: u64,
}

impl Drop for Table {
    fn drop(&mut self) {
        // The ring is already closed; its requests may still be read by the
        // kernel's exit work until their notifications, so never free them.
        for entry in &mut self.entries {
            if entry.busy() {
                std::mem::forget(std::mem::take(&mut entry.bytes));
            }
        }
    }
}

/// A claim on one transmit slot. Submitted bytes belong to the kernel until
/// its last notification. Dropping the claim hands it back to the ring.
pub struct TxSlot {
    poller: Arc<Poller>,
    index: u32,
    data: *mut u8,
    len: usize,
    submitted: bool,
    exposed_end: usize,
}

// SAFETY: the claim is the only user-space writer of its bytes, which the
// ring keeps alive; every shared field is behind the table lock.
unsafe impl Send for TxSlot {}

impl Poller {
    /// A transmit slot of `len` bytes, when this poller is an io_uring ring
    /// that sends zero-copy. None under epoll.
    pub fn tx_slot(self: &Arc<Self>, len: usize) -> Option<TxSlot> {
        let Backend::Uring(ring) = &self.backend else {
            return None;
        };
        if !ring.zc {
            return None;
        }
        let mut table = ring.tx();
        let index = match table
            .idle
            .iter()
            .position(|&i| table.entries[i as usize].bytes.len() == len)
        {
            Some(at) => table.idle.swap_remove(at),
            None => {
                let index = match table.free.pop() {
                    Some(index) => index,
                    None => {
                        let index = u32::try_from(table.entries.len())
                            .ok()
                            .filter(|&index| index <= i32::MAX as u32)?;
                        table.entries.push(Entry::default());
                        index
                    }
                };
                let entry = &mut table.entries[index as usize];
                entry.bytes = vec![0; len].into_boxed_slice();
                entry.registered = index < REGISTERED && ring.register(index, &mut entry.bytes);
                index
            }
        };
        table.taken += 1;
        let entry = &mut table.entries[index as usize];
        entry.held = true;
        entry.result = None;
        let data = entry.bytes.as_mut_ptr();
        drop(table);
        Some(TxSlot {
            poller: self.clone(),
            index,
            data,
            len,
            submitted: false,
            exposed_end: 0,
        })
    }

    /// Notifications so far, and how many of them report a copy.
    pub fn tx_notifications(&self) -> (u64, u64) {
        match &self.backend {
            Backend::Uring(ring) => {
                let table = ring.tx();
                (table.notified, table.copied)
            }
            Backend::Epoll { .. } => (0, 0),
        }
    }
}

impl TxSlot {
    fn ring(&self) -> &Uring {
        match &self.poller.backend {
            Backend::Uring(ring) => ring,
            Backend::Epoll { .. } => unreachable!(),
        }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// The slot's bytes, before its first send.
    pub fn bytes(&mut self) -> &mut [u8] {
        assert!(!self.submitted, "a sent slot's bytes belong to the kernel");
        self.unsubmitted(0)
    }

    /// A suffix that has never been part of a send. Earlier bytes can still
    /// be read by the kernel. Only this claim can submit or write the suffix.
    pub fn unsubmitted(&mut self, from: usize) -> &mut [u8] {
        assert!((self.exposed_end..=self.len).contains(&from));
        // SAFETY: the claim pins the allocation, and the slice is disjoint
        // from all ranges submitted to the kernel.
        unsafe { std::slice::from_raw_parts_mut(self.data.add(from), self.len - from) }
    }

    /// Whether the kernel has released all submitted bytes.
    pub fn released(&self) -> bool {
        !self.ring().tx().entries[self.index as usize].busy()
    }

    /// Send `range` of the slot on the watched socket, readying `tag`'s writer when the
    /// kernel answers. One send at a time: the previous must have answered.
    pub fn send(&mut self, tag: u64, range: Range<usize>) -> io::Result<()> {
        use io_uring::{opcode, types};
        assert!(range.start <= range.end && range.end <= self.len);
        let len =
            u32::try_from(range.len()).map_err(|_| io::Error::from_raw_os_error(libc::EINVAL))?;
        // SAFETY: in bounds of the slot's live bytes.
        let start = unsafe { self.data.add(range.start) };
        self.exposed_end = self.exposed_end.max(range.end);
        let ring = self.ring();
        let watched = ring.watches();
        let watch = watched
            .get(&tag)
            .ok_or_else(|| io::Error::from_raw_os_error(libc::EBADF))?;
        let mut table = ring.tx();
        assert_eq!(
            table.entries[self.index as usize].outstanding, 0,
            "one send per slot at a time"
        );
        let send_id = table.next_send + 1;
        let zero_copy = send_id < SEND_ID_LIMIT && ring.completion.reserve_send();
        if zero_copy {
            table.next_send = send_id;
            table.sends.insert(send_id, self.index);
        }
        let entry = &mut table.entries[self.index as usize];
        if !zero_copy {
            // SAFETY: this slot pins the bytes and the watch pins the descriptor.
            let n = unsafe {
                libc::send(
                    watch.fd.as_raw_fd(),
                    start.cast(),
                    range.len(),
                    libc::MSG_NOSIGNAL | libc::MSG_DONTWAIT,
                )
            };
            entry.result = Some(if n < 0 {
                -io::Error::last_os_error().raw_os_error().unwrap()
            } else {
                n as i32
            });
            drop(table);
            drop(watched);
            self.submitted = true;
            return Ok(());
        }
        let registered = entry.registered;
        entry.tag = tag;
        entry.result = None;
        entry.outstanding += 1;
        entry.notifs += 1;
        entry.send_id = send_id;
        entry.cancel_queued = false;
        let send = opcode::SendZc::new(types::Fd(watch.fd.as_raw_fd()), start, len)
            .buf_index(registered.then_some(self.index as u16))
            .flags(libc::MSG_NOSIGNAL | libc::MSG_WAITALL)
            .zc_flags(REPORT_USAGE)
            .build()
            .user_data(send_id);
        ring.completion.push(send, Some(watch.fd.clone()));
        drop(table);
        drop(watched);
        self.submitted = true;
        // Only the poller's owner holds a send target, so it submits now.
        self.poller.submit_or_wake(true);
        Ok(())
    }

    pub fn state(&self) -> TxState {
        let table = self.ring().tx();
        let entry = &table.entries[self.index as usize];
        match (entry.result, entry.outstanding) {
            (Some(result), 0) => TxState::Sent(result),
            (_, 0) if !self.submitted => TxState::Filling,
            _ => TxState::Sending,
        }
    }

    /// Ask the kernel to end this slot's send now. Its answer (a partial
    /// count or `-ECANCELED`) arrives as any other.
    pub fn cancel(&self) {
        let ring = self.ring();
        let mut table = ring.tx();
        let entry = &mut table.entries[self.index as usize];
        if entry.outstanding != 0 && !entry.cancel_queued {
            // A queued cancel targets this send even if its answer is reaped
            // and another send on the same slot is queued before the cancel enters.
            entry.cancel_queued = true;
            ring.completion.push(
                io_uring::opcode::AsyncCancel::new(entry.send_id)
                    .build()
                    .user_data(super::REMOVED),
                None,
            );
            drop(table);
            self.poller.submit_or_wake(true);
        }
    }
}

impl Drop for TxSlot {
    fn drop(&mut self) {
        let ring = self.ring();
        let mut table = ring.tx();
        table.entries[self.index as usize].held = false;
        if table.entries[self.index as usize].busy() {
            return;
        }
        let first = table.idle.is_empty();
        ring.recycle(&mut table, self.index);
        drop(table);
        // A turn already blocked on another thread chose its timeout with no
        // slot kept; wake it so it bounds the wait for the trim.
        if first {
            self.poller.wake();
        }
    }
}

impl Uring {
    pub(super) fn tx(&self) -> MutexGuard<'_, Table> {
        self.tx.lock().unwrap_or_else(|e| e.into_inner())
    }

    #[cfg(test)]
    pub(super) fn busy_tx_slots(&self) -> usize {
        self.tx()
            .entries
            .iter()
            .filter(|entry| entry.busy())
            .count()
    }

    fn register(&self, index: u32, bytes: &mut [u8]) -> bool {
        if !self.completion.sparse {
            return false;
        }
        let iov = libc::iovec {
            iov_base: bytes.as_mut_ptr().cast(),
            iov_len: bytes.len(),
        };
        // SAFETY: the bytes stay alive and in place until unregistered or
        // leaked with the ring (Table::drop).
        unsafe { self.completion.ring.update_buffer(index, iov) }.is_ok()
    }

    fn unregister(&self, index: u32) {
        let iov = libc::iovec {
            iov_base: std::ptr::null_mut(),
            iov_len: 0,
        };
        // SAFETY: an empty entry names no memory.
        let _ = unsafe { self.completion.ring.update_buffer(index, iov) };
    }

    /// An entry neither held nor busy keeps its bytes for the next send.
    fn recycle(&self, table: &mut Table, index: u32) {
        table.entries[index as usize].result = None;
        table.idle.push(index);
    }

    /// Whether idle slots wait for a trim, so a blocking turn must wake for it.
    pub(super) fn tx_kept(&self) -> bool {
        !self.tx().idle.is_empty()
    }

    /// Under the driver turn: free every idle slot once a full [`TRIM`] has
    /// passed with none taken.
    pub(super) fn trim(&self) {
        let mut table = self.tx();
        if table.idle.is_empty() {
            table.trim_since = None;
            return;
        }
        let now = std::time::Instant::now();
        let taken = table.taken;
        match table.trim_since {
            Some(since) if table.trim_seen == taken => {
                if now.duration_since(since) < TRIM {
                    return;
                }
            }
            _ => {
                table.trim_seen = taken;
                table.trim_since = Some(now);
                return;
            }
        }
        table.trim_since = None;
        let table = &mut *table;
        for index in table.idle.drain(..) {
            let entry = &mut table.entries[index as usize];
            if entry.registered {
                self.unregister(index);
                entry.registered = false;
            }
            entry.bytes = Box::default();
            table.free.push(index);
        }
    }

    /// Apply one transmit completion. Returns the tag to ready, if any.
    pub(super) fn tx_complete(&self, user_data: u64, result: i32, flags: u32) -> Option<u64> {
        use io_uring::cqueue;
        let mut table = self.tx();
        let notif = cqueue::notif(flags);
        let more = cqueue::more(flags);
        let index = if notif || !more {
            table.sends.remove(&user_data)?
        } else {
            *table.sends.get(&user_data)?
        };
        let entry = &mut table.entries[index as usize];
        if notif {
            self.completion.release_send(1);
            entry.notifs -= 1;
            let copied = result as u32 & ZC_COPIED != 0;
            let (held, tag, busy) = (entry.held, entry.tag, entry.busy());
            table.notified += 1;
            table.copied += u64::from(copied);
            if !held && !busy {
                self.recycle(&mut table, index);
            }
            return held.then_some(tag);
        }
        entry.outstanding -= 1;
        entry.result = Some(result);
        self.completion.release_send(1 + usize::from(!more));
        if !more {
            // No notification follows a send that failed before taking data.
            entry.notifs -= 1;
        }
        let (held, tag, busy) = (entry.held, entry.tag, entry.busy());
        if !held && !busy {
            self.recycle(&mut table, index);
        }
        held.then_some(tag)
    }
}
