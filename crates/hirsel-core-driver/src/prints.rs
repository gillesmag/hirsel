//! A request's prints go where `hirsel_guard::output` sends them: to the
//! process's streams, waiting while one is full, or into a workspace member's
//! capture. The crate root declares this module first, so these shadow `std`'s
//! macros in every module after it.
macro_rules! eprint {
    ($($arg:tt)*) => {
        ::hirsel_guard::output::write(true, format_args!($($arg)*))
    };
}
macro_rules! eprintln {
    () => {
        ::hirsel_guard::output::write(true, format_args!("\n"))
    };
    ($($arg:tt)*) => {
        ::hirsel_guard::output::write(true, format_args!("{}\n", format_args!($($arg)*)))
    };
}
macro_rules! println {
    () => {
        ::hirsel_guard::output::write(false, format_args!("\n"))
    };
    ($($arg:tt)*) => {
        ::hirsel_guard::output::write(false, format_args!("{}\n", format_args!($($arg)*)))
    };
}
