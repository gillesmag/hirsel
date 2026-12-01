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

// `row` binary-searches the table, so a misplaced symbol hides the rows after it.
const _: () = {
    let mut i = 1;
    while i < ROWS.len() {
        assert!(
            precedes(ROWS[i - 1].0, ROWS[i].0),
            "ROWS must be strictly sorted by symbol"
        );
        i += 1;
    }
};

/// Whether `a` sorts strictly before `b` bytewise.
const fn precedes(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    let mut i = 0;
    while i < a.len() && i < b.len() {
        if a[i] != b[i] {
            return a[i] < b[i];
        }
        i += 1;
    }
    a.len() < b.len()
}

/// Whether this import requires launcher authority to install a serving image.
pub fn private_runner_row(row: u32) -> bool {
    RUNNER_ONLY.get(row as usize).copied().unwrap_or(false)
}
