--------------------------- MODULE StoreStreamPark ---------------------------
(*
 * Bounded model of one attached Place on one host stream (STORE-SPEC §12.11.4
 * to §12.11.7 and §12.11.11) with the proposed idle park (§12.11.16).
 *
 * One stream S on host A, one Place X that starts open and attached to S, and
 * MaxHold claimants on other hosts. A claimant stands for a rival host and for
 * A's own janitor (§12.11.6 A4): both claim X at its epoch and move its head
 * off S. The register carries rev, the incarnation and the rows; a batch
 * carries its incarnation, its seen_rev and X's frames. X's head carries the
 * epoch, a tag that stands for its bytes, `live` (the incarnation of S it
 * names, 0 for none), `from`, the sealed tails on S and the frames its settled
 * part holds.
 *
 * Every read is atomic with the decision taken on it, except where the gap is
 * the point: a batch create is outstanding until it lands, a claimant's hold,
 * scan and H are separate steps, and a wake's lease and reads are separate
 * steps. A park wake writes nothing, so a read that precedes a decision by
 * some steps equals the same read taken later.
 *
 * The park record is an entry of the service's park register: the service
 * holds it in memory for its incarnation and the lease of a wake takes it, so
 * it admits one wake. X's holder may die with no close and no park (Drop).
 *
 * Rules picks the wake check:
 *   lease_head   the slot is leased, then one head GET must return the park
 *                record's bytes (the proposed rule; the register read is not
 *                a gate)
 *   head_lease   the head GET comes before the slot is leased
 *   reg          the slot is leased, then a register body with no row admits
 *   reg_drop     as reg, and the service voids the park record when a register
 *                body shows it a row for the parked Place
 *)
EXTENDS Naturals, FiniteSets

CONSTANTS MaxFrame, MaxBatch, MaxHold, MaxInc, MaxSettle, MaxPark, Rules, Mutant, Track

Frames == 1..MaxFrame
Batches == 1..MaxBatch
Toks == 1..MaxHold

VARIABLES
    rev, inc, rows, term,   \* register: rev, incarnation, rows; incarnations with a terminal fence
    nb, bat,                \* batches created so far; each [inc, seen, fr, st]
    head,                   \* X's head: [ep, tag, live, from, sealed, hist]
    sInc, sSeen, sRows,     \* service: its incarnation (0: none), last register rev and rows read
    sEp, sStall, sFix,      \* service: the epoch it serves X at (0: no slot), stalled, (a)'s fixed set
    slot, nf, acked, ended, \* X's frames: in the slot, issued, acked Ok, ended Fenced or Undecided
    px, pEp, pTag, pState,  \* X on host A: open, parked, waking or gone; its pair, tag and frames
    pk, pkOk, wHead, wReg,  \* the park entry [ep, tag, inc]; not voided; the wake's reads done
    cl,                     \* claimants: [st, ep, tag, inc, from, k, hrev, hold]
    nset, npark,            \* unhold settles and parks so far
    ev                      \* history, written only with Track

regv == <<rev, inc, rows, term>>
batv == <<nb, bat>>
svcv == <<sInc, sSeen, sRows, sEp, sStall, sFix>>
tkv == <<slot, nf, acked, ended>>
plv == <<px, pEp, pTag, pState, pk, pkOk, wHead, wReg>>
cnt == <<nset, npark>>
vars == <<regv, batv, head, svcv, tkv, plv, cl, cnt, ev>>

Max(S) == CHOOSE m \in S : \A n \in S : n <= m
Note(c, s) == IF Track /\ c THEN ev \cup {s} ELSE ev

Made(b) == bat[b].st = "made"
Own(b) == bat[b].inc = sInc
OutOwn == \E b \in Batches : bat[b].st = "out" /\ Own(b)

\* X's frames in the batches of incarnation i from f through k whose state is in sts.
Span(i, f, k, sts) ==
    UNION {bat[b].fr : b \in {c \in Batches : bat[c].inc = i /\ c >= f /\ c <= k /\ bat[c].st \in sts}}
SealedFrames == UNION {Span(s.inc, s.from, s.k, {"made"}) : s \in head.sealed}
Tail(sts) == IF head.live = 0 THEN {} ELSE Span(head.live, head.from, MaxBatch, sts)

