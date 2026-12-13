use super::*;

#[test]
fn compact_references_use_typed_locator_fields() {
    let blob = record(
        "C",
        Repr::Compact(Width::U16),
        vec![field("n", u(Scalar::U8))],
    );
    let by_ptr = record(
        "H",
        Repr::Region,
        vec![field("c", FieldTy::RegionRef(TypeRef(0)))],
    );
    assert!(matches!(
        compute(&[blob.clone(), by_ptr]),
        Err(LayoutError::Field { .. })
    ));
    let located = |t: FieldTy| {
        record(
            "H",
            Repr::Region,
            vec![field("c", FieldTy::Locator(Box::new(t)))],
        )
    };
    let r = compute(&[blob.clone(), located(FieldTy::Inline(TypeRef(0)))]).unwrap();
    assert_eq!((fixed(&r[1]).size, r[1].logical_size), (32, Some(16)));
    let own = record("O", Repr::Own, vec![field("n", u(Scalar::U8))]);
    for target in [u(Scalar::U64), FieldTy::Inline(TypeRef(2))] {
        assert!(matches!(
            compute(&[blob.clone(), located(target), own.clone()]),
            Err(LayoutError::Field { .. })
        ));
    }
}

#[test]
fn locator_places_and_their_enclosing_rows_keep_their_abi_on_each_target() {
    let locator = FieldTy::Locator(Box::new(FieldTy::Text));
    let option = variant(
        "Option",
        Repr::Scoped,
        vec![
            ("None", vec![]),
            (
                "Some",
                vec![field("value", FieldTy::View(Box::new(locator.clone())))],
            ),
        ],
    );
    let region = record("RegionField", Repr::Region, vec![field("text", locator)]);
    let index = record(
        "SeqIndex",
        Repr::Own,
        vec![
            field(
                "seq",
                FieldTy::Locator(Box::new(FieldTy::SeqSpan(Box::new(FieldTy::Text)))),
            ),
            field(
                "offsets",
                FieldTy::Locator(Box::new(FieldTy::FixedSpan(Box::new(u(Scalar::U64))))),
            ),
        ],
    );
    let shapes = [option, region, index];
    for target in BuildTarget::ALL {
        let recipes = target.physical_layout().recipes(&shapes).unwrap();
        let layout = |i: usize| {
            let r = &recipes[i];
            (fixed(r).size, fixed(r).align, r.logical_size)
        };
        assert_eq!(layout(0), (40, 8, Some(24)), "{target:?}");
        assert_eq!(layout(1), (32, 8, Some(16)), "{target:?}");
        assert_eq!(layout(2), (64, 8, Some(32)), "{target:?}");
        assert_eq!(fixed(&recipes[2]).offsets[0], [0, 32]);
    }
}

#[test]
fn text_display_reads_only_the_selected_window_at_its_carried_width() {
    struct Memory(Vec<u8>);
    impl crate::show::Memory for Memory {
        fn read(&self, at: u64, out: &mut [u8]) {
            out.copy_from_slice(&self.0[at as usize..][..out.len()]);
        }
    }

    let show = crate::show::Show {
        nodes: vec![crate::show::Node::Located],
        ..Default::default()
    };
    for width in Width::ALL {
        let w = width.bytes();
        for at in [0_u64, 3] {
            let len = at + w + 3;
            let mut bytes = Vec::new();
            for word in [32, len, at, w] {
                bytes.extend(word.to_le_bytes());
            }
            bytes.resize((32 + at) as usize, 0xee);
            let start = bytes.len();
            bytes.extend_from_slice(&3_u64.to_le_bytes()[..w as usize]);
            bytes.extend_from_slice(b"abc");
            let mut mem = Memory(bytes);
            assert_eq!(show.render(0, &mem), "\"abc\"");
            mem.0[start] = 4;
            assert_eq!(show.render(0, &mem), "<invalid Text>");
            mem.0[8..16].copy_from_slice(&(at + w - 1).to_le_bytes());
            mem.0.truncate(32);
            assert_eq!(show.render(0, &mem), "<invalid Text>");
        }
    }
}

