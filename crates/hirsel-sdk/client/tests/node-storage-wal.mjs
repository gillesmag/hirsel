import assert from 'node:assert/strict';
import {execFile} from 'node:child_process';
import {appendFile, mkdtemp, readFile, readdir, rm, stat} from 'node:fs/promises';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {test} from 'node:test';
import {promisify} from 'node:util';
import {NodeStorage} from '../client/node.js';

const wal = 'state.wal';
const checkpointEvery = 128;
const queues = [1n, 2n].map(n => n.toString(16).padStart(32, '0'));
const nodeModule = new URL('../client/node.js', import.meta.url).href;
const run = promisify(execFile);

const caller = {issuer: 1, subject: Uint8Array.of(7)};
const want = {identity: Uint8Array.of(1), args_fp: 1n, result_fp: 2n, recovery: {tag: "Some", value: {tag: "Recovered"}}};
// The stored intent bound to position `position` of stream `slot`: queue token `slot + 1`, order `position`.
const intentKey = (slot, position) => (slot + 1).toString(16).padStart(32, '0') + '-' + position.toString(16).padStart(16, '0');
const args = (slot, position) => Uint8Array.of(slot, Number(position));
function intents(position) {
  return Object.fromEntries(queues.map((_, slot) => [intentKey(slot, position), {
    queue: BigInt(slot + 1), key: '', order: position, intent: position + 1n, caller, want, args: args(slot, position), at: 0,
  }]));
}
// Each stream holds the one intent of its queue at `position`: every earlier intent is settled and deleted.
function outbox(position) {
  return {
    version: 7, installation: 2n, generation: 1n, caller, directory: queues,
    streams: Object.fromEntries(queues.map((key, slot) => [key, {
      caller, id: {t: 0n, n: BigInt(slot + 1)},
      minter: 2n, next: position, retired: false, sent: true,
      pending: {intent: position + 1n, order: position,
        p: position, want,
        args: args(slot, position), slot, inflight: true, untouched: true, remintsLeft: 1, queue: intentKey(slot, position),
      },
    }])),
    queue: intents(position),
  };
}

async function directory(t) {
  const path = await mkdtemp(join(tmpdir(), 'hirsel-node-wal-'));
  t.after(() => rm(path, {recursive: true, force: true}));
  return path;
}

async function write(storage, state) {
  const lease = await storage.lock('install', true);
  try { await storage.write(state); }
  finally { await lease.release(); }
}

// One settlement frame (CLIENT-SPEC §6 "Settlement"): each stream advances from `prior`, its
// settled intent is deleted and the next intent of its queue is bound, in a single patch.
async function patch(storage, state, prior) {
  const settled = Object.fromEntries(Object.keys(intents(prior)).map(key => [key, null]));
  const lease = await storage.lock('install', true);
  try { assert.equal(await storage.patch(state, state.streams, {...settled, ...state.queue}), true); }
  finally { await lease.release(); }
}

async function child(dir, body) {
  return run(process.execPath, ['--input-type=module', '--eval', `
    import fs from 'node:fs/promises';
    import {syncBuiltinESMExports} from 'node:module';
    import {NodeStorage} from ${JSON.stringify(nodeModule)};
    const dir = process.argv[1];
    const storage = new NodeStorage(dir);
    ${body}
  `, dir]);
}

test('recovers the committed outbox from WAL frames and a compacted checkpoint', async t => {
  const dir = await directory(t);
  const storage = new NodeStorage(dir);
  await write(storage, outbox(0n));
  const original = await stat(join(dir, wal));
  for (let p = 1; p <= checkpointEvery; p++) await patch(storage, outbox(BigInt(p)), BigInt(p - 1));
  assert.equal((await stat(join(dir, wal))).ino, original.ino);
  assert.deepEqual(await new NodeStorage(dir).read(), outbox(BigInt(checkpointEvery)));

  const next = outbox(BigInt(checkpointEvery));
  next.directory = [queues[1]];
  delete next.streams[queues[0]];
  delete next.queue[intentKey(0, BigInt(checkpointEvery))];
  await write(storage, next);
  const compacted = await stat(join(dir, wal));
  assert.notEqual(compacted.ino, original.ino);
  assert(compacted.size < original.size * checkpointEvery);
  assert.deepEqual(await new NodeStorage(dir).read(), next);
});

