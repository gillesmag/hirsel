//! The compiler's on-disk content store and pack format.

#[cfg(test)]
hirsel_guard::install!();

use hirsel_meter as meter;

mod bounded;
mod store;
pub use store::*;
