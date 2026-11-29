import Generated.Register

namespace RegisterProofs
open Hirsel store.history

/-- Without an origin frame, readback must have the length of the prepared base. -/
theorem claim_rejects_different_length (candidate observed : Bytes) (saved : Vector UInt8 48)
    (h : list.len observed ≠ list.len candidate) :
    history_claim_same candidate saved none observed = .ok false := by
  simp [history_claim_same, Hirsel.orElse, h, bind, Except.bind, pure, Except.pure]

/-- With a saved origin, readback must include the 65-byte frame after the prepared base. -/
theorem claim_rejects_different_origin_length (candidate observed : Bytes)
    (saved : Vector UInt8 48) (origin : Vector UInt8 65) (expected : UInt64)
    (add : int.checked_add (list.len candidate) 65 = some expected)
    (h : (list.len observed).toNat ≠ (list.len candidate).toNat + 65) :
    history_claim_same candidate saved (some origin) observed = .ok false := by
  have ne : list.len observed ≠ expected := by
    intro eq
    apply h
    rw [eq]
    exact int.checked_add_u64 add
  simp [history_claim_same, Hirsel.checkedAdd, add, Hirsel.orElse, ne,
    bind, Except.bind, pure, Except.pure]

/-- The first eight bytes come from the prepared candidate. -/
theorem claim_rejects_changed_prefix (candidate observed : Bytes) (saved : Vector UInt8 48)
    (before after : Bytes) (length : list.len observed = list.len candidate)
    (hc : list.slice candidate 0 8 = .ok before)
    (ho : list.slice observed 0 8 = .ok after)
    (changed : after ≠ before) :
    history_claim_same candidate saved none observed = .ok false := by
  simp [history_claim_same, Hirsel.orElse, length, ho, hc, changed, bind, Except.bind, pure, Except.pure]

#print axioms claim_rejects_different_length
#print axioms claim_rejects_different_origin_length
#print axioms claim_rejects_changed_prefix

end RegisterProofs