\* The history X's head names (§12.11.9): what the next claim recovers.
Durable == head.hist \cup SealedFrames \cup Tail({"made"})
\* The same with a create that may still land.
Reach == head.hist \cup SealedFrames \cup Tail({"made", "out"})

\* X's frames with no outcome yet.
Open == (1..nf) \ (acked \cup ended)
\* Those in a batch of this incarnation whose create completed.
Pending == {f \in Open : \E b \in Batches : Made(b) /\ Own(b) /\ f \in bat[b].fr}

\* The delta scan (§12.11.5 step 4): the last batch m of incarnation i from f on
\* such that every batch up to m is present with seen_rev below h; 0 for none.
Cutoff(i, f, h) ==
    LET run == {b \in Batches : bat[b].inc = i /\ b >= f}
        good == {m \in run : \A n \in run : n <= m => (Made(n) /\ bat[n].seen < h)}
    IN IF good = {} THEN 0 ELSE Max(good)

\* The next seq of X's live stream: an outstanding create keeps its seq.
NextSeq ==
    LET out == {b \in Batches : bat[b].st = "out" /\ bat[b].inc = head.live}
    IN IF out = {} THEN nb + 1 ELSE Max(out)

\* A settle (§12.11.11): the live tail becomes entries and `settles` rises.
\* Mutant settle_same_bytes: a settle of an empty tail leaves the bytes as they were.
Settled ==
    [head EXCEPT !.hist = @ \cup Tail({"made"}), !.from = NextSeq,
                 !.tag = IF Mutant = "settle_same_bytes" /\ Tail({"made"}) = {} THEN @ ELSE @ + 1]
\* A cut: the sealed tails and the live tail go into the checkpoint.
CutAll == [head EXCEPT !.hist = @ \cup SealedFrames \cup Tail({"made"}), !.sealed = {},
                       !.from = NextSeq, !.tag = @ + 1]

NoPark == [ep |-> 0, tag |-> 0, inc |-> 0]
\* A claimant that has not started or has ended keeps no state.
Claim(st) == [st |-> st, ep |-> 0, tag |-> 0, inc |-> 0, from |-> 0, k |-> 0, hrev |-> 0, hold |-> FALSE]
\* Rules reg_drop: a register body that shows a row for the parked Place voids its record.
Keep(body) == IF Rules = "reg_drop" THEN pkOk /\ ~(px = "parked" /\ \E r \in body : r.ep = pk.ep) ELSE pkOk

Init ==
    /\ rev = 0 /\ inc = 1 /\ rows = {} /\ term = {}
    /\ nb = 0 /\ bat = [b \in Batches |-> [inc |-> 0, seen |-> 0, fr |-> {}, st |-> "none"]]
    /\ head = [ep |-> 1, tag |-> 1, live |-> 1, from |-> 1, sealed |-> {}, hist |-> {}]
    /\ sInc = 1 /\ sSeen = 0 /\ sRows = {} /\ sEp = 1 /\ sStall = FALSE /\ sFix = {}
    /\ slot = {} /\ nf = 0 /\ acked = {} /\ ended = {}
    /\ px = "open" /\ pEp = 1 /\ pTag = 1 /\ pState = {}
    /\ pk = NoPark /\ pkOk = TRUE /\ wHead = FALSE /\ wReg = FALSE
    /\ cl = [c \in Toks |-> Claim("idle")]
    /\ nset = 0 /\ npark = 0 /\ ev = {}

\* ---- the Place and the writer cycle (§12.11.4) ----

Commit ==
    /\ px = "open" /\ sInc # 0 /\ sEp = pEp /\ nf < MaxFrame
    /\ nf' = nf + 1 /\ slot' = slot \cup {nf + 1} /\ pState' = pState \cup {nf + 1}
    /\ UNCHANGED <<regv, batv, head, svcv, acked, ended, px, pEp, pTag, pk, pkOk, wHead, wReg, cl, cnt, ev>>

