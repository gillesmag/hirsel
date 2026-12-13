use super::*;
use hirsel_core_ids::published::{Descriptor, Provider, Table, bind};
use std::fmt::Write;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

#[test]
fn repeated_tuple_alias_layout() {
    let mut source = String::from("type T0 = u64\n");
    for n in 1..=14 {
        writeln!(source, "type T{n} = (T{prev}, T{prev})", prev = n - 1).unwrap();
    }
    source.push_str("const SIZE: u64 = bytes[T14]\npub fn size() -> u64 { bytes[T14] }\n");
    let (index, modules) = crate::tests::program_inputs(&source);
    let mut p = Program::declare(&index, &modules);
    assert!(
        p.refusals.is_empty() && p.gaps.is_empty(),
        "{:?} {:?}",
        p.refusals,
        p.gaps
    );

    let expected_size = 8u64 << 14;
    let value = p
        .constants
        .iter()
        .find(|c| c.path.0.name == "SIZE")
        .unwrap()
        .value
        .unwrap();
    assert_eq!(value.data, crate::ConstData::Bits(expected_size));
    let f = p
        .fns
        .iter()
        .position(|f| f.path.0.name == "size" && f.path.package_is("app", "1"))
        .unwrap();
    let check = p.check_lower(f, &mut crate::Emitter::new());
    assert!(
        check.refusals.is_empty() && check.gaps.is_empty(),
        "{check:?}"
    );

    let decl = p.decls.iter().find(|d| d.path.0.name == "T14").unwrap();
    let DeclBody::Alias(ty) = decl.body else {
        panic!("T14 is an alias");
    };
    let mut shapes = vec![];
    let mut signatures = vec![];
    let mut source_signatures = crate::body::SourceSignatures::default();
    let mut pointees = vec![];
    let mut pointee_map = PointeeMap::default();
    let row = temporary_shapes(
        &p.decls,
        &mut p.types,
        &mut shapes,
        &mut ShapeNames::default(),
        &mut signatures,
        &mut pointees,
        &mut pointee_map,
        &mut source_signatures,
    )
    .shape(ty)
    .unwrap();
    assert_eq!(shapes.len(), 14);
    let recipes = compute(&shapes).unwrap();
    let hirsel_core_layout::Layout::Fixed(fixed) = &recipes[row.index()].layout else {
        panic!("T14 has fixed layout");
    };
    assert_eq!((fixed.size, fixed.align), (expected_size, 8));
}

struct Prefix {
    row: crate::TypeDecl,
    reads: Arc<AtomicUsize>,
}
impl Provider<crate::TypeDecl> for Prefix {
    fn row(&self, _: u32) -> std::io::Result<crate::TypeDecl> {
        self.reads.fetch_add(1, Ordering::Relaxed);
        Ok(self.row.clone())
    }
}
#[test]
fn recipes_skip_undemanded_published_prefix() {
    let (index, modules) = crate::tests::program_inputs("type Local { n: u64 }\n");
    let mut p = Program::declare(&index, &modules);
    assert!(p.refusals.is_empty(), "{:?}", p.refusals);
    let mut local = p
        .decls
        .iter()
        .find(|d| d.path.0.name == "Local")
        .unwrap()
        .clone();
    local.summary.recipe = None;
    let reads = Arc::new(AtomicUsize::new(0));
    let descriptor = Descriptor {
        namespace: hirsel_core_ids::ContentHash::of_bytes(b"layout-prefix-test"),
        table: 0,
        len: 128,
    };
    let prefix = Table::published(bind(
        descriptor,
        Arc::new(Prefix {
            row: local.clone(),
            reads: Arc::clone(&reads),
        }),
    ));
    p.decls = crate::Rows::overlay(Arc::new(prefix));
    p.decls.push(local);
    recipes(&mut p);
    assert_eq!(
        reads.load(Ordering::Relaxed),
        0,
        "unrelated library declarations were decoded"
    );
    let recipe = p.decls[128].summary.recipe.as_ref().unwrap();
    let hirsel_core_layout::Layout::Fixed(fixed) = &recipe.layout else {
        panic!("fixed u64 record")
    };
    assert_eq!((fixed.size, fixed.align), (8, 8));
}

