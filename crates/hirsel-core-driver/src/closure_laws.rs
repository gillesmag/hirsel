//! Laws of an instance's identity: a type argument is its closure, so two rows are one
//! type exactly when their closures are equal, wherever and in whatever order they
//! were produced, and a closure imported into another module is the same type there.
use super::*;
use hirsel_core_ir::{Identity, InstanceId, Module, Scalar, SigId, TypeId};
use hirsel_core_layout::{Carried, FieldTy, Repr, TypeRef};
use std::collections::BTreeMap;

/// `source` as module `main` of an app over the bundled core and std.
fn check(source: &str, dir: &Path, driver: &mut Driver) -> Arc<CheckProduct> {
    let app = dir.join("app");
    std::fs::create_dir_all(&app).unwrap();
    std::fs::write(app.join("main.hirsel"), source).unwrap();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../core");
    let mut request = CheckRequest::program(&app, &root, &dir.join("store")).unwrap();
    request.entry = None;
    let product = driver.check(request, &mut Meter::new(false)).unwrap();
    assert!(
        product.accepted(),
        "{:?} {:?}",
        product.diagnostics,
        product.incomplete
    );
    product
}
/// Every instance `root` reaches, with its materialised module's IR hash.
fn snapshot(product: &CheckProduct, root: &str) -> BTreeMap<Identity, ContentHash> {
    let reached = product
        .reachable(&DefPath::from_full(root).unwrap(), 256)
        .unwrap();
    assert!(reached.accepted(), "{:?}", reached.instances);
    let mut scratch = vec![];
    reached
        .instances
        .as_ref()
        .unwrap()
        .iter()
        .map(|k| {
            let (_, hash) = reached.materialized.get(k).hashed_ir(&mut scratch).unwrap();
            (k.clone(), hash)
        })
        .collect()
}
fn row(module: &Module, name: impl Fn(&str) -> bool) -> TypeId {
    let names: Vec<_> = module.types.iter().map(|s| &s.name).collect();
    TypeId(
        module
            .types
            .iter()
            .position(|s| name(&s.name))
            .unwrap_or_else(|| panic!("no such row in {names:?}")) as u32,
    )
}
/// `closure` imported into a module that already numbers other rows: its root's
/// closure there.
fn imported(identity: &Identity, closure: &hirsel_core_ir::Closure) -> hirsel_core_ir::Closure {
    let mut module = Module::default();
    for i in 0..5 {
        let mut pad = module_pad();
        pad.name = format!("pad.{i}");
        module.types.push(hirsel_core_layout::Row::new(pad));
    }
    let instance = hirsel_core_front::import_instance(&mut module, identity, &[closure])
        .unwrap_or_else(|e| panic!("{e}"));
    let root = module.instances[instance.index()].arguments[0];
    module.closure(root)
}
fn module_pad() -> hirsel_core_ir::Shape {
    hirsel_core_ir::Shape {
        presentation: Default::default(),
        name: String::new(),
        repr: Repr::Own,
        carried: Carried::Nothing,
        body: hirsel_core_layout::Body::Record(vec![]),
        finalizer: None,
        clone: None,
        codec: None,
        key_codec: None,
        grant: 0,
        send: false,
        held: None,
    }
}

const FIELDS: &str = "resource type Guard[T] { d: u64, value: T } drop(t) { let _ = divide(t.d); }\n\
fn divide(d: u64) -> u64 { 100u64 / d }\n\
type Probe { value: u64 }\n\
type Outer { g: Guard[u64], p: Probe, b: Box[Probe], c: Option[char], s: String }\n\
fn keep[T](take x: T) -> T { x }\n\
fn root(take x: Outer) -> Outer { keep(take x) }\n";

