//! The startup guard every hirsel binary and test harness installs.
//!
//! `install!()` makes [`Guarded`] the binary's global allocator. Its first
//! allocation, before `main` and before any work, sets the soft `RLIMIT_DATA`
//! to `HIRSEL_MEMORY_LIMIT` (bytes, or a count of binary `K`, `M`, `G` or `T`;
//! default 4 GiB), never above a limit the process inherited. An allocation the
//! limit refuses ends the process at once with exit status [`EXIT_STATUS`] and
//! `hirsel: memory limit 4G reached (HIRSEL_MEMORY_LIMIT); ...` on stderr,
//! instead of growing until the host thrashes. Child processes, native
//! executables included, inherit the limit; a compiler or linker Hirsel starts
//! for the user has it set again in the child ([`toolchain`]). The hard limit
//! stays as inherited so that [`sanitized`] can lift the soft one for a
//! sanitizer's child alone:
//! AddressSanitizer reserves terabytes of shadow address space that the data
//! limit counts, and the run's cgroup or pool reservation still bounds it.
//!
//! The data limit counts private writable mappings: heap, anonymous `mmap`
//! and thread stacks, but not file mappings or reserved `PROT_NONE` ranges, so
//! a compiler that reserves address space it never touches stays inside it,
//! where an address-space limit would not.
//!
//! That is Linux. Darwin ignores the data limit, so there the limit is one
//! `mimalloc` arena that every `malloc` in the process draws from. The guard
//! refuses limits that cannot be represented in whole arena blocks. Children
//! read `HIRSEL_MEMORY_LIMIT` themselves (`host/darwin.rs` states what the
//! arena does not hold).
//!
//! In debug builds it also traps every allocation and free made while a Free
//! recorder section is open on the calling thread ([`section`]): such a call
//! ends the process with exit status [`SECTION_STATUS`]. Sections write only
//! room reserved before them and run no destructor (design §5 Op sections).

// This crate's prints wait out a full standard stream (`output`).
macro_rules! eprintln {
    ($($arg:tt)*) => {
        crate::output::write(true, format_args!("{}\n", format_args!($($arg)*)))
    };
}

pub mod admission;
mod host;
pub mod output;
mod thread;
mod worker;
pub use worker::{with_job_share, with_one_job};

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicU8, Ordering};

thread_local! {
    static MEMORY_CONTEXT: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
    /// Whether this thread has used MEMORY_CONTEXT. The refusal path runs with no memory
    /// left, so it reads a context only if the context was used before: the first use of
    /// MEMORY_CONTEXT registers its destructor, and on Darwin that registration allocates
    /// (dyld's addTermFunc) and faults on a failed allocation. This flag has no destructor.
    static MEMORY_CONTEXT_USED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}
