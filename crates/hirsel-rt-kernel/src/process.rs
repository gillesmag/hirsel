#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]
use std::sync::atomic::{AtomicPtr, Ordering};

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct View {
    pub data: *const u8,
    pub len: usize,
}
#[repr(C)]
#[derive(Clone, Copy)]
pub struct MainResult {
    /// 0 Ok, 1 Error(E) for E != Exit, 2 Error(Exit).
    pub kind: u8,
    pub exit: u8,
    /// PROG-3: the text of `e` for kind 1, a host block from
    /// `hirsel_core_main_error` that the run prints and frees; null when absent.
    pub text: *mut u8,
    pub text_len: usize,
}
impl Default for MainResult {
    fn default() -> Self {
        Self {
            kind: 0,
            exit: 0,
            text: std::ptr::null_mut(),
            text_len: 0,
        }
    }
}

crate::moved_tls! { static STOP_FD: i32 = 2; }

pub fn stop_fd() -> i32 {
    STOP_FD.get()
}
pub fn set_stop_fd(fd: i32) -> i32 {
    STOP_FD.replace(fd)
}
/// `set_stop_fd` on a stack that does not move threads (a worker's host stack).
#[inline(always)]
pub fn set_stop_fd_here(fd: i32) -> i32 {
    STOP_FD.replace_here(fd)
}

// Only secret input installs this callback. The terminating signal paths
// must read it without a lock and may run on a different thread.
static INPUT_RESTORE: AtomicPtr<()> = AtomicPtr::new(std::ptr::null_mut());

/// # Safety
/// The callback can run on any thread, including inside a terminating signal handler.
pub unsafe fn install_input_restore(restore: fn()) {
    INPUT_RESTORE.store(restore as *mut (), Ordering::Release);
}

pub fn restore_input_now() {
    let callback = INPUT_RESTORE.load(Ordering::Acquire);
    if !callback.is_null() {
        // SAFETY: only installation publishes non-null values, cast from fn().
        let restore: fn() = unsafe { std::mem::transmute(callback) };
        restore();
    }
}

/// Write one diagnostic line to `fd`, retrying interrupted and short writes.
/// A failed write drops the rest: there is nowhere left to report it.
pub fn diagnostic(fd: i32, mut bytes: &[u8]) {
    while !bytes.is_empty() {
        // SAFETY: `bytes` is a live slice for the duration of the call.
        let n = unsafe { libc::write(fd, bytes.as_ptr().cast(), bytes.len()) };
        if n > 0 {
            bytes = &bytes[n as usize..];
        } else if n == 0
            || std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted
        {
            return;
        }
    }
}

/// FAIL-15/PROG-3: `run stop: <Name>\n`, status 102, skipping cleanup.
/// Only async-signal-safe writes and _exit are used so
/// the stack overflow handler can take the same path from its alternate stack.
pub fn stop(name: &[u8]) -> ! {
    // A secret read's terminal modes go back before the process ends.
    restore_input_now();
    crate::outcome::write_stop_signal_safe(name);
    // SAFETY: static/borrowed bytes remain live until _exit, no Rust unwinding.
    unsafe {
        let fd = stop_fd();
        libc::write(fd, b"run stop: ".as_ptr().cast(), 10);
        libc::write(fd, name.as_ptr().cast(), name.len());
        libc::write(fd, b"\n".as_ptr().cast(), 1);
        libc::_exit(102)
    }
}

/// Standalone fallback when a stop occurs outside any contained generation
/// (e.g. a standalone direct unit test calling an internal helper directly).
pub fn uncontained_stop(reason: crate::run_stop::Stop) -> ! {
    stop(reason.as_bytes())
}

use crate::{cause::Cause, provider::Provider};

/// A generated entry thunk: it runs main and all its cleanup before returning.
pub type Entry = unsafe extern "C" fn(*mut crate::Context, *const Config, *mut MainResult) -> u8;

/// PROG-3 not-started boundary: os_run takes (OsConfig*, parameter-name View*, Entry).
/// It probes the Linux openat2 confinement once for the first declared Dir, before
/// main, emits the named one-line refusal to stderr and returns 103 on setup refusal.
/// No Dir parameter means no probe. Raw os_process_new retains the lower-level owner
/// API and reports the same refusal as IoError; generated entries use os_run.
pub const NOT_STARTED: u8 = 103;

unsafe extern "Rust" {
    /// Run a contained (embedded) entry. It never alters process-wide
    /// `SIGPIPE` and returns any run stop or host stop instead of stopping
    /// the process.
    /// # Safety
    /// The caller pinned `config` and `entry` and entered the execution's scope.
    #[link_name = "hirsel_rt_process_run_contained"]
    pub unsafe fn run_contained(
        config: &Config,
        entry: Entry,
    ) -> Result<u8, crate::run_stop::EndReason>;
    /// Run a unit root whose host admission keeps this exact configuration
    /// alive through helper retirement.
    /// # Safety
    /// As `run_contained`.
    #[link_name = "hirsel_rt_process_run_pinned_root"]
    pub unsafe fn run_pinned_root(
        config: &Config,
        entry: Entry,
    ) -> Result<u8, crate::run_stop::EndReason>;
}

/// # Safety
/// Context/config remain pinned for the run.
#[inline(always)]
pub unsafe fn deny_describe_capability(context: *const crate::Context) {
    // SAFETY: the launch owner pins Config and its immutable metadata.
    unsafe {
        let run = (*context).run;
        if !run.is_null() && !(*run).launch.is_null() && (*(*run).launch).describe() {
            crate::run_stop::stop_static(b"DescribeCapability");
        }
    }
}

/// Host configuration and grant operands, all pinned for the run. Missing
/// required grants are refused by the named OS entry before calling run (CAP-4).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Config {
    pub root_limit: u64,
    pub args: *const crate::provider::Buffer,
    pub args_len: usize,
    pub grants: *const u64,
    pub grants_len: usize,
    pub provider: *const Provider,
    pub state: *mut u8,
    pub diagnostic: unsafe extern "C" fn(*mut u8, *const u8, usize),
    /// Source binder formats the cause and rebound site as one line, without a
    /// newline. Its immutable view lives through diagnostic. Null uses tag/site.
    pub describe: Option<unsafe extern "C" fn(*mut u8, *const Cause) -> View>,
    pub scheduler: crate::tasks::SchedulerProvider,
    pub stop_fd: i32,
    pub capabilities: *const crate::entry::Grant,
    pub capabilities_len: usize,
    pub close_grants: Option<unsafe extern "C" fn(*mut u8)>,
    /// Immutable metadata pinned by the launch owner, never a per-session lookup.
    pub launch: *const hirsel_core_ids::launch::Metadata,
    pub describe_output: Option<unsafe extern "C" fn(*mut u8, *const u8, usize) -> bool>,
}
