// The section 13 reference encoding for one file and, optionally, one floor.
fn floor_fixture(
    name: &str,
    version: [u8; 3],
    pre: &str,
    source: &str,
    floor: Option<(&str, [u8; 3], &str)>,
) -> Vec<u8> {
    let mut bytes = vec![7, 0, 6, 0];
    wire_text(&format!("fixture.test/{name}"), &mut bytes);
    bytes.extend(version);
    wire_text(pre, &mut bytes);
    wire_text("charge-v1", &mut bytes);
    for limit in [16777216, 67108864, 4096, 33554432] {
        number(limit, &mut bytes);
    }
    bytes.push(u8::from(floor.is_some()));
    if let Some((child, [major, minor, patch], tested)) = floor {
        wire_text(child, &mut bytes);
        wire_text(&format!("fixture.test/{child}"), &mut bytes);
        bytes.extend([major, 2]);
        bytes.extend(hirsel_core_ids::hex::decode(&tested[7..]).unwrap());
        bytes.extend([minor, patch]);
    }
    bytes.push(1);
    wire_text(&format!("{name}.hirsel"), &mut bytes);
    bytes.push(1);
    wire_text(name, &mut bytes);
    wire_text(source, &mut bytes);
    bytes.extend([0, 0]);
    bytes
}

fn fixture_root(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    for field in [b"hirsel.library-root.v1".as_slice(), bytes] {
        hash.update((field.len() as u64).to_le_bytes());
        hash.update(field);
    }
    format!("sha256:{}", hirsel_core_ids::hex::encode(&hash.finalize()))
}

fn exact_row(name: &str, major: u8, root: &str) -> String {
    format!(
        "(\"{name}\", Published(package: \"fixture.test/{name}\", major: {major}, root: \"{root}\", locator: Archive(\"{name}.hpkg\"), authority: []))"
    )
}

fn select_row(name: &str, major: u8, root: &str) -> String {
    format!(
        "selections: Some([(\"fixture.test/{name}@{major}\", Selection(root: \"{root}\", locator: Archive(\"selected.hpkg\")))]),"
    )
}

