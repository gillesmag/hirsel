// Code addresses and revisions (PROG-9, PROG-10),
// on the code-revision-review-1040 corpus. Laws:
// - L1 sensitivity: a pair whose exits differ has different revisions
//   (s01, s03, s04, s51; d1 an edge out of an instance that carries a
//   dictionary). Oracle: the executables' exits, run here.
// - L2 invariance: an edit the language defines as non-semantic leaves the
//   revision equal (c01-c06: local name, parameter name, unreached item,
//   comment, item order, grouping; l1 lines above, l2 re-indent). Oracle: the language
//   rules, and equal exits.
// - L4 reach: an edit to an item main does not reach leaves it equal (c03,
//   r1); an edit inside the reach changes it (s03, s04).
// - L6 configuration: a root limit alone leaves it equal (s45), as does coverage on A.
// - Engines: Cranelift, LLVM dev and LLVM release give one revision for every
//   corpus program. Oracle: the definition has no engine input.
// - Determinism: a primed store (the other side built first, then a repeat)
//   gives a fresh store's revision, whatever was materialised or numbered.
// - Debug map (docs/debug-bundle.md, "Nothing reaches serving"): two programs
//   that differ in a local's name alone have different debug maps, one
//   revision, one module assembled into the entry's object and one module
//   hash in its object key. Bug: the debug map is folded into the code
//   address, reaches an emitted object, or names an object's debug symbol
//   through its key. Oracle: the language rule that a local's name is not
//   code (c01), and the two names.
// - Debug tables: a bundle read back from its bytes names each statement of
//   a function by its source text, and each binding by its name, type, the
//   value that holds it and the instructions it is bound at. Bug: a pass
//   that renumbers values or joins units leaves a debug row behind. Oracle:
//   the fixture's text, read by hand.
// - Described (PROG-9 `code.revision`): a program prints the revisions of
//   the functions it describes. An edit to f changes f's and leaves g's
//   equal; a primed store prints a fresh store's bytes; Cranelift, LLVM dev
//   and LLVM release print the same bytes (L3); a build over an imaged core
//   prints a source core's (L5). Oracle: the definition (f's edit is inside
//   f's reach and outside g's; no engine or image input).

