# Place Store

Store (`store@1`) is Hirsel's pure-Hirsel embedded database. It combines packed 4 KiB copy-on-write B+tree pages, a checksummed write-ahead journal, typed collections and indexes, MVCC snapshots, Tiered cold paging, incremental projectors, and direct local-disk or S3-compatible storage.

New to Places? Start with [Places](/docs/places/) to build a notes app, or read [Runner and Store](/blog/runner-and-store/) for the architecture overview. Store uses explicit writer and reader byte shares. Transaction bodies run under byte and step bounds, and Store takes storage and timer capabilities that can be supplied by `std.sim` for deterministic crash tests.

## Storage backends and opening

A Store's authority is chosen at genesis and recorded in every file header. `store.writer_opening(kind, share, store.default_settings())` derives every internal buffer and cache size from one byte share (`Shortage` itemizes parts if the share is too small).

| Backend (`store.Kind`) | Authority | Opener | Where durable history lives |
| --- | --- | --- | --- |
| `Memory` | none | `store.memory(clock, random, opts)?` | RAM only; `durable` returns `Ok` immediately and promises nothing |
| `Directory` | `log@1` (`store.log_authority(dir)`) | `store.open(tasks, dir, clock, random, opts)?` | Local filesystem: writer lock (`LOCK`), WAL segments, immutable packs, `MANIFEST` |
| `Bucket(Transport)` / `StreamedBucket(Transport)` | `objects@1` (`store.object_authority(client, level, op_ms)`) | `store.open_authority(tasks, take auth, clock, random, opts)` | Directly on HTTPS S3-compatible object storage (AWS S3, R2, Tigris, MinIO) |
| Simulator (`sim@1`) | `store.sim_authority(client, levels, sync, op_ms)` | `store.open_authority(...)` | In-process `s3.sim` or `local_bucket` loopback S3 server for fault injection |

Every failed `store.open_authority` returns `Refusal { error, authority }` with the original `Authority` intact and every reservation refunded. Opening a Store with a different disk format refuses immediately with `NewStore(FormatWord(found, expected))` before claiming, locking or writing a byte.

For local development and crash testing against the `objects@1` protocol without cloud credentials, the in-tree `local_bucket` program (`core/programs/local_bucket`) serves a SigV4-authenticated loopback S3 endpoint verified with `x-hirsel-sim-proof` HMAC proofs.

## Transactions, isolation and boundaries

- **Writes (`store.run`, `store.run_on`).** Each Place owns one fenced writer. Writes run inside `isolate` and commit in one total order (**strict serializability**). `store.run` takes one `Db`; ACID atomicity never spans two Places (there is no cross-Place 2PC).
- **Reads (`store.look`, `store.snapshot` + `store.reader`).** Readers observe immutable copy-on-write `Snapshot`s (**MVCC snapshot isolation**). Reads never block writes, take a per-task `Reader`, and remain valid even if the `Db` closes or poisons. `store.open_read_only` opens a local Directory beside a live writer without taking the write lock, and `FollowerService` serves read-only followers over `log@1` or `objects@1`.
- **Cross-Place effects.** A transaction body cannot wait or call out. Write a durable **outbox row** inside the transaction (or projector `apply`), let a separate worker read committed outbox rows, perform the external effect, and delete each row once acknowledged.

### `store.run` outcomes and committed refusals

| `store.Outcome[R, A]` | Trigger | Effect on Store |
| --- | --- | --- |
| `Committed(Done { value, ticket, info, reads })` | Body returned `Ok(r)` | Publishes writes and advances branch version; zero-mutation runs that do not call `store.info(mut tx)` skip writing a journal frame (`info: None`) |
| `Aborted(Undone { value, ticket })` | Body returned `Error(a)` | Discards all staged data writes; keeps only a recovered call-stream reply if present |
| `Failed(StoreFailure)` | Body trapped (`Raised`), hit a `Unique` conflict (`Conflict(name)`), or detected index drift (`Drift(name)`) | Commits nothing |
| `Refused(StoreCapacity)` | Hit `resident_limit`, `journal_limit`, cache or allocator ceiling | Commits nothing |
| `Stopped(OutOfTime)` | Body exhausted its step budget | Commits nothing |

If an operation refuses a request and must still persist state (such as recording a spent token or failed attempt), return the refusal inside `Ok(...)` rather than `Error(...)`, then await `store.durable(mut db, done.ticket)` before replying. Returning `Error(...)` always rolls back staged table writes.

## Durability, commit tickets and S3 CAS

Durability comes from the checksummed journal and commit tickets, not from S3 archival.

