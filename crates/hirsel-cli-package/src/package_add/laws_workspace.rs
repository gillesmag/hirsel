// S8 laws for `hirsel add --workspace`, included into `package_add_laws` after laws.rs.
fn text(law: &PackageLaw, path: &str) -> String {
    fs::read_to_string(law.path(path)).unwrap()
}

fn invocation(args: &[&str]) -> hirsel_cli_args::Request<hirsel_cli_args::AddOption> {
    let hirsel_cli_args::Action::Invoke(hirsel_cli_args::Invocation::Add(invocation)) =
        hirsel_cli_args::parse(args.iter().map(|arg| (*arg).to_owned())).unwrap()
    else {
        panic!("expected an add invocation")
    };
    invocation
}

/// A workspace `work` with library members `apps/ui` and `apps/api`, each with
/// an empty `[dependencies]`, and `jx`/`jy` archives under `work/vendor`.
fn two_members(law: &PackageLaw) {
    law.fixture_json();
    law.write(
        "work/hirsel.hcfg",
        "pkg_v1.Workspace(members: [\"apps/ui\", \"apps/api\"])\n",
    );
    for name in ["ui", "api"] {
        law.library(
            &format!("work/apps/{name}"),
            &format!("local/{name}"),
            "1.0.0",
            "pub fn one() -> u64 { 1u64 }\n",
            "dependencies: [],",
        );
    }
    copy(law, "vendor/jx.hpkg", "work/vendor/pkg.hpkg");
    copy(law, "vendor/jy.hpkg", "work/vendor/jy.hpkg");
}

fn declared(root: &str, archive: &str) -> String {
    fmt_data(&format!(
        "pkg_v1.Workspace(members: [\"apps/ui\", \"apps/api\"], dependencies: Some([(\"json\", Published(package: \"fixture.test/json\", major: 1, root: \"{root}\", locator: Archive(\"{archive}\"), authority: []))]))\n"
    ))
}

/// L8.1, L8.2 and the shared-binding rules: two members end with one root
/// declaration, each source spelled relative to the manifest declaring it.
fn inherits(before: &str) -> String {
    fmt_data(&before.replace("dependencies: []", "dependencies: [(\"json\", Inherit)]"))
}

fn members_share_one_binding() {
    let law = PackageLaw::new();
    two_members(&law);
    let ui = text(&law, "work/apps/ui/hirsel.hcfg");
    let api = text(&law, "work/apps/api/hirsel.hcfg");

    let json = PackageLaw::pass(invoke(
        &law,
        "work/apps/ui",
        &["../../vendor/pkg.hpkg", "--workspace", "--json"],
    ));
    let json: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(json["result"]["change"], "added");
    assert_eq!(
        json["result"]["committed"],
        serde_json::json!(["hirsel.hcfg", "apps/ui/hirsel.hcfg", "hirsel.lock"])
    );
    assert_eq!(json["result"]["pending"], serde_json::json!([]));
    assert_eq!(
        text(&law, "work/hirsel.hcfg"),
        declared(PACKAGE_X, "vendor/pkg.hpkg")
    );
    assert_eq!(text(&law, "work/apps/ui/hirsel.hcfg"), inherits(&ui));

    let json = PackageLaw::pass(invoke(
        &law,
        "work/apps/api",
        &["../../vendor/pkg.hpkg", "--workspace", "--json"],
    ));
    let json: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(json["result"]["change"], "added");
    assert_eq!(
        json["result"]["committed"],
        serde_json::json!(["apps/api/hirsel.hcfg", "hirsel.lock"])
    );
    assert_eq!(
        text(&law, "work/hirsel.hcfg"),
        declared(PACKAGE_X, "vendor/pkg.hpkg")
    );
    assert_eq!(text(&law, "work/apps/api/hirsel.hcfg"), inherits(&api));
    PackageLaw::pass(law.run(&["lock", "work/apps/ui", "--locked"]));
    PackageLaw::pass(law.with_store(&["fetch", "work/apps/ui", "--locked"], "cold-store"));
    assert_eq!(
        fs::read(law.path(&package_entry("cold-store", PACKAGE_X))).unwrap(),
        law.encoded(PACKAGE_X)
    );

    // A plain add of the inherited source leaves the inheritance in place; a
    // plain add of other bytes would make the member drift, so it refuses.
    let json = PackageLaw::pass(invoke(
        &law,
        "work/apps/ui",
        &["../../vendor/pkg.hpkg", "--json"],
    ));
    assert!(json.contains("\"change\":\"unchanged\""), "{json}");
    assert_eq!(text(&law, "work/apps/ui/hirsel.hcfg"), inherits(&ui));
    let (status, _, stderr) = invoke(&law, "work/apps/ui", &["../../vendor/jy.hpkg"]);
    assert_eq!(status, Some(2), "{stderr}");
    assert!(
        stderr.contains("dependencies.json inherits the workspace binding"),
        "{stderr}"
    );
    assert_eq!(text(&law, "work/apps/ui/hirsel.hcfg"), inherits(&ui));

    // Refresh an inherited archive in the workspace declaration.
    copy(&law, "vendor/jy.hpkg", "work/vendor/pkg.hpkg");
    PackageLaw::pass(result(
        invocation_command(&law, "work/apps/ui", "update", &["json"])
            .output()
            .unwrap(),
    ));
    assert_eq!(
        text(&law, "work/hirsel.hcfg"),
        declared(PACKAGE_Y, "vendor/pkg.hpkg")
    );
    assert_eq!(text(&law, "work/apps/ui/hirsel.hcfg"), inherits(&ui));
    assert_eq!(text(&law, "work/apps/api/hirsel.hcfg"), inherits(&api));
    PackageLaw::pass(law.run(&["lock", "work/apps/api", "--locked"]));

    // The same local binding can become a shared declaration.
    let law = PackageLaw::new();
    two_members(&law);
    PackageLaw::pass(invoke(&law, "work/apps/ui", &["../../vendor/pkg.hpkg"]));
    PackageLaw::pass(invoke(
        &law,
        "work/apps/ui",
        &["../../vendor/pkg.hpkg", "--workspace"],
    ));
    assert_eq!(text(&law, "work/apps/ui/hirsel.hcfg"), inherits(&ui));
    PackageLaw::pass(law.run(&["lock", "work/apps/ui", "--locked"]));
}

