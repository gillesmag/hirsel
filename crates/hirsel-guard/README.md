# hirsel-guard

The memory guard every hirsel binary and test harness installs, so no run can
exhaust the host however it is invoked.

Allowed dependencies: libc. Any crate may depend on it; it depends on no
workspace crate.

- `hirsel_guard::install!()` at a binary's or harness's root (`#[cfg(test)]` in a
  library's `lib.rs`) makes `Guarded` the global allocator; `install!(Counting)`
  wraps a test's own unit-struct allocator. `tools/buck2/sync.py` refuses a binary,
  example or test root that does not install it, directly or in a `#[path]` module.
- The first allocation, before `main`, sets the soft `RLIMIT_DATA` to
  `HIRSEL_MEMORY_LIMIT`: positive decimal bytes or a count of binary `K`, `M`, `G`
  or `T` (`4G`, `512M`), the syntax systemd's `MemoryMax` and `tools/capped` read;
  default 4 GiB. A malformed value exits 2 before any work. The limit never rises
  above one the process inherited, and child processes, native executables
  included, inherit it. The hard limit stays as inherited: `sanitized(command)`
  lifts the soft limit in that child alone, for an executable built with
  AddressSanitizer, which maps terabytes of shadow address space at startup that
  any data limit refuses. The run's cgroup or pool reservation still bounds it.
- An allocation the limit refuses ends the process at once: `hirsel: memory limit
  4G reached (HIRSEL_MEMORY_LIMIT); allocating N more bytes failed with a resident
  peak of RM. ...` on stderr, exit status 71 (`EXIT_STATUS`). The resident peak
  (`VmHWM`) tells growth apart from reservations the data limit also counts. The report is built on the stack and written with
  `write(2)`; nothing allocates after the failure. `spawn_failed(stack, error)` ends
  the same way when a thread's stack would not fit beside the process's `VmData`
  (pthread reports that as `EAGAIN`), and otherwise panics with the error.
- The data limit counts private writable mappings: heap, anonymous `mmap`, thread
  stacks and reservations such as `Vec::with_capacity`, but neither file mappings
  nor `PROT_NONE` ranges. An address-space limit would also count the shared
  libraries and the arenas glibc reserves without touching.
- `jobs()` returns the number of CPUs available to the process, capped at
  `HIRSEL_JOBS` when set. A malformed or zero value exits 2. On a pool's thread it
  returns that thread's share: the starting thread's `jobs()` split evenly
  between the pool's threads, at least one each, so a pool started inside a
  pool's task does not take every CPU again.
- `in_order(tasks, run)` runs `run` over `tasks` on up to `jobs()` threads, each
  on the main thread's 8 MiB stack, and returns the results in task order, or the
  first failure in task order, as one thread would. `in_order_on(Pool { threads,
  stack }, ..)` sets the width and each thread's stack itself (`JOB_STACK` is
  the 8 MiB one).
- `output::capture(run)` runs `run` with the thread's prints held and returns
  them, its standard output and standard error apart, with `run`'s result or its
  panic. The pool threads it starts print into the same capture. A crate whose
  prints belong to a request shadows `print!`, `println!`, `eprint!` and
  `eprintln!` at its root with macros over `output::write`, which prints into the
  thread's capture, or to the process's streams when there is none.
  `hirsel build --workspace` captures each member's request this way.

Under Buck2 the test rule (`tools/buck2/defs.bzl`) sets `HIRSEL_MEMORY_LIMIT` to
the run's grant, twice the binary's measured `memory_kb` (the pool kills a run past
that), and the launcher applies it with `ulimit -d` before the harness starts.
Raising a cap means re-measuring the request (`tools/buck2/test_sizes_from_usage.py`),
never an ad hoc variable. Locally, `tools/capped` passes its cap through.
