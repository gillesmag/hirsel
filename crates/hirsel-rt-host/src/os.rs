//! Linux descriptor-relative host operations. No path is authorized by a prior
//! canonicalization. openat2 resolves every traversal beneath its granted fd.
use crate::{host, provider::*};
use hirsel_rt_kernel::provider::*;

pub mod directory_grant;
pub mod launcher_paths;
mod listing;
pub(crate) mod metadata;
mod output;
pub(crate) mod path;
pub mod random;
mod sim_dir;
mod tables;
pub mod temp;
mod write;
use hirsel_rt_kernel::installed::Installed;
use listing::Listing;
use output::output_on_stack;
pub(crate) use path::open_beneath;
use path::{
    beneath, close_file, open_directory, parent, remove, remove_tree, rename_entry, valid_path,
};
use std::{
    io,
    os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd},
    path::Path,
    sync::{Mutex, PoisonError, atomic::AtomicU64},
};
use tables::{Tables, UnixRoots};
#[cfg(feature = "unit-check")]
pub use temp::TEMP_ATTEMPTS;
pub(crate) use write::write_all;
#[cfg(feature = "unit-check")]
pub use write::write_all_from;
use write::write_request;

pub(crate) type IssueFile = unsafe extern "C" fn(*mut u8, *mut Request) -> Outcome;

/// Operations required by an OS directory grant. The generated launcher
/// names this table only when it supplies directory paths.
pub struct DirectoryOperations {
    pub(crate) open_slots:
        unsafe fn(
            &mut OsProvider,
            &crate::entry::OsConfig,
            Option<OwnedFd>,
            Option<&Path>,
            Option<std::os::fd::BorrowedFd<'_>>,
            Option<std::os::fd::BorrowedFd<'_>>,
            Option<&Path>,
        )
            -> Result<crate::entry::startup::DirectorySlots, crate::entry::StartupError>,
    pub(crate) host_scratch: fn(&mut OsProvider, &Path) -> io::Result<u64>,
    /// A serving launch's startup resources, built only beside its scratch.
    pub(crate) serving_startup: crate::entry::ServingSlots,
    /// Its installation on the Execution that runs it, which links Runner's record.
    pub(crate) install_serving: crate::entry::InstallServing,
    /// A directory the launch passed as an inherited descriptor.
    pub adopt: fn(&mut OsProvider, OwnedFd) -> io::Result<u64>,
    pub(crate) probe: fn(&OsProvider, u64) -> io::Result<()>,
    pub(crate) issue: IssueFile,
}

#[unsafe(no_mangle)]
pub static hirsel_core_os_directory_ops: DirectoryOperations = DirectoryOperations {
    open_slots: crate::entry::startup::open_slots,
    host_scratch: crate::entry::startup::host_scratch,
    serving_startup: crate::entry::ServingStartup::from_slots,
    install_serving: crate::runner_bindings::ServingExecution::install_serving_startup,
    adopt: OsProvider::adopt,
    probe: OsProvider::probe_directory,
    issue: issue_file,
};

// Select the diagnostic callback once at grant construction. Ordinary file
// operations keep their direct callback, including on the ring path.
pub(crate) static TRACED_DIRECTORY: DirectoryOperations = DirectoryOperations {
    issue: trace_file,
    ..hirsel_core_os_directory_ops
};

unsafe extern "C" fn trace_file(state: *mut u8, request: *mut Request) -> Outcome {
    use hirsel_rt_kernel::wake_phases::record_phase_once;
    // SAFETY: the provider owns this request across the entire issue, including
    // helper or ring waits. Capture both marks on the issuing Execution.
    let sync = matches!(unsafe { (*request).operation }, SYNC | SYNC_DIR);
    let first = sync && record_phase_once(None, "first_sync_begin");
    let outcome = unsafe { issue_file(state, request) };
    if first {
        hirsel_rt_kernel::wake_phases::record_phase(None, "first_sync_end");
    }
    outcome
}

pub struct OsProvider {
    issue_file: Option<IssueFile>,
    compiler_ops: Option<&'static crate::entry::CompilerOperations>,
    stdin_secret_ops: Option<&'static crate::stdin::Operations>,
    /// Host CLOCK_MONOTONIC at construction: mono_ns and sleep deadlines count from it.
    epoch: u64,
    /// Units on every slot thread issue file operations on this one provider
    /// at once, so its handle tables sit behind a lock. No lock is held across
    /// a syscall that can wait.
    tables: std::sync::OnceLock<Installed<Mutex<Tables>>>,
    /// Written only while the run starts, before any unit issues.
    pub unix_roots: UnixRoots,
    pub(crate) unix_protection: Option<Box<launcher_paths::GrantBoundary>>,
    pub resolver: crate::host::resolver::Resolver,
    pub(crate) seat: Option<Installed<Box<crate::secret::rights::SeatRights>>>,
    next: AtomicU64,
    temporary: AtomicU64,
    pub(crate) inherited_listener: Mutex<Option<OwnedFd>>,
    /// The launcher's operator listener until the first UNIX_LISTEN adopts it.
    pub inherited_unix: Mutex<Option<InheritedOperator>>,
    /// The adopted operator listener's socket key and its admitted peer UID.
    pub(crate) operator: Mutex<Option<(u64, u32)>>,
    stdout: Option<OwnedFd>,
    stderr: Option<OwnedFd>,
}
/// The launcher's operator listener, the one peer UID it admits and the device and inode
/// of the socket file it was bound at (docs/spec/launch.md "Starting the host").
pub struct InheritedOperator {
    pub listener: OwnedFd,
    pub uid: u32,
    pub bound: (u64, u64),
}

