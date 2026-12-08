// Toolchain pin laws L57-L62 and L66 (packages.md section 5): a vendored copy is checked
// against its root, std binds no published package, a pinned package resolves offline, and the
// toolchain workspace's bare-named members stand in for the toolchain packages. Included in
// `package_add_laws` beside laws.rs.

/// L57: the toolchain build reads a pin's content only from core/vendor, so a copy that does
/// not hash to the root it is filed under never enters a toolchain.
/// bug: a corrupted or hand-edited vendored copy is trusted by its file name and built into
/// the toolchain under the pinned root.
/// oracle: L1b's hand-encoded floor head and its root from VERIFICATION.md.
#[test]
fn package_l57_vendored_copy_hashes_to_its_pin() {
    let hex = WFLOOR_ROOT.strip_prefix("sha256:").unwrap();
    let law = PackageLaw::new();
    let entry = format!("vendor/{}/{}", &hex[..2], &hex[2..]);
    let mut bytes = wfloor();
    law.write(&entry, &bytes);
    let read = hirsel_bundled::vendor::read(&law.path("vendor")).unwrap();
    let (root, content) = read.entries.iter().next().unwrap();
    assert_eq!(hirsel_bundled::vendor::spelling(root), WFLOOR_ROOT);
    assert_eq!(*content, bytes);

    *bytes.last_mut().unwrap() ^= 1;
    law.write(&entry, &bytes);
    let refused = hirsel_bundled::vendor::read(&law.path("vendor")).unwrap_err();
    assert!(
        refused.contains(&format!(
            "the vendored copy of {WFLOOR_ROOT} does not hash to its pin"
        )),
        "{refused}"
    );
}

/// L58: an ordinary package cannot claim toolchain std@1 or give it a
/// published package.
/// bug: a std manifest binding a published package resolves, and std's closure stops being
/// the toolchain's alone.
/// oracle: packages.md section 5, "std@1 binds nothing but core@1".
#[test]
fn package_l58_std_binds_no_published_package() {
    let law = PackageLaw::new();
    law.library(
        "std",
        "std",
        "1.0.0",
        "pub fn one() -> u64 { 1u64 }\n",
        &format!(
            "dependencies: [(\"json\", Published(package: \"fixture.test/json\", major: 1, \
             root: {PACKAGE_X:?}, locator: Store, authority: []))],"
        ),
    );
    let (status, stdout, stderr) = law.run(&["lock", "std"]);
    assert_eq!(status, Some(2), "{stdout}\n{stderr}");
    assert!(
        stderr.contains(
            "package.name: std@1 is reserved for the toolchain and binds no published package"
        ),
        "{stderr}"
    );
    law.empty_store();
}

/// L59: a toolchain package binding a pinned `hirsel.ai/*` package builds from the vendored
/// copy the compiler carries, with a current lock, no network and an empty package store.
/// bug: the pinned package is fetched, or `--frozen` refuses it as missing from the store, so
/// an offline toolchain build fails the moment a toolchain package binds a published one.
/// oracle: packages.md section 5, toolchain pins: vendored roots are read from the
/// toolchain's vendored copy first, whatever source declares them.
#[test]
fn package_l59_toolchain_pin_builds_offline() {
    let law = PackageLaw::new();
    source_libraries(&law, "fixture");
    law.write(
        "fixture/programs/hirsel.hcfg",
        r#"pkg_v1.Workspace(members: ["replay"])"#,
    );
    law.write(
        "fixture/programs/replay/hirsel.hcfg",
        r#"pkg_v1.Package(name: "replay", version: "1.0.0", charge: ChargeV1,
            sources: [("replay.hirsel", "replay")],
            dependencies: [("media_bits", Published(package: "hirsel.ai/media_bits", major: 1,
                root: "sha256:a20c04d2f98ed6a62712f21fb5d07456e0ac6a7e8ab830ed159c8780796b5a9d",
                locator: Store, authority: []))])"#,
    );
    law.write(
        "fixture/programs/replay/replay.hirsel",
        "pub fn empty() -> media_bits.dependency.Structure { media_bits.dependency.empty() }\n",
    );
    PackageLaw::pass(law.run(&["lock", "fixture/programs/replay", "--libraries", "fixture"]));
    PackageLaw::pass(law.run(&[
        "check",
        "fixture/programs/replay",
        "--libraries",
        "fixture",
        "--frozen",
    ]));
    law.empty_store();
}

