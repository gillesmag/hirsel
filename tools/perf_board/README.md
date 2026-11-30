# Performance feed

On the controller, book ordinary attempts with
`perf_board.store.Store.schedule(catalog, suite, shard, commit, host_class, generation, slot)`.
When the scheduler owns the attempt UUID, use
`Store.register_ticket(catalog, attempt_id, suite, shard, commit, host_class, generation, slot)`.
Re-registering the same UUID with identical booking arguments preserves the original
claim and lease. The optional `host_id` and `cohort` bind the acquisition to a
reservation. Registration also accepts `retry`, `lease_until`, and `ancestors`
(the selected commit's known first-parent ancestors).
A worker claims the booking with `tools/perf-board claim SUITE SHARD COMMIT`.
Supply `--host-class` or `--attempt-id` to select a particular booking. Use
`--diagnostic` to request an explicitly pinned manual ticket. The controller
can call `Store.claim` with a UTC `lease_until` when dispatching directly.
Use `Store.terminal(attempt_id)` to read `open`, `finished`, or `fenced` and the
received sample event IDs. Call `Store.fence(attempt_id, reason)` before
registering a replacement with a fresh UUID and increasing `retry`.

Both CLI commands accept global `--state PATH` before the command name.
The default is `~/.local/share/hirsel-perf`. Claim reads `catalog.json` in
that directory unless given `claim --catalog PATH`. Submit loads the booked
revision from SQLite. By default the principal is the local effective user.
A trusted controller or restricted SSH command can prebind `--owner NAME`.
The restricted command must supply its own principal, state and action.

## hirsel.perf/1

Send a single UTF-8 JSON object to `tools/perf-board submit` on stdin. Keep
the event UUID and exact bytes until the receiver acknowledges or returns a
validation error.

Both event kinds require these fields.

| Field | Value |
| --- | --- |
| `schema`, `kind` | `hirsel.perf/1` and `sample` or `finish` |
| `attempt_id`, `event_id` | Ticket UUID and producer-chosen event UUID |
| `suite`, `shard`, `commit`, `catalog_revision` | Exact values returned by claim |

A sample has `row`, `engine`, `contract`, and the ticket's `cohort`. Its
`host` object has `class`, `id`, `cpu_model`, `core_kind`, `cpus` (an object
of CPU-number lists by role), `kernel`, and `environment` (a SHA-256 digest).
Its `pins` maps component names to lowercase Git SHAs or SHA-256 digests.
It has `started_at`, `measured_at`, `rounds`, `failures`, `status`, `evidence`,
and `metrics`. Evidence is a path relative to the controller artifact root
or an allowlisted HTTPS URL. Each metric is an object with `value` and `unit`.
An ok sample includes at least one catalog metric. It omits unavailable
metrics so validated observations can publish on their own.
Status is `ok`, `failed`, `refused`, or `not-run`. Supply `reason` and an empty
metrics map for non-ok status. For an unmeasured sample, use null
`measured_at` and give a terminal `finished_at`. A sample may carry an
optional `identity` with its measurement receipt's comparison fields.

A finish has `finished_at`, `disposition`, and `sample_event_ids`. Supply a
`reason` for any disposition other than `ok`. Finish accepts the sample
statuses plus `timed-out`, `deferred`, `deferred-capacity`, `not-ready`, and
`lost`. Use RFC 3339 UTC timestamps. The acknowledgment names the attempt
and event and lists `missing_delivery` IDs declared by finish but still
outstanding. A valid sample publishes independently of finish.

## Catalog

The catalog revision is the SHA-256 digest of its canonical JSON. A catalog
has `hosts` keyed by host class and `suites` keyed by suite. The host-class
objects constrain booked sample host fields. Optionally add
`evidence_prefixes` containing HTTPS URL prefixes ending in a slash.

Each suite contains its `owner` principal and `shards`. A shard has eligible
`hosts` and `rows` keyed by row ID. Each row provides a `contract` SHA-256,
required `rounds`, `engines` and `metrics`. An engine maps required pin names
to exact digests or null if the pin varies with the acquisition. A metric
declares its `unit`, `direction` (`cost` or `rate`), `aggregation`, and flags
`integer` and `zero`. A row can narrow `hosts` and allow a nonzero maximum
number of `failures`. The catalog controls which rows and arms a ticket
accepts. Each producer owns the evidence that proves its measurement and
oracle.
