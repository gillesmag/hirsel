import assert from 'node:assert/strict';
import {getEventListeners, once} from 'node:events';
import {cp, mkdtemp, readFile, writeFile, rm} from 'node:fs/promises';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {pathToFileURL, fileURLToPath} from 'node:url';
import {stripTypeScriptTypes} from 'node:module';
import {spawn} from 'node:child_process';
import {signalLaws} from './client_signals.mjs';
import {realRecoveryLaws} from './client_recovery.mjs';
import {corpusLaws as corpusTests} from './client_corpus.mjs';
import {tapLaws, tapLawNames} from './client_tap.mjs';

const source = new URL('../../../../crates/hirsel-sdk/client/', import.meta.url);
const bytes = (...values) => Uint8Array.of(...values);
const recovered = {tag:'Some',value:{tag:'Recovered'}};
const unrecovered = {tag:'Some',value:{tag:'Unrecovered'}};
const want = {identity: bytes(1), args_fp: 1n, result_fp: 2n, recovery: recovered};
const other = {identity: bytes(2), args_fp: 3n, result_fp: 4n, recovery: recovered};
const credential = bytes(...Array(16).fill(1));
const caller = {issuer:2,subject:bytes(...Array(16).fill(7))};
const initial = () => ({version:7,installation:2n,generation:1n,caller:null,directory:[],streams:{},queue:{}});
const birth = 14000000n, retention = 5184000000n;
const streamKey = id => typeof id === 'object'
  ? id.t.toString(16).padStart(16,'0') + id.n.toString(16).padStart(16,'0') : String(id);
const savedStream = (state, position=0) => state.streams[state.directory[position]];
const returned = n => ({tag:'Returned',value:bytes(n)});
const refused = tag => ({tag:'Refused',value:{tag}});
const call = (stream,p,arg,slot=0,deadline=30000) => ({stream,p,slot,deadline_ms:deadline,arg:bytes(arg),trace:{tag:"None"}});
const equalBytes = (a, b) => a.length === b.length && a.every((x, i) => x === b[i]);
const settle = async () => { for (let i=0;i<40;i++) await new Promise(resolve => setImmediate(resolve)); };
const row = (slot, key, value) => ({slot,key:bytes(key),value:value === undefined
  ? {tag:'None'} : {tag:'Some',value:bytes(value)}});
