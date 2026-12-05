---------------------------- MODULE FleetControl ----------------------------
(*
 * Shared Fleet controller election (docs/spec/fleet.md FLT-3, STORE-SPEC §12.3
 * "Progress-conditioned claim"), written independently of
 * core/programs/fleet/control_store.hirsel `elect_controller`.
 *
 * One objects@1 head register holds (epoch, holder, progress) and an ETag
 * (`version`). Every head write is an If-Match PUT that is applied or refused
 * later, and its reply can be lost. The incumbent commits beats under its
 * claim. A standby observes the head once per beat, and any change of claim or
 * progress, or an unhealthy observer interval, restarts its window. After
 * `Window` unchanged healthy observations (the window plus jitter) it re-reads
 * the head, checks both expectations, and sends an Adopt PUT conditioned on
 * that read's ETag. A controller whose write is refused, or whose reply is
 * lost, exits and later restarts as a standby.
 *
 * Safety, as in etcd-raft's CheckQuorum lease: at most one controller acts
 * per progress epoch. A controller acts when a head write it sent is applied
 * or when it answers a maintenance check from a GET that shows its own claim.
 * A deposed controller's head writes are never applied after its successor's, and
 * every Adopt replaces exactly the head its window watched.
 *
 * TLC 2026.11.26 (rev 1138302, pinned in proofs/formal_tools.py), FleetControl.cfg:
 *   Ctrls = {1, 2, 3}, Window = 2, MaxWrites = 4
 *   4,567,689 states generated, 888,126 distinct states, depth 37, no error
 *   (29 s with 4 workers). MaxWrites = 5 also passes: 32,901,991 generated,
 *   6,392,208 distinct, depth 43.
 * FleetControlWitness.cfg must reach a successful Adopt, and
 * FleetControlNegative.cfg (Adopt checks the pair only, the expect_progress =
 * None claim) must violate only AdoptReplacesWatchedHead (37,288 distinct
 * states, exhaustive).
 *)
EXTENDS Naturals, Sequences, FiniteSets

CONSTANTS
    Ctrls,     \* Controller service instances, e.g. {1, 2, 3}
    Window,    \* Unchanged healthy observations a standby needs before it claims
    MaxWrites  \* Bound on head PUTs sent, for TLC

None == [epoch |-> 0, holder |-> 0, progress |-> 0]

VARIABLES
    head,      \* [epoch, holder, progress, version]: the objects@1 head and its ETag
    role,      \* "lead" | "standby" | "exited"
    mine,      \* A leader's claim and progress: [epoch, holder, progress]
    etag,      \* The version of a leader's own last applied head write (its If-Match)
    seen,      \* A standby's last observation [epoch, holder, progress], or None
    quiet,     \* Unchanged healthy observations since the standby's last reset
    net,       \* Head PUTs sent and not yet applied or refused
    replies,   \* Replies to applied or refused PUTs, not yet delivered
    holders,   \* Next fresh holder (fresh random 16 bytes per physical open)
    sent,      \* Head writes sent so far
    log,       \* Applied head writes, in register order
    answers    \* Maintenance answers given as current: [ctrl, epoch]

vars == <<head, role, mine, etag, seen, quiet, net, replies, holders, sent, log, answers>>

Pair(r) == [epoch |-> r.epoch, holder |-> r.holder, progress |-> r.progress]

\* The full claim check: pair and entry sequence (ClaimAuth expect + expect_progress).
ClaimMatches(o, h) == o.epoch = h.epoch /\ o.holder = h.holder /\ o.progress = h.progress
\* The negative control: the pair alone, as with expect_progress = None.
PairMatches(o, h) == o.epoch = h.epoch /\ o.holder = h.holder

Busy(c) == (\E m \in net : m.from = c) \/ (\E r \in replies : r.to = c)

