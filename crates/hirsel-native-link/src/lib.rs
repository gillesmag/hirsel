//! Object linking for the native compiler.
pub mod link_closure;
pub mod module_link;
pub mod native_debug;

#[cfg(test)]
hirsel_guard::install!();
