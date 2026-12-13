//! File SQEs have one issuer. Pool slots submit directly onto their readiness
//! `Uring` (zero `eventfd` bounce); tied threads own a standalone [`FileRing`].
//! Requests past the ring depth wait on their own parked stacks.
use super::ring::{Mapping, Ring};
use io_uring::{opcode, squeue, types};
use std::{
    cell::Cell,
    io,
    mem::MaybeUninit,
    os::fd::RawFd,
    ptr,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread::{self, ThreadId},
};

/// Completion `user_data` bit for one-shot file operations sharing `Uring.ring`.
/// Distinct from `WAKE` (`u64::MAX`), `REMOVED` (`u64::MAX - 1`),
/// `REMOVE` (`1 << 62`), `RECV` (`1 << 61`), and watch IDs (`1..RECV`).
pub(super) const FILE: u64 = 1 << 63;

const INLINE_COMPLETIONS: usize = 8;

/// Two page-aligned, independently writable group buffers. Each issuer
/// keeps the backing mappings alive while its kernel registration exists.
pub struct FileBuffers(Arc<Buffers>);

struct Buffers {
    maps: [BufferMapping; 2],
    owned: AtomicBool,
}

impl Buffers {
    fn write_range(&self, bytes: &[u8]) -> Option<(usize, usize)> {
        self.maps.iter().enumerate().find_map(|(slot, map)| {
            let offset = bytes.as_ptr().addr().checked_sub(map.base().addr())?;
            let end = offset.checked_add(bytes.len())?;
            (offset < map.len && end <= map.len).then_some((slot, end))
        })
    }
}

struct BufferMapping {
    allocation: Mapping,
    offset: usize,
    len: usize,
}

impl BufferMapping {
    fn new(len: usize, align: usize) -> io::Result<Self> {
        let mapped = len
            .checked_add(align - 1)
            .ok_or_else(|| io::Error::from_raw_os_error(libc::ENOMEM))?;
        let allocation = Mapping::new(mapped)?;
        let offset = allocation.base.addr().wrapping_neg() & (align - 1);
        Ok(Self {
            allocation,
            offset,
            len,
        })
    }

    fn base(&self) -> *mut u8 {
        // SAFETY: the mapping includes at least align - 1 spare bytes.
        unsafe { self.allocation.base.add(self.offset) }
    }
}

impl Drop for FileBuffers {
    fn drop(&mut self) {
        self.0.owned.store(false, Ordering::Release);
    }
}

impl FileBuffers {
    pub fn new(bytes_per_buffer: usize) -> io::Result<Self> {
        Self::new_aligned(bytes_per_buffer, 1)
    }

    /// Each payload starts at the requested power-of-two alignment. Only
    /// payload bytes are pinned when an issuer registers the pair.
    pub fn new_aligned(bytes_per_buffer: usize, align: usize) -> io::Result<Self> {
        if !align.is_power_of_two() || bytes_per_buffer == 0 {
            return Err(io::Error::from_raw_os_error(libc::EINVAL));
        }
        Ok(Self(Arc::new(Buffers {
            maps: [
                BufferMapping::new(bytes_per_buffer, align)?,
                BufferMapping::new(bytes_per_buffer, align)?,
            ],
            owned: AtomicBool::new(true),
        })))
    }

    pub fn buffer(&mut self, index: usize) -> &mut [u8] {
        let mapping = &self.0.maps[index];
        // SAFETY: FileBuffers is the only writer. Issuer references keep the
        // mappings alive and only inspect their addresses. Writes borrow
        // the bytes until their CQE.
        unsafe { std::slice::from_raw_parts_mut(mapping.base(), mapping.len) }
    }
}

/// One independently owned payload. Its partner and any issuers retain
/// the mappings. Only the owner of this half can modify its bytes.
pub struct FileBuffer {
    pair: Arc<FileBuffers>,
    slot: usize,
}

