import assert from 'node:assert/strict';
import {createHash} from 'node:crypto';
import {readFile} from 'node:fs/promises';

const hex = bytes => Buffer.from(bytes).toString('hex');
const unhex = text => Uint8Array.from(Buffer.from(text,'hex'));
const field = (hash, bytes) => { const n=Buffer.alloc(4); n.writeUInt32BE(bytes.length); hash.update(n); hash.update(bytes); };
function cut(rows) {
  const hash=createHash('sha256');
  for(const row of [...rows].sort((a,b)=>Buffer.compare(a.key,b.key))) { field(hash,row.key); field(hash,row.value.value); }
  return hash.digest('hex');
}
export const unsupported = {
  positions_across_reconnect: 'the case resends chosen positions; the client API owns positions',
};
const recovered = {tag:'Some',value:{tag:'Recovered'}};

async function roomGrantTransitions({setup,ready,want,caller,bytes,complete,delta,batch,settle}) {
  const cases=JSON.parse(await readFile(new URL('./client-room-grants.json',import.meta.url),'utf8'));
  const roomWant={...want,recovery:{tag:'None'}};
  const grantBytes=grant=>bytes(['Denied','Watch','Spoke','Join'].indexOf(grant),0,0,0);
  const decode={value:raw=>({tag:['Denied','Watch','Spoke','Join'][raw[0]]})};
  const codec={decode:raw=>raw,encode:raw=>raw};
  for (const {from,to,initial,part,batchState,after} of cases) {
    const name=`${from} to ${to}`;
    const h=await setup(undefined,{wants:[roomWant],kinds:['room']});
    await ready(h);
    const seats=[], observed=[];
    const roster=()=>({self:room.self ?? null,peers:room.peers().size,revision:Number(room.revision) || null,
      incarnation:room.incarnation === undefined ? null : room.incarnation});
    const handlers={onSeat(self,previous) {
      assert.equal(this,handlers);
      seats.push([self ?? null,previous ?? null]);
      if (self === undefined && room.value().value?.tag === 'Denied') observed.push(roster());
    }};
    const room=h.client.room(roomWant,bytes(),handlers,decode,{state:codec,message:codec,peers:2,spokes:0,stateMax:1,messageMax:1});
    await settle();
    const socket=h.server.sockets.at(-1);
    const sub=h.server.sent.findLast(f=>f.tag==='Subscribe').values[0];
    const emit=async frame=>{ h.server.emit(socket,frame); await settle(); };
    const live=({seat,peers,revision})=>emit({tag:'Live',value:[{tag:'Complete',values:[sub,
      seat === null ? {tag:'None'} : {tag:'Some',value:seat},
      {incarnation:[1n,0n],revision:BigInt(revision),snapshot:true,
        joined:peers.map(id=>[id,caller]),states:[],msgs:[],left:[],gap:0,lost:0}]}]});
    const snapshot=expected=>({...expected,incarnation:expected.revision === null ? null : '01000000000000000000000000000000'});
    await emit(batch(1n,[complete(sub,[],grantBytes(from))]));
    if (initial) await live(initial);
    seats.length=0;
    h.client.observe(unit=>{
      if (unit.tag === 'Batch') observed.push({grant:room.value().value?.tag,...roster(),onSeat:[...seats]});
    });
    await emit(batch(2n,[delta(sub,[],grantBytes(to))]));
    const publicBatch={grant:to,...snapshot(batchState)};
    const {onSeat,...batchRoster}=snapshot(batchState);
    assert.deepEqual(observed,to === 'Denied' && onSeat.length ? [batchRoster,publicBatch] : [publicBatch],`${name} at Batch`);
    if (part) await live(part);
    assert.deepEqual({...roster(),onSeat:seats},snapshot(after),`${name} after Live`);
    assert.equal(room.current(),true,`${name} keeps its subscription`);
    assert.equal(h.server.sent.filter(f=>f.tag==='Subscribe').length,1,`${name} keeps its wire ID`);
  }
}

