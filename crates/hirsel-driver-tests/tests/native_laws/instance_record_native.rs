// Cranelift development instance and entry records (M2). Oracle for every
// case: a build of the same sources into an empty store, from the same source
// files (debug lines name them).
fn record_request(app: &str, core: &Path, dir: &Path, store: &str) -> CheckRequest {
    let mut request = source_request(app, dir);
    request.inputs.packages[1] = PackageManifest::directory(core, package("core"), true).unwrap();
    request.store = dir.join(store);
    request
}
fn record_check(app: &str, core: &Path, dir: &Path, store: &str) -> Arc<CheckProduct> {
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(
            record_request(app, core, dir, store),
            &mut Meter::new(false),
        )
        .unwrap();
    assert!(
        product.accepted(),
        "{:?} {:?}",
        product.diagnostics,
        product.incomplete
    );
    product
}
fn core_sources() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../core/core")
}
fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        // Test sources may be read-only links; the copy is a plain, writable file.
        if entry.path().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            std::fs::write(target, std::fs::read(entry.path()).unwrap()).unwrap();
        }
    }
}
/// The entry records a native store holds.
fn entry_records(root: &Path) -> usize {
    let store = Store::cas(root).unwrap();
    store
        .record_keys()
        .unwrap()
        .into_iter()
        .filter(|key| entry_record(&store, *key).unwrap().is_some())
        .count()
}
fn executable_bytes(product: &CheckProduct, options: &NativeOptions) -> (Vec<u8>, Option<i32>) {
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let built = product.build(&entry, options).unwrap();
    let status = Command::new(&built.executable).status().unwrap().code();
    let bytes = std::fs::read(&built.executable).unwrap();
    // A slab script (Gavel CS-3) launches its host by the host's path in the
    // store that built it, so only the host's key and the image are the
    // program's: two stores' scripts differ in that path by design (CS-1).
    let Some(start) = hirsel_mod::slab::image_start(&bytes) else {
        return (bytes, status);
    };
    let launcher = std::str::from_utf8(&bytes[..start]).unwrap();
    let host = launcher.rsplit_once("/slab/").unwrap().1;
    let host = host.split_once('\'').unwrap().0;
    ([host.as_bytes(), &bytes[start..]].concat(), status)
}

