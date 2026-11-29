//! Package capture, manifests and archives.
pub mod exec_binding;
pub mod fs;
pub mod grant;
pub mod installed;
pub mod origin;
pub mod package_content;
pub mod package_dir;
pub mod package_files;
pub mod package_manifest;
pub mod package_workspace;
pub mod publication_closure;
pub mod read_source;
pub mod user_config;

pub mod package_git;

pub mod package_store;

pub mod registry_fetch;

pub mod registry_route;

pub mod registry_select;

pub mod registry_verify;

#[cfg(test)]
hirsel_guard::install!();
