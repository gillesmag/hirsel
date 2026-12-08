//! Process entry. The generated entry thunk runs main and all its cleanup before
//! returning a MainResult. Only this boundary turns an outcome into an exit code.
use hirsel_core_ids::launch::{HUB_PLACES_RIGHT, Metadata, PLACES_ENABLED_RIGHT};
use hirsel_rt_host::entry::ServingExecution as _;
use hirsel_rt_host::host_file;
use hirsel_rt_kernel::context;
use hirsel_rt_kernel::{Context, cause::Cause, causes, process::stop, provider::Provider};

use hirsel_rt_kernel::process::{MainResult, View};

/// Take the error text, if any, leaving none.
fn take_text(result: &mut MainResult) -> Option<Box<[u8]>> {
    if result.text.is_null() {
        return None;
    }
    let text = std::ptr::slice_from_raw_parts_mut(result.text, result.text_len);
    result.text = std::ptr::null_mut();
    // SAFETY: `text` is the block hirsel_core_main_error leaked, taken once.
    Some(unsafe { Box::from_raw(text) })
}

/// PROG-3: called by the generated entry when `main` returned `Error(e)` with
/// `E` not `Exit`, before the result is cleaned. Renders `e` from the entry's
/// text program (`hirsel_core_layout::show`) into `out`.
///
/// # Safety
/// `value` is the entry's live `Result`, `program` the `len` bytes the build
/// encoded for its `E`, and `out` the run's MainResult.
#[unsafe(no_mangle)]
#[expect(
    clippy::expect_used,
    reason = "the build encodes the entry text program"
)]
pub unsafe extern "C" fn hirsel_core_main_error(
    _context: *mut Context,
    value: *const u8,
    program: *const u8,
    len: usize,
    out: *mut MainResult,
) {
    struct Host;
    impl hirsel_core_layout::show::Memory for Host {
        fn read(&self, at: u64, out: &mut [u8]) {
            // SAFETY: the program reads only the live value's own bytes.
            unsafe {
                std::ptr::copy_nonoverlapping(at as *const u8, out.as_mut_ptr(), out.len());
            }
        }
    }
    // SAFETY: the build's program bytes are static and live for the run.
    let program = unsafe { std::slice::from_raw_parts(program, len) };
    let show = hirsel_core_layout::show::Show::decode(program)
        .expect("the build encodes the entry's text program");
    let text = show
        .render(value as u64, &Host)
        .into_bytes()
        .into_boxed_slice();
    // SAFETY: the run's MainResult outlives the entry; an earlier text is freed.
    unsafe {
        drop(take_text(&mut *out));
        (*out).text_len = text.len();
        (*out).text = Box::into_raw(text).cast();
    }
}
use hirsel_rt_kernel::process::{Config, Entry, NOT_STARTED, deny_describe_capability};

/// Transfer the connected ingress stream into the current run's socket registry.
/// # Safety
/// The guest entry pins the context and its host files on this worker.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_front_session(context: *mut Context) -> u64 {
    #[cfg(feature = "record")]
    unsafe {
        let files = &mut *host_file::files(context);
        if files.managed_startup {
            return crate::tape::managed::take_front(context);
        }
    }
    let fd = hirsel_rt_kernel::run_stop::current_execution()
        .and_then(|e| e.serving_startup())
        .and_then(|s| {
            s.front
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take()
        });
    unsafe { adopt_startup_stream(context, fd) }
}

/// Take one right the launcher gave this process: a role of the supervised ingress Execution
/// (docs/spec/launch.md "Ingress rights"), with role 5 or 6 the `Secret` or label of
/// secret right `transfer`.
/// # Safety
/// The guest entry pins the context and its host files on this worker.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_ingress_right(
    context: *mut Context,
    transfer: u64,
    role: u64,
) -> u64 {
    // Transfer zero on the Place right belongs to the private lifecycle stream.
    if role == 2
        && transfer == 0
        && let Some(startup) = hirsel_rt_kernel::run_stop::current_execution()
            .and_then(|execution| execution.serving_startup())
    {
        return unsafe { adopt_startup_stream(context, startup.receive_front().ok()) };
    }
    let take = || hirsel_rt_host::host::ingress::take_right(transfer, role);
    match role {
        0..=3 => unsafe { adopt_startup_stream(context, take()) },
        4 => unsafe { adopt_startup_udp(context, take()) },
        5..=6 => unsafe { hirsel_rt_host::secret::rights::right(context, transfer, role - 5) },
        _ => 0,
    }
}

