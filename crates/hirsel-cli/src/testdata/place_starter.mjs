import assert from 'node:assert/strict';
import {execFileSync} from 'node:child_process';
import {readFileSync} from 'node:fs';
import {Agent, get} from 'node:http';
import {SourceTextModule} from 'node:vm';

const origin = process.env.HIRSEL_PLACE_URL;
const stage = (name, since) => console.log(`${name}: ${(performance.now() - since).toFixed(1)} ms`);
const response = await fetch(origin);
assert.equal(response.status, 200);
const html = await response.text();
assert.match(html, /<title>Hirsel Place<\/title>/);
assert.equal((await fetch(new URL('/.dev-issuer.jwk', origin))).status, 404);

const modules = new Map();
// Match a browser's HTTP/1 connection limit while linking its module graph.
const assetConnections = new Agent({maxSockets: 6});
function requestAsset(url) {
  return new Promise((resolve, reject) => {
    get(url, {agent: assetConnections}, resolve).once('error', reject);
  });
}

function load(url) {
  const id = url.href;
  if (!modules.has(id)) {
    modules.set(id, (async () => {
      const response = await requestAsset(url);
      response.setEncoding('utf8');
      let source = '';
      for await (const chunk of response) source += chunk;
      assert.equal(response.statusCode, 200, id);
      assert.match(response.headers['content-type'], /javascript/);
      return new SourceTextModule(source, {identifier: id});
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
console.log('Linked the page entry and its SDK imports from the Place origin');
const session = await load(new URL('/session.js', origin));
await session.evaluate();
const {connect, ok, returned} = session.namespace;
const signalModule = await load(new URL('/sdk/client/signals.js', origin));
await signalModule.evaluate();
const {signals} = signalModule.namespace;
const frameModule = await load(new URL('/sdk/client/protocol/frame.js', origin));
if (frameModule.status === 'unlinked') await frameModule.link(link);
await frameModule.evaluate();
const {Frame} = frameModule.namespace;

function watch(connection, receive) {
  const adapter = signals(connection.client);
  const notes = adapter.track(connection.api.subscribeDecoded.modules.main.entries.notes(undefined), receive);
  return () => {
    notes.unsubscribe();
    adapter.close();
  };
}

// A call spends credit the Place grants on the same connection, so `hold in` can only fall
// between that grant and the reply. The test arms the hold synchronously just before the client
// writes the frame carrying the call's argument: the request then provably passes the relay and
// the reply provably does not. Bytes still flow unmodified through the real relay and Place.
let beforeSend, latestSocket;
const NativeSocket = globalThis.WebSocket;
globalThis.WebSocket = class extends NativeSocket {
  constructor(...args) {
    super(...args);
    latestSocket = this;
    // Say why a socket ended, so a failed connect names the Place's close code.
    this.addEventListener('close', ({code, reason}) => console.log(`socket closed ${code} ${reason}`));
  }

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
const hold = direction => assert.deepEqual(control('hold', direction).hold, {
  in: direction !== 'out', out: direction !== 'in',
});
const open = () => assert.deepEqual(control('open').hold, {in: false, out: false});
const within = (answer, what) => Promise.race([answer, new Promise((_, fail) => {
  setTimeout(() => fail(new Error(`${what}: no answer in 15 s`)), 15000).unref();
})]);
await assert.rejects(connect(origin, 'invalid'), /Unbound/);

const login = (...options) => execFileSync(
  process.env.HIRSEL_BIN, ['dev', 'token', ...options], {encoding: 'utf8'},
).trim();
const started = performance.now();
const startup = readFileSync(process.env.HIRSEL_DEV_STDOUT, 'utf8');
const signIn = new URL(startup.split('\n').find(line => line.startsWith('Sign in ')).slice(8));
assert.equal(signIn.origin, origin);
assert.equal(signIn.pathname, '/');
assert.equal(signIn.search, '');
const credential = new URLSearchParams(signIn.hash.slice(1)).get('dev-token');
const now = Math.floor(Date.now() / 1000);
const [header, payload, signature] = credential.split('.');
const decode = part => JSON.parse(Buffer.from(part, 'base64url').toString('utf8'));
assert.deepEqual(decode(header), {alg: 'EdDSA', kid: 'local'});
const {exp, ...identity} = decode(payload);
assert.deepEqual(identity, {iss: 'https://place.local.invalid', aud: 'place-starter', sub: 'local'});
assert(Number.isInteger(exp) && exp > now && exp <= now + 600);
const tampered = Buffer.from(JSON.stringify({...identity, exp: exp + 1})).toString('base64url');
await assert.rejects(connect(origin, `${header}.${tampered}.${signature}`), /Unbound/);
const minting = Math.floor(Date.now() / 1000);
const custom = login('--subject', 'second-user');
const minted = Math.floor(Date.now() / 1000);
const {exp: customExpiry, ...customIdentity} = decode(custom.split('.')[1]);
assert.deepEqual(customIdentity, {...identity, sub: 'second-user'});
assert(Number.isInteger(customExpiry) && customExpiry >= minting + 600 && customExpiry <= minted + 600);
if (process.env.HIRSEL_PLACE_TEST_ADMITTED_SUBJECT === '1') {
  await checkExplicitlyAdmittedSubject();
  process.exit(0);
}
await assert.rejects(connect(origin, custom), /Unbound/);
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
      assert.equal(ok(returned(await writer.api.call.modules.main.entries.write_note({id: 42, text: 'hello Place'}))), 42);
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
      hold('in');
    };
    let committed43;
    const seen43 = new Promise(resolve => { committed43 = resolve; });
    const unwatch = watch(normal, current => {
      const row = current.get('notes', 43);
      if (row.tag === 'Ready' && row.value?.value.tag === 'Some') committed43();
    });
    try {
      const uncertain = relayed.api.call.modules.main.entries.write_note({id: 43, text: heldText});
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

    // Only the edit feed is subscribed on this connection. Note writes cannot invalidate
    // its admission reads. Large event payloads fill the held reader's output budget.
    const relayedReader = await connect(linkOrigin, login());
    try {
      const socket = latestSocket;
      const socketClosed = Promise.withResolvers();
      socket.addEventListener('close', socketClosed.resolve, {once: true});
      let reset;
      const readReset = ({data}) => {
        const frame = Frame.decode(new Uint8Array(data));
        if (frame.tag === 'Reset') reset ??= frame;
      };
      socket.addEventListener('message', readReset);

      const feed = relayedReader.api.subscribeDecoded.modules.main.entries.note_edits(undefined);
      const initial = Promise.withResolvers();
      const gap = Promise.withResolvers();
      const repaired = Promise.withResolvers();
      const firstEdit = {id: 44, text: 'before link hold'};
      const lastEdit = {id: 44, text: 'after feed repair'};
      const firstOccurrence = Promise.withResolvers();
      const lastOccurrence = Promise.withResolvers();
      let lastBatch, sawGap = false;
      const stopObserving = relayedReader.client.observe(unit => {
        if (unit.tag === 'Gap' && unit.events.includes(feed.id)) {
          sawGap = true;
          gap.resolve({unit, previous: lastBatch, image: feed.value(), reset});
        } else if (unit.tag === 'Batch') {
          lastBatch = unit.version;
          if (feed.value().tag === 'Ready') (sawGap ? repaired : initial).resolve();
          for (const {handle, occurrence} of unit.events) {
            if (handle !== feed.id) continue;
            if (occurrence.payload.text === firstEdit.text) firstOccurrence.resolve(occurrence);
            if (occurrence.payload.text === lastEdit.text) lastOccurrence.resolve(occurrence);
          }
        }
      });
      const write = async edit => {
        assert.equal(ok(returned(await normal.api.call.modules.main.entries.write_note(edit))), edit.id);
      };
      try {
        await within(initial.promise, 'relayed event feed initial image');
        await write(firstEdit);
        const beforeHold = await within(firstOccurrence.promise, 'event before hold');
        assert.deepEqual(beforeHold.payload, firstEdit);
        hold('in');
        const holdStarted = performance.now();
        const writes = 2560;
        const rows = 128;
        const concurrent = 16;
        const bulk = 'x'.repeat(12288);
        for (let start = 0; start < writes; start += concurrent) {
          await Promise.all(Array.from({length: concurrent}, (_, i) => {
            const edit = start + i;
            const text = edit < writes - rows ? `${bulk}${edit}` : 'settled note';
            return write({id: 1 + (edit % rows), text});
          }));
        }
        assert.equal(lastBatch, beforeHold.version, 'no edits reached the subscriber during hold');
        assert.equal(sawGap, false, 'the Gap must arrive after open');
        assert.equal(reset, undefined, 'the Reset must arrive after open');
        const heldMs = performance.now() - holdStarted;
        open();
        const receipt = await within(gap.promise, 'held event feed reports a Gap after open');
        assert(receipt.reset, 'the SDK Gap must come from a wire Reset');
        const [version] = receipt.reset.values;
        assert.deepEqual(receipt.reset, {tag: 'Reset', values: [version, {tag: 'Holder'}, 0n, [], []]});
        assert(beforeHold.version <= receipt.previous && receipt.previous < version);
        assert.deepEqual(receipt.unit, {
          tag: 'Gap', after: receipt.previous, handles: [feed.id], events: [feed.id], fates: [],
        });
        assert.deepEqual(receipt.image, {tag: 'Pending'});

        await within(repaired.promise, 'event feed resubscribes after Reset');
        await write(lastEdit);
        const afterReset = await within(lastOccurrence.promise, 'event after Reset');
        assert.deepEqual(afterReset.payload, lastEdit);
        assert(afterReset.version > version);
        if (heldMs >= 30_000 && socket.readyState !== NativeSocket.OPEN) {
          // RUNNER-SPEC §3.1 allows Close 1001 when a blocked write times out.
          // The Reset above still came from this socket.
          const closed = await within(socketClosed.promise, 'held event feed socket close');
          assert.equal(closed.code, 1001, 'the blocked writer closed with Going Away');
          assert(closed.wasClean, 'the blocked writer sent a complete Close frame');
          console.log('Held event feed reported a Reset and Gap and resumed after Close 1001');
        } else {
          assert.equal(socket.readyState, NativeSocket.OPEN, 'the original socket stayed open');
          console.log('Held event feed reported a Reset and Gap and resumed on the same socket');
        }
      } finally {
        socket.removeEventListener('message', readReset);
        socket.removeEventListener('close', socketClosed.resolve);
        stopObserving();
        feed.unsubscribe();
      }

      // For each direction, a call sent while held must settle and its row must become visible.
      const notes = relayedReader.api.subscribeDecoded.modules.main.entries.notes(undefined);
      const ready = Promise.withResolvers();
      let expected, update;
      const unwatchNotes = relayedReader.client.observe(() => {
        if (notes.value().tag === 'Ready') ready.resolve();
        if (!expected) return;
        const row = notes.get('notes', expected.id);
        if (row.tag === 'Ready' && row.value?.value.tag === 'Some' && row.value.value.value.text === expected.text) {
          update.resolve();
        }
      });
      try {
        await within(ready.promise, 'relayed notes initial image');
        for (let id = 1; id <= 128; id++) {
          const row = notes.get('notes', id);
          assert.equal(row.tag, 'Ready');
          assert.equal(row.value?.value.tag, 'Some');
          assert.equal(row.value.value.value.text, id === lastEdit.id ? lastEdit.text : 'settled note');
        }
        for (const direction of ['in', 'out', 'both']) {
          const edit = {id: 45, text: `held call ${direction}`};
          expected = edit;
          update = Promise.withResolvers();
          const sent = Promise.withResolvers();
          beforeSend = bytes => {
            if (!bytes.includes(edit.text)) return;
            beforeSend = undefined;
            hold(direction);
            sent.resolve();
          };
          const call = relayedReader.api.call.modules.main.entries.write_note(edit);
          assert.equal(await within(Promise.race([sent.promise, call]), `call sent while holding ${direction}`), undefined);
          await write({id: 46, text: `direct call during ${direction} hold`});
          open();
          assert.equal(ok(returned(await within(call, `call settles after opening ${direction}`))), edit.id);
          await within(update.promise, `notes converge after opening ${direction}`);
        }
      } finally {
        beforeSend = undefined;
        unwatchNotes();
        notes.unsubscribe();
      }
    } finally {
      await relayedReader.client.close();
    }
  } finally {
    await relayed.client.close();
    await normal.client.close();
  }
}

async function checkExplicitlyAdmittedSubject() {
  const admitted = await connect(origin, custom);
  try {
    const update = {id: 44, text: 'explicitly admitted edit'};
    assert.equal(ok(returned(await admitted.api.call.modules.main.entries.write_note(update))), update.id);
    const observed = Promise.withResolvers();
    const unwatch = watch(admitted, current => {
      const row = current.get('notes', update.id);
      if (row.tag === 'Ready') observed.resolve(row.value?.value);
    });
    try {
      assert.deepEqual(await within(observed.promise, 'custom subject row'), {
        tag: 'Some', value: {owner: 'local', text: update.text},
      });
    } finally {
      unwatch();
    }
  } finally {
    await admitted.client.close();
  }
}

if (linkOrigin) {
  // Run the fetched starter app and its real SDK against the Place. Supply the
  // DOM operations used by this page so the law can inspect its controls.
  assert.match(html, /<p id="notes-status" role="status">/);
  assert.match(html, /<button disabled>Save note<\/button>/);
  const checks = new Set();
  const element = () => ({
    children: [], hidden: false, value: '', disabled: false,
    set textContent(text) {
      this.text = text;
      for (const check of checks) check();
    },
    get textContent() { return this.text ?? ''; },
    querySelector() { return this.button ??= element(); },
    replaceChildren(...children) {
      this.children = children;
      for (const check of checks) check();
    },
    addEventListener(name, callback) { this[name] = callback; },
  });
  const ids = ['status', 'login', 'workspace', 'token', 'notes', 'notes-status', 'edit', 'number', 'note'];
  const dom = Object.fromEntries(ids.map(id => [id, element()]));
  dom.workspace.hidden = true;
  dom.edit.querySelector('button').disabled = true;
  const untilDom = (predicate, what) => {
    const {resolve, promise} = Promise.withResolvers();
    const check = () => {
      if (!predicate()) return;
      checks.delete(check);
      resolve();
    };
    checks.add(check);
    check();
    return within(promise, what);
  };
  globalThis.document = {getElementById: id => dom[id], createElement: element};
  globalThis.location = new URL(linkOrigin);
  const event = {preventDefault() {}};
  try {
    await app.evaluate();
    dom.token.value = 'invalid';
    await dom.login.submit(event);
    assert.match(dom.status.textContent, /Sign-in unavailable.*Unbound/);
    assert.equal(dom.notes.children.length, 0);
    assert.equal(dom.workspace.hidden, true);
    assert.equal(dom.edit.querySelector('button').disabled, true);

    const sentSubscription = Promise.withResolvers();
    beforeSend = bytes => {
      if (Frame.decode(new Uint8Array(bytes)).tag !== 'Subscribe') return;
      beforeSend = undefined;
      hold('in');
      sentSubscription.resolve();
    };
    dom.token.value = login('--lifetime', '10');
    await dom.login.submit(event);
    await within(sentSubscription.promise, 'the starter subscribed for notes');
    assert.match(dom['notes-status'].textContent, /Waiting for notes/);
    assert.equal(dom.notes.children.length, 0);
    open();
    await untilDom(() => dom.notes.children.length > 0, 'starter rendered authenticated notes');

    const text = 'starter pending save';
    const sentSave = Promise.withResolvers();
    beforeSend = bytes => {
      if (!bytes.includes(text)) return;
      beforeSend = undefined;
      hold('in');
      sentSave.resolve();
    };
    dom.number.valueAsNumber = 44;
    dom.note.value = text;
    const completion = dom.edit.submit(event);
    await within(sentSave.promise, 'starter sent the save');
    assert.equal(dom.edit.querySelector('button').disabled, true);
    assert.equal(dom.status.textContent, 'Saving note 44...');
    open();
    await within(completion, 'starter confirmed the save');
    assert.equal(dom.status.textContent, 'Saved note 44.');
    assert.equal(dom.edit.querySelector('button').disabled, false);
    await untilDom(() => dom.notes.children.some(row => row.textContent.includes(text)),
      'starter rendered the saved row');
    await untilDom(() => /Sign in again/.test(dom.status.textContent), 'local credential expired');
    assert.equal(dom.notes.children.length, 0);
    assert.equal(dom.workspace.hidden, true);
    assert.equal(dom.login.hidden, false);
    assert.equal(dom.edit.querySelector('button').disabled, true);
  } finally {
    beforeSend = undefined;
    open();
    delete globalThis.document;
    delete globalThis.location;
  }
}
