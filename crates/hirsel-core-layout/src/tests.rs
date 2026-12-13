use crate::*;

mod charge_spec;
mod locators;
mod stored_vectors;

fn field(name: &str, ty: FieldTy) -> Field {
    Field {
        name: name.into(),
        ty,
    }
}
fn record(name: &str, repr: Repr, fields: Vec<Field>) -> Row {
    Row::new(Shape {
        presentation: Default::default(),
        name: name.into(),
        repr,
        carried: Carried::Address,
        body: Body::Record(fields),
        finalizer: None,
        clone: None,
        codec: None,
        key_codec: None,
        grant: 0,
        send: false,
        held: None,
    })
}
fn variant(name: &str, repr: Repr, cases: Vec<(&str, Vec<Field>)>) -> Row {
    Row::new(Shape {
        presentation: Default::default(),
        name: name.into(),
        repr,
        carried: Carried::Address,
        body: Body::Variant(
            cases
                .into_iter()
                .map(|(n, fields)| Case {
                    name: n.into(),
                    fields,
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
}
fn fixed(r: &Recipe) -> &Fixed {
    match &r.layout {
        Layout::Fixed(f) => f,
        Layout::Compact(_) => panic!("compact"),
    }
}
fn u(s: Scalar) -> FieldTy {
    FieldTy::Scalar(s)
}
#[test]
fn map_group_masks_match_byte_loop() {
    use map_index::{
        DELETED, EMPTY, GROUP_WIDTH, match_mask, match_swar, vacant_mask, vacant_swar,
    };
    fn oracle(group: &[u8; GROUP_WIDTH], predicate: impl Fn(u8) -> bool) -> u16 {
        let mut mask = 0;
        for (lane, &byte) in group.iter().enumerate() {
            if predicate(byte) {
                mask |= 1 << lane;
            }
        }
        mask
    }

    fn check(group: &[u8; GROUP_WIDTH], tag: u8) {
        let matches = oracle(group, |byte| byte == tag);
        assert_eq!(match_swar(group, tag), matches);
        assert_eq!(match_mask(group, tag), matches);
        let vacancies = oracle(group, |byte| byte & 0x80 != 0);
        assert_eq!(vacant_swar(group), vacancies);
        assert_eq!(vacant_mask(group), vacancies);
    }

    for tag in 0..=u8::MAX {
        check(&[tag; GROUP_WIDTH], tag);
        check(&[EMPTY; GROUP_WIDTH], tag);
        check(&[DELETED; GROUP_WIDTH], tag);
        let bytes = [
            tag,
            tag.wrapping_add(1),
            tag.wrapping_sub(1),
            DELETED,
            EMPTY,
        ];
        let mut group = std::array::from_fn(|i| bytes[i % bytes.len()]);
        check(&group, tag);
        group.reverse();
        check(&group, tag);
        for lane in 0..GROUP_WIDTH {
            for byte in 0..=u8::MAX {
                group[lane] = byte;
                check(&group, tag);
            }
            group[lane] = bytes[(GROUP_WIDTH - 1 - lane) % bytes.len()];
        }
    }
}

#[test]
fn own_record_aligns_natively_and_charges_logically() {
    let r = compute(&[record(
        "R",
        Repr::Own,
        vec![
            field("a", u(Scalar::U8)),
            field("b", u(Scalar::U64)),
            field("c", u(Scalar::U16)),
        ],
    )])
    .unwrap();
    let f = fixed(&r[0]);
    assert_eq!(
        (f.offsets[0].clone(), f.size, f.align),
        (vec![10, 0, 8], 16, 8)
    );
    assert_eq!(r[0].logical_size, Some(11));
    assert_eq!(charge::boxed(11), Some(16));
    assert!(r[0].plain && r[0].drop.is_none());
}

#[test]
fn own_variant_reserves_the_largest_payload_after_its_tag() {
    let r = compute(&[variant(
        "O",
        Repr::Own,
        vec![
            ("None", vec![]),
            ("Some", vec![field("v", u(Scalar::U64))]),
            (
                "Pair",
                vec![field("a", u(Scalar::U8)), field("b", u(Scalar::U32))],
            ),
        ],
    )])
    .unwrap();
    let f = fixed(&r[0]);
    assert_eq!(
        f.tag,
        Some(Tag {
            offset: 0,
            width: 1,
            encoding: Encoding::Direct,
        })
    );
    assert_eq!(f.offsets, vec![vec![], vec![8], vec![12, 8]]);
    assert_eq!((f.size, r[0].logical_size), (16, Some(16)));
}

#[test]
fn by_value_cycles_are_refused_and_collections_break_them() {
    let chain = variant(
        "Chain",
        Repr::Own,
        vec![
            ("End", vec![]),
            (
                "Link",
                vec![
                    field("n", u(Scalar::U64)),
                    field("next", FieldTy::Inline(TypeRef(0))),
                ],
            ),
        ],
    );
    assert_eq!(
        compute(&[chain]),
        Err(LayoutError::Cycle { ty: "Chain".into() })
    );
    let tree = record(
        "Tree",
        Repr::Own,
        vec![
            field("label", FieldTy::Seq(Box::new(u(Scalar::U8)))),
            field("kids", FieldTy::Seq(Box::new(FieldTy::Inline(TypeRef(0))))),
        ],
    );
    let r = compute(&[tree]).unwrap();
    let d = r[0].drop.as_ref().unwrap();
    assert_eq!(
        d.fields[0]
            .iter()
            .map(|f| (f.field, f.offset))
            .collect::<Vec<_>>(),
        vec![(1, 24), (0, 0)]
    );
    assert_eq!(fixed(&r[0]).size, 48);
}

#[test]
fn cleanup_visits_owned_fields_in_reverse_declaration_order() {
    let mut s = record(
        "Pair",
        Repr::Resource,
        vec![
            field("a", FieldTy::Handle(Handle::Task)),
            field("n", u(Scalar::U64)),
            field("b", FieldTy::Seq(Box::new(u(Scalar::U8)))),
        ],
    );
    Row::make_mut(&mut s).finalizer = Some(FuncRef(7));
    let r = compute(&[s]).unwrap();
    let d = r[0].drop.as_ref().unwrap();
    assert_eq!(d.finalizer, Some(FuncRef(7)));
    assert_eq!(
        d.fields[0]
            .iter()
            .map(|f| (f.field, f.offset))
            .collect::<Vec<_>>(),
        vec![(2, 16), (0, 0)]
    );
    assert!(!r[0].plain);
    let string = || FieldTy::Seq(Box::new(u(Scalar::U8)));
    let order = |shapes: &[Row], t: usize| -> Vec<(u32, u64)> {
        let r = compute(shapes).unwrap();
        r[t].drop.as_ref().unwrap().fields[0]
            .iter()
            .map(|f| (f.field, f.offset))
            .collect()
    };
    let pair = record(
        "Pair",
        Repr::Resource,
        vec![
            field("a", FieldTy::Handle(Handle::Task)),
            field("n", u(Scalar::U64)),
            field("b", string()),
        ],
    );
    let outer = record(
        "Outer",
        Repr::Own,
        vec![field("p", FieldTy::Box(TypeRef(0))), field("s", string())],
    );
    assert_eq!(order(&[pair, outer], 1), vec![(1, 0), (0, 24)]);
    let plain2 = || {
        record(
            "Plain2",
            Repr::Own,
            vec![field("z", FieldTy::Rc(TypeRef(1)))],
        )
    };
    let sent = record(
        "Sent",
        Repr::Own,
        vec![field("x", string()), field("y", FieldTy::Box(TypeRef(1)))],
    );
    assert_eq!(order(&[sent, plain2()], 0), vec![(1, 24), (0, 0)]);
    let plain = record(
        "Plain",
        Repr::Own,
        vec![
            field("x", FieldTy::Box(TypeRef(1))),
            field("y", FieldTy::Box(TypeRef(1))),
        ],
    );
    assert_eq!(order(&[plain, plain2()], 0), vec![(0, 0), (1, 8)]);
    let map = FieldTy::Map(
        Box::new(FieldTy::Box(TypeRef(1))),
        Box::new(FieldTy::Box(TypeRef(2))),
    );
    let key = record("Key", Repr::Own, vec![field("n", u(Scalar::U64))]);
    let value = record(
        "Value",
        Repr::Own,
        vec![field("task", FieldTy::Handle(Handle::Task))],
    );
    let table = record(
        "Table",
        Repr::Own,
        vec![
            field("map", map),
            field("scratch", FieldTy::Box(TypeRef(1))),
        ],
    );
    assert_eq!(order(&[table, key, value], 0), vec![(1, 24), (0, 0)]);

    let bare = record("Lock", Repr::Resource, vec![field("n", u(Scalar::U64))]);
    assert!(
        !compute(&[bare]).unwrap()[0].plain,
        "a resource is never copied"
    );
}

fn le(bytes: &[u8], at: u64, n: u64) -> u64 {
    bytes[at as usize..(at + n) as usize]
        .iter()
        .rev()
        .fold(0u64, |acc, b| (acc << 8) | u64::from(*b))
}

#[test]
fn compact_record_walks_variable_fields_by_their_stored_lengths() {
    let entry = record(
        "Entry",
        Repr::Compact(Width::U32),
        vec![
            field("id", u(Scalar::U64)),
            field("name", FieldTy::Text),
            field("tags", FieldTy::SeqSpan(Box::new(FieldTy::Text))),
        ],
    );
    let r = compute(&[entry]).unwrap();
    let Layout::Compact(set) = &r[0].layout else {
        panic!()
    };
    let c = set.declared();
    assert_eq!(c.fields[0][0].pos, Pos::At(0));
    assert_eq!(c.fields[0][1].pos, Pos::At(8));
    assert_eq!(c.fields[0][2].pos, Pos::After { field: 1, plus: 0 });
    assert_eq!(c.fixed_extent, None);
    let mut b = vec![1, 0, 0, 0, 0, 0, 0, 0];
    b.extend([3, 0, 0, 0, b'a', b'b', b'c']);
    b.extend([2, 0, 0, 0, 11, 0, 0, 0]);
    b.extend([2, 0, 0, 0, b'a', b'b']);
    b.extend([1, 0, 0, 0, b'c']);
    let rw = |at| le(&b, at, 4);
    let rt = |at, n| le(&b, at, n);
    assert_eq!(compact_extent(&r, TypeRef(0), Width::U32, 0, &rw, &rt), 34);
    assert_eq!(
        compact_starts(&r, c, &c.fields[0], 0, &rw, &rt),
        vec![0, 8, 15]
    );
}

#[test]
fn plain_elements_are_packed_and_only_packed_types_are_elements() {
    let pt = record(
        "Pt",
        Repr::Own,
        vec![field("x", u(Scalar::U16)), field("y", u(Scalar::U8))],
    );
    let pt_ = |c: fn(Box<FieldTy>) -> FieldTy| c(Box::new(FieldTy::Inline(TypeRef(0))));
    let s = record(
        "S",
        Repr::Compact(Width::U32),
        vec![
            field("xs", pt_(FieldTy::FixedSpan)),
            field("ys", pt_(FieldTy::SeqSpan)),
        ],
    );
    let r = compute(&[pt.clone(), s]).unwrap();
    let Layout::Compact(set) = &r[1].layout else {
        panic!()
    };
    let c = set.declared();
    let mut b = vec![2, 0, 0, 0, 1, 0, 9, 2, 0, 8];
    b.extend([1, 0, 0, 0, 3, 0, 0, 0, 7, 0, 6]);
    let rw = |at| le(&b, at, 4);
    let rt = |at, n| le(&b, at, n);
    assert_eq!(compact_extent(&r, TypeRef(1), Width::U32, 0, &rw, &rt), 21);
    assert_eq!(
        compact_starts(&r, c, &c.fields[0], 0, &rw, &rt),
        vec![0, 10]
    );
    let refused = |elem: FieldTy, extra: Row| {
        let s = record("S", Repr::Compact(Width::U32), vec![field("xs", elem)]);
        assert!(matches!(
            compute(&[extra, s]),
            Err(LayoutError::Field { .. })
        ));
    };
    refused(
        pt_(FieldTy::SeqSpan).clone(),
        record("E", Repr::Own, vec![]),
    );
    refused(
        FieldTy::SeqSpan(Box::new(FieldTy::Link(TypeRef(1)))),
        pt.clone(),
    );
    refused(FieldTy::Inline(TypeRef(0)), pt.clone());
    refused(
        FieldTy::Inline(TypeRef(0)),
        record("u64", Repr::Own, vec![field("0", u(Scalar::U64))]),
    );
}

#[test]
fn compact_variant_occupies_its_active_case_only() {
    let e = variant(
        "E",
        Repr::Compact(Width::U32),
        vec![
            ("Num", vec![field("n", u(Scalar::I64))]),
            ("Neg", vec![field("x", FieldTy::Link(TypeRef(0)))]),
        ],
    );
    let r = compute(&[e]).unwrap();
    for (bytes, extent) in [
        (&[1u8, 9, 0, 0, 0][..], 5),
        (
            &[0u8, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff][..],
            9,
        ),
    ] {
        let rw = |at| le(bytes, at, 4);
        let rt = |at, n| le(bytes, at, n);
        assert_eq!(
            compact_extent(&r, TypeRef(0), Width::U32, 0, &rw, &rt),
            extent
        );
    }
}

#[test]
fn inline_compact_values_use_the_holders_width() {
    let name = record(
        "Name",
        Repr::Compact(Width::U16),
        vec![field("t", FieldTy::Text)],
    );
    let row = record(
        "Row",
        Repr::Compact(Width::U32),
        vec![
            field("n", FieldTy::Inline(TypeRef(0))),
            field("k", u(Scalar::U8)),
        ],
    );
    let r = compute(&[name, row]).unwrap();
    let b = [2u8, 0, 0, 0, b'h', b'i', 7];
    let rw = |at| le(&b, at, 4);
    let rt = |at, n| le(&b, at, n);
    assert_eq!(compact_extent(&r, TypeRef(1), Width::U32, 0, &rw, &rt), 7);
}

#[test]
fn representation_refusals() {
    let bad_compact = record(
        "B",
        Repr::Compact(Width::U32),
        vec![field("o", FieldTy::Seq(Box::new(u(Scalar::U8))))],
    );
    assert!(matches!(
        compute(&[bad_compact]),
        Err(LayoutError::Field { .. })
    ));
    let bad_stable = record("S", Repr::Region, vec![field("c", FieldTy::Rc(TypeRef(0)))]);
    assert!(matches!(
        compute(&[bad_stable]),
        Err(LayoutError::Field { .. })
    ));
    let blob = record(
        "C",
        Repr::Compact(Width::U16),
        vec![field("n", u(Scalar::U8))],
    );
    let holder = record(
        "H",
        Repr::Own,
        vec![field("c", FieldTy::Inline(TypeRef(0)))],
    );
    assert!(matches!(
        compute(&[blob, holder]),
        Err(LayoutError::Field { .. })
    ));
    let empty = record("E", Repr::Compact(Width::U16), vec![]);
    assert!(matches!(compute(&[empty]), Err(LayoutError::Empty { .. })));
    let pair = record("P", Repr::Own, vec![field("a", u(Scalar::U64))]);
    let ok = record(
        "S",
        Repr::Region,
        vec![field("p", FieldTy::Inline(TypeRef(0)))],
    );
    assert!(compute(&[pair.clone(), ok]).is_ok());
    let s = record(
        "Q",
        Repr::Own,
        vec![field("s", FieldTy::Seq(Box::new(u(Scalar::U8))))],
    );
    let bad = record(
        "S",
        Repr::Region,
        vec![field("q", FieldTy::Inline(TypeRef(0)))],
    );
    assert!(matches!(compute(&[s, bad]), Err(LayoutError::Field { .. })));
}

#[test]
fn channel_charge_uses_held_recipe_sizes() {
    let shapes = [
        record(
            "Record",
            Repr::Own,
            vec![field("small", u(Scalar::U8)), field("wide", u(Scalar::U64))],
        ),
        variant(
            "Slotted",
            Repr::Own,
            vec![
                ("Empty", vec![]),
                ("Full", vec![field("bit", u(Scalar::Bool))]),
            ],
        ),
        record(
            "std@1/time/Timestamp",
            Repr::Own,
            vec![
                field("secs", u(Scalar::I64)),
                field("nanos", u(Scalar::U32)),
            ],
        ),
    ];
    let recipes = compute(&shapes).unwrap();
    let tag = fixed(&recipes[1]).tag.as_ref().unwrap();
    assert!(matches!(tag.encoding, Encoding::Niche { .. }));
    for (i, shape) in shapes.iter().enumerate() {
        let item = charge::held(shape.repr, &recipes[i]).unwrap();
        let (_, _, in_slot) = field_size(&shapes, &recipes, &FieldTy::Inline(TypeRef(i as u32)));
        let before = charge::channel(2, in_slot).unwrap();
        let after = charge::channel(3, in_slot).unwrap();
        assert_eq!(after - before, item, "{}", shape.name);
    }
}

#[test]
fn a_resource_is_a_cleaned_block_its_holder_points_to() {
    let r = compute(&[
        record("Temp", Repr::Resource, vec![field("id", u(Scalar::U64))]),
        record(
            "H",
            Repr::Own,
            vec![
                field("a", u(Scalar::U8)),
                field("t", FieldTy::Inline(TypeRef(0))),
            ],
        ),
    ])
    .unwrap();
    assert!(r[0].drop.is_some(), "a bare resource still needs cleanup");
    assert_eq!((fixed(&r[1]).offsets[0][1], fixed(&r[1]).size), (0, 16));
    let fields = &r[1]
        .drop
        .as_ref()
        .expect("the holder cleans its resource")
        .fields[0];
    assert_eq!(fields.iter().map(|f| f.field).collect::<Vec<_>>(), [1]);
}

#[test]
fn inline_arrays_hold_n_elements_without_a_block() {
    let arr = |e, n| FieldTy::Array(Box::new(e), n);
    let r = compute(&[record(
        "A",
        Repr::Own,
        vec![
            field("a", u(Scalar::U8)),
            field("xs", arr(u(Scalar::U32), 3)),
            field("b", u(Scalar::U16)),
        ],
    )])
    .unwrap();
    assert_eq!(fixed(&r[0]).offsets[0], [14, 0, 12]);
    assert_eq!((fixed(&r[0]).size, r[0].logical_size), (16, Some(15)));
    assert!(r[0].plain);
    let owner = record(
        "O",
        Repr::Own,
        vec![field("s", FieldTy::Seq(Box::new(u(Scalar::U8))))],
    );
    let holds = record(
        "H",
        Repr::Own,
        vec![field("os", arr(FieldTy::Inline(TypeRef(0)), 2))],
    );
    let r = compute(&[owner.clone(), holds]).unwrap();
    assert_eq!(r[1].logical_size, Some(48));
    assert!(r[1].drop.is_some(), "an array of owners is cleaned");
    let temp = record("T", Repr::Resource, vec![field("id", u(Scalar::U64))]);
    let bad = record(
        "H",
        Repr::Own,
        vec![field("ts", arr(FieldTy::Inline(TypeRef(0)), 2))],
    );
    assert!(matches!(
        compute(&[temp, bad]),
        Err(LayoutError::Field { .. })
    ));
    let bad = record(
        "C",
        Repr::Compact(Width::U32),
        vec![field("xs", arr(u(Scalar::U8), 2))],
    );
    assert!(matches!(compute(&[bad]), Err(LayoutError::Field { .. })));
}

#[test]
fn map_entries_share_the_own_tuple_layout() {
    let s = || FieldTy::Seq(Box::new(u(Scalar::U8)));
    let e = |k, v| map_entry(&[], &[], &k, &v);
    let want = |stride, meta, key, value| MapEntry {
        stride,
        align: 8,
        meta,
        key,
        value,
    };
    assert_eq!(e(u(Scalar::U8), u(Scalar::U64)), want(24, 0, 16, 8));
    assert_eq!(e(s(), u(Scalar::U16)), want(40, 24, 0, 32));
    assert_eq!(e(u(Scalar::U16), u(Scalar::U8)), want(16, 0, 8, 10));
}

#[test]
fn recursive_sequences_end_layout_dependencies() {
    for indexed in [false, true] {
        let elements = Box::new(FieldTy::Inline(TypeRef(0)));
        let sequence = if indexed {
            FieldTy::IndexedSpan(elements)
        } else {
            FieldTy::SeqSpan(elements)
        };
        let recipes = compute(&[variant(
            "J",
            Repr::Compact(Width::U32),
            vec![("Null", vec![]), ("Arr", vec![field("items", sequence)])],
        )])
        .unwrap();
        for (width, word, sequential, indexed_size) in [
            (Width::U16, 2, 12, 18),
            (Width::U32, 4, 20, 32),
            (Width::U64, 8, 36, 60),
        ] {
            let bytes = if indexed { 3 + 3 * word } else { 3 + 2 * word };
            let read = |offset| match offset {
                1 => 2,
                n if n == 1 + word => bytes,
                _ => panic!("unexpected header offset {offset}"),
            };
            let extent = compact_extent(&recipes, TypeRef(0), width, 0, &read, &|_, _| 1);
            assert_eq!(extent, if indexed { indexed_size } else { sequential });
            assert_eq!(
                compact_extent(
                    &recipes,
                    TypeRef(0),
                    width,
                    0,
                    &|_| panic!("Null has no header"),
                    &|_, _| 0
                ),
                1
            );
        }
    }
}

#[test]
fn appended_layouts_keep_prefix_dependencies_and_refuse_atomically() {
    let mut shapes = vec![record("Word", Repr::Own, vec![field("n", u(Scalar::U64))])];
    let mut recipes = compute(&shapes).unwrap();
    shapes.push(record(
        "Pair",
        Repr::Own,
        vec![
            field("word", FieldTy::Inline(TypeRef(0))),
            field("byte", u(Scalar::U8)),
        ],
    ));
    extend(&shapes, &mut recipes).unwrap();
    assert_eq!(fixed(&recipes[1]).size, 16);
    assert_eq!(fixed(&recipes[1]).offsets, vec![vec![0, 8]]);
    assert_eq!(recipes[1].logical_size, Some(9));
    shapes.push(variant(
        "J",
        Repr::Compact(Width::U32),
        vec![
            ("Null", vec![]),
            (
                "Arr",
                vec![field(
                    "items",
                    FieldTy::SeqSpan(Box::new(FieldTy::Inline(TypeRef(2)))),
                )],
            ),
        ],
    ));
    extend(&shapes, &mut recipes).unwrap();
    assert_eq!(
        compact_extent(
            &recipes,
            TypeRef(2),
            Width::U32,
            0,
            &|_| panic!("Null has no sequence header"),
            &|_, _| 0
        ),
        1
    );
    let before = recipes.clone();
    shapes.push(record(
        "Cycle",
        Repr::Own,
        vec![field("self", FieldTy::Inline(TypeRef(3)))],
    ));
    assert_eq!(
        extend(&shapes, &mut recipes),
        Err(LayoutError::Cycle { ty: "Cycle".into() })
    );
    assert_eq!(recipes, before);
    shapes.pop();
    shapes.push(record("Short", Repr::Own, vec![field("n", u(Scalar::U16))]));
    extend(&shapes, &mut recipes).unwrap();
    assert_eq!(fixed(&recipes[3]).size, 2);
    assert_eq!(recipes, compute(&shapes).unwrap());
}

#[test]
fn appended_layout_visit_state_is_linear_and_retry_resets_the_suffix() {
    let mut scratch = RecipeScratch::default();
    let mut shapes = Vec::new();
    let mut recipes = Vec::new();
    for n in 0..1024 {
        shapes.push(record(
            &format!("T{n}"),
            Repr::Own,
            vec![field("n", u(Scalar::U64))],
        ));
        scratch.extend(&shapes, &mut recipes).unwrap();
    }
    assert_eq!(scratch.initialized_rows, 1024);
    assert_eq!(recipes, compute(&shapes).unwrap());
    let before = recipes.clone();
    shapes.push(record(
        "Forward",
        Repr::Own,
        vec![field("next", FieldTy::Inline(TypeRef(1025)))],
    ));
    shapes.push(record(
        "Cycle",
        Repr::Own,
        vec![field("self", FieldTy::Inline(TypeRef(1025)))],
    ));
    assert_eq!(
        scratch.extend(&shapes, &mut recipes),
        Err(LayoutError::Cycle { ty: "Cycle".into() })
    );
    assert_eq!(recipes, before);
    shapes[1025] = record(
        "Prefix",
        Repr::Own,
        vec![field("first", FieldTy::Inline(TypeRef(0)))],
    );
    scratch.extend(&shapes, &mut recipes).unwrap();
    assert_eq!(recipes, compute(&shapes).unwrap());
    assert_eq!(scratch.initialized_rows, 1028);

    let first = shapes.len();
    let key = TypeRef(0);
    let local_box = || FieldTy::Box(key);
    shapes.push(record(
        "Order",
        Repr::Own,
        vec![
            field("a", local_box()),
            field("b", FieldTy::Seq(Box::new(u(Scalar::U8)))),
        ],
    ));
    let mut invalid = record("Invalid", Repr::Own, vec![field("n", u(Scalar::U64))]);
    Row::make_mut(&mut invalid).carried = Carried::Nothing;
    shapes.push(invalid);
    assert_eq!(
        scratch.extend(&shapes, &mut recipes),
        Err(LayoutError::Carried {
            ty: "Invalid".into()
        })
    );
    assert_eq!(recipes.len(), first);
    shapes.pop();
    shapes[first] = record(
        "Order",
        Repr::Own,
        vec![field("a", local_box()), field("b", local_box())],
    );
    scratch.extend(&shapes, &mut recipes).unwrap();
    let steps = &recipes[first].drop.as_ref().unwrap().fields[0];
    assert_eq!([steps[0].field, steps[1].field], [0, 1]);
}

#[test]
fn a_view_field_is_its_types_bytes_and_is_never_cleaned() {
    let view = || FieldTy::View(Box::new(FieldTy::Seq(Box::new(u(Scalar::U8)))));
    let p = record(
        "Parser",
        Repr::Scoped,
        vec![field("s", view()), field("n", u(Scalar::U8))],
    );
    let r = compute(&[p]).unwrap();
    let f = fixed(&r[0]);
    assert_eq!((f.size, f.align, &f.offsets[0][..]), (32, 8, &[0, 24][..]));
    assert!(r[0].drop.is_none(), "a view is cleaned by nobody");
    let own = record("Keep", Repr::Own, vec![field("s", view())]);
    assert!(compute(&[own]).is_err());
}

#[test]
fn a_view_of_a_compact_type_is_its_locator() {
    let c = record(
        "C",
        Repr::Compact(Width::U32),
        vec![field("t", FieldTy::Text)],
    );
    let r = record(
        "R",
        Repr::Scoped,
        vec![
            field("v", FieldTy::View(Box::new(FieldTy::Inline(TypeRef(0))))),
            field("n", u(Scalar::U8)),
        ],
    );
    let out = compute(&[c, r]).unwrap();
    let f = fixed(&out[1]);
    assert_eq!((f.size, f.align, &f.offsets[0][..]), (40, 8, &[0, 32][..]));
}

#[test]
fn a_list_of_a_zero_sized_element_has_nothing_to_clean() {
    let unit = record("Unit", Repr::Own, vec![]);
    let seq = |e| FieldTy::Seq(Box::new(e));
    let units = record(
        "Units",
        Repr::Own,
        vec![
            field("units", seq(FieldTy::Inline(TypeRef(0)))),
            field("n", u(Scalar::U64)),
        ],
    );
    let bytes = record("Bytes", Repr::Own, vec![field("b", seq(u(Scalar::U8)))]);
    let r = compute(&[unit, units, bytes]).unwrap();
    assert_eq!(fixed(&r[0]).size, 0, "() has size 0");
    assert!(r[1].drop.is_none());
    assert!(r[2].drop.is_some());
    let late = record(
        "Late",
        Repr::Own,
        vec![field("u", seq(FieldTy::Inline(TypeRef(1))))],
    );
    let r = compute(&[late, record("Unit", Repr::Own, vec![])]).unwrap();
    assert!(r[0].drop.is_none());
}

#[test]
fn a_row_carried_unlike_its_body_is_refused() {
    let carried = |c: Carried, mut s: Row| {
        Row::make_mut(&mut s).carried = c;
        compute(&[s])
    };
    let u64v = Carried::Value(Ty::Scalar(Scalar::U64));
    let word = |s: Scalar| Carried::Value(Ty::Scalar(s));
    let enum3 = || {
        variant(
            "D",
            Repr::Own,
            vec![("A", vec![]), ("B", vec![]), ("C", vec![])],
        )
    };
    let one = |t: FieldTy| record("R", Repr::Own, vec![field("x", t)]);
    let ptr0 = Carried::Value(Ty::Ptr(PtRef(0)));
    for (c, s) in [
        (u64v, one(u(Scalar::U64))),
        (ptr0, one(FieldTy::Fn(SigRef(0)))),
        (ptr0, one(FieldTy::Descriptor(SigRef(0)))),
        (
            ptr0,
            record("W", Repr::Scoped, vec![field("f", FieldTy::Writer)]),
        ),
        (
            ptr0,
            record("D", Repr::Scoped, vec![field("f", FieldTy::Dest)]),
        ),
        (
            ptr0,
            record("P", Repr::Scoped, vec![field("p", FieldTy::Ptr(PtRef(0)))]),
        ),
        (Carried::Nothing, record("()", Repr::Own, vec![])),
        (Carried::Address, one(u(Scalar::U64))),
        (word(Scalar::U8), enum3()),
        (word(Scalar::U8), option("Option[bool]", u(Scalar::Bool))),
        (word(Scalar::U32), option("Option[char]", u(Scalar::Char))),
    ] {
        assert!(carried(c, s).is_ok(), "{c:?}");
    }
    let refused = [
        (
            u64v,
            record(
                "P",
                Repr::Own,
                vec![field("a", u(Scalar::U64)), field("b", u(Scalar::U64))],
            ),
        ),
        (u64v, one(u(Scalar::U32))),
        (
            u64v,
            variant(
                "V",
                Repr::Own,
                vec![("A", vec![field("x", u(Scalar::U64))])],
            ),
        ),
        (ptr0, one(u(Scalar::U64))),
        (Carried::Nothing, one(u(Scalar::U64))),
        (word(Scalar::U32), enum3()),
        (word(Scalar::U8), option("Option[char]", u(Scalar::Char))),
        (word(Scalar::U32), option("Option[u32]", u(Scalar::U32))),
        (ptr0, option("Option[fn]", FieldTy::Fn(SigRef(0)))),
        (
            word(Scalar::U64),
            option("Option[fn]", FieldTy::Fn(SigRef(0))),
        ),
        (
            word(Scalar::U64),
            option("Option[Box]", FieldTy::Box(TypeRef(0))),
        ),
    ];
    for (c, s) in refused {
        assert!(
            matches!(carried(c, s), Err(LayoutError::Carried { .. })),
            "{c:?}"
        );
    }
}

fn option(name: &str, payload: FieldTy) -> Row {
    variant(
        name,
        Repr::Own,
        vec![("None", vec![]), ("Some", vec![field("v", payload)])],
    )
}

mod payload_layout;

#[test]
fn niche_words_round_trip_through_read_case_and_case_word() {
    let shapes = [
        option("Option[bool]", u(Scalar::Bool)),
        option("Option[Option[bool]]", FieldTy::Inline(TypeRef(0))),
        option("Option[String]", FieldTy::Seq(Box::new(u(Scalar::U8)))),
        option("Option[char]", u(Scalar::Char)),
    ];
    let r = compute(&shapes).unwrap();
    let tag = |i: usize| fixed(&r[i]).tag.unwrap();
    let (inner, outer) = (tag(0), tag(1));
    assert_eq!((fixed(&r[1]).size, outer.offset, outer.width), (1, 0, 1));
    assert_eq!(
        (case_word(&inner, 0), case_word(&inner, 1)),
        (Some(2), None)
    );
    assert_eq!(
        (case_word(&outer, 0), case_word(&outer, 1)),
        (Some(3), None)
    );
    assert_eq!([3, 2, 0, 1].map(|w| case_of(&outer, w)), [0, 1, 1, 1]);
    assert_eq!([2, 0, 1].map(|w| case_of(&inner, w)), [0, 1, 1]);
    let string = tag(2);
    assert_eq!((string.offset, string.width), (16, 8));
    assert_eq!(case_word(&string, 0), Some(1 << 63));
    assert_eq!(
        [1 << 63, u64::MAX, 0, 7].map(|w| case_of(&string, w)),
        [0, 1, 1, 1]
    );
    let char_tag = tag(3);
    assert_eq!(case_word(&char_tag, 0), Some(0x11_0000));
    assert_eq!(
        [0x11_0000, 0x10_FFFF].map(|w| case_of(&char_tag, w)),
        [0, 1]
    );
}

#[test]
fn several_dataful_cases_share_one_niche_without_touching_it() {
    let string = || FieldTy::Seq(Box::new(u(Scalar::U8)));
    let node = || FieldTy::Box(TypeRef(0));
    let shapes = [
        variant(
            "Node",
            Repr::Own,
            vec![
                ("Number", vec![field("n", u(Scalar::I64))]),
                ("Variable", vec![field("name", string())]),
                (
                    "Binary",
                    vec![
                        field("op", u(Scalar::U8)),
                        field("l", node()),
                        field("r", node()),
                    ],
                ),
                (
                    "Assignment",
                    vec![field("name", string()), field("v", node())],
                ),
            ],
        ),
        variant(
            "Plain",
            Repr::Own,
            vec![
                ("Two", vec![field("a", u(Scalar::U64))]),
                (
                    "Three",
                    vec![field("a", u(Scalar::U64)), field("b", u(Scalar::U64))],
                ),
            ],
        ),
    ];
    let r = compute(&shapes).unwrap();
    let f = fixed(&r[0]);
    let tag = f.tag.unwrap();
    assert_eq!((f.size, tag.offset, tag.width), (32, 24, 8));
    assert_eq!(r[0].logical_size, Some(40));
    assert_eq!(f.offsets[3], vec![8, 0]);
    let sizes = [vec![8], vec![24], vec![1, 8, 8]];
    for (case, widths) in sizes.iter().enumerate() {
        for (&at, &w) in f.offsets[case].iter().zip(widths) {
            assert!(
                at + w <= tag.offset || at >= tag.offset + tag.width,
                "case {case}"
            );
        }
        let word = case_word(&tag, case as u32).unwrap();
        assert_eq!(case_of(&tag, word), case as u32);
    }
    assert_eq!(case_word(&tag, 3), None);
    assert_eq!(case_of(&tag, 5), 3);
    let plain = fixed(&r[1]);
    assert_eq!(plain.size, 24);
    assert_eq!(plain.tag.unwrap().encoding, Encoding::Direct);
}

#[test]
fn suspended_frames_avoid_live_words_and_unfinished_arrays() {
    use crate::{Point, frames};
    let string = || FieldTy::Seq(Box::new(u(Scalar::U8)));
    let node = || FieldTy::Box(TypeRef(0));
    let tree = || FieldTy::Box(TypeRef(1));
    let shapes = [
        variant(
            "Node",
            Repr::Own,
            vec![
                ("Number", vec![field("n", u(Scalar::I64))]),
                ("Variable", vec![field("name", string())]),
                (
                    "Binary",
                    vec![
                        field("op", u(Scalar::U8)),
                        field("l", node()),
                        field("r", node()),
                    ],
                ),
                (
                    "Assignment",
                    vec![field("name", string()), field("v", node())],
                ),
            ],
        ),
        variant(
            "Tree",
            Repr::Own,
            vec![("Leaf", vec![]), ("Fork", vec![field("kid", tree())])],
        ),
        record(
            "Pair",
            Repr::Own,
            vec![
                field("pad", u(Scalar::U64)),
                field("l", tree()),
                field("r", tree()),
            ],
        ),
        record(
            "Holder",
            Repr::Own,
            vec![field(
                "xs",
                FieldTy::Array(Box::new(FieldTy::Inline(TypeRef(2))), 2),
            )],
        ),
    ];
    let r = compute(&shapes).unwrap();
    let at = |cursor, a, b, index, last| Point {
        cursor,
        a,
        b,
        index,
        last,
    };
    let f = frames(&shapes, &r, TypeRef(0));
    assert_eq!(
        f.points,
        [
            at(1, 8, 16, None, false),
            at(2, 0, 8, None, true),
            at(1, 0, 16, None, false)
        ]
    );
    assert_eq!((f.spares, f.native_bytes(32)), (0, 32));
    let f = frames(&shapes, &r, TypeRef(3));
    assert_eq!(fixed(&r[3]).size, 48);
    assert_eq!(
        f.points,
        [
            at(1, 48, 56, Some(64), false),
            at(2, 48, 56, Some(64), false)
        ]
    );
    assert_eq!(f.native_bytes(48), 72);
}

#[test]
fn a_record_lends_its_niche_from_any_field_at_that_fields_offset() {
    let shapes = [
        record(
            "Pair",
            Repr::Own,
            vec![
                field("n", u(Scalar::U64)),
                field("b", FieldTy::Box(TypeRef(0))),
            ],
        ),
        option("Option[Pair]", FieldTy::Inline(TypeRef(0))),
    ];
    let r = compute(&shapes).unwrap();
    let f = fixed(&r[1]);
    let t = f.tag.unwrap();
    assert_eq!((f.size, t.offset, t.width), (16, 8, 8));
    assert_eq!(f.offsets, vec![vec![], vec![0]]);
}

#[test]
fn cleanup_classes_follow_what_cleaning_the_block_drops() {
    let string = || FieldTy::Seq(Box::new(u(Scalar::U8)));
    let row = |i: u32| TypeRef(i);
    let shapes = [
        record("Leaf", Repr::Own, vec![field("x", u(Scalar::U64))]),
        record("Text", Repr::Own, vec![field("s", string())]),
        record("Res", Repr::Resource, vec![field("n", u(Scalar::U64))]),
        record(
            "Pair",
            Repr::Own,
            vec![
                field("l", FieldTy::Inline(row(0))),
                field("n", u(Scalar::U64)),
            ],
        ),
        record("Node", Repr::Own, vec![field("next", FieldTy::Box(row(0)))]),
    ];
    let r = compute(&shapes).unwrap();
    let seq = |e: FieldTy| FieldTy::Seq(Box::new(e));
    let map = |k: FieldTy, v: FieldTy| FieldTy::Map(Box::new(k), Box::new(v));
    use Cleanup::{Dynamic as D, Fixed as F, Resource as R, Terminal as T};
    for (edge, want) in [
        (FieldTy::Box(row(0)), Some(T)),
        (FieldTy::Box(row(3)), Some(T)),
        (FieldTy::Box(row(1)), Some(F)),
        (FieldTy::Box(row(4)), Some(F)),
        (FieldTy::Box(row(2)), Some(R)),
        (FieldTy::Rc(row(0)), Some(T)),
        (FieldTy::Arc(row(1)), Some(F)),
        (string(), Some(T)),
        (seq(FieldTy::Inline(row(3))), Some(T)),
        (seq(FieldTy::Inline(row(1))), Some(D)),
        (seq(string()), Some(D)),
        (seq(FieldTy::Box(row(0))), Some(D)),
        (map(u(Scalar::U64), FieldTy::Inline(row(0))), Some(T)),
        (map(u(Scalar::U64), string()), Some(D)),
        (map(string(), u(Scalar::U64)), Some(D)),
        (FieldTy::OwnFn(SigRef(0)), Some(F)),
        (u(Scalar::U64), None),
        (FieldTy::Inline(row(4)), None),
    ] {
        assert_eq!(cleanup_class(&shapes, &r, &edge), want, "{edge:?}");
    }
}

#[test]
fn field_order_moves_an_own_niche_and_keeps_compact_order() {
    let fields = vec![
        field("flag", u(Scalar::Bool)),
        field("first", u(Scalar::U64)),
        field("code", u(Scalar::U16)),
        field("second", u(Scalar::U64)),
    ];
    let shapes = [
        record("Own", Repr::Own, fields.clone()),
        option("Option[Own]", FieldTy::Inline(TypeRef(0))),
        record("Compact", Repr::Compact(Width::U16), fields),
    ];
    let r = compute(&shapes).unwrap();
    let own = fixed(&r[0]);
    assert_eq!(
        (own.size, own.align, own.offsets[0].as_slice()),
        (24, 8, &[18, 0, 16, 8][..])
    );
    let option = fixed(&r[1]);
    let tag = option.tag.unwrap();
    assert_eq!(
        (option.size, tag.offset, tag.width, case_word(&tag, 0)),
        (24, 18, 1, Some(2))
    );
    assert_eq!([0, 1, 2].map(|word| case_of(&tag, word)), [1, 1, 0]);
    let Layout::Compact(compact) = &r[2].layout else {
        panic!("compact record")
    };
    let compact = compact.declared();
    assert_eq!(compact.fixed_extent, Some(19));
    assert_eq!(
        compact.fields[0].iter().map(|f| f.pos).collect::<Vec<_>>(),
        [Pos::At(0), Pos::At(1), Pos::At(9), Pos::At(11)],
    );
}

#[test]
fn own_payload_moves_its_niche_carrier_to_keep_the_smaller_variant() {
    let string = || FieldTy::Seq(Box::new(u(Scalar::U8)));
    let shapes = [variant(
        "Node",
        Repr::Own,
        vec![
            (
                "Assignment",
                vec![
                    field("name", string()),
                    field("value", FieldTy::Box(TypeRef(0))),
                ],
            ),
            ("Variable", vec![field("name", string())]),
        ],
    )];
    let r = compute(&shapes).unwrap();
    let payload = fixed(&r[0]);
    assert_eq!((payload.size, payload.align), (32, 8));
    assert_eq!(payload.offsets, [vec![8, 0], vec![0]]);
    let tag = payload.tag.unwrap();
    assert_eq!((tag.offset, tag.width), (24, 8));
    assert_eq!(case_word(&tag, 0), None);
    assert_eq!(case_word(&tag, 1), Some(1 << 63));
    assert_eq!(case_of(&tag, 0), 0);
    assert_eq!(case_of(&tag, 1 << 63), 1);
    assert_eq!(r[0].logical_size, Some(40));
}

mod niche;
