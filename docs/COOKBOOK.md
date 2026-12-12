# Hirsel cookbook

Checked recipes for the programs and libraries introduced in the [Primer](PRIMER.md).
Read this guide for your installed version with `hirsel docs show guide/cookbook`
or `hirsel explain cookbook`. Use `hirsel inspect --std --interface` to check signatures.

## 1. CLI configuration with `Args` and `Env`

`std.config` reads flags from `Args` and environment variables from an optional `Env`
grant in a single pass. Every key (`APP_PORT`) maps automatically to one CLI flag
(`--app-port` <!-- doc-ref: external -->). `std.config.finish` collects errors up to the
configured cap (collapsing further errors into `More(n)`) while including no environment
values or flag values in diagnostics.

```hirsel
type Settings {
  host: String,
  port: u16,
  verbose: bool,
  inputs: List[String]
}

fn load_settings(env: Env, argv: Args) -> Result[Settings, String] {
  let mut r = std.config.new(Some(env), argv, 4)
  let host = std.config.string_or(mut r, "APP_HOST", "127.0.0.1")
  let port = std.config.port_or(mut r, "APP_PORT", 8080)
  let verbose = std.config.bool_or(mut r, "APP_VERBOSE", false)
  let inputs = std.config.positionals(mut r, 0, 8)
  match std.config.finish(take r) {
    Ok(()) => Ok(Settings(host: take host, port: port, verbose: verbose, inputs: take inputs)),
    Error(errors) => {
      let mut text = string.new()
      std.config.push_errors(mut text, errors)
      Error(take text)
    },
  }
}

pub fn main(env: Env, argv: Args, out: Stdout) -> Result[(), String] waits {
  let cfg = load_settings(env, argv)?
  let line = "\(cfg.host):\(cfg.port)\n"
  let _ = stdout.write(out, line)
  Ok(())
}
```

Run with explicit grants for `Env` and `Stdout`:

```sh
hirsel run --grant 'Env=APP_HOST,APP_PORT,APP_VERBOSE' --grant Stdout -- --app-port 9000 --app-verbose
```

## 2. Files, confined directories, and bounded reads

Every filesystem operation goes through a `Dir` capability granted with `--dir`. Use
`std.dir.narrow` to attenuate authority to a subdirectory before handing it to helper code.
To cap untrusted file sizes before decoding, read into a fixed-capacity buffer with
`std.file.read_into` plus a one-byte probe (since `std.file.read_string` grows to EOF, and
`isolate` wraps non-waiting pure work such as `bound bytes` transforms):

```hirsel
type ReadLimitError = Io(IoError) | TooLarge(u64) | NotUtf8

fn read_string_at_most(d: Dir, path: String, max_bytes: u64) -> Result[String, ReadLimitError] waits {
  let mut file = std.file.open(d, path, Read) ?=> Io
  let mut data: Bytes = list.with_capacity(max_bytes)
  while list.len(data) < max_bytes {
    let n = std.file.read_into(mut file, mut data) ?=> Io
    if n == 0 {
      break
    }
  }
  let mut extra: Bytes = list.with_capacity(1)
  let more = std.file.read_into(mut file, mut extra) ?=> Io
  if more != 0 {
    return Error(TooLarge(max_bytes))
  }
  std.file.close(take file) ?=> Io
  match string.from_utf8(take data) {
    Ok(take text) => Ok(take text),
    Error(_) => Error(NotUtf8),
  }
}

fn write_and_read(root: Dir, max_bytes: u64) -> Result[String, ReadLimitError] waits {
  let _ = std.dir.create_dir(root, "data")
  let sub = std.dir.narrow(root, "data") ?=> Io
  std.file.write(sub, "greeting.txt", b"hello from hirsel\n") ?=> Io
  read_string_at_most(sub, "greeting.txt", max_bytes)
}

fn bounded_copy(input: String, limit: u64) -> bool {
  match isolate(fn() -> Result[String, Capacity] {
    bound bytes limit { string.from(input) }
  }) {
    Ok(Ok(Ok(_))) => true,
    _ => false,
  }
}

@test
fn directory_round_trip(files: Dir) -> Result[(), ()] waits {
  let text = result.unwrap(write_and_read(files, 64))
  if text != "hello from hirsel\n" {
    fail("unexpected file contents")
  }
  match write_and_read(files, 8) {
    Error(TooLarge(8)) => {},
    _ => fail("expected TooLarge(8)"),
  }
  if !bounded_copy(text, 256) || bounded_copy(text, 8) {
    fail("unexpected byte bound verdict")
  }
  Ok(())
}
```

Put `Dir(".")` in the `tests` `grants` list of `hirsel.hcfg`, then run `hirsel test`. Each test starts in an empty temporary folder so file writes stay isolated.

### Release a lock on every exit

A resource guard owns the handle it needs for cleanup. If `host.sync` returns an
error, `?` exits and the guard's finalizer unlocks the file. The finalizer also
runs on raised failure and cancellation. On success, `close(take guard)`
consumes the guard and returns the close result. The whole destructure ends the
guard without running its finalizer, and closing the handle releases the lock.

```hirsel
resource type LockedFile { handle: HostFile } drop(guard) {
  let _ = host.unlock(mut guard.handle)
}

type SyncError = Io(IoError) | Busy | GuardCapacity(Capacity)

fn close(take guard: LockedFile) -> Result[(), IoError] waits {
  let LockedFile(handle: take handle) = take guard
  host.close(take handle)
}

fn sync_exclusive(dir: Dir, path: String) -> Result[(), SyncError] waits {
  let mut handle = std.file.open(dir, path, ReadWrite) ?=> Io
  if !(host.try_lock(mut handle) ?=> Io) {
    return Error(Busy)
  }
  let mut guard = LockedFile(handle: take handle) ?=> |(capacity, _)| GuardCapacity(capacity)
  host.sync(mut guard.handle) ?=> Io
  close(take guard) ?=> Io
  Ok(())
}
```

### Decode a request inside `isolate`

Keep transport reads and writes in the session owner. Lend the decoder immutable input
and keep its cursor inside the non-waiting body. Return the complete header and consumed
length together. Only then advance the owner's buffer or publish an event.

```hirsel
fn length_prefix(input: Bytes) -> Result[Result[Option[(u8, u64)], Causes], Capacity] {
  isolate(fn() -> Option[(u8, u64)] {
    if list.len(input) < 1 {
      return None
    }
    Some((input[0], 1u64))
  })
}
```

`Error(capacity)` means entry could not reserve a cause cell and the decoder never ran.
`Ok(Ok(value))` returns the decoder's own outcome, including an incomplete header or
protocol refusal. `Ok(Error(causes))` gives the owner the failure kinds and sites after
the body cleans up. If the failure used the task's primary cause cell, the reserved cell
replaces it. Dropping the diagnostic refunds the original cell to its payer. Checked
arithmetic and indexing retain their usual failure semantics.

