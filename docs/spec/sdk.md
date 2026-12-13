# Generated client bindings

`hirsel sdk ts <program>` for a native target builds the program and runs its describe
launch mode. It emits ES modules and `.d.ts` declarations for Node and
browsers. The output type-checks in projects that enable `strict`, `allowJs`,
and `checkJs` with bundler module resolution. Bindings carry JSDoc types; the
shared codec, compute, Node storage and Tap modules use their `.d.ts`
declarations for type checking.
The native bindings default to `sdk/main/`. Use `--output DIR` to choose another
directory. The generator writes the shared client and declarations in the sibling
`client/` directory. For example, `web/dist/sdk/board` and `web/dist/sdk/chat`
both use `web/dist/sdk/client`. If the existing client files differ from those
in the toolchain, generate the SDKs under a fresh parent. A minimal
`package.json` marks the emitted JavaScript as ES modules for Node.
Use `--browser-only` with native `sdk ts` or `sdk ts-protocol` for a plain ESM
asset tree. It omits `package.json` and, for native bindings, the sibling client's
`node.js` and `node.d.ts`. It leaves browser assets and their inventories unchanged.
Generate into a separate tree from Node-enabled output. This option does not apply
to freestanding Wasm exports, which use `--package NAME` to add package metadata.
The output contains `manifest.json` from the same Describe response.
Each generated directory has a `modules.json` array of its public asset paths.
Paths are relative to that directory. A `hirsel.ai/assets` site with `sdk: true`
serves those paths from the `sdk/` directory under `Site.path`.
[Embedding](embed.md#emb-5-swift-bindings-and-the-xcframework) specifies the Swift bindings
from the same manifest, over the C embed ABI instead of WebSocket.

A server using `runner` lists `("runner", Toolchain(package: "runner", major: 1, authority: []))`
in `Package.dependencies` in `hirsel.hcfg`.

## Library Places

`hirsel sdk ts DIR --locked -o OUT` can describe a library Place directly. The
package exposes a closed `pub fn place(mut reg: runner.Registry[G, H]) ->
Result[(), runner.RegisterError]`. Select it with `program.module` and
`program.function` in `hirsel.hcfg`, or let the command discover the package's
sole public registration when it has no executable entry. If several
registrations match, pass `--entry PACKAGE@MAJOR/MODULE/DEFINITION`.

The registration's module can define `schema(mut d: store.Declare) ->
Result[H, store.Error]`. Otherwise, a single visible schema function with the
same handle type `H` must exist in the package. Hirsel builds a temporary
executable that runs the registration and schema through Runner's bounded
Describe launch. Existing executable entries still provide their own Describe
launch. `sdk json`, `sdk swift-remote`, and `sdk rust-remote` use the same
selection and launch.

## Swift remote

Run `hirsel sdk swift-remote <program> --output RemotePlace` with a native Place or its
already-built executable. The command reads Describe and generates a SwiftPM library named for
the output directory. It writes a sibling source package named `hirsel-client-<source hash>`.
Generate both bindings into the same parent directory to share one kernel. Vendor the directories
together to preserve the resolved dependency graph.

Import the generated Place library for the binding and its typed codecs. Import `HirselLive`
for a URLSession WebSocket session, or `HirselObservable` for a session publication with per-handle
views. A remote consumer links no embed runtime. The `hirsel sdk swift` command generates the
separate embedded library. Both expose `Place.Modules.<module>.Entries.<entry>`;
follow `.Modules` again for a nested module.

A room `Send` with no [send credit](../../core/programs/runner/RUNNER-SPEC.md#send-credit) left
is refused with `Capacity` and not written. The host submits it again after a later publication.

## Rust remote

Run `hirsel sdk rust-remote <program> --output remote_place` with a native Place or its
already-built executable. The command reads Describe and generates a Cargo library named for
the output directory. The name starts with a letter, holds letters, digits, `-` and `_`, and does
not start with `hirsel`. The command writes a sibling source crate named
`hirsel-client-<source hash>`, the kernel, which has no dependency. Generate both bindings into
the same parent directory to share one kernel. Vendor the directories together to preserve the
resolved dependency graph.

The Place crate exports `configuration()` and one binding per entry under
`place::modules::<module>::entries::<entry>`: a `CallBinding`, `QueryBinding`, `EventBinding` or `RoomBinding`
whose `command` builds the host command from typed arguments. Use another
`::modules` for each nested component. Rust and Swift escape components that
cannot be used as identifiers, and reserve `h_` for UTF-8 hex spellings.
`hirsel sdk hirsel` generates role-prefixed identifiers instead, for example
`entry_a__b__z` and `entry_a__b__c__z`. In that projection `__` separates
components and `__z` ends the key; components containing `__` or with a
leading or trailing underscore are escaped as well.

`hirsel_client::frame::Driver`
runs a session. `submit` takes a command, and `frame(&budget)` does one frame's work without
blocking: it takes what the connection has and pulls at most one unit, so a render loop can own
the session. `release(page)` returns the held page. `next` and `wait` are the blocking forms
for a host without a frame loop. The driver allocates its session storage and page slots at
`Open`. A room `Send` with no [send credit](../../core/programs/runner/RUNNER-SPEC.md#send-credit)
left is refused with `Capacity` and not written. The host submits it again after a later frame.

The Rust profile is session-memory and Live. `Open` refuses `CrashDurable` with
`CapabilityUnavailable`. The built-in transport is a `ws://` WebSocket. A host that needs TLS or
another transport implements `hirsel_client::live::Transport` and gives `Driver::new` a dial
function.

The kernel crate holds a `tap` crate, `hirsel-client-tap`. It has a body, and the driver has its
`install_tap` hook, only when both are compiled with the rustc setting `cfg hirsel_tap`. A plain
build contains neither. A recording and a repro are Rust values; the host serializes them.

## 4. Generated code

`codec.js` follows `std.codec` value schemas and ordered key schemas. Integers
through 32 bits are `number`; u64 and i64 inputs and outputs are `bigint` only.
Bytes are `Uint8Array`, strings are strict UTF-8, records are objects in declared
field order, and tuples are TypeScript tuples. Maps retain insertion order.
Unit is `undefined`. Floats encode canonical NaNs and reject other NaN patterns
when decoding. Decoding rejects malformed tags and trailing bytes.

Unit variants are `{tag}`. One-field variants are `{tag, value: T}`.
Multi-field variants are `{tag, values: [T0, T1, ...]}`, with a TypeScript tuple
for `values`. Thus Option is `{tag: "None"} | {tag: "Some", value: T}` and
Result is `{tag: "Ok", value: T} | {tag: "Error", value: E}`. Nested Options
retain every tag, including Some(None) and Some(unit). Nominal `via` types
expose their representation type.

`entries.js` exports the Want list, launch identity, `stub` and `bind(client)`.
`stub` holds one `{key, args}` per Want, in Want order: the canonical export
key in text form, such as `board/rename`, and the argument codec. `bind` supplies
`call`, `subscribe`, `subscribeDecoded` and `room`. Each root and module node
has separate `modules` and `entries` dictionaries; the node and both
dictionaries have no prototype. For example, `api.call.modules.a.entries.b`
and `api.call.modules.a.modules.b.entries.c` can both be called. Source names
such as `modules`, `entries` and `constructor` remain ordinary keys in their
own dictionary. The TypeScript declarations describe the same tree. Compute,
granted and transact entries appear under `call`; queries and events appear
under `subscribe` and `subscribeDecoded`; rooms appear under `room`.

For a same-origin browser connection, `openPlace(path, options)` in `place.js`
returns every namespace from `bind` together with `http`, `observe`,
`observeState`, `lastCloseCode`, `whenReady` and `close`. Under the
[offline queue](#offline-queue) it also returns `whenOpen`, `pending` and
`acknowledge`. `observeState` is the client's own: a page hears every
connection state, such as `BindingRevoked` after Close 4402, with its code.
It accepts the same options as `Client.open`, including `socket`, with browser
storage, the generated bindings, `stubs: stub` and same-origin endpoints
supplied by default, plus `profile`. Any other option name is a type error, and
at run time `openPlace` rejects with `ClientError` `UnknownOption` naming it,
so a deleted callback is never silently ignored. `Client.open` takes `stubs`, one per Want, to decode stored
intents for [L3 reconciliation](#l3-reconciliation), and refuses a list of
another length with `InvalidBindings`. A client opened without `stubs` decodes no
stored intent, so each of its intents shows only as pending.

The production profile is the default. It requires an HTTPS page and endpoints
on the same origin. Supply a `credential` factory for the token used by
WebSocket upgrades, subscriptions and calls, or pass `credential: 'anonymous'`
to omit the client credential. Anonymous upgrades offer no bearer subprotocol.
The browser controls any cookies on the upgrade, and the Place decides how to
bind the Caller. For anonymous HTTP requests, the client omits browser
credentials and refuses a supplied `Authorization` header. HTTP bindings stay
on the page's origin and refuse redirects in both modes.

The explicit `{profile: 'dev'}` profile accepts HTTP or HTTPS on loopback
(`localhost`, IPv4 127/8, or IPv6 ::1). The page and endpoint must have the same
origin, including the port. This follows the launcher's
[Browser origin](launch.md#browser-origin) rule for loopback development.
The dev client can use an anonymous session or the same credential source as production.
The Place still decides which credentials it accepts.

An entry's **export key** is the pair `(module components, entry name)`. Start
with definition identity `D`, which ends at the first `[` or `(` in the
versioned identity bytes ([PROG-9](programs.md#prog-9-code-descriptors)). Drop
the package and percent-decode each remaining component exactly once. All
entries share this key space, regardless of kind. Two entries with the same
pair, including two instances of the same generic function, refuse with
`DuplicateStubName` naming both full identities. A pair can share components
with a longer module path without colliding. Describe and Want retain their
original order and full identities.

For the terminal and preview registries, escape literal `%`, `.` and `/` in
each component as `%25`, `%2E` and `%2F`, then join module components with `.`
and put `/` before the name. For example, `a.b/c` and `a%2Eb/c` distinguish a
nested module `a.b` from a single component containing a dot.

The transport implements `call(want, argsBytes, resultDecoder)`, returning
`Promise<Outcome<R>>`.

A call's encoded reply must fit its entry's reply bound, 8,192 B unless the Place
registers the entry inside `runner.with_reply_max(mut r, maximum, register)` (up to
`runner.REPLY_CEILING`, [RUNNER-SPEC "The reply bound"](../../core/programs/runner/RUNNER-SPEC.md#13-outcomes)).
A reply over it resolves `Failed(ReplyMax({reply_max, size}))` for that
call, where `reply_max` is the entry's bound and `size` is the encoded `Returned` row, the reply's
length plus 32. `OutOfBytes` means the body ran out of its own memory, not this bound.
Register only the calls that need it under the raised bound: a view registered there takes
the bound into every session that subscribes to it.

Calls made during connection or reconnect backoff enter the ordinary pending
queue in submission order. They can dispatch after the session is ready.
The pending budget refuses excess calls with `ClientError('CallQueueFull')`.
Before Ready, a call's deadline starts at submission. It uses the call's
`deadlineMs` or [the client default](../operator-settings.md#client-call-deadline-ms).
A call that expires before it can dispatch resolves with `Refused(Deadline)`.
Under the [offline queue](#offline-queue) the client default applies to compute,
granted, query, room and event calls only, and a transact call waits in storage.

### Subscriptions

`api.subscribeDecoded.modules.<module>.entries.<name>(args)` returns a handle with `id`,
`value()`, `rows(slot)`, `map(slot)`, `get(slot, key)`, and
`unsubscribe()`. The reads return `Pending` until the current instance
completes, `Ready` with the committed image, or `Ended` when the subscription
has ended. An absent key in a ready image gives `Ready` with `undefined`.

Use `api.subscribe` for numeric slots and raw wire keys. A decoded subscription
uses named slots and ordered key bytes with the four-byte collection ID removed.
`map(slot)` indexes by lower-case hex of those bytes. A slot's array and map
keep their identity until that slot changes. The SDK freezes decoded plain
objects, arrays and tuples. Applications must treat bytes and maps as readonly.

Use `client.observe(listener)` to receive ordered publications. A `Batch`
carries all content, events and Fates for its frame. `content` associates
each handle ID with its changes. A row change includes `old` for a deletion,
`new` for an insertion and both for an update. A complete has
`replaced: true`. The committed image is available when the listener runs.

`Gap` names the invalidated handles. Read those handles as `Pending` until a
fresh complete. Reset and reconnect resubscribe using new wire subscription
IDs and keep application handle IDs. `Ended` gives the reason and handle ID
for a subscription that ended. `Room` carries the parts of a Live frame.

### Claimed work

A Place hands work to client processes through queue families
([RUNNER-SPEC §12.6](../../core/programs/runner/RUNNER-SPEC.md#126-claimed-work)).
The SDKs add no calls for it. A family appears in the generated API as the
application's own entries: a ready view and a take entry, both taking the queue
key, plus the entries that renew and complete.

A TypeScript or Rust client subscribes to the ready view once. When the
subscription's image shows a row, it calls the take entry and receives
`{ id, fence, arg, until }` or nothing. It renews before `until` and completes
with `id` and `fence`. A session end releases nothing: after a reconnect under
the same Caller, the same `id` and `fence` still renew and complete. An item
whose lease ends without a renew is handed out again under the next fence, and
calls under the old fence are refused.

### Event subscriptions

Call `api.subscribeDecoded.<module>.<feed>(topic)` to subscribe with the
feed's payload codec, or use `api.subscribe` for encoded bytes. Each Batch
lists occurrences as `{handle, occurrence: {version, order, payload}}`.
Occurrences retain their order and multiplicity. The client validates the
whole Batch before applying its groups, including the last event's payload.

A Gap names each established event handle affected by the loss. A fresh
complete restores the current image. The missed occurrences remain lost.

### Rooms

`api.room.modules.<module>.entries.<name>(args, handlers?)` joins a room registered with
`runner.room`. The handle is a decoded subscription to the room's admission
view, so `value()` is its `Grant` (`{tag: 'Denied'}`, `{tag: 'Watch'}`,
`{tag: 'Spoke'}` or `{tag: 'Join'}`) and `rows`, `map` and `get` read its declared slots. `codec.js` exports
`State<i>` and `Message<i>` beside `Value<i>` for the room at index `i`, from
the State and Message types the room registered. The room's live part adds:

- `self`: this membership's peer id, set by the Part that carries `you`, under
  `Join` or `Spoke`, and undefined with `Watch`, while waiting, when `full` or between sessions.
- `peers()`: the roster, a map from peer id to `{caller, state}`, where `state`
  is the peer's newest State or undefined. It holds one incarnation's peers
  only, so a peer id names one admission, `(incarnation, peer)`. Under `Watch`
  or `Spoke` it holds the `Join` members only. The state is decoded at the
  first read, not on arrival (see "Reading the newest state").
- `roundTrip`: the session's round-trip estimate (see "Round trip").
- `incarnation`: the roster's life, the 32 lowercase hex digits of the relay's
  16 incarnation bytes in order, or undefined before the first Part. The relay
  draws a new one when it creates the roster and when the roster empties, and
  restarts peer ids at 1 there.
- `revision`: the roster's membership revision at which `peers()` is complete
  (the last Part with `snapshot` set). It starts at 1 for each incarnation and
  rises by one at every admission and removal. It is undefined from a Part
  that starts a new incarnation or a new membership's image until that
  image's snapshot. Under `Watch` or `Spoke` it counts changes to `Join`
  members only. A new membership's image may carry a lower revision than the
  one before it.
- `set(state)`: the newest value wins. `undefined` clears. The SDK writes a
  `Set` only while unsent socket bytes are below
  [`host.sdk.pending_byte_threshold`](../operator-settings.md#host-sdk-pending-byte-threshold). Otherwise it checks again
  on the next `set`, the next frame and a timer set to
  [`host.sdk.room_check_ms`](../operator-settings.md#host-sdk-room-check-ms) while a value waits.
  `Client.open` copies both fields from its `settings` object, keyed by qualified name. A value set before
  membership is stored and becomes the member's first state when `you`
  arrives; each new membership, a reconnect's included, is sent the newest one.
  The SDK writes a `Set` only under a `Join` grant. Under another grant the
  value is stored and sent when a `Join` membership begins.
- `send(message, to?)`: writes one `Send` at once, to the whole room or to
  peer `to`. Messages are never coalesced. Each `Send` spends one of the session's
  [send credits](../../core/programs/runner/RUNNER-SPEC.md#send-credit). Before membership, with no credit left, or
  with more unsent bytes than the threshold, the message is not written and `onLost(1)` fires.
  Under `Spoke`, a send to the room reaches the `Join` members, and a send to
  `to` reaches it only if `to` is a `Join` member. Anything else is dropped by
  the server without `onLost`.
- `leave()`: unsubscribes.

`set` and `send` throw `RangeError` for a value whose encoding exceeds the
room's registered `state` or `message` bound, because the server closes the
session with 1002 for such a frame.

The handlers are `onPeers(peers, change)`, with `change` naming the `joined`,
`left` and `set` peer ids, the room's `incarnation` and `revision` after the
change, `renewed` when the Part began a new incarnation, and `selfChanged`
when the Part changed this membership's peer id; `onSeat(self, previous)`
after every change to `self`, including admission and reseating, with `self`
undefined when the seat clears; `onMessage(from, message, direct)`; `onGap(n)` for
messages to this client the server dropped; `onLost(n)` for ephemeral messages
from this client that were dropped, never for seat loss; `onFull(reason)` once per wait while the grant holds.
The reason’s tag is `RoomSeats` when the registered peer slots are occupied,
`RosterBytes` when the relay cannot fund a new roster, `PeerIds` when the
current incarnation has exhausted peer IDs, or `AdmissionIds` when the relay
has exhausted admission IDs. Hirsel delivers `room_client.Full(reason)`.
Remote Swift receives `Part.waiting(_, reason)` and embedded Swift receives
`RoomEvent.full(reason)`. The client calls `onEnd` as for a subscription,
once after the server's `Ended`. The SDK applies each Part's `joined`, then
`states`, then `msgs`, then `left`, so a message's sender is in `peers()` when
`onMessage` runs. For a Part that reports a gap, `onGap` runs before any
`onMessage` from that Part. Native `RoomIn` likewise delivers `Gap` before the
same Part's `Message` events. There is no order between `Live` and `Batch`.

A grant change to `Denied` ends the membership: the client clears the seat, peers,
incarnation and revision, and `onSeat(undefined, previous)` fires if the room held a
seat. The subscription stays open, and a later `Watch` or `Join` grant starts a new
membership. A full room or a membership image without an admission also clears the seat.
The client applies the clear before running handlers for that Batch.

In Hirsel, `runner.room_client.Membership[S, M]` takes the registered state and message
types. `Room[M]` uses `Bytes` for state. `set(mut room, Some(value))` publishes state
and `set(mut room, None)` clears it. The writer reads the newest pending value when it
takes its turn. Admission after a join or rejoin publishes the last local value.
After `next` or `try_next`, `peers(room)` borrows the current peer ids, callers and
optional decoded states. A `Message` event carries the sender, direct flag and message.
`send(mut room, out)` writes one `Send` under the session's send credit. With no credit
left it waits for the place to return one, so a sender that calls `send` as fast as it
returns loses none of its own messages. Frames that arrive during the wait are kept in
order for the next `next` or `try_next`. `send` returns `Closed` when the session or the
membership ends first. The TypeScript `send` cannot wait, so it drops the message and
reports `onLost(1)` instead.

`next` waits for a frame while holding `mut room`, so a task that also publishes state or
waits on other sources does not block in it. It registers a note instead:
`notify(mut room, to: Sender[u64], note: u64)` makes the membership's reader `try_send`
`note` on the caller's channel after it queues each frame and at the end of a session.
The registration survives `rejoin`, and a membership takes only one (a second returns
false). `try_next` returns `Ok(None)` when no frame is queued and `Ok(Some(live))`
otherwise, as `next` would. The task's loop drains every source (`try_next` until
`None`, its other channels, `latest.read`), then parks with
`channel.receive_until(notes, until)`. Other sources that should wake it send it a note
too (tasks.md CONC-12). Several memberships can share one note channel.

A Part whose incarnation differs from the room's replaces the roster, never
merges with it: every earlier peer is in `left`, with `renewed` set, even
on a `Delta`. A `Complete` Part on the same incarnation starts a new
membership's image, which may span several Parts. A peer it shows continues
with its caller and the state the image carries, and is not reported as
joined. A peer it has not shown by the Part with `snapshot` set has left, and
is in that Part's `left`. A `full` Part's zero head changes neither the
incarnation nor the revision. When a session ends, the client clears the seat, peers,
incarnation and revision. `onSeat(undefined, previous)` fires if the room held a seat.
The SDK resubscribes under a fresh sub id. Its next membership starts with the roster
and current states the relay supplies on admission. Parts for a room this client left
are ignored. A grant change to `Denied` ends the membership: the client clears the seat,
peers, incarnation and revision, and `onSeat(undefined, previous)` fires if the room
held a seat. The subscription stays open, and a later `Watch` or `Join` grant starts a
new membership.

#### Sampling peer state

Call `room.playout({tick: s => s.tick, rate, minDelayUs})` on the TypeScript
subscription before the first state to sample. The selector reads an application
tick in the u32 range. The rate is an integer from 1 through 1,000,000 ticks per
second. The application chooses a minimum delay from 0 through 250,000 µs.
The delay already covers one publication interval, so the minimum only sets a
floor.

Each peer keeps its 64 highest distinct ticks in ascending order. A duplicate
replaces the state at that tick. A late tick inside the retained range is
inserted in order. A tick below the oldest starts a fresh timeline, including
a new delay estimate. When an insertion exceeds the bound, the lowest tick
drops out. Only a new highest tick contributes a clock observation.

For each observation, media time is `floor(tick × 1,000,000 / rate)` µs.
Transit is local monotonic arrival time minus media time. The offset is the
least of the last 64 observed transits. Subtract that offset from each transit
and take the nearest-rank 95th percentile. The jitter is the upper edge of its
millisecond bucket, `(floor(percentile / 1000) + 1) × 1000` µs. The interval
is the lower median of the media-time gaps between consecutive retained states,
or 0 with a single state. Interpolating at a media time needs the next state,
which arrives up to one interval later than the current one, so the delay is
jitter plus interval, clamped to the application's minimum and 250,000 µs.
WebRTC NetEq does the same: its buffered span adds the newest packet's duration
to the arrival-delay quantile it targets. Each observation recomputes the delay
after the retained states are trimmed. Hirsel's jitter estimator lives in
`std.playout`. It needs only arrivals and ticks.

`room.sample(peer, nowUs)` uses the same monotonic microsecond clock as
arrival. In the browser, pass `Math.floor(performance.now() * 1000)`, or use
the injected `Clock.monotonicUs()` for both. The target media time is
`nowUs - offset - delay`. Each peer has its own sampling clock because its
arrivals and delay estimate are independent. The first sample on a fresh
timeline starts at the current target. Reconfiguring or clearing a timeline
also discards its clock.

For subsequent samples, let `d` be the elapsed whole microseconds since the
previous sample and `q = floor(d / 10)`. Advance the previous media time by
`d`, then correct toward the current target by at most `q` in either direction.
An offset change or a change of delay bucket thus adjusts the clock at up to
10% of real time. A 30 ms correction can take 300 ms, and a 16.667 ms frame
can absorb at most 1.666 ms. The clock is not capped at the newest state. When
states run dry it keeps running, so a dry spell never adds its length to the
delay, and when states resume the same bounded correction applies. Monotonic
sampling times give a nondecreasing media clock running at 0.9× to 1.1× real
time. Repeated samples at the same time spend no correction.

At the sampled media time, two neighbouring states produce
`{before, after, fraction, pastUs, stale}`, where the fraction is elapsed media
time divided by their separation. At an exact tick or before the first state,
both fields hold that state and the fraction is zero. Past the newest state,
both fields hold the newest state, the fraction is zero, and `pastUs` is the
media time by which the clock leads it, so the application can extrapolate.
`pastUs` is 0 otherwise. The extrapolation horizon is the 250,000 µs delay
ceiling: `stale` is true exactly when `pastUs` exceeds it. An empty timeline
yields no sample. The application interpolates the returned states.

Enabling playout starts empty. Reconfiguring it clears every timeline.
A joined peer starts empty and a peer's departure or absent state clears
its timeline. A new membership image clears each continuing peer as it is
shown again and forgets absent peers at the snapshot. A new incarnation, full room,
`Denied`, unsubscribe or session loss clears all timelines on the subscription.
The configuration survives a new membership on the same subscription.

In Hirsel use `runner.room_client.playout(mut room, rate, min_delay_us, tick)`
and `runner.room_client.sample(mut room, peer, now_us)`, with
`host.mono_ns(clock) / 1000`. The Hirsel `Sample` names the field `past_us`.
In Swift,
`try await remote.playout(handle, binding, rate: rate, minDelayUs: delay, tick: { $0.tick })`
attaches to the existing subscription. Call `try await playout.sample(peer, nowUs: now)`
with `DispatchTime.now().uptimeNanoseconds / 1000`. The embedded Swift
`Room` exposes `playout(rate:minDelayUs:tick:)` and `sample(_:nowUs:)` directly.

#### Reading the newest state

A peer's state is latest-wins, so the TypeScript client keeps each peer's newest
state encoded and decodes it once, at the first read of `peers().get(peer).state`
or the first `room.sample` that needs it. A state replaced before anyone read it
is never decoded: when a stalled connection releases 20 states in one task, a
reader that looks once per frame pays for one decode. `onPeers` still runs for
every Part, and `change.set` names the peers whose state changed. A handler that
reads `state` there decodes that state.

A state that does not decode throws from the read (`state` or `sample`). The
session stays open, because the next state replaces it. A message that does not
decode still closes the session with 1007.

With playout enabled, `room.sample` takes the newest state of the peer first.
The timeline therefore holds the states the application read and the newest one
at each sample. An application that reads every state in `onPeers` keeps every
tick. One that only samples keeps one state per frame, which is all a timeline
sampled at the frame rate can use.

#### Link in a Worker

The client runs in a Worker unchanged: it needs `WebSocket`, timers and, for
durable storage, IndexedDB. A page whose main thread stalls on layout or script
then keeps its link serviced, and the render thread only samples.

`RoomHandlers.onPeerState(peer, encoded, arrivalUs)` hands the worker each peer
state still encoded, with its arrival time on the worker's clock (`encoded` is
undefined when the peer cleared its state). `RoomPlayouts`, exported from
`client/live.js`, is the Room's playout buffer as a class of its own, and
`room.sample` is the same class inside the Room. The worker posts each state to
the render thread, which owns a `RoomPlayouts`, decodes there and samples each
frame:

```ts
// worker.ts
const api = bind(await Client.open({url}));
api.room.modules.game.entries.arena(undefined, {
  onPeerState(peer, encoded, arrivalUs) {
    const raw = encoded?.slice();
    // performance.now() counts from each thread's own timeOrigin.
    const at = arrivalUs + Math.round(performance.timeOrigin * 1000);
    postMessage({peer, raw, at}, raw ? [raw.buffer] : []);
  },
  onPeers(_peers, change) { if (change.left.length) postMessage({left: change.left}); },
});

// main.ts
import {RoomPlayouts} from './sdk/client/live.js';
import {State0} from './hirsel/codec.js';
const origin = Math.round(performance.timeOrigin * 1000);
const playouts = new RoomPlayouts(raw => State0.decode(raw), {tick: s => s.tick, rate: 30, minDelayUs: 0});
worker.onmessage = ({data}) => {
  if (data.left) for (const peer of data.left) playouts.delete(peer);
  else playouts.observe(data.peer, data.raw, data.at - origin);
};
function frame(now: number) {
  for (const peer of visible) draw(playouts.sample(peer, Math.floor(now * 1000)));
  requestAnimationFrame(frame);
}
```

`observe` takes the arrival time, so a state that waited in the render thread's
message queue is not counted as late. `RoomPlayouts` decodes under the same rule
as the Room: the newest state per peer, once, at `sample`. Call `clear()` when the
worker reports a new membership.

#### Round trip

`client.roundTrip` and `room.roundTrip` read the session's round-trip estimate,
`{srttUs, rttvarUs, minUs, samples}` in microseconds, or undefined before the
first sample and between sessions. The client sends a `Ping` frame with a nonce
and the session answers `Pong` with the same nonce from its wire step, with no
Store or Room work, so a sample is the link's round trip plus one session wake.
It is not a transaction time. One probe is outstanding at a time. A new session
probes at once, then 100 ms after each answer for its first 8 samples and every
second after that.

The estimator is RFC 6298 section 2 in integer microseconds, the same in every
client. The first sample `r` gives `srtt = r` and `rttvar = floor(r / 2)`. Each
later one gives `rttvar = floor((3 × rttvar + |srtt − r|) / 4)` and then
`srtt = floor((7 × srtt + r) / 8)`. `minUs` is the least sample of the session.
`rttvarUs` is the jitter figure: under steady jitter it settles near the mean
deviation of the round trip. A new session starts a new estimate.

In Hirsel, `runner.wire_client.round_trip(conn)` and
`runner.room_client.round_trip(room)` return `Option[RoundTrip]` with `srtt_us`,
`rttvar_us`, `min_us` and `samples`. A connection through `establish` or
`room_client.join` probes. An in-process route has no link to measure and
returns `None`.

#### Publishing on a tick

A native member that publishes for a simulation declares the simulation's tick
and waits on it:

```hirsel
type Pose: codec { tick: u64 }
type Note: codec { text: String }

fn pose_at(n: u64) -> Pose {
    Pose(tick: n)
}

fn publish(mut room: runner.room_client.Membership[Pose, Note], origin_ns: u64, period_ns: u64) -> Result[(), runner.room_client.RoomError] waits {
    runner.room_client.tick_at(mut room, origin_ns, period_ns)
    loop {
        let n = runner.room_client.wait_tick(mut room)
        runner.room_client.set(mut room, Some(pose_at(n)))?
    }
}
```

Tick `n` is at `origin_ns + n × period_ns` on the member's monotonic clock.
`wait_tick` makes one timer wait to the next boundary and returns its number.
There is no poll, and each deadline comes from the origin, so the wakes do not
drift with the work between them. It never returns a tick twice. A task that
overran a boundary gets the next one still ahead, and the jump in the number
says how many it missed. `set` after the wake goes to the writer at once. The
simulation and its publishers share one origin and period, so a state leaves on
the edge that produced it and not up to one poll interval later. The tick
belongs to the member: the relay forwards a state when it arrives, and a browser
publishes from its own frame clock.

### L3 reconciliation

Use the `client/signals.js` adapter to project pending intents over a
subscription. Track the committed handle with `signals(client, options).track(handle,
listener)`. Register one synchronous preview per transact entry in
`options.previews`, keyed by the entry's canonical export key:

```ts
const view = signals(client, {
  previews: {
    'board/rename': (args, projection, live) => {
      const cards = live(api.subscribeDecoded.modules.board.entries.cards(args.board));
      const card = projection.get(cards, 'cards', args.id);
      if (card) projection.put(cards, 'cards', args.id, {...card, title: args.title});
    },
  },
  onError: error => console.error(error),
});
```

A preview receives the intent's decoded arguments, the projection and `live`.
The projection can read, put or delete rows and set the value, and it is the
only way a preview reads. `live(handle)` names the tracked handle a preview
touches: it returns the tracked handle with the same entry and arguments, or
tracks the one given. The generated ordered key codec gives a preview and its
committed row the same key. A preview is the only projection surface: the
adapter takes no projection per call, and `Client.open` takes no optimistic
option.

The adapter projects every unsettled transact intent of a registered entry,
including one restored from storage after a reload. It runs previews in queue
order, and orders intents of different queues by submission. It restores a
projection only when the stored intent's Caller is the session's and its entry
identity, fingerprints and recovery equal the loaded binding's
([CLIENT-SPEC §6](CLIENT-SPEC.md#6-pending-and-preview), "Preview"). An intent
with no matching binding or canonical preview key shows only as pending. A preview that
throws is dropped for that intent and reported to `onError`.

A preview may call a synchronous export of the Place's compute artifact
([Freestanding compute bindings](#freestanding-compute-bindings)). When that
export is the function the Place's transact entry calls, the preview and the
commit run one checked function.

The adapter can show a preview on
the calling tick while an earlier storage write is blocked. When a Batch
confirms a preview, the adapter applies the committed content and reconciles
the pending call in the same observer turn. Equal encoded rows and values
keep their references. Keep the committed handle to read the server image
independently of the preview. A preview over a restored image applies as over
a current one, and the handle's `current()` stays false until its complete.

A successful Fate can arrive before ordinary query content repairs. The
adapter tracks the touched handles through their replacement images. Reset
invalidates the images immediately. A gap on an exact-event handle records
the loss of its occurrences. A waiter for repaired rows must match the Place,
history, principal and live handle and set a deadline.
[Client recovery contract](CLIENT-SPEC.md#4-recovery-delivery-version-and-repair)

For a query, `Described.result` is R's value schema followed by the slot list,
each slot's name, ordered key schema and value schema, each schema encoded as
`std.codec` Bytes. `result_fp` fingerprints the whole, so changing R, a slot's
name, its table's schemas, or the slot order changes the Want. Describe also
carries the explicit `value` and `slots` schemas for each query. Its
`tables` diagnostics list declarations from a Migrate run over an empty
memory store. The generator exports those diagnostics without using them as
part of the release identity.

Compute and Granted calls return `Promise<Outcome<R>>`. Transact calls return
`Promise<Outcome<Result<R, E>>>`: the Returned payload contains the complete
Result tag and payload, including a typed Error after an aborted transaction.
For calls, Described.result is the exact Returned payload schema. The child
fingerprints the full Result for Transact, so changing E changes result_fp too.

The launch identity contains digest bytes, target and `n_place`. Fingerprints
come from the described program; the generator does not implement fingerprinting.

`client/protocol/frame.js` exports the Frame, Outcome, Fault and Refusal codecs, the fixed Raised
and BadKind number tables, and `subprotocol = "hirsel.15"`. CallItem, LocalItem and Subscribe carry an optional trace context. A client with no context sends None. Frame is a protocol
type shared by every executable. The schema that `std.codec.schema(of[runner.Frame](), mut out)` appends
is generated from the Runner and std sources by `core/tools/frame_schema.py`
and checked in as `core/programs/runner/frame-schema.bin`. The
`core-runner-frame-schema` CI target regenerates it and compares the bytes. The generator reads that file, and
Describe contains only per-program data. A Frame change requires a subprotocol
change. The client offers `hirsel.15` and then the revision-neutral `hirsel`, and
checks the negotiated subprotocol. The server answers HTTP 400 if the offer names
neither, and a 101 selecting `hirsel` followed by Close 4405 if it names `hirsel`
without `hirsel.15` ([wire revision](#wire-revision)). The SDK reports Close 1009 as `ReplyTooLarge`.
Outcome has Returned, Failed, Refused, Abandoned and InDoubt at tags 0 through
4. Fault appends Conflict at tag 4 (RUNNER-SPEC §1.1). Refusal appends RequestMismatch at tag 6, HistoryUnavailable at tag 7, StreamFuture at tag 8 and Behind at tag 9. StreamFuture carries the store's keyed time as a u64 in milliseconds. Behind carries the reader's applied Store position (RUNNER-SPEC §16.3).
Superseded is absent. The generated codecs follow the bundled declarations.

[`build.place_timeout_ms`](../launch-settings.md#build-place-timeout-ms) bounds
Describe. [`place.n_place`](../launch-settings.md#place-n-place) sets the registration
allowance. SDK generation uses the allowance from the package manifest or linked Place
image when supplied, and accepts qualified settings via `--set KEY=VALUE`. Ordinary native build options select
the runtime, engine and target. A built executable can also be supplied as the
program. Describe and generation errors leave the output destination untouched.
The CLI uses the driver's shared bounded describe child. Capacity and duplicate
registration errors retain their typed payloads; an expired child reports
`PlaceTimedOut` after the launcher kills and reaps it.

### Scoped bearer credentials

In this example, a same-origin `/read-token` endpoint authenticates the browser and
returns the compact token from `auth.mint_scoped` as its response body. The
generated client sends that token's UTF-8 bytes on each WebSocket upgrade, as the
`hirsel.bearer.` subprotocol entry (RUNNER-SPEC §3 "Upgrade credential").

```ts
import {openPlace} from './generated/place.js';

const place = await openPlace('/hirsel', {
  credential: async () => {
    const response = await fetch('/read-token', {cache: 'no-store'});
    if (!response.ok) throw new Error('Could not obtain a read token');
    return new TextEncoder().encode(await response.text());
  },
});
await place.whenReady();
```

The Place configures `auth.scoped_credential` with its public verification key, the
signer's algorithm and the exact issuer, audience and action for this endpoint.
Its `bind_app` uses the returned `Session` to choose the Caller and forwards the
Session's expiry to the Runner. The token's end bounds only when the token is accepted at Hello.
The Session's expiry bounds how long the bound wire lives.
Invalid credentials produce J5 (Close 1008).
See the [Place binder example](https://github.com/hirsel-lang/durable/blob/main/auth/README.md#scoped-bearer-credentials).

A browser session has an exclusive expiry and a maximum lifetime fixed at `auth.create`.
`auth.renew` slides the expiry to `min(now + ttl, created + lifetime)`, never earlier than
before, and keeps the session id and cookie. It refuses a session that is revoked or expired at
its transaction time. A bound wire keeps the expiry it bound with: a renewal never extends a
live wire, so it cannot keep a revoked session's wire open. The session monitor closes that wire
on revoke. A client that wants the later expiry on a wire binds again.
See [Browser sessions and renewal](https://github.com/hirsel-lang/durable/blob/main/auth/README.md#browser-sessions-and-renewal).

## Schema manifest

`hirsel sdk json <program>` writes the same `manifest.json` bytes to stdout.
Both commands accept a program directory or a built executable. They share
the Describe allowance, timeout, and native build options. Only `sdk ts`
takes `--output`.

A built executable that is a generation of a live `hirsel dev` session, the
packed Place module at `<package>/.hirsel-dev/gen/<n>/place`, is described by
that session: the command takes the Describe the session's Place reported over
the session's control socket, because the session already admitted and verified
that release. The module's digest must equal the digest of the module the session
serves. Otherwise the command refuses with `DevSessionStale`, or with
`DevSessionUnready` when the session serves no release, and the user waits for
the session's reload. A session that serves the module under another Describe
allowance cannot answer for that allowance, so the command admits the release
itself, as it does when no session serves the package.

The manifest is a compact UTF-8 JSON object with lexicographically sorted
object keys and a final newline. The writer omits the optional hooks field when the Place has no session hooks.

| Field | Contents |
| --- | --- |
| `version` | Integer `2`. |
| `launch` | `digest`, `target`, `n_place`, and `revision` from Describe. |
| `tables` | Declared collections in Describe order. Each has `name`, `id`, `owner`, and `kind` (`table`, `index`, `cell`, `log`, `blobs`, or `seqtable`). |
| `entries` | Exported entries in registration order. |
| `hooks` (optional) | Registered session hooks in role order, connect then disconnect when both exist. Each has `role` (`connect` or `disconnect`), byte-array `identity` and `revision`, and decimal-string u64 `byte_limit` and `step_limit`. |

Each entry has `module` (an array of decoded module path components) and
`name` (the decoded function name). Together they give the export key from section 4. `identity` retains the full PROG-9 entry identity,
including the instance and signature. `kind` is `compute`, `transact`,
`query`, `granted`, `room`, or `event`. Every entry has `recovery`. For a transaction it is
`recovered`, `unrecovered`, or `participating`. Other entries carry JSON null. `args_fp`, `result_fp`, and `revision` come from
Describe. The launch's `n_place` and both fingerprints are decimal strings
to preserve all 64 bits. `digest`, `identity`, and `revision` are arrays of
byte integers.

An entry's `args` and `result` are codec ASTs. For a query, `result` is the
query's value codec, and its `slots` array supplies the rest of the query
result schema in declaration order. Each slot has `name`, `kind` (`table`,
`cell`, `log`, `groups`, or `seqtable`), `key` (the ordered key codec), `key_json` (the matching
value codec for an HTTP JSON projection), and `value` (the row codec). A
cell has the ordered unit codec for `key`. Calls have an empty `slots` array.
A room's `result` is its admission view's Grant codec and `slots` its declared
slots, as for a query. Only a room has `room`: its `state` and `message` value
codecs and the `peers`, `state_max`, and `message_max` bounds from
`runner.room`. An event entry's `args` encodes its topic, `result` its projected
value, and `slots` its declared rows. Its `event` object has one field,
`payload`, the codec for an exact occurrence. Hook metadata is separate from callable entries.

A codec AST has `key` (true for ordered keys, false for values), `root` (a
type expression), and `definitions` (an array indexed from zero). A nominal
definition has its full `name`, an ordered `arguments` array of instantiated
type expressions, a numeric `kind`, and a `body`.

| Definition kind | Body |
| --- | --- |
| `0` (record) | Fields in declaration order, each with `name`, `removed`, and `type`. |
| `1` (sum) | Variants in wire tag order, each with `name`, `removed`, and the ordered `fields` array of payload types. |
| `2` (`via`) | The representation type expression. |

`removed` is a boolean. Tombstones retain their positions and types.
A type expression is an array starting with its codec schema opcode.

| Expression | Type |
| --- | --- |
| `[0]`, `[1]`, `[2]` | Unit, bool, char |
| `[3]`, `[4]`, `[5]`, `[6]` | u8, u16, u32, u64 |
| `[7]`, `[8]`, `[9]`, `[10]` | i8, i16, i32, i64 |
| `[11]`, `[12]`, `[13]` | f32, f64, String |
| `[14, T]` | List of `T`, with `[14, [3]]` the codec form of Bytes |
| `[15, K, V]` | Map with key type `K` and value type `V` |
| `[16, T]` | Option of `T` |
| `[17, T, E]` | Result with success type `T` and error type `E` |
| `[18, [T0, T1, ...]]` | Tuple with its element types in order |
| `[19, i]` | Reference to definition `i` in this AST |
| `[20]` | Never |
| `[21, T]` | Descending ordered key of type `T` |

## Shared client runtime

Serve the generated bindings and the sibling `client/` directory. Import the
ES modules directly.

```ts
import {Client} from './sdk/client/live.js';
import {BrowserStorage} from './sdk/client/durable-browser.js';
import {bind, identity, kind, want} from './sdk/main/entries.js';

const client = await Client.open({
  url: 'wss://example.test/hirsel',
  wants: want,
  kinds: kind,
  identity,
  storage: new BrowserStorage(),
  crashDurable: true,
});
await client.whenReady();
const api = bind(client);
```

Use `client/memory.js` for session-memory recovery or
`client/node.js` for Node crash-durable recovery. Node clients sharing a state
directory must share a PID namespace. `client/kernel.js` exports the client
step and its codecs. Each call to `step` takes ownership of its session state and
updates that state in place. Use a fresh initial state for an independent replay.
`client/live.js` adds transport and clock drivers.

The optional `credential` source on `Client.open` and `openPlace` supplies opaque
bytes for each Hello, including reconnects. A durable device can return the same
bytes each time. A source can renew on every connection over its lifetime. The optional `socket` and
`clock` override the platform drivers. `onPublication` and `client.observe`
read the same ordered stream. A recovered call's Fate arrives there like any
other. `client.observeState` reports each connection state with the latest
peer Close code. The plain build has no diagnostic, timing or recovery
callback. `client/tap.js` is the separate Tap build
([CAP-9](capabilities.md#cap-9-recording-is-outside-the-program)): its `open` returns the same client
with a recorder that holds diagnostics, call timings, a bounded recording,
filtered Observe reads and repro export. A listener that throws never
interrupts delivery. Its error reaches the host as an uncaught error.

For latency tests, import `delayingSocketForTest` from `client/testing.js`. Pass the returned factory as `socket`
to `Client.open` or `openPlace`. It opens the platform WebSocket, or the socket
returned by the optional `createSocket` factory. `sendMs` and `receiveMs` each
default to zero. Set either to a nonnegative integer in milliseconds that
fits a host timer, or to a function that returns one for each outbound byte
array or inbound payload. An optional `clock` supplies the timer functions.
Each delay starts when the wrapper receives the frame. Later frames wait
behind earlier frames in the same direction. A peer close follows any held
inbound messages. An explicit close discards held frames. Call deadlines run
independently of these queues.

Browser storage uses strict IndexedDB transactions and generation-scoped Web
Locks. [Storage records](#storage-records) gives the stores of both drivers. Node storage commits mutations by syncing checksummed WAL frames and
uses exclusive filesystem claims for its leases. It replays complete frames
after the checkpoint and ignores an incomplete tail. Compaction syncs the
new checkpoint, atomically renames it over the WAL, and syncs the directory
before appending more mutations. Memory storage keeps the same mutual exclusion
in the owning process and commits state snapshots atomically with no disk I/O. A
NodeStorage claim identifies the process by PID and birth time (Linux boot ID and
kernel start ticks, or macOS process start time). A permission refusal counts as a
live process. Each contender prepares a directory with a uniquely named owner
marker, then renames it to the lease name. POSIX rename can claim a missing or
empty directory. A nonempty directory protects its owner. Release and crash
recovery unlink only the observed marker. A delayed cleaner cannot remove a
successor's marker. Contenders also remove abandoned preparation directories
whose process identity has expired.
Recovery state stores an installation ID and a fencing generation. Generation
validation and each work send share the installation lock. Missing stream records
fence the generation. A pending request keeps its original Caller.

Close 4403 rejects readiness and outstanding call promises with `ConnectDenied`.
The client retains durable pending calls, keeps the bound credential, and waits
for an explicit reconnect.

Close 4404 says the place's binding returned the reserved anonymous issuer
(RUNNER-SPEC §3 "Caller"). It is not a credential failure, so the client asks
its source for nothing: TypeScript ends as `Incompatible` with code 4404, Swift
and the Rust kernel end as for a malformed close, and the native client returns
`Incompatible(4404)`.

<a id="wire-revision"></a>
Close 4405 `WireRevision` says the Place serves another wire revision than the
client's (RUNNER-SPEC §3 "Frames"). A tab left open across a deploy that changes
the subprotocol gets it on its next upgrade, and only a client generated for the
new revision can connect, so the page must reload. TypeScript ends as
`Incompatible` with code 4405: it arms no backoff, rejects readiness with
`Incompatible`, and opens no socket until an explicit reconnect. Swift and the
Rust kernel end as for a malformed close with last close code 4405, and the native
client returns `Incompatible(4405)`. None asks the credential source.

A client sends Call items within the calls and bytes granted for its connection
epoch. It sends a Window with its demand when the head does not fit. A
WindowRefused for the current head ends that call with its size and the maximum.
An item larger than `socket.max_frame − 12` ends its call the same way before it is
sent, and the connection stays open.
See RUNNER-SPEC §3, “Call credit,” for demand, credit and frame bounds.

A recovered call leases a stream and persists its stream ID, position, argument
bytes and in-flight flag before sending. The client settles a terminal reply and
the next position in one storage write before delivering the result. Adjacent
reply-only Batches can share a write when no observer needs the intermediate
states. The successor uses that next position. A reconnect with the same Caller
resumes unsettled recovered calls at their original positions after Placed.
Each send carries the smaller of the configured deadline and the call's
remaining time. A call that ends `LocallyUnknown` at its own deadline is still
recovered. Its Fate is published later under the call's `intent`.

An unrecovered transaction sends a LocalItem once and uses the connection-local
ID to match its reply. It creates no persisted pending record. The client
reports LocallyUnknown if the reply is lost. A new anonymous Caller likewise
cannot replay a pending call of the old Caller. After a reconnect, subscriptions
use fresh IDs and wait for their new complete images.

A place's binding may give the session an expiry (RUNNER-SPEC §3).
When it is reached, the place closes an established socket with the private
code 4401 `AuthExpired` and answers a private HTTP call with 401. A client that
was offline past its credential's expiry first sees Close 1008 before Welcome
instead. All three are one credential recovery. The client drops the refused
bytes, so no path sends them again, clears every public image at once, enters
the `CredentialNeeded` state, reports a diagnostic and calls the credential
source once. WS and HTTP refusals share the one refresh in flight. The client
reconnects with the fresh bytes. If the source throws, gives no bytes, gives
the bytes just refused, or the place refuses the refreshed credential too, the
client enters `Unbound` with no further refresh. A recovery attempt ends at
Welcome; the next refusal starts a new one. A refresh that settles after
`close()` or fencing is discarded. Durable pending work is replayed only after
Welcome names the same Caller: the client recovers the exact pending identity
and resubscribes with fresh ids and complete images, as on any reconnect. A
different Caller follows the Caller change rules above, and the anonymous
issuer-1 reset to LocallyUnknown is unchanged. Calls queued in memory wait
through `CredentialNeeded`, and so do stored intents.

A watched binding's Caller can be revoked before any expiry (RUNNER-SPEC §3).
The place then closes the socket with the private code 4402 `BindingRevoked`.
This is not a credential recovery, and no client calls the credential source
for it. The TypeScript client drops the revoked bytes, clears every public
image, enters the `BindingRevoked` state, rejects outstanding call promises
and a pending readiness with `BindingRevoked`, and opens no socket until an
explicit `reconnect()`, which asks the source for the next Hello as a first
connection does. Durable pending calls are retained. The native call client
returns `BindingRevoked` from the operation that saw the close and from every
later one: the application opens a new client to bind again. Room membership
returns `BindingRevoked` and reopens only on `rejoin`. Swift ends as for 4403
and reports 4402 through `lastCloseCode`. A probe that the place's bind reader
did not answer closes with 4401 instead, because it says nothing about the
Caller. Every check that finds the revocation before a frame begins sends the
same Close 4402, whichever check sees it first. The one exception is a
revocation found after part of a frame has been written: no Close can follow a
partial frame, so the place ends the transport there and the client sees an
abnormal closure (1006), which it handles as any lost connection. Its next
upgrade's Hello is then refused by the bind itself. HTTP 401 and the SSE `expired` event do not tell a revocation from an
expiry.

The native call client and Room membership use the same refusal-driven renewal.
Treat the credential as opaque. The application supplies a token for each upgrade,
and the Place binds it on the new connection. A client sends it as the upgrade's
`Authorization: Bearer`, so it is a nonempty HTTP field value; the browser SDK sends
the same bytes as a `hirsel.bearer.` subprotocol entry. In Hirsel, pass `Anonymous`,
a `Provider`, or `runner.credential.shared(handle)`. A source issues
`Issued(token, serial)`: `Clear(Bytes)` goes on any route, `Sealed(Secret)` only on a
`Tls` route, and a new token has a new `serial`. A `Provider` closure cannot capture a
`Secret` (LANG-14), so a `Sealed` token comes from `runner.credential.source`, whose
seed holds it. To share one refresh
across sockets, create the handle with `runner.credential.source` and keep its
worker task alive for those sockets.

A native TCP client reads control frames while the application is idle. After
half its idle interval without a frame it probes with a WebSocket Ping. A second
silent interval ends the socket. Calls resume within the original deadline.
A lost reply to a granted call or a dispatched LocalItem gives
`LocallyUnknown`. The caller may already have produced an effect. A recovered
transaction retries its original bytes, stream and position under the same
Caller. If it cannot resolve that position before the deadline, `call` returns
`Unsettled(pending)` and starts the next call on a fresh stream.
`client.settle` asks again with the same bytes. An anonymous Caller gets
`LocallyUnknown`.

The native client opens one session over `client.open(..., route, lanes, ...)`
with 1 to 32 lanes. `client.start(mut c, lane, e, a, deadline_ms, tag)` queues a
call on the selected zero-based lane. Each lane sends one call at a time and
returns its results in start order. Independent lanes can overlap. At most
64 calls await `finished` across all lanes.

Register one channel with `client.notify(mut c, to, note)`, then drain
`client.finished` until `None` after each note. Results carry the tag from
`start`. On connection loss, sent recovered calls end `Unsettled(pending)`
under a bound Caller, or `LocallyUnknown` under an anonymous Caller. Unsent
calls end `Closed`. `finished` never reconnects. `client.reopen` connects again.
See RUNNER-SPEC §3 "Started calls".

A binding that cannot decide answers Close 1013 before Welcome or HTTP 503 at
bind (RUNNER-SPEC §15.6, J2). It is not a credential failure (J5). The client
reconnects with jittered backoff and asks the source for the next Hello. The
source may return the same bytes. An SSE consumer that gets a 503 with no
body before the head re-requests the same way with the same credential.
The client exposes the latest loss's peer Close code through `lastCloseCode`
in TypeScript (also the second `observeState` argument) and Swift, and
`last_close_code` in Hirsel, with no code when none arrived, including an
HTTP-rejected upgrade that the browser reports as WebSocket 1006 without its
HTTP status.

An SSE subscription (http.md B-9) shares the same credential source and the
same refresh in flight. Its final event `expired`, and a 401 on any SSE
request or re-request, are the same credential recovery as Close 4401: the
consumer clears that subscription's image, never re-requests with the refused
bytes, and re-requests with the refreshed ones, under the same one-refresh
rule and the same `Unbound` ends. A stream that ends with no final event
(`lease_end` or a place's stop) is not a credential failure: the consumer
re-requests at once with the credential it holds, without calling the source.
If `expired` was lost, that re-request gets 401, which starts the recovery,
so the consumer never needs the event to stay correct. Every re-request is a
fresh subscription (no `Last-Event-ID`), and the image is replaced from empty
at its completing `batch` event.

A connect hook denial closes a WebSocket with 4403 before Welcome or returns
HTTP 403 with an empty body. The client reports `ConnectDenied` and keeps its
credential. A denied durable request retains its key for an explicit new request.

Call `bindHttp(client, {url}).<op>(args, {signal, onChange, onEnd})` for a
generated Subscribe binding. It returns the same typed image reads as a
decoded WebSocket subscription and a `done` promise. `done` reports
`Ended` with the decoded Outcome, `Refused` with the pre-head HTTP status
and body, `ConnectDenied` for a connect hook denial, or `Aborted` on
cancellation. A 401 or empty 503 recovers as above. It rejects with the client's error
if the shared credential recovery ends in `Unbound`. A Reset or a transport
failure clears the image and resubscribes with jittered backoff. Each active
SSE subscription holds one HTTP/1.1 connection for its current request.

### Offline queue

*Two limits of the built queue: `CallQueueFull` counts the intents this client
holds, its own queues and those it adopted, and a tab adopts the queues of a tab
that is gone when it opens, not while it runs.*

[CLIENT-SPEC §6](CLIENT-SPEC.md#6-pending-and-preview) is the contract. This
section gives its TypeScript surface.

**Submission.** `api.call.modules.<module>.entries.<name>(args, options?)` of a transact entry
writes the intent to storage and then returns its `PendingCall`. It is accepted
in every connection state after `whenOpen()`, with or without a transport, and
it is dispatched when the Place next names its Caller in a Welcome. There is
no option that makes a transact call durable or exempts one. The options are:

| Option | Meaning |
| --- | --- |
| `queue` | A string of 1 through 64 UTF-8 bytes naming the queue. The default is the client's one default queue. The Place decides calls of one queue in submission order. A contiguous recovered prefix can be in flight together. Calls of different queues are independent. Any other value throws `RangeError`. |
| `deadlineMs` | Milliseconds from submission. An intent not dispatched by then ends with the local refusal `Deadline`, and its promise resolves `Refused(Deadline)`. With no `deadlineMs` a transact call has no deadline, and [`client.queue.age_ms`](../operator-settings.md#client-queue-age-ms) bounds its wait. |
| `signal` | Aborting it before dispatch withdraws the intent: the client deletes it from storage and retains nothing. After dispatch it detaches the caller only, and the Fate is still published. |

`ClientError('CallQueueFull')` refuses a call that would pass
[`client.queue.intents_max`](../operator-settings.md#client-queue-intents-max) or
[`client.queue.bytes_max`](../operator-settings.md#client-queue-bytes-max) for
the session's Caller. Retained failures count, so the refusal persists until
the application acknowledges them. A compute, granted, query, room or event
call is never stored. It keeps the in-memory queue, the parallel dispatch and
the [client default deadline](../operator-settings.md#client-call-deadline-ms).

**Outcome.** While the page that submitted an intent lives, its promise
resolves as for any call. After a reload the promise is gone, and the outcome
arrives as a Fate under the same `intent` on `client.observe`. When a Welcome
names another Caller, the promises of the previous Caller's intents reject with
`ClientError('CallerChanged')` and the intents stay stored. An intent whose
Fate is anything but a returned `Ok` stays in storage with its argument bytes
until `await client.acknowledge(intent)`, which rejects with
`ClientError('NotRetained')` for any other intent. `client.pending()` lists
the session Caller's intents in every connection state: each has `intent`,
`queue`, `order`, `entry` and `phase`, and `client.pending('arguments')` adds
the argument bytes. The phase is `Queued`, `Preparing`, `Persisted`, `Sent` or
`Retained` with the outcome.

**Open and Ready.** `client.whenOpen()` resolves when the stored installation,
queues and retained failures are loaded. It never waits for a
connection, and it rejects with `ClientError('StorageUnavailable')` when the
storage driver cannot load them. `client.whenReady()` keeps its meaning, the
first Welcome. Subscriptions and transact calls made between the two are held
and stored.

**Images.** With crash-durable storage, a query subscription whose image was
stored reads `Ready` with that image once storage returns it, and `current()`
is false. `client.observe` reports the restored image as one Batch with
`replaced: true` and no Fates. The first complete of the new instance replaces
it whole and `current()` becomes true. A subscription with no stored image
reads `Pending`, as it does online before its complete. Stored images are
bounded by [`client.images.bytes_max`](../operator-settings.md#client-images-bytes-max)
and belong to the last bound Caller only.

An open client can receive `onQueueCapacity(stream, position, requestBytes, replyBytes)` when the connection cannot fund a pending position. The installation preserves its binding and the client retries placement on reconnect. After a crash, `client.observe` receives any settled Fates awaiting durable delivery receipt in a Gap with their original intent IDs and source versions. A callback interrupted before receipt can run again for the same intent.

When `onRelease(booted, serving)` is supplied, the SDK compares the navigation's `hirsel-release` Server-Timing metric with Welcome. If the metric is unavailable it reads the Place's no-store `/hirsel/status` deployment field. The callback receives the two hexadecimal SHA-256 digests on a mismatch. The host decides whether to reload.

**Other tabs.** Each client owns its queues, so two tabs that name the same
queue do not order their calls against each other. A client that opens the
installation adopts the queues of a tab that is gone, sends their intents in
their stored order and publishes their Fates on its own `observe`.

#### Storage records

Browser storage is IndexedDB database `hirsel`, version 3
(`BROWSER_STORAGE_VERSION`), with three object stores. `state` holds the
installation, the directory and one record per stream. `queue` holds one
record per stored intent, keyed by queue and order. `images` holds one record
per stored image. `RECOVERY_VERSION` is 8. Opening a version 7 installation
raises `StorageVersion(7, 8)` and preserves its intents, WAL and snapshots. The client moves, migrates and deletes no record of
a database of another version, earlier or later: the open rejects with
`StorageVersion`, a `ClientError` whose `found` and `current` are the stored
and the client's version, before any write. `eraseBrowserStorage(name)`
deletes the database with its pending intents and images. Only the host calls
it, as an explicit removal. Each queue has a generation-scoped Web Lock beside the stream locks.
A write that dispatches or settles an intent covers its `queue` record and its
stream's `state` record in one strict transaction. Image writes use relaxed
durability and never share a transaction with an intent.

Node storage writes the same three record kinds as frames of its one WAL, and
a checkpoint holds all three. Memory storage holds them for the life of the
process. A custom storage driver implements all three or the client refuses
it at open with `StorageUnavailable`.

A kept image is an image record with its keep bit set.
Only a crash-durable driver with a code cache keeps one: `new NodeStorage(dir,
{codeBytesMax})` stores them, and Browser and Memory storage answer a pin with
`Unsupported`. Each key has one header, `HSK1`, a SHA-256 of its payload and the
payload: the key, the Caller, a 128-bit pin identity, a generation, the state
(`eligible`, `suspended` or `revoked`), the basis (deployment, history, branch,
version), the release's code references (name, SHA-256, length), the content
digest and length, the progress of each queue the image covers, and the query's
`max_bytes`. A progress entry binds `through` to the proof `(Caller, history,
generation, token, StreamId)`, so a saved prefix answers for no other queue.
Content and code are immutable files named by SHA-256, and code lives in a cache
of its own bound. The content, `HKC1` and its tagged payload, holds the image's
rows and each slot's cover, `Opaque` or `Covered(spans, tail)`: sorted, disjoint,
non-touching half-open key spans, with null as an infinity, and an optional log
tail. The cover is hashed with the rows, so two windows over the same rows are
different images, and a pin refuses (`Cover`) rows of a slot it gives no cover. A pin stages its code and content outside the installation
lease, then, holding the installation lease and the `kept` lease, rechecks the
Caller, the generation and every revocation since it began, evicts the oldest
ordinary snapshots for room, and swaps the header only if it still holds the
bytes it read. A refresh keeps the pin identity and, for unchanged content,
rewrites only the header; an unpin removes only the pin its token names.
Ordinary snapshots are admitted within `imagesBytes` less the kept bytes, and
never replace a kept record. A header of any other format is refused by every
operation and left as it is.

A Reset suspends the Caller's kept images, durably, before its Gap is
published; only a refresh from a new Complete makes one eligible again. A new
Caller, `Unbound` and `BindingRevoked` turn every header into a tombstone with
no content before any reopen, and no pin staged before them commits. Reopening
offline (`kept.open`) needs the device policy `allow` for that Caller (the
default is locked), the same release, every code artifact and the content
present with matching digests, and the installation bound to that Caller;
nothing is written. A reopen returns the rows, the cover and each saved
progress entry. `lookup(image, slot, key)` answers `Known(row)` for a saved row,
`Known(None)` for a missing key inside a covered span, and `NeedsData`
otherwise. An entry is `Through(p)` only while the installation runs the queue
its proof names, with the same generation, history and token; otherwise it is
`Unattested` until a refresh from a new Complete. An image with an unattested
entry, or with a saved prefix behind a settled cursor, reopens as historical. `kept.remove(caller)` deletes a Caller's
records strictly.

#### Adapters

`openPlace` in `@hirsel/react` and `@hirsel/svelte` awaits `whenOpen()`, so a
page renders from stored images and accepts transact calls with no connection.
Both take the preview registry of [L3 reconciliation](#l3-reconciliation) and
no other projection option. `useOutbox()` in React and the `outbox` rune in
Svelte give `{pending, failed, unknown, acknowledge}`, each list in submission
order: `pending` lists the unsettled intents with their phases, `failed` lists
the retained intents with their outcomes and decoded arguments, `unknown` lists
the retained `LocallyUnknown` intents, which may or may not have applied, and
`acknowledge(intent)` calls the client's. `settle` gives `InDoubt` and
`LocallyUnknown` their own `{ok: false, unknown}` result, apart from a failure.
Each Place gets its own storage database, named from its URL, so two Places on
one page never share a queue or an image; Svelte's `placeContext(name)` gives
each Place its own context key.

## Calling an entry from the terminal

`hirsel call [SERVER] --url URL [options] [--list | -- ENTRY [--FLAG VALUE...]]`
lists a running Place's entries, calls one of them or reads a query. SERVER is
the optional built executable the Place runs. Without ENTRY, or with `-- --help`, the
command prints every entry with its kind, flags and result type. `-- ENTRY
--help` also prints the entry's named types.

`--list` prints the same listing without opening a client session. ENTRY is the
canonical export key in `MODULE/NAME` form (section 4): `main/fn`, `a.b/fn`, or
`a%2Eb/fn` for a literal dot. There is no bare-name or dotted alias. The listing
prints each key in Describe order, and selection parses that same spelling.

**Transport.** The call opens a client session on the server's ingress. The
Rust client kernel and its frame driver run the session, the same kernel
`hirsel sdk rust-remote` publishes. `hirsel mcp` uses the same session.
`--credential-env VAR` reads the hex-encoded application credential from
VAR and sends it as the upgrade's `Authorization: Bearer`, so the decoded bytes must
be a nonempty HTTP field value. If omitted, the upgrade carries no credential.
It mints a fresh stream ID from the keyed time in Welcome and a random nonce,
sends one Call at position zero (with `--each`, one at each line's position), and
reads Batch and Reset frames until the matching Done arrives. The Place applies its normal credential binding.
The upgrade offers `hirsel.15` and `hirsel`
and checks `Sec-WebSocket-Accept` and the selected subprotocol; a selected `hirsel`
is followed by Close 4405, which ends the command as a malformed close does. The CLI sends
one call within the window advertised by Welcome. [`cli.call_timeout_ms`](../launch-settings.md#cli-call-timeout-ms) bounds the
connection and supplies the Call's `deadline_ms`. A session that
ends after the Call was sent reports `LocallyUnknown`. The command sends once
and prints the received outcome, including HistoryUnavailable or Overloaded.
With `--stream`, it uses the supplied ID as-is: the kernel takes it as a named
stream, sends on it whatever its age, and leaves HistoryUnavailable to the
Place. The 32 hexadecimal digits
encode the 64-bit birth stamp followed by the 64-bit nonce in most-significant
digit first order. Repeat the command with the same Caller, ID and arguments
to recover a retained outcome. A `wss://` URL uses TLS and fetches the Place
manifest over HTTPS.

**One call per line (`--each`).** `--each FILE` with `--stream ID` calls a
recovered transact entry once per line of FILE, a JSONL file. No flags follow
ENTRY. Each line is a JSON object whose members are the entry's flags, decoded
exactly as the flags of a single call: a string member is the flag's text as
typed, and any other member is its JSON text, so `{"n": 7, "label": "x"}`
gives flag `n` the text 7 and flag `label` the text x. Every line is checked
before anything is sent, and a bad line refuses the run with its line number.
Line i (counting from zero) is position i on the stream (STORE-SPEC §1.8). The
whole file runs on one session.

- The run first asks the kernel for the stream's latest completed position q
  (CLIENT-SPEC §4 "Latest position"). An empty stream starts at line 0.
  Otherwise the kernel's named stream starts at q: the run resends line q at
  position q, prints it as already ran with its stored reply, and continues at
  line q + 1. A stream past the file's last line is refused.
- `RequestMismatch` on that resend refuses the whole run and applies nothing:
  line q changed after it ran on this stream; use a new `--stream`. Only the
  latest position keeps a request digest, so lines before q are not compared.
- The run stops at the first entry `Error` (or stored `Failed`) at line k and
  exits 1. Positions 0 through k are spent. Rerunning the file reports line k
  as already ran, failed, and resumes at line k + 1. To retry line k, run it on
  a new stream.
- Any other outcome (a refusal, `Abandoned`, `LocallyUnknown`) stops the run
  with exit 1. Rerunning the file resumes from the stream's latest position.
- Idempotency lasts while Store retains the stream. A stream that retention
  removed reads as empty, and a rerun then starts again at line 0.

Each call is printed as `line N: OUTCOME`, N counting from one. The JSONL file
is a convenience for calling an entry, not a platform format: it carries no
reserved tables, schema numbers or index state. Seeding goes through the
entry's own code, and Hirsel has no `store import` verb.

**Schemas.** With SERVER, the CLI builds the SDK manifest from its Describe.
The Describe registration allowance must match the serving Place. Without
SERVER, the CLI fetches the v2 manifest published alongside the WebSocket
ingress at the HTTP path with `/manifest.json` appended. A serving Place's
Front answers `GET` and `HEAD /hirsel/manifest.json` with the manifest of its
activated release: what `hirsel sdk json` writes for that source, with the
serving image's `launch` fields. Before the Store is activated it answers 503. `hirsel dev` serves the same path from
the active generation's Describe. The Frame codec
is the same one the SDK uses, from the checked-in Runner frame schema. Before sending a Call, the CLI
checks two things:

- If Welcome names a launch digest, the digest, target and `n_place` must equal
  the Describe's. Otherwise the CLI refuses and sends nothing more.
- The Hello want carries the Describe's identity and fingerprints, and the
  server answers Placed per want. Gone means the server does not serve that
  identity with those fingerprints, and the CLI refuses without sending the
  Call. So does Resolve, which the CLI does not support.

**Queries.** After placement, a query sends Subscribe and exits after a complete
image. `--follow` keeps the subscription open. The initial image and each later
change print a `Cut` with the Batch `version`, the `complete` flag and the
`rows`. A complete Cut replaces the image, including on repair. A non-complete
Cut applies changes to the preceding image. Each row has a slot name in
`slot`, the hex key without its collection prefix in `key`, and `value` as
`Some` of the decoded row or `None` for a deletion. The Cut's query `value`
is omitted when the delta carries no value change.

A `Reset` invalidates the image. Its `version` is the session's version when
the client reads the reset. The client subscribes
again and waits for a complete replacement. A query that ends prints its
terminal Fate and exits 1. The call timeout bounds the initial image and any
Reset repair. An established follow subscription can idle. Stopping the
command closes the session.

**Arguments.** Every flag is typed against the argument schema before the Frame
probe or any connection runs:

- If the argument type is a record, pass `-- ENTRY --NAME VALUE ...`, with
  one flag for each non-unit field.
- Otherwise pass the whole argument as `-- ENTRY --arg VALUE`.
- A unit argument takes no flags.

Unknown, repeated and missing flags are refused, and so is a value that does not
fit its type. A refusal names the flag and the expected type.

Primitive values are plain text:

- bool is `true` or `false`.
- Integers are decimal, with `-` only for signed types, and must fit their width
  exactly.
- f32 and f64 are a finite decimal, `NaN`, `inf` or `-inf`.
- char is one Unicode scalar.
- String is the raw text.
- Bytes is hex with an even number of digits.

A `via` type takes its representation's form. Every other value is JSON in the
one mapping below. The same mapping prints outcomes.

**The JSON mapping.** Each `std.codec` value type has exactly one JSON form:

- unit is `null`.
- bool is a JSON boolean.
- Every integer type is an exact JSON integer, including u64 and i64 values
  beyond 2^53. A fraction, an exponent or an out-of-range value is refused.
- f32 and f64 are JSON numbers, or the strings `"NaN"`, `"inf"` and `"-inf"`.
- char and String are JSON strings.
- Bytes (List[u8]) is a hex string.
- Other lists are arrays.
- Map[K, V] is an array of `[key, value]` pairs; duplicate keys are refused.
- Tuples are arrays of their exact arity.
- Records are objects with exactly their live field names. Key order carries no
  meaning, and output keys are sorted.
- Variants, Option and Result use the tagged form of section 4: `{"tag": N}`,
  `{"tag": N, "value": V}` or `{"tag": N, "values": [V0, V1, ...]}`.

**Output.** The CLI prints the Outcome as one JSON line on stdout, in the same
mapping. For Returned, the payload is decoded with the entry's result schema,
for example `{"tag":"Returned","value":{"tag":"Ok","value":4}}`. Other outcomes
print as the Frame codec decodes them, for example
`{"tag":"Failed","value":{"tag":"Raised","value":1}}`. The exit status is 0 for
Returned and 1 for any other Fate. A call Fate from Batch or Reset carries
`deliveryVersion` from that frame. If the reply is lost, the client prints
`{"tag":"LocallyUnknown","reason":"..."}` with no delivery version.
The command never retries `InDoubt` or `LocallyUnknown`. Errors before sending
exit 2 with a message on stderr.

## Compute call ABI v2

An import-free compute module has a fixed memory32 and six standard function exports.
A module with a [directional grant open](#browser-packet-grants) also exports a
private SDK staging function.
Its feature floor is WebAssembly 1.0 with sign extension, bulk memory,
non-trapping float-to-int conversion and fixed-width SIMD (`simd128`), and it
uses no other proposal, so a host that runs it supports `simd128`.
Offsets and lengths are unsigned. The ABI reserves offset zero and uses little-endian records.
One instance holds at most one **state**: a value of the artifact's
[state type](cli.md#compute-export-roles) that stays in linear memory between
calls. An instance that holds a state is a **machine**.

| Export | Type | Operation |
| --- | --- | --- |
| `memory` | memory32 | Fixed linear memory for this instance. |
| `hc_control` | `() -> i32` | Returns the stable offset of the 40-byte control record. |
| `hc_begin` | `(i32, i32, i64, i64, i64, i64) -> i32` | Takes entry ID, input length, guest byte budget, step budget and two seed words. It reserves the input span at rest. Transport staging uses physical memory and does not debit the guest byte budget. |
| `hc_run` | `() -> i32` | Uses the staged frame under the root budgets and publishes the result span on success. |
| `hc_detail` | `(i32) -> i32` | Projects a retained diagnostic by zero-based index. The primary cause comes first. |
| `hc_release` | `() -> i32` | Ends the staged, returned or ordinarily failed invocation. It frees the input span, the result span and the diagnostics, and keeps the state. This operation allocates nothing and uses no guest steps. |
| `hc_close` | `() -> i32` | Discards the state of a held instance and returns the instance to idle. It runs no guest code, so no finalizer of a value in the state runs. It allocates nothing and uses no guest steps. |

The control record holds ten u32 words in order. They are version (2), phase,
input offset and length, result offset and length, detail kind and site, and the
low and high halves of **held bytes**.
The guest keeps its span lengths and state separately from those bytes.
Input is available only in the staged phase. Successful results and diagnostic
projections use the result fields and expire at release. A failed call has no
result span until a successful detail query. The raw caller owns the instance
and can invalidate it by writing outside the staged span.

Held bytes are the charges ([MEM-24](budgets.md#mem-24-logical-charges),
[MEM-28](budgets.md#mem-28-charges-are-an-upper-bound)) of the blocks the state
owns. The words are written when an instance comes to rest. They are zero in the
idle and retired phases, and between a begin and its release they keep the value
of the rest the call began from. No allocator constant, alignment, block header
or free-list layout enters them.

| Status | Value | Phase |
| --- | --- | --- |
| OK | 0 | Staged after begin, returned after run, at rest after release or close, or failed after detail. |
| Bad frame | 1 | Failed. |
| Guest failure | 2 | Failed. |
| Run stop | 3 | Retired. |
| Bad state or argument | 4 | The instance keeps its phase. |
| Wire size limit | 5 | At rest for input refusal, failed for output refusal. |
| End of details | 6 | Failed, with the detail span cleared. |
| Incomplete import | 7 | Failed. A directional grant open tried to publish a state before importing both inputs. |

Phase codes are idle 0, staged 1, returned 2, failed 3, retired 4 and held 5.
An instance is **at rest** when it is idle or held: idle holds no state, and
held holds one. Retired instances refuse every export except `hc_control` with
status 4. A run stop publishes its kind in the
control record even when the guest heap has no room. Site zero means no source
site. A detail projection holds `kind:u32, site:u32, a:u64, b:u64,
messageOffset:u32, messageBytes:u32` in that order. Unused words are zero.

| Kind | Code | Payload |
| --- | --- | --- |
| Overflow, Bounds, Division, Unwrap | 1, 2, 3, 4 | Site. |
| Fail | 5 | Site and message span. |
| Cancelled | 6 | Site. |
| Capacity | 7 | Site, requested bytes in a and available bytes in b. |
| OutOfTime | 8 | Site and owning step budget in a. |
| Stack | 9 | Site. |
| Truncated, Invalid, Utf8, Duplicate, Trailing, Schema, Value | 16 through 22 | SEM-10 byte offset in a. |
| CountOverflow | 23 | Unrepresentable count in a. |
| HostMemory | 32 | Run stop in the control record. |
| Null | 33 | Run stop in the control record. |

### Transitions

Each entry has a [role](cli.md#compute-export-roles): call, open, step or view.
`hc_begin` checks the role against the phase at rest, and the role and the
call's outcome decide the phase its release reaches. In this table, *failed*
is a run that ends in the failed phase (status 1, 2 or an output refusal with
status 5), and *returned* is a run that ends in the returned phase.

| At rest | Call | Outcome | After release |
| --- | --- | --- | --- |
| idle | call entry | returned or failed | idle |
| idle | open entry | returned with a state | held |
| idle | open entry | failed, or returned the `Error` of a `Result[S, E]` | idle |
| idle | step or view entry | `hc_begin` answers status 4 | idle |
| held | call entry | returned or failed | held |
| held | view entry | returned or failed | held |
| held | step entry | returned, a returned `Error` value included | held |
| held | step entry | failed | retired |
| held | open entry | `hc_begin` answers status 4 | held |
| held | `hc_close` | OK | idle |
| idle or held | any entry | run stop (status 3) | retired, with no release |

`hc_close` answers status 4 in every phase except held. An artifact with no
state type never leaves the idle, staged, returned, failed and retired phases,
and its `hc_close` always answers status 4.

**Stateless compute is a full surface of this ABI.** An artifact with no
state type, and a call entry of an artifact that has one, are ordinary uses
of it. A stateless artifact differs from a machine artifact in three things
only: each descriptor entry carries the role `call`, the module exports an
`hc_close` that answers status 4, and the two held-bytes words of its control
record are always zero. Its calls take the same exports, statuses, phases and
budgets as a machine's, and nothing else is added to them. A release that
reaches idle leaves no live block, so an implementation may reclaim the whole
heap in one operation there and need not free a call's blocks one by one. A
call entry never reads or writes a state: on a held machine it returns the
bytes it returns on an idle instance.

- **A failed step retires the machine.** The step failed while it held the
  state through a `mut` parameter, so the state can be torn, and no later call
  may observe it. Its diagnostics stay readable through `hc_detail` until the
  release. A step that returns an `Error` value is an ordinary return: the
  state stays held with whatever the step wrote. A caller recovers from a
  retire by opening a fresh instance from its last snapshot and repeating the
  step frames it sent since.
- **A failed view keeps the machine,** because a view's state parameter cannot
  be written through ([OWN-7](ownership.md#own-7-parameter-modes)). The rule
  rests on failure cleanup returning every transient block, which is law
  [M3](#machine-laws). If an implementation cannot meet M3, the rule becomes:
  any failure on a held machine retires it.
- **An open that does not return a state leaves nothing behind.** Every block
  it made is freed by the release, and held bytes are zero.
- **Bytes.** The byte budget of `hc_begin` is the ceiling on charged bytes
  during the call, the held state included. The root limit's room for the call
  is the budget less held bytes. If held bytes exceed the budget, `hc_begin`
  answers status 4 and the machine stays held. The physical ceiling is
  `compute.memory_pages`, which never grows. The step budget is per call.
- **Map key.** An open reads the two seed words, and the state keeps them for
  its life, because a retained `Map` must be probed with the key it was built
  with. A begin on a held machine supplies zero for both words. Any other
  value answers status 4. A call entry on an idle instance reads its own seed
  words, and on a held machine it uses the state's. The key is engine state
  and affects neither a result nor byte or step accounting.
- **Borrowed views are scoped.** A result is copied out of the instance,
  except in a [scoped call](#scoped-calls), which lends its byte fields as
  views into linear memory for the length of one synchronous callback and
  revokes them before the call returns. No span the ABI publishes outlives its
  release, and none points into the state.
- **Fragmentation.** The heap of a long-lived machine can fragment until an
  allocation the byte budget admits finds no block, which is the HostMemory
  run stop and retires the machine. Opening a fresh instance from a snapshot
  compacts the state. The runtime moves no live block.
- **Snapshots.** The ABI persists no memory image. A snapshot is a view that
  returns bytes, and a restore is an open that takes them. Both are ordinary
  exports, so a snapshot depends on the author's encoding and never on the
  allocator's layout or the artifact's digest.

### Machine laws

The laws below hold for every compute artifact. A trace may consist of call
entries only, on an artifact with or without a state type, so one artifact
can be exercised and measured both through its machine and through its call
entries. Their cases live in
the `matrix` and `abi` selectors of the `wasm_compute` example of
`crates/hirsel-core-driver`. A *twin* is a second instance of the same module
opened by a restore from a snapshot of the machine under test.

| Law | Statement | Bug it catches | Oracle |
| --- | --- | --- | --- |
| **M1** `trace_parity` | One opening frame followed by a list of step, view and call frames gives the same outcome and result bytes for every frame on the host native target and on Wasm32, and on Wasm32 under two distinct map keys. The same holds for a trace of call frames with no opening frame, run on one idle instance. A call frame gives the same bytes on a held machine as on an idle instance. | A step whose effect differs between targets or depends on the map key, and a call entry that depends on an earlier call or on the state. | The native run, through the [trace form](cli.md#checking-compute-parity) of the parity command. |
| **M2** `no_leak` | After a returned view or call entry, held bytes equal their value before the call, which is zero on an idle instance. After a returned step, held bytes equal the twin's at each capacity point, and the hand-derived value elsewhere. | A trampoline that fails to drop a decoded argument or an encoded result. | The value at the previous rest, and the twin. |
| **M3** `failed_view_is_clean` | After a failed view, held bytes equal their value before the view, and the next view's result bytes equal those of a twin that never ran the failed view. The law covers each failure kind a view can end in: a guest failure with cleanup causes, `Capacity`, `OutOfTime`, a bad frame and an output wire refusal. | Failure cleanup that leaves a transient block or a torn state. | The twin. |
| **M4** `failed_step_retires` | After a failed step and its release, the phase is retired and `hc_begin`, `hc_run`, `hc_detail`, `hc_release` and `hc_close` each answer status 4. | A torn state observed by a later call. | The transition table. |
| **M5** `restore_replays` | For a snapshot view and a restore open of one artifact, a twin followed by a list of steps gives the same view bytes as the original machine followed by the same steps. | A snapshot that loses state the steps depend on. | The machine that was never snapshotted. |

M4 is driven through the raw exports by `abi.mjs`. M5 runs on the document
machine in `docs.hirsel`.

**The tolerance of M2 is zero.** Held bytes are charges, and no allocator
rounding enters a charge, so every comparison in M2 and M3 is equality of two
u64 values. Two equal states can still hold different bytes, for one reason: a
collection keeps the capacity its history gave it, and nothing shrinks storage
(MEM-24). The twin comparison of M2 is therefore made only at **capacity
points**: rests at which every collection in the state has the capacity its
restore gives it. Each M2 case names its capacity points. Between them, a case
checks a returned step against a hand-derived value: held bytes after the step
equal held bytes before it plus the MEM-24 charge of the storage the step
added, less that of the storage it freed.

## Freestanding compute bindings

`hirsel sdk ts DIR --target wasm32-unknown-unknown --entry DEFINITION --output OUT`
writes ES modules and `compute.wasm`. The default output is `sdk/compute/`.
The build and SDK commands use the same checked exports, including the package's
`compute_exports` when no `--entry` options are given, state type, codecs, fixed
memory profile, optimization goal and linker inputs. Both default to speed.
Pass `--opt-goal size` to generate the companion for the size-optimized module. The generator publishes the directory after
all files have been produced. The directory contains `compute.wasm`, `index.js`,
`codec.js`, `index.d.ts`, `codec.d.ts` and `modules.json`. A package
with a directional grant open also includes `packet.js`. For freestanding Wasm
exports, `--package NAME` also emits `package.json` with the package name and ES
module exports. The compiler generates the entry-specific companion from the
module descriptor and uses the shared SEM-10 JavaScript codec.
TypeScript signatures label arguments with their source names in call order.
Names reserved by TypeScript or the generated `limits` argument gain a `$`
prefix. Unnamed arguments use `$arg` followed by their zero-based position.

`load(source)` accepts a byte array, array buffer or successful Response and
returns a promise for one binding. A Response is compiled with
`WebAssembly.compileStreaming`, so it must be served as `application/wasm`;
bytes are compiled with `WebAssembly.compile`. It verifies the complete
module's SHA-256 digest and the canonical JSON descriptor digest before
instantiation. The
`hirsel.compute.v2` custom section maps each dense entry ID to its path, code
revision, role, parameter and result schemas, SEM-10 storage and schema fingerprints.
It records the physical profile and wire and traversal limits. The
`definitions` array stores qualified definition paths. A nonzero diagnostic
site ID indexes `sites` starting at one. Each site gives the zero-based
definition index and its source byte offset. The descriptor's `state` field
holds the qualified path of the artifact's state type, or `null` for an
artifact with none. Each entry's `role` is `call`, `open`, `step` or `view`
([export roles](cli.md#compute-export-roles)). The state never crosses the
boundary. A step's or view's `parameters` leave out its state parameter. An
open's `result` puts `()` where its signature has the state type: an open that
returns `S` returns the empty frame, and one that returns `Result[S, E]`
returns the SEM-10 encoding of a `Result[(), E]`.
A directional grant open has `packetGrants: true`. Its `parameters` omit the two
host-supplied secrets.

`load` checks the exact
[compute call ABI v2](#compute-call-abi-v2) exports for the descriptor. It refuses a module with an import and a
module with no `hirsel.compute.v2` section or more than one. An artifact of
any other compute ABI is refused in the same way, with no conversion.

An artifact that reaches Map hashing
sets `mapKey`. Before each call entry of that artifact, and before each open,
the binding obtains a fresh 128-bit key from Web Crypto and supplies it to
`hc_begin`. A step or view supplies zero and runs under its machine's key. The key is
engine state and affects neither the result nor the language's byte or step
accounting. An embedder can pass its own Web Crypto provider to
`load(source, {crypto})`.

`binding.call.modules.<module>.entries.<name>(...arguments, {bytes, steps})` accepts unsigned
64-bit budgets as bigint. It takes a bounded snapshot of the arguments and
writes their SEM-10 representation into the staged span. An encoded call,
`binding.rawInto.modules.<module>.entries.<name>(dest, encodedTuple, {bytes, steps})`, takes
the complete encoded argument tuple and a caller-owned destination byte array.
The guest decodes every argument, rejects trailing input, calls the selected
function, measures the result and encodes it within the output cap. Nominal
conversions participate in decode. A successful typed call returns owned bytes
for each byte field. A successful encoded call writes the encoded result to the
start of `dest` with one bulk copy and returns its byte length as a number. It leaves the rest of
`dest` alone. Any other outcome is returned as the object described below. A
`dest` shorter than the result is refused with
`{tag: 'Refused', error: {kind: 'Destination', required}}`. In that case `dest`
is unchanged, and `required` gives the result length. The tuple and `dest` may
share a buffer. The binding builds its control row, memory view and per-entry
functions once per instance. After warm-up, an encoded call that returns allocates nothing
on the JavaScript heap. The exception is a call entry or open of an artifact that sets `mapKey`: its
fresh key reaches `hc_begin` as two 64-bit bigints. Reentry on a live call is
refused.
Run [`hirsel compute parity`](cli.md#checking-compute-parity) to compare
these encoded calls on the host native target and Wasm32.

### Scoped calls

Each typed call, step and view also has a scoped form,
`<entry>.scoped(...arguments, {bytes, steps}, use)`. It runs the same call,
passes the outcome to `use` and returns what `use` returned. Every outcome
reaches `use`, not only `Returned`. Each byte field of a returned value is a
`Uint8Array` view into the instance's linear memory, not a copy. The binding
calls `use` before the release, while the call is still live. A compute call on
the same binding or machine from inside `use` is refused as reentry.

When `use` returns or throws, the binding releases the call, then calls
`memory.grow(0)` on the instance and rebuilds its own views. `grow(0)` detaches
the old buffer, so a view that `use` kept or passed on has length zero and
reads nothing. Its buffer can no longer be copied. The revocation is part of
the call and does not depend on the caller. `use` must be synchronous: if it
returns a promise or another thenable, the scoped call throws a `TypeError`
after the revocation. A consumer that copies before it returns, such as
`device.queue.writeBuffer(buffer, 0, view)`, can use a view directly.

Revocation bounds how long a borrow lasts, not what it can reach. During `use`,
`view.buffer` is the instance's whole linear memory, and JavaScript has no
read-only view, so it is writable. A host that writes through it breaks the
[machine laws](#machine-laws) for that instance. An error that `use` throws
reaches the caller unchanged, even an `EngineFault` from another binding, and
retires nothing. The copying form stays the default, and it is unchanged. The
`index.d.ts` type of each typed member is `Entry<A, O>`. It is callable as
before and declares `scoped<R>(...args: [...A, use: (outcome: O) => R]): R`.

The outcome tags are `Returned`, `Failed`, `Refused` and `Stopped`. Details
preserve the primary cause and its cleanup causes in order. Ordinary release
clears the invocation even when a caller conversion throws. A run stop,
HostMemory or Null, retires the instance. A trap or invalid ABI projection raises `EngineFault` and retires
the instance. `index.js` exports the `EngineFault` class and `index.d.ts`
declares it, so a caller can test `error instanceof EngineFault`. It extends
`Error`. Its `name` and `code` are both `'EngineFault'`, and its `cause` holds
the trap or the inner `EngineFault` that the retirement wraps. `binding.call` and `binding.rawInto` hold call entries only and
run on an instance the binding owns. A retire starts a fresh instance in the
background, and the next call on that binding uses it. These two members are the whole binding of
an artifact with no state type, and they behave the same in an artifact that
has one: a call entry creates no machine, and its instance is never held.

### Machines

`binding.open` holds the open entries of an artifact with a state type.
`binding.open.modules.<module>.entries.<name>(...arguments, {bytes, steps})` instantiates the
compiled module, runs the open on that instance and returns an outcome. An
open that returns `S` gives `Outcome<Machine>`, and one that returns
`Result[S, E]` gives `Outcome<Result<Machine, E>>`. An open has no encoded
form. Each machine has its own instance and its own fixed memory. An open that
does not produce a machine leaves its instance idle, and the binding may use
that instance for a later open.

`load` instantiates with `WebAssembly.instantiate` only, never synchronously.
It makes the instance for call entries and, in an artifact with a state type,
an idle instance for the first open. When an open takes the idle instance, the
binding starts the next one in the background. A call or open that runs before
its background instance is ready makes one synchronously. Chrome refuses that
on the main thread for a module over 8 MB. The binding then throws an `Error`,
not an `EngineFault`, whose message says the instance is not ready yet and whose
`cause` is the engine's `RangeError`. Nothing ran and no instance is retired, so
the same call succeeds on a later task once the background instance is ready.

```ts
import {load} from './index.js';
const compute = await load(fetch('/compute.wasm'));          // compiles once

const opened = compute.open.modules.doc.entries.restore(image, limits);      // Outcome<Result<Machine, Corrupt>>
const doc = opened.value.value;

const receipt = doc.step.modules.doc.entries.apply(edit, limits);            // Outcome<Result<Receipt, Refusal>>
const win     = doc.view.modules.doc.entries.window({from: 0n, to: 4096n}, limits);
const n       = doc.rawInto.view.modules.doc.entries.snapshot(dest, frame, limits);
doc.held;
doc.retired;
doc.close();

compute.call.modules.doc.entries.digest(bytes, limits);
```

| Member | Meaning |
| --- | --- |
| `machine.step.modules.<module>.entries.<name>(...arguments, limits)` | Runs a step. The arguments are the export's parameters after the state. |
| `machine.view.modules.<module>.entries.<name>(...arguments, limits)` | Runs a view, with the same argument rule. |
| `machine.step.modules.<module>.entries.<name>.scoped(...arguments, limits, use)` and `machine.view.modules.<module>.entries.<name>.scoped(...arguments, limits, use)` | The [scoped](#scoped-calls) forms. |
| `machine.rawInto.step.modules.<module>.entries.<name>(dest, encodedTuple, limits)` and `machine.rawInto.view.modules.<module>.entries.<name>(dest, encodedTuple, limits)` | The encoded forms. They follow the rules of `binding.rawInto`, and the tuple leaves out the state. |
| `machine.held` | Held bytes as a bigint, read from the control record at rest. `0n` once the machine is closed or retired. |
| `machine.retired` | `true` once a step has failed, a run stop has ended a call or an `EngineFault` was raised. It never returns to `false`. |
| `machine.close()` | Calls `hc_close` on a held machine and returns nothing. On a closed or retired machine it does nothing. The binding may use a closed machine's instance for a later open. |

A machine is synchronous and single-threaded, and refuses reentry on a live
call as a binding does. `step`, `view` and `rawInto` on a retired or closed
machine throw. The outcome of the failed step that retired a machine is the
ordinary `Failed` or `Refused` object, with its causes.

A `Destination` refusal of an encoded step arrives after the step returned.
The state holds what the step wrote, and the result is released.

A step or view whose byte budget is below the machine's held bytes is
refused with `{tag: 'Refused', error: {kind: 'Held', required}}`, where
`required` is the held bytes as a bigint. The machine stays held and nothing
ran.

Nothing has to be freed. A machine that becomes unreachable is collected with
its instance and memory, and `close()` only makes that release prompt. The
binding keeps no table of machines and registers no finalizer.

A machine keeps no borrowed view of guest memory: a typed result owns its
bytes, and an encoded result is copied into `dest`.

### Browser packet grants

The trusted host calls `binding.reservePacketSeat(carrierSignal, mint)` to
reserve one Wasm instance for one carrier generation. It supplies a fresh
`AbortSignal` for each carrier generation and aborts it when that generation
ends. The SDK draws a 32-byte recipient seed and calls
`mint(seed, signal)`. The host sends this seed to its trusted issuer over
the authenticated mint channel. The mint callback verifies the session,
endpoint role and scope, and returns a grant with the lowercase SHA-256 hex
of the recipient seed, exclusive expiry in Unix milliseconds, an optional
revocation signal, and an `unwrap(seed, signal)` callback. The unwrap callback
authenticates the envelope and returns distinct, owned 32-byte `send` and
`receive` traffic inputs. The issuer creates fresh inputs for each reservation.
Keep the seed and inputs out of logs, URLs, persisted
state and the codec frame. The SDK erases its seed and the returned arrays.

`seat.open.modules.<module>.entries.<name>(...arguments, limits)` claims the
reservation before invoking `unwrap`. It returns a promise for the open outcome
and exposes a machine only after both directional imports succeed. A competing
claim returns `Spent`. Binding mismatches return `WrongBinding`. Expired,
revoked and invalid grants return `Expired`, `Revoked` and `InvalidGrant`.
The runtime reports `IncompleteImport` if a guest tries to return a machine
after importing fewer than two inputs. A spent reservation requires a fresh
mint even when the open failed. `seat.close()`, carrier abort, or grant
revocation prevents a pending claim from installing a state and closes any
machine the seat holds. The SDK discards late traffic inputs.
