// Toolchain pin laws L57-L59 (packages.md section 5): a vendored copy is checked against its
// root, std binds no published package, and a pinned package resolves offline. Included in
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
    fn tree(from: &std::path::Path, to: &std::path::Path) {
        fs::create_dir_all(to).unwrap();
        for entry in fs::read_dir(from).unwrap() {
            let entry = entry.unwrap();
            let target = to.join(entry.file_name());
            if entry.file_type().unwrap().is_dir() {
                tree(&entry.path(), &target);
            } else {
                fs::copy(entry.path(), target).unwrap();
            }
        }
    }
    let law = PackageLaw::new();
    tree(&law.libraries.join("programs/cli"), &law.path("cli"));
    PackageLaw::pass(law.run(&["lock", "cli"]));
    PackageLaw::pass(law.run(&["check", "cli", "--frozen"]));
    law.empty_store();
}
