# Tenants

[`hirsel.ai/tenants@1`](https://github.com/hirsel-lang/durable/tree/main/tenants)
keeps track of a Hub's Place-class children ([Launch, "Place classes"](launch.md#place-classes)). The platform owns what must
commit together or be approved: a child's identity, store, charge, route and removal. The
package owns what is policy and lives in the Hub's own Store: which children the Hub wants,
under which keys, in which state, and how a child proves itself to the Hub.

| concern | owner |
|---|---|
| birth counter, `PlaceKey`, child Store, class bound and withdrawal | the platform |
| the application key of each child and its epoch | `hirsel.ai/tenants@1` (TEN-1, TEN-2) |
| `Creating`, `Active`, `Suspended`, `Removed` | `hirsel.ai/tenants@1` (TEN-3) |
| calling `places.ensure` and `places.remove` durably | `hirsel.ai/tenants@1` (TEN-4) |
| drift between the directory and the class | `hirsel.ai/tenants@1` (TEN-5) |
| a child's credential for calling the Hub | `hirsel.ai/tenants@1` (TEN-6) |
| which template each child of an open class runs, and moving it | `hirsel.ai/tenants@1` (TEN-2, TEN-8) |

The package is pure Hirsel. Its modules are `keys`, `lifecycle`, `directory`, `effects`,
`reconcile`, `rollout` and `child`. `keys`, `lifecycle` and `child` take no capability but a `Secret`
and use no Store. Billing, plans, onboarding flows and the Hub's own credential for calling a
child are the application's.

### TEN-1: Keys

`keys` is the only builder of a composite application key. A key is a list of
**components**, each a byte string. `join` writes each component as its length followed by
its bytes. The length is an unsigned LEB128 number in its shortest form. `prefix` writes
leading components the same way, and `split` reads a key back.

See the [`keys` module](https://github.com/hirsel-lang/durable/blob/main/tenants/keys.hirsel) for its public declarations.

- **Prefix-free.** `prefix(p)` is a byte prefix of `join(k)` exactly when the components of
  `p` are the leading components of `k`. `places.within(sessions, keys.prefix([tenant]))`
  therefore reaches the keys whose first component is `tenant` and no others
  ([CAP-7](capabilities.md#cap-7-attenuation)): narrowed for tenant `ab`, an `ensure` of a
  session of tenant `abc` answers `Error(Denied)` without a host effect.
- **One spelling.** Two lists of components join to the same bytes only when they are the
  same list. `split` answers `None` for bytes `join` does not write: a length that runs
  past the end, or a length not in its shortest form.
- **Stable encoding.** The application key addresses the current birth
  ([Launch, "Identity"](launch.md#place-classes)), so this encoding does not change within
  `hirsel.ai/tenants@1`.
- A Hub that builds a class key any other way gets no guarantee from `within`.

### TEN-2: Directories

A **directory** is the Hub's record of one Place class. A Hub with several classes declares
one directory per class, each under its own **directory name**. Everything the package
stores, schedules and reconciles is keyed by that name, so two directories in one Store
share no row.

See the [`directory` module](https://github.com/hirsel-lang/durable/blob/main/tenants/directory.hirsel) for its public declarations.

- **Name.** A directory name is one to 64 bytes of `a` to `z`, `0` to `9` and `_`.
  `declare` refuses any other with `Error(Name)`. It declares the tables
  `tenants.<name>` and `tenants.<name>.slugs`.
- **Entry.** An entry is one child the Hub wants or once wanted. Its **id** is
  `keys.join` of the components the application chose, and it never changes. Its row holds
  the lifecycle entry of TEN-3 and the application's seed bytes.
- **Class key.** The id is the complete class key, including when a removed entry is
  added again. The platform allocates a fresh PlaceKey and Store on each new birth.
- **Membership epoch.** The directory retains its `Removed` policy row and advances its
  epoch on re-add. Jobs, callbacks and credentials carry this application version.
- **Seed.** `add` records the application's seed bytes. They are part of what the child is
  created with (TEN-6) and are the same bytes on every later `ensure` of that epoch, which
  the platform requires ([Launch, "The seed"](launch.md#place-classes)).
- **Template.** The row is the only record of which template an entry's child runs. In a
  directory of an open class ([Launch, "Published classes"](launch.md#published-classes)), `add`
  takes the template its child is ensured on, and the row names it until a move of the
  child to another template answers `Ok` (TEN-8). In a directory of a fixed class,
  whose children all run the class line's template, every row's `template` is `None`.
  `unmoved` holds the refusal of the last move the child was asked to make, with the
  template it was asked to move to, until a move answers `Ok`. An entry added again
  after its removal takes the template `add` names and no refusal.
- **Slugs.** A slug is a mutable name for an id. `alias` points a slug at an id and answers
  `Error(SlugTaken)` when the slug names another id. A rename is `alias` of the new slug
  and `unalias` of the old one in one transaction. No class key contains a slug, so a
  rename moves no child.
- `reach` answers the entry's `Reach` only while the entry is `Active`. `entries` answers
  every row by id, in ascending order of id.

### TEN-3: Lifecycle

The lifecycle is one pure function over an entry. It reads no clock and no Store.

See the [`lifecycle` module](https://github.com/hirsel-lang/durable/blob/main/tenants/lifecycle.hirsel) for its public declarations.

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
| not `Removed`, epoch `e` | `Remove` | `Removed`, no reach | `Remove(reach.place)` if known, otherwise `Nothing` |
| `Removed` | `Remove`, `Ensured`, `Refused` | unchanged | `Nothing` |

- **An answer names its epoch.** `Ensured` and `Refused` for an epoch other than the
  entry's change nothing and have no effect. A late answer about an earlier child never
  activates a later one.
- A matching `Gone` refusal closes this membership. The application can add the
  same id again at the next epoch.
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

See the [`effects` module](https://github.com/hirsel-lang/durable/blob/main/tenants/effects.hirsel) for its public declarations.

- **A job names a class key.** `stage` writes `Job(directory, id, call)`. Ensure carries
  the membership epoch, seed body and template. Remove carries the expected PlaceKey.
  Upgrade carries both the membership epoch and expected PlaceKey. The worker stages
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
- **`Ensure`** calls `places.ensure(p, key, seed)` with the seed of TEN-6, through
  `places.on(p, template)` when the row names a template. `Created` and `Exists` both
  answer `Reached(reach)`. **`Remove`** calls `places.remove(p, key, expected)` and answers
  `Removed`. A refusal answers `Refused(r)`. **`Upgrade(template, fates)`** calls
  `places.upgrade(places.on(p, template), key, expected, fates)` and answers `Moved(m)` or
  `Unmoved(r)` (TEN-8).
- **The answer is recorded by the fold.** `drive` runs the call as one keyed step and then
  the application's `fold` as one fenced transaction. The fold calls `settle`, which
  applies `Ensured(e, reach)` or `Refused(e, r)` through TEN-3 to the entry
  named by the job. A successful ensure for an ended membership stages removal of
  the returned PlaceKey. A remove answer changes no row. An
  answer to an `Upgrade` is recorded as TEN-8 states.
- **A lost answer is safe.** Both calls change the catalog or do not, and calling again
  with the same arguments is safe ([CAP-5](capabilities.md#cap-5-provider-operations)).
  A step left in doubt is resolved by making the same call again, and an `upgrade` made
  again joins the same move or answers `Current`
  ([Launch, "`upgrade`"](launch.md#published-classes)). `Unavailable` is
  recorded as the entry's refusal and the job ends: TEN-5 stages it again.
- The package keeps no retry timer of its own.

### TEN-5: Reconciliation

Reconciliation compares one directory with the listing of its class and converges the
class to the directory's intent. It runs only when the application schedules it.

See the [`reconcile` module](https://github.com/hirsel-lang/durable/blob/main/tenants/reconcile.hirsel) for its public declarations.

- A wanted entry intends one child under its id, seeded for its current membership.
  `census` pages through `places.list` and returns all listed keys and Reaches or the
  refusal that stopped it.
- `plan` reports `Missing(id, epoch, observed)` if the listing and the wanted entry
  lack a matching Reach. It reports `Unwanted(key, place)` for listed children
  without a wanted entry. `repair` stages a job for each result.
- A missing child is ensured with this membership's seed. When that ensure conflicts,
  a repair job with an observed PlaceKey removes only that birth and repeats the
  ensure. A stale listing cannot withdraw a later birth. An unwanted child is also
  removed by its observed PlaceKey. With no concurrent change or platform refusal,
  one round leaves each wanted entry with its child's Reach.
- **A lost row removes a child.** A Hub whose Store was restored to an earlier state has
  no row for a child it registered later, and `repair` removes that child for good. Such
  a Hub calls `census` and `plan`, which change nothing, and decides before it calls
  `repair`.

### TEN-6: A child calls the Hub

The platform attests nothing about a caller
([Launch, "Front route"](launch.md#place-classes)), so a Hub entry that a child calls
authenticates the child itself. The Hub holds one `Secret`, the **hub secret**, and stores
no secret per child.

See the [`child` module](https://github.com/hirsel-lang/durable/blob/main/tenants/child.hirsel) for its public declarations.

- **The child's key.** `mac_key` computes HMAC-SHA256 with the hub secret. Its input
  starts with the ASCII bytes of `tenants.v1.child`, followed by
  `keys.join([directory, key, epoch])`. Here `key` is the class key and `epoch` is the
  four-byte big-endian membership epoch. The 32-byte result is the membership's key `k`.
- **The seed carries `k`.** The seed a child is created with is
  `keys.join([directory, epoch, k, body])`, with `body` the application's seed bytes (TEN-2).
  `effects` builds it at the call, so `k` is in no row of the Hub. The child reads it with
  `open(places.seed_bytes(s))`. The Hub's origin is not in the seed: it reaches the child
  through its class line's `Net` grant, which is the same for every child and changes by
  deploy, while a seed binds once.
- **The child signs.** `credential` is
  `keys.join([directory, key, epoch, expires, tag])`, with `expires` the expiry in wall
  milliseconds as eight bytes, most significant first, and
  `tag = HMAC-SHA256(k, "tenants.v1.call" ‖ keys.join([directory, key, epoch, expires]))`. The
  child presents it as the credential of its wire session.
- **The Hub recomputes.** In its `Wire.bind`, the Hub calls `verify`. It reads the four
  leading components, recomputes `k` from the hub secret, and checks the tag. It answers
  `Bound(directory, key, epoch, expires_ms)` or `Malformed`, `Mac` or `Expired` (an expiry at or
  before `now_ms`). The binding the Hub makes names `(directory, key, epoch)` and ends at the
  expiry.
- **What a credential proves.** That its presenter holds the `k` of exactly that directory
  and class key. A child of one directory cannot present as a child of another, or as
  another key of its own directory. `verify` reads no row: a Hub that suspends or removes
  an entry checks that the directory row is active and its epoch equals the verified epoch (TEN-3).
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
let reach = places.ensure(scoped, keys.join([tenant, session]), seed)
```

The narrowing is the fence, not the Hub's own argument checking: a session key of another
tenant answers `Error(Denied)` before any host effect (TEN-1). One approval line per class
and one directory per class stay the only places where a child is created.

### TEN-8: Rollout

A Hub moves the children of an open class from template `old` to template `new` with a
**rollout**: steps it calls, each over one page of the children that run `old`. The
platform has no rollout of an open class ([Launch, "`upgrade`"](launch.md#published-classes)),
so the Hub decides when each step runs, the fates of each move and what to do with a
refusal.

See the [`rollout` module](https://github.com/hirsel-lang/durable/blob/main/tenants/rollout.hirsel) for its public declarations.

- **`page`** runs in the granted entry (TEN-4). It reads one page of
  `places.list(places.on(p, old), after, n)` and answers its children with their Reaches, and in `next`
  where the following page starts, or `None` after the last page.
- **`step`** is one transaction over a page. For each listed child whose birth matches a wanted entry and whose row names a template other than `template`, it stages the job
  `Upgrade(template, fates)` (TEN-4) and answers the key in `staged`. A key no row
  accounts for is TEN-5's and is skipped.
- **The answer is settled with the row.** The fold applies the answer to the entry the
  job's key names, while its epoch and PlaceKey still match, in the transaction that records the step. `Moved` and
  `Current` make the row name the template and clear its refusal. `Gone` is TEN-3's
  `Gone`: the entry becomes `Removed`. Any other refusal leaves the row's template and
  records the refusal with the template in `unmoved`. A move cut between `upgrade` and
  the fold is made again by the step's retry (TEN-4), and the fold records it once.
- **A refusal is returned, never retried.** A refusal never holds, and the package never
  asks a child again by itself. `step` does not stage a child whose row records a
  refusal of a move to `template`: it answers that entry and its refusal in `refused`.
  The Hub settles the cause, for example by naming a fate for an `Unsettled` report, and
  asks again with `upgrade`.
- **`upgrade`** stages the move of one entry's child to `template`, whatever its row
  records: a retry after a refusal, or a lazy move of a child the Hub is about to use. It
  answers `Error(Lifecycle(Unknown))` for an id with no row and
  `Error(Lifecycle(NotActive))` for a removed entry or one without a recorded Reach.
- **Quiescence.** A rollout is done when a pass over every page stages nothing. Then every
  row of an entry whose child the platform moved names `new`, and `places.list` through
  `on(p, old)` names only children whose rows hold a refusal, each of which the last pass
  returned.
- Steps are bounded by the page, and a rollout resumes from any page: a child moved
  between two pages is no longer listed on `old`, and a child listed twice is staged
  twice, which answers `Current`.
