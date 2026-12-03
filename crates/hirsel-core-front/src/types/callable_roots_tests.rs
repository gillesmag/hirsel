use super::*;

#[test]
fn unchanged_callable_roots_do_not_reintern_composites() {
    struct Existing<'a>(&'a Types);
    impl TyRead for Existing<'_> {
        fn kind(&self, ty: TyId) -> &TyKind {
            self.0.kind(ty)
        }
        fn mk(&mut self, _: TyKind) -> TyId {
            panic!("unchanged root substitution must reuse the interned type")
        }
    }
    let mut t = Types::new();
    let region = t.intern(TyKind::Region(Root::Generic(0)));
    let anchored = t.intern(TyKind::Anchored(UNIT, region));
    let view = t.intern(TyKind::View(anchored));
    let array = t.intern(TyKind::Array(view, 2));
    let tuple = t.intern(TyKind::Tuple(vec![array, scalar(Scalar::U64)]));
    let nominal = t.intern(TyKind::Adt(DeclId(0), vec![tuple]));
    let nested = t.intern(TyKind::Fn(
        vec![(Mode::View, nominal)],
        tuple,
        Marks::NONE,
        Callable::Scoped,
    ));
    let outer = t.intern(TyKind::Fn(
        vec![(Mode::Mut, nested)],
        nominal,
        Marks::WAITS,
        Callable::Plain,
    ));
    let mut existing = Existing(&t);
    assert_eq!(bind_callable_roots(&mut existing, outer), outer);
    assert_eq!(
        open_callable_roots(&mut existing, outer, &[Some(region)]),
        outer
    );
}

#[test]
fn opening_a_callable_preserves_a_nested_binder() {
    let mut t = Types::new();
    let lexical = t.intern(TyKind::Region(Root::Parameter(0)));
    let inner = t.intern(TyKind::Region(Root::CallableParameter {
        depth: 0,
        index: 0,
    }));
    let a = t.intern(TyKind::Anchored(scalar(Scalar::U64), lexical));
    let b = t.intern(TyKind::Anchored(scalar(Scalar::U64), inner));
    let pair = t.intern(TyKind::Tuple(vec![a, b]));
    let nested = t.intern(TyKind::Fn(vec![], pair, Marks::NONE, Callable::Plain));
    let outer = t.intern(TyKind::Fn(vec![], nested, Marks::NONE, Callable::Plain));
    let closed = bind_callable_roots(&mut t, outer);
    let TyKind::Fn(_, nested, _, _) = t.kind(closed) else {
        unreachable!()
    };
    let nested = *nested;
    let actual = t.intern(TyKind::Region(Root::Local(99)));
    let opened = open_callable_roots(&mut t, nested, &[Some(actual)]);
    let TyKind::Fn(_, pair, _, _) = t.kind(opened) else {
        unreachable!()
    };
    let TyKind::Tuple(xs) = t.kind(*pair) else {
        unreachable!()
    };
    assert_eq!(
        t.kind(xs[0]),
        &TyKind::Anchored(scalar(Scalar::U64), actual)
    );
    assert_eq!(t.kind(xs[1]), &TyKind::Anchored(scalar(Scalar::U64), inner));
}
