//! The io_uring backend of a [`Poller`](super::Poller): one ring per owner,
//! its mailbox, and the multishot polls of its watched descriptors.
use super::{
    Backend, COMPLETION_READY, PollEvents, Poller, REGISTER_SEND_MSG_RING, REMOVED, ReactorPlan,
    Turn, WAKE, sys::INTEREST, transmit,
};
use crate::ready::{Event, Ready};
use std::{
    collections::VecDeque,
    io,
    os::fd::{AsRawFd, OwnedFd},
    sync::{Arc, Mutex, OnceLock},
};
mod completion;
mod file;
pub use file::{FileBuffer, FileBuffers, FileIssuer, FileRequest, FileRing};
pub(super) mod recv;
mod ring;
mod watch;
use completion::Completion;
use file::{CompletedFiles, FILE, FileQueue};
use ring::Ring;
use watch::{REMOVE, Watches};

pub type FileEntry = io_uring::squeue::Entry;

#[cfg(test)]
pub(super) fn ring_probe_call_count() -> usize {
    Ring::probe_call_count()
}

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

/// Set once the process has verified blind `IORING_REGISTER_SEND_MSG_RING`
/// posts a `WAKE` completion on this kernel.
static MSG_RING_PROBED: OnceLock<()> = OnceLock::new();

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
    sq: Mutex<Submissions>,
    /// Lock before `tx` and `sq`.
    pub(super) watched: Mutex<Watches>,
    /// Transmit slots and their zero-copy sends. Lock before `sq`.
    pub(super) tx: Mutex<transmit::Table>,
    pub(super) zc: bool,
    /// Secondary completion ring for TCP `SEND`/`SEND_ZC`, opened lazily on
    /// first transmit-slot use so non-network binaries open half as many rings.
    completion: OnceLock<Completion>,
    /// Serializes lazy `completion` creation (lock before `watched`/`tx`/`sq`).
    completion_init: Mutex<()>,
    /// One-shot file ops sharing `self.ring` directly (no `eventfd` bounce).
    /// Lock before `sq`.
    pub(super) files: FileQueue,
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
        ring.iowq_max_workers(plan.iowq_bounded, plan.iowq_unbounded)?;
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
        let files = FileQueue::new(plan.sq_entries)?;
        let uring = Uring {
            plan,
            ring,
            received: Mutex::default(),
            sq: Mutex::default(),
            watched: Mutex::default(),
            tx: Mutex::default(),
            zc,
            completion: OnceLock::new(),
            completion_init: Mutex::new(()),
            files,
            #[cfg(test)]
            refuse_submit: std::sync::atomic::AtomicBool::new(false),
        };
        if MSG_RING_PROBED.get().is_none() {
            // Every wake is a blind MSG_RING: verify once per process that it
            // posts its completion on this kernel.
            msg_ring_wake(uring.ring.as_raw_fd())?;
            // SAFETY: no poller exists yet; this is the only completion reader.
            let woken = unsafe { uring.ring.next() }.is_some_and(|cqe| cqe.user_data() == WAKE);
            if !woken {
                return Err(unsupported());
            }
            let _ = MSG_RING_PROBED.set(());
        }
        Ok(uring)
    }

    pub(super) fn completion(&self) -> Option<&Completion> {
        self.completion.get()
    }

    /// Open the transmit completion ring and wire its `eventfd` into this
    /// readiness ring on first transmit-slot use. Must be called without
    /// holding `watched`, `tx`, or `sq`.
    pub(super) fn ensure_completion(&self) -> io::Result<&Completion> {
        if let Some(completion) = self.completion.get() {
            return Ok(completion);
        }
        let _init = self
            .completion_init
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(completion) = self.completion.get() {
            return Ok(completion);
        }
        let completion = Completion::open(self.plan, self.zc)?;
        // A send notification can arrive while the owner waits on the
        // readiness ring. Signal an eventfd when the CQ advances so a pending
        // notification remains visible until the readiness ring takes it.
        let completion_event = super::sys::eventfd()?;
        completion.ring.notify_via(completion_event.as_raw_fd())?;
        self.add(COMPLETION_READY, Arc::new(completion_event))?;
        let _ = self.completion.set(completion);
        Ok(self.completion.get().expect("completion ring initialized"))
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
            || self.completion.get().is_some_and(Completion::due)
    }

    pub(super) fn enter(&self, timeout_ns: Option<u64>) {
        let refused = self.refused_submit();
        let completion_due = if let Some(completion) = self.completion.get() {
            completion.enter(refused);
            completion.due()
        } else {
            false
        };
        let timeout_ns = if completion_due { Some(0) } else { timeout_ns };
        let result = enter_queue(&self.ring, &self.sq, timeout_ns, refused);
        if result.is_err_and(|error| error.raw_os_error() == Some(libc::EBADR)) {
            self.recover_watches();
        }
    }

    pub(super) fn wait(&self, out: &mut [Event], timeout_ns: Option<u64>) -> io::Result<usize> {
        let dropped = self.ring.dropped();
        let completion = self.completion.get();
        if let Some(completion) = completion {
            completion.check_dropped()?;
        }
        self.files.check_dropped(dropped)?;
        let limit = self.plan.completions as usize;
        let mut remaining = limit;
        let mut completion_left = limit;
        let n = completion.map_or(0, |completion| {
            completion.reap(self, out, &mut completion_left)
        });
        let mut completed_files = CompletedFiles::new();
        let mut watches = self.watches();
        watches.recover_if_dropped(dropped);
        self.fail_receives_if_dropped(dropped);
        let n = n + self.reap(
            &mut watches,
            &mut out[n..],
            &mut remaining,
            &mut completed_files,
        )?;
        let recovering = watches.submit_recovery(self)?;
        drop(watches);
        completed_files.finish();
        self.files.maybe_unregister(&self.ring)?;
        self.trim();
        // Kept transmit slots are freed by a later turn, so do not sleep
        // past their trim.
        let trim_ns = transmit::TRIM.as_nanos() as u64;
        let timeout_ns = if n != 0 || remaining < limit || completion_left == 0 || recovering {
            Some(0)
        } else if self.tx_kept() && timeout_ns.is_none_or(|ns| ns > trim_ns) {
            Some(trim_ns)
        } else {
            timeout_ns
        };
        self.enter(timeout_ns);
        if n != 0 {
            return Ok(n);
        }
        let dropped = self.ring.dropped();
        let completion = self.completion.get();
        if let Some(completion) = completion {
            completion.check_dropped()?;
        }
        self.files.check_dropped(dropped)?;
        let n = completion.map_or(0, |completion| {
            completion.reap(self, out, &mut completion_left)
        });
        let mut watches = self.watches();
        watches.recover_if_dropped(dropped);
        self.fail_receives_if_dropped(dropped);
        let n = n + self.reap(
            &mut watches,
            &mut out[n..],
            &mut remaining,
            &mut completed_files,
        )?;
        let _ = watches.submit_recovery(self)?;
        drop(watches);
        completed_files.finish();
        self.files.maybe_unregister(&self.ring)?;
        self.trim();
        Ok(n)
    }

    pub(super) fn file_issuer(&self) -> FileIssuer<'_> {
        FileIssuer::new(&self.ring, &self.files)
    }

    /// # Safety
    /// The caller owns this slot and pins `request` and its operands until completion.
    pub(super) unsafe fn submit_file(&self, request: &FileRequest) {
        // SAFETY: caller upholds request pinning and single-completion contract.
        unsafe { self.files.queue_to_mailbox(&self.sq, request) };
    }

    pub(super) fn drain_files(&self) -> io::Result<()> {
        let mut out = [Event::EMPTY; 32];
        let mut completed_files = CompletedFiles::new();
        while self.files.has_pending() {
            let dropped = self.ring.dropped();
            self.files.check_dropped(dropped)?;
            let mut remaining = self.plan.completions as usize;
            let mut watches = self.watches();
            watches.recover_if_dropped(dropped);
            self.fail_receives_if_dropped(dropped);
            let _ = self.reap(&mut watches, &mut out, &mut remaining, &mut completed_files)?;
            let _ = watches.submit_recovery(self)?;
            drop(watches);
            completed_files.finish();
            if !self.files.has_pending() {
                break;
            }
            let timeout = if remaining < self.plan.completions as usize {
                Some(0)
            } else {
                None
            };
            match enter_queue(&self.ring, &self.sq, timeout, false) {
                Ok(_) => {}
                Err(e) if e.raw_os_error() == Some(libc::EBADR) => self.recover_watches(),
                Err(e)
                    if matches!(
                        e.raw_os_error(),
                        Some(libc::EINTR | libc::EBUSY | libc::EAGAIN)
                    ) => {}
                Err(e) => return Err(e),
            }
        }
        if self.files.has_registered() && self.ring.taskrun() {
            let _ = enter_queue(&self.ring, &self.sq, Some(0), false);
        }
        self.files.unregister_all(&self.ring)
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
        completed_files: &mut CompletedFiles,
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
                REMOVED => continue,
                data if data & REMOVE != 0 => {
                    let target = data & !REMOVE;
                    if target & recv::RECV != 0 {
                        self.receive_cancel_completed(target & !recv::RECV, cqe.result());
                    } else {
                        watches.removed(target, cqe.result())?;
                    }
                    continue;
                }
                data if data & FILE != 0 => {
                    let node = self
                        .files
                        .complete_to_mailbox((data & !FILE) as usize, &self.sq);
                    completed_files.push(node, cqe.result());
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
                    if res <= 0 || tag == COMPLETION_READY {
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
    pub fn drain_files(&self) -> io::Result<()> {
        if let Backend::Uring(owner) = &self.backend {
            let _turn = self.events.lock().unwrap_or_else(|e| e.into_inner());
            owner.drain_files()?;
        }
        Ok(())
    }

    /// Borrow the slot's file-buffer registration and write SQE builder on its
    /// shared `Uring`.
    ///
    /// # Safety
    /// Only the slot owner may register buffers or issue file writes on this ring.
    pub unsafe fn file_issuer(&self) -> io::Result<FileIssuer<'_>> {
        let Backend::Uring(owner) = &self.backend else {
            return Err(io::Error::from(io::ErrorKind::Unsupported));
        };
        Ok(owner.file_issuer())
    }

    /// # Safety
    /// The running slot pins the request and its operands until the callback.
    pub unsafe fn submit_file(&self, request: *const FileRequest) -> bool {
        let Backend::Uring(owner) = &self.backend else {
            return false;
        };
        // SAFETY: the caller owns this slot and pins every operand until completion.
        unsafe { owner.submit_file(&*request) };
        true
    }
}
