use super::*;

#[test]
fn type_flags_follow_arguments_roots_and_local_arenas() {
    let mut t = Types::new();
    let param = t.intern(TyKind::Param(0));
    let generic = t.intern(TyKind::Region(Root::Generic(0)));
    let lexical = t.intern(TyKind::Region(Root::Parameter(0)));
    let anchored = t.intern(TyKind::Anchored(UNIT, generic));
    let concrete = t.intern(TyKind::Anchored(UNIT, lexical));
    let pair = t.intern(TyKind::Tuple(vec![param, HOLE]));
    let nominal = t.intern(TyKind::Adt(DeclId(0), vec![pair]));
    let callable = t.intern(TyKind::Fn(
        vec![(Mode::View, nominal)],
        UNIT,
        Marks::NONE,
        Callable::Scoped,
    ));
    for ty in [param, generic, anchored, pair, nominal, callable] {
        assert!(has_param(&t, ty));
    }
    for ty in [UNIT, lexical, concrete, HOLE] {
        assert!(!has_param(&t, ty));
    }
    for ty in [HOLE, pair, nominal, callable] {
        assert!(has_hole(&t, ty));
    }
    for ty in [UNIT, param, generic, lexical, anchored, concrete] {
        assert!(!has_hole(&t, ty));
    }
    for ty in [generic, lexical, anchored, concrete] {
        assert!(has_region(&t, ty));
    }
    for ty in [UNIT, param, HOLE, pair, nominal, callable] {
        assert!(!has_region(&t, ty));
    }
    let mut a = Local::new(&t);
    let mut b = Local::new(&t);
    let x = a.intern(TyKind::Array(pair, 2));
    let y = b.intern(TyKind::Array(UNIT, 2));
    assert_eq!(x, y);
    assert!(has_param(&a, x) && has_hole(&a, x));
    assert!(!has_param(&b, y) && !has_hole(&b, y));
    let decoded: Types = serde_json::from_value(serde_json::to_value(&t).unwrap()).unwrap();
    for i in 0..t.len() {
        let ty = TyId(i as u32);
        assert_eq!(has_param(&t, ty), has_param(&decoded, ty));
        assert_eq!(has_hole(&t, ty), has_hole(&decoded, ty));
        assert_eq!(has_region(&t, ty), has_region(&decoded, ty));
    }
}

#[test]
fn querying_type_flags_does_not_walk_the_type_graph() {
    struct Counted<'a> {
        types: &'a Types,
        reads: std::cell::Cell<usize>,
    }
    impl TyRead for Counted<'_> {
        fn kind(&self, ty: TyId) -> &TyKind {
            self.reads.set(self.reads.get() + 1);
            self.types.kind(ty)
        }
        fn mk(&mut self, _: TyKind) -> TyId {
            unreachable!()
        }
        fn flags(&self, ty: TyId) -> TypeFlags {
            self.types.flags(ty)
        }
    }
    let mut t = Types::new();
    let mut ty = t.intern(TyKind::Param(0));
    for _ in 0..64 {
        ty = t.intern(TyKind::View(ty));
    }
    let counted = Counted {
        types: &t,
        reads: Default::default(),
    };
    assert!(has_param(&counted, ty));
    assert!(!has_hole(&counted, ty));
    assert!(!has_region(&counted, ty));
    assert_eq!(
        counted.reads.get(),
        0,
        "a predicate re-walked the type graph"
    );
}

#[test]
fn local_type_index_survives_growth_and_compares_full_keys() {
    let base = Types::new();
    let mut local = Local::new(&base);
    let mut ids = vec![];
    for n in 0..256 {
        ids.push(local.intern(TyKind::Tuple(vec![UNIT; n])));
    }
    for (n, &id) in ids.iter().enumerate().rev() {
        assert_eq!(local.intern(TyKind::Tuple(vec![UNIT; n])), id);
        assert!(matches!(local.kind(id), TyKind::Tuple(xs) if xs.len() == n));
    }
    assert_eq!(local.len(), base.len() + 256);
    assert_eq!(local.intern(TyKind::Unit), UNIT);
    assert_eq!(local.len(), base.len() + 256);
    let arguments = vec![UNIT; 1024];
    let address = arguments.as_ptr();
    let id = local.intern(TyKind::Tuple(arguments));
    let TyKind::Tuple(stored) = local.kind(id) else {
        panic!("tuple")
    };
    assert_eq!(stored.as_ptr(), address, "interner cloned its vector key");
}

#[test]
fn published_type_names_are_shared_between_body_arenas() {
    let (index, modules) = crate::tests::program_inputs("type Local { n: u64 }\n");
    let p = crate::Program::declare(&index, &modules);
    let id = p
        .types
        .kinds
        .own_iter()
        .enumerate()
        .find_map(|(i, entry)| matches!(entry.kind, TyKind::Adt(_, _)).then_some(TyId(i as u32)))
        .unwrap();
    let first = Local::with_program(&p);
    let ptr = first.with_layout_name(&p.decls, id, |name| name.as_ptr());
    let second = Local::with_program(&p);
    second.with_layout_name(&p.decls, id, |name| {
        assert!(matches!(name, std::borrow::Cow::Borrowed(_)));
        assert_eq!(name.as_ptr(), ptr);
        assert_eq!(
            name,
            crate::decls::uncached_layout_name(&p.decls, &second, id)
        );
    });
}

