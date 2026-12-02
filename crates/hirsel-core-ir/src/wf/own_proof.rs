use super::{Layouts, Pl};
use crate::decode::Debit;
use crate::wf::own;
use crate::{Inst, Module, Terminator};
use std::fmt::Write;

enum Projection {
    Model(String),
    ReturnViewEscape,
}

fn project(act: &own::Act) -> Projection {
    let model = match *act {
        own::Act::Use(a) => format!(".use {}", a.0),
        own::Act::ReadPacket(_) => panic!("the view-copy fixture has no packet reads"),
        own::Act::Drop(a) => format!(".drop {}", a.0),
        own::Act::Write(a) | own::Act::ResultWrite(a) => format!(".write {}", a.0),
        own::Act::Invalidate(a) => format!(".invalidate {}", a.0),
        own::Act::CopyToDest(_) => return Projection::ReturnViewEscape,
        own::Act::Begin(s) => format!(".begin {s}"),
        own::Act::Dead(s) => format!(".dead {s}"),
        own::Act::Flag(f, v) => {
            let value = v.map_or("none", |v| if v { "(some true)" } else { "(some false)" });
            format!(".flag {f} {value}")
        }
        own::Act::Fresh(ri) => format!(".fresh {ri}"),
        own::Act::Lend(k, false) => format!(".lend {k}"),
        own::Act::Lend(_, true) => panic!("the canonical fixture has no native pointer loans"),
        own::Act::Derive(to, from) => format!(".derive {} {}", to.0, from.0),
    };
    Projection::Model(model)
}

fn place(p: &Pl) -> String {
    format!("⟨{}, {:?}, {}⟩", p.root, p.steps, p.cut)
}

fn places(rows: &[Pl]) -> String {
    let rows = rows.iter().map(place).collect::<Vec<_>>();
    format!("[{}]", rows.join(", "))
}

/// Emit the Lean program for the copy-of-view fixture from the production checker.
pub(crate) fn view_fixture(module: &Module) -> String {
    let function = &module.functions[0];
    let body = function.body.as_ref().unwrap();
    let signature = &module.signatures[function.signature.index()];
    let budget = Debit::unlimited();
    let mut layouts = Layouts::new(module, &budget);
    let (own, _) = own::prepare(module, signature, body, &mut layouts, &budget)
        .unwrap()
        .unwrap();
    // This fixture has no joined parameters, borrows, or guarded pairs.
    assert!(own.joins.is_empty() && own.base == own.tracked.len());
    assert_eq!(own.base, own.stale_base);
    assert_eq!(own.stale_base, own.dest_escaped);
    let mut out = String::from(
        "import OwnSoundness.Model\n\nnamespace Hirsel.CoreIR.Own\n\ndef viewCopy : Prog where\n",
    );
    writeln!(
        out,
        "  slots := {}\n  roots := {}\n  views := {:?}",
        own.slots, own.roots, own.views
    )
    .unwrap();
    out.push_str("  joins := []\n  under := fun _ => []\n  names := fun\n");
    for (i, names) in own.n.addrs.iter().enumerate() {
        writeln!(out, "    | {i} => {}", places(names)).unwrap();
    }
    out.push_str("    | _ => []\n  base := fun _ => none\n  sole := fun _ => false\n");
    writeln!(
        out,
        "  tracked := {}\n  cells := [{}]",
        places(&own.tracked),
        own.tracked
            .iter()
            .enumerate()
            .map(|(i, row)| {
                assert_eq!(own.pairs[i], [i]);
                format!(".pair {} none", place(row))
            })
            .collect::<Vec<_>>()
            .join(", ")
    )
    .unwrap();
    out.push_str("  borrows := []\n  reads := []\n  blocks := [\n");
    let mut acts = Vec::new();
    for (block, term) in body.blocks.iter().zip(&body.terminators) {
        out.push_str("    ⟨[\n");
        for inst in block.insts.get(&body.insts).unwrap() {
            own.acts(module, inst, &mut acts);
            let fail = inst.fail(body);
            if acts.is_empty() && fail.is_none() {
                continue;
            }
            let acts = acts
                .iter()
                .filter_map(|act| match project(act) {
                    Projection::Model(model) => Some(model),
                    Projection::ReturnViewEscape => None,
                })
                .collect::<Vec<_>>()
                .join(", ");
            let fail = fail.map_or_else(|| "none".to_owned(), |b| format!("(some {})", b.0));
            let drop = matches!(inst, Inst::Drop { .. });
            writeln!(out, "      ⟨[{acts}], {fail}, {drop}⟩,").unwrap();
        }
        let edges = match *term {
            Terminator::Jump(edge) => vec![edge],
            Terminator::Branch { yes, no, .. } => vec![yes, no],
            Terminator::Return(_) | Terminator::Propagate => vec![],
            _ => panic!("unexpected terminator in the view-copy fixture: {term:?}"),
        };
        let edges = edges
            .iter()
            .map(|edge| {
                let edge = &body.edges[edge.index()];
                assert_eq!(edge.args.len, 0);
                format!("⟨{}, []⟩", edge.target.0)
            })
            .collect::<Vec<_>>()
            .join(", ");
        writeln!(out, "    ], .other [] [{edges}]⟩,").unwrap();
    }
    out.push_str("  ]\n\nend Hirsel.CoreIR.Own\n");
    out
}
