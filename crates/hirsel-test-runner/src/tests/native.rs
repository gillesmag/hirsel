const PROG4_SOURCE: &str = r#"
fn private_answer() -> u64 { 7u64 }
fn deep() -> u64 { deep() + 1u64 }
resource type Bad { divisor: u64 } drop(r) { let _ = 1u64 / r.divisor; }
@test
fn good() -> Result[(), ()] { if private_answer() == 7u64 { Ok(()) } else { Error(()) } }
@test
fn error() -> Result[(), ()] { Error(()) }
@test
fn exit_zero() -> Result[(), Exit] { Error(Exit(status: 0)) }
@test
fn exit_seven() -> Result[(), Exit] { Error(Exit(status: 7)) }
@test
fn failed() -> Result[(), ()] { fail("test failure") }
@test
fn stopped() -> Result[(), ()] { let _ = deep(); Ok(()) }
@test
fn own_error() -> Result[(), Bad] { Error(result.unwrap(Bad(divisor: 0u64))) }
@test
fn own_success() -> Result[(), Bad] { Ok(()) }
@test
fn allocation() -> Result[(), Capacity] {
    let mut values: Bytes = list.new()
    list.try_reserve(mut values, 8u64)
}
@test
fn raised_allocation() -> Result[(), ()] { let _: Bytes = list.with_capacity(8u64); Ok(()) }
@test
fn granted(out: Stdout) -> Result[(), ()] waits { result.unwrap(stdout.write(out, "test ran\n")); Ok(()) }
"#;
const ROOT_LIMIT_HINT: &str =
    " (root limit 288 bytes, raise build.root_limit for builds or tests.root_limit for tests)\n";

#[test]
#[ignore = "explicit native integration target"]
fn prog4_root_limit_refusal_names_both_settings() {
    let dir = tempfile::tempdir().unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(
            prog4_request(PROG4_SOURCE, dir.path()),
            &mut Meter::new(false),
        )
        .unwrap();
    let mut options = native_options(Backend::Cranelift, dir.path());
    options.root_limit = 288;
    let test = DefPath::from_full("app@1/main/raised_allocation").unwrap();
    let outcome = TestProduct(&product).run_test(&test, &options).unwrap();
    assert_eq!(outcome.output.status.code(), Some(101));
    let stderr = String::from_utf8(outcome.output.stderr).unwrap();
    assert!(
        stderr.starts_with("Capacity(requested: 8, available: 0) at "),
        "{stderr}"
    );
    assert!(stderr.ends_with(ROOT_LIMIT_HINT), "{stderr}");
}

fn prog4_request(source: &str, dir: &Path) -> CheckRequest {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut request = source_request(source, dir);
    request.entry = None;
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    request
}

