//! Installed Hirsel commands and their resident, editor and dev servers.
#![cfg_attr(not(test), deny(clippy::disallowed_methods))]
#![cfg_attr(test, allow(clippy::disallowed_methods))]

// A request's prints go where `hirsel_guard::output` sends them: to the
// process's streams, or into a workspace member's capture. These shadow
// `std`'s macros in every module below.
macro_rules! print {
    ($($arg:tt)*) => {
        ::hirsel_guard::output::write(false, format_args!($($arg)*))
    };
}
macro_rules! println {
    () => {
        ::hirsel_guard::output::write(false, format_args!("\n"))
    };
    ($($arg:tt)*) => {
        ::hirsel_guard::output::write(false, format_args!("{}\n", format_args!($($arg)*)))
    };
}
macro_rules! eprint {
    ($($arg:tt)*) => {
        ::hirsel_guard::output::write(true, format_args!($($arg)*))
    };
}
macro_rules! eprintln {
    () => {
        ::hirsel_guard::output::write(true, format_args!("\n"))
    };
    ($($arg:tt)*) => {
        ::hirsel_guard::output::write(true, format_args!("{}\n", format_args!($($arg)*)))
    };
}

mod cache_cli;
pub mod call;
mod child_env;
pub mod cli_tools;
mod coverage;
mod data_check;
mod definition_path;
pub mod describe;
pub mod docs;
pub(crate) mod eval;
mod fleet_dev;
mod front_cli;
mod host;
pub mod incident;
mod inspect;
mod launch_settings;
mod launcher;
mod link_only;
mod lsp;
mod operator;
mod operator_cli;
pub mod owner_publications;
mod package_add;
mod package_audit;
mod package_update;
mod prof_command;
#[cfg(test)]
mod registry_laws;
mod registry_publish;
mod release_manifest;
pub mod request;
mod resident;
mod revision;
pub mod sdk_command;
mod sealed_store;
mod secret_cli;
mod sizing;
mod tape_cli;
mod test_output;
mod toolchain;
mod vendor;
mod verdict_cli;

#[cfg(test)]
hirsel_guard::install!();

#[cfg(test)]
mod native {
    pub(crate) mod tests;
}

#[cfg(test)]
use hirsel_test_platform::openat2_required;

#[doc(hidden)]
pub use launcher::pack_host::WorkspaceSettings as PackWorkspace;
/// Enter the serving worker on the order stream installed by its launcher.
pub use launcher::pack_host::inspect_packed_place;
#[doc(hidden)]
pub use launcher::pack_host::run_packed_prepare;
pub use launcher::pack_host::run_worker as serve_packed_places;

/// Opt-in wake-phase flag spelling shared with `hirsel-pack-host`.
pub const WAKE_PHASES_FLAG: &str = hirsel_rt_kernel::wake_phases::FLAG;

/// Enable opt-in wake-phase instrumentation from `HIRSEL_WAKE_PHASES`.
pub fn enable_wake_phases_from_env() {
    hirsel_rt_kernel::wake_phases::enable_from_env();
}

/// Enable opt-in wake-phase instrumentation from the CLI flag.
pub fn enable_wake_phases() {
    hirsel_rt_kernel::wake_phases::enable(None);
}
#[cfg(test)]
mod front_laws;
#[cfg(test)]
mod sealed_laws;