impl OsProvider {
    #[cfg_attr(hirsel_runtime_size, optimize(size))]
    pub fn new(stdout: OwnedFd, stderr: OwnedFd) -> Self {
        Self::from_streams(Some(stdout), Some(stderr))
    }

    #[cfg_attr(hirsel_runtime_size, optimize(size))]
    pub fn from_streams(stdout: Option<OwnedFd>, stderr: Option<OwnedFd>) -> Self {
        let epoch = hirsel_rt_kernel::tasks::clock::monotonic_ns();
        #[cfg(feature = "standalone")]
        if std::env::var("HIRSEL_UDP_MEASURE_CLOCK").as_deref() == Ok("1") {
            eprintln!("UDP_CLOCK_EPOCH {epoch}");
        }
        Self {
            issue_file: None,
            compiler_ops: None,
            stdin_secret_ops: None,
            epoch,
            tables: Default::default(),
            unix_roots: Default::default(),
            unix_protection: None,
            resolver: Default::default(),
            seat: None,
            next: AtomicU64::new(1),
            temporary: AtomicU64::new(0),
            inherited_listener: Mutex::new(None),
            inherited_unix: Mutex::new(None),
            operator: Mutex::new(None),
            stdout,
            stderr,
        }
    }
    pub fn stderr_fd(&self) -> i32 {
        self.stderr.as_ref().map_or(-1, AsRawFd::as_raw_fd)
    }

    /// Only run configuration can acquire a root from an ambient host path.
    #[cfg_attr(hirsel_runtime_size, optimize(size))]
    pub fn grant(&mut self, path: &Path) -> io::Result<u64> {
        let file =
            hirsel_rt_kernel::units::off_slot(hirsel_rt_kernel::units::HostCall::PeerWait, || {
                let file = std::fs::File::open(path)?;
                if !file.metadata()?.is_dir() {
                    return Err(io::Error::from_raw_os_error(libc::ENOTDIR));
                }
                Ok(file)
            })?;
        Ok(self.insert_directory(file.into()))
    }
    pub(crate) fn adopt(&mut self, directory: OwnedFd) -> io::Result<u64> {
        let file = std::fs::File::from(directory);
        if !file.metadata()?.is_dir() {
            return Err(io::Error::from_raw_os_error(libc::ENOTDIR));
        }
        Ok(self.insert_directory(file.into()))
    }
    /// Startup-only capability probe. The per-operation confined open is unchanged.
    #[cfg_attr(hirsel_runtime_size, optimize(size))]
    pub fn probe_directory(&self, handle: u64) -> io::Result<()> {
        let directory = self.directory(handle);
        hirsel_rt_kernel::units::off_slot(hirsel_rt_kernel::units::HostCall::Bounded, || {
            drop(beneath(directory, b".", host::path::DIRECTORY_HANDLE)?);
            Ok(())
        })
    }
    pub fn provider(&mut self) -> Provider {
        self.provider_with(Some(&hirsel_core_os_directory_ops), None, None)
    }

