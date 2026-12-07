//! Shared presentation for finite Hirsel CLI commands.
// A request's prints go where `hirsel_guard::output` sends them: to the
// process's streams, or into a workspace member's capture. These shadow
// `std`'s macros in every module below.
#[macro_export]
macro_rules! print {
    ($($arg:tt)*) => {
        $crate::write(false, format_args!($($arg)*))
    };
}
#[macro_export]
macro_rules! println {
    () => {
        $crate::write(false, format_args!("\n"))
    };
    ($($arg:tt)*) => {
        $crate::write(false, format_args!("{}\n", format_args!($($arg)*)))
    };
}
#[macro_export]
macro_rules! eprint {
    ($($arg:tt)*) => {
        $crate::write(true, format_args!($($arg)*))
    };
}
#[macro_export]
macro_rules! eprintln {
    () => {
        $crate::write(true, format_args!("\n"))
    };
    ($($arg:tt)*) => {
        $crate::write(true, format_args!("{}\n", format_args!($($arg)*)))
    };
}

pub use hirsel_guard::output::write;

mod finite;
pub use finite::*;

pub mod definition_path;
pub mod input;
