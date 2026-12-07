#[test]
fn published_toolchain_edge_unifies_with_trusted_workspace_member() {
    use hirsel_pkg::package_content::{Binding, Content, Id, Library, PackageArchive, Source};
    use std::collections::BTreeMap;

    let law = PackageLaw::new();
    let jwtbind = Id {
        name: "jwtbind".into(),
        major: 1,
    };
    let content = Content {
        id: Id {
            name: "fixture.test/mcp".into(),
            major: 1,
        },
        version: hirsel_pkg::package_manifest::name::Version::parse("1.0.0").unwrap(),
        min_hirsel: hirsel_core_ids::hirsel_version::Core::new(0, 4, 4),
        bindings: BTreeMap::from([("jwtbind".into(), (jwtbind, Binding::Toolchain))]),
        files: BTreeMap::from([(
            "mcp.hirsel".into(),
            Source {
                module: vec!["mcp".into()],
                bytes: "pub fn proof() -> u64 { jwtbind.api.proof() }\n".into(),
            },
        )]),
        foreign: BTreeMap::new(),
    };
    let (root, encoded) = content.inventory().unwrap().encode().unwrap();
    let archive = PackageArchive::encode(
        root,
        &BTreeMap::from([(
            root,
            Library {
                content,
                encoded: encoded.into(),
            },
        )]),
        None,
    )
    .unwrap();
    law.write("core/programs/mcp.hpkg", archive);
    law.write(
        "core/programs/hirsel.hcfg",
        r#"pkg_v1.Workspace(members: ["app", "jwtbind"])"#,
    );
    law.write(
        "core/programs/jwtbind/hirsel.hcfg",
        r#"pkg_v1.Package(name: "jwtbind", version: "1.0.0", charge: ChargeV1,
            sources: [("api.hirsel", "api")], dependencies: [])"#,
    );
    law.write(
        "core/programs/jwtbind/api.hirsel",
        "pub fn proof() -> u64 { 271u64 }\n",
    );
    law.manifest(
        "core/programs/app",
        "fixture.test/app",
        "1.0.0",
        &format!(
            r#"sources: [("main.hirsel", "main")], dependencies: [
                ("jwtbind", Path(package: "jwtbind", major: 1, path: "../jwtbind", authority: [])),
                ("mcp", Published(package: "fixture.test/mcp", major: 1, root: "{root}",
                    locator: Archive("../mcp.hpkg"), authority: [])),
            ], tests: Some(Tests(sources: [], root_limit: Some(67108864), grants: [], runs: [])),"#
        ),
    );
    law.write(
        "core/programs/app/main.hirsel",
        r#"
pub fn main() -> Result[(), ()] {
    if jwtbind.api.proof() == 271u64 && mcp.proof() == 271u64 { Ok(()) } else { Error(()) }
}

@test
fn same_member() -> Result[(), ()] { main() }
"#,
    );
    let app = "core/programs/app";
    PackageLaw::refuse(
        law.run(&["check", app]),
        "jwtbind@1 is bound both to the toolchain, by fixture.test/mcp@1 1.0.0, and to the member jwtbind 1.0.0; only a library root (--libraries ROOT) whose programs/ holds jwtbind supplies a toolchain package from source",
    );
    std::os::unix::fs::symlink(law.libraries.join("core"), law.path("core/core")).unwrap();
    PackageLaw::pass(law.run(&["lock", "core/programs", "--libraries", "core"]));
    PackageLaw::pass(law.run(&["fetch", app, "--libraries", "core", "--frozen"]));
    PackageLaw::pass(law.run(&[
        "vendor",
        "core/programs",
        "--libraries",
        "core",
        "--output",
        "vendor",
    ]));
    PackageLaw::pass(law.with_store(
        &["check", app, "--libraries", "core", "--frozen"],
        "core/programs/vendor",
    ));
    let row = package_test_row(
        law.run(&[
            "test",
            app,
            "--libraries",
            "core",
            "--frozen",
            "--json",
            "--exact",
            "fixture.test/app@1/main/same_member",
        ]),
        0,
    );
    assert_eq!(row["source"], "executed");
    assert_eq!(row["passed"], true);
    PackageLaw::pass(law.run(&[
        "pack",
        app,
        "--libraries",
        "core",
        "--frozen",
        "--output",
        "app.hpkg",
    ]));
}

#[test]
fn package_run_uses_explicit_checkout_std_source() {
    let mut law = PackageLaw::new();
    law.write(
        "core/std/source_probe.hirsel",
        r#"
pub type Token { amount: u64 }
pub fn token() -> Token { Token(amount: 271) }
"#,
    );
    std::os::unix::fs::symlink(law.libraries.join("core"), law.path("core/core")).unwrap();
    for source in PackageProduct::bundled_std_manifest(&law.libraries.join("std")).sources {
        let relative = source.file.strip_prefix(law.libraries.join("std")).unwrap();
        let target = law.path("core/std").join(relative);
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(source.file, target).unwrap();
    }
    let std_inventory = std::fs::read_to_string(law.libraries.join("std/hirsel.hcfg")).unwrap();
    law.write(
        "core/std/hirsel.hcfg",
        std_inventory.replacen(
            "sources: [",
            "sources: [\n        (\"source_probe.hirsel\", \"source_probe\"),",
            1,
        ),
    );
    law.libraries = law.path("core");
    law.app(
        "app",
        "dependencies: [(\"std\", Toolchain(package: \"std\", major: 1, authority: []))],",
    );
    law.write(
        "app/main.hirsel",
        r#"
pub fn main() -> Result[(), ()] {
    let answer: std.source_probe.Token = std.source_probe.token()
    if answer.amount == 271 { Ok(()) } else { Error(()) }
}
"#,
    );
    PackageLaw::pass(law.run(&["run", "app", "--source-core", "--source-std"]));
}

