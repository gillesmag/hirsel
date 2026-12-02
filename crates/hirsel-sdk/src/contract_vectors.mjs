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
const identity = Buffer.from('\x02app@1/main/board(take u64)->u64').toString('hex');
vector(Frame, {tag:'Hello',values:[{tag:'None'},want,{calls:0,byte_count:0n,head_bytes:0},{tag:'None'}]},
  '00000000 00000000 01000000 20000000 ' + identity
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
assert.equal(JSON.parse(readFileSync('package.json')).clientContractDigest, clientContractDigest);
