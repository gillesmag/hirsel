# CoreIR ownership soundness

A Lean 4 model of the CoreIR ownership pass (`crates/hirsel-core-ir/src/wf/own.rs`,
`own_flow.rs` and `own_names.rs`) and a proof that a body the pass accepts drops no place
twice (R1), uses no place after its drop (R2), drops no `view` parameter's place (R3), and
neither uses nor drops a view after its anchor is dropped or rewritten (OWN-20), on any
path.

The model has joins: a pointer block parameter that stands for a different place on each
incoming edge, as a `match` lowers to. The theorem has no hypothesis besides acceptance.

Rust names are items of `crates/hirsel-core-ir/src/wf/` (`own.rs`, `own/acts.rs`,
`own_flow.rs`, `own_names.rs`) and tests of `crates/hirsel-core-ir/src/tests/own.rs`.
`Own` is the table `prepare` builds; a name in parentheses after it is one of its fields.

## Running

```sh
cd proofs/core-ir && lake build
```

The `proofs` job of `.github/workflows/linux-ci.yml` runs this build on every pull request
to `main`, every six hours and on manual dispatch; a push to `main` does not run it.

Lean `v4.35.0` (`lean-toolchain`), core library only. The build fails on any error or
warning (`warningAsError` in `lakefile.toml`), `sorry`, or change in the axioms a theorem
rests on (`#guard_msgs` over `#print axioms` in `OwnSoundness.lean`). It also fails if a
theorem of "What is proved" is removed or its statement changes (`OwnSoundness/Statements.lean`). No file declares an axiom or uses `native_decide`.

| Module | Holds |
|---|---|
| `OwnSoundness.lean` | What is proved, and the axioms each theorem rests on. |
| `OwnSoundness/Simd.lean` | SEM-11 adjacent-pair reduction at 2, 4 and 8 lanes, bounded shuffle indices, and the stage masks for square transpose. |
| `OwnSoundness/Model.lean` | Places, the tables `prepare` builds, the analysis, the machine. |
| `OwnSoundness/Lemmas.lean`, `Abs.lean`, `Addr.lean` | The invariant `Abs` (an analysis state describes a store) and what an address denotes under it. |
| `OwnSoundness/Drop.lean`, `Write.lean`, `Acts.lean` | Each act keeps `Abs` (`act_sound`). |
| `OwnSoundness/Edge.lean` | Taking an edge keeps `Abs` (`enter_sound`, `refine_sound`). |
| `OwnSoundness/Sound.lean` | The block invariant, `preservation`, `sound` and its corollaries. |
| `OwnSoundness/Exec.lean` | An executable run of the machine, proved to be one of its runs. |
| `OwnSoundness/Examples.lean`, `Witness.lean` | The bodies of `tests/own.rs`, accepted and rejected. |
| `OwnSoundness/Statements.lean` | The full statement of each theorem under "What is proved", proved by the theorem. |

## What is proved

A body is `Accepted` when its tables pass `Prog.wf` and some assignment of start states
to blocks is a fixed point of the analysis that passes every check. The start states
`solve` computes are meant to be such an assignment; that is read
off the Rust, not proved (see below). `Reachable P c` says the machine gets from the
entry of the body to the configuration `c`.

| Theorem | Statement |
|---|---|
| `sound` | An `Accepted` body reaches no fault. |
| `no_double_drop` | R1: no reachable `drop` is of a place with a dropped part. |
| `no_use_after_drop` | R2: no reachable use is of a place with a dropped part. |
| `no_view_drop` | R3: no reachable `drop` is of a `view` parameter's place. |
| `no_dangling_view` | OWN-20: no reachable use or drop is of a view whose anchor was dropped or rewritten. |
| `preservation` | A step from a configuration the accepted start states describe (`Inv`) reaches one they describe; they describe no fault. |
| `act_sound` | One act: where `apply`'s checks pass on a state that describes the store, the act does not fault and `apply`'s state describes the store it leaves. |
| `enter_sound` | One edge: `transfer`'s state describes the store after the edge binds its parameters. |
| `refine_sound` | A branch on a flag read that is not stale: the state kept for the edge taken describes the store. |
| `reach_of_exec` | A body that faults when `exec` runs it along a list of moves reaches that fault in the machine. |

