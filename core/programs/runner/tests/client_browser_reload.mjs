import assert from 'node:assert/strict';
import {readFile, rename, writeFile} from 'node:fs/promises';
import {createRequire} from 'node:module';
import {dirname, join} from 'node:path';
import {setTimeout as delay} from 'node:timers/promises';
import {fileURLToPath} from 'node:url';
import {within} from './client_recovery.mjs';

const [port, sdk, source, playwright, chrome] = process.argv.slice(2);
const {chromium} = createRequire(import.meta.url)(playwright);
const origin = `http://127.0.0.1:${port}`;
const manifest = origin + '/hirsel/manifest.json';
const testModule = fileURLToPath(new URL('./client_browser_reload_page.mjs', import.meta.url));
const row = key => ({slot: 'effects', key, value: {tag: 'Some', value: 1}});
const ready = value => ({tag: 'Ready', value});
const context = await chromium.launchPersistentContext('chromium-profile', {
  executablePath: chrome, chromiumSandbox: true,
});

async function page() {
  const tab = await context.newPage();
  // Loading a real loopback response gives the document Chromium's loopback
  // address space. A synthetic navigation cannot open a localhost WebSocket.
  const response = await tab.goto(manifest);
  assert.equal(response.status(), 200);
  await run(tab, 'load generated SDK', async () => { globalThis.law = await import('/sdk-reload.mjs'); });
  return tab;
}

function run(tab, step, evaluate, arg) {
  return within(tab.evaluate(evaluate, arg), step);
}

async function servingDigest(signal) {
  const response = await fetch(manifest, {signal});
  if (response.status === 503) return undefined;
  assert.equal(response.status, 200);
  return Buffer.from((await response.json()).launch.digest).toString('hex');
}

async function upgrade(previous) {
  const bindings = join(sdk, 'entries.js');
  const oldBindings = await readFile(bindings, 'utf8');
  const changed = (await readFile(source, 'utf8')).replace('GENERATION: u32 = 1u32', 'GENERATION: u32 = 2u32');
  assert.match(changed, /GENERATION: u32 = 2u32/);
  const replacement = source + '.next';
  await writeFile(replacement, changed);
  await rename(replacement, source);
  const signal = AbortSignal.timeout(180000);
  while (!signal.aborted) {
    const digest = await servingDigest(signal);
    if (digest && digest !== previous && await readFile(bindings, 'utf8') !== oldBindings) return digest;
    await delay(50, undefined, {signal});
  }
  signal.throwIfAborted();
}

async function freshRows(generation) {
  const tab = await page();
  try {
    return await run(tab, 'independent live query', async generation => {
      const reader = await law.connect({freshReader: true});
      try {
        await reader.place.whenReady();
        return await reader.rows(generation);
      } finally {
        await reader.place.close();
      }
    }, generation);
  } finally {
    await tab.close();
  }
}

async function continuity() {
  const first = await page();
  const initial = await servingDigest();
  assert.equal(await first.evaluate(() => law.digest), initial);
  await run(first, 'first tab ready', async () => {
    globalThis.client = await law.connect({withhold: true});
    await client.place.whenReady();
  });
  assert.deepEqual(await run(first, 'initial image', () => client.rows(1)), ready([]));
  const committed = await run(first, 'persist first intent', () => client.enqueue(7));
  const done = await run(first, 'withheld committed reply', () => client.cut);
  assert.equal(done.length, 1);
  assert.equal(done[0].outcome.tag, 'Returned');
  assert.deepEqual(await freshRows(1), ready([row(7)]));
  const queued = await run(first, 'persist second intent behind the withheld reply', () => client.enqueue(19));
  const attempts = await first.evaluate(() => client.attempts);
  assert.deepEqual(attempts, [{stream: done[0].stream, p: 0n, arg: [7, 0, 0, 0]}]);
  assert.equal(done[0].p, 0n);
  assert.deepEqual(await first.evaluate(ids => client.fates.filter(({intent}) => ids.includes(intent)),
    [committed, queued]), [], 'neither intent has settled in the first tab');

  await first.waitForFunction(async () => (await law.dump()).stores.images.some(([, value]) =>
    value instanceof Uint8Array));
  const storage = await run(first, 'read durable queue at the cut', () => law.dump());
  assert.equal(storage.version, 3);
  assert.equal(storage.stores.queue.length, 2, 'both intents reached IndexedDB before the tab closed');
  assert(storage.stores.images.some(([, value]) => value instanceof Uint8Array), 'the SDK cached a query image');
  // Closing the tab releases Chromium's Web Locks without asking the SDK to settle.
  await first.close();

  const successor = await upgrade(initial);
  const tabs = await Promise.all([page(), page()]);
  const opened = await Promise.all(tabs.map(tab => run(tab, 'open successor tab before its first socket', async () => {
    globalThis.client = await law.connect({holdCredential: true});
    await client.place.whenOpen();
    return {digest: law.digest, discarded: client.place.discardedStorage, pending: client.pending()};
  })));
  const owner = opened.findIndex(({pending}) => pending.length !== 0);
  assert(owner >= 0, "one tab must lease and adopt the departed tab's queue");
  assert.deepEqual(opened.map(({digest, discarded}) => [digest, discarded]),
    [[successor, undefined], [successor, undefined]]);
  assert.deepEqual(opened[owner].pending, [
    {intent: committed, args: [7, 0, 0, 0], phase: 'Persisted'},
    {intent: queued, args: [19, 0, 0, 0], phase: 'Queued'},
  ]);
  assert.deepEqual(opened[1 - owner].pending, [], 'the other live tab must leave the leased queue alone');
  await Promise.all(tabs.map(tab => tab.waitForFunction(() => client.image.value().tag === 'Ready')));
  for (const tab of tabs) {
    assert.deepEqual(await tab.evaluate(() => [client.image.value(), client.image.current()]), [ready(1), false]);
  }

  await Promise.all(tabs.map(tab => run(tab, 'connect to the upgraded Place', async () => {
    client.release();
    await client.place.whenReady();
  })));
  await tabs[owner].waitForFunction(ids => client.fates.filter(({intent}) => ids.includes(intent)).length >= 2,
    [committed, queued]);
  const after = await Promise.all(tabs.map(tab => run(tab, 'read upgraded image and settlement', async () => ({
    rows: await client.rows(2, 19), fates: client.fates, attempts: client.attempts, pending: client.pending(),
  }))));
  for (const tab of after) {
    assert.deepEqual(tab.rows, ready([row(7), row(19)]));
    assert.deepEqual(tab.pending, []);
  }
  assert.deepEqual(after[owner].fates, [
    {intent: committed, outcome: done[0].outcome},
    {intent: queued, outcome: done[0].outcome},
  ]);
  const [retry, newCall] = after[owner].attempts;
  assert.equal(after[owner].attempts.length, 2);
  assert.deepEqual(retry, attempts[0], 'the committed intent retries its original stream, position and bytes');
  assert.deepEqual(newCall.arg, [19, 0, 0, 0]);
  assert.deepEqual(after[1 - owner].attempts, []);
  assert.deepEqual(after[1 - owner].fates, []);
  const settled = await run(tabs[owner], 'read settled IndexedDB', () => law.dump());
  assert.deepEqual(settled.stores.queue, []);
  await Promise.all(tabs.map(tab => run(tab, 'close successor client', () => client.place.close())));
  await Promise.all(tabs.map(tab => tab.close()));
  assert.deepEqual(await freshRows(2), ready([row(7), row(19)]));
  console.log(`chromium_reload continuity: PASS (one tab retried position ${retry.p}, sent queued position ${newCall.p}, and read two rows at generation 2)`);
  return storage.stores;
}