/// Law: the entry record is keyed by the entry body's record address, which
/// commits to the entry module's `Result` and `Exit` rows the ABI is read
/// from. A source-backed core widens `Exit`'s alignment with a new field, so
/// `Result`'s error payload, and the status in it, moves; the program's text
/// is unchanged. In a primed store the entry record misses, the status is
/// read at its new offset, and the executable equals a fresh store's, on both
/// engines. Mutant: the entry key without the address, a
/// stale exit offset, red on the status and the bytes.
fn exit_layout_misses_the_entry_record(backend: Backend) {
    const APP: &str = "pub fn main() -> Result[(), Exit] { Error(exit_with(7u8)) }\n";
    const HELPER: &str = "\npub fn exit_with(status: u8) -> Exit { Exit(status: status) }\n";
    let dir = tempfile::tempdir().unwrap();
    let core = dir.path().join("core-sources");
    copy_tree(&core_sources(), &core);
    let prelude = std::fs::read_to_string(core.join("core.hirsel")).unwrap();
    std::fs::write(core.join("core.hirsel"), format!("{prelude}{HELPER}")).unwrap();
    let options = standalone_options(backend, dir.path());
    let primed = executable_bytes(&record_check(APP, &core, dir.path(), "store"), &options);
    assert_eq!(primed.1, Some(7), "{backend:?}: primed");
    let before = entry_records(&options.cas);
    let moved = prelude.replace(
        "pub type Exit: key {\n    status: u8\n}",
        "pub type Exit: key {\n    status: u8,\n    pad: u64\n}",
    );
    assert_ne!(moved, prelude, "the prelude declares Exit");
    std::fs::write(
        core.join("core.hirsel"),
        format!(
            "{moved}{}",
            HELPER.replace("Exit(status: status)", "Exit(status: status, pad: 0u64)")
        ),
    )
    .unwrap();
    let rebuilt = executable_bytes(&record_check(APP, &core, dir.path(), "store"), &options);
    if matches!(backend, Backend::Cranelift) {
        assert_eq!(
            entry_records(&options.cas),
            before + 1,
            "the entry record misses"
        );
    }
    let fresh = executable_bytes(
        &record_check(APP, &core, dir.path(), "fresh"),
        &configured(
            standalone_options(backend, dir.path()),
            |configured_options| {
                configured_options.cas = dir.path().join("fresh-cas");
            },
        ),
    );
    assert_eq!(rebuilt.1, Some(7), "{backend:?}: moved status");
    assert!(
        rebuilt == fresh,
        "{backend:?}: the rebuilt executable is a fresh store's"
    );
}
#[test]
#[ignore = "explicit native integration target"]
fn exit_layout_misses_the_entry_record_cranelift() {
    exit_layout_misses_the_entry_record(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn exit_layout_misses_the_entry_record_llvm() {
    exit_layout_misses_the_entry_record(Backend::Llvm);
}

/// Law: a body record whose IR is damaged at the same length keeps a valid
/// head, so check reuses it; the first request that reads the IR refuses
/// with an error naming the record, and removes it. The next request checks
/// the body again and builds a fresh store's executable. Mutant: the error
/// without the removal, red on the file and on request 2.
#[test]
#[ignore = "explicit native integration target"]
fn same_length_ir_damage_refuses_once_then_builds_fresh() {
    const APP: &str = "fn get(x: u8) -> u8 { x + 1u8 }\npub fn main() -> Result[(), Exit] { Error(Exit(status: get(6u8))) }\n";
    let dir = tempfile::tempdir().unwrap();
    let core = core_sources();
    let lines = |debug_lines| {
        configured(
            standalone_options(Backend::Cranelift, dir.path()),
            |configured_options| {
                configured_options.debug_lines = debug_lines;
            },
        )
    };
    executable_bytes(
        &record_check(APP, &core, dir.path(), "store"),
        &lines(false),
    );
    let store = Store::cas(&dir.path().join("store")).unwrap();
    let get = DefPath::from_full("app@1/main/get").unwrap();
    let (_, record) = check_index::ProgramIndex::open(&store)
        .unwrap()
        .live(&get)
        .unwrap();
    assert!(store.damage(crate::store::kind::IR, record, |b| {
        *b.last_mut().unwrap() ^= 1
    }));
    drop(store);
    // Request 1: the head is intact, so check reuses `get`; an LLVM build
    // has no object in this store, so it reads `get`'s IR.
    let first = record_check(APP, &core, dir.path(), "store");
    assert!(first.rechecked.is_empty(), "{:?}", first.rechecked);
    let error = first
        .build(
            &DefPath::from_full("app@1/main/main").unwrap(),
            &standalone_options(Backend::Llvm, dir.path()),
        )
        .err()
        .unwrap()
        .to_string();
    assert!(
        error.contains(&format!(
            "the body record {} of `{get}` is damaged behind its head",
            Store::cas(&dir.path().join("store"))
                .unwrap()
                .describe(record)
        )),
        "{error}"
    );
    assert!(
        Store::cas(&dir.path().join("store"))
            .unwrap()
            .get_body_head(record)
            .unwrap()
            .is_none(),
        "request 1 removes the damaged record"
    );
    let second = record_check(APP, &core, dir.path(), "store");
    assert!(second.rechecked.contains(&get), "{:?}", second.rechecked);
    let rebuilt = executable_bytes(&second, &lines(true));
    let fresh = executable_bytes(
        &record_check(APP, &core, dir.path(), "fresh"),
        &configured(lines(true), |configured_options| {
            configured_options.cas = dir.path().join("fresh-cas");
        }),
    );
    assert_eq!(rebuilt.1, Some(7));
    assert!(
        rebuilt == fresh,
        "request 2 builds a fresh store's executable"
    );
}

/// End-to-end CLI self-heal: a damaged body IR in a local cache heals inline on
/// both `hirsel build` and `hirsel test` without exiting 2, and a subsequent
/// unchanged `hirsel test` reports the cached test hit.
#[test]
#[ignore = "explicit native integration target"]
fn cli_build_and_test_self_heal_damaged_body_record() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let app = dir.path().join("app");
    std::fs::create_dir(&app).unwrap();
    std::fs::write(
        app.join("main.hirsel"),
        r#"
fn helper(x: u8) -> u8 { x + 1u8 }
pub fn main() -> Result[(), Exit] { Error(Exit(status: helper(6u8))) }
@test
fn checks_helper() -> Result[(), ()] waits {
    if helper(6u8) == 7u8 { Ok(()) } else { Error(()) }
}
"#,
    )
    .unwrap();
    let store_path = dir.path().join("store");
    let runtime = root.join(std::env::var_os("HIRSEL_CORE_RT_ARCHIVE").unwrap());
    let llvm = PathBuf::from(std::env::var_os("LLVM_SYS_231_PREFIX").unwrap());
    let common = |cmd: &str, extra: &[&str]| {
        let mut args = vec![
            cmd.to_owned(),
            app.display().to_string(),
            "--runtime".into(),
            runtime.display().to_string(),
            "--cc".into(),
            llvm.join("bin/clang").display().to_string(),
            "--libraries".into(),
            root.join("core").display().to_string(),
            "--source-core".into(),
            "--store".into(),
            store_path.display().to_string(),
        ];
        args.extend(extra.iter().map(|s| (*s).to_owned()));
        let output = hirsel_native_fixtures::process::tape_request_command(&args, dir.path())
            .env("XDG_CACHE_HOME", dir.path().join("cache"))
            .env_remove("LD_LIBRARY_PATH")
            .env("HIRSEL_HOST_PID", "invalid")
            .env("HIRSEL_CONTROL_FD", "4")
            .env("HIRSEL_SCRATCH", dir.path().join("absent-scratch"))
            .output()
            .unwrap();
        let stdout = String::from_utf8(output.stdout).unwrap();
        let stderr = String::from_utf8(output.stderr).unwrap();
        (output.status.code(), stdout, stderr)
    };

    // Populate the store via a Cranelift build, then damage `helper`'s IR.
    let bin = dir.path().join("out-bin");
    let (code, out, err) = common("build", &["--output", &bin.display().to_string()]);
    assert_eq!(code, Some(0), "initial build: {out}\n{err}");

    let helper = DefPath::from_full("local/app@1/main/helper").unwrap();
    let store = Store::cas(&store_path).unwrap();
    let (_, record) = check_index::ProgramIndex::open(&store)
        .unwrap()
        .live(&helper)
        .unwrap();
    assert!(store.damage(crate::store::kind::IR, record, |b| {
        *b.last_mut().unwrap() ^= 1
    }));
    drop(store);

    // An LLVM build has no object cached yet, so it reads `helper`'s damaged IR
    // and must transparently self-heal inline and exit 0.
    let llvm_bin = dir.path().join("out-llvm");
    let (code, out, err) = common(
        "build",
        &[
            "--backend",
            "llvm",
            "--output",
            &llvm_bin.display().to_string(),
        ],
    );
    assert_eq!(code, Some(0), "llvm build must self-heal: {out}\n{err}");

    // Damage `helper`'s IR again and run `hirsel test` with LLVM; it must also
    // self-heal inline, exit 0, and cache the passing test for the next run.
    let store = Store::cas(&store_path).unwrap();
    let (_, record2) = check_index::ProgramIndex::open(&store)
        .unwrap()
        .live(&helper)
        .unwrap();
    assert!(store.damage(crate::store::kind::IR, record2, |b| {
        *b.last_mut().unwrap() ^= 1
    }));
    drop(store);

    let (code, out, err) = common(
        "test",
        &[
            "--backend",
            "llvm",
            "--set",
            "tests.root_limit=1048576",
            "-j",
            "1",
        ],
    );
    assert_eq!(code, Some(0), "test must self-heal: {out}\n{err}");
    let (code, out, err) = common(
        "test",
        &[
            "--backend",
            "llvm",
            "--set",
            "tests.root_limit=1048576",
            "-j",
            "1",
        ],
    );
    assert_eq!(code, Some(0), "second test run: {out}\n{err}");
    assert!(
        out.contains("1 cached"),
        "unchanged test run must hit pass cache: {out}\n{err}"
    );
}

/// Law (985 a): every link-plan input the environment does not cover is in
/// the entry key's `policy` and in the plan the executable key takes: the
/// root limit, the grant mask, the ordered directories and the charge-report
/// path. One body, one store: each input changed in turn builds a fresh
/// store's executable. The charge-report path needs the observed runtime, so
/// its case is in //:core-memory-report. The reach record's selection and the
/// executable key take the engine, optimisation and debug rows too (R5), and
/// the instance limit: a record from a complete walk is not used under a
/// limit that walk exceeds. Mutant: a plan input left out of the plan's
/// encoding, a stale executable, red; the limit left out of the selection, a
/// build where fresh stops, red.
#[test]
#[ignore = "explicit native integration target"]
fn each_plan_input_builds_a_fresh_stores_executable() {
    const APP: &str = "pub fn main(first: Dir, second: Dir, clock: Clock) -> Result[(), Exit] { Error(Exit(status: 7u8)) }\n";
    crate::openat2_required::require();
    let dir = tempfile::tempdir().unwrap();
    let core = core_sources();
    let [a, b, c] = ["a", "b", "c"].map(|name| {
        let path = dir.path().join(name);
        std::fs::create_dir(&path).unwrap();
        path.into_os_string().into_string().unwrap()
    });
    let base = || {
        configured(
            native_options(Backend::Cranelift, dir.path()),
            |configured_options| {
                configured_options.grant_mask = 1 << grant_kind("Clock").unwrap();
                configured_options.directories = vec![a.clone(), b.clone()];
            },
        )
    };
    let variants: Vec<(&str, NativeOptions)> = vec![
        ("base", base()),
        (
            "root limit",
            configured(base(), |configured_options| {
                configured_options.root_limit = 2_097_152;
            }),
        ),
        (
            "grant mask",
            configured(base(), |configured_options| {
                configured_options.grant_mask = 0;
            }),
        ),
        (
            "directories",
            configured(base(), |configured_options| {
                configured_options.directories = vec![a.clone(), c];
            }),
        ),
        (
            "directory order",
            configured(base(), |configured_options| {
                configured_options.directories = vec![b.clone(), a.clone()];
            }),
        ),
        (
            "optimize",
            configured(base(), |configured_options| {
                configured_options.codegen = hirsel_core_ids::CodegenProfile::Speed;
            }),
        ),
        (
            "debug lines",
            configured(base(), |configured_options| {
                configured_options.debug_lines = true;
            }),
        ),
        (
            "backend",
            configured(base(), |configured_options| {
                configured_options.backend = Backend::Llvm;
            }),
        ),
        (
            "output path",
            configured(base(), |configured_options| {
                configured_options.output = dir.path().join("elsewhere");
            }),
        ),
        ("base again", base()),
    ];
    let shared = record_check(APP, &core, dir.path(), "store");
    for (n, (name, options)) in variants.into_iter().enumerate() {
        let built = executable_bytes(&shared, &options);
        let fresh = executable_bytes(
            &record_check(APP, &core, dir.path(), &format!("fresh{n}")),
            &configured(options, |configured_options| {
                configured_options.cas = dir.path().join(format!("fresh-cas{n}"));
            }),
        );
        let status = if name == "grant mask" { 103 } else { 7 };
        assert_eq!(built.1, Some(status), "{name}: exit status");
        assert!(
            built == fresh,
            "{name}: the shared store's executable is a fresh store's"
        );
    }
    // A record from a complete walk is not used under a limit the walk
    // exceeds: the build stops where a fresh store's stops.
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let limited = || {
        configured(base(), |configured_options| {
            configured_options.instance_limit = 0;
        })
    };
    assert!(
        shared.build(&entry, &limited()).is_err(),
        "instance limit: the shared store stops"
    );
    let fresh = record_check(APP, &core, dir.path(), "fresh-limit");
    assert!(
        fresh
            .build(
                &entry,
                &configured(limited(), |configured_options| {
                    configured_options.cas = dir.path().join("fresh-cas-limit");
                })
            )
            .is_err(),
        "instance limit: a fresh store stops"
    );
}

/// The instance records a store holds, with their addresses.
fn instance_records(store: &Store) -> Vec<(ContentHash, crate::native_object::Instance)> {
    store
        .record_keys()
        .unwrap()
        .into_iter()
        .filter_map(|key| {
            Some((
                key,
                decode::<crate::native_object::Instance>(&store.get(key).ok()??)?,
            ))
        })
        .collect()
}

/// Law (§11.4, closure corruption): a hit's closures feed its children's
/// arguments, so a record is a hit only while each closure's rows hash to the
/// hash it is filed under. `get`'s record is forged to carry `Q`'s rows under
/// `P`'s closure hash, stored again under its key, and `echo[P]`'s
/// record is evicted: the forged parent misses, and the build equals a fresh
/// store's. Mutant: no rehash on decode, so `echo[P]` is materialised on
/// `Q`'s rows, red.
#[test]
#[ignore = "explicit native integration target"]
fn a_forged_closure_misses_its_parent() {
    const APP: &str = "type P { a: u8, b: u64 }\ntype Q { a: u8, b: u32 }\nfn echo[T: plain](take x: T) -> T { x }\nfn get() -> u8 { echo(P(a: 7u8, b: 1u64)).a + echo(Q(a: 0u8, b: 2u32)).a }\npub fn main() -> Result[(), Exit] { Error(Exit(status: get())) }\n";
    let dir = tempfile::tempdir().unwrap();
    let core = core_sources();
    let options = standalone_options(Backend::Cranelift, dir.path());
    let primed = record_check(APP, &core, dir.path(), "store");
    assert_eq!(executable_bytes(&primed, &options).1, Some(7));
    let store = Store::cas(&options.cas).unwrap();
    let records = instance_records(&store);
    let get = DefPath::from_full("app@1/main/get").unwrap();
    let echo = DefPath::from_full("app@1/main/echo").unwrap();
    let (_, mut parent) = records
        .iter()
        .find(|(_, r)| r.identity.definition == get)
        .map(|(a, r)| {
            (
                *a,
                decode::<crate::native_object::Instance>(&encode(r).unwrap()).unwrap(),
            )
        })
        .unwrap();
    assert_eq!(
        parent.closures.len(),
        2,
        "get argues echo with P and with Q"
    );
    let child = |hash: ContentHash| {
        records
            .iter()
            .find(|(_, r)| r.identity.definition == echo && r.identity.closures == [hash])
            .map(|(a, _)| *a)
    };
    // The closure whose child is echo[P]: P's rows are the longer layout.
    let (p, q) = (parent.closures[0].clone(), parent.closures[1].clone());
    let (p, q) = if child(p.hash).is_some() {
        (p, q)
    } else {
        (q, p)
    };
    parent.closures = parent
        .closures
        .iter()
        .map(|c| {
            if c.hash == p.hash {
                Arc::new(hirsel_core_ir::Closure {
                    rows: q.rows.clone(),
                    signatures: q.signatures.clone(),
                    pointees: q.pointees.clone(),
                    hash: p.hash,
                })
            } else {
                Arc::clone(c)
            }
        })
        .collect();
    let inputs = native_inputs(&primed, &options).unwrap();
    let key = inputs
        .records
        .as_ref()
        .unwrap()
        .key(&parent.identity, parent.own)
        .unwrap();
    store.put_keyed(key, &encode(&parent).unwrap()).unwrap();
    store.forget(crate::store::kind::RECORD, child(p.hash).unwrap());
    let rebuilt = executable_bytes(&record_check(APP, &core, dir.path(), "store"), &options);
    let fresh = executable_bytes(
        &record_check(APP, &core, dir.path(), "fresh"),
        &configured(
            standalone_options(Backend::Cranelift, dir.path()),
            |configured_options| {
                configured_options.cas = dir.path().join("fresh-cas");
            },
        ),
    );
    assert_eq!(rebuilt.1, Some(7));
    assert!(
        rebuilt == fresh,
        "the forged parent misses and the build is a fresh store's"
    );
}

/// A two-package request: `app` (main.hirsel) depends on `lib` (api.hirsel)
/// and both on the source core.
fn library_request(app: &str, lib: &str, core: &Path, dir: &Path, store: &str) -> CheckRequest {
    let mut request = record_request(app, core, dir, store);
    let file = dir.join("api.hirsel");
    std::fs::write(&file, lib).unwrap();
    request.inputs.packages[0].dependencies.push(package("lib"));
    request.inputs.packages.push(PackageManifest {
        namespace: None,
        package: package("lib"),
        sources: vec![hirsel_core_resolve::ModuleSource {
            package_path: None,
            foreign: None,
            captured: None,
            file,
            modules: vec!["api".into()],
            signatures: false,
        }],
        dependencies: vec![package("core")],
        toolchain: false,
    });
    request
}
fn library_check(app: &str, lib: &str, core: &Path, dir: &Path, store: &str) -> Arc<CheckProduct> {
    Driver::new(hirsel_compiler_id::IDENTITY)
        .check_reachable_with_core_product(
            library_request(app, lib, core, dir, store),
            &dir.join(store).join("products"),
            &mut Meter::new(false),
        )
        .unwrap()
}
/// The diagnostics a build of `app@1/main/main` stops on: rule, module and
/// file span, sorted.
fn build_diagnostics(
    product: &CheckProduct,
    options: &NativeOptions,
) -> Vec<(String, String, u32, u32)> {
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let reached = product.reachable_objects(&entry, options).unwrap();
    let mut found: Vec<_> = reached
        .diagnostics
        .iter()
        .map(|d| {
            let site = product.source_site(&d.primary).unwrap();
            (d.rule.clone(), site.module, site.span.start, site.span.end)
        })
        .collect();
    found.sort();
    found
}
fn wrong_types(start: u32) -> Vec<(String, String, u32, u32)> {
    [start, start + 5]
        .map(|at| ("LANG-11".to_owned(), "lib@1/api".to_owned(), at, at + 3))
        .into()
}
const PROBE_MAIN: &str = "pub fn main() -> Result[(), Exit] { if probe() == 7u64 { Ok(()) } else { Error(Exit(status: 91u8)) } }\n";

/// Law: a build reports the diagnostics of every refused library body, also
/// behind an instance walk that stopped, and rejects unreached source refusals
/// in a primed store as in a fresh one. The store is primed by a valid build;
/// an edit then breaks `lib.api.broken` and calls it through the app's `probe`
/// so the walk stops at `probe`. Both the primed store and a fresh one report
/// both type errors at their exact source spans, whether or not `probe` calls
/// `broken`.
fn new_reachable_diagnostic(backend: Backend) {
    const VALID_LIB: &str = "pub fn broken()->u64{7}\n";
    const BROKEN_LIB: &str = "pub fn broken()->u64{let flag: bool = 1u8; 2u8}\n";
    let before = format!("fn probe() -> u64 {{ 7 }}\n{PROBE_MAIN}");
    let after = format!("fn probe() -> u64 {{ lib.api.broken() }}\n{PROBE_MAIN}");
    let dir = tempfile::tempdir().unwrap();
    let core = core_sources();
    let options = native_options(backend, dir.path());
    let primed = library_check(&before, VALID_LIB, &core, dir.path(), "store");
    assert_eq!(
        executable_bytes(&primed, &options).1,
        Some(0),
        "{backend:?}: primed"
    );
    let edited = build_diagnostics(
        &library_check(&after, BROKEN_LIB, &core, dir.path(), "store"),
        &options,
    );
    let fresh_options = configured(native_options(backend, dir.path()), |configured_options| {
        configured_options.cas = dir.path().join("fresh-cas");
    });
    let fresh = build_diagnostics(
        &library_check(&after, BROKEN_LIB, &core, dir.path(), "fresh"),
        &fresh_options,
    );
    let unreached = build_diagnostics(
        &library_check(&before, BROKEN_LIB, &core, dir.path(), "store"),
        &options,
    );
    assert_eq!(edited, wrong_types(38), "{backend:?}: primed store");
    assert_eq!(fresh, wrong_types(38), "{backend:?}: fresh store");
    assert_eq!(unreached, wrong_types(38), "{backend:?}: unreached refusal");
}
#[test]
#[ignore = "explicit native integration target"]
fn new_reachable_diagnostic_cranelift() {
    new_reachable_diagnostic(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn new_reachable_diagnostic_llvm() {
    new_reachable_diagnostic(Backend::Llvm);
}

/// Law: a library body rejected in a store is rebuilt from its repaired
/// source. The app's `probe` calls `lib.api.get`, whose body has two
/// type errors. Repairing the body must produce the empty store's executable.
fn rejected_repair(backend: Backend) {
    let app = format!("fn probe() -> u64 {{ lib.api.get() }}\n{PROBE_MAIN}");
    let dir = tempfile::tempdir().unwrap();
    let core = core_sources();
    let options = standalone_options(backend, dir.path());
    let rejected = library_check(
        &app,
        "pub fn get()->u64{let flag: bool = 1u8; 2u8}\n",
        &core,
        dir.path(),
        "store",
    );
    assert_eq!(
        build_diagnostics(&rejected, &options),
        wrong_types(35),
        "{backend:?}: rejected"
    );
    const REPAIRED: &str = "pub fn get()->u64{7}\n";
    let repaired = executable_bytes(
        &library_check(&app, REPAIRED, &core, dir.path(), "store"),
        &options,
    );
    let fresh = executable_bytes(
        &library_check(&app, REPAIRED, &core, dir.path(), "fresh"),
        &configured(
            standalone_options(backend, dir.path()),
            |configured_options| {
                configured_options.cas = dir.path().join("fresh-cas");
            },
        ),
    );
    assert_eq!(repaired.1, Some(0), "{backend:?}: repaired");
    assert!(
        repaired == fresh,
        "{backend:?}: the repaired build is a fresh store's"
    );
}
#[test]
#[ignore = "explicit native integration target"]
fn rejected_repair_cranelift() {
    rejected_repair(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn rejected_repair_llvm() {
    rejected_repair(Backend::Llvm);
}

/// How a stored file is damaged on disk.
#[derive(Clone, Copy, Debug)]
enum Damage {
    /// One flipped bit inside the object's code: a different instruction.
    Text,
    /// One flipped bit in the middle of the file.
    Middle,
    /// The second half removed.
    Truncate,
}
/// Whether a section of a relocatable object holds code: ELF names it
/// `.text` or `.text.<function>`, Mach-O `__text`.
fn code_section(name: &str) -> bool {
    name.starts_with(".text") || name == "__text"
}
/// The objects a content store holds: its relocatable blobs with code, not
/// the linked executables and detached debug files beside them.
fn stored_objects(store: &Store) -> Vec<ContentHash> {
    use object::{Object, ObjectKind, ObjectSection};
    let code = |bytes: &[u8]| {
        object::File::parse(bytes).is_ok_and(|file| {
            file.kind() == ObjectKind::Relocatable
                && file.sections().any(|s| {
                    s.name().is_ok_and(code_section)
                        && s.file_range().is_some_and(|(_, size)| size > 0)
                })
        })
    };
    let blob = crate::store::kind::BLOB;
    let names = store.blob_names().into_iter();
    names
        .filter(|&name| store.get_entry(blob, name).is_some_and(|b| code(&b)))
        .collect()
}
/// Damage the blob `name` in its pack, under its old check.
fn damage(store: &Store, name: ContentHash, how: Damage) {
    use object::{Object, ObjectSection};
    store.damage(crate::store::kind::BLOB, name, |bytes| match how {
        Damage::Text => {
            let at = object::File::parse(&**bytes)
                .unwrap()
                .sections()
                .filter(|s| s.name().is_ok_and(code_section))
                .filter_map(|s| s.file_range())
                .find(|&(_, size)| size > 0)
                .map(|(start, size)| (start + size / 2) as usize);
            if let Some(at) = at {
                bytes[at] ^= 1;
            }
        }
        Damage::Middle => {
            let at = bytes.len() / 2;
            bytes[at] ^= 1;
        }
        Damage::Truncate => bytes.truncate(bytes.len() / 2),
    });
}
const DAMAGE_APP: &str = "fn get(x: u8) -> u8 { x + 1u8 }\nfn base() -> u8 { 5u8 }\npub fn main() -> Result[(), Exit] { Error(Exit(status: get(base()))) }\n";
const DAMAGE_EDIT: &str = "fn get(x: u8) -> u8 { x + 1u8 }\nfn base() -> u8 { 6u8 }\npub fn main() -> Result[(), Exit] { Error(Exit(status: get(base()))) }\n";

/// Law: a stored object that fails its check is replaced by the bytes
/// emitted again, so the link reads a fresh store's object. Every object of a
/// primed store is damaged (a code bit, a middle bit, a truncation), then one
/// body is edited: the executable is a fresh store's, byte for byte, and the
/// next request is a plain hit. Bug caught (red at d9db58c8): `put_bare`
/// kept the damaged file because its path existed, so the edit linked it,
/// exited 0 with a wrong executable, and cached that executable; a damaged
/// symbol table failed every later link.
fn damaged_objects_build_a_fresh_stores_executable(backend: Backend) {
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    for how in [Damage::Text, Damage::Middle, Damage::Truncate] {
        let dir = tempfile::tempdir().unwrap();
        let core = core_sources();
        let options = standalone_options(backend, dir.path());
        executable_bytes(
            &record_check(DAMAGE_APP, &core, dir.path(), "store"),
            &options,
        );
        let store = Store::cas(&options.cas).unwrap();
        let objects = stored_objects(&store);
        assert!(!objects.is_empty());
        for &object in &objects {
            damage(&store, object, how);
        }
        let edited = record_check(DAMAGE_EDIT, &core, dir.path(), "store");
        let built = edited
            .build(&entry, &options)
            .unwrap_or_else(|e| panic!("{how:?}: {e}"));
        let status = Command::new(&built.executable).status().unwrap().code();
        let rebuilt = (std::fs::read(&built.executable).unwrap(), status);
        let fresh = executable_bytes(
            &record_check(DAMAGE_EDIT, &core, dir.path(), "fresh"),
            &configured(
                standalone_options(backend, dir.path()),
                |configured_options| {
                    configured_options.cas = dir.path().join("fresh-cas");
                },
            ),
        );
        assert_eq!(rebuilt.1, Some(7), "{how:?}");
        assert!(
            rebuilt == fresh,
            "{how:?}: the executable is a fresh store's"
        );
        let again = edited.build(&entry, &options).unwrap();
        assert_eq!(
            (again.compiled, again.linked),
            (0, false),
            "{how:?}: a plain hit"
        );
    }
}
#[test]
#[ignore = "explicit native integration target"]
fn damaged_objects_build_a_fresh_stores_executable_cranelift() {
    damaged_objects_build_a_fresh_stores_executable(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn damaged_objects_build_a_fresh_stores_executable_llvm() {
    damaged_objects_build_a_fresh_stores_executable(Backend::Llvm);
}

/// A damaged link slot is a miss. The relink restores its complete executable
/// and detached debug file, and the next build reuses the repaired slot.
fn damaged_executable_links_again(backend: Backend) {
    let dir = tempfile::tempdir().unwrap();
    let options = standalone_options(backend, dir.path());
    let product = record_check(DAMAGE_APP, &core_sources(), dir.path(), "store");
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let built = product.build(&entry, &options).unwrap();
    let first = std::fs::read(&built.executable).unwrap();
    assert_eq!(
        Command::new(&built.executable).status().unwrap().code(),
        Some(6)
    );
    let magic: &[u8] = if options.target.contains("apple") {
        b"\xcf\xfa\xed\xfe"
    } else {
        b"\x7fELF"
    };
    assert!(first.starts_with(magic));
    let slot = crate::testing::detached::slot_root(&options.cas)
        .join(slot_key(&options, built.identity).unwrap().to_string());
    assert!(std::fs::read(slot.join("image")).unwrap() == first);
    for file in ["image", "debug", "record"] {
        let path = slot.join(file);
        let original = std::fs::read(&path).unwrap();
        let mut damaged = original.clone();
        let middle = damaged.len() / 2;
        damaged[middle] ^= 1;
        std::fs::write(&path, damaged).unwrap();
        let again = product.build(&entry, &options).unwrap();
        assert!(again.linked, "{file} damage must miss");
        assert!(std::fs::read(&again.executable).unwrap() == first);
        assert!(std::fs::read(&path).unwrap() == original);
        assert_eq!(
            Command::new(&again.executable).status().unwrap().code(),
            Some(6)
        );
        assert!(
            !product.build(&entry, &options).unwrap().linked,
            "{file} repair must hit"
        );
    }
}
#[test]
#[ignore = "explicit native integration target"]
fn damaged_executable_links_again_cranelift() {
    damaged_executable_links_again(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn damaged_executable_links_again_llvm() {
    damaged_executable_links_again(Backend::Llvm);
}

include!("shared_store_race_native.rs");
