#[test]
fn parallel_test_cli_preserves_rows_and_isolates_shared_directory() {
    crate::openat2_required::require();
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let source = r#"
@test
fn a_timeout(c: Clock) -> Result[(), ()] waits {
    host.sleep_until(c, host.mono_ns(c) + 60000000000u64)
    Ok(())
}
@test
fn b_pass(out: Stdout) -> Result[(), ()] waits {
    result.unwrap(stdout.write(out, "finished"))
    Ok(())
}
@test
fn c_error() -> Result[(), ()] { Error(()) }
@test
fn d_missing_grant(input: Stdin) -> Result[(), ()] { Ok(()) }
@test
fn e_build_refused() -> Result[(), ()] { Ok(()) }

fn write_shared(dir: Dir, clock: Clock) -> Result[(), ()] waits {
    let mut file = result.unwrap(host.open(dir, "shared", CreateNew))
    result.unwrap(host.write(mut file, string.as_bytes("test")))
    result.unwrap(host.close(take file))
    host.sleep_until(clock, host.mono_ns(clock) + 100000000u64)
    result.unwrap(host.remove(dir, "shared"))
    Ok(())
}
@test
fn f_first_writer(dir: Dir, clock: Clock) -> Result[(), ()] waits { write_shared(dir, clock) }
@test
fn g_second_writer(dir: Dir, clock: Clock) -> Result[(), ()] waits { write_shared(dir, clock) }
"#;
    let mut request = source_request(source, dir.path());
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let manifest = dir.path().join("inputs.json");
    std::fs::write(&manifest, serde_json::to_vec(&request.inputs).unwrap()).unwrap();
    let options = native_options(Backend::Cranelift, dir.path());
    let Link::Driver(cc) = options.link else {
        unreachable!()
    };
    let runtime = options
        .runtime
        .canonicalize()
        .expect("test runtime archive");
    let cc = cc.canonicalize().expect("test link driver");
    let grant = dir.path().join("invoker/grant");
    std::fs::create_dir_all(&grant).unwrap();
    // Refuse publication of one executable after its source passes checking.
    let output = dir.path().join("executables");
    let blocked = output.join(ContentHash::of_bytes(b"app@1/main/e_build_refused").to_string());
    std::fs::create_dir_all(&blocked).unwrap();
    std::fs::write(blocked.join("occupied"), b"").unwrap();
    let args = [
        "test",
        "--source-core",
        "--rerun",
        "--output",
        output.to_str().unwrap(),
        "--inputs",
        manifest.to_str().unwrap(),
        "--runtime",
        runtime.to_str().unwrap(),
        "--cc",
        cc.to_str().unwrap(),
        "--store",
        request.store.to_str().unwrap(),
        "--set",
        "tests.root_limit=1048576",
        "--json",
        "--test-timeout",
        "1",
        "--grant",
        "Clock",
        "--grant",
        "Stdout",
        "--dir",
        "grant",
        "-j",
    ];
    let run = |jobs| {
        let args = args
            .into_iter()
            .chain([jobs])
            .map(str::to_owned)
            .collect::<Vec<_>>();
        let (status, stdout, stderr) =
            hirsel_native_fixtures::process::tape_request(&args, grant.parent().unwrap());
        assert_eq!(status, Some(1), "{stdout}\n{stderr}");
        let mut result: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        assert_eq!(result["passed"], false, "{result} {stderr}");
        let rows = result["tests"].as_array_mut().unwrap();
        let expected = [
            ("a_timeout", false, Some(serde_json::Value::Null), true),
            ("b_pass", true, Some(0.into()), false),
            ("c_error", false, Some(1.into()), false),
            ("d_missing_grant", false, Some(103.into()), false),
            ("e_build_refused", false, None, false),
            ("f_first_writer", true, Some(0.into()), false),
            ("g_second_writer", true, Some(0.into()), false),
        ];
        assert_eq!(rows.len(), expected.len(), "{rows:?}");
        for (row, (name, passed, status, timed_out)) in rows.iter_mut().zip(expected) {
            assert_eq!(row["definition"], format!("app@1/main/{name}"));
            assert_eq!(row["passed"], passed, "{row}");
            assert_eq!(row.get("status"), status.as_ref(), "{row}");
            let wall_ms = row.as_object_mut().unwrap().remove("wall_ms").unwrap();
            if status.is_some() {
                assert_eq!(row["timed_out"], timed_out, "{row}");
                assert!(wall_ms.as_f64().unwrap() >= if timed_out { 1000.0 } else { 0.0 });
            } else {
                assert!(row["stopped"].is_string(), "{row}");
                assert!(wall_ms.is_null(), "{row}");
            }
        }
        assert_eq!(rows[1]["stdout"], "finished");
        assert!(std::fs::read_dir(&grant).unwrap().next().is_none());
        result
    };
    assert_eq!(run("1"), run("4"));
}

/// PROG-4: a package's manifest declares each test's run, and a test's run is
/// its own. From prog4_runs, `allocation` needs a 296-byte root limit and
/// `good` 288. A configuration change re-executes only the tests whose run it
/// changes; a name that is not one of the package's tests is refused.
#[test]
fn manifest_test_runs_key_each_test_alone() {
    let dir = tempfile::tempdir().unwrap();
    let package = dir.path().join("app");
    std::fs::create_dir(&package).unwrap();
    std::fs::write(
        package.join("main.hirsel"),
        r#"
fn private_answer() -> u64 { 7u64 }
@test
fn good() -> Result[(), ()] { if private_answer() == 7u64 { Ok(()) } else { Error(()) } }
@test
fn allocation() -> Result[(), Capacity] {
    let mut values: Bytes = list.new()
    list.try_reserve(mut values, 8u64)
}
"#,
    )
    .unwrap();
    let configure = |limit, test, test_limit| {
        let manifest = format!(
            r#"pkg_v1.Package(
    name: "local/app",
    version: "1.0.0",
    charge: ChargeV1,
    sources: [("main.hirsel", "main")],
    dependencies: [],
    tests: Some(Tests(
        sources: [],
        root_limit: Some({limit}),
        grants: [],
        runs: [("local/app@1/main/{test}", TestRun(root_limit: Some({test_limit})))],
    )),
)
"#
        );
        std::fs::write(package.join("hirsel.hcfg"), manifest).unwrap();
    };
    let options = native_options(Backend::Cranelift, dir.path());
    let runtime = options
        .runtime
        .canonicalize()
        .expect("test runtime archive");
    let kit = PathBuf::from(std::env::var_os("HIRSEL_LINK_KIT").unwrap());
    let driver = hirsel_native_fixtures::install_test_driver(dir.path(), &runtime, &kit);
    let store = dir.path().join("store");
    let libraries = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../core")
        .canonicalize()
        .unwrap();
    let args = |extra: &[&str]| {
        [
            "test",
            package.to_str().unwrap(),
            "--libraries",
            libraries.to_str().unwrap(),
            "--runtime",
            runtime.to_str().unwrap(),
            "--store",
            store.to_str().unwrap(),
            "--json",
        ]
        .into_iter()
        .chain(extra.iter().copied())
        .map(str::to_owned)
        .collect::<Vec<_>>()
    };
    // The pass cache lives under the cache home; a private one keeps the
    // first run's `executed` independent of earlier runs on this host.
    let cache_home = dir.path().join("cache");
    let request = |args: &[String]| {
        let output = std::process::Command::new(&driver)
            .args(args)
            .current_dir(dir.path())
            .env("XDG_CACHE_HOME", &cache_home)
            .env_remove("LD_LIBRARY_PATH")
            .output()
            .unwrap();
        (
            output.status.code(),
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    };
    let run = |expected: [(&str, &str); 2]| {
        let (status, stdout, stderr) = request(&args(&[]));
        assert_eq!(status, Some(0), "{stdout}\n{stderr}");
        let result: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        let rows: Vec<_> = result["tests"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| {
                assert_eq!(row["passed"], true, "{row}");
                (
                    row["definition"].as_str().unwrap().to_owned(),
                    row["source"].as_str().unwrap().to_owned(),
                )
            })
            .collect();
        let expected: Vec<_> = expected
            .iter()
            .map(|(name, source)| (format!("local/app@1/main/{name}"), (*source).to_owned()))
            .collect();
        assert_eq!(rows, expected);
    };
    configure(288, "allocation", 296);
    run([("allocation", "executed"), ("good", "executed")]);
    run([("allocation", "cached"), ("good", "cached")]);
    configure(288, "allocation", 4096);
    run([("allocation", "executed"), ("good", "cached")]);
    configure(289, "allocation", 4096);
    run([("allocation", "cached"), ("good", "executed")]);

    let (status, stdout, stderr) = request(&args(&["--set", "tests.root_limit=4096"]));
    assert_ne!(status, Some(0), "{stdout}");
    assert!(
        stderr.contains("this package declares tests in hirsel.hcfg"),
        "{stderr}"
    );
    configure(288, "missing", 296);
    let (status, stdout, stderr) = request(&args(&[]));
    assert_ne!(status, Some(0), "{stdout}");
    assert!(
        stderr.contains("local/app@1/main/missing, which is not one of its tests"),
        "{stderr}"
    );
}

