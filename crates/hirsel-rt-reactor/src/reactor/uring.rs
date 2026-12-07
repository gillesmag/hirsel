//! The io_uring backend of a [`Poller`](super::Poller): one ring per owner,
//! its mailbox, and the multishot polls of its watched descriptors.
use super::{
    Backend, PollEvents, Poller, REGISTER_SEND_MSG_RING, ReactorPlan, Turn, WAKE, sys::INTEREST,
    transmit,
};
use super::{COMPLETION_READY, FILE_READY};
use crate::ready::{Event, Ready};
use std::{
    collections::VecDeque,
    io,
    os::fd::{AsRawFd, OwnedFd},
    sync::{Arc, Mutex},
};
mod completion;
mod file;
pub use file::{FileBuffer, FileBuffers, FileRequest, FileRing};
pub(super) mod recv;
mod ring;
mod watch;
use completion::Completion;
use ring::Ring;
use watch::{REMOVE, Watches};

/// A one-shot file operation for a slot's completion ring.
pub type FileEntry = io_uring::squeue::Entry;

/// Post a `WAKE` completion to the ring `fd` without a source ring
/// (`IORING_REGISTER_SEND_MSG_RING`, 6.13). The kernel posts it into the
/// target's completion queue at once and wakes a thread waiting there.
pub(super) fn msg_ring_wake(fd: i32) -> io::Result<()> {
    let entry = io_uring::opcode::MsgRingData::new(io_uring::types::Fd(fd), 0, WAKE, None).build();
    // SAFETY: the kernel reads one initialized submission entry.
    let rc = unsafe {
        libc::syscall(
            libc::SYS_io_uring_register,
            -1,
            REGISTER_SEND_MSG_RING,
            (&raw const entry).cast::<libc::c_void>(),
            1,
        )
    };
    if rc < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// An io_uring ring with one multishot poll per watched descriptor, set up
/// `COOP_TASKRUN | TASKRUN_FLAG`.
///
/// The ring belongs to one thread at a time, its owner: a unit pool slot's
/// worker thread, or a tied run's driver. A poll's readiness is task work on
/// the thread that armed it, which under `COOP_TASKRUN` runs at that thread's
/// next return to user space without an interrupt; so only the owner submits
/// (it arms every poll) and only the owner waits; a slot's thread never gives
/// its slot up. Other threads post entries to the mailbox and wake the owner
/// with a MSG_RING completion. The owner learns of pending task work from
/// `IORING_SQ_TASKRUN` without a syscall.
pub(super) struct Uring {
    pub(super) plan: ReactorPlan,
    pub(super) ring: Ring,
    /// Multishot receives and their buffers. Lock before `sq`, and never
    /// while holding an arrival queue.
    received: Mutex<recv::Receives>,
    /// The mailbox: entries for the owner to submit, in order.
    sq: Mutex<Submissions>,
    /// Lock before `tx` and `sq`.
    pub(super) watched: Mutex<Watches>,
    /// Transmit slots and their zero-copy sends. Lock before `sq`.
    pub(super) tx: Mutex<transmit::Table>,
    /// The kernel runs SEND_ZC.
    pub(super) zc: bool,
    pub(super) completion: Completion,
    files: std::sync::OnceLock<FileRing>,
    #[cfg(test)]
    pub(super) refuse_submit: std::sync::atomic::AtomicBool,
}

struct Submission {
    entry: io_uring::squeue::Entry,
    /// The kernel resolves an fd number when it consumes the entry. Keep
    /// the descriptor open through a short or failed enter, even after close.
    _fd: Option<Arc<OwnedFd>>,
}

#[derive(Default)]
struct Submissions {
    entries: VecDeque<Submission>,
    /// Prefix already visible in the SQ. The rest waits for space.
    published: usize,
}

impl Submissions {
    fn consumed(&mut self, remaining: usize) {
        self.entries.drain(..self.published - remaining);
        self.published = remaining;
    }
}

fn push_entry(sq: &Mutex<Submissions>, entry: io_uring::squeue::Entry, fd: Option<Arc<OwnedFd>>) {
    let mut pending = sq.lock().unwrap_or_else(|error| error.into_inner());
    pending.entries.push_back(Submission { entry, _fd: fd });
}

fn queue_due(ring: &Ring, mailbox: &Mutex<Submissions>) -> bool {
    ring.cq_len() != 0
        || ring.taskrun()
        || ring.overflowed()
        || !mailbox
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .entries
            .is_empty()
}

/// Publish what fits of the mailbox; true when entries still wait for SQ room.
fn publish(ring: &Ring, mailbox: &Mutex<Submissions>) -> bool {
    let mut pending = mailbox.lock().unwrap_or_else(|error| error.into_inner());
    while let Some(submission) = pending.entries.get(pending.published) {
        // SAFETY: the owner holds the turn and is the only SQ writer. The mailbox
        // pins each fd. Completion callers keep operand storage live until their
        // result, and zero-copy sends keep it through the notification.
        if !unsafe { ring.push(&submission.entry) } {
            return true;
        }
        pending.published += 1;
    }
    false
}

/// Submit the mailbox and preserve the unconsumed prefix across short or failed
/// enters. A turn that may block first submits, without waiting, every SQ batch
/// the mailbox fills: an entry left in the mailbox cannot complete to end the wait.
fn enter_queue(
    ring: &Ring,
    mailbox: &Mutex<Submissions>,
    mut timeout_ns: Option<u64>,
    refuse_submit: bool,
) -> io::Result<usize> {
    while publish(ring, mailbox) && timeout_ns != Some(0) {
        let before = ring.sq_len();
        let result = ring.submit(0, None);
        mailbox
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .consumed(ring.sq_len());
        result?;
        if ring.sq_len() == before {
            // The kernel took nothing; come back next turn instead of sleeping.
            timeout_ns = Some(0);
        }
    }
    if timeout_ns == Some(0) && ring.sq_len() == 0 && !ring.taskrun() && !ring.overflowed() {
        return Ok(0);
    }
    let result = match timeout_ns {
        Some(0) if refuse_submit => Err(io::Error::from_raw_os_error(libc::EBUSY)),
        Some(0) => ring.submit(0, None),
        None => ring.submit(1, None),
        Some(ns) => ring.submit(1, Some(ns)),
    };
    let mut pending = mailbox.lock().unwrap_or_else(|error| error.into_inner());
    // Only the owner reads how much of this submission batch the kernel consumed.
    pending.consumed(ring.sq_len());
    result
}

impl Uring {
    #[cfg(test)]
    pub(super) const ENTRIES: u32 = ReactorPlan::DEFAULT.sq_entries;

    #[cfg(test)]
    pub(super) fn open() -> io::Result<Uring> {
        Self::open_with(ReactorPlan::DEFAULT)
    }

    #[cfg(test)]
    pub(super) fn with_cq_size(completions: u32) -> io::Result<Uring> {
        Self::with_cq_sizes(completions, ReactorPlan::DEFAULT.completion_cq)
    }

    #[cfg(test)]
    pub(super) fn with_cq_sizes(readiness: u32, completion: u32) -> io::Result<Uring> {
        Self::open_with(ReactorPlan {
            readiness_cq: readiness,
            completion_cq: completion,
            ..ReactorPlan::DEFAULT
        })
    }

    /// A ring whose kernel runs multishot polls, bounded waits and blind
    /// MSG_RING wakes.
    pub(super) fn open_with(plan: ReactorPlan) -> io::Result<Uring> {
        use io_uring::opcode;
        let unsupported = || io::Error::from(io::ErrorKind::Unsupported);
        let ring = Ring::new(plan.sq_entries, plan.readiness_cq, true)?;
        if !ring.supports(&[
            opcode::Send::CODE,
            opcode::AsyncCancel::CODE,
            opcode::PollAdd::CODE,
            opcode::PollRemove::CODE,
            opcode::MsgRingData::CODE,
            opcode::OpenAt2::CODE,
            opcode::Statx::CODE,
            opcode::Close::CODE,
            opcode::RenameAt::CODE,
            opcode::UnlinkAt::CODE,
            opcode::MkDirAt::CODE,
        ])? {
            return Err(unsupported());
        }
        let zc = ring.supports(&[opcode::SendZc::CODE])?;
        let completion = Completion::open(plan, zc)?;
        // A send notification can arrive while the owner waits on the
        // readiness ring. Signal an eventfd when the CQ advances so a pending
        // notification remains visible until the readiness ring takes it.
        let completion_event = super::sys::eventfd()?;
        completion.ring.notify_via(completion_event.as_raw_fd())?;
        let uring = Uring {
            plan,
            ring,
            received: Mutex::default(),
            sq: Mutex::default(),
            watched: Mutex::default(),
            tx: Mutex::default(),
            zc,
            completion,
            files: std::sync::OnceLock::new(),
            #[cfg(test)]
            refuse_submit: std::sync::atomic::AtomicBool::new(false),
        };
        // Every wake is a blind MSG_RING: it must post its completion.
        msg_ring_wake(uring.ring.as_raw_fd())?;
        // SAFETY: no poller exists yet; this is the only completion reader.
        let woken = unsafe { uring.ring.next() }.is_some_and(|cqe| cqe.user_data() == WAKE);
        if !woken {
            return Err(unsupported());
        }
        uring.add(COMPLETION_READY, Arc::new(completion_event))?;
        Ok(uring)
    }

    fn refused_submit(&self) -> bool {
        #[cfg(test)]
        if self
            .refuse_submit
            .load(std::sync::atomic::Ordering::Relaxed)
        {
            return true;
        }
        false
    }

    /// Post a readiness entry for the owner's next enter.
    pub(super) fn push(&self, entry: io_uring::squeue::Entry, fd: Option<Arc<OwnedFd>>) {
        push_entry(&self.sq, entry, fd);
    }

    #[cfg(test)]
    pub(super) fn pending_submissions(&self) -> usize {
        self.sq
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entries
            .len()
    }

    pub(super) fn due(&self) -> bool {
        queue_due(&self.ring, &self.sq)
            || self.watches().due()
            || self.completion.due()
            || self.files.get().is_some_and(FileRing::due)
    }

    pub(super) fn enter(&self, timeout_ns: Option<u64>) {
        let refused = self.refused_submit();
        self.completion.enter(refused);
        let timeout_ns = if self.completion.due() || self.files.get().is_some_and(FileRing::due) {
            Some(0)
        } else {
            timeout_ns
        };
        let result = enter_queue(&self.ring, &self.sq, timeout_ns, refused);
        if result.is_err_and(|error| error.raw_os_error() == Some(libc::EBADR)) {
            self.recover_watches();
        }
    }

    /// One owner turn into `out`. A timeout of Some(0) does not block and
    /// None blocks until a completion.
    pub(super) fn wait(&self, out: &mut [Event], timeout_ns: Option<u64>) -> io::Result<usize> {
        let dropped = self.ring.dropped();
        self.completion.check_dropped()?;
        let limit = self.plan.completions as usize;
        let mut remaining = limit;
        let mut completion_left = limit;
        let files = self.files.get();
        let completed_files = files.map_or(Ok(0), |files| files.drive(false))?;
        let n = self.completion.reap(self, out, &mut completion_left);
        let mut watches = self.watches();
        watches.recover_if_dropped(dropped);
        self.fail_receives_if_dropped(dropped);
        let n = n + self.reap(&mut watches, &mut out[n..], &mut remaining)?;
        let recovering = watches.submit_recovery(self)?;
        drop(watches);
        self.trim();
        // Kept transmit slots are freed by a later turn, so do not sleep
        // past their trim.
        let trim_ns = transmit::TRIM.as_nanos() as u64;
        let timeout_ns = if n != 0
            || completed_files != 0
            || remaining < limit
            || completion_left == 0
            || recovering
        {
            Some(0)
        } else if self.tx_kept() && timeout_ns.is_none_or(|ns| ns > trim_ns) {
            Some(trim_ns)
        } else {
            timeout_ns
        };
        self.enter(timeout_ns);
        if let Some(files) = files {
            files.drive(false)?;
        }
        if n != 0 {
            return Ok(n);
        }
        let n = self.completion.reap(self, out, &mut completion_left);
        let n = n + self.reap(&mut self.watches(), &mut out[n..], &mut remaining)?;
        self.trim();
        Ok(n)
    }

    /// Translate posted completions into `(tag, flags)` events. A poll that
    /// ends (no `F_MORE`) is re-armed through the mailbox unless a removal or
    /// an adoption replaced it: the kernel ends a multishot poll when the
    /// completion queue overflows, and cancels it when its arming thread exits.
    /// Append synthetic rechecks after real readiness events.
    fn reap(
        &self,
        watches: &mut Watches,
        out: &mut [Event],
        remaining: &mut usize,
    ) -> io::Result<usize> {
        let mut n = 0;
        while *remaining != 0 && n < out.len() {
            // SAFETY: the owner holds its turn, the only completion reader.
            let Some(cqe) = (unsafe { self.ring.next() }) else {
                break;
            };
            *remaining -= 1;
            let data = cqe.user_data();
            let (tag, flags) = match data {
                WAKE => (WAKE, Ready::READABLE),
                data if data & REMOVE != 0 => {
                    watches.removed(data & !REMOVE, cqe.result())?;
                    continue;
                }
                data if data & recv::RECV != 0 => {
                    let Some(tag) = self.receive_completed(&cqe) else {
                        continue;
                    };
                    (tag, Ready::READABLE)
                }
                _ => {
                    let res = cqe.result();
                    let Some(tag) = watches.polled(self, cqe)? else {
                        continue;
                    };
                    if res <= 0 || matches!(tag, COMPLETION_READY | FILE_READY) {
                        continue;
                    }
                    (tag, Ready::from_poll_mask(res as u32))
                }
            };
            out[n] = Event::new(tag, flags);
            n += 1;
        }
        Ok(n + watches.recheck(&mut out[n..]))
    }
}

impl Poller {
    pub(super) fn add_uring(&self, fd: &Arc<OwnedFd>, tag: u64, owner: bool) -> io::Result<()> {
        let Backend::Uring(ring) = &self.backend else {
            unreachable!()
        };
        ring.add(tag, fd.clone())?;
        if !owner {
            self.wake();
        }
        Ok(())
    }

    pub(super) fn remove_uring(
        &self,
        fd: i32,
        tag: u64,
        closing: bool,
        owner: bool,
    ) -> io::Result<()> {
        let Backend::Uring(ring) = &self.backend else {
            unreachable!()
        };
        if closing {
            // SAFETY: a live descriptor this process alone holds; a
            // receive shutdown changes nothing the close that follows
            // does not.
            unsafe { libc::shutdown(fd, libc::SHUT_RD) };
        }
        if ring.remove(tag) {
            self.submit_or_wake(owner);
        }
        Ok(())
    }

    pub(super) fn poll_uring<'a>(
        &'a self,
        mut events: Turn<'a>,
        timeout_ns: Option<u64>,
    ) -> io::Result<Option<PollEvents<'a>>> {
        let Backend::Uring(ring) = &self.backend else {
            unreachable!()
        };
        crate::note_poll_wait();
        // Filled once: a turn reports the prefix it wrote, so the buffer
        // keeps its length rather than being refilled every turn.
        events.resize(2 * ring.plan.poll_batch as usize, Event::EMPTY);
        let len = ring.wait(&mut events, timeout_ns)?;
        let len = self.dispatch_udp_slot(&mut events[..len]);
        Ok(Some(PollEvents(events, len)))
    }

    /// A unit pool slot's turn on its own io_uring ring: submit its mailbox
    /// and reap into `out`, blocking up to `timeout_ns` (None: until a
    /// completion; Some(0): not at all). Returns the events written.
    pub fn wait_slot(&self, out: &mut [Event], timeout_ns: Option<u64>) -> io::Result<usize> {
        let Backend::Uring(ring) = &self.backend else {
            unreachable!("a pool waits on an epoll slot poller directly")
        };
        let _turn = self.events.lock().unwrap_or_else(|e| e.into_inner());
        let timeout_ns = if self.udp_due() { Some(0) } else { timeout_ns };
        let len = ring.wait(out, timeout_ns)?;
        Ok(self.dispatch_udp_slot(&mut out[..len]))
    }

    /// io_uring: whether the owner has anything to take from its ring now: a
    /// posted completion, task work the kernel queued for it, or a mailbox
    /// entry to submit. Read without entering the kernel.
    pub fn due(&self) -> bool {
        let Backend::Uring(ring) = &self.backend else {
            return false;
        };
        ring.due() || self.udp_due()
    }
}

