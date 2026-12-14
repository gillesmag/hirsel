import assert from 'node:assert/strict';
import {getEventListeners, once} from 'node:events';
import {inspect} from 'node:util';
import {cp, mkdir, mkdtemp, readFile, writeFile, rm} from 'node:fs/promises';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {pathToFileURL, fileURLToPath} from 'node:url';
import {stripTypeScriptTypes} from 'node:module';
import {spawn} from 'node:child_process';
import {signalLaws} from './client_signals.mjs';
import {realRecoveryLaws, within} from './client_recovery.mjs';
import {corpusLaws as corpusTests} from './client_corpus.mjs';
import {tapLaws, tapLawNames} from './client_tap.mjs';
import {keptLaws} from './client_kept.mjs';

const source = new URL('../../../../crates/hirsel-sdk/client/', import.meta.url);
const bytes = (...values) => Uint8Array.of(...values);
const recovered = {tag:'Some',value:{tag:'Recovered'}};
const unrecovered = {tag:'Some',value:{tag:'Unrecovered'}};
const want = {identity: bytes(1), args_fp: 1n, result_fp: 2n, recovery: recovered};
const other = {identity: bytes(2), args_fp: 3n, result_fp: 4n, recovery: recovered};
const credential = bytes(...Array(16).fill(1));
const caller = {issuer:2,subject:bytes(...Array(16).fill(7))};
const initial = () => ({version:8,installation:2n,generation:1n,caller:null,directory:[],streams:{},queue:{}});
const birth = 14000000n, retention = 5184000000n;
const streamKey = id => typeof id === 'object'
  ? id.t.toString(16).padStart(16,'0') + id.n.toString(16).padStart(16,'0') : String(id);
const savedStream = (state, position=0) => state.streams[state.directory[position]];
const savedQueues = state => state.directory.map(name=>state.streams[name]).filter(record=>record?.ordered);
const callFields = ({stream,p,slot,deadline_ms,arg,trace}) => ({stream,p,slot,deadline_ms,arg,trace});
const returned = n => ({tag:'Returned',value:bytes(n)});
const refused = tag => ({tag:'Refused',value:{tag}});
const call = (stream,p,arg,slot=0,deadline=30000) => ({stream,p,slot,deadline_ms:deadline,arg:bytes(arg),trace:{tag:"None"}});
const equalBytes = (a, b) => a.length === b.length && a.every((x, i) => x === b[i]);
const settle = async () => { for (let i=0;i<40;i++) await new Promise(resolve => setImmediate(resolve)); };
const row = (slot, key, value) => ({slot,key:bytes(key),value:value === undefined
  ? {tag:'None'} : {tag:'Some',value:bytes(value)}});
const complete = (sub, rows, value = bytes()) => ({tag:'Complete',values:[sub,value,rows,[]]});
const delta = (sub, rows, value, events = []) => ({tag:'Delta',values:[sub,value === undefined ? {tag:'None'} : {tag:'Some',value},rows,events,[]]});
const batch = (version, groups, outcomes = [], queued = [], credit = {tag:'None'}, round = {tag:'None'}) => ({tag:'Batch',values:[version, {tag:'Holder'}, 0n,groups,outcomes,[],queued,credit,round]});
const queueReply = ({send_id,frame:{handle,epoch,p}}, outcome) =>
  ({handle,epoch,send_id,position:p,result:{tag:'Decided',value:outcome}});

class Time {
  time=0; serial=0; timers=new Map();
  now=()=>this.time;
  random=()=>0.5;
  set=(fn,ms)=>{const id=++this.serial;this.timers.set(id,{fn,at:this.time+ms});return id;};
  clear=id=>this.timers.delete(id);
  async advance(ms) {
    const end=this.time+ms;
    for (;;) {
      const next=[...this.timers].filter(([,t])=>t.at<=end).sort((a,b)=>a[1].at-b[1].at)[0];
      if (!next) break;
      this.time=next[1].at;this.timers.delete(next[0]);next[1].fn();await settle();
    }
    this.time=end;await settle();
  }
}
class Memory {
  version=8;raw=initial();locks=new Map();waiters=new Map();beforeWrite;afterWrite;images=new Map();onImage;
  async image(key){return this.images.get(key)?.slice()??null;}
  async putImage(key,snapshot,bytesMax){if(snapshot.length<=bytesMax)this.images.set(key,snapshot.slice());this.onImage?.(key);}
  async clearImages(){this.images.clear();}
  async read(){return structuredClone(this.raw);}
  async write(state){await this.beforeWrite?.(state);this.raw=structuredClone(state);await this.afterWrite?.(state);}
  async patch(scope, edits, queue={}) {
    const state = this.raw;
    if (!state || state.installation !== scope.installation || state.generation !== scope.generation ||
        Object.entries(edits).some(([name, record]) =>
          !Object.hasOwn(state.streams, name) || !samePrincipal(state.streams[name].caller, record.caller))) return false;
    const stored = {...state.queue};
    for (const [key, record] of Object.entries(queue)) if (record === null) delete stored[key]; else stored[key] = record;
    await this.write({...state, streams: {...state.streams, ...edits}, queue: stored});
    return true;
  }
  async lock(name,wait) {
    if(this.locks.has(name)) {
      if(!wait)return null;
      await new Promise(resolve=>{const q=this.waiters.get(name)??[];q.push(resolve);this.waiters.set(name,q);});
      return this.lock(name,wait);
    }
    let end;const lost=new Promise(resolve=>{end=resolve;});let released=false;
    const lease={lost,release:async()=>{if(released)return;released=true;this.locks.delete(name);end();this.waiters.get(name)?.shift()?.();}};
    this.locks.set(name,lease);return lease;
  }
}
const samePrincipal = (a, b) => a === b ||
  (a !== null && b !== null && a.issuer === b.issuer && equalBytes(a.subject, b.subject));
const placePrefixes = new WeakMap();
class Server {
  sockets=[];calls=[];sent=[];errors=[];onCall;onHello;placed=true;anonymous=1;windowCalls=5;pauseCredit=false;onLocal;
  constructor(codec,storage){
    this.codec=codec;this.storage=storage;
    this.prefixes=placePrefixes.get(storage)??new Map();
    placePrefixes.set(storage,this.prefixes);
  }
  socket=(_url,protocols=[])=>{
    const entry=protocols.find(p=>p.startsWith('hirsel.bearer.'));
    const s={protocols,token:entry===undefined?undefined:new Uint8Array(Buffer.from(entry.slice(14),'base64url')),epoch:BigInt(this.sockets.length+1),credit:this.emptyCredit(),spentCalls:0n,spentBytes:0n,
      active:new Map(),demand:{calls:0,byte_count:0n,head_bytes:0},onopen:null,onmessage:null,onclose:null,onerror:null,binaryType:'',closed:false,
      send:data=>{
        const f=this.codec.decode(data);this.sent.push(f);
        if(f.tag==='Hello') {
          if(this.welcome===false)return;
          const identity=s.token?(this.caller ?? caller):{issuer:1,subject:bytes(...Array(16).fill(++this.anonymous))};
          s.demand=f.values[1];this.allocate(s,false);
          this.emit(s,{tag:'Welcome',values:[identity,s.epoch,s.credit,262144,262144n,
            this.revision ?? bytes(3),'test',1024n,birth,retention, {hi:0n, lo:0n}, 0, {item_bytes:262132,positions:64,retained_bytes:262144n}]});
          s.principal=identity.subject;this.onHello?.(s,f);
          if(this.placed)for(const _ of f.values[0])this.emit(s,{tag:'Placed',value:{tag:'Ready',value:0}});
        } else if(f.tag==='QueueResume') {
          const {stream,epoch,settled,allocated}=f.value;
          const name=streamKey(stream), persisted=this.storage.raw?.streams[name];
          if(persisted)assert.equal(persisted.ordered.epoch,epoch,'owner epoch committed before claim');
          const claims=s.claims??=new Map();
          const handle=BigInt(claims.size+1);
          claims.set(handle,{stream,epoch});
          const key=Buffer.from(s.principal).toString('hex')+':'+name;
          const q=this.prefixes.get(key)??-1n;
          assert(q>=(settled.tag==='Some'?settled.value:-1n),'Place prefix covers the SDK settlement');
          const ready={tag:'QueueReady',values:[stream,epoch,{tag:'Owned',values:[handle,settled,q<0n?{tag:'None'}:{tag:'Some',value:q}]}]};
          if(this.onClaim)this.onClaim(s,ready);else this.emit(s,ready);
        } else if(f.tag==='Window') {
          const [epoch,demand,calls,bytes]=f.values;
          assert.equal(epoch,s.epoch);
          assert(calls>=s.spentCalls && calls<=s.credit.calls);
          assert(bytes>=s.spentBytes && bytes<=s.credit.byte_count);
          s.spentCalls=calls;s.spentBytes=bytes;s.demand=demand;
          this.allocate(s);
        } else if(f.tag==='Call') {
          const starts=f.values[0];
          const stored=starts.filter(start=>start.tag==='StreamStart').map(start=>start.values[1]);
          const local=starts.filter(start=>start.tag==='LocalStart').map(start=>start.values[1]);
          for(const start of starts) if(start.tag==='NumberedStart'||start.tag==='OnceStart'){
            const [length,item]=start.values, claim=s.claims.get(item.handle);
            assert.equal(claim.epoch,item.epoch);
            assert.equal(length,item.arg.length);
            const send_id=s.spentCalls, name=streamKey(claim.stream);
            this.spend(s,send_id,52+item.key.length+length);
            const value={...item,stream:claim.stream,p:item.position,id:item.position};
            if(start.tag==='NumberedStart'){
              if(this.storage.raw){
                const tx=this.storage.raw.streams[name].ordered;
                assert.ok(tx.allocated>=value.p,'allocated prefix is durable');
                const stored=Object.values(this.storage.raw.queue).find(r=>r.queue===tx.token&&!r.retained&&r.position===value.p);
                assert.deepEqual(stored?.args,item.arg,'immutable request persisted before send');
              }
              this.calls.push({frame:value,socket:s,send_id});
              this.onCall?.(value,s);
            } else {
              this.onLocal?.(value,s);
            }
          }
          try {
            for (const item of stored) {
              const key=streamKey(item.stream)+':'+item.p;
              this.spend(s,key,48+item.arg.byteLength+(item.trace.tag==='Some'?25:0));
              this.calls.push({frame:item,socket:s});
              if (this.storage.raw) {
                const pending=this.storage.raw.streams[streamKey(item.stream)]?.pending;
                assert(pending,'a send requires a durable pending request');
                assert.equal(pending.p,item.p);assert.deepEqual(pending.args,item.arg);
                assert(pending.inflight,'commit_before_send: the send attempt must be durable');
              }
              this.onCall?.(item,s);
            }
            for (const item of local) {
              this.spend(s,'local:'+item.id,32+item.arg.byteLength+(item.trace.tag==='Some'?25:0));
              this.onLocal?.(item,s);
            }
          }catch(e){this.errors.push(e);}
        }
      },
      close:(code)=>{if(code!==undefined && code!==1000 && (code<3000 || code>4999))throw new Error('WebSocket.close forbids reserved codes');s.closed=true;},
    };
    this.sockets.push(s);queueMicrotask(()=>s.onopen?.());return s;
  };
  emptyCredit(){return {calls:0n,byte_count:0n,share_calls:0,share_bytes:0n};}
  spend(socket,key,size){
    socket.spentCalls++;
    socket.spentBytes+=BigInt(size);
    assert(socket.spentCalls<=socket.credit.calls && socket.spentBytes<=socket.credit.byte_count,
      'an item must fit the cumulative grant');
    socket.active.set(key,BigInt(size));
  }
  allocate(socket,announce=true){
    if(this.pauseCredit)return;
    const demand=socket.demand;
    if(demand.head_bytes>262132){
      if(announce)this.emit(socket,{tag:'WindowRefused',values:[socket.epoch,demand.head_bytes,262132]});
      return;
    }
    const calls=Math.min(this.windowCalls,demand.calls);
    const bytes=demand.byte_count;
    const activeBytes=[...socket.active.values()].reduce((sum,n)=>sum+n,0n);
    const countRoom=socket.spentCalls+BigInt(Math.max(0,calls-socket.active.size));
    const byteRoom=socket.spentBytes+(bytes>activeBytes ? bytes-activeBytes : 0n);
    const prior=socket.credit;
    socket.credit={calls:countRoom>prior.calls ? countRoom : prior.calls,
      byte_count:byteRoom>prior.byte_count ? byteRoom : prior.byte_count,
      share_calls:calls,share_bytes:bytes};
    if(announce && Object.keys(prior).some(key=>prior[key]!==socket.credit[key]))
      this.emit(socket,{tag:'Credit',values:[socket.epoch,socket.credit]});
  }
  emit(socket,frame){
    const data=this.codec.encode(frame);
    queueMicrotask(()=>{if(!socket.closed)socket.onmessage?.({data:data.buffer.slice(data.byteOffset,data.byteOffset+data.byteLength)});});
    const outcomes=frame.tag==='Batch' ? frame.values[4] : frame.tag==='Reset' ? frame.values[3] : [];
    const local=frame.tag==='Batch' ? frame.values[5] : frame.tag==='Reset' ? frame.values[4] : [];
    const ordered=frame.tag==='Batch'?frame.values[6]:frame.tag==='Reset'?frame.values[5]:[];
    let freed=false;
    for(const row of ordered){
      if(row.result.tag==='Decided'){
        const claim=socket.claims.get(row.handle);
        const key=Buffer.from(socket.principal).toString('hex')+':'+streamKey(claim.stream);
        const prior=this.prefixes.get(key)??-1n;
        if(row.position===prior+1n)this.prefixes.set(key,row.position);
        else assert(row.position<=prior,'Place commits a contiguous prefix');
      }
      freed=socket.active.delete(row.send_id)||freed;
    }
    for(const row of outcomes)freed=socket.active.delete(streamKey(row.stream)+':'+row.p)||freed;
    for(const row of local)freed=socket.active.delete('local:'+row.id)||freed;
    if(freed)this.allocate(socket);
  }
  answer(socket,stream,p,outcome,tag='Batch',version=1n,result='Decided'){
    if(stream===0)stream=this.calls.findLast(row=>row.socket===socket)?.frame.stream;
    const sent=this.calls.findLast(row=>row.socket===socket&&streamKey(row.frame.stream)===streamKey(stream)&&row.frame.p===p);
    if(sent?.send_id!==undefined){
      const {handle,epoch}=sent.frame;
      const reply={handle,epoch,send_id:sent.send_id,position:p,result:{tag:result,value:outcome}};
      this.emit(socket,tag==='Batch'?{tag,values:[version,{tag:'Holder'},0n,[],[],[],[reply],{tag:'None'},{tag:'None'}]}:
        {tag,values:[version,{tag:'Holder'},0n,[],[],[reply]]});return;
    }
    const row={stream,p,outcome};
    this.emit(socket,tag==='Batch'?batch(1n,[],[row]):{tag,values:[1n,{tag:'Holder'},0n,[row],[],[]]});
  }
  close(socket,code,reason){socket.closed=true;socket.onclose?.({code,reason});}
  check(){if(this.errors.length)throw this.errors[0];}
}

class Ledger {
  streams=new Map();effects=0;byValue=new Map();
  attempt(principal,frame) {
    const {stream,p,arg}=frame,k=Buffer.from(principal).toString('hex')+':'+streamKey(stream);
    const entries=this.streams.get(k)??new Map(), old=entries.get(p);
    if(old)return equalBytes(arg,old.arg)&&equalBytes(frame.key,old.key)?old.outcome:refused('RequestMismatch');
    assert.equal(p,BigInt(entries.size));
    this.effects++;
    this.byValue.set(arg[0],(this.byValue.get(arg[0])??0)+1);
    const outcome=returned(arg[0]);
    entries.set(p,{arg:arg.slice(),key:frame.key.slice(),outcome});
    this.streams.set(k,entries);
    return outcome;
  }
}

function observeSubscription(client, want, args, read, end, decode) {
  const sub = client.subscribe(want, args, decode);
  const stop = client.observe(unit => {
    if (unit.tag === 'Batch') {
      for (const {handle, change} of unit.content) {
        if (handle === sub.id && (change.value || change.rows.length)) read?.(sub, change);
      }
    } else if (unit.tag === 'Gap' && unit.handles.includes(sub.id)) {
      read?.(sub, {invalidated:true,replaced:false,rows:[]});
    } else if (unit.tag === 'Ended' && unit.handle === sub.id) {
      stop();
      end?.(unit.reason);
    }
  });
  return sub;
}

export async function loadRuntime(mutant) {
  const root=await mkdtemp(join(tmpdir(),'hirsel-client-'));
  const dir=join(root,'client');
  try {
    await mkdir(dir);
    await writeFile(join(root,'package.json'),'{"type":"module"}');
    await cp(new URL('protocol/',source),join(dir,'protocol'),{recursive:true});
    await cp(new URL('http-subscribe.js',source),join(dir,'http-subscribe.js'));
    for(const name of ['bindings','browser','live','client-api','cover','credit','deadlines','delivery','durable-browser','event','fifo','image','inbox','kept','kernel','lanes','local','local-domain','local-feed','memory','node','node-kept','ordered','outcome','persistence','publication','publication-driver','queues','recovery-driver','room','round-trip','session','signals','snapshots','state','subscriptions','tap','testing']) {
      let text=await readFile(new URL(name+'.ts',source),'utf8');
      if(mutant)text=mutant(name,text);
      await writeFile(join(dir,name+'.js'),stripTypeScriptTypes(text,{mode:'transform'}));
    }
    const client=await import(pathToFileURL(join(dir,'live.js')).href);
    const node=await import(pathToFileURL(join(dir,'node.js')).href);
    const persistence=await import(pathToFileURL(join(dir,'persistence.js')).href);
    const browser=await import(pathToFileURL(join(dir,'durable-browser.js')).href);
    const signals=await import(pathToFileURL(join(dir,'signals.js')).href);
    const memory=await import(pathToFileURL(join(dir,'memory.js')).href);
    const tap=await import(pathToFileURL(join(dir,'tap.js')).href);
    const cover=await import(pathToFileURL(join(dir,'cover.js')).href);
    const feeds=await import(pathToFileURL(join(dir,'local-feed.js')).href);
    return {tap,...cover,...feeds,...client,...node,...persistence,...browser,...memory,...signals,dir,dispose:()=>rm(root,{recursive:true,force:true})};
  }catch(error){
    await rm(root,{recursive:true,force:true});
    throw error;
  }
}

export async function recoveryLaws(compiler, executable, sdk, only) {
  const runtime = await loadRuntime();
  try {
    await realRecoveryLaws(runtime, compiler, executable, sdk, only);
  } finally {
    await runtime.dispose();
  }
}

