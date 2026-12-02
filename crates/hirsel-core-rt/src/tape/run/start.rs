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
    if units {
        // SAFETY: the caller pins the configuration for the launch.
        let config = unsafe { &*input };
        let w = hirsel_rt_kernel::units::resolve_workers(config.workers, 0);
        let input = Pinned(input);
        hirsel_rt_kernel::units::launch(1, w, config.root_limit, config.stderr_fd, &move || {
            let (Root(run), Pinned(input)) = (root, &input);
            run(*input)
        })
    } else {
        run(input)
    }
}

/// Attach before the tape starts its unit pool. On replay there is no OsProcess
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
