--------------------------- MODULE StoreRetention ---------------------------
(*
 * Bounded model of Hirsel Store Tiered pack retention (STORE-SPEC §1.9, §3.5,
 * §13.5 "Promoting a historical Snapshot", §13.6 deadlists, the probe and
 * Tiered-idle cuts, §13.10a the export lease).
 *
 * Holders are a pin and an optional live-head fork of main
 * (WithFork), whose row files kills into lineage holder cells (§13.6 "Deadlist
 * cells"), so cells can exist in a Tiered-idle generation.
 * The drain is optional, and a cut can drop its probe progress.
 *
 * One Tiered collection of NKeys rows. Each row is one leaf frame named by its
 * stamp. A Cold reference is (pack, PACK_INDEX row, stamp). A cut is one atomic
 * action that runs the steps of the mandatory candidate in §13.6a order: H, the
 * candidate queue's added rows, the promotion, T2 emission, then AP16 item 3's
 * probe, the drain and publication. Crash and reopen can happen between any two
 * actions. A crash inside a cut is the state before the rename (§3.6), which is
 * the same as no cut.
 *
 * Rules selects the reading of the spec under check:
 *   "v2157"         v2.157 as written: an idle step advances the cursor's row count
 *                   and a later reading probe resumes there ("Progress").
 *   "v2157_restart" v2.157 with the only other reading: a reading probe restarts an
 *                   idle-advanced cursor at row 0, which "Progress" forbids.
 *   "v2164"         the current text: v2.161 as amended by v2.164
 *                   3177 F1-F3). An idle cut reads nothing, never installs or moves a
 *                   cursor, and takes every listed class-3/4 pack in sequence order,
 *                   selected or not, retiring each whole and deleting its lineage cells
 *                   (budget 1 takes one pack); idle is decided over installed plus added
 *                   queue rows; promotion copies a frame of a pack an idle cut retired
 *                   through the Snapshot's lease.
 *   "count3157"     alternative rejected by v2.161 as sound but
 *                   costlier: idle progress is a count apart from the probe cursor,
 *                   and the first non-idle cut restarts it at row 0, as a third reset.
 *   "tend"          "v2164" with the cut run as `tend` quanta (STORE-SPEC TEND-5):
 *                   Cut plans and writes the pack against the head it pins and
 *                   stages the generation, the install and the ack in `stg`;
 *                   TendPublish is the MANIFEST rename and the install. Commits,
 *                   reads, file removal and a crash interleave between the two.
 *                   At the publish a key written since the pin keeps its newer Hot
 *                   ref and every other key takes the cut's ref (the re-base). A
 *                   crash drops `stg`. A write that would cross a staged residency
 *                   change waits for the publish.
 * WithBuild adds §13.10a "Hot Tiered builds" (v2.169 as amended by v2.171): a
 * second collection U the plan leaves untouched, and a hot Migrate whose target
 * replaces the main collection. The build writes into a working map under the
 * owner-3 `build` pin through its own build cuts, and one graft cut publishes the
 * working map, drops the pin and queues the source's old Cold base.
 * WithTail adds STORE-SPEC v2.177's capture protection (§13.3 "The captured read
 * roots", §13.5 "Holder leases"): a local projector's image pin `img` (a live-head
 * pin of main), a Snapshot whose primary may be Memory while it carries the image
 * as a tail base, lease expiry, and the projector releasing the image while the
 * capture can still read it.
 * WithInPlace adds AP10 for Tiered Hot pages: Hot pages live in a mutable
 * Arc pool (`hot.pages`). A uniquely owned Tiered Hot page mutates in place and
 * restamps (`WriteInPlace`), while a Hot page shared with a live Snapshot or a
 * tended cut pin (`stg.from`), or any Cold page, copies on write (`Write`).
 * Mutant names one seeded one-rule bug, or "none". README.md lists them.
 *)
EXTENDS Naturals, Sequences, FiniteSets, TLC

CONSTANTS NKeys, MaxStamp, MaxPack, MaxCrash, Rules, Mutant, WithExport, WithFork,
          WithBuild, WithTail, WithInPlace, Track

ASSUME Rules \in {"v2157", "v2157_restart", "count3157", "v2164", "tend"}
ASSUME Rules = "tend" => ~WithBuild
ASSUME WithInPlace => ~WithBuild

\* The current text's rules: "tend" reads every rule as "v2164" does.
V2164 == Rules \in {"v2164", "tend"}
Tended == Rules = "tend"

Keys == 1..NKeys
Packs == 1..MaxPack
Stamps == 1..MaxStamp
HotIds == 1..(3 * NKeys)

\* One record shape for every reference, so TLC compares them freely.
\* k = "C": a Cold frame at PACK_INDEX row i of pack p, with stamp s.
\* k = "H": a Hot page with stamp s (when WithInPlace, p is its Arc slot id in hot.pages;
\*          otherwise p = 0; T2 emits it).
\* k = "M": a Memory page, or no row; never a class-3/4 frame.
Cold(p, i, s) == [k |-> "C", p |-> p, i |-> i, s |-> s]
Hot(s) == [k |-> "H", p |-> 0, i |-> 0, s |-> s]
HotAt(id, s) == [k |-> "H", p |-> id, i |-> 0, s |-> s]
Mem == [k |-> "M", p |-> 0, i |-> 0, s |-> 0]
MemRefs == [x \in Keys |-> Mem]
FreeHot == [stamp |-> 0, val |-> 0]
ZeroVals == [x \in Keys |-> 0]
NoHot == [on |-> FALSE]

NoRoot == [on |-> FALSE, refs |-> MemRefs, w |-> 0]
NoFork == [on |-> FALSE, w |-> 0, res |-> "M", refs |-> MemRefs]
NoCursor == [on |-> FALSE, rows |-> 0, known |-> 0, idle |-> FALSE]
\* Writer memory of a hot build: its working map of the target, and the staging
\* head's root of the untouched collection U.
NoBuild == [on |-> FALSE, work |-> MemRefs, stage |-> Mem]
NoStg == [on |-> FALSE]
NoSnap == [on |-> FALSE, refs |-> MemRefs, leased |-> {}, w |-> 0, prim |-> "T", base |-> MemRefs,
           expired |-> FALSE]

MinOf(S) == CHOOSE x \in S : \A y \in S : x <= y
Max(S) == CHOOSE x \in S : \A y \in S : x >= y

\* The stamps of S in ascending order.
RECURSIVE Sorted(_)
Sorted(S) == IF S = {} THEN <<>> ELSE <<MinOf(S)>> \o Sorted(S \ {MinOf(S)})

VARIABLES
    head,       \* the writer's live main head: [res, refs, u]; may hold Hot pages
                \* (u: the root frame of the untouched collection U, WithBuild only)
    gen,        \* the published MANIFEST generation (durable)
    packRows,   \* pack -> PACK_INDEX rows (stamps); immutable once written
    files,      \* pack files present on disk
    nextPack,
    nextStamp,
    cursor,     \* writer memory: probe cursor per pack (rows probed; known = rows whose offset is known)
    snap,       \* writer memory: one process-local Snapshot with its lease; prim is its
                \* primary's residency, base the tail base it carries (WithTail)
    export,     \* writer memory: the export lease and the image it copied
    bld,        \* writer memory: a hot Tiered build in progress (WithBuild)
    acked,      \* pin names whose pin the caller saw acknowledged (caller knowledge, survives crashes)
    pending,    \* ack_before_publish mutant only: a pin acked but not yet cut
    fault,      \* a promotion read a frame whose file was gone
    rewind,     \* what the last cut did to a probe cursor: "none", "idle" or "other"
    ev,         \* tags of what the last cut did: every tag when Track (the cover runs),
                \* else only "idleNoRetire" (IdleProgress), so baselines add no states
    stg,        \* "tend" only, writer memory: a planned cut not yet published
    hot,        \* WithInPlace only: mutable Hot Arc pool, pack values, logical head/snap/stg values
    crashes