    #[cfg_attr(hirsel_runtime_size, optimize(size))]
    pub fn provider_with(
        &mut self,
        directory: Option<&DirectoryOperations>,
        compiler: Option<&'static crate::entry::CompilerOperations>,
        stdin_secret: Option<&'static crate::stdin_secret::Operations>,
    ) -> Provider {
        self.issue_file = directory.map(|ops| ops.issue);
        self.compiler_ops = compiler;
        self.stdin_secret_ops = stdin_secret.map(|operations| {
            // SAFETY: the installed terminal restore operation is signal-safe.
            unsafe { hirsel_rt_kernel::process::install_input_restore(operations.restore) };
            &operations.request
        });
        Provider {
            state: (self as *mut Self).cast(),
            wait,
            issue,
            resume,
            abort,
            deliver,
        }
    }
    fn execute_file(&self, request: &mut Request) -> io::Result<Outcome> {
        let mut out = Outcome::default();
        // SAFETY: emitter/provider ABI pins these buffers and exact extents.
        let path = if request.path_len == 0 {
            &[]
        } else {
            unsafe { std::slice::from_raw_parts(request.path, request.path_len) }
        };
        if matches!(
            request.operation,
            OPEN | MKDIR | REMOVE | REMOVE_TREE | OPEN_DIR | STAT
        ) {
            valid_path(path)?;
        }
        match request.operation {
            OPEN => {
                let flags = match request.mode {
                    0 | MODE_READ_DEVICE => libc::O_RDONLY,
                    1 => libc::O_WRONLY | libc::O_CREAT | libc::O_TRUNC,
                    2 => libc::O_WRONLY | libc::O_CREAT | libc::O_APPEND,
                    3 => libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL,
                    4 => libc::O_RDWR | libc::O_CREAT,
                    MODE_DURABLE | MODE_DIRECT => {
                        libc::O_WRONLY | libc::O_CREAT | libc::O_TRUNC | host::sync::DURABLE_WRITE
                    }
                    _ => return Err(io::Error::from_raw_os_error(libc::EINVAL)),
                };
                let fd = beneath(self.directory(request.handle), path, flags)?;
                if request.mode == MODE_DIRECT {
                    host::sync::enable_direct(fd.as_fd(), flags)?;
                } else if request.mode == MODE_READ_DEVICE
                    && !host::sync::enable_device_read(fd.as_fd())?
                {
                    return Err(io::Error::from_raw_os_error(DEVICE_READ_UNAVAILABLE));
                }
                out.value = self.derived(request.handle, self.insert_file(fd));
            }
            OPEN_DIR => {
                let dir = open_directory(self.directory(request.handle), path)?;
                out.value = self.derived(request.handle, self.insert_directory(dir));
            }
            ENTRIES => {
                let root = self.directory(request.handle);
                // Open a fresh description so independently opened listings have distinct cursors.
                let path = if path.is_empty() {
                    b".".as_slice()
                } else {
                    valid_path(path)?;
                    path
                };
                let fd = open_directory(root, path)?;
                let listing = Listing::open(fd, self.is_sim(request.handle))?;
                let id = self.id();
                self.tables().listings.insert(id, listing);
                out.value = id;
            }
            NEXT_ENTRIES => {
                // Taken out while it reads, so the read holds no lock. The
                // issuing unit owns the listing, so nothing else looks it up.
                let mut listing = self
                    .tables()
                    .listings
                    .remove(&request.handle)
                    .ok_or_else(|| io::Error::from_raw_os_error(libc::EBADF))?;
                let read = listing.append(&mut request.buffer);
                self.tables().listings.insert(request.handle, listing);
                match read {
                    Ok(count) => out.value = count,
                    Err(error) => {
                        out.error = IoError {
                            tag: 5,
                            code: error.raw_os_error().unwrap_or(libc::EIO) as u32,
                        };
                    }
                }
            }
            CLOSE_ENTRIES => {
                let listing = self
                    .tables()
                    .listings
                    .remove(&request.handle)
                    .ok_or_else(|| io::Error::from_raw_os_error(libc::EBADF))?;
                drop(listing);
            }
            STAT | STAT_FILE => {
                let (outcome, inode) = if request.operation == STAT {
                    let root = self.directory(request.handle);
                    let fd = beneath(root, path, host::path::LEAF_HANDLE)?;
                    let result = host::stat(fd.as_fd());
                    let _ = close_file(fd);
                    result?
                } else {
                    // SAFETY: the issuing unit's open handle keeps the descriptor live.
                    host::stat(unsafe { BorrowedFd::borrow_raw(self.file(request.handle)) })?
                };
                let (outcome, inode) = self.sim_stat(request.handle, outcome, inode);
                // SAFETY: STAT pins the caller's result carrier through delivery.
                if !unsafe { request.write_stat_inode(inode) } {
                    return Err(io::Error::from_raw_os_error(libc::EINVAL));
                }
                return Ok(outcome);
            }
            READ | READ_AT => {
                let fd = self.file(request.handle);
                let offset = (request.operation == READ_AT).then(|| unsafe { request.offset() });
                let b = &mut request.buffer;
                // A single read either commits a prefix or fails without moving the
                // cursor. No read_exact retry can discard an already consumed prefix.
                if b.capacity > b.len {
                    // SAFETY: spare capacity is writable; fd is held by this provider.
                    let data = unsafe { b.data.add(b.len) };
                    let mut spare = b.capacity - b.len;
                    if request.mode == MODE_READ_DEVICE {
                        // A large buffer may accept a prefix. Keep the ring's u32
                        // transfer limit from splitting the last aligned extent.
                        spare = spare.min(
                            (i32::MAX as usize / DEVICE_READ_EXTENT as usize)
                                * DEVICE_READ_EXTENT as usize,
                        );
                    }
                    let n = match offset {
                        Some(at) if at > i64::MAX as u64 => 0,
                        // SAFETY: spare capacity is writable; the issuing unit stays
                        // parked, with fd and the buffer pinned, until the read ends.
                        // An offset of -1 reads at, and advances, the file cursor.
                        at => unsafe {
                            crate::host::file::read_part(
                                fd,
                                data,
                                spare,
                                at,
                                hirsel_rt_kernel::units::uses_file_ring(),
                            )
                        }?,
                    };
                    let n = syscall(n)? as usize;
                    b.len += n;
                    out.value = n as u64;
                }
            }
            WRITE | WRITE_AT => {
                let (fd, ring, room) = self.write_target(request.handle)?;
                return Ok(write_request(fd, request, ring, room));
            }
            ZERO_AT => {
                let (fd, ring, _) = self.write_target(request.handle)?;
                return Ok(write::zero_at(
                    fd,
                    unsafe { request.offset() },
                    unsafe { request.zero_len() },
                    request.mode,
                    ring,
                ));
            }
            CLOSE => {
                let Some(file) = self.remove_file(request.handle) else {
                    return Err(io::Error::from_raw_os_error(libc::EBADF));
                };
                file.close()?;
            }
            TRY_LOCK | TRY_LOCK_SHARED | UNLOCK => {
                let fd = self.file(request.handle);
                let flags = match request.operation {
                    TRY_LOCK => libc::LOCK_EX | libc::LOCK_NB,
                    TRY_LOCK_SHARED => libc::LOCK_SH | libc::LOCK_NB,
                    _ => libc::LOCK_UN,
                };
                // SAFETY: fd is live, flags designate an advisory operation.
                let rc = unsafe { libc::flock(fd, flags) };
                if rc < 0
                    && request.operation != UNLOCK
                    && io::Error::last_os_error().raw_os_error() == Some(libc::EWOULDBLOCK)
                {
                    out.value = 0;
                } else {
                    syscall(rc as isize)?;
                    self.set_file_locked(request.handle, request.operation != UNLOCK);
                    out.value = 1;
                }
            }
            RENAME | RENAME_DIR => {
                rename_entry(
                    self.directory(request.handle),
                    path,
                    request.operation == RENAME_DIR,
                )?;
            }
            MKDIR | REMOVE | REMOVE_TREE => {
                let (parent, name) = parent(self.directory(request.handle), path)?;
                match request.operation {
                    MKDIR => {
                        crate::host::path::mkdir_at(parent.as_raw_fd(), &name, 0o700)?;
                    }
                    REMOVE => remove(parent.as_raw_fd(), &name)?,
                    REMOVE_TREE => remove_tree(parent.as_raw_fd(), &name)?,
                    #[expect(clippy::unreachable, reason = "the outer arm matched three")]
                    _ => unreachable!(),
                }
            }
            MKDTEMP | MKSTEMP => {
                let fd = self.directory(request.handle);
                let sim = self.is_sim(request.handle);
                let opened = temp::create(fd, request, &self.temporary, sim)?;
                let id = if request.operation == MKSTEMP {
                    self.insert_file(opened)
                } else {
                    self.insert_directory(opened)
                };
                out.value = self.derived(request.handle, id);
            }
            SYNC => {
                // The host's data sync makes file contents and the metadata
                // required to read them back durable. A refusal is delivered as
                // a host error; the store owns the poison/recovery policy.
                sync(self.file(request.handle), false)?;
            }
            ZERO_EXTENSION => {
                let fd = self.directory(request.handle);
                // SAFETY: directory descriptors stay open until the run ends.
                out.value = u64::from(host::sync::zero_extension(unsafe {
                    BorrowedFd::borrow_raw(fd)
                })?);
            }
            DIR_WINDOWS_BACKED => {
                let fd = self.directory(request.handle);
                // SAFETY: directory descriptors stay open until the run ends.
                let directory = unsafe { BorrowedFd::borrow_raw(fd) };
                out.value = u64::from(host::dir_windows_backed(directory)?);
            }
            SYNC_DIR => {
                // The host's directory sync persists its entry updates.
                sync(self.directory(request.handle), true)?;
            }
            _ => return Err(io::Error::from_raw_os_error(libc::EINVAL)),
        }
        Ok(out)
    }
}

