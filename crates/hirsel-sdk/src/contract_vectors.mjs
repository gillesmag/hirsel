import assert from 'node:assert/strict';
import {Frame} from './protocol/frame.js';
import {bind, stub, want} from './entries.js';
import {openPlace} from './place.js';
import {StepInput, StepEffect, PullResult, clientContractDigest} from './protocol/step.js';
import {readFileSync} from 'node:fs';

assert.equal(typeof openPlace, 'function');

function vector(codec, value, hex) {
  const bytes = Uint8Array.from(Buffer.from(hex.replaceAll(' ', ''), 'hex'));
  assert.deepEqual(codec.encode(value), bytes);
  assert.deepEqual(codec.decode(bytes), value);
  for (let n = 0; n < bytes.length; ++n) assert.throws(() => codec.decode(bytes.slice(0, n)));
  assert.throws(() => codec.decode(new Uint8Array([...bytes, 0])));
}

// A getter can invoke the same codec while the outer writer holds a partial frame.
let inner;
const outer = Frame.encode({tag:'Ping', get value() {
  inner = Frame.encode({tag:'Pong', value:99n});
  return 42n;
}});
assert.throws(() => Frame.encode({tag:'Ping', get value() { throw Error('stop'); }}), /stop/);
Frame.encode({tag:'Ping', value:0n});
assert.equal(Buffer.from(outer).toString('hex'), '110000002a00000000000000');
assert.equal(Buffer.from(inner).toString('hex'), '120000006300000000000000');

// Hello's one Want must carry the exact identity and u64 fingerprints of the
// event in the v2 manifest. Session hooks add no callable Want.
const identity = Buffer.from('\x03app@1/main/board(take u64)->u64').toString('hex');
vector(Frame, {tag:'Hello',values:[[want[0]],{calls:0,byte_count:0n,head_bytes:0},{tag:'None'}]},
  '00000000 01000000 20000000 ' + identity
  + ' 3094f3da2a0e9b67 86d4db36fb9f16cb 00000000 00000000 0000000000000000 00000000 00000000');

// runner.Frame.Reset(version, Holder, age_ms, [], [LocalDone(id, Returned(Bytes))], []).
const reset = {tag:'Reset', values:[12n, {tag:'Holder'}, 0n, [], [{id:9n, outcome:{tag:'Returned', value:Uint8Array.of(42)}}], []]};
const resetBytes = '08000000 0c00000000000000 00000000 0000000000000000 00000000 01000000 0900000000000000 00000000 01000000 2a 00000000';
vector(Frame, reset, resetBytes);
// CLIENT-SPEC step schema: Received(attempt, Frame) and an operation-tagged Send.
vector(StepInput, {tag:'Received', values:[3n, reset]}, '01000000 0300000000000000 ' + resetBytes);
vector(StepEffect, {operation:5n, request:{tag:'Send',value:{tag:'Unsubscribe',value:17}}},
  '0500000000000000 01000000 03000000 11000000');
vector(PullResult, {tag:'NeedBudget', value:{bytes:40n, work:7n}}, '01000000 2800000000000000 0700000000000000');
assert.throws(() => Frame.decode(Uint8Array.of(255,255,255,255)));
assert.throws(() => StepInput.decode(Uint8Array.of(255,255,255,255)));
// The package metadata and the step module name one qualified contract.
assert.match(clientContractDigest, /^[0-9a-f]{64}$/);
assert.equal(JSON.parse(readFileSync('protocol/package.json')).clientContractDigest, clientContractDigest);

// Generated bindings decode the branch marker independently of HTTP status
// and of the durable client's delivery verdict.
const {bindHttp, bindDirectHttp, httpBindings} = await import('../place-http/http.js');
const {sendHttp, httpVerdict} = await import('../client/delivery.js');
const endpoint = 'https://example.test';
let response;
const fetch = async () => response();
const caller = {issuer: 7, subject: Uint8Array.of(65)};
const id = {t: 1n, n: 2n};
const options = {url: endpoint, fetch};
const stream = bindHttp({
  async callHttp(_want, request) {
    const attempt = await sendHttp(options, undefined, request, id, 0n, caller, new AbortController().signal);
    assert.equal(httpVerdict(attempt, attempt.refusal).tag, 'Committed');
    return {tag: 'Returned', value: attempt};
  },
}, options);
const keyed = bindDirectHttp(options);

