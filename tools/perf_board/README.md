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

Every event requires these fields.

| Field | Value |
| --- | --- |
| `schema`, `kind` | `hirsel.perf/1` and `sample`, `finish`, or `check` |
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

A check carries the declared `subject`, `observed_at`, `started_at`,
`finished_at`, `checked`, `expected`, `outcome`, `first_error`, `evidence`,
and `complete`. Its suite is the correctness job. Expected work, first
error, and start and finish times can be null when unknown or inapplicable.
Pending and running checks have no finish time. A terminal event for each
declared subject closes the attempt.

## Catalog

The catalog revision is the SHA-256 digest of its canonical JSON. A catalog
has `hosts` keyed by host class and `suites` keyed by suite. The host-class
objects constrain booked sample host fields. Optionally add
`evidence_prefixes` containing HTTPS URL prefixes ending in a slash.

Each suite contains its `owner` principal and `shards`. Each shard specifies
its `kind` and eligible `hosts`. A `perf` shard accepts sample and finish
events and declares `rows` keyed by row ID. A `check` shard accepts check
events for its nonempty list of distinct `subjects`. Each perf row provides a `contract` SHA-256,
required `rounds`, `engines` and `metrics`. An engine maps required pin names
to exact digests or null if the pin varies with the acquisition. A metric
declares its `unit`, `direction` (`cost` or `rate`), `aggregation`, and flags
`integer` and `zero`. A row can narrow `hosts` and allow a nonzero maximum
number of `failures`. The catalog controls which rows and arms a ticket
accepts. Each producer owns the evidence that proves its measurement and
oracle.

## Publication and alerts

`Store.board_snapshot(catalog=None, *, db=None)` reads one SQLite snapshot. Pass the
open connection from `Store.snapshot()` to read `Store.check_status(db=db)` in
the same transaction. A correctness writer can call `Store.enqueue_page(db)`
in its transaction. Pass the installed catalog to include expected perf
scopes before their first claim. Each
scope gives its attempt, terminal delivery and arm coverage, and rows keyed by
catalog row. Each row gives its policy and arms keyed by engine. An arm has
`current` and `last_eligible` records. Those records carry the original
`sample`, `arrived_at`, an `eligible` publication flag, and per-metric
`comparisons`. A comparison names its `verdict`, frozen `anchor` value and
attempt, `advances_anchor`, and `trend` and `trend_count`. Positive trend is
worse regardless of metric direction. Use `arm.metrics[metric]` for the current
and last-eligible records for that metric. A metric
omitted by an arm has a null current record and can retain its previous value.
Match peers using the sample's attempt, cohort, full host, contract and metric.

The snapshot includes the publication `generation`, `active_alert_ids`,
`active_alerts`, pending transition `alerts` ordered by ID, and
`acknowledged_alert_id`. Call `Store.acknowledge_alerts(through_id)` after
durably exporting that prefix. The renderer owns the file replacement and
delivery deduplication by ID. Call `Store.acknowledge_page(generation)` after
the atomic page replacement. The snapshot's `rendered_generation` tracks the
last acknowledged generation. An older acknowledgment leaves newer work pending.

Mark a timeout with `Store.fence(attempt_id, reason, disposition="timed-out")`.
Terminal lookup includes `missing_delivery` and `missing_arms`. A fenced or
superseded ticket can still append history. An ordinary claim freezes eligible
first-parent anchors. If the scheduler leaves `ancestors` unset, the store
checks first-parent ancestry in its checkout. Call
`Store.reanchor(suite, shard, host_class, generation)` when changing ancestry.

Catalog rows may declare `comparison_pins`, `required_peers`,
`receipt_identity`, or `seed_samples`. A metric may declare `trend` or a
`gate` with `percent` (exclusive), `increase` (inclusive), `minimum`,
`maximum`, or `guard_b` (the cycles metric used with the instruction
threshold). Gate values live in the catalog.

## Correctness jobs

`tools/perf-check-worker --manifest` emits jobs, build inputs, wall budgets,
cadences and a catalog keyed by placement. Supply the real host classes and
owners when composing the controller registration. A correctness shard uses
`{"kind":"check","hosts":["class"],"subjects":["package/archive"]}`.
Performance shards publish samples and finish events. Check shards publish
one terminal check per subject. The receiver closes the check attempt after
all its subjects have a terminal receipt.

A `check` event carries `subject`, `observed_at`, `started_at`,
`finished_at`, `checked`, `expected`, `outcome`, `first_error`,
`evidence`, and `complete`. Use UTC and null for an unknown start or
expected work. Pending and running checks have a null finish. A full red
can be complete. Timeouts and deferrals leave the prior completion time
intact. `Store.check_status(db=None, *, job=None)` returns the latest
status for each job and subject, with its prior or current completion time.
Pass the caller's open store snapshot to read both boards consistently.