#[test]
fn l1b_selected_floor_and_version_collision() {
    let law = PackageLaw::new();
    let json = floor_fixture("json", [1, 0, 0], "", super::PACKAGE_X_SOURCE, None);
    assert_eq!(fixture_root(&json), PACKAGE_X);
    let wrap = floor_fixture(
        "wrap",
        [1, 0, 0],
        "",
        "pub fn one() -> u64 { 1u64 }\n",
        Some(("json", [1, 0, 0], PACKAGE_X)),
    );
    let w = fixture_root(&wrap);
    assert_eq!(
        w,
        "sha256:18a9044f857595126449eaf8fe17030c8dd09dbc3200a26e2f072bba0cbbdd04"
    );
    law.write("app/wrap.hpkg", package_bundle(&[&wrap, &json]));
    let tail = |root| {
        format!(
            "dependencies: [{}, {}],",
            exact_row("wrap", 1, &w),
            exact_row("json", 1, root)
        )
    };
    let y = floor_fixture("json", [1, 0, 1], "", PACKAGE_Y_SOURCE, None);
    assert_eq!(fixture_root(&y), PACKAGE_Y);
    law.write("app/json.hpkg", package_bundle(&[&y]));
    law.app("app", &tail(PACKAGE_Y));
    PackageLaw::refuse(
        law.run(&["check", "app"]),
        &format!(
            "fixture.test/json@1 is bound to more than one root:\n  local/app@1 -> fixture.test/json@1 = {PACKAGE_Y} exact\n  local/app@1 -> fixture.test/wrap@1 -> fixture.test/json@1 = {PACKAGE_X} floor 1.0.0\nto choose one root for every edge, run: hirsel update fixture.test/json@1"
        ),
    );
    assert!(!law.path("app/hirsel.lock").exists());
    let z = floor_fixture("json", [1, 0, 0], "", PACKAGE_Y_SOURCE, None);
    let pin = fixture_root(&z);
    assert_eq!(
        pin,
        "sha256:0407a73fb3e1d563be7591b9a86856b3ee7dbc0497bb068d39449da031713659"
    );
    law.write("app/json.hpkg", package_bundle(&[&z]));
    let reason = format!(
        "fixture.test/json@1 1.0.0 is two roots:\n  local/app@1 -> fixture.test/json@1 = {pin}\n  local/app@1 -> fixture.test/wrap@1 -> fixture.test/json@1 = {PACKAGE_X}"
    );
    law.app("app", &tail(&pin));
    PackageLaw::refuse(law.run(&["check", "app"]), &reason);
    law.write("app/selected.hpkg", package_bundle(&[&z]));
    law.app("app", &(tail(&pin) + &select_row("json", 1, &pin)));
    PackageLaw::refuse(law.run(&["check", "app"]), &reason);
    // An exact edge's archive can be absent: only the selected graph is acquired.
    fs::remove_file(law.path("app/json.hpkg")).unwrap();
    law.app(
        "app",
        &format!(
            "dependencies: [{}], {}",
            exact_row("json", 1, PACKAGE_X),
            select_row("json", 1, PACKAGE_Y)
        ),
    );
    law.write("app/selected.hpkg", package_bundle(&[&y]));
    PackageLaw::refuse(
        law.run(&["lock", "app"]),
        &format!(
            "fixture.test/json@1 is bound to {PACKAGE_Y} (selected in app/hirsel.hcfg), but local/app@1 -> fixture.test/json@1 pins {PACKAGE_X} exactly\n\n\
             hint: Rebind local/app@1's dependency on fixture.test/json@1 to {PACKAGE_Y}, or republish \
             local/app@1 with a floor edge for fixture.test/json@1 that accepts 1.0.1. \
             For a local override, put local/app@1 in the workspace and bind fixture.test/json@1 with `Path`."
        ),
    );
    // The stale row cannot supply its locator to an unrelated identity at the same root.
    law.app(
        "app",
        &format!(
            "dependencies: [{}], {}",
            exact_row("json", 1, PACKAGE_Y),
            select_row("unused", 1, PACKAGE_Y)
        ),
    );
    fs::remove_file(law.path("app/selected.hpkg")).unwrap();
    law.write("app/json.hpkg", package_bundle(&[&y]));
    let out = law.with_store(&["lock", "app"], "empty");
    assert!(out.2.contains(&format!("hirsel: app/hirsel.hcfg: selections.fixture.test/unused@1 selects {PACKAGE_Y}, which no edge of the closure names; hirsel update removes it")), "{}", out.2);
    PackageLaw::pass(out);
}

