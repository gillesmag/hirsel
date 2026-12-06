#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]
/// IoError tags. Other carries the host error number. `EPIPE` and `EBADF`
/// both give `Closed`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct IoError {
    pub tag: u8,
    pub code: u32,
}
impl IoError {
    pub const OK: Self = Self { tag: 0, code: 0 };
    #[inline]
    pub fn from_errno(code: i32) -> Self {
        let tag = match code {
            libc::ENOENT => 1,
            libc::EACCES | libc::EPERM | libc::EXDEV | libc::ELOOP => 2,
            libc::EEXIST => 3,
            // The stream is gone: absent at launch, or its reader has closed (R2).
            libc::EBADF | libc::EPIPE => 4,
            _ => 5,
        };
        Self {
            tag,
            code: if tag == 5 { code as u32 } else { 0 },
        }
    }
}

/// FORM String/Bytes carrier. Capacity 0 borrows storage even when data is
/// nonnull and len is nonzero. Read/mkdtemp never grow; writes only read len.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Buffer {
    pub data: *mut u8,
    pub len: usize,
    pub capacity: usize,
}
impl Buffer {
    /// The carrier as a host operation may append to it: a loaded String
    /// literal's capacity word names its owner and gives no room.
    #[inline]
    pub fn appendable(mut self) -> Self {
        if hirsel_core_layout::is_string_literal_capacity(self.capacity as u64) {
            self.capacity = 0;
        }
        self
    }
}
#[repr(C)]
pub struct Request {
    pub operation: u8,
    pub mode: u8,
    pub handle: u64,
    pub path: *const u8,
    pub path_len: usize,
    pub buffer: Buffer,
    pub site: u64,
}
impl Request {
    /// Appends the inode to a STAT or STAT_FILE request's result carrier.
    /// Returns false if the carrier does not offer eight spare bytes.
    ///
    /// # Safety
    /// The caller pins the carrier and grants write access to its spare bytes.
    pub unsafe fn write_stat_inode(&mut self, inode: u64) -> bool {
        let buffer = &mut self.buffer;
        if buffer.capacity.saturating_sub(buffer.len) < size_of::<u64>() {
            return false;
        }
        // SAFETY: eight writable bytes start after the initialized prefix.
        unsafe {
            buffer
                .data
                .add(buffer.len)
                .cast::<[u8; 8]>()
                .write(inode.to_le_bytes())
        };
        buffer.len += size_of::<u64>();
        true
    }

    /// # Safety
    /// The positioned request pins eight readable bytes at `path`.
    #[inline]
    pub unsafe fn offset(&self) -> u64 {
        // SAFETY: positioned requests pin eight little-endian offset bytes.
        u64::from_le_bytes(unsafe { self.path.cast::<[u8; 8]>().read() })
    }

