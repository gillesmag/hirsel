# Runner

Package `runner`, module `runner`, implements the entries of a place as a library:
`Registry[G, H]`, `compute`, `granted`, `transact`, `query`/`query_as`/`query_as_via`, `room`/`room_via`, `describe`,
`operate`, wire serving, triggers, and cold-wake/deploy lifecycles.

To use `runner`, add `("runner", Toolchain(package: "runner", major: 1, authority: []))`
to `dependencies` in `hirsel.hcfg`. The installed Hirsel toolchain supplies the package and the
`store@1` it binds.

## No authentication, no authorization

Hirsel and `runner` contain no authentication and no authorization. The runner checks no
token, signature, password or key, mints no credential, keeps no allow or deny list, and
makes no access decision by Caller. There is no badge maker, no Caller-based policy, no
per-caller grant and no `Arc[G]`. Your application does both:

- **Authentication** is your binding. `runner.wire(bind, bind_bytes, bind_steps)` invokes
  `fn(G, Bytes)` with a fresh grant from `PlaceConfig.grants.bind` and the client's credential.
  `runner.wire_plain(bind, bind_bytes, bind_steps)` invokes `fn(Bytes)` with the credential
  alone and needs no bind mint. In both cases the credential comes from the `Authorization`
  value of the WebSocket upgrade or HTTP request. The binding returns
  `Result[BindAnswer[BoundCaller], BindRefusal]`. `Ok(Named(BoundCaller(..)))` names the
  session's Caller. Issuer 1 gives `ReservedIssuer`. `Ok(Anonymous)` admits a guest under a
  fresh anonymous Caller. `Rejected` gives Close 1008 or HTTP 401. `Unavailable` gives
  Close 1013 or HTTP 503 with `Retry-After: 5`.
  A minted wire requires a bind mint at open (`BindNoGrant`). A changing key set can ride in
  the grant as a `Latest` handle, or a sealed key as a `secret.share` holder. A failed bind mint
  gives Close 1013 or HTTP 503 or 500.
- **Authorization** is your entry bodies. Transact, query and granted bodies
  receive the Caller and decide access in their own code, for example by reading
  a membership row in the same transaction.

With no binding, or when the binding answers `Anonymous`, every session gets a
fresh, unguessable anonymous Caller (issuer 1, 16 random bytes drawn at Hello).
Saved replies are keyed by Caller, so they never cross sessions; deduplication
across reconnects needs a binding that names the Caller.

## Running a place

A Place starts one of three ways (launch.md "Three Place starts"). A host runs a Place
package's row in a pool or in its own process; a Program starts a Place itself.

A **Place package** names its factory. Its `main` answers describe through
`runner.launch_factory(clock, place, schema, code.describe(serve))` and then calls
`runner.store_place(process, errors, tasks, configure)`. `configure` builds the
`PlaceSetup` that an install and serving share. Its `trigger_entries` list lets
prepare classify pending rows against the same declarations that serving uses.
The checker refuses `wire`, `triggers`, and `grants` in `PlaceSetup`.
`store_place` runs only the launches that work on the store: an
install, a store dry run, verify or repair, or a prepare. So `./place --hirsel-install`
needs no serving arguments. Any other launch of `main` is refused
`Missing("serving startup")`. Its host serves it through the factory: `serve` is the
only start the package writes. It reads the arguments only serving needs, then calls
`runner.serve_main(process, errors, tasks, start)`, where `start` builds the setup, adds
the binding, mints, and trigger author with
`runner.place_config(setup, wire, grants, trigger_author)` and calls
`runner.serve_installed(args, config, stop, runner.status_root(), errors)`. A
place with declared trigger entries supplies `Some(caller)` as `trigger_author`.

A **Program** that starts a Place, such as a law, a crash fixture or an embedded app,
calls `runner.serve_main` with a `start` that calls `runner.operate_report`. To answer
describe as well, it wraps that call in `runner.launch_server(args, clock, place, schema,
start_server)`. `operate_report` also finishes the store launches. The Program parses
its own serving arguments, so it gets no host check.
The first [process stop](process.md) closes the channel and starts a graceful drain.
Describe mode runs `place` before either callback or the stop task starts.

**Restart and upgrade.** In `configure`, pass `runner.launch_selection(args)` as
`PlaceSetup.selection`. A launch without options selects `Reopen`: the first start
on an empty store runs genesis, and every later start of the same executable reopens
the store at its current activation. A store is bound to the image that activated
it, so another executable, the same source rebuilt in another mode included, is
refused `Open(NotCurrent(Active(version, current)))`. To move a store to a new
build, stop the old process and start the new build once with `--hirsel-install`,
which runs `migrate` over the existing data; later starts are plain again. A hosted
place upgrades with `hirsel deploy`. `--hirsel-activation=v` expects version `v`
exactly; the host passes it and an application does not need it.

**Why a place did not start.** `runner.start_text(problem)` is one line naming a
`StartError` and what to change; `runner.serve_main` prints it on stderr. `Exceeds(bound)`
names a setting, its value and the most this place accepts, and `Missing(name)` a
setting that is zero or too small.

**`PlaceConfig.wire`.** `None` serves anonymous sessions: each Hello gets a fresh
anonymous Caller. `Some(runner.wire(bind, bind_bytes, bind_steps))` binds the credential
with a fresh grant. `Some(runner.wire_plain(bind, bind_bytes, bind_steps))` binds it with
only the credential bytes. A standalone `wire_plain` expression can be annotated as
`Wire[G]` using the `G` of its `PlaceConfig`.