/// The work a thread without its own context does for the process.
static PROCESS_CONTEXT: std::sync::Mutex<Line> = std::sync::Mutex::new(Line::new());
/// Whether PROCESS_CONTEXT has been locked. Its first lock allocates on Darwin (std boxes the
/// pthread mutex), so the refusal path locks it only once this is set, as MEMORY_CONTEXT_USED.
static PROCESS_CONTEXT_USED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Name the work under way on this thread, as `doing` ("instantiating
/// function f"), if it reaches the memory limit. The label is diagnostic
/// context only; no budget or outcome is changed.
pub fn with_memory_context<R>(doing: String, work: impl FnOnce() -> R) -> R {
    struct Restore(String);
    impl Drop for Restore {
        fn drop(&mut self) {
            MEMORY_CONTEXT.with(|context| {
                context.replace(std::mem::take(&mut self.0));
            });
        }
    }
    let _restore = Restore(MEMORY_CONTEXT.with(|context| context.replace(doing)));
    MEMORY_CONTEXT_USED.set(true);
    work()
}

/// Name the work the process does, as `doing`, for every thread that has no
/// context of its own (such as the workers a foreign library like LLVM
/// starts), until the returned value is dropped.
pub fn process_memory_context(doing: std::fmt::Arguments<'_>) -> ProcessMemoryContext {
    use std::fmt::Write;
    let mut label = Line::new();
    let _ = label.write_fmt(doing);
    ProcessMemoryContext(swap_process_context(label))
}
/// Restores the previous process context when dropped.
pub struct ProcessMemoryContext(Line);
impl Drop for ProcessMemoryContext {
    fn drop(&mut self) {
        swap_process_context(std::mem::replace(&mut self.0, Line::new()));
    }
}
fn swap_process_context(doing: Line) -> Line {
    let mut context = PROCESS_CONTEXT
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    PROCESS_CONTEXT_USED.store(true, Ordering::Release);
    std::mem::replace(&mut context, doing)
}

/// The limit without `HIRSEL_MEMORY_LIMIT`: 4 GiB.
pub const DEFAULT_LIMIT: u64 = 4 << 30;
/// Exit status of a process that reached its limit (sysexits' `EX_OSERR`).
pub const EXIT_STATUS: i32 = 71;
/// Exit status of a malformed resource limit.
const USAGE_STATUS: i32 = 2;
/// Exit status of a debug build that allocated or freed inside a section (sysexits'
/// `EX_SOFTWARE`).
pub const SECTION_STATUS: i32 = 70;
/// Exit status of a process whose `HIRSEL_GUARD_ORACLE=1` check found the
/// owner table's fast answer different from its full one (sysexits' `EX_SOFTWARE`).
pub const ORACLE_STATUS: i32 = 70;

/// A Free recorder section opens (`true`) or closes on the calling thread. In debug builds an
/// allocation or free while one is open ends the process; release builds do nothing.
#[inline]
pub fn section(open: bool) {
    #[cfg(debug_assertions)]
    thread::section(open);
    #[cfg(not(debug_assertions))]
    let _ = open;
}

#[cfg(debug_assertions)]
thread_local! {
    /// Whether this thread's sections trap: false only inside [`simulated_sections`].
    static ARMED: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
}

/// Test support only: run `f` on this thread with the section trap disarmed, and re-arm it on
/// every exit, unwinding included. For a protocol simulation that drives real sections from
/// one thread and keeps its own allocating bookkeeping beside them. Production code never
/// calls it, so every production section entry still traps; other threads are unaffected.
#[doc(hidden)]
pub fn simulated_sections<T>(f: impl FnOnce() -> T) -> T {
    #[cfg(debug_assertions)]
    struct Rearm(bool);
    #[cfg(debug_assertions)]
    impl Drop for Rearm {
        fn drop(&mut self) {
            ARMED.set(self.0);
        }
    }
    #[cfg(debug_assertions)]
    let _rearm = Rearm(ARMED.replace(false));
    f()
}

/// End a debug build that allocates or frees with a section open on this thread.
#[inline]
fn trap_section(word: u32, size: usize) {
    // A recorder fault panics inside its section; the panic's own allocations are its report.
    #[cfg(debug_assertions)]
    if thread::sections_open(word)
        && ARMED.try_with(std::cell::Cell::get).unwrap_or(true)
        && !std::thread::panicking()
    {
        trapped(size);
    }
    #[cfg(not(debug_assertions))]
    let _ = (word, size);
}

/// The trap's report, out of line: every allocation's frame stays as small as before.
#[cfg(debug_assertions)]
#[cold]
#[inline(never)]
fn trapped(size: usize) -> ! {
    let mut line = Line::new();
    line.text(b"hirsel: ")
        .number(size as u64)
        .text(b" bytes allocated or freed inside a Free recorder section; sections write only room reserved before them (debug-build trap)\n")
        .exit(SECTION_STATUS)
}

/// Make [`Guarded`] the global allocator: `install!()` over the system
/// allocator, or `install!(Counting)` over a unit-struct allocator a test
/// harness defines.
#[macro_export]
macro_rules! install {
    () => {
        $crate::install!(::std::alloc::System: ::std::alloc::System);
    };
    ($inner:ident) => {
        $crate::install!($inner: $inner);
    };
    ($ty:ty: $inner:expr) => {
        #[global_allocator]
        static HIRSEL_GUARD: $crate::Guarded<$ty> = $crate::Guarded($inner);
    };
}

/// An allocator that sets the limit before its first allocation and ends the
/// process when the limit refuses one.
pub struct Guarded<A = System>(pub A);

const UNSET: u8 = 0;
const SETTING: u8 = 1;
const SET: u8 = 2;
static STATE: AtomicU8 = AtomicU8::new(UNSET);

// An allocation or free on a set-up thread with no owner scope, no oracle and
// no open section (thread word zero) goes straight to the inner allocator: a
// free there only first asks the presence buckets. Everything else takes the
// full path below.
unsafe impl<A: GlobalAlloc> GlobalAlloc for Guarded<A> {
    #[inline]
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if thread::word() != 0 {
            return unsafe { self.admit(layout, false) };
        }
        let block = unsafe { self.0.alloc(layout) };
        if block.is_null() {
            exhausted(layout.size());
        }
        block
    }
    #[inline]
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        if thread::word() != 0 {
            return unsafe { self.admit(layout, true) };
        }
        let block = unsafe { self.0.alloc_zeroed(layout) };
        if block.is_null() {
            exhausted(layout.size());
        }
        block
    }
    #[inline]
    unsafe fn realloc(&self, block: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        if thread::word() != 0 || admission::listed(block as usize) {
            return unsafe { self.readmit(block, layout, size) };
        }
        let moved = unsafe { self.0.realloc(block, layout, size) };
        if moved.is_null() {
            exhausted(size);
        }
        moved
    }
    #[inline]
    unsafe fn dealloc(&self, block: *mut u8, layout: Layout) {
        if thread::word() != 0 || admission::listed(block as usize) {
            return unsafe { self.release(block, layout) };
        }
        unsafe { self.0.dealloc(block, layout) }
    }
}