All rest on `propext`, `Classical.choice` and `Quot.sound` at most.

## The four hypotheses of the join-free proof

The first version of this proof covered bodies with no joins and assumed four things the
pass did not check. The pass checks each now, the model has each, and `sound` assumes
none. For each, a body that breaks only that one faults in the machine and is not
`Accepted`.

| Was assumed | The pass | The model | Rejected body |
|---|---|---|---|
| `noEntryEdge`: no edge targets the entry block. | `solve` merges what an edge carries into `b0` like any other block (its `send`), and `names` takes no edge that gives an entry pointer parameter anything but itself (its edges into `b0`). | `validate` asks that every state a block sends is in its target's start, the entry block's included. `wfArg` asks that a parameter that is no join and names one place is given a pointer that names a place. | `loopBack_rejected`, `EntryEdge.rebound_rejected`, `EntryEdge.rebound_not_wf` |
| `flagFresh`: a branch on a flag read sees the flag's value at the branch. | A read that feeds a branch is `Act::Fresh` (`apply`); a store to its flag makes it stale (`Act::Flag` in `apply`); only a read that is not stale refines the edges (`solve`, its `Terminator::Branch` arm). | `Act.fresh`, `AState.stale`. The machine's branch goes by the value the read saw (`Store.read`, `Step.branch`), whatever the flag holds by then. | `stale_rejected` |
| `flagsStored`: no write but a whole `store` names a flag's slot. | A write that may touch a flag slot leaves the flag unknown and its reads stale (`Act::Write` in `apply`). | `havoc`. The machine's write may leave any value in the flag slot it is rooted at (`ActStep.write`). | `copied_rejected` |
| `writesBegin`: a write begins every tracked place it overlaps. | A write begins only the tracked places it covers (`covers`; `Act::Write` in `apply`). | `Prog.covers`, `applyWrite`. The machine's write revives only the places inside a place it covers (`Prog.revives`, `Store.revive`). | `partial_rejected`; `sole_accepted` is the write of a record's one field, which covers the record. |

## Scope and idealizations

What the proof says is about the model. These are the places where the model is not the
Rust, or says less than a reader may expect.

**The model starts at the pass's acts and tables.** A `Prog` holds what `Own::acts`
yields for each instruction and the tables `names` and `prepare` build:
`under` (`n.vals`), `names` (`n.addrs`), `base` and `joins` (what `j.addrs` and `routed`
are computed from), `tracked`, `cells` (`pairs`, `guards` and `binds`), `borrows` and
`reads`. Reading a CoreIR body into a `Prog` is not modelled: the bodies of
`Examples.lean` are transcribed by hand. `Prog.wf` states what the proof needs of the
tables, each a property `names` or `prepare` establishes in the cited items. The view-copy
fixture comes from the Rust checker's own actions and tables. The Rust test checks
that projection against the Lean fixture on every run. The kernel
checks `wf` for every accepted body here; that the Rust tables satisfy it for every body
is read off the Rust, not proved.

**`Accepted` is any passing fixed point.** `validate` checks a given `start`; it does not
run the worklist. That `solve` ends at such a `start` is not proved.

**What the machine tracks.** For each place: live, dropped, or a dangling view. For each
flag slot its value, and for each flag read the value it saw. For each pointer parameter
the place it points at, or nothing.

- **Places, not values.** A move leaves its source alone, so a use after a move is no
  fault; `check_moves` refuses a `move` of an operand that may
  own, and is not modelled. A write to a place that is not live is no fault.
- **A use may always go through.** `ActStep.use_ok` has no condition; a use of a place
  with a dropped or dangling part may also fault. `sound` says the fault is not among
  the outcomes, which is the stronger claim.
