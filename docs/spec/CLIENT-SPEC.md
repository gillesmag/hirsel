# Hirsel client kernel

The client kernel is the part of a Hirsel client that turns Runner's `hirsel.8` frames into ordered, validated updates for an application. This document states what every implementation of it must do, in any language. Each requirement names the party that carries it.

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
| unit | One whole `Batch`, `Gap`, `Ended` or `Room` publication. |
| head | The oldest unit the host has not pulled. |
| tick | One `Pull` command and the budget it carries. |
| page | A pulled unit and its ID. The host holds it until it releases that ID. |
| intent | One submitted call. Its identity survives the recovery scope in which the host submitted it. |
| Fate | The outcome of one intent: `Runner(outcome, deliveryVersion)` when Runner's reply delivered it, `LocallyUnknown` or `LocalRefusal(text)` when the step decided it. |
| law | A named corpus case with its expected ordered deliveries. |

## 1. Step and drivers

`step(state, input)` is pure. It returns the next state and ordered data-valued effects, and it makes the same decisions given the same state and inputs. A port writes its own phase logic and uses native ownership. A port can pass a borrowed typed value directly across the step boundary. An input or effect can be encoded, recorded and supplied to another port without running host code. Recording an argument or payload needs the host's authorization.

The host submits commands. Drivers submit received frames, transport loss and completions. Each effect carries an operation ID, and the driver for its request performs the work and returns that ID with a typed completion. The step matches each completion to its operation ID and its outstanding request. The step ignores a completion from a retired session or operation. A driver never publishes a partial update.

**Attempts.** The transport driver tags every `Received(attempt, Frame)` and `Lost(attempt, code)` with the operation ID of the `Connect` that opened its transport. It completes that `Connect` with `Done` when the WebSocket opens. `Send` and `Hangup` act on the current attempt, which is the latest `Connect`. The step ignores a `Received` or `Lost` whose attempt is not current. A `Lost` that arrives before `Done` also retires the `Connect`. The transport driver reports no `Lost` for an attempt the step ended with `Hangup`.

**Loss code.** `Lost.code` is the WebSocket close code the peer sent. The transport driver reports 1006 (RFC 6455 abnormal closure) when the transport ends without a close frame and when the handshake is refused, whatever the HTTP status.

**Clock.** `Time(ms)` and `WaitUntil(ms)` carry Unix wall-clock milliseconds, the unit of `StreamId.t` and `StreamFuture(at)`. The clock driver completes `WaitUntil(ms)` with `Done` once its clock reads at least `ms`.

**Storage.** Before the step emits the `Send` for a recovered call, the storage driver has persisted that intent's identity, position and arguments. The step settles a Fate in storage before it publishes it. A refused reservation leaves the position available for reuse.

**Capabilities.** At open, the port names each capability the host requires and checks it against its profile. The step returns `CapabilityUnavailable(capability)` when the port cannot supply one. TypeScript has session-memory and crash-durable profiles. Swift has a session-memory profile.

## 2. Ordered publication

A pull yields one whole unit at a time, in delivery order. The step validates the entire unit before it makes any of it visible: group IDs, value and slot codecs, event payloads, room parts and each Fate. A malformed group, event or reply anywhere in the unit rejects the unit, and the step then publishes none of its changes, notifications, events or Fates.

**Groups.** A group is a `Complete` or a `Delta` (RUNNER-SPEC §3 "Groups"). The step applies one instance's groups in wire order: a `Complete` replaces the image from empty, and a `Delta` applies to the image held. A `Delta` before the instance's first `Complete`, or an event in a group of an entry that is not an Event, is malformed.

A typed query subscription binds its argument at subscribe time and its result codec to the handle. Reading its image returns the version, decoded query result and slot rows together. A Complete decodes even a zero-byte result. A Delta with a present value replaces the result and keeps untouched rows. An absent value keeps the previous result. Rows with equal keys in different slots are distinct.

**Handles.** Every ID in a published unit is a host handle. The step maps each wire subscription ID to its handle in the receiving attempt and never publishes a wire ID. The step ignores traffic for a retired instance, as Runner's instance rules allow.

