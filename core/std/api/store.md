# Store

Package `store` (module `store`, called directly as `store.x`) implements Hirsel's
durable store over copy-on-write B+ trees of packed pages. Each table and index has its
own tree. The package provides memory, disk, and object-bucket stores, typed tables and
indexes, isolated transactions, read sets, frozen cursors and snapshots,
`CallInfo`, followers, resident admission, online scrub, offline read-only opens, and foreign-handle checks.

An installed Hirsel toolchain supplies `store@1`. In `hirsel.hcfg`, add
`("store", Toolchain(package: "store", major: 1, authority: []))` to `dependencies`.

`memory(clock, random, options)` draws a 16-byte StoreId once.

**One handle per table.** `Table[K, V]` is plain
`shareable + send` data: the StoreId, the table id, its catalog key, `Key[K]` and the
shared value Readers. The same handle reads and writes. There is no `Shape` and no
`store.shape`: a read-only use is a view `Tx` (`tx: Tx`), and the checker refuses writes
through a read-only view. An `Index[J, K, V, P]` is shareable as well. Index extractors are not part
of any handle. They live in the open's **index registry**, which is keyed by table id
and owned by the `Db`, or by the `Follower`, which holds no extractors. A write `Tx`
reaches the registry, so `put` and `delete` maintain every index the catalog lists.
A handle never holds a stale subset of the indexes. Every row starts with its u16 schema
number. Schema numbers are append-only. Fingerprint equality is followed by byte
equality. A key schema change is `Schema`; an unknown row schema number is `Stale`.
Table and index ids are never reused. A handle checks its catalog key against the
roots it reads, and an id that is not live there is `Stale(id)`.

**Declaring the schema.** A program declares its tables once, in
`schema(mut d: store.Declare) -> Result[H, store.Error]`. The runner (or a test)
runs it in one of three modes:

- **`Migrate`** (genesis, `--hirsel-install`, a deploy's prepare). It creates
  missing tables and indexes, appends a changed but compatible value schema, and
  rebuilds an index whose kind, key schema, payload schema or extractor/projection
  revision changed. It drops an index of a declared table that the declaration no
  longer names. A table the declaration no longer names makes the whole call
  `Undeclared(name)`, unless the declaration states what became of it:
  `store.former(mut d, name)` deletes a stored collection and its rows, and
  `store.renamed(mut d, from, to)`, written above the declaration of `to`, gives the
  stored `from` its new name and keeps its rows. Each acts only on a store that
  holds the named collection, so the same `schema` runs on a fresh store and again
  after it has run. Declaring a name that is also stated as former, or holding both
  names of a rename, is refused. Every change is in one schema commit, so an error
  leaves the old catalog and rows exactly as they were.
- **`Open`** (an ordinary open, an offline read-only open). It only checks: a
  missing table or index is `Missing(name)`, a different key or payload schema is
  `Schema`, a different extractor or projection revision is `Changed(name)`, and a
  catalog index the declaration does not name is `Undeclared(name)`.
- **`Follower`**. It binds the same declaration over a follower's applied
  catalog, with `Open`'s checks. The handles are read-only and carry no extractors.

There is no describe mode. A describe launch runs `Migrate` on an empty memory store
and reads the catalog it built. `declare_table(mut d, name)` returns a
`TableDecl[K, V]` using `std.codec.key_of` and `std.codec.of` at those types.
`declare_table_with(mut d, name, key, value)` accepts explicit codecs.
`index`, `covering` and `covering_row` add indexes to the declaration.
`finish(mut d, take t)` seals it and returns the `Table`. A `TableDecl` must be
sealed before it can be read or written.
Keys are written with `std.codec.key_of[K]()` ([codec.md](codec.md)), which covers
`Desc[T]` for descending components.

`run` and `run_on` execute the callback under `isolate`. A successful body publishes
one set of roots after resident admission. A memory store encodes no COMMIT;
a store with a journal encodes it before admission. An abort, fault or
refusal publishes nothing. An abort with no reply writes returns `Undone {
value, ticket: None }`; an abort that wrote a reply keeps that reply on the base data
(below).
`fetch`, `range`, `range_prefix`, `count`, `lookup`, `lookup_prefix` and `entries`
read through a `Table` or `Index` in any `Tx`; `put` and `delete` need `mut Tx`.
`fetch` returns a fresh decoded value. `fetch_many(tx, t, keys)` is `fetch` on each
key in order; on a Tiered store it demands every Cold row its keys miss as one batch,
so the body reruns once for them, not once per row. `put` and `delete` maintain every index in
the registry atomically, including when an extractor returns Capacity, and a
`Conflict` (below) changes nothing. Dropping and recreating a name does not make the
previous handle valid. An old handle reads an older snapshot normally and returns
`Stale(id)` against a recreated table; the new handle is stale against the older
snapshot.

**Indexes.** An extractor is `StaticFn[fn(K, V) -> Result[List[J], Capacity]]`.
An empty list puts the row in no entry (a partial index), one key gives a standard
index, and several give a multi-index. The store sorts the encoded keys and removes
duplicates, all inside the write's bounds. The kind is `Many` (entry
`ix ‖ J ‖ K => payload`) or `Unique` (entry `ix ‖ J => u32 len(K) ‖ K ‖ payload`). The payload is
`()` for `index`, a projection `fn(K, V) -> Result[P, Capacity]` with its own codec for
`covering`, and the row itself for `covering_row`, the identity shorthand. The catalog
stores each index's kind, key schema, payload schema list (append-only numbers, like a
table's) and the `code.identity` and `code.revision` of the extractor and the
projection. So an edited extractor body is seen (`Changed` in `Open`, a rebuild in
`Migrate`). An unchanged encoded key with an unchanged payload causes no index write.
A changed payload at an unchanged key rewrites the entry, so a covering slot sees a
value-only edit.

