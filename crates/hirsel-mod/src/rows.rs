//! The closed runtime row table (PACK-2). A row's identifier is its index here.
//! The table is part of the runtime ABI digest: any edit makes a new ABI.

macro_rules! table {
    (@private Runner) => { true };
    (@private) => { false };
    ($($symbol:ident $class:ident $($authority:ident)?,)*) => {
        /// Every runtime symbol loaded code may import, sorted by symbol.
        pub const ROWS: &[(&str, $crate::Class)] =
            &[$((stringify!($symbol), $crate::Class::$class)),*];
        const RUNNER_ONLY: &[bool] = &[$(table!(@private $($authority)?)),*];
    };
}
hirsel_core_ids::native_imports!(table);

/// Whether this import requires launcher authority to install a serving image.
pub fn private_runner_row(row: u32) -> bool {
    RUNNER_ONLY.get(row as usize).copied().unwrap_or(false)
}
