import assert from 'node:assert/strict';
import {readFile} from 'node:fs/promises';
import {createInterface} from 'node:readline';
import {Client, type Installation, type Socket, type Storage, type Subscription} from './client/live.js';
import {MemoryStorage} from './client/memory.js';
import {NodeStorage} from './client/node.js';
import {Frame, type Part, type RoomUpdate} from './client/protocol/frame.js';
import {signals, type Projection} from './client/signals.js';
import {reopenItem, watchItem} from './subscription-cache.ts';

// The generated codecs are frozen at module initialization. Observe their real methods
// before freezing them, then restore Object.freeze before opening the client.
const codecCounts = new WeakMap<object, {encodes: number; decodes: number}>();
let countExchange = false;
async function loadCodecs() {
  const freeze = Object.freeze;
  Object.freeze = <T,>(value: T): Readonly<T> => {
    if (value && typeof value === 'object' &&
        'encode' in value && typeof value.encode === 'function' &&
        'decode' in value && typeof value.decode === 'function') {
      const {encode, decode} = value;
      const counts = {encodes: 0, decodes: 0};
      codecCounts.set(value, counts);
      value.encode = (input: unknown) => {
        if (countExchange) counts.encodes++;
        return encode.call(value, input);
      };
      value.decode = (input: unknown) => {
        if (countExchange) counts.decodes++;
        return decode.call(value, input);
      };
    }
    return freeze(value);
  };
  try {
    return await import('./generated/codec.js');
  } finally {
    Object.freeze = freeze;
  }
}
const codec = await loadCodecs();
const {bind, identity, kind, stub, tables, want} = await import('./generated/entries.js');

const produced = await readFile(new URL('./payload.bin', import.meta.url));
const countContract = JSON.parse(await readFile(new URL('./packed-counts.json', import.meta.url), 'utf8'));
const replyEnd = 4 + produced.readUInt32LE();
const payload = produced.subarray(4, replyEnd);
const recoveredEnd = replyEnd + 4 + produced.readUInt32LE(replyEnd);
const recoveredPayload = produced.subarray(replyEnd + 4, recoveredEnd);
const batch = produced.subarray(recoveredEnd);
const caller = {issuer: 2, subject: new Uint8Array(16).fill(1)};
let diagnostic: (error: Error) => void = console.error;

// MemoryStorage hands every caller a mutable working shell while keeping the committed shell
// isolated: mutations before or after write, or without one, never become committed state.
async function memoryStorageIsolation() {
  const storage = new MemoryStorage(), key = 'pending-' + '0'.repeat(32);
  const record: Installation['streams'][string] = {
    caller, next: 0n, retired: false, minter: null, sent: false,
    pending: {p: 0n, intent: 1n, order: 1n, want: {identity: new Uint8Array([1]), args_fp: 1n, result_fp: 2n,
      recovery: {tag: 'Some', value: {tag: 'Recovered'}}},
      args: new Uint8Array([7]), slot: 0, inflight: false, untouched: true, remintsLeft: 1},
  };
  await storage.write({version: 8, installation: 2n, generation: 1n, caller: null, directory: [key],
    streams: {[key]: record}, queue: {}});
  record.next = 9n;
  record.pending!.inflight = true;
  const committed = await storage.read();
  assert.equal(committed?.streams[key].next, 0n, 'mutating the written record must not commit');
  assert.equal(committed?.streams[key].pending?.inflight, false, 'mutating the written pending shell must not commit');
  committed!.streams[key].next = 8n;
  committed!.streams[key].pending!.untouched = false;
  const reread = await storage.read();
  assert.equal(reread?.streams[key].next, 0n, 'mutating a read record without write must not commit');
  assert.equal(reread?.streams[key].pending?.untouched, true, 'mutating a read pending shell without write must not commit');
}
await memoryStorageIsolation();