/// L8.3: a virtual root only declares, and the placement refusals.
fn virtual_root_declares_only() {
    let law = PackageLaw::new();
    law.fixture_json();
    law.write("v/hirsel.hcfg", "pkg_v1.Workspace(members: [\"m\"])\n");
    law.library(
        "v/m",
        "local/m",
        "1.0.0",
        "pub fn one() -> u64 { 1u64 }\n",
        "",
    );
    copy(&law, "vendor/jx.hpkg", "v/vendor/pkg.hpkg");
    PackageLaw::pass(law.run(&["lock", "v/m"]));
    let lock = fs::read(law.path("v/hirsel.lock")).unwrap();
    let (status, _, stderr) = invoke(&law, "v", &["vendor/pkg.hpkg"]);
    assert_eq!(status, Some(2), "{stderr}");
    assert!(
        stderr
            .contains("no package manifest here; pass --workspace to declare it for the workspace"),
        "{stderr}"
    );
    PackageLaw::pass(invoke(&law, "v", &["vendor/pkg.hpkg", "--workspace"]));
    assert_eq!(
        fs::read_to_string(law.path("v/hirsel.hcfg")).unwrap(),
        fmt_data(&format!(
            "pkg_v1.Workspace(members: [\"m\"], dependencies: Some([(\"json\", Published(package: \"fixture.test/json\", major: 1, root: \"{PACKAGE_X}\", locator: Archive(\"vendor/pkg.hpkg\"), authority: []))]))\n"
        ))
    );
    assert_eq!(fs::read(law.path("v/hirsel.lock")).unwrap(), lock);

    law.app("app", "");
    copy(&law, "vendor/jx.hpkg", "app/jx.hpkg");
    let manifest = fs::read(law.path("app/hirsel.hcfg")).unwrap();
    let (status, _, stderr) = invoke(&law, "app", &["jx.hpkg", "--workspace"]);
    assert_eq!(status, Some(2), "{stderr}");
    assert!(
        stderr.contains("no workspace record; hirsel add does not create a workspace boundary"),
        "{stderr}"
    );
    assert_eq!(fs::read(law.path("app/hirsel.hcfg")).unwrap(), manifest);
}

/// L8.4: a sibling's local pin of other bytes refuses through the resolver.
fn conflicting_sibling() {
    let law = PackageLaw::new();
    two_members(&law);
    PackageLaw::pass(invoke(&law, "work/apps/api", &["../../vendor/pkg.hpkg"]));
    PackageLaw::pass(law.run(&["lock", "work/apps/api", "--locked"]));
    let files = [
        "work/hirsel.hcfg",
        "work/apps/ui/hirsel.hcfg",
        "work/apps/api/hirsel.hcfg",
        "work/hirsel.lock",
    ]
    .map(|path| (path, text(&law, path)));
    let (status, _, stderr) = invoke(
        &law,
        "work/apps/ui",
        &["../../vendor/jy.hpkg", "--workspace"],
    );
    assert_eq!(status, Some(2), "{stderr}");
    assert!(
        stderr.contains("fixture.test/json@1 is bound to more than one root"),
        "{stderr}"
    );
    for (path, bytes) in files {
        assert_eq!(text(&law, path), bytes, "{path}");
    }
}

