import assert from 'node:assert/strict';
import {setImmediate} from 'node:timers/promises';
import {MemoryStorage} from './client/memory.js';
import {Frame} from './client/protocol/frame.js';
import {identity, want} from './generated/entries.js';
import {openPlace, passkeyChallenge} from './generated/place.js';

const bytes = Uint8Array.from({length: 32}, (_, i) => 255 - i);
const encoded = Buffer.from(bytes).toString('base64url');
assert.deepEqual(passkeyChallenge(encoded), bytes);
assert.throws(() => passkeyChallenge(encoded + '='));
assert.throws(() => passkeyChallenge(encoded.slice(0, -1) + 'B'));
globalThis.location = new URL('https://client.test');
// An option openPlace does not know is refused by name, never ignored.
for (const name of ['onState', 'onDiagnostic', 'onCallTiming', 'onRecovered', 'onHttpRecovered', 'timeCall']) {
  await assert.rejects(openPlace('/hirsel', {credential: async () => bytes, [name]: () => {}}),
    error => error.name === 'ClientError' && error.code === 'UnknownOption' && error.message.includes(name));
}
for (const url of ['https://other.test', 'http://client.test', 'https://user@client.test']) {
  await assert.rejects(openPlace(url), /InvalidPlaceOrigin/);
}
const opened = [];
const sockets = [];
const place = await openPlace('/hirsel', {
  credential: async () => bytes,
  storage: new MemoryStorage(),
  crashDurable: false,
  socket(url, protocols) {
    opened.push([url, protocols]);
    const socket = {binaryType: '', onopen: null, onmessage: null, onclose: null, onerror: null,
      send() {}, close() {}};
    sockets.push(socket);
    return socket;
  },
});
try {
  await setImmediate();
  // The credential rides the upgrade as one subprotocol entry after the wire revisions
  // (RUNNER-SPEC "Upgrade credential"): unpadded base64url of the source's bytes.
  assert.deepEqual(opened, [['wss://client.test/hirsel', ['hirsel.16', 'hirsel', 'hirsel.bearer.' + encoded]]]);
  // Close 4402 ends the binding (sdk.md "BindingRevoked"): the page hears the state with its code.
  const states = [];
  place.observeState((state, code) => states.push([state, code]));
  sockets[0].onopen();
  sockets[0].onclose({code: 4402});
  for (let turn = 0; turn < 8 && !states.length; turn++) await setImmediate();
  assert.deepEqual(states, [['BindingRevoked', 4402]]);
  assert.equal(place.lastCloseCode, 4402);
} finally {
  await place.close();
}

const protectedSockets = [];
const refused = await openPlace('/hirsel', {
  credential: 'anonymous',
  storage: new MemoryStorage(),
  crashDurable: false,
  socket(url, protocols) {
    assert.equal(url, 'wss://client.test/hirsel');
    assert.deepEqual(protocols, ['hirsel.16', 'hirsel']);
    const socket = {binaryType: '', onopen: null, onmessage: null, onclose: null, onerror: null,
      send() {}, close() {}};
    protectedSockets.push(socket);
    return socket;
  },
});
try {
  const denied = Promise.withResolvers();
  refused.observeState((state, code) => denied.resolve([state, code]));
  protectedSockets[0].onopen();
  protectedSockets[0].onclose({code: 4403});
  assert.deepEqual(await denied.promise, ['ConnectDenied', 4403]);
} finally {
  await refused.close();
}

const storage = new MemoryStorage();
const grant = {calls: 0n, byte_count: 0n, share_calls: 16, share_bytes: 262144n};
function session(caller) {
  const sent = Promise.withResolvers();
  const calls = [];
  return {
    calls, sent: sent.promise,
    socket() {
      let claim;
      const emit = frame => queueMicrotask(() => socket.onmessage?.({data: Frame.encode(frame)}));
      const socket = {
        binaryType: '', onopen: null, onmessage: null, onclose: null, onerror: null,
        send(data) {
          const frame = Frame.decode(data);
          if (frame.tag === 'Hello') {
            emit({tag: 'Welcome', values: [caller, 1n, grant, 262144, 262144n, identity.digest,
              identity.target, identity.n_place, 14000000n, 5184000000n, {hi: 0n, lo: 0n}, 0, {item_bytes: 262132, positions: 64, retained_bytes: 262144n}]});
            want.forEach((_, i) => emit({tag: 'Placed', value: {tag: 'Ready', value: i}}));
          } else if (frame.tag === 'Ping') {
            emit({tag: 'Pong', value: frame.value});
          } else if (frame.tag === 'Window') {
            const [epoch, requested, usedCalls, usedBytes] = frame.values;
            emit({tag: 'Credit', values: [epoch, {...grant, calls: usedCalls + BigInt(requested.calls),
              byte_count: usedBytes + requested.byte_count}]});
          } else if (frame.tag === 'QueueResume') {
            const {stream, epoch, settled} = frame.value;
            claim = {stream, epoch, handle: 1n};
            emit({tag: 'QueueReady', values: [stream, epoch, {tag: 'Owned', values: [claim.handle, settled, settled]}]});
          } else if (frame.tag === 'Call') {
            try {
              const [starts] = frame.values;
              assert.equal(starts.length, 1);
              assert.equal(starts[0].tag, 'NumberedStart');
              const item = starts[0].values[1];
              assert.ok(claim);
              assert.equal(item.handle, claim.handle);
              assert.equal(item.epoch, claim.epoch);
              calls.push({...item, stream: claim.stream});
              sent.resolve();
            } catch (error) {
              sent.reject(error);
            }
          }
        },
        close() {},
      };
      queueMicrotask(() => socket.onopen?.());
      return socket;
    },
  };
}

// Keep a real stored intent in flight under one Caller, then reuse the installation.
const previous = session({issuer: 2, subject: new Uint8Array(16).fill(1)});
const authenticated = await openPlace('/hirsel', {
  credential: async () => bytes, storage, crashDurable: false, socket: previous.socket,
});
try {
  await authenticated.whenReady();
  const pending = authenticated.call.modules.packed_consumer.entries.packed_recovered(undefined);
  void pending.catch(() => {});
  await pending.stored;
  await previous.sent;
} finally {
  await authenticated.close();
}

const next = session({issuer: 1, subject: new Uint8Array(16).fill(2)});
const anonymous = await openPlace('/hirsel', {
  credential: 'anonymous', storage, crashDurable: false, socket: next.socket,
});
try {
  await anonymous.whenReady();
  assert.deepEqual(anonymous.pending(), []);
  const fresh = anonymous.call.modules.packed_consumer.entries.packed_recovered(undefined);
  void fresh.catch(() => {});
  await fresh.stored;
  await next.sent;
  await setImmediate();
  assert.equal(next.calls.length, 1);
  assert.notDeepEqual(next.calls[0].stream, previous.calls[0].stream);
} finally {
  await anonymous.close();
}