| Operation | Contract |
| --- | --- |
| `store.durable(mut db, ticket)` | Waits until `ticket` and every commit before it on any branch survives any later crash. Always recovers an exact prefix of commit order. |
| `store.acknowledge(mut db)` / `store.ticket_acknowledged(db, ticket)` | Non-blocking group-commit completion: drains journal acknowledgements and checks whether `ticket` is already durable with zero I/O. |
| `store.level(db, name)` / `store.durable_at(mut db, ticket, level)` | Waits for a named durability level. Declared levels nest strictly (`durable` equals `durable_at` at the strongest level). |
| `store.position(mut db, ticket)` | Waits for `durable(ticket)` on a journal ticket and returns a cross-open `Position { store, branch, version }` reachable by followers. |
| `store.checkpoint(mut db)` | Flushes immutable packs and publishes a new `MANIFEST` cut without losing uncheckpointed commits on failure. |

### How `Directory` (`log@1`) and `Bucket` (`objects@1`) fence writers

| Mechanism | `Directory` (`log@1`) | `Bucket` / `StreamedBucket` (`objects@1`) |
| --- | --- | --- |
| Writer fence | OS file lock on `LOCK` (`Held` on contention) | Epoch-fenced `(epoch, holder)` in `head`; deposed writer gets `Fenced(epoch)` or `Undecided` |
| Atomic publication | Checksummed WAL frame + `fsync` + `END` marker; atomic `MANIFEST` rename on cuts | Linearizable conditional PUT on `head` (`If-None-Match: *` at genesis, `If-Match: <ETag>` on claims/advances) |
| Clock dependence for safety | None | **None.** Epochs, positions, and ETag CAS decide fencing, freshness, and reclaim; monotonic clocks trigger liveness polls only |
| Endpoint verification | Directory writeability + format check | HTTPS required (except proven loopback `s3.sim` / `local_bucket`); genesis probes `If-None-Match` and `If-Match`, refusing non-compliant endpoints with `Endpoint(IgnoresIfNoneMatch \| IgnoresIfMatch)` |

## Collections, indexes and hard limits

Declare every collection and index inside one `schema(mut d: store.Declare) -> Result[H, store.Error]` function, sealed in `Migrate` (genesis/upgrade), `Open` (verify only) or `Follower` mode.

| Collection | Declare / finish | Key operations | Characteristics |
| --- | --- | --- | --- |
| `Table[K, V]` | `declare_table` -> `finish` | `fetch`, `fetch_many`, `put`, `delete`, `delete_prefix`, `pop_first`, `pop_last`, `range`, `range_prefix`, `count` | General ordered key-value table; supports secondary, covering, aggregate indexes and row TTLs |
| `SeqTable[V]` | `declare_seq_table` -> `finish_seq` | `put_next`, `seq_fetch`, `seq_get`, `seq_replace`, `seq_delete`, `seq_range`, `seq_scan`, `seq_count` | Auto-increment `u64` keys (`0 .. u64::MAX - 1`) backed by a private counter Cell; deleted IDs are never reissued |
| `Cell[V]` | `declare_cell` | `cell_fetch`, `cell_set`, `cell_clear`, `cell_get` | Single-value slot; stored inline in the collection descriptor up to 256 B; equal writes are elided with zero frame bytes |
| `Log[V]` | `declare_log(..., retain)` | `append`, `trim_before`, `log_fetch`, `last`, `bounds`, `log_range`, `retain_step` | Dense append-only `u64` stream (`[first, next)`); rightmost append splits, O(height) `trim_before` (21 B frame op), `Retain = Forever \| Keep(n)` |

### Indexes and expiry

