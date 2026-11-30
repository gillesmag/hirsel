# Runner output-gate model

A model-checked specification of the Runner head's output gate over group commit
(`core/programs/runner/RUNNER-SPEC.md` H1–H4, V2–V4, §3.1 "Head work"; STORE-SPEC §3.3). It is
opt-in, not part of pre-push:

```sh
python3 proofs/runner/check_proofs.py   # about 10 seconds on 8 workers
```

TLC is `tla2tools-nightly.jar` plus `CommunityModules-deps.jar` under `~/.local/opt/fleet-formal`
(or `$FORMAL_TOOLS`), as for `proofs/store`; nothing is vendored here. `proofs/formal_tools.py` pins
both by sha256. The nightly `runner-proofs` board job runs the checks.

**Standing rule.** A RUNNER-SPEC revision that touches the head's groups, the seal, the release of
a group or the delivery of a commitless answer updates `RunnerGate.tla` to the new text and passes
`check_proofs.py` before an implementation lane starts.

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
| `WriteDone` | The write is on the device and the cumulative acknowledgement covers it. |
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

Two streams of two positions, six sends, one crash: 563,933 distinct states. The model has no
request digest, deadline or session: `RequestMismatch`, `Abandoned` and per-session spans are
outside it and stay with the laws (RUNNER-SPEC §8, L61 and `runner_owner_laws`). The durable
format and recovery are STORE-SPEC §3.4's and are `proofs/store/python/model_v2.py`'s job, whose
`commit` and `group` families take a commit made during a write and sealed at its completion.
