//! Where a recording or replay starts: the operator's pinned replay
//! arguments, and the unit pool for programs that reach `task.spawn_unit`.
use super::*;

/// `--hirsel-replay-recording MODE PATH [UNIT]`: the replay the operator CLI
/// starts on a pinned image, with the one unit `--unit` names.
pub(super) fn pinned_replay(input: &OsConfig) -> Option<(Vec<u8>, u64, Option<Vec<u8>>)> {
    if !matches!(input.args_len, 3 | 4) {
        return None;
    }
    // SAFETY: the native launcher pins exactly args_len View records at entry.
    let args = unsafe { std::slice::from_raw_parts(input.args, input.args_len) };
    let command = unsafe { hirsel_rt_host::tls::view_bytes(&args[0]) };
    if command != b"--hirsel-replay-recording" {
        return None;
    }
    let mode = match unsafe { hirsel_rt_host::tls::view_bytes(&args[1]) } {
        b"same" => PINNED_REPLAY,
        b"diagnose" => 2,
        _ => return None,
    };
    let path = unsafe { hirsel_rt_host::tls::view_bytes(&args[2]) }.to_vec();
    let unit = args
        .get(3)
        .map(|unit| unsafe { hirsel_rt_host::tls::view_bytes(unit) }.to_vec());
    Some((path, mode, unit))
}

/// A recording or replay of a program that spawns units runs its root on
/// the unit pool (`build.workers`, or `max(1, C - P)` when omitted), as its
/// ordinary run does, and its helpers run on the pool beside it.
/// # Safety
/// `input` is pinned for the run.
pub(super) unsafe fn on_pool(
    units: bool,
    live: bool,
    input: *const OsConfig,
    run: &dyn Fn(*const OsConfig) -> u8,
) -> u8 {
    struct Root<'a>(&'a dyn Fn(*const OsConfig) -> u8);
    // SAFETY: only the root unit calls it, once, and the launch joins every
    // worker before returning; its operands are pinned startup tables.
    unsafe impl Sync for Root<'_> {}
    let root = &Root(run);
    struct Pinned(*const OsConfig);
    // SAFETY: the caller pins the configuration for the launch.
    unsafe impl Sync for Pinned {}
    // SAFETY: the caller pins the configuration for the launch.
    let config = unsafe { &*input };
    let dedicated = if live {
        config.dedicated_config()
    } else {
        Default::default()
    };
    if units || dedicated.cores != 0 {
        let input = Pinned(input);
        config.launch_units(dedicated, &move || {
            let (Root(run), Pinned(input)) = (root, &input);
            run(*input)
        })
    } else {
        run(input)
    }
}

/// Start the unit pool alongside the native foreign helper pool/lanes for a
/// live recording run that spawns opaque native-reaching helper units.
/// # Safety
/// `input` and its `foreign_pins` slice remain pinned for the run.
pub(super) unsafe fn on_pool_foreign(
    input: *const OsConfig,
    waits: bool,
    run: &dyn Fn(*const OsConfig, &hirsel_rt_kernel::foreign::Run) -> u8,
) -> u8 {
    struct Root<'a>(&'a dyn Fn(*const OsConfig, &hirsel_rt_kernel::foreign::Run) -> u8);
    // SAFETY: only the root unit calls it, once, and the launch joins every
    // worker before returning; its operands are pinned startup tables.
    unsafe impl Sync for Root<'_> {}
    let root = &Root(run);
    struct Pinned(*const OsConfig);
    // SAFETY: the caller pins the configuration for the launch.
    unsafe impl Sync for Pinned {}
    // SAFETY: the caller pins the configuration and its foreign pin table.
    let config = unsafe { &*input };
    let pins = if config.foreign_pins_len == 0 {
        &[]
    } else {
        // SAFETY: `foreign_pins` is pinned for `foreign_pins_len` bytes.
        unsafe { std::slice::from_raw_parts(config.foreign_pins, config.foreign_pins_len) }
    };
    let settings = hirsel_core_ids::foreign_settings::ForeignSettings::default();
    let plan = match hirsel_rt_kernel::foreign::Plan::new(waits, pins, settings) {
        Ok(plan) => plan,
        Err(error) => {
            let msg = format!("not started: foreign helpers: {error}\n");
            hirsel_rt_kernel::process::diagnostic(config.stderr_fd, msg.as_bytes());
            return NOT_STARTED;
        }
    };
    let input = Pinned(input);
    let mut dedicated = config.dedicated_config();
    let placement = match config.core_placement(&mut dedicated) {
        Ok(plan) => plan,
        Err(status) => return status,
    };
    hirsel_rt_kernel::units::launch::launch_foreign(
        config.workers,
        dedicated,
        placement,
        config.root_limit,
        config.stderr_fd,
        &plan,
        move |state| {
            let (Root(run), Pinned(input)) = (root, &input);
            run(*input, state)
        },
    )
}

