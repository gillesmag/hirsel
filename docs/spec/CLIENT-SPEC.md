# Hirsel client kernel

The client kernel is the part of a Hirsel client that turns Runner's `hirsel.16` frames into ordered, validated updates for an application. This document states what every implementation of it must do, in any language. Each requirement names the party that carries it.

The kernel remembers the position of its last admitted Batch or Reset and sends it in the next Hello. The position uses the Store ID and branch from Welcome and the frame’s version. A Reset or RefusedOpen(Behind) before Welcome ends the open and preserves the previous bookmark.

Generated Place code depends on exactly one version of the kernel source in each language. This holds when two bindings share an app and when the app vendors the package byte for byte. A Place binding supplies entry identities, fingerprints, domain codecs and slot order from Describe. Domain types and ordinary HTTP functions work without a session. A remote consumer needs no Rust, Wasm or FFI artifact. Only an embedded Place requires a linked native runtime.

## Terms

| Term | Meaning |
|---|---|
| port | One language's implementation of the kernel. |
| SDK | The generator. It emits a Place binding and the codecs for the step vocabulary and Runner's Frame. |
| Core | The build product that holds `step` and those codecs. It imports no socket, storage driver, Tap or compute implementation. |
| Live | The build product that holds the transport driver. Runner's Room frame of the same name is always written "`Live` frame". |
| Durable | The build product that holds the storage drivers for crash-durable recovery. |
| Tap | The build product that wraps `step` to record its inputs and effects. A build that does not import Tap contains none of it. |
| host | The application code that calls `step`: it submits commands and pulls. |
| driver | Code that performs one kind of effect (transport, clock, credential or storage) and returns its completion. |
| attempt | One transport connection, named by the operation ID of the `Connect` effect that opened it. |
| epoch | Runner's credit epoch, carried in `Welcome`, `Window`, `Credit` and `WindowRefused`. It never names an attempt. |
| handle | The u32 the host chooses in `HostCommand.Subscribe`. It names a subscription for as long as the host keeps it. |
| wire subscription ID | The u32 the step sends in a `Subscribe` frame. Runner requires each to be higher than the last on a connection. |
| instance | One handle bound to one wire subscription ID. Runner numbers content by instance (RUNNER-SPEC §3 "Subscription instances"). |
| unit | One whole `Batch`, `Gap`, `Ended`, `Room` or `Latest` publication. |
| head | The oldest unit the host has not pulled. |
| tick | One `Pull` command and the budget it carries. |
| page | A pulled unit and its ID. The host holds it until it releases that ID. |
| intent | One submitted call. Its identity survives the recovery scope in which the host submitted it. |
| stored intent | An intent of a `transact` entry. The storage driver holds it from submission until it succeeds or the host acknowledges its failure (§6). |
| queue | An ordered list of stored intents of one Caller with one owner. The owner may dispatch a contiguous prefix of recovered intents. An unrecovered intent waits for its predecessors to reach the host. |
| snapshot | A stored copy of one handle's committed image (§6 "Image snapshot"). |
| Fate | The outcome of one intent: `Runner(outcome, deliveryVersion)` when Runner's reply delivered it, `LocallyUnknown` or `LocalRefusal(text)` when the step decided it. |
| law | A named corpus case with its expected ordered deliveries. |

## 1. Step and drivers

`step(state, input)` is pure. It returns the next state and ordered data-valued effects, and it makes the same decisions given the same state and inputs. A port writes its own phase logic and uses native ownership. A port can pass a borrowed typed value directly across the step boundary. An input or effect can be encoded, recorded and supplied to another port without running host code. Recording an argument or payload needs the host's authorization.

The host submits commands. Drivers submit received frames, transport loss and completions. Each effect carries an operation ID, and the driver for its request performs the work and returns that ID with a typed completion. The step matches each completion to its operation ID and its outstanding request. The step ignores a completion from a retired session or operation. A driver never publishes a partial update.

**Attempts.** The transport driver tags every `Received(attempt, Frame)` and `Lost(attempt, code)` with the operation ID of the `Connect` that opened its transport. It completes that `Connect` with `Done` when the WebSocket opens. `Send` and `Hangup` act on the current attempt, which is the latest `Connect`. The step ignores a `Received` or `Lost` whose attempt is not current. A `Lost` that arrives before `Done` also retires the `Connect`. The transport driver reports no `Lost` for an attempt the step ended with `Hangup`.