type SentCall = {stream: {t: bigint; n: bigint}; p: bigint; args: Uint8Array};
const grant = {calls: 0n, byte_count: 0n, share_calls: 16, share_bytes: 262144n};
const welcome: Frame = {tag: 'Welcome', values: [
  caller, 1n, grant, 262144, 262144n, identity.digest, identity.target, identity.n_place, 14000000n, 5184000000n,
  {hi:0n, lo:0n}, 0, {item_bytes: 262132, positions: 64, retained_bytes: 262144n},
]};
function openSocket(captured?: SentCall[], onSend?: () => void): Socket {
  let version = 1n;
  let nextSend = 0n;
  let credit = grant;
  const claims = new Map<bigint, {stream: SentCall['stream']; epoch: bigint; next: bigint}>();
  const emit = (frame: Frame) => {
    const data = Frame.encode(frame);
    queueMicrotask(() => socket.onmessage?.({data}));
  };
  const socket: Socket = {
    binaryType: '', onopen: null, onmessage: null, onclose: null, onerror: null,
    send(data) {
      const frame = Frame.decode(data);
      if (frame.tag === 'Hello') {
        assert.deepEqual(frame.values[0], want);
        emit(welcome);
        want.forEach((_, i) => emit({tag: 'Placed', value: {tag: 'Ready', value: i}}));
      } else if (frame.tag === 'Ping') {
        emit({tag: 'Pong', value: frame.value});
      } else if (frame.tag === 'QueueResume') {
        const {stream, epoch, settled, allocated, pending} = frame.value;
        assert.deepEqual(settled, allocated);
        assert.deepEqual(pending, []);
        const handle = BigInt(claims.size + 1);
        claims.set(handle, {stream, epoch, next: settled.tag === 'Some' ? settled.value + 1n : 0n});
        emit({tag: 'QueueReady', values: [stream, epoch, {tag: 'Owned', values: [handle, settled, settled]}]});
      } else if (frame.tag === 'Window') {
        const [epoch, requested, usedCalls, usedBytes] = frame.values;
        assert.ok(usedCalls >= nextSend);
        nextSend = usedCalls;
        const calls = usedCalls + BigInt(requested.calls), bytes = usedBytes + requested.byte_count;
        if (calls > credit.calls || bytes > credit.byte_count) {
          credit = {...grant, calls: calls > credit.calls ? calls : credit.calls,
            byte_count: bytes > credit.byte_count ? bytes : credit.byte_count};
          emit({tag: 'Credit', values: [epoch, credit]});
        }
      } else if (frame.tag === 'Subscribe') {
        const [id, slot, args] = frame.values;
        assert.equal(id, 0);
        assert.equal(slot, 1);
        assert.deepEqual(args, new Uint8Array());
        const initial = Frame.decode(batch);
        assert.equal(initial.tag, 'Batch');
        version = initial.values[0];
        queueMicrotask(() => socket.onmessage?.({data: batch}));
      } else {
        assert.equal(frame.tag, 'Call');
        onSend?.();
        const [starts] = frame.values;
        assert.equal(starts.length, 1);
        const start = starts[0], send_id = nextSend++;
        if (start.tag === 'StreamStart') {
          const [length, {stream, p, slot, arg}] = start.values;
          assert.equal(slot, 0);
          assert.equal(length, 0);
          assert.deepEqual(arg, new Uint8Array());
          emit({tag: 'Batch', values: [version, {tag:'Holder'}, 0n, [], [{stream, p, outcome: {tag: 'Returned', value: payload}}], [], [], {tag: 'None'}, {tag: 'None'}]});
          return;
        }
        if (start.tag !== 'NumberedStart') assert.fail(`unexpected call start: ${start.tag}`);
        const [length, {handle, epoch, position, slot, arg}] = start.values;
        const claim = claims.get(handle);
        assert.ok(claim);
        assert.equal(epoch, claim.epoch);
        assert.equal(position, claim.next);
        claim.next++;
        assert.equal(slot, 3);
        assert.equal(length, arg.length);
        if (captured) captured.push({stream: claim.stream, p: position, args: arg.slice()});
        else assert.deepEqual(arg, new Uint8Array());
        // The decision's release advances the handle's progress; the write changes no row.
        emit({tag: 'Batch', values: [version, {tag:'Holder'}, 0n, [], [], [], [{
          send_id, handle, epoch, position, result: {tag: 'Decided', value: {tag: 'Returned', value: recoveredPayload}},
        }], {tag: 'None'}, {tag: 'Some', value: {advances: [[handle, {tag: 'Some', value: position}]], due: []}}]});
      }
    },
    close() {},
  };
  queueMicrotask(() => socket.onopen?.());
  return socket;
}

