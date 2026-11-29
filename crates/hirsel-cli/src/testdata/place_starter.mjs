import assert from 'node:assert/strict';
import {execFileSync} from 'node:child_process';
import {SourceTextModule} from 'node:vm';

const origin = process.env.HIRSEL_PLACE_URL;
const stage = (name, since) => console.log(`${name}: ${(performance.now() - since).toFixed(1)} ms`);
const response = await fetch(origin);
assert.equal(response.status, 200);
assert.match(await response.text(), /<title>Hirsel Place<\/title>/);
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
const session = await load(new URL('/session.js', origin));
await session.link((name, from) => load(new URL(name, from.identifier)));
await session.evaluate();
const {connect, ok, returned} = session.namespace;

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
    const sub = reader.api.subscribeDecoded.main.notes(undefined, current => {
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
      sub.unsubscribe();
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
    const verify = normal.api.subscribeDecoded.main.notes(undefined, current => {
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
      verify.unsubscribe();
    }

    // Law: inbound bytes held while 2560 concurrent writes arrive through the normal port,
    // then released. The Runner bounces the held session's content and repairs it on its own
    // (RUNNER-SPEC slow reader); the relay only has to release every held byte in order. The
    // held client must stay Ready and converge to the Store's full image: a dropped, duplicated
    // or reordered byte breaks the Frame stream and closes the session instead.
    const relayedReader = await connect(linkOrigin, login());
    try {
      const bulk = 'x'.repeat(12288);
      let initial;
      const ready = new Promise(resolve => { initial = resolve; });
      let converged;
      const complete = new Promise(resolve => { converged = resolve; });
      let armed = false;
      const states = new Set();
      const sub = relayedReader.api.subscribeDecoded.main.notes(undefined, current => {
        states.add(relayedReader.client.state);
        if (!armed) {
          if (current.get('notes', 42).tag === 'Ready') initial();
          return;
        }
        for (let id = 1; id <= 128; id++) {
          const row = current.get('notes', id);
          if (row.tag !== 'Ready' || row.value?.value.tag !== 'Some' || row.value.value.value.text !== bulk) return;
        }
        converged();
      });
      try {
        await within(ready, 'relayed subscription initial image');
        control('hold', 'in');
        armed = true;
        const write = async i => {
          const id = 1 + (i % 128);
          assert.equal(ok(returned(await normal.api.call.main.write_note({id, text: bulk}))), id);
        };
        for (let round = 0; round < 160; round++) {
          await Promise.all(Array.from({length: 16}, (_, i) => write(round * 16 + i)));
        }
        control('open');
        await within(complete, 'held subscription converges after open');
        assert.equal(relayedReader.client.state, 'Ready');
        assert.deepEqual([...states], ['Ready'], 'the held session never reconnected');
      } finally {
        sub.unsubscribe();
      }
    } finally {
      await relayedReader.client.close();
    }
  } finally {
    await relayed.client.close();
    await normal.client.close();
  }
}