impl FileBuffers {
    pub fn split(self) -> [FileBuffer; 2] {
        let pair = Arc::new(self);
        [
            FileBuffer {
                pair: pair.clone(),
                slot: 0,
            },
            FileBuffer { pair, slot: 1 },
        ]
    }
}

impl FileBuffer {
    pub fn pair(&self) -> &Arc<FileBuffers> {
        &self.pair
    }

    pub fn bytes(&mut self) -> &mut [u8] {
        let map = &self.pair.0.maps[self.slot];
        // SAFETY: split consumed the original mutable owner and created
        // exactly one FileBuffer per slot. Issuers only retain the mapping.
        unsafe { std::slice::from_raw_parts_mut(map.base(), map.len) }
    }
}

pub struct FileRequest {
    entry: squeue::Entry,
    context: *const (),
    complete: unsafe fn(*const (), i32),
    next: Cell<*const Self>,
}

impl FileRequest {
    pub fn new(
        entry: squeue::Entry,
        context: *const (),
        complete: unsafe fn(*const (), i32),
    ) -> Self {
        Self {
            entry,
            context,
            complete,
            next: Cell::new(ptr::null()),
        }
    }

    /// # Safety
    /// The request and its callback context remain pinned through this call.
    pub(super) unsafe fn finish(request: *const Self, result: i32) {
        let (complete, context) = unsafe { ((*request).complete, (*request).context) };
        // SAFETY: the issuer releases all references before publishing.
        unsafe { complete(context, result) };
    }
}

struct RegisteredBuffers {
    buffers: Arc<Buffers>,
    lengths: [usize; 2],
}

struct State {
    slots: Box<[*const FileRequest]>,
    free: Vec<usize>,
    first: *const FileRequest,
    last: *const FileRequest,
    registered: Option<RegisteredBuffers>,
    last_dropped: u32,
}

// SAFETY: queued requests stay pinned on their callers' stacks until completion
// on the ring's owner thread; access to `State` is serialized by `FileQueue`.
unsafe impl Send for State {}

impl State {
    fn in_flight(&self) -> bool {
        self.free.len() != self.slots.len()
    }

    fn enqueue(&mut self, request: &FileRequest) {
        let node = ptr::from_ref(request);
        if self.last.is_null() {
            self.first = node;
        } else {
            // SAFETY: a waiting request is still pinned and only the issuer links it.
            unsafe { (*self.last).next.set(node) };
        }
        self.last = node;
    }

    fn publish_to_mailbox(&mut self, mailbox: &Mutex<super::Submissions>) {
        if self.first.is_null() || self.free.is_empty() {
            return;
        }
        let mut pending = mailbox.lock().unwrap_or_else(|e| e.into_inner());
        while !self.first.is_null() {
            let Some(slot) = self.free.pop() else {
                break;
            };
            let node = self.first;
            // SAFETY: queue pins the request until its callback.
            let request = unsafe { &*node };
            let entry = request.entry.clone().user_data(FILE | slot as u64);
            self.slots[slot] = node;
            self.first = request.next.replace(ptr::null());
            if self.first.is_null() {
                self.last = ptr::null();
            }
            pending
                .entries
                .push_back(super::Submission { entry, _fd: None });
        }
    }

    fn publish_to_ring(&mut self, ring: &Ring) {
        while !self.first.is_null() {
            let Some(&slot) = self.free.last() else {
                break;
            };
            // SAFETY: queue pins the request until its callback.
            let request = unsafe { &*self.first };
            let entry = request.entry.clone().user_data(slot as u64);
            // SAFETY: only this issuer touches the SQ; the caller pins all operands.
            if !unsafe { ring.push(&entry) } {
                break;
            }
            self.free.pop();
            self.slots[slot] = self.first;
            self.first = request.next.replace(ptr::null());
            if self.first.is_null() {
                self.last = ptr::null();
            }
        }
    }
}