/// Attach before the tape starts its unit pool so startup is still single-threaded
/// to map the inherited sink.
///
/// # Safety
/// Process startup is still single-threaded.
pub(super) unsafe fn telemetry() -> bool {
    // SAFETY: the caller has not started the unit pool or recorder.
    if let Err(error) = unsafe { hirsel_rt_kernel::telemetry::bootstrap() } {
        eprintln!("hirsel: {error}");
        return false;
    }
    hirsel_rt_kernel::telemetry::acknowledge_recording_writer();
    true
}

/// Startup entry for a recording build (`hirsel build --set build.recording=true` / `hirsel run --record`).
/// Reads and removes `HIRSEL_RECORD` before any grant snapshot is taken.
/// With HIRSEL_RECORD unset, forward to the ordinary runtime entry.
/// # Safety
/// The generated config, names, source tables, entry, 32-byte revision and
/// 32-byte build digest stay pinned for the call. Identity is a NUL-terminated native string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_os_run_recording(
    input: *const OsConfig,
    names: *const View,
    sources: *const SourceTable,
    entry: Entry,
    identity: *const libc::c_char,
    revision: *const [u8; 32],
    build: *const [u8; 32],
) -> u8 {
    // SAFETY: the caller pins every startup operand for the call.
    unsafe {
        run_recording::<false>(
            input, names, sources, entry, identity, revision, build, false,
        )
    }
}

/// Recording entry for a program whose ordinary run can spawn helper units.
/// `descriptors` is the link's descriptor index and `spawns` its spawn table
/// ([`identities`]).
///
/// # Safety
/// As hirsel_core_os_run_recording; `descriptors` and `spawns` are pinned for
/// the process.
#[allow(clippy::too_many_arguments)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_os_run_recording_with_units(
    input: *const OsConfig,
    names: *const View,
    sources: *const SourceTable,
    entry: Entry,
    identity: *const libc::c_char,
    revision: *const [u8; 32],
    build: *const [u8; 32],
    descriptors: *const u64,
    spawns: *const u64,
    foreign_waits: bool,
) -> u8 {
    // SAFETY: the caller pins every startup operand for the call.
    unsafe {
        identities::install(descriptors);
        identities::install_spawns(spawns);
        run_recording::<true>(
            input,
            names,
            sources,
            entry,
            identity,
            revision,
            build,
            foreign_waits,
        )
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn run_recording<const UNITS: bool>(
    input: *const OsConfig,
    names: *const View,
    sources: *const SourceTable,
    entry: Entry,
    identity: *const libc::c_char,
    revision: *const [u8; 32],
    build: *const [u8; 32],
    foreign_waits: bool,
) -> u8 {
    let launch = |input| {
        // SAFETY: the entry pins these operands for the entire recording.
        unsafe {
            super::run_recording_config::<UNITS>(
                input,
                names,
                sources,
                entry,
                identity,
                revision,
                build,
                foreign_waits,
            )
        }
    };
    #[cfg(all(hirsel_fault_laws, feature = "testing"))]
    // SAFETY: the launcher pins the configuration and entry operands through startup.
    if let Some(status) =
        unsafe { entry::fixture::start(input, names, sources, entry, UNITS, launch) }
    {
        return status;
    }
    launch(input)
}