For a request-local timeout, put `isolate` inside the request's `bound steps` scope and
fund that scope with an outer `bound bytes`. Exhaustion passes through `isolate` to the
current step bound. Cancellation reaches the task's joiner. A shared execution stop ends
both sessions. See the [MoQ receiver](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/moq/data_rx.hirsel) and
[FAIL-16](spec/failure.md#fail-16-isolation).

## 3. HTTP server, parameterized router, and JSON responses

`std.router` matches literal paths and `{name}` captures without overlapping ambiguity.
Inside a handler, `std.http.capture(req, "id")` returns a scoped view tied to `req`, and
`std.json.write` renders JSON directly into an owned `String` buffer.

```hirsel
fn health(
  req: std.http.Request,
  scratch: Region,
  mut out: std.http.Responder,
  state: ()
) -> Result[std.http.Outcome, std.http.HandlerError] {
  Ok(Reply(std.http.response(200, b"{\"ok\":true}", true)?))
}

fn user_by_id(
  req: std.http.Request,
  scratch: Region,
  mut out: std.http.Responder,
  state: ()
) -> Result[std.http.Outcome, std.http.HandlerError] {
  let Some(id) = std.http.capture(req, "id") else {
    return Ok(Reply(std.http.response(400, b"missing id", true)?))
  }
  let mut json_text = string.new()
  std.json.write(mut json_text, false, fn(w, mut text) {
    std.json.object(w, mut text, 0, fn(member, mut object_text, mut items) {
      std.json.field_string(member, mut object_text, mut items, "id", id)
    })
  })
  Ok(Reply(std.http.response(200, string.into_bytes(take json_text), true)?))
}

type ServerJob: send {
  listener: Listener,
  clock: Clock,
  tasks: Tasks,
    errors: Stderr
}

fn serve_api(take job: ServerJob) waits {
  let ServerJob(listener: take listener, clock: c, tasks: tasks, errors) = take job
  let listeners: List[Listener] = [take listener]
  let mut builder: std.router.Builder[()] = std.router.builder()
  result.unwrap(std.router.add(mut builder, "GET", "/health", std.router.raw(health)))
  result.unwrap(std.router.add(mut builder, "GET", "/users/{id}", std.router.raw(user_by_id)))
  let routes = result.unwrap(std.router.build(take builder))
  let cfg = std.http.defaults()
  result.unwrap(std.http.serve(Listeners(take listeners, None), c, tasks, errors, take cfg, take routes, ()))
}

@test
fn routes_user_json(n: Net, c: Clock, tasks: Tasks, errors: Stderr) -> Result[(), ()] waits {
  let (take listener, addr) = result.unwrap(host.listen(n, std.net.localhost(0), 8))
  let server = task.spawn(tasks, bytes 16777216, ServerJob(listener: take listener, clock: c, tasks: tasks, errors), serve_api)
  let deadline = clock.deadline_after_ms(host.mono_ns(c), 5000)
  let req = std.http_client.Request(method: "GET", target: "/users/ada", headers: list.new(), body: Fixed(0))
  let mut client = result.unwrap(std.http_client.dial(n, addr, "127.0.0.1", c, req, deadline))
  result.unwrap(std.http_client.finish_request(mut client, 1024))
  if std.http_client.status(std.http_client.head(client)) != 200 {
    fail("expected 200")
  }
  let mut body: Bytes = list.with_capacity(32)
  while result.unwrap(std.http_client.read(mut client, mut body)) != 0 {}
  if body != b"{\"id\":\"ada\"}" {
    fail("unexpected JSON body")
  }
  std.http_client.close(take client)
  let _ = task.cancel_join(take server)
  Ok(())
}
```

Configure loopback listen and connect permissions in the `tests` block of `hirsel.hcfg`. That gives your test server and client a local socket pair without opening external network access.

```hcfg
tests: Some(Tests(
    sources: [],
    root_limit: Some(67108864),
    grants: [
        Clock,
        Tasks,
        Stderr,
        Net(Listen(cidr: "127.0.0.1/32", first_port: 0, last_port: 65535)),
        Net(Connect(cidr: "127.0.0.1/32", first_port: 1, last_port: 65535)),
    ],
    runs: [],
)),
```

### An HTTP server and client test

Replace `main.hirsel`, empty `tests.hirsel`, and remove the manifest's `program` field.
The test connects to the ephemeral port returned by `host.listen`.

```hirsel
fn hello(req: std.http.Request, scratch: Region, mut out: std.http.Responder, state: ()) -> Result[std.http.Outcome, std.http.HandlerError] {
    Ok(Reply(std.http.response(200, b"hello", true)?))
}

type Server: send {
    listener: Listener,
    clock: Clock,
    tasks: Tasks,
    errors: Stderr
}

fn serve(take job: Server) waits {
    let Server(listener: take listener, clock: c, tasks, errors) = take job
    let mut listeners: List[Listener] = list.new()
    list.push(mut listeners, take listener)
    let mut builder: std.router.Builder[()] = std.router.builder()
    result.unwrap(std.router.add(mut builder, "GET", "/", std.router.raw(hello)))
    let routes = result.unwrap(std.router.build(take builder))
    let cfg = std.http.defaults()
    result.unwrap(std.http.serve(Listeners(take listeners, None), c, tasks, errors, take cfg, take routes, ()))
}

pub fn main(n: Net, c: Clock, tasks: Tasks, errors: Stderr) -> Result[(), Exit] waits {
    let (take listener, _) = result.unwrap(host.listen(n, std.net.localhost(8080), 8))
    serve(Server(listener: take listener, clock: c, tasks, errors))
    Ok(())
}

@test
fn get_hello(n: Net, c: Clock, tasks: Tasks, errors: Stderr) -> Result[(), ()] waits {
    let (take listener, addr) = result.unwrap(host.listen(n, std.net.localhost(0), 8))
    let server = task.spawn(tasks, bytes 16777216, Server(listener: take listener, clock: c, tasks, errors), serve)
    let deadline = clock.deadline_after_ms(host.mono_ns(c), 5000)
    let req = std.http_client.Request(method: "GET", target: "/", headers: list.new(), body: Fixed(0))
    let mut client = result.unwrap(std.http_client.dial(n, addr, "127.0.0.1", c, req, deadline))
    result.unwrap(std.http_client.finish_request(mut client, 1024))
    if std.http_client.status(std.http_client.head(client)) != 200 {
        fail("expected 200")
    }
    let mut body: Bytes = list.with_capacity(16)
    while result.unwrap(std.http_client.read(mut client, mut body)) != 0 {}
    if body != b"hello" {
        fail("wrong response body")
    }
    std.http_client.close(take client)
    let _ = task.cancel_join(take server)
    Ok(())
}
```

In the test manifest, port zero requests an ephemeral port, so the loopback Listen grant
covers `0-65535` and Connect covers `1-65535`:

```hcfg
tests: Some(Tests(
    sources: [],
    root_limit: Some(67108864),
    grants: [
        Clock,
        Tasks,
        Stderr,
        Net(Listen(cidr: "127.0.0.1/32", first_port: 0, last_port: 65535)),
        Net(Connect(cidr: "127.0.0.1/32", first_port: 1, last_port: 65535)),
    ],
    runs: [],
)),
```

```sh
hirsel test
hirsel run --grant Clock --grant Tasks --grant Stderr --grant 'Net=Listen 127.0.0.1/32 8080-8080'
```

## 4. Store: typed table, secondary index, and transactions

Bind `store@1` in `hirsel.hcfg` by adding `("store", Toolchain(package: "store", major: 1, authority: []))` to `dependencies`. Declare tables and secondary indexes in a `store.declare` block, seal the schema, write rows atomically through `store.run`, and query snapshots with `store.get` and `store.find`. For durable on-disk storage, pass a `Dir` capability to `store.open(tasks, dir, clock, random, opts)`.

If an operation refuses a request and still needs to record a state change,
return the refusal inside `Ok`. For example, put the spent marker in the
transaction and return `Ok(CeremonySpent)`. Read that value from `Committed`
and await its ticket if the marker must survive a crash before you report the
refusal. Returning `Error` from the body discards the marker.

```hirsel
type Account: send {
  id: u64,
  owner: String,
  tier: u64
}

fn account_put(a: Account, out: std.codec.Sink) -> Result[(), std.codec.EncodeError] {
  std.codec_sink.write_u64(a.id, out)
  std.codec_sink.write_u64(a.tier, out)
  std.codec_sink.write_string(a.owner, out)
}

fn account_take(b: Bytes, mut at: u64) -> Result[Account, std.codec.DecodeError] {
  let id = std.codec.take_u64(b, mut at)?
  let tier = std.codec.take_u64(b, mut at)?
  let owner = std.codec.take_string(b, mut at)?
  Ok(Account(id: id, owner: take owner, tier: tier))
}

fn account_schema(mut s: std.codec.Schema, dict: std.codec.Codec[Account]) -> Result[(), std.codec.EncodeError] {
  std.codec.define(mut s, "cookbook.Account", 0)?
  if std.codec.record(mut s, 3)? {
    return Ok(())
  }
  std.codec.field(mut s, "id")?
  std.codec.schema_u64(mut s)
  std.codec.field(mut s, "tier")?
  std.codec.schema_u64(mut s)
  std.codec.field(mut s, "owner")?
  std.codec.schema_string(mut s)
  std.codec.close(mut s)
  Ok(())
}

fn account_codec() -> std.codec.Codec[Account] {
  std.codec.make(code.describe(account_put), code.describe(account_take), code.describe(account_schema), 16)
}

fn account_tiers(key: u64, a: Account) -> Result[List[u64], Capacity] {
  let mut keys: List[u64] = list.new()
  list.push(mut keys, a.tier)
  Ok(take keys)
}

@test
fn store_table_and_index(clock: Clock, random: Random) -> Result[(), store.Error] waits {
  let opts = store.writer_opening(Memory, 67108864u64, store.default_settings())
  let mut db = store.memory(clock, random, opts)?

  let mut d = store.declare(db, Migrate)?
  let mut td = store.declare_table_with(mut d, "accounts", std.codec.key_u64(), account_codec())?
  let by_tier = store.index(mut d, mut td, "by_tier", Many, code.describe(account_tiers), std.codec.key_u64())?
  let accounts = store.finish(mut d, take td)?
  let _ = store.seal(mut db, take d)?

  let saved = store.run(mut db, None, store.copy_env(accounts), fn(mut tx, tbl) -> Result[(), store.Error] {
    store.put(mut tx, tbl, 1, Account(id: 1, owner: "ada", tier: 2))?
    store.put(mut tx, tbl, 2, Account(id: 2, owner: "grace", tier: 1))
  })?
  let Committed(_) = take saved else {
    fail("transaction did not commit")
  }

  let snap = store.snapshot(db)
  let r = store.reader(db)?
  let Some(ada) = store.get(r, snap, accounts, 1)? else {
    fail("missing account 1")
  }
  if ada.owner != "ada" {
    fail("wrong owner")
  }
  let mut rows = store.find(r, snap, by_tier, Included(2), Included(2))?
  let Some((found_id, _)) = store.next(r, mut rows)? else {
    fail("missing indexed row for tier 2")
  }
  if found_id != 1 {
    fail("wrong indexed account")
  }
  store.close(take db)
}
```

Include `("store", Toolchain(package: "store", major: 1, authority: []))` in `dependencies` and put `Clock` and `Random` in `tests`'s `grants` in `hirsel.hcfg`.

### Read several primary keys together

Pass keys for one table to `store.fetch_many` inside a `store.look` or
`store.run` body. The result has one slot per input key in input order.
Missing rows give `None`. Repeated keys get repeated slots.

```hirsel
fn read_quotas(r: store.Reader, snap: store.Snapshot, quotas: store.Table[u64, u64], steps: u64) ->
    Result[store.Looked[Result[List[Option[u64]], store.Error]], store.Error] waits {
  store.look(r, snap, Some(steps), store.copy_env(quotas), fn(tx, table) -> Result[List[Option[u64]], store.Error] {
    let ids: List[u64] = [41u64, 7u64, 41u64]
    store.fetch_many(tx, table, ids)
  })
}
```

A `Seen` outcome holds the lookup result in `value`. The Tiered store batches
Cold misses across all keys. When the demand fits the pin partition, the body
reruns once for that batch. The read log still records each key lookup. Choose
an explicit step bound for a Tiered transaction. [Store specification](../core/programs/store/STORE-SPEC.md#133-execution-the-touched-page-counter-and-abort-and-rerun)

Before you deploy a release that changes a stored type, run `hirsel store rehearse DIR --release EXE` on the offline store. It prints the evolution plan and changes nothing. A change Store cannot read old rows through is a `refuse` line that names the field and the fix. Adding `bonus: u64` to `Account` without a default prints:

```text
refuse SE102 accounts Account.bonus: a declared field is not stored and has no default (stored schema 0, 2 rows, declared u64); remedy: give the field a literal default, `NAME: TYPE = LITERAL`
```

With `bonus: u64 = 7` the same rehearsal prints:

```text
resolve accounts: value schema 1 appended, 2 rows keep their stored schemas
rollback: the previous release is refused this store after activation: SE101 accounts Account.bonus
```

Old rows read `bonus` as 7 and are not rewritten. The `rollback:` line says whether the release you are replacing can still open the store afterwards: here it cannot, because it does not declare `bonus`. Read it before you activate. `store.plan_evolution` returns the same plan as a value.

A stored table your schema no longer declares is refused as SE201 until the schema says what became of it. Write `store.former(mut d, "sessions")?` to delete the table and its rows, or `store.renamed(mut d, "accounts", "customers")?` above the `declare_table` of `"customers"` to keep the rows under the new name.

Each declaration applies only if the Store still has the old table. Keep it until every Store has received the change. The rehearsal prints what they will do:

```text
drop table sessions: 41 rows deleted
rename table accounts to customers
```

A schema that states a table as former and also declares it is refused as SE203, and a store that holds both names of a rename is refused as SE204 with nothing merged or deleted.

A change old rows cannot be read through, such as a field that is now computed from others, is a hop. Keep the old type under a new name with `was` naming where its rows were stored, write a function from it to the new type, and state it above the declaration:

```hirsel
type AccountV1: codec was app.Account { owner: String, cents: u64 }
type Account: codec { owner: String, cents: u64, dollars: u64 }

fn account_v1(mut _reads: store.Lookup, _env: (), take old: AccountV1) -> Result[Account, Capacity] {
    let AccountV1(owner: take owner, cents) = take old
    Ok(Account(owner: take owner, cents: cents, dollars: cents / 100))
}

fn declare_accounts(mut d: store.Declare) -> Result[store.Table[u64, Account], store.Error] {
    store.evolve(mut d, "accounts", store.read_list(0, list.new()), (), code.describe(account_v1))?
    let accounts: store.TableDecl[u64, Account] = store.declare_table(mut d, "accounts")?
    store.finish(mut d, take accounts)
}
```

A hop that reads nothing lists no reads. A store whose `accounts` rows are `AccountV1` has every row carried through the hop and written once, in the release's schema commit, as one schema number. A store already at `Account`, or a fresh one, is left alone, so the line stays for as long as any store may still hold the old shape. Hops chain: a third release adds a `store.evolve` line for `account_v2` from `AccountV2 was app.Account`, and a store at either earlier shape reaches the newest. `store.compact(mut d, "accounts")?` rewrites a table that holds several schema numbers into one with no hop. The rehearsal prints `backfill accounts (evolve): read 41, wrote 41`. Two hops that read the stored shape are SE207, and a line that never reaches the declared type is SE208.

A table filled from another one, or a table under a new key, is a seed. State each table it fills with `store.seed_target` and the seed with `store.seed_from`, above their declarations; the fold runs once for each source row and emits target rows:

```hirsel
type Grant: codec { org: u64 }
type Org: codec { owner: String }
type Owners: send { owners: store.Target[String, u64], orgs: store.Table[u64, Org] }

fn owner_of(mut out: store.Seed, mut reads: store.Lookup, env: Owners, grant: u64, take g: Grant) ->
    Result[(), store.Error] {
    // one point read of the grant's org, as the store held it before this release
    let Some(org) = store.look_table(mut reads, env.orgs, g.org)? else {
        return Ok(())
    }
    store.emit(mut out, env.owners, org.owner, grant)
}

// Call after declaring "grants" and "orgs".
fn declare_owners(mut d: store.Declare, grants: store.Table[u64, Grant], orgs: store.Table[u64, Org]) ->
    Result[store.Table[String, u64], store.Error] {
    let owners = store.seed_target(mut d, "owners", std.codec.key_string(), std.codec.of_u64())?
    let mut filled: List[store.Owned] = list.new()
    list.push(mut filled, store.owns(owners))
    let mut read: List[store.ReadHandle] = list.new()
    list.push(mut read, store.reads_table(orgs))
    store.seed_from(mut d, "owners-from-grants", grants, filled, store.read_list(1, read),
        Owners(owners: take owners, orgs: clone(orgs)), code.describe(owner_of))?
    let table: store.TableDecl[String, u64] = store.declare_table(mut d, "owners")?
    store.finish(mut d, take table)
}
```

A store that holds `grants` rows and no `owners` table gets `owners` built from them in the release's schema commit; a store that already holds `owners`, or no grants, is left alone. Two grants may write one owner only with equal values: different values refuse the release as SE303 with both grant keys and the owner key. To change a table's key, state the old shape with `store.former_table(mut d, "pairs", old_key, old_value)` and seed the new `pairs` from it with `store.seed_from_former`; the seed drops the old table in the same commit. The rehearsal prints `backfill owners (seed owners-from-grants): read 41, wrote 40`.

A hop or fold reads other collections only through its statement's list: a table or cell declared above it, a `store.former_table`, or a Public `Unique` index, each by point and as the store held it before the release. Anything else on the list (a `Many` index, a seed's target, a table this release creates) refuses the release as SE213 with the rule, and a source row that makes more reads than the list's per-row count refuses it as SE304 with that row's key.

A Runner call's reply is bounded by its entry's `reply_max`, 8,192 B by default. A call whose reply can be larger is registered inside `runner.with_reply_max(mut r, 40960u64, register)` (at most `runner.REPLY_CEILING`); a reply over the bound answers `Failed(ReplyMax(ReplyOver{reply_max, size: reply size + 32}))`, which is distinct from `OutOfBytes`, the body's own memory running out. Keep views outside that scope, because each view's bound is reserved in every session that subscribes to it (RUNNER-SPEC §1.1).

Each served `transact` call is a `wire.call` span with a `store.txn` child per attempt (RUNNER-SPEC §Telemetry). To add a field to the attempt, start the Place's names from `let mut names = runner.runner_names()`, so they are numbered after the Runner's, register `let items = std.telemetry.name(mut names, "cart.items")` and, in the body, `if let Some(s) = runner.scope(tx) { std.telemetry.annotate(s, items, Uint(n)) }`. The record holds `n`, never the argument or reply bytes, and a rerun attempt writes its own.

## 5. Task fan-out over channels and isolated units

Tasks within a unit share nothing except values moved through `task.spawn`, channels, and
`Arc`. For separate memory budgets, use `task.spawn_unit` with `cross` payload and result
types. Use `Shared[T]` to share immutable values between units.

```hirsel
type Work: send {
  input: Receiver[u64],
  output: Sender[u64]
}

fn worker(take w: Work) -> u64 waits {
  let mut done: u64 = 0
  while let Ok(x) = channel.receive(w.input) {
    match channel.send(w.output, x * x) {
      Ok(()) => { done += 1 },
      Error(_) => break,
    }
  }
  done
}

fn sum_unit(take xs: List[u64]) -> u64 {
  let mut total: u64 = 0
  for x in xs { total += x }
  total
}

@test
fn fan_out_and_unit(tasks: Tasks) -> Result[(), ()] waits {
  let (tx_in, rx_in): (Sender[u64], Receiver[u64]) = channel.new(4)
  let (tx_out, rx_out): (Sender[u64], Receiver[u64]) = channel.new(4)
  let h = task.spawn(tasks, bytes 8192, Work(input: take rx_in, output: take tx_out), worker)

  for n in 1u64 .. 5 {
    result.unwrap(channel.send(tx_in, n))
  }
  drop(take tx_in)

  let mut squares: List[u64] = list.new()
  while let Ok(v) = channel.receive(rx_out) {
    list.push(mut squares, v)
  }
  if result.unwrap(task.join(take h)) != 4 {
    fail("expected 4 items")
  }

  let helper = result.unwrap(task.spawn_unit(tasks, bytes 8192, take squares, sum_unit))
  if result.unwrap(task.join(take helper)) != 30 {
    fail("expected 1 + 4 + 9 + 16 = 30")
  }
  Ok(())
}
```

For the channel fan-out recipe, list `Tasks` in `tests`'s `grants` in `hirsel.hcfg`, then run `hirsel test`.

### What crosses between units

Values sent through `conn.send` or moved into `task.spawn_unit` follow one transfer table:

| Type | Transfer across units | Notes |
| --- | --- | --- |
| `Bytes`, `String`, `List[T: cross]` | Copied, charged to the receiving unit's limit | Independent storage in each unit ([CONC-15](spec/tasks.md#conc-15-units)) |
| `Shared[Bytes]` / `Shared[T]` | Live zero-copy holder; payload stays charged to its home unit | Replays: foreign `Shared[Bytes]` and nested-owner `Shared[T]` payloads unpack from `BLOB_STREAM` into per-unit stand-in nodes ([recording](recording.md#replay-of-a-run-with-helpers)) |
| Whole native plain TCP `Socket` / `Listener` | Movable across units | Split after transfer inside the receiving unit |
| `ReadHalf` / `WriteHalf`, TLS sockets, virtual-provider sockets/listeners | Refused with `UnitSocket` | Run stop ([FAIL-15](spec/failure.md#fail-15-run-stops)) |

### Transport-owner unit handing plain TCP sockets to workers

Accept connections in one unit and forward each whole plain TCP `Socket` over a `conn` to a worker unit. An `Inbox` stays in the unit that creates it while `Client` is `cross`, so the worker creates its `Inbox[Socket]` and sends its `Client[Socket]` back to the transport owner:

```hirsel
fn socket_worker(take reply: Client[Client[Socket]]) -> u64 waits {
  let (tx, inbox): (Client[Socket], Inbox[Socket]) = result.unwrap(conn.new(8, bytes 0))
  let _ = conn.send(reply, take tx)
  drop(take reply)
  let mut handled: u64 = 0
  while let Ok(take s) = conn.receive(inbox) {
    let (r, _w) = net.split(take s)
    let mut read = take r
    let mut buf: Bytes = list.with_capacity(256)
    let _ = host.recv_bounded(mut read, mut buf, 256, Never)
    handled += 1
  }
  handled
}

fn accept_and_hand_off(
  tasks: Tasks,
  mut listener: Listener,
  count: u64,
) -> Result[u64, NetError] waits {
  let (boot_tx, boot_rx): (Client[Client[Socket]], Inbox[Client[Socket]]) =
    result.unwrap(conn.new(1, bytes 0))
  let worker = result.unwrap(task.spawn_unit(tasks, bytes 65536, take boot_tx, socket_worker))
  let worker_tx = result.unwrap(conn.receive(boot_rx))
  for _ in 0u64 .. count {
    let (take s, _peer) = host.accept(mut listener, Never)?
    let _ = conn.send(worker_tx, take s)
  }
  drop(take worker_tx)
  Ok(result.unwrap(task.join(take worker)))
}
```

### Zero-copy `Shared[Bytes]` fan-out to N units

Wrap an immutable buffer once in `Shared[Bytes]` and send cloned holders to multiple units without copying the payload:

```hirsel
fn byte_len_unit(take buf: Shared[Bytes]) -> u64 {
  list.len(buf)
}

fn fan_out_bytes(tasks: Tasks, take payload: Bytes, workers: u64) -> u64 waits {
  let shared_buf: Shared[Bytes] = shared.new(take payload)
  let mut handles: List[Task[u64]] = list.new()
  for _ in 0u64 .. workers {
    let h = result.unwrap(task.spawn_unit(tasks, bytes 4096, shared.share(shared_buf), byte_len_unit))
    list.push(mut handles, take h)
  }
  let mut total: u64 = 0
  for take h in handles {
    total += result.unwrap(task.join(take h))
  }
  total
}
```

### Pass a synchronous function to a waiting callback

Declare `waits` on the callback type if implementations may wait. A synchronous
function fits that type with its own declaration left unmarked. A call through the
callback type still requires a waiting caller.

```hirsel
fn initial_count() -> u64 {
  7
}

fn read_count(read: fn() -> u64 waits) -> u64 waits {
  read()
}

fn starting_count() -> u64 waits {
  read_count(initial_count)
}
```

## 6. Deterministic `sim` clock/network testing and property laws

Hirsel's virtual providers (`provide.net`, `std.sim.world`, `std.sim.net`) simulate
fragmented packets, latency, and virtual time with zero host sockets and full seed
determinism. Read the active campaign seed with `std.sim.world.test_seed(env)` so
`--sim --seeds N` sweeps distinct seeds, and pair simulated tests with `std.prop` laws to
fuzz and shrink counterexamples.

```hirsel
type SimLink: send {
  port: Served[NetOp],
  clock: Clock,
  plan: std.sim.world.Plan,
  tasks: Tasks,
  network: Net
}

fn drive_clock(take w: std.sim.world.World) waits {
  let mut world = take w
  std.sim.world.run(mut world)
}

fn serve_net(take link: SimLink) waits {
  let SimLink(port: take port, clock: c, plan: take initial, tasks, network) = take link
  let mut plan = take initial
  let cfg = std.sim.net.Config(queue_bytes: 64, fragment_bytes: 4, latency_ns: 1_000_000)
  let net_sim = std.sim.net.new(cfg)
  let _ = std.sim.net.serve(tasks, network, net_sim, mut plan, c, take port)
}

fn send_all(mut wr: WriteHalf, data: Bytes) waits {
  let end = list.len(data)
  let mut at: u64 = 0
  while at < end {
    let n = result.unwrap(host.send_pair(mut wr, list.slice(data, at, end), b"", Never))
    if n == 0 {
      fail("peer closed during send")
    }
    at += n
  }
}

fn recv_exact(mut rd: ReadHalf, count: u64) -> Bytes waits {
  let mut buf: Bytes = list.with_capacity(count)
  while list.len(buf) < count {
    let need = count - list.len(buf)
    if result.unwrap(host.recv_bounded(mut rd, mut buf, need, Never)) == 0 {
      fail("unexpected EOF")
    }
  }
  take buf
}

fn echo_once(take l_in: Listener) waits {
  let mut listener = take l_in
  let (stream, _) = result.unwrap(host.accept(mut listener, Never))
  let (rd_in, wr_in) = net.split(take stream)
  let mut rd = take rd_in
  let mut wr = take wr_in
  let msg = recv_exact(mut rd, 5)
  send_all(mut wr, msg)
}

@test
fn simulated_network_round_trip(tasks: Tasks, env: Env) -> Result[(), ()] waits {
  let seed = match std.sim.world.test_seed(env) {
    Some(n) => n,
    None => 42,
  }
  let (w_in, c) = std.sim.world.new(seed, 0, 0)
  let mut world = take w_in
  let plan = std.sim.world.detach(mut world)
  let (n, port) = provide.net(bytes 16384)

  let clock_task = task.spawn(tasks, bytes 65536, take world, drive_clock)
  let net_task = task.spawn(tasks, bytes 262144, SimLink(port: take port, clock: c, plan: take plan, tasks, network: n), serve_net)

  let (listener, addr) = result.unwrap(host.listen(n, std.net.localhost(0), 4))
  let peer = task.spawn(tasks, bytes 65536, take listener, echo_once)

  let client = result.unwrap(host.connect(n, addr, Never))
  let (rd_in, wr_in) = net.split(take client)
  let mut rd = take rd_in
  let mut wr = take wr_in
  send_all(mut wr, b"hello")

  let reply = recv_exact(mut rd, 5)
  assert(reply == b"hello")
  let _ = task.join(take peer)
  let _ = task.cancel_join(take net_task)
  let _ = task.cancel_join(take clock_task)
  Ok(())
}

fn show_pair(p: (u64, u64), mut out: String) {
  string.push(mut out, "\(p.0)")
  string.push(mut out, ",")
  string.push(mut out, "\(p.1)")
}

@test
fn law_addition_commutes() -> Result[(), ()] {
  let gen = std.prop.make(fn(mut s: std.prop.Source) -> (u64, u64) {
    (std.prop.below(mut s, 1000), std.prop.below(mut s, 1000))
  }, show_pair)
  std.prop.check(std.prop.config(), gen, fn(p: (u64, u64)) -> Result[(), String] {
    assert(p.0 + p.1 == p.1 + p.0)
    Ok(())
  })
}
```

For the simulation recipe, include `Tasks` and `Env(["HIRSEL_TEST_SIM_SEED"])` in `tests`'s `grants`, then run `hirsel test --sim --seeds 100`.

```sh
hirsel test --sim --seeds 10 --filter simulated_network_round_trip
hirsel test --laws
```

### A test with a simulated clock

A virtual clock starts at a reading you choose. `clock.deadline_after_ms` takes an absolute
monotonic reading in nanoseconds and a duration in milliseconds.
`clock.deadline_after_ms(2_000_000, 5)` returns `7_000_000`. This test advances the clock to
the next pending deadline without sleeping on the host.

```hirsel
fn wait(take c: Clock) -> u64 waits {
    host.sleep_until(c, clock.deadline_after_ms(host.mono_ns(c), 5))
    host.mono_ns(c)
}

@test
fn wakes_at_the_deadline(tasks: Tasks) -> Result[(), ()] waits {
    let (c, take control) = provide.clock(2_000_000, 0)
    let mut hand = take control
    let child = task.spawn(tasks, bytes 4096, c, wait)
    let Some(deadline) = clock.idle(mut hand) else {
        fail("expected a waiting task")
    }
    clock.advance_to(mut hand, deadline)
    if result.unwrap(task.join(take child)) != 7_000_000 {
        fail("wrong wake time")
    }
    Ok(())
}
```

Save this as `tests.hirsel` in the package from `hirsel new`, add `Tasks` to `tests`'s
`grants` in `hirsel.hcfg`, and run `hirsel test`. The test creates its own `Clock` with `provide.clock`.
## 7. High-throughput loops: `Inline[T, N]`, `Simd[T, N]`, `bytes[T]`, and `bound steps`

### Index bytes and iterate up to a typed endpoint

`bs[0]` infers the index literal as `u64` and reads a `u8`. Check for an empty
buffer before indexing. In `0 .. n`, the type of `n` fixes the type of `0`. The
range excludes `n`.

```hirsel
fn count_first_byte(bs: Bytes) -> u64 {
  let n = list.len(bs)
  if n == 0 {
    return 0
  }
  let first = bs[0]
  let mut count: u64 = 0
  for i in 0 .. n {
    if bs[i] == first {
      count += 1
    }
  }
  count
}
```

### Copy a map value and update it in place

`map.get` returns a view into the map. `option.copied` copies a plain payload so
the saved value can outlive that view. `map.update` looks up the key once and
lends its value to the callback. A missing key returns `None` and skips the
callback. To test either tag while keeping the option, use `option.is_some` or
`option.is_none`.

```hirsel
fn bump(mut counts: Map[String, u64], key: String) -> (Option[u64], Option[u64]) {
  let before = option.copied(map.get(counts, key))
  let after = map.update(mut counts, key, scoped fn(mut count: u64) -> u64 {
    count += 1
    count
  })
  (before, after)
}

@test
fn bump_existing_key() -> Result[(), ()] {
  let mut counts: Map[String, u64] = map.new()
  map.insert(mut counts, "apples", 2u64)
  let (before, after) = bump(mut counts, "apples")
  assert(option.is_some(before) && before == Some(2u64) && after == Some(3u64))
  let (_, missing) = bump(mut counts, "pears")
  assert(option.is_none(missing))
  Ok(())
}
```

Use `if let Some(mut v)` to lend the stored payload of a writable option. The
loan ends with the arm, so later code can use the updated option.

```hirsel
fn bump_if_present(mut count: Option[u64]) {
  if let Some(mut v) = count {
    v += 1
  }
}
```

### Scan with SIMD inside a step budget

Use `Inline[T, N]` for zero-allocation fixed tables, `Simd[u8, 16]` for portable 16-byte
vector scans (`list.lanes`, `simd.eq`, `simd.bitmask`), `bytes[T]` + `charge.seq` to derive
exact logical byte budgets from types rather than magic numbers, and `bound steps` to cap
worst-case CPU work on untrusted inputs.

```hirsel
const DELIMS: Inline[u8, 16] = [
  b',', b',', b',', b',', b',', b',', b',', b',',
  b',', b',', b',', b',', b',', b',', b',', b','
]

fn count_commas(buf: Bytes) -> u64 {
  let target: Simd[u8, 16] = simd.from(DELIMS)
  let n = list.len(buf)
  let mut i: u64 = 0
  let mut hits: u64 = 0
  while i + 16 <= n {
    let chunk: Simd[u8, 16] = list.lanes(buf, i)
    let mut mask = simd.bitmask(simd.eq(chunk, target))
    while mask != 0 {
      hits += 1
      mask = mask & (mask - 1)
    }
    i += 16
  }
  while i < n {
    if buf[i] == b',' {
      hits += 1
    }
    i += 1
  }
  hits
}

fn buffer_budget(capacity: u64) -> Option[u64] {
  charge.seq(bytes[u8], capacity)
}

fn bounded_count(buf: Bytes, max_steps: u64) -> Result[u64, OutOfTime] {
  bound steps max_steps { count_commas(buf) }
}

@test
fn simd_and_step_budget() -> Result[(), ()] {
  let sample = b"a,b,c,d,e,f,g,h,i,j,k,l,m,n,o,p,q,r"
  if count_commas(sample) != 17 {
    fail("wrong comma count")
  }
  if buffer_budget(64) != Some(64) {
    fail("unexpected seq charge")
  }
  match bounded_count(sample, 1000) {
    Ok(17) => {},
    _ => fail("expected bounded count to finish"),
  }
  match bounded_count(sample, 2) {
    Error(OutOfTime(..)) => Ok(()),
    _ => fail("expected OutOfTime under 2 steps"),
  }
}
```

### Find the hot spot with `hirsel prof`

Profile before tuning, and never tune from `objdump` output. `prof run` builds the package,
runs it with the same grants, flags, and `--` arguments that `hirsel run` takes, and samples
it into a `.hprof` file. On a fresh package whose `main.hirsel` defines `work` and takes
`out: Stdout` (with `tests.hirsel` cleared):

```hirsel
fn work(n: u64) -> u64 {
    let mut x: u64 = 1
    let mut i: u64 = 0
    while i < n {
        x = x ^ (x << 7)
        x = x ^ (x >> 9)
        i += 1
    }
    x
}

pub fn main(out: Stdout) -> Result[(), WriteError] waits {
    let mut line = string.new()
    string.push(mut line, "\(work(5_000_000))")
    string.push(mut line, "\n")
    stdout.write(out, line)
}
```

Capture two runs and query them:

```sh
# Choose a logical root limit in bytes for your workload. This example uses 64 MiB.
hirsel prof run . --release --set build.root_limit=67108864 --grant Stdout --pmu cycles,branch-misses --out run1.hprof
hirsel prof run . --release --set build.root_limit=67108864 --grant Stdout --pmu cycles,branch-misses --out run2.hprof
hirsel prof top run1.hprof --limit 10                          # hottest functions, per event
hirsel prof annotate run1.hprof local/app@1/main/work          # periods and remarks by definition (or file:line)
hirsel prof callers run1.hprof local/app@1/main/work           # who calls one definition
hirsel prof diff run1.hprof run2.hprof                         # what a change moved
```

`top` names each row by its definition path, or by `file:line` for inlined code, and ranks by
`self_total`, the sampled event periods. Read `verdict` and `warnings` first: `degraded` means
samples were lost or stacks failed to unwind, so trust the ranking but not small differences.
`--out` refuses an existing file, so give each capture a fresh path.

## 8. Authorization with proofs

The store does no authorization (STORE-SPEC §1.4): a body decides access itself, from the Caller the runner gives it. A `store.Caller` is not a permission, though. It is a transparent codec type, so any code can build or decode one, and a check that reads it proves nothing about the key the body acts on next. The pattern below makes "this entry read the authorizing rows, in this transaction, for this resource" a fact the checker enforces. It costs no language feature and no runtime mechanism beyond the reads the check already makes.

Put one *access module* in your package. It is the only module that names the protected tables, and the only one that can make a proof:

- `Tables` is `pub opaque`, so no other module can name `t.docs` or call `store.put` on it.
- `Principal` is a `pub opaque scoped type` that wraps the runner's Caller view. Only the module's private adapters make one, so every entry body receives a `Principal` and never a raw `store.Caller`.
- `OnDoc[Op]` and `InSpace[Op]` are `pub opaque scoped` proofs for one resource. A `can_*` check returns one anchored to the Principal (`in p`), so it lives exactly one entry attempt.
- Guarded operations such as `get`, `put` and `cover_space` take a proof and read the key from it. They have no key parameter.

Each fence in this cookbook is a single module, so this one holds both sides. In your package the part above `module notes` is `access.hirsel`, and the entries call `access.can_edit`, `access.put` and so on.

```hirsel
// ---- module access: the only module that names the tables or mints a proof ----
pub type SpaceId: codec + key + ordered { n: u64 }
pub type DocId: codec + key + ordered { space: SpaceId, n: u64 }
pub type Doc: codec { title: String, body: String, public: bool }
pub type Role: codec + key + ordered = Viewer | Editor | Admin | Owner
pub type Denied: codec = Forbidden | Unavailable

// Operations: phantom markers, never values.
pub type Read = Read()
pub type Edit = Edit()

pub opaque type Tables: shareable + send {
    docs: store.Table[DocId, Doc],
    members: store.Table[(SpaceId, Bytes), Role]
}

/// The runner-given caller of this entry call. Only this module's adapters make one.
pub opaque scoped type Principal { who: View[store.Caller] }
/// Permission to perform `Op` on one document, for this entry call.
pub opaque scoped type OnDoc[Op] { id: DocId }
/// Permission to perform `Op` on one space, for this entry call.
pub opaque scoped type InSpace[Op] { id: SpaceId }

fn table[K: codec + key, V: codec](mut d: store.Declare, name: String) -> Result[store.Table[K, V], store.Error] {
    let def: store.TableDecl[K, V] = store.declare_table(mut d, name)?
    store.finish(mut d, take def)
}

pub fn declare(mut d: store.Declare) -> Result[Tables, store.Error] {
    Ok(Tables(docs: table(mut d, "docs")?, members: table(mut d, "members")?))
}

fn gone(take e: store.Error) -> Denied { Unavailable }

fn role(tx: store.Tx, t: Tables, p: Principal, s: SpaceId) -> Result[Option[Role], Denied] {
    if p.who.issuer == 1u8 { return Ok(None) } // issuer 1 is the anonymous caller
    Ok(store.fetch(tx, t.members, (s, clone(p.who.subject))) ?=> gone)
}

// Checks: each proof is anchored to the Principal, so it never outlives the entry call.
pub fn can_read(tx: store.Tx, t: Tables, p: Principal, d: DocId) -> Result[OnDoc[Read], Denied] in p {
    if let Some(_) = role(tx, t, p, d.space)? { return Ok(OnDoc(id: d)) }
    match store.fetch(tx, t.docs, d) ?=> gone {
        Some(doc) => if doc.public { Ok(OnDoc(id: d)) } else { Error(Forbidden) },
        None => Error(Forbidden),
    }
}

pub fn can_edit(tx: store.Tx, t: Tables, p: Principal, d: DocId) -> Result[OnDoc[Edit], Denied] in p {
    match role(tx, t, p, d.space)? {
        Some(r) => if r >= Editor { Ok(OnDoc(id: d)) } else { Error(Forbidden) },
        None => Error(Forbidden),
    }
}

pub fn can_view_space(tx: store.Tx, t: Tables, p: Principal, s: SpaceId) -> Result[InSpace[Read], Denied] in p {
    match role(tx, t, p, s)? { Some(_) => Ok(InSpace(id: s)), None => Error(Forbidden) }
}

/// Edit implies Read: an explicit, free downgrade.
pub fn read[Op](g: OnDoc[Op]) -> OnDoc[Read] in g { OnDoc(id: g.id) }

// Guarded operations: every key comes from a proof, never from a separate argument.
pub fn get(tx: store.Tx, t: Tables, g: OnDoc[Read]) -> Result[Option[Doc], Denied] {
    Ok(store.fetch(tx, t.docs, g.id) ?=> gone)
}

pub fn put(mut tx: store.Tx, t: Tables, g: OnDoc[Edit], take d: Doc) -> Result[(), Denied] {
    Ok(store.put(mut tx, t.docs, g.id, take d) ?=> gone)
}

/// Publishes exactly the space's key span: the key layout makes the filter structural.
pub fn cover_space(mut c: runner.CoverSet, t: Tables, g: InSpace[Read]) -> Result[(), Denied] {
    let lo = DocId(space: g.id, n: 0u64)
    let hi = DocId(space: SpaceId(n: g.id.n + 1u64), n: 0u64)
    Ok(runner.cover(mut c, "docs", t.docs, Included(lo), Excluded(hi)) ?=> gone)
}

fn docs_table(t: Tables) -> store.Table[DocId, Doc] { clone(t.docs) }

pub fn slots() -> Result[runner.Slots[Tables], runner.RegisterError] {
    runner.table_slot("docs", code.describe(docs_table))
}

// Registration: the only place a Principal is minted.
fn as_transact[A, R](mut tx: store.Tx, t: Tables, c: store.Caller, take a: A,
    f: StaticFn[fn(mut store.Tx, Tables, Principal, take A) -> Result[R, Denied]]) -> Result[R, Denied] {
    (code.callable(f))(mut tx, t, Principal(who: view c), take a)
}

fn as_query[A, R](tx: store.Tx, t: Tables, c: store.Caller, take a: A,
    f: StaticFn[fn(store.Tx, Tables, Principal, take A) -> Result[runner.Answer[R], Capacity]])
    -> Result[runner.Answer[R], Capacity] {
    (code.callable(f))(tx, t, Principal(who: view c), take a)
}

pub fn transact[G: send, A: codec, R: codec](mut reg: runner.Registry[G, Tables],
    f: StaticFn[fn(mut store.Tx, Tables, Principal, take A) -> Result[R, Denied]], n: u64, s: u64)
    -> Result[(), runner.RegisterError] {
    runner.transact_via_recovered(mut reg, f, f, as_transact, n, s)
}

pub fn query[G: send, A: codec, R: codec](mut reg: runner.Registry[G, Tables],
    f: StaticFn[fn(store.Tx, Tables, Principal, take A) -> Result[runner.Answer[R], Capacity]],
    n: u64, s: u64) -> Result[(), runner.RegisterError] {
    runner.query_as_via(mut reg, f, f, as_query, slots()?, n, s)
}

/// The trigger target of an entry registered with `transact`.
pub fn trigger[A: codec, R: codec](f: StaticFn[fn(mut store.Tx, Tables, Principal, take A) -> Result[R, Denied]])
    -> Result[runner.triggers.Entry[A], std.codec.EncodeError] {
    let run: fn(mut store.Tx, Tables, store.Caller, take A, StaticFn[fn(mut store.Tx, Tables, Principal,
        take A) -> Result[R, Denied]]) -> Result[R, Denied] = as_transact
    runner.triggers.transact_via(f, run)
}

// ---- module notes: the application. Every body takes a Principal, never a Caller ----
pub type Rename: codec { doc: DocId, title: String }
pub type Browse: codec { space: SpaceId }

pub fn rename(mut tx: store.Tx, t: Tables, p: Principal, take a: Rename) -> Result[(), Denied] {
    let edit = can_edit(tx, t, p, a.doc)?
    let Some(take doc) = get(tx, t, read(edit))? else { return Error(Forbidden) }
    let mut next = take doc
    next.title = string.from(a.title)
    put(mut tx, t, edit, take next)
}

pub fn browse(tx: store.Tx, t: Tables, p: Principal, take a: Browse) -> Result[runner.Answer[()], Capacity] {
    let mut covers = runner.covers()
    if let Ok(member) = can_view_space(tx, t, p, a.space) {
        let _ = cover_space(mut covers, t, member)
    }
    Ok(runner.Answer(value: (), covers: take covers))
}

pub fn place(mut reg: runner.Registry[(), Tables]) -> Result[(), runner.RegisterError] {
    transact(mut reg, code.describe(rename), 1048576u64, 1000000u64)?
    query(mut reg, code.describe(browse), 1048576u64, 1000000u64)
}

/// A transaction schedules `rename` with `runner.triggers.write(mut tx, ..., rename_later()?, ...)`;
/// the trigger's body gets a Principal for the trigger's Caller, like any other call.
pub fn rename_later() -> Result[runner.triggers.Entry[Rename], std.codec.EncodeError] {
    trigger(code.describe(rename))
}
```

Every entry kind goes through the same door. `transact` registers with `runner.transact_via_recovered`, `query` with `runner.query_as_via` (a room's admission view with `runner.room_via`, the same shape), and `trigger` names the entry with `runner.triggers.transact_via`. Each passes the app's body as the descriptor and a private adapter as `run`. The runner hands the adapter the session's Caller, and the adapter calls the body with a `Principal` made from it. No body in the app ever holds a `store.Caller`, so none can build one to forge a Principal. Register app entries only through these three functions; `runner.query_as`, `runner.room` and `runner.triggers.transact` would hand the body a raw Caller again.

**Confused deputy.** `put` takes no key: it writes the document its `OnDoc[Edit]` names. "Check document a, write document b" cannot be written, and code outside `access` cannot read or rebuild the id inside a proof. An operation on two resources takes two proofs. A creation derives the new id from a container proof, for example `create_in(g: InSpace[Edit], n: u64) -> OnDoc[Edit] in g`.

**Freshness.** The check's reads join the attempt's read set (RUNNER-SPEC rule 13). A concurrent change to `members` conflicts with the write instead of racing it, and a retry reruns the entry, so it reruns the check. For a live `browse` view, removing the member reruns the view and fences the content queued for that session.

**Why `in p`, not `in tx`.** A proof must not outlive the attempt whose reads justify it. Anchoring it to `tx` would say that too, but a scoped value freezes its anchor while it lives, so `put(mut tx, …)` could no longer be called while you hold the proof. The Principal has exactly the attempt's lifetime and is never mutated, so it is the right anchor. A proof cannot leave the call another way either: it cannot sit in a type's field, enter a collection, be encoded, be sent, or enter or leave `store.run` (OWN-19, OWN-20).

```hirsel
scoped type OnDoc { id: u64 }
fn can_edit(tx: store.Tx, d: u64) -> OnDoc in tx { OnDoc(id: d) }
fn rename(mut tx: store.Tx, t: store.Table[u64, u64]) -> Result[(), store.Error] {
    let g = can_edit(tx, 1u64)
    store.put(mut tx, t, g.id, 2u64)                    // refused: OWN-10, tx is frozen by g
}
```

**Roles.** The order Viewer < Editor < Admin < Owner lives in one place, the `can_*` functions (`r >= Editor`). At the type level `OnDoc[Read]` and `OnDoc[Edit]` are different types with no subtyping. Each implication is an explicit downgrade such as `read`, which costs nothing and is visible in the module's interface. Public documents are policy, not types: `can_read` gives the anonymous caller (issuer 1) an `OnDoc[Read]` for a `public` document, and `can_edit` never does. Both paths yield the same proof, so a guarded read has one code path.

**Lists.** The runner publishes a query's cover spans as raw rows to the subscriber, so a cover is the leak channel of a list view. Never cover a span you then filter in code: the subscriber gets every row in it.

- Only the access module can cover a protected table, because only it can name `t.docs`, and its `cover_space` takes a proof.
- Make the unit of authorization a key prefix. `DocId { space, n }` puts "the documents of space S" in one contiguous span, so one `InSpace[Read]` gives exactly one cover, well within `runner.COVER_MAX` (16 spans).
- For rows authorized one by one (documents shared with the caller), return them as the query's **value**, read through the kernel, and cover nothing.

**Audit.** The access module is the whole trusted base, and the checker lists who can write a table. `hirsel inspect . --dependents store@1/store/put` prints every definition that calls `store.put`; outside the toolchain's own packages it should name only `access` functions. `hirsel inspect . --interface --module access` prints the policy as a reviewer reads it: the opaque scoped types and the `in p` signatures.

**What the checker refuses.** Outside `access`, naming `t.docs`, building `OnDoc(id: d)` or `Principal(who: view c)`, calling the private adapters, or reading `g.id` is refused with PROG-2 (the type is opaque or private outside its module). Registering a body that takes a `store.Caller` through `access.transact` is refused with LANG-11. Inside one module:

```hirsel
type Read = Read()
type Edit = Edit()
scoped type OnDoc[Op] { id: u64 }
fn put(g: OnDoc[Edit]) -> u64 { g.id }
fn upgrade(g: OnDoc[Read]) -> u64 { put(g) }           // refused: LANG-11, Read is not Edit
```

```hirsel
scoped type Principal { who: View[Bytes] }
scoped type OnDoc { id: u64 }
fn can_edit(p: Principal, d: u64) -> OnDoc { OnDoc(id: d) } // refused: OWN-20, no anchor named
```

```hirsel
scoped type OnDoc { id: u64 }
type Cache { g: Option[OnDoc] }                        // refused: OWN-19, a proof in a field
```

## 9. Testing

A test is a `@test` function that returns `Result[(), E]` ([Primer §9](PRIMER.md#9-tests-and-packages)).
Check a value with core `assert(cond)`: it returns when `cond` holds and otherwise fails the
test with `Fail("assert")` at its site. Compare whole values with `==` instead of writing a
`check`/`expect` helper or `if a != b { fail("label") }`. `==` is structural on every `key`
type ([SEM-7](spec/semantics.md#sem-7-equality-and-order)): `String`, `Bytes`, `List`,
`Inline`, tuples, `Option`, `Result`, and your own types once they declare `key`. Write
`assert(wire == b"hi")`, not `list.compare_bytes(wire, b"hi") == Equal`.

```hirsel
type RowError: key = Empty | Corrupt(u64)
type SetupError = Rows(RowError) | Parse(ParseError)

fn total(rows: List[u64]) -> Result[u64, RowError] {
  if list.len(rows) == 0 {
    return Error(Empty)
  }
  let mut sum: u64 = 0
  let mut at: u64 = 0
  for r in rows {
    if r == 0 {
      return Error(Corrupt(at))
    }
    sum += r
    at += 1
  }
  Ok(sum)
}

fn find(names: List[String], name: String) -> Option[u64] {
  let mut at: u64 = 0
  for n in names {
    if n == name {
      return Some(at)
    }
    at += 1
  }
  None
}

// The return type supplies the expected list and element types.
fn pair_of(take a: String, take b: String) -> List[String] {
  [take a, take b]
}

@test
fn compares_whole_values() -> Result[(), SetupError] {
  let names: List[String] = ["ada", "grace", "edsger"]
  assert(find(names, "grace") == Some(1))
  assert(find(names, "alan") == None)
  let pair: List[String] = ["ada", "grace"]
  assert(pair == pair_of("ada", "grace"))
  assert(total([4, 9, 0, 7]) == Error(Corrupt(2)))
  let wire: Bytes = [104, 105]
  assert(wire == b"hi")
  Ok(())
}

@test
fn binds_the_error_payload() -> Result[(), SetupError] {
  let Error(Corrupt(at)) = total([3, 0]) else {
    fail("a zero row was accepted")
  }
  assert(at == 1)
  // Keep the real error: `?=> Parse` wraps the ParseError, and `?=> Rows` the RowError.
  let n: u64 = int.parse("12") ?=> Parse
  let sum = total([3, n]) ?=> Rows
  assert(sum == 15)
  Ok(())
}
```

`let Error(Corrupt(at)) = r else { … }` tests the shape and binds the payload in one step.
When a test returns `Error(e)`, `hirsel test` prints `error: ` and `e` as Hirsel source, so
give a test the error type of what it calls and propagate with `?`, or wrap with a variant
such as `?=> Parse` when two error types meet. `?=> |_| "open failed"` replaces the cause with
a label, and `Error(())` reports nothing.

A parameter or return type can supply the expected `List[T]`. In `total([3, n])`,
`total` takes a `List[u64]`, so the literal reserves two slots and checks both
elements as `u64`.

For a law over many inputs, use `std.prop.check(config, gen, law)` as in §6: an `assert` that
fails inside the law fails that case, and the case is shrunk and reported. For time and the
network, run the test against `std.sim.world` and `provide.net` (§6) and sweep seeds with
`hirsel test --sim --seeds 100`.

When a test fails, `hirsel test` prints a `repro:` line under the row, one command that reruns
that test alone at its seed with the same settings. `hirsel test --failed` reruns what failed
last time, and `hirsel test --list` prints the selection without running it
([test selection](spec/cli.md#test-selection-and-scheduling)).

## 10. Single-task reactor with `SharedReceive`

One task can serve hot and bulk sockets plus a cross-unit `Inbox`. Give each
class its own `SharedReceive` and share one wake channel. A note can cover a
whole burst ([NET-20](spec/net.md#net-20-shared-receives)). If the eighth
bulk take succeeds, a ninth piece may already be ready with no new note.

Wait once, then run bounded rounds, hot first. Give each set a separate budget
for reads and writable wakes. Only return to waiting after a round in which
both operations returned `Error(TimedOut)` on both sets and no inbox drain
is pending. These budgets count pieces and wakes. Use byte budgets if you
need a particular byte ratio.

```hirsel
const NOTE_HOT: u64 = 1
const NOTE_BULK: u64 = 2
const INBOX_KEY: u64 = 100

fn poll_set(
  mut sockets: SharedReceive,
  mut buf: Bytes,
  budget: u64,
  mut inbox_ready: bool,
) -> Result[u64, NetError] {
  let mut processed: u64 = 0
  for _ in 0u64 .. budget {
    list.clear(mut buf)
    match host.shared_take(mut sockets, mut buf) {
      Ok((key, n)) => {
        if n > 0 {
          // Consume buf before granting the next read.
          std.net.shared_credit(mut sockets, key, 4096)?
        }
        processed += 1
      },
      Error(TimedOut) => break,
      Error(e) => return Error(e),
    }
  }
  for _ in 0u64 .. budget {
    match host.shared_writable(mut sockets) {
      Ok((key, _committed)) => {
        if key == INBOX_KEY {
          inbox_ready = true
        }
        // For a writer key, resume its pending write here.
        processed += 1
      },
      Error(TimedOut) => break,
      Error(e) => return Error(e),
    }
  }
  Ok(processed)
}

fn reactor_step(
  rx: Receiver[u64],
  mut hot: SharedReceive,
  mut bulk: SharedReceive,
  inbox: Inbox[Bytes],
  until: Until,
) -> Result[u64, NetError] waits {
  let Ok(_) = channel.receive_until(rx, until) else { return Ok(0) }
  let mut processed: u64 = 0
  let mut buf: Bytes = list.with_capacity(4096)
  let mut inbox_ready = false
  loop {
    task.check_cancel()
    let hot_count = poll_set(mut hot, mut buf, 16, mut inbox_ready)?
    let bulk_count = poll_set(mut bulk, mut buf, 8, mut inbox_ready)?
    if hot_count == 0 && bulk_count == 0 && !inbox_ready {
      return Ok(processed)
    }
    processed += hot_count + bulk_count

    // A watch fires once. Keep draining across rounds if this batch fills.
    if inbox_ready {
      for _ in 0u64 .. 8 {
        match conn.try_receive(inbox) {
          Ok(_msg) => { processed += 1 },
          Error(Empty) => {
            host.shared_watch(mut hot, inbox, INBOX_KEY)?
            inbox_ready = false
            break
          },
          Error(Closed) => {
            inbox_ready = false
            break
          },
          Error(Capacity(_)) => return Error(Exhausted),
        }
      }
    }
  }
}

fn setup_reactor(
  take hot_sock: Socket,
  take bulk_sock: Socket,
  inbox: Inbox[Bytes],
) -> Result[(Receiver[u64], SharedReceive, SharedReceive), NetError] {
  let (tx, rx): (Sender[u64], Receiver[u64]) = channel.new(4)
  let mut hot = host.shared_receive(tx, NOTE_HOT)?
  let mut bulk = host.shared_receive(tx, NOTE_BULK)?

  let (hot_r, hot_w) = net.split(take hot_sock)
  std.net.shared_add_credit(mut hot, take hot_r, 1, 4096)?
  host.shared_add_writer(mut hot, take hot_w, 1)?
  host.shared_watch(mut hot, inbox, INBOX_KEY)?

  let (bulk_r, bulk_w) = net.split(take bulk_sock)
  std.net.shared_add_credit(mut bulk, take bulk_r, 2, 4096)?
  host.shared_add_writer(mut bulk, take bulk_w, 2)?

  Ok((take rx, take hot, take bulk))
}
```

The example counts events. For writes, keep the unsent suffix of each
`host.shared_send` by key. When a writer wakes, skip any bytes reported
committed by `shared_writable` before retrying. Reserve `INBOX_KEY` for the inbox.

Setting the watch checks readiness immediately, so an arrival between `Empty`
and rearming still wakes the reactor. Leave a closed inbox unwatched. The
example stops on a capacity refusal because the front item stays queued.

- **Zero read credit withholds EOF:** a credit-controlled member at credit `0` offers neither data nor end-of-stream until `std.net.shared_credit` grants a positive allowance ([NET-20](spec/net.md#net-20-shared-receives)).
- **Queued items beat timers:** `channel.receive_until` and `conn.receive_until` check task cancellation first, then deliver a queued item before reporting `Empty` at the deadline ([CONC-5](spec/tasks.md#conc-5-send-and-receive), [CONC-17](spec/tasks.md#conc-17-connections)).
- **Readiness is not NIC order:** `host.shared_take` delivers pieces of one socket in stream order, and across sockets in provider availability order, not hardware NIC arrival order.