/// The host directory's stable descriptor and its effective write permission.
///
/// # Safety
/// The running task owns context and grant is a live Dir. The caller holds
/// the provider commit token. The OS provider retains directory descriptions
/// until the run ends, after the foreign call has returned.
#[unsafe(export_name = "hirsel_rt_foreign_host_root")]
unsafe fn foreign_root(
    context: *const hirsel_rt_kernel::Context,
    grant: u64,
) -> Option<(i32, bool)> {
    use crate::entry::{hirsel_core_capability_handle, hirsel_core_capability_provider};
    use hirsel_core_ids::host_op::DIR_READ_ONLY;

    let handle = grant & !DIR_READ_ONLY;
    // SAFETY: the typed Dir designates immutable entry or dynamic grant metadata.
    unsafe {
        let provider = hirsel_core_capability_provider(context, handle).as_ref()?;
        if !is_os_provider(provider) {
            return None;
        }
        let key = hirsel_core_capability_handle(context, handle);
        // Only host Dir grants carry these callbacks and an OsProvider state.
        let os = &*provider.state.cast::<OsProvider>();
        let directory = os.tables().directories.get(&key)?.as_raw_fd();
        Some((directory, grant & DIR_READ_ONLY == 0))
    }
}

/// Host CLOCK_MONOTONIC at the OS provider's construction: its mono_ns and its
/// sleep and network deadlines count from it.
/// # Safety
/// State is a live OsProvider.
#[inline(always)]
pub unsafe fn epoch(state: *mut u8) -> u64 {
    // SAFETY: forwarded; epoch is immutable after construction.
    unsafe { (*state.cast::<OsProvider>()).epoch }
}

