# Store and Runner performance producers

`tools/perf-sr [--submit-command CMD] REQUEST.json` runs one booked shard
and sends each row as soon as its oracle completes. The request carries the
dispatcher's `sha`, `ticket`, `host`, `measurement_cpu`, `affinity`,
`reserved_cpus`, `artifacts`, `calibration`, `evidence_output` and
`evidence_dir`. The latter is relative to the controller artifact root or
an allowlisted HTTPS URL. The producer needs these suite-specific inputs.

- `contracts` maps full row IDs to the claimed catalog's contract digests.
- `measurements` lists `{row, engine, assets}` records. Each `assets` object
  names the prepared `commit`, the immutable `pins` and the suite inputs
  below. For shipped files, use an `assets.files` mapping from role to
  `{target, path}`. Resolve each path through the dispatched artifact
  and record its target digest alongside the evidence. Paths are relative
  to the worker's kit directory unless the request supplies `kit_root`.

## Prepared inputs

- **Store.** Use `core/tools/store_bench.py --prepare --only-language hirsel`
  or `core/tools/store_disk_bench.py --prepare` with the release compiler
  and shipping runtime from `core/tools/measurement_artifacts.py`. Each
  arm supplies its `image`, baked `grant` directory, `profile`, `backend`
  and `runtime_archive_profile`. Include the binary digest under
  `pins.image`, along with toolchain and runtime provenance. Book the
  host class with the suffix `-memory`, `-tmpfs` or `-disk` and pass the
  corresponding `storage` under `store_storage`, along with `filesystem`
  and `sync` for journal and disk runs. Memory rows use `store/r1/dev`
  and `store/r1/release` (and R2/R3 where booked). Journal rows use
  `store/<phase>/<profile>/i<index>`. The real-disk row is
  `store/r4/release/fsync`. Mount the same grant on the target. Reserve an
  i9 P-core on bazelbox-03/04 for R1 and an admitted Boat disk for fsync.
- **Checkbox.** Prepare the Hirsel server and protocol wants with
  `python3 bench/awfy/checkbox_perf.py ARTIFACTS.json OUT`. Use the paired
  `wire-reference` and `wire-load` binaries from the same pinned wire build.
  Each arm names its `image`, shared `loader` and shared `wants`, whose
  digests are `pins.image`, `pins.client` and `pins.sdk`. The request's
  `checkbox_protocol` records the common `client` and `sdk` digests.
  Assign one CPU each to the host's `server` and `client` roles. Use
  `checkbox/converge/c64`, `checkbox/memory-subscribed/c64` and
  `checkbox/memory-unsubscribed/c64`. Order arms by window and alternate
  which engine goes first. RSS uses the seeded-idle and held-session
  snapshots of the same server process.
- **Metal.** Supply the short transfer runner's `result` JSON and
  `reopen` verification log. A `place-cpu` row also reads the `cpu_window`
  cgroup sidecar. The runner records a `window` object with its unique
  `acquisition_id`, actual `host`, `cell`, `window` kind, `warmup`,
  `seconds`, `started_at`, `measured_at`, `interference` verdict and
  `durability` mode. Use `durable-before-client-ack` for the qualified
  mode. Row IDs are `metal/<cell>/place-cpu` or `metal/<cell>/tps`.
  Use independent, non-overlapping acquisitions for the two metrics.

## Delivery

The producer writes immutable event files under `evidence_output/events`.
On Boat it passes each file to `$HIRSEL_PERF_EMIT`. Off Boat it calls
`tools/perf-board submit`, or the restricted receiver in `--submit-command`,
with the file contents on stdin. The finish lists the emitted IDs, including
documents whose acknowledgements are still outstanding. Retry delivery with
the same files.