#[test]
fn package_run_imports_generic_core_instances_from_checkout_libraries() {
    let mut law = PackageLaw::new();
    law.write(
        "core/core/source_probe.hirsel",
        "pub fn value() -> u64 { 271u64 }\n",
    );
    for entry in std::fs::read_dir(law.libraries.join("core")).unwrap() {
        let entry = entry.unwrap();
        if entry.path().extension().is_some_and(|ext| ext == "hirsel") {
            std::os::unix::fs::symlink(entry.path(), law.path("core/core").join(entry.file_name()))
                .unwrap();
        }
    }
    std::os::unix::fs::symlink(law.libraries.join("std"), law.path("core/std")).unwrap();
    law.libraries = law.path("core");
    law.app(
        "app",
        "dependencies: [(\"std\", Toolchain(package: \"std\", major: 1, authority: []))],",
    );
    law.write(
        "app/main.hirsel",
        r#"
pub fn main() -> Result[(), ()] {
    let mut values: Map[(u64, u64), u64] = map.new()
    map.insert(mut values, (2u64, 3u64), source_probe.value())
    let value = option.unwrap(map.get(values, (2u64, 3u64)))
    if value == 271u64 { Ok(()) } else { Error(()) }
}
"#,
    );
    PackageLaw::pass(law.run(&["run", "app"]));
}

#[test]
fn build_names_unmatched_grant_and_entry() {
    let law = PackageLaw::new();
    law.app("app", "");
    PackageLaw::pass(law.run(&["lock", "app"]));
    for mode in [
        &["run", "app", "--backend", "cranelift"][..],
        &[
            "build",
            "app",
            "--release",
            "--set",
            "build.root_limit=67108864",
        ][..],
    ] {
        for (option, value, grant) in [
            ("--grant", "Stderr", "--grant Stderr"),
            ("--grant", "Env=FOO", "--grant Env"),
            ("--grant", "Net=Connect 127.0.0.1/32 0-65535", "--grant Net"),
            (
                "--grant",
                "Secret:unused=env:HIRSEL_UNUSED_SECRET mac",
                "--grant Secret:unused",
            ),
            ("--dir", ".", "--dir \".\""),
        ] {
            let mut args = mode.to_vec();
            args.extend([option, value]);
            let (status, stdout, stderr) = law.run(&args);
            assert_eq!(status, Some(2), "{stdout}\n{stderr}");
            assert_eq!(
                stderr,
                format!("entry: {grant} has no matching parameter of local/app@1/main/main\n")
            );
            assert!(stdout.is_empty(), "{stdout}");
        }
    }
}

#[test]
fn run_materializes_only_in_the_cache_by_default() {
    let law = PackageLaw::new();
    law.app("app", "");
    let listing = |directory| {
        let mut entries = std::fs::read_dir(law.path(directory))
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect::<Vec<_>>();
        entries.sort();
        entries
    };
    PackageLaw::pass(law.run(&["lock", "app"]));
    for _ in 0..2 {
        PackageLaw::pass(law.run(&["run", "app"]));
        let names = |entries: &[&str]| {
            entries
                .iter()
                .map(std::ffi::OsString::from)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            listing("."),
            names(&["app", "cache", "fixtures", "packages"])
        );
        assert_eq!(
            listing("app"),
            names(&["hirsel.hcfg", "hirsel.lock", "main.hirsel"])
        );
    }
    PackageLaw::pass(law.run(&["run", "app", "-o", "custom-program"]));
    assert!(law.path("custom-program").is_file());
}

#[test]
fn package_archive_outside_root_explains_workspace() {
    let law = PackageLaw::new();
    law.app("app", &format!(
        "dependencies: [(\"json\", Published(package: \"fixture.test/json\", major: 1, root: \"{PACKAGE_X}\", locator: Archive(\"../vendor/jx.hpkg\"), authority: []))],"
    ));
    PackageLaw::refuse(
        law.run(&["lock", "app"]),
        concat!(
            "app/hirsel.hcfg: dependencies.json: archive \"../vendor/jx.hpkg\" is not inside the workspace root. ",
            "To share an archive across packages, add a parent hirsel.hcfg with a pkg_v1.Workspace and members ",
            "listing the package directories, then use a relative path within that workspace",
        ),
    );
}

include!("test_run_foreign_recipe_native.rs");

#[test]
fn inspect_reads_a_package_archive_and_a_named_dependency() {
    let law = PackageLaw::new();
    law.library("jx", "fixture.test/json", "1.0.0", PACKAGE_X_SOURCE, "");
    law.fixture("jx", "vendored.hpkg");
    law.app(".", &format!(
        "dependencies: [(\"json\", Published(package: \"fixture.test/json\", major: 1, root: \"{PACKAGE_X}\", locator: Archive(\"vendored.hpkg\"), authority: []))],"
    ));
    let expected = "fixture.test/json@1/json/version\tpub fn version() -> u64\n";
    assert_eq!(
        PackageLaw::pass(law.run(&["inspect", "vendored.hpkg", "--interface"])),
        expected
    );
    assert_eq!(PackageLaw::pass(law.run(&["inspect", "json"])), expected);
}

