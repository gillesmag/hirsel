// A development object is keyed by its instance's identity and its module's
// hash, `ir_hash`. Oracle for every case: a fresh
// emission of the same request into empty stores, from the same source
// files (debug lines name them). An object's bytes embed its key.
fn object_request(source: &str, dir: &Path, store: &str) -> CheckRequest {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut request = source_request(source, dir);
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    request.store = dir.join(store);
    request
}
/// Each reached instance's object: whether it was compiled, and its bytes
/// and debug rows: those in hand, or a stored object's from its record, as
/// the link reads them.
fn objects_of(
    product: &CheckProduct,
    options: &NativeOptions,
) -> BTreeMap<String, (bool, Vec<u8>, Vec<u8>)> {
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    product
        .emit_reachable(&entry, options)
        .unwrap()
        .into_iter()
        .map(|o| {
            let debug = match (&o.debug, stored_debug(&o)) {
                (None, Some((store, address))) => crate::native_object::load_debug(store, address)
                    .unwrap()
                    .unwrap(),
                (debug, _) => (**debug.as_ref().unwrap()).clone(),
            };
            let debug = encode(&debug).unwrap();
            (format!("{:?}", o.instance), (o.compiled, o.read(), debug))
        })
        .collect()
}
fn fresh_objects(
    source: &str,
    dir: &Path,
    options: &NativeOptions,
    n: usize,
) -> BTreeMap<String, (Vec<u8>, Vec<u8>)> {
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(
            object_request(source, dir, &format!("fresh{n}")),
            &mut Meter::new(false),
        )
        .unwrap();
    assert!(product.accepted(), "{:?}", product.diagnostics);
    let options = configured(native_options(options.backend, dir), |configured_options| {
        configured_options.cas = dir.join(format!("fresh-cas{n}"));
        configured_options.debug_lines = options.debug_lines;
    });
    objects_of(&product, &options)
        .into_iter()
        .inspect(|(_, (compiled, _, _))| assert!(compiled))
        .map(|(i, (_, bytes, debug))| (i, (bytes, debug)))
        .collect()
}
fn without_compiled(
    objects: &BTreeMap<String, (bool, Vec<u8>, Vec<u8>)>,
) -> BTreeMap<String, (Vec<u8>, Vec<u8>)> {
    objects
        .iter()
        .map(|(i, (_, bytes, debug))| (i.clone(), (bytes.clone(), debug.clone())))
        .collect()
}
fn compiled_names(objects: &BTreeMap<String, (bool, Vec<u8>, Vec<u8>)>) -> Vec<&str> {
    objects
        .iter()
        .filter(|(_, (compiled, _, _))| *compiled)
        .map(|(i, _)| i.as_str())
        .collect()
}
const SHAPE: &str = "type P { a: u8 }\nfn id[T](take x: T) -> T { x }\nfn get(p: P) -> u8 { p.a }\npub fn main() -> Result[(), Exit] { Error(Exit(status: get(id(P(a: 7u8))))) }\n";