\* The create is issued with the rev of the last register GET. A stalled Place
\* contributes nothing, and a batch without X's frames is not modelled: it changes
\* no cutoff that seals a frame. A new incarnation fences the old ones first (§12.11.7).
Batch ==
    /\ sInc # 0 /\ nb < MaxBatch /\ ~OutOwn
    /\ \A i \in 1..(sInc - 1) : i \in term
    /\ sEp # 0 /\ ~sStall /\ slot # {}
    /\ bat' = [bat EXCEPT ![nb + 1] = [inc |-> sInc, seen |-> sSeen, fr |-> slot, st |-> "out"]]
    /\ slot' = {}
    /\ nb' = nb + 1
    /\ UNCHANGED <<regv, head, svcv, nf, acked, ended, plv, cl, cnt, ev>>

\* X's Place on host A stops serving: an open or waking Place is gone with its
\* volatile state; a parked one keeps its record.
Leave ==
    /\ px' = IF px \in {"open", "waking"} THEN "gone" ELSE px
    /\ pEp' = 0 /\ pTag' = 0 /\ pState' = {}
    /\ pk' = IF px = "waking" THEN NoPark ELSE pk
    /\ wHead' = FALSE /\ wReg' = FALSE /\ UNCHANGED pkOk

\* The incarnation latches (§12.11.10): every outstanding ticket ends Undecided.
Latched ==
    /\ sInc' = 0 /\ sEp' = 0 /\ sStall' = FALSE /\ sFix' = {} /\ sRows' = {} /\ sSeen' = 0
    /\ slot' = {} /\ ended' = ended \cup Open /\ UNCHANGED <<nf, acked>>
    /\ Leave

\* The outstanding create lands, or meets the terminal fence and latches its service.
Land(b) ==
    /\ bat[b].st = "out"
    /\ IF bat[b].inc \in term
       THEN /\ bat' = [bat EXCEPT ![b] = [inc |-> bat[b].inc, seen |-> 0, fr |-> {}, st |-> "lost"]]
            /\ IF sInc = bat[b].inc THEN Latched ELSE UNCHANGED <<svcv, tkv, plv>>
       ELSE /\ bat' = [bat EXCEPT ![b].st = "made"]
            /\ UNCHANGED <<svcv, tkv, plv>>
    /\ UNCHANGED <<regv, nb, head, cl, cnt, ev>>

\* The register GET after the create and the ack rule: own incarnation and no
\* row for (X, e_X) ack X's frames in every batch whose create completed.
\* Mutant ack_ignores_row: a row does not stop the ack.
SvcGet ==
    /\ sInc # 0 /\ ~OutOwn
    /\ UNCHANGED <<regv, batv, head, cl, cnt>>
    /\ IF inc # sInc
       THEN Latched /\ UNCHANGED ev
       ELSE LET mine == {r \in rows : r.ep = sEp}
                new == IF sEp # 0 /\ (mine = {} \/ Mutant = "ack_ignores_row") THEN Pending ELSE {}
            IN /\ sSeen' = rev /\ sRows' = rows /\ sStall' = (sEp # 0 /\ mine # {})
               /\ acked' = acked \cup new
               /\ wReg' = (wReg \/ (px = "waking" /\ mine = {}))
               /\ pkOk' = Keep(rows)
               /\ ev' = Note(new # {} /\ "admit" \in ev, "wake_ack")
               /\ UNCHANGED <<sInc, sEp, sFix, slot, nf, ended, px, pEp, pTag, pState, pk, wHead>>

\* Mutant ack_without_reget: the previous register body acks a batch created after it.
AckStale ==
    /\ Mutant = "ack_without_reget" /\ sInc # 0 /\ sEp # 0 /\ ~sStall /\ ~OutOwn
    /\ acked' = acked \cup Pending
    /\ UNCHANGED <<regv, batv, head, svcv, slot, nf, ended, plv, cl, cnt, ev>>

\* ---- unhold and the removal rules (§12.11.6) ----

