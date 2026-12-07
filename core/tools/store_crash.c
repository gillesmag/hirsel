/* Compiled store crash tests. Durable state belongs to the existing Rust W2
 * FileSystem; this shim adapts the published provider ABI and runs three phases. */
#include "hirsel_core_rt_host.h"
#include "hirsel_core_rt_tasks.h"
#include "hirsel_core_rt_sites.h"
#include <errno.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>

extern void *store_crash_new(uint64_t);
extern void store_crash_damage_seed(void *,uint64_t);
extern uint64_t store_crash_manifest_inode(void *, uint8_t);
extern void store_crash_phase(void *, uint64_t);
extern HirselCoreHostOutcome store_crash_op(void *, uint8_t, uint8_t, uint64_t,
    const uint8_t *, size_t, uint8_t *, size_t, size_t);
extern uint64_t store_crash_events(void *);
extern uint8_t store_crash_acked(void *);
extern uint64_t store_crash_floor(void *);
extern void store_crash_sync_failure(void *, uint8_t);
extern uint64_t store_crash_failed_syncs(void *);
extern void store_crash_free(void *);
extern void store_crash_orphan_end(void *);
extern uint8_t store_crash_crashed(void *);
extern void store_crash_checkpoint_reopen(void *);
extern void store_crash_expect_read_only(void *);
extern void store_crash_journal_fork(void *, uint8_t);
extern void store_crash_armed_io(void *, uint64_t *);
extern void store_crash_window(void *);
extern uint8_t store_crash_syncs(void *, uint8_t, uint64_t);
extern void store_crash_late_write(void *, uint8_t, uint8_t, uint64_t, uint64_t, uint64_t);
extern uint64_t store_crash_late_points(const void *);
extern uint8_t store_crash_late_polls(const void *);
extern uint8_t store_crash_eio(void *, const char *, size_t);
extern uint8_t store_crash_eio_reached(const void *);
extern uint8_t store_crash_intercepted(const void *);
extern uint8_t store_crash_load_snapshot(void *, const char *, size_t);

static struct {
    uint64_t phase, issued;
    int enabled, issuing;
} window;
extern uint8_t hirsel_core_test_run_scripted(const HirselCoreProcessConfig *, HirselCoreEntry, uint64_t);
_Static_assert(sizeof(HirselCoreHostOutcome)==32, "provider outcome ABI");

/* Borrow the owner's live Task handle from root spawn until root join returns.
 * All callbacks and task execution are serialized on this fixture's one worker.
 * Cancellation targets runtime-owned tasks, never host process IDs. */
static struct {
    uint64_t phase, target, events;
    int enabled, fired;
    HirselCoreContext *root;
    HirselCoreTask *owner;
    HirselCoreEntry entry;
} cancellation;
static void cancel_wait(HirselCoreContext *ctx) {
    if(!cancellation.enabled || cancellation.phase!=1 || ctx==cancellation.root || !cancellation.owner) return;
    uint64_t at=cancellation.events++;
    if(!cancellation.fired && at==cancellation.target) {
        cancellation.fired=1;
        hirsel_core_cancel(ctx,cancellation.owner);
    }
}
/* journal-worker-cancel: every Sync and SyncDir parks after issue and readies
 * itself. Each issue while the write phase's journal worker lives is one cut;
 * that cut cancels the worker alone, so a sync it issued is in flight and the
 * store's head survives to see the worker end. Resume answers the outcome
 * computed at issue. This memory-resident journal fixture opens one Log Unit
 * in the write phase. Its handle stays owned by the Db until join. */
