import OwnSoundness.ViewFixture

namespace Hirsel.CoreIR.Own

private def outTo (source target : Nat) (s : AState) : Option AState := do
  let block ← viewCopy.blocks[source]?
  let (_, state) ← (blockOuts viewCopy s block).find? (fun (block, _) => block == target)
  return state

private def checkBlock (index : Nat) (start : Option AState) : Option Bool := do
  let state ← start
  let block ← viewCopy.blocks[index]?
  return blockOk viewCopy state block

example : viewCopy.wf = true := by decide

theorem viewCopy_normal_drop_rejected :
    checkBlock 1 (outTo 0 1 AState.init) = some false := by decide

theorem viewCopy_failure_drop_rejected :
    checkBlock 2 ((outTo 0 1 AState.init).bind (outTo 1 2)) = some false := by decide

end Hirsel.CoreIR.Own
