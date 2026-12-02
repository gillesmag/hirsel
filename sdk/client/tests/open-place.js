import assert from 'node:assert/strict';
import {setImmediate} from 'node:timers/promises';
import {MemoryStorage} from './client/memory.js';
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
  assert.deepEqual(opened, [['wss://client.test/hirsel', ['hirsel.11', 'hirsel', 'hirsel.bearer.' + encoded]]]);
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
