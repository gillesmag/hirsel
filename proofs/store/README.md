# Store retention models

Model-checked specifications of Hirsel Store retention (`core/programs/store/STORE-SPEC.md`), and
the Python crash and stream models STORE-SPEC §3.9 cites. They are opt-in, not part of pre-push:

```sh
python3 proofs/store/check_proofs.py                # everything, about 17 minutes on 8 workers
python3 proofs/store/check_proofs.py --save-traces  # also rewrite traces/ from the known holes
python3 proofs/store/check_proofs.py --deep         # also the fork and export-lease baselines (the fork bound runs about 25 min)
python3 proofs/store/check_proofs.py --skip-python  # TLC only
python3 proofs/store/check_proofs.py --trace-only   # retention and archive traces alone
```

TLC is the TLA+ v1.8.0 `tla2tools.jar` plus `CommunityModules-deps.jar` under `~/.local/opt/fleet-formal`
(or `$FORMAL_TOOLS`), as for `proofs/fleet`; nothing is vendored here. `proofs/formal_tools.py` pins
both by sha256 and the runner refuses any other jar; `python3 proofs/formal_tools.py --fetch`
downloads them from their releases. `--module M` runs one module's checks and `--list` names them
all. Hosted CI runs each module as its own `proofs-tla` cell (`proofs/cells.py`,
`.github/workflows/formal-proofs.yml`): Linux CI runs every Store cell when `proofs/store/**`,
`core/programs/store/**` or the shared proof tooling changes since the tested base, and Linux full
runs every cell nightly. The four largest StoreRetention baselines are cells of their own
(`StoreRetention-count3157`, `-v2164`, `-build`, `-tail`, `OWN_CELL` in `check_proofs.py`), so no
Linux CI cell runs past the 34 min of count3157. The `--deep` baselines are the cells
`StoreRetention-deep` (360 min timeout) and `StoreStreamPark-deep` (240 min), which only Linux full runs. A surviving mutant or an
unreached witness is red.