/// Field sensitivity at both boundaries, and renumbering. Law: two rows that differ
/// in one layout-read field (grant, repr, carried, held, a hook's type argument, a
/// hook's `dest`, a holder's encoding, a niche-bearing field) are two types: their
/// closures' hashes differ, and so do the identities of the instance they argue;
/// and each closure, imported into a module that numbers its rows otherwise, is the
/// same closure there. Oracle: the rule that a closure is the type (ir.rs,
/// `Closure`), applied to rows that differ only where stated.
#[test]
fn closure_rows_differ_in_every_layout_field_and_import_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let product = check(
        FIELDS,
        dir.path(),
        &mut Driver::new(hirsel_compiler_id::IDENTITY),
    );
    let reached = product
        .reachable(&DefPath::from_full("local/app@1/main/root").unwrap(), 64)
        .unwrap();
    assert!(reached.accepted(), "{:?}", reached.instances);
    let keep = DefPath::from_full("local/app@1/main/keep").unwrap();
    let key = reached
        .instances
        .as_ref()
        .unwrap()
        .iter()
        .find(|k| k.definition == keep)
        .unwrap()
        .clone();
    let body = reached.materialized.get(&key);
    let base = body.ir().unwrap().clone();
    let instance = base.functions[body.function.index()].instance;
    let root = base.instances[instance.index()].arguments[0];
    let closure = base.closure(root);
    assert_eq!(base.identity(instance), key);
    assert_eq!(imported(&key, &closure), closure, "renumbered import");
    let probe = row(&base, |n| n.ends_with("Probe"));
    let guard = row(&base, |n| n.contains("Guard[u64]"));
    let option = row(&base, |n| n.contains("Option[char]"));
    let finalizer = base.types[guard.index()]
        .finalizer
        .expect("Guard's finalizer");
    type Edit = Box<dyn Fn(&mut Module)>;
    let edits: Vec<(&str, Edit)> = vec![
        (
            "grant (root)",
            Box::new(move |m| std::sync::Arc::make_mut(&mut m.types[root.index()]).grant += 64),
        ),
        (
            "grant (nested)",
            Box::new(move |m| std::sync::Arc::make_mut(&mut m.types[probe.index()]).grant += 64),
        ),
        (
            "repr",
            Box::new(move |m| {
                let r = &mut std::sync::Arc::make_mut(&mut m.types[probe.index()]).repr;
                *r = if *r == Repr::Own {
                    Repr::Region
                } else {
                    Repr::Own
                };
            }),
        ),
        (
            "carried",
            Box::new(move |m| {
                let c = &mut std::sync::Arc::make_mut(&mut m.types[probe.index()]).carried;
                *c = if *c == Carried::Address {
                    Carried::Nothing
                } else {
                    Carried::Address
                };
            }),
        ),
        (
            "held",
            Box::new(move |m| {
                let h = &mut std::sync::Arc::make_mut(&mut m.types[probe.index()]).held;
                *h = match h {
                    None => Some(FieldTy::Box(TypeRef(probe.0))),
                    Some(_) => None,
                };
            }),
        ),
        (
            "hook argument",
            Box::new(move |m| {
                let f = &m.functions[finalizer.0 as usize];
                m.instances[f.instance.index()].arguments[0] = probe;
            }),
        ),
        (
            "hook dest",
            Box::new(move |m| {
                let f = m.functions[finalizer.0 as usize].signature;
                let mut signature = m.signatures[f.index()].clone();
                signature.dest = match signature.dest {
                    None => Some(probe),
                    Some(_) => None,
                };
                m.signatures.push(signature);
                m.functions[finalizer.0 as usize].signature = SigId(m.signatures.len() as u32 - 1);
            }),
        ),
        (
            "holder",
            Box::new(move |m| {
                edit_field(m, root, |ty| match ty {
                    FieldTy::Box(t) => Some(FieldTy::RegionRef(*t)),
                    _ => None,
                })
            }),
        ),
        (
            "niche",
            Box::new(move |m| {
                edit_field(m, option, |ty| match ty {
                    FieldTy::Scalar(Scalar::Char) => Some(FieldTy::Scalar(Scalar::U32)),
                    _ => None,
                })
            }),
        ),
    ];
    for (field, edit) in edits {
        let mut module = base.clone();
        edit(&mut module);
        let edited = module.closure(root);
        assert_ne!(edited.hash, closure.hash, "{field}: closure hash");
        let identity = module.identity(instance);
        assert_ne!(identity, key, "{field}: identity");
        assert_eq!(imported(&identity, &edited), edited, "{field}: import");
    }
}
/// The first field of row `ty` that `edit` rewrites, rewritten.
fn edit_field(module: &mut Module, ty: TypeId, edit: impl Fn(&FieldTy) -> Option<FieldTy>) {
    let fields: Vec<&mut hirsel_core_layout::Field> =
        match &mut std::sync::Arc::make_mut(&mut module.types[ty.index()]).body {
            hirsel_core_layout::Body::Record(fields) => fields.iter_mut().collect(),
            hirsel_core_layout::Body::Variant(cases) => {
                cases.iter_mut().flat_map(|c| &mut c.fields).collect()
            }
        };
    for field in fields {
        if let Some(ty) = edit(&field.ty) {
            field.ty = ty;
            return;
        }
    }
    panic!("no field to edit");
}

/// Renumbering at the producer. Law: the instance a program argues with a type has
/// one identity however the program orders its declarations and whatever unrelated
/// rows lowering numbers first. Oracle: the two programs declare the same types.
#[test]
fn reordered_declarations_argue_the_same_identities() {
    let dir = tempfile::tempdir().unwrap();
    let first = check(
        FIELDS,
        dir.path(),
        &mut Driver::new(hirsel_compiler_id::IDENTITY),
    );
    let mut lines: Vec<_> = FIELDS.lines().collect();
    lines.reverse();
    let reordered = format!(
        "type Unrelated {{ a: u8, b: Option[u16] }}\nfn spare(x: Unrelated) -> u8 {{ x.a }}\n{}\n",
        lines.join("\n")
    );
    let other = tempfile::tempdir().unwrap();
    let second = check(
        &reordered,
        other.path(),
        &mut Driver::new(hirsel_compiler_id::IDENTITY),
    );
    let ids = |p: &CheckProduct| {
        snapshot(p, "local/app@1/main/root")
            .into_keys()
            .collect::<Vec<_>>()
    };
    assert_eq!(ids(&first), ids(&second));
}