/// Read a Runner-private seat right from this Execution. Roles 0 and 1 select Net and Cred.
/// Roles 2, 5 and 6 take the streamed seat's journal data, control and object-link sockets once.
/// Roles 3 and 4 read a text length and a text byte. Role 9 selects the Cred right labelled
/// `index`. Role 10 takes the local (0) or upstream (1) Hub relay socket from serving startup.
/// Role 11 reads the launch's Places flag. Role 12 reads the designated Clock's host epoch plus one.
///
/// # Safety
/// The guest entry pins the context and its host files on this worker.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_seat_right(
    context: *mut Context,
    index: u64,
    role: u64,
) -> u64 {
    match role {
        2 | 5 | 6 => unsafe {
            let which = match role {
                2 => hirsel_rt_host::secret::rights::JournalStream::Data,
                5 => hirsel_rt_host::secret::rights::JournalStream::Control,
                _ => hirsel_rt_host::secret::rights::JournalStream::Object,
            };
            adopt_startup_stream(
                context,
                hirsel_rt_host::secret::rights::take_seat_journal(context, which),
            )
        },
        HUB_PLACES_RIGHT => {
            let fd = hirsel_rt_kernel::run_stop::current_execution()
                .and_then(|execution| execution.serving_startup())
                .and_then(|startup| match index {
                    0 => startup.take_places_local(),
                    1 => startup.take_places_upstream(),
                    _ => None,
                });
            // SAFETY: the caller pins this worker's host socket registry.
            unsafe { adopt_startup_stream(context, fd) }
        }
        hirsel_core_ids::launch::LIFECYCLE_CLOCK_EPOCH => {
            // SAFETY: the trusted Runner getter passes its live Clock capability.
            let provider = unsafe {
                &*hirsel_rt_kernel::entry::capability::hirsel_core_capability_provider(
                    context, index,
                )
            };
            hirsel_rt_kernel::provider::os_epoch(provider)
                .and_then(|epoch| epoch.checked_add(1))
                .unwrap_or(0)
        }
        PLACES_ENABLED_RIGHT => {
            // SAFETY: the caller pins this run and its optional launch metadata.
            let launch = unsafe { (*context).run.as_ref().and_then(|run| run.launch.as_ref()) };
            u64::from(launch.is_some_and(Metadata::has_places))
        }
        // SAFETY: the caller's contract is the seat rights reader's.
        _ => unsafe { hirsel_rt_host::secret::rights::seat(context, index, role) },
    }
}

unsafe fn adopt_startup_udp(context: *mut Context, fd: Option<std::os::fd::OwnedFd>) -> u64 {
    let Some(fd) = fd else { return 0 };
    // SAFETY: this worker owns the UDP socket registry through guest return.
    unsafe { hirsel_rt_host::udp_net::adopt_udp(context, fd) }
        .unwrap_or_else(|_| hirsel_rt_kernel::run_stop::stop_static(b"HostHandles"))
}

unsafe fn adopt_startup_stream(context: *mut Context, fd: Option<std::os::fd::OwnedFd>) -> u64 {
    let Some(fd) = fd else { return 0 };
    // SAFETY: this worker owns the socket registry through guest return.
    unsafe { hirsel_rt_host::os_net::adopt_socket((*context).host_files.open(), fd) }
        .unwrap_or_else(|_| hirsel_rt_kernel::run_stop::stop_static(b"HostHandles"))
}

/// Take this Execution's lifecycle control stream.
/// # Safety
/// The active worker pins its context and host files.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_lifecycle_session(context: *mut Context) -> u64 {
    #[cfg(feature = "record")]
    {
        let files = unsafe { &mut *host_file::files(context) };
        if files.managed_startup {
            return std::mem::take(&mut files.managed_control.0);
        }
    }
    let fd = hirsel_rt_kernel::run_stop::current_execution()
        .and_then(|e| e.serving_startup())
        .and_then(|startup| {
            startup
                .take_control()
                .unwrap_or_else(|_| hirsel_rt_kernel::run_stop::stop_static(b"HostHandles"))
        });
    unsafe { adopt_startup_stream(context, fd) }
}

