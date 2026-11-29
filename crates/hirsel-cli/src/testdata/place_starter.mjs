import assert from 'node:assert/strict';
import {execFileSync} from 'node:child_process';
import {readdirSync} from 'node:fs';
import {SourceTextModule} from 'node:vm';

const origin = process.env.HIRSEL_PLACE_URL;
const stage = (name, since) => console.log(`${name}: ${(performance.now() - since).toFixed(1)} ms`);
const response = await fetch(origin);
assert.equal(response.status, 200);
const html = await response.text();
assert.match(html, /<title>Hirsel Place<\/title>/);
assert.equal((await fetch(new URL('/.dev-issuer.jwk', origin))).status, 404);

const modules = new Map();
function load(url) {
  const id = url.href;
  if (!modules.has(id)) {
    modules.set(id, (async () => {
      const response = await fetch(url);
      assert.equal(response.status, 200, id);
      assert.match(response.headers.get('Content-Type'), /javascript/);
      return new SourceTextModule(await response.text(), {identifier: id});
    })());
  }
  return modules.get(id);
}
const link = (name, from) => {
  assert.match(name, /^\.\.?\//, `${from.identifier}: ${name}`);
  const url = new URL(name, from.identifier);
  assert.equal(url.origin, new URL(origin).origin);
  return load(url);
};
const app = await load(new URL(html.match(/<script type="module" src="([^"]+)"/)[1], origin));
await app.link(link);
const sdkModules = readdirSync('web/sdk', {recursive: true}).filter(name => name.endsWith('.js'));
for (const name of sdkModules) {
  const mod = await load(new URL(`/sdk/${name}`, origin));
  if (mod.status === 'unlinked') await mod.link(link);
}
console.log(`Linked the page entry and ${sdkModules.length} SDK modules from the Place origin`);
const session = await load(new URL('/session.js', origin));
await session.evaluate();
const {connect, ok, returned} = session.namespace;
const signalModule = await load(new URL('/sdk/client/signals.js', origin));
await signalModule.evaluate();
const {signals} = signalModule.namespace;

function watch(connection, receive) {
  const adapter = signals(connection.client);
  const notes = adapter.track(connection.api.subscribeDecoded.main.notes(undefined), receive);
  return () => {
    notes.unsubscribe();
    adapter.close();
  };
}

// A call spends credit the Place grants on the same connection, so `hold in` can only fall
// between that grant and the reply. The test arms the hold synchronously just before the client
// writes the frame carrying the call's argument: the request then provably passes the relay and
// the reply provably does not. Bytes still flow unmodified through the real relay and Place.
let beforeSend;
const NativeSocket = globalThis.WebSocket;
globalThis.WebSocket = class extends NativeSocket {
  send(data) {
    const bytes = ArrayBuffer.isView(data) ? new Uint8Array(data.buffer, data.byteOffset, data.byteLength) : new Uint8Array(data);
    beforeSend?.(Buffer.from(bytes));
    super.send(data);
  }
};

const linkOrigin = process.env.HIRSEL_PLACE_LINK_URL;
const control = (...args) => {
  const text = execFileSync(process.env.HIRSEL_BIN, ['dev', 'link', ...args, '--json'], {encoding: 'utf8'});
  const envelope = JSON.parse(text);
  assert.equal(envelope.exit, 0, text);
  return envelope.result;
};
const within = (answer, what) => Promise.race([answer, new Promise((_, fail) => {
  setTimeout(() => fail(new Error(`${what}: no answer in 15 s`)), 15000).unref();
})]);
await assert.rejects(connect(origin, 'invalid'), /Unbound/);

const login = () => execFileSync(process.env.HIRSEL_BIN, ['dev', 'token'], {encoding: 'utf8'}).trim();
const started = performance.now();
const beforeMint = Math.floor(Date.now() / 1000);
const credential = login();
const afterMint = Math.floor(Date.now() / 1000);
const [header, payload, signature] = credential.split('.');
const decode = part => JSON.parse(Buffer.from(part, 'base64url').toString('utf8'));
assert.deepEqual(decode(header), {alg: 'EdDSA', kid: 'local'});
const {exp, ...identity} = decode(payload);
assert.deepEqual(identity, {iss: 'https://place.local.invalid', aud: 'place-starter', sub: 'local'});
assert(Number.isInteger(exp) && exp >= beforeMint + 600 && exp <= afterMint + 600);
const tampered = Buffer.from(JSON.stringify({...identity, exp: exp + 1})).toString('base64url');
await assert.rejects(connect(origin, `${header}.${tampered}.${signature}`), /Unbound/);
const writer = await connect(origin, credential);
try {
  stage('login (token and authenticated Welcome)', started);
  const reader = await connect(origin, login());
  try {
    let ready;
    const initial = new Promise(resolve => { ready = resolve; });
    let received;
    const update = new Promise(resolve => { received = resolve; });
    const unwatch = watch(reader, current => {
      const row = current.get('notes', 42);
      if (row.tag !== 'Ready') return;
      if (row.value?.value.tag === 'Some') received({note: row.value.value.value, at: performance.now()});
      else ready();
    });
    try {
      await initial;
      const writeStart = performance.now();
      assert.equal(ok(returned(await writer.api.call.main.write_note({id: 42, text: 'hello Place'}))), 42);
      stage('row write', writeStart);
      const {note, at} = await update;
      assert.deepEqual(note, {owner: 'local', text: 'hello Place'});
      console.log(`second-session live update: ${(at - writeStart).toFixed(1)} ms`);
    } finally {
      unwatch();
    }
  } finally {
    await reader.client.close();
  }
} finally {
  await writer.client.close();
}

if (linkOrigin) {
  const normal = await connect(origin, login());
  const relayed = await connect(linkOrigin, login());
  try {
    // Law: with place-to-client bytes held, a real transact call commits through the relay.
    // The cut drops the held reply; the reconnecting client re-sends the call under its
    // stream position, the Runner's admission dedup returns the recorded reply, and the
    // Store shows the row exactly once. The byte relay never learns any of this.
    const heldText = 'held reply 43';
    beforeSend = bytes => {
      if (!bytes.includes(heldText)) return;
      beforeSend = undefined;
      control('hold', 'in');
    };
    let committed43;
    const seen43 = new Promise(resolve => { committed43 = resolve; });
    const unwatch = watch(normal, current => {
      const row = current.get('notes', 43);
      if (row.tag === 'Ready' && row.value?.value.tag === 'Some') committed43();
    });
    try {
      const uncertain = relayed.api.call.main.write_note({id: 43, text: heldText});
      let settledBeforeCut = false;
      uncertain.then(() => { settledBeforeCut = true; }, () => { settledBeforeCut = true; });
      await within(seen43, 'committed write visible on the normal port');
      assert.equal(beforeSend, undefined, 'the call frame passed the relay');
      assert.equal(settledBeforeCut, false, 'the held reply reached the client');
      control('cut');
      const outcome = await within(uncertain, 'cut relayed call');
      assert.equal(outcome.tag, 'Returned', JSON.stringify(outcome));
      assert.equal(ok(returned(outcome)), 43);
    } finally {
      unwatch();
    }

    // Law: inbound bytes held while 2560 concurrent writes arrive through the normal port,
    // then released. The Runner bounces the held session's content and repairs it on its own
    // (RUNNER-SPEC slow reader); the relay only has to release every held byte in order. The
    // held client must stay Ready and converge to the Store's full image: a dropped, duplicated
    // or reordered byte breaks the Frame stream and closes the session instead.
    const relayedReader = await connect(linkOrigin, login());
    try {
      const bulk = 'x'.repeat(12288);
      const finalText = 'settled note';
      let initial;
      const ready = new Promise(resolve => { initial = resolve; });
      const feed = relayedReader.api.subscribeDecoded.main.note_edits(undefined);
      let feedReady;
      const readyFeed = new Promise(resolve => { feedReady = resolve; });
      let lostEvents;
      const gap = new Promise(resolve => { lostEvents = resolve; });
      let opened = false;
      const stopObserving = relayedReader.client.observe(unit => {
        if (unit.tag === 'Batch' && feed.value().tag === 'Ready') feedReady();
        if (opened && unit.tag === 'Gap' && unit.events.includes(feed.id)) lostEvents();
      });
      let converged;
      const complete = new Promise(resolve => { converged = resolve; });
      let armed = false;
      const states = new Set();
      const unwatch = watch(relayedReader, current => {
        states.add(relayedReader.client.state);
        if (!armed) {
          if (current.get('notes', 42).tag === 'Ready') initial();
          return;
        }
        for (let id = 1; id <= 128; id++) {
          const row = current.get('notes', id);
          if (row.tag !== 'Ready' || row.value?.value.tag !== 'Some' || row.value.value.value.text !== finalText) return;
        }
        converged();
      });
      try {
        await within(ready, 'relayed subscription initial image');
        await within(readyFeed, 'relayed event feed initial image');
        control('hold', 'in');
        armed = true;
        const writes = 2560;
        const rows = 128;
        const concurrent = 16;
        // Large deltas saturate the connection. The final image fits in a single Runner frame.
        const write = async i => {
          const id = 1 + (i % rows);
          const text = i < writes - rows ? `${bulk}${i}` : finalText;
          assert.equal(ok(returned(await normal.api.call.main.write_note({id, text}))), id);
        };
        for (let start = 0; start < writes; start += concurrent) {
          await Promise.all(Array.from({length: concurrent}, (_, i) => write(start + i)));
        }
        control('open');
        opened = true;
        await within(gap, 'held event feed reports a Gap after open');
        console.log('Held event feed reported a Gap after link open');
        await within(complete, 'held subscription converges after open');
        assert.equal(relayedReader.client.state, 'Ready');
        assert.deepEqual([...states], ['Ready'], 'the held session never reconnected');
      } finally {
        unwatch();
        stopObserving();
        feed.unsubscribe();
      }
    } finally {
      await relayedReader.client.close();
    }
  } finally {
    await relayed.client.close();
    await normal.client.close();
  }
}
