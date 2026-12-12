//! Package edits, audits, vendor operations, and registry publication for the Hirsel CLI.

#[macro_use]
extern crate hirsel_cli_output;

#[cfg(test)]
hirsel_guard::install!();

pub mod assets;
pub mod package_add;
pub mod package_audit;
pub mod package_update;
pub mod progress;
pub mod receipt;
pub mod registry_publish;
pub mod revision;
pub mod toolchain;
pub mod vendor;

#[cfg(any(test, feature = "publication-fixtures"))]
#[cfg_attr(not(test), allow(dead_code, unused_imports))]
pub mod registry_laws;

#[cfg(test)]
mod native {
    mod tests;
}