**Unique conflicts.** Before `put` stages anything, it computes the row's complete
edit: old and new entries of every index, the primary row, and their frame and resident
charges. For each `Unique` index, in declaration order, and each new J in encoded order,
it probes the staged view of `ix ‖ J`. An entry owned by another primary key is
`Conflict(index name)`, never `Exists`. The row's own key is not a conflict, so a row
keeps its unique keys across updates. Nothing is staged, and the `Tx` becomes
**abort-only**: every later `put` or `delete` returns the same `Conflict`, reads still
work, and the run commits no data. A body that returns `Error(e)` keeps only its reply,
so `?=>` maps a conflict to a domain error such as `Taken`. A body that returns
`Ok` from an abort-only `Tx` is a fault: `run` answers `Failed`, and the runner answers
`Failed(Conflict(name))`, so no reply reports success for discarded writes. To swap
two rows' unique keys, delete one and put both. The probe records a `Point` on
`ix ‖ J`, so a query that tested a name for availability re-runs when it is taken.
A `Migrate` backfill checks uniqueness per J as it merges its sorted runs, and a
duplicate is `Conflict(name)` with the old catalog and rows unchanged.

For the exact durable commit version, use `store.position(mut db, done.ticket)?.version`. For the version of a captured main-branch snapshot, use `store.version(s)`.

To label an application commit for a later Place fork, declare an application table of `store.Position` keyed by your record ID. In the main-branch transaction that writes the record, call `store.mark_version(mut tx, labels, id)?`. It stages the position in the same transaction. An abort rolls the label back. A query reads the saved position with `store.fetch(tx, labels, id)?`, and a snapshot reader uses `store.get(r, s, labels, id)?`. The position keeps the source StoreId across backup and restore.

`look(snapshot, body)` runs a view-Tx query under `isolate`, returning
`Seen { value, version, reads }`, `Failed` or `Refused`. It publishes nothing and
runs on a reader task without a Db. The checker refuses a write or `info(mut tx)`
in that body because `tx` is read-only. CallInfo belongs only to `run` and helpers taking `mut Tx`.
`changes(a, b)` compares data-tree bytes in ascending logical key order, skipping
shared pages by stamp. Each change holds an Arc to its stored value. Deletions have value None. Different stores or opens
are Foreign; branches of one open are allowed. Catalog and stream roots do not
contribute changes. Page visits are O(k log n), where k counts keys written
between snapshots, including same-value rewrites. The output uses O(w) storage
for w keys whose values differ, with w <= k. `changes_page(r, a, b, lo, hi, limits)`
returns the same changes restricted to `[lo, hi)`, one bounded page at a time, with
the resume key of the next page.

