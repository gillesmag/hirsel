------------------------ MODULE StoreBucketResidency ------------------------
EXTENDS StoreRetention

\* One bound Place, ordinary retain = 1, one unarchived GROUP between cuts.
\* Every checkpoint has a private Memory collection-map pack. Its held base
\* and intervening GROUP cost four additional units when Cold packs are shared
\* (CoveredCut's tight budget). The next cut therefore evicts the older base.
VARIABLES authority, seen, captured, physical, step
B == INSTANCE StoreBucketCheckpoint
allVars == <<vars, archive, authority, seen, captured, physical, step>>
Checkpoint(q, g) == B!Id(q, 1, <<g.hres, g.hrefs, g.pin, g.queue, g.listed>>)
InitialArchive == [ArchiveInitial EXCEPT !.history = <<HistoryUnit({1}, 2)>>,
                                         !.source = {Unit(1), Pack(1)}]
CycleInit ==
    /\ physical = [p \in Packs |-> 0]
    /\ InitFor("M") /\ archive = InitialArchive
    /\ authority = B!Head(Checkpoint(1, gen), {}) /\ seen = authority
    /\ captured = [id |-> Checkpoint(1, gen), ref |-> Mem] /\ step = 1

Publish(op) ==
    /\ Cut(op, 0, TRUE, TRUE)
    /\ LET a == archive
           q == Current(a) + 2
           frontier == a.history[q-2].frontier
           h == Append(a.history, HistoryUnit({}, frontier))
           fresh == files' \ files
           mapPack == frontier + Cardinality(fresh)
           names == [p \in Packs |-> IF p \in fresh THEN frontier ELSE physical[p]]
           packs == {names[p] : p \in gen'.listed} \cup {mapPack}
           after == CoveredCut(a, h, packs, mapPack+1,
                               {Pack(names[p]) : p \in fresh} \cup {Unit(q-1), Pack(mapPack)})
           earlier == {c \in B!Retained(authority) : c.pos \in after.hold}
       IN /\ archive' = after /\ physical' = names
          /\ authority.tip = Checkpoint(Current(a), gen)
          /\ B!CAS(B!Head(Checkpoint(Current(a), gen), authority.mark), Checkpoint(q, gen'), earlier)
    /\ UNCHANGED <<seen, captured>>

Advance(op) == Publish(op) /\ step' = step + 1
Local(action) == action /\ UNCHANGED <<authority, archive, seen, captured, physical>> /\ step' = step + 1

\* The read parks on the selected Cold root. Its pack is independently held
\* by gen.pin. No Follower action extends a writer lease or puts a remote key.
ObserveCut ==
    /\ B!Observe /\ UNCHANGED <<vars, archive, authority, captured, physical>> /\ step' = step + 1
TakeCapture ==
    /\ seen = authority /\ gen.hres = "T" /\ gen.hrefs[1].k = "C"
    /\ captured' = [id |-> seen.tip, ref |-> gen.hrefs[1]]
    /\ UNCHANGED <<vars, archive, authority, seen, physical>> /\ step' = step + 1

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

SelectedCut == authority.tip = Checkpoint(Current(archive), gen)
               /\ {Pack(physical[p]) : p \in gen.listed} \subseteq Closure(archive.history, Current(archive))
BoundMark == Cardinality(B!Retained(authority)) <= 2
             /\ \A c \in B!Retained(authority) : Closure(archive.history, c.pos) \subseteq archive.source
NoResidencyCycle == ~(step = 14 /\ crashes = 1 /\ gen.hres = "T"
                      /\ gen.hrefs[1].k = "C" /\ gen.hrefs[1].s > captured.ref.s)
=============================================================================
