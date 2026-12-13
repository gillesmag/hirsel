import OwnSoundness.Exec
import OwnSoundness.Sound

/-!
# What the generated fixture states

`ProgFixture.lean` is written by `crates/hirsel-core-ir/src/wf/own_proof.rs` from every body
of `crates/hirsel-core-ir/src/tests/own*.rs`, as `wf::own` sees it. Each body the model
can express is a `Prog`, its tables and acts read off the Rust checker, with the block
start states `solve` reached. For each such body:

* accepted by `wf::module`: those start states pass `validate`, so it is `Accepted`;
* rejected for a drop or use where a place may be dropped, or a drop of a view
  parameter's place: those start states fail the model's checks at the block the Rust
  names (`refuses`), and `exec` runs the body to a fault of the kind the Rust names, so
  it is not `Accepted` (`rejected_of_faults`);
* rejected for a walk of a `pointer` result that may be stale: as for a drop, with the
  fault `staleBorrow`;
* rejected for a drop of a view-derived place: those start states fail the model's checks
  at the block the Rust names. The machine has no fault for it.

The run to a fault is found by `witness`, an iterative-deepening search of `exec`. It is
not trusted: the kernel checks the run it returns.
-/

namespace Hirsel.CoreIR.Own

/-- A body that reaches a fault is not accepted. -/
theorem rejected {P : Prog} {k : Fault} (h : Reachable P (.fault k)) : ¬ Accepted P :=
  fun ha => sound ha k h

/-- A pairing state from its bits: 1 is `ZT`, 2 `ZF`, 4 `DT` and 8 `DF`. -/
def Bits.ofNat (n : Nat) : Bits := ⟨n.testBit 0, n.testBit 1, n.testBit 2, n.testBit 3⟩

/-- A block's start state as `solve` leaves it: `now` below `base`, the borrows in force,
the stale flag reads, each tracked place's view-derived bit, in `tracked` order, the
owners that may be consumed, and the pointers that may be stale. -/
structure Row where
  bits : List Nat
  lend : List Bool
  stale : List Bool
  derived : List Bool
  consumed : List Nat
  gone : List Nat

def Row.state (P : Prog) (r : Row) : AState :=
  ⟨fun x => .ofNat (r.bits.getD x 0), fun k => r.lend.getD k false,
    fun ri => r.stale.getD ri false,
    fun q => match P.tracked.findIdx? (· == q) with
      | some i => r.derived.getD i false
      | none => false,
    fun v => r.consumed.contains v, fun x => r.gone.contains x, none⟩

/-- `solve`'s start states; `none` for a block it does not reach. -/
def table (P : Prog) (rows : List (Option Row)) : Nat → Option AState := fun b =>
  (rows.getD b none).map (Row.state P)

/-- The tables pass `wf`, and block `bi` fails its checks from its start state. -/
def refuses (P : Prog) (start : Nat → Option AState) (bi : Nat) : Bool :=
  P.wf &&
    match P.blocks[bi]?, start bi with
    | some b, some s => !blockOk P s b
    | _, _ => false

/-- The moves that may change `c`: the instruction and its failure edge, or the
terminator's edges. -/
def moves (P : Prog) : Cfg → List Move
  | .run b pc _ =>
    match P.blocks[b]? with
    | none => []
    | some blk =>
      match blk.insts[pc]? with
      | some i => if i.fail.isSome then [.next, .fail] else [.next]
      | none =>
        match blk.term with
        | .flagBranch .. => [.next]
        | .other _ es => (List.range es.length).map .edge
  | _ => []

/-- A run of at most `d` moves from `c` to a fault in `ks`. -/
def search (P : Prog) (wr : Bool) (ks : List Fault) : Nat → Cfg → Option (List Move)
  | 0, _ => none
  | d + 1, c => (moves P c).findSome? fun m =>
    let c' := execMove P wr m c
    match c'.faultOf with
    | some k => if ks.contains k then some [m] else none
    | none => (search P wr ks d c').map (m :: ·)

/-- The shortest run from entry, of at most `fuel` moves, to a fault in `ks`, with each
flag holding `false` and then `true`. -/
def witness (P : Prog) (ks : List Fault) (fuel : Nat) : Option (Bool × List Move) :=
  [false, true].findSome? fun wr => (List.range fuel).findSome? fun d =>
    (search P wr ks (d + 1) (.run 0 0 (Store.entry P wr))).map (wr, ·)

/-- `witness` found a run, and `exec` along it faults with one of `ks`. -/
def faults (P : Prog) (ks : List Fault) (fuel : Nat) : Bool :=
  match witness P ks fuel with
  | some (wr, ms) =>
    match (exec P wr ms (.run 0 0 (Store.entry P wr))).faultOf with
    | some k => ks.contains k
    | none => false
  | none => false

theorem rejected_of_faults {P : Prog} {ks : List Fault} {fuel : Nat}
    (h : faults P ks fuel = true) : ¬ Accepted P := by
  unfold faults at h
  split at h
  · rename_i wr ms _
    split at h
    · rename_i k hk
      exact rejected (reach_of_exec wr ms hk)
    · cases h
  · cases h

/-- A body `faults` runs to the one fault `k` reaches `k`. -/
theorem reachable_of_faults {P : Prog} {k : Fault} {fuel : Nat}
    (h : faults P [k] fuel = true) : Reachable P (.fault k) := by
  unfold faults at h
  split at h
  · rename_i wr ms _
    split at h
    · rename_i k' hk
      have hk' : k' = k := by simpa using h
      subst hk'
      exact reach_of_exec wr ms hk
    · cases h
  · cases h

end Hirsel.CoreIR.Own