Reads are `Point(Bytes)` or `Span(Bytes, Bytes)` over logical keys,
including the table or index id prefix, with half-open span bounds.
`range` and `range_reverse` return `RangeRows` scoped to the Tx. Each
`next_range` records the gap it inspected, including the row it finds, before
decoding the row. A probe that returns None records the rest of the requested
interval. Constructing a cursor records nothing. `range_prefix(tx, t, q, key_of[Q]())`
and `lookup_prefix(tx, ix, q, key_of[Q]())` read every key whose leading components
equal `q`. Q's key schema must be a component prefix of the key's, including through
tuple nesting, or the call returns `Schema(0)`. `edge_out_prefix(tx, edge, q, key_of[Q]())`
uses the same rule, so a nested source can be scanned by its leading components.
The span is `[enc(q), successor(enc(q)))`, where `successor` drops trailing `0xff`
bytes and increments the last byte. A prefix of all `0xff` is bounded by the end
of the id's range. `count(tx, t, lo, hi)` records one Span and costs O(log N).
`lookup` returns `IndexRows` scoped to its Tx and joins each entry to its primary row.
Each `next_indexed` records the index gap it scanned in full (J, K) order, ties
included, and a primary-key Point for the row it returns. Exhaustion records the
terminal gap. So a write past the last row a top-k query took does not invalidate it.
`entries(tx, ix, lo, hi)` returns the index's own `(J, K, P)` without the join and
records only index gaps. The checker refuses an escaping IndexRows or a write through
its Tx while it lives; bodies collect results before writing. Snapshot reads use a
per-task `Reader`: `get(mut r, s, t, k)`, `scan`, `find`,
`count`, `scan_page` and `find_page` all take `mut r: Reader` and `waits`, and return
owned values. `follow` returns a Latest root; publication follows the admitted head
swap. A refused snapshot-record allocation leaves the follower behind until a later
publication. Closing the writer leaves readers' last snapshots usable.

**Keyset pages.**
`scan_page(mut r, s, t, lo, hi, limits)` and `find_page(mut r, s, index, lo, hi, limits)`
read one bounded page from the same byte cursor as `scan` and `find`.
`Limits{rows, byte_limit, postings}` refuses zero with `Missing("rows")` or `Missing("bytes")`;
a page ignores `postings`, which only a projector's fold pages meter (`tend` refuses zero with `Missing("postings")`).
A row counts its data-tree key plus its stored value, and a page holds at least
one row when one remains. `Page{rows, byte_count, next}` has `next` = None exactly
on the last page. `Resume` is `send`, not `codec`. It binds the Snapshot's
identity, the table or index id, the upper bound and the last row's full
logical key. `scan_next` and `find_next` resume strictly after that key, so
index entries with equal keys are neither repeated nor skipped. A different
Snapshot gives `Moved(version)`, and another incarnation gives `Stale(id)`.

The logical account charges each distinct row version
`62 + r8(key length) + r8(value length)` and each distinct collection 126
bytes. It is exact on main without pins or other branches. Accounting with
retained roots can be conservative between settles. The writer logs reserved
stamp ranges before editing pages and consumes them even if the body fails.

The transaction limit is 16,777,280 COMMIT payload bytes, excluding the 16-byte
head. Body-time arithmetic enforces it before publishing. The account uses the
stored value's length, including its schema number, when subtracting an old row.

`open(tasks, dir, clock, random, options)` validates the options, locks the
directory, and validates the selected manifest and page graph before removing
unreachable files. It replays the journal and rotates to a new segment.
Zero `group_commits` or `group_bytes` returns `Missing` naming that field
before taking LOCK. Memory ignores these bounds.
The journal queue holds twice `group_commits` messages. Frames use a 16-byte
head and seed-zero XXH3-64 bound to store identity, role, sequence, offset,
head bytes 0–8 and payload. Unknown optional frames are checked and skipped.

A disk `run` publishes and hands its frame to the journal task. `durable` waits
for a synced prefix; a commit survives any crash once `durable` has returned for
its ticket. Grouping changes I/O only. END records identify synced
boundaries, while recovery stops at a torn last tail. `checkpoint` rotates
before taking its cut. The writer emits fresh and relocated pages and blobs,
then publishes the manifest after the packs are synced and named. An allocation
refusal leaves the selected generation and journal available for a later cut.
Schema changes publish with the cut.
`close` waits for frames, joins the journal task, releases LOCK, and returns
the first stored I/O error. It never requests a cut. Snapshots remain readable.

The journal ack channel holds 3 × `group_commits` + 3 acks (`open` returns
`Full` if it is refused), and every frame send drains it first, so the journal
task's ack send never waits.

