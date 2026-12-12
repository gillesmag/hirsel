# Saved profile PCs

- `llvm-inline.debug` is the detached DWARF from the LLVM profile fixture
  in the 2026-11-28 profiling audit. The inline ranges at `0xe8460` and
  `0xe8504` have empty names and refer to `hot` and `cold` abstract DIEs.
- `libc-ifunc.elf` is an x86-64 test image with a zero-filled executable
  section, the saved glibc build ID, and a GNU debuglink. Its detached file
  keeps only the original build ID and the two local text symbols from
  glibc build `8cebda42d140fc2b09639f8b13a5d5f2e617ef09`. The executable
  section contains no glibc code. The saved paired capture sampled
  `0x18891d` in `__memcmp_avx2_movbe` and `0x189024` in
  `__memmove_avx_unaligned_erms`, which aliases `__memcpy_avx_unaligned_erms`.
- `iplt.elf` is an x86-64 static PIE linked with LLD. The call at `0x12c0`
  enters the GOT jump at `0x12e0`. The GOT relocation names the `pick` IFUNC
  resolver. To regenerate, assemble the following input with `cc -c iplt.s`
  and link with `ld.lld -static -pie --build-id --entry=_start -o iplt.elf iplt.o`.

  ```asm
  .text
  .globl _start
  .type _start,@function
  _start:
      call pick
      mov %eax,%edi
      mov $60,%eax
      syscall
  .size _start,.-_start
  .type pick,@gnu_indirect_function
  pick:
      lea run(%rip),%rax
      ret
  .size pick,.-pick
  .type run,@function
  run:
      xor %eax,%eax
      ret
  .size run,.-run
  .section .note.GNU-stack,"",@progbits
  ```

- `plt.elf` is an x86-64 LLD PIE with a `memmove` jump-slot relocation.
  The jump at `0x13d0` preserves the return address `0x13b1` at RSP.
  `_start` has an explicit CFI root. Assemble with `cc -c plt.s` and link with
  `ld.lld -pie -z now --build-id --dynamic-linker=/lib64/ld-linux-x86-64.so.2 --entry=_start -o plt.elf plt.o /usr/lib/x86_64-linux-gnu/libc.so.6`.

  ```asm
  .text
  .globl _start
  .type _start,@function
  _start:
      .cfi_startproc
      .cfi_undefined %rip
      call memmove@PLT
      ud2
      .cfi_endproc
  .size _start,.-_start
  .section .note.GNU-stack,"",@progbits
  ```

- `split-frames.elf` is a stripped x86-64 image. The guest at `0x40007f`
  has PC-relative unwind records in `.eh_frame.hirsel`. Its caller in
  `.eh_frame` marks the stack root. Regenerate with GNU binutils.

  ```bash
  as --64 -o host.o - <<'EOF'
  .text
  .globl _start
  _start:
      .cfi_startproc
      .cfi_undefined %rip
      call guest
      ud2
      .cfi_endproc
  EOF
  as --64 -o guest.o - <<'EOF'
  .section .text.hirsel,"ax"
  .globl guest
  guest:
      .cfi_startproc
      sub $24, %rsp
      .cfi_adjust_cfa_offset 24
      nop
      add $24, %rsp
      .cfi_adjust_cfa_offset -24
      ret
      .cfi_endproc
  EOF
  objcopy --rename-section .eh_frame=.eh_frame.hirsel guest.o
  ld -n -s --unique=.eh_frame.hirsel --unique=.text.hirsel -o split-frames.elf host.o guest.o
  ```

- `host-guest.elf` is a stripped x86-64 ELF and `host-guest.debug` is its
  GNU build-ID-matched sidecar. The two functions are fixture code with distinct
  source names. The host PC `0x401000` maps to `fixture-host.c:7` and the guest
  PC `0x401010` maps to `fixture-guest.hirsel:13`. To regenerate, compile the
  following input as `profile-fixture.c` with
  `clang -g -O0 -fdebug-compilation-dir=/fixture -nostdlib -no-pie -Wl,--build-id=sha1,-e,fixture_host`.
  Split the result with `objcopy --only-keep-debug` and
  `objcopy --strip-all --remove-section=.comment`.

  ```c
  #line 7 "fixture-host.c"
  int fixture_host(void) { return 11; }
  #line 13 "fixture-guest.hirsel"
  int fixture_guest(void) { return 31; }
  ```

- `worker.elf` and `worker.stripped.elf` exercise Rust inline DWARF in the
  native debug output. At `0x2012c0`, the worker's `pause` is inside
  `idle_search`, inlined into `worker_launch`. Build the following `worker.rs`
  with `rustc` 1.99.0 for x86-64 Linux.

  ```rust
  #![no_std]
  #![no_main]

  #[inline(always)]
  fn idle_search(mut count: u64) -> u64 {
      while count > 1 {
          core::hint::spin_loop();
          count -= 1;
      }
      count
  }

  #[unsafe(no_mangle)]
  #[inline(never)]
  pub fn worker_launch(count: u64) -> u64 {
      idle_search(count) + 1
  }

  #[unsafe(no_mangle)]
  extern "C" fn _start() -> ! {
      core::hint::black_box(worker_launch(core::hint::black_box(2)));
      loop { core::hint::spin_loop(); }
  }

  #[panic_handler]
  fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
      loop { core::hint::spin_loop(); }
  }
  ```

  ```bash
  rustc --edition 2024 -C opt-level=3 -C debuginfo=line-tables-only \
    -C lto=fat -C codegen-units=1 -C panic=abort -C link-arg=-nostartfiles \
    -C link-arg=-no-pie --remap-path-prefix "$PWD=/fixture/crates/hirsel-rt-kernel/src" \
    worker.rs -o worker.elf
  objcopy --strip-all --remove-section=.comment worker.elf worker.stripped.elf
  ```