/// Take this Execution's scratch designation from its pinned capability table.
/// # Safety
/// The active worker pins its context and host files.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_startup_scratch(context: *mut Context) -> u64 {
    #[cfg(feature = "record")]
    {
        let files = unsafe { &mut *host_file::files(context) };
        if files.managed_startup {
            return std::mem::take(&mut files.managed_control.1);
        }
    }
    hirsel_rt_kernel::run_stop::current_execution()
        .and_then(|e| e.serving_startup())
        .map_or(0, |s| unsafe { s.take_scratch(&*(*context).run) })
}

/// Take the typed serving fields as a value-codec view pinned to this Execution.
/// # Safety
/// The active worker pins its configuration and owns the fresh output carrier.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_serving_fields(
    _context: *const Context,
    output: *mut hirsel_rt_kernel::provider::Buffer,
) {
    let fields = hirsel_rt_kernel::run_stop::current_execution()
        .and_then(|e| e.serving_startup())
        .map_or(&[][..], |s| s.take_serving_fields());
    unsafe {
        *output = hirsel_rt_kernel::provider::Buffer {
            data: fields.as_ptr().cast_mut(),
            len: fields.len(),
            capacity: 0,
        }
    }
}

/// # Safety
/// The context pins launch metadata; output is a fresh three-word String view.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_launch_target(
    context: *const Context,
    output: *mut hirsel_rt_kernel::provider::Buffer,
) {
    // SAFETY: the caller owns output; the run pins the target's immutable bytes.
    unsafe {
        let run = (*context).run;
        let target = if run.is_null() || (*run).launch.is_null() {
            ""
        } else {
            (*(*run).launch).target()
        };
        *output = hirsel_rt_kernel::provider::Buffer {
            data: target.as_ptr().cast_mut(),
            len: target.len(),
            capacity: 0,
        };
    }
}

/// # Safety
/// Buffer is a borrowed Bytes carrier; the callback consumes neither it nor data.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_describe_emit(
    context: *const Context,
    buffer: *const hirsel_rt_kernel::provider::Buffer,
) -> bool {
    // SAFETY: the launcher pins Config and callback, and the caller pins buffer.
    unsafe {
        if hirsel_rt_host::entry::hirsel_core_launch_word(context, 5, 0) == 0
            && hirsel_rt_host::entry::hirsel_core_launch_word(context, 15, 0) == 0
            && hirsel_rt_host::entry::hirsel_core_launch_word(context, 20, 0) == 0
            && hirsel_rt_host::entry::hirsel_core_launch_word(context, 21, 0) == 0
            && hirsel_rt_host::entry::hirsel_core_launch_word(context, 28, 0) == 0
        {
            return false;
        }
        let config = &*(*context).run;
        let Some(write) = config.describe_output else {
            return false;
        };
        write(config.state, (*buffer).data, (*buffer).len)
    }
}

/// Run a native fixture under a seeded ScheduleScript.
///
/// # Safety
/// The configuration, entry, and callback state remain live through the run.
#[cfg(feature = "testing")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_test_run_scripted(
    config: *const Config,
    entry: Entry,
    seed: u64,
) -> u8 {
    use hirsel_rt_kernel::schedule_script::ScheduleScript;
    let script = std::sync::Arc::new(ScheduleScript::new(seed));
    // SAFETY: the native fixture pins the configuration and entry for this call.
    script.install(|| unsafe { hirsel_core_run(config, entry) })
}

/// Run a native fixture that always prefers the last runnable task.
///
/// # Safety
/// The configuration, entry, and callback state remain live through the run.
#[cfg(feature = "testing")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_test_run_last(config: *const Config, entry: Entry) -> u8 {
    let script = std::sync::Arc::new(hirsel_rt_kernel::schedule_script::ScheduleScript::last());
    // SAFETY: the native fixture pins the configuration and entry for this call.
    script.install(|| unsafe { hirsel_core_run(config, entry) })
}

/// An OS launch for a recording run. A recording build reaches no native
/// code (FFI-8) and contained code never waits (FFI-12), so the run carries
/// the foreign state its contained calls use, with no helper pool.
///
/// # Safety
/// As [`hirsel_core_run`].
pub(crate) unsafe fn launch_taped(config: &Config, entry: Entry) -> u8 {
    // SAFETY: forwarded caller contract.
    unsafe { hirsel_rt_host::entry::launch_with(config, entry, run_taped) }
}

/// [`hirsel_core_run`] for a replayed run, as [`launch_taped`].
///
/// # Safety
/// As [`hirsel_core_run`].
pub(crate) unsafe fn run_taped(config: &Config, entry: Entry) -> u8 {
    // SAFETY: forwarded caller contract.
    unsafe {
        run_config(config, entry, |context, main| {
            with_foreign(context, main, false, &[])
        })
    }
}

