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