async function incompatibleSchema(stores) {
  const held = await page();
  // The earlier schema contains real, replayable queue and image records. The
  // extra store distinguishes deleting/recreating the database from an in-place upgrade.
  stores['old-schema'] = [['sentinel', 'discard this store']];
  const before = await run(held, 'seed and hold version 2', async records => {
    globalThis.older = await law.seedOlder(records);
    return law.dump(older);
  }, stores);
  assert.deepEqual(before, {version: 2, stores});

  const returning = await page();
  assert.deepEqual(await run(returning, 'open while v2 is held', () => law.blockedVersion()),
    {typed: true, code: 'StorageVersion', found: 2, current: 3});
  assert.deepEqual(await run(held, 'blocked open preserved old records', () => law.dump(older)), before);
  await held.close();
  await returning.reload();
  await run(returning, 'reload after release of v2 holder', async () => {
    globalThis.law = await import('/sdk-reload.mjs');
    globalThis.client = await law.connect({holdCredential: true});
  });
  const clean = await run(returning, 'read new installation before connecting', async () => ({
    discarded: client.place.discardedStorage, pending: client.pending(),
    image: client.image.value(), disk: await law.dump(),
  }));
  assert.equal(clean.discarded, 2);
  assert.deepEqual(clean.pending, []);
  assert.deepEqual(clean.image, {tag: 'Pending'});
  assert.equal(clean.disk.version, 3);
  assert.deepEqual(Object.keys(clean.disk.stores), ['images', 'queue', 'state']);
  assert.deepEqual(clean.disk.stores.images, []);
  assert.deepEqual(clean.disk.stores.queue, []);
  const staleState = new Set(stores.state.map(([, value]) => JSON.stringify(value)));
  assert(clean.disk.stores.state.every(([, value]) => !staleState.has(JSON.stringify(value))),
    'installation and stream state must be fresh');

  const recovered = await run(returning, 'connect and write with the fresh installation', async () => {
    client.release();
    await client.place.whenReady();
    const rows = await client.rows(2);
    const outcome = await client.place.call.modules.main.entries.bump(29);
    return {rows, outcome, attempts: client.attempts};
  });
  assert.deepEqual(recovered.rows, ready([row(7), row(19)]));
  assert.deepEqual(recovered.outcome, {tag: 'Returned', value: {tag: 'Ok', value: 1}});
  assert.deepEqual(recovered.attempts.map(({p, arg}) => [p, arg]), [[0n, [29, 0, 0, 0]]]);
  await run(returning, 'close reset client', () => client.place.close());
  await returning.close();
  assert.deepEqual(await freshRows(2), ready([row(7), row(19), row(29)]));
  console.log('chromium_reload incompatible schema: PASS (StorageVersion(2, 3), discardedStorage=2, fresh write and three live rows)');
}

try {
  // Serve test code and the unmodified generated SDK at the Place's origin.
  await context.route(origin + '/sdk-reload.mjs', route => route.fulfill({contentType: 'text/javascript', path: testModule}));
  await context.route(origin + '/sdk/**/*.js', route => route.fulfill({
    contentType: 'text/javascript', path: join(dirname(sdk), new URL(route.request().url()).pathname.slice('/sdk/'.length)),
  }));
  await incompatibleSchema(await continuity());
} finally {
  await context.close();
}
