# Runner models

Model-checked specifications of the Runner head's output gate over group commit
(`core/programs/runner/RUNNER-SPEC.md` H1–H4, V2–V4, §3.1 "Head work"; STORE-SPEC §3.3) and of the
call-credit controller (§3.1 "Call credit"). They are opt-in, not part of pre-push:

```sh
python3 proofs/runner/check_proofs.py   # about 8 minutes on 8 workers
```

TLC is the TLA+ v1.8.0 `tla2tools.jar` plus `CommunityModules-deps.jar` under `~/.local/opt/fleet-formal`
(or `$FORMAL_TOOLS`), as for `proofs/store`; nothing is vendored here. `proofs/formal_tools.py` pins
both by sha256 (`--fetch` downloads them). `--module RunnerGate` or `--module RunnerCredit` runs one
module's checks. Hosted CI runs each as its own `proofs-tla` cell (`proofs/cells.py`,
`.github/workflows/formal-proofs.yml`): Linux CI when `proofs/runner/**`, `core/programs/runner/**`
or the shared proof tooling changes since the tested base, and Linux full nightly.

**Standing rule.** A RUNNER-SPEC revision that touches the head's groups, the seal, the release of
a group or the delivery of a commitless answer updates `RunnerGate.tla` to the new text and passes
`check_proofs.py` before an implementation lane starts. A revision of §3.1 "Call credit" (the grant
bounds, shares, FIFO eligibility, reclaim, restoration, forfeit or WindowRefused) does the same for
`RunnerCredit.tla`.

## What it checks

`RunnerGate.tla` is the head, the Directory writer at write depth one, the device and a client that
sends its current stream position again until it has a reply. The journal is a sequence of commit
records with no group boundary in it. A crash keeps any prefix of the records up to the end of the
write in flight.

| Action | Rule |
|---|---|
| `Execute(s, p)` | H2: a fresh position commits its effect and reply as one record; a send of the worker's position joins it and is owed its own row (H1, V2); a send at or below the latest position is answered without a commit, carrying `seen` (V3). |
| `Seal` | H3: with no write in flight the head hands every unsealed record to the writer and closes its group. A write in flight is the only delay. |
| `Cap(k)` | The byte cap hands a proper prefix of the open group's records to an idle writer. The group stays open. |
| `Close` | The group closes while a write is in flight (an event boundary). |
| `WriteDone` | The write is on the device and the writer is idle; its cumulative acknowledgement is queued for the head. |
| `Ack` | The head takes a queued acknowledgement (any one, dropping those before it). |
| `Release` | The oldest closed group leaves once the acknowledgement covers its newest commit. |
| `Crash`, `Reopen` | The process ends with its inbox and groups; the head restarts from the recovered prefix (H4). |
| `Resend`, `Advance` | The client's retry and its move to the next position after a reply. |

| Invariant | Meaning |
|---|---|
| `NoByteBeforeDurable` | No reply to a commit leaves before the device holds that commit (G1). |
| `CommitlessAfterSeen` | No commitless answer leaves before the device holds its `seen` (V3). |
| `ReleaseInCommitOrder` | Within one open, rows leave in the order of the commits they depend on (V4). |
| `AtMostOnceEffect` | A recovered history holds one stream position's effect at most once. |
| `DuplicateEqualsStored` | Every reply a client is given for one position is the same reply, across joins, duplicates, resends and reopens. |

`mutants.txt` lists the seeded one-rule mutants and the invariant that must catch each: a release
at the seal, a commitless answer sent at once, and an acknowledgement of a group's first commit
taken to cover the group. The witnesses (`NoJoinReleased`, `NoCommitlessHeld`, `NoSplitGroup`,
`NoRunAhead`, `NoRecoveredDuplicate`) must each be violated, so the join, the held commitless
answer, the group spanning two writes, the group closed during a write and the duplicate after a
reopen all occur within the bound.

## Bounds and limits

Two streams of two positions, six sends, one crash: 724,931 distinct states. The model has no
request digest, deadline or session: `RequestMismatch`, `Abandoned` and per-session spans are
outside it and stay with the laws (RUNNER-SPEC §8, L61 and `runner_owner_laws`). The durable
format and recovery are STORE-SPEC §3.4's and are `proofs/store/python/model_v2.py`'s job, whose
`commit` and `group` families take a commit made during a write and sealed at its completion.

## Gate trace

`TraceRunnerGate.tla` checks the head itself against `RunnerGate`, row by row, the way
`proofs/store/TraceStoreRetention.tla` checks the Store. `test_runner_gate_trace`
(`core/programs/runner/runner-gate-trace-law.hirsel`) runs the real head over a Directory Store on
the simulated file system, with two streams, joins, duplicate and crossed resends, commitless
answers, byte caps, crashes and reopens, and prints one NDJSON row per head transition: `resend`,
`advance`, `execute` (fresh, join or commitless, held or at once), `seal`, `close`, `write_done`
(the acknowledgement the head took), `release`, `crash` and `reopen`. Rows hold observations only;
whether the head may seal, release or answer is the model's decision. `WriteDone` and `Cap` are
not observed and run between rows; a byte cap shows as an acknowledgement inside a group.

```sh
python3 proofs/runner/check_proofs.py --trace-only                  # the committed traces
python3 proofs/runner/check_proofs.py --trace-only --trace-from-tests out.json
```