fn prog4_runs(backend: Backend) {
    let dir = tempfile::tempdir().unwrap();
    let request = prog4_request(PROG4_SOURCE, dir.path());
    // Fresh and disk-reused products must discover the same tests, without
    // retaining a live Program or checking their source a second time.
    Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request.clone(), &mut Meter::new(false))
        .unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    assert!(
        product.accepted(),
        "{:?} {:?}",
        product.diagnostics,
        product.incomplete
    );
    assert!(product.rechecked.is_empty());
    assert_eq!(
        product
            .tests()
            .map(|d| d.0.name.as_str())
            .collect::<Vec<_>>(),
        [
            "allocation",
            "error",
            "exit_seven",
            "exit_zero",
            "failed",
            "good",
            "granted",
            "own_error",
            "own_success",
            "raised_allocation",
            "stopped"
        ]
    );
    let mut options = native_options(backend, dir.path());
    let test = |name: &str| DefPath::from_full(&format!("app@1/main/{name}")).unwrap();
    // Gavel CS-3: once the first run has linked the store's slab host, a pure
    // Cranelift test links no executable, so no later run starts a link editor.
    let mut linking = None;
    for (name, limit, grants, code, stdout, stderr) in [
        // PROG-3: a test run is a run, so `Error(e)`, `E` not `Exit`, writes
        // `error: ` and `e` as Hirsel source.
        ("error", 4096, 0, 1, "", "error: ()\n"),
        ("exit_zero", 4096, 0, 1, "", ""),
        ("exit_seven", 4096, 0, 7, "", ""),
        ("failed", 4096, 0, 101, "", "Fail"),
        ("stopped", 4096, 0, 101, "", "Stack at app@1/main.hirsel:"),
        ("own_error", 4096, 0, 101, "", "Division"),
        ("own_success", 288, 0, 0, "", ""),
        // No room beyond main's 288: reserving 8 one-byte elements asks for 8.
        (
            "allocation",
            288,
            0,
            1,
            "",
            "error: Capacity(requested: 8, available: 0)\n",
        ),
        ("allocation", 296, 0, 0, "", ""),
        (
            "raised_allocation",
            288,
            0,
            101,
            "",
            "Capacity(requested: 8, available: 0) at app@1/main.hirsel:",
        ), // and the root limit's hint
        (
            "good",
            287,
            0,
            103,
            "",
            "not started: the root limit is below main's startup charge of 288 bytes\n",
        ),
        (
            "granted",
            4096,
            0,
            103,
            "",
            "not started: grant `Stdout` for parameter `out` is not in the run's configuration; pass --grant Stdout\n",
        ),
        ("granted", 4096, 1 << 4, 0, "test ran\n", ""),
        // A stop and every other failed outcome leave this last run unaffected.
        ("good", 288, 0, 0, "", ""),
    ] {
        options.output = dir.path().join(format!("{name}-{limit}-{grants}"));
        options.root_limit = limit;
        options.grant_mask = grants;
        let outcome = TestProduct(&product)
            .run_test(&test(name), &options)
            .unwrap();
        assert_eq!(outcome.passed(), code == 0, "{name}: {outcome:?}");
        assert_eq!(
            outcome.output.status.code(),
            Some(code),
            "{name}: {outcome:?}"
        );
        assert_eq!(outcome.output.stdout, stdout.as_bytes(), "{name}");
        if matches!(
            name,
            "failed" | "stopped" | "own_error" | "raised_allocation"
        ) {
            let lines = String::from_utf8(outcome.output.stderr).unwrap();
            assert_eq!(lines.lines().count(), 1, "{name}: {lines}");
            assert!(lines.starts_with(stderr), "{name}: {lines}");
            assert!(
                name != "raised_allocation" || lines.ends_with(ROOT_LIMIT_HINT),
                "{lines}"
            );
        } else {
            assert_eq!(outcome.output.stderr, stderr.as_bytes(), "{name}");
        }
        linking.get_or_insert_with(|| Meter::new(false));
    }
    if backend == Backend::Cranelift {
        let mut linking = linking.unwrap();
        linking.finish("runs");
        assert_eq!(linking.result.counters.linker_launches, 0);
    }
    assert!(
        TestProduct(&product)
            .run_test(&test("private_answer"), &options)
            .is_err()
    );
}

