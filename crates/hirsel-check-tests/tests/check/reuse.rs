use super::request;
use hirsel_core_driver::{CheckProduct, CheckRequest, Driver, LibraryInput, Meter, package};
use hirsel_core_eval as eval;
use hirsel_core_resolve::{CorpusManifest, PackageManifest};

#[test]
fn warm_and_body_edits_reuse_signature_readers_on_disk() {
    let dir = tempfile::tempdir().unwrap();
    let mut driver = Driver::new(hirsel_compiler_id::IDENTITY);
    let a = "fn callee() -> u64 { 1 }\nfn caller() -> u64 { callee() }\nfn independent() -> u64 { 42 }\n";
    let first = driver
        .check(request(a, dir.path()), &mut Meter::new(false))
        .unwrap();
    assert_eq!(names(&first), ["callee", "caller", "independent"]);
    let warm = driver
        .check(request(a, dir.path()), &mut Meter::new(false))
        .unwrap();
    assert!(warm.rechecked.is_empty());
    let b = a.replace("{ 1 }", "{ 2 }");
    let edit = driver
        .check(request(&b, dir.path()), &mut Meter::new(false))
        .unwrap();
    assert_eq!(names(&edit), ["callee"]);
    let callee = edit
        .definitions
        .values()
        .find(|d| d.definition.0.name == "callee")
        .unwrap();
    assert_eq!(
        eval::run(
            callee.ir().unwrap(),
            callee.check.function.unwrap(),
            &[],
            1_000_000
        )
        .outcome,
        eval::Outcome::Returned(vec![2])
    );
    let disk_warm = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request(&b, dir.path()), &mut Meter::new(false))
        .unwrap();
    assert!(disk_warm.rechecked.is_empty());
    // Back to `a`: its `callee` was checked under this key, so the store
    // answers by key though the index holds `b`'s row, and the record is `a`'s.
    let disk_edit = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request(a, dir.path()), &mut Meter::new(false))
        .unwrap();
    assert!(disk_edit.rechecked.is_empty(), "{:?}", disk_edit.rechecked);
    let callee = disk_edit
        .definitions
        .values()
        .find(|d| d.definition.0.name == "callee")
        .unwrap();
    assert_eq!(
        eval::run(
            callee.ir().unwrap(),
            callee.check.function.unwrap(),
            &[],
            1_000_000
        )
        .outcome,
        eval::Outcome::Returned(vec![1])
    );
}

fn names(product: &CheckProduct) -> Vec<&str> {
    let mut names: Vec<_> = product
        .rechecked
        .iter()
        .map(|p| p.0.name.as_str())
        .collect();
    names.sort_unstable();
    names
}

#[test]
fn actual_name_reads_invalidate_on_new_names_but_shadowed_ones_do_not() {
    let dir = tempfile::tempdir().unwrap();
    let mut driver = Driver::new(hirsel_compiler_id::IDENTITY);
    let a = "fn local() -> u64 { let invented = 42u64; invented }\nfn missing() -> u64 { future() }\nfn bad() -> u64 { let n = 7; 0 }\n";
    let old = driver
        .check(request(a, dir.path()), &mut Meter::new(false))
        .unwrap();
    assert_eq!(names(&old), ["bad", "local", "missing"]);
    let b = format!("{a}fn invented() -> u64 {{ 3 }}\nfn future() -> u64 {{ 9 }}\n");
    let edited = driver
        .check(request(&b, dir.path()), &mut Meter::new(false))
        .unwrap();
    assert_eq!(names(&edited), ["future", "invented", "missing"]);
    assert!(!edited.diagnostics.iter().any(|r| r.rule == "LANG-7"));
    let local = edited
        .definitions
        .values()
        .find(|d| d.definition.0.name == "local")
        .unwrap();
    assert_eq!(
        old.definitions[&local.definition].key.lookups,
        local.key.lookups
    );
    let missing = edited
        .definitions
        .values()
        .find(|d| d.definition.0.name == "missing")
        .unwrap();
    assert!(missing.check.refusals.is_empty());
    assert!(missing.check.function.is_some());

    let check = |driver: &mut Driver, dir: &std::path::Path, module: &str, prelude: &str| {
        let mut req = request(module, dir);
        req.inputs = hirsel_driver_fixtures::native_source_inputs(module, dir);
        std::fs::write(dir.join("core.hirsel"), prelude).unwrap();
        driver.check(req, &mut Meter::new(false)).unwrap()
    };
    let mut resident = Driver::new(hirsel_compiler_id::IDENTITY);
    let local = "fn local() -> u64 { let n = 42u64; n }";
    let with_constant = format!("{local}\nconst n: u64 = 7u64\n");
    let mut baseline = None;
    for (source, prelude) in [
        (local, ""),
        (local, "pub fn n() -> u64 { 11 }"),
        (with_constant.as_str(), "pub fn n() -> u64 { 11 }"),
    ] {
        let cold_dir = tempfile::tempdir().unwrap();
        for product in [
            check(&mut resident, dir.path(), source, prelude),
            check(
                &mut Driver::new(hirsel_compiler_id::IDENTITY),
                cold_dir.path(),
                source,
                prelude,
            ),
        ] {
            assert!(product.diagnostics.is_empty(), "{:?}", product.diagnostics);
            let def = product
                .definitions
                .values()
                .find(|d| d.definition.0.name == "local")
                .unwrap();
            assert_eq!(*baseline.get_or_insert(def.key.lookups), def.key.lookups);
            assert_eq!(
                eval::run(def.ir().unwrap(), def.check.function.unwrap(), &[], 1000).outcome,
                eval::Outcome::Returned(vec![42])
            );
        }
    }
}

