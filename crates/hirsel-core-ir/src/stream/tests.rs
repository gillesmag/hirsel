use std::cell::{Cell, RefCell};

use hirsel_core_layout::{Carried, Case, Repr, Row, Shape, TypeRef, Width, compute};

use super::*;

#[derive(Default)]
struct TestRegion {
    blocks: RefCell<Vec<Vec<u8>>>,
    reads: Cell<u64>,
    admissions: RefCell<Vec<(u64, u64, bool)>>,
    writes: RefCell<Vec<(u64, Vec<u8>)>>,
    refunds: RefCell<Vec<(u64, u64)>>,
    freezes: Cell<u32>,
    interrupt: Cell<bool>,
}

struct Frozen {
    block: usize,
    used_size: u64,
}

struct Base<'r> {
    region: &'r TestRegion,
    block: usize,
    start: u64,
}

impl ReadBase for Base<'_> {
    fn read(&self, offset: u64, bytes: &mut [u8]) {
        self.region.read(&self.block, self.start + offset, bytes);
    }
}

impl Region for TestRegion {
    type Block = usize;
    type ReadBase<'r> = Base<'r>;
    type Frozen = Frozen;
    type AdmissionError = u64;

    fn read_base<'r>(&'r self, block: &usize, at: u64) -> Base<'r> {
        Base {
            region: self,
            block: *block,
            start: at,
        }
    }

    fn admit(&self, size: u64, charge: u64, overflow: bool) -> Result<Self::Block, u64> {
        self.admissions.borrow_mut().push((size, charge, overflow));
        if overflow || charge > 0x10000 {
            return Err(charge);
        }
        let mut blocks = self.blocks.borrow_mut();
        let id = blocks.len();
        blocks.push(vec![0xa5; size as usize]);
        Ok(id)
    }

    fn write(&self, block: &mut usize, at: u64, bytes: &[u8]) {
        self.writes.borrow_mut().push((at, bytes.to_vec()));
        self.blocks.borrow_mut()[*block][at as usize..][..bytes.len()].copy_from_slice(bytes);
    }

    fn read(&self, block: &usize, at: u64, bytes: &mut [u8]) {
        self.reads.set(self.reads.get() + 1);
        bytes.copy_from_slice(&self.blocks.borrow()[*block][at as usize..][..bytes.len()]);
    }

    fn freeze(&self, block: usize, used_size: u64) -> Frozen {
        self.freezes.set(self.freezes.get() + 1);
        Frozen { block, used_size }
    }

    fn trim(&self, frozen: &Frozen, previous: u64, used: u64) {
        let blocks = self.blocks.borrow();
        assert_eq!(
            previous,
            charge::round8(blocks[frozen.block].len() as u64 - HEAD).unwrap()
        );
        assert_eq!(used, charge::round8(frozen.used_size - HEAD).unwrap());
        self.refunds.borrow_mut().push((previous, used));
    }

    fn checkpoint(&self) -> Result<(), Error> {
        if self.interrupt.get() {
            Err(Error::Interrupted)
        } else {
            Ok(())
        }
    }
}

fn leaf(mut frame: Frame<'_, '_, TestRegion>, n: u64) -> Result<Child, Error> {
    frame.scalar(Scalar::U8, n)?;
    frame.finish()
}

fn field(ty: FieldTy) -> Field {
    Field {
        name: String::new(),
        ty,
    }
}

fn row(width: Width, body: Body) -> Row {
    Row::new(Shape {
        name: "test".into(),
        presentation: Default::default(),
        repr: Repr::Compact(width),
        carried: Carried::Address,
        body,
        finalizer: None,
        clone: None,
        codec: None,
        key_codec: None,
        grant: 0,
        send: false,
        held: None,
    })
}

