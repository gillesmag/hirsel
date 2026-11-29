//! Shared x86-64/AArch64 stack-switch mechanics, moved from hirsel-rt.
//! References: corosensei src/arch/{x86_64,aarch64}.rs and Boost.Context
//! jump_{x86_64_sysv,arm64_aapcs}_elf_gas.S. Scheduling is caller-owned.
#[cfg(test)]
hirsel_guard::install!();
pub mod sanitizer;
pub type Entry = unsafe extern "C" fn(*mut u8, *mut u8) -> !;
#[cfg(target_arch = "x86_64")]
pub fn initial_frame(entry: Entry, first: *mut u8, second: *mut u8) -> [u64; 8] {
    // From the stack pointer up: the control words fiber_switch restores (MXCSR's default
    // 0x1F80 and the x87 control word's 0x037F), r15, r14, r13, r12, rbx, rbp, the return
    // address. After the return the stack pointer is 16-aligned, as `fiber_start`'s call needs.
    [
        0x037F_u64 << 32 | 0x1F80,
        0,
        entry as usize as u64,
        second as u64,
        first as u64,
        0,
        0,
        fiber_start as *const () as usize as u64,
    ]
}

#[cfg(target_arch = "x86_64")]
macro_rules! x86_switch {
    ($name:ident, $update:literal) => {
        /// # Safety
        /// Save slot belongs to the active stack; target is a live suspended frame.
        #[unsafe(naked)]
        pub unsafe extern "C" fn $name(_save: *mut *mut u8, _to: *mut u8) {
            core::arch::naked_asm!(
                ".cfi_startproc",
                ".cfi_def_cfa rsp, 0",
                ".cfi_undefined rip",
                $update,
                "push rbp",
                "push rbx",
                "push r12",
                "push r13",
                "push r14",
                "push r15",
                "sub rsp, 8",
                "stmxcsr [rsp]",
                "fnstcw [rsp + 4]",
                "mov [rdi], rsp",
                "mov rsp, rsi",
                "ldmxcsr [rsp]",
                "fldcw [rsp + 4]",
                "add rsp, 8",
                "pop r15",
                "pop r14",
                "pop r13",
                "pop r12",
                "pop rbx",
                "pop rbp",
                "ret",
                ".cfi_endproc",
            )
        }
    };
}
#[cfg(target_arch = "x86_64")]
x86_switch!(switch, "");
/// Switch to a suspended frame saved by [`switch`], abandoning the current
/// stack without writing a save slot (safe after ASan destroys a dying fiber's
/// fake stack).
///
/// # Safety
/// `to` must point directly at a live frame saved by [`switch`].
#[cfg(target_arch = "x86_64")]
#[unsafe(naked)]
pub unsafe extern "C" fn switch_abandon(_to: *mut u8) -> ! {
    core::arch::naked_asm!(
        ".cfi_startproc",
        ".cfi_def_cfa rsp, 0",
        ".cfi_undefined rip",
        "mov rsp, rdi",
        "ldmxcsr [rsp]",
        "fldcw [rsp + 4]",
        "add rsp, 8",
        "pop r15",
        "pop r14",
        "pop r13",
        "pop r12",
        "pop rbx",
        "pop rbp",
        "ret",
        ".cfi_endproc",
    )
}
/// Resume a suspended host stack saved by [`switch`], abandoning the current
/// stack. Used by the signal handler's `ucontext` rewrite (EMB-3) to jump back
/// to the worker's host stack at the saved `switch` frame.
///
/// # Safety
/// `rsp` must point directly at a live frame saved by [`switch`].
#[cfg(target_arch = "x86_64")]
#[unsafe(naked)]
pub unsafe extern "C" fn resume_saved() -> ! {
    core::arch::naked_asm!(
        ".cfi_startproc",
        ".cfi_def_cfa rsp, 0",
        ".cfi_undefined rip",
        "cld",
        "ldmxcsr [rsp]",
        "fldcw [rsp + 4]",
        "add rsp, 8",
        "pop r15",
        "pop r14",
        "pop r13",
        "pop r12",
        "pop rbx",
        "pop rbp",
        "ret",
        ".cfi_endproc",
    )
}
#[cfg(target_arch = "x86_64")]
#[unsafe(naked)]
unsafe extern "C" fn fiber_start() {
    core::arch::naked_asm!(
        ".cfi_startproc",
        ".cfi_def_cfa rsp, 0",
        ".cfi_undefined rip",
        "mov rdi, r12",
        "mov rsi, r13",
        "call r14",
        "ud2",
        ".cfi_endproc",
    )
}

#[cfg(target_arch = "aarch64")]
pub fn initial_frame(entry: Entry, first: *mut u8, second: *mut u8) -> [u64; 22] {
    // From the stack pointer up: x19 .. x28, x29 (frame pointer), x30 (return address),
    // d8 .. d15, FPCR and padding. FPCR=0 selects nearest-even, gradual underflow
    // and masked exceptions. x19, x20 and x21 carry the arguments and the entry.
    let mut words = [0u64; 22];
    words[0] = first as u64;
    words[1] = second as u64;
    words[2] = entry as usize as u64;
    words[11] = fiber_start as *const () as usize as u64;
    words
}