impl<A: GlobalAlloc> Guarded<A> {
    #[inline(never)]
    unsafe fn admit(&self, layout: Layout, zeroed: bool) -> *mut u8 {
        let word = thread::ready();
        trap_section(word, layout.size());
        let reservation = admission::before_alloc(layout.size());
        let block = unsafe {
            if zeroed {
                self.0.alloc_zeroed(layout)
            } else {
                self.0.alloc(layout)
            }
        };
        if block.is_null() {
            exhausted(layout.size());
        }
        admission::allocated(block as usize, reservation);
        block
    }
    #[inline(never)]
    unsafe fn readmit(&self, block: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        let word = thread::ready();
        trap_section(word, size);
        let reservation = admission::reallocated(block as usize, layout.size(), size);
        let moved = unsafe { self.0.realloc(block, layout, size) };
        if moved.is_null() {
            exhausted(size);
        }
        admission::allocated(moved as usize, reservation);
        moved
    }
    #[inline(never)]
    unsafe fn release(&self, block: *mut u8, layout: Layout) {
        let word = thread::ready();
        trap_section(word, layout.size());
        admission::deallocated(block as usize, layout.size());
        unsafe { self.0.dealloc(block, layout) }
    }
}

fn limit_once() {
    if STATE.load(Ordering::Acquire) != SET {
        set_limit();
    }
}

#[cold]
#[inline(never)]
fn set_limit() {
    admission::allocator_installed();
    if STATE
        .compare_exchange(UNSET, SETTING, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }
    // getenv and the host's limit calls do not allocate, so they are safe here.
    let oracle = unsafe { libc::getenv(c"HIRSEL_GUARD_ORACLE".as_ptr()) };
    admission::oracle(
        !oracle.is_null() && unsafe { std::ffi::CStr::from_ptr(oracle) }.to_bytes() == b"1",
    );
    let text = unsafe { libc::getenv(c"HIRSEL_MEMORY_LIMIT".as_ptr()) };
    let requested = if text.is_null() {
        DEFAULT_LIMIT
    } else {
        let text = unsafe { std::ffi::CStr::from_ptr(text) }.to_bytes();
        parse_limit(text).unwrap_or_else(|| malformed(text))
    };
    host::set_limit(requested);
    STATE.store(SET, Ordering::Release);
}

