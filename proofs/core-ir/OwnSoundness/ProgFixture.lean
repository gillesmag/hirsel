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

/-- `solve`'s block start states. -/
def «ownership_rejects_a_drop_repeated_on_its_failure_edge».«once».start : Nat → Option AState := table «ownership_rejects_a_drop_repeated_on_its_failure_edge».«once» [
    some ⟨[3], [], [], [false]⟩,
    some ⟨[12], [], [], [false]⟩,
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

/-- `solve`'s block start states. -/
def «ownership_rejects_a_drop_repeated_on_its_failure_edge».«twice».start : Nat → Option AState := table «ownership_rejects_a_drop_repeated_on_its_failure_edge».«twice» [
    some ⟨[3], [], [], [false]⟩,
    some ⟨[12], [], [], [false]⟩,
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
    ], .other [] [⟨1, []⟩]⟩,
    ⟨[
    ], .other [] [⟨2, []⟩, ⟨3, []⟩]⟩,
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .write 0], none, false⟩,
    ], .other [] [⟨4, [(4, .at ⟨0, [], false⟩)]⟩]⟩,
    ⟨[
      ⟨[.begin 1], none, false⟩,
      ⟨[.use 1, .write 2], none, false⟩,
    ], .other [] [⟨4, [(4, .at ⟨1, [], false⟩)]⟩]⟩,
    ⟨[
      ⟨[.drop 3], none, true⟩,
    ], .other [] [⟨1, []⟩, ⟨5, []⟩]⟩,
    ⟨[
    ], .other [] []⟩,
  ]

/-- `solve`'s block start states. -/
def «ownership_follows_a_joined_pointer_along_its_edge».«loop».start : Nat → Option AState := table «ownership_follows_a_joined_pointer_along_its_edge».«loop» [
    some ⟨[3, 3, 3, 3, 3], [], [], [false, false, false]⟩,
    some ⟨[15, 15, 15, 15, 15], [], [], [false, false, false]⟩,
    some ⟨[15, 15, 15, 15, 15], [], [], [false, false, false]⟩,
    some ⟨[15, 15, 15, 15, 15], [], [], [false, false, false]⟩,
    some ⟨[15, 15, 3, 15, 15], [], [], [false, false, false]⟩,
    some ⟨[15, 15, 12, 15, 15], [], [], [false, false, false]⟩,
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
    ], .other [] [⟨1, []⟩]⟩,
    ⟨[
    ], .other [] [⟨2, []⟩, ⟨3, []⟩]⟩,
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .write 0], none, false⟩,
    ], .other [] [⟨4, [(4, .at ⟨0, [], false⟩)]⟩]⟩,
    ⟨[
      ⟨[.begin 1], none, false⟩,
      ⟨[.use 1, .write 2], none, false⟩,
    ], .other [] [⟨4, [(4, .at ⟨1, [], false⟩)]⟩]⟩,
    ⟨[
      ⟨[.drop 3], none, true⟩,
      ⟨[.drop 3], none, true⟩,
    ], .other [] [⟨1, []⟩, ⟨5, []⟩]⟩,
    ⟨[
    ], .other [] []⟩,
  ]

/-- `solve`'s block start states. -/
def «ownership_follows_a_joined_pointer_along_its_edge».«twice».start : Nat → Option AState := table «ownership_follows_a_joined_pointer_along_its_edge».«twice» [
    some ⟨[3, 3, 3, 3, 3], [], [], [false, false, false]⟩,
    some ⟨[15, 15, 15, 15, 15], [], [], [false, false, false]⟩,
    some ⟨[15, 15, 15, 15, 15], [], [], [false, false, false]⟩,
    some ⟨[15, 15, 15, 15, 15], [], [], [false, false, false]⟩,
    some ⟨[15, 15, 3, 15, 15], [], [], [false, false, false]⟩,
    some ⟨[15, 15, 12, 15, 15], [], [], [false, false, false]⟩,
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
  tracked := [⟨0, [], false⟩, ⟨4, [], false⟩]
  cells := [.pair ⟨0, [], false⟩ none,
    .pair ⟨4, [], false⟩ none,
    .bind ⟨0, [], false⟩ ⟨4, [], false⟩ 0 none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .write 0], none, false⟩,
    ], .other [] [⟨1, []⟩]⟩,
    ⟨[
    ], .other [] [⟨2, []⟩, ⟨3, []⟩]⟩,
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .write 0], none, false⟩,
    ], .other [] [⟨4, [(4, .at ⟨0, [], false⟩)]⟩]⟩,
    ⟨[
      ⟨[.begin 1], none, false⟩,
      ⟨[.use 1, .write 2], none, false⟩,
    ], .other [] [⟨4, [(4, .at ⟨1, [], false⟩)]⟩]⟩,
    ⟨[
      ⟨[.drop 0], none, true⟩,
      ⟨[.use 3, .write 1], none, false⟩,
    ], .other [] [⟨5, []⟩]⟩,
    ⟨[
    ], .other [] []⟩,
  ]

/-- `solve`'s block start states. -/
def «ownership_follows_a_joined_pointer_along_its_edge».«after».start : Nat → Option AState := table «ownership_follows_a_joined_pointer_along_its_edge».«after» [
    some ⟨[3, 3, 3], [], [], [false, false]⟩,
    some ⟨[3, 3, 3], [], [], [false, false]⟩,
    some ⟨[3, 3, 3], [], [], [false, false]⟩,
    some ⟨[3, 3, 3], [], [], [false, false]⟩,
    some ⟨[3, 3, 15], [], [], [false, false]⟩,
    some ⟨[12, 15, 15], [], [], [false, false]⟩,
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
    ], .other [] [⟨1, []⟩]⟩,
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.write 0], none, false⟩,
      ⟨[], (some 2), false⟩,
      ⟨[.begin 1], none, false⟩,
      ⟨[.write 1, .use 2], (some 2), false⟩,
      ⟨[.drop 3], (some 4), true⟩,
    ], .other [] [⟨5, [(3, .at ⟨1, [], false⟩)]⟩]⟩,
    ⟨[
      ⟨[.drop 4], (some 3), true⟩,
    ], .other [] [⟨3, []⟩]⟩,
    ⟨[
    ], .other [] []⟩,
    ⟨[
    ], .other [] []⟩,
    ⟨[
      ⟨[.use 5], none, false⟩,
    ], .other [] []⟩,
  ]

/-- `solve`'s block start states. -/
def «ownership_rejects_a_view_used_after_its_anchor_is_dropped».«owned».start : Nat → Option AState := table «ownership_rejects_a_view_used_after_its_anchor_is_dropped».«owned» [
    some ⟨[3], [], [], [false]⟩,
    some ⟨[3], [], [], [false]⟩,
    some ⟨[3], [], [], [false]⟩,
    some ⟨[12], [], [], [false]⟩,
    some ⟨[12], [], [], [false]⟩,
    some ⟨[12], [], [], [false]⟩,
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
    ], .other [] [⟨1, []⟩]⟩,
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.write 0], none, false⟩,
      ⟨[], (some 2), false⟩,
      ⟨[.begin 1], none, false⟩,
      ⟨[.write 1, .use 2, .lend 0], (some 2), false⟩,
      ⟨[.drop 3], (some 4), true⟩,
    ], .other [] [⟨5, [(3, .at ⟨1, [], false⟩)]⟩]⟩,
    ⟨[
      ⟨[.drop 4], (some 3), true⟩,
    ], .other [] [⟨3, []⟩]⟩,
    ⟨[
    ], .other [] []⟩,
    ⟨[
    ], .other [] []⟩,
    ⟨[
      ⟨[.use 5], none, false⟩,
    ], .other [] []⟩,
  ]

/-- `solve`'s block start states. -/
def «ownership_rejects_a_view_used_after_its_anchor_is_dropped».«view».start : Nat → Option AState := table «ownership_rejects_a_view_used_after_its_anchor_is_dropped».«view» [
    some ⟨[3, 3], [false], [], [false, false]⟩,
    some ⟨[3, 3], [false], [], [false, false]⟩,
    some ⟨[3, 3], [false], [], [false, false]⟩,
    some ⟨[12, 3], [false], [], [false, false]⟩,
    some ⟨[12, 15], [true], [], [false, false]⟩,
    some ⟨[12, 15], [true], [], [false, false]⟩,
  ]

set_option maxRecDepth 100000 in
theorem «ownership_rejects_a_view_used_after_its_anchor_is_dropped».«view».refused : refuses «ownership_rejects_a_view_used_after_its_anchor_is_dropped».«view» «ownership_rejects_a_view_used_after_its_anchor_is_dropped».«view».start 5 = true := by
  decide +kernel

set_option maxRecDepth 100000 in
theorem «ownership_rejects_a_view_used_after_its_anchor_is_dropped».«view».rejected : ¬ Accepted «ownership_rejects_a_view_used_after_its_anchor_is_dropped».«view» :=
  rejected_of_faults (ks := [.useAfterDrop, .danglingView]) (fuel := 40) (by decide +kernel)

/-- `ownership_rejects_a_view_used_after_its_anchor_is_dropped/projected loan`: accepted. -/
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
    ], .other [] [⟨1, []⟩]⟩,
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.write 0], none, false⟩,
      ⟨[], (some 2), false⟩,
      ⟨[.begin 1], none, false⟩,
      ⟨[.use 2], (some 2), false⟩,
    ], .other [] [⟨5, [(3, .none)]⟩]⟩,
    ⟨[
      ⟨[.drop 4], (some 3), true⟩,
    ], .other [] [⟨3, []⟩]⟩,
    ⟨[
    ], .other [] []⟩,
    ⟨[
    ], .other [] []⟩,
    ⟨[
      ⟨[.use 5], none, false⟩,
    ], .other [] []⟩,
  ]

/-- `solve`'s block start states. -/
def «ownership_rejects_a_view_used_after_its_anchor_is_dropped».«projected loan».start : Nat → Option AState := table «ownership_rejects_a_view_used_after_its_anchor_is_dropped».«projected loan» [
    some ⟨[3], [], [], [false]⟩,
    some ⟨[3], [], [], [false]⟩,
    some ⟨[3], [], [], [false]⟩,
    some ⟨[12], [], [], [false]⟩,
    none,
    some ⟨[3], [], [], [false]⟩,
  ]

set_option maxRecDepth 100000 in
theorem «ownership_rejects_a_view_used_after_its_anchor_is_dropped».«projected loan».accepted : Accepted «ownership_rejects_a_view_used_after_its_anchor_is_dropped».«projected loan» :=
  ⟨«ownership_rejects_a_view_used_after_its_anchor_is_dropped».«projected loan».start, by decide +kernel⟩

/-- `ownership_rejects_a_view_used_after_its_anchor_is_dropped/projected loan_2`: accepted. -/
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
    ], .other [] [⟨1, []⟩]⟩,
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.write 0], none, false⟩,
      ⟨[], (some 2), false⟩,
      ⟨[.begin 1], none, false⟩,
      ⟨[.use 2], (some 2), false⟩,
      ⟨[.drop 3], (some 4), true⟩,
    ], .other [] [⟨5, [(3, .none)]⟩]⟩,
    ⟨[
      ⟨[.drop 4], (some 3), true⟩,
    ], .other [] [⟨3, []⟩]⟩,
    ⟨[
    ], .other [] []⟩,
    ⟨[
    ], .other [] []⟩,
    ⟨[
      ⟨[.use 5], none, false⟩,
    ], .other [] []⟩,
  ]

/-- `solve`'s block start states. -/
def «ownership_rejects_a_view_used_after_its_anchor_is_dropped».«projected loan_2».start : Nat → Option AState := table «ownership_rejects_a_view_used_after_its_anchor_is_dropped».«projected loan_2» [
    some ⟨[3], [], [], [false]⟩,
    some ⟨[3], [], [], [false]⟩,
    some ⟨[3], [], [], [false]⟩,
    some ⟨[12], [], [], [false]⟩,
    some ⟨[12], [], [], [false]⟩,
    some ⟨[12], [], [], [false]⟩,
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
  tracked := [⟨0, [], false⟩, ⟨1, [], false⟩, ⟨5, [], false⟩]
  cells := [.pair ⟨0, [], false⟩ none,
    .pair ⟨1, [], false⟩ none,
    .pair ⟨5, [], false⟩ none,
    .pair ⟨1, [], false⟩ (some 2),
    .bind ⟨0, [], false⟩ ⟨5, [], false⟩ 0 none,
    .bind ⟨1, [], false⟩ ⟨5, [], false⟩ 1 none,
    .bind ⟨1, [], false⟩ ⟨5, [], false⟩ 3 (some 2)]
  borrows := []
  reads := [2]
  blocks := [
    ⟨[
      ⟨[.begin 1], none, false⟩,
      ⟨[.use 1, .write 2], none, false⟩,
      ⟨[.begin 2, .flag 2 none], none, false⟩,
      ⟨[.write 4, .flag 2 (some true)], none, false⟩,
    ], .other [] [⟨1, []⟩, ⟨2, []⟩]⟩,
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .write 0], none, false⟩,
    ], .other [] [⟨3, [(4, .at ⟨0, [], false⟩)]⟩]⟩,
    ⟨[
      ⟨[.write 4, .flag 2 (some false)], none, false⟩,
    ], .other [] [⟨3, [(4, .at ⟨1, [], false⟩)]⟩]⟩,
    ⟨[
      ⟨[.drop 3], none, true⟩,
      ⟨[.use 4, .fresh 0], none, false⟩,
    ], .flagBranch 0 ⟨4, []⟩ ⟨5, []⟩⟩,
    ⟨[
      ⟨[.drop 2], none, true⟩,
    ], .other [] [⟨5, []⟩]⟩,
    ⟨[
    ], .other [] []⟩,
  ]

