macro_rules! addresses {
    ($($symbol:ident $class:ident $($authority:ident)?,)*) => {
        &[$(hirsel_core_rt::pack_rows::$symbol),*]
    };
}

#[forbid(unsafe_code)]
pub fn address(index: u32) -> Option<usize> {
    const ROWS: &[Option<*const ()>] = hirsel_core_ids::native_imports!(addresses);
    ROWS.get(index as usize)?.map(<*const ()>::addr)
}
