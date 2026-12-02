--------------------------- MODULE TraceRunnerGate ---------------------------
(*
 * Trace validation of the Runner head against RunnerGate (the way
 * proofs/store/TraceStoreRetention.tla checks the Store). The trace is the
 * NDJSON test_runner_gate_trace prints (core/programs/runner/
 * runner-gate-trace-law.hirsel): the head's own steps on a Directory Store over
 * the simulated file system, with crashes and reopens. check_proofs.py writes
 * the cfg; the bounds come from the trace.
 *
 * Each row must be one model action whose result equals what the head did:
 *   resend      Resend(s) of the client's current position p;
 *   advance     Advance(s);
 *   execute     Execute(s, p) taking the branch the row names: fresh appends a
 *               record (its reply is the row's version v), join adds an owed
 *               row to the stream's worker, commitless appends no record and
 *               either leaves at once with the row's [s, p, v] or waits;
 *   seal        Seal, or Close once every record is handed (the byte cap
 *               handed them): seal_open found no record left unhanded;
 *   close       Close: a commitless answer waits behind the held groups;
 *   write_done  Ack: the acknowledgement the head took covers `acked` records;
 *   release     Release of the oldest held group, whose rows are the row's
 *               [s, p, v] in order;
 *   crash       Crash;
 *   reopen      Reopen with `kept` recovered records.
 * FrontObserve, WriteDone and Cap are steps outside the head, which the
 * head does not observe. They run between rows, and the next write_done,
 * release or reopen row pins them. A reply is a version: `tok[r]` is the
 * version execution r returned, 0 for a refusal.
 *
 * The rows hold observations only. Whether the head may seal, release or
 * answer at once is the model's decision, so a head that released a group
 * before its acknowledgement leaves a release row no model action admits.
 *
 * The trace conforms iff TLC reports TraceUnfinished violated (l passed the
 * last row). Otherwise row `depth` of the deepest state is the first row no
 * model action admits; check_proofs.py names it.
 *)
EXTENDS RunnerGate, Json, IOUtils

TraceFile ==
    IF "TRACE_FILE" \in DOMAIN IOEnv THEN IOEnv.TRACE_FILE ELSE "traces/runner-gate-trace-green.ndjson"

TraceLog == ndJsonDeserialize(TraceFile)

VARIABLES tok, l

traceVars == <<vars, tok, l>>

Obs == TraceLog[l]

Tok(r) == IF r = 0 THEN 0 ELSE tok[r]

\* The model's rows are the observed [stream, position, version] triples, in order.
Rows(rows, obs) ==
    /\ Len(rows) = Len(obs)
    /\ \A i \in DOMAIN rows : <<rows[i].s, rows[i].p, Tok(rows[i].r)>> = <<obs[i][1], obs[i][2], obs[i][3]>>

TraceInit ==
    /\ Init
    /\ tok = <<>>
    /\ l = 1

MatchResend ==
    /\ Obs.kind = "resend"
    /\ cur[Obs.s] = Obs.p
    /\ Resend(Obs.s)

MatchAdvance ==
    /\ Obs.kind = "advance"
    /\ Advance(Obs.s)

MatchExecute ==
    /\ Obs.kind = "execute"
    /\ Execute(Obs.s, Obs.p)
    /\ CASE Obs.mode = "fresh" -> Len(mem') = Len(mem) + 1 /\ tok' = Append(tok, Obs.v)
         [] Obs.mode = "join" -> mem' = mem /\ Busy(Obs.s) = Obs.p
         [] Obs.mode = "commitless" ->
                /\ mem' = mem /\ Busy(Obs.s) = 0
                /\ IF Obs.held THEN out' = out
                   ELSE Len(out') = Len(out) + 1 /\ Rows(<<out'[Len(out')]>>, Obs.rows)
         [] OTHER -> FALSE
    /\ Obs.mode # "fresh" => UNCHANGED tok

MatchSeal ==
    /\ Obs.kind = "seal"
    /\ Seal \/ (Close /\ sealed = Len(mem))

MatchClose ==
    /\ Obs.kind = "close"
    /\ Close

MatchAck ==
    /\ Obs.kind = "write_done"
    /\ Ack
    /\ acked' = Obs.acked

MatchRelease ==
    /\ Obs.kind = "release"
    /\ held # <<>> /\ Rows(Head(held).rows, Obs.rows)
    /\ Release

MatchCrash ==
    /\ Obs.kind = "crash"
    /\ Crash

MatchReopen ==
    /\ Obs.kind = "reopen"
    /\ Reopen
    /\ Len(disk) = Obs.kept

Silent ==
    /\ FrontObserve \/ WriteDone \/ \E k \in 1..Len(mem) : Cap(k)
    /\ UNCHANGED <<tok, l>>

TraceNext ==
    \/ /\ l <= Len(TraceLog)
       /\ \/ MatchExecute
          \/ /\ MatchResend \/ MatchAdvance \/ MatchSeal \/ MatchClose \/ MatchAck \/ MatchRelease
                \/ MatchCrash \/ MatchReopen
             /\ UNCHANGED tok
       /\ l' = l + 1
    \/ Silent

TraceSpec == TraceInit /\ [][TraceNext]_traceVars

\* Violated exactly when every row was matched: the trace conforms.
TraceUnfinished == l <= Len(TraceLog)

=============================================================================