/-- `solve`'s block start states. -/
def «ownership_drops_a_joined_place_only_where_the_join_is_bound».«cleared».start : Nat → Option AState := table «ownership_drops_a_joined_place_only_where_the_join_is_bound».«cleared» [
    some ⟨[3, 3, 3, 3, 3, 3, 3], [], [true], [false, false, false]⟩,
    some ⟨[3, 3, 3, 1, 3, 3, 1], [], [true], [false, false, false]⟩,
    some ⟨[3, 3, 3, 1, 3, 3, 1], [], [true], [false, false, false]⟩,
    some ⟨[3, 3, 3, 3, 15, 15, 9], [], [true], [false, false, false]⟩,
    some ⟨[15, 15, 12, 1, 15, 15, 1], [], [false], [false, false, false]⟩,
    some ⟨[15, 15, 12, 14, 15, 15, 9], [], [false], [false, false, false]⟩,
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
  tracked := [⟨0, [], false⟩, ⟨1, [], false⟩, ⟨5, [], false⟩]
  cells := [.pair ⟨0, [], false⟩ none,
    .pair ⟨1, [], false⟩ none,
    .pair ⟨5, [], false⟩ none,
    .pair ⟨1, [], false⟩ (some 2),
    .bind ⟨0, [], false⟩ ⟨5, [], false⟩ 0 none,
    .bind ⟨1, [], false⟩ ⟨5, [], false⟩ 1 none,
    .bind ⟨1, [], false⟩ ⟨5, [], false⟩ 3 (some 2)]
  borrows := []
  reads := [2]
  blocks := [
    ⟨[
      ⟨[.begin 1], none, false⟩,
      ⟨[.use 1, .write 2], none, false⟩,
      ⟨[.begin 2, .flag 2 none], none, false⟩,
      ⟨[.write 4, .flag 2 (some true)], none, false⟩,
    ], .other [] [⟨1, []⟩, ⟨2, []⟩]⟩,
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .write 0], none, false⟩,
    ], .other [] [⟨3, [(4, .at ⟨0, [], false⟩)]⟩]⟩,
    ⟨[
    ], .other [] [⟨3, [(4, .at ⟨1, [], false⟩)]⟩]⟩,
    ⟨[
      ⟨[.drop 3], none, true⟩,
      ⟨[.use 4, .fresh 0], none, false⟩,
    ], .flagBranch 0 ⟨4, []⟩ ⟨5, []⟩⟩,
    ⟨[
      ⟨[.drop 2], none, true⟩,
    ], .other [] [⟨5, []⟩]⟩,
    ⟨[
    ], .other [] []⟩,
  ]

/-- `solve`'s block start states. -/
def «ownership_drops_a_joined_place_only_where_the_join_is_bound».«kept».start : Nat → Option AState := table «ownership_drops_a_joined_place_only_where_the_join_is_bound».«kept» [
    some ⟨[3, 3, 3, 3, 3, 3, 3], [], [true], [false, false, false]⟩,
    some ⟨[3, 3, 3, 1, 3, 3, 1], [], [true], [false, false, false]⟩,
    some ⟨[3, 3, 3, 1, 3, 3, 1], [], [true], [false, false, false]⟩,
    some ⟨[3, 3, 3, 1, 15, 15, 5], [], [true], [false, false, false]⟩,
    some ⟨[15, 15, 12, 5, 15, 15, 5], [], [false], [false, false, false]⟩,
    some ⟨[15, 15, 12, 4, 15, 15, 5], [], [false], [false, false, false]⟩,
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
  tracked := [⟨1, [], false⟩, ⟨5, [], false⟩]
  cells := [.pair ⟨1, [], false⟩ none,
    .pair ⟨5, [], false⟩ none,
    .pair ⟨1, [], false⟩ (some 2),
    .bind ⟨1, [], false⟩ ⟨5, [], false⟩ 0 none,
    .bind ⟨1, [], false⟩ ⟨5, [], false⟩ 2 (some 2)]
  borrows := []
  reads := [2]
  blocks := [
    ⟨[
      ⟨[.begin 1], none, false⟩,
      ⟨[.use 1, .write 2], none, false⟩,
      ⟨[.begin 2, .flag 2 none], none, false⟩,
      ⟨[.write 4, .flag 2 (some true)], none, false⟩,
    ], .other [] [⟨1, []⟩, ⟨2, []⟩]⟩,
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .write 0], none, false⟩,
    ], .other [] [⟨3, [(4, .at ⟨0, [], false⟩)]⟩]⟩,
    ⟨[
      ⟨[.write 4, .flag 2 (some false)], none, false⟩,
    ], .other [] [⟨3, [(4, .at ⟨1, [], false⟩)]⟩]⟩,
    ⟨[
      ⟨[.use 4, .fresh 0], none, false⟩,
    ], .flagBranch 0 ⟨4, []⟩ ⟨5, []⟩⟩,
    ⟨[
      ⟨[.drop 2], none, true⟩,
    ], .other [] [⟨5, []⟩]⟩,
    ⟨[
      ⟨[.use 3, .write 1], none, false⟩,
    ], .other [] []⟩,
  ]

/-- `solve`'s block start states. -/
def «ownership_drops_a_joined_place_only_where_the_join_is_bound».«cleared_2».start : Nat → Option AState := table «ownership_drops_a_joined_place_only_where_the_join_is_bound».«cleared_2» [
    some ⟨[3, 3, 3, 3, 3], [], [true], [false, false]⟩,
    some ⟨[3, 3, 1, 3, 1], [], [true], [false, false]⟩,
    some ⟨[3, 3, 1, 3, 1], [], [true], [false, false]⟩,
    some ⟨[3, 3, 3, 15, 9], [], [true], [false, false]⟩,
    some ⟨[3, 3, 1, 15, 1], [], [false], [false, false]⟩,
    some ⟨[15, 3, 6, 15, 9], [], [false], [false, false]⟩,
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
  tracked := [⟨1, [], false⟩, ⟨5, [], false⟩]
  cells := [.pair ⟨1, [], false⟩ none,
    .pair ⟨5, [], false⟩ none,
    .pair ⟨1, [], false⟩ (some 2),
    .bind ⟨1, [], false⟩ ⟨5, [], false⟩ 0 none,
    .bind ⟨1, [], false⟩ ⟨5, [], false⟩ 2 (some 2)]
  borrows := []
  reads := [2]
  blocks := [
    ⟨[
      ⟨[.begin 1], none, false⟩,
      ⟨[.use 1, .write 2], none, false⟩,
      ⟨[.begin 2, .flag 2 none], none, false⟩,
      ⟨[.write 4, .flag 2 (some true)], none, false⟩,
    ], .other [] [⟨1, []⟩, ⟨2, []⟩]⟩,
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .write 0], none, false⟩,
    ], .other [] [⟨3, [(4, .at ⟨0, [], false⟩)]⟩]⟩,
    ⟨[
    ], .other [] [⟨3, [(4, .at ⟨1, [], false⟩)]⟩]⟩,
    ⟨[
      ⟨[.use 4, .fresh 0], none, false⟩,
    ], .flagBranch 0 ⟨4, []⟩ ⟨5, []⟩⟩,
    ⟨[
      ⟨[.drop 2], none, true⟩,
    ], .other [] [⟨5, []⟩]⟩,
    ⟨[
      ⟨[.use 3, .write 1], none, false⟩,
    ], .other [] []⟩,
  ]

/-- `solve`'s block start states. -/
def «ownership_drops_a_joined_place_only_where_the_join_is_bound».«kept_2».start : Nat → Option AState := table «ownership_drops_a_joined_place_only_where_the_join_is_bound».«kept_2» [
    some ⟨[3, 3, 3, 3, 3], [], [true], [false, false]⟩,
    some ⟨[3, 3, 1, 3, 1], [], [true], [false, false]⟩,
    some ⟨[3, 3, 1, 3, 1], [], [true], [false, false]⟩,
    some ⟨[3, 3, 1, 15, 5], [], [true], [false, false]⟩,
    some ⟨[3, 3, 1, 15, 5], [], [false], [false, false]⟩,
    some ⟨[15, 15, 4, 15, 5], [], [false], [false, false]⟩,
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
    ], .other [] [⟨1, []⟩, ⟨2, []⟩]⟩,
    ⟨[
    ], .other [] [⟨0, [(1, .param 1)]⟩]⟩,
    ⟨[
    ], .other [] []⟩,
  ]

/-- `solve`'s block start states. -/
def «ownership_rejects_entry_backedge_stale_flag_nonstore_flag_and_partial_write».«entry_edge».start : Nat → Option AState := table «ownership_rejects_entry_backedge_stale_flag_nonstore_flag_and_partial_write».«entry_edge» [
    some ⟨[15], [], [], [false]⟩,
    some ⟨[12], [], [], [false]⟩,
    some ⟨[12], [], [], [false]⟩,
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
  tracked := [⟨0, [], false⟩]
  cells := [.pair ⟨0, [], false⟩ none,
    .pair ⟨0, [], false⟩ (some 1)]
  borrows := []
  reads := [1]
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .write 0], none, false⟩,
      ⟨[.begin 1, .flag 1 none], none, false⟩,
      ⟨[.begin 2], none, false⟩,
      ⟨[.write 2, .flag 1 (some true)], none, false⟩,
      ⟨[.use 2, .fresh 0], none, false⟩,
      ⟨[.drop 0], none, true⟩,
      ⟨[.write 2, .flag 1 (some false)], none, false⟩,
    ], .flagBranch 0 ⟨1, []⟩ ⟨2, []⟩⟩,
    ⟨[
      ⟨[.drop 0], none, true⟩,
    ], .other [] [⟨3, []⟩]⟩,
    ⟨[
    ], .other [] [⟨3, []⟩]⟩,
    ⟨[
    ], .other [] []⟩,
  ]

/-- `solve`'s block start states. -/
def «ownership_rejects_entry_backedge_stale_flag_nonstore_flag_and_partial_write».«stale_flag_read».start : Nat → Option AState := table «ownership_rejects_entry_backedge_stale_flag_nonstore_flag_and_partial_write».«stale_flag_read» [
    some ⟨[3, 3], [], [true], [false]⟩,
    some ⟨[12, 8], [], [true], [false]⟩,
    some ⟨[12, 8], [], [true], [false]⟩,
    some ⟨[12, 8], [], [true], [false]⟩,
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
  tracked := [⟨0, [], false⟩]
  cells := [.pair ⟨0, [], false⟩ none,
    .pair ⟨0, [], false⟩ (some 1)]
  borrows := []
  reads := [1]
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .write 0], none, false⟩,
      ⟨[.begin 1, .flag 1 none], none, false⟩,
      ⟨[.begin 2], none, false⟩,
      ⟨[.write 2, .flag 1 (some true)], none, false⟩,
      ⟨[.drop 0], none, true⟩,
      ⟨[.write 2, .flag 1 (some false)], none, false⟩,
      ⟨[.use 2, .fresh 0], none, false⟩,
    ], .flagBranch 0 ⟨1, []⟩ ⟨2, []⟩⟩,
    ⟨[
      ⟨[.drop 0], none, true⟩,
    ], .other [] [⟨3, []⟩]⟩,
    ⟨[
    ], .other [] [⟨3, []⟩]⟩,
    ⟨[
    ], .other [] []⟩,
  ]

/-- `solve`'s block start states. -/
def «ownership_rejects_entry_backedge_stale_flag_nonstore_flag_and_partial_write».«fresh_flag_read».start : Nat → Option AState := table «ownership_rejects_entry_backedge_stale_flag_nonstore_flag_and_partial_write».«fresh_flag_read» [
    some ⟨[3, 3], [], [true], [false]⟩,
    some ⟨[12, 0], [], [false], [false]⟩,
    some ⟨[12, 8], [], [false], [false]⟩,
    some ⟨[12, 8], [], [false], [false]⟩,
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
  tracked := [⟨0, [], false⟩]
  cells := [.pair ⟨0, [], false⟩ none,
    .pair ⟨0, [], false⟩ (some 1)]
  borrows := []
  reads := [1]
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .write 0], none, false⟩,
      ⟨[.begin 1, .flag 1 none], none, false⟩,
      ⟨[.begin 2], none, false⟩,
      ⟨[.write 2, .flag 1 (some false)], none, false⟩,
      ⟨[.write 3, .flag 2 (some true)], none, false⟩,
      ⟨[.use 3, .write 2], none, false⟩,
      ⟨[.drop 0], none, true⟩,
      ⟨[.use 2, .fresh 0], none, false⟩,
    ], .flagBranch 0 ⟨1, []⟩ ⟨2, []⟩⟩,
    ⟨[
      ⟨[.drop 0], none, true⟩,
    ], .other [] [⟨3, []⟩]⟩,
    ⟨[
    ], .other [] [⟨3, []⟩]⟩,
    ⟨[
    ], .other [] []⟩,
  ]