\* (b) Every row the last body showed for an epoch is Abandoned: remove those tokens.
\* Mutant unhold_newer_token: the removal takes every row of the epoch.
RemoveB ==
    /\ sInc # 0 /\ sInc = inc
    /\ \E e \in {r.ep : r \in sRows} :
        LET seen == {r \in sRows : r.ep = e}
            gone == IF Mutant = "unhold_newer_token" THEN {r \in rows : r.ep = e}
                    ELSE {r \in rows : r.tok \in {s.tok : s \in seen}}
            left == rows \ gone
            new == IF sEp = e /\ {r \in left : r.ep = e} = {} THEN Pending ELSE {}
        IN /\ \A r \in seen : r.st = "Abandoned"
           /\ gone # {}
           /\ rows' = left /\ rev' = rev + 1 /\ sSeen' = rev + 1 /\ sRows' = left
           /\ sStall' = (sEp # 0 /\ {r \in left : r.ep = sEp} # {})
           /\ acked' = acked \cup new
           /\ pkOk' = Keep(left)
           /\ ev' = Note(px = "parked" /\ e = pk.ep, "park_abandon")
    /\ UNCHANGED <<inc, term, batv, head, sInc, sEp, sFix, slot, nf, ended,
                   px, pEp, pTag, pState, pk, wHead, wReg, cl, cnt>>

\* (a) step 1: X's head task settles. The fixed set is the tokens of the last
\* register body, read before this head write was issued.
\* Mutant unhold_without_settle: the removal follows no head write.
SettleA ==
    /\ px = "open" /\ sInc # 0 /\ sEp # 0 /\ sEp = pEp /\ ~OutOwn /\ sFix = {} /\ nset < MaxSettle
    /\ \E r \in sRows : r.ep = sEp /\ r.st = "Held"
    /\ head.ep = pEp /\ head.tag = pTag
    /\ head' = IF Mutant = "unhold_without_settle" THEN head ELSE Settled
    /\ pTag' = head'.tag
    /\ sFix' = {r.tok : r \in {s \in sRows : s.ep = sEp}}
    /\ nset' = nset + 1
    /\ UNCHANGED <<regv, batv, sInc, sSeen, sRows, sEp, sStall, tkv,
                   px, pEp, pState, pk, pkOk, wHead, wReg, cl, npark, ev>>

\* (a) steps 2 and 3: remove the fixed set; the result acks when no row is left.
RemoveA ==
    /\ sInc # 0 /\ sInc = inc /\ sFix # {}
    /\ LET gone == IF Mutant = "unhold_newer_token" THEN {r \in rows : r.ep = sEp \/ r.tok \in sFix}
                   ELSE {r \in rows : r.tok \in sFix}
           left == rows \ gone
           new == IF sEp # 0 /\ {r \in left : r.ep = sEp} = {} THEN Pending ELSE {}
       IN /\ rows' = left /\ rev' = IF gone = {} THEN rev ELSE rev + 1
          /\ sSeen' = rev' /\ sRows' = left /\ sFix' = {}
          /\ sStall' = (sEp # 0 /\ {r \in left : r.ep = sEp} # {})
          /\ acked' = acked \cup new
          /\ pkOk' = Keep(left)
          /\ ev' = Note(new # {} /\ "wake_stalled" \in ev, "wake_unheld")
    /\ UNCHANGED <<inc, term, batv, head, sInc, sEp, slot, nf, ended,
                   px, pEp, pTag, pState, pk, wHead, wReg, cl, cnt>>

