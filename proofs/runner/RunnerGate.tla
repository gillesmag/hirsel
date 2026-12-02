---------------------------- MODULE RunnerGate ----------------------------
(*
 * Bounded model of the Runner head's output gate over group commit
 * (RUNNER-SPEC H1-H4, V2-V4, §3.1 "Head work"; STORE-SPEC §1.8, §3.3).
 *
 * The head executes calls in order and appends one commit record per fresh
 * execution. A record is (stream, position, reply). The reply of execution n
 * is the number n, so two executions of one position never agree by chance.
 * The journal is the record sequence: no group boundary is stored.
 *
 * Seal rule (completion-clocked): the head hands the unsealed records to the
 * writer when no write is in flight. A write in flight is the only thing
 * that delays a seal, so the next group seals at write completion. There is
 * no count and no timer. The byte cap can hand a proper prefix of the open
 * group to an idle writer (Cap), and the head can close its group of outcome
 * rows while a write is in flight (Close: an event boundary, an empty inbox).
 * Write depth is one. The writer is idle again once the device holds
 * its write (WriteDone, the buffer back); its acknowledgement reaches the head
 * later (Ack), so the next group can be handed before the head has taken it.
 *
 * G1: a row leaves the process only after the cumulative acknowledgement
 * covers the commit it depends on, and rows leave in commit order.
 * A commitless answer (a duplicate, a refusal) depends on `seen`, the last
 * commit the head had assigned when it decided.
 * G2: the recovered records and every reply are functions of the record
 * sequence alone. A crash keeps a prefix of the records, which may end
 * inside the write in flight.
 *
 * H1: a stream has one worker from its commit until its row is released. A
 * request for the worker's position joins it and is owed its own row. A
 * request for another position waits.
 *)
EXTENDS Naturals, Sequences, FiniteSets

CONSTANTS NStreams, MaxPos, MaxSend, MaxCrash, Mutant

Streams == 1..NStreams
Positions == 1..MaxPos

VARIABLES
    up,       \* the Place is open
    mem,      \* the head's record sequence: the recovered prefix, then this open's commits
    disk,     \* the records the device holds, a prefix of every mem since they were written
    sealed,   \* records 1..sealed have been handed to the writer
    flight,   \* the write in flight ends at this record (0: the writer is idle)
    acks,     \* acknowledgements the writer sent that the head has not taken, oldest first
    acked,    \* the cumulative acknowledgement the head has taken
    front,    \* the cumulative watermark received by this generation's Front
    closed,   \* the open group holds the rows decided after record `closed`
    open,     \* the open group's outcome rows, in decision order
    held,     \* closed groups not yet released, oldest first: [from, upto, rows]
    out,      \* every row that left the process, in order
    cur,      \* the position each stream's client is working on
    inbox,    \* sends at the head: (stream, position) -> count
    sends,    \* client sends so far
    nextr,    \* the next execution's reply
    crashes

vars == <<up, mem, disk, sealed, flight, acks, acked, front, closed, open, held, out, cur, inbox, sends,
          nextr, crashes>>

Max(a, b) == IF a >= b THEN a ELSE b
Min(a, b) == IF a <= b THEN a ELSE b

Of(m, s) == {k \in 1..Len(m) : m[k].s = s}
Latest(m, s) == IF Of(m, s) = {} THEN 0
                ELSE CHOOSE p \in Positions : (\E k \in Of(m, s) : m[k].p = p)
                                              /\ \A k \in Of(m, s) : m[k].p <= p
Stored(m, s, p) == LET k == CHOOSE k \in Of(m, s) : m[k].p = p IN m[k].r

\* A row: the answer to one send. `dep` is the commit it depends on: its own
\* for a commit's reply (c), `seen` for a commitless answer. `safe` is set as
\* the row leaves: the device held `dep` at that moment.
Row(s, p, r, dep, c) ==
    [s |-> s, p |-> p, r |-> r, dep |-> dep, c |-> c, ep |-> crashes, safe |-> FALSE, covered |-> FALSE]
