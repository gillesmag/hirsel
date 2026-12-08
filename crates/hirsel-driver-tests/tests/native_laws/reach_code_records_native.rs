/// A generic body that reads `code.identity` reads it from the StaticFn's
/// descriptor, so its record holds no program's function list and a store
/// serves it to any program: a build in the primed store is the build of the
/// same files into an empty one. Steps over one store: a program with a spare
/// module; the spare module dropped; a new module whose function the entry
/// describes, so its descriptor is reached only through the entry's
/// `describe`. Oracle: the empty store's executable, and exit 0 (the identity
/// matches). This is the case of the fault where a store served a body that
/// dispatched over another program's function table (reuse-history-fault-1031);
/// its mutant, the table left out of the key, went with the table. The
/// descriptor's own mutant is `reach_code_descriptor_is_one_per_function`'s.
#[test]
#[ignore = "explicit native integration target"]
fn reach_code_identity_follows_the_program() {
    const NAMED: &str = "fn named[F](s: StaticFn[F], want: Bytes) -> bool {\n    code.identity(s) == want\n}\nfn double(x: u64) -> u64 {\n    x * 2\n}\n";
    let local = format!(
        "{NAMED}pub fn main() -> Result[(), Exit] {{\n    if named(code.describe(double), code.identity(code.describe(double))) {{ Ok(()) }} else {{ Error(Exit(status: 3)) }}\n}}\n"
    );
    let other = format!(
        "{NAMED}pub fn main() -> Result[(), Exit] {{\n    if named(code.describe(other.pick), code.identity(code.describe(other.pick))) {{ Ok(()) }} else {{ Error(Exit(status: 3)) }}\n}}\n"
    );
    let steps: [&[(&str, &str)]; 3] = [
        &[
            ("main.hirsel", &local),
            ("spare.hirsel", "pub fn spare(x: u64) -> u64 { x }\n"),
        ],
        &[("main.hirsel", &local)],
        &[
            ("main.hirsel", &other),
            ("other.hirsel", "pub fn pick(x: u64) -> u64 { x + 1 }\n"),
        ],
    ];
    for backend in [Backend::Cranelift, Backend::Llvm] {
        let dir = tempfile::tempdir().unwrap();
        for (n, files) in steps.iter().enumerate() {
            let case = format!("{backend:?} step {n}");
            let (primed, ran) = reach_files_build(dir.path(), "app", files, "primed", backend);
            let (fresh, expected) =
                reach_files_build(dir.path(), "app", files, &format!("fresh{n}"), backend);
            assert_eq!(
                expected.0,
                Some(0),
                "{case}: {}",
                String::from_utf8_lossy(&expected.1)
            );
            assert_eq!(ran, expected, "{case}: what the program reports");
            assert!(
                primed == fresh,
                "{case}: the primed store's executable is a fresh store's"
            );
        }
    }
}

/// A flipped byte in any section of the reach record is a miss: the build
/// walks again, equals the first, and writes the record afresh. A section
/// with no bytes has its head length flipped. Buck target: core-driver-native.
#[test]
#[ignore = "explicit native integration target"]
fn reach_flipped_section_byte_is_a_miss() {
    let core = core_sources();
    let dir = tempfile::tempdir().unwrap();
    let options = native_options(Backend::Cranelift, dir.path());
    let product = record_check(REACH_APP, &core, dir.path(), "store");
    let (_, first, _) = reach_build(&product, &options);
    let [(key, record)] = &reach_records(&options.cas)[..] else {
        panic!("one reach record");
    };
    let sections = read_reach(record.clone()).unwrap().sections();
    for (i, (offset, len)) in sections.into_iter().enumerate() {
        let at = match len {
            0 => HEAD_SECTIONS + i * 8 + 4,
            _ => offset + len / 2,
        };
        let store = Store::cas(&options.cas).unwrap();
        assert!(store.damage(crate::store::kind::RECORD, *key, |b| b[at] ^= 0x10));
        drop(store);
        let (built, bytes, status) = reach_build(&product, &options);
        assert_eq!(status, Some(6), "section {i}");
        assert!(bytes == first, "section {i}: the first build's executable");
        assert!(
            built.reach.instance_path > 0,
            "section {i}: the flipped record is not used"
        );
        assert!(
            reach_records(&options.cas) == [(*key, record.clone())],
            "section {i}: the record afresh"
        );
    }
}

