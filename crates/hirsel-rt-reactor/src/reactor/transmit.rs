//! Ordinary SEND and SEND_ZC share one operation-id table and CQE dispatcher.
//! A SEND result owns the exact accepted prefix. In particular a one-byte
//! WebSocket send commits its public opcode only on a result of one. An
//! ordinary slot is released after the result and the caller's claim. A
//! cancelled operation keeps its slot until the original CQE arrives.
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
//! A zero-copy slot is registered as a fixed buffer while it holds bytes, at its own
//! index of a sparse table, so a send pins no pages per call. A slot that
//! ends idle keeps its bytes for the next send while sends continue, as many
//! as the busiest moment needed (a stalled peer holds a socket buffer's worth
//! awaiting notifications), so steady sending allocates nothing. Once a full
//! [`TRIM`] passes with no slot taken, the driver turn unregisters and frees
//! every idle slot: a ring that stopped sending holds no slot bytes, and a
//! connection that is not sending never holds a slot. A refused registration (a memory-lock limit) leaves the slot
//! unregistered, and its sends name its bytes directly. When such a send
//! is refused because the kernel cannot pin its pages (`-ENOMEM`, the user's
//! memory-lock limit), it takes no bytes and is sent again by copying. A
//! refused send that is not sent again (cancelled before its answer, or its
//! socket released) answers `-ECANCELED`: the limit costs speed, never a
//! send's outcome.
use super::{Backend, Poller, TxState, Uring};
use std::{
    collections::HashMap,
    io,
    ops::Range,
    os::fd::{AsRawFd, OwnedFd},
    sync::{Arc, MutexGuard, Weak},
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
    keep: bool,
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

#[derive(Clone)]
struct Flight {
    index: u32,
    zero_copy: bool,
    /// The socket and the slot's byte range, for a zero-copy send the
    /// kernel refuses to pin that is sent again by copying. Weak, so a
    /// send in the kernel never holds a released socket open.
    fd: Weak<OwnedFd>,
    range: Range<u32>,
}

#[derive(Default)]
pub(super) struct Table {
    entries: Vec<Entry>,
    next_send: u64,
    sends: HashMap<u64, Flight>,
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
    /// Zero-copy sends the kernel refused to pin (`-ENOMEM`).
    pub(super) refused: u64,
}

impl Drop for Table {
    fn drop(&mut self) {
        // Uring drained ordinary sends. Zero-copy pages may still be read
        // by the kernel after close until their notifications.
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
        self.allocate_tx(len, true)
    }

    fn allocate_tx(self: &Arc<Self>, len: usize, zero_copy: bool) -> Option<TxSlot> {
        let Backend::Uring(ring) = &self.backend else {
            return None;
        };
        if zero_copy && !ring.zc {
            return None;
        }
        let mut table = ring.tx();
        let index = match table
            .idle
            .iter()
            .position(|&i| zero_copy && table.entries[i as usize].bytes.len() == len)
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
                entry.keep = zero_copy;
                entry.registered =
                    zero_copy && index < REGISTERED && ring.register(index, &mut entry.bytes);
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

    /// Queue one ordinary SEND on the watched socket. The owner flushes all
    /// ready sends together on its next turn. Other threads wake that owner.
    pub fn queue_send(
        self: &Arc<Self>,
        tag: u64,
        prefix: &[u8],
        tail: &[u8],
        owner: bool,
    ) -> io::Result<TxSlot> {
        let len = prefix
            .len()
            .saturating_add(tail.len())
            .min(i32::MAX as usize);
        let mut slot = self
            .allocate_tx(len, false)
            .ok_or_else(|| io::Error::from_raw_os_error(libc::ENOBUFS))?;
        let first = prefix.len().min(len);
        let bytes = slot.bytes();
        bytes[..first].copy_from_slice(&prefix[..first]);
        bytes[first..].copy_from_slice(&tail[..len - first]);
        slot.queue(tag, 0..len, false)?;
        if !owner {
            self.wake();
        }
        Ok(slot)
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
        self.queue(tag, range, true)?;
        self.poller.submit_or_wake(true);
        Ok(())
    }

    fn queue(&mut self, tag: u64, range: Range<usize>, prefer_zc: bool) -> io::Result<()> {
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
        if send_id >= SEND_ID_LIMIT {
            return Err(io::Error::from_raw_os_error(libc::ENOSPC));
        }
        let zero_copy = prefer_zc && ring.zc && ring.completion.reserve_send();
        table.next_send = send_id;
        let offset = range.start as u32;
        table.sends.insert(
            send_id,
            Flight {
                index: self.index,
                zero_copy,
                fd: Arc::downgrade(&watch.fd),
                range: offset..offset + len,
            },
        );
        let entry = &mut table.entries[self.index as usize];
        entry.tag = tag;
        entry.result = None;
        entry.outstanding += 1;
        entry.notifs += usize::from(zero_copy);
        entry.send_id = send_id;
        entry.cancel_queued = false;
        let fd = types::Fd(watch.fd.as_raw_fd());
        let send = if zero_copy {
            opcode::SendZc::new(fd, start, len)
                .buf_index(entry.registered.then_some(self.index as u16))
                .flags(libc::MSG_NOSIGNAL | libc::MSG_WAITALL)
                .zc_flags(REPORT_USAGE)
                .build()
        } else {
            opcode::Send::new(fd, start, len)
                .flags(libc::MSG_NOSIGNAL)
                .build()
        };
        ring.completion
            .push(send.user_data(send_id), Some(watch.fd.clone()));
        drop(table);
        drop(watched);
        self.submitted = true;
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

    /// Consume the accepted count or negative errno exactly once.
    pub fn take_result(&mut self) -> Option<i32> {
        self.ring().tx().entries[self.index as usize].result.take()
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
            let id = entry.send_id;
            if ring.completion.withdraw(id) {
                drop(table);
                ring.tx_complete(id, -libc::ECANCELED, 0);
                return;
            }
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
        let first = table.entries[self.index as usize].keep && table.idle.is_empty();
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
        let entry = &mut table.entries[index as usize];
        entry.result = None;
        if entry.keep {
            table.idle.push(index);
        } else {
            entry.bytes = Box::default();
            table.free.push(index);
        }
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
        let Flight {
            index,
            zero_copy,
            fd,
            range,
        } = if notif || !more {
            table.sends.remove(&user_data)?
        } else {
            table.sends.get(&user_data)?.clone()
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
        if zero_copy {
            self.completion.release_send(1 + usize::from(!more));
        }
        if zero_copy && !more {
            // No notification follows a send that failed before taking data.
            entry.notifs -= 1;
        }
        // The kernel refused to account the pages it would pin (a memory-lock
        // limit shared by the user's processes), so it took none of the
        // bytes: a send that took some answers its partial count.
        let refused = zero_copy && result == -libc::ENOMEM;
        let result = if refused {
            table.refused += 1;
            -libc::ECANCELED
        } else {
            result
        };
        if refused
            && !table.entries[index as usize].cancel_queued
            && let Some(socket) = fd.upgrade()
        {
            // Send them by copying instead. The socket's writer starts its
            // next send only after this one's result, so the resend cannot
            // overtake later bytes on the stream. A cancel queued before this
            // answer found nothing left to end, so the send ends here.
            let send_id = table.next_send + 1;
            if send_id < SEND_ID_LIMIT {
                table.next_send = send_id;
                table.entries[index as usize].send_id = send_id;
                // SAFETY: the slot's bytes stay alive while its send is outstanding.
                let start = unsafe {
                    table.entries[index as usize]
                        .bytes
                        .as_ptr()
                        .add(range.start as usize)
                };
                let send = io_uring::opcode::Send::new(
                    io_uring::types::Fd(socket.as_raw_fd()),
                    start,
                    range.end - range.start,
                )
                .flags(libc::MSG_NOSIGNAL)
                .build();
                table.sends.insert(
                    send_id,
                    Flight {
                        index,
                        zero_copy: false,
                        fd,
                        range,
                    },
                );
                self.completion.push(send.user_data(send_id), Some(socket));
                return None;
            }
        }
        let entry = &mut table.entries[index as usize];
        entry.outstanding -= 1;
        entry.result = Some(result);
        let (held, tag, busy) = (entry.held, entry.tag, entry.busy());
        if !held && !busy {
            self.recycle(&mut table, index);
        }
        held.then_some(tag)
    }
}

impl Drop for Uring {
    fn drop(&mut self) {
        // With the last poller gone no producer or CQ reader remains. A
        // detached ordinary SEND may still be blocked on an unread socket.
        let pending: Vec<_> = self
            .tx()
            .sends
            .iter()
            .filter_map(|(&id, flight)| (!flight.zero_copy).then_some(id))
            .collect();
        if pending.is_empty() {
            return;
        }
        for id in pending {
            if self.completion.withdraw(id) {
                self.tx_complete(id, -libc::ECANCELED, 0);
            } else {
                self.completion.push(
                    io_uring::opcode::AsyncCancel::new(id)
                        .build()
                        .user_data(super::REMOVED),
                    None,
                );
            }
        }
        while self.tx().sends.values().any(|flight| !flight.zero_copy) {
            if self.completion.check_dropped().is_err() {
                std::process::abort();
            }
            // SAFETY: exclusive teardown is the last CQ reader.
            if let Some(cqe) = unsafe { self.completion.ring.next() } {
                self.tx_complete(cqe.user_data(), cqe.result(), cqe.flags());
            } else if self
                .completion
                .wait_for_result()
                .is_err_and(|error| error.kind() != io::ErrorKind::Interrupted)
            {
                std::process::abort();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    #[derive(Clone, Copy, Debug)]
    enum End {
        Complete,
        Partial,
        Error,
        CancelBeforeSubmit,
        CancelAfterSubmit,
        LateAfterDrop,
    }

    #[test]
    fn owned_buffer_completion_law() {
        use End::*;
        let poller = Poller::from_uring(Uring::open().unwrap());
        let Backend::Uring(ring) = &poller.backend else {
            unreachable!()
        };
        assert!(ring.zc);
        let (socket, _peer) = std::os::unix::net::UnixStream::pair().unwrap();
        let tag = 7;
        poller.add(&Arc::new(socket.into()), tag, true).unwrap();
        for zc in [false, true] {
            for end in [
                Complete,
                Partial,
                Error,
                CancelBeforeSubmit,
                CancelAfterSubmit,
                LateAfterDrop,
            ] {
                let mut slot = poller.allocate_tx(8, zc).unwrap();
                slot.bytes().copy_from_slice(b"abcdefgh");
                slot.queue(tag, 0..8, zc).unwrap();
                let index = slot.index;
                let id = ring.tx().entries[index as usize].send_id;
                // Stand in for the kernel consuming this entry. No kernel
                // request can race the prescribed CQE and cancellation order.
                let result = match end {
                    Complete | LateAfterDrop => 8,
                    Partial => 3,
                    Error => -libc::EPIPE,
                    CancelBeforeSubmit | CancelAfterSubmit => -libc::ECANCELED,
                };
                if matches!(end, CancelBeforeSubmit) {
                    slot.cancel();
                    assert!(!ring.completion.withdraw(id));
                } else {
                    assert!(ring.completion.withdraw(id));
                    if matches!(end, CancelAfterSubmit | LateAfterDrop) {
                        slot.cancel();
                    }
                }
                let mut claim = Some(slot);
                let detached = matches!(end, LateAfterDrop);
                if detached {
                    drop(claim.take());
                }
                let more = zc && result > 0;
                if !matches!(end, CancelBeforeSubmit) {
                    assert_eq!(
                        ring.tx_complete(id, result, if more { 2 } else { 0 }),
                        (!detached).then_some(tag)
                    );
                }
                if let Some(mut claim) = claim {
                    assert_eq!(claim.take_result(), Some(result));
                    assert_eq!(claim.take_result(), None);
                }
                let released = || {
                    let table = ring.tx();
                    table
                        .free
                        .iter()
                        .chain(&table.idle)
                        .filter(|&&i| i == index)
                        .count()
                };
                // A copy has one kernel reference. Zero-copy adds one only
                // when the result promises a notification.
                assert_eq!(released(), usize::from(!more), "{zc} {end:?}");
                if more {
                    assert_eq!(ring.tx_complete(id, 0, 8), None);
                }
                assert_eq!(released(), 1, "{zc} {end:?}");
                let mut next = poller.allocate_tx(8, zc).unwrap();
                assert_eq!(next.index, index);
                next.bytes().fill(0xaa);
                assert_eq!(ring.tx_complete(id, 8, 0), None);
                assert_eq!(next.take_result(), None);
                assert_eq!(next.bytes(), &[0xaa; 8]);
            }
        }
    }

    /// A zero-copy send the kernel refuses to pin is sent again by copying
    /// exactly once, whether or not the refusal owes a notification and in
    /// either order of that notification and the copy's answer. The slot is
    /// released only at the last of them. Cancelled before the refusal
    /// arrives, it is not sent again and answers `-ECANCELED`.
    #[test]
    fn a_refused_zero_copy_send_is_copied_once_and_released_last() {
        const MORE: u32 = 2;
        const NOTIF: u32 = 8;
        let poller = Poller::from_uring(Uring::open().unwrap());
        let Backend::Uring(ring) = &poller.backend else {
            unreachable!()
        };
        assert!(ring.zc);
        let (socket, _peer) = std::os::unix::net::UnixStream::pair().unwrap();
        let tag = 7;
        poller.add(&Arc::new(socket.into()), tag, true).unwrap();
        // (a notification follows the refusal, it precedes the copy's answer,
        // the send was cancelled first)
        for (notif, early, cancel) in [
            (true, true, false),
            (true, false, false),
            (false, false, false),
            (true, false, true),
            (false, false, true),
        ] {
            let case = format!("{notif} {early} {cancel}");
            let mut slot = poller.allocate_tx(8, true).unwrap();
            slot.bytes().copy_from_slice(b"abcdefgh");
            slot.queue(tag, 0..8, true).unwrap();
            let index = slot.index as usize;
            let id = ring.tx().entries[index].send_id;
            // Stand in for the kernel consuming the zero-copy send.
            assert!(ring.completion.withdraw(id));
            if cancel {
                slot.cancel();
            }
            let refused = ring.tx().refused;
            let flags = if notif { MORE } else { 0 };
            let answer = ring.tx_complete(id, -libc::ENOMEM, flags);
            assert_eq!(ring.tx().refused, refused + 1, "{case}");
            if cancel {
                assert_eq!(answer, Some(tag), "{case}");
                assert_eq!(slot.take_result(), Some(-libc::ECANCELED), "{case}");
                assert_eq!(ring.tx().entries[index].send_id, id, "{case}");
            } else {
                assert_eq!(answer, None, "{case}");
                let copy = ring.tx().entries[index].send_id;
                assert_ne!(copy, id, "{case}");
                // The copy is queued once, for the kernel to consume.
                assert!(ring.completion.withdraw(copy), "{case}");
                assert!(!ring.completion.withdraw(copy), "{case}");
                assert_eq!(slot.state(), TxState::Sending, "{case}");
                if notif && early {
                    assert_eq!(ring.tx_complete(id, 0, NOTIF), Some(tag));
                    assert_eq!(slot.state(), TxState::Sending, "{case}");
                }
                assert_eq!(ring.tx_complete(copy, 8, 0), Some(tag), "{case}");
                if notif && !early {
                    assert!(!slot.released(), "{case}");
                    assert_eq!(ring.tx_complete(id, 0, NOTIF), Some(tag));
                }
                assert_eq!(slot.take_result(), Some(8), "{case}");
            }
            if cancel && notif {
                assert!(!slot.released(), "{case}");
                ring.tx_complete(id, 0, NOTIF);
            }
            assert!(slot.released(), "{case}");
            assert!(ring.tx().sends.is_empty(), "{case}");
        }
    }

    #[test]
    fn ordinary_send_resubmits_only_the_unaccepted_suffix() {
        let (mut sockets, key, mut peer) = super::super::tests::small_pair();
        let poller = Poller::from_uring(Uring::open().unwrap());
        sockets.poller = Some(poller.clone());
        let tag = sockets.arm(key, true, 1).unwrap();
        let message: Vec<_> = (0..256 * 1024).map(|i| (i % 251) as u8).collect();
        let mut sent = 0;
        let mut received = vec![0; message.len()];
        while sent < message.len() {
            let mut slot = poller
                .queue_send(tag, &message[sent..sent + 1], &message[sent + 1..], true)
                .unwrap();
            let count = loop {
                sockets.poll(Some(10_000_000), |_| {}).unwrap();
                if let Some(count) = slot.take_result() {
                    break count;
                }
            };
            assert!(count > 0);
            if sent == 0 {
                assert!((count as usize) < message.len());
            }
            let next = sent + count as usize;
            peer.read_exact(&mut received[sent..next]).unwrap();
            sent = next;
        }
        assert_eq!(received, message);
    }
}
