//! Linked for each Linux host as the distribution compiler is, then checked by
//! tools/toolchain-dist/link-probe. Spawning a child pulls in what std's
//! process support imports from glibc, such as its weak pidfd functions.
use std::process::{Command, ExitCode};

// An ADRP at page offset 0xff8 followed by two loads, the last based on the
// ADRP's register, is the Cortex-A53 erratum 843419 sequence. Its target lies
// past ADR range, so a link with --fix-cortex-a53-843419 must route it through
// a veneer, as it does somewhere in a compiler-sized binary. The code is
// referenced, never run.
#[cfg(target_arch = "aarch64")]
std::arch::global_asm!(
    ".pushsection .text.hirsel_e843419_site,\"ax\",%progbits",
    ".balign 4096",
    ".globl hirsel_e843419_site",
    ".type hirsel_e843419_site,%function",
    "hirsel_e843419_site:",
    ".skip 0xff8",
    "adrp x0, hirsel_e843419_far",
    "ldr x1, [x1]",
    "ldr x0, [x0, :lo12:hirsel_e843419_far]",
    "ret",
    ".size hirsel_e843419_site, . - hirsel_e843419_site",
    ".popsection",
    ".pushsection .bss.hirsel_e843419_far,\"aw\",%nobits",
    ".balign 8",
    ".skip 0x400000",
    "hirsel_e843419_far:",
    ".skip 8",
    ".popsection",
);

#[cfg(target_arch = "aarch64")]
unsafe extern "C" {
    fn hirsel_e843419_site();
}

fn main() -> ExitCode {
    #[cfg(target_arch = "aarch64")]
    std::hint::black_box(hirsel_e843419_site as *const ());
    match Command::new("true").status() {
        Ok(status) if status.success() => ExitCode::SUCCESS,
        _ => ExitCode::FAILURE,
    }
}
