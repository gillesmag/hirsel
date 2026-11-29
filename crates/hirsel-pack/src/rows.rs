//! Where each runtime row is in this host image (PACK-2 imports, kind 0).

/// Resolve the rows present in this host. A module that imports an absent row is refused.
use crate::row_address::address;

macro_rules! addresses {
    ($($symbol:ident $class:ident $($authority:ident)?,)*) => {
        &[$(address!($symbol)),*]
    };
}

/// The address of row `index` in this image, or `None` when the image lacks it.
pub fn address(index: u32) -> Option<usize> {
    // The runtime is linked for its rows alone here, so name it.
    use hirsel_core_rt as _;
    const ROWS: &[Option<*const u8>] = hirsel_core_ids::native_imports!(addresses);
    ROWS.get(index as usize)?.map(|pointer| pointer.addr())
}