- **Pointers from elsewhere name nothing.** A pointer from an `alloc`, a load or a
  call's result (`Src.none`) binds a parameter to no place. A drop or write through it
  is a step that changes nothing, and a use of it never faults. The heap is not
  modelled.
- **Places under a run-time offset** (`cut`). A drop or write through one changes
  nothing in the machine. A use through one faults if any place under its static steps
  is dropped, as the pass assumes. A pointer to one binds a parameter to no place
  (`Src.eval`).
- **No `DEEP` bound.** `step` cuts a place at 16 static steps; the
  model's places have any number.
- **One join per address.** An address is based on at most one pointer parameter
  (`base`), so it reaches at most one join place. The `deref` read of an address
  (`n.derefs`, `deref_hits`) is an address of its own, with its own `use`.
- **Join places are not places of the machine.** A join's root is the pass's name for
  where its parameter points; only places below the join roots are dropped or left
  dangling (`Dangles`).
- **A finer join place takes the mark.** A drop marks the join places that may be the
  place dropped, except one with a finer marked place of its own join (`Prog.finer`)
  that lies whole over the dropped place from every place the join may point at where
  the coarser one reaches it. The coarser one is left undropped; any use or drop that
  reaches the dropped place through it overlaps the finer one.
- **Entry.** Nothing is dropped and no borrow is in force. A join's parameter points at
  nothing until an edge binds it. Any other parameter points only at a place it names,
  and one that names a single place points at it (`Initial`).
- **`dead`** drops the places inside the slot's tracked places, and `live` begins every
  place of the slot. Either leaves the views anchored on the slot dangling.
- **Borrows.** A borrow with one dest place ends when that place gets a new value
  (`end`), and `wf` asks that place to be below the join roots. A
  borrow with several dest places never ends, in the pass or the machine.
- **Flag slots.** A flag changes by a `store` of it, or by a write through an address
  that names a place in its slot. A flag slot whose pointer escapes guards nothing in
  the pass (`prepare`); the model has no write to a flag through a pointer that
  names nothing, so its `cells` must hold only the guards `prepare` keeps.
- **Control.** A branch on a flag read goes by the value read. Any other terminator
  may take any of its edges, and an instruction with a failure edge may fail.
- **Failure edges.** An instruction that fails leaves the store as it was; a failing
  `drop` has done its acts (`solve`, its `step_block`).
- **View-derived places.** `derive` sets the analysis bit on tracked whole destinations
  and their shadows when a copy reads a view or a view-derived place. Whole writes
  and slot lifetime changes clear the bit. An edge sets a join place's bit from the
  places it binds the join to (including a `pointer` remade from another join). The
  analysis refuses a drop whose address reaches a set bit: through a join, the join's own bit. The machine models the copy with
  `use` and `write`, and the view-copy fixture checks the analysis verdict separately.
- **`sole` is given.** Whether a place is a single-field record that is no resource
  comes from the module's types (`covers`); the model takes it as a table.

**Checks of the pass that are not modelled.** `Act::CopyToDest` and the `dest_escaped`
bit (`apply`), the checks at a `return` (`solve`, its `step_block`),
`check_moves`, `check_call`, `local_owned_slots` and the scratch budget. They guard against what the machine
cannot express: a value that changes owner through a `move`, two `mut` or dest
arguments of a call that are one place, and a pointer or view of a local that outlives
the body. The theorems say nothing about those faults. The checks change no state the
four modelled faults depend on, which is why the model can leave them out.

**Shape of the definitions.** The walk of `invalidate` carries fuel in Lean; `dfs_spec`
shows `tracked.length + 1` is never exhausted. `renew` sets all places of a write or a
`live` at once where the pass goes place by place (`Act::Write` and `Act::Begin` in `apply`); the two
agree because `begun` and `dropped` keep which halves of a state are present.

## Test bodies