/// How a side's std is given: none, the tree's, or the tree's with one edit.
#[derive(Clone, Copy)]
enum Std {
    None,
    Tree,
    Edit(&'static str, &'static str, &'static str),
}
#[derive(Clone, Copy, PartialEq, Debug)]
enum Revision {
    Differ,
    Equal,
}
struct RevisionCase {
    name: &'static str,
    a: &'static str,
    b: &'static str,
    std: (Std, Std),
    expect: Revision,
}
const WRAP_I64: &str = "pub fn main() -> Result[(), Exit] { if entry() == -1 { Ok(()) } else { Error(Exit(status: 1)) } }\n";
const WRAP_7: &str = "pub fn main() -> Result[(), Exit] { if entry() == 7 { Ok(()) } else { Error(Exit(status: 1)) } }\n";
const WRAP_8: &str = "pub fn main() -> Result[(), Exit] { if entry() == 8 { Ok(()) } else { Error(Exit(status: 1)) } }\n";
const WRAP_1002: &str = "pub fn main() -> Result[(), Exit] { if entry(1) == 1002 { Ok(()) } else { Error(Exit(status: 1)) } }\n";
const LINES: &str =
    "fn entry(x: u64) -> u64 {\n    let xs = [1u64, 2u64, 3u64];\n    xs[x] + x * 1000u64\n}\n";
const S45: &str = "fn entry() -> u64 { let mut xs: List[u64] = list.new(); match list.try_reserve(mut xs, 1) { Ok(()) => 7, Error(_) => 8 } }\n";

const GENERATED_CLOSURE: &str =
    "fn entry() -> u64 { let x = 7u64; let f = fn(n: u64) -> u64 { n }; f(x) }\n";

#[test]
fn generated_names_and_revisions_ignore_parentheses() {
    let observe = |source: &str| {
        let dir = tempfile::tempdir().unwrap();
        let product = record_check(
            &format!("{source}{WRAP_7}"),
            &core_sources(),
            dir.path(),
            "store",
        );
        let entry = DefPath::from_full("app@1/main/main").unwrap();
        let reached = product.reachable(&entry, 256).unwrap();
        let identity = Identity::plain(DefPath::from_full("app@1/main/entry").unwrap());
        let module = materialized(&reached).get(&identity).ir().unwrap();
        (closure_names(module), reached.address(&entry).unwrap())
    };
    let a = observe(GENERATED_CLOSURE);
    let b = observe(&GENERATED_CLOSURE.replace("7u64", "(7u64)"));
    assert_eq!(a.0, b.0, "grouping leaves the generated name equal");
    assert_eq!(a.1, b.1, "grouping leaves the code address equal");
    assert_eq!(a.0, ["entry$closure0"]);

    let earlier = GENERATED_CLOSURE.replace("let f =", "let first = fn() -> u64 { 3 }; let f =");
    let earlier = earlier.replace("f(x)", "first() + f(x)");
    let control = observe(&earlier);
    assert_eq!(control.0, ["entry$closure0", "entry$closure1"]);
    assert_ne!(control.1, a.1, "the earlier closure adds executable code");
}

fn closure_names(module: &Module) -> Vec<String> {
    module
        .functions
        .iter()
        .filter(|f| f.body.is_some())
        .map(|f| &module.instances[f.instance.index()].definition.0.name)
        .filter(|name| name.contains("$closure") && !name.contains("$callable"))
        .cloned()
        .collect()
}

#[test]
fn generated_names_survive_lowering_again_and_specialization() {
    const APP: &str = "fn pass[T: plain](x: T) -> T { let f = fn(y: T) -> T { copy y }; f(x) }\n\
        fn entry() -> u64 { if pass(true) { pass(7u64) } else { 0u64 } }\n";
    let dir = tempfile::tempdir().unwrap();
    let app = format!("{APP}{WRAP_7}");
    let product = record_check(&app, &core_sources(), dir.path(), "store");
    let main = DefPath::from_full("app@1/main/main").unwrap();
    let reached = product.reachable(&main, 256).unwrap();
    let pass = DefPath::from_full("app@1/main/pass").unwrap();
    let instances: Vec<_> = reached
        .require()
        .unwrap()
        .iter()
        .filter(|i| i.definition == pass)
        .collect();
    assert_eq!(
        instances.len(),
        2,
        "main reaches both pass[bool] and pass[u64]"
    );
    assert_ne!(instances[0].closures, instances[1].closures);
    for instance in instances {
        let module = materialized(&reached).get(instance).ir().unwrap();
        assert_eq!(closure_names(module), ["pass$closure0"]);
    }

    // Lower the same definition twice into one emitter, as opposed to reusing
    // its checked body from the driver's store.
    let request = crate::tests::request(APP, dir.path());
    let mut symbols = hirsel_core_syntax::Symbols::default();
    let parsed = request.inputs.packages[0]
        .read(&mut symbols, request.inputs.has_std())
        .unwrap()
        .pop()
        .unwrap();
    assert!(parsed.parsed.diagnostics.is_empty());
    let mut index = hirsel_core_resolve::NameIndex::new(Arc::new(symbols));
    index.add_manifests(&request.inputs.packages).unwrap();
    let input = hirsel_core_front::ModuleInput {
        id: index.module(&parsed.module).unwrap(),
        source: index.add_source(),
        syntax: parsed.parsed.syntax.into(),
    };
    for (i, item) in input.syntax.items().enumerate() {
        index.index_item(input.id, input.source, i as u32, item);
    }
    let inputs = [input];
    let program = hirsel_core_front::Program::declare(&index, &inputs);
    let mut emitter = hirsel_core_front::Emitter::new();
    let f = program.function_id(&pass).unwrap();
    let first = program.check_lower(f, &mut emitter);
    let second = program.check_lower(f, &mut emitter);
    for check in [&first, &second] {
        assert!(
            check.refusals.is_empty() && check.gaps.is_empty(),
            "{check:?}"
        );
        assert!(check.function.is_some());
    }
    assert_eq!(first.function, second.function);
    assert_eq!(closure_names(&emitter.module), ["pass$closure0"]);
}

const OWN_LAYOUT: &str = r#"
type Key: key + ordered { a: u8, b: u64, c: u16 }
const FIRST: Key = Key(a: 5, b: 0x0102030405060708, c: 0x090a)

pub fn main() -> Result[(), Exit] {
    let mut first = FIRST
    first.a = 5
    let next = Key(a: 6, b: 0, c: 0)
    if first < next && first.b == 0x0102030405060708 && first.c == 0x090a {
        Ok(())
    } else {
        Error(Exit(status: 1))
    }
}
"#;

#[test]
fn own_layout_is_resolved_after_the_body_hash() {
    use hirsel_core_ir::{Inst, LayoutQuery, Static};
    use hirsel_core_layout::Layout;

    let dir = tempfile::tempdir().unwrap();
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(
            revision_request(OWN_LAYOUT, None, dir.path()),
            &mut Meter::new(false),
        )
        .unwrap();
    assert!(
        product.accepted(),
        "{:?} {:?}",
        product.diagnostics,
        product.incomplete
    );
    let reached = product.reachable(&entry, 65_536).unwrap();
    assert!(reached.accepted());
    let instance = reached
        .instances
        .as_ref()
        .unwrap()
        .iter()
        .find(|i| i.definition == entry)
        .unwrap();
    let instance = materialized(&reached).get(instance);
    let module = instance.ir().unwrap();
    let body_hash = || hirsel_core_ir::normal::encode(module, instance.function).hash();
    let saved = body_hash();
    let mut layouts = hirsel_core_layout::compute(&module.types).unwrap();
    let (ty, data) = module
        .statics
        .iter()
        .find_map(|s| match s {
            Static::Aggregate { ty, .. } => Some((*ty, s)),
            _ => None,
        })
        .expect("checked aggregate");
    let body = module
        .functions
        .iter()
        .find_map(|f| f.body.as_ref())
        .unwrap();
    let size = body
        .insts
        .iter()
        .find_map(|i| match i {
            Inst::LayoutConst {
                result,
                query: LayoutQuery::HeldSize(row),
            } if *row == ty => Some(*result),
            _ => None,
        })
        .expect("checked copy uses its type's size");
    for (size_bytes, offsets, expected) in [
        (
            24,
            vec![0, 8, 16],
            vec![
                5, 0, 0, 0, 0, 0, 0, 0, 8, 7, 6, 5, 4, 3, 2, 1, 10, 9, 0, 0, 0, 0, 0, 0,
            ],
        ),
        (
            16,
            vec![10, 0, 8],
            vec![8, 7, 6, 5, 4, 3, 2, 1, 10, 9, 5, 0, 0, 0, 0, 0],
        ),
    ] {
        let Layout::Fixed(layout) = &mut std::sync::Arc::make_mut(&mut layouts[ty.index()]).layout
        else {
            unreachable!()
        };
        layout.size = size_bytes;
        layout.offsets = vec![offsets];
        assert_eq!(data.native(&module.types, &layouts), (8, expected.into()));
        let native =
            hirsel_core_ir::native_layout::resolve(std::borrow::Cow::Borrowed(module), &layouts);
        assert!(
            native
                .functions
                .iter()
                .filter_map(|f| f.body.as_ref())
                .any(|b| {
                    b.insts.contains(&Inst::Const {
                        result: size,
                        bits: size_bytes,
                    })
                })
        );
        assert_eq!(body_hash(), saved);
    }
}

fn revision_cases() -> Vec<RevisionCase> {
    let s = |name, a: &str, b: &str, wrap: &str, expect| RevisionCase {
        name,
        a: format!("{a}{wrap}").leak(),
        b: format!("{b}{wrap}").leak(),
        std: (Std::None, Std::None),
        expect,
    };
    const OPAQUE: &str = "fn f(x: u64) -> u64 { x + 7 }\n\
        fn same[F](a: StaticFn[F], b: StaticFn[F]) -> bool { code.identity(a) == code.identity(b) }\n\
        fn entry() -> u64 { if same(code.describe(f), code.describe(f)) { 7 } else { 0 } }\n";
    use Revision::*;
    vec![
        s("s01 newline subtraction", "fn entry() -> i64 { 1i64 - 2 }\n", "fn entry() -> i64 { 1i64\n - 2 }\n", WRAP_I64, Differ),
        s("s02 reached assert", "fn entry() -> u64 { assert(1u64 < 2u64); 7 }\n", "fn entry() -> u64 { assert(1u64 < 2u64); 8 }\n", WRAP_7, Differ),
        s("s05 reached limited loop", "fn entry() -> u64 { let mut i: u64 = 0; while i < 7u64 limit 9u64 { i += 1 }; i }\n", "fn entry() -> u64 { let mut i: u64 = 0; while i < 8u64 limit 9u64 { i += 1 }; i }\n", WRAP_7, Differ),
        s("s03 direct call", "fn helper() -> u64 { 7 }\nfn entry() -> u64 { helper() }\n", "fn helper() -> u64 { 8 }\nfn entry() -> u64 { helper() }\n", WRAP_7, Differ),
        s(
            "s04 transitive call",
            "fn leaf() -> u64 { 7 }\nfn helper() -> u64 { leaf() }\nfn entry() -> u64 { helper() }\n",
            "fn leaf() -> u64 { 8 }\nfn helper() -> u64 { leaf() }\nfn entry() -> u64 { helper() }\n",
            WRAP_7,
            Differ,
        ),
        RevisionCase {
            name: "s51 builtin codec maker",
            a: format!("fn entry() -> u64 {{ let c: std.codec.Codec[u64] = std.codec.of(); std.codec.least(c) }}\n{WRAP_8}").leak(),
            b: format!("fn entry() -> u64 {{ let c: std.codec.Codec[u64] = std.codec.of(); std.codec.least(c) }}\n{WRAP_8}").leak(),
            std: (
                Std::Tree,
                Std::Edit(
                    "codec.hirsel",
                    "code.describe(describe_u64),\n        8,",
                    "code.describe(describe_u64),\n        9,",
                ),
            ),
            expect: Differ,
        },
        s("i1 opaque code.identity ignores an unreached edit",
          &format!("{OPAQUE}fn spare() -> u64 {{ 1 }}\n"),
          &format!("{OPAQUE}fn spare() -> u64 {{ 2 }}\n"), WRAP_7, Equal),
        s("i2 opaque code.identity ignores an unreached addition",
          OPAQUE, &format!("{OPAQUE}fn spare() -> u64 {{ 1 }}\n"), WRAP_7, Equal),
        s("c01 local rename", "fn entry() -> u64 { let n = 7u64; n }\n", "fn entry() -> u64 { let z = 7u64; z }\n", WRAP_7, Equal),
        s(
            "c02 parameter rename",
            "fn helper(n: u64) -> u64 { n }\nfn entry() -> u64 { helper(7) }\n",
            "fn helper(z: u64) -> u64 { z }\nfn entry() -> u64 { helper(7) }\n",
            WRAP_7,
            Equal,
        ),
        s("c03 unreached addition", "fn entry() -> u64 { 7 }\n", "fn spare() -> u64 { 9 }\nfn entry() -> u64 { 7 }\n", WRAP_7, Equal),
        s("c04 comment", "fn entry() -> u64 { 7 }\n", "fn entry() -> u64 { // ordinary\n7 }\n", WRAP_7, Equal),
        s(
            "c05 item order",
            "fn helper() -> u64 { 7 }\nfn entry() -> u64 { helper() }\n",
            "fn entry() -> u64 { helper() }\nfn helper() -> u64 { 7 }\n",
            WRAP_7,
            Equal,
        ),
        s(
            "c06 grouping before a closure",
            GENERATED_CLOSURE,
            &GENERATED_CLOSURE.replace("7u64", "(7u64)"),
            WRAP_7,
            Equal,
        ),
        s("l1 lines above", LINES, &format!("// a\n// b\n\n\n{LINES}"), WRAP_1002, Equal),
        s("l2 re-indent", LINES, &LINES.replace("    ", "        "), WRAP_1002, Equal),
        // The callee is reached only through an instance that carries a
        // dictionary (`via[u64]`, constraint `plain`), so the edge that
        // carries the edit leaves that instance.
        s(
            "d1 call out of a constrained instance",
            "fn helper() -> u64 { 7 }\nfn via[T: plain](take x: T) -> u64 { helper() }\nfn entry() -> u64 { via(1u64) }\n",
            "fn helper() -> u64 { 8 }\nfn via[T: plain](take x: T) -> u64 { helper() }\nfn entry() -> u64 { via(1u64) }\n",
            WRAP_7,
            Differ,
        ),
        s(
            "r1 unreached edit",
            "fn spare() -> u64 { 9 }\nfn entry() -> u64 { 7 }\n",
            "fn spare() -> u64 { 8 }\nfn entry() -> u64 { 7 }\n",
            WRAP_7,
            Equal,
        ),
    ]
}

/// The check request of `app` in `dir`, with std from `std` when given.
fn revision_request(app: &str, std: Option<&Path>, dir: &Path) -> CheckRequest {
    let mut request = record_request(app, &core_sources(), dir, "store");
    if let Some(std) = std {
        let manifest = PackageManifest::mapped(
            std,
            package("std"),
            hirsel_config_schema::std_sources(std).unwrap(),
            false,
            vec![package("core")],
        );
        request.inputs.packages[0].dependencies.push(package("std"));
        request.inputs.packages.push(manifest);
    }
    request
}
/// A build configuration: backend, optimisation, root limit.
type Config = (Backend, bool, u64);
const CRANELIFT: Config = (Backend::Cranelift, false, 1_048_576);
/// An emission switch a build turns on (`docs/coverage.md`, "The switch").
#[derive(Clone, Copy, PartialEq)]
enum Switch {
    None,
    /// Coverage of the app package.
    Coverage,
    /// Law observation, with its witness and reach hooks.
    Observed,
}
/// Check and build `app` in `dir` (its stores primed by whatever was built
/// there before) with `switch` on; the entry's revision and the executable's
/// exit.
fn revision_build(
    app: &str,
    std: Option<&Path>,
    dir: &Path,
    (backend, optimize, root_limit): Config,
    switch: Switch,
) -> (ContentHash, Option<i32>) {
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(revision_request(app, std, dir), &mut Meter::new(false))
        .unwrap();
    assert!(
        product.accepted(),
        "{:?} {:?}",
        product.diagnostics,
        product.incomplete
    );
    let options = configured(native_options(backend, dir), |configured_options| {
        configured_options.codegen = hirsel_core_ids::CodegenProfile::native_default(optimize);
        configured_options.root_limit = root_limit;
        configured_options.coverage = (switch == Switch::Coverage).then(|| [package("app")].into());
    });
    let options = match switch {
        Switch::Observed => configured(options, |configured_options| {
            configured_options.recording = true;
            configured_options.runtime = env_record_runtime();
        }),
        _ => options,
    };
    let built = product
        .build(&DefPath::from_full("app@1/main/main").unwrap(), &options)
        .unwrap();
    let exit = Command::new(&built.executable).status().unwrap().code();
    assert_eq!(built.revision, hirsel_core_ir::code_revision(built.address));
    (built.address, exit)
}
/// The std directory of a side: the tree's, or a copy under `dir` with one edit.
fn revision_std(std: Std, dir: &Path, side: &str) -> Option<PathBuf> {
    let tree = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../core/std");
    match std {
        Std::None => None,
        Std::Tree => Some(tree),
        Std::Edit(file, from, to) => {
            let copy = dir.join(format!("std-{side}"));
            copy_tree(&tree, &copy);
            let text = std::fs::read_to_string(copy.join(file)).unwrap();
            assert_eq!(text.matches(from).count(), 1, "the std edit names one site");
            std::fs::write(copy.join(file), text.replace(from, to)).unwrap();
            Some(copy)
        }
    }
}

#[test]
#[ignore = "explicit native integration target"]
fn revision_admits_same_basename_in_distinct_modules() {
    let dir = tempfile::tempdir().unwrap();
    let app = "pub fn main() -> Result[(), Exit] {
        if left.value(2) == 7 && shared.value(2) == 8 { Ok(()) }
        else { Error(Exit(status: 1)) }
    }";
    let mut request = source_request(app, dir.path());
    // An explicit manifest can mount its generated adapter under a module
    // whose name differs from the source basename. Both bodies must link.
    for (folder, module, body) in [
        ("adapter", "left", "pub fn value(n: u64) -> u64 { n + 5 }"),
        ("library", "shared", "pub fn value(n: u64) -> u64 { n * 4 }"),
    ] {
        let folder = dir.path().join(folder);
        std::fs::create_dir(&folder).unwrap();
        let file = folder.join("shared.hirsel");
        std::fs::write(&file, body).unwrap();
        request.inputs.packages[0]
            .sources
            .push(hirsel_core_resolve::ModuleSource {
                package_path: None,
                file,
                modules: vec![module.into()],
                signatures: false,
                foreign: None,
                captured: None,
            });
    }
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let options = native_options(Backend::Cranelift, dir.path());
    let code = crate::code_store::CodeStore::new(dir.path().join("code"));
    let reached = product.reachable(&entry, options.instance_limit).unwrap();
    let built = product
        .publish_release(
            &entry,
            &reached,
            &options,
            &code,
            hirsel_core_ids::launch::DEFAULT_N_PLACE,
        )
        .unwrap()
        .assemble(&options, reached.counters)
        .unwrap();
    run_clean(&built.executable, 0);
}