vars == <<head, gen, packRows, files, nextPack, nextStamp, cursor, snap, export, bld,
          acked, pending, fault, rewind, ev, stg, hot, crashes>>

HotReach(hRefs, sOn, sRefs, gOn, gFrom) ==
    {hRefs[x].p : x \in {k \in Keys : hRefs[k].k = "H"}}
    \cup (IF sOn THEN {sRefs[x].p : x \in {k \in Keys : sRefs[k].k = "H"}} ELSE {})
    \cup (IF gOn THEN {gFrom[x].p : x \in {k \in Keys : gFrom[k].k = "H"}} ELSE {})

NormHot(pgs, hRefs, sOn, sRefs, gOn, gFrom) ==
    LET live == HotReach(hRefs, sOn, sRefs, gOn, gFrom)
    IN [id \in HotIds |-> IF id \in live THEN pgs[id] ELSE FreeHot]

HotShared(id) ==
    \/ (Mutant # "inplace_ignores_snap" /\ snap.on
        /\ \E k \in Keys : snap.refs[k].k = "H" /\ snap.refs[k].p = id)
    \/ (Mutant # "inplace_ignores_tend" /\ stg.on
        /\ \E k \in Keys : stg.from[k].k = "H" /\ stg.from[k].p = id)

RefStamp(r) == IF WithInPlace /\ r.k = "H" /\ r.p # 0 THEN hot.pages[r.p].stamp ELSE r.s
RefVal(r) == IF r.k = "H" THEN hot.pages[r.p].val
             ELSE IF r.k = "C" THEN hot.packVals[r.p][r.i]
             ELSE 0

-----------------------------------------------------------------------------
\* Holder roots of a generation (§13.6 "The probe": participating roots).

RootRefs(root) == IF root.on THEN {root.refs[x] : x \in Keys} ELSE {}

DurableRefs(g) ==
    {g.hrefs[x] : x \in Keys} \cup {g.hu} \cup RootRefs(g.pin)
    \cup RootRefs(g.fork) \cup RootRefs(g.build) \cup RootRefs(g.img) \cup g.queue

DurableColdRefs(g) == {r \in DurableRefs(g) : r.k = "C"}

\* §13.6 "Holders": the holder watermarks of main's chain in a generation. The pin
\* holds at its Snapshot's capture watermark; the fork row's parent side at the
\* row's watermark.
Watermarks(pinOn, pinW, forkOn, forkW) ==
    (IF pinOn THEN {pinW} ELSE {}) \cup (IF forkOn THEN {forkW} ELSE {})

\* §13.6 "Tiered-idle cuts": no holder root has a Tiered descriptor, the candidate
\* queue is empty. A pin is always of a Tiered Snapshot here,
\* and the build pin always holds Tiered collections; the fork's child is a branch
\* head with its own residency.
IsIdleGen(g) == g.hres # "T" /\ ~g.pin.on /\ ~(g.fork.on /\ g.fork.res = "T")
                /\ g.queue = {} /\ ~g.build.on /\ ~g.img.on

-----------------------------------------------------------------------------
InitFor(res) ==
    /\ head = [res |-> res,
               refs |-> IF res = "M" THEN MemRefs
                        ELSE IF WithInPlace THEN [x \in Keys |-> HotAt(x, x)]
                        ELSE [x \in Keys |-> Hot(x)],
               u |-> IF WithBuild THEN Hot(NKeys + 1) ELSE Mem]
    /\ gen = [hres |-> res, hrefs |-> MemRefs, hu |-> Mem, pin |-> NoRoot, queue |-> {},
              fork |-> NoFork, build |-> NoRoot, img |-> NoRoot, cells |-> {},
              listed |-> {}, live |-> [p \in Packs |-> {}]]
    /\ packRows = [p \in Packs |-> <<>>]
    /\ files = {}
    /\ nextPack = 1
    /\ nextStamp = IF WithBuild THEN NKeys + 2 ELSE NKeys + 1
    /\ cursor = [p \in Packs |-> NoCursor]
    /\ snap = NoSnap
    /\ export = [on |-> FALSE, lease |-> {}, listed |-> {}, copied |-> FALSE, image |-> {}]
    /\ bld = NoBuild
    /\ acked = {}
    /\ pending = FALSE
    /\ fault = FALSE
    /\ rewind = "none"
    /\ ev = {}
    /\ stg = NoStg
    /\ hot = IF WithInPlace
             THEN [pages |-> [id \in HotIds |-> IF res = "T" /\ id \in Keys
                                                THEN [stamp |-> id, val |-> id]
                                                ELSE FreeHot],
                   packVals |-> [p \in Packs |-> <<>>],
                   headVals |-> IF res = "T" THEN [x \in Keys |-> x] ELSE ZeroVals,
                   snapVals |-> ZeroVals,
                   stgVals |-> ZeroVals,
                   stampVals |-> [s \in Stamps |-> IF res = "T" /\ s \in Keys THEN s ELSE 0],
                   edited |-> {}]
             ELSE NoHot
    /\ crashes = 0

Init == InitFor("T")

-----------------------------------------------------------------------------
\* Commits and Snapshots (between cuts).

\* A hot Migrate holds `mut db` from staging to publish (§13.10a "Why not chunked
\* publishing commits"), so no commit, Snapshot or pin runs during a build.
\* When WithInPlace, Write(x) is the COW path (Cold page or shared Hot page);
\* WriteInPlace(x) mutates a uniquely owned Hot page in place (AP10).
Write(x) ==
    /\ head.res = "T" /\ ~bld.on /\ (stg.on => stg.head.res = head.res)
    /\ nextStamp <= MaxStamp
    /\ IF WithInPlace
       THEN /\ (head.refs[x].k # "H" \/ HotShared(head.refs[x].p))
            /\ LET free == {id \in HotIds : hot.pages[id].stamp = 0}
                   nid == MinOf(free)
                   newRefs == [head.refs EXCEPT ![x] = HotAt(nid, nextStamp)]
                   gFrom == IF stg.on THEN stg.from ELSE MemRefs
                   old == head.refs[x]
                   snapCow == old.k = "H" /\ snap.on
                              /\ \E k \in Keys : snap.refs[k].k = "H" /\ snap.refs[k].p = old.p
                   tendCow == old.k = "H" /\ stg.on
                              /\ \E k \in Keys : stg.from[k].k = "H" /\ stg.from[k].p = old.p
                   cowTags == (IF snapCow THEN {"hotCowSnap"} ELSE {})
                              \cup (IF tendCow THEN {"hotCowTend"} ELSE {})
               IN /\ free # {}
                  /\ head' = [head EXCEPT !.refs = newRefs]
                  /\ hot' = [hot EXCEPT
                                !.pages = NormHot([hot.pages EXCEPT ![nid] = [stamp |-> nextStamp, val |-> nextStamp]],
                                                  newRefs, snap.on, snap.refs, stg.on, gFrom),
                                !.headVals[x] = nextStamp,
                                !.stampVals[nextStamp] = nextStamp]
                  /\ ev' = IF Track THEN cowTags ELSE {}
       ELSE /\ head' = [head EXCEPT !.refs[x] = Hot(nextStamp)]
            /\ hot' = hot
            /\ ev' = {}
    /\ nextStamp' = nextStamp + 1
    /\ rewind' = "none"
    /\ UNCHANGED <<gen, packRows, files, nextPack, cursor, snap, export, bld, acked, pending, fault, stg, crashes>>

\* Tiered Hot in-place edit (AP10). Mutates a uniquely owned Hot page
\* in place and restamps it. Mutant inplace_edits_cold tries to mutate a Cold
\* pack frame in place; mutant inplace_keeps_stamp skips restamping; mutants
\* inplace_ignores_snap and inplace_ignores_tend skip sharing checks in HotShared.
WriteInPlace(x) ==
    /\ WithInPlace /\ head.res = "T" /\ ~bld.on /\ (stg.on => stg.head.res = head.res)
    /\ nextStamp <= MaxStamp
    /\ IF Mutant = "inplace_edits_cold" /\ head.refs[x].k = "C"
       THEN LET r == head.refs[x] IN
            /\ hot' = [hot EXCEPT !.packVals[r.p][r.i] = nextStamp,
                                  !.headVals[x] = nextStamp]
            /\ head' = head
            /\ ev' = {}
       ELSE /\ head.refs[x].k = "H" /\ ~HotShared(head.refs[x].p)
            /\ LET id == head.refs[x].p
                   newStamp == IF Mutant = "inplace_keeps_stamp"
                               THEN hot.pages[id].stamp ELSE nextStamp
               IN /\ hot' = [hot EXCEPT
                                !.pages[id] = [stamp |-> newStamp, val |-> nextStamp],
                                !.headVals[x] = nextStamp,
                                !.stampVals[newStamp] = IF Mutant = "inplace_keeps_stamp"
                                                        THEN @ ELSE nextStamp,
                                !.edited = @ \cup {newStamp}]
                  /\ head' = [head EXCEPT !.refs[x] = HotAt(id, newStamp)]
                  /\ ev' = IF Track THEN {"hotInPlace"} ELSE {}
    /\ nextStamp' = nextStamp + 1
    /\ rewind' = "none"
    /\ UNCHANGED <<gen, packRows, files, nextPack, cursor, snap, export, bld, acked, pending, fault, stg, crashes>>

