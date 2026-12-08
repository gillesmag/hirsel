//! Native leaves for the restricted crypto kernel. Both native emitters call
//! these symbols across an object boundary. The register output is opaque to
//! LLVM even when building the runtime itself with LTO.

#[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
#[unsafe(no_mangle)]
#[inline(never)]
pub extern "C" fn hirsel_core_ct_barrier(mut value: u64) -> u64 {
    // SAFETY: the empty instruction sequence leaves its tied register unchanged.
    unsafe {
        core::arch::asm!("/* {0} */", inout(reg) value, options(nomem, nostack, preserves_flags))
    }
    value
}