/// Completed file requests collected during a reap turn so their callbacks run
/// after releasing all reactor locks, without heap allocation on the hot path.
pub(super) struct CompletedFiles {
    inline: [MaybeUninit<(*const FileRequest, i32)>; INLINE_COMPLETIONS],
    inline_len: usize,
    overflow: Vec<(*const FileRequest, i32)>,
}

impl CompletedFiles {
    pub(super) fn new() -> Self {
        Self {
            inline: [const { MaybeUninit::uninit() }; INLINE_COMPLETIONS],
            inline_len: 0,
            overflow: Vec::new(),
        }
    }

    pub(super) fn push(&mut self, node: *const FileRequest, result: i32) {
        if self.inline_len < INLINE_COMPLETIONS {
            self.inline[self.inline_len].write((node, result));
            self.inline_len += 1;
        } else {
            self.overflow.push((node, result));
        }
    }

    pub(super) fn finish(&mut self) {
        let inline_len = std::mem::replace(&mut self.inline_len, 0);
        for slot in &mut self.inline[..inline_len] {
            // SAFETY: `inline[..inline_len]` was initialized in `push`, and all
            // reactor locks have been released before waking the request owner.
            let (node, result) = unsafe { slot.assume_init() };
            unsafe { FileRequest::finish(node, result) };
        }
        for (node, result) in self.overflow.drain(..) {
            // SAFETY: as above.
            unsafe { FileRequest::finish(node, result) };
        }
    }
}

pub(in crate::reactor) struct FileQueue {
    state: Mutex<State>,
    pending: AtomicUsize,
    has_registered: AtomicBool,
}