#[test]
fn matching_child_bits_cannot_claim_an_open_frame_or_replay_an_earlier_one() {
    let seq = FieldTy::SeqSpan(Box::new(FieldTy::Scalar(Scalar::U8)));
    let layout =
        StreamLayout::new(&[], &[], seq, &crate::decode::DecodeBudget::built().debit()).unwrap();
    let region = TestRegion::default();
    let error = build(&layout, &region, 42, 64, |mut root| {
        assert_eq!(root.completed_count(), Ok(0));
        assert_eq!(
            root.append(|_| Ok(Child { id: 42, offset: 16 })),
            Err(Error::Bounds)
        );
        assert_eq!(root.append(|child| leaf(child, 9)), Err(Error::Bounds));
        root.finish()
    })
    .err();
    assert_eq!(error, Some(BuildError::Construction(Error::Bounds)));
    assert!(region.writes.borrow().is_empty());
    assert_eq!(region.freezes.get(), 0);

    let region = TestRegion::default();
    let error = build(&layout, &region, 42, 64, |mut root| {
        let mut old = None;
        root.append(|child| {
            let got = leaf(child, 7)?;
            old = Some(got);
            Ok(got)
        })?;
        assert_eq!(root.completed_count(), Ok(1));
        assert_eq!(
            root.append(|child| {
                leaf(child, 8)?;
                Ok(old.unwrap())
            }),
            Err(Error::Bounds)
        );
        root.finish()
    })
    .err();
    assert_eq!(error, Some(BuildError::Construction(Error::Bounds)));
    assert_eq!(&*region.writes.borrow(), &[(32, vec![7]), (33, vec![8])]);
    assert_eq!(region.freezes.get(), 0);
}

#[test]
fn fields_and_scalar_initialization_are_one_shot_and_in_order() {
    let scalar = FieldTy::Scalar(Scalar::U8);
    let shapes = [row(
        Width::U16,
        Body::Record(vec![field(scalar.clone()), field(scalar)]),
    )];
    let recipes = compute(&shapes).unwrap();
    let layout = StreamLayout::new(
        &shapes,
        &recipes,
        FieldTy::Inline(TypeRef(0)),
        &crate::decode::DecodeBudget::built().debit(),
    )
    .unwrap();
    let region = TestRegion::default();
    let error = build(&layout, &region, 1, 24, |mut root| {
        assert_eq!(
            root.field(1, |_| panic!("out of order")),
            Err(Error::InvalidTransition)
        );
        root.field(0, |_| panic!("poisoned"))?;
        root.finish()
    })
    .err();
    assert_eq!(
        error,
        Some(BuildError::Construction(Error::InvalidTransition))
    );
    assert!(region.writes.borrow().is_empty());

    assert_eq!(
        build(&layout, &region, 2, 24, |mut root| {
            root.field(0, |child| leaf(child, 7))?;
            root.finish()
        })
        .err(),
        Some(BuildError::Construction(Error::InvalidTransition))
    );
    let error = build(&layout, &region, 3, 24, |mut root| {
        root.field(0, |mut child| {
            child.scalar(Scalar::U8, 8)?;
            child.scalar(Scalar::U8, 199)?;
            child.finish()
        })?;
        root.finish()
    })
    .err();
    assert_eq!(
        error,
        Some(BuildError::Construction(Error::InvalidTransition))
    );
    assert_eq!(&*region.writes.borrow(), &[(16, vec![7]), (16, vec![8])]);
    assert_eq!(region.freezes.get(), 0);
}