/// # Safety
/// Save slot belongs to the active stack; target is a live suspended frame.
#[cfg(target_arch = "aarch64")]
#[unsafe(naked)]
pub unsafe extern "C" fn switch(_save: *mut *mut u8, _to: *mut u8) {
    core::arch::naked_asm!(
        ".cfi_startproc",
        ".cfi_def_cfa sp, 0",
        ".cfi_undefined x30",
        "sub sp, sp, #176",
        "stp x19, x20, [sp, #0]",
        "stp x21, x22, [sp, #16]",
        "stp x23, x24, [sp, #32]",
        "stp x25, x26, [sp, #48]",
        "stp x27, x28, [sp, #64]",
        "stp x29, x30, [sp, #80]",
        "stp d8, d9, [sp, #96]",
        "stp d10, d11, [sp, #112]",
        "stp d12, d13, [sp, #128]",
        "stp d14, d15, [sp, #144]",
        "mrs x2, fpcr",
        "str x2, [sp, #160]",
        "mov x2, sp",
        "str x2, [x0]",
        "mov sp, x1",
        "ldp x19, x20, [sp, #0]",
        "ldp x21, x22, [sp, #16]",
        "ldp x23, x24, [sp, #32]",
        "ldp x25, x26, [sp, #48]",
        "ldp x27, x28, [sp, #64]",
        "ldp x29, x30, [sp, #80]",
        "ldp d8, d9, [sp, #96]",
        "ldp d10, d11, [sp, #112]",
        "ldp d12, d13, [sp, #128]",
        "ldp d14, d15, [sp, #144]",
        "ldr x2, [sp, #160]",
        "msr fpcr, x2",
        "isb",
        "add sp, sp, #176",
        "ret",
        ".cfi_endproc",
    )
}

/// Switch to a suspended frame saved by [`switch`], abandoning the current
/// stack without writing a save slot.
///
/// # Safety
/// `to` must point directly at a live frame saved by [`switch`].
#[cfg(target_arch = "aarch64")]
#[unsafe(naked)]
pub unsafe extern "C" fn switch_abandon(_to: *mut u8) -> ! {
    core::arch::naked_asm!(
        ".cfi_startproc",
        ".cfi_def_cfa sp, 0",
        ".cfi_undefined x30",
        "mov sp, x0",
        "ldp x19, x20, [sp, #0]",
        "ldp x21, x22, [sp, #16]",
        "ldp x23, x24, [sp, #32]",
        "ldp x25, x26, [sp, #48]",
        "ldp x27, x28, [sp, #64]",
        "ldp x29, x30, [sp, #80]",
        "ldp d8, d9, [sp, #96]",
        "ldp d10, d11, [sp, #112]",
        "ldp d12, d13, [sp, #128]",
        "ldp d14, d15, [sp, #144]",
        "ldr x2, [sp, #160]",
        "msr fpcr, x2",
        "isb",
        "add sp, sp, #176",
        "ret",
        ".cfi_endproc",
    )
}

/// Resume a suspended host stack saved by [`switch`], abandoning the current
/// stack. Used by the signal handler's `ucontext` rewrite (EMB-3) to jump back
/// to the worker's host stack at the saved `switch` frame.
///
/// # Safety
/// `sp` must point directly at a live frame saved by [`switch`].
#[cfg(target_arch = "aarch64")]
#[unsafe(naked)]
pub unsafe extern "C" fn resume_saved() -> ! {
    core::arch::naked_asm!(
        ".cfi_startproc",
        ".cfi_def_cfa sp, 0",
        ".cfi_undefined x30",
        "ldp x19, x20, [sp, #0]",
        "ldp x21, x22, [sp, #16]",
        "ldp x23, x24, [sp, #32]",
        "ldp x25, x26, [sp, #48]",
        "ldp x27, x28, [sp, #64]",
        "ldp x29, x30, [sp, #80]",
        "ldp d8, d9, [sp, #96]",
        "ldp d10, d11, [sp, #112]",
        "ldp d12, d13, [sp, #128]",
        "ldp d14, d15, [sp, #144]",
        "ldr x2, [sp, #160]",
        "msr fpcr, x2",
        "isb",
        "add sp, sp, #176",
        "ret",
        ".cfi_endproc",
    )
}

#[cfg(target_arch = "aarch64")]
#[unsafe(naked)]
unsafe extern "C" fn fiber_start() {
    core::arch::naked_asm!(
        ".cfi_startproc",
        ".cfi_def_cfa sp, 0",
        ".cfi_undefined x30",
        "mov x0, x19",
        "mov x1, x20",
        "blr x21",
        "brk #0",
        ".cfi_endproc",
    )
}

/// One client request: `VALGRIND_DO_CLIENT_REQUEST_EXPR(default, code, a1, a2, a3, a4, 0)`.
#[inline(always)]
pub fn valgrind_request(default: u64, code: u64, [a1, a2, a3, a4]: [usize; 4]) -> u64 {
    #[cfg(target_arch = "x86_64")]
    {
        let args: [u64; 6] = [code, a1 as u64, a2 as u64, a3 as u64, a4 as u64, 0];
        let mut result = default;
        // SAFETY: the rotations total 128 bits, so they leave rdi as it was, and
        // `xchg rbx, rbx` changes nothing: natively the sequence only reads `args`. Valgrind
        // recognises it and answers the request in rdx.
        unsafe {
            std::arch::asm!(
                "rol rdi, 3",
                "rol rdi, 13",
                "rol rdi, 61",
                "rol rdi, 51",
                "xchg rbx, rbx",
                inout("rdx") result,
                in("rax") args.as_ptr(),
                options(nostack),
            );
        }
        result
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        let _ = (code, a1, a2, a3, a4);
        default
    }
}

/// Describe a live fiber stack to Valgrind. Native execution returns zero.
pub fn stack_register(start: *const u8, end: *const u8) -> u64 {
    valgrind_request(0, 0x1501, [start.addr(), end.addr(), 0, 0])
}
/// Forget the stack after its final suspension.
pub fn stack_deregister(id: u64) {
    valgrind_request(0, 0x1502, [id as usize, 0, 0, 0]);
}