#[test]
#[ignore = "explicit native integration target"]
fn uninhabited_match_arm_costs_no_native_code() {
    use object::{Object as _, ObjectSymbol as _};

    const SOURCE: &str = r#"
type Plain = Content(List[u64]) | Reset(u8)
type Body[E] = Content(List[u64]) | Reset(u8) | Exact(E)

fn plain(items: List[Plain], i: u64) -> u64 {
    match items[i] {
        Content(rows) => list.len(rows),
        Reset(reason) => int.widen(reason),
    }
}

fn generic[E](items: List[Body[E]], i: u64) -> u64 {
    match items[i] {
        Content(rows) => list.len(rows),
        Reset(reason) => int.widen(reason),
        Exact(_) => fail("unexpected exact payload"),
    }
}

pub fn main(a: Args) -> Result[(), Exit] {
    let mut p: List[Plain] = list.new()
    list.push(mut p, Reset(7u8))
    list.push(mut p, Content(list.new()))
    let mut m: List[Body[Never]] = list.new()
    list.push(mut m, Reset(7u8))
    list.push(mut m, Content(list.new()))
    let i = args.len(a) & 1u64
    if plain(p, i) == generic(m, i) { Ok(()) } else { Error(Exit(status: 1u8)) }
}
"#;
    match crate::host::HOST_TARGET.object_format() {
        hirsel_core_layout::ObjectFormat::Elf => {}
        // Mach-O symbol tables omit lengths.
        hirsel_core_layout::ObjectFormat::MachO => return,
    }
    let dir = tempfile::tempdir().unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(
            object_request(SOURCE, dir.path(), "store"),
            &mut Meter::new(false),
        )
        .unwrap();
    assert!(product.accepted(), "{:?}", product.diagnostics);
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let mut sizes = Vec::new();
    for backend in [Backend::Cranelift, Backend::Llvm] {
        let objects = product
            .emit_reachable(&entry, &native_options(backend, dir.path()))
            .unwrap();
        let size = |name: &str| {
            let code = objects
                .iter()
                .find(|o| o.instance.definition.0.name == name)
                .unwrap();
            let bytes = code.read();
            let file = object::File::parse(bytes.as_slice()).unwrap();
            let symbol = code.instance.symbol();
            file.symbols()
                .find(|s| s.name() == Ok(&symbol))
                .unwrap()
                .size()
        };
        sizes.push((backend, size("generic"), size("plain")));
    }
    eprintln!("(backend, generic bytes, plain bytes): {sizes:?}");
    for (backend, generic, plain) in sizes {
        assert_eq!(generic, plain, "{backend:?}");
    }
}

/// A request served from the store builds exactly the fresh request's
/// objects, a generic and a non-generic instance among them, on both
/// development engines. One native store serves debug lines off, on and off
/// again: every object carries its debug rows, since a native build writes
/// detached DWARF and debug lines only embed it at the link (cli.md), so
/// only the cold request misses and the setting changes no object.
/// A last request changes a field of the shape `id[P]` is materialised with:
/// the shape's closure, and so the instance's identity, changes with it, so
/// the instance misses under a new identity.
#[test]
#[ignore = "explicit native integration target"]
fn dev_objects_served_from_the_store_are_fresh_emissions() {
    let shaped = SHAPE
        .replace("{ a: u8 }", "{ a: u8, b: u64 }")
        .replace("P(a: 7u8)", "P(a: 7u8, b: 1u64)");
    for backend in [Backend::Cranelift, Backend::Llvm] {
        let dir = tempfile::tempdir().unwrap();
        let check = |source: &str| {
            let product = Driver::new(hirsel_compiler_id::IDENTITY)
                .check(
                    object_request(source, dir.path(), "store"),
                    &mut Meter::new(false),
                )
                .unwrap();
            assert!(product.accepted(), "{backend:?}: {:?}", product.diagnostics);
            product
        };
        let options = |debug_lines| {
            configured(native_options(backend, dir.path()), |configured_options| {
                configured_options.debug_lines = debug_lines;
            })
        };
        let mut generic = String::new();
        for (n, debug_lines) in [false, true, false].into_iter().enumerate() {
            let case = format!("{backend:?} request {n}, debug lines {debug_lines}");
            let product = check(SHAPE);
            assert_eq!(product.rechecked.is_empty(), n > 0, "{case}");
            let objects = objects_of(&product, &options(debug_lines));
            let compiled = compiled_names(&objects);
            if n == 0 {
                assert_eq!(compiled.len(), objects.len(), "{case}: misses");
            } else {
                assert_eq!(compiled, Vec::<&str>::new(), "{case}: hits");
            }
            let fresh = fresh_objects(SHAPE, dir.path(), &options(debug_lines), n);
            assert_eq!(without_compiled(&objects), fresh, "{case}");
            generic = objects
                .keys()
                .find(|i| i.contains("name: \"id\""))
                .unwrap()
                .clone();
            assert!(
                objects.keys().any(|i| i.contains("name: \"get\"")),
                "{case}"
            );
        }
        let edited = objects_of(&check(&shaped), &options(false));
        let reshaped = edited.keys().find(|i| i.contains("name: \"id\"")).unwrap();
        assert_ne!(
            reshaped, &generic,
            "{backend:?}: the reshaped generic keeps its identity"
        );
        assert!(
            compiled_names(&edited).contains(&reshaped.as_str()),
            "{backend:?}: the reshaped generic misses"
        );
        assert_eq!(
            without_compiled(&edited),
            fresh_objects(&shaped, dir.path(), &options(false), 3),
            "{backend:?}: edited"
        );
    }
}