Init ==
    /\ head = [epoch |-> 1, holder |-> 1, progress |-> 0, version |-> 1]
    /\ role = [c \in Ctrls |-> IF c = 1 THEN "lead" ELSE "standby"]
    /\ mine = [c \in Ctrls |-> IF c = 1 THEN Pair(head) ELSE None]
    /\ etag = [c \in Ctrls |-> IF c = 1 THEN 1 ELSE 0]
    /\ seen = [c \in Ctrls |-> None]
    /\ quiet = [c \in Ctrls |-> 0]
    /\ net = {}
    /\ replies = {}
    /\ holders = 2
    /\ sent = 0
    /\ log = <<[epoch |-> 1, holder |-> 1, writer |-> 1, kind |-> "genesis",
                watched |-> 0, replaced |-> 0]>>
    /\ answers = {}

Send(c, m) ==
    /\ net' = net \cup {m}
    /\ sent' = sent + 1

\* The incumbent commits one transaction (a beat or any other control commit).
Beat(l) ==
    /\ role[l] = "lead"
    /\ ~Busy(l)
    /\ sent < MaxWrites
    /\ Send(l, [from |-> l, kind |-> "beat", if_match |-> etag[l],
                new |-> [mine[l] EXCEPT !.progress = @ + 1], watched |-> 0])
    /\ UNCHANGED <<head, role, mine, etag, seen, quiet, replies, holders, log, answers>>

\* One observer GET. A changed claim or progress, or an unhealthy interval, restarts the window.
Observe(c, healthy) ==
    /\ role[c] = "standby"
    /\ ~Busy(c)
    /\ LET now == Pair(head)
           reset == now # seen[c] \/ ~healthy
       IN /\ seen' = [seen EXCEPT ![c] = now]
          /\ quiet' = [quiet EXCEPT ![c] = IF reset THEN 0 ELSE IF @ < Window THEN @ + 1 ELSE @]
    /\ UNCHANGED <<head, role, mine, etag, net, replies, holders, sent, log, answers>>

\* After a full window the standby re-reads the head and sends its Adopt CAS
\* conditioned on that read's ETag, or is refused Superseded before any write.
Claim(c) ==
    /\ role[c] = "standby"
    /\ ~Busy(c)
    /\ quiet[c] >= Window
    /\ sent < MaxWrites
    /\ IF ClaimMatches(seen[c], head)
       THEN /\ Send(c, [from |-> c, kind |-> "adopt", if_match |-> head.version,
                        new |-> [epoch |-> head.epoch + 1, holder |-> holders,
                                 progress |-> head.progress + 1],
                        watched |-> seen[c].progress])
            /\ holders' = holders + 1
            /\ UNCHANGED <<seen, quiet>>
       ELSE /\ seen' = [seen EXCEPT ![c] = None]
            /\ quiet' = [quiet EXCEPT ![c] = 0]
            /\ UNCHANGED <<net, sent, holders>>
    /\ UNCHANGED <<head, role, mine, etag, replies, log, answers>>

\* The bucket decides one PUT: If-Match against the current ETag.
Apply(m) ==
    /\ m \in net
    /\ net' = net \ {m}
    /\ IF head.version = m.if_match
       THEN /\ head' = [epoch |-> m.new.epoch, holder |-> m.new.holder,
                        progress |-> m.new.progress, version |-> head.version + 1]
            /\ log' = Append(log, [epoch |-> m.new.epoch, holder |-> m.new.holder,
                                   writer |-> m.from, kind |-> m.kind,
                                   watched |-> m.watched, replaced |-> head.progress])
            /\ replies' = replies \cup {[to |-> m.from, ok |-> TRUE, kind |-> m.kind,
                                         new |-> m.new, version |-> head.version + 1]}
       ELSE /\ replies' = replies \cup {[to |-> m.from, ok |-> FALSE, kind |-> m.kind,
                                         new |-> m.new, version |-> 0]}
            /\ UNCHANGED <<head, log>>
    /\ UNCHANGED <<role, mine, etag, seen, quiet, holders, sent, answers>>