/-- `solve`'s block start states. -/
def «ownership_rejects_entry_backedge_stale_flag_nonstore_flag_and_partial_write».«copy_into_flag».start : Nat → Option AState := table «ownership_rejects_entry_backedge_stale_flag_nonstore_flag_and_partial_write».«copy_into_flag» [
    some ⟨[3, 3], [], [true], [false]⟩,
    some ⟨[12, 4], [], [false], [false]⟩,
    some ⟨[12, 8], [], [false], [false]⟩,
    some ⟨[12, 12], [], [false], [false]⟩,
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
    | 2 => [⟨0, [(0, 0, 0)], false⟩]
    | 3 => [⟨0, [(0, 1, 0)], false⟩]
    | 4 => [⟨2, [(0, 0, 0)], false⟩]
    | _ => []
  base := fun
    | 1 => some (1, ⟨[], false⟩)
    | 4 => some (1, ⟨[(0, 0, 0)], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := [⟨0, [], false⟩, ⟨0, [(0, 1, 0)], false⟩]
  cells := [.pair ⟨0, [], false⟩ none,
    .pair ⟨0, [(0, 1, 0)], false⟩ none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .write 0], none, false⟩,
      ⟨[.drop 0], none, true⟩,
      ⟨[.use 4, .write 2], none, false⟩,
      ⟨[.drop 3], none, true⟩,
    ], .other [] []⟩,
  ]

/-- `solve`'s block start states. -/
def «ownership_rejects_entry_backedge_stale_flag_nonstore_flag_and_partial_write».«partial_write».start : Nat → Option AState := table «ownership_rejects_entry_backedge_stale_flag_nonstore_flag_and_partial_write».«partial_write» [
    some ⟨[3, 3], [], [], [false, false]⟩,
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
      ⟨[.begin 1], none, false⟩,
      ⟨[.write 1, .use 2, .lend 0], none, false⟩,
      ⟨[.dead 0], none, false⟩,
    ], .other [] [⟨1, [(3, .at ⟨1, [], false⟩)]⟩]⟩,
    ⟨[
      ⟨[.use 3], none, false⟩,
    ], .other [] []⟩,
  ]

/-- `solve`'s block start states. -/
def «ownership_rejects_dead_anchor_and_escaping_local_returns».«dead_anchor».start : Nat → Option AState := table «ownership_rejects_dead_anchor_and_escaping_local_returns».«dead_anchor» [
    some ⟨[3], [false], [], [false]⟩,
    some ⟨[15], [true], [], [false]⟩,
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
  tracked := [⟨0, [], false⟩]
  cells := [.pair ⟨0, [], false⟩ none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .write 0], none, false⟩,
      ⟨[.drop 0], none, true⟩,
      ⟨[.dead 0], none, false⟩,
    ], .other [] []⟩,
  ]

/-- `solve`'s block start states. -/
def «wf_module_with_budget_bounds_scratch_and_deadline».«budgeted».start : Nat → Option AState := table «wf_module_with_budget_bounds_scratch_and_deadline».«budgeted» [
    some ⟨[3], [], [], [false]⟩,
  ]

set_option maxRecDepth 100000 in
theorem «wf_module_with_budget_bounds_scratch_and_deadline».«budgeted».accepted : Accepted «wf_module_with_budget_bounds_scratch_and_deadline».«budgeted» :=
  ⟨«wf_module_with_budget_bounds_scratch_and_deadline».«budgeted».start, by decide +kernel⟩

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
    ], .other [] [⟨1, []⟩]⟩,
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .write 0], none, false⟩,
      ⟨[.drop 0], none, true⟩,
      ⟨[.dead 0], none, false⟩,
    ], .other [] [⟨1, []⟩, ⟨2, []⟩]⟩,
    ⟨[
    ], .other [] []⟩,
  ]

/-- `solve`'s block start states. -/
def «storage_dead_leaves_a_dropped_place_dropped».«reuse».start : Nat → Option AState := table «storage_dead_leaves_a_dropped_place_dropped».«reuse» [
    some ⟨[3], [], [], [false]⟩,
    some ⟨[15], [], [], [false]⟩,
    some ⟨[12], [], [], [false]⟩,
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
    ], .other [] [⟨1, []⟩]⟩,
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .write 0], none, false⟩,
      ⟨[.drop 0], none, true⟩,
      ⟨[.dead 0], none, false⟩,
      ⟨[.drop 0], none, true⟩,
    ], .other [] [⟨1, []⟩, ⟨2, []⟩]⟩,
    ⟨[
    ], .other [] []⟩,
  ]

/-- `solve`'s block start states. -/
def «storage_dead_leaves_a_dropped_place_dropped».«dead».start : Nat → Option AState := table «storage_dead_leaves_a_dropped_place_dropped».«dead» [
    some ⟨[3], [], [], [false]⟩,
    some ⟨[15], [], [], [false]⟩,
    some ⟨[12], [], [], [false]⟩,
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

/-- `solve`'s block start states. -/
def «rewriting_an_anchor_ends_the_view_at_the_write».«before».start : Nat → Option AState := table «rewriting_an_anchor_ends_the_view_at_the_write».«before» [
    some ⟨[3], [false], [], [false]⟩,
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

/-- `solve`'s block start states. -/
def «rewriting_an_anchor_ends_the_view_at_the_write».«after».start : Nat → Option AState := table «rewriting_an_anchor_ends_the_view_at_the_write».«after» [
    some ⟨[3], [false], [], [false]⟩,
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
  roots := 3
  views := [false, false]
  joins := [5]
  under := fun
    | 0 => [⟨1, [], false⟩]
    | 1 => [⟨2, [], false⟩]
    | 5 => [⟨0, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨1, [], false⟩]
    | 2 => [⟨0, [], false⟩]
    | 3 => [⟨0, [(0, 0, 0)], false⟩]
    | 4 => [⟨0, [(0, 1, 0)], false⟩]
    | _ => []
  base := fun
    | 1 => some (0, ⟨[], false⟩)
    | 2 => some (5, ⟨[], false⟩)
    | 3 => some (5, ⟨[(0, 0, 0)], false⟩)
    | 4 => some (5, ⟨[(0, 1, 0)], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := [⟨0, [], false⟩, ⟨3, [], false⟩, ⟨3, [(0, 0, 0)], false⟩, ⟨3, [(0, 1, 0)], false⟩]
  cells := [.pair ⟨0, [], false⟩ none,
    .pair ⟨3, [], false⟩ none,
    .pair ⟨3, [(0, 0, 0)], false⟩ none,
    .pair ⟨3, [(0, 1, 0)], false⟩ none,
    .bind ⟨0, [], false⟩ ⟨3, [], false⟩ 0 none,
    .bind ⟨0, [], false⟩ ⟨3, [(0, 0, 0)], false⟩ 0 none,
    .bind ⟨0, [], false⟩ ⟨3, [(0, 1, 0)], false⟩ 0 none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .write 0], none, false⟩,
      ⟨[.drop 0], none, true⟩,
    ], .other [] [⟨1, []⟩, ⟨2, []⟩]⟩,
    ⟨[
      ⟨[.begin 0], none, false⟩,
    ], .other [] [⟨3, [(5, .at ⟨0, [], false⟩)]⟩]⟩,
    ⟨[
    ], .other [] [⟨3, [(5, .none)]⟩]⟩,
    ⟨[
      ⟨[.write 3], none, false⟩,
      ⟨[.write 4], none, false⟩,
      ⟨[.drop 2], none, true⟩,
    ], .other [] []⟩,
  ]

/-- `solve`'s block start states. -/
def «a_parameter_that_may_be_a_slot_or_a_heap_pointer_is_a_join».«built».start : Nat → Option AState := table «a_parameter_that_may_be_a_slot_or_a_heap_pointer_is_a_join».«built» [
    some ⟨[3, 3, 3, 3, 3, 3, 3], [], [], [false, false, false, false]⟩,
    some ⟨[12, 3, 3, 3, 3, 3, 3], [], [], [false, false, false, false]⟩,
    some ⟨[12, 3, 3, 3, 3, 3, 3], [], [], [false, false, false, false]⟩,
    some ⟨[15, 3, 3, 3, 15, 15, 15], [], [], [false, false, false, false]⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_parameter_that_may_be_a_slot_or_a_heap_pointer_is_a_join».«built».accepted : Accepted «a_parameter_that_may_be_a_slot_or_a_heap_pointer_is_a_join».«built» :=
  ⟨«a_parameter_that_may_be_a_slot_or_a_heap_pointer_is_a_join».«built».start, by decide +kernel⟩

/-- `a_parameter_that_may_be_a_slot_or_a_heap_pointer_is_a_join/revived`: refused at `b3`, faulting [.doubleDrop, .danglingView]. -/
def «a_parameter_that_may_be_a_slot_or_a_heap_pointer_is_a_join».«revived» : Prog where
  slots := 1
  roots := 3
  views := [false, false]
  joins := [5]
  under := fun
    | 0 => [⟨1, [], false⟩]
    | 1 => [⟨2, [], false⟩]
    | 5 => [⟨0, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨1, [], false⟩]
    | 2 => [⟨0, [], false⟩]
    | 3 => [⟨0, [(0, 0, 0)], false⟩]
    | 4 => [⟨0, [(0, 1, 0)], false⟩]
    | _ => []
  base := fun
    | 1 => some (0, ⟨[], false⟩)
    | 2 => some (5, ⟨[], false⟩)
    | 3 => some (5, ⟨[(0, 0, 0)], false⟩)
    | 4 => some (5, ⟨[(0, 1, 0)], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := [⟨0, [], false⟩, ⟨3, [], false⟩, ⟨3, [(0, 0, 0)], false⟩, ⟨3, [(0, 1, 0)], false⟩]
  cells := [.pair ⟨0, [], false⟩ none,
    .pair ⟨3, [], false⟩ none,
    .pair ⟨3, [(0, 0, 0)], false⟩ none,
    .pair ⟨3, [(0, 1, 0)], false⟩ none,
    .bind ⟨0, [], false⟩ ⟨3, [], false⟩ 0 none,
    .bind ⟨0, [], false⟩ ⟨3, [(0, 0, 0)], false⟩ 0 none,
    .bind ⟨0, [], false⟩ ⟨3, [(0, 1, 0)], false⟩ 0 none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .write 0], none, false⟩,
      ⟨[.drop 0], none, true⟩,
    ], .other [] [⟨1, []⟩, ⟨2, []⟩]⟩,
    ⟨[
    ], .other [] [⟨3, [(5, .at ⟨0, [], false⟩)]⟩]⟩,
    ⟨[
    ], .other [] [⟨3, [(5, .none)]⟩]⟩,
    ⟨[
      ⟨[.use 1, .write 2], none, false⟩,
      ⟨[.drop 0], none, true⟩,
    ], .other [] []⟩,
  ]

/-- `solve`'s block start states. -/
def «a_parameter_that_may_be_a_slot_or_a_heap_pointer_is_a_join».«revived».start : Nat → Option AState := table «a_parameter_that_may_be_a_slot_or_a_heap_pointer_is_a_join».«revived» [
    some ⟨[3, 3, 3, 3, 3, 3, 3], [], [], [false, false, false, false]⟩,
    some ⟨[12, 3, 3, 3, 3, 3, 3], [], [], [false, false, false, false]⟩,
    some ⟨[12, 3, 3, 3, 3, 3, 3], [], [], [false, false, false, false]⟩,
    some ⟨[12, 15, 15, 15, 15, 15, 15], [], [], [false, false, false, false]⟩,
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
  tracked := [⟨1, [], false⟩, ⟨2, [], false⟩]
  cells := [.pair ⟨1, [], false⟩ none,
    .pair ⟨2, [], false⟩ none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.use 2, .write 0], none, false⟩,
    ], .other [] [⟨1, []⟩, ⟨2, []⟩]⟩,
    ⟨[
      ⟨[.drop 0], none, true⟩,
    ], .other [] [⟨0, [(1, .param 1), (2, .param 2), (3, .param 3)]⟩]⟩,
    ⟨[
      ⟨[.drop 1], none, true⟩,
    ], .other [] []⟩,
  ]

/-- `solve`'s block start states. -/
def «an_edge_into_the_entry_block_keeps_each_pointer_parameter».«same».start : Nat → Option AState := table «an_edge_into_the_entry_block_keeps_each_pointer_parameter».«same» [
    some ⟨[15, 3], [], [], [false, false]⟩,
    some ⟨[3, 3], [], [], [false, false]⟩,
    some ⟨[3, 3], [], [], [false, false]⟩,
  ]

set_option maxRecDepth 100000 in
theorem «an_edge_into_the_entry_block_keeps_each_pointer_parameter».«same».accepted : Accepted «an_edge_into_the_entry_block_keeps_each_pointer_parameter».«same» :=
  ⟨«an_edge_into_the_entry_block_keeps_each_pointer_parameter».«same».start, by decide +kernel⟩

/-- `a_join_keeps_its_places_through_pointer_and_through_another_join/laundered`: refused at `b4`, faulting [.doubleDrop, .danglingView]. -/
def «a_join_keeps_its_places_through_pointer_and_through_another_join».«laundered» : Prog where
  slots := 2
  roots := 4
  views := [false, false]
  joins := [4, 6]
  under := fun
    | 0 => [⟨2, [], false⟩]
    | 1 => [⟨3, [], false⟩]
    | 4 => [⟨1, [], false⟩]
    | 6 => [⟨1, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨3, [], false⟩]
    | 2 => [⟨1, [], false⟩]
    | 3 => [⟨1, [], false⟩]
    | 4 => [⟨1, [], false⟩]
    | 5 => [⟨0, [], false⟩]
    | _ => []
  base := fun
    | 1 => some (1, ⟨[], false⟩)
    | 3 => some (4, ⟨[], false⟩)
    | 4 => some (6, ⟨[], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := [⟨1, [], false⟩, ⟨4, [], false⟩, ⟨5, [], false⟩]
  cells := [.pair ⟨1, [], false⟩ none,
    .pair ⟨4, [], false⟩ none,
    .pair ⟨5, [], false⟩ none,
    .bind ⟨1, [], false⟩ ⟨4, [], false⟩ 0 none,
    .bind ⟨1, [], false⟩ ⟨5, [], false⟩ 0 none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .write 0], none, false⟩,
      ⟨[.begin 1], none, false⟩,
      ⟨[.use 1, .write 2], none, false⟩,
      ⟨[.drop 2], none, true⟩,
    ], .other [] [⟨1, []⟩, ⟨2, []⟩]⟩,
    ⟨[
    ], .other [] [⟨3, [(4, .at ⟨1, [], false⟩)]⟩]⟩,
    ⟨[
      ⟨[.use 5], none, false⟩,
    ], .other [] [⟨3, [(4, .none)]⟩]⟩,
    ⟨[
    ], .other [] [⟨4, [(6, .ptr 4 ⟨[], false⟩)]⟩]⟩,
    ⟨[
      ⟨[.use 1, .write 4], none, false⟩,
      ⟨[.drop 2], none, true⟩,
    ], .other [] []⟩,
  ]