fn l39_selection_rechecks_the_reader() {
    let law = PackageLaw::new();
    let num =
        |minor, patch, pre: &str, body| floor_fixture("num", [0, minor, patch], pre, body, None);
    let old = num(3, 1, "", "pub fn n() -> u64 { 31u64 }\n");
    let tested = fixture_root(&old);
    let reader = floor_fixture(
        "reader",
        [1, 0, 0],
        "",
        "pub fn r() -> u64 { num.n() }\n",
        Some(("num", [0, 3, 1], &tested)),
    );
    let reader_row = exact_row("reader", 1, &fixture_root(&reader));
    law.write("app/reader.hpkg", package_bundle(&[&reader, &old]));
    let configure = |bytes: &[u8], exact: bool, selected: bool| {
        let root = fixture_root(bytes);
        let mut tail = format!("dependencies: [{reader_row}");
        if exact {
            law.write("app/num.hpkg", package_bundle(&[bytes]));
            tail.push_str(", ");
            tail += &exact_row("num", 0, &root);
        }
        tail.push_str("],");
        if selected {
            law.write("app/selected.hpkg", package_bundle(&[bytes]));
            tail += &select_row("num", 0, &root);
        }
        law.app("app", &tail);
        root
    };
    let good = num(3, 4, "", "pub fn n() -> u64 { 34u64 }\n");
    let outside = num(4, 0, "", "pub fn n() -> u64 { 40u64 }\n");
    for (candidate, ending) in [
        (
            &good,
            "to choose one root for every edge, run: hirsel update fixture.test/num@0",
        ),
        (
            &outside,
            "no single root satisfies every edge; the exact edges of local/app@1 must name one root",
        ),
    ] {
        let root = configure(candidate, true, false);
        PackageLaw::refuse(
            law.run(&["check", "app"]),
            &format!(
                "fixture.test/num@0 is bound to more than one root:\n  local/app@1 -> fixture.test/num@0 = {root} exact\n  local/app@1 -> fixture.test/reader@1 -> fixture.test/num@0 = {tested} floor 0.3.1\n{ending}"
            ),
        );
        if candidate == &outside {
            PackageLaw::refuse(
                result(
                    invocation_command(&law, "app", "update", &["fixture.test/num@0"])
                        .output()
                        .unwrap(),
                ),
                &format!(
                    "fixture.test/num@0 is bound to more than one root:\n  local/app@1 -> fixture.test/num@0 = {root} exact\n  local/app@1 -> fixture.test/reader@1 -> fixture.test/num@0 = {tested} floor 0.3.1\n{ending}"
                ),
            );
        }
    }
    let root = configure(&good, true, false);
    let update = || {
        result(
            invocation_command(&law, "app", "update", &["fixture.test/num@0"])
                .output()
                .unwrap(),
        )
    };
    let stdout = PackageLaw::pass(update());
    assert!(
        stdout.contains(&format!("selected fixture.test/num@0 {root}")),
        "{stdout}"
    );
    assert_eq!(
        compact(&fs::read_to_string(law.path("app/hirsel.hcfg")).unwrap())
            .matches(r#"("fixture.test/num@0",Selection("#)
            .count(),
        1,
    );
    let lock = fs::read_to_string(law.path("app/hirsel.lock")).unwrap();
    assert!(
        lock.contains(&format!(
            "TestedOverride(edge: \"fixture.test/num@0\", root: \"{tested}\")"
        )),
        "{lock}"
    );
    let store =
        hirsel_pkg_registry::package_sources::PackageSources::new(Some(law.path("selected-only")))
            .unwrap();
    for content in [&reader, &good] {
        let root = hirsel_pkg::package_content::Root::parse(&fixture_root(content)).unwrap();
        store.cache.install_entry(root, content).unwrap();
    }
    PackageLaw::pass(law.with_store(&["check", "app", "--frozen"], "selected-only"));
    assert_eq!(
        fs::read_to_string(law.path("app/hirsel.lock")).unwrap(),
        lock
    );

    for (version, candidate) in [
        ("0.3.0", num(3, 0, "", "pub fn n() -> u64 { 30u64 }\n")),
        (
            "0.3.9-beta",
            num(3, 9, "beta", "pub fn n() -> u64 { 39u64 }\n"),
        ),
    ] {
        let root = configure(&candidate, false, true);
        PackageLaw::refuse(
            law.run(&["check", "app"]),
            &format!(
                "fixture.test/num@0 is bound to {version} {root} (selected in app/hirsel.hcfg), but local/app@1 -> fixture.test/reader@1 -> fixture.test/num@0 requires 0.3.1 or a later 0.3.x"
            ),
        );
        assert_eq!(
            fs::read_to_string(law.path("app/hirsel.lock")).unwrap(),
            lock
        );
    }
    let broken = num(3, 9, "", "pub fn missing() -> u64 { 39u64 }\n");
    configure(&broken, true, false);
    let lock = fs::read(law.path("app/hirsel.lock")).unwrap();
    let manifest = fs::read(law.path("app/hirsel.hcfg")).unwrap();
    let (status, stdout, stderr) = update();
    assert_eq!(status, Some(2), "{stderr}");
    assert!(
        format!("{stdout}{stderr}").contains("num.n"),
        "{stdout}{stderr}"
    );
    assert_eq!(fs::read(law.path("app/hirsel.lock")).unwrap(), lock);
    assert_eq!(fs::read(law.path("app/hirsel.hcfg")).unwrap(), manifest);
}

/// L46. Displacing `num`'s root rechecks `reader`, which binds it, and `top`
/// above `reader`, by the checker's own meter; `side`, beside them, keeps its
/// image.
#[test]
fn l46_a_displaced_child_rechecks_its_consumers_and_nothing_else() {
    let law = PackageLaw::new();
    let num = |patch, answer: u64| {
        let source = format!("pub fn n() -> u64 {{ {answer}u64 }}\n");
        floor_fixture("num", [0, 3, patch], "", &source, None)
    };
    let (old, new) = (num(1, 31), num(4, 34));
    let tested = fixture_root(&old);
    let reader = floor_fixture(
        "reader",
        [1, 0, 0],
        "",
        "pub fn r() -> u64 { num.n() }\n",
        Some(("num", [0, 3, 1], &tested)),
    );
    let top = floor_fixture(
        "top",
        [1, 0, 0],
        "",
        "pub fn t() -> u64 { reader.r() }\n",
        Some(("reader", [1, 0, 0], &fixture_root(&reader))),
    );
    let side = floor_fixture("side", [1, 0, 0], "", "pub fn s() -> u64 { 7u64 }\n", None);
    law.write("app/top.hpkg", package_bundle(&[&top, &reader, &old]));
    law.write("app/side.hpkg", package_bundle(&[&side]));
    let rows = format!(
        "dependencies: [{}, {}],",
        exact_row("top", 1, &fixture_root(&top)),
        exact_row("side", 1, &fixture_root(&side))
    );
    let configure = |tail: &str| {
        law.app("app", &format!("{rows}{tail}"));
        law.write(
            "app/main.hirsel",
            "pub fn main() -> Result[(), Exit] { if top.t() + side.s() > 0u64 { Ok(()) } else { Error(Exit(status: 3u8)) } }\n",
        );
    };
    let body_keys = || {
        PackageLaw::pass(law.run(&["check", "app", "--metrics", "metrics.json"]));
        let metrics: serde_json::Value =
            serde_json::from_slice(&fs::read(law.path("metrics.json")).unwrap()).unwrap();
        assert_eq!(metrics["image_selection"], "image used: package images");
        metrics["counters"]["body_keys"].as_u64().unwrap()
    };
    configure("");
    body_keys();
    law.write("app/selected.hpkg", package_bundle(&[&new]));
    configure(&select_row("num", 0, &fixture_root(&new)));
    // One body each in num's new root, reader, top and the app's `main`;
    // none in side.
    assert_eq!(body_keys(), 4);
}

#[test]
fn cookbook_workspace_member_replaces_a_published_floor() {
    let law = PackageLaw::new();
    law.fixture_json();
    self::wrap(&law, "app/exact.hpkg");
    let tested = floor_fixture("json", [1, 0, 0], "", super::PACKAGE_X_SOURCE, None);
    let wrap = floor_fixture(
        "wrap",
        [1, 0, 0],
        "",
        "pub fn value() -> u64 { json.version() }\n",
        Some(("json", [1, 0, 0], &fixture_root(&tested))),
    );
    law.write("app/wrap.hpkg", package_bundle(&[&wrap, &tested]));
    law.write(
        "hirsel.hcfg",
        "pkg_v1.Workspace(members: [\"app\", \"json\"])\n",
    );
    law.library(
        "json",
        "fixture.test/json",
        "1.0.1",
        "pub fn version() -> u64 { 71u64 }\n",
        "dependencies: [],",
    );
    law.app(
        "app",
        &format!(
            "dependencies: [{}, (\"json\", Path(package: \"fixture.test/json\", major: 1, path: \"../json\", authority: []))],",
            exact_row("wrap", 1, &fixture_root(&wrap)),
        ),
    );
    law.write(
        "app/main.hirsel",
        "pub fn main() -> Result[(), Exit] { Ok(()) }\n@test fn local_override() -> Result[(), ()] { assert(wrap.value() == 71u64 && json.version() == 71u64); Ok(()) }\n",
    );
    PackageLaw::pass(law.run(&["check", "app"]));
    PackageLaw::pass(law.run(&["check", "app", "--locked"]));
    let report = PackageLaw::pass(law.run(&[
        "test",
        "app",
        "--locked",
        "--backend",
        "eval",
        "--set",
        "tests.root_limit=1048576",
        "--exact",
        "local/app@1/main/local_override",
        "--json",
    ]));
    let report = serde_json::from_str::<serde_json::Value>(&report).unwrap()["result"].take();
    assert_eq!(
        report["tests"][0]["definition"],
        "local/app@1/main/local_override"
    );
    assert_eq!(report["tests"][0]["passed"], true);

    // The same local checkout cannot displace an exact pin from a published binder.
    copy(&law, "app/exact.hpkg", "app/wrap.hpkg");
    let app = fs::read_to_string(law.path("app/hirsel.hcfg")).unwrap();
    law.write(
        "app/hirsel.hcfg",
        app.replace(&fixture_root(&wrap), PACKAGE_W),
    );
    let before = fs::read(law.path("hirsel.lock")).unwrap();
    let (status, stdout, stderr) = law.run(&["check", "app"]);
    assert_eq!(status, Some(2), "{stdout}\n{stderr}");
    assert!(
        stderr.contains(&format!(
            "local/app@1 -> fixture.test/wrap@1 -> fixture.test/json@1 pins {PACKAGE_X} exactly\n\n\
             hint: Rebind fixture.test/wrap@1's dependency on fixture.test/json@1 to "
        )) && stderr.ends_with(
            "or republish fixture.test/wrap@1 with a floor edge for fixture.test/json@1 that accepts 1.0.1. \
             For a local override, put fixture.test/wrap@1 in the workspace and bind fixture.test/json@1 with `Path`.\n"
        ),
        "{stderr}"
    );
    assert_eq!(fs::read(law.path("hirsel.lock")).unwrap(), before);
}

#[test]
fn l18_changed_archive_names_the_bound_alias() {
    let law = PackageLaw::new();
    law.fixture_json();
    law.app("app", "");
    copy(&law, "vendor/jx.hpkg", "app/dep.hpkg");
    PackageLaw::pass(invoke(&law, "app", &["dep.hpkg"]));
    let manifest = fs::read(law.path("app/hirsel.hcfg")).unwrap();
    let lock = fs::read(law.path("app/hirsel.lock")).unwrap();
    copy(&law, "vendor/jy.hpkg", "app/dep.hpkg");
    PackageLaw::refuse(
        invoke(&law, "app", &["dep.hpkg"]),
        &format!(
            "dep.hpkg is already bound to another root\n  bound: {PACKAGE_X}\n  fetched: {PACKAGE_Y}\nto take the fetched root, run: hirsel update json"
        ),
    );
    assert_eq!(fs::read(law.path("app/hirsel.hcfg")).unwrap(), manifest);
    assert_eq!(fs::read(law.path("app/hirsel.lock")).unwrap(), lock);
}

#[test]
fn l43_vendor_frozen_clone_and_exact_inventory() {
    let law = PackageLaw::new();
    let tested = floor_fixture("json", [1, 0, 0], "", super::PACKAGE_X_SOURCE, None);
    let selected = floor_fixture("json", [1, 0, 1], "", PACKAGE_Y_SOURCE, None);
    let wrap = floor_fixture(
        "wrap",
        [1, 0, 0],
        "",
        "pub fn value() -> u64 { json.version() }\n",
        Some(("json", [1, 0, 0], PACKAGE_X)),
    );
    let wrap_root = fixture_root(&wrap);
    let side = floor_fixture(
        "side",
        [1, 0, 0],
        "",
        "pub fn value() -> u64 { 8u64 }\n",
        None,
    );
    let side_root = fixture_root(&side);
    law.write(
        "repo/hirsel.hcfg",
        format!(
            "pkg_v1.Workspace(members: [\"app\", \"other\"], {})\n",
            select_row("json", 1, PACKAGE_Y)
        ),
    );
    law.library(
        "repo/app",
        "fixture.test/app",
        "1.0.0",
        "pub fn value() -> u64 { wrap.value() + json.version() }\n",
        &format!(
            "dependencies: [{}, {}],",
            exact_row("wrap", 1, &wrap_root),
            exact_row("json", 1, PACKAGE_Y).replace("Archive(\"json.hpkg\")", "Store")
        ),
    );
    law.library(
        "repo/other",
        "local/other",
        "1.0.0",
        "pub fn value() -> u64 { side.value() }\n",
        &format!("dependencies: [{}],", exact_row("side", 1, &side_root)),
    );
    law.write("repo/app/wrap.hpkg", package_bundle(&[&wrap, &tested]));
    law.write("repo/selected.hpkg", package_bundle(&[&selected]));
    law.write("repo/other/side.hpkg", package_bundle(&[&side]));
    PackageLaw::pass(law.run(&["lock", "repo"]));
    for archive in ["app/wrap.hpkg", "selected.hpkg", "other/side.hpkg"] {
        fs::remove_file(law.path("repo").join(archive)).unwrap();
    }
    PackageLaw::refuse(
        law.run(&["pack", "repo/app", "--frozen", "-o", "app.hpkg"]),
        &format!(
            "pack: fixture.test/wrap@1 binds fixture.test/json@1 {PACKAGE_X} exactly, but this workspace builds it with {PACKAGE_Y}; republish fixture.test/wrap@1 against {PACKAGE_Y} or select {PACKAGE_X}"
        ),
    );
    let inputs = [
        "hirsel.hcfg",
        "hirsel.lock",
        "app/hirsel.hcfg",
        "other/hirsel.hcfg",
    ]
    .map(|name| law.path("repo").join(name));
    let before = inputs.each_ref().map(|path| fs::read(path).unwrap());
    assert!(std::str::from_utf8(&before[1]).unwrap().contains(&format!(
        "TestedOverride(edge: \"fixture.test/json@1\", root: \"{PACKAGE_X}\")"
    )));
    let vendor = || law.run(&["vendor", "repo/app", "-o", "vendor"]);
    fs::remove_file(&inputs[1]).unwrap();
    PackageLaw::refuse(
        vendor(),
        "hirsel.lock is missing under --frozen; run hirsel lock",
    );
    assert!(!law.path("repo/vendor").exists());
    fs::write(&inputs[1], &before[1]).unwrap();
    law.write("packages/unrelated", b"private cache data");
    PackageLaw::pass(vendor());
    assert_eq!(inputs.map(|path| fs::read(path).unwrap()), before);

    // L44. Compare the entire exported store to the independent fixture bytes.
    let expected = [
        (&wrap_root[..], &wrap),
        (PACKAGE_Y, &selected),
        (&side_root, &side),
    ]
    .map(|(root, bytes)| (law.path(&package_entry("repo/vendor", root)), bytes.clone()))
    .into_iter()
    .collect::<std::collections::BTreeMap<_, _>>();
    let mut actual = std::collections::BTreeMap::new();
    for shard in fs::read_dir(law.path("repo/vendor")).unwrap() {
        let shard = shard.unwrap();
        assert!(shard.file_type().unwrap().is_dir());
        assert!(
            expected
                .keys()
                .any(|path| path.parent() == Some(&shard.path()))
        );
        for entry in fs::read_dir(shard.path()).unwrap() {
            let entry = entry.unwrap();
            assert!(entry.file_type().unwrap().is_file());
            actual.insert(entry.path(), fs::read(entry.path()).unwrap());
        }
    }
    assert_eq!(actual, expected);
    // A dirty destination refuses without merging stores or deleting user files.
    law.write("repo/vendor/keep", b"keep");
    assert_eq!(law.run(&["vendor", "repo", "-o", "vendor"]).0, Some(2));
    assert_eq!(fs::read(law.path("repo/vendor/keep")).unwrap(), b"keep");
    fs::remove_file(law.path("repo/vendor/keep")).unwrap();

    // Transfer the checkout as a fresh clone sees it: the same regular files at
    // new paths with new mtimes, and no directory that holds no file.
    fn transfer(from: &std::path::Path, to: &std::path::Path) {
        for entry in fs::read_dir(from).unwrap() {
            let entry = entry.unwrap();
            let kind = entry.file_type().unwrap();
            let target = to.join(entry.file_name());
            if kind.is_dir() {
                transfer(&entry.path(), &target);
            } else {
                assert!(kind.is_file(), "{}", entry.path().display());
                fs::create_dir_all(to).unwrap();
                fs::write(&target, fs::read(entry.path()).unwrap()).unwrap();
            }
        }
    }
    let clone = PackageLaw::new();
    transfer(&law.path("repo"), &clone.path("repo"));
    drop(law);
    let request = clone.command(&["check", "repo/app", "--frozen"], "repo/vendor");
    let mut offline =
        hirsel_test_platform::offline::offline_editor(std::path::Path::new(request.get_program()));
    offline
        .args(request.get_args())
        .current_dir(clone.dir.path())
        .envs(request.get_envs().map(|(key, value)| (key, value.unwrap())));
    PackageLaw::pass(PackageLaw::output(offline));
}

const CLOSURE_RECORD: &str = "5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a";

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    hirsel_core_ids::hex::encode(&Sha256::digest(bytes))
}