#[test]
#[ignore = "explicit native integration target"]
fn revision_laws_and_reuse() {
    for case in revision_cases() {
        let dir = tempfile::tempdir().unwrap();
        let (a_dir, b_dir) = (dir.path().join("a"), dir.path().join("b"));
        std::fs::create_dir_all(&a_dir).unwrap();
        std::fs::create_dir_all(&b_dir).unwrap();
        let a_std = revision_std(case.std.0, dir.path(), "a");
        let b_std = revision_std(case.std.1, dir.path(), "b");
        let a = revision_build(case.a, a_std.as_deref(), &a_dir, CRANELIFT, Switch::None);
        let b = revision_build(case.b, b_std.as_deref(), &b_dir, CRANELIFT, Switch::None);
        let name = case.name;
        assert_eq!(a.1, Some(0), "{name}: A runs clean");
        match case.expect {
            Revision::Differ => {
                assert_ne!(b.1, a.1, "{name}: the exits differ (the oracle)");
                assert_ne!(a.0, b.0, "{name}: L1 the revisions differ");
            }
            Revision::Equal => {
                assert_eq!(b.1, a.1, "{name}: the exits agree");
                assert_eq!(a.0, b.0, "{name}: L2/L4 the revisions are equal");
            }
        }
        // B into A's store (partly reused), then A again (wholly reused).
        let primed_b = revision_build(case.b, b_std.as_deref(), &a_dir, CRANELIFT, Switch::None);
        let primed_a = revision_build(case.a, a_std.as_deref(), &a_dir, CRANELIFT, Switch::None);
        assert_eq!(primed_b.0, b.0, "{name}: B in a primed store");
        assert_eq!(primed_a.0, a.0, "{name}: A again in a primed store");
        assert_eq!(
            revision_build(
                case.a,
                a_std.as_deref(),
                &a_dir,
                CRANELIFT,
                Switch::Coverage
            ),
            a,
            "{name}: coverage Identity"
        );
        // A build with no tripwire calls no reach hook.
        if case.a.contains("assert(") || case.a.contains(" limit ") {
            assert_eq!(
                revision_build(
                    case.a,
                    a_std.as_deref(),
                    &a_dir,
                    CRANELIFT,
                    Switch::Observed
                ),
                a,
                "{name}: observation Identity"
            );
        }
    }
    // L6: the root limit alone.
    let dir = tempfile::tempdir().unwrap();
    let app = format!("{S45}{WRAP_7}");
    let (a_dir, b_dir) = (dir.path().join("a"), dir.path().join("b"));
    std::fs::create_dir_all(&a_dir).unwrap();
    std::fs::create_dir_all(&b_dir).unwrap();
    let a = revision_build(&app, None, &a_dir, CRANELIFT, Switch::None);
    let b = revision_build(
        &app,
        None,
        &b_dir,
        (Backend::Cranelift, false, 0),
        Switch::None,
    );
    assert_eq!(a.0, b.0, "s45: L6 a root limit is not a revision input");
    revision_warm_slot_order_is_current();
}