#[test]
fn package_foreign_roots_and_decoder_domain() {
    let law = PackageLaw::new();
    law.manifest("demo", "fixture.test/demo", "1.0.0", r#"sources: [("api.hirsel", "api"), ("aa.hirsel", "aa"), ("b.hirsel", "b")], dependencies: [], foreign: Some([
    ("aa", Native(
        symbols: "ha_",
        archives: [
            ArchiveFile(
                target: "x86_64-unknown-linux-gnu",
                file: "native/aa-x86.a",
                sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            ),
            ArchiveFile(
                target: "aarch64-unknown-linux-gnu",
                file: "native/aa-arm.a",
                sha256: "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
            ),
        ],
    )),
    ("b", Native(
        symbols: "hb_",
        archives: [
            ArchiveFile(
                target: "x86_64-unknown-linux-gnu",
                file: "native/b.a",
                sha256: "3e23e8160039594a33894f6564e1b1348bbd7a0088d42c4acb73eeaed59c009d",
            ),
        ],
    )),
]),"#);
    law.write(
        "demo/api.hirsel",
        "pub opaque type A {}\npub opaque type B {}\n",
    );
    law.write("demo/aa.hirsel", "pub fn ping(f: Foreign[api.A]) -> u64\n");
    law.write("demo/b.hirsel", "pub fn pong(f: Foreign[api.B]) -> u64\n");
    law.write("demo/native/aa-x86.a", b"abc");
    law.write("demo/native/aa-arm.a", b"");
    law.write("demo/native/b.a", b"b");
    assert_eq!(
        law.fixture("demo", "demo.hpkg"),
        format!("fixture.test/demo@1 1.0.0 {PACKAGE_D}\n")
    );
    let content = law.encoded(PACKAGE_D);
    assert_eq!(content.len(), 448);
    // Section 12's item 7 frames, located by their literal wire bytes.
    let position = |pattern: &[u8]| {
        content
            .windows(pattern.len())
            .position(|bytes| bytes == pattern)
            .unwrap()
    };
    let aa = position(b"\x01\x02aa\x03ha_\x00\x00\x02");
    let b = position(b"\x01\x01b\x03hb_\x00\x00\x01");
    let arm = position(b"\x19aarch64-unknown-linux-gnu\x0fnative/aa-arm.a");
    let x86 = position(b"\x18x86_64-unknown-linux-gnu\x0fnative/aa-x86.a");
    let swapped = [&content[..aa], &content[b..], &content[aa..b]].concat();
    assert_eq!(
        hirsel_pkg::package_content::Root::of(&swapped).to_string(),
        "sha256:3a54a62c298a5688360df4df2c1ec9312fc3eb09cefeae615a3ff28b690686bf"
    );
    let rows_swapped = [
        &content[..arm],
        &content[x86..b],
        &content[arm..x86],
        &content[b..],
    ]
    .concat();
    let mut pin_mismatch = content;
    *pin_mismatch.last_mut().unwrap() = b'c';
    law.app("app", &format!("dependencies: [(\"demo\", Published(package: \"fixture.test/demo\", major: 1, root: \"{PACKAGE_D}\", locator: Archive(\"demo.hpkg\"), authority: []))],"));
    for (encoded, refusal) in [
        (swapped, "foreign modules out of order at aa"),
        (
            rows_swapped,
            "archive rows out of order at aarch64-unknown-linux-gnu",
        ),
        (
            pin_mismatch,
            "archive \"native/b.a\" of b for x86_64-unknown-linux-gnu does not match its pin",
        ),
    ] {
        law.write("app/demo.hpkg", package_bundle(&[&encoded]));
        PackageLaw::refuse(
            law.run(&["check", "app"]),
            &format!("fixture.test/demo@1: archive:demo.hpkg is not a package archive: {refusal}"),
        );
        law.empty_store();
    }
    law.fixture_json();
    let content = law.encoded(PACKAGE_X);
    let pin = |root: &str| {
        (7..71)
            .step_by(2)
            .map(|i| u8::from_str_radix(&root[i..i + 2], 16).unwrap())
            .collect::<Vec<_>>()
    };
    let x = pin(PACKAGE_X);
    let y = pin(PACKAGE_Y);
    let util = b"\x11fixture.test/util\x01\x01".as_slice();
    let twice = [
        b"\x02\x02u1",
        util,
        x.as_slice(),
        b"\x02u2",
        util,
        y.as_slice(),
    ]
    .concat();
    let std_pin = [b"\x01\x03std\x03std\x01\x01".as_slice(), x.as_slice()].concat();
    law.app("app", &format!("dependencies: [(\"json\", Published(package: \"fixture.test/json\", major: 1, root: \"{PACKAGE_X}\", locator: Archive(\"jx.hpkg\"), authority: []))],"));
    let charge = b"\x09charge-v1";
    let start = content
        .windows(charge.len())
        .position(|window| window == charge)
        .unwrap()
        + charge.len();
    assert_eq!(content[start], 0, "jx's no-bindings byte");
    for (bindings, refusal) in [
        (twice, "bindings of fixture.test/util@1 differ"),
        (std_pin, "bad binding std = std@1"),
    ] {
        let bytes = [&content[..start], &bindings, &content[start + 1..]].concat();
        law.write("app/jx.hpkg", package_bundle(&[&bytes]));
        PackageLaw::refuse(
            law.run(&["check", "app"]),
            &format!("fixture.test/json@1: archive:jx.hpkg is not a package archive: {refusal}"),
        );
        law.empty_store();
    }
}