**`PlaceConfig.grants`.** The place's grant sources are `Grants(attempt, call, claim, bind)`.
`attempt`, `claim` and `bind` are optional `Mint(seed, mint, mint_bytes, mint_steps)`
values (`bytes` is a reserved keyword, so the
fields are named `mint_bytes` and `mint_steps`), and `call` is an
optional `CallMint(mint, entries)`. Every seed has the same type `S`. Each present mint has its own
task, which owns its seed, and its own allowance `mint_bytes`: every live `G` it made stays
charged there, so one use cannot exhaust another's. A mint is
`fn(S, H, I) -> Result[G, Capacity]`, with `I` by view. It never waits, and it runs as
`isolate` around `bound steps mint_steps`, so its error, fault or step overrun fails only its
own request (`Failed(OutOfBytes)`, `Failed(Raised)`, `Failed(OutOfTime)`) and the
task keeps serving. A granted trigger attempt gets `attempt`'s `G`. A body registered with
`runner.granted_attempt` receives its `TriggerContext` directly alongside `G`. A wire call
gets `call`'s `G` only for the granted entries
`call.entries` lists (by path and argument schema, built with `triggers.granted` and
`triggers.allow`). Any other wire call to a granted entry is `Refused(NotAllowed)`
before any mint. A keyed HTTP claim gets `claim`'s `G`. Give each mint its own seed:
duplicate a `Sender` with `channel.sender` and a `Secret` with `secret.share`. A
listed granted trigger entry with no `attempt` mint refuses the open
(`TriggerNoGrant`), as does a `call` list element that names no registered granted
entry (`CallNotGranted`) and a keyed binding with no `claim` mint (`KeyedNoGrant`).
Transact and query entries never see `G`. Mints are never recorded or replayed.

**`PlaceConfig.http`.** `None` serves only the Wire. `Some(PlaceHttp[G, H, A])` mounts app HTTP
routes on the Place's own listener beside its Wire. `PlaceHttp.raw` is a
`std.router.Builder[HttpConnection[G, H, A]]`, `PlaceHttp.app: HttpApp[A]` (`A: send`,
`runner.no_http_app()` when unused) seeds per-connection state read by raw route handlers with
`runner.http_app(conn) -> View[A] in conn`, and `PlaceHttp.fallback: Option[HttpFallback]` mounts a
`GET`/`HEAD` catch-all (`/{asset...}`) over a read-only attenuated `Dir` grant after all Wire and
explicit app routes (`respond: Some(f)` fixed or `respond: None` following the active generation's
`runner.http_fallback(mut r, f)` registration; `runner.fallback_http(dir, path, respond, err)`
builds a fallback-only `PlaceHttp`). `PlaceHttp.services` (`runner.no_services()` when
unused) registers service transactions: `runner.managed_service_route` gives one managed callback,
and `runner.installed_worker` gives one generation-owned worker, a `LocalTx` that calls the Transact
entries its `service_policy` names as the service principal its credential provider binds
(`local.call`, `local.settle`; RUNNER-SPEC §3.3).