#[test]
fn s8_add_workspace() {
    members_share_one_binding();
    virtual_root_declares_only();
    conflicting_sibling();
}

/// Adding workspace pins one at a time succeeds on a half-migrated workspace
/// whose members still inherit or reference other removed toolchain packages,
/// and settles `hirsel.lock` once the final pin completes the workspace.
#[test]
fn half_migrated_workspace_adds_pins_one_by_one() {
    let law = PackageLaw::new();
    law.fixture_json();
    law.library(
        "src/xml",
        "fixture.test/xml",
        "1.0.0",
        "pub fn tag() -> u64 { 2u64 }\n",
        "",
    );
    copy(&law, "vendor/jx.hpkg", "work/vendor/json.hpkg");
    PackageLaw::pass(law.run(&["pack", "src/xml", "--output", "work/vendor/xml.hpkg"]));
    law.write(
        "work/hirsel.hcfg",
        "pkg_v1.Workspace(\n    members: [\"apps/ui\", \"apps/api\"],\n    dependencies: Some([\n        (\"json\", Toolchain(package: \"json\", major: 1, authority: [])),\n        (\"xml\", Toolchain(package: \"xml\", major: 1, authority: [])),\n    ]),\n)\n",
    );
    law.library(
        "work/apps/ui",
        "local/ui",
        "1.0.0",
        "pub fn one() -> u64 { 1u64 }\n",
        "dependencies: [(\"json\", Inherit)],",
    );
    law.library(
        "work/apps/api",
        "local/api",
        "1.0.0",
        "pub fn two() -> u64 { 2u64 }\n",
        "dependencies: [(\"xml\", Inherit)],",
    );

    // Pin the first migrated package while `xml` is still an unmigrated removed toolchain row.
    PackageLaw::pass(invoke(&law, "work", &["vendor/json.hpkg", "--workspace"]));
    assert!(text(&law, "work/hirsel.hcfg").contains("fixture.test/json"));
    assert!(!law.path("work/hirsel.lock").exists());

    // Pin the second migrated package: the workspace is now complete and locks cleanly.
    PackageLaw::pass(invoke(&law, "work", &["vendor/xml.hpkg", "--workspace"]));
    assert!(text(&law, "work/hirsel.hcfg").contains("fixture.test/xml"));
    assert!(law.path("work/hirsel.lock").exists());
    PackageLaw::pass(law.run(&["lock", "work", "--locked"]));
}

/// `hirsel fetch . --locked` at a virtual workspace root populates a cold store
/// for workspace-declared published bindings without mutating `hirsel.lock`,
/// and refuses under `--frozen` when the store is cold.
#[test]
fn fetch_at_virtual_workspace_root_populates_cold_store() {
    let law = PackageLaw::new();
    law.fixture_json();
    law.write("v/hirsel.hcfg", "pkg_v1.Workspace(members: [\"m\"])\n");
    law.library(
        "v/m",
        "local/m",
        "1.0.0",
        "pub fn one() -> u64 { 1u64 }\n",
        "",
    );
    copy(&law, "vendor/jx.hpkg", "v/vendor/pkg.hpkg");
    PackageLaw::pass(law.run(&["lock", "v"]));
    PackageLaw::pass(invoke(&law, "v", &["vendor/pkg.hpkg", "--workspace"]));
    let lock = fs::read(law.path("v/hirsel.lock")).unwrap();

    let (status, _, stderr) = law.with_store(&["fetch", "v", "--frozen"], "cold-frozen");
    assert_eq!(status, Some(2), "{stderr}");
    assert!(stderr.contains("not in the package store"), "{stderr}");

    PackageLaw::pass(law.with_store(&["fetch", "v", "--locked"], "cold-locked"));
    assert_eq!(fs::read(law.path("v/hirsel.lock")).unwrap(), lock);
    assert_eq!(
        fs::read(law.path(&package_entry("cold-locked", PACKAGE_X))).unwrap(),
        law.encoded(PACKAGE_X)
    );
    PackageLaw::pass(law.with_store(&["fetch", "v", "--frozen"], "cold-locked"));
}