async function roomFull({setup,ready,want,caller,bytes,settle,codec}) {
  const cases=JSON.parse(await readFile(new URL('./client-room-full.json',import.meta.url),'utf8'));
  const roomWant={...want,recovery:{tag:'None'}};
  const value={decode:raw=>raw,encode:raw=>raw};
  const {sub,limit,ended}=cases.quota;
  const frame={tag:'Ended',values:[sub,{tag:'Refused',value:{tag:'RoomMembershipQuota',value:limit}}]};
  assert.deepEqual(codec.decode(unhex(ended)), frame);
  assert.equal(hex(codec.encode(frame)), ended);
  for (const {reason,live} of cases.waiting) {
    const vector=unhex(live);
    assert.equal(vector.byteLength, 20, `${reason} 20-byte vector`);
    const expected={tag:'Live',value:[{tag:'Waiting',values:[0,{tag:reason}]}]};
    assert.deepEqual(codec.decode(vector), expected, reason);
    assert.equal(hex(codec.encode(expected)), live, reason);
    const h=await setup(undefined,{wants:[roomWant],kinds:['room']});
    await ready(h);
    const seen=[], messages=[], seats=[];
    const room=h.client.room(roomWant,bytes(),{
      onFull:r=>seen.push(r),
      onMessage:(from,msg,direct)=>messages.push([from,msg,direct]),
      onSeat:(self,prev)=>seats.push([self,prev]),
    }, {value:raw=>raw},
      {state:value,message:value,peers:2,spokes:0,stateMax:1,messageMax:1});
    await settle();
    const wireSub=h.server.sent.findLast(f=>f.tag==='Subscribe').values[0];
    const wire=vector.slice();
    new DataView(wire.buffer).setUint32(12, wireSub, true);
    h.server.sockets.at(-1).onmessage({data:wire});
    await settle();
    assert.deepEqual(seen,[{tag:reason}],reason);
    assert.equal(messages.length,0,`${reason} delivers no message`);
    assert.equal(room.full,true,reason);
    const hBad=await setup(undefined,{wants:[roomWant],kinds:['room']});
    await ready(hBad);
    const badCallbacks=[];
    hBad.client.room(roomWant,bytes(),{
      onFull:r=>badCallbacks.push(['full',r]),
      onMessage:()=>badCallbacks.push(['msg']),
      onPeers:()=>badCallbacks.push(['peers']),
      onSeat:()=>badCallbacks.push(['seat']),
    }, {value:raw=>raw}, {state:value,message:value,peers:2,spokes:0,stateMax:1,messageMax:1});
    await settle();
    const badSub=hBad.server.sent.findLast(f=>f.tag==='Subscribe').values[0];
    const trailing=new Uint8Array(20+49);
    trailing.set(vector,0);
    new DataView(trailing.buffer).setUint32(12, badSub, true);
    assert.throws(()=>codec.decode(trailing), `${reason} trailing roster bytes`);
    hBad.server.sockets.at(-1).onmessage({data:trailing});
    await settle();
    assert.deepEqual(badCallbacks,[],`${reason} trailing bytes must refuse before callbacks`);
    assert.equal(hBad.client.state,'Incompatible',`${reason} trailing bytes end Incompatible`);
  }
  const hOrder=await setup(undefined,{wants:[roomWant],kinds:['room']});
  await ready(hOrder);
  const heard=[];
  const room=hOrder.client.room(roomWant,bytes(),{
    onMessage:(from,msg,direct)=>heard.push([from,msg[0],direct]),
  },{value:raw=>raw},{state:value,message:value,peers:2,spokes:0,stateMax:4,messageMax:4});
  await settle();
  const wireSub=hOrder.server.sent.findLast(f=>f.tag==='Subscribe').values[0];
  hOrder.server.emit(hOrder.server.sockets.at(-1),{tag:'Live',value:[{tag:'Complete',values:[wireSub,
    {tag:'Some',value:2},{incarnation:[1n,0n],revision:3n,snapshot:true,
      joined:[[1,caller],[2,caller]],states:[[1,{tag:'Some',value:bytes(42)}]],msgs:[],left:[],gap:0,lost:0}]}]});
  await settle();
  assert.deepEqual([room.self,room.revision,room.peers().get(1).state[0]],[2,3n,42]);
  hOrder.server.emit(hOrder.server.sockets.at(-1),{tag:'Live',value:[{tag:'Delta',values:[wireSub,
    {incarnation:[1n,0n],revision:3n,snapshot:true,joined:[],
      states:[[1,{tag:'Some',value:bytes(99)}]],
      msgs:[[1,false,bytes(11)],[1,true,bytes(22)]],left:[],gap:0,lost:0}]}]});
  await settle();
  assert.deepEqual([room.revision,room.peers().get(1).state[0]],[3n,99]);
  assert.deepEqual(heard,[[1,11,false],[1,22,true]]);
}