impl Poller {
    /// Drain all file callbacks on the worker before its issuer thread exits.
    pub fn drain_files(&self) -> io::Result<()> {
        if let Backend::Uring(owner) = &self.backend
            && let Some(files) = owner.files.get()
        {
            files.drain()?;
        }
        Ok(())
    }

    /// Create the slot's file ring on its issuing worker. The readiness ring
    /// watches its work eventfd while the worker sleeps.
    ///
    /// # Safety
    /// Only the slot owner may initialize its file issuer.
    pub unsafe fn file_ring(&self) -> io::Result<&FileRing> {
        let Backend::Uring(owner) = &self.backend else {
            return Err(io::Error::from(io::ErrorKind::Unsupported));
        };
        if let Some(files) = owner.files.get() {
            return Ok(files);
        }
        let files = FileRing::with_workers(
            owner.plan.sq_entries,
            owner.plan.iowq_bounded,
            owner.plan.iowq_unbounded,
        )?;
        let fd = files.work_event()?;
        // Only the slot owner initializes its file issuer.
        owner.add(FILE_READY, Arc::new(fd))?;
        owner
            .files
            .set(files)
            .map_err(|_| io::Error::from_raw_os_error(libc::EBUSY))?;
        Ok(owner.files.get().unwrap())
    }

    /// # Safety
    /// The running slot pins the request and its operands until the callback.
    pub unsafe fn submit_file(&self, request: *const FileRequest) -> bool {
        if !matches!(self.backend, Backend::Uring(_)) {
            return false;
        }
        match unsafe { self.file_ring() } {
            // SAFETY: the caller owns this slot and pins every operand.
            Ok(files) => unsafe { files.queue(&*request) },
            Err(e) => unsafe {
                FileRequest::finish(request, -e.raw_os_error().unwrap_or(libc::EIO))
            },
        }
        true
    }
}