#[test]
fn native_range_refusal_for_nested_and_generic_shapes() {
    for (source, owner, field) in [
        (
            "type Unrelated { a: u8 }\n\
             type Huge { x: (u8, Inline[u64, 2305843009213693951]) }\n",
            "Huge",
            "x",
        ),
        (
            "type Unrelated { a: u8 }\n\
             type Wrap[T] { a: u8, b: T }\n\
             type HugeGeneric { x: Wrap[Inline[u64, 2305843009213693951]] }\n",
            "HugeGeneric",
            "x",
        ),
    ] {
        let (index, modules) = crate::tests::program_inputs(source);
        let p = Program::declare(&index, &modules);
        assert!(
            p.refusals.is_empty() && p.gaps.is_empty(),
            "{owner}: {:?} {:?}",
            p.refusals,
            p.gaps
        );
        assert_eq!(
            p.resource_refusals.len(),
            1,
            "{owner}: expected PROG-6 resource refusal, got {:?}",
            p.resource_refusals
        );
        let decl = p.decls.iter().find(|d| d.path.0.name == owner).unwrap();
        let expected_site = decl.all_fields().find(|f| f.name == field).unwrap().site;
        let refusal = &p.resource_refusals[0];
        assert_eq!(refusal.site, expected_site, "{owner}: {refusal:?}");
        assert!(
            refusal.message.contains(owner) && refusal.message.contains(field),
            "{owner}: message should name owner and field, got {}",
            refusal.message
        );
        assert!(
            !refusal.message.contains('#'),
            "{owner}: message should not leak internal row name: {}",
            refusal.message
        );
    }
}

#[test]
fn nested_layout_failure_refuses_owning_field_not_unrelated_root_gap() {
    let (index, modules) = crate::tests::program_inputs(
        "type Unrelated { a: u8 }\n\
         type Bad { p: (Inline[u8, 18446744073709551615], u8) }\n",
    );
    let p = Program::declare(&index, &modules);
    assert!(p.gaps.is_empty(), "unexpected gaps: {:?}", p.gaps);
    assert_eq!(p.refusals.len(), 1, "refusals: {:?}", p.refusals);
    let bad = p.decls.iter().find(|d| d.path.0.name == "Bad").unwrap();
    let expected_site = bad.all_fields().find(|f| f.name == "p").unwrap().site;
    assert_eq!(p.refusals[0].rule, "OWN-2");
    assert_eq!(p.refusals[0].primary, expected_site);

    let (index, modules) = crate::tests::program_inputs(
        "type Unrelated { a: u8 }\n\
         type Pair[T] { a: T, b: u8 }\n\
         type BadVariant = First(p: u8) | Second(p: Pair[Inline[u8, 18446744073709551615]])\n",
    );
    let p = Program::declare(&index, &modules);
    assert!(p.gaps.is_empty(), "unexpected gaps: {:?}", p.gaps);
    assert_eq!(p.refusals.len(), 1, "refusals: {:?}", p.refusals);
    let variant = p
        .decls
        .iter()
        .find(|d| d.path.0.name == "BadVariant")
        .unwrap();
    let DeclBody::Variant(cases) = &variant.body else {
        panic!("BadVariant is a variant");
    };
    let expected_site = cases[1].fields[0].site;
    assert_eq!(p.refusals[0].rule, "OWN-2");
    assert_eq!(p.refusals[0].primary, expected_site);
}

#[test]
fn region_handles_keep_the_lexical_owner_across_calls_and_captures() {
    for (case, function) in [
        ("callable-region-take-result", "agreement"),
        ("callable-region-mut", "invoke"),
        ("scoped-view-structures", "region_view"),
    ] {
        let path = crate::tests::root()
            .join("cases/body")
            .join(format!("{case}.hirsel"));
        let source = std::fs::read_to_string(path).unwrap();
        let (index, modules) = crate::tests::program_inputs(&source);
        let program = Program::declare(&index, &modules);
        let index = program
            .fns
            .iter()
            .position(|f| f.path.package_is("app", "1") && f.path.0.name == function)
            .unwrap();
        let mut emitter = crate::Emitter::new();
        let checked = program.check_lower(index, &mut emitter);
        assert!(
            checked.function.is_some() && checked.refusals.is_empty() && checked.gaps.is_empty(),
            "{function}: {checked:?}"
        );
        emitter.seal();
        hirsel_core_ir::wf::module(&emitter.module).unwrap_or_else(|e| panic!("{function}: {e}"));
    }
}