#[test]
fn nested_index_trailers_follow_the_committed_elements_at_the_root_width() {
    for width in Width::ALL {
        let w = width.bytes() as usize;
        let scalar = FieldTy::Scalar(Scalar::U8);
        let nested = FieldTy::IndexedSpan(Box::new(scalar));
        let inner = FieldTy::Inline(TypeRef(1));
        let shapes = [
            row(
                width,
                Body::Record(vec![field(FieldTy::IndexedSpan(Box::new(inner)))]),
            ),
            row(Width::U32, Body::Record(vec![field(nested)])),
        ];
        let recipes = compute(&shapes).unwrap();
        let layout = StreamLayout::new(
            &shapes,
            &recipes,
            FieldTy::Inline(TypeRef(0)),
            &crate::decode::DecodeBudget::built().debit(),
        )
        .unwrap();
        let region = TestRegion::default();
        let extent = 9 * w + 1;
        let blob = build(&layout, &region, 15, 128, |mut root| {
            root.field(0, |mut outer| {
                outer.append(|mut wrap| {
                    wrap.field(0, |mut inner| {
                        inner.append(|child| leaf(child, 39))?;
                        inner.finish()
                    })?;
                    wrap.finish()
                })?;
                assert_eq!(outer.completed_count(), Ok(1));
                outer.append(|mut wrap| {
                    wrap.field(0, |child| child.finish())?;
                    wrap.finish()
                })?;
                assert_eq!(outer.completed_count(), Ok(2));
                outer.finish()
            })?;
            root.finish()
        })
        .unwrap()
        .finish_trim();
        let word = |at: usize| {
            let mut raw = [0; 8];
            blob.read(at as u64, &mut raw[..w]).unwrap();
            u64::from_le_bytes(raw)
        };
        let blocks = region.blocks.borrow();
        assert_eq!(&blocks[0][..8], &(extent as u64).to_le_bytes());
        assert_eq!(&blocks[0][8..16], &(w as u64).to_le_bytes());
        assert_eq!(blob.width(), width.bytes());
        assert_eq!(blob.read(extent as u64, &mut [0]), Err(Error::Bounds));
        assert_eq!(word(0), 2);
        assert_eq!(word(w), (5 * w + 1) as u64);
        assert_eq!(word(2 * w), 1);
        assert_eq!(word(3 * w), 1);
        let mut leaf = [0];
        blob.read((4 * w) as u64, &mut leaf).unwrap();
        assert_eq!(leaf, [39]);
        assert_eq!(word(4 * w + 1), 0);
        assert_eq!(word(5 * w + 1), 0);
        assert_eq!(word(6 * w + 1), 0);
        assert_eq!(word(7 * w + 1), 0);
        assert_eq!(word(extent - w), (3 * w + 1) as u64);
        assert_eq!(
            &*region.refunds.borrow(),
            &[(128, charge::round8(extent as u64).unwrap())]
        );
    }
}

#[test]
fn table_fit_and_bad_bulk_inputs_never_publish() {
    let seq = FieldTy::IndexedSpan(Box::new(FieldTy::Scalar(Scalar::U8)));
    let layout =
        StreamLayout::new(&[], &[], seq, &crate::decode::DecodeBudget::built().debit()).unwrap();
    let region = TestRegion::default();
    let error = build(&layout, &region, 1, 24, |mut root| {
        root.append(|child| leaf(child, 11))?;
        root.finish()
    })
    .err();
    assert_eq!(error, Some(BuildError::Construction(Error::Overflow)));
    assert_eq!(&*region.writes.borrow(), &[(32, vec![11])]);

    let shapes = [row(
        Width::U16,
        Body::Record(vec![field(FieldTy::FixedSpan(Box::new(FieldTy::Scalar(
            Scalar::Bool,
        ))))]),
    )];
    let recipes = compute(&shapes).unwrap();
    let layout = StreamLayout::new(
        &shapes,
        &recipes,
        FieldTy::Inline(TypeRef(0)),
        &crate::decode::DecodeBudget::built().debit(),
    )
    .unwrap();
    let error = build(&layout, &region, 2, 24, |mut root| {
        root.field(0, |mut child| {
            child.fixed_span(2, &[1, 2])?;
            child.finish()
        })?;
        root.finish()
    })
    .err();
    assert_eq!(error, Some(BuildError::Construction(Error::InvalidValue)));

    let text = StreamLayout::new(
        &[],
        &[],
        FieldTy::Text,
        &crate::decode::DecodeBudget::built().debit(),
    )
    .unwrap();
    let error = build(&text, &region, 3, 64, |mut root| {
        root.push(&[0xC0, 0x80])?;
        root.finish()
    })
    .err();
    assert_eq!(error, Some(BuildError::Construction(Error::InvalidValue)));
    assert_eq!(&*region.writes.borrow(), &[(32, vec![11])]);
    assert_eq!(region.freezes.get(), 0);
}