**Loss code.** `Lost.code` is the WebSocket close code the peer sent. The transport driver reports 1006 (RFC 6455 abnormal closure) when the transport ends without a close frame and when the handshake is refused, whatever the HTTP status.

**Clock.** `Time(ms)` and `WaitUntil(ms)` carry Unix wall-clock milliseconds, the unit of `StreamId.t` and `StreamFuture(at)`. The clock driver completes `WaitUntil(ms)` with `Done` once its clock reads at least `ms`.

**Storage.** Before the step emits the `Send` for a recovered call, the storage driver has persisted that intent's identity, position and arguments. §6 states when a stored intent is first written. The step settles a Fate in storage before it publishes it. An attempt refusal leaves a numbered intent at its original position for retry. A terminal refusal committed at that position advances the queue.

**Capabilities.** At open, the port names each capability the host requires and checks it against its profile. The step returns `CapabilityUnavailable(capability)` when the port cannot supply one. TypeScript has session-memory and crash-durable profiles. Swift and Rust have session-memory profiles.

## 2. Ordered publication

A pull yields one whole unit at a time, in delivery order. The step validates the entire unit before it makes any of it visible: group IDs, value and slot codecs, event payloads, room parts and each Fate. A malformed group, event or reply anywhere in the unit rejects the unit, and the step then publishes none of its changes, notifications, events or Fates.

**Groups.** A group is a `Complete` or a `Delta` (RUNNER-SPEC §3 "Groups"). The step applies one instance's groups in wire order: a `Complete` replaces the image from empty, and a `Delta` applies to the image held. A `Delta` before the instance's first `Complete`, or an event in a group of an entry that is not an Event, is malformed.

Each group also carries slot boundaries (RUNNER-SPEC §3 "Coverage"), a `SlotCover` list of `Opaque` or `Covered(spans, tail)`. A `Complete` sets every slot's boundary: a slot it does not list is `Opaque`. A `Delta` replaces the boundary of each slot it lists and keeps the others, and a `Delta` that carries only boundaries is applied like any other. A slot listed twice, or a covered slot whose spans are empty, descending or overlapping, makes the group malformed. A restored image has no boundaries until its first `Complete`. The boundaries certify which absent keys are absent from the image, and the client keeps them with the image for a pinned save.

A typed query subscription binds its argument at subscribe time and its result codec to the handle. Reading its image returns the version, decoded query result and slot rows together. A Complete decodes even a zero-byte result. A Delta with a present value replaces the result and keeps untouched rows. An absent value keeps the previous result. Rows with equal keys in different slots are distinct.

**Handles.** Every ID in a published unit is a host handle. The step maps each wire subscription ID to its handle in the receiving attempt and never publishes a wire ID. The step ignores traffic for a retired instance, as Runner's instance rules allow.

A Batch applies all its content, including each `Complete` replacement from empty. A Gap invalidates the affected images and reports the loss to each established event handle. An Ended ends the handle its reason names, or the session. The step applies or invalidates content before it exposes the Fates that came with it, so a reader observes the new content, the pending set and the settlement together. An adapter may combine redraws across publications. The step keeps every exact event in emission order and keeps equal payloads as separate events. It orders events that tie across handles by increasing wire subscription ID. Each new instance starts from a `Complete`.

**Progress.** A Batch may carry a `Round` (RUNNER-SPEC §3 "Queue progress"): `advances`, each a queue handle with the terminal position Runner has published for that queue, and `due`, the wire subscription IDs whose content the Batch does not bring up to date. The session holds the latest terminal of each of its queues, keyed by the queue's token through the handle its `QueueReady(Owned)` assigned. It ignores an advance for a handle it never received or has retired, and forgets every terminal at a Reset and at a transport loss, after which Runner's next Round restates each terminal it has published. Each image carries a proof: `Unattested`, or `Through(t)` for each queue, where `t` is `None` before the queue's first decision and `Some(q)` once every decision through position `q` is reflected in the image. A `Complete` sets its image's proof to the session's terminals at its Batch. An image named in `due` keeps the proof it held, no later Round moves it until its next `Complete`, and a `Complete` named in its own Batch's `due` leaves its image `Unattested`. A Batch that carries a Round moves the proof of every other image that has one to the new terminals. A Batch without one changes no image's proof, so a repair `Complete` that Runner sends without restating an unchanged advance takes the terminals the session already holds. A restored image is `Unattested`. When `QueueReady(Owned)` reports that Runner has issued no position of a queue, the session holds the terminal `None` for it and every image with a proof takes `Through(None)` for that queue, because no decision of that queue can be in any image. The proof never names a wire ID.

