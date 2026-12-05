---------------------------- MODULE StoreInPlace ----------------------------
(*
 * Bounded model of the writer's in-place page edit (STORE-SPEC AP6, AP10) beside
 * held Snapshots and the tended cut (AP16, TEND-5), for S4 throughput.
 *
 * One branch: a root page over NSlots leaves. A page carries a stamp and its
 * content. A share is an edge: the head holder, a held Snapshot and a cut in
 * flight each hold a root, and a root holds each of its leaves. Share counts
 * are derived from those edges, so they cannot drift from them. Operation k
 * writes the value k into one slot.
 *
 * U1 (writer-owned pages): a page's content changes only while every share on
 * the path from the head holder to it is held once, and the page and each
 * ancestor take a fresh stamp before a cut captures its watermark or a
 * Snapshot is sealed. One step here is one uninterrupted hold.
 * S1 (seal before apply): the seal decision for a group is final before the
 * first apply of the next group. A group is one operation.
 *
 * The cut writes a record only for a stamp that has none and skips the whole
 * subtree under a recorded stamp (AP16). Recovery loads the cut's root and
 * replays the journal above the cut's watermark.
 *
 * TEND-5: the cut runs as `tend` quanta. The pin (CutBegin) takes a root share
 * and the watermark. Each plan quantum (PlanStep) plans one page of the pinned
 * tree into a volatile plan while the writer keeps committing. The publish
 * (CutInstall) adds the plan to the record map and moves the watermark in one
 * step. A crash drops the pin and the plan. TEND-6: a commit that finds the
 * journal above the installed watermark at HighWater operations waits while
 * `tend` runs; it never stages first.
 *
 * A head directory binding names a leaf and the stamp it had when bound, and
 * holds no share. The writer uses it only when the leaf the head's root
 * reaches carries that stamp, and walks otherwise. The comparison is with the
 * head's tree: a leaf the head copied away from keeps its stamp for as long as
 * a Snapshot holds it. Every copy leaves its binding stale, the worst case.
 *)
EXTENDS Naturals, Sequences, FiniteSets, TLC

CONSTANTS NSlots, MaxOps, MaxSnaps, MaxCrash, Mutant

Slots == 1..NSlots
RootId == NSlots + 1
\* The head, each Snapshot and the cut in flight reach at most NSlots + 1 pages.
Ids == 1..((NSlots + 1) * (MaxSnaps + 2))

VARIABLES
    pages,    \* page id -> [stamp, leaf, val, kids]; stamp 0 is a free id
    head,     \* the head's root page (0 while closed)
    snaps,    \* held Snapshots: [root, ver], sealed for version ver
    cut,      \* the cut in flight: its root share and watermark (root 0: none)
    bind,     \* slot -> the head directory binding [page, stamp] (page 0: none)
    pend,     \* the staged operation not yet applied (0: none)
    owed,     \* restamp_after_release only: the slot whose restamp is owed
    due,      \* the version whose seal decision is not final (0: final)
    up,       \* the Store is open
    next,     \* the next stamp
    recs,     \* the cut's record map: stamp -> [leaf, val, kids as stamps]
    cutRoot,  \* the root stamp the installed cut names
    cutAt,    \* the installed cut's watermark: operations 1..cutAt are in it
    log,      \* the journal: log[k] is the slot operation k writes
    low,      \* operations 1..low are retired from the journal
    plan,     \* the cut's plan so far: stamp -> record (volatile)
    crashes

vars == <<pages, head, snaps, cut, bind, pend, owed, due, up, next, recs, cutRoot, cutAt,
          log, low, plan, crashes>>

NoKids == [i \in Slots |-> 0]
Free == [stamp |-> 0, leaf |-> TRUE, val |-> 0, kids |-> NoKids]
Leaf(s, v) == [stamp |-> s, leaf |-> TRUE, val |-> v, kids |-> NoKids]
Root(s, k) == [stamp |-> s, leaf |-> FALSE, val |-> 0, kids |-> k]
NoCut == [root |-> 0, at |-> 0, stamp |-> 0]
NoBind == [page |-> 0, stamp |-> 0]
NoPlan == [s \in {} |-> 0]
\* TEND-6's high-water mark: journal operations above the installed watermark.
HighWater == 2

