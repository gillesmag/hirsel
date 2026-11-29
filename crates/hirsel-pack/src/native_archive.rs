//! Composition root for the native archive. Only a granted Loader entry references
//! the pool resolver. Other executables link just their required runtime members.
use hirsel_core_rt as _;
use hirsel_rt_kernel::process::View;
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

mod pools;
use pools::pool;
mod row_address;
mod runtime;

macro_rules! allowed {
    ($symbol:ident Pure) => {
        row_address::address!($symbol)
    };
    ($symbol:ident Metered) => {
        row_address::address!($symbol)
    };
    ($symbol:ident Task) => {
        row_address::address!($symbol)
    };
    ($symbol:ident $class:ident) => {
        None
    };
}
macro_rules! addresses {
    ($($symbol:ident $class:ident $($authority:ident)?,)*) => { vec![$(allowed!($symbol $class)),*] };
}
fn address(index: u32) -> Option<usize> {
    static ROWS: OnceLock<Vec<Option<usize>>> = OnceLock::new();
    ROWS.get_or_init(|| hirsel_mod::rows!(addresses))
        .get(index as usize)
        .copied()
        .flatten()
}

/// Resolve a named zero-capability pool for a native entry.
///
/// # Safety
/// The linker supplies a view into the executable's immutable pool name table.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_pack_open_pool(name: View) -> u64 {
    static POOLS: OnceLock<Mutex<HashMap<Vec<u8>, u64>>> = OnceLock::new();
    // SAFETY: the generated entry pins the name for the call.
    let name = unsafe { std::slice::from_raw_parts(name.data, name.len) };
    let mut pools = POOLS.get_or_init(Mutex::default).lock().unwrap();
    if let Some(handle) = pools.get(name) {
        return *handle;
    }
    let installed = hirsel_compiler::Caps::HOST.output_bytes;
    let config = pools::config(
        address,
        0,
        hirsel_mod::Mask::PURE,
        installed as usize,
        installed,
        hirsel_compiler::DEFAULT_RETIRED_BYTES,
    );
    let Ok(loader) = pools::start(config) else {
        return 0;
    };
    let handle = pools::loader_handle(loader).expect("registered pool must have a Loader handle");
    pools.insert(name.to_vec(), handle);
    handle
}