\* (c) and the second authority (§12.11.4): the service sees X's head above an
\* epoch. A served X is latched and its frames end by the sealed cutoff, or
\* Undecided with no sealed entry. Rows below the head's epoch go.
SeeHigher ==
    /\ sInc # 0
    /\ (sEp # 0 /\ head.ep > sEp) \/ (\E r \in sRows : r.ep < head.ep)
    /\ LET served == sEp # 0 /\ head.ep > sEp
           seal == {s \in head.sealed : s.inc = sInc}
           ok == IF served
                 THEN {f \in Open : \E s \in seal : \E b \in Batches :
                          Made(b) /\ Own(b) /\ b >= s.from /\ b <= s.k /\ f \in bat[b].fr}
                 ELSE {}
           gone == IF sInc = inc THEN {r \in rows : r.ep < head.ep} ELSE {}
           left == rows \ gone
       IN /\ served \/ gone # {}
          /\ acked' = acked \cup ok
          /\ ended' = IF served THEN ended \cup (Open \ ok) ELSE ended
          /\ slot' = IF served THEN {} ELSE slot
          /\ sEp' = IF served THEN 0 ELSE sEp
          /\ sStall' = IF served THEN FALSE ELSE sStall
          /\ sFix' = IF served THEN {} ELSE sFix
          /\ IF served THEN Leave
             ELSE pkOk' = Keep(left) /\ UNCHANGED <<px, pEp, pTag, pState, pk, wHead, wReg>>
          /\ rows' = left /\ rev' = IF gone = {} THEN rev ELSE rev + 1
          /\ sRows' = IF sInc = inc THEN left ELSE sRows
          /\ sSeen' = IF gone = {} THEN sSeen ELSE rev + 1
          /\ ev' = Note(ok # {}, "verdict") \cup Note(served /\ px = "waking", "wake_latched")
    /\ UNCHANGED <<inc, term, batv, head, sInc, nf, cl, cnt>>

\* (f) The orphan-row poll shows the head at a row's epoch with `live` off (S, inc).
RuleF ==
    /\ sInc # 0 /\ sInc = inc /\ head.live # sInc
    /\ \E r \in sRows : r.ep = head.ep
    /\ rows' = {r \in rows : r.ep # head.ep} /\ rev' = rev + 1
    /\ sSeen' = rev + 1 /\ sRows' = rows'
    /\ pkOk' = Keep(rows')
    /\ ev' = Note(TRUE, "rule_f")
    /\ UNCHANGED <<inc, term, batv, head, sInc, sEp, sStall, sFix, tkv,
                   px, pEp, pTag, pState, pk, wHead, wReg, cl, cnt>>

\* ---- exits (§12.11.11) and the park (§12.11.16) ----

\* Close: every frame has its outcome; the last head write drops ATTACH.
Close ==
    /\ px = "open" /\ Open = {} /\ head.ep = pEp /\ head.tag = pTag
    /\ head' = [CutAll EXCEPT !.live = 0, !.from = 0]
    /\ px' = "gone" /\ pEp' = 0 /\ pTag' = 0 /\ pState' = {} /\ sEp' = 0 /\ sStall' = FALSE
    /\ UNCHANGED <<regv, batv, sInc, sSeen, sRows, sFix, tkv, pk, pkOk, wHead, wReg, cl, cnt, ev>>

\* Park: close without the write that drops ATTACH. Every frame has its outcome
\* and X is not stalled. A head with nothing to settle may be left as it is. The
\* record takes the head's tag and the incarnation; the slot and X's state go.
\* Mutant park_before_drain: the park does not wait for the slot and the tickets.
Park ==
    /\ px = "open" /\ npark < MaxPark /\ ~sStall
    /\ head.ep = pEp /\ head.tag = pTag
    /\ Mutant = "park_before_drain" \/ Open = {}
    /\ \E write \in IF head.sealed = {} /\ Tail({"made"}) = {} THEN BOOLEAN ELSE {TRUE} :
        /\ head' = IF write THEN CutAll ELSE head
        /\ pk' = [ep |-> pEp, tag |-> head'.tag, inc |-> head.live]
    /\ px' = "parked" /\ pEp' = 0 /\ pTag' = 0 /\ pState' = {} /\ pkOk' = TRUE
    /\ sEp' = IF Mutant = "park_before_drain" THEN sEp ELSE 0
    /\ npark' = npark + 1
    /\ UNCHANGED <<regv, batv, sInc, sSeen, sRows, sStall, sFix, tkv, wHead, wReg, cl, nset, ev>>

\* The record is good only on the incarnation that parked the Place.
\* Mutant wake_ignores_inc: a later incarnation of the same host admits it.
SameInc == Mutant = "wake_ignores_inc" \/ pk.inc = sInc

\* The wake leases a slot: from here the service serves X at the record's epoch.
WakeLease ==
    /\ px = "parked" /\ sInc # 0 /\ sEp \in {0, pk.ep} /\ SameInc
    /\ Rules = "head_lease" => wHead
    /\ Rules = "reg_drop" => pkOk
    /\ px' = "waking" /\ sEp' = pk.ep /\ sStall' = (\E r \in sRows : r.ep = pk.ep)
    /\ UNCHANGED <<regv, batv, head, sInc, sSeen, sRows, sFix, tkv, pEp, pTag, pState, pk, pkOk, wHead, wReg, cl, cnt, ev>>