export async function laws(codec, only, mutant, entries, http, corpus) {
  const runtime=await loadRuntime(mutant), tests={};
  const clients=[];
  async function setup(storage=new Memory(),{tap:tapped,...options}={}) {
    const time=new Time(),server=new Server(codec,storage),events=[],awaited=new Set();
    const opts={url:'ws://scripted',storage,frame:codec,wants:[want],kinds:['transact'],socket:server.socket,clock:time,
      credential:async()=>credential,...options,onPublication:unit=>{
        for(const fate of unit.fates??[])if(!awaited.has(fate.intent))events.push(fate.outcome);
        options.onPublication?.(unit);
      }};
    options.prepare?.(server);
    const opened=tapped?await runtime.tap.open(opts,tapped===true?{}:tapped):{client:await runtime.Client.open(opts)};
    const {client,tap}=opened;clients.push(client);
    for(const name of ['call','callHttp']){
      const send=client[name].bind(client);
      client[name]=(...args)=>{
        const answer=send(...args),{intent}=answer;
        if(intent!==undefined){awaited.add(intent);const done=()=>awaited.delete(intent);answer.then(done,done);}
        return answer;
      };
    }
    await settle();
    const sink=[];
    return {client,server,storage,time,events,tap,opts,get diagnostics(){return tap?tap.diagnostics().map(d=>d.message):sink;}};
  }
  async function ready(h){await h.client.whenReady();h.server.check();}
  tests.refuses_driver_of_another_version=async()=>{
    const storage=new Memory();storage.version=7;
    const original=structuredClone(storage.raw);
    await assert.rejects(setup(storage),error=>
      error instanceof runtime.StorageVersion && error.found===7 && error.current===8);
    assert.deepEqual(storage.raw,original);
  };
  tests.refuses_v7_before_recovery=async()=>{
    const storage=new Memory();
    storage.raw={...initial(),version:7};
    const original=structuredClone(storage.raw);
    let writes=0,clears=0;
    storage.write=async()=>{writes++;};
    storage.clearImages=async()=>{clears++;};
    await assert.rejects(setup(storage),error=>
      error instanceof runtime.StorageVersion && error.found===7 && error.current===8);
    assert.deepEqual(storage.raw,original);
    assert.equal(writes,0);
    assert.equal(clears,0);
  };
  tests.release_change_on_welcome=async()=>{
    const booted='41'.repeat(32), first='42'.repeat(32), second='43'.repeat(32);
    const navigation=Object.getOwnPropertyDescriptor(performance,'getEntriesByType');
    let timing=[];
    Object.defineProperty(performance,'getEntriesByType',{configurable:true,value:type=>
      type==='navigation'?[{name:'https://example.test/place/child/',serverTiming:timing}]:[]});
    try {
      for(const fromNavigation of [true,false]){
        timing=fromNavigation?[{name:'hirsel-release',description:booted}]:[];
        const reports=[],fetches=[];
        const h=await setup(undefined,{
          url:'wss://example.test/place/child/hirsel',
          http:{url:'https://example.test/place/child/hirsel',fetch:async(url,init)=>{
            fetches.push([url.href,init.cache,init.redirect]);
            return Response.json({deployment:booted});
          }},
          prepare:server=>{server.revision=Buffer.from(first,'hex');},
          onRelease:(page,serving)=>reports.push([page,serving]),
        });
        await ready(h);
        assert.deepEqual(reports,[[booted,first]]);
        for(const release of [first,second]){
          h.server.revision=Buffer.from(release,'hex');
          h.server.close(h.server.sockets.at(-1),1006,'');
          await settle();await h.time.advance(60000);await settle();
        }
        assert.deepEqual(reports,[[booted,first],[booted,second]]);
        assert.deepEqual(fetches,fromNavigation?[]:[['https://example.test/place/child/hirsel/status','no-store','error']]);
      }
    } finally {
      if(navigation) Object.defineProperty(performance,'getEntriesByType',navigation);
      else delete performance.getEntriesByType;
    }
  };
  tests.hold_40_ordered_prefix=async()=>{
    for(const name of [undefined,'ordered']){
      const h=await setup(undefined,{prepare:server=>{server.windowCalls=64;}});
      await ready(h);
      const answers=Array.from({length:40},(_,i)=>h.client.call(want,bytes(i),x=>x,name?{queue:name}:undefined));
      await Promise.all(answers.map(call=>call.stored));
      await settle();
      h.server.check();
      assert.equal(h.server.calls.length,40,'the last position reaches the peer while the first answer is held');
      const sent=h.server.calls, first=sent[0].frame;
      for(const [i,{frame,socket}] of sent.entries()){
        assert.deepEqual(frame.stream,first.stream);
        assert.equal(frame.p,BigInt(i));assert.equal(frame.arg[0],i);
        h.server.answer(socket,frame.stream,frame.p,returned(i));
      }
      assert.deepEqual(await Promise.all(answers),answers.map((_,i)=>returned(i)));
      await settle();
      const last=h.server.sent.filter(frame=>frame.tag==='Window'&&frame.values[4].length).at(-1);
      assert.equal(last.values[4][0].through,39n);
      await h.client.close();
    }
  };
  tests.ordered_delivery_crash_cuts=async()=>{
    const storage=new Memory(), cuts=new Map(), first=[];
    const h=await setup(storage,{onPublication:unit=>{
      if(!unit.fates?.length)return;
      first.push(...unit.fates);
      cuts.set('callback',structuredClone(storage.raw));
    }});
    await ready(h);
    storage.afterWrite=state=>{
      const debts=Object.values(state.queue).filter(row=>row.delivery);
      if(debts.length)cuts.set('settled',structuredClone(state));
    };
    const promises=[3,8].map(i=>h.client.call(want,bytes(i),x=>x));
    await Promise.all(promises.map(call=>call.stored));
    await settle();
    const rows=h.server.calls.map(({send_id,frame})=>({send_id,handle:frame.handle,epoch:frame.epoch,position:frame.p,
      result:{tag:'Decided',value:returned(frame.arg[0])}}));
    h.server.emit(h.server.sockets[0],{tag:'Batch',values:[19n,{tag:'Holder'},0n,[],[],[],rows,{tag:'None'},{tag:'None'}]});
    await Promise.all(promises);
    await settle();
    cuts.set('receipt',structuredClone(storage.raw));
    assert.deepEqual([...cuts.keys()],['settled','callback','receipt']);
    for(const [cut,raw] of cuts){
      const disk=new Memory();disk.raw=raw;
      const units=[],r=await setup(disk,{prepare:s=>{s.prefixes=new Map(h.server.prefixes);},
        onPublication:unit=>{if(unit.fates?.length)units.push(unit);}});
      await ready(r);await settle();
      assert.equal(r.server.calls.length,0);
      if(cut==='receipt')assert.deepEqual(units,[]);
      else{
        assert.equal(units.length,1);assert.equal(units[0].tag,'Gap');
        assert.deepEqual(units[0].fates,first);
        assert.deepEqual(first.map(f=>[f.intent,f.deliveryVersion]),promises.map(p=>[p.intent,19n]));
      }
      assert.equal(Object.keys(disk.raw.queue).length,0);
      await r.client.close();
    }
  };
  tests.ordered_missing_history_releases_only_unsent=async()=>{
    for(const settled of [false,true]){
      const fates=[],h=await setup(undefined,{prepare:server=>{server.windowCalls=1;},
        onPublication:unit=>fates.push(...unit.fates??[])});
      await ready(h);
      const a=h.client.call(want,bytes(3),x=>x);
      await a.stored;await settle();
      const [{frame:head,socket}]=h.server.calls;
      if(settled){h.server.answer(socket,head.stream,0n,returned(3));assert.deepEqual(await a,returned(3));}
      const original=streamKey(head.stream);
      h.server.onClaim=(peer,response)=>{
        if(streamKey(response.values[0])===original)response.values[2]={tag:'HistoryMissing'};
        h.server.emit(peer,response);
      };
      h.server.close(socket,1006,'');await settle();
      const z=h.client.call(want,bytes(9),x=>x);await z.stored;
      await h.time.advance(60000);await settle();
      assert.equal(h.server.calls.length,2);
      const next=h.server.calls[1];
      assert.notEqual(streamKey(next.frame.stream),original);
      assert.equal(next.frame.p,0n);assert.deepEqual(next.frame.arg,bytes(9));
      if(!settled)assert.deepEqual(await a,{tag:'LocallyUnknown'});
      h.server.answer(next.socket,next.frame.stream,0n,returned(9));assert.deepEqual(await z,returned(9));
      assert.deepEqual(fates.filter(f=>f.intent===a.intent||f.intent===z.intent).map(f=>[f.intent,f.outcome]),
        [[a.intent,settled?returned(3):{tag:'LocallyUnknown'}],[z.intent,returned(9)]]);
      await h.client.close();
    }
  };
  tests.ordered_adopted_capacity_and_failure=async()=>{
    const source=await setup();
    await ready(source);
    const first=source.client.call(want,bytes(19),x=>x);
    await first.stored;await settle();
    const [sent]=source.server.calls;
    const raw=structuredClone(source.storage.raw), name=streamKey(sent.frame.stream);
    await source.client.close();
    assert.deepEqual(await first,{tag:'LocallyUnknown'});
    const disk=new Memory();disk.raw=raw;
    let enough=false;
    const sizes=[],units=[];
    const h=await setup(disk,{onQueueCapacity:(...size)=>sizes.push(size),
      onPublication:unit=>units.push(...(unit.fates??[]).filter(f=>f.intent===first.intent)),
      prepare:server=>{
        server.prefixes=new Map(source.server.prefixes);
        server.onClaim=(socket,frame)=>{
          if(!enough)frame.values[2]={tag:'QueueCapacity',values:[0n,91n,4096n]};
          server.emit(socket,frame);
        };
      }});
    await ready(h);await settle();
    assert.deepEqual(sizes,[[name,0n,91n,4096n]]);
    assert.equal(h.server.calls.length,0);assert.deepEqual(units,[]);
    const held=disk.raw.streams[name].ordered;
    assert.equal(held.allocated,0n);assert.equal(held.settled,undefined);
    assert.deepEqual(Object.values(disk.raw.queue).map(r=>[r.intent,r.position,r.args]),[[first.intent,0n,bytes(19)]]);
    enough=true;h.server.close(h.server.sockets.at(-1),1006,'');
    await settle();await h.time.advance(60000);await settle();
    assert.equal(h.server.calls.length,1);
    const [retry]=h.server.calls;
    assert.deepEqual([retry.frame.stream,retry.frame.p,retry.frame.arg],[sent.frame.stream,0n,bytes(19)]);
    const failure=refused('NoEntry');
    h.server.answer(retry.socket,retry.frame.stream,retry.frame.p,failure);
    await settle();
    assert.deepEqual(units.map(f=>[f.intent,f.outcome]),[[first.intent,failure]]);
    const [record]=Object.values(disk.raw.queue);
    assert.deepEqual(record.retained.outcome,failure);assert.equal(record.delivery,undefined);
    assert.equal(disk.raw.streams[name].ordered.settled,0n);
    await h.client.acknowledge(first.intent);
    assert.equal(Object.keys(disk.raw.queue).length,0);
    assert.equal(disk.raw.streams[name].ordered.settled,0n);
  };
  tests.ordered_handoff_rechecks_lease=async()=>{
    const storage=new Memory(), fates=[];
    const h=await setup(storage,{onPublication:unit=>fates.push(...unit.fates??[])});
    await ready(h);
    const call=h.client.call(want,bytes(19),x=>x);
    await call.stored;await settle();
    let fenced=false;
    storage.afterWrite=async state=>{
      if(fenced||!Object.values(state.queue).some(r=>r.delivery))return;
      fenced=true;
      const lock=[...storage.locks].find(([name])=>name.includes('queue'));
      assert(lock);await lock[1].release();
    };
    const [sent]=h.server.calls;
    h.server.answer(sent.socket,sent.frame.stream,sent.frame.p,returned(19));
    await settle();
    assert(fenced);
    assert.equal(fates.filter(f=>f.intent===call.intent&&f.outcome.tag==='Returned').length,0);
    const [record]=Object.values(storage.raw.queue);
    assert.deepEqual(record.delivery.outcome,returned(19));
  };
  tests.mixed_live_epoch_barrier=async()=>{
    for(const outcome of [{tag:'Abandoned'},refused('Deadline')]){
      const once={...other,recovery:unrecovered}, trace=[];
      let releaseClaim, u;
      const h=await setup(undefined,{wants:[want,once],kinds:['transact','transact'],
        prepare:server=>{
          server.onLocal=(item,socket)=>{u={item,socket};trace.push('U sent');};
          server.onClaim=(socket,ready)=>{
            if(ready.values[1]===1n)server.emit(socket,ready);
            else {trace.push('fence');releaseClaim=()=>server.emit(socket,ready);}
          };
        },onPublication:unit=>{for(const f of unit.fates??[])trace.push(f.outcome.tag);}});
      await ready(h);
      const [a,b,z]=[want,once,want].map((w,i)=>h.client.call(w,bytes(i),x=>x));
      await Promise.all([a.stored,b.stored,z.stored]);await settle();
      const socket=h.server.sockets[0], head=h.server.calls[0].frame;
      assert.equal(h.server.calls.length,1);assert.equal(u,undefined);
      h.server.answer(socket,head.stream,0n,returned(0));await a;await settle();
      assert.deepEqual(trace,['Returned','U sent']);
      const item=u.item, row={send_id:item.id,handle:item.handle,epoch:item.epoch,position:item.id,result:{tag:'OnceDecided',value:outcome}};
      h.server.emit(socket,{tag:'Batch',values:[2n,{tag:'Holder'},0n,[],[],[],[row],{tag:'None'},{tag:'None'}]});await settle();
      if(outcome.tag==='Abandoned'){
        assert.deepEqual(trace,['Returned','U sent','fence']);assert.equal(h.server.calls.length,1);
        releaseClaim();await settle();
        assert.deepEqual(await b,{tag:'LocallyUnknown'});
      }else assert.deepEqual(await b,outcome);
      assert.equal(h.server.sockets.length,1);assert.equal(h.server.calls.length,2);
      assert.equal(h.server.calls[1].frame.p,1n);
      const suffix=h.server.calls[1].frame;
      h.server.emit(socket,{tag:'Batch',values:[3n,{tag:'Holder'},0n,[],[],[],[{send_id:h.server.calls[1].send_id,
        handle:suffix.handle,epoch:suffix.epoch,position:1n,result:{tag:'Decided',value:returned(2)}}],{tag:'None'},{tag:'None'}]});
      assert.deepEqual(await z,returned(2));await h.client.close();
    }
  };
  tests.lone_call_untimed=async()=>{
    const h=await setup(undefined,{prepare:server=>{
      server.onCall=(item,socket)=>server.answer(socket,item.stream,item.p,returned(item.arg[0]));
    }});
    await ready(h);
    const at=h.time.now();
    assert.deepEqual(await h.client.call(want,bytes(7),x=>x),returned(7));
    assert.equal(h.time.now(),at);
    assert.equal(h.server.calls.length,1);
  };
  tests.idle_credit_survives_until_share_withdrawal=async()=>{
    const h=await setup();
    await ready(h);
    const socket=h.server.sockets[0];
    h.server.pauseCredit=true;
    const credit=(share_calls,share_bytes)=>{
      socket.credit={calls:2n,byte_count:4096n,share_calls,share_bytes};
      h.server.emit(socket,{tag:'Credit',values:[socket.epoch,socket.credit]});
    };
    credit(2,4096n);await settle();
    const windows=()=>h.server.sent.filter(frame=>frame.tag==='Window');
    assert.deepEqual(windows(),[],'an idle holder keeps its advertised credit');
    const answer=h.client.call(want,bytes(7),x=>x);
    await new Promise(resolve=>setImmediate(resolve));
    assert.deepEqual(h.server.calls.map(x=>x.frame.arg),[bytes(7)]);
    const {stream,p}=h.server.calls[0].frame;
    h.server.answer(socket,stream,p,returned(7));
    assert.deepEqual(await answer,returned(7));await settle();
    credit(0,0n);await settle();
    assert.deepEqual(windows().at(-1).values,[socket.epoch,{calls:0,byte_count:0n,head_bytes:0},2n,4096n,[]]);
    h.server.check();
  };
  tests.serial_refills_share_the_advertised_window=async()=>{
    const compute={...want,recovery:{tag:'None'}};
    const h=await setup(new Memory(),{wants:[compute],kinds:['compute'],prepare:server=>{
      server.pauseCredit=true;
      server.onHello=socket=>{
        socket.credit={calls:1n,byte_count:4096n,share_calls:1,share_bytes:4096n};
        server.emit(socket,{tag:'Credit',values:[socket.epoch,socket.credit]});
      };
      server.onCall=(item,socket)=>{
        socket.credit={...socket.credit,calls:socket.spentCalls+1n,byte_count:socket.spentBytes+4096n};
        server.emit(socket,{tag:'Credit',values:[socket.epoch,socket.credit]});
        server.answer(socket,item.stream,item.p,returned(item.arg[0]));
      };
    }});
    await ready(h);
    async function invoke(n) {
      await h.client.whenReady();
      return await h.client.call(compute,bytes(n),x=>x);
    }
    const scenario=async n=>await invoke(n);
    const bounded=async n=>await within(scenario(n),'serial compute');
    for(let i=1;i<=8;i++)assert.deepEqual(await bounded(i),returned(i));
    await settle();
    assert.deepEqual(h.server.calls.map(x=>x.frame.arg[0]),[1,2,3,4,5,6,7,8]);
    const windows=h.server.sent.filter(frame=>frame.tag==='Window').map(frame=>frame.values[1].calls);
    assert.deepEqual(windows,[1,0]);
    h.server.check();
  };
  tests.named_queue_refills_share_the_advertised_window=async()=>{
    const h=await setup(undefined,{prepare:server=>{
      server.pauseCredit=true;
      const refill=socket=>{
        socket.credit={calls:socket.spentCalls+1n,byte_count:socket.spentBytes+4096n,share_calls:1,share_bytes:4096n};
        server.emit(socket,{tag:'Credit',values:[socket.epoch,socket.credit]});
      };
      server.onHello=refill;
      server.onCall=(item,socket)=>{
        refill(socket);
        server.answer(socket,item.stream,item.p,returned(item.arg[0]));
      };
    }});
    await ready(h);
    for(let i=1;i<=8;i++)
      assert.deepEqual(await h.client.call(want,bytes(i),x=>x,{queue:'transfers'}),returned(i));
    await settle();
    const calls=h.server.sent.filter(frame=>frame.tag==='Call');
    assert.deepEqual(calls.map(frame=>frame.values[0].map(start=>start.values[1].arg[0])),[[1],[2],[3],[4],[5],[6],[7],[8]]);
    assert.deepEqual(h.server.sent.filter(frame=>frame.tag==='Window').map(frame=>frame.values[1].calls),[1,0]);
    h.server.check();
  };
  tests.ordered_refill_carries_the_settled_cursor=async()=>{
    const h=await setup(undefined,{prepare:server=>{server.windowCalls=2;}});
    await ready(h);
    const invoke=n=>h.client.call(want,bytes(n),x=>x);
    const answers=[invoke(1),invoke(2),invoke(3)];
    await Promise.all(answers.map(call=>call.stored));
    await settle();
    assert.equal(h.server.calls.length,2);
    const {socket,frame:{stream}}=h.server.calls[0];
    h.server.pauseCredit=true;
    const sent=h.server.sent.length;
    let fourth;
    const refill=answers[0].then(()=>{fourth=invoke(4);return fourth.stored;});
    h.server.answer(socket,stream,0n,returned(1));
    await refill;
    await settle();
    assert.deepEqual(h.server.sent.slice(sent).filter(frame=>frame.tag==='Window'),[]);
    h.server.pauseCredit=false;
    h.server.allocate(socket);
    await settle();
    const call=h.server.sent.slice(sent).find(frame=>frame.tag==='Call');
    assert.deepEqual(call.values[0].map(start=>start.values[1].position),[2n]);
    assert.deepEqual(call.values[1],[{handle:h.server.calls[0].frame.handle,epoch:h.server.calls[0].frame.epoch,through:0n}]);
    for(let i=1;i<4;i++){
      h.server.answer(socket,stream,BigInt(i),returned(i+1));
      await settle();
    }
    assert.deepEqual(await Promise.all([...answers,fourth]),[1,2,3,4].map(returned));
    const tail=h.server.sent.findLast(frame=>frame.tag==='Window'&&frame.values[4].length);
    assert.equal(tail.values[4][0].through,3n);
    h.server.check();
  };
  tests.pipelined_credit_updates_share_one_call_frame=async()=>{
    const compute={...want,recovery:{tag:'None'}};
    const h=await setup(new Memory(),{wants:[compute],kinds:['compute'],prepare:server=>{server.windowCalls=2;}});
    await ready(h);
    const inputs=[1,2,3,4,5,6,7,8];
    const answers=inputs.map(n=>h.client.call(compute,bytes(n),x=>x));
    await settle();
    const sent=()=>h.server.sent.filter(frame=>frame.tag==='Call').map(frame=>frame.values[0].map(start=>start.values[1].arg[0]));
    assert.deepEqual(sent(),[[1,2]]);
    h.server.pauseCredit=true;
    const socket=h.server.sockets[0];
    const grant=calls=>{
      socket.credit={...socket.credit,calls:BigInt(calls),share_calls:calls};
      h.server.emit(socket,{tag:'Credit',values:[socket.epoch,socket.credit]});
    };
    const windows=()=>h.server.sent.filter(frame=>frame.tag==='Window').length;
    const before=windows();
    grant(3);await settle();
    grant(8);await settle();
    assert.deepEqual(sent(),[[1,2]]);
    assert.equal(windows(),before);
    await h.time.advance(1);
    assert.deepEqual(sent(),[[1,2],[3,4,5,6,7,8]]);
    assert(windows()-before<=1);
    for(const {frame} of h.server.calls)h.server.answer(socket,frame.stream,frame.p,returned(frame.arg[0]));
    assert.deepEqual(await Promise.all(answers),inputs.map(returned));
    h.server.check();
  };
  tests.credit_fenced=async()=>{
    const h=await setup(undefined,{prepare:server=>{server.windowCalls=1;}});
    await ready(h);
    const first=h.client.call(want,bytes(7),x=>x);await settle();
    const socket=h.server.sockets[0],grant=socket.credit;
    h.server.pauseCredit=true;
    const second=h.client.call(want,bytes(8),x=>x);await settle();
    h.server.emit(socket,{tag:'Credit',values:[socket.epoch+1n,{...grant,calls:20n,byte_count:1000n}]});
    h.server.emit(socket,{tag:'Credit',values:[socket.epoch,{...grant,calls:0n,byte_count:1000n}]});
    await settle();
    assert.equal(h.server.calls.length,1);
    h.server.pauseCredit=false;
    const sent=h.server.calls[0].frame;
    h.server.answer(socket,sent.stream,sent.p,returned(7));
    assert.deepEqual(await first,returned(7));
    await settle();
    assert.equal(h.server.calls.length,2);
    const next=h.server.calls[1].frame;
    h.server.answer(socket,next.stream,next.p,returned(8));
    assert.deepEqual(await second,returned(8));
    h.server.check();
  };
  tests.credit_exact_item_bytes=async()=>{
    const charge=72;
    for(const entry of [want,{...want,recovery:unrecovered}]){
      const h=await setup(new Memory(),{wants:[entry]});
      await ready(h);
      const socket=h.server.sockets[0];
      h.server.pauseCredit=true;
      h.client.call(entry,bytes(7,8),x=>x).catch(()=>{});await settle();
      assert.deepEqual(socket.demand,{calls:1,byte_count:BigInt(charge),head_bytes:charge});
      const grant=n=>{
        socket.credit={calls:1n,byte_count:BigInt(n),share_calls:1,share_bytes:BigInt(n)};
        h.server.emit(socket,{tag:'Credit',values:[socket.epoch,socket.credit]});
      };
      const sent=()=>h.server.sent.filter(f=>f.tag==='Call');
      grant(charge-1);await settle();
      assert.equal(sent().length,0);
      grant(charge);await settle();
      assert.deepEqual(sent().map(f=>codec.encode(f).byteLength),[charge+12]);
      h.server.check();
      await h.client.close();
    }
  };
  tests.piggybacked_credit_conserves_window=async()=>{
    const h=await setup(undefined,{prepare:server=>{server.windowCalls=1;}});
    await ready(h);
    const socket=h.server.sockets[0];
    const first=h.client.call(want,bytes(1),x=>x);
    const second=h.client.call(want,bytes(2),x=>x);
    await Promise.all([first.stored,second.stored]);await settle();
    assert.equal(h.server.calls.length,1);
    h.server.pauseCredit=true;
    const sent0=h.server.calls[0];
    const raised={calls:socket.credit.calls+1n,byte_count:socket.credit.byte_count+71n,share_calls:1,share_bytes:71n};
    socket.credit=raised;
    h.server.emit(socket,batch(1n,[],[],[{
      send_id:sent0.send_id,handle:sent0.frame.handle,epoch:sent0.frame.epoch,position:sent0.frame.p,
      result:{tag:'Decided',value:returned(1)},
    }],{tag:'Some',value:raised}));
    assert.deepEqual(await first,returned(1));
    await settle();
    assert.equal(h.server.calls.length,2,'piggybacked Credit on Batch must unlock the waiting call');
    const sent1=h.server.calls[1];
    const third=h.client.call(want,bytes(3),x=>x);
    await third.stored;await settle();
    assert.equal(h.server.calls.length,2);
    h.server.emit(socket,batch(2n,[],[],[{
      send_id:sent1.send_id,handle:sent1.frame.handle,epoch:sent1.frame.epoch,position:sent1.frame.p,
      result:{tag:'Decided',value:returned(2)},
    }],{tag:'Some',value:{...raised,calls:raised.calls-1n}}));
    assert.deepEqual(await second,returned(2));
    await settle();
    assert.equal(h.server.calls.length,2,'stale piggybacked Credit must not grant extra room');
    h.server.emit(socket,batch(3n,[],[],[],{tag:'Some',value:raised}));
    await settle();
    assert.equal(h.server.calls.length,2,'duplicate piggybacked Credit must not double-grant');
    const nextGrant={calls:raised.calls+2n,byte_count:raised.byte_count+142n,share_calls:2,share_bytes:142n};
    socket.credit=nextGrant;
    h.server.emit(socket,batch(4n,[],[],[],{tag:'Some',value:nextGrant}));
    await settle();
    assert.equal(h.server.calls.length,3);
    const sent2=h.server.calls[2];
    h.server.emit(socket,batch(5n,[],[],[{
      send_id:sent2.send_id,handle:sent2.frame.handle,epoch:sent2.frame.epoch,position:sent2.frame.p,
      result:{tag:'Decided',value:returned(3)},
    }],{tag:'None'}));
    assert.deepEqual(await third,returned(3));
    await settle();
    const windowsBefore=h.server.sent.filter(f=>f.tag==='Window').length;
    const withdrawn={...nextGrant,share_calls:0,share_bytes:0n};
    socket.credit=withdrawn;
    h.server.emit(socket,batch(6n,[],[],[],{tag:'Some',value:withdrawn}));
    await settle();
    const windowsAfter=h.server.sent.filter(f=>f.tag==='Window');
    assert(windowsAfter.length>windowsBefore,'share withdrawal riding on Batch must forfeit excess credit');
    const lastWindow=windowsAfter.at(-1);
    assert.equal(lastWindow.values[2],nextGrant.calls,'excess calls must be forfeited cleanly');
    assert.equal(lastWindow.values[3],nextGrant.byte_count,'excess bytes must be forfeited cleanly');
    h.server.check();
    await h.client.close();
  };
  tests.window_cursor_piggybacks_on_call_and_flushes_when_idle=async()=>{
    const compute={...want,identity:bytes(9,9),recovery:{tag:'None'}};
    const h=await setup(undefined,{wants:[want,compute],kinds:['transact','compute'],prepare:server=>{
      server.windowCalls=8;
    }});
    await ready(h);
    const socket=h.server.sockets[0];
    h.server.pauseCredit=true;
    const steady={calls:4n,byte_count:1024n,share_calls:4,share_bytes:1024n};
    socket.credit=steady;
    h.server.emit(socket,{tag:'Credit',values:[socket.epoch,steady]});
    await settle();
    const c0=h.client.call(want,bytes(10),x=>x);
    const c1=h.client.call(want,bytes(11),x=>x);
    await Promise.all([c0.stored,c1.stored]);await settle();
    const [s0,s1]=h.server.calls;
    const windowsBefore=h.server.sent.filter(f=>f.tag==='Window').length;
    let comp;
    const sameTurn=c0.then(reply=>{
      assert.deepEqual(reply,returned(10));
      comp=h.client.call(compute,bytes(42),x=>x);
    });
    h.server.answer(socket,s0.frame.stream,s0.frame.p,returned(10));
    await sameTurn;
    await settle();
    const callFrames=h.server.sent.filter(f=>f.tag==='Call');
    const compCall=callFrames.find(f=>f.values[0].some(s=>s.tag==='StreamStart' && s.values[1].arg[0]===42));
    assert(compCall,'compute Call must leave immediately');
    assert.deepEqual(compCall.values[1],[{handle:s0.frame.handle,epoch:s0.frame.epoch,through:0n}],
      'settled ordered cursor must piggyback on the same-turn outgoing Call frame');
    assert(!h.server.sent.slice(windowsBefore).some(f=>f.tag==='Window' && f.values[4].some(c=>c.through===0n)),
      'piggybacked cursor must not be duplicated on a standalone Window');
    const compSent=h.server.calls.find(c=>c.frame.arg[0]===42);
    h.server.answer(socket,compSent.frame.stream,compSent.frame.p,returned(42));
    assert.deepEqual(await comp,returned(42));
    h.server.answer(socket,s1.frame.stream,s1.frame.p,returned(11));
    assert.deepEqual(await c1,returned(11));
    await settle();
    const flushed=h.server.sent.filter(f=>f.tag==='Window' && f.values[4].some(c=>c.through===1n));
    assert.equal(flushed.length,1,'idle connection must flush standalone Window cursor so server never stalls');
    h.server.check();
    await h.client.close();
  };
  tests.lone_call_leaves_in_same_turn=async()=>{
    const compute={...want,recovery:{tag:'None'}};
    const h=await setup(undefined,{wants:[compute],kinds:['compute'],prepare:server=>{
      server.windowCalls=4;
      server.onCall=(item,socket)=>{
        const nextCredit={calls:socket.credit.calls+1n,byte_count:socket.credit.byte_count+BigInt(item.arg.length+48),
          share_calls:4,share_bytes:socket.credit.share_bytes};
        socket.credit=nextCredit;
        server.emit(socket,batch(1n,[],[{stream:item.stream,p:item.p,outcome:returned(item.arg[0])}],[],
          {tag:'Some',value:nextCredit}));
      };
    }});
    await ready(h);
    const socket=h.server.sockets[0];
    const floor={calls:1n,byte_count:4096n,share_calls:1,share_bytes:4096n};
    socket.credit=floor;
    h.server.emit(socket,{tag:'Credit',values:[socket.epoch,floor]});
    await settle();
    const before=h.time.now();
    const timers=h.time.pending?.size ?? 0;
    const p=h.client.call(compute,bytes(99),x=>x);
    await settle();
    assert.equal(h.server.calls.length,1,'lone call on an idle connection must leave in the same turn');
    assert.equal(h.time.now(),before,'lone call must never wait for a timer');
    assert.deepEqual(await p,returned(99));
    h.server.check();
    await h.client.close();
  };
  tests.unrecovered_send_once=async()=>{
    const localWant={...want,recovery:unrecovered};
    const items=[],storage=new Memory();
    const h=await setup(storage,{wants:[localWant],prepare:server=>{
      server.onLocal=(item,socket)=>{items.push(item);server.close(socket,1006);};
    }});
    await ready(h);
    const before=await storage.read();
    const answer=h.client.call(localWant,bytes(7),x=>x);await settle();
    await h.time.advance(1000);
    assert.deepEqual(await answer,{tag:'LocallyUnknown'});
    assert.equal(items.length,1);
    const after=await storage.read();
    assert.deepEqual(Object.values(after.queue).map(({sent,retained,args})=>({sent,retained,args})),
      [{sent:true,retained:{outcome:{tag:'LocallyUnknown'}},args:bytes(7)}]);
    const [owner]=savedQueues(after);
    assert.equal(owner.ordered.allocated,undefined);
    assert.equal(owner.ordered.settled,undefined);
    assert.equal(owner.ordered.epoch,2n);
    for(const name of before.directory) assert.deepEqual(after.streams[name],before.streams[name]);
    await h.client.close();
    const reopened=await setup(storage,{wants:[localWant],prepare:server=>{
      server.onLocal=item=>items.push(item);
    }});
    await ready(reopened);await settle();
    assert.equal(items.length,1);
    h.server.check();
  };
  tests.once_decided_reply_leaves_numbered_cursor=async()=>{
    const once={...other,recovery:unrecovered};
    const onceRow=(item,result,outcome,edit={})=>({send_id:item.id,handle:item.handle,epoch:item.epoch,position:item.id,result:{tag:result,value:outcome},...edit});
    for (const makeStorage of [() => new runtime.MemoryStorage(), () => new Memory()]) {
      const storage=makeStorage(), locals=[];
      let version=1n;
      const h=await setup(storage,{wants:[want,once],kinds:['transact','transact'],prepare:server=>{
        server.onCall=(f,s)=>server.answer(s,f.stream,f.p,returned(f.arg[0]),'Batch',version++);
        server.onLocal=(item,socket)=>locals.push({item,socket});
      }});
      await ready(h);
      assert.deepEqual(await h.client.call(want,bytes(1),x=>x),returned(1));
      const lone=h.client.call(once,bytes(5),x=>x);await settle();
      h.server.emit(locals[0].socket,batch(version++,[],[],[onceRow(locals[0].item,'OnceDecided',returned(5))]));
      assert.deepEqual(await lone,returned(5));await settle();
      const [owner]=savedQueues(await storage.read());
      assert.equal(owner.ordered.settled,0n,'a once reply never advances the numbered cursor');
      assert.deepEqual(await h.client.call(want,bytes(2),x=>x),returned(2));
      assert.equal(h.server.calls.at(-1).frame.p,1n);

      h.server.onCall=(f,s)=>{};
      const numbered=h.client.call(want,bytes(3),x=>x,{queue:'n'}),paired=h.client.call(once,bytes(6),x=>x,{queue:'o'});
      await settle();
      const sent=h.server.calls.at(-1),local=locals[1];
      h.server.emit(local.socket,batch(version++,[],[],[{send_id:sent.send_id,handle:sent.frame.handle,epoch:sent.frame.epoch,position:sent.frame.p,
        result:{tag:'Decided',value:returned(3)}},onceRow(local.item,'OnceDecided',returned(6))]));
      assert.deepEqual(await Promise.all([numbered,paired]),[returned(3),returned(6)]);

      for (const [result,edit] of [['Decided',{}],['OnceDecided',{epoch:local.item.epoch+1n}],['OnceDecided',{handle:local.item.handle+7n}]]) {
        const sends=locals.length,answer=h.client.call(once,bytes(7),x=>x,{queue:result+Object.keys(edit)});void answer.catch(()=>{});await settle();
        assert.equal(locals.length,sends+1);
        const {item,socket}=locals.at(-1);
        assert(!socket.closed);
        const data=codec.encode(batch(version++,[],[],[onceRow(item,result,returned(7),edit)]));
        socket.onmessage?.({data:data.buffer.slice(data.byteOffset,data.byteOffset+data.byteLength)});await settle();
        assert(socket.closed,`a ${result} reply naming ${JSON.stringify(Object.keys(edit))} for a once send fails the session`);
        assert.notDeepEqual(await Promise.race([answer,new Promise(resolve=>setTimeout(()=>resolve('pending'),20))]),returned(7));
        h.client.reconnect();await settle();assert.equal(h.client.state,'Ready');
      }
      h.server.check();
      await h.client.close();
    }
  };
  tests.repeated_window_refusal_is_terminal=async()=>{
    const h=await setup();await ready(h);
    const arg=new Uint8Array(262144);
    for(let i=0;i<2;i++)
      await assert.rejects(h.client.call(want,arg,x=>x),{code:'WindowRefused',head:262234,max:262132});
    assert.equal(h.server.calls.length,0);
    assert.equal(h.client.state,'Ready');
  };
  tests.cleared_storage_restarts_under_same_caller=async()=>{
    const store=new Ledger(),storage=new Memory();
    const prepare=server=>{server.onCall=(f,s)=>server.answer(s,f.stream,f.p,store.attempt(s.principal,f));};
    const h=await setup(storage,{prepare});await ready(h);
    assert.deepEqual(await h.client.call(want,bytes(21),x=>x),returned(21));
    const old=storage.raw.installation;
    await h.client.close();storage.raw=null;
    const reopened=await setup(storage,{prepare});await ready(reopened);
    assert.deepEqual(await reopened.client.call(want,bytes(22),x=>x),returned(22));
    assert.notEqual(storage.raw.installation,old);
    assert.notDeepEqual(h.server.calls[0].frame.stream,reopened.server.calls[0].frame.stream);
    assert.deepEqual(store.byValue,new Map([[21,1],[22,1]]));
  };
  tests.subject_length_refused_over_http=async()=>{
    let posts=0, refuse=true;
    const http={url:'https://scripted.invalid',fetch:async(_url,request)=>{
      posts++;
      if (!refuse) return new Response('{"saved":true}',{status:200,headers:{'Idempotent-Outcome':'committed'}});
      const key=request.headers.get('Idempotency-Key');
      return new Response('{"refused":"subject_too_long","limit":64,"actual":65}',{
        status:400,headers:{'Hirsel-Refused':`subject_too_long;key=${key}`},
      });
    }};
    const h=await setup(new Memory(),{http});await ready(h);
    const refused=error=>error instanceof runtime.SubjectTooLong && error.limit===64n && error.actual===65n;
    await assert.rejects(h.client.callHttp(want,{path:'/.hirsel/op/put',body:'"X"'}),refused);
    const sub=h.client.httpSubscribe(http,{method:'GET',okStatus:200},{path:'/subscribe'},{},{sent:()=>[],advance(){}});
    await assert.rejects(sub.done,refused);
    await h.time.advance(120000);
    assert.equal(posts,2);
    refuse=false;
    const fresh=await h.client.callHttp(want,{path:'/.hirsel/op/put',body:'"Y"'});
    assert.equal(fresh.tag,'Returned');
    assert.equal(posts,3);
    await h.client.close();
    const reopened=await setup(h.storage,{http});await ready(reopened);
    await reopened.time.advance(120000);
    assert.equal(posts,3,'reopening storage must not resend a subject length refusal');
  };
  tests.first_marked_410_can_hide_an_upstream_retry=async()=>{
    let posts=0,effects=0;
    const http={url:'https://scripted.invalid',fetch:async(_url,request)=>{
      const key=request.headers.get('Idempotency-Key');
      posts++;
      effects++;
      return new Response(null,{status:410,headers:{'Hirsel-Refused':`history_unavailable;key=${key}`}});
    }};
    const h=await setup(new Memory(),{http});await ready(h);
    assert.deepEqual(await h.client.callHttp(want,{path:'/.hirsel/op/put',body:'"X"'}),{tag:'LocallyUnknown'});
    await h.time.advance(1000);
    assert.equal(posts,1);assert.equal(effects,1);
  };
  tests.copied_storage_never_remints=async()=>{
    const source=await setup();await ready(source);
    source.storage.afterWrite=state=>{
      if(Object.values(state.queue).some(r=>r.position===0n))throw new Error('cut before send');
    };
    const pending=source.client.call(want,bytes(21),x=>x);void pending.catch(()=>{});
    await settle();assert.equal(source.server.calls.length,0);
    const original=savedQueues(source.storage.raw)[0].id;
    const copy=new Memory();copy.raw=structuredClone(source.storage.raw);copy.raw.installation=3n;
    source.storage.afterWrite=undefined;await source.client.close();
    for(const storage of [source.storage,copy]){
      const claims=[],fates=[];
      const h=await setup(storage,{onPublication:unit=>fates.push(...unit.fates??[]),prepare:server=>{
        const emit=server.emit.bind(server);
        server.emit=(socket,frame)=>{
          if(frame.tag==='Welcome')frame.values[8]=birth+retention*3n/4n;
          return emit(socket,frame);
        };
        server.onClaim=(socket,frame)=>{
          claims.push(frame.values[0]);frame.values[2]={tag:'HistoryMissing'};server.emit(socket,frame);
        };
      }});
      await ready(h);await settle();await h.time.advance(1000);
      assert.deepEqual(claims,[original]);assert.equal(h.server.calls.length,0);
      assert.deepEqual(fates.filter(f=>f.intent===pending.intent).map(f=>f.outcome),[{tag:'LocallyUnknown'}]);
      assert(storage.raw.streams[streamKey(original)].retired);assert.equal(h.client.state,'Ready');
      await h.client.close();
    }
  };
  async function subscribed(decode) {
    const h=await setup();await ready(h);
    const changes=[];
    const sub=observeSubscription(h.client,want,bytes(1),(_,change)=>changes.push(change),undefined,decode);
    await settle();
    const send=async(version,groups)=>{
      h.server.emit(h.server.sockets[0],batch(BigInt(version),groups));
      await settle();
    };
    const emit=(version,replace,rows,value)=>send(version,[replace ? complete(0,rows,value) : delta(0,rows,value)]);
    return {sub,changes,emit,send};
  }
  tests.lost_stream_fences_generation=async()=>{
    const h=await setup();await ready(h);
    const answer=h.client.call(want,bytes(7),x=>x);await settle();
    const sent=h.server.calls[0].frame, name=streamKey(sent.stream);
    const bound=h.storage.raw.streams[name];
    assert.deepEqual(bound.id,sent.stream);
    assert.deepEqual([bound.ordered.epoch,bound.ordered.allocated,sent.p,sent.slot,sent.arg],[sent.epoch,0n,0n,0,bytes(7)]);
    assert(h.storage.raw.directory.includes(name));
    delete h.storage.raw.streams[name];
    const fresh=await setup(h.storage);await ready(fresh);
    assert.notEqual(fresh.client.generation,h.client.generation);
    assert.equal(fresh.server.calls.length,0,'lost bytes must not replay under the new principal');
    h.server.close(h.server.sockets[0],1001);await settle();await h.time.advance(50);
    assert.equal(h.client.state,'Fenced');assert.equal((await answer).tag,'LocallyUnknown');
    assert.equal(h.server.calls.length,1);h.server.check();
  };
  tests.refused_p_reused=async()=>{
    const h=await setup();await ready(h);
    const malformed={tag:'Refused',value:{tag:'Malformed',value:{kind:1,at:0n}}};
    const first=h.client.call(want,bytes(7),x=>x);await settle();
    const [sent]=h.server.calls;
    h.server.answer(sent.socket,sent.frame.stream,0n,malformed);
    assert.deepEqual(await first,malformed);
    for(const n of [8,9]){
      const answer=h.client.call(want,bytes(n),x=>x);await settle();
      const p=BigInt(n-7),{frame,socket}=h.server.calls.at(-1);
      assert.deepEqual(callFields(frame),call(sent.frame.stream,p,n));
      h.server.answer(socket,frame.stream,p,returned(n));await answer;await settle();
      assert.equal(savedQueues(h.storage.raw)[0].ordered.settled,p);
    }
    h.server.check();
  };
  tests.commit_before_send=async()=>{
    for(const cut of ['commit','send','outcome']) {
      const ledger=new Ledger();
      const h=await setup(undefined,{prepare:server=>{server.onCall=(f,s)=>{
        const outcome=ledger.attempt(s.principal,f);
        if(cut==='outcome')server.answer(s,f.stream,f.p,outcome);
      };}});await ready(h);
      if(cut==='commit')h.storage.afterWrite=state=>{
        if(Object.values(state.queue).some(row=>row.position!==undefined))throw new Error('cut after position allocation');
      };
      if(cut==='outcome')h.storage.beforeWrite=state=>{
        if(Object.values(state.queue).some(row=>row.delivery))throw new Error('cut before reply settlement');
      };
      const answer=h.client.call(want,bytes(7),x=>x);void answer.catch(()=>{});await settle();
      const [row]=Object.values(h.storage.raw.queue),[bound]=savedQueues(h.storage.raw);
      assert.equal(bound.ordered.allocated,0n);
      assert.equal(row.position,0n);assert.deepEqual(row.args,bytes(7));
      assert.equal(h.server.calls.length,cut==='commit'?0:1);
      h.storage.afterWrite=h.storage.beforeWrite=undefined;await h.client.close();await settle();
      const recovered=await setup(h.storage,{wants:[other,want],kinds:['transact','transact'],prepare:server=>{
        server.onCall=(f,s)=>server.answer(s,f.stream,f.p,ledger.attempt(s.principal,f));
      }});
      await ready(recovered);await settle();
      assert.deepEqual(callFields(recovered.server.calls[0].frame),call(bound.id,0n,7,1));
      assert.equal(ledger.effects,1);assert.equal(savedQueues(h.storage.raw)[0].ordered.settled,0n);
      assert.deepEqual(h.storage.raw.queue,{});
      assert.deepEqual(recovered.events,[returned(7)]);h.server.check();recovered.server.check();
      await recovered.client.close();
    }
    const h=await setup();await ready(h);
    h.storage.afterWrite=state=>{
      if(Object.values(state.queue).some(record=>record.position!==undefined))
        throw new Error('crash after the grouped attempt commit');
    };
    for(const n of [7,8,9])void h.client.call(want,bytes(n),x=>x,{queue:'q'+n}).catch(()=>{});
    await settle();
    assert.equal(h.server.calls.length,0,'commit_before_send: a failed attempt write must prevent the Call');
    const saved=savedQueues(h.storage.raw), intents=Object.values(h.storage.raw.queue);
    assert.equal(saved.length,3);assert.equal(intents.length,3);
    const expected=saved.map(record=>{
      const item=intents.find(row=>row.queue===record.ordered.token);
      assert.equal(record.ordered.allocated,0n);assert.equal(item.position,0n);
      return call(record.id,item.position,item.args[0]);
    });
    h.storage.afterWrite=undefined;
    await h.client.close();

    const store=new Ledger();
    const recovered=await setup(h.storage,{prepare:server=>{server.onCall=(f,s)=>{
      server.answer(s,f.stream,f.p,store.attempt(s.principal,f));
    };}});
    await ready(recovered);await settle();
    assert.deepEqual(recovered.server.calls.map(({frame})=>callFields(frame)),expected);
    assert.equal(store.effects,3);
    assert.deepEqual(recovered.events,[7,8,9].map(returned));
    recovered.server.check();
    await recovered.client.close();
  };
  tests.queue_exactly_once_in_order=async()=>{
    const offline=await setup(new Memory(),{prepare:server=>{server.welcome=false;}});
    const commits=[];
    offline.storage.afterWrite=state=>commits.push(Object.values(state.queue).map(row=>row.args[0]));
    const burst=[11,12,13].map(n=>offline.client.call(want,bytes(n),x=>x));
    for(const answer of burst)void answer.catch(()=>{});
    await Promise.all(burst.map(answer=>answer.stored));
    assert.deepEqual(commits,[[11,12,13]],'adjacent submissions commit every argument under one queue lease');
    assert.deepEqual(offline.server.calls,[]);
    await offline.client.close();
    const model={default:[1,2,3],x:[4,5]};
    const run=async cut=>{
      const store=new Ledger(),applied=[],storage=new Memory();
      const offline=await setup(storage,{prepare:server=>{server.welcome=false;}});
      for(const n of [1,4,2,5,3]) {
        const stored=offline.client.call(want,bytes(n),x=>x,model.x.includes(n)?{queue:'x'}:undefined);
        void stored.catch(()=>{});await stored.stored;
      }
      await offline.client.close();await settle();
      let writes=0,sends=0,dead=false;
      const serve=server=>{server.onCall=(f,s)=>{
        if(dead)return;
        const effects=store.effects,outcome=store.attempt(s.principal,f);
        if(store.effects>effects)applied.push(f.arg[0]);
        if(cut.at==='send' && ++sends===cut.n){dead=true;return;}
        server.answer(s,f.stream,f.p,outcome);
      };};
      storage.beforeWrite=()=>{
        if(dead)throw new Error('crashed');
        if(++writes===cut.n && cut.at==='before'){dead=true;throw new Error('crash before the write');}
      };
      storage.afterWrite=()=>{if(writes===cut.n && cut.at==='after'){dead=true;throw new Error('crash after the write');}};
      let crashed;
      try{crashed=await setup(storage,{prepare:serve});await crashed.time.advance(1000);await settle();}catch{}
      storage.beforeWrite=storage.afterWrite=undefined;
      const cutHit=dead;dead=true;
      for(const socket of crashed?.server.sockets??[])socket.closed=true;
      await crashed?.client.close().catch(()=>{});await settle();
      dead=false;cut={};
      const adopter=await setup(storage,{prepare:serve});
      await ready(adopter);await settle();await adopter.time.advance(1000);await settle();
      const label=`queue_exactly_once_in_order: cut ${cutHit?cutAt:'none'}`;
      for(const queue of Object.values(model))assert.deepEqual(applied.filter(n=>queue.includes(n)),queue,label);
      assert.equal(store.effects,5,label);
      assert.deepEqual(storage.raw.queue,{},label);
      crashed?.server.check();adopter.server.check();
      await adopter.client.close();
      return cutHit;
    };
    let cutAt;
    for(const at of ['before','after','send'])for(let n=1;;n++){cutAt=`${at} ${n}`;if(!await run({at,n}))break;}
  };
  tests.stream_lease=async()=>{
    const h=await setup();await ready(h);
    const b=await setup(h.storage);await ready(b);assert.notEqual(h.storage.raw.directory[0],h.storage.raw.directory[1]);
    const a=h.client.call(want,bytes(7),x=>x);await settle();
    await h.client.close();await a;await settle();
    const recoveredId=savedQueues(h.storage.raw)[0].id;
    const c=await setup(h.storage);await ready(c);
    const next=c.client.call(want,bytes(8),x=>x);await settle();
    const [old, fresh]=c.server.calls.map(x=>x.frame);
    assert.deepEqual(old.stream,recoveredId);assert.notDeepEqual(fresh.stream,recoveredId);
    const newId=fresh.stream;
    assert.deepEqual(c.server.calls.map(x=>callFields(x.frame)),[call(recoveredId,0n,7),call(newId,0n,8)]);
    assert.equal(b.server.calls.length,0);
    c.server.answer(c.server.sockets[0],newId,0n,returned(8));c.server.answer(c.server.sockets[0],recoveredId,0n,returned(7));await settle();
    assert.deepEqual(await next,returned(8));assert.deepEqual(c.events,[returned(7)]);c.server.check();
  };
  tests.calls_multiplex_within_width=async()=>{
    const compute={...want,identity:bytes(2),recovery:{tag:'None'}};
    const h=await setup(new Memory(),{tap:true,wants:[want,compute],kinds:['transact','compute'],prepare:server=>{server.windowCalls=2;}});await ready(h);
    const args=bytes(7),a=h.client.call(want,args,x=>x,{queue:'a'});args[0]=0;
    const b=h.client.call(want,bytes(8),x=>x,{queue:'b'}),c=h.client.call(want,bytes(9),x=>x,{queue:'c'});
    await settle();
    const sent=()=>h.server.calls.map(({frame:{stream,p,arg}})=>[streamKey(stream),p,arg[0]]);
    const before=h.client.pending('arguments');
    const [ka,kb]=sent().map(([k])=>k);
    assert.notEqual(ka,kb);
    assert.deepEqual(sent(),[[ka,0n,7],[kb,0n,8]],'the third call waits for a unit');
    await h.time.advance(30);
    h.server.answer(h.server.sockets[0],h.server.calls[1].frame.stream,0n,returned(80));await settle();
    assert.deepEqual(await b,returned(80));
    const kc=sent()[2][0];assert(kc!==ka&&kc!==kb);
    assert.deepEqual(sent(),[[ka,0n,7],[kb,0n,8],[kc,0n,9]]);
    const snapshot=rows=>rows.map(row=>[row.arguments[0], row.phase.tag]);
    assert.deepEqual(snapshot(before),[[7,'Sent'],[8,'Sent'],[9,'Queued']]);
    assert.deepEqual(snapshot(h.client.pending('arguments')),[[7,'Sent'],[9,'Sent']]);
    const d=h.client.call(compute,bytes(10),x=>x);const closed=assert.rejects(d,{code:'Closed'});await settle();
    assert.equal(h.server.calls.length,3);
    await h.time.advance(10);
    await h.client.close();
    assert.deepEqual([await a,await c],[{tag:'LocallyUnknown'},{tag:'LocallyUnknown'}]);
    await closed;
    assert.deepEqual(h.tap.callTimings().map(({intent,...timing})=>timing),[
      {enqueuedAt:0,admittedAt:0,outcomeAt:30},
      {enqueuedAt:30,outcomeAt:40},
      {enqueuedAt:0,admittedAt:0,outcomeAt:40},
      {enqueuedAt:0,admittedAt:30,outcomeAt:40},
    ]);
    h.server.check();
  };
  tests.adjacent_replies_share_a_durable_completion=async()=>{
    for(const observe of [false,true]) {
      const versions=[], fates=[];
      const h=await setup(new Memory(),observe ? {onPublication:unit=>{
        if(unit.tag==='Batch' && unit.version!==undefined) {
          versions.push(unit.version);
          fates.push(...unit.fates.map(fate=>fate.deliveryVersion));
        }
      }} : {});
      await ready(h);
      const delivered=[];
      const answers=[7,8,9].map(n=>h.client.call(want,bytes(n),x=>x,{queue:'q'+n}).then(outcome=>{
        delivered.push(outcome);
        return outcome;
      }));
      await settle();
      const calls=h.server.calls.map(({frame})=>frame);
      assert.equal(calls.length,3);
      const writes=[];
      let commit;
      const gate=new Promise(resolve=>{commit=resolve;});
      h.storage.beforeWrite=async state=>{
        writes.push(calls.filter(({stream,p})=>{
          const record=state.streams[streamKey(stream)];
          return record.ordered?.settled===p;
        }).length);
        await gate;
      };
      const socket=h.server.sockets[0];
      h.server.pauseCredit=true;
      try {
        for(const [i,{stream,p}] of calls.entries())
          h.server.answer(socket,stream,p,returned(i+7),'Batch',BigInt(i+1));
        await settle();
        assert.deepEqual(delivered,[]);
        assert.deepEqual(versions,[]);
        assert.deepEqual(writes,[3],'adjacent_replies_share_a_durable_completion: the first write settles the whole reply group');
      } finally {commit();}
      const expected=[7,8,9].map(returned);
      assert.deepEqual(await Promise.all(answers),expected);
      await settle();
      assert.deepEqual(delivered,expected);
      assert.deepEqual(versions,observe ? [1n,2n,3n] : [],'adjacent_replies_share_a_durable_completion: each frame keeps its delivery version');
      assert.deepEqual(writes,[3,3,3,3],'one settlement and one host receipt per unit');
      assert.deepEqual(fates,observe ? [1n,2n,3n] : [],'adjacent_replies_share_a_durable_completion: each Fate keeps its delivery version');
      h.server.check();await h.client.close();
    }
  };
  tests.deadline_and_cancel_end_one_call=async()=>{
    const offline=await setup(undefined,{prepare:server=>{server.welcome=false;}});
    const ends=[], receipts=[];
    for (let i=0;i<48;i++) {
      const stop=new AbortController(), deadline=4+64*(i%3);
      const pending=offline.client.call(want,bytes(i),x=>x,{deadlineMs:deadline,signal:stop.signal});
      pending.then(outcome=>ends.push([i,outcome.value.tag,offline.time.now()]),
        error=>ends.push([i,error,offline.time.now()]));
      receipts.push(pending.stored);
      if (i===9) { await Promise.all(receipts); stop.abort('withdrawn'); }
    }
    await Promise.all(receipts);
    assert.deepEqual(ends,[[9,'withdrawn',0]]);
    for (const at of [4,68,132]) {
      await offline.time.advance(at-offline.time.now());
      const expected=Array.from({length:48},(_,i)=>i).filter(i=>i!==9 && 4+64*(i%3)<=at);
      assert.deepEqual(ends.filter(row=>row[0]!==9).sort((a,b)=>a[0]-b[0]),
        expected.map(i=>[i,'Deadline',4+64*(i%3)]));
    }
    assert.equal(offline.server.calls.length,0);
    await offline.client.close();
    const key='client.call.deadline_ms';
    for (const value of [0, -1, 0.5, 2**32, NaN]) {
      await assert.rejects(setup(undefined,{settings:{[key]:value}}),/client\.call\.deadline_ms/);
    }
    for (const settings of [{}, {[key]:1500}]) {
      await assert.rejects(setup(undefined,{deadlineMs:1500, settings}),/deadlineMs/);
    }
    const h=await setup(undefined,{settings:{[key]:1500}});await ready(h);
    const a=h.client.call(want,bytes(7),x=>x,{queue:'a'}),b=h.client.call(want,bytes(8),x=>x,{queue:'b',deadlineMs:1000});
    const stop=new AbortController(),c=h.client.call(want,bytes(9),x=>x,{queue:'c',signal:stop.signal});
    await settle();
    const [ia,ib,ic]=h.server.calls.map(({frame})=>frame.stream);
    assert.deepEqual(h.server.calls.map(({frame})=>callFields(frame)),[call(ia,0n,7,0,1500),call(ib,0n,8,0,1000),call(ic,0n,9,0,1500)]);
    let local;
    b.then(outcome=>{local=outcome;});
    await h.time.advance(1000);
    assert.deepEqual(local,{tag:'LocallyUnknown'});
    assert.equal(Object.values(h.storage.raw.queue).find(r=>r.intent===b.intent).position,0n);
    h.server.answer(h.server.sockets[0],ib,0n,returned(8));await settle();
    const stored=h.storage.raw.streams[streamKey(ib)];assert.equal(stored.ordered.settled,0n);assert(!Object.values(h.storage.raw.queue).some(r=>r.intent===b.intent));
    stop.abort(new Error('cancelled'));
    await assert.rejects(c,/cancelled/);
    h.server.answer(h.server.sockets[0],ic,0n,returned(9));h.server.answer(h.server.sockets[0],ia,0n,returned(7));await settle();
    assert.deepEqual(await a,returned(7));assert.deepEqual(h.events,[returned(8),returned(9)]);
    const early=h.client.call(want,bytes(10),x=>x,{deadlineMs:1});await settle();
    const sent=h.server.calls.at(-1).frame;
    await h.time.advance(1);
    assert.deepEqual(await early,{tag:'LocallyUnknown'});
    assert.equal(Object.values(h.storage.raw.queue).find(r=>r.intent===early.intent).position,sent.p);
    h.server.answer(h.server.sockets[0],sent.stream,sent.p,returned(10));await settle();
    assert.equal(h.storage.raw.streams[streamKey(sent.stream)].ordered.settled,sent.p);
    assert.deepEqual(h.events,[returned(8),returned(9),returned(10)]);h.server.check();
  };
  tests.delaying_socket_keeps_reply_order_and_deadlines=async()=>{
    const {delayingSocketForTest}=await import(pathToFileURL(join(runtime.dir,'testing.js')).href);
    const time=new Time();
    let socket;
    const h=await setup(undefined,{clock:time,socket:(...args)=>socket(...args),prepare:server=>{
      socket=delayingSocketForTest({createSocket:server.socket,clock:time,sendMs:data=>codec.decode(new Uint8Array(data)).tag==='QueueResume'?0:5,receiveMs:data=>{
        const frame=codec.decode(new Uint8Array(data));
        return frame.tag==='Batch' && frame.values[6][0].result.value.value[0]!==8 ? 50 : 0;
      }});
    }});
    assert.deepEqual(h.server.sent,[],'the socket holds the outbound Hello');
    await time.advance(5);
    assert.equal(h.client.state,'Ready');
    const resolved=[];
    const calls=[7,8,9].map(n=>h.client.call(want,bytes(n),x=>x,{queue:`q${n}`,deadlineMs:n===9 ? 25 : 100})
      .then(outcome=>resolved.push([n,outcome])));
    await settle();
    assert.deepEqual(h.server.calls,[],'the socket holds outbound calls');
    await time.advance(15);
    const sent=h.server.calls.map(({frame})=>frame);
    assert.deepEqual(sent.map(({arg})=>arg[0]),[7,8,9]);
    h.server.pauseCredit=true;
    for(const [index,{stream,p,arg}] of sent.entries())
      h.server.answer(h.server.sockets[0],stream,p,returned(arg[0]),'Batch',BigInt(index+1));
    await settle();
    assert.deepEqual(resolved,[],'the second reply cannot overtake the held first reply');
    await time.advance(10);
    const deadline=[9,{tag:'LocallyUnknown'}];
    assert.deepEqual(resolved,[deadline],'the call deadline fires while its reply is held');
    const late=()=>h.storage.raw.streams[streamKey(sent[2].stream)];
    assert.equal(late().ordered.allocated,sent[2].p);assert.equal(late().ordered.settled,undefined);
    await time.advance(39);
    assert.deepEqual(resolved,[deadline]);
    await time.advance(1);
    assert.deepEqual(resolved,[deadline,[7,returned(7)],[8,returned(8)]]);
    await Promise.all(calls);
    assert.deepEqual(h.events,[returned(9)]);
    assert.equal(late().ordered.settled,sent[2].p);
    h.server.check();
  };
  tests.reconnect_replays_every_lane_once=async()=>{
    const h=await setup();await ready(h);
    const calls=[7,8,9].map(n=>h.client.call(want,bytes(n),x=>x,{queue:'q'+n}));await settle();
    const before=h.server.calls.map(({frame})=>frame);
    h.server.close(h.server.sockets[0],1001);await settle();await h.time.advance(50);await settle();
    const replayed=h.server.calls.slice(3);
    assert(replayed.every(({socket})=>socket===h.server.sockets[1]));
    assert.deepEqual(replayed.map(({frame})=>callFields(frame)).sort((x,y)=>x.arg[0]-y.arg[0]),before.map(callFields),'each key once, same stream and position');
    for(const {frame:{stream,p,arg}} of replayed.reverse())h.server.answer(h.server.sockets[1],stream,p,returned(arg[0]+10));
    await settle();
    assert.deepEqual(await Promise.all(calls),[returned(17),returned(18),returned(19)]);
    await h.time.advance(60000);assert.equal(h.server.calls.length,6);h.server.check();
  };
  tests.no_stale_lane_completion_after_reconnect=async()=>{
    const h=await setup();await ready(h);
    let settled=0;const calls=[7,8].map(n=>h.client.call(want,bytes(n),x=>x,{queue:'q'+n}).then(o=>{settled++;return o;}));await settle();
    const rows=h.server.calls.map(({frame:{stream,p}})=>({stream,p,outcome:returned(99)}));
    const previous=h.server.sockets[0];
    h.server.close(previous,1001);await settle();await h.time.advance(50);await settle();
    assert.equal(h.server.calls.length,4);
    const stored=structuredClone(h.storage.raw);
    previous.onmessage({data:codec.encode(batch(5n,[],rows))});await settle();
    assert.equal(settled,0);assert.deepEqual(h.storage.raw,stored);
    for(const i of [1,0])h.server.answer(h.server.sockets[1],rows[i].stream,rows[i].p,returned(i+1));
    await settle();
    assert.deepEqual(await Promise.all(calls),[returned(1),returned(2)]);h.server.check();
  };
  tests.incompatible_is_terminal=async()=>{
    const h=await setup();await ready(h);
    h.server.close(h.server.sockets[0],1008);await settle();await h.time.advance(120000);
    assert.equal(h.client.state,'Incompatible');assert.equal(h.server.sockets.length,1);
    h.client.reconnect();await settle();assert.equal(h.server.sockets.length,2);
    for(const code of [1007,1009]) {
      h.server.close(h.server.sockets.at(-1),code);await settle();await h.time.advance(120000);
      assert.equal(h.client.state,'Incompatible');h.client.reconnect();await settle();
    }
    const a=h.client.call(want,bytes(7),x=>x);await settle();
    h.server.close(h.server.sockets.at(-1),1008);await settle();h.client.reconnect();await settle();
    assert.deepEqual(callFields(h.server.calls.at(-1).frame),call(savedQueues(h.storage.raw)[0].id,0n,7));
    h.server.answer(h.server.sockets.at(-1),0,0n,returned(7));await settle();await a;
    h.server.check();
  };
  tests.gone_entry_does_not_resend_or_disable_other_entries=async()=>{
    const h=await setup(new Memory(),{wants:[want,other],kinds:['transact','transact']});await ready(h);
    const pending=h.client.call(want,bytes(7),x=>x);await settle();
    assert.equal(h.server.calls.length,1);
    h.server.placed=false;h.server.close(h.server.sockets[0],1001);await settle();await h.time.advance(50);
    const latest=h.server.sockets.at(-1);
    h.server.emit(latest,{tag:'Placed',value:{tag:'Gone'}});
    h.server.emit(latest,{tag:'Placed',value:{tag:'Ready',value:1}});
    await ready(h);
    const gone={tag:'Failed',value:{tag:'Gone'}};
    await settle();
    const replay=h.server.calls[1];
    assert.deepEqual(callFields(replay.frame),callFields(h.server.calls[0].frame));
    h.server.answer(latest,replay.frame.stream,replay.frame.p,gone);
    assert.deepEqual(await pending,gone);
    assert.deepEqual(await h.client.call(want,bytes(8),x=>x),gone);
    assert.equal(h.server.calls.length,2,'only the numbered request replays');
    const live=h.client.call(other,bytes(9),x=>x);await settle();
    assert.equal(h.server.calls.length,3);
    const {socket,frame:{stream,p,slot,arg}}=h.server.calls[2];
    assert.equal(socket,latest);assert.equal(slot,1);assert.deepEqual(arg,bytes(9));
    h.server.answer(latest,stream,p,returned(9));
    assert.deepEqual(await live,returned(9));h.server.check();
  };
  tests.unbound_before_welcome=async()=>{
    const refuse=server=>{server.onHello=s=>server.close(s,1008);};
    for(const given of [undefined,async()=>credential]) {
      const h=await setup(new Memory(),{tap:true,credential:given,prepare:refuse});await settle();await h.time.advance(120000);
      assert.equal(h.client.state,'Unbound');assert.equal(h.server.sockets.length,1);
      assert.equal(h.diagnostics.some(d=>d.includes('pass `credential`')),given===undefined);
      h.server.onHello=undefined;h.client.reconnect();await ready(h);
      assert.equal(h.client.state,'Ready');h.server.check();
    }
  };
  tests.subject_length_refused_before_welcome=async()=>{
    const compute={...want,recovery:{tag:'None'}};
    const h=await setup(undefined,{wants:[compute],kinds:['compute'],prepare:server=>{
      server.welcome=false;
    }});
    const socket=h.server.sockets[0];
    h.server.emit(socket,{tag:'SubjectTooLong',values:[64n,71n]});
    queueMicrotask(()=>h.server.close(socket,1008));
    const refused=error=>error instanceof runtime.SubjectTooLong && error.limit===64n && error.actual===71n;
    await assert.rejects(h.client.whenReady(),refused);
    await assert.rejects(h.client.call(compute,bytes(7),x=>x),refused);
    await h.time.advance(120000);
    assert.equal(h.server.sockets.length,1);
    assert.equal(h.server.calls.length,0);
    h.server.check();
  };
  tests.connect_denied_before_welcome=async()=>{
    const c=source();
    const h=await setup(new Memory(),{credential:c.fn,prepare:server=>{server.welcome=false;}});
    await c.give(0,credential);await settle();
    assert.equal(h.server.sent[0].tag,'Hello');
    const denied=assert.rejects(h.client.whenReady(),{code:'ConnectDenied'});
    h.server.close(h.server.sockets[0],4403);
    await denied;await h.time.advance(120000);
    assert.equal(h.client.state,'ConnectDenied');assert.equal(h.server.sockets.length,1);
    assert.equal(c.asks.length,1);
  };
  tests.wire_revision_close_is_terminal=async()=>{
    const states=[];
    const h=await setup(new Memory(),{prepare:server=>{server.welcome=false;}});
    h.client.observeState((state,code)=>states.push([state,code]));
    const refused=assert.rejects(h.client.whenReady(),{code:'Incompatible'});
    assert.deepEqual(h.server.sockets[0].protocols.slice(0,2),['hirsel.16','hirsel']);
    h.server.close(h.server.sockets[0],4405);
    await refused;await h.time.advance(120000);
    assert.equal(h.client.state,'Incompatible');assert.deepEqual(states.at(-1),['Incompatible',4405]);
    assert.equal(h.server.sockets.length,1,'a wire revision close never reconnects by itself');
  };
  if (http) {
    const sdk = join(runtime.dir, '..', 'sdk');
    await mkdir(sdk);
    for (const name of ['http.js', 'codec.js', 'entries.js']) {
      await writeFile(join(sdk, name), await readFile(new URL(name, http)));
    }
    const {bindHttp} = await import(pathToFileURL(join(sdk, 'http.js')).href);
    const encoder = new TextEncoder();
    const vectors = await readFile(new URL('./b9-vectors.hirsel', import.meta.url), 'utf8');
    const corpus = Object.fromEntries(Array.from(vectors.matchAll(/^const B9_(\w+): String =\s*(".*")$/gm),
      ([, name, value]) => [name.toLowerCase(), JSON.parse(value)]));
    const event = (name, version) => corpus[name].replace('@version@', version);
    const content = {headers: {'Content-Type': 'text/event-stream'}};
    const flow = (name = 'events') => {
      const requests = [];
      const fetch = (url, options) => new Promise((resolve, reject) => {
        assert.equal(url.pathname, '/' + name);
        assert.equal(options.headers.get('Accept'), 'text/event-stream');
        assert.equal(options.headers.has('Last-Event-ID'), false);
        const abort = () => reject(options.signal.reason);
        options.signal.addEventListener('abort', abort, {once:true});
        requests.push({auth:options.headers.get('Authorization'), signal:options.signal,
          loss:() => reject(new TypeError('connection lost')),
          reject:(status,body='') => resolve(new Response(body,{status})),
          open:() => {
            let stream;
            resolve(new Response(new ReadableStream({start(controller){stream=controller;}}),content));
            return {send:text=>stream.enqueue(encoder.encode(text)), end:()=>stream.close()};
          },
        });
      });
      return {requests, connect:(h, options) => bindHttp(h.client, {url:'https://scripted', fetch, clock:h.time})[name](undefined, options)};
    };
    tests.http_subscribe_replaces_and_reconnects=async()=>{
      const c=source();
      const h=await setup(new Memory(),{credential:c.fn});await c.give(0,credential);await ready(h);
      const f=flow(), changes=[];
      const sub=f.connect(h,{onChange:(handle,change)=>{assert.equal(handle,sub);changes.push(change);}});
      await settle();
      const first=f.requests[0].open();
      first.send('\ufeff: comment\r\nretry: 40\r'); first.send('\n\r\n');
      first.send(event('present','9007199254740993'));
      first.send(event('repair','9007199254740993'));
      await settle();
      assert.deepEqual(sub.rows('unit'),{tag:'Ready',value:[{slot:'unit',key:1,value:{tag:'Some',value:undefined}}]});
      assert.deepEqual(sub.rows('option'),{tag:'Ready',value:[]});
      assert.deepEqual(changes.slice(1).map(change=>change.replaced),[true]);
      first.send(event('removed','9007199254740994'));
      await settle();
      assert.deepEqual(sub.rows('unit'),{tag:'Ready',value:[]});
      assert.deepEqual(sub.rows('option'),{tag:'Ready',value:[]});
      first.send(event('inserted','9007199254740995'));
      first.send(event('removed','9007199254740994').slice(0,-1));
      await settle();
      assert.deepEqual(sub.get('unit',1),{tag:'Ready',value:{slot:'unit',key:1,value:{tag:'Some',value:undefined}}});
      assert.deepEqual(sub.get('option',2),{tag:'Ready',value:{slot:'option',key:2,value:{tag:'Some',value:{tag:'None'}}}});
      first.end();await settle();
      assert.equal(f.requests.length,2); assert.equal(c.asks.length,1);
      assert.equal(f.requests[1].auth,f.requests[0].auth); assert.equal(sub.value().tag,'Pending');
      const second=f.requests[1].open();second.send(event('empty','1'));
      await settle(); assert.deepEqual(sub.rows('unit'),{tag:'Ready',value:[]});
      second.send('retry: 40\n\n'+event('reset','2'));
      await settle();assert.equal(sub.current(),false);assert.equal(f.requests.length,2);
      await h.time.advance(19);assert.equal(f.requests.length,2);
      await h.time.advance(1);assert.equal(f.requests.length,3);
      const third=f.requests[2].open();
      third.send(event('empty','0'));
      third.send(event('ended'));
      assert.deepEqual(await sub.done,{tag:'Ended',reason:{tag:'Refused',value:{tag:'Deadline'}}});
      assert.equal(sub.current(),false);assert.equal(c.asks.length,1);
      assert.equal(changes.filter(change=>change.invalidated).length,2);
    };
    tests.http_subscribe_preserves_version_width=async()=>{
      const h=await setup();await ready(h);
      const f=flow(), sub=f.connect(h);
      await settle();
      const stream=f.requests[0].open();
      stream.send(event('empty','9007199254740993'));
      stream.send(event('reset','9007199254740992'));
      await assert.rejects(sub.done,/invalid SSE reset/);
    };
    tests.http_subscribe_refreshes_once=async()=>{
      for (const refusal of ['event','401']) {
        const c=source(), fresh=bytes(...Array(16).fill(3));
        const h=await setup(new Memory(),{credential:c.fn});await c.give(0,credential);await ready(h);
        const f=flow(), sub=f.connect(h);
        await settle();
        if(refusal==='event') {
          const stream=f.requests[0].open();stream.send(event('empty','1'));await settle();
          assert.equal(sub.current(),true);stream.send(event('expired'));
        } else {
          f.requests[0].open().end();
          await settle();assert.equal(f.requests.length,2);assert.equal(c.asks.length,1);
          assert.equal(f.requests[1].auth,f.requests[0].auth);f.requests[1].reject(401);
        }
        await settle();
        assert.equal(h.client.state,'CredentialNeeded'); assert.equal(sub.current(),false); assert.equal(c.asks.length,2);
        await c.give(1,fresh);await settle();
        assert.notEqual(f.requests.at(-1).auth,f.requests[0].auth);
        f.requests.at(-1).reject(401);
        await assert.rejects(sub.done,{code:'Unbound'});assert.equal(c.asks.length,2);
      }
    };
    tests.http_subscribe_shares_refresh_and_aborts=async()=>{
      const c=source();
      const h=await setup(new Memory(),{credential:c.fn});await c.give(0,credential);await ready(h);
      const f=flow(), abort=new AbortController();
      const sub=f.connect(h,{signal:abort.signal});
      await settle();h.server.close(h.server.sockets[0],4401);
      await settle();assert.equal(c.asks.length,2);
      assert.equal(f.requests[0].signal.aborted,true);
      abort.abort();assert.deepEqual(await sub.done,{tag:'Aborted'});
      const second=f.connect(h);await settle();assert.equal(f.requests.length,1);
      const closed=h.client.close();await c.give(1,bytes(...Array(16).fill(2)));await closed;
      await assert.rejects(second.done,{code:'Closed'});assert.equal(f.requests.length,1);
    };
    tests.http_subscribe_distinguishes_refusal_from_loss=async()=>{
      const h=await setup();await ready(h);
      const f=flow(), sub=f.connect(h);
      await settle();f.requests[0].loss();await settle();
      assert.equal(f.requests.length,1);
      await h.time.advance(499);assert.equal(f.requests.length,1);
      await h.time.advance(1);assert.equal(f.requests.length,2);
      f.requests[1].reject(503,'too large');
      assert.deepEqual(await sub.done,{tag:'Refused',status:503,body:'too large'});
      await h.time.advance(10000);assert.equal(f.requests.length,2);
    };
    tests.http_subscribe_connect_denied=async()=>{
      const c=source();
      const h=await setup(new Memory(),{credential:c.fn});await c.give(0,credential);await ready(h);
      const f=flow(), sub=f.connect(h);
      await settle();f.requests[0].reject(403);
      assert.deepEqual(await sub.done,{tag:'ConnectDenied'});
      await h.time.advance(120000);
      assert.equal(c.asks.length,1);assert.equal(f.requests.length,1);
    };
    tests.http_event_batch=async()=>{
      const h=await setup();await ready(h);
      const f=flow('feed'), trace=[];
      const sub=f.connect(h,{
        onChange:(handle, change)=>trace.push(['change',handle.value().tag,!!change.invalidated]),
        onEvent:(handle,{version,order,payload})=>trace.push(['event',handle.value().value,version,order,payload]),
        onGap:(handle,{after})=>trace.push(['gap',handle.value().tag,after]),
      });
      const feedBatch=(version,complete,group)=>'event: batch\ndata: '+JSON.stringify({
        version:String(version),
        groups:[{kind:complete?'complete':'delta',sub:0,rows:[],...group}],outcomes:[],
      })+'\n\n';
      await settle();
      const first=f.requests[0].open();
      first.send(feedBatch(1,true,{value:null}));
      first.send(feedBatch(2,false,{events:[{order:0,payload:65},{order:1,payload:65}]}));
      await settle();
      assert.deepEqual(trace,[['change','Ready',false],['event',undefined,2n,0,65],['event',undefined,2n,1,65]]);
      first.send(event('reset','2'));await settle();
      assert.deepEqual(trace.slice(3),[['change','Pending',true],['gap','Pending',2n]]);
      await h.time.advance(500);
      const next=f.requests[1].open();
      next.send(feedBatch(3,true,{value:null}));await settle();
      next.send(feedBatch(4,false,{events:[{order:0,payload:66},{order:1,payload:256}]}));
      await assert.rejects(sub.done);
      assert.deepEqual(trace.slice(5),[['change','Ready',false]]);
    };
    tests.http_bookmark_reads_own_writes=async()=>{
      const sent=[], opened=[];
      const fetch=(url, options) => new Promise(resolve => {
        sent.push({path:url.pathname, fresh:options.headers.get('Hirsel-Freshness'),
          last:options.headers.get('Last-Event-ID')});
        if (url.pathname === '/.hirsel/op/commit') {
          resolve(new Response('{"ok":{"n":"1"}}',{status:200,headers:{'Idempotent-Outcome':'committed','Hirsel-Position':'w-2'}}));
          return;
        }
        opened.push({reject:(status,body)=>resolve(new Response(body,{status})), open:() => {
          let stream;
          resolve(new Response(new ReadableStream({start(controller){stream=controller;}}),content));
          return {send:text=>stream.enqueue(encoder.encode(text)), end:()=>stream.close()};
        }});
      });
      const h=await setup(new Memory(),{http:{url:'https://scripted',fetch}});await ready(h);
      const api=bindHttp(h.client,{url:'https://scripted',fetch,clock:h.time});
      const wrote=await api.commit(1n);
      assert.equal(wrote.position,'w-2');
      const sub=api.events(undefined,{});await settle();
      assert.deepEqual(sent.at(-1),{path:'/events',fresh:'at-least=w-2',last:null});
      const first=opened[0].open();
      first.send(event('empty','3').replace('event: batch','id: s-3\nevent: batch'));
      await settle();assert.equal(sub.current(),true);
      first.end();await settle();
      assert.deepEqual(sent.at(-1),{path:'/events',fresh:'at-least=s-3',last:'s-3'});
      opened[1].reject(503,'{"refused":"reset"}');await settle();
      await h.time.advance(1000);
      assert.equal(opened.length,3);
      assert.deepEqual(sent.at(-1),{path:'/events',fresh:'at-least=s-3',last:'s-3'});
      sub.unsubscribe();await settle();
    };
    tests.http_subscribe_refuses_malformed_batches=async()=>{
      const h=await setup();await ready(h);
      for (const envelope of [
        {complete:[0],groups:[{sub:0,value:{},rows:[]}]},
        {groups:[{kind:'complete',sub:0,value:{},rows:[]},{kind:'complete',sub:0,value:{},rows:[],events:[]}]},
        {groups:[{kind:'delta',sub:0,rows:[]},{kind:'complete',sub:0,value:{},rows:[]}]},
      ]) {
        const f=flow(), changes=[];
        const sub=f.connect(h,{onChange:(_,change)=>changes.push(change)});
        await settle();
        f.requests[0].open().send('event: batch\ndata: '+JSON.stringify({version:'1',outcomes:[],...envelope})+'\n\n');
        await assert.rejects(sub.done,TypeError);
        assert.deepEqual(changes,[]);
      }
    };
    tests.http_subscribe_retries_binding_unavailable=async()=>{
      const c=source();
      const h=await setup(new Memory(),{credential:c.fn});await c.give(0,credential);await ready(h);
      const f=flow(), sub=f.connect(h);let ended=false;sub.done.then(()=>{ended=true;},()=>{ended=true;});
      await settle();f.requests[0].reject(503);await settle();
      assert.equal(f.requests.length,1);assert.equal(h.client.state,'Ready');assert.equal(c.asks.length,1);
      await h.time.advance(499);assert.equal(f.requests.length,1);
      await h.time.advance(1);assert.equal(f.requests.length,2);
      assert.equal(f.requests[1].auth,f.requests[0].auth);assert.equal(ended,false);
      const stream=f.requests[1].open();stream.send(event('empty','1'));await settle();
      assert.equal(sub.current(),true);assert.equal(c.asks.length,1);assert.equal(ended,false);
    };
  }
  const source=()=>{
    const asks=[];const fn=()=>new Promise((resolve,reject)=>asks.push({resolve,reject}));
    return {fn,asks,give:async(i,b)=>{asks[i].resolve(b);await settle();},fail:async i=>{asks[i].reject(new Error('down'));await settle();}};
  };
  tests.auth_expired_refreshes_once_and_recovers=async()=>{
    const c=source(),fresh=bytes(...Array(16).fill(2));
    const h=await setup(new Memory(),{credential:c.fn});await c.give(0,credential);await ready(h);
    const changes=[];observeSubscription(h.client,want,bytes(1),(_,change)=>changes.push(change));await settle();
    h.server.emit(h.server.sockets[0],batch(1n,[complete(0,[row(0,1,1)])]));await settle();
    const answer=h.client.call(want,bytes(7),x=>x);await settle();
    assert.deepEqual(callFields(h.server.calls[0].frame),call(savedQueues(h.storage.raw)[0].id,0n,7));
    const seen=changes.length;
    h.server.close(h.server.sockets[0],4401);
    assert(changes.length>seen,'the public image clears when the expiry is observed');
    await settle();assert.equal(h.client.state,'CredentialNeeded');
    await h.time.advance(120000);
    assert.equal(h.server.sockets.length,1,'no upgrade may carry the expired credential');assert.equal(c.asks.length,2);
    await c.give(1,fresh);await settle();
    assert.deepEqual(h.server.sockets[1].token,fresh);
    assert.deepEqual(h.server.sent.filter(f=>f.tag==='Hello')[1].values[2],
      {tag:'Some',value:{store:{hi:0n,lo:0n},branch:0,version:1n}});
    assert.deepEqual(callFields(h.server.calls[1].frame),call(savedQueues(h.storage.raw)[0].id,0n,7));
    h.server.answer(h.server.sockets[1],savedQueues(h.storage.raw)[0].id,0n,returned(7));await settle();
    assert.deepEqual(await answer,returned(7));assert.equal(h.client.state,'Ready');h.server.check();
  };
  tests.offline_expiry_seen_as_1008_recovers=async()=>{
    const c=source(),fresh=bytes(...Array(16).fill(2));
    const h=await setup(new Memory(),{credential:c.fn});await c.give(0,credential);await ready(h);
    const answer=h.client.call(want,bytes(7),x=>x);await settle();
    h.server.close(h.server.sockets[0],1001);await settle();
    h.server.onHello=s=>{if(equalBytes(s.token,credential))h.server.close(s,1008);};
    await h.time.advance(50);await c.give(1,credential);
    assert.equal(h.client.state,'CredentialNeeded');assert.equal(h.server.calls.length,1);
    await c.give(2,fresh);await settle();
    assert.deepEqual(callFields(h.server.calls[1].frame),call(savedQueues(h.storage.raw)[0].id,0n,7));
    h.server.answer(h.server.sockets.at(-1),savedQueues(h.storage.raw)[0].id,0n,returned(7));await settle();
    assert.deepEqual(await answer,returned(7));h.server.check();
  };
  tests.http_refusal_tracks_hello_bytes=async()=>{
    for(const delayed of [false,true]) {
      const c=source();
      const h=await setup(new Memory(),{credential:c.fn});await c.give(0,credential);await ready(h);
      const held=await h.client.httpSubscribeCredential(new AbortController().signal);
      h.server.close(h.server.sockets[0],1001);await settle();await h.time.advance(50);
      assert.equal(c.asks.length,2);
      if(delayed) {
        await c.give(1,bytes(...Array(16).fill(3)));await ready(h);
        assert.equal(held.signal.aborted,true);
        await held.refused('old HTTP 401',false);await settle();
        assert.equal(h.client.state,'Ready');
      } else {
        await held.refused('HTTP 401 during acquisition',false);await settle();
        assert.equal(h.client.state,'CredentialNeeded');
        await c.give(1,credential);
        assert.equal(h.client.state,'Unbound');
      }
      assert.equal(c.asks.length,2);
    }
  };
  tests.one_refresh_then_unbound=async()=>{
    for(const ending of ['error','same','refused']) {
      const c=source();
      const h=await setup(new Memory(),{credential:c.fn});await c.give(0,credential);await ready(h);
      h.server.onHello=s=>h.server.close(s,1008);
      h.server.close(h.server.sockets[0],4401);await settle();
      if(ending==='error')await c.fail(1);
      else await c.give(1,ending==='same'?credential:bytes(...Array(16).fill(3)));
      await h.time.advance(120000);
      assert.equal(h.client.state,'Unbound',ending);assert.equal(c.asks.length,2,ending);
      assert.equal(h.server.sockets.length,ending==='refused'?2:1,ending);
    }
  };
  tests.binding_revoked_asks_no_credential=async()=>{
    const c=source(),states=[];
    const h=await setup(new Memory(),{credential:c.fn});h.client.observeState((state,code)=>states.push([state,code]));
    await c.give(0,credential);await ready(h);
    const changes=[];observeSubscription(h.client,want,bytes(1),(_,change)=>changes.push(change));await settle();
    h.server.emit(h.server.sockets[0],batch(1n,[complete(0,[row(0,1,1)])]));await settle();
    const answer=h.client.call(want,bytes(7),x=>x);await settle();
    const refused=assert.rejects(answer,{code:'BindingRevoked'}),seen=changes.length;
    h.server.close(h.server.sockets[0],4402);
    await refused;await settle();
    assert(changes.length>seen,'the public image clears when the revocation is observed');
    assert.equal(h.client.state,'BindingRevoked');assert.deepEqual(states.at(-1),['BindingRevoked',4402]);
    await h.time.advance(120000);
    assert.equal(c.asks.length,1,'a revoked binding never asks the credential source');
    assert.equal(h.server.sockets.length,1,'a revoked binding never reconnects by itself');
    h.client.reconnect();await settle();
    assert.equal(c.asks.length,2);assert.equal(h.server.sockets.length,1,'the revoked bytes are never sent again');
  };
  tests.refresh_shared_and_discarded_after_close=async()=>{
    const c=source(),states=[];let replies=[];
    const fetch=()=>new Promise(resolve=>replies.push(resolve));
    const h=await setup(new Memory(),{tap:true,credential:c.fn,http:{url:'http://scripted/',fetch}});h.client.observeState(state=>states.push(state));await c.give(0,credential);await ready(h);
    const answer=h.client.callHttp(want,{path:'/.hirsel/op/save'});await settle();
    assert.equal(replies.length,1);
    h.server.close(h.server.sockets[0],4401);await settle();
    replies[0]({status:401,text:async()=>'',headers:new Headers()});await settle();
    assert.equal(c.asks.length,2,'one refresh serves both refusals');
    await h.client.close();
    assert.deepEqual(await answer,{tag:'LocallyUnknown'});
    const before=structuredClone({states,events:h.events,diagnostics:h.diagnostics,record:h.storage.raw});
    await c.give(1,bytes(...Array(16).fill(2)));await h.time.advance(120000);
    assert.equal(h.client.state,'Closed');assert.equal(h.server.sockets.length,1);
    assert.deepEqual({states,events:h.events,diagnostics:h.diagnostics,record:h.storage.raw},before);
  };
  tests.stale_handshake_after_reconnect=async()=>{
    const storage=new Memory();
    const release=Promise.withResolvers(),lock=storage.lock.bind(storage);
    let installLocks=0;
    storage.lock=async (name,wait)=>{
      if(name==='install' && ++installLocks===2)await release.promise;
      return lock(name,wait);
    };
    const h=await setup(storage,{prepare:server=>{server.welcome=false;}});
    const old=h.server.sockets[0],late=old.onmessage;
    assert.equal(installLocks,2,'Hello waits for the installation lock');
    h.server.close(old,1001);
    release.resolve();
    await settle();
    assert.deepEqual(h.server.sent,[],'the old socket must not send Hello when its lock arrives');
    assert.equal(h.client.state,'Backoff');
    h.client.reconnect();await settle();
    const welcome={tag:'Welcome',values:[caller,2n,{calls:0n,byte_count:0n,share_calls:0,share_bytes:0n},262144,262144n,bytes(3),'test',1024n,birth,retention, {hi:0n, lo:0n}, 0, {item_bytes:262132,positions:64,retained_bytes:262144n}]};
    const placed={tag:'Placed',value:{tag:'Ready',value:0}};
    const before=structuredClone(h.storage.raw);
    late({data:codec.encode(welcome)});late({data:codec.encode(placed)});await settle();
    assert.equal(h.client.state,'Connecting');
    assert.deepEqual(h.storage.raw,before);
    h.server.emit(h.server.sockets[1],welcome);h.server.emit(h.server.sockets[1],placed);await ready(h);
  };
  tests.stale_send_ack_after_reconnect=async()=>{
    const requests=[],batches=[];
    const fetch=(_url,{headers,signal})=>{
      const reply=Promise.withResolvers();
      requests.push({key:headers.get('Idempotency-Key'),signal,reply});
      return reply.promise;
    };
    const h=await setup(new Memory(),{http:{url:'http://scripted/',fetch},onPublication:unit=>{if(unit.tag==='Batch' && unit.version!==undefined)batches.push(unit.version);}});
    await ready(h);
    let completed=false;
    const result=h.client.callHttp(want,{path:'/.hirsel/op/save'}).then(outcome=>{completed=true;return outcome;});
    await settle();
    assert.equal(requests.length,1);
    const old=h.server.sockets[0];
    h.server.close(old,1001);await settle();
    h.client.reconnect();await ready(h);await settle();
    assert.equal(requests.length,2,'a detached fetch must not block replay');
    assert.equal(requests[0].signal.aborted,true);
    assert.equal(requests[0].key,requests[1].key);
    const committed=body=>({status:200,text:async()=>body,headers:new Headers({'Idempotent-Outcome':'committed'})});
    const before=structuredClone(h.storage.raw);
    requests[0].reply.resolve(committed('stale'));await settle();
    assert.equal(completed,false);
    assert.deepEqual(h.storage.raw,before);
    requests[1].reply.resolve({
      status:503,text:async()=>'{"fault":"raised"}',
      headers:new Headers({'Idempotent-Outcome':'committed','Hirsel-Result':'error'}),
    });
    assert.deepEqual(await result,{tag:'Returned',value:{
      status:503,body:'{"fault":"raised"}',applicationError:true,committed:true,replayed:false,
    }});
    assert.equal(requests.length,2,'a committed application 503 completes the pending delivery');

    const ws=h.client.call(want,bytes(3),x=>x);
    await settle();
    const {stream:id,p}=h.server.calls.at(-1).frame;
    const previous=h.server.sockets[1];
    h.server.close(previous,1001);await settle();h.client.reconnect();await ready(h);
    previous.onmessage({data:codec.encode(batch(5n,[],[{stream:id,p,outcome:returned(99)}]))});
    await settle();
    assert.deepEqual(batches,[]);
    assert.equal(Object.values(h.storage.raw.queue).find(r=>r.intent===ws.intent).position,p);
    h.server.answer(h.server.sockets[2],id,p,returned(3));
    assert.deepEqual(await ws,returned(3));
  };
  tests.n_place_mismatch_names_both=async()=>{
    const h=await setup(new Memory(),{tap:true,identity:{digest:bytes(3),target:'test',n_place:2048n}});await ready(h);
    const named=h.diagnostics.filter(d=>d.startsWith('launch identity mismatch'));
    assert.equal(named.length,1);assert(named[0].includes('2048')&&named[0].includes('1024'),named[0]);
  };
  tests.history_unavailable_retires=async()=>{
    const h=await setup();await ready(h);
    let a=h.client.call(want,bytes(7),x=>x);await settle();h.server.answer(h.server.sockets[0],0,0n,returned(7));await settle();await a;
    const old=h.server.calls[0].frame.stream;
    assert.equal(h.client.state,'Ready');assert.equal(h.storage.raw.streams[streamKey(old)].retired,false);
    a=h.client.call(want,bytes(8),x=>x);await settle();
    assert.deepEqual(callFields(h.server.calls[1].frame),call(old,1n,8));
    h.server.onClaim=(s,f)=>{
      if(streamKey(f.values[0])===streamKey(old))f.values[2]={tag:'HistoryMissing'};
      h.server.emit(s,f);
    };
    h.server.close(h.server.sockets[0],1001);await settle();await h.time.advance(50);
    assert.deepEqual(await a,{tag:'LocallyUnknown'});assert.equal(h.client.state,'Ready');
    assert(h.storage.raw.streams[streamKey(old)].retired);
    const c=h.client.call(want,bytes(9),x=>x);await settle();
    const fresh=h.server.calls[2].frame.stream;
    assert.notDeepEqual(fresh,old);assert.deepEqual(callFields(h.server.calls[2].frame),call(fresh,0n,9));
    h.server.answer(h.server.sockets[1],fresh,0n,returned(9));assert.deepEqual(await c,returned(9));
    const b=await setup(h.storage);await ready(b);assert.equal(b.server.calls.length,0);
    assert.equal(h.server.calls.length,3);h.server.check();
  };
  tests.request_mismatch_fences=async()=>{
    const store=new Ledger(),storage=new Memory();
    const h=await setup(storage);
    await ready(h);
    let committed;
    h.server.onCall=(frame,socket)=>{committed=store.attempt(socket.principal,frame);};
    const a=h.client.call(want,bytes(7),x=>x);await a.stored;await settle();
    assert.deepEqual(committed,returned(7));
    const directory=[...storage.raw.directory];
    await h.client.close();assert.deepEqual(await a,{tag:'LocallyUnknown'});
    const [intent]=Object.values(storage.raw.queue);
    assert.equal(intent.position,0n);
    intent.args=bytes(8);
    const rejected=Promise.withResolvers();
    const b=await setup(storage,{onPublication:unit=>{
      for(const fate of unit.fates??[])if(fate.intent===a.intent)rejected.resolve(fate.outcome);
    },prepare:server=>{
      server.onCall=(frame,socket)=>{
        const outcome=store.attempt(socket.principal,frame);
        assert.deepEqual(outcome,refused('RequestMismatch'));
        const [{send_id}]=server.calls;
        server.emit(socket,{tag:'Batch',values:[1n,{tag:'Holder'},0n,[],[],[],[{
          handle:frame.handle,epoch:frame.epoch,position:frame.p,send_id,result:{tag:'RetryNumbered',value:outcome},
        }],{tag:'None'},{tag:'None'}]});
      };
    }});
    assert(directory.length>0);
    await settle();
    await b.time.advance(100);assert.equal(b.server.calls.length,1,'mismatched bytes must never be resent');
    assert.equal(b.client.state,'Fenced');
    assert.deepEqual(await rejected.promise,refused('RequestMismatch'));assert.equal(store.effects,1);assert.notEqual(storage.raw.generation,h.client.generation);
    await b.time.advance(120000);assert.equal(b.server.calls.length,1);
    assert.deepEqual(storage.raw.directory,[]);
    const c=await setup(storage);await ready(c);assert.equal(c.server.calls.length,0);b.server.check();h.server.check();
  };
  tests.anonymous_reconnect_does_not_replay=async()=>{
    const h=await setup(undefined,{credential:undefined});await ready(h);
    const original=savedStream(h.storage.raw).caller;
    const pending=h.client.call(want,bytes(7),x=>x);await settle();
    h.server.close(h.server.sockets[0],1001);await settle();await h.time.advance(50);
    assert.deepEqual(await pending,{tag:'LocallyUnknown'});
    assert(!samePrincipal(h.storage.raw.caller,original));
    assert.equal(h.server.calls.length,1);
    const fresh=h.client.call(want,bytes(8),x=>x);await settle();
    assert.deepEqual(callFields(h.server.calls[1].frame),call(savedQueues(h.storage.raw).at(-1).id,0n,8));
    h.server.answer(h.server.sockets[1],0,0n,returned(8));await settle();
    assert.deepEqual(await fresh,returned(8));h.server.check();
  };
  tests.other_caller_sees_nothing=async()=>{
    const h=await setup();await ready(h);
    for(const n of [7,8])void h.client.call(want,bytes(n),x=>x).catch(()=>{});
    await settle();
    assert.deepEqual(h.server.calls.map(({frame})=>frame.arg[0]),[7,8]);
    await h.client.close();await settle();
    const stored=structuredClone(h.storage.raw.queue);
    assert.deepEqual(Object.values(stored).map(({args})=>args[0]).sort(),[7,8]);
    const y=await setup(h.storage,{prepare:server=>{server.caller={issuer:2,subject:bytes(...Array(16).fill(8))};}});
    await ready(y);await settle();await y.time.advance(1000);await settle();
    assert.equal(y.server.calls.length,0);
    assert.deepEqual(y.client.pending(),[]);
    assert.deepEqual(y.events,[]);
    assert.deepEqual(h.storage.raw.queue,stored);
    y.server.check();
  };
  tests.retry_and_reconnect_order=async()=>{
    const h=await setup();await ready(h);const caches=[];
    observeSubscription(h.client,want,bytes(1),sub=>caches.push(sub.rows(0).value));await settle();
    const a=h.client.call(want,bytes(7),x=>x);await settle();
    h.server.close(h.server.sockets[0],1001);await settle();
    h.server.placed=false;await h.time.advance(50);
    assert.equal(h.server.calls.length,1,'must wait for every Placed');
    h.server.emit(h.server.sockets[1],{tag:'Placed',value:{tag:'Ready',value:0}});await settle();
    assert.deepEqual(callFields(h.server.calls[1].frame),call(savedQueues(h.storage.raw)[0].id,0n,7));
    const attempt=h.server.sent.slice(h.server.sent.findLastIndex(f=>f.tag==='Hello'));
    assert(attempt.findIndex(f=>f.tag==='QueueResume')<attempt.findIndex(f=>f.tag==='Call'));
    assert.deepEqual(attempt.filter(f=>f.tag==='Subscribe'),[{tag:'Subscribe',values:[1,0,bytes(1),{tag:'None'}, {tag:'None'}, {tag:'None'}]}]);
    h.server.answer(h.server.sockets[1],0,0n,refused('Deadline'),'Batch',1n,'RetryNumbered');await settle();await h.time.advance(100);
    assert.deepEqual(callFields(h.server.calls[2].frame),call(savedQueues(h.storage.raw)[0].id,0n,7));
    h.server.answer(h.server.sockets[1],0,0n,returned(7));await settle();await a;h.server.check();
  };
  tests.uncertain_refusal_retires=async()=>{
    const h=await setup();await ready(h);const a=h.client.call(want,bytes(7),x=>x);await settle();
    h.server.close(h.server.sockets[0],1001);await settle();await h.time.advance(50);
    h.server.answer(h.server.sockets[1],0,0n,refused('NoEntry'));await settle();
    assert.deepEqual(await a,refused('NoEntry'));assert.equal(h.client.state,'Ready');
    const stream=savedQueues(h.storage.raw)[0];assert.equal(stream.ordered.settled,0n);assert.equal(stream.retired,false);
    const b=h.client.call(want,bytes(8),x=>x);await settle();
    assert.deepEqual(callFields(h.server.calls.at(-1).frame),call(stream.id,1n,8));
    h.server.answer(h.server.sockets[1],stream.id,1n,returned(8));assert.deepEqual(await b,returned(8));
  };
  tests.group_covers_are_validated=async()=>{
    const span=(lo,hi)=>({lo:lo===undefined?{tag:'None'}:{tag:'Some',value:bytes(lo)},hi:hi===undefined?{tag:'None'}:{tag:'Some',value:bytes(hi)}});
    const covered=(spans,tail)=>({tag:'Covered',values:[spans,tail===undefined?{tag:'None'}:{tag:'Some',value:tail}]});
    for(const [covers,valid] of [
      [[{slot:0,cover:covered([span(1,3),span(5)],10n)},{slot:2,cover:{tag:'Opaque'}}],true],
      [[{slot:0,cover:covered([],undefined)}],true],
      [[{slot:0,cover:{tag:'Opaque'}},{slot:0,cover:{tag:'Opaque'}}],false],
      [[{slot:0,cover:covered([span(5),span(1,3)])}],false],
      [[{slot:0,cover:covered([span(1,4),span(3,6)])}],false],
      [[{slot:0,cover:covered([span(3,3)])}],false],
    ]){
      const h=await setup();await ready(h);const changes=[];
      observeSubscription(h.client,want,bytes(1),(sub,change)=>{if(!change.invalidated)changes.push(sub.rows(0).value.length);});await settle();
      h.server.emit(h.server.sockets[0],batch(1n,[{tag:'Complete',values:[0,bytes(),[row(0,1,2)],covers]}]));await settle();
      h.server.emit(h.server.sockets[0],batch(2n,[{tag:'Delta',values:[0,{tag:'None'},[],[],covers]}]));await settle();
      assert.equal(h.client.state,valid?'Ready':'Incompatible',JSON.stringify(covers,(_,v)=>typeof v==='bigint'?String(v):v));
      if(valid)assert.deepEqual(changes,[1],'a Delta that changes only boundaries changes no rows');
      await h.client.close();
    }
  };
  tests.batch_complete=async()=>{
    const h=await setup();await ready(h);const caches=[];
    observeSubscription(h.client,want,bytes(1),(sub,change)=>{if(!change.invalidated)caches.push(sub.rows(0).value);});await settle();
    const a=h.client.call(want,bytes(7),x=>x);await settle();
    const sent=h.server.calls.at(-1);
    const group=complete(0,[row(0,1,2)]);
    h.server.emit(sent.socket,batch(1n,[group],[],[queueReply(sent,returned(7))]));
    await settle();assert.deepEqual(await a,returned(7));
    assert.equal(caches[0][0].value.value[0],2);
    h.server.emit(h.server.sockets[0],{tag:'Reset',values:[2n, {tag:'Holder'}, 0n,[],[],[]]});await settle();assert.equal(caches.length,1);
    h.server.emit(h.server.sockets[0],batch(2n,[delta(0,[{slot:0,key:bytes(1),value:{tag:'None'}}])]));await settle();assert.equal(caches.length,1);
    h.server.emit(h.server.sockets[0],batch(2n,[complete(1,[])]));await settle();assert.deepEqual(caches,[caches[0],[]]);
    const before=caches.length;
    h.server.emit(h.server.sockets[0],{tag:'Reset',values:[3n, {tag:'Holder'}, 0n,[],[],[]]});await settle();
    h.server.emit(h.server.sockets[0],batch(3n,[delta(2,[{slot:0,key:bytes(1),value:{tag:'Some',value:bytes(3)}}])]));await settle();
    assert.equal(h.client.state,'Incompatible');assert.equal(caches.length,before);
  };
  tests.grouped_accessors=async()=>{
    const h=await setup(); await ready(h);
    let unitDecodes=0; const calls=[];
    const access={
      value(data){ if(data.length===0)unitDecodes++; return data[0]; },
      slot(i){ return ['left','right'][i]; },
      row(r){ return {...r,slot:this.slot(r.slot)}; },
      key(_slot,data){ return data; },
    };
    const first=observeSubscription(h.client,want,bytes(1),(sub,change)=>{
      if(!change.invalidated)calls.push([sub.value(),second.value()]);
    },undefined,access);
    const second=observeSubscription(h.client,want,bytes(2),()=>{},undefined,access);
    const pending={tag:'Pending'};
    assert.deepEqual(first.value(),pending);
    assert.deepEqual(second.rows('left'),pending);
    await settle();
    const socket=h.server.sockets[0];
    const sample={slot:0,key:bytes(8),value:{tag:'Some',value:bytes(12)}};
    const send=(version,groups)=>h.server.emit(socket,batch(version,groups));
    send(1n,[complete(0,[sample]),complete(1,[],bytes(9))]);
    await settle();
    assert.deepEqual(calls,[[{tag:'Ready',value:undefined},{tag:'Ready',value:9}]]);
    assert.equal(unitDecodes,1);
    assert.deepEqual(first.rows('left'),{tag:'Ready',value:[{...sample,slot:'left'}]});
    assert.deepEqual(second.rows('right'),{tag:'Ready',value:[]});
    send(2n,[
      delta(0,[{...sample,value:{tag:'None'}},{...sample,slot:1}]),
      delta(1,[],bytes(11)),
    ]);
    await settle();
    assert.equal(unitDecodes,1);
    assert.deepEqual(calls.at(-1),[{tag:'Ready',value:undefined},{tag:'Ready',value:11}]);
    assert.deepEqual(first.rows('left'),{tag:'Ready',value:[]});
    assert.deepEqual(first.rows('right'),{tag:'Ready',value:[{...sample,slot:'right'}]});

    h.server.emit(socket,{tag:'Reset',values:[3n, {tag:'Holder'}, 0n,[],[],[]]}); await settle();
    assert.deepEqual(first.rows('right'),pending);
    assert.deepEqual(second.value(),pending);
    send(3n,[delta(0,[],bytes(42))]); await settle();
    assert.equal(calls.length,2,'the retired id must be ignored');
    send(4n,[complete(2,[],bytes(4))]); await settle();
    assert.deepEqual(first.value(),{tag:'Ready',value:4});
    h.server.close(socket,1001);
    assert.deepEqual(first.value(),pending);
    first.unsubscribe();
    assert.deepEqual(first.value(),{tag:'Ended'});
    assert.deepEqual(first.rows('left'),{tag:'Ended'});
  };
  tests.L_D1a_identical_complete=async()=>{
    const {sub,changes,emit}=await subscribed();
    const sample=row(0,8,12);
    await emit(1,true,[sample],bytes(9));
    assert.deepEqual(changes,[{replaced:true,value:{new:bytes(9)},rows:[{slot:0,key:'08',new:sample}]}]);
    const original=sub.rows(0).value;
    await emit(2,true,[sample],bytes(9));
    await emit(3,false,[sample,row(0,10)],bytes(9));
    assert.equal(changes.length,1,'identical images and no-op edits are silent');
    assert.strictEqual(sub.rows(0).value,original);
  };
  tests.same_sub_groups_apply_in_wire_order=async()=>{
    const {sub,changes,send}=await subscribed();
    await send(1,[complete(0,[row(0,1,10)],bytes(9))]);
    changes.length=0;
    await send(2,[delta(0,[row(0,2,20)]),complete(0,[row(0,3,30)],bytes(8))]);
    assert.deepEqual([...sub.map(0).value.keys()],['03']);
    assert.deepEqual(sub.value().value,bytes(8));
    assert.deepEqual(changes.map(change=>change.replaced),[true]);
    await send(3,[complete(0,[row(0,4,40)],bytes(7)),delta(0,[row(0,5,50),row(0,4)])]);
    assert.deepEqual([...sub.map(0).value.keys()],['05']);
    assert.deepEqual(sub.value().value,bytes(7));
  };
  tests.L_D1b_memo_per_slot=async()=>{
    const {sub,emit}=await subscribed();
    await emit(1,true,[row(0,1,2),row(1,1,3)]);
    const left=sub.rows(0).value,right=sub.rows(1).value,index=sub.map(1).value;
    await emit(2,false,[row(0,1,4)]);
    assert.notStrictEqual(sub.rows(0).value,left);
    assert.strictEqual(sub.rows(1).value,right);
    assert.strictEqual(sub.map(1).value,index);
    assert.strictEqual(sub.get(1,bytes(1)).value,right[0]);
    assert.strictEqual(index.get('01'),right[0]);
  };
  tests.L_D1c_frozen_rows=async()=>{
    const typed={
      value: data=>({total:data[0]}),
      slot: ()=>'data',
      row: r=>({field:r.key[0],array:[r.value.value[0]],tuple:[{value:7},false]}),
      key: (_slot,k)=>bytes(k),
    };
    const {sub,changes,emit}=await subscribed(typed);
    await emit(1,true,[row(0,8,12)],bytes(9));
    const list=sub.rows('data').value;
    const [sample]=list;
    assert.throws(()=>{sample.field=3;},TypeError);
    assert.throws(()=>{sample.array[0]=3;},TypeError);
    assert.throws(()=>{sample.tuple[1]=true;},TypeError);
    assert.throws(()=>{sample.tuple[0].value=3;},TypeError);
    assert.throws(()=>{list.push(sample);},TypeError);
    assert.throws(()=>{sub.value().value.total=3;},TypeError);
    assert.deepEqual(sub.get('data',8).value,{field:8,array:[12],tuple:[{value:7},false]});
    assert.deepEqual(sub.value().value,{total:9});
    assert.strictEqual(changes[0].rows[0].new,sample);
  };
  tests.L_D1d_replay_batch_changes=async()=>{
    const {sub,changes,emit}=await subscribed();
    const expected=[new Map(),new Map()];
    let seed=2198;
    const pick=n=>{
      seed=(Math.imul(seed,1664525)+1013904223)>>>0;
      return (seed>>>16)%n;
    };
    await emit(1,true,[]);
    for(let v=2;v<130;v++){
      const complete=pick(5)===0;
      const previous=[sub.map(0).value,sub.map(1).value];
      const replay=previous.map(map=>new Map(map));
      const rows=[];
      for(let slot=0;slot<2;slot++){
        if(complete)expected[slot].clear();
        for(let k=0;k<6;k++){
          if(pick(3)!==0)continue;
          const val=pick(4) || undefined;
          if(complete && val===undefined)continue;
          const edit=row(slot,k,val),hex='0'+k;
          rows.push(edit);
          if(val===undefined)expected[slot].delete(hex);else expected[slot].set(hex,edit);
        }
      }
      const before=changes.length;
      await emit(v,complete,rows);
      assert(changes.length<=before+1);
      for(const change of changes.slice(before)){
        assert.equal(change.replaced,complete);
        const seen=new Set();
        for(const edit of change.rows){
          const map=replay[edit.slot],identity=edit.slot+':'+edit.key;
          assert(!seen.has(identity));
          seen.add(identity);
          assert.strictEqual(edit.old,map.get(edit.key));
          if('new' in edit)map.set(edit.key,edit.new);else map.delete(edit.key);
        }
      }
      for(let slot=0;slot<2;slot++){
        assert.deepEqual(replay[slot],sub.map(slot).value);
        assert.deepEqual(sub.map(slot).value,expected[slot]);
      }
    }
  };
  tests.restored_image_is_not_current=async()=>{
    const query={...want,identity:bytes(3),recovery:{tag:'None'}};
    const options={wants:[want,query],kinds:['transact','query']};
    const read=sub=>[sub.value(),sub.get(0,bytes(1)),sub.get(0,bytes(2))];
    const first=await setup(new Memory(),options);await ready(first);
    const live=first.client.subscribe(query,bytes(1));await settle();
    const written=new Promise(resolve=>{first.storage.onImage=resolve;});
    first.server.emit(first.server.sockets[0],batch(1n,[complete(0,[row(0,1,41),row(0,2,42)],bytes(90))]));
    await written;
    const stored=read(live);
    await first.client.close();

    const h=await setup(first.storage,options);await ready(h);
    const units=[];h.client.observe(unit=>units.push(unit));
    const restoredUnit=new Promise(resolve=>{h.client.observe(unit=>{if(unit.tag==='Batch')resolve(unit);});});
    const sub=h.client.subscribe(query,bytes(1));
    const unit=await restoredUnit;
    assert.deepEqual([unit.content.map(c=>[c.handle,c.change.replaced]),unit.events,unit.fates],[[[sub.id,true]],[],[]],
      'a restored image is published as one replacement with no event and no Fate');
    assert.deepEqual(read(sub),stored,'the restored image is the stored one');
    assert.equal(sub.current(),false,'a restored image is not current');

    h.server.emit(h.server.sockets[0],batch(1n,[complete(0,[row(0,1,41)],bytes(91))]));await settle();
    assert.deepEqual(read(sub),[{tag:'Ready',value:bytes(91)},stored[1],{tag:'Ready',value:undefined}],
      'the first Complete replaces the restored image from empty');
    assert.equal(sub.current(),true);
    await h.client.close();

    const other=await setup(first.storage,{...options,prepare:server=>{server.caller={issuer:2,subject:bytes(...Array(16).fill(8))};}});
    await ready(other);await settle();
    assert.deepEqual([...first.storage.images.keys()],[],'a Welcome naming another Caller deletes every snapshot');
  };
  tests.L_D1e_invalidate_before_replacement=async()=>{
    const h=await setup();await ready(h);
    const pending={tag:'Pending'}, invalidation={invalidated:true,replaced:false,rows:[]};
    const writeViews=[], events=[];
    const read=sub=>[sub.value(),sub.rows(0),sub.map(0),sub.get(0,bytes(1))];
    const view=()=>[read(left),read(right)];
    const record=(sub,change)=>events.push({sub,change,view:view()});
    const left=observeSubscription(h.client,want,bytes(1),record);
    const right=observeSubscription(h.client,want,bytes(2),record);
    const bothPending=[Array(4).fill(pending),Array(4).fill(pending)];
    await settle();
    const first=h.server.sockets[0];
    const emit=async(socket,frame)=>{h.server.emit(socket,frame);await settle();};
    const secret=row(0,1,41), fresh=row(0,2,17);
    await emit(first,batch(1n,[complete(0,[secret],bytes(90)),complete(1,[secret],bytes(91))]));
    const expectCleared=(offset,handles=[left,right])=>{
      assert.deepEqual(events.slice(offset),handles.map(sub=>({sub,change:invalidation,view:bothPending})),
        'cleared handles must invalidate while their public images are Pending');
    };
    await emit(first,{tag:'Reset',values:[2n, {tag:'Holder'}, 0n,[],[],[]]});
    expectCleared(2);
    await emit(first,batch(2n,[complete(0,[secret],bytes(90))]));
    expectCleared(2);
    await emit(first,batch(3n,[complete(2,[fresh],bytes(17))]));
    assert.deepEqual(events[4].change,{replaced:true,value:{new:bytes(17)},rows:[{slot:0,key:'02',new:fresh}]});
    assert.deepEqual(events[4].view[1],bothPending[1]);

    const result=h.client.call(want,bytes(5),v=>v);
    await settle();
    const [{frame:sent,send_id}]=h.server.calls;
    const stream=sent.stream;
    let release;
    h.storage.beforeWrite=state=>{
      const record=state.streams[streamKey(stream)];
      if(record.ordered?.settled===0n)return new Promise(resolve=>{release=resolve;});
    };
    try {
      await emit(first,{tag:'Batch',values:[4n,{tag:'Holder'},0n,[complete(3,[secret],bytes(91))],[],[],[{
        handle:sent.handle,epoch:sent.epoch,position:0n,send_id,result:{tag:'Decided',value:returned(5)},
      }],{tag:'None'},{tag:'None'}]});
      assert.equal(typeof release,'function','reply settlement must be in progress when the socket closes');
      const late=first.onmessage;
      h.server.close(first,1001);
      expectCleared(5,[left]);
      late({data:codec.encode(batch(5n,[complete(2,[secret],bytes(90))]))});
    } finally {
      h.storage.beforeWrite=undefined;
      release?.();
    }
    await settle();await h.time.advance(50);
    assert.deepEqual(await result,returned(5));
    expectCleared(5,[left]);

    const second=h.server.sockets[1];
    const repair=h.server.sent.filter(frame=>frame.tag==='Subscribe').slice(-2).map(frame=>frame.values[0]);
    assert(repair[0]>=4 && repair[1]>repair[0],'recovery subscribes with fresh wire IDs');
    await emit(second,batch(1n,[complete(repair[0],[]),complete(repair[1],[fresh],bytes(17))]));
    assert.deepEqual(events[6].change,{replaced:true,value:{new:bytes()},rows:[]});
    assert.deepEqual(events[7].change,{replaced:true,value:{new:bytes(17)},rows:[{slot:0,key:'02',new:fresh}]});
    h.client.observeState(state=>{if(state==='StorageUnavailable')writeViews.push(view());});
    h.storage.beforeWrite=()=>{throw new Error('storage unavailable');};
    await assert.rejects(h.client.call(want,bytes(5),v=>v),/storage unavailable/);
    await settle();
    expectCleared(8);
    assert.deepEqual(writeViews,[bothPending]);
    h.storage.beforeWrite=undefined;
  };
  tests.protocol_reply_too_large=async()=>{
    const current=await setup(undefined,{tap:true}); await current.client.whenReady();
    const pending=current.client.call(want,bytes(3),data=>data);
    void pending.catch(()=>{}); await settle();
    current.server.close(current.server.sockets[0],1009);
    await assert.rejects(pending,{code:'ReplyTooLarge'});
    assert.equal(Object.values(current.storage.raw.queue)[0].position,0n);
    assert.match(current.diagnostics.at(-1),/Stored reply/);
  };
  tests.subscription_end_after_reset=async()=>{
    const h=await setup();await ready(h);
    const reasons=[];
    const subscription=observeSubscription(h.client,want,bytes(1),()=>assert.fail('unexpected row delivery'),reason=>reasons.push(reason));
    await settle();
    const socket=h.server.sockets[0];
    h.server.emit(socket,{tag:'Reset',values:[2n, {tag:'Holder'}, 0n,[],[],[]]});await settle();
    assert.deepEqual(reasons,[],'Reset only resubscribes');
    assert.deepEqual(h.server.sent.at(-1),{tag:'Subscribe',values:[1,0,bytes(1),{tag:'None'}, {tag:'None'}, {tag:'None'}]});
    const reason={tag:'Refused',value:{tag:'Budget',value:{requested:9007199254740993n,available:4n}}};
    h.server.emit(socket,{tag:'Ended',values:[1,reason]});await settle();
    assert.deepEqual(reasons,[reason],'Ended delivers the decoded refusal');
    assert.deepEqual(subscription.value(),{tag:'Ended'});
    h.server.emit(socket,{tag:'Ended',values:[1,reason]});
    h.server.emit(socket,{tag:'Reset',values:[3n, {tag:'Holder'}, 0n,[],[],[]]});await settle();
    subscription.unsubscribe();await settle();
    assert.deepEqual(reasons,[reason]);
    assert.deepEqual(h.server.sent.filter(f=>f.tag==='Subscribe').map(f=>f.values[0]),[0,1]);
    assert.equal(h.server.sent.some(f=>f.tag==='Unsubscribe'),false);
  };
  tests.shared_interest_lifetime=async()=>{
    const h=await setup();await ready(h);
    const seen=[[],[],[],[]], ends=[[],[],[],[]];
    const open=(n,i)=>observeSubscription(h.client,want,bytes(n),(_,change)=>seen[i].push(change.rows.length),reason=>ends[i].push(reason));
    const subs=[1,1,2].map(open);
    await settle();
    const socket=h.server.sockets[0];
    const subscribes=()=>h.server.sent.filter(f=>f.tag==='Subscribe').map(f=>[f.values[0],[...f.values[2]]]);
    const unsubscribes=()=>h.server.sent.filter(f=>f.tag==='Unsubscribe').map(f=>f.value);
    assert.deepEqual(subscribes(),[[0,[1]],[1,[2]]],'handles on one entry and arguments hold one instance; other arguments hold their own');
    assert.notEqual(subs[0].id,subs[1].id);
    h.server.emit(socket,batch(1n,[complete(0,[row(0,1,10)])]));await settle();
    assert.deepEqual(seen,[[1],[1],[],[]],'the content of a shared instance reaches each of its handles and no other');
    subs[0].unsubscribe();await settle();
    assert.deepEqual(unsubscribes(),[],'the interest outlives its first handle');
    assert.deepEqual(subs[0].value(),{tag:'Ended'});
    assert.equal(subs[1].rows(0).value.length,1,'the remaining handle still reads the image');
    subs[1].unsubscribe();await settle();
    assert.deepEqual(unsubscribes(),[0],'the last handle releases the instance');
    subs.push(open(2,3));await settle();
    assert.deepEqual(subscribes(),[[0,[1]],[1,[2]]],'a handle joining a live interest sends nothing');
    const reason={tag:'Refused',value:{tag:'Deadline'}};
    h.server.emit(socket,{tag:'Ended',values:[1,reason]});await settle();
    assert.deepEqual(ends,[[],[],[reason],[reason]],'an Ended instance ends every handle on it');
    open(2,3);await settle();
    assert.deepEqual(subscribes(),[[0,[1]],[1,[2]],[2,[2]]],'an ended interest is not reused');
    assert.deepEqual(unsubscribes(),[0]);
  };
  tests.storage_unavailable_no_sends=async()=>{
    const h=await setup();await ready(h);
    h.storage.beforeWrite=()=>{throw new Error('disk unavailable');};
    await assert.rejects(h.client.call(want,bytes(7),x=>x),/disk unavailable/);await settle();
    assert.equal(h.client.state,'StorageUnavailable');assert.equal(h.server.calls.length,0);
    h.storage.beforeWrite=undefined;
  };
  tests.backoff_requires_stable_session=async()=>{
    const h=await setup();await ready(h);
    h.server.close(h.server.sockets[0],1001);await settle();await h.time.advance(50);
    h.server.close(h.server.sockets[1],1013);await settle();await h.time.advance(50);
    assert.equal(h.server.sockets.length,2);await h.time.advance(50);assert.equal(h.server.sockets.length,3);
    await h.time.advance(30000);h.server.close(h.server.sockets[2],1001);await settle();await h.time.advance(50);
    assert.equal(h.server.sockets.length,4);
  };
  tests.browser_wakes_only_in_backoff=async()=>{
    const browser=new EventTarget(),page=new EventTarget();
    const originalWindow=Object.getOwnPropertyDescriptor(globalThis,'window');
    const originalDocument=Object.getOwnPropertyDescriptor(globalThis,'document');
    const online=()=>browser.dispatchEvent(new Event('online'));
    const visibility=state=>{page.visibilityState=state;page.dispatchEvent(new Event('visibilitychange'));};
    Object.defineProperty(globalThis,'window',{configurable:true,value:browser});
    Object.defineProperty(globalThis,'document',{configurable:true,value:page});
    try {
      const h=await setup(undefined,{prepare:server=>{server.welcome=false;}});
      let ready=false;
      const pending=h.client.whenReady();
      void pending.then(()=>{ready=true;},()=>{});
      h.server.close(h.server.sockets[0],1001);await settle();
      assert.equal(h.client.state,'Backoff');
      const scheduled=[...h.time.timers];
      visibility('hidden');await settle();
      assert.equal(h.client.state,'Backoff');assert.equal(h.server.sockets.length,1);
      assert.deepEqual([...h.time.timers],scheduled);

      h.server.welcome=true;
      online();online();await settle();
      assert.equal(h.server.sockets.length,2);assert.equal(h.client.state,'Ready');assert.equal(ready,true);
      await pending;
      online();visibility('hidden');await h.time.advance(50);
      assert.equal(h.client.state,'Ready');assert.equal(h.server.sockets.length,2);
      assert.equal(h.server.sockets[1].closed,false);

      h.server.close(h.server.sockets[1],1001);await settle();
      visibility('visible');await settle();
      assert.equal(h.server.sockets.length,3);assert.equal(h.client.state,'Ready');

      h.server.close(h.server.sockets[2],1001);await settle();
      const elapsed=h.time.advance(200);
      online();await elapsed;
      assert.equal(h.server.sockets.length,4);

      h.server.close(h.server.sockets[3],1001);await settle();
      assert.equal(getEventListeners(browser,'online').length,1);
      assert.equal(getEventListeners(page,'visibilitychange').length,1);
      await h.client.close();
      assert.equal(getEventListeners(browser,'online').length,0);
      assert.equal(getEventListeners(page,'visibilitychange').length,0);
      online();visibility('visible');await h.time.advance(1000);
      assert.equal(h.client.state,'Closed');assert.equal(h.server.sockets.length,4);
    }finally{
      if(originalWindow)Object.defineProperty(globalThis,'window',originalWindow);else delete globalThis.window;
      if(originalDocument)Object.defineProperty(globalThis,'document',originalDocument);else delete globalThis.document;
    }
  };
  tests.failed_advances_and_request_is_immutable=async()=>{
    const h=await setup();await ready(h);
    const arg=bytes(7),w=structuredClone(want);
    const a=h.client.call(w,arg,x=>x);arg[0]=9;w.identity[0]=9;await settle();
    assert.deepEqual(callFields(h.server.calls[0].frame),call(savedQueues(h.storage.raw)[0].id,0n,7));
    assert.deepEqual(Object.values(h.storage.raw.queue)[0].want,want);
    h.server.answer(h.server.sockets[0],0,0n,{tag:'Failed',value:{tag:'Raised',value:1}});await settle();
    assert.deepEqual(await a,{tag:'Failed',value:{tag:'Raised',value:1}});assert.equal(savedQueues(h.storage.raw)[0].ordered.settled,0n);
  };
  tests.failure_is_retained=async()=>{
    const malformed={tag:'Refused',value:{tag:'Malformed',value:{kind:1,at:0n}}},raised={tag:'Failed',value:{tag:'Raised',value:1}};
    const runner=outcome=>({tag:'Runner',values:[outcome,1n]});
    for(const {answer,decode=x=>x,lose,options,retained} of [
      {answer:malformed,retained:runner(malformed)},
      {answer:raised,retained:runner(raised)},
      {answer:returned(5),decode:()=>({tag:'Error',value:5}),retained:runner(returned(5))},
      {lose:true,retained:{tag:'LocallyUnknown'}},
      {options:{deadlineMs:10},retained:{tag:'LocalRefusal',value:'Deadline'}},
    ]) {
      const entry=lose?{...want,recovery:unrecovered}:want,storage=new Memory();
      const open=()=>setup(storage,{wants:[entry],settings:{'client.queue.intents_max':1},prepare:server=>{
        if(options)server.welcome=false;
        server.onCall=(f,s)=>server.answer(s,f.stream,f.p,answer);
        server.onLocal=(_,s)=>server.close(s,1006);
      }});
      const h=await open();
      void h.client.call(entry,bytes(7,9),decode,options).catch(()=>{});
      await settle();await h.time.advance(1000);await settle();
      await h.client.close();await settle();
      const again=await open();
      assert.deepEqual(again.client.pending('arguments').map(({arguments:args,phase})=>({args,phase})),
        [{args:bytes(7,9),phase:{tag:'Retained',value:retained}}]);
      await again.time.advance(1000);await settle();
      assert.equal(again.server.calls.length,0,'a retained intent is not sent again');
      await assert.rejects(again.client.call(entry,bytes(8),x=>x),{code:'CallQueueFull'});
      await assert.rejects(again.client.acknowledge(1n),{code:'NotRetained'});
      const [{intent}]=again.client.pending();
      await again.client.acknowledge(BigInt('0x'+Buffer.from(intent).toString('hex')));
      assert.deepEqual(storage.raw.queue,{});assert.deepEqual(again.client.pending(),[]);
      const next=again.client.call(entry,bytes(8),x=>x);void next.catch(()=>{});await next.stored;
      again.server.check();await again.client.close();
    }
  };
  tests.retryable_outcomes_keep_identity=async()=>{
    const h=await setup();await ready(h);const a=h.client.call(want,bytes(7),x=>x);await settle();
    for(const outcome of [{tag:'Abandoned'},refused('Overloaded'),{tag:'Refused',value:{tag:'Budget',value:{requested:10n,available:0n}}}]) {
      const n=h.server.calls.length;
      h.server.answer(h.server.sockets[0],0,0n,outcome,'Batch',1n,'RetryNumbered');await settle();
      assert.equal(savedQueues(h.storage.raw)[0].ordered.settled,undefined);
      await h.time.advance(1000);
      assert.equal(h.server.calls.length,n+1);assert.deepEqual(callFields(h.server.calls.at(-1).frame),call(savedQueues(h.storage.raw)[0].id,0n,7));
      assert.equal(Object.values(h.storage.raw.queue)[0].position,0n);
    }
    h.server.answer(h.server.sockets[0],0,0n,returned(7));await settle();await a;h.server.check();
  };
  tests.memory_storage_in_session_reconnect_recovers_outbox=async()=>{
    class ObservedMemory {
      constructor() { this.inner=new runtime.MemoryStorage();this.version=this.inner.version;this.raw=null; }
      async patch(...edits) { const done=await this.inner.patch(...edits);this.raw=await this.inner.read();return done; }
      lock(name,wait) { return this.inner.lock(name,wait); }
      image(key) { return this.inner.image(key); }
      putImage(...args) { return this.inner.putImage(...args); }
      clearImages() { return this.inner.clearImages(); }
      read() { return this.inner.read(); }
      async write(state) { await this.inner.write(state);this.raw=structuredClone(state); }
    }
    const store=new Ledger(),storage=new ObservedMemory();
    let answer=false;
    const h=await setup(storage,{prepare:server=>{server.onCall=(f,s)=>{
      const outcome=store.attempt(s.principal,f);
      if(answer)server.answer(s,f.stream,f.p,outcome);
    };}});await ready(h);
    const calls=[7,8,9].map(n=>h.client.call(want,bytes(n),x=>x,{queue:'q'+n}));await settle();
    const before=h.server.calls.map(({frame})=>frame);
    assert.equal(before.length,3);
    h.server.close(h.server.sockets[0],1001);answer=true;await settle();await h.time.advance(50);await settle();
    const replayed=h.server.calls.slice(3).map(({frame})=>frame);
    assert.equal(replayed.length,3);
    const byArg=(x,y)=>x.arg[0]-y.arg[0];
    assert.deepEqual(replayed.map(callFields).sort(byArg),before.map(callFields).sort(byArg),'each outbox key is replayed once');
    assert.deepEqual(await Promise.all(calls),[returned(7),returned(8),returned(9)]);
    assert.equal(store.effects,3);
    assert.deepEqual([...store.byValue.entries()].sort((a,b)=>a[0]-b[0]),[[7,1],[8,1],[9,1]]);
    h.server.check();
  };
  tests.memory_storage_lock_mutual_exclusion=async()=>{
    const storage=new runtime.MemoryStorage();
    const first=await storage.lock('install',false);assert(first);
    assert.equal(await storage.lock('install',false),null);
    let acquired=false;
    const waiting=storage.lock('install',true).then(lease=>{acquired=true;return lease;});
    await settle();assert.equal(acquired,false);
    await first.release();
    const second=await waiting;assert(second);assert.equal(acquired,true);
    assert.equal(await storage.lock('install',false),null);
    await second.release();
    const third=await storage.lock('install',false);assert(third);await third.release();
  };
  tests.memory_storage_aborted_write_keeps_committed_state=async()=>{
    const storage=new runtime.MemoryStorage(),key='pending-'+'0'.repeat(32);
    const passed=initial();
    await storage.write(passed);
    passed.directory.push(key);
    assert.deepEqual(await storage.read(),initial(),'mutating the passed object after write must not commit');

    const working=await storage.read();
    working.directory.push(key);
    working.streams[key]=runtime.emptyStream();
    await storage.write(working);
    const expected={...initial(),directory:[key],streams:{[key]:runtime.emptyStream()}};
    assert.deepEqual(await storage.read(),expected);

    const abandoned=await storage.read();
    abandoned.streams[key].next=9n;
    assert.deepEqual(await storage.read(),expected,'mutating a read copy without write must not commit');

    const committed=await storage.read();
    committed.streams[key].next=1n;
    await storage.write(committed);
    committed.streams[key].next=2n;
    assert.deepEqual(await storage.read(),{...expected,streams:{[key]:{...runtime.emptyStream(),next:1n}}},
      'mutating a written object while a later write is aborted must keep the last commit');
  };
  tests.submissions_across_host_operation_never_share_receipt=async()=>{
    for (const makeStorage of [() => new runtime.MemoryStorage(), () => new Memory()]) {
      const storage = makeStorage();
      const order = [];
      const h = await setup(storage, {prepare: server => {
        server.onCall = (f, s) => {
          order.push(f.arg[0]);
          server.answer(s, f.stream, f.p, f.arg[0] === 99 ? refused('Overloaded') : returned(f.arg[0]));
        };
      }});
      await ready(h);
      const failed = h.client.call(want, bytes(99), x => x);
      assert.deepEqual(await failed, refused('Overloaded'));
      await settle();

      const a = h.client.call(want, bytes(1), x => x);
      const b = h.client.call(want, bytes(2), x => x);
      assert.equal(a.stored, b.stored, 'adjacent submissions on the same queue coalesce');

      const ack = h.client.acknowledge(failed.intent);
      const c = h.client.call(want, bytes(3), x => x);
      assert.notEqual(c.stored, b.stored, 'submission after a host operation must not share the prior receipt');
      await ack;
      assert.deepEqual(await Promise.all([a, b, c]), [returned(1), returned(2), returned(3)]);
      assert.deepEqual(order, [99, 1, 2, 3]);
      h.server.check();
      await h.client.close();
    }
    const storage = new Memory();
    const offline = await setup(storage, {prepare: server => { server.welcome = false; }});
    const commits = [];
    storage.afterWrite = state => commits.push(Object.values(state.queue).map(row => row.args[0]));
    const first = offline.client.call(want, bytes(10), x => x);
    const second = offline.client.call(want, bytes(11), x => x);
    const boundary = offline.client.acknowledge(0n);
    void boundary.catch(() => {});
    const third = offline.client.call(want, bytes(12), x => x);
    for (const answer of [first, second, third]) void answer.catch(() => {});
    assert.equal(first.stored, second.stored);
    assert.notEqual(third.stored, second.stored);
    await Promise.all([first.stored, second.stored, third.stored]);
    assert.deepEqual(commits, [[10, 11], [10, 11, 12]],
      'submissions separated by an enqueued host operation commit in separate writes');
    await offline.client.close();
  };
  tests.call_never_resolves_synchronously_inside_call=async()=>{
    const compute = {...want, identity: bytes(2), recovery: {tag: 'None'}};
    for (const makeStorage of [() => new runtime.MemoryStorage(), () => new Memory()]) {
      const storage = makeStorage();
      let inCall = false, publishedInCall = false, syncReply = false;
      const sendSnapshots = [], publishSnapshots = [];
      let client;
      const time = new Time();
      const server = new Server(codec, storage);
      const baseSocket = server.socket;
      const syncSocket = (url, protocols) => {
        const s = baseSocket(url, protocols);
        const origSend = s.send;
        s.send = data => {
          const frame = codec.decode(data);
          if (syncReply && frame.tag === 'Call') {
            for (const start of frame.values[0]) {
              if (start.tag === 'NumberedStart') {
                const [, item] = start.values;
                sendSnapshots.push({position: item.position, arg: item.arg.slice(), read: storage.read()});
              }
            }
          }
          origSend(data);
        };
        return s;
      };
      const origEmit = server.emit.bind(server);
      server.emit = (s, frame) => {
        if (syncReply && frame.tag === 'Batch') {
          const data = codec.encode(frame);
          if (!s.closed) s.onmessage?.({data: data.buffer.slice(data.byteOffset, data.byteOffset + data.byteLength)});
          for (const row of frame.values[6]) s.active.delete(row.send_id);
          for (const row of frame.values[4]) s.active.delete(streamKey(row.stream) + ':' + row.p);
          for (const row of frame.values[5]) s.active.delete('local:' + row.id);
          server.allocate(s);
          return;
        }
        origEmit(s, frame);
      };
      server.onCall = (f, s) => server.answer(s, f.stream, f.p, returned(f.arg[0]));
      server.onLocal = (f, s) => server.emit(s, {tag: 'Batch', values: [1n, {tag: 'Holder'}, 0n, [], [], [{id: f.id, outcome: returned(f.arg[0])}], [], {tag: 'None'}, {tag: 'None'}]});
      client = await runtime.Client.open({
        url: 'ws://scripted', storage, frame: codec, wants: [want, compute], kinds: ['transact', 'compute'],
        socket: syncSocket, clock: time, credential: async () => credential,
        onPublication: unit => {
          if (inCall) publishedInCall = true;
          if (syncReply && unit.tag === 'Batch' && unit.fates.length) {
            publishSnapshots.push({fates: unit.fates, read: storage.read()});
          }
        },
      });
      clients.push(client);
      await client.whenReady();
      assert.deepEqual(await client.call(want, bytes(1), x => x), returned(1));
      await settle();

      syncReply = true;
      inCall = true;
      const storedAnswer = client.call(want, bytes(42), x => x);
      const storedState = inspect(storedAnswer);
      const computeAnswer = client.call(compute, bytes(43), x => x);
      const computeState = inspect(computeAnswer);
      inCall = false;

      assert.equal(publishedInCall, false, 'call() must never publish or resolve synchronously inside call()');
      assert(storedState.includes('<pending>'), `stored call() must return pending promise, got ${storedState}`);
      assert(computeState.includes('<pending>'), `compute call() must return pending promise, got ${computeState}`);
      assert.deepEqual(await storedAnswer, returned(42));
      assert.deepEqual(await computeAnswer, returned(43));
      await settle();

      if (storage instanceof runtime.MemoryStorage) {
        assert.equal(sendSnapshots.length, 1);
        const beforeSend = await sendSnapshots[0].read;
        const [stream] = savedQueues(beforeSend);
        const [row] = Object.values(beforeSend.queue);
        assert.equal(stream.ordered.allocated, 1n, 'position allocated in storage before Send');
        assert.equal(row.intent, storedAnswer.intent, 'intent recorded before Send');
        assert.equal(row.position, 1n, 'intent position recorded before Send');
        assert.deepEqual(row.args, bytes(42), 'intent arguments recorded before Send');

        const batchPub = publishSnapshots.find(s => s.fates.some(f => f.intent === storedAnswer.intent));
        assert(batchPub, 'expected publication for stored intent');
        const atPublish = await batchPub.read;
        const [settledStream] = savedQueues(atPublish);
        const [settledRow] = Object.values(atPublish.queue);
        assert.equal(settledStream.ordered.settled, 1n, 'Fate settled in storage before publication');
        assert.deepEqual(settledRow.delivery?.outcome, returned(42), 'delivery recorded in storage before publication');

        const afterReceipt = await storage.read();
        assert.deepEqual(afterReceipt.queue, {}, 'slot cleared after receipt');
      }
      server.check();
      await client.close();
    }
  };
  tests.memory_storage_public_snapshot_isolation=async()=>{
    const storage = new runtime.MemoryStorage();
    const streamName = '0'.repeat(31) + '1';
    const orderKey = '0'.repeat(31) + '2' + '-' + '0'.repeat(16);
    const subject = bytes(1, 2, 3, 4);
    const args = bytes(10, 20);
    const outcomeBytes = bytes(30, 40);
    const streamRecord = {
      id: {t: 0n, n: 1n}, caller: {issuer: 2, subject}, next: 0n, retired: false, minter: 2n, sent: true,
      ordered: {token: 2n, epoch: 1n, genesis: false, history: {hi: 0n, lo: 0n}, branch: 0, allocated: 0n},
    };
    const storedRow = {
      queue: 2n, key: '', order: 0n, intent: 7n, caller: {issuer: 2, subject}, want, args, at: 100, position: 0n,
      delivery: {unit: 0n, index: 0, epoch: 1n, stream: streamName, outcome: {tag: 'Returned', value: outcomeBytes}},
      retained: {outcome: {tag: 'Returned', value: outcomeBytes}, deliveryVersion: 5n},
    };
    await storage.write({
      version: 8, installation: 2n, generation: 1n, caller: {issuer: 2, subject},
      directory: [streamName], streams: {[streamName]: streamRecord}, queue: {},
    });
    assert.equal(await storage.patch({installation: 2n, generation: 1n}, {[streamName]: streamRecord}, {[orderKey]: storedRow}), true);
    streamRecord.ordered.allocated = 99n;
    streamRecord.caller.subject[0] = 99;
    args[0] = 99;
    outcomeBytes[0] = 99;
    storedRow.position = 88n;

    const snap1 = await storage.read();
    assert.equal(snap1.streams[streamName].ordered.allocated, 0n, 'mutating stream passed to patch() must not leak');
    assert.deepEqual(snap1.streams[streamName].caller.subject, bytes(1, 2, 3, 4));
    assert.equal(snap1.queue[orderKey].position, 0n, 'mutating row passed to patch() must not leak');
    assert.deepEqual(snap1.queue[orderKey].args, bytes(10, 20));
    assert.deepEqual(snap1.queue[orderKey].delivery.outcome.value, bytes(30, 40));
    assert.deepEqual(snap1.queue[orderKey].retained.outcome.value, bytes(30, 40));

    const nextStream = {...snap1.streams[streamName], ordered: {...snap1.streams[streamName].ordered, settled: 0n}};
    assert.equal(await storage.patch({installation: 2n, generation: 1n}, {[streamName]: nextStream}, {[orderKey]: null}), true);
    assert.equal(snap1.streams[streamName].ordered.settled, undefined, 'later patch must not mutate earlier read() snapshot');
    assert.equal(snap1.queue[orderKey].position, 0n, 'deleting a row must not mutate earlier read() snapshot');

    const liveStorage = new runtime.MemoryStorage();
    let holdCall;
    const h = await setup(liveStorage, {prepare: server => {
      server.onCall = (f, s) => { holdCall = () => server.answer(s, f.stream, f.p, returned(f.arg[0])); };
    }});
    await ready(h);
    const pending = h.client.call(want, bytes(55), x => x);
    await settle();
    const whileInFlight = await liveStorage.read();
    const [inflightStream] = savedQueues(whileInFlight);
    const [inflightRow] = Object.values(whileInFlight.queue);
    assert.equal(inflightStream.ordered.allocated, 0n);
    assert.equal(inflightStream.ordered.settled, undefined);
    assert.equal(inflightRow.position, 0n);
    assert.equal(inflightRow.delivery, undefined);
    inflightStream.ordered.allocated = 777n;
    inflightRow.position = 777n;
    inflightRow.args[0] = 77;
    holdCall();
    assert.deepEqual(await pending, returned(55));
    await settle();
    assert.equal(inflightStream.ordered.settled, undefined, 'in-place settle must not mutate held read() stream');
    assert.equal(inflightRow.delivery, undefined, 'in-place settle must not mutate held read() row');
    assert.deepEqual((await liveStorage.read()).queue, {});
    await h.client.close();

    let patchCalls = 0, readCalls = 0;
    class SubclassedMemory extends runtime.MemoryStorage {
      async patch(scope, streams, queue) { patchCalls++; return super.patch(scope, streams, queue); }
      async read() { readCalls++; return super.read(); }
    }
    const subStorage = new SubclassedMemory();
    const h2 = await setup(subStorage, {prepare: server => {
      server.onCall = (f, s) => server.answer(s, f.stream, f.p, returned(f.arg[0]));
    }});
    await ready(h2);
    patchCalls = readCalls = 0;
    assert.deepEqual(await h2.client.call(want, bytes(66), x => x), returned(66));
    await settle();
    assert(patchCalls >= 4, `overridden MemoryStorage must use durable patch path, got ${patchCalls}`);
    assert(readCalls >= 1, `overridden MemoryStorage must use durable read path, got ${readCalls}`);
    await h2.client.close();
  };
  tests.zero_alloc_scratch_buffer_isolation=async()=>{
    const storage = new runtime.MemoryStorage();
    const time = new Time();
    const server = new Server(codec, storage);
    server.windowCalls = 32;
    const rawOutbound = [];
    const seenServerArgs = [];
    const wrappedSocket = (url, protocols) => {
      const s = server.socket(url, protocols);
      const origSend = s.send;
      s.send = data => {
        assert(data instanceof Uint8Array || data instanceof ArrayBuffer);
        const view = data instanceof Uint8Array ? data : new Uint8Array(data);
        rawOutbound.push({retained: view, snapshot: view.slice()});
        return origSend(data);
      };
      return s;
    };
    server.onCall = (f, s) => {
      const tag = f.arg[0];
      seenServerArgs.push(f.arg.slice());
      const len = tag % 3 === 0 ? 0 : tag % 3 === 1 ? 8 : 37;
      const payload = new Uint8Array(len);
      for (let k = 0; k < len; k++) payload[k] = (tag * 13 + k * 7) & 0xff;
      server.answer(s, f.stream, f.p, {tag: 'Returned', value: payload});
    };
    const client = await runtime.Client.open({
      url: 'ws://scripted', storage, wants: [want], kinds: ['transact'],
      socket: wrappedSocket, clock: time, credential: async () => credential,
    });
    clients.push(client);
    await client.whenReady();
    server.check();

    const retainedReplies = [];
    const expectedPayloads = [];
    const sharedArg = new Uint8Array(12);
    for (let round = 0; round < 3; round++) {
      const pending = [];
      for (let j = 0; j < 16; j++) {
        const id = round * 16 + j;
        sharedArg.fill(id & 0xff);
        const p = client.call(want, sharedArg, x => x);
        sharedArg.fill(0xee);
        pending.push({id, p});
      }
      const inFlight = client.pending('arguments');
      assert(inFlight.length > 0);
      for (const row of inFlight) {
        assert.equal(row.intent.byteLength, 16, 'pending() must materialize 16-byte intent');
        assert.notEqual(row.arguments[0], 0xee, 'pending() arguments must be isolated from caller mutation');
      }
      const outcomes = await Promise.all(pending.map(x => x.p));
      for (let j = 0; j < outcomes.length; j++) {
        const id = pending[j].id, outcome = outcomes[j];
        assert.equal(outcome.tag, 'Returned');
        const len = id % 3 === 0 ? 0 : id % 3 === 1 ? 8 : 37;
        const expected = new Uint8Array(len);
        for (let k = 0; k < len; k++) expected[k] = (id * 13 + k * 7) & 0xff;
        assert.deepEqual(outcome.value, expected, `reply ${id} must match expected payload`);
        retainedReplies.push(outcome.value);
        expectedPayloads.push(expected);
      }
    }
    const buffers = new Set();
    for (let i = 0; i < retainedReplies.length; i++) {
      assert.deepEqual(retainedReplies[i], expectedPayloads[i], `retained reply ${i} was mutated by later frames`);
      assert(!buffers.has(retainedReplies[i].buffer), `retained reply ${i} aliased another reply's ArrayBuffer`);
      buffers.add(retainedReplies[i].buffer);
    }
    structuredClone(retainedReplies[0], {transfer: [retainedReplies[0].buffer]});
    structuredClone(retainedReplies[1], {transfer: [retainedReplies[1].buffer]});
    retainedReplies[2][0] ^= 0xff;

    const observedFates = [];
    const unobserve = client.observe(unit => {
      if (unit.tag === 'Batch') {
        for (const fate of unit.fates) observedFates.push({fate, expected: fate.outcome.value.slice()});
      }
    });
    const phase2Replies = [];
    for (let i = 48; i < 72; i++) {
      sharedArg.fill(i & 0xff);
      const outcome = await client.call(want, sharedArg, x => x);
      sharedArg.fill(0xdd);
      assert.equal(outcome.tag, 'Returned');
      const len = i % 3 === 0 ? 0 : i % 3 === 1 ? 8 : 37;
      const expected = new Uint8Array(len);
      for (let k = 0; k < len; k++) expected[k] = (i * 13 + k * 7) & 0xff;
      assert.deepEqual(outcome.value, expected);
      phase2Replies.push({buf: outcome.value, expected});
    }
    unobserve();
    for (let i = 0; i < phase2Replies.length; i++) {
      assert.deepEqual(phase2Replies[i].buf, phase2Replies[i].expected, `phase2 reply ${i} mutated`);
      assert(!buffers.has(phase2Replies[i].buf.buffer), `phase2 reply ${i} aliased an earlier buffer`);
      buffers.add(phase2Replies[i].buf.buffer);
    }
    assert.equal(observedFates.length, 24);
    for (let i = 0; i < observedFates.length; i++) {
      assert.deepEqual(observedFates[i].fate.outcome.value, observedFates[i].expected, `observer fate ${i} mutated`);
    }
    for (let i = 3; i < retainedReplies.length; i++) {
      assert.deepEqual(retainedReplies[i], expectedPayloads[i], `earlier retained reply ${i} mutated after phase 2`);
    }
    assert(rawOutbound.length > 20, `expected >20 outbound frames, got ${rawOutbound.length}`);
    for (let i = 0; i < rawOutbound.length; i++) {
      assert.deepEqual(rawOutbound[i].retained, rawOutbound[i].snapshot, `outbound frame ${i} overwritten by scratch buffer`);
    }
    assert.equal(seenServerArgs.length, 72);
    for (let i = 0; i < 72; i++) {
      assert.deepEqual(seenServerArgs[i], new Uint8Array(12).fill(i & 0xff), `server saw mutated args for call ${i}`);
    }
    server.check();
    await client.close();
  };
  tests.browser_lock_lifetime_and_strict_commit=async()=>{
    const originalNavigator=Object.getOwnPropertyDescriptor(globalThis,'navigator');
    const originalIndexedDB=Object.getOwnPropertyDescriptor(globalThis,'indexedDB');
    const memory=new Memory(),names=[],transactions=[],created=[];
    let stored={state:new Map(),queue:new Map()};
    const db={createObjectStore(name){created.push(name);},close(){},transaction(scope,mode,options){
      assert.deepEqual(scope,['state','queue'],'the installation and its stored intents commit in one transaction');
      const pending={state:new Map(stored.state),queue:new Map(stored.queue)};
      let reads=0;
      const read=result=>{if(!reads++)queueMicrotask(()=>tx.oncomplete?.());return {result};};
      const tx={oncomplete:null,onabort:null,error:null,
        objectStore:name=>({
          getAllKeys:()=>read([...stored[name].keys()]),
          getAll:()=>read([...stored[name].values()]),
          get:key=>{
            const request={result:stored[name].get(key),onsuccess:null};
            queueMicrotask(()=>request.onsuccess?.());
            return request;
          },
          clear:()=>pending[name].clear(),
          put:(value,key)=>{pending[name].set(key,value);},
          delete:key=>{pending[name].delete(key);},
        }),
        commit:()=>{stored=pending;tx.oncomplete?.();},
        abort:()=>tx.onabort?.(),
      };
      if(mode==='readwrite'){assert.deepEqual(options,{durability:'strict'});transactions.push(tx);}
      return tx;
    }};
    Object.defineProperty(globalThis,'navigator',{configurable:true,value:{locks:{request:async(name,options,fn)=>{
      names.push(name);assert.equal(options.mode,'exclusive');
      const lease=await memory.lock(name,!options.ifAvailable);
      try{return await fn(lease?{}:null);}finally{await lease?.release();}
    }}}});
    let found=0,blocked=false,deleted=0;
    Object.defineProperty(globalThis,'indexedDB',{configurable:true,value:{open:(_name,version)=>{
      const request={result:db,error:null};
      queueMicrotask(()=>{
        if(version===undefined){request.result={version:found,close(){}};request.onsuccess?.();return;}
        assert.equal(version,3);
        let aborted=false;request.transaction={abort(){aborted=true;}};
        if(found>version){request.error={name:'VersionError'};request.onerror?.();return;}
        if(found<version){request.onupgradeneeded?.({oldVersion:found});if(!aborted)found=version;}
        if(aborted){request.error={name:'AbortError'};request.onerror?.();}else request.onsuccess?.();
      });
      return request;
    },deleteDatabase:()=>{
      const request={};
      queueMicrotask(()=>{
        if(blocked){request.onblocked?.({oldVersion:found});return;}
        deleted++;found=0;stored={state:new Map(),queue:new Map()};request.onsuccess?.();
      });
      return request;
    }}});
    try {
      const storage=new runtime.BrowserStorage();
      const a=await storage.lock('stream-1-0',false);assert(a);assert.equal(await storage.lock('stream-1-0',false),null);
      await a.release();const b=await storage.lock('stream-1-0',false);assert(b);await b.release();
      const install=await storage.lock('install',true);await install.release();
      assert.deepEqual(names,['hirsel-stream-1-0','hirsel-stream-1-0','hirsel-stream-1-0','hirsel-install']);
      let committed=false;const write=storage.write(initial()).then(()=>{committed=true;});await settle();
      assert.equal(committed,false);transactions[0].commit();await write;
      assert.deepEqual(await storage.read(),initial());
      const key='pending-'+'1'.repeat(32), record=runtime.emptyStream();
      const newRecord=storage.write({...initial(),directory:[key],streams:{[key]:record}});
      await settle();transactions[1].commit();await newRecord;
      const update=storage.patch(initial(),{[key]:{...record,retired:true}},{});
      await settle();
      assert.equal(savedStream(await storage.read()).retired,false);
      transactions[2].commit();
      assert.equal(await update,true);
      assert.equal(savedStream(await storage.read()).retired,true);
      const fenced=storage.patch({...initial(),generation:2n},{[key]:record},{});
      await settle();transactions[3].commit();assert.equal(await fenced,false);
      assert.equal(savedStream(await storage.read()).retired,true);
      const failed=storage.write(initial());await settle();transactions[4].onabort();await assert.rejects(failed,/aborted/);
      const compatible=stored.state.get('installation');
      const oldHeader=JSON.stringify({...JSON.parse(compatible),version:7});
      stored.state.set('installation',oldHeader);
      stored.queue.set('old-intent','old-bytes');
      const mismatch=error=>error instanceof runtime.StorageVersion && error.found===7 && error.current===8;
      await assert.rejects(storage.read(),mismatch);
      await assert.rejects(storage.write(initial()),mismatch);
      await assert.rejects(storage.patch(initial(),{},{}),mismatch);
      assert.equal(stored.state.get('installation'),oldHeader);
      assert.equal(stored.queue.get('old-intent'),'old-bytes');
      stored.state.set('installation',compatible);
      stored.queue.delete('old-intent');
      storage.close();
      const checkpoint=JSON.parse(stored.state.get('installation'));
      stored.state.set('installation',JSON.stringify({...checkpoint,version:7}));
      const oldRecords=structuredClone(stored), writeCount=transactions.length;
      await assert.rejects(setup(new runtime.BrowserStorage()),error=>
        error instanceof runtime.StorageVersion && error.found===7 && error.current===8);
      assert.deepEqual(stored,oldRecords);
      assert.equal(transactions.length,writeCount);
      assert(stored.state.size>0);
      const refusal=(version)=>error=>error instanceof runtime.StorageVersion&&error.code==='StorageVersion'&&
        error.found===version&&error.current===3;
      // A database of an earlier or a later version is refused before any write and kept whole.
      for(const version of [2,4]){
        found=version;
        const before=structuredClone(stored);
        await assert.rejects(new runtime.BrowserStorage().read(),refusal(version));
        await assert.rejects(new runtime.BrowserStorage().write(initial()),refusal(version));
        assert.deepEqual(stored,before);assert.equal(found,version);assert.equal(deleted,0);
      }
      found=2;blocked=true;
      await assert.rejects(runtime.eraseBrowserStorage(),/holds the client database open/);
      assert.equal(deleted,0);assert.equal(found,2);
      blocked=false;await runtime.eraseBrowserStorage();
      assert.equal(deleted,1);assert.equal(found,0);
      const returning=new runtime.BrowserStorage();
      assert.equal(await returning.read(),null,'the host\'s explicit erase opens empty');
      assert.equal(found,3);returning.close();
    }finally{
      if(originalNavigator)Object.defineProperty(globalThis,'navigator',originalNavigator);else delete globalThis.navigator;
      if(originalIndexedDB)Object.defineProperty(globalThis,'indexedDB',originalIndexedDB);else delete globalThis.indexedDB;
    }
  };
  tests.node_durable_replacement_and_leases=async()=>{
    const dir=await mkdtemp(join(tmpdir(),'hirsel-node-state-'));
    const children=[];
    const start=mode=>{
      const child=spawn(process.execPath,['--input-type=module','-e',`
        import {once} from 'node:events';
        import {NodeStorage} from ${JSON.stringify(pathToFileURL(join(runtime.dir,'node.js')).href)};
        const [dir,mode]=process.argv.slice(1);
        process.on('disconnect',()=>process.exit(0));
        const storage=new NodeStorage(dir);
        const proceed=()=>once(process,'message');
        if(mode==='crash') {
          await storage.lock('install',true);
          const state={version:8,installation:2n,generation:1n,caller:null,directory:[],streams:{},queue:{}};
          await storage.write(state);
          const stop=proceed();
          process.send('committed');
          await stop;
          process.exit(77);
        } else {
          const race=proceed();
          process.send('ready');
          await race;
          const lease=await storage.lock('install',true);
          const state=await storage.read();
          const write=proceed();
          process.send(String(state.generation));
          await write;
          await storage.write({...state,generation:state.generation+1n});
          await lease.release();
          process.disconnect();
        }
      `,dir,mode],{stdio:['ignore','ignore','inherit','ipc']});
      const done=once(child,'exit');
      const message=()=>Promise.race([
        once(child,'message').then(([value])=>value),
        done.then(([code])=>{throw new Error(`lease process exited before sending a message (${code})`);}),
      ]);
      children.push({child,done});
      return {child,done,message};
    };
    try {
      const storage=new runtime.NodeStorage(dir);
      const owner=start('crash');
      assert.equal(await owner.message(),'committed');
      assert.equal(await storage.lock('install',false),null);
      assert.deepEqual(await storage.read(),initial());
      owner.child.send('crash');
      assert.deepEqual(await owner.done,[77,null]);

      const contenders=[start('contend'),start('contend')];
      assert.deepEqual(await Promise.all(contenders.map(contender=>contender.message())),['ready','ready']);
      const acquisitions=contenders.map((contender,index)=>contender.message().then(generation=>({generation,index})));
      for(const contender of contenders)contender.child.send('race');
      const first=await Promise.race(acquisitions);
      assert.equal(first.generation,'1');
      assert.equal(await storage.lock('install',false),null);
      contenders[first.index].child.send('write');
      const second=await acquisitions[1-first.index];
      assert.equal(second.generation,'2');
      contenders[second.index].child.send('write');
      for(const contender of contenders)assert.deepEqual(await contender.done,[0,null]);
      assert.deepEqual(await storage.read(),{...initial(),generation:3n});

      const a=await storage.lock('stream-1-0',false);assert(a);
      assert.equal(await new runtime.NodeStorage(dir).lock('stream-1-0',false),null);
      await a.release();await a.lost;
      const b=await storage.lock('stream-1-0',false);assert(b);await b.release();
      await writeFile(join(dir,'state.wal'),'broken');await assert.rejects(storage.read(),runtime.CorruptState);
    }finally{
      for(const {child} of children)if(child.connected)child.disconnect();
      await Promise.allSettled(children.map(({done})=>done));
      await rm(dir,{recursive:true,force:true});
    }
  };
  Object.assign(tests,signalLaws({signals:runtime.signals,setup,ready,want,bytes,row,complete,delta,batch,queueReply,settle,returned,entries,streamKey,Memory}));
  Object.assign(tests,tapLaws({runtime,setup,ready,settle,want,bytes,returned}));
  Object.assign(tests,keptLaws({runtime,setup,ready,settle,wire:{want,batch,complete,delta,row,bytes}}));
  if(corpus)Object.assign(tests,corpusTests({tap:runtime.tap,setup,ready,settle,streamKey,codec,corpus,caller,bytes,complete,delta,row,batch,want,returned,credential}));
  let cases=0;
  try {
    for(const [name,test] of Object.entries(tests)) {
      if(only && !(Array.isArray(only)?only.includes(name):name===only))continue;
      await test();cases++;console.error(`client ${name}: PASS`);
    }
    if(!cases)throw new Error('zero client laws selected');
    return {cases};
  }finally{
    try{for(const client of clients)await client.close();}
    finally{await runtime.dispose();}
  }
}

export async function corpusLaws(codec, path, controls) {
  const corpus=JSON.parse(await readFile(path,'utf8'));
  const {unsupported}=await import('./client_corpus.mjs');
  const names=[...corpus.cases.filter(test=>!unsupported[test.name]).map(test=>'corpus_'+test.name),'corpus_malformed_peers','corpus_unknown_room_part','corpus_revision_reconnect_and_caller_scope','corpus_bookmark_reconnect','corpus_room_grant_transitions','corpus_room_playout','corpus_room_full','corpus_close_loss_before_welcome','corpus_call_routes',...tapLawNames];
  const {cases}=await laws(codec,names,undefined,undefined,undefined,corpus);
  assert.equal(cases,names.length);
  for(const [name,why] of Object.entries(unsupported))console.error(`client corpus_${name}: NOT WITNESSED (${why})`);
  const {corpusMutations}=await import('./client_mutations.mjs');
  await corpusMutations(codec,corpus,controls);
}