fn source_libraries(law: &PackageLaw, dir: &str) {
    fs::create_dir_all(law.path(dir)).unwrap();
    for library in ["core", "std"] {
        std::os::unix::fs::symlink(
            law.libraries.join(library),
            law.path(&format!("{dir}/{library}")),
        )
        .unwrap();
    }
}

/// The toolchain workspace of L60-L61: a stand-in `replay` member shaped like the toolchain's,
/// a published `fixture.test/user` packed with a toolchain edge to `replay`, and `local/app`
/// binding both. `app` hands `user`'s `replay.Window` back as its own, which checks only
/// when both name one `replay`.
fn toolchain_workspace(law: &PackageLaw) {
    const STD: &str = r#"("std", Toolchain(package: "std", major: 1, authority: []))"#;
    // Packing against the source library root writes the replay edge as a toolchain binding.
    source_libraries(law, "src");
    source_libraries(law, "tw");
    let replay = |dir: &str| {
        law.write(
            &format!("{dir}/replay/hirsel.hcfg"),
            format!(
                "pkg_v1.Package(name: \"replay\", version: \"1.0.0\", charge: ChargeV1, \
                 sources: [(\"replay.hirsel\", \"replay\")], dependencies: [{STD}])\n"
            ),
        );
        law.write(
            &format!("{dir}/replay/replay.hirsel"),
            "pub type WindowError = ZeroWidth | Wide\n\npub opaque type Window {\n    width: u64\n}\n\n\
             pub fn window(n: u64) -> Result[Window, WindowError] {\n    Ok(Window(width: n))\n}\n",
        );
    };
    law.write(
        "src/programs/hirsel.hcfg",
        "pkg_v1.Workspace(members: [\"replay\", \"user\"])\n",
    );
    replay("src/programs");
    law.library(
        "src/programs/user",
        "fixture.test/user",
        "1.0.0",
        "pub fn made(n: u64) -> Result[replay.Window, replay.WindowError] { replay.window(n) }\n",
        r#"dependencies: [("replay", Path(package: "replay", major: 1, path: "../replay", authority: []))],"#,
    );
    fs::create_dir_all(law.path("tw/programs/app")).unwrap();
    let packed = PackageLaw::pass(law.with_store(
        &[
            "pack",
            "src/programs/user",
            "--libraries",
            "src",
            "--output",
            "tw/programs/app/user.hpkg",
        ],
        "fixtures",
    ));
    let root = packed.trim().rsplit(' ').next().unwrap().to_owned();
    law.write(
        "tw/programs/hirsel.hcfg",
        "pkg_v1.Workspace(members: [\"replay\", \"app\"])\n",
    );
    replay("tw/programs");
    law.library(
        "tw/programs/app",
        "local/app",
        "1.0.0",
        "pub fn made(n: u64) -> Result[replay.Window, replay.WindowError] { user.made(n) }\n",
        &format!(
            "dependencies: [(\"replay\", Path(package: \"replay\", major: 1, path: \"../replay\", \
             authority: [])), (\"user\", Published(package: \"fixture.test/user\", major: 1, \
             root: \"{root}\", locator: Archive(\"user.hpkg\"), authority: []))],"
        ),
    );
}

