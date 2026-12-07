# hirsel-rt-reactor

Owns host readiness, native polling and UDP transport. The launcher uses a
readiness selector; the runtime uses pollers and their per-turn budgets. Both
use the same platform seam (epoll/io_uring on Linux, kqueue on Apple hosts).

`hirsel-core-net` owns the shared UDP values, grant rules and validation. It does
not depend on this crate. Consumers that only read grants and wire data do not
compile the native reactor through it.