#[test]
#[ignore = "explicit native integration target"]
fn revision_engines_agree() {
    weak_adapter_link_orders();
    let variant_source = "fn apply[T: plain](x: T, f: fn(T) -> T) -> T { f(x) }\n\
        fn forward[T: plain](x: T, f: fn(T) -> T) -> T { apply(x, f) }\n\
        fn inc(x: u64) -> u64 { x + 1 }\n\
        fn vector(x: u8) -> bool { let v: Simd[u8, 16] = simd.splat(x); simd.any(v) }\n\
        pub fn main() -> Result[(), Exit] { if forward(41u64, inc) == 42 && vector(7u8) && !vector(0u8) { Ok(()) } else { Error(Exit(status: 1)) } }\n";
    let dir = tempfile::tempdir().unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(
            revision_request(variant_source, None, dir.path()),
            &mut Meter::new(false),
        )
        .unwrap();
    assert!(
        product.accepted(),
        "{:?} {:?}",
        product.diagnostics,
        product.incomplete
    );
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let identity = Identity::plain(entry.clone());
    let units = product.units([identity.clone()], 4096).unwrap();
    let address = units.address(&identity).unwrap();
    let vector = DefPath::from_full("app@1/main/vector").unwrap();
    let modules = units.modules().unwrap();
    let vector = modules
        .iter()
        .find(|unit| unit.identity.definition == vector)
        .unwrap();
    assert!(
        vector.module.functions[vector.function.index()].versioned,
        "D12 a real versioned definition"
    );
    for (backend, optimize) in [(Backend::Cranelift, false), (Backend::Llvm, true)] {
        let options = configured(native_options(backend, dir.path()), |configured_options| {
            configured_options.codegen = hirsel_core_ids::CodegenProfile::native_default(optimize);
        });
        let built = product.build(&entry, &options).unwrap();
        assert_eq!(
            Command::new(&built.executable).status().unwrap().code(),
            Some(0)
        );
        assert_eq!(
            built.address, address,
            "A7 native and checked addresses agree"
        );
        if optimize {
            assert!(
                built.private_variants > 0,
                "A7 LLVM release emitted a private callable variant"
            );
        }
    }
    for case in revision_cases() {
        for (side, app, std) in [("a", case.a, case.std.0), ("b", case.b, case.std.1)] {
            let dir = tempfile::tempdir().unwrap();
            let std = revision_std(std, dir.path(), side);
            let revisions: Vec<_> = [
                CRANELIFT,
                (Backend::Llvm, false, 1_048_576),
                (Backend::Llvm, true, 1_048_576),
            ]
            .into_iter()
            .enumerate()
            .map(|(n, config)| {
                let at = dir.path().join(format!("e{n}"));
                std::fs::create_dir_all(&at).unwrap();
                revision_build(app, std.as_deref(), &at, config, Switch::None)
            })
            .collect();
            let name = case.name;
            assert_eq!(
                revisions[1], revisions[0],
                "{name} {side}: LLVM dev is Cranelift's"
            );
            assert_eq!(
                revisions[2], revisions[0],
                "{name} {side}: LLVM release is Cranelift's"
            );
        }
    }
}