static struct {
    int enabled, fired;
    uint64_t phase, target, issued, token[64];
    HirselCoreTask *worker;
    HirselCoreHostOutcome out[64];
} parked;
extern HirselCoreSpawn __real_hirsel_core_spawn(HirselCoreContext*,uint64_t,uint64_t,void*,HirselCoreTaskBody,HirselCoreTaskLayout,uint64_t);
HirselCoreSpawn __wrap_hirsel_core_spawn(HirselCoreContext *ctx,uint64_t tasks,uint64_t bytes,void *input,HirselCoreTaskBody body,HirselCoreTaskLayout layout,uint64_t site) {
    HirselCoreSpawn result=__real_hirsel_core_spawn(ctx,tasks,bytes,input,body,layout,site);
    if(cancellation.enabled && cancellation.phase==1 && ctx==cancellation.root && !cancellation.owner) cancellation.owner=result.task;
    return result;
}
typedef struct { HirselCoreTask *task; uint64_t requested, available; uint8_t status; } SpawnUnit;
typedef struct SpawnEntry SpawnEntry;
extern SpawnUnit __real_hirsel_core_spawn_unit(HirselCoreContext*,uint64_t,uint64_t,void*,const SpawnEntry*,uint64_t);
SpawnUnit __wrap_hirsel_core_spawn_unit(HirselCoreContext *ctx,uint64_t tasks,uint64_t bytes,void *input,const SpawnEntry *entry,uint64_t site) {
    SpawnUnit result=__real_hirsel_core_spawn_unit(ctx,tasks,bytes,input,entry,site);
    if(parked.enabled && parked.phase==1 && result.task) {
        if(parked.worker) abort();
        parked.worker=result.task;
    }
    return result;
}
extern HirselCoreHostOutcome __real_hirsel_core_host_op(HirselCoreContext*,uint8_t,uint64_t,HirselCoreBuffer*,uint8_t,uint64_t);
HirselCoreHostOutcome __wrap_hirsel_core_host_op(HirselCoreContext *ctx,uint8_t op,uint64_t handle,HirselCoreBuffer *data,uint8_t mode,uint64_t site) {
    /* Clock/random and witness output are not cancellable waits. */
    if(op!=10 && op!=11 && op!=12 && op!=13 && op!=18) cancel_wait(ctx);
    return __real_hirsel_core_host_op(ctx,op,handle,data,mode,site);
}
extern HirselCoreHostOutcome __real_hirsel_core_host_rename(HirselCoreContext*,uint64_t,HirselCoreBuffer*,HirselCoreBuffer*,uint64_t);
HirselCoreHostOutcome __wrap_hirsel_core_host_rename(HirselCoreContext *ctx,uint64_t handle,HirselCoreBuffer *from,HirselCoreBuffer *to,uint64_t site) {
    cancel_wait(ctx); return __real_hirsel_core_host_rename(ctx,handle,from,to,site);
}
extern HirselCoreHostOutcome __real_hirsel_core_host_at(HirselCoreContext*,uint8_t,uint64_t,uint64_t,HirselCoreBuffer*,uint64_t);
HirselCoreHostOutcome __wrap_hirsel_core_host_at(HirselCoreContext *ctx,uint8_t op,uint64_t handle,uint64_t at,HirselCoreBuffer *data,uint64_t site) {
    cancel_wait(ctx);
    return __real_hirsel_core_host_at(ctx,op,handle,at,data,site);
}
extern HirselCoreStatOutcome __real_hirsel_core_host_stat(HirselCoreContext*,uint8_t,uint64_t,HirselCoreBuffer*,uint8_t,uint64_t);
HirselCoreStatOutcome __wrap_hirsel_core_host_stat(HirselCoreContext *ctx,uint8_t op,uint64_t handle,HirselCoreBuffer *data,uint8_t mode,uint64_t site) {
    cancel_wait(ctx);
    return __real_hirsel_core_host_stat(ctx,op,handle,data,mode,site);
}
extern HirselCoreTransfer __real_hirsel_core_send(HirselCoreContext*,HirselCoreChannel*,void*,uint64_t);
HirselCoreTransfer __wrap_hirsel_core_send(HirselCoreContext *ctx,HirselCoreChannel *channel,void *value,uint64_t site) {
    cancel_wait(ctx);
    return __real_hirsel_core_send(ctx,channel,value,site);
}
typedef struct { uint8_t outcome,status; } ConnSend;
extern ConnSend __real_hirsel_core_conn_send(HirselCoreContext*,void*,void*,uint64_t,bool);
ConnSend __wrap_hirsel_core_conn_send(HirselCoreContext *ctx,void *client,void *value,uint64_t site,bool wait) {
    ConnSend sent=__real_hirsel_core_conn_send(ctx,client,value,site,wait);
    if(window.enabled && window.phase==1 && ctx==cancellation.root && window.issuing) {
        window.issuing=0;
        if(!sent.status && !sent.outcome) window.issued++;
    }
    return sent;
}
extern HirselCoreTransfer __real_hirsel_core_receive(HirselCoreContext*,HirselCoreChannel*,void*,uint64_t);
HirselCoreTransfer __wrap_hirsel_core_receive(HirselCoreContext *ctx,HirselCoreChannel *channel,void *value,uint64_t site) {
    cancel_wait(ctx); return __real_hirsel_core_receive(ctx,channel,value,site);
}
extern HirselCoreJoin __real_hirsel_core_join(HirselCoreContext*,HirselCoreTask*,void*,uint64_t);
HirselCoreJoin __wrap_hirsel_core_join(HirselCoreContext *ctx,HirselCoreTask *task,void *result,uint64_t site) {
    cancel_wait(ctx);
    if(parked.worker==task) parked.worker=NULL;
    return __real_hirsel_core_join(ctx,task,result,site);
}
static uint8_t cancellation_entry(HirselCoreContext *ctx,const HirselCoreProcessConfig *config,HirselCoreMainResult *result) {
    cancellation.root=ctx;
    return cancellation.entry(ctx,config,result);
}

static uint64_t schedule_hash;
static void schedule_event(void *state,HirselCoreEvent event) {
    (void)state;
    uint64_t words[4]={event.kind,event.task,event.object,event.value};
    for(unsigned i=0;i<4;i++) schedule_hash=(schedule_hash^words[i])*1099511628211u;
}
/* journal-ack (L24 (iv)(a)): each Sync answers Until(now) twice, so it stays
 * parked across exactly one scheduler turn of the other tasks. Counted in
 * turns, not time: an expired Until re-runs wait at the next turn. */
