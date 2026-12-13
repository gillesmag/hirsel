use hirsel_core_ir::*;
use hirsel_core_program_tests::SourceProgram;
use std::collections::BTreeMap;

#[path = "spans.rs"]
mod spans;

fn body(m: &Module, id: FuncId) -> &Body {
    m.functions[id.index()].body.as_ref().unwrap()
}

fn calls(m: &Module, id: FuncId) -> Vec<FuncId> {
    let b = body(m, id);
    b.insts
        .iter()
        .filter_map(|inst| {
            if let Inst::Call { call } = *inst
                && let Callee::Direct(f) = b.calls[call.index()].callee
            {
                return Some(f);
            }
            None
        })
        .collect()
}

fn count(
    m: &Module,
    row: residue::Check<'_>,
    totals: &mut BTreeMap<String, [usize; 2]>,
) -> Result<(), ()> {
    assert_eq!(row.reason.is_none(), row.proven);
    let name = &m.instances[m.functions[row.function.index()].instance.index()]
        .definition
        .0
        .name;
    if matches!(row.kind, "guard" | "arithmetic") {
        let group = match name.as_str() {
            "word" | "header" | "single" => name.as_str(),
            "guarded" | "four" => "guarded",
            "via_private" | "private_read" => "private",
            "via_public" | "public_read" => "public",
            _ => return Ok(()),
        };
        totals.entry(group.to_owned()).or_default()[usize::from(row.proven)] += 1;
        if name == "public_read" {
            assert_eq!(row.reason, Some("external entry has no caller bound"));
        }
    }
    Ok(())
}

#[test]
fn helper_proofs_matched() {
    use extent::{ViewContracts, share_slots, specialize_view_unit};
    let (program, names) = SourceProgram::lower(spans::SOURCE, None);
    let contracts = ViewContracts::resolve((*program).clone()).unwrap();
    let mut dev = BTreeMap::new();
    for mut unit in program.modules.clone() {
        let imports = contracts.imports(&unit, &unit.link_symbols());
        let recipes = hirsel_core_layout::compute(&unit.types).unwrap();
        specialize_view_unit(&mut unit, &recipes, &imports, None);
        for b in unit.functions.iter_mut().filter_map(|f| f.body.as_mut()) {
            share_slots(b, &unit.signatures);
        }
        let all: Vec<_> = (0..unit.functions.len() as u32).map(FuncId).collect();
        // Separate units are open even if the fixture happens to be self contained.
        residue::report(&unit, &all, |row| count(&unit, row, &mut dev)).unwrap();
        let size = unit.functions.len();
        residue::specialize_unit(&mut unit, &imports);
        assert!(unit.code_variants.is_empty());
        assert_eq!(size, unit.functions.len());
    }
    let mut expected = BTreeMap::from([
        ("word".into(), [1, 2]),
        ("header".into(), [3, 10]),
        ("guarded".into(), [5, 10]),
        ("single".into(), [1, 2]),
        ("private".into(), [2, 1]),
        ("public".into(), [2, 1]),
    ]);
    assert_eq!(dev, expected);
    let mut release = BTreeMap::new();
    let planned =
        residue::specialize_with_report(&program, &[names["probe"], names["public_read"]], |row| {
            count(&program, row, &mut release)
        })
        .unwrap();
    expected.insert("private".into(), [1, 2]);
    assert_eq!(release, expected);
    wf::specialized_module(&planned).unwrap();
    for (name, checked) in [("private_read", false), ("public_read", true)] {
        assert_eq!(
            body(&planned, names[name])
                .insts
                .iter()
                .any(|i| matches!(i, Inst::Compare { .. })),
            checked
        );
    }
}

#[test]
fn helper_proofs_variants_and_replay() {
    let (program, names) = SourceProgram::lower(spans::SOURCE, None);
    let roots = [names["probe"], names["public_read"]];
    let mut mixed = None;
    let planned = residue::specialize_with_report(&program, &roots, |row| {
        if row.function == names["mixed_read"] && row.kind == "guard" {
            mixed = row.reason;
        }
        Ok::<_, ()>(())
    })
    .unwrap();
    assert_eq!(mixed, Some("mixed callers retain the checked entry"));
    let mut replay = (*program).clone();
    residue::specialize(&mut replay, Some(&roots));
    assert_eq!(planned, replay);
    assert_eq!(planned.code_variants.len(), 2);
    for (caller, helper) in [("mixed_direct", "mixed_read"), ("increment", "next")] {
        let original = names[helper];
        let ids = calls(&planned, names[caller]);
        assert_eq!(ids.len(), 2);
        assert!(ids.contains(&original));
        let fast = *ids.iter().find(|&&id| id != original).unwrap();
        assert_ne!(planned.code_identity(fast), planned.code_identity(original));
        let slow = body(&planned, original);
        let specialized = body(&planned, fast);
        let checked = |b: &Body| {
            b.insts.iter().any(|i| {
                matches!(
                    i,
                    Inst::Compare { .. }
                        | Inst::Binary {
                            op: BinaryOp::Add,
                            ..
                        }
                )
            })
        };
        assert!(checked(slow));
        assert!(!checked(specialized));
        assert_eq!(slow.inst_anchors, specialized.inst_anchors);
        for (i, inst) in slow.insts.iter().enumerate() {
            if matches!(inst, Inst::StackCheck { .. } | Inst::Step { .. }) {
                assert_eq!(specialized.insts[i], *inst);
            }
        }
    }
    // A boolean join and a runtime call both lose the carrier proof.
    assert_eq!(calls(&planned, names["mixed"]), [names["mixed_read"]; 2]);
    assert!(calls(&planned, names["paid_read"]).contains(&names["mixed_read"]));
    assert!(calls(&planned, names["mixed_reset"]).contains(&names["mixed_read"]));
    assert!(
        !body(&planned, names["distance"])
            .insts
            .iter()
            .any(|i| matches!(
                i,
                Inst::Binary {
                    op: BinaryOp::Sub,
                    ..
                }
            ))
    );
}

