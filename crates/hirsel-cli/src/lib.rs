#![cfg_attr(not(test), deny(clippy::disallowed_methods))]
#![cfg_attr(test, allow(clippy::disallowed_methods))]

#[macro_use]
extern crate hirsel_cli_output;

pub mod app_bundle;
pub mod app_dev;
mod cache_cli;
pub mod call;
pub mod cli_tools;
mod coverage;
mod data_check;
mod definition_path;
mod discovery_http;
pub mod docs;
pub(crate) mod eval;
#[cfg(hirsel_fault_laws)]
pub fn arm_faults(args: &mut Vec<String>) -> std::io::Result<()> {
    hirsel_test_platform::fault::arm_test_fixture(args)?;
    hirsel_launch::resolver::arm(args)?;
    hirsel_pkg::fs::arm_lock_faults(args)?;
    hirsel_cli_launcher::fault::arm_dev(args)
}
mod front_cli;
mod host;
mod info;
mod search;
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
pub use launcher::pack_host::run_worker as serve_packed_places;
pub use launcher::pack_host::{inspect_admitted_place, inspect_packed_place};
#[doc(hidden)]
pub use launcher::pack_host::{parse_retired_code_bytes, run_packed_prepare};

pub const WAKE_PHASES_FLAG: &str = hirsel_rt_kernel::wake_phases::FLAG;

pub fn enable_wake_phases_from_env() {
    hirsel_rt_kernel::wake_phases::enable_from_env();
}

pub fn enable_wake_phases() {
    hirsel_rt_kernel::wake_phases::enable(None);
}
#[cfg(test)]
use hirsel_cli_launcher::sealed_store;
#[cfg(test)]
mod front_laws;