`Examples.lean` transcribes the bodies of `crates/hirsel-core-ir/src/tests/own.rs` that
the modelled checks decide. For each body the test expects accepted, start states that
pass `validate` (`_accepted`), so it reaches no fault (`_safe`). Those start states are
a fixed point of the model's analysis, found by a worklist over `blockOuts`; they were
not read out of the Rust `solve`. For each body the test expects rejected, `exec` runs
it to a fault, the kernel checks the run, and so the body is not `Accepted`
(`_rejected`). Which bodies are accepted and which rejected is taken from the tests.

| Test (`tests/own.rs`) | Lean | Accepted | Rejected: the fault reached |
|---|---|---|---|
| `ownership_rejects_a_drop_repeated_on_its_failure_edge` | `FailEdge` | `once` | `again`: double drop |
| `ownership_follows_a_joined_pointer_along_its_edge` | `Joined` | `loop` | `twice`: double drop; `after`: use after drop |
| `ownership_rejects_a_view_used_after_its_anchor_is_dropped` | `ViewAnchor` | `owned` | `view`: dangling view |
| `ownership_drops_a_joined_place_only_where_the_join_is_bound` | `Bound` | `cleared` | `kept`: double drop |
| `ownership_rejects_entry_backedge_stale_flag_nonstore_flag_and_partial_write` | `loopBack`, `flagged`, `partialWrite` | `sole` | `loopBack`, `stale`, `copied`, `partial`: double drop |
| `ownership_rejects_dead_anchor_and_escaping_local_returns`, its first body | `DeadAnchor` | | `dead`: dangling view |
| `storage_dead_leaves_a_dropped_place_dropped` | `Dead` | `reuse` | `again`: double drop |
| `rewriting_an_anchor_ends_the_view_at_the_write` | `Rewrite` | `before` | `after`: dangling view |
| `a_parameter_that_may_be_a_slot_or_a_heap_pointer_is_a_join` | `SlotOrHeap` | `built` | `revived`: double drop |
| `an_edge_into_the_entry_block_keeps_each_pointer_parameter` | `EntryEdge` | `same` | `rebound`: double drop, and `wf` fails |
| `a_join_keeps_its_places_through_pointer_and_through_another_join` | `Through` | | `laundered`: double drop; `forwarded`: use after drop |
| `a_view_reached_through_a_join_ends_with_its_anchor` | `ViewJoin` | `before` | `after`: dangling view |
| `a_drop_through_a_join_follows_the_flag_of_the_join_moved_into_it` | `Moved` | `moved` | `kept`: double drop |

Not transcribed, because the checks they exercise are not modelled: the second and
third bodies of `ownership_rejects_dead_anchor_and_escaping_local_returns` (the checks
at a `return`), `wf_module_with_budget_bounds_scratch_and_deadline`,
`memmove_requires_plain_operands_and_preserves_plain_sources` and
`mutable_call_checks_the_places_carried_by_block_parameters`.

`OwnSoundness/ViewCopy.lean` checks the normal drop and the drop reached through
the call's failure edge of `tests/own_view.rs`. `ViewFixture.lean` records the
Rust projection. The action projection names `CopyToDest` as the return-view
escape exclusion and requires an explicit decision for each new Rust action.

## Traceability