/// `R[u64]`: a generic resource's finalizer is the instance of its own arguments.
/// Law: `Guard[u64]`'s finalizer is `Guard` at `u64`, in the module and in the
/// closure, and the build reaches that instance. Oracle: the source's `Guard[u64]`.
#[test]
fn a_generic_finalizer_binds_its_scalar_argument() {
    let dir = tempfile::tempdir().unwrap();
    let product = check(
        FIELDS,
        dir.path(),
        &mut Driver::new(hirsel_compiler_id::IDENTITY),
    );
    let reached = product
        .reachable(&DefPath::from_full("local/app@1/main/root").unwrap(), 64)
        .unwrap();
    assert!(reached.accepted(), "{:?}", reached.instances);
    let keep = DefPath::from_full("local/app@1/main/keep").unwrap();
    let keys = reached.instances.as_ref().unwrap();
    let key = keys.iter().find(|k| k.definition == keep).unwrap();
    let body = reached.materialized.get(key);
    let module = body.ir().unwrap();
    let guard = row(module, |n| n.contains("Guard[u64]"));
    let u64_row = row(module, |n| n == "u64");
    let finalizer = module.types[guard.index()].finalizer.unwrap();
    let instance: InstanceId = module.functions[finalizer.0 as usize].instance;
    assert_eq!(module.instances[instance.index()].arguments, [u64_row]);
    let closure = module.closure(guard);
    let hook = closure.rows[0].hooks[0].as_ref().unwrap();
    let [p] = hook.arguments[..] else {
        panic!("{:?}", hook.arguments)
    };
    assert_eq!(closure.rows[p as usize].shape.name, "u64");
    let expect = Identity {
        definition: DefPath::from_full("local/app@1/main/Guard").unwrap(),
        dictionaries: vec![],
        closures: vec![module.closure(u64_row).hash],
    };
    assert!(keys.contains(&expect), "{keys:?}");
}

/// PROG-5 and PROG-10. The template `hold[T]` uses `Guard[T]` with a finalizer,
/// but `root` only calls `hold[u64]`. Reached instances retain concrete rows.
#[test]
fn a_hook_at_a_rigid_parameter_is_not_reached() {
    let dir = tempfile::tempdir().unwrap();
    let source = "resource type Guard[T] { d: u64, value: T } drop(t) { let _ = divide(t.d); }\n\
fn divide(d: u64) -> u64 { 100u64 / d }\n\
fn hold[T](take g: Guard[T]) -> u64 { 1u64 }\n\
fn root(take g: Guard[u64]) -> u64 { hold(take g) }\n";
    let product = check(
        source,
        dir.path(),
        &mut Driver::new(hirsel_compiler_id::IDENTITY),
    );
    let reached = product
        .reachable(&DefPath::from_full("local/app@1/main/root").unwrap(), 64)
        .unwrap();
    assert!(reached.accepted(), "{:?}", reached.instances);
    let hold = DefPath::from_full("local/app@1/main/hold").unwrap();
    let template = product.definitions[&hold].ir().unwrap();
    let rigid = row(template, |name| {
        name.contains("Guard[") && name.contains('$')
    });
    assert!(template.types[rigid.index()].finalizer.is_some());

    let keys = reached.instances.as_ref().unwrap();
    let hold_instance = keys.iter().find(|key| key.definition == hold).unwrap();
    for key in keys {
        let body = reached.materialized.get(key);
        let module = body.ir().unwrap();
        let f = &module.functions[body.function.index()];
        let names = module.argument_names(&module.instances[f.instance.index()]);
        if key == hold_instance {
            assert_eq!(names, ["u64"]);
            let guard = row(module, |name| name.contains("Guard[u64]"));
            assert!(module.types[guard.index()].finalizer.is_some());
        }
        assert!(names.iter().all(|n| !n.contains('$')), "{key:?}: {names:?}");
        assert!(
            module.types.iter().all(|shape| !shape.name.contains('$')),
            "{key:?} retains a rigid type row"
        );
    }
}

const UNIVERSE: &str = "type Inner { a: u64 }\n\
type Outer { i: Inner, n: u64 }\n\
fn keep[T](take x: T) -> T { x }\n\
fn root(take x: Outer) -> u64 { let y = keep(take x); y.n }\n";

/// The retained universe (975). Law: in one resident driver, with product A
/// retained, a nested field edited at the same path builds B exactly as a fresh
/// driver does; then rebuilding A builds it exactly as fresh, and the retained A is
/// unchanged. Oracle: a fresh driver over a fresh store. Red if any closure, row or
/// instance memo outlived its request keyed by a name or a row number.
#[test]
fn a_resident_driver_builds_each_universe_like_a_fresh_one() {
    // Each fresh product is built on a thread of its own, so nothing the process
    // keeps per thread reaches it.
    let fresh = |source: &str| {
        let source = source.to_owned();
        std::thread::spawn(move || {
            let dir = tempfile::tempdir().unwrap();
            snapshot(
                &check(
                    &source,
                    dir.path(),
                    &mut Driver::new(hirsel_compiler_id::IDENTITY),
                ),
                "local/app@1/main/root",
            )
        })
        .join()
        .unwrap()
    };
    let edited = UNIVERSE.replace("{ a: u64 }", "{ a: u8 }");
    let (fresh_a, fresh_b) = (fresh(UNIVERSE), fresh(&edited));
    assert_ne!(
        fresh_a.keys().collect::<Vec<_>>(),
        fresh_b.keys().collect::<Vec<_>>()
    );
    let dir = tempfile::tempdir().unwrap();
    let mut driver = Driver::new(hirsel_compiler_id::IDENTITY);
    let a = check(UNIVERSE, dir.path(), &mut driver);
    assert_eq!(snapshot(&a, "local/app@1/main/root"), fresh_a, "A");
    let b = check(&edited, dir.path(), &mut driver);
    assert_eq!(snapshot(&b, "local/app@1/main/root"), fresh_b, "B after A");
    let again = check(UNIVERSE, dir.path(), &mut driver);
    assert_eq!(
        snapshot(&again, "local/app@1/main/root"),
        fresh_a,
        "A after B"
    );
    assert_eq!(snapshot(&a, "local/app@1/main/root"), fresh_a, "retained A");
    assert_eq!(snapshot(&b, "local/app@1/main/root"), fresh_b, "retained B");
}