for (const [status, call, headers] of [
  [500, stream.stream500, {'Idempotent-Outcome': 'committed', 'Idempotent-Replayed': 'true'}],
  [503, stream.stream503, {'Idempotent-Outcome': 'committed'}],
  [500, keyed.keyed500, {}],
  [503, keyed.keyed503, {}],
]) {
  const body = '{"fault":"raised","kind":7}';
  response = () => new Response(body, {status, headers: {...headers, 'Hirsel-Result': 'error'}});
  const returned = await call(undefined);
  assert.equal(returned.applicationError, true);
  assert.equal(returned.replayed, headers['Idempotent-Replayed'] === 'true');
  assert.deepEqual(returned.value, {tag: 'Error', value: {fault: 'raised', kind: 7}});
  assert.equal(returned.error, undefined);
  response = () => new Response(body, {status, headers});
  const failed = await call(undefined);
  assert.equal(failed.applicationError, false);
  assert.deepEqual(failed.error, {tag: 'Fault', code: 'raised'});
  assert.equal(failed.value, undefined);
  response = () => new Response('"9"', {status: 202, headers});
  assert.deepEqual((await call(undefined)).value, {tag: 'Ok', value: 9n});
}
response = () => new Response(null, {status: 503, headers: {'Retry-After': '1'}});
assert.deepEqual((await keyed.keyed503(undefined)).error, {tag: 'Unavailable'});
response = () => new Response('null', {status: 503, headers: {'Hirsel-Result': 'error'}});
const uncommitted = await sendHttp(options, undefined, {path: '/stream503'}, id, 0n, caller, new AbortController().signal);
assert.equal(uncommitted.applicationError, true);
assert.deepEqual(httpVerdict(uncommitted, undefined), {tag: 'Retry', proven: false});

// A reopened pending record sends its saved media with the exact body text.
const {CorruptState, decodeState, encodeState, fresh, streamHex} = await import('../client/persistence.js');
const formMedia = 'application/x-www-form-urlencoded';
const formArgs = {count: 9007199254740993n, names: ['a+b', ' ', '', '&=%é'], note: {tag: 'None'}};
const encodedForm = 'count=9007199254740993&names=a%2Bb&names=+&names=&names=%26%3D%25%C3%A9';
assert.deepEqual(httpBindings.form.request(formArgs), {path: '/form', body: encodedForm, contentType: formMedia});
const directForm = bindDirectHttp({url: endpoint, fetch: async (url, init) => {
  assert.equal(url.pathname, '/form');
  assert.equal(init.method, 'POST');
  assert.equal(init.headers.get('Content-Type'), formMedia);
  assert.equal(init.body, encodedForm);
  return new Response('"9"', {status: 200});
}});
assert.equal((await directForm.form(formArgs)).value, 9n);

const pendingRequest = {path: '/.hirsel/op/form', body: 'name=a%2Bb&name=', contentType: formMedia};
const installation = fresh(1n);
const lane = streamHex(id);
installation.directory.push(lane);
installation.streams[lane] = {
  id, caller, next: 0n, retired: false, minter: 1n, sent: true,
  pending: {p: 0n, intent: 1n, order: 0n, want: want[0], args: new Uint8Array(), slot: 0,
    http: pendingRequest, inflight: true, untouched: false, remintsLeft: 1},
};
const reopenedRequest = decodeState(encodeState(installation)).streams[lane].pending.http;
await sendHttp({url: endpoint, fetch: async (_url, init) => {
  assert.equal(init.headers.get('Content-Type'), formMedia);
  assert.equal(init.body, 'name=a%2Bb&name=');
  return new Response(null, {status: 200});
}}, undefined, reopenedRequest, id, 0n, caller, new AbortController().signal);
pendingRequest.contentType = 'text/plain';
assert.throws(() => decodeState(encodeState(installation)), CorruptState);