#[test]
fn layout_names_reuse_shared_argument_spellings() {
    let (index, modules) = crate::tests::program_inputs("type Local { n: u64 }\n");
    let p = crate::Program::declare(&index, &modules);
    let mut local = Local::with_decls(&p.types, &p.decls);
    let pair = local.intern(TyKind::Tuple(vec![
        scalar(Scalar::U32),
        scalar(Scalar::Bool),
    ]));
    let array = local.intern(TyKind::Array(pair, 4));
    assert_eq!(local.layout_name(&p.decls, array), "Inline[(u32, bool), 4]");
    local.with_layout_name(&p.decls, pair, |name| {
        assert!(matches!(name, std::borrow::Cow::Borrowed(_)));
        assert_eq!(name, "(u32, bool)");
    });
    let viewed = local.intern(TyKind::View(pair));
    assert_eq!(local.layout_name(&p.decls, viewed), "View[(u32, bool)]");
}

#[test]
fn layout_names_are_local_to_the_arena_and_declarations() {
    let (index, modules) = crate::tests::program_inputs("type Local { n: u64 }\n");
    let p = crate::Program::declare(&index, &modules);
    let d = p
        .decls
        .iter()
        .position(|d| d.path.0.name == "Local")
        .unwrap();
    let mut renamed = p.decls.clone();
    renamed[d].path.item_mut().name = "Other".into();
    let mut first = Local::with_decls(&p.types, &p.decls);
    let nominal = first.intern(TyKind::Adt(DeclId(d as u32), vec![]));
    let expected = p.decls[d].path.to_string();
    assert_eq!(first.layout_name(&p.decls, nominal), expected);
    first.with_layout_name(&p.decls, nominal, |name| {
        assert!(matches!(name, std::borrow::Cow::Borrowed(_)));
        assert_eq!(name, expected);
    });
    first.with_layout_name(&renamed, nominal, |name| {
        assert!(matches!(name, std::borrow::Cow::Owned(_)));
        assert_eq!(name, renamed[d].path.to_string());
    });
    assert_eq!(first.layout_name(&p.decls, nominal), expected);
    assert_eq!(
        first.layout_name(&renamed, nominal),
        renamed[d].path.to_string()
    );
    assert_eq!(first.layout_name(&p.decls, nominal), expected);
    let a = first.intern(TyKind::Array(nominal, 2));
    let mut second = Local::with_decls(&p.types, &p.decls);
    assert_eq!(
        second.intern(TyKind::Adt(DeclId(d as u32), vec![])),
        nominal
    );
    let b = second.intern(TyKind::Array(nominal, 3));
    assert_eq!(a, b);
    assert_eq!(
        first.layout_name(&p.decls, a),
        format!("Inline[{expected}, 2]")
    );
    assert_eq!(
        second.layout_name(&p.decls, b),
        format!("Inline[{expected}, 3]")
    );
    let anchor = first.intern(TyKind::Region(Root::Local(4)));
    let anchored = first.intern(TyKind::Anchored(a, anchor));
    assert_eq!(
        first.layout_name(&p.decls, anchored),
        first.layout_name(&p.decls, a)
    );
    let view = first.intern(TyKind::View(anchored));
    assert_eq!(
        first.layout_name(&p.decls, view),
        format!("View[Inline[{expected}, 2]]")
    );
}

#[test]
fn overlay_ids_do_not_grow_suffixes_or_escape_local_arenas() {
    let mut base = Types::new();
    let tuple = TyKind::Tuple(vec![scalar(Scalar::U64)]);
    let id = base.intern(tuple.clone());
    let base = std::sync::Arc::new(base);
    let mut program = Types::overlay(base.clone());
    let start = program.len();
    for _ in 0..3 {
        assert_eq!(program.intern(tuple.clone()), id);
        assert_eq!(program.len(), start);
        assert_eq!(program.kind(id), &tuple);
    }
    let pair = TyKind::Tuple(vec![id, id]);
    let pair_id = program.intern(pair.clone());
    assert_eq!(pair_id, TyId(start as u32));
    assert_eq!(program.intern(pair), pair_id);
    assert_eq!(program.len(), start + 1);
    let mut first = Local::new(&program);
    for _ in 0..3 {
        assert_eq!(first.intern(tuple.clone()), id);
        assert_eq!(first.len(), program.len());
    }
    let two = TyKind::Array(pair_id, 2);
    let first_id = first.intern(two.clone());
    assert_eq!(first_id, TyId(program.len() as u32));
    assert_eq!(first.intern(two.clone()), first_id);
    assert_eq!(first.len(), program.len() + 1);
    let mut second = Local::new(&program);
    assert_eq!(second.intern(tuple), id);
    let three = TyKind::Array(pair_id, 3);
    let second_id = second.intern(three.clone());
    assert_eq!(first_id, second_id);
    assert_eq!(first.kind(first_id), &two);
    assert_eq!(second.kind(second_id), &three);
    assert_eq!(program.find_interned(&two, None), None);
    assert_eq!(base.len(), start);
    let wire = serde_json::to_value(&program).unwrap();
    assert_eq!(
        wire.as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        ["base", "kinds", "published_decls"]
    );
    let decoded: Types = serde_json::from_value(wire).unwrap();
    assert_eq!(decoded.len(), program.len());
    for i in 0..program.len() {
        assert_eq!(decoded.kind(TyId(i as u32)), program.kind(TyId(i as u32)));
    }
    let mut nested = Types::overlay(std::sync::Arc::new(decoded));
    let before = nested.len();
    let added = nested.intern(TyKind::Array(pair_id, 7));
    assert_eq!(added, TyId(before as u32));
    assert_eq!(nested.len(), before + 1);
    assert_eq!(nested.kind(pair_id), program.kind(pair_id));
    assert_eq!(nested.kind(added), &TyKind::Array(pair_id, 7));
}
