hirsel_guard::install!();

mod format;
mod laws;
mod packages;

#[path = "../support/command.rs"]
mod command;

use command::{PackageLaw, capture, hirsel};
