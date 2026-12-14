import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {Malformed as ProtocolMalformed} from '../../../../crates/hirsel-sdk/client/protocol/codec.js';
import {laws as clientLaws} from './client.mjs';
const bytes = hex => Uint8Array.from(Buffer.from(hex.replaceAll(' ',''),'hex'));
const queueLimits = {item_bytes: 4096, positions: 64, retained_bytes: 16777216n};
const noDemand = {calls: 0, byte_count: 0n, head_bytes: 0};
const recovered = {tag:'Some', value:{tag:'Recovered'}};
const windowGrant = {calls: 4n, byte_count: 200n, share_calls: 3, share_bytes: 120n};
const want = {calls: 2, byte_count: 140n, head_bytes: 90};
const wantHex = '02000000 8c00000000000000 5a000000';
const creditHex = '0400000000000000 c800000000000000 03000000 7800000000000000';

export function sharedVectors(frame) {
  const {contract, vectors} = JSON.parse(readFileSync(new URL('../frame-vectors.json', import.meta.url)));
  assert.equal(frame.subprotocol, 'hirsel.16');
  assert.ok(contract.endsWith(frame.subprotocol));
  const empty = bytes(vectors.find(v => v.name === 'batch_empty').hex);
  assert.equal(empty.length, 48);
  assert.throws(() => frame.Frame.decode(empty.subarray(0, 40)), ProtocolMalformed);
  for (const {name, type, hex} of vectors) {
    const codec = frame[type], expected = bytes(hex);
    assert.deepEqual(codec.encode(codec.decode(expected)), expected, name);
  }
  return vectors.length;
}

export function chunkedWriterLaws(schema, CallWriter, SendWindow) {
  const writer = new CallWriter();
  const {vectors} = JSON.parse(readFileSync(new URL('../frame-vectors.json', import.meta.url)));
  for (const {type, name, hex} of vectors) {
    if (type !== 'Frame') continue;
    const value = schema.Frame.decode(bytes(hex));
    if (value.tag === 'Call') assert.deepEqual(writer.encode(...value.values), bytes(hex), name);
  }
  for (const [length, expectedCharge, count] of [[262084, 262132, 1], [262085, 262153, 2], [4194304, 4194672, 17]]) {
    const raw = Uint8Array.from({length}, (_, i) => i & 255);
    const start = () => ({tag: 'StreamStart', values: [length, {stream: {t: 3n, n: 2n}, p: 0n,
      slot: 0, deadline_ms: 4000, arg: raw, trace: {tag: 'None'}}]});
    const window = (grant, max, argumentMax = length) => new SendWindow(11n,
      {calls: 1n, byte_count: BigInt(grant), share_calls: 1, share_bytes: BigInt(grant)}, 262144, max, argumentMax);
    for (const denied of [window(expectedCharge - 1, expectedCharge), window(expectedCharge, expectedCharge - 1),
      window(expectedCharge, expectedCharge, length - 1)]) {
      const room = denied.available();
      assert.throws(() => [...denied.frames([start()])], RangeError);
      assert.deepEqual(denied.available(), room);
    }
    const funded = window(expectedCharge, expectedCharge);
    const frames = [...funded.frames([start()])];
    assert.equal(frames.length, count);
    let offset = 0, cost = 0;
    for (const frame of frames) {
      const encoded = schema.Frame.encode(frame);
      assert.ok(encoded.length <= 262144);
      if (frame.tag === 'Call') {
        assert.deepEqual(writer.encode(...frame.values), encoded);
        const [declared, item] = frame.values[0][0].values;
        assert.equal(declared, length);
        offset = item.arg.length;
        assert.deepEqual(item.arg, raw.subarray(0, offset));
        cost += encoded.length - 12;
      } else {
        const [id, at, part] = frame.values;
        assert.equal(frame.tag, 'CallPiece');
        assert.equal(id, 0n);
        assert.equal(at, offset);
        assert.deepEqual(part, raw.subarray(offset, offset + part.length));
        offset += part.length;
        if (offset < length) assert.equal(encoded.length, 262144);
        cost += encoded.length;
      }
    }
    assert.equal(cost, expectedCharge);
    assert.equal(offset, length);
    assert.deepEqual(funded.available(), {calls: 0n, bytes: 0n});
  }
}