The journal holds no call record (STORE-SPEC AP1a): a reply is an
ordinary Replied streams put, and nothing reads a call back from a frame.

Streams live in the streams root, keyed by
stream bytes; a value is the position as u64 LE, the 32-byte `RequestDigest`
bound at it, a state byte (1 Admitted, 2 Replied) and the reply.
`request_digest(key, args)` is SHA-256 of `u8 17 ‖ "hirsel.request.v1" ‖ u32
LE len(key) ‖ key ‖ u32 LE len(args) ‖ args`, allocating nothing.
`admit(mut db, stream, p, d)` answers `Admission`: a new stream admits
position 0 only and is otherwise `Rejected(0)`; `latest + 1` commits
`Admitted(p)`, binding `d`, only once `latest` has its reply, and is otherwise
`Rejected(latest)`. At `p == latest` the stored digest is compared first: a
different `d` is `RequestMismatch` and commits nothing. With an equal digest,
replied is `Duplicate(reply)`; unreplied is `Abandoned` with the ticket this
open committed it under, or, when another open admitted it, commits Admitted
again with the bound digest and answers `Abandoned` with the new ticket. Below
latest is `HistoryUnavailable`, and above `latest + 1` is `Rejected(latest)`.
An admit over `resident_limit` is `Full` and binds nothing. `reply(mut tx,
stream, p, r)` is `Missing("reply")` unless the stream is Admitted at `p`,
and keeps the bound digest. `record(mut tx, call)` attaches one CALL to the
transaction's Replied stream operation. It returns `Exists("call")` for a
second CALL and `Missing("reply")` unless the transaction replied on that
stream. A stream operation adds `9 + key + value` bytes, with a value of
`41 + reply`. A CALL adds `17 + key + args + revision + code` bytes, plus 24
for a nonzero settle. A frame with only stream operations has no data section. A body that
returns Error after a reply commits its reply writes and CALL on the base data
and catalog and answers `Undone { value, ticket: Some(t) }`; past the
admission bound it is `Refused` and keeps nothing.

The store does no authorization: a Tx may read and write
every key of its store. A program decides access itself, from the Caller it is
given. A live query is registered as caller-independent (`runner.query`, body
`fn(Tx, H, take A)`) or caller-dependent (`runner.query_as`, body
`fn(Tx, H, Caller, take A)`). The publisher evaluates one
**shared view** per `(entry, argument bytes, None)` for `query` and per
`(entry, argument bytes, Some(the Caller's full codec bytes))` for `query_as`. So
subscriptions share a result only when the body ran on the same inputs. A
`query_as` result reaches only sessions bound to that exact Caller, and one Caller's
result never reaches another.

Branches and pins are named heads of one open. `fork(mut db, name,
from)` makes a branch at a Snapshot of this open. A live-head fork shares the
parent's roots, adds zero to the logical account, and returns a durable ticket.
On disk it syncs a FORK frame before returning the branch.
A fork of an older Snapshot or of a deleted branch counts the proposed heads
and pins against `resident_limit` before making a cut. A row version
previously held only by a reader joins the account if the new head reaches it.
If the account exceeds the limit, `fork` returns `Full(Resident(c))` with the
exact requested bytes and the limit. `branch(db, name)` finds a branch.
`adopt(mut db, b)` makes b's head main's head only when b is not main, b's parent
is 0 and main's head is still b's fork point; otherwise, or when b is no longer
live, it is `Diverged(b)`. `delete_branch` removes a branch. `pin(mut db, name,
s)`, `unpin` and `pinned` name retained snapshots. Every branch head and pin is
written by each cut and restored by open and replay. A refusal for resident
space first settles the account; a schema commit refuses on the
conservative live figure. CALL frames name their branch.

A key change states the stored table with `store.former_table` and seeds the new
table from it with `store.seed_from_former`; a value change is a `store.evolve` hop.
Both run inside the declaration, and their refusals change nothing. A table leaves the
declaration by `store.former` or `store.renamed`.

A cut waits for all previously sent frames to be synced before creating the
successor segment whose HEADER binds their end. An empty journal, consecutive
cuts and Barrier-only traffic require no additional ack. A failed prior sync or
a closed rotation sender poisons the Db and takes no Cut.

## Storage layout

The paged store uses packed pages, scoped views, and journaled forks:

- **Pages.** Trees use packed pages (`Arc[Page]`, 4 KiB target). A cut writes
  the canonical format. A published in-memory image may be unsealed, and readers find entries by slot.
- **On-disk format.** Directories written by older formats are refused with
  `Unsupported(format)`, with no migration.
  The record kinds are PAGE, BLOB, FORK `0x0013` and MANIFEST `0x0031`; retired record
  kinds (`0x0020` and `0x0030`) are refused unconditionally. The
  MANIFEST's pack and retirement lists are page trees in their own packs, so
  the MANIFEST holds only fixed fields and branch and pin records, and no cut
  is ever refused for MANIFEST size.
- **Per-collection roots.** `Roots` is `{collections, streams, catalog}`, where
  `collections` maps a table or index id to a `CollectionRoot` with its root
  `PagePtr`, exact row count and row charge, and the map leaf owns that root
  page. `count` over a whole table is O(1) after the lookup. `store.former` removes
  the table's and its indexes' map entries in one schema commit.
- **Keys.** Read sets, `Change`, `Resume`, covers and COMMIT ops carry the
  logical key (`id u32 BE ‖ encoded key`). Pages store only the suffix past the
  id and the page prefix.
- **Values.** A stored value up to the store's inline threshold is inline, and
  a longer one is a `BlobRef` to an immutable BLOB in a blob pack. A new store's
  threshold is 1024 bytes; an existing store keeps the threshold its MANIFEST
  records (0–1024). A collection-map descriptor is always inline. Writes are limited by
  `VALUE_LIMIT` = 16,711,680 bytes (`Limit(Value)`); readers check only the
  fixed decode ceiling, so a value stored under a larger limit stays
  readable.
- **Writes.** A Tx stages row and stream edits against an immutable head.
  Its reads see the staged values and deletes. It builds a private tree when a
  cursor needs page-backed rows. The writer checks admission and prepares
  storage before applying under a continuously unique path.
  Failing, aborting or refusing the body leaves the head unchanged.
  `migrate` sorts the output, refuses duplicate keys with `Exists`, and builds
  bottom-up. It publishes only if the exact account of its new roots fits.
- **View reads.** `fetch_bytes(tx, t, k)` returns
  `Result[Option[View[Bytes]], Error] in tx`, a zero-copy view anchored to the Tx and
  usable inside `run` and `look`. The bytes are the stored schema number and the codec
  payload. The owned `fetch` decodes from the view and transcodes older schemas as needed.
  `fetch_current(tx, t, k)` returns `Result[CurrentRow, Error] in tx`.
  `Absent` means no row. `Current(payload)` lends the current codec bytes after
  the two-byte schema number. `Older` means the handle has a reader for this
  earlier layout. Use `fetch` to decode it. An unknown number returns `Stale(t.id)`.
  Staged writes and deletes are visible through both operations.
  A Snapshot read outside a `look` goes through a `Reader` and
  returns owned values.
- **Accounts.** Admission counts each distinct row version (tree, logical key,
  stored value) once across every branch head, pin and in-flight fork, at
  `entry(k, v)`, plus 126 bytes per distinct collection. The figure does not
  depend on page layout or history. `resident_limit` bounds this figure alone.
  Journal frames handed to the worker and not yet acked are bounded separately
  by `FRAME_LIMIT` = 16,777,296 bytes, and a commit that would pass it waits for
  acks instead of failing; the frame being built and the worker's group buffer
  have their own fixed bounds. No single figure bounds the store's process
  memory. A delete-only commit is never refused by admission, on disk or in
  memory; like every write it is still refused at the journal cap (below).
  `accounts(db)` returns `{logical, exact, frames, journal, resident}`, where
  `journal` is the journal bytes no published checkpoint covers; resident page
  memory is reported, not admitted, and can exceed `logical` when roots diverge.
- **Checkpoints.** The writer makes each cut itself and serves no other call
  until it ends. It writes only the pages and blobs no earlier cut wrote, plus
  the moved frames of compaction and the changed pack-list pages, and then
  syncs and renames the MANIFEST. A cut that cannot get memory is refused and
  loses nothing: the old MANIFEST and the journal still recover every committed
  write. `checkpoint`, schema commits, `migrate`, `pin`, `unpin`, a fork from an
  older Snapshot, `adopt`, `delete_branch` and install return
  `Full(Allocation(c))` when their cut cannot get memory (install:
  `FullNew(cause)`), with nothing changed. The MANIFEST a cut writes encodes
  the operation's prospective branch and pin records, and the writer adopts them
  only after the rename is durable. A pause is
  about 0.1–0.25 s for a 10 GB store with 1% changed.