#[test]
fn package_l1_diamond_and_major_identity() {
    let law = PackageLaw::new();
    law.fixture_json();
    law.write(
        "work/hirsel.hcfg",
        "pkg_v1.Workspace(members: [\"app\", \"a\", \"b\"])\n",
    );
    let app_edges = "dependencies: [(\"a\", Path(package: \"local/a\", major: 1, path: \"../a\", authority: [])), (\"b\", Path(package: \"local/b\", major: 1, path: \"../b\", authority: []))],";
    law.app("work/app", app_edges);
    for (name, root, archive) in [("a", PACKAGE_X, "jx"), ("b", PACKAGE_Y, "jy")] {
        law.library(&format!("work/{name}"), &format!("local/{name}"), "1.0.0", "pub fn one() -> u64 { 1u64 }\n",
            &format!("dependencies: [(\"json\", Published(package: \"fixture.test/json\", major: 1, root: \"{root}\", locator: Archive(\"../vendor/{archive}.hpkg\"), authority: []))],"));
        law.write(
            &format!("work/vendor/{archive}.hpkg"),
            std::fs::read(law.path(&format!("vendor/{archive}.hpkg"))).unwrap(),
        );
    }
    PackageLaw::refuse(
        law.run(&["check", "work/app"]),
        &format!(
            "fixture.test/json@1 is bound to more than one root:\n  local/app@1 -> local/a@1 -> fixture.test/json@1 = {PACKAGE_X} exact\n  local/app@1 -> local/b@1 -> fixture.test/json@1 = {PACKAGE_Y} exact\nno single root satisfies every edge; the exact edges of local/a@1, local/b@1 must name one root"
        ),
    );
    assert!(!law.path("work/hirsel.lock").exists());

    law.library("work/b", "local/b", "1.0.0", "pub fn one() -> u64 { 1u64 }\n",
        &format!("dependencies: [(\"json\", Published(package: \"fixture.test/json\", major: 1, root: \"{PACKAGE_X}\", locator: Archive(\"../vendor/jx.hpkg\"), authority: []))],"));
    PackageLaw::pass(law.run(&["check", "work/app"]));
    let lock = std::fs::read_to_string(law.path("work/hirsel.lock")).unwrap();
    assert_eq!(
        lock.matches("(\"fixture.test/json@1\", LockRow(").count(),
        1
    );
    assert!(lock.contains(&format!("root: \"{PACKAGE_X}\"")));

    law.library("j2", "fixture.test/json", "2.0.0", PACKAGE_Y_SOURCE, "");
    let fixture = law.fixture("j2", "work/vendor/j2.hpkg");
    let (_, pin) = fixture.trim().rsplit_once(' ').unwrap();
    law.library("work/b", "local/b", "1.0.0", "pub fn one() -> u64 { 1u64 }\n",
        &format!("dependencies: [(\"json\", Published(package: \"fixture.test/json\", major: 2, root: \"{pin}\", locator: Archive(\"../vendor/j2.hpkg\"), authority: []))],"));
    PackageLaw::pass(law.run(&["check", "work/app"]));
    let lock = std::fs::read_to_string(law.path("work/hirsel.lock")).unwrap();
    assert_eq!(
        lock.matches("(\"fixture.test/json@1\", LockRow(").count(),
        1
    );
    assert_eq!(
        lock.matches("(\"fixture.test/json@2\", LockRow(").count(),
        1
    );
}

#[test]
fn package_l11_store_hits_validate_every_incoming_edge() {
    let law = PackageLaw::new();
    law.library("jx", "fixture.test/json", "1.0.0", PACKAGE_X_SOURCE, "");
    PackageLaw::pass(law.run(&["pack", "jx", "--output", "jx.hpkg"]));
    let yaml = format!(
        "(\"yaml\", Published(package: \"fixture.test/yaml\", major: 1, root: \"{PACKAGE_X}\", locator: Store, authority: []))"
    );
    let expected = format!("fixture.test/yaml@1: {PACKAGE_X} is fixture.test/json@1");
    law.app("app", &format!("dependencies: [{yaml}],"));
    PackageLaw::refuse(law.run(&["lock", "app"]), &expected);
    law.app("app", &format!("dependencies: [(\"json\", Published(package: \"fixture.test/json\", major: 1, root: \"{PACKAGE_X}\", locator: Archive(\"vendor/jx.hpkg\"), authority: [])), {yaml}],"));
    PackageLaw::refuse(law.run(&["lock", "app"]), &expected);
    assert!(!law.path("app/hirsel.lock").exists());
}

