import OwnSoundness.Drop
import OwnSoundness.Write

/-!
# Each act keeps the analysis state a description of the store

`act_sound`: when `apply`'s checks pass on a state that describes the store, the act does
not fault, and the state `apply` gives describes the store the act leaves.
-/

namespace Hirsel.CoreIR.Own

theorem flag_sound {P : Prog} {σ : Store} {s : AState} {f : Nat} {v : Option Bool} {b : Bool}
    (h : Abs P σ s) (hv : ∀ c, v = some c → b = c) :
    Abs P { σ with flag := fun g => if g == f then b else σ.flag g }
      (applyAct P s (.flag f v)) := by
  refine Abs.shift h (fun x b' _ hc => ?_) rfl rfl (fun k hk hl => h.loan k hk hl)
    (fun ri hr hst => ?_)
  · by_cases hg : P.guard x = some f
    · have hgb : (P.guard x == some f) = true := by rw [hg]; exact beq_self_eq_true _
      have hb : b' = b := by
        have := hc f hg
        simpa using this
      refine ⟨σ.flag f, fun f' hf' => ?_, fun hh => ?_, fun hd => ?_⟩
      · rw [hg] at hf'
        cases hf'
        rfl
      · simp only [applyAct]
        rw [ifPos hgb]
        exact Bits.flag_half hh (fun c hcv => hb ▸ hv c hcv)
      · simp only [applyAct]
        rw [ifPos hgb]
        exact Bits.flag_d hd (fun c hcv => hb ▸ hv c hcv)
    · have hgb : ¬ (P.guard x == some f) = true := by simpa using hg
      refine ⟨b', fun f' hf' => ?_, ?_, ?_⟩
      · have hne : f' ≠ f := fun he => hg (he ▸ hf')
        have := hc f' hf'
        simpa [hne] using this
      · simp only [applyAct]
        rw [ifNeg hgb]
        exact id
      · simp only [applyAct]
        rw [ifNeg hgb]
        exact id
  · simp only [applyAct, Bool.or_eq_false_iff] at hst
    have hf := reads_get hr
    have hne : ¬ (P.reads.getD ri 0 == f) = true := by
      intro he
      have h2 := hst.2
      rw [hf, beq_iff_eq.mp he] at h2
      simp at h2
    show σ.read ri = if (P.reads.getD ri 0 == f) = true then b else σ.flag (P.reads.getD ri 0)
    rw [ifNeg hne]
    exact h.fresh ri hr hst.1

theorem fresh_sound {P : Prog} {σ : Store} {s : AState} {ri : Nat} (h : Abs P σ s) :
    Abs P { σ with
        read := fun r => if r == ri then σ.flag (P.reads.getD ri 0) else σ.read r }
      (applyAct P s (.fresh ri)) := by
  refine Abs.shift h (fun x b _ hc => ⟨b, hc, id, id⟩) rfl rfl (fun k hk hl => h.loan k hk hl)
    (fun r hr hst => ?_)
  by_cases he : (r == ri) = true
  · show (if (r == ri) = true then σ.flag (P.reads.getD ri 0) else σ.read r) =
      σ.flag (P.reads.getD r 0)
    rw [ifPos he, beq_iff_eq.mp he]
  · have hst' : (if (r == ri) = true then false else s.stale r) = false := hst
    rw [ifNeg he] at hst'
    show (if (r == ri) = true then σ.flag (P.reads.getD ri 0) else σ.read r) =
      σ.flag (P.reads.getD r 0)
    rw [ifNeg he]
    exact h.fresh r hr hst'

theorem lend_sound {P : Prog} {σ : Store} {s : AState} {k : Nat} (h : Abs P σ s) :
    Abs P { σ with loan := fun j => j == k || σ.loan j } (applyAct P s (.lend k)) := by
  refine Abs.shift h (fun x b _ hc => ⟨b, hc, id, id⟩) rfl rfl (fun j hj hl => ?_)
    (fun ri hr hst => h.fresh ri hr hst)
  have hl' : (j == k || σ.loan j) = true := hl
  show (j == k || s.lend j) = true
  simp only [Bool.or_eq_true] at hl' ⊢
  exact hl'.imp id (h.loan j hj)

theorem contains_of_mem {l : List Nat} {x : Nat} (h : x ∈ l) : l.contains x = true := by
  simpa using h

theorem Heap.lt {P : Prog} {σ : Store} {s : AState} (h : Heap P σ s) {r : Nat}
    (hr : σ.ptr r ≠ .none) : r < P.refs.length :=
  Nat.lt_of_not_le fun hle => hr (h.out r hle)