- **Journal cap.** Until a cut succeeds the journal keeps growing, up to
  `journal_limit` (default 268,435,456 bytes; at least `checkpoint_bytes` +
  `FRAME_LIMIT`, or open is `Full(Journal(c))` before it takes the lock). The
  journal counts accepted COMMIT and FORK bytes. A write whose frame would pass
  the limit is refused at once, never waiting, through each operation's own
  result: `run` and `run_on` return `Refused(Journal(c))`. A committing `admit`
  or a live-head `fork` returns `Full(Journal(c))`. `serve` returns
  `Before(Full(Journal(c)), None)`, and `conclude` returns
  `Before(Full(Journal(c)), Some(p))`, handing its Pending back so a retry after
  a checkpoint writes the same reply. Here c is
  `Capacity{requested: journal + frame bytes (saturated), available: journal_limit}`.
  A journal refusal is never `NoRoom`, so it never counts toward a claim's
  resident refusals. A `checkpoint` or any other cut-made
  operation is the way out.
- **Fork.** A Snapshot whose version and three root stamps match its live
  branch head takes the journal path on disk. `fork` returns after the FORK
  sync, with an already durable journal ticket. Memory stores issue the same
  ticket kind without I/O. The fork leaves the logical account and its exact
  flag unchanged. A FORK can trigger a threshold cut. If that cut is refused
  for allocation or id space, the fork still succeeds. If cut I/O fails, the
  Db is poisoned and recovery restores the durable fork. `recorded` skips
  FORK frames and export recovery applies them in journal order.
  The empty name is allowed on both paths.
  A fork past the id counter is `Limit(Ids)`. A fork or `pin` whose record
  would take the branch and pin records past 16 MiB is `Limit(Manifest)`; the
  pack lists never cause it.
- **Install.** A release install edits each collection by remove (a dropped id,
  with its empty drop record), replace (a created id; zero rows give an empty
  collection) or keep (no range). A schema-only change to a populated table keeps its rows,
  index ranges and root stamps. The preparation metadata records NEW's
  `resident_limit`, `pack_bytes`, `checkpoint_bytes` and `journal_limit`, and
  install checks exactly those before activation; a refusal is
  `FullNew(cause)` with OLD still selected.
- **Online scrub.** `begin_scrub` leases the packs referenced by the
  current generation, and `scrub_step` rereads them from disk under a byte budget,
  verifying frame envelopes and reachable pointers without writing or repairing.
- **Object authority.** `open_authority` over an `object_authority` grant keeps the
  journal and checkpoints in a qualified bucket. Conditional replacement of HEAD fences the
  prior holder. A `follower` over the same authority reads the committed history without claiming.
  `import_authority` publishes an image from `open_export` as the first checkpoint of a new
  object store and returns its new identity.
- **Offline read-only open.** `open_read_only(d, c, options)` uses the supplied Clock to poll the segment fence and opens a Directory store without writing, exposing
  `read_only_table`, `read_only_get`, and `read_only_snapshot` (the captured `Snapshot`).
  A Directory with Tiered collections opens too: a Cold page is read in the calling task under the
  `pin_bytes` passed to `read_only_reader` (at least `VALUE_LIMIT` + 1 MiB, else `Missing("pin_bytes")`).
  A Cold page that cannot be read is a typed refusal (`Corrupt` with the pack name, `Reclaimed`, `Lost`,
  or `Remote`), never a shorter result.
- **Constants and options.** `FRAME_LIMIT: u64 = 16777296` joins `VALUE_LIMIT`.
  `Options` includes `journal_limit: u64` and `authority: StorageKind` (`Directory() | Bucket(s3.Bucket)`).
- **Errors.** `Limit` includes `Ids`, `Manifest`, and `Triggers`. `Error` includes
  `Fenced(u64)` and `Remote(s3.Error)`. Every capacity refusal carries
  `StoreCapacity = Journal(Capacity) | Resident(Capacity) | Allocation(Capacity)`,
  naming the resource that refused: `Error.Full`, `Outcome.Refused`,
  `Looked.Refused`, `Served.NoRoom` (resident or allocation only) and
  `DeployError.FullNew`. `ServeError` becomes
  `Before(Error, Option[Pending]) | After(Error)`. Core `Capacity` and the
  body's `Stop.OutOfBytes(Capacity)` are unchanged.