#[test]
fn check_reports_definition_count_on_a_request_hit() {
    let law = PackageLaw::new();
    law.app("app", "");
    law.write(
        "app/main.hirsel",
        format!("type Pair {{ a: u64, b: u64 }}\n{PACKAGE_MAIN}"),
    );
    let core = law.path("core-product");
    for _ in 0..2 {
        let stdout =
            PackageLaw::pass(law.run(&["check", "app", "--core-product", core.to_str().unwrap()]));
        assert_eq!(stdout, "accepted: 1 files, 2 checked definitions\n");
    }
}

/// Bug: `hirsel fix` reports a fix it did not write, or its last check
/// describes the files from before the write. Oracle: the hand-written fixed
/// source, and the exit of the command's own last check.
#[test]
fn fix_writes_safe_fixes_and_ends_on_a_check_of_the_written_files() {
    let law = PackageLaw::new();
    law.app("app", "");
    let source =
        |hold: &str| format!("fn reserve(bytes n: u64, bytes m: u64) {{}}\n{hold}\n{PACKAGE_MAIN}");
    let file = law.path("app/main.hirsel");
    let text = || std::fs::read_to_string(&file).unwrap();

    // Two insertions on one line: the second is computed against bytes the
    // first one moves.
    law.write("app/main.hirsel", source("fn hold() { reserve(64, 32) }"));
    PackageLaw::pass(law.run(&["fix", "app", "--json"]));
    assert_eq!(text(), source("fn hold() { reserve(bytes 64, bytes 32) }"));

    // A fix the author needs to review stays unwritten without its flag.
    let method = source("fn length(xs: List[u64]) -> u64 { xs.len() }");
    law.write("app/main.hirsel", &method);
    let (status, stdout, stderr) = law.run(&["fix", "app"]);
    assert_eq!(status, Some(1), "{stdout}\n{stderr}");
    assert_eq!(text(), method);
    PackageLaw::pass(law.run(&["fix", "app", "--maybe"]));
    assert_eq!(
        text(),
        source("fn length(xs: List[u64]) -> u64 { list.len(xs) }")
    );
}

#[test]
fn package_l13_explicit_image_uses_only_the_closure() {
    let law = PackageLaw::new();
    law.manifest("core_only", "local/core_only", "1.0.0", "sources: [(\"main.hirsel\", \"main\")], dependencies: [(\"std\", Toolchain(package: \"std\", major: 1, authority: []))],");
    law.write("core_only/main.hirsel", PACKAGE_MAIN);
    let mut request =
        CheckRequest::program(&law.path("core_only"), &law.libraries, &law.path("image")).unwrap();
    request.entry = None;
    let (_, image) = Driver::new(hirsel_compiler_id::IDENTITY)
        .produce_image(request, &mut Meter::new(false))
        .unwrap();
    assert!(image.is_some());

    law.manifest(
        "core_only",
        "local/core_only",
        "1.0.0",
        "sources: [(\"main.hirsel\", \"main\")], dependencies: [],",
    );
    law.write("core_only/main.hirsel", "pub fn main() -> u64 { std.x }\n");
    let (status, stdout, stderr) = law.run(&["check", "core_only", "--json"]);
    assert_eq!(status, Some(1), "{stdout}\n{stderr}");
    let checked = serde_json::from_str::<serde_json::Value>(&stdout).unwrap();
    assert!(
        checked["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| {
                row["message"]
                    .as_str()
                    .is_some_and(|text| text.contains("std"))
            })
    );
    // `build --json` emits the same top-level v2 diagnostics as `check --json`
    // (tagged `build_refused`), plus any entry-instantiation refusal.
    let (status, stdout, stderr) = law.run(&["build", "core_only", "--json"]);
    assert_eq!(status, Some(1), "{stdout}\n{stderr}");
    let built = serde_json::from_str::<serde_json::Value>(&stdout).unwrap();
    let built_rows = built["diagnostics"].as_array().unwrap();
    for expected in checked["diagnostics"].as_array().unwrap() {
        assert!(
            built_rows.iter().any(|row| {
                row["code"] == "build_refused"
                    && row["rule"] == expected["rule"]
                    && row["message"] == expected["message"]
                    && row["primary"] == expected["primary"]
            }),
            "missing check diagnostic {expected} in build diagnostics {built_rows:?}"
        );
    }
    PackageLaw::refuse(
        law.run(&["check", "core_only", "--image", "image"]),
        "--image image does not hold exactly this request's packages",
    );

    let prefix = law.path("installed");
    let std = crate::PackageProduct::bundled_std(
        hirsel_compiler_id::IDENTITY,
        &prefix.join("images"),
        &mut Meter::new(false),
    )
    .unwrap();
    crate::installation::register(&prefix, "std", &std.image, [], None).unwrap();
    let binary = prefix.join("bin/hirsel");
    std::fs::create_dir_all(binary.parent().unwrap()).unwrap();
    let harness = hirsel_native_fixtures::process::harness();
    if std::fs::hard_link(&harness, &binary).is_err() {
        std::fs::copy(&harness, &binary).unwrap();
    }
    let args = vec![
        "check".into(),
        "core_only".into(),
        "--json".into(),
        "--package-store".into(),
        law.path("packages").to_str().unwrap().into(),
        "--store".into(),
        law.path("compiler-store").to_str().unwrap().into(),
    ];
    let mut command =
        hirsel_native_fixtures::process::request_command_at(&binary, &args, law.dir.path());
    command.env("XDG_CACHE_HOME", law.path("cache"));
    let (status, stdout, stderr) = PackageLaw::output(command);
    assert_eq!(status, Some(1), "{stdout}\n{stderr}");
    let installed: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(installed["diagnostics"], checked["diagnostics"]);
}