**Subscribing.** The step assigns wire subscription IDs from one counter that starts at 0 and only increases while the session lasts, across attempts, because Runner closes a repeated or lower ID with 1002. After a Reset or a transport loss the step retires every instance and resubscribes each live handle in the order the host subscribed them. Resubscription keeps the handle, its entry and its arguments. It replaces the wire subscription ID, the instance and the image.

## 3. Pull and capacity

A `Budget` is `{bytes, work}`. For a unit, `bytes` is the encoded length of the frame that carried it, and 0 for a unit the step made without a frame. `work` is the unit's count of groups, rows, events and Fates. The hard session capacity, the progress reserve and each tick's budget use these units.

At open, the step validates the negotiated limits, the configured hard capacity and the reserve. The step counts held pages and read-ahead against the hard capacity. A page stays valid until the host releases it, including across later pulls and close.

If the head fits the hard capacity but exceeds the tick's budget, the step returns `NeedBudget(required)`, where `required` is exactly the head's `bytes` and `work`. It keeps the head queued and publishes nothing, and a later tick with at least that budget consumes the head exactly once. If the head exceeds the hard capacity, the step uses the reserve to publish a typed capacity end. That end accounts for every owed Fate, by delivering it or by carrying its recovery identity. The step bounds read-ahead under pressure. Close wakes a waiting pull even when capacity is exhausted.

## 4. Recovery, delivery version and repair

For each reply in a Batch or Reset, the step takes that frame's version as the Fate's `deliveryVersion` before it groups any settlement writes. A reply at 11 followed by a reply at 12 yields 11 then 12 even if one storage completion settles both. A Fate the step decides has no delivery version: `LocallyUnknown` and `LocalRefusal` carry none. A delivery version identifies delivery only. It is neither the exact commit version nor proof that a given query reflects the commit.

Runner rule 9 keeps a session's frame versions from decreasing. Several units can carry one version, such as an outcome-only continuation, so equal delivery versions are legal and a lower one is a protocol error. Runner's bounded-frame rule places an update's content before its replies. When ordinary query content bounces at a full session inbox, the reply can arrive alone, and the query repairs with a later `Complete` replacement. When a writer drops a content unit of any kind, or an exact event bounces, Runner sends a Reset carrying the owed replies. The step then reports the gap to each established event handle. A `Complete` restores the current image but cannot reconstruct missed occurrences. Across a Reset or a transport loss the step resubscribes as §2 states. The step hides the previous principal's data before it exposes the new principal's.

A host that waits for repaired rows must match four things: the Place, its history, the principal and the live handle. It must also set a deadline. A successful Fate alone does not satisfy the wait.

Recovery resends with the original authorized identity, position and arguments. A request mismatch has one form, Runner's `Refused(RequestMismatch)`, and the step has no local variant for it. A received `InDoubt` for a stored call is a protocol error. Before Welcome, `SubjectTooLong(limit, actual)` ends the attempt and reports both byte counts. The client keeps this refusal when the accompanying Close arrives and does not retry. The step reports `LocallyUnknown` for sent work whose outcome can no longer be recovered. A new submission is a new intent.

**Latest position.** The host command `Latest(stream)` asks the Place for the latest completed position of one of the Caller's streams (STORE-SPEC §1.8, RUNNER-SPEC §3 "Latest"). The step sends the `Latest` frame once the session is ready and publishes the answer as the unit `Latest(stream, latest)`, where `latest` is the position and its 32-byte request digest, or absent when the Store holds no row for the stream. The unit carries no Fate; its `bytes` is the answer frame's length and its `work` is 0. The read takes no call credit and changes nothing, so after a transport loss the step asks again on the next connection. One ask is outstanding at a time, as Runner allows one per session: the step refuses a second `Latest` command with `Malformed` until the answer is published. A `LatestPosition` frame that answers no outstanding ask, names another stream or carries a digest of another length is a protocol error.