\* §13.5 holder leases: a Snapshot that reaches Cold slots leases its generation;
\* AP16's Remove defers a pack while a lease names a generation that lists it.
\* The build pin shares no page with main and is never promoted, so the build
\* bound (WithBuild) leaves Snapshots out; the other bounds check them.
\* WithTail (v2.177): the capture also carries main's projector image as a tail base,
\* and its primary may be a Memory head. Protection covers every Cold slot the
\* captured set reaches. Mutant tail_lease_ignored is v2.176's wording: a lease only
\* when the primary root reaches Cold slots.
Capture ==
    /\ (head.res = "T" \/ (WithTail /\ gen.img.on)) /\ ~bld.on /\ ~WithBuild
    /\ ~snap.on
    /\ LET base == IF WithTail /\ gen.img.on THEN gen.img.refs ELSE MemRefs
           protect == head.res = "T" \/ (Mutant # "tail_lease_ignored" /\ \E x \in Keys : base[x].k = "C")
       IN snap' = [on |-> TRUE, refs |-> head.refs, leased |-> IF protect THEN gen.listed ELSE {},
                   w |-> nextStamp, prim |-> head.res, base |-> base, expired |-> FALSE]
    /\ hot' = IF WithInPlace
              THEN [hot EXCEPT !.snapVals = [x \in Keys |-> RefVal(head.refs[x])]]
              ELSE hot
    /\ rewind' = "none" /\ ev' = {}
    /\ UNCHANGED <<head, gen, packRows, files, nextPack, nextStamp, cursor, export, bld, acked, pending, fault, stg, crashes>>

DropSnap ==
    /\ snap.on
    /\ snap' = [snap EXCEPT !.on = FALSE, !.leased = {}]
    /\ hot' = IF WithInPlace
              THEN [hot EXCEPT !.pages = NormHot(hot.pages, head.refs, FALSE, MemRefs, stg.on,
                                                 IF stg.on THEN stg.from ELSE MemRefs),
                               !.snapVals = ZeroVals]
              ELSE hot
    /\ rewind' = "none" /\ ev' = {}
    /\ UNCHANGED <<head, gen, packRows, files, nextPack, nextStamp, cursor, export, bld, acked, pending, fault, stg, crashes>>

\* §13.5 "Expiry is not a cache event": after lease_ms the lease ends while the
\* Snapshot is still held. Its Cold reads are Reclaimed(floor), through the
\* primary and a tail base alike, and it can no longer be promoted (step 1).
Expire ==
    /\ WithTail /\ snap.on /\ ~snap.expired
    /\ snap' = [snap EXCEPT !.leased = {}, !.expired = TRUE]
    /\ rewind' = "none" /\ ev' = {}
    /\ UNCHANGED <<head, gen, packRows, files, nextPack, nextStamp, cursor, export, bld, acked, pending, fault, stg, hot, crashes>>

