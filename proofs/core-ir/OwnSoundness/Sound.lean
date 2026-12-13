import OwnSoundness.Acts
import OwnSoundness.Edge

/-!
# Soundness

A body `wf::own` accepts reaches no fault: no double drop (R1), no use after a drop (R2),
no drop of a view (R3), no use of a dangling view (OWN-20). The theorems take no
hypothesis besides `Accepted`.
-/

namespace Hirsel.CoreIR.Own

theorem mem_allActs_inst {P : Prog} {b pc : Nat} {blk : Block} {i : Inst} {a : Act}
    (hb : P.blocks[b]? = some blk) (hi : blk.insts[pc]? = some i) (ha : a ∈ i.acts) :
    a ∈ P.allActs := by
  unfold Prog.allActs
  rw [List.mem_flatMap]
  refine ⟨blk, List.mem_of_getElem? hb, ?_⟩
  rw [List.mem_append]
  left
  rw [List.mem_flatMap]
  exact ⟨i, List.mem_of_getElem? hi, ha⟩

theorem mem_allActs_term {P : Prog} {b : Nat} {blk : Block} {pre : List Act}
    {edges : List Edge} {a : Act} (hb : P.blocks[b]? = some blk)
    (ht : blk.term = .other pre edges) (ha : a ∈ pre) : a ∈ P.allActs := by
  unfold Prog.allActs
  rw [List.mem_flatMap]
  refine ⟨blk, List.mem_of_getElem? hb, ?_⟩
  rw [List.mem_append]
  right
  rw [ht]
  exact ha

theorem mem_allEdges {P : Prog} {b : Nat} {blk : Block} {e : Edge}
    (hb : P.blocks[b]? = some blk) (he : e ∈ blk.term.edges) : e ∈ P.allEdges :=
  List.mem_flatMap.mpr ⟨blk, List.mem_of_getElem? hb, he⟩

theorem applyInsts_take_succ {P : Prog} {s : AState} {insts : List Inst} {pc : Nat} {i : Inst}
    (h : insts[pc]? = some i) :
    applyInsts P s (insts.take (pc + 1)) =
      applyActs P (applyInsts P s (insts.take pc)) i.acts := by
  rw [List.take_add_one, h]
  simp only [applyInsts, Option.toList_some, List.foldl_append, List.foldl_cons, List.foldl_nil]

theorem instsOk_at {P : Prog} : ∀ (insts : List Inst) (s : AState) (pc : Nat) (i : Inst),
    instsOk P s insts = true → insts[pc]? = some i →
    checkActs P (applyInsts P s (insts.take pc)) i.acts = true
  | [], _, _, _, _, h => by simp at h
  | j :: insts, s, 0, i, hok, h => by
    simp only [List.getElem?_cons_zero, Option.some.injEq] at h
    subst h
    simp only [instsOk, Bool.and_eq_true] at hok
    exact hok.1
  | j :: insts, s, pc + 1, i, hok, h => by
    simp only [List.getElem?_cons_succ] at h
    simp only [instsOk, Bool.and_eq_true] at hok
    exact instsOk_at insts _ pc i hok.2 h

theorem failOuts_at {P : Prog} : ∀ (insts : List Inst) (s : AState) (pc : Nat) (i : Inst)
    (t : Nat), insts[pc]? = some i → i.fail = some t →
    (t, if i.isDrop then applyActs P (applyInsts P s (insts.take pc)) i.acts
        else applyInsts P s (insts.take pc)) ∈ failOuts P s insts
  | [], _, _, _, _, h, _ => by simp at h
  | j :: insts, s, 0, i, t, h, hf => by
    simp only [List.getElem?_cons_zero, Option.some.injEq] at h
    subst h
    simp only [failOuts, hf, List.mem_append]
    left
    exact List.mem_singleton.mpr rfl
  | j :: insts, s, pc + 1, i, t, h, hf => by
    simp only [List.getElem?_cons_succ] at h
    simp only [failOuts, List.mem_append]
    right
    exact failOuts_at insts _ pc i t h hf

