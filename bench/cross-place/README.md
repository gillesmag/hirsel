# Cross-Place calls

The nightly board runs two workloads on Directory and on a Fleet Bucket with a
host journal stream. The worker launcher hosts two Places in one PackHost,
each with a distinct Store ID. The caller opens ordinary Wire through the
launcher's loopback Front. The Bucket uses a private loopback S3 fixture.
The Place recipes use Cranelift from the release toolchain to reduce cold
assembly time before each measured window.

- `cross-place/read-only` measures a warm unrecovered transaction that reads a
  u64 cell. The probe checks the returned value and the stable callee version.
- `cross-place/recovered-write` measures `steps.deliver` from its entry until
  the durable result returns. The call writes the next u64 value through a
  recovered Wire entry. The probe checks the two caller commits, the one
  callee commit and the final cell value. Trigger scheduling and settlement
  are outside the timed interval.

The receipt keeps the caller's start and fold intervals and the callee Wire
interval, which includes the callee's durability fence. The read-only median
is the warm transport control. Subtracting it from the write median estimates
the extra durable path, including the callee's mutation work. The probe keeps
per-call timestamps in addition to the p50 and p99 metrics.

Build the pinned kit with `root//bench/perf-canary:board-cross-place` on
`//tools/buck2:release`. For a private local integration smoke, run
`python3 bench/cross-place/cross_place_bench.py smoke KIT OUTPUT`. It runs
two warmup and three measured calls per workload and backing. A Bucket smoke
also checks the journal batch count after the workload. The smoke needs local
loopback sockets, OpenSSL and a disk-backed temporary directory.

The rows follow the same A/A admission and A/B receipt rules as the existing
nightly workloads. The first HEAD with the new kit uses the existing rebase
path if the previous baseline lacks that kit.