/// The memory limit in force: `HIRSEL_MEMORY_LIMIT` (else [`DEFAULT_LIMIT`]),
/// or the lower limit the process inherited. None where the host holds none.
pub fn limit() -> Option<u64> {
    limit_once();
    host::limit()
}

/// `HIRSEL_MEMORY_LIMIT`'s bytes: positive decimal digits with an optional
/// binary `K`, `M`, `G` or `T`, the syntax systemd's `MemoryMax` and
/// `tools/capped` read too.
pub fn parse_limit(text: &[u8]) -> Option<u64> {
    let (digits, unit) = match text.split_last()? {
        (b'K', digits) => (digits, 1u64 << 10),
        (b'M', digits) => (digits, 1 << 20),
        (b'G', digits) => (digits, 1 << 30),
        (b'T', digits) => (digits, 1 << 40),
        _ => (text, 1),
    };
    if digits.is_empty() || digits[0] == b'0' {
        return None;
    }
    let mut count: u64 = 0;
    for digit in digits {
        if !digit.is_ascii_digit() {
            return None;
        }
        count = count
            .checked_mul(10)?
            .checked_add(u64::from(digit - b'0'))?;
    }
    count.checked_mul(unit)
}

/// `command` with the data limit lifted to its hard limit in the child alone,
/// for an executable built with a sanitizer: AddressSanitizer maps terabytes of
/// shadow address space at startup, which any data limit refuses. Every other
/// child inherits the limit.
pub fn sanitized(command: &mut std::process::Command) -> &mut std::process::Command {
    host::lift_for_sanitizer(command);
    command
}