/// L60: in the toolchain workspace a bare-named member is the toolchain package of its id, so
/// a published library's toolchain edge to that id resolves to the member.
/// bug: the edge loads the installed copy beside the member, two replays in one closure, or
/// resolution refuses the id as bound both to the toolchain and to a member.
/// oracle: packages.md section 5, the toolchain workspace: one package per id, the member.
#[test]
fn package_l60_toolchain_edge_resolves_to_the_member() {
    let law = PackageLaw::new();
    toolchain_workspace(&law);
    PackageLaw::pass(law.run(&["lock", "tw/programs", "--libraries", "tw"]));
    let lock = fs::read_to_string(law.path("tw/programs/hirsel.lock")).unwrap();
    // One replay row, the member's; std@1 alone stays a toolchain row.
    assert_eq!(lock.matches("(\"replay@1\", LockRow(").count(), 1, "{lock}");
    assert!(
        lock.contains(
            "(\"replay@1\", LockRow(\n            kind: Member(\n                version: \"1.0.0\",\n                dir: \"replay\","
        ),
        "{lock}"
    );
    PackageLaw::pass(law.run(&["check", "tw/programs/app", "--libraries", "tw", "--frozen"]));
}

/// L61: a library bound to the member is checked against the member's current source.
/// bug: the library's image, keyed without the member, is reused after the member changed,
/// so an edit that breaks the library still checks.
/// oracle: packages.md section 5, a package bound to a member has no package image; the
/// edited `window` no longer returns the `Result` `user.made` declares.
#[test]
fn package_l61_edited_member_rechecks_its_library() {
    let law = PackageLaw::new();
    toolchain_workspace(&law);
    PackageLaw::pass(law.run(&["lock", "tw/programs", "--libraries", "tw"]));
    PackageLaw::pass(law.run(&["check", "tw/programs/app", "--libraries", "tw", "--frozen"]));
    law.write(
        "tw/programs/replay/replay.hirsel",
        "pub type WindowError = ZeroWidth | Wide\n\npub opaque type Window {\n    width: u64\n}\n\n\
         pub fn window(n: u64) -> u64 {\n    n\n}\n",
    );
    let (status, stdout, stderr) = law.run(&["check", "tw/programs/app", "--libraries", "tw"]);
    assert_eq!(status, Some(2), "{stdout}\n{stderr}");
    assert!(stderr.contains("user.hirsel"), "{stderr}");
}

/// L66: `hirsel update` resolves by the same toolchain rule as `lock`: under the library root
/// an update of another package rebinds only that package and keeps the toolchain identity
/// bound to its member; without the root the same update refuses the clash, naming both.
/// bug: update takes no library root, so it refuses every update in a workspace whose member
/// is a toolchain package that a published library binds (S&R 30360, `hirsel update s3` in
/// core/programs), or it rebinds the toolchain identity to the installed copy.
/// oracle: packages.md section 5 and cli.md library sources, one rule for every resolving
/// command; `app` checks only when `user` 1.0.1 and `app` name one `replay`.
#[test]
fn package_l66_update_keeps_the_toolchain_member_binding() {
    let law = PackageLaw::new();
    toolchain_workspace(&law);
    PackageLaw::pass(law.run(&["lock", "tw/programs", "--libraries", "tw"]));
    let lock = || fs::read_to_string(law.path("tw/programs/hirsel.lock")).unwrap();
    let manifest = || fs::read_to_string(law.path("tw/programs/app/hirsel.hcfg")).unwrap();
    let replay_row = |lock: &str| {
        let start = lock.find("(\"replay@1\", LockRow(").expect(lock);
        lock[start..]
            .split("\n        )),\n")
            .next()
            .unwrap()
            .to_owned()
    };
    let (locked, bound) = (lock(), manifest());
    let old = bound
        .split("root: \"")
        .nth(1)
        .unwrap()
        .split('"')
        .next()
        .unwrap()
        .to_owned();

    // Republish user as 1.0.1 into the archive app's row reads.
    law.library(
        "src/programs/user",
        "fixture.test/user",
        "1.0.1",
        "pub fn made(n: u64) -> Result[replay.Window, replay.WindowError] { replay.window(n) }\n",
        r#"dependencies: [("replay", Path(package: "replay", major: 1, path: "../replay", authority: []))],"#,
    );
    let packed = PackageLaw::pass(law.with_store(
        &[
            "pack",
            "src/programs/user",
            "--libraries",
            "src",
            "--output",
            "tw/programs/app/user.hpkg",
        ],
        "fixtures",
    ));
    let new = packed.trim().rsplit(' ').next().unwrap().to_owned();
    assert_ne!(new, old);

    let update = |libraries: &[&str]| {
        let mut args = vec!["user"];
        args.extend_from_slice(libraries);
        result(
            invocation_command(&law, "tw/programs/app", "update", &args)
                .output()
                .unwrap(),
        )
    };
    let (status, stdout, stderr) = update(&[]);
    assert_eq!(status, Some(2), "{stdout}\n{stderr}");
    assert!(
        stderr.contains("replay@1 is bound both to the toolchain, by fixture.test/user@1 1.0.")
            && stderr.contains("and to the member replay 1.0.0;"),
        "{stderr}"
    );
    assert_eq!((lock(), manifest()), (locked.clone(), bound.clone()));

    let tw = law.path("tw");
    PackageLaw::pass(update(&["--libraries", tw.to_str().unwrap()]));
    let (relocked, rebound) = (lock(), manifest());
    assert!(
        rebound.contains(&new) && !rebound.contains(&old),
        "{rebound}"
    );
    assert_eq!(replay_row(&relocked), replay_row(&locked));
    assert_eq!(
        relocked.matches("(\"replay@1\", LockRow(").count(),
        1,
        "{relocked}"
    );
    assert!(
        relocked.contains(&new) && !relocked.contains(&old),
        "{relocked}"
    );
    PackageLaw::pass(law.run(&["check", "tw/programs/app", "--libraries", "tw", "--frozen"]));
}