fn weak_adapter_link_orders() {
    use hirsel_core_ir::FuncId;
    use hirsel_core_materialize::{Unit, children, join};

    const APP: &str = "fn target(x: u64) -> u64 { x + 1u64 }\n\
        fn shift(x: u64) -> u64 { x + 2u64 }\n\
        fn left(x: u64) -> u64 { let f: fn(u64) -> u64 = target; f(x) }\n\
        fn right(x: u64) -> u64 { let shifted = shift(x); let f: fn(u64) -> u64 = target; f(shifted) }\n\
        pub fn main() -> Result[(), Exit] { if left(4) == 5 && right(5) == 8 { Ok(()) } else { Error(Exit(status: 1)) } }\n";
    let dir = tempfile::tempdir().unwrap();
    let product = record_check(APP, &core_sources(), dir.path(), "store");
    let plain = |name| Identity::plain(DefPath::from_full(&format!("app@1/main/{name}")).unwrap());
    let [main, left, right, target] = ["main", "left", "right", "target"].map(plain);
    let reached = product.reachable(&main.definition, 256).unwrap();
    assert!(reached.accepted());
    let units = [&left, &right].map(|owner| {
        let body = materialized(&reached).get(owner);
        Unit {
            identity: owner,
            module: body.ir().unwrap(),
            function: body.function,
        }
    });
    let adapters = units.map(|unit| {
        let mut generated = unit.module.functions.iter().enumerate().filter(|(_, f)| {
            f.body.is_some()
                && unit.module.instances[f.instance.index()]
                    .definition
                    .0
                    .name
                    .starts_with("target$callable[")
        });
        let (row, adapter) = generated.next().expect("owner defines a callable adapter");
        assert!(generated.next().is_none());
        let row = FuncId(row as u32);
        let bindings: Vec<_> = children(unit.module, row)
            .into_iter()
            .map(|child| child.identity)
            .collect();
        assert_eq!(bindings.as_slice(), std::slice::from_ref(&target));
        let materialized = materialized(&reached);
        let symbols =
            materialized.link_symbols(unit.identity, unit.module, &materialized.symbol_names());
        (
            row,
            unit.module.identity(adapter.instance),
            symbols[row.index()].clone(),
            hirsel_core_ir::normal::encode(unit.module, row).hash(),
        )
    });
    assert_ne!(
        adapters[0].0, adapters[1].0,
        "shift changes unit-local numbering"
    );
    assert_eq!(adapters[0].1, adapters[1].1);
    assert_eq!(adapters[0].2, adapters[1].2);
    assert_eq!(
        adapters[0].3, adapters[1].3,
        "P1 the shared adapter has one normal body"
    );
    for order in [units, [units[1], units[0]]] {
        // The IR linker remaps both copies into one set of tables and compares
        // their bodies and signatures under the shared identity.
        join(&order, &left).expect("remapped copies of the shared adapter agree");
    }

    let mut expected = None;
    for reverse in [false, true] {
        let at = dir.path().join(format!("Cranelift-{reverse}"));
        let options = native_options(Backend::Cranelift, &at);
        let built = link_weak_adapter_order(&product, &main, [&left, &right], reverse, &options);
        run_clean(&built.executable, 0);
        assert_eq!(built.revision, *expected.get_or_insert(built.revision));
    }
    // A release build joins its recipe's units in identity order, whichever
    // order they were reached in; its image has the development build's revision.
    let at = dir.path().join("Llvm-release");
    let options = configured(native_options(Backend::Llvm, &at), |configured_options| {
        configured_options.codegen = hirsel_core_ids::CodegenProfile::Speed;
    });
    let built = product.build(&main.definition, &options).unwrap();
    run_clean(&built.executable, 0);
    assert_eq!(Some(built.revision), expected);
}