- Secondary and unique indexes use `store.index` (multi-key extractor `fn(K, V) -> Result[List[J], Capacity]`) or `store.index_one` (single-key) with kind `Many` or `Unique`. A `Unique` collision returns `Conflict(name)` and marks the `Tx` abort-only (returning `Ok` afterwards faults with `Failed(Conflict(name))`).
- Covering indexes (`store.covering` for a projected payload `P`, or `store.covering_row` for the full row) let `store.entries` answer `(J, K, P)` scans without joining the primary table.
- Incremental aggregates (`store.aggregate`) maintain per-group counts and sums, and `store.expire_rows` registers per-row expiry timestamps (keyed-time ms) swept in bounded chunks by `store.sweep_expired`.
- Application-defined spatial keys work directly with `std.codec.key_of`. Full-text BM25 and vector indexes are layered on Store tables and projectors by the separate [`hirsel-lang/search`](https://github.com/hirsel-lang/search) and [`hirsel-lang/vector`](https://github.com/hirsel-lang/vector) packages.

### Hard limits and thresholds

| Limit | Value | Notes |
| --- | --- | --- |
| Logical key max | `4,096 B` | `4 B` collection ID + `ROW_KEY_LIMIT` (`4,092 B`) encoded key |
| Page target | `4,096 B` | Packed `Arc[Page]` with prefix compression (private max `16,384 B`) |
| Inline value max (`store.INLINE_VALUE_MAX`) | `1,022 B` | `1,024 B` inline threshold minus 2 B u16 schema tag; raw `Bytes` inline to `1,018 B`. Larger values spill to immutable `BLOB` frames |
| Max value size (`store.VALUE_LIMIT`) | `16,711,680 B` | Refused with `Limit(Value)` on write; configurable lower at genesis (`store.limits`) |
| Max frame / `COMMIT` payload | `16,777,296 B` / `16,777,280 B` | `FRAME_LIMIT` minus 16 B frame head; journaled stores enforce `Limit(Transaction)` before publish |
| Default `journal_limit` | `268,435,456 B` (256 MiB) | Uncovered journal cap; writes above it return `Refused(Journal(..))` until a checkpoint runs |
| Collection / branch / pin name max | `255 B` | Refused with `Limit(Name)` |

```hirsel
fn declare_orders(mut d: store.Declare) -> Result[(store.SeqTable[Order], store.Log[AuditEvent]), store.Error] {
    let order_codec: std.codec.Codec[Order] = std.codec.of()
    let mut seq_decl = store.declare_seq_table(mut d, "orders", order_codec)?
    let _by_buyer = store.index_one(
        mut d,
        mut seq_decl,
        "by_buyer",
        Many,
        code.describe(order_buyer),
        std.codec.key_string(),
    )?
    let orders = store.finish_seq(mut d, take seq_decl)?
    let audit_codec: std.codec.Codec[AuditEvent] = std.codec.of()
    let audit = store.declare_log(mut d, "audit", audit_codec, Keep(10000u64))?
    Ok((orders, audit))
}
```

## Tiered and Cold storage

A disk-backed (`Directory` or `Bucket`) table, log or index can exceed RAM by switching its residency on `main`:

```hirsel
fn promote_to_tiered(mut db: store.Db, collection_id: u32) -> Result[(), store.Error] waits {
    store.set_residency(mut db, collection_id, Tiered)
}
```

- **Hot vs Cold:** Dirty pages written since the last cut stay `Hot(Arc[Page])` in RAM. Cuts seal Tiered pages and blobs into immutable class-3 (`PAGE`) and class-4 (`BLOB`) packs with trailing `PACK_INDEX` frames and replace their parent edges with `Cold(PagePtr)` / `Cold(BlobRef)`.
- **Bounded pager cache:** Store carves `cache_bytes` (S3-FIFO eviction), `writer_pin_bytes`, `dirty_bytes` and `pager_task_bytes` automatically out of `resident_limit`. Each `store.reader` reserves its own pin partition inside the cache.
- **Invisible eviction & batching:** When a `run` or `look` body touches a Cold frame, the attempt aborts internally, fetches the missing frames into a private pin map, and reruns the pure body. Eviction never changes a program's result or error. Use `store.fetch_many(tx, table, keys)` to fetch multiple primary keys in one batched Cold rerun, and always pass an explicit `Some(steps)` bound to Tiered transactions and `look` calls.

## Projectors and live subscriptions

### Incremental projectors (`store.projector`)

A projector keeps derived tables current with a source `Table[K, V]`, either `Local` inside the same Store or across Places via `Follower(f)`:

1. Declare the reserved cursor table with `store.projection(mut d, "search_index")?` and register the projector with `store.projector(mut d, decl, source, Local, fold, store.cadence(), steps)?`.
2. Each `Fold` supplies three capture-free `StaticFn` callbacks (`apply`, `merge`, `drop`) over an `inert + send` environment.
3. `store.tend(mut db, limits)` advances cuts, removals and projectors in bounded quanta. Runner calls `tend` automatically on idle turns.
4. Readers inspect `store.live(store.projection_row(tx, decl)?, store.binding(source, branch))` for published generations and overlay `store.read_tail(tx, decl, source, resume, limits)` for uncommitted-to-projector head changes.
5. Projectors deliver **net** changes between versions in key order. Consumers needing every individual event should tail a `Log[V]` or `SeqTable[V]`.

### Live Runner queries

Runner queries run inside `store.look` and return `runner.Answer[R]` naming up to 16 covered spans over registered **slots**:

- Register each covered table with `runner.table_slot("notes", code.describe(note_table))?` (or `runner.slot` for multi-slot queries) and pass the slots to `runner.query` / `runner.query_as`.
- Inside the query body, `runner.table_answer("notes", tables.notes, Unbounded, Unbounded)` is shorthand for returning `()` plus one `runner.cover` span over `"notes"`.
- On every durable commit, Runner reruns only views whose read set was hit and sends keyed diffs for covered rows.

## Branches, pins and exact-version forks

### In-store branches and pins

- `store.fork(mut db, name, snap)` creates a copy-on-write branch from a `Snapshot` of the current open. Live-head forks write one `FORK` journal frame; historical-snapshot forks make a checkpoint cut.
- `store.adopt(mut db, branch)` fast-forwards `main` to `branch` if `main` has not moved since the fork (otherwise `Diverged(branch)`).
- `store.pin`, `store.set_pin`, `store.unpin` and `store.pinned` persist named snapshots in the `MANIFEST` across restarts.

### Cross-Place exact-version forks

To fork a brand-new Place from an exact commit of a parent Place:

1. Declare a label table `Table[K, store.Position]` in the parent Place's schema.
2. Inside the main-branch transaction that writes the milestone state, call `store.mark_version(mut tx, tables.labels, id)?`. The `Position` commits atomically with your rows and rolls back on abort.
3. From a read snapshot, call `runner.fork_at(p, parent_key, r, snap, tables.labels, id)?`. It returns `Some(cut)` with a `places.CutId`, or `None` if the label is absent. A label from another Store fails with `Read(Foreign)`.
4. Call `places.ensure_from(p, child_key, seed, parent_key, Cut(cut))?`. `Cut(cut)` is the `ForkAt::Cut` selector. The result is a `places.Forked` carrying the child's `Created` or `Exists` outcome and the source cut. You can also select the source main branch with `Latest`, `Version(u64)`, or `At(u64)` (recorded Unix milliseconds).

The fork reseals the selected data under a new Store identity. The child has its own writer, stream authority, and reclamation.

## Schema evolution and rehearsal

Store resolves schema changes by comparing each table's append-only stored schema list against the candidate declaration:

- **Compatible changes (zero rewrite):** Adding a field with a literal default (`bonus: u64 = 7`), appending a new enum variant last, or marking a retired field with `removed NAME: TYPE` appends a new schema number. Old rows keep their stored bytes and decode on read.
- **Drops and renames:** Declare `store.former(mut d, "sessions")?` to drop a table and its rows, or `store.renamed(mut d, "accounts", "customers")?` above `declare_table(mut d, "customers")` to keep rows under the new name. Both are idempotent once applied.
- **Rewrites and rekeys:** Use `store.evolve` with a `was` kept type to transform rows through a chain of typed hops, `store.compact` to normalize older schema numbers into one incarnation, or `store.former_table` + `store.seed_from_former` to backfill a rekeyed table.
- **Offline rehearsal gate:** Run `hirsel store rehearse DIR --release EXE` (or `--snapshot FILE` from `hirsel store snapshot`) before deploying. It prints every `resolve`, `drop`, `rename` or `refuse` (`SE101`–`SE304`) with exact remedies, plus a `rollback:` verdict stating whether the previous release can still open the Store after activation.

## Backup, restore and operator commands

- **Backup (`hirsel store backup`):** Locks an offline Directory (or routes online through a running host via `--state DIR --group NAME` without stopping the Place), verifies packs, graph and journal, seals the capture under custody, and prints `backup <store id> head <H> pointer <sequence>:<digest>`.
- **Restore (`hirsel store restore`):** Verifies a sealed backup (matching custody anchor or `--pointer`) or Bucket Place source, resolves `--target` (`latest`, version, or timestamp), and writes a reviewable plan with `--plan`. Approving the plan via `hirsel op decide` **publishes a fresh child Place** with a new random `StoreId` and immutable `RESTORE_ORIGIN` provenance. It never overwrites or rolls back the original Place in place.

| Command | Purpose |
| --- | --- |
| `hirsel store inspect SOURCE [--schema]` | List collections, index states and exact row counts beside a live writer; `--schema` prints retained declarations |
| `hirsel store stats SOURCE` | Print per-collection charged bytes, journal prefix, pins and pack inventory |
| `hirsel store rows SOURCE COLLECTION` | Dump rows in key order (`--key`, `--lo`, `--hi`, `--limit`, `--json`) |
| `hirsel store diff SOURCE --from A --to B` | Print added, removed and changed rows between two boundaries |
| `hirsel store export SOURCE --format jsonl\|csv\|parquet --out DIR` | Export collections at one read-only boundary with a manifest |
| `hirsel store verify DIR [--release EXE]` | Verify packs, checkpoint graph and journal on a copy; `--release` also checks every index against its extractors |
| `hirsel store repair DIR --release EXE` or `hirsel store repair DIR --from SRC --custody C` | Rebuild drifted/unbuilt indexes or repair damaged packs from a verified backup |
| `hirsel store backup DIR TARGET --custody C` | Capture and seal a verified backup (or `hirsel store backup --state DIR --group NAME TARGET` online) |
| `hirsel store restore --from SRC --target SEL --to DEST --plan` | Plan a point-in-time restore into a fresh child Place; execute with `hirsel op decide` |
| `hirsel store rehearse DIR --release EXE` | Preview schema evolution plan, refusals (`SE101`–`SE304`) and rollback verdict |
| `hirsel store snapshot DIR --release EXE -o FILE` | Export a row-free `CatalogSnapshot` for offline rehearsal |

---

*The two sections below extend the `notes` starter from [Places](/docs/places/).*

## Add a recovered transaction

From a Place created with `hirsel new notes --place`, inspect the toolchain packages by their aliases in `hirsel.hcfg`:

```sh
hirsel inspect store --interface
hirsel inspect runner --interface
```

The starter's `notes` query receives a read-only `store.Tx` and `Tables`. Inside `register`, `runner.table_slot("notes", code.describe(note_table))?` binds the named `"notes"` slot so `runner.query` can serve live diffs for `runner.table_answer`:

```hirsel
fn notes(tx: store.Tx, tables: Tables, take _input: ()) -> Result[runner.Answer[()], Capacity] {
    runner.table_answer("notes", tables.notes, Unbounded, Unbounded)
}
```

The starter's `write_note` receives a `runner.EventTx`. It borrows the row transaction with `runner.with_rows`, writes through `put_note`, and emits an edit event in the same atomic commit. If `put_note` returns `Error(Forbidden)` or `Error(Invalid)`, Store rolls back any staged writes and keeps only the encoded error reply on the caller's stream:

```hirsel
fn write_note(
    mut tx: runner.EventTx,
    tables: Tables,
    caller: runner.Caller,
    take edit: Edit,
) -> Result[u32, EditError] {
    let id = runner.with_rows(
        mut tx,
        scoped fn(mut rows: store.Tx) -> Result[u32, EditError] {
            put_note(mut rows, tables, caller, edit)
        },
    )?
    runner.emit(mut tx, edit_feed(), (), edit) ?=> |_| Store
    Ok(id)
}
```

To save a row without emitting an event, add `save_note` to `main.hirsel`. `runner.transact_recovered` supplies `mut store.Tx` directly, binds retries to the caller's stream position and request digest, and waits for `store.durable` before releasing the reply or subscription diff:

```hirsel
fn save_note(
    mut tx: store.Tx,
    tables: Tables,
    caller: runner.Caller,
    take edit: Edit,
) -> Result[u32, EditError] {
    put_note(mut tx, tables, caller, edit)
}
```

Inside `register`, add this call alongside the existing registrations (the last two arguments set the entry's byte and step budgets):

```text
runner.transact_recovered(
    mut entries,
    code.describe(save_note),
    65536u64,
    runner.DEFAULT_STEPS,
)?
```

In `web/dist/app.js`, change `session.api.call.modules.main.entries.write_note` to `session.api.call.modules.main.entries.save_note`. Stop `hirsel dev` if running, run `hirsel check`, and start `hirsel dev` to regenerate the browser SDK. Open the loopback sign-in link in two tabs and save a note in one; the other tab's `notes` subscription updates once the commit is durable.

Note that the starter caps `Edit.text` at 16,384 bytes, above `store.INLINE_VALUE_MAX` (1,022 bytes), so longer notes spill transparently to out-of-line `BLOB` frames without any schema change.

## Serve a static file from the Place

Create `web/dist/version.txt`:

```sh
printf '%s\n' 'notes v1' > web/dist/version.txt
```

In `main.hirsel`, add this branch at the start of `asset`, the route selector for the starter's `web/dist` directory:

```hirsel
fn asset(path: Bytes) -> Option[assets.SiteAsset] {
    if path == b"/version" {
        return Some(assets.SiteAsset(name: "version.txt", content_type: "text/plain; charset=utf-8"))
    }
    None
}
```

Restart `hirsel dev` and open `/version` at the loopback address it prints. The response is `notes v1`, while `/version.txt` returns 404 because `asset` maps only `/version` to that file.