#[test]
fn admission_and_recipe_checks_precede_any_callback() {
    let j = FieldTy::Inline(TypeRef(0));
    let shapes = [row(
        Width::U16,
        Body::Variant(vec![
            Case {
                name: "End".into(),
                fields: vec![],
            },
            Case {
                name: "Live".into(),
                fields: vec![field(FieldTy::SeqSpan(Box::new(j.clone())))],
            },
            Case {
                name: "Hidden".into(),
                fields: vec![field(FieldTy::Link(TypeRef(0)))],
            },
        ]),
    )];
    let recipes = compute(&shapes).unwrap();
    assert!(matches!(
        StreamLayout::new(
            &shapes,
            &recipes,
            j.clone(),
            &crate::decode::DecodeBudget::built().debit()
        ),
        Err(Error::InvalidLayout)
    ));
    let shapes = [row(
        Width::U16,
        Body::Record(vec![field(FieldTy::SeqSpan(Box::new(j.clone())))]),
    )];
    let recipes = compute(&shapes).unwrap();
    let layout = StreamLayout::new(
        &shapes,
        &recipes,
        j,
        &crate::decode::DecodeBudget::built().debit(),
    )
    .unwrap();
    let region = TestRegion::default();
    let error = build(&layout, &region, 1, 65536, |_| panic!("width refusal")).err();
    assert_eq!(error, Some(BuildError::Construction(Error::Overflow)));
    assert!(region.admissions.borrow().is_empty());

    let layout = StreamLayout::new(
        &[],
        &[],
        FieldTy::Text,
        &crate::decode::DecodeBudget::built().debit(),
    )
    .unwrap();
    let error = build(&layout, &region, 1, u64::MAX, |_| {
        panic!("admission refusal")
    })
    .err();
    assert_eq!(error, Some(BuildError::Admission(u64::MAX)));
    assert_eq!(&*region.admissions.borrow(), &[(u64::MAX, u64::MAX, true)]);
    assert!(region.writes.borrow().is_empty());
}

#[test]
fn an_inline_text_is_written_only_after_the_whole_field_fits() {
    let shapes = [row(Width::U16, Body::Record(vec![field(FieldTy::Text)]))];
    let recipes = compute(&shapes).unwrap();
    let layout = StreamLayout::new(
        &shapes,
        &recipes,
        FieldTy::Inline(TypeRef(0)),
        &crate::decode::DecodeBudget::built().debit(),
    )
    .unwrap();
    let region = TestRegion::default();
    let send = |mut root: Frame<'_, '_, TestRegion>| {
        root.text_field(0, "é".as_bytes())?;
        root.finish()
    };
    assert_eq!(
        build(&layout, &region, 42, 3, send).err(),
        Some(BuildError::Construction(Error::Overflow))
    );
    assert!(region.writes.borrow().is_empty());
    let frozen = build(&layout, &region, 43, 4, send).unwrap().finish();
    let mut encoded = [0; 4];
    frozen.read(0, &mut encoded).unwrap();
    assert_eq!(encoded, [2, 0, 0xc3, 0xa9]);
    assert_eq!(frozen.read(4, &mut [0]), Err(Error::Bounds));
    assert!(region.refunds.borrow().is_empty());
}

#[test]
fn lookup_reads_only_completed_children_at_the_root_width() {
    for width in Width::ALL {
        let w = width.bytes();
        let nested = FieldTy::IndexedSpan(Box::new(FieldTy::Text));
        let shapes = [row(width, Body::Record(vec![field(nested)]))];
        let recipes = compute(&shapes).unwrap();
        let layout = StreamLayout::new(
            &shapes,
            &recipes,
            FieldTy::Inline(TypeRef(0)),
            &crate::decode::DecodeBudget::built().debit(),
        )
        .unwrap();
        let region = TestRegion::default();
        let mut saved = None;
        let emit_text = |bytes: &'static [u8]| {
            move |mut child: Frame<'_, '_, TestRegion>| {
                child.push(bytes)?;
                child.finish()
            }
        };
        build(&layout, &region, 42, 256, |mut root| {
            root.field(0, |mut seq| {
                assert!(seq.last_completed()?.is_none());
                seq.append(emit_text(b"one"))?;
                saved = seq.last_completed()?;
                seq.append(emit_text(b"longer"))?;
                seq.append(emit_text(b"x"))?;
                let reads = region.reads.get();
                assert!(seq.completed(3)?.is_none());
                let last = seq.last_completed()?.unwrap();
                assert_eq!(last.width(), w);
                assert_eq!(region.reads.get(), reads);
                let mut byte = [0];
                last.read(w, &mut byte)?;
                assert_eq!(byte, *b"x");
                let reads = region.reads.get();
                let middle = seq.completed(1)?.unwrap();
                assert_eq!(region.reads.get() - reads, 2);
                let mut text = [0; 6];
                middle.read(w, &mut text)?;
                assert_eq!(&text, b"longer");
                assert_eq!(middle.read(w + 5, &mut text[..2]), Err(Error::Bounds));
                seq.finish()
            })?;
            root.finish()
        })
        .unwrap()
        .finish_trim();
        let saved = saved.unwrap();
        let mut original = [0; 3];
        saved.read(w, &mut original).unwrap();
        assert_eq!(&original, b"one");
        assert_eq!(saved.read(u64::MAX, &mut original), Err(Error::Bounds));
    }
}

