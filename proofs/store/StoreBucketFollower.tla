-------------------------- MODULE StoreBucketFollower --------------------------
EXTENDS Naturals, FiniteSets, StoreBucketCheckpoint

VARIABLES objects, flight, crashed, damaged, lease, reader
vars == <<authority, seen, objects, flight, crashed, damaged, lease, reader>>

\* The CAS compares the full expected head. Two immutable candidates can have
\* the same position and claim pair and different digests.
First == Id(1, 1, 1)
Left  == Id(2, 1, 2)
Right == Id(2, 1, 3)
Child(c) == Id(3, 1, c.digest + 2)
Candidates == {Left, Right, Child(Left), Child(Right)}
Class(c) == IF c.pos = 2 THEN "M" ELSE "T"
Key(kind, c) == <<kind, c.digest>>
Shared == <<"pack", 0>>
Private(c) == Key("pack", c)
Metadata(c) == {Key("checkpoint", c), Key("manifest", c), Key("locator", c)}
Closure(c) == Metadata(c) \cup {Shared, Private(c)}
Needed(ids) == UNION {Closure(c) : c \in ids}

\* A capture uses its checkpoint's manifest for the descriptor and locator.
\* A parked read keeps that complete capture across later observations.
Demand(c) == IF Class(c) = "M" THEN Shared ELSE Private(c)
Capture(c) == [id |-> c, class |-> Class(c), primary |-> Private(c), root |-> Demand(c),
               locator |-> Key("locator", c)]
Read(phase, cap, owner, warm) ==
    [phase |-> phase, cap |-> cap, owner |-> owner, warm |-> warm]
InitialHead == Head(First, {})
Init ==
    /\ authority = InitialHead /\ seen = InitialHead
    /\ objects = Closure(First) /\ flight = [pending |-> FALSE, reply |-> "idle"] /\ crashed = FALSE
    /\ damaged = {} /\ lease = TRUE
    /\ reader = Read("idle", Capture(First), "follower", FALSE)

Expected(c) == CASE c.pos = 2 -> InitialHead
                  [] c = Child(Left) -> Head(Left, {First})
                  [] OTHER -> Head(Right, {First})
Create(c) ==
    /\ authority = Expected(c)
    /\ \/ objects' = objects \cup {Private(c)}
       \/ /\ Private(c) \in objects \/ Mutant = "head_before_last_pack"
          /\ objects' = objects \cup {Key("locator", c)}
       \/ /\ Key("locator", c) \in objects
          /\ objects' = objects \cup {Key("manifest", c)}
       \/ /\ Key("manifest", c) \in objects
          /\ objects' = objects \cup {Key("checkpoint", c)}
    /\ UNCHANGED <<authority, seen, flight, crashed, damaged, lease, reader>>

\* Left issues one conditional write. An unknown reply covers both an
\* unapplied request and an applied write. Only the identical request may
\* still apply. Right races it at the same expected head.
Ready(c) == Metadata(c) \subseteq objects
Issue ==
    /\ flight.reply = "idle" /\ ~crashed /\ authority = InitialHead /\ Ready(Left)
    /\ flight' = [pending |-> TRUE, reply |-> "waiting"]
    /\ UNCHANGED <<authority, seen, objects, crashed, damaged, lease, reader>>
Apply(c) ==
    /\ Ready(c)
    /\ c = Left => flight.pending
    /\ CAS(Expected(c), c, {Expected(c).tip})
    /\ flight' = IF c = Left THEN [flight EXCEPT !.pending = FALSE] ELSE flight
    /\ UNCHANGED <<seen, objects, crashed, damaged, lease, reader>>
Resolve ==
    /\ flight.reply = "waiting"
    /\ LET replies == IF authority = InitialHead THEN {"undecided"}
                     ELSE IF authority.tip = Left THEN {"advanced", "undecided"}
                     ELSE {"fenced", "undecided"}
       IN \E r \in replies : flight' = [flight EXCEPT !.reply = r]
    /\ UNCHANGED <<authority, seen, objects, crashed, damaged, lease, reader>>
CrashReopen ==
    /\ ~crashed /\ crashed' = TRUE /\ lease' = FALSE
    /\ flight' = [flight EXCEPT !.reply = IF flight.pending THEN "abandoned" ELSE "closed"]
    /\ reader.owner # "holder"
    /\ UNCHANGED <<authority, seen, objects, damaged, reader>>

ObserveHead ==
    /\ Observe
    /\ UNCHANGED <<authority, objects, flight, crashed, damaged, lease, reader>>
Expire ==
    /\ lease /\ lease' = FALSE
    /\ UNCHANGED <<authority, seen, objects, flight, crashed, damaged, reader>>

\* Reclaim sweeps below the selected frontier, and independent
\* out-of-band loss of one pack. Loss is recorded separately so the closure
\* invariant detects GC removing a protected key even in damage runs.
Reclaim ==
    LET protected == IF Mutant = "latest_locator_only" THEN Closure(authority.tip)
                     ELSE Needed(Retained(authority)) \cup (IF lease THEN Closure(First) ELSE {})
        old == {c \in {First, Left, Right} : c.pos < authority.tip.pos}
    IN /\ objects' = objects \ (Needed(old) \ protected)
       /\ UNCHANGED <<authority, seen, flight, crashed, damaged, lease, reader>>