fn prog4_pass_cache(backend: Backend) {
    use crate::test_run::{Runner, Source, TestCache};
    use std::time::Duration;

    let dir = tempfile::tempdir().unwrap();
    let check = |source: &str| {
        let product = Driver::new(hirsel_compiler_id::IDENTITY)
            .check(prog4_request(source, dir.path()), &mut Meter::new(false))
            .unwrap();
        assert!(
            product.accepted(),
            "{:?} {:?}",
            product.diagnostics,
            product.incomplete
        );
        product
    };
    let product = check(PROG4_SOURCE);
    let cache = TestCache::open(&dir.path().join("passes")).unwrap();
    let test = |name: &str| DefPath::from_full(&format!("app@1/main/{name}")).unwrap();
    let base = native_options(backend, dir.path());
    let run = |product: &CheckProduct, name, options: &NativeOptions, rerun| {
        TestProduct(product)
            .run_test_reusing(
                &test(name),
                options,
                None,
                &Runner::Native,
                Some(&cache),
                rerun,
            )
            .unwrap()
    };
    for (warm, rerun) in [(false, false), (true, false), (true, true), (true, false)] {
        for (name, limit, grants, code) in [
            ("allocation", 296, 0, 0),
            ("error", 4096, 0, 1),
            ("exit_seven", 4096, 0, 7),
            ("exit_zero", 4096, 0, 1),
            ("failed", 4096, 0, 101),
            ("good", 288, 0, 0),
            ("granted", 4096, 1 << 4, 0),
            ("own_error", 4096, 0, 101),
            ("own_success", 288, 0, 0),
            ("stopped", 4096, 0, 101),
        ] {
            let options = {
                let mut configured = base.clone();
                configured.root_limit = limit;
                configured.grant_mask = grants;
                configured
            };
            let (outcome, source) = run(&product, name, &options, rerun);
            let expected = if warm && !rerun && code == 0 && grants == 0 {
                Source::Cached
            } else {
                Source::Executed
            };
            assert_eq!(source, expected, "{name}");
            assert_eq!(
                outcome.output.status.code(),
                Some(code),
                "{name}: {outcome:?}"
            );
            assert_eq!(outcome.passed(), code == 0, "{name}");
            if name == "granted" {
                assert_eq!(outcome.output.stdout, b"test ran\n");
            }
        }
    }

    // G4: a test's linked image is a derived product with one consumer, so no
    // run above kept one. By the ELF header (e_type 2 EXEC, 3 DYN; objects
    // and prelinked units are 1 REL): no file under the content store is a
    // linked test executable, and no link slot exists. The only linked ELF
    // allowed here is the shared slab host, which has no test code.
    let mut pending = vec![base.cas.clone()];
    while let Some(directory) = pending.pop() {
        assert_ne!(directory.file_name().unwrap(), "links", "{directory:?}");
        for entry in std::fs::read_dir(&directory).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                pending.push(path);
                continue;
            }
            let bytes = std::fs::read(&path).unwrap();
            let linked = bytes.starts_with(b"\x7fELF")
                && bytes.len() > 17
                && matches!(u16::from_le_bytes([bytes[16], bytes[17]]), 2 | 3);
            if linked {
                use object::{Object, ObjectSymbol};
                assert_eq!(
                    path.parent(),
                    Some(base.cas.join("slab").as_path()),
                    "a linked test executable in the store: {path:?}"
                );
                let file = object::File::parse(bytes.as_slice()).unwrap();
                assert!(
                    file.symbols()
                        .any(|symbol| symbol.name() == Ok("hirsel_core_slab_symbols")),
                    "not a slab host: {path:?}"
                );
            }
            assert!(
                hirsel_mod::slab::image_start(&bytes).is_none(),
                "a linked test slab in the store: {path:?}"
            );
        }
    }

    let limited = {
        let mut configured = base.clone();
        configured.root_limit = 288;
        configured
    };
    let undelivered = {
        let mut configured = limited.clone();
        configured.output = dir.path().join("unused-output");
        configured
    };
    let (_, source) = run(&product, "good", &undelivered, false);
    assert_eq!(source, Source::Cached);
    assert!(!undelivered.output.exists());
    // Coverage "Off is off": a plain pass is not served as a coverage pass.
    let covered = {
        let mut configured = limited.clone();
        configured.coverage = Some([package("app")].into());
        configured
    };
    let (outcome, source) = run(&product, "good", &covered, false);
    assert_eq!(source, Source::Executed, "{outcome:?}");
    assert!(outcome.passed(), "{outcome:?}");
    if backend == Backend::Cranelift {
        // A pass carries its profile: the cached pass reports the
        // sites the executed one reached. By hand, from `good`'s source: both
        // entries, and the `if`'s `yes` arm only (`private_answer()` is 7).
        let (cached, source) = run(&product, "good", &covered, false);
        assert_eq!(source, Source::Cached, "{cached:?}");
        assert_eq!(cached.coverage, outcome.coverage);
        // A hit reports the time the recorded execution took, to the
        // millisecond the record keeps, never its own lookup's.
        assert_eq!(
            cached.wall_time,
            Duration::from_millis(u64::try_from(outcome.wall_time.as_millis()).unwrap())
        );
        let item = &PROG4_SOURCE[PROG4_SOURCE.find("@test\nfn good").unwrap()..];
        let (start, text) = (
            item.find("private_answer() == 7u64").unwrap(),
            "private_answer() == 7u64",
        );
        let decision = format!("app@1/main/good@{start}-{}.0", start + text.len());
        let reached = coverage_reached(&cached.coverage);
        for (key, hit) in [
            ("app@1/main/good#e".to_owned(), true),
            ("app@1/main/private_answer#e".to_owned(), true),
            (format!("{decision}:yes"), true),
            (format!("{decision}:no"), false),
        ] {
            assert_eq!(reached.get(&key), Some(&hit), "{key}: {reached:?}");
        }
    }

    let (outcome, source) = run(&product, "allocation", &limited, false);
    assert_eq!(source, Source::Executed);
    assert_eq!(outcome.output.status.code(), Some(1));
    let callee_edit = check(&PROG4_SOURCE.replace("-> u64 { 7u64 }", "-> u64 { 8u64 }"));
    let (outcome, source) = run(&callee_edit, "good", &limited, false);
    assert_eq!(source, Source::Executed);
    assert_eq!(outcome.output.status.code(), Some(1));
    let body_edit = check(&PROG4_SOURCE.replace(
        "fn own_success() -> Result[(), Bad] { Ok(()) }",
        "fn own_success() -> Result[(), Bad] { Error(result.unwrap(Bad(divisor: 0u64))) }",
    ));
    let (outcome, source) = run(&body_edit, "own_success", &limited, false);
    assert_eq!(source, Source::Executed);
    assert_eq!(outcome.output.status.code(), Some(101));

    let other_backend = match backend {
        Backend::Cranelift => Backend::Llvm,
        Backend::Llvm => Backend::Cranelift,
    };
    // Debug lines embed DWARF and change no object (profiling.md), so the pass
    // recorded without them is the same program's; the others change its code.
    for (label, options, identity, expected) in [
        (
            "backend",
            {
                let mut configured = limited.clone();
                configured.backend = other_backend;
                configured
            },
            None,
            Source::Executed,
        ),
        (
            "optimize",
            {
                let mut configured = limited.clone();
                configured.codegen = hirsel_core_ids::CodegenProfile::Speed;
                configured
            },
            None,
            Source::Executed,
        ),
        (
            "debug lines",
            {
                let mut configured = limited.clone();
                configured.debug_lines = true;
                configured
            },
            None,
            Source::Cached,
        ),
        (
            "compiler",
            limited.clone(),
            Some(ContentHash::of_bytes(b"test compiler identity")),
            Source::Executed,
        ),
    ] {
        let mut options = options;
        if let Some(hash) = identity {
            options.compiler = hirsel_core_ids::CompilerIdentity::new(hash);
        }
        let (outcome, source) = run(&product, "good", &options, false);
        assert_eq!(source, expected, "{label}");
        assert!(outcome.passed(), "{label}: {outcome:?}");
    }
    // test-fixed-inputs.v2: the guest observes the stack each task maps, so a
    // pass under one reservation is no pass under another. It cannot observe
    // the runner's watchdog, so a pass recorded without a timeout serves a run
    // under one.
    let reserved = {
        let mut configured = limited.clone();
        configured.stack_reserve += 1 << 20;
        configured
    };
    let (outcome, source) = run(&product, "good", &reserved, false);
    assert_eq!(source, Source::Executed, "stack reserve");
    assert!(outcome.passed(), "stack reserve: {outcome:?}");
    let (outcome, source) = TestProduct(&product)
        .run_test_reusing(
            &test("good"),
            &limited,
            Some(Duration::from_secs(600)),
            &Runner::Native,
            Some(&cache),
            false,
        )
        .unwrap();
    assert_eq!(source, Source::Cached, "timeout");
    assert!(outcome.passed(), "timeout: {outcome:?}");

    // Hold the host recipe and inputs fixed to isolate the target. The native
    // recipe cannot link an AArch64 object, so a pass would have come from reuse.
    let mut foreign = limited.clone();
    hirsel_core_driver::test_fixtures::select_mismatched_target(
        &mut foreign,
        "aarch64-unknown-linux-gnu",
    )
    .unwrap();
    assert!(
        TestProduct(&product)
            .run_test_reusing(
                &test("good"),
                &foreign,
                None,
                &Runner::Native,
                Some(&cache),
                false
            )
            .is_err()
    );

    let spinner = check("@test fn spins() -> Result[(), ()] { loop {} }\n");
    for _ in 0..2 {
        let (outcome, source) = TestProduct(&spinner)
            .run_test_reusing(
                &test("spins"),
                &base,
                Some(Duration::from_secs(1)),
                &Runner::Native,
                Some(&cache),
                false,
            )
            .unwrap();
        assert_eq!(source, Source::Executed);
        assert!(outcome.timed_out);
        assert!(!outcome.passed());
    }
    if backend == Backend::Cranelift {
        // Coverage "Killed run": the runner kills the spinner at its timeout,
        // and the mapped file still holds the entry flag set before the hang;
        // the run counts as failed.
        let covered = {
            let mut configured = base.clone();
            configured.coverage = Some([package("app")].into());
            configured
        };
        let spins = test("spins");
        let outcome = TestProduct(&spinner)
            .run_test_with_timeout(&spins, &covered, Some(Duration::from_secs(1)))
            .unwrap();
        assert!(outcome.timed_out, "{outcome:?}");
        assert_eq!(
            coverage_reached(&outcome.coverage).get("app@1/main/spins#e"),
            Some(&true)
        );
        let mut session = Session::new(&covered, false);
        session.run(0, &spins, None, outcome.passed(), &outcome.coverage);
        let profile = session
            .placed(&spinner, covered.coverage.as_ref().unwrap())
            .unwrap()
            .0
            .json();
        let entry = &profile["sites"][0];
        assert_eq!(
            (&entry["site"], &entry["passed_runs"], &entry["failed_runs"]),
            (&"app@1/main/spins#e".into(), &0.into(), &1.into())
        );
    }

    prog4_cache_damage(&product, &limited, dir.path());
}