#[test]
fn a_published_child_remains_readable_after_trailer_overflow() {
    let seq = FieldTy::IndexedSpan(Box::new(FieldTy::Text));
    let layout =
        StreamLayout::new(&[], &[], seq, &crate::decode::DecodeBudget::built().debit()).unwrap();
    let region = TestRegion::default();
    let mut saved = None;
    let result = build(&layout, &region, 1, 25, |mut seq| {
        seq.append(|mut text| {
            text.push(b"a")?;
            text.finish()
        })?;
        saved = seq.last_completed()?;
        seq.finish()
    });
    assert_eq!(
        result.err(),
        Some(BuildError::Construction(Error::Overflow))
    );
    assert_eq!(region.freezes.get(), 0);
    let mut byte = [0];
    let saved = saved.unwrap();
    saved.read(8, &mut byte).unwrap();
    assert_eq!(byte, *b"a");
    assert_eq!(saved.read(9, &mut byte), Err(Error::Bounds));
}

#[test]
fn nested_publication_includes_its_index_table_and_excludes_the_next_sibling() {
    for width in Width::ALL {
        let nested = FieldTy::IndexedSpan(Box::new(FieldTy::Text));
        let children = FieldTy::SeqSpan(Box::new(FieldTy::Inline(TypeRef(1))));
        let other_width = if width == Width::U16 {
            Width::U64
        } else {
            Width::U16
        };
        let shapes = [
            row(width, Body::Record(vec![field(children)])),
            row(other_width, Body::Record(vec![field(nested)])),
        ];
        let recipes = compute(&shapes).unwrap();
        let layout = StreamLayout::new(
            &shapes,
            &recipes,
            FieldTy::Inline(TypeRef(0)),
            &crate::decode::DecodeBudget::built().debit(),
        )
        .unwrap();
        let region = TestRegion::default();
        let mut saved = None;
        let w = width.bytes();
        build(&layout, &region, 42, 256, |mut root| {
            root.field(0, |mut outer| {
                outer.append(|mut child| {
                    child.field(0, |mut inner| {
                        for value in [b"abc".as_slice(), b"defgh".as_slice()] {
                            inner.append(|mut text| {
                                text.push(value)?;
                                text.finish()
                            })?;
                        }
                        inner.finish()
                    })?;
                    child.finish()
                })?;
                let reads = region.reads.get();
                saved = outer.last_completed()?;
                assert_eq!(region.reads.get(), reads);
                outer.append(|mut child| {
                    child.field(0, |inner| inner.finish())?;
                    child.finish()
                })?;
                let reads = region.reads.get();
                let first = outer.completed(0)?.unwrap();
                assert_eq!(region.reads.get() - reads, 2);
                let end = 6 * w + 8;
                let mut offset = [0; 8];
                first.read(end - w, &mut offset[..w as usize])?;
                assert_eq!(u64::from_le_bytes(offset), w + 3);
                assert_eq!(first.read(end, &mut [0]), Err(Error::Bounds));
                outer.finish()
            })?;
            root.finish()
        })
        .unwrap()
        .finish();
        let first = saved.unwrap();
        assert_eq!(first.width(), w);
        let mut payload = [0; 5];
        first.read(4 * w + 3, &mut payload).unwrap();
        assert_eq!(&payload, b"defgh");
        assert_eq!(first.read(6 * w + 8, &mut [0]), Err(Error::Bounds));
        assert_eq!(region.admissions.borrow().len(), 1);
    }
}
