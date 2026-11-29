import assert from 'node:assert/strict';
import {spawn} from 'node:child_process';
import {createInterface} from 'node:readline';
import {pathToFileURL} from 'node:url';

const [executable, directory] = process.argv.slice(2);
const sdk = pathToFileURL(directory + '/');
const {RoomMember} = await import(new URL('client/room.js', sdk));
const {Client} = await import(new URL('client/live.js', sdk));
const {MemoryStorage} = await import(new URL('client/memory.js', sdk));
const {Frame} = await import(new URL('client/protocol/frame.js', sdk));
const {bind, want, kind, identity} = await import(new URL('entries.js', sdk));
const child = spawn(executable, {stdio: ['pipe', 'pipe', 'inherit']});
const exited = new Promise((resolve, reject) => {
  child.once('error', reject);
  child.once('exit', code => code === 0 ? resolve() : reject(new Error(`publisher exit ${code}`)));
});
const clients = [];
const disconnected = Promise.withResolvers();
let finishing = false;
const text = new TextEncoder();
async function exchange() {
  const lines = createInterface({input: child.stdout});
  const output = lines[Symbol.asyncIterator]();
  const port = (await output.next()).value;
  assert.match(port, /^[1-9]\d*$/);
  const notices = [];
  const status = new RoomMember({}, {
    onGap: n => notices.push(['gap', n]), onLost: n => notices.push(['dropped', n]),
    onFull: () => notices.push(['full']), onSeat: id => notices.push(['seat', id]),
  }, {}, {active: true});
  for (const part of Frame.decode(Buffer.from((await output.next()).value, 'base64')).value) {
    status.apply(part, status.decode(part));
  }
  assert.deepEqual(notices, [['seat', 1], ['gap', 2], ['dropped', 3], ['seat', undefined], ['full']]);
  assert.equal(status.revision, 2n);
  async function join(handlers) {
    const client = await Client.open({url: `ws://127.0.0.1:${port}/hirsel`, frame: Frame,
      wants: want, kinds: kind, identity, storage: new MemoryStorage(),
      onState(state) {
        if (!finishing && !['Connecting', 'Ready'].includes(state)) {
          disconnected.reject(new Error(`room session entered ${state}`));
        }
      },
    });
    clients.push(client);
    await client.whenReady();
    return bind(client).room.runner.room_law_admit(undefined, handlers);
  }
  const ready = Promise.withResolvers(), pending = Promise.withResolvers(), last = Promise.withResolvers();
  const published = Promise.withResolvers(), read = Promise.withResolvers(), clear = Promise.withResolvers();
  const departed = Promise.withResolvers(), sawLeft = Promise.withResolvers();
  const samples = [];
  let publisher;
  const early = await join({
    onSeat: seat => { if (seat !== undefined) ready.resolve(); },
    onPeers(peers, change) {
      if (change.left.length) departed.resolve(change.left);
      for (const peer of change.set) {
        const state = peers.get(peer)?.state;
        if (state === undefined) { if (peer === publisher) clear.resolve(); continue; }
        const n = state[0][0];
        if (n === 42) continue;
        samples.push(n);
        publisher = peer;
        if (n === 9) pending.resolve();
        if (n === 19) last.resolve();
      }
    },
    onMessage(from, message, direct) {
      if (from === publisher && !direct) {
        const value = new TextDecoder().decode(message);
        if (value === 'published') published.resolve();
        if (value === 'left') sawLeft.resolve();
      }
    },
  });
  await ready.promise;
  child.stdin.write('1');
  await pending.promise;
  assert.deepEqual(samples, [9], 'only the last pre-admission Set reaches the reader');
  early.send(text.encode('publish'), publisher);
  await Promise.all([last.promise, published.promise]);
  assert.deepEqual(early.peers().get(publisher).state, [Uint8Array.of(19)]);
  assert(samples.every((value, i) => i === 0 || samples[i - 1] < value));
  const admitted = Promise.withResolvers();
  const late = await join({
    onPeers(peers, change) {
      if (change.revision !== undefined && change.selfChanged) admitted.resolve(peers.get(publisher)?.state);
    },
    onMessage(from, message, direct) {
      if (from === publisher && direct && new TextDecoder().decode(message) === 'read') read.resolve();
    },
  });
  assert.deepEqual(await admitted.promise, [Uint8Array.of(19)], 'admission carries the current state');
  late.set([Uint8Array.of(42)]);
  await read.promise;
  late.send(text.encode('clear'));
  await clear.promise;
  assert.equal(early.peers().get(publisher).state, undefined);
  const lateId = late.self;
  late.leave();
  assert.deepEqual(await departed.promise, [lateId]);
  await sawLeft.promise;
  finishing = true;
  early.send(text.encode('finish'), publisher);
}
try {
  await Promise.race([exchange(), disconnected.promise, exited.then(() => { throw new Error('publisher ended before finish'); })]);
  await exited;
} finally {
  finishing = true;
  for (const client of clients) await client.close();
  child.stdin.end();
  if (child.exitCode === null && child.signalCode === null) child.kill();
}
