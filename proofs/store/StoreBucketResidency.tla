------------------------ MODULE StoreBucketResidency ------------------------
EXTENDS StoreRetention

\* One Bucket Place with ordinary retain = 1: each cut keeps only its
\* immediately preceding checkpoint in MARK and evicts the one before it.
\* Every checkpoint has a private Memory collection-map pack.
VARIABLES history, source, authority, seen, captured, physical, chunk, step
B == INSTANCE StoreBucketCheckpoint
allVars == <<vars, history, source, authority, seen, captured, physical, chunk, step>>
Unit(q) == <<"unit", q>>
Pack(g) == <<"pack", g>>
Closure(hist, q) == {Unit(q)} \cup {Pack(p) : p \in hist[q].packs}
\* Pack 1 holds a direct frame shared across both residencies. Its current
\* head edge transfers at conversion. A later sweep files the kill against
\* the pin, and unpin releases that charge.
DirectPack == 1
InitialChunk == [head |-> TRUE, pinned |-> FALSE, cell |-> FALSE, live |-> 1]
NextChunk(op) ==
    CASE op = "pin" -> [chunk EXCEPT !.pinned = chunk.head]
      [] op = "plain" /\ chunk.head ->
            [chunk EXCEPT !.head = FALSE, !.cell = chunk.pinned,
                          !.live = IF chunk.pinned THEN @ ELSE 0]
      [] op = "unpin" -> [chunk EXCEPT !.pinned = FALSE, !.cell = FALSE,
                                       !.live = IF chunk.cell THEN 0 ELSE @]
      [] OTHER -> chunk
Checkpoint(q, g, d) == B!Id(q, 1, <<g.hres, g.hrefs, g.pin, g.queue, g.listed, d>>)
InitialHistory == <<[packs |-> {DirectPack, 2}, frontier |-> 3]>>
InitialSource == {Unit(1), Pack(DirectPack), Pack(2)}
CycleInit ==
    /\ physical = [p \in Packs |-> 0]
    /\ InitFor("M") /\ history = InitialHistory /\ source = InitialSource /\ chunk = InitialChunk
    /\ authority = B!Head(Checkpoint(1, gen, chunk), {}) /\ seen = authority
    /\ captured = [id |-> Checkpoint(1, gen, chunk), ref |-> Mem] /\ step = 1

Publish(op) ==
    /\ Cut(op, 0, TRUE, TRUE)
    /\ LET q == Len(history) + 1
           frontier == history[q - 1].frontier
           fresh == files' \ files
           mapPack == frontier + Cardinality(fresh)
           names == [p \in Packs |-> IF p \in fresh THEN frontier ELSE physical[p]]
           d == NextChunk(op)
           packs == {names[p] : p \in gen'.listed} \cup {mapPack}
                    \cup (IF d.head \/ d.pinned THEN {DirectPack} ELSE {})
           earlier == {authority.tip}
       IN /\ history' = Append(history, [packs |-> packs, frontier |-> mapPack + 1])
          /\ source' = source \cup {Unit(q), Pack(mapPack)} \cup {Pack(names[p]) : p \in fresh}
          /\ physical' = names /\ chunk' = d
          /\ authority.tip = Checkpoint(Len(history), gen, chunk)
          /\ B!CAS(B!Head(Checkpoint(Len(history), gen, chunk), authority.mark), Checkpoint(q, gen', d), earlier)
    /\ UNCHANGED <<seen, captured>>

Advance(op) == Publish(op) /\ step' = step + 1
Local(action) == action /\ UNCHANGED <<authority, history, source, seen, captured, physical, chunk>> /\ step' = step + 1

\* The read parks on the selected Cold root. Its pack is independently held
\* by gen.pin. No Follower action extends a writer lease or puts a remote key.
ObserveCut ==
    /\ B!Observe /\ UNCHANGED <<vars, history, source, authority, captured, physical, chunk>> /\ step' = step + 1
TakeCapture ==
    /\ seen = authority /\ gen.hres = "T" /\ gen.hrefs[1].k = "C"
    /\ captured' = [id |-> seen.tip, ref |-> gen.hrefs[1]]
    /\ UNCHANGED <<vars, history, source, authority, seen, physical, chunk>> /\ step' = step + 1

CycleNext ==
    CASE step = 1 -> Advance("toTiered")
      [] step = 2 -> Local(Capture)
      [] step = 3 -> Advance("pin")
      [] step = 4 -> ObserveCut
      [] step = 5 -> TakeCapture
      [] step = 6 -> Advance("toMemory")
      [] step = 7 -> ObserveCut
      [] step = 8 -> /\ captured.ref \in gen.queue /\ gen.hres = "M"
                     /\ B!Live(seen, captured.id) /\ captured.ref.p \in files
                     /\ Advance("plain")
      [] step = 9 -> /\ gen.queue = {} /\ ObserveCut
      [] step = 10 -> /\ ~B!Live(seen, captured.id)
                      /\ B!ColdResult(B!Live(seen, captured.id), TRUE) = "Reclaimed"
                      /\ gen.pin.on /\ gen.pin.refs[1] = captured.ref /\ captured.ref.p \in files
                      /\ Local(Expire)
      [] step = 11 -> Local(Crash)
      [] step = 12 -> /\ gen.pin.refs[1] = captured.ref /\ Advance("unpin")
      [] step = 13 -> /\ IsIdleGen(gen) /\ captured.ref.p \notin gen.listed /\ Advance("toTiered")
      [] OTHER -> FALSE
CycleSpec == CycleInit /\ [][CycleNext]_allVars

DirectCharge == /\ chunk.live = IF chunk.head \/ chunk.pinned THEN 1 ELSE 0
                /\ (chunk.head \/ chunk.pinned) => DirectPack \in history[Len(history)].packs
SelectedCut == authority.tip = Checkpoint(Len(history), gen, chunk)
               /\ {Pack(physical[p]) : p \in gen.listed} \subseteq Closure(history, Len(history))
BoundMark == Cardinality(B!Retained(authority)) <= 2
             /\ \A c \in B!Retained(authority) : Closure(history, c.pos) \subseteq source
NoResidencyCycle == ~(step = 14 /\ crashes = 1 /\ gen.hres = "T"
                      /\ gen.hrefs[1].k = "C" /\ gen.hrefs[1].s > captured.ref.s)
=============================================================================