fn prog4_cache_damage(product: &CheckProduct, options: &NativeOptions, dir: &Path) {
    use crate::test_run::{Runner, Source, TestCache};
    use hirsel_core_driver::remote::verdict::{Blob, Record};
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    let run = |name, cache: &TestCache, expected| {
        let test = DefPath::from_full(&format!("app@1/main/{name}")).unwrap();
        let (outcome, source) = TestProduct(product)
            .run_test_reusing(&test, options, None, &Runner::Native, Some(cache), false)
            .unwrap();
        assert_eq!(source, expected, "{name}: {outcome:?}");
        assert!(outcome.passed(), "{name}: {outcome:?}");
    };
    let prime = |root: &Path| {
        let cache = TestCache::open(root).unwrap();
        run("good", &cache, Source::Executed);
        run("good", &cache, Source::Cached);
    };
    let pack = |root: &Path| {
        let packs: Vec<_> = fs::read_dir(root.join("packs/g0"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|file| file.extension().is_some_and(|ext| ext == "hpack"))
            .collect();
        let [pack]: [PathBuf; 1] = packs.try_into().unwrap();
        pack
    };
    let root = dir.join("damage-truncated");
    prime(&root);
    let path = pack(&root);
    fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .unwrap()
        .set_len(fs::metadata(&path).unwrap().len() / 2)
        .unwrap();
    prime(&root);

    let other_root = dir.join("other-pass");
    run(
        "own_success",
        &TestCache::open(&other_root).unwrap(),
        Source::Executed,
    );
    let root = dir.join("damage-replaced");
    prime(&root);
    fs::copy(pack(&other_root), pack(&root)).unwrap();
    prime(&root);

    // SAFETY: geteuid takes no arguments and reads the process identity.
    if unsafe { libc::geteuid() } != 0 {
        let root = dir.join("damage-unreadable");
        prime(&root);
        let path = pack(&root);
        fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();
        run("good", &TestCache::open(&root).unwrap(), Source::Executed);
        fs::remove_file(path).unwrap();
        run("good", &TestCache::open(&root).unwrap(), Source::Cached);
    }

    let test = DefPath::from_full("app@1/main/good").unwrap();
    let launch = TestProduct(product)
        .checked_test_launch(&test, options, None, false)
        .unwrap();
    let key = launch
        .plan(product, &test, &Runner::Native, false, false, None)
        .unwrap()
        .key(None)
        .unwrap();
    let reference = dir.join("reference");
    prime(&reference);
    let payload = Store::flat_reader(&reference).get(key).unwrap().unwrap();
    let mut missing = Record::parse(&payload).unwrap();
    missing.evidence.stdout = Blob::of(b"never stored");
    let mut short = Record::parse(&payload).unwrap();
    short.evidence.stderr.len += 1;
    let mut wrong_key = Record::parse(&payload).unwrap();
    wrong_key.key = ContentHash::of_bytes(b"other test");
    for (name, payload) in [
        ("damage-missing-blob", encode(&missing).unwrap()),
        ("damage-length", encode(&short).unwrap()),
        ("damage-wrong-key", encode(&wrong_key).unwrap()),
        ("damage-partial", payload[..payload.len() / 2].to_vec()),
        ("damage-garbage", b"garbage".to_vec()),
        ("damage-schema", encode(&(0u32, key, 1u32)).unwrap()),
    ] {
        let root = dir.join(name);
        prime(&root);
        let store = Store::flat_reader(&root);
        store.put_keyed(key, &payload).unwrap();
        store.commit().unwrap();
        drop(store);
        prime(&root);
    }
}

const KNOWN_ARMS: &str = r#"
type Pick = PickA | PickB | PickC
fn known(n: u64, p: Pick) -> u64 {
    let mut out = 0u64
    if n == 9u64 { out = 1u64 }
    let base = match p {
        PickA => 10u64,
        PickB => 20u64,
        PickC => 30u64
    }
    if n < 5u64 && n > 0u64 { out + base } else { out + base + 1u64 }
}
type Spot: key { x: u64, y: u64 }
fn generated(n: u64) -> u64 {
    let mut out = 0u64
    if n > 1u64 {
        let mut xs: List[u64] = list.new()
        list.push(mut xs, n)
        let _ = int.checked_add(xs[0u64], n)
        let _ = Spot(x: n, y: 1u64) == Spot(x: n, y: 2u64)
        out = n
    }
    out
}
@test
fn arms() -> Result[(), ()] { if known(0u64, PickA) + known(2u64, PickB) + generated(2u64) == 33u64 { Ok(()) } else { Error(()) } }
"#;

/// Coverage "Off is off" and "Known arms" (`docs/coverage.md`, "Laws"), on
/// `backend` (an optimised build when `optimize`). A plain build after a coverage build in one store has no
/// `hirsel_cov` section (oracle: the section's absence), and the coverage
/// build's raw file reports `known`'s arms as derived by hand from its
/// source: an `if` without `else` taken only `no`, a `match` whose third arm
/// no input reaches, and `&&` whose right side always runs. `generated`'s only
/// decision is its `if`: the branches the front makes for `list.push`, the
/// index read, `int.checked_add` and record `==` are not sites. Returns each
/// site key with whether the run reached it, which "Engines agree" compares.
fn coverage_off_and_known_arms(backend: Backend, optimize: bool) -> BTreeMap<String, bool> {
    use object::{Object, ObjectSection};
    let dir = tempfile::tempdir().unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(
            prog4_request(KNOWN_ARMS, dir.path()),
            &mut Meter::new(false),
        )
        .unwrap();
    assert!(
        product.accepted(),
        "{:?} {:?}",
        product.diagnostics,
        product.incomplete
    );
    let test = DefPath::from_full("app@1/main/arms").unwrap();
    let plain = {
        let mut configured = native_options(backend, dir.path());
        configured.codegen = hirsel_core_ids::CodegenProfile::native_default(optimize);
        configured
    };
    let scope: hirsel_core_ir::coverage::Scope = [package("app")].into();
    let covered = {
        let mut configured = plain.clone();
        configured.coverage = Some(scope.clone());
        configured.output = dir.path().join("covered");
        configured
    };
    let section = |options: &NativeOptions| {
        let built = product.build(&test, options).unwrap();
        let bytes = std::fs::read(&built.executable).unwrap();
        // A slab image (Gavel CS-3) names no sections: a record's magic word at
        // a record's alignment in its data band stands for the section.
        let found = match hirsel_mod::slab::image_start(&bytes) {
            Some(start) => hirsel_mod::slab::Image::parse(&bytes[start..])
                .unwrap()
                .data
                .chunks_exact(8)
                .any(|word| word[..4] == hirsel_core_ir::coverage::RECORD_MAGIC.to_le_bytes()),
            None => object::File::parse(&*bytes)
                .unwrap()
                .section_by_name(hirsel_core_ir::coverage::SECTION)
                .is_some(),
        };
        (built.executable, found)
    };
    let (_, found) = section(&covered);
    assert!(found, "a coverage executable has the flag section");
    assert!(
        !section(&plain).1,
        "a plain build after a coverage build has no flag section"
    );

    // Through the runner: the raw file read against the link's joined fragments.
    let outcome = TestProduct(&product).run_test(&test, &covered).unwrap();
    assert!(outcome.passed(), "{outcome:?}");
    let all = coverage_reached(&outcome.coverage);
    let reached = |name: &str| {
        let item = format!("app@1/main/{name}");
        all.iter()
            .filter(|(key, _)| {
                key.strip_prefix(&item)
                    .is_some_and(|rest| rest.starts_with(['#', '@']))
            })
            .map(|(key, flag)| (key.clone(), *flag))
            .collect::<BTreeMap<_, _>>()
    };
    // Keys by hand: offsets within the item of each decision's source text.
    let expected = |name: &str, arms: &[(&str, bool, bool)]| {
        let item = &KNOWN_ARMS[KNOWN_ARMS.find(&format!("fn {name}(")).unwrap()..];
        let mut expected = BTreeMap::from([(format!("app@1/main/{name}#e"), true)]);
        for &(text, yes, no) in arms {
            let start = item.find(text).unwrap();
            let key = format!("app@1/main/{name}@{start}-{}.0:", start + text.len());
            expected.insert(format!("{key}yes"), yes);
            expected.insert(format!("{key}no"), no);
        }
        expected
    };
    let known = [
        ("n == 9u64", false, true),
        ("PickA", true, true),
        ("PickB", true, false),
        ("n < 5u64", true, false),
        ("n < 5u64 && n > 0u64", true, true),
    ];
    assert_eq!(reached("known"), expected("known", &known));
    assert_eq!(
        reached("generated"),
        expected("generated", &[("n > 1u64", true, false)])
    );

    // Places by hand from KNOWN_ARMS's lines (line 1 is its leading break):
    // each decision's line, column and end column, and each arm's target
    // line, absent for an empty arm: the `no` of the `if` without `else`. The
    // short-circuit `no` of `n < 5u64` lands on the decision of the whole `&&`.
    let mut session = Session::new(&covered, false);
    session.run(0, &test, None, true, &outcome.coverage);
    let profile = session.placed(&product, &scope).unwrap().0.json();
    let rows: BTreeMap<String, serde_json::Value> = profile["sites"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| (row["site"].as_str().unwrap().to_owned(), row.clone()))
        .collect();
    let entry = &rows["app@1/main/known#e"];
    assert_eq!(
        [&entry["file"], &entry["line"], &entry["col"]],
        [&serde_json::json!("main.hirsel"), &3.into(), &1.into()]
    );
    for (text, line, col, end_col, yes_line, no_line) in [
        ("n == 9u64", 5, 8, 17, Some(5), None),
        ("PickA", 7, 9, 14, Some(7), Some(8)),
        ("PickB", 8, 9, 14, Some(8), Some(9)),
        ("n < 5u64", 11, 8, 16, Some(11), Some(11)),
        ("n < 5u64 && n > 0u64", 11, 8, 28, Some(11), Some(11)),
    ] {
        for (arm, arm_line) in [("yes", yes_line), ("no", no_line)] {
            let start = KNOWN_ARMS[KNOWN_ARMS.find("fn known(").unwrap()..]
                .find(text)
                .unwrap();
            let row = &rows[&format!("app@1/main/known@{start}-{}.0:{arm}", start + text.len())];
            let place = [&row["line"], &row["col"], &row["end_line"], &row["end_col"]];
            assert_eq!(
                place,
                [line, col, line, end_col]
                    .map(|n: u64| serde_json::json!(n))
                    .each_ref(),
                "{text} {arm}"
            );
            assert_eq!(row["arm_line"].as_u64(), arm_line, "{text} {arm}: {row}");
            assert_eq!(
                row.get("arm_col").is_some(),
                arm_line.is_some(),
                "{text} {arm}"
            );
        }
    }
    all
}

/// Each site key of a run's coverage, with whether the run reached it.
fn coverage_reached(coverage: &RunCoverage) -> BTreeMap<String, bool> {
    let RunCoverage::Observed(records) = coverage else {
        panic!("coverage unobserved: {coverage:?}");
    };
    records
        .iter()
        .flat_map(|(record, flags)| {
            record
                .sites
                .iter()
                .zip(flags)
                .map(|(site, flag)| (site.key.clone(), *flag == 1))
        })
        .collect()
}