#[test]
fn package_add_and_audit_use_the_library_root() {
    let law = PackageLaw::new();
    toolchain_workspace(&law);
    let manifest = || manifest_text(&law, "tw/programs/app");
    let before = manifest();
    let (status, out, err) = invoke(&law, "tw/programs/app", &["std@1"]);
    assert_eq!(status, Some(2), "{out}\n{err}");
    assert!(
        err.contains("replay@1 is bound both to the toolchain"),
        "{err}"
    );
    assert_eq!(manifest(), before);

    let plan = PackageLaw::pass(invoke(
        &law,
        "tw/programs/app",
        &["std@1", "--libraries", "../..", "--plan", "--json"],
    ));
    let plan: serde_json::Value = serde_json::from_str(&plan).unwrap();
    let args = plan["result"]["intent"]["arguments"].as_array().unwrap();
    assert!(args.windows(2).any(|pair| pair == ["--libraries", "../.."]));
    assert_eq!(manifest(), before);
    PackageLaw::pass(invoke(
        &law,
        "tw/programs/app",
        &["std@1", "--libraries", "../.."],
    ));
    assert!(compact(&manifest()).contains("Toolchain(package:\"std\",major:1,authority:[])"));

    let (status, out, err) = law.run(&["audit", "tw/programs/app"]);
    assert_eq!(status, Some(2), "{out}\n{err}");
    assert!(
        err.contains("replay@1 is bound both to the toolchain"),
        "{err}"
    );
    let audit = PackageLaw::pass(law.run(&[
        "audit",
        "tw/programs/app",
        "--libraries",
        "tw",
        "--frozen",
        "--json",
    ]));
    let audit: serde_json::Value = serde_json::from_str(&audit).unwrap();
    assert!(
        audit["result"]["packages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|pkg| pkg["id"] == "fixture.test/user@1")
    );
    audit_base(&law, &["tw/core", "tw/std", "tw/programs"]);
    assert_eq!(
        PackageLaw::pass(law.run(&[
            "audit",
            "tw/programs/app",
            "--since",
            "base",
            "--libraries",
            "tw",
            "--offline",
        ])),
        "hirsel: authority unchanged since base\n",
    );
}

/// L62: outside the toolchain workspace an id bound both to the toolchain and to a member is
/// refused by name.
/// bug: a user workspace's `replay` member shadows the toolchain's `replay` for a published
/// library that binds the toolchain package.
/// oracle: packages.md section 5, only a member supplied by the library root can
/// satisfy a toolchain edge.
#[test]
fn package_l62_toolchain_and_member_outside_the_toolchain_workspace() {
    let law = PackageLaw::new();
    toolchain_workspace(&law);
    let (status, stdout, stderr) = law.run(&["lock", "tw/programs"]);
    assert_eq!(status, Some(2), "{stdout}\n{stderr}");
    assert!(
        stderr.contains(
            "replay@1 is bound both to the toolchain, by fixture.test/user@1 1.0.0, and to the \
             member replay 1.0.0; only a library root (--libraries ROOT) whose programs/ holds \
             replay supplies a toolchain package from source"
        ),
        "{stderr}"
    );
}

#[test]
fn locked_builds_report_and_refresh_bundled_graph_changes() {
    use hirsel_pkg::package_content::Id;
    use hirsel_pkg::package_lock::{RowKind, encode, parse_rows};

    let law = PackageLaw::new();
    let compiler = hirsel_native_fixtures::workspace()
        .join(std::env::var_os("HIRSEL_PLACE_TEST_INSTALL").unwrap())
        .canonicalize()
        .unwrap()
        .join("hirsel");
    let run = |directory, args: &[&str]| {
        let output = Command::new(&compiler)
            .current_dir(law.path(directory))
            .env("XDG_CACHE_HOME", law.path("cache"))
            .args(args)
            .arg("--package-store")
            .arg(law.path("packages"))
            .output()
            .unwrap();
        (
            output.status.code(),
            String::from_utf8_lossy(&output.stdout).into_owned(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )
    };
    law.app(
        "app",
        r#"dependencies: [("runner", Toolchain(package: "runner", major: 1, authority: []))],"#,
    );
    PackageLaw::pass(run(".", &["lock", "app", "--offline"]));
    let lock = "app/hirsel.lock";
    let current = fs::read(law.path(lock)).unwrap();
    let quic = Id {
        name: "hirsel.ai/quic".into(),
        major: 1,
    };

    for (root_changed, edges_changed) in
        [(false, false), (true, false), (false, true), (true, true)]
    {
        let mut rows = parse_rows(&current).unwrap();
        let row = rows.get_mut(&quic).expect("QUIC from the bundled runner");
        if root_changed {
            let RowKind::Published { root, .. } = &mut row.kind else {
                panic!("expected a pinned bundled root");
            };
            root.0[0] ^= 1;
        }
        if edges_changed {
            assert!(row.edges.pop_first().is_some());
        }
        let prior = encode(&rows);
        law.write(lock, &prior);
        let output = format!("program-{root_changed}-{edges_changed}");
        let build = ["build", "app", "--locked", "-o", &output];
        if root_changed || edges_changed {
            let (status, out, err) = run(".", &build);
            assert_eq!(status, Some(2), "{out}{err}");
            assert!(err.contains("hirsel.lock is stale under --locked"), "{err}");
            assert_eq!(
                err.contains("hirsel.ai/quic@1: root "),
                root_changed,
                "{err}"
            );
            assert_eq!(
                err.contains("hirsel.ai/quic@1: edges "),
                edges_changed,
                "{err}"
            );
            assert!(
                err.contains("run `hirsel lock .` from the workspace root"),
                "{err}"
            );
            assert_eq!(fs::read(law.path(lock)).unwrap(), prior.as_bytes());
            assert!(!law.path(&output).exists());
            PackageLaw::pass(run("app", &["lock", "."]));
        }
        PackageLaw::pass(run(".", &build));
        hirsel_driver_fixtures::run_clean(&law.path(&output), 0);
        assert_eq!(fs::read(law.path(lock)).unwrap(), current);
    }
}
