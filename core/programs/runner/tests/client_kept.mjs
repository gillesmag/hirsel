import assert from 'node:assert/strict';
import {createHash} from 'node:crypto';
import {mkdtemp, readdir, readFile, rm, stat, unlink, writeFile} from 'node:fs/promises';
import {tmpdir} from 'node:os';
import {join} from 'node:path';

// Kept images on a real Node installation directory. Every expectation is read back from the
// directory or from a fresh driver, never from the object that wrote it.
const sha = bytes => new Uint8Array(createHash('sha256').update(bytes).digest());
const hex = bytes => Buffer.from(bytes).toString('hex');
const callerA = {issuer: 1, subject: Uint8Array.of(...Array(16).fill(3))};
const callerB = {issuer: 1, subject: Uint8Array.of(...Array(16).fill(4))};
const streamName = '0'.repeat(31) + '1';
const queue = (caller, ordered = {}) => ({caller, id: {t: 0n, n: 1n}, minter: 2n, next: 0n, retired: false, sent: true,
  ordered: {token: 3n, epoch: 1n, genesis: false, history: {hi: 0n, lo: 1n}, branch: 0, allocated: 7n, ...ordered}});
const installation = (caller, ordered = {}, generation = 1n) =>
  ({version: 8, installation: 2n, generation, caller, directory: [streamName], streams: {[streamName]: queue(caller, ordered)}, queue: {}});
const code = (text, name = 'board.js') => {
  const bytes = new TextEncoder().encode(text);
  return {ref: {name, digest: sha(bytes), bytes: bytes.length}, bytes};
};
const releaseOne = [code('export const board = 1;')];
const snapshot = n => ({value: Uint8Array.of(n, n), rows: [{slot: 0, key: Uint8Array.of(1), value: Uint8Array.of(n, 9)}]});
const basis = version => ({deployment: new Uint8Array(32).fill(5), history: {hi: 0n, lo: 1n}, branch: 0, version});
const everything = [{slot: 0, cover: {tag: 'Covered', spans: [[null, null]], tail: null}}];
const proof = caller => ({caller, history: {hi: 0n, lo: 1n}, generation: 1n, token: 3n, stream: {t: 0n, n: 1n}});
const request = (caller, n, through = 4n, extra = {}) => ({
  key: `${caller.subject[0]}.board`, caller, snapshot: snapshot(n), cover: everything, basis: basis(BigInt(n)),
  progress: [{proof: proof(caller), through}], release: releaseOne, maxBytes: 4096, needs: [], ...extra,
});

