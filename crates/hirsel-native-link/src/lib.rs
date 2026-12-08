//! Object linking for the native compiler.
mod input;
pub use input::input_definitions;
pub mod executable;
pub mod incremental_link;
pub mod link_closure;
pub mod macho_input;
pub mod module_link;
pub mod native_debug;

#[cfg(test)]
hirsel_guard::install!();

pub mod link_identity;
