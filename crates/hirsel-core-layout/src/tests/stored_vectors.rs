use super::*;

/// Bug: a stored vector is given its size as alignment, so a holder gains padding
/// and its stride or offsets differ from what the back ends and the charge assume
/// (SEM-11). For every one of the 20 vector shapes, a holder of `Simd[T, n]` has the
/// exact recipe, stride, column stride, map entry and crossing padding of the same
/// holder with `Inline[T, n]`. Hand-derived row: `{a: u8, v: Simd[f32, 8], b: u64}`
/// is b @0, v @8, a @40, size 48, align 8, logical 41.
#[test]
fn stored_vectors_match_inline_arrays_in_every_holder() {
    let arr = |e, n| FieldTy::Array(Box::new(e), n);
    let variant = |name: &str, cases: Vec<(&str, Vec<Field>)>| {
        Row::new(Shape {
            presentation: Default::default(),
            name: name.into(),
            repr: Repr::Own,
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
            send: true,
            held: None,
        })
    };
    for v in Vector::ALL {
        let vec_ty = FieldTy::Vector(v);
        let arr_ty = arr(u(v.lane()), v.lanes());
        // Record, variant payload, tuple, and Inline element holders.
        let shapes = |ty: &FieldTy| {
            vec![
                record(
                    "R",
                    Repr::Own,
                    vec![
                        field("a", u(Scalar::U8)),
                        field("v", ty.clone()),
                        field("b", u(Scalar::U16)),
                    ],
                ),
                variant(
                    "O",
                    vec![("None", vec![]), ("Some", vec![field("0", ty.clone())])],
                ),
                variant(
                    "V",
                    vec![
                        ("A", vec![field("x", u(Scalar::U8)), field("v", ty.clone())]),
                        ("B", vec![field("y", u(Scalar::U32))]),
                    ],
                ),
                record(
                    "(u8, _)",
                    Repr::Own,
                    vec![field("0", u(Scalar::U8)), field("1", ty.clone())],
                ),
                record("Arr", Repr::Own, vec![field("0", arr(ty.clone(), 3))]),
            ]
        };
        let sv = shapes(&vec_ty);
        let sa = shapes(&arr_ty);
        let rv = compute(&sv).unwrap();
        let ra = compute(&sa).unwrap();
        assert_eq!(rv, ra, "recipes differ for {v:?}");
        // List stride (held size).
        assert_eq!(
            field_size(&[], &[], &vec_ty),
            field_size(&[], &[], &arr_ty),
            "list stride differs for {v:?}"
        );
        // Column strides: single-column Columns[Simd] and multi-column Columns[R].
        assert_eq!(
            column_strides(&sv, &rv, &vec_ty)
                .into_iter()
                .map(|(_, s)| s)
                .collect::<Vec<_>>(),
            column_strides(&sa, &ra, &arr_ty)
                .into_iter()
                .map(|(_, s)| s)
                .collect::<Vec<_>>(),
            "single column stride differs for {v:?}"
        );
        assert_eq!(
            column_strides(&sv, &rv, &FieldTy::Inline(TypeRef(0)))
                .into_iter()
                .map(|(_, s)| s)
                .collect::<Vec<_>>(),
            column_strides(&sa, &ra, &FieldTy::Inline(TypeRef(0)))
                .into_iter()
                .map(|(_, s)| s)
                .collect::<Vec<_>>(),
            "record column strides differ for {v:?}"
        );
        // Map entry layout.
        for key in [u(Scalar::U64), u(Scalar::U8)] {
            assert_eq!(
                map_entry(&[], &[], &key, &vec_ty),
                map_entry(&[], &[], &key, &arr_ty),
                "map entry differs for {v:?} with key {key:?}"
            );
        }
        // Crossing padding rows.
        assert_eq!(
            cross::owners(&sv, &rv, TypeRef(0)),
            cross::owners(&sa, &ra, TypeRef(0)),
            "cross owners differ for {v:?}"
        );
        // Compact refuses vectors.
        let bad = record("C", Repr::Compact(Width::U32), vec![field("v", vec_ty)]);
        assert!(matches!(compute(&[bad]), Err(LayoutError::Field { .. })));
    }
    // Hand-derived row: {a: u8, v: Simd[f32, 8], b: u64} -> b@0, v@8, a@40, size 48, align 8, logical 41.
    let hand = compute(&[record(
        "H",
        Repr::Own,
        vec![
            field("a", u(Scalar::U8)),
            field("v", FieldTy::Vector(Vector::F32x8)),
            field("b", u(Scalar::U64)),
        ],
    )])
    .unwrap();
    let f = fixed(&hand[0]);
    assert_eq!(f.offsets[0], [40, 8, 0]);
    assert_eq!((f.size, f.align, hand[0].logical_size), (48, 8, Some(41)));
    assert!(hand[0].plain);
}