Deliver(r) ==
    /\ r \in replies
    /\ replies' = replies \ {r}
    /\ IF r.ok
       THEN /\ role' = [role EXCEPT ![r.to] = "lead"]
            /\ mine' = [mine EXCEPT ![r.to] = r.new]
            /\ etag' = [etag EXCEPT ![r.to] = r.version]
            /\ UNCHANGED <<seen, quiet>>
       ELSE IF r.kind = "adopt"
            \* Superseded: the standby keeps observing from a fresh window.
            THEN /\ seen' = [seen EXCEPT ![r.to] = None]
                 /\ quiet' = [quiet EXCEPT ![r.to] = 0]
                 /\ UNCHANGED <<role, mine, etag>>
            \* A refused beat: the controller lost its Bucket writer and exits.
            ELSE /\ role' = [role EXCEPT ![r.to] = "exited"]
                 /\ mine' = [mine EXCEPT ![r.to] = None]
                 /\ UNCHANGED <<etag, seen, quiet>>
    /\ UNCHANGED <<head, net, holders, sent, log, answers>>

\* Asymmetric isolation: the PUT applied, the reply never arrives, and the
\* sender times out and exits whether or not it had won.
LoseReply(r) ==
    /\ r \in replies
    /\ replies' = replies \ {r}
    /\ role' = [role EXCEPT ![r.to] = "exited"]
    /\ mine' = [mine EXCEPT ![r.to] = None]
    /\ seen' = [seen EXCEPT ![r.to] = None]
    /\ quiet' = [quiet EXCEPT ![r.to] = 0]
    /\ UNCHANGED <<head, etag, net, holders, sent, log, answers>>

\* A maintenance check is answered current only from a GET that shows the
\* leader's own claim (current_archive_owner).
Answer(l) ==
    /\ role[l] = "lead"
    /\ head.epoch = mine[l].epoch /\ head.holder = mine[l].holder
    /\ [ctrl |-> l, epoch |-> head.epoch] \notin answers
    /\ answers' = answers \cup {[ctrl |-> l, epoch |-> head.epoch]}
    /\ UNCHANGED <<head, role, mine, etag, seen, quiet, net, replies, holders, sent, log>>

Restart(c) ==
    /\ role[c] = "exited"
    /\ ~Busy(c)
    /\ role' = [role EXCEPT ![c] = "standby"]
    /\ seen' = [seen EXCEPT ![c] = None]
    /\ quiet' = [quiet EXCEPT ![c] = 0]
    /\ etag' = [etag EXCEPT ![c] = 0]
    /\ UNCHANGED <<head, mine, net, replies, holders, sent, log, answers>>

\* Stalls and isolation are interleavings in which a controller takes no step.
Next ==
    \/ \E c \in Ctrls : Beat(c) \/ Claim(c) \/ Answer(c) \/ Restart(c)
    \/ \E c \in Ctrls, h \in BOOLEAN : Observe(c, h)
    \/ \E m \in net : Apply(m)
    \/ \E r \in replies : Deliver(r) \/ LoseReply(r)

Spec == Init /\ [][Next]_vars

(* ---- Safety ---- *)

TypeOK ==
    /\ \A c \in Ctrls : role[c] \in {"lead", "standby", "exited"}
    /\ \A c \in Ctrls : quiet[c] \in 0..Window
    /\ sent <= MaxWrites

Writer(e) == {log[i].writer : i \in {j \in DOMAIN log : log[j].epoch = e}}
Answerer(e) == {a.ctrl : a \in {b \in answers : b.epoch = e}}

\* At most one controller acts per progress epoch.
OneActorPerEpoch ==
    \A e \in 1..(head.epoch) : Cardinality(Writer(e) \cup Answerer(e)) <= 1

\* A deposed controller's head write never lands after its successor's.
DeposedWritesNothing ==
    \A i, j \in DOMAIN log : i < j => log[i].epoch <= log[j].epoch

\* Every Adopt replaced exactly the progress its window watched: a beat
\* committed during the window always vetoes the takeover.
AdoptReplacesWatchedHead ==
    \A i \in DOMAIN log : log[i].kind = "adopt" => log[i].replaced = log[i].watched

\* Two controllers that both believe they lead hold different epochs, and only
\* the one at the head's epoch can still act.
LeadersHoldDistinctEpochs ==
    \A a, b \in Ctrls : (a # b /\ role[a] = "lead" /\ role[b] = "lead") => mine[a].epoch # mine[b].epoch

\* Witness: TLC must reach a successful takeover.
NoAdoptApplied == \A i \in DOMAIN log : log[i].kind # "adopt"

=============================================================================
