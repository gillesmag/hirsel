#![cfg_attr(not(test), deny(clippy::disallowed_methods))]
#![cfg_attr(test, allow(clippy::disallowed_methods))]

#[macro_use]
extern crate hirsel_cli_output;

mod child_env;
pub use child_env::compiler_command;
pub mod describe;
pub mod dev_client;
pub mod dev_telemetry;
pub mod fd_message;
pub mod fleet_dev;
pub mod host;
pub mod incident;
pub mod launch_settings;
pub mod launcher;
pub mod native_kit;
pub mod operator;
pub mod operator_cli;
pub mod owner_publications;
pub mod sealed_store;
pub mod secret_cli;
pub mod sizing;
pub mod tape_cli;
pub mod toolchain;

#[cfg(test)]
hirsel_guard::install!();
#[cfg(test)]
use hirsel_test_platform::openat2_required;
#[cfg(hirsel_fault_laws)]
pub mod fault;
#[cfg(test)]
mod native_kit_direct_laws;
#[cfg(test)]
mod native_kit_laws;
#[cfg(test)]
mod native_kit_shell_laws;
#[cfg(test)]
mod sealed_laws;