/-- `solve`'s block start states. -/
def «a_join_keeps_its_places_through_pointer_and_through_another_join».«laundered».start : Nat → Option AState := table «a_join_keeps_its_places_through_pointer_and_through_another_join».«laundered» [
    some ⟨[3, 3, 3, 3, 3], [], [], [false, false, false]⟩,
    some ⟨[12, 3, 3, 3, 3], [], [], [false, false, false]⟩,
    some ⟨[12, 3, 3, 3, 3], [], [], [false, false, false]⟩,
    some ⟨[12, 15, 3, 15, 3], [], [], [false, false, false]⟩,
    some ⟨[12, 15, 15, 15, 15], [], [], [false, false, false]⟩,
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
  roots := 4
  views := [false, false]
  joins := [4, 6]
  under := fun
    | 0 => [⟨2, [], false⟩]
    | 1 => [⟨3, [], false⟩]
    | 4 => [⟨1, [], false⟩, ⟨0, [], false⟩]
    | 6 => [⟨1, [], false⟩, ⟨0, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨3, [], false⟩]
    | 2 => [⟨1, [], false⟩]
    | 3 => [⟨0, [], false⟩]
    | 4 => [⟨1, [], false⟩, ⟨0, [], false⟩]
    | 5 => [⟨0, [], false⟩]
    | _ => []
  base := fun
    | 1 => some (1, ⟨[], false⟩)
    | 4 => some (6, ⟨[], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := [⟨1, [], false⟩, ⟨5, [], false⟩, ⟨4, [], false⟩]
  cells := [.pair ⟨1, [], false⟩ none,
    .pair ⟨5, [], false⟩ none,
    .pair ⟨4, [], false⟩ none,
    .bind ⟨1, [], false⟩ ⟨5, [], false⟩ 0 none,
    .bind ⟨1, [], false⟩ ⟨4, [], false⟩ 0 none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .write 0], none, false⟩,
      ⟨[.begin 1], none, false⟩,
      ⟨[.use 1, .write 2], none, false⟩,
      ⟨[.drop 2], none, true⟩,
    ], .other [] [⟨1, []⟩, ⟨2, []⟩]⟩,
    ⟨[
    ], .other [] [⟨3, [(4, .at ⟨1, [], false⟩)]⟩]⟩,
    ⟨[
    ], .other [] [⟨3, [(4, .at ⟨0, [], false⟩)]⟩]⟩,
    ⟨[
    ], .other [] [⟨4, [(6, .param 4)]⟩]⟩,
    ⟨[
      ⟨[.use 4, .write 1], none, false⟩,
    ], .other [] []⟩,
  ]

/-- `solve`'s block start states. -/
def «a_join_keeps_its_places_through_pointer_and_through_another_join».«forwarded».start : Nat → Option AState := table «a_join_keeps_its_places_through_pointer_and_through_another_join».«forwarded» [
    some ⟨[3, 3, 3, 3, 3], [], [], [false, false, false]⟩,
    some ⟨[12, 3, 3, 3, 3], [], [], [false, false, false]⟩,
    some ⟨[12, 3, 3, 3, 3], [], [], [false, false, false]⟩,
    some ⟨[12, 3, 15, 3, 15], [], [], [false, false, false]⟩,
    some ⟨[12, 15, 15, 15, 15], [], [], [false, false, false]⟩,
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
  tracked := [⟨0, [], false⟩, ⟨1, [], false⟩, ⟨5, [], false⟩]
  cells := [.pair ⟨0, [], false⟩ none,
    .pair ⟨1, [], false⟩ none,
    .pair ⟨5, [], false⟩ none,
    .bind ⟨1, [], false⟩ ⟨5, [], false⟩ 1 none]
  borrows := [⟨[⟨1, [], false⟩], [⟨0, [], false⟩]⟩]
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .write 0], none, false⟩,
      ⟨[.begin 1], none, false⟩,
      ⟨[.write 2, .use 0, .lend 0], none, false⟩,
      ⟨[.begin 2], none, false⟩,
      ⟨[.use 1, .write 3], none, false⟩,
    ], .other [] [⟨1, []⟩, ⟨2, []⟩]⟩,
    ⟨[
    ], .other [] [⟨3, [(4, .at ⟨1, [], false⟩)]⟩]⟩,
    ⟨[
    ], .other [] [⟨3, [(4, .at ⟨2, [], false⟩)]⟩]⟩,
    ⟨[
      ⟨[.use 4, .write 1], none, false⟩,
      ⟨[.drop 0], none, true⟩,
    ], .other [] []⟩,
  ]

/-- `solve`'s block start states. -/
def «a_view_reached_through_a_join_ends_with_its_anchor».«before».start : Nat → Option AState := table «a_view_reached_through_a_join_ends_with_its_anchor».«before» [
    some ⟨[3, 3, 3, 3], [false], [], [false, false, false]⟩,
    some ⟨[3, 3, 3, 3], [true], [], [false, false, false]⟩,
    some ⟨[3, 3, 3, 3], [true], [], [false, false, false]⟩,
    some ⟨[3, 3, 3, 15], [true], [], [false, false, false]⟩,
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
  tracked := [⟨0, [], false⟩, ⟨1, [], false⟩, ⟨5, [], false⟩]
  cells := [.pair ⟨0, [], false⟩ none,
    .pair ⟨1, [], false⟩ none,
    .pair ⟨5, [], false⟩ none,
    .bind ⟨1, [], false⟩ ⟨5, [], false⟩ 1 none]
  borrows := [⟨[⟨1, [], false⟩], [⟨0, [], false⟩]⟩]
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .write 0], none, false⟩,
      ⟨[.begin 1], none, false⟩,
      ⟨[.write 2, .use 0, .lend 0], none, false⟩,
      ⟨[.begin 2], none, false⟩,
      ⟨[.use 1, .write 3], none, false⟩,
    ], .other [] [⟨1, []⟩, ⟨2, []⟩]⟩,
    ⟨[
    ], .other [] [⟨3, [(4, .at ⟨1, [], false⟩)]⟩]⟩,
    ⟨[
    ], .other [] [⟨3, [(4, .at ⟨2, [], false⟩)]⟩]⟩,
    ⟨[
      ⟨[.drop 0], none, true⟩,
      ⟨[.use 4, .write 1], none, false⟩,
    ], .other [] []⟩,
  ]

/-- `solve`'s block start states. -/
def «a_view_reached_through_a_join_ends_with_its_anchor».«after».start : Nat → Option AState := table «a_view_reached_through_a_join_ends_with_its_anchor».«after» [
    some ⟨[3, 3, 3, 3], [false], [], [false, false, false]⟩,
    some ⟨[3, 3, 3, 3], [true], [], [false, false, false]⟩,
    some ⟨[3, 3, 3, 3], [true], [], [false, false, false]⟩,
    some ⟨[3, 3, 3, 15], [true], [], [false, false, false]⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_view_reached_through_a_join_ends_with_its_anchor».«after».refused : refuses «a_view_reached_through_a_join_ends_with_its_anchor».«after» «a_view_reached_through_a_join_ends_with_its_anchor».«after».start 3 = true := by
  decide +kernel

set_option maxRecDepth 100000 in
theorem «a_view_reached_through_a_join_ends_with_its_anchor».«after».rejected : ¬ Accepted «a_view_reached_through_a_join_ends_with_its_anchor».«after» :=
  rejected_of_faults (ks := [.useAfterDrop, .danglingView]) (fuel := 40) (by decide +kernel)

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
  tracked := [⟨0, [], false⟩, ⟨4, [], false⟩, ⟨3, [], false⟩]
  cells := [.pair ⟨0, [], false⟩ none,
    .pair ⟨4, [], false⟩ none,
    .pair ⟨3, [], false⟩ none,
    .bind ⟨0, [], false⟩ ⟨4, [], false⟩ 0 none,
    .bind ⟨0, [], false⟩ ⟨3, [], false⟩ 0 none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .write 0], none, false⟩,
      ⟨[.drop 0], none, true⟩,
    ], .other [] [⟨1, []⟩, ⟨2, []⟩]⟩,
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .write 0], none, false⟩,
    ], .other [] [⟨3, [(4, .at ⟨0, [], false⟩)]⟩]⟩,
    ⟨[
    ], .other [] [⟨3, [(4, .none)]⟩]⟩,
    ⟨[
      ⟨[.use 1, .write 2], none, false⟩,
    ], .other [] [⟨4, [(6, .ptr 4 ⟨[], false⟩)]⟩]⟩,
    ⟨[
      ⟨[.drop 3], none, true⟩,
    ], .other [] []⟩,
  ]

/-- `solve`'s block start states. -/
def «a_pointer_remade_from_a_join_keeps_the_joins_state».«whole_ok».start : Nat → Option AState := table «a_pointer_remade_from_a_join_keeps_the_joins_state».«whole_ok» [
    some ⟨[3, 3, 3, 3, 3], [], [], [false, false, false]⟩,
    some ⟨[12, 3, 3, 3, 3], [], [], [false, false, false]⟩,
    some ⟨[12, 3, 3, 3, 3], [], [], [false, false, false]⟩,
    some ⟨[15, 3, 3, 3, 15], [], [], [false, false, false]⟩,
    some ⟨[15, 3, 3, 15, 15], [], [], [false, false, false]⟩,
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
  tracked := [⟨0, [], false⟩, ⟨4, [], false⟩, ⟨3, [], false⟩]
  cells := [.pair ⟨0, [], false⟩ none,
    .pair ⟨4, [], false⟩ none,
    .pair ⟨3, [], false⟩ none,
    .bind ⟨0, [], false⟩ ⟨4, [], false⟩ 0 none,
    .bind ⟨0, [], false⟩ ⟨3, [], false⟩ 0 none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .write 0], none, false⟩,
      ⟨[.drop 0], none, true⟩,
    ], .other [] [⟨1, []⟩, ⟨2, []⟩]⟩,
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .write 0], none, false⟩,
    ], .other [] [⟨3, [(4, .at ⟨0, [], false⟩)]⟩]⟩,
    ⟨[
    ], .other [] [⟨3, [(4, .none)]⟩]⟩,
    ⟨[
      ⟨[.use 1, .write 2], none, false⟩,
    ], .other [] [⟨4, [(6, .ptr 4 ⟨[], false⟩)]⟩]⟩,
    ⟨[
      ⟨[.drop 3], none, true⟩,
      ⟨[.drop 3], none, true⟩,
    ], .other [] []⟩,
  ]