/// Whether `provider` calls the OS provider's own `wait`, `issue` and `deliver`,
/// so a call form may run their bodies directly (CAP-5). A recorder that
/// replaces any of them is never the OS provider. Test builds can force the
/// pointer calls (`tasks::own_callbacks`).
#[inline(always)]
pub(crate) fn owns(provider: &Provider) -> bool {
    hirsel_rt_kernel::tasks::own_callbacks(is_os_provider(provider))
}

/// Identity of a live OS provider, including when direct callback dispatch is disabled.
pub(crate) fn is_os_provider(provider: &Provider) -> bool {
    std::ptr::fn_addr_eq(provider.wait, WAIT)
        && std::ptr::fn_addr_eq(provider.issue, ISSUE)
        && std::ptr::fn_addr_eq(provider.deliver, crate::provider::DELIVER)
}

#[unsafe(export_name = "hirsel_rt_provider_os_epoch")]
fn os_epoch(provider: &Provider) -> Option<u64> {
    // SAFETY: the OS provider's state is a live OsProvider.
    owns(provider).then(|| unsafe { epoch(provider.state) })
}

/// Stack a clock read may use on the current stack. `clock_gettime` is a vDSO
/// leaf whose frame is a few hundred bytes; below this much room the read runs
/// on the host stack instead.
const CLOCK_ROOM: usize = 4096;

/// The OS provider's WALL_MS, MONO_NS and BOOT_NS: one clock read, on the caller's stack
/// when the guard leaves `CLOCK_ROOM`, never switching stacks otherwise.
/// # Safety
/// State is the run's live OsProvider; request is a pinned clock request.
#[inline(always)]
pub(crate) unsafe fn clock(state: *mut u8, request: *mut Request) -> Outcome {
    if let Err(stop) = hirsel_rt_kernel::worker_fault::room(CLOCK_ROOM) {
        hirsel_rt_kernel::run_stop::raise(stop);
    }
    // SAFETY: forwarded; `fiber::room(CLOCK_ROOM)` guaranteed writable room.
    unsafe {
        if let Some(outcome) = read_clock(state, (*request).operation) {
            return outcome;
        }
        hirsel_rt_kernel::tasks::host_operation(state, request, clock_on_stack)
    }
}
/// A clock read that failed stops (`Clock`) on the host stack.
unsafe extern "C" fn clock_on_stack(state: *mut u8, request: *mut Request) -> Outcome {
    // SAFETY: forwarded.
    match unsafe { read_clock(state, (*request).operation) } {
        Some(outcome) => outcome,
        None => {
            hirsel_rt_kernel::run_stop::record(hirsel_rt_kernel::run_stop::Stop::from_static(
                b"Clock",
            ));
            Outcome::default()
        }
    }
}
#[inline(always)]
unsafe fn read_clock(state: *mut u8, operation: u8) -> Option<Outcome> {
    let value = if operation == WALL_MS {
        hirsel_rt_kernel::host::clock::wall_ms()?
    } else if operation == MONO_NS {
        let ns = hirsel_rt_kernel::host::clock::monotonic_ns()?;
        hirsel_rt_kernel::tasks::clock::observe_host_monotonic_ns(ns);
        // SAFETY: forwarded.
        ns.saturating_sub(unsafe { epoch(state) })
    } else {
        // SAFETY: forwarded.
        hirsel_rt_kernel::host::clock::boot_ns()?.saturating_sub(unsafe { epoch(state) })
    };
    Some(Outcome {
        value,
        ..Outcome::default()
    })
}

