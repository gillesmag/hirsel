# Hirsel client kernel

This contract governs typed sessions over Runner's `hirsel.5` protocol. A Place binding supplies entry identities, fingerprints, domain codecs and slot order from Describe. Place-specific code resolves one exact source kernel version per language, including when two bindings share an app or the app vendors the package byte for byte. Domain types and ordinary HTTP functions work independently. Core, Live, Durable and Tap have separate import and build boundaries. Core imports no socket, storage driver, Tap or compute implementation. Only an embedded Place requires a linked native runtime.

## 1. Step and drivers

`step(state, input)` is pure. It returns the next state and ordered data-valued effects. Given the same state and inputs it makes the same decisions. A port writes its own phase logic and uses native ownership. It can pass a borrowed typed value directly across the step boundary. The SDK generates value codecs for this vocabulary and for Runner's Frame. An input or effect can be encoded, recorded with authorization and supplied to another implementation without running host code.

The host submits commands, received frames, transport loss and completions. Each effect carries an operation ID. The appropriate driver performs transport, clock, credential or storage work and returns the ID with its typed completion. Match the operation and its outstanding request. A late completion from a retired session or operation cannot advance the current one. A driver cannot publish a partial update. Durable recovery persists the pending identity, position and arguments before sending, and settles before notifying. A refused reservation leaves the position available for reuse.

At open, a port names each required capability and checks its profile. Return `CapabilityUnavailable(capability)` when it cannot supply one. TypeScript has session-memory and crash-durable profiles. Swift's initial profile supports session-memory recovery. A remote consumer needs no Rust, Wasm or FFI artifact.

## 2. Ordered publication

Pull yields one whole `Batch`, `Gap`, `Ended` or `Room` at a time, in delivery order. Validate the entire unit before making any of it visible. This includes group and complete IDs, value and slot codecs, exact-event envelopes, room parts and each Fate. A complete ID must match a group. A malformed final group, event or reply rejects the unit with zero published changes, notifications, events or Fates. Resolve IDs in the receiving session's instance space. Ignore late traffic for retired instances according to Runner's instance rules.

A Batch applies all content, including a complete replacement from empty where indicated. A Gap invalidates the affected images and identifies the loss to established event handles. An Ended terminates the affected handle or session. Apply content or invalidate it before exposing accompanying Fates. Readers observe the new content, pending set and settlement together. An adapter may combine redraws across publications. Keep every exact event in visible emission order and retain multiplicity, including equal payloads. Deliver ties across handles in increasing subscription ID. Each new instance starts from a complete image.

## 3. Pull and capacity

At open validate the negotiated limits, the configured hard session capacity and the reserve for progress. Preflight or stage the actual head within those limits, including decoded expansion and work. Count held pages and read-ahead against session capacity. A page stays valid until its owner releases it, including across later pulls and close.

If the head fits hard capacity but exceeds this tick, return `NeedBudget(required)` with its required capacity and work. Keep the head queued, publish nothing, and consume it exactly once on a sufficient retry. If it exceeds hard capacity, use reserved space to publish a typed capacity end. Account for every owed Fate by delivering it or retaining its recovery identity. Bound read-ahead under pressure. Close wakes a waiter even when data capacity is exhausted.

## 4. Recovery, delivery version and repair

A Fate associates an outcome with a stable intent. For each Batch or Reset reply, capture its own frame's version as `deliveryVersion` before grouping any settlement writes. A reply at 11 followed by a reply at 12 yields 11 then 12 even if one storage completion settles both. A locally decided outcome has no delivery version. A delivery version identifies delivery only. It supplies neither the exact commit version nor proof that a given query reflects the commit.