\* The head GET: the record's bytes, or the wake is refused and the record dropped.
WakeHead ==
    /\ ~wHead
    /\ \/ Rules = "lease_head" /\ px = "waking"
       \/ Rules = "head_lease" /\ px = "parked"
    /\ IF head.tag = pk.tag
       THEN /\ wHead' = TRUE
            /\ UNCHANGED <<px, pk, sEp, sStall, ev>>
       ELSE /\ px' = "gone" /\ pk' = NoPark /\ sEp' = 0 /\ sStall' = FALSE
            /\ ev' = Note(TRUE, "refused")
            /\ UNCHANGED wHead
    /\ UNCHANGED <<regv, batv, head, sInc, sSeen, sRows, sFix, tkv, pEp, pTag, pState, pkOk, wReg, cl, cnt>>

\* Admission writes nothing. X's state is the settled part its entry names. The
\* lease took the entry out of the register, so it is gone with this wake.
\* Mutant wake_keeps_entry: the entry stays and admits another wake.
WakeAdmit ==
    /\ px = "waking"
    /\ IF Rules \in {"lease_head", "head_lease"} THEN wHead ELSE wReg
    /\ px' = "open" /\ pEp' = pk.ep /\ pTag' = pk.tag /\ pState' = head.hist
    /\ pk' = IF Mutant = "wake_keeps_entry" THEN pk ELSE NoPark
    /\ wHead' = FALSE /\ wReg' = FALSE
    /\ ev' = (Note(TRUE, "admit") \cup Note(sInc # inc, "zombie_wake")
              \cup Note(\E r \in rows : r.ep = pk.ep /\ r.st = "Held", "wake_stalled"))
    /\ UNCHANGED <<regv, batv, head, svcv, tkv, pkOk, cl, cnt>>

\* X's holder dies, or drops its Db, with no close and no park while the service
\* lives: the slot is freed (§12.11.1), the tickets end with it, and X's head
\* still names the stream. The next open is a claim.
\* Mutant wake_keeps_entry: the entry the last wake used is still there.
Drop ==
    /\ px \in {"open", "waking"}
    /\ slot' = {} /\ ended' = ended \cup Open
    /\ sEp' = 0 /\ sStall' = FALSE
    /\ IF Mutant = "wake_keeps_entry" /\ px = "open" /\ pk # NoPark
       THEN px' = "parked" /\ pEp' = 0 /\ pTag' = 0 /\ pState' = {} /\ UNCHANGED <<pk, pkOk, wHead, wReg>>
       ELSE Leave
    /\ ev' = Note(px = "open" /\ "admit" \in ev /\ Tail({"made", "out"}) # {}, "wake_dropped")
    /\ UNCHANGED <<regv, batv, head, sInc, sSeen, sRows, sFix, nf, acked, cl, cnt>>

\* ---- election, the terminal fence and the no-hold claim (§12.11.7) ----

\* (d) An election clears the rows. With self the host's own service restarts
\* or re-elects after a latch and its volatile state is gone; otherwise another
\* host elects and this service runs on until its next register read.
Elect(self) ==
    /\ inc < MaxInc
    /\ inc' = inc + 1 /\ rev' = rev + 1 /\ rows' = {} /\ UNCHANGED term
    /\ IF self
       THEN /\ sInc' = inc + 1 /\ sSeen' = rev + 1 /\ sRows' = {} /\ sEp' = 0 /\ sStall' = FALSE /\ sFix' = {}
            /\ slot' = {} /\ ended' = ended \cup Open /\ UNCHANGED <<nf, acked>>
            /\ Leave
       ELSE UNCHANGED <<svcv, tkv, plv>>
    /\ UNCHANGED <<batv, head, cl, cnt, ev>>

\* TERM lands at the first absent seq of an old incarnation.
Fence(i) ==
    /\ i < inc /\ i \notin term
    /\ term' = term \cup {i}
    /\ UNCHANGED <<rev, inc, rows, batv, head, svcv, tkv, plv, cl, cnt, ev>>

