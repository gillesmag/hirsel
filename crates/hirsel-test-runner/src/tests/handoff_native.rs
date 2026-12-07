/// Regression (lane 6493): `TestSession::prepare` stages LLVM development units
/// and drops `Arc<CheckProduct>` before LLVM lowering/assembly begins, just as
/// it does for LLVM `--release`, while preserving warm pass-cache hits,
/// Cranelift-only sessions, mixed-backend sessions, and `--link-only`.
#[test]
fn llvm_dev_test_session_drops_check_product_before_assembly() {
    use crate::test_run::{
        Engine, Prepare, Repro, Runner, TestCache, TestOutcome, TestSession, session::Reporter,
    };
    use std::num::NonZeroUsize;
    use std::sync::{Arc, Mutex};

    struct CaptureReporter(Mutex<Vec<serde_json::Value>>);
    impl Reporter for CaptureReporter {
        fn outcome(
            &self,
            _: &TestOutcome,
            _: bool,
            _: Option<f64>,
            _: &str,
            _: &str,
            _: &str,
            _: &str,
            _: &str,
        ) {
        }
        fn stopped(&self, _: &str, _: &NativeStop, _: &str) {}
        fn not_run(&self, _: &str) {}
        fn finish(
            &self,
            _: bool,
            _: i32,
            _: &crate::test_run::session::Summary,
            rows: &[serde_json::Value],
            _: Option<&crate::coverage::Report>,
            _: Option<&(String, serde_json::Value)>,
        ) -> Result<(), Box<dyn std::error::Error>> {
            *self.0.lock().unwrap() = rows.to_vec();
            Ok(())
        }
    }

    static REPORTER: std::sync::LazyLock<CaptureReporter> =
        std::sync::LazyLock::new(|| CaptureReporter(Mutex::new(Vec::new())));

    const SOURCE: &str = r#"
fn id[T](take x: T) -> T { x }
@test
fn other() -> Result[(), ()] { if id(7u64) == 7u64 { Ok(()) } else { Error(()) } }
@test
fn adds() -> Result[(), ()] {
    if id(2u64) + id(3u64) == 5u64 { Ok(()) } else { Error(()) }
}
"#;

    let dir = tempfile::tempdir().unwrap();
    let test = DefPath::from_full("app@1/main/adds").unwrap();
    let cache = TestCache::open(&dir.path().join("test-cache")).unwrap();
    let check = || {
        let product = Driver::new(hirsel_compiler_id::IDENTITY)
            .check(prog4_request(SOURCE, dir.path()), &mut Meter::new(false))
            .unwrap();
        assert!(
            product.accepted(),
            "{:?} {:?}",
            product.diagnostics,
            product.incomplete
        );
        product
    };
    let make_prepare = |product: Arc<CheckProduct>,
                        options: NativeOptions,
                        engines: Vec<Engine>,
                        use_cache: bool| Prepare {
        reporter: &*REPORTER,
        product,
        options,
        runs: hirsel_pkg::package_dir::TestRuns::given(1 << 20, Default::default()),
        tests: vec![test.clone()],
        instances: vec![(test.clone(), None)],
        engines,
        repro: Repro::default(),
        fail_fast: false,
        outputs: None,
        failures: None,
        refusals: Vec::new(),
        owner: None,
        narrowed: true,
        explain: false,
        corpus: None,
        corpus_requested: false,
        cache: use_cache.then(|| cache.clone()),
        sim: false,
        replay: false,
        replay_tape: None,
        laws: false,
        debug: false,
        rerun: false,
        coverage: None,
        jobs: NonZeroUsize::new(1).unwrap(),
        timeout: None,
        seeds: 1,
        seed: None,
        seed_base: 0,
        runner: Runner::Native,
        plain_runtime: None,
        expect_verdict: None,
        json: true,
        meter: Meter::new(false),
        metrics: None,
        output: None,
    };

    // 1. Cold LLVM dev session must stage and drop CheckProduct before assembly.
    let product = check();
    let weak = Arc::downgrade(&product);
    let mut llvm_opts = native_options(Backend::Llvm, dir.path());
    llvm_opts.optimize = false;
    let mut batch = make_prepare(
        product,
        llvm_opts.clone(),
        vec![Engine::Native(Backend::Llvm)],
        true,
    );
    let other = DefPath::from_full("app@1/main/other").unwrap();
    batch.tests.push(other.clone());
    batch.instances.push((other, None));
    let session = TestSession::prepare(batch);
    assert!(
        !session.holds_product(),
        "LLVM dev TestSession must hand off and drop CheckProduct"
    );
    assert!(
        weak.upgrade().is_none(),
        "LLVM dev TestSession must release the last Arc<CheckProduct> before assembly"
    );
    assert_eq!(session.conclude().unwrap(), 0);
    let rows = REPORTER.0.lock().unwrap().clone();
    assert_eq!(rows.len(), 2);
    assert!(
        rows.iter()
            .all(|row| row["passed"] == true && row["source"] == "executed"),
        "{rows:?}"
    );

    // A queued release still assembles its original closure after the ordinary
    // cache loses every published recipe and body. Both cache and scratch are private to this test.
    let mut release = llvm_opts.clone();
    release.optimize = true;
    release.cas = dir.path().join("release-cas");
    let cache_packs = release.cas.join("packs");
    let mut batch = make_prepare(check(), release, vec![Engine::Native(Backend::Llvm)], false);
    let other = DefPath::from_full("app@1/main/other").unwrap();
    batch.tests.push(other.clone());
    batch.instances.push((other, None));
    let session = TestSession::prepare(batch);
    assert!(!session.holds_product());
    std::fs::rename(cache_packs, dir.path().join("collected-packs")).unwrap();
    assert_eq!(session.conclude().unwrap(), 0);
    let rows = REPORTER.0.lock().unwrap().clone();
    assert_eq!(rows.len(), 2);
    assert!(
        rows.iter()
            .all(|row| row["source"] == "executed" && row["passed"] == true),
        "{rows:?}"
    );

    // 2. Warm LLVM dev session via the CLI (clean env) hits the pass cache.
    let law = PackageLaw::new();
    let driver = hirsel_native_fixtures::ClosedTestDriver::install(&law);
    law.manifest(
        "app",
        "local/app",
        "1.0.0",
        r#"sources: [("main.hirsel", "main")], dependencies: [],
tests: Some(Tests(sources: [], root_limit: Some(1048576), grants: [], runs: [])),"#,
    );
    law.write("app/main.hirsel", SOURCE);
    let cli_cache = law.path("llvm-dev-cache");
    for expected_source in ["executed", "cached"] {
        let (status, stdout, stderr) = driver.run(
            &law,
            &[
                "test",
                "app",
                "--backend",
                "llvm",
                "--test-cache",
                cli_cache.to_str().unwrap(),
                "--json",
            ],
        );
        assert_eq!(status, Some(0), "{stdout}\n{stderr}");
        let report = serde_json::from_str::<serde_json::Value>(&stdout).unwrap()["result"].take();
        let row = &report["tests"][0];
        assert_eq!(row["passed"], true, "{report}");
        assert_eq!(row["source"], expected_source, "{report}");
    }

    // 3. Cranelift-only and mixed cranelift,llvm sessions also stage and drop
    // CheckProduct before linking, while eval sessions retain CheckProduct.
    let product = check();
    let weak = Arc::downgrade(&product);
    let cranelift_session = TestSession::prepare(make_prepare(
        product,
        native_options(Backend::Cranelift, dir.path()),
        vec![Engine::Native(Backend::Cranelift)],
        false,
    ));
    assert!(
        !cranelift_session.holds_product(),
        "Cranelift-only session must stage and drop CheckProduct before linking"
    );
    assert!(
        weak.upgrade().is_none(),
        "Cranelift-only session must release the last Arc<CheckProduct> before linking"
    );
    assert_eq!(cranelift_session.conclude().unwrap(), 0);

    let product = check();
    let weak = Arc::downgrade(&product);
    let mut mixed_opts = native_options(Backend::Cranelift, dir.path());
    mixed_opts.output = dir.path().join("mixed");
    std::fs::create_dir_all(&mixed_opts.output).unwrap();
    let session = TestSession::prepare(make_prepare(
        product,
        mixed_opts,
        vec![
            Engine::Native(Backend::Cranelift),
            Engine::Native(Backend::Llvm),
        ],
        false,
    ));
    assert!(
        !session.holds_product(),
        "mixed Cranelift+LLVM session must stage and drop CheckProduct before linking"
    );
    assert!(
        weak.upgrade().is_none(),
        "mixed Cranelift+LLVM session must release the last Arc<CheckProduct> before linking"
    );
    let code = session.conclude().unwrap();
    let rows = REPORTER.0.lock().unwrap().clone();
    assert_eq!(code, 0, "{rows:?}");
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|row| row["passed"] == true), "{rows:?}");

    let product = check();
    let eval_session = TestSession::prepare(make_prepare(
        product,
        native_options(Backend::Cranelift, dir.path()),
        vec![Engine::Eval],
        false,
    ));
    assert!(
        eval_session.holds_product(),
        "eval session retains CheckProduct for in-process evaluation"
    );
    assert_eq!(eval_session.conclude().unwrap(), 0);

    // 4. `--link-only` for LLVM dev stages and drops CheckProduct before linking.
    let product = check();
    let weak = Arc::downgrade(&product);
    let staged = crate::test_run::link_only::stage(
        &product,
        &llvm_opts,
        &hirsel_pkg::package_dir::TestRuns::given(1 << 20, Default::default()),
        std::slice::from_ref(&test),
    )
    .pop()
    .unwrap()
    .unwrap();
    drop(product);
    assert!(
        weak.upgrade().is_none(),
        "link_only::stage for LLVM dev must not retain CheckProduct"
    );
    staged.link().unwrap();
}