Leave(rows) == [i \in DOMAIN rows |-> [rows[i] EXCEPT !.safe = rows[i].dep <= Len(disk),
                                        !.covered = rows[i].dep <= front]]

\* The worker of a stream: the position whose commit row is not yet released.
Workers(rows, s) == {i \in DOMAIN rows : rows[i].s = s /\ rows[i].c}
HeldAt(s) == {g \in DOMAIN held : Workers(held[g].rows, s) # {}}
Busy(s) ==
    IF Workers(open, s) # {} THEN open[CHOOSE i \in Workers(open, s) : TRUE].p
    ELSE IF HeldAt(s) # {}
         THEN LET g == CHOOSE g \in HeldAt(s) : TRUE
              IN held[g].rows[CHOOSE i \in Workers(held[g].rows, s) : TRUE].p
         ELSE 0

\* A join's row follows its worker's, so a group's rows stay in commit order.
After(rows, s) ==
    LET i == CHOOSE i \in Workers(rows, s) : \A j \in Workers(rows, s) : j <= i
    IN SubSeq(rows, 1, i) \o <<rows[i]>> \o SubSeq(rows, i + 1, Len(rows))

Init ==
    /\ up = TRUE /\ mem = <<>> /\ disk = <<>>
    /\ sealed = 0 /\ flight = 0 /\ acks = <<>> /\ acked = 0 /\ front = 0 /\ closed = 0
    /\ open = <<>> /\ held = <<>> /\ out = <<>>
    /\ cur = [s \in Streams |-> 1]
    /\ inbox = [s \in Streams |-> [p \in Positions |-> 0]]
    /\ sends = 0 /\ nextr = 1 /\ crashes = 0

\* The client sends its current position again until it has a reply for it
\* (the liveness premise), and moves on once it has one.
Resend(s) ==
    /\ up /\ sends < MaxSend /\ inbox[s][cur[s]] < 2
    /\ inbox' = [inbox EXCEPT ![s][cur[s]] = @ + 1]
    /\ sends' = sends + 1
    /\ UNCHANGED <<front, up, mem, disk, sealed, flight, acks, acked, closed, open, held, out, cur, nextr,
                   crashes>>

Advance(s) ==
    /\ cur[s] < MaxPos
    /\ \E i \in DOMAIN out : out[i].s = s /\ out[i].p = cur[s] /\ out[i].r # 0
    /\ cur' = [cur EXCEPT ![s] = @ + 1]
    /\ UNCHANGED <<front, up, mem, disk, sealed, flight, acks, acked, closed, open, held, out, inbox, sends,
                   nextr, crashes>>

Take(s, p) == inbox' = [inbox EXCEPT ![s][p] = @ - 1]

\* H2 Admitted: a fresh execution commits its effect and its reply together.
Fresh(s, p) ==
    /\ Busy(s) = 0 /\ p = Latest(mem, s) + 1
    /\ mem' = Append(mem, [s |-> s, p |-> p, r |-> nextr])
    /\ open' = Append(open, Row(s, p, nextr, Len(mem) + 1, TRUE))
    /\ nextr' = nextr + 1
    /\ UNCHANGED <<held, out>>

\* H1, V2: a send of the worker's position is owed the worker's answer.
Join(s, p) ==
    /\ Busy(s) = p
    /\ IF Workers(open, s) # {}
       THEN open' = After(open, s) /\ UNCHANGED held
       ELSE LET g == CHOOSE g \in HeldAt(s) : TRUE
            IN held' = [held EXCEPT ![g].rows = After(@, s)] /\ UNCHANGED open
    /\ UNCHANGED <<mem, out, nextr>>

\* V3: Duplicate with the stored reply at the latest position, HistoryUnavailable
\* below it. Nothing is committed. The answer carries seen = Len(mem), and goes
\* at once only when nothing is unreleased.
Commitless(s, p) ==
    /\ Busy(s) = 0 /\ p <= Latest(mem, s)
    /\ LET r == IF p = Latest(mem, s) THEN Stored(mem, s, p) ELSE 0
           row == Row(s, p, r, Len(mem), FALSE)
       IN IF Mutant = "commitless_at_once" \/ (open = <<>> /\ held = <<>> /\ front >= Len(mem))
          THEN out' = out \o Leave(<<row>>) /\ UNCHANGED open
          ELSE open' = Append(open, row) /\ UNCHANGED out
    /\ UNCHANGED <<mem, held, nextr>>

Execute(s, p) ==
    /\ up /\ inbox[s][p] > 0
    /\ Take(s, p)
    /\ Fresh(s, p) \/ Join(s, p) \/ Commitless(s, p)
    /\ UNCHANGED <<front, up, disk, sealed, flight, acks, acked, closed, cur, sends, crashes>>

\* The open group closes with the rows decided since the last close.
CloseOpen ==
    IF open = <<>> THEN UNCHANGED <<open, held, out, closed>>
    ELSE /\ open' = <<>>
         /\ closed' = Len(mem)
         /\ IF Mutant = "release_on_seal"
            THEN out' = out \o Leave(open) /\ UNCHANGED held
            ELSE /\ held' = Append(held, [from |-> closed + 1, upto |-> Len(mem), rows |-> open])
                 /\ UNCHANGED out

\* The seal: an idle writer takes every unsealed record, and the group closes.
Seal ==
    /\ up /\ flight = 0 /\ sealed < Len(mem)
    /\ flight' = Len(mem) /\ sealed' = Len(mem)
    /\ CloseOpen
    /\ UNCHANGED <<front, up, mem, disk, acks, acked, cur, inbox, sends, nextr, crashes>>

\* The byte cap: an idle writer takes a proper prefix and the group stays open.
Cap(k) ==
    /\ up /\ flight = 0 /\ sealed < k /\ k < Len(mem)
    /\ flight' = k /\ sealed' = k
    /\ UNCHANGED <<front, up, mem, disk, acks, acked, closed, open, held, out, cur, inbox, sends, nextr,
                   crashes>>

\* The group closes while a write is in flight, or with commitless rows alone.
Close ==
    /\ up /\ open # <<>> /\ (flight # 0 \/ sealed = Len(mem))
    /\ CloseOpen
    /\ UNCHANGED <<front, up, mem, disk, sealed, flight, acks, acked, cur, inbox, sends, nextr, crashes>>

\* The write completes: its records are on the device, the writer is idle
\* again and its cumulative acknowledgement is on the way to the head.
WriteDone ==
    /\ up /\ flight # 0
    /\ disk' = SubSeq(mem, 1, flight)
    /\ acks' = Append(acks, flight) /\ flight' = 0
    /\ UNCHANGED <<front, up, mem, sealed, acked, closed, open, held, out, cur, inbox, sends, nextr,
                   crashes>>

\* The head takes the acknowledgements that have arrived, up to any one of them.
Ack ==
    /\ up /\ \E i \in 1..Len(acks) : acked' = acks[i] /\ acks' = SubSeq(acks, i + 1, Len(acks))
    /\ UNCHANGED <<front, up, mem, disk, sealed, flight, closed, open, held, out, cur, inbox, sends, nextr,
                   crashes>>

\* The Front may receive the cumulative watermark after the head takes an
\* acknowledgement. A reopened route initializes it from the recovered prefix.
FrontObserve ==
    /\ up /\ front < acked
    /\ front' = acked
    /\ UNCHANGED <<up, mem, disk, sealed, flight, acks, acked, closed, open, held, out,
                   cur, inbox, sends, nextr, crashes>>

\* H3, V4: the oldest held group is released once the Front watermark covers
\* its newest commit.
Covered(g) ==
    IF Mutant = "ack_covers_group" THEN front >= Min(g.from, g.upto) ELSE front >= g.upto

Release ==
    /\ up /\ held # <<>> /\ Covered(Head(held))
    /\ out' = out \o Leave(Head(held).rows)
    /\ held' = Tail(held)
    /\ UNCHANGED <<front, up, mem, disk, sealed, flight, acks, acked, closed, open, cur, inbox, sends, nextr,
                   crashes>>

\* The process ends. The device keeps what it held and any prefix of the write
\* in flight. Everything else is lost, the head's inbox included.
Crash ==
    /\ up /\ crashes < MaxCrash
    /\ \E k \in Len(disk)..Max(Len(disk), flight) : disk' = SubSeq(mem, 1, k)
    /\ up' = FALSE /\ crashes' = crashes + 1
    /\ mem' = <<>> /\ sealed' = 0 /\ flight' = 0 /\ acks' = <<>> /\ acked' = 0 /\ front' = 0 /\ closed' = 0
    /\ open' = <<>> /\ held' = <<>>
    /\ inbox' = [s \in Streams |-> [p \in Positions |-> 0]]
    /\ UNCHANGED <<out, cur, sends, nextr>>

\* H4: the head starts from the recovered prefix, all of it durable.
Reopen ==
    /\ ~up
    /\ up' = TRUE /\ mem' = disk
    /\ sealed' = Len(disk) /\ acked' = Len(disk) /\ front' = Len(disk) /\ closed' = Len(disk)
    /\ UNCHANGED <<disk, flight, acks, open, held, out, cur, inbox, sends, nextr, crashes>>

Next ==
    \/ \E s \in Streams : Resend(s) \/ Advance(s)
    \/ \E s \in Streams, p \in Positions : Execute(s, p)
    \/ Seal \/ Close \/ WriteDone \/ Ack \/ FrontObserve \/ Release \/ Crash \/ Reopen
    \/ \E k \in 1..(NStreams * MaxPos) : Cap(k)

Spec == Init /\ [][Next]_vars

----------------------------------------------------------------------------
\* G1: no reply to a commit leaves before the device holds that commit.
FrontWatermarkGate == front <= acked /\ acked <= Len(disk)
                      /\ \A i \in DOMAIN out : out[i].covered

NoByteBeforeDurable == \A i \in DOMAIN out : out[i].c => out[i].safe

\* V3: no commitless answer leaves before the device holds its `seen`.
CommitlessAfterSeen == \A i \in DOMAIN out : ~out[i].c => out[i].safe

\* V4: within one open, rows leave in the order of the commits they depend on.
ReleaseInCommitOrder ==
    \A i, j \in DOMAIN out : i < j /\ out[i].ep = out[j].ep => out[i].dep <= out[j].dep

\* A stream position's effect is in a recovered history at most once.
Once(m) == \A i, j \in DOMAIN m : m[i].s = m[j].s /\ m[i].p = m[j].p => i = j
AtMostOnceEffect == Once(disk) /\ Once(mem)

\* Every reply a client is given for one position is the same reply, across
\* joins, duplicates, resends and reopens.
DuplicateEqualsStored ==
    \A i, j \in DOMAIN out :
        out[i].s = out[j].s /\ out[i].p = out[j].p /\ out[i].r # 0 /\ out[j].r # 0
            => out[i].r = out[j].r

\* Reachability witnesses: each must be violated, so the behaviour occurs.
\* Two owed sends of one position released in one group.
NoJoinReleased ==
    ~\E i, j \in DOMAIN out : i < j /\ out[i].c /\ out[j].c /\ out[i].ep = out[j].ep
                              /\ out[i].dep = out[j].dep
\* A commitless answer that waited in a group behind its `seen`.
NoCommitlessHeld ==
    ~\E g \in DOMAIN held : \E i \in DOMAIN held[g].rows : ~held[g].rows[i].c
\* A group whose commits span two writes: the acknowledgement covers a prefix of it.
NoSplitGroup ==
    ~\E g \in DOMAIN held : held[g].from <= acked /\ acked < held[g].upto
\* A group closed while an earlier one is still in flight.
NoRunAhead == Len(held) < 2
\* A duplicate answered from a recovered record.
NoRecoveredDuplicate ==
    ~\E i \in DOMAIN out : ~out[i].c /\ out[i].r # 0 /\ out[i].ep > 0
=============================================================================