`traces/runner-gate-trace-green.ndjson` (158 rows, 265 distinct states) must conform; check_proofs
derives the bounds from the trace and names the first refused row otherwise. The head mutant
`release_at_seal` in `mutants.txt` hands every held group to the publisher at the seal;
`traces/runner-gate-trace-release-at-seal.ndjson` is its trace and must be refused (row 26). The
nightly `runner-gate-trace` board job runs the law on the toolchain and checks a fresh trace.

## Call credit

`RunnerCredit.tla` is the session task of one place over three connections (two of Caller 1, one of
Caller 2), each with its client and its Front Bound. An amount is a pair of calls and bytes, and its
backing is ρ(n, B) = n·Sig + 2B. The session task handles one event per atomic step: it applies the
event, recomputes the max-min shares by Caller and then by connection, keeps the place-wide FIFO of
heads that need credit, raises grants in FIFO order and then ordinary raises, stopping at the first
blocked head, plans reclaim for the oldest head and publishes each connection's latest `Credit`
(grant and advertised share). The code it follows is `runner-wire-credit.hirsel` (`credit_shares`,
`credit_raises`, `credit_reclaim_room`).

| Action | Rule |
|---|---|
| `SendItem(c)` | The SDK sends a head its credit covers at once (L73). |
| `SendWindow(c)` | A Window reports the current Want and, unless the head fits, forfeits unused credit above the advertised share. A `Rogue` client never forfeits. |
| `Arrive(c)` | The session task takes the next Call or Window in stream order. A Window whose head is above `max` is refused and its Want counts as none (WindowRefused). |
| `Return(c)` | An item's credit returns. A `Stalled` connection returns nothing before its session ends. |
| `InstallBound(c)`, `Deliver(c)` | The Front installs the Bound before the Credit it precedes; the client accepts a Credit only when neither count decreases. |
| `Abandon(c)`, `TakeRefusal(c)` | The application drops its queue, or takes the refusal of its head. |
| `Close(c)`, `Expire(c)`, `WriteDeadline(c)` | The client closes; the forfeit timer ends a session that kept excess; a stalled socket's write deadline ends it. |

Every action except `Abandon` and `Close` is weakly fair.

| Property | Meaning |
|---|---|
| `OldestServed` | The oldest waiting head is eventually covered in full, refused or its demand ends (temporal, under fairness). |
| `Settled` | No head waits in a state where no fair action is enabled. The state graph has no cycle (every step shrinks a queue, raises a monotone count, takes a message or ends a session), so every fair behaviour ends in such a state and `Settled` is `OldestServed` checked at safety speed. |
| `NoBypass` | No step raises a connection younger than the oldest head it leaves waiting. |
| `ShareRestored` | Once no head waits, every delivered share is the connection's fair share again. |
| `Accounting` | A, R ≤ G; R plus pending items equals A (G after the session ends); S ≤ Bound ≤ G; the client's seen grant ≤ G; the session task's A plus messages in transit equals S. |
| `Bounds` | Σ O_c within the place window, each Caller's outstanding calls within S_u, Σ ρ(O_c) ≤ min(pool, ρ(W)) and ρ(O_c) within the session ceiling (§3.1 "Peak charged bytes with a stalled reader"). |

Mutants (`mutants.txt`): raises that run the youngest FIFO waiter first (caught by `NoBypass`), no
reclaim for the oldest head (`Settled`), and a cut share kept after the head fits
(`ShareRestored`). The witnesses `NoReclaim`, `NoGrantAboveShare`, `NoRefusal` and `NoTimer` must
each be violated, so a reclaim reduction, a one-item grant above share, a WindowRefused and a running
forfeit timer all occur within the bound.

### Bounds and limits

Every bound has three connections, two of Caller 1 and one of Caller 2, a place window of 3 calls
and 4 bytes, S_P = 3, S_u = 2, σ = 1, a pool of 9, a session ceiling of 7 and a frame allowance of
8, so `max` is 3 bytes and the third connection's 4-byte item is refused.

| Bound | Queues | Checks | Distinct states |
|---|---|---|---|
| `credit` | `<<1, 3>>`, `<<3>>`, `<<4>>` | every invariant, `Settled`, the mutants and witnesses | 301,169 |
| `credit-live` | `<<2>>`, `<<3>>`, `<<4>>` | every invariant and `OldestServed` under fairness | 61,963 |
| `credit-adverse` | as `credit`, connection 1 `Stalled`, connection 2 `Rogue` | every invariant and `Settled` | 57,475 |

`OldestServed` runs only on `credit-live`: TLC's liveness checking is about 25 times slower than
safety here, and `credit` would take about 40 minutes. A full run at the earlier bound with two
items on connections 1 and 3 (`<<2, 1>>`, `<<3>>`, `<<4, 1>>`) passed safety to 8.1 million distinct
states in 25 minutes without completing. One item per connection cannot need reclaim (a waiter never
holds credit it cannot spend), which is why `skip_reclaim` is checked on `credit`.

Gaps in §3.1 and where the model follows the code:

- §3.1 does not order ordinary raises against FIFO heads. The model, like `credit_raises`, raises
  every FIFO head first.
- §3.1 and `credit_reclaim_room` plan no reclaim when the head's own session ceiling blocks it. Unused
  credit of the wrong shape held by the head itself (calls without bytes) then waits for a return or
  a forfeit; a client that forfeits per §3.1 makes progress, which `OldestServed` checks.
- "Send the restoration before advertising a reduction for another head" is subsumed: a Credit is a
  latest-value slot, so the restoration and a later reduction are never both pending.
- Not modelled: per-connection σ (one Sig for all), fixed pool and session charges, the reply-max
  refund, epochs and reconnect, the head inbox and Store admission, and multi-item Calls.
