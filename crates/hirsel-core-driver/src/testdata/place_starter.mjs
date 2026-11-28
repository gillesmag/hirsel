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
await assert.rejects(connect(origin, 'invalid'), /Unbound/);

const login = () => execFileSync(process.execPath, ['login.mjs'], {encoding: 'utf8'}).trim();
const started = performance.now();
const credential = login();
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

      const blobStart = performance.now();
      const bytes = Uint8Array.from([0, 255, 104, 105]);
      assert.equal(returned(await writer.api.call.blobs.upload(bytes)).tag, 'Ok');
      const read = returned(await reader.api.call.blobs.download(undefined));
      assert.equal(read.tag, 'Ok');
      assert.deepEqual(read.value, bytes);
      stage('blob round trip', blobStart);
    } finally {
      sub.unsubscribe();
    }
  } finally {
    await reader.client.close();
  }
} finally {
  await writer.client.close();
}
