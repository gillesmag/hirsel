// Real socket laws. Run against a fresh place for each selector.
import {Frame, subprotocol} from '../../../crates/hirsel-sdk/client/protocol/frame.js';
import assert from 'node:assert/strict';
import {randomBytes} from 'node:crypto';
import {request} from 'node:http';
import {mkdtemp, rm} from 'node:fs/promises';
import {tmpdir} from 'node:os';
import {setTimeout as pause} from 'node:timers/promises';
import {join, resolve} from 'node:path';
import {pathToFileURL} from 'node:url';
import {loadRuntime} from '../runner/tests/client.mjs';

const [name, origin, generated] = process.argv.slice(2);
const url = new URL('/hirsel', origin);
url.protocol = 'ws:';
const imported = file => import(pathToFileURL(resolve(generated, file)).href);
const {values, keys, Payload1} = await imported('codec.js');
const {want, kind, identity, bind} = await imported('entries.js');
const sockets = new Set();

const none = {tag: 'None'};
const oneCall = {calls: 1, byte_count: 64n, head_bytes: 64};
// The Hello of a client with nothing queued. It is granted no credit, so it never holds
// excess to forfeit (RUNNER-SPEC §3.1 "Abuse and forfeit").
const noCalls = {calls: 0, byte_count: 0n, head_bytes: 0};

// A credential rides the upgrade as one `hirsel.bearer.` subprotocol entry in unpadded
// base64url (RUNNER-SPEC "Upgrade credential").
async function openSocket(credential, authorization) {
  const protocols = credential
    ? [subprotocol, 'hirsel.bearer.' + Buffer.from(credential).toString('base64url')] : [subprotocol];
  const socket = new WebSocket(url, authorization === undefined
    ? protocols : {protocols, headers: {Authorization: authorization}});
  sockets.add(socket);
  socket.binaryType = 'arraybuffer';
  await new Promise((ready, reject) => {
    socket.addEventListener('open', ready, {once: true});
    socket.addEventListener('error', reject, {once: true});
  });
  return socket;
}

async function raw(credential = randomBytes(16), entries = want, demand = oneCall, authorization) {
  const socket = await openSocket(credential, authorization);
  const queue = [];
  let wake;
  let creditWake;
  let credit;
  let sentCalls = 0n;
  let sentBytes = 0n;
  let closed = false;
  const push = event => {
    queue.push(event);
    wake?.();
  };
  socket.addEventListener('message', event => {
    const frame = Frame.decode(new Uint8Array(event.data));
    if (frame.tag === 'Credit') {
      credit = frame.values[1];
      creditWake?.();
      return;
    }
    if (frame.tag === 'Welcome') credit = frame.values[2];
    if (frame.tag === 'Batch' && frame.values[7].tag === 'Some') {
      credit = frame.values[7].value;
      creditWake?.();
    }
    push(frame);
  });
  socket.addEventListener('close', event => {
    closed = true;
    creditWake?.();
    push({tag: 'Close', value: event.code});
  });
  const send = frame => socket.send(Frame.encode(frame));
  const next = async () => {
    while (!queue.length) await new Promise(ready => { wake = ready; });
    wake = undefined;
    return queue.shift();
  };
  const spendCall = async size => {
    const need = BigInt(size);
    while (!closed && (sentCalls + 1n > credit.calls || sentBytes + need > credit.byte_count)) {
      await new Promise(ready => { creditWake = ready; });
    }
    assert(!closed, 'socket closed before granting call credit');
    sentCalls++;
    sentBytes += need;
  };
  send({tag: 'Hello', values: [entries, demand, none]});
  return {socket, send, next, spendCall};
}

async function welcome(credential, entries = want, demand = oneCall) {
  const client = await raw(credential, entries, demand);
  const answer = await client.next();
  assert.equal(answer.tag, 'Welcome');
  const slots = [];
  for (const _ of entries) {
    const placed = await client.next();
    assert.equal(placed.tag, 'Placed');
    assert.equal(placed.value.tag, 'Ready');
    slots.push(placed.value.value);
  }
  const stream = {t: answer.values[8], n: randomBytes(8).readBigUInt64LE()};
  return {...client, slots, stream};
}

async function call(client, p, bit) {
  const arg = values.u32.encode(bit);
  await client.spendCall(48 + arg.byteLength);
  client.send({tag: 'Call', values: [[{tag: 'StreamStart', values: [arg.byteLength, {stream: client.stream, p,
    slot: client.slots[0], deadline_ms: 30000, arg, trace: none}]}], []]});
}

async function image(client, sub) {
  client.send({tag: 'Subscribe', values: [sub, client.slots[1], values.unit.encode(undefined), none, none, none]});
  for (;;) {
    const update = await client.next();
    assert.equal(update.tag, 'Batch');
    const group = update.values[3].find(g => g.tag === 'Complete' && g.values[0] === sub);
    if (!group) continue;
    assert.deepEqual(group.values[1], new Uint8Array());
    const result = new Uint8Array(125000);
    for (const row of group.values[2]) {
      if (row.value.tag !== 'Some') continue;
      const start = keys.u32.decode(row.key.subarray(4)) * 64;
      result.set(values.bytes.decode(row.value.value).subarray(0, result.length - start), start);
    }
    return result;
  }
}

