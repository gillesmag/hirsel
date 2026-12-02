---------------------------- MODULE StoreInPlace ----------------------------
(*
 * Bounded model of the writer's in-place page edit (STORE-SPEC AP6, AP10) beside
 * held Snapshots and the paused cut (AP16), for S4 throughput.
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
 * A head directory binding names a leaf and the stamp it had when bound, and
 * holds no share. The writer uses it only when the leaf the head's root
 * reaches carries that stamp, and walks otherwise. The comparison is with the
 * head's tree: a leaf the head copied away from keeps its stamp for as long as
 * a Snapshot holds it. Every copy leaves its binding stale, the worst case.
 *)
EXTENDS Naturals, Sequences, FiniteSets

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
    crashes

vars == <<pages, head, snaps, cut, bind, pend, owed, due, up, next, recs, cutRoot, cutAt,
          log, low, crashes>>

NoKids == [i \in Slots |-> 0]
Free == [stamp |-> 0, leaf |-> TRUE, val |-> 0, kids |-> NoKids]
Leaf(s, v) == [stamp |-> s, leaf |-> TRUE, val |-> v, kids |-> NoKids]
Root(s, k) == [stamp |-> s, leaf |-> FALSE, val |-> 0, kids |-> k]
NoCut == [root |-> 0, at |-> 0, stamp |-> 0]
NoBind == [page |-> 0, stamp |-> 0]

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

Init ==
    /\ pages = [p \in Ids |-> IF p \in Slots THEN Leaf(p, 0)
                              ELSE IF p = RootId THEN Root(RootId, [i \in Slots |-> i]) ELSE Free]
    /\ head = RootId /\ snaps = {} /\ cut = NoCut /\ bind = [i \in Slots |-> NoBind]
    /\ pend = 0 /\ owed = 0 /\ due = 0 /\ up = TRUE /\ next = RootId + 1
    /\ recs = [s \in 1..RootId |-> IF s \in Slots THEN [leaf |-> TRUE, val |-> 0, kids |-> NoKids]
                                   ELSE [leaf |-> FALSE, val |-> 0, kids |-> [i \in Slots |-> i]]]
    /\ cutRoot = RootId /\ cutAt = 0 /\ log = <<>> /\ low = 0 /\ crashes = 0

\* The commit frame reaches the journal before the apply.
Stage(i) ==
    /\ up /\ pend = 0 /\ owed = 0 /\ Len(log) < MaxOps
    /\ log' = Append(log, i) /\ pend' = Len(log) + 1
    /\ UNCHANGED <<pages, head, snaps, cut, bind, owed, due, up, next, recs, cutRoot, cutAt,
                   low, crashes>>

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
    /\ UNCHANGED <<head, snaps, cut, up, recs, cutRoot, cutAt, log, low, crashes>>

InPlaceRestamp ==
    /\ up /\ owed # 0
    /\ pages' = [pages EXCEPT ![pages[head].kids[owed]].stamp = next, ![head].stamp = next + 1]
    /\ next' = next + 2 /\ owed' = 0
    /\ UNCHANGED <<head, snaps, cut, bind, pend, due, up, recs, cutRoot, cutAt, log, low, crashes>>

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
    /\ UNCHANGED <<snaps, cut, bind, owed, up, recs, cutRoot, cutAt, log, low, crashes>>

\* The seal decision for version `due`: share the head's root, or decline.
Seal ==
    /\ up /\ due # 0
    /\ \/ /\ Cardinality(snaps) < MaxSnaps
          /\ snaps' = snaps \cup {[root |-> head, ver |-> due]}
       \/ snaps' = snaps
    /\ due' = 0
    /\ UNCHANGED <<pages, head, cut, bind, pend, owed, up, next, recs, cutRoot, cutAt, log, low,
                   crashes>>

DropSnapshot(s) ==
    /\ up /\ s \in snaps
    /\ snaps' = snaps \ {s}
    /\ pages' = Norm(pages, Roots(head, snaps', cut))
    /\ UNCHANGED <<head, cut, bind, pend, owed, due, up, next, recs, cutRoot, cutAt, log, low,
                   crashes>>

\* The paused cut (AP16): it captures a root share and the watermark, and the
\* writer continues.
CutBegin ==
    /\ up /\ cut.root = 0 /\ Applied > cutAt
    /\ cut' = [root |-> head, at |-> Applied, stamp |-> pages[head].stamp]
    /\ UNCHANGED <<pages, head, snaps, bind, pend, owed, due, up, next, recs, cutRoot, cutAt, log,
                   low, crashes>>

RecOf(p) == [leaf |-> pages[p].leaf, val |-> pages[p].val,
             kids |-> [i \in Slots |-> IF pages[p].leaf THEN 0 ELSE pages[pages[p].kids[i]].stamp]]

CutInstall ==
    /\ up /\ cut.root # 0
    /\ LET r == cut.root
           new == IF pages[r].stamp \in DOMAIN recs THEN {}
                  ELSE {r} \cup {pages[r].kids[i] : i \in {j \in Slots :
                                    pages[pages[r].kids[j]].stamp \notin DOMAIN recs}}
           stamps == {pages[p].stamp : p \in new}
       IN /\ recs' = [s \in DOMAIN recs \cup stamps |->
                        IF s \in DOMAIN recs THEN recs[s]
                        ELSE RecOf(CHOOSE p \in new : pages[p].stamp = s)]
          /\ cutRoot' = pages[r].stamp
    /\ cutAt' = cut.at /\ cut' = NoCut
    /\ pages' = Norm(pages, Roots(head, snaps, NoCut))
    /\ UNCHANGED <<head, snaps, bind, pend, owed, due, up, next, log, low, crashes>>

Cut == CutBegin \/ CutInstall

\* The journal below the installed cut's watermark retires.
RetireSegment ==
    /\ up /\ low < cutAt
    /\ low' = cutAt
    /\ UNCHANGED <<pages, head, snaps, cut, bind, pend, owed, due, up, next, recs, cutRoot, cutAt,
                   log, crashes>>

\* A crash keeps the record map, the installed cut and the journal.
Crash ==
    /\ up /\ crashes < MaxCrash
    /\ pages' = [p \in Ids |-> Free] /\ head' = 0 /\ snaps' = {} /\ cut' = NoCut
    /\ bind' = [i \in Slots |-> NoBind] /\ pend' = 0 /\ owed' = 0 /\ due' = 0 /\ up' = FALSE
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
    /\ UNCHANGED <<snaps, cut, bind, pend, owed, recs, cutRoot, cutAt, log, low, crashes>>

Next ==
    \/ \E i \in Slots : Stage(i)
    \/ ApplyInPlace \/ ApplyCopy \/ Seal
    \/ \E s \in snaps : DropSnapshot(s)
    \/ Cut \/ RetireSegment \/ Crash \/ Recover

Spec == Init /\ [][Next]_vars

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

=============================================================================