/// One member, `fixture.test/app@1`, locked on the published library `side`.
fn closure_workspace(law: &PackageLaw) -> (Vec<u8>, String) {
    let side = floor_fixture(
        "side",
        [1, 0, 0],
        "",
        "pub fn value() -> u64 { 8u64 }\n",
        None,
    );
    let side_root = fixture_root(&side);
    law.write("repo/hirsel.hcfg", "pkg_v1.Workspace(members: [\"app\"])\n");
    law.library(
        "repo/app",
        "fixture.test/app",
        "1.0.0",
        "pub fn value() -> u64 { side.value() }\n",
        &format!("dependencies: [{}],", exact_row("side", 1, &side_root)),
    );
    law.write("repo/app/side.hpkg", package_bundle(&[&side]));
    (side, side_root)
}

/// The CAC-1 bundle of launch.md rooted at a lock (kind 11), written from the spec:
/// library entries (kind 6) in root order, then the lock. `count` overrides the header.
fn lock_closure(lock: &[u8], libraries: &[(&str, &[u8])], count: Option<usize>) -> Vec<u8> {
    use sha2::{Digest, Sha256};
    fn varint(mut number: usize, output: &mut Vec<u8>) {
        while number >= 128 {
            output.push(((number % 128) | 128) as u8);
            number /= 128;
        }
        output.push(number as u8);
    }
    let digest = Sha256::digest(lock);
    let mut entries: Vec<_> = libraries
        .iter()
        .map(|(root, bytes)| {
            (
                hirsel_core_ids::hex::decode(&root[7..]).unwrap(),
                hirsel_driver_fixtures::package_frame(bytes),
            )
        })
        .collect();
    entries.sort();
    let mut bytes = b"HIRSCLOS\x01\x0b".to_vec();
    bytes.extend_from_slice(&digest);
    varint(count.unwrap_or(entries.len() + 1), &mut bytes);
    for (root, frame) in entries {
        bytes.push(6);
        bytes.extend_from_slice(&root);
        varint(frame.len(), &mut bytes);
        bytes.extend_from_slice(&frame);
    }
    bytes.push(11);
    bytes.extend_from_slice(&digest);
    varint(lock.len(), &mut bytes);
    bytes.extend_from_slice(lock);
    bytes
}

