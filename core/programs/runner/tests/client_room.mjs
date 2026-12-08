import assert from 'node:assert/strict';
import {spawn} from 'node:child_process';
import {createInterface} from 'node:readline';
import {pathToFileURL} from 'node:url';

const [executable, directory] = process.argv.slice(2);
const sdk = pathToFileURL(directory + '/');
const {RoomMember} = await import(new URL('../client/room.js', sdk));
const {Client} = await import(new URL('../client/live.js', sdk));
const {openPlace} = await import(new URL('place.js', sdk));
const {MemoryStorage} = await import(new URL('../client/memory.js', sdk));
const {Frame} = await import(new URL('../client/protocol/frame.js', sdk));
const {observeRoundTrip} = await import(new URL('../client/round-trip.js', sdk));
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
  const message = {decode: raw => new DataView(raw.buffer, raw.byteOffset, raw.byteLength).getUint32(0, true)};
  const status = new RoomMember({message}, {
    onMessage: (_from, value) => notices.push(['message', value]),
    onGap: n => notices.push(['gap', n]), onLost: n => notices.push(['dropped', n]),
    onFull: () => notices.push(['full']), onSeat: id => notices.push(['seat', id]),
  }, {}, {active: true});
  for (const part of Frame.decode(Buffer.from((await output.next()).value, 'base64')).value) {
    status.apply(part, status.messages(part));
  }
  assert.deepEqual(notices, [
    ['seat', 1], ['gap', 2], ['message', 11], ['message', 22], ['dropped', 3], ['seat', undefined], ['full'],
  ], 'deliver the Part gap before its messages');
  assert.equal(status.revision, 2n);
  // State is latest-wins: 22 states between two reads cost one decode, of the newest.
  let decodes = 0;
  const counted = {decode: raw => { decodes++; return raw[0]; }};
  const burst = new RoomMember({state: counted, message}, {}, {clock: {monotonicUs: () => 1_000_000}}, {active: true});
  burst.playout({tick: n => n, rate: 30, minDelayUs: 0});
  const delta = {sub: 0, kind: {tag: 'Delta'}, incarnation: [1n, 2n], revision: 1n, snapshot: false,
    joined: [], states: [], msgs: [], left: [], gap: 0, lost: 0};
  const first = {...delta, kind: {tag: 'Complete', value: {tag: 'None'}}, snapshot: true,
    joined: [[7, {issuer: 0, subject: new Uint8Array()}]]};
  burst.apply(first, burst.messages(first));
  for (let tick = 1; tick <= 22; tick++) {
    const part = {...delta, states: [[7, {tag: 'Some', value: Uint8Array.of(tick)}]]};
    burst.apply(part, burst.messages(part));
  }
  const newest = burst.handle({unsubscribe() {}}).sample(7, 1_000_000);
  assert.deepEqual([newest.before, newest.after, newest.stale], [22, 22, false]);
  assert.equal(burst.peers.get(7).state, 22);
  assert.equal(decodes, 1, 'a burst of states decodes once, at the read');
  // RFC 6298 by hand for samples 100 and 200: 100, 50, then (3*50 + 100)/4 = 62 and
  // (7*100 + 200)/8 = 112. The native client's law holds the same numbers.
  assert.deepEqual(observeRoundTrip(observeRoundTrip(undefined, 100), 200),
    {srttUs: 112, rttvarUs: 62, minUs: 100, samples: 2});
  // A link 40 ms each way, with 10 ms more on every other arrival: the round trip is 80 ms
  // or 90 ms. Arrival order holds because each 10 ms step is under the frame spacing.
  function delayed(url, protocol) {
    const socket = new WebSocket(url, protocol);
    const send = socket.send.bind(socket);
    let arrivals = 0;
    socket.send = bytes => { const copy = bytes.slice(); setTimeout(() => { if (socket.readyState === 1) send(copy); }, 40); };
    socket.addEventListener('message', event => {
      if (event.late) return;
      event.stopImmediatePropagation();
      const late = new MessageEvent('message', {data: event.data});
      late.late = true;
      setTimeout(() => socket.onmessage?.(late), 40 + 10 * (arrivals++ % 2));
    });
    return socket;
  }
  const far = await Client.open({url: `ws://127.0.0.1:${port}/hirsel`, frame: Frame,
    wants: want, kinds: kind, identity, storage: new MemoryStorage(), socket: delayed});
  clients.push(far);
  await far.whenReady();
  assert.equal(far.roundTrip, undefined, 'no estimate before the first Pong');
  while ((far.roundTrip?.samples ?? 0) < 8) await new Promise(resolve => setTimeout(resolve, 20));
  // Bounds: no sample is under the injected 80 ms, less 2 ms of timer rounding; timers and loopback add at most 25 ms to
  // the least one; the smoothed value sits between the two injected round trips, with the
  // same allowance; and the variation is the 10 ms jitter, not the round trip.
  const trip = far.roundTrip;
  assert(trip.minUs >= 78_000 && trip.minUs <= 105_000, `least round trip ${trip.minUs}`);
  assert(trip.srttUs >= 78_000 && trip.srttUs <= 115_000, `smoothed round trip ${trip.srttUs}`);
  assert(trip.rttvarUs <= 25_000, `round trip variation ${trip.rttvarUs}`);
  await far.close();
  async function join(handlers) {
    const client = await Client.open({url: `ws://127.0.0.1:${port}/hirsel`, frame: Frame,
      wants: want, kinds: kind, identity, storage: new MemoryStorage(),
    });
    client.observeState(state => {
      if (!finishing && !['Connecting', 'Ready'].includes(state)) {
        disconnected.reject(new Error(`room session entered ${state}`));
      }
    });
    clients.push(client);
    await client.whenReady();
    return bind(client).room.modules.runner.entries.room_law_admit(undefined, handlers);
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
  const renewalPort = (await output.next()).value;
  assert.match(renewalPort, /^[1-9]\d*$/);
  const options = () => ({url: `ws://127.0.0.1:${renewalPort}/hirsel`, frame: Frame,
    wants: want, kinds: kind, identity, storage: new MemoryStorage()});
  const token = raw => text.encode(Buffer.from(raw).toString('hex'));
  // Exercise the generated browser entry point with the gate's loopback
  // transport and session-memory storage. Leave its credential option intact.
  const open = Client.open;
  let transport;
  let readyAgain = Promise.withResolvers();
  let deviceAsks = 0;
  const device = async () => { deviceAsks++; return token(text.encode('device')); };
  globalThis.location = new URL('https://device.test');
  // openPlace returns the bound entries, so the session's state is read from the client it opens.
  let session;
  Client.open = async opts => session = await open.call(Client, {...opts, crashDurable: false, storage: new MemoryStorage(),
    socket(_url, protocol) { return transport = new WebSocket(options().url, protocol); }});
  let stable;
  try {
    stable = await openPlace('/hirsel', {credential: device});
    const watch = state => {
      if (state === 'Ready') readyAgain.resolve();
      if (state === 'Unbound') readyAgain.reject(new Error('stable credential became Unbound'));
    };
    watch(session.state);
    session.observeState(watch);
    clients.push(stable);
  } finally {
    Client.open = open;
  }
  for (let hello = 1; hello <= 4; hello++) {
    await readyAgain.promise;
    assert.equal(deviceAsks, hello);
    assert.deepEqual(await stable.call.modules.runner.entries.room_law_barrier(hello), {tag: 'Returned', value: hello});
    if (hello < 4) {
      readyAgain = Promise.withResolvers();
      transport.close(1000);
    }
  }
  await stable.close();
  let asks = 0;
  let withheld = 0;
  const renewed = Promise.withResolvers();
  const recovering = await Client.open({...options(), credential() {
    asks++;
    const raw = new Uint8Array(8);
    new DataView(raw.buffer).setBigUint64(0, BigInt(Date.now() + 1000), true);
    return token(raw);
  }, socket(url, protocol) {
    const socket = new WebSocket(url, protocol);
    socket.addEventListener('message', event => {
      const frame = Frame.decode(new Uint8Array(event.data));
      if (asks <= 3 && frame.tag === 'Batch' && frame.values[4].length) {
        withheld++;
        event.stopImmediatePropagation();
      }
    });
    return socket;
  }});
  recovering.observeState(state => {
    if (state === 'Unbound') renewed.reject(new Error('renewable source became Unbound'));
  });
  clients.push(recovering);
  await recovering.whenReady();
  const api = bind(recovering);
  const pendingBarrier = api.call.modules.runner.entries.room_law_barrier(37);
  let admissions = 0;
  api.room.modules.runner.entries.room_law_admit(undefined, {
    onSeat(id) { if (id !== undefined && ++admissions === 4) renewed.resolve(); }
  });
  await renewed.promise;
  assert.equal(asks, 4);
  assert.equal(withheld, 3, 'the same pending call lost its reply in each expired session');
  assert.deepEqual(await pendingBarrier, {tag: 'Returned', value: 37});
  await recovering.close();
  for (const fresh of [() => { throw Error('source failed'); }, () => undefined,
    () => new Uint8Array(), () => token(text.encode('x')), () => token(text.encode('y'))]) {
    let requests = 0;
    const refused = await Client.open({...options(), credential() {
      return ++requests === 1 ? token(text.encode('x')) : fresh();
    }});
    try {
      await assert.rejects(refused.whenReady(), {code: 'Unbound'});
      assert.equal(requests, 2);
    } finally {
      await refused.close();
    }
  }
  assert.equal((await output.next()).value, 'renewed');
  child.stdin.write('1');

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