The worker reads the dispatcher request as its last argument. It uses the
booked artifacts and emits through `HIRSEL_PERF_EMIT`, or through the
local receiver. The nightly law manifest shares a UTC slot across lock
checks, workspace batches and external cohorts. It keeps a receipt per
package and freezes the prior fully green ancestor for that slot. A
`boat-law` reservation ships selected sources, baseline locks and the RE
toolchain through the shared law admission. The separate VOPR owner keeps
its seed and receipt ledgers.
`tools/perf-check-vopr --state STATE --evidence-prefix PREFIX RECEIPTS`
imports full-scope receipts with exact executed seed counts.

The controller publishes `PERF.md` from the active correctness catalog and the
latest nightly receipt. Historical comparisons and alerts remain readable in
the store.

### Law timing evidence

`tests.jsonl` and `repeat.jsonl` each describe one package invocation. A phase
record has `phase`, `pid`, `start_ns`, and `end_ns` on the host monotonic clock.
The runner appends the record when the phase completes. Readers use complete
lines even when the process exits before the final object containing `tests`.

A phase that performed compiler Store operations has a `store` object. Its
`hit`, `miss`, `error`, and `write` entries each have a `count` and the sum
`elapsed_ns` for that outcome. Operations belong to the innermost active phase
on their thread. `slowest` holds up to 32 reads in descending duration order,
each with `outcome`, `start_ns`, and `elapsed_ns`. An omitted `store` means zero
operations. `core/tools/law_report.py` folds repeated instances of the same
phase by adding the totals and keeping the 32 longest reads across them.
Exclusive wall time still comes from the union of the phase intervals.

## Retention

`Store.prune(rows_days=30, evidence_days=7, evidence_root=None, now=None)`
expires unreachable history by controller arrival time. The evidence directory
defaults to `STATE/evidence`. It retains the latest attempts and visible values,
their frozen anchors, open incident evidence, and seven compatible distinct
acquisitions for trend metrics. It retires a sample's payload while keeping its
event ID, byte digest, and delivery identity for replay. The transaction that
retires database rows also queues evidence removal. File removal rechecks for
references after commit and handles regular files under the controller's
evidence root. HTTPS evidence stays with its owner.

## Advisory measurements

The required compiler tests are `core-check-corpus` and `core-front-edit`.
Run `check-cost.py` and `front-cost.py` outside qualification to acquire
physical cost reports with release compiler inputs. A ceiling overage
appears in `COST_REPORT.findings`. Keep the original executed report
and its host and toolchain identity. The starter LLVM build records
`STARTER_RSS_REPORT` with its 2 GiB limit and observed peak. Only a
fresh release-profile execution gives a new physical sample.

`tools/perf-advisory artifact-bytes` reads one already-materialized artifact
and verifies the supplied SHA-256. Its canonical output can travel with the
original producer envelope in a staged observation directory.
`tools/perf-advisory bisect` reads `observations/<commit>.json` and
`outputs/<output-sha256>` there. It verifies the first-parent selections,
source trees, comparison contract, configured target, action and original
output identities. The directory must come from the operator's qualified
producer namespace. The tool reads staged data and does not request builds,
launch Boat or write to a remote cache. A missing original or output leaves
the range unresolved.

## Nightly i9 pairs

Use `bench/awfy/perf_pair.py prepare` with pinned fixture checkouts and
already staged release toolchain inputs to construct Hirsel-only kits.
Prepare them outside the measurement lease. A pair plan names its UUID,
`base` and `head` commits, `base/head` or `head/base` order, and the
existing CPU 4 reservation. Each arm pins the two kit locations, source
commits, action and output tree digests, original executions and kit manifest
SHA-256s. Set `HIRSEL_I9_HOST` to the operator-approved i9's short hostname
for plan preflight, acquisition, and receipt validation. Run
`perf_pair.py pair ... --preflight` before proposing a window.

`tools/perf-i9-lease PLAN EVIDENCE` uses the approved operator path on the
reserved i9 host. Set `HIRSEL_I9_SCHEDULER_ADDRESS` to the operator-configured
scheduler address and `HIRSEL_I9_LOCK` to the absolute path of the existing
shared box lock. The wrapper takes that lock, verifies the exact idle executor
registration, arms restoration and pauses task admission. The timed scope
follows the existing slice and 2 GiB process limit. The wrapper verifies
that task admission resumed before publishing the restoration receipt.
The host owner coordinates live windows.

`tools/perf-nightly seal` joins acquisition and restoration receipts
from one lease. Three independent same-commit A/A pairs under the same
method and noise bound qualify a row via `admit`. For a completed night,
`record` takes five independent windows with alternating AB and BA order.
A completed night with a failed admitted row advances its failure streak.
Capacity deferral or an incomplete night preserves that streak. The third
failed completed night evicts the row until a new A/A qualification.
`PERF.md` reads the latest nightly receipt. Suspects are retained with
their paired ratios for independent confirmation.
Use `tools/perf-nightly run STATE NIGHT BASE HEAD EVIDENCE PLAN1 … PLAN5`
on the reserved i9 host after the host owner authorizes the windows. The runner
checks all five plans before the first lease and records a deferral if the
box is busy. `STATE` is the nightly ledger. If the controller uses a separate
state directory, publish the verified latest receipt to its `nightly/latest.json`
atomically. The controller's next tick renders the status line.