export function keptLaws({runtime, setup, ready, settle}) {
  const {NodeStorage, KeptImages} = runtime;
  const content = n => runtime.encodeContent(runtime.normalizeContent(snapshot(n), everything));
  const roots = [];
  async function device(caller = callerA, {bytesMax = 1 << 16, codeBytesMax = 1 << 12} = {}) {
    const dir = await mkdtemp(join(tmpdir(), 'hirsel-kept-'));
    roots.push(dir);
    const storage = new NodeStorage(dir, {codeBytesMax});
    const lease = await storage.lock('install', true);
    try { await storage.write(installation(caller)); } finally { await lease.release(); }
    return {dir, storage, kept: new KeptImages(storage, bytesMax, () => ({caller, generation: 1n})), caller, bytesMax, codeBytesMax};
  }
  // A cold boot: a new process sees only the directory.
  const reopen = ({dir, bytesMax, codeBytesMax}, caller = null) => {
    const storage = new NodeStorage(dir, {codeBytesMax});
    return {storage, kept: new KeptImages(storage, bytesMax, () => caller && {caller, generation: 1n})};
  };
  const files = async (dir, sub) => (await readdir(join(dir, sub)).catch(() => [])).filter(n => !n.startsWith('.')).sort();
  const open = async (d, caller = d.caller, release = releaseOne.map(a => a.ref)) => {
    const {storage, kept} = reopen(d);
    return kept.open(`${caller.subject[0]}.board`, caller, release, await storage.read());
  };
  const rewrite = async (d, state) => {
    const lease = await d.storage.lock('install', true);
    try { await d.storage.write(state); } finally { await lease.release(); }
  };
  const tests = {};
  const cleanup = async () => { for (const dir of roots.splice(0)) await rm(dir, {recursive: true, force: true}); };

  tests.kept_pin_refresh_and_strict_tokens = async () => {
    try {
      const d = await device();
      const first = await d.kept.pin(request(callerA, 1));
      assert.equal(first.tag, 'Ready');
      assert.deepEqual(await open(d), {tag: 'Refused', reason: 'Policy'}, 'an offline reopen is locked until the device allows it');
      await d.kept.setOffline(callerA, 'allow');
      const saved = await open(d);
      assert.equal(saved.tag, 'Saved');
      assert.deepEqual([saved.snapshot, saved.pin, saved.historical], [snapshot(1), first.pin, false]);

      const [blob] = await files(d.dir, 'kept-content');
      const [header] = await files(d.dir, 'kept');
      const before = await stat(join(d.dir, 'kept-content', blob), {bigint: true});
      const headerBefore = await readFile(join(d.dir, 'kept', header));
      const refreshed = await d.kept.refresh(request(callerA, 1, 9n), first.pin, false);
      assert.deepEqual([refreshed.tag, refreshed.pin], ['Ready', first.pin], 'a refresh keeps the pin identity');
      const after = await stat(join(d.dir, 'kept-content', blob), {bigint: true});
      assert.deepEqual([await files(d.dir, 'kept-content'), after.ino, after.mtimeNs], [[blob], before.ino, before.mtimeNs],
        'a progress-only refresh rewrites the header and leaves the content alone');
      assert.notDeepEqual(await readFile(join(d.dir, 'kept', header)), headerBefore);

      const key = request(callerA, 1).key;
      await d.storage.putImage(key, runtime.encodeSnapshot(key, snapshot(7)), d.bytesMax);
      assert.deepEqual((await open(d)).snapshot, snapshot(1), 'an ordinary snapshot write never replaces a kept record');

      const second = await d.kept.pin(request(callerA, 2));
      assert.notEqual(second.pin, first.pin, 'an explicit pin mints a new identity');
      assert.equal(await first.unpin(), false, 'a stale unpin token removes nothing');
      assert.equal((await open(d)).pin, second.pin);
      assert.deepEqual(await files(d.dir, 'kept-content'), [hex(sha(content(2)))],
        'the replaced content is collected');
      assert.equal(await second.unpin(), true);
      assert.deepEqual([await files(d.dir, 'kept'), await files(d.dir, 'kept-content'), await files(d.dir, 'kept-code')], [[], [], []]);
    } finally { await cleanup(); }
  };

  tests.kept_capacity_and_unsupported = async () => {
    try {
      const blob = content(1).length;
      const d = await device();
      assert.deepEqual(await d.kept.pin(request(callerA, 1, 4n, {maxBytes: blob - 1})),
        {tag: 'Capacity', required: blob, available: blob - 1}, 'an image over its declared max_bytes');
      assert.deepEqual(await d.kept.pin(request(callerA, 1, 4n, {maxBytes: null})), {tag: 'Refused', reason: 'NotPinnable'});
      assert.deepEqual(await d.kept.pin(request(callerA, 1, 4n, {needs: ['slot 1']})), {tag: 'Incomplete', needs: ['slot 1']});
      assert.deepEqual(await d.kept.pin(request(callerA, 1, 4n, {release: []})), {tag: 'Unsupported', capability: 'offline-release'});
      assert.deepEqual(await d.kept.pin(request(callerB, 1)), {tag: 'Refused', reason: 'Caller'});
      const bad = [{ref: releaseOne[0].ref, bytes: new TextEncoder().encode('export const board = 2;')}];
      assert.deepEqual(await d.kept.pin(request(callerA, 1, 4n, {release: bad})), {tag: 'Refused', reason: 'CodeDigest'});
      const memory = new KeptImages(new runtime.MemoryStorage(), 1 << 16, () => ({caller: callerA, generation: 1n}));
      assert.deepEqual(await memory.pin(request(callerA, 1)), {tag: 'Unsupported', capability: 'durable-storage'});
      assert.deepEqual([await files(d.dir, 'kept'), await files(d.dir, 'kept-content'), await files(d.dir, 'kept-code')], [[], [], []],
        'a refused pin writes nothing');

      // Quota: ordinary snapshots are evicted for a pin, oldest first; a pin is never evicted.
      const probe = await device();
      await probe.kept.pin(request(callerA, 1));
      const [probeHeader] = await files(probe.dir, 'kept');
      const keptBytes = (await stat(join(probe.dir, 'kept', probeHeader))).size - 4 - request(callerA, 1).key.length
        + content(1).length;
      const tight = await device(callerA, {bytesMax: keptBytes + 2 * 150 + 50, codeBytesMax: releaseOne[0].bytes.length});
      const imageName = key => createHash('sha256').update(key).digest('hex');
      for (const n of [1, 2, 3]) {
        await tight.storage.putImage(`ordinary.${n}`, new Uint8Array(150).fill(n), tight.bytesMax);
        await new Promise(resolve => setTimeout(resolve, 5));
      }
      assert.equal((await tight.kept.pin(request(callerA, 1))).tag, 'Ready');
      assert.deepEqual(await files(tight.dir, 'images'), ['ordinary.2', 'ordinary.3'].map(imageName).sort(),
        'the oldest ordinary snapshot made room for the pin');
      await tight.storage.putImage('ordinary.4', new Uint8Array(590), tight.bytesMax);
      assert.equal((await files(tight.dir, 'images')).includes(imageName('ordinary.4')), false,
        'an ordinary snapshot with no room beside the pin is not stored');
      assert.equal((await reopen(tight).kept.list(callerA)).length, 1);
      const codeTight = await device(callerA, {codeBytesMax: releaseOne[0].bytes.length});
      await codeTight.kept.pin(request(callerA, 1));
      const other = code('export const other = 1;', 'other.js');
      assert.deepEqual(await codeTight.kept.pin({...request(callerA, 2), key: 'second', release: [other]}),
        {tag: 'Capacity', required: other.bytes.length, available: 0}, 'the code cache is bounded on its own');
      const huge = await tight.kept.pin({...request(callerA, 2), key: 'second', snapshot: {value: new Uint8Array(500), rows: []}});
      assert.equal(huge.tag, 'Capacity', 'quota exhaustion refuses a second pin rather than evicting the first');
      await tight.kept.setOffline(callerA, 'allow');
      assert.deepEqual((await open(tight)).snapshot, snapshot(1));
    } finally { await cleanup(); }
  };

  tests.kept_open_verifies_code_and_data = async () => {
    try {
      const d = await device();
      await d.kept.pin(request(callerA, 1));
      await d.kept.setOffline(callerA, 'allow');
      const [artifact] = await files(d.dir, 'kept-code');
      const [blob] = await files(d.dir, 'kept-content');
      const other = [code('export const board = 1;', 'next.js').ref];
      assert.deepEqual(await open(d, callerA, other), {tag: 'Refused', reason: 'Release'}, 'another release, even with the same bytes');
      assert.deepEqual(await open(d, callerB), {tag: 'Refused', reason: 'Policy'});
      const codeBytes = await readFile(join(d.dir, 'kept-code', artifact));
      await writeFile(join(d.dir, 'kept-code', artifact), Buffer.from('export const board = 9;'));
      assert.deepEqual(await open(d), {tag: 'Refused', reason: 'CodeCorrupt'});
      await unlink(join(d.dir, 'kept-code', artifact));
      assert.deepEqual(await open(d), {tag: 'Refused', reason: 'CodeMissing'});
      await writeFile(join(d.dir, 'kept-code', artifact), codeBytes);
      const data = await readFile(join(d.dir, 'kept-content', blob));
      data[data.length - 1] ^= 1;
      await writeFile(join(d.dir, 'kept-content', blob), data);
      assert.deepEqual(await open(d), {tag: 'Refused', reason: 'DataCorrupt'});
      await unlink(join(d.dir, 'kept-content', blob));
      assert.deepEqual(await open(d), {tag: 'Refused', reason: 'DataMissing'});
    } finally { await cleanup(); }
  };

  // A record of another format is refused by every path and left byte for byte.
  tests.kept_incompatible_record_refused_without_mutation = async () => {
    try {
      const d = await device();
      const done = await d.kept.pin(request(callerA, 1));
      await d.kept.setOffline(callerA, 'allow');
      const [header] = await files(d.dir, 'kept');
      const path = join(d.dir, 'kept', header);
      const bytes = await readFile(path);
      const key = request(callerA, 1).key;
      bytes[4 + new TextEncoder().encode(key).length + 3] = 0x32; // HSK2
      await writeFile(path, bytes);
      const dump = async () => Promise.all(['kept', 'kept-content', 'kept-code'].map(async sub =>
        Promise.all((await files(d.dir, sub)).map(async name => [sub, name, hex(await readFile(join(d.dir, sub, name)))]))));
      const before = await dump();
      assert.deepEqual(await open(d), {tag: 'Refused', reason: 'Corrupt'});
      assert.deepEqual(await d.kept.pin(request(callerA, 2)), {tag: 'Refused', reason: 'Corrupt'});
      assert.deepEqual(await d.kept.refresh(request(callerA, 1, 9n), done.pin, false), {tag: 'Refused', reason: 'Corrupt'});
      assert.equal(await done.unpin(), false);
      await d.kept.suspend(callerA);
      await d.kept.collect();
      assert.deepEqual(await dump(), before, 'no write, deletion or collection touched the installation');
      await d.kept.remove(callerA);
      assert.deepEqual(await dump(), before, 'removal by Caller cannot claim a record it cannot read');
    } finally { await cleanup(); }
  };

  tests.kept_revocation_tombstones_and_isolates_accounts = async () => {
    try {
      const d = await device();
      await d.kept.pin(request(callerA, 1));
      await d.kept.setOffline(callerA, 'allow');
      const [header] = await files(d.dir, 'kept');
      const staged = d.kept.pin({...request(callerA, 2), key: 'late'});
      await d.kept.revoke();
      assert.deepEqual(await staged, {tag: 'Refused', reason: 'Revoked'}, 'a pin staged before a revocation never lands');
      assert.deepEqual(await open(d), {tag: 'Refused', reason: 'Revoked'});
      assert.deepEqual([(await files(d.dir, 'kept')).length, await files(d.dir, 'kept-content'), await files(d.dir, 'kept-code')],
        [1, [], []], 'the record is a tombstone holding no account data');
      assert.deepEqual(await reopen(d).kept.list(callerA), []);
      const unframed = join(d.dir, 'kept', 'f'.repeat(64));
      await writeFile(unframed, Uint8Array.of(1, 2));
      await d.kept.revoke();
      assert.deepEqual(await files(d.dir, 'kept'), [header], 'a revocation deletes a header it cannot read');
      assert.equal((await d.kept.pin(request(callerA, 3))).tag, 'Ready', 'a new Complete after the revocation may pin again');
      await d.kept.remove(callerA);
      assert.deepEqual([await files(d.dir, 'kept'), await files(d.dir, 'kept-content')], [[], []], 'removal deletes strictly');
    } finally { await cleanup(); }
  };

  // Crash at every durable step of a first pin and of a replacing pin. Each cut leaves the old
  // record or the new one, whole, and a later collection leaves only referenced bytes.
  tests.kept_crash_cuts = async () => {
    try {
      for (const replacing of [false, true]) {
        for (let cut = 0; ; cut++) {
          const d = await device();
          if (replacing) await d.kept.pin(request(callerA, 1));
          await d.kept.setOffline(callerA, 'allow');
          const driver = d.storage.kept;
          let steps = 0, published = false;
          for (const name of ['putCode', 'putContent', 'swap', 'deleteContent', 'deleteCode', 'evictOrdinary']) {
            const real = driver[name].bind(driver);
            driver[name] = async (...args) => {
              if (steps++ >= cut) throw new Error('crash');
              const out = await real(...args);
              if (name === 'swap') published = true;
              return out;
            };
          }
          const result = await d.kept.pin(request(callerA, 2)).catch(() => 'crashed');
          const found = await open(d);
          const expected = published ? snapshot(2) : replacing ? snapshot(1) : undefined;
          if (expected) assert.deepEqual([found.tag, found.snapshot], ['Saved', expected], `cut ${cut}`);
          else assert.deepEqual(found, {tag: 'Refused', reason: 'NotKept'}, `cut ${cut}`);
          await reopen(d).kept.collect();
          const named = (await reopen(d).kept.list(callerA)).map(h => hex(h.content.digest));
          assert.deepEqual(await files(d.dir, 'kept-content'), named, `cut ${cut}: only referenced content survives`);
          if (result !== 'crashed') { assert.equal(result.tag, 'Ready'); break; }
        }
      }
    } finally { await cleanup(); }
  };

  tests.kept_suspension_epoch = async () => {
    try {
      const d = await device();
      const first = await d.kept.pin(request(callerA, 1));
      await d.kept.setOffline(callerA, 'allow');
      const staged = d.kept.pin({...request(callerA, 2), key: 'late'});
      await d.kept.suspend(callerA);
      assert.deepEqual(await staged, {tag: 'Refused', reason: 'Suspended'}, 'a pin staged before a Reset never lands');
      assert.deepEqual(await open(d), {tag: 'Refused', reason: 'Suspended'});
      assert.deepEqual(await d.kept.pin(request(callerA, 2)), {tag: 'Refused', reason: 'Suspended'},
        'a new explicit pin cannot re-arm a suspended record');
      assert.deepEqual(await d.kept.refresh(request(callerA, 2), first.pin, false), {tag: 'Refused', reason: 'Suspended'});
      assert.equal((await d.kept.refresh(request(callerA, 2), first.pin, true)).tag, 'Ready');
      assert.deepEqual((await open(d)).snapshot, snapshot(2), 'a new Complete makes the record eligible again');
    } finally { await cleanup(); }
  };

  // A collection that runs while a pin is staged must not leave the pin naming deleted bytes.
  tests.kept_collect_during_staging = async () => {
    try {
      const d = await device();
      await d.kept.setOffline(callerA, 'allow');
      const driver = d.storage.kept;
      // Each staged write is followed by a collection, as from another pin's cleanup; a re-put
      // under the commit lease is not.
      const collected = new Set();
      for (const name of ['putContent', 'putCode']) {
        const real = driver[name].bind(driver);
        driver[name] = async (...args) => {
          await real(...args);
          if (!collected.has(name)) { collected.add(name); await d.kept.collect(); }
        };
      }
      assert.equal((await d.kept.pin(request(callerA, 1))).tag, 'Ready');
      assert.deepEqual((await open(d)).snapshot, snapshot(1));
    } finally { await cleanup(); }
  };

  // Two installations of one board on one device: each boots cold and offline from its own
  // directory, and only with the release, the data and the policy all matching.
  tests.kept_cold_offline_boot_two_installations = async () => {
    try {
      const a = await device(callerA), b = await device(callerB);
      await a.kept.pin(request(callerA, 1));
      await b.kept.pin(request(callerB, 2));
      await a.kept.setOffline(callerA, 'allow');
      const bootA = await open(a), bootB = await open(b);
      assert.deepEqual([bootA.tag, bootA.snapshot], ['Saved', snapshot(1)]);
      assert.deepEqual(bootB, {tag: 'Refused', reason: 'Policy'}, 'the second installation never allowed offline reopen');
      await b.kept.setOffline(callerB, 'allow');
      assert.deepEqual((await open(b)).snapshot, snapshot(2));
      assert.deepEqual(await open(a, callerB), {tag: 'Refused', reason: 'Policy'}, 'one directory never opens the other account');
      await a.kept.setOffline(callerA, 'locked');
      assert.deepEqual(await open(a), {tag: 'Refused', reason: 'Policy'}, 'locking keeps the record and refuses the reopen');
      assert.equal((await reopen(a).kept.list(callerA)).length, 1);
      // A settled position past the saved prefix makes the reopen historical.
      await rewrite(a, installation(callerA, {settled: 6n}));
      await a.kept.setOffline(callerA, 'allow');
      assert.equal((await open(a)).historical, true);
    } finally { await cleanup(); }
  };

  // Through a session: a clean transport loss keeps the pin reopenable; a Reset before the loss
  // does not, and a new Binding revokes it.
  tests.kept_reset_then_disconnect = async () => {
    try {
      for (const reset of [false, true]) {
        const dir = await mkdtemp(join(tmpdir(), 'hirsel-kept-'));
        roots.push(dir);
        const h = await setup();
        h.storage.durability = 'crash';
        h.storage.kept = new runtime.NodeKept(dir, join(dir, 'images'), 1 << 12);
        await ready(h);
        const caller = h.storage.raw.caller;
        const pinned = await h.client.kept.pin({...request(caller, 1), key: 'board'});
        assert.equal(pinned.tag, 'Ready');
        await h.client.kept.setOffline(caller, 'allow');
        const socket = h.server.sockets[0];
        // A slow disk: each header swap after the pin takes real time.
        const swap = h.storage.kept.swap.bind(h.storage.kept);
        h.storage.kept.swap = async (...args) => { await new Promise(resolve => setTimeout(resolve, 30)); return swap(...args); };
        if (reset) { h.server.emit(socket, {tag: 'Reset', values: [2n, {tag: 'Holder'}, 0n, [], [], []]}); await settle(); }
        h.server.close(socket, 1006, ''); await settle();
        // The host opens at once, before the suspension's disk writes can have finished.
        const found = await h.client.kept.open('board', caller, releaseOne.map(a => a.ref), h.storage.raw);
        if (reset) assert.deepEqual(found, {tag: 'Refused', reason: 'Suspended'}, 'Reset before the loss suspends the pin');
        else assert.deepEqual([found.tag, found.snapshot], ['Saved', snapshot(1)], 'a clean loss reopens the saved image');
        await h.client.close();
      }
    } finally { await cleanup(); }
  };
  // A window certifies absence only inside its spans; the rows alone never say which keys are absent.
  tests.kept_cover_certifies_absence_only_where_covered = async () => {
    try {
      const d = await device();
      await d.kept.setOffline(callerA, 'allow');
      const k = n => Uint8Array.of(n);
      const rows = {value: Uint8Array.of(1), rows: [{slot: 0, key: k(15), value: Uint8Array.of(7)}]};
      const window = (key, spans, tail = null) => d.kept.pin({...request(callerA, 1), key, snapshot: rows,
        cover: [{slot: 0, cover: spans ? {tag: 'Covered', spans, tail} : {tag: 'Opaque'}}]});
      const saved = key => reopen(d).kept.open(key, callerA, releaseOne.map(a => a.ref), installation(callerA));
      for (const [key, spans] of [['a', [[k(10), k(20)]]], ['b', [[k(10), k(30)]]], ['split', [[k(15), k(20)], [k(30), k(30)], [k(10), k(15)]]],
        ['none', []], ['opaque', null]]) assert.equal((await window(key, spans)).tag, 'Ready', key);
      const digest = async key => hex((await reopen(d).kept.list(callerA)).find(h => h.key === key).content.digest);
      assert.notEqual(await digest('a'), await digest('b'), 'two windows over the same rows are different images');
      assert.equal(await digest('split'), await digest('a'), 'one certified key set has one encoding');
      assert.notEqual(await digest('none'), await digest('opaque'));
      const a = await saved('a'), b = await saved('b');
      assert.deepEqual(a.cover, [{slot: 0, cover: {tag: 'Covered', spans: [[k(10), k(20)]], tail: null}}], 'the cover survives a cold reopen');
      const ask = (image, n) => runtime.lookup(image, 0, k(n));
      assert.deepEqual([ask(a, 15), ask(a, 10), ask(a, 19), ask(a, 20), ask(a, 25), ask(a, 9)],
        [{tag: 'Known', row: Uint8Array.of(7)}, {tag: 'Known', row: null}, {tag: 'Known', row: null},
          {tag: 'NeedsData'}, {tag: 'NeedsData'}, {tag: 'NeedsData'}]);
      assert.deepEqual(ask(b, 25), {tag: 'Known', row: null});
      for (const key of ['none', 'opaque']) assert.deepEqual(ask(await saved(key), 12), {tag: 'NeedsData'}, key);
      assert.deepEqual(await d.kept.pin({...request(callerA, 1), key: 'bare', cover: []}), {tag: 'Refused', reason: 'Cover'},
        'rows of a slot with no cover are refused');
    } finally { await cleanup(); }
  };

  // A restored prefix answers only for the very queue it was saved from.
  tests.kept_restored_progress_attestation = async () => {
    try {
      const d = await device();
      await d.kept.pin(request(callerA, 1));
      await d.kept.setOffline(callerA, 'allow');
      const through = {proof: proof(callerA), through: 4n, attestation: {tag: 'Through', through: 4n}};
      const matching = await open(d);
      assert.deepEqual([matching.progress, matching.historical], [[through], false]);
      for (const [name, state] of [['generation', installation(callerA, {}, 2n)], ['token', installation(callerA, {token: 4n})],
        ['history', installation(callerA, {history: {hi: 0n, lo: 2n}})]]) {
        await rewrite(d, state);
        const found = await open(d);
        assert.deepEqual([found.progress, found.historical],
          [[{...through, attestation: {tag: 'Unattested'}}], true], `another ${name} leaves the prefix unattested`);
      }
      await rewrite(d, installation(callerA));
      assert.deepEqual((await open(d)).progress, [through]);
    } finally { await cleanup(); }
  };

  // The installation's bound account decides, not only the record's: a switch hides the image.
  tests.kept_account_switch_hides_image = async () => {
    try {
      const d = await device();
      await d.kept.pin(request(callerA, 1));
      await d.kept.setOffline(callerA, 'allow');
      for (const state of [installation(callerB), {...installation(null), directory: [], streams: {}}]) {
        await rewrite(d, state);
        assert.deepEqual(await open(d), {tag: 'Refused', reason: 'Caller'});
      }
      await rewrite(d, installation(callerA));
      assert.equal((await open(d)).tag, 'Saved');
    } finally { await cleanup(); }
  };
  return tests;
}