#[test]
fn helper_proofs_failures_and_charges() {
    use hirsel_core_eval::{Outcome, run_injected};
    let (program, names) = SourceProgram::lower(spans::SOURCE, None);
    let mut planned = (*program).clone();
    residue::specialize(&mut planned, Some(&[names["probe"], names["public_read"]]));
    let mut failures = 0;
    for &(case, p, causes) in spans::CASES.iter().filter(|(case, ..)| *case >= 27) {
        let run = |m| run_injected(m, names["probe"], &[case, p], 1_000_000, None);
        let want = run(&program);
        let got = run(&planned);
        if !causes.is_empty() {
            failures += 1;
            assert_eq!(
                want.outcome,
                Outcome::Failed(causes.split(',').map(String::from).collect())
            );
            if causes.starts_with("Bounds") {
                let site = want.sites[0].unwrap();
                assert_eq!(program.items[site.item.index()].0.name, "mixed_read");
            }
        }
        if case == 30 {
            assert!(!want.trace.is_empty());
        }
        assert_eq!(
            (
                got.outcome,
                got.sites,
                got.trace,
                got.steps,
                got.step_refusal,
                got.used,
                got.admissions,
                got.peak_reserved,
                got.details,
                got.heads
            ),
            (
                want.outcome,
                want.sites,
                want.trace,
                want.steps,
                want.step_refusal,
                want.used,
                want.admissions,
                want.peak_reserved,
                want.details,
                want.heads
            ),
            "{case} {p}"
        );
    }
    assert_eq!(failures, 9);
}

#[test]
fn helper_proofs_keep_checked_entry_on_exhaustion_and_recursion() {
    // All seventeen calls have the same relational proof. Crossing the site
    // limit must leave even the first sixteen alone.
    let values = ["distance(p, limit)"; 17].join(" ^ ");
    let source = format!(
        "fn distance(p: u64, limit: u64) -> u64 {{ limit - p }}
         fn walk(p: u64, limit: u64) -> u64 {{
             if p == limit {{ return p }}
             walk(p + 1, limit)
         }}
         fn entry(p: u64, limit: u64) -> u64 {{
             if p >= limit {{ return p }}
             walk(p, limit) ^ {values}
         }}"
    );
    let (program, names) = SourceProgram::lower(&source, None);
    let mut why = None;
    let planned = residue::specialize_with_report(&program, &[names["entry"]], |row| {
        if row.function == names["distance"] && row.kind == "arithmetic" {
            why = row.reason;
        }
        Ok::<_, ()>(())
    })
    .unwrap();
    assert_eq!(why, Some("helper specialization budget exhausted"));
    assert!(planned.code_variants.is_empty());
    assert_eq!(calls(&planned, names["entry"]).len(), 18);
    for (name, expected) in [("distance", BinaryOp::Sub), ("walk", BinaryOp::Add)] {
        assert!(body(&planned, names[name]).insts.iter().any(|i| matches!(
            i,
            Inst::Binary {
                op,
                ..
            } if *op == expected
        )));
    }
}

#[test]
fn helper_proofs_share_a_verified_entry_across_callers() {
    let source = "
        fn load(b: Bytes, p: u64) -> u64 { int.widen(b[p]) }
        fn pair(b: Bytes, p: u64, q: u64) -> u64 {
            if p >= list.len(b) { return 0 }
            let x = load(b, p)
            if q >= list.len(b) { return x }
            x ^ load(b, q)
        }
        fn first(b: Bytes, p: u64) -> u64 {
            if p + 8 > list.len(b) { return 0 }
            load(b, p)
        }";
    let (program, names) = SourceProgram::lower(source, None);
    let mut planned = (*program).clone();
    residue::specialize(&mut planned, Some(&[names["pair"], names["first"]]));
    wf::specialized_module(&planned).unwrap();
    assert_eq!(planned.functions.len(), program.functions.len());
    let load = names["load"];
    assert_eq!(calls(&planned, names["pair"]), [load, load]);
    assert_eq!(calls(&planned, names["first"]), [load]);
    assert!(
        !body(&planned, load)
            .insts
            .iter()
            .any(|i| matches!(i, Inst::Compare { .. }))
    );
    for name in ["pair", "first"] {
        let caller = body(&planned, names[name]);
        for call in &caller.calls {
            if call.callee == Callee::Direct(load) {
                assert_eq!(call.args.len, 3);
            }
        }
    }
}