const STALE_LOCK_HINT: &str = "  Review the changes, then run `hirsel lock .` from the workspace root with this toolchain to refresh hirsel.lock.";

fn package_lock_fixture(root: &str, archive: &str) -> String {
    let version = if archive == "jy" { "1.0.1" } else { "1.0.0" };
    format!(
        "// hirsel.lock: written by hirsel; do not edit.\npkg_v1.Lock(\n    packages: [\n        (\"fixture.test/json@1\", LockRow(\n            kind: Published(\n                version: \"{version}\",\n                root: \"{root}\",\n                source: Archive(\"vendor/{archive}.hpkg\"),\n            ),\n            edges: [],\n        )),\n        (\"local/app@1\", LockRow(\n            kind: Member(\n                version: \"1.0.0\",\n                dir: \".\",\n            ),\n            edges: [\"fixture.test/json@1\", \"std@1\"],\n        )),\n        (\"std@1\", LockRow(\n            kind: Toolchain,\n            edges: [],\n        )),\n    ],\n)\n"
    )
}

#[test]
fn package_l2_stale_locks_are_diffs_of_canonical_rows() {
    let law = PackageLaw::new();
    law.fixture_json();
    for archive in ["jx", "jy"] {
        let path = format!("vendor/{archive}.hpkg");
        law.write(
            &format!("app/{path}"),
            std::fs::read(law.path(&path)).unwrap(),
        );
    }
    let bind = |root: &str, archive: &str| {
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
    ("std", Toolchain(package: "std", major: 1, authority: [])),
],"#
            ),
        );
    };
    let path = law.path("app/hirsel.lock");
    bind(PACKAGE_X, "jx");
    PackageLaw::pass(law.run(&["lock", "app"]));
    let original = package_lock_fixture(PACKAGE_X, "jx");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
    bind(PACKAGE_Y, "jy");
    let diff = format!(
        "  fixture.test/json@1: version 1.0.0 -> 1.0.1\n  fixture.test/json@1: root {PACKAGE_X} -> {PACKAGE_Y}\n  fixture.test/json@1: source archive:vendor/jx.hpkg -> archive:vendor/jy.hpkg"
    );
    PackageLaw::refuse(
        law.run(&["check", "app", "--locked"]),
        &format!("hirsel.lock is stale under --locked:\n{diff}\n{STALE_LOCK_HINT}"),
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
    let ordinary = law.run(&["check", "app"]);
    assert_eq!(
        ordinary.2,
        format!("hirsel: updated hirsel.lock:\n{diff}\n")
    );
    PackageLaw::pass(ordinary);
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        package_lock_fixture(PACKAGE_Y, "jy")
    );

    law.write(
        "work/hirsel.hcfg",
        "pkg_v1.Workspace(members: [\"app\", \"util\"])\n",
    );
    law.app("work/app", "dependencies: [(\"util\", Path(package: \"local/util\", major: 1, path: \"../util\", authority: []))],");
    for archive in ["jx", "jy"] {
        let path = format!("vendor/{archive}.hpkg");
        law.write(
            &format!("work/{path}"),
            std::fs::read(law.path(&path)).unwrap(),
        );
    }
    let util = |pin: &str, archive: &str| {
        law.library("work/util", "local/util", "1.0.0", "pub fn one() -> u64 { 1u64 }\n",
            &format!("dependencies: [(\"json\", Published(package: \"fixture.test/json\", major: 1, root: \"{pin}\", locator: Archive(\"../vendor/stale/../{archive}.hpkg\"), authority: []))],"));
    };
    util(PACKAGE_X, "jx");
    PackageLaw::pass(law.run(&["lock", "work"]));
    util(PACKAGE_Y, "jy");
    PackageLaw::refuse(
        law.run(&["check", "work/app", "--locked"]),
        &format!("hirsel.lock is stale under --locked:\n{diff}\n{STALE_LOCK_HINT}"),
    );
}