/-- `solve`'s block start states. -/
def «a_pointer_remade_from_a_join_keeps_the_joins_state».«whole_twice».start : Nat → Option AState := table «a_pointer_remade_from_a_join_keeps_the_joins_state».«whole_twice» [
    some ⟨[3, 3, 3, 3, 3], [], [], [false, false, false]⟩,
    some ⟨[12, 3, 3, 3, 3], [], [], [false, false, false]⟩,
    some ⟨[12, 3, 3, 3, 3], [], [], [false, false, false]⟩,
    some ⟨[15, 3, 3, 3, 15], [], [], [false, false, false]⟩,
    some ⟨[15, 3, 3, 15, 15], [], [], [false, false, false]⟩,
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
  tracked := [⟨0, [], false⟩, ⟨3, [], false⟩, ⟨4, [], false⟩]
  cells := [.pair ⟨0, [], false⟩ none,
    .pair ⟨3, [], false⟩ none,
    .pair ⟨4, [], false⟩ none,
    .bind ⟨0, [], false⟩ ⟨3, [], false⟩ 0 none,
    .bind ⟨0, [], false⟩ ⟨4, [], false⟩ 0 none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .write 0], none, false⟩,
      ⟨[.drop 0], none, true⟩,
    ], .other [] [⟨1, []⟩, ⟨2, []⟩]⟩,
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .write 0], none, false⟩,
    ], .other [] [⟨3, [(4, .at ⟨0, [], false⟩)]⟩]⟩,
    ⟨[
    ], .other [] [⟨3, [(4, .none)]⟩]⟩,
    ⟨[
      ⟨[.use 1, .write 2], none, false⟩,
      ⟨[.drop 2], none, true⟩,
    ], .other [] [⟨4, [(6, .ptr 4 ⟨[], false⟩)]⟩]⟩,
    ⟨[
      ⟨[.drop 3], none, true⟩,
    ], .other [] []⟩,
  ]

/-- `solve`'s block start states. -/
def «a_pointer_remade_from_a_join_keeps_the_joins_state».«whole_mid_drop».start : Nat → Option AState := table «a_pointer_remade_from_a_join_keeps_the_joins_state».«whole_mid_drop» [
    some ⟨[3, 3, 3, 3, 3], [], [], [false, false, false]⟩,
    some ⟨[12, 3, 3, 3, 3], [], [], [false, false, false]⟩,
    some ⟨[12, 3, 3, 3, 3], [], [], [false, false, false]⟩,
    some ⟨[15, 3, 3, 15, 3], [], [], [false, false, false]⟩,
    some ⟨[15, 12, 12, 15, 15], [], [], [false, false, false]⟩,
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
  tracked := [⟨0, [], false⟩, ⟨3, [], false⟩, ⟨4, [], false⟩]
  cells := [.pair ⟨0, [], false⟩ none,
    .pair ⟨3, [], false⟩ none,
    .pair ⟨4, [], false⟩ none,
    .bind ⟨0, [], false⟩ ⟨3, [], false⟩ 0 none,
    .bind ⟨0, [], false⟩ ⟨4, [], false⟩ 0 none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .write 0], none, false⟩,
      ⟨[.drop 0], none, true⟩,
    ], .other [] [⟨1, []⟩, ⟨2, []⟩]⟩,
    ⟨[
    ], .other [] [⟨3, [(4, .at ⟨0, [], false⟩)]⟩]⟩,
    ⟨[
    ], .other [] [⟨3, [(4, .none)]⟩]⟩,
    ⟨[
      ⟨[.use 1, .write 2], none, false⟩,
    ], .other [] [⟨4, [(6, .ptr 4 ⟨[], false⟩)]⟩]⟩,
    ⟨[
      ⟨[.use 3, .write 1], none, false⟩,
    ], .other [] []⟩,
  ]

/-- `solve`'s block start states. -/
def «a_pointer_remade_from_a_join_keeps_the_joins_state».«whole_dropped_arm».start : Nat → Option AState := table «a_pointer_remade_from_a_join_keeps_the_joins_state».«whole_dropped_arm» [
    some ⟨[3, 3, 3, 3, 3], [], [], [false, false, false]⟩,
    some ⟨[12, 3, 3, 3, 3], [], [], [false, false, false]⟩,
    some ⟨[12, 3, 3, 3, 3], [], [], [false, false, false]⟩,
    some ⟨[12, 15, 3, 15, 3], [], [], [false, false, false]⟩,
    some ⟨[12, 3, 3, 15, 15], [], [], [false, false, false]⟩,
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
  tracked := [⟨0, [], false⟩, ⟨4, [], false⟩, ⟨3, [], false⟩]
  cells := [.pair ⟨0, [], false⟩ none,
    .pair ⟨4, [], false⟩ none,
    .pair ⟨3, [], false⟩ none,
    .bind ⟨0, [], false⟩ ⟨4, [], false⟩ 0 none,
    .bind ⟨0, [], false⟩ ⟨3, [], false⟩ 0 none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .write 0], none, false⟩,
      ⟨[.drop 0], none, true⟩,
    ], .other [] [⟨1, []⟩, ⟨2, []⟩]⟩,
    ⟨[
    ], .other [] [⟨3, [(4, .at ⟨0, [], false⟩)]⟩]⟩,
    ⟨[
    ], .other [] [⟨3, [(4, .none)]⟩]⟩,
    ⟨[
    ], .other [] [⟨4, [(6, .ptr 4 ⟨[], false⟩)]⟩]⟩,
    ⟨[
      ⟨[.drop 3], none, true⟩,
    ], .other [] []⟩,
  ]

/-- `solve`'s block start states. -/
def «a_pointer_remade_from_a_join_keeps_the_joins_state».«whole_undropped_check».start : Nat → Option AState := table «a_pointer_remade_from_a_join_keeps_the_joins_state».«whole_undropped_check» [
    some ⟨[3, 3, 3, 3, 3], [], [], [false, false, false]⟩,
    some ⟨[12, 3, 3, 3, 3], [], [], [false, false, false]⟩,
    some ⟨[12, 3, 3, 3, 3], [], [], [false, false, false]⟩,
    some ⟨[12, 3, 15, 3, 15], [], [], [false, false, false]⟩,
    some ⟨[12, 15, 15, 15, 15], [], [], [false, false, false]⟩,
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
  tracked := [⟨0, [(0, 0, 0)], false⟩, ⟨4, [], false⟩, ⟨3, [], false⟩, ⟨3, [(0, 0, 0)], false⟩]
  cells := [.pair ⟨0, [(0, 0, 0)], false⟩ none,
    .pair ⟨4, [], false⟩ none,
    .pair ⟨3, [], false⟩ none,
    .pair ⟨3, [(0, 0, 0)], false⟩ none,
    .bind ⟨0, [(0, 0, 0)], false⟩ ⟨4, [], false⟩ 0 none,
    .bind ⟨0, [(0, 0, 0)], false⟩ ⟨3, [], false⟩ 0 none,
    .bind ⟨0, [(0, 0, 0)], false⟩ ⟨3, [(0, 0, 0)], false⟩ 0 none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .write 0], none, false⟩,
      ⟨[.drop 2], none, true⟩,
    ], .other [] [⟨1, []⟩, ⟨2, []⟩]⟩,
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .write 0], none, false⟩,
    ], .other [] [⟨3, [(4, .at ⟨0, [], false⟩)]⟩]⟩,
    ⟨[
    ], .other [] [⟨3, [(4, .none)]⟩]⟩,
    ⟨[
    ], .other [] [⟨4, [(6, .ptr 4 ⟨[(0, 0, 0)], false⟩)]⟩]⟩,
    ⟨[
      ⟨[.drop 5], none, true⟩,
    ], .other [] []⟩,
  ]

/-- `solve`'s block start states. -/
def «a_pointer_remade_from_a_join_keeps_the_joins_state».«field_ok».start : Nat → Option AState := table «a_pointer_remade_from_a_join_keeps_the_joins_state».«field_ok» [
    some ⟨[3, 3, 3, 3, 3, 3, 3], [], [], [false, false, false, false]⟩,
    some ⟨[12, 3, 3, 3, 3, 3, 3], [], [], [false, false, false, false]⟩,
    some ⟨[12, 3, 3, 3, 3, 3, 3], [], [], [false, false, false, false]⟩,
    some ⟨[15, 3, 3, 3, 3, 15, 15], [], [], [false, false, false, false]⟩,
    some ⟨[15, 3, 3, 3, 15, 15, 15], [], [], [false, false, false, false]⟩,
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
  tracked := [⟨0, [(0, 0, 0)], false⟩, ⟨4, [], false⟩, ⟨3, [], false⟩, ⟨3, [(0, 0, 0)], false⟩]
  cells := [.pair ⟨0, [(0, 0, 0)], false⟩ none,
    .pair ⟨4, [], false⟩ none,
    .pair ⟨3, [], false⟩ none,
    .pair ⟨3, [(0, 0, 0)], false⟩ none,
    .bind ⟨0, [(0, 0, 0)], false⟩ ⟨4, [], false⟩ 0 none,
    .bind ⟨0, [(0, 0, 0)], false⟩ ⟨3, [], false⟩ 0 none,
    .bind ⟨0, [(0, 0, 0)], false⟩ ⟨3, [(0, 0, 0)], false⟩ 0 none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .write 0], none, false⟩,
      ⟨[.drop 2], none, true⟩,
    ], .other [] [⟨1, []⟩, ⟨2, []⟩]⟩,
    ⟨[
    ], .other [] [⟨3, [(4, .at ⟨0, [], false⟩)]⟩]⟩,
    ⟨[
    ], .other [] [⟨3, [(4, .none)]⟩]⟩,
    ⟨[
    ], .other [] [⟨4, [(6, .ptr 4 ⟨[(0, 0, 0)], false⟩)]⟩]⟩,
    ⟨[
      ⟨[.drop 5], none, true⟩,
    ], .other [] []⟩,
  ]

/-- `solve`'s block start states. -/
def «a_pointer_remade_from_a_join_keeps_the_joins_state».«field_stale».start : Nat → Option AState := table «a_pointer_remade_from_a_join_keeps_the_joins_state».«field_stale» [
    some ⟨[3, 3, 3, 3, 3, 3, 3], [], [], [false, false, false, false]⟩,
    some ⟨[12, 3, 3, 3, 3, 3, 3], [], [], [false, false, false, false]⟩,
    some ⟨[12, 3, 3, 3, 3, 3, 3], [], [], [false, false, false, false]⟩,
    some ⟨[12, 3, 15, 15, 3, 15, 15], [], [], [false, false, false, false]⟩,
    some ⟨[12, 15, 15, 15, 15, 15, 15], [], [], [false, false, false, false]⟩,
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
  tracked := [⟨0, [(0, 0, 0)], false⟩, ⟨3, [(0, 0, 0)], false⟩, ⟨4, [], false⟩, ⟨3, [], false⟩]
  cells := [.pair ⟨0, [(0, 0, 0)], false⟩ none,
    .pair ⟨3, [(0, 0, 0)], false⟩ none,
    .pair ⟨4, [], false⟩ none,
    .pair ⟨3, [], false⟩ none,
    .bind ⟨0, [(0, 0, 0)], false⟩ ⟨3, [(0, 0, 0)], false⟩ 0 none,
    .bind ⟨0, [(0, 0, 0)], false⟩ ⟨4, [], false⟩ 0 none,
    .bind ⟨0, [(0, 0, 0)], false⟩ ⟨3, [], false⟩ 0 none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .write 0], none, false⟩,
      ⟨[.drop 2], none, true⟩,
    ], .other [] [⟨1, []⟩, ⟨2, []⟩]⟩,
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .write 0], none, false⟩,
    ], .other [] [⟨3, [(4, .at ⟨0, [], false⟩)]⟩]⟩,
    ⟨[
    ], .other [] [⟨3, [(4, .none)]⟩]⟩,
    ⟨[
      ⟨[.drop 4], none, true⟩,
    ], .other [] [⟨4, [(6, .ptr 4 ⟨[(0, 0, 0)], false⟩)]⟩]⟩,
    ⟨[
      ⟨[.drop 5], none, true⟩,
    ], .other [] []⟩,
  ]

/-- `solve`'s block start states. -/
def «a_pointer_remade_from_a_join_keeps_the_joins_state».«field_mid_drop».start : Nat → Option AState := table «a_pointer_remade_from_a_join_keeps_the_joins_state».«field_mid_drop» [
    some ⟨[3, 3, 3, 3, 3, 3, 3], [], [], [false, false, false, false]⟩,
    some ⟨[12, 3, 3, 3, 3, 3, 3], [], [], [false, false, false, false]⟩,
    some ⟨[12, 3, 3, 3, 3, 3, 3], [], [], [false, false, false, false]⟩,
    some ⟨[15, 3, 3, 3, 15, 3, 15], [], [], [false, false, false, false]⟩,
    some ⟨[15, 12, 15, 3, 15, 15, 15], [], [], [false, false, false, false]⟩,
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
  tracked := [⟨0, [(0, 0, 0)], false⟩, ⟨0, [], false⟩, ⟨3, [], false⟩, ⟨4, [], false⟩, ⟨3, [(0, 0, 0)], false⟩]
  cells := [.pair ⟨0, [(0, 0, 0)], false⟩ none,
    .pair ⟨0, [], false⟩ none,
    .pair ⟨3, [], false⟩ none,
    .pair ⟨4, [], false⟩ none,
    .pair ⟨3, [(0, 0, 0)], false⟩ none,
    .bind ⟨0, [(0, 0, 0)], false⟩ ⟨3, [], false⟩ 0 none,
    .bind ⟨0, [(0, 0, 0)], false⟩ ⟨4, [], false⟩ 0 none,
    .bind ⟨0, [(0, 0, 0)], false⟩ ⟨3, [(0, 0, 0)], false⟩ 0 none,
    .bind ⟨0, [], false⟩ ⟨3, [], false⟩ 1 none,
    .bind ⟨0, [], false⟩ ⟨4, [], false⟩ 1 none,
    .bind ⟨0, [], false⟩ ⟨3, [(0, 0, 0)], false⟩ 1 none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .write 0], none, false⟩,
      ⟨[.drop 2], none, true⟩,
    ], .other [] [⟨1, []⟩, ⟨2, []⟩]⟩,
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .write 0], none, false⟩,
    ], .other [] [⟨3, [(4, .at ⟨0, [], false⟩)]⟩]⟩,
    ⟨[
    ], .other [] [⟨3, [(4, .none)]⟩]⟩,
    ⟨[
      ⟨[.drop 3], none, true⟩,
    ], .other [] [⟨4, [(6, .ptr 4 ⟨[(0, 0, 0)], false⟩)]⟩]⟩,
    ⟨[
      ⟨[.drop 5], none, true⟩,
    ], .other [] []⟩,
  ]

