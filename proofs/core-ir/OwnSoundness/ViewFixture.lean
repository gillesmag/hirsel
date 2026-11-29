import OwnSoundness.Model

namespace Hirsel.CoreIR.Own

def viewCopy : Prog where
  slots := 2
  roots := 3
  views := [true]
  joins := []
  under := fun _ => []
  names := fun
    | 0 => [⟨2, [], false⟩]
    | 1 => [⟨2, [(1, 1, 0)], false⟩]
    | 2 => [⟨2, [(1, 1, 0)], false⟩]
    | 3 => [⟨0, [], false⟩]
    | 4 => [⟨1, [], false⟩]
    | 5 => [⟨0, [], false⟩]
    | _ => []
  base := fun _ => none
  sole := fun _ => false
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

end Hirsel.CoreIR.Own