| Lean | Rust | Rule |
|---|---|---|
| `Pl`, `PStep`, `Path` | `Steps`, `Pl` | |
| `overlap` | `overlap` | R1, R2 |
| `Prog.covers`, `soleChain`, `Prog.sole` | `covers` | |
| `Bits`, `Bits.Z` | `Z` and its bits | |
| `Bits.half` | `halves` | |
| `Bits.drops` | `dropped`, with `mark` | R1 |
| `Bits.begun` | `begun` | |
| `Bits.flag` | `flag` | |
| `Bits.keep` | `solve`, its `Terminator::Branch` arm | |
| `Act` | `Act` | |
| `Inst`, `Block` | `acts`, `solve` (its `step_block`) | |
| `Src`, `Edge` | `ptr_args`, `transfer` | |
| `Term` | `solve`, its `step_block` | |
| `Prog.under`, `Prog.names` | `Names`, `spread`, `names` | |
| `Prog.joins`, `joinOf`, `jroot`, `named`, `wfArg` | `names` (the join rule, edges into `b0`) | |
| `Prog.base`, `jname`, `places` | `names`, `Own` (`routed`) | |
| `Prog.isView` | `Own::is_view`, `Act::Drop` in `apply` | R3 |
| `Prog.tracked`, `wfAct` | `prepare` | |
| `Prog.expand`, `wfAddr` | `prepare` | |
| `wfArg`, a join given to a join | `prepare` | |
| `Prog.hits` | `Own` (`hits`) | R1, R2 |
| `Prog.shadow` | `Own` (`shadow`) | |
| `Borrow`, `Prog.borrows`, `wfBorrow` | `Own` (`borrows`) | OWN-20 |
| `Prog.lent`, `rewrites`, `anchored` | `Own` (`lent`, `rewrites`, `anchor_slots`) | OWN-20 |
| `Cell`, `Prog.cells`, `owner`, `guard`, `pairsOf` | `Own` (`pairs`, `guards`) | |
| `Cell.bind`, `Prog.bindCell`, `wfCells` | `Own` (`binds`) | |
| `Prog.reads`, `Act.fresh` | `Own` (`flag_of`, `read_idx`, `reads_of_flag`) | |
| `AState`, `AState.init`, `AState.le` | `solve`, its `send` | |
| `mayDrop` | `may_drop` | R1, R2 |
| `Prog.seeds`, `Prog.succs`, `dfs`, `reach`, `invalidate` | `invalidate`, `enqueue` | OWN-20 |
| `mark` | `mark` | |
| `dropPlace` | `drop` | R1, OWN-20 |
| `boundDrop`, `bindD` | `bound_drop` | R1 |
| `dropBound` | `drop_bound` | R1 |
| `Prog.same`, `shadowDrop`, `dropShadow` | `drop_shadow` | R1 |
| `mayBind`, `shadowMarks`, `Prog.finer`, `keptMarks` | `may_bind`, `drop_shadows` | R1 |
| `Prog.own`, `dropName`, `applyDrop` | `Act::Drop` in `apply`, `drop_shadows` | R1 |
| `endAll`, `renew` | `end`, `Act::Write` and `Act::Begin` in `apply` | |
| `touches`, `havoc` | `Act::Write` in `apply` | |
| `applyWrite` | `Act::Write` in `apply` | |
| `applySlot` | `Act::Begin`, `Act::Dead` in `apply` | |
| `applyAct` | `apply` | |
| `checkAct` | `Act::Use`, `Act::Drop` in `apply` | R1, R2, R3 |
| `failOuts` | `solve`, its `step_block` | |
| `refine` | `solve`, its `Terminator::Branch` arm | |
| `Prog.srcs`, `Prog.argOf`, `joinBits`, `bindOne`, `bindBits`, `transfer` | `transfer` | R1, R2 |
| `termOuts`, `termOk` | `solve`, its `step_block` | |
| `blockOuts`, `blockOk` | `solve`, its `step_block` | |
| `validate`, `Accepted` | `solve` | |
| `Store`, `PSt`, `Fault`, `Den`, `Hangs`, `ActStep`, `Step`, `Initial` | the machine; the module comment of `own.rs` describes it | |
| `Abs`, `Inv` | the proof's invariant | |
| `dfs_spec`, `hangs_reach` | `invalidate` reaches every view an anchor leaves dangling | OWN-20 |
| `drop_sound` | `Act::Drop` in `apply`, `drop_bound`, `drop_shadow`, `drop_shadows` | R1, OWN-20 |
| `write_sound`, `begin_sound`, `dead_sound` | `Act::Write`, `Act::Begin`, `Act::Dead` in `apply` | |
| `act_sound` | `apply`, one act | R1, R2, R3, OWN-20 |
| `enter_sound` | `transfer`, one edge | R1, R2 |
| `preservation`, `sound` | `solve` | R1, R2, R3, OWN-20 |
