//! OS startup for a native run that reaches foreign code.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]
use super::{
    Config, Entry, OsConfig, View, input_views, io, launch_options, native_metadata,
    report_startup, run_sourced_with_options,
};

unsafe extern "Rust" {
    fn hirsel_rt_process_run_foreign(
        config: &Config,
        entry: Entry,
        state: &hirsel_rt_kernel::foreign::Run,
    ) -> u8;
}

/// The sourced OS entry for a foreign-reaching program.
///
/// # Safety
/// As hirsel_core_os_run_with_sources. The checked reach determines whether
/// any of its foreign calls, releases included, require helpers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_os_run_foreign_with_sources(
    input: *const OsConfig,
    parameter_names: *const View,
    sources: *const hirsel_rt_kernel::abi_sites::SourceTable,
    entry: hirsel_rt_kernel::process::Entry,
    waits: bool,
) -> u8 {
    // SAFETY: the caller pins configuration and sources for the OS entry.
    unsafe { run_os_foreign::<false>(&*input, parameter_names, sources, entry, waits) }
}

/// The sourced OS entry for a program that reaches foreign code and can spawn
/// a helper unit.
///
/// # Safety
/// As hirsel_core_os_run_foreign_with_sources.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_os_run_foreign_with_units(
    input: *const OsConfig,
    parameter_names: *const View,
    sources: *const hirsel_rt_kernel::abi_sites::SourceTable,
    entry: hirsel_rt_kernel::process::Entry,
    waits: bool,
) -> u8 {
    // SAFETY: the caller pins configuration and sources for the OS entry.
    unsafe { run_os_foreign::<true>(&*input, parameter_names, sources, entry, waits) }
}

unsafe fn run_os_foreign<const UNITS: bool>(
    input: &OsConfig,
    names: *const View,
    sources: *const hirsel_rt_kernel::abi_sites::SourceTable,
    entry: Entry,
    waits: bool,
) -> u8 {
    #[cfg(feature = "prof")]
    let _profile = hirsel_rt_kernel::prof::Run::start();
    use hirsel_rt_kernel::{foreign, process, units};
    // SAFETY: the OS entry supplies the declared extent of each table.
    unsafe {
        let options = match launch_options::parse::<false>(input_views(input), input) {
            Ok(options) => options,
            Err(error) => {
                report_startup(error, input.stderr_fd, names);
                return process::NOT_STARTED;
            }
        };
        let pins = if input.foreign_pins_len == 0 {
            &[]
        } else {
            std::slice::from_raw_parts(input.foreign_pins, input.foreign_pins_len)
        };
        let plan = match foreign::Plan::new(waits, pins, options.foreign) {
            Ok(plan) => plan,
            Err(error) => return foreign_refused(input.stderr_fd, error),
        };
        let pooled = UNITS || plan.claims_initial();
        struct Tables<'a>(
            &'a OsConfig,
            *const View,
            *const hirsel_rt_kernel::abi_sites::SourceTable,
        );
        // SAFETY: the executable pins immutable tables until all workers are joined.
        unsafe impl Sync for Tables<'_> {}
        let tables = Tables(input, names, sources);
        let run = |state: &foreign::Run| {
            let &Tables(input, names, sources) = std::convert::identity(&tables);
            run_sourced_with_options(
                input,
                names,
                sources,
                entry,
                native_metadata,
                |_| Ok(options.clone()),
                |config, entry| hirsel_rt_process_run_foreign(config, entry, state),
            )
        };
        if pooled {
            units::launch::launch_foreign(
                input.workers,
                input.root_limit,
                input.stderr_fd,
                &plan,
                run,
            )
        } else {
            match plan.start() {
                Ok(state) => run(&state),
                Err(error) => foreign_refused(input.stderr_fd, error),
            }
        }
    }
}

fn foreign_refused(stderr_fd: i32, error: io::Error) -> u8 {
    use hirsel_rt_kernel::process;
    process::diagnostic(
        stderr_fd,
        format!("not started: foreign helpers: {error}\n").as_bytes(),
    );
    process::NOT_STARTED
}