## Sizing a store

`sized(kind, share)` derives every byte figure from `share`, the bytes this store may use,
and returns `Result[Options, Shortage]`. `kind` is
`Memory | Directory | Bucket(Transport) | StreamedBucket(Transport)`, where
`Transport` is `Lanes(s3.LaneConfig)` for a Place's own request lanes or `Relayed(bool)`
for a link to its host's journal lane pool. The runner computes `share` from the
executable's root limit (`hirsel build --set build.root_limit=BYTES`), minus `operate_bytes` and main's keep,
so a place has no store numbers to choose. `Overrides` holds an `Option` per figure,
and each `Some` replaces the derived value. The result must still fit `share`. A
`Shortage { need, have, parts }` names every part of the requirement with its bytes,
so the diagnostic shows which figure to raise. There are no named profiles.
A store with a Tiered collection carves its cache, writer pins, dirty bytes and pager
state out of `resident_limit` automatically; a store without one reserves none of them.

## Projectors: durable derived state from `changes`

A **projector** keeps derived state, such as a search index, embeddings or a
cross-place projection, current with a source table. It reads source changes through
`changes_page` and writes derived rows and its cursor row in **one** transaction of
the derived store. The derived state is a short list of immutable **generations**: a
step folds the source's newest changes into a new small generation and merges older
ones, and readers see the generations one commit names, never a half-built one.

```hirsel
pub type Binding: codec { store: StoreId, branch: u32, table: u32 }
pub type Generation: codec { id: u32, from: u64, to: u64, rows: u64 }
pub type Image: codec { position: u64, slot: u8 }
pub type Pass: codec { generation: u32, delta: bool, target: u64, rows: u64, resume: Option[Bytes] }
pub type Merge: codec { inputs: List[u32], into: u32, masks: bool, resume: Option[Bytes] }
pub type Projection: codec { binding: Option[Binding], image: Option[Image], generations: List[Generation],
        pass: Option[Pass], merge: Option[Merge], retiring: List[u32], next: u32, again: bool }
pub type Live { generations: List[Generation], position: u64 }
pub type Cadence { tail: u64, ratio: u64, generations: u64 }
pub fn cadence() -> Cadence                   // tail 1, ratio 1, at most 16 generations
pub type Source = Local | Follower(Follower)
pub opaque type ProjectionDecl: shareable + inert + send
pub type Delta[K, V] { generation: u32, at: u64, key: K, value: Option[V] }
pub type Fold[E: inert + send, K, V, A]: send { env: E,
        apply: StaticFn[fn(mut Tx, E, mut FoldPage[K, V]) -> Result[(), A]],
        merge: StaticFn[fn(mut Tx, E, Merge, Limits) -> Result[Option[Bytes], A]],
        drop: StaticFn[fn(mut Tx, E, u32, Limits) -> Result[bool, A]] }
pub opaque type FoldPage[K, V]
pub fn next_change[K, V](mut page: FoldPage[K, V], written: u64) -> Result[Option[Delta[K, V]], Error]
pub type Stepped = Folded(u64) | Paged(u64) | Published(u64) | Merging | Merged(u32) | Dropped(u32) | Reloaded | Idle
pub type ProjectError[A] = Store(Error) | Apply(A) | Stopped(OutOfTime) | Raised(Causes)
pub fn projection(mut d: Declare, name: String) -> Result[ProjectionDecl, Error]
pub fn projector[K, V, E: inert + send](mut d: Declare, decl: ProjectionDecl, source: Table[K, V], from: Source,
        fold: Fold[E, K, V, Error], c: Cadence, steps: u64) -> Result[(), Error]
pub fn projector_names(db: Db) -> List[String]
pub type CutStage = Pin | Participants | Staging | Account | Lineage | Closure | Frames | Layout | Lists
        | Emit | Retire | Publish | Install | Remove
pub type Tended = Cut(CutStage) | Removed(u64) | Projected(String, Stepped) | Idle
pub type Debt { did: Tended, cut: Option[CutStage], journal: u64, tail: u64, merges: u64, retiring: u64, removals: u64 }
pub fn tend(mut db: Db, limits: Limits) -> Result[Debt, ProjectError[Error]] waits
pub fn idle(d: Debt) -> bool
pub fn rebuild(mut db: Db, name: String) -> Result[Ticket, Error] waits
pub type Tail[K, V] { rows: List[(K, Option[V])], next: Option[Bytes] }
pub fn read_tail[K, V](tx: Tx, decl: ProjectionDecl, source: Table[K, V], resume: Option[Bytes], l: Limits) -> Result[Option[Tail[K, V]], Error]
pub fn binding[K, V](source: Table[K, V], b: Branch) -> Binding
pub fn live(row: Projection, b: Binding) -> Option[Live]
```