Runner rule 9 keeps a session's frame versions from decreasing. Several units can carry one version, such as an outcome-only continuation or a refusal the session decided, so equal delivery versions are legal and a lower one is a protocol error. Runner's bounded-frame rule places an update's content before its replies. When ordinary query content bounces at a full session inbox, the reply can arrive alone. The query repairs with a later complete replacement. When a writer drops a content unit of any kind, or an exact event bounces, Runner sends a Reset carrying the owed replies. Report the gap to each established event handle. A complete restores the current image but cannot reconstruct missed occurrences. Across Reset or transport loss invalidate established instances. The client then resubscribes each live handle. The kernel chooses every wire subscription ID and keeps them strictly increasing within a session, because Runner closes a repeated or lower ID with 1002. Hide previous-principal data before exposing the new principal.

A waiter for repaired rows must match the Place and history, principal and live handle, and set a deadline. A successful Fate alone cannot satisfy it. Recovery uses the original authorized identity and position. Preserve Runner's InDoubt outcome. Report LocallyUnknown for sent work whose outcome can no longer be recovered. A new submission is a new intent.

## 5. Room

Room delivers live parts in receive order. Validate the parts together and apply membership, state, messages and departures in Runner order. The admission query follows Batch rules. The live roster has its own incarnation and membership revision. Identify a membership by incarnation and peer ID. A new incarnation replaces the old roster. Snapshot parts establish complete membership at their revision. Reset, loss and revoked admission clear the old membership.

Latest state can coalesce. Messages are ephemeral. Surface inbound message gaps and lost outbound messages separately from loss of a seat or a full roster. Room loss never repairs exact Store events. A Room revision has no Store version or commit ordering.

## 6. Pending and preview

Core exposes bounded `pending` data with stable intent identity, submission order, lifecycle, entry and authorized access to its typed arguments. Retire the intent in the publication that delivers its Fate, including a locally decided Fate. Storage grouping must preserve this publication boundary.

L3 owns speculative projections and reconciliation. It can retain the metadata for touched handles after an early Fate while waiting for their repairs. Keep the committed image independently readable. Restore a projection only with proved order, principal, entry and codec. Otherwise restore only the pending indicator. A pure L4 compute export may supply the same per-entry preview function. Core executes no preview code.

## 7. Generated schema and qualification

The SDK emits `frame.js` and `step.js` with matching TypeScript declarations. `StepInput` takes `Host(command)`, `Received(epoch, Frame)`, `Lost(epoch, code)`, `Completed(operation, completion)` or `LeaseLost(lease)`, in that tag order. `StepEffect` encodes the u64 operation ID followed by a driver request. `StepOutput` carries the ordered effects, an optional pull result and an optional refusal. `PullResult` is `Empty`, `NeedBudget({bytes, work})` or `Page({id, unit})`, in that tag order. The host releases a held page by ID. The step schema uses the same codec AST as the v2 SDK manifest. An encoded entry argument, row, event payload or returned result uses its Place binding's codec. Frame variants and field widths follow the reflected Runner schema. Operation IDs and epoch numbers are u64. The epoch on `Received` and `Lost` counts this client's connection attempts. Runner's credit epoch inside `Welcome`, `Window`, `Credit` and `WindowRefused` is a separate number. The `Lost` code is the WebSocket close code. A tick budget measures bytes and work. Step operation IDs name driver requests within a session. Intent identities survive the recovery scope in which the call was submitted.

Package metadata has a required nullable field `clientContractDigest`. Its populated type is a lowercase 64-digit SHA-256 hex string. Hash the ASCII domain `hirsel.client.contract.v1` followed by the binary SHA-256 digests, in order, of this file's UTF-8 bytes, the Runner frame-schema.bin bytes, the emitted step-schema.json bytes and the independent corpus's canonical manifest bytes. The corpus manifest pins its executable cases and expected deliveries by digest. The field is explicitly `null` until lane 1B executes the corpus. Qualification of a port requires the populated digest and the laws executed for its profile. Platform transport, durable recovery, artifact erasure and tick performance require their respective receipts.

Runner owns the Frame format, rule 9, query repair and Room delivery. See [Runner specification](../../core/programs/runner/RUNNER-SPEC.md) and [SDK manifest](sdk.md#schema-manifest).