/// A record exists only for an accepted, complete walk whose executable is
/// stored: a walk refused at its instance limit publishes none, and an
/// output that cannot be written after the link leaves the record, which the
/// next build then uses as a hit. Oracle: a fresh store's record bytes.
/// Buck target: core-driver-native.
#[test]
#[ignore = "explicit native integration target"]
fn reach_record_only_for_a_complete_walk_and_kept_past_an_output_failure() {
    let core = core_sources();
    let dir = tempfile::tempdir().unwrap();
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let product = record_check(REACH_APP, &core, dir.path(), "store");
    let options = standalone_options(Backend::Cranelift, dir.path());
    let refused = configured(
        standalone_options(Backend::Cranelift, dir.path()),
        |configured_options| {
            configured_options.instance_limit = 0;
        },
    );
    assert!(
        product.build(&entry, &refused).is_err(),
        "the walk is refused at its limit"
    );
    assert!(
        reach_records(&options.cas).is_empty(),
        "a refused walk publishes no record"
    );
    let blocked = dir.path().join("not-a-directory");
    std::fs::write(&blocked, b"").unwrap();
    let unwritable = configured(
        standalone_options(Backend::Cranelift, dir.path()),
        |configured_options| {
            configured_options.output = blocked.join("program");
        },
    );
    assert!(
        product.build(&entry, &unwritable).is_err(),
        "the output cannot be written"
    );
    let fresh_store = dir.path().join("fresh-native");
    let (_, fresh, _) = reach_build(
        &record_check(REACH_APP, &core, dir.path(), "fresh"),
        &configured(
            standalone_options(Backend::Cranelift, dir.path()),
            |configured_options| {
                configured_options.cas = fresh_store.join("cas");
                configured_options.output = dir.path().join("fresh-program");
            },
        ),
    );
    assert!(
        same_records(Backend::Cranelift, &options.cas, &fresh_store.join("cas")),
        "the output failure kept the fresh record"
    );
    let (built, bytes, status) = reach_build(&product, &options);
    assert_eq!(status, Some(6));
    assert!(bytes == fresh, "a fresh store's executable");
    assert_eq!(
        (built.reach.instance_path, built.compiled, built.linked),
        (0, 0, false),
        "the kept record and executable are a hit"
    );
}

/// Copy a content store's files, its temporaries excluded.
fn copy_store(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let path = entry.unwrap().path();
        if path.is_file() {
            std::fs::copy(&path, to.join(path.file_name().unwrap())).unwrap();
        } else if path.file_name().unwrap() != "tmp" {
            copy_store(&path, &to.join(path.file_name().unwrap()));
        }
    }
}

/// An edit's writer dies after each of its renames in turn: whatever it left
/// (objects, debug rows, instance records, the reach record), the next build
/// is a fresh store's and writes the fresh record. Buck target:
/// core-driver-native.
#[test]
#[ignore = "explicit native integration target"]
fn reach_writer_crash_after_each_rename_then_builds_fresh() {
    let core = core_sources();
    let edited = REACH_APP.replace("5u8", "6u8");
    let dir = tempfile::tempdir().unwrap();
    let base = standalone_options(Backend::Cranelift, dir.path());
    reach_build(&record_check(REACH_APP, &core, dir.path(), "store"), &base);
    let fresh_store = dir.path().join("fresh-native");
    let (_, fresh, _) = reach_build(
        &record_check(&edited, &core, dir.path(), "fresh"),
        &configured(
            standalone_options(Backend::Cranelift, dir.path()),
            |configured_options| {
                configured_options.cas = fresh_store.join("cas");
                configured_options.output = dir.path().join("fresh-program");
            },
        ),
    );
    let product = record_check(&edited, &core, dir.path(), "store");
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    for k in 0.. {
        let options = configured(
            standalone_options(Backend::Cranelift, dir.path()),
            |configured_options| {
                configured_options.cas = dir.path().join(format!("crash-{k}-cas"));
                configured_options.output = dir.path().join(format!("crash-program-{k}"));
            },
        );
        copy_store(&base.cas, &options.cas);
        crate::store::CRASH
            .lock()
            .unwrap()
            .push((options.cas.clone(), k));
        let crashed = product.build(&entry, &options).is_err();
        let left = {
            let mut crash = crate::store::CRASH.lock().unwrap();
            let at = crash.iter().position(|(r, _)| *r == options.cas).unwrap();
            crash.remove(at).1
        };
        assert!(
            !crashed || left == 0,
            "crash after {k} renames: only the crash fails the build"
        );
        let (_, bytes, status) = reach_build(&product, &options);
        assert_eq!(status, Some(7), "crash after {k} renames");
        assert!(
            bytes == fresh,
            "crash after {k} renames: a fresh store's executable"
        );
        assert!(
            same_records(Backend::Cranelift, &options.cas, &fresh_store.join("cas")),
            "crash after {k} renames: the fresh record"
        );
        if left > 0 {
            assert!(k > 0, "the edit renames something");
            break;
        }
    }
}

