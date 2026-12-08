use super::*;

fn forward(i: usize, callee: usize, ground: bool) -> String {
    let continuation = 1 + usize::from(ground);
    let edge = if ground {
        "  branch v2, b1, b2\nb1:\n  copy a0, a1, v3\n  return"
    } else {
        "  jump b1"
    };
    format!(
        "fn f{i} = n{i} g0 {{
  slot s0 = t0
  addr a0 = v0 : t0
  addr a1 = v1 : t0
  addr a2 = s0 : t0
  addr a3 = v4 : t0
b0(v0: ptr(place t0), v1: ptr(place t0), v2: bool):
  address a0
  address a1
  v3: u64 = held_size t0
{edge}
b{continuation}:
  live s0
  address a2
  step
  call f{callee} g0 (&a2, &a1, v2)
  v4: ptr(place t0) = pointer a2
  address a3
  copy a0, a3, v3
  dead s0
  return
}}
"
    )
}

fn witness() -> Module {
    let mut source = String::from(
        r#"core v1
item i0 = p@0/m/witness
type t0 = own "p@0/m/Row" { first: u64, rest: array 31 u64 }
sig g0 = (&view t0, bool) -> () dest view t0 in (0)
sig g1 = (&view t0, &view t0) -> () dest view t0 in (0)
sig g2 = (&take t0) -> () dest t0
sig g3 = (&view t0) -> () dest t0
"#,
    );
    for i in 0..10 {
        source.push_str(&format!("inst n{i} = p@0/m/w{i} [] []\n"));
    }
    source.push_str(&forward(0, 1, false));
    source.push_str(&forward(1, 0, true));
    source.push_str(&forward(2, 3, false));
    source.push_str(&forward(3, 2, false));
    source.push_str(&forward(4, 2, true));
    source.push_str(
        r#"fn f5 = n5 g1 {
  addr a0 = v0 : t0
  addr a1 = v2 : t0
b0(v0: ptr(place t0), v1: ptr(place t0), v2: ptr(place t0)):
  address a0
  address a1
  v3: u64 = held_size t0
  copy a0, a1, v3
  return
}
fn f6 = n6 g0 extern
"#,
    );
    source.push_str(&forward(7, 6, false));
    source.push_str(
        r#"fn f8 = n8 g2 {
  addr a0 = v0 : t0
  addr a1 = v1 : t0
b0(v0: ptr(place t0), v1: ptr(place t0)):
  address a0
  address a1
  v2: u64 = held_size t0
  copy a0, a1, v2
  return
}
fn f9 = n9 g3 {
  slot s0 = t0
  slot s1 = t0
  addr a0 = v0 : t0
  addr a1 = v1 : t0
  addr a2 = s0 : t0
  addr a3 = s1 : t0
b0(v0: ptr(place t0), v1: ptr(place t0)):
  address a0
  address a1
  live s0
  live s1
  address a2
  address a3
  v2: u64 = held_size t0
  copy a2, a1, v2
  call f8 g2 (&a3, &a2)
  copy a0, a3, v2
  dead s1
  dead s0
  return
}
"#,
    );
    let mut module = crate::text::parse(&source).unwrap();
    for function in &mut module.functions {
        if let Some(body) = &mut function.body {
            for (i, slot) in body.inst_anchors.iter_mut().enumerate() {
                *slot = Some(Anchor {
                    item: ItemId(0),
                    start: i as u32,
                    end: i as u32 + 1,
                });
            }
            body.debug.statements.push(body.inst_anchors[0].unwrap());
        }
    }
    module
}

/// A forwarding caller gets its origin from the rewritten call. An empty
/// recursive component subsequently invalidates even a caller with a direct
/// anchored return on another path.
#[test]
fn view_trials_preserve_recursive_returns_and_taken_twins() {
    let original = witness();
    let recipes = hirsel_core_layout::compute(&original.types).unwrap();
    let mut imports = ViewImports::new();
    imports
        .views
        .insert(FuncId(6), vec![(0, PlaceTy::Declared(TypeId(0)), true)]);
    let mut after = original;
    let original_symbols = after.link_symbols();
    let mut symbols = original_symbols.clone();
    specialize_unit(&mut after, &recipes, &imports, Some(&mut symbols));
    assert_eq!(&symbols[..original_symbols.len()], &original_symbols);
    let summaries = infer(&after, &imports, None);
    assert_eq!(
        summaries[0],
        Some(vec![(0, PlaceTy::Declared(TypeId(0)), false)])
    );
    assert_eq!(
        summaries[7],
        Some(vec![(0, PlaceTy::Declared(TypeId(0)), true)])
    );
    for i in [2, 3, 4, 5] {
        let signature = &after.signatures[after.functions[i].signature.index()];
        assert_eq!(
            signature.dest,
            Some(TypeId(0)),
            "f{i} keeps its destination"
        );
    }
    let twin = FuncId(10);
    assert!(matches!(
        after.signatures[after.functions[twin.index()].signature.index()]
            .params
            .as_slice(),
        [Param::Address {
            loan: Loan::View,
            ..
        }]
    ));
    let caller = after.functions[9].body.as_ref().unwrap();
    assert!(
        caller
            .calls
            .iter()
            .any(|call| call.callee == Callee::Direct(twin))
    );
}