export async function vectors(c,frame,entries,http) {
  const behind = bytes('15000000 09000000 0807060504030201 1817161514131211 07000000 2827262524232221');
  const applied = {store:{hi:0x0102030405060708n,lo:0x1112131415161718n},branch:7,version:0x2122232425262728n};
  const refusal = {tag:'RefusedOpen',value:{tag:'Behind',value:applied}};
  assert.deepEqual(frame.Frame.decode(behind),refusal);
  assert.deepEqual(frame.Frame.encode(refusal),behind);
  assert.deepEqual(frame.Raised,{Overflow:1,Bounds:2,Division:3,Unwrap:4,Fail:5,Cancelled:6,Capacity:7,OutOfTime:8,Stack:10});
  assert.deepEqual(frame.BadKind,{Truncated:0,Invalid:1,Utf8:2,Duplicate:3,Trailing:4,Schema:5,Value:6});
  assert.deepEqual(entries.identity,{digest:bytes('0102'),target:'t',n_place:16777216n});
  assert.equal(entries.want[0].args_fp,9007199254740993n);
  let unsubscribed = false;
  const options = {deadlineMs: 700};
  const client = entries.bind({
    call(want,args,decode,receivedOptions) {
      if (want === entries.want[0]) {
        assert.strictEqual(receivedOptions,options);
        assert.equal(Buffer.from(args).toString('hex'),'0700000000000000');
        return Promise.resolve({tag:'Returned',value:decode(bytes('0800000000000000'))});
      }
      assert.strictEqual(want,entries.want[2]);
      assert.equal(want.result_fp,9n);
      const committed = args[0] === 1;
      const payload = committed ? '000000000900000000000000' : '0100000003000000626164';
      return Promise.resolve({tag:'Returned',value:decode(bytes(payload))});
    },
    subscribe(want,args,decode) {
      assert.strictEqual(want,entries.want[1]);
      assert.equal(Buffer.from(args).toString('hex'),'03000000');
      if (decode) {
        const key=9007199254740993n, suffix=bytes('0020000000000001');
        assert.deepEqual(decode.key('rows',key),suffix);
        assert.equal(decode.keyPrefixBytes,4);
        const wire={slot:0,key:bytes('00000003 0020000000000001'),value:{tag:'Some',value:bytes('01000000 cd')}};
        assert.deepEqual(decode.row(wire),{slot:'rows',key,value:{tag:'Some',value:bytes('cd')}});
        assert.deepEqual(decode.encodeRow('rows',suffix,decode.row(wire)),
          {raw:wire.value.value,decoded:decode.row(wire)});
        assert.deepEqual(decode.encodeValue(undefined),bytes(''));
      }
      const subscription = {rows: () => ({tag:'Ready',value:[]}), unsubscribe() { unsubscribed = true; }};
      return subscription;
    }
  });
  assert.deepEqual(await client.call.modules.main.entries.toggle(7n,options),{tag:'Returned',value:8n});
  assert.deepEqual(await client.call.modules.main.entries.commit(1n),{tag:'Returned',value:{tag:'Ok',value:{n:9n}}});
  assert.deepEqual(await client.call.modules.main.entries.commit(0n),{tag:'Returned',value:{tag:'Error',value:{message:'bad'}}});
  const raw = client.subscribe.modules.main.entries.rows(3);
  assert.deepEqual(raw.rows(0), {tag:'Ready',value:[]});
  raw.unsubscribe();
  client.subscribeDecoded.modules.main.entries.rows(3).unsubscribe();
  assert.equal(unsubscribed,true);
  let cases = sharedVectors(frame);
  const {CallWriter, SendWindow} = await import('../../../../crates/hirsel-sdk/client/dist/credit.js');
  chunkedWriterLaws(frame, CallWriter, SendWindow);
  function vector(value,hex) {
    cases++;
    assert.equal(Buffer.from(frame.Frame.encode(value)).toString('hex'),hex.replaceAll(' ',''));
    assert.deepEqual(frame.Frame.decode(bytes(hex)),value);
    assert.throws(() => frame.Frame.decode(bytes(hex+'00')),ProtocolMalformed);
    for (let n=0;n<bytes(hex).length;n++) assert.throws(() => frame.Frame.decode(bytes(hex).slice(0,n)),ProtocolMalformed);
  }
  vector({tag:'Hello',values:[[],noDemand, {tag:'None'}]},'00000000 00000000 00000000 0000000000000000 00000000 00000000');
  vector({tag:'Hello',values:[[{identity:bytes('bb'),args_fp:1n,result_fp:2n,recovery:recovered}],want, {tag:'None'}]},'00000000 01000000 01000000 bb 0100000000000000 0200000000000000 01000000 00000000 '+wantHex+' 00000000');
  vector({tag:'Call',values:[[{tag:'StreamStart',values:[1,{stream:{t:0n,n:7n},p:9007199254740993n,slot:2,deadline_ms:3,arg:bytes('ff'),trace:{tag:'None'}}]}],[]]},'01000000 01000000 00000000 01000000 0000000000000000 0700000000000000 0100000000002000 02000000 03000000 01000000 ff 00000000 00000000');
  vector({tag:'Subscribe',values:[1,2,bytes(''),{tag:'None'}, {tag:'None'},{tag:'None'}]},'02000000 01000000 02000000 00000000 00000000 00000000 00000000');
  vector({tag:'Subscribe',values:[1,2,bytes(''),{tag:'Some',value:bytes('aa')}, {tag:'None'},{tag:'None'}]},'02000000 01000000 02000000 00000000 01000000 01000000 aa 00000000 00000000');
  vector({tag:'Unsubscribe',value:7},'03000000 07000000');
  vector({tag:'Welcome',values:[{issuer:2,subject:bytes('aa')},2n,windowGrant,256,3n,bytes(''),'t',4n,5n,6n, {hi:0n, lo:0n}, 0, queueLimits]},'04000000 02 01000000 aa 0200000000000000 '+creditHex+' 00010000 0300000000000000 00000000 01000000 74 0400000000000000 0500000000000000 0600000000000000 '+ '00'.repeat(20)+' 00100000 40000000 0000000100000000');
  vector({tag:'Placed',value:{tag:'Ready',value:3}},'05000000 00000000 03000000');
  vector({tag:'Placed',value:{tag:'Resolve',values:[3,bytes('07')]}},'05000000 01000000 03000000 01000000 07');
  vector({tag:'Placed',value:{tag:'Gone'}},'05000000 02000000');
  vector({tag:'Batch',values:[2n, {tag:'Holder'}, 0n,[],[],[],[],{tag:'None'},{tag:'None'}]},'06000000 0200000000000000 00000000 0000000000000000 00000000 00000000 00000000 00000000 00000000 00000000');
  vector({tag:'Batch',values:[2n, {tag:'Holder'}, 0n,[],[],[],[],{tag:'None'},{tag:'Some',value:{advances:[[3n,{tag:'Some',value:9n}],[4n,{tag:'None'}]],due:[7]}}]},'06000000 0200000000000000 00000000 0000000000000000 00000000 00000000 00000000 00000000 00000000 01000000 02000000 0300000000000000 01000000 0900000000000000 0400000000000000 00000000 01000000 07000000');
  vector({tag:'Batch',values:[2n, {tag:'Holder'}, 0n,[],[],[],[],{tag:'Some',value:windowGrant},{tag:'None'}]},'06000000 0200000000000000 00000000 0000000000000000 00000000 00000000 00000000 00000000 01000000 '+creditHex+' 00000000');
  vector({tag:'Batch',values:[2n, {tag:'Holder'}, 0n,[{tag:'Complete',values:[7,bytes(''),[],[]]}],[],[],[],{tag:'None'},{tag:'None'}]},
    '06000000 0200000000000000 00000000 0000000000000000 01000000 00000000 07000000 00000000 00000000 00000000 00000000 00000000 00000000 00000000 00000000');
  vector({tag:'Batch',values:[2n, {tag:'Holder'}, 0n,[{tag:'Delta',values:[3,{tag:'None'},[{slot:2,key:bytes('aa'),value:{tag:'None'}}],[{order:1,payload:bytes('dd')}],[]]}],[{stream:{t:0n,n:4n},p:5n,outcome:{tag:'Returned',value:bytes('')}}],[],[],{tag:'None'},{tag:'None'}]},
    '06000000 0200000000000000 00000000 0000000000000000 01000000 01000000 03000000 00000000 01000000 0200 01000000 aa 00000000 01000000 01000000 01000000 dd 00000000 01000000 0000000000000000 0400000000000000 0500000000000000 00000000 00000000 00000000 00000000 00000000 00000000');
  vector({tag:'Batch',values:[2n, {tag:'Holder'}, 0n,[{tag:'Complete',values:[7,bytes('cc'),[{slot:3,key:bytes('aa'),value:{tag:'Some',value:bytes('bb')}}],[]]}],[],[],[],{tag:'None'},{tag:'None'}]},
    '06000000 0200000000000000 00000000 0000000000000000 01000000 00000000 07000000 01000000 cc 01000000 0300 01000000 aa 01000000 01000000 bb 00000000 00000000 00000000 00000000 00000000 00000000');
  vector({tag:'Reset',values:[2n, {tag:'Holder'}, 0n,[],[],[]]},'08000000 0200000000000000 00000000 0000000000000000 00000000 00000000 00000000');
  vector({tag:'Reset',values:[2n, {tag:'Holder'}, 0n,[{stream:{t:0n,n:3n},p:4n,outcome:{tag:'Refused',value:{tag:'HistoryUnavailable'}}}],[],[]]},'08000000 0200000000000000 00000000 0000000000000000 01000000 0000000000000000 0300000000000000 0400000000000000 02000000 07000000 00000000 00000000');
  for (const [outcome,hex] of [
    [{tag:'Returned',value:bytes('aa')},'00000000 01000000 aa'],
    [{tag:'Failed',value:{tag:'Raised',value:1}},'01000000 00000000 01000000'],
    [{tag:'Failed',value:{tag:'Raised',value:4294967295}},'01000000 00000000 ffffffff'],
    [{tag:'Failed',value:{tag:'OutOfBytes',value:{requested:2n,available:3n}}},'01000000 01000000 0200000000000000 0300000000000000'],
    [{tag:'Failed',value:{tag:'OutOfTime',value:5n}},'01000000 02000000 0500000000000000'],
    [{tag:'Failed',value:{tag:'Gone'}},'01000000 03000000'],
    [{tag:'Failed',value:{tag:'Conflict',value:'ix'}},'01000000 04000000 02000000 6978'],
    [{tag:'Refused',value:{tag:'NoEntry'}},'02000000 00000000'],
    [{tag:'Refused',value:{tag:'Malformed',value:{kind:1,at:2n}}},'02000000 01000000 01000000 0200000000000000'],
    [{tag:'Refused',value:{tag:'Overloaded'}},'02000000 02000000'],
    [{tag:'Refused',value:{tag:'Deadline'}},'02000000 03000000'],
    [{tag:'Refused',value:{tag:'Budget',value:{requested:2n,available:3n}}},'02000000 04000000 0200000000000000 0300000000000000'],
    [{tag:'Refused',value:{tag:'NotAllowed'}},'02000000 05000000'],
    [{tag:'Refused',value:{tag:'RequestMismatch'}},'02000000 06000000'],
    [{tag:'Refused',value:{tag:'HistoryUnavailable'}},'02000000 07000000'],
    [{tag:'Refused',value:{tag:'StreamFuture',value:0x0000019a6b2c3d4en}},'02000000 08000000 4e3d2c6b9a010000'],
    [{tag:'Abandoned'},'03000000'],[{tag:'InDoubt'},'04000000']
  ]) vector({tag:'Ended',values:[3,outcome]},'07000000 03000000 '+hex);
  vector({tag:'Set',values:[7,{tag:'Some',value:bytes('aabb')}]},'09000000 07000000 01000000 02000000 aabb');
  vector({tag:'Send',values:[7,{tag:'Some',value:8},bytes('aabb')]},'0a000000 07000000 01000000 08000000 02000000 aabb');
  const roomUpdate = {
    incarnation:[0x0706050403020100n,0x0f0e0d0c0b0a0908n],revision:0x0102030405060708n,snapshot:true,
    joined:[[9,{issuer:2,subject:bytes('000102030405060708090a0b0c0d0e0f')}]],
    states:[[9,{tag:'Some',value:bytes('aabb')}]],msgs:[[9,true,bytes('cafe')]],
    left:[10],gap:11,lost:12};
  const updateHex = '000102030405060708090a0b0c0d0e0f 0807060504030201 01 01000000 09000000 02 10000000 000102030405060708090a0b0c0d0e0f 01000000 09000000 01000000 02000000 aabb 01000000 09000000 01 02000000 cafe 01000000 0a000000 0b000000 0c000000';
  vector({tag:'Live',value:[{tag:'Complete',values:[7,{tag:'Some',value:8},roomUpdate]}]},
    '0b000000 01000000 01000000 07000000 01000000 08000000 '+updateHex);
  vector({tag:'Live',value:[{tag:'Delta',values:[7,roomUpdate]}]},
    '0b000000 01000000 02000000 07000000 '+updateHex);
  for (const [tag,reason] of ['RoomSeats','RosterBytes','PeerIds','AdmissionIds'].entries()) {
    const hex = `0b000000 01000000 00000000 07000000 0${tag}000000`;
    vector({tag:'Live',value:[{tag:'Waiting',values:[7,{tag:reason}]}]}, hex);
    assert.throws(() => frame.Frame.decode(bytes(hex + '00'.repeat(49))), ProtocolMalformed);
  }
  vector({tag:'Window',values:[2n,want,1n,50n,[]]},'0c000000 0200000000000000 '+wantHex+' 0100000000000000 3200000000000000 00000000');
  vector({tag:'Credit',values:[2n,windowGrant]},'0d000000 0200000000000000 '+creditHex);
  vector({tag:'WindowRefused',values:[2n,100,90]},'0e000000 0200000000000000 64000000 5a000000');
  assert.throws(() => frame.Frame.decode(bytes('0c000000')),ProtocolMalformed);
  assert.throws(() => frame.Frame.decode(bytes('0500000003000000')),ProtocolMalformed);
  assert.throws(() => frame.Frame.decode(bytes('0000000002000000')),ProtocolMalformed);
  assert.throws(() => frame.Frame.decode(bytes('070000000000000005000000')),ProtocolMalformed);
  assert.throws(() => frame.Frame.decode(bytes('07000000000000000200000008000000')),ProtocolMalformed);
  assert.throws(() => frame.Frame.encode({tag:'Ended',values:[3,{tag:'Superseded'}]}),TypeError);
  cases += (await clientLaws(frame.Frame,undefined,undefined,entries,http)).cases;
  return {cases};
}