/// # Safety
/// Config, entry and all borrowed grants/arguments remain live through the run.
/// The generated entry thunk returns only after cleanup on every exit edge.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_run(config: *const Config, entry: Entry) -> u8 {
    // SAFETY: caller pins the configuration and entry through the run.
    unsafe { run_config(&*config, entry, run_plain) }
}

type RunMain<'a> =
    dyn FnMut(&mut Context) -> Result<(u8, i32), hirsel_rt_kernel::run_stop::EndReason> + 'a;

fn run_plain(
    context: &mut Context,
    main: &mut RunMain<'_>,
) -> std::io::Result<Result<(u8, i32), hirsel_rt_kernel::run_stop::EndReason>> {
    Ok(main(context))
}

/// Run a program with a checked foreign interface. A reachable waits entry
/// requires the helper pool.
///
/// # Safety
/// As hirsel_core_run. The entry may use the pool until its last task ends.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_run_with_foreign(
    config: *const Config,
    entry: Entry,
    waits: bool,
) -> u8 {
    // SAFETY: caller pins the configuration and entry through the run.
    unsafe {
        run_config(&*config, entry, |context, main| {
            with_foreign(context, main, waits, &[])
        })
    }
}

/// Run a sourced executable with the foreign resources prepared by its OS entry.
#[unsafe(export_name = "hirsel_rt_process_run_foreign")]
unsafe fn run_foreign(config: &Config, entry: Entry, state: &hirsel_rt_kernel::foreign::Run) -> u8 {
    // SAFETY: the OS launch pins configuration and state through retirement.
    unsafe {
        run_config(config, entry, |context, main| {
            Ok(enter_foreign(context, main, state))
        })
    }
}

unsafe fn with_foreign(
    context: &mut Context,
    main: &mut RunMain<'_>,
    waits: bool,
    pins: &[u8],
) -> std::io::Result<Result<(u8, i32), hirsel_rt_kernel::run_stop::EndReason>> {
    // SAFETY: the run pins its optional launch metadata until cleanup.
    let settings = unsafe {
        context
            .run
            .as_ref()
            .and_then(|config| config.launch.as_ref())
    }
    .map(|launch| launch.foreign)
    .unwrap_or_default();
    let state = hirsel_rt_kernel::foreign::Plan::new(waits, pins, settings)?.start()?;
    // SAFETY: this scope owns the state and completes native calls before dropping it.
    Ok(unsafe { enter_foreign(context, main, &state) })
}

unsafe fn enter_foreign(
    context: &mut Context,
    main: &mut RunMain<'_>,
    state: &hirsel_rt_kernel::foreign::Run,
) -> Result<(u8, i32), hirsel_rt_kernel::run_stop::EndReason> {
    context.foreign = std::ptr::from_ref(state).cast();
    let result = main(context);
    if result.is_ok() {
        // SAFETY: the main runner has joined the tasks and delivered their calls.
        unsafe {
            hirsel_rt_kernel::foreign::contained::end_task(context);
            state.finish(context);
        }
    } else if let Err(hirsel_rt_kernel::run_stop::EndReason::RunStop(reason)) = result
        && !hirsel_rt_kernel::run_stop::is_contained()
    {
        state.close_lanes();
        stop(reason.as_bytes());
    }
    context.foreign = std::ptr::null();
    result
}

#[cfg_attr(hirsel_runtime_size, optimize(size))]
fn map_hash_key() -> std::io::Result<[u8; 16]> {
    match hirsel_rt_kernel::run_stop::current_execution() {
        Some(execution) => execution.map_seed(fresh_map_hash_key),
        None => fresh_map_hash_key(),
    }
}

#[cfg_attr(hirsel_runtime_size, optimize(size))]
fn fresh_map_hash_key() -> std::io::Result<[u8; 16]> {
    let mut key = [0; 16];
    let mut remaining = &mut key[..];
    while !remaining.is_empty() {
        // SAFETY: remaining is a writable slice passed for exactly its length.
        let n = unsafe {
            hirsel_rt_kernel::host::sys::random(remaining.as_mut_ptr(), remaining.len(), 0)
        };
        if n < 0 {
            let error = std::io::Error::last_os_error();
            if error.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return Err(error);
        }
        if n == 0 {
            return Err(std::io::Error::from_raw_os_error(libc::EIO));
        }
        remaining = &mut remaining[n as usize..];
    }
    Ok(key)
}