/// Law: an LLVM object's key takes the content of the libLLVM the loader
/// opens, not its name or version: another library misses every object, the
/// same one hits. Two stand-ins one byte apart play the libraries whose
/// content the key takes; the real one emits. Oracle: a fresh emission into
/// empty stores under the same stand-in (an object's bytes embed its key).
#[test]
#[ignore = "explicit native integration target"]
fn another_libllvm_misses_every_llvm_object() {
    let dir = tempfile::tempdir().unwrap();
    let options = native_options(Backend::Llvm, dir.path());
    let library = |name: &str, last: u8| {
        let path = dir.path().join(name).join("libLLVM.so.23.1");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut bytes = vec![0x5a; 4096];
        bytes[4095] = last;
        std::fs::write(&path, bytes).unwrap();
        path
    };
    let (first, second) = (library("first", 0), library("second", 1));
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(
            object_request(SHAPE, dir.path(), "store"),
            &mut Meter::new(false),
        )
        .unwrap();
    assert!(product.accepted(), "{:?}", product.diagnostics);
    let under =
        |library: &Path, run: &mut dyn FnMut() -> BTreeMap<String, (bool, Vec<u8>, Vec<u8>)>| {
            crate::tool_inputs::LLVM_LIBRARY.set(Some(library.to_owned()));
            let objects = run();
            crate::tool_inputs::LLVM_LIBRARY.set(None);
            objects
        };
    let fresh = |library: &Path, n| {
        let mut fresh = || {
            fresh_objects(SHAPE, dir.path(), &options, n)
                .into_iter()
                .map(|(i, (bytes, debug))| (i, (true, bytes, debug)))
                .collect()
        };
        without_compiled(&under(library, &mut fresh))
    };
    let cold = under(&first, &mut || objects_of(&product, &options));
    assert!(!cold.is_empty());
    assert_eq!(compiled_names(&cold).len(), cold.len(), "cold");
    assert_eq!(without_compiled(&cold), fresh(&first, 0), "cold");
    let hit = under(&first, &mut || objects_of(&product, &options));
    assert_eq!(
        compiled_names(&hit),
        Vec::<&str>::new(),
        "the same library hits"
    );
    assert_eq!(without_compiled(&hit), fresh(&first, 1), "hit");
    let other = under(&second, &mut || objects_of(&product, &options));
    assert_eq!(
        compiled_names(&other),
        compiled_names(&cold),
        "another library misses every object"
    );
    assert_eq!(
        without_compiled(&other),
        fresh(&second, 2),
        "another library"
    );
}

/// The child half of `llvm_facts_setting_misses_and_hits_across_processes`:
/// with `OBJECT_KEY_FACTS_CHILD` naming a directory, emit SHAPE on LLVM
/// development through that directory's stores under this process's facts
/// setting and write the objects to `objects-<n>`.
#[test]
#[ignore = "explicit native integration target"]
fn llvm_facts_child() {
    let Some(dir) = std::env::var_os("OBJECT_KEY_FACTS_CHILD") else {
        return;
    };
    let dir = PathBuf::from(dir);
    let n = std::env::var("OBJECT_KEY_FACTS_RUN").unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(object_request(SHAPE, &dir, "store"), &mut Meter::new(false))
        .unwrap();
    assert!(product.accepted(), "{:?}", product.diagnostics);
    let objects = objects_of(&product, &native_options(Backend::Llvm, &dir));
    std::fs::write(dir.join(format!("objects-{n}")), encode(&objects).unwrap()).unwrap();
}

