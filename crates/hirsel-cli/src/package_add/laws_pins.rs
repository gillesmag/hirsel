// Toolchain pin laws L57-L62 (packages.md section 5): a vendored copy is checked against its
// root, std binds no published package, a pinned package resolves offline, and the toolchain
// workspace's bare-named members stand in for the toolchain packages. Included in
// `package_add_laws` beside laws.rs, whose `wfloor` it shares.

/// L57: the toolchain build reads a pin's content only from core/vendor, so a copy that does
/// not hash to the root it is filed under never enters a toolchain.
/// bug: a corrupted or hand-edited vendored copy is trusted by its file name and built into
/// the toolchain under the pinned root.
/// oracle: L1b's `wfloor` bytes and root, hand-written in packages.md section 13.
#[test]
fn package_l57_vendored_copy_hashes_to_its_pin() {
    const ROOT: &str = "sha256:f01a7af1083cadeb343560de64f161e73809590845c8b7cbfdad997290e9fbc6";
    let hex = ROOT.strip_prefix("sha256:").unwrap();
    let law = PackageLaw::new();
    let entry = format!("vendor/{}/{}", &hex[..2], &hex[2..]);
    let mut bytes = wfloor();
    law.write(&entry, &bytes);
    let read = hirsel_bundled::vendor::read(&law.path("vendor")).unwrap();
    let (root, content) = read.iter().next().unwrap();
    assert_eq!(hirsel_bundled::vendor::spelling(root), ROOT);
    assert_eq!(*content, bytes);

    *bytes.last_mut().unwrap() ^= 1;
    law.write(&entry, &bytes);
    let refused = hirsel_bundled::vendor::read(&law.path("vendor")).unwrap_err();
    assert!(
        refused.contains(&format!(
            "the vendored copy of {ROOT} does not hash to its pin"
        )),
        "{refused}"
    );
}

/// L58: std@1 is dependency-free, so no manifest may name it, least of all one binding a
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
            "package.name: std@1 is dependency-free: it has no manifest and binds no published package"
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
                root: "sha256:926e1dd457d34e2b71fedf0465b52ecf5756fbd4ebe5b6cee31f9523845e4abd",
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
            "replay@1 is bound both to the toolchain and to a member or published library"
        ),
        "{stderr}"
    );
}
