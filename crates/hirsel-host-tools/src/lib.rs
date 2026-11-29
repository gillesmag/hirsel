//! Host filesystem, process and descriptor operations.
mod host;
pub use host::*;

#[cfg(test)]
hirsel_guard::install!();
