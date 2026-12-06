---------------------------- MODULE StoreHorizon ----------------------------
(* The reclaim horizon of a Bucket Place (STORE-SPEC §12.6 "The reclaim horizon",
   §12.3 "Retiring a Place with a window", §15.3 "A retired Place as a source").

   A cut keeps the new base, the bases its `retain` count keeps, and the run of
   consecutive bases its installed window keeps. The window is a number of days
   against scoped Fleet time. Fleet decides policy revisions; a MANIFEST installs
   revision r + 1 only over r; a cut counts Fleet time only from a proof naming a
   revision its MANIFEST has installed. A removal stores a receipt before the
   terminal CAS and erases only after Fleet time passes the end of every window.

   The oracle is Fleet's own log (`decided`, `now`) and the true Fleet time of
   each cut (`cutAt`). It reads nothing a holder recorded or computed. `Expiry(b)`
   is the Fleet time from which no decided revision still promises base b; an
   object deleted earlier is a broken promise (`WindowKept`).

   Each `Mutant` is one rule broken; the correct rule is the branch's other arm. *)
EXTENDS Naturals, Sequences, FiniteSets

CONSTANTS MaxTime,     \* the Fleet clock runs 1..MaxTime
          MaxCuts,     \* bases ever cut, the genesis base included
          MaxClaims,   \* holder changes
          Revisions,   \* policy revisions Fleet may decide, at most 3
          D1, D2, D3,  \* the window in days of revisions 1, 2 and 3; 0 is a dropped `keep`
          Retain,      \* the `retain` count k (the new base and k - 1 earlier ones)
          ChunkRows,   \* rows in one base-index chunk (32,768 in the format)
          Retire,      \* whether Fleet orders the Place removed
          Mutant

VARIABLES now,        \* Fleet time
          decided,    \* decided[r] is the commit time C of revision r
          instVer,    \* ghost: the head version whose MANIFEST first installed revision r
          cutVer,     \* ghost: cutVer[b] is the head version base b's cut published
          head,       \* the published MANIFEST record (the serving head names it)
          view,       \* each holder's copy of the record it last read or published
          alive,      \* a holder that lost a CAS stops until it claims again
          claims,
          stamp,      \* stamp[b] is the time in base b's index row, 0 for none or not yet written
          cutAt,      \* ghost: cutAt[b] is the true Fleet time of base b's cut
          gone,       \* gone[b] is the Fleet time base b's objects were deleted, 0 if stored
          goneChunk,  \* deleted index chunks
          pending,    \* DELETEs issued and not yet applied
          prevRet,    \* ghost: the retained set of the record the head replaced
          byTime,     \* ghost: some cut dropped a base because of the time term
          late,       \* ghost: a DELETE applied after a successor's cut lengthened the window
          signed,     \* the Fleet-signed Retirement: its time and final days
          cand,       \* the eraser's candidate: its pair and the head it read
          pairs,      \* removal holders drawn
          receipts,   \* receipts stored under P
          tomb,       \* the installed tombstone's pair, 0 while the Place serves
          casAt,      \* ghost: Fleet time of the terminal CAS
          pin,        \* Fleet's retired_at: the time it signs when it pins the tombstone
          desig,      \* the FinishErase designation is recorded
          janitor,    \* a janitor entry for P exists
          erasedAt,   \* Fleet time of the sweep, 0 before it
          hadReceipt, \* ghost: the true receipt was stored when the sweep began
          restored    \* the head a restore of the retired Place planned from

vars == <<now, decided, instVer, cutVer, head, view, alive, claims, stamp, cutAt, gone, goneChunk, pending,
          prevRet, byTime, late, signed, cand, pairs, receipts, tomb, casAt, pin, desig,
          janitor, erasedAt, hadReceipt, restored>>

fleet == <<now, decided>>
place == <<instVer, cutVer, head, view, alive, claims, stamp, cutAt, prevRet, byTime>>
objects == <<gone, goneChunk, pending, late>>
removal == <<signed, cand, pairs, receipts, tomb, casAt, pin, desig, janitor, erasedAt,
             hadReceipt, restored>>

Holders == {"A", "B"}
Days == SubSeq(<<D1, D2, D3>>, 1, Revisions)
Inf == 1000      \* a base still current has no end
Max(a, b) == IF a > b THEN a ELSE b
Min(a, b) == IF a < b THEN a ELSE b
Minus(a, b) == IF a > b THEN a - b ELSE 0
SetMax(S) == CHOOSE x \in S : \A y \in S : y <= x
SetMin(S) == CHOOSE x \in S : \A y \in S : x <= y
N == Len(stamp)
DaysOf(r) == IF r = 0 THEN 0 ELSE Days[r]
Chunk(b) == ((b - 1) \div ChunkRows) + 1
NoHead == [ver |-> 0, ret |-> {}, from |-> 0, rev |-> 0, res |-> {}, time |-> 0, first |-> 0]

(* ---- Fleet ---- *)

Tick == now < MaxTime /\ now' = now + 1 /\ UNCHANGED <<decided, place, objects, removal>>

\* A policy decision for this scope commits at the current Fleet time. Fleet decides
\* nothing for a Place whose tombstone is installed.
Decide ==
    /\ Len(decided) < Len(Days) /\ tomb = 0
    /\ decided' = Append(decided, now)
    /\ UNCHANGED <<now, place, objects, removal>>

\* Fleet issued a time proof for this scope naming revision r with time t: it names
\* the newest revision when it is signed, so its time is at or after that revision's
\* C and never after the next one's.
Issued(r, t) ==
    /\ r \in 1..Len(decided) /\ decided[r] <= t
    /\ t <= (IF r < Len(decided) THEN decided[r + 1] ELSE now)

\* The times a cut may record when its MANIFEST has `rev` installed and inherited
\* `old`: no new proof, or a proof for this scope at a revision no higher than rev.
Times(rev, old) ==
    {old} \cup
    {t \in 1..now :
        /\ t >= old
        /\ \/ \E r \in 1..Len(decided) :
                Issued(r, t) /\ (r <= rev \/ Mutant = "fresh_time_old_days")
           \/ Mutant = "unscoped_time" /\ rev >= 1}

(* ---- The policy record and selection (STORE-SPEC §12.6) ---- *)

\* Install r + 1 over r. A shortened or dropped window leaves a residual: the prior
\* days still cover what was committed up to the new decision's C. A residual the
\* new or the prior days dominate is dropped.
Install(v) ==
    LET r == v.rev + 1
        prior == DaysOf(v.rev)
        cur == Days[r]
        kept == {q \in v.res : q.days > Max(cur, prior)}
        pushed == IF prior > cur /\ Mutant # "residual_dropped"
                  THEN {[days |-> prior, end |-> decided[r]]} ELSE {}
    IN [rev |-> r, res |-> kept \cup pushed]

LiveRes(res, T) == {q \in res : Minus(T, q.days) <= q.end}
Cutoff(rev, res, T) == SetMin({Minus(T, DaysOf(rev))} \cup {Minus(T, q.days) : q \in res})

\* The window keeps a run of consecutive bases. `prev` is the run the cut inherited,
\* or the base it supersedes when it inherited none. With no term the run ends;
\* with a term and no time it keeps all of `prev`; else it keeps the newest timed
\* base at or before the cutoff and every newer base.
KeepWindow(prev, rev, res, T, st) ==
    IF DaysOf(rev) = 0 /\ res = {} THEN {}
    ELSE IF T = 0 THEN (IF Mutant = "no_time_plain_retain" THEN {} ELSE prev)
    ELSE LET old == {b \in prev : st[b] # 0 /\ st[b] <= Cutoff(rev, res, T)}
         IN IF old = {} THEN prev ELSE {b \in prev : b >= SetMax(old)}

KeepCount(prev) == {b \in prev : Cardinality({a \in prev : a > b}) < Retain - 1}

\* The index drops whole chunks from the old end: only chunks every row of which
\* is below the oldest retained base.
Trim(old, ret) ==
    LET m == SetMin(ret)
        f == IF Mutant = "trim_partial_chunk" /\ (m - 1) % ChunkRows # 0
             THEN Chunk(m) + 1 ELSE Chunk(m)
    IN Max(old, f)

(* ---- Holders ---- *)

\* A cut: optionally install the next decided revision, optionally record a newer
\* scoped time, write the row of the base it supersedes, select, store the base,
\* then CAS. Reclaim follows the publish only. The row is dated only by a proof
\* Fleet issued after that base was published, so its time is never before the
\* base's cut; the time a cut selects with may be older than the present.
Cut(h, inst, t) ==
    /\ alive[h] /\ N < MaxCuts
    /\ LET v == view[h]
           pol == IF inst THEN Install(v) ELSE [rev |-> v.rev, res |-> v.res]
           res2 == IF t = 0 THEN pol.res ELSE LiveRes(pol.res, t)
           run == {b \in v.ret : b >= (IF v.from = 0 THEN SetMax(v.ret) ELSE v.from)}
           row == IF t # 0 /\ (t >= cutAt[N] \/ Mutant = "row_time_stale_proof") THEN t ELSE 0
           st == [stamp EXCEPT ![N] = row]
           window == KeepWindow(run, pol.rev, res2, t, st)
           ret2 == window \cup KeepCount(v.ret) \cup {N + 1}
           first2 == Trim(v.first, ret2)
           drop == {<<"b", b>> : b \in v.ret \ ret2} \cup {<<"c", j>> : j \in v.first..(first2 - 1)}
           won == v.ver = head.ver /\ tomb = 0
           rec == [ver |-> head.ver + 1, ret |-> ret2,
                   from |-> IF window = {} THEN 0 ELSE SetMin(window),
                   rev |-> pol.rev, res |-> res2, time |-> t, first |-> first2]
       IN /\ inst => v.rev < Len(decided)
          /\ t \in Times(pol.rev, v.time)
          /\ IF won
             THEN /\ head' = rec
                  /\ view' = [view EXCEPT ![h] = rec]
                  /\ stamp' = Append(st, 0)
                  /\ cutAt' = Append(cutAt, now)
                  /\ prevRet' = head.ret
                  /\ pending' = pending \cup {[o |-> d, ver |-> rec.ver, rev |-> rec.rev] : d \in drop}
                  /\ cutVer' = Append(cutVer, rec.ver)
                  /\ instVer' = IF inst THEN [instVer EXCEPT ![pol.rev] = rec.ver] ELSE instVer
                  /\ byTime' = (byTime \/ (run \ ret2 # {} /\ window # {} /\ t # 0))
                  /\ UNCHANGED alive
             ELSE /\ alive' = [alive EXCEPT ![h] = FALSE]
                  /\ pending' = IF Mutant = "reclaim_unpublished"
                                THEN pending \cup {[o |-> d, ver |-> v.ver, rev |-> v.rev] : d \in drop}
                                ELSE pending
                  /\ UNCHANGED <<head, view, stamp, cutAt, prevRet, instVer, cutVer, byTime>>
    /\ UNCHANGED <<fleet, claims, gone, goneChunk, late, removal>>

\* A claim takes the published record as it is. It adds no retained base.
Claim(h) ==
    /\ claims < MaxClaims /\ tomb = 0
    /\ ~alive[h] \/ view[h].ver # head.ver
    /\ LET ret == IF Mutant = "index_rows_retained"
                  THEN {b \in 1..N : Chunk(b) >= head.first /\ gone[b] = 0}
                  ELSE head.ret
           rec == [head EXCEPT !.ver = @ + 1, !.ret = ret]
       IN /\ head' = rec
          /\ view' = [view EXCEPT ![h] = rec]
          /\ prevRet' = head.ret
    /\ alive' = [alive EXCEPT ![h] = TRUE]
    /\ claims' = claims + 1
    /\ UNCHANGED <<fleet, instVer, cutVer, stamp, cutAt, byTime, objects, removal>>

\* A DELETE reaches the service at any later time, whoever holds the Place by then.
ApplyDelete(p) ==
    /\ p \in pending /\ erasedAt = 0
    /\ pending' = pending \ {p}
    /\ IF p.o[1] = "b"
       THEN gone' = [gone EXCEPT ![p.o[2]] = IF @ = 0 THEN now ELSE @] /\ UNCHANGED goneChunk
       ELSE goneChunk' = goneChunk \cup {p.o[2]} /\ UNCHANGED gone
    /\ late' = (late \/ (head.ver >= p.ver + 2 /\ DaysOf(head.rev) > DaysOf(p.rev)))
    /\ UNCHANGED <<fleet, place, removal>>

(* ---- Removal (STORE-SPEC §12.3) ---- *)

\* Fleet signs the Retirement with the removal order: its time and the newest
\* decided revision's days.
Sign ==
    /\ Retire /\ signed.at = 0
    /\ signed' = [at |-> now, days |-> DaysOf(Len(decided))]
    /\ UNCHANGED <<fleet, place, objects, cand, pairs, receipts, tomb, casAt, pin, desig,
                   janitor, erasedAt, hadReceipt, restored>>

\* The eraser reads the head and draws a removal holder for it: one candidate.
Observe ==
    /\ signed.at # 0 /\ tomb = 0 /\ pairs < 2
    /\ pairs' = pairs + 1
    /\ cand' = [pair |-> pairs + 1, obs |-> head]
    /\ UNCHANGED <<fleet, place, objects, signed, receipts, tomb, casAt, pin, desig, janitor,
                   erasedAt, hadReceipt, restored>>

\* The receipt for the candidate, create-only, named by its pair.
WriteReceipt ==
    /\ cand.pair # 0 /\ erasedAt = 0 /\ cand \notin receipts
    /\ receipts' = receipts \cup {cand}
    /\ UNCHANGED <<fleet, place, objects, signed, cand, pairs, tomb, casAt, pin, desig, janitor,
                   erasedAt, hadReceipt, restored>>

\* The terminal CAS replaces exactly the head the candidate read, after its receipt.
TerminalCAS ==
    /\ cand.pair # 0 /\ tomb = 0 /\ cand.obs = head
    /\ Mutant = "cas_before_receipt" \/ cand \in receipts
    /\ tomb' = cand.pair
    /\ casAt' = now
    /\ UNCHANGED <<fleet, place, objects, signed, cand, pairs, receipts, pin, desig, janitor,
                   erasedAt, hadReceipt, restored>>

\* The controller pins the tombstone and signs retired_at at its Fleet time then.
Pin ==
    /\ tomb # 0 /\ pin = 0
    /\ pin' = now
    /\ janitor' = (Mutant = "janitor_at_tombstone")
    /\ UNCHANGED <<fleet, place, objects, signed, cand, pairs, receipts, tomb, casAt, desig,
                   erasedAt, hadReceipt, restored>>

\* The end of every window. Store derives its part from the receipt's bytes (the
\* final head's MANIFEST record and the Retirement); Fleet derives its part from
\* its own decisions, which include revisions the MANIFEST never installed.
From == IF Mutant = "gate_from_signed_time" THEN signed.at ELSE pin
StoreEnd ==
    SetMax({From + signed.days, From + DaysOf(head.rev)}
           \cup {Min(q.end, From) + q.days : q \in head.res})
FleetEnd ==
    SetMax({From + DaysOf(Len(decided))}
           \cup {Min(decided[r + 1], From) + Days[r] : r \in 1..(Len(decided) - 1)})
End == IF Mutant = "erase_store_end_only" THEN StoreEnd ELSE Max(StoreEnd, FleetEnd)

\* The FinishErase designation, and with it the janitor entry.
Designate ==
    /\ pin # 0 /\ ~desig /\ now >= End
    /\ desig' = TRUE /\ janitor' = TRUE
    /\ UNCHANGED <<fleet, place, objects, signed, cand, pairs, receipts, tomb, casAt, pin,
                   erasedAt, hadReceipt, restored>>

\* The sweep of P: finish_erase under the designation, or the janitor's entry.
Sweep ==
    /\ tomb # 0 /\ erasedAt = 0
    /\ desig \/ janitor \/ Mutant = "erase_on_tombstone"
    /\ erasedAt' = now
    /\ hadReceipt' = ([pair |-> tomb, obs |-> head] \in receipts)
    /\ gone' = [b \in DOMAIN gone |-> IF b <= N /\ gone[b] = 0 THEN now ELSE gone[b]]
    /\ receipts' = {}
    /\ pending' = {}
    /\ UNCHANGED <<fleet, place, goneChunk, late, signed, cand, pairs, tomb, casAt, pin, desig,
                   janitor, restored>>

\* A restore of the retired Place plans from the receipt Fleet's row names: the one
\* at the pinned tombstone's pair.
Restore(rc) ==
    /\ pin # 0 /\ erasedAt = 0 /\ restored.ver = 0 /\ rc \in receipts
    /\ rc.pair = tomb \/ Mutant = "list_found_source"
    /\ restored' = rc.obs
    /\ UNCHANGED <<fleet, place, objects, signed, cand, pairs, receipts, tomb, casAt, pin,
                   desig, janitor, erasedAt, hadReceipt>>

(* ---- Spec ---- *)

Init ==
    LET h0 == [ver |-> 1, ret |-> {1}, from |-> 0, rev |-> 0, res |-> {}, time |-> 0, first |-> 1] IN
    /\ now = 1 /\ decided = <<>>
    /\ instVer = [r \in 1..Len(Days) |-> 0] /\ cutVer = <<1>>
    /\ head = h0 /\ view = [h \in Holders |-> h0]
    /\ alive = [h \in Holders |-> h = "A"] /\ claims = 0
    /\ stamp = <<0>> /\ cutAt = <<1>>
    /\ gone = [b \in 1..MaxCuts |-> 0] /\ goneChunk = {} /\ pending = {}
    /\ prevRet = {1} /\ byTime = FALSE /\ late = FALSE
    /\ signed = [at |-> 0, days |-> 0]
    /\ cand = [pair |-> 0, obs |-> NoHead] /\ pairs = 0 /\ receipts = {}
    /\ tomb = 0 /\ casAt = 0 /\ pin = 0 /\ desig = FALSE /\ janitor = FALSE
    /\ erasedAt = 0 /\ hadReceipt = FALSE /\ restored = NoHead

Next ==
    \/ Tick \/ Decide
    \/ \E h \in Holders : Claim(h) \/ \E inst \in BOOLEAN, t \in 0..MaxTime : Cut(h, inst, t)
    \/ \E p \in pending : ApplyDelete(p)
    \/ Sign \/ Observe \/ WriteReceipt \/ TerminalCAS \/ Pin \/ Designate \/ Sweep
    \/ \E rc \in receipts : Restore(rc)

Spec == Init /\ [][Next]_vars

(* ---- The oracle ---- *)

\* A window of D days at Fleet time T covers the times after T - D, up to T. The
\* state of the Place at time s is restored from the newest base cut at or before
\* s, so base b answers for the times from its own cut up to the one before its
\* successor's. The last base of a retired Place answers until the terminal CAS,
\* and the current base of a serving Place for every later time.
Hi == MaxTime + 1
Lo(b) == cutAt[b]
Top(b) == IF b < N THEN cutAt[b + 1] - 1 ELSE IF casAt # 0 THEN casAt ELSE Hi

\* A revision that enables a window where none was in force (the one below it has
\* no days) promises nothing to a base superseded before a MANIFEST installed it:
\* until then the Place has only `retain`. Every later revision of that run of
\* revisions with days counts from its own C, because scoped time stops a holder
\* still on an older revision there.
Root(r) == SetMax({q \in 1..r : DaysOf(q - 1) = 0})
SupVer(b) == IF b < N THEN cutVer[b + 1] ELSE Inf
Gate(r, b) == instVer[Root(r)] # 0 /\ instVer[Root(r)] <= SupVer(b)

\* Revision r is in force from its C to the next revision's C, both included: at a
\* decision's own instant the longer of the two windows holds.
InForceAt(r, s) == decided[r] <= s /\ (r = Len(decided) \/ s <= decided[r + 1])

\* The first Fleet time at which the state recorded at s is outside every window
\* Fleet decided: the days of each revision in force at s, and of each later
\* revision decided while the state was still inside a window. A shorter revision
\* never takes time away; a longer one never revives what had already left.
RECURSIVE Promise(_, _, _, _)
Promise(e, s, b, r) ==
    IF r > Len(decided) THEN e
    ELSE Promise(IF Days[r] > 0 /\ Gate(r, b) /\ (InForceAt(r, s) \/ decided[r] < e)
                 THEN Max(e, s + Days[r]) ELSE e, s, b, r + 1)

Expiry(b) == SetMax({0} \cup {Promise(0, s, b, 1) : s \in Lo(b)..Top(b)})

(* ---- Invariants ---- *)

\* Nothing inside any decided policy's window is deleted, by a live reclaim, a late
\* DELETE or an erase.
WindowKept == \A b \in 1..N : gone[b] # 0 => Expiry(b) <= gone[b]

\* B's retained set is within A's retained set and B's new base, so the oldest
\* retained base never moves back.
RetainedMonotone == head.ret \subseteq prevRet \cup {N}
HorizonMonotone == SetMin(head.ret) >= SetMin(prevRet)

\* The window's run is every base from its first to the newest, so one stored
\* position names it.
RunConsecutive == head.from # 0 => \A b \in head.from..N : b \in head.ret

\* Every base the head (or the receipt's head) retains is stored, and is reachable
\* by name through a stored index chunk the MANIFEST still lists.
HeadClosure == erasedAt = 0 => \A b \in head.ret : gone[b] = 0
IndexComplete == erasedAt = 0 => \A b \in head.ret : Chunk(b) >= head.first /\ Chunk(b) \notin goneChunk

\* A tombstone has the receipt its pair names, holding the head it replaced.
TombstoneHasReceipt == (tomb # 0 /\ erasedAt = 0) => [pair |-> tomb, obs |-> head] \in receipts

\* No erase before the receipt and the end of every window.
NoEarlyErase == erasedAt # 0 => hadReceipt /\ \A b \in 1..N : Expiry(b) <= erasedAt

\* A restore of a retired Place plans from the head the tombstone replaced.
RestoreExact == restored.ver # 0 => restored = head

(* ---- Witnesses: each must be violated, so the baseline is not vacuous ---- *)

NoTimeReclaim == ~(byTime /\ erasedAt = 0 /\ \E b \in 1..N : gone[b] # 0)
NoChunkTrim == goneChunk = {}
NoLateDelete == ~late
NoStalePolicyCut == ~(head.rev >= 1 /\ head.rev < Len(decided) /\ head.time # 0 /\ byTime)
NoResidual == head.res = {}
NoErase == erasedAt = 0
NoSupersededReceipt == Cardinality(receipts) < 2
NoRetiredRestore == restored.ver = 0
NoRetiredWindow == ~(pin # 0 /\ ~desig /\ now > pin)

=============================================================================
