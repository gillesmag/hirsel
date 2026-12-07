------------------------- MODULE StoreDirectPack ----------------------------
EXTENDS Naturals, Sequences, FiniteSets, TLC

(*
 * One blob row, a writer, a reader lease and a durable Pin or DeferredFree
 * root (both impose the same pack-membership obligation). history records the
 * immutable closure at each base/GROUP. A put introduces one fresh pack.
 * Erase projects a later deletion in the same replay suffix, with no new pack
 * dependency. A cut emits one ordinary pack and may adopt a direct pack.
 *)
CONSTANTS MaxPack, Mutant, Track

VARIABLES history, source, next, pendingPack, value, holder, lease, candidate, seen
local == <<next, pendingPack, value, holder, lease, candidate, seen>>
allVars == <<history, source, local>>

Base(q) == q % 2 = 1
Unit(q) == <<"unit", q>>
Pack(g) == <<"pack", g>>
HistoryUnit(packs, frontier) == [packs |-> packs, frontier |-> frontier]
Closure(hist, q) == {Unit(q)} \cup {Pack(p) : p \in hist[q].packs}
LastBase(hist) == IF Base(Len(hist)) THEN Len(hist) ELSE Len(hist) - 1
Objects(hist, qs) == UNION {Closure(hist, q) : q \in qs}
Live(hist) == Objects(hist, LastBase(hist)..Len(hist))
\* Recovery runs under exclusion after it selects the legal journal prefix.
RecoverFiles(present, inventory, journal) ==
    present \cap (inventory \cup (IF Mutant = "direct_sweep_first" THEN {} ELSE journal))

Tag(s) == IF Track THEN s ELSE ""
One(p) == IF p = 0 THEN {} ELSE {p}
Q == Len(history)
Covered == LastBase(history)
Listed == history[Covered].packs
Journal == Objects(history, (Covered+1)..Q)
Roots == One(value) \cup One(holder)
Leased == {Pack(p) : p \in One(lease)}
Protected == Live(history) \cup Leased \cup {Pack(p) : p \in One(pendingPack)}

Start ==
    /\ history = <<HistoryUnit({1}, 2)>> /\ source = {Unit(1), Pack(1)}
    /\ next = 2 /\ pendingPack = 0 /\ value = 0
    /\ holder = 0 /\ lease = 0 /\ candidate = 0 /\ seen = ""

Reserve ==
    /\ Base(Q) /\ pendingPack = 0 /\ next < MaxPack
    /\ pendingPack' = next /\ candidate' = next /\ next' = next+1
    /\ UNCHANGED <<history, source, value, holder, lease, seen>>

Seal ==
    /\ pendingPack # 0 /\ Pack(pendingPack) \notin source
    /\ source' = source \cup {Pack(pendingPack)}
    /\ UNCHANGED <<history, local>>

Abort ==
    /\ pendingPack # 0 /\ pendingPack' = 0
    /\ UNCHANGED <<history, source, next, value, holder, lease, candidate, seen>>

Commit ==
    /\ pendingPack # 0 /\ Base(Q)
    /\ Mutant = "direct_commit_unsealed" \/ Pack(pendingPack) \in source
    /\ history' = Append(history, HistoryUnit({pendingPack}, next))
    /\ source' = source \cup {Unit(Q+1)}
    /\ value' = pendingPack /\ pendingPack' = 0
    /\ UNCHANGED <<next, holder, lease, candidate, seen>>

EraseValue ==
    /\ value # 0 /\ value' = 0
    /\ UNCHANGED <<history, source, next, pendingPack, holder, lease, candidate, seen>>

CaptureLease ==
    /\ value # 0 /\ lease = 0 /\ lease' = value
    /\ UNCHANGED <<history, source, next, pendingPack, value, holder, candidate, seen>>

ReleaseLease ==
    /\ lease # 0 /\ lease' = 0
    /\ UNCHANGED <<history, source, next, pendingPack, value, holder, candidate, seen>>