/// Build `files` as project `app` into `store`, like [`reach_files_build`],
/// with the app's sources listed in reverse when `reversed`: the executable's
/// bytes and its run's exit and stderr.
fn descriptor_build(
    dir: &Path,
    files: &[(&str, &str)],
    store: &str,
    backend: Backend,
    optimize: bool,
    reversed: bool,
) -> (Vec<u8>, (Option<i32>, Vec<u8>)) {
    let libraries = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../core");
    let project = dir.join("app");
    if project.exists() {
        std::fs::remove_dir_all(&project).unwrap();
    }
    std::fs::create_dir_all(&project).unwrap();
    std::fs::create_dir_all(dir.join("cache")).unwrap();
    for (name, source) in files {
        std::fs::write(project.join(name), source).unwrap();
    }
    let mut request =
        CheckRequest::program(&project, &libraries, &dir.join(store).join("check")).unwrap();
    if reversed {
        request
            .inputs
            .packages
            .last_mut()
            .unwrap()
            .sources
            .reverse();
    }
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check_reachable_with_product(request, &dir.join("cache"), &mut Meter::new(false))
        .unwrap();
    assert!(
        product.accepted(),
        "{:?} {:?}",
        product.diagnostics,
        product.incomplete
    );
    let mut options = standalone_options(backend, dir);
    options.codegen = hirsel_core_ids::CodegenProfile::native_default(optimize);
    options.cas = dir.join(store).join("native");
    options.output = dir.join(store).join("program");
    let built = product
        .build(
            &DefPath::from_full("local/app@1/main/main").unwrap(),
            &options,
        )
        .unwrap();
    let output = Command::new(&built.executable).output().unwrap();
    (
        std::fs::read(&built.executable).unwrap(),
        (output.status.code(), output.stderr),
    )
}