    /// # Safety
    /// The zero-range request pins sixteen readable bytes at `path`.
    #[inline]
    pub unsafe fn zero_len(&self) -> u64 {
        // SAFETY: ZERO_AT pins two little-endian words.
        u64::from_le_bytes(unsafe { self.path.add(8).cast::<[u8; 8]>().read() })
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Outcome {
    pub value: u64,
    pub error: IoError,
    pub written: u64,
    pub status: u8,
    /// File kind for a successful STAT or STAT_FILE.
    pub kind: u8,
}

impl Outcome {
    /// The failure of an operation that ended before issue.
    pub const CANCELLED: Self = Self {
        value: 0,
        error: IoError::OK,
        written: 0,
        status: 1,
        kind: 0,
    };
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Wait {
    pub kind: u8,
    pub deadline_ns: u64,
}
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Step {
    pub kind: u8,
    pub outcome: Outcome,
    pub deadline_ns: u64,
}
pub const WAIT_READY: u8 = 0;
pub const WAIT_UNTIL: u8 = 1;
pub const WAIT_PARK: u8 = 2;
pub const STEP_DONE: u8 = 0;
pub const STEP_PENDING: u8 = 1;

pub const ABORT_CANCEL: u8 = 1;
pub const ABORT_DEADLINE: u8 = 2;

/// The four-state provider ABI (REPLAY-SPEC section 3): an operation is C (cancelled
/// at entry), W (waiting before issue), I (issued, in progress) or D (delivered).
/// Every callback is required. `wait`, `resume` and `abort` are called by the
/// scheduler at the moment of a wake, outside any task, and must not block;
/// `issue` and `deliver` run in the task. `Wait::deadline_ns` and
/// `Step::deadline_ns` use the scheduler's monotonic clock domain: host
/// CLOCK_MONOTONIC for OS runs, simulated nanoseconds for model runs.
/// A step's 0 is none.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Provider {
    pub state: *mut u8,
    pub wait: unsafe extern "C" fn(*mut u8, *mut Request, u64) -> Wait,
    pub issue: unsafe extern "C" fn(*mut u8, *mut Request, u64) -> Step,
    pub resume: unsafe extern "C" fn(*mut u8, *mut Request, u64) -> Step,
    pub abort: unsafe extern "C" fn(*mut u8, *mut Request, u64, u8) -> Outcome,
    pub deliver: unsafe extern "C" fn(*mut u8, *mut Request, Outcome) -> Outcome,
}

/// A clock row's read, through its C symbol.
pub mod clock_row {
    use super::{Buffer, Outcome};

    unsafe extern "C" {
        /// A clock row's read through its capability.
        /// # Safety
        /// The checked clock row supplies its capability and request.
        pub fn hirsel_core_host_clock(
            context: *mut crate::Context,
            op: u8,
            handle: u64,
            operand: *mut Buffer,
            mode: u8,
            site: u64,
        ) -> Outcome;
    }
}

unsafe extern "Rust" {
    /// The OS provider's epoch if `provider` is the OS provider: a program
    /// deadline on its clock is host monotonic time that far past the epoch.
    #[link_name = "hirsel_rt_provider_os_epoch"]
    pub safe fn os_epoch(provider: &Provider) -> Option<u64>;
}

pub mod deadline;
pub mod operation;
/// Whether an operation of this kind is a cancellation point: every `waits`
/// operation except the clock reads (CONC-7; REPLAY-SPEC section 3, C).
#[inline(always)]
pub fn cancellation_point(operation: u8) -> bool {
    use hirsel_core_ids::host_op::*;
    !matches!(
        operation,
        WALL_MS
            | MONO_NS
            | BOOT_NS
            | SECRET_MAC
            | SECRET_KDF
            | MEDIA_SIGN_KEY
            | MEDIA_KEY_SHARE
            | MEDIA_AGREEMENT
            | MEDIA_CAPTURE
            | SCRAM_VERIFY
            | TERM_SIZE
            | crate::foreign::RELEASE_WAIT_OP
    )
}
/// Installation is where a provider is refused: a C provider with a NULL
/// callback stops the run (`Provider`) before main, never at an operation.
/// # Safety
/// A non-null provider points at six readable pointer-sized words.
#[cfg_attr(hirsel_runtime_size, optimize(size))]
pub unsafe fn try_install(provider: *const Provider) -> Result<(), crate::run_stop::Stop> {
    if provider.is_null() {
        return Ok(());
    }
    // SAFETY: read as plain words, so a NULL never becomes a Rust fn value.
    let words = unsafe { provider.cast::<[usize; 6]>().read() };
    if words[1..].contains(&0) {
        return Err(crate::run_stop::Stop::from_static(b"Provider"));
    }
    Ok(())
}

#[cfg_attr(hirsel_runtime_size, optimize(size))]
pub unsafe fn install(provider: *const Provider) {
    if let Err(stop) = unsafe { try_install(provider) } {
        crate::run_stop::raise(stop);
    }
}

pub mod port;

/// Check for unmasked cancellation at a provider's transport commit point.
///
/// # Safety
/// The running task pins its context through commit.
pub unsafe fn cancel_pending(context: *mut crate::Context) -> bool {
    let task = crate::tasks::current_task();
    let issuer = if task.is_null() {
        crate::tasks::CALLBACK_TASK.get()
    } else {
        task
    };
    unsafe { crate::tasks::cancel_pending_for(context, issuer) }
}
