use super::*;

#[test]
fn a_one_payload_variant_takes_its_payloads_size_and_keeps_its_charge() {
    let shapes = [
        option("Option[Box]", FieldTy::Box(TypeRef(0))),
        option("Option[String]", FieldTy::Seq(Box::new(u(Scalar::U8)))),
        option("Option[u64]", u(Scalar::U64)),
        option("Option[u8]", u(Scalar::U8)),
        option("Option[Arc[Node]]", FieldTy::Arc(TypeRef(5))),
        record(
            "Node",
            Repr::Own,
            vec![
                field("key", u(Scalar::U64)),
                field("value", u(Scalar::U64)),
                field("left", FieldTy::Inline(TypeRef(4))),
                field("right", FieldTy::Inline(TypeRef(4))),
                field("size", u(Scalar::U64)),
            ],
        ),
    ];
    let r = compute(&shapes).unwrap();
    let sizes: Vec<u64> = r.iter().map(|r| fixed(r).size).collect();
    assert_eq!(sizes, vec![8, 24, 16, 2, 8, 40]);
    assert_eq!(r[0].logical_size, Some(16));
    assert_eq!(fixed(&r[5]).offsets[0], vec![0, 8, 16, 24, 32]);
    let wasm = BuildTarget::Wasm32
        .physical_layout()
        .recipes(&shapes)
        .unwrap();
    assert_eq!(
        wasm.iter().map(|r| fixed(r).size).collect::<Vec<_>>(),
        [4, 24, 16, 2, 4, 32]
    );
    assert_eq!(fixed(&wasm[0]).tag.unwrap().width, 4);
    assert_eq!(fixed(&wasm[1]).tag.unwrap().offset, 16);
    assert_eq!(fixed(&wasm[5]).offsets[0], [0, 8, 24, 28, 16]);
    for (native, wasm) in r.iter().zip(wasm) {
        assert_eq!(native.logical_size, wasm.logical_size);
    }
}

#[test]
fn a_view_row_inherits_its_targets_carriage() {
    let word = Carried::Value(Ty::Scalar(Scalar::U64));
    let mut target = record("u64", Repr::Own, vec![field("0", u(Scalar::U64))]);
    Row::make_mut(&mut target).carried = word;
    let mut view = record(
        "View[u64]",
        Repr::Scoped,
        vec![field(
            "value",
            FieldTy::View(Box::new(FieldTy::Inline(TypeRef(0)))),
        )],
    );
    Row::make_mut(&mut view).carried = word;
    let recipes = compute(&[target.clone(), view.clone()]).unwrap();
    assert_eq!((fixed(&recipes[1]).size, fixed(&recipes[1]).align), (8, 8));
    assert!(recipes[1].drop.is_none());

    Row::make_mut(&mut view).carried = Carried::Value(Ty::Scalar(Scalar::U32));
    assert_eq!(
        compute(&[target, view]),
        Err(LayoutError::Carried {
            ty: "View[u64]".into()
        }),
    );
}