\* The host reopens X under its new incarnation by the no-hold claim: the cutoff
\* is the last batch below the fence, and no empty tail is sealed.
ReopenA ==
    /\ px \in {"gone", "parked"} /\ sInc # 0 /\ sInc = inc /\ sEp = 0
    /\ head.live # 0 /\ head.live < sInc /\ head.live \in term
    /\ LET k == Cutoff(head.live, head.from, rev + 1)
           tail == Span(head.live, head.from, k, {"made"})
           add == IF tail = {} THEN {} ELSE {[inc |-> head.live, from |-> head.from, k |-> k]}
       IN head' = [head EXCEPT !.ep = @ + 1, !.tag = @ + 1, !.live = sInc, !.from = nb + 1,
                               !.sealed = @ \cup add]
    /\ px' = "open" /\ pEp' = head.ep + 1 /\ pTag' = head.tag + 1 /\ pState' = Durable
    /\ pk' = NoPark /\ pkOk' = TRUE /\ wHead' = FALSE /\ wReg' = FALSE
    /\ sEp' = head.ep + 1 /\ sStall' = FALSE
    /\ ev' = Note(px = "parked", "park_new_inc")
    /\ UNCHANGED <<regv, batv, sInc, sSeen, sRows, sFix, tkv, cl, cnt>>

\* ---- a claimant on another host, or the host's janitor (§12.11.5) ----

\* Step 1: GET head.
C1(c) ==
    /\ cl[c].st = "idle" /\ head.live # 0
    /\ \A d \in Toks : d < c => cl[d].st # "idle"      \* claimants are alike: they start in order
    /\ cl' = [cl EXCEPT ![c] = [st |-> "got", ep |-> head.ep, tag |-> head.tag, inc |-> head.live,
                                from |-> head.from, k |-> 0, hrev |-> 0, hold |-> FALSE]]
    /\ UNCHANGED <<regv, batv, head, svcv, tkv, plv, cnt, ev>>

\* Step 3: the hold, or the no-hold rule when the register's incarnation is above
\* `live`'s, whose cutoff is the last batch below the fence.
C3(c) ==
    /\ cl[c].st = "got"
    /\ IF cl[c].inc = inc
       THEN /\ rows' = rows \cup {[tok |-> c, ep |-> cl[c].ep, hrev |-> rev + 1, st |-> "Held"]}
            /\ rev' = rev + 1
            /\ cl' = [cl EXCEPT ![c].st = "held", ![c].hrev = rev + 1, ![c].hold = TRUE]
       ELSE /\ cl[c].inc \in term
            /\ cl' = [cl EXCEPT ![c].st = "scanned", ![c].k = Cutoff(cl[c].inc, cl[c].from, rev + 1)]
            /\ UNCHANGED <<rev, rows>>
    /\ UNCHANGED <<inc, term, batv, head, svcv, tkv, plv, cnt, ev>>

\* Step 4: the delta scan fixes the cutoff.
C4(c) ==
    /\ cl[c].st = "held"
    /\ cl' = [cl EXCEPT ![c].st = "scanned", ![c].k = Cutoff(cl[c].inc, cl[c].from, cl[c].hrev)]
    /\ UNCHANGED <<regv, batv, head, svcv, tkv, plv, cnt, ev>>

Abandon(c) == {IF r.tok = c THEN [r EXCEPT !.st = "Abandoned"] ELSE r : r \in rows}

\* Steps 5 and 6: H with Match on step 1's bytes. It seals the tail through the
\* cutoff unless that tail is empty, and moves `live` off S. On Mismatch the
\* claimant abandons its own row (e).
C6(c) ==
    /\ cl[c].st = "scanned"
    /\ IF head.tag = cl[c].tag
       THEN LET add == IF Span(cl[c].inc, cl[c].from, cl[c].k, {"made"}) = {} THEN {}
                       ELSE {[inc |-> cl[c].inc, from |-> cl[c].from, k |-> cl[c].k]}
            IN /\ head' = [head EXCEPT !.ep = @ + 1, !.tag = @ + 1, !.live = 0, !.from = 0,
                                       !.sealed = @ \cup add]
               /\ cl' = [cl EXCEPT ![c] = Claim("done")]
               /\ ev' = Note(px = "parked" /\ cl[c].tag = pk.tag, "rival_on_park")
                        \cup Note(px = "parked" /\ \E r \in rows : r.tok # c /\ r.ep = cl[c].ep /\ r.st = "Held",
                                  "park_janitor")
               /\ UNCHANGED rows
       ELSE /\ rows' = Abandon(c)
            /\ cl' = [cl EXCEPT ![c] = Claim("dead")]
            /\ UNCHANGED <<head, ev>>
    /\ UNCHANGED <<rev, inc, term, batv, svcv, tkv, plv, cnt>>

