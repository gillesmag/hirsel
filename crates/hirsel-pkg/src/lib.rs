//! Package capture, resolution, registry verification and transport.
#![cfg_attr(not(test), deny(clippy::disallowed_methods))]
#![cfg_attr(test, allow(clippy::disallowed_methods))]

// A request's prints go where `hirsel_guard::output` sends them: to the
// process's streams, or into a workspace member's capture. These shadow
// `std`'s macros in every module below.
macro_rules! eprintln {
    () => {
        ::hirsel_guard::output::write(true, format_args!("\n"))
    };
    ($($arg:tt)*) => {
        ::hirsel_guard::output::write(true, format_args!("{}\n", format_args!($($arg)*)))
    };
}

pub mod exec_binding;
pub mod fs;
pub mod grant;
pub mod installed;
pub mod origin;
pub mod package_content;
pub mod package_dir;
pub mod package_docs;
pub mod package_files;
pub mod package_git;
pub mod package_lock;
pub mod package_manifest;
pub mod package_resolve;
pub mod package_store;
pub mod package_workspace;
pub mod publication_closure;
pub mod read_source;
pub mod registry_fetch;
pub mod registry_route;
pub mod registry_select;
pub mod registry_verify;

#[cfg(test)]
hirsel_guard::install!();