#[test]
fn explicit_generic_calls_rebind_phantom_slots_in_resident_and_image_reach() {
    let dir = tempfile::tempdir().unwrap();
    let mut resident = Driver::new(hirsel_compiler_id::IDENTITY);
    let mut image = Driver::new(hirsel_compiler_id::IDENTITY);
    let mut previous = None;
    for actual in ["u8", "u16", "u8"] {
        let source =
            format!("fn tag[T]() -> u64 {{ 9 }}\nfn root() -> u64 {{ tag::[{actual}]() }}\n");
        let warm = check(&source, dir.path(), &mut resident);
        let cold_dir = tempfile::tempdir().unwrap();
        let cold = check(
            &source,
            cold_dir.path(),
            &mut Driver::new(hirsel_compiler_id::IDENTITY),
        );
        let mut request = CheckRequest::program(
            &dir.path().join("app"),
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../core"),
            &dir.path().join("image-store"),
        )
        .unwrap();
        request.entry = None;
        let published = image
            .check_with_product(
                request,
                &dir.path().join("products"),
                &mut Meter::new(false),
            )
            .unwrap();
        let root = "local/app@1/main/root";
        let expected = snapshot(&cold, root);
        assert_eq!(snapshot(&warm, root), expected);
        assert_eq!(snapshot(&published, root), expected);
        let tag = expected
            .keys()
            .find(|k| k.definition.0.name == "tag")
            .unwrap()
            .clone();
        assert_ne!(previous.replace(tag.clone()), Some(tag));
    }
}

#[test]
fn a_resident_recipe_reaches_added_and_removed_calls_like_a_fresh_walk() {
    let dir = tempfile::tempdir().unwrap();
    let mut driver = Driver::new(hirsel_compiler_id::IDENTITY);
    let entry = DefPath::from_full("local/app@1/main/root").unwrap();
    let mut record = None;
    let mut previous = None;
    for (body, bodies, reuse) in [
        ("1u64", 1, false),
        ("2u64", 1, true),
        ("leaf()", 2, false),
        ("leaf() + 2u64", 2, true),
        ("3u64", 1, false),
    ] {
        let source = format!("fn leaf() -> u64 {{ 9u64 }}\nfn root() -> u64 {{ {body} }}\n");
        let current = check(&source, dir.path(), &mut driver);
        let reached = current
            .reachable_recipe_record(&entry, 256, &mut record, None, false)
            .unwrap();
        let fresh_dir = tempfile::tempdir().unwrap();
        let fresh = check(
            &source,
            fresh_dir.path(),
            &mut Driver::new(hirsel_compiler_id::IDENTITY),
        );
        let fresh = fresh.reachable(&entry, 256).unwrap();
        assert!(reached.accepted() && fresh.accepted(), "{body}");
        assert_eq!(
            reached.instances.unwrap(),
            fresh.instances.unwrap(),
            "{body}"
        );
        assert_eq!(reached.bodies, bodies, "{body}");
        assert_eq!(reached.bodies, fresh.bodies, "{body}");
        assert_eq!(reached.declarations, fresh.declarations, "{body}");
        assert_eq!(reached.graph, fresh.graph, "{body}");
        let graph = reached.graph.unwrap();
        assert_eq!(
            previous.as_ref().is_some_and(|p| Arc::ptr_eq(p, &graph)),
            reuse,
            "{body}"
        );
        previous = Some(graph);
    }
}

const CODEC_TYPES: &str = "type Rec { a: u64, b: List[u8] }\n\
type In { a: u64 }\n\
type Out { i: In, b: u64 }\ntype Tree[T] { children: List[Tree[T]], value: T }\n";
const CODEC_BODIES: [&str; 8] = [
    "fn one(x: List[Rec]) -> u64 { 1u64 }\n",
    "fn two(m: Option[u8], x: List[Rec]) -> u64 { 2u64 }\n",
    "fn three(t: (u64, Rec), x: List[Rec], y: Option[Rec]) -> u64 { 3u64 }\n",
    "fn four(y: Option[Rec], x: List[Rec]) -> u64 { 4u64 }\n",
    "fn five(o: Out) -> u64 { 5u64 }\n",
    "fn six(o: Out) -> u64 { 6u64 }\n",
    "fn seven(i: In, o: Out) -> u64 { 7u64 }\n",
    "fn eight(m: Option[u8], x: List[u8]) -> u64 { let _: std.codec.Codec[Option[u8]] = std.codec.of(); let _: std.codec.Codec[List[u8]] = std.codec.of(); let _: std.codec.Codec[(u8, u64)] = std.codec.of(); 8u64 }\n",
];