/// `hirsel add FILE.hpkg` outside the workspace (Runtime 9354). bug: a path outside the
/// workspace root fails as "prefix not found", the archive is not imported into
/// `--package-store`, or `--root` goes unchecked for a binding with no locator.
/// oracle: X and Y, the roots section 6 gives jx and jy.
#[test]
fn add_archive_from_outside_the_workspace() {
    let law = PackageLaw::new();
    law.fixture_json();
    law.app("app", "");
    let entry = law.path(&package_entry("packages", PACKAGE_X));
    let _ = fs::remove_file(&entry);
    let outside = law.path("vendor/jx.hpkg").display().to_string();
    let (status, _, stderr) = invoke(&law, "app", &[&outside, "--root", PACKAGE_Y]);
    assert_ne!(status, Some(0), "{stderr}");
    assert!(
        stderr.contains("fetched root differs from --root"),
        "{stderr}"
    );
    assert!(!entry.exists());
    PackageLaw::pass(invoke(&law, "app", &[&outside]));
    assert!(
        holds(
            &manifest_text(&law, "app"),
            &format!(
                "(\"json\", Published(package: \"fixture.test/json\", major: 1, root: \"{PACKAGE_X}\", locator: Store, authority: []))"
            )
        ),
        "{}",
        manifest_text(&law, "app")
    );
    assert_eq!(fs::read(&entry).unwrap(), law.encoded(PACKAGE_X));
    let again: serde_json::Value = serde_json::from_str(&PackageLaw::pass(invoke(
        &law,
        "app",
        &["../vendor/jx.hpkg", "--json"],
    )))
    .unwrap();
    assert_eq!(again["result"]["change"], "unchanged");
    PackageLaw::pass(law.run(&["build", "app", "--frozen"]));
}

const INTENT_CUT: &str = "HIRSEL_TEST_PACKAGE_INTENT_CUT";

#[test]
fn workspace_intent_interrupted_child() {
    let Ok(cut) = std::env::var(INTENT_CUT) else {
        return;
    };
    let mut left: usize = cut.parse().unwrap();
    let cwd = std::env::current_dir().unwrap();
    let args = [
        "add",
        "../../vendor/pkg.hpkg",
        "--workspace",
        "--package-store",
        "../../../packages",
    ];
    run_at(
        hirsel_compiler_id::IDENTITY,
        invocation(&args),
        &cwd,
        |point| {
            match point {
                Checkpoint::ArchiveCaptured => return,
                Checkpoint::IntentRecorded => {}
                Checkpoint::TargetPublished => left -= 1,
            }
            if left == 0 {
                std::process::exit(44);
            }
        },
    )
    .unwrap();
    panic!("did not reach package intent cut {cut}");
}

#[test]
fn workspace_intent_rolls_forward_at_every_cut() {
    const MEMBER: &str = "work/apps/ui";
    let setup = || {
        let law = PackageLaw::new();
        two_members(&law);
        PackageLaw::pass(law.run(&["lock", MEMBER]));
        law
    };
    let files = [
        "work/hirsel.hcfg",
        "work/apps/ui/hirsel.hcfg",
        "work/apps/api/hirsel.hcfg",
        "work/hirsel.lock",
    ];
    let snapshot = |law: &PackageLaw| files.map(|file| fs::read(law.path(file)).unwrap());
    let oracle = setup();
    let before = snapshot(&oracle);
    PackageLaw::pass(invoke(
        &oracle,
        MEMBER,
        &["../../vendor/pkg.hpkg", "--workspace"],
    ));
    let expected = snapshot(&oracle);
    assert_eq!(
        before.iter().zip(&expected).filter(|(a, b)| a != b).count(),
        3
    );

    for (cut, (command, args)) in [
        (
            "add",
            &["../../vendor/pkg.hpkg", "--workspace", "--plan"][..],
        ),
        ("update", &["json", "--plan"][..]),
        ("remove", &["json", "--plan"][..]),
        (
            "add",
            &["../../vendor/pkg.hpkg", "--workspace", "--plan"][..],
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let law = setup();
        let crash = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "native::tests::package_add_laws::workspace_intent_interrupted_child",
            ])
            .env(INTENT_CUT, cut.to_string())
            .current_dir(law.path(MEMBER))
            .output()
            .unwrap();
        assert_eq!(crash.status.code(), Some(44), "cut {cut}: {crash:?}");
        assert_eq!(
            before
                .iter()
                .zip(snapshot(&law).iter())
                .filter(|(a, b)| a != b)
                .count(),
            cut
        );
        PackageLaw::pass(result(
            invocation_command(&law, MEMBER, command, args)
                .output()
                .unwrap(),
        ));
        assert_eq!(snapshot(&law), expected, "cut {cut}");
        PackageLaw::pass(law.run(&["lock", MEMBER, "--locked"]));
        for dir in ["work", MEMBER, "work/apps/api"] {
            assert!(
                fs::read_dir(law.path(dir)).unwrap().all(|entry| {
                    let name = entry.unwrap().file_name();
                    let name = name.to_string_lossy();
                    !name.starts_with(".tmp") && !name.starts_with(".hirsel-package-")
                }),
                "stage left in {dir} after cut {cut}"
            );
        }
    }
}
