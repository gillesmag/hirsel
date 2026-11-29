// The TypeScript partner of codec_frames.hirsel, loaded by std_native.py.
import assert from 'node:assert/strict';
import {laws as clientLaws} from './client.mjs';
const bytes = hex => Uint8Array.from(Buffer.from(hex.replaceAll(' ',''),'hex'));
const noDemand = {calls: 0, byte_count: 0n, head_bytes: 0};
const recovered = {tag:'Some', value:{tag:'Recovered'}};
const windowGrant = {calls: 4n, byte_count: 200n, share_calls: 3, share_bytes: 120n};
const want = {calls: 2, byte_count: 140n, head_bytes: 90};
const wantHex = '02000000 8c00000000000000 5a000000';
const creditHex = '0400000000000000 c800000000000000 03000000 7800000000000000';

export async function vectors(c,frame,entries,http) {
  assert.equal(frame.subprotocol,'hirsel.7');
  assert.strictEqual(frame.Frame,c.Frame);
  assert.deepEqual(frame.Raised,{Overflow:1,Bounds:2,Division:3,Unwrap:4,Fail:5,Cancelled:6,Capacity:7,OutOfTime:8,Stack:10});
  assert.deepEqual(frame.BadKind,{Truncated:0,Invalid:1,Utf8:2,Duplicate:3,Trailing:4,Schema:5,Value:6});
  assert.deepEqual(entries.identity,{digest:bytes('0102'),target:'t',n_place:16777216n});
  assert.equal(entries.want[0].args_fp,9007199254740993n);
  let unsubscribed = false;
  const options = {optimistic() {}};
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
    subscribe(want,args,onChange,onEnd,decode) {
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
      onChange(subscription,{replaced:true,rows:[]});
      onEnd({tag:'Refused',value:{tag:'Deadline'}});
      return subscription;
    }
  });
  assert.deepEqual(await client.call.main.toggle(7n,options),{tag:'Returned',value:8n});
  assert.deepEqual(await client.call.main.commit(1n),{tag:'Returned',value:{tag:'Ok',value:{n:9n}}});
  assert.deepEqual(await client.call.main.commit(0n),{tag:'Returned',value:{tag:'Error',value:{message:'bad'}}});
  let delivered = false;
  let reason;
  client.subscribe.main.rows(3, (sub,change) => {
    assert.deepEqual(sub.rows(0),{tag:'Ready',value:[]});
    assert.deepEqual(change,{replaced:true,rows:[]});
    delivered = true;
  }, end => { reason = end; }).unsubscribe();
  client.subscribeDecoded.main.rows(3, () => {}, () => {}).unsubscribe();
  assert.equal(delivered,true); assert.equal(unsubscribed,true);
  assert.deepEqual(reason,{tag:'Refused',value:{tag:'Deadline'}});
  let cases = 0;
  function vector(value,hex) {
    cases++;
    assert.equal(Buffer.from(c.Frame.encode(value)).toString('hex'),hex.replaceAll(' ',''));
    assert.deepEqual(c.Frame.decode(bytes(hex)),value);
    assert.throws(() => c.Frame.decode(bytes(hex+'00')),c.Malformed);
    for (let n=0;n<bytes(hex).length;n++) assert.throws(() => c.Frame.decode(bytes(hex).slice(0,n)),c.Malformed);
  }
  vector({tag:'Hello',values:[{tag:'None'},[],noDemand]},'00000000 00000000 00000000 00000000 0000000000000000 00000000');
  vector({tag:'Hello',values:[{tag:'Some',value:bytes('aa')},[{identity:bytes('bb'),args_fp:1n,result_fp:2n,recovery:recovered}],want]},'00000000 01000000 01000000 aa 01000000 01000000 bb 0100000000000000 0200000000000000 01000000 00000000 '+wantHex);
  vector({tag:'Call',values:[[{stream:{t:0n,n:7n},p:9007199254740993n,slot:2,deadline_ms:3,arg:bytes('ff')}],[]]},'01000000 01000000 0000000000000000 0700000000000000 0100000000002000 02000000 03000000 01000000 ff 00000000');
  vector({tag:'Subscribe',values:[1,2,bytes(''),{tag:'None'}]},'02000000 01000000 02000000 00000000 00000000');
  vector({tag:'Subscribe',values:[1,2,bytes(''),{tag:'Some',value:bytes('aa')}]},'02000000 01000000 02000000 00000000 01000000 01000000 aa');
  vector({tag:'Unsubscribe',value:7},'03000000 07000000');
  vector({tag:'Welcome',values:[{issuer:2,subject:bytes('aa')},2n,windowGrant,256,3n,bytes(''),'t',4n,5n,6n]},'04000000 02 01000000 aa 0200000000000000 '+creditHex+' 00010000 0300000000000000 00000000 01000000 74 0400000000000000 0500000000000000 0600000000000000');
  vector({tag:'Placed',value:{tag:'Ready',value:3}},'05000000 00000000 03000000');
  vector({tag:'Placed',value:{tag:'Resolve',values:[3,bytes('07')]}},'05000000 01000000 03000000 01000000 07');
  vector({tag:'Placed',value:{tag:'Gone'}},'05000000 02000000');
  vector({tag:'Batch',values:[2n,[],[],[]]},'06000000 0200000000000000 00000000 00000000 00000000');
  vector({tag:'Batch',values:[2n,[{tag:'Complete',values:[7,bytes(''),[]]}],[],[]]},
    '06000000 0200000000000000 01000000 00000000 07000000 00000000 00000000 00000000 00000000');
  vector({tag:'Batch',values:[2n,[{tag:'Delta',values:[3,{tag:'None'},[{slot:2,key:bytes('aa'),value:{tag:'None'}}],[{order:1,payload:bytes('dd')}]]}],[{stream:{t:0n,n:4n},p:5n,outcome:{tag:'Returned',value:bytes('')}}],[]]},
    '06000000 0200000000000000 01000000 01000000 03000000 00000000 01000000 0200 01000000 aa 00000000 01000000 01000000 01000000 dd 01000000 0000000000000000 0400000000000000 0500000000000000 00000000 00000000 00000000');
  vector({tag:'Batch',values:[2n,[{tag:'Complete',values:[7,bytes('cc'),[{slot:3,key:bytes('aa'),value:{tag:'Some',value:bytes('bb')}}]]}],[],[]]},
    '06000000 0200000000000000 01000000 00000000 07000000 01000000 cc 01000000 0300 01000000 aa 01000000 01000000 bb 00000000 00000000');
  vector({tag:'Reset',values:[2n,[],[]]},'08000000 0200000000000000 00000000 00000000');
  vector({tag:'Reset',values:[2n,[{stream:{t:0n,n:3n},p:4n,outcome:{tag:'Refused',value:{tag:'HistoryUnavailable'}}}],[]]},'08000000 0200000000000000 01000000 0000000000000000 0300000000000000 0400000000000000 02000000 07000000 00000000');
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
  vector({tag:'Live',value:[{sub:7,kind:{tag:'Complete',value:{tag:'Some',value:8}},
    incarnation:[0x0706050403020100n,0x0f0e0d0c0b0a0908n],revision:0x0102030405060708n,snapshot:true,
    joined:[[9,{issuer:2,subject:bytes('000102030405060708090a0b0c0d0e0f')}]],
    states:[[9,{tag:'Some',value:bytes('aabb')}]],msgs:[[9,true,bytes('cafe')]],
    left:[10],gap:11,lost:12}]},
    '0b000000 01000000 07000000 00000000 01000000 08000000 000102030405060708090a0b0c0d0e0f 0807060504030201 01 01000000 09000000 02 10000000 000102030405060708090a0b0c0d0e0f 01000000 09000000 01000000 02000000 aabb 01000000 09000000 01 02000000 cafe 01000000 0a000000 0b000000 0c000000');
  vector({tag:'Window',values:[2n,want,1n,50n]},'0c000000 0200000000000000 '+wantHex+' 0100000000000000 3200000000000000');
  vector({tag:'Credit',values:[2n,windowGrant]},'0d000000 0200000000000000 '+creditHex);
  vector({tag:'WindowRefused',values:[2n,100,90]},'0e000000 0200000000000000 64000000 5a000000');
  assert.throws(() => c.Frame.decode(bytes('0c000000')),c.Malformed);
  assert.throws(() => c.Frame.decode(bytes('0500000003000000')),c.Malformed);
  assert.throws(() => c.Frame.decode(bytes('0000000002000000')),c.Malformed);
  assert.throws(() => c.Frame.decode(bytes('070000000000000005000000')),c.Malformed);
  assert.throws(() => c.Frame.decode(bytes('07000000000000000200000008000000')),c.Malformed);
  assert.throws(() => c.Frame.encode({tag:'Ended',values:[3,{tag:'Superseded'}]}),TypeError);
  cases += (await clientLaws(c.Frame,undefined,undefined,entries,http)).cases;
  return {cases};
}

