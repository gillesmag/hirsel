import assert from 'node:assert/strict';

export function signalLaws({signals,setup,ready,want,bytes,row,complete,delta,batch,queueReply,settle,returned,entries,streamKey,Memory}) {
  const raw={decode:b=>b.slice()};
  const none={tag:'None'}, some=value=>({tag:'Some',value});
  const round=(advances,due=[])=>some({advances,due});
  // The Runner's progress for the fake server: each owned claim is seeded with its settled prefix in
  // a Round at the socket's last version, and each queue reply advances its queue in its Batch.
  function seeded(h) {
    const last=new Map(), emit=h.server.emit.bind(h.server);
    h.server.emit=(socket,frame)=>{ if (frame.tag==='Batch') last.set(socket,frame.values[0]); return emit(socket,frame); };
    const seed=(socket,handle,prefix)=>h.server.emit(socket,batch(last.get(socket)??0n,[],[],[],none,round([[handle,prefix]])));
    h.server.onClaim=(socket,ready)=>{
      emit(socket,ready);
      const [handle,,prefix]=ready.values[2].values;
      seed(socket,handle,prefix);
    };
    // A claim made while the client connected, before this hook, is seeded now.
    for (const socket of h.server.sockets) for (const [handle,{stream}] of socket.claims ?? []) {
      const q=h.server.prefixes.get(Buffer.from(socket.principal).toString('hex')+':'+streamKey(stream))??-1n;
      seed(socket,handle,q<0n?none:some(q));
    }
    return h;
  }
  async function board(second=false,seed=true) {
    const opened=await setup(undefined,{stubs:[{key:'main/board',args:raw}]});
    const h=seed ? seeded(opened) : opened; await ready(h);
    const scripts=[];
    const adapter=signals(h.client,{previews:{'main/board':(args,projection)=>scripts[args[0]]?.(projection)},
      onError:error=>h.diagnostics.push(String(error))});
    const subscribe=(n=1)=>{
      const changes=[];
      const committed=h.client.subscribe(want,bytes(n));
      const sub=adapter.track(committed,(handle,change)=>{
        changes.push({change, image:handle.map(0), value:handle.value()});
      });
      return {sub,changes,committed};
    };
    const left=subscribe(), right=second ? subscribe(2) : undefined;
    await settle();
    // Runner's order at one version: the content Batch whose Round advances the replied queues, with
    // `due` naming instances it leaves due, then the replies in a Batch that carries no Round.
    const emit=async(version,groups,outcomes=[],{due=[],advances=outcomes.map(o=>[o.handle,some(o.position)])}={})=>{
      const socket=h.server.sockets.at(-1), progress=advances.length||due.length;
      if (groups.length||progress) h.server.emit(socket,batch(BigInt(version),groups,[],[],none,progress ? round(advances,due) : none));
      if (outcomes.length) h.server.emit(socket,batch(BigInt(version),[],[],outcomes,none,none));
      await settle();
    };
    const done=(i,outcome=returned(8))=>queueReply(h.server.calls[i],outcome);
    await emit(1,[complete(0,[row(0,1,10)],bytes(4)),...(second ? [complete(1,[row(0,1,20)])] : [])]);
    const call=project=>{
      const n=scripts.push(project)-1;
      return h.client.call(want,bytes(n),x=>x,{queue:'q'+n});
    };
    return {...h,...left,right,emit,done,call};
  }
  const at=(sub,k=1)=>sub.get(0,bytes(k)).value?.value.value[0];
  async function holdingWrite(storage,law) {
    let release=()=>{};
    storage.beforeWrite=()=>{storage.beforeWrite=undefined;return new Promise(r=>{release=r;});};
    try { await law(()=>release()); } finally { release(); }
  }

  const bump=sub=>projection=>{
    const previous=projection.get(sub,0,bytes(1));
    if (previous) projection.put(sub,0,bytes(1),row(0,1,previous.value.value[0]+1));
  };
  const advanceOf=reply=>[[reply.handle,some(reply.position)]];

  return {
    async 'L-4a_success_before_repair'() {
      const {sub,call,emit,done}=await board();
      const result=call(bump(sub));
      await settle();
      const trace=[at(sub)];
      await emit(2,[],[done(0)],{due:[0]});
      assert.equal((await result).tag,'Returned');
      trace.push(at(sub));
      await emit(3,[complete(0,[row(0,1,11)],bytes(4))]);
      trace.push(at(sub));
      await emit(4,[delta(0,[row(0,1,15)])]);
      trace.push(at(sub));
      assert.deepEqual(trace,[11,11,11,15],'a due image keeps the success projected until its Complete includes it');
    },
    async 'L-4b_own_image_before_success'() {
      const {sub,call,emit,done}=await board();
      const result=call(bump(sub));
      await settle();
      const trace=[at(sub)], reply=done(0);
      await emit(2,[delta(0,[row(0,1,11)])],[],{advances:advanceOf(reply)});
      trace.push(at(sub));
      await emit(3,[],[reply],{advances:[]});
      assert.equal((await result).tag,'Returned');
      trace.push(at(sub));
      assert.deepEqual(trace,[11,11,11],'an image whose proof covers the intent shows it once');
    },
    async 'L-4c_peer_then_own'() {
      const {sub,call,emit,done}=await board();
      const result=call(bump(sub));
      await settle();
      const trace=[at(sub)];
      await emit(2,[delta(0,[row(0,1,20)])]);
      trace.push(at(sub));
      await emit(3,[delta(0,[row(0,1,21)])],[done(0)]);
      assert.equal((await result).tag,'Returned');
      trace.push(at(sub));
      assert.deepEqual(trace,[11,21,21],'a peer change below the intent keeps it applied over the image');
    },
    async 'L-4d_reply_only_and_no_op'() {
      const {sub,call,emit,done}=await board();
      const first=call(bump(sub)), second=call(projection=>projection.put(sub,0,bytes(2),row(0,2,30)));
      await settle();
      const trace=[[at(sub),at(sub,2)]], replies=[done(0),done(1)];
      await emit(2,[],replies.slice(0,1),{advances:[]});
      trace.push([at(sub),at(sub,2)]);
      await emit(3,[delta(0,[row(0,1,11)])],[],{advances:advanceOf(replies[0])});
      trace.push([at(sub),at(sub,2)]);
      await emit(4,[],replies.slice(1));
      assert.deepEqual((await Promise.all([first,second])).map(x=>x.tag),['Returned','Returned']);
      trace.push([at(sub),at(sub,2)]);
      assert.deepEqual(trace,[[11,30],[11,30],[11,30],[11,undefined]],
        'a reply proves nothing about the image; a success its Round covers with no change shows the image');
    },
    async 'L-4e_one_view_due'() {
      const {sub,right,call,emit,done}=await board(true);
      const result=call(projection=>{ bump(sub)(projection); bump(right.sub)(projection); });
      await settle();
      const trace=[[at(sub),at(right.sub)]];
      await emit(2,[delta(0,[row(0,1,11)])],[done(0)],{due:[1]});
      assert.equal((await result).tag,'Returned');
      trace.push([at(sub),at(right.sub)]);
      await emit(3,[complete(1,[row(0,1,21)])]);
      trace.push([at(sub),at(right.sub)]);
      await emit(4,[delta(0,[row(0,1,12)]),delta(1,[row(0,1,22)])]);
      trace.push([at(sub),at(right.sub)]);
      assert.deepEqual(trace,[[11,21],[11,21],[11,21],[12,22]],'the advance reaches only the delivered view');
    },
    async 'L-4f_positionless_success'() {
      const once={identity:bytes(2),args_fp:3n,result_fp:4n,recovery:some({tag:'Unrecovered'})};
      let local, view;
      const h=seeded(await setup(undefined,{wants:[want,once],kinds:['transact','transact'],
        stubs:[{key:'main/board',args:raw},{key:'main/once',args:raw}],prepare:server=>{server.onLocal=item=>{local=item;};}}));
      await ready(h);
      view=signals(h.client,{previews:{'main/once':(_,projection)=>bump(view)(projection)}})
        .track(h.client.subscribe(want,bytes(1)),()=>{});
      await settle();
      const socket=h.server.sockets.at(-1);
      h.server.emit(socket,batch(1n,[complete(0,[row(0,1,10)])]));await settle();
      const result=h.client.call(once,bytes(0),x=>x);await settle();
      assert.equal(at(view),11);
      h.server.emit(socket,batch(2n,[complete(0,[row(0,1,11)])]));await settle();
      h.server.emit(socket,batch(2n,[],[],[{send_id:local.id,handle:local.handle,epoch:local.epoch,position:local.id,
        result:{tag:'OnceDecided',value:returned(8)}}]));
      assert.equal((await result).tag,'Returned');await settle();
      assert.equal(at(view),11,'a success with no position is in the current image its Fate publishes over');
    },
    async 'L-4g_restored_image_withholds'() {
      const query={...want,identity:bytes(3),recovery:{tag:'None'}};
      const options={wants:[want,query],kinds:['transact','query'],stubs:[{key:'main/board',args:raw},{key:'main/q',args:raw}]};
      const decided=server=>{server.onCall=(item,socket)=>{
        server.prefixes.set(Buffer.from(socket.principal).toString('hex')+':'+streamKey(item.stream),item.p);
      };};
      const first=seeded(await setup(new Memory(),{...options,prepare:decided}));await ready(first);
      first.client.subscribe(query,bytes(1));await settle();
      first.server.emit(first.server.sockets[0],batch(1n,[complete(0,[row(0,1,10)])]));await settle();
      void first.client.call(want,bytes(0),x=>x).catch(()=>{});await settle();
      const written=new Promise(resolve=>{first.storage.onImage=resolve;});
      first.server.emit(first.server.sockets[0],batch(2n,[complete(0,[row(0,1,11)])]));
      await written;await first.client.close();await settle();
      const h=seeded(await setup(first.storage,options));await ready(h);
      let view;
      const committed=h.client.subscribe(query,bytes(1));
      view=signals(h.client,{previews:{'main/board':(_,projection)=>bump(committed)(projection)},onError:error=>{throw error;}})
        .track(committed,()=>{});
      await settle();
      assert.equal(view.current(),false);
      assert.equal(at(view),11,'a sent intent is withheld over a restored image, which may hold it already');
      h.server.emit(h.server.sockets.at(-1),batch(1n,[complete(0,[row(0,1,11)])]));await settle();
      assert.equal(at(view),11,'a Complete whose proof covers the intent shows it committed');
    },
    async 'L-4h_cold_queue_is_undecided'() {
      const {sub,call,emit,done}=await board(false,false);
      const result=call(bump(sub));
      await settle();
      const trace=[at(sub)], reply=done(0);
      await emit(2,[],[reply],{advances:[]});
      assert.equal((await result).tag,'Returned');
      trace.push(at(sub));
      await emit(3,[],[],{due:[0]});
      trace.push(at(sub));
      await emit(4,[complete(0,[row(0,1,11)],bytes(4))],[],{advances:advanceOf(reply)});
      trace.push(at(sub));
      assert.deepEqual(trace,[11,11,11,11],'an image held before a queue issued any position holds none of its decisions');
    },
    async 'L-4i_restored_sent_intent_offline'() {
      const query={...want,identity:bytes(3),recovery:{tag:'None'}};
      const options={wants:[want,query],kinds:['transact','query'],stubs:[{key:'main/board',args:raw},{key:'main/q',args:raw}]};
      const first=seeded(await setup(new Memory(),options));await ready(first);
      first.client.subscribe(query,bytes(1));await settle();
      const written=new Promise(resolve=>{first.storage.onImage=resolve;});
      first.server.emit(first.server.sockets[0],batch(1n,[complete(0,[row(0,1,10)])]));await written;
      void first.client.call(want,bytes(0),x=>x).catch(()=>{});await settle();
      assert.equal(first.server.calls.length,1);
      await first.client.close();await settle();
      const h=await setup(first.storage,{...options,prepare:server=>{server.welcome=false;}});
      assert.deepEqual(h.client.pending('arguments').map(intent=>intent.phase.tag),['Sent']);
      const committed=h.client.subscribe(query,bytes(1));
      const view=signals(h.client,{previews:{'main/board':(_,projection)=>bump(committed)(projection)},onError:error=>{throw error;}})
        .track(committed,()=>{});
      await settle();
      assert.equal(at(view),10,'a sent intent restored offline is withheld until an image proves its queue');
    },
    async 'L-4j_restored_once_sent'() {
      const once={identity:bytes(2),args_fp:3n,result_fp:4n,recovery:some({tag:'Unrecovered'})};
      const query={...want,identity:bytes(3),recovery:{tag:'None'}};
      const options={wants:[want,once,query],kinds:['transact','transact','query'],
        stubs:[{key:'main/board',args:raw},{key:'main/once',args:raw},{key:'main/q',args:raw}]};
      let sent=0;
      const first=seeded(await setup(new Memory(),{...options,prepare:server=>{server.onLocal=()=>{sent++;};}}));await ready(first);
      first.client.subscribe(query,bytes(1));await settle();
      const written=new Promise(resolve=>{first.storage.onImage=resolve;});
      first.server.emit(first.server.sockets[0],batch(1n,[complete(0,[row(0,1,10)])]));await written;
      void first.client.call(once,bytes(0),x=>x).catch(()=>{});await settle();
      assert.equal(sent,1);
      await first.client.close();await settle();
      const track=h=>{
        const committed=h.client.subscribe(query,bytes(1));
        return signals(h.client,{previews:{'main/once':(_,projection)=>bump(committed)(projection)},onError:error=>{throw error;}})
          .track(committed,()=>{});
      };
      const offline=await setup(first.storage,{...options,prepare:server=>{server.welcome=false;}});
      const parked=track(offline);await settle();
      assert.equal(at(parked),10,'a sent Once restored offline is withheld until an image proves its queue');
      await offline.client.close();await settle();
      const h=await setup(first.storage,{...options,prepare:server=>{server.onClaim=()=>{};}});await ready(h);
      const view=track(h);await settle();
      h.server.emit(h.server.sockets.at(-1),batch(2n,[complete(0,[row(0,1,11)])]));await settle();
      assert.equal(at(view),11,'a Complete before the queue is ready may hold the sent Once already');
    },
    async 'L-D3a_queue_order'() {
      const {sub,call,server,emit,done}=await board();
      const first=call(projection=>projection.put(sub,0,bytes(1),row(0,1,11)));
      const second=call(projection=>{
        const previous=projection.get(sub,0,bytes(1));
        if (previous) projection.put(sub,0,bytes(2),row(0,2,previous.value.value[0]+1));
      });
      const third=call(projection=>projection.put(sub,0,bytes(3),row(0,3,13)));
      await settle();
      assert.equal(server.calls.length,3);
      assert.deepEqual([at(sub),at(sub,2),at(sub,3)],[11,12,13]);
      await emit(2,[delta(0,[row(0,1,11)])],[done(0)]);
      await emit(3,[delta(0,[row(0,2,12)])],[done(1)]);
      await emit(4,[delta(0,[row(0,3,13)])],[done(2)]);
      assert.deepEqual((await Promise.all([first,second,third])).map(x=>x.tag),Array(3).fill('Returned'));
    },
    async preview_survives_reload() {
      const note={...want,identity:bytes(9),args_fp:5n};
      const keyed={decode:b=>({key:b[0],n:b[1]})};
      const options={wants:[want,note],kinds:['transact','transact'],
        stubs:[{key:'main/rename',args:keyed},{key:'main/note',args:keyed}]};
      async function open(storage,registered,bindings=options) {
        const h=seeded(await setup(storage,bindings));await ready(h);
        const previews={'main/rename':({key,n},projection,live)=>{
          const sub=live(h.client.subscribe(want,bytes(1))), previous=projection.get(sub,0,bytes(key));
          projection.put(sub,0,bytes(key),row(0,key,(previous ? previous.value.value[0] : 0)*2+n));
        }};
        const subs=registered.map(on=>signals(h.client,{previews:on ? previews : {}})
          .track(h.client.subscribe(want,bytes(1)),()=>{}));
        await settle();
        // Handles on one entry and arguments share one instance.
        const wires=h.server.sent.filter(frame=>frame.tag==='Subscribe').map(frame=>frame.values[0]);
        assert.deepEqual(wires,[0]);
        h.server.emit(h.server.sockets.at(-1),batch(1n,wires.map(wire=>complete(wire,[row(0,1,10)]))));
        await settle();
        return {h,subs};
      }
      const first=await open(undefined,[true]);
      for (const [entry,args] of [[want,bytes(1,1)],[want,bytes(1,3)],[note,bytes(2,7)]])
        void first.h.client.call(entry,args,x=>x).catch(()=>{});
      await settle();
      const before=[...first.subs[0].map(0).value];
      assert.deepEqual(before,[['01',row(0,1,45)]]);
      await first.h.client.close();await settle();
      const again=await open(first.h.storage,[true,false],{
        wants:[note,want],kinds:options.kinds,stubs:options.stubs.toReversed(),
      });
      assert.deepEqual(again.h.client.pending('arguments').map(({arguments:args,phase})=>[[...args],phase.tag==='Retained']),
        [[[1,1],false],[[1,3],false],[[2,7],false]]);
      assert.deepEqual([...again.subs[0].map(0).value],before,'the restored intents project as before the restart');
      assert.deepEqual([...again.subs[1].map(0).value],[['01',row(0,1,10)]],'with no preview the committed rows show');
      const [stored] = again.h.client.pending('arguments');
      assert.deepEqual(again.h.client.decodeIntent(stored), {key:'main/rename',args:{key:1,n:1}});
      assert.equal(again.h.client.decodeIntent({...stored, entry:{...stored.entry, args_fp:9n}}), undefined);
    },
    async 'L-D3b_atomic_confirmation'() {
      const {sub,changes,call,emit,done}=await board();
      const result=call(projection=>{
        projection.put(sub,0,bytes(1),row(0,1,11));
        projection.put(sub,0,bytes(2),row(0,2,30));
      });
      await settle();
      assert.deepEqual([at(sub),at(sub,2)],[11,30]);
      changes.length=0;
      await emit(2,[delta(0,[row(0,1,11),row(0,2,31)])],[done(0)]);
      assert.equal((await result).tag,'Returned');
      assert.deepEqual([at(sub),at(sub,2)],[11,31]);
      assert.equal(changes.length,1);
      assert.deepEqual(changes[0].change.rows,[{slot:0,key:'02',old:row(0,2,30),new:row(0,2,31)}]);
      assert.deepEqual(changes[0].image.value,sub.map(0).value);

      const equal=call(projection=>projection.put(sub,0,bytes(1),row(0,1,12)));
      await settle();
      const visible=sub.rows(0).value;
      changes.length=0;
      await emit(3,[delta(0,[row(0,1,12)])],[done(1)]);
      assert.equal((await equal).tag,'Returned');
      assert.equal(changes.length,0);
      assert.strictEqual(sub.rows(0).value,visible);

      if (!entries) return;
      const h=await setup(undefined,{wants:entries.want,kinds:entries.kind,stubs:entries.stub});
      await ready(h);
      const api=entries.bind(h.client), decodedChanges=[];
      const inserted={slot:'rows',key:7n,value:{tag:'Some',value:bytes(9)}};
      let decoded;
      const adapter=signals(h.client,{previews:{'main/commit':(n,projection)=>{
        assert.equal(n,8n);
        projection.put(decoded,'rows',7n,inserted);
      }},onError:error=>h.diagnostics.push(String(error))});
      decoded=adapter.track(api.subscribeDecoded.modules.main.entries.rows(3),(_,change)=>decodedChanges.push(change));
      await settle();
      const send=async frame=>{h.server.emit(h.server.sockets[0],frame);await settle();};
      await send(batch(1n,[complete(0,[])]));
      assert.deepEqual(decoded.rows('rows'),{tag:'Ready',value:[]});
      decodedChanges.length=0;
      const confirmation=api.call.modules.main.entries.commit(8n);
      await settle();
      const index=decoded.map('rows').value;
      assert.deepEqual([...index],[['0000000000000007',inserted]]);
      assert.deepEqual(decodedChanges[0].rows,[{slot:'rows',key:'0000000000000007',new:inserted}]);
      const wire={slot:0,key:bytes(0,0,2,31,0,0,0,0,0,0,0,7),value:{tag:'Some',value:bytes(1,0,0,0,9)}};
      const outcome={tag:'Returned',value:bytes(0,0,0,0,8,0,0,0,0,0,0,0)};
      const reply=queueReply(h.server.calls.at(-1),outcome);
      await send(batch(2n,[delta(0,[wire])],[],[reply]));
      assert.deepEqual(await confirmation,{tag:'Returned',value:{tag:'Ok',value:{n:8n}}});
      assert.equal(decodedChanges.length,1,'confirming an empty-slot insert must emit no second change');
      assert.strictEqual(decoded.map('rows').value,index);
      assert.deepEqual(decoded.get('rows',7n),{tag:'Ready',value:inserted});
    },
    async 'L-D3c_rebase'() {
      const {sub,changes,call,emit,done}=await board();
      const result=call(projection=>{
        const previous=projection.get(sub,0,bytes(1));
        if (previous) projection.put(sub,0,bytes(1),row(0,1,previous.value.value[0]+1));
      });
      await settle();
      assert.equal(at(sub),11);
      changes.length=0;
      await emit(2,[delta(0,[row(0,1,40)])]);
      assert.equal(at(sub),41);
      assert.equal(changes.length,1);
      assert.deepEqual(changes[0].change.rows,[{slot:0,key:'01',old:row(0,1,11),new:row(0,1,41)}]);
      await emit(3,[delta(0,[row(0,1,41)])],[done(0)]);
      assert.equal((await result).tag,'Returned');
      assert.equal(changes.length,1);
    },
    async 'L-D3d_failed_and_throwing_previews'() {
      const {sub,changes,diagnostics,call,emit,done}=await board();
      const result=call(projection=>{
        projection.delete(sub,0,bytes(1));
        assert.equal(projection.get(sub,0,bytes(1)),undefined);
        projection.value(sub,bytes(9));
      });
      await settle();
      assert.equal(at(sub),undefined);
      assert.deepEqual(sub.value().value,bytes(9));
      const throwing=call(projection=>{
        projection.put(sub,0,bytes(1),row(0,1,99));
        throw new Error('projection rejected');
      });
      await settle();
      assert.equal(at(sub),undefined);
      assert.equal(diagnostics.filter(d=>d.includes('projection rejected')).length,1);
      changes.length=0;
      const failed={tag:'Failed',value:{tag:'Raised',value:1}};
      await emit(2,[],[done(0,failed)]);
      assert.deepEqual(await result,failed);
      assert.equal(changes.length,1);
      assert.deepEqual(changes[0].image.value.get('01'),row(0,1,10));
      assert.deepEqual(changes[0].value.value,bytes(4));
      await emit(3,[],[done(1)]);
      assert.equal((await throwing).tag,'Returned');
      assert.equal(changes.length,1);
    },
    async 'L-D3f_preview_on_calling_tick'() {
      const {sub,changes,call,server,storage,emit,done}=await board();
      await holdingWrite(storage,async release=>{
        const first=call();
        await settle();
        assert.equal(server.calls.length,0,'the first call must be waiting on storage.write');
        changes.length=0;
        const second=call(projection=>projection.put(sub,0,bytes(1),row(0,1,12)));
        for (const pending of [first,second]) void pending.catch(()=>{});
        assert.equal(at(sub),12);
        assert.deepEqual(changes.map(({change})=>change.rows),[[{slot:0,key:'01',old:row(0,1,10),new:row(0,1,12)}]]);
        release();await settle();
        assert.equal(server.calls.length,2,'both calls go out once the write lands');
        await emit(2,[],[done(0)]);
        await emit(3,[delta(0,[row(0,1,12)])],[done(1)]);
        assert.deepEqual((await Promise.all([first,second])).map(x=>x.tag),['Returned','Returned']);
        assert.equal(at(sub),12);
      });
    },
    async 'L-D3h_preview_during_outcome_commit'() {
      const {sub,changes,call,server,storage,emit,done}=await board();
      const first=call(projection=>projection.put(sub,0,bytes(2),row(0,2,20)));
      await settle();
      assert.equal(server.calls.length,1);
      await holdingWrite(storage,async release=>{
        void emit(2,[delta(0,[row(0,2,20)])],[done(0)]);
        await settle();
        changes.length=0;
        const second=call(projection=>projection.put(sub,0,bytes(1),row(0,1,12)));
        for (const pending of [first,second]) void pending.catch(()=>{});
        assert.equal(at(sub),12);
        assert.deepEqual(changes.map(({change})=>change.rows),[[{slot:0,key:'01',old:row(0,1,10),new:row(0,1,12)}]]);
        release();await settle();
        assert.equal((await first).tag,'Returned');
        assert.equal(changes.length,1,'confirming the first preview must be silent');
        assert.deepEqual([at(sub),at(sub,2)],[12,20]);
        await emit(3,[delta(0,[row(0,1,12)])],[done(1)]);
        assert.equal((await second).tag,'Returned');
      });
    },
    async 'L-D3e_early_done_after_loss'() {
      const {sub,right,changes,call,server,time,emit,done}=await board(true);
      const result=call(projection=>{
        projection.put(sub,0,bytes(1),row(0,1,11));
        if (projection.get(right.sub,0,bytes(1))) projection.put(right.sub,0,bytes(1),row(0,1,21));
      });
      await settle();
      assert.deepEqual([at(sub),at(right.sub)],[11,21]);
      changes.length=0;
      server.close(server.sockets[0],1001);
      assert.deepEqual(sub.rows(0),{tag:'Pending'});
      assert.equal(sub.current(),false);
      assert.deepEqual(changes.map(({change})=>change),[{invalidated:true,replaced:false,rows:[]}]);
      await settle(); await time.advance(50);
      assert.equal(server.calls.length,2);
      assert.deepEqual(server.calls[1].frame.stream,server.calls[0].frame.stream);
      assert.equal(server.calls[1].frame.p,server.calls[0].frame.p);
      await emit(1,[],[done(1)]);
      assert.equal((await result).tag,'Returned');
      assert.deepEqual(sub.get(0,bytes(1)),{tag:'Pending'});
      assert.equal(changes.length,1);
      await emit(2,[complete(2,[row(0,1,12)],bytes(4))]);
      assert.equal(sub.current(),true);
      assert.equal(right.sub.current(),false);
      assert.equal(at(sub),12,'an image whose proof covers the recovered intent shows it committed');
      assert.deepEqual(right.sub.get(0,bytes(1)),{tag:'Pending'});
      await emit(3,[complete(3,[row(0,1,21)])]);
      assert.deepEqual([at(sub),at(right.sub)],[12,21]);
      assert.deepEqual(changes.slice(1).map(({image})=>image.value.get('01').value.value[0]),[12]);
    },
  };
}