/// The LLVM facts setting is read once per process, so three child
/// processes share one store with facts on, off and on: the changed setting
/// misses every object, the same setting hits the first process's objects.
#[test]
#[ignore = "explicit native integration target"]
fn llvm_facts_setting_misses_and_hits_across_processes() {
    let dir = tempfile::tempdir().unwrap();
    let mut runs = vec![];
    for (n, facts) in [true, false, true].into_iter().enumerate() {
        let mut child = std::process::Command::new(std::env::current_exe().unwrap());
        child
            .args(["--ignored", "--exact", "native::tests::llvm_facts_child"])
            .env("OBJECT_KEY_FACTS_CHILD", dir.path())
            .env("OBJECT_KEY_FACTS_RUN", n.to_string());
        if facts {
            child.env_remove("HIRSEL_LLVM_NO_FACTS");
        } else {
            child.env("HIRSEL_LLVM_NO_FACTS", "1");
        }
        let output = child.output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stdout)
        );
        let objects: BTreeMap<String, (bool, Vec<u8>, Vec<u8>)> =
            decode(&std::fs::read(dir.path().join(format!("objects-{n}"))).unwrap()).unwrap();
        runs.push(objects);
    }
    for (n, objects) in runs.iter().enumerate() {
        let compiled = compiled_names(objects).len();
        assert_eq!(compiled, if n < 2 { objects.len() } else { 0 }, "run {n}");
    }
    assert_eq!(without_compiled(&runs[2]), without_compiled(&runs[0]));
}

/// A valid body record whose module part is another module, behind the live
/// row: the module `get` was checked to in a variant program, under `get`'s
/// own head. The next request takes the record and misses exactly that
/// body's object, on both development engines, and the objects it builds are
/// the same product's emissions into an empty native store.
#[test]
#[ignore = "explicit native integration target"]
fn a_body_record_with_another_module_part_misses_its_object() {
    let path = DefPath::from_full("app@1/main/get").unwrap();
    for backend in [Backend::Cranelift, Backend::Llvm] {
        let dir = tempfile::tempdir().unwrap();
        let options = native_options(backend, dir.path());
        let check = |source: &str, store: &str| {
            let product = Driver::new(hirsel_compiler_id::IDENTITY)
                .check(
                    object_request(source, dir.path(), store),
                    &mut Meter::new(false),
                )
                .unwrap();
            assert!(product.accepted(), "{:?}", product.diagnostics);
            product
        };
        let cold = objects_of(&check(SHAPE, "store"), &options);
        assert_eq!(compiled_names(&cold).len(), cold.len());
        let variant = check(&SHAPE.replace("{ p.a }", "{ p.a + 0u8 }"), "variant");
        let variant = variant.definitions[&path].ir().unwrap();
        let mut other = Vec::new();
        hirsel_core_ids::encoding::write_compact_vec(&mut other, variant).unwrap();
        let mut rows = Vec::new();
        hirsel_core_ids::encoding::write_compact_vec(
            &mut rows,
            &hirsel_core_ir::debug_bundle::DebugRows::of(variant),
        )
        .unwrap();
        let store = Store::cas(&dir.path().join("store")).unwrap();
        let (key, record) = check_index::ProgramIndex::open(&store)
            .unwrap()
            .live(&path)
            .unwrap();
        let head = store
            .get_body_head(record)
            .unwrap()
            .unwrap()
            .head()
            .to_vec();
        let (forged, part, bytes) = Store::frame_body(&head, &other, &rows);
        assert_ne!(part, check(SHAPE, "store").definitions[&path].ir_hash());
        store.write_framed(forged, bytes).unwrap();
        check_index::forge(&store, |_, leaves| {
            for (_, rows) in leaves {
                for (p, row) in rows {
                    if *p == path {
                        *row = check_index::Row { key, body: forged };
                    }
                }
            }
        });
        let served = check(SHAPE, "store");
        assert!(served.rechecked.is_empty());
        assert_eq!(served.demand(&path).unwrap().record, forged);
        let names = objects_of(&served, &options);
        let compiled = compiled_names(&names);
        assert_eq!(compiled.len(), 1, "{backend:?}: {compiled:?}");
        assert!(compiled[0].contains("name: \"get\""), "{compiled:?}");
        let empty = configured(native_options(backend, dir.path()), |configured_options| {
            configured_options.cas = dir.path().join("fresh-cas");
        });
        let fresh = objects_of(&served, &empty);
        assert!(fresh.values().all(|(compiled, _, _)| *compiled));
        assert_eq!(
            without_compiled(&names),
            without_compiled(&fresh),
            "{backend:?}"
        );
    }
}

