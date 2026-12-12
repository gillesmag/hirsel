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
        let mut env: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        assert_eq!(env["result"]["passed"], false, "{env} {stderr}");
        let rows = env["result"]["tests"].as_array_mut().unwrap();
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
                assert_eq!(row["failure"]["kind"], "stopped", "{row}");
                assert!(wall_ms.is_null(), "{row}");
            }
        }
        assert_eq!(rows[1]["stdout"], "finished");
        assert!(std::fs::read_dir(&grant).unwrap().next().is_none());
        env["result"].take()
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
    version: "1.0.0", min_hirsel: "0.4.4",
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
        let result = serde_json::from_str::<serde_json::Value>(&stdout).unwrap()["result"].take();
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

    let refused = |extra: &[&str], want: &str| {
        let (status, out, err) = request(&args(extra));
        assert_ne!(status, Some(0), "{out}\n{err}");
        let msg =
            serde_json::from_str::<serde_json::Value>(&out).unwrap()["error"]["message"].take();
        assert!(msg.as_str().is_some_and(|t| t.contains(want)), "{out}");
    };
    refused(
        &["--set", "tests.root_limit=4096"],
        "this package declares tests in hirsel.hcfg",
    );
    configure(288, "missing", 296);
    refused(
        &[],
        "local/app@1/main/missing, which is not one of its tests",
    );
}

#[test]
fn inspect_foreign_header_matches_the_c_adapter() {
    use object::{Object, ObjectSection};

    let law = PackageLaw::new();
    law.manifest("ffi_laws", "local/ffi_laws", "1.0.0", r#"sources: [("laws.hirsel", "laws"), ("native.hirsel", "native")], dependencies: [], foreign: Some([("native", Native(symbols: "hfl_", archives: [ArchiveFile(target: "aarch64-apple-darwin", file: "unbuilt.a", sha256: "0000000000000000000000000000000000000000000000000000000000000000")]))]),"#);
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
    PackageLaw::refuse(
        law.run(&["check", law.path("ffi_laws").to_str().unwrap()]),
        &format!(
            "{}: foreign.native: archive \"unbuilt.a\" does not exist",
            law.path("ffi_laws/hirsel.hcfg").display()
        ),
    );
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
hfl_edit waits (handle local%2Fffi_laws@1/laws/Obj, list u8, mut list u8, f32) -> f64\n\
hfl_release waits (take local%2Fffi_laws@1/laws/Obj) -> i32\n"
    );
}

#[test]
fn foreign_publication_pins_grants_and_walks_only_reached_functions() {
    use crate::code_admission::{NativeSemantics, admit_local, limits::local_admission_limits};
    use crate::code_store::{CodeStore, ObjectKind};
    use hirsel_compiler_id::IDENTITY;
    use hirsel_core_ids::launch::GrantKind;
    use hirsel_core_ir::{decode::DecodeBudget, release_recipe::Recipe};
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
        let recipe = Recipe::decode(&recipe, &DecodeBudget::fixture().debit()).unwrap();
        (root, recipe)
    };

    main("Ok(())");
    let (_, grant_only) = publish();
    assert!(grant_only.foreign_modules.is_empty());
    assert!(grant_only.foreign_archives.is_empty());
    assert!(!store.path(ObjectKind::ForeignArchive, pin).exists());
    let [grant] = grant_only.launch.grants.as_slice() else {
        panic!("expected one grant")
    };
    assert_eq!(grant.kind, GrantKind::Foreign);
    assert_eq!(grant.values, ["local/app@1/main/I"]);
    assert_eq!(grant.archive, None);

    main("let _ = native.value(f); Ok(())");
    let (root, called) = publish();
    let [archive] = called.foreign_archives.as_slice() else {
        panic!("expected one pinned archive")
    };
    assert_eq!((archive.hash, archive.len), (pin, bytes.len() as u64));
    let [bound] = called.launch.grants.as_slice() else {
        panic!("expected one grant")
    };
    assert_eq!((bound.kind, &bound.values), (grant.kind, &grant.values));
    assert_eq!(bound.archive, Some(*archive));
    assert_eq!(
        std::fs::read(store.path(ObjectKind::ForeignArchive, pin)).unwrap(),
        bytes
    );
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
    let limits = local_admission_limits();
    admit_local(IDENTITY, &store, root, &limits, &NativeSemantics).unwrap();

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
    admit_local(IDENTITY, &store, root, &limits, &NativeSemantics).unwrap();
}

#[test]
fn prop_law_recorder_captures_settled_outcomes() {
    let law = PackageLaw::property_example();
    let (status, stdout, stderr) = law.run(&["test", "app", "--laws", "--json"]);
    assert_eq!(status, Some(1), "{stdout}\n{stderr}");
    let json = serde_json::from_str::<serde_json::Value>(&stdout).unwrap()["result"].take();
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

fn spawn_witness(take sample: std.prop.Case[u64, ()]) -> Result[(), String] waits {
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
    std.prop.check_tasks(tasks, (), c, std.prop.u64_in(0, 9), spawn_witness)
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
include!("test_run_manifest_native.rs");

include!("test_run_packages_native.rs");
