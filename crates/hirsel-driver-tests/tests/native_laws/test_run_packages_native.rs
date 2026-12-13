fn package_test_row(output: (Option<i32>, String, String), status: i32) -> serde_json::Value {
    assert_eq!(output.0, Some(status), "{}\n{}", output.1, output.2);
    let results = serde_json::from_str::<serde_json::Value>(&output.1).unwrap()["result"].take();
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
        serde_json::from_str::<serde_json::Value>(&stdout).unwrap()["result"].take()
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
        let resolved = hirsel_pkg_registry::package_resolve::Resolution::resolve(
            workspace,
            hirsel_pkg_registry::package_sources::PackageSources::new(Some(law.path("packages")))
                .unwrap(),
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
            .reachable(&path, hirsel_core_driver::InstanceLimit::fixed(65536))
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
    assert_ne!(warm["failure"]["kind"], "stopped", "{warm}");
    assert_eq!(address(), a_address);

    let cold = PackageLaw::new();
    bind(&cold, "b", &edited);
    let cold = package_test_row(test(&cold), 1);
    assert_eq!(cold["source"], "executed");
    assert_eq!(cold["passed"], false);
    assert_ne!(cold["failure"]["kind"], "stopped", "{cold}");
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
    assert_eq!(warm.0, Some(2), "{}\n{}", warm.1, warm.2);
    assert_eq!(warm.0, fresh.0);
    let warm = serde_json::from_str::<serde_json::Value>(&warm.1).unwrap();
    let fresh = serde_json::from_str::<serde_json::Value>(&fresh.1).unwrap();
    assert_eq!(warm["diagnostics"], fresh["diagnostics"]);
    assert!(!warm["diagnostics"].as_array().unwrap().is_empty());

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
        let rows = serde_json::from_str::<serde_json::Value>(&output).unwrap()["result"].take();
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