A Batch applies all its content, including each `Complete` replacement from empty. A Gap invalidates the affected images and reports the loss to each established event handle. An Ended ends the handle its reason names, or the session. The step applies or invalidates content before it exposes the Fates that came with it, so a reader observes the new content, the pending set and the settlement together. An adapter may combine redraws across publications. The step keeps every exact event in emission order and keeps equal payloads as separate events. It orders events that tie across handles by increasing wire subscription ID. Each new instance starts from a `Complete`.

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

## 5. Room

Room delivers `Live` frame parts in receive order. The step validates a frame's parts together and applies membership, state, messages and departures in Runner order. A `Complete` part starts a roster image and carries the assigned peer ID for a Join. A `Delta` part continues the roster. A `Waiting(reason)` part tells a waiter which resource prevented admission. The admission query follows the Batch rules. The roster has its own incarnation and membership revision, and a membership is identified by incarnation and peer ID. A new incarnation replaces the old roster. Snapshot parts establish the complete membership at their revision. A Reset, a transport loss and a revoked admission each clear the old membership.

The step may coalesce state to the latest value, because only the latest matters. Messages are ephemeral, so the step reports inbound message gaps and lost outbound messages separately from the loss of a seat or of the roster. Room loss never repairs exact Store events. A Room revision has no Store version and no commit ordering.

## 6. Pending and preview

Core exposes bounded `pending` data: each intent's identity, submission order, entry, arguments and phase. The phase is `Queued`, `Preparing`, `Persisted(p)` or `Sent(p)`, where `p` is the intent's position on its stream. The host reads the arguments only with authorization. The step retires an intent in the publication that delivers its Fate, including a Fate the step decided. A storage driver that groups writes must preserve this publication boundary.

The UI adapter, a layer above the kernel, owns speculative projections and their reconciliation. It can retain the metadata for touched handles after an early Fate while it waits for their repairs. It keeps the committed image independently readable. It restores a projection only with proved order, principal, entry and codec, and otherwise restores only the pending indicator. A pure compute export may supply the same per-entry preview function. Core executes no preview code.

## 7. Generated schema and qualification

The SDK emits `frame.js` and `step.js` with matching TypeScript declarations, and Swift types and codecs from the same schemas. Variants are listed in tag order.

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
| `PendingIntent` | `{intent, order, entry, arguments, phase}` |
| `IntentPhase` | `Queued`, `Preparing`, `Persisted(p)`, `Sent(p)` |

Operation IDs, attempts, delivery versions, positions and clock values are u64. Handles and loss codes are u32. An operation ID names one driver request within a session and is never reused in it. The step schema uses the same codec AST as the v2 SDK manifest. An encoded entry argument, row, event payload or returned result uses its Place binding's codec. Frame variants and field widths follow the reflected Runner schema. A `PendingIntent` belongs to one `StreamState`, and its position is on that state's stream.

**Row keys.** In a socket `Row`, the first four bytes of `key` encode the collection table ID as an unsigned 32-bit integer in big-endian order. The remaining bytes use the slot's key codec. The SDK generates a prefix codec for that integer and the binding decodes the rest with the selected slot codec.

**Exact events.** A `Group.Delta` carries its occurrences as a reflected `List[GroupEvent]`. Each `GroupEvent` has an order and a byte string. Decode that byte string with the Event entry's payload codec. A `Group.Complete` carries no occurrences.

Package metadata has a required nullable field `clientContractDigest`. Its populated type is a lowercase 64-digit SHA-256 hex string. The digest hashes the ASCII domain `hirsel.client.contract.v1` followed by the binary SHA-256 digests, in order, of this file's UTF-8 bytes, the Runner `frame-schema.bin` bytes, the emitted `step-schema.json` bytes and the independent corpus's canonical manifest bytes. The corpus manifest pins its executable cases and expected deliveries by digest. The field is `null` exactly when the package has not been checked against an executed corpus.

A port qualifies for a profile when the digest is populated and the port passes every law for that profile. The digest covers kernel behaviour only. A claim about platform transport, durable recovery, artifact erasure or tick performance needs its own recorded test result on the named platform.

Runner owns the Frame format, rule 9, query repair and Room delivery. See [Runner specification](../../core/programs/runner/RUNNER-SPEC.md) and [SDK manifest](sdk.md#schema-manifest).
