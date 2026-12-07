use super::{ComputeKit, Error, PROFILE, Raw, link};
use hirsel_core_ir::{Identity, text, wf};

/// W9 law: one test covers a run of accesses at constant offsets from one
/// root, and stops exactly where the per-access tests would. Every pair here
/// covers `[p, p + 16)` of a memory of `PROFILE.memory_pages` pages, so by the
/// spec's bounds semantics `p = mem - 16` fits and `p = mem - 15` stops
/// (status 2). A division that fails between the two accesses ends the run:
/// its failure (status 1) comes before the later access's stop.
pub(super) fn check(kit: &ComputeKit) -> Result<(), Box<dyn Error>> {
    let source = "core v1
type t0 = own \"Pair\" { x: u64, y: u64 }
sig g0 = (ptr, u64) -> (u64)
inst n0 = fixture@1/bounds/stored [] []
inst n1 = fixture@1/bounds/read [] []
inst n2 = fixture@1/bounds/divided [] []
fn f0 = n0 g0 {
 addr a0 = v0 : t0
 addr a1 = a0 field 0 : u64
 addr a2 = a0 field 1 : u64
b0(v0: ptr, v1: u64):
 address a0
 address a1
 address a2
 store a2, v1
 store a1, v1
 v2: u64 = read a2
 return v2
}
fn f1 = n1 g0 {
 addr a0 = v0 : t0
 addr a1 = a0 field 0 : u64
 addr a2 = a0 field 1 : u64
b0(v0: ptr, v1: u64):
 address a0
 address a1
 address a2
 v2: u64 = read a1
 v3: u64 = read a2
 return v1
}
fn f2 = n2 g0 {
 addr a0 = v0 : t0
 addr a1 = a0 field 0 : u64
 addr a2 = a0 field 1 : u64
b0(v0: ptr, v1: u64):
 address a0
 address a1
 v2: u64 = read a1
 v3: u64 = div v2, v1
 address a2
 v4: u64 = read a2
 return v1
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
    let mem = u64::from(PROFILE.memory_pages) * 65536;
    let mut calls = 0;
    for (root, name) in ["stored", "read", "divided"].into_iter().enumerate() {
        // (p, word, status): a call that ends returns `word`.
        let mut cases = vec![
            (mem - 16, 7, 0),
            (mem - 15, 7, 2),
            (mem - 8, 7, 2),
            (mem, 7, 2),
            (u64::from(u32::MAX) - 7, 7, 2),
        ];
        if name == "divided" {
            // The first word fits and the second does not.
            cases.push((mem - 12, 0, 1));
            cases.push((mem - 12, 7, 2));
        }
        for (p, word, status) in cases {
            // A stopped instance stays stopped: each case gets its own.
            let mut raw = Raw::new(&bytes)?;
            let (actual, result) = raw.invoke(root, &[p, word], 0, 8)?;
            assert_eq!(actual, status, "{name} at {p:#x} with {word}");
            if status == 0 {
                assert_eq!(result, word, "{name} at {p:#x}");
            }
            calls += 1;
        }
    }
    println!("{calls} bounds-run Wasmtime calls passed");
    Ok(())
}