/// Key glue (`$key_place`, `$key_class`, `$candidate_equal`) is an instance of its own,
/// so a newly reached instance that sorts first and calls the same glue
/// (`map.get` beside `map.insert`) changes no existing object: every object
/// the first build made, `map.insert`'s and the glue's among them, hits, on
/// both development engines.
#[test]
#[ignore = "explicit native integration target"]
fn a_new_caller_of_shared_glue_leaves_every_existing_object_a_hit() {
    let b = r#"fn b() -> u64 {
  let mut m: Map[String, u64] = map.new()
  let _ = map.insert(mut m, string.from("k"), 2u64)
  map.len(m)
}
"#;
    let base = format!(
        "{b}pub fn main() -> Result[(), Exit] {{ if b() == 1 {{ Ok(()) }} else {{ Error(Exit(status: 3)) }} }}\n"
    );
    let both = format!(
        "fn a() -> u64 {{\n  let m: Map[String, u64] = map.new()\n  match map.get(m, \"k\") {{ Some(v) => v, None => 0 }}\n}}\n{b}pub fn main() -> Result[(), Exit] {{ if b() + a() == 1 {{ Ok(()) }} else {{ Error(Exit(status: 3)) }} }}\n"
    );
    for backend in [Backend::Cranelift, Backend::Llvm] {
        let dir = tempfile::tempdir().unwrap();
        let options = native_options(backend, dir.path());
        let entry = DefPath::from_full("app@1/main/main").unwrap();
        let check = |source: &str| {
            let product = Driver::new(hirsel_compiler_id::IDENTITY)
                .check(
                    object_request(source, dir.path(), "store"),
                    &mut Meter::new(false),
                )
                .unwrap();
            assert!(product.accepted(), "{:?}", product.diagnostics);
            product
        };
        let cold = check(&base);
        run_clean(&cold.build(&entry, &options).unwrap().executable, 0);
        let first = objects_of(&cold, &options);
        for name in ["$key_place", "$key_class", "$candidate_equal"] {
            assert!(
                first
                    .keys()
                    .any(|id| id.contains(&format!("name: \"{name}\""))),
                "{backend:?}: missing shared glue {name}"
            );
        }
        let product = check(&both);
        let edited = objects_of(&product, &options);
        // `b`'s source is unchanged, but `main`, which calls `a`, is edited.
        for (instance, (compiled, _, _)) in &edited {
            if first.contains_key(instance) && !instance.contains("name: \"main\"") {
                assert!(!compiled, "{backend:?}: {instance} misses");
            }
        }
        assert_eq!(
            without_compiled(&edited),
            fresh_objects(&both, dir.path(), &options, 0)
        );
        run_clean(&product.build(&entry, &options).unwrap().executable, 0);
    }
}