/// A shared physical row must keep its shape, hooks and local operands when the
/// function is checked among other users of the row. Each function checked
/// alone supplies the reference, including its body-local template.
#[test]
fn shared_row_recipes_keep_the_body_local_shape() {
    let open = [
        "fn first[T](xs: List[T]) -> u64 { 1u64 }\n",
        "fn second[T](x: T, xs: List[T]) -> u64 { 2u64 }\n",
        "fn third[T: codec](xs: List[T]) -> u64 { let _: std.codec.Codec[List[T]] = std.codec.of(); 3u64 }\n",
        "fn fourth[U: codec, V](x: V, xs: List[U]) -> u64 { let _: std.codec.Codec[List[U]] = std.codec.of(); 4u64 }\n",
        "fn tree_a[T](tree: Tree[T]) -> u64 { 1u64 }\n",
        "fn tree_b[T](trees: List[Tree[T]], tree: Tree[T]) -> u64 { 2u64 }\n",
    ];
    let all = format!("{CODEC_TYPES}{}{}", CODEC_BODIES.concat(), open.concat());
    let dir = tempfile::tempdir().unwrap();
    let together = check(
        &all,
        dir.path(),
        &mut Driver::new(hirsel_compiler_id::IDENTITY),
    );
    let mut hooked = false;
    for body in CODEC_BODIES.into_iter().chain(open) {
        let name = body[3..].split(['[', '(']).next().unwrap();
        let path = DefPath::from_full(&format!("local/app@1/main/{name}")).unwrap();
        let alone_dir = tempfile::tempdir().unwrap();
        let alone = check(
            &format!("{CODEC_TYPES}{body}"),
            alone_dir.path(),
            &mut Driver::new(hirsel_compiler_id::IDENTITY),
        );
        let fresh = &alone.definitions[&path];
        let shared = &together.definitions[&path];
        hooked |= fresh.ir().unwrap().types.iter().any(|s| s.codec.is_some());
        assert_eq!(shared.ir().unwrap(), fresh.ir().unwrap(), "{name}");
        assert_eq!(
            encode(&shared.check.template).unwrap(),
            encode(&fresh.check.template).unwrap(),
            "template {name}"
        );
    }
    assert!(hooked, "fixture did not reach a codec hook");
}

/// One instance, two callers. Law: an instance's module is a function of its
/// identity, so `keep` at `List[String]` is one IR whether its argument row was
/// substituted from a generic caller's `List[T]` or built for a caller that names
/// `List[String]`. Oracle: both programs argue `keep` with the same type.
#[test]
fn a_substituted_argument_row_is_the_row_built_for_its_type() {
    const KEEP: &str = "fn keep[C](x: C) -> u64 { 1u64 }\n";
    let keep = DefPath::from_full("local/app@1/main/keep").unwrap();
    let instance = |caller: &str| {
        let dir = tempfile::tempdir().unwrap();
        let product = check(
            &format!("{KEEP}{caller}"),
            dir.path(),
            &mut Driver::new(hirsel_compiler_id::IDENTITY),
        );
        let mut kept: Vec<_> = snapshot(&product, "local/app@1/main/root")
            .into_iter()
            .filter(|(k, _)| k.definition == keep)
            .collect();
        assert_eq!(kept.len(), 1, "{kept:?}");
        kept.pop().unwrap()
    };
    let substituted = instance(
        "fn via[T](xs: List[T]) -> u64 { keep(xs) }\n\
fn root(xs: List[String]) -> u64 { via(xs) }\n",
    );
    let built = instance("fn root(xs: List[String]) -> u64 { keep(xs) }\n");
    assert_eq!(substituted, built);
}

fn option_view_program(dir: &Path) -> (Arc<CheckProduct>, DefPath) {
    let source = r#"
fn present(x: Option[Bytes]) -> bool { option.is_some(x) }
fn borrowed[T](x: Option[View[T]]) -> bool { option.is_some(x) }
fn accepts[T](x: T) -> bool { true }
fn absent(x: Option[View[Bytes]]) -> bool {
    if let Some(value) = x { return !accepts(value) }
    !borrowed(x)
}
fn main() -> Result[(), ()] { assert(!present(None) && absent(None)); Ok(()) }
"#;
    let app = dir.join("app");
    std::fs::create_dir(&app).unwrap();
    std::fs::write(app.join("main.hirsel"), source).unwrap();
    let libraries = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../core");
    let request = CheckRequest::program(&app, &libraries, &dir.join("store")).unwrap();
    let entry = request.entry.clone().unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    (product, entry)
}

#[test]
fn reachability_keeps_borrowed_and_owned_generic_arguments_distinct() {
    let dir = tempfile::tempdir().unwrap();
    let (product, entry) = option_view_program(dir.path());
    let reached = product.reachable(&entry, 256).unwrap();
    let predicate = DefPath::from_full("core@1/option/is_some").unwrap();
    let instances = reached.require().unwrap();
    let addresses = reached.materialized.addresses(instances, None).unwrap();
    let mut by_argument = BTreeMap::new();
    for key in instances.iter().filter(|key| key.definition == predicate) {
        let body = reached.materialized.get(key);
        let module = body.ir().unwrap();
        let function = &module.functions[body.function.index()];
        let argument = module.instances[function.instance.index()].arguments[0];
        by_argument.insert(module.type_name(argument), addresses[key]);
    }
    let bytes = "core@1/core/List[u8]";
    assert_ne!(
        by_argument[bytes],
        by_argument[format!("View[{bytes}]").as_str()]
    );
    assert_eq!(
        reached.address(&entry).unwrap(),
        addresses[&Identity::plain(entry)]
    );
}