/// `wait` as a provider callback, for recognising the OS provider's own.
pub(crate) const WAIT: unsafe extern "C" fn(*mut u8, *mut Request, u64) -> Wait = wait;
/// SLEEP_UNTIL waits until its deadline (program mono_ns, from `epoch`), given to
/// the scheduler as host CLOCK_MONOTONIC; it is Ready once the deadline has
/// passed. SLEEP_UNTIL_WALL waits until CLOCK_REALTIME reaches its millisecond
/// reading (`wall_wait`). Every other operation is Ready at once. Never inlined, so `WAIT`
/// has one address (`provider::deliver`).
/// # Safety
/// State is the run's live OsProvider; request meets the provider ABI contract.
#[unsafe(export_name = "hirsel_rt_provider_os_wait")]
#[inline(never)]
pub unsafe extern "C" fn wait(state: *mut u8, request: *mut Request, _: u64) -> Wait {
    // SAFETY: pinned request and provider state.
    let wait = unsafe {
        let request = &*request;
        if request.buffer.len < 8 {
            Wait::default()
        } else if request.operation == SLEEP_UNTIL {
            sleep_wait(state, request)
        } else if request.operation == SLEEP_UNTIL_WALL {
            wall_wait(request)
        } else {
            Wait::default()
        }
    };
    #[cfg(feature = "unit-check")]
    probe::note(probe::WAIT, request, u64::from(wait.kind));
    wait
}
/// # Safety
/// As `wait`, for a SLEEP_UNTIL request with an eight-byte deadline.
#[cold]
#[inline(never)]
unsafe fn sleep_wait(state: *mut u8, request: &Request) -> Wait {
    // SAFETY: forwarded.
    unsafe {
        let deadline = request.buffer.data.cast::<u64>().read_unaligned();
        let at = epoch(state).saturating_add(deadline);
        if hirsel_rt_kernel::tasks::clock::TimerSample::now().includes(at) {
            Wait::default()
        } else {
            Wait {
                kind: WAIT_UNTIL,
                deadline_ns: at,
            }
        }
    }
}
/// # Safety
/// As `wait`, for a SLEEP_UNTIL_WALL request with an eight-byte wall reading.
/// The remaining wall time becomes a host CLOCK_MONOTONIC deadline. The scheduler
/// calls `wait` again when that deadline passes, so a wall clock set back since
/// is waited out from a fresh pair of readings, and the wait is Ready only once
/// CLOCK_REALTIME has reached the reading. These reads are host scheduling and
/// never reach a tape.
#[cold]
#[inline(never)]
unsafe fn wall_wait(request: &Request) -> Wait {
    // SAFETY: the caller checked the eight-byte buffer.
    let at = unsafe { request.buffer.data.cast::<u64>().read_unaligned() };
    let Some(now) = hirsel_rt_kernel::host::clock::wall_ms() else {
        hirsel_rt_kernel::run_stop::record(hirsel_rt_kernel::run_stop::Stop::from_static(b"Clock"));
        return Wait::default();
    };
    if at <= now {
        return Wait::default();
    }
    let remaining = (at - now).saturating_mul(1_000_000);
    Wait {
        kind: WAIT_UNTIL,
        deadline_ns: hirsel_rt_kernel::tasks::clock::monotonic_ns().saturating_add(remaining),
    }
}
/// `issue` as a provider callback, for recognising the OS provider's own.
pub(crate) const ISSUE: unsafe extern "C" fn(*mut u8, *mut Request, u64) -> Step = issue;
/// A duplicate of the descriptor behind file `handle` of `provider`, when
/// `provider` is the OS provider: the recording writer appends through it
/// off the workers (`tape::writer`). None for any other provider.
/// # Safety
/// `provider` is installed in the calling run, and `handle` is a file it
/// opened and has not closed.
pub unsafe fn duplicate_file(provider: &Provider, handle: u64) -> Option<OwnedFd> {
    if provider.issue as usize != ISSUE as usize {
        return None;
    }
    // SAFETY: the OS provider's state is its OsProvider.
    let os = unsafe { &*provider.state.cast::<OsProvider>() };
    let fd = os.tables().files.get(&handle)?.raw_fd();
    // SAFETY: a live descriptor; the duplicate is owned by the result.
    let dup = unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 0) };
    // SAFETY: a fresh descriptor nothing else owns.
    (dup >= 0).then(|| unsafe { OwnedFd::from_raw_fd(dup) })
}
/// Clocks and files finish inside issue (a file op parks its unit on the slot
/// ring or an off-slot helper); sockets may park after a not-ready attempt.
/// Never inlined, so `ISSUE` has one address (`provider::deliver`).
/// # Safety
/// As `wait`.
#[inline(never)]
pub unsafe extern "C" fn issue(state: *mut u8, request: *mut Request, token: u64) -> Step {
    // SAFETY: UDP adapters pin the request extension through delivery.
    if unsafe { udp_operation((*request).operation) } {
        return unsafe { (crate::udp_net::operations(request).step)(request, token) };
    }
    #[cfg(feature = "record")]
    // SAFETY: the tape pins the source's local socket registry in a typed CLOSE.
    unsafe {
        let r = &*request;
        if r.operation == CLOSE && r.mode == crate::udp_net::record::CLOSE_MODE {
            crate::udp_net::record::close_source(r);
            return Step::default();
        }
        if r.operation == CLOSE && r.mode & !3 == crate::net::SOCKET_CLOSE {
            return Step {
                outcome: Outcome {
                    value: u64::from(crate::net::close_socket_source(r)),
                    ..Outcome::default()
                },
                ..Step::default()
            };
        }
    }
    // SAFETY: these operations pin the Exec call and its callback table.
    unsafe {
        match ((*request).operation, (*request).mode) {
            (operation, _) if compiler_operation(operation) => {
                if let Some(operations) = (*state.cast::<OsProvider>()).compiler_ops {
                    return (operations.step)(&mut *request, token, true);
                }
                return Step {
                    outcome: Outcome {
                        error: IoError::from_errno(libc::EACCES),
                        ..Outcome::default()
                    },
                    ..Step::default()
                };
            }
            (PLACES_CALL, _) => return crate::places::issue(&mut *request, token),
            (EXEC_SPAWN, _) => {
                let spawn = crate::exec_runtime::operations(request).spawn;
                return Step {
                    outcome: hirsel_rt_kernel::tasks::host_operation(state, request, spawn),
                    ..Step::default()
                };
            }
            (EXEC_WAIT | EXEC_SIGNAL | EXEC_RESIZE, _)
            | (CLOSE, crate::exec_runtime::PROC_CLOSE) => {
                return (crate::exec_runtime::operations(request).process)(&mut *request, token);
            }
            _ => {}
        }
    }
    if unsafe { matches!((*request).operation, WALL_MS | MONO_NS | BOOT_NS) } {
        let outcome = unsafe { clock(state, request) };
        #[cfg(feature = "unit-check")]
        probe::note(probe::ISSUE, request, probe::answer(&outcome));
        return Step {
            kind: STEP_DONE,
            outcome,
            deadline_ns: 0,
        };
    }
    if unsafe { net_operation((*request).operation) } {
        // SAFETY: socket adapters pin the request, and state is this run's
        // OS provider. Only the first LISTEN can take its inherited fd.
        let step = unsafe {
            let operations = socket_operations(request);
            if let Some(bind_resolver) = operations.bind_resolver {
                bind_resolver(request, &(*state.cast::<OsProvider>()).resolver);
            }
            let inherited = if matches!((*request).operation, LISTEN | LISTEN_WITH) {
                (*state.cast::<OsProvider>())
                    .inherited_listener
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .take()
            } else {
                None
            };
            match inherited {
                Some(fd) => (operations.adopt_listener)(request, fd),
                None => (operations.step)(request, token, true),
            }
        };
        #[cfg(feature = "unit-check")]
        probe::note(probe::ISSUE, request, probe::answer(&step.outcome));
        return step;
    }
    if unsafe { unix_operation((*request).operation) } {
        let step =
            unsafe { (unix_operations(request).step)(&*state.cast(), &mut *request, token, true) };
        #[cfg(feature = "unit-check")]
        probe::note(probe::ISSUE, request, probe::answer(&step.outcome));
        return step;
    }
    if unsafe { matches!((*request).operation, STDIN_READ | STDIN_SECRET) } {
        // SAFETY: Stdin pins its request extension and the OS provider its tables.
        let step = unsafe {
            match stdin_operations(state, request) {
                Some(operations) => (operations.step)(request, token, true),
                None => Step {
                    outcome: Outcome {
                        error: IoError {
                            tag: crate::stdin::NOT_TERMINAL,
                            code: 0,
                        },
                        ..Outcome::default()
                    },
                    ..Step::default()
                },
            }
        };
        #[cfg(feature = "unit-check")]
        probe::note(probe::ISSUE, request, probe::answer(&step.outcome));
        return step;
    }
    let outcome =
        unsafe { hirsel_rt_kernel::tasks::host_operation(state, request, issue_on_stack) };
    #[cfg(feature = "unit-check")]
    probe::note(probe::ISSUE, request, probe::answer(&outcome));
    Step {
        kind: STEP_DONE,
        outcome,
        deadline_ns: 0,
    }
}
#[cfg(feature = "unit-check")]
pub mod probe;

