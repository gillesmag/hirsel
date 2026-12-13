//! No `hirsel_guard` (its data limit would be inherited by children) and no
//! std `main` (which ignores `SIGPIPE`).
#![no_main]

// The host adapters reach the runtime through its link contracts.
extern crate hirsel_core_rt as _;

#[unsafe(no_mangle)]
extern "C" fn main(_argc: i32, _argv: *const *const u8) -> i32 {
    hirsel_rt_host::host::exec_helper_main()
}