Min(S) == CHOOSE n \in S : \A m \in S : n <= m
Max(S) == CHOOSE n \in S : \A m \in S : m <= n

Roots(h, sn, c) == ({h} \cup {s.root : s \in sn} \cup {c.root}) \ {0}
Reach(pg, rs) == rs \cup {pg[r].kids[i] : r \in rs, i \in Slots}
\* A page no holder reaches is freed.
Norm(pg, rs) == [p \in Ids |-> IF p \in Reach(pg, rs) THEN pg[p] ELSE Free]

\* The share count of a page: one per edge into it.
Shares(p) ==
    (IF head = p THEN 1 ELSE 0) + Cardinality({s \in snaps : s.root = p})
    + (IF cut.root = p THEN 1 ELSE 0)
    + Cardinality({r \in Roots(head, snaps, cut) : \E i \in Slots : pages[r].kids[i] = p})

\* The journal's meaning: the state after operations 1..v, and the state the
\* installed cut and the journal above its watermark recover.
Writes(i, from, to) == {k \in from..to : log[k] = i}
State(v) == [i \in Slots |-> IF Writes(i, 1, v) = {} THEN 0 ELSE Max(Writes(i, 1, v))]
CutImage == [i \in Slots |-> recs[recs[cutRoot].kids[i]].val]
Durable == [i \in Slots |-> IF Writes(i, cutAt + 1, Len(log)) = {} THEN CutImage[i]
                            ELSE Max(Writes(i, cutAt + 1, Len(log)))]
Applied == IF pend = 0 THEN Len(log) ELSE pend - 1
Over == Len(log) - cutAt >= HighWater

Init ==
    /\ pages = [p \in Ids |-> IF p \in Slots THEN Leaf(p, 0)
                              ELSE IF p = RootId THEN Root(RootId, [i \in Slots |-> i]) ELSE Free]
    /\ head = RootId /\ snaps = {} /\ cut = NoCut /\ bind = [i \in Slots |-> NoBind]
    /\ pend = 0 /\ owed = 0 /\ due = 0 /\ up = TRUE /\ next = RootId + 1
    /\ recs = [s \in 1..RootId |-> IF s \in Slots THEN [leaf |-> TRUE, val |-> 0, kids |-> NoKids]
                                   ELSE [leaf |-> FALSE, val |-> 0, kids |-> [i \in Slots |-> i]]]
    /\ cutRoot = RootId /\ cutAt = 0 /\ log = <<>> /\ low = 0 /\ plan = NoPlan /\ crashes = 0

\* The commit frame reaches the journal before the apply. Above the high-water
\* mark the commit waits for `tend` (TEND-6).
Stage(i) ==
    /\ up /\ pend = 0 /\ owed = 0 /\ Len(log) < MaxOps /\ ~Over
    /\ log' = Append(log, i) /\ pend' = Len(log) + 1
    /\ UNCHANGED <<pages, head, snaps, cut, bind, owed, due, up, next, recs, cutRoot, cutAt,
                   low, plan, crashes>>

\* The leaf the writer edits for slot i.
\* Mutant stale_binding_unchecked: a binding is used without its stamp check.
Target(i) ==
    LET walk == pages[head].kids[i]
        b == bind[i]
    IN IF b.page = 0 THEN walk
       ELSE IF Mutant = "stale_binding_unchecked"
            THEN IF pages[b.page].stamp # 0 /\ pages[b.page].leaf THEN b.page ELSE walk
            ELSE IF b.stamp = pages[walk].stamp THEN b.page ELSE walk

\* Mutant leaf_only_unique: the check reads the leaf's count alone.
PathUnique(l) == (Mutant = "leaf_only_unique" \/ Shares(head) = 1) /\ Shares(l) = 1

\* Mutant seal_after_next_apply: an apply runs while a seal is still owed.
SealFinal == due = 0 \/ Mutant = "seal_after_next_apply"