**Standing rule (STORE-SPEC §3.9).** A STORE-SPEC revision that touches retention (the probe,
deadlists and Tiered-idle cuts, promotion, leases, export and catch-up, archive holds, retirement, the
cut's staging (TEND-5) or the janitor) updates these models to the new text and passes `check_proofs.py` before an
implementation lane starts.

## Artifacts

| File | What it checks |
|---|---|
| `StoreRetention.tla` | Tiered pack retention: commits, cuts and their publication, pins and forks, Snapshots and their leases, the candidate queue, Tiered-idle cuts, the compaction probe, promotion of a historical Snapshot, demotion Tiered → Memory, AP16 Remove, the export lease and its copy, a projector image carried as a Snapshot's tail base (`WithTail`), crash and reopen between any two steps. |
| `StoreCatchUp.tla` | Export catch-up and install over a Tiered index across a demotion and a rebuild (§3.5a, §13.10a, §13.7 D-D7-5), the holder's own replay and fold, and recovery of a commit prefix at or past the last acknowledged ticket. |
| `StorePreviewHold.tla` | Preview holds in `archive-head` over a service that compares only a tag (§15.7 "Preview holds"): admission, extension, retirement, the floor and erasure against the archiver, time, a skewed operator clock and an archive erased and created again. `StorePreviewHold.cfg` is the baseline (`tools/tla-check.sh -deadlock proofs/store/StorePreviewHold.tla`) and `StorePreviewHoldNaive.cfg` lane 3435's renewal, which must violate `NoResurrection` (`tools/tla-check.sh -deadlock -config proofs/store/StorePreviewHoldNaive.cfg proofs/store/StorePreviewHold.tla`). The bounds end every behaviour, so both need `-deadlock`. |
| `StoreJanitor.tla` | Host-stream retirement: the §12.11.8 release rule that lets `low` pass a batch. |
| `StoreStreamPark.tla` | One attached Place on one host stream: the ack rule, a claim's hold, scan and H, unhold and the removal rules (a) to (f), election, the terminal fence and the no-hold claim (§12.11.4 to §12.11.7), with the proposed idle park and park wake (§12.11.16). See "Idle park" below. |
| `StoreInPlace.tla` | The writer's in-place page edit (AP6, AP10) beside held Snapshots, non-owning head directory bindings, the tended cut (AP16, TEND-5: a pin, plan quanta between commits, one publish), backpressure (TEND-6), journal retirement, crash and recovery. See "In-place edit" and "The tended cut" below. |
| `StoreFollowerCapture.tla` | Directory (log@1) follower capture retention (§13.5 "Followers"): a follower process's capture of a MANIFEST identity, its Cold reads through a cache or a pack open, the witness at the waiting boundary, O1 on a changed generation, against a writer whose rename and directory sync are separate steps, AP16 Remove and out-of-band damage. |
| `StoreBucketFollower.tla` | Conditional checkpoint publication, retained and leased closures, and Cold reads across observed MARK eviction (§§12.5–12.6, 13.5). |
| `StoreBucketResidency.tla` | A bound Bucket residency cycle using `StoreRetention.Cut` and the HEAD, MARK and read rules shared with the Follower in `StoreBucketCheckpoint.tla`. |
| `StoreHorizon.tla` | The reclaim horizon of a Bucket Place (§12.6 "The reclaim horizon", §12.3 "Retiring a Place with a window", §15.3 "A retired Place as a source"): policy revisions installed r + 1 over r, scoped Fleet time, the run and its selection, residuals of a shortened window, the base index trimmed by whole chunk, reclaim after the publish only, a claim, late DELETEs, and removal with a receipt before the terminal CAS and an erase gated on the end of every window. See "The reclaim horizon" below. |
| `TraceStoreRetention.tla` | Trace validation: each row of a crash-sim retention trace is one `StoreRetention` action whose result equals what the sim observed (below). |
| `mutants.txt` | The seeded one-rule mutants and the invariant that must catch each. |
| `traces/` | TLC counterexamples for the v2.157 holes and the two park wake checks that read too little (`park-wake-*.txt`), written by `--save-traces`, and `idle-predicts-drain-f1.txt`, review 3177 F1's broken idle reading. `retention-trace-green.ndjson` is the crash sim's retention trace; `retention-trace-f1.ndjson` is the same trace hand-edited into F1's behaviour. |
| `python/` | The §3.9 executable models: `model_v2.py` (journal, checkpoint and damage cuts), `model_v25_packs.py`, `model_v29_refusal.py`, `model_v23_streams.py`, `model_v24_streams.py`, `model_v221_streams.py`, `model_v221_scope.py`, and `model-v2-mutants.txt` (the record of the hand-edited M1–M4 runs §3.9 cites). Each exits non-zero on a failed cut or a surviving mutant. |
| `check_proofs.py` | Runs the retention traces, the baselines, the known holes, the mutants and the Python models. A check passes only on its expected outcome: "No error has been found", or `Invariant <name> is violated` for the named invariant. |

## Rules under check

Each TLA+ module takes a `Rules` constant naming the reading of the spec it checks.

- **`StoreRetention`**
  - `v2157`: v2.157 as written. An idle step advances the cursor's row count, and a later reading probe resumes there ("Progress").
  - `v2157_restart`: the only other reading v2.157 admits. A reading probe restarts an idle-advanced cursor at row 0, which "Progress" forbids.
  - `v2164`: the current text (STORE-SPEC §13.6 "Tiered-idle cuts", with review 3177 F1–F3). Idle is decided over the installed **and added** queue rows of the generation the cut publishes (F1), so the drain's own cut is never idle. An idle cut reads nothing, never installs or moves a cursor, and takes every listed class-3/4 pack in sequence order, selected or not (F2): with budget 1 it retires the lowest-numbered listed pack whole and deletes that pack's lineage cells (F3). The drain is optional (`dr`: a refused allocation or the free budget), and a cut may drop its probe progress (`pg`: a refused allocation or the mandatory-only retry), which drops the idle step too. A live-head fork (`fork`, `unfork`) is a holder whose row's watermark files kills into holder cells, so cells exist in an idle generation when the child's head is Memory. Promotion copies a frame of a pack an idle cut retired through the Snapshot's lease. Only a crash or a reselection resets a cursor.
  - `count3157`: review 3157's alternative, which v2.161 lists under "Rejected" as sound but costlier. Idle progress is a count apart from the probe cursor, and the first non-idle cut restarts it at row 0, as a third allowed reset. Kept as a second passing baseline, so the rejection's "sound" stays checked.
- **`StoreCatchUp`**
  - `v2157`: as written. A step ships "the collection rows it changed": for a Tiered index that is X's new root. The child installs it under the overlay its replayed frames built.
  - `v2161`: the current text (v2.161, D-CU-1, as amended by v2.167, review 3177 F4; §3.5a "Advance" and "Replay", §13.10a "Catch-up"). v2.167's amendments match the model as it stands: `apply_steps` drops main's overlay share only (the model has one branch and no `FORK` in the tail), the round's diff skips superseded ids (the model ships a superseded index's entries only as step rows and diffs nothing), and a superseded id whose new root is not empty is `Drift` (the model's only superseding step, the demotion, installs the empty root). A demotion step carries X as a superseded id, and `apply_steps` drops the child's overlay of X and installs the empty root (D-D7-5). A build chunk ships its entries, which the child applies against their priors as replay applies a frame. The §13.7 premise is scoped to holder reopen and log@1 followers; the prepare child is the exception.
- **`StoreStreamPark`** (the wake check)
  - `lease_head`: the proposed text (§12.11.16). The lease takes the park entry, then one head GET issued after it must return the entry's bytes. The register read is not a gate.
  - `head_lease`: the head GET comes before the lease. Fails.
  - `reg`: the lease, then a register body with no row for the Place admits the wake. Fails.
  - `reg_drop`: as `reg`, and the service voids the park entry whenever a register body shows it a row for the parked Place. Holds in the model; not the proposed text.

## Invariants

| Name | STORE-SPEC section | Claim |
|---|---|---|
| `RetainReachable` | §13.6 "The probe"; §13.5 step 2 "Resolution frees nothing"; §1.9 | Every frame a durable holder names (a head, a pin or fork, a queue row) is in a listed pack whose file exists, at the PACK_INDEX row that holds its stamp. Nothing reachable is retired or reused. |
| `SnapReadable` | §13.5 holder leases, "Tail bases are protected too"; AP16 Remove | An open, unexpired Snapshot's frames stay on disk, through its primary and its tail base alike, and promotion never reads a removed frame. |
| `ImageComplete` | §13.10a | Every pack the copied MANIFEST lists is in the export image. |
| `AckedDurable` | §1.9; §3.5 step 6 | An acknowledged pin survives every crash. |
| `IdleReachesNoFrame` | §13.6 "Tiered-idle cuts", I-TI | A Tiered-idle generation reaches no class-3/4 frame. |
| `ProbeClaim` | §13.6 "A probe across cuts" | No participating root of the published generation names a frame behind an unfinished probe's cursor. Probe state can be rebuilt after a crash or a partial probe, because no root depends on it. |
| `Progress` | §13.6 "Progress" | Only a crash or a `compact_ratio` reselection resets a cursor. `count3157` adds its idle reset. |
| `CellsListed` | §13.6 "Probe completion and retirement"; "A Tiered-idle cut decides whole packs"; §13.6a T8 step 7 | No lineage cell names a pack that has left the list: a retiring cut, idle or reading, deletes the pack's cells (review 3177 F3). |
| `IdleProgress` | §13.6 "Progress" | A Tiered-idle cut that keeps its progress and lists a class-3/4 pack retires at least one, selected or not (review 3177 F2). |
| `LiveCoversCells` | §13.6 "Deadlist cells", "Filing a kill", "Dropping"; §13.10a "Hot Tiered builds" | Every cell's frame, and every Cold frame a branch head or the build pin names, is still in `live` ("The build pin" below). |
| `NoFalseCorrupt` | §3.5a "Replay"; §13.10a | A catch-up round never refuses a valid store as `Corrupt`. |
| `InstallExact` | §3.5a; §13.10a (the demotion floor) | A caught-up child holds exactly OLD's X, X's state and the row. No frame below a demotion survives it, and none above it is missed. |
| `BackfillNoneEmpty` | §1.2 index states; L68 (g) | `Backfilling(None)` holds no entry, at OLD and in the child. |
| `HolderNoCorrupt` | §13.7; L68 (f) | OLD's own replay and fold never refuse a valid store. |
| `RecoveredPrefix` | §1.9; §3.4 | A recovered state follows a real commit prefix at or past the last acknowledged durable ticket. |
| `SupersedePremise` | §13.7 "No epoch is needed" | "No live journal frame predates a supersession." v2.157 states it of every replay. v2.161 scopes it to holder reopen and log@1 followers, where it holds by construction, so it is checked only under `v2157`. |
| `HeldReadable` | §15.7 "Preview holds", Meaning and Floor | Every hold the head lists names an advertised boundary whose closure is stored. No clock appears in it. |
| `NoResurrection` | §15.7 "Preview holds", Reader | A child that reported expiry is never served again, by a late extension, by a new hold under its ID or by an archive erased and created again. |
| `PromiseKept` | §15.7 "Preview holds", Retire and "What a clock decides" | Within one incarnation, no hold leaves the head before the true time reaches its deadline. An action property; it holds only while Grace ≥ Skew. |
| `HoldStable` | §15.7 "Preview holds", Extend | While listed, a hold keeps its boundary and stamp, and its deadline never moves back. An action property. |
| `HeadNeverRepeats` | §15.7 "Preview holds", Record | Every head write moves `(incarnation, rev)` up, so a replaced head never returns and a PUT against its tag never applies. An action property. |
| `NoReclaimedRead` | §13.5 "Followers", Decide a Cold read | No Cold-dependent read returns a value from a captured generation that a durable MANIFEST had already replaced when the read began, warm hits included. |
| `NoFalseReclaim` | §13.5 "Followers", Ordering | `Reclaimed(G)` names a newer generation that is durable then and in every later state, so a missing pack at the captured generation, or a successor seen only before the directory barrier, is never reported as Reclaimed. |
| `NoFalseAbsent` | §13.5 "Followers", Decide a Cold read | `Corrupt(Absent)` only for a pack that was damaged, never for one AP16 removed after a newer durable generation: the witness is taken after the pack open. |
| `CaptureDurable` | §13.5 "Followers", Capture; §3.3b O1 | A follower captures only a durable MANIFEST. |
| `FloorDurable` | §13.5 "Followers", Ordering | The follower's floor is never above the durable generation. |
| `HeadBatchesKept` | §12.11.8 Invariants and the release rule | No batch a Place's head contains (`live` or `sealed`) is below `low`. |
| `AckedDurable` (`StoreStreamPark`) | §12.11.4 Lemma 1; §12.11.5 Lemma 2; §12.11.16 Lemma 3 | Every frame acked `Ok` is in the history the Place's head names: its settled part, its sealed tails through their cutoffs, and its live tail. |
| `ClaimVisible` | §12.11.4 ack rule; §12.11.16 "The check is the head" | While the service serves an open Place at an epoch below its head's, the register holds a row for that epoch. It fails for a wake admitted on the register body. |
| `HoldStands` | §12.11.6 removal rules, M1 | A Held row stands while its claimant's H can still apply on this incarnation. |
| `ParkedIdle` | §12.11.16 "Park", Drain | While a parked Place's head has the bytes its park entry names, its slot and its live tail are empty. |
| `NoStray` | §12.11.16 Lemma 3 (i) | An open holder's state covers the history its head names, a batch create that may still land included. |
| `SnapshotStable` | AP10; §4 "What a reader can observe" | A held Snapshot reads the state of the version it was sealed for, whatever the writer applies afterwards. |
| `StampFunctional` | AP6 | A stamp names one content: among the pages a holder reaches, and between such a page and the record a cut wrote under its stamp. |
| `CutComplete` | AP16; §1.9 | The installed cut and the journal above its watermark recover every journaled operation, and retirement never passes the watermark. |

## Results (bounds in `check_proofs.py` `BOUNDS`)

Counts are from one run with 8 workers. `check_proofs.py` prints them and never asserts them.

| Check | Outcome |
|---|---|
| `StoreRetention` v2164 (retention bounds) | no error; 467,410 distinct states, depth 20, about 8 min |
| `StoreRetention` v2164, fork row on, one key, no crash (`--deep`, `retention_fork`) | no error; 1,634,153 distinct states, depth 26, about 25 min |
| `StoreRetention` v2164, fork row on, one key, one crash (run once by hand, not in the runner) | no error; 3,662,469 distinct states, depth 26, about 60 min |
| `StoreRetention` v2164, export lease on (`--deep`) | not rerun since the v2.164 fold (1,403,440 distinct states under the v2161 model) |
| `StoreRetention` v2164, build pin on (`retention_build`) | no error; 302,662 distinct states, depth 23, about 5 min |
| `StoreRetention` v2164, tail base on (`retention_tail`) | no error; 304,456 distinct states, depth 23, about 3 min |
| `StoreRetention` count3157 (3157's rejected rule) | no error; 633,996 distinct states, depth 23, about 11 min |
| `StoreRetention` v2157 | `RetainReachable` violated: the 3160 hole (`traces/tiered-idle-v2157.txt`) |
| `StoreRetention` v2157_restart | `Progress` violated (`traces/tiered-idle-v2157-restart.txt`) |
| `StoreCatchUp` v2161 | no error; 577,192 distinct states, depth 15, about 7 s |
| `StoreCatchUp` v2157 | `SupersedePremise`, `NoFalseCorrupt` and `BackfillNoneEmpty` violated: 3150 F1 (`traces/catchup-f1-*.txt`) |
| `StoreJanitor` | no error; 229,799 distinct states, depth 19, 2 s |
| `StoreStreamPark` lease_head, no park (`stream`) | no error; 38,580 distinct states, depth 24, 2 s on 2 workers |
| `StoreStreamPark` lease_head (`park`: three frames, two claimants, one election, one park) | no error; 6,509,488 distinct states, depth 35, about 2 min on 2 workers |
| `StoreStreamPark` lease_head, two parks and two unhold settles (`--deep`, `park_twice`) | no error; 26,340,042 distinct states, depth 40, about 8 min on 2 workers |
| `StoreStreamPark` reg_drop (`park_one`) | no error; 150,977 distinct states, depth 28, 4 s |
| `StoreStreamPark` reg | `AckedDurable` violated in 15 states (`traces/park-wake-register-only.txt`); `ClaimVisible` is violated too (run by hand) |
| `StoreStreamPark` head_lease | `AckedDurable` violated in 15 states (`traces/park-wake-head-before-lease.txt`) |
| `StoreStreamPark` mutants and witnesses | 8 of 8 caught and 13 of 13 reached, each in under 3 s on 2 workers |
| `StoreRetention` tend (`tend`: one key, two packs, one crash) | no error; 188,518 distinct states, about 20 s. At three packs (run once by hand): no error, 3,797,879 distinct states, about 20 min |
| `StoreInPlace` (`inplace`: two slots, three operations, two Snapshots, one crash), with `CutPublishes` under weak fairness of `tend` and recovery | no error; 74,609 distinct states, about 15 s. Its 8 mutants are each caught by the named invariant in under 2 s |
| `StorePreviewHold` (`preview`: `LastTime = 2`, `MaxPut = 5`, `MaxWipe = 1`) | no error; 1,474,603 distinct states, depth 22, about 37 s |
| `StorePreviewHold` at `LastTime = 3`, `MaxPut = 6` (run by hand under `tools/tla-check.sh`, not in the runner) | not finished, and measured on the v2.184 model, not run again for v2.187: no error in 14,389,333 distinct states when the 300 s cap stopped it. With `MaxWipe = 0` the same bound passes: 7,541,572 distinct states, depth 24, about 160 s, the v2.182 count. No eraser is ever old at `MaxWipe = 0`, so v2.187 leaves that state space as it was |
| `StorePreviewHold`, operator clock unbounded (`Skew = LastTime`, `Grace = 0`) | `ArchiveComplete`, `HeldReadable`, `NoResurrection` and `HoldStable` hold (2,300,547 distinct states, depth 22, about 53 s); `PromiseKept` is violated at depth 7, which is the clock assumption |
| `StorePreviewHold` mutants and witnesses | 5 of 5 caught and 7 of 7 reached, each in under 7 s. `preview_flat_keys` also violates `ArchiveComplete` (run once by hand, 7 states: the old eraser needs no hold to break the new head) |
| `StoreHorizon` lengthen (`horizon`: 4 ticks, 4 bases, 1 claim, revisions of 1 then 3 days, `retain` 1, 2 rows a chunk) | no error; 771,865 distinct states, depth 15, about 26 s on 2 workers |
| `StoreHorizon` shorten (`horizon_shorten`: 3 then 1 days) | no error; 767,617 distinct states, depth 15, about 28 s |
| `StoreHorizon` with `retain` 2 (`horizon_count`) | no error; 346,734 distinct states, depth 14, about 13 s |
| `StoreHorizon` removal (`horizon_retire`: 3 bases, revisions of 1 then 2 days, a removal) | no error; 15,682,993 distinct states, depth 22, about 5 min on 2 workers |
| `StoreHorizon` removal across three revisions (`horizon_retire3`: 2 bases, 1, 3 then 1 days) | no error; 1,170,496 distinct states, depth 20, about 20 s |
| `StoreHorizon` mutants and witnesses | 14 of 14 caught, each in under 25 s, and 9 of 9 reached, each in under 3 s |
| Mutants | 70 of 70 caught (19 `StoreRetention`, 14 `StoreHorizon`, 8 `StoreInPlace`, 5 each `StoreBucketFollower`, `StoreDirectPack` and `StorePreviewHold`, 4 each `StoreCatchUp` and `StoreFollowerCapture`, 2 each `StoreDirectReplay`, `StoreJanitor` and `StorePreviewPack`), each in under 5 s (`StoreHorizon`'s in under 25 s); `idle_predicts_drain` is review 3177 F1's broken reading (`traces/idle-predicts-drain-f1.txt`) |
| Reachability witnesses | 51 of 51 reached with `Track = TRUE`, each in under 8 s: 9 on `StoreHorizon`, 11 on `retention_fork`, 3 on `retention_build` (a build cut's probe moves U, the graft leaves a pin frame out, a holder-free cut drops an orphan pin), 2 on `retention_tail` (an image-only pack retires under a live capture, and its file goes after expiry), and the replay, bucket, follower-capture, direct and foreign pack witnesses |
| Python models (§3.9) | 7 of 7 pass; `model_v221_scope.py` takes about 28 s |
| Whole default run | 2,020 s on 2026-11-30 (shared host; the two retention baselines are most of it). Hosted CI splits it into one cell per module |

**The Tiered-idle hole (v2157).** A plain cut writes pack P1 with two frames. Overwrite the second row, then capture Snapshot S.
A Tiered → Memory cut hands the head's Cold root to the queue. A cut pins S (promotion copies S's
unflushed row into pack P2) and drains the queue. Unpin S, selecting P1 for a probe: the published generation has no Tiered holder, no
queue row, so it is Tiered-idle, and the probe step advances P1's cursor one row
without reading it. Pin S again. Promotion keeps frame (P1, row 1) in place: a PagePtr carries an
offset and no PACK_INDEX row, and an idle step never learns the cursor's offset. The probe then
resumes at row 2 and finishes P1 at that same cut, which retires P1 while the new pin still names row 1. This is the
3160 mechanism.

**3150 F1 (catch-up v2157).** OLD begins an export, then writes r a→b (X: delete a, insert b),
which the child replays into its overlay. A demotion follows (a step), then r b→a with no X op
(the builder is behind r). A build chunk inserts a (a step), and r a→b follows again (delete a, insert b).
At the demotion the child installs the empty root under its overlay, and at the chunk the chunk's
root {a} under the same overlay, whose delete of a hides the new entry. The last frame's delete of a
then fails its prior check: `Corrupt(Malformed)` on a valid store. In the shortest stale-index
trace, r a→c is written before the export, so the child begins with it as an overlay. A
demotion's step installs the empty root under that overlay, leaving the child's X = {c} under
`Backfilling(None)`.
TLC runs with several workers, so `--save-traces` can write a different shortest trace on another
run.

## The build pin

§13.10a "Hot Tiered builds" adds a holder: an owner-3 `build` pin of fresh pages, never promoted, set by its own build cuts and grafted onto main by one `ReplaceMain` cut that drops it. `StoreRetention` models it under `WithBuild` (bound `retention_build`: one key of the built collection plus an untouched collection U, one crash; Snapshots are left out of this bound because the pin shares no page with main):
- **Ops.**
  - `BeginBuild` keeps the staging head's root of U. `BuildWrite` writes a target row as a Hot page with a writer stamp, and `BuildDrop` leaves a pin frame out of the working map (a replaced tail, a chain's intermediate collection or a scratch run). `BuildAbort` is any error return: it forgets the build and leaves a listed pin as an orphan. No commit, Snapshot or pin runs during a build, because the call holds `mut db`.
  - `build`: a cut whose only holder change sets the build pin to the working map, which is fresh stamps the cut emits plus a subset of the previous pin's frames (review 3228 F7). The build continues from the pin's tree as the cut published it, and the probe may relocate U and the pin's frames.
  - `graft`: one cut that sets main's collection to the working map (review 3228 F1), gives U main's current root (untouched, so judged against the staging head), drops the pin and queues the source's old Cold base as released roots. Pin frames the graft leaves out are in neither main nor a pin afterwards.
  - A crash forgets the build. A holder-free (`plain`) cut drops an orphan pin.
- **Invariants.** The existing ones, unchanged. A listed build pin is a Tiered holder, so no generation that lists one is Tiered-idle.
- **Mutants.** `build_unlisted` (3220's live `child_cut_tiered`) and `graft_stale_root` (review 3228 F3) are in `mutants.txt`, and RetainReachable catches each.
- **Release accounting.** `LiveCoversCells` (P6) states §13.6's accounting floor: every cell's frame is still in `live` ("Deadlist cells": a cell holds killed bytes in `live`'s unit that a holder may still reach), and so is every Cold frame a branch head or the build pin names ("Dropping": "if the parent's head still reaches it, it is in `live`"; §13.10a: the build pin shares no page with main and is never promoted, so it is not the historical pin of the under-count drift). Pins and the image are left out, because a promotion's copies and a pin landing behind filed kills are the spec's known under-counts ("What drifts"). It catches 3231's two mutants, `graft_queues_pin` (the graft queues the pin's frames as released) and `build_replace_frees_shared` (a `build` that replaces the pin releases every frame of the old pin, including those the new pin still names), both in `mutants.txt`. The model was wrong for the first: its drain filed a kill only for a frame no holder named, main's head included, so a queued frame main still named was never filed. §13.6 "Deferred frees" files every drained frame as an edge the dropping branch replaced, and only sharing with a pin or fork diverts it, so the drain now ignores main's head. The build pin and the image carry no watermark here, so a drained frame they share stays unfiled. The full runner found a second model error the invariant exposes: a cut whose probe relocated a head frame counted the old location as replaced, filed it as a kill, and a pin's cell then took it out of `live` at the `unpin` while the head still named it. `replaced` now compares the old head after the probe's move (§13.6 "Relocation moves cells": a frame the head matches moves, it is not killed). Retirement is unchanged: these are drift in `live` and the cells, not loss, and no other invariant sees them.
- **`StoreCatchUp.tla` is unchanged.** The build pin exists only inside a hot `Migrate`, and the publish's lease step is `Drift`, so no catch-up round replays a hot build.
- **Outside the model.** Hot pages and stamp counters are not modelled. So review 3228's F1 (a graft that drops the Hot tail) and F2 (split stamp counters) are L102 cases (`graft_installed_pin`, `plan_counter_rollback`), not mutants.
- **Not a model case: liveness.** An orphan rule keyed on `import` alone would keep a crashed build's pin listed forever. That is a liveness failure, and the models check only safety, so L102 (c) catches it instead.

## Preview holds (text only, not yet built)

§15.7 "Preview holds" lists each by-reference Preview child in `archive-head`. `StorePreviewHold` extends the archive projection with the list and with head writes as the object service sees them: a PUT names the tag its issuer read, applies later or never, and applies only while the tag is unchanged. Spec `PreviewSpec`, bound `preview`.

- **Start.** Base 1 with journal unit 2 is published, and base 3, which shares a pack with base 1, is uploaded and unpublished. Two children. A hold is a boundary (2 or 3; boundary 1's closure is inside 2's), a deadline and the `rev` that admitted it. The head carries an incarnation and a `rev`, and the service's tag is the pair.
- **Ops.**
  - `IssueAdmit`, `IssueExtend` and `ApplyAuth`: the hold authority. An extension has no clock precondition. `Mount` publishes a child's genesis with an incarnation and a stamp the head once listed.
  - `IssuePublish` and `ApplyPublish`: the archiver, an ordinary head writer that changes the tag and carries the holds.
  - `IssueExpire` and `ApplyExpire`: the operator. One PUT retires every hold its clock sample puts at or past the deadline plus `Grace` and may move the floor, never past the founding base of a hold it keeps. The sample is any value up to `now + Skew`: the head read and the clock read are separate steps in either order, and a sample may be arbitrarily old.
  - `Erase` is the archive projection's erase under a published floor. `ReadHead` is a child's exact head read, with no clock.
  - `Recreate` erases every archive object, the head with them, and creates the archive again from the unchanged source: the first head, `rev` 1, no holds, the next incarnation. PUTs issued before it stay in flight. At most `MaxWipe` times, and it counts toward `MaxPut`. It also moves every applied floor to `stale`, tagged with the incarnation that carried it, so an eraser outlives the head it wrote.
  - `OldErase` is that eraser. It names any key by the ordinal rule of its old floor and skips the survivors it verified. It deletes in the directory of its own incarnation (§15.7 "Preview holds", Keys), which is never the current one, so the step changes nothing the current head stores.
  - `Tick` advances true time.
- **Crashes.** Issuers keep nothing between steps, so a crash or a restart is an issuer that stops stepping while its PUT stays in flight. TLC covers that without a crash variable, because no step is forced. Each role has one PUT in flight and a newer one replaces it. That loses no behaviour: two PUTs against one tag cannot both apply, and issuing changes nothing else. An applied PUT drops the others, which is sound because `HeadNeverRepeats` holds.
- **Clocks.** `HeldReadable` and `NoResurrection` hold with the operator clock unbounded, so removing a hold at any time (an early retirement, or the release when a child is deleted) is safe for every other hold. `PromiseKept` alone needs `Grace ≥ Skew`.
- **Mutants.** `preview_naive_renewal` (lane 3435's design: the authority checks the clock before it sends an extension, and a child also reports expiry at the deadline), `preview_no_clamp`, `preview_unstamped`, `preview_no_incarnation` and `preview_flat_keys` are in `mutants.txt`. The first reproduces 3435's trace after an admission: extension sent, tick, expiry reported, extension applied. The last is the v2.182 text, whose tag is `rev` alone and whose reader compares only the stamp. It reproduces lane 3450's law: admission at `rev` 2, the archive erased and created again, expiry reported, the same child ID admitted at `rev` 2 again. `preview_flat_keys` is the v2.184 text, in which every incarnation stores its keys in one namespace. It reproduces lane 3450b's law, and a shortest trace has 9 states: base 3 published, the floor moved to 3, the archive erased and created again, a Preview admitted at boundary 2, then the old eraser deletes unit 1, which is below its floor and inside the new hold's closure.
- **Witnesses.** `Watch` names one behaviour and `NoWitness` must be violated for each name in `check_proofs.py` `PREVIEW_WATCH`: a retirement applied over an extension in flight and the reverse, an extension of a lapsed hold, an archiver write over other PUTs in flight, a child reporting expiry, an erase beside another child's live hold, a re-admission of a mounted child, a genesis published after its hold left, a child reporting expiry at a head that lists its stamp under another incarnation, a recreated head at the `rev` a PUT in flight was issued against, and an old eraser naming a key in the closure of a hold the recreated head lists.
- **Outside the model.** The head's other fields, the `Applied`, `Conflict` and `Uncertain` answers (an issuer learns its outcome only by reading again, which the stateless issuers already are), the hold limit, Gap, rebinding and the child's own store. Eventual retirement of a lapsed hold is liveness, and only safety is checked. `Recreate` is one step, so the request that creates a head is never in flight: a copy of it delivered after the head is erased brings the old incarnation back, as does a Bucket restored to an earlier state, and §15.7 puts both outside the rules. The model's tag is the head's identity, which is the spec's assumption that equal tags mean equal bytes. The sink is the current incarnation's directory. Older directories, the uploads that arrive in them late and their reclaim are not modelled, and nothing reads them. In the baseline `OldErase` changes nothing by construction: the model states the directory rule and does not derive it. What it checks is that the old eraser is live across `Recreate` (the witness) and that one namespace breaks `HeldReadable` and `ArchiveComplete` (the mutant). There is no index key: a unit whose cursor starts again stands for an index page whose ordinal starts again. `Recreate` folds the write that creates the empty head into the first publications, so writes issued against those intermediate heads are not separate cases. A second erase is not in the runner's bound. `MaxWipe = 2` was run once by hand at the same `MaxPut = 5` and passes (1,843,165 distinct states, depth 21, about 35 s); each recreation counts toward `MaxPut`, so two leave three other writes.

## Idle park (proposed, not built)

STORE-SPEC §12.11.16 proposes that an idle stop of an attached Place parks it (close without the write that drops ATTACH) and that its next open on the same host is a wake with no write. `StoreStreamPark` is the first model of §12.11.4 to §12.11.7: before it, Lemma 1 and Lemma 2 had a written proof and the L90 laws, and `StoreJanitor` covered only §12.11.8's release rule. Its `stream` bound checks those sections with no park, and the five mutants on that bound are the rules Lemma 1 rests on.

- **The model.** One stream on host A, one Place, `MaxHold` claimants and `MaxInc` incarnations. A claimant stands for a rival host and for A's own janitor (A4): each claims the Place at its epoch and moves its head off the stream. A batch create is outstanding until it lands; a claimant's hold, scan and H are separate steps; a wake's lease and its reads are separate steps. The holder may die with no close and no park (`Drop`). `Elect(self)` is A's own restart or re-election, and `Elect` without it is another host's election over a service that runs on until its next register read.
- **Finding 1: the register does not carry the wake check** (`reg`). The serving holder itself removes a completed claim's row by rule (c), and a parked Place has nothing to latch. Trace: park, a rival's hold, the service reads the row, the rival's scan and H, the service sees the head above the epoch and removes the row, the wake leases a slot and reads a register with no row, the wake is admitted, commits, and the batch is acked. The acked frame is in no history the head names.
- **Finding 2: the head GET must follow the lease** (`head_lease`). With the GET first, the same claim completes and its row goes between the GET and the lease.
- **The rule that fixes both** (`lease_head`). From the lease on the service serves the Place, so the rule (c) removal of a claim that completes later latches it; a claim that completed earlier changed the head's bytes.
- **Mutants.** `park_before_drain` (a park completes over an undecided frame: `ParkedIdle`), `wake_ignores_inc` (a park entry survives a re-election: `AckedDurable`), `wake_keeps_entry` (a park entry admits a second wake after its holder died over a live tail: `NoStray`), and the five §12.11.4 to §12.11.6 rules (`ack_ignores_row`, `ack_without_reget`, `unhold_newer_token`, `unhold_without_settle`, `settle_same_bytes`).
- **Witnesses** (`Track = TRUE`, each `No…` violated): a woken Place's commit is acked; a rival's H applies on the parked bytes; a wake is refused; a wake is admitted under a Held row, and settles, is unheld by (a) and acked; rule (b) clears an abandoned row of a parked Place; a parked Place reopens under a later incarnation by the no-hold claim; a deposed service admits a wake; a sealed cutoff ends a stalled frame `Ok`; a claim completes between a wake's lease and its head GET; a second claim clears a dead claimant's row on a parked Place; rule (f) runs; a woken holder dies with frames in its live tail.
- **Outside the model.** One Place and one stream, so batches hold only its frames and the rival's stream is not modelled. The park and each settle are one action each, so a crash between a park's head writes, M6's sealed cursor, a refused cut and the `max_parked` bound are stated in §12.11.16 and not checked. Retirement and the Collecting election's pin rebuild are `StoreJanitor`'s and the text's. Two concurrent starts are one wake and one claimant. A claimant always moves `live` off the stream, so a second start on the same host, whose claim keeps `live` on the same incarnation while the woken start's slot is still served, is not checked: it is §12.11.5's claim against an open attached Place, which A4's janitor open (no slot served) does not cover, and L90-PK case (vi) is its executable check, with the rule that a tail is read at the epoch that wrote it. No head write happens at the parked pair, so the model does not tell a wake check on the head's bytes from one on its pair. A latch between a wake's lease and its admission ends the wake (witness `NoWakeLatched`). §12.11.16 "Checked and argued" lists what rests on the text. Only safety is checked.

## The reclaim horizon (text only, not yet built)

`StoreHorizon.tla` models STORE-SPEC §12.6 "The reclaim horizon", §12.3 "Retiring a Place with a
window" and §15.3 "A retired Place as a source". Run it alone:
`TLC_WORKERS=2 python3 proofs/store/check_proofs.py --module StoreHorizon --skip-python`.

**What it models.** Fleet's clock and its policy revisions; two holders with one claim; a cut that
may install the next revision, record a scoped time, date the row of the base it supersedes, select
the run and trim the index; DELETEs that reach the service at any later time; and a removal: the
signed `Retirement`, candidates and their receipts, the terminal CAS, the pin, the designation, the
janitor entry, the sweep and a restore from a receipt.

**The oracle reads nothing a holder recorded.** `Expiry(b)` is computed from Fleet's own revisions
(`decided`), the true Fleet time of each cut (`cutAt`) and which head version first installed each
revision. A base answers for the Fleet times from its own cut to the instant before its successor's,
and a state at time s is promised until s + D for every revision in force at s once a MANIFEST
installed it, and for a later revision decided while s was still inside a window.

| Invariant | Meaning |
|---|---|
| `WindowKept` | Nothing inside any decided policy's window is deleted, by a live reclaim, a late DELETE or an erase. |
| `RetainedMonotone`, `HorizonMonotone` | B's retained set lies within A's and B's new base (`B ⊆ A ∪ new`), so the oldest retained base never moves back. |
| `RunConsecutive` | The window is every base from `from` to the newest, so one stored position names it. |
| `HeadClosure`, `IndexComplete` | Every base the head retains is stored and is reachable through an index chunk the record still lists. |
| `TombstoneHasReceipt` | An installed tombstone has the receipt its pair names, holding the head it replaced. |
| `NoEarlyErase` | No erase before the receipt and the end of every window. |
| `RestoreExact` | A restore of a retired Place plans from the head the tombstone replaced. |

**What the model found in the text.** (1) The erase window counts from the pin's `retired_at_ms`.
Counting from the `Retirement`'s `signed_at_ms` erases early, because the Place serves and cuts
between the signature and the terminal CAS (`gate_from_signed_time`). (2) The end Store derives from
the receipt is not enough: a longer revision Fleet decided and no MANIFEST installed still binds the
erase, so Fleet's own end is required (`erase_store_end_only`). (3) A base's index row must be dated
by a proof issued after the base was published. A row dated with the newest time the holder already
held puts the base before its own cut, and the anchor rule then drops the base that served at the
cutoff (`row_time_stale_proof`).

**What is abstracted.** A base is one unit: the model does not split it into entries, MANIFEST,
locator chunks and packs, so the neighbour rule that decides a single name (§12.6 "Reclaim under a
horizon") and the unnamed-debris sweep are covered by L58h's cases, not here. Time is whole days.
The selection rule is one tick more conservative than the promise, so a broken rule shows only
where two windows differ by two days or more (the bounds use 1 and 3). Signatures are a predicate:
`Issued` is what Fleet may sign, and `unscoped_time` and `fresh_time_old_days` are the holder
accepting more. Residual merging at a ninth entry, the 254-chunk bound and activation codes are
not modelled.

**What rests on argument only (30441 attack).** TLC checks none of these, and L58h's cases are their
only check once code exists:

- *Names do not return* (§12.6): that the bases reaching one name are consecutive. Every by-name
  delete under a horizon depends on it, and it is an obligation on every cut, supplied by the rules
  §12.6 lists (rising frontiers, chunk reuse only from the superseded locator, direct packs at the
  frontier, promotion copying a delisted frame). A cut over a HORIZON record checks its own
  candidate against the base it supersedes and fails closed, so a writer bug stops a cut instead of
  deleting under the window. The attack traced promotion, locator chunk reuse and direct packs
  through the text; a compaction hop or seed, an adopt, an activation's graft and a restore's
  founding cut are asserted from their rules, not traced.
- *The two deciding bases* of an expired row are retained ones. The model's retained set is always a
  suffix (`ret2` is the window, the newest `retain` and the new base), so it has no reader grant, no
  base retained below reclaimed rows, and no lower neighbour.
- *The debris sweep and the entries sweep* decide by the frontier of the base at the horizon.
- *Code names* (`code/<activation>/…`) and their reclaim by activation range.
- *The index below the chunk*: `Trim` drops whole chunks only, so the 16-row inline tail and a
  rewritten chunk dropping rows below the horizon and `reclaimed` are unmodelled. `IndexComplete`
  therefore says nothing about a row dropped from inside a chunk.
- *Store's end.* `erase_store_end_only` shows Fleet's end is needed. No mutant drops Store's end,
  and in the model Fleet's end alone is enough: Fleet knows every revision, and Store's end only
  rounds up. `finish_erase` → `WindowOpen` is a second gate against a wrong designation, which the
  model's controller never issues.
- *A crash between the receipt and the terminal CAS* is an interleaving (a stored receipt whose
  candidate never installs, superseded by a second candidate), not a crash action. The reverse
  order is `cas_before_receipt`.

## The tail base (text only, not yet built)

§13.3 "The captured read roots" lets a Snapshot whose primary is Memory read a Tiered projector image as a tail base, and §13.5 "Tail bases are protected too" extends the Snapshot's lease to it. `StoreRetention` models it under `WithTail` (bound `retention_tail`: one key, three stamps, two packs, one crash; three packs did not finish in 25 minutes):
- **Ops.**
  - `image`: a cut that publishes main's live head as the projector's image pin `img`, a Tiered holder like a pin (§13.5 "Pinning the live head").
  - `unimage`: a cut that replaces or releases the image. Its frames lose their durable holder, so the probe may retire the image-only pack.
  - `Capture` also runs with a Memory head (after `toMemory`) while the image is held, and carries the image as the Snapshot's tail base. The lease covers the listed packs whenever the captured set reaches a Cold slot.
  - `Expire` ends the lease while the Snapshot is held. Its Cold reads then answer `Reclaimed(floor)`, and it cannot be promoted. `pin` promotes only a Tiered-primary, unexpired Snapshot.
- **Invariants.** `SnapReadable` covers the tail base as it covers the primary, for an unexpired Snapshot. A listed image is a Tiered holder, so no generation that lists one is Tiered-idle.
- **Witnesses.** `NoTailRetire` (an image-only pack leaves the list while a live Memory-primary capture still reaches it) and `NoTailReclaim` (its file is removed after the capture expires) must both be violated with `Track = TRUE`, so the case is not vacuous.
- **Mutant.** `tail_lease_ignored`: the lease is taken only when the primary reaches Cold slots (v2.176's reading). `SnapReadable` catches it at depth 9. The shortest trace needs no release: write, publish the image, demote, capture (Memory primary, image as tail base), a probe that relocates the image's frame and retires its pack, then open's removal of the file. The capture still holds its original shares, as §13.5 says.
- **Outside the model.** One branch, so the tail base is main's own image; other projectors and other branches' tails are not modelled. Re-execution, the pin map and the miss source (§13.3) are attempt state, not retention, and are law rows (§13.12 L106–L110), not model cases.

## Directory follower capture (STORE-SPEC §13.5 "Followers", text and build lane 3495)

`StoreFollowerCapture` is a sibling module, not part of `StoreRetention`: the follower is a separate process, a writer crash does not reset it, and a read is several steps the writer interleaves with. Bound `follower_capture`: three publishes, three packs, one crash, one erased pack.
- **Identity.** A MANIFEST is (generation, digest) and the digest is a publish counter, so after a lost rename the writer publishes the same generation number under another identity.
- **Writer.** `Cut(keep)` syncs its packs and renames MANIFEST; it either keeps the pack list (the pack survives the new generation) or lists one new pack. `WriterSync` is the cut's directory sync or the writer's O1 on restart. `Crash` is a power cut between rename and sync and keeps either MANIFEST. `Remove` unlinks only unlisted packs and only after the sync (AP16). `Erase` is damage to a listed pack of the current generation.
- **Follower.** A capture (any path, `follower_floor` included) reads MANIFEST, syncs the directory, and requires the same identity again. A capture may run while a read of an older capture is in flight; the read keeps its own capture `rc`, and the floor is shared. A read stages its value from the cache (the pin map, the pager cache and a projector image are one cache whose entries outlive reads) or from a pack open, which can observe NotFound. It then opens MANIFEST by name and decides: same identity releases the value or `Corrupt(Absent)`; a newer generation runs O1 (sync, which can fail with no floor, then the same identity again, else restart) and returns `Reclaimed(G)`; a known higher floor answers at once. Any other identity (same or lower generation, other digest) is an integrity fault; it is reachable only under `capture_skips_o1`, because a capture is durable and the durable generation never falls. The follower's sync changes the store's durable state.
- **Ghosts.** `start` (the durable generation when the read began), `hit`, `nf`, `lost` (the generation of a rename a crash dropped), `bySync` (the follower's own O1 made the successor durable), `gone` (packs `Erase` damaged) and `viaFloor` (the answer came from the floor). The protocol never reads them. `pre` (the identity matched at `Begin`) is read only by `witness_before_open`.
- **Linearization.** `NoReclaimedRead` compares with the durable generation when the read began. A cut that becomes durable while the read is in flight may order after the read's witness (§13.5 "Order"), so a value is allowed then.
- **Mutants.** `cache_skips_witness` (a cached hit releases without the witness) is caught by `NoReclaimedRead`. `reclaim_before_sync` (Reclaimed from a renamed MANIFEST before O1) is caught by `NoFalseReclaim` through the `durable` ghost: a power cut can still keep the old generation. `witness_before_open` (the witness reuses the identity compared before the pack open) is caught by `NoFalseAbsent`: a pack removed after a newer durable cut is reported Absent. `capture_skips_o1` (a capture confirms without its directory sync) is caught by `CaptureDurable`.
- **Witnesses.** One per §13.12 L66 case. `follower_laws`: a warm and a cold reader get `Reclaimed(G)` from their own witness while the pack survives in the durable generation (the warm hit is also `store_mixed_tail_laws`'s projector hit), and a read in flight across the follower's own catch-up gets `Reclaimed(G)`. `tiered_open_laws`: damage at the current g is `Corrupt(Absent)`, and a read that began at the durable g, then saw NotFound after G and Remove with no damage, is `Reclaimed(G)`. `follower_crash_laws`: a successor's rename is lost and the capture stays readable; the follower's O1 makes the successor durable; the crash kept the rename and the old capture is expired without the follower's sync; a failed O1 returns `Io`.
- **Outside the model.** A journal commit without a cut does not change MANIFEST and is not modelled. A cut refused before its rename equals no cut. A bad frame check in a present pack keeps its own fault. A Hot-only read takes no witness. One reader at a time (a second concurrent reader adds only interleavings of the same per-read rule) and one Cold source per read (a multi-capture operation checks each source). Holder leases and the writer-local Snapshot are `StoreRetention`'s.

## Bucket residency and independent Followers

The Follower bound has three checkpoint positions and two candidates at the middle position. Their epoch and position agree, but their digests and private packs differ. Each candidate creates a pack, locator, MANIFEST and checkpoint before CAS. A selected head keeps its predecessor in MARK. One pack is shared across all three positions. A Memory primary can still read through a Cold tail. A writer lease protects the first generation until expiry or process loss. A Follower's capture protects no remote key.

The baseline interleaves those publications with observations, capture assembly, one waiting read, a warm cache, one external pack loss, reclaim and one writer crash. It keeps the outstanding conditional request separate from the issuer's reply state. A lost reply can precede a competing CAS or a late application after the issuer exits. A read stages its result before delivery. On NotFound it takes a new checkpoint witness. Closure counts immutable creates and Store deletions separately from damage so that a lost live object can produce a corruption verdict. The model checks the class and coordinates of the published capture against its source tuple. It abstracts pack bytes, clock time and transport details.

The composed witness starts with one Memory row. `Cut("toTiered", …)` draws a stamp and seals the row. A writer Snapshot leases the pack, a pin cut persists its root, and a Follower captures that checkpoint. Each cut advances HEAD by CAS over the sealed candidate and uses `CoveredCut` to select the bound MARK. One ordinary checkpoint, one intervening GROUP and a private collection-map pack per cut put the extra retained receipt exactly at the archive budget. Demotion puts the old Cold reference in the queue. After observing that MARK, the older capture remains readable. The next cut drains the row and evicts the older checkpoint. The Follower observes the eviction and refuses the warm result while the pin still names its pack. The writer lease expires, the writer crashes and reopens, unpinning lets the idle probe retire the pack, and re-promotion draws a fresh stamp.

This is a bounded protocol trace. L62, L66, L68 and L70 specify the corresponding checks on the implementation.

## What is abstracted

- **One collection, small bounds.** `StoreRetention` has one Tiered collection of `NKeys` rows, one frame per row, a few stamps and packs, one crash. Pages, offsets, BLOB frames and the class-3/4 split are not modelled: a frame is a stamp at a PACK_INDEX row.
- **Budgets of 1.** `probe_budget` and `FreeBudget` are 1 row per cut, so a probe spans cuts, which is where both holes live. Larger budgets change only the step count.
- **Holders.** One pin name stands for every pin of a Snapshot (the import pin and `ImportPin` follow the same promotion and probe rules), and one live-head fork of main stands for the fork rows (its child's head is frozen at the fork). One Snapshot at a time. Optional holders include the export lease (`WithExport`) and the hot build's owner-3 `build` pin (`WithBuild`, above).
- **Accounting.** `live` and the deadlists are advisory (D-ZL-1). The model keeps `live` and retires only by a finished probe or a Tiered-idle cut, so the mutant that retires on zero live shows why. Lineage cells are holder cells of main's chain, one per frame (`k` the holder watermark, the pack, the stamp), filed, dropped and relocated as §13.6 says; origin cells, `m` keys and byte counts are abstracted (a frame's stamp stands for its `m`). Fork ghost rows are abstracted: `unfork` removes the row with the child's head. Recount probes, `repair_cuts` and `compact_ratio` arithmetic are abstracted: any listed pack without a cursor may be selected at any cut.
- **Reachability witnesses.** `ev` records what the last cut did. Baselines keep only the tag `IdleProgress` reads, so it adds no states. `check_proofs.py` reruns with `Track = TRUE` and requires TLC to violate each `No…` witness in the module, so each new behaviour (an idle retirement, of an unselected pack, of a pack with a cursor, of a pack with cells; an idle generation with a holder and cells; a dropped idle step; the drain emptying the queue at a non-idle cut; a skipped drain; `unfork` queueing roots; a filed and a moved cell) occurs.
- **Cuts are atomic.** A cut is one action in §13.6a's order. A crash inside a cut is the state before the MANIFEST rename (§3.6), which equals no cut. The pre-rename durability steps are `python/model_v2.py`'s and `model_v29_refusal.py`'s job.
- **Catch-up.** One row and one Many index, with priors reduced to "present" and "absent". A demotion and a build chunk are the only steps. Rounds apply everything not yet shipped. The pause, ROUND and PREPARED files, `apply_round`'s kept import and the account checks are abstracted. The child's install is checked as a state predicate whenever it is caught up.
- **Stream and park.** `StoreStreamPark` reads the register and the head atomically with the decision taken on them, except a batch create, a claim's steps and a wake's steps ("Idle park" above).
- **Janitor.** One stream and one Place. Elections, TERM, XINDEX and the forced settle are abstracted; a crash forgets the head summary and pins are rebuilt from durable state.
- **No liveness.** Only safety is checked. A GC liveness property (every delisted pack is eventually removed once its leases end) is not.

## Retention traces

`test_store_retention_trace` (`core/programs/store/store_retention_trace_laws.hirsel`) runs one
fixed plan through the Store crash sim (`store_crash_sim_laws.hirsel`) with its recorder on, and
prints one NDJSON row per observed transition. The plan is one log@1 store: main goes Tiered,
takes 24 rows into one class-3 pack P, a Snapshot is captured, main goes Tiered → Memory with
`free_budget = 1`, cuts drain P's rows over four cuts while the Snapshot leases P, a
Tiered-idle cut retires P, the Snapshot is released, the next cut removes P's file, and a
crash and reopen follow. `compact_permille = 0`, so only the idle step can retire P. The crash
sim's own oracles (a)-(d) hold over the run.

| Row | Observed, where | Matched by |
|---|---|---|
| `cut` | After every cut (each checkpoint in `CS_CUT`, and any step whose call cut, such as `set_residency`): the installed generation's listed class-3/4 packs (`disk_state(db).pages.locations.packs`), the packs its deferred-free rows name (`l87_queue`), main's residency, and the class-3/4 pack files in the store directory on the simulated disk, plus the ones the call removed | `Cut(op, sel, dr, pg)` for some arguments, with `gen'.hres`, `gen'.listed`, the queue's packs and `files'` (present plus removed) equal to the row |
| `remove` | One per pack file a cut removed, from listing the store directory at the `std.sim.fs` boundary | `RemoveFile(p)`, apart from the cut |
| `capture` | `CS_CAPTURE` (and eviction from the held list as `drop`): the Snapshot's read inventory generation and its listed class-3/4 packs | `Capture` with `snap'.leased` equal to the row |
| `drop` | `CS_RELEASE`: the same for the released Snapshot | `DropSnap`, of a Snapshot leasing the row's packs |
| `reopen` | After a crash and a successful open: the installed lists and the files open left | `Crash`, with the installed lists and `files'` equal to the row |

The rows carry observations only, never the store's idle decision or what it retired: the
model's `Cut` decides from the observed generations whether a cut may retire a pack, so a
broken idle decision in the store cannot certify itself. `check_proofs.py` renumbers pack
sequence numbers 1..n in sequence order and writes the cfg (`NKeys = 1`, one `MaxPack` per
pack, one `MaxCrash` per reopen row; the queue is compared as the set of packs it names, and
the optional drain lets one key stand for P's many queued pages). A trace conforms iff TLC
reports `TraceUnfinished` violated; otherwise the search depth is the first row no action
admits, and the runner prints it. It also requires the trace to exercise the F1 window: at
least two cuts draining a held pack, a cut retiring a leased pack, a removal after the drop and
a reopen, with one cut per generation.

`retention-trace-f1.ndjson` is the green trace with the generation-6 cut (the first after
Tiered → Memory) retiring P while its queue still names P (review 3177 F1: the drain was predicted to empty the queue; it left P's
pages queued, and the Snapshot keeps the file, so reads stay green). The check refuses it at
that row, and the `idle_predicts_drain` model admits it, so the edit is F1's behaviour and not
a malformed trace. A removal is matched on its own: the runner also checks that the green
trace with P's removal moved before the drop is refused at the `remove` row.

The nightly Store retention check (`tools/perf-check-worker`) runs the law once, fresh, and
`check_proofs.py --trace-only --trace-from-tests` on its report; a red law or a refused trace
is a Store law red (about 10 s). Removal is observed by listing the directory after each call,
so it is ordered against the call's publication only by the cut row that precedes it.

## Point-in-time archive (§15.7)

`ArchiveSpec` in StoreRetention projects a bound writer onto three stable cuts, with one journal unit between cuts. Each cut allocates a new pack and can share any subset of its predecessor's packs. This is the A2 allocation premise. The source, sink and committed head are separate. Source files match the selected base plus any durable hold after reopen. A pack costs two byte quanta and a manifest or journal chunk one. The additional-byte budget is four. History and the set of previously uploaded keys are model oracles. A source cut may release a receipt while the sink is unavailable.

| Invariant | Bad transition it detects |
|---|---|
| `ArchiveComplete` | An interval lacks its independent base, a complete successor unit or a referenced pack. |
| `ArchiveIntervals` | A new interval silently follows an unclosed interval, intervals overlap, or floor/through disagree with the advertised endpoints. |
| `ArchiveBounded` | Additional source bytes exceed the hold budget, counting shared packs once. |
| `ArchiveSourceReadable` | Retirement or cleanup erases a still-held source file. |
| `ArchiveStagedSafe` | An erase using a current or older published floor deletes a staged object needed by a future unit. |

`traces/archive.ndjson` is a design fixture starting at the first unpublished base. Each `archive` row records a cut, one key upload/removal, reopen inventory or publish CAS. A `gap` row closes the interval at the stated cursor. An `expire` row records either the floor CAS or one erase under an observed floor. The actions run separately, so TLC interleaves a publisher with delayed erases. The fixture loses a successor past budget, reopens, closes with Gap, publishes a fresh base and expires the old interval. Omit the pack upload before the first publication and the correct model rejects that CAS. The publish-early mutant admits it. Run a supplied archive trace with `--trace-only --trace FILE`.

This projection checks stable retention decisions. The thirteen Directory barrier interleavings, S3 response ambiguity, resolver and restored-child adoption are product law obligations in STORE §15.8.

## In-place edit

`StoreInPlace` checks the two rules an in-place apply rests on, for S4 throughput:

- **U1 (writer-owned pages).** A page's content changes only while every share on the path from the head holder to it is held once. The page and each ancestor take a fresh stamp before a cut captures its watermark or a Snapshot is sealed.
- **S1 (seal before apply).** The seal decision for a group is final before the first apply of the next group.

The fixture is one branch: a root over two leaves. The head holder, each held Snapshot and a cut in flight hold a root, and a root holds its leaves. Share counts are derived from those edges. Operation k writes the value k into one slot, so the journal alone gives the state at every version. An apply edits in place when the path is held once and otherwise copies from the first shared level down. The cut is paused: it captures a root share and the watermark, the writer continues, and the install writes a record only for a stamp that has none, skipping the subtree under a recorded stamp. Recovery loads the installed cut and replays the journal above its watermark.

A head directory binding names a leaf and the stamp it had when bound, and holds no share. The writer uses it only when the leaf the head's root reaches carries that stamp. The comparison must be with the head's tree: a leaf the head copied away from keeps its stamp for as long as a Snapshot holds it, so a check against the bound page's own stamp would pass. Every copy leaves its binding stale, the worst case. A bank that owns a share of each bound leaf and releases it before the apply refines this, because such a binding is never stale.

| Control | Invariant | Shortest counterexample |
|---|---|---|
| `leaf_only_unique` | `SnapshotStable` | Seal a Snapshot, then edit a slot: the leaf has one owner under the shared root and is edited in place. |
| `restamp_after_release` | `StampFunctional` | An edit changes a recorded leaf and ends its hold before the restamp. A cut taken there also breaks `CutComplete`. |
| `ancestor_keeps_stamp` | `CutComplete` | Edit a slot in place and cut: the root's stamp has a record, so the cut skips the subtree and moves the watermark past the edit. |
| `seal_after_next_apply` | `SnapshotStable` | Apply two operations, then take the first one's seal: the Snapshot for version 1 reads version 2. |
| `stale_binding_unchecked` | `SnapshotStable` | Edit a slot in place (bound), seal, edit it again (copied, the binding left stale), edit it a third time: the writer follows the binding to the Snapshot's leaf, which has one owner. |

Abstracted: a group is one operation; a journal append is durable at once; a tree has two levels and a fixed shape (no split or merge); the stamp counter survives a crash (`StoreDirectReplay` checks its recovery); records are never reclaimed (`StoreRetention` checks reclaim); recovery's replay is one step that restamps what it touches.

## The tended cut

STORE-SPEC TEND-5 runs every cut as `tend` quanta against a root pinned at the cut's start, and TEND-6 makes a write above the high-water mark wait for `tend`. Two models check it (verdict 2026-12-04 §4.4).

`StoreInPlace` splits the cut into a pin (`CutBegin`: a root share and the watermark), plan quanta (`PlanStep`: one page of the pinned tree into a volatile plan, while commits and in-place edits continue) and one publish (`CutInstall`: the plan joins the record map and the watermark moves). A crash drops the pin and the plan. A commit waits while the journal above the installed watermark holds `HighWater` operations. `Spec` makes `tend` and recovery weakly fair.

| Invariant | Verdict §4.4 | Control |
|---|---|---|
| `PlanPinned` | 1: a commit made between plan quanta is in the planned cut only if it is in the pinned base | `plan_reads_live_root`: a quantum plans the head's root, so a later commit's leaf enters the plan |
| `PlanCrashRecovers` | 3: a crash at any plan stage recovers the pre-cut state with the journal intact | `journal_retires_at_pin`: the journal retires to the pinned watermark before the publish, and a crash mid-plan loses those commits |
| `TendRelieves` | 5: backpressure never blocks the `tend` that relieves it | `backpressure_blocks_tend`: `tend` defers to the waiting commit, so nothing runs (also violates `CutPublishes`) |
| `CutPublishes` (temporal, baseline only) | 4: under fair `tend`, a due cut eventually publishes | a temporal property is not a mutant's kill; `backpressure_blocks_tend` violates it when checked by hand |

`StoreRetention` under `Rules = "tend"` splits the atomic `Cut` into the plan, which writes the cut's pack and stages the generation, the install and the pin's ack in `stg`, and `TendPublish`, the MANIFEST rename and the install. Commits, Snapshots, file removal and a crash run between them, and a crash drops `stg`. Removal takes only a file that neither the published generation nor the staged plan lists. At the publish a key written since the pin keeps its newer ref and every other key takes the cut's (the Tiered re-base, §13.10a's precedent). A write that would cross a staged residency change waits for the publish. Every other rule reads as `v2164`.

| Invariant | Verdict §4.4 | Control |
|---|---|---|
| `ListedKept` | 2: retirement follows a durable MANIFEST publish (every pack the published generation lists has its file) | `retire_before_publish`: removal reads the staged plan's list and unlinks a pack the plan retires before its MANIFEST |

The witnesses `NoTendWrite`, `NoTendRetire` and `NoTendRebase` are each reached under `tend`: a write lands while a planned cut waits, a planned cut that retires a pack is staged under such a write, and the re-base meets a key both the cut and a later write changed. The re-base is exercised and not checked: no invariant reads the head's refs, so a re-base that dropped the newer ref would pass. `ListedKept` holds in every other `StoreRetention` baseline too. Abstracted: the plan stages of AP16 are one action in `StoreRetention` and one page per quantum in `StoreInPlace`; a cut-made operation's caller waiting for its publish; the eligibility states TEND-5 discharges other than Tiered residency and Snapshot leases (STORE-SPEC "The tended cut" gives each one's argument).

## Format 15 direct and foreign packs

`StoreRetention.Closure` reads each unit's own set of pack identities. A GROUP can introduce a pack before a base lists it. A base records its allocation frontier. `Live` includes the selected base and its uncovered GROUP. `CoveredCut` transfers dependencies to the new base or to the bounded archive hold. Archive publication, source reclaim and delayed expiry all use the same unit history. ArchiveComplete compares the advertised intervals against that immutable history.

| Projection | Bounds and observations |
|---|---|
| `StoreDirectPack.DirectSpec` | Four pack ordinals, up to three bases, one row, one reader lease, one durable holder and one outstanding introduction. Reserve, seal, commit, erase, cut, abandon, crash/reopen, source removal, archive upload and CAS are distinct transitions. A Pin or DeferredFree row contributes the same physical obligation here. The Tiered model checks their individual cut mechanics. Reopen loses the volatile hold, resets allocation to the durable frontier and sweeps after recovering the prefix. Restore can serve a journal-only pack before the source cuts. Follow selects a captured GROUP whose source files may since have been reclaimed. |
| `StoreDirectReplay.Spec` | Up to four live ops. An ordinary edit draws one stamp live and one or two on replay. A direct edit carries its fixed stamp. TLC checks unique live frame stamps and the allocator's lower bound for full and incrementally extended prefixes. A witness requires a real collision with an earlier private draw and a follower re-base. |
| `StorePreviewHold.PreviewSpec` | The held boundary at cursor 2 now includes a pack that neither adjacent base lists. The existing hold races, floor clamp and incarnation-scoped eraser operate on that pack too. |
| `StorePreviewPack.ForeignSpec` | One child and Snapshot, one held journal pack, and an existing pack outside the held boundary. Try foreign locators under the wrong owner, incarnation or boundary. Copy-on-write produces a child-owned file. Reclaim, capture, release, archive damage and an exact-head read interleave. Witnesses require a Snapshot reading the parent **after** compaction followed by actual removal of the child-owned file with the parent pack still present, loss while held, and expiry. |

The direct controls exercise commit before seal, sweep before replay, stale abort, publication without a GROUP's pack, follower advance without fetching the pack, and both replay stamp collisions. The foreign controls admit a valid object outside the held closure or let the child erase its parent's pack. Each row of `mutants.txt` names the invariant that must report the error. The default `python3 proofs/store/check_proofs.py` runs these baselines, controls and witnesses with real TLC.

A model pack is an immutable identity. `Seal` stands for the completed file+directory barriers or exact object creation. A model GROUP stands for an accepted prefix after native framing and D6 have selected its end. `EraseValue` projects a later logical deletion in that suffix without changing its pack dependencies. File contents, checksums, provider fences, host-stream cutoff selection, allocator exhaustion, I/O budgets, latency and fair cleanup scheduling require product laws. The child projection models validated coordinates and reads with an exact head in hand. The hold projection separately checks creation, concurrent CAS, expiry and physical recreation. These are bounded safety results.