theorem Heap.congr {P : Prog} {σ σ' : Store} {s s' : AState} (h : Heap P σ s)
    (hh : σ'.heap = σ.heap) (hv : σ'.val = σ.val) (hp : σ'.ptr = σ.ptr)
    (hc : ∀ v, v ∈ P.owned → s'.consumed v = false → s.consumed v = false)
    (hg : ∀ r, r < P.refs.length → s'.gone r = false → s.gone r = false) : Heap P σ' s' where
  gone := fun r hr => by
    rw [hp] at hr
    cases hs : s'.gone r
    · have := h.gone r hr
      rw [hg r (h.lt (by rw [hr]; exact nofun)) hs] at this
      cases this
    · rfl
  block := fun r b hr => by
    rw [hh]
    rw [hp] at hr
    exact h.block r b hr
  held := fun r b u hr hs hu hcu hvu => by
    rw [hp] at hr
    rw [hv] at hvu
    exact h.held r b u hr (hg r (h.lt (by rw [hr]; exact nofun)) hs) hu (hc u hu hcu) hvu
  slot := fun r sl hr hs => by
    rw [hp] at hr
    exact h.slot r sl hr (hg r (h.lt (by rw [hr]; exact nofun)) hs)
  out := fun r hr => by
    rw [hp]
    exact h.out r hr
  live := fun v ho hcv => by
    rw [hh, hv]
    exact h.live v ho (hc v ho hcv)
  uniq := fun u v b hu hv' hne hcu hcv hvu hvv => by
    rw [hv] at hvu hvv
    exact h.uniq u v b hu hv' hne (hc u hu hcu) (hc v hv' hcv) hvu hvv
  null := fun v hn => by
    rw [hv]
    exact h.null v hn

theorem Heap.le {P : Prog} {σ : Store} {s t : AState} (h : Heap P σ s)
    (hle : s.le P t = true) : Heap P σ t := by
  simp only [AState.le, Bool.and_eq_true, List.all_eq_true, Bool.or_eq_true,
    Bool.not_eq_true'] at hle
  refine h.congr rfl rfl rfl (fun v ho hc => ?_) fun r hr hg => ?_
  · rcases hle.1.1.2 v ho with h1 | h1
    · exact h1
    · rw [h1] at hc
      cases hc
  · rcases hle.1.2 r (List.mem_range.mpr hr) with h1 | h1
    · exact h1
    · rw [h1] at hg
      cases hg

theorem foldl_consumed {α : Type} {f : AState → α → AState}
    (hf : ∀ s a, (f s a).consumed = s.consumed) :
    ∀ (l : List α) (s : AState), (l.foldl f s).consumed = s.consumed
  | [], _ => rfl
  | a :: l, s => (foldl_consumed hf l (f s a)).trans (hf s a)

theorem dropBound_consumed (P : Prog) (s : AState) (q : Pl) (own : List Pl) :
    (dropBound P s q own).consumed = s.consumed := by
  unfold dropBound
  split <;> rfl

theorem dropName_consumed (P : Prog) (own : List Pl) (routed strong : Bool) (s : AState)
    (r : Pl) : (dropName P own routed strong s r).consumed = s.consumed := by
  unfold dropName
  split
  · dsimp only
    rw [foldl_consumed (fun s t => by split <;> first | rfl | exact rfl)]
    split
    · exact dropBound_consumed ..
    · rfl
  · rfl

/-- An act on places leaves the owners as they were. -/
theorem applyAct_consumed (P : Prog) (s : AState) (act : Act)
    (hown : ∀ v, act ≠ .consume v) (hdef : ∀ v, act ≠ .define v) :
    (applyAct P s act).consumed = s.consumed := by
  cases act with
  | drop a =>
    simp only [applyAct, applyDrop]
    rw [foldl_consumed (dropName_consumed P _ _ _),
      foldl_consumed (f := fun s t => dropPlace P s t true) (fun _ _ => rfl)]
  | write a =>
    simp only [applyAct, applyWrite]
    split
    · split <;> rfl
    · rfl
  | derive dest source =>
    simp only [applyAct, applyDerive]
    split <;> rfl
  | consume v => exact absurd rfl (hown v)
  | define v => exact absurd rfl (hdef v)
  | _ => rfl

theorem foldl_gone {α : Type} {f : AState → α → AState}
    (hf : ∀ s a, (f s a).gone = s.gone) :
    ∀ (l : List α) (s : AState), (l.foldl f s).gone = s.gone
  | [], _ => rfl
  | a :: l, s => (foldl_gone hf l (f s a)).trans (hf s a)

theorem dropName_gone (P : Prog) (own : List Pl) (routed strong : Bool) (s : AState)
    (r : Pl) : (dropName P own routed strong s r).gone = s.gone := by
  unfold dropName
  split
  · dsimp only
    rw [foldl_gone (fun s t => by split <;> first | rfl | exact rfl)]
    split
    · unfold dropBound
      split <;> rfl
    · rfl
  · rfl

/-- An act on places and owners leaves the stale pointers as they were. -/
theorem applyAct_gone (P : Prog) (s : AState) (act : Act)
    (hown : ∀ v, act ≠ .consume v) (hdead : ∀ slot, act ≠ .dead slot)
    (hpt : ∀ r t, act ≠ .point r t) :
    (applyAct P s act).gone = s.gone := by
  cases act with
  | drop a =>
    simp only [applyAct, applyDrop]
    rw [foldl_gone (dropName_gone P _ _ _),
      foldl_gone (f := fun s t => dropPlace P s t true) (fun _ _ => rfl)]
  | write a =>
    simp only [applyAct, applyWrite]
    split
    · split <;> rfl
    · rfl
  | derive dest source =>
    simp only [applyAct, applyDerive]
    split <;> rfl
  | consume v => exact absurd rfl (hown v)
  | dead slot => exact absurd rfl (hdead slot)
  | point r t => exact absurd rfl (hpt r t)
  | _ => rfl

theorem foldl_hole {α : Type} {f : AState → α → AState}
    (hf : ∀ s a, (f s a).hole = s.hole) :
    ∀ (l : List α) (s : AState), (l.foldl f s).hole = s.hole
  | [], _ => rfl
  | a :: l, s => (foldl_hole hf l (f s a)).trans (hf s a)

theorem dropName_hole (P : Prog) (own : List Pl) (routed strong : Bool) (s : AState)
    (r : Pl) : (dropName P own routed strong s r).hole = s.hole := by
  unfold dropName
  split
  · dsimp only
    rw [foldl_hole (fun s t => by split <;> first | rfl | exact rfl)]
    split
    · unfold dropBound
      split <;> rfl
    · rfl
  · rfl

/-- An act other than the ledger's own leaves the dead element as it was. -/
theorem applyAct_hole (P : Prog) (s : AState) (act : Act)
    (hh : ∀ p, act ≠ .hole p) (hf : ∀ p, act ≠ .fill p) :
    (applyAct P s act).hole = s.hole := by
  cases act with
  | drop a =>
    simp only [applyAct, applyDrop]
    rw [foldl_hole (dropName_hole P _ _ _),
      foldl_hole (f := fun s t => dropPlace P s t true) (fun _ _ => rfl)]
  | write a =>
    simp only [applyAct, applyWrite]
    split
    · split <;> rfl
    · rfl
  | derive dest source =>
    simp only [applyAct, applyDerive]
    split <;> rfl
  | hole p => exact absurd rfl (hh p)
  | fill p => exact absurd rfl (hf p)
  | _ => rfl

theorem Heap.keep {P : Prog} {σ σ' : Store} {s : AState} {act : Act} (h : Heap P σ s)
    (hh : σ'.heap = σ.heap) (hv : σ'.val = σ.val) (hp : σ'.ptr = σ.ptr)
    (hown : ∀ v, act ≠ .consume v) (hdef : ∀ v, act ≠ .define v)
    (hdead : ∀ slot, act ≠ .dead slot) (hpt : ∀ r t, act ≠ .point r t) :
    Heap P σ' (applyAct P s act) :=
  h.congr hh hv hp (fun v _ hc => by rwa [applyAct_consumed P s act hown hdef] at hc)
    fun r _ hg => by rwa [applyAct_gone P s act hown hdead hpt] at hg

theorem Store.revive_heap (P : Prog) (σ : Store) (y : Pl) :
    (σ.revive P y).heap = σ.heap ∧ (σ.revive P y).val = σ.val ∧
      (σ.revive P y).ptr = σ.ptr := by
  unfold Store.revive
  split <;> exact ⟨rfl, rfl, rfl⟩

/-- What an owner the analysis says is not consumed holds. -/
theorem Heap.holds {P : Prog} {σ : Store} {s : AState} {v : Nat} (h : Heap P σ s)
    (hc : checkAct P s (.consume v) = true) :
    σ.val v = .null ∨ ∃ b, σ.val v = .cap b ∧ σ.heap b = true ∧
      v ∈ P.owned ∧ s.consumed v = false := by
  simp only [checkAct] at hc
  by_cases ho : P.owned.contains v = true
  · rw [ifPos ho] at hc
    have ho' := List.elem_iff.mp ho
    have hcv : s.consumed v = false := by simpa using hc
    rcases h.live v ho' hcv with hn | ⟨b, hb, hh⟩
    · exact .inl hn
    · exact .inr ⟨b, hb, hh, ho', hcv⟩
  · rw [ifNeg ho] at hc
    exact .inl (h.null v (List.elem_iff.mp hc))

/-- An act went well: it did not fault, and `s'` describes the store it left and its
owners. -/
def Res.Good (P : Prog) (s' : AState) : Res → Prop
  | .ok σ' => Abs P σ' s' ∧ Heap P σ' s'
  | .fault _ => False

/-- A change of the dead element leaves the places as they were. -/
theorem Abs.hole {P : Prog} {σ : Store} {s : AState} (h : Abs P σ s) (x y : Option Pl) :
    Abs P { σ with hole := x } { s with hole := y } :=
  ⟨h.half, h.dead, h.loan, h.bound, h.join, h.fresh, h.binds, h.plain⟩

/-- A change of the dead element leaves the owners as they were. -/
theorem Heap.hole {P : Prog} {σ : Store} {s : AState} (h : Heap P σ s) (x y : Option Pl) :
    Heap P { σ with hole := x } { s with hole := y } :=
  ⟨h.live, h.uniq, h.null, h.gone, h.block, h.held, h.slot, h.out⟩

/-- One act keeps the dead element the analysis tracks the one the store holds. -/
theorem act_hole {P : Prog} {σ σ' : Store} {s : AState} {act : Act}
    (hho : σ.hole = s.hole) (hstep : ActStep P σ act (.ok σ')) :
    σ'.hole = (applyAct P s act).hole := by
  have keep : (∀ p, act ≠ .hole p) → (∀ p, act ≠ .fill p) → σ'.hole = σ.hole →
      σ'.hole = (applyAct P s act).hole := fun h1 h2 he => by
    rw [applyAct_hole P s act h1 h2, he, hho]
  cases hstep with
  | hole_ok _ => rfl
  | @fill_ok p hf =>
    show none = (if s.hole.all (fills p) then none else s.hole)
    rw [← hho, ifPos hf]
  | drop_ok _ _ hh => exact keep (fun _ => nofun) (fun _ => nofun) hh.hole
  | write _ hh _ =>
    refine keep (fun _ => nofun) (fun _ => nofun) ?_
    unfold Store.revive
    split
    · exact hh.hole
    · exact hh.hole
  | invalidate _ hh => exact keep (fun _ => nofun) (fun _ => nofun) hh.hole
  | «begin» hh => exact keep (fun _ => nofun) (fun _ => nofun) hh.hole
  | dead hh => exact keep (fun _ => nofun) (fun _ => nofun) hh.hole
  | _ => exact keep (fun _ => nofun) (fun _ => nofun) rfl

/-- An act on owners or pointers leaves the places as they were. -/
theorem Abs.own {P : Prog} {σ : Store} {s : AState} (h : Abs P σ s)
    (heap : Nat → Bool) (val : Nat → Val) (next : Nat) (ptr : Nat → Ptr)
    (consumed gone : Nat → Bool) :
    Abs P { σ with heap := heap, val := val, next := next, ptr := ptr }
      { s with consumed := consumed, gone := gone } :=
  Abs.shift h (fun _ b _ hc => ⟨b, hc, id, id⟩) rfl rfl (fun k hk hl => h.loan k hk hl)
    (fun ri hr hst => h.fresh ri hr hst)

/-- A consume ends the pointers into the block it gives up. -/
theorem heap_consume {P : Prog} {σ : Store} {s : AState} {v b : Nat} (hH : Heap P σ s)
    (hv : σ.val v = .cap b) (ho : v ∈ P.owned) (hcv : s.consumed v = false) :
    Heap P { σ with
        heap := fun c => if c == b then false else σ.heap c
        ptr := fun r => if σ.ptr r == .block b then .gone else σ.ptr r }
      (applyAct P s (.consume v)) where
  live := fun u hu hcu => by
    simp only [applyAct, Bool.or_eq_false_iff] at hcu
    have hne : u ≠ v := fun he => by simp [he] at hcu
    rcases hH.live u hu hcu.2 with hn | ⟨b', hb', hh⟩
    · exact .inl hn
    · refine .inr ⟨b', hb', ?_⟩
      show (if b' == b then false else σ.heap b') = true
      have : ¬ (b' == b) = true := fun he => by
        rw [beq_iff_eq.mp he] at hb'
        exact hH.uniq u v b hu ho hne hcu.2 hcv hb' hv
      rw [ifNeg this]
      exact hh
  uniq := fun u w b' hu hw hne hcu hcw => by
    simp only [applyAct, Bool.or_eq_false_iff] at hcu hcw
    exact hH.uniq u w b' hu hw hne hcu.2 hcw.2
  null := fun u hn => hH.null u hn
  gone := fun r hr => by
    show (s.gone r || (P.refs.getD r []).contains (.owner v)) = true
    by_cases hb : (σ.ptr r == .block b) = true
    · cases hg : s.gone r
      · rw [Bool.false_or]
        exact hH.held r b v (beq_iff_eq.mp hb) hg ho hcv hv
      · rfl
    · have hr' : σ.ptr r = .gone := by simpa [hb] using hr
      rw [hH.gone r hr', Bool.true_or]
  block := fun r c hr => by
    show (if c == b then false else σ.heap c) = true
    by_cases hb : (σ.ptr r == .block b) = true
    · simp [hb] at hr
    · have hr' : σ.ptr r = .block c := by simpa [hb] using hr
      have hcb : ¬ (c == b) = true := fun he => hb (by rw [hr', beq_iff_eq.mp he]; exact beq_self_eq_true _)
      rw [ifNeg hcb]
      exact hH.block r c hr'
  held := fun r c u hr hg hu hcu hvu => by
    simp only [applyAct, Bool.or_eq_false_iff] at hg hcu
    have hr' : σ.ptr r = .block c := by
      by_cases hb : (σ.ptr r == .block b) = true
      · simp [hb] at hr
      · simpa [hb] using hr
    exact hH.held r c u hr' hg.1 hu hcu.2 hvu
  slot := fun r sl hr hg => by
    simp only [applyAct, Bool.or_eq_false_iff] at hg
    have hr' : σ.ptr r = .slot sl := by
      by_cases hb : (σ.ptr r == .block b) = true
      · simp [hb] at hr
      · simpa [hb] using hr
    exact hH.slot r sl hr' hg.1
  out := fun r hr => by
    show (if σ.ptr r == .block b then .gone else σ.ptr r) = .none
    rw [hH.out r hr]
    rfl

/-- A `dead` ends the pointers into the slot. -/
theorem heap_dead {P : Prog} {σ σ' : Store} {s : AState} {slot : Nat} (hH : Heap P σ s)
    (hh : σ'.heap = σ.heap) (hv : σ'.val = σ.val) (hp : σ'.ptr = σ.ptr) (loan : Nat → Bool) :
    Heap P { σ' with
        loan := loan
        ptr := fun r => if σ'.ptr r == .slot slot then .gone else σ'.ptr r }
      (applyAct P s (.dead slot)) := by
  have hH' : Heap P σ' (applySlot P s slot Bits.drops) :=
    hH.congr hh hv hp (fun _ _ hc => hc) fun _ _ hg => hg
  rw [hp]
  exact {
    live := fun u hu hcu => by rw [hh, hv]; exact hH.live u hu hcu
    uniq := fun u w b hu hw hne hcu hcw hvu hvw => by
      rw [hv] at hvu hvw
      exact hH.uniq u w b hu hw hne hcu hcw hvu hvw
    null := fun u hn => by rw [hv]; exact hH.null u hn
    gone := fun r hr => by
      show (s.gone r || (P.refs.getD r []).contains (.slot slot)) = true
      by_cases hb : (σ.ptr r == .slot slot) = true
      · cases hg : s.gone r
        · rw [Bool.false_or]
          exact hH.slot r slot (beq_iff_eq.mp hb) hg
        · rfl
      · have hr' : σ.ptr r = .gone := by simpa [hb] using hr
        rw [hH.gone r hr', Bool.true_or]
    block := fun r c hr => by
      rw [hh]
      by_cases hb : (σ.ptr r == .slot slot) = true
      · simp [hb] at hr
      · exact hH.block r c (by simpa [hb] using hr)
    held := fun r c u hr hg hu hcu hvu => by
      simp only [applyAct, Bool.or_eq_false_iff] at hg
      rw [hv] at hvu
      have hr' : σ.ptr r = .block c := by
        by_cases hb : (σ.ptr r == .slot slot) = true
        · simp [hb] at hr
        · simpa [hb] using hr
      exact hH.held r c u hr' hg.1 hu hcu hvu
    slot := fun r sl hr hg => by
      simp only [applyAct, Bool.or_eq_false_iff] at hg
      have hr' : σ.ptr r = .slot sl := by
        by_cases hb : (σ.ptr r == .slot slot) = true
        · simp [hb] at hr
        · simpa [hb] using hr
      exact hH.slot r sl hr' hg.1
    out := fun r hr => by
      show (if σ.ptr r == .slot slot then .gone else σ.ptr r) = .none
      rw [hH.out r hr]
      rfl }

/-- A pointer made into what an owner or slot holds. -/
theorem heap_point {P : Prog} {σ : Store} {s : AState} {r : Nat} {t : Tgt} (hH : Heap P σ s)
    (hr : r < P.refs.length) (ht : (P.refs.getD r []).contains t = true) :
    Heap P { σ with ptr := fun x => if x == r then σ.aim t else σ.ptr x }
      (applyAct P s (.point r t)) where
  live := hH.live
  uniq := hH.uniq
  null := hH.null
  gone := fun x hx => by
    show (if x == r then P.stillborn s t else s.gone x) = true
    by_cases he : (x == r) = true
    · rw [ifPos he]
      have hx' : σ.aim t = .gone := by simpa [he] using hx
      cases t with
      | slot _ => cases hx'
      | owner v =>
        simp only [Store.aim] at hx'
        show (!P.owned.contains v || s.consumed v) = true
        cases hvv : σ.val v with
        | null => rw [hvv] at hx'; cases hx'
        | none => rw [hvv] at hx'; cases hx'
        | cap b =>
          rw [hvv] at hx'
          cases hhb : σ.heap b
          · cases ho : P.owned.contains v
            · rfl
            · cases hcv : s.consumed v
              · rcases hH.live v (List.elem_iff.mp ho) hcv with hn | ⟨b', hb', hh⟩
                · rw [hvv] at hn; cases hn
                · rw [hvv] at hb'
                  cases hb'
                  rw [hhb] at hh
                  cases hh
              · simp
          · simp [hhb] at hx'
    · rw [ifNeg he]
      exact hH.gone x (by simpa [he] using hx)
  block := fun x c hx => by
    by_cases he : (x == r) = true
    · have hx' : σ.aim t = .block c := by simpa [he] using hx
      cases t with
      | slot _ => cases hx'
      | owner v =>
        simp only [Store.aim] at hx'
        cases hvv : σ.val v with
        | null => rw [hvv] at hx'; cases hx'
        | none => rw [hvv] at hx'; cases hx'
        | cap b =>
          rw [hvv] at hx'
          cases hhb : σ.heap b
          · simp [hhb] at hx'
          · simp [hhb] at hx'
            exact hx' ▸ hhb
    · exact hH.block x c (by simpa [he] using hx)
  held := fun x c u hx hg hu hcu hvu => by
    by_cases he : (x == r) = true
    · have hx' : σ.aim t = .block c := by simpa [he] using hx
      have hg' : P.stillborn s t = false := by simpa [applyAct, beq_iff_eq.mp he] using hg
      rw [beq_iff_eq.mp he]
      cases t with
      | slot _ => cases hx'
      | owner v =>
        simp only [Prog.stillborn, Bool.or_eq_false_iff, Bool.not_eq_false'] at hg'
        simp only [Store.aim] at hx'
        cases hvv : σ.val v with
        | null => rw [hvv] at hx'; cases hx'
        | none => rw [hvv] at hx'; cases hx'
        | cap b =>
          rw [hvv] at hx'
          have hbc : b = c := by
            cases hhb : σ.heap b
            · simp [hhb] at hx'
            · simpa [hhb] using hx'
          subst hbc
          have huv : u = v := by
            refine Classical.byContradiction fun hne => ?_
            exact hH.uniq u v b hu (List.elem_iff.mp hg'.1) hne hcu hg'.2 hvu hvv
          subst huv
          exact ht
    · exact hH.held x c u (by simpa [he] using hx) (by simpa [applyAct, show x ≠ r by simpa using he] using hg) hu hcu hvu
  slot := fun x sl hx hg => by
    by_cases he : (x == r) = true
    · have hx' : σ.aim t = .slot sl := by simpa [he] using hx
      rw [beq_iff_eq.mp he]
      cases t with
      | slot s' =>
        simp only [Store.aim] at hx'
        cases hx'
        exact ht
      | owner v =>
        simp only [Store.aim] at hx'
        cases hvv : σ.val v with
        | null => rw [hvv] at hx'; cases hx'
        | none => rw [hvv] at hx'; cases hx'
        | cap b =>
          rw [hvv] at hx'
          cases hhb : σ.heap b <;> simp [hhb] at hx'
    · exact hH.slot x sl (by simpa [he] using hx) (by simpa [applyAct, show x ≠ r by simpa using he] using hg)
  out := fun x hx => by
    have he : ¬ (x == r) = true := fun he => by
      rw [beq_iff_eq.mp he] at hx
      omega
    show (if x == r then σ.aim t else σ.ptr x) = .none
    rw [ifNeg he]
    exact hH.out x hx

theorem act_sound {P : Prog} {σ : Store} {s : AState} {act : Act} {res : Res}
    (hwf : P.wf = true) (hact : act ∈ P.allActs) (h : Abs P σ s) (hH : Heap P σ s)
    (hho : σ.hole = s.hole) (hc : checkAct P s act = true) (hstep : ActStep P σ act res) :
    res.Good P (applyAct P s act) := by
  have hwa := ((wf_iff P).mp hwf).2.2.1 act hact
  have hw : ∀ a, (act = .use a ∨ act = .drop a ∨ act = .write a ∨ act = .invalidate a) →
      P.wfAddr a = true := fun a ha => ((wf_iff P).mp hwf).2.2.2.1 a (mem_addrs hact ha)
  cases hstep with
  | consume_null hv =>
    refine ⟨h.own σ.heap σ.val σ.next σ.ptr _ _, hH.congr rfl rfl rfl (fun u _ hu => ?_)
      fun r _ hg => ?_⟩
    · simp only [applyAct, Bool.or_eq_false_iff] at hu
      exact hu.2
    · simp only [applyAct, Bool.or_eq_false_iff] at hg
      exact hg.1
  | consume_none hv =>
    rcases hH.holds hc with hn | ⟨b, hb, _⟩
    · rw [hv] at hn
      cases hn
    · rw [hv] at hb
      cases hb
  | consume_dead hv hd =>
    rcases hH.holds hc with hn | ⟨b, hb, hh, _⟩
    · rw [hv] at hn
      cases hn
    · rw [hv] at hb
      cases hb
      rw [hd] at hh
      cases hh
  | @consume v b hv hb =>
    refine ⟨h.own _ σ.val σ.next _ _ _, ?_⟩
    rcases hH.holds hc with hn | ⟨b', hb', _, ho, hcv⟩
    · rw [hv] at hn
      cases hn
    · rw [hv] at hb'
      cases hb'
      exact heap_consume hH hv ho hcv
  | @define v hn =>
    simp only [checkAct, Bool.and_eq_true, Bool.not_eq_true'] at hc
    have hvo : v ∈ P.owned := List.elem_iff.mp hc.1
    refine ⟨h.own _ _ _ σ.ptr _ s.gone, ?_⟩
    have hval : ∀ x, ({ σ with
          heap := fun c => c == σ.next || σ.heap c
          val := fun x => if x == v then .cap σ.next else σ.val x
          next := σ.next + 1 } : Store).val x = if x == v then .cap σ.next else σ.val x :=
      fun _ => rfl
    have hcon : ∀ x, (applyAct P s (.define v)).consumed x = (x != v && s.consumed x) :=
      fun _ => rfl
    refine ⟨fun u hu hcu => ?_, fun u w b hu hw hne hcu hcw hvu hvw => ?_, fun u hu => ?_,
      hH.gone, fun r c hr => ?_, fun r c u hr hg hu hcu hvu => ?_, hH.slot, hH.out⟩
    · rw [hval]
      by_cases he : (u == v) = true
      · rw [ifPos he]
        exact .inr ⟨σ.next, rfl, by simp⟩
      · rw [ifNeg he]
        rw [hcon] at hcu
        simp only [bne, he, Bool.not_false, Bool.true_and] at hcu
        rcases hH.live u hu hcu with hn' | ⟨b, hb, hh⟩
        · exact .inl hn'
        · exact .inr ⟨b, hb, by simp [hh]⟩
    · rw [hval] at hvu hvw
      rw [hcon] at hcu hcw
      -- the new block is held by no one else
      have fresh : ∀ x, x ∈ P.owned → (x == v) = false → s.consumed x = false →
          σ.val x ≠ .cap σ.next := fun x hx _ hcx he => by
        rcases hH.live x hx hcx with hn' | ⟨b', hb', hh⟩
        · rw [hn'] at he
          cases he
        · rw [he] at hb'
          cases hb'
          rw [hn] at hh
          cases hh
      by_cases hu' : (u == v) = true
      · have hw' : (w == v) = false := by
          rw [beq_iff_eq] at hu'
          cases hwv : (w == v)
          · rfl
          · exact absurd (hu'.trans (beq_iff_eq.mp hwv).symm) hne
        rw [ifPos hu'] at hvu
        rw [ifNeg (by simp [hw'])] at hvw
        simp only [bne, hw', Bool.not_false, Bool.true_and] at hcw
        cases hvu
        exact fresh w hw hw' hcw hvw
      · have hu'' : (u == v) = false := by simpa using hu'
        rw [ifNeg hu'] at hvu
        simp only [bne, hu'', Bool.not_false, Bool.true_and] at hcu
        by_cases hw' : (w == v) = true
        · rw [ifPos hw'] at hvw
          cases hvw
          exact fresh u hu hu'' hcu hvu
        · have hw'' : (w == v) = false := by simpa using hw'
          rw [ifNeg hw'] at hvw
          simp only [bne, hw'', Bool.not_false, Bool.true_and] at hcw
          exact hH.uniq u w b hu hw hne hcu hcw hvu hvw
    · rw [hval]
      have : ¬ (u == v) = true := fun he => by
        rw [beq_iff_eq.mp he] at hu
        rw [contains_of_mem hu] at hc
        cases hc.2
      rw [ifNeg this]
      exact hH.null u hu
    · show (c == σ.next || σ.heap c) = true
      rw [hH.block r c hr, Bool.or_true]
    · rw [hval] at hvu
      rw [hcon] at hcu
      by_cases he : (u == v) = true
      · rw [ifPos he] at hvu
        cases hvu
        have := hH.block r _ hr
        rw [hn] at this
        cases this
      · rw [ifNeg he] at hvu
        have hu'' : (u == v) = false := by simpa using he
        simp only [bne, hu'', Bool.not_false, Bool.true_and] at hcu
        exact hH.held r c u hr hg hu hcu hvu
  | @point r t =>
    have ⟨hr, ht⟩ : r < P.refs.length ∧ (P.refs.getD r []).contains t = true := by
      simpa [Prog.wfAct] using hwa
    exact ⟨h.own σ.heap σ.val σ.next _ s.consumed _, heap_point hH hr ht⟩
  | live_ok _ => exact ⟨h, hH⟩
  | live_gone hp =>
    simp only [checkAct, hH.gone _ hp] at hc
    cases hc
  | use_ok => exact ⟨h, hH.keep rfl rfl rfl (fun _ => nofun) (fun _ => nofun)
      (fun _ => nofun) (fun _ _ => nofun)⟩
  | use_dropped hd hin hp =>
    obtain ⟨q, hq, hm⟩ := stuck h (hw _ (Or.inl rfl)) hd hin (by rw [hp]; exact fun hl => nomatch hl)
    have := List.all_eq_true.mp hc q hq
    rw [hm] at this
    cases this
  | use_dangling hd hin hp =>
    obtain ⟨q, hq, hm⟩ := stuck h (hw _ (Or.inl rfl)) hd hin (by rw [hp]; exact fun hl => nomatch hl)
    have := List.all_eq_true.mp hc q hq
    rw [hm] at this
    cases this
  | drop_view hd hv =>
    simp only [checkAct, Bool.and_eq_true, List.all_eq_true] at hc
    have := hc.1.1 _ (den_names h (hw _ (Or.inr (Or.inl rfl))) hd)
    rw [hv] at this
    cases this
  | drop_dropped hd hin hp =>
    simp only [checkAct, Bool.and_eq_true, List.all_eq_true] at hc
    obtain ⟨q, hq, hm⟩ := stuck h (hw _ (Or.inr (Or.inl rfl))) hd hin
      (by rw [hp]; exact fun hl => nomatch hl)
    have := hc.1.2 q hq
    rw [hm] at this
    cases this
  | drop_dangling hd hin hp =>
    simp only [checkAct, Bool.and_eq_true, List.all_eq_true] at hc
    obtain ⟨q, hq, hm⟩ := stuck h (hw _ (Or.inr (Or.inl rfl))) hd hin
      (by rw [hp]; exact fun hl => nomatch hl)
    have := hc.1.2 q hq
    rw [hm] at this
    cases this
  | drop_none _ =>
    exact ⟨h.grow (applyDrop_sub P s _), hH.keep rfl rfl rfl (fun _ => nofun) (fun _ => nofun)
      (fun _ => nofun) (fun _ _ => nofun)⟩
  | drop_cut _ _ =>
    exact ⟨h.grow (applyDrop_sub P s _), hH.keep rfl rfl rfl (fun _ => nofun) (fun _ => nofun)
      (fun _ => nofun) (fun _ _ => nofun)⟩
  | drop_ok hd hcut hh =>
    exact ⟨drop_sound hwf hwa (hw _ (Or.inr (Or.inl rfl))) h hd hcut hh,
      hH.keep hh.heap hh.val hh.ptr (fun _ => nofun) (fun _ => nofun)
        (fun _ => nofun) (fun _ _ => nofun)⟩
  | write_none hd =>
    exact ⟨write_none_sound hwf (hw _ (Or.inr (Or.inr (Or.inl rfl)))) h hd,
      hH.keep rfl rfl rfl (fun _ => nofun) (fun _ => nofun)
      (fun _ => nofun) (fun _ _ => nofun)⟩
  | @write σ' a y fl hd hh hfl =>
    have hr := Store.revive_heap P { σ' with flag := fl } y
    exact ⟨write_sound hwf (hw _ (Or.inr (Or.inr (Or.inl rfl)))) h hd hh hfl,
      hH.keep (hr.1.trans hh.heap) (hr.2.1.trans hh.val) (hr.2.2.trans hh.ptr) (fun _ => nofun)
        (fun _ => nofun) (fun _ => nofun) (fun _ _ => nofun)⟩
  | invalidate_none _ =>
    exact ⟨h.grow (invalidate_sub ..), hH.keep rfl rfl rfl (fun _ => nofun) (fun _ => nofun)
      (fun _ => nofun) (fun _ _ => nofun)⟩
  | invalidate hd hh =>
    exact ⟨hung_views hwf h
      (rewrites_of (den_names h (hw _ (Or.inr (Or.inr (Or.inr rfl)))) hd)) hh,
      hH.keep hh.heap hh.val hh.ptr (fun _ => nofun) (fun _ => nofun)
        (fun _ => nofun) (fun _ _ => nofun)⟩
  | «begin» hh =>
    exact ⟨begin_sound hwf (of_decide_eq_true hwa) h hh,
      hH.keep hh.heap hh.val hh.ptr (fun _ => nofun) (fun _ => nofun)
        (fun _ => nofun) (fun _ _ => nofun)⟩
  | @dead σ' slot hh =>
    have hA := dead_sound hwf (of_decide_eq_true hwa) h hh
    exact ⟨Abs.own hA σ'.heap σ'.val σ'.next _ _ _, heap_dead hH hh.heap hh.val hh.ptr _⟩
  | flag hv => exact ⟨flag_sound h hv, hH.keep rfl rfl rfl (fun _ => nofun) (fun _ => nofun)
      (fun _ => nofun) (fun _ _ => nofun)⟩
  | fresh => exact ⟨fresh_sound h, hH.keep rfl rfl rfl (fun _ => nofun) (fun _ => nofun)
      (fun _ => nofun) (fun _ _ => nofun)⟩
  | lend => exact ⟨lend_sound h, hH.keep rfl rfl rfl (fun _ => nofun) (fun _ => nofun)
      (fun _ => nofun) (fun _ _ => nofun)⟩
  | derive =>
    refine ⟨?_, hH.keep rfl rfl rfl (fun _ => nofun) (fun _ => nofun)
      (fun _ => nofun) (fun _ _ => nofun)⟩
    simp only [applyAct, applyDerive]
    split
    · exact h.grow (Sub.of_bits (fun _ _ => ⟨id, id⟩) (fun _ => id) (fun _ => id))
    · exact h
  | hole_ok _ => exact ⟨h.hole _ _, hH.hole _ _⟩
  | fill_ok _ => exact ⟨h.hole _ _, hH.hole _ _⟩
  | reach_ok _ | sealed_ok _ | guard_ok => exact ⟨h, hH⟩
  | hole_dead hs | sealed_dead hs =>
    simp only [checkAct] at hc
    rw [← hho, hs] at hc
    cases hc
  | fill_dead hs | reach_dead hs =>
    simp only [checkAct] at hc
    rw [← hho, hs] at hc
    cases hc
  | guard_dead => cases hc

/-- The acts of an instruction, in order. -/
theorem acts_sound {P : Prog} (hwf : P.wf = true) {acts : List Act} {σ : Store} {s : AState}
    {res : Res} (hall : ∀ a, a ∈ acts → a ∈ P.allActs) (h : Abs P σ s) (hH : Heap P σ s)
    (hho : σ.hole = s.hole) (hc : checkActs P s acts = true) (hstep : ActsStep P σ acts res) :
    res.Good P (applyActs P s acts) := by
  induction hstep generalizing s with
  | nil => exact ⟨h, hH⟩
  | cons h1 _ ih =>
    simp only [checkActs, Bool.and_eq_true] at hc
    have ⟨h', hH'⟩ := act_sound hwf (hall _ (List.mem_cons_self ..)) h hH hho hc.1 h1
    exact ih (fun a ha => hall a (List.mem_cons_of_mem _ ha)) h' hH' (act_hole hho h1) hc.2
  | fault h1 =>
    simp only [checkActs, Bool.and_eq_true] at hc
    exact act_sound hwf (hall _ (List.mem_cons_self ..)) h hH hho hc.1 h1

/-- The acts of an instruction keep the dead element the analysis tracks the store's. -/
theorem acts_hole {P : Prog} {acts : List Act} {σ σ' : Store} {s : AState}
    (hho : σ.hole = s.hole) (hstep : ActsStep P σ acts (.ok σ')) :
    σ'.hole = (applyActs P s acts).hole := by
  generalize hr : (Res.ok σ' : Res) = r at hstep
  induction hstep generalizing s with
  | nil => cases hr; exact hho
  | cons h1 _ ih => exact ih (act_hole hho h1) hr
  | fault _ => cases hr

end Hirsel.CoreIR.Own