const wireCounts = {callEncodes: 0, batchDecodes: 0, sends: 0};
let logicalWrites = 0;
class CountedNodeStorage extends NodeStorage {
  override async write(...args: Parameters<NodeStorage['write']>) {
    assert.equal(countExchange, false, 'steady-state calls must update lease records without rewriting the installation');
    await super.write(...args);
  }
  override async patch(...args: Parameters<NodeStorage['patch']>) {
    if (countExchange) logicalWrites++;
    return super.patch(...args);
  }
}
const clientFrame = {
  encode(frame: Frame) {
    if (countExchange && frame.tag === 'Call') wireCounts.callEncodes++;
    return Frame.encode(frame);
  },
  decode(bytes: Uint8Array) {
    const frame = Frame.decode(bytes);
    if (countExchange && frame.tag === 'Batch') wireCounts.batchDecodes++;
    return frame;
  },
};
const client = await Client.open({
  url: 'ws://scripted', frame: clientFrame, wants: want, kinds: kind, stubs: stub, identity,
  socket: () => openSocket(undefined, () => { if (countExchange) wireCounts.sends++; }),
  storage: new CountedNodeStorage('state'),
});
try {
  await client.whenReady();
  const api = bind(client);
  // The fixture returns Value(Some(None), 2^53 + 1). The wire call wraps it in Returned.
  const expected: Awaited<ReturnType<typeof api.call.modules.packed_consumer.entries.packed_reply>> = {
    tag: 'Returned', value: {tag: 'Value', values: [{tag: 'Some', value: {tag: 'None'}}, 9007199254740993n]},
  };
  assert.deepEqual(await api.call.modules.packed_consumer.entries.packed_reply(undefined), expected);
  const recovered = {
    tag: 'Returned', value: {tag: 'Ok', value: expected.value},
  };
  assert.deepEqual(await api.call.modules.packed_consumer.entries.packed_recovered(undefined), recovered);
  if (process.argv.includes('--canary-batch')) {
    const warmupCalls = 32;
    const measuredCalls = 128;
    const call = () => api.call.modules.packed_consumer.entries.packed_recovered(undefined);
    for (let i = 0; i < warmupCalls; i++) assert.deepEqual(await call(), recovered);

    const input = createInterface({input: process.stdin})[Symbol.asyncIterator]();
    const originalClone = globalThis.structuredClone;
    let clones = 0;
    const counterSnapshot = () => [
      codecCounts.get(codec.Args3)?.encodes ?? 0,
      codecCounts.get(codec.Result3)?.decodes ?? 0,
      wireCounts.callEncodes, wireCounts.batchDecodes, wireCounts.sends, clones, logicalWrites,
    ];
    const expectedCounts = ['argumentEncodes', 'resultDecodes', 'callEncodes', 'batchDecodes',
                           'sends', 'clones', 'logicalWrites'].map(name => countContract.counts[name]);
    const observed = [];
    const counters = [counterSnapshot()];
    try {
      console.log('READY');
      assert.equal((await input.next()).value, 'start');
      const start = process.hrtime.bigint();
      globalThis.structuredClone = value => { clones++; return originalClone(value); };
      countExchange = true;
      for (let i = 0; i < measuredCalls; i++) {
        observed.push(await call());
        counters.push(counterSnapshot());
      }
      const wallNs = process.hrtime.bigint() - start;
      countExchange = false;
      globalThis.structuredClone = originalClone;
      console.log('SETTLED');
      assert.equal((await input.next()).value, 'verify');
      for (let i = 0; i < measuredCalls; i++) {
        assert.deepEqual(observed[i], recovered);
        assert.deepEqual(counters[i + 1].map((value, field) => value - counters[i][field]),
                         expectedCounts);
      }
      console.log(JSON.stringify({acks: observed.length, warmupCalls, wallNs: wallNs.toString(),
        countsPerCall: counters[1].map((value, field) => value - counters[0][field])}));
    } finally {
      countExchange = false;
      globalThis.structuredClone = originalClone;
      await input.return?.();
    }
  } else {
    const clone = globalThis.structuredClone;
    let clones = 0;
    globalThis.structuredClone = value => { clones++; return clone(value); };
    countExchange = true;
    try {
      assert.deepEqual(await api.call.modules.packed_consumer.entries.packed_recovered(undefined), recovered);
    } finally {
      countExchange = false;
      globalThis.structuredClone = clone;
    }
    const codecOperations = {
      argumentEncodes: codecCounts.get(codec.Args3)?.encodes,
      resultDecodes: codecCounts.get(codec.Result3)?.decodes,
      ...wireCounts,
    };
    const counts = {...codecOperations, clones, logicalWrites};
    console.log(JSON.stringify({...countContract, counts}));
    // The stored intent's own write at submission (CLIENT-SPEC §6 "Stored intents"), then the bind, the send mark and the settlement.
    assert.deepEqual(counts, countContract.counts, 'steady-state packed exchange counts');

    // Raw wire calls own their input bytes on submission.
    const captured: SentCall[] = [];
    const shared = new MemoryStorage();
    const raw = await Client.open({
      url: 'ws://scripted', frame: Frame, wants: want, kinds: kind, identity,
      socket: () => openSocket(captured), storage: shared,
    });
    await raw.whenReady();
    const lease = (await shared.lock('install', false))!;
    const input = Buffer.from([7]);
    const result = raw.call(want[3], input, bytes => bytes);
    input[0] = 99;
    await new Promise(resolve => setImmediate(resolve));
    assert.deepEqual((await shared.read())!.queue, {}, 'a competing installation lease blocks admission');
    assert.equal(captured.length, 0);
    await lease.release();
    assert.equal((await result).tag, 'Returned');
    assert.deepEqual(captured[0]?.args, new Uint8Array([7]), 'mutating submitted args must not alter the wire request');
    await raw.close();

    // A write failed after an earlier commit leaves that earlier committed state intact: the
    // rolled-back in-flight mutation is never half-visible in MemoryStorage.
    const inner = new MemoryStorage();
    let armed = false, writes = 0;
    let committed: Installation | null = null;
    const write = inner.write.bind(inner), patch = inner.patch.bind(inner);
    inner.write = async state => {
      if (!armed) return write(state);
      writes++;
      if (writes === 2) throw new Error('abort write');
      await write(state);
      if (writes === 1) committed = await inner.read();
    };
    inner.patch = async (scope, edits, queue) => {
      if (!armed) return patch(scope, edits, queue);
      writes++;
      if (writes === 2) throw new Error('abort write');
      const result = await patch(scope, edits, queue);
      if (writes === 1) committed = await inner.read();
      return result;
    };
    const aborted = await Client.open({
      url: 'ws://scripted', frame: Frame, wants: want, kinds: kind, identity,
      socket: () => openSocket(), storage: inner,
    });
    await aborted.whenReady();
    armed = true;
    void aborted.call(want[3], new Uint8Array(), bytes => bytes).catch(() => {});
    await new Promise(resolve => setTimeout(resolve, 20));
    assert.ok(committed, 'the first dispatch write should commit before the aborted write');
    assert.deepEqual(await inner.read(), committed, 'aborted write must not expose partial mutations');
    const afterFailure = await inner.lock('install', false);
    assert.ok(afterFailure, 'an aborted commit releases its installation lease');
    await afterFailure.release();
    await aborted.close();
    assert.deepEqual(tables.map(({name, id, owner, kind}) => [name, id, owner, kind]),
      [['items', 1, 0, 'table'], ['by_id', 2, 1, 'index']]);
    type ItemRow = {slot: 'items'; key: bigint; value: {tag: 'None'} | {tag: 'Some'; value: {title: string; done: boolean}}};
    const item: ItemRow = {slot: 'items', key: 9007199254740993n,
      value: {tag: 'Some', value: {title: 'crème', done: true}}};
    const displayed: string[] = [];
    // Previews project stored transact intents only (sdk.md "L3 reconciliation"), so the
    // registered packed_recovered preview runs whatever projection the step below sets.
    let preview: ((projection: Projection) => void) | undefined;
    const adapter = signals(client, {
      previews: {'packed_consumer/packed_recovered': (_args, projection) => preview?.(projection)},
      onError: error => diagnostic(error instanceof Error ? error : new Error(String(error))),
    });
    const sub = await new Promise<Subscription<undefined, {items: ItemRow}, {items: bigint}>>((resolve, reject) => {
      diagnostic = reject;
      const sub = watchItem(adapter, api, item.key, (current, change, text) => {
        if (change.invalidated) return;
        displayed.push(text);
        assert.deepEqual(current.value(), {tag: 'Ready', value: undefined});
        const rows = current.rows('items');
        if (rows.tag !== 'Ready') {
          reject(new Error('completion did not publish the rows'));
          return;
        }
        const item = rows.value[0];
        assert.deepEqual(current.get('items', item.key), {tag: 'Ready', value: item});
        assert.strictEqual(change.rows[0].new, item);
        resolve(current);
      });
      assert.deepEqual(sub.value(), {tag: 'Pending'});
    });
    assert.deepEqual(sub.rows('items'), {tag: 'Ready', value: [item]});
    preview = reopenItem(sub, item.key);
    const reopened = api.call.modules.packed_consumer.entries.packed_recovered(undefined);
    assert.deepEqual(await reopened, recovered);
    assert.deepEqual(displayed, ['crème: done (total: 1)', 'crème: open (total: 1)', 'crème: done (total: 1)']);
    let ran = false;
    preview = projection => {
      if (false) {
        // @ts-expect-error The generated slot's key is a bigint.
        projection.put(sub, 'items', 1, item);
        // @ts-expect-error The generated slot's key is a bigint.
        projection.delete(sub, 'items', 1);
      }
      assert.deepEqual(projection.get(sub, 'items', item.key), item);
      projection.put(sub, 'items', item.key, item);
      projection.value(sub, undefined);
      ran = true;
    };
    const confirmed = api.call.modules.packed_consumer.entries.packed_recovered(undefined);
    assert.deepEqual(await confirmed, recovered);
    assert(ran);
  }
} finally {
  await client.close();
}

