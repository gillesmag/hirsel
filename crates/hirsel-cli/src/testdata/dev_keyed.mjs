import assert from 'node:assert/strict';
import {MemoryStorage} from './sdk/client/memory.js';
import {openPlace} from './sdk/runner/place.js';

globalThis.location = new URL(process.env.HIRSEL_PLACE_URL);
const path = '/place/runner/hirsel';
const response = await fetch(new URL(path + '/manifest.json', location));
assert.equal(response.status, 200);
assert((await response.json()).entries.some(entry => entry.name === 'dev_fixture_read'));

const place = await openPlace(path, {
  profile: 'dev',
  crashDurable: false,
  storage: new MemoryStorage(),
  // The binding receives the seven-byte Bearer prefix and nine-byte token.
  credential: async () => new TextEncoder().encode('dev-token'),
});
try {
  await place.whenReady();
  const first = Promise.withResolvers();
  const sub = place.subscribeDecoded.modules.runner.entries.dev_fixture_read(undefined, () => {
    const value = sub.value();
    if (value.tag === 'Ready') first.resolve(value.value);
  }, first.reject);
  try {
    assert.equal(await first.promise, 271828n);
  } finally {
    sub.unsubscribe();
  }
} finally {
  await place.close();
}
