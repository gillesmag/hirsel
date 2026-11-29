import Init

namespace Simd

/-- Each round replaces adjacent nodes by their parent. -/
def reduce (op : α → α → α) : Nat → (Nat → α) → α
  | 0, x => x 0
  | k+1, x => reduce op k (fun j => op (x (2*j)) (x (2*j+1)))

/-- A midpoint split constructs the same tree for 2, 4 and 8 lanes.
Taking α to be syntax and op the node constructor gives literal tree equality. -/
theorem midpoint (op : α → α → α) (x : Nat → α) (k : Fin 3) :
    reduce op (k.val + 1) x =
      op (reduce op k.val x) (reduce op k.val (fun j => x (2^k.val+j))) := by
  match k with
  | ⟨0, _⟩ | ⟨1, _⟩ | ⟨2, _⟩ => rfl

theorem shuffleIndex (i : Fin (2*n)) :
    (if i.val < n then i.val else i.val - n) < n := by
  have := i.isLt
  split <;> omega

/-- Input coordinates selected by the two shuffle masks for stride s.
The low row of each pair has its stride bit clear. -/
def source (n s r j : Nat) : Nat × Nat :=
  let high := r / s % 2 == 1
  let lowRow := if high then r-s else r
  let highLane := j / s % 2 == 1
  let index := if high then (if highLane then n+j else j+s)
               else (if highLane then n+j-s else j)
  if index < n then (lowRow, index) else (lowRow+s, index-n)

def stage (n s : Nat) (p : Nat × Nat) := source n s p.1 p.2

theorem exchangeBit (n s r j : Nat) (h :
    (n = 2 ∨ n = 4 ∨ n = 8) ∧ (s = 1 ∨ s = 2 ∨ s = 4) ∧ s < n ∧ r < n ∧ j < n) :
    source n s r j = (r ^^^ (((r ^^^ j) &&& s)), j ^^^ (((r ^^^ j) &&& s))) := by
  have all : ∀ n s r j : Fin 9,
      ((n.val = 2 ∨ n.val = 4 ∨ n.val = 8) ∧ (s.val = 1 ∨ s.val = 2 ∨ s.val = 4) ∧
        s.val < n.val ∧ r.val < n.val ∧ j.val < n.val) →
      source n.val s.val r.val j.val =
        (r.val ^^^ ((r.val ^^^ j.val) &&& s.val), j.val ^^^ ((r.val ^^^ j.val) &&& s.val)) := by
    decide
  exact all ⟨n, by omega⟩ ⟨s, by omega⟩ ⟨r, by omega⟩ ⟨j, by omega⟩ h

theorem transpose4 : ∀ r j : Fin 4,
    stage 4 1 (stage 4 2 (r.val, j.val)) = (j.val, r.val) := by decide

theorem transpose8 : ∀ r j : Fin 8,
    stage 8 1 (stage 8 2 (stage 8 4 (r.val, j.val))) = (j.val, r.val) := by decide

end Simd

/-- info: 'Simd.midpoint' depends on axioms: [propext] -/
#guard_msgs in
#print axioms Simd.midpoint

/-- info: 'Simd.shuffleIndex' depends on axioms: [propext, Quot.sound] -/
#guard_msgs in
#print axioms Simd.shuffleIndex

/-- info: 'Simd.exchangeBit' depends on axioms: [propext, Quot.sound] -/
#guard_msgs in
#print axioms Simd.exchangeBit

/-- info: 'Simd.transpose4' does not depend on any axioms -/
#guard_msgs in
#print axioms Simd.transpose4

/-- info: 'Simd.transpose8' does not depend on any axioms -/
#guard_msgs in
#print axioms Simd.transpose8