// The room: what only the SDK decides. A set() before membership becomes the member's
// first state, a reconnect re-sends the newest one to the new membership, a direct
// send names its peer, and a Part applies joined, states, messages, left in order.
type Sent = Extract<Frame, {tag: 'Set' | 'Send' | 'Subscribe' | 'Unsubscribe'}>;
const sent: Sent[] = [];
const sockets: (Socket & {bufferedAmount: number})[] = [];
const roomSocket = (): Socket => {
  const emit = (frame: Frame) => { const data = Frame.encode(frame); queueMicrotask(() => socket.onmessage?.({data})); };
  const socket: Socket & {bufferedAmount: number} = {
    binaryType: '', bufferedAmount: 0, onopen: null, onmessage: null, onclose: null, onerror: null,
    send(data) {
      const frame = Frame.decode(data);
      if (frame.tag === 'Hello') {
        emit(welcome);
        want.forEach((_, i) => emit({tag: 'Placed', value: {tag: 'Ready', value: i}}));
      } else if (frame.tag === 'Ping') {
        emit({tag: 'Pong', value: frame.value});
      } else if (frame.tag === 'Set' || frame.tag === 'Send' || frame.tag === 'Subscribe' || frame.tag === 'Unsubscribe') {
        sent.push(frame);
        if (frame.tag === 'Subscribe') {
          const [id, slot] = frame.values;
          assert.equal(slot, 2);
          emit({tag: 'SendCredit', value: 1n});
          emit({tag: 'Batch', values: [1n, {tag:'Holder'}, 0n, [{tag: 'Complete', values: [id, codec.Value2.encode({tag: 'Join'}), [], []]}], [], [], [], {tag: 'None'}, {tag: 'None'}]});
        }
      }
    },
    close() {},
  };
  sockets.push(socket);
  queueMicrotask(() => socket.onopen?.());
  return socket;
};
const live = ({sub, seat, ...fields}: Partial<RoomUpdate> & {sub: number; seat?: {tag: 'None'} | {tag: 'Some'; value: number}}): Frame => {
  const update: RoomUpdate = {
    incarnation: [1n, 2n], revision: 1n, snapshot: true,
    joined: [], states: [], msgs: [], left: [], gap: 0, lost: 0, ...fields,
  };
  return {tag: 'Live', value: [seat ? {tag: 'Complete', values: [sub, seat, update]} : {tag: 'Delta', values: [sub, update]}]};
};
const deliver = async (frame: Frame) => {
  sockets.at(-1)!.onmessage?.({data: Frame.encode(frame)});
  await new Promise(resolve => setTimeout(resolve, 0));
};
const pacing = {'host.sdk.room_check_ms': 7, 'host.sdk.pending_byte_threshold': 19};
for (const settings of [
  {'host.sdk.room_check_ms': 0}, {'host.sdk.room_check_ms': 2147483648},
  {'host.sdk.pending_byte_threshold': 0}, {'host.sdk.pending_byte_threshold': 2 ** 53},
  {'host.sdk.room_check_ms': 1.5},
  Object.assign({}, {recheckMs: 7}) as Partial<typeof pacing>, {...pacing, recheckMs: 7},
]) {
  await assert.rejects(Client.open({settings, url: '', frame: Frame,
    wants: want, kinds: kind, storage: new MemoryStorage()}), /SDK client settings:/);
}
const scheduled: number[] = [];
const roomClient = await Client.open({
  settings: pacing,
  url: 'ws://scripted', frame: Frame, wants: want, kinds: kind, identity, socket: roomSocket, storage: new NodeStorage('room-state'),
  clock: {now: () => performance.now(), random: () => 0, set: (fn, ms) => { scheduled.push(ms); return setTimeout(fn, ms); }, clear: id => clearTimeout(id as never)},
});
try {
  await roomClient.whenReady();
  const api = bind(roomClient);
  const lost: number[] = [], heard: string[] = [], seatEvents: string[] = [], peerSeat: string[] = [];
  const roster = (peers: ReturnType<typeof room.peers>) =>
    [...peers].map(([id, p]) => `${id}:${p.state ? `${p.state.x},${p.state.y}` : '-'}`).join(' ');
  const room = api.room.modules.packed_consumer.entries.packed_room(undefined, {
    onLost: n => lost.push(n),
    onSeat: (self, previous) => seatEvents.push(`${previous ?? 'none'}>${self ?? 'none'}`),
    onPeers: (peers, change) => {
      heard.push(`${change.renewed ? 'roster' : 'peers'} ${roster(peers)}`);
      peerSeat.push(`${change.renewed ? 'renewed' : 'continued'}:${change.selfChanged ? 'self-changed' : 'self-same'}`);
    },
    onMessage: (from, note, direct) => heard.push(`${from} ${direct ? 'direct' : 'room'} ${note.tag} ${roster(room.peers())}`),
  });
  const waitFor = async (done: () => boolean) => {
    for (let i = 0; i < 100 && !done(); i++) await new Promise(resolve => setTimeout(resolve, 1));
    assert(done());
  };
  await waitFor(() => room.value().tag !== 'Pending');
  assert.deepEqual(room.value(), {tag: 'Ready', value: {tag: 'Join'}});
  const first = (sent[0] as Extract<Sent, {tag: 'Subscribe'}>).values[0];
  room.set({x: 1, y: 2});
  room.set({x: 3, y: 4});
  room.send({tag: 'Ping', value: 1n});
  assert.equal(room.self, undefined);
  assert.deepEqual(lost, [1]);
  assert.equal(sent.length, 1, 'nothing room-bound is sent before membership');
  // @ts-expect-error A room's state is its registered State type.
  if (false) room.set({x: 'left'});
  assert.throws(() => room.send({tag: 'Text', value: 'x'.repeat(64)}), RangeError);

  await deliver(live({sub: first, seat: {tag: 'Some', value: 5}, joined: [[5, caller]]}));
  assert.equal(room.self, 5);
  assert.deepEqual(sent.slice(1), [{tag: 'Set', values: [first, {tag: 'Some', value: codec.State2.encode({x: 3, y: 4})}]}]);

  sockets.at(-1)!.bufferedAmount = 20;
  const pending = sent.length;
  room.send({tag: 'Ping', value: 3n});
  room.set({x: 4, y: 5});
  assert.deepEqual(lost, [1, 1]);
  assert.equal(sent.length, pending);
  assert.equal(scheduled.at(-1), 7);
  sockets.at(-1)!.bufferedAmount = 18;
  await waitFor(() => sent.length > pending);
  assert.deepEqual(sent.at(-1), {tag: 'Set', values: [first, {tag: 'Some', value: codec.State2.encode({x: 4, y: 5})}]});
  room.send({tag: 'Text', value: 'hi'}, 7);
  assert.deepEqual(sent.at(-1), {tag: 'Send', values: [first, {tag: 'Some', value: 7}, codec.Message2.encode({tag: 'Text', value: 'hi'})]});
  // The session's one send credit is spent, so the next message is not written until the server returns it.
  room.send({tag: 'Text', value: 'no'}, 7);
  assert.deepEqual(lost, [1, 1, 1]);
  assert.equal(sent.at(-1)!.tag, 'Send');
  assert.equal(sent.filter(frame => frame.tag === 'Send').length, 1);
  await deliver({tag: 'SendCredit', value: 2n});
  room.send({tag: 'Text', value: 'ok'}, 7);
  assert.equal(sent.filter(frame => frame.tag === 'Send').length, 2);
  await deliver(live({sub: first, joined: [[7, caller]], states: [[7, {tag: 'Some', value: codec.State2.encode({x: 8, y: 9})}]],
    msgs: [[7, true, codec.Message2.encode({tag: 'Ping', value: 2n})]], left: [7]}));
  assert.deepEqual(heard, ['roster 5:-', '7 direct Ping 5:- 7:8,9', 'peers 5:-']);

  // A new session: the old membership ends, the room resubscribes under a fresh id, and the
  // newest set() reaches the new membership once its `you` arrives.
  room.set({x: 6, y: 7});
  const before = sent.length;
  sockets.at(-1)!.onclose?.({code: 1006});
  await waitFor(() => sent.slice(before).some(f => f.tag === 'Subscribe'));
  assert.equal(room.self, undefined);
  assert.deepEqual(seatEvents, ['none>5', '5>none'], 'ending the session reports the lost seat');
  assert.equal(room.peers().size, 0, 'session loss clears the roster');
  const again = sent.slice(before).find(f => f.tag === 'Subscribe') as Extract<Sent, {tag: 'Subscribe'}>;
  assert(again.values[0] > first);
  await deliver(live({sub: again.values[0], seat: {tag: 'Some', value: 6}, joined: [[6, caller]]}));
  assert.equal(room.self, 6);
  assert.deepEqual(seatEvents, ['none>5', '5>none', 'none>6'], 'rejoining with a new peer id reports the new seat');
  assert.deepEqual(peerSeat, ['renewed:self-changed', 'continued:self-same', 'renewed:self-changed']);
  assert.deepEqual(heard.at(-1), 'roster 6:-');
  assert.deepEqual(sent.at(-1), {tag: 'Set', values: [again.values[0], {tag: 'Some', value: codec.State2.encode({x: 6, y: 7})}]});
  room.leave();
  await waitFor(() => sent.at(-1)?.tag === 'Unsubscribe');
  assert.deepEqual(sent.at(-1), {tag: 'Unsubscribe', value: again.values[0]});

  // Roster identity (webrtc RTC-8, RUNNER-SPEC Incarnation and revision), by hand: a roster
  // starts at revision 1 and each admission or removal adds 1. The two little-endian words
  // carry the 16 incarnation bytes in order.
  const a: [bigint, bigint] = [0x0807060504030201n, 0x100f0e0d0c0b0a09n], aHex = '0102030405060708090a0b0c0d0e0f10';
  const b: [bigint, bigint] = [0xf0n, 0x0fn << 56n], bHex = 'f000000000000000000000000000000f';
  const other = {issuer: 2, subject: new Uint8Array(16).fill(3)};
  const changes: string[] = [];
  const life = api.room.modules.packed_consumer.entries.packed_room(undefined, {
    onPeers: (peers, c) => changes.push(`${c.incarnation === aHex ? 'A' : c.incarnation === bHex ? 'B' : '?'}@${c.revision ?? '-'}`
      + `${c.renewed ? ' renewed' : ''} +${c.joined} -${c.left} ~${c.set} [${roster(peers)}]`),
  });
  const subscribed = async (after: number) => {
    await waitFor(() => sent.slice(after).some(f => f.tag === 'Subscribe'));
    return (sent.slice(after).find(f => f.tag === 'Subscribe') as Extract<Sent, {tag: 'Subscribe'}>).values[0];
  };
  const reconnect = async () => { const at = sent.length; sockets.at(-1)!.onclose?.({code: 1006}); return subscribed(at); };
  let id = await subscribed(sent.length - 1);
  const s11 = {tag: 'Some' as const, value: codec.State2.encode({x: 1, y: 1})};
  await deliver(live({sub: id, seat: {tag: 'Some', value: 1}, incarnation: a, revision: 2n, joined: [[1, caller]]}));
  await deliver(live({sub: id, incarnation: a, revision: 3n, joined: [[2, other]], states: [[2, s11]]}));
  await deliver(live({sub: id, incarnation: a, revision: 4n, joined: [[3, other]]}));
  await deliver(live({sub: id, incarnation: a, revision: 5n, left: [3]}));
  assert.deepEqual([life.incarnation, life.revision, life.self], [aHex, 5n, 1]);
  assert.deepEqual(changes, ['A@2 renewed +1 - ~ [1:-]', 'A@3 +2 - ~2 [1:- 2:1,1]', 'A@4 +3 - ~ [1:- 2:1,1 3:-]', 'A@5 + -3 ~ [1:- 2:1,1]']);

  // The same incarnation across a reconnect: during the gap the relay removed admission 1
  // (6) and admitted this client as 4 (7). A two-Part image rebuilds the cleared roster.
  changes.length = 0;
  id = await reconnect();
  assert.deepEqual([life.self, life.incarnation, life.revision, roster(life.peers())], [undefined, undefined, undefined, '']);
  await deliver(live({sub: id, seat: {tag: 'Some', value: 4}, incarnation: a, revision: 7n, snapshot: false,
    joined: [[2, other], [4, caller]], states: [[2, s11]]}));
  assert.equal(life.revision, undefined, 'an image is partial until its snapshot');
  assert.deepEqual(roster(life.peers()), '2:1,1 4:-');
  await deliver(live({sub: id, incarnation: a, revision: 7n}));
  assert.deepEqual([life.self, life.incarnation, life.revision], [4, aHex, 7n]);
  assert.deepEqual(life.peers().get(2)!.caller, other);
  assert.deepEqual(changes, ['A@- renewed +2,4 - ~2 [2:1,1 4:-]', 'A@7 + - ~ [2:1,1 4:-]']);

  // A new incarnation: the room emptied during the gap and a different admission holds
  // peer 2 again. The roster is replaced, never merged; revision 3 is two admissions.
  changes.length = 0;
  id = await reconnect();
  await deliver(live({sub: id, seat: {tag: 'Some', value: 1}, incarnation: b, revision: 3n,
    joined: [[1, caller], [2, caller]]}));
  assert.deepEqual([life.self, life.incarnation, life.revision], [1, bHex, 3n]);
  assert.deepEqual(changes, ['B@3 renewed +1,2 - ~ [1:- 2:-]']);

  // Spoke (sdk.md Rooms), by hand: Spoke 3 joins and leaves (private, 4 and 5). Regranted
  // Spoke, this client's image carries the public count only: 1 + two admissions + its own
  // removal = 4, below the 5 it saw as Join. set() is stored, and written once Join returns.
  const regrant = (tag: 'Spoke' | 'Join', version: bigint) =>
    deliver({tag: 'Batch', values: [version, {tag:'Holder'}, 0n, [{tag: 'Complete', values: [id, codec.Value2.encode({tag}), [], []]}], [], [], [], {tag: 'None'}, {tag: 'None'}]});
  await deliver(live({sub: id, incarnation: b, revision: 4n, joined: [[3, other]]}));
  await deliver(live({sub: id, incarnation: b, revision: 5n, left: [3]}));
  await regrant('Spoke', 2n);
  assert.deepEqual(life.value(), {tag: 'Ready', value: {tag: 'Spoke'}});
  await deliver(live({sub: id, seat: {tag: 'Some', value: 4}, incarnation: b, revision: 4n,
    joined: [[2, caller]]}));
  assert.deepEqual([life.self, life.revision, roster(life.peers())], [4, 4n, '2:-']);
  const spoked = sent.length;
  life.set({x: 9, y: 9});
  assert.equal(sent.length, spoked, 'a Spoke membership never writes Set');
  await regrant('Join', 3n);
  await deliver(live({sub: id, seat: {tag: 'Some', value: 5}, incarnation: b, revision: 9n,
    joined: [[2, caller], [5, caller]]}));
  assert.equal(life.self, 5);
  assert.deepEqual(sent.at(-1), {tag: 'Set', values: [id, {tag: 'Some', value: codec.State2.encode({x: 9, y: 9})}]});
  life.leave();
} finally {
  await roomClient.close();
}