#[test]
fn adding_a_definition_rebinds_cached_refusal_sites_without_checking_again() {
    let dir = tempfile::tempdir().unwrap();
    let mut driver = Driver::new(hirsel_compiler_id::IDENTITY);
    let old = "fn first() -> u64 { 1 }\nfn bad() -> u64 { let n = 7; 0 }\n";
    driver
        .check(request(old, dir.path()), &mut Meter::new(false))
        .unwrap();
    let new = old.replace("fn bad()", "fn inserted() -> u64 { 2 }\nfn bad()");
    let result = driver
        .check(request(&new, dir.path()), &mut Meter::new(false))
        .unwrap();
    assert_eq!(names(&result), ["inserted"]);
    assert!(
        result
            .diagnostics
            .iter()
            .any(|d| d.rule == "LANG-11" && d.primary.item == 2)
    );
}

#[test]
fn session_id_changes_reuse_and_rebind_cached_refusals() {
    let dir = tempfile::tempdir().unwrap();
    let source = "fn bad() -> u64 { let n = 7; 0 }\n";
    let mut driver = Driver::new(hirsel_compiler_id::IDENTITY);
    let old = driver
        .check(request(source, dir.path()), &mut Meter::new(false))
        .unwrap();
    let earlier = dir.path().join("earlier.hirsel");
    std::fs::write(&earlier, "fn extra() -> u64 { 42 }\n").unwrap();
    let configured = || {
        let mut req = request(source, dir.path());
        req.inputs.packages[0]
            .sources
            .push(hirsel_core_resolve::ModuleSource {
                package_path: None,
                foreign: None,
                captured: None,
                file: earlier.clone(),
                modules: vec!["aaa".into()],
                signatures: false,
            });
        req
    };
    let edited = driver.check(configured(), &mut Meter::new(false)).unwrap();
    assert_eq!(names(&edited), ["extra"]);
    assert_ne!(
        old.diagnostics[0].primary.module,
        edited.diagnostics[0].primary.module
    );
    let disk = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(configured(), &mut Meter::new(false))
        .unwrap();
    assert!(disk.rechecked.is_empty());
    for product in [&edited, &disk] {
        let diagnostics = product.machine_diagnostics().unwrap();
        let refusal = diagnostics
            .iter()
            .find(|d| d.rule.as_deref() == Some("LANG-11"))
            .unwrap();
        let primary = refusal.primary.as_ref().unwrap();
        assert_eq!(primary.module, "app@1/main");
        let span = primary.span;
        assert_eq!(&source[span.start as usize..span.end as usize], "7");
    }
}

#[cfg(unix)]
#[test]
fn directory_source_file_symlinks_are_checked_instead_of_skipped() {
    let dir = tempfile::tempdir().unwrap();
    let package_dir = dir.path().join("package");
    std::fs::create_dir(&package_dir).unwrap();
    let source = dir.path().join("source.hirsel");
    std::fs::write(&source, "fn answer() -> u64 { 6 * 7 }\n").unwrap();
    std::os::unix::fs::symlink(source, package_dir.join("main.hirsel")).unwrap();
    let inputs = CorpusManifest {
        core: package("core"),
        packages: vec![PackageManifest::directory(&package_dir, package("app"), false).unwrap()],
    };
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(
            CheckRequest {
                manifest: None,
                inputs,
                store: dir.path().join("store"),
                library: LibraryInput::Sources,
                entry: None,
            },
            &mut Meter::new(false),
        )
        .unwrap();
    assert_eq!(names(&product), ["answer"]);
    let body = product.definitions.values().next().unwrap();
    assert_eq!(
        eval::run(
            body.ir().unwrap(),
            body.check.function.unwrap(),
            &[],
            1_000_000
        )
        .outcome,
        eval::Outcome::Returned(vec![42])
    );
}