\* (e) A refusal before H: the claimant abandons its own row. The scan is
\* private, so a refusal before it equals one right after it.
CAbandon(c) ==
    /\ cl[c].st = "scanned"
    /\ rows' = Abandon(c)
    /\ cl' = [cl EXCEPT ![c] = Claim("dead")]
    /\ UNCHANGED <<rev, inc, term, batv, head, svcv, tkv, plv, cnt, ev>>

\* The claimant dies; its row stays Held.
CCrash(c) ==
    /\ cl[c].st = "scanned"
    /\ cl' = [cl EXCEPT ![c] = Claim("dead")]
    /\ UNCHANGED <<regv, batv, head, svcv, tkv, plv, cnt, ev>>

Next ==
    \/ Commit \/ Batch \/ SvcGet \/ AckStale
    \/ \E b \in Batches : Land(b)
    \/ RemoveB \/ SettleA \/ RemoveA \/ SeeHigher \/ RuleF
    \/ Close \/ Park \/ WakeLease \/ WakeHead \/ WakeAdmit \/ Drop
    \/ \E self \in BOOLEAN : Elect(self)
    \/ \E i \in 1..MaxInc : Fence(i)
    \/ ReopenA
    \/ \E c \in Toks : C1(c) \/ C3(c) \/ C4(c) \/ C6(c) \/ CAbandon(c) \/ CCrash(c)

Spec == Init /\ [][Next]_vars

\* ---- invariants ----

\* Lemmas 1 and 2 (§12.11.4, §12.11.5): a frame acked Ok is in the history X's head names.
AckedDurable == acked \subseteq Durable

\* A claim that completed above the epoch the service serves an open X at shows
\* as a row for that epoch, so the ack rule and the wake check both see it.
ClaimVisible ==
    (px = "open" /\ sInc = inc /\ sEp # 0 /\ head.ep > sEp) => \E r \in rows : r.ep = sEp

\* A Held row stands while its claimant's H can still apply on this incarnation:
\* only the serving holder's rules or an election removes it (§12.11.6).
HoldStands ==
    \A c \in Toks :
        (cl[c].st \in {"held", "scanned"} /\ cl[c].hold /\ cl[c].tag = head.tag /\ cl[c].inc = inc)
            => \E r \in rows : r.tok = c /\ r.st = "Held"

\* A parked Place issues no frame: while its record's bytes stand, its slot and its live tail are empty.
ParkedIdle ==
    (px = "parked" /\ head.tag = pk.tag) => (slot = {} /\ Tail({"made", "out"}) = {})

\* The holder's state covers the history its head names, a create that may still land included.
NoStray == (px = "open" /\ head.ep = pEp) => Reach \subseteq pState

\* ---- reachability witnesses (Track on; each must be violated) ----

NoWakeAck == "wake_ack" \notin ev            \* a commit after an admitted wake is acked
NoRivalOnPark == "rival_on_park" \notin ev   \* a claimant's H applies on the parked bytes
NoRefusedWake == "refused" \notin ev         \* the head GET refuses a wake
NoWakeStalled == "wake_stalled" \notin ev    \* a wake is admitted under a Held row
NoWakeUnheld == "wake_unheld" \notin ev      \* that Place settles, is unheld by (a) and acked
NoParkAbandon == "park_abandon" \notin ev    \* (b) removes an abandoned row of a parked Place
NoParkNewInc == "park_new_inc" \notin ev     \* a parked Place reopens under a later incarnation
NoZombieWake == "zombie_wake" \notin ev      \* a deposed service admits a wake
NoVerdict == "verdict" \notin ev             \* a sealed cutoff ends a stalled frame Ok
NoWakeLatched == "wake_latched" \notin ev    \* a claim completes between a wake's lease and its head GET
NoParkJanitor == "park_janitor" \notin ev    \* a second claim clears a dead claimant's row on a parked Place
NoRuleF == "rule_f" \notin ev                \* (f) removes a row after a close
NoWakeDropped == "wake_dropped" \notin ev    \* a woken holder dies with frames in its live tail

=============================================================================