/// `command` as a toolchain child: a compiler, linker or archiver Hirsel starts
/// on the user's behalf. It runs under [`toolchain_limit`], set in the child
/// itself rather than left to inheritance, and writes no core file.
pub fn toolchain(command: &mut std::process::Command) -> &mut std::process::Command {
    use std::os::unix::process::CommandExt;
    host::limit_toolchain(command, toolchain_limit());
    let mut core = libc::rlimit {
        rlim_cur: libc::RLIM_INFINITY,
        rlim_max: libc::RLIM_INFINITY,
    };
    // SAFETY: getrlimit writes one record.
    unsafe { libc::getrlimit(libc::RLIMIT_CORE, &mut core) };
    core.rlim_cur = 0;
    // SAFETY: setrlimit is an async-signal-safe system call reading one record.
    unsafe {
        command.pre_exec(move || {
            if libc::setrlimit(libc::RLIMIT_CORE, &core) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    command
}

/// The memory limit a [`toolchain`] child runs under: this process's own
/// [`limit`] on Linux. Darwin's limit is this process's allocator arena, which
/// a child does not share, so there a toolchain child has none.
pub fn toolchain_limit() -> Option<u64> {
    if host::CHILD_LIMIT { limit() } else { None }
}

/// The memory-limit refusal for `tool`, a [`toolchain`] child that failed with
/// `stderr`, when that shows the limit stopped it: LLVM's `out of memory` or
/// `std::bad_alloc`, or a thread the limit refused (`std::system_error`,
/// `Resource temporarily unavailable`). `None` when it failed some other way
/// or ran with no limit.
pub fn toolchain_exhausted(tool: &str, stderr: &[u8]) -> Option<String> {
    let limit = toolchain_limit()?;
    let stderr = String::from_utf8_lossy(stderr);
    let thread =
        stderr.contains("std::system_error") && stderr.contains("Resource temporarily unavailable");
    if !thread && !stderr.contains("out of memory") && !stderr.contains("std::bad_alloc") {
        return None;
    }
    let mut line = Line::new();
    line.text(b"memory limit ")
        .size(limit)
        .text(b" reached (HIRSEL_MEMORY_LIMIT); ")
        .text(tool.as_bytes())
        .text(if thread {
            b" could not start a thread".as_slice()
        } else {
            b" ran out of memory".as_slice()
        });
    Some(String::from_utf8_lossy(&line.bytes[..line.len]).into_owned())
}

/// The worker count allowed by the process's available CPUs and `HIRSEL_JOBS`,
/// independent of any thread-local worker share. An unset variable leaves the
/// CPU count as the limit. A malformed or zero value exits with status 2.
pub fn process_jobs() -> usize {
    let available = std::thread::available_parallelism().map_or(1, |n| n.get());
    match std::env::var("HIRSEL_JOBS") {
        Err(std::env::VarError::NotPresent) => available,
        Ok(text) => match text.parse::<usize>() {
            Ok(jobs) if jobs > 0 => jobs.min(available),
            _ => {
                eprintln!("hirsel: HIRSEL_JOBS={text} is not a positive count of workers");
                std::process::exit(USAGE_STATUS);
            }
        },
        Err(std::env::VarError::NotUnicode(_)) => {
            eprintln!("hirsel: HIRSEL_JOBS is not a positive count of workers");
            std::process::exit(USAGE_STATUS);
        }
    }
}

/// The worker count allowed by the process's available CPUs and `HIRSEL_JOBS`,
/// or on an [`in_order_on`] worker its share of them. An unset variable leaves
/// the CPU count as the limit. A malformed or zero value exits with status 2.
pub fn jobs() -> usize {
    let process = process_jobs();
    worker::share().map_or(process, |share| share.min(process))
}

/// `run` over `tasks` on up to [`jobs`] threads, its results in task order.
/// After a failure only earlier tasks still run, so the error returned is the
/// first in task order, as one thread running them in order would find it. A
/// panic in `run` resumes on the caller.
pub fn in_order<T: Send, R: Send, E: Send + From<std::io::Error>>(
    tasks: Vec<T>,
    run: impl Fn(T) -> Result<R, E> + Sync,
) -> Result<Vec<R>, E> {
    in_order_on(
        Pool {
            threads: jobs(),
            stack: JOB_STACK,
        },
        tasks,
        run,
    )
}

/// The stack of each [`in_order`] thread: the main thread's, so a task that
/// runs on the caller at one worker runs on any worker.
pub const JOB_STACK: usize = 8 << 20;

/// The threads an [`in_order_on`] pool may use: at most `threads`, each with
/// a `stack` of that many bytes.
#[derive(Clone, Copy, Debug)]
pub struct Pool {
    pub threads: usize,
    pub stack: usize,
}

/// [`in_order`] on `pool`'s threads, for a caller that sets its own width
/// (one while a profile counts the calling thread alone, or a memory bound)
/// or recurses deeper than [`JOB_STACK`]. Each thread inherits an equal part
/// of the caller's [`jobs`] and its [`output`] sink.
pub fn in_order_on<T: Send, R: Send, E: Send + From<std::io::Error>>(
    pool: Pool,
    tasks: Vec<T>,
    run: impl Fn(T) -> Result<R, E> + Sync,
) -> Result<Vec<R>, E> {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};
    let count = tasks.len();
    let threads = pool.threads.min(count);
    if threads <= 1 {
        return tasks.into_iter().map(run).collect();
    }
    let tasks: Vec<Mutex<Option<T>>> = tasks.into_iter().map(|t| Mutex::new(Some(t))).collect();
    let results: Vec<Mutex<Option<Result<R, E>>>> = (0..count).map(|_| Mutex::new(None)).collect();
    let next = AtomicUsize::new(0);
    let failed = AtomicUsize::new(usize::MAX);
    let inherited = worker::Inherited::here(threads);
    let work = || {
        inherited.enter(|| {
            loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                if i >= count || i > failed.load(Ordering::Acquire) {
                    return;
                }
                let task = tasks[i]
                    .lock()
                    .unwrap()
                    .take()
                    .expect("each task runs once");
                let result = run(task);
                if result.is_err() {
                    failed.fetch_min(i, Ordering::AcqRel);
                }
                *results[i].lock().unwrap() = Some(result);
            }
        })
    };
    std::thread::scope(|scope| {
        let workers = (0..threads)
            .map(|_| {
                std::thread::Builder::new()
                    .name("hirsel-job".into())
                    .stack_size(pool.stack)
                    .spawn_scoped(scope, work)
                    .map_err(|error| {
                        if spawn_hit_limit(pool.stack, &error) {
                            exhausted(pool.stack);
                        }
                        error
                    })
            })
            .collect::<std::io::Result<Vec<_>>>()?;
        for worker in workers {
            if let Err(panic) = worker.join() {
                std::panic::resume_unwind(panic);
            }
        }
        Ok::<_, std::io::Error>(())
    })?;
    let mut out = Vec::with_capacity(count);
    for result in results {
        match result.into_inner().unwrap() {
            Some(Ok(r)) => out.push(r),
            Some(Err(error)) => return Err(error),
            None => unreachable!("every task before the first failure ran"),
        }
    }
    Ok(out)
}

/// Text built on the stack: the reports run where allocation has failed.
struct Line {
    bytes: [u8; 512],
    len: usize,
}
impl std::fmt::Write for Line {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        self.text(s.as_bytes());
        Ok(())
    }
}
impl Line {
    const fn new() -> Self {
        Line {
            bytes: [0; 512],
            len: 0,
        }
    }
    fn text(&mut self, text: &[u8]) -> &mut Self {
        let n = text.len().min(self.bytes.len() - self.len);
        self.bytes[self.len..self.len + n].copy_from_slice(&text[..n]);
        self.len += n;
        self
    }
    fn number(&mut self, mut n: u64) -> &mut Self {
        let mut digits = [0u8; 20];
        let mut at = digits.len();
        loop {
            at -= 1;
            digits[at] = b'0' + (n % 10) as u8;
            n /= 10;
            if n == 0 {
                break;
            }
        }
        self.text(&digits[at..])
    }
    /// A size in the limit's own syntax: its largest exact binary unit.
    fn size(&mut self, bytes: u64) -> &mut Self {
        for (unit, suffix) in [
            (1u64 << 40, b"T"),
            (1 << 30, b"G"),
            (1 << 20, b"M"),
            (1 << 10, b"K"),
        ] {
            if bytes >= unit && bytes % unit == 0 {
                return self.number(bytes / unit).text(suffix);
            }
        }
        self.number(bytes)
    }
    fn exit(&self, status: i32) -> ! {
        self.emit();
        unsafe { libc::_exit(status) }
    }
    fn emit(&self) {
        let mut written = 0;
        while written < self.len {
            let n = unsafe {
                libc::write(
                    2,
                    self.bytes[written..self.len].as_ptr().cast(),
                    self.len - written,
                )
            };
            if n <= 0 {
                break;
            }
            written += n as usize;
        }
    }
}