- **Declare and register.** `projection` declares the reserved table
  `hirsel.projections` in the derived store's `Declare` and returns a shareable, inert
  declaration that can live in a place's H. `projector` registers the projector in the
  same `Declare`: the source Table (in `db` for `Local`, read through a follower for
  `Follower`), the fold (`code.describe` of each callback), a cadence (`cadence()`) and
  the step bound of every fold commit. `seal` hands it to the Db.
- **`tend` steps it.** `tend(mut db, limits)` runs one quantum of Store maintenance: a
  stage of a due cut, a removal, or a step of a registered projector, in rotation
  (STORE-SPEC TEND-1, TEND-9). A runner's head calls it on its idle turns, so a place
  needs no driver of its own; without a runner, call it yourself until `idle(debt)`. A
  commit never plans a cut. A fold's `apply` folds a whole page: it takes the page's
  changes with `next_change(mut page, written)`, passing the postings it has written so
  far, so it can read and write each derived row once per page. `next_change` ends the
  page once they reach `limits.postings`, after at least one row, and the pass resumes at
  the first change not taken. `merge_generations` takes the merge's `limits` and its
  visitor returns each key's postings, so a merge page ends the same way. A projector
  whose fold is refused or traps is skipped until reopen or `rebuild`.
- **The row binds its source.** The row records the source's StoreId, branch and table
  id. Registering it on another source retires every generation and rebuilds, and `live`
  returns None until then. Each commit re-reads the row and writes nothing if it changed
  since the step loaded it (`Reloaded`).
- **Reading generations.** `live(row, binding(source, b))` returns the live generations,
  oldest first, and the source position they cover, or None before the first publish or
  when the row is bound to another source. For a key, read the newest generation that
  has it; a delete is a mask, which `apply` writes for a `Delta` with `value` None and
  which reads as absent. Changes after the position are the tail. `read_tail(tx, decl,
  source, resume, limits)` reads it, without waiting, inside a `look` or `run`: each key
  whose row differs from the published position, with its row in the Tx's own view
  (the Tx's staged writes included), in pages. It is None when there is no base (no
  image yet, another source, or a follower's projection), and then you read the source.
  A Tiered source is refused. A reader keeps the declaration and the source Table
  in its inert env and reads the row and the derived rows in one snapshot.
- **A step** does one thing, in this order: continues an open pass; folds a tail of at
  least `cadence.tail` changes into a new generation (`Folded`, or `Paged` per page
  first); continues or starts a merge (`Merging`, `Merged`); drops one page of a retired
  generation (`Dropped`). With no generations, or when the exact source version they
  cover can no longer be read, or after `rebuild`, it folds the whole source into one
  new generation in pages and its last page replaces every generation (`Published`). A
  source with nothing to do returns `Idle` with no commit.
- **Merging.** A merge starts at the oldest generation whose rows are at most
  `cadence.ratio` times the rows of all newer ones together, and takes every generation
  from there to the newest. `merge` writes one page of the merged generation: per key,
  the newest input's row, and a mask only when `Merge.masks` (false when the run starts
  at the oldest generation, which has nothing older to hide). It returns where the next
  page resumes, or None when done.
- **`apply`, `merge` and `drop`** are top-level functions with an `inert`, `send`
  `env`, like every `run` body, because the store may abort and rerun a body. Each must leave the derived
  state determined by its arguments.
- **Rebuild.** `rebuild` records a request; requests made while a build is running
  give one more build after it publishes.
- **Outside effects.** A body cannot call out. Write an outbox row in `apply`, keyed by
  (binding, generation, `at`, key), and have a separate worker call out and delete the
  row once acknowledged: delivery is at least once, and the receiver deduplicates by
  that key. A projector delivers net changes; to see every event, tail an append-only
  table or Log keyed by sequence.

