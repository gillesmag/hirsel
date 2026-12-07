//! The distribution links this Rust main and its runtime with the checked
//! Store adapter and its layout. The compiler has no dependency on this link.
#![no_main]

use hirsel_code_admission::publication::layout::Layout;
mod host;
mod receiver;
use hirsel_rt_kernel::Context;
use std::ffi::{CStr, c_char};

hirsel_guard::install!();

unsafe extern "C" {
    static hirsel_store_retain_layout: Layout;
    fn hirsel_store_retain_adapter(
        context: *mut Context,
        result: *mut u8,
        dir: u64,
        clock: u64,
        random: u64,
        tasks: u64,
        room: u64,
        create: bool,
        publication: *const u8,
    ) -> u8;
}

/// # Safety
/// The OS supplies the process argument array and inherited fd.
#[unsafe(no_mangle)]
unsafe extern "C" fn main(argc: i32, argv: *const *const c_char) -> i32 {
    // SAFETY: the OS pins argc argument strings through the process entry.
    let args = unsafe { std::slice::from_raw_parts(argv, argc as usize) };
    let Ok(args) = args
        .iter()
        .skip(1)
        .map(|&arg| {
            // SAFETY: each entry points to a live NUL-terminated string.
            unsafe { CStr::from_ptr(arg) }.to_str()
        })
        .collect::<Result<Vec<_>, _>>()
    else {
        return 64;
    };
    // SAFETY: installation linked both values from the same checked adapter.
    // Ignore SIGPIPE so loss of the acknowledgement exits with a distinct code.
    unsafe {
        // sigpipe-no-rust-startup: this C `main` skips Rust startup, which would ignore SIGPIPE.
        libc::signal(libc::SIGPIPE, libc::SIG_IGN);
        receiver::run(
            &args,
            hirsel_store_retain_adapter,
            &hirsel_store_retain_layout,
        )
    }
}