\* Mutant restamp_after_release: the edit ends its hold with the old stamps and
\* restamps in a later step, so a cut or a seal can come between.
\* Mutant ancestor_keeps_stamp: the leaf is restamped and the root is not.
InPlaceEdit ==
    /\ up /\ pend # 0 /\ owed = 0 /\ SealFinal
    /\ LET i == log[pend]
           l == Target(i)
           late == Mutant = "restamp_after_release"
           keep == Mutant = "ancestor_keeps_stamp"
           ls == IF late THEN pages[l].stamp ELSE next
       IN /\ PathUnique(l)
          /\ pages' = [pages EXCEPT ![l] = Leaf(ls, pend),
                                    ![head].stamp = IF late \/ keep THEN @ ELSE next + 1]
          /\ bind' = [bind EXCEPT ![i] = [page |-> l, stamp |-> ls]]
          /\ next' = IF late THEN next ELSE IF keep THEN next + 1 ELSE next + 2
          /\ owed' = IF late THEN i ELSE 0
    /\ due' = IF due = 0 THEN pend ELSE due
    /\ pend' = 0
    /\ UNCHANGED <<head, snaps, cut, up, recs, cutRoot, cutAt, log, low, plan, crashes>>

InPlaceRestamp ==
    /\ up /\ owed # 0
    /\ pages' = [pages EXCEPT ![pages[head].kids[owed]].stamp = next, ![head].stamp = next + 1]
    /\ next' = next + 2 /\ owed' = 0
    /\ UNCHANGED <<head, snaps, cut, bind, pend, due, up, recs, cutRoot, cutAt, log, low, plan,
                   crashes>>

ApplyInPlace == InPlaceEdit \/ InPlaceRestamp

\* The writer copies from the first shared level down (AP10). A shared root is
\* copied with the leaf. Under a root held once the leaf alone is copied and
\* the root is edited in place.
ApplyCopy ==
    /\ up /\ pend # 0 /\ owed = 0 /\ SealFinal
    /\ LET i == log[pend]
           free == {p \in Ids : pages[p].stamp = 0}
           nl == Min(free)
           nr == Min(free \ {nl})
           kids == [pages[head].kids EXCEPT ![i] = nl]
           keep == Mutant = "ancestor_keeps_stamp"
       IN /\ ~PathUnique(Target(i))
          /\ IF Shares(head) > 1
             THEN /\ head' = nr
                  /\ pages' = Norm([pages EXCEPT ![nl] = Leaf(next, pend),
                                                 ![nr] = Root(next + 1, kids)],
                                   Roots(nr, snaps, cut))
                  /\ next' = next + 2
             ELSE /\ head' = head
                  /\ pages' = Norm([pages EXCEPT ![nl] = Leaf(next, pend),
                                                 ![head] = Root(IF keep THEN pages[head].stamp
                                                                ELSE next + 1, kids)],
                                   Roots(head, snaps, cut))
                  /\ next' = IF keep THEN next + 1 ELSE next + 2
    /\ due' = IF due = 0 THEN pend ELSE due
    /\ pend' = 0
    /\ UNCHANGED <<snaps, cut, bind, owed, up, recs, cutRoot, cutAt, log, low, plan, crashes>>

\* The seal decision for version `due`: share the head's root, or decline.
Seal ==
    /\ up /\ due # 0
    /\ \/ /\ Cardinality(snaps) < MaxSnaps
          /\ snaps' = snaps \cup {[root |-> head, ver |-> due]}
       \/ snaps' = snaps
    /\ due' = 0
    /\ UNCHANGED <<pages, head, cut, bind, pend, owed, up, next, recs, cutRoot, cutAt, log, low,
                   plan, crashes>>

DropSnapshot(s) ==
    /\ up /\ s \in snaps
    /\ snaps' = snaps \ {s}
    /\ pages' = Norm(pages, Roots(head, snaps', cut))
    /\ UNCHANGED <<head, cut, bind, pend, owed, due, up, next, recs, cutRoot, cutAt, log, low,
                   plan, crashes>>

