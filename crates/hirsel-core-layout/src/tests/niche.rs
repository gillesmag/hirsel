use super::*;

#[test]
fn moving_a_niche_carrier_keeps_its_niche_on_a_tie() {
    let string = || FieldTy::Seq(Box::new(u(Scalar::U8)));
    let shapes = [variant(
        "PairOrWords",
        Repr::Own,
        vec![
            ("Pair", vec![field("a", string()), field("b", string())]),
            (
                "Words",
                vec![field("xs", FieldTy::Array(Box::new(u(Scalar::U64)), 4))],
            ),
        ],
    )];
    let r = compute(&shapes).unwrap();
    let layout = fixed(&r[0]);
    let tag = layout.tag.unwrap();
    assert_eq!((layout.size, tag.offset, tag.width), (48, 40, 8));
    assert_eq!(layout.offsets, [vec![24, 0], vec![0]]);
}