impl FileQueue {
    pub(super) fn new(depth: u32) -> io::Result<Self> {
        if depth == 0 || depth > 32768 {
            return Err(io::Error::from_raw_os_error(libc::EINVAL));
        }
        let slots = vec![ptr::null(); depth as usize].into_boxed_slice();
        Ok(Self {
            state: Mutex::new(State {
                free: (0..slots.len()).rev().collect(),
                slots,
                first: ptr::null(),
                last: ptr::null(),
                registered: None,
                last_dropped: 0,
            }),
            pending: AtomicUsize::new(0),
            has_registered: AtomicBool::new(false),
        })
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(in crate::reactor) fn has_pending(&self) -> bool {
        self.pending.load(Ordering::Acquire) != 0
    }

    pub(in crate::reactor) fn has_registered(&self) -> bool {
        self.has_registered.load(Ordering::Acquire)
    }

    pub(super) fn check_dropped(&self, dropped: u32) -> io::Result<()> {
        if dropped == 0 {
            return Ok(());
        }
        let mut state = self.state();
        if state.last_dropped == dropped {
            return Ok(());
        }
        state.last_dropped = dropped;
        if state.in_flight() {
            return Err(io::Error::from_raw_os_error(libc::ENOMEM));
        }
        Ok(())
    }

    /// # Safety
    /// The caller pins `request`, its callback context, descriptor, and SQE
    /// operands until completion. A request can be queued only once at a time.
    pub(super) unsafe fn queue_to_mailbox(
        &self,
        mailbox: &Mutex<super::Submissions>,
        request: &FileRequest,
    ) {
        let mut state = self.state();
        self.pending.fetch_add(1, Ordering::Release);
        state.enqueue(request);
        state.publish_to_mailbox(mailbox);
    }

    pub(super) fn complete_to_mailbox(
        &self,
        slot: usize,
        mailbox: &Mutex<super::Submissions>,
    ) -> *const FileRequest {
        let mut state = self.state();
        let node = std::mem::replace(&mut state.slots[slot], ptr::null());
        debug_assert!(!node.is_null(), "invalid or duplicate file slot {slot}");
        state.free.push(slot);
        self.pending.fetch_sub(1, Ordering::Release);
        state.publish_to_mailbox(mailbox);
        node
    }

    pub(super) fn maybe_unregister(&self, ring: &Ring) -> io::Result<()> {
        if !self.has_registered() || self.has_pending() {
            return Ok(());
        }
        let mut state = self.state();
        if !state.in_flight()
            && state.first.is_null()
            && state
                .registered
                .as_ref()
                .is_some_and(|b| !b.buffers.owned.load(Ordering::Acquire))
        {
            ring.unregister_file_buffers()?;
            state.registered = None;
            self.has_registered.store(false, Ordering::Release);
        }
        Ok(())
    }

    pub(super) fn unregister_all(&self, ring: &Ring) -> io::Result<()> {
        if !self.has_registered() {
            return Ok(());
        }
        let mut state = self.state();
        if state.registered.is_some() {
            ring.unregister_file_buffers()?;
            state.registered = None;
            self.has_registered.store(false, Ordering::Release);
        }
        Ok(())
    }

    fn write_entry(&self, fd: RawFd, bytes: &[u8], offset: u64) -> squeue::Entry {
        let len = u32::try_from(bytes.len()).expect("file write exceeds SQE length");
        if self.has_registered.load(Ordering::Acquire)
            && let Some(registered) = &self.state().registered
            && let Some((slot, end)) = registered.buffers.write_range(bytes)
            && end <= registered.lengths[slot]
        {
            return opcode::WriteFixed::new(types::Fd(fd), bytes.as_ptr(), len, slot as u16)
                .offset(offset)
                .build();
        }
        opcode::Write::new(types::Fd(fd), bytes.as_ptr(), len)
            .offset(offset)
            .build()
    }

    fn register_prefixes(
        &self,
        ring: &Ring,
        buffers: &FileBuffers,
        mut lengths: [usize; 2],
    ) -> io::Result<()> {
        let mut state = self.state();
        if let Some(current) = &state.registered {
            if Arc::ptr_eq(&current.buffers, &buffers.0) {
                for (requested, pinned) in lengths.iter_mut().zip(current.lengths) {
                    *requested = (*requested).max(pinned);
                }
                if lengths == current.lengths {
                    return Ok(());
                }
            }
            // Queued and in-flight WRITE_FIXED entries still name the old slots.
            if !state.first.is_null() || state.in_flight() {
                return Err(io::Error::from_raw_os_error(libc::EBUSY));
            }
            ring.unregister_file_buffers()?;
            state.registered = None;
            self.has_registered.store(false, Ordering::Release);
        }
        let iov = std::array::from_fn::<_, 2, _>(|slot| libc::iovec {
            iov_base: if lengths[slot] == 0 {
                ptr::null_mut()
            } else {
                buffers.0.maps[slot].base().cast()
            },
            iov_len: lengths[slot],
        });
        // SAFETY: the issuer retains these mappings until replacement or close.
        unsafe { ring.register_file_buffers(&iov) }?;
        state.registered = Some(RegisteredBuffers {
            buffers: buffers.0.clone(),
            lengths,
        });
        self.has_registered.store(true, Ordering::Release);
        Ok(())
    }
}

/// Borrowed handle to a ring's fixed-buffer registration and write SQE builder
/// (either a pool slot's shared `Uring` or a tied thread's [`FileRing`]).
#[derive(Clone, Copy)]
pub struct FileIssuer<'a> {
    ring: &'a Ring,
    files: &'a FileQueue,
}

impl<'a> FileIssuer<'a> {
    pub(super) fn new(ring: &'a Ring, files: &'a FileQueue) -> Self {
        Self { ring, files }
    }

    /// Choose `WRITE_FIXED` for a borrowed prefix (including a short-write
    /// remainder) of either registered buffer, and `WRITE` for ordinary bytes.
    pub fn write_entry(&self, fd: RawFd, bytes: &[u8], offset: u64) -> squeue::Entry {
        self.files.write_entry(fd, bytes, offset)
    }