**Sizing `n_place`.** The serving task builds the place's one Registry under
`n_place` and every wire session plans against it, so `n_place` counts once in the
serving budget, not per session. A standalone place has one `n_place`, `PlaceConfig.n_place`: it
bounds `place` in the head and every session, and `Status` and Welcome report it.
Each session takes the head's value directly rather than configuring its own. A standalone start ignores
`--hirsel-n-place`. Under the platform host the recipe's `n_place` (`hirsel build --emit recipe --code-store DIR
--set place.n_place=BYTES`) replaces both. Generate the SDK with the same value (`hirsel sdk ts
--set place.n_place=BYTES`); a client whose bindings carry another value reports both on its
`launch identity mismatch` diagnostic.

**Sizing `build.root_limit`.** `platform.serve` uses `runner.operate` to start and drain the place.
`runner.operate_bytes(config)` is what `operate` spends: the
head (`n_place`, `n_publisher` and its own reserve), every session's
reserve up to `max_sessions`, and operate's own 256 KiB. The current task's root
limit (`hirsel build --set build.root_limit=BYTES`) must exceed it plus what `main` keeps; a smaller one is
refused `Full(capacity)` with the requested and available bytes. The store takes the
rest. `operate` derives the Store options and reservation using the sizing rules
of `store.sized_with` ([store.md](store.md#sizing-a-store)). Use `store.derived_sizes()` for
default sizing. `PlaceConfig.sizes` can override individual figures.

The wire types are `Kind`, `Refusal`, `Fault`, `Outcome` and `Described`, all
`codec + send`. `Room` and `Bad` carry Capacity and DecodeError, because those types
are not codec. `Bad.kind` and `Raised(u32)` (the first cause's kind) use fixed wire
numbers: `Bad.kind` is Truncated 0, Invalid 1, Utf8 2, Duplicate 3,
Trailing 4, Schema 5, Value 6; `Raised` is Overflow 1, Bounds 2, Division 3, Unwrap 4,
Fail 5, Cancelled 6, Capacity 7. A kind added later takes the next unused number.

An entry's key is its `code.identity`, followed by the u64 little-endian
fingerprints of the argument schema and then the result schema. The result is the
type the `Returned` bytes carry: `Result[R, E]` for a `transact` entry, R for `compute`
and `granted`, so a change to a transact entry's E alone changes its key. Registering a key that
is already present returns `AlreadyRegistered(key)` and leaves the registry
unchanged. Allocation failure while registering returns `Full`. Each register
function (`compute(mut r, f, n)`, `granted`, `transact`) takes the entry's byte bound n,
which the slot keeps; n is in neither the key nor `Described`. Each kind has one erased
adapter. `describe(r, mut out)` appends the codec of `List[Described]`, in
registration order. Each element holds the kind, the identity, the argument schema
bytes and the result schema bytes. Registration order, an
added argument field and a changed result type each change these bytes, and two
`place` runs in two tasks give equal bytes.

`call(r, key, arg)` runs a compute entry in the caller's task. It decodes the
argument, runs the body and encodes the result, all inside the entry's `bound bytes n`
and `isolate`, so a result too large to encode fails that call, never the caller. The
outcomes are:

- `Refused(Budget)`: the caller cannot grant the entry's n;
- `Refused(Malformed)`: the argument does not decode;
- `Failed(OutOfBytes)`: the body exhausts n after entry;
- `Failed(Raised)`: the body faults.

The decoder's peak memory therefore counts against n. `start(r, tasks, g, caller, key,
arg)` spawns a task under the entry's `bytes n` that holds the grant g and decodes and runs
the granted entry, a body `fn(G, Caller, take A) -> Result[R, Capacity] waits`. A trigger
moves its attempt's `G` into `start`. A wire call reaches a granted entry only when the
place's `PlaceConfig.grants.call` lists it; the call's task first asks the `call` mint
for its g and then runs as `start` does; each wire call then runs with its own
freshly minted `G`, so no call consumes or shares another's. Otherwise a wire call to a
granted entry is `Refused(NotAllowed)`, whatever the place's `Wire`. A spawn the place cannot grant returns `Budget`. `finish` joins
that task, and a task that fails or is cancelled gives `Failed(Raised)`. A key that
names no entry of the kind being asked for gives `NoEntry`.

`transact_recovered(mut r, f, n, s)` registers a body `fn(mut store.Tx, H, Caller, take A) -> Result[R, E]`.
Only the head runs it, in a store run under the entry's n: `Ok` commits and its
reply is written with the effects; `Error` aborts the effects and the store keeps the
reply alone in the aborted run's frame.

`transact_unrecovered(mut r, f, n, s)` registers the same body without a stream position.
The caller sends the call once and gets `LocallyUnknown` when the reply is lost after the
send. `transact_participating(mut r, f, n, s)` registers
`fn(mut store.Tx, H, Caller, u64, S, take A) -> Result[R, E]`. The `u64` is the head's
`std.clock.boot_ns` reading for this call, taken once before the body first runs, and `S`
is the session of this writer open. `takeover(mut r, hook)` registers the one hook
`fn(mut store.Tx, H, u64) -> Result[S, E]` that the head runs on every exclusive writer
open, after recovery and before it admits a call. Its `Ok` commits and becomes the session.
An `Error` refuses the open
([RUNNER-SPEC §3.2](../../programs/runner/RUNNER-SPEC.md#32-participating-head-stamp-and-takeover)).

In the Hirsel client, `client.unrecovered_entry(f)` and `client.participating_entry(f)`
describe these entries for `client.call`. A call whose connection ends after its send
returns `Error(LocallyUnknown)` and closes the client, so later calls return
`Error(Closed)` and the item is never sent again.

A recovered `client.transact_entry` call whose reply is still owed at its deadline returns
`Error(Unsettled(pending))` when the client's Caller is bound, and `Error(LocallyUnknown)`
under an anonymous Caller, whose rows end with its session. The client's next call starts on
a fresh stream. `client.Pending` holds the Caller, stream, position, entry key and argument
bytes, and has a codec, so a process may store it and settle after a restart.
`client.settle(mut c, e, pending, deadline_ms)` re-sends exactly those, without moving the
client's own stream, and returns the call's one outcome: the saved reply, or the reply of the
single run this retry caused if the call never committed. `Refused(HistoryUnavailable)` means
the place no longer retains the stream, and the outcome stays unknown. `Error(Unsettled(pending))`
hands the same handle back when this attempt was cut too. `settle` refuses locally with
`CallerChanged` when the client's Caller is not the pending one, and with `Protocol` when `e`
is not the pending entry. An entry can return `store.info(mut tx).id.version` in its successful reply.
`Replied.version` is the delivery version and can advance between the call and a retry.

To read the cut later, write the record and call `store.mark_version(mut tx, labels, id)?`
in the same entry. A query can read the stored position with `store.fetch(tx, labels, id)?`.
Given a Reader and Snapshot from `runner.trigger_snapshot(ctx)?`, call
`runner.fork_at(p, parent_key, r, s, labels, id)?`. It resolves the labelled version of
the source Place `parent_key` to its `CutId` through the Hub; pass `Cut(id)` to
`places.ensure_from` to fork that cut. An unknown ID gives `None`. A restored child
reading a label issued by its parent gets `Read(Foreign)`, and a version not yet
captured gets `Resolve(Target(..))`. A later write to another key
leaves this cut unchanged.

`client.open(..., route, lanes, ...)` opens one Wire session with 1 to 32 lanes.
`client.start(mut c, lane, e, a, deadline_ms, tag)` starts a transact call
without waiting for its reply. Lane indexes are zero-based. An invalid
count returns `LaneCount(lanes)`, and an invalid index returns
`LaneIndex(lane, lanes)`.
[RUNNER-SPEC §3](../../programs/runner/RUNNER-SPEC.md#3-sessions-principals-and-frames)

Register a `Sender[u64]` with `client.notify(mut c, to, note)`. When the
reader sends a note, drain `client.finished(mut c)` until it returns `None`.
`client.finished_tag(done)` returns the tag from `start` and
`client.outcome_of(e, done)` decodes the outcome. Calls and results stay in
start order within each lane. Independent lanes can have calls on the wire
at the same time. The deadline starts at `start`, and `client.due(c)` returns
the earliest lane head's deadline for the caller's timer. The client holds
at most `client.STARTED_MAX` (64) started calls across all lanes, including
completed results awaiting `finished`. Further starts return `Backlog(64)`.

After connection loss, `finished` returns what is known for each lane.
A sent recovered call returns `Unsettled(pending)` under a bound Caller
or `LocallyUnknown` under an anonymous Caller. An unsent call returns
`Closed`. `client.reopen(mut c, within_ms)` opens a new connection.
`call` queues on lane zero, and `settle` queues on the lane that names
the pending stream, or lane zero when that stream has retired. Started
calls have a deadline and cannot be cancelled.

`fixture.relay(tasks, network, upstream)`
is a law fixture that forwards one TCP address to another. After `relay_cut`, the relay
forwards the next request bytes, drops the reply bytes that follow and ends the connection.

A reply commits with its effects, and nothing else about the call is stored: no key,
arguments, code identity or bounds. To re-run served calls later, the operator records the
serving process ([recording](../../../docs/recording.md)) and replays its tape with
`hirsel tape replay`. Only the operator turns recording on, and a default deploy records
nothing ([RUNNER-SPEC §7](../../programs/runner/RUNNER-SPEC.md#7-recording-r5)).

Call `place_head(db, place, n_place, schema, inbox, orders, mail, tasks, n_publisher)`
on the task that opened the `store.Db`. `orders` is the Place's order cell from
`place_order()`. The head reads it every turn, and `order_head(orders, head_to, step,
close, finish)` closes admission or ends the head, then wakes the head. The head runs `place` under `bytes n_place`
and calls `schema` once: in `Migrate` mode at genesis,
install and prepare, and in `Open` mode otherwise.
`schema(mut d: store.Declare) -> Result[H, store.Error]` declares every table and
index and returns H, which is `shareable + send`, so the head and the publisher share
it.
The publisher runs `place` itself under its task allowance, `bytes n_publisher`.
Open waits for it and returns `Place` if registration fails. The session
computes each request's digest at ingress
(`store.request_digest` over the key and the exact argument bytes). The head admits
each request with `store.admit` (one position per stream), answers another
digest at a position `Refused(RequestMismatch)` without running it whether the
position is still running or already recorded, runs at most one body per stream,
groups commits, and releases a group only after it is durable. Answers that need
no commit (a duplicate's stored reply, a refusal, `Refused(HistoryUnavailable)` below latest) go in a Release
without a snapshot and the publisher sends them at its base. The publisher
gives each session its diff or Reset and all pending answers in one update per durable
group. The session hands its client a `Down`: `Batched(KeyedBatch)`, where a
`KeyedBatch` is `{version, complete, groups, outcomes}` with wire `Group`s and each outcome a
`KeyedDone{stream, p, outcome}` (the wire `Done` with the store's stream key),
or `Ended(sub, outcome)`, or `KeyedReset(version, outcomes)`.

`query(mut r, f, slots, n, s)` and `query_as(mut r, f, slots, n, s)` register a live
query. A `query` body is `fn(Tx, H, take A)` and never sees the
Caller; a `query_as` body is `fn(Tx, H, Caller, take A)` and gets the subscribing
session's Caller at every run. Both return `Answer[R] { value: R, covers: CoverSet }`:
a computed value of any codec type R, and the rows the client should hold, as up to
16 spans over named **slots**. Register the slots with `slot(mut s, "name", table)`;
a slot's id is its registration index, and the query's key fingerprints R's schema
and the slot list, so the generated SDK has `sub.value()` typed as R and
`sub.rows("name")` typed by the slot's table. The body adds spans with
`cover(mut c, "name", t, lo, hi)`, which is `Missing(name)` for an unregistered slot.
A body runs at a snapshot inside `look`, under `bound bytes n` and `s` steps; row
conversion shares those limits. A `count` query returns `Answer { value: n, covers:
covers() }`; a list query returns `Answer { value: (), covers }`, whose value costs
0 bytes.

`query_as_via(mut r, definition, descriptor, run, slots, n, s)` is `query_as` in the
`transact_via_recovered` shape: `definition` names the view, and `run` is
`fn(Tx, H, Caller, take A, Env) -> Result[Answer[R], Capacity]` and gets the subscribing
Caller and `descriptor` at every run. An application's access module uses it so query
bodies take a `Principal` it mints from the Caller, never a raw Caller.

The client names a via entry by `definition` and `run` alone: `client.query_as_via_entry(definition,
run, slots)` for a `query_as_via` view, and `client.transact_via_entry(definition, run)`,
`client.unrecovered_via_entry` and `client.participating_via_entry` for the `transact_via_*`
forms (`fixture.query_as_via_entry` and `fixture.transact_via_entry` in the fixture). The key
is `definition`'s identity with the fingerprints of `A` and the result that `run` fixes. The
descriptor and its type `Env` are not part of the key, so the client never holds either.

Subscriptions with the same key and argument bytes share one **view**, and for
`query_as` and `query_as_via` only when the Callers' bytes are equal too. A view runs once per round,
encodes its group once and splices it into every subscriber's frame; each subscriber
is still charged the full read set and cover, so sharing never changes admission. A
Subscribe joins a live view's current image without a run. The publisher keeps each
view's CoverSet, read set and last value bytes, never its rows, so subscribed
memory does not grow with the rows a cover spans. A Subscribe's whole result
goes in one Batch that names the sub in `complete`. Each round re-runs only the
views whose reads a change hit. If the re-run's encoded value equals the last one,
the group's `value` is empty (unchanged); a read-set hit still fences the
subscribers' sessions. The group's rows are each slot's difference between the old
and the new cover, a removal being a row with no value, and for a cover-only hit the
changed keys inside it. Every round publishes all its fences, then advances the
round register once, then offers (one barrier). A query that faults or runs out ends
the view with `Ended(sub, Failed(..))` to every subscriber. A session Reset drops all
of that session's subscriptions.

The publisher has one FIFO with room for n messages. For a low-level head, call
`mailbox(n, RowsOnly)` or, if the place declares event feeds, `mailbox(n, WithEvents)`.
`place_head` checks the mode against registration before activating the store.
`post(mail)` returns the session's `PublisherPost`. Use `share_post` to share it.
The head's Releases and each session's Join, Subscribes, Unsubscribes and departure
arrive in FIFO order.
So a Subscribe sent after a session saw version v runs at a base no older than v
with no other machinery. A session joins the publisher at its first Subscribe and
leaves when it ends; the publisher drops a session whose client channel is gone. A
client sends `subscribe(sub, key, arg)` and `unsubscribe(sub)` as session events. A
Subscribe whose key is not a query entry ends at once with `Ended(sub,
Refused(NoEntry))`. An owner `try_send`s its Subscribes and Unsubscribes: on a full
publisher inbox a Subscribe is answered `Ended(sub, Refused(Overloaded))` and registers nothing,
and an Unsubscribe is applied at the owner, which drops that sub's rows and Endeds until a Batch
completes its resubscription; the publisher keeps the sub until then or until the session ends.
The publisher never blocks on a session: every send to a
session is a `try_send`. A closed inbox drops that session's subscriptions. A full one ends
nothing: each live subscription whose content did not fit is marked due for repair.
A due subscription keeps its read set, so a commit that hits it still fences the session, but
it is not re-run and sends no diff. Once its owner has made progress (below), the publisher
re-runs it at its base and sends its whole result in a Batch whose `complete` names it, which
the client applies by replacing that subscription's image from empty. A replacing Subscribe, an
Unsubscribe or the session's end clears the mark. Ended entries, a pending Reset and any
answer that did not fit wait in the publisher until the inbox takes them. After each message the publisher retries pending outcomes and the
ledger together at its current base. The publisher keeps no subscription content for a
full inbox. An owner with a head lease wakes the publisher: it counts the events it takes since it last found its
inbox empty, and at the inbox's capacity it offers the publisher a `Drained` by `try_send`
(dropped if the publisher's inbox is full). Just before it, the owner `try_send`s `()` on its
progress channel, a capacity-1 channel whose receiver it handed over at its join; the
publisher takes that token before each delivery pass, and a taken token makes the session's
due subscriptions eligible for repair. So a waiting ledger reaches its client, and a bounced
subscription is repaired, in a quiet place too. An owner that keeps up never offers one. A marked session (an HTTP
group or a one-shot read) ends without waiting on the publisher. At its join it sends the
Receiver of a retirement mark, a channel whose only Sender it keeps and never sends on. To end,
it drops its inbox and the mark, then offers one `Drained` by `try_send`; its joiner calls
`join_marked(task, publisher)`, which joins the task and offers one more, since a failed or
cancelled session skipped its own. After every message but `Halt`, before the retry pass, the
publisher sweeps: in join order, a mark that answers `Closed` retires its session, with its
subscriptions, its Joiner (ledger and mark) and, in the retry pass, its waiting answers. An
unmarked (WebSocket) session sends `Left`. Not built yet: a budget ledger bounding
pending publisher bytes per session.

Each Call item spends a call and its encoded bytes from the session's grant.
A recovered item names a stream and position. A second send of the same
position joins a pending answer when its digest matches. A mismatch closes
the session with 1008. Each send has its own deadline. An unrecovered item
uses a session-local identifier. `hang_up()` closes the session.

`Frame` is the wire envelope of subprotocol `hirsel.16`. Its declared variants fix tags
0 through 25 in order. Hello reports the entry Wants, call demand and optional bookmark.
Welcome carries the Caller, epoch, initial credit, frame maximum, budget, executable
digest, target, `n_place`, keyed time, stream retention, Store ID, branch and queue limits.
`Window` reports demand, cumulative spend and settled cursors. `Credit` reports the current share and cumulative
grant. `WindowRefused` ends a demand that exceeds the maximum grant. Subscribe carries an
optional freshness bound. CallItem, LocalItem and Subscribe each end with an optional 25-byte W3C trace context. Batch carries the version, serving endpoint, age in
milliseconds, groups, recovered outcomes, local outcomes, ordered replies, optional
call credit and an optional `Round` in that order. Even an empty Batch includes both
four-byte option tags, for a 48-byte payload. A `Round` lists queue handles with the
highest terminal position the Batch's images include, and the subscriptions whose
content is still due (RUNNER-SPEC §3 "Queue progress"). Reset carries the same metadata
and outcomes without groups, credit or a round. A Group is a Complete or Delta for one subscription,
ending with its per-slot `SlotCover {slot, cover}` list, where `cover` is `Opaque` or
`Covered(spans, tail)` (RUNNER-SPEC §3 "Coverage"). Each
Row is `{slot, key, value}`. A Row key
is the logical key, with big-endian table and integer key components;
its optional value contains the current value codec's bytes without a stored
schema prefix. Wire serving runs over `runner.serve_wire` / `runner.operate` (below).
Outcome tags are Returned 0, Failed 1, Refused 2, Abandoned 3 and InDoubt 4.
Refusal appends RequestMismatch 6, HistoryUnavailable 7 and StreamFuture 8 after NotAllowed 5.
StreamFuture carries the store's keyed time in milliseconds as a u64. Behind 9 carries
the applied Store position. RoomMembershipQuota 10 carries the session’s u32 membership limit.
An open may end before Welcome with RefusedOpen(Behind) or
a Reset with empty outcomes.
Fault tags are Raised 0, OutOfBytes 1, OutOfTime 2, Gone 3, Conflict 4 and ReplyMax 5.
ReplyMax carries ReplyOver { reply_max: u64, size: u64 }: the entry's bound and the
encoded Returned row the reply would have taken.
An offer containing neither `hirsel.16` nor `hirsel` receives HTTP 400. An offer containing
the neutral `hirsel` without `hirsel.16` receives HTTP 101 selecting `hirsel`, then
Close 4405 `WireRevision` before any Welcome.

The head's stream state is the store's own (`store.admit` and `store.serve`). The gate waits on `store.durable` for the group's last ticket.
Crash-recovery tests run on a disk store under a single-cut crash adapter: at every
filesystem cut, the recovered store holds every version a client saw in a frame reporting
a commit, and a re-send of each position gets its reply byte-equal with the effect once;
one failed journal sync stops the head, and no client saw a version the store lost.

`place(mut r)` is the user's function that registers every entry. An owning
closure is never shareable, so every task that runs entries runs `place` itself.
Wire frame byte fixtures live in `core/programs/runner/frame-vectors.json`.

The wire transport uses reader-funded decoded frames. With payload cap m and q queued
calls, `reader_bytes` reserves `2(1+q)(4m+128) + round8(3m/2) + 8192 + 4096`.
The first term counts both the owner's inbox and requests retained by a stalled
head. The codec admits exact lists; `4m+128` bounds the inline Want list, rounded
identity buffers and the other client variants. The assembly growth and receive
scratch are separate. At m=262144 and q=4 the child allowance is 10,892,544 bytes.

`runner.serve_wire` owns a bounded accept loop and an owner, reader and writer per connection.
`max_sessions` bounds active owners independently of `socket.pending_max`.
The listener can respond with HTTP 503 while a refusal worker is available.
It refuses only when sessions hold every owner. While a site or status request
holds one, the next connection waits for that request to end.

`runner.admitted` carries the bound `Caller`, attenuated entry keys,
recorded arrival and decision times, and byte allowances. The transport binds the
Caller at Hello or at the HTTP request. The wire owner sends the Caller in the
Welcome frame and retains it; no credential byte is kept. Pure `prepare` resolves
current/gone/unknown keys, applies attenuation, decodes under byte and step
bounds, computes the digest, and forms `caller_key || u32-BE(stream)`.
`caller_key` writes the issuer byte, subject length byte and up to 64 subject bytes.

After an anonymous reconnect, the SDK settles pending work as `LocallyUnknown`
and starts at position zero for the new Caller.
The composition root supplies retained activation keys through `retain_gone`.
`Send` is opaque. Other transports use the same preparation and stream-key functions.

`wire_place_service` runs place under `n_place` inside the owner. `Service[C]`
has synchronous step, readiness and finish callbacks. `WireWork` keeps the
binding, granted call and deadline tasks inside the owner. Their results arrive
through its inbox. Welcome and Placed precede calls; a second Hello closes 1008.
Each send keeps its unit through writer handoff. Calls to removed entries still
return `Failed(Gone)` on retry; out-of-range
or unknown slots answer `NoEntry`. The publisher joins lazily on the first Subscribe.
A close flag plus Drained releases publisher state even if the owner closes before
the join acknowledgement, or the publisher inbox is full. Unsubscribe drops queued rows locally.

DONE_MAX is 8192, leaving 8172 reply bytes. Transact checks before commit and
records an oversized reply as Failed(ReplyMax); compute checks without recording.
At q=4 the owner retains at most 41140 bytes of outcome rows, including five local
refusals. The sixth unsent refusal closes 1008. Reset preserves every held Done.
Older stored replies above the bound close 1009, after Welcome, without changing stored bytes.
`max_subs` defaults to 128, with publication rows also bounded by the byte budget.

A read credit is acquired before decoding and returned after dispatch consumes
the input. An admission retaining its input keeps that credit until its decision. Queued, currently dispatched and producer-held frames together use at
most `1+q` credits. The reader owns their allocations even after sending. The
writer's capacity-one channel is a handoff: the owner waits for `Sent` before
offering again. Control frames precede queued data after the current frame. Both
children are cancelled before either is joined. On graceful Close, the children
return their socket halves through the inbox; after joining, the owner calls
`wsock.finish` under the original absolute Close deadline.

The non-overlapping owner reservation is `reader_bytes + 4096` for the children,
`576` for their task records, `192 + 426(1+q) + 24` for its three channels,
`(1+q)(8192+36)` for outcomes, `budget` for publication, twice
`round8(max_frame+14)` for encoding and a pending writer frame, `n_service` and
`n_place` for service state and the Registry, `round8(300(1+q))` for queue growth,
and `32768` for upgrade work, control bytes and the Close timer, plus `4384` for
the Hello timer and its task record. At defaults this is 12,552,254 + n_service +
n_place bytes. Service working space includes its bounded admission job, per-send
deadline tasks and slot metadata. The exact-bound `session_records` law
checks 426-byte inbox items, 288-byte child records and a 320-byte owner record
against charge-v1; `writer_one_frame` checks the handoff's exact 88-byte charge.
Root admission adds the owner record (320), its parent-funded pending lease (56),
the factory's bounded state (at most n_service) and a copied ingress list
`round8(25 * prefix_count)` per live owner. Shared listener bookkeeping includes
the completion channel `64+8*(max_sessions+16)`, the pending credit channel (64), and
owner-map growth (at most `96*max(4,max_sessions)`); these shared records are counted
once. At most sixteen refusal tasks each reserve 16384 working bytes and a
320-byte record. `WireConfig.n_granted` adds an explicit per-owner reservation
for granted entry tasks, inside the session's byte ceiling. It defaults to zero.
The place chooses it to cover the grant tasks it intends to keep live.

`Caller{issuer: u8, subject: Bytes}` names the admitted caller. It is not
secret, and its subject is at most 64 bytes. Issuer 1 is anonymous: its subject is 16
random bytes drawn at Hello. A binding uses its own issuer number from the
fixed table; a later issuer takes the next unused number. The transport binds the
Caller once, at Hello or at the HTTP request. `Admitted` and each request carry it, and the
store's stream key becomes `caller_key || u32-BE(stream)`, so no token byte is
stored. `caller_key` is the issuer, the subject's length and the subject. Neither the store nor
the runner does authorization: a body receives the Caller and decides access itself.
Transact bodies take `(mut Tx, H, Caller, A)`, query bodies `(Tx, H, Caller, A)` and
granted bodies `(G, Caller, A)`.
Queued subscription content is re-checked against current state before it is
sent. Each content unit carries the version it was computed at.
Its writer loads the place's round register and then its session's fence after it
takes the unit and before its first byte, and drops the unit, resetting the
session, when a commit since that version hit one of the session's read sets.
Outcomes are not checked: a call's saved reply is delivered as it was committed,
and a duplicate send returns its saved reply unchanged. The catalog changes only
when `schema` runs in `Migrate` mode, published in one commit; in `Open` mode it only
checks the catalog against the declaration. `store.serve` owns each
admitted position's `Completion`. It runs the body as one isolated execution over
one snapshot and commits the reply with the body's effects. It returns a receipt
for the first delivery.

**Operating a place.**
`operate(config, stop, status, watch)` owns a place from store open to store close.
It supervises a head task (store, activation, publisher), a serve supervisor
with one acceptor child, and the sessions. It publishes
`Starting(Recovering | Activating | Publishing | Listening)`, then `Ready`, then
`Draining` to one `Latest[Status]` root, which any number of readers read
without waiting. It publishes `Ready` only after the activation commit, the
publisher's first base and the bound listener, and starts accepting only after
`Ready`. A stop request starts the drain with one absolute deadline,
D = stop + `grace_ms`. Readiness is withdrawn at once, and admission closes at
min(stop + `lag_ms`, D): the acceptor is cancelled, so the listener refuses.
After that, a new send is `Refused(Overloaded)`, and so is a head FIFO entry
that was never admitted. Admitted work runs to its reply, and then the head
closes the store. At D, every owed send is `Abandoned`, the head is cancelled,
and the store is left at a crash cut for recovery. The result is
`Stopped(next_due)` after a clean drain, `Unstarted` after a clean stop during
startup, or `Forced(n)` at the deadline. With `PlaceConfig.idle = Some(ms)`,
the runner starts a drain with admission closed after both supervisors
confirm the place has been idle for the interval. The place serves `GET /hirsel/status`, a raw route that answers 200
only when `Ready`, with the launch identity and `release_digest`.
`Status.store` is the store's `store.attention` answer: each index with its
state (`Backfilling(cursor)`, `Public` or `Failed(first, second)`), each index's
drift and demotions since the open, and Bucket reclaim failures and whether one is
pending. The head refreshes it between its turns when it changes; it is empty
until the head first serves. The status route does not carry it.
The `fixture` module starts a place through `operate` on a memory or temporary
store, with typed calls whose replies are durable, `seen_at` for the first
batch at or after a version, relative bounds on the place's clock, and release
of every resource on `end` or on drop. It runs natively on real or simulated sockets.

### Presence for a service outside a room

`runner.on_connect` and `runner.on_disconnect` register session hooks. A transact body reads
the session that sent its call with `runner.call_session(tx) -> Option[SessionId]`. It is `None`
for a trigger run, for a keyed claim recovered at open, and in a Place with no disconnect
hook. Disconnect runs after every call of its session is decided, and after a crash it runs
at the next open with cause `Orphaned`.

A service that is no member of a Room learns who sits in it from Store, not from the Room:

1. The Place registers `on_disconnect` and declares a presence table keyed
   `(SessionId, room key)` with an index on the room key.
2. A member calls a transact entry `present(room key)` after each `you`. Its body upserts
   `(runner.call_session(tx), room key) -> Caller`, after applying the rule the admission view
   applies if it needs one. A member that leaves calls `absent`. A kick deletes the row in
   the transaction that makes the admission view return `Denied`.
3. `on_disconnect` deletes the rows under its SessionId. A session holds at most 8 Room
   memberships, so that is at most 8 rows.
4. The service subscribes to a `query` over the index. It receives no Room state or
   messages and reads only what that query allows.

A row means that a live session of this Caller reported a seat in this Room. It is in
commit order, and the commit of that session's disconnect removes it. A member that never
reports is not listed.

### Store triggers

A place enables the trigger library by calling `triggers.migrate` from its
schema migration and setting `PlaceConfig.triggers` before calling
`runner.operate`. The `TriggerConfig` supplies the entry list and the
Caller for triggered transactions. A granted entry's `G` for each attempt comes from
`PlaceConfig.grants.attempt`, a `Mint` whose function
`fn(S, H, TriggerContext) -> Result[G, Capacity]` runs in its own task under
the mint's `mint_bytes` and `mint_steps`. Listing a granted entry without an `attempt` mint
refuses the open with `TriggerNoGrant`; a list of transact entries alone needs no mint and
its triggers run.
With `None` or an empty entry list a place starts no new trigger, but its head still
settles the rows already in its store: cancels and holds run, and a row whose entry is
gone is consumed `Gone`.

A transaction uses `triggers.write(mut tx, tables, entries, target, arg, when)`
with a typed entry reference from `triggers.transact`, `triggers.transact_via` or
`triggers.granted` or `triggers.granted_attempt`. The latter names a body registered with
`runner.granted_attempt`. Its signature is
`fn(G, TriggerContext, Caller, take A) -> Result[R, Capacity] waits`, and it can run only
as a trigger attempt. `triggers.transact_via(definition, run)` names an entry registered with
`transact_via_recovered` or `transact_via_unrecovered`, so a trigger body behind an access
module takes a `Principal` instead of a raw Caller.
The configured list and the registry control which paths the head can dispatch.
Use `AfterCommit` or `At(T)`, where T is in the units of `store.CallInfo.at`.
Read the terminal result by trigger identity with `triggers.outcome` on a
snapshot or `triggers.fetch_outcome` in a transaction.

The `attempt` mint receives a view of the attempt's `TriggerContext`. A body registered
with `runner.granted_attempt` uses that context with `trigger_call` to
invoke a fenced transaction and with `trigger_boundary` to check its attempt and
any committed cancel request before an outside step. `trigger_snapshot` returns a
read-only store snapshot for the current attempt, with a `store.Reader` to read it through, so the run can read rows off
the write lock; a stale or cancelled attempt gets an error instead. `trigger_hold` commits a
request fingerprint hold. A program's own entry may use
`triggers.request_cancel` or `triggers.release` in a transaction. Passing a
revision to release changes the stamp and clears the hold together. The next
start keeps the trigger identity and increments the attempt. A deploy or install
settles each run it would hold in its own activation commit, by the fate its
operator gives (see "Held runs" below).

The store step library gives a granted trigger a confined process body.
Include `steps.declare_tables` in the place migration and `steps.register` in the
place registry. Schedule a run with `steps.schedule`, which writes its step
cap in the same transaction as the trigger. The granted entry calls
`steps.run` with the attempt context, a map of grants keyed by step index,
codec input, and a plain body. The body receives the opaque context and input.
A callback receives the grant at its own index.

Use `steps.step` with a `StaticFn` for an outside operation. Pass the callback's
inputs in the step argument. The wrapper makes the started row
durable before calling and the result row durable before returning a value or
`Callback(E)`. After a crash the run's next attempt runs the body from the top:
each finished step returns its recorded result without calling again, and a step
that started and has no result returns `InDoubt(id)` instead of calling again. When a step returns
`InDoubt(id)`, `steps.resolve` takes the original callback descriptor and a
separate static lookup that can record a result under `steps.outside_key(id)`.
Use `steps.resend` only when the program decides to send again with the original
callback. Both calls check the step identity and original request fingerprint.
The fingerprint covers the step kind, callback identity, argument, result and
error schemas, and encoded argument. A mismatch places a hold on the run.

Use `steps.register_transaction` to register a plain transaction callback as
an attempt entry. `steps.transaction` commits its result, writes and any
triggers together. If the callback returns a typed error, the transaction
keeps the error result and rolls back the callback's writes. A park uses this
form to commit its state and a fresh `At(T)` trigger, then returns from the
process.

#### Inspecting trigger and schedule history

Use [`hirsel store rows`](../../../docs/spec/cli.md#store-commands) with the
Place's Store as `SOURCE`. For a generic trigger, look up its key in
`store.triggers.pending` for the current due time, attempt number, state, hold
and cancel flag. Runner updates this row in place. At terminal settlement it
deletes the pending row and writes the outcome under the same key in
`store.triggers.outcomes`. Place code can make the same lookup by trigger ID with
`triggers.pending_at` and `triggers.outcome` on a snapshot, or
`triggers.fetch_pending` and `triggers.fetch_outcome` in a transaction.

Runs using `steps` retain their cap in `store.steps.caps` and their step rows
in `store.steps.rows` after terminal settlement. A started step holds the
request fingerprint, attempt number, and first start time. A finished step
holds the fingerprint and the result, including a callback error. With the
step ID and the callback's result and error types, `steps.recorded` reads a
finished result.

For a named schedule, read `runner.schedules` with `--key NAME`, or call
`schedule.status` in a Place transaction. The schedule keeps its next anchor,
alarm ID, last business run ID, and recent events. `Ran(anchor, id)` records
that the alarm enqueued a business run. Look up `id` in the trigger outcomes
to see how that run finished. `Skipped(anchor)` records that the previous run
was still unsettled. Each settled tick trims the oldest events under
[`entry.schedule.history`](../../../docs/operator-settings.md#entry-schedule-history).
At zero, the schedule still keeps its next alarm and last run ID.

For fire attempts, search the host's configured OTLP collector for
[`trigger.fire` spans](../../programs/runner/RUNNER-SPEC.md#telemetry). The
`hirsel.record` attribute carries the fire result, entry ordinal, attempt
number, lateness and retry delay. Export depends on the
[host telemetry settings](../../../docs/spec/launch.md#the-telemetry-unit) and
sampling. Runner writes these diagnostic spans outside the Store.

### Claimed work

A queue family hands trigger rows to clients (RUNNER-SPEC §12.6).
`triggers.family(name, lease_ms, max_attempts, release)` names it; `release` is a listed
transact entry taking `triggers.Released[A]`. A transaction writes an item with
`triggers.enqueue(mut tx, tables, entries, family, key, arg, when)`. The Place's own
entries call `triggers.claim`, `triggers.renew` and `triggers.complete` with the bound
Caller, and a `query_as` over the slot `triggers.ready_slot()` answers
`triggers.ready_answer`. A client serves a queue with `client.serve` and waits for work
with `client.claim`; renew and complete are ordinary calls. `triggers.request_cancel`
cancels an item as it cancels any trigger.

### Held runs

A new activation (a deploy, a standalone install or a `hirsel dev` rebuild) would
**hold** a run that the old code started: without a fate, NEW's next start of the run
parks it under a `Revision` hold. The activation therefore settles each held run in its
own commit, according to the chosen fate.

A row is held when its cancel is not requested and either it is parked, or it is a
granted run that started under a revision stamp other than NEW's identity digest. A
row that has not started, or whose cancel is requested, is not held. A held run whose
entry NEW no longer has is still held: once released, NEW's head consumes it `Gone`
with no body run. The trigger report lists the rows as `held`, `cancelling`, `gone`,
`changed` and `unchanged`.

The fates are `runner.fate.HeldFate = Release | Cancel`, given as
`Fates(all, entries)`. Each `EntryFate(path, fate)` in `entries` names one entry
path, and that element wins over `all`. Both fates rewrite the row in the activation
commit. The row keeps its identity, argument, due time and attempt counter, and its
state is `Waiting`, so no attempt stays current:

- `Release` stamps the run with NEW's identity digest and leaves `cancel` false.
  NEW's head then runs attempt n + 1 on NEW's code, once. The run's recorded steps
  stay valid: each finished step returns its recorded result.
- `Cancel` sets `cancel`, and NEW's head commits the terminal `Cancelled` at the
  row's due time, as after `triggers.request_cancel`.

**There is no default.** An activation that finds a held row with no fate, or an
`entries` path that names no pending row and no entry of OLD or NEW, is refused
`Unsettled` before it publishes a cut. Nothing changes: a hosted deploy is held for
the operator's decision with OLD still serving (`hirsel op decide`), and a standalone
install exits 1 with the report on stderr. An
activation with no held row needs no fate.

Who supplies the fate:

| Activation | Fate |
|---|---|
| `hirsel deploy` | `--held release\|cancel` and `--held-entry PATH=release\|cancel`, sent on Begin's `held` field |
| A standalone install | the place arguments `--hirsel-held=release\|cancel`<!-- doc-ref: external --> and `--hirsel-held-entry=PATH=release\|cancel`<!-- doc-ref: external -->, next to `--hirsel-install` |
| `hirsel dev` | always `Release` on every install into the store it supervises; dev refuses `--hirsel-held` among the program arguments |
| A hosted install child | none, so a held run fails `Unsettled` and an operator settles it |
| `places.upgrade` of an open class's child, a harness proposal included | the `fates` the Hub passes; a held run with no fate refuses the call `Unsettled`, and nothing holds |

A released run can be held again. NEW's body runs from the top, and at a step whose
recorded request differs from NEW's request the step library parks it under a
`Request` hold stamped with NEW's digest. The trigger report cannot predict this.
The next activation's fate settles it, or the program does with `triggers.release`
or `triggers.request_cancel`. The report keys each `held` group by
`hold = Cut | Revision(same_code) | Request(same_code)`. Releasing a
`Request(same_code: true)` group again on unchanged code reaches the same hold
again.