theorem validate_wf {P : Prog} {start : Nat → Option AState} (h : validate P start = true) :
    P.wf = true := by
  unfold validate at h
  simp only [Bool.and_eq_true] at h
  exact h.1.1

theorem validate_entry {P : Prog} {start : Nat → Option AState} (h : validate P start = true) :
    ∃ s, start 0 = some s ∧ AState.init.le P s = true := by
  unfold validate at h
  simp only [Bool.and_eq_true] at h
  cases hs : start 0 with
  | none => simp [hs] at h
  | some s => exact ⟨s, rfl, by simpa [hs] using h.1.2⟩

/-- A reached block passes with its start state, and every state it sends is in its
target's start state: the entry block's too. -/
theorem validate_block {P : Prog} {start : Nat → Option AState} {b : Nat} {blk : Block}
    {s : AState} (h : validate P start = true) (hb : P.blocks[b]? = some blk)
    (hs : start b = some s) :
    blockOk P s blk = true ∧ ∀ t s', (t, s') ∈ blockOuts P s blk →
      ∃ s'', start t = some s'' ∧ s'.le P s'' = true := by
  unfold validate at h
  simp only [Bool.and_eq_true, List.all_eq_true, List.mem_range] at h
  obtain ⟨hlt, _⟩ := List.getElem?_eq_some_iff.mp hb
  have hblk := h.2 b hlt
  simp only [hb, hs, Bool.and_eq_true, List.all_eq_true] at hblk
  refine ⟨hblk.1, fun t s' hm => ?_⟩
  have hout := hblk.2 (t, s') hm
  cases hst : start t with
  | none => simp [hst] at hout
  | some s'' => exact ⟨s'', rfl, by simpa [hst] using hout⟩

theorem nodup_snd : ∀ {l : List (Nat × Nat)} {p : Nat → Bool} {x y z : Nat},
    ((l.map Prod.snd).filter p).Nodup → (x, z) ∈ l → (y, z) ∈ l → p z = true → x = y
  | [], _, _, _, _, _, hx, _, _ => by cases hx
  | g :: l, p, x, y, z, hd, hx, hy, hp => by
    have hz : ∀ w, (w, z) ∈ l → z ∈ (l.map Prod.snd).filter p := fun w hw =>
      List.mem_filter.mpr ⟨List.mem_map.mpr ⟨(w, z), hw, rfl⟩, hp⟩
    rcases List.mem_cons.mp hx with hx1 | hx2 <;> rcases List.mem_cons.mp hy with hy1 | hy2
    · exact (Prod.mk.inj (hx1.trans hy1.symm)).1
    · subst hx1
      simp only [List.map_cons, List.filter_cons, hp, ite_true, List.nodup_cons] at hd
      exact absurd (hz y hy2) hd.1
    · subst hy1
      simp only [List.map_cons, List.filter_cons, hp, ite_true, List.nodup_cons] at hd
      exact absurd (hz x hx2) hd.1
    · have hd' : ((l.map Prod.snd).filter p).Nodup := by
        rw [List.map_cons, List.filter_cons] at hd
        split at hd
        · exact (List.nodup_cons.mp hd).2
        · exact hd
      exact nodup_snd hd' hx2 hy2 hp

/-- Where an owning parameter's value comes from: its argument, or, when the edge gives
it none, itself. -/
theorem give_src {P : Prog} {σ : Store} {s : AState} {gs : List (Nat × Nat)} {x : Nat}
    (hall : ∀ g, g ∈ gs → ((P.owned.contains g.1 && !P.nulls.contains g.1) &&
      ((P.owned.contains g.2 && !s.consumed g.2) || P.nulls.contains g.2)) = true)
    (hx : x ∈ P.owned) (hc : (give P s gs).consumed x = false) :
    ∃ z, (σ.give gs).val x = σ.val z ∧
      ((z ∈ P.owned ∧ s.consumed z = false) ∨ z ∈ P.nulls) ∧
      ((x, z) ∈ gs ∨ (z = x ∧ (gs.any fun g => g.2 == x) = false)) := by
  cases hl : gs.lookup x with
  | none =>
    have hc' : (s.consumed x || gs.any fun g => g.2 == x) = false := by
      simpa only [give, hl] using hc
    rw [Bool.or_eq_false_iff] at hc'
    refine ⟨x, by simp only [Store.give, hl], ?_, .inr ⟨rfl, hc'.2⟩⟩
    exact .inl ⟨hx, hc'.1⟩
  | some u =>
    have hm := mem_of_lookup hl
    have hg := hall _ hm
    simp only [Bool.and_eq_true, Bool.or_eq_true, Bool.not_eq_true'] at hg
    refine ⟨u, by simp only [Store.give, hl], ?_, .inl hm⟩
    rcases hg.2 with ⟨ho, hcu⟩ | hn
    · exact .inl ⟨List.elem_iff.mp ho, hcu⟩
    · exact .inr (List.elem_iff.mp hn)

theorem heap_give {P : Prog} {σ : Store} {s : AState} {gs : List (Nat × Nat)}
    (h : Heap P σ s)
    (hall : ∀ g, g ∈ gs → ((P.owned.contains g.1 && !P.nulls.contains g.1) &&
      ((P.owned.contains g.2 && !s.consumed g.2) || P.nulls.contains g.2)) = true)
    (hnd : ((gs.map Prod.snd).filter P.owned.contains).Nodup)
    (hgv : ∀ g, g ∈ gs → P.wfGive g = true) :
    Heap P (σ.give gs) (give P s gs) where
  gone := h.gone
  block := h.block
  held := fun r b x hr hg hx hcx hvx => by
    obtain ⟨z, hv, hz, hsrc⟩ := give_src (σ := σ) hall hx hcx
    rw [hv] at hvx
    have hzo : z ∈ P.owned ∧ s.consumed z = false := by
      rcases hz with hz | hn
      · exact hz
      · rw [h.null z hn] at hvx
        cases hvx
    have hc := h.held r b z hr hg hzo.1 hzo.2 hvx
    rcases hsrc with hm | ⟨rfl, _⟩
    · have hw := hgv _ hm
      simp only [Prog.wfGive, List.all_eq_true, List.mem_range, Bool.or_eq_true,
        Bool.not_eq_true'] at hw
      have hp : σ.ptr r = .block b := hr
      rcases hw r (h.lt (by rw [hp]; exact nofun)) with hn | hy
      · rw [hc] at hn
        cases hn
      · exact hy
    · exact hc
  slot := h.slot
  out := h.out
  live := fun x hx hc => by
    obtain ⟨z, hv, hz, _⟩ := give_src (σ := σ) hall hx hc
    rw [hv]
    rcases hz with ⟨ho, hcz⟩ | hn
    · exact h.live z ho hcz
    · exact .inl (h.null z hn)
  uniq := fun x y b hx hy hne hcx hcy hvx hvy => by
    obtain ⟨zx, hvx', hzx, hsx⟩ := give_src (σ := σ) hall hx hcx
    obtain ⟨zy, hvy', hzy, hsy⟩ := give_src (σ := σ) hall hy hcy
    rw [hvx'] at hvx
    rw [hvy'] at hvy
    have own : ∀ z, ((z ∈ P.owned ∧ s.consumed z = false) ∨ z ∈ P.nulls) →
        σ.val z = .cap b → z ∈ P.owned ∧ s.consumed z = false := fun z hz hv => by
      rcases hz with hz | hn
      · exact hz
      · rw [h.null z hn] at hv
        cases hv
    have ox := own zx hzx hvx
    have oy := own zy hzy hvy
    by_cases he : zx = zy
    · subst he
      have gives : ∀ w, (w, zx) ∈ gs → (gs.any fun g => g.2 == zx) = true := fun w hw =>
        List.any_eq_true.mpr ⟨(w, zx), hw, beq_self_eq_true _⟩
      rcases hsx with hmx | ⟨rfl, hax⟩ <;> rcases hsy with hmy | ⟨hzy', hay⟩
      · exact hne (nodup_snd hnd hmx hmy (List.elem_iff.mpr ox.1))
      · subst hzy'
        rw [gives x hmx] at hay
        cases hay
      · rw [gives y hmy] at hax
        cases hax
      · omega
    · exact h.uniq zx zy b ox.1 oy.1 he ox.2 oy.2 hvx hvy
  null := fun x hn => by
    cases hl : gs.lookup x with
    | none =>
      show (match gs.lookup x with | some u => σ.val u | none => σ.val x) = _
      rw [hl]
      exact h.null x hn
    | some u =>
      have hg := hall _ (mem_of_lookup hl)
      simp only [Bool.and_eq_true, Bool.not_eq_true'] at hg
      rw [contains_of_mem hn] at hg
      cases hg.1.2

/-- Taking an edge `termOk` passed keeps the places and owners described. -/
theorem pass_sound {P : Prog} {σ : Store} {s : AState} {e : Edge} (hwf : P.wf = true)
    (hargs : ∀ ws, ws ∈ e.args → P.wfArg ws.1 ws.2 = true)
    (hgv : ∀ g, g ∈ e.gives → P.wfGive g = true) (h : Abs P σ s)
    (hH : Heap P σ s) (hok : giveOk P s e = true) :
    Abs P (σ.pass e) (pass P s e) ∧ Heap P (σ.pass e) (pass P s e) := by
  simp only [giveOk, Bool.and_eq_true, List.all_eq_true, decide_eq_true_eq] at hok
  refine ⟨(enter_sound hwf hargs h).own _ _ _ _ _ _, ?_⟩
  exact heap_give (σ := σ.enter e.args) (s := transfer P s e.args)
    (hH.congr rfl rfl rfl (fun _ _ hc => hc) fun _ _ hg => hg) (fun g hg => by
      have := hok.1 g hg
      simp only [Bool.and_eq_true] at this ⊢
      exact this) hok.2 hgv

/-- The edge a branch on a flag read takes carries a state that describes the store: a
read that is not stale saw the flag's value, so the edge taken is the one refined to it. -/
theorem branch_out {P : Prog} {σ : Store} {s : AState} {ri : Nat} {yes no : Edge}
    (hwf : P.wf = true) (hy : ∀ ws, ws ∈ yes.args → P.wfArg ws.1 ws.2 = true)
    (hn : ∀ ws, ws ∈ no.args → P.wfArg ws.1 ws.2 = true)
    (gy : ∀ g, g ∈ yes.gives → P.wfGive g = true) (gn : ∀ g, g ∈ no.gives → P.wfGive g = true)
    (h : Abs P σ s) (hH : Heap P σ s)
    (hoy : giveOk P s yes = true) (hon : giveOk P s no = true) :
    ∃ s', ((if σ.read ri then yes else no).target, s') ∈
        termOuts P s (.flagBranch ri yes no) ∧
      Abs P (σ.pass (if σ.read ri then yes else no)) s' ∧
      Heap P (σ.pass (if σ.read ri then yes else no)) s' ∧ s'.hole = s.hole := by
  have hR : ∀ f v, Heap P σ (refine P s f v) := fun _ _ =>
    hH.congr rfl rfl rfl (fun _ _ hc => hc) fun _ _ hg => hg
  cases hm : (if s.stale ri then none else P.reads[ri]?) with
  | none =>
    have ho : termOuts P s (.flagBranch ri yes no) =
        [(yes.target, pass P s yes), (no.target, pass P s no)] := by
      simp only [termOuts, hm]
    rw [ho]
    cases hr : σ.read ri with
    | true =>
      rw [ifPos rfl]
      have ha := pass_sound hwf hy gy h hH hoy
      exact ⟨_, List.mem_cons_self .., ha.1, ha.2, rfl⟩
    | false =>
      rw [ifNeg Bool.false_ne_true]
      have ha := pass_sound hwf hn gn h hH hon
      exact ⟨_, List.mem_cons_of_mem _ (List.mem_cons_self ..), ha.1, ha.2, rfl⟩
  | some f =>
    have ho : termOuts P s (.flagBranch ri yes no) =
        [(yes.target, pass P (refine P s f true) yes),
          (no.target, pass P (refine P s f false) no)] := by
      simp only [termOuts, hm]
    rw [ho]
    cases hst : s.stale ri with
    | true =>
      rw [hst, ifPos rfl] at hm
      cases hm
    | false =>
      rw [hst, ifNeg Bool.false_ne_true] at hm
      have hlt : ri < P.reads.length := (List.getElem?_eq_some_iff.mp hm).1
      have hf : P.reads.getD ri 0 = f := Option.some.inj ((reads_get hlt).symm.trans hm)
      have hfr := h.fresh ri hlt hst
      rw [hf] at hfr
      cases hr : σ.read ri with
      | true =>
        rw [ifPos rfl]
        have ha := pass_sound hwf hy gy (refine_sound f h) (hR _ _) hoy
        rw [← hfr, hr] at ha
        exact ⟨_, List.mem_cons_self .., ha.1, ha.2, rfl⟩
      | false =>
        rw [ifNeg Bool.false_ne_true]
        have ha := pass_sound hwf hn gn (refine_sound f h) (hR _ _) hon
        rw [← hfr, hr] at ha
        exact ⟨_, List.mem_cons_of_mem _ (List.mem_cons_self ..), ha.1, ha.2, rfl⟩

/-- The invariant of a run: at instruction `pc` of block `b`, the block's start state
carried through its first `pc` instructions describes the store. A fault never holds it. -/
def Inv (P : Prog) (start : Nat → Option AState) : Cfg → Prop
  | .run b pc σ => ∃ s, start b = some s ∧
      ∀ blk, P.blocks[b]? = some blk → Abs P σ (applyInsts P s (blk.insts.take pc)) ∧
        Heap P σ (applyInsts P s (blk.insts.take pc)) ∧
        σ.hole = (applyInsts P s (blk.insts.take pc)).hole
  | .fault _ => False
  | .done _ => True

theorem inv_initial {P : Prog} {start : Nat → Option AState} {σ : Store}
    (hv : validate P start = true) (hi : Initial P σ) : Inv P start (.run 0 0 σ) := by
  obtain ⟨s, hs, hle⟩ := validate_entry hv
  exact ⟨s, hs, fun _ _ => ⟨(Abs.init hi).grow (AState.le.sub hle), hi.heap.le hle,
    hi.hole.trans (AState.le.hole hle)⟩⟩

/-- An edge the block sends out lands on a start state that describes the store. -/
theorem inv_arrive {P : Prog} {start : Nat → Option AState} {b t : Nat} {blk : Block}
    {s s' : AState} {σ : Store} (hv : validate P start = true)
    (hb : P.blocks[b]? = some blk) (hs : start b = some s)
    (hout : (t, s') ∈ blockOuts P s blk) (hA : Abs P σ s' ∧ Heap P σ s' ∧ σ.hole = s'.hole) :
    Inv P start (.run t 0 σ) := by
  obtain ⟨s'', hs'', hle⟩ := (validate_block hv hb hs).2 t s' hout
  exact ⟨s'', hs'', fun _ _ => ⟨hA.1.grow (AState.le.sub hle), hA.2.1.le hle,
    hA.2.2.trans (AState.le.hole hle)⟩⟩

/-- **Preservation.** A step from a configuration the accepted analysis describes reaches
one it describes; in particular it does not fault. -/
theorem preservation {P : Prog} {start : Nat → Option AState} (hv : validate P start = true)
    {c c' : Cfg} (hinv : Inv P start c) (hstep : Step P c c') : Inv P start c' := by
  have hwf := validate_wf hv
  have hargs : ∀ {b : Nat} {blk : Block} {e : Edge}, P.blocks[b]? = some blk →
      e ∈ blk.term.edges → ∀ ws, ws ∈ e.args → P.wfArg ws.1 ws.2 = true :=
    fun hb he => ((wf_iff P).mp hwf).2.2.2.2.2.1 _ (mem_allEdges hb he)
  have hgv : ∀ {b : Nat} {blk : Block} {e : Edge}, P.blocks[b]? = some blk →
      e ∈ blk.term.edges → ∀ g, g ∈ e.gives → P.wfGive g = true :=
    fun hb he => ((wf_iff P).mp hwf).2.2.2.2.2.2.2 _ (mem_allEdges hb he)
  cases hstep with
  | inst hb hi hacts =>
    obtain ⟨s, hs, hA⟩ := hinv
    have hok := (validate_block hv hb hs).1
    simp only [blockOk, Bool.and_eq_true] at hok
    refine ⟨s, hs, fun blk' hb' => ?_⟩
    have : blk' = _ := Option.some.inj (hb'.symm.trans hb)
    subst this
    rw [applyInsts_take_succ hi]
    have ⟨h1, h2⟩ := acts_sound hwf (fun a ha => mem_allActs_inst hb hi ha) (hA _ hb).1
      (hA _ hb).2.1 (hA _ hb).2.2 (instsOk_at _ _ _ _ hok.1 hi) hacts
    exact ⟨h1, h2, acts_hole (hA _ hb).2.2 hacts⟩
  | instFault hb hi hacts =>
    obtain ⟨s, hs, hA⟩ := hinv
    have hok := (validate_block hv hb hs).1
    simp only [blockOk, Bool.and_eq_true] at hok
    exact acts_sound hwf (fun a ha => mem_allActs_inst hb hi ha) (hA _ hb).1
      (hA _ hb).2.1 (hA _ hb).2.2 (instsOk_at _ _ _ _ hok.1 hi) hacts
  | fail hb hi hf hd =>
    obtain ⟨s, hs, hA⟩ := hinv
    have hout := failOuts_at (P := P) _ s _ _ _ hi hf
    simp only [hd, Bool.false_eq_true, ite_false] at hout
    exact inv_arrive hv hb hs (List.mem_append_left _ hout) (hA _ hb)
  | dropFail hb hi hf hd hacts =>
    obtain ⟨s, hs, hA⟩ := hinv
    have hok := (validate_block hv hb hs).1
    simp only [blockOk, Bool.and_eq_true] at hok
    have hout := failOuts_at (P := P) _ s _ _ _ hi hf
    simp only [hd, ite_true] at hout
    have ⟨h1, h2⟩ := acts_sound hwf (fun a ha => mem_allActs_inst hb hi ha) (hA _ hb).1
      (hA _ hb).2.1 (hA _ hb).2.2 (instsOk_at _ _ _ _ hok.1 hi) hacts
    exact inv_arrive hv hb hs (List.mem_append_left _ hout)
      ⟨h1, h2, acts_hole (hA _ hb).2.2 hacts⟩
  | @branch b pc σ blk ri yes no e hb hpc ht he =>
    obtain ⟨s, hs, hA⟩ := hinv
    have hA := hA _ hb
    rw [hpc, List.take_length] at hA
    subst he
    have hok := (validate_block hv hb hs).1
    simp only [blockOk, Bool.and_eq_true, ht, termOk] at hok
    obtain ⟨s', hout, hA'⟩ := branch_out (ri := ri)
      hwf (hargs hb (e := yes) (by rw [ht]; exact List.mem_cons_self ..))
      (hargs hb (e := no) (by rw [ht]; exact List.mem_cons_of_mem _ (List.mem_cons_self ..)))
      (hgv hb (e := yes) (by rw [ht]; exact List.mem_cons_self ..))
      (hgv hb (e := no) (by rw [ht]; exact List.mem_cons_of_mem _ (List.mem_cons_self ..)))
      hA.1 hA.2.1 hok.2.1 hok.2.2
    exact inv_arrive hv hb hs (List.mem_append_right _ (by rw [ht]; exact hout))
      ⟨hA'.1, hA'.2.1, hA.2.2.trans hA'.2.2.symm⟩
  | @goto b pc σ σ' blk pre edges e hb hpc ht hacts hmem =>
    obtain ⟨s, hs, hA⟩ := hinv
    have hA := hA _ hb
    rw [hpc, List.take_length] at hA
    have hok := (validate_block hv hb hs).1
    simp only [blockOk, Bool.and_eq_true, ht, termOk, List.all_eq_true] at hok
    have hout : (e.target, pass P (applyActs P (applyInsts P s blk.insts) pre) e) ∈
        blockOuts P s blk := by
      apply List.mem_append_right
      rw [ht]
      exact List.mem_map.mpr ⟨e, hmem, rfl⟩
    have ⟨hA', hH'⟩ := acts_sound hwf (fun a ha => mem_allActs_term hb ht ha) hA.1 hA.2.1
      hA.2.2 hok.2.1 hacts
    have hp := pass_sound hwf (hargs hb (by rw [ht]; exact hmem)) (hgv hb (by rw [ht]; exact hmem))
      hA' hH' (hok.2.2 e hmem)
    have hh := acts_hole hA.2.2 hacts
    exact inv_arrive hv hb hs hout ⟨hp.1, hp.2, hh⟩
  | exit => trivial
  | @termFault b pc σ blk pre edges k hb hpc ht hacts =>
    obtain ⟨s, hs, hA⟩ := hinv
    have hA := hA _ hb
    rw [hpc, List.take_length] at hA
    have hok := (validate_block hv hb hs).1
    simp only [blockOk, Bool.and_eq_true, ht, termOk] at hok
    exact acts_sound hwf (fun a ha => mem_allActs_term hb ht ha) hA.1 hA.2.1 hA.2.2 hok.2.1 hacts

theorem inv_steps {P : Prog} {start : Nat → Option AState} (hv : validate P start = true)
    {c c' : Cfg} (hinv : Inv P start c) (hsteps : Steps P c c') : Inv P start c' := by
  induction hsteps with
  | refl => exact hinv
  | tail _ hstep ih => exact preservation hv ih hstep

/-- **Soundness.** A body `wf::own` accepts reaches no fault. -/
theorem sound {P : Prog} (hacc : Accepted P) (k : Fault) : ¬ Reachable P (.fault k) := by
  intro ⟨σ, hi, hsteps⟩
  obtain ⟨start, hv⟩ := hacc
  exact inv_steps hv (inv_initial hv hi) hsteps

/-- **R1.** No path of an accepted body drops a place overlapping one dropped already. -/
theorem no_double_drop {P : Prog} (hacc : Accepted P) :
    ¬ Reachable P (.fault .doubleDrop) := sound hacc _

/-- **R2.** No path of an accepted body uses a place overlapping a dropped one. -/
theorem no_use_after_drop {P : Prog} (hacc : Accepted P) :
    ¬ Reachable P (.fault .useAfterDrop) := sound hacc _

/-- **R3.** No path of an accepted body drops a `view` parameter's place. -/
theorem no_view_drop {P : Prog} (hacc : Accepted P) :
    ¬ Reachable P (.fault .viewDrop) := sound hacc _

/-- **Consume.** No path of an accepted body gives up a block twice: no owner is freed,
released, or given away after it or an owner of the same block was. -/
theorem no_double_consume {P : Prog} (hacc : Accepted P) :
    ¬ Reachable P (.fault .doubleConsume) := sound hacc _

/-- **Forge.** No path of an accepted body gives up a block through a pointer that does not
own one. -/
theorem no_forged_owner {P : Prog} (hacc : Accepted P) :
    ¬ Reachable P (.fault .forgedOwner) := sound hacc _

/-- **Stale.** No path of an accepted body walks a pointer after a consume of an owner of
the block it points into, or a `dead` of the slot it points into. -/
theorem no_stale_borrow {P : Prog} (hacc : Accepted P) :
    ¬ Reachable P (.fault .staleBorrow) := sound hacc _

/-- **OWN-20.** No path of an accepted body uses or drops a dest view after its anchor was
dropped or rewritten while the borrow was in force. -/
theorem no_dangling_view {P : Prog} (hacc : Accepted P) :
    ¬ Reachable P (.fault .danglingView) := sound hacc _

/-- No element of an owning carrier is read, reached, or left past its block while it holds
no value, and no length change outside a proven closed instruction exposes one (§3.5). -/
theorem no_dead_element {P : Prog} (hacc : Accepted P) :
    ¬ Reachable P (.fault .deadElement) := sound hacc _

end Hirsel.CoreIR.Own
