//! Where each runtime row is in this host image (PACK-2 imports, kind 0).

macro_rules! addresses {
    ($($symbol:ident $class:ident $($authority:ident)?,)*) => {
        &[$(hirsel_core_rt::pack_rows::$symbol),*]
    };
}

/// The address of row `index` in this image, or `None` when the image lacks it.
#[forbid(unsafe_code)]
pub fn address(index: u32) -> Option<usize> {
    const ROWS: &[Option<*const ()>] = hirsel_core_ids::native_imports!(addresses);
    ROWS.get(index as usize)?.map(<*const ()>::addr)
}