// Instantiate startup for each runner so the linker can discard unused
// foreign setup from executables that use the ordinary entry.
unsafe fn run_config(
    config: &Config,
    entry: Entry,
    run: impl FnOnce(
        &mut Context,
        &mut RunMain<'_>,
    ) -> std::io::Result<Result<(u8, i32), hirsel_rt_kernel::run_stop::EndReason>>,
) -> u8 {
    let standalone_gen = hirsel_rt_kernel::run_stop::Execution::standalone();
    // An untied pool attaches its run's generation to every worker thread
    // before any unit runs; a scope entered here would be bound to whichever
    // worker the root unit started on, not to the unit.
    let _scope = if hirsel_rt_kernel::run_stop::current_execution().is_some() {
        None
    } else {
        // SAFETY: `standalone_gen` lives for the entire duration of `run_config`.
        Some(unsafe { hirsel_rt_kernel::run_stop::ExecutionScope::enter(&standalone_gen) })
    };
    if let Some((startup, install)) = unsafe { hirsel_rt_host::entry::launch_host(config) }
        && let Some(owner) = hirsel_rt_kernel::run_stop::current_execution()
        && install(owner, startup.clone()).is_err()
    {
        return NOT_STARTED;
    }
    // SAFETY: forwarded caller contract.
    match unsafe { run_config_inner(config, entry, run) } {
        Ok(status) => status,
        Err(hirsel_rt_kernel::run_stop::EndReason::RunStop(reason)) => {
            if hirsel_rt_kernel::run_stop::is_contained() {
                NOT_STARTED
            } else {
                stop(reason.as_bytes())
            }
        }
        Err(hirsel_rt_kernel::run_stop::EndReason::HostStop) => 0,
    }
}

/// Contained (embedded) entry that never alters process-wide `SIGPIPE` and
/// returns any run stop or host stop instead of calling `process::stop`.
#[unsafe(export_name = "hirsel_rt_process_run_contained")]
unsafe fn run_config_contained(
    config: &Config,
    entry: Entry,
) -> Result<u8, hirsel_rt_kernel::run_stop::EndReason> {
    // SAFETY: caller pinned config, entry, and entered ExecutionScope.
    unsafe { run_config_inner(config, entry, run_plain) }
}

/// The supervisor pins the foreign lanes and the root configuration through last-Unit retirement.
#[cfg(not(feature = "standalone"))]
pub(crate) unsafe fn run_embedded_root(
    config: &Config,
    entry: Entry,
    foreign: Option<&hirsel_rt_kernel::foreign::Run>,
) -> Result<u8, hirsel_rt_kernel::run_stop::EndReason> {
    unsafe {
        run_prepared_config(config, entry, |context, main| match foreign {
            Some(foreign) => Ok(enter_foreign(context, main, foreign)),
            None => run_plain(context, main),
        })
    }
}

unsafe fn run_config_inner(
    config: &Config,
    entry: Entry,
    run: impl FnOnce(
        &mut Context,
        &mut RunMain<'_>,
    ) -> std::io::Result<Result<(u8, i32), hirsel_rt_kernel::run_stop::EndReason>>,
) -> Result<u8, hirsel_rt_kernel::run_stop::EndReason> {
    #[cfg(not(feature = "standalone"))]
    let measured = if hirsel_rt_kernel::run_stop::is_contained() && config.scheduler.event.is_none()
    {
        crate::embed::measure::provider().map(|scheduler| Config {
            scheduler,
            ..*config
        })
    } else {
        None
    };
    #[cfg(not(feature = "standalone"))]
    let config = measured.as_ref().unwrap_or(config);
    unsafe { run_prepared_config(config, entry, run) }
}

/// Host admission keeps this exact configuration alive through helper retirement.
#[unsafe(export_name = "hirsel_rt_process_run_pinned_root")]
unsafe fn run_pinned_root(
    config: &Config,
    entry: Entry,
) -> Result<u8, hirsel_rt_kernel::run_stop::EndReason> {
    unsafe { run_prepared_config(config, entry, run_plain) }
}

/// Archive marker for the native test runner's I/O sweep.
#[cfg(feature = "charge-observation")]
#[unsafe(no_mangle)]
pub extern "C" fn hirsel_core_test_io_sweep() {}