Damage ==
    /\ damaged = {}
    /\ damaged' = {reader.cap.root} /\ reader.cap.root \in objects
    /\ UNCHANGED <<authority, seen, objects, flight, crashed, lease, reader>>

Begin ==
    /\ reader.phase = "idle"
    /\ \E owner \in {"follower", "holder"}, c \in Retained(seen) :
         /\ Key("manifest", c) \in objects
         /\ owner = "holder" => c = First /\ lease
         /\ reader' = Read("binding", [reader.cap EXCEPT !.id = c, !.class = Class(c),
                                      !.primary = Private(c)], owner, FALSE)
    /\ UNCHANGED <<authority, seen, objects, flight, crashed, damaged, lease>>

Bind ==
    LET c == reader.cap.id
    IN /\ reader.phase = "binding"
       /\ Metadata(c) \subseteq objects
       /\ reader' = [reader EXCEPT !.phase = "waiting", !.cap.root = Demand(c),
                                   !.cap.locator = Key("locator", c)]
       /\ UNCHANGED <<authority, seen, objects, flight, crashed, damaged, lease>>
Warm ==
    /\ reader.phase = "waiting" /\ reader.cap.root \in (objects \ damaged)
    /\ reader' = [reader EXCEPT !.warm = TRUE]
    /\ UNCHANGED <<authority, seen, objects, flight, crashed, damaged, lease>>

Alive(h) == IF reader.owner = "holder" THEN lease
            ELSE IF Mutant = "every_head_evicts" THEN reader.cap.id = h.tip
            ELSE Live(h, reader.cap.id)
Missing == reader.cap.root \notin (objects \ damaged)
Fetch ==
    /\ reader.phase = "waiting"
    /\ reader' = [reader EXCEPT !.phase =
         IF ~reader.warm /\ Missing THEN "missing" ELSE "ready"]
    /\ UNCHANGED <<authority, seen, objects, flight, crashed, damaged, lease>>

\* Results are terminal so their independent oracle uses the observation at
\* release. An authoritative miss requires a new witness after Fetch. A failed
\* witness preserves transport failure and installs no invented observation.
Finish ==
    /\ \/ /\ reader.phase = "ready" /\ seen' = seen
          /\ reader' = [reader EXCEPT !.phase = ColdResult(Alive(seen), reader.warm)]
       \/ /\ reader.phase = "missing"
          /\ \/ /\ seen' = seen
                /\ reader' = [reader EXCEPT !.phase =
                      IF Alive(seen) THEN "Transport" ELSE "MissingReclaimed"]
             \/ /\ Observe
                /\ reader' = [reader EXCEPT !.phase =
                      IF ~Alive(authority) \/ Mutant = "missing_is_reclaim" THEN "MissingReclaimed"
                      ELSE "Absent"]
    /\ UNCHANGED <<authority, objects, flight, crashed, damaged, lease>>

Next ==
    /\ reader.phase \in {"idle", "binding", "waiting", "ready", "missing"}
    /\ \/ \E c \in Candidates : Create(c) \/ Apply(c)
       \/ Issue \/ Resolve \/ CrashReopen \/ Reclaim \/ Damage \/ Expire
       \/ ObserveHead \/ Begin \/ Bind \/ Warm \/ Fetch \/ Finish
Spec == Init /\ [][Next]_vars

HeadComplete == Closure(authority.tip) \subseteq objects
ProtectedClosure == Needed(Retained(authority)) \cup (IF lease THEN Closure(First) ELSE {}) \subseteq objects
WholeCapture == reader.phase # "binding" => reader.cap = Capture(reader.cap.id)
Owed == IF reader.owner = "holder" THEN lease ELSE Live(seen, reader.cap.id)
AckSelected == flight.reply = "advanced" => Left \in Retained(authority)
NoLostReplyRace == ~(flight.reply = "fenced" /\ authority.tip = Right)
NoLateCAS == ~(flight.reply = "abandoned" /\ authority.tip = Left)
NoExpiredValue == reader.phase = "Value" => Owed
NoFalseReclaim == reader.phase = "Reclaimed" => ~Owed
MissingVerdict == /\ reader.phase = "Absent" => seen = authority /\ Owed /\ Missing
                  /\ reader.phase = "MissingReclaimed" => ~Owed /\ Missing
                  /\ reader.phase = "Transport" => Owed
NoRetainedRead == ~(reader.phase = "Value" /\ reader.owner = "follower"
                    /\ reader.cap.id = First /\ seen.tip.pos = 2 /\ ~reader.warm)
NoPresentReclaim == ~(reader.phase = "Reclaimed" /\ reader.owner = "follower"
                      /\ reader.warm /\ ~Missing /\ ~Live(seen, reader.cap.id))
=============================================================================
