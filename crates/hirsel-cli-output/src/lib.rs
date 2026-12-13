// Shadow std's print macros so request output routes through `hirsel_guard::output`.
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