#[test]
fn inspect_foreign_header_matches_the_c_adapter() {
    use object::{Object, ObjectSection};

    let law = PackageLaw::new();
    law.manifest("ffi_laws", "local/ffi_laws", "1.0.0", r#"sources: [("laws.hirsel", "laws"), ("native.hirsel", "native")], dependencies: [], foreign: Some([("native", Native(symbols: "hfl_", archives: []))]),"#);
    law.write(
        "ffi_laws/laws.hirsel",
        "pub opaque type Laws {}\npub opaque type Obj {}\n",
    );
    law.write("ffi_laws/native.hirsel", "\
pub fn release(f: Foreign[laws.Laws], take p: foreign.Ptr[laws.Obj]) -> i32 waits
pub fn create(f: Foreign[laws.Laws]) -> Option[foreign.Ptr[laws.Obj]]
pub fn edit(f: Foreign[laws.Laws], p: foreign.Ptr[laws.Obj], src: Bytes, mut dst: Bytes, x: f32) -> f64 waits
pub fn done(f: Foreign[laws.Laws])
");
    let header = PackageLaw::pass(law.run(&[
        "inspect",
        law.path("ffi_laws").to_str().unwrap(),
        "--foreign-header",
        "local/ffi_laws@1/native",
    ]));
    law.write("ffi_laws/native.h", header);
    law.write(
        "ffi_laws/native.c",
        r#"
#include "native.h"
HIRSEL_ABI_TEXT
static uint8_t cell;
int32_t hfl_release(void *p) { return p == &cell ? 0 : 1; }
void *hfl_create(void) { return &cell; }
double hfl_edit(void *p, const uint8_t *src, uint64_t src_len,
                uint8_t *dst, uint64_t dst_len, float x) {
    return p == &cell && src != dst ? x + src_len + dst_len : 0;
}
void hfl_done(void) {}
"#,
    );
    let options = native_options(Backend::Cranelift, law.dir.path());
    let Link::Driver(cc) = options.link else {
        unreachable!()
    };
    let output = Command::new(cc)
        .arg("-std=c11")
        .arg("-c")
        .arg(law.path("ffi_laws/native.c"))
        .arg("-o")
        .arg(law.path("native.o"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let bytes = std::fs::read(law.path("native.o")).unwrap();
    let object = object::File::parse(bytes.as_slice()).unwrap();
    let section = object
        .section_by_name(match crate::host::HOST_TARGET.object_format() {
            hirsel_core_layout::ObjectFormat::Elf => ".hirsel_abi",
            hirsel_core_layout::ObjectFormat::MachO => "__hirsel_abi",
        })
        .unwrap();
    assert_eq!(
        section.data().unwrap(),
        b"hfl_create stack () -> new local%2Fffi_laws@1/laws/Obj\n\
hfl_done stack () -> ()\n\
hfl_edit waits (handle local%2Fffi_laws@1/laws/Obj, bytes, mut bytes, f32) -> f64\n\
hfl_release waits (take local%2Fffi_laws@1/laws/Obj) -> i32\n"
    );
}

#[test]
fn foreign_publication_pins_grants_and_walks_only_reached_functions() {
    use crate::code_admission::{NativeSemantics, admit_local};
    use crate::code_store::{CodeStore, ObjectKind};
    use hirsel_core_ir::decode::Debit;
    use hirsel_core_ir::release_recipe::{GrantKind, Recipe};
    use sha2::{Digest, Sha256};

    let law = PackageLaw::new();
    let options = native_options(Backend::Cranelift, law.dir.path());
    let Link::Driver(cc) = options.link else {
        unreachable!()
    };
    law.write(
        "app/native.c",
        r#"
unsigned long long hfl_value(void) { return 1; }
static unsigned char cell;
void *hfl_make(void) { return &cell; }
void hfl_free(void *p) { (void)p; }
#define ABI "hfl_value stack () -> u64\n" \
            "hfl_make stack () -> new local%2Fapp@1/main/Obj\n" \
            "hfl_free waits (take local%2Fapp@1/main/Obj) -> ()\n"
__attribute__((used, section(".hirsel_abi")))
static const char abi[sizeof(ABI) - 1] = ABI;
"#
        .replace(".hirsel_abi", fixture_abi_section()),
    );
    let compile = Command::new(&cc)
        .current_dir(law.path("app"))
        .args(["-std=c11", "-fPIC", "-c", "native.c", "-o", "native.o"])
        .output()
        .unwrap();
    assert!(
        compile.status.success(),
        "{}",
        String::from_utf8_lossy(&compile.stderr)
    );
    let archive = Command::new(cc.with_file_name("llvm-ar"))
        .current_dir(law.path("app"))
        .args(["rcs", "native.a", "native.o"])
        .output()
        .unwrap();
    assert!(
        archive.status.success(),
        "{}",
        String::from_utf8_lossy(&archive.stderr)
    );
    let bytes = std::fs::read(law.path("app/native.a")).unwrap();
    let pin = ContentHash(Sha256::digest(&bytes).into());
    let pin_text = pin.to_string();
    law.manifest("app", "local/app", "1.0.0", &format!(r#"sources: [("main.hirsel", "main"), ("native.hirsel", "native")], dependencies: [], foreign: Some([
    ("native", Native(
        symbols: "hfl_",
        archives: [ArchiveFile(target: "{target}", file: "native.a", sha256: "{pin_text}")],
    )),
]),"#, target = options.target));
    law.write(
        "app/native.hirsel",
        "\
pub fn value(f: Foreign[main.I]) -> u64\n\
pub fn make(f: Foreign[main.I]) -> Option[foreign.Ptr[main.Obj]]\n\
pub fn free(f: Foreign[main.I], take p: foreign.Ptr[main.Obj]) waits\n",
    );
    let main = |body| {
        law.write("app/main.hirsel", format!(
        "pub opaque type I {{}}\npub opaque type Obj {{}}\npub fn main(f: Foreign[I]) -> Result[(), Exit] {{ {body} }}\n"
    ))
    };
    let store = CodeStore::new(law.path("code-store"));
    let publish = || {
        let root = PackageLaw::pass(law.run(&[
            "build",
            "--emit",
            "recipe",
            "app",
            "--grant",
            "Foreign=local/app@1/main/I",
        ]));
        let root = crate::native::recipe_build::parse_root(root.trim()).unwrap();
        let recipe = std::fs::read(store.path(ObjectKind::Recipe, root)).unwrap();
        let recipe = Recipe::decode(&recipe, &Debit::unlimited()).unwrap();
        (root, recipe)
    };

    main("Ok(())");
    let (_, grant_only) = publish();
    assert!(grant_only.foreign_modules.is_empty());
    let [archive] = grant_only.foreign_archives.as_slice() else {
        panic!("expected one pinned archive")
    };
    assert_eq!((archive.hash, archive.len), (pin, bytes.len() as u64));
    assert_eq!(
        std::fs::read(store.path(ObjectKind::ForeignArchive, pin)).unwrap(),
        bytes
    );
    let [grant] = grant_only.launch.grants.as_slice() else {
        panic!("expected one grant")
    };
    assert_eq!(
        (grant.kind, grant.values.as_slice(), grant.archive),
        (
            GrantKind::Foreign,
            ["local/app@1/main/I".to_owned()].as_slice(),
            Some(*archive)
        )
    );

    main("let _ = native.value(f); Ok(())");
    let (root, called) = publish();
    assert_eq!(called.foreign_archives, grant_only.foreign_archives);
    let [leaf] = called.foreign_modules.as_slice() else {
        panic!("expected one reached module")
    };
    let [reached] = leaf.functions.as_slice() else {
        panic!("expected one reached function")
    };
    assert_eq!(
        reached.identity.definition.to_string(),
        "local/app@1/native/value"
    );
    assert_eq!(
        reached.header,
        "(core@1/core/Foreign[local%2Fapp@1/main/I])->u64"
    );
    admit_local(
        &store,
        root,
        &crate::code_admission::limits::local_admission_limits(),
        &NativeSemantics,
    )
    .unwrap();

    main("let _ = native.make(f); Ok(())");
    let (root, made) = publish();
    let [leaf] = made.foreign_modules.as_slice() else {
        panic!("expected one reached module")
    };
    let functions: BTreeSet<_> = leaf
        .functions
        .iter()
        .map(|row| row.identity.definition.0.name.as_str())
        .collect();
    assert_eq!(functions, BTreeSet::from(["free", "make"]));
    admit_local(
        &store,
        root,
        &crate::code_admission::limits::local_admission_limits(),
        &NativeSemantics,
    )
    .unwrap();
}

#[test]
fn prop_law_recorder_captures_settled_outcomes() {
    let law = PackageLaw::property_example();
    let (status, stdout, stderr) = law.run(&["test", "app", "--laws", "--json"]);
    assert_eq!(status, Some(1), "{stdout}\n{stderr}");
    let json: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let tests = json["tests"].as_array().unwrap();
    assert_eq!(tests.len(), 4);
    for (test, callee, class, numbers, bound, passed) in [
        (
            "catch_all",
            "all",
            "truncated",
            Some([5, 0]),
            Some("cases=5"),
            true,
        ),
        ("discards", "all", "vacuous", Some([0, 4]), None, true),
        ("exhaustive", "all", "held", Some([10, 0]), None, true),
        ("falsified", "check", "falsified", None, None, false),
    ] {
        let row = tests
            .iter()
            .find(|r| r["definition"] == format!("local/app@1/main/{test}"))
            .unwrap();
        assert_eq!(row["passed"], passed, "{row}");
        let [observed] = row["laws"].as_array().unwrap().as_slice() else {
            panic!("expected one observed law: {row}")
        };
        assert_eq!(observed["callee"], callee);
        assert_eq!(observed["site"], format!("local/app@1/main/{test}#1"));
        assert_eq!(observed["class"], class);
        assert_eq!(observed["bound"], serde_json::json!(bound));
        if let Some(numbers) = numbers {
            assert_eq!(observed["numbers"], serde_json::json!(numbers));
        }
    }
}

#[test]
fn prop_law_table_reports_and_reuses_rows() {
    let law = PackageLaw::property_example();
    let driver = hirsel_native_fixtures::ClosedTestDriver::install(&law);
    law.write(
        "app/main.hirsel",
        format!(
            "{PROP_LAW_PACKAGE}{}",
            r#"
fn second_site(first: bool) {
    if first {
        let _ = std.prop.all(std.prop.config(), std.prop.u64_in(0, 9), ok)
    }
    let mut c = std.prop.config()
    c.cases = 10
    let _ = std.prop.all(c, std.prop.u64_in(0, 9), ok)
}

@test
fn exact_limit() -> Result[(), ()] {
    second_site(false)
    Ok(())
}

@test
fn step_bound() -> Result[(), ()] {
    let mut c = std.prop.config()
    c.gen_steps = 0
    let _ = std.prop.all(c, std.prop.u64_in(0, 9), ok)
    Ok(())
}
"#
        ),
    );
    let (status, text, stderr) = law.run(&["test", "app", "--laws"]);
    assert_eq!(status, Some(1), "{text}\n{stderr}");
    for line in [
        "all  catch_all#1  truncated (run 5, discarded 0; cases=5)",
        "all  discards#1  vacuous (run 0, discarded 4)",
        "all  exhaustive#1  held (run 10, discarded 0)",
        "all  second_site#2  held (run 10, discarded 0)",
        "all  step_bound#1  truncated (run 0, discarded 0; max_choices/gen_steps) (per build)",
    ] {
        assert!(
            text.lines().any(|actual| actual.trim() == line),
            "missing {line}:\n{text}"
        );
    }
    let json_run = |extra: &[&str]| {
        let mut args = vec!["test", "app", "--laws", "--json", "--filter", "exact_limit"];
        args.extend_from_slice(extra);
        let stdout = PackageLaw::pass(driver.run(&law, &args));
        let json: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        json["tests"][0].clone()
    };
    let executed = json_run(&["--rerun"]);
    let reused = json_run(&[]);
    assert_eq!(executed["source"], "executed");
    assert_eq!(reused["source"], "cached");
    assert_eq!(reused["laws"], executed["laws"]);
    assert_eq!(
        reused["laws"],
        serde_json::json!([{
            "callee": "all", "site": "local/app@1/main/second_site#2", "class": "held",
            "numbers": [10, 0], "bound": null, "per_build": false, "witnessed": {}
        }])
    );
}

#[test]
fn law_lock_checks_static_columns_and_preserves_unselected_lines() {
    let law = PackageLaw::new();
    law.app("app", "dependencies: [(\"std\", Toolchain(package: \"std\", major: 1, authority: []))], tests: Some(Tests(sources: [(\"laws.hirsel\", \"main\")], root_limit: Some(67108864), grants: [], runs: [])),");
    law.write("app/laws.hirsel", PROP_LAW_PACKAGE);
    PackageLaw::pass(law.run(&["laws", "write", "app"]));
    let initial = std::fs::read_to_string(law.path("app/hirsel.laws")).unwrap();
    assert!(
        initial
            .lines()
            .any(|line| line.starts_with("local/app@1/main/catch_all "))
    );
    assert!(!law.path("app/hirsel.lock").exists());
    PackageLaw::pass(law.run(&["laws", "check", "app"]));
    law.write(
        "app/laws.hirsel",
        PROP_LAW_PACKAGE.replace("c.cases = 5", "c.cases = 6"),
    );
    let (status, stdout, stderr) = law.run(&["laws", "check", "app"]);
    assert_eq!(status, Some(1), "{stdout}\n{stderr}");
    let lines = stdout.lines().collect::<Vec<_>>();
    assert_eq!(lines.len(), 1, "{stdout}");
    assert!(
        lines[0].starts_with("local/app@1/main/catch_all: src "),
        "{stdout}"
    );
    PackageLaw::pass(law.run(&["laws", "write", "app"]));
    PackageLaw::pass(law.run(&["laws", "check", "app"]));

    const OTHERS: &str = "local/app@1/main/discards src=0000000000000001 sig=0000000000000002 run=0000000000000003 bug=- oracle=- rows=all#1:vacuous:0/4\n";
    const SELECTED: &str = "local/app@1/main/catch_all src=0000000000000004 sig=0000000000000005 run=0000000000000006 bug=- oracle=-";
    let path = "app/hirsel.laws";
    law.write(
        path,
        format!("hirsel.laws 1\n{SELECTED} rows=pending\n{OTHERS}"),
    );
    PackageLaw::pass(law.run(&[
        "test",
        "app",
        "--laws",
        "--write-laws",
        "--filter",
        "catch_all",
    ]));
    assert_eq!(
        std::fs::read_to_string(law.path(path)).unwrap(),
        format!("hirsel.laws 1\n{SELECTED} rows=all#1:truncated:6/0\n{OTHERS}")
    );
}

/// Bug (2443): a law matching a contextual constructor hashed every visible
/// constructor of that name, so one unused `Malformed` in std.proxy moved 74
/// lock rows in packages that never use it.
#[test]
fn law_signature_covers_the_resolved_constructor_type_only() {
    let law = PackageLaw::new();
    law.manifest("app", "local/app", "1.0.0", "sources: [(\"main.hirsel\", \"main\"), (\"shapes.hirsel\", \"shapes\"), (\"decoy.hirsel\", \"decoy\")], dependencies: [(\"std\", Toolchain(package: \"std\", major: 1, authority: []))], tests: Some(Tests(sources: [(\"laws.hirsel\", \"laws\")], root_limit: Some(67108864), grants: [], runs: [])),");
    law.write("app/main.hirsel", PACKAGE_MAIN);
    law.write(
        "app/shapes.hirsel",
        "pub type Shape = Round(u64) | Flat\npub fn flat() -> Shape { Flat }\n",
    );
    law.write("app/decoy.hirsel", "pub type Other = Bumpy | Lumpy\n");
    law.write("app/laws.hirsel", "@test\nfn law() -> Result[(), ()] {\n    match shapes.flat() {\n        Flat => Ok(()),\n        _ => Error(()),\n    }\n}\n");
    let columns = |law: &PackageLaw| {
        PackageLaw::pass(law.run(&["laws", "write", "app"]));
        PackageLaw::pass(law.run(&["laws", "check", "app"]));
        let lock = std::fs::read_to_string(law.path("app/hirsel.laws")).unwrap();
        let line = lock
            .lines()
            .find(|line| line.starts_with("local/app@1/laws/law "))
            .unwrap_or_else(|| panic!("{lock}"))
            .to_owned();
        let field = |name: &str| {
            line.split(' ')
                .find_map(|f| f.strip_prefix(name))
                .unwrap()
                .to_owned()
        };
        (field("src="), field("sig="))
    };
    let (src, sig) = columns(&law);
    law.write(
        "app/decoy.hirsel",
        "pub type Other = Bumpy | Lumpy | Flat\n",
    );
    assert_eq!(
        columns(&law),
        (src.clone(), sig.clone()),
        "an unused same-named constructor moved the law"
    );
    law.write(
        "app/shapes.hirsel",
        "pub type Shape = Round(u64) | Flat | Square\npub fn flat() -> Shape { Flat }\n",
    );
    let (moved_src, moved_sig) = columns(&law);
    assert_eq!(moved_src, src);
    assert_ne!(
        moved_sig, sig,
        "a variant added to the resolved type kept the law's signature"
    );
}

#[test]
fn law_baseline_compares_full_runs_and_keeps_test_results() {
    let law = PackageLaw::new();
    law.app("app", "dependencies: [(\"std\", Toolchain(package: \"std\", major: 1, authority: []))], tests: Some(Tests(sources: [], root_limit: Some(67108864), grants: [], runs: [])),");
    law.write(
        "app/main.hirsel",
        r#"
fn property(x: u64) -> Result[(), String] {
    let _ = std.prop.sometimes("big", x > 100)
    Ok(())
}

@test
fn range() -> Result[(), ()] {
    match std.prop.all(std.prop.config(), std.prop.u64_in(0, 4), property) {
        Held(5, 0) => Ok(()),
        _ => Error(()),
    }
}
"#,
    );
    let columns = "src=0000000000000001 sig=0000000000000002 run=0000000000000003 bug=- oracle=-";
    law.write(
        "base.laws",
        format!(
            "hirsel.laws 1\nlocal/app@1/main/range {columns} rows=all#1:held:10/0;sometimes:big\n"
        ),
    );
    let (status, stdout, stderr) =
        law.run(&["test", "app", "--laws-baseline", "base.laws", "--json"]);
    assert_eq!(status, Some(1), "{stdout}\n{stderr}");
    let report: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(report["passed"], false);
    assert_eq!(report["tests"][0]["passed"], true);
    assert_eq!(
        report["law_regressions"],
        serde_json::json!([
            "local/app@1/main/range all#1: held 5/0 below held 10/0",
            "local/app@1/main/range sometimes:big: witnessed 0, baseline witnessed"
        ])
    );
    law.write(
        "base.laws",
        format!("hirsel.laws 1\nlocal/app@1/main/range {columns} rows=all#1:held:5/0\n"),
    );
    PackageLaw::pass(law.run(&["test", "app", "--laws-baseline", "base.laws"]));

    for (option, value) in [
        ("--filter", Some("range")),
        ("--seed", Some("1")),
        ("--sim", None),
        ("--seeds", Some("2")),
        ("--property-corpus", Some("corpus")),
        ("--replay", None),
    ] {
        let mut args = vec!["test", "app", "--laws-baseline", "base.laws", option];
        args.extend(value);
        PackageLaw::refuse(
            law.run(&args),
            &format!("test: --laws-baseline compares a full run; drop {option}"),
        );
    }
}

#[test]
fn prop_witness_counts_include_zero_and_spawned_tasks() {
    let law = PackageLaw::new();
    law.app("app", "dependencies: [(\"std\", Toolchain(package: \"std\", major: 1, authority: []))], tests: Some(Tests(sources: [], root_limit: Some(67108864), grants: [Tasks], runs: [])),");
    law.write(
        "app/main.hirsel",
        r#"
fn sometimes_big(x: u64) -> Result[(), String] {
    if std.prop.sometimes("big", x > 100) { Error(string.from("outside range")) } else { Ok(()) }
}

@test
fn no_big_numbers() -> Result[(), ()] {
    match std.prop.all(std.prop.config(), std.prop.u64_in(0, 9), sometimes_big) {
        Held(10, 0) => Ok(()),
        _ => Error(()),
    }
}

fn observe_child(take input: u64) -> Result[(), String] {
    if std.prop.sometimes("t", true) { Ok(()) } else { Error(string.from("lost condition")) }
}

fn spawn_witness(take sample: std.prop.Case[u64]) -> Result[(), String] waits {
    let input = sample.value
    let child = task.spawn(sample.tasks, bytes 65536, take input, observe_child)
    match task.join(take child) {
        Ok(Ok(())) => Ok(()),
        _ => Error(string.from("child failed")),
    }
}

@test
fn across_tasks(tasks: Tasks) -> Result[(), ()] waits {
    let mut c = std.prop.config()
    c.cases = 4
    std.prop.check_tasks(tasks, c, std.prop.u64_in(0, 9), spawn_witness)
}
"#,
    );
    for jobs in ["1", "2", "4"] {
        let stdout = PackageLaw::pass(law.run(&["test", "app", "--laws", "-j", jobs]));
        assert_eq!(
            stdout
                .lines()
                .filter(|line| line.trim_start().starts_with("sometimes "))
                .map(str::trim)
                .collect::<Vec<_>>(),
            ["sometimes t 4", "sometimes big 0"],
            "-j {jobs}: {stdout}"
        );
    }
}

include!("test_run_workspace_native.rs");

fn package_test_row(output: (Option<i32>, String, String), status: i32) -> serde_json::Value {
    assert_eq!(output.0, Some(status), "{}\n{}", output.1, output.2);
    let results: serde_json::Value = serde_json::from_str(&output.1).unwrap();
    let tests = results["tests"].as_array().unwrap();
    assert_eq!(tests.len(), 1);
    tests[0].clone()
}

#[test]
fn package_l7_pins_reach_the_check_and_test_keys() {
    let law = PackageLaw::new();
    let driver = hirsel_native_fixtures::ClosedTestDriver::install(&law);
    law.fixture_json();
    let app_source = r#"
pub fn main() -> Result[(), Exit] {
    if json.version() == 1u64 { Ok(()) } else { Error(Exit(status: 3u8)) }
}
@test
fn version() -> Result[(), ()] { if json.version() > 0u64 { Ok(()) } else { Error(()) } }
"#;
    let select = |root: &str, archive: &str| {
        law.app(
            "app",
            &format!(
                r#"dependencies: [
    ("json", Published(
        package: "fixture.test/json",
        major: 1,
        root: "{root}",
        locator: Archive("vendor/{archive}.hpkg"),
        authority: [],
    )),
], tests: Some(Tests(sources: [], root_limit: Some(67108864), grants: [], runs: [])),"#
            ),
        );
        law.write("app/main.hirsel", app_source);
        law.write(
            &format!("app/vendor/{archive}.hpkg"),
            std::fs::read(law.path(&format!("vendor/{archive}.hpkg"))).unwrap(),
        );
    };
    select(PACKAGE_X, "jx");
    let tested = || driver.run(&law, &["test", "app", "--json"]);
    let checked = |law: &PackageLaw| {
        let stdout = PackageLaw::pass(law.run(&["check", "app", "--json"]));
        serde_json::from_str::<serde_json::Value>(&stdout).unwrap()
    };
    let row = package_test_row(tested(), 0);
    assert_eq!(row["source"], "executed");
    let first = PackageLaw::pass(law.run(&["build", "--emit", "recipe", "app"]));
    let alternate =
        PackageLaw::pass(law.with_store(&["build", "--emit", "recipe", "app"], "alternate"));
    assert_eq!(first, alternate);
    select(PACKAGE_Y, "jy");
    let warm = checked(&law);
    let cold = PackageLaw::new();
    for file in ["hirsel.hcfg", "main.hirsel", "vendor/jy.hpkg"] {
        let file = format!("app/{file}");
        cold.write(&file, std::fs::read(law.path(&file)).unwrap());
    }
    assert_eq!(warm["rechecked"], checked(&cold)["rechecked"]);
    assert!(warm["rechecked"].as_u64().unwrap() > 0);
    let row = package_test_row(tested(), 0);
    assert_eq!(row["source"], "executed");
    law.manifest("unused", "fixture.test/json", "1.0.0", "sources: [(\"json.hirsel\", \"json\"), (\"unused.hirsel\", \"unused\")], dependencies: [],");
    law.write("unused/json.hirsel", PACKAGE_Y_SOURCE);
    law.write(
        "unused/unused.hirsel",
        "pub fn never_called() -> u64 { 70u64 }\n",
    );
    let extra = law.fixture("unused", "vendor/unused.hpkg");
    let (_, root) = extra.trim().rsplit_once(' ').unwrap();
    select(root, "unused");
    let row = package_test_row(tested(), 0);
    assert_eq!(row["source"], "cached");
    law.write(
        "work/hirsel.hcfg",
        "pkg_v1.Workspace(members: [\"app\", \"json\"])\n",
    );
    law.library(
        "work/json",
        "fixture.test/json",
        "1.0.0",
        PACKAGE_X_SOURCE,
        "",
    );
    law.app("work/app", "dependencies: [(\"json\", Path(package: \"fixture.test/json\", major: 1, path: \"../json\", authority: []))],");
    law.write("work/app/main.hirsel", app_source);
    assert_eq!(
        PackageLaw::pass(law.run(&["build", "--emit", "recipe", "work/app"])),
        first
    );
}

#[test]
fn package_l9_moved_sites_end_a_pass_without_changing_the_address() {
    let law = PackageLaw::new();
    let initial = "pub fn quot(x: u64, y: u64, z: u64) -> u64 { x / y / z }\n";
    let edited = initial.replace("x / y / z", "(x / y) / z");
    let source = r#"
fn site(take outcome: Result[Result[u64, Causes], Capacity]) -> Option[Site] {
    match take outcome {
        Ok(Error(take causes)) => {
            for cause in causes { return Some(cause.site) }
            None
        },
        _ => None
    }
}
@test
fn same_site() -> Result[(), ()] {
    let a = site(isolate(fn() -> u64 { math.quot(8u64, 0u64, 1u64) }))
    let b = site(isolate(fn() -> u64 { math.quot(8u64, 1u64, 0u64) }))
    match (a, b) {
        (Some(x), Some(y)) if x == y => Ok(()),
        _ => Error(())
    }
}
"#;
    let write_test = |law: &PackageLaw, root: &str, archive: &str| {
        law.app("app", &format!(r#"dependencies: [
    ("math", Published(
        package: "fixture.test/math",
        major: 1,
        root: "{root}",
        locator: Archive("{archive}"),
        authority: [],
    )),
], tests: Some(Tests(sources: [("tests.hirsel", "tests")], root_limit: Some(67108864), grants: [], runs: [])),"#));
        law.write("app/tests.hirsel", source);
    };
    let bind = |law: &PackageLaw, fixture: &str, text: &str| {
        law.library(fixture, "fixture.test/math", "1.0.0", text, "");
        std::fs::create_dir_all(law.path("app")).unwrap();
        let archive = format!("{fixture}.hpkg");
        let result = law.fixture(fixture, &format!("app/{archive}"));
        let (_, root) = result.trim().rsplit_once(' ').unwrap();
        write_test(law, root, &archive);
    };
    bind(&law, "a", initial);
    let test = |law: &PackageLaw| law.run(&["test", "app", "--json"]);
    let address = || {
        let workspace = hirsel_pkg::package_workspace::Workspace::discover(&law.path("app"))
            .unwrap()
            .unwrap();
        let selected = workspace.selected().unwrap().clone();
        let resolved = hirsel_pkg::package_resolve::Resolution::resolve(
            workspace,
            hirsel_pkg::package_store::PackageStore::new(Some(law.path("packages"))).unwrap(),
            false,
        )
        .unwrap();
        let app = resolved
            .package_dir(&selected, true, crate::installation::installed_packages)
            .unwrap();
        let mut request =
            CheckRequest::from_app(app, Some(&law.libraries), &law.path("address-store")).unwrap();
        request.entry = None;
        let product = Driver::new(hirsel_compiler_id::IDENTITY)
            .check(request, &mut Meter::new(false))
            .unwrap();
        let path = DefPath::from_full("local/app@1/tests/same_site").unwrap();
        product
            .reachable(&path, 65536)
            .unwrap()
            .address(&path)
            .unwrap()
    };
    let a = package_test_row(test(&law), 0);
    assert_eq!(a["source"], "executed");
    let a_address = address();
    bind(&law, "b", &edited);
    let warm = package_test_row(test(&law), 1);
    assert_eq!(warm["source"], "executed");
    assert_eq!(warm["passed"], false);
    assert!(warm["stopped"].is_null(), "{warm}");
    assert_eq!(address(), a_address);

    let cold = PackageLaw::new();
    bind(&cold, "b", &edited);
    let cold = package_test_row(test(&cold), 1);
    assert_eq!(cold["source"], "executed");
    assert_eq!(cold["passed"], false);
    assert!(cold["stopped"].is_null(), "{cold}");
}

#[test]
fn package_l14_a_rename_reaches_images_sites_and_the_recipe() {
    let law = PackageLaw::new();
    let set_up = |law: &PackageLaw, name: &str| {
        law.write(
            "work/hirsel.hcfg",
            "pkg_v1.Workspace(members: [\"app\", \"json\"])\n",
        );
        law.app("work/app", "dependencies: [(\"json\", Path(package: \"fixture.test/json\", major: 1, path: \"../json\", authority: []))],");
        law.write("work/app/main.hirsel", "pub fn main() -> Result[(), Exit] {\n    let value = json.half(0u64)\n    if value == 0u64 { Ok(()) } else { Error(Exit(status: 1u8)) }\n}\n");
        law.manifest(
            "work/json",
            "fixture.test/json",
            "1.0.0",
            &format!("sources: [(\"{name}.hirsel\", \"json\")], dependencies: [],"),
        );
        law.write(
            &format!("work/json/{name}.hirsel"),
            "pub fn half(x: u64) -> u64 { 8u64 / x }\n",
        );
    };
    set_up(&law, "old");
    PackageLaw::pass(law.run(&["check", "work/app"]));
    assert_eq!(
        std::fs::read_dir(law.path("compiler-store/package-images"))
            .unwrap()
            .count(),
        1
    );
    let old = PackageLaw::pass(law.run(&["build", "--emit", "recipe", "work/app"]));
    std::fs::remove_file(law.path("work/json/old.hirsel")).unwrap();
    set_up(&law, "new");
    let (status, stdout, stderr) = law.run(&["run", "work/app"]);
    assert_ne!(status, Some(0), "{stdout}\n{stderr}");
    assert!(
        stderr.contains("fixture.test/json@1/new.hirsel"),
        "{stdout}\n{stderr}"
    );
    let renamed = PackageLaw::pass(law.run(&["build", "--emit", "recipe", "work/app"]));
    assert_ne!(renamed, old);
    let cold = PackageLaw::new();
    set_up(&cold, "new");
    assert_eq!(
        renamed,
        PackageLaw::pass(cold.run(&["build", "--emit", "recipe", "work/app"]))
    );
}

#[test]
fn package_manifest_refusals_follow_workspace_member_and_key_order() {
    let law = PackageLaw::new();
    law.write(
        "work/hirsel.hcfg",
        "pkg_v1.Workspace(members: [\"zeta\", \"alpha\"])\n",
    );
    law.write(
        "work/zeta/hirsel.hcfg",
        "pkg_v1.Package(zzz: true, aaa: true, name: \"local/zeta\", version: \"1.0.0\", charge: ChargeV1, sources: [], dependencies: [])\n",
    );
    law.library("work/alpha", "Alpha", "1.0.0", PACKAGE_X_SOURCE, "");

    for directory in ["work", "work/zeta"] {
        PackageLaw::refuse(
            law.run(&["lock", directory]),
            concat!(
                "work/zeta/hirsel.hcfg: Invalid(\"unknown field\") at  (bytes 26..29)\n",
                "hirsel: work/zeta/hirsel.hcfg: Invalid(\"unknown field\") at  (bytes 15..18)\n",
                "hirsel: work/alpha/hirsel.hcfg: package.name: \"Alpha\" is not ",
                "a scoped or local name",
            ),
        );
        assert!(!law.path("work/hirsel.lock").exists());
    }
}

#[test]
fn package_pack_output_cannot_alias_a_fetched_archive() {
    let law = PackageLaw::new();
    law.fixture_json();
    law.library("work", "fixture.test/wrap", "1.0.0",
        "pub fn answer() -> u64 { 42 }\n",
        &format!("dependencies: [(\"json\", Published(package: \"fixture.test/json\", major: 1, root: \"{PACKAGE_X}\", locator: Archive(\"json.hpkg\"), authority: []))],"),
    );
    std::fs::rename(law.path("vendor/jx.hpkg"), law.path("work/json.hpkg")).unwrap();
    std::fs::hard_link(law.path("work/json.hpkg"), law.path("output.hpkg")).unwrap();
    let original = std::fs::read(law.path("output.hpkg")).unwrap();
    PackageLaw::refuse(
        law.run(&["pack", "work", "--output", "output.hpkg"]),
        "--output output.hpkg is an input of this command",
    );
    assert_eq!(std::fs::read(law.path("output.hpkg")).unwrap(), original);
    assert!(!law.path("work/hirsel.lock").exists());
}

#[test]
fn package_pack_output_cannot_alias_an_input() {
    let law = PackageLaw::new();
    law.library("jx", "fixture.test/json", "1.0.0", PACKAGE_X_SOURCE, "");
    std::fs::hard_link(law.path("jx/json.hirsel"), law.path("linked.hpkg")).unwrap();
    let store_entry = package_entry("packages", PACKAGE_X);
    for out in ["jx/hirsel.hcfg", "linked.hpkg", "jx/hirsel.lock"] {
        PackageLaw::refuse(
            law.run(&["pack", "jx", "--output", out]),
            &format!("--output {out} is an input of this command"),
        );
        assert!(!law.path("jx/hirsel.lock").exists());
        law.empty_store();
    }
    std::fs::create_dir_all(law.path(&store_entry).parent().unwrap()).unwrap();
    PackageLaw::refuse(
        law.run(&["pack", "jx", "--output", &store_entry]),
        &format!("--output {store_entry} is an input of this command"),
    );
    assert!(!law.path(&store_entry).exists());
    assert!(!law.path("jx/hirsel.lock").exists());
    assert_eq!(
        std::fs::read_to_string(law.path("linked.hpkg")).unwrap(),
        PACKAGE_X_SOURCE
    );
}

#[test]
fn package_l8_foreign_metadata_matches_cold_requests() {
    use sha2::{Digest, Sha256};

    let law = PackageLaw::new();
    let runtime = native_options(Backend::Cranelift, law.dir.path());
    let Link::Driver(cc) = runtime.link else {
        unreachable!()
    };
    law.write(
        "adapter.c",
        r#"
#include <stdint.h>
uint64_t PING(void) { return UINT64_C(1); }

#define TEXT_(x) #x
#define TEXT(x) TEXT_(x)
#define ABI TEXT(PING) " stack () -> u64\n"
__attribute__((used, section(".hirsel_abi")))
static const char abi[sizeof(ABI) - 1] = ABI;
"#
        .replace(".hirsel_abi", fixture_abi_section()),
    );
    std::fs::create_dir_all(law.path("work/math/native")).unwrap();
    let archive = |prefix: &str| {
        let compiled = Command::new(&cc)
            .current_dir(law.dir.path())
            .args([
                "-std=c11",
                "-O2",
                "-fPIC",
                "-ffreestanding",
                "-fno-unwind-tables",
                "-fno-asynchronous-unwind-tables",
                "-fno-addrsig",
                "-fno-ident",
                "-fno-stack-protector",
                &format!("-DPING={prefix}ping"),
                "-c",
                "adapter.c",
                "-o",
                "adapter.o",
            ])
            .output()
            .unwrap();
        assert!(
            compiled.status.success(),
            "{}",
            String::from_utf8_lossy(&compiled.stderr)
        );
        let path = format!("work/math/native/{prefix}.a");
        let archived = Command::new(cc.with_file_name("llvm-ar"))
            .current_dir(law.dir.path())
            .args(["rcs", &path, "adapter.o"])
            .output()
            .unwrap();
        assert!(
            archived.status.success(),
            "{}",
            String::from_utf8_lossy(&archived.stderr)
        );
        let bytes = std::fs::read(law.path(&path)).unwrap();
        hirsel_core_ids::hex::encode(&Sha256::digest(bytes))
    };
    let hm = archive("hm_");
    let hn = archive("hn_");
    law.write("work/math/native/arm.a", b"");

    law.write(
        "work/hirsel.hcfg",
        "pkg_v1.Workspace(members: [\"app\", \"math\"])\n",
    );
    law.app("work/app", "dependencies: [(\"math\", Path(package: \"fixture.test/math\", major: 1, path: \"../math\", authority: [Foreign]))],");
    law.write(
        "work/app/main.hirsel",
        r#"
pub fn main(f: Foreign[math.Math]) -> Result[(), Exit] {
    if math.ping(f) == 1u64 { Ok(()) } else { Error(Exit(status: 1u8)) }
}
"#,
    );
    law.write(
        "work/math/math.hirsel",
        r#"
pub opaque type Math {}
pub fn ping(f: Foreign[Math]) -> u64 { native.ping(f) }
"#,
    );
    law.write(
        "work/math/native.hirsel",
        "pub fn ping(f: Foreign[math.Math]) -> u64\n",
    );
    let configure = |symbols: Option<&str>, arm: bool| {
        let mut manifest = String::from(
            "sources: [(\"math.hirsel\", \"math\"), (\"native.hirsel\", \"native\")], dependencies: [],",
        );
        if let Some(symbols) = symbols {
            let pin = if symbols == "hm_" { &hm } else { &hn };
            manifest.push_str(&format!(
                r#"
foreign: Some([("native", Native(symbols: "{symbols}", archives: [
  ArchiveFile(target: "{target}", file: "native/{symbols}.a", sha256: "{pin}"),
"#,
                target = runtime.target
            ));
            if arm {
                manifest.push_str(r#"  ArchiveFile(target: "aarch64-unknown-linux-gnu", file: "native/arm.a", sha256: "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"),"#);
            }
            manifest.push_str("\n]))]),\n");
        }
        law.manifest("work/math", "fixture.test/math", "1.0.0", &manifest);
    };
    let cold = || {
        let fresh = PackageLaw::new();
        for file in [
            "work/hirsel.hcfg",
            "work/app/hirsel.hcfg",
            "work/app/main.hirsel",
            "work/math/hirsel.hcfg",
            "work/math/math.hirsel",
            "work/math/native.hirsel",
            "work/math/native/hm_.a",
            "work/math/native/hn_.a",
            "work/math/native/arm.a",
        ] {
            fresh.write(file, std::fs::read(law.path(file)).unwrap());
        }
        fresh
    };
    let check = |law: &PackageLaw| law.run(&["check", "work/app", "--json"]);
    let publish = |law: &PackageLaw| {
        PackageLaw::pass(law.run(&[
            "build",
            "--emit",
            "recipe",
            "work/app",
            "--grant",
            "Foreign=fixture.test/math@1/math/Math",
        ]))
    };

    configure(Some("hm_"), false);
    PackageLaw::pass(check(&law));
    let original = publish(&law);
    PackageLaw::pass(law.run(&[
        "run",
        "work/app",
        "--source-core",
        "--source-std",
        "--grant",
        "Foreign=fixture.test/math@1/math/Math",
    ]));
    configure(None, false);
    let warm = check(&law);
    let fresh = check(&cold());
    assert_eq!(warm.0, Some(1), "{}\n{}", warm.1, warm.2);
    assert_eq!(warm.0, fresh.0);
    let warm: serde_json::Value = serde_json::from_str(&warm.1).unwrap();
    let fresh: serde_json::Value = serde_json::from_str(&fresh.1).unwrap();
    assert_eq!(warm["diagnostics"], fresh["diagnostics"]);
    assert!(
        warm["diagnostics"]
            .as_array()
            .is_some_and(|rows| !rows.is_empty())
    );

    configure(Some("hn_"), false);
    let changed = publish(&law);
    assert_eq!(changed, publish(&cold()));
    assert_ne!(changed, original);

    configure(Some("hm_"), true);
    let second_target = publish(&law);
    assert_eq!(second_target, publish(&cold()));
    assert_ne!(second_target, original);

    law.write("work/math/native/hm_.a", b"abc");
    let build = |law: &PackageLaw| {
        law.run(&[
            "build",
            "work/app",
            "--grant",
            "Foreign=fixture.test/math@1/math/Math",
            "-o",
            "linked-program",
        ])
    };
    let warm = build(&law);
    let fresh = build(&cold());
    assert_eq!(warm.0, Some(2), "{}\n{}", warm.1, warm.2);
    assert_eq!(warm.0, fresh.0);
    let after_lock = |stderr: &str| {
        stderr
            .lines()
            .filter(|line| !line.starts_with("hirsel: created hirsel.lock"))
            .collect::<Vec<_>>()
            .join("\n")
    };
    assert_eq!(after_lock(&warm.2), after_lock(&fresh.2));
    assert!(
        warm.2.contains("FFI-3: archive") && warm.2.contains("does not match its pin:"),
        "{}",
        warm.2
    );
    assert!(!law.path("linked-program").exists());
}

include!("test_run_sqlite_native.rs");

#[test]
fn foreign_archive_refusals_precede_the_linker() {
    use crate::code_store::ObjectKind;
    use hirsel_core_layout::Target;
    use std::{fs, os::unix::fs::PermissionsExt};

    // This matrix checks ELF thin archives and SHT_INIT_ARRAY, then links
    // the x86_64 native control and a second control with the Arm Linux sysroot.
    match crate::host::HOST_TARGET {
        Target::X86_64Linux => (),
        Target::Aarch64Linux
        | Target::Aarch64Darwin
        | Target::Aarch64Ios
        | Target::Aarch64IosSim => return,
    }

    const TARGET: &str = "x86_64-unknown-linux-gnu";
    const ARM: &str = "aarch64-unknown-linux-gnu";
    const EMPTY: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
    const ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    const GRANT: &str = "Foreign=hirsel.ai/ffi_laws@1/laws/Laws";
    const PREFIX: &str =
        "FFI-3: archive laws.a of hirsel.ai/ffi_laws@1/native for x86_64-unknown-linux-gnu";

    let law = PackageLaw::new();
    let fixture = law.libraries.join("programs/ffi_laws");
    let original = fs::read_to_string(fixture.join("hirsel.hcfg")).unwrap();
    for file in [
        "laws.hirsel",
        "native.hirsel",
        "libffi_laws-aarch64-apple-darwin.a",
    ] {
        law.write(
            &format!("ffi_laws/{file}"),
            fs::read(fixture.join(file)).unwrap(),
        );
    }
    law.write(
        "ffi_laws/main.hirsel",
        r#"
pub fn main(f: Foreign[laws.Laws]) -> Result[(), Exit] {
    let _ = native.make(f)
    Ok(())
}
pub fn pure() -> Result[(), Exit] { Ok(()) }
pub fn retained(f: Foreign[laws.Laws]) -> Result[(), Exit] {
    let _ = match target.arch { X86_64 => 0u64, Aarch64 => native.made(f), Wasm32 => 0u64 }
    Ok(())
}
pub fn kept(f: Foreign[laws.Laws]) -> Result[(), Exit] {
    let a = target.arch
    let _ = match a { X86_64 => 0u64, Aarch64 => native.made(f), Wasm32 => 0u64 }
    Ok(())
}
pub fn refused() -> Result[(), Exit] {
    let _ = match target.arch { X86_64 => target.unsupported("needs aarch64"), Aarch64 => 0u64, Wasm32 => 0u64 }
    Ok(())
}
"#,
    );
    law.write(
        "ffi_laws/tests.hirsel",
        r#"
@test
fn ungranted() -> Result[(), ()] { Ok(()) }
@test
fn granted(f: Foreign[laws.Laws]) -> Result[(), ()] {
    let _ = native.make(f)
    Ok(())
}
"#,
    );
    let pinned = fs::read(fixture.join("libffi_laws.a")).unwrap();
    let fixture_pin = ObjectKind::ForeignArchive.hash(&pinned).to_string();
    let repin = |bytes: &[u8], pin: &str| {
        law.write("ffi_laws/laws.a", bytes);
        law.write(
            "ffi_laws/hirsel.hcfg",
            original
                .replace("libffi_laws.a", "laws.a")
                .replace(&fixture_pin, pin),
        );
    };
    let pinned_options = native_options(Backend::Cranelift, law.dir.path());
    let Link::Driver(cc) = pinned_options.link else {
        unreachable!()
    };
    let ld = cc.with_file_name("ld.lld");
    let ar = cc.with_file_name("llvm-ar");
    let called = law.path("linker-called");
    // Only link execution leaves a marker; aarch64 takes startup files and libc from the pinned Arm toolchain, not the host.
    let arm = PathBuf::from(
        std::env::var_os("HIRSEL_AARCH64_SYSROOT").expect("the pinned AArch64 sysroot"),
    );
    law.write("clang-wrapper", format!("#!/bin/sh\ncase \"$*\" in *--target={ARM}*) set -- --gcc-toolchain='{}' --sysroot='{}' \"$@\";; esac\nexec '{}' --ld-path='{}' \"$@\"\n", arm.parent().and_then(Path::parent).unwrap().display(), arm.display(), cc.display(), law.path("ld.lld").display()));
    law.write(
        "ld.lld",
        format!(
            "#!/bin/sh\n: > '{}'\nexec '{}' \"$@\"\n",
            called.display(),
            ld.display()
        ),
    );
    for script in ["clang-wrapper", "ld.lld"] {
        fs::set_permissions(law.path(script), fs::Permissions::from_mode(0o755)).unwrap();
    }
    let runtime = pinned_options.runtime.canonicalize().unwrap();
    let invoke = |action, engine, args: &[&str]| {
        let mut request = [
            action,
            "ffi_laws",
            "--backend",
            engine,
            "--cc",
            law.path("clang-wrapper").to_str().unwrap(),
            "--libraries",
            law.libraries.to_str().unwrap(),
            "--runtime",
            runtime.to_str().unwrap(),
            "--store",
            law.path("build").to_str().unwrap(),
            "--package-store",
            law.path("packages").to_str().unwrap(),
            "-o",
            "image",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect::<Vec<_>>();
        request.extend(args.iter().map(|arg| (*arg).to_owned()));
        hirsel_native_fixtures::process::tape_request(&request, law.dir.path())
    };
    let fail_build = |engine, target, expected: &str| {
        let (status, output, error) =
            invoke("build", engine, &["--target", target, "--grant", GRANT]);
        assert_eq!(status, Some(2), "{output}\n{error}");
        assert!(error.lines().any(|line| line == expected), "{error}");
        assert!(!called.exists(), "the linker ran before FFI-3 refusal");
    };
    for engine in ["cranelift", "llvm"] {
        repin(b"abc", EMPTY);
        fail_build(
            engine,
            TARGET,
            &format!(
                "{PREFIX} does not match its pin: expected sha256 {EMPTY}, found sha256 {ABC}"
            ),
        );
        repin(b"abc", ABC);
        fail_build(
            engine,
            TARGET,
            &format!("{PREFIX} is not an indexed ar archive"),
        );
        repin(&pinned, &fixture_pin);
        fail_build(
            engine,
            ARM,
            "FFI-3: hirsel.ai/ffi_laws@1/native has no archive for target aarch64-unknown-linux-gnu; its archives are for aarch64-apple-darwin, x86_64-unknown-linux-gnu",
        );
    }

    law.write(
        "ffi_laws/laws.c",
        r#"
extern long write(int, const void *, unsigned long);
void *hfl_make(void) { return 0; }
int hfl_free(void *p) { (void)p; return 0; }
__attribute__((constructor)) static void init(void) { write(2, "ctor\n", 5); }
"#,
    );
    let dir = law.path("ffi_laws");
    let compile = |target| {
        command(
            Command::new(&cc)
                .current_dir(&dir)
                .args(["-target", target, "-fPIC", "-c", "laws.c", "-o", "laws.o"]),
        )
        .unwrap();
    };
    let archive = |flags| {
        command(
            Command::new(&ar)
                .current_dir(&dir)
                .args([flags, "candidate.a", "laws.o"]),
        )
        .unwrap();
        let bytes = fs::read(dir.join("candidate.a")).unwrap();
        fs::remove_file(dir.join("candidate.a")).unwrap();
        bytes
    };
    let pin_bytes =
        |bytes: Vec<u8>| repin(&bytes, &ObjectKind::ForeignArchive.hash(&bytes).to_string());
    compile(TARGET);
    let thin = archive("rcsT");
    let initializer = archive("rcs");
    let mut stale_index = initializer.clone();
    let member_symbol = {
        let ar = object::read::archive::ArchiveFile::parse(stale_index.as_slice()).unwrap();
        let member = ar.members().next().unwrap().unwrap();
        let bytes = member.data(stale_index.as_slice()).unwrap();
        let inside = bytes
            .windows(9)
            .position(|word| word == b"hfl_make\0")
            .unwrap();
        bytes.as_ptr().addr() - stale_index.as_ptr().addr() + inside
    };
    stale_index[member_symbol] = b'x';
    compile(ARM);
    let wrong_machine = archive("rcs");
    for engine in ["cranelift", "llvm"] {
        pin_bytes(thin.clone());
        fail_build(
            engine,
            TARGET,
            &format!("{PREFIX} is a thin archive; its members are not inside the pinned bytes"),
        );
        pin_bytes(wrong_machine.clone());
        fail_build(
            engine,
            TARGET,
            &format!("{PREFIX}: member laws.o is not a relocatable object for {TARGET}"),
        );
        pin_bytes(stale_index.clone());
        fail_build(
            engine,
            TARGET,
            &format!(
                "{PREFIX} does not define hfl_make, declared at hirsel.ai/ffi_laws@1/native/make"
            ),
        );
        // PROG-6: FFI-3 checks the reach of retained code, so x86_64 needs no hfl_made for the
        // arm it rules out, and a scrutinee read through a local keeps both arms.
        let entry = |name| {
            invoke(
                "build",
                engine,
                &["--target", TARGET, "--grant", GRANT, "--entry", name],
            )
            .2
        };
        let made = format!(
            "{PREFIX} does not define hfl_made, declared at hirsel.ai/ffi_laws@1/native/made"
        );
        let retained = entry("hirsel.ai/ffi_laws@1/main/retained");
        assert!(!retained.contains("FFI-3"), "{retained}");
        let _ = (fs::remove_file(&called), fs::remove_file(law.path("image")));
        let kept = entry("hirsel.ai/ffi_laws@1/main/kept");
        assert!(
            kept.lines().any(|line| line == made) && !called.exists(),
            "{kept}"
        );
        // PROG-6: reaching `target.unsupported` refuses the build, warm store or not.
        let unsupported = format!(
            "PROG-6: main.refused reaches target.unsupported(\"needs aarch64\") for target {TARGET}"
        );
        for _ in 0..2 {
            let refused = entry("hirsel.ai/ffi_laws@1/main/refused");
            assert!(refused.lines().any(|line| line == unsupported), "{refused}");
        }
        pin_bytes(initializer.clone());
        let refusal = format!(
            "{PREFIX}: member laws.o has section .init_array of type SHT_INIT_ARRAY, which is not an admitted object feature"
        );
        fail_build(engine, TARGET, &refusal);
        let (status, output, error) = invoke("test", engine, &["--grant", GRANT, "--json"]);
        assert_eq!(status, Some(1), "{output}\n{error}");
        assert!(output.contains(&refusal), "{output}\n{error}");
        assert!(
            !output.contains("ctor") && !error.contains("ctor"),
            "{output}\n{error}"
        );
        let rows: serde_json::Value = serde_json::from_str(&output).unwrap();
        assert!(rows["tests"].as_array().unwrap().iter().any(|row| {
            row["definition"] == "hirsel.ai/ffi_laws@1/tests/ungranted" && row["passed"] == true
        }));
        fs::remove_file(&called).unwrap();
    }
    // FFI-3 Imports: an undefined symbol that no admitted input defines (the archives, the
    // runtime, the link closure's libraries) is refused before the linker runs; zlib's
    // deflate is in none of them.
    fs::write(
        dir.join("imports.c"),
        "extern int deflate(void *, int);\nint hfl_import(void) { return deflate(0, 0); }\n",
    )
    .unwrap();
    command(Command::new(&cc).current_dir(&dir).args([
        "-target",
        TARGET,
        "-fPIC",
        "-c",
        "imports.c",
        "-o",
        "imports.o",
    ]))
    .unwrap();
    fs::write(dir.join("candidate.a"), &pinned).unwrap();
    command(
        Command::new(&ar)
            .current_dir(&dir)
            .args(["rcs", "candidate.a", "imports.o"]),
    )
    .unwrap();
    let importing = fs::read(dir.join("candidate.a")).unwrap();
    fs::remove_file(dir.join("candidate.a")).unwrap();
    for engine in ["cranelift", "llvm"] {
        pin_bytes(importing.clone());
        fail_build(
            engine,
            TARGET,
            &format!("{PREFIX}: member imports.o imports deflate, which no admitted input defines"),
        );
    }
    // The non-foreign control runs last, so the refusal rows above run even when it fails.
    for engine in ["cranelift", "llvm"] {
        let _ = (
            fs::remove_file(law.path("image")),
            fs::remove_dir_all(law.path("image")),
        );
        let (pure_status, pure_output, pure_error) = invoke(
            "build",
            engine,
            &["--target", ARM, "--entry", "hirsel.ai/ffi_laws@1/main/pure"],
        );
        assert!(!pure_error.contains("FFI-3"), "{pure_error}");
        assert!(
            called.exists(),
            "the non-foreign control did not reach the linker: {engine} {pure_status:?}\n{pure_output}\n{pure_error}"
        );
        fs::remove_file(&called).unwrap();
    }
}

include!("test_run_main_error_native.rs");
