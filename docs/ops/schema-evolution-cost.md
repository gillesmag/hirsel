# Schema evolution cost

What an evolution that rewrites a table costs before and at its cut. An `evolve`, a `seed` target or a `compact` rewrites every row of its table once. The hosted deploy does that in the prepare child while OLD serves. A standalone install does it inside the install, so all of it is downtime. These numbers are what the plan's printed estimate uses. They are a report, not a gate.

## Measured

Taken on 2026-12-01 on bazelbox-02 (AMD EPYC 7401P, 48 threads, NVMe), with the Kiln executor drained and load1 below 1. The table is `u64 -> u64` with one `Many` index on the value, in a Directory store. The hirsel that compiled the probe was built with `buck2 build --target-platforms //tools/buck2:release //:hirsel-cli-bin-hirsel '//:hirsel-core-rt-archives[x86_64]'`, and the probe with `hirsel build --release --backend llvm`. Each cell ran once.

Hosted prepared path, 1M rows (seconds):

| Preparation | Child build | Child writes PREPARED | OLD validates | Import | Keep cut | 20k-row final round | Cutover |
| --- | --- | --- | --- | --- | --- | --- | --- |
| Identity hop, rows and `Many` index rebuilt | 1.94 (516k rows/s) | 3.39 | 8.38 | 0.31 | 0.73 | refused as `Drift` | |
| `Many` and `Unique` added, rows kept (two entries a row) | 2.70 | 3.44 | 8.10 | 0.30 | 0.70 | 1.92 | 1.27 |
| `Many` added, rows kept (one entry a row) | 1.45 | 1.64 | 4.00 | 0.15 | 0.52 | 1.89 | 0.82 |

- **A hop's table range costs about twice an index range** to write and validate. The rows and their index entries are both shipped.
- **The hop's final round is not measured.** A preparation that ships rows refuses catch-up with `Drift` until the prepared path re-runs dirty rows (schema evolution slice R5). The two-entry row is the nearest measured round. Its 1.92 s splits as catch-up 0.90, validate 0.15 and apply 0.87, and it scales with the round's rows, not the table's.
- **Standalone install, 1M rows:** 3.50 s of downtime from close to durable. That is 0.44 s to open and 3.05 s to evolve, rebuild the `Many` index and seal. The first checkpoint after it takes 0.88 s.
- **10M rows: not measured.** On bazelbox-02 the executor drain took 16 min, which leaves no room for a 10M cell inside a 20-min drained window. The earlier hosted report for 10M rows with one `Many` index (index range only) is a child build of 11.0–14.9 s, a PREPARED write of 9.3–12.1 s, a validate of 28.0–33.7 s, a keep cut of 1.0–1.5 s and a 20k-row final-round pause of 2.84 s, measured on a loaded shared host.
- **Production table sizes: not recorded.** No Place records its per-table row counts.

## Estimating

- **Hosted deploy:** preparation grows by about 2 s of child build and 12 s of PREPARED write and validate per million rows rewritten. OLD keeps serving throughout. The write pause depends on the last round's rows.
- **Standalone install:** about 3.5 s of downtime per million rows rewritten, with one index. Each further index adds its build.