/// The Net adapters pin the private extension of each socket request.
#[inline]
unsafe fn socket_operations(request: *const Request) -> &'static crate::os_net::Operations {
    unsafe { (*(*request).path.cast::<crate::net::NetworkRequest>()).os }
}
#[inline]
unsafe fn unix_operations(request: *const Request) -> &'static crate::os_unix::Operations {
    unsafe { (*(*request).path.cast::<crate::unix_net::UnixRequest>()).os }
}
#[inline]
unsafe fn stdin_operations(
    state: *mut u8,
    request: *mut Request,
) -> Option<&'static crate::stdin::Operations> {
    // SAFETY: the provider owns its state and each request pins its extension.
    unsafe {
        if (*request).operation == STDIN_SECRET {
            (*state.cast::<OsProvider>()).stdin_secret_ops
        } else {
            Some(crate::stdin::operations(request))
        }
    }
}

/// The OS provider without directory operations parks socket and Stdin requests.
unsafe extern "C" fn resume(state: *mut u8, request: *mut Request, token: u64) -> Step {
    // SAFETY: an outstanding request pins its socket or stdin operands.
    unsafe {
        if compiler_operation((*request).operation) {
            #[expect(clippy::unwrap_used, reason = "issue parks it with its table")]
            let operations = (*state.cast::<OsProvider>()).compiler_ops.unwrap();
            (operations.step)(&mut *request, token, false)
        } else if (*request).operation == PLACES_CALL {
            crate::places::step(&mut *request, token, false)
        } else if (*request).operation == EXEC_WAIT {
            (crate::exec_runtime::operations(request).process)(&mut *request, token)
        } else if matches!((*request).operation, STDIN_READ | STDIN_SECRET) {
            #[expect(clippy::unwrap_used, reason = "issue parks it with its table")]
            let operations = stdin_operations(state, request).unwrap();
            (operations.step)(request, token, false)
        } else if unix_operation((*request).operation) {
            (unix_operations(request).step)(&*state.cast(), &mut *request, token, false)
        } else if udp_operation((*request).operation) {
            (crate::udp_net::operations(request).step)(request, token)
        } else {
            (socket_operations(request).step)(request, token, false)
        }
    }
}
unsafe extern "C" fn abort(
    state: *mut u8,
    request: *mut Request,
    token: u64,
    reason: u8,
) -> Outcome {
    // SAFETY: an outstanding request pins its socket or stdin operands.
    unsafe {
        if compiler_operation((*request).operation) {
            #[expect(clippy::unwrap_used, reason = "issue parks it with its table")]
            let operations = (*state.cast::<OsProvider>()).compiler_ops.unwrap();
            (operations.abort)(&mut *request)
        } else if (*request).operation == PLACES_CALL {
            crate::places::abort(&mut *request)
        } else if (*request).operation == EXEC_WAIT {
            (crate::exec_runtime::operations(request).abort)(&mut *request, token, reason)
        } else if matches!((*request).operation, STDIN_READ | STDIN_SECRET) {
            #[expect(clippy::unwrap_used, reason = "issue parks it with its table")]
            let operations = stdin_operations(state, request).unwrap();
            (operations.abort)(request, token, reason)
        } else if unix_operation((*request).operation) {
            (unix_operations(request).abort)(&*state.cast(), &mut *request, token, reason)
        } else if udp_operation((*request).operation) {
            (crate::udp_net::operations(request).abort)(request, token, reason)
        } else {
            (socket_operations(request).abort)(request, token, reason)
        }
    }
}
unsafe extern "C" fn issue_on_stack(state: *mut u8, request: *mut Request) -> Outcome {
    // SAFETY: a provider operation exclusively owns the request during issue.
    let (os, r) = unsafe { (&*state.cast::<OsProvider>(), &mut *request) };
    match r.operation {
        SLEEP_UNTIL | SLEEP_UNTIL_WALL => Outcome::default(),
        STDOUT | STDERR | TERM_SIZE => unsafe { output_on_stack(state, request) },
        RANDOM => random::issue(r),
        _ => match os.issue_file {
            Some(issue) => unsafe { issue(state, request) },
            None => Outcome {
                error: IoError::from_errno(libc::EACCES),
                ..Outcome::default()
            },
        },
    }
}