#[test]
fn release_publication_binds_the_same_borrowed_option_as_development() {
    use crate::meter::trace;

    let dir = tempfile::tempdir().unwrap();
    let (product, entry) = option_view_program(dir.path());
    let mut options = crate::test_fixtures::native_options(
        hirsel_compiler_id::IDENTITY,
        Backend::Llvm,
        dir.path(),
    );
    options.codegen = hirsel_core_ids::CodegenProfile::Speed;
    let dev = product.reachable(&entry, 256).unwrap();
    let reached = product.reachable_recipe(&entry, &options).unwrap();
    let store = crate::code_store::CodeStore::new(dir.path().join("code"));
    trace::begin();
    let publication = product
        .publish_release(&entry, &reached, &options, &store, 0)
        .unwrap();
    let eager_units = trace::work("release assembly units");
    trace::finish();
    assert_eq!(
        publication.recipe.exports[0].address,
        dev.address(&entry).unwrap()
    );
    let place_store = crate::code_store::CodeStore::new(dir.path().join("place-code"));
    let place = product
        .publish_place_release(&entry, &reached, &options, &place_store, 0)
        .unwrap();
    assert_eq!(place.root(), publication.root());

    let recipe_store = crate::code_store::CodeStore::new(dir.path().join("recipe-code"));
    trace::begin();
    let (root, _) = product
        .publish_recipe(&entry, &reached, &options, &recipe_store, 0)
        .unwrap();
    let recipe_units = trace::work("release assembly units");
    trace::finish();
    assert!(eager_units > 1);
    assert_eq!(recipe_units, 1);
    assert_eq!(root, publication.root());
}

#[test]
fn shared_callable_body_is_independent_of_its_owners_codec_use() {
    let source = r#"
fn plain(a: Bytes, b: Bytes) -> Order {
    let cmp: fn(Bytes, Bytes) -> Order noalloc = list.compare_bytes
    cmp(a, b)
}
fn coded(a: Bytes, b: Bytes) -> Order {
    let _: std.codec.Codec[List[Bytes]] = std.codec.of_list()
    let cmp: fn(Bytes, Bytes) -> Order noalloc = list.compare_bytes
    cmp(a, b)
}
"#;
    let dir = tempfile::tempdir().unwrap();
    let product = check(
        source,
        dir.path(),
        &mut Driver::new(hirsel_compiler_id::IDENTITY),
    );
    let [plain, coded] = ["plain", "coded"].map(|name| {
        let path = DefPath::from_full(&format!("local/app@1/main/{name}")).unwrap();
        let module = product.definitions[&path].ir().unwrap();
        let index = module
            .functions
            .iter()
            .position(|f| {
                f.body.is_some()
                    && module.instances[f.instance.index()]
                        .definition
                        .0
                        .name
                        .starts_with("compare_bytes$callable[")
            })
            .expect("owner emits the comparison adapter");
        let root = hirsel_core_ir::FuncId(index as u32);
        let body = hirsel_core_ir::normal::encode_shared_callable(module, root);
        let slots: Vec<_> = body
            .slots
            .iter()
            .map(|slot| slot.identity(module).definition.to_string())
            .collect();
        assert_eq!(slots, ["core@1/list/compare_bytes"]);
        body.bytes
    });
    assert_eq!(plain, coded);
}

fn check_two_file_app(
    main_src: &str,
    helper_src: &str,
    dir: &Path,
    driver: &mut Driver,
) -> (Arc<CheckProduct>, DefPath) {
    let app = dir.join("app");
    std::fs::create_dir_all(&app).unwrap();
    std::fs::write(app.join("main.hirsel"), main_src).unwrap();
    std::fs::write(app.join("helper.hirsel"), helper_src).unwrap();
    let libraries = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../core");
    let request = CheckRequest::program(&app, &libraries, &dir.join("store")).unwrap();
    let entry = request.entry.clone().unwrap();
    let product = driver.check(request, &mut Meter::new(false)).unwrap();
    (product, entry)
}