// Every HTTP transport confines generated routes to the selected Place before sending credentials.
const {makeHttpBinding} = await import('../place-http/http.js');
const {subscribeHttp} = await import('../client/http-subscribe.js');
const {ClientError} = await import('../client/live.js');
const routes = [
  ['/items', 'https://example.test/place/selected/items'],
  ['items', 'https://example.test/place/selected/items'],
  ['/items?q=%2F', 'https://example.test/place/selected/items?q=%2F'],
  ['../sibling/items'],
  ['/../../items'],
  ['/%2e%2E/sibling/items'],
  ['/items/../other'],
  ['/items%2fother'],
  ['//evil.example/x'],
  ['https://other.example/x'],
  ['https://['],
];
const token = 'Bearer synthetic';
const routeRequests = [];
const routeOptions = {
  url: 'https://example.test/place/selected/hirsel',
  credential: token,
  async fetch(url, init) {
    routeRequests.push([url.href, init.headers.get('Authorization')]);
    return new Response(null, {status: 403});
  },
};
const routeSignal = new AbortController().signal;
const routeClient = {
  httpSubscribe(...args) { return subscribeHttp(this, ...args); },
  async httpSubscribeCredential() { return {authorization: token, signal: routeSignal}; },
};
const routeBookmark = {sent: () => [], advance() {}};
const bindingFor = (mode, path) => makeHttpBinding({mode, path, method: 'GET', fields: [],
  args: [[0], []], query: false, projections: [], okStatus: 200});
const transports = {
  HTTP: path => bindingFor('read', path).call(undefined, routeOptions, routeBookmark, undefined),
  stream: path => sendHttp(routeOptions, new TextEncoder().encode(token), {path}, id, 0n, caller, routeSignal),
  SSE: path => bindingFor('subscribe', path).call(routeClient, routeOptions, routeBookmark, undefined).done,
};
for (const [transport, call] of Object.entries(transports)) {
  for (const [path, expected] of routes) {
    const label = `${transport} ${path}`;
    routeRequests.length = 0;
    if (expected !== undefined) {
      await call(path);
      assert.deepEqual(routeRequests, [[expected, token]], label);
    } else {
      await assert.rejects(() => call(path), error => error instanceof ClientError && error.code === 'InvalidHttpPath', label);
      assert.deepEqual(routeRequests, [], label);
    }
  }
}
pendingRequest.contentType = formMedia;
delete pendingRequest.body;
assert.throws(() => decodeState(encodeState(installation)), CorruptState);

// Each bound stub carries the frozen descriptor of its entry; binding adds no namespace key.
const bound = bind({call: () => assert.fail('no call'), subscribe: () => assert.fail('no subscribe')});
const cards = bound.subscribeDecoded.modules.kanban.entries.cards;
const moveCard = bound.call.modules.kanban.entries.move_card;
const cardsAt = stub.findIndex(entry => entry.key === 'kanban/cards');
const moveAt = stub.findIndex(entry => entry.key === 'kanban/move_card');
assert.equal(cards.entry, stub[cardsAt]);
assert.equal(bound.subscribe.modules.kanban.entries.cards.entry, stub[cardsAt]);
assert.equal(moveCard.entry, stub[moveAt]);
assert.equal(cards.entry.want, want[cardsAt]);
assert.equal(cards.entry.index, cardsAt);
assert.deepEqual(Object.keys(bound.subscribeDecoded.modules.kanban.entries), ['cards']);
assert.deepEqual(Object.keys(bound.call.modules.kanban.entries), ['move_card']);
assert.deepEqual(cards.entry.slots, [
  {name: 'cards', kind: 'table', disclosed: true},
  {name: 'comments', kind: 'table', disclosed: false},
]);
assert.deepEqual(cards.entry.retention, {tag: 'Pinnable', maxBytes: 1048576n});
assert.equal(moveCard.entry.recovery, 'recovered');
assert.equal(moveCard.entry.kind, 'transact');
assert.equal('slots' in moveCard.entry, false);
for (const frozen of [stub, cards, cards.entry, cards.entry.slots, cards.entry.slots[0], cards.entry.retention, cards.entry.module])
  assert.ok(Object.isFrozen(frozen));
assert.throws(() => { cards.entry = {}; }, TypeError);
