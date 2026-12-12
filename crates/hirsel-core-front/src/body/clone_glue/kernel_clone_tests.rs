use super::*;
use hirsel_core_layout::{Carried, Field, FuncRef, Repr, Shape, TypeRef};

#[test]
fn every_clone_walk_gaps_on_kernel_storage_and_finalizers() {
    let field = |name: &str, ty| Field {
        name: name.into(),
        ty,
    };
    let row = |name: &str, fields, finalizer| {
        hirsel_core_layout::Row::new(Shape {
            presentation: Default::default(),
            name: name.into(),
            repr: Repr::Own,
            carried: Carried::Address,
            body: ShapeBody::Record(fields),
            finalizer,
            clone: None,
            codec: None,
            key_codec: None,
            grant: 0,
            send: false,
            held: None,
        })
    };
    let mut base = Module::default();
    base.types = vec![
        row(
            "Plain",
            vec![field("x", FieldTy::Scalar(Scalar::U64))],
            None,
        ),
        row(
            "core@1/list/Slots[u64]",
            vec![field(
                "raw",
                FieldTy::Seq(Box::new(FieldTy::Scalar(Scalar::U64))),
            )],
            None,
        ),
        row(
            "RecursiveWrapper",
            vec![
                field("self", FieldTy::Box(TypeRef(2))),
                field(
                    "values",
                    FieldTy::Seq(Box::new(FieldTy::Inline(TypeRef(1)))),
                ),
            ],
            None,
        ),
        row(
            "core@1/test/Guard",
            vec![field("x", FieldTy::Scalar(Scalar::U64))],
            Some(FuncRef(0)),
        ),
        row(
            "OrdinaryList",
            vec![field(
                "raw",
                FieldTy::Seq(Box::new(FieldTy::Inline(TypeRef(0)))),
            )],
            None,
        ),
    ];
    for ty in [1, 2, 3] {
        let error = super::super::key_glue::ensure(&mut base.clone(), TypeId(ty), KeyOp::Clone)
            .unwrap_err();
        assert_eq!(
            error,
            "core-declared clone bodies for slot storage and core finalizers are not built"
        );
    }
    super::super::key_glue::ensure(&mut base, TypeId(4), KeyOp::Clone).unwrap();
}

/// A clone that fails after copying a carrier of holder words drops each
/// copied element by taking its holder word (OWN §2.1): the `free` or
/// `release` gives up the block's owner. Taken through a pointer to the
/// element, the word is a bare pointer that owns nothing (`ForgedOwner`).
#[test]
fn clone_cleanup_takes_each_holder_element_as_its_owner() {
    let row = |name: &str, fields: Vec<(&str, FieldTy)>| {
        hirsel_core_layout::Row::new(Shape {
            presentation: Default::default(),
            name: name.into(),
            repr: Repr::Own,
            carried: Carried::Address,
            body: ShapeBody::Record(
                fields
                    .into_iter()
                    .map(|(name, ty)| Field {
                        name: name.into(),
                        ty,
                    })
                    .collect(),
            ),
            finalizer: None,
            clone: None,
            codec: None,
            key_codec: None,
            grant: 0,
            send: false,
            held: None,
        })
    };
    let item = TypeRef(0);
    for holder in [
        FieldTy::Box(item),
        FieldTy::Rc(item),
        FieldTy::Arc(item),
        FieldTy::Shared(item),
    ] {
        let mut m = Module::default();
        m.types = vec![
            row("Item", vec![("x", FieldTy::Scalar(Scalar::U64))]),
            // The second carrier's allocation may fail after the first is copied.
            row(
                "Held",
                vec![
                    ("held", FieldTy::Seq(Box::new(holder.clone()))),
                    ("more", FieldTy::Seq(Box::new(FieldTy::Scalar(Scalar::U64)))),
                ],
            ),
        ];
        super::super::key_glue::ensure(&mut m, TypeId(1), KeyOp::Clone).unwrap();
        hirsel_core_ir::wf::module(&m)
            .unwrap_or_else(|e| panic!("{holder:?}: {e}\n{}", hirsel_core_ir::text::print(&m)));
    }
}