A host that repeats or continues calls an earlier process made names their stream and the position its next call takes. The Rust kernel exposes this as `name_stream(stream, position)` on the session state, before the session's first call. Position 0 starts the stream, and the position a `Latest` unit reported resends that call (§4 "Recovery resends"). Each recorded reply moves the stream one position on. The TypeScript and Swift kernels lease every stream themselves and have no named stream.

## 5. Room

Room delivers `Live` frame parts in receive order. The step validates a frame's parts together and applies membership, state, messages and departures in Runner order. A `Complete` part starts a roster image and carries the assigned peer ID for a Join. A `Delta` part continues the roster. A `Waiting(reason)` part tells a waiter which resource prevented admission. The admission query follows the Batch rules. The roster has its own incarnation and membership revision, and a membership is identified by incarnation and peer ID. A new incarnation replaces the old roster. Snapshot parts establish the complete membership at their revision. A Reset, a transport loss and a revoked admission each clear the old membership.

The step may coalesce state to the latest value, because only the latest matters. Messages are ephemeral, so the step reports inbound message gaps and lost outbound messages separately from the loss of a seat or of the roster. Room loss never repairs exact Store events. A Room revision has no Store version and no commit ordering.

## 6. Pending and preview

*Two limits of the built queue: the count and byte bounds cover the intents the client holds, its own queues and those it adopted, and not the intents another live client of the installation holds; and a client adopts queues when it opens and when its Caller changes, not while it runs.*

Core exposes bounded `pending` data: each intent's identity, queue, submission order, entry, arguments and phase. The phase is `Queued`, `Preparing`, `Persisted(p)`, `Sent(p)` or `Retained(outcome)`, where `p` is the intent's position on its stream and `outcome` is the `FateOutcome` that ended it. The host reads the arguments only with authorization. The publication that delivers an intent's Fate, including a Fate the step decided, either retires the intent or moves it to `Retained`. A storage driver that groups writes must preserve this publication boundary.

