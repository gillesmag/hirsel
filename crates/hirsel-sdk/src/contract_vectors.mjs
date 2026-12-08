import assert from 'node:assert/strict';
import {Frame} from './protocol/frame.js';
import {want} from './entries.js';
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

// Hello's one Want must carry the exact identity and u64 fingerprints of the
// event in the v2 manifest. Session hooks add no callable Want.
const identity = Buffer.from('\x03app@1/main/board(take u64)->u64').toString('hex');
vector(Frame, {tag:'Hello',values:[[want[0]],{calls:0,byte_count:0n,head_bytes:0},{tag:'None'}]},
  '00000000 01000000 20000000 ' + identity
  + ' 3094f3da2a0e9b67 86d4db36fb9f16cb 00000000 00000000 0000000000000000 00000000 00000000');

// runner.Frame.Reset(version, Holder, age_ms, [], [LocalDone(id, Returned(Bytes))]).
const reset = {tag:'Reset', values:[12n, {tag:'Holder'}, 0n, [], [{id:9n, outcome:{tag:'Returned', value:Uint8Array.of(42)}}]]};
const resetBytes = '08000000 0c00000000000000 00000000 0000000000000000 00000000 01000000 0900000000000000 00000000 01000000 2a';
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
pendingRequest.contentType = formMedia;
delete pendingRequest.body;
assert.throws(() => decodeState(encodeState(installation)), CorruptState);
