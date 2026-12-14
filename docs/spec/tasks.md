# Tasks

### CONC-1: Tasks

A **task** is a sequential computation with its own stack, limit and regions. Tasks are
created only through a `Tasks` capability ([CAP-1](capabilities.md#cap-1-authority-is-explicit)).
A task's handle is a resource that is not `send`, so it stays in the task that spawned it,
and a task ends only after cleaning its handles (CONC-8): no task outlives its spawner.
A value passes from one task to another by moving through a spawn, channel,
[connection](#conc-17-connections) or join. A [flow stage](#conc-14-flows) receives and
sends plain values through its ports. Tasks can read immutable counted payloads through
[`Arc`](#conc-11-arc-across-tasks) within a unit and [`Shared`](#conc-15-units) across units.
Whether tasks and stages run in parallel is the engine's choice
([SEM-8](semantics.md#sem-8-determinism)), except in a run that CONC-10 leaves unspecified.

### CONC-2: The send bound

`send` is the bound of values that may move to another task. Plain types are `send`. `Arc[T]`
is `send`. An own or resource type is `send` when it declares the bound
([OWN-4](ownership.md#own-4-bounds)) and each field type is `send`; a capability type is
`send` when its declaration says so ([CAP-2](capabilities.md#cap-2-capabilities-are-opaque)).
A handle of a contained foreign kind is plain but not `send`
([FFI-12](foreign.md#ffi-12-the-contained-abi)).
A plain `fn` is `send`; an owning closure is `own[send] fn` when every capture is `send`
([LANG-13](language.md#lang-13-callables)). Never `send`: `Rc`, region values, regions,
scoped values, builders and task handles. The check reads declarations and capture lists only.

`cross` is the narrower bound of values that may move to another unit
([CONC-15](#conc-15-units)); declaring `cross` also declares `send`. These are `cross`: the
plain types, except those that hold a raw foreign handle; a tuple or array whose element
types are `cross`; `String`;
`List[T]` when `T` is plain and `cross`; `Client[T]` ([CONC-17](#conc-17-connections));
`Shared[T]`, `Publisher[T]` and `Reader[T]` ([CONC-15](#conc-15-units));
`Socket` and `Listener`; the capability types; `Args`, `Child`, `Unique`, `Site` and
`StaticFn`; and plain `fn`s. An own or resource record is `cross` when it declares the bound
and each field type is `cross` (including `posted.Posted[T]`), and so is a nominal variant type when it declares the bound
and each field type of each case is `cross`. Nothing else is: not owning closures, `Arc`, `Box`, `Map`, `Causes`, `Sender`, `Receiver`,
`Latest`, `Inbox`, `HostFile`, `ReadHalf` or `WriteHalf`.

```hirsel
type Job: send { id: u64, name: String }
```
```hirsel
type Ask: cross { n: u64, reply: Client[u64] }
```
```hirsel
type Req: cross = Read(u64, String, Client[String]) | Stats(Client[u64])
```
```hirsel
type Fan: cross = Out(Sender[u64]) | Done               // refused: CONC-2, Sender is not cross
```
```hirsel
type Hello: cross { back: Inbox[u64] }                 // refused: CONC-2, Inbox is not cross
```
```hirsel
type Node: shareable { label: String }
type Job: send { id: u64, cache: Rc[Node] }            // refused: CONC-2, Rc is not send
```

### CONC-3: Spawn

`task.spawn(tasks, bytes n, take x, f) -> Task[R]` starts a task
that runs `f(take x)`, where `x: X`, `X` and `R` are `send`, and `f: fn(take X) -> R waits`
is a plain callable, which captures nothing ([LANG-13](language.md#lang-13-callables)).
Everything the child owns arrives as `x`. Spawn admits the task charge
([MEM-24](budgets.md#mem-24-logical-charges)), which includes `n`, against the spawner's
current limit, and the child's root limit is `n` ([MEM-19](budgets.md#mem-19-limits)). So `n`
both reserves and caps: the spawner's limit is debited by all of `n` at spawn whether or not the
child uses it, until the child ends and the unused part is refunded
([MEM-20](budgets.md#mem-20-limit-records-and-hand-over)), and the child is refused past `n`.
The reservation is a charge, not memory: spawn allocates nothing of size `n`, and the child's
storage is allocated as it is made ([MEM-28](budgets.md#mem-28-charges-are-an-upper-bound)). A child spawned while a step bound is current shares
that bound with the spawner: its steps and theirs use one count, and which of them spends the
bound's last step follows the event order ([MEM-30](budgets.md#mem-30-step-bounds)). A spawner
that keeps computing while its child runs therefore needs a bound that covers both. Admission is the
commit point; a refused one raises `Capacity` ([MEM-21](budgets.md#mem-21-admission)) and
has not taken `x` ([T7.1](ownership.md#own-26-the-transition-table)).
`task.try_spawn(tasks, bytes n, take x, f) -> Result[Task[R], (Capacity, X)]` is the same
except that a refusal is the value `Error((c, x))`, for a caller that answers it in place,
as a server refuses a connection it cannot run.

A live child's limit changes in two ways, and in no other
([MEM-19](budgets.md#mem-19-limits)). `task.widen(mut h, bytes n) -> Result[(), Capacity]`,
under the same `Tasks` authority as `task.cancel`, admits `n` against the holder's current
limit and grows the child's own limit by `n`. `task.give_back(bytes n) -> Result[(), Capacity]`
returns `n` unused bytes of the running task's own limit to the limit that funded it.
Neither waits, neither is a cancellation point, and a refusal is the value `Error(c)` with
both limits as they were. A worker that learns it needs more than its spawn gave asks its
holder, which widens it; one that learns it needs less gives the rest back before it ends.

```hirsel
fn count(tasks: Tasks, take words: List[String]) -> Task[u64] {
  task.spawn(tasks, bytes 4096, take words, fn(take w: List[String]) -> u64 { list.len(w) })
}
```
```hirsel
type Node: shareable { label: String }
fn count(tasks: Tasks, take words: List[Rc[Node]]) -> Task[u64] {
  task.spawn(tasks, bytes 4096, take words, fn(take w: List[Rc[Node]]) -> u64 { list.len(w) })
}                                                          // refused: CONC-2, Rc is not send
```

### CONC-4: Channels

`channel.new[T: send](cap: u64) -> (Sender[T], Receiver[T])` admits the
channel's whole charge, including `cap` items, at creation; sending never allocates. A
`cap` of 0 is a failure with cause `Bounds`. `Sender[T]` is a `send` resource;
`channel.sender(tx)` adds a sender, admits nothing and cannot fail; a sender count past
`2^64 − 1` is a run stop ([FAIL-15](failure.md#fail-15-run-stops)). `Receiver[T]` is a
`send` resource with no way to add a second receiver. Neither has a cause cell
([MEM-24](budgets.md#mem-24-logical-charges)). When the last sender is cleaned, the
channel is closed for receiving after its queued items; when the receiver is cleaned, the
channel is closed for sending and its queued items are dropped (CONC-9).

`channel.depth[T: send](rx: Receiver[T]) -> u64 noalloc` borrows the live receiver and
returns the number of buffered items at that instant. It excludes sends still waiting for
room and items already taken. It neither waits nor consumes an item. Like the other
channel operations, it is unavailable on freestanding Compute, including wasm32.

### CONC-5: send and receive

`channel.send(tx, take x) -> Result[(), Closed[T]] waits` waits while the queue is full, then
publishes `x`; after publication the queue owns `x`. If the channel is closed the error
owns `x`. `send` is a cancellation point: cancellation observed before publication is a
failure, and the sender's cleanup drops `x` ([T7.2, T7.3](ownership.md#own-26-the-transition-table)).
`channel.try_send(tx, take x) -> Result[(), SendError[T]]` never waits and returns
`Full(x)` or `Closed(x)`; its decision is an event (CONC-10).
`channel.receive(rx) -> Result[T, Closed[()]] waits` waits for an item and is a cancellation
point; it returns `Closed` once the channel is closed and empty.
`channel.try_receive(rx) -> Result[T, ReceiveError]`, where `type ReceiveError = Empty |
Closed`, never waits and is not a cancellation point: it delivers the front item as
`receive` would, and with the queue empty returns `Closed` once the last sender is cleaned
and `Empty` while a sender remains. Its decision is an event (CONC-10), so it finds an item
exactly when one was published before it in the event order and not yet taken, and a
replay decides as recorded.

`channel.receive_until(rx: Receiver[T], until: Until) -> Result[T, ReceiveError] waits`
checks, in order, unshielded cancellation, the front item, closure, then the
deadline. A queued item wins even when the deadline has passed. An open empty
queue returns `Empty` if the deadline has passed. A closed empty queue returns
`Closed`. Only success removes the front item. `Never` has the waiting and
cancellation behavior of `receive`.

If all checks miss, the task parks on the channel and, for `At(clock, t)`, the
clock's monotonic deadline. Either wake runs the checks again. A held clock
counts this as an inside wait, so `clock.idle` can observe the deadline and
`clock.advance_to` can reach it. Cancellation, delivery, closure and expiry
all retire both registrations before another poll. The task's existing
256 B task record prepays one 40 B timer slot. No further admission occurs.

With one receiver, the receive operations take items from the one front in
the receiving task's program order, whichever it calls. The queue is first in,
first out by publication order; positions are logical, so how an engine stores the queue
is its choice ([SEM-8](semantics.md#sem-8-determinism)). The blocks of a sent value stay charged to the limit that admitted them
([MEM-20](budgets.md#mem-20-limit-records-and-hand-over)).

```hirsel
type Job: send { id: u64, name: String }
fn pump(tx: Sender[Job], take jobs: List[Job]) -> Result[(), Closed[Job]] waits {
  for take j in jobs { channel.send(tx, take j)? }
  Ok(())
}
```

### CONC-6: join

`task.join(take h: Task[R]) -> Result[R, JoinError] waits` waits for the child to end, where
`type JoinError = Failed(Causes) | Cancelled(Causes)`, a `Causes` being read by `for`
([core](core.md)). The child
cleans its own state before it ends. `Ok(r)` moves the result to the joiner; `Failed(causes)`
delivers the child's cause chain ([FAIL-10](failure.md#fail-10-cause-chain)) as a value the
joiner owns, made of the child's cells, so the joiner's own primary cell is untouched and
`join` reserves nothing; `Cancelled(causes)` does the same for a child whose primary cause
is `Cancelled`, with any causes its cleanup added. `join` is a
cancellation point: if the joiner observes cancellation while waiting, `h` is dropped by
the joiner's cleanup (CONC-8).

`task.try_join(take h: Task[R]) -> Result[Result[R, JoinError], Task[R]]` never waits. If the
child has ended it joins it as `join` does and returns `Ok` with the outcome `join` would
give; if the child is still running it returns `Error(h)`, the same handle, which a later
`try_join`, `join` or cleaning takes as usual. It is not a cancellation point, and a
running child makes it a poll (CONC-10).

```hirsel
fn total(tasks: Tasks, take a: List[String]) -> Result[u64, JoinError] waits {
  let h = match task.try_spawn(tasks, bytes 4096, take a, fn(take w: List[String]) -> u64 { list.len(w) }) {
    Ok(take h) => h, Error((_, take back)) => return Ok(list.len(back)),
  }
  task.join(take h)
}
```

### CONC-7: Cancellation points

`task.cancel(mut h)` requests cancellation of a child and returns at once. A task observes
a pending request only at a **cancellation point**: the entry of every core `waits`
operation (`send`, `receive`, `join` and the waiting provider operations of
[CAP-5](capabilities.md#cap-5-provider-operations)), the entry of every foreign `waits`
call ([FFI-7](foreign.md#ffi-7-host-stack-and-waits)), each moment such an operation or call
would wait before its issue, the contained checkpoints below and `task.check_cancel()`.
A foreign release
([FFI-6](foreign.md#ffi-6-handles)) is the exception: its entry and its waits are not
cancellation points, so a reached release is always issued. An issued native archive call is beyond
cancellation. At an entry, a pending request is observed before anything
else is done. A provider operation that has been issued completes and delivers a result
([CAP-8](capabilities.md#cap-8-the-replay-point)). Cancellation reaches it at issue, and,
while it waits in progress for readiness, through its provider's abort, whose result is the
operation's `Aborted` error. The request stays pending until the next cancellation point
unless the operation observes it as part of returning the typed error.
An operation that does not wait after issue is reached only at issue,
and in v1 only the socket operations, `stdin.read`, `stdin.read_secret`, the
Unix socket operations ([NET-13](net.md#net-13-unix-streams), [NET-14](net.md#net-14-unix-datagrams)),
I/O on a child's pipe halves, and `exec.wait` ([EXEC-5](exec.md#exec-5-wait-and-signal)) wait after issue.
A deadline `At(c, t)` is held on `c`'s own timers, never by the operation's provider: on a
host `Clock` it passes at host monotonic time `t`, and on a virtual `Clock`
([core](core.md#provide)) only when `clock.advance_to` reaches `t`, never by host time. An
operation on a virtual provider waits after issue until its server replies; its server never
sees the deadline or the `Clock`. Cancellation, the deadline and the server's
`provide.reply` settle the call at one point, and the first wins: if cancellation or the
deadline wins, the caller sees `Aborted` or `TimedOut` as from the host, and the reply
returns `Error(Withdrawn)` with no effect on the caller, so a server commits its own state
only after `reply` returns `Ok(())`.
A user function declared `waits` is not itself a cancellation point. A flow operation ends at its closure within the stages' step bounds and observes no cancellation. A task looping over flow operations observes cancellation only where it reaches an explicit cancellation point. Observing a request normally raises the cause `Cancelled`
([FAIL-2](failure.md#fail-2-causes)), which runs the task's cleanup. `host.wait_until`,
`exec.wait` and `exec.signal` observe the request by returning a typed `Aborted` error.
Pure code outside a contained callback never observes cancellation. A step bound may
stop it, and the scheduler may run another task at its slice
ends ([MEM-30](budgets.md#mem-30-step-bounds)); neither is a cancellation point. A **shield**, a finalizer
([FAIL-11](failure.md#fail-11-resources)) or the wait of CONC-8, holds a cancellation: inside
it no cancellation point observes a request and no operation it waits in, issued or not, is
ended by one; a request made before or during it stays pending and takes effect at the
first cancellation point after it.

**Contained calls.** [FFI-13](foreign.md#ffi-13-instances-bounds-and-steps)
checks before preflight, after each guest fuel yield, before and after each
host callback, at most every 1,024 charged host steps within the callback
and before publishing success. This includes import-free guest loops and
unbounded execution. Settle executed work first. A checkpoint coinciding
with a slice runs on resumption. A long straight-line guest segment may run
to its next fuel check. No wall clock, epoch, wait or asynchronous unwind
delivers cancellation.

Only observation in the Unit's commit turn consumes the request and records
`Cancelled` once. Shields, finalizers, releases and protected cleanup defer
it. A prior refusal or trap keeps its cause. Before issue leave the instance
untouched. After entry abort the continuation, revoke access and discard the
instance without success or copy-back. Cleanup cannot recursively observe
another cancellation.

Outside contained execution a loop that should be cancellable calls
`task.check_cancel()`. A task holds itself at a point that is
not a cancellation point by polling a non-waiting operation such as `try_send`; under the
fairness of CONC-10 the tasks it polls for still run.

```hirsel
fn spin(n: u64) -> u64 { let mut i: u64 = 0; while i < n { task.check_cancel(); i += 1 }; i }
```

### CONC-8: Abandoned handles

Cleaning an unjoined `Task[R]` cancels the child, waits for it to end with cancellation
shielded, then drops its result or its cause chain. The wait, the custody transfer of the
result and its refund are recorded events (CONC-10). Cancellation therefore reaches every
descendant through its spawner's cleanup.

### CONC-9: Queue drop

Items still queued when a channel is dropped are cleaned by the task cleaning the receiver,
last published first; their causes belong to that task. A finalizer failure among them appends its cause, and the remaining items are still
cleaned ([T7.7](ownership.md#own-26-the-transition-table)).

### CONC-10: Event order

Each unit ([CONC-15](#conc-15-units)) has one total order of **events**, over the tasks of
that unit; a program that never calls `task.spawn_unit` is one unit, so its run has one
order. The events are: spawn, task end, cancellation requests and their
observation, every `task.check_cancel()`, publication by `send`, every `try_send` decision, delivery by `receive`, every `try_receive` decision, the `Closed` outcome of a blocking `send` or `receive`, every
change of a channel's sender count, `join`, every `try_join` decision, channel close, every `latest.publish` and
`latest.read` and every change of a `Latest` root's handle count (CONC-13), every slice end ([MEM-30](budgets.md#mem-30-step-bounds)), every `task.widen` and
`task.give_back` ([MEM-19](budgets.md#mem-19-limits)), every refund or hand-over that
crosses tasks ([MEM-20](budgets.md#mem-20-limit-records-and-hand-over)), every `Arc`
creation, share, release, `try_unwrap` and `with_unique` test, and every refused admission
([MEM-21](budgets.md#mem-21-admission)). Each operation observes the state that the order gives.
That list follows one rule: an operation whose result can depend on the order of tasks is
an event, and one whose result cannot, such as a change to a value only its own task
reaches, is not. Stage steps are private. The only owner flow operations in the event order are refused wiring admissions ([CONC-14](#conc-14-flows)). So only events need sequencing when tasks run in parallel, and no
operation observes a state that no prefix of the order gives: no weaker ordering is
visible.
The order is chosen by the scheduler provider at the replay point
([CAP-8](capabilities.md#cap-8-the-replay-point)); with the same inputs and the same
recorded choices, every task of the unit behaves identically
([SEM-8](semantics.md#sem-8-determinism)). Which task runs next is one of those choices.
When the task chosen shares a step bound with another live task of the unit
([MEM-30](budgets.md#mem-30-step-bounds)), the choice also decides which of them spends the
bound's steps, so it is made before that task runs any code. One worker runs a unit's tasks at a time, so a
unit's events need no sequencing across threads. There is no order across units: units share
no mutable memory, each takes what reaches it from other units as its inputs (CONC-15), and
parallel work inside a unit runs in flows, whose results do not depend on the schedule
([CONC-14](#conc-14-flows)). Nothing observable depends on how the events of different units
interleave.
A timed receive records its channel decision at each poll. A program-made
clock in the same unit determines its own readings and wakes. For a clock at
the replay point, deadline observations and wakes are inputs as for other
`Until` waits ([CAP-8](capabilities.md#cap-8-the-replay-point)). A recorded
deadline wake readies the receiver to poll. The channel can still deliver a
queued item at that poll.

A shared receive ([NET-20](net.md#net-20-shared-receives)) adds one event kind: the
publication of its note. The scheduler publishes it between tasks, at one point of the
order, as it applies a wake, and a `host.shared_take`, `host.shared_send`,
`host.shared_commit` or `host.shared_writable` observes what that order gives it. When the
note is published and what each of them returns are inputs
([CAP-8](capabilities.md#cap-8-the-replay-point)).

A wake of a waiting provider operation (its deadline reached, its provider readying it, or a
cancellation request) takes effect at one point of the order, before its task runs again,
and the operation's next step is decided there. A cancellation request ordered before a
readiness wins over it: an operation not yet issued fails `Cancelled`, and one in progress
is ended by its provider (CONC-7).

A provider's readiness token addresses only the waiter that issued it. A token with no
live waiter, including one whose waiter has retired and whose slot has been reused, wakes
no waiter.

A **poll** is a non-waiting operation that returns without effect because of another
task's state: a `try_send` that returns `Full`, a `try_receive` that returns `Empty`, a `task.check_cancel()` that finds no
request, a `try_join` that finds the child running, a `try_unwrap` that returns the `Arc`, a `with_unique` that returns `None`, and a refused admission;
any later operation of that kind is a poll too. Every event is a point where the scheduler
may run another task, and every scheduler provider is fair: no task performs unboundedly
many polls while another task that is not waiting performs no event, unless that other
task computes forever without an event. A task is waiting only inside a `waits` operation
at a moment it would wait (CONC-7); a polling task is not waiting, so the tasks it polls
for reach their events. Fairness limits which orders the scheduler may choose; a replay
follows the recorded order. A task that runs forever with neither a poll nor a wait waits
for nobody and may keep every other task from running; it is a program error: the run
does not end, and which events other tasks perform meanwhile is not specified.
This is about computing forever; a run whose tasks all wait stops with `Deadlock` (FAIL-15).
A step bound limits only the first: runnable code under it reaches a slice end, where other
tasks run, or exhausts the bound ([MEM-30](budgets.md#mem-30-step-bounds)). Waiting takes no
steps (MEM-30), so tasks under a bound that all wait still stop with `Deadlock`
([FAIL-15](failure.md#fail-15-run-stops)). Each `Full`
below is a poll, so the parent that drains the gate runs while the child polls:

```hirsel
fn wait_gate(tx: Sender[()]) {
  loop {
    match channel.try_send(tx, ()) { Ok(()) => break, Error(Full(_)) => {}, Error(Closed(_)) => fail("gate closed") }
  }
}
```

### CONC-11: Arc across tasks

[CONC-10](#conc-10-event-order) defines the events for an `Arc` across tasks.
[MEM-15](memory.md#mem-15-arc) and [MEM-16](memory.md#mem-16-counting) define the
count tests. The last release refunds the creating limit under
[MEM-20](budgets.md#mem-20-limit-records-and-hand-over).

### CONC-12: No shared mutable state

v1 has no mutable value reachable from two tasks, except a `Latest` root (CONC-13), which
holds an `Arc`, and across units a `Posted` register root (CONC-15), which holds a `Shared`: no mutable statics, no cell reachable from two tasks (a `Cell`,
[MEM-29](memory.md#mem-29-append-only-logs-and-task-local-cells), is never `send`), no mutexes, no atomics, and no write through
the view an `Arc` gives ([OWN-12](ownership.md#own-12-assignment)). `arc.with_unique`
writes an `Arc` payload only while its count is 1, when no other task reaches it
([MEM-15](memory.md#mem-15-arc)). Top-level `const` values are plain and immutable.

```hirsel
const LIMIT: u64 = 64
```
```hirsel
var hits: u64 = 0                                        // refused: LANG-5, no mutable statics
```
```hirsel
type Hits: shareable + send { n: u64 }
fn bump(mut a: Arc[Hits]) { a.n += 1 }                   // refused: OWN-12, not writable
```

**One inbox per task.** A task that waits for several sources has one `Receiver` and
waits on it with `receive` or `receive_until`. Each other source wakes it by sending a
note on that receiver: a channel's producer sends after its `try_send`, a `Latest`
publisher sends after `publish`, and a Room membership's reader sends after it queues a
frame (`room_client.notify`, as for a shared receive, [NET-20](net.md#net-20-shared-receives)).
A note coalesces. A full note channel drops it, because the waiter drains every source
without waiting after any wake and only then parks again. Waking a task this way adds
no event kind: each note is an ordinary channel event ([CONC-10](#conc-10-event-order)),
and no state is shared. A multi-way `select` over several receivers, or over a channel
and a `Latest`, is a non-goal: it would need a registration set at each wait and new
event kinds in CONC-10, for waits that one note channel already covers.

### CONC-13: Latest

`Latest[T]`, for `T: shareable + send`, is a handle to a root that holds one `Arc[T]`.
`latest.new(take a: Arc[T]) -> Latest[T]` admits the root, 32
bytes, from the current limit, to which it stays charged
([MEM-20](budgets.md#mem-20-limit-records-and-hand-over)), and returns its first handle;
a refusal raises `Capacity` and has not taken `a`. A handle is a `send` resource, mechanical
([MEM-24](budgets.md#mem-24-logical-charges)) and neither `shareable` nor region data, so no
`Arc` holds one. `latest.handle(h)` adds a handle, admits nothing and cannot fail; a handle
count past `2^64 − 1` is the run stop `LatestHandles`
([FAIL-15](failure.md#fail-15-run-stops)).
`latest.publish(h, take a)` makes `a` the root's `Arc` and releases the share the root
held, and `latest.read(h) -> Arc[T]` returns a new share of the root's `Arc`
([MEM-16](memory.md#mem-16-counting)). Neither waits, fails or admits, and neither is a
cancellation point, so a cancelled task never leaves one half done. Each is an event of its own kind
(CONC-10); the share a `read` makes and the release of the `Arc` a `publish` replaces are
the ordinary `Arc` share and release events ([MEM-15](memory.md#mem-15-arc)), right after
it; and `new`, `handle` and the cleaning of a handle each change the handle count, an event
of the same kind as a change of a channel's sender count. A `read` returns what the last `publish` before it in the event order put in
the root, or what `new` did. No operation hands out a view of the root, so a `publish`
never changes what a reader holds: a version lives while any share of it does, and its
last release, in whichever task, frees it and refunds it to the limit that created it
(CONC-11). Cleaning the last handle releases the root's share and refunds the root; a
task's cleanup cleans the handles it owns, as it cleans every resource. Across units, the
sibling over `Shared[T]` is the `posted` register ([CONC-15](#conc-15-units)).

```hirsel
type Config: shareable + send { routes: List[String] }
fn reload(h: Latest[Config], take c: Config) {
  latest.publish(h, arc.new(take c))
}
fn routes(h: Latest[Config]) -> u64 { let c = latest.read(h); list.len(c.routes) }
```

### CONC-14: Flows


A **flow** is a resource, held by the task that made it (its **owner**), that runs a fixed graph of
**stages** joined by **ports**. Items, and the state of each stage, are `plain + codec`
([OWN-4](ownership.md#own-4-bounds)), so `inert`: they hold nothing ([OWN-2](ownership.md#own-2-type-summaries)), whatever
their `via`. A type argument that holds something is refused. A port moves an item by copying its plain
representation.

**Wiring.** The owner wires the graph from its end backwards. `flow.sink(mut f)` makes a merge that the
owner reads, and returns it with an `Into[T]` naming that merge. `flow.stage(mut f, to, cap, bytes m,
steps k, x, body)` adds a stage whose one output is a new port of `cap` slots into `to`, and returns the
stage's input merge as an `Into[A]`. `flow.port(mut f, to, cap)` adds a port into `to` that the owner
writes. A port's index in its merge is its creation order there, and stages are numbered from 0 in
creation order. Wiring returns `Err(Foreign)` for a handle of another flow and `Err(Zero)` for `cap = 0`;
a refused charge raises `Capacity` ([MEM-21](budgets.md#mem-21-admission)). The owner's first `push`, `advance`, `end` or
`next` **seals** the flow, and wiring after it returns `Err(Started)`. A handle of another flow in any
other flow operation fails the owner with `Bounds`.

**Charges.** Each port charges `cap × (16 + size(T)) + 64` bytes, and each stage `m + size(X) + 320`,
to the current limit ([MEM-21](budgets.md#mem-21-admission)). Each charge is refunded to the record it
was charged to when the flow is cleaned ([MEM-20](budgets.md#mem-20-limit-records-and-hand-over)). A
total above the largest `u64` is refused as a request of that largest value.

**Bodies.** `body` is a `StaticFn` in the **transform fragment**. Its **reach** is the instance set that
its revision covers ([PROG-9](programs.md#prog-9-code-descriptors)). No instance in the reach is `waits`, no
expression in it has a type that holds a resource or a capability, and no call in it goes through a
callable value (`code.callable`, or a parameter, field or local of callable type) other than a closure
written inside the reach. `flow.stage` refuses any other body, and a body whose reach PROG-9 cannot
close. A stage is not a task ([CONC-1](#conc-1-tasks)): it has no handle, and
its `task.check_cancel()` finds no request.

**Ports.** A port holds, in order, items `(key, x)`, frontier marks and at most one terminal, with
non-decreasing keys; its **bound** is the key of its last entry, or 0. `push(p, key, x)` below the
bound returns `Order(x)`. `advance(p, k)` above the bound appends a mark at `k`. The operation `end(p)`, or a failure
of its writer, appends the terminal `End` at the bound or `Dropped(from, at)` at `at`. A port is
**ended** once it has a terminal. Pushing to it returns `Ended(x)`. An advance or repeated end leaves it ended. A
port of `cap` slots gives its `i`th item the slot that the reader's take of item `i − cap` from that
port frees. A reader that stops after taking `t` items from a port, the failing or refused one counted
on its own port, is **gone** for that port, and the port's `i`th push then returns `Closed(x)` exactly
when `i > t + cap`, with no free slot needed. A push reports `Ended`, then
`Order`, then `Closed`.

**Merges.** A port's **lower bound** is the key of its first entry, or its bound if it is empty. A merge
delivers the first entry of port `i`, at key `k`, when every other port `j` that has not given its
terminal has a lower bound above `k` for `j < i`, or at least `k` for `j > i`. A `Dropped` terminal is
delivered once, in place, and the merge gives `End` once every port has given its terminal. The owner's
`next` skips marks and returns `End` every time after the first `End`.

**Stage steps.** A **step** of a stage takes its merge's next deliverable entry and completes it. An
item runs `body(take x, key, a)` under a fresh `bound steps k` within a copy of the owner's remaining
steps made at `flow.stage`, which refuses entry when fewer than `k` remain, and with temporaries charged
to the stage's own limit of `m` bytes. It returns the next `x` and an `Option`: `Some(b)` is pushed at
the same key, and `None` appends a mark there. A mark is passed on as a mark. The stage's **position** is
the key of the last entry it completed. When its merge gives `End`, the stage ends its port. When an item
fails, its merge gives `Dropped`, or its own push gives `Closed`, the stage stops. A failing item at key
`k` ends its port with `Dropped(i, k)`, where `i` is the port's index, and a delivered `Dropped(from, at)`
ends it with `Dropped(i, at)`. Every position below `at` is complete. Only the first
counts as the stage failing, with `halt` `OutOfTime` (`k` or the copy ran out) or `Failed`. An
admission the stage's limit refuses fails the item with `Capacity`, so its `halt` is `Failed`.

**The fixed point.** Steps of different stages commute, except that a mark may replace an unread mark,
which no answer reads. So taking steps until none is possible reaches, up to marks,
one state, the **closure**. Every owner operation acts on the closure of the state its earlier
operations left: `push` gives `Ok`, or `Stalled(x)` when the closure has no free slot. `next` gives the
sink's next item, `Dropped` or `End`, or `Stalled` when the closure has none. `flow.finish(take f)` ends
the owner's live ports, takes the closure discarding every entry that reaches a sink, refunds every
charge, and returns `Ok(())` or `Err(Failure { stage, key, halt })` for the lowest-numbered stage that
failed, with the failing item's key. Cleaning a flow without `finish` may skip remaining steps. It refunds every charge and has no result.

Every answer depends only on the owner's operations and is identical at every degree of parallelism.
A refused wiring admission is the flow's only event ([CONC-10](#conc-10-event-order)).
Flow operations end within bounded steps and observe no cancellation ([CONC-7](#conc-7-cancellation-points)).
An owner that loops over flow operations checks for cancellation at an explicit cancellation point.

```hirsel
fn double(take seen: u64, key: u64, x: u64) -> (u64, Option[u64]) {
  (seen + 1, Some(x * 2))
}
fn run() -> Result[u64, Wire] waits {
  let mut f = flow.new();
  let (s, out): (Sink[u64], Into[u64]) = flow.sink(mut f)?;
  let into = flow.stage(mut f, out, 4, bytes 256, steps 1000, 0, code.describe(double))?;
  let p = flow.port(mut f, into, 4)?;
  flow.push(mut f, p, 1, 20); flow.push(mut f, p, 2, 1); flow.end(mut f, p);
  let mut sum: u64 = 0;
  loop {
    match flow.next(mut f, s) {
      Item(key: _, from: _, x: x) => { sum += x },
      _ => break,
    }
  }
  match flow.finish(take f) { _ => () }
  Ok(sum)                                                  // 42, at every worker count
}
```

### CONC-15: Units

A **unit** is a set of tasks that shares no mutable memory with any other unit, except through
a `posted` register (`Publisher[T]` / `Reader[T]`), whose sole mutable root holds one
`Shared[T]` holder and exposes no view of its storage. The run's
entry task is the root of the first unit, and `task.spawn` and `task.try_spawn` add the child
the spawner's unit, so a program that never calls `task.spawn_unit` or `task.spawn_unit_on`
is one unit. A value reaches another unit only as the `x` of a `spawn_unit` or
`spawn_unit_on`, as a helper's result at its join, or
as an item of a connection ([CONC-17](#conc-17-connections)), and each of these has a
`cross` type ([CONC-2](#conc-2-the-send-bound)). A plain value is copied. A `List` or
`String` crosses as a copy of its content: its old storage is refunded where it was charged,
and the copy is charged where it arrives. A client, `Publisher`, `Reader`, socket, listener, `Secret` or `Shared`
holder moves as a handle. A value of a variant type crosses as its case: the fields of the
case it holds move as a record's fields do, and nothing of another case moves or is charged.
The **content charge** of a value is the sum, over the lists and strings it holds, of
length × element size rounded up to 8; a `Shared` holder's payload is not part of it.

`task.spawn_unit(tasks, bytes n, take x, f) -> Result[Task[R], (Capacity, X)]`, where
`X` and `R` are `cross` and `f: fn(take X) -> R waits` is a plain callable as in
[CONC-3](#conc-3-spawn), starts a task that runs `f(take x)` as the root of a new unit, a
**helper** owned by the spawner's unit. It first admits the task charge, 256 + size(R) + 32
+ `n` ([MEM-24](budgets.md#mem-24-logical-charges)), against the spawner's current limit,
and then admits `x`'s content charge against `n`. Either refusal returns `Error((c, x))`,
where `c` gives that admission's requested and available bytes, and leaves `x` as it was.
Otherwise `x`'s content is charged to the helper's root limit of `n`. If a step bound is
current, the helper's root step bound is granted half of what that bound has left, rounded
down, and the spawner's bound keeps the rest. The steps the helper leaves unused return to
the bound that granted them once, when its handle is joined or cleaned, whatever its outcome
([MEM-30](budgets.md#mem-30-step-bounds)). An `X` or `R` that is not
`cross` is refused at the call.

`task.spawn_unit_on(tasks, cores, bytes n, take x, f) -> Result[Task[R], (Capacity, X)]`
starts a helper unit like `task.spawn_unit` while lending one unlent core from `cores`
([CAP-4](capabilities.md#cap-4-entry-grants)) to run that helper on a dedicated shard
(an exclusive worker with co-located poller and timers) for its lifetime. Admission proceeds
in fixed order: (1) one unlent core from `cores` (refusing with
`Capacity { requested: 1, available: 0 }`), (2) the task byte charge `256 + size(R) + 32 + n`,
and (3) `x`'s content charge `<= n`. Any refusal returns `Error((c, x))` leaving `x`, `cores`,
and the caller's byte limit untouched. The lent core returns to `cores` (or to its nearest
live ancestor if `cores` was a split handle that has since been dropped) once, when the
returned `Task[R]` is joined (`task.join`, `task.try_join`) or cleaned. `Cores` is owned and
`send`, so it may move among tasks within its unit, but is neither `cross` nor `shareable`,
so it cannot cross into a helper unit or be placed in `Shared`, `Arc`, `Rc`, or `Posted`.

The helper's `Task[R]` is a task handle (CONC-1). `task.join` waits for the helper to end and
returns `Ok(r)`, `Failed(causes)` or `Cancelled(causes)` as [CONC-6](#conc-6-join) says, with
the full chain of causes, including each cause's site and payload. A `Fail` message keeps
its storage charge until it is dropped. `task.cancel` asks the helper's root to cancel,
and the root observes the request at a cancellation point
([CONC-7](#conc-7-cancellation-points)). Cleaning an unjoined helper handle cancels the
helper, waits for its end with cancellation shielded, and drops its result or causes. Once
`join` returns or that cleaning ends, all of the task charge has been refunded to the limit
that admitted it, except the charges for the result's content, any delivered causes, and
each connection the helper made that is still open (CONC-17), each `Secret` designation
it made that is still held ([TLS-5](tls.md#tls-5-secrets)), each `Shared` node or `Posted`
root it made that another unit still holds, and each `UdpSocket` pool and group queue it paid for that
has not yet retired ([NET-16](net.md#net-16-udp-sockets-and-batches)). The last covers a
socket whatever route its handle left by, and one whose drop has started a retirement that
is still pending at the join. These charges are refunded when their owners are cleaned; a
UDP charge is refunded at its recorded retirement, to the limit its record then leads to
([MEM-20](budgets.md#mem-20-limit-records-and-hand-over)).

`Shared[T]`, where `T` is `shareable` ([OWN-4](ownership.md#own-4-bounds)) and `cross`,
holds one value that every unit holding it may read and none may change: being shareable,
it holds no resource and no mutable cell. `shared.new(take x)` moves `x` into a new node,
admitting the payload's size + 40, rounded up to 8 ([MEM-24](budgets.md#mem-24-logical-charges)),
from the current limit; a refusal raises `Capacity` with `x` still the caller's. The
lists and strings `x` holds keep the charges they already had. `shared.share(h)` returns
another holder and admits nothing. A holder crosses as a handle, so the payload is
neither copied nor charged again where it arrives. The unit that made the node is its
**home**, and the node and its payload's storage stay charged to the limits in home that
paid for them until the last holder, in any unit, is dropped. That drop sends the node
home, a refund that home takes as an input; home cleans the payload and refunds each
charge at that take, or at the drop itself when the drop is in home. When home is a helper
that ends while another unit still holds a node it made, its owner keeps that node's
charges from the task charge, as for a connection still open, and the last drop refunds
them to the owner. Reading a payload and sharing or dropping a holder that is not the last
are not events.

The last drop sends its refund before it returns and wakes home if home is waiting, so the
refund needs no later operation of the dropping unit, which may wait forever or end. Home, or
the owner that keeps the charges after home ends, takes every refund sent to it as long as it
keeps taking inputs, whether its tasks wait or keep running: no refund stays unsent or
untaken forever. No time bound follows, and the refund has no order with anything else the
dropping unit sends. A unit can take a reader's item, or see its client cleaned, while an
admission the refund would fund is still refused.

A **`posted` register** (`Publisher[T]` and `Reader[T]`, for `T: shareable + cross`) holds one
current `Shared[T]` holder and a monotonic `u64` version counter starting at `1`.
`posted.new(take first)` admits a 64-byte root (`charge.posted()`,
[MEM-24](budgets.md#mem-24-logical-charges)) from the current limit and returns its unique
affine `Publisher[T]` and first `Reader[T]`; a refusal raises `Capacity` leaving `first`
untouched. Both handles are mechanical `cross` resources, neither `shareable` nor region data,
so neither can be placed inside `Shared[T]`, `Arc[T]` or `posted.Posted[T]`.
`posted.reader(r)` clones a `Reader[T]`, admits nothing and cannot fail; a handle count past
`2^64 − 1` stops the run with `PostedHandles`. `posted.publish(p, take v) -> u64` atomically
installs `v`, increments the version (`PostedVersions` past `2^64 − 1`), releases the
superseded `Shared[T]` holder directly in `publish` (refunding at the drop when in home), and
returns the new version. `posted.read_if_newer(r, since) -> Option[posted.Posted[T]]` returns
`None` (a poll) when the current version is at most `since`, and otherwise
`Some(posted.Posted(version, value))` holding a new `Shared[T]` share; `posted.read(r)` is
defined as `posted.read_if_newer(r, 0)` unwrapped. None of `reader`, `publish`, `read` or
`read_if_newer` waits, admits or cancels, and all `posted` operations participate in a single
sequentially consistent order across registers with no view handed out of the root's storage.
Dropping `Publisher[T]` leaves the final snapshot readable until every `Reader[T]` is dropped.
The creating unit is the root's **home**: the 64-byte root stays charged to its home limit (or
is handed over to the owner when a helper home ends while any handle lives elsewhere) until
the last handle drops, which releases the current `Shared[T]` holder and refunds the root to
home.

A unit's **entry** is its function `f`, its argument `x`, its root limit `n` and its root
step bound or the absence of one; the first unit's entry is `main` with its grants, the run's
root limit and the launch metadata ([launch](launch.md)). A unit's **inputs** are what
reaches it from outside: the items and close of each inbox it holds and the outcome of each
`conn.send` it issues (CONC-17), the version and snapshot observed by each `posted.read` or
`posted.read_if_newer`, the end of each helper it owns, a cancellation request for
its root, refunds sent to its limits by other units, and its providers' results. Two units
with the same entry that receive the same inputs in the same order behave the same. The order
in which inputs from different senders reach a unit is free. How many workers run the
units, which worker or thread runs a unit at any moment, and which thread carries out a
host call while its unit waits are not observable. A pinned foreign interface fixes the
thread its native code runs on ([FFI-7](foreign.md#ffi-7-host-stack-and-waits)). That thread
is a lane: it runs no task, and no unit is tied to it.

Every charged byte has one payer, a limit, at each moment, and each reservation is released
at one point. A limit's spendable balance changes only at an operation of its own unit or
when its unit takes a refund that another unit sent it, and a send to an inbox of the
sender's own unit follows the same rule. A unit's storage is charged to that unit's limits
and refunded to the limit that paid for it ([MEM-20](budgets.md#mem-20-limit-records-and-hand-over));
where an engine places that storage, and whether a waiting task keeps its stack, are not
observable.

**Workers.** A standalone executable runs its units on a pool of **workers** when it can
reach `task.spawn_unit` or `task.spawn_unit_on` or when its reach holds a function of a
foreign module that declares `thread: Initial` ([FFI-7](foreign.md#ffi-7-host-stack-and-waits)).
A worker is an OS thread that the run creates before `main` runs and joins after its last
unit ends. Any worker may run any general-pool unit, a unit moves between workers whole, and
at most one worker is inside a unit at a time. No general-pool unit has an OS thread of its
own; a helper spawned with `task.spawn_unit_on` runs on a dedicated shard owned by its lent
core for its lifetime, and placement on a dedicated shard is not observable
([SEM-8](semantics.md#sem-8-determinism)). [`build.workers`](hcfg.md#build-and-place) gives the
number of workers and is its only source: no environment variable, argument or host file
changes it. When the setting is omitted the count is `max(1, C − P)`. `C` is the number of
CPUs the process may run on when it starts, and `P` is the number of pinned foreign
interfaces that have a function in the executable's reach. An assigned count is used as given, including one
above `C`. When the host refuses a worker's thread the run does not start, and it reports
`workers (W requested): R` ([PROG-3](programs.md#prog-3-entry)). Every other standalone
executable has one unit and runs it on the initial thread.

**Lanes and the initial thread.** A pinned foreign interface has a lane
([FFI-7](foreign.md#ffi-7-host-stack-and-waits)): one OS thread that carries out every call
and release of that interface for the whole run. A lane is not a worker and runs no Hirsel
code. A task that calls a pinned interface parks as it does for any `waits` call, so its
worker runs other tasks and other units while the lane is inside C. A lane with no call
sleeps until the next call or the end of the run.

In a pool run the process's initial thread creates the workers and runs no Hirsel code.
When the reach holds a function of an `Initial` module, the initial thread is that
module's lane until run-end release has finished ([FFI-6](foreign.md#ffi-6-handles)).
Otherwise it waits for the workers. So a foreign call that holds the initial thread holds
no worker, and the root unit of such a program always runs on a worker.

The untied engine uses `k + root_limit/288`, with `k` initial units, as a sizing hint for its lazy directory. Only the physical and 24-bit ID ceilings bound engine admission, including replay.

This clause fixes no order between the actions of different units, and does not say when an
action in one unit becomes visible in another.

**Deterministic cross-unit simulation (`hirsel test --sim`).** Because units share no mutable
memory outside linearizable crossing primitives (`spawn_unit`, `join`/`try_join`/`cancel`/end,
`conn`, `Shared` last-release refunds, `Posted` publish/read/release, and world-level simulated
providers), `hirsel test --sim` executes all units cooperatively on a single simulated worker
(`SimCoordinator`), yielding at every crossing point and interleaving held cross-unit arrival
lanes under a seeded scheduler (`PCT-d`, uniform, or adversarial delay) with monotonic
crossing-point clock skew. For any closed test reaching no native `Foreign` code and using only
simulated capabilities, every multi-core execution permitted by this clause is reachable by the
single-worker simulator and every simulated execution is permitted by this clause, while
whole-world quiescence with live parked units stops immediately with `SimDeadlock`. Failing runs capture and minimize their crossing-point
schedule into a deterministic `hsim1:...` replay token. See
[Testing and simulation](../testing-and-simulation.md#cross-unit-dst-hirsel-test---sim).

Replay refuses a unit that crosses a `Schedule`, `Sealer`, `Opener`, `HeaderMask`,
`UdpSocket`, a `Secret` derived
or unwrapped in another unit, a capability of virtual construction (including a
virtual-provider `Net`), or an `Env`, `Exec` or `Cred` capability in a helper's entry,
result or item. A granted or narrowed `Net` crosses with its recorded rules installed
under the receiving unit's arrival ordinal. See
[What this build replays](../recording.md#replay-of-a-run-with-helpers). A test of units
asserts only what holds for every count of inputs the unit can take at each point.

```hirsel
type Table: cross { rows: List[u64] }
fn grow(tasks: Tasks, take t: Table) -> Result[Task[Table], (Capacity, Table)] {
  task.spawn_unit(tasks, bytes 4096, take t, fn(take v: Table) -> Table {
    let mut u = take v
    list.push(mut u.rows, 1)
    take u
  })
}
```
```hirsel
type Routes: shareable + cross { hosts: List[u64] }
fn fan(tasks: Tasks, take r: Routes) -> Result[Task[u64], (Capacity, Shared[Routes])] {
  let s = shared.new(take r)                               // one node, charged here once
  task.spawn_unit(tasks, bytes 0, shared.share(s), fn(take c: Shared[Routes]) -> u64 {
    list.len(c.hosts)                                      // read in place: no copy, no charge
  })
}
```
```hirsel
type Config: shareable + send { routes: List[String] }
fn watch(tasks: Tasks, take a: Arc[Config]) -> Result[Task[u64], (Capacity, Arc[Config])] {
  task.spawn_unit(tasks, bytes 4096, take a, fn(take c: Arc[Config]) -> u64 { list.len(c.routes) })
}                                                          // refused: CONC-15, Arc is not cross
```

### CONC-17: Connections

A **connection** carries items of a `cross` type `T` from any unit to the one unit that holds
its inbox. `Client[T]` and `Inbox[T]` are mechanical resources
([MEM-24](budgets.md#mem-24-logical-charges)). A client is `cross`; an inbox is `send` but not
`cross`, so it stays in the unit that made it, and nothing makes a second inbox.

`conn.new(cap: u64, bytes b: u64) -> Result[(Client[T], Inbox[T]), Capacity]` admits
64 + `cap` × size(T) + `b` from the current limit and returns the connection's first client
and its inbox. A `cap` of 0 is a failure with cause `Bounds`. A `cap` above `2^22 − 1` or
`b` above `2^40 − 1` returns `Capacity` with the computed charge (saturated at `2^64 − 1`)
as `requested` and 0 as `available`. The connection holds at most `cap` items, and its
**room** of `b` bytes holds their content
([CONC-15](#conc-15-units)). `conn.client(c)` returns another client of the same connection
and admits nothing.

`conn.send(c, take x) -> Result[(), Closed[T]] waits` fails with cause `Bounds` when `x`'s
content charge exceeds `b`. It answers `Closed(x)` once the inbox has been cleaned. The
connection accepts `x` only while fewer than `cap` items are queued and the room's free bytes
hold `x`'s content charge; acceptance moves `x` into the connection and refunds its old
storage where it was charged. Until then the send waits. Its entry and its wait are
cancellation points ([CONC-7](#conc-7-cancellation-points)), and a send cancelled there is
not accepted. Waiting sends are accepted oldest first, by the order in which they began
waiting, and no send is accepted while an older one waits, even one that would fit. One
large waiting send therefore holds back every smaller one behind it; a program that needs
small items to pass a large one sends them on another connection. Room a shared receive
reserved ([NET-20](net.md#net-20-shared-receives)) has a place in this order as a waiting
send has, and only a send of the unit that reserved it takes that place.
`conn.try_send(c, take x) -> Result[(), SendError[T]]` decides as `send` does, but never
waits and is not a cancellation point: it returns `Full(x)` where `send` would wait.

`conn.receive(i) -> Result[T, InboxError] waits`, where `InboxError = Closed |
Capacity(Capacity)`, takes the item at the front of the queue. It admits the item's content
charge into the current limit and refunds it to the room; when the limit cannot admit the
charge, it returns `Capacity` with the requested and available bytes and leaves the item at
the front. Items leave the inbox in the order the connection accepted them. With no item
queued it returns `Closed` once every client has been cleaned, and otherwise waits; the wait
is a cancellation point. `conn.try_receive(i) -> Result[T, InboxPoll]`, where `InboxPoll =
Empty | Closed | Capacity(Capacity)`, decides as `receive` does, but never waits and is not
a cancellation point: it returns `Empty` where `receive` would wait. This clause does not say
when an item accepted from another unit, or the cleaning of the last client in another unit,
is seen by the inbox's unit. Under `hirsel test --sim`, cross-unit connection arrivals
(`ConnToOwner`), waiting-send settlements (`ConnSettleToSender`), and final charge refunds
(`ConnLastRelease`) are held in per-connection FIFO lanes and interleaved by the seeded
crossing-point scheduler, preserving this clause's per-connection FIFO order while exploring
arbitrary legal arrival delays across independent connections and senders.

`conn.receive_until(i: Inbox[T], until: Until) -> Result[T, InboxPoll] waits`
checks unshielded cancellation, the front item, closure, then the deadline.
Receiving or refusing the front item uses the same admission and room refund
rules as `receive`, even after the deadline passes. Only success removes the
front item. An empty closed inbox returns `Closed`. An empty open inbox returns
`Empty` once the deadline passes. `Never` waits and observes cancellation as
`receive` does.

If all checks miss, the task parks on the inbox and, for `At(clock, t)`, on the
clock's monotonic deadline. Either wake runs the checks again. A held clock
counts this as an inside wait, so `clock.idle` can observe the deadline and
`clock.advance_to` can reach it. Cancellation, delivery, closure and expiry
retire both registrations before another poll. The wait uses the task's
prepaid timer slot, with no further admission. Deadline decisions use the
timed receive rules in [CONC-10](#conc-10-event-order).

Cleaning the inbox seals the connection: every later send and every waiting send answers
`Closed(x)`. The cleaning waits for the seal with cancellation shielded, then drops every
item not received, last accepted first, as [CONC-9](#conc-9-queue-drop) says for a channel.
When that cleaning ends, what the drops left charged to the room, such as a failing
finalizer's cause, is charged from then on to the limit that admitted the connection. After
the inbox and every client have been cleaned, the rest of the connection's charge is
refunded to that limit. When the last of them is cleaned in the unit that holds that
limit, the refund is complete when that cleaning ends.

A request that wants a reply carries a client of the asker's own inbox:

```hirsel
type Ask: cross { n: u64, reply: Client[u64] }
fn serve(i: Inbox[Ask]) -> u64 waits {
  let mut total: u64 = 0
  loop {
    match conn.receive(i) {
      Ok(take a) => {
        total += a.n
        let _ = conn.send(a.reply, total)
      },
      Error(Capacity(_)) => {},
      Error(Closed) => break,
    }
  }
  total
}
fn ask(c: Client[Ask], n: u64) -> Option[u64] waits {
  let made: Result[(Client[u64], Inbox[u64]), Capacity] = conn.new(1, bytes 0)
  match made {
    Ok((take reply, take back)) => match conn.send(c, Ask(n: n, reply: take reply)) {
      Ok(()) => match conn.receive(back) { Ok(t) => Some(t), Error(_) => None },
      Error(_) => None,
    },
    Error(_) => None,
  }
}
```
```hirsel
fn open() {
  let r: Result[(Client[Arc[u64]], Inbox[Arc[u64]]), Capacity] = conn.new(1, bytes 0)
}                                                          // refused: LANG-12, Arc is not cross
```
