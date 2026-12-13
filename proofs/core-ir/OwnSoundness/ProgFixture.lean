import OwnSoundness.Fixture

/-!
# Every body of `crates/hirsel-core-ir/src/tests/own*.rs`, as `wf::own` sees it

Written by `crates/hirsel-core-ir/src/wf/own_proof.rs`; the test
`own_proof_fixture_matches_every_own_body` checks this file is what it writes. Each `Prog`
holds the tables and acts `prepare` builds and each table of rows the block start
states `solve` reaches. `Fixture.lean` says what each verdict states.
-/

namespace Hirsel.CoreIR.Own.Fixture

open Hirsel.CoreIR.Own

/-- `ownership_rejects_a_drop_repeated_on_its_failure_edge/once`: accepted. -/
def «ownership_rejects_a_drop_repeated_on_its_failure_edge».«once» : Prog where
  slots := 0
  roots := 2
  views := [false, false]
  joins := []
  under := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨1, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨1, [], false⟩]
    | _ => []
  base := fun
    | 0 => some (1, ⟨[], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := [⟨1, [], false⟩]
  cells := [.pair ⟨1, [], false⟩ none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.drop 0], (some 1), true⟩,
    ], .other [] []⟩,
    ⟨[
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «ownership_rejects_a_drop_repeated_on_its_failure_edge».«once».start : Nat → Option AState := table «ownership_rejects_a_drop_repeated_on_its_failure_edge».«once» [
    some ⟨[3], [], [], [false], [], []⟩,
    some ⟨[12], [], [], [false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «ownership_rejects_a_drop_repeated_on_its_failure_edge».«once».accepted : Accepted «ownership_rejects_a_drop_repeated_on_its_failure_edge».«once» :=
  ⟨«ownership_rejects_a_drop_repeated_on_its_failure_edge».«once».start, by decide +kernel⟩

/-- `ownership_rejects_a_drop_repeated_on_its_failure_edge/twice`: refused at `b1`, faulting [.doubleDrop, .danglingView]. -/
def «ownership_rejects_a_drop_repeated_on_its_failure_edge».«twice» : Prog where
  slots := 0
  roots := 2
  views := [false, false]
  joins := []
  under := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨1, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨1, [], false⟩]
    | _ => []
  base := fun
    | 0 => some (1, ⟨[], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := [⟨1, [], false⟩]
  cells := [.pair ⟨1, [], false⟩ none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.drop 0], (some 1), true⟩,
    ], .other [] []⟩,
    ⟨[
      ⟨[.drop 0], none, true⟩,
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «ownership_rejects_a_drop_repeated_on_its_failure_edge».«twice».start : Nat → Option AState := table «ownership_rejects_a_drop_repeated_on_its_failure_edge».«twice» [
    some ⟨[3], [], [], [false], [], []⟩,
    some ⟨[12], [], [], [false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «ownership_rejects_a_drop_repeated_on_its_failure_edge».«twice».refused : refuses «ownership_rejects_a_drop_repeated_on_its_failure_edge».«twice» «ownership_rejects_a_drop_repeated_on_its_failure_edge».«twice».start 1 = true := by
  decide +kernel

set_option maxRecDepth 100000 in
theorem «ownership_rejects_a_drop_repeated_on_its_failure_edge».«twice».rejected : ¬ Accepted «ownership_rejects_a_drop_repeated_on_its_failure_edge».«twice» :=
  rejected_of_faults (ks := [.doubleDrop, .danglingView]) (fuel := 40) (by decide +kernel)

/-- `ownership_follows_a_joined_pointer_along_its_edge/loop`: accepted. -/
def «ownership_follows_a_joined_pointer_along_its_edge».«loop» : Prog where
  slots := 2
  roots := 4
  views := [false, false]
  joins := [4]
  under := fun
    | 0 => [⟨2, [], false⟩]
    | 1 => [⟨3, [], false⟩]
    | 4 => [⟨0, [], false⟩, ⟨1, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨3, [], false⟩]
    | 2 => [⟨1, [], false⟩]
    | 3 => [⟨0, [], false⟩, ⟨1, [], false⟩]
    | _ => []
  base := fun
    | 1 => some (1, ⟨[], false⟩)
    | 3 => some (4, ⟨[], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := [⟨0, [], false⟩, ⟨1, [], false⟩, ⟨4, [], false⟩]
  cells := [.pair ⟨0, [], false⟩ none,
    .pair ⟨1, [], false⟩ none,
    .pair ⟨4, [], false⟩ none,
    .bind ⟨0, [], false⟩ ⟨4, [], false⟩ 0 none,
    .bind ⟨1, [], false⟩ ⟨4, [], false⟩ 1 none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
    ], .other [] [⟨1, [], []⟩]⟩,
    ⟨[
    ], .other [] [⟨2, [], []⟩, ⟨3, [], []⟩]⟩,
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.write 0], none, false⟩,
    ], .other [] [⟨4, [(4, .at ⟨0, [], false⟩)], []⟩]⟩,
    ⟨[
      ⟨[.begin 1], none, false⟩,
      ⟨[.write 2], none, false⟩,
    ], .other [] [⟨4, [(4, .at ⟨1, [], false⟩)], []⟩]⟩,
    ⟨[
      ⟨[.drop 3], none, true⟩,
    ], .other [] [⟨1, [], []⟩, ⟨5, [], []⟩]⟩,
    ⟨[
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «ownership_follows_a_joined_pointer_along_its_edge».«loop».start : Nat → Option AState := table «ownership_follows_a_joined_pointer_along_its_edge».«loop» [
    some ⟨[3, 3, 3, 3, 3], [], [], [false, false, false], [], []⟩,
    some ⟨[15, 15, 15, 15, 15], [], [], [false, false, false], [], []⟩,
    some ⟨[15, 15, 15, 15, 15], [], [], [false, false, false], [], []⟩,
    some ⟨[15, 15, 15, 15, 15], [], [], [false, false, false], [], []⟩,
    some ⟨[15, 15, 3, 15, 15], [], [], [false, false, false], [], []⟩,
    some ⟨[15, 15, 12, 15, 15], [], [], [false, false, false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «ownership_follows_a_joined_pointer_along_its_edge».«loop».accepted : Accepted «ownership_follows_a_joined_pointer_along_its_edge».«loop» :=
  ⟨«ownership_follows_a_joined_pointer_along_its_edge».«loop».start, by decide +kernel⟩

/-- `ownership_follows_a_joined_pointer_along_its_edge/twice`: refused at `b4`, faulting [.doubleDrop, .danglingView]. -/
def «ownership_follows_a_joined_pointer_along_its_edge».«twice» : Prog where
  slots := 2
  roots := 4
  views := [false, false]
  joins := [4]
  under := fun
    | 0 => [⟨2, [], false⟩]
    | 1 => [⟨3, [], false⟩]
    | 4 => [⟨0, [], false⟩, ⟨1, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨3, [], false⟩]
    | 2 => [⟨1, [], false⟩]
    | 3 => [⟨0, [], false⟩, ⟨1, [], false⟩]
    | _ => []
  base := fun
    | 1 => some (1, ⟨[], false⟩)
    | 3 => some (4, ⟨[], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := [⟨0, [], false⟩, ⟨1, [], false⟩, ⟨4, [], false⟩]
  cells := [.pair ⟨0, [], false⟩ none,
    .pair ⟨1, [], false⟩ none,
    .pair ⟨4, [], false⟩ none,
    .bind ⟨0, [], false⟩ ⟨4, [], false⟩ 0 none,
    .bind ⟨1, [], false⟩ ⟨4, [], false⟩ 1 none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
    ], .other [] [⟨1, [], []⟩]⟩,
    ⟨[
    ], .other [] [⟨2, [], []⟩, ⟨3, [], []⟩]⟩,
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.write 0], none, false⟩,
    ], .other [] [⟨4, [(4, .at ⟨0, [], false⟩)], []⟩]⟩,
    ⟨[
      ⟨[.begin 1], none, false⟩,
      ⟨[.write 2], none, false⟩,
    ], .other [] [⟨4, [(4, .at ⟨1, [], false⟩)], []⟩]⟩,
    ⟨[
      ⟨[.drop 3], none, true⟩,
      ⟨[.drop 3], none, true⟩,
    ], .other [] [⟨1, [], []⟩, ⟨5, [], []⟩]⟩,
    ⟨[
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «ownership_follows_a_joined_pointer_along_its_edge».«twice».start : Nat → Option AState := table «ownership_follows_a_joined_pointer_along_its_edge».«twice» [
    some ⟨[3, 3, 3, 3, 3], [], [], [false, false, false], [], []⟩,
    some ⟨[15, 15, 15, 15, 15], [], [], [false, false, false], [], []⟩,
    some ⟨[15, 15, 15, 15, 15], [], [], [false, false, false], [], []⟩,
    some ⟨[15, 15, 15, 15, 15], [], [], [false, false, false], [], []⟩,
    some ⟨[15, 15, 3, 15, 15], [], [], [false, false, false], [], []⟩,
    some ⟨[15, 15, 12, 15, 15], [], [], [false, false, false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «ownership_follows_a_joined_pointer_along_its_edge».«twice».refused : refuses «ownership_follows_a_joined_pointer_along_its_edge».«twice» «ownership_follows_a_joined_pointer_along_its_edge».«twice».start 4 = true := by
  decide +kernel

set_option maxRecDepth 100000 in
theorem «ownership_follows_a_joined_pointer_along_its_edge».«twice».rejected : ¬ Accepted «ownership_follows_a_joined_pointer_along_its_edge».«twice» :=
  rejected_of_faults (ks := [.doubleDrop, .danglingView]) (fuel := 40) (by decide +kernel)

/-- `ownership_follows_a_joined_pointer_along_its_edge/after`: refused at `b4`, faulting [.useAfterDrop, .danglingView]. -/
def «ownership_follows_a_joined_pointer_along_its_edge».«after» : Prog where
  slots := 2
  roots := 4
  views := [false, false]
  joins := [4]
  under := fun
    | 0 => [⟨2, [], false⟩]
    | 1 => [⟨3, [], false⟩]
    | 4 => [⟨0, [], false⟩, ⟨1, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨3, [], false⟩]
    | 2 => [⟨1, [], false⟩]
    | 3 => [⟨0, [], false⟩, ⟨1, [], false⟩]
    | _ => []
  base := fun
    | 1 => some (1, ⟨[], false⟩)
    | 3 => some (4, ⟨[], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := [⟨3, [], false⟩, ⟨0, [], false⟩, ⟨1, [], false⟩, ⟨4, [], false⟩]
  cells := [.pair ⟨3, [], false⟩ none,
    .pair ⟨0, [], false⟩ none,
    .pair ⟨1, [], false⟩ none,
    .pair ⟨4, [], false⟩ none,
    .bind ⟨0, [], false⟩ ⟨4, [], false⟩ 1 none,
    .bind ⟨1, [], false⟩ ⟨4, [], false⟩ 2 none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .drop 1, .write 0], none, false⟩,
    ], .other [] [⟨1, [], []⟩]⟩,
    ⟨[
    ], .other [] [⟨2, [], []⟩, ⟨3, [], []⟩]⟩,
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.write 0], none, false⟩,
    ], .other [] [⟨4, [(4, .at ⟨0, [], false⟩)], []⟩]⟩,
    ⟨[
      ⟨[.begin 1], none, false⟩,
      ⟨[.write 2], none, false⟩,
    ], .other [] [⟨4, [(4, .at ⟨1, [], false⟩)], []⟩]⟩,
    ⟨[
      ⟨[.drop 0], none, true⟩,
      ⟨[.use 3, .drop 3, .write 1], none, false⟩,
    ], .other [] [⟨5, [], []⟩]⟩,
    ⟨[
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «ownership_follows_a_joined_pointer_along_its_edge».«after».start : Nat → Option AState := table «ownership_follows_a_joined_pointer_along_its_edge».«after» [
    some ⟨[3, 3, 3, 3, 3, 3], [], [], [false, false, false, false], [], []⟩,
    some ⟨[12, 3, 3, 3, 3, 3], [], [], [false, false, false, false], [], []⟩,
    some ⟨[12, 3, 3, 3, 3, 3], [], [], [false, false, false, false], [], []⟩,
    some ⟨[12, 3, 3, 3, 3, 3], [], [], [false, false, false, false], [], []⟩,
    some ⟨[12, 3, 3, 3, 15, 15], [], [], [false, false, false, false], [], []⟩,
    some ⟨[3, 12, 15, 12, 15, 15], [], [], [false, false, false, false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «ownership_follows_a_joined_pointer_along_its_edge».«after».refused : refuses «ownership_follows_a_joined_pointer_along_its_edge».«after» «ownership_follows_a_joined_pointer_along_its_edge».«after».start 4 = true := by
  decide +kernel

set_option maxRecDepth 100000 in
theorem «ownership_follows_a_joined_pointer_along_its_edge».«after».rejected : ¬ Accepted «ownership_follows_a_joined_pointer_along_its_edge».«after» :=
  rejected_of_faults (ks := [.useAfterDrop, .danglingView]) (fuel := 40) (by decide +kernel)

/-- `ownership_rejects_a_view_used_after_its_anchor_is_dropped/owned`: accepted. -/
def «ownership_rejects_a_view_used_after_its_anchor_is_dropped».«owned» : Prog where
  slots := 2
  roots := 2
  views := []
  joins := []
  under := fun
    | 3 => [⟨1, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨1, [], false⟩]
    | 2 => [⟨0, [], false⟩]
    | 3 => [⟨0, [], false⟩]
    | 4 => [⟨0, [], false⟩]
    | 5 => [⟨1, [], false⟩]
    | _ => []
  base := fun
    | 5 => some (3, ⟨[], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := [⟨0, [], false⟩]
  cells := [.pair ⟨0, [], false⟩ none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
    ], .other [] [⟨1, [], []⟩]⟩,
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.write 0], none, false⟩,
      ⟨[], (some 2), false⟩,
      ⟨[.begin 1], none, false⟩,
      ⟨[.write 1, .use 2], (some 2), false⟩,
      ⟨[.drop 3], (some 4), true⟩,
    ], .other [] [⟨5, [(3, .at ⟨1, [], false⟩)], []⟩]⟩,
    ⟨[
      ⟨[.drop 4], (some 3), true⟩,
    ], .other [] [⟨3, [], []⟩]⟩,
    ⟨[
    ], .other [] []⟩,
    ⟨[
    ], .other [] []⟩,
    ⟨[
      ⟨[.use 5], none, false⟩,
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «ownership_rejects_a_view_used_after_its_anchor_is_dropped».«owned».start : Nat → Option AState := table «ownership_rejects_a_view_used_after_its_anchor_is_dropped».«owned» [
    some ⟨[3], [], [], [false], [], []⟩,
    some ⟨[3], [], [], [false], [], []⟩,
    some ⟨[3], [], [], [false], [], []⟩,
    some ⟨[12], [], [], [false], [], []⟩,
    some ⟨[12], [], [], [false], [], []⟩,
    some ⟨[12], [], [], [false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «ownership_rejects_a_view_used_after_its_anchor_is_dropped».«owned».accepted : Accepted «ownership_rejects_a_view_used_after_its_anchor_is_dropped».«owned» :=
  ⟨«ownership_rejects_a_view_used_after_its_anchor_is_dropped».«owned».start, by decide +kernel⟩

/-- `ownership_rejects_a_view_used_after_its_anchor_is_dropped/view`: refused at `b5`, faulting [.useAfterDrop, .danglingView]. -/
def «ownership_rejects_a_view_used_after_its_anchor_is_dropped».«view» : Prog where
  slots := 2
  roots := 2
  views := []
  joins := []
  under := fun
    | 3 => [⟨1, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨1, [], false⟩]
    | 2 => [⟨0, [], false⟩]
    | 3 => [⟨0, [], false⟩]
    | 4 => [⟨0, [], false⟩]
    | 5 => [⟨1, [], false⟩]
    | _ => []
  base := fun
    | 5 => some (3, ⟨[], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := [⟨0, [], false⟩, ⟨1, [], false⟩]
  cells := [.pair ⟨0, [], false⟩ none,
    .pair ⟨1, [], false⟩ none]
  borrows := [⟨[⟨1, [], false⟩], [⟨0, [], false⟩]⟩]
  reads := []
  blocks := [
    ⟨[
    ], .other [] [⟨1, [], []⟩]⟩,
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.write 0], none, false⟩,
      ⟨[], (some 2), false⟩,
      ⟨[.begin 1], none, false⟩,
      ⟨[.write 1, .use 2, .lend 0], (some 2), false⟩,
      ⟨[.drop 3], (some 4), true⟩,
    ], .other [] [⟨5, [(3, .at ⟨1, [], false⟩)], []⟩]⟩,
    ⟨[
      ⟨[.drop 4], (some 3), true⟩,
    ], .other [] [⟨3, [], []⟩]⟩,
    ⟨[
    ], .other [] []⟩,
    ⟨[
    ], .other [] []⟩,
    ⟨[
      ⟨[.use 5], none, false⟩,
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «ownership_rejects_a_view_used_after_its_anchor_is_dropped».«view».start : Nat → Option AState := table «ownership_rejects_a_view_used_after_its_anchor_is_dropped».«view» [
    some ⟨[3, 3], [false], [], [false, false], [], []⟩,
    some ⟨[3, 3], [false], [], [false, false], [], []⟩,
    some ⟨[3, 3], [false], [], [false, false], [], []⟩,
    some ⟨[12, 3], [false], [], [false, false], [], []⟩,
    some ⟨[12, 15], [true], [], [false, false], [], []⟩,
    some ⟨[12, 15], [true], [], [false, false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «ownership_rejects_a_view_used_after_its_anchor_is_dropped».«view».refused : refuses «ownership_rejects_a_view_used_after_its_anchor_is_dropped».«view» «ownership_rejects_a_view_used_after_its_anchor_is_dropped».«view».start 5 = true := by
  decide +kernel

set_option maxRecDepth 100000 in
theorem «ownership_rejects_a_view_used_after_its_anchor_is_dropped».«view».rejected : ¬ Accepted «ownership_rejects_a_view_used_after_its_anchor_is_dropped».«view» :=
  rejected_of_faults (ks := [.useAfterDrop, .danglingView]) (fuel := 40) (by decide +kernel)

/-- `ownership_rejects_a_view_used_after_its_anchor_is_dropped/projected loan`: accepted. `wf::module` refuses it beside the analysis: g3: a borrowed result is not the anchored lone result of a specialized signature -/
def «ownership_rejects_a_view_used_after_its_anchor_is_dropped».«projected loan» : Prog where
  slots := 2
  roots := 2
  views := []
  joins := []
  under := fun _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨1, [], false⟩]
    | 2 => [⟨0, [], false⟩]
    | 3 => [⟨0, [], false⟩]
    | 4 => [⟨0, [], false⟩]
    | _ => []
  base := fun
    | 5 => some (3, ⟨[], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := [⟨0, [], false⟩]
  cells := [.pair ⟨0, [], false⟩ none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
    ], .other [] [⟨1, [], []⟩]⟩,
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.write 0], none, false⟩,
      ⟨[], (some 2), false⟩,
      ⟨[.begin 1], none, false⟩,
      ⟨[.use 2], (some 2), false⟩,
    ], .other [] [⟨5, [(3, .none)], []⟩]⟩,
    ⟨[
      ⟨[.drop 4], (some 3), true⟩,
    ], .other [] [⟨3, [], []⟩]⟩,
    ⟨[
    ], .other [] []⟩,
    ⟨[
    ], .other [] []⟩,
    ⟨[
      ⟨[.use 5], none, false⟩,
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «ownership_rejects_a_view_used_after_its_anchor_is_dropped».«projected loan».start : Nat → Option AState := table «ownership_rejects_a_view_used_after_its_anchor_is_dropped».«projected loan» [
    some ⟨[3], [], [], [false], [], []⟩,
    some ⟨[3], [], [], [false], [], []⟩,
    some ⟨[3], [], [], [false], [], []⟩,
    some ⟨[12], [], [], [false], [], []⟩,
    none,
    some ⟨[3], [], [], [false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «ownership_rejects_a_view_used_after_its_anchor_is_dropped».«projected loan».accepted : Accepted «ownership_rejects_a_view_used_after_its_anchor_is_dropped».«projected loan» :=
  ⟨«ownership_rejects_a_view_used_after_its_anchor_is_dropped».«projected loan».start, by decide +kernel⟩

/-- `ownership_rejects_a_view_used_after_its_anchor_is_dropped/projected loan_2`: accepted. `wf::module` refuses it beside the analysis: g3: a borrowed result is not the anchored lone result of a specialized signature -/
def «ownership_rejects_a_view_used_after_its_anchor_is_dropped».«projected loan_2» : Prog where
  slots := 2
  roots := 2
  views := []
  joins := []
  under := fun _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨1, [], false⟩]
    | 2 => [⟨0, [], false⟩]
    | 3 => [⟨0, [], false⟩]
    | 4 => [⟨0, [], false⟩]
    | _ => []
  base := fun
    | 5 => some (3, ⟨[], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := [⟨0, [], false⟩]
  cells := [.pair ⟨0, [], false⟩ none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
    ], .other [] [⟨1, [], []⟩]⟩,
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.write 0], none, false⟩,
      ⟨[], (some 2), false⟩,
      ⟨[.begin 1], none, false⟩,
      ⟨[.use 2], (some 2), false⟩,
      ⟨[.drop 3], (some 4), true⟩,
    ], .other [] [⟨5, [(3, .none)], []⟩]⟩,
    ⟨[
      ⟨[.drop 4], (some 3), true⟩,
    ], .other [] [⟨3, [], []⟩]⟩,
    ⟨[
    ], .other [] []⟩,
    ⟨[
    ], .other [] []⟩,
    ⟨[
      ⟨[.use 5], none, false⟩,
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «ownership_rejects_a_view_used_after_its_anchor_is_dropped».«projected loan_2».start : Nat → Option AState := table «ownership_rejects_a_view_used_after_its_anchor_is_dropped».«projected loan_2» [
    some ⟨[3], [], [], [false], [], []⟩,
    some ⟨[3], [], [], [false], [], []⟩,
    some ⟨[3], [], [], [false], [], []⟩,
    some ⟨[12], [], [], [false], [], []⟩,
    some ⟨[12], [], [], [false], [], []⟩,
    some ⟨[12], [], [], [false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «ownership_rejects_a_view_used_after_its_anchor_is_dropped».«projected loan_2».accepted : Accepted «ownership_rejects_a_view_used_after_its_anchor_is_dropped».«projected loan_2» :=
  ⟨«ownership_rejects_a_view_used_after_its_anchor_is_dropped».«projected loan_2».start, by decide +kernel⟩

/-- `ownership_drops_a_joined_place_only_where_the_join_is_bound/cleared`: accepted. -/
def «ownership_drops_a_joined_place_only_where_the_join_is_bound».«cleared» : Prog where
  slots := 3
  roots := 5
  views := [false, false]
  joins := [4]
  under := fun
    | 0 => [⟨3, [], false⟩]
    | 1 => [⟨4, [], false⟩]
    | 4 => [⟨0, [], false⟩, ⟨1, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨4, [], false⟩]
    | 2 => [⟨1, [], false⟩]
    | 3 => [⟨0, [], false⟩, ⟨1, [], false⟩]
    | 4 => [⟨2, [], false⟩]
    | _ => []
  base := fun
    | 1 => some (1, ⟨[], false⟩)
    | 3 => some (4, ⟨[], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := [⟨4, [], false⟩, ⟨0, [], false⟩, ⟨1, [], false⟩, ⟨5, [], false⟩]
  cells := [.pair ⟨4, [], false⟩ none,
    .pair ⟨0, [], false⟩ none,
    .pair ⟨1, [], false⟩ none,
    .pair ⟨5, [], false⟩ none,
    .pair ⟨1, [], false⟩ (some 2),
    .bind ⟨0, [], false⟩ ⟨5, [], false⟩ 1 none,
    .bind ⟨1, [], false⟩ ⟨5, [], false⟩ 2 none,
    .bind ⟨1, [], false⟩ ⟨5, [], false⟩ 4 (some 2)]
  borrows := []
  reads := [2]
  blocks := [
    ⟨[
      ⟨[.begin 1], none, false⟩,
      ⟨[.use 1, .drop 1, .write 2], none, false⟩,
      ⟨[.begin 2, .flag 2 none], none, false⟩,
      ⟨[.write 4, .flag 2 (some true)], none, false⟩,
    ], .other [] [⟨1, [], []⟩, ⟨2, [], []⟩]⟩,
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.write 0], none, false⟩,
    ], .other [] [⟨3, [(4, .at ⟨0, [], false⟩)], []⟩]⟩,
    ⟨[
      ⟨[.write 4, .flag 2 (some false)], none, false⟩,
    ], .other [] [⟨3, [(4, .at ⟨1, [], false⟩)], []⟩]⟩,
    ⟨[
      ⟨[.drop 3], none, true⟩,
      ⟨[.use 4, .fresh 0], none, false⟩,
    ], .flagBranch 0 ⟨4, [], []⟩ ⟨5, [], []⟩⟩,
    ⟨[
      ⟨[.drop 2], none, true⟩,
    ], .other [] [⟨5, [], []⟩]⟩,
    ⟨[
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «ownership_drops_a_joined_place_only_where_the_join_is_bound».«cleared».start : Nat → Option AState := table «ownership_drops_a_joined_place_only_where_the_join_is_bound».«cleared» [
    some ⟨[3, 3, 3, 3, 3, 3, 3, 3], [], [true], [false, false, false, false], [], []⟩,
    some ⟨[12, 3, 3, 3, 1, 3, 3, 1], [], [true], [false, false, false, false], [], []⟩,
    some ⟨[12, 3, 3, 3, 1, 3, 3, 1], [], [true], [false, false, false, false], [], []⟩,
    some ⟨[12, 3, 3, 3, 3, 15, 15, 9], [], [true], [false, false, false, false], [], []⟩,
    some ⟨[12, 15, 15, 12, 1, 15, 15, 1], [], [false], [false, false, false, false], [], []⟩,
    some ⟨[12, 15, 15, 12, 14, 15, 15, 9], [], [false], [false, false, false, false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «ownership_drops_a_joined_place_only_where_the_join_is_bound».«cleared».accepted : Accepted «ownership_drops_a_joined_place_only_where_the_join_is_bound».«cleared» :=
  ⟨«ownership_drops_a_joined_place_only_where_the_join_is_bound».«cleared».start, by decide +kernel⟩

/-- `ownership_drops_a_joined_place_only_where_the_join_is_bound/kept`: refused at `b4`, faulting [.doubleDrop, .danglingView]. -/
def «ownership_drops_a_joined_place_only_where_the_join_is_bound».«kept» : Prog where
  slots := 3
  roots := 5
  views := [false, false]
  joins := [4]
  under := fun
    | 0 => [⟨3, [], false⟩]
    | 1 => [⟨4, [], false⟩]
    | 4 => [⟨0, [], false⟩, ⟨1, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨4, [], false⟩]
    | 2 => [⟨1, [], false⟩]
    | 3 => [⟨0, [], false⟩, ⟨1, [], false⟩]
    | 4 => [⟨2, [], false⟩]
    | _ => []
  base := fun
    | 1 => some (1, ⟨[], false⟩)
    | 3 => some (4, ⟨[], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := [⟨4, [], false⟩, ⟨0, [], false⟩, ⟨1, [], false⟩, ⟨5, [], false⟩]
  cells := [.pair ⟨4, [], false⟩ none,
    .pair ⟨0, [], false⟩ none,
    .pair ⟨1, [], false⟩ none,
    .pair ⟨5, [], false⟩ none,
    .pair ⟨1, [], false⟩ (some 2),
    .bind ⟨0, [], false⟩ ⟨5, [], false⟩ 1 none,
    .bind ⟨1, [], false⟩ ⟨5, [], false⟩ 2 none,
    .bind ⟨1, [], false⟩ ⟨5, [], false⟩ 4 (some 2)]
  borrows := []
  reads := [2]
  blocks := [
    ⟨[
      ⟨[.begin 1], none, false⟩,
      ⟨[.use 1, .drop 1, .write 2], none, false⟩,
      ⟨[.begin 2, .flag 2 none], none, false⟩,
      ⟨[.write 4, .flag 2 (some true)], none, false⟩,
    ], .other [] [⟨1, [], []⟩, ⟨2, [], []⟩]⟩,
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.write 0], none, false⟩,
    ], .other [] [⟨3, [(4, .at ⟨0, [], false⟩)], []⟩]⟩,
    ⟨[
    ], .other [] [⟨3, [(4, .at ⟨1, [], false⟩)], []⟩]⟩,
    ⟨[
      ⟨[.drop 3], none, true⟩,
      ⟨[.use 4, .fresh 0], none, false⟩,
    ], .flagBranch 0 ⟨4, [], []⟩ ⟨5, [], []⟩⟩,
    ⟨[
      ⟨[.drop 2], none, true⟩,
    ], .other [] [⟨5, [], []⟩]⟩,
    ⟨[
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «ownership_drops_a_joined_place_only_where_the_join_is_bound».«kept».start : Nat → Option AState := table «ownership_drops_a_joined_place_only_where_the_join_is_bound».«kept» [
    some ⟨[3, 3, 3, 3, 3, 3, 3, 3], [], [true], [false, false, false, false], [], []⟩,
    some ⟨[12, 3, 3, 3, 1, 3, 3, 1], [], [true], [false, false, false, false], [], []⟩,
    some ⟨[12, 3, 3, 3, 1, 3, 3, 1], [], [true], [false, false, false, false], [], []⟩,
    some ⟨[12, 3, 3, 3, 1, 15, 15, 5], [], [true], [false, false, false, false], [], []⟩,
    some ⟨[12, 15, 15, 12, 5, 15, 15, 5], [], [false], [false, false, false, false], [], []⟩,
    some ⟨[12, 15, 15, 12, 4, 15, 15, 5], [], [false], [false, false, false, false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «ownership_drops_a_joined_place_only_where_the_join_is_bound».«kept».refused : refuses «ownership_drops_a_joined_place_only_where_the_join_is_bound».«kept» «ownership_drops_a_joined_place_only_where_the_join_is_bound».«kept».start 4 = true := by
  decide +kernel

set_option maxRecDepth 100000 in
theorem «ownership_drops_a_joined_place_only_where_the_join_is_bound».«kept».rejected : ¬ Accepted «ownership_drops_a_joined_place_only_where_the_join_is_bound».«kept» :=
  rejected_of_faults (ks := [.doubleDrop, .danglingView]) (fuel := 40) (by decide +kernel)

/-- `ownership_drops_a_joined_place_only_where_the_join_is_bound/cleared_2`: accepted. -/
def «ownership_drops_a_joined_place_only_where_the_join_is_bound».«cleared_2» : Prog where
  slots := 3
  roots := 5
  views := [false, false]
  joins := [4]
  under := fun
    | 0 => [⟨3, [], false⟩]
    | 1 => [⟨4, [], false⟩]
    | 4 => [⟨0, [], false⟩, ⟨1, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨4, [], false⟩]
    | 2 => [⟨1, [], false⟩]
    | 3 => [⟨0, [], false⟩, ⟨1, [], false⟩]
    | 4 => [⟨2, [], false⟩]
    | _ => []
  base := fun
    | 1 => some (1, ⟨[], false⟩)
    | 3 => some (4, ⟨[], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := [⟨4, [], false⟩, ⟨1, [], false⟩, ⟨0, [], false⟩, ⟨5, [], false⟩]
  cells := [.pair ⟨4, [], false⟩ none,
    .pair ⟨1, [], false⟩ none,
    .pair ⟨0, [], false⟩ none,
    .pair ⟨5, [], false⟩ none,
    .pair ⟨1, [], false⟩ (some 2),
    .bind ⟨1, [], false⟩ ⟨5, [], false⟩ 1 none,
    .bind ⟨1, [], false⟩ ⟨5, [], false⟩ 4 (some 2),
    .bind ⟨0, [], false⟩ ⟨5, [], false⟩ 2 none]
  borrows := []
  reads := [2]
  blocks := [
    ⟨[
      ⟨[.begin 1], none, false⟩,
      ⟨[.use 1, .drop 1, .write 2], none, false⟩,
      ⟨[.begin 2, .flag 2 none], none, false⟩,
      ⟨[.write 4, .flag 2 (some true)], none, false⟩,
    ], .other [] [⟨1, [], []⟩, ⟨2, [], []⟩]⟩,
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.write 0], none, false⟩,
    ], .other [] [⟨3, [(4, .at ⟨0, [], false⟩)], []⟩]⟩,
    ⟨[
      ⟨[.write 4, .flag 2 (some false)], none, false⟩,
    ], .other [] [⟨3, [(4, .at ⟨1, [], false⟩)], []⟩]⟩,
    ⟨[
      ⟨[.use 4, .fresh 0], none, false⟩,
    ], .flagBranch 0 ⟨4, [], []⟩ ⟨5, [], []⟩⟩,
    ⟨[
      ⟨[.drop 2], none, true⟩,
    ], .other [] [⟨5, [], []⟩]⟩,
    ⟨[
      ⟨[.use 3, .drop 3, .write 1], none, false⟩,
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «ownership_drops_a_joined_place_only_where_the_join_is_bound».«cleared_2».start : Nat → Option AState := table «ownership_drops_a_joined_place_only_where_the_join_is_bound».«cleared_2» [
    some ⟨[3, 3, 3, 3, 3, 3, 3, 3], [], [true], [false, false, false, false], [], []⟩,
    some ⟨[12, 3, 3, 3, 1, 3, 1, 3], [], [true], [false, false, false, false], [], []⟩,
    some ⟨[12, 3, 3, 3, 1, 3, 1, 3], [], [true], [false, false, false, false], [], []⟩,
    some ⟨[12, 3, 3, 3, 3, 15, 9, 15], [], [true], [false, false, false, false], [], []⟩,
    some ⟨[12, 3, 3, 3, 1, 15, 1, 15], [], [false], [false, false, false, false], [], []⟩,
    some ⟨[12, 15, 3, 3, 6, 15, 9, 15], [], [false], [false, false, false, false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «ownership_drops_a_joined_place_only_where_the_join_is_bound».«cleared_2».accepted : Accepted «ownership_drops_a_joined_place_only_where_the_join_is_bound».«cleared_2» :=
  ⟨«ownership_drops_a_joined_place_only_where_the_join_is_bound».«cleared_2».start, by decide +kernel⟩

/-- `ownership_drops_a_joined_place_only_where_the_join_is_bound/kept_2`: refused at `b5`, faulting [.useAfterDrop, .danglingView]. -/
def «ownership_drops_a_joined_place_only_where_the_join_is_bound».«kept_2» : Prog where
  slots := 3
  roots := 5
  views := [false, false]
  joins := [4]
  under := fun
    | 0 => [⟨3, [], false⟩]
    | 1 => [⟨4, [], false⟩]
    | 4 => [⟨0, [], false⟩, ⟨1, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨4, [], false⟩]
    | 2 => [⟨1, [], false⟩]
    | 3 => [⟨0, [], false⟩, ⟨1, [], false⟩]
    | 4 => [⟨2, [], false⟩]
    | _ => []
  base := fun
    | 1 => some (1, ⟨[], false⟩)
    | 3 => some (4, ⟨[], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := [⟨4, [], false⟩, ⟨1, [], false⟩, ⟨0, [], false⟩, ⟨5, [], false⟩]
  cells := [.pair ⟨4, [], false⟩ none,
    .pair ⟨1, [], false⟩ none,
    .pair ⟨0, [], false⟩ none,
    .pair ⟨5, [], false⟩ none,
    .pair ⟨1, [], false⟩ (some 2),
    .bind ⟨1, [], false⟩ ⟨5, [], false⟩ 1 none,
    .bind ⟨1, [], false⟩ ⟨5, [], false⟩ 4 (some 2),
    .bind ⟨0, [], false⟩ ⟨5, [], false⟩ 2 none]
  borrows := []
  reads := [2]
  blocks := [
    ⟨[
      ⟨[.begin 1], none, false⟩,
      ⟨[.use 1, .drop 1, .write 2], none, false⟩,
      ⟨[.begin 2, .flag 2 none], none, false⟩,
      ⟨[.write 4, .flag 2 (some true)], none, false⟩,
    ], .other [] [⟨1, [], []⟩, ⟨2, [], []⟩]⟩,
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.write 0], none, false⟩,
    ], .other [] [⟨3, [(4, .at ⟨0, [], false⟩)], []⟩]⟩,
    ⟨[
    ], .other [] [⟨3, [(4, .at ⟨1, [], false⟩)], []⟩]⟩,
    ⟨[
      ⟨[.use 4, .fresh 0], none, false⟩,
    ], .flagBranch 0 ⟨4, [], []⟩ ⟨5, [], []⟩⟩,
    ⟨[
      ⟨[.drop 2], none, true⟩,
    ], .other [] [⟨5, [], []⟩]⟩,
    ⟨[
      ⟨[.use 3, .drop 3, .write 1], none, false⟩,
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «ownership_drops_a_joined_place_only_where_the_join_is_bound».«kept_2».start : Nat → Option AState := table «ownership_drops_a_joined_place_only_where_the_join_is_bound».«kept_2» [
    some ⟨[3, 3, 3, 3, 3, 3, 3, 3], [], [true], [false, false, false, false], [], []⟩,
    some ⟨[12, 3, 3, 3, 1, 3, 1, 3], [], [true], [false, false, false, false], [], []⟩,
    some ⟨[12, 3, 3, 3, 1, 3, 1, 3], [], [true], [false, false, false, false], [], []⟩,
    some ⟨[12, 3, 3, 3, 1, 15, 5, 15], [], [true], [false, false, false, false], [], []⟩,
    some ⟨[12, 3, 3, 3, 1, 15, 5, 15], [], [false], [false, false, false, false], [], []⟩,
    some ⟨[12, 15, 3, 15, 4, 15, 5, 15], [], [false], [false, false, false, false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «ownership_drops_a_joined_place_only_where_the_join_is_bound».«kept_2».refused : refuses «ownership_drops_a_joined_place_only_where_the_join_is_bound».«kept_2» «ownership_drops_a_joined_place_only_where_the_join_is_bound».«kept_2».start 5 = true := by
  decide +kernel

set_option maxRecDepth 100000 in
theorem «ownership_drops_a_joined_place_only_where_the_join_is_bound».«kept_2».rejected : ¬ Accepted «ownership_drops_a_joined_place_only_where_the_join_is_bound».«kept_2» :=
  rejected_of_faults (ks := [.useAfterDrop, .danglingView]) (fuel := 40) (by decide +kernel)

/-- `ownership_rejects_entry_backedge_stale_flag_nonstore_flag_and_partial_write/entry_edge`: refused at `b0`, faulting [.doubleDrop, .danglingView]. -/
def «ownership_rejects_entry_backedge_stale_flag_nonstore_flag_and_partial_write».«entry_edge» : Prog where
  slots := 0
  roots := 2
  views := [false, false]
  joins := []
  under := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨1, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨1, [], false⟩]
    | _ => []
  base := fun
    | 0 => some (1, ⟨[], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := [⟨1, [], false⟩]
  cells := [.pair ⟨1, [], false⟩ none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.drop 0], none, true⟩,
    ], .other [] [⟨1, [], []⟩, ⟨2, [], []⟩]⟩,
    ⟨[
    ], .other [] [⟨0, [(1, .param 1)], []⟩]⟩,
    ⟨[
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «ownership_rejects_entry_backedge_stale_flag_nonstore_flag_and_partial_write».«entry_edge».start : Nat → Option AState := table «ownership_rejects_entry_backedge_stale_flag_nonstore_flag_and_partial_write».«entry_edge» [
    some ⟨[15], [], [], [false], [], []⟩,
    some ⟨[12], [], [], [false], [], []⟩,
    some ⟨[12], [], [], [false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «ownership_rejects_entry_backedge_stale_flag_nonstore_flag_and_partial_write».«entry_edge».refused : refuses «ownership_rejects_entry_backedge_stale_flag_nonstore_flag_and_partial_write».«entry_edge» «ownership_rejects_entry_backedge_stale_flag_nonstore_flag_and_partial_write».«entry_edge».start 0 = true := by
  decide +kernel

set_option maxRecDepth 100000 in
theorem «ownership_rejects_entry_backedge_stale_flag_nonstore_flag_and_partial_write».«entry_edge».rejected : ¬ Accepted «ownership_rejects_entry_backedge_stale_flag_nonstore_flag_and_partial_write».«entry_edge» :=
  rejected_of_faults (ks := [.doubleDrop, .danglingView]) (fuel := 40) (by decide +kernel)

/-- `ownership_rejects_entry_backedge_stale_flag_nonstore_flag_and_partial_write/stale_flag_read`: refused at `b1`, faulting [.doubleDrop, .danglingView]. -/
def «ownership_rejects_entry_backedge_stale_flag_nonstore_flag_and_partial_write».«stale_flag_read» : Prog where
  slots := 3
  roots := 5
  views := [false, false]
  joins := []
  under := fun
    | 0 => [⟨3, [], false⟩]
    | 1 => [⟨4, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨4, [], false⟩]
    | 2 => [⟨1, [], false⟩]
    | 3 => [⟨2, [], false⟩]
    | _ => []
  base := fun
    | 1 => some (1, ⟨[], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := [⟨4, [], false⟩, ⟨0, [], false⟩]
  cells := [.pair ⟨4, [], false⟩ none,
    .pair ⟨0, [], false⟩ none,
    .pair ⟨0, [], false⟩ (some 1)]
  borrows := []
  reads := [1]
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .drop 1, .write 0], none, false⟩,
      ⟨[.begin 1, .flag 1 none], none, false⟩,
      ⟨[.begin 2], none, false⟩,
      ⟨[.write 2, .flag 1 (some true)], none, false⟩,
      ⟨[.use 2, .fresh 0], none, false⟩,
      ⟨[.drop 0], none, true⟩,
      ⟨[.write 2, .flag 1 (some false)], none, false⟩,
    ], .flagBranch 0 ⟨1, [], []⟩ ⟨2, [], []⟩⟩,
    ⟨[
      ⟨[.drop 0], none, true⟩,
    ], .other [] [⟨3, [], []⟩]⟩,
    ⟨[
    ], .other [] [⟨3, [], []⟩]⟩,
    ⟨[
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «ownership_rejects_entry_backedge_stale_flag_nonstore_flag_and_partial_write».«stale_flag_read».start : Nat → Option AState := table «ownership_rejects_entry_backedge_stale_flag_nonstore_flag_and_partial_write».«stale_flag_read» [
    some ⟨[3, 3, 3], [], [true], [false, false], [], []⟩,
    some ⟨[12, 12, 8], [], [true], [false, false], [], []⟩,
    some ⟨[12, 12, 8], [], [true], [false, false], [], []⟩,
    some ⟨[12, 12, 8], [], [true], [false, false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «ownership_rejects_entry_backedge_stale_flag_nonstore_flag_and_partial_write».«stale_flag_read».refused : refuses «ownership_rejects_entry_backedge_stale_flag_nonstore_flag_and_partial_write».«stale_flag_read» «ownership_rejects_entry_backedge_stale_flag_nonstore_flag_and_partial_write».«stale_flag_read».start 1 = true := by
  decide +kernel

set_option maxRecDepth 100000 in
theorem «ownership_rejects_entry_backedge_stale_flag_nonstore_flag_and_partial_write».«stale_flag_read».rejected : ¬ Accepted «ownership_rejects_entry_backedge_stale_flag_nonstore_flag_and_partial_write».«stale_flag_read» :=
  rejected_of_faults (ks := [.doubleDrop, .danglingView]) (fuel := 40) (by decide +kernel)

/-- `ownership_rejects_entry_backedge_stale_flag_nonstore_flag_and_partial_write/fresh_flag_read`: accepted. -/
def «ownership_rejects_entry_backedge_stale_flag_nonstore_flag_and_partial_write».«fresh_flag_read» : Prog where
  slots := 3
  roots := 5
  views := [false, false]
  joins := []
  under := fun
    | 0 => [⟨3, [], false⟩]
    | 1 => [⟨4, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨4, [], false⟩]
    | 2 => [⟨1, [], false⟩]
    | 3 => [⟨2, [], false⟩]
    | _ => []
  base := fun
    | 1 => some (1, ⟨[], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := [⟨4, [], false⟩, ⟨0, [], false⟩]
  cells := [.pair ⟨4, [], false⟩ none,
    .pair ⟨0, [], false⟩ none,
    .pair ⟨0, [], false⟩ (some 1)]
  borrows := []
  reads := [1]
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .drop 1, .write 0], none, false⟩,
      ⟨[.begin 1, .flag 1 none], none, false⟩,
      ⟨[.begin 2], none, false⟩,
      ⟨[.write 2, .flag 1 (some true)], none, false⟩,
      ⟨[.drop 0], none, true⟩,
      ⟨[.write 2, .flag 1 (some false)], none, false⟩,
      ⟨[.use 2, .fresh 0], none, false⟩,
    ], .flagBranch 0 ⟨1, [], []⟩ ⟨2, [], []⟩⟩,
    ⟨[
      ⟨[.drop 0], none, true⟩,
    ], .other [] [⟨3, [], []⟩]⟩,
    ⟨[
    ], .other [] [⟨3, [], []⟩]⟩,
    ⟨[
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «ownership_rejects_entry_backedge_stale_flag_nonstore_flag_and_partial_write».«fresh_flag_read».start : Nat → Option AState := table «ownership_rejects_entry_backedge_stale_flag_nonstore_flag_and_partial_write».«fresh_flag_read» [
    some ⟨[3, 3, 3], [], [true], [false, false], [], []⟩,
    some ⟨[12, 12, 0], [], [false], [false, false], [], []⟩,
    some ⟨[12, 12, 8], [], [false], [false, false], [], []⟩,
    some ⟨[12, 12, 8], [], [false], [false, false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «ownership_rejects_entry_backedge_stale_flag_nonstore_flag_and_partial_write».«fresh_flag_read».accepted : Accepted «ownership_rejects_entry_backedge_stale_flag_nonstore_flag_and_partial_write».«fresh_flag_read» :=
  ⟨«ownership_rejects_entry_backedge_stale_flag_nonstore_flag_and_partial_write».«fresh_flag_read».start, by decide +kernel⟩

/-- `ownership_rejects_entry_backedge_stale_flag_nonstore_flag_and_partial_write/copy_into_flag`: refused at `b1`, faulting [.doubleDrop, .danglingView]. -/
def «ownership_rejects_entry_backedge_stale_flag_nonstore_flag_and_partial_write».«copy_into_flag» : Prog where
  slots := 3
  roots := 5
  views := [false, false]
  joins := []
  under := fun
    | 0 => [⟨3, [], false⟩]
    | 1 => [⟨4, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨4, [], false⟩]
    | 2 => [⟨1, [], false⟩]
    | 3 => [⟨2, [], false⟩]
    | _ => []
  base := fun
    | 1 => some (1, ⟨[], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := [⟨4, [], false⟩, ⟨0, [], false⟩]
  cells := [.pair ⟨4, [], false⟩ none,
    .pair ⟨0, [], false⟩ none,
    .pair ⟨0, [], false⟩ (some 1)]
  borrows := []
  reads := [1]
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .drop 1, .write 0], none, false⟩,
      ⟨[.begin 1, .flag 1 none], none, false⟩,
      ⟨[.begin 2], none, false⟩,
      ⟨[.write 2, .flag 1 (some false)], none, false⟩,
      ⟨[.write 3, .flag 2 (some true)], none, false⟩,
      ⟨[.use 3, .write 2], none, false⟩,
      ⟨[.drop 0], none, true⟩,
      ⟨[.use 2, .fresh 0], none, false⟩,
    ], .flagBranch 0 ⟨1, [], []⟩ ⟨2, [], []⟩⟩,
    ⟨[
      ⟨[.drop 0], none, true⟩,
    ], .other [] [⟨3, [], []⟩]⟩,
    ⟨[
    ], .other [] [⟨3, [], []⟩]⟩,
    ⟨[
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «ownership_rejects_entry_backedge_stale_flag_nonstore_flag_and_partial_write».«copy_into_flag».start : Nat → Option AState := table «ownership_rejects_entry_backedge_stale_flag_nonstore_flag_and_partial_write».«copy_into_flag» [
    some ⟨[3, 3, 3], [], [true], [false, false], [], []⟩,
    some ⟨[12, 12, 4], [], [false], [false, false], [], []⟩,
    some ⟨[12, 12, 8], [], [false], [false, false], [], []⟩,
    some ⟨[12, 12, 12], [], [false], [false, false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «ownership_rejects_entry_backedge_stale_flag_nonstore_flag_and_partial_write».«copy_into_flag».refused : refuses «ownership_rejects_entry_backedge_stale_flag_nonstore_flag_and_partial_write».«copy_into_flag» «ownership_rejects_entry_backedge_stale_flag_nonstore_flag_and_partial_write».«copy_into_flag».start 1 = true := by
  decide +kernel

set_option maxRecDepth 100000 in
theorem «ownership_rejects_entry_backedge_stale_flag_nonstore_flag_and_partial_write».«copy_into_flag».rejected : ¬ Accepted «ownership_rejects_entry_backedge_stale_flag_nonstore_flag_and_partial_write».«copy_into_flag» :=
  rejected_of_faults (ks := [.doubleDrop, .danglingView]) (fuel := 40) (by decide +kernel)

/-- `ownership_rejects_entry_backedge_stale_flag_nonstore_flag_and_partial_write/partial_write`: refused at `b0`, faulting [.doubleDrop, .danglingView]. -/
def «ownership_rejects_entry_backedge_stale_flag_nonstore_flag_and_partial_write».«partial_write» : Prog where
  slots := 1
  roots := 4
  views := [false, false, false]
  joins := []
  under := fun
    | 0 => [⟨1, [], false⟩]
    | 1 => [⟨2, [], false⟩]
    | 4 => [⟨3, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨2, [], false⟩]
    | 2 => [⟨0, [(0, 0, 0)], false⟩]
    | 3 => [⟨0, [(0, 1, 0)], false⟩]
    | 4 => [⟨3, [], false⟩]
    | _ => []
  base := fun
    | 1 => some (1, ⟨[], false⟩)
    | 4 => some (4, ⟨[], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := [⟨2, [], false⟩, ⟨0, [], false⟩, ⟨3, [], false⟩, ⟨0, [(0, 1, 0)], false⟩]
  cells := [.pair ⟨2, [], false⟩ none,
    .pair ⟨0, [], false⟩ none,
    .pair ⟨3, [], false⟩ none,
    .pair ⟨0, [(0, 1, 0)], false⟩ none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .drop 1, .write 0], none, false⟩,
      ⟨[.drop 0], none, true⟩,
      ⟨[.use 4, .drop 4, .write 2], none, false⟩,
      ⟨[.drop 3], none, true⟩,
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «ownership_rejects_entry_backedge_stale_flag_nonstore_flag_and_partial_write».«partial_write».start : Nat → Option AState := table «ownership_rejects_entry_backedge_stale_flag_nonstore_flag_and_partial_write».«partial_write» [
    some ⟨[3, 3, 3, 3], [], [], [false, false, false, false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «ownership_rejects_entry_backedge_stale_flag_nonstore_flag_and_partial_write».«partial_write».refused : refuses «ownership_rejects_entry_backedge_stale_flag_nonstore_flag_and_partial_write».«partial_write» «ownership_rejects_entry_backedge_stale_flag_nonstore_flag_and_partial_write».«partial_write».start 0 = true := by
  decide +kernel

set_option maxRecDepth 100000 in
theorem «ownership_rejects_entry_backedge_stale_flag_nonstore_flag_and_partial_write».«partial_write».rejected : ¬ Accepted «ownership_rejects_entry_backedge_stale_flag_nonstore_flag_and_partial_write».«partial_write» :=
  rejected_of_faults (ks := [.doubleDrop, .danglingView]) (fuel := 40) (by decide +kernel)

/-- `ownership_rejects_dead_anchor_and_escaping_local_returns/dead_anchor`: refused at `b1`, faulting [.useAfterDrop, .danglingView]. -/
def «ownership_rejects_dead_anchor_and_escaping_local_returns».«dead_anchor» : Prog where
  slots := 2
  roots := 2
  views := []
  joins := []
  under := fun
    | 3 => [⟨1, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨1, [], false⟩]
    | 2 => [⟨0, [], false⟩]
    | 3 => [⟨1, [], false⟩]
    | _ => []
  base := fun
    | 3 => some (3, ⟨[], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := [⟨1, [], false⟩]
  cells := [.pair ⟨1, [], false⟩ none]
  borrows := [⟨[⟨1, [], false⟩], [⟨0, [], false⟩]⟩]
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.write 0], none, false⟩,
      ⟨[.point 0 (.slot 0)], none, false⟩,
      ⟨[.begin 1], none, false⟩,
      ⟨[.write 1, .live 0, .use 2, .lend 0], none, false⟩,
      ⟨[.dead 0], none, false⟩,
    ], .other [] [⟨1, [(3, .at ⟨1, [], false⟩)], []⟩]⟩,
    ⟨[
      ⟨[.use 3], none, false⟩,
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []
  refs := [[.slot 0]]

/-- `solve`'s block start states. -/
def «ownership_rejects_dead_anchor_and_escaping_local_returns».«dead_anchor».start : Nat → Option AState := table «ownership_rejects_dead_anchor_and_escaping_local_returns».«dead_anchor» [
    some ⟨[3], [false], [], [false], [], []⟩,
    some ⟨[15], [true], [], [false], [], [0]⟩,
  ]

set_option maxRecDepth 100000 in
theorem «ownership_rejects_dead_anchor_and_escaping_local_returns».«dead_anchor».refused : refuses «ownership_rejects_dead_anchor_and_escaping_local_returns».«dead_anchor» «ownership_rejects_dead_anchor_and_escaping_local_returns».«dead_anchor».start 1 = true := by
  decide +kernel

set_option maxRecDepth 100000 in
theorem «ownership_rejects_dead_anchor_and_escaping_local_returns».«dead_anchor».rejected : ¬ Accepted «ownership_rejects_dead_anchor_and_escaping_local_returns».«dead_anchor» :=
  rejected_of_faults (ks := [.useAfterDrop, .danglingView]) (fuel := 40) (by decide +kernel)

/-- `wf_module_with_budget_bounds_scratch_and_deadline/budgeted`: accepted. -/
def «wf_module_with_budget_bounds_scratch_and_deadline».«budgeted» : Prog where
  slots := 1
  roots := 3
  views := [false, false]
  joins := []
  under := fun
    | 0 => [⟨1, [], false⟩]
    | 1 => [⟨2, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨2, [], false⟩]
    | _ => []
  base := fun
    | 1 => some (1, ⟨[], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := [⟨2, [], false⟩, ⟨0, [], false⟩]
  cells := [.pair ⟨2, [], false⟩ none,
    .pair ⟨0, [], false⟩ none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .drop 1, .write 0], none, false⟩,
      ⟨[.drop 0], none, true⟩,
      ⟨[.dead 0], none, false⟩,
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «wf_module_with_budget_bounds_scratch_and_deadline».«budgeted».start : Nat → Option AState := table «wf_module_with_budget_bounds_scratch_and_deadline».«budgeted» [
    some ⟨[3, 3], [], [], [false, false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «wf_module_with_budget_bounds_scratch_and_deadline».«budgeted».accepted : Accepted «wf_module_with_budget_bounds_scratch_and_deadline».«budgeted» :=
  ⟨«wf_module_with_budget_bounds_scratch_and_deadline».«budgeted».start, by decide +kernel⟩

/-- `mutable_call_checks_the_places_carried_by_block_parameters/siblings`: accepted. -/
def «mutable_call_checks_the_places_carried_by_block_parameters».«siblings» : Prog where
  slots := 0
  roots := 1
  views := [false]
  joins := []
  under := fun
    | 0 => [⟨0, [], false⟩]
    | 2 => [⟨0, [(0, 1, 0)], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨0, [(0, 1, 0)], false⟩]
    | 2 => [⟨0, [(0, 1, 0)], false⟩]
    | 3 => [⟨0, [(0, 0, 0)], false⟩]
    | _ => []
  base := fun
    | 0 => some (0, ⟨[], false⟩)
    | 1 => some (0, ⟨[(0, 1, 0)], false⟩)
    | 2 => some (2, ⟨[], false⟩)
    | 3 => some (0, ⟨[(0, 0, 0)], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := []
  cells := []
  borrows := []
  reads := []
  blocks := [
    ⟨[
    ], .other [] [⟨1, [(2, .ptr 0 ⟨[(0, 1, 0)], false⟩)], []⟩]⟩,
    ⟨[
      ⟨[.use 3, .write 3, .use 2], none, false⟩,
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «mutable_call_checks_the_places_carried_by_block_parameters».«siblings».start : Nat → Option AState := table «mutable_call_checks_the_places_carried_by_block_parameters».«siblings» [
    some ⟨[], [], [], [], [], []⟩,
    some ⟨[], [], [], [], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «mutable_call_checks_the_places_carried_by_block_parameters».«siblings».accepted : Accepted «mutable_call_checks_the_places_carried_by_block_parameters».«siblings» :=
  ⟨«mutable_call_checks_the_places_carried_by_block_parameters».«siblings».start, by decide +kernel⟩

/-- `storage_dead_leaves_a_dropped_place_dropped/reuse`: accepted. -/
def «storage_dead_leaves_a_dropped_place_dropped».«reuse» : Prog where
  slots := 1
  roots := 3
  views := [false, false]
  joins := []
  under := fun
    | 0 => [⟨1, [], false⟩]
    | 1 => [⟨2, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨1, [], false⟩]
    | _ => []
  base := fun
    | 1 => some (0, ⟨[], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := [⟨0, [], false⟩]
  cells := [.pair ⟨0, [], false⟩ none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
    ], .other [] [⟨1, [], []⟩]⟩,
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.write 0], none, false⟩,
      ⟨[.drop 0], none, true⟩,
      ⟨[.dead 0], none, false⟩,
    ], .other [] [⟨1, [], []⟩, ⟨2, [], []⟩]⟩,
    ⟨[
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «storage_dead_leaves_a_dropped_place_dropped».«reuse».start : Nat → Option AState := table «storage_dead_leaves_a_dropped_place_dropped».«reuse» [
    some ⟨[3], [], [], [false], [], []⟩,
    some ⟨[15], [], [], [false], [], []⟩,
    some ⟨[12], [], [], [false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «storage_dead_leaves_a_dropped_place_dropped».«reuse».accepted : Accepted «storage_dead_leaves_a_dropped_place_dropped».«reuse» :=
  ⟨«storage_dead_leaves_a_dropped_place_dropped».«reuse».start, by decide +kernel⟩

/-- `storage_dead_leaves_a_dropped_place_dropped/dead`: refused at `b1`, faulting [.doubleDrop, .danglingView]. -/
def «storage_dead_leaves_a_dropped_place_dropped».«dead» : Prog where
  slots := 1
  roots := 3
  views := [false, false]
  joins := []
  under := fun
    | 0 => [⟨1, [], false⟩]
    | 1 => [⟨2, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨1, [], false⟩]
    | _ => []
  base := fun
    | 1 => some (0, ⟨[], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := [⟨0, [], false⟩]
  cells := [.pair ⟨0, [], false⟩ none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
    ], .other [] [⟨1, [], []⟩]⟩,
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.write 0], none, false⟩,
      ⟨[.drop 0], none, true⟩,
      ⟨[.dead 0], none, false⟩,
      ⟨[.drop 0], none, true⟩,
    ], .other [] [⟨1, [], []⟩, ⟨2, [], []⟩]⟩,
    ⟨[
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «storage_dead_leaves_a_dropped_place_dropped».«dead».start : Nat → Option AState := table «storage_dead_leaves_a_dropped_place_dropped».«dead» [
    some ⟨[3], [], [], [false], [], []⟩,
    some ⟨[15], [], [], [false], [], []⟩,
    some ⟨[12], [], [], [false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «storage_dead_leaves_a_dropped_place_dropped».«dead».refused : refuses «storage_dead_leaves_a_dropped_place_dropped».«dead» «storage_dead_leaves_a_dropped_place_dropped».«dead».start 1 = true := by
  decide +kernel

set_option maxRecDepth 100000 in
theorem «storage_dead_leaves_a_dropped_place_dropped».«dead».rejected : ¬ Accepted «storage_dead_leaves_a_dropped_place_dropped».«dead» :=
  rejected_of_faults (ks := [.doubleDrop, .danglingView]) (fuel := 40) (by decide +kernel)

/-- `rewriting_an_anchor_ends_the_view_at_the_write/before`: accepted. -/
def «rewriting_an_anchor_ends_the_view_at_the_write».«before» : Prog where
  slots := 1
  roots := 2
  views := [false]
  joins := []
  under := fun
    | 0 => [⟨1, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨1, [], false⟩]
    | 1 => [⟨0, [], false⟩]
    | 2 => [⟨1, [(0, 0, 0)], false⟩]
    | _ => []
  base := fun
    | 0 => some (0, ⟨[], false⟩)
    | 2 => some (0, ⟨[(0, 0, 0)], false⟩)
    | _ => none
  sole := fun p => [⟨0, [], false⟩].contains p
  tracked := [⟨0, [], false⟩]
  cells := [.pair ⟨0, [], false⟩ none]
  borrows := [⟨[⟨0, [], false⟩], [⟨1, [], false⟩]⟩]
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.write 1, .use 0, .lend 0], none, false⟩,
      ⟨[.use 1], none, false⟩,
      ⟨[.write 2], none, false⟩,
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «rewriting_an_anchor_ends_the_view_at_the_write».«before».start : Nat → Option AState := table «rewriting_an_anchor_ends_the_view_at_the_write».«before» [
    some ⟨[3], [false], [], [false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «rewriting_an_anchor_ends_the_view_at_the_write».«before».accepted : Accepted «rewriting_an_anchor_ends_the_view_at_the_write».«before» :=
  ⟨«rewriting_an_anchor_ends_the_view_at_the_write».«before».start, by decide +kernel⟩

/-- `rewriting_an_anchor_ends_the_view_at_the_write/after`: refused at `b0`, faulting [.useAfterDrop, .danglingView]. -/
def «rewriting_an_anchor_ends_the_view_at_the_write».«after» : Prog where
  slots := 1
  roots := 2
  views := [false]
  joins := []
  under := fun
    | 0 => [⟨1, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨1, [], false⟩]
    | 1 => [⟨0, [], false⟩]
    | 2 => [⟨1, [(0, 0, 0)], false⟩]
    | _ => []
  base := fun
    | 0 => some (0, ⟨[], false⟩)
    | 2 => some (0, ⟨[(0, 0, 0)], false⟩)
    | _ => none
  sole := fun p => [⟨0, [], false⟩].contains p
  tracked := [⟨0, [], false⟩]
  cells := [.pair ⟨0, [], false⟩ none]
  borrows := [⟨[⟨0, [], false⟩], [⟨1, [], false⟩]⟩]
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.write 1, .use 0, .lend 0], none, false⟩,
      ⟨[.write 2], none, false⟩,
      ⟨[.use 1], none, false⟩,
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «rewriting_an_anchor_ends_the_view_at_the_write».«after».start : Nat → Option AState := table «rewriting_an_anchor_ends_the_view_at_the_write».«after» [
    some ⟨[3], [false], [], [false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «rewriting_an_anchor_ends_the_view_at_the_write».«after».refused : refuses «rewriting_an_anchor_ends_the_view_at_the_write».«after» «rewriting_an_anchor_ends_the_view_at_the_write».«after».start 0 = true := by
  decide +kernel

set_option maxRecDepth 100000 in
theorem «rewriting_an_anchor_ends_the_view_at_the_write».«after».rejected : ¬ Accepted «rewriting_an_anchor_ends_the_view_at_the_write».«after» :=
  rejected_of_faults (ks := [.useAfterDrop, .danglingView]) (fuel := 40) (by decide +kernel)

/-- `a_parameter_that_may_be_a_slot_or_a_heap_pointer_is_a_join/built`: accepted. -/
def «a_parameter_that_may_be_a_slot_or_a_heap_pointer_is_a_join».«built» : Prog where
  slots := 1
  roots := 4
  views := [false, false, false]
  joins := [5]
  under := fun
    | 0 => [⟨1, [], false⟩]
    | 1 => [⟨2, [], false⟩]
    | 5 => [⟨0, [], false⟩]
    | 7 => [⟨3, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨1, [], false⟩]
    | 2 => [⟨0, [], false⟩]
    | 3 => [⟨0, [(0, 0, 0)], false⟩]
    | 4 => [⟨0, [(0, 1, 0)], false⟩]
    | 5 => [⟨3, [], false⟩]
    | _ => []
  base := fun
    | 1 => some (0, ⟨[], false⟩)
    | 2 => some (5, ⟨[], false⟩)
    | 3 => some (5, ⟨[(0, 0, 0)], false⟩)
    | 4 => some (5, ⟨[(0, 1, 0)], false⟩)
    | 5 => some (7, ⟨[], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := [⟨1, [], false⟩, ⟨0, [], false⟩, ⟨4, [], false⟩, ⟨4, [(0, 0, 0)], false⟩, ⟨4, [(0, 1, 0)], false⟩]
  cells := [.pair ⟨1, [], false⟩ none,
    .pair ⟨0, [], false⟩ none,
    .pair ⟨4, [], false⟩ none,
    .pair ⟨4, [(0, 0, 0)], false⟩ none,
    .pair ⟨4, [(0, 1, 0)], false⟩ none,
    .bind ⟨0, [], false⟩ ⟨4, [], false⟩ 1 none,
    .bind ⟨0, [], false⟩ ⟨4, [(0, 0, 0)], false⟩ 1 none,
    .bind ⟨0, [], false⟩ ⟨4, [(0, 1, 0)], false⟩ 1 none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .write 0], none, false⟩,
      ⟨[.drop 0], none, true⟩,
    ], .other [] [⟨1, [], []⟩, ⟨2, [], []⟩]⟩,
    ⟨[
      ⟨[.begin 0], none, false⟩,
    ], .other [] [⟨3, [(5, .at ⟨0, [], false⟩)], []⟩]⟩,
    ⟨[
    ], .other [] [⟨3, [(5, .none)], []⟩]⟩,
    ⟨[
      ⟨[.write 3], none, false⟩,
      ⟨[.write 4], none, false⟩,
      ⟨[.drop 2], none, true⟩,
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «a_parameter_that_may_be_a_slot_or_a_heap_pointer_is_a_join».«built».start : Nat → Option AState := table «a_parameter_that_may_be_a_slot_or_a_heap_pointer_is_a_join».«built» [
    some ⟨[3, 3, 3, 3, 3, 3, 3, 3], [], [], [false, false, false, false, false], [], []⟩,
    some ⟨[3, 12, 3, 3, 3, 3, 3, 3], [], [], [false, false, false, false, false], [], []⟩,
    some ⟨[3, 12, 3, 3, 3, 3, 3, 3], [], [], [false, false, false, false, false], [], []⟩,
    some ⟨[3, 15, 3, 3, 3, 15, 15, 15], [], [], [false, false, false, false, false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_parameter_that_may_be_a_slot_or_a_heap_pointer_is_a_join».«built».accepted : Accepted «a_parameter_that_may_be_a_slot_or_a_heap_pointer_is_a_join».«built» :=
  ⟨«a_parameter_that_may_be_a_slot_or_a_heap_pointer_is_a_join».«built».start, by decide +kernel⟩

/-- `a_parameter_that_may_be_a_slot_or_a_heap_pointer_is_a_join/revived`: refused at `b3`, faulting [.doubleDrop, .danglingView]. -/
def «a_parameter_that_may_be_a_slot_or_a_heap_pointer_is_a_join».«revived» : Prog where
  slots := 1
  roots := 4
  views := [false, false, false]
  joins := [5]
  under := fun
    | 0 => [⟨1, [], false⟩]
    | 1 => [⟨2, [], false⟩]
    | 5 => [⟨0, [], false⟩]
    | 7 => [⟨3, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨1, [], false⟩]
    | 2 => [⟨0, [], false⟩]
    | 3 => [⟨0, [(0, 0, 0)], false⟩]
    | 4 => [⟨0, [(0, 1, 0)], false⟩]
    | 5 => [⟨3, [], false⟩]
    | _ => []
  base := fun
    | 1 => some (0, ⟨[], false⟩)
    | 2 => some (5, ⟨[], false⟩)
    | 3 => some (5, ⟨[(0, 0, 0)], false⟩)
    | 4 => some (5, ⟨[(0, 1, 0)], false⟩)
    | 5 => some (7, ⟨[], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := [⟨1, [], false⟩, ⟨0, [], false⟩, ⟨3, [], false⟩, ⟨4, [], false⟩, ⟨4, [(0, 0, 0)], false⟩, ⟨4, [(0, 1, 0)], false⟩]
  cells := [.pair ⟨1, [], false⟩ none,
    .pair ⟨0, [], false⟩ none,
    .pair ⟨3, [], false⟩ none,
    .pair ⟨4, [], false⟩ none,
    .pair ⟨4, [(0, 0, 0)], false⟩ none,
    .pair ⟨4, [(0, 1, 0)], false⟩ none,
    .bind ⟨0, [], false⟩ ⟨4, [], false⟩ 1 none,
    .bind ⟨0, [], false⟩ ⟨4, [(0, 0, 0)], false⟩ 1 none,
    .bind ⟨0, [], false⟩ ⟨4, [(0, 1, 0)], false⟩ 1 none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .write 0], none, false⟩,
      ⟨[.drop 0], none, true⟩,
    ], .other [] [⟨1, [], []⟩, ⟨2, [], []⟩]⟩,
    ⟨[
    ], .other [] [⟨3, [(5, .at ⟨0, [], false⟩)], []⟩]⟩,
    ⟨[
    ], .other [] [⟨3, [(5, .none)], []⟩]⟩,
    ⟨[
      ⟨[.use 5, .write 2], none, false⟩,
      ⟨[.drop 0], none, true⟩,
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «a_parameter_that_may_be_a_slot_or_a_heap_pointer_is_a_join».«revived».start : Nat → Option AState := table «a_parameter_that_may_be_a_slot_or_a_heap_pointer_is_a_join».«revived» [
    some ⟨[3, 3, 3, 3, 3, 3, 3, 3, 3], [], [], [false, false, false, false, false, false], [], []⟩,
    some ⟨[3, 12, 3, 3, 3, 3, 3, 3, 3], [], [], [false, false, false, false, false, false], [], []⟩,
    some ⟨[3, 12, 3, 3, 3, 3, 3, 3, 3], [], [], [false, false, false, false, false, false], [], []⟩,
    some ⟨[3, 12, 3, 15, 15, 15, 15, 15, 15], [], [], [false, false, false, false, false, false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_parameter_that_may_be_a_slot_or_a_heap_pointer_is_a_join».«revived».refused : refuses «a_parameter_that_may_be_a_slot_or_a_heap_pointer_is_a_join».«revived» «a_parameter_that_may_be_a_slot_or_a_heap_pointer_is_a_join».«revived».start 3 = true := by
  decide +kernel

set_option maxRecDepth 100000 in
theorem «a_parameter_that_may_be_a_slot_or_a_heap_pointer_is_a_join».«revived».rejected : ¬ Accepted «a_parameter_that_may_be_a_slot_or_a_heap_pointer_is_a_join».«revived» :=
  rejected_of_faults (ks := [.doubleDrop, .danglingView]) (fuel := 40) (by decide +kernel)

/-- `an_edge_into_the_entry_block_keeps_each_pointer_parameter/same`: accepted. -/
def «an_edge_into_the_entry_block_keeps_each_pointer_parameter».«same» : Prog where
  slots := 0
  roots := 4
  views := [false, false, false, false]
  joins := []
  under := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨1, [], false⟩]
    | 2 => [⟨2, [], false⟩]
    | 3 => [⟨3, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨1, [], false⟩]
    | 1 => [⟨2, [], false⟩]
    | 2 => [⟨3, [], false⟩]
    | _ => []
  base := fun
    | 0 => some (1, ⟨[], false⟩)
    | 1 => some (2, ⟨[], false⟩)
    | 2 => some (3, ⟨[], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := [⟨3, [], false⟩, ⟨1, [], false⟩, ⟨2, [], false⟩]
  cells := [.pair ⟨3, [], false⟩ none,
    .pair ⟨1, [], false⟩ none,
    .pair ⟨2, [], false⟩ none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.use 2, .drop 2, .write 0], none, false⟩,
    ], .other [] [⟨1, [], []⟩, ⟨2, [], []⟩]⟩,
    ⟨[
      ⟨[.drop 0], none, true⟩,
      ⟨[.write 2], none, false⟩,
    ], .other [] [⟨0, [(1, .param 1), (2, .param 2), (3, .param 3)], []⟩]⟩,
    ⟨[
      ⟨[.drop 1], none, true⟩,
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «an_edge_into_the_entry_block_keeps_each_pointer_parameter».«same».start : Nat → Option AState := table «an_edge_into_the_entry_block_keeps_each_pointer_parameter».«same» [
    some ⟨[3, 15, 3], [], [], [false, false, false], [], []⟩,
    some ⟨[12, 3, 3], [], [], [false, false, false], [], []⟩,
    some ⟨[12, 3, 3], [], [], [false, false, false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «an_edge_into_the_entry_block_keeps_each_pointer_parameter».«same».accepted : Accepted «an_edge_into_the_entry_block_keeps_each_pointer_parameter».«same» :=
  ⟨«an_edge_into_the_entry_block_keeps_each_pointer_parameter».«same».start, by decide +kernel⟩

/-- `a_join_keeps_its_places_through_pointer_and_through_another_join/laundered`: refused at `b4`, faulting [.doubleDrop, .danglingView]. -/
def «a_join_keeps_its_places_through_pointer_and_through_another_join».«laundered» : Prog where
  slots := 2
  roots := 5
  views := [false, false, false]
  joins := [4, 6]
  under := fun
    | 0 => [⟨2, [], false⟩]
    | 1 => [⟨3, [], false⟩]
    | 4 => [⟨1, [], false⟩]
    | 6 => [⟨1, [], false⟩]
    | 9 => [⟨4, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨3, [], false⟩]
    | 2 => [⟨1, [], false⟩]
    | 3 => [⟨1, [], false⟩]
    | 4 => [⟨1, [], false⟩]
    | 5 => [⟨4, [], false⟩]
    | _ => []
  base := fun
    | 1 => some (1, ⟨[], false⟩)
    | 3 => some (4, ⟨[], false⟩)
    | 4 => some (6, ⟨[], false⟩)
    | 5 => some (9, ⟨[], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := [⟨3, [], false⟩, ⟨1, [], false⟩, ⟨4, [], false⟩, ⟨5, [], false⟩, ⟨6, [], false⟩]
  cells := [.pair ⟨3, [], false⟩ none,
    .pair ⟨1, [], false⟩ none,
    .pair ⟨4, [], false⟩ none,
    .pair ⟨5, [], false⟩ none,
    .pair ⟨6, [], false⟩ none,
    .bind ⟨1, [], false⟩ ⟨5, [], false⟩ 1 none,
    .bind ⟨1, [], false⟩ ⟨6, [], false⟩ 1 none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .drop 1, .write 0], none, false⟩,
      ⟨[.begin 1], none, false⟩,
      ⟨[.write 2], none, false⟩,
      ⟨[.drop 2], none, true⟩,
    ], .other [] [⟨1, [], []⟩, ⟨2, [], []⟩]⟩,
    ⟨[
    ], .other [] [⟨3, [(4, .at ⟨1, [], false⟩)], []⟩]⟩,
    ⟨[
    ], .other [] [⟨3, [(4, .none)], []⟩]⟩,
    ⟨[
    ], .other [] [⟨4, [(6, .ptr 4 ⟨[], false⟩)], []⟩]⟩,
    ⟨[
      ⟨[.use 5, .drop 5, .write 4], none, false⟩,
      ⟨[.drop 2], none, true⟩,
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «a_join_keeps_its_places_through_pointer_and_through_another_join».«laundered».start : Nat → Option AState := table «a_join_keeps_its_places_through_pointer_and_through_another_join».«laundered» [
    some ⟨[3, 3, 3, 3, 3, 3, 3], [], [], [false, false, false, false, false], [], []⟩,
    some ⟨[12, 12, 3, 3, 3, 3, 3], [], [], [false, false, false, false, false], [], []⟩,
    some ⟨[12, 12, 3, 3, 3, 3, 3], [], [], [false, false, false, false, false], [], []⟩,
    some ⟨[12, 12, 3, 15, 3, 15, 3], [], [], [false, false, false, false, false], [], []⟩,
    some ⟨[12, 12, 3, 15, 15, 15, 15], [], [], [false, false, false, false, false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_join_keeps_its_places_through_pointer_and_through_another_join».«laundered».refused : refuses «a_join_keeps_its_places_through_pointer_and_through_another_join».«laundered» «a_join_keeps_its_places_through_pointer_and_through_another_join».«laundered».start 4 = true := by
  decide +kernel

set_option maxRecDepth 100000 in
theorem «a_join_keeps_its_places_through_pointer_and_through_another_join».«laundered».rejected : ¬ Accepted «a_join_keeps_its_places_through_pointer_and_through_another_join».«laundered» :=
  rejected_of_faults (ks := [.doubleDrop, .danglingView]) (fuel := 40) (by decide +kernel)

/-- `a_join_keeps_its_places_through_pointer_and_through_another_join/forwarded`: refused at `b4`, faulting [.useAfterDrop, .danglingView]. -/
def «a_join_keeps_its_places_through_pointer_and_through_another_join».«forwarded» : Prog where
  slots := 2
  roots := 5
  views := [false, false, false]
  joins := [4, 6]
  under := fun
    | 0 => [⟨2, [], false⟩]
    | 1 => [⟨3, [], false⟩]
    | 4 => [⟨1, [], false⟩, ⟨0, [], false⟩]
    | 6 => [⟨1, [], false⟩, ⟨0, [], false⟩]
    | 9 => [⟨4, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨3, [], false⟩]
    | 2 => [⟨1, [], false⟩]
    | 3 => [⟨0, [], false⟩]
    | 4 => [⟨1, [], false⟩, ⟨0, [], false⟩]
    | 5 => [⟨4, [], false⟩]
    | _ => []
  base := fun
    | 1 => some (1, ⟨[], false⟩)
    | 4 => some (6, ⟨[], false⟩)
    | 5 => some (9, ⟨[], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := [⟨3, [], false⟩, ⟨1, [], false⟩, ⟨0, [], false⟩, ⟨6, [], false⟩, ⟨5, [], false⟩]
  cells := [.pair ⟨3, [], false⟩ none,
    .pair ⟨1, [], false⟩ none,
    .pair ⟨0, [], false⟩ none,
    .pair ⟨6, [], false⟩ none,
    .pair ⟨5, [], false⟩ none,
    .bind ⟨1, [], false⟩ ⟨6, [], false⟩ 1 none,
    .bind ⟨1, [], false⟩ ⟨5, [], false⟩ 1 none,
    .bind ⟨0, [], false⟩ ⟨6, [], false⟩ 2 none,
    .bind ⟨0, [], false⟩ ⟨5, [], false⟩ 2 none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .drop 1, .write 0], none, false⟩,
      ⟨[.begin 1], none, false⟩,
      ⟨[.write 2], none, false⟩,
      ⟨[.drop 2], none, true⟩,
    ], .other [] [⟨1, [], []⟩, ⟨2, [], []⟩]⟩,
    ⟨[
    ], .other [] [⟨3, [(4, .at ⟨1, [], false⟩)], []⟩]⟩,
    ⟨[
    ], .other [] [⟨3, [(4, .at ⟨0, [], false⟩)], []⟩]⟩,
    ⟨[
    ], .other [] [⟨4, [(6, .param 4)], []⟩]⟩,
    ⟨[
      ⟨[.use 4, .drop 4, .write 1], none, false⟩,
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «a_join_keeps_its_places_through_pointer_and_through_another_join».«forwarded».start : Nat → Option AState := table «a_join_keeps_its_places_through_pointer_and_through_another_join».«forwarded» [
    some ⟨[3, 3, 3, 3, 3, 3, 3, 3, 3], [], [], [false, false, false, false, false], [], []⟩,
    some ⟨[12, 12, 3, 3, 3, 3, 3, 3, 3], [], [], [false, false, false, false, false], [], []⟩,
    some ⟨[12, 12, 3, 3, 3, 3, 3, 3, 3], [], [], [false, false, false, false, false], [], []⟩,
    some ⟨[12, 12, 3, 3, 15, 3, 15, 3, 15], [], [], [false, false, false, false, false], [], []⟩,
    some ⟨[12, 12, 3, 15, 15, 15, 15, 15, 15], [], [], [false, false, false, false, false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_join_keeps_its_places_through_pointer_and_through_another_join».«forwarded».refused : refuses «a_join_keeps_its_places_through_pointer_and_through_another_join».«forwarded» «a_join_keeps_its_places_through_pointer_and_through_another_join».«forwarded».start 4 = true := by
  decide +kernel

set_option maxRecDepth 100000 in
theorem «a_join_keeps_its_places_through_pointer_and_through_another_join».«forwarded».rejected : ¬ Accepted «a_join_keeps_its_places_through_pointer_and_through_another_join».«forwarded» :=
  rejected_of_faults (ks := [.useAfterDrop, .danglingView]) (fuel := 40) (by decide +kernel)

/-- `a_view_reached_through_a_join_ends_with_its_anchor/before`: accepted. -/
def «a_view_reached_through_a_join_ends_with_its_anchor».«before» : Prog where
  slots := 3
  roots := 5
  views := [false, false]
  joins := [4]
  under := fun
    | 0 => [⟨3, [], false⟩]
    | 1 => [⟨4, [], false⟩]
    | 4 => [⟨1, [], false⟩, ⟨2, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨4, [], false⟩]
    | 2 => [⟨1, [], false⟩]
    | 3 => [⟨2, [], false⟩]
    | 4 => [⟨1, [], false⟩, ⟨2, [], false⟩]
    | _ => []
  base := fun
    | 1 => some (1, ⟨[], false⟩)
    | 4 => some (4, ⟨[], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := [⟨4, [], false⟩, ⟨1, [], false⟩, ⟨2, [], false⟩, ⟨5, [], false⟩, ⟨0, [], false⟩]
  cells := [.pair ⟨4, [], false⟩ none,
    .pair ⟨1, [], false⟩ none,
    .pair ⟨2, [], false⟩ none,
    .pair ⟨5, [], false⟩ none,
    .pair ⟨0, [], false⟩ none,
    .bind ⟨1, [], false⟩ ⟨5, [], false⟩ 1 none,
    .bind ⟨2, [], false⟩ ⟨5, [], false⟩ 2 none]
  borrows := [⟨[⟨1, [], false⟩], [⟨0, [], false⟩]⟩]
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .drop 1, .write 0], none, false⟩,
      ⟨[.begin 1], none, false⟩,
      ⟨[.write 2, .use 0, .lend 0], none, false⟩,
      ⟨[.begin 2], none, false⟩,
      ⟨[.write 3], none, false⟩,
    ], .other [] [⟨1, [], []⟩, ⟨2, [], []⟩]⟩,
    ⟨[
    ], .other [] [⟨3, [(4, .at ⟨1, [], false⟩)], []⟩]⟩,
    ⟨[
    ], .other [] [⟨3, [(4, .at ⟨2, [], false⟩)], []⟩]⟩,
    ⟨[
      ⟨[.use 4, .drop 4, .write 1], none, false⟩,
      ⟨[.drop 0], none, true⟩,
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «a_view_reached_through_a_join_ends_with_its_anchor».«before».start : Nat → Option AState := table «a_view_reached_through_a_join_ends_with_its_anchor».«before» [
    some ⟨[3, 3, 3, 3, 3, 3, 3], [false], [], [false, false, false, false, false], [], []⟩,
    some ⟨[12, 3, 3, 3, 3, 3, 3], [true], [], [false, false, false, false, false], [], []⟩,
    some ⟨[12, 3, 3, 3, 3, 3, 3], [true], [], [false, false, false, false, false], [], []⟩,
    some ⟨[12, 3, 3, 3, 3, 15, 15], [true], [], [false, false, false, false, false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_view_reached_through_a_join_ends_with_its_anchor».«before».accepted : Accepted «a_view_reached_through_a_join_ends_with_its_anchor».«before» :=
  ⟨«a_view_reached_through_a_join_ends_with_its_anchor».«before».start, by decide +kernel⟩

/-- `a_view_reached_through_a_join_ends_with_its_anchor/after`: refused at `b3`, faulting [.useAfterDrop, .danglingView]. -/
def «a_view_reached_through_a_join_ends_with_its_anchor».«after» : Prog where
  slots := 3
  roots := 5
  views := [false, false]
  joins := [4]
  under := fun
    | 0 => [⟨3, [], false⟩]
    | 1 => [⟨4, [], false⟩]
    | 4 => [⟨1, [], false⟩, ⟨2, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨4, [], false⟩]
    | 2 => [⟨1, [], false⟩]
    | 3 => [⟨2, [], false⟩]
    | 4 => [⟨1, [], false⟩, ⟨2, [], false⟩]
    | _ => []
  base := fun
    | 1 => some (1, ⟨[], false⟩)
    | 4 => some (4, ⟨[], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := [⟨4, [], false⟩, ⟨0, [], false⟩, ⟨1, [], false⟩, ⟨2, [], false⟩, ⟨5, [], false⟩]
  cells := [.pair ⟨4, [], false⟩ none,
    .pair ⟨0, [], false⟩ none,
    .pair ⟨1, [], false⟩ none,
    .pair ⟨2, [], false⟩ none,
    .pair ⟨5, [], false⟩ none,
    .bind ⟨1, [], false⟩ ⟨5, [], false⟩ 2 none,
    .bind ⟨2, [], false⟩ ⟨5, [], false⟩ 3 none]
  borrows := [⟨[⟨1, [], false⟩], [⟨0, [], false⟩]⟩]
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .drop 1, .write 0], none, false⟩,
      ⟨[.begin 1], none, false⟩,
      ⟨[.write 2, .use 0, .lend 0], none, false⟩,
      ⟨[.begin 2], none, false⟩,
      ⟨[.write 3], none, false⟩,
    ], .other [] [⟨1, [], []⟩, ⟨2, [], []⟩]⟩,
    ⟨[
    ], .other [] [⟨3, [(4, .at ⟨1, [], false⟩)], []⟩]⟩,
    ⟨[
    ], .other [] [⟨3, [(4, .at ⟨2, [], false⟩)], []⟩]⟩,
    ⟨[
      ⟨[.drop 0], none, true⟩,
      ⟨[.use 4, .drop 4, .write 1], none, false⟩,
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «a_view_reached_through_a_join_ends_with_its_anchor».«after».start : Nat → Option AState := table «a_view_reached_through_a_join_ends_with_its_anchor».«after» [
    some ⟨[3, 3, 3, 3, 3, 3, 3], [false], [], [false, false, false, false, false], [], []⟩,
    some ⟨[12, 3, 3, 3, 3, 3, 3], [true], [], [false, false, false, false, false], [], []⟩,
    some ⟨[12, 3, 3, 3, 3, 3, 3], [true], [], [false, false, false, false, false], [], []⟩,
    some ⟨[12, 3, 3, 3, 3, 15, 15], [true], [], [false, false, false, false, false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_view_reached_through_a_join_ends_with_its_anchor».«after».refused : refuses «a_view_reached_through_a_join_ends_with_its_anchor».«after» «a_view_reached_through_a_join_ends_with_its_anchor».«after».start 3 = true := by
  decide +kernel

set_option maxRecDepth 100000 in
theorem «a_view_reached_through_a_join_ends_with_its_anchor».«after».rejected : ¬ Accepted «a_view_reached_through_a_join_ends_with_its_anchor».«after» :=
  rejected_of_faults (ks := [.useAfterDrop, .danglingView]) (fuel := 40) (by decide +kernel)

/-- `a_borrowed_box_stored_into_a_holder_is_a_forged_owner/forged`: refused at `b0`, faulting [.forgedOwner]. -/
def «a_borrowed_box_stored_into_a_holder_is_a_forged_owner».«forged» : Prog where
  slots := 1
  roots := 2
  views := [false]
  joins := []
  under := fun
    | 0 => [⟨1, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨1, [], false⟩]
    | 1 => [⟨1, [(0, 0, 0)], false⟩]
    | 2 => [⟨0, [(0, 0, 0)], false⟩]
    | 3 => [⟨0, [], false⟩]
    | _ => []
  base := fun
    | 0 => some (0, ⟨[], false⟩)
    | 1 => some (0, ⟨[(0, 0, 0)], false⟩)
    | _ => none
  sole := fun p => [⟨0, [], false⟩].contains p
  tracked := [⟨1, [], false⟩, ⟨0, [], false⟩]
  cells := [.pair ⟨1, [], false⟩ none,
    .pair ⟨0, [], false⟩ none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1], none, false⟩,
      ⟨[.consume 1, .write 2], none, false⟩,
      ⟨[.drop 0], none, true⟩,
      ⟨[.drop 3], none, true⟩,
      ⟨[.dead 0], none, false⟩,
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «a_borrowed_box_stored_into_a_holder_is_a_forged_owner».«forged».start : Nat → Option AState := table «a_borrowed_box_stored_into_a_holder_is_a_forged_owner».«forged» [
    some ⟨[3, 3], [], [], [false, false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_borrowed_box_stored_into_a_holder_is_a_forged_owner».«forged».refused : refuses «a_borrowed_box_stored_into_a_holder_is_a_forged_owner».«forged» «a_borrowed_box_stored_into_a_holder_is_a_forged_owner».«forged».start 0 = true := by
  decide +kernel

set_option maxRecDepth 100000 in
theorem «a_borrowed_box_stored_into_a_holder_is_a_forged_owner».«forged».rejected : ¬ Accepted «a_borrowed_box_stored_into_a_holder_is_a_forged_owner».«forged» :=
  rejected_of_faults (ks := [.forgedOwner]) (fuel := 40) (by decide +kernel)

/-- `a_borrowed_box_stored_into_a_holder_is_a_forged_owner/moved`: accepted. -/
def «a_borrowed_box_stored_into_a_holder_is_a_forged_owner».«moved» : Prog where
  slots := 1
  roots := 2
  views := [false]
  joins := []
  under := fun
    | 0 => [⟨1, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨1, [], false⟩]
    | 1 => [⟨1, [(0, 0, 0)], false⟩]
    | 2 => [⟨0, [(0, 0, 0)], false⟩]
    | 3 => [⟨0, [], false⟩]
    | _ => []
  base := fun
    | 0 => some (0, ⟨[], false⟩)
    | 1 => some (0, ⟨[(0, 0, 0)], false⟩)
    | _ => none
  sole := fun p => [⟨0, [], false⟩].contains p
  tracked := [⟨1, [(0, 0, 0)], false⟩, ⟨0, [], false⟩]
  cells := [.pair ⟨1, [(0, 0, 0)], false⟩ none,
    .pair ⟨0, [], false⟩ none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .drop 1, .define 1], none, false⟩,
      ⟨[.consume 1, .write 2], none, false⟩,
      ⟨[.drop 3], none, true⟩,
      ⟨[.dead 0], none, false⟩,
    ], .other [] []⟩,
  ]
  owned := [1]
  nulls := []

/-- `solve`'s block start states. -/
def «a_borrowed_box_stored_into_a_holder_is_a_forged_owner».«moved».start : Nat → Option AState := table «a_borrowed_box_stored_into_a_holder_is_a_forged_owner».«moved» [
    some ⟨[3, 3], [], [], [false, false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_borrowed_box_stored_into_a_holder_is_a_forged_owner».«moved».accepted : Accepted «a_borrowed_box_stored_into_a_holder_is_a_forged_owner».«moved» :=
  ⟨«a_borrowed_box_stored_into_a_holder_is_a_forged_owner».«moved».start, by decide +kernel⟩

/-- `a_taken_box_word_leaves_its_holder_dropped/taken_read`: refused at `b0`, faulting [.useAfterDrop, .danglingView]. -/
def «a_taken_box_word_leaves_its_holder_dropped».«taken_read» : Prog where
  slots := 1
  roots := 2
  views := [false]
  joins := []
  under := fun
    | 0 => [⟨1, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨1, [], false⟩]
    | 1 => [⟨1, [(0, 0, 0)], false⟩]
    | 2 => [⟨0, [(0, 0, 0)], false⟩]
    | 3 => [⟨0, [], false⟩]
    | _ => []
  base := fun
    | 0 => some (0, ⟨[], false⟩)
    | 1 => some (0, ⟨[(0, 0, 0)], false⟩)
    | _ => none
  sole := fun p => [⟨0, [], false⟩].contains p
  tracked := [⟨1, [(0, 0, 0)], false⟩]
  cells := [.pair ⟨1, [(0, 0, 0)], false⟩ none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .drop 1, .define 1], none, false⟩,
      ⟨[.use 1], none, false⟩,
      ⟨[.dead 0], none, false⟩,
    ], .other [] []⟩,
  ]
  owned := [1]
  nulls := []

/-- `solve`'s block start states. -/
def «a_taken_box_word_leaves_its_holder_dropped».«taken_read».start : Nat → Option AState := table «a_taken_box_word_leaves_its_holder_dropped».«taken_read» [
    some ⟨[3], [], [], [false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_taken_box_word_leaves_its_holder_dropped».«taken_read».refused : refuses «a_taken_box_word_leaves_its_holder_dropped».«taken_read» «a_taken_box_word_leaves_its_holder_dropped».«taken_read».start 0 = true := by
  decide +kernel

set_option maxRecDepth 100000 in
theorem «a_taken_box_word_leaves_its_holder_dropped».«taken_read».rejected : ¬ Accepted «a_taken_box_word_leaves_its_holder_dropped».«taken_read» :=
  rejected_of_faults (ks := [.useAfterDrop, .danglingView]) (fuel := 40) (by decide +kernel)

/-- `a_taken_box_word_leaves_its_holder_dropped/taken_drop`: refused at `b0`, faulting [.doubleDrop, .danglingView]. -/
def «a_taken_box_word_leaves_its_holder_dropped».«taken_drop» : Prog where
  slots := 1
  roots := 2
  views := [false]
  joins := []
  under := fun
    | 0 => [⟨1, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨1, [], false⟩]
    | 1 => [⟨1, [(0, 0, 0)], false⟩]
    | 2 => [⟨0, [(0, 0, 0)], false⟩]
    | 3 => [⟨0, [], false⟩]
    | _ => []
  base := fun
    | 0 => some (0, ⟨[], false⟩)
    | 1 => some (0, ⟨[(0, 0, 0)], false⟩)
    | _ => none
  sole := fun p => [⟨0, [], false⟩].contains p
  tracked := [⟨1, [(0, 0, 0)], false⟩, ⟨1, [], false⟩]
  cells := [.pair ⟨1, [(0, 0, 0)], false⟩ none,
    .pair ⟨1, [], false⟩ none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .drop 1, .define 1], none, false⟩,
      ⟨[.drop 0], none, true⟩,
      ⟨[.dead 0], none, false⟩,
    ], .other [] []⟩,
  ]
  owned := [1]
  nulls := []

/-- `solve`'s block start states. -/
def «a_taken_box_word_leaves_its_holder_dropped».«taken_drop».start : Nat → Option AState := table «a_taken_box_word_leaves_its_holder_dropped».«taken_drop» [
    some ⟨[3, 3], [], [], [false, false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_taken_box_word_leaves_its_holder_dropped».«taken_drop».refused : refuses «a_taken_box_word_leaves_its_holder_dropped».«taken_drop» «a_taken_box_word_leaves_its_holder_dropped».«taken_drop».start 0 = true := by
  decide +kernel

set_option maxRecDepth 100000 in
theorem «a_taken_box_word_leaves_its_holder_dropped».«taken_drop».rejected : ¬ Accepted «a_taken_box_word_leaves_its_holder_dropped».«taken_drop» :=
  rejected_of_faults (ks := [.doubleDrop, .danglingView]) (fuel := 40) (by decide +kernel)

/-- `one_owner_given_to_two_own_parameters_is_consumed_twice/given_twice`: refused at `b0`, faulting [.doubleConsume]. -/
def «one_owner_given_to_two_own_parameters_is_consumed_twice».«given_twice» : Prog where
  slots := 0
  roots := 1
  views := [false]
  joins := []
  under := fun
    | 0 => [⟨0, [], false⟩]
    | _ => []
  names := fun _ => []
  base := fun _ => none
  sole := fun _ => false
  tracked := []
  cells := []
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.consume 0, .consume 0], none, false⟩,
    ], .other [] []⟩,
  ]
  owned := [0]
  nulls := []

/-- `solve`'s block start states. -/
def «one_owner_given_to_two_own_parameters_is_consumed_twice».«given_twice».start : Nat → Option AState := table «one_owner_given_to_two_own_parameters_is_consumed_twice».«given_twice» [
    some ⟨[], [], [], [], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «one_owner_given_to_two_own_parameters_is_consumed_twice».«given_twice».refused : refuses «one_owner_given_to_two_own_parameters_is_consumed_twice».«given_twice» «one_owner_given_to_two_own_parameters_is_consumed_twice».«given_twice».start 0 = true := by
  decide +kernel

set_option maxRecDepth 100000 in
theorem «one_owner_given_to_two_own_parameters_is_consumed_twice».«given_twice».rejected : ¬ Accepted «one_owner_given_to_two_own_parameters_is_consumed_twice».«given_twice» :=
  rejected_of_faults (ks := [.doubleConsume]) (fuel := 40) (by decide +kernel)

/-- `one_owner_given_to_two_own_parameters_is_consumed_twice/given_once`: accepted. -/
def «one_owner_given_to_two_own_parameters_is_consumed_twice».«given_once» : Prog where
  slots := 0
  roots := 1
  views := [false]
  joins := []
  under := fun
    | 0 => [⟨0, [], false⟩]
    | _ => []
  names := fun _ => []
  base := fun _ => none
  sole := fun _ => false
  tracked := []
  cells := []
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.consume 0], none, false⟩,
    ], .other [] []⟩,
  ]
  owned := [0]
  nulls := []

/-- `solve`'s block start states. -/
def «one_owner_given_to_two_own_parameters_is_consumed_twice».«given_once».start : Nat → Option AState := table «one_owner_given_to_two_own_parameters_is_consumed_twice».«given_once» [
    some ⟨[], [], [], [], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «one_owner_given_to_two_own_parameters_is_consumed_twice».«given_once».accepted : Accepted «one_owner_given_to_two_own_parameters_is_consumed_twice».«given_once» :=
  ⟨«one_owner_given_to_two_own_parameters_is_consumed_twice».«given_once».start, by decide +kernel⟩

/-- `a_loop_freeing_its_owner_each_trip_is_consumed_twice/loop_free`: refused at `b1`, faulting [.doubleConsume]. -/
def «a_loop_freeing_its_owner_each_trip_is_consumed_twice».«loop_free» : Prog where
  slots := 0
  roots := 2
  views := [false, false]
  joins := []
  under := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨1, [], false⟩]
    | 3 => [⟨0, [], false⟩]
    | _ => []
  names := fun _ => []
  base := fun _ => none
  sole := fun _ => false
  tracked := []
  cells := []
  borrows := []
  reads := []
  blocks := [
    ⟨[
    ], .other [] [⟨1, [(3, .param 0)], [(3, 0)]⟩]⟩,
    ⟨[
      ⟨[.consume 3], none, false⟩,
    ], .other [] [⟨1, [(3, .param 3)], [(3, 3)]⟩, ⟨2, [], []⟩]⟩,
    ⟨[
    ], .other [] []⟩,
  ]
  owned := [0, 3]
  nulls := []

/-- `solve`'s block start states. -/
def «a_loop_freeing_its_owner_each_trip_is_consumed_twice».«loop_free».start : Nat → Option AState := table «a_loop_freeing_its_owner_each_trip_is_consumed_twice».«loop_free» [
    some ⟨[], [], [], [], [], []⟩,
    some ⟨[], [], [], [], [0, 3], []⟩,
    some ⟨[], [], [], [], [0, 3], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_loop_freeing_its_owner_each_trip_is_consumed_twice».«loop_free».refused : refuses «a_loop_freeing_its_owner_each_trip_is_consumed_twice».«loop_free» «a_loop_freeing_its_owner_each_trip_is_consumed_twice».«loop_free».start 1 = true := by
  decide +kernel

set_option maxRecDepth 100000 in
theorem «a_loop_freeing_its_owner_each_trip_is_consumed_twice».«loop_free».rejected : ¬ Accepted «a_loop_freeing_its_owner_each_trip_is_consumed_twice».«loop_free» :=
  rejected_of_faults (ks := [.doubleConsume]) (fuel := 40) (by decide +kernel)

/-- `a_loop_freeing_its_owner_each_trip_is_consumed_twice/free_once`: accepted. -/
def «a_loop_freeing_its_owner_each_trip_is_consumed_twice».«free_once» : Prog where
  slots := 0
  roots := 2
  views := [false, false]
  joins := []
  under := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨1, [], false⟩]
    | 3 => [⟨0, [], false⟩]
    | _ => []
  names := fun _ => []
  base := fun _ => none
  sole := fun _ => false
  tracked := []
  cells := []
  borrows := []
  reads := []
  blocks := [
    ⟨[
    ], .other [] [⟨1, [(3, .param 0)], [(3, 0)]⟩]⟩,
    ⟨[
      ⟨[.consume 3], none, false⟩,
    ], .other [] [⟨2, [], []⟩, ⟨2, [], []⟩]⟩,
    ⟨[
    ], .other [] []⟩,
  ]
  owned := [0, 3]
  nulls := []

/-- `solve`'s block start states. -/
def «a_loop_freeing_its_owner_each_trip_is_consumed_twice».«free_once».start : Nat → Option AState := table «a_loop_freeing_its_owner_each_trip_is_consumed_twice».«free_once» [
    some ⟨[], [], [], [], [], []⟩,
    some ⟨[], [], [], [], [0], []⟩,
    some ⟨[], [], [], [], [0, 3], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_loop_freeing_its_owner_each_trip_is_consumed_twice».«free_once».accepted : Accepted «a_loop_freeing_its_owner_each_trip_is_consumed_twice».«free_once» :=
  ⟨«a_loop_freeing_its_owner_each_trip_is_consumed_twice».«free_once».start, by decide +kernel⟩

/-- `a_consumed_owner_is_neither_used_nor_given_twice/freed_borrowed`: accepted. -/
def «a_consumed_owner_is_neither_used_nor_given_twice».«freed_borrowed» : Prog where
  slots := 0
  roots := 1
  views := [false]
  joins := []
  under := fun
    | 0 => [⟨0, [], false⟩]
    | _ => []
  names := fun _ => []
  base := fun _ => none
  sole := fun _ => false
  tracked := []
  cells := []
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.consume 0], none, false⟩,
    ], .other [] [⟨1, [], []⟩]⟩,
    ⟨[
    ], .other [] [⟨2, [], []⟩]⟩,
    ⟨[
    ], .other [] []⟩,
  ]
  owned := [0]
  nulls := []

/-- `solve`'s block start states. -/
def «a_consumed_owner_is_neither_used_nor_given_twice».«freed_borrowed».start : Nat → Option AState := table «a_consumed_owner_is_neither_used_nor_given_twice».«freed_borrowed» [
    some ⟨[], [], [], [], [], []⟩,
    some ⟨[], [], [], [], [0], []⟩,
    some ⟨[], [], [], [], [0], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_consumed_owner_is_neither_used_nor_given_twice».«freed_borrowed».accepted : Accepted «a_consumed_owner_is_neither_used_nor_given_twice».«freed_borrowed» :=
  ⟨«a_consumed_owner_is_neither_used_nor_given_twice».«freed_borrowed».start, by decide +kernel⟩

/-- `a_consumed_owner_is_neither_used_nor_given_twice/edge_freed`: refused at `b0`, faulting [.doubleConsume]. -/
def «a_consumed_owner_is_neither_used_nor_given_twice».«edge_freed» : Prog where
  slots := 0
  roots := 1
  views := [false]
  joins := []
  under := fun
    | 0 => [⟨0, [], false⟩]
    | 2 => [⟨0, [], false⟩]
    | _ => []
  names := fun _ => []
  base := fun _ => none
  sole := fun _ => false
  tracked := []
  cells := []
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.consume 0], none, false⟩,
    ], .other [] [⟨1, [(2, .param 0)], [(2, 0)]⟩]⟩,
    ⟨[
      ⟨[.consume 2], none, false⟩,
    ], .other [] [⟨2, [], []⟩]⟩,
    ⟨[
    ], .other [] []⟩,
  ]
  owned := [0, 2]
  nulls := []

/-- `solve`'s block start states. -/
def «a_consumed_owner_is_neither_used_nor_given_twice».«edge_freed».start : Nat → Option AState := table «a_consumed_owner_is_neither_used_nor_given_twice».«edge_freed» [
    some ⟨[], [], [], [], [], []⟩,
    some ⟨[], [], [], [], [0, 2], []⟩,
    some ⟨[], [], [], [], [0, 2], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_consumed_owner_is_neither_used_nor_given_twice».«edge_freed».refused : refuses «a_consumed_owner_is_neither_used_nor_given_twice».«edge_freed» «a_consumed_owner_is_neither_used_nor_given_twice».«edge_freed».start 0 = true := by
  decide +kernel

set_option maxRecDepth 100000 in
theorem «a_consumed_owner_is_neither_used_nor_given_twice».«edge_freed».rejected : ¬ Accepted «a_consumed_owner_is_neither_used_nor_given_twice».«edge_freed» :=
  rejected_of_faults (ks := [.doubleConsume]) (fuel := 40) (by decide +kernel)

/-- `a_consumed_owner_is_neither_used_nor_given_twice/edge_twice`: refused at `b0`, faulting [.doubleConsume]. -/
def «a_consumed_owner_is_neither_used_nor_given_twice».«edge_twice» : Prog where
  slots := 0
  roots := 1
  views := [false]
  joins := []
  under := fun
    | 0 => [⟨0, [], false⟩]
    | 2 => [⟨0, [], false⟩]
    | 3 => [⟨0, [], false⟩]
    | _ => []
  names := fun _ => []
  base := fun _ => none
  sole := fun _ => false
  tracked := []
  cells := []
  borrows := []
  reads := []
  blocks := [
    ⟨[
    ], .other [] [⟨1, [(2, .param 0), (3, .param 0)], [(2, 0), (3, 0)]⟩]⟩,
    ⟨[
      ⟨[.consume 2], none, false⟩,
      ⟨[.consume 3], none, false⟩,
    ], .other [] [⟨2, [], []⟩]⟩,
    ⟨[
    ], .other [] []⟩,
  ]
  owned := [0, 2, 3]
  nulls := []

/-- `solve`'s block start states. -/
def «a_consumed_owner_is_neither_used_nor_given_twice».«edge_twice».start : Nat → Option AState := table «a_consumed_owner_is_neither_used_nor_given_twice».«edge_twice» [
    some ⟨[], [], [], [], [], []⟩,
    some ⟨[], [], [], [], [0, 3], []⟩,
    some ⟨[], [], [], [], [0, 2, 3], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_consumed_owner_is_neither_used_nor_given_twice».«edge_twice».refused : refuses «a_consumed_owner_is_neither_used_nor_given_twice».«edge_twice» «a_consumed_owner_is_neither_used_nor_given_twice».«edge_twice».start 0 = true := by
  decide +kernel

set_option maxRecDepth 100000 in
theorem «a_consumed_owner_is_neither_used_nor_given_twice».«edge_twice».rejected : ¬ Accepted «a_consumed_owner_is_neither_used_nor_given_twice».«edge_twice» :=
  rejected_of_faults (ks := [.doubleConsume]) (fuel := 40) (by decide +kernel)

/-- `a_join_of_an_owner_and_a_borrow_is_refused/owner_or_null`: accepted. -/
def «a_join_of_an_owner_and_a_borrow_is_refused».«owner_or_null» : Prog where
  slots := 0
  roots := 3
  views := [false, false, false]
  joins := [4]
  under := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨1, [], false⟩]
    | 2 => [⟨2, [], false⟩]
    | 4 => [⟨0, [], false⟩]
    | _ => []
  names := fun _ => []
  base := fun _ => none
  sole := fun _ => false
  tracked := []
  cells := []
  borrows := []
  reads := []
  blocks := [
    ⟨[
    ], .other [] [⟨1, [(4, .param 0)], [(4, 0)]⟩, ⟨1, [(4, .none)], [(4, 3)]⟩]⟩,
    ⟨[
    ], .other [] []⟩,
  ]
  owned := [0, 4]
  nulls := [3]

/-- `solve`'s block start states. -/
def «a_join_of_an_owner_and_a_borrow_is_refused».«owner_or_null».start : Nat → Option AState := table «a_join_of_an_owner_and_a_borrow_is_refused».«owner_or_null» [
    some ⟨[], [], [], [], [], []⟩,
    some ⟨[], [], [], [], [0], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_join_of_an_owner_and_a_borrow_is_refused».«owner_or_null».accepted : Accepted «a_join_of_an_owner_and_a_borrow_is_refused».«owner_or_null» :=
  ⟨«a_join_of_an_owner_and_a_borrow_is_refused».«owner_or_null».start, by decide +kernel⟩

/-- `a_borrow_stored_into_a_mut_parameter_is_one_the_signature_keeps/kept`: accepted. -/
def «a_borrow_stored_into_a_mut_parameter_is_one_the_signature_keeps».«kept» : Prog where
  slots := 0
  roots := 2
  views := [true, false]
  joins := []
  under := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨1, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨1, [(0, 0, 0)], false⟩]
    | 1 => [⟨0, [], false⟩]
    | _ => []
  base := fun
    | 0 => some (1, ⟨[(0, 0, 0)], false⟩)
    | 1 => some (0, ⟨[], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := []
  cells := []
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.write 0], none, false⟩,
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «a_borrow_stored_into_a_mut_parameter_is_one_the_signature_keeps».«kept».start : Nat → Option AState := table «a_borrow_stored_into_a_mut_parameter_is_one_the_signature_keeps».«kept» [
    some ⟨[], [], [], [], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_borrow_stored_into_a_mut_parameter_is_one_the_signature_keeps».«kept».accepted : Accepted «a_borrow_stored_into_a_mut_parameter_is_one_the_signature_keeps».«kept» :=
  ⟨«a_borrow_stored_into_a_mut_parameter_is_one_the_signature_keeps».«kept».start, by decide +kernel⟩

/-- `releasing_a_borrowed_counted_holder_is_a_forged_owner/release_borrowed`: refused at `b0`, faulting [.forgedOwner]. -/
def «releasing_a_borrowed_counted_holder_is_a_forged_owner».«release_borrowed» : Prog where
  slots := 0
  roots := 1
  views := [false]
  joins := []
  under := fun
    | 0 => [⟨0, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [(0, 0, 0)], false⟩]
    | _ => []
  base := fun
    | 0 => some (0, ⟨[(0, 0, 0)], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := []
  cells := []
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.use 0], none, false⟩,
      ⟨[.consume 1], none, false⟩,
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «releasing_a_borrowed_counted_holder_is_a_forged_owner».«release_borrowed».start : Nat → Option AState := table «releasing_a_borrowed_counted_holder_is_a_forged_owner».«release_borrowed» [
    some ⟨[], [], [], [], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «releasing_a_borrowed_counted_holder_is_a_forged_owner».«release_borrowed».refused : refuses «releasing_a_borrowed_counted_holder_is_a_forged_owner».«release_borrowed» «releasing_a_borrowed_counted_holder_is_a_forged_owner».«release_borrowed».start 0 = true := by
  decide +kernel

set_option maxRecDepth 100000 in
theorem «releasing_a_borrowed_counted_holder_is_a_forged_owner».«release_borrowed».rejected : ¬ Accepted «releasing_a_borrowed_counted_holder_is_a_forged_owner».«release_borrowed» :=
  rejected_of_faults (ks := [.forgedOwner]) (fuel := 40) (by decide +kernel)

/-- `releasing_a_borrowed_counted_holder_is_a_forged_owner/release_taken`: accepted. -/
def «releasing_a_borrowed_counted_holder_is_a_forged_owner».«release_taken» : Prog where
  slots := 0
  roots := 1
  views := [false]
  joins := []
  under := fun
    | 0 => [⟨0, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [(0, 0, 0)], false⟩]
    | _ => []
  base := fun
    | 0 => some (0, ⟨[(0, 0, 0)], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := [⟨0, [(0, 0, 0)], false⟩]
  cells := [.pair ⟨0, [(0, 0, 0)], false⟩ none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.use 0, .drop 0, .define 1], none, false⟩,
      ⟨[.consume 1], none, false⟩,
    ], .other [] []⟩,
  ]
  owned := [1]
  nulls := []

/-- `solve`'s block start states. -/
def «releasing_a_borrowed_counted_holder_is_a_forged_owner».«release_taken».start : Nat → Option AState := table «releasing_a_borrowed_counted_holder_is_a_forged_owner».«release_taken» [
    some ⟨[3], [], [], [false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «releasing_a_borrowed_counted_holder_is_a_forged_owner».«release_taken».accepted : Accepted «releasing_a_borrowed_counted_holder_is_a_forged_owner».«release_taken» :=
  ⟨«releasing_a_borrowed_counted_holder_is_a_forged_owner».«release_taken».start, by decide +kernel⟩

/-- `an_installed_block_belongs_to_its_carrier/freed_installed`: refused at `b1`, faulting [.doubleConsume]. -/
def «an_installed_block_belongs_to_its_carrier».«freed_installed» : Prog where
  slots := 2
  roots := 2
  views := []
  joins := []
  under := fun _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨1, [], false⟩]
    | 2 => [⟨0, [(0, 0, 0), (2, 0, 0)], false⟩]
    | _ => []
  base := fun _ => none
  sole := fun p => [⟨0, [], false⟩, ⟨1, [], false⟩].contains p
  tracked := [⟨0, [], false⟩]
  cells := [.pair ⟨0, [], false⟩ none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.begin 1], none, false⟩,
      ⟨[.define 1], none, false⟩,
    ], .other [] [⟨1, [], []⟩, ⟨2, [], []⟩]⟩,
    ⟨[
      ⟨[.consume 1, .write 0], none, false⟩,
      ⟨[.consume 1], none, false⟩,
      ⟨[.drop 0], none, true⟩,
      ⟨[.dead 1], none, false⟩,
      ⟨[.dead 0], none, false⟩,
    ], .other [] []⟩,
    ⟨[
      ⟨[.dead 1], none, false⟩,
      ⟨[.dead 0], none, false⟩,
    ], .other [] []⟩,
  ]
  owned := [1]
  nulls := [3]

/-- `solve`'s block start states. -/
def «an_installed_block_belongs_to_its_carrier».«freed_installed».start : Nat → Option AState := table «an_installed_block_belongs_to_its_carrier».«freed_installed» [
    some ⟨[3], [], [], [false], [], []⟩,
    some ⟨[3], [], [], [false], [], []⟩,
    some ⟨[3], [], [], [false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «an_installed_block_belongs_to_its_carrier».«freed_installed».refused : refuses «an_installed_block_belongs_to_its_carrier».«freed_installed» «an_installed_block_belongs_to_its_carrier».«freed_installed».start 1 = true := by
  decide +kernel

set_option maxRecDepth 100000 in
theorem «an_installed_block_belongs_to_its_carrier».«freed_installed».rejected : ¬ Accepted «an_installed_block_belongs_to_its_carrier».«freed_installed» :=
  rejected_of_faults (ks := [.doubleConsume]) (fuel := 40) (by decide +kernel)

/-- `an_installed_block_belongs_to_its_carrier/installed_twice`: refused at `b1`, faulting [.doubleConsume]. -/
def «an_installed_block_belongs_to_its_carrier».«installed_twice» : Prog where
  slots := 2
  roots := 2
  views := []
  joins := []
  under := fun _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨1, [], false⟩]
    | 2 => [⟨0, [(0, 0, 0), (2, 0, 0)], false⟩]
    | _ => []
  base := fun _ => none
  sole := fun p => [⟨0, [], false⟩, ⟨1, [], false⟩].contains p
  tracked := [⟨0, [], false⟩, ⟨1, [], false⟩]
  cells := [.pair ⟨0, [], false⟩ none,
    .pair ⟨1, [], false⟩ none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.begin 1], none, false⟩,
      ⟨[.define 1], none, false⟩,
    ], .other [] [⟨1, [], []⟩, ⟨2, [], []⟩]⟩,
    ⟨[
      ⟨[.consume 1, .write 0], none, false⟩,
      ⟨[.consume 1, .write 1], none, false⟩,
      ⟨[.drop 0], none, true⟩,
      ⟨[.drop 1], none, true⟩,
      ⟨[.dead 1], none, false⟩,
      ⟨[.dead 0], none, false⟩,
    ], .other [] []⟩,
    ⟨[
      ⟨[.dead 1], none, false⟩,
      ⟨[.dead 0], none, false⟩,
    ], .other [] []⟩,
  ]
  owned := [1]
  nulls := [3]

/-- `solve`'s block start states. -/
def «an_installed_block_belongs_to_its_carrier».«installed_twice».start : Nat → Option AState := table «an_installed_block_belongs_to_its_carrier».«installed_twice» [
    some ⟨[3, 3], [], [], [false, false], [], []⟩,
    some ⟨[3, 3], [], [], [false, false], [], []⟩,
    some ⟨[3, 3], [], [], [false, false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «an_installed_block_belongs_to_its_carrier».«installed_twice».refused : refuses «an_installed_block_belongs_to_its_carrier».«installed_twice» «an_installed_block_belongs_to_its_carrier».«installed_twice».start 1 = true := by
  decide +kernel

set_option maxRecDepth 100000 in
theorem «an_installed_block_belongs_to_its_carrier».«installed_twice».rejected : ¬ Accepted «an_installed_block_belongs_to_its_carrier».«installed_twice» :=
  rejected_of_faults (ks := [.doubleConsume]) (fuel := 40) (by decide +kernel)

/-- `an_installed_block_belongs_to_its_carrier/installed_once`: accepted. -/
def «an_installed_block_belongs_to_its_carrier».«installed_once» : Prog where
  slots := 2
  roots := 2
  views := []
  joins := []
  under := fun _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨1, [], false⟩]
    | 2 => [⟨0, [(0, 0, 0), (2, 0, 0)], false⟩]
    | _ => []
  base := fun _ => none
  sole := fun p => [⟨0, [], false⟩, ⟨1, [], false⟩].contains p
  tracked := [⟨0, [], false⟩]
  cells := [.pair ⟨0, [], false⟩ none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.begin 1], none, false⟩,
      ⟨[.define 1], none, false⟩,
    ], .other [] [⟨1, [], []⟩, ⟨2, [], []⟩]⟩,
    ⟨[
      ⟨[.consume 1, .write 0], none, false⟩,
      ⟨[.drop 0], none, true⟩,
      ⟨[.dead 1], none, false⟩,
      ⟨[.dead 0], none, false⟩,
    ], .other [] []⟩,
    ⟨[
      ⟨[.dead 1], none, false⟩,
      ⟨[.dead 0], none, false⟩,
    ], .other [] []⟩,
  ]
  owned := [1]
  nulls := [3]

/-- `solve`'s block start states. -/
def «an_installed_block_belongs_to_its_carrier».«installed_once».start : Nat → Option AState := table «an_installed_block_belongs_to_its_carrier».«installed_once» [
    some ⟨[3], [], [], [false], [], []⟩,
    some ⟨[3], [], [], [false], [], []⟩,
    some ⟨[3], [], [], [false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «an_installed_block_belongs_to_its_carrier».«installed_once».accepted : Accepted «an_installed_block_belongs_to_its_carrier».«installed_once» :=
  ⟨«an_installed_block_belongs_to_its_carrier».«installed_once».start, by decide +kernel⟩

/-- `a_push_needs_a_proof_of_room/push_at_cap`: refused at `b1`, faulting [.deadElement]. -/
def «a_push_needs_a_proof_of_room».«push_at_cap» : Prog where
  slots := 0
  roots := 2
  views := [false, false]
  joins := []
  under := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨1, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [(0, 0, 0), (2, 1, 0)], false⟩]
    | 1 => [⟨0, [(0, 0, 0), (2, 2, 0)], false⟩]
    | 2 => [⟨0, [], false⟩]
    | 3 => [⟨1, [], false⟩]
    | _ => []
  base := fun
    | 0 => some (0, ⟨[(0, 0, 0), (2, 1, 0)], false⟩)
    | 1 => some (0, ⟨[(0, 0, 0), (2, 2, 0)], false⟩)
    | 2 => some (0, ⟨[], false⟩)
    | 3 => some (1, ⟨[], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := [⟨1, [], false⟩]
  cells := [.pair ⟨1, [], false⟩ none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.use 0], none, false⟩,
      ⟨[.use 1], none, false⟩,
    ], .other [.sealed] [⟨1, [], []⟩, ⟨2, [], []⟩]⟩,
    ⟨[
      ⟨[.use 2, .drop 3, .invalidate 2, .sealed, .guard false], none, false⟩,
    ], .other [.sealed] []⟩,
    ⟨[
      ⟨[.drop 3, .sealed], none, true⟩,
    ], .other [.sealed] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «a_push_needs_a_proof_of_room».«push_at_cap».start : Nat → Option AState := table «a_push_needs_a_proof_of_room».«push_at_cap» [
    some ⟨[3], [], [], [false], [], []⟩,
    some ⟨[3], [], [], [false], [], []⟩,
    some ⟨[3], [], [], [false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_push_needs_a_proof_of_room».«push_at_cap».refused : refuses «a_push_needs_a_proof_of_room».«push_at_cap» «a_push_needs_a_proof_of_room».«push_at_cap».start 1 = true := by
  decide +kernel

set_option maxRecDepth 100000 in
theorem «a_push_needs_a_proof_of_room».«push_at_cap».rejected : ¬ Accepted «a_push_needs_a_proof_of_room».«push_at_cap» :=
  rejected_of_faults (ks := [.deadElement]) (fuel := 40) (by decide +kernel)

/-- `a_push_needs_a_proof_of_room/push_below_cap`: accepted. -/
def «a_push_needs_a_proof_of_room».«push_below_cap» : Prog where
  slots := 0
  roots := 2
  views := [false, false]
  joins := []
  under := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨1, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [(0, 0, 0), (2, 1, 0)], false⟩]
    | 1 => [⟨0, [(0, 0, 0), (2, 2, 0)], false⟩]
    | 2 => [⟨0, [], false⟩]
    | 3 => [⟨1, [], false⟩]
    | _ => []
  base := fun
    | 0 => some (0, ⟨[(0, 0, 0), (2, 1, 0)], false⟩)
    | 1 => some (0, ⟨[(0, 0, 0), (2, 2, 0)], false⟩)
    | 2 => some (0, ⟨[], false⟩)
    | 3 => some (1, ⟨[], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := [⟨1, [], false⟩]
  cells := [.pair ⟨1, [], false⟩ none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.use 0], none, false⟩,
      ⟨[.use 1], none, false⟩,
    ], .other [.sealed] [⟨1, [], []⟩, ⟨2, [], []⟩]⟩,
    ⟨[
      ⟨[.use 2, .drop 3, .invalidate 2, .sealed, .guard true], none, false⟩,
    ], .other [.sealed] []⟩,
    ⟨[
      ⟨[.drop 3, .sealed], none, true⟩,
    ], .other [.sealed] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «a_push_needs_a_proof_of_room».«push_below_cap».start : Nat → Option AState := table «a_push_needs_a_proof_of_room».«push_below_cap» [
    some ⟨[3], [], [], [false], [], []⟩,
    some ⟨[3], [], [], [false], [], []⟩,
    some ⟨[3], [], [], [false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_push_needs_a_proof_of_room».«push_below_cap».accepted : Accepted «a_push_needs_a_proof_of_room».«push_below_cap» :=
  ⟨«a_push_needs_a_proof_of_room».«push_below_cap».start, by decide +kernel⟩

/-- `an_element_hole_does_not_live_across_a_call/call_in_hole`: refused at `b1`, faulting [.deadElement]. -/
def «an_element_hole_does_not_live_across_a_call».«call_in_hole» : Prog where
  slots := 0
  roots := 3
  views := [false, false, false]
  joins := []
  under := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨1, [], false⟩]
    | 2 => [⟨2, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [(0, 0, 0), (2, 1, 0)], false⟩]
    | 5 => [⟨0, [(0, 0, 0)], false⟩]
    | 2 => [⟨2, [], false⟩]
    | _ => []
  base := fun
    | 0 => some (0, ⟨[(0, 0, 0), (2, 1, 0)], false⟩)
    | 5 => some (0, ⟨[(0, 0, 0)], false⟩)
    | 2 => some (2, ⟨[], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := [⟨2, [], false⟩]
  cells := [.pair ⟨2, [], false⟩ none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.use 0], none, false⟩,
    ], .other [.sealed] [⟨1, [], []⟩, ⟨2, [], []⟩]⟩,
    ⟨[
      ⟨[.reach ⟨0, [(6, 0, 0), (8, 1, 0)], false⟩], none, false⟩,
      ⟨[.reach ⟨0, [(6, 0, 0), (8, 1, 0)], false⟩], none, false⟩,
      ⟨[.drop 1, .hole ⟨0, [(6, 0, 0), (8, 1, 0)], false⟩], none, true⟩,
      ⟨[.sealed], none, false⟩,
      ⟨[.reach ⟨0, [(6, 0, 0), (8, 1, 0)], false⟩], none, false⟩,
      ⟨[.use 2, .drop 2, .write 3, .fill ⟨0, [(6, 0, 0), (8, 1, 0)], false⟩], none, false⟩,
    ], .other [.sealed] []⟩,
    ⟨[
      ⟨[.drop 2, .sealed], none, true⟩,
    ], .other [.sealed] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «an_element_hole_does_not_live_across_a_call».«call_in_hole».start : Nat → Option AState := table «an_element_hole_does_not_live_across_a_call».«call_in_hole» [
    some ⟨[3], [], [], [false], [], []⟩,
    some ⟨[3], [], [], [false], [], []⟩,
    some ⟨[3], [], [], [false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «an_element_hole_does_not_live_across_a_call».«call_in_hole».refused : refuses «an_element_hole_does_not_live_across_a_call».«call_in_hole» «an_element_hole_does_not_live_across_a_call».«call_in_hole».start 1 = true := by
  decide +kernel

set_option maxRecDepth 100000 in
theorem «an_element_hole_does_not_live_across_a_call».«call_in_hole».rejected : ¬ Accepted «an_element_hole_does_not_live_across_a_call».«call_in_hole» :=
  rejected_of_faults (ks := [.deadElement]) (fuel := 40) (by decide +kernel)

/-- `an_element_hole_does_not_live_across_a_call/refilled_in_place`: accepted. -/
def «an_element_hole_does_not_live_across_a_call».«refilled_in_place» : Prog where
  slots := 0
  roots := 3
  views := [false, false, false]
  joins := []
  under := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨1, [], false⟩]
    | 2 => [⟨2, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [(0, 0, 0), (2, 1, 0)], false⟩]
    | 5 => [⟨0, [(0, 0, 0)], false⟩]
    | 2 => [⟨2, [], false⟩]
    | _ => []
  base := fun
    | 0 => some (0, ⟨[(0, 0, 0), (2, 1, 0)], false⟩)
    | 5 => some (0, ⟨[(0, 0, 0)], false⟩)
    | 2 => some (2, ⟨[], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := [⟨2, [], false⟩]
  cells := [.pair ⟨2, [], false⟩ none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.use 0], none, false⟩,
    ], .other [.sealed] [⟨1, [], []⟩, ⟨2, [], []⟩]⟩,
    ⟨[
      ⟨[.reach ⟨0, [(6, 0, 0), (8, 1, 0)], false⟩], none, false⟩,
      ⟨[.reach ⟨0, [(6, 0, 0), (8, 1, 0)], false⟩], none, false⟩,
      ⟨[.drop 1, .hole ⟨0, [(6, 0, 0), (8, 1, 0)], false⟩], none, true⟩,
      ⟨[.reach ⟨0, [(6, 0, 0), (8, 1, 0)], false⟩], none, false⟩,
      ⟨[.use 2, .drop 2, .write 3, .fill ⟨0, [(6, 0, 0), (8, 1, 0)], false⟩], none, false⟩,
    ], .other [.sealed] []⟩,
    ⟨[
      ⟨[.drop 2, .sealed], none, true⟩,
    ], .other [.sealed] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «an_element_hole_does_not_live_across_a_call».«refilled_in_place».start : Nat → Option AState := table «an_element_hole_does_not_live_across_a_call».«refilled_in_place» [
    some ⟨[3], [], [], [false], [], []⟩,
    some ⟨[3], [], [], [false], [], []⟩,
    some ⟨[3], [], [], [false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «an_element_hole_does_not_live_across_a_call».«refilled_in_place».accepted : Accepted «an_element_hole_does_not_live_across_a_call».«refilled_in_place» :=
  ⟨«an_element_hole_does_not_live_across_a_call».«refilled_in_place».start, by decide +kernel⟩

/-- `a_pointer_to_a_popped_element_is_stale/walk_before_pop`: accepted. -/
def «a_pointer_to_a_popped_element_is_stale».«walk_before_pop» : Prog where
  slots := 1
  roots := 2
  views := [false]
  joins := []
  under := fun
    | 0 => [⟨1, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨1, [(0, 0, 0), (2, 1, 0)], false⟩]
    | 6 => [⟨1, [(0, 0, 0)], false⟩]
    | 2 => [⟨1, [], false⟩]
    | 3 => [⟨0, [], false⟩]
    | _ => []
  base := fun
    | 0 => some (0, ⟨[(0, 0, 0), (2, 1, 0)], false⟩)
    | 6 => some (0, ⟨[(0, 0, 0)], false⟩)
    | 2 => some (0, ⟨[], false⟩)
    | _ => none
  sole := fun p => [⟨0, [], false⟩].contains p
  tracked := [⟨0, [], false⟩]
  cells := [.pair ⟨0, [], false⟩ none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.use 0], none, false⟩,
    ], .other [.sealed] [⟨1, [], []⟩, ⟨2, [], []⟩]⟩,
    ⟨[
      ⟨[.reach ⟨1, [(6, 0, 0), (8, 4, 0)], false⟩], none, false⟩,
      ⟨[.reach ⟨1, [(6, 0, 0), (8, 4, 0)], false⟩], none, false⟩,
      ⟨[.reach ⟨1, [(6, 0, 0), (8, 4, 0), (0, 0, 0), (6, 0, 0), (0, 0, 0)], false⟩], none, false⟩,
      ⟨[.use 4, .reach ⟨1, [(6, 0, 0), (8, 4, 0), (0, 0, 0), (6, 0, 0), (0, 0, 0)], false⟩], none, false⟩,
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 2, .invalidate 2, .write 3, .sealed, .guard true], none, false⟩,
      ⟨[.drop 3, .sealed], none, true⟩,
      ⟨[.dead 0], none, false⟩,
    ], .other [.sealed] []⟩,
    ⟨[
    ], .other [.sealed] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «a_pointer_to_a_popped_element_is_stale».«walk_before_pop».start : Nat → Option AState := table «a_pointer_to_a_popped_element_is_stale».«walk_before_pop» [
    some ⟨[3], [], [], [false], [], []⟩,
    some ⟨[3], [], [], [false], [], []⟩,
    some ⟨[3], [], [], [false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_pointer_to_a_popped_element_is_stale».«walk_before_pop».accepted : Accepted «a_pointer_to_a_popped_element_is_stale».«walk_before_pop» :=
  ⟨«a_pointer_to_a_popped_element_is_stale».«walk_before_pop».start, by decide +kernel⟩

/-- `a_raw_data_store_is_refused/smaller_block`: refused at `b0`, faulting [.deadElement]. -/
def «a_raw_data_store_is_refused».«smaller_block» : Prog where
  slots := 1
  roots := 2
  views := [false]
  joins := []
  under := fun
    | 0 => [⟨1, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨1, [(0, 0, 0), (2, 0, 0)], false⟩]
    | 1 => [⟨1, [(0, 0, 0), (2, 2, 0)], false⟩]
    | 2 => [⟨0, [], false⟩]
    | _ => []
  base := fun
    | 0 => some (0, ⟨[(0, 0, 0), (2, 0, 0)], false⟩)
    | 1 => some (0, ⟨[(0, 0, 0), (2, 2, 0)], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := [⟨1, [(0, 0, 0), (2, 0, 0)], false⟩]
  cells := [.pair ⟨1, [(0, 0, 0), (2, 0, 0)], false⟩ none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1], none, false⟩,
      ⟨[.use 0, .drop 0, .define 4], none, false⟩,
      ⟨[.consume 4, .sealed], none, false⟩,
      ⟨[.define 6, .sealed], none, false⟩,
      ⟨[.consume 6, .write 2], none, false⟩,
      ⟨[.use 2, .write 0, .sealed, .guard false], none, false⟩,
      ⟨[.dead 0], none, false⟩,
    ], .other [.sealed] []⟩,
  ]
  owned := [4, 6]
  nulls := []

/-- `solve`'s block start states. -/
def «a_raw_data_store_is_refused».«smaller_block».start : Nat → Option AState := table «a_raw_data_store_is_refused».«smaller_block» [
    some ⟨[3], [], [], [false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_raw_data_store_is_refused».«smaller_block».refused : refuses «a_raw_data_store_is_refused».«smaller_block» «a_raw_data_store_is_refused».«smaller_block».start 0 = true := by
  decide +kernel

set_option maxRecDepth 100000 in
theorem «a_raw_data_store_is_refused».«smaller_block».rejected : ¬ Accepted «a_raw_data_store_is_refused».«smaller_block» :=
  rejected_of_faults (ks := [.deadElement]) (fuel := 40) (by decide +kernel)

/-- `a_sub_field_hole_hides_every_element/read_in_hole`: refused at `b1`, faulting [.deadElement]. -/
def «a_sub_field_hole_hides_every_element».«read_in_hole» : Prog where
  slots := 0
  roots := 3
  views := [false, false, false]
  joins := []
  under := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨1, [], false⟩]
    | 2 => [⟨2, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [(0, 0, 0), (2, 1, 0)], false⟩]
    | 4 => [⟨0, [(0, 0, 0)], false⟩]
    | 5 => [⟨0, [(0, 0, 0)], false⟩]
    | _ => []
  base := fun
    | 0 => some (0, ⟨[(0, 0, 0), (2, 1, 0)], false⟩)
    | 4 => some (0, ⟨[(0, 0, 0)], false⟩)
    | 5 => some (0, ⟨[(0, 0, 0)], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := []
  cells := []
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.use 0], none, false⟩,
    ], .other [.sealed] [⟨1, [], []⟩, ⟨2, [], []⟩]⟩,
    ⟨[
      ⟨[.reach ⟨0, [(6, 0, 0), (8, 1, 0), (0, 0, 0)], false⟩], none, false⟩,
      ⟨[.use 1, .use 4, .drop 1, .define 7, .hole ⟨0, [(6, 0, 0), (8, 1, 0), (0, 0, 0)], false⟩], none, false⟩,
      ⟨[.reach ⟨0, [(6, 0, 0), (8, 2, 0), (0, 0, 0), (6, 0, 0), (0, 0, 0)], false⟩], none, false⟩,
      ⟨[.use 2, .use 5, .reach ⟨0, [(6, 0, 0), (8, 2, 0), (0, 0, 0), (6, 0, 0), (0, 0, 0)], false⟩], none, false⟩,
      ⟨[.consume 7, .write 1, .fill ⟨0, [(6, 0, 0), (8, 1, 0), (0, 0, 0)], false⟩], none, false⟩,
    ], .other [.sealed] []⟩,
    ⟨[
    ], .other [.sealed] []⟩,
  ]
  owned := [7]
  nulls := []

/-- `solve`'s block start states. -/
def «a_sub_field_hole_hides_every_element».«read_in_hole».start : Nat → Option AState := table «a_sub_field_hole_hides_every_element».«read_in_hole» [
    some ⟨[], [], [], [], [], []⟩,
    some ⟨[], [], [], [], [], []⟩,
    some ⟨[], [], [], [], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_sub_field_hole_hides_every_element».«read_in_hole».refused : refuses «a_sub_field_hole_hides_every_element».«read_in_hole» «a_sub_field_hole_hides_every_element».«read_in_hole».start 1 = true := by
  decide +kernel

set_option maxRecDepth 100000 in
theorem «a_sub_field_hole_hides_every_element».«read_in_hole».rejected : ¬ Accepted «a_sub_field_hole_hides_every_element».«read_in_hole» :=
  rejected_of_faults (ks := [.deadElement]) (fuel := 40) (by decide +kernel)

/-- `a_sub_field_hole_hides_every_element/read_after_refill`: accepted. -/
def «a_sub_field_hole_hides_every_element».«read_after_refill» : Prog where
  slots := 0
  roots := 3
  views := [false, false, false]
  joins := []
  under := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨1, [], false⟩]
    | 2 => [⟨2, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [(0, 0, 0), (2, 1, 0)], false⟩]
    | 4 => [⟨0, [(0, 0, 0)], false⟩]
    | 5 => [⟨0, [(0, 0, 0)], false⟩]
    | _ => []
  base := fun
    | 0 => some (0, ⟨[(0, 0, 0), (2, 1, 0)], false⟩)
    | 4 => some (0, ⟨[(0, 0, 0)], false⟩)
    | 5 => some (0, ⟨[(0, 0, 0)], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := []
  cells := []
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.use 0], none, false⟩,
    ], .other [.sealed] [⟨1, [], []⟩, ⟨2, [], []⟩]⟩,
    ⟨[
      ⟨[.reach ⟨0, [(6, 0, 0), (8, 1, 0), (0, 0, 0)], false⟩], none, false⟩,
      ⟨[.use 1, .use 4, .drop 1, .define 7, .hole ⟨0, [(6, 0, 0), (8, 1, 0), (0, 0, 0)], false⟩], none, false⟩,
      ⟨[.consume 7, .write 1, .fill ⟨0, [(6, 0, 0), (8, 1, 0), (0, 0, 0)], false⟩], none, false⟩,
      ⟨[.reach ⟨0, [(6, 0, 0), (8, 2, 0), (0, 0, 0), (6, 0, 0), (0, 0, 0)], false⟩], none, false⟩,
      ⟨[.use 2, .use 5, .reach ⟨0, [(6, 0, 0), (8, 2, 0), (0, 0, 0), (6, 0, 0), (0, 0, 0)], false⟩], none, false⟩,
    ], .other [.sealed] []⟩,
    ⟨[
    ], .other [.sealed] []⟩,
  ]
  owned := [7]
  nulls := []

/-- `solve`'s block start states. -/
def «a_sub_field_hole_hides_every_element».«read_after_refill».start : Nat → Option AState := table «a_sub_field_hole_hides_every_element».«read_after_refill» [
    some ⟨[], [], [], [], [], []⟩,
    some ⟨[], [], [], [], [], []⟩,
    some ⟨[], [], [], [], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_sub_field_hole_hides_every_element».«read_after_refill».accepted : Accepted «a_sub_field_hole_hides_every_element».«read_after_refill» :=
  ⟨«a_sub_field_hole_hides_every_element».«read_after_refill».start, by decide +kernel⟩

/-- `a_ranged_move_out_of_owning_elements_is_refused/ranged_move`: refused at `b1`, faulting [.deadElement]. -/
def «a_ranged_move_out_of_owning_elements_is_refused».«ranged_move» : Prog where
  slots := 0
  roots := 3
  views := [false, false, false]
  joins := []
  under := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨1, [], false⟩]
    | 2 => [⟨2, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [(0, 0, 0), (2, 1, 0)], false⟩]
    | 1 => [⟨1, [(0, 0, 0), (2, 1, 0)], false⟩]
    | 2 => [⟨1, [(0, 0, 0), (2, 2, 0)], false⟩]
    | 8 => [⟨0, [(0, 0, 0)], false⟩]
    | 9 => [⟨1, [(0, 0, 0)], false⟩]
    | _ => []
  base := fun
    | 0 => some (0, ⟨[(0, 0, 0), (2, 1, 0)], false⟩)
    | 1 => some (1, ⟨[(0, 0, 0), (2, 1, 0)], false⟩)
    | 2 => some (1, ⟨[(0, 0, 0), (2, 2, 0)], false⟩)
    | 8 => some (0, ⟨[(0, 0, 0)], false⟩)
    | 9 => some (1, ⟨[(0, 0, 0)], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := []
  cells := []
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.use 0], none, false⟩,
      ⟨[.use 1], none, false⟩,
      ⟨[.use 2], none, false⟩,
    ], .other [.sealed] [⟨1, [], []⟩, ⟨2, [], []⟩]⟩,
    ⟨[
      ⟨[.reach ⟨0, [(6, 0, 0), (9, 0, 0)], false⟩], none, false⟩,
      ⟨[.reach ⟨1, [(6, 0, 0), (9, 0, 0)], false⟩], none, false⟩,
      ⟨[.use 3, .use 8, .drop 3, .write 4, .guard false, .sealed], none, false⟩,
    ], .other [.sealed] []⟩,
    ⟨[
    ], .other [.sealed] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «a_ranged_move_out_of_owning_elements_is_refused».«ranged_move».start : Nat → Option AState := table «a_ranged_move_out_of_owning_elements_is_refused».«ranged_move» [
    some ⟨[], [], [], [], [], []⟩,
    some ⟨[], [], [], [], [], []⟩,
    some ⟨[], [], [], [], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_ranged_move_out_of_owning_elements_is_refused».«ranged_move».refused : refuses «a_ranged_move_out_of_owning_elements_is_refused».«ranged_move» «a_ranged_move_out_of_owning_elements_is_refused».«ranged_move».start 1 = true := by
  decide +kernel

set_option maxRecDepth 100000 in
theorem «a_ranged_move_out_of_owning_elements_is_refused».«ranged_move».rejected : ¬ Accepted «a_ranged_move_out_of_owning_elements_is_refused».«ranged_move» :=
  rejected_of_faults (ks := [.deadElement]) (fuel := 40) (by decide +kernel)

/-- `a_ranged_move_out_of_owning_elements_is_refused/empty_ranged_move`: accepted. -/
def «a_ranged_move_out_of_owning_elements_is_refused».«empty_ranged_move» : Prog where
  slots := 0
  roots := 3
  views := [false, false, false]
  joins := []
  under := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨1, [], false⟩]
    | 2 => [⟨2, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [(0, 0, 0), (2, 1, 0)], false⟩]
    | 1 => [⟨1, [(0, 0, 0), (2, 1, 0)], false⟩]
    | 2 => [⟨1, [(0, 0, 0), (2, 2, 0)], false⟩]
    | 8 => [⟨0, [(0, 0, 0)], false⟩]
    | 9 => [⟨1, [(0, 0, 0)], false⟩]
    | _ => []
  base := fun
    | 0 => some (0, ⟨[(0, 0, 0), (2, 1, 0)], false⟩)
    | 1 => some (1, ⟨[(0, 0, 0), (2, 1, 0)], false⟩)
    | 2 => some (1, ⟨[(0, 0, 0), (2, 2, 0)], false⟩)
    | 8 => some (0, ⟨[(0, 0, 0)], false⟩)
    | 9 => some (1, ⟨[(0, 0, 0)], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := []
  cells := []
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.use 0], none, false⟩,
      ⟨[.use 1], none, false⟩,
      ⟨[.use 2], none, false⟩,
    ], .other [.sealed] [⟨1, [], []⟩, ⟨2, [], []⟩]⟩,
    ⟨[
      ⟨[.reach ⟨0, [(6, 0, 0), (9, 0, 0)], false⟩], none, false⟩,
      ⟨[.reach ⟨1, [(6, 0, 0), (9, 0, 0)], false⟩], none, false⟩,
      ⟨[.use 3, .use 8, .drop 3, .write 4, .sealed], none, false⟩,
    ], .other [.sealed] []⟩,
    ⟨[
    ], .other [.sealed] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «a_ranged_move_out_of_owning_elements_is_refused».«empty_ranged_move».start : Nat → Option AState := table «a_ranged_move_out_of_owning_elements_is_refused».«empty_ranged_move» [
    some ⟨[], [], [], [], [], []⟩,
    some ⟨[], [], [], [], [], []⟩,
    some ⟨[], [], [], [], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_ranged_move_out_of_owning_elements_is_refused».«empty_ranged_move».accepted : Accepted «a_ranged_move_out_of_owning_elements_is_refused».«empty_ranged_move» :=
  ⟨«a_ranged_move_out_of_owning_elements_is_refused».«empty_ranged_move».start, by decide +kernel⟩

/-- `an_install_with_live_elements_is_refused/install_len_4`: refused at `b1`, faulting [.deadElement]. -/
def «an_install_with_live_elements_is_refused».«install_len_4» : Prog where
  slots := 0
  roots := 1
  views := [false]
  joins := []
  under := fun
    | 0 => [⟨0, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | _ => []
  base := fun
    | 0 => some (0, ⟨[], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := [⟨0, [], false⟩]
  cells := [.pair ⟨0, [], false⟩ none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.define 3, .sealed], none, false⟩,
    ], .other [.sealed] [⟨1, [], []⟩, ⟨2, [], []⟩]⟩,
    ⟨[
      ⟨[.drop 0, .sealed], none, true⟩,
      ⟨[.consume 3, .write 0, .sealed, .guard false], none, false⟩,
    ], .other [.sealed] []⟩,
    ⟨[
    ], .other [.sealed] []⟩,
  ]
  owned := [3]
  nulls := [6]

/-- `solve`'s block start states. -/
def «an_install_with_live_elements_is_refused».«install_len_4».start : Nat → Option AState := table «an_install_with_live_elements_is_refused».«install_len_4» [
    some ⟨[3], [], [], [false], [], []⟩,
    some ⟨[3], [], [], [false], [], []⟩,
    some ⟨[3], [], [], [false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «an_install_with_live_elements_is_refused».«install_len_4».refused : refuses «an_install_with_live_elements_is_refused».«install_len_4» «an_install_with_live_elements_is_refused».«install_len_4».start 1 = true := by
  decide +kernel

set_option maxRecDepth 100000 in
theorem «an_install_with_live_elements_is_refused».«install_len_4».rejected : ¬ Accepted «an_install_with_live_elements_is_refused».«install_len_4» :=
  rejected_of_faults (ks := [.deadElement]) (fuel := 40) (by decide +kernel)

/-- `an_install_with_live_elements_is_refused/install_len_0`: accepted. -/
def «an_install_with_live_elements_is_refused».«install_len_0» : Prog where
  slots := 0
  roots := 1
  views := [false]
  joins := []
  under := fun
    | 0 => [⟨0, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | _ => []
  base := fun
    | 0 => some (0, ⟨[], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := [⟨0, [], false⟩]
  cells := [.pair ⟨0, [], false⟩ none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.define 3, .sealed], none, false⟩,
    ], .other [.sealed] [⟨1, [], []⟩, ⟨2, [], []⟩]⟩,
    ⟨[
      ⟨[.drop 0, .sealed], none, true⟩,
      ⟨[.consume 3, .write 0, .sealed, .guard true], none, false⟩,
    ], .other [.sealed] []⟩,
    ⟨[
    ], .other [.sealed] []⟩,
  ]
  owned := [3]
  nulls := [6]

/-- `solve`'s block start states. -/
def «an_install_with_live_elements_is_refused».«install_len_0».start : Nat → Option AState := table «an_install_with_live_elements_is_refused».«install_len_0» [
    some ⟨[3], [], [], [false], [], []⟩,
    some ⟨[3], [], [], [false], [], []⟩,
    some ⟨[3], [], [], [false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «an_install_with_live_elements_is_refused».«install_len_0».accepted : Accepted «an_install_with_live_elements_is_refused».«install_len_0» :=
  ⟨«an_install_with_live_elements_is_refused».«install_len_0».start, by decide +kernel⟩

/-- `a_hole_is_one_element_refilled_whole_in_its_block/second_hole`: refused at `b1`, faulting [.deadElement]. -/
def «a_hole_is_one_element_refilled_whole_in_its_block».«second_hole» : Prog where
  slots := 0
  roots := 5
  views := [false, false, false, false, false]
  joins := []
  under := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨1, [], false⟩]
    | 2 => [⟨2, [], false⟩]
    | 3 => [⟨3, [], false⟩]
    | 4 => [⟨4, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [(0, 0, 0), (2, 1, 0)], false⟩]
    | 8 => [⟨0, [(0, 0, 0)], false⟩]
    | 9 => [⟨0, [(0, 0, 0)], false⟩]
    | 3 => [⟨3, [], false⟩]
    | 4 => [⟨4, [], false⟩]
    | 5 => [⟨3, [(0, 0, 0)], false⟩]
    | _ => []
  base := fun
    | 0 => some (0, ⟨[(0, 0, 0), (2, 1, 0)], false⟩)
    | 8 => some (0, ⟨[(0, 0, 0)], false⟩)
    | 9 => some (0, ⟨[(0, 0, 0)], false⟩)
    | 3 => some (3, ⟨[], false⟩)
    | 4 => some (4, ⟨[], false⟩)
    | 5 => some (3, ⟨[(0, 0, 0)], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := [⟨3, [], false⟩, ⟨4, [], false⟩]
  cells := [.pair ⟨3, [], false⟩ none,
    .pair ⟨4, [], false⟩ none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.use 0], none, false⟩,
    ], .other [.sealed] [⟨1, [], []⟩, ⟨3, [], []⟩]⟩,
    ⟨[
      ⟨[.reach ⟨0, [(6, 0, 0), (8, 1, 0)], false⟩], none, false⟩,
      ⟨[.reach ⟨0, [(6, 0, 0), (8, 2, 0)], false⟩], none, false⟩,
      ⟨[.reach ⟨0, [(6, 0, 0), (8, 1, 0), (0, 0, 0)], false⟩], none, false⟩,
      ⟨[.drop 1, .hole ⟨0, [(6, 0, 0), (8, 1, 0)], false⟩], none, true⟩,
      ⟨[.drop 2, .hole ⟨0, [(6, 0, 0), (8, 2, 0)], false⟩], none, true⟩,
      ⟨[.use 3, .drop 3, .write 1, .fill ⟨0, [(6, 0, 0), (8, 1, 0)], false⟩], none, false⟩,
      ⟨[.use 4, .drop 4, .write 2, .fill ⟨0, [(6, 0, 0), (8, 2, 0)], false⟩], none, false⟩,
    ], .other [.sealed] [⟨2, [], []⟩]⟩,
    ⟨[
    ], .other [.sealed] []⟩,
    ⟨[
      ⟨[.drop 3, .sealed], none, true⟩,
      ⟨[.drop 4, .sealed], none, true⟩,
    ], .other [.sealed] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «a_hole_is_one_element_refilled_whole_in_its_block».«second_hole».start : Nat → Option AState := table «a_hole_is_one_element_refilled_whole_in_its_block».«second_hole» [
    some ⟨[3, 3], [], [], [false, false], [], []⟩,
    some ⟨[3, 3], [], [], [false, false], [], []⟩,
    some ⟨[12, 12], [], [], [false, false], [], []⟩,
    some ⟨[3, 3], [], [], [false, false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_hole_is_one_element_refilled_whole_in_its_block».«second_hole».refused : refuses «a_hole_is_one_element_refilled_whole_in_its_block».«second_hole» «a_hole_is_one_element_refilled_whole_in_its_block».«second_hole».start 1 = true := by
  decide +kernel

set_option maxRecDepth 100000 in
theorem «a_hole_is_one_element_refilled_whole_in_its_block».«second_hole».rejected : ¬ Accepted «a_hole_is_one_element_refilled_whole_in_its_block».«second_hole» :=
  rejected_of_faults (ks := [.deadElement]) (fuel := 40) (by decide +kernel)

/-- `a_hole_is_one_element_refilled_whole_in_its_block/part_written`: refused at `b1`, faulting [.deadElement]. -/
def «a_hole_is_one_element_refilled_whole_in_its_block».«part_written» : Prog where
  slots := 0
  roots := 5
  views := [false, false, false, false, false]
  joins := []
  under := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨1, [], false⟩]
    | 2 => [⟨2, [], false⟩]
    | 3 => [⟨3, [], false⟩]
    | 4 => [⟨4, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [(0, 0, 0), (2, 1, 0)], false⟩]
    | 8 => [⟨0, [(0, 0, 0)], false⟩]
    | 9 => [⟨0, [(0, 0, 0)], false⟩]
    | 3 => [⟨3, [], false⟩]
    | 4 => [⟨4, [], false⟩]
    | 5 => [⟨3, [(0, 0, 0)], false⟩]
    | _ => []
  base := fun
    | 0 => some (0, ⟨[(0, 0, 0), (2, 1, 0)], false⟩)
    | 8 => some (0, ⟨[(0, 0, 0)], false⟩)
    | 9 => some (0, ⟨[(0, 0, 0)], false⟩)
    | 3 => some (3, ⟨[], false⟩)
    | 4 => some (4, ⟨[], false⟩)
    | 5 => some (3, ⟨[(0, 0, 0)], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := [⟨3, [(0, 0, 0)], false⟩, ⟨4, [], false⟩, ⟨3, [], false⟩]
  cells := [.pair ⟨3, [(0, 0, 0)], false⟩ none,
    .pair ⟨4, [], false⟩ none,
    .pair ⟨3, [], false⟩ none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.use 0], none, false⟩,
    ], .other [.sealed] [⟨1, [], []⟩, ⟨3, [], []⟩]⟩,
    ⟨[
      ⟨[.reach ⟨0, [(6, 0, 0), (8, 1, 0)], false⟩], none, false⟩,
      ⟨[.reach ⟨0, [(6, 0, 0), (8, 2, 0)], false⟩], none, false⟩,
      ⟨[.reach ⟨0, [(6, 0, 0), (8, 1, 0), (0, 0, 0)], false⟩], none, false⟩,
      ⟨[.drop 1, .hole ⟨0, [(6, 0, 0), (8, 1, 0)], false⟩], none, true⟩,
      ⟨[.use 5, .drop 5, .define 9], none, false⟩,
      ⟨[.consume 9, .write 6, .fill ⟨0, [(6, 0, 0), (8, 1, 0), (0, 0, 0)], false⟩], none, false⟩,
    ], .other [.sealed] [⟨2, [], []⟩]⟩,
    ⟨[
      ⟨[.drop 4, .sealed], none, true⟩,
    ], .other [.sealed] []⟩,
    ⟨[
      ⟨[.drop 3, .sealed], none, true⟩,
      ⟨[.drop 4, .sealed], none, true⟩,
    ], .other [.sealed] []⟩,
  ]
  owned := [9]
  nulls := []

/-- `solve`'s block start states. -/
def «a_hole_is_one_element_refilled_whole_in_its_block».«part_written».start : Nat → Option AState := table «a_hole_is_one_element_refilled_whole_in_its_block».«part_written» [
    some ⟨[3, 3, 3], [], [], [false, false, false], [], []⟩,
    some ⟨[3, 3, 3], [], [], [false, false, false], [], []⟩,
    some ⟨[12, 3, 3], [], [], [false, false, false], [9], []⟩,
    some ⟨[3, 3, 3], [], [], [false, false, false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_hole_is_one_element_refilled_whole_in_its_block».«part_written».refused : refuses «a_hole_is_one_element_refilled_whole_in_its_block».«part_written» «a_hole_is_one_element_refilled_whole_in_its_block».«part_written».start 1 = true := by
  decide +kernel

set_option maxRecDepth 100000 in
theorem «a_hole_is_one_element_refilled_whole_in_its_block».«part_written».rejected : ¬ Accepted «a_hole_is_one_element_refilled_whole_in_its_block».«part_written» :=
  rejected_of_faults (ks := [.deadElement]) (fuel := 40) (by decide +kernel)

/-- `a_hole_is_one_element_refilled_whole_in_its_block/across_edge`: refused at `b1`, faulting [.deadElement]. -/
def «a_hole_is_one_element_refilled_whole_in_its_block».«across_edge» : Prog where
  slots := 0
  roots := 5
  views := [false, false, false, false, false]
  joins := []
  under := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨1, [], false⟩]
    | 2 => [⟨2, [], false⟩]
    | 3 => [⟨3, [], false⟩]
    | 4 => [⟨4, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [(0, 0, 0), (2, 1, 0)], false⟩]
    | 8 => [⟨0, [(0, 0, 0)], false⟩]
    | 9 => [⟨0, [(0, 0, 0)], false⟩]
    | 3 => [⟨3, [], false⟩]
    | 4 => [⟨4, [], false⟩]
    | 5 => [⟨3, [(0, 0, 0)], false⟩]
    | _ => []
  base := fun
    | 0 => some (0, ⟨[(0, 0, 0), (2, 1, 0)], false⟩)
    | 8 => some (0, ⟨[(0, 0, 0)], false⟩)
    | 9 => some (0, ⟨[(0, 0, 0)], false⟩)
    | 3 => some (3, ⟨[], false⟩)
    | 4 => some (4, ⟨[], false⟩)
    | 5 => some (3, ⟨[(0, 0, 0)], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := [⟨3, [], false⟩, ⟨4, [], false⟩]
  cells := [.pair ⟨3, [], false⟩ none,
    .pair ⟨4, [], false⟩ none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.use 0], none, false⟩,
    ], .other [.sealed] [⟨1, [], []⟩, ⟨3, [], []⟩]⟩,
    ⟨[
      ⟨[.reach ⟨0, [(6, 0, 0), (8, 1, 0)], false⟩], none, false⟩,
      ⟨[.reach ⟨0, [(6, 0, 0), (8, 2, 0)], false⟩], none, false⟩,
      ⟨[.reach ⟨0, [(6, 0, 0), (8, 1, 0), (0, 0, 0)], false⟩], none, false⟩,
      ⟨[.drop 1, .hole ⟨0, [(6, 0, 0), (8, 1, 0)], false⟩], none, true⟩,
    ], .other [.sealed] [⟨2, [], []⟩]⟩,
    ⟨[
      ⟨[.use 3, .drop 3, .write 1, .fill ⟨0, [(6, 0, 0), (8, 1, 0)], false⟩], none, false⟩,
      ⟨[.drop 4, .sealed], none, true⟩,
    ], .other [.sealed] []⟩,
    ⟨[
      ⟨[.drop 3, .sealed], none, true⟩,
      ⟨[.drop 4, .sealed], none, true⟩,
    ], .other [.sealed] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «a_hole_is_one_element_refilled_whole_in_its_block».«across_edge».start : Nat → Option AState := table «a_hole_is_one_element_refilled_whole_in_its_block».«across_edge» [
    some ⟨[3, 3], [], [], [false, false], [], []⟩,
    some ⟨[3, 3], [], [], [false, false], [], []⟩,
    some ⟨[3, 3], [], [], [false, false], [], []⟩,
    some ⟨[3, 3], [], [], [false, false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_hole_is_one_element_refilled_whole_in_its_block».«across_edge».refused : refuses «a_hole_is_one_element_refilled_whole_in_its_block».«across_edge» «a_hole_is_one_element_refilled_whole_in_its_block».«across_edge».start 1 = true := by
  decide +kernel

set_option maxRecDepth 100000 in
theorem «a_hole_is_one_element_refilled_whole_in_its_block».«across_edge».rejected : ¬ Accepted «a_hole_is_one_element_refilled_whole_in_its_block».«across_edge» :=
  rejected_of_faults (ks := [.deadElement]) (fuel := 40) (by decide +kernel)

/-- `a_hole_is_one_element_refilled_whole_in_its_block/refilled_whole`: accepted. -/
def «a_hole_is_one_element_refilled_whole_in_its_block».«refilled_whole» : Prog where
  slots := 0
  roots := 5
  views := [false, false, false, false, false]
  joins := []
  under := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨1, [], false⟩]
    | 2 => [⟨2, [], false⟩]
    | 3 => [⟨3, [], false⟩]
    | 4 => [⟨4, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [(0, 0, 0), (2, 1, 0)], false⟩]
    | 8 => [⟨0, [(0, 0, 0)], false⟩]
    | 9 => [⟨0, [(0, 0, 0)], false⟩]
    | 3 => [⟨3, [], false⟩]
    | 4 => [⟨4, [], false⟩]
    | 5 => [⟨3, [(0, 0, 0)], false⟩]
    | _ => []
  base := fun
    | 0 => some (0, ⟨[(0, 0, 0), (2, 1, 0)], false⟩)
    | 8 => some (0, ⟨[(0, 0, 0)], false⟩)
    | 9 => some (0, ⟨[(0, 0, 0)], false⟩)
    | 3 => some (3, ⟨[], false⟩)
    | 4 => some (4, ⟨[], false⟩)
    | 5 => some (3, ⟨[(0, 0, 0)], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := [⟨3, [], false⟩, ⟨4, [], false⟩]
  cells := [.pair ⟨3, [], false⟩ none,
    .pair ⟨4, [], false⟩ none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.use 0], none, false⟩,
    ], .other [.sealed] [⟨1, [], []⟩, ⟨3, [], []⟩]⟩,
    ⟨[
      ⟨[.reach ⟨0, [(6, 0, 0), (8, 1, 0)], false⟩], none, false⟩,
      ⟨[.reach ⟨0, [(6, 0, 0), (8, 2, 0)], false⟩], none, false⟩,
      ⟨[.reach ⟨0, [(6, 0, 0), (8, 1, 0), (0, 0, 0)], false⟩], none, false⟩,
      ⟨[.drop 1, .hole ⟨0, [(6, 0, 0), (8, 1, 0)], false⟩], none, true⟩,
      ⟨[.use 3, .drop 3, .write 1, .fill ⟨0, [(6, 0, 0), (8, 1, 0)], false⟩], none, false⟩,
    ], .other [.sealed] [⟨2, [], []⟩]⟩,
    ⟨[
      ⟨[.drop 4, .sealed], none, true⟩,
    ], .other [.sealed] []⟩,
    ⟨[
      ⟨[.drop 3, .sealed], none, true⟩,
      ⟨[.drop 4, .sealed], none, true⟩,
    ], .other [.sealed] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «a_hole_is_one_element_refilled_whole_in_its_block».«refilled_whole».start : Nat → Option AState := table «a_hole_is_one_element_refilled_whole_in_its_block».«refilled_whole» [
    some ⟨[3, 3], [], [], [false, false], [], []⟩,
    some ⟨[3, 3], [], [], [false, false], [], []⟩,
    some ⟨[12, 3], [], [], [false, false], [], []⟩,
    some ⟨[3, 3], [], [], [false, false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_hole_is_one_element_refilled_whole_in_its_block».«refilled_whole».accepted : Accepted «a_hole_is_one_element_refilled_whole_in_its_block».«refilled_whole» :=
  ⟨«a_hole_is_one_element_refilled_whole_in_its_block».«refilled_whole».start, by decide +kernel⟩

/-- `a_columns_row_is_held_to_the_element_ledger/popped`: accepted. -/
def «a_columns_row_is_held_to_the_element_ledger».«popped» : Prog where
  slots := 1
  roots := 2
  views := [false]
  joins := []
  under := fun
    | 0 => [⟨1, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨1, [(0, 0, 0), (2, 1, 0)], false⟩]
    | 1 => [⟨1, [], false⟩]
    | 2 => [⟨0, [], false⟩]
    | _ => []
  base := fun
    | 0 => some (0, ⟨[(0, 0, 0), (2, 1, 0)], false⟩)
    | 1 => some (0, ⟨[], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := [⟨0, [], false⟩]
  cells := [.pair ⟨0, [], false⟩ none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.use 0], none, false⟩,
    ], .other [.sealed] [⟨1, [], []⟩, ⟨2, [], []⟩]⟩,
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .invalidate 1, .write 2, .sealed, .guard true], none, false⟩,
      ⟨[.drop 2, .sealed], none, true⟩,
      ⟨[.dead 0], none, false⟩,
    ], .other [.sealed] []⟩,
    ⟨[
    ], .other [.sealed] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «a_columns_row_is_held_to_the_element_ledger».«popped».start : Nat → Option AState := table «a_columns_row_is_held_to_the_element_ledger».«popped» [
    some ⟨[3], [], [], [false], [], []⟩,
    some ⟨[3], [], [], [false], [], []⟩,
    some ⟨[3], [], [], [false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_columns_row_is_held_to_the_element_ledger».«popped».accepted : Accepted «a_columns_row_is_held_to_the_element_ledger».«popped» :=
  ⟨«a_columns_row_is_held_to_the_element_ledger».«popped».start, by decide +kernel⟩

/-- `a_pointer_remade_from_a_join_keeps_the_joins_state/whole_ok`: accepted. -/
def «a_pointer_remade_from_a_join_keeps_the_joins_state».«whole_ok» : Prog where
  slots := 1
  roots := 3
  views := [false, false]
  joins := [4, 6]
  under := fun
    | 0 => [⟨1, [], false⟩]
    | 1 => [⟨2, [], false⟩]
    | 4 => [⟨0, [], false⟩]
    | 6 => [⟨0, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨2, [], false⟩]
    | 2 => [⟨0, [], false⟩]
    | 3 => [⟨0, [], false⟩]
    | _ => []
  base := fun
    | 1 => some (1, ⟨[], false⟩)
    | 2 => some (4, ⟨[], false⟩)
    | 3 => some (6, ⟨[], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := [⟨2, [], false⟩, ⟨0, [], false⟩, ⟨4, [], false⟩, ⟨3, [], false⟩]
  cells := [.pair ⟨2, [], false⟩ none,
    .pair ⟨0, [], false⟩ none,
    .pair ⟨4, [], false⟩ none,
    .pair ⟨3, [], false⟩ none,
    .bind ⟨0, [], false⟩ ⟨4, [], false⟩ 1 none,
    .bind ⟨0, [], false⟩ ⟨3, [], false⟩ 1 none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .drop 1, .write 0], none, false⟩,
      ⟨[.drop 0], none, true⟩,
    ], .other [] [⟨1, [], []⟩, ⟨2, [], []⟩]⟩,
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.write 0], none, false⟩,
    ], .other [] [⟨3, [(4, .at ⟨0, [], false⟩)], []⟩]⟩,
    ⟨[
    ], .other [] [⟨3, [(4, .none)], []⟩]⟩,
    ⟨[
      ⟨[.write 2], none, false⟩,
    ], .other [] [⟨4, [(6, .ptr 4 ⟨[], false⟩)], []⟩]⟩,
    ⟨[
      ⟨[.drop 3], none, true⟩,
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «a_pointer_remade_from_a_join_keeps_the_joins_state».«whole_ok».start : Nat → Option AState := table «a_pointer_remade_from_a_join_keeps_the_joins_state».«whole_ok» [
    some ⟨[3, 3, 3, 3, 3, 3], [], [], [false, false, false, false], [], []⟩,
    some ⟨[12, 12, 3, 3, 3, 3], [], [], [false, false, false, false], [], []⟩,
    some ⟨[12, 12, 3, 3, 3, 3], [], [], [false, false, false, false], [], []⟩,
    some ⟨[12, 15, 3, 3, 3, 15], [], [], [false, false, false, false], [], []⟩,
    some ⟨[12, 15, 3, 3, 15, 15], [], [], [false, false, false, false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_pointer_remade_from_a_join_keeps_the_joins_state».«whole_ok».accepted : Accepted «a_pointer_remade_from_a_join_keeps_the_joins_state».«whole_ok» :=
  ⟨«a_pointer_remade_from_a_join_keeps_the_joins_state».«whole_ok».start, by decide +kernel⟩

/-- `a_pointer_remade_from_a_join_keeps_the_joins_state/whole_twice`: refused at `b4`, faulting [.doubleDrop, .danglingView]. -/
def «a_pointer_remade_from_a_join_keeps_the_joins_state».«whole_twice» : Prog where
  slots := 1
  roots := 3
  views := [false, false]
  joins := [4, 6]
  under := fun
    | 0 => [⟨1, [], false⟩]
    | 1 => [⟨2, [], false⟩]
    | 4 => [⟨0, [], false⟩]
    | 6 => [⟨0, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨2, [], false⟩]
    | 2 => [⟨0, [], false⟩]
    | 3 => [⟨0, [], false⟩]
    | _ => []
  base := fun
    | 1 => some (1, ⟨[], false⟩)
    | 2 => some (4, ⟨[], false⟩)
    | 3 => some (6, ⟨[], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := [⟨2, [], false⟩, ⟨0, [], false⟩, ⟨4, [], false⟩, ⟨3, [], false⟩]
  cells := [.pair ⟨2, [], false⟩ none,
    .pair ⟨0, [], false⟩ none,
    .pair ⟨4, [], false⟩ none,
    .pair ⟨3, [], false⟩ none,
    .bind ⟨0, [], false⟩ ⟨4, [], false⟩ 1 none,
    .bind ⟨0, [], false⟩ ⟨3, [], false⟩ 1 none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .drop 1, .write 0], none, false⟩,
      ⟨[.drop 0], none, true⟩,
    ], .other [] [⟨1, [], []⟩, ⟨2, [], []⟩]⟩,
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.write 0], none, false⟩,
    ], .other [] [⟨3, [(4, .at ⟨0, [], false⟩)], []⟩]⟩,
    ⟨[
    ], .other [] [⟨3, [(4, .none)], []⟩]⟩,
    ⟨[
      ⟨[.write 2], none, false⟩,
    ], .other [] [⟨4, [(6, .ptr 4 ⟨[], false⟩)], []⟩]⟩,
    ⟨[
      ⟨[.drop 3], none, true⟩,
      ⟨[.drop 3], none, true⟩,
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «a_pointer_remade_from_a_join_keeps_the_joins_state».«whole_twice».start : Nat → Option AState := table «a_pointer_remade_from_a_join_keeps_the_joins_state».«whole_twice» [
    some ⟨[3, 3, 3, 3, 3, 3], [], [], [false, false, false, false], [], []⟩,
    some ⟨[12, 12, 3, 3, 3, 3], [], [], [false, false, false, false], [], []⟩,
    some ⟨[12, 12, 3, 3, 3, 3], [], [], [false, false, false, false], [], []⟩,
    some ⟨[12, 15, 3, 3, 3, 15], [], [], [false, false, false, false], [], []⟩,
    some ⟨[12, 15, 3, 3, 15, 15], [], [], [false, false, false, false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_pointer_remade_from_a_join_keeps_the_joins_state».«whole_twice».refused : refuses «a_pointer_remade_from_a_join_keeps_the_joins_state».«whole_twice» «a_pointer_remade_from_a_join_keeps_the_joins_state».«whole_twice».start 4 = true := by
  decide +kernel

set_option maxRecDepth 100000 in
theorem «a_pointer_remade_from_a_join_keeps_the_joins_state».«whole_twice».rejected : ¬ Accepted «a_pointer_remade_from_a_join_keeps_the_joins_state».«whole_twice» :=
  rejected_of_faults (ks := [.doubleDrop, .danglingView]) (fuel := 40) (by decide +kernel)

/-- `a_pointer_remade_from_a_join_keeps_the_joins_state/whole_mid_drop`: refused at `b4`, faulting [.doubleDrop, .danglingView]. -/
def «a_pointer_remade_from_a_join_keeps_the_joins_state».«whole_mid_drop» : Prog where
  slots := 1
  roots := 3
  views := [false, false]
  joins := [4, 6]
  under := fun
    | 0 => [⟨1, [], false⟩]
    | 1 => [⟨2, [], false⟩]
    | 4 => [⟨0, [], false⟩]
    | 6 => [⟨0, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨2, [], false⟩]
    | 2 => [⟨0, [], false⟩]
    | 3 => [⟨0, [], false⟩]
    | _ => []
  base := fun
    | 1 => some (1, ⟨[], false⟩)
    | 2 => some (4, ⟨[], false⟩)
    | 3 => some (6, ⟨[], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := [⟨2, [], false⟩, ⟨0, [], false⟩, ⟨3, [], false⟩, ⟨4, [], false⟩]
  cells := [.pair ⟨2, [], false⟩ none,
    .pair ⟨0, [], false⟩ none,
    .pair ⟨3, [], false⟩ none,
    .pair ⟨4, [], false⟩ none,
    .bind ⟨0, [], false⟩ ⟨3, [], false⟩ 1 none,
    .bind ⟨0, [], false⟩ ⟨4, [], false⟩ 1 none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .drop 1, .write 0], none, false⟩,
      ⟨[.drop 0], none, true⟩,
    ], .other [] [⟨1, [], []⟩, ⟨2, [], []⟩]⟩,
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.write 0], none, false⟩,
    ], .other [] [⟨3, [(4, .at ⟨0, [], false⟩)], []⟩]⟩,
    ⟨[
    ], .other [] [⟨3, [(4, .none)], []⟩]⟩,
    ⟨[
      ⟨[.write 2], none, false⟩,
      ⟨[.drop 2], none, true⟩,
    ], .other [] [⟨4, [(6, .ptr 4 ⟨[], false⟩)], []⟩]⟩,
    ⟨[
      ⟨[.drop 3], none, true⟩,
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «a_pointer_remade_from_a_join_keeps_the_joins_state».«whole_mid_drop».start : Nat → Option AState := table «a_pointer_remade_from_a_join_keeps_the_joins_state».«whole_mid_drop» [
    some ⟨[3, 3, 3, 3, 3, 3], [], [], [false, false, false, false], [], []⟩,
    some ⟨[12, 12, 3, 3, 3, 3], [], [], [false, false, false, false], [], []⟩,
    some ⟨[12, 12, 3, 3, 3, 3], [], [], [false, false, false, false], [], []⟩,
    some ⟨[12, 15, 3, 3, 15, 3], [], [], [false, false, false, false], [], []⟩,
    some ⟨[12, 15, 12, 12, 15, 15], [], [], [false, false, false, false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_pointer_remade_from_a_join_keeps_the_joins_state».«whole_mid_drop».refused : refuses «a_pointer_remade_from_a_join_keeps_the_joins_state».«whole_mid_drop» «a_pointer_remade_from_a_join_keeps_the_joins_state».«whole_mid_drop».start 4 = true := by
  decide +kernel

set_option maxRecDepth 100000 in
theorem «a_pointer_remade_from_a_join_keeps_the_joins_state».«whole_mid_drop».rejected : ¬ Accepted «a_pointer_remade_from_a_join_keeps_the_joins_state».«whole_mid_drop» :=
  rejected_of_faults (ks := [.doubleDrop, .danglingView]) (fuel := 40) (by decide +kernel)

/-- `a_pointer_remade_from_a_join_keeps_the_joins_state/whole_dropped_arm`: accepted. -/
def «a_pointer_remade_from_a_join_keeps_the_joins_state».«whole_dropped_arm» : Prog where
  slots := 1
  roots := 3
  views := [false, false]
  joins := [4, 6]
  under := fun
    | 0 => [⟨1, [], false⟩]
    | 1 => [⟨2, [], false⟩]
    | 4 => [⟨0, [], false⟩]
    | 6 => [⟨0, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨2, [], false⟩]
    | 2 => [⟨0, [], false⟩]
    | 3 => [⟨0, [], false⟩]
    | _ => []
  base := fun
    | 1 => some (1, ⟨[], false⟩)
    | 2 => some (4, ⟨[], false⟩)
    | 3 => some (6, ⟨[], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := [⟨2, [], false⟩, ⟨0, [], false⟩, ⟨4, [], false⟩, ⟨3, [], false⟩]
  cells := [.pair ⟨2, [], false⟩ none,
    .pair ⟨0, [], false⟩ none,
    .pair ⟨4, [], false⟩ none,
    .pair ⟨3, [], false⟩ none,
    .bind ⟨0, [], false⟩ ⟨4, [], false⟩ 1 none,
    .bind ⟨0, [], false⟩ ⟨3, [], false⟩ 1 none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .drop 1, .write 0], none, false⟩,
      ⟨[.drop 0], none, true⟩,
    ], .other [] [⟨1, [], []⟩, ⟨2, [], []⟩]⟩,
    ⟨[
    ], .other [] [⟨3, [(4, .at ⟨0, [], false⟩)], []⟩]⟩,
    ⟨[
    ], .other [] [⟨3, [(4, .none)], []⟩]⟩,
    ⟨[
      ⟨[.write 2], none, false⟩,
    ], .other [] [⟨4, [(6, .ptr 4 ⟨[], false⟩)], []⟩]⟩,
    ⟨[
      ⟨[.use 3, .drop 3, .write 1], none, false⟩,
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «a_pointer_remade_from_a_join_keeps_the_joins_state».«whole_dropped_arm».start : Nat → Option AState := table «a_pointer_remade_from_a_join_keeps_the_joins_state».«whole_dropped_arm» [
    some ⟨[3, 3, 3, 3, 3, 3], [], [], [false, false, false, false], [], []⟩,
    some ⟨[12, 12, 3, 3, 3, 3], [], [], [false, false, false, false], [], []⟩,
    some ⟨[12, 12, 3, 3, 3, 3], [], [], [false, false, false, false], [], []⟩,
    some ⟨[12, 12, 3, 15, 3, 15], [], [], [false, false, false, false], [], []⟩,
    some ⟨[12, 12, 3, 3, 15, 15], [], [], [false, false, false, false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_pointer_remade_from_a_join_keeps_the_joins_state».«whole_dropped_arm».accepted : Accepted «a_pointer_remade_from_a_join_keeps_the_joins_state».«whole_dropped_arm» :=
  ⟨«a_pointer_remade_from_a_join_keeps_the_joins_state».«whole_dropped_arm».start, by decide +kernel⟩

/-- `a_pointer_remade_from_a_join_keeps_the_joins_state/whole_undropped_check`: refused at `b4`, faulting [.doubleDrop, .danglingView]. -/
def «a_pointer_remade_from_a_join_keeps_the_joins_state».«whole_undropped_check» : Prog where
  slots := 1
  roots := 3
  views := [false, false]
  joins := [4, 6]
  under := fun
    | 0 => [⟨1, [], false⟩]
    | 1 => [⟨2, [], false⟩]
    | 4 => [⟨0, [], false⟩]
    | 6 => [⟨0, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨2, [], false⟩]
    | 2 => [⟨0, [], false⟩]
    | 3 => [⟨0, [], false⟩]
    | _ => []
  base := fun
    | 1 => some (1, ⟨[], false⟩)
    | 2 => some (4, ⟨[], false⟩)
    | 3 => some (6, ⟨[], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := [⟨2, [], false⟩, ⟨0, [], false⟩, ⟨4, [], false⟩, ⟨3, [], false⟩]
  cells := [.pair ⟨2, [], false⟩ none,
    .pair ⟨0, [], false⟩ none,
    .pair ⟨4, [], false⟩ none,
    .pair ⟨3, [], false⟩ none,
    .bind ⟨0, [], false⟩ ⟨4, [], false⟩ 1 none,
    .bind ⟨0, [], false⟩ ⟨3, [], false⟩ 1 none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .drop 1, .write 0], none, false⟩,
      ⟨[.drop 0], none, true⟩,
    ], .other [] [⟨1, [], []⟩, ⟨2, [], []⟩]⟩,
    ⟨[
    ], .other [] [⟨3, [(4, .at ⟨0, [], false⟩)], []⟩]⟩,
    ⟨[
    ], .other [] [⟨3, [(4, .none)], []⟩]⟩,
    ⟨[
    ], .other [] [⟨4, [(6, .ptr 4 ⟨[], false⟩)], []⟩]⟩,
    ⟨[
      ⟨[.drop 3], none, true⟩,
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «a_pointer_remade_from_a_join_keeps_the_joins_state».«whole_undropped_check».start : Nat → Option AState := table «a_pointer_remade_from_a_join_keeps_the_joins_state».«whole_undropped_check» [
    some ⟨[3, 3, 3, 3, 3, 3], [], [], [false, false, false, false], [], []⟩,
    some ⟨[12, 12, 3, 3, 3, 3], [], [], [false, false, false, false], [], []⟩,
    some ⟨[12, 12, 3, 3, 3, 3], [], [], [false, false, false, false], [], []⟩,
    some ⟨[12, 12, 3, 15, 3, 15], [], [], [false, false, false, false], [], []⟩,
    some ⟨[12, 12, 15, 15, 15, 15], [], [], [false, false, false, false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_pointer_remade_from_a_join_keeps_the_joins_state».«whole_undropped_check».refused : refuses «a_pointer_remade_from_a_join_keeps_the_joins_state».«whole_undropped_check» «a_pointer_remade_from_a_join_keeps_the_joins_state».«whole_undropped_check».start 4 = true := by
  decide +kernel

set_option maxRecDepth 100000 in
theorem «a_pointer_remade_from_a_join_keeps_the_joins_state».«whole_undropped_check».rejected : ¬ Accepted «a_pointer_remade_from_a_join_keeps_the_joins_state».«whole_undropped_check» :=
  rejected_of_faults (ks := [.doubleDrop, .danglingView]) (fuel := 40) (by decide +kernel)

/-- `a_pointer_remade_from_a_join_keeps_the_joins_state/field_ok`: accepted. -/
def «a_pointer_remade_from_a_join_keeps_the_joins_state».«field_ok» : Prog where
  slots := 1
  roots := 3
  views := [false, false]
  joins := [4, 6]
  under := fun
    | 0 => [⟨1, [], false⟩]
    | 1 => [⟨2, [], false⟩]
    | 4 => [⟨0, [], false⟩]
    | 6 => [⟨0, [(0, 0, 0)], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨2, [], false⟩]
    | 2 => [⟨0, [(0, 0, 0)], false⟩]
    | 3 => [⟨0, [], false⟩]
    | 4 => [⟨0, [(0, 0, 0)], false⟩]
    | 5 => [⟨0, [(0, 0, 0)], false⟩]
    | _ => []
  base := fun
    | 1 => some (1, ⟨[], false⟩)
    | 3 => some (4, ⟨[], false⟩)
    | 4 => some (4, ⟨[(0, 0, 0)], false⟩)
    | 5 => some (6, ⟨[], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := [⟨2, [], false⟩, ⟨0, [(0, 0, 0)], false⟩, ⟨4, [], false⟩, ⟨3, [], false⟩, ⟨3, [(0, 0, 0)], false⟩]
  cells := [.pair ⟨2, [], false⟩ none,
    .pair ⟨0, [(0, 0, 0)], false⟩ none,
    .pair ⟨4, [], false⟩ none,
    .pair ⟨3, [], false⟩ none,
    .pair ⟨3, [(0, 0, 0)], false⟩ none,
    .bind ⟨0, [(0, 0, 0)], false⟩ ⟨4, [], false⟩ 1 none,
    .bind ⟨0, [(0, 0, 0)], false⟩ ⟨3, [], false⟩ 1 none,
    .bind ⟨0, [(0, 0, 0)], false⟩ ⟨3, [(0, 0, 0)], false⟩ 1 none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .drop 1, .write 0], none, false⟩,
      ⟨[.drop 2], none, true⟩,
    ], .other [] [⟨1, [], []⟩, ⟨2, [], []⟩]⟩,
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.write 0], none, false⟩,
    ], .other [] [⟨3, [(4, .at ⟨0, [], false⟩)], []⟩]⟩,
    ⟨[
    ], .other [] [⟨3, [(4, .none)], []⟩]⟩,
    ⟨[
    ], .other [] [⟨4, [(6, .ptr 4 ⟨[(0, 0, 0)], false⟩)], []⟩]⟩,
    ⟨[
      ⟨[.drop 5], none, true⟩,
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «a_pointer_remade_from_a_join_keeps_the_joins_state».«field_ok».start : Nat → Option AState := table «a_pointer_remade_from_a_join_keeps_the_joins_state».«field_ok» [
    some ⟨[3, 3, 3, 3, 3, 3, 3, 3], [], [], [false, false, false, false, false], [], []⟩,
    some ⟨[12, 12, 3, 3, 3, 3, 3, 3], [], [], [false, false, false, false, false], [], []⟩,
    some ⟨[12, 12, 3, 3, 3, 3, 3, 3], [], [], [false, false, false, false, false], [], []⟩,
    some ⟨[12, 15, 3, 3, 3, 3, 15, 15], [], [], [false, false, false, false, false], [], []⟩,
    some ⟨[12, 15, 3, 3, 3, 15, 15, 15], [], [], [false, false, false, false, false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_pointer_remade_from_a_join_keeps_the_joins_state».«field_ok».accepted : Accepted «a_pointer_remade_from_a_join_keeps_the_joins_state».«field_ok» :=
  ⟨«a_pointer_remade_from_a_join_keeps_the_joins_state».«field_ok».start, by decide +kernel⟩

/-- `a_pointer_remade_from_a_join_keeps_the_joins_state/field_stale`: refused at `b4`, faulting [.doubleDrop, .danglingView]. -/
def «a_pointer_remade_from_a_join_keeps_the_joins_state».«field_stale» : Prog where
  slots := 1
  roots := 3
  views := [false, false]
  joins := [4, 6]
  under := fun
    | 0 => [⟨1, [], false⟩]
    | 1 => [⟨2, [], false⟩]
    | 4 => [⟨0, [], false⟩]
    | 6 => [⟨0, [(0, 0, 0)], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨2, [], false⟩]
    | 2 => [⟨0, [(0, 0, 0)], false⟩]
    | 3 => [⟨0, [], false⟩]
    | 4 => [⟨0, [(0, 0, 0)], false⟩]
    | 5 => [⟨0, [(0, 0, 0)], false⟩]
    | _ => []
  base := fun
    | 1 => some (1, ⟨[], false⟩)
    | 3 => some (4, ⟨[], false⟩)
    | 4 => some (4, ⟨[(0, 0, 0)], false⟩)
    | 5 => some (6, ⟨[], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := [⟨2, [], false⟩, ⟨0, [(0, 0, 0)], false⟩, ⟨4, [], false⟩, ⟨3, [], false⟩, ⟨3, [(0, 0, 0)], false⟩]
  cells := [.pair ⟨2, [], false⟩ none,
    .pair ⟨0, [(0, 0, 0)], false⟩ none,
    .pair ⟨4, [], false⟩ none,
    .pair ⟨3, [], false⟩ none,
    .pair ⟨3, [(0, 0, 0)], false⟩ none,
    .bind ⟨0, [(0, 0, 0)], false⟩ ⟨4, [], false⟩ 1 none,
    .bind ⟨0, [(0, 0, 0)], false⟩ ⟨3, [], false⟩ 1 none,
    .bind ⟨0, [(0, 0, 0)], false⟩ ⟨3, [(0, 0, 0)], false⟩ 1 none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .drop 1, .write 0], none, false⟩,
      ⟨[.drop 2], none, true⟩,
    ], .other [] [⟨1, [], []⟩, ⟨2, [], []⟩]⟩,
    ⟨[
    ], .other [] [⟨3, [(4, .at ⟨0, [], false⟩)], []⟩]⟩,
    ⟨[
    ], .other [] [⟨3, [(4, .none)], []⟩]⟩,
    ⟨[
    ], .other [] [⟨4, [(6, .ptr 4 ⟨[(0, 0, 0)], false⟩)], []⟩]⟩,
    ⟨[
      ⟨[.drop 5], none, true⟩,
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «a_pointer_remade_from_a_join_keeps_the_joins_state».«field_stale».start : Nat → Option AState := table «a_pointer_remade_from_a_join_keeps_the_joins_state».«field_stale» [
    some ⟨[3, 3, 3, 3, 3, 3, 3, 3], [], [], [false, false, false, false, false], [], []⟩,
    some ⟨[12, 12, 3, 3, 3, 3, 3, 3], [], [], [false, false, false, false, false], [], []⟩,
    some ⟨[12, 12, 3, 3, 3, 3, 3, 3], [], [], [false, false, false, false, false], [], []⟩,
    some ⟨[12, 12, 3, 15, 15, 3, 15, 15], [], [], [false, false, false, false, false], [], []⟩,
    some ⟨[12, 12, 15, 15, 15, 15, 15, 15], [], [], [false, false, false, false, false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_pointer_remade_from_a_join_keeps_the_joins_state».«field_stale».refused : refuses «a_pointer_remade_from_a_join_keeps_the_joins_state».«field_stale» «a_pointer_remade_from_a_join_keeps_the_joins_state».«field_stale».start 4 = true := by
  decide +kernel

set_option maxRecDepth 100000 in
theorem «a_pointer_remade_from_a_join_keeps_the_joins_state».«field_stale».rejected : ¬ Accepted «a_pointer_remade_from_a_join_keeps_the_joins_state».«field_stale» :=
  rejected_of_faults (ks := [.doubleDrop, .danglingView]) (fuel := 40) (by decide +kernel)

/-- `a_pointer_remade_from_a_join_keeps_the_joins_state/field_mid_drop`: refused at `b4`, faulting [.doubleDrop, .danglingView]. -/
def «a_pointer_remade_from_a_join_keeps_the_joins_state».«field_mid_drop» : Prog where
  slots := 1
  roots := 3
  views := [false, false]
  joins := [4, 6]
  under := fun
    | 0 => [⟨1, [], false⟩]
    | 1 => [⟨2, [], false⟩]
    | 4 => [⟨0, [], false⟩]
    | 6 => [⟨0, [(0, 0, 0)], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨2, [], false⟩]
    | 2 => [⟨0, [(0, 0, 0)], false⟩]
    | 3 => [⟨0, [], false⟩]
    | 4 => [⟨0, [(0, 0, 0)], false⟩]
    | 5 => [⟨0, [(0, 0, 0)], false⟩]
    | _ => []
  base := fun
    | 1 => some (1, ⟨[], false⟩)
    | 3 => some (4, ⟨[], false⟩)
    | 4 => some (4, ⟨[(0, 0, 0)], false⟩)
    | 5 => some (6, ⟨[], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := [⟨2, [], false⟩, ⟨0, [(0, 0, 0)], false⟩, ⟨3, [(0, 0, 0)], false⟩, ⟨4, [], false⟩, ⟨3, [], false⟩]
  cells := [.pair ⟨2, [], false⟩ none,
    .pair ⟨0, [(0, 0, 0)], false⟩ none,
    .pair ⟨3, [(0, 0, 0)], false⟩ none,
    .pair ⟨4, [], false⟩ none,
    .pair ⟨3, [], false⟩ none,
    .bind ⟨0, [(0, 0, 0)], false⟩ ⟨3, [(0, 0, 0)], false⟩ 1 none,
    .bind ⟨0, [(0, 0, 0)], false⟩ ⟨4, [], false⟩ 1 none,
    .bind ⟨0, [(0, 0, 0)], false⟩ ⟨3, [], false⟩ 1 none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .drop 1, .write 0], none, false⟩,
      ⟨[.drop 2], none, true⟩,
    ], .other [] [⟨1, [], []⟩, ⟨2, [], []⟩]⟩,
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.write 0], none, false⟩,
    ], .other [] [⟨3, [(4, .at ⟨0, [], false⟩)], []⟩]⟩,
    ⟨[
    ], .other [] [⟨3, [(4, .none)], []⟩]⟩,
    ⟨[
      ⟨[.drop 4], none, true⟩,
    ], .other [] [⟨4, [(6, .ptr 4 ⟨[(0, 0, 0)], false⟩)], []⟩]⟩,
    ⟨[
      ⟨[.drop 5], none, true⟩,
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «a_pointer_remade_from_a_join_keeps_the_joins_state».«field_mid_drop».start : Nat → Option AState := table «a_pointer_remade_from_a_join_keeps_the_joins_state».«field_mid_drop» [
    some ⟨[3, 3, 3, 3, 3, 3, 3, 3], [], [], [false, false, false, false, false], [], []⟩,
    some ⟨[12, 12, 3, 3, 3, 3, 3, 3], [], [], [false, false, false, false, false], [], []⟩,
    some ⟨[12, 12, 3, 3, 3, 3, 3, 3], [], [], [false, false, false, false, false], [], []⟩,
    some ⟨[12, 15, 3, 3, 3, 15, 3, 15], [], [], [false, false, false, false, false], [], []⟩,
    some ⟨[12, 15, 12, 15, 3, 15, 15, 15], [], [], [false, false, false, false, false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_pointer_remade_from_a_join_keeps_the_joins_state».«field_mid_drop».refused : refuses «a_pointer_remade_from_a_join_keeps_the_joins_state».«field_mid_drop» «a_pointer_remade_from_a_join_keeps_the_joins_state».«field_mid_drop».start 4 = true := by
  decide +kernel

set_option maxRecDepth 100000 in
theorem «a_pointer_remade_from_a_join_keeps_the_joins_state».«field_mid_drop».rejected : ¬ Accepted «a_pointer_remade_from_a_join_keeps_the_joins_state».«field_mid_drop» :=
  rejected_of_faults (ks := [.doubleDrop, .danglingView]) (fuel := 40) (by decide +kernel)

/-- `a_pointer_remade_from_a_join_keeps_the_joins_state/field_parent_drop`: refused at `b4`, faulting [.doubleDrop, .danglingView]. -/
def «a_pointer_remade_from_a_join_keeps_the_joins_state».«field_parent_drop» : Prog where
  slots := 1
  roots := 3
  views := [false, false]
  joins := [4, 6]
  under := fun
    | 0 => [⟨1, [], false⟩]
    | 1 => [⟨2, [], false⟩]
    | 4 => [⟨0, [], false⟩]
    | 6 => [⟨0, [(0, 0, 0)], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨2, [], false⟩]
    | 2 => [⟨0, [(0, 0, 0)], false⟩]
    | 3 => [⟨0, [], false⟩]
    | 4 => [⟨0, [(0, 0, 0)], false⟩]
    | 5 => [⟨0, [(0, 0, 0)], false⟩]
    | _ => []
  base := fun
    | 1 => some (1, ⟨[], false⟩)
    | 3 => some (4, ⟨[], false⟩)
    | 4 => some (4, ⟨[(0, 0, 0)], false⟩)
    | 5 => some (6, ⟨[], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := [⟨2, [], false⟩, ⟨0, [(0, 0, 0)], false⟩, ⟨0, [], false⟩, ⟨3, [], false⟩, ⟨4, [], false⟩, ⟨3, [(0, 0, 0)], false⟩]
  cells := [.pair ⟨2, [], false⟩ none,
    .pair ⟨0, [(0, 0, 0)], false⟩ none,
    .pair ⟨0, [], false⟩ none,
    .pair ⟨3, [], false⟩ none,
    .pair ⟨4, [], false⟩ none,
    .pair ⟨3, [(0, 0, 0)], false⟩ none,
    .bind ⟨0, [(0, 0, 0)], false⟩ ⟨3, [], false⟩ 1 none,
    .bind ⟨0, [(0, 0, 0)], false⟩ ⟨4, [], false⟩ 1 none,
    .bind ⟨0, [(0, 0, 0)], false⟩ ⟨3, [(0, 0, 0)], false⟩ 1 none,
    .bind ⟨0, [], false⟩ ⟨3, [], false⟩ 2 none,
    .bind ⟨0, [], false⟩ ⟨4, [], false⟩ 2 none,
    .bind ⟨0, [], false⟩ ⟨3, [(0, 0, 0)], false⟩ 2 none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .drop 1, .write 0], none, false⟩,
      ⟨[.drop 2], none, true⟩,
    ], .other [] [⟨1, [], []⟩, ⟨2, [], []⟩]⟩,
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.write 0], none, false⟩,
    ], .other [] [⟨3, [(4, .at ⟨0, [], false⟩)], []⟩]⟩,
    ⟨[
    ], .other [] [⟨3, [(4, .none)], []⟩]⟩,
    ⟨[
      ⟨[.drop 3], none, true⟩,
    ], .other [] [⟨4, [(6, .ptr 4 ⟨[(0, 0, 0)], false⟩)], []⟩]⟩,
    ⟨[
      ⟨[.drop 5], none, true⟩,
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «a_pointer_remade_from_a_join_keeps_the_joins_state».«field_parent_drop».start : Nat → Option AState := table «a_pointer_remade_from_a_join_keeps_the_joins_state».«field_parent_drop» [
    some ⟨[3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3], [], [], [false, false, false, false, false, false], [], []⟩,
    some ⟨[12, 12, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3], [], [], [false, false, false, false, false, false], [], []⟩,
    some ⟨[12, 12, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3], [], [], [false, false, false, false, false, false], [], []⟩,
    some ⟨[12, 15, 3, 3, 3, 3, 15, 3, 15, 15, 3, 15], [], [], [false, false, false, false, false, false], [], []⟩,
    some ⟨[12, 15, 15, 12, 15, 3, 15, 15, 15, 15, 15, 15], [], [], [false, false, false, false, false, false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_pointer_remade_from_a_join_keeps_the_joins_state».«field_parent_drop».refused : refuses «a_pointer_remade_from_a_join_keeps_the_joins_state».«field_parent_drop» «a_pointer_remade_from_a_join_keeps_the_joins_state».«field_parent_drop».start 4 = true := by
  decide +kernel

set_option maxRecDepth 100000 in
theorem «a_pointer_remade_from_a_join_keeps_the_joins_state».«field_parent_drop».rejected : ¬ Accepted «a_pointer_remade_from_a_join_keeps_the_joins_state».«field_parent_drop» :=
  rejected_of_faults (ks := [.doubleDrop, .danglingView]) (fuel := 40) (by decide +kernel)

/-- `ownership_drops_a_field_handed_on_through_a_second_join_alone/sibling`: accepted. -/
def «ownership_drops_a_field_handed_on_through_a_second_join_alone».«sibling» : Prog where
  slots := 1
  roots := 3
  views := [false, false]
  joins := [5, 7]
  under := fun
    | 0 => [⟨1, [], false⟩]
    | 1 => [⟨2, [], false⟩]
    | 5 => [⟨0, [], false⟩]
    | 7 => [⟨0, [(0, 1, 0)], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨1, [], false⟩]
    | 2 => [⟨0, [], false⟩]
    | 3 => [⟨0, [(0, 0, 0)], false⟩]
    | 4 => [⟨0, [(0, 1, 0)], false⟩]
    | 5 => [⟨0, [(0, 1, 0)], false⟩]
    | 6 => [⟨0, [(0, 1, 0)], false⟩]
    | _ => []
  base := fun
    | 1 => some (0, ⟨[], false⟩)
    | 2 => some (5, ⟨[], false⟩)
    | 3 => some (5, ⟨[(0, 0, 0)], false⟩)
    | 4 => some (5, ⟨[(0, 1, 0)], false⟩)
    | 5 => some (7, ⟨[], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := [⟨1, [], false⟩, ⟨0, [(0, 1, 0)], false⟩, ⟨4, [], false⟩, ⟨0, [(0, 0, 0)], false⟩, ⟨3, [(0, 0, 0)], false⟩, ⟨3, [], false⟩, ⟨3, [(0, 1, 0)], false⟩]
  cells := [.pair ⟨1, [], false⟩ none,
    .pair ⟨0, [(0, 1, 0)], false⟩ none,
    .pair ⟨4, [], false⟩ none,
    .pair ⟨0, [(0, 0, 0)], false⟩ none,
    .pair ⟨3, [(0, 0, 0)], false⟩ none,
    .pair ⟨3, [], false⟩ none,
    .pair ⟨3, [(0, 1, 0)], false⟩ none,
    .bind ⟨0, [(0, 1, 0)], false⟩ ⟨4, [], false⟩ 1 none,
    .bind ⟨0, [(0, 1, 0)], false⟩ ⟨3, [], false⟩ 1 none,
    .bind ⟨0, [(0, 1, 0)], false⟩ ⟨3, [(0, 1, 0)], false⟩ 1 none,
    .bind ⟨0, [(0, 0, 0)], false⟩ ⟨3, [(0, 0, 0)], false⟩ 3 none,
    .bind ⟨0, [(0, 0, 0)], false⟩ ⟨3, [], false⟩ 3 none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .drop 1, .write 0], none, false⟩,
    ], .other [] [⟨1, [], []⟩, ⟨2, [], []⟩]⟩,
    ⟨[
    ], .other [] [⟨3, [(5, .at ⟨0, [], false⟩)], []⟩]⟩,
    ⟨[
    ], .other [] [⟨3, [(5, .none)], []⟩]⟩,
    ⟨[
    ], .other [] [⟨4, [(7, .ptr 5 ⟨[(0, 1, 0)], false⟩)], []⟩]⟩,
    ⟨[
      ⟨[.drop 5], none, true⟩,
      ⟨[.drop 3], none, true⟩,
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «ownership_drops_a_field_handed_on_through_a_second_join_alone».«sibling».start : Nat → Option AState := table «ownership_drops_a_field_handed_on_through_a_second_join_alone».«sibling» [
    some ⟨[3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3], [], [], [false, false, false, false, false, false, false], [], []⟩,
    some ⟨[12, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3], [], [], [false, false, false, false, false, false, false], [], []⟩,
    some ⟨[12, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3], [], [], [false, false, false, false, false, false, false], [], []⟩,
    some ⟨[12, 3, 3, 3, 3, 3, 3, 3, 15, 15, 15, 15], [], [], [false, false, false, false, false, false, false], [], []⟩,
    some ⟨[12, 3, 3, 3, 3, 3, 3, 15, 15, 15, 15, 15], [], [], [false, false, false, false, false, false, false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «ownership_drops_a_field_handed_on_through_a_second_join_alone».«sibling».accepted : Accepted «ownership_drops_a_field_handed_on_through_a_second_join_alone».«sibling» :=
  ⟨«ownership_drops_a_field_handed_on_through_a_second_join_alone».«sibling».start, by decide +kernel⟩

/-- `ownership_drops_a_field_handed_on_through_a_second_join_alone/whole`: refused at `b4`, faulting [.doubleDrop, .danglingView]. -/
def «ownership_drops_a_field_handed_on_through_a_second_join_alone».«whole» : Prog where
  slots := 1
  roots := 3
  views := [false, false]
  joins := [5, 7]
  under := fun
    | 0 => [⟨1, [], false⟩]
    | 1 => [⟨2, [], false⟩]
    | 5 => [⟨0, [], false⟩]
    | 7 => [⟨0, [(0, 1, 0)], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨1, [], false⟩]
    | 2 => [⟨0, [], false⟩]
    | 3 => [⟨0, [(0, 0, 0)], false⟩]
    | 4 => [⟨0, [(0, 1, 0)], false⟩]
    | 5 => [⟨0, [(0, 1, 0)], false⟩]
    | 6 => [⟨0, [(0, 1, 0)], false⟩]
    | _ => []
  base := fun
    | 1 => some (0, ⟨[], false⟩)
    | 2 => some (5, ⟨[], false⟩)
    | 3 => some (5, ⟨[(0, 0, 0)], false⟩)
    | 4 => some (5, ⟨[(0, 1, 0)], false⟩)
    | 5 => some (7, ⟨[], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := [⟨1, [], false⟩, ⟨0, [(0, 1, 0)], false⟩, ⟨4, [], false⟩, ⟨0, [], false⟩, ⟨3, [], false⟩, ⟨3, [(0, 0, 0)], false⟩, ⟨3, [(0, 1, 0)], false⟩]
  cells := [.pair ⟨1, [], false⟩ none,
    .pair ⟨0, [(0, 1, 0)], false⟩ none,
    .pair ⟨4, [], false⟩ none,
    .pair ⟨0, [], false⟩ none,
    .pair ⟨3, [], false⟩ none,
    .pair ⟨3, [(0, 0, 0)], false⟩ none,
    .pair ⟨3, [(0, 1, 0)], false⟩ none,
    .bind ⟨0, [(0, 1, 0)], false⟩ ⟨4, [], false⟩ 1 none,
    .bind ⟨0, [(0, 1, 0)], false⟩ ⟨3, [], false⟩ 1 none,
    .bind ⟨0, [(0, 1, 0)], false⟩ ⟨3, [(0, 1, 0)], false⟩ 1 none,
    .bind ⟨0, [], false⟩ ⟨4, [], false⟩ 3 none,
    .bind ⟨0, [], false⟩ ⟨3, [], false⟩ 3 none,
    .bind ⟨0, [], false⟩ ⟨3, [(0, 0, 0)], false⟩ 3 none,
    .bind ⟨0, [], false⟩ ⟨3, [(0, 1, 0)], false⟩ 3 none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .drop 1, .write 0], none, false⟩,
    ], .other [] [⟨1, [], []⟩, ⟨2, [], []⟩]⟩,
    ⟨[
    ], .other [] [⟨3, [(5, .at ⟨0, [], false⟩)], []⟩]⟩,
    ⟨[
    ], .other [] [⟨3, [(5, .none)], []⟩]⟩,
    ⟨[
    ], .other [] [⟨4, [(7, .ptr 5 ⟨[(0, 1, 0)], false⟩)], []⟩]⟩,
    ⟨[
      ⟨[.drop 5], none, true⟩,
      ⟨[.drop 2], none, true⟩,
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «ownership_drops_a_field_handed_on_through_a_second_join_alone».«whole».start : Nat → Option AState := table «ownership_drops_a_field_handed_on_through_a_second_join_alone».«whole» [
    some ⟨[3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3], [], [], [false, false, false, false, false, false, false], [], []⟩,
    some ⟨[12, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3], [], [], [false, false, false, false, false, false, false], [], []⟩,
    some ⟨[12, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3], [], [], [false, false, false, false, false, false, false], [], []⟩,
    some ⟨[12, 3, 3, 3, 3, 3, 3, 3, 15, 15, 3, 15, 15, 15], [], [], [false, false, false, false, false, false, false], [], []⟩,
    some ⟨[12, 3, 3, 3, 3, 3, 3, 15, 15, 15, 15, 15, 15, 15], [], [], [false, false, false, false, false, false, false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «ownership_drops_a_field_handed_on_through_a_second_join_alone».«whole».refused : refuses «ownership_drops_a_field_handed_on_through_a_second_join_alone».«whole» «ownership_drops_a_field_handed_on_through_a_second_join_alone».«whole».start 4 = true := by
  decide +kernel

set_option maxRecDepth 100000 in
theorem «ownership_drops_a_field_handed_on_through_a_second_join_alone».«whole».rejected : ¬ Accepted «ownership_drops_a_field_handed_on_through_a_second_join_alone».«whole» :=
  rejected_of_faults (ks := [.doubleDrop, .danglingView]) (fuel := 40) (by decide +kernel)

/-- `ownership_drops_a_field_handed_on_through_a_second_join_alone/field`: refused at `b4`, faulting [.doubleDrop, .danglingView]. -/
def «ownership_drops_a_field_handed_on_through_a_second_join_alone».«field» : Prog where
  slots := 1
  roots := 3
  views := [false, false]
  joins := [5, 7]
  under := fun
    | 0 => [⟨1, [], false⟩]
    | 1 => [⟨2, [], false⟩]
    | 5 => [⟨0, [], false⟩]
    | 7 => [⟨0, [(0, 1, 0)], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨1, [], false⟩]
    | 2 => [⟨0, [], false⟩]
    | 3 => [⟨0, [(0, 0, 0)], false⟩]
    | 4 => [⟨0, [(0, 1, 0)], false⟩]
    | 5 => [⟨0, [(0, 1, 0)], false⟩]
    | 6 => [⟨0, [(0, 1, 0)], false⟩]
    | _ => []
  base := fun
    | 1 => some (0, ⟨[], false⟩)
    | 2 => some (5, ⟨[], false⟩)
    | 3 => some (5, ⟨[(0, 0, 0)], false⟩)
    | 4 => some (5, ⟨[(0, 1, 0)], false⟩)
    | 5 => some (7, ⟨[], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := [⟨1, [], false⟩, ⟨0, [(0, 1, 0)], false⟩, ⟨4, [], false⟩, ⟨3, [(0, 1, 0)], false⟩, ⟨3, [], false⟩]
  cells := [.pair ⟨1, [], false⟩ none,
    .pair ⟨0, [(0, 1, 0)], false⟩ none,
    .pair ⟨4, [], false⟩ none,
    .pair ⟨3, [(0, 1, 0)], false⟩ none,
    .pair ⟨3, [], false⟩ none,
    .bind ⟨0, [(0, 1, 0)], false⟩ ⟨4, [], false⟩ 1 none,
    .bind ⟨0, [(0, 1, 0)], false⟩ ⟨3, [(0, 1, 0)], false⟩ 1 none,
    .bind ⟨0, [(0, 1, 0)], false⟩ ⟨3, [], false⟩ 1 none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .drop 1, .write 0], none, false⟩,
    ], .other [] [⟨1, [], []⟩, ⟨2, [], []⟩]⟩,
    ⟨[
    ], .other [] [⟨3, [(5, .at ⟨0, [], false⟩)], []⟩]⟩,
    ⟨[
    ], .other [] [⟨3, [(5, .none)], []⟩]⟩,
    ⟨[
    ], .other [] [⟨4, [(7, .ptr 5 ⟨[(0, 1, 0)], false⟩)], []⟩]⟩,
    ⟨[
      ⟨[.drop 5], none, true⟩,
      ⟨[.drop 4], none, true⟩,
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «ownership_drops_a_field_handed_on_through_a_second_join_alone».«field».start : Nat → Option AState := table «ownership_drops_a_field_handed_on_through_a_second_join_alone».«field» [
    some ⟨[3, 3, 3, 3, 3, 3, 3, 3], [], [], [false, false, false, false, false], [], []⟩,
    some ⟨[12, 3, 3, 3, 3, 3, 3, 3], [], [], [false, false, false, false, false], [], []⟩,
    some ⟨[12, 3, 3, 3, 3, 3, 3, 3], [], [], [false, false, false, false, false], [], []⟩,
    some ⟨[12, 3, 3, 3, 3, 3, 15, 15], [], [], [false, false, false, false, false], [], []⟩,
    some ⟨[12, 3, 3, 3, 3, 15, 15, 15], [], [], [false, false, false, false, false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «ownership_drops_a_field_handed_on_through_a_second_join_alone».«field».refused : refuses «ownership_drops_a_field_handed_on_through_a_second_join_alone».«field» «ownership_drops_a_field_handed_on_through_a_second_join_alone».«field».start 4 = true := by
  decide +kernel

set_option maxRecDepth 100000 in
theorem «ownership_drops_a_field_handed_on_through_a_second_join_alone».«field».rejected : ¬ Accepted «ownership_drops_a_field_handed_on_through_a_second_join_alone».«field» :=
  rejected_of_faults (ks := [.doubleDrop, .danglingView]) (fuel := 40) (by decide +kernel)

/-- `ownership_drops_a_field_handed_on_through_a_second_join_alone/beside`: refused at `b4`, faulting [.doubleDrop, .danglingView]. -/
def «ownership_drops_a_field_handed_on_through_a_second_join_alone».«beside» : Prog where
  slots := 1
  roots := 3
  views := [false, false]
  joins := [5]
  under := fun
    | 0 => [⟨1, [], false⟩]
    | 1 => [⟨2, [], false⟩]
    | 5 => [⟨0, [], false⟩]
    | 7 => [⟨0, [(0, 0, 0)], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨1, [], false⟩]
    | 2 => [⟨0, [], false⟩]
    | 3 => [⟨0, [(0, 0, 0)], false⟩]
    | 4 => [⟨0, [(0, 0, 0)], false⟩]
    | 5 => [⟨0, [(0, 0, 0)], false⟩]
    | 6 => [⟨0, [(0, 1, 0)], false⟩]
    | _ => []
  base := fun
    | 1 => some (0, ⟨[], false⟩)
    | 2 => some (5, ⟨[], false⟩)
    | 3 => some (5, ⟨[(0, 0, 0)], false⟩)
    | 5 => some (7, ⟨[], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := [⟨1, [], false⟩, ⟨0, [(0, 1, 0)], false⟩, ⟨0, [], false⟩, ⟨3, [], false⟩, ⟨3, [(0, 0, 0)], false⟩]
  cells := [.pair ⟨1, [], false⟩ none,
    .pair ⟨0, [(0, 1, 0)], false⟩ none,
    .pair ⟨0, [], false⟩ none,
    .pair ⟨3, [], false⟩ none,
    .pair ⟨3, [(0, 0, 0)], false⟩ none,
    .bind ⟨0, [(0, 1, 0)], false⟩ ⟨3, [], false⟩ 1 none,
    .bind ⟨0, [], false⟩ ⟨3, [], false⟩ 2 none,
    .bind ⟨0, [], false⟩ ⟨3, [(0, 0, 0)], false⟩ 2 none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .drop 1, .write 0], none, false⟩,
    ], .other [] [⟨1, [], []⟩, ⟨2, [], []⟩]⟩,
    ⟨[
    ], .other [] [⟨3, [(5, .at ⟨0, [], false⟩)], []⟩]⟩,
    ⟨[
    ], .other [] [⟨3, [(5, .none)], []⟩]⟩,
    ⟨[
      ⟨[.drop 6], none, true⟩,
    ], .other [] [⟨4, [(7, .at ⟨0, [(0, 0, 0)], false⟩)], []⟩]⟩,
    ⟨[
      ⟨[.drop 2], none, true⟩,
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «ownership_drops_a_field_handed_on_through_a_second_join_alone».«beside».start : Nat → Option AState := table «ownership_drops_a_field_handed_on_through_a_second_join_alone».«beside» [
    some ⟨[3, 3, 3, 3, 3, 3, 3, 3], [], [], [false, false, false, false, false], [], []⟩,
    some ⟨[12, 3, 3, 3, 3, 3, 3, 3], [], [], [false, false, false, false, false], [], []⟩,
    some ⟨[12, 3, 3, 3, 3, 3, 3, 3], [], [], [false, false, false, false, false], [], []⟩,
    some ⟨[12, 3, 3, 3, 3, 15, 15, 15], [], [], [false, false, false, false, false], [], []⟩,
    some ⟨[12, 12, 3, 15, 3, 15, 15, 15], [], [], [false, false, false, false, false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «ownership_drops_a_field_handed_on_through_a_second_join_alone».«beside».refused : refuses «ownership_drops_a_field_handed_on_through_a_second_join_alone».«beside» «ownership_drops_a_field_handed_on_through_a_second_join_alone».«beside».start 4 = true := by
  decide +kernel

set_option maxRecDepth 100000 in
theorem «ownership_drops_a_field_handed_on_through_a_second_join_alone».«beside».rejected : ¬ Accepted «ownership_drops_a_field_handed_on_through_a_second_join_alone».«beside» :=
  rejected_of_faults (ks := [.doubleDrop, .danglingView]) (fuel := 40) (by decide +kernel)

/-- `ownership_drops_a_field_handed_on_through_a_second_join_alone/either`: refused at `b3`, faulting [.doubleDrop, .danglingView]. -/
def «ownership_drops_a_field_handed_on_through_a_second_join_alone».«either» : Prog where
  slots := 1
  roots := 4
  views := [false, false, false]
  joins := [5]
  under := fun
    | 0 => [⟨1, [], false⟩]
    | 1 => [⟨2, [], false⟩]
    | 2 => [⟨3, [], false⟩]
    | 5 => [⟨0, [(0, 0, 0)], false⟩, ⟨0, [(0, 1, 0)], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨1, [], false⟩]
    | 2 => [⟨0, [(0, 0, 0)], false⟩]
    | 3 => [⟨0, [(0, 0, 0), (0, 1, 0)], false⟩]
    | 4 => [⟨0, [(0, 0, 0)], false⟩, ⟨0, [(0, 1, 0)], false⟩]
    | 5 => [⟨0, [(0, 0, 0), (0, 1, 0)], false⟩, ⟨0, [(0, 1, 0), (0, 1, 0)], false⟩]
    | 6 => [⟨3, [], false⟩]
    | 7 => [⟨0, [(0, 1, 0)], false⟩]
    | _ => []
  base := fun
    | 1 => some (0, ⟨[], false⟩)
    | 4 => some (5, ⟨[], false⟩)
    | 5 => some (5, ⟨[(0, 1, 0)], false⟩)
    | 6 => some (2, ⟨[], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := [⟨1, [], false⟩, ⟨0, [(0, 0, 0), (0, 1, 0)], false⟩, ⟨3, [], false⟩, ⟨0, [(0, 0, 0)], false⟩, ⟨4, [], false⟩, ⟨4, [(0, 1, 0)], false⟩]
  cells := [.pair ⟨1, [], false⟩ none,
    .pair ⟨0, [(0, 0, 0), (0, 1, 0)], false⟩ none,
    .pair ⟨3, [], false⟩ none,
    .pair ⟨0, [(0, 0, 0)], false⟩ none,
    .pair ⟨4, [], false⟩ none,
    .pair ⟨4, [(0, 1, 0)], false⟩ none,
    .bind ⟨0, [(0, 0, 0), (0, 1, 0)], false⟩ ⟨4, [], false⟩ 1 none,
    .bind ⟨0, [(0, 0, 0), (0, 1, 0)], false⟩ ⟨4, [(0, 1, 0)], false⟩ 1 none,
    .bind ⟨0, [(0, 0, 0)], false⟩ ⟨4, [], false⟩ 3 none,
    .bind ⟨0, [(0, 0, 0)], false⟩ ⟨4, [(0, 1, 0)], false⟩ 3 none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .drop 1, .write 0], none, false⟩,
    ], .other [] [⟨1, [], []⟩, ⟨2, [], []⟩]⟩,
    ⟨[
    ], .other [] [⟨3, [(5, .at ⟨0, [(0, 0, 0)], false⟩)], []⟩]⟩,
    ⟨[
    ], .other [] [⟨3, [(5, .at ⟨0, [(0, 1, 0)], false⟩)], []⟩]⟩,
    ⟨[
      ⟨[.drop 3], none, true⟩,
      ⟨[.use 6, .drop 6, .write 5], none, false⟩,
      ⟨[.drop 2], none, true⟩,
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «ownership_drops_a_field_handed_on_through_a_second_join_alone».«either».start : Nat → Option AState := table «ownership_drops_a_field_handed_on_through_a_second_join_alone».«either» [
    some ⟨[3, 3, 3, 3, 3, 3, 3, 3, 3, 3], [], [], [false, false, false, false, false, false], [], []⟩,
    some ⟨[12, 3, 3, 3, 3, 3, 3, 3, 3, 3], [], [], [false, false, false, false, false, false], [], []⟩,
    some ⟨[12, 3, 3, 3, 3, 3, 3, 3, 3, 3], [], [], [false, false, false, false, false, false], [], []⟩,
    some ⟨[12, 3, 3, 3, 3, 3, 15, 15, 15, 15], [], [], [false, false, false, false, false, false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «ownership_drops_a_field_handed_on_through_a_second_join_alone».«either».refused : refuses «ownership_drops_a_field_handed_on_through_a_second_join_alone».«either» «ownership_drops_a_field_handed_on_through_a_second_join_alone».«either».start 3 = true := by
  decide +kernel

set_option maxRecDepth 100000 in
theorem «ownership_drops_a_field_handed_on_through_a_second_join_alone».«either».rejected : ¬ Accepted «ownership_drops_a_field_handed_on_through_a_second_join_alone».«either» :=
  rejected_of_faults (ks := [.doubleDrop, .danglingView]) (fuel := 40) (by decide +kernel)

/-- `a_borrow_of_a_dropped_box_is_stale/live_box`: accepted. -/
def «a_borrow_of_a_dropped_box_is_stale».«live_box» : Prog where
  slots := 0
  roots := 1
  views := [false]
  joins := []
  under := fun
    | 0 => [⟨0, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨0, [(0, 0, 0)], false⟩]
    | _ => []
  base := fun
    | 0 => some (0, ⟨[], false⟩)
    | 1 => some (0, ⟨[(0, 0, 0)], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := [⟨0, [], false⟩]
  cells := [.pair ⟨0, [], false⟩ none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.use 1], none, false⟩,
      ⟨[.use 2], none, false⟩,
      ⟨[.drop 0], none, true⟩,
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «a_borrow_of_a_dropped_box_is_stale».«live_box».start : Nat → Option AState := table «a_borrow_of_a_dropped_box_is_stale».«live_box» [
    some ⟨[3], [], [], [false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_borrow_of_a_dropped_box_is_stale».«live_box».accepted : Accepted «a_borrow_of_a_dropped_box_is_stale».«live_box» :=
  ⟨«a_borrow_of_a_dropped_box_is_stale».«live_box».start, by decide +kernel⟩

/-- `a_pointer_into_a_grown_carrier_is_stale/not_grown`: accepted. -/
def «a_pointer_into_a_grown_carrier_is_stale».«not_grown» : Prog where
  slots := 0
  roots := 3
  views := [false, false, false]
  joins := []
  under := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨1, [], false⟩]
    | 2 => [⟨2, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [(0, 0, 0), (2, 1, 0)], false⟩]
    | 5 => [⟨0, [(0, 0, 0)], false⟩]
    | 2 => [⟨0, [], false⟩]
    | _ => []
  base := fun
    | 0 => some (0, ⟨[(0, 0, 0), (2, 1, 0)], false⟩)
    | 5 => some (0, ⟨[(0, 0, 0)], false⟩)
    | 2 => some (0, ⟨[], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := []
  cells := []
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.use 0], none, false⟩,
    ], .other [] [⟨1, [], []⟩, ⟨2, [], []⟩]⟩,
    ⟨[
      ⟨[.write 3], none, false⟩,
      ⟨[.use 2, .invalidate 2], none, false⟩,
    ], .other [] []⟩,
    ⟨[
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «a_pointer_into_a_grown_carrier_is_stale».«not_grown».start : Nat → Option AState := table «a_pointer_into_a_grown_carrier_is_stale».«not_grown» [
    some ⟨[], [], [], [], [], []⟩,
    some ⟨[], [], [], [], [], []⟩,
    some ⟨[], [], [], [], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_pointer_into_a_grown_carrier_is_stale».«not_grown».accepted : Accepted «a_pointer_into_a_grown_carrier_is_stale».«not_grown» :=
  ⟨«a_pointer_into_a_grown_carrier_is_stale».«not_grown».start, by decide +kernel⟩

/-- `a_non_taking_word_holds_its_region_token/live_token`: accepted. -/
def «a_non_taking_word_holds_its_region_token».«live_token» : Prog where
  slots := 1
  roots := 1
  views := []
  joins := []
  under := fun _ => []
  names := fun
    | 0 => [⟨0, [(0, 0, 0)], false⟩]
    | _ => []
  base := fun _ => none
  sole := fun p => [⟨0, [], false⟩].contains p
  tracked := []
  cells := []
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.define 0], none, false⟩,
      ⟨[.write 0], none, false⟩,
      ⟨[.use 0], none, false⟩,
      ⟨[.consume 0], none, false⟩,
      ⟨[.dead 0], none, false⟩,
    ], .other [] []⟩,
  ]
  owned := [0]
  nulls := []

/-- `solve`'s block start states. -/
def «a_non_taking_word_holds_its_region_token».«live_token».start : Nat → Option AState := table «a_non_taking_word_holds_its_region_token».«live_token» [
    some ⟨[], [], [], [], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_non_taking_word_holds_its_region_token».«live_token».accepted : Accepted «a_non_taking_word_holds_its_region_token».«live_token» :=
  ⟨«a_non_taking_word_holds_its_region_token».«live_token».start, by decide +kernel⟩

/-- `a_word_holding_a_pointer_to_a_dead_slot_is_stale/live_slot`: accepted. -/
def «a_word_holding_a_pointer_to_a_dead_slot_is_stale».«live_slot» : Prog where
  slots := 2
  roots := 3
  views := [false]
  joins := []
  under := fun
    | 0 => [⟨2, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨1, [(0, 0, 0)], false⟩]
    | _ => []
  base := fun _ => none
  sole := fun p => [⟨1, [], false⟩].contains p
  tracked := []
  cells := []
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.begin 1], none, false⟩,
      ⟨[.write 0], none, false⟩,
      ⟨[.point 0 (.slot 0)], none, false⟩,
      ⟨[.live 0, .write 1], none, false⟩,
      ⟨[.use 1], none, false⟩,
      ⟨[.use 2], none, false⟩,
      ⟨[.dead 0], none, false⟩,
      ⟨[.dead 1], none, false⟩,
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []
  refs := [[.slot 0]]

/-- `solve`'s block start states. -/
def «a_word_holding_a_pointer_to_a_dead_slot_is_stale».«live_slot».start : Nat → Option AState := table «a_word_holding_a_pointer_to_a_dead_slot_is_stale».«live_slot» [
    some ⟨[], [], [], [], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_word_holding_a_pointer_to_a_dead_slot_is_stale».«live_slot».accepted : Accepted «a_word_holding_a_pointer_to_a_dead_slot_is_stale».«live_slot» :=
  ⟨«a_word_holding_a_pointer_to_a_dead_slot_is_stale».«live_slot».start, by decide +kernel⟩

/-- `a_word_holding_a_pointer_to_a_dead_slot_is_stale/rewritten_word`: accepted. -/
def «a_word_holding_a_pointer_to_a_dead_slot_is_stale».«rewritten_word» : Prog where
  slots := 3
  roots := 4
  views := [false]
  joins := []
  under := fun
    | 0 => [⟨3, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨1, [(0, 0, 0)], false⟩]
    | 3 => [⟨2, [], false⟩]
    | 4 => [⟨1, [(0, 0, 0)], false⟩]
    | _ => []
  base := fun _ => none
  sole := fun p => [⟨1, [], false⟩].contains p
  tracked := []
  cells := []
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.begin 1], none, false⟩,
      ⟨[.begin 2], none, false⟩,
      ⟨[.write 0], none, false⟩,
      ⟨[.point 0 (.slot 0)], none, false⟩,
      ⟨[.live 0, .write 1], none, false⟩,
      ⟨[.write 3], none, false⟩,
      ⟨[.write 4], none, false⟩,
      ⟨[.dead 0], none, false⟩,
      ⟨[.use 1], none, false⟩,
      ⟨[.use 2], none, false⟩,
      ⟨[.dead 1], none, false⟩,
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []
  refs := [[.slot 0]]

/-- `solve`'s block start states. -/
def «a_word_holding_a_pointer_to_a_dead_slot_is_stale».«rewritten_word».start : Nat → Option AState := table «a_word_holding_a_pointer_to_a_dead_slot_is_stale».«rewritten_word» [
    some ⟨[], [], [], [], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_word_holding_a_pointer_to_a_dead_slot_is_stale».«rewritten_word».accepted : Accepted «a_word_holding_a_pointer_to_a_dead_slot_is_stale».«rewritten_word» :=
  ⟨«a_word_holding_a_pointer_to_a_dead_slot_is_stale».«rewritten_word».start, by decide +kernel⟩

/-- `a_word_holding_a_pointer_to_a_dead_slot_is_stale/dead_pointer`: refused at `b0`, faulting [.staleBorrow]. -/
def «a_word_holding_a_pointer_to_a_dead_slot_is_stale».«dead_pointer» : Prog where
  slots := 1
  roots := 2
  views := [false]
  joins := []
  under := fun
    | 0 => [⟨1, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨0, [], false⟩]
    | _ => []
  base := fun _ => none
  sole := fun _ => false
  tracked := []
  cells := []
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.write 0], none, false⟩,
      ⟨[.point 0 (.slot 0)], none, false⟩,
      ⟨[.dead 0], none, false⟩,
      ⟨[.live 0, .use 1], none, false⟩,
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []
  refs := [[.slot 0]]

/-- `solve`'s block start states. -/
def «a_word_holding_a_pointer_to_a_dead_slot_is_stale».«dead_pointer».start : Nat → Option AState := table «a_word_holding_a_pointer_to_a_dead_slot_is_stale».«dead_pointer» [
    some ⟨[], [], [], [], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_word_holding_a_pointer_to_a_dead_slot_is_stale».«dead_pointer».refused : refuses «a_word_holding_a_pointer_to_a_dead_slot_is_stale».«dead_pointer» «a_word_holding_a_pointer_to_a_dead_slot_is_stale».«dead_pointer».start 0 = true := by
  decide +kernel

set_option maxRecDepth 100000 in
theorem «a_word_holding_a_pointer_to_a_dead_slot_is_stale».«dead_pointer».rejected : ¬ Accepted «a_word_holding_a_pointer_to_a_dead_slot_is_stale».«dead_pointer» :=
  rejected_of_faults (ks := [.staleBorrow]) (fuel := 40) (by decide +kernel)

/-- `a_word_holding_a_pointer_to_a_dead_slot_is_stale/live_pointer`: accepted. -/
def «a_word_holding_a_pointer_to_a_dead_slot_is_stale».«live_pointer» : Prog where
  slots := 1
  roots := 2
  views := [false]
  joins := []
  under := fun
    | 0 => [⟨1, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨0, [], false⟩]
    | _ => []
  base := fun _ => none
  sole := fun _ => false
  tracked := []
  cells := []
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.write 0], none, false⟩,
      ⟨[.point 0 (.slot 0)], none, false⟩,
      ⟨[.live 0, .use 1], none, false⟩,
      ⟨[.dead 0], none, false⟩,
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []
  refs := [[.slot 0]]

/-- `solve`'s block start states. -/
def «a_word_holding_a_pointer_to_a_dead_slot_is_stale».«live_pointer».start : Nat → Option AState := table «a_word_holding_a_pointer_to_a_dead_slot_is_stale».«live_pointer» [
    some ⟨[], [], [], [], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_word_holding_a_pointer_to_a_dead_slot_is_stale».«live_pointer».accepted : Accepted «a_word_holding_a_pointer_to_a_dead_slot_is_stale».«live_pointer» :=
  ⟨«a_word_holding_a_pointer_to_a_dead_slot_is_stale».«live_pointer».start, by decide +kernel⟩

/-- `a_pointer_to_an_overwritten_case_field_is_stale/same_case`: accepted. -/
def «a_pointer_to_an_overwritten_case_field_is_stale».«same_case» : Prog where
  slots := 1
  roots := 2
  views := [false]
  joins := []
  under := fun
    | 0 => [⟨1, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨0, [(1, 1, 0)], false⟩]
    | 2 => [⟨0, [(1, 1, 0)], false⟩]
    | _ => []
  base := fun _ => none
  sole := fun _ => false
  tracked := []
  cells := []
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.write 0], none, false⟩,
      ⟨[.write 1], none, false⟩,
      ⟨[.use 2], none, false⟩,
      ⟨[.write 0], none, false⟩,
      ⟨[.dead 0], none, false⟩,
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «a_pointer_to_an_overwritten_case_field_is_stale».«same_case».start : Nat → Option AState := table «a_pointer_to_an_overwritten_case_field_is_stale».«same_case» [
    some ⟨[], [], [], [], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_pointer_to_an_overwritten_case_field_is_stale».«same_case».accepted : Accepted «a_pointer_to_an_overwritten_case_field_is_stale».«same_case» :=
  ⟨«a_pointer_to_an_overwritten_case_field_is_stale».«same_case».start, by decide +kernel⟩

/-- `a_pointer_to_an_overwritten_case_field_is_stale/case_again`: accepted. -/
def «a_pointer_to_an_overwritten_case_field_is_stale».«case_again» : Prog where
  slots := 1
  roots := 2
  views := [false]
  joins := []
  under := fun
    | 0 => [⟨1, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨0, [(1, 1, 0)], false⟩]
    | 2 => [⟨0, [(1, 1, 0)], false⟩]
    | _ => []
  base := fun _ => none
  sole := fun _ => false
  tracked := []
  cells := []
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.write 0], none, false⟩,
      ⟨[.write 1], none, false⟩,
      ⟨[.write 0], none, false⟩,
      ⟨[.use 2], none, false⟩,
      ⟨[.write 0], none, false⟩,
      ⟨[.dead 0], none, false⟩,
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «a_pointer_to_an_overwritten_case_field_is_stale».«case_again».start : Nat → Option AState := table «a_pointer_to_an_overwritten_case_field_is_stale».«case_again» [
    some ⟨[], [], [], [], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_pointer_to_an_overwritten_case_field_is_stale».«case_again».accepted : Accepted «a_pointer_to_an_overwritten_case_field_is_stale».«case_again» :=
  ⟨«a_pointer_to_an_overwritten_case_field_is_stale».«case_again».start, by decide +kernel⟩

/-- `a_pointer_to_an_overwritten_case_field_is_stale/boxed_same_case`: accepted. -/
def «a_pointer_to_an_overwritten_case_field_is_stale».«boxed_same_case» : Prog where
  slots := 0
  roots := 2
  views := [false, false]
  joins := []
  under := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨1, [], false⟩]
    | _ => []
  names := fun
    | 3 => [⟨0, [(0, 0, 0)], false⟩]
    | _ => []
  base := fun
    | 3 => some (0, ⟨[(0, 0, 0)], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := []
  cells := []
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.use 0, .use 3], none, false⟩,
    ], .other [] [⟨1, [], []⟩, ⟨2, [], []⟩]⟩,
    ⟨[
      ⟨[.use 2], none, false⟩,
      ⟨[.write 0], none, false⟩,
      ⟨[.write 1], none, false⟩,
      ⟨[.write 0], none, false⟩,
    ], .other [] []⟩,
    ⟨[
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «a_pointer_to_an_overwritten_case_field_is_stale».«boxed_same_case».start : Nat → Option AState := table «a_pointer_to_an_overwritten_case_field_is_stale».«boxed_same_case» [
    some ⟨[], [], [], [], [], []⟩,
    some ⟨[], [], [], [], [], []⟩,
    some ⟨[], [], [], [], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_pointer_to_an_overwritten_case_field_is_stale».«boxed_same_case».accepted : Accepted «a_pointer_to_an_overwritten_case_field_is_stale».«boxed_same_case» :=
  ⟨«a_pointer_to_an_overwritten_case_field_is_stale».«boxed_same_case».start, by decide +kernel⟩

/-- `a_pointer_to_an_overwritten_case_field_is_stale/chain`: accepted. -/
def «a_pointer_to_an_overwritten_case_field_is_stale».«chain» : Prog where
  slots := 0
  roots := 1
  views := [false]
  joins := [1]
  under := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨0, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨0, [(1, 1, 1)], false⟩]
    | 3 => [⟨0, [], false⟩]
    | _ => []
  base := fun
    | 0 => some (1, ⟨[], false⟩)
    | 1 => some (1, ⟨[(1, 1, 1)], false⟩)
    | 3 => some (1, ⟨[], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := []
  cells := []
  borrows := []
  reads := []
  blocks := [
    ⟨[
    ], .other [] [⟨1, [(1, .param 0)], []⟩]⟩,
    ⟨[
      ⟨[.use 0], none, false⟩,
    ], .other [] [⟨2, [], []⟩, ⟨3, [], []⟩]⟩,
    ⟨[
      ⟨[.use 1], none, false⟩,
    ], .other [] [⟨1, [(1, .none)], []⟩]⟩,
    ⟨[
      ⟨[.write 0], none, false⟩,
      ⟨[.use 3], none, false⟩,
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «a_pointer_to_an_overwritten_case_field_is_stale».«chain».start : Nat → Option AState := table «a_pointer_to_an_overwritten_case_field_is_stale».«chain» [
    some ⟨[], [], [], [], [], []⟩,
    some ⟨[], [], [], [], [], []⟩,
    some ⟨[], [], [], [], [], []⟩,
    some ⟨[], [], [], [], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_pointer_to_an_overwritten_case_field_is_stale».«chain».accepted : Accepted «a_pointer_to_an_overwritten_case_field_is_stale».«chain» :=
  ⟨«a_pointer_to_an_overwritten_case_field_is_stale».«chain».start, by decide +kernel⟩

/-- `a_counted_payload_written_without_try_unwrap_is_shared/unique`: accepted. -/
def «a_counted_payload_written_without_try_unwrap_is_shared».«unique» : Prog where
  slots := 0
  roots := 2
  views := [false, false]
  joins := []
  under := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨1, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [(0, 0, 0)], false⟩]
    | _ => []
  base := fun
    | 0 => some (0, ⟨[(0, 0, 0)], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := []
  cells := []
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.use 0], none, false⟩,
    ], .other [] [⟨1, [], []⟩, ⟨2, [], []⟩]⟩,
    ⟨[
      ⟨[.write 1], none, false⟩,
    ], .other [] []⟩,
    ⟨[
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «a_counted_payload_written_without_try_unwrap_is_shared».«unique».start : Nat → Option AState := table «a_counted_payload_written_without_try_unwrap_is_shared».«unique» [
    some ⟨[], [], [], [], [], []⟩,
    some ⟨[], [], [], [], [], []⟩,
    some ⟨[], [], [], [], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_counted_payload_written_without_try_unwrap_is_shared».«unique».accepted : Accepted «a_counted_payload_written_without_try_unwrap_is_shared».«unique» :=
  ⟨«a_counted_payload_written_without_try_unwrap_is_shared».«unique».start, by decide +kernel⟩

/-- `a_counted_payload_shared_after_try_unwrap_is_shared/shared_after`: accepted. -/
def «a_counted_payload_shared_after_try_unwrap_is_shared».«shared_after» : Prog where
  slots := 0
  roots := 2
  views := [false, false]
  joins := []
  under := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨1, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [(0, 0, 0)], false⟩]
    | _ => []
  base := fun
    | 0 => some (0, ⟨[(0, 0, 0)], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := []
  cells := []
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.use 0], none, false⟩,
    ], .other [] [⟨1, [], []⟩, ⟨2, [], []⟩]⟩,
    ⟨[
      ⟨[.write 1], none, false⟩,
      ⟨[.define 4], none, false⟩,
      ⟨[.consume 4], none, false⟩,
    ], .other [] []⟩,
    ⟨[
    ], .other [] []⟩,
  ]
  owned := [4]
  nulls := []

/-- `solve`'s block start states. -/
def «a_counted_payload_shared_after_try_unwrap_is_shared».«shared_after».start : Nat → Option AState := table «a_counted_payload_shared_after_try_unwrap_is_shared».«shared_after» [
    some ⟨[], [], [], [], [], []⟩,
    some ⟨[], [], [], [], [], []⟩,
    some ⟨[], [], [], [], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_counted_payload_shared_after_try_unwrap_is_shared».«shared_after».accepted : Accepted «a_counted_payload_shared_after_try_unwrap_is_shared».«shared_after» :=
  ⟨«a_counted_payload_shared_after_try_unwrap_is_shared».«shared_after».start, by decide +kernel⟩

/-- `a_pointer_read_from_a_view_is_not_written_through/view_read`: accepted. -/
def «a_pointer_read_from_a_view_is_not_written_through».«view_read» : Prog where
  slots := 0
  roots := 2
  views := [true, false]
  joins := []
  under := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨1, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [(0, 0, 0)], false⟩]
    | _ => []
  base := fun
    | 0 => some (0, ⟨[(0, 0, 0)], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := []
  cells := []
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.use 0], none, false⟩,
      ⟨[.use 1], none, false⟩,
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «a_pointer_read_from_a_view_is_not_written_through».«view_read».start : Nat → Option AState := table «a_pointer_read_from_a_view_is_not_written_through».«view_read» [
    some ⟨[], [], [], [], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_pointer_read_from_a_view_is_not_written_through».«view_read».accepted : Accepted «a_pointer_read_from_a_view_is_not_written_through».«view_read» :=
  ⟨«a_pointer_read_from_a_view_is_not_written_through».«view_read».start, by decide +kernel⟩

/-- `a_pointer_read_from_a_view_is_not_written_through/mut_write`: accepted. -/
def «a_pointer_read_from_a_view_is_not_written_through».«mut_write» : Prog where
  slots := 0
  roots := 2
  views := [false, false]
  joins := []
  under := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨1, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [(0, 0, 0)], false⟩]
    | _ => []
  base := fun
    | 0 => some (0, ⟨[(0, 0, 0)], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := []
  cells := []
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.use 0], none, false⟩,
      ⟨[.write 1], none, false⟩,
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «a_pointer_read_from_a_view_is_not_written_through».«mut_write».start : Nat → Option AState := table «a_pointer_read_from_a_view_is_not_written_through».«mut_write» [
    some ⟨[], [], [], [], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_pointer_read_from_a_view_is_not_written_through».«mut_write».accepted : Accepted «a_pointer_read_from_a_view_is_not_written_through».«mut_write» :=
  ⟨«a_pointer_read_from_a_view_is_not_written_through».«mut_write».start, by decide +kernel⟩

/-- `a_lent_copy_of_a_given_up_box_is_stale/live_source`: accepted. -/
def «a_lent_copy_of_a_given_up_box_is_stale».«live_source» : Prog where
  slots := 1
  roots := 2
  views := [false]
  joins := []
  under := fun
    | 0 => [⟨1, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨1, [], false⟩]
    | 1 => [⟨1, [(0, 0, 0)], false⟩]
    | 2 => [⟨0, [], false⟩]
    | 3 => [⟨0, [(0, 0, 0)], false⟩]
    | _ => []
  base := fun
    | 0 => some (0, ⟨[], false⟩)
    | 1 => some (0, ⟨[(0, 0, 0)], false⟩)
    | _ => none
  sole := fun p => [⟨0, [], false⟩].contains p
  tracked := [⟨1, [(0, 0, 0)], false⟩]
  cells := [.pair ⟨1, [(0, 0, 0)], false⟩ none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 0, .write 2], none, false⟩,
      ⟨[.use 3], none, false⟩,
      ⟨[.use 4], none, false⟩,
      ⟨[.use 1, .drop 1, .define 1], none, false⟩,
      ⟨[.consume 1], none, false⟩,
      ⟨[.dead 0], none, false⟩,
    ], .other [] []⟩,
  ]
  owned := [1]
  nulls := []

/-- `solve`'s block start states. -/
def «a_lent_copy_of_a_given_up_box_is_stale».«live_source».start : Nat → Option AState := table «a_lent_copy_of_a_given_up_box_is_stale».«live_source» [
    some ⟨[3], [], [], [false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_lent_copy_of_a_given_up_box_is_stale».«live_source».accepted : Accepted «a_lent_copy_of_a_given_up_box_is_stale».«live_source» :=
  ⟨«a_lent_copy_of_a_given_up_box_is_stale».«live_source».start, by decide +kernel⟩

/-- `a_walk_through_a_borrow_to_a_dropped_field_is_refused/live_field`: accepted. -/
def «a_walk_through_a_borrow_to_a_dropped_field_is_refused».«live_field» : Prog where
  slots := 0
  roots := 1
  views := [false]
  joins := []
  under := fun
    | 0 => [⟨0, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [(0, 0, 0)], false⟩]
    | 5 => [⟨0, [(0, 0, 0)], false⟩]
    | _ => []
  base := fun
    | 0 => some (0, ⟨[(0, 0, 0)], false⟩)
    | 5 => some (0, ⟨[(0, 0, 0)], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := []
  cells := []
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.use 3], none, false⟩,
      ⟨[.drop 2], none, true⟩,
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «a_walk_through_a_borrow_to_a_dropped_field_is_refused».«live_field».start : Nat → Option AState := table «a_walk_through_a_borrow_to_a_dropped_field_is_refused».«live_field» [
    some ⟨[], [], [], [], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_walk_through_a_borrow_to_a_dropped_field_is_refused».«live_field».accepted : Accepted «a_walk_through_a_borrow_to_a_dropped_field_is_refused».«live_field» :=
  ⟨«a_walk_through_a_borrow_to_a_dropped_field_is_refused».«live_field».start, by decide +kernel⟩

/-- `a_walk_through_a_borrow_to_a_dropped_field_is_refused/taken_word`: accepted. -/
def «a_walk_through_a_borrow_to_a_dropped_field_is_refused».«taken_word» : Prog where
  slots := 0
  roots := 1
  views := [false]
  joins := []
  under := fun
    | 0 => [⟨0, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨0, [(0, 0, 0)], false⟩]
    | 5 => [⟨0, [(0, 0, 0)], false⟩]
    | _ => []
  base := fun
    | 0 => some (0, ⟨[], false⟩)
    | 1 => some (0, ⟨[(0, 0, 0)], false⟩)
    | 5 => some (0, ⟨[(0, 0, 0)], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := [⟨0, [(0, 0, 0)], false⟩]
  cells := [.pair ⟨0, [(0, 0, 0)], false⟩ none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.use 2, .use 5], none, false⟩,
      ⟨[.drop 2], none, true⟩,
      ⟨[.use 1, .drop 1, .define 2], none, false⟩,
      ⟨[.consume 2], none, false⟩,
    ], .other [] []⟩,
  ]
  owned := [2]
  nulls := []

/-- `solve`'s block start states. -/
def «a_walk_through_a_borrow_to_a_dropped_field_is_refused».«taken_word».start : Nat → Option AState := table «a_walk_through_a_borrow_to_a_dropped_field_is_refused».«taken_word» [
    some ⟨[3], [], [], [false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_walk_through_a_borrow_to_a_dropped_field_is_refused».«taken_word».accepted : Accepted «a_walk_through_a_borrow_to_a_dropped_field_is_refused».«taken_word» :=
  ⟨«a_walk_through_a_borrow_to_a_dropped_field_is_refused».«taken_word».start, by decide +kernel⟩

/-- `a_pointer_into_a_freed_block_is_stale/freed_block`: refused at `b0`, faulting [.staleBorrow]. -/
def «a_pointer_into_a_freed_block_is_stale».«freed_block» : Prog where
  slots := 0
  roots := 1
  views := [false]
  joins := []
  under := fun
    | 0 => [⟨0, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [(0, 0, 0)], false⟩]
    | 1 => [⟨0, [(0, 0, 0)], false⟩]
    | _ => []
  base := fun
    | 0 => some (0, ⟨[(0, 0, 0)], false⟩)
    | 1 => some (0, ⟨[(0, 0, 0)], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := []
  cells := []
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.point 0 (.owner 0)], none, false⟩,
      ⟨[.consume 0], none, false⟩,
      ⟨[.live 0, .use 1], none, false⟩,
    ], .other [] []⟩,
  ]
  owned := [0]
  nulls := []
  refs := [[.owner 0]]

/-- `solve`'s block start states. -/
def «a_pointer_into_a_freed_block_is_stale».«freed_block».start : Nat → Option AState := table «a_pointer_into_a_freed_block_is_stale».«freed_block» [
    some ⟨[], [], [], [], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_pointer_into_a_freed_block_is_stale».«freed_block».refused : refuses «a_pointer_into_a_freed_block_is_stale».«freed_block» «a_pointer_into_a_freed_block_is_stale».«freed_block».start 0 = true := by
  decide +kernel

set_option maxRecDepth 100000 in
theorem «a_pointer_into_a_freed_block_is_stale».«freed_block».rejected : ¬ Accepted «a_pointer_into_a_freed_block_is_stale».«freed_block» :=
  rejected_of_faults (ks := [.staleBorrow]) (fuel := 40) (by decide +kernel)

/-- `a_pointer_into_a_freed_block_is_stale/live_block`: accepted. -/
def «a_pointer_into_a_freed_block_is_stale».«live_block» : Prog where
  slots := 0
  roots := 1
  views := [false]
  joins := []
  under := fun
    | 0 => [⟨0, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [(0, 0, 0)], false⟩]
    | 1 => [⟨0, [(0, 0, 0)], false⟩]
    | _ => []
  base := fun
    | 0 => some (0, ⟨[(0, 0, 0)], false⟩)
    | 1 => some (0, ⟨[(0, 0, 0)], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := []
  cells := []
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.point 0 (.owner 0)], none, false⟩,
      ⟨[.live 0, .use 1], none, false⟩,
      ⟨[.consume 0], none, false⟩,
    ], .other [] []⟩,
  ]
  owned := [0]
  nulls := []
  refs := [[.owner 0]]

/-- `solve`'s block start states. -/
def «a_pointer_into_a_freed_block_is_stale».«live_block».start : Nat → Option AState := table «a_pointer_into_a_freed_block_is_stale».«live_block» [
    some ⟨[], [], [], [], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_pointer_into_a_freed_block_is_stale».«live_block».accepted : Accepted «a_pointer_into_a_freed_block_is_stale».«live_block» :=
  ⟨«a_pointer_into_a_freed_block_is_stale».«live_block».start, by decide +kernel⟩

/-- `a_pointer_into_a_freed_block_is_stale/given_block`: refused at `b1`, faulting [.staleBorrow]. -/
def «a_pointer_into_a_freed_block_is_stale».«given_block» : Prog where
  slots := 0
  roots := 1
  views := [false]
  joins := []
  under := fun
    | 0 => [⟨0, [], false⟩]
    | 4 => [⟨0, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [(0, 0, 0)], false⟩]
    | 1 => [⟨0, [(0, 0, 0)], false⟩]
    | _ => []
  base := fun
    | 0 => some (0, ⟨[(0, 0, 0)], false⟩)
    | 1 => some (0, ⟨[(0, 0, 0)], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := []
  cells := []
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.point 0 (.owner 0)], none, false⟩,
    ], .other [] [⟨1, [(4, .param 0)], [(4, 0)]⟩]⟩,
    ⟨[
      ⟨[.consume 4], none, false⟩,
      ⟨[.live 0, .use 1], none, false⟩,
    ], .other [] []⟩,
  ]
  owned := [0, 4]
  nulls := []
  refs := [[.owner 4, .owner 0]]

/-- `solve`'s block start states. -/
def «a_pointer_into_a_freed_block_is_stale».«given_block».start : Nat → Option AState := table «a_pointer_into_a_freed_block_is_stale».«given_block» [
    some ⟨[], [], [], [], [], []⟩,
    some ⟨[], [], [], [], [0], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_pointer_into_a_freed_block_is_stale».«given_block».refused : refuses «a_pointer_into_a_freed_block_is_stale».«given_block» «a_pointer_into_a_freed_block_is_stale».«given_block».start 1 = true := by
  decide +kernel

set_option maxRecDepth 100000 in
theorem «a_pointer_into_a_freed_block_is_stale».«given_block».rejected : ¬ Accepted «a_pointer_into_a_freed_block_is_stale».«given_block» :=
  rejected_of_faults (ks := [.staleBorrow]) (fuel := 40) (by decide +kernel)

/-- `a_pointer_into_a_freed_block_is_stale/given_live`: accepted. -/
def «a_pointer_into_a_freed_block_is_stale».«given_live» : Prog where
  slots := 0
  roots := 1
  views := [false]
  joins := []
  under := fun
    | 0 => [⟨0, [], false⟩]
    | 4 => [⟨0, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [(0, 0, 0)], false⟩]
    | 1 => [⟨0, [(0, 0, 0)], false⟩]
    | _ => []
  base := fun
    | 0 => some (0, ⟨[(0, 0, 0)], false⟩)
    | 1 => some (0, ⟨[(0, 0, 0)], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := []
  cells := []
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.point 0 (.owner 0)], none, false⟩,
    ], .other [] [⟨1, [(4, .param 0)], [(4, 0)]⟩]⟩,
    ⟨[
      ⟨[.live 0, .use 1], none, false⟩,
      ⟨[.consume 4], none, false⟩,
    ], .other [] []⟩,
  ]
  owned := [0, 4]
  nulls := []
  refs := [[.owner 4, .owner 0]]

/-- `solve`'s block start states. -/
def «a_pointer_into_a_freed_block_is_stale».«given_live».start : Nat → Option AState := table «a_pointer_into_a_freed_block_is_stale».«given_live» [
    some ⟨[], [], [], [], [], []⟩,
    some ⟨[], [], [], [], [0], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_pointer_into_a_freed_block_is_stale».«given_live».accepted : Accepted «a_pointer_into_a_freed_block_is_stale».«given_live» :=
  ⟨«a_pointer_into_a_freed_block_is_stale».«given_live».start, by decide +kernel⟩

/-- `a_view_carrier_dies_with_its_block/live_view`: accepted. -/
def «a_view_carrier_dies_with_its_block».«live_view» : Prog where
  slots := 1
  roots := 1
  views := []
  joins := []
  under := fun _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 3 => [⟨0, [(0, 0, 0)], false⟩]
    | _ => []
  base := fun _ => none
  sole := fun p => [⟨0, [], false⟩].contains p
  tracked := []
  cells := []
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.define 1], none, false⟩,
    ], .other [] [⟨1, [], []⟩, ⟨2, [], []⟩]⟩,
    ⟨[
      ⟨[.write 0], none, false⟩,
      ⟨[.define 3], none, false⟩,
      ⟨[.use 1, .use 3], none, false⟩,
      ⟨[.consume 1], none, false⟩,
      ⟨[.consume 3], none, false⟩,
      ⟨[.dead 0], none, false⟩,
    ], .other [] []⟩,
    ⟨[
      ⟨[.dead 0], none, false⟩,
    ], .other [] []⟩,
  ]
  owned := [1, 3]
  nulls := [6]

/-- `solve`'s block start states. -/
def «a_view_carrier_dies_with_its_block».«live_view».start : Nat → Option AState := table «a_view_carrier_dies_with_its_block».«live_view» [
    some ⟨[], [], [], [], [], []⟩,
    some ⟨[], [], [], [], [], []⟩,
    some ⟨[], [], [], [], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_view_carrier_dies_with_its_block».«live_view».accepted : Accepted «a_view_carrier_dies_with_its_block».«live_view» :=
  ⟨«a_view_carrier_dies_with_its_block».«live_view».start, by decide +kernel⟩

/-- `a_view_carrier_dies_with_its_block/write_live_buffer`: accepted. -/
def «a_view_carrier_dies_with_its_block».«write_live_buffer» : Prog where
  slots := 1
  roots := 1
  views := []
  joins := []
  under := fun _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 3 => [⟨0, [(0, 0, 0)], false⟩]
    | _ => []
  base := fun _ => none
  sole := fun p => [⟨0, [], false⟩].contains p
  tracked := []
  cells := []
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.define 3], none, false⟩,
      ⟨[.define 1], none, false⟩,
    ], .other [] [⟨1, [], []⟩, ⟨2, [], []⟩]⟩,
    ⟨[
      ⟨[.consume 1, .write 0], none, false⟩,
      ⟨[.write 1], none, false⟩,
      ⟨[.consume 3], none, false⟩,
      ⟨[.dead 0], none, false⟩,
    ], .other [] []⟩,
    ⟨[
      ⟨[.consume 3], none, false⟩,
      ⟨[.dead 0], none, false⟩,
    ], .other [] []⟩,
  ]
  owned := [1, 3]
  nulls := [6]

/-- `solve`'s block start states. -/
def «a_view_carrier_dies_with_its_block».«write_live_buffer».start : Nat → Option AState := table «a_view_carrier_dies_with_its_block».«write_live_buffer» [
    some ⟨[], [], [], [], [], []⟩,
    some ⟨[], [], [], [], [], []⟩,
    some ⟨[], [], [], [], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_view_carrier_dies_with_its_block».«write_live_buffer».accepted : Accepted «a_view_carrier_dies_with_its_block».«write_live_buffer» :=
  ⟨«a_view_carrier_dies_with_its_block».«write_live_buffer».start, by decide +kernel⟩

/-- `a_freed_block_does_not_leave_in_a_view/leaked_out`: accepted. -/
def «a_freed_block_does_not_leave_in_a_view».«leaked_out» : Prog where
  slots := 1
  roots := 2
  views := [false]
  joins := []
  under := fun
    | 0 => [⟨1, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨1, [], false⟩]
    | _ => []
  base := fun
    | 1 => some (0, ⟨[], false⟩)
    | _ => none
  sole := fun p => [⟨0, [], false⟩].contains p
  tracked := []
  cells := []
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.define 2], none, false⟩,
    ], .other [] [⟨1, [], []⟩, ⟨2, [], []⟩]⟩,
    ⟨[
      ⟨[.write 0], none, false⟩,
      ⟨[.use 0, .write 1], none, false⟩,
      ⟨[.dead 0], none, false⟩,
    ], .other [] []⟩,
    ⟨[
      ⟨[.dead 0], none, false⟩,
    ], .other [] []⟩,
  ]
  owned := [2]
  nulls := [4]

/-- `solve`'s block start states. -/
def «a_freed_block_does_not_leave_in_a_view».«leaked_out».start : Nat → Option AState := table «a_freed_block_does_not_leave_in_a_view».«leaked_out» [
    some ⟨[], [], [], [], [], []⟩,
    some ⟨[], [], [], [], [], []⟩,
    some ⟨[], [], [], [], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_freed_block_does_not_leave_in_a_view».«leaked_out».accepted : Accepted «a_freed_block_does_not_leave_in_a_view».«leaked_out» :=
  ⟨«a_freed_block_does_not_leave_in_a_view».«leaked_out».start, by decide +kernel⟩

/-- `a_region_block_dies_with_its_region/open_region`: accepted. -/
def «a_region_block_dies_with_its_region».«open_region» : Prog where
  slots := 1
  roots := 1
  views := []
  joins := []
  under := fun _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 3 => [⟨0, [(0, 0, 0)], false⟩]
    | _ => []
  base := fun _ => none
  sole := fun p => [⟨0, [], false⟩].contains p
  tracked := []
  cells := []
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.define 2], none, false⟩,
      ⟨[.define 1], none, false⟩,
    ], .other [] [⟨1, [], []⟩, ⟨2, [], []⟩]⟩,
    ⟨[
      ⟨[.consume 1, .write 0], none, false⟩,
      ⟨[.write 1], none, false⟩,
      ⟨[.use 1, .use 3], none, false⟩,
      ⟨[.consume 2], none, false⟩,
      ⟨[.dead 0], none, false⟩,
    ], .other [] []⟩,
    ⟨[
      ⟨[.consume 2], none, false⟩,
      ⟨[.dead 0], none, false⟩,
    ], .other [] []⟩,
  ]
  owned := [1, 2]
  nulls := [6]

/-- `solve`'s block start states. -/
def «a_region_block_dies_with_its_region».«open_region».start : Nat → Option AState := table «a_region_block_dies_with_its_region».«open_region» [
    some ⟨[], [], [], [], [], []⟩,
    some ⟨[], [], [], [], [], []⟩,
    some ⟨[], [], [], [], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_region_block_dies_with_its_region».«open_region».accepted : Accepted «a_region_block_dies_with_its_region».«open_region» :=
  ⟨«a_region_block_dies_with_its_region».«open_region».start, by decide +kernel⟩

/-- `a_borrow_behind_a_box_is_stale_across_a_view_call/live_before_view_call`: accepted. -/
def «a_borrow_behind_a_box_is_stale_across_a_view_call».«live_before_view_call» : Prog where
  slots := 2
  roots := 2
  views := []
  joins := []
  under := fun _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨0, [(0, 0, 0)], false⟩]
    | 13 => [⟨0, [(0, 0, 0)], false⟩]
    | 5 => [⟨1, [], false⟩]
    | 15 => [⟨1, [(0, 0, 0)], false⟩]
    | 8 => [⟨1, [(0, 0, 0), (2, 1, 0)], false⟩]
    | _ => []
  base := fun _ => none
  sole := fun p => [⟨0, [], false⟩, ⟨1, [], false⟩].contains p
  tracked := [⟨0, [], false⟩]
  cells := [.pair ⟨0, [], false⟩ none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.define 1], none, false⟩,
    ], .other [] [⟨1, [], []⟩, ⟨7, [], []⟩]⟩,
    ⟨[
      ⟨[.define 9], none, false⟩,
    ], .other [] [⟨2, [], []⟩, ⟨6, [], []⟩]⟩,
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.begin 1], none, false⟩,
      ⟨[.consume 9, .write 2], none, false⟩,
      ⟨[.write 3], none, false⟩,
      ⟨[.consume 1, .write 1], none, false⟩,
      ⟨[.use 4, .use 13], none, false⟩,
      ⟨[.use 7], none, false⟩,
    ], .other [] [⟨3, [], []⟩, ⟨5, [], []⟩]⟩,
    ⟨[
      ⟨[.use 4, .use 13, .write 5], none, false⟩,
      ⟨[.use 8], none, false⟩,
    ], .other [] [⟨4, [], []⟩, ⟨5, [], []⟩]⟩,
    ⟨[
      ⟨[.use 6, .use 15], none, false⟩,
      ⟨[.use 0], none, false⟩,
      ⟨[.drop 0], none, true⟩,
      ⟨[.dead 1], none, false⟩,
      ⟨[.dead 0], none, false⟩,
    ], .other [] []⟩,
    ⟨[
      ⟨[.drop 0], none, true⟩,
      ⟨[.dead 1], none, false⟩,
      ⟨[.dead 0], none, false⟩,
    ], .other [] []⟩,
    ⟨[
      ⟨[.consume 1], none, false⟩,
    ], .other [] []⟩,
    ⟨[
    ], .other [] []⟩,
  ]
  owned := [1, 9]
  nulls := [3, 11]

/-- `solve`'s block start states. -/
def «a_borrow_behind_a_box_is_stale_across_a_view_call».«live_before_view_call».start : Nat → Option AState := table «a_borrow_behind_a_box_is_stale_across_a_view_call».«live_before_view_call» [
    some ⟨[3], [], [], [false], [], []⟩,
    some ⟨[3], [], [], [false], [], []⟩,
    some ⟨[3], [], [], [false], [], []⟩,
    some ⟨[3], [], [], [false], [1, 9], []⟩,
    some ⟨[3], [], [], [false], [1, 9], []⟩,
    some ⟨[3], [], [], [false], [1, 9], []⟩,
    some ⟨[3], [], [], [false], [], []⟩,
    some ⟨[3], [], [], [false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_borrow_behind_a_box_is_stale_across_a_view_call».«live_before_view_call».accepted : Accepted «a_borrow_behind_a_box_is_stale_across_a_view_call».«live_before_view_call» :=
  ⟨«a_borrow_behind_a_box_is_stale_across_a_view_call».«live_before_view_call».start, by decide +kernel⟩

/-- `a_borrow_behind_a_box_is_stale_across_a_view_call/direct_slice_survives_view_call`: accepted. -/
def «a_borrow_behind_a_box_is_stale_across_a_view_call».«direct_slice_survives_view_call» : Prog where
  slots := 1
  roots := 2
  views := [true]
  joins := []
  under := fun
    | 0 => [⟨1, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨1, [], false⟩]
    | 1 => [⟨0, [], false⟩]
    | 7 => [⟨0, [(0, 0, 0)], false⟩]
    | 3 => [⟨1, [(0, 0, 0), (2, 1, 0)], false⟩]
    | 4 => [⟨0, [(0, 0, 0), (2, 1, 0)], false⟩]
    | _ => []
  base := fun
    | 0 => some (0, ⟨[], false⟩)
    | 3 => some (0, ⟨[(0, 0, 0), (2, 1, 0)], false⟩)
    | _ => none
  sole := fun p => [⟨0, [], false⟩].contains p
  tracked := []
  cells := []
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 3], none, false⟩,
    ], .other [] [⟨1, [], []⟩, ⟨3, [], []⟩]⟩,
    ⟨[
      ⟨[.use 0, .write 1], none, false⟩,
      ⟨[.use 0], none, false⟩,
      ⟨[.use 4], none, false⟩,
    ], .other [] [⟨2, [], []⟩, ⟨3, [], []⟩]⟩,
    ⟨[
      ⟨[.use 2, .use 7], none, false⟩,
      ⟨[.dead 0], none, false⟩,
    ], .other [] []⟩,
    ⟨[
      ⟨[.dead 0], none, false⟩,
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «a_borrow_behind_a_box_is_stale_across_a_view_call».«direct_slice_survives_view_call».start : Nat → Option AState := table «a_borrow_behind_a_box_is_stale_across_a_view_call».«direct_slice_survives_view_call» [
    some ⟨[], [], [], [], [], []⟩,
    some ⟨[], [], [], [], [], []⟩,
    some ⟨[], [], [], [], [], []⟩,
    some ⟨[], [], [], [], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_borrow_behind_a_box_is_stale_across_a_view_call».«direct_slice_survives_view_call».accepted : Accepted «a_borrow_behind_a_box_is_stale_across_a_view_call».«direct_slice_survives_view_call» :=
  ⟨«a_borrow_behind_a_box_is_stale_across_a_view_call».«direct_slice_survives_view_call».start, by decide +kernel⟩

/-- `joined_slice_hold_in_loop_checks_only_the_active_arm/valid_loop_join`: accepted. -/
def «joined_slice_hold_in_loop_checks_only_the_active_arm».«valid_loop_join» : Prog where
  slots := 2
  roots := 3
  views := [false]
  joins := [6]
  under := fun
    | 0 => [⟨2, [], false⟩]
    | 6 => [⟨1, [], false⟩, ⟨0, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨0, [(0, 0, 0), (2, 1, 0)], false⟩]
    | 2 => [⟨1, [], false⟩]
    | 3 => [⟨1, [], false⟩, ⟨0, [], false⟩]
    | _ => []
  base := fun
    | 3 => some (6, ⟨[], false⟩)
    | _ => none
  sole := fun p => [⟨0, [], false⟩, ⟨1, [], false⟩].contains p
  tracked := [⟨0, [], false⟩, ⟨3, [], false⟩]
  cells := [.pair ⟨0, [], false⟩ none,
    .pair ⟨3, [], false⟩ none,
    .bind ⟨0, [], false⟩ ⟨3, [], false⟩ 0 none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
    ], .other [] [⟨1, [], []⟩]⟩,
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.write 0], none, false⟩,
    ], .other [] [⟨2, [], []⟩, ⟨4, [], []⟩]⟩,
    ⟨[
      ⟨[.use 1], none, false⟩,
    ], .other [] [⟨3, [], []⟩, ⟨6, [], []⟩]⟩,
    ⟨[
      ⟨[.begin 1], none, false⟩,
      ⟨[.use 0, .write 2], none, false⟩,
    ], .other [] [⟨5, [(6, .at ⟨1, [], false⟩)], []⟩]⟩,
    ⟨[
    ], .other [] [⟨5, [(6, .at ⟨0, [], false⟩)], []⟩]⟩,
    ⟨[
      ⟨[.use 3], none, false⟩,
      ⟨[.drop 0], none, true⟩,
    ], .other [] [⟨1, [], []⟩]⟩,
    ⟨[
      ⟨[.drop 0], none, true⟩,
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «joined_slice_hold_in_loop_checks_only_the_active_arm».«valid_loop_join».start : Nat → Option AState := table «joined_slice_hold_in_loop_checks_only_the_active_arm».«valid_loop_join» [
    some ⟨[3, 3, 3], [], [], [false, false], [], []⟩,
    some ⟨[15, 15, 15], [], [], [false, false], [], []⟩,
    some ⟨[3, 15, 15], [], [], [false, false], [], []⟩,
    some ⟨[3, 15, 15], [], [], [false, false], [], []⟩,
    some ⟨[3, 15, 15], [], [], [false, false], [], []⟩,
    some ⟨[3, 3, 15], [], [], [false, false], [], []⟩,
    some ⟨[3, 15, 15], [], [], [false, false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «joined_slice_hold_in_loop_checks_only_the_active_arm».«valid_loop_join».accepted : Accepted «joined_slice_hold_in_loop_checks_only_the_active_arm».«valid_loop_join» :=
  ⟨«joined_slice_hold_in_loop_checks_only_the_active_arm».«valid_loop_join».start, by decide +kernel⟩

/-- `joined_slice_hold_in_loop_checks_only_the_active_arm/dropped_after_join`: refused at `b5`, faulting [.useAfterDrop, .danglingView]. -/
def «joined_slice_hold_in_loop_checks_only_the_active_arm».«dropped_after_join» : Prog where
  slots := 2
  roots := 3
  views := [false]
  joins := [6]
  under := fun
    | 0 => [⟨2, [], false⟩]
    | 6 => [⟨1, [], false⟩, ⟨0, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨0, [(0, 0, 0), (2, 1, 0)], false⟩]
    | 2 => [⟨1, [], false⟩]
    | 3 => [⟨1, [], false⟩, ⟨0, [], false⟩]
    | _ => []
  base := fun
    | 3 => some (6, ⟨[], false⟩)
    | _ => none
  sole := fun p => [⟨0, [], false⟩, ⟨1, [], false⟩].contains p
  tracked := [⟨0, [], false⟩, ⟨3, [], false⟩]
  cells := [.pair ⟨0, [], false⟩ none,
    .pair ⟨3, [], false⟩ none,
    .bind ⟨0, [], false⟩ ⟨3, [], false⟩ 0 none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
    ], .other [] [⟨1, [], []⟩]⟩,
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.write 0], none, false⟩,
    ], .other [] [⟨2, [], []⟩, ⟨4, [], []⟩]⟩,
    ⟨[
      ⟨[.use 1], none, false⟩,
    ], .other [] [⟨3, [], []⟩, ⟨6, [], []⟩]⟩,
    ⟨[
      ⟨[.begin 1], none, false⟩,
      ⟨[.use 0, .write 2], none, false⟩,
    ], .other [] [⟨5, [(6, .at ⟨1, [], false⟩)], []⟩]⟩,
    ⟨[
    ], .other [] [⟨5, [(6, .at ⟨0, [], false⟩)], []⟩]⟩,
    ⟨[
      ⟨[.drop 0], none, true⟩,
      ⟨[.use 3], none, false⟩,
    ], .other [] [⟨1, [], []⟩]⟩,
    ⟨[
      ⟨[.drop 0], none, true⟩,
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «joined_slice_hold_in_loop_checks_only_the_active_arm».«dropped_after_join».start : Nat → Option AState := table «joined_slice_hold_in_loop_checks_only_the_active_arm».«dropped_after_join» [
    some ⟨[3, 3, 3], [], [], [false, false], [], []⟩,
    some ⟨[15, 15, 15], [], [], [false, false], [], []⟩,
    some ⟨[3, 15, 15], [], [], [false, false], [], []⟩,
    some ⟨[3, 15, 15], [], [], [false, false], [], []⟩,
    some ⟨[3, 15, 15], [], [], [false, false], [], []⟩,
    some ⟨[3, 3, 15], [], [], [false, false], [], []⟩,
    some ⟨[3, 15, 15], [], [], [false, false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «joined_slice_hold_in_loop_checks_only_the_active_arm».«dropped_after_join».refused : refuses «joined_slice_hold_in_loop_checks_only_the_active_arm».«dropped_after_join» «joined_slice_hold_in_loop_checks_only_the_active_arm».«dropped_after_join».start 5 = true := by
  decide +kernel

set_option maxRecDepth 100000 in
theorem «joined_slice_hold_in_loop_checks_only_the_active_arm».«dropped_after_join».rejected : ¬ Accepted «joined_slice_hold_in_loop_checks_only_the_active_arm».«dropped_after_join» :=
  rejected_of_faults (ks := [.useAfterDrop, .danglingView]) (fuel := 40) (by decide +kernel)

/-- `joined_two_slice_arms_in_loop_preserve_soundness/valid_two_slices`: accepted. -/
def «joined_two_slice_arms_in_loop_preserve_soundness».«valid_two_slices» : Prog where
  slots := 4
  roots := 5
  views := [false]
  joins := [8]
  under := fun
    | 0 => [⟨4, [], false⟩]
    | 8 => [⟨2, [], false⟩, ⟨3, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨1, [], false⟩]
    | 2 => [⟨0, [(0, 0, 0), (2, 1, 0)], false⟩]
    | 3 => [⟨1, [(0, 0, 0), (2, 1, 0)], false⟩]
    | 4 => [⟨2, [], false⟩]
    | 5 => [⟨3, [], false⟩]
    | 6 => [⟨2, [], false⟩, ⟨3, [], false⟩]
    | 7 => [⟨2, [(0, 0, 0), (2, 1, 0)], false⟩, ⟨3, [(0, 0, 0), (2, 1, 0)], false⟩]
    | _ => []
  base := fun
    | 6 => some (8, ⟨[], false⟩)
    | 7 => some (8, ⟨[(0, 0, 0), (2, 1, 0)], false⟩)
    | _ => none
  sole := fun p => [⟨0, [], false⟩, ⟨1, [], false⟩, ⟨2, [], false⟩, ⟨3, [], false⟩].contains p
  tracked := [⟨1, [], false⟩, ⟨0, [], false⟩]
  cells := [.pair ⟨1, [], false⟩ none,
    .pair ⟨0, [], false⟩ none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
    ], .other [] [⟨1, [], []⟩]⟩,
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.begin 1], none, false⟩,
      ⟨[.write 0], none, false⟩,
      ⟨[.write 1], none, false⟩,
    ], .other [] [⟨2, [], []⟩, ⟨4, [], []⟩]⟩,
    ⟨[
      ⟨[.use 2], none, false⟩,
    ], .other [] [⟨3, [], []⟩, ⟨7, [], []⟩]⟩,
    ⟨[
      ⟨[.begin 2], none, false⟩,
      ⟨[.use 0, .write 4], none, false⟩,
    ], .other [] [⟨6, [(8, .at ⟨2, [], false⟩)], []⟩]⟩,
    ⟨[
      ⟨[.use 3], none, false⟩,
    ], .other [] [⟨5, [], []⟩, ⟨7, [], []⟩]⟩,
    ⟨[
      ⟨[.begin 3], none, false⟩,
      ⟨[.use 1, .write 5], none, false⟩,
    ], .other [] [⟨6, [(8, .at ⟨3, [], false⟩)], []⟩]⟩,
    ⟨[
      ⟨[.use 7], none, false⟩,
      ⟨[.drop 1], none, true⟩,
      ⟨[.drop 0], none, true⟩,
    ], .other [] [⟨1, [], []⟩]⟩,
    ⟨[
      ⟨[.drop 1], none, true⟩,
      ⟨[.drop 0], none, true⟩,
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «joined_two_slice_arms_in_loop_preserve_soundness».«valid_two_slices».start : Nat → Option AState := table «joined_two_slice_arms_in_loop_preserve_soundness».«valid_two_slices» [
    some ⟨[3, 3], [], [], [false, false], [], []⟩,
    some ⟨[15, 15], [], [], [false, false], [], []⟩,
    some ⟨[3, 3], [], [], [false, false], [], []⟩,
    some ⟨[3, 3], [], [], [false, false], [], []⟩,
    some ⟨[3, 3], [], [], [false, false], [], []⟩,
    some ⟨[3, 3], [], [], [false, false], [], []⟩,
    some ⟨[3, 3], [], [], [false, false], [], []⟩,
    some ⟨[3, 3], [], [], [false, false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «joined_two_slice_arms_in_loop_preserve_soundness».«valid_two_slices».accepted : Accepted «joined_two_slice_arms_in_loop_preserve_soundness».«valid_two_slices» :=
  ⟨«joined_two_slice_arms_in_loop_preserve_soundness».«valid_two_slices».start, by decide +kernel⟩

/-- `view_capture_stops_at_box_holder_barrier_but_keeps_other_writes_refused/cell_in_view_closure`: accepted. -/
def «view_capture_stops_at_box_holder_barrier_but_keeps_other_writes_refused».«cell_in_view_closure» : Prog where
  slots := 0
  roots := 2
  views := [false, false]
  joins := []
  under := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨1, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [(0, 0, 0)], false⟩]
    | _ => []
  base := fun
    | 0 => some (0, ⟨[(0, 0, 0)], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := []
  cells := []
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.use 0], none, false⟩,
      ⟨[.use 2], none, false⟩,
      ⟨[.write 4], none, false⟩,
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «view_capture_stops_at_box_holder_barrier_but_keeps_other_writes_refused».«cell_in_view_closure».start : Nat → Option AState := table «view_capture_stops_at_box_holder_barrier_but_keeps_other_writes_refused».«cell_in_view_closure» [
    some ⟨[], [], [], [], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «view_capture_stops_at_box_holder_barrier_but_keeps_other_writes_refused».«cell_in_view_closure».accepted : Accepted «view_capture_stops_at_box_holder_barrier_but_keeps_other_writes_refused».«cell_in_view_closure» :=
  ⟨«view_capture_stops_at_box_holder_barrier_but_keeps_other_writes_refused».«cell_in_view_closure».start, by decide +kernel⟩

/-- `a_region_allocation_keeps_its_region_when_published/anchored`: accepted. -/
def «a_region_allocation_keeps_its_region_when_published».«anchored» : Prog where
  slots := 1
  roots := 4
  views := [false, false, false]
  joins := []
  under := fun
    | 0 => [⟨1, [], false⟩]
    | 1 => [⟨2, [], false⟩]
    | 2 => [⟨3, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨1, [], false⟩]
    | _ => []
  base := fun
    | 1 => some (0, ⟨[], false⟩)
    | _ => none
  sole := fun p => [⟨0, [], false⟩].contains p
  tracked := []
  cells := []
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.define 4], none, false⟩,
    ], .other [] [⟨1, [], []⟩, ⟨2, [], []⟩]⟩,
    ⟨[
      ⟨[.consume 4, .write 1], none, false⟩,
      ⟨[.dead 0], none, false⟩,
    ], .other [] []⟩,
    ⟨[
      ⟨[.write 1], none, false⟩,
      ⟨[.dead 0], none, false⟩,
    ], .other [] []⟩,
  ]
  owned := [4]
  nulls := [7]

/-- `solve`'s block start states. -/
def «a_region_allocation_keeps_its_region_when_published».«anchored».start : Nat → Option AState := table «a_region_allocation_keeps_its_region_when_published».«anchored» [
    some ⟨[], [], [], [], [], []⟩,
    some ⟨[], [], [], [], [], []⟩,
    some ⟨[], [], [], [], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_region_allocation_keeps_its_region_when_published».«anchored».accepted : Accepted «a_region_allocation_keeps_its_region_when_published».«anchored» :=
  ⟨«a_region_allocation_keeps_its_region_when_published».«anchored».start, by decide +kernel⟩

/-- `a_region_allocation_keeps_its_region_when_published/replaced`: accepted. -/
def «a_region_allocation_keeps_its_region_when_published».«replaced» : Prog where
  slots := 1
  roots := 4
  views := [false, false, false]
  joins := []
  under := fun
    | 0 => [⟨1, [], false⟩]
    | 1 => [⟨2, [], false⟩]
    | 2 => [⟨3, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨1, [], false⟩]
    | _ => []
  base := fun
    | 1 => some (0, ⟨[], false⟩)
    | _ => none
  sole := fun p => [⟨0, [], false⟩].contains p
  tracked := []
  cells := []
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.define 4], none, false⟩,
    ], .other [] [⟨1, [], []⟩, ⟨2, [], []⟩]⟩,
    ⟨[
      ⟨[.consume 4, .write 1], none, false⟩,
      ⟨[.write 1], none, false⟩,
      ⟨[.dead 0], none, false⟩,
    ], .other [] []⟩,
    ⟨[
      ⟨[.write 1], none, false⟩,
      ⟨[.dead 0], none, false⟩,
    ], .other [] []⟩,
  ]
  owned := [4]
  nulls := [7]

/-- `solve`'s block start states. -/
def «a_region_allocation_keeps_its_region_when_published».«replaced».start : Nat → Option AState := table «a_region_allocation_keeps_its_region_when_published».«replaced» [
    some ⟨[], [], [], [], [], []⟩,
    some ⟨[], [], [], [], [], []⟩,
    some ⟨[], [], [], [], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_region_allocation_keeps_its_region_when_published».«replaced».accepted : Accepted «a_region_allocation_keeps_its_region_when_published».«replaced» :=
  ⟨«a_region_allocation_keeps_its_region_when_published».«replaced».start, by decide +kernel⟩

/-- `a_region_allocation_keeps_its_region_when_published/anchored_2`: accepted. -/
def «a_region_allocation_keeps_its_region_when_published».«anchored_2» : Prog where
  slots := 1
  roots := 4
  views := [false, false, false]
  joins := []
  under := fun
    | 0 => [⟨1, [], false⟩]
    | 1 => [⟨2, [], false⟩]
    | 2 => [⟨3, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨1, [], false⟩]
    | _ => []
  base := fun
    | 1 => some (0, ⟨[], false⟩)
    | _ => none
  sole := fun p => [⟨0, [], false⟩].contains p
  tracked := [⟨0, [], false⟩]
  cells := [.pair ⟨0, [], false⟩ none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.define 4], none, false⟩,
    ], .other [] [⟨1, [], []⟩, ⟨2, [], []⟩]⟩,
    ⟨[
      ⟨[.consume 4, .write 0], none, false⟩,
      ⟨[.use 0, .drop 0, .write 1], none, false⟩,
      ⟨[.dead 0], none, false⟩,
    ], .other [] []⟩,
    ⟨[
      ⟨[.write 1], none, false⟩,
      ⟨[.dead 0], none, false⟩,
    ], .other [] []⟩,
  ]
  owned := [4]
  nulls := [7]

/-- `solve`'s block start states. -/
def «a_region_allocation_keeps_its_region_when_published».«anchored_2».start : Nat → Option AState := table «a_region_allocation_keeps_its_region_when_published».«anchored_2» [
    some ⟨[3], [], [], [false], [], []⟩,
    some ⟨[3], [], [], [false], [], []⟩,
    some ⟨[3], [], [], [false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_region_allocation_keeps_its_region_when_published».«anchored_2».accepted : Accepted «a_region_allocation_keeps_its_region_when_published».«anchored_2» :=
  ⟨«a_region_allocation_keeps_its_region_when_published».«anchored_2».start, by decide +kernel⟩

/-- `a_region_allocation_keeps_its_region_when_published/replaced_2`: accepted. -/
def «a_region_allocation_keeps_its_region_when_published».«replaced_2» : Prog where
  slots := 1
  roots := 4
  views := [false, false, false]
  joins := []
  under := fun
    | 0 => [⟨1, [], false⟩]
    | 1 => [⟨2, [], false⟩]
    | 2 => [⟨3, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨1, [], false⟩]
    | _ => []
  base := fun
    | 1 => some (0, ⟨[], false⟩)
    | _ => none
  sole := fun p => [⟨0, [], false⟩].contains p
  tracked := [⟨0, [], false⟩]
  cells := [.pair ⟨0, [], false⟩ none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.define 4], none, false⟩,
    ], .other [] [⟨1, [], []⟩, ⟨2, [], []⟩]⟩,
    ⟨[
      ⟨[.consume 4, .write 0], none, false⟩,
      ⟨[.write 0], none, false⟩,
      ⟨[.use 0, .drop 0, .write 1], none, false⟩,
      ⟨[.dead 0], none, false⟩,
    ], .other [] []⟩,
    ⟨[
      ⟨[.write 1], none, false⟩,
      ⟨[.dead 0], none, false⟩,
    ], .other [] []⟩,
  ]
  owned := [4]
  nulls := [7]

/-- `solve`'s block start states. -/
def «a_region_allocation_keeps_its_region_when_published».«replaced_2».start : Nat → Option AState := table «a_region_allocation_keeps_its_region_when_published».«replaced_2» [
    some ⟨[3], [], [], [false], [], []⟩,
    some ⟨[3], [], [], [false], [], []⟩,
    some ⟨[3], [], [], [false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_region_allocation_keeps_its_region_when_published».«replaced_2».accepted : Accepted «a_region_allocation_keeps_its_region_when_published».«replaced_2» :=
  ⟨«a_region_allocation_keeps_its_region_when_published».«replaced_2».start, by decide +kernel⟩

/-- `moving_a_buffer_from_a_mut_parameter_requires_a_refill/hole`: refused at `b0`, faulting [.useAfterDrop, .danglingView]. -/
def «moving_a_buffer_from_a_mut_parameter_requires_a_refill».«hole» : Prog where
  slots := 1
  roots := 2
  views := [false]
  joins := []
  under := fun
    | 0 => [⟨1, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨1, [], false⟩]
    | 1 => [⟨0, [], false⟩]
    | _ => []
  base := fun
    | 0 => some (0, ⟨[], false⟩)
    | _ => none
  sole := fun p => [⟨0, [], false⟩].contains p
  tracked := [⟨1, [], false⟩]
  cells := [.pair ⟨1, [], false⟩ none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 0, .drop 0, .write 1], none, false⟩,
      ⟨[.dead 0], none, false⟩,
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «moving_a_buffer_from_a_mut_parameter_requires_a_refill».«hole».start : Nat → Option AState := table «moving_a_buffer_from_a_mut_parameter_requires_a_refill».«hole» [
    some ⟨[3], [], [], [false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «moving_a_buffer_from_a_mut_parameter_requires_a_refill».«hole».refused : refuses «moving_a_buffer_from_a_mut_parameter_requires_a_refill».«hole» «moving_a_buffer_from_a_mut_parameter_requires_a_refill».«hole».start 0 = true := by
  decide +kernel

set_option maxRecDepth 100000 in
theorem «moving_a_buffer_from_a_mut_parameter_requires_a_refill».«hole».rejected : ¬ Accepted «moving_a_buffer_from_a_mut_parameter_requires_a_refill».«hole» :=
  rejected_of_faults (ks := [.useAfterDrop, .danglingView]) (fuel := 40) (by decide +kernel)

/-- `moving_a_buffer_from_a_mut_parameter_requires_a_refill/refilled`: accepted. -/
def «moving_a_buffer_from_a_mut_parameter_requires_a_refill».«refilled» : Prog where
  slots := 1
  roots := 2
  views := [false]
  joins := []
  under := fun
    | 0 => [⟨1, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨1, [], false⟩]
    | 1 => [⟨0, [], false⟩]
    | _ => []
  base := fun
    | 0 => some (0, ⟨[], false⟩)
    | _ => none
  sole := fun p => [⟨0, [], false⟩].contains p
  tracked := [⟨1, [], false⟩]
  cells := [.pair ⟨1, [], false⟩ none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 0, .drop 0, .write 1], none, false⟩,
      ⟨[.write 0], none, false⟩,
      ⟨[.dead 0], none, false⟩,
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «moving_a_buffer_from_a_mut_parameter_requires_a_refill».«refilled».start : Nat → Option AState := table «moving_a_buffer_from_a_mut_parameter_requires_a_refill».«refilled» [
    some ⟨[3], [], [], [false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «moving_a_buffer_from_a_mut_parameter_requires_a_refill».«refilled».accepted : Accepted «moving_a_buffer_from_a_mut_parameter_requires_a_refill».«refilled» :=
  ⟨«moving_a_buffer_from_a_mut_parameter_requires_a_refill».«refilled».start, by decide +kernel⟩

/-- `a_failed_call_may_leave_a_region_hold_in_its_mut_argument/mut_failure_cleared`: accepted. -/
def «a_failed_call_may_leave_a_region_hold_in_its_mut_argument».«mut_failure_cleared» : Prog where
  slots := 0
  roots := 2
  views := [false, false]
  joins := []
  under := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨1, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | _ => []
  base := fun
    | 0 => some (0, ⟨[], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := []
  cells := []
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.use 0, .write 0], (some 1), false⟩,
      ⟨[.write 0], none, false⟩,
    ], .other [] []⟩,
    ⟨[
      ⟨[.write 0], none, false⟩,
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «a_failed_call_may_leave_a_region_hold_in_its_mut_argument».«mut_failure_cleared».start : Nat → Option AState := table «a_failed_call_may_leave_a_region_hold_in_its_mut_argument».«mut_failure_cleared» [
    some ⟨[], [], [], [], [], []⟩,
    some ⟨[], [], [], [], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_failed_call_may_leave_a_region_hold_in_its_mut_argument».«mut_failure_cleared».accepted : Accepted «a_failed_call_may_leave_a_region_hold_in_its_mut_argument».«mut_failure_cleared» :=
  ⟨«a_failed_call_may_leave_a_region_hold_in_its_mut_argument».«mut_failure_cleared».start, by decide +kernel⟩

/-- `a_region_anchor_does_not_publish_a_whole_lend/frozen`: accepted. -/
def «a_region_anchor_does_not_publish_a_whole_lend».«frozen» : Prog where
  slots := 0
  roots := 3
  views := [false, false, false]
  joins := []
  under := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨1, [], false⟩]
    | 2 => [⟨2, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨1, [], false⟩]
    | _ => []
  base := fun
    | 0 => some (0, ⟨[], false⟩)
    | 1 => some (1, ⟨[], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := [⟨1, [], false⟩]
  cells := [.pair ⟨1, [], false⟩ none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.use 1, .drop 1, .write 0], none, false⟩,
      ⟨[.write 1], none, false⟩,
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «a_region_anchor_does_not_publish_a_whole_lend».«frozen».start : Nat → Option AState := table «a_region_anchor_does_not_publish_a_whole_lend».«frozen» [
    some ⟨[3], [], [], [false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_region_anchor_does_not_publish_a_whole_lend».«frozen».accepted : Accepted «a_region_anchor_does_not_publish_a_whole_lend».«frozen» :=
  ⟨«a_region_anchor_does_not_publish_a_whole_lend».«frozen».start, by decide +kernel⟩

/-- `refilling_the_result_removes_its_holder_dependency/replaced_lend`: accepted. -/
def «refilling_the_result_removes_its_holder_dependency».«replaced_lend» : Prog where
  slots := 0
  roots := 3
  views := [false, false, false]
  joins := []
  under := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨1, [], false⟩]
    | 2 => [⟨2, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨1, [], false⟩]
    | _ => []
  base := fun
    | 0 => some (0, ⟨[], false⟩)
    | 1 => some (1, ⟨[], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := []
  cells := []
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.use 1, .write 0], none, false⟩,
      ⟨[.write 0], none, false⟩,
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «refilling_the_result_removes_its_holder_dependency».«replaced_lend».start : Nat → Option AState := table «refilling_the_result_removes_its_holder_dependency».«replaced_lend» [
    some ⟨[], [], [], [], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «refilling_the_result_removes_its_holder_dependency».«replaced_lend».accepted : Accepted «refilling_the_result_removes_its_holder_dependency».«replaced_lend» :=
  ⟨«refilling_the_result_removes_its_holder_dependency».«replaced_lend».start, by decide +kernel⟩

/-- `a_mut_call_may_preserve_the_callers_region_hold/anchored_mut_call`: accepted. -/
def «a_mut_call_may_preserve_the_callers_region_hold».«anchored_mut_call» : Prog where
  slots := 0
  roots := 3
  views := [false, false, false]
  joins := []
  under := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨1, [], false⟩]
    | 2 => [⟨2, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | _ => []
  base := fun
    | 0 => some (0, ⟨[], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := []
  cells := []
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.use 0, .write 0], none, false⟩,
      ⟨[.use 0, .write 0], none, false⟩,
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «a_mut_call_may_preserve_the_callers_region_hold».«anchored_mut_call».start : Nat → Option AState := table «a_mut_call_may_preserve_the_callers_region_hold».«anchored_mut_call» [
    some ⟨[], [], [], [], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_mut_call_may_preserve_the_callers_region_hold».«anchored_mut_call».accepted : Accepted «a_mut_call_may_preserve_the_callers_region_hold».«anchored_mut_call» :=
  ⟨«a_mut_call_may_preserve_the_callers_region_hold».«anchored_mut_call».start, by decide +kernel⟩

/-- `retagging_preserves_only_the_selected_payloads_region_hold/cleared_case_region`: accepted. -/
def «retagging_preserves_only_the_selected_payloads_region_hold».«cleared_case_region» : Prog where
  slots := 0
  roots := 2
  views := [false, false]
  joins := []
  under := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨1, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨0, [(1, 1, 0)], false⟩]
    | _ => []
  base := fun
    | 0 => some (0, ⟨[], false⟩)
    | 1 => some (0, ⟨[(1, 1, 0)], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := []
  cells := []
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.write 0], none, false⟩,
      ⟨[.write 1], none, false⟩,
      ⟨[.write 0], none, false⟩,
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «retagging_preserves_only_the_selected_payloads_region_hold».«cleared_case_region».start : Nat → Option AState := table «retagging_preserves_only_the_selected_payloads_region_hold».«cleared_case_region» [
    some ⟨[], [], [], [], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «retagging_preserves_only_the_selected_payloads_region_hold».«cleared_case_region».accepted : Accepted «retagging_preserves_only_the_selected_payloads_region_hold».«cleared_case_region» :=
  ⟨«retagging_preserves_only_the_selected_payloads_region_hold».«cleared_case_region».start, by decide +kernel⟩

/-- `copying_a_region_free_result_payload_does_not_keep_its_siblings_region/return_scalar_error`: accepted. -/
def «copying_a_region_free_result_payload_does_not_keep_its_siblings_region».«return_scalar_error» : Prog where
  slots := 1
  roots := 2
  views := [false]
  joins := []
  under := fun
    | 0 => [⟨1, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨1, [], false⟩]
    | 1 => [⟨0, [], false⟩]
    | 2 => [⟨0, [(1, 1, 0)], false⟩]
    | _ => []
  base := fun
    | 0 => some (0, ⟨[], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := [⟨0, [(1, 1, 0)], false⟩]
  cells := [.pair ⟨0, [(1, 1, 0)], false⟩ none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.define 1], none, false⟩,
      ⟨[.write 1], none, false⟩,
      ⟨[.use 1], none, false⟩,
    ], .other [] [⟨1, [], []⟩, ⟨2, [], []⟩]⟩,
    ⟨[
      ⟨[.use 2, .write 0], none, false⟩,
      ⟨[.consume 1], none, false⟩,
    ], .other [] []⟩,
    ⟨[
      ⟨[.consume 1], none, false⟩,
    ], .other [] []⟩,
  ]
  owned := [1]
  nulls := []

/-- `solve`'s block start states. -/
def «copying_a_region_free_result_payload_does_not_keep_its_siblings_region».«return_scalar_error».start : Nat → Option AState := table «copying_a_region_free_result_payload_does_not_keep_its_siblings_region».«return_scalar_error» [
    some ⟨[3], [], [], [false], [], []⟩,
    some ⟨[3], [], [], [false], [], []⟩,
    some ⟨[3], [], [], [false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «copying_a_region_free_result_payload_does_not_keep_its_siblings_region».«return_scalar_error».accepted : Accepted «copying_a_region_free_result_payload_does_not_keep_its_siblings_region».«return_scalar_error» :=
  ⟨«copying_a_region_free_result_payload_does_not_keep_its_siblings_region».«return_scalar_error».start, by decide +kernel⟩

/-- `copying_a_region_free_result_payload_does_not_keep_its_siblings_region/return_labelled_error`: accepted. -/
def «copying_a_region_free_result_payload_does_not_keep_its_siblings_region».«return_labelled_error» : Prog where
  slots := 1
  roots := 2
  views := [false]
  joins := []
  under := fun
    | 0 => [⟨1, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨1, [], false⟩]
    | 1 => [⟨0, [], false⟩]
    | 2 => [⟨0, [(1, 1, 0)], false⟩]
    | _ => []
  base := fun
    | 0 => some (0, ⟨[], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := [⟨0, [(1, 1, 0)], false⟩]
  cells := [.pair ⟨0, [(1, 1, 0)], false⟩ none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.define 1], none, false⟩,
      ⟨[.write 1], none, false⟩,
      ⟨[.use 1], none, false⟩,
    ], .other [] [⟨1, [], []⟩, ⟨2, [], []⟩]⟩,
    ⟨[
      ⟨[.use 2, .drop 2, .write 0], none, false⟩,
      ⟨[.consume 1], none, false⟩,
    ], .other [] []⟩,
    ⟨[
      ⟨[.consume 1], none, false⟩,
    ], .other [] []⟩,
  ]
  owned := [1]
  nulls := []

/-- `solve`'s block start states. -/
def «copying_a_region_free_result_payload_does_not_keep_its_siblings_region».«return_labelled_error».start : Nat → Option AState := table «copying_a_region_free_result_payload_does_not_keep_its_siblings_region».«return_labelled_error» [
    some ⟨[3], [], [], [false], [], []⟩,
    some ⟨[3], [], [], [false], [], []⟩,
    some ⟨[3], [], [], [false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «copying_a_region_free_result_payload_does_not_keep_its_siblings_region».«return_labelled_error».accepted : Accepted «copying_a_region_free_result_payload_does_not_keep_its_siblings_region».«return_labelled_error» :=
  ⟨«copying_a_region_free_result_payload_does_not_keep_its_siblings_region».«return_labelled_error».start, by decide +kernel⟩

/-- `a_buffer_transfers_its_storage_and_keeps_its_region/second_install`: refused at `b1`, faulting [.doubleConsume]. -/
def «a_buffer_transfers_its_storage_and_keeps_its_region».«second_install» : Prog where
  slots := 2
  roots := 2
  views := []
  joins := []
  under := fun _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨1, [], false⟩]
    | 2 => [⟨0, [(0, 0, 0), (2, 1, 0)], false⟩]
    | 3 => [⟨1, [(0, 0, 0), (2, 1, 0)], false⟩]
    | _ => []
  base := fun _ => none
  sole := fun p => [⟨0, [], false⟩, ⟨1, [], false⟩].contains p
  tracked := []
  cells := []
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.begin 1], none, false⟩,
      ⟨[.define 1], none, false⟩,
      ⟨[.define 2], none, false⟩,
    ], .other [] [⟨1, [], []⟩, ⟨2, [], []⟩]⟩,
    ⟨[
      ⟨[.consume 2, .write 0], none, false⟩,
      ⟨[.consume 2, .write 1], none, false⟩,
      ⟨[.consume 1], none, false⟩,
      ⟨[.dead 0], none, false⟩,
      ⟨[.dead 1], none, false⟩,
    ], .other [] []⟩,
    ⟨[
      ⟨[.consume 1], none, false⟩,
      ⟨[.dead 0], none, false⟩,
      ⟨[.dead 1], none, false⟩,
    ], .other [] []⟩,
  ]
  owned := [1, 2]
  nulls := [5]

/-- `solve`'s block start states. -/
def «a_buffer_transfers_its_storage_and_keeps_its_region».«second_install».start : Nat → Option AState := table «a_buffer_transfers_its_storage_and_keeps_its_region».«second_install» [
    some ⟨[], [], [], [], [], []⟩,
    some ⟨[], [], [], [], [], []⟩,
    some ⟨[], [], [], [], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_buffer_transfers_its_storage_and_keeps_its_region».«second_install».refused : refuses «a_buffer_transfers_its_storage_and_keeps_its_region».«second_install» «a_buffer_transfers_its_storage_and_keeps_its_region».«second_install».start 1 = true := by
  decide +kernel

set_option maxRecDepth 100000 in
theorem «a_buffer_transfers_its_storage_and_keeps_its_region».«second_install».rejected : ¬ Accepted «a_buffer_transfers_its_storage_and_keeps_its_region».«second_install» :=
  rejected_of_faults (ks := [.doubleConsume]) (fuel := 40) (by decide +kernel)

/-- `a_buffer_transfers_its_storage_and_keeps_its_region/new_holder`: accepted. -/
def «a_buffer_transfers_its_storage_and_keeps_its_region».«new_holder» : Prog where
  slots := 2
  roots := 2
  views := []
  joins := []
  under := fun _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨1, [], false⟩]
    | 2 => [⟨0, [(0, 0, 0), (2, 1, 0)], false⟩]
    | 3 => [⟨1, [(0, 0, 0), (2, 1, 0)], false⟩]
    | _ => []
  base := fun _ => none
  sole := fun p => [⟨0, [], false⟩, ⟨1, [], false⟩].contains p
  tracked := [⟨0, [], false⟩]
  cells := [.pair ⟨0, [], false⟩ none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.begin 1], none, false⟩,
      ⟨[.define 1], none, false⟩,
      ⟨[.define 2], none, false⟩,
    ], .other [] [⟨1, [], []⟩, ⟨2, [], []⟩]⟩,
    ⟨[
      ⟨[.consume 2, .write 0], none, false⟩,
      ⟨[.use 0, .drop 0, .write 1], none, false⟩,
      ⟨[.use 3], none, false⟩,
      ⟨[.consume 1], none, false⟩,
      ⟨[.dead 0], none, false⟩,
      ⟨[.dead 1], none, false⟩,
    ], .other [] []⟩,
    ⟨[
      ⟨[.consume 1], none, false⟩,
      ⟨[.dead 0], none, false⟩,
      ⟨[.dead 1], none, false⟩,
    ], .other [] []⟩,
  ]
  owned := [1, 2]
  nulls := [5]

/-- `solve`'s block start states. -/
def «a_buffer_transfers_its_storage_and_keeps_its_region».«new_holder».start : Nat → Option AState := table «a_buffer_transfers_its_storage_and_keeps_its_region».«new_holder» [
    some ⟨[3], [], [], [false], [], []⟩,
    some ⟨[3], [], [], [false], [], []⟩,
    some ⟨[3], [], [], [false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_buffer_transfers_its_storage_and_keeps_its_region».«new_holder».accepted : Accepted «a_buffer_transfers_its_storage_and_keeps_its_region».«new_holder» :=
  ⟨«a_buffer_transfers_its_storage_and_keeps_its_region».«new_holder».start, by decide +kernel⟩

/-- `a_buffer_transfers_its_storage_and_keeps_its_region/moved`: refused at `b1`, faulting [.useAfterDrop, .danglingView]. -/
def «a_buffer_transfers_its_storage_and_keeps_its_region».«moved» : Prog where
  slots := 2
  roots := 2
  views := []
  joins := []
  under := fun _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨1, [], false⟩]
    | 2 => [⟨0, [(0, 0, 0), (2, 1, 0)], false⟩]
    | 3 => [⟨1, [(0, 0, 0), (2, 1, 0)], false⟩]
    | _ => []
  base := fun _ => none
  sole := fun p => [⟨0, [], false⟩, ⟨1, [], false⟩].contains p
  tracked := [⟨0, [], false⟩]
  cells := [.pair ⟨0, [], false⟩ none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.begin 1], none, false⟩,
      ⟨[.define 1], none, false⟩,
      ⟨[.define 2], none, false⟩,
    ], .other [] [⟨1, [], []⟩, ⟨2, [], []⟩]⟩,
    ⟨[
      ⟨[.consume 2, .write 0], none, false⟩,
      ⟨[.use 0, .drop 0, .write 1], none, false⟩,
      ⟨[.use 2], none, false⟩,
      ⟨[.consume 1], none, false⟩,
      ⟨[.dead 0], none, false⟩,
      ⟨[.dead 1], none, false⟩,
    ], .other [] []⟩,
    ⟨[
      ⟨[.consume 1], none, false⟩,
      ⟨[.dead 0], none, false⟩,
      ⟨[.dead 1], none, false⟩,
    ], .other [] []⟩,
  ]
  owned := [1, 2]
  nulls := [5]

/-- `solve`'s block start states. -/
def «a_buffer_transfers_its_storage_and_keeps_its_region».«moved».start : Nat → Option AState := table «a_buffer_transfers_its_storage_and_keeps_its_region».«moved» [
    some ⟨[3], [], [], [false], [], []⟩,
    some ⟨[3], [], [], [false], [], []⟩,
    some ⟨[3], [], [], [false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_buffer_transfers_its_storage_and_keeps_its_region».«moved».refused : refuses «a_buffer_transfers_its_storage_and_keeps_its_region».«moved» «a_buffer_transfers_its_storage_and_keeps_its_region».«moved».start 1 = true := by
  decide +kernel

set_option maxRecDepth 100000 in
theorem «a_buffer_transfers_its_storage_and_keeps_its_region».«moved».rejected : ¬ Accepted «a_buffer_transfers_its_storage_and_keeps_its_region».«moved» :=
  rejected_of_faults (ks := [.useAfterDrop, .danglingView]) (fuel := 40) (by decide +kernel)

/-- `a_buffer_transfers_its_storage_and_keeps_its_region/new_holder_2`: accepted. -/
def «a_buffer_transfers_its_storage_and_keeps_its_region».«new_holder_2» : Prog where
  slots := 2
  roots := 2
  views := []
  joins := []
  under := fun _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨1, [], false⟩]
    | 2 => [⟨0, [(0, 0, 0), (2, 1, 0)], false⟩]
    | 3 => [⟨1, [(0, 0, 0), (2, 1, 0)], false⟩]
    | _ => []
  base := fun _ => none
  sole := fun p => [⟨0, [], false⟩, ⟨1, [], false⟩].contains p
  tracked := [⟨0, [], false⟩]
  cells := [.pair ⟨0, [], false⟩ none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.begin 1], none, false⟩,
      ⟨[.define 1], none, false⟩,
      ⟨[.define 2], none, false⟩,
    ], .other [] [⟨1, [], []⟩, ⟨2, [], []⟩]⟩,
    ⟨[
      ⟨[.consume 2, .write 0], none, false⟩,
      ⟨[.use 0, .drop 0, .write 1], none, false⟩,
      ⟨[.use 3], none, false⟩,
      ⟨[.consume 1], none, false⟩,
      ⟨[.dead 0], none, false⟩,
      ⟨[.dead 1], none, false⟩,
    ], .other [] []⟩,
    ⟨[
      ⟨[.consume 1], none, false⟩,
      ⟨[.dead 0], none, false⟩,
      ⟨[.dead 1], none, false⟩,
    ], .other [] []⟩,
  ]
  owned := [1, 2]
  nulls := [5]

/-- `solve`'s block start states. -/
def «a_buffer_transfers_its_storage_and_keeps_its_region».«new_holder_2».start : Nat → Option AState := table «a_buffer_transfers_its_storage_and_keeps_its_region».«new_holder_2» [
    some ⟨[3], [], [], [false], [], []⟩,
    some ⟨[3], [], [], [false], [], []⟩,
    some ⟨[3], [], [], [false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_buffer_transfers_its_storage_and_keeps_its_region».«new_holder_2».accepted : Accepted «a_buffer_transfers_its_storage_and_keeps_its_region».«new_holder_2» :=
  ⟨«a_buffer_transfers_its_storage_and_keeps_its_region».«new_holder_2».start, by decide +kernel⟩

/-- `a_buffer_transfers_its_storage_and_keeps_its_region/moved_2`: refused at `b1`, faulting [.useAfterDrop, .danglingView]. -/
def «a_buffer_transfers_its_storage_and_keeps_its_region».«moved_2» : Prog where
  slots := 2
  roots := 2
  views := []
  joins := []
  under := fun _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨1, [], false⟩]
    | 2 => [⟨0, [(0, 0, 0), (2, 1, 0)], false⟩]
    | 3 => [⟨1, [(0, 0, 0), (2, 1, 0)], false⟩]
    | _ => []
  base := fun _ => none
  sole := fun p => [⟨0, [], false⟩, ⟨1, [], false⟩].contains p
  tracked := [⟨0, [], false⟩]
  cells := [.pair ⟨0, [], false⟩ none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.begin 1], none, false⟩,
      ⟨[.define 1], none, false⟩,
      ⟨[.define 2], none, false⟩,
    ], .other [] [⟨1, [], []⟩, ⟨2, [], []⟩]⟩,
    ⟨[
      ⟨[.consume 2, .write 0], none, false⟩,
      ⟨[.use 0, .drop 0, .write 1], none, false⟩,
      ⟨[.use 2], none, false⟩,
      ⟨[.consume 1], none, false⟩,
      ⟨[.dead 0], none, false⟩,
      ⟨[.dead 1], none, false⟩,
    ], .other [] []⟩,
    ⟨[
      ⟨[.consume 1], none, false⟩,
      ⟨[.dead 0], none, false⟩,
      ⟨[.dead 1], none, false⟩,
    ], .other [] []⟩,
  ]
  owned := [1, 2]
  nulls := [5]

/-- `solve`'s block start states. -/
def «a_buffer_transfers_its_storage_and_keeps_its_region».«moved_2».start : Nat → Option AState := table «a_buffer_transfers_its_storage_and_keeps_its_region».«moved_2» [
    some ⟨[3], [], [], [false], [], []⟩,
    some ⟨[3], [], [], [false], [], []⟩,
    some ⟨[3], [], [], [false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_buffer_transfers_its_storage_and_keeps_its_region».«moved_2».refused : refuses «a_buffer_transfers_its_storage_and_keeps_its_region».«moved_2» «a_buffer_transfers_its_storage_and_keeps_its_region».«moved_2».start 1 = true := by
  decide +kernel

set_option maxRecDepth 100000 in
theorem «a_buffer_transfers_its_storage_and_keeps_its_region».«moved_2».rejected : ¬ Accepted «a_buffer_transfers_its_storage_and_keeps_its_region».«moved_2» :=
  rejected_of_faults (ks := [.useAfterDrop, .danglingView]) (fuel := 40) (by decide +kernel)

/-- `forwarding_a_spilled_region_requires_its_actual_anchor/forward_region`: accepted. -/
def «forwarding_a_spilled_region_requires_its_actual_anchor».«forward_region» : Prog where
  slots := 1
  roots := 4
  views := [false, false, false]
  joins := []
  under := fun
    | 0 => [⟨1, [], false⟩]
    | 1 => [⟨2, [], false⟩]
    | 2 => [⟨3, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨1, [], false⟩]
    | _ => []
  base := fun
    | 1 => some (0, ⟨[], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := []
  cells := []
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.write 0], none, false⟩,
      ⟨[.use 0], none, false⟩,
      ⟨[.write 1], none, false⟩,
      ⟨[.dead 0], none, false⟩,
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «forwarding_a_spilled_region_requires_its_actual_anchor».«forward_region».start : Nat → Option AState := table «forwarding_a_spilled_region_requires_its_actual_anchor».«forward_region» [
    some ⟨[], [], [], [], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «forwarding_a_spilled_region_requires_its_actual_anchor».«forward_region».accepted : Accepted «forwarding_a_spilled_region_requires_its_actual_anchor».«forward_region» :=
  ⟨«forwarding_a_spilled_region_requires_its_actual_anchor».«forward_region».start, by decide +kernel⟩

/-- `forwarding_a_spilled_region_requires_its_actual_anchor/forward_region_2`: accepted. -/
def «forwarding_a_spilled_region_requires_its_actual_anchor».«forward_region_2» : Prog where
  slots := 1
  roots := 4
  views := [false, false, false]
  joins := []
  under := fun
    | 0 => [⟨1, [], false⟩]
    | 1 => [⟨2, [], false⟩]
    | 2 => [⟨3, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨1, [], false⟩]
    | _ => []
  base := fun
    | 1 => some (0, ⟨[], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := []
  cells := []
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.write 0], none, false⟩,
      ⟨[.write 0], none, false⟩,
      ⟨[.use 0], none, false⟩,
      ⟨[.write 1], none, false⟩,
      ⟨[.dead 0], none, false⟩,
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «forwarding_a_spilled_region_requires_its_actual_anchor».«forward_region_2».start : Nat → Option AState := table «forwarding_a_spilled_region_requires_its_actual_anchor».«forward_region_2» [
    some ⟨[], [], [], [], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «forwarding_a_spilled_region_requires_its_actual_anchor».«forward_region_2».accepted : Accepted «forwarding_a_spilled_region_requires_its_actual_anchor».«forward_region_2» :=
  ⟨«forwarding_a_spilled_region_requires_its_actual_anchor».«forward_region_2».start, by decide +kernel⟩

/-- `a_region_result_field_only_publishes_the_declared_hold/left_field`: accepted. -/
def «a_region_result_field_only_publishes_the_declared_hold».«left_field» : Prog where
  slots := 0
  roots := 2
  views := [false, false]
  joins := []
  under := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨1, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [(0, 0, 0)], false⟩]
    | 1 => [⟨0, [(0, 1, 0)], false⟩]
    | _ => []
  base := fun
    | 0 => some (0, ⟨[(0, 0, 0)], false⟩)
    | 1 => some (0, ⟨[(0, 1, 0)], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := []
  cells := []
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.write 0], none, false⟩,
      ⟨[.write 1], none, false⟩,
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «a_region_result_field_only_publishes_the_declared_hold».«left_field».start : Nat → Option AState := table «a_region_result_field_only_publishes_the_declared_hold».«left_field» [
    some ⟨[], [], [], [], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_region_result_field_only_publishes_the_declared_hold».«left_field».accepted : Accepted «a_region_result_field_only_publishes_the_declared_hold».«left_field» :=
  ⟨«a_region_result_field_only_publishes_the_declared_hold».«left_field».start, by decide +kernel⟩

/-- `captured_pointer_permissions_follow_the_word_through_a_join/mut_capture`: accepted. -/
def «captured_pointer_permissions_follow_the_word_through_a_join».«mut_capture» : Prog where
  slots := 0
  roots := 1
  views := [false]
  joins := []
  under := fun
    | 0 => [⟨0, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [(0, 0, 0)], false⟩]
    | _ => []
  base := fun
    | 0 => some (0, ⟨[(0, 0, 0)], false⟩)
    | 1 => some (2, ⟨[], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := []
  cells := []
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.use 0], none, false⟩,
    ], .other [] [⟨1, [(2, .none)], []⟩]⟩,
    ⟨[
      ⟨[.write 1], none, false⟩,
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «captured_pointer_permissions_follow_the_word_through_a_join».«mut_capture».start : Nat → Option AState := table «captured_pointer_permissions_follow_the_word_through_a_join».«mut_capture» [
    some ⟨[], [], [], [], [], []⟩,
    some ⟨[], [], [], [], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «captured_pointer_permissions_follow_the_word_through_a_join».«mut_capture».accepted : Accepted «captured_pointer_permissions_follow_the_word_through_a_join».«mut_capture» :=
  ⟨«captured_pointer_permissions_follow_the_word_through_a_join».«mut_capture».start, by decide +kernel⟩

/-- `forwarding_a_parameter_buffer_requires_its_region_witness/actual_region`: accepted. -/
def «forwarding_a_parameter_buffer_requires_its_region_witness».«actual_region» : Prog where
  slots := 0
  roots := 3
  views := [false, false, false]
  joins := []
  under := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨1, [], false⟩]
    | 2 => [⟨2, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨2, [], false⟩]
    | 1 => [⟨0, [], false⟩]
    | _ => []
  base := fun
    | 0 => some (2, ⟨[], false⟩)
    | 1 => some (0, ⟨[], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := [⟨2, [], false⟩]
  cells := [.pair ⟨2, [], false⟩ none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.use 0, .drop 0, .write 1], none, false⟩,
      ⟨[.write 0], none, false⟩,
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «forwarding_a_parameter_buffer_requires_its_region_witness».«actual_region».start : Nat → Option AState := table «forwarding_a_parameter_buffer_requires_its_region_witness».«actual_region» [
    some ⟨[3], [], [], [false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «forwarding_a_parameter_buffer_requires_its_region_witness».«actual_region».accepted : Accepted «forwarding_a_parameter_buffer_requires_its_region_witness».«actual_region» :=
  ⟨«forwarding_a_parameter_buffer_requires_its_region_witness».«actual_region».start, by decide +kernel⟩

/-- `forwarding_a_parameter_buffer_requires_its_region_witness/other_region`: accepted. `wf::module` refuses it beside the analysis: f0: b1: the argument holds storage from a different region witness -/
def «forwarding_a_parameter_buffer_requires_its_region_witness».«other_region» : Prog where
  slots := 0
  roots := 3
  views := [false, false, false]
  joins := []
  under := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨1, [], false⟩]
    | 2 => [⟨2, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨2, [], false⟩]
    | 1 => [⟨0, [], false⟩]
    | _ => []
  base := fun
    | 0 => some (2, ⟨[], false⟩)
    | 1 => some (0, ⟨[], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := [⟨2, [], false⟩]
  cells := [.pair ⟨2, [], false⟩ none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.use 0, .drop 0, .write 1], none, false⟩,
      ⟨[.write 0], none, false⟩,
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «forwarding_a_parameter_buffer_requires_its_region_witness».«other_region».start : Nat → Option AState := table «forwarding_a_parameter_buffer_requires_its_region_witness».«other_region» [
    some ⟨[3], [], [], [false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «forwarding_a_parameter_buffer_requires_its_region_witness».«other_region».accepted : Accepted «forwarding_a_parameter_buffer_requires_its_region_witness».«other_region» :=
  ⟨«forwarding_a_parameter_buffer_requires_its_region_witness».«other_region».start, by decide +kernel⟩

/-- `copying_a_nested_locator_requires_its_region_at_exit/anchored_locator`: accepted. -/
def «copying_a_nested_locator_requires_its_region_at_exit».«anchored_locator» : Prog where
  slots := 1
  roots := 5
  views := [false, false, false, false]
  joins := []
  under := fun
    | 0 => [⟨1, [], false⟩]
    | 1 => [⟨2, [], false⟩]
    | 2 => [⟨3, [], false⟩]
    | 3 => [⟨4, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨1, [], false⟩]
    | 1 => [⟨2, [], false⟩]
    | 2 => [⟨0, [], false⟩]
    | _ => []
  base := fun
    | 0 => some (0, ⟨[], false⟩)
    | 1 => some (1, ⟨[], false⟩)
    | _ => none
  sole := fun p => [⟨0, [], false⟩].contains p
  tracked := []
  cells := []
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .write 2], none, false⟩,
      ⟨[.use 2, .write 0], none, false⟩,
      ⟨[.dead 0], none, false⟩,
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «copying_a_nested_locator_requires_its_region_at_exit».«anchored_locator».start : Nat → Option AState := table «copying_a_nested_locator_requires_its_region_at_exit».«anchored_locator» [
    some ⟨[], [], [], [], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «copying_a_nested_locator_requires_its_region_at_exit».«anchored_locator».accepted : Accepted «copying_a_nested_locator_requires_its_region_at_exit».«anchored_locator» :=
  ⟨«copying_a_nested_locator_requires_its_region_at_exit».«anchored_locator».start, by decide +kernel⟩

/-- `a_lend_copy_of_a_view_is_shared_until_it_is_refilled/replaced_list`: accepted. -/
def «a_lend_copy_of_a_view_is_shared_until_it_is_refilled».«replaced_list» : Prog where
  slots := 0
  roots := 2
  views := [true, false]
  joins := []
  under := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨1, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨1, [(0, 0, 0), (2, 1, 0)], false⟩]
    | 5 => [⟨1, [(0, 0, 0)], false⟩]
    | 2 => [⟨0, [], false⟩]
    | 3 => [⟨1, [], false⟩]
    | _ => []
  base := fun
    | 0 => some (1, ⟨[(0, 0, 0), (2, 1, 0)], false⟩)
    | 5 => some (1, ⟨[(0, 0, 0)], false⟩)
    | 2 => some (0, ⟨[], false⟩)
    | 3 => some (1, ⟨[], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := []
  cells := []
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.use 2, .write 3], none, false⟩,
      ⟨[.write 3], none, false⟩,
      ⟨[.use 0], none, false⟩,
    ], .other [] [⟨1, [], []⟩, ⟨2, [], []⟩]⟩,
    ⟨[
      ⟨[.use 1, .use 5], none, false⟩,
      ⟨[.write 1], none, false⟩,
    ], .other [] []⟩,
    ⟨[
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «a_lend_copy_of_a_view_is_shared_until_it_is_refilled».«replaced_list».start : Nat → Option AState := table «a_lend_copy_of_a_view_is_shared_until_it_is_refilled».«replaced_list» [
    some ⟨[], [], [], [], [], []⟩,
    some ⟨[], [], [], [], [], []⟩,
    some ⟨[], [], [], [], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_lend_copy_of_a_view_is_shared_until_it_is_refilled».«replaced_list».accepted : Accepted «a_lend_copy_of_a_view_is_shared_until_it_is_refilled».«replaced_list» :=
  ⟨«a_lend_copy_of_a_view_is_shared_until_it_is_refilled».«replaced_list».start, by decide +kernel⟩

/-- `a_sealed_blob_data_word_cannot_recover_write_authority/frozen_read`: accepted. -/
def «a_sealed_blob_data_word_cannot_recover_write_authority».«frozen_read» : Prog where
  slots := 0
  roots := 1
  views := [false]
  joins := []
  under := fun
    | 0 => [⟨0, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [(0, 0, 0), (2, 0, 0)], false⟩]
    | 1 => [⟨0, [(0, 0, 0), (2, 1, 0)], false⟩]
    | 5 => [⟨0, [(0, 0, 0)], false⟩]
    | _ => []
  base := fun
    | 0 => some (0, ⟨[(0, 0, 0), (2, 0, 0)], false⟩)
    | 1 => some (0, ⟨[(0, 0, 0), (2, 1, 0)], false⟩)
    | 5 => some (0, ⟨[(0, 0, 0)], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := []
  cells := []
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.use 0], none, false⟩,
      ⟨[.use 1], none, false⟩,
    ], .other [] [⟨1, [], []⟩, ⟨2, [], []⟩]⟩,
    ⟨[
      ⟨[.use 2, .use 5], none, false⟩,
    ], .other [] []⟩,
    ⟨[
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «a_sealed_blob_data_word_cannot_recover_write_authority».«frozen_read».start : Nat → Option AState := table «a_sealed_blob_data_word_cannot_recover_write_authority».«frozen_read» [
    some ⟨[], [], [], [], [], []⟩,
    some ⟨[], [], [], [], [], []⟩,
    some ⟨[], [], [], [], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_sealed_blob_data_word_cannot_recover_write_authority».«frozen_read».accepted : Accepted «a_sealed_blob_data_word_cannot_recover_write_authority».«frozen_read» :=
  ⟨«a_sealed_blob_data_word_cannot_recover_write_authority».«frozen_read».start, by decide +kernel⟩

/-- `a_sealed_blob_data_word_cannot_recover_write_authority/buffer_write`: accepted. -/
def «a_sealed_blob_data_word_cannot_recover_write_authority».«buffer_write» : Prog where
  slots := 0
  roots := 1
  views := [false]
  joins := []
  under := fun
    | 0 => [⟨0, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [(0, 0, 0), (2, 0, 0)], false⟩]
    | 1 => [⟨0, [(0, 0, 0), (2, 1, 0)], false⟩]
    | 5 => [⟨0, [(0, 0, 0)], false⟩]
    | _ => []
  base := fun
    | 0 => some (0, ⟨[(0, 0, 0), (2, 0, 0)], false⟩)
    | 1 => some (0, ⟨[(0, 0, 0), (2, 1, 0)], false⟩)
    | 5 => some (0, ⟨[(0, 0, 0)], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := []
  cells := []
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.use 0], none, false⟩,
      ⟨[.use 1], none, false⟩,
    ], .other [] [⟨1, [], []⟩, ⟨2, [], []⟩]⟩,
    ⟨[
      ⟨[.use 2, .use 5], none, false⟩,
      ⟨[.write 2], none, false⟩,
    ], .other [] []⟩,
    ⟨[
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «a_sealed_blob_data_word_cannot_recover_write_authority».«buffer_write».start : Nat → Option AState := table «a_sealed_blob_data_word_cannot_recover_write_authority».«buffer_write» [
    some ⟨[], [], [], [], [], []⟩,
    some ⟨[], [], [], [], [], []⟩,
    some ⟨[], [], [], [], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_sealed_blob_data_word_cannot_recover_write_authority».«buffer_write».accepted : Accepted «a_sealed_blob_data_word_cannot_recover_write_authority».«buffer_write» :=
  ⟨«a_sealed_blob_data_word_cannot_recover_write_authority».«buffer_write».start, by decide +kernel⟩

/-- `ownership_refuses_to_drop_a_copy_of_a_view_payload/view_payload_copy`: refused at `b1`: a view-derived place's drop. -/
def «ownership_refuses_to_drop_a_copy_of_a_view_payload».«view_payload_copy» : Prog where
  slots := 2
  roots := 3
  views := [true]
  joins := []
  under := fun
    | 0 => [⟨2, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨2, [], false⟩]
    | 1 => [⟨2, [(1, 1, 0)], false⟩]
    | 2 => [⟨2, [(1, 1, 0)], false⟩]
    | 3 => [⟨0, [], false⟩]
    | 4 => [⟨1, [], false⟩]
    | 5 => [⟨0, [], false⟩]
    | _ => []
  base := fun
    | 0 => some (0, ⟨[], false⟩)
    | 1 => some (0, ⟨[(1, 1, 0)], false⟩)
    | 2 => some (0, ⟨[(1, 1, 0)], false⟩)
    | _ => none
  sole := fun p => [⟨0, [], false⟩].contains p
  tracked := [⟨0, [], false⟩]
  cells := [.pair ⟨0, [], false⟩ none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.use 0], none, false⟩,
    ], .other [] [⟨1, [], []⟩, ⟨3, [], []⟩]⟩,
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 2, .write 3, .derive 3 2], none, false⟩,
      ⟨[.begin 1], none, false⟩,
      ⟨[.write 4, .flag 1 (some true)], none, false⟩,
      ⟨[], (some 2), false⟩,
      ⟨[.drop 5], none, true⟩,
    ], .other [] [⟨3, [], []⟩]⟩,
    ⟨[
    ], .other [] []⟩,
    ⟨[
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «ownership_refuses_to_drop_a_copy_of_a_view_payload».«view_payload_copy».start : Nat → Option AState := table «ownership_refuses_to_drop_a_copy_of_a_view_payload».«view_payload_copy» [
    some ⟨[3], [], [], [false], [], []⟩,
    some ⟨[3], [], [], [false], [], []⟩,
    some ⟨[3], [], [], [true], [], []⟩,
    some ⟨[15], [], [], [true], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «ownership_refuses_to_drop_a_copy_of_a_view_payload».«view_payload_copy».refused : refuses «ownership_refuses_to_drop_a_copy_of_a_view_payload».«view_payload_copy» «ownership_refuses_to_drop_a_copy_of_a_view_payload».«view_payload_copy».start 1 = true := by
  decide +kernel

/-- `ownership_refuses_to_drop_a_copy_of_a_view_payload/view_payload_copy_2`: refused at `b2`: a view-derived place's drop. -/
def «ownership_refuses_to_drop_a_copy_of_a_view_payload».«view_payload_copy_2» : Prog where
  slots := 2
  roots := 3
  views := [true]
  joins := []
  under := fun
    | 0 => [⟨2, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨2, [], false⟩]
    | 1 => [⟨2, [(1, 1, 0)], false⟩]
    | 2 => [⟨2, [(1, 1, 0)], false⟩]
    | 3 => [⟨0, [], false⟩]
    | 4 => [⟨1, [], false⟩]
    | 5 => [⟨0, [], false⟩]
    | _ => []
  base := fun
    | 0 => some (0, ⟨[], false⟩)
    | 1 => some (0, ⟨[(1, 1, 0)], false⟩)
    | 2 => some (0, ⟨[(1, 1, 0)], false⟩)
    | _ => none
  sole := fun p => [⟨0, [], false⟩].contains p
  tracked := [⟨0, [], false⟩]
  cells := [.pair ⟨0, [], false⟩ none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.use 0], none, false⟩,
    ], .other [] [⟨1, [], []⟩, ⟨3, [], []⟩]⟩,
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 2, .write 3, .derive 3 2], none, false⟩,
      ⟨[.begin 1], none, false⟩,
      ⟨[.write 4, .flag 1 (some true)], none, false⟩,
      ⟨[], (some 2), false⟩,
    ], .other [] [⟨3, [], []⟩]⟩,
    ⟨[
      ⟨[.drop 5], none, true⟩,
    ], .other [] []⟩,
    ⟨[
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «ownership_refuses_to_drop_a_copy_of_a_view_payload».«view_payload_copy_2».start : Nat → Option AState := table «ownership_refuses_to_drop_a_copy_of_a_view_payload».«view_payload_copy_2» [
    some ⟨[3], [], [], [false], [], []⟩,
    some ⟨[3], [], [], [false], [], []⟩,
    some ⟨[3], [], [], [true], [], []⟩,
    some ⟨[3], [], [], [true], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «ownership_refuses_to_drop_a_copy_of_a_view_payload».«view_payload_copy_2».refused : refuses «ownership_refuses_to_drop_a_copy_of_a_view_payload».«view_payload_copy_2» «ownership_refuses_to_drop_a_copy_of_a_view_payload».«view_payload_copy_2».start 2 = true := by
  decide +kernel

/-- `ownership_refuses_to_drop_a_copy_of_a_view_payload/view_payload_copy_3`: refused at `b1`: a view-derived place's drop. -/
def «ownership_refuses_to_drop_a_copy_of_a_view_payload».«view_payload_copy_3» : Prog where
  slots := 2
  roots := 3
  views := [true]
  joins := []
  under := fun
    | 0 => [⟨2, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨2, [], false⟩]
    | 1 => [⟨2, [(1, 1, 0)], false⟩]
    | 2 => [⟨2, [(1, 1, 0)], false⟩]
    | 3 => [⟨0, [], false⟩]
    | 4 => [⟨1, [], false⟩]
    | 5 => [⟨0, [], false⟩]
    | _ => []
  base := fun
    | 0 => some (0, ⟨[], false⟩)
    | 1 => some (0, ⟨[(1, 1, 0)], false⟩)
    | 2 => some (0, ⟨[(1, 1, 0)], false⟩)
    | _ => none
  sole := fun p => [⟨0, [], false⟩].contains p
  tracked := [⟨0, [], false⟩]
  cells := [.pair ⟨0, [], false⟩ none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.use 0], none, false⟩,
    ], .other [] [⟨1, [], []⟩, ⟨3, [], []⟩]⟩,
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 2, .write 3, .derive 3 2], none, false⟩,
      ⟨[.begin 1], none, false⟩,
      ⟨[.write 4, .flag 1 (some true)], none, false⟩,
      ⟨[], (some 2), false⟩,
      ⟨[.drop 5], none, true⟩,
    ], .other [] [⟨3, [], []⟩]⟩,
    ⟨[
      ⟨[.drop 5], none, true⟩,
    ], .other [] []⟩,
    ⟨[
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «ownership_refuses_to_drop_a_copy_of_a_view_payload».«view_payload_copy_3».start : Nat → Option AState := table «ownership_refuses_to_drop_a_copy_of_a_view_payload».«view_payload_copy_3» [
    some ⟨[3], [], [], [false], [], []⟩,
    some ⟨[3], [], [], [false], [], []⟩,
    some ⟨[3], [], [], [true], [], []⟩,
    some ⟨[15], [], [], [true], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «ownership_refuses_to_drop_a_copy_of_a_view_payload».«view_payload_copy_3».refused : refuses «ownership_refuses_to_drop_a_copy_of_a_view_payload».«view_payload_copy_3» «ownership_refuses_to_drop_a_copy_of_a_view_payload».«view_payload_copy_3».start 1 = true := by
  decide +kernel

/-- `ownership_refuses_to_drop_a_view_parameters_place/dropped`: refused at `b1`, faulting [.viewDrop]. -/
def «ownership_refuses_to_drop_a_view_parameters_place».«dropped» : Prog where
  slots := 0
  roots := 1
  views := [true]
  joins := []
  under := fun
    | 0 => [⟨0, [], false⟩]
    | 2 => [⟨0, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨0, [], false⟩]
    | _ => []
  base := fun
    | 0 => some (0, ⟨[], false⟩)
    | 1 => some (2, ⟨[], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := [⟨0, [], false⟩]
  cells := [.pair ⟨0, [], false⟩ none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
    ], .other [] [⟨1, [(2, .ptr 0 ⟨[], false⟩)], []⟩]⟩,
    ⟨[
      ⟨[.drop 1], none, true⟩,
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «ownership_refuses_to_drop_a_view_parameters_place».«dropped».start : Nat → Option AState := table «ownership_refuses_to_drop_a_view_parameters_place».«dropped» [
    some ⟨[3], [], [], [false], [], []⟩,
    some ⟨[3], [], [], [false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «ownership_refuses_to_drop_a_view_parameters_place».«dropped».refused : refuses «ownership_refuses_to_drop_a_view_parameters_place».«dropped» «ownership_refuses_to_drop_a_view_parameters_place».«dropped».start 1 = true := by
  decide +kernel

set_option maxRecDepth 100000 in
theorem «ownership_refuses_to_drop_a_view_parameters_place».«dropped».rejected : ¬ Accepted «ownership_refuses_to_drop_a_view_parameters_place».«dropped» :=
  rejected_of_faults (ks := [.viewDrop]) (fuel := 40) (by decide +kernel)

/-- `ownership_refuses_to_drop_a_view_parameters_place/taken`: accepted. -/
def «ownership_refuses_to_drop_a_view_parameters_place».«taken» : Prog where
  slots := 0
  roots := 1
  views := [false]
  joins := []
  under := fun
    | 0 => [⟨0, [], false⟩]
    | 2 => [⟨0, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨0, [], false⟩]
    | _ => []
  base := fun
    | 0 => some (0, ⟨[], false⟩)
    | 1 => some (2, ⟨[], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := [⟨0, [], false⟩]
  cells := [.pair ⟨0, [], false⟩ none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
    ], .other [] [⟨1, [(2, .ptr 0 ⟨[], false⟩)], []⟩]⟩,
    ⟨[
      ⟨[.drop 1], none, true⟩,
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «ownership_refuses_to_drop_a_view_parameters_place».«taken».start : Nat → Option AState := table «ownership_refuses_to_drop_a_view_parameters_place».«taken» [
    some ⟨[3], [], [], [false], [], []⟩,
    some ⟨[3], [], [], [false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «ownership_refuses_to_drop_a_view_parameters_place».«taken».accepted : Accepted «ownership_refuses_to_drop_a_view_parameters_place».«taken» :=
  ⟨«ownership_refuses_to_drop_a_view_parameters_place».«taken».start, by decide +kernel⟩

/-- `a_drop_through_a_join_follows_the_flag_of_the_join_moved_into_it/moved`: accepted. -/
def «a_drop_through_a_join_follows_the_flag_of_the_join_moved_into_it».«moved» : Prog where
  slots := 4
  roots := 6
  views := [false, false]
  joins := [4, 6]
  under := fun
    | 0 => [⟨4, [], false⟩]
    | 1 => [⟨5, [], false⟩]
    | 4 => [⟨0, [], false⟩, ⟨1, [], false⟩]
    | 6 => [⟨0, [], false⟩, ⟨1, [], false⟩, ⟨2, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨5, [], false⟩]
    | 2 => [⟨1, [], false⟩]
    | 3 => [⟨2, [], false⟩]
    | 4 => [⟨0, [], false⟩, ⟨1, [], false⟩]
    | 5 => [⟨0, [], false⟩, ⟨1, [], false⟩, ⟨2, [], false⟩]
    | 6 => [⟨3, [], false⟩]
    | _ => []
  base := fun
    | 1 => some (1, ⟨[], false⟩)
    | 4 => some (4, ⟨[], false⟩)
    | 5 => some (6, ⟨[], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := [⟨5, [], false⟩, ⟨0, [], false⟩, ⟨1, [], false⟩, ⟨2, [], false⟩, ⟨7, [], false⟩, ⟨6, [], false⟩]
  cells := [.pair ⟨5, [], false⟩ none,
    .pair ⟨0, [], false⟩ none,
    .pair ⟨1, [], false⟩ none,
    .pair ⟨2, [], false⟩ none,
    .pair ⟨7, [], false⟩ none,
    .pair ⟨6, [], false⟩ none,
    .pair ⟨6, [], false⟩ (some 3),
    .pair ⟨0, [], false⟩ (some 3),
    .pair ⟨1, [], false⟩ (some 3),
    .bind ⟨0, [], false⟩ ⟨7, [], false⟩ 1 none,
    .bind ⟨0, [], false⟩ ⟨7, [], false⟩ 7 (some 3),
    .bind ⟨0, [], false⟩ ⟨6, [], false⟩ 1 none,
    .bind ⟨0, [], false⟩ ⟨6, [], false⟩ 7 (some 3),
    .bind ⟨1, [], false⟩ ⟨7, [], false⟩ 2 none,
    .bind ⟨1, [], false⟩ ⟨7, [], false⟩ 8 (some 3),
    .bind ⟨1, [], false⟩ ⟨6, [], false⟩ 2 none,
    .bind ⟨1, [], false⟩ ⟨6, [], false⟩ 8 (some 3),
    .bind ⟨2, [], false⟩ ⟨7, [], false⟩ 3 none]
  borrows := []
  reads := [3]
  blocks := [
    ⟨[
    ], .other [] [⟨1, [], []⟩, ⟨2, [], []⟩]⟩,
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .drop 1, .write 0], none, false⟩,
    ], .other [] [⟨3, [(4, .at ⟨0, [], false⟩)], []⟩]⟩,
    ⟨[
      ⟨[.begin 1], none, false⟩,
      ⟨[.use 1, .drop 1, .write 2], none, false⟩,
    ], .other [] [⟨3, [(4, .at ⟨1, [], false⟩)], []⟩]⟩,
    ⟨[
      ⟨[.begin 3, .flag 3 none], none, false⟩,
      ⟨[.write 6, .flag 3 (some true)], none, false⟩,
    ], .other [] [⟨4, [], []⟩, ⟨5, [], []⟩]⟩,
    ⟨[
      ⟨[.write 6, .flag 3 (some false)], none, false⟩,
    ], .other [] [⟨6, [(6, .param 4)], []⟩]⟩,
    ⟨[
      ⟨[.begin 2], none, false⟩,
      ⟨[.write 3], none, false⟩,
    ], .other [] [⟨6, [(6, .at ⟨2, [], false⟩)], []⟩]⟩,
    ⟨[
      ⟨[.drop 5], none, true⟩,
      ⟨[.use 6, .fresh 0], none, false⟩,
    ], .flagBranch 0 ⟨7, [], []⟩ ⟨8, [], []⟩⟩,
    ⟨[
      ⟨[.drop 4], none, true⟩,
    ], .other [] [⟨8, [], []⟩]⟩,
    ⟨[
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «a_drop_through_a_join_follows_the_flag_of_the_join_moved_into_it».«moved».start : Nat → Option AState := table «a_drop_through_a_join_follows_the_flag_of_the_join_moved_into_it».«moved» [
    some ⟨[3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3], [], [true], [false, false, false, false, false, false], [], []⟩,
    some ⟨[3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3], [], [true], [false, false, false, false, false, false], [], []⟩,
    some ⟨[3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3], [], [true], [false, false, false, false, false, false], [], []⟩,
    some ⟨[12, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 15, 15, 3, 3, 15, 15, 3], [], [true], [false, false, false, false, false, false], [], []⟩,
    some ⟨[12, 3, 3, 3, 3, 3, 1, 1, 1, 3, 1, 15, 5, 3, 1, 15, 5, 3], [], [true], [false, false, false, false, false, false], [], []⟩,
    some ⟨[12, 3, 3, 3, 3, 3, 1, 1, 1, 3, 1, 15, 5, 3, 1, 15, 5, 3], [], [true], [false, false, false, false, false, false], [], []⟩,
    some ⟨[12, 3, 3, 3, 3, 3, 3, 3, 3, 15, 11, 15, 15, 15, 11, 15, 15, 15], [], [true], [false, false, false, false, false, false], [], []⟩,
    some ⟨[12, 15, 15, 15, 12, 15, 1, 1, 1, 15, 1, 15, 5, 15, 1, 15, 5, 15], [], [false], [false, false, false, false, false, false], [], []⟩,
    some ⟨[12, 15, 15, 15, 12, 15, 14, 15, 15, 15, 11, 15, 15, 15, 11, 15, 15, 15], [], [false], [false, false, false, false, false, false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_drop_through_a_join_follows_the_flag_of_the_join_moved_into_it».«moved».accepted : Accepted «a_drop_through_a_join_follows_the_flag_of_the_join_moved_into_it».«moved» :=
  ⟨«a_drop_through_a_join_follows_the_flag_of_the_join_moved_into_it».«moved».start, by decide +kernel⟩

/-- `a_drop_through_a_join_follows_the_flag_of_the_join_moved_into_it/kept`: refused at `b7`, faulting [.doubleDrop, .danglingView]. -/
def «a_drop_through_a_join_follows_the_flag_of_the_join_moved_into_it».«kept» : Prog where
  slots := 4
  roots := 6
  views := [false, false]
  joins := [4, 6]
  under := fun
    | 0 => [⟨4, [], false⟩]
    | 1 => [⟨5, [], false⟩]
    | 4 => [⟨0, [], false⟩, ⟨1, [], false⟩]
    | 6 => [⟨0, [], false⟩, ⟨1, [], false⟩, ⟨2, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨5, [], false⟩]
    | 2 => [⟨1, [], false⟩]
    | 3 => [⟨2, [], false⟩]
    | 4 => [⟨0, [], false⟩, ⟨1, [], false⟩]
    | 5 => [⟨0, [], false⟩, ⟨1, [], false⟩, ⟨2, [], false⟩]
    | 6 => [⟨3, [], false⟩]
    | _ => []
  base := fun
    | 1 => some (1, ⟨[], false⟩)
    | 4 => some (4, ⟨[], false⟩)
    | 5 => some (6, ⟨[], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := [⟨5, [], false⟩, ⟨0, [], false⟩, ⟨1, [], false⟩, ⟨2, [], false⟩, ⟨7, [], false⟩, ⟨6, [], false⟩]
  cells := [.pair ⟨5, [], false⟩ none,
    .pair ⟨0, [], false⟩ none,
    .pair ⟨1, [], false⟩ none,
    .pair ⟨2, [], false⟩ none,
    .pair ⟨7, [], false⟩ none,
    .pair ⟨6, [], false⟩ none,
    .pair ⟨6, [], false⟩ (some 3),
    .pair ⟨0, [], false⟩ (some 3),
    .pair ⟨1, [], false⟩ (some 3),
    .bind ⟨0, [], false⟩ ⟨7, [], false⟩ 1 none,
    .bind ⟨0, [], false⟩ ⟨7, [], false⟩ 7 (some 3),
    .bind ⟨0, [], false⟩ ⟨6, [], false⟩ 1 none,
    .bind ⟨0, [], false⟩ ⟨6, [], false⟩ 7 (some 3),
    .bind ⟨1, [], false⟩ ⟨7, [], false⟩ 2 none,
    .bind ⟨1, [], false⟩ ⟨7, [], false⟩ 8 (some 3),
    .bind ⟨1, [], false⟩ ⟨6, [], false⟩ 2 none,
    .bind ⟨1, [], false⟩ ⟨6, [], false⟩ 8 (some 3),
    .bind ⟨2, [], false⟩ ⟨7, [], false⟩ 3 none]
  borrows := []
  reads := [3]
  blocks := [
    ⟨[
    ], .other [] [⟨1, [], []⟩, ⟨2, [], []⟩]⟩,
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .drop 1, .write 0], none, false⟩,
    ], .other [] [⟨3, [(4, .at ⟨0, [], false⟩)], []⟩]⟩,
    ⟨[
      ⟨[.begin 1], none, false⟩,
      ⟨[.use 1, .drop 1, .write 2], none, false⟩,
    ], .other [] [⟨3, [(4, .at ⟨1, [], false⟩)], []⟩]⟩,
    ⟨[
      ⟨[.begin 3, .flag 3 none], none, false⟩,
      ⟨[.write 6, .flag 3 (some true)], none, false⟩,
    ], .other [] [⟨4, [], []⟩, ⟨5, [], []⟩]⟩,
    ⟨[
    ], .other [] [⟨6, [(6, .param 4)], []⟩]⟩,
    ⟨[
      ⟨[.begin 2], none, false⟩,
      ⟨[.write 3], none, false⟩,
    ], .other [] [⟨6, [(6, .at ⟨2, [], false⟩)], []⟩]⟩,
    ⟨[
      ⟨[.drop 5], none, true⟩,
      ⟨[.use 6, .fresh 0], none, false⟩,
    ], .flagBranch 0 ⟨7, [], []⟩ ⟨8, [], []⟩⟩,
    ⟨[
      ⟨[.drop 4], none, true⟩,
    ], .other [] [⟨8, [], []⟩]⟩,
    ⟨[
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «a_drop_through_a_join_follows_the_flag_of_the_join_moved_into_it».«kept».start : Nat → Option AState := table «a_drop_through_a_join_follows_the_flag_of_the_join_moved_into_it».«kept» [
    some ⟨[3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3], [], [true], [false, false, false, false, false, false], [], []⟩,
    some ⟨[3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3], [], [true], [false, false, false, false, false, false], [], []⟩,
    some ⟨[3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3], [], [true], [false, false, false, false, false, false], [], []⟩,
    some ⟨[12, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 15, 15, 3, 3, 15, 15, 3], [], [true], [false, false, false, false, false, false], [], []⟩,
    some ⟨[12, 3, 3, 3, 3, 3, 1, 1, 1, 3, 1, 15, 5, 3, 1, 15, 5, 3], [], [true], [false, false, false, false, false, false], [], []⟩,
    some ⟨[12, 3, 3, 3, 3, 3, 1, 1, 1, 3, 1, 15, 5, 3, 1, 15, 5, 3], [], [true], [false, false, false, false, false, false], [], []⟩,
    some ⟨[12, 3, 3, 3, 3, 3, 1, 1, 1, 15, 5, 15, 5, 15, 5, 15, 5, 15], [], [true], [false, false, false, false, false, false], [], []⟩,
    some ⟨[12, 15, 15, 15, 12, 15, 5, 5, 5, 15, 5, 15, 5, 15, 5, 15, 5, 15], [], [false], [false, false, false, false, false, false], [], []⟩,
    some ⟨[12, 15, 15, 15, 12, 15, 4, 5, 5, 15, 5, 15, 5, 15, 5, 15, 5, 15], [], [false], [false, false, false, false, false, false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_drop_through_a_join_follows_the_flag_of_the_join_moved_into_it».«kept».refused : refuses «a_drop_through_a_join_follows_the_flag_of_the_join_moved_into_it».«kept» «a_drop_through_a_join_follows_the_flag_of_the_join_moved_into_it».«kept».start 7 = true := by
  decide +kernel

set_option maxRecDepth 100000 in
theorem «a_drop_through_a_join_follows_the_flag_of_the_join_moved_into_it».«kept».rejected : ¬ Accepted «a_drop_through_a_join_follows_the_flag_of_the_join_moved_into_it».«kept» :=
  rejected_of_faults (ks := [.doubleDrop, .danglingView]) (fuel := 40) (by decide +kernel)

/-- `a_drop_through_a_join_reads_what_the_join_is_bound_to/bound`: refused at `b3`: a view-derived place's drop. -/
def «a_drop_through_a_join_reads_what_the_join_is_bound_to».«bound» : Prog where
  slots := 2
  roots := 5
  views := [true, false, false]
  joins := [8]
  under := fun
    | 0 => [⟨2, [], false⟩]
    | 1 => [⟨3, [], false⟩]
    | 2 => [⟨4, [], false⟩]
    | 8 => [⟨0, [], false⟩, ⟨1, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨2, [], false⟩]
    | 1 => [⟨3, [], false⟩]
    | 2 => [⟨0, [], false⟩]
    | 3 => [⟨1, [], false⟩]
    | 4 => [⟨0, [], false⟩, ⟨1, [], false⟩]
    | _ => []
  base := fun
    | 0 => some (0, ⟨[], false⟩)
    | 1 => some (1, ⟨[], false⟩)
    | 4 => some (8, ⟨[], false⟩)
    | _ => none
  sole := fun p => [⟨0, [], false⟩, ⟨1, [], false⟩].contains p
  tracked := [⟨3, [], false⟩, ⟨0, [], false⟩, ⟨1, [], false⟩, ⟨5, [], false⟩]
  cells := [.pair ⟨3, [], false⟩ none,
    .pair ⟨0, [], false⟩ none,
    .pair ⟨1, [], false⟩ none,
    .pair ⟨5, [], false⟩ none,
    .bind ⟨0, [], false⟩ ⟨5, [], false⟩ 1 none,
    .bind ⟨1, [], false⟩ ⟨5, [], false⟩ 2 none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 0, .write 2, .derive 2 0], none, false⟩,
    ], .other [] [⟨1, [], []⟩, ⟨2, [], []⟩]⟩,
    ⟨[
    ], .other [] [⟨3, [(8, .at ⟨0, [], false⟩)], []⟩]⟩,
    ⟨[
      ⟨[.begin 1], none, false⟩,
      ⟨[.use 1, .drop 1, .write 3, .derive 3 1], none, false⟩,
    ], .other [] [⟨3, [(8, .at ⟨1, [], false⟩)], []⟩]⟩,
    ⟨[
      ⟨[.drop 4], none, true⟩,
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «a_drop_through_a_join_reads_what_the_join_is_bound_to».«bound».start : Nat → Option AState := table «a_drop_through_a_join_reads_what_the_join_is_bound_to».«bound» [
    some ⟨[3, 3, 3, 3, 3, 3], [], [], [false, false, false, false], [], []⟩,
    some ⟨[3, 3, 3, 3, 3, 3], [], [], [false, true, false, true], [], []⟩,
    some ⟨[3, 3, 3, 3, 3, 3], [], [], [false, true, false, true], [], []⟩,
    some ⟨[15, 3, 3, 3, 15, 15], [], [], [false, true, false, true], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_drop_through_a_join_reads_what_the_join_is_bound_to».«bound».refused : refuses «a_drop_through_a_join_reads_what_the_join_is_bound_to».«bound» «a_drop_through_a_join_reads_what_the_join_is_bound_to».«bound».start 3 = true := by
  decide +kernel

/-- `a_drop_through_a_join_reads_what_the_join_is_bound_to/rewritten`: accepted. -/
def «a_drop_through_a_join_reads_what_the_join_is_bound_to».«rewritten» : Prog where
  slots := 2
  roots := 5
  views := [true, false, false]
  joins := [8]
  under := fun
    | 0 => [⟨2, [], false⟩]
    | 1 => [⟨3, [], false⟩]
    | 2 => [⟨4, [], false⟩]
    | 8 => [⟨0, [], false⟩, ⟨1, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨2, [], false⟩]
    | 1 => [⟨3, [], false⟩]
    | 2 => [⟨0, [], false⟩]
    | 3 => [⟨1, [], false⟩]
    | 4 => [⟨0, [], false⟩, ⟨1, [], false⟩]
    | _ => []
  base := fun
    | 0 => some (0, ⟨[], false⟩)
    | 1 => some (1, ⟨[], false⟩)
    | 4 => some (8, ⟨[], false⟩)
    | _ => none
  sole := fun p => [⟨0, [], false⟩, ⟨1, [], false⟩].contains p
  tracked := [⟨3, [], false⟩, ⟨0, [], false⟩, ⟨1, [], false⟩, ⟨5, [], false⟩]
  cells := [.pair ⟨3, [], false⟩ none,
    .pair ⟨0, [], false⟩ none,
    .pair ⟨1, [], false⟩ none,
    .pair ⟨5, [], false⟩ none,
    .bind ⟨0, [], false⟩ ⟨5, [], false⟩ 1 none,
    .bind ⟨1, [], false⟩ ⟨5, [], false⟩ 2 none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 0, .write 2, .derive 2 0], none, false⟩,
    ], .other [] [⟨1, [], []⟩, ⟨2, [], []⟩]⟩,
    ⟨[
      ⟨[.use 1, .drop 1, .write 2, .derive 2 1], none, false⟩,
    ], .other [] [⟨3, [(8, .at ⟨0, [], false⟩)], []⟩]⟩,
    ⟨[
      ⟨[.begin 1], none, false⟩,
      ⟨[.use 1, .drop 1, .write 3, .derive 3 1], none, false⟩,
    ], .other [] [⟨3, [(8, .at ⟨1, [], false⟩)], []⟩]⟩,
    ⟨[
      ⟨[.drop 4], none, true⟩,
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «a_drop_through_a_join_reads_what_the_join_is_bound_to».«rewritten».start : Nat → Option AState := table «a_drop_through_a_join_reads_what_the_join_is_bound_to».«rewritten» [
    some ⟨[3, 3, 3, 3, 3, 3], [], [], [false, false, false, false], [], []⟩,
    some ⟨[3, 3, 3, 3, 3, 3], [], [], [false, true, false, true], [], []⟩,
    some ⟨[3, 3, 3, 3, 3, 3], [], [], [false, true, false, true], [], []⟩,
    some ⟨[12, 3, 3, 3, 15, 15], [], [], [false, true, false, false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_drop_through_a_join_reads_what_the_join_is_bound_to».«rewritten».accepted : Accepted «a_drop_through_a_join_reads_what_the_join_is_bound_to».«rewritten» :=
  ⟨«a_drop_through_a_join_reads_what_the_join_is_bound_to».«rewritten».start, by decide +kernel⟩

/-- `invalidate_respects_join_binding/invalidate_unbound_join`: accepted. -/
def «invalidate_respects_join_binding».«invalidate_unbound_join» : Prog where
  slots := 4
  roots := 6
  views := [false, false]
  joins := [4]
  under := fun
    | 0 => [⟨4, [], false⟩]
    | 1 => [⟨5, [], false⟩]
    | 4 => [⟨1, [], false⟩, ⟨2, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨5, [], false⟩]
    | 2 => [⟨1, [], false⟩]
    | 3 => [⟨2, [], false⟩]
    | 4 => [⟨1, [], false⟩, ⟨2, [], false⟩]
    | 5 => [⟨3, [], false⟩]
    | _ => []
  base := fun
    | 1 => some (1, ⟨[], false⟩)
    | 4 => some (4, ⟨[], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := [⟨5, [], false⟩, ⟨1, [], false⟩, ⟨0, [], false⟩, ⟨2, [], false⟩, ⟨6, [], false⟩]
  cells := [.pair ⟨5, [], false⟩ none,
    .pair ⟨1, [], false⟩ none,
    .pair ⟨0, [], false⟩ none,
    .pair ⟨2, [], false⟩ none,
    .pair ⟨6, [], false⟩ none,
    .pair ⟨1, [], false⟩ (some 3),
    .bind ⟨1, [], false⟩ ⟨6, [], false⟩ 1 none,
    .bind ⟨1, [], false⟩ ⟨6, [], false⟩ 5 (some 3),
    .bind ⟨2, [], false⟩ ⟨6, [], false⟩ 3 none]
  borrows := [⟨[⟨1, [], false⟩], [⟨0, [], false⟩]⟩]
  reads := [3]
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .drop 1, .write 0], none, false⟩,
      ⟨[.begin 1], none, false⟩,
      ⟨[.write 2, .use 0, .lend 0], none, false⟩,
      ⟨[.begin 2], none, false⟩,
      ⟨[.write 3], none, false⟩,
      ⟨[.begin 3, .flag 3 none], none, false⟩,
    ], .other [] [⟨1, [], []⟩, ⟨2, [], []⟩]⟩,
    ⟨[
      ⟨[.write 5, .flag 3 (some true)], none, false⟩,
    ], .other [] [⟨3, [(4, .at ⟨1, [], false⟩)], []⟩]⟩,
    ⟨[
      ⟨[.write 5, .flag 3 (some false)], none, false⟩,
    ], .other [] [⟨3, [(4, .at ⟨2, [], false⟩)], []⟩]⟩,
    ⟨[
      ⟨[.use 5, .fresh 0], none, false⟩,
    ], .flagBranch 0 ⟨4, [], []⟩ ⟨5, [], []⟩⟩,
    ⟨[
      ⟨[.drop 2], none, true⟩,
    ], .other [] []⟩,
    ⟨[
      ⟨[.drop 0], none, true⟩,
      ⟨[.use 4, .drop 4, .write 1], none, false⟩,
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «invalidate_respects_join_binding».«invalidate_unbound_join».start : Nat → Option AState := table «invalidate_respects_join_binding».«invalidate_unbound_join» [
    some ⟨[3, 3, 3, 3, 3, 3, 3, 3, 3], [false], [true], [false, false, false, false, false], [], []⟩,
    some ⟨[12, 3, 3, 3, 3, 3, 3, 3, 3], [true], [true], [false, false, false, false, false], [], []⟩,
    some ⟨[12, 3, 3, 3, 3, 3, 3, 3, 3], [true], [true], [false, false, false, false, false], [], []⟩,
    some ⟨[12, 3, 3, 3, 3, 3, 15, 6, 15], [true], [true], [false, false, false, false, false], [], []⟩,
    some ⟨[12, 3, 3, 3, 3, 1, 15, 4, 15], [true], [false], [false, false, false, false, false], [], []⟩,
    some ⟨[12, 3, 3, 3, 3, 2, 15, 2, 15], [true], [false], [false, false, false, false, false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «invalidate_respects_join_binding».«invalidate_unbound_join».accepted : Accepted «invalidate_respects_join_binding».«invalidate_unbound_join» :=
  ⟨«invalidate_respects_join_binding».«invalidate_unbound_join».start, by decide +kernel⟩

/-- `invalidate_respects_join_binding/invalidate_bound_join`: refused at `b4`, faulting [.useAfterDrop, .danglingView]. -/
def «invalidate_respects_join_binding».«invalidate_bound_join» : Prog where
  slots := 4
  roots := 6
  views := [false, false]
  joins := [4]
  under := fun
    | 0 => [⟨4, [], false⟩]
    | 1 => [⟨5, [], false⟩]
    | 4 => [⟨1, [], false⟩, ⟨2, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨5, [], false⟩]
    | 2 => [⟨1, [], false⟩]
    | 3 => [⟨2, [], false⟩]
    | 4 => [⟨1, [], false⟩, ⟨2, [], false⟩]
    | 5 => [⟨3, [], false⟩]
    | _ => []
  base := fun
    | 1 => some (1, ⟨[], false⟩)
    | 4 => some (4, ⟨[], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := [⟨5, [], false⟩, ⟨0, [], false⟩, ⟨1, [], false⟩, ⟨2, [], false⟩, ⟨6, [], false⟩]
  cells := [.pair ⟨5, [], false⟩ none,
    .pair ⟨0, [], false⟩ none,
    .pair ⟨1, [], false⟩ none,
    .pair ⟨2, [], false⟩ none,
    .pair ⟨6, [], false⟩ none,
    .pair ⟨0, [], false⟩ (some 3),
    .pair ⟨1, [], false⟩ (some 3),
    .bind ⟨1, [], false⟩ ⟨6, [], false⟩ 2 none,
    .bind ⟨1, [], false⟩ ⟨6, [], false⟩ 6 (some 3),
    .bind ⟨2, [], false⟩ ⟨6, [], false⟩ 3 none]
  borrows := [⟨[⟨1, [], false⟩], [⟨0, [], false⟩]⟩]
  reads := [3]
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .drop 1, .write 0], none, false⟩,
      ⟨[.begin 1], none, false⟩,
      ⟨[.write 2, .use 0, .lend 0], none, false⟩,
      ⟨[.begin 2], none, false⟩,
      ⟨[.write 3], none, false⟩,
      ⟨[.begin 3, .flag 3 none], none, false⟩,
    ], .other [] [⟨1, [], []⟩, ⟨2, [], []⟩]⟩,
    ⟨[
      ⟨[.write 5, .flag 3 (some true)], none, false⟩,
    ], .other [] [⟨3, [(4, .at ⟨1, [], false⟩)], []⟩]⟩,
    ⟨[
      ⟨[.write 5, .flag 3 (some false)], none, false⟩,
    ], .other [] [⟨3, [(4, .at ⟨2, [], false⟩)], []⟩]⟩,
    ⟨[
      ⟨[.use 5, .fresh 0], none, false⟩,
    ], .flagBranch 0 ⟨4, [], []⟩ ⟨5, [], []⟩⟩,
    ⟨[
      ⟨[.drop 0], none, true⟩,
      ⟨[.use 4, .drop 4, .write 1], none, false⟩,
      ⟨[.drop 2], none, true⟩,
    ], .other [] []⟩,
    ⟨[
      ⟨[.drop 0], none, true⟩,
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «invalidate_respects_join_binding».«invalidate_bound_join».start : Nat → Option AState := table «invalidate_respects_join_binding».«invalidate_bound_join» [
    some ⟨[3, 3, 3, 3, 3, 3, 3, 3, 3, 3], [false], [true], [false, false, false, false, false], [], []⟩,
    some ⟨[12, 3, 3, 3, 3, 3, 3, 3, 3, 3], [true], [true], [false, false, false, false, false], [], []⟩,
    some ⟨[12, 3, 3, 3, 3, 3, 3, 3, 3, 3], [true], [true], [false, false, false, false, false], [], []⟩,
    some ⟨[12, 3, 3, 3, 3, 3, 3, 15, 6, 15], [true], [true], [false, false, false, false, false], [], []⟩,
    some ⟨[12, 3, 3, 3, 3, 1, 1, 15, 4, 15], [true], [false], [false, false, false, false, false], [], []⟩,
    some ⟨[12, 3, 3, 3, 3, 2, 2, 15, 2, 15], [true], [false], [false, false, false, false, false], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «invalidate_respects_join_binding».«invalidate_bound_join».refused : refuses «invalidate_respects_join_binding».«invalidate_bound_join» «invalidate_respects_join_binding».«invalidate_bound_join».start 4 = true := by
  decide +kernel

set_option maxRecDepth 100000 in
theorem «invalidate_respects_join_binding».«invalidate_bound_join».rejected : ¬ Accepted «invalidate_respects_join_binding».«invalidate_bound_join» :=
  rejected_of_faults (ks := [.useAfterDrop, .danglingView]) (fuel := 40) (by decide +kernel)

/-- `a_rows_borrow_words_are_proven_apart_where_they_are_filled/ro_overlap`: accepted. -/
def «a_rows_borrow_words_are_proven_apart_where_they_are_filled».«ro_overlap» : Prog where
  slots := 2
  roots := 4
  views := [false, false]
  joins := []
  under := fun
    | 0 => [⟨2, [], false⟩]
    | 1 => [⟨3, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨2, [], false⟩]
    | 1 => [⟨3, [], false⟩]
    | 2 => [⟨0, [], false⟩]
    | 3 => [⟨1, [], false⟩]
    | 4 => [⟨1, [(0, 0, 0)], false⟩]
    | 5 => [⟨1, [(0, 1, 0)], false⟩]
    | _ => []
  base := fun
    | 0 => some (0, ⟨[], false⟩)
    | 1 => some (1, ⟨[], false⟩)
    | _ => none
  sole := fun p => [⟨0, [], false⟩].contains p
  tracked := []
  cells := []
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.begin 1], none, false⟩,
      ⟨[.use 0, .write 2], none, false⟩,
      ⟨[.point 0 (.slot 0)], none, false⟩,
      ⟨[.write 4], none, false⟩,
      ⟨[.live 0, .write 5], none, false⟩,
    ], .other [] [⟨1, [], []⟩]⟩,
    ⟨[
      ⟨[.use 3], none, false⟩,
      ⟨[.dead 1], none, false⟩,
      ⟨[.dead 0], none, false⟩,
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []
  refs := [[.slot 0]]

/-- `solve`'s block start states. -/
def «a_rows_borrow_words_are_proven_apart_where_they_are_filled».«ro_overlap».start : Nat → Option AState := table «a_rows_borrow_words_are_proven_apart_where_they_are_filled».«ro_overlap» [
    some ⟨[], [], [], [], [], []⟩,
    some ⟨[], [], [], [], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_rows_borrow_words_are_proven_apart_where_they_are_filled».«ro_overlap».accepted : Accepted «a_rows_borrow_words_are_proven_apart_where_they_are_filled».«ro_overlap» :=
  ⟨«a_rows_borrow_words_are_proven_apart_where_they_are_filled».«ro_overlap».start, by decide +kernel⟩

/-- `a_rows_borrow_words_are_proven_apart_where_they_are_filled/mut_one_hop_apart`: accepted. -/
def «a_rows_borrow_words_are_proven_apart_where_they_are_filled».«mut_one_hop_apart» : Prog where
  slots := 2
  roots := 4
  views := [false, false]
  joins := []
  under := fun
    | 0 => [⟨2, [], false⟩]
    | 1 => [⟨3, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨2, [], false⟩]
    | 1 => [⟨3, [], false⟩]
    | 2 => [⟨0, [], false⟩]
    | 3 => [⟨1, [], false⟩]
    | 4 => [⟨1, [(0, 0, 0)], false⟩]
    | 5 => [⟨1, [(0, 1, 0)], false⟩]
    | _ => []
  base := fun
    | 0 => some (0, ⟨[], false⟩)
    | 1 => some (1, ⟨[], false⟩)
    | _ => none
  sole := fun p => [⟨0, [], false⟩].contains p
  tracked := []
  cells := []
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.begin 1], none, false⟩,
      ⟨[.use 0, .write 2], none, false⟩,
      ⟨[.point 0 (.slot 0)], none, false⟩,
      ⟨[.write 4], none, false⟩,
      ⟨[.live 0, .write 5], none, false⟩,
    ], .other [] [⟨1, [], []⟩]⟩,
    ⟨[
      ⟨[.use 3], none, false⟩,
      ⟨[.dead 1], none, false⟩,
      ⟨[.dead 0], none, false⟩,
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []
  refs := [[.slot 0]]

/-- `solve`'s block start states. -/
def «a_rows_borrow_words_are_proven_apart_where_they_are_filled».«mut_one_hop_apart».start : Nat → Option AState := table «a_rows_borrow_words_are_proven_apart_where_they_are_filled».«mut_one_hop_apart» [
    some ⟨[], [], [], [], [], []⟩,
    some ⟨[], [], [], [], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_rows_borrow_words_are_proven_apart_where_they_are_filled».«mut_one_hop_apart».accepted : Accepted «a_rows_borrow_words_are_proven_apart_where_they_are_filled».«mut_one_hop_apart» :=
  ⟨«a_rows_borrow_words_are_proven_apart_where_they_are_filled».«mut_one_hop_apart».start, by decide +kernel⟩

/-- `a_mut_argument_cannot_overlap_a_view_in_another_arguments_row/slice_apart`: accepted. -/
def «a_mut_argument_cannot_overlap_a_view_in_another_arguments_row».«slice_apart» : Prog where
  slots := 1
  roots := 3
  views := [false, false]
  joins := []
  under := fun
    | 0 => [⟨1, [], false⟩]
    | 1 => [⟨2, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨1, [], false⟩]
    | 1 => [⟨2, [], false⟩]
    | 2 => [⟨0, [], false⟩]
    | _ => []
  base := fun
    | 0 => some (0, ⟨[], false⟩)
    | 1 => some (1, ⟨[], false⟩)
    | _ => none
  sole := fun p => [⟨0, [], false⟩].contains p
  tracked := []
  cells := []
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .write 2], none, false⟩,
      ⟨[.use 0, .write 0, .use 2], none, false⟩,
      ⟨[.dead 0], none, false⟩,
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «a_mut_argument_cannot_overlap_a_view_in_another_arguments_row».«slice_apart».start : Nat → Option AState := table «a_mut_argument_cannot_overlap_a_view_in_another_arguments_row».«slice_apart» [
    some ⟨[], [], [], [], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_mut_argument_cannot_overlap_a_view_in_another_arguments_row».«slice_apart».accepted : Accepted «a_mut_argument_cannot_overlap_a_view_in_another_arguments_row».«slice_apart» :=
  ⟨«a_mut_argument_cannot_overlap_a_view_in_another_arguments_row».«slice_apart».start, by decide +kernel⟩

/-- `a_mut_argument_cannot_overlap_a_view_in_another_arguments_row/lend_apart`: accepted. -/
def «a_mut_argument_cannot_overlap_a_view_in_another_arguments_row».«lend_apart» : Prog where
  slots := 1
  roots := 3
  views := [false, false]
  joins := []
  under := fun
    | 0 => [⟨1, [], false⟩]
    | 1 => [⟨2, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨1, [], false⟩]
    | 1 => [⟨2, [], false⟩]
    | 2 => [⟨0, [], false⟩]
    | 3 => [⟨0, [(0, 0, 0)], false⟩]
    | _ => []
  base := fun
    | 0 => some (0, ⟨[], false⟩)
    | 1 => some (1, ⟨[], false⟩)
    | _ => none
  sole := fun p => [⟨0, [], false⟩].contains p
  tracked := []
  cells := []
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .write 3], none, false⟩,
      ⟨[.use 0, .write 0, .use 2], none, false⟩,
      ⟨[.dead 0], none, false⟩,
    ], .other [] []⟩,
  ]
  owned := []
  nulls := []

/-- `solve`'s block start states. -/
def «a_mut_argument_cannot_overlap_a_view_in_another_arguments_row».«lend_apart».start : Nat → Option AState := table «a_mut_argument_cannot_overlap_a_view_in_another_arguments_row».«lend_apart» [
    some ⟨[], [], [], [], [], []⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_mut_argument_cannot_overlap_a_view_in_another_arguments_row».«lend_apart».accepted : Accepted «a_mut_argument_cannot_overlap_a_view_in_another_arguments_row».«lend_apart» :=
  ⟨«a_mut_argument_cannot_overlap_a_view_in_another_arguments_row».«lend_apart».start, by decide +kernel⟩

/-! ## Bodies the model does not decide

* `ownership_rejects_dead_anchor_and_escaping_local_returns/escape_ptr`: refused by a check the model does not have: b0: v1: returns a pointer into local slot s0
* `ownership_rejects_dead_anchor_and_escaping_local_returns/escape_dest_view`: refused by a check the model does not have: b0: returns a view anchored on a local slot
* `memmove_requires_plain_operands_and_preserves_plain_sources/plain`: tracks no place, so the analysis checks nothing
* `memmove_requires_plain_operands_and_preserves_plain_sources/resource`: refused before the analysis has tables: a1: move requires plain operands
* `memmove_requires_plain_operands_and_preserves_plain_sources/resource_2`: refused before the analysis has tables: a1: move requires plain operands
* `mutable_call_checks_the_places_carried_by_block_parameters/same`: refused before the analysis has tables: a3: a mut place overlaps argument 1
* `an_edge_into_the_entry_block_keeps_each_pointer_parameter/rebound`: refused before the analysis has tables: an edge into b0 gives pointer parameter v1 v7
* `a_consumed_owner_is_neither_used_nor_given_twice/borrow_freed`: refused by a check the model does not have: b0: v0: used where it may be consumed
* `a_join_of_an_owner_and_a_borrow_is_refused/owner_or_borrow`: refused before the analysis has tables: b1: v4: joins an owned pointer with one that owns nothing
* `a_borrow_stored_into_a_mut_parameter_is_one_the_signature_keeps/kept_borrow`: refused before the analysis has tables: b0: v0: a borrow of a parameter kept in a place the caller lent, without an anchor
* `a_borrow_stored_into_a_mut_parameter_is_one_the_signature_keeps/unkept`: refused before the analysis has tables: b0: v2: a borrow of a parameter kept in a place the caller lent, without an anchor
* `a_projected_borrow_stored_into_a_mut_parameter_keeps_its_anchor/projected_local`: refused before the analysis has tables: b0: v2: a borrow of a local slot kept in a place the caller lent, without an anchor
* `a_projected_borrow_stored_into_a_mut_parameter_keeps_its_anchor/projected_kept`: lends through a native pointer result
* `a_length_store_does_not_cover_a_dropped_element/dropped_then_raised`: tracks no place; refused by another check: f0: b1: i2: element place Pl { root: 0, steps: [(6, 0, 0), (9, 3, 0)], cut: false } is dead here
* `a_length_store_does_not_cover_a_dropped_element/live_element`: tracks no place, so the analysis checks nothing
* `a_core_instance_name_buys_no_element_trust/app@1/main/f`: tracks no place; refused by another check: f0: b1: i3: an element place dies while Pl { root: 0, steps: [(6, 0, 0), (9, 0, 0)], cut: false } is dead
* `a_core_instance_name_buys_no_element_trust/core@1/list/f`: tracks no place; refused by another check: f0: b1: i3: an element place dies while Pl { root: 0, steps: [(6, 0, 0), (9, 0, 0)], cut: false } is dead
* `a_raw_length_store_over_dropped_elements_is_refused/raised_over_dropped`: tracks no place; refused by another check: f0: b2: i1: an owning carrier's length or storage changes outside a proven closed length instruction
* `a_raw_length_store_over_dropped_elements_is_refused/map_slots`: tracks no place; refused by another check: f0: b1: i0: an owning carrier's length or storage changes outside a proven closed length instruction
* `a_raw_length_store_over_dropped_elements_is_refused/columns_len`: tracks no place; refused by another check: f0: b1: i0: an owning carrier's length or storage changes outside a proven closed length instruction
* `a_pointer_to_a_popped_element_is_stale/walk_after_pop`: refused by a check the model does not have: b1: v6: a borrow used where its place may have died
* `a_map_entry_is_held_to_the_element_ledger/map`: tracks no place; refused by another check: f0: b1: i0: a map entry's key or value is reached, the entry used whole, or its meta written non-zero, where it is not proven Live
* `a_map_value_is_reached_only_in_a_live_entry/unproven`: tracks no place; refused by another check: f0: b1: i0: a map entry's key or value is reached, the entry used whole, or its meta written non-zero, where it is not proven Live
* `a_map_value_is_reached_only_in_a_live_entry/live`: tracks no place, so the analysis checks nothing
* `a_map_value_is_reached_only_in_a_live_entry/through_retired`: holds map entries or columns rows, which the model's element ledger has not
* `a_map_value_is_reached_only_in_a_live_entry/through_live`: holds map entries or columns rows, which the model's element ledger has not
* `a_live_map_entry_is_killed_once/twice`: tracks no place; refused by another check: f0: b2: i2: a place dies in Pl { root: 0, steps: [(6, 0, 0), (0, 0, 0), (9, 0, 0)], cut: false } while Pl { root: 0, steps: [(6, 0, 0), (0, 0, 0), (9, 0, 0), (0, 2, 0)], cut: false } is dead
* `a_live_map_entry_is_killed_once/left_live`: tracks no place; refused by another check: f0: b2: element place Pl { root: 0, steps: [(6, 0, 0), (0, 0, 0), (9, 0, 0), (0, 2, 0)], cut: false } is dead at the block's end
* `a_vacant_map_entry_is_not_revived/revived`: tracks no place; refused by another check: f0: b1: i2: a map entry's key or value is reached, the entry used whole, or its meta written non-zero, where it is not proven Live
* `a_vacant_map_entry_is_not_revived/kept_live`: tracks no place, so the analysis checks nothing
* `a_write_of_an_exclusive_place_keeps_an_entry_live/own_bytes`: tracks no place, so the analysis checks nothing
* `a_columns_row_is_held_to_the_element_ledger/past_len`: tracks no place; refused by another check: f0: b1: a1: storage index v2 not proven below carrier length or capacity
* `a_columns_row_is_held_to_the_element_ledger/drop_twice`: tracks no place; refused by another check: f0: b1: i3: a place dies in Pl { root: 0, steps: [(6, 0, 0), (9, 0, 0)], cut: false } while Pl { root: 0, steps: [(6, 0, 0), (0, 1, 0), (9, 0, 0)], cut: false } is dead
* `a_columns_row_is_held_to_the_element_ledger/left_dead`: tracks no place; refused by another check: f0: b1: element place Pl { root: 0, steps: [(6, 0, 0), (0, 1, 0), (9, 0, 0)], cut: false } is dead at the block's end
* `a_columns_row_is_held_to_the_element_ledger/row_rebuilt`: holds map entries or columns rows, which the model's element ledger has not
* `a_columns_row_is_held_to_the_element_ledger/other_row_in_hole`: holds map entries or columns rows, which the model's element ledger has not
* `a_borrow_of_a_dropped_box_is_stale/dropped_box`: refused by a check the model does not have: b0: v1: a borrow used where its place may have died
* `a_pointer_into_a_grown_carrier_is_stale/grown`: refused by a check the model does not have: b1: v5: a borrow used where its place may have died
* `a_non_taking_word_holds_its_region_token/closed_token`: refused by a check the model does not have: b0: a0: reads a word that may hold a stale borrow
* `a_word_holding_a_pointer_to_a_dead_slot_is_stale/dead_slot`: refused by a check the model does not have: b0: a1: reads a word that may hold a stale borrow
* `a_pointer_to_an_overwritten_case_field_is_stale/other_case`: refused by a check the model does not have: b0: v1: a borrow used where its place may have died
* `a_pointer_to_an_overwritten_case_field_is_stale/boxed_other_case`: refused by a check the model does not have: b1: v2: a borrow used where its place may have died
* `a_counted_payload_written_without_try_unwrap_is_shared/unchecked`: refused by a check the model does not have: b0: a1: a counted payload whose node may have another holder
* `a_counted_payload_shared_after_try_unwrap_is_shared/shared_again`: refused by a check the model does not have: b1: a1: a counted payload whose node may have another holder
* `a_pointer_read_from_a_view_is_not_written_through/view_write`: refused by a check the model does not have: b0: a1: writes through shared storage
* `a_lent_copy_of_a_given_up_box_is_stale/freed_source`: refused by a check the model does not have: b0: a3: reads a word that may hold a stale borrow
* `a_walk_through_a_borrow_to_a_dropped_field_is_refused/dropped_field`: refused by a check the model does not have: b0: a3: reaches through a borrow a place that may be dropped
* `a_view_carrier_dies_with_its_block/freed_view`: refused by a check the model does not have: b1: a1: reads a word that may hold a stale borrow
* `a_view_carrier_dies_with_its_block/write_live_view`: refused by a check the model does not have: b1: a1: writes through shared storage
* `a_view_carrier_dies_with_its_block/write_closed_buffer`: refused by a check the model does not have: b1: a1: writes through a word that may hold a stale borrow
* `a_freed_block_does_not_leave_in_a_view/freed_out`: refused by a check the model does not have: b1: leaves a view of a block given up in a place the caller keeps
* `a_region_block_dies_with_its_region/closed_region`: refused by a check the model does not have: b1: a1: reads a word that may hold a stale borrow
* `a_borrow_behind_a_box_is_stale_across_a_view_call/stale_after_view_call`: refused by a check the model does not have: b4: a6: reads a word that may hold a stale borrow
* `joined_slice_hold_in_loop_checks_only_the_active_arm/dropped_before_join`: refused by a check the model does not have: b5: a3: reads a word that may hold a stale borrow
* `joined_two_slice_arms_in_loop_preserve_soundness/stale_first_slice`: refused by a check the model does not have: b6: a7: reads a word that may hold a stale borrow
* `joined_pointer_armed_after_join_still_detects_stale_borrow/armed_after_join`: refused by a check the model does not have: b4: a5: reads a word that may hold a stale borrow
* `view_capture_stops_at_box_holder_barrier_but_keeps_other_writes_refused/write_cell_header`: refused by a check the model does not have: b0: a1: writes through shared storage
* `view_capture_stops_at_box_holder_barrier_but_keeps_other_writes_refused/spill_view_capture`: refused before the analysis has tables: v2: a mutable argument through a read-only capture
* `view_capture_stops_at_box_holder_barrier_but_keeps_other_writes_refused/write_seq_element`: refused by a check the model does not have: b1: a3: writes through shared storage
* `a_region_allocation_keeps_its_region_when_published/wrong_region`: refused by a check the model does not have: b1: leaves a borrow in a caller's place without a permitted origin
* `a_region_allocation_keeps_its_region_when_published/wrong_region_2`: refused by a check the model does not have: b1: leaves a borrow in a caller's place without a permitted origin
* `a_region_allocation_keeps_its_region_when_published/wrong_region_3`: refused by a check the model does not have: b1: leaves a borrow in a caller's place without a permitted origin
* `a_region_allocation_keeps_its_region_when_published/wrong_region_4`: refused by a check the model does not have: b1: leaves a borrow in a caller's place without a permitted origin
* `a_failed_call_may_leave_a_region_hold_in_its_mut_argument/mut_failure`: refused by a check the model does not have: b1: leaves a borrow in a caller's place without a permitted origin
* `a_region_anchor_does_not_publish_a_whole_lend/whole_lend`: refused by a check the model does not have: b0: leaves a borrow in a caller's place without a permitted origin
* `a_mut_call_may_preserve_the_callers_region_hold/mut_call`: refused by a check the model does not have: b0: leaves a borrow in a caller's place without a permitted origin
* `retagging_preserves_only_the_selected_payloads_region_hold/same_case_region`: refused by a check the model does not have: b0: leaves a borrow in a caller's place without a permitted origin
* `copying_a_region_free_result_payload_does_not_keep_its_siblings_region/return_token_error`: refused by a check the model does not have: b1: leaves a view of a block given up in a place the caller keeps
* `copying_a_region_free_result_payload_does_not_keep_its_siblings_region/return_closed_region`: refused by a check the model does not have: b1: leaves a view of a block given up in a place the caller keeps
* `a_buffer_transfers_its_storage_and_keeps_its_region/closed`: refused by a check the model does not have: b1: a3: reads a word that may hold a stale borrow
* `a_buffer_transfers_its_storage_and_keeps_its_region/second_install_2`: refused by a check the model does not have: b1: v2: used where it may be consumed
* `a_buffer_transfers_its_storage_and_keeps_its_region/closed_2`: refused by a check the model does not have: b1: a3: reads a word that may hold a stale borrow
* `a_buffer_transfers_its_storage_and_keeps_its_region/plain`: refused before the analysis has tables: a0: a plain copy of owning bytes
* `forwarding_a_spilled_region_requires_its_actual_anchor/wrong_forwarded_region`: refused by a check the model does not have: b0: leaves a borrow in a caller's place without a permitted origin
* `forwarding_a_spilled_region_requires_its_actual_anchor/wrong_forwarded_region_2`: refused by a check the model does not have: b0: leaves a borrow in a caller's place without a permitted origin
* `a_region_result_field_only_publishes_the_declared_hold/wrong_field`: refused by a check the model does not have: b0: leaves a borrow in a caller's place without a permitted origin
* `captured_pointer_permissions_follow_the_word_through_a_join/view_capture`: refused by a check the model does not have: b1: a1: writes through shared storage
* `an_unbound_input_buffer_cannot_be_frozen_into_an_unrelated_region/unrelated_witness`: refused by a check the model does not have: b0: leaves a borrow in a caller's place without a permitted origin
* `an_unbound_input_buffer_cannot_be_frozen_into_an_unrelated_region/unrelated_witness_2`: refused by a check the model does not have: b0: leaves a borrow in a caller's place without a permitted origin
* `forwarding_a_parameter_buffer_requires_its_region_witness/frame_actual_region`: more than one function checks its borrows
* `forwarding_a_parameter_buffer_requires_its_region_witness/frame_other_region`: more than one function checks its borrows
* `forwarding_a_parameter_buffer_requires_its_region_witness/frame_unbound_region`: more than one function checks its borrows
* `copying_a_nested_locator_requires_its_region_at_exit/unanchored_locator`: refused by a check the model does not have: b0: leaves a borrow in a caller's place without a permitted origin
* `copying_a_nested_locator_requires_its_region_at_exit/unanchored_locator_2`: refused by a check the model does not have: b0: leaves a borrow in a caller's place without a permitted origin
* `a_view_parameters_storage_is_not_written/mut_list`: tracks no place, so the analysis checks nothing
* `a_view_parameters_storage_is_not_written/view_list`: refused by a check the model does not have: b1: a1: writes through shared storage
* `a_view_parameters_storage_is_not_written/mut_list_2`: tracks no place, so the analysis checks nothing
* `a_view_parameters_storage_is_not_written/view_list_2`: refused by a check the model does not have: b1: a1: writes through shared storage
* `a_view_in_a_mut_place_is_not_written_through/mutable_place`: refused by a check the model does not have: b1: a1: writes through shared storage
* `a_view_in_a_mut_place_is_not_written_through/mutable_place_2`: tracks no place, so the analysis checks nothing
* `a_lend_copy_of_a_view_is_shared_until_it_is_refilled/lent_list`: refused by a check the model does not have: b1: a1: writes through shared storage
* `a_sealed_blob_data_word_cannot_recover_write_authority/frozen_write`: refused by a check the model does not have: b1: a2: writes through shared storage
* `a_sealed_blob_data_word_cannot_recover_write_authority/frozen_raw_write`: a2: a storage pointer is walked from its carrier
* `mutable_call_compares_byte_windows_of_one_record/apart`: names byte windows; the model's places overlap by prefix only
* `mutable_call_compares_byte_windows_of_one_record/shared`: refused before the analysis has tables: v2: a mut place overlaps argument 1
* `mutable_call_compares_byte_windows_of_one_record/shared_2`: refused before the analysis has tables: v2: a mut place overlaps argument 1
* `mutable_call_keeps_a_field_inside_its_byte_window/apart`: names byte windows; the model's places overlap by prefix only
* `mutable_call_keeps_a_field_inside_its_byte_window/apart_2`: names byte windows; the model's places overlap by prefix only
* `mutable_call_keeps_a_field_inside_its_byte_window/shared`: refused before the analysis has tables: a4: a mut place overlaps argument 1
* `mutable_call_follows_byte_windows_through_a_join/apart`: names byte windows; the model's places overlap by prefix only
* `mutable_call_follows_byte_windows_through_a_join/apart_2`: names byte windows; the model's places overlap by prefix only
* `mutable_call_follows_byte_windows_through_a_join/shared`: refused before the analysis has tables: a3: a mut place overlaps argument 1
* `a_dangling_view_spoils_only_its_byte_window/apart`: names byte windows; the model's places overlap by prefix only
* `a_dangling_view_spoils_only_its_byte_window/apart_2`: names byte windows; the model's places overlap by prefix only
* `a_dangling_view_spoils_only_its_byte_window/shared`: names byte windows; the model's places overlap by prefix only
* `mutable_call_tells_fields_of_one_homed_record_apart/apart`: names byte windows; the model's places overlap by prefix only
* `mutable_call_tells_fields_of_one_homed_record_apart/shared`: refused before the analysis has tables: a2: a mut place overlaps argument 1
* `replacing_a_frame_view_ends_its_old_borrow/replacement`: names byte windows; the model's places overlap by prefix only
* `replacing_a_frame_view_ends_its_old_borrow/stale`: names byte windows; the model's places overlap by prefix only
* `replacing_a_frame_view_ends_its_old_borrow/stale_2`: names byte windows; the model's places overlap by prefix only
* `replacing_a_frame_view_ends_its_old_borrow/stale_3`: names byte windows; the model's places overlap by prefix only
* `replacing_a_frame_view_ends_its_old_borrow/stale_4`: names byte windows; the model's places overlap by prefix only
* `a_rows_borrow_words_are_proven_apart_where_they_are_filled/apart`: more than one function checks its borrows
* `a_rows_borrow_words_are_proven_apart_where_they_are_filled/one`: refused before the analysis has tables: b1: v3: the row's borrow words [(0, 0, 0)] and [(0, 1, 0)] may point at one place
* `a_rows_borrow_words_are_proven_apart_where_they_are_filled/apart_2`: more than one function checks its borrows
* `a_rows_borrow_words_are_proven_apart_where_they_are_filled/one_2`: refused before the analysis has tables: b1: v3: the row's borrow words [(0, 1, 0)] and [(0, 0, 0)] may point at one place
* `a_rows_borrow_words_are_proven_apart_where_they_are_filled/mut_one_hop_overlap`: refused before the analysis has tables: b1: a3: the row's borrow words [(0, 0, 0)] and [(0, 1, 0)] may point at one place
* `a_mut_argument_cannot_overlap_a_view_in_another_arguments_row/slice_overlap`: refused before the analysis has tables: a0: a mut place overlaps argument 1
* `a_mut_argument_cannot_overlap_a_view_in_another_arguments_row/lend_overlap`: refused before the analysis has tables: a0: a mut place overlaps argument 1
-/

/-! ## Each fault, reached alone -/

set_option maxRecDepth 100000 in
/-- `ownership_rejects_a_drop_repeated_on_its_failure_edge/twice` runs to `.doubleDrop` alone. -/
theorem canary.doubleDrop : faults «ownership_rejects_a_drop_repeated_on_its_failure_edge».«twice» [.doubleDrop] 40 = true := by
  decide +kernel

set_option maxRecDepth 100000 in
/-- `ownership_follows_a_joined_pointer_along_its_edge/after` runs to `.useAfterDrop` alone. -/
theorem canary.useAfterDrop : faults «ownership_follows_a_joined_pointer_along_its_edge».«after» [.useAfterDrop] 40 = true := by
  decide +kernel

set_option maxRecDepth 100000 in
/-- `ownership_refuses_to_drop_a_view_parameters_place/dropped` runs to `.viewDrop` alone. -/
theorem canary.viewDrop : faults «ownership_refuses_to_drop_a_view_parameters_place».«dropped» [.viewDrop] 40 = true := by
  decide +kernel

set_option maxRecDepth 100000 in
/-- `rewriting_an_anchor_ends_the_view_at_the_write/after` runs to `.danglingView` alone. -/
theorem canary.danglingView : faults «rewriting_an_anchor_ends_the_view_at_the_write».«after» [.danglingView] 40 = true := by
  decide +kernel

set_option maxRecDepth 100000 in
/-- `a_loop_freeing_its_owner_each_trip_is_consumed_twice/loop_free` runs to `.doubleConsume` alone. -/
theorem canary.doubleConsume : faults «a_loop_freeing_its_owner_each_trip_is_consumed_twice».«loop_free» [.doubleConsume] 40 = true := by
  decide +kernel

set_option maxRecDepth 100000 in
/-- `releasing_a_borrowed_counted_holder_is_a_forged_owner/release_borrowed` runs to `.forgedOwner` alone. -/
theorem canary.forgedOwner : faults «releasing_a_borrowed_counted_holder_is_a_forged_owner».«release_borrowed» [.forgedOwner] 40 = true := by
  decide +kernel

set_option maxRecDepth 100000 in
/-- `a_pointer_into_a_freed_block_is_stale/freed_block` runs to `.staleBorrow` alone. -/
theorem canary.staleBorrow : faults «a_pointer_into_a_freed_block_is_stale».«freed_block» [.staleBorrow] 40 = true := by
  decide +kernel

set_option maxRecDepth 100000 in
/-- `a_sub_field_hole_hides_every_element/read_in_hole` runs to `.deadElement` alone. -/
theorem canary.deadElement : faults «a_sub_field_hole_hides_every_element».«read_in_hole» [.deadElement] 40 = true := by
  decide +kernel

/-- Every fault of the machine is reached by a body above. -/
theorem every_fault_has_canary : ∀ f : Fault, ∃ P : Prog, Reachable P (.fault f)
  | .doubleDrop => ⟨«ownership_rejects_a_drop_repeated_on_its_failure_edge».«twice», reachable_of_faults canary.doubleDrop⟩
  | .useAfterDrop => ⟨«ownership_follows_a_joined_pointer_along_its_edge».«after», reachable_of_faults canary.useAfterDrop⟩
  | .viewDrop => ⟨«ownership_refuses_to_drop_a_view_parameters_place».«dropped», reachable_of_faults canary.viewDrop⟩
  | .danglingView => ⟨«rewriting_an_anchor_ends_the_view_at_the_write».«after», reachable_of_faults canary.danglingView⟩
  | .doubleConsume => ⟨«a_loop_freeing_its_owner_each_trip_is_consumed_twice».«loop_free», reachable_of_faults canary.doubleConsume⟩
  | .forgedOwner => ⟨«releasing_a_borrowed_counted_holder_is_a_forged_owner».«release_borrowed», reachable_of_faults canary.forgedOwner⟩
  | .staleBorrow => ⟨«a_pointer_into_a_freed_block_is_stale».«freed_block», reachable_of_faults canary.staleBorrow⟩
  | .deadElement => ⟨«a_sub_field_hole_hides_every_element».«read_in_hole», reachable_of_faults canary.deadElement⟩

/-- Every verdict above, for the axiom audit in `OwnSoundness.lean`. -/
theorem verdicts :
    Accepted «ownership_rejects_a_drop_repeated_on_its_failure_edge».«once» ∧
    refuses «ownership_rejects_a_drop_repeated_on_its_failure_edge».«twice» «ownership_rejects_a_drop_repeated_on_its_failure_edge».«twice».start 1 = true ∧
    ¬ Accepted «ownership_rejects_a_drop_repeated_on_its_failure_edge».«twice» ∧
    Accepted «ownership_follows_a_joined_pointer_along_its_edge».«loop» ∧
    refuses «ownership_follows_a_joined_pointer_along_its_edge».«twice» «ownership_follows_a_joined_pointer_along_its_edge».«twice».start 4 = true ∧
    ¬ Accepted «ownership_follows_a_joined_pointer_along_its_edge».«twice» ∧
    refuses «ownership_follows_a_joined_pointer_along_its_edge».«after» «ownership_follows_a_joined_pointer_along_its_edge».«after».start 4 = true ∧
    ¬ Accepted «ownership_follows_a_joined_pointer_along_its_edge».«after» ∧
    Accepted «ownership_rejects_a_view_used_after_its_anchor_is_dropped».«owned» ∧
    refuses «ownership_rejects_a_view_used_after_its_anchor_is_dropped».«view» «ownership_rejects_a_view_used_after_its_anchor_is_dropped».«view».start 5 = true ∧
    ¬ Accepted «ownership_rejects_a_view_used_after_its_anchor_is_dropped».«view» ∧
    Accepted «ownership_rejects_a_view_used_after_its_anchor_is_dropped».«projected loan» ∧
    Accepted «ownership_rejects_a_view_used_after_its_anchor_is_dropped».«projected loan_2» ∧
    Accepted «ownership_drops_a_joined_place_only_where_the_join_is_bound».«cleared» ∧
    refuses «ownership_drops_a_joined_place_only_where_the_join_is_bound».«kept» «ownership_drops_a_joined_place_only_where_the_join_is_bound».«kept».start 4 = true ∧
    ¬ Accepted «ownership_drops_a_joined_place_only_where_the_join_is_bound».«kept» ∧
    Accepted «ownership_drops_a_joined_place_only_where_the_join_is_bound».«cleared_2» ∧
    refuses «ownership_drops_a_joined_place_only_where_the_join_is_bound».«kept_2» «ownership_drops_a_joined_place_only_where_the_join_is_bound».«kept_2».start 5 = true ∧
    ¬ Accepted «ownership_drops_a_joined_place_only_where_the_join_is_bound».«kept_2» ∧
    refuses «ownership_rejects_entry_backedge_stale_flag_nonstore_flag_and_partial_write».«entry_edge» «ownership_rejects_entry_backedge_stale_flag_nonstore_flag_and_partial_write».«entry_edge».start 0 = true ∧
    ¬ Accepted «ownership_rejects_entry_backedge_stale_flag_nonstore_flag_and_partial_write».«entry_edge» ∧
    refuses «ownership_rejects_entry_backedge_stale_flag_nonstore_flag_and_partial_write».«stale_flag_read» «ownership_rejects_entry_backedge_stale_flag_nonstore_flag_and_partial_write».«stale_flag_read».start 1 = true ∧
    ¬ Accepted «ownership_rejects_entry_backedge_stale_flag_nonstore_flag_and_partial_write».«stale_flag_read» ∧
    Accepted «ownership_rejects_entry_backedge_stale_flag_nonstore_flag_and_partial_write».«fresh_flag_read» ∧
    refuses «ownership_rejects_entry_backedge_stale_flag_nonstore_flag_and_partial_write».«copy_into_flag» «ownership_rejects_entry_backedge_stale_flag_nonstore_flag_and_partial_write».«copy_into_flag».start 1 = true ∧
    ¬ Accepted «ownership_rejects_entry_backedge_stale_flag_nonstore_flag_and_partial_write».«copy_into_flag» ∧
    refuses «ownership_rejects_entry_backedge_stale_flag_nonstore_flag_and_partial_write».«partial_write» «ownership_rejects_entry_backedge_stale_flag_nonstore_flag_and_partial_write».«partial_write».start 0 = true ∧
    ¬ Accepted «ownership_rejects_entry_backedge_stale_flag_nonstore_flag_and_partial_write».«partial_write» ∧
    refuses «ownership_rejects_dead_anchor_and_escaping_local_returns».«dead_anchor» «ownership_rejects_dead_anchor_and_escaping_local_returns».«dead_anchor».start 1 = true ∧
    ¬ Accepted «ownership_rejects_dead_anchor_and_escaping_local_returns».«dead_anchor» ∧
    Accepted «wf_module_with_budget_bounds_scratch_and_deadline».«budgeted» ∧
    Accepted «mutable_call_checks_the_places_carried_by_block_parameters».«siblings» ∧
    Accepted «storage_dead_leaves_a_dropped_place_dropped».«reuse» ∧
    refuses «storage_dead_leaves_a_dropped_place_dropped».«dead» «storage_dead_leaves_a_dropped_place_dropped».«dead».start 1 = true ∧
    ¬ Accepted «storage_dead_leaves_a_dropped_place_dropped».«dead» ∧
    Accepted «rewriting_an_anchor_ends_the_view_at_the_write».«before» ∧
    refuses «rewriting_an_anchor_ends_the_view_at_the_write».«after» «rewriting_an_anchor_ends_the_view_at_the_write».«after».start 0 = true ∧
    ¬ Accepted «rewriting_an_anchor_ends_the_view_at_the_write».«after» ∧
    Accepted «a_parameter_that_may_be_a_slot_or_a_heap_pointer_is_a_join».«built» ∧
    refuses «a_parameter_that_may_be_a_slot_or_a_heap_pointer_is_a_join».«revived» «a_parameter_that_may_be_a_slot_or_a_heap_pointer_is_a_join».«revived».start 3 = true ∧
    ¬ Accepted «a_parameter_that_may_be_a_slot_or_a_heap_pointer_is_a_join».«revived» ∧
    Accepted «an_edge_into_the_entry_block_keeps_each_pointer_parameter».«same» ∧
    refuses «a_join_keeps_its_places_through_pointer_and_through_another_join».«laundered» «a_join_keeps_its_places_through_pointer_and_through_another_join».«laundered».start 4 = true ∧
    ¬ Accepted «a_join_keeps_its_places_through_pointer_and_through_another_join».«laundered» ∧
    refuses «a_join_keeps_its_places_through_pointer_and_through_another_join».«forwarded» «a_join_keeps_its_places_through_pointer_and_through_another_join».«forwarded».start 4 = true ∧
    ¬ Accepted «a_join_keeps_its_places_through_pointer_and_through_another_join».«forwarded» ∧
    Accepted «a_view_reached_through_a_join_ends_with_its_anchor».«before» ∧
    refuses «a_view_reached_through_a_join_ends_with_its_anchor».«after» «a_view_reached_through_a_join_ends_with_its_anchor».«after».start 3 = true ∧
    ¬ Accepted «a_view_reached_through_a_join_ends_with_its_anchor».«after» ∧
    refuses «a_borrowed_box_stored_into_a_holder_is_a_forged_owner».«forged» «a_borrowed_box_stored_into_a_holder_is_a_forged_owner».«forged».start 0 = true ∧
    ¬ Accepted «a_borrowed_box_stored_into_a_holder_is_a_forged_owner».«forged» ∧
    Accepted «a_borrowed_box_stored_into_a_holder_is_a_forged_owner».«moved» ∧
    refuses «a_taken_box_word_leaves_its_holder_dropped».«taken_read» «a_taken_box_word_leaves_its_holder_dropped».«taken_read».start 0 = true ∧
    ¬ Accepted «a_taken_box_word_leaves_its_holder_dropped».«taken_read» ∧
    refuses «a_taken_box_word_leaves_its_holder_dropped».«taken_drop» «a_taken_box_word_leaves_its_holder_dropped».«taken_drop».start 0 = true ∧
    ¬ Accepted «a_taken_box_word_leaves_its_holder_dropped».«taken_drop» ∧
    refuses «one_owner_given_to_two_own_parameters_is_consumed_twice».«given_twice» «one_owner_given_to_two_own_parameters_is_consumed_twice».«given_twice».start 0 = true ∧
    ¬ Accepted «one_owner_given_to_two_own_parameters_is_consumed_twice».«given_twice» ∧
    Accepted «one_owner_given_to_two_own_parameters_is_consumed_twice».«given_once» ∧
    refuses «a_loop_freeing_its_owner_each_trip_is_consumed_twice».«loop_free» «a_loop_freeing_its_owner_each_trip_is_consumed_twice».«loop_free».start 1 = true ∧
    ¬ Accepted «a_loop_freeing_its_owner_each_trip_is_consumed_twice».«loop_free» ∧
    Accepted «a_loop_freeing_its_owner_each_trip_is_consumed_twice».«free_once» ∧
    Accepted «a_consumed_owner_is_neither_used_nor_given_twice».«freed_borrowed» ∧
    refuses «a_consumed_owner_is_neither_used_nor_given_twice».«edge_freed» «a_consumed_owner_is_neither_used_nor_given_twice».«edge_freed».start 0 = true ∧
    ¬ Accepted «a_consumed_owner_is_neither_used_nor_given_twice».«edge_freed» ∧
    refuses «a_consumed_owner_is_neither_used_nor_given_twice».«edge_twice» «a_consumed_owner_is_neither_used_nor_given_twice».«edge_twice».start 0 = true ∧
    ¬ Accepted «a_consumed_owner_is_neither_used_nor_given_twice».«edge_twice» ∧
    Accepted «a_join_of_an_owner_and_a_borrow_is_refused».«owner_or_null» ∧
    Accepted «a_borrow_stored_into_a_mut_parameter_is_one_the_signature_keeps».«kept» ∧
    refuses «releasing_a_borrowed_counted_holder_is_a_forged_owner».«release_borrowed» «releasing_a_borrowed_counted_holder_is_a_forged_owner».«release_borrowed».start 0 = true ∧
    ¬ Accepted «releasing_a_borrowed_counted_holder_is_a_forged_owner».«release_borrowed» ∧
    Accepted «releasing_a_borrowed_counted_holder_is_a_forged_owner».«release_taken» ∧
    refuses «an_installed_block_belongs_to_its_carrier».«freed_installed» «an_installed_block_belongs_to_its_carrier».«freed_installed».start 1 = true ∧
    ¬ Accepted «an_installed_block_belongs_to_its_carrier».«freed_installed» ∧
    refuses «an_installed_block_belongs_to_its_carrier».«installed_twice» «an_installed_block_belongs_to_its_carrier».«installed_twice».start 1 = true ∧
    ¬ Accepted «an_installed_block_belongs_to_its_carrier».«installed_twice» ∧
    Accepted «an_installed_block_belongs_to_its_carrier».«installed_once» ∧
    refuses «a_push_needs_a_proof_of_room».«push_at_cap» «a_push_needs_a_proof_of_room».«push_at_cap».start 1 = true ∧
    ¬ Accepted «a_push_needs_a_proof_of_room».«push_at_cap» ∧
    Accepted «a_push_needs_a_proof_of_room».«push_below_cap» ∧
    refuses «an_element_hole_does_not_live_across_a_call».«call_in_hole» «an_element_hole_does_not_live_across_a_call».«call_in_hole».start 1 = true ∧
    ¬ Accepted «an_element_hole_does_not_live_across_a_call».«call_in_hole» ∧
    Accepted «an_element_hole_does_not_live_across_a_call».«refilled_in_place» ∧
    Accepted «a_pointer_to_a_popped_element_is_stale».«walk_before_pop» ∧
    refuses «a_raw_data_store_is_refused».«smaller_block» «a_raw_data_store_is_refused».«smaller_block».start 0 = true ∧
    ¬ Accepted «a_raw_data_store_is_refused».«smaller_block» ∧
    refuses «a_sub_field_hole_hides_every_element».«read_in_hole» «a_sub_field_hole_hides_every_element».«read_in_hole».start 1 = true ∧
    ¬ Accepted «a_sub_field_hole_hides_every_element».«read_in_hole» ∧
    Accepted «a_sub_field_hole_hides_every_element».«read_after_refill» ∧
    refuses «a_ranged_move_out_of_owning_elements_is_refused».«ranged_move» «a_ranged_move_out_of_owning_elements_is_refused».«ranged_move».start 1 = true ∧
    ¬ Accepted «a_ranged_move_out_of_owning_elements_is_refused».«ranged_move» ∧
    Accepted «a_ranged_move_out_of_owning_elements_is_refused».«empty_ranged_move» ∧
    refuses «an_install_with_live_elements_is_refused».«install_len_4» «an_install_with_live_elements_is_refused».«install_len_4».start 1 = true ∧
    ¬ Accepted «an_install_with_live_elements_is_refused».«install_len_4» ∧
    Accepted «an_install_with_live_elements_is_refused».«install_len_0» ∧
    refuses «a_hole_is_one_element_refilled_whole_in_its_block».«second_hole» «a_hole_is_one_element_refilled_whole_in_its_block».«second_hole».start 1 = true ∧
    ¬ Accepted «a_hole_is_one_element_refilled_whole_in_its_block».«second_hole» ∧
    refuses «a_hole_is_one_element_refilled_whole_in_its_block».«part_written» «a_hole_is_one_element_refilled_whole_in_its_block».«part_written».start 1 = true ∧
    ¬ Accepted «a_hole_is_one_element_refilled_whole_in_its_block».«part_written» ∧
    refuses «a_hole_is_one_element_refilled_whole_in_its_block».«across_edge» «a_hole_is_one_element_refilled_whole_in_its_block».«across_edge».start 1 = true ∧
    ¬ Accepted «a_hole_is_one_element_refilled_whole_in_its_block».«across_edge» ∧
    Accepted «a_hole_is_one_element_refilled_whole_in_its_block».«refilled_whole» ∧
    Accepted «a_columns_row_is_held_to_the_element_ledger».«popped» ∧
    Accepted «a_pointer_remade_from_a_join_keeps_the_joins_state».«whole_ok» ∧
    refuses «a_pointer_remade_from_a_join_keeps_the_joins_state».«whole_twice» «a_pointer_remade_from_a_join_keeps_the_joins_state».«whole_twice».start 4 = true ∧
    ¬ Accepted «a_pointer_remade_from_a_join_keeps_the_joins_state».«whole_twice» ∧
    refuses «a_pointer_remade_from_a_join_keeps_the_joins_state».«whole_mid_drop» «a_pointer_remade_from_a_join_keeps_the_joins_state».«whole_mid_drop».start 4 = true ∧
    ¬ Accepted «a_pointer_remade_from_a_join_keeps_the_joins_state».«whole_mid_drop» ∧
    Accepted «a_pointer_remade_from_a_join_keeps_the_joins_state».«whole_dropped_arm» ∧
    refuses «a_pointer_remade_from_a_join_keeps_the_joins_state».«whole_undropped_check» «a_pointer_remade_from_a_join_keeps_the_joins_state».«whole_undropped_check».start 4 = true ∧
    ¬ Accepted «a_pointer_remade_from_a_join_keeps_the_joins_state».«whole_undropped_check» ∧
    Accepted «a_pointer_remade_from_a_join_keeps_the_joins_state».«field_ok» ∧
    refuses «a_pointer_remade_from_a_join_keeps_the_joins_state».«field_stale» «a_pointer_remade_from_a_join_keeps_the_joins_state».«field_stale».start 4 = true ∧
    ¬ Accepted «a_pointer_remade_from_a_join_keeps_the_joins_state».«field_stale» ∧
    refuses «a_pointer_remade_from_a_join_keeps_the_joins_state».«field_mid_drop» «a_pointer_remade_from_a_join_keeps_the_joins_state».«field_mid_drop».start 4 = true ∧
    ¬ Accepted «a_pointer_remade_from_a_join_keeps_the_joins_state».«field_mid_drop» ∧
    refuses «a_pointer_remade_from_a_join_keeps_the_joins_state».«field_parent_drop» «a_pointer_remade_from_a_join_keeps_the_joins_state».«field_parent_drop».start 4 = true ∧
    ¬ Accepted «a_pointer_remade_from_a_join_keeps_the_joins_state».«field_parent_drop» ∧
    Accepted «ownership_drops_a_field_handed_on_through_a_second_join_alone».«sibling» ∧
    refuses «ownership_drops_a_field_handed_on_through_a_second_join_alone».«whole» «ownership_drops_a_field_handed_on_through_a_second_join_alone».«whole».start 4 = true ∧
    ¬ Accepted «ownership_drops_a_field_handed_on_through_a_second_join_alone».«whole» ∧
    refuses «ownership_drops_a_field_handed_on_through_a_second_join_alone».«field» «ownership_drops_a_field_handed_on_through_a_second_join_alone».«field».start 4 = true ∧
    ¬ Accepted «ownership_drops_a_field_handed_on_through_a_second_join_alone».«field» ∧
    refuses «ownership_drops_a_field_handed_on_through_a_second_join_alone».«beside» «ownership_drops_a_field_handed_on_through_a_second_join_alone».«beside».start 4 = true ∧
    ¬ Accepted «ownership_drops_a_field_handed_on_through_a_second_join_alone».«beside» ∧
    refuses «ownership_drops_a_field_handed_on_through_a_second_join_alone».«either» «ownership_drops_a_field_handed_on_through_a_second_join_alone».«either».start 3 = true ∧
    ¬ Accepted «ownership_drops_a_field_handed_on_through_a_second_join_alone».«either» ∧
    Accepted «a_borrow_of_a_dropped_box_is_stale».«live_box» ∧
    Accepted «a_pointer_into_a_grown_carrier_is_stale».«not_grown» ∧
    Accepted «a_non_taking_word_holds_its_region_token».«live_token» ∧
    Accepted «a_word_holding_a_pointer_to_a_dead_slot_is_stale».«live_slot» ∧
    Accepted «a_word_holding_a_pointer_to_a_dead_slot_is_stale».«rewritten_word» ∧
    refuses «a_word_holding_a_pointer_to_a_dead_slot_is_stale».«dead_pointer» «a_word_holding_a_pointer_to_a_dead_slot_is_stale».«dead_pointer».start 0 = true ∧
    ¬ Accepted «a_word_holding_a_pointer_to_a_dead_slot_is_stale».«dead_pointer» ∧
    Accepted «a_word_holding_a_pointer_to_a_dead_slot_is_stale».«live_pointer» ∧
    Accepted «a_pointer_to_an_overwritten_case_field_is_stale».«same_case» ∧
    Accepted «a_pointer_to_an_overwritten_case_field_is_stale».«case_again» ∧
    Accepted «a_pointer_to_an_overwritten_case_field_is_stale».«boxed_same_case» ∧
    Accepted «a_pointer_to_an_overwritten_case_field_is_stale».«chain» ∧
    Accepted «a_counted_payload_written_without_try_unwrap_is_shared».«unique» ∧
    Accepted «a_counted_payload_shared_after_try_unwrap_is_shared».«shared_after» ∧
    Accepted «a_pointer_read_from_a_view_is_not_written_through».«view_read» ∧
    Accepted «a_pointer_read_from_a_view_is_not_written_through».«mut_write» ∧
    Accepted «a_lent_copy_of_a_given_up_box_is_stale».«live_source» ∧
    Accepted «a_walk_through_a_borrow_to_a_dropped_field_is_refused».«live_field» ∧
    Accepted «a_walk_through_a_borrow_to_a_dropped_field_is_refused».«taken_word» ∧
    refuses «a_pointer_into_a_freed_block_is_stale».«freed_block» «a_pointer_into_a_freed_block_is_stale».«freed_block».start 0 = true ∧
    ¬ Accepted «a_pointer_into_a_freed_block_is_stale».«freed_block» ∧
    Accepted «a_pointer_into_a_freed_block_is_stale».«live_block» ∧
    refuses «a_pointer_into_a_freed_block_is_stale».«given_block» «a_pointer_into_a_freed_block_is_stale».«given_block».start 1 = true ∧
    ¬ Accepted «a_pointer_into_a_freed_block_is_stale».«given_block» ∧
    Accepted «a_pointer_into_a_freed_block_is_stale».«given_live» ∧
    Accepted «a_view_carrier_dies_with_its_block».«live_view» ∧
    Accepted «a_view_carrier_dies_with_its_block».«write_live_buffer» ∧
    Accepted «a_freed_block_does_not_leave_in_a_view».«leaked_out» ∧
    Accepted «a_region_block_dies_with_its_region».«open_region» ∧
    Accepted «a_borrow_behind_a_box_is_stale_across_a_view_call».«live_before_view_call» ∧
    Accepted «a_borrow_behind_a_box_is_stale_across_a_view_call».«direct_slice_survives_view_call» ∧
    Accepted «joined_slice_hold_in_loop_checks_only_the_active_arm».«valid_loop_join» ∧
    refuses «joined_slice_hold_in_loop_checks_only_the_active_arm».«dropped_after_join» «joined_slice_hold_in_loop_checks_only_the_active_arm».«dropped_after_join».start 5 = true ∧
    ¬ Accepted «joined_slice_hold_in_loop_checks_only_the_active_arm».«dropped_after_join» ∧
    Accepted «joined_two_slice_arms_in_loop_preserve_soundness».«valid_two_slices» ∧
    Accepted «view_capture_stops_at_box_holder_barrier_but_keeps_other_writes_refused».«cell_in_view_closure» ∧
    Accepted «a_region_allocation_keeps_its_region_when_published».«anchored» ∧
    Accepted «a_region_allocation_keeps_its_region_when_published».«replaced» ∧
    Accepted «a_region_allocation_keeps_its_region_when_published».«anchored_2» ∧
    Accepted «a_region_allocation_keeps_its_region_when_published».«replaced_2» ∧
    refuses «moving_a_buffer_from_a_mut_parameter_requires_a_refill».«hole» «moving_a_buffer_from_a_mut_parameter_requires_a_refill».«hole».start 0 = true ∧
    ¬ Accepted «moving_a_buffer_from_a_mut_parameter_requires_a_refill».«hole» ∧
    Accepted «moving_a_buffer_from_a_mut_parameter_requires_a_refill».«refilled» ∧
    Accepted «a_failed_call_may_leave_a_region_hold_in_its_mut_argument».«mut_failure_cleared» ∧
    Accepted «a_region_anchor_does_not_publish_a_whole_lend».«frozen» ∧
    Accepted «refilling_the_result_removes_its_holder_dependency».«replaced_lend» ∧
    Accepted «a_mut_call_may_preserve_the_callers_region_hold».«anchored_mut_call» ∧
    Accepted «retagging_preserves_only_the_selected_payloads_region_hold».«cleared_case_region» ∧
    Accepted «copying_a_region_free_result_payload_does_not_keep_its_siblings_region».«return_scalar_error» ∧
    Accepted «copying_a_region_free_result_payload_does_not_keep_its_siblings_region».«return_labelled_error» ∧
    refuses «a_buffer_transfers_its_storage_and_keeps_its_region».«second_install» «a_buffer_transfers_its_storage_and_keeps_its_region».«second_install».start 1 = true ∧
    ¬ Accepted «a_buffer_transfers_its_storage_and_keeps_its_region».«second_install» ∧
    Accepted «a_buffer_transfers_its_storage_and_keeps_its_region».«new_holder» ∧
    refuses «a_buffer_transfers_its_storage_and_keeps_its_region».«moved» «a_buffer_transfers_its_storage_and_keeps_its_region».«moved».start 1 = true ∧
    ¬ Accepted «a_buffer_transfers_its_storage_and_keeps_its_region».«moved» ∧
    Accepted «a_buffer_transfers_its_storage_and_keeps_its_region».«new_holder_2» ∧
    refuses «a_buffer_transfers_its_storage_and_keeps_its_region».«moved_2» «a_buffer_transfers_its_storage_and_keeps_its_region».«moved_2».start 1 = true ∧
    ¬ Accepted «a_buffer_transfers_its_storage_and_keeps_its_region».«moved_2» ∧
    Accepted «forwarding_a_spilled_region_requires_its_actual_anchor».«forward_region» ∧
    Accepted «forwarding_a_spilled_region_requires_its_actual_anchor».«forward_region_2» ∧
    Accepted «a_region_result_field_only_publishes_the_declared_hold».«left_field» ∧
    Accepted «captured_pointer_permissions_follow_the_word_through_a_join».«mut_capture» ∧
    Accepted «forwarding_a_parameter_buffer_requires_its_region_witness».«actual_region» ∧
    Accepted «forwarding_a_parameter_buffer_requires_its_region_witness».«other_region» ∧
    Accepted «copying_a_nested_locator_requires_its_region_at_exit».«anchored_locator» ∧
    Accepted «a_lend_copy_of_a_view_is_shared_until_it_is_refilled».«replaced_list» ∧
    Accepted «a_sealed_blob_data_word_cannot_recover_write_authority».«frozen_read» ∧
    Accepted «a_sealed_blob_data_word_cannot_recover_write_authority».«buffer_write» ∧
    refuses «ownership_refuses_to_drop_a_copy_of_a_view_payload».«view_payload_copy» «ownership_refuses_to_drop_a_copy_of_a_view_payload».«view_payload_copy».start 1 = true ∧
    refuses «ownership_refuses_to_drop_a_copy_of_a_view_payload».«view_payload_copy_2» «ownership_refuses_to_drop_a_copy_of_a_view_payload».«view_payload_copy_2».start 2 = true ∧
    refuses «ownership_refuses_to_drop_a_copy_of_a_view_payload».«view_payload_copy_3» «ownership_refuses_to_drop_a_copy_of_a_view_payload».«view_payload_copy_3».start 1 = true ∧
    refuses «ownership_refuses_to_drop_a_view_parameters_place».«dropped» «ownership_refuses_to_drop_a_view_parameters_place».«dropped».start 1 = true ∧
    ¬ Accepted «ownership_refuses_to_drop_a_view_parameters_place».«dropped» ∧
    Accepted «ownership_refuses_to_drop_a_view_parameters_place».«taken» ∧
    Accepted «a_drop_through_a_join_follows_the_flag_of_the_join_moved_into_it».«moved» ∧
    refuses «a_drop_through_a_join_follows_the_flag_of_the_join_moved_into_it».«kept» «a_drop_through_a_join_follows_the_flag_of_the_join_moved_into_it».«kept».start 7 = true ∧
    ¬ Accepted «a_drop_through_a_join_follows_the_flag_of_the_join_moved_into_it».«kept» ∧
    refuses «a_drop_through_a_join_reads_what_the_join_is_bound_to».«bound» «a_drop_through_a_join_reads_what_the_join_is_bound_to».«bound».start 3 = true ∧
    Accepted «a_drop_through_a_join_reads_what_the_join_is_bound_to».«rewritten» ∧
    Accepted «invalidate_respects_join_binding».«invalidate_unbound_join» ∧
    refuses «invalidate_respects_join_binding».«invalidate_bound_join» «invalidate_respects_join_binding».«invalidate_bound_join».start 4 = true ∧
    ¬ Accepted «invalidate_respects_join_binding».«invalidate_bound_join» ∧
    Accepted «a_rows_borrow_words_are_proven_apart_where_they_are_filled».«ro_overlap» ∧
    Accepted «a_rows_borrow_words_are_proven_apart_where_they_are_filled».«mut_one_hop_apart» ∧
    Accepted «a_mut_argument_cannot_overlap_a_view_in_another_arguments_row».«slice_apart» ∧
    Accepted «a_mut_argument_cannot_overlap_a_view_in_another_arguments_row».«lend_apart» ∧
    ∀ f : Fault, ∃ P : Prog, Reachable P (.fault f) :=
  ⟨«ownership_rejects_a_drop_repeated_on_its_failure_edge».«once».accepted,
    «ownership_rejects_a_drop_repeated_on_its_failure_edge».«twice».refused,
    «ownership_rejects_a_drop_repeated_on_its_failure_edge».«twice».rejected,
    «ownership_follows_a_joined_pointer_along_its_edge».«loop».accepted,
    «ownership_follows_a_joined_pointer_along_its_edge».«twice».refused,
    «ownership_follows_a_joined_pointer_along_its_edge».«twice».rejected,
    «ownership_follows_a_joined_pointer_along_its_edge».«after».refused,
    «ownership_follows_a_joined_pointer_along_its_edge».«after».rejected,
    «ownership_rejects_a_view_used_after_its_anchor_is_dropped».«owned».accepted,
    «ownership_rejects_a_view_used_after_its_anchor_is_dropped».«view».refused,
    «ownership_rejects_a_view_used_after_its_anchor_is_dropped».«view».rejected,
    «ownership_rejects_a_view_used_after_its_anchor_is_dropped».«projected loan».accepted,
    «ownership_rejects_a_view_used_after_its_anchor_is_dropped».«projected loan_2».accepted,
    «ownership_drops_a_joined_place_only_where_the_join_is_bound».«cleared».accepted,
    «ownership_drops_a_joined_place_only_where_the_join_is_bound».«kept».refused,
    «ownership_drops_a_joined_place_only_where_the_join_is_bound».«kept».rejected,
    «ownership_drops_a_joined_place_only_where_the_join_is_bound».«cleared_2».accepted,
    «ownership_drops_a_joined_place_only_where_the_join_is_bound».«kept_2».refused,
    «ownership_drops_a_joined_place_only_where_the_join_is_bound».«kept_2».rejected,
    «ownership_rejects_entry_backedge_stale_flag_nonstore_flag_and_partial_write».«entry_edge».refused,
    «ownership_rejects_entry_backedge_stale_flag_nonstore_flag_and_partial_write».«entry_edge».rejected,
    «ownership_rejects_entry_backedge_stale_flag_nonstore_flag_and_partial_write».«stale_flag_read».refused,
    «ownership_rejects_entry_backedge_stale_flag_nonstore_flag_and_partial_write».«stale_flag_read».rejected,
    «ownership_rejects_entry_backedge_stale_flag_nonstore_flag_and_partial_write».«fresh_flag_read».accepted,
    «ownership_rejects_entry_backedge_stale_flag_nonstore_flag_and_partial_write».«copy_into_flag».refused,
    «ownership_rejects_entry_backedge_stale_flag_nonstore_flag_and_partial_write».«copy_into_flag».rejected,
    «ownership_rejects_entry_backedge_stale_flag_nonstore_flag_and_partial_write».«partial_write».refused,
    «ownership_rejects_entry_backedge_stale_flag_nonstore_flag_and_partial_write».«partial_write».rejected,
    «ownership_rejects_dead_anchor_and_escaping_local_returns».«dead_anchor».refused,
    «ownership_rejects_dead_anchor_and_escaping_local_returns».«dead_anchor».rejected,
    «wf_module_with_budget_bounds_scratch_and_deadline».«budgeted».accepted,
    «mutable_call_checks_the_places_carried_by_block_parameters».«siblings».accepted,
    «storage_dead_leaves_a_dropped_place_dropped».«reuse».accepted,
    «storage_dead_leaves_a_dropped_place_dropped».«dead».refused,
    «storage_dead_leaves_a_dropped_place_dropped».«dead».rejected,
    «rewriting_an_anchor_ends_the_view_at_the_write».«before».accepted,
    «rewriting_an_anchor_ends_the_view_at_the_write».«after».refused,
    «rewriting_an_anchor_ends_the_view_at_the_write».«after».rejected,
    «a_parameter_that_may_be_a_slot_or_a_heap_pointer_is_a_join».«built».accepted,
    «a_parameter_that_may_be_a_slot_or_a_heap_pointer_is_a_join».«revived».refused,
    «a_parameter_that_may_be_a_slot_or_a_heap_pointer_is_a_join».«revived».rejected,
    «an_edge_into_the_entry_block_keeps_each_pointer_parameter».«same».accepted,
    «a_join_keeps_its_places_through_pointer_and_through_another_join».«laundered».refused,
    «a_join_keeps_its_places_through_pointer_and_through_another_join».«laundered».rejected,
    «a_join_keeps_its_places_through_pointer_and_through_another_join».«forwarded».refused,
    «a_join_keeps_its_places_through_pointer_and_through_another_join».«forwarded».rejected,
    «a_view_reached_through_a_join_ends_with_its_anchor».«before».accepted,
    «a_view_reached_through_a_join_ends_with_its_anchor».«after».refused,
    «a_view_reached_through_a_join_ends_with_its_anchor».«after».rejected,
    «a_borrowed_box_stored_into_a_holder_is_a_forged_owner».«forged».refused,
    «a_borrowed_box_stored_into_a_holder_is_a_forged_owner».«forged».rejected,
    «a_borrowed_box_stored_into_a_holder_is_a_forged_owner».«moved».accepted,
    «a_taken_box_word_leaves_its_holder_dropped».«taken_read».refused,
    «a_taken_box_word_leaves_its_holder_dropped».«taken_read».rejected,
    «a_taken_box_word_leaves_its_holder_dropped».«taken_drop».refused,
    «a_taken_box_word_leaves_its_holder_dropped».«taken_drop».rejected,
    «one_owner_given_to_two_own_parameters_is_consumed_twice».«given_twice».refused,
    «one_owner_given_to_two_own_parameters_is_consumed_twice».«given_twice».rejected,
    «one_owner_given_to_two_own_parameters_is_consumed_twice».«given_once».accepted,
    «a_loop_freeing_its_owner_each_trip_is_consumed_twice».«loop_free».refused,
    «a_loop_freeing_its_owner_each_trip_is_consumed_twice».«loop_free».rejected,
    «a_loop_freeing_its_owner_each_trip_is_consumed_twice».«free_once».accepted,
    «a_consumed_owner_is_neither_used_nor_given_twice».«freed_borrowed».accepted,
    «a_consumed_owner_is_neither_used_nor_given_twice».«edge_freed».refused,
    «a_consumed_owner_is_neither_used_nor_given_twice».«edge_freed».rejected,
    «a_consumed_owner_is_neither_used_nor_given_twice».«edge_twice».refused,
    «a_consumed_owner_is_neither_used_nor_given_twice».«edge_twice».rejected,
    «a_join_of_an_owner_and_a_borrow_is_refused».«owner_or_null».accepted,
    «a_borrow_stored_into_a_mut_parameter_is_one_the_signature_keeps».«kept».accepted,
    «releasing_a_borrowed_counted_holder_is_a_forged_owner».«release_borrowed».refused,
    «releasing_a_borrowed_counted_holder_is_a_forged_owner».«release_borrowed».rejected,
    «releasing_a_borrowed_counted_holder_is_a_forged_owner».«release_taken».accepted,
    «an_installed_block_belongs_to_its_carrier».«freed_installed».refused,
    «an_installed_block_belongs_to_its_carrier».«freed_installed».rejected,
    «an_installed_block_belongs_to_its_carrier».«installed_twice».refused,
    «an_installed_block_belongs_to_its_carrier».«installed_twice».rejected,
    «an_installed_block_belongs_to_its_carrier».«installed_once».accepted,
    «a_push_needs_a_proof_of_room».«push_at_cap».refused,
    «a_push_needs_a_proof_of_room».«push_at_cap».rejected,
    «a_push_needs_a_proof_of_room».«push_below_cap».accepted,
    «an_element_hole_does_not_live_across_a_call».«call_in_hole».refused,
    «an_element_hole_does_not_live_across_a_call».«call_in_hole».rejected,
    «an_element_hole_does_not_live_across_a_call».«refilled_in_place».accepted,
    «a_pointer_to_a_popped_element_is_stale».«walk_before_pop».accepted,
    «a_raw_data_store_is_refused».«smaller_block».refused,
    «a_raw_data_store_is_refused».«smaller_block».rejected,
    «a_sub_field_hole_hides_every_element».«read_in_hole».refused,
    «a_sub_field_hole_hides_every_element».«read_in_hole».rejected,
    «a_sub_field_hole_hides_every_element».«read_after_refill».accepted,
    «a_ranged_move_out_of_owning_elements_is_refused».«ranged_move».refused,
    «a_ranged_move_out_of_owning_elements_is_refused».«ranged_move».rejected,
    «a_ranged_move_out_of_owning_elements_is_refused».«empty_ranged_move».accepted,
    «an_install_with_live_elements_is_refused».«install_len_4».refused,
    «an_install_with_live_elements_is_refused».«install_len_4».rejected,
    «an_install_with_live_elements_is_refused».«install_len_0».accepted,
    «a_hole_is_one_element_refilled_whole_in_its_block».«second_hole».refused,
    «a_hole_is_one_element_refilled_whole_in_its_block».«second_hole».rejected,
    «a_hole_is_one_element_refilled_whole_in_its_block».«part_written».refused,
    «a_hole_is_one_element_refilled_whole_in_its_block».«part_written».rejected,
    «a_hole_is_one_element_refilled_whole_in_its_block».«across_edge».refused,
    «a_hole_is_one_element_refilled_whole_in_its_block».«across_edge».rejected,
    «a_hole_is_one_element_refilled_whole_in_its_block».«refilled_whole».accepted,
    «a_columns_row_is_held_to_the_element_ledger».«popped».accepted,
    «a_pointer_remade_from_a_join_keeps_the_joins_state».«whole_ok».accepted,
    «a_pointer_remade_from_a_join_keeps_the_joins_state».«whole_twice».refused,
    «a_pointer_remade_from_a_join_keeps_the_joins_state».«whole_twice».rejected,
    «a_pointer_remade_from_a_join_keeps_the_joins_state».«whole_mid_drop».refused,
    «a_pointer_remade_from_a_join_keeps_the_joins_state».«whole_mid_drop».rejected,
    «a_pointer_remade_from_a_join_keeps_the_joins_state».«whole_dropped_arm».accepted,
    «a_pointer_remade_from_a_join_keeps_the_joins_state».«whole_undropped_check».refused,
    «a_pointer_remade_from_a_join_keeps_the_joins_state».«whole_undropped_check».rejected,
    «a_pointer_remade_from_a_join_keeps_the_joins_state».«field_ok».accepted,
    «a_pointer_remade_from_a_join_keeps_the_joins_state».«field_stale».refused,
    «a_pointer_remade_from_a_join_keeps_the_joins_state».«field_stale».rejected,
    «a_pointer_remade_from_a_join_keeps_the_joins_state».«field_mid_drop».refused,
    «a_pointer_remade_from_a_join_keeps_the_joins_state».«field_mid_drop».rejected,
    «a_pointer_remade_from_a_join_keeps_the_joins_state».«field_parent_drop».refused,
    «a_pointer_remade_from_a_join_keeps_the_joins_state».«field_parent_drop».rejected,
    «ownership_drops_a_field_handed_on_through_a_second_join_alone».«sibling».accepted,
    «ownership_drops_a_field_handed_on_through_a_second_join_alone».«whole».refused,
    «ownership_drops_a_field_handed_on_through_a_second_join_alone».«whole».rejected,
    «ownership_drops_a_field_handed_on_through_a_second_join_alone».«field».refused,
    «ownership_drops_a_field_handed_on_through_a_second_join_alone».«field».rejected,
    «ownership_drops_a_field_handed_on_through_a_second_join_alone».«beside».refused,
    «ownership_drops_a_field_handed_on_through_a_second_join_alone».«beside».rejected,
    «ownership_drops_a_field_handed_on_through_a_second_join_alone».«either».refused,
    «ownership_drops_a_field_handed_on_through_a_second_join_alone».«either».rejected,
    «a_borrow_of_a_dropped_box_is_stale».«live_box».accepted,
    «a_pointer_into_a_grown_carrier_is_stale».«not_grown».accepted,
    «a_non_taking_word_holds_its_region_token».«live_token».accepted,
    «a_word_holding_a_pointer_to_a_dead_slot_is_stale».«live_slot».accepted,
    «a_word_holding_a_pointer_to_a_dead_slot_is_stale».«rewritten_word».accepted,
    «a_word_holding_a_pointer_to_a_dead_slot_is_stale».«dead_pointer».refused,
    «a_word_holding_a_pointer_to_a_dead_slot_is_stale».«dead_pointer».rejected,
    «a_word_holding_a_pointer_to_a_dead_slot_is_stale».«live_pointer».accepted,
    «a_pointer_to_an_overwritten_case_field_is_stale».«same_case».accepted,
    «a_pointer_to_an_overwritten_case_field_is_stale».«case_again».accepted,
    «a_pointer_to_an_overwritten_case_field_is_stale».«boxed_same_case».accepted,
    «a_pointer_to_an_overwritten_case_field_is_stale».«chain».accepted,
    «a_counted_payload_written_without_try_unwrap_is_shared».«unique».accepted,
    «a_counted_payload_shared_after_try_unwrap_is_shared».«shared_after».accepted,
    «a_pointer_read_from_a_view_is_not_written_through».«view_read».accepted,
    «a_pointer_read_from_a_view_is_not_written_through».«mut_write».accepted,
    «a_lent_copy_of_a_given_up_box_is_stale».«live_source».accepted,
    «a_walk_through_a_borrow_to_a_dropped_field_is_refused».«live_field».accepted,
    «a_walk_through_a_borrow_to_a_dropped_field_is_refused».«taken_word».accepted,
    «a_pointer_into_a_freed_block_is_stale».«freed_block».refused,
    «a_pointer_into_a_freed_block_is_stale».«freed_block».rejected,
    «a_pointer_into_a_freed_block_is_stale».«live_block».accepted,
    «a_pointer_into_a_freed_block_is_stale».«given_block».refused,
    «a_pointer_into_a_freed_block_is_stale».«given_block».rejected,
    «a_pointer_into_a_freed_block_is_stale».«given_live».accepted,
    «a_view_carrier_dies_with_its_block».«live_view».accepted,
    «a_view_carrier_dies_with_its_block».«write_live_buffer».accepted,
    «a_freed_block_does_not_leave_in_a_view».«leaked_out».accepted,
    «a_region_block_dies_with_its_region».«open_region».accepted,
    «a_borrow_behind_a_box_is_stale_across_a_view_call».«live_before_view_call».accepted,
    «a_borrow_behind_a_box_is_stale_across_a_view_call».«direct_slice_survives_view_call».accepted,
    «joined_slice_hold_in_loop_checks_only_the_active_arm».«valid_loop_join».accepted,
    «joined_slice_hold_in_loop_checks_only_the_active_arm».«dropped_after_join».refused,
    «joined_slice_hold_in_loop_checks_only_the_active_arm».«dropped_after_join».rejected,
    «joined_two_slice_arms_in_loop_preserve_soundness».«valid_two_slices».accepted,
    «view_capture_stops_at_box_holder_barrier_but_keeps_other_writes_refused».«cell_in_view_closure».accepted,
    «a_region_allocation_keeps_its_region_when_published».«anchored».accepted,
    «a_region_allocation_keeps_its_region_when_published».«replaced».accepted,
    «a_region_allocation_keeps_its_region_when_published».«anchored_2».accepted,
    «a_region_allocation_keeps_its_region_when_published».«replaced_2».accepted,
    «moving_a_buffer_from_a_mut_parameter_requires_a_refill».«hole».refused,
    «moving_a_buffer_from_a_mut_parameter_requires_a_refill».«hole».rejected,
    «moving_a_buffer_from_a_mut_parameter_requires_a_refill».«refilled».accepted,
    «a_failed_call_may_leave_a_region_hold_in_its_mut_argument».«mut_failure_cleared».accepted,
    «a_region_anchor_does_not_publish_a_whole_lend».«frozen».accepted,
    «refilling_the_result_removes_its_holder_dependency».«replaced_lend».accepted,
    «a_mut_call_may_preserve_the_callers_region_hold».«anchored_mut_call».accepted,
    «retagging_preserves_only_the_selected_payloads_region_hold».«cleared_case_region».accepted,
    «copying_a_region_free_result_payload_does_not_keep_its_siblings_region».«return_scalar_error».accepted,
    «copying_a_region_free_result_payload_does_not_keep_its_siblings_region».«return_labelled_error».accepted,
    «a_buffer_transfers_its_storage_and_keeps_its_region».«second_install».refused,
    «a_buffer_transfers_its_storage_and_keeps_its_region».«second_install».rejected,
    «a_buffer_transfers_its_storage_and_keeps_its_region».«new_holder».accepted,
    «a_buffer_transfers_its_storage_and_keeps_its_region».«moved».refused,
    «a_buffer_transfers_its_storage_and_keeps_its_region».«moved».rejected,
    «a_buffer_transfers_its_storage_and_keeps_its_region».«new_holder_2».accepted,
    «a_buffer_transfers_its_storage_and_keeps_its_region».«moved_2».refused,
    «a_buffer_transfers_its_storage_and_keeps_its_region».«moved_2».rejected,
    «forwarding_a_spilled_region_requires_its_actual_anchor».«forward_region».accepted,
    «forwarding_a_spilled_region_requires_its_actual_anchor».«forward_region_2».accepted,
    «a_region_result_field_only_publishes_the_declared_hold».«left_field».accepted,
    «captured_pointer_permissions_follow_the_word_through_a_join».«mut_capture».accepted,
    «forwarding_a_parameter_buffer_requires_its_region_witness».«actual_region».accepted,
    «forwarding_a_parameter_buffer_requires_its_region_witness».«other_region».accepted,
    «copying_a_nested_locator_requires_its_region_at_exit».«anchored_locator».accepted,
    «a_lend_copy_of_a_view_is_shared_until_it_is_refilled».«replaced_list».accepted,
    «a_sealed_blob_data_word_cannot_recover_write_authority».«frozen_read».accepted,
    «a_sealed_blob_data_word_cannot_recover_write_authority».«buffer_write».accepted,
    «ownership_refuses_to_drop_a_copy_of_a_view_payload».«view_payload_copy».refused,
    «ownership_refuses_to_drop_a_copy_of_a_view_payload».«view_payload_copy_2».refused,
    «ownership_refuses_to_drop_a_copy_of_a_view_payload».«view_payload_copy_3».refused,
    «ownership_refuses_to_drop_a_view_parameters_place».«dropped».refused,
    «ownership_refuses_to_drop_a_view_parameters_place».«dropped».rejected,
    «ownership_refuses_to_drop_a_view_parameters_place».«taken».accepted,
    «a_drop_through_a_join_follows_the_flag_of_the_join_moved_into_it».«moved».accepted,
    «a_drop_through_a_join_follows_the_flag_of_the_join_moved_into_it».«kept».refused,
    «a_drop_through_a_join_follows_the_flag_of_the_join_moved_into_it».«kept».rejected,
    «a_drop_through_a_join_reads_what_the_join_is_bound_to».«bound».refused,
    «a_drop_through_a_join_reads_what_the_join_is_bound_to».«rewritten».accepted,
    «invalidate_respects_join_binding».«invalidate_unbound_join».accepted,
    «invalidate_respects_join_binding».«invalidate_bound_join».refused,
    «invalidate_respects_join_binding».«invalidate_bound_join».rejected,
    «a_rows_borrow_words_are_proven_apart_where_they_are_filled».«ro_overlap».accepted,
    «a_rows_borrow_words_are_proven_apart_where_they_are_filled».«mut_one_hop_apart».accepted,
    «a_mut_argument_cannot_overlap_a_view_in_another_arguments_row».«slice_apart».accepted,
    «a_mut_argument_cannot_overlap_a_view_in_another_arguments_row».«lend_apart».accepted,
    every_fault_has_canary⟩

end Hirsel.CoreIR.Own.Fixture
