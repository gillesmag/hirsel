use super::{ComputeKit, Error, PROFILE, Raw, link};
use hirsel_core_ir::{Identity, text, wf};

/// W8 law: batched steps spend exactly what the steps one at a time would.
/// Every step is followed by a bump of the marker at `p`, so under a budget
/// of `b` steps a body of `total` steps fails OutOfTime (kind 8, `abi.h`)
/// with the marker at `b` when `b < total`, and returns `1000 + total` when
/// it finishes. `group` is one block of four steps; `region` loops `word` times
/// through a header step and an arm of one step (trips 0 and 1) or two;
/// `call` takes two steps, calls `callee`'s three, and takes one more.
pub(super) fn check(kit: &ComputeKit) -> Result<(), Box<dyn Error>> {
    let source = "core v1
type t0 = own \"Marker\" { steps: u64 }
sig g0 = (ptr(place t0), u64) -> (u64)
inst n0 = fixture@1/steps/group [] []
inst n1 = fixture@1/steps/region [] []
inst n2 = fixture@1/steps/call [] []
inst n3 = fixture@1/steps/callee [] []
fn f0 = n0 g0 {
 addr a0 = v0 : t0
 addr a1 = a0 field 0 : u64
b0(v0: ptr(place t0), v1: u64):
 address a0
 address a1
 v2: u64 = const 1
 v3: u64 = const 0
 store a1, v3
 step
 v4: u64 = read a1
 v5: u64 = add v4, v2
 store a1, v5
 step
 v6: u64 = read a1
 v7: u64 = add v6, v2
 store a1, v7
 step
 v8: u64 = read a1
 v9: u64 = add v8, v2
 store a1, v9
 step
 v10: u64 = read a1
 v11: u64 = add v10, v2
 store a1, v11
 v12: u64 = const 1000
 v13: u64 = add v11, v12
 return v13
}
fn f1 = n1 g0 {
 addr a0 = v0 : t0
 addr a1 = a0 field 0 : u64
b0(v0: ptr(place t0), v1: u64):
 address a0
 address a1
 v2: u64 = const 1
 v3: u64 = const 0
 store a1, v3
 jump b1(v3)
b1(v4: u64):
 step
 v5: u64 = read a1
 v6: u64 = add v5, v2
 store a1, v6
 v7: u64 = const 2
 v8: bool = lt v4, v7
 branch v8, b2, b3
b2:
 step
 v9: u64 = read a1
 v10: u64 = add v9, v2
 store a1, v10
 jump b4
b3:
 step
 v11: u64 = read a1
 v12: u64 = add v11, v2
 store a1, v12
 step
 v13: u64 = read a1
 v14: u64 = add v13, v2
 store a1, v14
 jump b4
b4:
 v15: u64 = add v4, v2
 v16: bool = lt v15, v1
 branch v16, b1(v15), b5
b5:
 v17: u64 = read a1
 v18: u64 = const 1000
 v19: u64 = add v17, v18
 return v19
}
fn f2 = n2 g0 {
 addr a0 = v0 : t0
 addr a1 = a0 field 0 : u64
b0(v0: ptr(place t0), v1: u64):
 address a0
 address a1
 v2: u64 = const 1
 v3: u64 = const 0
 store a1, v3
 step
 v4: u64 = read a1
 v5: u64 = add v4, v2
 store a1, v5
 step
 v6: u64 = read a1
 v7: u64 = add v6, v2
 store a1, v7
 v8: u64 = call f3 g0 (v0, v1)
 step
 v9: u64 = read a1
 v10: u64 = add v9, v2
 store a1, v10
 v11: u64 = const 1000
 v12: u64 = add v10, v11
 return v12
}
fn f3 = n3 g0 {
 addr a0 = v0 : t0
 addr a1 = a0 field 0 : u64
b0(v0: ptr(place t0), v1: u64):
 address a0
 address a1
 v2: u64 = const 1
 step
 v3: u64 = read a1
 v4: u64 = add v3, v2
 store a1, v4
 step
 v5: u64 = read a1
 v6: u64 = add v5, v2
 store a1, v6
 step
 v7: u64 = read a1
 v8: u64 = add v7, v2
 store a1, v8
 return v2
}
";
    let module = text::parse(source).map_err(|e| format!("{e:?}"))?;
    wf::module(&module).map_err(|e| format!("{e:?}"))?;
    let roots: Vec<Identity> = module
        .functions
        .iter()
        .map(|f| module.identity(f.instance))
        .collect();
    let bytes = link(&module, &roots, kit, PROFILE)?;
    let p = u64::from(PROFILE.memory_pages) * 65536 - 8;
    let mut calls = 0;
    // (root, word, its steps): `region` takes `word + min(word, 2) + 2 *
    // max(word - 2, 0)`.
    for (root, word, total) in [(0, 0, 4), (1, 1, 2), (1, 3, 7), (1, 4, 10), (2, 0, 6)] {
        for budget in 0..=total + 1 {
            let mut raw = Raw::new(&bytes)?;
            let actual = raw.invoke(root, &[p, word], 0, budget)?;
            let at = format!("root {root} word {word} with {budget} steps");
            if budget < total {
                // Raw reads a cause kind less one.
                assert_eq!(actual, (1, 8 - 1), "{at}");
                assert_eq!(raw.u64_at(p as u32)?, budget, "{at}: marker");
            } else {
                assert_eq!(actual, (0, 1000 + total), "{at}");
            }
            calls += 1;
        }
    }
    println!("{calls} step-budget Wasmtime calls passed");
    Ok(())
}