\* Mutant ack_before_publish: `pin` answers before its cut publishes (§1.9 says the
\* ticket is the cut's generation).
RequestPin ==
    /\ Mutant = "ack_before_publish"
    /\ snap.on /\ ~gen.pin.on /\ ~pending /\ ~bld.on
    /\ pending' = TRUE
    /\ acked' = acked \cup {"s"}
    /\ rewind' = "none" /\ ev' = {}
    /\ UNCHANGED <<head, gen, packRows, files, nextPack, nextStamp, cursor, snap, export, bld, fault, stg, hot, crashes>>

-----------------------------------------------------------------------------
\* The cut. op is the holder change H; sel is a pack newly chosen for a
\* compaction probe (0 for none). Selection by compact_ratio or repair_cuts is
\* left free: any listed pack without a probe can be chosen. dr says whether the
\* drain runs: it is optional (§13.6a T8 step 4 runs it "unless its own allocation
\* is refused", and free_budget bounds it).
\* pg says whether the cut keeps its probe progress: a refused allocation or the
\* mandatory-only retry drops the probe step, its relocation and the Tiered-idle
\* step alike, and the installed cursors stand (§13.6 "Tiered-idle cuts", AP16
\* item 3).
\*
\* op "fork" is a live-head fork of main (§1.9): the child's head shares main's
\* roots, and the fork row holds main's chain at the row's watermark (§13.6
\* "Holders": the fork's parent side). A fork of a Memory head has no Tiered
\* descriptor, so a generation can be Tiered-idle while the row's watermark files
\* drained frames into holder cells. op "unfork" is
\* `delete_branch` of the child: its Cold roots that no other holder shares go to
\* the candidate queue as added rows (§13.6 "Deferred frees"), and the row goes
\* with it (ghost rows are abstracted: the model has one branch id per queue row).
\*
\* op "build" is a build cut (§13.10a "Hot Tiered builds"): its only holder change
\* sets the owner-3 build pin to the working map (ReplacePin over a listed pin, an
\* orphan included, else AddPin), and T2 emits the map's Hot pages. The build then
\* continues from the pin's tree as the cut published it. op "graft" is the publish:
\* main's collection takes the working map, U takes main's current root (it is
\* untouched: its plan slot equals the staging head's), the pin is dropped and the
\* source's old Cold base is queued as released roots (§13.6a step 3). Pin frames
\* the working map left out are then in neither main nor a pin. A cut that changes
\* no holder ("plain") drops an orphan build pin (§3.5a "Orphans", v2.171). While a
\* build runs, its cuts are the only cuts.

Ops == {"plain", "pin", "unpin", "toMemory", "toTiered",
        "fork", "unfork", "build", "graft", "image", "unimage"}

\* v2.164: the packs a Tiered-idle cut retires with probe_budget = 1. It takes
\* listed class-3/4 packs in sequence order and finishes one it starts, so one
\* budget row takes exactly the lowest-numbered listed pack (§13.6 "A Tiered-idle
\* cut decides whole packs"). Mutant idle_selected_only keeps v2.161's wording
\* only a pack a probe already selected.
IdleTake(listed, cur) ==
    LET cand == IF Mutant = "idle_selected_only"
                THEN {p \in listed : cur[p].on} ELSE listed
    IN IF cand = {} THEN {} ELSE {MinOf(cand)}

Cut(op, sel, dr, pg) ==
    /\ ~stg.on
    /\ (op = "pin") => (snap.on /\ ~gen.pin.on /\ (Mutant = "ack_before_publish" => pending)
                       /\ snap.prim = "T" /\ ~snap.expired)
    \* op "image": a local projector publishes its image, a live-head pin of main
    \* (§13.5 "Pinning the live head"). op "unimage": the projector replaces or
    \* releases it, so the image's frames lose their durable holder.
    /\ (op = "image") => (WithTail /\ ~gen.img.on /\ head.res = "T")
    /\ (op = "unimage") => gen.img.on
    /\ (op = "unpin") => gen.pin.on
    /\ (op = "toMemory") => head.res = "T"
    /\ (op = "toTiered") => (head.res = "M" /\ nextStamp + NKeys - 1 <= MaxStamp)
    /\ (op = "fork") => (WithFork /\ ~gen.fork.on)
    /\ (op = "unfork") => gen.fork.on
    /\ (op \in {"build", "graft"}) <=> bld.on
    /\ sel \in {0} \cup {p \in gen.listed : ~cursor[p].on}
    /\ (~pg => sel = 0)
    \* Only branch where the choice can matter: a skipped drain needs an installed
    \* row, and a dropped probe step needs a listed pack.
    /\ (~dr => gen.queue # {})
    /\ (~pg => gen.listed # {})
    /\ LET
        hRes == CASE op = "toMemory" -> "M" [] op = "toTiered" -> "T" [] OTHER -> head.res
        hRefs0 == CASE op = "toMemory" -> MemRefs
                    [] op = "toTiered" -> [x \in Keys |-> Hot(nextStamp + x - 1)]
                    [] op = "graft" -> bld.work
                    [] OTHER -> head.refs
        \* U goes Memory with main. The graft takes U's current root; mutant
        \* graft_stale_root takes the staging head's, which a build cut's probe may
        \* have moved.
        uRef0 == CASE op = "toMemory" -> Mem
                   [] op = "graft" /\ Mutant = "graft_stale_root" -> bld.stage
                   [] OTHER -> head.u
        buildOn == CASE op = "build" -> TRUE [] op \in {"graft", "plain"} -> FALSE [] OTHER -> gen.build.on
        buildRefs0 == IF op = "build" THEN bld.work ELSE gen.build.refs
        stampOut == IF op = "toTiered" THEN nextStamp + NKeys ELSE nextStamp
        pinOn == CASE op = "pin" -> TRUE [] op = "unpin" -> FALSE [] OTHER -> gen.pin.on
        pinW == IF op = "pin" THEN snap.w ELSE gen.pin.w
        \* A live-head fork shares main's head (before H, which changes nothing else here).
        forkOn == CASE op = "fork" -> TRUE [] op = "unfork" -> FALSE [] OTHER -> gen.fork.on
        forkRes == IF op = "fork" THEN head.res ELSE gen.fork.res
        forkRefs0 == IF op = "fork" THEN head.refs ELSE gen.fork.refs
        forkW == IF op = "fork" THEN nextStamp ELSE gen.fork.w
        imgOn == CASE op = "image" -> TRUE [] op = "unimage" -> FALSE [] OTHER -> gen.img.on
        imgRefs0 == IF op = "image" THEN head.refs ELSE gen.img.refs
        \* §13.8: Tiered -> Memory hands the old Cold root to the queue.
        addMem == IF op = "toMemory" THEN {r \in {head.refs[x] : x \in Keys} \cup {head.u} : r.k = "C"} ELSE {}
        \* The graft supersedes the source: its old Cold base goes to the queue.
        \* Mutant graft_queues_pin also queues the dropped pin's frames as released,
        \* though main now names the ones the working map kept.
        addGraft == IF op = "graft"
                    THEN {r \in {head.refs[x] : x \in Keys} : r.k = "C"}
                         \cup (IF Mutant = "graft_queues_pin"
                               THEN {r \in RootRefs(gen.build) : r.k = "C"} ELSE {})
                    ELSE {}
        \* `delete_branch`: the child's released Cold roots no published holder shares.
        keepRefs == {hRefs0[x] : x \in Keys} \cup {uRef0}
                    \cup (IF buildOn THEN {buildRefs0[x] : x \in Keys} ELSE {})
                    \cup (IF pinOn THEN {gen.pin.refs[x] : x \in Keys} ELSE {})
                    \cup (IF imgOn THEN {imgRefs0[x] : x \in Keys} ELSE {})
        addFork == IF op = "unfork"
                   THEN {r \in {gen.fork.refs[x] : x \in Keys} : r.k = "C" /\ r \notin keepRefs}
                   ELSE {}
        added == addMem \cup addFork \cup addGraft
        qPart == gen.queue \cup added            \* installed rows plus this cut's added rows
        \* §13.6 "Tiered-idle cuts": no holder root (branch head, pin, import pin)
        \* has a Tiered descriptor, the candidate queue (installed rows and this cut's
        \* added rows) is empty. Mutant idle_predicts_drain is
        \* Unsound reading: idle when the drain is predicted to empty
        \* the queue (no added row and at most one installed row, free_budget 1),
        \* decided before the drain runs. Mutant idle_ignores_forks drops the child.
        queueEmpty == IF Mutant = "idle_predicts_drain"
                      THEN added = {} /\ Cardinality(gen.queue) <= 1
                      ELSE qPart = {}
        idleGen == /\ hRes # "T"
                   /\ (Mutant # "idle_ignores_pins" => ~pinOn)
                   /\ (Mutant # "idle_ignores_forks" => ~(forkOn /\ forkRes = "T"))
                   /\ queueEmpty
                   /\ ~buildOn
                   /\ ~imgOn
        v2164Idle == V2164 /\ idleGen
        \* count3157 (and the restart reading) drop an idle-advanced cursor at a non-idle cut.
        resetIdle == Rules \in {"count3157", "v2157_restart"} /\ ~idleGen
        cur0 == [p \in Packs |->
                    IF resetIdle /\ cursor[p].on /\ cursor[p].idle
                    THEN [cursor[p] EXCEPT !.rows = 0, !.known = 0, !.idle = FALSE]
                    ELSE cursor[p]]
        lookup == {hRefs0[x] : x \in Keys} \cup qPart
                  \cup (IF forkOn THEN {forkRefs0[x] : x \in Keys} ELSE {})
                  \cup (IF imgOn THEN {imgRefs0[x] : x \in Keys} ELSE {})
        Found(s) == {r \in lookup : r.k \in {"C", "H"} /\ RefStamp(r) = s}
        \* A PagePtr carries (pack, offset, len, checksum, stamp), never a PACK_INDEX row
        \* (§11 "Pages", AP20). So "behind the cursor" is decided by the cursor's offset,
        \* which only a reading probe knows (`known`).
        Behind(r) == cur0[r.p].on /\ r.i <= cur0[r.p].known
        Promote(r) ==
            IF r.k = "M" THEN r
            ELSE IF Found(RefStamp(r)) # {} THEN CHOOSE f \in Found(RefStamp(r)) : TRUE
            ELSE IF r.k = "H" THEN r
            ELSE IF r.p \in gen.listed /\ (Mutant = "inplace_behind_cursor" \/ ~Behind(r)) THEN r
            ELSE Hot(r.s)                         \* copied with its stamp (into the fresh pack)
        pinRefs1 == IF op = "pin" THEN [x \in Keys |-> Promote(snap.refs[x])] ELSE gen.pin.refs
        copyFault == op = "pin" /\ \E x \in Keys :
                        LET r == snap.refs[x] IN
                        r.k = "C" /\ Found(r.s) = {} /\ r.p \notin gen.listed /\ r.p \notin files
        roots1 == {hRefs0[x] : x \in Keys} \cup {uRef0}
                  \cup (IF buildOn THEN {buildRefs0[x] : x \in Keys} ELSE {})
                  \cup (IF pinOn THEN {pinRefs1[x] : x \in Keys} ELSE {})
                  \cup (IF forkOn THEN {forkRefs0[x] : x \in Keys} ELSE {})
                  \cup (IF imgOn THEN {imgRefs0[x] : x \in Keys} ELSE {})
        emitStamps == {RefStamp(r) : r \in {y \in roots1 : y.k = "H"}}
        emitSeq == Sorted(emitStamps)
        fresh == nextPack
        EmitIdx(s) == CHOOSE j \in 1..Len(emitSeq) : emitSeq[j] = s
        Seal(r) == IF r.k = "H" THEN Cold(fresh, EmitIdx(RefStamp(r)), RefStamp(r)) ELSE r
        hRefs2 == [x \in Keys |-> Seal(hRefs0[x])]
        pinRefs2 == [x \in Keys |-> Seal(pinRefs1[x])]
        forkRefs2 == [x \in Keys |-> Seal(forkRefs0[x])]
        uRef2 == Seal(uRef0)
        buildRefs2 == [x \in Keys |-> Seal(buildRefs0[x])]
        imgRefs2 == [x \in Keys |-> Seal(imgRefs0[x])]
        named == {hRefs2[x] : x \in Keys} \cup {uRef2}
                 \cup (IF buildOn THEN {buildRefs2[x] : x \in Keys} ELSE {})
                 \cup (IF pinOn THEN {pinRefs2[x] : x \in Keys} ELSE {})
                 \cup (IF forkOn THEN {forkRefs2[x] : x \in Keys} ELSE {})
                 \cup (IF imgOn THEN {imgRefs2[x] : x \in Keys} ELSE {})
                 \cup (IF Mutant = "probe_ignores_queue" THEN {} ELSE qPart)
        \* v2.164: an idle cut never installs a cursor (§13.6 "No cursor ever covers
        \* an unread prefix").
        cur1 == IF sel # 0 /\ ~v2164Idle
                THEN [cur0 EXCEPT ![sel] = [on |-> TRUE, rows |-> 0, known |-> 0, idle |-> FALSE]]
                ELSE cur0
        active == IF pg /\ ~v2164Idle THEN {p \in Packs : cur1[p].on} ELSE {}
        tp == IF active = {} THEN 0 ELSE MinOf(active)
        row == IF tp = 0 THEN 0 ELSE cur1[tp].rows + 1
        loc == IF tp = 0 THEN Mem ELSE Cold(tp, row, packRows[tp][row])
        matched == tp # 0 /\ ~idleGen /\ loc \in named   \* an idle step reads nothing
        copyRow == Len(emitSeq) + 1
        Move(r) == IF matched /\ r = loc THEN Cold(fresh, copyRow, loc.s) ELSE r
        hRefs3 == [x \in Keys |-> Move(hRefs2[x])]
        pinRefs3 == [x \in Keys |-> Move(pinRefs2[x])]
        forkRefs3 == [x \in Keys |-> Move(forkRefs2[x])]
        uRef3 == Move(uRef2)
        buildRefs3 == [x \in Keys |-> Move(buildRefs2[x])]
        imgRefs3 == [x \in Keys |-> Move(imgRefs2[x])]
        finishes == tp # 0 /\ row = Len(packRows[tp])
        idleRetired == IF pg /\ v2164Idle THEN IdleTake(gen.listed, cur0) ELSE {}
        eligible == {r \in gen.queue : Move(r) = r}
        drained == IF ~dr \/ eligible = {} THEN {} ELSE {CHOOSE r \in eligible : TRUE}
        queueOut == {Move(r) : r \in qPart} \ drained
        holderOut == {hRefs3[x] : x \in Keys} \cup {uRef3}
                     \cup (IF buildOn THEN {buildRefs3[x] : x \in Keys} ELSE {})
                     \cup (IF pinOn THEN {pinRefs3[x] : x \in Keys} ELSE {})
                     \cup (IF forkOn THEN {forkRefs3[x] : x \in Keys} ELSE {})
                     \cup (IF imgOn THEN {imgRefs3[x] : x \in Keys} ELSE {})
        \* A frame this cut's probe relocates is moved, not replaced (§13.6
        \* "Relocation moves cells"), so the old head is compared after Move.
        replaced == {r \in {gen.hrefs[x] : x \in Keys} \cup {gen.hu} :
                        r.k = "C" /\ Move(r) \notin holderOut /\ r \notin added}
        \* §13.6 "Deferred frees": a drain files the frame it reads as an edge the
        \* dropping branch replaced, and only sharing with a pin or fork diverts the
        \* kill (to a cell). No rule checks main's head, so a drained frame main
        \* names is filed too. The model's other holders (the build pin, the image)
        \* carry no watermark, so a frame they share stays unfiled.
        mainOut == {hRefs3[x] : x \in Keys} \cup {uRef3}
        \* Mutant build_replace_frees_shared: a build cut that replaces the pin
        \* releases every frame of the old pin, also those the new pin still names.
        freedPin == IF Mutant = "build_replace_frees_shared" /\ op = "build"
                    THEN {r \in RootRefs(gen.build) : r.k = "C"} ELSE {}
        killed == {r \in replaced : r \notin holderOut}
                  \cup {r \in drained : r \notin holderOut \ mainOut} \cup freedPin
        \* §13.6 "Filing a kill" against B_new: dead when no holder watermark is
        \* above the stamp, else into the newest holder's cell.
        wOld == Watermarks(gen.pin.on, gen.pin.w, gen.fork.on, gen.fork.w)
        wNew == Watermarks(pinOn, pinW, forkOn, forkW)
        filedCells == {[k |-> Max(wNew), p |-> r.p, s |-> r.s] :
                         r \in {y \in killed : \E w \in wNew : w > y.s}}
        filedDead == {y \in killed : ~\E w \in wNew : w > y.s}
        \* §13.6 "Dropping": a holder cell whose watermark left B moves to the next
        \* lower holder watermark j, or is dead when there is none or s >= j.
        Below(k) == {w \in wNew : w < k}
        dropDead == {c \in gen.cells : c.k \notin wNew /\ (Below(c.k) = {} \/ c.s >= Max(Below(c.k)))}
        dropMoved == {[c EXCEPT !.k = Max(Below(c.k))] :
                        c \in {d \in gen.cells : d.k \notin wNew /\ d \notin dropDead}}
        cellsDropped == {c \in gen.cells : c.k \in wNew} \cup dropMoved \cup filedCells
        \* §13.6 "Relocation moves cells": a moved frame's cells follow it.
        cellsMoved == {IF matched /\ c.p = loc.p /\ c.s = loc.s THEN [c EXCEPT !.p = fresh] ELSE c :
                         c \in cellsDropped}
        needFresh == emitStamps # {} \/ matched
        freshRows == emitSeq \o (IF matched THEN <<loc.s>> ELSE <<>>)
        DeadAt(p) == {r.s : r \in {y \in filedDead : y.p = p}} \cup {c.s : c \in {d \in dropDead : d.p = p}}
        live1 == [p \in Packs |->
                    IF needFresh /\ p = fresh THEN {freshRows[j] : j \in 1..Len(freshRows)}
                    ELSE {s \in gen.live[p] :
                            /\ s \notin DeadAt(p)
                            /\ ~(matched /\ loc.p = p /\ loc.s = s)}]
        zeroLive == IF Mutant = "zero_live_retires"
                    THEN {p \in gen.listed : gen.live[p] = {} /\ Len(packRows[p]) > 0}
                    ELSE {}
        retired == (IF finishes THEN {tp} ELSE {}) \cup idleRetired \cup zeroLive
        \* §13.6 "Probe completion and retirement" (and T8 step 7): the cut that
        \* retires a pack deletes every cell naming it. Mutant idle_keeps_cells skips
        \* the deletion at a Tiered-idle retirement.
        cellsOut == {c \in cellsMoved :
                        c.p \notin retired
                        \/ (Mutant = "idle_keeps_cells" /\ c.p \in idleRetired)}
        cur2 == [p \in Packs |->
                    IF p \in retired THEN NoCursor
                    ELSE IF p # tp THEN cur1[p]
                    ELSE IF idleGen THEN [cur1[p] EXCEPT !.rows = row, !.idle = TRUE]
                    ELSE [cur1[p] EXCEPT !.rows = row, !.known = row]]
        \* §13.6 "Progress": did this cut probe a row behind an installed cursor?
        rew == IF tp # 0 /\ cursor[tp].on /\ row <= cursor[tp].rows
               THEN (IF cursor[tp].idle THEN "idle" ELSE "other") ELSE "none"
        \* What the cut did, for the cover properties and IdleProgress.
        noRetire == pg /\ v2164Idle /\ gen.listed # {} /\ idleRetired = {}
        tags == (IF noRetire THEN {"idleNoRetire"} ELSE {})
                \cup (IF idleRetired # {} THEN {"idleRetire"} ELSE {})
                \cup (IF \E p \in idleRetired : ~cursor[p].on THEN {"idleUnselected"} ELSE {})
                \cup (IF \E p \in idleRetired : cursor[p].on THEN {"idleCursor"} ELSE {})
                \cup (IF \E c \in gen.cells : c.p \in idleRetired THEN {"idleCells"} ELSE {})
                \cup (IF ~pg /\ V2164 /\ idleGen /\ gen.listed # {} THEN {"idleDropped"} ELSE {})
                \cup (IF gen.queue # {} /\ queueOut = {} /\ ~idleGen THEN {"drainNotIdle"} ELSE {})
                \cup (IF ~dr /\ eligible # {} THEN {"drainSkipped"} ELSE {})
                \cup (IF addFork # {} THEN {"unforkQueued"} ELSE {})
                \cup (IF filedCells # {} THEN {"cellFiled"} ELSE {})
                \cup (IF dropMoved # {} THEN {"cellMoved"} ELSE {})
                \cup (IF idleGen /\ (pinOn \/ forkOn) /\ cellsOut # {} THEN {"idleHolderCells"} ELSE {})
                \cup (IF op = "build" /\ matched /\ loc = uRef2 THEN {"buildMovesU"} ELSE {})
                \cup (IF op = "graft" /\ \E r \in RootRefs(gen.build) : r.k = "C" /\ r \notin holderOut
                      THEN {"graftLeavesPinFrame"} ELSE {})
                \cup (IF op = "plain" /\ gen.build.on THEN {"orphanDropped"} ELSE {})
                \* v2.177: a pack that only a held capture's tail base still reaches
                \* (its primary Memory, the image released) leaves the list.
                \cup (IF snap.on /\ ~snap.expired /\ snap.prim = "M" /\ ~imgOn
                         /\ \E x \in Keys : snap.base[x].k = "C" /\ snap.base[x].p \in retired
                      THEN {"tailRetire"} ELSE {})
                \* Lane H: an in-place-edited Hot page is emitted by a cut.
                \cup (IF WithInPlace /\ (emitStamps \cap hot.edited # {})
                      THEN {"hotInPlaceCut"} ELSE {})
       IN
        /\ (needFresh => nextPack <= MaxPack)
        /\ (v2164Idle => sel = 0)
        /\ LET genOut == [hres |-> hRes, hrefs |-> hRefs3, hu |-> uRef3,
                          pin |-> IF pinOn THEN [on |-> TRUE, refs |-> pinRefs3, w |-> pinW] ELSE NoRoot,
                          queue |-> queueOut,
                          fork |-> IF forkOn THEN [on |-> TRUE, w |-> forkW, res |-> forkRes, refs |-> forkRefs3]
                                   ELSE NoFork,
                          build |-> IF buildOn THEN [on |-> TRUE, refs |-> buildRefs3, w |-> 0] ELSE NoRoot,
                          img |-> IF imgOn THEN [on |-> TRUE, refs |-> imgRefs3, w |-> 0] ELSE NoRoot,
                          cells |-> cellsOut,
                          \* Mutant build_unlisted: a build step's frames go into a pack outside the
                          \* cut's list.
                          listed |-> (gen.listed \ retired)
                                     \cup (IF needFresh /\ ~(Mutant = "build_unlisted" /\ op = "build")
                                           THEN {fresh} ELSE {}),
                          live |-> live1]
               headOut == [res |-> hRes, refs |-> hRefs3, u |-> uRef3]
               ackedOut == CASE op = "pin" -> acked \cup {"s"}
                             [] op = "unpin" -> acked \ {"s"}
                             [] OTHER -> acked
               pendingOut == IF op = "pin" THEN FALSE ELSE pending
               EmitVal(s) ==
                   IF \E r \in roots1 : r.k = "H" /\ r.p # 0 /\ hot.pages[r.p].stamp = s
                   THEN LET r == CHOOSE y \in roots1 : y.k = "H" /\ y.p # 0 /\ hot.pages[y.p].stamp = s
                        IN hot.pages[r.p].val
                   ELSE IF s >= nextStamp THEN s
                   ELSE hot.stampVals[s]
               freshVals == [j \in 1..Len(emitSeq) |-> EmitVal(emitSeq[j])]
                            \o (IF matched THEN <<hot.packVals[loc.p][loc.i]>> ELSE <<>>)
               stampValsOut == [s \in Stamps |->
                                   IF op = "toTiered" /\ s >= nextStamp /\ s < nextStamp + NKeys
                                   THEN s ELSE hot.stampVals[s]]
               headValsOut == CASE op = "toMemory" -> ZeroVals
                                [] op = "toTiered" -> [x \in Keys |-> nextStamp + x - 1]
                                [] OTHER -> hot.headVals
           IN /\ IF Tended
                 THEN /\ stg' = [on |-> TRUE, gen |-> genOut, head |-> headOut, from |-> head.refs,
                                 cursor |-> cur2, acked |-> ackedOut, pending |-> pendingOut]
                      /\ UNCHANGED <<gen, head, cursor, acked, pending>>
                      /\ hot' = IF WithInPlace
                                THEN [hot EXCEPT
                                        !.packVals = IF needFresh THEN [@ EXCEPT ![fresh] = freshVals] ELSE @,
                                        !.stgVals = hot.headVals,
                                        !.stampVals = stampValsOut]
                                ELSE hot
                 ELSE /\ gen' = genOut /\ head' = headOut /\ cursor' = cur2
                      /\ acked' = ackedOut /\ pending' = pendingOut /\ stg' = stg
                      /\ hot' = IF WithInPlace
                                THEN [hot EXCEPT
                                        !.pages = NormHot(hot.pages, headOut.refs, snap.on, snap.refs, FALSE, MemRefs),
                                        !.packVals = IF needFresh THEN [@ EXCEPT ![fresh] = freshVals] ELSE @,
                                        !.headVals = headValsOut,
                                        !.stampVals = stampValsOut]
                                ELSE hot
        \* After a build cut the build continues from the pin's tree as published.
        /\ bld' = CASE op = "build" -> [bld EXCEPT !.work = buildRefs3]
                   [] op = "graft" -> NoBuild
                   [] OTHER -> bld
        /\ packRows' = IF needFresh THEN [packRows EXCEPT ![fresh] = freshRows] ELSE packRows
        /\ files' = IF needFresh THEN files \cup {fresh} ELSE files
        /\ nextPack' = IF needFresh THEN nextPack + 1 ELSE nextPack
        /\ nextStamp' = stampOut
        /\ fault' = (fault \/ copyFault)
        /\ rewind' = rew
        /\ ev' = IF Track THEN tags ELSE (IF noRetire THEN {"idleNoRetire"} ELSE {})
        /\ UNCHANGED <<snap, export, crashes>>

\* "tend": the MANIFEST rename, then the install. The published generation is the
\* one planned at the pin. The re-base: a key the writer changed since the pin keeps
\* its newer ref; every other key takes the cut's.
TendPublish ==
    /\ stg.on
    /\ LET rebased == [x \in Keys |-> IF head.refs[x] # stg.from[x]
                                      THEN head.refs[x] ELSE stg.head.refs[x]]
       IN /\ gen' = stg.gen
          /\ head' = [stg.head EXCEPT !.refs = rebased]
          /\ cursor' = stg.cursor /\ acked' = stg.acked /\ pending' = stg.pending
          /\ stg' = NoStg
          /\ hot' = IF WithInPlace
                    THEN [hot EXCEPT
                            !.pages = NormHot(hot.pages, rebased, snap.on, snap.refs, FALSE, MemRefs),
                            !.headVals = IF stg.head.res = "M" THEN ZeroVals
                                         ELSE IF head.res = "M"
                                              THEN [x \in Keys |-> hot.packVals[stg.head.refs[x].p][stg.head.refs[x].i]]
                                              ELSE hot.headVals,
                            !.stgVals = ZeroVals]
                    ELSE hot
    /\ rewind' = "none" /\ ev' = {}
    /\ UNCHANGED <<packRows, files, nextPack, nextStamp, snap, export, bld, fault, crashes>>
-----------------------------------------------------------------------------
\* A hot Tiered build between its cuts (§13.10a "Hot Tiered builds"). Staging keeps
\* the head's map, so the untouched collection's staging root is remembered.
BeginBuild ==
    /\ WithBuild /\ ~bld.on /\ head.res = "T"
    /\ bld' = [on |-> TRUE, work |-> MemRefs, stage |-> head.u]
    /\ rewind' = "none" /\ ev' = {}
    /\ UNCHANGED <<head, gen, packRows, files, nextPack, nextStamp, cursor, snap, export, acked, pending, fault, stg, hot, crashes>>

\* A build step writes target row x as a Hot page with a writer stamp (one stamp
\* authority, v2.171), copying on write over the pin's tree.
BuildWrite(x) ==
    /\ bld.on /\ nextStamp <= MaxStamp
    /\ bld' = [bld EXCEPT !.work[x] = Hot(nextStamp)]
    /\ nextStamp' = nextStamp + 1
    /\ rewind' = "none" /\ ev' = {}
    /\ UNCHANGED <<head, gen, packRows, files, nextPack, cursor, snap, export, acked, pending, fault, stg, hot, crashes>>

\* The working map leaves a pin frame out: a chain's intermediate collection or a
\* scratch run that the next pin and the graft do not name.
BuildDrop(x) ==
    /\ bld.on /\ bld.work[x] # Mem
    /\ bld' = [bld EXCEPT !.work[x] = Mem]
    /\ rewind' = "none" /\ ev' = {}
    /\ UNCHANGED <<head, gen, packRows, files, nextPack, nextStamp, cursor, snap, export, acked, pending, fault, stg, hot, crashes>>

\* Every error return forgets the build and publishes nothing; a listed build pin
\* is now an orphan (§13.10a "Refusals").
BuildAbort ==
    /\ bld.on
    /\ bld' = NoBuild
    /\ rewind' = "none" /\ ev' = {}
    /\ UNCHANGED <<head, gen, packRows, files, nextPack, nextStamp, cursor, snap, export, acked, pending, fault, stg, hot, crashes>>

-----------------------------------------------------------------------------
\* AP16 Remove: delete a delisted pack's file once no lease names it. Under "tend"
\* a pack the planned cut lists (one it wrote) is not a candidate either: the
\* published generation does not list it yet.
\* Mutant retire_before_publish ("tend"): the removal reads the list of the planned
\* cut, so it deletes a pack that plan retires before its MANIFEST is published.
RemoveFile(p) ==
    /\ p \in files \ (IF Mutant = "retire_before_publish" /\ stg.on THEN stg.gen.listed
                      ELSE gen.listed \cup (IF stg.on THEN stg.gen.listed ELSE {}))
    /\ \/ Mutant = "remove_ignores_lease"
       \/ /\ ~(snap.on /\ p \in snap.leased)
          /\ ~(export.on /\ p \in export.lease)
    /\ files' = files \ {p}
    /\ rewind' = "none"
    \* v2.177: the file of an image-only pack goes once its capture has expired.
    /\ ev' = IF Track /\ snap.on /\ snap.expired /\ snap.prim = "M" /\ ~gen.img.on
                /\ \E x \in Keys : snap.base[x].k = "C" /\ snap.base[x].p = p
             THEN {"tailReclaim"} ELSE {}
    /\ UNCHANGED <<head, gen, packRows, nextPack, nextStamp, cursor, snap, export, bld, acked, pending, fault, stg, hot, crashes>>

\* §13.10a (v2.157, D-ZL-2): the export lease names every listed class-3/4 pack.
BeginExport ==
    /\ WithExport /\ ~export.on
    /\ LET lease == IF Mutant = "positive_live_lease"
                    THEN {p \in gen.listed : gen.live[p] # {}}
                    ELSE gen.listed
       IN export' = [on |-> TRUE, lease |-> lease, listed |-> gen.listed, copied |-> FALSE, image |-> {}]
    /\ rewind' = "none" /\ ev' = {}
    /\ UNCHANGED <<head, gen, packRows, files, nextPack, nextStamp, cursor, snap, bld, acked, pending, fault, stg, hot, crashes>>

\* The copy task copies each leased pack byte for byte while the store serves.
CopyDone ==
    /\ export.on /\ ~export.copied
    /\ export' = [export EXCEPT !.copied = TRUE, !.image = export.lease \cap files]
    /\ rewind' = "none" /\ ev' = {}
    /\ UNCHANGED <<head, gen, packRows, files, nextPack, nextStamp, cursor, snap, bld, acked, pending, fault, stg, hot, crashes>>

ReleaseExport ==
    /\ export.on /\ export.copied
    /\ export' = [on |-> FALSE, lease |-> {}, listed |-> {}, copied |-> FALSE, image |-> {}]
    /\ rewind' = "none" /\ ev' = {}
    /\ UNCHANGED <<head, gen, packRows, files, nextPack, nextStamp, cursor, snap, bld, acked, pending, fault, stg, hot, crashes>>

\* Crash and reopen: writer memory is lost (cursors, Snapshots and their leases,
\* the export attempt, a hot build; a listed build pin is an orphan). Open removes
\* unrooted packs after replay (§3.5, AP21). This Tiered projection writes Hot
\* journal values only; DirectSpec exercises nonempty journal roots. The head's commits are in the journal and come
\* back through replay (§13.7).
Crash ==
    /\ crashes < MaxCrash
    /\ crashes' = crashes + 1
    /\ cursor' = [p \in Packs |-> NoCursor]
    /\ snap' = NoSnap
    /\ export' = [on |-> FALSE, lease |-> {}, listed |-> {}, copied |-> FALSE, image |-> {}]
    /\ bld' = NoBuild
    /\ pending' = FALSE
    /\ files' = files \cap gen.listed
    /\ rewind' = "none" /\ ev' = {}
    /\ stg' = NoStg
    /\ hot' = IF WithInPlace
              THEN [hot EXCEPT
                      !.pages = NormHot(hot.pages, head.refs, FALSE, MemRefs, FALSE, MemRefs),
                      !.snapVals = ZeroVals,
                      !.stgVals = ZeroVals]
              ELSE hot
    /\ UNCHANGED <<head, gen, packRows, nextPack, nextStamp, acked, fault>>

Next ==
    \/ \E x \in Keys : Write(x) \/ WriteInPlace(x)
    \/ Capture
    \/ DropSnap
    \/ Expire
    \/ BeginBuild
    \/ \E x \in Keys : BuildWrite(x) \/ BuildDrop(x)
    \/ BuildAbort
    \/ RequestPin
    \/ \E op \in Ops, sel \in {0} \cup Packs, dr \in BOOLEAN, pg \in BOOLEAN : Cut(op, sel, dr, pg)
    \/ TendPublish
    \/ \E p \in Packs : RemoveFile(p)
    \/ BeginExport
    \/ CopyDone
    \/ ReleaseExport
    \/ Crash

Spec == Init /\ [][Next]_vars

-----------------------------------------------------------------------------
\* Safety invariants. README.md maps each to its STORE-SPEC section.

\* R1 (§13.6 "The probe", §13.5 step 2 "Resolution frees nothing", §1.9): every
\* frame a durable holder names (head, pin or fork, queue row) is in a
\* listed pack whose file exists, at the row that holds its stamp.
RetainReachable ==
    \A r \in DurableColdRefs(gen) :
        /\ r.p \in gen.listed
        /\ r.p \in files
        /\ r.i \in 1..Len(packRows[r.p])
        /\ packRows[r.p][r.i] = r.s

\* R2 (§13.5 holder leases, AP16 Remove): an open reader's frames stay readable,
\* and a promotion never reads a removed frame.
\* v2.177: a live capture's tail base is covered exactly as its primary; an expired
\* capture answers Reclaimed(floor) and is owed nothing.
SnapReadable ==
    /\ ~fault
    /\ (snap.on /\ ~snap.expired) =>
          \A x \in Keys : /\ snap.refs[x].k = "C" => snap.refs[x].p \in files
                         /\ snap.base[x].k = "C" => snap.base[x].p \in files

\* R3 (§13.10a v2.157): every pack the copied MANIFEST lists is in the image.
ImageComplete == export.copied => export.listed \subseteq export.image

\* R4 (§1.9, §3.5 step 6): an acknowledged pin survives every crash.
AckedDurable == \A n \in acked : gen.pin.on

\* P1 (§13.6 "Tiered-idle cuts", I-TI): a Tiered-idle generation reaches no class-3/4 frame.
IdleReachesNoFrame == IsIdleGen(gen) => DurableColdRefs(gen) = {}

\* P2 (§13.6 "A probe across cuts"): no participating root of the published
\* generation names a frame before an unfinished compaction probe's cursor.
ProbeClaim ==
    \A p \in Packs : cursor[p].on =>
        \A r \in DurableColdRefs(gen) : r.p = p => r.i > cursor[p].rows

\* P3 (§13.6 "Progress"): only a crash or a compact_ratio reselection resets a
\* cursor. count3157 adds a third reset, an idle-advanced cursor at a non-idle cut.
Progress == rewind = "none" \/ (Rules = "count3157" /\ rewind = "idle")

\* TEND-5 (§4.4 invariant 2): retirement follows a durable MANIFEST publish. A
\* pack's file goes only after a published generation stops listing it.
ListedKept == gen.listed \subseteq files

\* Witnesses for "tend" (cover runs): a write lands while a planned cut waits for
\* its publish; a planned cut that retires a pack is staged under such a write;
\* the re-base meets a key both the cut and a later write changed. The re-base is
\* exercised here and not checked: no invariant reads the head's refs.
NoTendWrite == ~(stg.on /\ head.refs # stg.from)
NoTendRetire == ~(stg.on /\ (gen.listed \ stg.gen.listed) # {} /\ head.refs # stg.from)
NoTendRebase == ~(stg.on /\ \E x \in Keys : head.refs[x] # stg.from[x] /\ stg.head.refs[x] # stg.from[x])

\* P4 (§13.6 "Probe completion and retirement", "A Tiered-idle cut decides whole
\* packs", T8 step 7): no lineage cell names a pack that has left the list. A cut
\* that retires a pack deletes its cells; one that kept them would later subtract
\* from a pack nothing lists.
CellsListed == \A c \in gen.cells : c.p \in gen.listed

\* P6 (§13.6 "Deadlist cells", "Filing a kill", "Dropping"; §13.10a "Hot Tiered
\* builds"): `live` covers its cells and the frames no drift may under-count. A cell
\* holds "payload bytes of killed frames ... in `live`'s unit ... that a holder may
\* still reach", so its frame has not left `live`; a frame "leaves `live` on one
\* chain at most", and "if the parent's head still reaches it, it is in `live`".
\* The build pin "shares no page with main" and "is never promoted", so it is not
\* the historical pin of the under-count drift ("What drifts"), and no rule kills
\* a frame it names. Pins and the image are left out: a promotion's copies and a
\* pin landing behind filed kills are the spec's known under-counts.
LiveCoversCells ==
    /\ \A c \in gen.cells : c.s \in gen.live[c.p]
    /\ \A r \in {gen.hrefs[x] : x \in Keys} \cup {gen.hu} \cup RootRefs(gen.fork) \cup RootRefs(gen.build) :
          r.k = "C" => r.s \in gen.live[r.p]

\* P5 (§13.6 "Progress", v2.164): a Tiered-idle cut that keeps its
\* progress and lists a class-3/4 pack retires at least one, selected or not.
IdleProgress == ~V2164 \/ "idleNoRetire" \notin ev

\* (AP6, AP10, TEND-5): Tiered Hot in-place edit safety invariants.
\* Every live Snapshot reads the exact values captured when it was taken.
HotSnapStable ==
    ~WithInPlace \/ ~snap.on \/
    \A x \in Keys :
        /\ (snap.refs[x].k = "H" => hot.pages[snap.refs[x].p].val = hot.snapVals[x])
        /\ ((~snap.expired /\ snap.refs[x].k = "C") =>
                hot.packVals[snap.refs[x].p][snap.refs[x].i] = hot.snapVals[x])

\* Main's Tiered head always reads the latest committed value for every key.
HotHeadExact ==
    ~WithInPlace \/ head.res # "T" \/
    \A x \in Keys : RefVal(head.refs[x]) = hot.headVals[x]

\* Every live Hot page and every emitted pack frame agrees on the one value
\* bound to its stamp (AP6).
HotStampFunctional ==
    ~WithInPlace \/
    /\ \A id \in HotIds :
        hot.pages[id].stamp # 0 => hot.pages[id].val = hot.stampVals[hot.pages[id].stamp]
    /\ \A p \in Packs : \A j \in 1..Len(packRows[p]) :
        hot.packVals[p][j] = hot.stampVals[packRows[p][j]]

\* Under "tend", every Hot page pinned in stg.from keeps its pin-time value and stamp.
HotTendPinned ==
    ~WithInPlace \/ ~stg.on \/
    \A x \in Keys :
        stg.from[x].k = "H" =>
            /\ hot.pages[stg.from[x].p].val = hot.stgVals[x]
            /\ hot.pages[stg.from[x].p].stamp = stg.from[x].s

-----------------------------------------------------------------------------
\* Reachability witnesses. check_proofs.py requires TLC to violate each one: a
\* violation is a trace in which the behaviour happens, so the fold is not vacuous.
NoIdleRetire        == "idleRetire" \notin ev        \* an idle cut retires a pack whole
NoIdleUnselected    == "idleUnselected" \notin ev    \* ... one no probe selected (v2.164, F2)
NoIdleCursor        == "idleCursor" \notin ev        \* ... one a reading probe had a cursor in
NoIdleCells         == "idleCells" \notin ev         \* ... one lineage cells named (F3)
NoIdleHolderCells   == "idleHolderCells" \notin ev   \* an idle generation with a holder and cells (F3)
NoIdleDropped       == "idleDropped" \notin ev       \* a refused idle step retires nothing
NoDrainNotIdle      == "drainNotIdle" \notin ev      \* the drain empties the queue at a non-idle cut (F1)
NoDrainSkipped      == "drainSkipped" \notin ev      \* the drain does not run (F2)
NoUnforkQueued      == "unforkQueued" \notin ev      \* delete_branch hands Cold roots to the queue
NoCellFiled         == "cellFiled" \notin ev         \* a kill is filed into a holder cell
NoCellMoved         == "cellMoved" \notin ev         \* a dropped boundary moves a cell down
NoBuildMovesU       == "buildMovesU" \notin ev       \* a build cut's probe relocates untouched U
NoGraftLeavesPinFrame == "graftLeavesPinFrame" \notin ev \* the graft leaves a pin frame unnamed
NoOrphanDropped     == "orphanDropped" \notin ev     \* a holder-free cut drops an orphan build pin
NoTailRetire        == "tailRetire" \notin ev        \* an image-only pack a live capture reaches retires
NoTailReclaim       == "tailReclaim" \notin ev       \* ... and its file goes after the capture expires
NoHotInPlace        == "hotInPlace" \notin ev        \* Lane H: uniquely owned Tiered Hot page edited in place
NoHotCowOnSnap      == "hotCowSnap" \notin ev        \* Lane H: Snapshot-shared Tiered Hot page copied on write
NoHotInPlaceThenCut == "hotInPlaceCut" \notin ev     \* Lane H: in-place-edited Hot page emitted by a cut
NoHotCowOnTend      == "hotCowTend" \notin ev        \* Lane H: tend-pinned Tiered Hot page copied on write

=============================================================================
