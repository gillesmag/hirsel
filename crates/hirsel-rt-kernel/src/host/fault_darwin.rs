/// Fault signals raised by touching an inaccessible stack page on Darwin/iOS.
pub(crate) const FAULT_SIGNALS: [libc::c_int; 2] = [libc::SIGSEGV, libc::SIGBUS];

/// The highest signal number the kernel keeps in a `sigaction` mask (`_NSIG - 1`).
pub(crate) const MAX_SIGNAL: libc::c_int = 31;

/// The other signals a fault or a trap in loaded code raises (PACK-9).
pub(crate) const CODE_SIGNALS: [libc::c_int; 3] = [libc::SIGILL, libc::SIGTRAP, libc::SIGFPE];

/// The address of the instruction that raised a signal, from a Darwin `ucontext_t`.
///
/// # Safety
/// `context` is the live `ucontext_t` passed by the kernel.
pub(crate) unsafe fn fault_pc(_signal: libc::c_int, context: *mut libc::c_void) -> Option<usize> {
    if context.is_null() {
        return None;
    }
    #[cfg(target_arch = "aarch64")]
    // SAFETY: Darwin aarch64 ucontext_t / mcontext64 layout.
    unsafe {
        let uc = &*context.cast::<libc::ucontext_t>();
        if uc.uc_mcontext.is_null() {
            return None;
        }
        Some((*uc.uc_mcontext).__ss.__pc as usize)
    }
    #[cfg(not(target_arch = "aarch64"))]
    None
}

/// Distinguish synchronous kernel faults from software-raised signals on Darwin.
pub(crate) fn is_hardware_fault(signal: libc::c_int, info: *const libc::siginfo_t) -> bool {
    if info.is_null() {
        return false;
    }
    // Darwin `<sys/signal.h>`: SEGV_NOOP=0, SEGV_MAPERR=1, SEGV_ACCERR=2;
    // BUS_NOOP=0, BUS_ADRALN=1, BUS_ADRERR=2, BUS_OBJERR=3.
    const SEGV_MAPERR: libc::c_int = 1;
    const SEGV_ACCERR: libc::c_int = 2;
    const BUS_ADRALN: libc::c_int = 1;
    const BUS_ADRERR: libc::c_int = 2;
    const BUS_OBJERR: libc::c_int = 3;
    // SAFETY: kernel delivers a live siginfo_t under SA_SIGINFO.
    let code = unsafe { (*info).si_code };
    match signal {
        libc::SIGSEGV => matches!(code, SEGV_MAPERR | SEGV_ACCERR),
        libc::SIGBUS => matches!(code, BUS_ADRALN | BUS_ADRERR | BUS_OBJERR),
        // The kernel gives each of these a positive code; a raised one has zero.
        libc::SIGILL | libc::SIGTRAP | libc::SIGFPE => code > 0,
        _ => false,
    }
}

/// Rewrite Darwin `ucontext_t` to resume at `(resume_sp, resume_pc)`.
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
    #[cfg(target_arch = "aarch64")]
    // SAFETY: Darwin aarch64 ucontext_t / mcontext64 layout.
    unsafe {
        let uc = &mut *context.cast::<libc::ucontext_t>();
        if uc.uc_mcontext.is_null() {
            return false;
        }
        (*uc.uc_mcontext).__ss.__sp = resume_sp as u64;
        (*uc.uc_mcontext).__ss.__pc = resume_pc as u64;
        true
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        let _ = resume_pc;
        false
    }
}