**Stored intents.** A call of a `transact` entry is a stored intent, whatever its recovery kind. The step emits the storage write for its identity, queue, order, entry, Caller, submission time, deadline and argument bytes when the host submits it, and the host's `Call` command completes only after that write is durable. The intent is then `Queued` in storage, and it survives a restart of the host under the storage profile's durability. A call of any other entry kind is never stored: it waits in memory, takes [`client.call.deadline_ms`](../operator-settings.md#client-call-deadline-ms) when the host gives no deadline, and is lost with the process. There is one kind of `transact` call. The host cannot mark a call durable or exempt it from storage.

**Queues.** A stored intent joins the queue the host names in its call, or the client's default queue when it names none. The `Call` command carries the 128-bit token of that queue, and a call that is not stored carries none. A queue belongs to one Caller and one client. Two clients of one installation that name the same queue each own a queue of their own. The Place decides each numbered position before starting its successor. While replies are outstanding the client can dispatch a contiguous prefix of up to 64 recovered intents within its grant. Each queue publishes Fates in submission order. A failure releases the next position. A host whose next call depends on success waits for that Fate before submitting it.

**Position.** Under the queue and installation leases, the client binds its token and installation generation to a Store stream of the authenticated Caller and history. It persists a strictly greater owner epoch before QueueResume and persists the genesis receipt before numbering. A dispatch patch assigns consecutive u64 positions to a funded prefix and advances its allocation high-water. A retry uses the same immutable entry key, position and exact arguments. A dropped or expired waiting intent consumes no position. The stream retains its high-water marks across an empty window.

**Mixed queues.** An unrecovered or participating intent waits for its predecessors' host publication. The client marks it possibly sent before its one transmission on the current handle. It takes no Store position. An authoritative answer settles it. After an ambiguous timeout the client acquires a new durable epoch, including on a still-live socket, before settling it as LocallyUnknown. The following recovered intent waits for that publication. Superseded replies and Revoked retire transport sends without a Fate.

**Settlement.** One installation transaction settles a contiguous prefix and records the Fates owed to the host with their intent IDs, source versions, unit order and pending transitions. The client advertises the settled cursor after this write. At publication it checks Caller, history, generation, lease and owner, applies the unit's pending transitions, and records receipt after the callback. A crash before receipt can repeat the same ID. Reopen delivers outstanding Fates in order under a Gap, preserving the original delivery version. The host sees the available image and repairs event continuity with a fresh Complete. Failure acknowledgement is independent of receipt and Store trim.

**Deadlines and age.** A stored intent has no default deadline. An intent the host submitted with a deadline keeps it in storage, measured from its submission time on the clock driver. An intent that reaches its deadline before dispatch ends `LocalRefusal("Deadline")`. A waiting intent whose age reaches [`client.queue.age_ms`](../operator-settings.md#client-queue-age-ms) ends `LocalRefusal("QueueAge")`. Neither end consumes a position. An intent that the step has sent is past both rules: its Fate is Runner's reply, or `LocallyUnknown` under §4. A caller whose own deadline passes while its sent intent is unsettled stops waiting, and the queue still waits for that intent's Fate.

**Bounds.** Three settings bound the stored intents of one Caller in one installation, waiting, dispatched and retained together: [`client.queue.intents_max`](../operator-settings.md#client-queue-intents-max) counts intents, [`client.queue.bytes_max`](../operator-settings.md#client-queue-bytes-max) counts their argument bytes, and `client.queue.age_ms` bounds the wait of each. The step refuses a `Call` that would exceed the count or the bytes with `Capacity` and stores nothing for it. No bound changes the outcome of an intent the step accepted, other than the `QueueAge` end.

**Retained failures.** An intent succeeds when its Fate is `Runner(Returned, _)` and the returned Result carries `Ok`. Every other Fate is a failure: `Refused`, `Failed`, a returned `Error`, `LocallyUnknown` and `LocalRefusal`. A failed intent keeps its exact argument bytes and its outcome in storage, in phase `Retained`, until the host submits `Acknowledge(intent)`. The step then deletes it in one storage write and removes it from `pending`. Retained intents count against the bounds, so a host that never acknowledges is refused new calls and loses none. `Acknowledge` of an intent that is not `Retained` is refused.

**Caller.** The step stores an intent under the Caller the session holds when the host submits it: the Caller of the latest Welcome, or the installation's last bound Caller while no Welcome has arrived since open. An intent submitted before the installation has ever been bound is stored unbound and takes the Caller of the first Welcome in the write that records that Caller. The step dispatches an intent only after a Welcome names its Caller. It exposes a Caller's intents, their arguments, their Fates and their snapshots only while that Caller is the session's. Intents of another Caller stay in storage untouched, and their age runs on. Two anonymous Callers are the one exception, because an anonymous Caller holds no identity that a later session can present: when a Welcome names a new anonymous Caller in place of an anonymous one, each waiting intent moves to the new Caller and each sent, unsettled intent ends `LocallyUnknown`.

**Entries.** An intent whose entry the loaded bindings do not name, or name with different fingerprints, is not rewritten. A waiting one is sent as stored and ends with the typed refusal the Place gives. A sent one follows §4. Both are then `Retained`.

**Adoption.** Each queue has a lease, like each stream. A client that opens an installation takes the lease of every queue whose owner holds none, drains each in its stored order beside its own queues, and publishes their Fates under their `intent` identities. An adopted intent that was `Sent` resumes at its stored position (§4). The bound stream retains its owner and high-water marks after all intents settle. A client that loses a queue's lease stops dispatching from it and reports `LeaseLost`.

**Image snapshot.** The storage driver keeps one snapshot for each live handle of a query entry: the image's value bytes and slot rows as received, keyed by the Caller, the entry's identity and fingerprints, and the SHA-256 digest of the subscription's argument bytes. The step emits at most one snapshot write per handle per publication, after the publication, and a later write for the same handle supersedes one that has not started. A snapshot write is not part of any Fate's settlement. The snapshots of one installation hold at most [`client.images.bytes_max`](../operator-settings.md#client-images-bytes-max) bytes of stored records, keys and values with their framing: the driver evicts the snapshot of the least recently published handle first, and does not store an image larger than the bound.

When the host subscribes and the handle has no image, the step asks storage for the snapshot under the last bound Caller and the handle's entry and arguments. A snapshot found there becomes the handle's image, **held but not current**: reads return it, the handle reports that it is not current, and the step publishes it as one unit made without a frame, a replacement of that handle's image with no event and no Fate. The instance's first `Complete` replaces the restored image from empty and makes the handle current, so a row absent from that `Complete` is gone. A `Delta` never applies to a restored image (§2 "Groups"). The protocol has no resume from a version. A Gap invalidates a restored image like any other, and the step never restores one in its place within the session.

The step deletes every snapshot of the installation before it exposes another principal's data: when a Welcome names a Caller other than the last bound one, at a scope change, and when the session ends in `Unbound` or `BindingRevoked`. Exact events and Room state are never stored.

**Open.** The session is **open** once the storage driver has completed the load of the installation, the last bound Caller, and the leased queues with their intents and retained failures. From then the host can submit stored intents, subscribe, read `pending` and acknowledge, with no transport. Being open does not wait for a `Connect`, and a transport that never opens does not delay it. A port exposes the moment to the host separately from readiness, which is the first Welcome.

**Storage records.** A storage driver holds three record kinds, and each profile's drivers hold the same three. `state` holds the installation, its generation, the last bound Caller and the stream records. `queue` holds one record per stored intent, keyed by queue and order, with its Caller, entry, arguments, submission time, deadline, phase and any retained outcome. `images` holds the snapshots. A write that binds or settles an intent changes its `queue` record and its stream's `state` record atomically. The recovery format version covers all three kinds, and a driver refuses stored state of any other version.

**Preview.** The UI adapter, a layer above the kernel, owns speculative projections and their reconciliation. Its previews are registered per entry, keyed by the entry's name, and it projects every unsettled stored intent of a registered entry in queue order, with intents of different queues ordered by submission. A restored intent is projected like a submitted one, because its record supplies the four proofs: its order is its queue order, its principal is the Caller it is stored under, its entry is its stored identity, and its codec is the fingerprints in that identity. An intent of an entry with no registered preview, or one whose proofs do not match the loaded bindings, shows only its pending indicator. It keeps the committed image independently readable. A pure compute export may supply the per-entry preview function, so the preview and the Place's entry run one checked function. Core executes no preview code.

**Coverage.** The adapter projects an intent over an image unless the image's proof (§2 "Progress") covers it. An intent with a stream position `p` on a queue whose proof is `Through(Some(q))` with `p <= q` is already in the image, and the adapter omits it for that image even before its Fate arrives. An intent with a position and no proof for its queue, which includes every intent over an `Unattested` image, is withheld from that image while it is sent or decided, and every later intent in that image is withheld behind it. An intent with no position, or one stored but not yet sent, projects over any image. A restored intent whose record holds its position counts as sent, because the client writes the position before it dispatches the intent. An intent whose Fate succeeded stays projected, as decided, over each image that still lags it, and the adapter drops it once every such image covers it or the handle ends. A failed Fate removes the intent from the projection at the publication that delivers it, as "Retained failures" states.

**Laws.** Each law names the fault it rejects, the oracle that supplies its expected value, and the harness that holds its cases.

| Law | Statement | Fault it rejects | Oracle | Harness |
|---|---|---|---|---|
| Q1 `queue_exactly_once_in_order` | Intents are submitted with no transport. The run is cut at each storage write and each `Send`, and the installation is reopened by the same client or adopted by another. The Place's committed effects are the submission order of each queue, each intent applied once. | A duplicate, a loss or a reorder across restart, adoption or reconnect. | A model queue for the order, and the Store's call stream rows (STORE-SPEC §1.8) for once. | The cut matrix of `commit_before_send` in `laws` (`core/programs/runner/tests/client.mjs`), with its `Ledger` as the stream; `realRecoveryLaws` (`core/programs/runner/tests/client_recovery.mjs`) against the Store; `crates/hirsel-sdk/client/tests/node-storage-wal.mjs` for the cut inside one WAL frame. |
| Q2 `other_caller_sees_nothing` | With intents and snapshots stored under Caller X, a session bound to Caller Y, where X and Y are not both anonymous, sends none, lists none in `pending` and restores no image. | A confused deputy on a shared device. | The rule: the frames the scripted server received and the reads of the Y session are empty. | `laws`, beside `anonymous_reconnect_does_not_replay`. |
| Q3 `failure_is_retained` | An intent that ends in each failure outcome is `Retained` with its submitted argument bytes after a restart, counts against the bounds, and leaves storage at `Acknowledge`. | Silent loss of refused work, and a retained intent that escapes the bounds. | The submitted bytes and the scripted outcome. | `laws`, beside `failed_advances_and_request_is_immutable`. |
| Q4 `restored_image_is_not_current` | A handle restored from a snapshot reads the stored rows and is not current. Its first `Complete` replaces the image whole, including a row the snapshot held and the `Complete` omits. | Stale data shown as live, and a restored row that survives its deletion. | The scripted `Complete`. | `laws`, beside `L_D1e_invalidate_before_replacement`. |
| Q5 `preview_survives_reload` | With a preview registered for the entry, the projected rows after a restart equal those before it. With none registered, the committed rows are unprojected and the intent is pending. | A restored intent projected in the wrong order, by the wrong codec or under the wrong Caller. | The projection read before the restart. | `signalLaws` (`core/programs/runner/tests/client_signals.mjs`), beside `L-D3a_queue_order`. |

## 7. Generated schema and qualification

The SDK emits `frame.js` and `step.js` with matching TypeScript declarations, and Swift and Rust types and codecs from the same schemas. Variants are listed in tag order.

| Type | Shape |
|---|---|
| `StepInput` | `Host(command)`, `Received(attempt, Frame)`, `Lost(attempt, code)`, `Completed(operation, completion)`, `LeaseLost(lease)` |
| `StepEffect` | `{operation, request}` |
| `StepOutput` | `{effects, pull, refusal}`, the last two optional |
| `PullResult` | `Empty`, `NeedBudget({bytes, work})`, `Page({id, unit})` |
| `Fate` | `{intent, outcome}` |
| `FateOutcome` | `Runner(outcome, deliveryVersion)`, `LocallyUnknown`, `LocalRefusal(text)` |
| `PublishedEnd` | `{reason, fates}` |
| `EndReason` | `Subscription(handle, outcome)`, `Closed`, `Capacity(end)`, `CapabilityUnavailable(capability)`, `Malformed`, `Fenced`, `StorageUnavailable` |
| `PendingIntent` | `{intent, queue, order, entry, arguments, phase}` |
| `IntentPhase` | `Queued`, `Preparing`, `Persisted(p)`, `Sent(p)`, `Retained(outcome)` |

Operation IDs, attempts, delivery versions, positions and clock values are u64. Handles and loss codes are u32. An operation ID names one driver request within a session and is never reused in it. The step schema uses the same codec AST as the v2 SDK manifest. An encoded entry argument, row, event payload or returned result uses its Place binding's codec. Frame variants and field widths follow the reflected Runner schema. A `PendingIntent` belongs to one queue. Its position is on the stream that queue holds, and an intent in `Queued` or `Preparing` has none. A queue is named by a 128-bit token its owner mints, and `Call` carries the host's queue key as bytes.

**Row keys.** In a socket `Row`, the first four bytes of `key` encode the collection table ID as an unsigned 32-bit integer in big-endian order. The remaining bytes use the slot's key codec. The SDK generates a prefix codec for that integer and the binding decodes the rest with the selected slot codec.

**Exact events.** A `Group.Delta` carries its occurrences as a reflected `List[GroupEvent]`. Each `GroupEvent` has an order and a byte string. Decode that byte string with the Event entry's payload codec. A `Group.Complete` carries no occurrences.

Package metadata has a required nullable field `clientContractDigest`. Its populated type is a lowercase 64-digit SHA-256 hex string. The digest hashes the ASCII domain `hirsel.client.contract.v1` followed by the binary SHA-256 digests, in order, of this file's UTF-8 bytes, the Runner `frame-schema.bin` bytes, the emitted `step-schema.json` bytes and the independent corpus's canonical manifest bytes. The corpus manifest pins its executable cases and expected deliveries by digest. The field is `null` exactly when the package has not been checked against an executed corpus.

A port qualifies for a profile when the digest is populated and the port passes every law for that profile. The digest covers kernel behaviour only. A claim about platform transport, durable recovery, artifact erasure or tick performance needs its own recorded test result on the named platform.

Runner owns the Frame format, rule 9, query repair and Room delivery. See [Runner specification](../../core/programs/runner/RUNNER-SPEC.md) and [SDK manifest](sdk.md#schema-manifest).
