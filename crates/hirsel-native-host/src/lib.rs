//! Composition root for the native archive. Only a granted Loader entry references
//! the pool resolver. Other executables link just their required runtime members.
use hirsel_rt_kernel::process::View;
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

// Compile the shared PACK join against this archive's kernel, not against
// the launcher Pack crate's recording runtime.
#[path = "../../hirsel-pack/src/pools.rs"]
mod pools;
use pools::pool;
#[path = "../../hirsel-pack/src/runtime.rs"]
mod runtime;
mod slab_host;

macro_rules! allowed {
    ($symbol:ident $class:ident) => {
        match hirsel_mod::Class::$class {
            hirsel_mod::Class::Pure | hirsel_mod::Class::Metered | hirsel_mod::Class::Task => {
                hirsel_core_rt::pack_rows::$symbol
            }
            _ => None,
        }
    };
}
macro_rules! addresses {
    ($($symbol:ident $class:ident $($authority:ident)?,)*) => { &[$(allowed!($symbol $class)),*] };
}
#[forbid(unsafe_code)]
fn address(index: u32) -> Option<usize> {
    const ROWS: &[Option<*const ()>] = hirsel_core_ids::native_imports!(addresses);
    ROWS.get(index as usize)?.map(<*const ()>::addr)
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
