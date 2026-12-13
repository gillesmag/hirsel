pub mod comparison;
mod corpus;
mod discovery;
mod index;
mod resolve;
pub use corpus::*;
pub use discovery::*;
pub use index::*;
pub use resolve::*;
#[cfg(test)]
hirsel_guard::install!();
#[cfg(test)]
mod discovery_tests;
#[cfg(test)]
mod tests;