    /// Select this pair on the current issuer. Repeated writes use the same
    /// registration. A migrating writer can select its pair on the new issuer.
    pub fn register_buffers(&self, buffers: &FileBuffers) -> io::Result<()> {
        self.files
            .register_prefixes(self.ring, buffers, buffers.0.maps.each_ref().map(|m| m.len))
    }

    /// The Directory writer reserves two large mappings up front. Pin each
    /// slot only through the last byte the issuer has been asked to write.
    pub fn register_write(&self, buffers: &FileBuffers, bytes: &[u8]) -> io::Result<()> {
        let (slot, end) = buffers
            .0
            .write_range(bytes)
            .ok_or(io::ErrorKind::InvalidInput)?;
        let mut lengths = [0; 2];
        lengths[slot] = end;
        self.files.register_prefixes(self.ring, buffers, lengths)
    }
}

pub struct FileRing {
    ring: Ring,
    owner: ThreadId,
    files: FileQueue,
}

impl FileRing {
    pub fn new(depth: u32) -> io::Result<Self> {
        let files = FileQueue::new(depth)?;
        let ring = Ring::file(depth)?;
        ring.iowq_max_workers(2, 1)?;
        Ok(Self {
            ring,
            owner: thread::current().id(),
            files,
        })
    }

    fn check_owner(&self) {
        assert_eq!(
            thread::current().id(),
            self.owner,
            "file ring issuer changed"
        );
    }

