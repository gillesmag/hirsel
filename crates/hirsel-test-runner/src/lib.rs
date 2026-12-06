//! Plan, execute and record checked Hirsel tests.
#![cfg_attr(not(test), deny(clippy::disallowed_methods))]
#![cfg_attr(test, allow(clippy::disallowed_methods))]

// A request's prints go where `hirsel_guard::output` sends them: to the
// process's streams, waiting while one is full, or into a workspace member's
// capture. These shadow `std`'s macros in every module below.
macro_rules! print {
    ($($arg:tt)*) => {
        ::hirsel_guard::output::write(false, format_args!($($arg)*))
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
macro_rules! eprintln {
    () => {
        ::hirsel_guard::output::write(true, format_args!("\n"))
    };
    ($($arg:tt)*) => {
        ::hirsel_guard::output::write(true, format_args!("{}\n", format_args!($($arg)*)))
    };
}

pub mod coverage;
pub mod property_corpus;
pub mod refusal_cases;
mod source_hash;
pub mod test_run;

#[cfg(test)]
hirsel_guard::install!();