fn closure_import(law: &PackageLaw, archive: &str, store: &str) -> Option<i32> {
    law.with_store(
        &["vendor", "import", "repo/app", "--archive", archive],
        store,
    )
    .0
}

// L51. Bug: a restored job store that lacks or misfiles a locked root, so the first
// frozen command of the job reaches for the network; or a key that omits one of its
// four inputs, so two different closures share a cache entry.
#[test]
fn l51_closure_archive_restores_an_offline_frozen_store() {
    let law = PackageLaw::new();
    closure_workspace(&law);
    PackageLaw::pass(law.run(&["lock", "repo"]));
    let lock = fs::read(law.path("repo/hirsel.lock")).unwrap();
    let mut export = law.command(&["vendor", "repo/app", "--archive", "closure"], "packages");
    export.env("HIRSEL_TOOLCHAIN", format!("record:{CLOSURE_RECORD}"));
    let printed: serde_json::Value =
        serde_json::from_str(&PackageLaw::pass(PackageLaw::output(export))).unwrap();
    hirsel_envelope::schema::validate_envelope(&printed).unwrap();
    assert_eq!(printed["command"], "vendor");
    assert_eq!(printed["contract"], "execute");
    assert_eq!(printed["outcome"]["effect"], "committed");
    let workspace = sha256_hex(b"fixture.test/app@1");
    let lock_sha256 = sha256_hex(&lock);
    let key = sha256_hex(
        format!(
            "{{\"schema\":1,\"release_record_sha256\":\"{CLOSURE_RECORD}\",\"workspace\":\"{workspace}\",\"lock_sha256\":\"{lock_sha256}\"}}"
        )
        .as_bytes(),
    );
    assert_eq!(
        printed["result"],
        serde_json::json!({
            "schema": 1,
            "key": key,
            "skip": null,
            "release_record_sha256": CLOSURE_RECORD,
            "workspace": workspace,
            "lock_sha256": lock_sha256,
        })
    );
    // Only the archive, the lock and the manifests reach the restoring job.
    fs::remove_file(law.path("repo/app/side.hpkg")).unwrap();
    fs::remove_dir_all(law.path("packages")).unwrap();
    assert_eq!(closure_import(&law, "closure", "job/packages"), Some(0));
    let request = law.command(&["check", "repo/app", "--frozen"], "job/packages");
    let mut offline =
        hirsel_test_platform::offline::offline_editor(std::path::Path::new(request.get_program()));
    offline
        .args(request.get_args())
        .current_dir(law.dir.path())
        .envs(request.get_envs().map(|(key, value)| (key, value.unwrap())));
    PackageLaw::pass(PackageLaw::output(offline));
    // A store that already holds something is never merged into or replaced.
    law.write("live/keep", b"keep");
    assert_eq!(closure_import(&law, "closure", "live"), Some(2));
    assert_eq!(
        fs::read_dir(law.path("live"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect::<Vec<_>>(),
        ["keep"]
    );
}

// L52. Bug: import admits entries as it reads them, or trusts the archive's own lock,
// so a damaged or foreign cache entry leaves content in the job store.
#[test]
fn l52_closure_archive_refusals_leave_no_store() {
    let law = PackageLaw::new();
    let (side, side_root) = closure_workspace(&law);
    PackageLaw::pass(law.run(&["lock", "repo"]));
    let lock = fs::read(law.path("repo/hirsel.lock")).unwrap();
    // The control: the spec's bytes for this closure are admitted.
    let good = lock_closure(&lock, &[(&side_root, &side)], None);
    law.write("good", &good);
    assert_eq!(closure_import(&law, "good", "control/packages"), Some(0));
    assert_eq!(
        fs::read(law.path(&package_entry("control/packages", &side_root))).unwrap(),
        side
    );

    let mut tampered = side.clone();
    *tampered.last_mut().unwrap() ^= 1;
    let unpinned = floor_fixture("json", [1, 0, 0], "", super::PACKAGE_X_SOURCE, None);
    let refused = [
        (
            "tampered",
            lock_closure(&lock, &[(&side_root, &tampered)], None),
        ),
        ("truncated", good[..good.len() - 1].to_vec()),
        (
            "over-count",
            lock_closure(&lock, &[(&side_root, &side)], Some(4098)),
        ),
        (
            "unpinned",
            lock_closure(&lock, &[(&side_root, &side), (PACKAGE_X, &unpinned)], None),
        ),
    ];
    for (name, bytes) in refused {
        law.write(name, bytes);
        assert_eq!(
            closure_import(&law, name, "job/packages"),
            Some(65),
            "{name}"
        );
        assert!(!law.path("job").exists(), "{name}");
    }
    assert_eq!(closure_import(&law, "absent", "job/packages"), Some(66));
    assert!(!law.path("job").exists());
    // The workspace relocks onto a second library: the saved archive names the old lock.
    law.library(
        "repo/app",
        "fixture.test/app",
        "1.0.0",
        "pub fn value() -> u64 { side.value() + json.version() }\n",
        &format!(
            "dependencies: [{}, {}],",
            exact_row("side", 1, &side_root),
            exact_row("json", 1, PACKAGE_X)
        ),
    );
    law.write("repo/app/json.hpkg", package_bundle(&[&unpinned]));
    PackageLaw::pass(law.run(&["lock", "repo"]));
    assert_eq!(closure_import(&law, "good", "job/packages"), Some(65));
    assert!(!law.path("job").exists());
}

// L53. Bug: a workspace with no lock gets a key, so every unlocked job shares one
// cache entry (or the Action fails instead of skipping).
#[test]
fn l53_closure_archive_key_skips_without_a_lock() {
    let law = PackageLaw::new();
    closure_workspace(&law);
    let printed: serde_json::Value = serde_json::from_str(&PackageLaw::pass(
        law.tool(&["vendor", "info", "repo/app", "--json"]),
    ))
    .unwrap();
    assert_eq!(printed["v"], 2);
    assert_eq!(printed["command"], "vendor info");
    assert_eq!(
        printed["result"],
        serde_json::json!({
            "schema": 1,
            "key": null,
            "skip": "no-lock",
            "release_record_sha256": null,
            "workspace": sha256_hex(b"fixture.test/app@1"),
            "lock_sha256": null,
        })
    );
}