    pub fn issuer(&self) -> FileIssuer<'_> {
        self.check_owner();
        FileIssuer::new(&self.ring, &self.files)
    }

    #[cfg(test)]
    fn due(&self) -> bool {
        self.ring.sq_len() != 0
            || self.ring.cq_len() != 0
            || self.ring.taskrun()
            || self.ring.overflowed()
    }

    /// # Safety
    /// The issuing owner pins the request, context, descriptor and all SQE
    /// operands until its sole completion. A request can be queued only once
    /// at a time. Its callback may neither unwind nor reenter this ring.
    pub unsafe fn queue(&self, request: &FileRequest) {
        self.check_owner();
        let mut state = self.files.state();
        self.files.pending.fetch_add(1, Ordering::Release);
        state.enqueue(request);
        state.publish_to_ring(&self.ring);
    }

    /// Run one nonblocking flush on an idle issuer. Newly flagged task work
    /// makes the next reactor turn due. Overflow still queued after the enter
    /// cannot make progress here because there are no live slots to reap.
    fn flush_deferred(&self) -> io::Result<()> {
        while self.ring.taskrun() || self.ring.overflowed() {
            match self.ring.submit(0, None) {
                Ok(_) if self.ring.overflowed() => {
                    return Err(io::Error::from_raw_os_error(libc::EOVERFLOW));
                }
                Ok(_) => return Ok(()),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    pub fn drive(&self, wait: bool) -> io::Result<usize> {
        self.check_owner();
        if !self.files.has_pending() {
            self.flush_deferred()?;
            self.files.maybe_unregister(&self.ring)?;
            return Ok(0);
        }
        if self.ring.dropped() != 0 {
            return Err(io::Error::from_raw_os_error(libc::ENOMEM));
        }
        let ring_due = self.ring.sq_len() != 0
            || self.ring.cq_len() != 0
            || self.ring.taskrun()
            || self.ring.overflowed();
        if self.ring.cq_len() == 0 && (wait || ring_due) {
            match self.ring.submit(u32::from(wait), None) {
                Ok(_) => {}
                Err(e)
                    if matches!(
                        e.raw_os_error(),
                        Some(libc::EINTR | libc::EBUSY | libc::EAGAIN)
                    ) => {}
                Err(e) => return Err(e),
            }
        }
        let mut completed = 0;
        let mut done = CompletedFiles::new();
        {
            let mut state = self.files.state();
            // SAFETY: this issuer is the sole reader of the CQ.
            while let Some(cqe) = unsafe { self.ring.next() } {
                let slot = cqe.user_data() as usize;
                let node = std::mem::replace(&mut state.slots[slot], ptr::null());
                state.free.push(slot);
                self.files.pending.fetch_sub(1, Ordering::Release);
                completed += 1;
                done.push(node, cqe.result());
            }
            state.publish_to_ring(&self.ring);
        }
        done.finish();
        if !self.files.has_pending() {
            self.flush_deferred()?;
        }
        Ok(completed)
    }

    /// Choose `WRITE_FIXED` for a borrowed prefix (including a short-write
    /// remainder) of either registered buffer, and `WRITE` for ordinary bytes.
    pub fn write_entry(&self, fd: RawFd, bytes: &[u8], offset: u64) -> squeue::Entry {
        self.issuer().write_entry(fd, bytes, offset)
    }

    pub fn register_buffers(&self, buffers: &FileBuffers) -> io::Result<()> {
        self.issuer().register_buffers(buffers)
    }

    pub fn register_write(&self, buffers: &FileBuffers, bytes: &[u8]) -> io::Result<()> {
        self.issuer().register_write(buffers, bytes)
    }

    pub fn drain(&self) -> io::Result<()> {
        self.check_owner();
        while self.files.has_pending() {
            self.drive(true)?;
        }
        self.flush_deferred()?;
        self.files.unregister_all(&self.ring)
    }
}

impl Drop for FileRing {
    fn drop(&mut self) {
        let result = if self.files.has_pending() {
            self.drain()
        } else if thread::current().id() == self.owner {
            self.flush_deferred()
                .and_then(|()| self.files.unregister_all(&self.ring))
        } else {
            return;
        };
        if result.is_err() {
            std::process::abort();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::fd::{AsRawFd, BorrowedFd, IntoRawFd};
    use std::os::unix::fs::OpenOptionsExt;

    fn overflowed_file_ring() -> FileRing {
        let files = FileRing::new(1).unwrap();
        let ring = &files.ring;
        for id in 0..=ring.cq_entries() as u64 {
            let entry = opcode::Nop::new().build().user_data(id);
            // SAFETY: the test owns the ring, and NOP has no borrowed operands.
            assert!(unsafe { ring.push(&entry) });
            assert_eq!(ring.submit(0, None).unwrap(), 1);
        }
        assert!(ring.overflowed());
        assert!(!ring.taskrun());
        files
    }

    #[test]
    fn idle_file_ring_drive_reports_blocked_cq_overflow() {
        let files = overflowed_file_ring();
        let blocked = files.drive(false);
        // SAFETY: the test is the only CQ reader.
        let first = unsafe { files.ring.next() }.unwrap();
        assert_eq!((first.user_data(), first.result()), (0, 0));
        assert_eq!(files.drive(false).unwrap(), 0);
        assert!(!files.ring.overflowed());
        // SAFETY: the test is the only CQ reader.
        let recovered = unsafe { files.ring.next() }.unwrap();
        assert_eq!((recovered.user_data(), recovered.result()), (1, 0));
        assert_eq!(blocked.unwrap_err().raw_os_error(), Some(libc::EOVERFLOW));
    }

    #[test]
    fn idle_file_ring_drop_flushes_cq_overflow() {
        let files = overflowed_file_ring();
        // SAFETY: files owns the descriptor while we duplicate it.
        let retained = unsafe { BorrowedFd::borrow_raw(files.ring.as_raw_fd()) }
            .try_clone_to_owned()
            .unwrap();
        let fdinfo = format!("/proc/self/fdinfo/{}", retained.as_raw_fd());
        // SAFETY: the test is the only CQ reader.
        assert_eq!(unsafe { files.ring.next() }.unwrap().user_data(), 0);
        let before = std::fs::read_to_string(&fdinfo).unwrap();
        assert!(before.contains("user_data=1, res=0, flags=0"));
        drop(files);
        let after = std::fs::read_to_string(&fdinfo).unwrap();
        assert!(after.contains("user_data:1, res:0, flags:0"), "{after}");
        assert!(!after.contains("user_data=1, res=0, flags=0"), "{after}");
    }

    fn run_one(ring: &FileRing, entry: squeue::Entry) -> io::Result<i32> {
        unsafe fn finish(ctx: *const (), result: i32) {
            // SAFETY: the stack cell outlives the request.
            unsafe { (*ctx.cast::<Cell<Option<i32>>>()).set(Some(result)) };
        }
        let result: Cell<Option<i32>> = Cell::new(None);
        let req = FileRequest::new(entry, (&raw const result).cast(), finish);
        // SAFETY: req and its operands remain pinned until completion.
        unsafe { ring.queue(&req) };
        while result.get().is_none() {
            ring.drive(true)?;
        }
        let rc = result.get().unwrap();
        if rc < 0 {
            Err(io::Error::from_raw_os_error(-rc))
        } else {
            Ok(rc)
        }
    }

    #[test]
    fn file_ring_close_and_idle_drive_never_orphan_fput() {
        // A sibling test's fork copies this test's descriptors, and each copy
        // keeps its open file's flock until the child execs or exits. A
        // process of its own has no siblings to fork.
        if hirsel_test_platform::process::run_isolated(thread::current().name().unwrap()) {
            return;
        }
        struct Unlink(std::path::PathBuf);
        impl Drop for Unlink {
            fn drop(&mut self) {
                let _ = std::fs::remove_file(&self.0);
            }
        }

        let _pinning = crate::reactor::tests::zero_copy_tests::pinning();
        let Ok(ring) = FileRing::new(32) else {
            return;
        };
        let path = Unlink(std::env::temp_dir().join(format!(
            "hirsel-file-ring-fput-{}-{:?}.journal",
            std::process::id(),
            thread::current().id()
        )));
        let mut pair = FileBuffers::new(4096).unwrap();
        pair.buffer(0).fill(0x3c);
        // Registration pins the buffers, so a memory-lock limit can refuse
        // it; the writes then name the bytes directly.
        let registered = ring.register_buffers(&pair).is_ok();
        let code = if registered {
            opcode::WriteFixed::CODE
        } else {
            opcode::Write::CODE
        };

        for iter in 0..4_000 {
            let file = std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .custom_flags(libc::O_DSYNC)
                .open(&path.0)
                .unwrap();
            let fd = file.into_raw_fd();
            assert_eq!(
                unsafe { libc::flock(fd, libc::LOCK_EX | libc::LOCK_NB) },
                0,
                "LOCK_EX failed at iter {iter}"
            );
            let write = ring.write_entry(fd, pair.buffer(0), 0);
            assert_eq!(write.get_opcode(), u32::from(code));
            assert_eq!(run_one(&ring, write).unwrap(), 4096);
            // Close via libc::close without entering the FileRing again: under
            // COOP_TASKRUN, any deferred io-wq fput runs on syscall returns
            // rather than deadlocking forever waiting for GETEVENTS.
            assert_eq!(unsafe { libc::close(fd) }, 0);

            let reader = std::fs::File::open(&path.0).unwrap();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
            loop {
                if unsafe { libc::flock(reader.as_raw_fd(), libc::LOCK_SH | libc::LOCK_NB) } == 0 {
                    break;
                }
                let err = io::Error::last_os_error();
                assert_eq!(err.raw_os_error(), Some(libc::EWOULDBLOCK));
                assert!(
                    std::time::Instant::now() < deadline,
                    "orphaned flock after write+close without GETEVENTS at iter {iter}"
                );
                thread::yield_now();
            }
            assert_eq!(ring.drive(false).unwrap(), 0);
            assert!(!ring.due(), "deferred work still pending at iter {iter}");
        }
    }
}
