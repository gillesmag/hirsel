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

#[cfg(test)]
hirsel_guard::install!();