export function differential(c) {
  let state = 1066; const chunks = [];
  for (let i=0;i<10000;i++) {
    state = (Math.imul(state,1664525)+1013904223)>>>0;
    const p = (BigInt(state)<<32n)|BigInt(i), n = BigInt(state);
    const stream = {t:n,n:BigInt(i)};
    let value;
    switch (i%12) {
      case 0: value={tag:'Hello',values:[i%2 === 0 ? {tag:'None'} : {tag:'Some',value:bytes('0102')},[{identity:bytes('03'),args_fp:n,result_fp:p,recovery:recovered}],want]}; break;
      case 1: value={tag:'Call',values:[[{stream,p,slot:state%4,deadline_ms:123,arg:Uint8Array.of(state&255)}],[]]}; break;
      case 2: value={tag:'Subscribe',values:[i,2,bytes('07'),i%2 === 0 ? {tag:'None'} : {tag:'Some',value:bytes('08')}]}; break;
      case 3: value={tag:'Unsubscribe',value:i}; break;
      case 4: value={tag:'Welcome',values:[{issuer:2,subject:bytes('0102')},4n,windowGrant,262144,n,bytes('03'),'t',16777216n,p,5184000000n]}; break;
      case 5: value={tag:'Placed',value:state%3 === 0 ? {tag:'Ready',value:i} : state%3 === 1 ? {tag:'Resolve',values:[i,bytes('09')]} : {tag:'Gone'}}; break;
      case 6: value={tag:'Batch',values:[n,[state%2 === 0 ? {tag:'Complete',values:[i,bytes(''),[{slot:0,key:bytes('01'),value:{tag:'Some',value:bytes('03')}}]]} : {tag:'Delta',values:[i,{tag:'None'},[{slot:0,key:bytes('01'),value:{tag:'Some',value:bytes('03')}}],[]]}],[{stream,p,outcome:{tag:'Returned',value:bytes('04')}}],[]]}; break;
      case 7: value={tag:'Ended',values:[i,i%2 === 0 ? {tag:'Failed',value:{tag:'Raised',value:state}} : {tag:'Refused',value:{tag:'Deadline'}}]}; break;
      case 8: value={tag:'Reset',values:[n,[{stream,p,outcome:[{tag:'Abandoned'},{tag:'InDoubt'},{tag:'Refused',value:{tag:'RequestMismatch'}},{tag:'Refused',value:{tag:'HistoryUnavailable'}}][state%4]}],[]]}; break;
      case 9: value={tag:'Window',values:[n,want,1n,50n]}; break;
      case 10: value={tag:'Credit',values:[n,windowGrant]}; break;
      default: value={tag:'WindowRefused',values:[n,100,90]};
    }
    const encoded = c.Frame.encode(value); assert.deepEqual(c.Frame.decode(encoded),value); chunks.push(encoded);
  }
  return {cases:10000,hex:Buffer.concat(chunks).toString('hex')};
}