#[test]
fn package_l3_frozen_does_not_open_an_archive() {
    let law = PackageLaw::new();
    law.fixture_json();
    let url = "https://hirsel.invalid/jx.hpkg";
    law.app("app", &format!("dependencies: [(\"json\", Published(package: \"fixture.test/json\", major: 1, root: \"{PACKAGE_X}\", locator: Url(\"{url}\"), authority: [])), (\"std\", Toolchain(package: \"std\", major: 1, authority: []))],"));
    PackageLaw::pass(law.with_store(&["lock", "app"], "fixtures"));
    let refusal = |status: &str, source: &str| {
        format!(
            "fixture.test/json@1 {PACKAGE_X} {status} the package store, and --offline does not fetch (source {source})"
        )
    };
    PackageLaw::refuse(
        law.run(&["check", "app", "--frozen"]),
        &refusal("is not in", &format!("url:{url}")),
    );
    law.empty_store();
    let mut damaged = law.encoded(PACKAGE_X);
    damaged[0] ^= 1;
    let store_path = package_entry("packages", PACKAGE_X);
    law.write(&store_path, damaged);
    PackageLaw::refuse(
        law.run(&["check", "app", "--frozen"]),
        &refusal("is damaged in", &format!("url:{url}")),
    );
    std::fs::remove_file(law.path(&store_path)).unwrap();
    std::fs::remove_dir(law.path(&store_path).parent().unwrap()).unwrap();
    law.app(
        "app",
        &format!(
            r#"dependencies: [
    ("json", Published(
        package: "fixture.test/json",
        major: 1,
        root: "{PACKAGE_X}",
        locator: Archive("vendor/jx.hpkg"),
        authority: [],
    )),
    ("std", Toolchain(package: "std", major: 1, authority: [])),
],"#
        ),
    );
    let archive = "app/vendor/jx.hpkg";
    law.write(archive, std::fs::read(law.path("vendor/jx.hpkg")).unwrap());
    PackageLaw::pass(law.with_store(&["lock", "app"], "fixtures"));
    PackageLaw::pass(law.with_store(&["check", "app", "--locked"], "third-store"));
    assert_eq!(
        std::fs::read(law.path(&package_entry("third-store", PACKAGE_X))).unwrap(),
        law.encoded(PACKAGE_X)
    );
    let fifo = law.path(archive);
    std::fs::remove_file(&fifo).unwrap();
    let path = std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes()).unwrap();
    // SAFETY: the path is a live C string naming a vacant leaf in our tempdir.
    assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
    let (started, ready) = std::sync::mpsc::channel();
    let (opened, finished) = std::sync::mpsc::channel();
    let writer_path = fifo.clone();
    let writer = std::thread::spawn(move || {
        started.send(()).unwrap();
        let _file = std::fs::OpenOptions::new()
            .write(true)
            .open(writer_path)
            .unwrap();
        opened.send(()).unwrap();
    });
    ready.recv().unwrap();
    let result = law.run(&["check", "app", "--frozen"]);
    let touched = finished.try_recv().is_ok();
    if !touched {
        use std::os::unix::fs::OpenOptionsExt;
        let _reader = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(fifo)
            .unwrap();
        finished.recv().unwrap();
    }
    writer.join().unwrap();
    PackageLaw::refuse(result, &refusal("is not in", "archive:vendor/jx.hpkg"));
    assert!(!touched);
    law.empty_store();
}

#[test]
fn package_l10_coalesced_member_keeps_the_published_obligation() {
    let law = PackageLaw::new();
    law.fixture_json();
    law.write(
        "work/hirsel.hcfg",
        "pkg_v1.Workspace(members: [\"app\", \"json\"])\n",
    );
    for archive in ["jx", "jy"] {
        let path = format!("vendor/{archive}.hpkg");
        law.write(
            &format!("work/{path}"),
            std::fs::read(law.path(&path)).unwrap(),
        );
    }
    let bind = |root: &str, archive: &str, source: &str| {
        let version = if archive == "jy" { "1.0.1" } else { "1.0.0" };
        law.library("work/json", "fixture.test/json", version, source, "");
        law.app("work/app", &format!("dependencies: [(\"json\", Published(package: \"fixture.test/json\", major: 1, root: \"{root}\", locator: Archive(\"../vendor/{archive}.hpkg\"), authority: []))],"));
    };
    bind(PACKAGE_X, "jx", PACKAGE_X_SOURCE);
    PackageLaw::pass(law.run(&["lock", "work"]));
    let lock = law.path("work/hirsel.lock");
    let original = format!(
        "// hirsel.lock: written by hirsel; do not edit.\npkg_v1.Lock(\n    packages: [\n        (\"fixture.test/json@1\", LockRow(\n            kind: Member(\n                version: \"1.0.0\",\n                dir: \"json\",\n                exact_root: Some(\"{PACKAGE_X}\"),\n            ),\n            edges: [],\n        )),\n        (\"local/app@1\", LockRow(\n            kind: Member(\n                version: \"1.0.0\",\n                dir: \"app\",\n            ),\n            edges: [\"fixture.test/json@1\"],\n        )),\n    ],\n)\n"
    );
    assert_eq!(std::fs::read_to_string(&lock).unwrap(), original);

    bind(PACKAGE_Y, "jy", PACKAGE_Y_SOURCE);
    PackageLaw::refuse(
        law.run(&["check", "work/app", "--locked"]),
        &format!(
            "hirsel.lock is stale under --locked:\n  fixture.test/json@1: version 1.0.0 -> 1.0.1\n  fixture.test/json@1: root {PACKAGE_X} -> {PACKAGE_Y}\n{STALE_LOCK_HINT}"
        ),
    );
    assert_eq!(std::fs::read_to_string(&lock).unwrap(), original);
    law.library(
        "work/json",
        "fixture.test/json",
        "1.0.0",
        PACKAGE_X_SOURCE,
        "",
    );
    law.app("work/app", "dependencies: [(\"json\", Path(package: \"fixture.test/json\", major: 1, path: \"../json\", authority: []))],");
    PackageLaw::refuse(
        law.run(&["check", "work/app", "--locked"]),
        &format!(
            "hirsel.lock is stale under --locked:\n  fixture.test/json@1: root {PACKAGE_X} -> none\n{STALE_LOCK_HINT}"
        ),
    );
    assert_eq!(std::fs::read_to_string(&lock).unwrap(), original);
}