\* Mutant backpressure_blocks_tend: `tend` defers to a commit waiting on the
\* high-water mark, so neither runs.
TendGate == Mutant # "backpressure_blocks_tend" \/ ~Over

\* The cut's pin (TEND-5): a `tend` quantum takes a root share and the
\* watermark, and the writer continues.
CutBegin ==
    /\ up /\ TendGate /\ cut.root = 0 /\ Applied > cutAt
    /\ cut' = [root |-> head, at |-> Applied, stamp |-> pages[head].stamp]
    /\ UNCHANGED <<pages, head, snaps, bind, pend, owed, due, up, next, recs, cutRoot, cutAt, log,
                   low, plan, crashes>>

RecOf(p) == [leaf |-> pages[p].leaf, val |-> pages[p].val,
             kids |-> [i \in Slots |-> IF pages[p].leaf THEN 0 ELSE pages[pages[p].kids[i]].stamp]]

\* The root the plan reads. Mutant plan_reads_live_root: the head's root.
PlanRoot == IF Mutant = "plan_reads_live_root" THEN head ELSE cut.root

\* The pages the cut still has to plan: none under a recorded root, else the
\* root and each child whose stamp has no record and is not yet planned.
Todo ==
    LET r == PlanRoot
        known == DOMAIN recs \cup DOMAIN plan
    IN IF pages[r].stamp \in DOMAIN recs THEN {}
       ELSE {p \in {r} \cup {pages[r].kids[i] : i \in Slots} : pages[p].stamp \notin known}

\* One plan quantum: one page of the pinned tree, while commits continue.
PlanStep ==
    /\ up /\ TendGate /\ cut.root # 0
    /\ \E p \in Todo : plan' = plan @@ (pages[p].stamp :> RecOf(p))
    /\ UNCHANGED <<pages, head, snaps, cut, bind, pend, owed, due, up, next, recs, cutRoot, cutAt,
                   log, low, crashes>>

\* The publish: the plan joins the record map and the watermark moves, in one
\* step (the MANIFEST rename).
CutInstall ==
    /\ up /\ TendGate /\ cut.root # 0 /\ Todo = {}
    /\ recs' = [s \in DOMAIN recs \cup DOMAIN plan |->
                   IF s \in DOMAIN recs THEN recs[s] ELSE plan[s]]
    /\ cutRoot' = pages[PlanRoot].stamp
    /\ cutAt' = cut.at /\ cut' = NoCut /\ plan' = NoPlan
    /\ pages' = Norm(pages, Roots(head, snaps, NoCut))
    /\ UNCHANGED <<head, snaps, bind, pend, owed, due, up, next, log, low, crashes>>

\* The journal below the installed cut's watermark retires.
\* Mutant journal_retires_at_pin: it retires up to the pinned watermark of the
\* cut in flight, before the publish.
RetireSegment ==
    LET to == IF Mutant = "journal_retires_at_pin" /\ cut.root # 0 THEN cut.at ELSE cutAt
    IN /\ up /\ low < to
       /\ low' = to
       /\ UNCHANGED <<pages, head, snaps, cut, bind, pend, owed, due, up, next, recs, cutRoot,
                      cutAt, log, plan, crashes>>

Tend == CutBegin \/ PlanStep \/ CutInstall

\* A crash keeps the record map, the installed cut and the journal, and drops
\* the cut's pin and plan.
Crash ==
    /\ up /\ crashes < MaxCrash
    /\ pages' = [p \in Ids |-> Free] /\ head' = 0 /\ snaps' = {} /\ cut' = NoCut
    /\ bind' = [i \in Slots |-> NoBind] /\ pend' = 0 /\ owed' = 0 /\ due' = 0 /\ up' = FALSE
    /\ plan' = NoPlan
    /\ crashes' = crashes + 1
    /\ UNCHANGED <<next, recs, cutRoot, cutAt, log, low>>

