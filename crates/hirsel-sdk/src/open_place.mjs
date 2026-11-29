import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {Client} from '../client/live.js';
import {bind, want} from './entries.js';
import {openPlace} from './place.js';

assert.equal(JSON.parse(readFileSync('package.json', 'utf8')).type, 'module');

const url = new URL('https://place.test/');
globalThis.location = url;
const membership = {};
const connection = {
  room(entry, bytes) {
    assert.equal(entry, want[2]);
    assert.deepEqual(bytes, Uint8Array.of(17, 0, 0, 0, 0, 0, 0, 0));
    return membership;
  },
  observe() {},
  async close() {},
};
await assert.rejects(openPlace('/hirsel'), {code: 'CredentialNeeded'});
await assert.rejects(openPlace('/hirsel', {profile: 'dev'}), {code: 'InvalidPlaceOrigin'});
Client.open = async ({url, credential}) => {
  assert.equal(url, 'wss://place.test/hirsel');
  assert.equal(new TextDecoder().decode(await credential()), 'Bearer example');
  return connection;
};
const place = await openPlace('/hirsel', {
  refreshToken: async () => ({authorization: 'Bearer example', expiresAtMs: Date.now() + 1000}),
});

assert.equal(place.room?.berths.admit(17n), membership);

function checkNamespace(actual, expected, path) {
  assert.equal(typeof actual, typeof expected, path);
  if (typeof expected === 'object') {
    assert.deepEqual(Object.keys(actual), Object.keys(expected), path);
    for (const [name, member] of Object.entries(expected)) {
      checkNamespace(actual[name], member, `${path}.${name}`);
    }
  }
}

for (const [name, namespace] of Object.entries(bind(connection))) {
  checkNamespace(place[name], namespace, name);
}
await place.close();