static struct { int enabled, schedule_probe, child_probe; uint64_t token[64], calls[64]; } hold;
/* follower-restart (BL9 (iii)): the read phase's new owner is held at step 8's
 * Direct create of its segment until the follower main writes RELEASE; the
 * main's WAIT is held until the owner has reached that create. */
static struct { int enabled, reached, released, early; } gate;
/* follower-cut (BL7 part 1, 2249 M1): the write main's WAIT is held until the
 * reader's "BL7" open; that open until the cut's Direct open of a segment; the
 * creator's try_lock of it until the reader's first shared fence take; and
 * that take, issued, until RELEASE. A refused creator try_lock is the bug. */
static struct { int enabled, armed, created, fenced, released, early; uint64_t segment, token; HirselCoreHostOutcome out; } bl7;
static int segment_path(const uint8_t *path,size_t len) {
    if(len<3 || memcmp(path,"j-",2)) return 0;
    for(size_t i=2;i<len;i++) if(path[i]<'0' || path[i]>'9') return 0;
    return 1;
}
static HirselCoreWait ready(void *state,HirselCoreHostRequest *request,uint64_t token) {
    /* SleepUntil and SleepUntilWall (the runner's deadline and trigger timers) wait on
     * host time and never reach the W2 filesystem; their deadlines are far, so a timer
     * ends only by being dropped. A late-write case's new owner is the
     * exception: its sleeps end at once, so its lock polls advance the late
     * schedule past the write's completion. */
    if(request->operation==15 || request->operation==77)
        return store_crash_late_polls(state) ? (HirselCoreWait){0} : (HirselCoreWait){1,UINT64_MAX};
    if(bl7.enabled) {
        struct timespec now; clock_gettime(CLOCK_MONOTONIC,&now);
        const HirselCoreWait turn={1,(uint64_t)now.tv_sec*1000000000u+(uint64_t)now.tv_nsec};
        if(request->operation==12 && request->buffer.len==4 && !memcmp(request->buffer.data,"WAIT",4) && !bl7.armed)
            return turn;
        if(request->operation==0 && request->path_len==3 && !memcmp(request->path,"BL7",3)) {
            bl7.armed=1;
            if(!bl7.created) return turn;
        }
        if(request->operation==4 && bl7.created && request->handle==bl7.segment && !bl7.fenced) return turn;
    }
    if(gate.enabled) {
        struct timespec now; clock_gettime(CLOCK_MONOTONIC,&now);
        const HirselCoreWait turn={1,(uint64_t)now.tv_sec*1000000000u+(uint64_t)now.tv_nsec};
        if(request->operation==12 && request->buffer.len==4 && !memcmp(request->buffer.data,"WAIT",4) && !gate.reached)
            return turn;
        if(request->operation==0 && request->mode==6 && segment_path(request->path,request->path_len)) {
            gate.reached=1;
            if(!gate.released) return turn;
        }
    }
    const int probe=hold.schedule_probe && request->operation==12 &&
        request->buffer.len==8 && !memcmp(request->buffer.data,"SCHEDULE",8);
    const int child=hold.child_probe && (request->operation==2 || request->operation==38) && request->buffer.len>=20 &&
        !memcmp(request->buffer.data,"\x11\0",2) && !memcmp(request->buffer.data+16,"\x01\0\0\0",4);
    /* A Durable or Direct write is also its sync (§3.3b). */
    if((hold.enabled && store_crash_syncs(state,request->operation,request->handle)) || probe || child) {
        /* Tokens are unique per operation; concurrent syncs keep separate counts. */
        uint64_t *calls=&hold.calls[token%64];
        if(hold.token[token%64]!=token) {hold.token[token%64]=token; *calls=0;}
        if((*calls)++<(probe||child?1u:2u)) {
            struct timespec now; clock_gettime(CLOCK_MONOTONIC,&now);
            return (HirselCoreWait){1,(uint64_t)now.tv_sec*1000000000u+(uint64_t)now.tv_nsec};
        }
    }
    return (HirselCoreWait){0};
}
static uint64_t scratch_dirs;
static uint64_t park_wall_ms, mono_offset;
static HirselCoreStep issue(void *state,HirselCoreHostRequest *r,uint64_t token) {
    (void)token;
    if(window.enabled && window.phase==1 && r->operation==12 &&
        r->buffer.len==5 && !memcmp(r->buffer.data,"ISSUE",5)) window.issuing=1;
    if(r->operation==15 || r->operation==77) return (HirselCoreStep){0};
    if(gate.enabled && r->operation==12 && r->buffer.len==7 && !memcmp(r->buffer.data,"RELEASE",7)) {
        if(!gate.reached) gate.early=1;
        gate.released=1;
    }
    if(r->operation==12 && r->buffer.len==18 && !memcmp(r->buffer.data,"BL9 advance to END",18)) mono_offset+=10000000;
    if(park_wall_ms && r->operation==10) return (HirselCoreStep){.outcome.value=park_wall_ms};
    const uint64_t scratch_handle=UINT64_C(1)<<48;
    if(r->operation==7) {
        char name[32];
        int count=snprintf(name,sizeof name,"scratch-%llu",(unsigned long long)++scratch_dirs);
        if(count<0 || (size_t)count>r->buffer.capacity-r->buffer.len) abort();
        memcpy(r->buffer.data+r->buffer.len,name,(size_t)count);
        r->buffer.len+=(size_t)count;
        return (HirselCoreStep){.outcome.value=scratch_handle+scratch_dirs};
    }
    uint8_t path[4096];
    const uint8_t *used_path=r->path;
    size_t path_len=r->path_len;
    if(r->handle>=scratch_handle && (r->operation==0 || r->operation==8 || r->operation==14 ||
                                    r->operation==44 || r->operation==46)) {
        char prefix[32];
        size_t n=(size_t)snprintf(prefix,sizeof prefix,"scratch-%llu/",(unsigned long long)(r->handle-scratch_handle));
        size_t prefixes=r->operation==14 ? 2 : 1;
        if(n>=sizeof prefix || r->path_len>sizeof path-prefixes*n) abort();
        memcpy(path,prefix,n);
        memcpy(path+n,r->path,r->path_len);
        if(r->operation==14) {
            const uint8_t *sep=memchr(r->path,0,r->path_len);
            if(!sep) abort();
            size_t second=(size_t)(sep-r->path)+1;
            memcpy(path+n+second,prefix,n);
            memcpy(path+2*n+second,r->path+second,r->path_len-second);
        }
        used_path=path;
        path_len+=prefixes*n;
    }
    HirselCoreHostOutcome out=store_crash_op(state,r->operation,r->mode,r->handle,
        used_path,path_len,r->buffer.data,r->buffer.len,r->buffer.capacity);
    if(r->operation==11) out.value+=mono_offset;
    if(!out.error.tag) {
        if(r->operation==1 || r->operation==37) r->buffer.len+=(size_t)out.value;
        if(r->operation==18 || r->operation==45) r->buffer.len+=(size_t)out.written;
        if(r->operation==46 || r->operation==47) r->buffer.len+=8;
    }
    if(bl7.enabled) {
        if(r->operation==12 && r->buffer.len==7 && !memcmp(r->buffer.data,"RELEASE",7)) {
            bl7.released=1;
            if(bl7.token) hirsel_core_ready(bl7.token);
        }
        if(r->operation==0 && r->mode==6 && bl7.armed && !bl7.created && !out.error.tag && segment_path(r->path,r->path_len)) {
            bl7.created=1; bl7.segment=out.value;
        }
        /* The suspended reader never lets go, so the creator would poll forever. */
        if(r->operation==4 && bl7.created && r->handle==bl7.segment && !out.value) {
            fprintf(stderr,"BL7: a reader's fence refused the cut's try_lock of its new segment\n");
            fflush(stderr);
            _exit(120);
        }
        if(r->operation==172 && bl7.created && !bl7.fenced) {
            bl7.fenced=1; bl7.token=token; bl7.out=out;
            if(bl7.released) hirsel_core_ready(token);
            return (HirselCoreStep){.kind=1};
        }
    }
    if(parked.enabled && (r->operation==17 || store_crash_syncs(state,r->operation,r->handle))) {
        if(parked.phase==1 && parked.worker && parked.issued++==parked.target && !parked.fired) {
            parked.fired=1;
            hirsel_core_cancel(0,parked.worker);
        }
        /* A Durable or Direct write is its sync, but the host completes it
         * on the issuing stack (§3.3b ring writes park the unit, not the
         * task): the cancel lands during the write, which delivers its own
         * result. Only syncs park. */
        if(r->operation!=16 && r->operation!=17) return (HirselCoreStep){.outcome=out};
        if(parked.token[token%64]) abort();
        parked.token[token%64]=token; parked.out[token%64]=out;
        hirsel_core_ready(token);
        return (HirselCoreStep){.kind=1};
    }
    return (HirselCoreStep){.outcome=out};
}
static HirselCoreStep resume(void *state,HirselCoreHostRequest *r,uint64_t token) {
    (void)state; (void)r;
    if(bl7.enabled && bl7.token==token) {
        if(!bl7.released) bl7.early=1;
        bl7.token=0;
        return (HirselCoreStep){.outcome=bl7.out};
    }
    if(!parked.enabled || parked.token[token%64]!=token) abort();
    parked.token[token%64]=0;
    return (HirselCoreStep){.outcome=parked.out[token%64]};
}
static HirselCoreHostOutcome cancel(void *state,HirselCoreHostRequest *r,uint64_t token,uint8_t why) {
    (void)state; (void)r; (void)token; (void)why; abort();
}
static HirselCoreHostOutcome deliver(void *state,HirselCoreHostRequest *r,HirselCoreHostOutcome out) {
    (void)state; (void)r; return out;
}
static void diagnostic(void *state,const uint8_t *data,size_t len) {
    (void)state; if(write(2,data,len)!=(ssize_t)len) abort();
}
static uint64_t scripted_seed;
static uint8_t run_phase(const HirselCoreProcessConfig *cfg,HirselCoreEntry entry) {
    return scripted_seed?hirsel_core_test_run_scripted(cfg,entry,scripted_seed):hirsel_core_run(cfg,entry);
}
static uint8_t run_crash_once(const HirselCoreOsConfig *input,HirselCoreEntry entry,int units,
    const char *scenario,const char *raw_cut,int late_sweep,
    unsigned long long sweep_readable,unsigned long long sweep_complete,unsigned long long sweep_power_cut) {
    /* SQLITE #3: eio:<phase>:<ordinal>:<operation>:<role> fails that eligible
     * host call with Other(5) and runs no power cut. A reopen-phase EIO runs
     * init, write, reopen (which must refuse with Io), then the read oracle. */
    int eio=!strncmp(raw_cut,"eio:",4);
    int eio_reopen=eio && !strncmp(raw_cut,"eio:reopen:",11);
    int eio_write=eio && !strncmp(raw_cut,"eio:write:",10);
    uint64_t cut=!strcmp(raw_cut,"count") || eio?UINT64_MAX:strtoull(raw_cut,0,10);
    int false_ack=!strcmp(raw_cut,"false-ack");
    if(false_ack && (strcmp(scenario,"genesis") || input->args_len!=2)) return 120;
    if(false_ack) cut=0;
    /* BL12/BL13 (d1)/(d2), BL14 (d3) and G1: the cut argument is readable:complete:power_cut,
     * schedule points of the new owner's or follower's run; count takes 1:2 and no cut. */
    int late_failed=!strcmp(scenario,"late-group-failed") || !strcmp(scenario,"late-follow-failed");
    int late_creation=!strcmp(scenario,"late-cut") || !strcmp(scenario,"late-genesis");
    int late=late_failed || late_creation || !strcmp(scenario,"late-group") || !strcmp(scenario,"late-follow");
    unsigned long long readable=1,complete=2,power_cut=UINT64_MAX;
    if(late_sweep) {
        readable=sweep_readable; complete=sweep_complete; power_cut=sweep_power_cut;
    } else if(late && strcmp(raw_cut,"count") &&
        (sscanf(raw_cut,"%llu:%llu:%llu",&readable,&complete,&power_cut)!=3 || !readable || complete<=readable)) return 120;
    if(late) cut=UINT64_MAX;
    if(eio && (late || input->args_len!=2)) return 120;
    uint64_t seed=0;
    if(input->args_len>=3) {
        char raw_seed[32]={0};
        if(input->args[2].len>=sizeof raw_seed) return 120;
        memcpy(raw_seed,input->args[2].data,input->args[2].len);
        seed=strtoull(raw_seed,0,10);
    }
    scratch_dirs=0; mono_offset=0; park_wall_ms=0;
    schedule_hash=14695981039346656037u;
    cancellation.enabled=!strcmp(scenario,"journal-cancel");
    cancellation.target=cut; cancellation.entry=entry;
    parked.enabled=!strcmp(scenario,"journal-worker-cancel");
    parked.target=cut;
    int uncut=!strcmp(raw_cut,"count");
    enum { ORPHAN_END_SYNC_FAILURE=6, OPEN_MANIFEST_SYNC_FAILURE=8, SECOND_SEGMENT_SHORT_WRITE=9,
        WINDOW_CHUNK_FAILURE=10, WINDOW_SYNC_FAILURE=11, POISON_GROUP=12 };
    window.enabled=!strcmp(scenario,"window") || !strcmp(scenario,"window-chunk-failure") || !strcmp(scenario,"window-sync-failure");
    window.issued=0; window.issuing=0;
    int recovery_failure=!strcmp(scenario,"orphan-end-recovery-sync");
    int open_sync_failure=!strcmp(scenario,"checkpoint-reopen-sync-failure");
    int checkpoint_reopen=open_sync_failure || !strcmp(scenario,"checkpoint-reopen");
    uint8_t failure=(!strcmp(scenario,"poison-segment") || !strcmp(scenario,"poison-cut"))?1:
        !strcmp(scenario,"poison-end")?2:!strcmp(scenario,"poison-pack")?3:
        !strcmp(scenario,"poison-write")?4:!strcmp(scenario,"journal-place-split")?5:
        !strcmp(scenario,"journal-place-short")?SECOND_SEGMENT_SHORT_WRITE:
        !strcmp(scenario,"window-chunk-failure")?WINDOW_CHUNK_FAILURE:
        !strcmp(scenario,"window-sync-failure")?WINDOW_SYNC_FAILURE:
        (!strcmp(scenario,"follower-poison") || !strcmp(scenario,"follower-restart"))?POISON_GROUP:
        recovery_failure?ORPHAN_END_SYNC_FAILURE:open_sync_failure?OPEN_MANIFEST_SYNC_FAILURE:0;
    int orphan_end=recovery_failure || !strcmp(scenario,"orphan-end");
    if((failure && failure!=5) || cancellation.enabled || parked.enabled || orphan_end) cut=UINT64_MAX;
    uint64_t damage_seed=0;
    if(input->args_len==4) {
        char raw_damage[32]={0};
        size_t len=input->args[3].len;
        if(cut==UINT64_MAX || checkpoint_reopen || len==0 || len>=sizeof raw_damage) return 120;
        if(input->args[1].len==0 || strspn(raw_cut,"0123456789")!=input->args[1].len) return 120;
        memcpy(raw_damage,input->args[3].data,len);
        if(strspn(raw_damage,"0123456789")!=len) return 120;
        errno=0;
        damage_seed=strtoull(raw_damage,0,10);
        if(errno==ERANGE) return 120;
    }
    /* CLOUD #3: a numeric cut must reach its step, or k = N must complete. */
    int numeric=cut!=UINT64_MAX;
    void *state=store_crash_new(cut);
    if(eio && !store_crash_eio(state,raw_cut+4,strlen(raw_cut+4))) {store_crash_free(state);return 120;}
    if(input->args_len==4) store_crash_damage_seed(state,damage_seed);
    store_crash_sync_failure(state,failure);
    if(orphan_end) store_crash_orphan_end(state);
    if(window.enabled) store_crash_window(state);
    if(checkpoint_reopen) store_crash_checkpoint_reopen(state);
    int fork_image=!strcmp(scenario,"journal-fork")?0:!strcmp(scenario,"journal-fork-ack-cut")?1:
        !strcmp(scenario,"journal-fork-complete")?2:!strcmp(scenario,"journal-fork-torn")?3:
        !strcmp(scenario,"journal-fork-bad-end")?4:!strcmp(scenario,"journal-fork-child-unwritten")?5:-1;
    if(late) store_crash_late_write(state,(uint8_t)late_creation,(uint8_t)late_failed,readable,complete,power_cut);
    if(fork_image>=0) {
        store_crash_journal_fork(state,(uint8_t)fork_image);
    }
    HirselCoreProvider provider={state,ready,issue,resume,cancel,deliver};
    HirselCoreEntryGrant caps[16]; uint64_t grants[16];
    for(size_t i=0;i<input->parameters_len;i++) {
        uint8_t kind=input->parameters[i].kind;
        caps[i]=(HirselCoreEntryGrant){kind,&provider,kind==0?7:0,false}; grants[i]=i+1;
    }
    static const char *phases[]={"init","write","read","reopen"};
    static const uint64_t reopen_order[]={0,1,3,2};
    const char *load_dir=getenv("HIRSEL_W2_LOAD_DIR");
    int load_only=load_dir && *load_dir;
    if(load_only && !store_crash_load_snapshot(state,load_dir,strlen(load_dir))) {
        fprintf(stderr,"W2 load snapshot failed: %s\n",load_dir);
        store_crash_free(state);
        return 120;
    }
    int reopen=orphan_end || checkpoint_reopen || late || eio_reopen;
    int read_only=!strcmp(scenario,"read-only");
    int publication=!strcmp(scenario,"publication-retain");
    uint64_t original_manifest[2]={0};
    uint8_t status=0;
    uint64_t total_runs=load_only?1:(reopen && !recovery_failure?4:3);
    for(uint64_t run=0;run<total_runs;run++) {
        uint64_t phase=load_only?2:(reopen?reopen_order[run]:run);
        store_crash_phase(state,phase);
        if(phase==2 && read_only) store_crash_expect_read_only(state);
        if(phase==1 && (read_only || publication)) {
            for(uint8_t slot=0;slot<2;slot++) original_manifest[slot]=store_crash_manifest_inode(state,slot);
        }
        cancellation.phase=phase; window.phase=phase;
        /* Law 8 opens at midnight, noon and the following midnight. */
        park_wall_ms=!strcmp(scenario,"steps-park")?1000+phase*UINT64_C(43200000):0;
        parked.phase=phase; parked.worker=0;
        /* follower-poison: each parked Direct write lets the writer refill the queue. */
        hold.enabled=phase==1 && (!strcmp(scenario,"journal-ack") || !strcmp(scenario,"follower-poison") || !strcmp(scenario,"follower-restart"));
        gate.enabled=phase==2 && !strcmp(scenario,"follower-restart");
        gate.reached=gate.released=gate.early=0;
        memset(&bl7,0,sizeof bl7);
        bl7.enabled=phase==1 && !strcmp(scenario,"follower-cut");
        hold.child_probe=phase==1 && fork_image==5;
        hold.schedule_probe=seed && phase==1 &&
            (!strcmp(scenario,"journal-group") || !strcmp(scenario,"journal-rotate"));
        unsigned replaced=0;
        if(phase==2 && (read_only || publication)) {
            for(uint8_t slot=0;slot<2;slot++)
                replaced+=store_crash_manifest_inode(state,slot)!=original_manifest[slot];
        }
        /* Readers tolerate one torn slot. A newer valid slot publishes its generation. */
        const char *expected=store_crash_acked(state)||(read_only && replaced==2)?"new":"prefix";
        if(phase==2 && publication) {
            int committed=replaced!=0;
            if(store_crash_acked(state) && !committed) {
                fprintf(stderr,"publication acknowledged before its MANIFEST was durable\n");status=120;break;
            }
            expected=committed?"new":"old";
        }
        if(false_ack && phase==2) {
            if(!store_crash_intercepted(state) || store_crash_acked(state)) {status=120;break;}
            fprintf(stderr,"W2 false ack: no durable creation, requiring new\n");
            expected="new";
        }
        char issued[32], floor[32];
        if(window.enabled) {
            snprintf(issued,sizeof issued,"%llu",(unsigned long long)window.issued);
            expected=issued;
        }
        snprintf(floor,sizeof floor,"%llu",(unsigned long long)store_crash_floor(state));
        const char *fixture=checkpoint_reopen?"checkpoint":scenario;
        HirselCoreBuffer args[5]={
            {(uint8_t*)phases[phase],strlen(phases[phase]),0},
            {(uint8_t*)fixture,strlen(fixture),0},
            {(uint8_t*)expected,strlen(expected),0},
            {(uint8_t*)floor,strlen(floor),0},
            {(uint8_t*)"scheduled",9,0}
        };
        HirselCoreProcessConfig cfg={0};
        cfg.root_limit=input->root_limit; cfg.args=args; cfg.args_len=seed?5:4;
        cfg.grants=grants; cfg.grants_len=input->parameters_len;
        cfg.provider=&provider; cfg.state=state; cfg.diagnostic=diagnostic;
        cfg.stop_fd=2; cfg.capabilities=caps; cfg.capabilities_len=input->parameters_len;
        HirselCoreEntry run_entry=(cancellation.enabled || window.enabled)?cancellation_entry:entry;
        if(seed) cfg.scheduler.event=schedule_event;
        scripted_seed=seed;
        if(units) {
            /* The W2 provider is shared and serial. All simulated units run on one worker. */
            HirselCoreOsConfig serial=*input;
            serial.workers=1;
            status=hirsel_core_os_run_config_with_units(&serial,&cfg,run_entry,run_phase);
        } else status=run_phase(&cfg,run_entry);
        if(status) {fprintf(stderr,"store phase %s: status %u\n",phases[phase],status);break;}
        if(phase==1 && failure && !recovery_failure && !open_sync_failure && (failure!=5 || uncut) && store_crash_failed_syncs(state)!=1) {
            fprintf(stderr,"named sync failure was not reached\n");status=120;break;
        }
        if(phase==1 && (failure==5 || failure==SECOND_SEGMENT_SHORT_WRITE) && store_crash_failed_syncs(state) &&
            (store_crash_floor(state)!=2 || !store_crash_acked(state))) {
            fprintf(stderr,"byte split did not settle A as durable and B as failed\n");status=120;break;
        }
        if(gate.enabled && (!gate.reached || !gate.released || gate.early)) {
            fprintf(stderr,"BL9: the new owner was not held at step 8 until RELEASE\n");status=120;break;
        }
        if(bl7.enabled && (!bl7.armed || !bl7.created || !bl7.fenced || !bl7.released || bl7.early || bl7.token)) {
            fprintf(stderr,"BL7: the reader was not suspended at its fence across the cut\n");status=120;break;
        }
        if(phase==1 && parked.enabled && !uncut && !parked.fired) {
            fprintf(stderr,"journal worker sync %llu was not issued\n",(unsigned long long)parked.target);status=120;break;
        }
        if(phase==1 && cancellation.enabled && !uncut && !cancellation.fired) {
            fprintf(stderr,"cancellation wait was not reached\n");status=120;break;
        }
        if((recovery_failure || open_sync_failure) && phase==3 && store_crash_failed_syncs(state)!=1) {
            fprintf(stderr,"recovery directory sync failure was not reached once\n");status=120;break;
        }
        if(orphan_end && (phase==1 || (phase==3 && !recovery_failure)) && !store_crash_crashed(state)) {
            fprintf(stderr,"orphan END crash was not reached in phase %s\n",phases[phase]);status=120;break;
        }
        if(late && phase==1 && !store_crash_crashed(state)) {
            fprintf(stderr,"late group write was not held\n");status=120;break;
        }
        if(checkpoint_reopen && (phase==1 || (phase==3 && !open_sync_failure)) && !store_crash_crashed(state)) {
            fprintf(stderr,"checkpoint double crash was not reached in phase %s\n",phases[phase]);status=120;break;
        }
        /* STORE-SPEC §2.4, §3.2 Syncs: 16 frameless wakes do no I/O; four commits
         * sent before one durable are one group, then one idle END; close with d
         * unchanged writes no END; END rewrites never reopen the END file. */
        if(phase==1 && !strcmp(scenario,"journal-sync-count")) {
            uint64_t io[4]; store_crash_armed_io(state,io);
            if(io[0]!=0 || io[1]!=1 || io[2]!=1 || io[3]!=0) {
                fprintf(stderr,"sync count: %llu END opens, %llu END syncs, %llu segment syncs, %llu other syncs; want 0 1 1 0\n",
                    (unsigned long long)io[0],(unsigned long long)io[1],(unsigned long long)io[2],(unsigned long long)io[3]);
                status=120;break;
            }
        }
        if(phase==1 && numeric && !store_crash_intercepted(state) &&
            (store_crash_crashed(state) || store_crash_events(state)!=cut || !store_crash_acked(state))) {
            fprintf(stderr,"W2 cut %llu was not reached: %llu steps, %s\n",(unsigned long long)cut,
                (unsigned long long)store_crash_events(state),store_crash_acked(state)?"completed":"not completed");
            status=120;break;
        }
        if(phase==1 && eio_write && store_crash_eio_reached(state)==1 && store_crash_acked(state)) {
            fprintf(stderr,"the write acknowledged after its injected EIO\n");status=120;break;
        }
        if(phase==1 && uncut && !reopen && !store_crash_acked(state)) {
            fprintf(stderr,"uncut store run did not acknowledge its checkpoint\n");status=120;break;
        }
    }
    if(!status && eio && store_crash_eio_reached(state)!=1) {
        fprintf(stderr,"injected EIO %s was not reached\n",raw_cut+4);status=120;
    }
    if(!status && late && !late_sweep) printf("points %llu\n",(unsigned long long)store_crash_late_points(state));
    else if(!status && !late_sweep) printf("cuts %llu\n",(unsigned long long)(cancellation.enabled?cancellation.events:parked.enabled?parked.issued:store_crash_events(state)));
    if(!status && seed) printf("events %llu\n",(unsigned long long)schedule_hash);
    store_crash_free(state);
    return status;
}