/-- `solve`'s block start states. -/
def «a_pointer_remade_from_a_join_keeps_the_joins_state».«field_parent_drop».start : Nat → Option AState := table «a_pointer_remade_from_a_join_keeps_the_joins_state».«field_parent_drop» [
    some ⟨[3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3], [], [], [false, false, false, false, false]⟩,
    some ⟨[12, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3], [], [], [false, false, false, false, false]⟩,
    some ⟨[12, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3], [], [], [false, false, false, false, false]⟩,
    some ⟨[15, 3, 3, 3, 3, 15, 3, 15, 15, 3, 15], [], [], [false, false, false, false, false]⟩,
    some ⟨[15, 15, 12, 15, 3, 15, 15, 15, 15, 15, 15], [], [], [false, false, false, false, false]⟩,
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
  tracked := [⟨0, [(0, 1, 0)], false⟩, ⟨4, [], false⟩, ⟨0, [(0, 0, 0)], false⟩, ⟨3, [(0, 0, 0)], false⟩, ⟨3, [], false⟩, ⟨3, [(0, 1, 0)], false⟩]
  cells := [.pair ⟨0, [(0, 1, 0)], false⟩ none,
    .pair ⟨4, [], false⟩ none,
    .pair ⟨0, [(0, 0, 0)], false⟩ none,
    .pair ⟨3, [(0, 0, 0)], false⟩ none,
    .pair ⟨3, [], false⟩ none,
    .pair ⟨3, [(0, 1, 0)], false⟩ none,
    .bind ⟨0, [(0, 1, 0)], false⟩ ⟨4, [], false⟩ 0 none,
    .bind ⟨0, [(0, 1, 0)], false⟩ ⟨3, [], false⟩ 0 none,
    .bind ⟨0, [(0, 1, 0)], false⟩ ⟨3, [(0, 1, 0)], false⟩ 0 none,
    .bind ⟨0, [(0, 0, 0)], false⟩ ⟨3, [(0, 0, 0)], false⟩ 2 none,
    .bind ⟨0, [(0, 0, 0)], false⟩ ⟨3, [], false⟩ 2 none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .write 0], none, false⟩,
    ], .other [] [⟨1, []⟩, ⟨2, []⟩]⟩,
    ⟨[
    ], .other [] [⟨3, [(5, .at ⟨0, [], false⟩)]⟩]⟩,
    ⟨[
    ], .other [] [⟨3, [(5, .none)]⟩]⟩,
    ⟨[
    ], .other [] [⟨4, [(7, .ptr 5 ⟨[(0, 1, 0)], false⟩)]⟩]⟩,
    ⟨[
      ⟨[.drop 5], none, true⟩,
      ⟨[.drop 3], none, true⟩,
    ], .other [] []⟩,
  ]

/-- `solve`'s block start states. -/
def «ownership_drops_a_field_handed_on_through_a_second_join_alone».«sibling».start : Nat → Option AState := table «ownership_drops_a_field_handed_on_through_a_second_join_alone».«sibling» [
    some ⟨[3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3], [], [], [false, false, false, false, false, false]⟩,
    some ⟨[3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3], [], [], [false, false, false, false, false, false]⟩,
    some ⟨[3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3], [], [], [false, false, false, false, false, false]⟩,
    some ⟨[3, 3, 3, 3, 3, 3, 3, 15, 15, 15, 15], [], [], [false, false, false, false, false, false]⟩,
    some ⟨[3, 3, 3, 3, 3, 3, 15, 15, 15, 15, 15], [], [], [false, false, false, false, false, false]⟩,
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
  tracked := [⟨0, [(0, 1, 0)], false⟩, ⟨4, [], false⟩, ⟨0, [], false⟩, ⟨3, [], false⟩, ⟨3, [(0, 0, 0)], false⟩, ⟨3, [(0, 1, 0)], false⟩]
  cells := [.pair ⟨0, [(0, 1, 0)], false⟩ none,
    .pair ⟨4, [], false⟩ none,
    .pair ⟨0, [], false⟩ none,
    .pair ⟨3, [], false⟩ none,
    .pair ⟨3, [(0, 0, 0)], false⟩ none,
    .pair ⟨3, [(0, 1, 0)], false⟩ none,
    .bind ⟨0, [(0, 1, 0)], false⟩ ⟨4, [], false⟩ 0 none,
    .bind ⟨0, [(0, 1, 0)], false⟩ ⟨3, [], false⟩ 0 none,
    .bind ⟨0, [(0, 1, 0)], false⟩ ⟨3, [(0, 1, 0)], false⟩ 0 none,
    .bind ⟨0, [], false⟩ ⟨4, [], false⟩ 2 none,
    .bind ⟨0, [], false⟩ ⟨3, [], false⟩ 2 none,
    .bind ⟨0, [], false⟩ ⟨3, [(0, 0, 0)], false⟩ 2 none,
    .bind ⟨0, [], false⟩ ⟨3, [(0, 1, 0)], false⟩ 2 none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .write 0], none, false⟩,
    ], .other [] [⟨1, []⟩, ⟨2, []⟩]⟩,
    ⟨[
    ], .other [] [⟨3, [(5, .at ⟨0, [], false⟩)]⟩]⟩,
    ⟨[
    ], .other [] [⟨3, [(5, .none)]⟩]⟩,
    ⟨[
    ], .other [] [⟨4, [(7, .ptr 5 ⟨[(0, 1, 0)], false⟩)]⟩]⟩,
    ⟨[
      ⟨[.drop 5], none, true⟩,
      ⟨[.drop 2], none, true⟩,
    ], .other [] []⟩,
  ]

/-- `solve`'s block start states. -/
def «ownership_drops_a_field_handed_on_through_a_second_join_alone».«whole».start : Nat → Option AState := table «ownership_drops_a_field_handed_on_through_a_second_join_alone».«whole» [
    some ⟨[3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3], [], [], [false, false, false, false, false, false]⟩,
    some ⟨[3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3], [], [], [false, false, false, false, false, false]⟩,
    some ⟨[3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3], [], [], [false, false, false, false, false, false]⟩,
    some ⟨[3, 3, 3, 3, 3, 3, 3, 15, 15, 3, 15, 15, 15], [], [], [false, false, false, false, false, false]⟩,
    some ⟨[3, 3, 3, 3, 3, 3, 15, 15, 15, 15, 15, 15, 15], [], [], [false, false, false, false, false, false]⟩,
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
  tracked := [⟨0, [(0, 1, 0)], false⟩, ⟨4, [], false⟩, ⟨3, [(0, 1, 0)], false⟩, ⟨3, [], false⟩]
  cells := [.pair ⟨0, [(0, 1, 0)], false⟩ none,
    .pair ⟨4, [], false⟩ none,
    .pair ⟨3, [(0, 1, 0)], false⟩ none,
    .pair ⟨3, [], false⟩ none,
    .bind ⟨0, [(0, 1, 0)], false⟩ ⟨4, [], false⟩ 0 none,
    .bind ⟨0, [(0, 1, 0)], false⟩ ⟨3, [(0, 1, 0)], false⟩ 0 none,
    .bind ⟨0, [(0, 1, 0)], false⟩ ⟨3, [], false⟩ 0 none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .write 0], none, false⟩,
    ], .other [] [⟨1, []⟩, ⟨2, []⟩]⟩,
    ⟨[
    ], .other [] [⟨3, [(5, .at ⟨0, [], false⟩)]⟩]⟩,
    ⟨[
    ], .other [] [⟨3, [(5, .none)]⟩]⟩,
    ⟨[
    ], .other [] [⟨4, [(7, .ptr 5 ⟨[(0, 1, 0)], false⟩)]⟩]⟩,
    ⟨[
      ⟨[.drop 5], none, true⟩,
      ⟨[.drop 4], none, true⟩,
    ], .other [] []⟩,
  ]

/-- `solve`'s block start states. -/
def «ownership_drops_a_field_handed_on_through_a_second_join_alone».«field».start : Nat → Option AState := table «ownership_drops_a_field_handed_on_through_a_second_join_alone».«field» [
    some ⟨[3, 3, 3, 3, 3, 3, 3], [], [], [false, false, false, false]⟩,
    some ⟨[3, 3, 3, 3, 3, 3, 3], [], [], [false, false, false, false]⟩,
    some ⟨[3, 3, 3, 3, 3, 3, 3], [], [], [false, false, false, false]⟩,
    some ⟨[3, 3, 3, 3, 3, 15, 15], [], [], [false, false, false, false]⟩,
    some ⟨[3, 3, 3, 3, 15, 15, 15], [], [], [false, false, false, false]⟩,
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
  joins := [5, 7]
  under := fun
    | 0 => [⟨1, [], false⟩]
    | 1 => [⟨2, [], false⟩]
    | 5 => [⟨0, [], false⟩]
    | 7 => [⟨0, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨1, [], false⟩]
    | 2 => [⟨0, [], false⟩]
    | 3 => [⟨0, [(0, 0, 0)], false⟩]
    | 4 => [⟨0, [(0, 0, 0)], false⟩]
    | 5 => [⟨0, [], false⟩]
    | 6 => [⟨0, [(0, 1, 0)], false⟩]
    | _ => []
  base := fun
    | 1 => some (0, ⟨[], false⟩)
    | 2 => some (5, ⟨[], false⟩)
    | 3 => some (5, ⟨[(0, 0, 0)], false⟩)
    | 5 => some (7, ⟨[], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := [⟨0, [(0, 1, 0)], false⟩, ⟨0, [], false⟩, ⟨3, [], false⟩, ⟨3, [(0, 0, 0)], false⟩, ⟨4, [], false⟩]
  cells := [.pair ⟨0, [(0, 1, 0)], false⟩ none,
    .pair ⟨0, [], false⟩ none,
    .pair ⟨3, [], false⟩ none,
    .pair ⟨3, [(0, 0, 0)], false⟩ none,
    .pair ⟨4, [], false⟩ none,
    .bind ⟨0, [(0, 1, 0)], false⟩ ⟨3, [], false⟩ 0 none,
    .bind ⟨0, [(0, 1, 0)], false⟩ ⟨4, [], false⟩ 0 none,
    .bind ⟨0, [], false⟩ ⟨3, [], false⟩ 1 none,
    .bind ⟨0, [], false⟩ ⟨3, [(0, 0, 0)], false⟩ 1 none,
    .bind ⟨0, [], false⟩ ⟨4, [], false⟩ 1 none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .write 0], none, false⟩,
    ], .other [] [⟨1, []⟩, ⟨2, []⟩]⟩,
    ⟨[
    ], .other [] [⟨3, [(5, .at ⟨0, [], false⟩)]⟩]⟩,
    ⟨[
    ], .other [] [⟨3, [(5, .none)]⟩]⟩,
    ⟨[
      ⟨[.drop 6], none, true⟩,
    ], .other [] [⟨4, [(7, .param 5)]⟩]⟩,
    ⟨[
      ⟨[.drop 2], none, true⟩,
    ], .other [] []⟩,
  ]