async function roomPlayout({setup,ready,want,caller,bytes,settle}) {
  const cases=JSON.parse(await readFile(new URL('./client-room-playout.json',import.meta.url),'utf8'));
  const roomWant={...want,recovery:{tag:'None'}};
  const state={decode:raw=>({tick:raw[0], value:raw[1]}),encode:s=>bytes(s.tick,s.value)};
  const observed=[], expected=[];
  for (const test of cases) {
    let arrivalUs=0;
    const h=await setup(undefined,{wants:[roomWant],kinds:['room']});
    h.time.monotonicUs=()=>arrivalUs;
    await ready(h);
    const room=h.client.room(roomWant,bytes(),{},{value:raw=>raw},{state,message:state,peers:2,spokes:0,stateMax:2,messageMax:2});
    room.playout({tick:s=>s.tick,rate:test.rate,minDelayUs:test.minDelayUs});
    await settle();
    const sub=h.server.sent.findLast(f=>f.tag==='Subscribe').values[0];
    const update=fields=>({incarnation:[1n,0n],revision:1n,snapshot:true,joined:[],states:[],msgs:[],left:[],gap:0,lost:0,...fields});
    const emit=async (part)=>{
      h.server.emit(h.server.sockets.at(-1),{tag:'Live',value:[part]});
      await settle();
    };
    await emit({tag:'Complete',values:[sub,{tag:'Some',value:1},update({joined:[[1,caller]]})]});
    let pos=0;
    for (const [now,before,after,fraction,pastUs,stale] of test.samples) {
      while (pos<test.arrivals.length && test.arrivals[pos][1]<=now) {
        const [tick,us]=test.arrivals[pos++];
        arrivalUs=us;
        await emit({tag:'Delta',values:[sub,update({states:[[1,{tag:'Some',value:state.encode({tick,value:255-tick})}]]})]});
        assert.equal(room.peers().get(1).state.tick,tick);
      }
      const sample=room.sample(1,now);
      observed.push([test.name,sample]);
      expected.push([test.name,{before:{tick:before,value:255-before},after:{tick:after,value:255-after},fraction,pastUs,stale:stale===1}]);
    }
    if (test.leave) {
      await emit({tag:'Delta',values:[sub,update({left:[1]})]});
      assert.equal(room.sample(1,arrivalUs),undefined,test.name);
    }
  }
  assert.deepEqual(observed,expected);
}