fn link_weak_adapter_order(
    product: &CheckProduct,
    main: &Identity,
    owners: [&Identity; 2],
    reverse: bool,
    options: &NativeOptions,
) -> BuildProduct {
    let entry = &main.definition;
    let reached = product.reachable_objects(entry, options).unwrap();
    let instances = reached.require().unwrap();
    let inputs = reach_native(&reached).unwrap();
    let [a, b] = owners.map(|owner| instances.iter().position(|i| i == owner).unwrap());
    assert!(a < b);
    // The reach walk keeps its sorted table; reverse just the link inputs.
    let mut objects = reached_objects(&product, entry, &reached, options).unwrap();
    assert_eq!(&objects[a].instance, owners[0]);
    assert_eq!(&objects[b].instance, owners[1]);
    if reverse {
        objects.swap(a, b);
    }
    let items: Vec<_> = instances
        .iter()
        .flat_map(|i| materialized(&reached).items(i).unwrap())
        .collect();
    let rows = source_rows(&product, &items).unwrap();
    let (abi, cleanup) =
        bind_entry_native(&product, entry, options, inputs, &BTreeSet::new()).unwrap();
    let launch =
        crate::testing::entry::launch_plan(&entry.to_string(), &abi.parameters, options).unwrap();
    let plan = crate::testing::entry::Plan::new(
        main.symbol(),
        entry.to_string(),
        &abi,
        cleanup.as_ref().map(|o| o.instance.symbol()),
        false,
        &launch,
        options,
    )
    .unwrap();
    objects.extend(cleanup);
    let linked = link_objects(
        &plan,
        &[],
        objects,
        &crate::testing::foreign::LinkArchives::default(),
        None,
        options,
        sources_digest(product, &rows).unwrap(),
        || Ok((std::sync::Arc::new(source_map(&product, &rows)?), None)),
        inputs.toolchain.image,
        inputs.recipe.clone(),
        false,
        reached.counters,
        |_| Ok(0),
        reached.address(entry).unwrap(),
        || revisions(&reached),
        None,
    )
    .unwrap();
    let Linked::Built(built) = linked else {
        panic!("fresh objects failed verification");
    };
    built
}