/// Incremental recipe walk + durable-store release-table reuse across dev edits.
/// Law: with `finish_materialisation()` clearing decoded bodies and closures
/// between requests, warm edits reuse unchanged instances and release units while
/// producing the exact same reached closure and published Place recipe root as a
/// completely cold driver and cold store — including across body edits, generic
/// specialization changes, computed-constant edits, line shifts, pack-chunk
/// misses (deferred body materialization), and refusal/recovery.
#[test]
fn incremental_recipe_walk_and_place_publication_match_fresh_across_edits() {
    // DevRequest changes process-wide compiler mode and working-set ownership.
    const CHILD: &str = "HIRSEL_TEST_RECIPE_WALK_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let case = std::thread::current();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", case.name().unwrap(), "--nocapture"])
            .env(CHILD, "1")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "{stdout}{stderr}"
        );
        return;
    }
    let warm_dir = tempfile::tempdir().unwrap();
    let mut driver = Driver::new(hirsel_compiler_id::IDENTITY);
    let durable_store = crate::code_store::CodeStore::new(warm_dir.path().join("code"));
    let warm_options = crate::test_fixtures::native_options(
        hirsel_compiler_id::IDENTITY,
        Backend::Cranelift,
        warm_dir.path(),
    );

    let cold_publish = |main_src: &str, helper_src: &str| {
        let cold_dir = tempfile::tempdir().unwrap();
        let mut cold_driver = Driver::new(hirsel_compiler_id::IDENTITY);
        let (product, entry) =
            check_two_file_app(main_src, helper_src, cold_dir.path(), &mut cold_driver);
        assert!(product.accepted(), "{:?}", product.diagnostics);
        let options = crate::test_fixtures::native_options(
            hirsel_compiler_id::IDENTITY,
            Backend::Cranelift,
            cold_dir.path(),
        );
        let reached = product.reachable_recipe(&entry, &options).unwrap();
        let instances = reached.require().unwrap().to_vec();
        let store = crate::code_store::CodeStore::new(cold_dir.path().join("code"));
        let place = product
            .publish_place_release(&entry, &reached, &options, &store, 0)
            .unwrap();
        (instances, place.root())
    };

    let helper_base = r#"
pub fn tag[T]() -> u64 { 7u64 }
pub fn bump(x: u64) -> u64 { x + 1u64 }
pub fn scale(x: u64) -> u64 { x + main.LIMIT }
"#;
    let main_base = r#"
pub const LIMIT: u64 = 10u64
fn unchanged(x: u64) -> u64 { x + 1u64 }
fn main() -> Result[(), ()] {
    let v = unchanged(helper.bump(helper.scale(helper.tag::[u8]())))
    assert(v > 0u64)
    Ok(())
}
"#;
    let main_body_edit = main_base.replace("assert(v > 0u64)", "assert(v > 1u64)");
    let main_generic_edit = main_body_edit.replace("helper.tag::[u8]()", "helper.tag::[u16]()");
    let main_const_edit = main_generic_edit.replace("LIMIT: u64 = 10u64", "LIMIT: u64 = 42u64");
    let main_line_shift = format!("\n\n\n{main_const_edit}");
    let main_refused = "fn main() -> Result[(), ()] { let x: u64 = true; Ok(()) }\n";

    let shifted = format!("\n{helper_base}");
    let steps: [(&str, &str, &str, bool); 7] = [
        ("initial", main_base, helper_base, false),
        ("body edit", &main_body_edit, helper_base, true),
        ("generic edit", &main_generic_edit, helper_base, true),
        ("const edit", &main_const_edit, helper_base, true),
        ("line shift", &main_line_shift, helper_base, true),
        ("shift helper", &main_line_shift, &shifted, true),
        ("restore helper", &main_line_shift, helper_base, true),
    ];

    for (label, main_src, helper_src, expect_reuse) in steps {
        let (cold_instances, cold_root) = cold_publish(main_src, helper_src);
        let dev = crate::working_sets::DevRequest::begin();
        crate::meter::trace::begin();
        let (product, entry) =
            check_two_file_app(main_src, helper_src, warm_dir.path(), &mut driver);
        assert!(product.accepted(), "{label}: {:?}", product.diagnostics);
        let reached = product.reachable_recipe(&entry, &warm_options).unwrap();
        let warm_instances = reached.require().unwrap().to_vec();
        let recipe_hits = reached.materialized.recipe_table.len();
        let (warm_leaves, warm_outside) =
            crate::test_inputs::retained_test_closure(&product, &reached).unwrap();
        let warm_law_sites = reached.law_sites().unwrap();
        let place = product
            .publish_place_release(&entry, &reached, &warm_options, &durable_store, 0)
            .unwrap();
        let kept_units = crate::meter::trace::work("release units kept");
        let warm_root = place.root();
        drop(place);
        drop(reached);
        crate::working_sets::finish_materialisation();
        drop(dev);

        assert_eq!(warm_instances, cold_instances, "{label}: instances");
        assert_eq!(warm_root, cold_root, "{label}: place root");
        assert!(!warm_leaves.is_empty(), "{label}: retained test leaves");
        assert_eq!(warm_outside, None, "{label}: outside reason");
        assert!(warm_law_sites.is_empty(), "{label}: law sites");
        if expect_reuse {
            assert!(recipe_hits > 0, "{label}: expected recipe walk hits");
            assert!(kept_units > 0, "{label}: no release units kept");
        }
        if label == "restore helper" {
            assert!(crate::meter::trace::work("release units rebound") > 0);
        }
    }

    // Durable pack-chunk miss with warm RecipeWalk + ReleaseTable: forces
    // deferred body materialization (`materialize_from_walk`) for every skipped
    // instance, and the resulting recipe must still admit cleanly.
    let (cold_instances, cold_root) = cold_publish(&main_line_shift, helper_base);
    let fresh_store = crate::code_store::CodeStore::new(warm_dir.path().join("fresh-code"));
    {
        let dev = crate::working_sets::DevRequest::begin();
        let (product, entry) =
            check_two_file_app(&main_line_shift, helper_base, warm_dir.path(), &mut driver);
        let reached = product.reachable_recipe(&entry, &warm_options).unwrap();
        assert!(
            !reached.materialized.recipe_table.is_empty(),
            "pack-miss check must exercise deferred recipe_table entries"
        );
        let place = product
            .publish_place_release(&entry, &reached, &warm_options, &fresh_store, 0)
            .unwrap();
        assert_eq!(reached.require().unwrap(), cold_instances.as_slice());
        assert_eq!(place.root(), cold_root, "pack-miss root");
        let admitted = crate::code_admission::admit_local(
            warm_options.compiler,
            &fresh_store,
            place.root(),
            &crate::code_admission::limits::local_admission_limits(),
            &crate::code_admission::NativeSemantics,
        )
        .unwrap();
        assert_eq!(admitted.root(), cold_root);
        crate::working_sets::finish_materialisation();
        drop(dev);
    }

    // Refusal followed by recovery must keep warm == cold exact.
    {
        let dev = crate::working_sets::DevRequest::begin();
        let (bad, entry) =
            check_two_file_app(main_refused, helper_base, warm_dir.path(), &mut driver);
        let reached = bad.reachable_recipe(&entry, &warm_options).unwrap();
        assert!(!reached.accepted(), "broken edit must be refused");
        crate::working_sets::finish_materialisation();
        drop(dev);
    }
    {
        let (cold_instances, cold_root) = cold_publish(main_base, helper_base);
        let dev = crate::working_sets::DevRequest::begin();
        let (product, entry) =
            check_two_file_app(main_base, helper_base, warm_dir.path(), &mut driver);
        assert!(product.accepted(), "recovery: {:?}", product.diagnostics);
        let reached = product.reachable_recipe(&entry, &warm_options).unwrap();
        let place = product
            .publish_place_release(&entry, &reached, &warm_options, &durable_store, 0)
            .unwrap();
        assert_eq!(reached.require().unwrap(), cold_instances.as_slice());
        assert_eq!(place.root(), cold_root, "recovery root");
        crate::working_sets::finish_materialisation();
        drop(dev);
    }
}