export function corpusLaws({tap,setup,ready,settle,streamKey,codec,corpus,caller,bytes,complete,delta,row,batch,want,returned,credential}) {
  const queries=new Set();
  for(const {steps} of corpus.cases) for(const step of steps) if(step.up) {
    const f=codec.decode(unhex(step.up)); if(f.tag==='Subscribe')queries.add(f.values[1]);
  }
  queries.delete(0);
  const wants=Array.from({length:11},(_, i)=>({identity:Uint8Array.of(i+1),args_fp:BigInt(2*i+1),result_fp:BigInt(2*i+2),
    recovery:queries.has(i) ? {tag:'None'} : recovered}));
  const kinds=wants.map((_, i)=>queries.has(i) ? 'query' : 'transact');

  async function peer(observed,tapped) {
    const log=[];
    const h=await setup(undefined,{wants,kinds,settings:{'client.call.deadline_ms':10000},
      ...(tapped && {tap:{capture:'payload',ring:8}}),
      ...(observed ? {onPublication:unit=>{
        if(unit.tag==='Batch' && unit.version!==undefined)log.push({tag:'version',version:unit.version});
      }} : {})});
    await ready(h);
    h.storage.afterWrite=state=>{log.push({tag:'write',debt:Object.values(state.queue).filter(r=>r.delivery).map(r=>r.intent)});};
    return {h,log,calls:new Map(),handles:new Map(),socket:()=>h.server.sockets.at(-1),subscribes:()=>h.server.sent.filter(f=>f.tag==='Subscribe')};
  }
  function watch(p, slot, arg) {
    const entry={slot,arg,live:true,reset:false};
    entry.handle=p.h.client.subscribe(wants[slot],arg);
    p.h.client.observe(unit=>{
      const sub=entry.handle;
      if(unit.tag==='Batch') {
        const change=unit.content.find(({handle})=>handle===sub.id)?.change;
        if (!change) return;
        const rows=sub.rows(0);
        const ready=rows.tag==='Ready';
        p.log.push({tag:'change',entry,replaced:change.replaced,digest:ready ? cut(rows.value) : undefined,
          rows:ready ? rows.value.length : undefined});
      } else if(unit.tag==='Gap' && unit.handles.includes(sub.id)) {
        p.log.push({tag:'change',entry,invalidated:true});
      } else if(unit.tag==='Ended' && unit.handle===sub.id) {
        p.log.push({tag:'end',entry,reason:unit.reason});
      }
    });
    return entry;
  }
  async function up(p, frame) {
    if(frame.tag==='Call') {
      const [start]=frame.values[0], before=p.h.server.calls.length;
      assert.equal(start.tag,'StreamStart');
      const [length,item]=start.values;
      assert.equal(length,item.arg.length);
      const record={};
      const pending=p.h.client.call(wants[item.slot],item.arg,x=>x,{queue:item.stream.n+':'+item.p});
      const stop=p.h.client.observe(unit=>{
        if(unit.tag==='Room'||unit.tag==='Latest')return;
        const fate=unit.fates.find(row=>row.intent===pending.intent);
        if(fate){ record.deliveryVersion=fate.deliveryVersion; stop(); }
      });
      record.answer=pending.then(outcome=>{
        const saved=record.sent ? p.h.storage.raw.streams[streamKey(record.sent.stream)] : {};
        p.log.push({tag:'fate',record,outcome,debt:Object.values(p.h.storage.raw.queue).find(r=>r.intent===pending.intent)?.delivery,settled:saved.ordered?.settled});
      });
      await settle(); p.h.server.check();
      assert.equal(p.h.server.calls.length,before+1,'the client sends each call once');
      const attempt=p.h.server.calls.at(-1);
      record.sent=attempt.frame; record.sendId=attempt.send_id;
      assert.deepEqual([record.sent.slot,record.sent.deadline_ms,hex(record.sent.arg)],[item.slot,item.deadline_ms,hex(item.arg)],
        'the Call carries the recorded slot, deadline and argument');
      p.calls.set(item.stream.n+':'+item.p,record);
    } else if(frame.tag==='Subscribe') {
      const [id,slot,arg,cursor]=frame.values;
      let entry=[...p.handles.values()].find(e=>e.live && e.reset && e.slot===slot && hex(e.arg)===hex(arg));
      if(entry)entry.reset=false; else entry=watch(p,slot,arg);
      await settle();
      const sent=p.subscribes().at(-1);
      assert.deepEqual([sent.values[1],hex(sent.values[2]),sent.values[3]],[slot,hex(arg),cursor],'the Subscribe carries the recorded entry and argument');
      assert(entry.id===undefined || sent.values[0]>entry.id,'a new instance takes a higher subscription ID');
      entry.id=sent.values[0]; p.handles.set(id,entry);
    } else if(frame.tag==='Unsubscribe') {
      const entry=p.handles.get(frame.value); entry.live=false; entry.handle.unsubscribe(); await settle();
      assert.deepEqual(p.h.server.sent.at(-1),{tag:'Unsubscribe',value:entry.id},'the Unsubscribe names the live instance');
    } else assert.fail('the corpus sends only Call, Subscribe and Unsubscribe');
  }
  function translate(p, frame) {
    const replies=rows=>rows.map(row=>{
      const record=p.calls.get(row.stream.n+':'+row.p);
      return {send_id:record.sendId,handle:record.sent.handle,epoch:record.sent.epoch,
        position:record.sent.p,result:{tag:'Decided',value:row.outcome}};
    });
    if(frame.tag==='Batch') {
      const [version,by,age,groups,outcomes,local,ordered,credit]=frame.values;
      assert.equal(ordered.length,0);
      const grant=credit.tag==='Some' ? {tag:'Some',value:p.socket().credit} : credit;
      return {tag:'Batch',values:[version,by,age,groups.map(g=>({tag:g.tag,values:[p.handles.get(g.values[0]).id,...g.values.slice(1)]})),[],local,replies(outcomes),grant,{tag:'None'}]};
    }
    if(frame.tag==='Reset')return {tag:'Reset',values:[...frame.values.slice(0,3),[],frame.values[4],replies(frame.values[3])]};
    return {tag:'Ended',values:[p.handles.get(frame.values[0]).id,frame.values[1]]};
  }
  function fates(p, step, frame, slice) {
    const rows=frame.tag==='Batch' ? frame.values[4] : frame.tag==='Reset' ? frame.values[3] : [];
    const seen=slice.filter(e=>e.tag==='fate');
    assert.equal(seen.length,step.fates.length,'each reply of the unit resolves its call, and no other call resolves');
    for(const [i,fate] of step.fates.entries()) {
      assert.deepEqual([rows[i].stream.n,rows[i].p],[BigInt(fate.n),BigInt(fate.p)]);
      const record=p.calls.get(fate.n+':'+fate.p), got=seen[i];
      assert.strictEqual(got.record,record,'Fates are exposed in the order of the unit');
      assert.deepEqual(got.outcome,rows[i].outcome,'the Fate carries Runner\'s outcome');
      assert.equal(record.deliveryVersion,BigInt(fate.version ?? step.version),'each reply frame is delivered under its own version, in order');
      assert.deepEqual(got.debt?.outcome,got.outcome,'settle before notify: the exact Fate survives a cut before host receipt');
      assert.equal(got.settled,record.sent.p,'a decided position is durably settled');
    }
    const last=slice.findLastIndex(e=>e.tag==='change'), first=slice.findIndex(e=>e.tag==='fate');
    assert(last<0 || first<0 || last<first,'content before Fate: the image changes before the call resolves');
  }
  async function down(p, run, observed) {
    const frames=run.map(step=>codec.decode(unhex(step.down)));
    const start=p.log.length, socket=p.socket();
    const pause=p.h.server.pauseCredit; p.h.server.pauseCredit=run.length>1;
    try { for(const frame of frames)p.h.server.emit(socket,translate(p,frame)); await settle(); }
    finally { p.h.server.pauseCredit=pause; }
    p.h.server.check();
    const slice=p.log.slice(start);
    if(run.length>1) {
      const all={fates:run.flatMap(step=>step.fates.map(fate=>({...fate,version:step.version})))}, rows=frames.flatMap(f=>f.values[4]);
      fates(p,all,{tag:'Batch',values:[0n, {tag:'Holder'}, 0n,[],rows,[]]},slice);
      if(observed)assert.deepEqual(slice.filter(e=>e.tag==='version').map(e=>e.version),run.map(step=>BigInt(step.version)),
        'each reply frame is delivered under its own version, in order');
      else if(rows.every(row=>row.outcome.tag==='Returned' || row.outcome.tag==='Failed') && !p.handles.size)
        assert.equal(slice.filter(e=>e.tag==='write' && e.debt.length===rows.length).length,1,'adjacent replies share one durable completion');
      return;
    }
    const [step]=run, [frame]=frames;
    if(step.unit==='batch') {
      fates(p,step,frame,slice);
      const changed=slice.filter(e=>e.tag==='change');
      assert.equal(changed.length,step.cuts.length,'one notification per handle the unit touches');
      for(const expected of step.cuts) {
        const entry=p.handles.get(expected.sub), got=changed.find(e=>e.entry===entry);
        assert(got,'the unit notifies the handle it changes');
        assert.equal(got.replaced,expected.complete,'a complete replaces the image and an update edits it');
        assert.deepEqual([got.rows,got.digest],[expected.rows,expected.digest],'the image equals the Store Cut at the unit\'s version');
      }
      if(observed)assert.deepEqual(slice.filter(e=>e.tag==='version').map(e=>e.version),[BigInt(step.version)],
        'the unit is delivered once under its frame version');
    } else if(step.unit==='gap') {
      fates(p,step,frame,slice);
      for(const id of step.ends) {
        const entry=p.handles.get(id);
        assert(slice.some(e=>e.tag==='change' && e.entry===entry && e.invalidated),'a Reset invalidates each established image');
        assert.notEqual(entry.handle.rows(0).tag,'Ready','no image survives a Reset');
        entry.reset=true;
      }
    } else {
      const entry=p.handles.get(step.sub);
      assert.deepEqual(slice.filter(e=>e.tag==='end').map(e=>[e.entry,e.reason]),[[entry,frame.values[1]]],'Ended delivers Runner\'s outcome to its handle');
      assert.equal(slice.filter(e=>e.tag==='fate').length,0);
      entry.live=false;
    }
  }
  function projection(p) {
    const verdict=tap.replay(p.h.tap.recording());
    assert.equal(verdict.tag,'Complete','a payload recording replays from its checkpoint after ring overflow');
    assert(p.h.tap.recording().checkpoint.sequence>0,'the case overflowed the ring');
    for(const entry of new Set(p.handles.values())) {
      const rows=entry.live ? entry.handle.rows(0) : {tag:'Gone'}, image=verdict.projection.images[entry.handle.id];
      if(rows.tag!=='Ready') { if(entry.live)assert.equal(image,undefined,'no replayed image survives a Reset'); continue; }
      const replayed=Object.entries(image.rows).filter(([name])=>name.startsWith('0:'));
      assert.deepEqual(Object.fromEntries(replayed),
        Object.fromEntries(rows.value.map(row=>['0:'+hex(row.key),hex(row.value.value)])),'the replayed image equals the live reader\'s');
    }
  }
  async function replay(test, observed, tapped) {
    const peers=new Map(), steps=test.steps;
    for(let i=0;i<steps.length;i++) {
      const step=steps[i];
      if(step.open) { peers.set(step.peer,await peer(observed,tapped)); continue; }
      const p=peers.get(step.peer);
      if(step.lose) { if(tapped)projection(p); peers.delete(step.peer); continue; }
      if(step.up) { await up(p,codec.decode(unhex(step.up))); continue; }
      const only=s=>s && s.peer===step.peer && s.down && s.unit==='batch' && s.cuts.length===0 && s.fates.length>0;
      const run=[step];
      if(only(step)) while(only(steps[i+1]))run.push(steps[++i]);
      await down(p,run,observed);
    }
    if(tapped)for(const p of peers.values())projection(p);
  }
  const out={corpus_room_full:()=>roomFull({setup,ready,want,caller,bytes,settle,codec}),corpus_room_playout:()=>roomPlayout({setup,ready,want,caller,bytes,settle}),corpus_room_grant_transitions:()=>roomGrantTransitions({setup,ready,want,caller,bytes,complete,delta,batch,settle})};
  out.corpus_close_loss_before_welcome=async()=>{
    const cases=JSON.parse(await readFile(new URL('./client-close-loss.json',import.meta.url),'utf8'));
    for (const {name,transportCode,peerCode} of cases) {
      const delays=[];
      for (const draw of [0.25,0.75]) {
        let clock;
        const requests=[], states=[];
        const h=await setup(undefined,{
          credential:async()=>{requests.push(clock?.now());return credential;},
          prepare:server=>{server.welcome=false;},
        });
        h.client.observeState((state,code)=>states.push([state,code]));
        clock=h.time;
        clock.random=()=>draw;
        assert.deepEqual(h.server.sockets[0].token,credential,name);
        h.server.close(h.server.sockets[0],transportCode);
        await clock.advance(0);
        assert.deepEqual(states.at(-1),['Backoff',peerCode ?? undefined],name);
        assert.equal(h.client.lastCloseCode,peerCode ?? undefined,name);
        assert.equal(requests.length,1,name);
        assert.equal(h.server.sockets.length,1,name);
        h.server.welcome=true;
        await clock.advance(120000);
        await ready(h);
        assert.equal(requests.length,2,name);
        assert.deepEqual(h.server.sockets.at(-1).token,credential,name);
        delays.push(requests[1]);
      }
      assert(delays[0]>0 && delays[1]>delays[0],`${name}: the retry delay varies with jitter`);
    }
  };
  for(const test of corpus.cases) {
    if(unsupported[test.name])continue;
    out['corpus_'+test.name]=async()=>{ for(const [observed,tapped] of [[true],[false],[false,true]])await replay(test,observed,tapped); };
  }
  out.corpus_call_routes = async () => {
    const routes = JSON.parse(await readFile(new URL('./client-call-routes.json', import.meta.url), 'utf8'));
    const wants = routes.map(({recovery}, slot) => ({
      identity: bytes(slot), args_fp: 1n, result_fp: 2n,
      recovery: recovery ? {tag: 'Some', value: {tag: recovery}} : {tag: 'None'},
    }));
    const h = await setup(undefined, {wants, kinds: routes.map(row => row.kind), prepare(server) {
      server.placed = false;
      server.onHello = (socket, hello) => hello.values[0].forEach((_, slot) =>
        server.emit(socket, {tag: 'Placed', value: {tag: 'Ready', value: slot}}));
    }});
    await ready(h);
    const calls = () => h.server.sent.filter(frame => frame.tag === 'Call');
    let stream;
    for (const [slot, route] of routes.entries()) {
      const before = calls().length;
      let delivered;
      h.client.call(wants[slot], bytes(slot), value => value).then(value => { delivered = value; });
      await settle();
      h.server.check();
      assert.equal(calls().length, before + 1);
      const [starts] = calls().at(-1).values;
      assert.equal(starts.length,1);
      const ordered=route.kind==='transact';
      const labeled=route.wire==='CallItem';
      const expected=ordered ? (labeled?'NumberedStart':'OnceStart') : 'StreamStart';
      assert.equal(starts[0].tag,expected);
      const [length,item]=starts[0].values;
      assert.equal(length,1);
      assert.equal(item.slot, slot);
      assert.deepEqual(item.arg, bytes(slot));
      if (expected==='NumberedStart') assert.equal(item.position,BigInt(route.position));
      if (expected==='StreamStart') {
        stream ??= item.stream;
        assert.deepEqual(item.stream,stream);
        assert.equal(item.p,0n,'compute and granted calls do not advance their stream');
      }
      if (route.loss) {
        h.server.close(h.server.sockets.at(-1), route.loss);
        await settle();
        h.client.reconnect();
        await settle();
        await ready(h);
        if (route.reconnect === 'LocallyUnknown') {
          assert.deepEqual(delivered, {tag: 'LocallyUnknown'});
          assert.equal(calls().length, before + 1, 'granted call was resent');
          continue;
        }
        assert.equal(route.reconnect, 'resend');
        assert.equal(calls().length, before + 2);
        const [retryStart] = calls().at(-1).values[0];
        assert.equal(retryStart.tag,expected);
        const [,retry]=retryStart.values;
        assert.deepEqual([retry.stream, retry.p, retry.slot, retry.arg], [item.stream, item.p, slot, item.arg]);
      }
      const outcome = route.reply === 'Returned' ? returned(slot) : {tag: route.reply};
      const socket=h.server.sockets.at(-1);
      const done=ordered?[]:[{stream:item.stream,p:item.p,outcome}];
      const replies=ordered ? [{handle:item.handle,epoch:item.epoch,position:item.position,send_id:socket.spentCalls-1n,
        result:{tag:labeled?'Decided':'OnceDecided',value:outcome}}] : [];
      h.server.emit(socket,{tag:'Batch',values:[1n,{tag:'Holder'},0n,[],done,[],replies,{tag:'None'},{tag:'None'}]});
      await settle();
      if (route.end) {
        assert.equal(h.client.state, route.end, 'wire InDoubt must end the session');
        assert.notEqual(delivered?.tag, 'InDoubt', 'invalid peer outcome reached the caller');
      } else {
        assert.deepEqual(delivered, outcome);
      }
    }
    h.server.check();
  };
  out.corpus_malformed_peers=async()=>{
    const good=corpus.cases.find(test=>test.name==='ordered_units').steps;
    for(const shape of ['delta_without_value', 'delta_with_value']) {
      const p=await peer(true);
      for(const step of good.slice(1,3))step.up ? await up(p,codec.decode(unhex(step.up))) : await down(p,[step],true);
      await up(p,codec.decode(unhex(good[3].up))); await down(p,[good[4]],true);
      await up(p,codec.decode(unhex(good[5].up)));
      const first=p.handles.get(1), update=translate(p,codec.decode(unhex(good[6].down)));
      const [version,,,groups,outcomes]=update.values;
      const late=watch(p,first.slot,Uint8Array.of(9,0,0,0)); await settle();
      late.id=p.subscribes().at(-1).values[0];
      const value=shape==='delta_with_value' ? {tag:'Some',value:bytes(9)} : {tag:'None'};
      const lateDelta={tag:'Delta',values:[late.id,value,groups[0].values[2],[],[]]};
      const frame={tag:'Batch',values:[version, {tag:'Holder'}, 0n,[groups[0],lateDelta],outcomes,[],update.values[6],{tag:'None'}, {tag: 'None'}]};
      const start=p.log.length;
      p.h.server.emit(p.socket(),frame); await settle();
      assert.deepEqual(p.log.slice(start).filter(e=>e.tag!=='write' && !(e.tag==='change' && e.invalidated)).map(e=>e.tag),[],
        `${shape}: zero partial publication`);
      assert.notEqual(first.handle.rows(0).tag,'Ready',`${shape}: the image keeps no part of the rejected unit`);
      assert.equal(p.h.client.state,'Incompatible',`${shape}: the unit is a protocol error`);
    }
  };
  out.corpus_unknown_room_part=async()=>{
    const p=await peer(true);
    const part={tag:'Waiting',values:[0,{tag:'RoomSeats'}]};
    const frame={tag:'Live',value:[part]}, raw=codec.encode(frame);
    assert.deepEqual(codec.decode(raw),frame);
    const words=new DataView(raw.buffer,raw.byteOffset,raw.byteLength);
    assert.equal(words.getUint32(8,true),0);
    words.setUint32(8,3,true);
    assert.throws(()=>codec.decode(raw));
    p.socket().onmessage({data:raw});
    await settle();
    assert.equal(p.h.client.state,'Incompatible','unknown Room part tag refuses the session');
  };
  out.corpus_bookmark_reconnect=async()=>{
    const h=await setup(undefined,{wants:[],kinds:[],prepare(server){server.welcome=false;}});
    const domain={store:{hi:44n,lo:23n},branch:7};
    const socket=()=>h.server.sockets.at(-1);
    const hello=()=>h.server.sent.findLast(frame=>frame.tag==='Hello').values[2];
    const emit=frame=>h.server.emit(socket(),frame);
    const bookmark=version=>({tag:'Some',value:{...domain,version}});
    const welcome=async()=>{
      const {epoch,credit}=socket();
      emit({tag:'Welcome',values:[caller,epoch,credit,262144,262144n,bytes(3),'test',
        1024n,14000000n,5184000000n,domain.store,domain.branch,{item_bytes:262132,positions:64,retained_bytes:262144n}]});
      await ready(h);
    };
    const reopen=async()=>{
      h.client.reconnect();
      await settle();
    };
    const reset=version=>({tag:'Reset',values:[version,{tag:'Reader'},3n,[],[],[]]});
    assert.deepEqual(hello(),{tag:'None'});
    await welcome();
    emit(batch(11n,[]));
    await settle();
    h.server.close(socket(),1006);
    await settle();
    await reopen();
    assert.deepEqual(hello(),bookmark(11n));

    emit(reset(2n));
    await assert.rejects(h.client.whenReady(),{code:'BookmarkReset'});
    await reopen();
    assert.deepEqual(hello(),bookmark(11n));

    const applied={...domain,version:9n};
    emit({tag:'RefusedOpen',value:{tag:'Behind',value:applied}});
    await assert.rejects(h.client.whenReady(),{code:'Behind',applied});
    await reopen();
    assert.deepEqual(hello(),bookmark(11n));
    await welcome();
    emit(reset(12n));
    await settle();
    h.server.close(socket(),1006);
    await settle();
    await reopen();
    assert.deepEqual(hello(),bookmark(12n));
  };
  out.corpus_revision_reconnect_and_caller_scope=async()=>{
    const commands=[want,wants.find((_, slot)=>queries.has(slot))];
    const firstUnits=[], secondUnits=[];
    const first=await setup(undefined,{wants:commands,kinds:['transact','query'],
      onPublication:unit=>firstUnits.push(unit)});
    const second=await setup(undefined,{wants:commands,kinds:['transact','query'],
      onPublication:unit=>secondUnits.push(unit),
      prepare:server=>{server.caller={issuer:caller.issuer,subject:bytes(...Array(16).fill(9))};}});
    await ready(first); await ready(second);
    const left=first.client.subscribe(commands[1],bytes(1));
    const right=second.client.subscribe(commands[1],bytes(1));
    const initial=first.client.call(want,bytes(5),x=>x);
    const another=second.client.call(want,bytes(23),x=>x);
    await settle();
    const [old]=first.server.sockets, [other]=second.server.sockets;
    const sent=first.server.calls[0].frame;
    const wire=h=>h.server.sent.findLast(frame=>frame.tag==='Subscribe').values[0];
    first.server.emit(old,batch(1n,[complete(wire(first),[row(0,1,5)])]));
    const answered=(version,groups,{frame,send_id},outcome)=>({tag:'Batch',values:[version,{tag:'Holder'},0n,groups,[],[],[
      {handle:frame.handle,epoch:frame.epoch,position:frame.position,send_id,result:{tag:'Decided',value:outcome}}],{tag:'None'},{tag:'None'}]});
    second.server.emit(other,answered(1n,[complete(wire(second),[row(0,1,23)])],second.server.calls[0],returned(23)));
    await settle();
    assert.deepEqual(await another,returned(23));
    assert.deepEqual(left.get(0,bytes(1)).value.value.value,bytes(5));
    assert.deepEqual(right.get(0,bytes(1)).value.value.value,bytes(23));
    assert.deepEqual(firstUnits.flatMap(unit=>unit.fates ?? []),[]);
    const previousWire=wire(first);
    first.server.close(old,1001);
    first.server.revision=bytes(88);
    await settle();
    assert.equal(left.current(),false);
    assert.equal(right.current(),true);
    await first.time.advance(50); await ready(first);
    const latest=first.server.sockets.at(-1);
    assert.notEqual(latest,old);
    assert(wire(first)>previousWire,'a reconnect across a Place revision uses a fresh wire instance');
    const replay=first.server.calls[1].frame;
    for(const key of ['stream','position','key','arg'])assert.deepEqual(replay[key],sent[key]);
    assert(replay.epoch>sent.epoch);
    const stale=codec.encode(answered(2n,[complete(previousWire,[row(0,1,99)])],first.server.calls[0],returned(99)));
    old.onmessage({data:stale});
    await settle();
    assert.equal(left.current(),false);
    assert.deepEqual(firstUnits.flatMap(unit=>unit.fates ?? []),[]);
    first.server.emit(latest,answered(3n,[complete(wire(first),[row(0,1,7)])],first.server.calls[1],returned(5)));
    await settle();
    assert.deepEqual(await initial,returned(5));
    assert.deepEqual(firstUnits.flatMap(unit=>unit.fates ?? []).map(fate=>[fate.outcome,fate.deliveryVersion]),
      [[returned(5),3n]]);
    assert.deepEqual(secondUnits.flatMap(unit=>unit.fates ?? []).map(fate=>fate.outcome),[returned(23)]);
    assert.deepEqual(left.get(0,bytes(1)).value.value.value,bytes(7));
    assert.deepEqual(right.get(0,bytes(1)).value.value.value,bytes(23));

    const privateCall=first.client.call(want,bytes(44),x=>x);
    const changed=assert.rejects(privateCall,{code:'CallerChanged'});
    await settle();
    const fatesBefore=firstUnits.flatMap(unit=>unit.fates ?? []).length;
    const held=structuredClone(first.storage.raw.queue);
    first.server.close(latest,1001);
    first.server.caller=second.server.caller;
    await settle();
    first.client.reconnect();
    await settle();
    assert.equal(first.client.state,'Ready');
    assert.equal(first.server.calls.length,3,'the old Caller\'s pending call is never sent by the new Caller');
    await changed;
    assert.equal(firstUnits.flatMap(unit=>unit.fates ?? []).length,fatesBefore,'the new Caller sees no Fate of the old Caller');
    assert.deepEqual(first.client.pending(),[]);
    assert.deepEqual(first.storage.raw.queue,held);
    assert.equal(left.current(),false);
    assert.deepEqual(secondUnits.flatMap(unit=>unit.fates ?? []).map(fate=>fate.outcome),[returned(23)]);
    assert.deepEqual(right.get(0,bytes(1)).value.value.value,bytes(23));
  };
  return out;
}