async function toggle_smoke() {
  const runtime = await loadRuntime();
  const state = await mkdtemp(join(tmpdir(), 'checkbox-client-'));
  const credential = randomBytes(16);
  let client;
  try {
    client = await runtime.Client.open({url: url.href, frame: Frame, wants: want, kinds: kind, identity, credential: async () => credential,
      storage: new runtime.NodeStorage(state)});
    await client.whenReady();
    const api = bind(client);
    let established;
    const complete = new Promise(resolve => { established = resolve; });
    const events = [];
    const sub = api.subscribeDecoded.modules.main.entries.board(undefined);
    client.observe(unit => {
      if (unit.tag !== 'Batch') return;
      if (unit.content.some(({handle, change}) => handle === sub.id && change.replaced)) established();
      for (const {handle, occurrence} of unit.events) if (handle === sub.id) {
        events.push({...occurrence, chunk: sub.get('chunks', 0).value.value.value[0]});
      }
    });
    await complete;
    const {toggle} = api.call.modules.main.entries;
    assert.deepEqual(await toggle(3), {tag: 'Returned', value: {tag: 'Ok', value: true}});
    // v1 is the empty board, v2 the ordered queue's genesis header (STORE-SPEC "An ordered
    // queue first claims its stream"), v3 the toggle; its event precedes its reply (rule 9).
    assert.equal(events[0].version, 3n);
    assert.deepEqual(events, [{version: 3n, order: 0, payload: {index: 3, checked: true}, chunk: 8}]);
    const valid = {tag: 'Returned', value: {tag: 'Ok', value: true}};
    const invalid = {tag: 'Refused', value: {tag: 'Malformed', value: {kind: 6, at: 0n}}};
    for (const [index, expected] of [[0, valid], [999999, valid], [1000000, invalid], [0xffffffff, invalid]]) {
      const {toggle} = bind({call(entry, encoded, decode, options) {
        const rawInput = values.u32.encode(index);
        assert.deepEqual(encoded, rawInput);
        return client.call(entry, rawInput, decode, options);
      }}).call.modules.main.entries;
      assert.deepEqual(await toggle(index), expected);
    }
    const {parse_decimal} = api.call.modules.main.entries;
    for (const [input, value] of [
      ['18446744073709551615', {tag: 'Ok', value: 18446744073709551615n}],
      ['18446744073709551616', {tag: 'Error', value: {tag: 'OutOfRange'}}],
      ['', {tag: 'Error', value: {tag: 'Empty'}}],
      ['12x', {tag: 'Error', value: {tag: 'Invalid', value: 2n}}],
    ]) {
      assert.deepEqual(await parse_decimal(input), {tag: 'Returned', value});
    }
    console.log('8 Place invocations: 4 raw toggle arguments and 4 decimal strings');
  } finally {
    await client?.close();
    await runtime.dispose();
    await rm(state, {force: true, recursive: true});
  }
}

async function bit_pixels() {
  const client = await welcome();
  const expected = new Uint8Array(125000);
  let p = 0n;
  for (const [index, offset, mask] of [[0, 0, 1], [7, 0, 128], [8, 1, 1],
    [511, 63, 128], [512, 64, 1], [999999, 124999, 128]]) {
    await call(client, p, index);
    const batch = await client.next();
    assert.equal(batch.tag, 'Batch');
    assert.deepEqual(batch.values[4], [{stream: client.stream, p, outcome: {
      tag: 'Returned', value: Uint8Array.of(0, 0, 0, 0, 1),
    }}]);
    expected[offset] ^= mask;
    assert.deepEqual(await image(client, Number(p)), expected);
    p++;
  }
}

async function bearer_binding() {
  const credential = Buffer.from('checkbox-legacy!');
  const savedCaller = {issuer: 2, subject: Uint8Array.from(Buffer.from('ae90d0b7b8708922145eabaea91780c4', 'hex'))};
  const browser = await raw(credential, [], noCalls);
  const native = await raw(null, [], noCalls, 'Bearer ' + credential.toString('hex'));
  for (const peer of [browser, native]) {
    const answer = await peer.next();
    assert.equal(answer.tag, 'Welcome');
    assert.deepEqual(answer.values[0], savedCaller);
    peer.socket.close();
  }
  for (const [token, authorization] of [
    [null, undefined],
    [null, 'Basic abcdefghij'],
    [null, 'Bearer 123456789'],
    [null, 'Bearer ' + '0'.repeat(31)],
    [null, 'Bearer ' + '0'.repeat(31) + 'z'],
    [Buffer.alloc(15), undefined],
    [Buffer.alloc(17), undefined],
  ]) {
    const refused = await raw(token, [], noCalls, authorization);
    assert.deepEqual(await refused.next(), {tag: 'Close', value: 1008});
  }
}