#[test]
fn standalone_resource_construction_omits_pack_owner_relocations() {
    use object::{Object as _, ObjectSymbol as _};
    let source = r#"
resource type Guard { n: u64 } drop(g) { if g.n == 0 { fail("empty") } }
pub fn main() -> Result[(), Exit] {
    let g = result.unwrap(Guard(n: 9))
    Ok(())
}
"#;
    let dir = tempfile::tempdir().unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(
            object_request(source, dir.path(), "store"),
            &mut Meter::new(false),
        )
        .unwrap();
    assert!(product.accepted(), "{:?}", product.diagnostics);
    for backend in [Backend::Cranelift, Backend::Llvm] {
        let objects = objects_of(&product, &native_options(backend, dir.path()));
        assert!(!objects.is_empty());
        let mut forbidden = std::collections::BTreeSet::new();
        for (_, bytes, _) in objects.values() {
            let obj = object::File::parse(bytes.as_slice()).unwrap();
            for symbol in obj.symbols().filter(|s| s.is_undefined()) {
                let name = symbol.name().unwrap().trim_start_matches('_');
                if matches!(
                    name,
                    "hirsel_core_cause_owner" | "hirsel_core_resource_origin"
                ) {
                    forbidden.insert(name);
                }
            }
        }
        assert!(
            forbidden.is_empty(),
            "{backend:?} standalone imports {forbidden:?}"
        );
    }
}

/// Regression (lane 6493): LLVM development builds must use compact reachability
/// (retaining no eagerly-decoded `Module`s), stream emitted objects to the store
/// without holding all ELF/debug buffers in RAM, and support staging + dropping
/// `Arc<CheckProduct>` before LLVM lowering and linking.
#[test]
fn llvm_dev_uses_compact_reach_and_streams_staged_build() {
    let dir = tempfile::tempdir().unwrap();
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(
            object_request(SHAPE, dir.path(), "store"),
            &mut Meter::new(false),
        )
        .unwrap();
    assert!(product.accepted(), "{:?}", product.diagnostics);

    // Class-wide: both development backends produce compact reaches with zero decoded modules.
    for backend in [Backend::Cranelift, Backend::Llvm] {
        let options = native_options(backend, dir.path());
        let reached = product.reachable_objects(&entry, &options).unwrap();
        assert!(reached.is_compact(), "{backend:?} dev must be compact");
        assert!(
            !reached.has_decoded_modules(),
            "{backend:?} dev reach must not retain decoded modules"
        );
    }

    // LLVM dev emission streams objects to store (`bytes`/`debug` released) and keeps reach compact.
    let llvm_dev = standalone_options(Backend::Llvm, dir.path());
    let reached = product.reachable_objects(&entry, &llvm_dev).unwrap();
    let objects = reached_objects(&product, &entry, &reached, &llvm_dev).unwrap();
    assert!(!objects.is_empty());
    for object in &objects {
        assert!(
            object_is_staged(object),
            "LLVM dev object {} retained bytes in RAM",
            object.instance.definition
        );
        assert!(
            object.debug.is_none(),
            "LLVM dev object {} retained debug rows in RAM",
            object.instance.definition
        );
    }
    assert!(
        !reached.has_decoded_modules(),
        "LLVM dev emission must decode transiently without populating OnceLock"
    );

    // Staged LLVM dev build must release CheckProduct completely before assembly/linking.
    let staged = product
        .stage_objects(&entry, reached, &llvm_dev, &Default::default())
        .unwrap();
    let weak = std::sync::Arc::downgrade(&product);
    drop(product);
    assert!(
        weak.upgrade().is_none(),
        "StagedObjectBuild must not retain CheckProduct"
    );
    let built = staged.build().unwrap();
    assert_eq!(
        Command::new(&built.executable).status().unwrap().code(),
        Some(7)
    );

    // Warm staged build hits the stored objects without recompiling and produces the same result.
    let product2 = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(
            object_request(SHAPE, dir.path(), "store"),
            &mut Meter::new(false),
        )
        .unwrap();
    let reached2 = product2.reachable_objects(&entry, &llvm_dev).unwrap();
    let staged2 = product2
        .stage_objects(&entry, reached2, &llvm_dev, &Default::default())
        .unwrap();
    let weak2 = std::sync::Arc::downgrade(&product2);
    drop(product2);
    assert!(weak2.upgrade().is_none());
    let built2 = staged2.build().unwrap();
    assert_eq!(
        built2.compiled, 0,
        "warm LLVM dev staged build must hit cache"
    );
    assert_eq!(
        Command::new(&built2.executable).status().unwrap().code(),
        Some(7)
    );
}