/-- `solve`'s block start states. -/
def «ownership_drops_a_field_handed_on_through_a_second_join_alone».«beside».start : Nat → Option AState := table «ownership_drops_a_field_handed_on_through_a_second_join_alone».«beside» [
    some ⟨[3, 3, 3, 3, 3, 3, 3, 3, 3, 3], [], [], [false, false, false, false, false]⟩,
    some ⟨[3, 3, 3, 3, 3, 3, 3, 3, 3, 3], [], [], [false, false, false, false, false]⟩,
    some ⟨[3, 3, 3, 3, 3, 3, 3, 3, 3, 3], [], [], [false, false, false, false, false]⟩,
    some ⟨[3, 3, 3, 3, 3, 15, 3, 15, 15, 3], [], [], [false, false, false, false, false]⟩,
    some ⟨[12, 3, 15, 3, 15, 15, 15, 15, 15, 15], [], [], [false, false, false, false, false]⟩,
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
    | 5 => [⟨0, [(0, 0, 0)], false⟩, ⟨0, [], false⟩]
    | _ => []
  names := fun
    | 0 => [⟨0, [], false⟩]
    | 1 => [⟨1, [], false⟩]
    | 2 => [⟨0, [(0, 0, 0)], false⟩]
    | 3 => [⟨0, [(0, 0, 0), (0, 1, 0)], false⟩]
    | 4 => [⟨0, [(0, 0, 0)], false⟩, ⟨0, [], false⟩]
    | 5 => [⟨0, [(0, 0, 0), (0, 1, 0)], false⟩, ⟨0, [(0, 1, 0)], false⟩]
    | 6 => [⟨3, [], false⟩]
    | _ => []
  base := fun
    | 1 => some (0, ⟨[], false⟩)
    | 4 => some (5, ⟨[], false⟩)
    | 5 => some (5, ⟨[(0, 1, 0)], false⟩)
    | 6 => some (2, ⟨[], false⟩)
    | _ => none
  sole := fun _ => false
  tracked := [⟨0, [(0, 0, 0), (0, 1, 0)], false⟩, ⟨0, [(0, 0, 0)], false⟩, ⟨0, [], false⟩, ⟨4, [], false⟩, ⟨4, [(0, 1, 0)], false⟩]
  cells := [.pair ⟨0, [(0, 0, 0), (0, 1, 0)], false⟩ none,
    .pair ⟨0, [(0, 0, 0)], false⟩ none,
    .pair ⟨0, [], false⟩ none,
    .pair ⟨4, [], false⟩ none,
    .pair ⟨4, [(0, 1, 0)], false⟩ none,
    .bind ⟨0, [(0, 0, 0), (0, 1, 0)], false⟩ ⟨4, [], false⟩ 0 none,
    .bind ⟨0, [(0, 0, 0), (0, 1, 0)], false⟩ ⟨4, [(0, 1, 0)], false⟩ 0 none,
    .bind ⟨0, [(0, 0, 0)], false⟩ ⟨4, [], false⟩ 1 none,
    .bind ⟨0, [(0, 0, 0)], false⟩ ⟨4, [(0, 1, 0)], false⟩ 1 none,
    .bind ⟨0, [], false⟩ ⟨4, [], false⟩ 2 none,
    .bind ⟨0, [], false⟩ ⟨4, [(0, 1, 0)], false⟩ 2 none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .write 0], none, false⟩,
    ], .other [] [⟨1, []⟩, ⟨2, []⟩]⟩,
    ⟨[
    ], .other [] [⟨3, [(5, .at ⟨0, [(0, 0, 0)], false⟩)]⟩]⟩,
    ⟨[
    ], .other [] [⟨3, [(5, .at ⟨0, [], false⟩)]⟩]⟩,
    ⟨[
      ⟨[.drop 3], none, true⟩,
      ⟨[.use 6, .write 5], none, false⟩,
      ⟨[.drop 4], none, true⟩,
    ], .other [] []⟩,
  ]

/-- `solve`'s block start states. -/
def «ownership_drops_a_field_handed_on_through_a_second_join_alone».«either».start : Nat → Option AState := table «ownership_drops_a_field_handed_on_through_a_second_join_alone».«either» [
    some ⟨[3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3], [], [], [false, false, false, false, false]⟩,
    some ⟨[3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3], [], [], [false, false, false, false, false]⟩,
    some ⟨[3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3], [], [], [false, false, false, false, false]⟩,
    some ⟨[3, 3, 3, 3, 3, 12, 15, 12, 15, 12, 12], [], [], [false, false, false, false, false]⟩,
  ]

set_option maxRecDepth 100000 in
theorem «ownership_drops_a_field_handed_on_through_a_second_join_alone».«either».refused : refuses «ownership_drops_a_field_handed_on_through_a_second_join_alone».«either» «ownership_drops_a_field_handed_on_through_a_second_join_alone».«either».start 3 = true := by
  decide +kernel

set_option maxRecDepth 100000 in
theorem «ownership_drops_a_field_handed_on_through_a_second_join_alone».«either».rejected : ¬ Accepted «ownership_drops_a_field_handed_on_through_a_second_join_alone».«either» :=
  rejected_of_faults (ks := [.doubleDrop, .danglingView]) (fuel := 40) (by decide +kernel)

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
    ], .other [] [⟨1, []⟩, ⟨3, []⟩]⟩,
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 2, .write 3, .derive 3 2], none, false⟩,
      ⟨[.begin 1], none, false⟩,
      ⟨[.write 4, .flag 1 (some true)], none, false⟩,
      ⟨[], (some 2), false⟩,
      ⟨[.drop 5], none, true⟩,
    ], .other [] [⟨3, []⟩]⟩,
    ⟨[
    ], .other [] []⟩,
    ⟨[
    ], .other [] []⟩,
  ]

/-- `solve`'s block start states. -/
def «ownership_refuses_to_drop_a_copy_of_a_view_payload».«view_payload_copy».start : Nat → Option AState := table «ownership_refuses_to_drop_a_copy_of_a_view_payload».«view_payload_copy» [
    some ⟨[3], [], [], [false]⟩,
    some ⟨[3], [], [], [false]⟩,
    some ⟨[3], [], [], [true]⟩,
    some ⟨[15], [], [], [true]⟩,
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
    ], .other [] [⟨1, []⟩, ⟨3, []⟩]⟩,
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 2, .write 3, .derive 3 2], none, false⟩,
      ⟨[.begin 1], none, false⟩,
      ⟨[.write 4, .flag 1 (some true)], none, false⟩,
      ⟨[], (some 2), false⟩,
    ], .other [] [⟨3, []⟩]⟩,
    ⟨[
      ⟨[.drop 5], none, true⟩,
    ], .other [] []⟩,
    ⟨[
    ], .other [] []⟩,
  ]

/-- `solve`'s block start states. -/
def «ownership_refuses_to_drop_a_copy_of_a_view_payload».«view_payload_copy_2».start : Nat → Option AState := table «ownership_refuses_to_drop_a_copy_of_a_view_payload».«view_payload_copy_2» [
    some ⟨[3], [], [], [false]⟩,
    some ⟨[3], [], [], [false]⟩,
    some ⟨[3], [], [], [true]⟩,
    some ⟨[3], [], [], [true]⟩,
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
    ], .other [] [⟨1, []⟩, ⟨3, []⟩]⟩,
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 2, .write 3, .derive 3 2], none, false⟩,
      ⟨[.begin 1], none, false⟩,
      ⟨[.write 4, .flag 1 (some true)], none, false⟩,
      ⟨[], (some 2), false⟩,
      ⟨[.drop 5], none, true⟩,
    ], .other [] [⟨3, []⟩]⟩,
    ⟨[
      ⟨[.drop 5], none, true⟩,
    ], .other [] []⟩,
    ⟨[
    ], .other [] []⟩,
  ]

/-- `solve`'s block start states. -/
def «ownership_refuses_to_drop_a_copy_of_a_view_payload».«view_payload_copy_3».start : Nat → Option AState := table «ownership_refuses_to_drop_a_copy_of_a_view_payload».«view_payload_copy_3» [
    some ⟨[3], [], [], [false]⟩,
    some ⟨[3], [], [], [false]⟩,
    some ⟨[3], [], [], [true]⟩,
    some ⟨[15], [], [], [true]⟩,
  ]

set_option maxRecDepth 100000 in
theorem «ownership_refuses_to_drop_a_copy_of_a_view_payload».«view_payload_copy_3».refused : refuses «ownership_refuses_to_drop_a_copy_of_a_view_payload».«view_payload_copy_3» «ownership_refuses_to_drop_a_copy_of_a_view_payload».«view_payload_copy_3».start 1 = true := by
  decide +kernel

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
  tracked := [⟨0, [], false⟩, ⟨1, [], false⟩, ⟨2, [], false⟩, ⟨7, [], false⟩, ⟨6, [], false⟩]
  cells := [.pair ⟨0, [], false⟩ none,
    .pair ⟨1, [], false⟩ none,
    .pair ⟨2, [], false⟩ none,
    .pair ⟨7, [], false⟩ none,
    .pair ⟨6, [], false⟩ none,
    .pair ⟨6, [], false⟩ (some 3),
    .pair ⟨0, [], false⟩ (some 3),
    .pair ⟨1, [], false⟩ (some 3),
    .bind ⟨0, [], false⟩ ⟨7, [], false⟩ 0 none,
    .bind ⟨0, [], false⟩ ⟨7, [], false⟩ 6 (some 3),
    .bind ⟨0, [], false⟩ ⟨6, [], false⟩ 0 none,
    .bind ⟨0, [], false⟩ ⟨6, [], false⟩ 6 (some 3),
    .bind ⟨1, [], false⟩ ⟨7, [], false⟩ 1 none,
    .bind ⟨1, [], false⟩ ⟨7, [], false⟩ 7 (some 3),
    .bind ⟨1, [], false⟩ ⟨6, [], false⟩ 1 none,
    .bind ⟨1, [], false⟩ ⟨6, [], false⟩ 7 (some 3),
    .bind ⟨2, [], false⟩ ⟨7, [], false⟩ 2 none]
  borrows := []
  reads := [3]
  blocks := [
    ⟨[
    ], .other [] [⟨1, []⟩, ⟨2, []⟩]⟩,
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .write 0], none, false⟩,
    ], .other [] [⟨3, [(4, .at ⟨0, [], false⟩)]⟩]⟩,
    ⟨[
      ⟨[.begin 1], none, false⟩,
      ⟨[.use 1, .write 2], none, false⟩,
    ], .other [] [⟨3, [(4, .at ⟨1, [], false⟩)]⟩]⟩,
    ⟨[
      ⟨[.begin 3, .flag 3 none], none, false⟩,
      ⟨[.write 6, .flag 3 (some true)], none, false⟩,
    ], .other [] [⟨4, []⟩, ⟨5, []⟩]⟩,
    ⟨[
      ⟨[.write 6, .flag 3 (some false)], none, false⟩,
    ], .other [] [⟨6, [(6, .param 4)]⟩]⟩,
    ⟨[
      ⟨[.begin 2], none, false⟩,
      ⟨[.use 1, .write 3], none, false⟩,
    ], .other [] [⟨6, [(6, .at ⟨2, [], false⟩)]⟩]⟩,
    ⟨[
      ⟨[.drop 5], none, true⟩,
      ⟨[.use 6, .fresh 0], none, false⟩,
    ], .flagBranch 0 ⟨7, []⟩ ⟨8, []⟩⟩,
    ⟨[
      ⟨[.drop 4], none, true⟩,
    ], .other [] [⟨8, []⟩]⟩,
    ⟨[
    ], .other [] []⟩,
  ]

/-- `solve`'s block start states. -/
def «a_drop_through_a_join_follows_the_flag_of_the_join_moved_into_it».«moved».start : Nat → Option AState := table «a_drop_through_a_join_follows_the_flag_of_the_join_moved_into_it».«moved» [
    some ⟨[3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3], [], [true], [false, false, false, false, false]⟩,
    some ⟨[3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3], [], [true], [false, false, false, false, false]⟩,
    some ⟨[3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3], [], [true], [false, false, false, false, false]⟩,
    some ⟨[3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 15, 15, 3, 3, 15, 15, 3], [], [true], [false, false, false, false, false]⟩,
    some ⟨[3, 3, 3, 3, 3, 1, 1, 1, 3, 1, 15, 5, 3, 1, 15, 5, 3], [], [true], [false, false, false, false, false]⟩,
    some ⟨[3, 3, 3, 3, 3, 1, 1, 1, 3, 1, 15, 5, 3, 1, 15, 5, 3], [], [true], [false, false, false, false, false]⟩,
    some ⟨[3, 3, 3, 3, 3, 3, 3, 3, 15, 11, 15, 15, 15, 11, 15, 15, 15], [], [true], [false, false, false, false, false]⟩,
    some ⟨[15, 15, 15, 12, 15, 1, 1, 1, 15, 1, 15, 5, 15, 1, 15, 5, 15], [], [false], [false, false, false, false, false]⟩,
    some ⟨[15, 15, 15, 12, 15, 14, 15, 15, 15, 11, 15, 15, 15, 11, 15, 15, 15], [], [false], [false, false, false, false, false]⟩,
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
  tracked := [⟨0, [], false⟩, ⟨1, [], false⟩, ⟨2, [], false⟩, ⟨7, [], false⟩, ⟨6, [], false⟩]
  cells := [.pair ⟨0, [], false⟩ none,
    .pair ⟨1, [], false⟩ none,
    .pair ⟨2, [], false⟩ none,
    .pair ⟨7, [], false⟩ none,
    .pair ⟨6, [], false⟩ none,
    .pair ⟨6, [], false⟩ (some 3),
    .pair ⟨0, [], false⟩ (some 3),
    .pair ⟨1, [], false⟩ (some 3),
    .bind ⟨0, [], false⟩ ⟨7, [], false⟩ 0 none,
    .bind ⟨0, [], false⟩ ⟨7, [], false⟩ 6 (some 3),
    .bind ⟨0, [], false⟩ ⟨6, [], false⟩ 0 none,
    .bind ⟨0, [], false⟩ ⟨6, [], false⟩ 6 (some 3),
    .bind ⟨1, [], false⟩ ⟨7, [], false⟩ 1 none,
    .bind ⟨1, [], false⟩ ⟨7, [], false⟩ 7 (some 3),
    .bind ⟨1, [], false⟩ ⟨6, [], false⟩ 1 none,
    .bind ⟨1, [], false⟩ ⟨6, [], false⟩ 7 (some 3),
    .bind ⟨2, [], false⟩ ⟨7, [], false⟩ 2 none]
  borrows := []
  reads := [3]
  blocks := [
    ⟨[
    ], .other [] [⟨1, []⟩, ⟨2, []⟩]⟩,
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 1, .write 0], none, false⟩,
    ], .other [] [⟨3, [(4, .at ⟨0, [], false⟩)]⟩]⟩,
    ⟨[
      ⟨[.begin 1], none, false⟩,
      ⟨[.use 1, .write 2], none, false⟩,
    ], .other [] [⟨3, [(4, .at ⟨1, [], false⟩)]⟩]⟩,
    ⟨[
      ⟨[.begin 3, .flag 3 none], none, false⟩,
      ⟨[.write 6, .flag 3 (some true)], none, false⟩,
    ], .other [] [⟨4, []⟩, ⟨5, []⟩]⟩,
    ⟨[
    ], .other [] [⟨6, [(6, .param 4)]⟩]⟩,
    ⟨[
      ⟨[.begin 2], none, false⟩,
      ⟨[.use 1, .write 3], none, false⟩,
    ], .other [] [⟨6, [(6, .at ⟨2, [], false⟩)]⟩]⟩,
    ⟨[
      ⟨[.drop 5], none, true⟩,
      ⟨[.use 6, .fresh 0], none, false⟩,
    ], .flagBranch 0 ⟨7, []⟩ ⟨8, []⟩⟩,
    ⟨[
      ⟨[.drop 4], none, true⟩,
    ], .other [] [⟨8, []⟩]⟩,
    ⟨[
    ], .other [] []⟩,
  ]

