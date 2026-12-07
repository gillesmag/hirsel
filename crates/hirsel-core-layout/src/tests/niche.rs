use super::*;

/// With two Strings, the original carrier is chosen at offset 16. The other
/// case needs 32 bytes and fits before the niche only when that carrier moves
/// last. Switching to the other String's niche would keep the tag at 16.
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
