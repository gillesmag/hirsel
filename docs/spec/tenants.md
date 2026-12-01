# Tenants

`tenants@1` is the toolchain package a Hub uses to keep track of the children of its Place
classes ([Launch, "Place classes"](launch.md#place-classes)). The platform owns what must
commit together or be approved: a child's identity, store, charge, route and removal. The
package owns what is policy and lives in the Hub's own Store: which children the Hub wants,
under which keys, in which state, and how a child proves itself to the Hub.

| concern | owner |
|---|---|
| key to `PlaceKey`, the child's store, the class bound, the tombstone | the platform |
| the application key of each child and its epoch | `tenants@1` (TEN-1, TEN-2) |
| `Creating`, `Active`, `Suspended`, `Removed` | `tenants@1` (TEN-3) |
| calling `places.ensure` and `places.remove` durably | `tenants@1` (TEN-4) |
| drift between the directory and the class | `tenants@1` (TEN-5) |
| a child's credential for calling the Hub | `tenants@1` (TEN-6) |

The package is pure Hirsel. Its modules are `keys`, `lifecycle`, `directory`, `effects`,
`reconcile` and `child`. `keys`, `lifecycle` and `child` take no capability but a `Secret`
and use no Store. Billing, plans, onboarding flows and the Hub's own credential for calling a
child are the application's.

### TEN-1: Keys

`keys` is the only builder of a composite application key. A key is a list of
**components**, each a byte string. `join` writes each component as its length followed by
its bytes. The length is an unsigned LEB128 number in its shortest form. `prefix` writes
leading components the same way, and `split` reads a key back.

```hirsel signatures tenants/keys
// package tenants, module keys
pub fn join(parts: List[Bytes]) -> Bytes
pub fn prefix(parts: List[Bytes]) -> Bytes
pub fn split(key: Bytes) -> Option[List[Bytes]]
```

- **Prefix-free.** `prefix(p)` is a byte prefix of `join(k)` exactly when the components of
  `p` are the leading components of `k`. `places.within(sessions, keys.prefix([tenant]))`
  therefore reaches the keys whose first component is `tenant` and no others
  ([CAP-7](capabilities.md#cap-7-attenuation)): narrowed for tenant `ab`, an `ensure` of a
  session of tenant `abc` answers `Error(Denied)` without a host effect.
- **One spelling.** Two lists of components join to the same bytes only when they are the
  same list. `split` answers `None` for bytes `join` does not write: a length that runs
  past the end, or a length not in its shortest form.
- **Permanent.** A key names a child's store for good
  ([Launch, "Identity"](launch.md#place-classes)), so this encoding does not change within
  `tenants@1`.
- A Hub that builds a class key any other way gets no guarantee from `within`.

### TEN-2: Directories

A **directory** is the Hub's record of one Place class. A Hub with several classes declares
one directory per class, each under its own **directory name**. Everything the package
stores, schedules and reconciles is keyed by that name, so two directories in one Store
share no row.

```hirsel signatures tenants/directory
// package tenants, module directory
pub opaque type Directory: shareable + send
pub type Row: codec + send {
    entry: lifecycle.Entry,
    seed: Bytes
}
pub type Error: send = Name | SlugTaken | Lifecycle(lifecycle.Invalid) | Store(store.Error)
    | Trigger(runner.triggers.Error)

pub fn declare(mut d: store.Declare, label: String) -> Result[Directory, Error]
pub fn name(dir: Directory) -> String
pub fn key(id: Bytes, epoch: u32) -> Bytes
pub fn entry_of(class_key: Bytes) -> Option[(Bytes, u32)]
pub fn row(tx: store.Tx, dir: Directory, id: Bytes) -> Result[Option[Row], Error]
pub fn add(mut tx: store.Tx, dir: Directory, id: Bytes, seed: Bytes) -> Result[lifecycle.Effect,
    Error]
pub fn apply(mut tx: store.Tx, dir: Directory, id: Bytes, event: lifecycle.Event) -> Result[
    lifecycle.Effect, Error]
pub fn reach(tx: store.Tx, dir: Directory, id: Bytes) -> Result[Option[places.Reach], Error]
pub fn entries(tx: store.Tx, dir: Directory) -> Result[List[(Bytes, lifecycle.Entry)], Error]
pub fn alias(mut tx: store.Tx, dir: Directory, slug: String, id: Bytes) -> Result[(), Error]
pub fn unalias(mut tx: store.Tx, dir: Directory, slug: String) -> Result[(), Error]
pub fn resolve(tx: store.Tx, dir: Directory, slug: String) -> Result[Option[Bytes], Error]
```

- **Name.** A directory name is one to 64 bytes of `a` to `z`, `0` to `9` and `_`.
  `declare` refuses any other with `Error(Name)`. It declares the tables
  `tenants.<name>` and `tenants.<name>.slugs`.
- **Entry.** An entry is one child the Hub wants or once wanted. Its **id** is
  `keys.join` of the components the application chose, and it never changes. Its row holds
  the lifecycle entry of TEN-3 and the application's seed bytes.
- **Class key.** The key a child is registered under is `key(id, epoch)`: the id followed
  by one more component, the epoch as four bytes, most significant first. A prefix of the
  id's components is a prefix of the class key, so TEN-1 holds for it. `entry_of` reads
  the id and epoch back, and answers `None` for a key `key` does not write.
- **Epoch.** The platform never serves a removed key again
  ([Launch, "`remove`"](launch.md#place-classes)). An entry that is added again after its
  removal takes the next epoch and so a new class key, a new child and a new store. The
  row of a removed entry stays, because its epoch is what keeps the next key new.
- **Seed.** `add` records the application's seed bytes. They are part of what the child is
  created with (TEN-6) and are the same bytes on every later `ensure` of that epoch, which
  the platform requires ([Launch, "The seed"](launch.md#place-classes)).
- **Slugs.** A slug is a mutable name for an id. `alias` points a slug at an id and answers
  `Error(SlugTaken)` when the slug names another id. A rename is `alias` of the new slug
  and `unalias` of the old one in one transaction. No class key contains a slug, so a
  rename moves no child.
- `reach` answers the entry's `Reach` only while the entry is `Active`. `entries` answers
  every entry by id, in ascending order of id.

### TEN-3: Lifecycle

The lifecycle is one pure function over an entry. It reads no clock and no Store.

```hirsel signatures tenants/lifecycle
// package tenants, module lifecycle
pub type State: codec + key + send = Creating | Active | Suspended | Removed
pub type Entry: codec + send {
    epoch: u32,
    state: State,
    reach: Option[places.Reach],
    refused: Option[places.Refused]
}
pub type Event: codec + send = Add | Ensured(u32, places.Reach) | Refused(u32, places.Refused)
    | Suspend | Resume | Remove
pub type Effect: codec + key + send = Nothing | Ensure(u32) | Remove(u32)
pub type Invalid: codec + key + send = Exists | Unknown | NotActive | NotSuspended | Epochs
pub type Step: codec + send {
    entry: Entry,
    effect: Effect
}

pub fn step(take prior: Option[Entry], event: Event) -> Result[Step, Invalid]
pub fn wanted(entry: Entry) -> bool
```

| prior | event | next | effect |
|---|---|---|---|
| none | `Add` | `Creating`, epoch 1 | `Ensure(1)` |
| `Removed`, epoch `n` | `Add` | `Creating`, epoch `n + 1`, no reach, no refusal | `Ensure(n + 1)` |
| any other entry | `Add` | `Error(Exists)` | |
| none | any other event | `Error(Unknown)` | |
| `Creating`, epoch `e` | `Ensured(e, reach)` | `Active` with `reach`, no refusal | `Nothing` |
| `Active` or `Suspended`, epoch `e` | `Ensured(e, reach)` | the same state with `reach`, no refusal | `Nothing` |
| not `Removed`, epoch `e` | `Refused(e, Gone)` | `Removed`, no reach, refusal `Gone` | `Nothing` |
| not `Removed`, epoch `e` | `Refused(e, r)`, any other `r` | the same state, refusal `r` | `Nothing` |
| `Active` | `Suspend` | `Suspended` | `Nothing` |
| `Suspended` | `Resume` | `Active` | `Nothing` |
| not `Removed`, epoch `e` | `Remove` | `Removed`, no reach | `Remove(e)` |
| `Removed` | `Remove`, `Ensured`, `Refused` | unchanged | `Nothing` |

- **An answer names its epoch.** `Ensured` and `Refused` for an epoch other than the
  entry's change nothing and have no effect. A late answer about an earlier child never
  activates a later one.
- **`Gone` is final here too.** A child whose key the platform answers `Gone` for cannot
  come back, so the entry becomes `Removed`. The application adds it again to take a new
  epoch.
- `Suspend` of an entry that is not `Active` answers `Error(NotActive)`, and `Resume` of
  one that is not `Suspended` answers `Error(NotSuspended)`. `Add` of a `Removed` entry
  at the last epoch answers `Error(Epochs)`.
- `Suspended` is the Hub's own state. The platform does not know it: the child stays
  registered, and what the Hub withholds from it is the Hub's reach (TEN-2) and its
  credential check (TEN-6).
- The effect is what the transaction that applied the event must schedule (TEN-4).
- `wanted` answers whether an entry intends a child: every state but `Removed` (TEN-5).

### TEN-4: The `ensure` and `remove` steps

The two outside calls run as durable Runner steps
([RUNNER-SPEC §12](../../core/programs/runner/RUNNER-SPEC.md)). The transaction that
applies a lifecycle event stages the job its effect names, so an entry and its job commit
together. A granted worker entry of the Hub drives the job.

```hirsel signatures tenants/effects
// package tenants, module effects
pub type Grant: send {
    classes: Map[String, places.Places],
    hub: Secret
}
pub type Call: codec + key + send = Ensure(Bytes) | Remove
pub type Job: codec + key + send {
    directory: String,
    key: Bytes,
    call: Call
}
pub type Answer: codec + send = Reached(places.Reach) | Refused(places.Refused) | Removed
pub type Ack: codec + send {
    job: Job,
    answer: Answer
}
pub opaque type Worker

pub fn worker[G, R](steps: runner.steps.Tables, entry: StaticFn[fn(G, runner.Caller, take Job) ->
    Result[R, Capacity] waits]) -> Result[Worker, directory.Error]
pub fn allow(mut entries: runner.triggers.Entries, w: Worker) -> Result[(), directory.Error]
pub fn register[G: send, H: shareable + inert + send, App: inert + send, R: codec](
    mut reg: runner.Registry[G, H], triggers: fn(H) -> runner.triggers.Tables, steps: fn(H) ->
    runner.steps.Tables, app: fn(H) -> App, entry: StaticFn[fn(G, runner.Caller, take Job) ->
    Result[R, Capacity] waits], fold: StaticFn[fn(mut store.Tx, App, Ack) -> Result[(), ()]],
    encoded: u64, budget: u64) -> Result[(), runner.RegisterError]
pub fn stage(mut tx: store.Tx, w: Worker, dir: directory.Directory, id: Bytes,
    effect: lifecycle.Effect) -> Result[(), directory.Error]
pub fn drive[H: inert + send](mut ctx: runner.steps.Ctx[Grant], take job: Job, fold: StaticFn[fn(
    mut store.Tx, H, Ack) -> Result[(), ()]]) -> Result[(), runner.steps.StepError[()]] waits
pub fn run(context: runner.TriggerContext, take grant: Grant, take job: Job, body: fn(
    mut runner.steps.Ctx[Grant], take Job) -> Result[(), runner.steps.StepError[()]] waits) ->
    Result[(), runner.steps.StepError[()]] waits
pub fn settle(mut tx: store.Tx, dir: directory.Directory, ack: Ack) -> Result[(), directory.Error]
```

- **A job names a class key.** `stage` writes `Job(directory, key(id, e), call)`: `Ensure`
  with the entry's seed bytes for the effect `Ensure(e)`, `Remove` for `Remove(e)`, and
  nothing for `Nothing`. `worker` names the Hub's granted entry that the jobs run on, and
  that entry calls `run` with a body that calls `drive`. The Hub hosts its place with
  `register` in its registration and `allow` on its trigger entries.

- **The grant names classes by directory.** `Grant.classes` maps a directory name to the
  `Places` of its class. A job for a directory the grant does not name answers
  `Refused(Denied)` and calls nothing.
- **Only the granted entry holds `Places`.** A Place gets authority only through a
  granted entry's mint, so the Hub's mint gives the `Grant` to the entry `worker` names,
  and `drive` and `census` run there. A transact or query entry never holds `Places`:
  `stage` and `repair` only write jobs, and a Hub that wants a `census` before `repair`
  runs it in a granted entry and passes the keys on.
- **`Ensure`** calls `places.ensure(p, key, seed)` with the seed of TEN-6. `Created` and
  `Exists` both answer `Reached(reach)`. **`Remove`** calls `places.remove(p, key)` and
  answers `Removed`. A refusal answers `Refused(r)`.
- **The answer is recorded by the fold.** `drive` runs the call as one keyed step and then
  the application's `fold` as one fenced transaction. The fold calls `settle`, which
  applies `Ensured(e, reach)` or `Refused(e, r)` through TEN-3 to the entry
  `entry_of(key)` names. `Removed`, and any answer to a `Remove`, changes no row.
- **A lost answer is safe.** Both calls change the catalog or do not, and calling again
  with the same arguments is safe ([CAP-5](capabilities.md#cap-5-provider-operations)).
  A step left in doubt is resolved by making the same call again. `Unavailable` is
  recorded as the entry's refusal and the job ends: TEN-5 stages it again.
- The package keeps no retry timer of its own.

### TEN-5: Reconciliation

Reconciliation compares one directory with the listing of its class and converges the
class to the directory's intent. It runs only when the application schedules it.

```hirsel signatures tenants/reconcile
// package tenants, module reconcile
pub type Drift: codec + key + send = Missing(Bytes, u32) | Unwanted(Bytes)

pub fn plan(rows: List[(Bytes, lifecycle.Entry)], children: List[Bytes]) -> List[Drift]
pub fn census(grant: effects.Grant, take directory: String) -> Result[List[Bytes],
    places.Refused] waits
pub fn repair(mut tx: store.Tx, w: effects.Worker, dir: directory.Directory, children: List[
    Bytes]) -> Result[List[Drift], directory.Error]
```

- **Intent.** An entry that is `Creating`, `Active` or `Suspended` at epoch `e` intends
  the child `key(id, e)` to be registered. The directory intends no other key of the
  class to be registered: not an earlier epoch of a live entry, not any epoch of a
  `Removed` entry, and not a key no entry accounts for.
- **`plan`** is pure. `rows` is every entry of the directory by id, and `children` is
  every registered key of the class. It answers `Missing(id, e)` for each intended child
  that is not listed and `Unwanted(key)` for each listed key that is not intended, in
  ascending order of id and then of key.
- **`census`** reads the whole class through `places.list`, page after page, and answers
  every key or the refusal that stopped it. It never answers part of a class.
- **`repair`** reads every row of the directory, calls `plan` with `children`, stages
  `Ensure(e)` for each `Missing` and a removal of the key for each `Unwanted`, and
  answers the drift it found. An empty answer means the directory and the listing agreed.
- **Convergence.** With no other change, a class that `repair` was run on has, once the
  staged jobs have answered, exactly the intended children that the platform will still
  register. A missing child whose key is `Gone` cannot be registered again: its entry
  becomes `Removed` (TEN-3) and the next `plan` does not name it.
- **A listing may be older than the rows.** An entry added after the listing was read is
  `Missing` and is ensured again, which changes nothing. An entry removed after it is
  `Unwanted` and is removed again, which answers `Ok`. A row is written before its child
  and is never deleted, so a registered child is `Unwanted` only when the directory says
  so or has lost its row.
- **A lost row removes a child.** A Hub whose Store was restored to an earlier state has
  no row for a child it registered later, and `repair` removes that child for good. Such
  a Hub calls `census` and `plan`, which change nothing, and decides before it calls
  `repair`.

### TEN-6: A child calls the Hub

The platform attests nothing about a caller
([Launch, "Front route"](launch.md#place-classes)), so a Hub entry that a child calls
authenticates the child itself. The Hub holds one `Secret`, the **hub secret**, and stores
no secret per child.

```hirsel signatures tenants/child
// package tenants, module child
pub type Seed: codec + send {
    directory: String,
    mac: Bytes,
    body: Bytes
}
pub type Bound: codec + key + send {
    directory: String,
    key: Bytes,
    expires_ms: u64
}
pub type Rejected: codec + key + send = Malformed | Mac | Expired

pub fn mac_key(hub: Secret, directory: String, key: Bytes) -> Result[Bytes, MacError]
pub fn seed(hub: Secret, directory: String, key: Bytes, body: Bytes) -> Result[Bytes, MacError]
pub fn open(raw: Bytes) -> Option[Seed]
pub fn credential(s: Seed, key: Bytes, expires_ms: u64) -> Bytes
pub fn verify(hub: Secret, presented: Bytes, now_ms: u64) -> Result[Bound, Rejected]
```

- **The child's key.** `mac_key` is
  `k = HMAC-SHA256(hub secret, "tenants.v1.child" ‖ keys.join([directory, key]))`, with
  `key` the class key. Each child of each directory has its own `k`.
- **The seed carries `k`.** The seed a child is created with is
  `keys.join([directory, k, body])`, with `body` the application's seed bytes (TEN-2).
  `effects` builds it at the call, so `k` is in no row of the Hub. The child reads it with
  `open(places.seed_bytes(s))`. The Hub's origin is not in the seed: it reaches the child
  through its class line's `Net` grant, which is the same for every child and changes by
  deploy, while a seed binds once.
- **The child signs.** `credential` is
  `keys.join([directory, key, expires, tag])`, with `expires` the expiry in wall
  milliseconds as eight bytes, most significant first, and
  `tag = HMAC-SHA256(k, "tenants.v1.call" ‖ keys.join([directory, key, expires]))`. The
  child presents it as the credential of its wire session.
- **The Hub recomputes.** In its `Wire.bind`, the Hub calls `verify`. It reads the three
  leading components, recomputes `k` from the hub secret, and checks the tag. It answers
  `Bound(directory, key, expires_ms)` or `Malformed`, `Mac` or `Expired` (an expiry at or
  before `now_ms`). The binding the Hub makes names `(directory, key)` and ends at the
  expiry.
- **What a credential proves.** That its presenter holds the `k` of exactly that directory
  and class key. A child of one directory cannot present as a child of another, or as
  another key of its own directory. `verify` reads no row: a Hub that suspends or removes
  an entry also refuses its binding by the entry's state (TEN-3).
- Rotating the hub secret changes every `k`, and a seed binds once, so the hub secret is
  not rotated while a child lives.

### TEN-7: The Hub in the middle

A child never holds a `Places` grant
([Launch, "The class line"](launch.md#place-classes)). A child that needs a sibling of
another class calls an entry of the Hub, and the Hub serves it with its own grant, narrowed
to the caller first:

```text
// Hub entry, called by a Tenant child. `tenant` is the component the binding of TEN-6 names.
let scoped = places.ensure_only(places.within(sessions, keys.prefix([tenant])))
let reach = places.ensure(scoped, directory.key(keys.join([tenant, session]), 1), seed)
```

The narrowing is the fence, not the Hub's own argument checking: a session key of another
tenant answers `Error(Denied)` before any host effect (TEN-1). One approval line per class
and one directory per class stay the only places where a child is created.