/// One descriptor per function per program, and nothing observable depends
/// on where it lies or in which order it was emitted. One function is
/// described in two modules, in two instances of a generic body and through a
/// record, each its own unit; the entry checks that every such StaticFn is one
/// word, names one identity and calls one function, and that another
/// function's StaticFn differs (exit 0 when all hold, else the number of the
/// first that fails). Shapes: Cranelift dev, LLVM dev and LLVM release. Steps
/// over one primed store: the program, then one module edited (mixed: its
/// records rebuilt, the others served). Each step is built again in an empty
/// store, and once more with the app's sources listed in reverse. Oracle: the
/// empty store's executable and exit 0; the reversed build's executable is
/// byte for byte the same. Mutant: the descriptor defined local to each unit
/// (Cranelift `Linkage::Local`), red (exit 1: two words for one function).
#[test]
#[ignore = "explicit native integration target"]
fn reach_code_descriptor_is_one_per_function() {
    const A: &str = "pub fn f(x: u64) -> u64 {\n    x + 1\n}\npub fn g(x: u64) -> u64 {\n    x + 2\n}\npub fn here() -> StaticFn[fn(u64) -> u64] {\n    code.describe(f)\n}\n";
    const B: &str = "pub type Held {\n    s: StaticFn[fn(u64) -> u64]\n}\npub fn there() -> StaticFn[fn(u64) -> u64] {\n    code.describe(a.f)\n}\npub fn held() -> Held {\n    Held(s: code.describe(a.f))\n}\npub fn inside[F](s: StaticFn[F]) -> StaticFn[fn(u64) -> u64] {\n    code.describe(a.f)\n}\npub fn same[F](s: StaticFn[F], t: StaticFn[F]) -> bool {\n    s == t\n}\npub fn named[F](s: StaticFn[F], t: StaticFn[F]) -> bool {\n    code.identity(s) == code.identity(t)\n}\n";
    const MAIN: &str = "fn h(x: u8) -> u8 {\n    x\n}\nfn call(s: StaticFn[fn(u64) -> u64]) -> u64 {\n    let c = code.callable(s)\n    c(1)\n}\npub fn main() -> Result[(), Exit] {\n    let s = code.describe(a.f)\n    let g = code.describe(a.g)\n    if !(b.same(s, a.here())) {\n        return Error(Exit(status: 1u8))\n    }\n    if !(b.same(a.here(), b.there())) {\n        return Error(Exit(status: 2u8))\n    }\n    if !(b.same(s, b.inside(g))) {\n        return Error(Exit(status: 3u8))\n    }\n    if !(b.same(b.there(), b.inside(code.describe(h)))) {\n        return Error(Exit(status: 4u8))\n    }\n    if !(b.same(s, b.held().s)) {\n        return Error(Exit(status: 5u8))\n    }\n    if !(b.named(s, b.inside(code.describe(h)))) {\n        return Error(Exit(status: 6u8))\n    }\n    if !(!b.same(s, g) && !b.named(s, g)) {\n        return Error(Exit(status: 7u8))\n    }\n    if !(call(b.inside(g)) == 2 && call(g) == 3) {\n        return Error(Exit(status: 8u8))\n    }\n    if !(b.same(code.describe(h), code.describe(h))) {\n        return Error(Exit(status: 9u8))\n    }\n    Ok(())\n}\n";
    let edited = format!("{B}pub fn spare() -> u64 {{\n    7\n}}\n");
    let steps: [&[(&str, &str)]; 2] = [
        &[("a.hirsel", A), ("b.hirsel", B), ("main.hirsel", MAIN)],
        &[
            ("a.hirsel", A),
            ("b.hirsel", &edited),
            ("main.hirsel", MAIN),
        ],
    ];
    for (backend, optimize) in [
        (Backend::Cranelift, false),
        (Backend::Llvm, false),
        (Backend::Llvm, true),
    ] {
        let dir = tempfile::tempdir().unwrap();
        for (n, files) in steps.iter().enumerate() {
            let case = format!("{backend:?} release={optimize} step {n}");
            let (primed, ran) =
                descriptor_build(dir.path(), files, "primed", backend, optimize, false);
            let (fresh, expected) = descriptor_build(
                dir.path(),
                files,
                &format!("fresh{n}"),
                backend,
                optimize,
                false,
            );
            let (reversed, reversed_ran) = descriptor_build(
                dir.path(),
                files,
                &format!("reversed{n}"),
                backend,
                optimize,
                true,
            );
            assert_eq!(
                expected.0,
                Some(0),
                "{case}: {}",
                String::from_utf8_lossy(&expected.1)
            );
            assert_eq!(ran, expected, "{case}: what the primed build reports");
            assert_eq!(
                reversed_ran, expected,
                "{case}: what the reversed build reports"
            );
            assert!(
                primed == fresh,
                "{case}: the primed store's executable is a fresh store's"
            );
            assert!(
                reversed == fresh,
                "{case}: the reversed sources' executable is the listed sources'"
            );
        }
    }
}

/// L41: a missing runtime row propagates through an ordinary direct call,
/// even when the consumer lists every grant.
#[test]
fn package_authority_unresolved() {
    use crate::reachability::authority::{Graph, Node};
    use hirsel_core_ir::RtOp;
    let export = DefPath::from_full("fixture.test/m@1/mod/export").unwrap();
    let helper = DefPath::from_full("fixture.test/m@1/mod/helper").unwrap();
    let package = export.0.package.clone();
    let mut graph = Graph::default();
    let mut missing = Node::default();
    missing.runtime(RtOp::Closed(u8::MAX));
    let helper = graph.add(helper, missing);
    let mut root = Node::default();
    root.children.push(helper);
    graph.add(export.clone(), root);
    let error = crate::reachability::authority::test_check(&graph, &package, export, 0x7fff)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("what fixture.test/m@1/mod/helper reaches cannot be resolved"),
        "{error}"
    );
    assert!(error.contains("runtime"), "{error}");
}
