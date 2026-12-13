import OwnSoundness.Simd
import OwnSoundness.ProgFixture
import OwnSoundness.Statements

/-!
# Soundness of the CoreIR ownership pass, joins included

A Lean 4 model of `crates/hirsel-core-ir/src/wf/{own,own_flow,own_names}.rs` and a proof
that a body the pass accepts drops no place twice (R1), uses no place after its drop (R2),
drops no `view` parameter's place (R3), neither uses nor drops a view after its anchor
is dropped or rewritten (OWN-20), gives up no block twice (consume), gives up no block
through a pointer that owns none (forge), walks no pointer into a block given up or a
slot whose storage ended (stale), and sees no element of an owning carrier while it holds
no value (ledger), on any path. The bodies may have joins: pointer block
parameters that stand for a different place on each incoming edge, as a `match` lowers to.

## The statement

`Accepted P` says some assignment of start states to blocks is a fixed point of
`own_flow.rs` `solve` that passes every check of `own.rs` `apply`, over tables that pass
the checks of `Prog.wf`. `Reachable P c` says the machine of `Model.lean` gets from the
entry of the body to `c`.

* `sound : Accepted P → ¬ Reachable P (.fault k)`
* `no_double_drop`, `no_use_after_drop`, `no_view_drop`, `no_dangling_view`,
  `no_double_consume`, `no_forged_owner`, `no_stale_borrow`, `no_dead_element`: `sound`
  for each of the eight faults.
* `preservation`: a step from a configuration the accepted start states describe reaches
  one they describe, and they describe no fault.

`sound` has no hypothesis besides `Accepted`. The four hypotheses of the join-free proof
are now part of the model: an edge into the entry block merges into its start state, a
branch on a flag read goes by the value read and refines only a read that is not stale, a
write that may touch a flag slot leaves the flag unknown, and a write begins only the
places it covers. `README.md` says where each is modelled, lists what the model leaves
out, and maps each definition to the Rust it models.

## Modules

* `Model`: places, the tables `check` builds, the analysis, the machine.
* `Lemmas`, `Abs`, `Addr`: the invariant `Abs` (an analysis state describes a store) and
  what an address denotes under it. `Heap` (`Model`): the owners describe the heap.
* `Drop`, `Write`, `Acts`: each act keeps `Abs` and `Heap` (`act_sound`).
* `Edge`: taking an edge keeps `Abs` (`enter_sound`, `refine_sound`).
* `Sound`: the owners an edge gives (`pass_sound`), the block invariant, `preservation`,
  `sound` and its six corollaries.
* `Exec`: an executable run of the machine (`exec_steps`, `reach_of_exec`).
* `Fixture`: what the generated fixture states, and `rejected_of_faults`, which checks a
  run the search finds to a fault.
* `ProgFixture`: every body of `crates/hirsel-core-ir/src/tests/own*.rs`, written by
  `crates/hirsel-core-ir/src/wf/own_proof.rs` from the Rust checker's own tables. Each
  one the pass accepts is `Accepted`; each one it rejects fails the model's checks where
  the Rust does, and runs to the fault the Rust names, so is not `Accepted`. Each
  `Fault` has a canary body that runs to it alone (`every_fault_has_canary`).

## Axioms

Each theorem rests on Lean's three standard axioms at most. `lake build` fails if one of
these messages changes.
-/

namespace Hirsel.CoreIR.Own

/--
info: 'Hirsel.CoreIR.Own.act_sound' depends on axioms: [propext, Classical.choice, Quot.sound]
-/
#guard_msgs in
#print axioms act_sound

/--
info: 'Hirsel.CoreIR.Own.enter_sound' depends on axioms: [propext, Classical.choice, Quot.sound]
-/
#guard_msgs in
#print axioms enter_sound

/--
info: 'Hirsel.CoreIR.Own.pass_sound' depends on axioms: [propext, Classical.choice, Quot.sound]
-/
#guard_msgs in
#print axioms pass_sound

/--
info: 'Hirsel.CoreIR.Own.refine_sound' depends on axioms: [propext, Quot.sound]
-/
#guard_msgs in
#print axioms refine_sound

/--
info: 'Hirsel.CoreIR.Own.preservation' depends on axioms: [propext, Classical.choice, Quot.sound]
-/
#guard_msgs in
#print axioms preservation

/--
info: 'Hirsel.CoreIR.Own.sound' depends on axioms: [propext, Classical.choice, Quot.sound]
-/
#guard_msgs in
#print axioms sound

/--
info: 'Hirsel.CoreIR.Own.no_double_drop' depends on axioms: [propext, Classical.choice, Quot.sound]
-/
#guard_msgs in
#print axioms no_double_drop

/--
info: 'Hirsel.CoreIR.Own.no_use_after_drop' depends on axioms: [propext, Classical.choice, Quot.sound]
-/
#guard_msgs in
#print axioms no_use_after_drop

/--
info: 'Hirsel.CoreIR.Own.no_view_drop' depends on axioms: [propext, Classical.choice, Quot.sound]
-/
#guard_msgs in
#print axioms no_view_drop

/--
info: 'Hirsel.CoreIR.Own.no_dangling_view' depends on axioms: [propext, Classical.choice, Quot.sound]
-/
#guard_msgs in
#print axioms no_dangling_view

/--
info: 'Hirsel.CoreIR.Own.no_double_consume' depends on axioms: [propext, Classical.choice, Quot.sound]
-/
#guard_msgs in
#print axioms no_double_consume

/--
info: 'Hirsel.CoreIR.Own.no_forged_owner' depends on axioms: [propext, Classical.choice, Quot.sound]
-/
#guard_msgs in
#print axioms no_forged_owner

/--
info: 'Hirsel.CoreIR.Own.no_stale_borrow' depends on axioms: [propext, Classical.choice, Quot.sound]
-/
#guard_msgs in
#print axioms no_stale_borrow

/--
info: 'Hirsel.CoreIR.Own.no_dead_element' depends on axioms: [propext, Classical.choice, Quot.sound]
-/
#guard_msgs in
#print axioms no_dead_element

/--
info: 'Hirsel.CoreIR.Own.exec_steps' depends on axioms: [propext, Quot.sound]
-/
#guard_msgs in
#print axioms exec_steps

/--
info: 'Hirsel.CoreIR.Own.reach_of_exec' depends on axioms: [propext, Quot.sound]
-/
#guard_msgs in
#print axioms reach_of_exec

/--
info: 'Hirsel.CoreIR.Own.rejected' depends on axioms: [propext, Classical.choice, Quot.sound]
-/
#guard_msgs in
#print axioms rejected

/--
info: 'Hirsel.CoreIR.Own.rejected_of_faults' depends on axioms: [propext, Classical.choice, Quot.sound]
-/
#guard_msgs in
#print axioms rejected_of_faults

/--
info: 'Hirsel.CoreIR.Own.Fixture.verdicts' depends on axioms: [propext, Classical.choice, Quot.sound]
-/
#guard_msgs in
#print axioms Fixture.verdicts

end Hirsel.CoreIR.Own
