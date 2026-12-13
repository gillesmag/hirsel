fn reach_build(
    product: &CheckProduct,
    options: &NativeOptions,
) -> (BuildProduct, Vec<u8>, Option<i32>) {
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let built = product.build(&entry, options).unwrap();
    let status = Command::new(&built.executable).status().unwrap().code();
    let bytes = std::fs::read(&built.executable).unwrap();
    (built, bytes, status)
}
struct Step<'a> {
    app: &'a str,
    exit: i32,
    work: Option<(usize, u64)>,
}
fn reach_steps(name: &str, backend: Backend, core: &Path, steps: &[Step]) {
    let dir = tempfile::tempdir().unwrap();
    let options = standalone_options(backend, dir.path());
    for (n, step) in steps.iter().enumerate() {
        let product = record_check(step.app, core, dir.path(), "store");
        let (built, bytes, status) = reach_build(&product, &options);
        let fresh_store = dir.path().join(format!("fresh-native{n}"));
        let fresh = reach_build(
            &record_check(step.app, core, dir.path(), &format!("fresh{n}")),
            &configured(
                standalone_options(backend, dir.path()),
                |configured_options| {
                    configured_options.cas = fresh_store.join("cas");
                    configured_options.output = dir.path().join(format!("fresh-program{n}"));
                },
            ),
        );
        assert_eq!(status, Some(step.exit), "{name} step {n}: exit");
        assert!(
            bytes == fresh.1,
            "{name} step {n}: the primed store's executable is a fresh store's"
        );
        assert!(
            same_records(backend, &options.cas, &fresh_store.join("cas")),
            "{name} step {n}: the primed store's reach record is a fresh store's"
        );
        if let Some((compiled, path)) = step.work {
            assert_eq!(built.compiled, compiled, "{name} step {n}: compiled");
            if matches!(backend, Backend::Cranelift) {
                assert_eq!(built.reach.instance_path, path, "{name} step {n}: M2 path");
            }
        }
        let (again, again_bytes, _) = reach_build(&product, &options);
        assert!(again_bytes == bytes, "{name} step {n}: repeat");
        assert_eq!(
            (again.compiled, again.linked),
            (0, false),
            "{name} step {n}: a repeat is a hit"
        );
        if matches!(backend, Backend::Cranelift) {
            assert_eq!(
                (again.reach.instance_path, again.reach.objects_verified),
                (0, 0),
                "{name} step {n}: a no-change request walks and checks nothing"
            );
        }
        let store = Store::cas(&options.cas).unwrap();
        for (key, _) in reach_records(&options.cas) {
            store.forget(crate::store::kind::RECORD, key);
        }
        drop(store);
        let (_, unrecorded, _) = reach_build(&product, &options);
        assert!(
            unrecorded == bytes,
            "{name} step {n}: a build without a record"
        );
        assert!(
            same_records(backend, &options.cas, &fresh_store.join("cas")),
            "{name} step {n}: a record written without a prior is a fresh store's"
        );
    }
}
macro_rules! step {
    ($app:expr, $exit:expr) => {
        Step {
            app: $app,
            exit: $exit,
            work: None,
        }
    };
    ($app:expr, $exit:expr, $compiled:expr, $path:expr) => {
        Step {
            app: $app,
            exit: $exit,
            work: Some(($compiled, $path)),
        }
    };
}
fn reach_edit_kinds(backend: Backend) {
    let core = core_sources();
    const DEEP: &str = "fn c() -> u8 { 7u8 }\nfn b() -> u8 { c() }\nfn a() -> u8 { b() }\npub fn main() -> Result[(), Exit] { Error(Exit(status: a())) }\n";
    reach_steps(
        "R1 deep leaf",
        backend,
        &core,
        &[
            step!(DEEP, 7),
            step!(&DEEP.replace("{ 7u8 }", "{ 9u8 }"), 9, 1, 1),
        ],
    );
    const ONE: &str = "fn f() -> u8 { 3u8 }\nfn g() -> u8 { 4u8 }\npub fn main() -> Result[(), Exit] { Error(Exit(status: f())) }\n";
    reach_steps(
        "R2 calls",
        backend,
        &core,
        &[
            step!(ONE, 3),
            step!(&ONE.replace("status: f()", "status: f() + g()"), 7, 2, 2),
            step!(ONE, 3, 0, 1),
        ],
    );
    const CONSTANT: &str = "pub fn main() -> Result[(), Exit] { Error(Exit(status: 5u8)) }\n";
    reach_steps(
        "R3 constant",
        backend,
        &core,
        &[
            step!(CONSTANT, 5),
            step!(&format!("{CONSTANT}const UNUSED: u8 = 9u8\n"), 5),
            step!(CONSTANT, 5),
        ],
    );
    const HEADER: &str = "fn spare(x: u8) -> u8 { x }\npub fn main() -> Result[(), Exit] { Error(Exit(status: 6u8)) }\n";
    reach_steps(
        "R7 header",
        backend,
        &core,
        &[
            step!(HEADER, 6),
            step!(
                &HEADER.replace(
                    "fn spare(x: u8) -> u8 { x }",
                    "fn spare(x: u16) -> u16 { x }"
                ),
                6,
                0,
                0
            ),
        ],
    );
    const OTHER: &str =
        "fn k() -> u8 { 2u8 }\npub fn main() -> Result[(), Exit] { Error(Exit(status: k())) }\n";
    reach_steps(
        "R10 two programs",
        backend,
        &core,
        &[
            step!(DEEP, 7),
            step!(OTHER, 2),
            step!(DEEP, 7, 0, 4),
            step!(OTHER, 2, 0, 2),
        ],
    );
    const GLUE: &str = "fn id[T](take x: T) -> T { x }\nfn p() -> u8 { id(4u8) }\npub fn main() -> Result[(), Exit] { Error(Exit(status: p())) }\n";
    reach_steps(
        "R11 glue",
        backend,
        &core,
        &[
            step!(GLUE, 4),
            step!(&GLUE.replace("id(4u8)", "id(5u8)"), 5, 1, 1),
            step!(&GLUE.replace("id(4u8)", "id(id(5u8))"), 5, 1, 1),
        ],
    );
    reach_steps(
        "R13 trailing lines",
        backend,
        &core,
        &[step!(DEEP, 7), step!(&format!("{DEEP}\n\n\n"), 7, 0, 0)],
    );
    const ORDER: &str = "fn x() -> u8 { 1u8 }\nfn y() -> u8 { 2u8 }\npub fn main() -> Result[(), Exit] { Error(Exit(status: x() + y())) }\n";
    reach_steps(
        "R14 order",
        backend,
        &core,
        &[
            step!(ORDER, 3),
            step!(&ORDER.replace("x() + y()", "y() + x()"), 3, 1, 1),
        ],
    );
    const VALUES: &str = "fn leaf() -> u8 { 7u8 }\nfn mid() -> u8 { leaf() }\nconst DIRECT: u8 = leaf()\nconst CHAIN: u8 = mid()\nfn derive(n: u8) -> u8 { DIRECT + 2u8 * n }\nconst DERIVED: u8 = derive(CHAIN)\npub fn main() -> Result[(), Exit] { Error(Exit(status: DERIVED + DIRECT + CHAIN)) }\n";
    reach_steps(
        "R15 constant callee",
        backend,
        &core,
        &[
            step!(VALUES, 35),
            step!(&VALUES.replace("{ 7u8 }", "{ 9u8 }"), 45),
            step!(VALUES, 35),
        ],
    );
}
#[test]
#[ignore = "explicit native integration target"]
fn reach_edit_kinds_cranelift() {
    reach_edit_kinds(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn reach_edit_kinds_llvm() {
    reach_edit_kinds(Backend::Llvm);
}

fn reach_core(dir: &Path, name: &str, bump: u8) -> PathBuf {
    let core = dir.join(name);
    copy_tree(&core_sources(), &core);
    let prelude = std::fs::read_to_string(core.join("core.hirsel")).unwrap();
    std::fs::write(
        core.join("core.hirsel"),
        format!("{prelude}\npub fn exit_with(status: u8) -> Exit {{ Exit(status: status + {bump}u8) }}\n"),
    )
    .unwrap();
    core
}
#[test]
#[ignore = "explicit native integration target"]
fn reach_two_images_and_a_shadowing_name() {
    const APP: &str = "pub fn main() -> Result[(), Exit] { Error(exit_with(7u8)) }\n";
    let dir = tempfile::tempdir().unwrap();
    let [a, b] =
        [("core-a", 0), ("core-b", 1)].map(|(name, bump)| reach_core(dir.path(), name, bump));
    let options = standalone_options(Backend::Cranelift, dir.path());
    for (n, (core, exit)) in [(&a, 7), (&b, 8), (&a, 7), (&b, 8)].into_iter().enumerate() {
        let (built, bytes, status) =
            reach_build(&record_check(APP, core, dir.path(), "store"), &options);
        let fresh = reach_build(
            &record_check(APP, core, dir.path(), &format!("fresh{n}")),
            &configured(
                standalone_options(Backend::Cranelift, dir.path()),
                |configured_options| {
                    configured_options.cas = dir.path().join(format!("fresh-cas{n}"));
                    configured_options.output = dir.path().join(format!("fresh-program{n}"));
                },
            ),
        );
        assert_eq!(status, Some(exit), "core {n}");
        assert!(bytes == fresh.1, "core {n}: a fresh store's executable");
        if n >= 1 {
            let compiled = usize::from(n == 1);
            assert_eq!(
                (built.compiled, built.reach.instance_path),
                (compiled, 1),
                "core {n}"
            );
        }
    }
    let shadow =
        format!("{APP}fn exit_with(status: u8) -> Exit {{ Exit(status: status + 2u8) }}\n");
    reach_steps(
        "shadowing name",
        Backend::Cranelift,
        &a,
        &[step!(APP, 7), step!(&shadow, 9), step!(APP, 7)],
    );
}

#[test]
#[ignore = "explicit native integration target"]
fn reach_two_cores_release() {
    const APP: &str = "pub fn main() -> Result[(), Exit] { Error(exit_with(7u8)) }\n";
    let dir = tempfile::tempdir().unwrap();
    let [a, b] =
        [("core-a", 0), ("core-b", 1)].map(|(name, bump)| reach_core(dir.path(), name, bump));
    let mut options = native_options(Backend::Llvm, dir.path());
    options.codegen = hirsel_core_ids::CodegenProfile::Speed;
    options.keep_image = false;
    let store = Store::cas(&options.cas).unwrap();
    for (n, (core, exit)) in [(&a, 7), (&b, 8), (&a, 7), (&b, 8)].into_iter().enumerate() {
        let product = record_check(APP, core, dir.path(), "store");
        let (built, bytes, status) = reach_build(&product, &options);
        assert_eq!(status, Some(exit), "core {n}");
        if n >= 2 {
            assert_eq!(built.compiled, 0, "core {n}: built before");
        }
        let mut units = 0;
        for key in store.record_keys().unwrap() {
            if store
                .get(key)
                .unwrap()
                .is_some_and(|p| super::release::is_unit_record(&p))
            {
                store.forget(crate::store::kind::RECORD, key);
                units += 1;
            }
        }
        assert!(units >= 1, "core {n}: a unit record");
        let (again, again_bytes, _) = reach_build(&product, &options);
        assert_eq!(again.compiled, 0, "core {n}: every part is reused");
        assert!(again_bytes == bytes, "core {n}: the same executable");
    }
}

#[test]
#[ignore = "explicit native integration target"]
fn release_part_constant_names_its_own_function() {
    const APP: &str = "type N: shareable + send {\n    value: u64,\n    tail: Option[Arc[N]]\n}\nfn sum(node: Arc[N]) -> u64 {\n    node.value + match node.tail {\n        Some(t) => sum(t),\n        None => 0u64\n    }\n}\npub fn main() -> Result[(), Exit] {\n    let mut root: Option[Arc[N]] = None\n    for i in 1u64 .. 5u64 {\n        let old = replace(mut root, None)\n        root = Some(arc.new(N(value: i, tail: take old)))\n    }\n    let total = match root {\n        Some(r) => sum(r),\n        None => 0u64\n    }\n    Error(Exit(status: int.truncate(total)))\n}\n";
    let dir = tempfile::tempdir().unwrap();
    let mut options = native_options(Backend::Llvm, dir.path());
    options.codegen = hirsel_core_ids::CodegenProfile::Speed;
    let (_, _, status) = reach_build(
        &record_check(APP, &core_sources(), dir.path(), "store"),
        &options,
    );
    assert_eq!(status, Some(10));
}

#[test]
#[ignore = "explicit native integration target"]
fn release_compact_width_is_each_blobs_own() {
    const APP: &str = "@compact(u16)\ntype E {\n    xs: FixedSpan[u32],\n    id: u16\n}\n\nfn value(e: E) -> u64 {\n    match span.get(e.xs, 2) {\n        Some(k) => {\n            let id: u64 = int.widen(e.id)\n            let x: u64 = int.widen(k)\n            id * 1000 + span.len(e.xs) * 100 + x\n        },\n        None => 0\n    }\n}\n\nfn three() -> List[u32] {\n    let mut xs: List[u32] = list.new()\n    let _ = list.push(mut xs, 4)\n    let _ = list.push(mut xs, 6)\n    let _ = list.push(mut xs, 9)\n    xs\n}\n\nfn alone(r: Region) -> Result[E in r, BuildError] {\n    match build_stream_in(r, bytes 64, fn(take w: Writer[E, in r]) -> Result[Child[E], BuildError] {\n        emit(take w, E(xs: three(), id: 7))\n    }) {\n        Ok(take b) => Ok(finish(take b)),\n        Error(e) => Error(e),\n    }\n}\n\nfn many(r: Region) -> Result[SeqSpan[E] in r, BuildError] {\n    match build_stream_in(r, bytes 256, fn(take w: Writer[SeqSpan[E], in r]) -> Result[Child[SeqSpan[E]], BuildError] {\n        writer.append(mut w, fn(take x: Writer[E, in r]) -> Result[Child[E], BuildError] {\n            emit(take x, E(xs: three(), id: 5))\n        })?\n        writer.append(mut w, fn(take x: Writer[E, in r]) -> Result[Child[E], BuildError] {\n            emit(take x, E(xs: three(), id: 8))\n        })?\n        writer.close(take w)\n    }) {\n        Ok(take b) => Ok(finish(take b)),\n        Error(e) => Error(e),\n    }\n}\n\npub fn main() -> Result[(), Exit] {\n    let got = region r {\n        let a = match alone(r) {\n            Ok(e) => value(e),\n            Error(_) => 1,\n        }\n        let b = match many(r) {\n            Ok(xs) => match seq.get(seq.index_in(r, xs), 1) {\n                Some(e) => value(e),\n                None => 2,\n            },\n            Error(_) => 4,\n        }\n        let ok_a: u64 = if a == 7309 { 1 } else { 0 }\n        let ok_b: u64 = if b == 8309 { 2 } else { 0 }\n        ok_a + ok_b\n    }\n    Error(Exit(status: int.truncate(got)))\n}\n";
    let dir = tempfile::tempdir().unwrap();
    let mut options = native_options(Backend::Llvm, dir.path());
    options.codegen = hirsel_core_ids::CodegenProfile::Speed;
    let (_, _, status) = reach_build(
        &record_check(APP, &core_sources(), dir.path(), "store"),
        &options,
    );
    assert_eq!(status, Some(3));
}

#[test]
#[ignore = "explicit native integration target"]
fn release_part_alone_is_the_part_beside_other_misses() {
    const P: &str = "type N: shareable + send {\n    value: u64,\n    tail: Option[Arc[N]]\n}\nfn sum(node: Arc[N]) -> u64 {\n    node.value + match node.tail {\n        Some(t) => sum(t),\n        None => 0u64\n    }\n}\nfn build(last: u64) -> Option[Arc[N]] {\n    let mut root: Option[Arc[N]] = None\n    for i in 1u64 .. last {\n        let old = replace(mut root, None)\n        root = Some(arc.new(N(value: i, tail: take old)))\n    }\n    root\n}\npub fn main() -> Result[(), Exit] {\n    let a = match build(LAST) {\n        Some(r) => sum(r),\n        None => 0u64\n    }\n    let b = match build(3u64) {\n        Some(r) => sum(r),\n        None => 0u64\n    }\n    let mut s = string.new()\n    let _ = string.push(mut s, \"\\(a)\")\n    let _ = string.push_char(mut s, ' ')\n    let _ = string.push(mut s, \"\\(b)\")\n    let n = string.byte_len(s)\n    let mut acc = a + b\n    for i in 0u64 .. n {\n        let parsed: Result[i64, ParseError] = int.parse(string.slice(s, i, n))\n        acc = acc + match parsed {\n            Ok(v) => int.truncate(v),\n            Error(_) => 1u64\n        }\n    }\n    Error(Exit(status: int.truncate(acc)))\n}\n";
    for debug_lines in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let [first, second] = ["6u64", "7u64"].map(|last| P.replace("LAST", last));
        let mut options = native_options(Backend::Llvm, dir.path());
        options.codegen = hirsel_core_ids::CodegenProfile::Speed;
        options.debug_lines = debug_lines;
        let (cold, _, status) = reach_build(
            &record_check(&first, &core_sources(), dir.path(), "store"),
            &options,
        );
        assert_eq!(status, Some(24), "debug lines {debug_lines}");
        let (mixed, bytes, status) = reach_build(
            &record_check(&second, &core_sources(), dir.path(), "store"),
            &options,
        );
        assert_eq!(status, Some(30), "debug lines {debug_lines}");
        assert!(
            mixed.compiled >= 1 && mixed.compiled < cold.compiled,
            "debug lines {debug_lines}: a mixed build ({} of {} parts)",
            mixed.compiled,
            cold.compiled
        );
        let fresh_parts = dir.path().join("fresh-cas");
        let (fresh_build, fresh_bytes, _) = reach_build(
            &record_check(&second, &core_sources(), dir.path(), "fresh"),
            &configured(
                native_options(Backend::Llvm, dir.path()),
                |configured_options| {
                    configured_options.cas = fresh_parts.clone();
                    configured_options.output = dir.path().join("fresh-program");
                    configured_options.codegen = hirsel_core_ids::CodegenProfile::Speed;
                    configured_options.debug_lines = debug_lines;
                },
            ),
        );
        assert_eq!(
            fresh_build.compiled, cold.compiled,
            "debug lines {debug_lines}: a fresh build generates every part"
        );
        let (primed, fresh) = (cached_objects(&options.cas), cached_objects(&fresh_parts));
        let shared = fresh
            .keys()
            .filter(|name| primed.contains_key(*name))
            .count();
        assert!(
            shared >= 2,
            "debug lines {debug_lines}: parts in both stores"
        );
        for (name, object) in &fresh {
            if let Some(alone) = primed.get(name) {
                assert!(
                    alone == object,
                    "debug lines {debug_lines}: part {name:?} alone and beside the other misses"
                );
            }
        }
        assert!(
            bytes == fresh_bytes,
            "debug lines {debug_lines}: the executable"
        );
    }
}

include!("release_partition_native.rs");

fn reach_records(root: &Path) -> Vec<(ContentHash, Vec<u8>)> {
    let store = Store::cas(root).unwrap();
    let mut records: Vec<_> = store
        .record_keys()
        .unwrap()
        .into_iter()
        .filter_map(|key| {
            let record = store.get(key).ok()??;
            read_reach(record.clone()).map(|_| (key, record))
        })
        .collect();
    records.sort();
    records
}
fn same_records(backend: Backend, primed: &Path, fresh: &Path) -> bool {
    let records = reach_records(fresh);
    match (backend, records.as_slice()) {
        (Backend::Cranelift, [record]) => reach_records(primed).contains(record),
        (Backend::Llvm, []) => reach_records(primed).is_empty(),
        _ => panic!("{backend:?}: {} fresh reach records", records.len()),
    }
}
const REACH_APP: &str = "fn get(x: u8) -> u8 { x + 1u8 }\nfn base() -> u8 { 5u8 }\npub fn main() -> Result[(), Exit] { Error(Exit(status: get(base()))) }\n";

#[test]
#[ignore = "explicit native integration target"]
fn reach_damaged_record_walks_again() {
    let core = core_sources();
    for how in [Damage::Middle, Damage::Truncate] {
        let dir = tempfile::tempdir().unwrap();
        let options = native_options(Backend::Cranelift, dir.path());
        let product = record_check(REACH_APP, &core, dir.path(), "store");
        let (_, first, _) = reach_build(&product, &options);
        let records = reach_records(&options.cas);
        assert_eq!(records.len(), 1, "{how:?}: one reach record");
        let store = Store::cas(&options.cas).unwrap();
        assert!(store.damage(
            crate::store::kind::RECORD,
            records[0].0,
            |bytes| match how {
                Damage::Middle => {
                    let at = bytes.len() / 2;
                    bytes[at] ^= 1;
                }
                _ => bytes.truncate(bytes.len() / 2),
            }
        ));
        drop(store);
        let (built, bytes, status) = reach_build(&product, &options);
        assert_eq!(status, Some(6), "{how:?}");
        assert!(bytes == first, "{how:?}: the first build's executable");
        assert!(
            built.reach.instance_path > 0,
            "{how:?}: the damaged record is not used"
        );
        let (again, _, _) = reach_build(&product, &options);
        assert_eq!(
            again.reach.instance_path, 0,
            "{how:?}: the new record is used"
        );
    }
}

#[test]
#[ignore = "explicit native integration target"]
fn reach_replaced_objects_build_a_fresh_stores_executable() {
    let core = core_sources();
    let dir = tempfile::tempdir().unwrap();
    let options = standalone_options(Backend::Cranelift, dir.path());
    reach_build(
        &record_check(REACH_APP, &core, dir.path(), "store"),
        &options,
    );
    let store = Store::cas(&options.cas).unwrap();
    let objects = stored_objects(&store);
    assert!(objects.len() >= 2);
    let blob = crate::store::kind::BLOB;
    let bytes: Vec<_> = objects
        .iter()
        .map(|&o| store.get_entry(blob, o).unwrap())
        .collect();
    for (i, &object) in objects.iter().enumerate() {
        assert!(store.forge(blob, object, |b| *b = bytes[(i + 1) % bytes.len()].clone()));
    }
    let edited = REACH_APP.replace("{ 5u8 }", "{ 6u8 }");
    let (built, rebuilt, status) =
        reach_build(&record_check(&edited, &core, dir.path(), "store"), &options);
    let fresh = reach_build(
        &record_check(&edited, &core, dir.path(), "fresh"),
        &configured(
            standalone_options(Backend::Cranelift, dir.path()),
            |configured_options| {
                configured_options.cas = dir.path().join("fresh-cas");
                configured_options.output = dir.path().join("fresh-program");
            },
        ),
    );
    assert_eq!(status, Some(7));
    assert!(rebuilt == fresh.1, "a fresh store's executable");
    let n = objects.len();
    assert_eq!(
        (
            built.compiled,
            built.reach.objects_refused,
            built.reach.objects_verified
        ),
        (n, n as u64 - 1, n as u64),
        "compiled, refused and checked objects"
    );
}

#[test]
#[ignore = "explicit native integration target"]
fn parallel_builds_launch_at_once() {
    const APP: &str =
        "fn leaf()->u8{19u8}\npub fn main()->Result[(),Exit]{Error(Exit(status:leaf()))}\n";
    let core = core_sources();
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    for (backend, optimize) in [
        (Backend::Cranelift, false),
        (Backend::Llvm, false),
        (Backend::Llvm, true),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let barrier = std::sync::Barrier::new(8);
        let refused: usize = std::thread::scope(|scope| {
            let threads: Vec<_> = (0..8)
                .map(|thread| {
                    let (dir, core, entry, barrier) = (dir.path(), &core, &entry, &barrier);
                    scope.spawn(move || {
                        let here = dir.join(format!("thread-{thread}"));
                        std::fs::create_dir_all(&here).unwrap();
                        let product = record_check(APP, core, &here, "check");
                        let mut options =
                            configured(native_options(backend, &here), |configured_options| {
                                configured_options.cas = dir.join("shared-cas");
                                configured_options.codegen =
                                    hirsel_core_ids::CodegenProfile::native_default(optimize);
                            });
                        barrier.wait();
                        let mut refused = 0;
                        for n in 0..16 {
                            options.output = here.join(format!("program-{n}"));
                            let built = product.build(entry, &options).unwrap();
                            match Command::new(&built.executable).status() {
                                Err(e) if e.raw_os_error() == Some(libc::ETXTBSY) => refused += 1,
                                status => assert_eq!(status.unwrap().code(), Some(19)),
                            }
                        }
                        refused
                    })
                })
                .collect();
            threads.into_iter().map(|t| t.join().unwrap()).sum()
        });
        assert_eq!(
            refused, 0,
            "{backend:?} release={optimize}: launches refused with ETXTBSY"
        );
    }
}

fn reach_files_build(
    dir: &Path,
    project: &str,
    files: &[(&str, &str)],
    store: &str,
    backend: Backend,
) -> (Vec<u8>, (Option<i32>, Vec<u8>)) {
    let libraries = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../core");
    let project = dir.join(project);
    if project.exists() {
        std::fs::remove_dir_all(&project).unwrap();
    }
    std::fs::create_dir_all(&project).unwrap();
    std::fs::create_dir_all(dir.join("cache")).unwrap();
    for (name, source) in files {
        std::fs::write(project.join(name), source).unwrap();
    }
    let request =
        CheckRequest::program(&project, &libraries, &dir.join(store).join("check")).unwrap();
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
    options.cas = dir.join(store).join("native");
    options.output = dir.join(store).join("program");
    options.debug_lines = true;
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

#[test]
#[ignore = "explicit native integration target"]
fn reach_source_places_are_the_current_sources() {
    const MAIN: &str = "pub fn main() -> Result[(), Exit] {\n    if string.starts_with(\"ab\", \"a\") && other.f(200u8) > 0u8 { Ok(()) } else { Error(Exit(status: 3)) }\n}\n";
    const OTHER: &str = "pub fn f(x: u8) -> u8 {\n    x + 100u8\n}\n";
    const SPARE: &str = "pub fn unused() -> u8 { 1u8 }\n";
    let moved_main = "pub fn main() -> Result[(), Exit] {\n    if string.starts_with(\"ab\", \"a\") && f(200u8) > 0u8 { Ok(()) } else { Error(Exit(status: 3)) }\n}\nfn f(x: u8) -> u8 {\n    x + 100u8\n}\n";
    let shifted = format!("pub fn g() -> u8 {{\n    2u8\n}}\n{OTHER}");
    let blank = format!("\n\n\n{OTHER}");
    let steps: [&[(&str, &str)]; 6] = [
        &[
            ("main.hirsel", MAIN),
            ("other.hirsel", OTHER),
            ("spare.hirsel", SPARE),
        ],
        &[
            ("main.hirsel", MAIN),
            ("other.hirsel", &blank),
            ("spare.hirsel", SPARE),
        ],
        &[
            ("main.hirsel", MAIN),
            ("other.hirsel", OTHER),
            ("spare.hirsel", "\n\npub fn unused() -> u8 { 2u8 }\n"),
        ],
        &[
            ("aaa.hirsel", SPARE),
            ("main.hirsel", MAIN),
            ("other.hirsel", OTHER),
            ("spare.hirsel", SPARE),
        ],
        &[
            ("aaa.hirsel", SPARE),
            ("main.hirsel", MAIN),
            ("other.hirsel", &shifted),
            ("spare.hirsel", SPARE),
        ],
        &[
            ("aaa.hirsel", SPARE),
            ("main.hirsel", moved_main),
            ("other.hirsel", SPARE),
            ("spare.hirsel", SPARE),
        ],
    ];
    let lines = [
        "local/app@1/other.hirsel:2",
        "local/app@1/other.hirsel:5",
        "local/app@1/other.hirsel:2",
        "local/app@1/other.hirsel:2",
        "local/app@1/other.hirsel:5",
        "local/app@1/main.hirsel:5",
    ];
    let dir = tempfile::tempdir().unwrap();
    for (n, files) in steps.iter().enumerate() {
        let (primed, ran) =
            reach_files_build(dir.path(), "app", files, "primed", Backend::Cranelift);
        let (fresh, expected) = reach_files_build(
            dir.path(),
            "app",
            files,
            &format!("fresh{n}"),
            Backend::Cranelift,
        );
        assert_eq!(
            ran.0,
            Some(101),
            "step {n}: {:?}",
            String::from_utf8_lossy(&ran.1)
        );
        assert!(
            String::from_utf8_lossy(&ran.1).contains(lines[n]),
            "step {n}: {}",
            String::from_utf8_lossy(&ran.1)
        );
        assert_eq!(ran, expected, "step {n}: what the program reports");
        assert!(
            primed == fresh,
            "step {n}: the primed store's executable is a fresh store's"
        );
    }
}

include!("reach_code_records_native.rs");

#[test]
fn release_generic_callback_mutates_word_variants_in_place() {
    let source = r#"
type Flag = Off | On
type Answer = Missing | Found(bool)
fn update[T](mut value: T, f: scoped fn(mut T)) { f(mut value) }
fn probe() -> u64 {
    let mut flag: Flag = Off
    update(mut flag, fn(mut f: Flag) { f = On })
    let mut answer: Answer = Missing
    update(mut answer, fn(mut a: Answer) { a = Found(true) })
    match flag {
        On => match answer {
            Found(true) => 3,
            _ => 1,
        },
        Off => 2,
    }
}
"#;
    let dir = tempfile::tempdir().unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(
            crate::tests::request(source, dir.path()),
            &mut Meter::new(false),
        )
        .unwrap();
    assert!(
        product.accepted(),
        "{:?} {:?}",
        product.diagnostics,
        product.incomplete
    );
    let entry = DefPath::from_full("app@1/main/probe").unwrap();
    let reached = product
        .reachable(&entry, hirsel_core_driver::InstanceLimit::fixed(64))
        .unwrap();
    let keys = reached.require().unwrap();
    let mut modules = keys
        .iter()
        .map(|k| Cow::Borrowed(materialized(&reached).get(k).ir().unwrap()))
        .collect();
    crate::callable_variants::prepare(
        &mut modules,
        keys,
        materialized(&reached),
        crate::callable_variants::Roots::Entry(&entry),
        hirsel_core_driver::InstanceLimit::fixed(64),
    )
    .unwrap();
    let (mut joined, root) = release::join_modules(&Identity::plain(entry), keys, modules, |k| {
        materialized(&reached).get(k).function
    })
    .unwrap();
    hirsel_core_ir::residue::specialize(&mut joined, Some(&[root]));
    assert_eq!(
        hirsel_core_eval::run(&joined, root, &[], 1 << 20).outcome,
        hirsel_core_eval::Outcome::Returned(vec![3])
    );
}

#[cfg(test)]
fn cached_objects(root: &Path) -> std::collections::BTreeMap<ContentHash, Vec<u8>> {
    let store = crate::store::Store::cas(root).unwrap();
    store
        .record_keys()
        .unwrap()
        .into_iter()
        .filter_map(|key| {
            Some((
                key,
                crate::native_object::load(&store, key).unwrap()?.1.bytes,
            ))
        })
        .collect()
}