static uint8_t run_crash(const HirselCoreOsConfig *input,HirselCoreEntry entry,int units) {
    if(input->args_len<2 || input->args_len>4 || input->parameters_len>16) return 120;
    char scenario[64]={0};
    if(input->args[0].len>=sizeof scenario) return 120;
    memcpy(scenario,input->args[0].data,input->args[0].len);
    char raw_cut[128]={0};
    if(input->args[1].len>=sizeof raw_cut) return 120;
    memcpy(raw_cut,input->args[1].data,input->args[1].len);
    int late_failed=!strcmp(scenario,"late-group-failed") || !strcmp(scenario,"late-follow-failed");
    int late_creation=!strcmp(scenario,"late-cut") || !strcmp(scenario,"late-genesis");
    int late=late_failed || late_creation || !strcmp(scenario,"late-group") || !strcmp(scenario,"late-follow");
    if(late && !strncmp(raw_cut,"sweep:",6)) {
        unsigned long long readable=0,points=0;
        char extra=0;
        if(input->args_len!=2 || sscanf(raw_cut,"sweep:%llu:%llu%c",&readable,&points,&extra)!=2 ||
            !readable || points<2 || readable>points) return 120;
        unsigned long long completes[2]={readable+1,points+1};
        size_t ncomp=(readable+1==points+1)?1:2;
        unsigned long long ran=0;
        for(size_t ci=0;ci<ncomp;ci++) {
            unsigned long long complete=completes[ci];
            for(unsigned long long pc=readable;;pc++) {
                unsigned long long power_cut=(pc<=points+1)?pc:UINT64_MAX;
                uint8_t status=run_crash_once(input,entry,units,scenario,raw_cut,1,readable,complete,power_cut);
                if(status) {
                    fprintf(stderr,"late schedule %s %llu:%llu:%llu failed: status %u\n",
                        scenario,readable,complete,power_cut,status);
                    return status;
                }
                ran++;
                if(power_cut==UINT64_MAX) break;
            }
        }
        printf("schedules %llu\n",ran);
        return 0;
    }
    return run_crash_once(input,entry,units,scenario,raw_cut,0,1,2,UINT64_MAX);
}

uint8_t __wrap_hirsel_core_os_run_with_sources(const HirselCoreOsConfig *input,
    const HirselCoreView *names,const HirselCoreSourceTable *sources,HirselCoreEntry entry) {
    (void)names; (void)sources;
    return run_crash(input,entry,0);
}
uint8_t __wrap_hirsel_core_os_run_with_units(const HirselCoreOsConfig *input,
    const HirselCoreView *names,const HirselCoreSourceTable *sources,HirselCoreEntry entry,bool omit_digest) {
    (void)names; (void)sources; (void)omit_digest;
    return run_crash(input,entry,1);
}