// The directory provider owns the scheduling policy for its descriptors.
unsafe extern "C" fn issue_file(state: *mut u8, request: *mut Request) -> Outcome {
    use hirsel_rt_kernel::units::HostCall;
    // SAFETY: issue owns the request and its provider for this call.
    let (os, r) = unsafe { (&*state.cast::<OsProvider>(), &*request) };
    if matches!(r.operation, TRY_LOCK | TRY_LOCK_SHARED | UNLOCK) {
        return unsafe { issue_file_now(state, request) };
    }
    let class = match r.operation {
        // Exclusive creation cannot open a pre-existing FIFO or device.
        OPEN if r.mode != 3 => HostCall::PeerWait,
        CLOSE | READ | READ_AT | WRITE | WRITE_AT | ZERO_AT | SYNC
            if hirsel_rt_kernel::unit::untied() && os.peer_file(r.handle) =>
        {
            HostCall::PeerWait
        }
        _ => HostCall::Bounded,
    };
    if class == HostCall::Bounded
        && hirsel_rt_kernel::units::uses_file_ring()
        && matches!(
            r.operation,
            OPEN | OPEN_DIR
                | STAT
                | STAT_FILE
                | CLOSE
                | READ
                | READ_AT
                | WRITE
                | WRITE_AT
                | ZERO_AT
                | SYNC
                | SYNC_DIR
                | RENAME
                | RENAME_DIR
                | MKDIR
                | REMOVE
        )
    {
        // SAFETY: a bounded file request stays pinned until the CQE completes.
        return unsafe { issue_file_now(state, request) };
    }
    unsafe { off_slot_issue(state, request, class, issue_file_now) }
}

unsafe fn off_slot_issue(
    state: *mut u8,
    request: *mut Request,
    class: hirsel_rt_kernel::units::HostCall,
    operation: IssueFile,
) -> Outcome {
    struct Issue(*mut u8, *mut Request);
    // SAFETY: the unit stays parked, and its operation pinned, until the
    // helper returns.
    unsafe impl Send for Issue {}
    let issue = Issue(state, request);
    hirsel_rt_kernel::units::off_slot(class, move || {
        let issue = issue;
        // SAFETY: forwarded caller contract.
        unsafe { operation(issue.0, issue.1) }
    })
}

unsafe extern "C" fn issue_file_now(state: *mut u8, request: *mut Request) -> Outcome {
    // SAFETY: forwarded caller contract.
    request_outcome(unsafe { (*state.cast::<OsProvider>()).execute_file(&mut *request) })
}

fn request_outcome(result: io::Result<Outcome>) -> Outcome {
    result.unwrap_or_else(|error| Outcome {
        error: IoError::from_errno(error.raw_os_error().unwrap_or(libc::EIO)),
        ..Outcome::default()
    })
}

/// One sync of `fd`, never retried (§3.3b): a ring host issues one ring FSYNC
/// from the unit's slot, and a helper host makes the call off the slot.
fn sync(fd: i32, directory: bool) -> io::Result<()> {
    crate::host::file::sync(fd, directory, hirsel_rt_kernel::units::uses_file_ring())
}

fn syscall(rc: isize) -> io::Result<isize> {
    if rc < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(rc)
    }
}

/// # Safety
/// Live descriptor and borrowed diagnostic bytes; no user cancellation applies.
pub unsafe fn diagnostic(fd: i32, data: *const u8, len: usize) {
    // SAFETY: run diagnostics pin their byte view for this synchronous write.
    unsafe {
        let bytes = if len == 0 {
            &[]
        } else {
            std::slice::from_raw_parts(data, len)
        };
        let _ = write_all(fd, bytes);
    }
}