include!("revision_native_descriptors.rs");
include!("revision_native_debug.rs");
// Hand-framed v1 singleton group. This oracle assembles the specified bytes
// directly: one binding per builtin at its version, beside the local body hash.
fn builtin_group(body: ContentHash, slots: usize) -> ContentHash {
    assert!(slots < 128);
    let mut group = b"HIRGROUP\0\x02\x00\x01".to_vec();
    group.extend_from_slice(&body.0);
    group.push(slots as u8);
    for _ in 0..slots {
        group.extend_from_slice(&[2, 1, 0, 0, 0]);
    }
    let group = ContentHash::of_parts(hirsel_core_ir::address::GROUP_HASH_DOMAIN, [&group[..]]);
    let mut member = [0; 36];
    member[..32].copy_from_slice(&group.0);
    ContentHash::of_parts("hirsel.code-address.v1", [&member[..]])
}

#[test]
fn revision_builtin_dependencies_use_the_producer() {
    let dir = tempfile::tempdir().unwrap();
    let app = "fn direct(x: f32) -> f64 { float.widen(x) }\n\
               fn callable(x: f32) -> f64 { let widen: fn(f32) -> f64 = float.widen; widen(x) }\n\
               fn descriptor(out: Stdout) -> bool waits {\n\
                   let Some(r) = code.revision(code.describe(float.widen)) else { return false };\n\
                   match stdout.write_bytes(out, r) { Ok(_) => true, Error(_) => false }\n\
               }\n\
               fn unrelated(x: f64) -> f32 { float.narrow(x) }\n\
               pub fn main() -> Result[(), Exit] { Ok(()) }\n";
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(
            revision_request(app, None, dir.path()),
            &mut Meter::new(false),
        )
        .unwrap();
    assert!(
        product.accepted(),
        "{:?} {:?}",
        product.diagnostics,
        product.incomplete
    );
    let roots = ["direct", "callable", "descriptor", "unrelated"]
        .map(|name| Identity::plain(DefPath::from_full(&format!("app@1/main/{name}")).unwrap()));
    let units = product.units(roots.clone(), 4096).unwrap();
    let modules = units.modules().unwrap();
    let mut observed = Vec::new();
    let mut expected = Vec::new();
    for (root, name) in
        roots
            .iter()
            .zip(["float.widen", "float.widen", "float.widen", "float.narrow"])
    {
        let unit = modules.iter().find(|unit| unit.identity == root).unwrap();
        let normal = hirsel_core_ir::normal::encode(unit.module, unit.function);
        assert!(
            normal.slots.iter().any(|slot| matches!(slot,
                hirsel_core_ir::normal::Slot::Builtin(definition) if definition.is_core(name)
            )),
            "{root:?}: D5 records {name} in the producer"
        );
        assert!(
            normal
                .slots
                .iter()
                .all(|slot| matches!(slot, hirsel_core_ir::normal::Slot::Builtin(_)))
        );
        observed.push(units.address(root).unwrap());
        expected.push(builtin_group(normal.hash(), normal.slots.len()));
    }
    let (module, descriptor) = hirsel_core_materialize::join(&modules, &roots[2]).unwrap();
    let result = hirsel_core_eval::run(&module, descriptor, &[0], 4096);
    assert_eq!(result.outcome, hirsel_core_eval::Outcome::Returned(vec![1]));
    // SHA-256 of the framed revision domain and the V0 float.widen address.
    let revision = [
        0xa6, 0x0a, 0x72, 0xe6, 0xe0, 0x12, 0x67, 0xbd, 0x93, 0xfe, 0x57, 0x58, 0xfe, 0x4c, 0xeb,
        0xd3, 0x06, 0xf3, 0x17, 0x59, 0x05, 0xa7, 0xeb, 0xe7, 0x83, 0x9b, 0x6d, 0x52, 0x59, 0x49,
        0xbf, 0x6c,
    ];
    assert_eq!(
        result.stdout, revision,
        "D5 evaluator carrier binds builtin 1"
    );
    assert_eq!(
        observed, expected,
        "D5 direct, callable and descriptor use bind builtin 1"
    );
}

include!("revision_binding_native.rs");