/// The private writable memory the data limit counts, in bytes; `None` where
/// the host counts none (Darwin keeps thread stacks outside the arena) or it
/// cannot be read.
pub fn data_used() -> Option<u64> {
    host::data_used()
}

fn spawn_hit_limit(stack: usize, error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::OutOfMemory
    ) && host::limit().is_some_and(|limit| {
        host::data_used().is_some_and(|used| used.saturating_add(stack as u64) > limit)
    })
}

/// A thread that could not start: when its `stack` would not fit under the
/// data limit beside what the process already holds (pthread reports that as
/// `EAGAIN`, like a process-count limit), the process ends as the allocator
/// ends it, naming the limit; any other failure panics with its error.
#[cold]
pub fn spawn_failed(stack: usize, error: std::io::Error) -> ! {
    if spawn_hit_limit(stack, &error) {
        exhausted(stack);
    }
    panic!("thread creation failed: {error}");
}

#[cold]
fn owner_exhausted(owner: admission::OwnerKind, bytes: usize) -> ! {
    let budget = admission::host_budget().0;
    let refusal = budget.owner_refusal();
    let mut line = Line::new();
    line.text(b"hirsel: process query allowance exhausted; owner ")
        .text(owner.name().as_bytes())
        .text(b" requests ")
        .number(bytes as u64)
        .text(b" bytes with ")
        .number(refusal.reserved)
        .text(b" of ")
        .number(refusal.limit)
        .text(b" reserved; retained growth was refused\n");
    line.emit();
    budget_table(budget);
    Line::new().exit(EXIT_STATUS)
}

