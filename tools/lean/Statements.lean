import TriggersProofs
import OMapProofs
import RegisterProofs

/-!
The statements of the headline theorems `README.md` presents. Each `example` restates a
theorem's full type and proves it by that theorem, so weakening a statement or removing the
theorem fails `lake build`; the axiom audit in `check.py` does not catch a weaker statement
that rests on the same axioms. Change a statement here only together with the theorem.
-/

open Hirsel

section Triggers
open runner.triggers Hirsel.store

example (a : Attempt) (tx : T) (row : SubRow)
    (h : tx.data.rows.get a.id = some row) (hne : row.attempt ≠ a.number) :
    run (fence Tables.handle a) tx = (.ok (.error .StaleAttempt), tx) :=
  fence_stale a tx row h hne

example (a : Attempt) (t : Terminal) (tx : T) (row : SubRow)
    (h : tx.data.rows.get a.id = some row) (hne : row.attempt ≠ a.number) :
    run (finish Tables.handle a t) tx = (.ok (.error .StaleAttempt), tx) :=
  finish_stale a t tx row h hne

example (a : Attempt) (step : UInt64) (x y : Bytes) (tx : T) (row : SubRow)
    (h : tx.data.rows.get a.id = some row) (hne : row.attempt ≠ a.number) :
    run (hold Tables.handle a step x y) tx = (.ok (.error .StaleAttempt), tx) :=
  hold_stale a step x y tx row h hne

example (p : Pending) (rev : Bytes) (tx tx' : T) (a : Attempt)
    (h : run (start Tables.handle p rev) tx = (.ok (.ok (.Body a)), tx')) :
    ∃ row, tx.data.rows.get p.id = some row ∧ a.number.toNat = row.attempt.toNat + 1 ∧
      tx'.data.rows.get p.id = some { row with
        attempt := a.number
        state := .Running
        revision := (if row.attempt = 0 then rev else row.revision) } :=
  start_issues_next p rev tx tx' a h

example {d v d' v'} (h0 : History Tables.Data.empty 0 d v)
    (h : History d v d' v') {id : Id} {t : Terminal} (ho : d.outcomes.get id = some t) :
    d'.outcomes.get id = some t :=
  terminal_never_changes h0 h ho

end Triggers

section OMap
open std.omap

example (m : OMap K V) (history : List Unit) :
    history.foldl (fun version _ => snapshot version) m = m :=
  OMapProofs.snapshot_history m history

end OMap

section Register
open store.history

example (candidate observed : Bytes) (saved : Vector UInt8 48)
    (h : list.len observed ≠ list.len candidate) :
    history_claim_same candidate saved none observed = .ok false :=
  RegisterProofs.claim_rejects_different_length candidate observed saved h

example (candidate observed : Bytes) (saved : Vector UInt8 48) (origin : Vector UInt8 65)
    (expected : UInt64) (add : int.checked_add (list.len candidate) 65 = some expected)
    (h : (list.len observed).toNat ≠ (list.len candidate).toNat + 65) :
    history_claim_same candidate saved (some origin) observed = .ok false :=
  RegisterProofs.claim_rejects_different_origin_length candidate observed saved origin expected
    add h

example (candidate observed : Bytes) (saved : Vector UInt8 48) (before after : Bytes)
    (length : list.len observed = list.len candidate)
    (hc : list.slice candidate 0 8 = .ok before)
    (ho : list.slice observed 0 8 = .ok after)
    (changed : after ≠ before) :
    history_claim_same candidate saved none observed = .ok false :=
  RegisterProofs.claim_rejects_changed_prefix candidate observed saved before after length hc ho
    changed

end Register
