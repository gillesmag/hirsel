/// Fault signals raised by touching an inaccessible stack page on Linux.
pub(crate) const FAULT_SIGNALS: [libc::c_int; 1] = [libc::SIGSEGV];

/// The highest signal number the kernel keeps in a `sigaction` mask (`_NSIG - 1`).
pub(crate) const MAX_SIGNAL: libc::c_int = 64;

/// The other signals a fault or a trap in loaded code raises (PACK-9).
pub(crate) const CODE_SIGNALS: [libc::c_int; 4] =
    [libc::SIGILL, libc::SIGTRAP, libc::SIGBUS, libc::SIGFPE];

/// The address of the instruction that raised `signal`, from a Linux `ucontext_t`.
///
/// # Safety
/// `context` is the live `ucontext_t` passed by the kernel.
pub(crate) unsafe fn fault_pc(signal: libc::c_int, context: *mut libc::c_void) -> Option<usize> {
    if context.is_null() {
        return None;
    }
    #[cfg(target_arch = "x86_64")]
    // SAFETY: Linux x86_64 ucontext_t layout.
    unsafe {
        let uc = &*context.cast::<libc::ucontext_t>();
        let pc = uc.uc_mcontext.gregs[libc::REG_RIP as usize] as usize;
        // A breakpoint trap reports the address after its one byte.
        Some(pc.wrapping_sub(usize::from(signal == libc::SIGTRAP)))
    }
    #[cfg(target_arch = "aarch64")]
    // SAFETY: Linux aarch64 ucontext_t layout.
    unsafe {
        let uc = &*context.cast::<libc::ucontext_t>();
        let _ = signal;
        Some(uc.uc_mcontext.pc as usize)
    }
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    {
        let _ = signal;
        None
    }
}

/// Distinguish synchronous kernel faults (`si_code > 0`) from software-raised
/// signals (`si_code <= 0`: `SI_USER`, `SI_QUEUE`, `SI_TKILL`) on Linux.
pub(crate) fn is_hardware_fault(_signal: libc::c_int, info: *const libc::siginfo_t) -> bool {
    if info.is_null() {
        return false;
    }
    // SAFETY: kernel delivers a live siginfo_t under SA_SIGINFO.
    unsafe { (*info).si_code > 0 }
}

/// Rewrite Linux `ucontext_t` to resume at `(resume_sp, resume_pc)`.
///
/// # Safety
/// `context` is the live `ucontext_t` passed by the kernel, and `resume_sp`
/// points at a live frame saved by `hirsel_stack::switch`.
pub(crate) unsafe fn rewrite_ucontext(
    context: *mut libc::c_void,
    resume_sp: usize,
    resume_pc: usize,
) -> bool {
    if context.is_null() || resume_sp == 0 {
        return false;
    }
    #[cfg(target_arch = "x86_64")]
    // SAFETY: Linux x86_64 ucontext_t layout.
    unsafe {
        let uc = &mut *context.cast::<libc::ucontext_t>();
        uc.uc_mcontext.gregs[libc::REG_RSP as usize] = resume_sp as libc::greg_t;
        uc.uc_mcontext.gregs[libc::REG_RIP as usize] = resume_pc as libc::greg_t;
        true
    }
    #[cfg(target_arch = "aarch64")]
    // SAFETY: Linux aarch64 ucontext_t layout.
    unsafe {
        let uc = &mut *context.cast::<libc::ucontext_t>();
        uc.uc_mcontext.sp = resume_sp as u64;
        uc.uc_mcontext.pc = resume_pc as u64;
        true
    }
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    {
        let _ = resume_pc;
        false
    }
}