#[test]
fn indexed_writer_skips_only_the_headers_of_the_active_case_at_the_carried_width() {
    use crate::writer::extent::{skip, table};
    use std::cell::Cell;
    let row = variant(
        "Item",
        Repr::Compact(Width::U32),
        vec![
            ("Empty", vec![]),
            ("Text", vec![field("text", FieldTy::Text)]),
            (
                "Indexed",
                vec![field(
                    "children",
                    FieldTy::IndexedSpan(Box::new(FieldTy::Text)),
                )],
            ),
        ],
    );
    let recipes = compute(&[row]).unwrap();
    let plan = table(&recipes, &FieldTy::Inline(TypeRef(0))).unwrap();
    for width in Width::ALL {
        let w = width.bytes() as usize;
        let mut bytes = vec![2];
        let mut word = |n: u64| bytes.extend_from_slice(&n.to_le_bytes()[..w]);
        word(2);
        let payload = 2 * w + 2048;
        word(payload as u64);
        word(2048);
        bytes.resize(bytes.len() + 2048, b'a');
        bytes.extend_from_slice(&0u64.to_le_bytes()[..w]);
        bytes.extend_from_slice(&0u64.to_le_bytes()[..w]);
        bytes.extend_from_slice(&(2048 + w as u64).to_le_bytes()[..w]);
        let second = bytes.len() as u64;
        bytes.push(1);
        bytes.extend_from_slice(&3u64.to_le_bytes()[..w]);
        bytes.extend_from_slice(b"abc");
        let end = bytes.len() as u64;
        bytes.push(0xff);
        let reads = Cell::new(0);
        let read = |at, n| {
            assert!(at + n as u64 <= end);
            reads.set(reads.get() + 1);
            let mut word = [0; 8];
            word[..n].copy_from_slice(&bytes[at as usize..][..n]);
            u64::from_le_bytes(word)
        };
        assert_eq!(skip(&plan, width.bytes(), 0, end, read), Some(second));
        assert_eq!(reads.get(), 3);
        assert_eq!(skip(&plan, width.bytes(), second, end, read), Some(end));
        assert_eq!(reads.get(), 5);
        assert_eq!(skip(&plan, width.bytes(), 0, second - 1, read), None);
        assert_eq!(skip(&plan, width.bytes(), second, end - 1, read), None);
    }
}

#[test]
fn projecting_text_between_two_siblings_retains_only_its_encoding() {
    use crate::writer::projection;
    let input = FieldTy::Inline(TypeRef(0));
    let locator = |name, target| {
        record(
            name,
            Repr::Scoped,
            vec![field("value", FieldTy::Locator(Box::new(target)))],
        )
    };
    let rows = [
        record(
            "Fields",
            Repr::Compact(Width::U16),
            vec![
                field("first", FieldTy::Text),
                field("second", FieldTy::Text),
                field("tail", u(Scalar::U64)),
            ],
        ),
        locator("Parent", input),
        locator("Child", FieldTy::Text),
    ];
    let recipes = compute(&rows).unwrap();
    let plan = projection::table(&rows, &recipes, TypeRef(1), TypeRef(2), 0, 1).unwrap();
    for width in Width::ALL {
        let w = width.bytes();
        let mut bytes = vec![0xaa];
        bytes.extend_from_slice(&2u64.to_le_bytes()[..w as usize]);
        bytes.extend_from_slice(b"ab");
        bytes.extend_from_slice(&3u64.to_le_bytes()[..w as usize]);
        bytes.extend_from_slice(b"xyz");
        bytes.extend_from_slice(&42u64.to_le_bytes());
        let read = |at, n| {
            let at = at as usize;
            let mut word = [0; 8];
            word[..n].copy_from_slice(&bytes[at..at + n]);
            u64::from_le_bytes(word)
        };
        let start = 1 + w + 2;
        assert_eq!(
            projection::range(&plan, w, 1, bytes.len() as u64, read),
            Some((start, w + 3, 0))
        );
        assert_eq!(projection::range(&plan, w, 1, start + w + 2, read), None);
    }
}
