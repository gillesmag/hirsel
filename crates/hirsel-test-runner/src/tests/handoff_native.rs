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