#[test]
fn package_member_tests_keep_capabilities() {
    let law = PackageLaw::new();
    law.write(
        "work/hirsel.hcfg",
        "pkg_v1.Workspace(members: [\"app\", \"lib\"])\n",
    );
    law.library(
        "work/lib",
        "local/lib",
        "1.0.0",
        "@test\nfn dependency_only() -> Result[(), ()] { Error(()) }\n",
        "",
    );
    law.app("work/app", "dependencies: [(\"lib\", Path(package: \"local/lib\", major: 1, path: \"../lib\", authority: []))], tests: Some(Tests(sources: [(\"local.hirsel\", \"local\")], root_limit: Some(67108864), grants: [Stdout], runs: [])),");
    law.write("work/app/local.hirsel", "@test\nfn capacity(out: Stdout) -> Result[(), WriteError] waits { stdout.write(out, \"own test\") }\n");
    for _ in 0..2 {
        let stdout = PackageLaw::pass(law.run(&["test", "work/app", "--json"]));
        let results = serde_json::from_str::<serde_json::Value>(&stdout).unwrap()["result"].take();
        let tests = results["tests"].as_array().unwrap();
        assert_eq!(tests.len(), 1);
        assert_eq!(tests[0]["definition"], "local/app@1/local/capacity");
        assert_eq!(tests[0]["source"], "executed");
        assert_eq!(tests[0]["passed"], true);
    }
}

#[test]
fn package_foreign_sources_are_marked_in_both_origins() {
    let law = PackageLaw::new();
    law.manifest("native", "fixture.test/shim", "1.0.0", r#"sources: [("api.hirsel", "api"), ("c.hirsel", "c")], dependencies: [], foreign: Some([("c", Native(symbols: "hh_", archives: []))]),"#);
    law.write("native/api.hirsel", "pub opaque type Api {}\n");
    law.write(
        "native/c.hirsel",
        "pub fn probe(f: Foreign[api.Api]) -> u64\n",
    );
    let packed = law.fixture("native", "shim.hpkg");
    let (_, root) = packed.trim().rsplit_once(' ').unwrap();
    law.app("app", &format!("dependencies: [(\"shim\", Published(package: \"fixture.test/shim\", major: 1, root: \"{root}\", locator: Archive(\"shim.hpkg\"), authority: []))],"));
    law.write(
        "app/shim.hpkg",
        std::fs::read(law.path("shim.hpkg")).unwrap(),
    );

    let member = hirsel_pkg::package_resolve::open_directory(
        &law.path("native"),
        None,
        crate::installation::installed_packages,
    )
    .unwrap();
    let workspace = hirsel_pkg::package_workspace::Workspace::discover(&law.path("app"))
        .unwrap()
        .unwrap();
    let selected = workspace.selected().unwrap().clone();
    let library = hirsel_pkg::package_resolve::Resolution::resolve(
        workspace,
        hirsel_pkg::package_store::PackageStore::new(Some(law.path("packages"))).unwrap(),
        false,
    )
    .unwrap();
    let consumer = library
        .package_dir(&selected, false, crate::installation::installed_packages)
        .unwrap();
    for (package, expected_name) in [
        (&member.package, "c.hirsel"),
        (&consumer.dependencies[0], "fixture.test/shim@1/c.hirsel"),
    ] {
        let names: Vec<_> = package
            .sources
            .iter()
            .filter(|source| source.foreign.is_some())
            .map(|source| source.captured.as_ref().unwrap().name.as_deref().unwrap())
            .collect();
        assert_eq!(names, [expected_name]);
    }
}

#[test]
fn package_foreign_stamp_uses_captured_bytes_and_every_target() {
    let law = PackageLaw::new();
    let target = "x86_64-unknown-linux-gnu";
    let write = |symbols: &str, extra: &str| {
        law.manifest("math", "fixture.test/math", "1.0.0", &format!(r#"
sources: [("native.hirsel", "native")], dependencies: [],

foreign: Some([("native", Native(symbols: "{symbols}", archives: [
  ArchiveFile(target: "{target}", file: "native/x86.a", sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"),
  {extra}
]))]),
"#));
    };
    law.write(
        "math/native.hirsel",
        "pub fn ping(f: Foreign[Api]) -> u64\n",
    );
    law.write("math/native/x86.a", b"abc");
    write("hm_", "");
    let checked = || {
        hirsel_pkg::package_resolve::open_directory(
            &law.path("math"),
            None,
            crate::installation::installed_packages,
        )
        .unwrap()
        .package
        .namespace
        .unwrap()
    };
    let original = checked();

    write("hn_", "");
    assert_ne!(checked().foreign, original.foreign);
    law.write("math/native/arm.a", b"");
    write(
        "hm_",
        r#"ArchiveFile(target: "aarch64-unknown-linux-gnu", file: "native/arm.a", sha256: "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"),"#,
    );
    assert_ne!(checked().foreign, original.foreign);

    write("hm_", "");
    law.write("math/native/x86.a", b"abd");
    assert_ne!(checked().foreign, original.foreign);
    assert_eq!(
        original.foreign_inputs[&vec!["native".to_string()]]
            .archives()
            .unwrap()[target]
            .bytes
            .as_ref(),
        b"abc"
    );
}