/// The budget's peak by owner and by code site, written without allocating.
#[cold]
fn budget_table(budget: &admission::ProcessBudget) {
    let report = budget.report();
    Line::new()
        .text(b"hirsel: budget peak ")
        .number(report.peak)
        .text(b", largest single charge ")
        .number(report.largest)
        .text(b" (named owner ")
        .number(report.owner_largest)
        .text(b")")
        .text(b"\n")
        .emit();
    for kind in admission::OwnerKind::ALL {
        Line::new()
            .text(b"hirsel: budget owner ")
            .text(kind.name().as_bytes())
            .text(b" ")
            .number(report.peak_owners[kind as usize])
            .text(b"\n")
            .emit();
    }
    admission::sites::each(1 << 20, |site, at_peak, own| {
        Line::new()
            .text(b"hirsel: budget site ")
            .text(site.file().as_bytes())
            .text(b":")
            .number(site.line() as u64)
            .text(b" at peak ")
            .number(at_peak)
            .text(b" own peak ")
            .number(own)
            .text(b"\n")
            .emit();
    });
}

#[cold]
#[inline(never)]
fn oracle_failed(address: usize) -> ! {
    Line::new()
        .text(b"hirsel: guard oracle: the owner table records block ")
        .number(address as u64)
        .text(b" that its presence bucket reports absent\n")
        .exit(ORACLE_STATUS)
}

#[cold]
fn exhausted(size: usize) -> ! {
    limit_reached(|line| {
        line.text(b"allocating ")
            .number(size as u64)
            .text(b" more bytes failed");
    })
}

/// An allocation a foreign library (`library`, such as LLVM) made failed:
/// the process ends as it ends when the limit refuses a Rust allocation.
#[cold]
pub fn foreign_exhausted(library: &[u8], reason: &[u8]) -> ! {
    limit_reached(|line| {
        line.text(library)
            .text(b" failed to allocate (")
            .text(reason)
            .text(b")");
    })
}

/// A raw OS `ENOMEM` returned by libc or a system call (such as `opendir`'s
/// internal `malloc` or `mmap`, which bypass Rust's global allocator) while a
/// memory limit is active ends the process as an allocator refusal does.
pub fn exit_on_os_exhausted(error: &std::io::Error) {
    if error.raw_os_error() == Some(libc::ENOMEM) && limit().is_some() {
        foreign_exhausted(b"host", b"ENOMEM");
    }
}

fn limit_reached(failed: impl FnOnce(&mut Line)) -> ! {
    let mut line = Line::new();
    line.text(b"hirsel: memory limit ");
    match host::limit() {
        Some(limit) => line.size(limit),
        None => line.text(b"unlimited"),
    };
    line.text(b" reached (HIRSEL_MEMORY_LIMIT); ");
    failed(&mut line);
    if let Some(kib) = host::resident_peak_kib() {
        line.text(b" with a resident peak of ")
            .number(kib >> 10)
            .text(b"M");
    }
    let mut named = false;
    if MEMORY_CONTEXT_USED
        .try_with(std::cell::Cell::get)
        .unwrap_or(false)
    {
        let _ = MEMORY_CONTEXT.try_with(|context| {
            if let Ok(doing) = context.try_borrow()
                && !doing.is_empty()
            {
                line.text(b" while ").text(doing.as_bytes());
                named = true;
            }
        });
    }
    if !named
        && PROCESS_CONTEXT_USED.load(Ordering::Acquire)
        && let Ok(doing) = PROCESS_CONTEXT.try_lock()
        && doing.len != 0
    {
        line.text(b" while ").text(&doing.bytes[..doing.len]);
    }
    line.text(
        b". Under Buck2 the limit is the test's measured reservation \
              (tools/buck2/test_sizes.bzl); report the program that grew rather than raising it.\n",
    )
    .exit(EXIT_STATUS)
}

#[cold]
fn malformed(text: &[u8]) -> ! {
    Line::new()
        .text(b"hirsel: HIRSEL_MEMORY_LIMIT=")
        .text(text)
        .text(b" is not a positive byte count with an optional K, M, G or T, such as 4G\n")
        .exit(USAGE_STATUS)
}

#[cfg(test)]
install!();

#[cfg(test)]
mod tests;
