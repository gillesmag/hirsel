//! Package source acquisition, resolution, and registry verification.
#![cfg_attr(not(test), deny(clippy::disallowed_methods))]
#![cfg_attr(test, allow(clippy::disallowed_methods))]

macro_rules! eprintln {
    () => {
        ::hirsel_guard::output::write(true, format_args!("\n"))
    };
    ($($arg:tt)*) => {
        ::hirsel_guard::output::write(true, format_args!("{}\n", format_args!($($arg)*)))
    };
}

use hirsel_pkg::{
    fs, installed, origin, package_content, package_dir, package_docs, package_files,
    package_manifest, package_workspace,
};

pub mod package_git;
pub mod package_lock;
pub mod package_resolve;
pub mod package_sources;
pub mod registry;
pub mod registry_fetch;
pub mod registry_route;
pub mod registry_select;
pub mod registry_verify;

#[cfg(test)]
mod package_docs_laws;

#[cfg(test)]
hirsel_guard::install!();