/-- `solve`'s block start states. -/
def «a_drop_through_a_join_follows_the_flag_of_the_join_moved_into_it».«kept».start : Nat → Option AState := table «a_drop_through_a_join_follows_the_flag_of_the_join_moved_into_it».«kept» [
    some ⟨[3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3], [], [true], [false, false, false, false, false]⟩,
    some ⟨[3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3], [], [true], [false, false, false, false, false]⟩,
    some ⟨[3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3], [], [true], [false, false, false, false, false]⟩,
    some ⟨[3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 15, 15, 3, 3, 15, 15, 3], [], [true], [false, false, false, false, false]⟩,
    some ⟨[3, 3, 3, 3, 3, 1, 1, 1, 3, 1, 15, 5, 3, 1, 15, 5, 3], [], [true], [false, false, false, false, false]⟩,
    some ⟨[3, 3, 3, 3, 3, 1, 1, 1, 3, 1, 15, 5, 3, 1, 15, 5, 3], [], [true], [false, false, false, false, false]⟩,
    some ⟨[3, 3, 3, 3, 3, 1, 1, 1, 15, 5, 15, 5, 15, 5, 15, 5, 15], [], [true], [false, false, false, false, false]⟩,
    some ⟨[15, 15, 15, 12, 15, 5, 5, 5, 15, 5, 15, 5, 15, 5, 15, 5, 15], [], [false], [false, false, false, false, false]⟩,
    some ⟨[15, 15, 15, 12, 15, 4, 5, 5, 15, 5, 15, 5, 15, 5, 15, 5, 15], [], [false], [false, false, false, false, false]⟩,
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
  tracked := [⟨0, [], false⟩, ⟨1, [], false⟩, ⟨5, [], false⟩]
  cells := [.pair ⟨0, [], false⟩ none,
    .pair ⟨1, [], false⟩ none,
    .pair ⟨5, [], false⟩ none,
    .bind ⟨0, [], false⟩ ⟨5, [], false⟩ 0 none,
    .bind ⟨1, [], false⟩ ⟨5, [], false⟩ 1 none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 0, .write 2, .derive 2 0], none, false⟩,
    ], .other [] [⟨1, []⟩, ⟨2, []⟩]⟩,
    ⟨[
    ], .other [] [⟨3, [(8, .at ⟨0, [], false⟩)]⟩]⟩,
    ⟨[
      ⟨[.begin 1], none, false⟩,
      ⟨[.use 1, .write 3, .derive 3 1], none, false⟩,
    ], .other [] [⟨3, [(8, .at ⟨1, [], false⟩)]⟩]⟩,
    ⟨[
      ⟨[.drop 4], none, true⟩,
    ], .other [] []⟩,
  ]

/-- `solve`'s block start states. -/
def «a_drop_through_a_join_reads_what_the_join_is_bound_to».«bound».start : Nat → Option AState := table «a_drop_through_a_join_reads_what_the_join_is_bound_to».«bound» [
    some ⟨[3, 3, 3, 3, 3], [], [], [false, false, false]⟩,
    some ⟨[3, 3, 3, 3, 3], [], [], [true, false, true]⟩,
    some ⟨[3, 3, 3, 3, 3], [], [], [true, false, true]⟩,
    some ⟨[3, 3, 3, 15, 15], [], [], [true, false, true]⟩,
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
  tracked := [⟨0, [], false⟩, ⟨1, [], false⟩, ⟨5, [], false⟩]
  cells := [.pair ⟨0, [], false⟩ none,
    .pair ⟨1, [], false⟩ none,
    .pair ⟨5, [], false⟩ none,
    .bind ⟨0, [], false⟩ ⟨5, [], false⟩ 0 none,
    .bind ⟨1, [], false⟩ ⟨5, [], false⟩ 1 none]
  borrows := []
  reads := []
  blocks := [
    ⟨[
      ⟨[.begin 0], none, false⟩,
      ⟨[.use 0, .write 2, .derive 2 0], none, false⟩,
    ], .other [] [⟨1, []⟩, ⟨2, []⟩]⟩,
    ⟨[
      ⟨[.use 1, .write 2, .derive 2 1], none, false⟩,
    ], .other [] [⟨3, [(8, .at ⟨0, [], false⟩)]⟩]⟩,
    ⟨[
      ⟨[.begin 1], none, false⟩,
      ⟨[.use 1, .write 3, .derive 3 1], none, false⟩,
    ], .other [] [⟨3, [(8, .at ⟨1, [], false⟩)]⟩]⟩,
    ⟨[
      ⟨[.drop 4], none, true⟩,
    ], .other [] []⟩,
  ]

/-- `solve`'s block start states. -/
def «a_drop_through_a_join_reads_what_the_join_is_bound_to».«rewritten».start : Nat → Option AState := table «a_drop_through_a_join_reads_what_the_join_is_bound_to».«rewritten» [
    some ⟨[3, 3, 3, 3, 3], [], [], [false, false, false]⟩,
    some ⟨[3, 3, 3, 3, 3], [], [], [true, false, true]⟩,
    some ⟨[3, 3, 3, 3, 3], [], [], [true, false, true]⟩,
    some ⟨[3, 3, 3, 15, 15], [], [], [true, false, false]⟩,
  ]

set_option maxRecDepth 100000 in
theorem «a_drop_through_a_join_reads_what_the_join_is_bound_to».«rewritten».accepted : Accepted «a_drop_through_a_join_reads_what_the_join_is_bound_to».«rewritten» :=
  ⟨«a_drop_through_a_join_reads_what_the_join_is_bound_to».«rewritten».start, by decide +kernel⟩

/-! ## Bodies the model does not decide

* `ownership_rejects_dead_anchor_and_escaping_local_returns/escape_ptr`: refused by a check the model does not have: b0: v1: returns a pointer into local slot s0
* `ownership_rejects_dead_anchor_and_escaping_local_returns/escape_dest_view`: refused by a check the model does not have: b0: returns a view anchored on a local slot
* `memmove_requires_plain_operands_and_preserves_plain_sources/plain`: tracks no place, so the analysis checks nothing
* `memmove_requires_plain_operands_and_preserves_plain_sources/resource`: refused before the analysis has tables: a1: move requires plain operands
* `memmove_requires_plain_operands_and_preserves_plain_sources/resource_2`: refused before the analysis has tables: a0: move requires plain operands
* `memmove_requires_plain_operands_and_preserves_plain_sources/resource_3`: refused before the analysis has tables: a0: move requires plain operands
* `mutable_call_checks_the_places_carried_by_block_parameters/siblings`: tracks no place, so the analysis checks nothing
* `mutable_call_checks_the_places_carried_by_block_parameters/same`: refused before the analysis has tables: a3: a mut place overlaps argument 1
* `an_edge_into_the_entry_block_keeps_each_pointer_parameter/rebound`: refused before the analysis has tables: an edge into b0 gives pointer parameter v1 v7
* `mutable_call_compares_byte_windows_of_one_record/apart`: tracks no place, so the analysis checks nothing
* `mutable_call_compares_byte_windows_of_one_record/shared`: refused before the analysis has tables: a2: a mut place overlaps argument 0
* `mutable_call_compares_byte_windows_of_one_record/shared_2`: refused before the analysis has tables: a2: a mut place overlaps argument 0
* `mutable_call_keeps_a_field_inside_its_byte_window/apart`: tracks no place, so the analysis checks nothing
* `mutable_call_keeps_a_field_inside_its_byte_window/apart_2`: tracks no place, so the analysis checks nothing
* `mutable_call_keeps_a_field_inside_its_byte_window/shared`: refused before the analysis has tables: a4: a mut place overlaps argument 1
* `mutable_call_follows_byte_windows_through_a_join/apart`: tracks no place, so the analysis checks nothing
* `mutable_call_follows_byte_windows_through_a_join/apart_2`: tracks no place, so the analysis checks nothing
* `mutable_call_follows_byte_windows_through_a_join/shared`: refused before the analysis has tables: a3: a mut place overlaps argument 1
* `a_dangling_view_spoils_only_its_byte_window/apart`: names byte windows; the model's places overlap by prefix only
* `a_dangling_view_spoils_only_its_byte_window/apart_2`: names byte windows; the model's places overlap by prefix only
* `a_dangling_view_spoils_only_its_byte_window/shared`: names byte windows; the model's places overlap by prefix only
* `mutable_call_tells_fields_of_one_homed_record_apart/apart`: tracks no place, so the analysis checks nothing
* `mutable_call_tells_fields_of_one_homed_record_apart/shared`: refused before the analysis has tables: a2: a mut place overlaps argument 1
* `replacing_a_frame_view_ends_its_old_borrow/replacement`: names byte windows; the model's places overlap by prefix only
* `replacing_a_frame_view_ends_its_old_borrow/stale`: names byte windows; the model's places overlap by prefix only
* `replacing_a_frame_view_ends_its_old_borrow/stale_2`: names byte windows; the model's places overlap by prefix only
* `replacing_a_frame_view_ends_its_old_borrow/stale_3`: names byte windows; the model's places overlap by prefix only
* `replacing_a_frame_view_ends_its_old_borrow/stale_4`: names byte windows; the model's places overlap by prefix only
-/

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
    refuses «ownership_refuses_to_drop_a_copy_of_a_view_payload».«view_payload_copy» «ownership_refuses_to_drop_a_copy_of_a_view_payload».«view_payload_copy».start 1 = true ∧
    refuses «ownership_refuses_to_drop_a_copy_of_a_view_payload».«view_payload_copy_2» «ownership_refuses_to_drop_a_copy_of_a_view_payload».«view_payload_copy_2».start 2 = true ∧
    refuses «ownership_refuses_to_drop_a_copy_of_a_view_payload».«view_payload_copy_3» «ownership_refuses_to_drop_a_copy_of_a_view_payload».«view_payload_copy_3».start 1 = true ∧
    Accepted «a_drop_through_a_join_follows_the_flag_of_the_join_moved_into_it».«moved» ∧
    refuses «a_drop_through_a_join_follows_the_flag_of_the_join_moved_into_it».«kept» «a_drop_through_a_join_follows_the_flag_of_the_join_moved_into_it».«kept».start 7 = true ∧
    ¬ Accepted «a_drop_through_a_join_follows_the_flag_of_the_join_moved_into_it».«kept» ∧
    refuses «a_drop_through_a_join_reads_what_the_join_is_bound_to».«bound» «a_drop_through_a_join_reads_what_the_join_is_bound_to».«bound».start 3 = true ∧
    Accepted «a_drop_through_a_join_reads_what_the_join_is_bound_to».«rewritten» :=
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
    «ownership_refuses_to_drop_a_copy_of_a_view_payload».«view_payload_copy».refused,
    «ownership_refuses_to_drop_a_copy_of_a_view_payload».«view_payload_copy_2».refused,
    «ownership_refuses_to_drop_a_copy_of_a_view_payload».«view_payload_copy_3».refused,
    «a_drop_through_a_join_follows_the_flag_of_the_join_moved_into_it».«moved».accepted,
    «a_drop_through_a_join_follows_the_flag_of_the_join_moved_into_it».«kept».refused,
    «a_drop_through_a_join_follows_the_flag_of_the_join_moved_into_it».«kept».rejected,
    «a_drop_through_a_join_reads_what_the_join_is_bound_to».«bound».refused,
    «a_drop_through_a_join_reads_what_the_join_is_bound_to».«rewritten».accepted⟩

end Hirsel.CoreIR.Own.Fixture