\* Recovery loads the installed cut and replays the journal above its
\* watermark. A replayed leaf and the root take fresh stamps.
Recover ==
    /\ ~up
    /\ LET touched == {i \in Slots : Writes(i, cutAt + 1, Len(log)) # {}}
           stamp(i) == IF i \in touched THEN next + Cardinality({j \in touched : j < i})
                       ELSE recs[cutRoot].kids[i]
       IN /\ pages' = [p \in Ids |->
                         IF p \in Slots THEN Leaf(stamp(p), Durable[p])
                         ELSE IF p = RootId
                              THEN Root(IF touched = {} THEN cutRoot ELSE next + Cardinality(touched),
                                        [i \in Slots |-> i])
                              ELSE Free]
          /\ next' = IF touched = {} THEN next ELSE next + Cardinality(touched) + 1
    /\ head' = RootId /\ up' = TRUE /\ due' = Len(log)
    /\ UNCHANGED <<snaps, cut, bind, pend, owed, recs, cutRoot, cutAt, log, low, plan, crashes>>

Next ==
    \/ \E i \in Slots : Stage(i)
    \/ ApplyInPlace \/ ApplyCopy \/ Seal
    \/ \E s \in snaps : DropSnapshot(s)
    \/ Tend \/ RetireSegment \/ Crash \/ Recover

\* `tend` and recovery are weakly fair (TEND-1: the owner's loop calls `tend`
\* whenever its debt is not idle).
Spec == Init /\ [][Next]_vars /\ WF_vars(Tend) /\ WF_vars(Recover)

\* A held Snapshot reads the state of the version it was sealed for.
SnapshotStable ==
    \A s \in snaps : [i \in Slots |-> pages[pages[s.root].kids[i]].val] = State(s.ver)

Deep(p) == [leaf |-> pages[p].leaf,
            vals |-> [i \in Slots |-> IF pages[p].leaf THEN pages[p].val
                                      ELSE pages[pages[p].kids[i]].val]]
DeepRec(s) == [leaf |-> recs[s].leaf,
               vals |-> [i \in Slots |-> IF recs[s].leaf THEN recs[s].val
                                         ELSE recs[recs[s].kids[i]].val]]

\* A stamp names one content: among the pages a holder reaches, and between
\* such a page and the record a cut wrote under its stamp.
StampFunctional ==
    LET live == Reach(pages, Roots(head, snaps, cut))
    IN /\ \A p, q \in live : pages[p].stamp = pages[q].stamp => Deep(p) = Deep(q)
       /\ \A p \in live : pages[p].stamp \in DOMAIN recs => Deep(p) = DeepRec(pages[p].stamp)

\* U1: the background writer keeps the restamped root and reads exactly the
\* contents at the captured watermark, even while the head applies more edits.
CutSnapshotStable ==
    cut.root = 0 \/ (pages[cut.root].stamp = cut.stamp /\ Deep(cut.root).vals = State(cut.at))

\* The installed cut and the retained journal recover every journaled operation.
CutComplete == low <= cutAt /\ Durable = State(Len(log))

\* TEND-5 (§4.4 invariant 1): a commit made between plan quanta is in the
\* planned cut only if it is in the pinned base. Every planned record is the
\* record of a page the pin reaches, and no planned leaf holds an operation
\* above the pinned watermark.
PlanPinned ==
    \A s \in DOMAIN plan :
        /\ cut.root # 0
        /\ \E p \in Reach(pages, {cut.root}) : pages[p].stamp = s /\ RecOf(p) = plan[s]
        /\ plan[s].leaf => plan[s].val <= cut.at

\* §4.4 invariant 3: a crash at any plan stage recovers the pre-cut state with
\* the journal intact. The journal above the installed watermark is never
\* retired, and a crashed Store holds no pin and no plan, so recovery reads only
\* the installed cut and that journal.
PlanCrashRecovers ==
    /\ low <= cutAt
    /\ ~up => (cut = NoCut /\ plan = NoPlan /\ Durable = State(Len(log)))

\* §4.4 invariant 5: backpressure never blocks the `tend` that relieves it.
TendRelieves == (up /\ Over) => ENABLED Tend

\* §4.4 invariant 4: under fair `tend`, a due cut eventually publishes.
CutPublishes == \A k \in 1..MaxOps : (up /\ Applied >= k) ~> (cutAt >= k)

=============================================================================