#[cfg_attr(hirsel_runtime_size, optimize(size))]
#[cfg_attr(
    feature = "testing",
    expect(clippy::expect_used, reason = "test metering is a test harness hook")
)]
unsafe fn run_prepared_config(
    config: &Config,
    entry: Entry,
    run: impl FnOnce(
        &mut Context,
        &mut RunMain<'_>,
    ) -> std::io::Result<Result<(u8, i32), hirsel_rt_kernel::run_stop::EndReason>>,
) -> Result<u8, hirsel_rt_kernel::run_stop::EndReason> {
    // SAFETY: the driver pins configuration and the generated entry thunk.
    unsafe {
        hirsel_rt_kernel::outcome::init_from_env();
        #[cfg(feature = "charge-observation")]
        let sweep = (!hirsel_rt_kernel::run_stop::is_contained())
            .then(hirsel_rt_kernel::admission_sweep::Run::start)
            .flatten();
        #[cfg(feature = "charge-observation")]
        let fixed_keys = sweep.is_some();
        #[cfg(not(feature = "charge-observation"))]
        let fixed_keys = false;
        #[cfg(any(feature = "charge-observation", test))]
        let io_sweep = (!hirsel_rt_kernel::run_stop::is_contained())
            .then(hirsel_rt_kernel::io_sweep::Run::start)
            .flatten();
        #[cfg(any(feature = "charge-observation", test))]
        let fixed_keys = fixed_keys || io_sweep.is_some();
        #[cfg(feature = "testing")]
        let meter_output = std::env::var_os("HIRSEL_TEST_METER_OUT");
        #[cfg(feature = "testing")]
        let fixed_keys = fixed_keys || meter_output.is_some();
        let key = if fixed_keys {
            Ok([0; 16])
        } else {
            map_hash_key()
        };
        let key = match key {
            Ok(key) => key,
            Err(error) => {
                let message = format!("not started: map hash entropy: {error}");
                hirsel_rt_kernel::outcome::write_record(
                    &hirsel_rt_kernel::outcome::OutcomeRecord::NotStarted {
                        message: message.clone(),
                    },
                );
                diagnostic(config, format!("{message}\n").as_bytes());
                if let Some(close) = config.close_grants {
                    close(config.state);
                }
                return Ok(NOT_STARTED);
            }
        };
        let _pipe_policy = (!hirsel_rt_kernel::run_stop::is_contained()).then(PipePolicy::enter);
        #[cfg(feature = "prof")]
        let _worker_profile = hirsel_rt_kernel::prof::Worker::enter();
        let mut context =
            context::with_unit_heap(config.root_limit, hirsel_rt_kernel::map_keys(&key));
        #[cfg(feature = "testing")]
        if meter_output.is_some() {
            let inject = std::env::var("HIRSEL_TEST_METER_LIMIT")
                .ok()
                .map(|limit| limit.parse().expect("a test step limit"));
            context.step_observation = Some(hirsel_rt_kernel::steps::Observation::new(inject));
        }
        #[cfg(feature = "prof")]
        hirsel_rt_kernel::mem_prof::root(context.limit_record().addr(), context.available());
        context.executable_entry = true;
        context.run = config;
        #[cfg(feature = "charge-observation")]
        let _observation = hirsel_rt_kernel::peak::Run::start(&context);
        let mut files = host_file::Files::default();
        context.host_files = files.handle().into();
        if let Err(capacity) = causes::task_start(&mut context) {
            let message = format!(
                "not started: the root limit is below main's startup charge of {} bytes",
                capacity.requested
            );
            hirsel_rt_kernel::outcome::write_record(
                &hirsel_rt_kernel::outcome::OutcomeRecord::NotStarted {
                    message: message.clone(),
                },
            );
            diagnostic(config, format!("{message}\n").as_bytes());
            if let Some(close) = config.close_grants {
                close(config.state);
            }
            context.release();
            return Ok(NOT_STARTED);
        }
        let mut result = MainResult::default();
        let mut main = |context: &mut Context| {
            #[cfg(feature = "charge-observation")]
            hirsel_rt_kernel::peak::checkpoint(b"startup");
            let previous_fd = hirsel_rt_kernel::process::set_stop_fd(if config.stop_fd == 0 {
                2
            } else {
                config.stop_fd
            });
            let failed = hirsel_rt_kernel::tasks::host_input::enter_root(
                context,
                config,
                entry,
                &mut result,
            );
            match failed {
                Ok(failed) => Ok((failed, previous_fd)),
                Err(end) => {
                    hirsel_rt_kernel::process::set_stop_fd(previous_fd);
                    Err(end)
                }
            }
        };
        let (failed, previous_fd) = match run(&mut context, &mut main) {
            Ok(Ok(result)) => result,
            Ok(Err(end)) => {
                // On a contained end, release host resources (files/context)
                // without running Hirsel cleanup or diagnostics.
                // On standalone RunStop, caller invokes process::stop before
                // close_grants, matching FAIL-15.
                if hirsel_rt_kernel::run_stop::is_contained() {
                    drop(take_text(&mut result));
                    files.close_all(&mut context);
                    context.release();
                    if let Some(close) = config.close_grants {
                        close(config.state);
                    }
                } else {
                    context.release();
                }
                return Err(end);
            }
            Err(error) => {
                let message = format!("not started: foreign helpers: {error}");
                hirsel_rt_kernel::outcome::write_record(
                    &hirsel_rt_kernel::outcome::OutcomeRecord::NotStarted {
                        message: message.clone(),
                    },
                );
                diagnostic(config, format!("{message}\n").as_bytes());
                if let Some(close) = config.close_grants {
                    close(config.state);
                }
                context.release();
                return Ok(NOT_STARTED);
            }
        };
        #[cfg(feature = "charge-observation")]
        hirsel_rt_kernel::peak::checkpoint(b"main");
        hirsel_rt_kernel::process::set_stop_fd(previous_fd);
        let text = take_text(&mut result);
        let status = if failed != 0 {
            let host_sources = hirsel_rt_host::entry::host_sources(config);
            let mut records = Vec::new();
            for cell in context.causes.iter_cells() {
                let cause = cell.cause();
                let root_limit =
                    std::ptr::eq(cause, context.root_refusal).then_some(config.root_limit);
                records.push(hirsel_rt_host::abi_sites::cell_record(
                    cell,
                    host_sources,
                    root_limit,
                ));
                if !cell.site_owner().is_null() {
                    diagnostic(
                        config,
                        hirsel_rt_host::abi_sites::format_cell(cell, std::ptr::null()).as_bytes(),
                    );
                } else if let Some(describe) = config.describe {
                    let line = describe(config.state, cause);
                    (config.diagnostic)(config.state, line.data, line.len);
                } else {
                    diagnostic(
                        config,
                        hirsel_rt_host::abi_host::format_cause(cause).as_bytes(),
                    );
                }
                if let Some(limit) = root_limit {
                    let hint = format!(
                        " (root limit {limit} bytes, raise build.root_limit for builds or tests.root_limit for tests)"
                    );
                    diagnostic(config, hint.as_bytes());
                }
                diagnostic(config, b"\n");
            }
            hirsel_rt_kernel::outcome::write_record(
                &hirsel_rt_kernel::outcome::OutcomeRecord::CauseChain(records),
            );
            101
        } else {
            // PROG-3: `error: ` and the value, after its cleanup has ended.
            if result.kind == 1
                && let Some(text) = &text
            {
                hirsel_rt_kernel::outcome::write_record(
                    &hirsel_rt_kernel::outcome::OutcomeRecord::MainError {
                        message: String::from_utf8_lossy(text).into_owned(),
                    },
                );
                diagnostic(config, b"error: ");
                diagnostic(config, text);
                diagnostic(config, b"\n");
            }
            match result.kind {
                0 => 0,
                2 if (1..=100).contains(&result.exit) => result.exit,
                _ => 1,
            }
        };
        drop(text);
        #[cfg(feature = "charge-observation")]
        let sweep = sweep.map(|sweep| {
            let escaped = sweep.escaped(&context, failed);
            (
                sweep,
                escaped,
                files.owned_handles(),
                context.current.clone(),
            )
        });
        #[cfg(any(feature = "charge-observation", test))]
        let io_sweep =
            io_sweep.map(|sweep| (sweep, files.owned_handles(), context.current.clone()));
        files.close_all(&mut context);
        #[cfg(feature = "testing")]
        let meter =
            meter_output
                .zip(context.step_observation.as_ref())
                .map(|(path, observation)| {
                    (
                        path,
                        observation.report(context.steps),
                        context.current.clone(),
                    )
                });
        context.release();
        if let Some(close) = config.close_grants {
            close(config.state);
        }
        #[cfg(feature = "charge-observation")]
        if let Some((sweep, escaped, handles, funding)) = sweep
            && let Err(error) = sweep.finish(funding.available(), handles, escaped)
        {
            eprintln!("admission report: {error}");
        }
        #[cfg(any(feature = "charge-observation", test))]
        if let Some((sweep, handles, funding)) = io_sweep
            && let Err(error) = sweep.finish(funding.available(), handles)
        {
            eprintln!("I/O sweep report: {error}");
        }
        #[cfg(feature = "testing")]
        if let Some((path, (steps, refusal), funding)) = meter {
            let bytes = config.root_limit - funding.available();
            let site = refusal.map_or("null".to_string(), |site| site.to_string());
            std::fs::write(
                path,
                format!(r#"{{"steps":{steps},"used":{bytes},"refusal_site":{site}}}"#),
            )
            .expect("write test metering report");
        }
        Ok(status)
    }
}
unsafe fn diagnostic(config: &Config, bytes: &[u8]) {
    // SAFETY: borrowed bytes stay live through the host diagnostic callback.
    unsafe {
        (config.diagnostic)(config.state, bytes.as_ptr(), bytes.len());
    }
}
#[repr(C)]
pub struct ByteGrant {
    kind: u64,
    limit: u64,
}

/// Read the grant of the calling Unit or its innermost byte scope.
///
/// # Safety
/// The running Unit owns the context throughout the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_byte_grant(
    context: *const Context,
    current: u64,
) -> ByteGrant {
    let context = unsafe { &*context };
    let nested = current != 0 && (context.bound_depth != 0 || context.finalizing != 0);
    ByteGrant {
        kind: if nested {
            2
        } else {
            u64::from(!context.executable_entry)
        },
        limit: if current != 0 {
            context.current.capacity()
        } else {
            context.root_limit
        },
    }
}