test('ignores a partial tail frame and can commit again after restart', async t => {
  const dir = await directory(t);
  const source = await directory(t);
  const storage = new NodeStorage(dir);
  const sample = new NodeStorage(source);
  await write(sample, outbox(0n));
  await write(sample, outbox(1n));
  const prefix = (await stat(join(source, wal))).size;
  await write(sample, outbox(2n));
  const frame = (await readFile(join(source, wal))).subarray(prefix);
  await write(storage, outbox(0n));
  await write(storage, outbox(1n));
  // Q1 queue_exactly_once_in_order, the cut inside one WAL frame: a torn settlement frame must
  // leave the stream position and the stored intent of the last whole frame together. Applying
  // half of it would resend a settled intent or lose the one bound next.
  for (const [bytes, prior] of [[1, 1n], [frame.length - 1, 3n]]) {
    await appendFile(join(dir, wal), frame.subarray(0, bytes));
    const reopened = new NodeStorage(dir);
    assert.deepEqual(await reopened.read(), outbox(prior));
    await patch(reopened, outbox(prior + 2n), prior);
    assert.deepEqual(await new NodeStorage(dir).read(), outbox(prior + 2n));
  }
});

test('recovers the last acknowledged batch on either side of checkpoint rename', async t => {
  for (const renamed of [false, true]) {
    const dir = await directory(t);
    const storage = new NodeStorage(dir);
    const last = BigInt(checkpointEvery);
    for (let p = 0n; p <= last; p++) await write(storage, outbox(p));
    const original = await stat(join(dir, wal));
    await assert.rejects(child(dir, `
      await storage.lock('install', true);
      const state = await storage.read();
      const rename = fs.rename;
      fs.rename = async (...paths) => {
        if (${renamed}) await rename(...paths);
        process.exit(77);
      };
      syncBuiltinESMExports();
      await storage.write(state);
    `), {code: 77});
    assert.equal((await stat(join(dir, wal))).ino === original.ino, !renamed);
    assert.equal((await readdir(dir)).some(name => name.startsWith('.state-')), !renamed);
    const reopened = new NodeStorage(dir);
    assert.deepEqual(await reopened.read(), outbox(last));
    if (renamed) {
      const checkpoint = await stat(join(dir, wal));
      await assert.rejects(child(dir, `
        await storage.lock('install', true);
        const state = await storage.read();
        const open = fs.open;
        fs.open = async (path, ...args) => {
          const handle = await open(path, ...args);
          if (path === dir) handle.sync = async () => { throw new Error('directory sync failed'); };
          return handle;
        };
        syncBuiltinESMExports();
        await storage.write(state);
      `), /directory sync failed/);
      assert.equal((await stat(join(dir, wal))).size, checkpoint.size);
    }
    await write(reopened, outbox(last + 1n));
    assert.deepEqual(await new NodeStorage(dir).read(), outbox(last + 1n));
  }
});

test('reclaims a crashed owner whose PID now belongs to a live process', async t => {
  const dir = await directory(t);
  await child(dir, `
    // Publish the current test runner's PID with a different process birth time.
    Object.defineProperty(process, 'pid', {value: process.ppid});
    const readFile = fs.readFile;
    fs.readFile = async (path, ...args) => {
      const data = await readFile(path, ...args);
      if (!String(path).endsWith('/stat')) return data;
      const end = data.lastIndexOf(')') + 1;
      const fields = data.slice(end).trim().split(/\\s+/);
      fields[19] = '0';
      return data.slice(0, end) + ' ' + fields.join(' ');
    };
    const cp = (await import('node:child_process')).default;
    cp.execFileSync = () => 'Mon Jan  1 00:00:00 2001';
    syncBuiltinESMExports();
    await storage.lock('install', true);
  `);
  const lease = await new NodeStorage(dir).lock('install', false);
  assert.ok(lease, 'the PID survived, but the owner did not');
  await lease.release();
});

test('one hundred crashed owners leave at most one lease claim', async t => {
  const dir = await directory(t);
  for (let i = 0; i < 100; ++i) await child(dir, "await storage.lock('install', true);");
  assert.deepEqual((await readdir(dir)).filter(n => n.startsWith('install.lease')), ['install.lease']);
  const lease = await new NodeStorage(dir).lock('install', false);
  assert.ok(lease);
  await lease.release();
});

test('two concurrent cleaners leave exactly one owner', async t => {
  const dir = await directory(t);
  await child(dir, "await storage.lock('install', true);");
  const contenders = [new NodeStorage(dir), new NodeStorage(dir)];
  const leases = await Promise.all(contenders.map(storage => storage.lock('install', false)));
  assert.equal(leases.filter(Boolean).length, 1);
  assert.equal(await new NodeStorage(dir).lock('install', false), null);
  await leases.find(Boolean).release();
  assert.deepEqual((await readdir(dir)).filter(n => n.startsWith('install.lease')), []);
});
