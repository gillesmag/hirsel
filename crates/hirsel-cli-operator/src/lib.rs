//! Operator-side commands for deployment, decisions, observation, and recovery.
#![cfg_attr(not(test), deny(clippy::disallowed_methods))]
#![cfg_attr(test, allow(clippy::disallowed_methods))]

#[macro_use]
extern crate hirsel_cli_output;

use hirsel_cli_launcher::{
    dev_client, launch_settings, launcher, operator, sizing, tape_cli, toolchain,
};

pub mod operator_cli;

#[cfg(test)]
hirsel_guard::install!();
#[cfg(test)]
use hirsel_test_platform::openat2_required;
