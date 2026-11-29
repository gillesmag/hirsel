//! Where each runtime row is in this host image (PACK-2 imports, kind 0).

use std::sync::OnceLock;

/// Resolve the rows present in this host. A module that imports an absent row is refused.
use crate::row_address::address;

macro_rules! addresses {
    ($($symbol:ident $class:ident $($authority:ident)?,)*) => {
        vec![$(address!($symbol)),*]
    };
}

/// The address of row `index` in this image, or `None` when the image lacks it.
pub fn address(index: u32) -> Option<usize> {
    static ROWS: OnceLock<Vec<Option<usize>>> = OnceLock::new();
    // The runtime is linked for its rows alone here, so name it.
    use hirsel_core_rt as _;
    ROWS.get_or_init(|| hirsel_mod::rows!(addresses))
        .get(index as usize)
        .copied()
        .flatten()
}
