//! Package capture, resolution, registry verification and transport.
pub mod exec_binding;
pub mod fs;
pub mod grant;
pub mod installed;
pub mod origin;
pub mod package_content;
pub mod package_dir;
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
pub mod user_config;

#[cfg(test)]
hirsel_guard::install!();
