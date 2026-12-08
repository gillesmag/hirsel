import assert from 'node:assert/strict';
import {readFile, rename, writeFile} from 'node:fs/promises';
import {join} from 'node:path';
import {setTimeout as delay} from 'node:timers/promises';
import {pathToFileURL} from 'node:url';
import {observedSocket, outcomes, within} from './client_recovery.mjs';

const [port, sdk, source] = process.argv.slice(2);
const url = `ws://127.0.0.1:${port}/hirsel`;
const manifest = `http://127.0.0.1:${port}/hirsel/manifest.json`;
const load = path => import(pathToFileURL(join(sdk, path)));
const {bind, identity, kind, stub, want} = await load('entries.js');
const {Client} = await load('../client/live.js');
const {MemoryStorage} = await load('../client/memory.js');
const {Frame} = await load('../client/protocol/frame.js');

const key = 7;
const row = {slot: 'effects', key, value: {tag: 'Some', value: 1}};
const returned = {tag: 'Returned', value: {tag: 'Ok', value: 1}};

function open(options = {}) {
  return Client.open({url, wants: want, kinds: kind, stubs: stub, identity,
    storage: new MemoryStorage(), credential: async () => new TextEncoder().encode('0'.repeat(32)), ...options});
}

async function image(client, handle, generation) {
  const ready = Promise.withResolvers();
  const read = () => {
    const current = handle.value();
    if (current.tag === 'Ended') ready.reject(new Error('the subscription ended'));
    if (current.tag === 'Ready' && current.value === generation) ready.resolve(handle.rows('effects'));
  };
  const stop = client.observe(read);
  try {
    read();
    return await within(ready.promise, `subscription at generation ${generation}`);
  } finally {
    stop();
  }
}

async function freshRows(generation) {
  const reader = await open();
  try {
    await within(reader.whenReady(), 'fresh reader');
    return await image(reader, bind(reader).subscribeDecoded.modules.main.entries.snapshot(key), generation);
  } finally {
    await reader.close();
  }
}

async function servingDigest(signal) {
  const response = await fetch(manifest, {signal});
  if (response.status === 503) return undefined;
  assert.equal(response.status, 200);
  return Buffer.from((await response.json()).launch.digest).toString('hex');
}

async function waitForSuccessor(previous, signal) {
  while (!signal.aborted) {
    const digest = await servingDigest(signal);
    if (digest && digest !== previous) return digest;
    await delay(50, undefined, {signal});
  }
}

const initialDigest = await servingDigest();
assert.equal(initialDigest, Buffer.from(identity.digest).toString('hex'));
const withheld = Promise.withResolvers();
const closed = Promise.withResolvers();
const attempts = [], fates = [];
let dropped = false, reconnecting = false;
let cutConnection;
const client = await open({
  socket(endpoint, protocol) {
    const socket = observedSocket(Frame, frame => {
      if (frame.tag === 'Call') attempts.push(...frame.values[0]);
    }, (frame, deliver) => {
      const done = outcomes(frame);
      if (!dropped && done.length) {
        dropped = true;
        withheld.resolve(done);
      } else {
        deliver();
      }
    })(endpoint, protocol);
    cutConnection ??= () => socket.close();
    return socket;
  },
  onPublication: unit => fates.push(...unit.fates ?? []),
});

try {
  await within(client.whenReady(), 'original client');
  client.observeState(state => {
    if (!reconnecting && state !== 'Ready') closed.resolve(state);
  });
  const api = bind(client);
  const handle = api.subscribeDecoded.modules.main.entries.snapshot(key);
  assert.deepEqual(await image(client, handle, 1), {tag: 'Ready', value: []});

  const answer = api.call.modules.main.entries.bump(key);
  let settled = false;
  void answer.then(() => { settled = true; }, () => { settled = true; });
  const [terminal, ...other] = await within(withheld.promise, 'committed reply at the transport cut');
  assert.deepEqual(other, []);
  assert.equal(terminal.outcome.tag, 'Returned');
  assert.equal(attempts.length, 1);
  const original = attempts[0];
  assert.deepEqual([terminal.stream, terminal.p], [original.stream, original.p]);
  assert.equal(original.p, 0n);
  assert.deepEqual(await freshRows(1), {tag: 'Ready', value: [row]});
  assert.equal(settled, false);

  const changed = (await readFile(source, 'utf8')).replace('GENERATION: u32 = 1u32', 'GENERATION: u32 = 2u32');
  assert.match(changed, /GENERATION: u32 = 2u32/);
  const replacement = source + '.next';
  await writeFile(replacement, changed);
  await rename(replacement, source);
  const watch = new AbortController();
  const uninterrupted = closed.promise.then(state => assert.fail(`the subscribed client left Ready during reload (${state})`));
  try {
    await Promise.race([waitForSuccessor(initialDigest, AbortSignal.any([watch.signal, AbortSignal.timeout(180000)])), uninterrupted]);
    assert.deepEqual(await Promise.race([image(client, handle, 2), uninterrupted]), {tag: 'Ready', value: [row]});
  } finally {
    watch.abort();
  }
  assert.equal(settled, false);

  reconnecting = true;
  cutConnection();
  assert.deepEqual(await within(answer, 'recovered keyed result'), returned);
  assert.deepEqual(await image(client, handle, 2), {tag: 'Ready', value: [row]});
  assert.equal(attempts.length, 2);
  assert.deepEqual([attempts[1].stream, attempts[1].p, attempts[1].arg], [original.stream, original.p, original.arg]);
  const callFates = fates.filter(({intent}) => intent === answer.intent);
  assert.deepEqual(callFates.map(({outcome}) => outcome), [terminal.outcome]);
  assert.deepEqual(await freshRows(2), {tag: 'Ready', value: [row]});
  console.log(`dev_reload: PASS (keyed position ${original.stream.t}:${original.stream.n}:${original.p}, one terminal result, one row)`);
} finally {
  await client.close();
}
