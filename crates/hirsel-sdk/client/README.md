# TypeScript client runtime

Run `hirsel sdk ts .` to generate browser and Node ES modules and their TypeScript
declarations. The default `sdk/main/` bindings import the sibling `sdk/client/`.
Copy or serve both directories together.

```ts
import {Client} from './sdk/client/live.js';
import {MemoryStorage} from './sdk/client/memory.js';
import {bind, identity, kind, want} from './sdk/main/entries.js';

const client = await Client.open({
  url: 'wss://example.test/hirsel',
  wants: want,
  kinds: kind,
  identity,
  storage: new MemoryStorage(),
});
await client.whenReady();
const api = bind(client);
const stop = client.observe(unit => console.log(unit));
```

`client/kernel.js` contains the client step and the generated protocol.
`client/live.js` runs a session with WebSocket and clock drivers. Use
`client/durable-browser.js` for IndexedDB and Web Locks, or
`client/node.js` for a private local state directory. Processes
sharing a Node state directory must share a PID namespace.

For latency tests, pass the factory returned by `delayingSocketForTest` as
the `socket` option of `Client.open` or `openPlace`.

```ts
import {delayingSocketForTest} from './sdk/client/testing.js';

const socket = delayingSocketForTest({sendMs: 40, receiveMs: 80});
```

Each delay defaults to zero and accepts a fixed number of milliseconds or
a function of the outbound bytes or inbound payload. The factory uses the
platform WebSocket by default. Supply `createSocket` for a scripted peer or
`clock` to control its timers from a test. Frames keep their order in each
direction, and the client's deadline still runs while the socket holds a reply.

Custom storage drivers hold the installation lock across directory changes and
implement `patch(scope, streams)` as one atomic update of the supplied lease
records. Return false if the installation generation or record ownership has
changed. Commit the pending position before sending it and its successor before
resolving the call. Browser storage uses IndexedDB version 3. Opening a
database of any other version rejects with `StorageVersion` and changes nothing.
`eraseBrowserStorage()` deletes it, with its pending work, only when the host calls it.

Use a stable credential to recover work after a disconnect. The driver
supplies the credential for the WebSocket upgrade and refreshes it once after a credential
refusal. A principal change clears the previous principal's images. Pending
work can recover only under its original principal.

Subscribe to read committed content. The session stream delivers Batch, Gap,
Ended and Room units. Add `client/signals.js` if an application wants
to preview pending changes. The [subscription example](tests/subscription-cache.ts)
shows how to read a committed row and project an edit while a call is pending.

A Room subscription samples each peer's state at a playout delay with
`room.playout(...)` and `room.sample(peer, nowUs)`. A sample is
`{before, after, fraction, pastUs, stale}`. `pastUs` is how far playout runs
past the newest state, for extrapolation, and `stale` marks more than
250,000 µs. [Sampling peer state](../../../docs/spec/sdk.md#sampling-peer-state)
gives the rule. A peer's state is decoded at its first read, so a state replaced
before anyone read it costs no decode. `client.roundTrip` and `room.roundTrip`
give the session's smoothed round trip, its variation and its least sample in
microseconds, and `RoomPlayouts` with `onPeerState` lets a Worker own the link while
the render thread samples ([Link in a Worker](../../../docs/spec/sdk.md#link-in-a-worker)).

## Runtime development

The `.ts` sources generate the runtime modules in `dist/`. For a source change,
run `node emit-runtime.mjs` here with TypeScript 5.9.3, `@types/node` 22.19.1,
and `undici-types` 6.21.0 in the development tool directory `node_modules/`.
The standalone SDK gate uses the pinned Buck2 archives to regenerate and
compare the emitted files. Regenerate the shared protocol with
`hirsel sdk ts-protocol --output protocol` from the matching toolchain.

The [client contract](../../../docs/spec/CLIENT-SPEC.md) defines the protocol.
[Generated bindings](../../../docs/spec/sdk.md) describes the application API.