\* Capture/release a durable holder in the covering cut itself. Existing
\* holders may survive overwrite. A snapshot can be promoted at a new
\* location; A2 disallows introducing a previously delisted old ordinal.
CutWith(h) ==
    LET adopted == One(value) \cup One(h)
        hist == IF Base(Q) THEN Append(history, HistoryUnit({}, next))
                ELSE history
        groupFile == IF Base(Q) THEN {Unit(Q+1)} ELSE {}
        hOut == Append(hist, HistoryUnit(adopted \cup {next}, next+1))
    IN /\ pendingPack = 0 /\ next <= MaxPack /\ Len(hist) < 5
       /\ h \in {0, holder, value}
       /\ history' = hOut
       /\ source' = source \cup {Unit(Len(hOut)), Pack(next)} \cup groupFile
       /\ holder' = h /\ next' = next+1
       /\ seen' = IF adopted # {} THEN Tag("adopt") ELSE seen
       /\ UNCHANGED <<pendingPack, value, lease, candidate>>

\* Two events: a cleanup observed the sealed name while it was still private;
\* the owner may since have attached it. Re-evaluate under exclusion.
SweepCandidate ==
    /\ candidate # 0 /\ Pack(candidate) \in source
    /\ pendingPack # candidate
    /\ Mutant = "direct_stale_abort" \/ Pack(candidate) \notin Protected
    /\ source' = source \ {Pack(candidate)}
    /\ candidate' = 0
    /\ UNCHANGED <<history, next, value, holder, pendingPack, lease, seen>>

Reopen ==
    LET base == Closure(history, Covered)
        segments == {k \in Journal : k[1] = "unit"}
        packs == {k \in Journal : k[1] = "pack"}
        \* The early-sweep control deletes only pack files. The referencing
        \* journal segment remains intact and can still be replayed.
        remaining == RecoverFiles(source, base \cup segments, packs)
    IN /\ source' = remaining
       /\ seen' = CASE pendingPack # 0 /\ Pack(pendingPack) \in source /\ Pack(pendingPack) \notin remaining -> Tag("abandoned")
                   [] value # 0 /\ value \notin Listed /\ Pack(value) \in remaining -> Tag("reopened")
                   [] OTHER -> seen
       /\ pendingPack' = 0 /\ candidate' = 0 /\ lease' = 0
       /\ next' = history[Q].frontier
       /\ UNCHANGED <<history, value, holder>>

\* A read-only follower captured a GROUP descriptor. Reclaim may have run
\* since. Publish only when the exact objects were obtained and verified.
Follow(q) ==
    LET got == Closure(history, q) \cap source
    IN /\ ~Base(q) /\ Unit(q) \in got
       /\ Mutant = "direct_follow_early" \/ Closure(history, q) = got
       /\ seen' = IF Closure(history, q) # got THEN "followerLost" ELSE Tag("follow")
       /\ UNCHANGED <<history, source, next, value, holder, lease, candidate, pendingPack>>

SourceReclaim(k) ==
    /\ k \in source \ Protected
    /\ source' = source \ {k}
    /\ UNCHANGED <<history, local>>

DirectNext ==
    \/ Reserve \/ Seal \/ Abort \/ Commit \/ EraseValue \/ CaptureLease \/ ReleaseLease
    \/ \E h \in {0, holder, value} : CutWith(h)
    \/ SweepCandidate \/ Reopen
    \/ \E q \in 1..Q : Follow(q)
    \/ \E k \in source \ Protected : SourceReclaim(k)

DirectSpec == Start /\ [][DirectNext]_allVars
DirectReadable ==
    /\ {Pack(p) : p \in Roots \cup One(lease)} \subseteq source
    /\ Journal \subseteq source
    /\ Roots \subseteq Listed \cup history[Q].packs
    /\ \A p \in Listed \cup history[Q].packs : p < next
FollowerReadable == seen # "followerLost"
NoDirectReopen == seen # "reopened"
NoDirectAbandon == seen # "abandoned"
NoDirectAdopt == seen # "adopt"
=============================================================================
