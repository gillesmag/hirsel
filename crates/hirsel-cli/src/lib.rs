//! Installed Hirsel commands and their resident, editor and dev servers.
#![cfg_attr(not(test), deny(clippy::disallowed_methods))]
#![cfg_attr(test, allow(clippy::disallowed_methods))]

#[macro_use]
extern crate hirsel_cli_output;

mod cache_cli;
pub mod call;
pub mod cli_tools;
mod coverage;
mod data_check;
mod definition_path;
pub mod docs;
pub(crate) mod eval;
mod front_cli;
mod host;
pub use hirsel_cli_launcher::{describe, incident, owner_publications};
pub(crate) use hirsel_cli_launcher::{
    fleet_dev, launch_settings, launcher, operator, secret_cli, sizing, tape_cli, toolchain,
};
pub(crate) use hirsel_cli_operator::operator_cli;
mod inspect;
mod link_only;
mod lsp;
mod prof_command;
mod release_manifest;
pub mod request;
mod resident;
pub mod sdk_command;
mod test_output;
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
pub use launcher::pack_host::run_worker as serve_packed_places;
#[doc(hidden)]
pub use launcher::pack_host::{parse_retired_code_bytes, run_packed_prepare};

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
use hirsel_cli_launcher::sealed_store;
#[cfg(test)]
mod front_laws;
