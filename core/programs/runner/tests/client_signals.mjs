import assert from 'node:assert/strict';

export function signalLaws({signals,setup,ready,want,bytes,row,complete,delta,batch,settle,returned,entries}) {
  // The board's calls are one entry, registered as `main/board`. Each call's argument names the
  // projection the law gave it, so every intent has its own preview body.
  const raw={decode:b=>b.slice()};
  async function board(second=false) {
    const h=await setup(undefined,{stubs:[{key:'main/board',args:raw}]}); await ready(h);
    const scripts=[];
    const adapter=signals(h.client,{previews:{'main/board':(args,projection)=>scripts[args[0]]?.(projection)},
      onError:error=>h.diagnostics.push(String(error))});
    const subscribe=()=>{
      const changes=[];
      const committed=h.client.subscribe(want,bytes(1));
      const sub=adapter.track(committed,(handle,change)=>{
        changes.push({change, image:handle.map(0), value:handle.value()});
      });
      return {sub,changes,committed};
    };
    const left=subscribe(), right=second ? subscribe() : undefined;
    await settle();
    const emit=async(version,groups,outcomes=[])=>{
      h.server.emit(h.server.sockets.at(-1),batch(BigInt(version),groups,outcomes));
      await settle();
    };
    // Answers the i-th Call the server received: each in-flight call has its own stream.
    const done=(i,outcome=returned(8))=>{const {stream,p}=h.server.calls[i].frame;return {stream,p,outcome};};
    await emit(1,[complete(0,[row(0,1,10)],bytes(4)),...(second ? [complete(1,[row(0,1,20)])] : [])]);
    // Each call names its own queue, so the calls of one law are in flight together.
    const call=project=>{
      const n=scripts.push(project)-1;
      return h.client.call(want,bytes(n),x=>x,{queue:'q'+n});
    };
    return {...h,...left,right,emit,done,call};
  }
  const at=(sub,k=1)=>sub.get(0,bytes(k)).value?.value.value[0];
  // Holds the next storage.write until released; a failing law still releases it
  // so closing the client does not wait behind the held write.
  async function holdingWrite(storage,law) {
    let release=()=>{};
    storage.beforeWrite=()=>{storage.beforeWrite=undefined;return new Promise(r=>{release=r;});};
    try { await law(()=>release()); } finally { release(); }
  }

  return {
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
      // CLIENT-SPEC §6 Q5. Two intents of the registered entry share the default queue and the
      // second doubles what the first projected, so their order shows in the value; the third
      // intent's entry has no preview. The Place answers none of them before the restart.
      const note={...want,identity:bytes(9),args_fp:5n};
      const keyed={decode:b=>({key:b[0],n:b[1]})};
      const options={wants:[want,note],kinds:['transact','transact'],
        stubs:[{key:'main/rename',args:keyed},{key:'main/note',args:keyed}]};
      async function open(storage,registered,bindings=options) {
        const h=await setup(storage,bindings);await ready(h);
        const previews={'main/rename':({key,n},projection,live)=>{
          const sub=live(h.client.subscribe(want,bytes(1))), previous=projection.get(sub,0,bytes(key));
          projection.put(sub,0,bytes(key),row(0,key,(previous ? previous.value.value[0] : 0)*2+n));
        }};
        const subs=registered.map(on=>signals(h.client,{previews:on ? previews : {}})
          .track(h.client.subscribe(want,bytes(1)),()=>{}));
        await settle();
        h.server.emit(h.server.sockets.at(-1),batch(1n,subs.map((_,wire)=>complete(wire,[row(0,1,10)]))));
        await settle();
        return {h,subs};
      }
      const first=await open(undefined,[true]);
      for (const [entry,args] of [[want,bytes(1,1)],[want,bytes(1,3)],[note,bytes(2,7)]])
        void first.h.client.call(entry,args,x=>x).catch(()=>{});
      await settle();
      const before=[...first.subs[0].map(0).value];
      // Hand-derived: 10, then 10*2+1 = 21, then 21*2+3 = 45. Key 2 has no preview.
      assert.deepEqual(before,[['01',row(0,1,45)]]);
      await first.h.client.close();await settle();
      // Changing a lookup slot must not change which full identity a restored intent names.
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
      // `main/commit` is the fixture's transact entry, so its call is a stored intent.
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
      // Ok(Reply {n: 8}): the u32 tag 0, then n as a u64.
      const outcome={tag:'Returned',value:bytes(0,0,0,0,8,0,0,0,0,0,0,0)};
      const {stream,p}=h.server.calls.at(-1).frame;
      await send(batch(2n,[delta(0,[wire])],[{stream,p,outcome}]));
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
      // An earlier call holds the queue on its durable write; the next call's
      // preview is still visible and notified before the caller's tick ends.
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
      // A Batch is persisting the earlier call's outcome when the next call starts:
      // its preview and change still arrive on the calling tick, and the batch then
      // confirms the first preview with a single change.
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
      await emit(1,[],[done(0)]);
      assert.equal((await result).tag,'Returned');
      assert.deepEqual(sub.get(0,bytes(1)),{tag:'Pending'});
      assert.equal(changes.length,1);
      await emit(2,[complete(2,[row(0,1,12)],bytes(4))]);
      assert.equal(sub.current(),true);
      assert.equal(right.sub.current(),false);
      assert.equal(at(sub),11,'the recovered preview must survive until both subscriptions are current');
      assert.deepEqual(changes[1].image.value.get('01'),row(0,1,11));
      await emit(3,[complete(3,[row(0,1,21)])]);
      assert.deepEqual([at(sub),at(right.sub)],[12,21]);
      assert.deepEqual(changes.slice(1).map(({image})=>image.value.get('01').value.value[0]),[11,12]);
    },
  };
}