/// Regression (G-106 slice 0, Lash & Figments 13045): a staged LLVM
/// development build links the objects its pre-emission published even when
/// another process's generation flips retire that generation before the link
/// first reads it. Before the fix the link stopped with `development object
/// cache changed during link`.
#[test]
fn staged_link_reads_objects_published_before_a_concurrent_flip() {
    let dir = tempfile::tempdir().unwrap();
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(
            object_request(SHAPE, dir.path(), "store"),
            &mut Meter::new(false),
        )
        .unwrap();
    assert!(product.accepted(), "{:?}", product.diagnostics);
    let options = standalone_options(Backend::Llvm, dir.path());
    let reached = product.reachable_objects(&entry, &options).unwrap();
    let shared = hirsel_core_driver::native::StagedObjects::default();
    let staged = product
        .stage_objects(&entry, reached, &options, &shared)
        .unwrap();
    drop(product);
    // Pre-emission compiles every row and commits it to the active generation.
    shared.pre_emit_and_release(&[&staged]).unwrap();
    let packs = options.cas.join("packs");
    let generations: Vec<u64> = std::fs::read_dir(&packs)
        .unwrap()
        .filter_map(|row| {
            row.unwrap()
                .file_name()
                .to_str()?
                .strip_prefix('g')?
                .parse()
                .ok()
        })
        .collect();
    let newest = *generations
        .iter()
        .max()
        .expect("pre-emission published a pack");
    // Another process flips twice: two newer generations, every older one removed.
    std::fs::create_dir_all(packs.join(format!("g{}", newest + 1))).unwrap();
    std::fs::create_dir_all(packs.join(format!("g{}", newest + 2))).unwrap();
    for generation in generations {
        std::fs::remove_dir_all(packs.join(format!("g{generation}"))).unwrap();
    }
    let built = staged
        .build()
        .expect("a staged link reads what its own pre-emission published");
    assert_eq!(
        Command::new(&built.executable).status().unwrap().code(),
        Some(7)
    );
}