const complete = (sub, rows, value = bytes()) => ({tag:'Complete',values:[sub,value,rows]});
const delta = (sub, rows, value, events = []) => ({tag:'Delta',values:[sub,value === undefined ? {tag:'None'} : {tag:'Some',value},rows,events]});
const batch = (version, groups, outcomes = []) => ({tag:'Batch',values:[version, {tag:'Holder'}, 0n,groups,outcomes,[]]});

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
  version=7;raw=initial();locks=new Map();waiters=new Map();beforeWrite;afterWrite;images=new Map();onImage;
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
class Server {
  sockets=[];calls=[];sent=[];errors=[];onCall;onHello;placed=true;anonymous=1;windowCalls=5;pauseCredit=false;onLocal;
  constructor(codec,storage){this.codec=codec;this.storage=storage;}
  // The credential rides the upgrade: the one `hirsel.bearer.<base64url>` entry offered beside the wire revision.
  socket=(_url,protocols=[])=>{
    const entry=protocols.find(p=>p.startsWith('hirsel.bearer.'));
    const s={token:entry===undefined?undefined:new Uint8Array(Buffer.from(entry.slice(14),'base64url')),epoch:BigInt(this.sockets.length+1),credit:this.emptyCredit(),spentCalls:0n,spentBytes:0n,
      active:new Map(),demand:{calls:0,byte_count:0n,head_bytes:0},onopen:null,onmessage:null,onclose:null,onerror:null,binaryType:'',closed:false,
      send:data=>{
        const f=this.codec.decode(data);this.sent.push(f);
        if(f.tag==='Hello') {
          if(this.welcome===false)return;
          const identity=s.token?(this.caller ?? caller):{issuer:1,subject:bytes(...Array(16).fill(++this.anonymous))};
          s.demand=f.values[1];this.allocate(s,false);
          this.emit(s,{tag:'Welcome',values:[identity,s.epoch,s.credit,262144,262144n,
            this.revision ?? bytes(3),'test',1024n,birth,retention, {hi:0n, lo:0n}, 0]});
          s.principal=identity.subject;this.onHello?.(s,f);
          if(this.placed)for(const _ of f.values[0])this.emit(s,{tag:'Placed',value:{tag:'Ready',value:0}});
        } else if(f.tag==='Window') {
          const [epoch,demand,calls,bytes]=f.values;
          assert.equal(epoch,s.epoch);
          assert(calls>=s.spentCalls && calls<=s.credit.calls);
          assert(bytes>=s.spentBytes && bytes<=s.credit.byte_count);
          s.spentCalls=calls;s.spentBytes=bytes;s.demand=demand;
          this.allocate(s);
        } else if(f.tag==='Call') {
          const [stored,local]=f.values;
          try {
            for (const item of stored) {
              const key=streamKey(item.stream)+':'+item.p;
              this.spend(s,key,40+item.arg.byteLength+(item.trace.tag==='Some'?25:0));
              this.calls.push({frame:item,socket:s});
              const pending=this.storage.raw?.streams[streamKey(item.stream)]?.pending;
              assert(pending,'a send requires a durable pending request');
              assert.equal(pending.p,item.p);assert.deepEqual(pending.args,item.arg);
              assert(pending.inflight,'commit_before_send: the send attempt must be durable');
              this.onCall?.(item,s);
            }
            for (const item of local) {
              this.spend(s,'local:'+item.id,24+item.arg.byteLength+(item.trace.tag==='Some'?25:0));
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
    let freed=false;
    for(const row of outcomes)freed=socket.active.delete(streamKey(row.stream)+':'+row.p)||freed;
    for(const row of local)freed=socket.active.delete('local:'+row.id)||freed;
    if(freed)this.allocate(socket);
  }
  answer(socket,stream,p,outcome,tag='Batch'){
    if(stream===0)stream=this.calls.findLast(row=>row.socket===socket)?.frame.stream;
    const row={stream,p,outcome};
    this.emit(socket,tag==='Batch'?batch(1n,[],[row]):{tag,values:[1n,{tag:'Holder'},0n,[row],[]]});
  }
  close(socket,code,reason){socket.closed=true;socket.onclose?.({code,reason});}
  check(){if(this.errors.length)throw this.errors[0];}
}

// The fixture implements STORE P1-P3 directly: one retained digest and reply
// per principal/stream, consecutive positions, and no effects on AH1/AH2.
class Ledger {
  streams=new Map();effects=0;byValue=new Map();
  attempt(principal,frame) {
    const {stream,p,arg}=frame,k=Buffer.from(principal).toString('hex')+':'+streamKey(stream);
    const old=this.streams.get(k);
    if(old && p<old.p)return refused('HistoryUnavailable');
    if(old && p===old.p)return Buffer.from(arg).equals(Buffer.from(old.arg))?old.outcome:refused('RequestMismatch');
    assert.equal(p,old?old.p+1n:0n);
    this.effects++;
    this.byValue.set(arg[0],(this.byValue.get(arg[0])??0)+1);
    const outcome=returned(arg[0]);this.streams.set(k,{p,arg:arg.slice(),outcome});return outcome;
  }
}

// Subscription laws read the session stream using the handle returned at subscribe.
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
  const dir=await mkdtemp(join(tmpdir(),'hirsel-client-'));
  try {
    await writeFile(join(dir,'package.json'),'{"type":"module"}');
    await cp(new URL('protocol/',source),join(dir,'protocol'),{recursive:true});
    await cp(new URL('http-subscribe.js',source),join(dir,'http-subscribe.js'));
    for(const name of ['bindings','browser','live','client-api','credit','delivery','durable-browser','event','image','inbox','kernel','lanes','memory','node','outcome','persistence','publication','publication-driver','queues','recovery-driver','room','round-trip','session','signals','snapshots','state','subscriptions','tap','testing']) {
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
    return {tap,...client,...node,...persistence,...browser,...memory,...signals,dir,dispose:()=>rm(dir,{recursive:true,force:true})};
  }catch(error){
    await rm(dir,{recursive:true,force:true});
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
  // `events` holds the outcome of each Fate the session stream published for a call no caller of
  // this client was still awaiting: one recovered from storage, or one that outlived its caller.
  // `tap` opens the Tap build, whose recorder supplies `diagnostics` and call timings. Without it
  // `diagnostics` is a plain list a law may fill from its own adapter.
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
  // Bug: the client sizes an item differently from Runner's charge (the encoded Call less its
  // 12-byte header), so it sends over its grant and earns 1008, or strands a grant that fits.
  // Oracle: RUNNER-SPEC 3.1 and frame-vectors.json. With a 2-byte argument call_streamid is
  // 54 bytes and call_local is 38, so the charges are 42 and 26.
  tests.credit_exact_item_bytes=async()=>{
    for(const [entry,charge] of [[want,42],[{...want,recovery:unrecovered},26]]){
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
  tests.unrecovered_send_once=async()=>{
    const localWant={...want,recovery:unrecovered};
    const items=[],storage=new Memory();
    const h=await setup(storage,{wants:[localWant],prepare:server=>{
      server.onLocal=(item,socket)=>{items.push(item);server.close(socket,1006);};
    }});
    await ready(h);
    const before=await storage.read();
    assert.deepEqual(await h.client.call(localWant,bytes(7),x=>x),{tag:'LocallyUnknown'});
    await h.time.advance(1000);
    assert.equal(items.length,1);
    // The stored intent is retained with its outcome. Nothing else in storage moved.
    const after=await storage.read();
    assert.deepEqual(Object.values(after.queue).map(({sent,retained,args})=>({sent,retained,args})),
      [{sent:true,retained:{outcome:{tag:'LocallyUnknown'}},args:bytes(7)}]);
    assert.deepEqual({...after,queue:{}},before);
    await h.client.close();
    const reopened=await setup(storage,{wants:[localWant],prepare:server=>{
      server.onLocal=item=>items.push(item);
    }});
    await ready(reopened);await settle();
    assert.equal(items.length,1);
    h.server.check();
  };
  tests.repeated_window_refusal_is_terminal=async()=>{
    const h=await setup();await ready(h);
    const arg=new Uint8Array(262144);
    for(let i=0;i<2;i++)
      await assert.rejects(h.client.call(want,arg,x=>x),{code:'WindowRefused',head:262184,max:262132});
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
      // A proxy delivered the original request and lost the reply. The
      // response visible to the SDK belongs to the proxy's repeat delivery.
      effects++;
      return new Response(null,{status:410,headers:{'Hirsel-Refused':`history_unavailable;key=${key}`}});
    }};
    const h=await setup(new Memory(),{http});await ready(h);
    assert.deepEqual(await h.client.callHttp(want,{path:'/.hirsel/op/put',body:'"X"'}),{tag:'LocallyUnknown'});
    await h.time.advance(1000);
    assert.equal(posts,1);assert.equal(effects,1);
  };
  tests.copied_storage_never_remints=async()=>{
    // Rows 0 and 6a need this installation as minter. A request committed
    // durably but never sent (crash after commit), reopened by its own
    // installation past half the retention, rotates to a fresh id. The same
    // bytes restored into another installation (export/restart) are touched
    // with no minter: they send the original id, and HistoryUnavailable
    // retires the stream instead of reminting (B2).
    const late=birth+retention*3n/4n;
    const lateWelcome=onCall=>server=>{
      const emit=server.emit.bind(server);
      server.emit=(s,f)=>{if(f.tag==='Welcome')f.values[8]=late;return emit(s,f);};
      server.onCall=onCall(server);
    };
    const h=await setup(new Memory(),{prepare:server=>{server.onCall=()=>{};}});await ready(h);
    h.storage.afterWrite=state=>{if(savedStream(state).pending?.inflight===false)throw new Error('crash after durable commit');};
    const x=h.client.call(want,bytes(21),x=>x);void x.catch(()=>{});await settle();
    assert.equal(h.server.calls.length,0);
    const original=savedStream(h.storage.raw).id;
    const copy=new Memory();copy.raw=structuredClone(h.storage.raw);copy.raw.installation=3n;
    h.storage.afterWrite=undefined;await h.client.close();await settle();
    const own=await setup(h.storage,{prepare:lateWelcome(server=>(f,s)=>server.answer(s,f.stream,f.p,returned(21)))});
    await ready(own);await settle();
    assert.notDeepEqual(own.server.calls[0].frame.stream,original);
    assert.equal(own.server.calls[0].frame.stream.t,late);
    await own.client.close();await settle();
    const restored=await setup(copy,{prepare:lateWelcome(server=>(f,s)=>server.answer(s,f.stream,f.p,refused('HistoryUnavailable')))});
    await ready(restored);await settle();await restored.time.advance(1000);
    assert.equal(restored.server.calls.length,1);
    assert.deepEqual(restored.server.calls[0].frame.stream,original);
    // Retiring ends that stream's call alone; the client stays Ready.
    assert.equal(restored.client.state,'Ready');assert(savedStream(restored.storage.raw).retired);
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
    assert.deepEqual(h.server.calls[0].frame,call(savedStream(h.storage.raw).id,0n,7));
    delete h.storage.raw.streams[h.storage.raw.directory[0]];
    const fresh=await setup(h.storage);await ready(fresh);
    assert.notEqual(fresh.client.generation,h.client.generation);
    assert.equal(fresh.server.calls.length,0,'lost bytes must not replay under the new principal');
    h.server.close(h.server.sockets[0],1001);await settle();await h.time.advance(50);
    assert.equal(h.client.state,'Fenced');assert.equal((await answer).tag,'LocallyUnknown');
    assert.equal(h.server.calls.length,1);h.server.check();
  };
  tests.refused_p_reused=async()=>{
    const h=await setup();await ready(h);
    let a=h.client.call(want,bytes(7),x=>x);await settle();
    h.server.answer(h.server.sockets[0],0,0n,{tag:'Refused',value:{tag:'Malformed',value:{kind:1,at:0n}}});await settle();
    assert.equal((await a).tag,'Refused');assert.equal(savedStream(h.storage.raw).next,0n,'refused_p_reused: a refusal leaves the position available');
    a=h.client.call(want,bytes(8),x=>x);await settle();
    assert.deepEqual(h.server.calls[1].frame,call(savedStream(h.storage.raw).id,0n,8));
    h.server.answer(h.server.sockets[0],0,0n,returned(8));await settle();await a;
    assert.equal(savedStream(h.storage.raw).next,1n);
    a=h.client.call(want,bytes(9),x=>x);await settle();assert.deepEqual(h.server.calls[2].frame,call(savedStream(h.storage.raw).id,1n,9));
    h.server.answer(h.server.sockets[0],0,1n,returned(9));await settle();await a;h.server.check();
  };
  tests.commit_before_send=async()=>{
    for(const cut of ['commit','send','outcome']) {
      const store=new Ledger();
      const h=await setup(undefined,{prepare:server=>{server.onCall=(f,s)=>{
        const outcome=store.attempt(s.principal,f);
        if(cut==='outcome')server.answer(s,0,0n,outcome);
      };}});await ready(h);
      if(cut==='commit')h.storage.afterWrite=state=>{if(savedStream(state).pending?.inflight===false)throw new Error('crash after durable commit');};
      if(cut==='outcome')h.storage.beforeWrite=state=>{if(savedStream(state).next===1n)throw new Error('crash before reply settlement');};
      const answer=h.client.call(want,bytes(7),x=>x);void answer.catch(()=>{});await settle();
      assert.equal(savedStream(h.storage.raw).pending.p,0n);
      assert.deepEqual(savedStream(h.storage.raw).pending.args,bytes(7));
      if(cut==='commit')assert.equal(h.server.calls.length,0);else assert.equal(h.server.calls.length,1);
      h.storage.afterWrite=undefined;h.storage.beforeWrite=undefined;await h.client.close();await settle();
      const recovered=await setup(h.storage,{wants:[other,want],kinds:['transact','transact'],prepare:server=>{server.onCall=(f,s)=>server.answer(s,0,0n,store.attempt(s.principal,f));}});
      await ready(recovered);
      assert.deepEqual(recovered.server.calls[0].frame,call(savedStream(h.storage.raw).id,0n,7,1));
      assert.equal(store.effects,1);assert.equal(savedStream(h.storage.raw).next,1n);
      assert.equal(savedStream(h.storage.raw).pending,undefined);
      assert.deepEqual(recovered.events,[returned(7)]);h.server.check();recovered.server.check();
      await recovered.client.close();
    }
    const h=await setup();await ready(h);
    h.storage.afterWrite=state=>{
      if(Object.values(state.streams).some(record=>record.pending?.inflight))
        throw new Error('crash after the grouped attempt commit');
    };
    for(const n of [7,8,9])void h.client.call(want,bytes(n),x=>x,{queue:'q'+n}).catch(()=>{});
    await settle();
    assert.equal(h.server.calls.length,0,'commit_before_send: a failed attempt write must prevent the Call');
    const saved=h.storage.raw.directory.map(key=>h.storage.raw.streams[key]);
    assert.equal(saved.length,3);
    assert(saved.every(record=>record.pending?.inflight));
    h.storage.afterWrite=undefined;
    await h.client.close();

    const store=new Ledger();
    const recovered=await setup(h.storage,{prepare:server=>{server.onCall=(f,s)=>{
      server.answer(s,f.stream,f.p,store.attempt(s.principal,f));
    };}});
    await ready(recovered);await settle();
    assert.deepEqual(recovered.server.calls.map(({frame})=>frame),
      saved.map(({id,pending})=>call(id,pending.p,pending.args[0],pending.slot)));
    assert.equal(store.effects,3);
    assert.deepEqual(recovered.events,[7,8,9].map(returned));
    recovered.server.check();
    await recovered.client.close();
  };
  // Q1 (CLIENT-SPEC §6). Bug: an intent stored with no transport is lost, applied twice or applied
  // out of its queue's order when the run is cut at a storage write or a Send and the installation
  // is reopened. Oracle: the model queues for the order, and the Ledger's stream rows for once.
  tests.queue_exactly_once_in_order=async()=>{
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
        // The Place applied this Send and its reply never arrives.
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
      // Another client opens the installation and adopts the queues.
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
    const c=await setup(h.storage);await ready(c);assert.equal(h.storage.raw.directory.length,2);
    const next=c.client.call(want,bytes(8),x=>x);await settle();
    assert.deepEqual(savedStream(h.storage.raw).pending.args,bytes(7));
    // The recovered call resends under its key; the new call goes alongside it on a third stream.
    const recoveredId=savedStream(h.storage.raw).id,newId=savedStream(h.storage.raw,2).id;
    assert.deepEqual(c.server.calls.map(x=>x.frame),[call(recoveredId,0n,7),call(newId,0n,8)]);
    c.server.answer(c.server.sockets[0],newId,0n,returned(8));c.server.answer(c.server.sockets[0],recoveredId,0n,returned(7));await settle();
    assert.deepEqual(await next,returned(8));assert.deepEqual(c.events,[returned(7)]);c.server.check();
  };
  // Calls multiplex as lanes, one store stream each, with at most two items outstanding under that fixture's grant.
  tests.calls_multiplex_within_width=async()=>{
    const compute={...want,identity:bytes(2),recovery:{tag:'None'}};
    const h=await setup(new Memory(),{tap:true,wants:[want,compute],kinds:['transact','compute'],prepare:server=>{server.windowCalls=2;}});await ready(h);
    const args=bytes(7),a=h.client.call(want,args,x=>x,{queue:'a'});args[0]=0;
    const b=h.client.call(want,bytes(8),x=>x,{queue:'b'}),c=h.client.call(want,bytes(9),x=>x,{queue:'c'});
    await settle();
    const sent=()=>h.server.calls.map(({frame:{stream,p,arg}})=>[streamKey(stream),p,arg[0]]);
    const [ka,kb]=sent().map(([k])=>k);
    assert.notEqual(ka,kb);
    assert.deepEqual(sent(),[[ka,0n,7],[kb,0n,8]],'the third call waits for a unit');
    // b's answer arrives first and reaches b alone; its unit sends c on b's stream at its next position.
    await h.time.advance(30);
    h.server.answer(h.server.sockets[0],h.server.calls[1].frame.stream,0n,returned(80));await settle();
    assert.deepEqual(await b,returned(80));
    assert.deepEqual(sent(),[[ka,0n,7],[kb,0n,8],[kb,1n,9]]);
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
          return record.next===p+1n && record.pending===undefined;
        }).length);
        await gate;
      };
      const socket=h.server.sockets[0];
      // Keep the reply Batches adjacent by suppressing automatic Credit frames.
      h.server.pauseCredit=true;
      try {
        for(const [i,{stream,p}] of calls.entries())
          h.server.emit(socket,batch(BigInt(i+1),[],[{stream,p,outcome:returned(i+7)}]));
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
      assert.deepEqual(writes,[3]);
      assert.deepEqual(fates,observe ? [1n,2n,3n] : [],'adjacent_replies_share_a_durable_completion: each Fate keeps its delivery version');
      h.server.check();await h.client.close();
    }
  };
  tests.deadline_and_cancel_end_one_call=async()=>{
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
    assert.deepEqual(h.server.calls.map(({frame})=>frame),[call(ia,0n,7,0,1500),call(ib,0n,8,0,1000),call(ic,0n,9,0,1500)]);
    // No reply has arrived. Execution is possible and the stored lane still owes an answer.
    let local;
    b.then(outcome=>{local=outcome;});
    await h.time.advance(1000);
    assert.deepEqual(local,{tag:'LocallyUnknown'});
    assert(h.storage.raw.streams[streamKey(ib)].pending);
    h.server.answer(h.server.sockets[0],ib,0n,returned(8));await settle();
    const stored=h.storage.raw.streams[streamKey(ib)];assert.equal(stored.pending,undefined);assert.equal(stored.next,1n);
    // Cancelling c ends c's caller only; its lane still learns the answer and reports it as recovered.
    stop.abort(new Error('cancelled'));
    await assert.rejects(c,/cancelled/);
    h.server.answer(h.server.sockets[0],ic,0n,returned(9));h.server.answer(h.server.sockets[0],ia,0n,returned(7));await settle();
    assert.deepEqual(await a,returned(7));assert.deepEqual(h.events,[returned(8),returned(9)]);
    const early=h.client.call(want,bytes(10),x=>x,{deadlineMs:1});await settle();
    const sent=h.server.calls.at(-1).frame;
    h.server.answer(h.server.sockets[0],sent.stream,sent.p,refused('Deadline'));await settle();
    await h.time.advance(1);
    assert.deepEqual(await early,refused('Deadline'));
    assert.equal(h.storage.raw.streams[streamKey(sent.stream)].next,sent.p);
    await h.time.advance(60000);assert.equal(h.server.calls.length,4);h.server.check();
  };
  tests.delaying_socket_keeps_reply_order_and_deadlines=async()=>{
    const {delayingSocketForTest}=await import(pathToFileURL(join(runtime.dir,'testing.js')).href);
    const time=new Time();
    let socket;
    const h=await setup(undefined,{clock:time,socket:(...args)=>socket(...args),prepare:server=>{
      socket=delayingSocketForTest({createSocket:server.socket,clock:time,sendMs:5,receiveMs:data=>{
        const frame=codec.decode(new Uint8Array(data));
        return frame.tag==='Batch' && frame.values[4][0].outcome.value[0]!==8 ? 50 : 0;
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
      h.server.emit(h.server.sockets[0],batch(BigInt(index+1),[],[{stream,p,outcome:returned(arg[0])}]));
    await settle();
    assert.deepEqual(resolved,[],'the second reply cannot overtake the held first reply');
    await time.advance(10);
    const deadline=[9,{tag:'LocallyUnknown'}];
    assert.deepEqual(resolved,[deadline],'the call deadline fires while its reply is held');
    const late=()=>h.storage.raw.streams[streamKey(sent[2].stream)];
    assert(late().pending);
    await time.advance(39);
    assert.deepEqual(resolved,[deadline]);
    await time.advance(1);
    assert.deepEqual(resolved,[deadline,[7,returned(7)],[8,returned(8)]]);
    await Promise.all(calls);
    assert.deepEqual(h.events,[returned(9)]);
    assert.equal(late().next,sent[2].p+1n);
    h.server.check();
  };
  tests.reconnect_replays_every_lane_once=async()=>{
    const h=await setup();await ready(h);
    const calls=[7,8,9].map(n=>h.client.call(want,bytes(n),x=>x,{queue:'q'+n}));await settle();
    const before=h.server.calls.map(({frame})=>frame);
    h.server.close(h.server.sockets[0],1001);await settle();await h.time.advance(50);await settle();
    const replayed=h.server.calls.slice(3);
    assert(replayed.every(({socket})=>socket===h.server.sockets[1]));
    assert.deepEqual(replayed.map(({frame})=>frame).sort((x,y)=>x.arg[0]-y.arg[0]),before,'each key once, same stream and position');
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
    assert.deepEqual(h.server.calls.at(-1).frame,call(savedStream(h.storage.raw).id,0n,7));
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
    assert.deepEqual(await pending,gone);
    assert.deepEqual(await h.client.call(want,bytes(8),x=>x),gone);
    assert.equal(h.server.calls.length,1,'the gone entry must send neither pending nor fresh calls');
    const live=h.client.call(other,bytes(9),x=>x);await settle();
    assert.equal(h.server.calls.length,2);
    const {socket,frame:{stream,p,slot,arg}}=h.server.calls[1];
    assert.equal(socket,latest);assert.equal(slot,1);assert.deepEqual(arg,bytes(9));
    h.server.answer(latest,stream,p,returned(9));
    assert.deepEqual(await live,returned(9));h.server.check();
  };
  // Close 1008 before Welcome is the place's binding refusing the Hello: its own terminal
  // state, not Incompatible, naming the missing credential when none was sent.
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
    // A compute call: a transact call is stored and waits through this state.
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
  // bug: a Place on a newer wire revision answers Close 4405 after the neutral 101, and the client
  // treats it as a network drop, backing off and reconnecting forever instead of asking for a reload.
  // oracle: RUNNER-SPEC §3 "Frames" and sdk.md "Wire revision": 4405 ends as terminal
  // `Incompatible` with code 4405, with no backoff and no reconnect until an explicit one.
  tests.wire_revision_close_is_terminal=async()=>{
    const states=[];
    const h=await setup(new Memory(),{prepare:server=>{server.welcome=false;}});
    h.client.observeState((state,code)=>states.push([state,code]));
    const refused=assert.rejects(h.client.whenReady(),{code:'Incompatible'});
    h.server.close(h.server.sockets[0],4405);
    await refused;await h.time.advance(120000);
    assert.equal(h.client.state,'Incompatible');assert.deepEqual(states.at(-1),['Incompatible',4405]);
    assert.equal(h.server.sockets.length,1,'a wire revision close never reconnects by itself');
  };
  if (http) {
    for (const name of ['http.js', 'codec.js', 'entries.js']) {
      await writeFile(join(runtime.dir, name), await readFile(new URL(name, http)));
    }
    const {bindHttp} = await import(pathToFileURL(join(runtime.dir, 'http.js')).href);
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
    // HTTP B-13: positions are opaque. A write's position joins the bookmark; a Query stream
    // sends every uncovered position as at-least, and its batch id covers what it was sent and
    // resumes the stream as Last-Event-ID. A 503 reset is the place behind the bookmark: retry.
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
    // RUNNER-SPEC §15.6: a binding that cannot decide answers 503 with no body before the
    // head. That is not a credential failure: the same bytes re-request after jittered
    // backoff, the source is not called and the subscription stays open.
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
  // A credential source answers in the order its promises are settled by the law.
  const source=()=>{
    const asks=[];const fn=()=>new Promise((resolve,reject)=>asks.push({resolve,reject}));
    return {fn,asks,give:async(i,b)=>{asks[i].resolve(b);await settle();},fail:async i=>{asks[i].reject(new Error('down'));await settle();}};
  };
  // 4401 ends a Welcomed session: images clear at once, the expired bytes are never sent
  // again, one refresh reconnects, and the pending call replays only after the same Caller's Welcome.
  tests.auth_expired_refreshes_once_and_recovers=async()=>{
    const c=source(),fresh=bytes(...Array(16).fill(2));
    const h=await setup(new Memory(),{credential:c.fn});await c.give(0,credential);await ready(h);
    const changes=[];observeSubscription(h.client,want,bytes(1),(_,change)=>changes.push(change));await settle();
    h.server.emit(h.server.sockets[0],batch(1n,[complete(0,[row(0,1,1)])]));await settle();
    const answer=h.client.call(want,bytes(7),x=>x);await settle();
    assert.deepEqual(h.server.calls[0].frame,call(savedStream(h.storage.raw).id,0n,7));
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
    assert.deepEqual(h.server.calls[1].frame,call(savedStream(h.storage.raw).id,0n,7));
    h.server.answer(h.server.sockets[1],savedStream(h.storage.raw).id,0n,returned(7));await settle();
    assert.deepEqual(await answer,returned(7));assert.equal(h.client.state,'Ready');h.server.check();
  };
  // An offline client whose ticket lapsed sees the expiry as 1008 before Welcome and recovers the same way.
  tests.offline_expiry_seen_as_1008_recovers=async()=>{
    const c=source(),fresh=bytes(...Array(16).fill(2));
    const h=await setup(new Memory(),{credential:c.fn});await c.give(0,credential);await ready(h);
    const answer=h.client.call(want,bytes(7),x=>x);await settle();
    h.server.close(h.server.sockets[0],1001);await settle();
    h.server.onHello=s=>{if(equalBytes(s.token,credential))h.server.close(s,1008);};
    await h.time.advance(50);await c.give(1,credential);
    assert.equal(h.client.state,'CredentialNeeded');assert.equal(h.server.calls.length,1);
    await c.give(2,fresh);await settle();
    assert.deepEqual(h.server.calls[1].frame,call(savedStream(h.storage.raw).id,0n,7));
    h.server.answer(h.server.sockets.at(-1),savedStream(h.storage.raw).id,0n,returned(7));await settle();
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
  // One refresh per recovery attempt: an error, the refused bytes again, or a second refusal is Unbound.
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
  // bug: a binding the place revoked (Close 4402) is treated as an expired credential, so the
  // client asks the credential source and binds the revoked Caller again instead of reporting it.
  // oracle: docs/spec/sdk.md "Binding revoked": the state is `BindingRevoked`, images clear,
  // outstanding calls reject with that code, and the source is asked only by an explicit reconnect.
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
  // WS and HTTP refusals share one refresh in flight; a refresh that settles after close is discarded.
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
    const welcome={tag:'Welcome',values:[caller,2n,{calls:0n,byte_count:0n,share_calls:0,share_bytes:0n},262144,262144n,bytes(3),'test',1024n,birth,retention, {hi:0n, lo:0n}, 0]};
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
    assert.equal(savedStream(h.storage.raw).pending.p,p);
    h.server.answer(h.server.sockets[2],id,p,returned(3));
    assert.deepEqual(await ws,returned(3));
  };
  // The scripted Welcome serves n_place 1024; bindings generated for another value name both.
  tests.n_place_mismatch_names_both=async()=>{
    const h=await setup(new Memory(),{tap:true,identity:{digest:bytes(3),target:'test',n_place:2048n}});await ready(h);
    const named=h.diagnostics.filter(d=>d.startsWith('launch identity mismatch'));
    assert.equal(named.length,1);assert(named[0].includes('2048')&&named[0].includes('1024'),named[0]);
  };
  tests.history_unavailable_retires=async()=>{
    const h=await setup();await ready(h);
    let a=h.client.call(want,bytes(7),x=>x);await settle();h.server.answer(h.server.sockets[0],0,0n,returned(7));await settle();await a;
    h.server.answer(h.server.sockets[0],0,0n,refused('HistoryUnavailable'));await settle();
    assert.equal(h.client.state,'Ready');assert.equal(savedStream(h.storage.raw).retired,false);
    a=h.client.call(want,bytes(8),x=>x);await settle();
    h.server.close(h.server.sockets[0],1001);await settle();await h.time.advance(50);
    h.server.answer(h.server.sockets[1],0,1n,refused('HistoryUnavailable'),'Reset');await settle();
    assert.equal(h.client.state,'Ready');assert(savedStream(h.storage.raw).retired,'history_unavailable_retires: a used position cannot be reassigned');assert.deepEqual(await a,{tag:'LocallyUnknown'});
    // The retired stream's lane is gone; the next call starts a fresh stream at position 0.
    const c=h.client.call(want,bytes(9),x=>x);await settle();
    assert.deepEqual(h.server.calls[3].frame,call(savedStream(h.storage.raw,1).id,0n,9));
    h.server.answer(h.server.sockets[1],0,0n,returned(9));assert.deepEqual(await c,returned(9));
    const b=await setup(h.storage);await ready(b);assert.notEqual(h.storage.raw.directory[0],h.storage.raw.directory[1]);assert.equal(b.server.calls.length,0);
    assert.equal(h.server.calls.length,4);h.server.check();
  };
  tests.request_mismatch_fences=async()=>{
    const store=new Ledger(),storage=new Memory();
    const configure=server=>{server.onCall=(f,s)=>server.answer(s,0,0n,store.attempt(s.principal,f));};
    const h=await setup(storage,{prepare:configure});await ready(h);
    const a=h.client.call(want,bytes(7),x=>x);await settle();await a;
    // Deliberately violate lease exclusivity and restore a stale local stream
    // record to exercise AH1 against the first writer's real committed digest.
    const locked=storage.lock.bind(storage);
    storage.lock=async(name,wait)=>name.startsWith('stream-')?{lost:new Promise(()=>{}),release:async()=>{}}:locked(name,wait);
    savedStream(storage.raw).next=0n;
    const b=await setup(storage,{prepare:configure});await ready(b);assert.equal(storage.raw.directory.length,1);
    const rejected=b.client.call(want,bytes(8),x=>x);await settle();
    await b.time.advance(100);assert.equal(b.server.calls.length,1,'mismatched bytes must never be resent');
    assert.equal(b.client.state,'Fenced');
    assert.deepEqual(await rejected,refused('RequestMismatch'));assert.equal(store.effects,1);assert.notEqual(storage.raw.generation,h.client.generation);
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
    assert.notDeepEqual(savedStream(h.storage.raw,1).caller,original);
    assert.equal(h.server.calls.length,1);
    const fresh=h.client.call(want,bytes(8),x=>x);await settle();
    assert.deepEqual(h.server.calls[1].frame,call(savedStream(h.storage.raw,1).id,0n,8));
    h.server.answer(h.server.sockets[1],0,0n,returned(8));await settle();
    assert.deepEqual(await fresh,returned(8));h.server.check();
  };
  // Q2 (CLIENT-SPEC §6). Bug: a session bound to another Caller on a shared device sends or lists
  // the stored intents of the Caller before it. Oracle: the rule, so the frames the scripted server
  // received and the reads of the second session are empty, and the stored records are untouched.
  tests.other_caller_sees_nothing=async()=>{
    const h=await setup();await ready(h);
    for(const n of [7,8])void h.client.call(want,bytes(n),x=>x).catch(()=>{});
    await settle();
    assert.deepEqual(h.server.calls.map(({frame})=>frame.arg[0]),[7]);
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
    assert.deepEqual(h.server.calls[1].frame,call(savedStream(h.storage.raw).id,0n,7));
    assert.deepEqual(h.server.sent.filter(f=>f.tag!=='Window').slice(-2),[{tag:'Call',values:[[call(savedStream(h.storage.raw).id,0n,7)],[]]},{tag:'Subscribe',values:[1,0,bytes(1),{tag:'None'}, {tag:'None'}, {tag:'None'}]}]);
    h.server.answer(h.server.sockets[1],0,0n,refused('Deadline'));await settle();await h.time.advance(100);
    assert.deepEqual(h.server.calls[2].frame,call(savedStream(h.storage.raw).id,0n,7));
    h.server.answer(h.server.sockets[1],0,0n,returned(7));await settle();await a;h.server.check();
  };
  tests.uncertain_refusal_retires=async()=>{
    const h=await setup();await ready(h);const a=h.client.call(want,bytes(7),x=>x);await settle();
    h.server.close(h.server.sockets[0],1001);await settle();await h.time.advance(50);
    h.server.answer(h.server.sockets[1],0,0n,refused('NoEntry'));await settle();
    assert.deepEqual(await a,{tag:'LocallyUnknown'});assert.equal(h.client.state,'Ready');assert(savedStream(h.storage.raw).retired);
    assert.equal(savedStream(h.storage.raw).next,0n);assert.deepEqual(savedStream(h.storage.raw).pending.args,bytes(7));
  };
  tests.batch_complete=async()=>{
    const h=await setup();await ready(h);const caches=[];
    observeSubscription(h.client,want,bytes(1),(sub,change)=>{if(!change.invalidated)caches.push(sub.rows(0).value);});await settle();
    const a=h.client.call(want,bytes(7),x=>x);await settle();
    h.server.emit(h.server.sockets[0],batch(1n,[complete(0,[{slot:0,key:bytes(1),value:{tag:'Some',value:bytes(2)}}])],[{stream:savedStream(h.storage.raw).id,p:0n,outcome:returned(7)}]));await settle();await a;
    assert.equal(caches[0][0].value.value[0],2);
    h.server.emit(h.server.sockets[0],{tag:'Reset',values:[2n, {tag:'Holder'}, 0n,[],[]]});await settle();assert.equal(caches.length,1);
    h.server.emit(h.server.sockets[0],batch(2n,[delta(0,[{slot:0,key:bytes(1),value:{tag:'None'}}])]));await settle();assert.equal(caches.length,1);
    h.server.emit(h.server.sockets[0],batch(2n,[complete(1,[])]));await settle();assert.deepEqual(caches,[caches[0],[]]);
    const before=caches.length;
    h.server.emit(h.server.sockets[0],{tag:'Reset',values:[3n, {tag:'Holder'}, 0n,[],[]]});await settle();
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

    h.server.emit(socket,{tag:'Reset',values:[3n, {tag:'Holder'}, 0n,[],[]]}); await settle();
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
  // Bug: a client that keys a Batch's groups by sub keeps one of them, or lays the Delta
  // over the Complete's image, and keeps showing a row the replacement dropped.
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
  // Q4 (CLIENT-SPEC §6 "Image snapshot"): a stored image comes back at subscribe as one replacement
  // with no Fate, held and not current; the first Complete replaces it whole, and a Welcome naming
  // another Caller deletes every snapshot. Catches a restored image reported current, rows of the
  // stored image that outlive the first Complete, and snapshots that outlive a Caller change.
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
    await emit(first,{tag:'Reset',values:[2n, {tag:'Holder'}, 0n,[],[]]});
    expectCleared(2);
    await emit(first,batch(2n,[complete(0,[secret],bytes(90))]));
    expectCleared(2);
    await emit(first,batch(3n,[complete(2,[fresh],bytes(17))]));
    assert.deepEqual(events[4].change,{replaced:true,value:{new:bytes(17)},rows:[{slot:0,key:'02',new:fresh}]});
    assert.deepEqual(events[4].view[1],bothPending[1]);

    // A staged group waits for a durable outcome while the old socket closes.
    const result=h.client.call(want,bytes(5),v=>v);
    await settle();
    const stream=savedStream(h.storage.raw).id;
    let release;
    h.storage.beforeWrite=state=>{
      const record=state.streams[streamKey(stream)];
      if(record.next===1n && record.pending===undefined)return new Promise(resolve=>{release=resolve;});
    };
    try {
      await emit(first,batch(4n,[complete(3,[secret],bytes(91))],[{stream,p:0n,outcome:returned(5)}]));
      assert.equal(typeof release,'function','reply settlement must be in progress when the socket closes');
      const late=first.onmessage;
      h.server.close(first,1001);
      expectCleared(5,[left]);
      late({data:codec.encode(batch(5n,[complete(2,[secret],bytes(90))]))});
    } finally {
      h.storage.beforeWrite=undefined;
      release?.();
    }
    assert.deepEqual(await result,returned(5));
    await settle();await h.time.advance(50);
    expectCleared(5,[left]);

    const second=h.server.sockets[1];
    await emit(second,batch(1n,[complete(4,[]),complete(5,[fresh],bytes(17))]));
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
    assert.equal(savedStream(current.storage.raw).pending.p,0n);
    assert.match(current.diagnostics.at(-1),/Stored reply/);
  };
  tests.subscription_end_after_reset=async()=>{
    const h=await setup();await ready(h);
    const reasons=[];
    const subscription=observeSubscription(h.client,want,bytes(1),()=>assert.fail('unexpected row delivery'),reason=>reasons.push(reason));
    await settle();
    const socket=h.server.sockets[0];
    h.server.emit(socket,{tag:'Reset',values:[2n, {tag:'Holder'}, 0n,[],[]]});await settle();
    assert.deepEqual(reasons,[],'Reset only resubscribes');
    assert.deepEqual(h.server.sent.at(-1),{tag:'Subscribe',values:[1,0,bytes(1),{tag:'None'}, {tag:'None'}, {tag:'None'}]});
    const reason={tag:'Refused',value:{tag:'Budget',value:{requested:9007199254740993n,available:4n}}};
    h.server.emit(socket,{tag:'Ended',values:[1,reason]});await settle();
    assert.deepEqual(reasons,[reason],'Ended delivers the decoded refusal');
    assert.deepEqual(subscription.value(),{tag:'Ended'});
    h.server.emit(socket,{tag:'Ended',values:[1,reason]});
    h.server.emit(socket,{tag:'Reset',values:[3n, {tag:'Holder'}, 0n,[],[]]});await settle();
    subscription.unsubscribe();await settle();
    assert.deepEqual(reasons,[reason]);
    assert.deepEqual(h.server.sent.filter(f=>f.tag==='Subscribe').map(f=>f.values[0]),[0,1]);
    assert.equal(h.server.sent.some(f=>f.tag==='Unsubscribe'),false);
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
    assert.deepEqual(h.server.calls[0].frame,call(savedStream(h.storage.raw).id,0n,7));
    assert.deepEqual(savedStream(h.storage.raw).pending.want,want);
    h.server.answer(h.server.sockets[0],0,0n,{tag:'Failed',value:{tag:'Raised',value:1}});await settle();
    assert.deepEqual(await a,{tag:'Failed',value:{tag:'Raised',value:1}});assert.equal(savedStream(h.storage.raw).next,1n);
  };
  // Q3 (CLIENT-SPEC §6). Bug: work that ended in a failure is gone after a restart, or a retained
  // intent stops counting against the bounds. Oracle: the submitted bytes and the scripted outcome.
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
        // A deadline ends an intent only while it waits, so that case has no transport.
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
      h.server.answer(h.server.sockets[0],0,0n,outcome);await settle();
      assert.equal(savedStream(h.storage.raw).next,0n);
      await h.time.advance(1000);
      assert.equal(h.server.calls.length,n+1);assert.deepEqual(h.server.calls.at(-1).frame,call(savedStream(h.storage.raw).id,0n,7));
      assert(!savedStream(h.storage.raw).pending.untouched);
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
    assert.deepEqual(replayed.sort(byArg),before.sort(byArg),'each outbox key is replayed once');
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
      };
      if(mode==='readwrite'){assert.deepEqual(options,{durability:'strict'});transactions.push(tx);}
      return tx;
    }};
    Object.defineProperty(globalThis,'navigator',{configurable:true,value:{locks:{request:async(name,options,fn)=>{
      names.push(name);assert.equal(options.mode,'exclusive');
      const lease=await memory.lock(name,!options.ifAvailable);
      try{return await fn(lease?{}:null);}finally{await lease?.release();}
    }}}});
    // `found` is the version of the database on disk: 0 for none. `blocked` keeps another tab's
    // connection open, so a deletion waits on it.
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
      storage.close();
      // Bug: a database of an earlier client version was refused as it stands, so every open of a
      // returning browser failed until its site data was cleared by hand. The client deletes it, its
      // pending intents with it, opens empty as on a first visit and reports the version it
      // discarded (sdk.md "Storage records").
      assert(stored.state.size>0);
      found=2;
      const returning=new runtime.BrowserStorage();
      assert.equal(await returning.read(),null,'the earlier version\'s records are gone');
      assert.equal(returning.discarded,2);assert.equal(deleted,1);assert.equal(found,3);
      returning.close();
      const reported=new Memory();reported.discarded=2;
      assert.equal((await setup(reported)).client.discardedStorage,2,'the open result reports the discarded version');
      // Another tab holds the earlier database open, so it cannot be deleted: the open rejects with
      // the typed refusal, never a bare Error.
      const refusal=(version)=>error=>error instanceof runtime.StorageVersion&&error.code==='StorageVersion'&&
        error.found===version&&error.current===3;
      found=2;blocked=true;
      await assert.rejects(new runtime.BrowserStorage().read(),refusal(2));
      // A later version belongs to a newer client: it is kept and refused.
      found=4;blocked=false;
      await assert.rejects(new runtime.BrowserStorage().read(),refusal(4));
      assert.equal(deleted,1);assert.equal(found,4);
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
          const state={version:7,installation:2n,generation:1n,caller:null,directory:[],streams:{},queue:{}};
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
  Object.assign(tests,signalLaws({signals:runtime.signals,setup,ready,want,bytes,row,complete,delta,batch,settle,returned,entries}));
  Object.assign(tests,tapLaws({runtime,setup,ready,settle,want,bytes,returned}));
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

// The corpus laws on the unchanged client, then each named control, which must fail at its
// named assertion.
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
