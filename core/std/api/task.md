# Task

[API overview](../API.md). [Operations and contracts](../task.hirsel).

`task.cancel_join` requests cancellation and consumes the handle to join the
child. A child that already finished successfully returns `Ok(r)`. A child
that ends with `Cancelled` or `Failed` returns its full cause chain, including
any causes added during cleanup. The join is a cancellation point for the caller.

`task.causes_text(causes)` renders a cause chain's primary cause as one line, for a
program that joins a failed or cancelled task and reports why. `Fail(m)` reads
`Fail: m`; `Capacity(c)` reads `Capacity: requested R, available A`, with `R` and
`A` the refused charge's `requested` and `available` in decimal; every other kind
reads its name: `Overflow`, `Bounds`, `Division`, `Unwrap`, `Cancelled`,
`OutOfTime`, `Stack`. Causes added during cleanup are not rendered.