/// Regression law for warm-store second-pass reuse (`instances.rs` `pass_row` / `law_sites`):
/// when a second recipe walk reuses a prior `RecipeWalk` so reached instances live in
/// `recipe_table` rather than `rows`, both `retained_test_closure` and `Reachable::law_sites`
/// must succeed and match a cold walk exactly (both on an unchanged second pass and across edits).
#[test]
fn warm_recipe_walk_retained_test_closure_and_law_sites_match_cold() {
    let dir = tempfile::tempdir().unwrap();
    let mut driver = Driver::new(hirsel_compiler_id::IDENTITY);
    let entry = DefPath::from_full("local/app@1/main/law_test").unwrap();
    let base = r#"
fn id[T](take x: T) -> T { x }
fn holds(n: u64) -> Result[(), String] {
    if id(n) == n { Ok(()) } else { Error("mismatch") }
}

fn law_test() -> bool {
    let mut cfg = std.prop.config()
    cfg.cases = 4
    match std.prop.check(cfg, std.prop.u64_in(0, 10), holds) {
        Ok(()) => true,
        Error(_) => false,
    }
}
"#;
    let edited = base.replace("cfg.cases = 4", "cfg.cases = 8");
    let mut record = None;

    for (label, source, expect_all_hits, expect_some_hits) in [
        ("cold pass 1", base, false, false),
        ("warm unchanged pass 2", base, true, true),
        ("warm edited pass 3", edited.as_str(), false, true),
    ] {
        let product = check(source, dir.path(), &mut driver);
        let reached = product
            .reachable_recipe_record(&entry, 1024, &mut record, None, false)
            .unwrap();
        assert!(reached.accepted(), "{label}: {:?}", reached.instances);
        let total = reached.require().unwrap().len();
        let hits = reached.materialized.recipe_table.len();
        if expect_all_hits {
            assert_eq!(
                hits, total,
                "{label}: every unchanged instance should hit recipe_table"
            );
            assert_eq!(
                reached.materialized.rows_len(),
                0,
                "{label}: unchanged second pass should not materialize into rows"
            );
        } else if expect_some_hits {
            assert!(
                hits > 0 && hits < total,
                "{label}: expected partial recipe_table reuse ({hits}/{total})"
            );
        }
        let warm_closure = crate::test_inputs::retained_test_closure(&product, &reached).unwrap();
        let warm_laws = reached.law_sites().unwrap();
        assert!(
            !warm_laws.is_empty(),
            "{label}: expected prop.check law site"
        );

        let cold_dir = tempfile::tempdir().unwrap();
        let cold_product = check(
            source,
            cold_dir.path(),
            &mut Driver::new(hirsel_compiler_id::IDENTITY),
        );
        let cold_reached = cold_product.reachable(&entry, 1024).unwrap();
        let cold_closure =
            crate::test_inputs::retained_test_closure(&cold_product, &cold_reached).unwrap();
        let cold_laws = cold_reached.law_sites().unwrap();

        assert_eq!(warm_closure, cold_closure, "{label}: retained_test_closure");
        assert_eq!(warm_laws, cold_laws, "{label}: law_sites");
    }
}