/// # Safety
/// Args is the run's live configuration; the returned view stays pinned by it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_args_len(context: *const Context, args: u64) -> u64 {
    // SAFETY: the run owns immutable argument descriptors.
    unsafe { host_file::args(context, args).len() as u64 }
}
/// # Safety
/// Same as args_len. Index is user input and is checked before address arithmetic.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_args_get(
    context: *const Context,
    args: u64,
    index: u64,
) -> *const hirsel_rt_kernel::provider::Buffer {
    // SAFETY: the run pins the vector; only a checked index reads it.
    unsafe {
        host_file::args(context, args)
            .get(index as usize)
            .map_or(std::ptr::null(), |b| b as *const _)
    }
}

// Rust std's Unix startup ignores SIGPIPE so write returns EPIPE. Generated C
// entries do not run Rust startup. Hold that same policy while runs are active,
// then restore the embedding host's action after the last run. The counter
// permits concurrent independent runs.
struct PipeState {
    users: u64,
    previous: Option<libc::sigaction>,
}
static PIPE_STATE: std::sync::Mutex<PipeState> = std::sync::Mutex::new(PipeState {
    users: 0,
    previous: None,
});
struct PipePolicy;
impl PipePolicy {
    fn enter() -> Self {
        let mut state = PIPE_STATE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.users == 0 {
            // SAFETY: initialized actions, valid signal; kernel copies both structures.
            unsafe {
                let mut action: libc::sigaction = std::mem::zeroed();
                let mut previous: libc::sigaction = std::mem::zeroed();
                action.sa_sigaction = libc::SIG_IGN;
                libc::sigemptyset(&mut action.sa_mask);
                // sigpipe-no-rust-startup: installs the ignore that Rust startup would have.
                if libc::sigaction(libc::SIGPIPE, &action, &mut previous) != 0 {
                    stop(b"Signal");
                }
                state.previous = Some(previous);
            }
        }
        state.users = state
            .users
            .checked_add(1)
            .unwrap_or_else(|| stop(b"ActiveRuns"));
        Self
    }
}
impl Drop for PipePolicy {
    fn drop(&mut self) {
        let mut state = PIPE_STATE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.users -= 1;
        if state.users == 0 {
            // SAFETY: the final run restores exactly the host action saved at entry.
            unsafe {
                // sigpipe-no-rust-startup: restores the embedding host's saved action.
                libc::sigaction(
                    libc::SIGPIPE,
                    &state.previous.take().unwrap_or_else(|| stop(b"Signal")),
                    std::ptr::null_mut(),
                );
            }
        }
    }
}