#[test]
#[ignore = "explicit native integration target"]
fn opt_goal_separates_std_and_preserves_step_limits_and_failures() {
    use hirsel_core_ids::CodegenProfile::{Size, Speed};
    use object::{Object, ObjectSection};
    let dir = tempfile::tempdir().unwrap();
    let (name, source) = STD_FAILS;
    let project = dir.path().join(name);
    let product = std_checked(dir.path(), name, source, "cache");
    let mut options = standalone_options(Backend::Llvm, &project);
    options.grant_mask = 1 << 4;
    options.instance_limit = crate::native::DEFAULT_INSTANCE_LIMIT;
    let entry = DefPath::from_full("local/app@1/main/main").unwrap();
    let reached = product.reachable_recipe(&entry, &options).unwrap();
    let code = crate::code_store::CodeStore::new(project.join("code"));
    let mut rows = Vec::new();
    for goal in [Speed, Size, Speed] {
        options.codegen = goal;
        let mut publication = product
            .publish_release(&entry, &reached, &options, &code, 16 << 20)
            .unwrap();
        let std = std_of(&options, &mut publication, None).unwrap();
        assert_eq!(std.lowered > 0, rows.len() < 2);
        let key = std.key;
        let exe = assemble_over(publication, &options, reached.counters, Some(std), None)
            .unwrap()
            .executable;
        let bytes = std::fs::read(&exe).unwrap();
        let obj = object::File::parse(&*bytes).unwrap();
        let text = obj
            .sections()
            .filter(|s| s.kind() == object::SectionKind::Text)
            .map(|s| s.size())
            .sum::<u64>();
        let run = Command::new(exe).output().unwrap();
        assert!(!run.stdout.is_empty(), "{run:?}");
        rows.push((key, text, run.status, run.stdout, run.stderr));
    }
    assert_eq!(rows[0], rows[2]);
    assert_ne!(rows[0].0, rows[1].0);
    assert_eq!(
        (&rows[0].2, &rows[0].3, &rows[0].4),
        (&rows[1].2, &rows[1].3, &rows[1].4)
    );
    eprintln!(
        "native executable text: speed {} bytes, size {} bytes",
        rows[0].1, rows[1].1
    );
    assert!(rows[1].1 < rows[0].1);

    // Prebuild one plain std entry that this program calls. Check the installed
    // record itself so a warm locally lowered side cannot satisfy this witness.
    let image = product.image.as_deref().unwrap();
    let library = image.store_root();
    let shipped =
        Store::cas_artifact(&library.join(native_support::std_release::PREBUILT)).unwrap();
    let finite =
        hirsel_core_ir::Identity::plain(DefPath::from_full("std@1/float/is_finite").unwrap());
    prebuild_std_roots(
        &product,
        &options.target,
        shipped.clone(),
        vec![finite.clone()],
    )
    .unwrap();
    let mut keys = Vec::new();
    for goal in [Speed, Size] {
        options.codegen = goal;
        options.require_llvm_size_std(Some(image)).unwrap();
        let publication = product
            .publish_release(&entry, &reached, &options, &code, 16 << 20)
            .unwrap();
        let std = std_side(&publication, &options, Some(&library))
            .unwrap()
            .unwrap();
        assert_eq!(std.lowered, 0);
        assert!(
            std.roots.contains(&finite),
            "{goal:?} roots: {:?}",
            std.roots
        );
        assert!(
            shipped.get(std.key).unwrap().is_some(),
            "{goal:?} selected a local std side"
        );
        keys.push(std.key);
        let exe = assemble_over(
            publication,
            &options,
            reached.counters,
            Some(std),
            Some(&library),
        )
        .unwrap()
        .executable;
        let run = Command::new(exe).output().unwrap();
        assert_eq!(
            (run.status, run.stdout, run.stderr),
            (rows[0].2, rows[0].3.clone(), rows[0].4.clone())
        );
    }
    assert_ne!(keys[0], keys[1]);
    shipped.forget_record(keys[1]);
    drop(shipped);
    let shipped =
        Store::cas_artifact(&library.join(native_support::std_release::PREBUILT)).unwrap();
    assert!(shipped.get(keys[1]).unwrap().is_none());
    assert!(shipped.get(keys[0]).unwrap().is_some());
    let error = options.require_llvm_size_std(Some(image)).unwrap_err();
    assert!(
        error.to_string().contains("missing LLVM size std product"),
        "{error}"
    );
    let publication = product
        .publish_release(&entry, &reached, &options, &code, 16 << 20)
        .unwrap();
    let error = std_side(&publication, &options, Some(&library))
        .err()
        .unwrap();
    assert!(
        error.to_string().contains("missing LLVM size std product"),
        "{error}"
    );
    options.codegen = Speed;
    assert_eq!(
        std_side(&publication, &options, Some(&library))
            .unwrap()
            .unwrap()
            .key,
        keys[0]
    );
}

#[test]
#[ignore = "explicit native integration target"]
fn opt_goal_cranelift_objects_miss_across_goals_and_hit_on_return() {
    use hirsel_core_ids::CodegenProfile::{Size, Speed};
    let dir = tempfile::tempdir().unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(
            object_request(SHAPE, dir.path(), "store"),
            &mut Meter::new(false),
        )
        .unwrap();
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let mut options = native_options(Backend::Cranelift, dir.path());
    let mut first = Vec::new();
    for (goal, cold) in [(Speed, true), (Size, true), (Speed, false)] {
        options.codegen = goal;
        let objects = product.emit_reachable(&entry, &options).unwrap();
        assert!(!objects.is_empty());
        assert!(objects.iter().all(|obj| obj.compiled == cold), "{goal:?}");
        if goal == Speed {
            let bytes: Vec<_> = objects.iter().map(|obj| obj.read()).collect();
            if cold {
                first = bytes;
            } else {
                assert_eq!(first, bytes);
            }
        }
    }
}