/// Regression (durable@f21a7a4 `auth/oauth-server-law.hirsel` `oa_json`):
/// cloning a `View[String]` borrowed from a region allocates an owned `String`
/// independent of that region, so `core.$clone[String]` must not carry
/// `KeptFrom::RegionOf(0)` and returning the cloned string past `region` close
/// must pass `wf::module`. Region-bearing types (compact/locator/region-ref)
/// must still retain `KeptFrom::RegionOf(0)`.
#[test]
fn clone_out_of_region_view_escapes_region_close() {
    let source = r#"
        fn extract(body: String, ptr: String) -> Option[String] {
            region r {
                let Ok(doc) = std.json.parse(r, body) else {
                    return None
                }
                let Some(node) = std.json.pointer(doc, ptr) else {
                    return None
                }
                match std.json.as_text(node) {
                    Some(text) => Some(clone(text)),
                    None => None,
                }
            }
        }
    "#;
    let (index, modules) = crate::tests::inputs_with_std(source, "main");
    let p = Program::declare(&index, &modules);
    assert!(p.refusals.is_empty(), "{:?}", p.refusals);
    let f = p
        .fns
        .iter()
        .position(|f| f.path.package_is("app", "1") && f.path.0.name == "extract")
        .unwrap();
    let mut emitter = Emitter::new();
    let check = p.check_lower(f, &mut emitter);
    assert!(
        check.refusals.is_empty() && check.gaps.is_empty(),
        "{check:?}"
    );
    hirsel_core_ir::wf::module(&emitter.module).unwrap_or_else(|e| {
        panic!(
            "extract failed wf: {e}\n{}",
            hirsel_core_ir::text::print(&emitter.module)
        )
    });

    // Class-wide anchor invariant on `core.$clone[T]`:
    // owned types with no region parts omit `RegionOf(0)`, while region-bearing
    // types (region repr, compact/locator, or list of locators) keep `RegionOf(0)`.
    let row = |name: &str, repr: Repr, fields: Vec<(&str, FieldTy)>| {
        hirsel_core_layout::Row::new(Shape {
            presentation: Default::default(),
            name: name.into(),
            repr,
            carried: Carried::Address,
            body: ShapeBody::Record(
                fields
                    .into_iter()
                    .map(|(name, ty)| Field {
                        name: name.into(),
                        ty,
                    })
                    .collect(),
            ),
            finalizer: None,
            clone: None,
            codec: None,
            key_codec: None,
            grant: 0,
            send: false,
            held: None,
        })
    };
    let mut m = Module::default();
    m.types = vec![
        // 0: owned String-like row (no region parts)
        row(
            "OwnedBytes",
            Repr::Own,
            vec![("raw", FieldTy::Seq(Box::new(FieldTy::Scalar(Scalar::U8))))],
        ),
        // 1: compact row
        row(
            "CompactLeaf",
            Repr::Compact(hirsel_core_layout::Width::U32),
            vec![("text", FieldTy::Text)],
        ),
        // 2: owned wrapper holding a compact locator
        row(
            "ListOfCompact",
            Repr::Own,
            vec![(
                "items",
                FieldTy::Seq(Box::new(FieldTy::Locator(Box::new(FieldTy::Inline(
                    TypeRef(1),
                ))))),
            )],
        ),
        // 3: region row
        row(
            "RegionVal",
            Repr::Region,
            vec![("x", FieldTy::Scalar(Scalar::U64))],
        ),
        // 4: owned wrapper holding a RegionRef
        row(
            "WithRegionRef",
            Repr::Own,
            vec![("r", FieldTy::RegionRef(TypeRef(3)))],
        ),
    ];
    let has_region_anchor = |m: &mut Module, id: TypeId| {
        let f = super::super::key_glue::glue_row(m, id, KeyOp::Clone);
        let sig = &m.signatures[m.functions[f.index()].signature.index()];
        sig.anchors.iter().any(|k| {
            k.into == hirsel_core_ir::Held::Param(1)
                && k.from == hirsel_core_ir::KeptFrom::RegionOf(0)
        })
    };
    assert!(
        !has_region_anchor(&mut m, TypeId(0)),
        "owned type without region parts must not carry RegionOf(0)"
    );
    for id in [2u32, 3, 4] {
        assert!(
            has_region_anchor(&mut m, TypeId(id)),
            "region-bearing type t{id} must keep RegionOf(0)"
        );
    }
}

/// Both the success and refusal continuations carry the source and destination.
/// Lending even a pending box to the destination aliases those cursors.
#[test]
fn recursive_clone_frames_keep_box_owners_apart() {
    for node in [
        "| Nil { } | Link { value: u64, next: box t0 }",
        "| Leaf { } | Fork { left: box t0, right: box t0 }",
        "| Leaf { } | Branch { children: seq box t0 }",
        "| Leaf { } | Pair { children: array 2 box t0 }",
    ] {
        let mut m =
            hirsel_core_ir::text::parse(&format!("core v1\ntype t0 = own \"Tree\" {node}\n"))
                .unwrap();
        super::super::key_glue::ensure(&mut m, TypeId(0), KeyOp::Clone).unwrap();
        hirsel_core_ir::wf::module(&m)
            .unwrap_or_else(|e| panic!("{node}: {e}\n{}", hirsel_core_ir::text::print(&m)));
    }
}