async function toggle_no_rerun() {
  const credential = randomBytes(16);
  const subscribers = await Promise.all(Array.from({length: 8}, () => welcome(credential)));
  const callPeer = await welcome();
  const sub = 1;
  const initialRuns = await Promise.all(subscribers.map(async (peer) => {
    peer.send({tag: 'Subscribe', values: [sub, peer.slots[1], values.unit.encode(undefined), none, none, none]});
    const initial = await peer.next();
    assert.equal(initial.tag, 'Batch');
    const rows = initial.values[3][0].values[2];
    const marker = {slot: 0, key: new Uint8Array(), value: none};
    assert.deepEqual(initial.values[3], [{tag: 'Complete', values: [sub, new Uint8Array(),
      rows.length ? [marker] : [], []]}]);
    return rows.length;
  }));
  assert.equal(initialRuns.reduce((a, b) => a + b, 0), 1, 'the eight subscriptions share one initial query');
  let reruns = 0;
  for (let i = 0; i < 1000; i++) {
    const start = performance.now();
    const p = BigInt(i);
    const checked = i % 2 === 0;
    await call(callPeer, p, 3);
    const response = await callPeer.next();
    assert.equal(response.tag, 'Batch');
    assert.deepEqual(response.values[4], [{stream: callPeer.stream, p, outcome: {
      tag: 'Returned', value: Uint8Array.of(0, 0, 0, 0, Number(checked)),
    }}]);
    await Promise.all(subscribers.map(async (peer) => {
      const update = await peer.next();
      assert.equal(update.tag, 'Batch');
      assert.equal(update.values[0], response.values[0]);
      const group = update.values[3].find(group => group.values[0] === sub);
      assert.equal(group.tag, 'Delta');
      const [, value, rows, events] = group.values;
      assert.deepEqual(value, none);
      assert.deepEqual(events.map(({order, payload}) => ({order, payload: Payload1.decode(payload)})),
        [{order: 0, payload: {index: 3, checked}}]);
      const boardRows = rows.filter(row => row.key.length > 0);
      reruns += rows.length - boardRows.length;
      const chunk = new Uint8Array(64);
      chunk[0] = checked ? 8 : 0;
      assert.equal(boardRows.length, 1);
      assert.equal(keys.u32.decode(boardRows[0].key.subarray(4)), 0);
      assert.deepEqual(values.bytes.decode(boardRows[0].value.value), chunk);
    }));
    await pause(Math.max(0, 50 - (performance.now() - start)));
  }
  assert.equal(reruns, 0, 'durable toggles should not rerun the shared board query');
  console.log('1 shared board query for 8 subscriptions and 1,000 durable toggles');
}

function upgradeStatus() {
  return new Promise((finish, reject) => {
    const upgrade = request(new URL('/hirsel', origin), {headers: {
      Connection: 'Upgrade', Upgrade: 'websocket', 'Sec-WebSocket-Version': '13',
      'Sec-WebSocket-Key': randomBytes(16).toString('base64'), 'Sec-WebSocket-Protocol': subprotocol,
    }}, response => {
      response.resume();
      finish(response.statusCode);
    });
    upgrade.on('upgrade', (response, socket) => { socket.destroy(); finish(response.statusCode); });
    upgrade.on('error', reject);
    upgrade.end();
  });
}

// Every held socket must still be open when the probe is answered: with one gone, a 101
// is the right answer and a 503 proves nothing about the limit.
async function refusedWhileHeld(held, what) {
  const status = await upgradeStatus();
  const open = held.filter(socket => socket.readyState === WebSocket.OPEN).length;
  assert.equal(open, held.length, `${held.length - open} ${what} left before the probe (status ${status})`);
  assert.equal(status, 503);
}

// The owners ask for no call credit. The place's call window (4,096 calls by default)
// cannot give 10,000 owners a call each, and an owner that keeps unused credit above its
// share is closed with 1013 after place.call_window.reclaim_delay_ms.
async function owner_limit_503() {
  const held = [];
  for (let owner = 0; owner < 10000; owner++) {
    try {
      held.push((await welcome(undefined, [], noCalls)).socket);
    } catch (error) {
      throw new Error(`only ${owner} owners welcomed`, {cause: error});
    }
  }
  await refusedWhileHeld(held, 'owners');
}

// A socket that has upgraded and sent no Hello holds a pending slot until socket.hello_ms.
async function pending_limit_503() {
  const held = [];
  for (let pending = 0; pending < 1024; pending++) held.push(await openSocket());
  await refusedWhileHeld(held, 'pending sockets');
}

const laws = {bearer_binding, toggle_smoke, bit_pixels, toggle_no_rerun, owner_limit_503, pending_limit_503};
try {
  assert(laws[name], `unknown law: ${name}`);
  await laws[name]();
  console.log(`PASS ${name}`);
} finally {
  for (const socket of sockets) socket.close();
}