/// Regression (`030de357`): concurrent `-j2` Cranelift staged links must keep
/// reading previously mapped object and debug blobs after a cache generation
/// flip unlinks `g0` mid-session, without hitting `development object cache
/// changed during link` while still dropping `Arc<CheckProduct>` before link.
#[test]
fn cranelift_j2_staged_links_survive_cache_generation_flip() {
    use crate::test_run::{
        Engine, Prepare, Repro, Runner, TestOutcome, TestSession, session::Reporter,
    };
    use std::num::NonZeroUsize;
    use std::sync::{Arc, Mutex};

    struct CaptureReporter(Mutex<Vec<serde_json::Value>>);
    impl Reporter for CaptureReporter {
        fn outcome(
            &self,
            _: &TestOutcome,
            _: bool,
            _: Option<f64>,
            _: &str,
            _: &str,
            _: &str,
            _: &str,
            _: &str,
        ) {
        }
        fn stopped(&self, _: &str, _: &NativeStop, _: &str) {}
        fn not_run(&self, _: &str) {}
        fn finish(
            &self,
            _: bool,
            _: i32,
            _: &crate::test_run::session::Summary,
            rows: &[serde_json::Value],
            _: Option<&crate::coverage::Report>,
            _: Option<&(String, serde_json::Value)>,
        ) -> Result<(), Box<dyn std::error::Error>> {
            *self.0.lock().unwrap() = rows.to_vec();
            Ok(())
        }
    }

    static REPORTER: std::sync::LazyLock<CaptureReporter> =
        std::sync::LazyLock::new(|| CaptureReporter(Mutex::new(Vec::new())));

    const SOURCE: &str = r#"
fn id[T](take x: T) -> T { x }
@test
fn t1() -> Result[(), ()] { if id(1u64) + id(1u64) == 2u64 { Ok(()) } else { Error(()) } }
@test
fn t2() -> Result[(), ()] { if id(2u64) + id(2u64) == 4u64 { Ok(()) } else { Error(()) } }
@test
fn t3() -> Result[(), ()] { if id(3u64) + id(3u64) == 6u64 { Ok(()) } else { Error(()) } }
@test
fn t4() -> Result[(), ()] { if id(4u64) + id(4u64) == 8u64 { Ok(()) } else { Error(()) } }
@test
fn t5() -> Result[(), ()] { if id(5u64) + id(5u64) == 10u64 { Ok(()) } else { Error(()) } }
@test
fn t6() -> Result[(), ()] { if id(6u64) + id(6u64) == 12u64 { Ok(()) } else { Error(()) } }
"#;
    // Edit `t1` so its reach record publishes during `-j2` linking while `t2..t6`
    // reuse their warm objects from `g0`.
    const SOURCE_EDITED: &str = r#"
fn id[T](take x: T) -> T { x }
@test
fn t1() -> Result[(), ()] { if id(1u64) + id(2u64) == 3u64 { Ok(()) } else { Error(()) } }
@test
fn t2() -> Result[(), ()] { if id(2u64) + id(2u64) == 4u64 { Ok(()) } else { Error(()) } }
@test
fn t3() -> Result[(), ()] { if id(3u64) + id(3u64) == 6u64 { Ok(()) } else { Error(()) } }
@test
fn t4() -> Result[(), ()] { if id(4u64) + id(4u64) == 8u64 { Ok(()) } else { Error(()) } }
@test
fn t5() -> Result[(), ()] { if id(5u64) + id(5u64) == 10u64 { Ok(()) } else { Error(()) } }
@test
fn t6() -> Result[(), ()] { if id(6u64) + id(6u64) == 12u64 { Ok(()) } else { Error(()) } }
"#;

    let dir = tempfile::tempdir().unwrap();
    let tests: Vec<DefPath> = (1..=6)
        .map(|i| DefPath::from_full(&format!("app@1/main/t{i}")).unwrap())
        .collect();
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
    let mut opts = native_options(Backend::Cranelift, dir.path());
    opts.cas = dir.path().join("flip-cas");

    let make_prepare = |product: Arc<CheckProduct>, jobs: usize| Prepare {
        reporter: &*REPORTER,
        product,
        options: opts.clone(),
        runs: hirsel_pkg::package_dir::TestRuns::given(1 << 20, Default::default()),
        tests: tests.clone(),
        instances: tests.iter().cloned().map(|t| (t, None)).collect(),
        engines: vec![Engine::Native(Backend::Cranelift)],
        repro: Repro::default(),
        fail_fast: false,
        outputs: None,
        failures: None,
        refusals: Vec::new(),
        owner: None,
        narrowed: true,
        explain: false,
        corpus: None,
        corpus_requested: false,
        cache: None,
        sim: false,
        replay: false,
        replay_tape: None,
        laws: false,
        debug: false,
        rerun: true,
        coverage: None,
        jobs: NonZeroUsize::new(jobs).unwrap(),
        timeout: None,
        seeds: 1,
        seed: None,
        seed_base: 0,
        runner: Runner::Native,
        plain_runtime: None,
        expect_verdict: None,
        json: true,
        meter: Meter::new(false),
        metrics: None,
        output: None,
    };

    // 1. Prime `g0` across two packs: `t1..t3` in the first pack and `t4..t6`
    // in a second pack (as real caches spread objects across multiple packs in
    // a generation).
    let mut warm_first = make_prepare(check(SOURCE), 2);
    warm_first.tests.truncate(3);
    warm_first.instances.truncate(3);
    assert_eq!(TestSession::prepare(warm_first).conclude().unwrap(), 0);
    hirsel_core_driver::store::commit_all().unwrap();
    let warm_rest = TestSession::prepare(make_prepare(check(SOURCE), 2));
    assert_eq!(warm_rest.conclude().unwrap(), 0);
    hirsel_core_driver::store::commit_all().unwrap();
    let packs_root = opts.cas.join("packs");
    assert!(packs_root.join("g0").is_dir(), "warm run populates g0");

    // 2. Stage a second `-j2` session while `g0` is visible, dropping CheckProduct.
    let product = check(SOURCE_EDITED);
    let weak = Arc::downgrade(&product);
    let session = TestSession::prepare(make_prepare(product, 2));
    assert!(
        !session.holds_product(),
        "Cranelift -j2 session must stage and drop CheckProduct before linking"
    );
    assert!(
        weak.upgrade().is_none(),
        "Cranelift -j2 session must release the last Arc<CheckProduct> before linking"
    );

    // 3. Simulate a concurrent generation flip retiring `g0` (`g1` + `g2` live)
    // and the shared store observing the new generation inventory on a miss
    // before the staged `-j2` links run `settle_for_link`.
    std::fs::create_dir_all(packs_root.join("g1")).unwrap();
    std::fs::create_dir_all(packs_root.join("g2")).unwrap();
    std::fs::remove_dir_all(packs_root.join("g0")).unwrap();
    let store = hirsel_core_driver::Store::cas(&opts.cas).unwrap();
    let _ = store
        .get(hirsel_core_ids::ContentHash::of_bytes(
            b"hirsel.test.flip-relist",
        ))
        .unwrap();

    // 4. All 6 staged `-j2` links must still read their mapped `g0` objects and pass.
    let code = session.conclude().unwrap();
    let rows = REPORTER.0.lock().unwrap().clone();
    assert_eq!(
        code, 0,
        "expected all -j2 laws to pass after flip: {rows:?}"
    );
    assert_eq!(rows.len(), 6);
    assert!(
        rows.iter().all(|row| row["passed"] == true),
        "all -j2 laws must pass without cache-changed failure: {rows:?}"
    );
}