export function differential(c,frame) {
  let state = 1066; const chunks = [];
  for (let i=0;i<10000;i++) {
    state = (Math.imul(state,1664525)+1013904223)>>>0;
    const p = (BigInt(state)<<32n)|BigInt(i), n = BigInt(state);
    const stream = {t:n,n:BigInt(i)};
    let value;
    switch (i%12) {
      case 0: value={tag:'Hello',values:[[{identity:bytes('03'),args_fp:n,result_fp:p,recovery:recovered}],want, {tag:'None'}]}; break;
      case 1: value={tag:'Call',values:[[{tag:'StreamStart',values:[1,{stream,p,slot:state%4,deadline_ms:123,arg:Uint8Array.of(state&255),trace:{tag:'None'}}]}],[]]}; break;
      case 2: value={tag:'Subscribe',values:[i,2,bytes('07'),i%2 === 0 ? {tag:'None'} : {tag:'Some',value:bytes('08')}, {tag:'None'},{tag:'None'}]}; break;
      case 3: value={tag:'Unsubscribe',value:i}; break;
      case 4: value={tag:'Welcome',values:[{issuer:2,subject:bytes('0102')},4n,windowGrant,262144,n,bytes('03'),'t',16777216n,p,5184000000n, {hi:0n, lo:0n}, 0, queueLimits]}; break;
      case 5: value={tag:'Placed',value:state%3 === 0 ? {tag:'Ready',value:i} : state%3 === 1 ? {tag:'Resolve',values:[i,bytes('09')]} : {tag:'Gone'}}; break;
      case 6: {
        const rows = [{slot:0,key:bytes('01'),value:{tag:'Some',value:bytes('03')}}];
        const arm = Math.floor(i / 12) % 3;
        const group = arm === 0 ? {tag:'Complete',values:[i,bytes('05'),rows,[]]}
          : {tag:'Delta',values:[i,arm === 1 ? {tag:'Some',value:bytes('05')} : {tag:'None'},rows,[],[]]};
        value={tag:'Batch',values:[n, {tag:'Holder'}, 0n,[group],[{stream,p,outcome:{tag:'Returned',value:bytes('04')}}],[],[],{tag:'None'},{tag:'None'}]};
        break;
      }
      case 7: value={tag:'Ended',values:[i,i%2 === 0 ? {tag:'Failed',value:{tag:'Raised',value:state}} : {tag:'Refused',value:{tag:'Deadline'}}]}; break;
      case 8: value={tag:'Reset',values:[n, {tag:'Holder'}, 0n,[{stream,p,outcome:[{tag:'Abandoned'},{tag:'InDoubt'},{tag:'Refused',value:{tag:'RequestMismatch'}},{tag:'Refused',value:{tag:'HistoryUnavailable'}}][state%4]}],[],[]]}; break;
      case 9: value={tag:'Window',values:[n,want,1n,50n,[]]}; break;
      case 10: value={tag:'Credit',values:[n,windowGrant]}; break;
      default: value={tag:'WindowRefused',values:[n,100,90]};
    }
    const encoded = frame.Frame.encode(value); assert.deepEqual(frame.Frame.decode(encoded),value); chunks.push(encoded);
  }
  return {cases:10000,hex:Buffer.concat(chunks).toString('hex')};
}
