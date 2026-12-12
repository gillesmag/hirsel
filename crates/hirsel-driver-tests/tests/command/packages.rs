use super::PackageLaw;
use hirsel_driver_fixtures::{
    PACKAGE_MAIN, PACKAGE_X, PACKAGE_X_SOURCE, PACKAGE_Y, PACKAGE_Y_SOURCE, package_entry,
    package_frame, package_frames,
};

mod archives;
mod class_policy;
mod codec_projection;
mod codec_source;
mod visibility;
mod workspace;

#[test]
fn package_store_requires_persistent_cache_root() {
    let law = PackageLaw::new();
    law.library("jx", "fixture.test/json", "1.0.0", PACKAGE_X_SOURCE, "");
    std::fs::create_dir_all(law.path("app/vendor")).unwrap();
    law.fixture("jx", "app/vendor/jx.hpkg");
    law.app("app", &format!("dependencies: [(\"json\", Published(package: \"fixture.test/json\", major: 1, root: \"{PACKAGE_X}\", locator: Archive(\"vendor/jx.hpkg\"), authority: []))],"));
    for tmp in ["first-tmp", "second-tmp"] {
        std::fs::create_dir(law.path(tmp)).unwrap();
    }
    let request = |tmp, extra: &[&str]| {
        let args: Vec<String> = ["lock", "app"]
            .into_iter()
            .chain(extra.iter().copied())
            .map(str::to_owned)
            .collect();
        let mut command = crate::hirsel(&args, law.dir.path());
        command
            .env_remove("HOME")
            .env_remove("XDG_CACHE_HOME")
            .env("XDG_CONFIG_HOME", law.path("config"))
            .env("TMPDIR", law.path(tmp));
        command
    };
    let (status, _, stderr) = PackageLaw::output(request("first-tmp", &[]));
    assert_eq!(status, Some(2), "{stderr}");
    for remedy in ["XDG_CACHE_HOME", "or HOME", "--package-store"] {
        assert!(stderr.contains(remedy), "{stderr}");
    }

    let xdg = law.path("xdg");
    for (cache, store) in [
        (xdg.as_path(), "xdg/hirsel/packages"),
        (
            std::path::Path::new("relative"),
            "home/.cache/hirsel/packages",
        ),
    ] {
        let mut populate = request("first-tmp", &[]);
        populate
            .env("XDG_CACHE_HOME", cache)
            .env("HOME", law.path("home"));
        PackageLaw::pass(PackageLaw::output(populate));
        let entry = law.path(&package_entry(store, PACKAGE_X));
        assert_eq!(std::fs::read(entry).unwrap(), law.encoded(PACKAGE_X));
    }
    std::fs::remove_file(law.path("app/vendor/jx.hpkg")).unwrap();
    let mut offline = request("second-tmp", &["--frozen"]);
    offline.env("XDG_CACHE_HOME", xdg);
    PackageLaw::pass(PackageLaw::output(offline));

    PackageLaw::pass(PackageLaw::output(request(
        "second-tmp",
        &["--frozen", "--package-store", "xdg/hirsel/packages"],
    )));
}

// Package walk laws L4, L5 and L12 (packages.md section 13), split from test_run_native.rs.

#[test]
fn package_known_roots() {
    let law = PackageLaw::new();
    let (status, stdout, stderr) = law.run(&["pack", "jx", "--out", "jx.hpkg"]);
    assert_eq!(status, Some(2), "{stdout}\n{stderr}");
    assert_eq!(
        stdout,
        "pack Invalid (effect none, exit 2)\nfield arguments\n"
    );
    assert_eq!(
        stderr,
        "hirsel: invalid_input: unknown option `--out` for pack; use help pack\n"
    );
    assert!(!law.path("jx.hpkg").exists());
    law.library("jx", "fixture.test/json", "1.0.0", PACKAGE_X_SOURCE, "");
    law.library("jy", "fixture.test/json", "1.0.1", PACKAGE_Y_SOURCE, "");
    for (dir, root) in [("jx", PACKAGE_X), ("jy", PACKAGE_Y)] {
        let archive = format!("{dir}.hpkg");
        let flag = if dir == "jx" { "-o" } else { "--output" };
        let stdout = PackageLaw::pass(law.run(&["pack", dir, flag, &archive]));
        let version = if dir == "jx" { "1.0.0" } else { "1.0.1" };
        assert_eq!(stdout, format!("fixture.test/json@1 {version} {root}\n"));
        let content = std::fs::read(law.path(&package_entry("packages", root))).unwrap();
        assert_eq!(content.len(), 105);
    }
    // A local name is never published (packages.md section 1): pack writes no archive.
    law.library("lx", "local/json", "1.0.0", PACKAGE_X_SOURCE, "");
    PackageLaw::refuse(
        law.run(&["pack", "lx", "-o", "lx.hpkg"]),
        "lx/hirsel.hcfg: local/json is a local name. Offline packing requires a scoped name such as example.com/pkg. Registry enrollment is only required to publish.",
    );
    assert!(!law.path("lx.hpkg").exists());
    // Nor is one that a packed member reaches through a path binding.
    law.write(
        "ws/hirsel.hcfg",
        "pkg_v1.Workspace(members: [\"api\", \"util\"])\n",
    );
    law.library(
        "ws/util",
        "local/util",
        "1.0.0",
        "pub fn one() -> u64 { 1u64 }\n",
        "",
    );
    law.library("ws/api", "fixture.test/api", "1.0.0", "pub fn two() -> u64 { 2u64 }\n",
        "dependencies: [(\"util\", Path(package: \"local/util\", major: 1, path: \"../util\", authority: []))],");
    PackageLaw::refuse(
        law.run(&["pack", "ws/api", "-o", "api.hpkg"]),
        "ws/util/hirsel.hcfg: local/util is a local name. Offline packing requires a scoped name such as example.com/pkg. Registry enrollment is only required to publish.",
    );
    assert!(!law.path("api.hpkg").exists());
}

/// L60 (MIN-6), the closure half: `pack` of a member whose minimum is below that of a
/// package it binds refuses, and writes no archive and no store entry for the member.
#[test]
fn package_l60_pack_refuses_a_minimum_below_its_closure() {
    let law = PackageLaw::new();
    law.write(
        "dep/hirsel.hcfg",
        "pkg_v1.Package(name: \"fixture.test/dep\", version: \"1.0.0\", min_hirsel: \"0.5.0\", charge: ChargeV1, sources: [(\"dep.hirsel\", \"dep\")], dependencies: [])\n",
    );
    law.write("dep/dep.hirsel", "pub fn one() -> u64 { 1u64 }\n");
    law.write(
        "lib/lib.hirsel",
        "pub fn two() -> u64 { dep.one() + 1u64 }\n",
    );
    let packed = PackageLaw::pass(law.run(&["pack", "dep", "-o", "lib/dep.hpkg"]));
    let dep = packed.split_whitespace().last().unwrap();
    law.write(
        "lib/hirsel.hcfg",
        format!(
            r#"pkg_v1.Package(name: "fixture.test/lib", version: "1.0.0", min_hirsel: "0.4.4",
                charge: ChargeV1, sources: [("lib.hirsel", "lib")],
                dependencies: [("dep", Published(package: "fixture.test/dep", major: 1,
                    root: "{dep}", locator: Archive("dep.hpkg"), authority: []))])"#
        ),
    );
    PackageLaw::refuse(
        law.run(&["pack", "lib", "-o", "lib.hpkg"]),
        concat!(
            "lib/hirsel.hcfg: min_hirsel: fixture.test/lib@1 declares 0.4.4, but fixture.test/dep@1 1.0.0 requires Hirsel 0.5.0\n",
            "  fixture.test/lib@1 -> fixture.test/dep@1\n",
            "  set min_hirsel: \"0.5.0\" in lib/hirsel.hcfg, or select a release of fixture.test/dep@1 that fits",
        ),
    );
    assert!(!law.path("lib.hpkg").exists());
    assert!(!law.path("lib/hirsel.lock").exists());
    let stored: Vec<_> = std::fs::read_dir(law.path("packages"))
        .unwrap()
        .flat_map(|shard| std::fs::read_dir(shard.unwrap().path()).unwrap())
        .map(|entry| entry.unwrap().path())
        .collect();
    assert_eq!(stored, [law.path(&package_entry("packages", dep))]);
}

#[test]
fn package_l40_pack_checks_before_publishing() {
    let law = PackageLaw::new();
    law.write(
        "work/hirsel.hcfg",
        "pkg_v1.Workspace(members: [\"lib\", \"middle\", \"app\"])\n",
    );
    law.library(
        "work/lib",
        "fixture.test/json",
        "1.0.0",
        "pub fn f() -> u64 { true }\n",
        "",
    );
    law.library("work/middle", "fixture.test/middle", "1.0.0", "pub fn value() -> u64 { json.version() }\n",
        "dependencies: [(\"json\", Path(package: \"fixture.test/json\", major: 1, path: \"../lib\", authority: []))],");
    let app_source = "pub fn answer() -> u64 { middle.value() }\n";
    law.library("work/app", "local/app", "1.0.0", app_source,
        "dependencies: [(\"middle\", Path(package: \"fixture.test/middle\", major: 1, path: \"../middle\", authority: []))],");
    let pack = || law.run(&["pack", "work/lib", "--output", "out.hpkg"]);
    let refused = |member: &str, file: &str| {
        let (status, stdout, stderr) = pack();
        assert_eq!(status, Some(2), "{stdout}\n{stderr}");
        assert!(stdout.is_empty(), "{stdout}");
        assert!(
            stderr.contains(file) && stderr.contains("bool") && stderr.contains("u64"),
            "{stderr}"
        );
        assert!(
            stderr.ends_with(&format!(
                "hirsel: pack: work/{member}/hirsel.hcfg does not check; nothing was written\n"
            )),
            "{stderr}"
        );
        assert!(!law.path("out.hpkg").exists());
        assert!(!law.path("work/hirsel.lock").exists());
        law.empty_store();
    };
    refused("lib", "json.hirsel");

    law.write("work/lib/json.hirsel", PACKAGE_X_SOURCE);
    law.write("work/app/app.hirsel", "pub fn answer() -> u64 { true }\n");
    refused("app", "app.hirsel");
    law.write("work/app/app.hirsel", app_source);
    assert_eq!(
        PackageLaw::pass(pack()),
        format!("fixture.test/json@1 1.0.0 {PACKAGE_X}\n")
    );
    assert!(law.path("out.hpkg").is_file());
    assert!(law.path(&package_entry("packages", PACKAGE_X)).is_file());

    law.manifest(
        "local",
        "local/lib",
        "1.0.0",
        "sources: [(\"missing.hirsel\", \"lib\")], dependencies: [],",
    );
    PackageLaw::refuse(
        law.run(&["pack", "local", "--output", "local.hpkg"]),
        "local/hirsel.hcfg: local/lib is a local name. Offline packing requires a scoped name such as example.com/pkg. Registry enrollment is only required to publish.",
    );
    assert!(!law.path("local.hpkg").exists());

    law.fixture_json();
    let binding = |name: &str, root: &str, archive: &str| {
        format!(
            "dependencies: [(\"{name}\", Published(package: \"fixture.test/{name}\", major: 1, root: \"{root}\", locator: Archive(\"{archive}\"), authority: []))],"
        )
    };
    let body = "pub fn answer() -> u64 { 42 }\n";
    law.library(
        "binder",
        "fixture.test/binder",
        "1.0.0",
        body,
        &binding("json", PACKAGE_X, "jx.hpkg"),
    );
    law.write(
        "binder/jx.hpkg",
        std::fs::read(law.path("vendor/jx.hpkg")).unwrap(),
    );
    let packed = law.fixture("binder", "binder.hpkg");
    let binder_root = packed
        .lines()
        .next()
        .unwrap()
        .split_whitespace()
        .last()
        .unwrap();
    law.write(
        "displaced/hirsel.hcfg",
        "pkg_v1.Workspace(members: [\"lib\", \"json\"])\n",
    );
    law.library(
        "displaced/json",
        "fixture.test/json",
        "1.0.1",
        PACKAGE_Y_SOURCE,
        "",
    );
    law.library(
        "displaced/lib",
        "fixture.test/lib",
        "1.0.0",
        body,
        &binding("binder", binder_root, "binder.hpkg"),
    );
    law.write(
        "displaced/lib/binder.hpkg",
        std::fs::read(law.path("binder.hpkg")).unwrap(),
    );
    PackageLaw::refuse(
        law.run(&["pack", "displaced/lib", "--output", "displaced.hpkg"]),
        &format!(
            "pack: fixture.test/binder@1 binds fixture.test/json@1 {PACKAGE_X} exactly, but this workspace builds it with {PACKAGE_Y}; republish fixture.test/binder@1 against {PACKAGE_Y} or select {PACKAGE_X}"
        ),
    );
    assert!(!law.path("displaced.hpkg").exists());
    assert!(!law.path("displaced/hirsel.lock").exists());

    law.library(
        "netpkg", "fixture.test/netpkg", "1.0.0",
        "pub fn ping(n: Net, addr: Addr) -> Result[Socket, NetError] waits { host.connect(n, addr, Never) }\n",
        "dependencies: [(\"std\", Toolchain(package: \"std\", major: 1, authority: []))],",
    );
    let network = law.fixture("netpkg", "netpkg.hpkg");
    let root = network.split_whitespace().last().unwrap();
    law.library(
        "network",
        "fixture.test/network",
        "1.0.0",
        body,
        &binding("netpkg", root, "netpkg.hpkg"),
    );
    law.write(
        "network/netpkg.hpkg",
        std::fs::read(law.path("netpkg.hpkg")).unwrap(),
    );
    let (status, stdout, stderr) = law.run(&["pack", "network", "--output", "network.hpkg"]);
    assert_eq!(status, Some(2), "{stdout}\n{stderr}");
    assert!(
        stderr.contains("dependencies.netpkg: fixture.test/netpkg@1 reaches Net"),
        "{stderr}"
    );
    assert!(
        stderr.ends_with("hirsel: pack: network/hirsel.hcfg does not check; nothing was written\n"),
        "{stderr}"
    );
    assert!(!law.path("network.hpkg").exists());
    assert!(!law.path("network/hirsel.lock").exists());
}

#[test]
fn package_l4_symlink_escape() {
    let law = PackageLaw::new();
    law.manifest(
        "p",
        "fixture.test/p",
        "1.0.0",
        "sources: [(\"a.hirsel\", \"a\")], dependencies: [],",
    );
    law.write("outside.hirsel", PACKAGE_MAIN);
    std::os::unix::fs::symlink("../outside.hirsel", law.path("p/a.hirsel")).unwrap();
    for args in [
        &["check", "p"][..],
        &["pack", "p", "--output", "p.hpkg"][..],
    ] {
        PackageLaw::refuse(
            law.run(args),
            "p/hirsel.hcfg: sources: \"a.hirsel\" resolves outside the package",
        );
        assert!(!law.path("p/hirsel.lock").exists());
        assert!(!law.path("p.hpkg").exists());
    }
    std::fs::remove_file(law.path("p/a.hirsel")).unwrap();
    law.write("p/real/a.hirsel", PACKAGE_MAIN);
    std::os::unix::fs::symlink("real/a.hirsel", law.path("p/a.hirsel")).unwrap();
    PackageLaw::pass(law.run(&["check", "p"]));
    let linked = PackageLaw::pass(law.run(&["pack", "p", "--output", "p.hpkg"]));
    law.manifest(
        "copy",
        "fixture.test/p",
        "1.0.0",
        "sources: [(\"a.hirsel\", \"a\")], dependencies: [],",
    );
    law.write("copy/a.hirsel", PACKAGE_MAIN);
    assert_eq!(
        linked,
        PackageLaw::pass(law.run(&["pack", "copy", "--output", "copy.hpkg"]))
    );
}

#[test]
fn package_l5_test_files_do_not_enter_content() {
    let law = PackageLaw::new();
    law.library("jx", "fixture.test/json", "1.0.0", PACKAGE_X_SOURCE,
        "dependencies: [], tests: Some(Tests(sources: [(\"json_laws.hirsel\", \"json\")], root_limit: Some(67108864), grants: [], runs: [])),");
    law.write("jx/json_laws.hirsel",
        "@test\nfn version_law() -> Result[(), ()] { if version() == 1u64 { Ok(()) } else { Error(()) } }\n");
    assert_eq!(
        PackageLaw::pass(law.run(&["pack", "jx", "--output", "jx.hpkg"])),
        format!("fixture.test/json@1 1.0.0 {PACKAGE_X}\n")
    );
    let stdout = PackageLaw::pass(law.run(&["test", "jx", "--json"]));
    let results = serde_json::from_str::<serde_json::Value>(&stdout).unwrap()["result"].take();
    let tests = results["tests"].as_array().unwrap();
    assert_eq!(tests.len(), 1);
    assert_eq!(
        tests[0]["definition"],
        "fixture.test/json@1/json/version_law"
    );
    assert_eq!(tests[0]["source"], "executed");
    assert_eq!(tests[0]["passed"], true);
}

#[test]
fn package_l12_walks_never_leave_their_root() {
    let law = PackageLaw::new();
    law.write(
        "W/hirsel.hcfg",
        "pkg_v1.Workspace(members: [\"app\", \"lib\"])\n",
    );
    law.app("W/app", "");
    law.library("elsewhere/lib", "local/lib", "1.0.0", PACKAGE_MAIN, "");
    std::os::unix::fs::symlink("../elsewhere/lib", law.path("W/lib")).unwrap();
    PackageLaw::refuse(
        law.run(&["lock", "W"]),
        "W/hirsel.hcfg: workspace.members: \"lib\" resolves outside the workspace",
    );
    assert!(!law.path("W/hirsel.lock").exists());

    law.manifest(
        "p",
        "fixture.test/p",
        "1.0.0",
        "sources: [(\"a.hirsel\", \"a\")], dependencies: [],",
    );
    law.write("p/real.hirsel", PACKAGE_MAIN);
    std::os::unix::fs::symlink("..", law.path("p/up")).unwrap();
    std::os::unix::fs::symlink("up/p/real.hirsel", law.path("p/a.hirsel")).unwrap();
    PackageLaw::refuse(
        law.run(&["check", "p"]),
        "p/hirsel.hcfg: sources: \"a.hirsel\" resolves outside the package",
    );
    assert!(!law.path("p/hirsel.lock").exists());
}

#[test]
fn package_bad_compressed_entry() {
    let law = PackageLaw::new();
    law.fixture_json();
    law.app("app", &format!(
        "dependencies: [(\"json\", Published(package: \"fixture.test/json\", major: 1, root: \"{PACKAGE_X}\", locator: Archive(\"json.hpkg\"), authority: []))],"
    ));
    let content = law.encoded(PACKAGE_X);
    let root = hirsel_pkg::package_content::Root::parse(PACKAGE_X)
        .unwrap()
        .0;
    let frame = package_frame(&content);
    let mut wrong_size = frame.clone();
    wrong_size[5] += 1;
    let mut too_much = frame.clone();
    too_much[5] -= 1;
    let mut bad_checksum = frame.clone();
    bad_checksum[4] |= 4;
    bad_checksum.extend_from_slice(&[0; 4]);
    let dictionary = [&frame[..4], &[0x21, 1], &frame[5..]].concat();
    for (compressed, rule) in [
        (
            [frame.as_slice(), frame.as_slice()].concat(),
            "not one Zstandard frame",
        ),
        (
            vec![0x50, 0x2a, 0x4d, 0x18, 0, 0, 0, 0],
            "not one Zstandard frame",
        ),
        (
            vec![0x28, 0xb5, 0x2f, 0xfd, 0, 0, 1, 0, 0],
            "no content size",
        ),
        (
            vec![0x28, 0xb5, 0x2f, 0xfd, 0xa0, 1, 0, 0, 4],
            "content size 67108865 over 64 MiB",
        ),
        (
            vec![0x28, 0xb5, 0x2f, 0xfd, 0xa0, 1, 0, 128, 0],
            "window 8388609 over 8 MiB",
        ),
        (dictionary, "needs a dictionary"),
        (bad_checksum, "checksum mismatch"),
        (wrong_size, "inflates to 105 bytes, not 106"),
        (too_much, "inflates to 105 bytes, not 104"),
    ] {
        law.write(
            "app/json.hpkg",
            package_frames(root, &[(root, &compressed)]),
        );
        PackageLaw::refuse(
            law.run(&["fetch", "app"]),
            &format!(
                "fixture.test/json@1: archive:json.hpkg is not a package archive: bad compressed entry 0: {rule}"
            ),
        );
        law.empty_store();
        assert!(!law.path("app/hirsel.lock").exists());
    }
    law.write(
        "app/json.hpkg",
        package_frames(root, &[(root, &frame), ([0xff; 32], b"wrong magic")]),
    );
    PackageLaw::refuse(
        law.run(&["fetch", "app"]),
        "fixture.test/json@1: archive:json.hpkg is not a package archive: bad compressed entry 1: not one Zstandard frame",
    );
    law.empty_store();

    // The identical bytes in an unsharded path cannot satisfy the pin.
    law.write(&format!("packages/{}", &PACKAGE_X[7..]), &content);
    law.write("app/json.hpkg", package_frames(root, &[(root, &frame)]));
    PackageLaw::pass(law.run(&["fetch", "app"]));
    let stored = law.path(&package_entry("packages", PACKAGE_X));
    assert_eq!(std::fs::read(&stored).unwrap(), content);
    let identity = hirsel_pkg::package_files::FileId::of(&stored.metadata().unwrap());
    PackageLaw::pass(law.run(&["fetch", "app"]));
    assert!(hirsel_pkg::package_files::FileId::of(&stored.metadata().unwrap()) == identity);
}

#[test]
fn package_generic_codec_uses_callers_type() {
    let law = PackageLaw::new();
    law.library(
        "lib",
        "fixture.test/encoder",
        "1.0.0",
        r#"
pub fn make[T: codec](x: T, mut out: Bytes) {
    let c: std.codec.Codec[T] = std.codec.of()
    result.unwrap(std.codec.encode(c, mut out, x))
}
"#,
        r#"dependencies: [("std", Toolchain(package: "std", major: 1, authority: []))],"#,
    );
    law.app("app", "");
    let pack = law.fixture("lib", "app/encoder.hpkg");
    let root = pack.split_whitespace().last().unwrap();
    law.app("app", &format!(r#"dependencies: [("lib", Published(package: "fixture.test/encoder", major: 1, root: "{root}", locator: Archive("encoder.hpkg"), authority: []))],"#));
    let source = r#"
pub type Row: codec { value: u64 }
pub opaque type Flag: codec = removed Old | Mark(u8)
pub fn main() -> Result[(), Exit] {
    let mut out: Bytes = list.new()
    lib.make(Row(value: 7), mut out)
    lib.make(Mark(42), mut out)
    if list.len(out) == 13 && out[0] == 7 && out[8] == 1 && out[12] == 42 { Ok(()) } else { Error(Exit(status: 1)) }
}
"#;
    law.write("app/main.hirsel", source);
    PackageLaw::pass(law.run(&["check", "app"]));
    PackageLaw::pass(law.run(&["run", "app", "--backend", "cranelift"]));

    // The derive can use std, while an authored reference still needs a binding.
    law.write(
        "app/main.hirsel",
        format!("{source}\nfn unbound() -> std.codec.Codec[Row] {{ std.codec.of() }}"),
    );
    let (status, _, error) = law.run(&["check", "app"]);
    assert_eq!(status, Some(1), "{error}");
    assert!(
        error.contains("LANG-7 `std` is not a local, module, package or constant"),
        "{error}"
    );
}

/// L41. Make a published package, use it with sufficient ceilings, then narrow
/// the row while keeping its archive, package image, and request records.
#[test]
fn package_l41_authority_ceiling() {
    let law = PackageLaw::new();
    let source = r#"
pub fn ping(n: Net, addr: Addr) -> Result[Socket, NetError] waits { host.connect(n, addr, Never) }
pub fn open(d: Dir) -> Result[HostFile, IoError] waits { std.file.open(d, "x", Read) }
pub fn fake() -> (Clock, ClockHand) { provide.clock(0, 0) }
pub fn spawn(e: Exec, l: Launch) -> Result[Spawned, ExecError] waits { exec.spawn(e, l) }
pub fn run[T](take x: T) {}
pub fn twice(f: fn(Stdout) -> u64 waits, out: Stdout) -> u64 waits { f(out) + f(out) }
"#;
    law.library(
        "lib",
        "fixture.test/effects",
        "1.0.0",
        source,
        "dependencies: [(\"std\", Toolchain(package: \"std\", major: 1, authority: []))],",
    );
    let packed = law.fixture("lib", "lib.hpkg");
    let root = packed.split_whitespace().last().unwrap();
    law.write(
        "w/hirsel.hcfg",
        "pkg_v1.Workspace(members: [\"app\", \"middle\", \"consumer\"])\n",
    );
    law.write("w/lib.hpkg", std::fs::read(law.path("lib.hpkg")).unwrap());
    let row = |list: &str| {
        format!(
            r#"("effects", Published(package: "fixture.test/effects", major: 1, root: "{root}", locator: Archive("../lib.hpkg"), authority: [{list}]))"#
        )
    };
    law.library(
        "generic",
        "fixture.test/gen",
        "1.0.0",
        "pub fn stamp[T](x: T, c: Clock) -> u64 { host.wall_ms(c) }",
        "",
    );
    let generic = law.fixture("generic", "w/gen.hpkg");
    let generic_root = generic.split_whitespace().last().unwrap();
    let wide = "Dir, Net, Clock, Exec";
    law.library(
        "w/middle",
        "fixture.test/middle",
        "1.0.0",
        "pub fn idle() {}\n",
        &format!("dependencies: [{}],", row(wide)),
    );
    let consumer = |mask: &str| {
        law.library("w/consumer", "fixture.test/consumer", "1.0.0", PACKAGE_MAIN, &format!(
        "dependencies: [(\"app\", Path(package: \"fixture.test/app\", major: 1, path: \"../app\", authority: [{mask}]))],"))
    };
    let kinds = "Dir, Net, Clock, Exec";
    let all = format!("{kinds}, Stdout");
    consumer(&all);
    law.write(
        "w/app/helpers.hirsel",
        "pub fn reads(e: Env) -> u64 { env.len(e) }",
    );
    let app = |list: &str| {
        let clock = if list.is_empty() { "" } else { "Clock" };
        law.library("w/app", "fixture.test/app", "1.0.0", r#"
fn writer(o: Stdout) -> u64 waits { let _ = stdout.write(o, "x")
    1u64 }
resource type Probe { out: Stdout } drop(p) { let _ = stdout.is_terminal(p.out) }
pub fn consume(out: Stdout) { effects.run(Probe(out: out)) }
pub fn use_lib(c: Clock, out: Stdout) -> u64 waits { gen.stamp(1u64, c) + effects.twice(fn(o: Stdout) -> u64 waits { writer(o) }, out) }
pub fn main() -> Result[(), Exit] { Ok(()) }
"#, &format!(r#"build: Some(Build(root_limit: Some(67108864))), program: Some(Program(module: Some("app"), function: Some("main"))),
tests: Some(Tests(root_limit: Some(67108864), sources: [("helpers.hirsel", "helpers")], grants: [], runs: [])),
dependencies: [("gen", Published(package: "fixture.test/gen", major: 1, root: "{generic_root}", locator: Archive("../gen.hpkg"), authority: [{clock}])), ("middle", Path(package: "fixture.test/middle", major: 1, path: "../middle", authority: [{wide}])), {}],"#, row(list)));
    };
    app(wide);
    PackageLaw::pass(law.run(&["check", "w/app"]));
    PackageLaw::pass(law.run(&["build", "w/app", "--output", "wide"]));
    // A release build makes a missing output directory, as cargo and go do; a
    // directory it cannot make is the one the refusal names.
    PackageLaw::pass(law.run(&[
        "build",
        "w/app",
        "--release",
        "--output",
        "out/release/wide",
    ]));
    assert!(law.path("out/release/wide").is_file());
    law.write("blocked", "");
    let (status, _, stderr) = law.run(&["build", "w/app", "--release", "--output", "blocked/wide"]);
    assert_eq!(status, Some(2), "{stderr}");
    assert!(
        stderr.contains("cannot create the output directory blocked: "),
        "{stderr}"
    );
    // The caller supplies both a closure and the type's drop implementation.
    // Its own ceiling accounts for Stdout even though both dependency ceilings pass.
    consumer(kinds);
    let (status, _, error) = law.run(&["check", "w/consumer"]);
    assert_eq!(status, Some(2), "{error}");
    assert!(
        error.contains("dependencies.app: fixture.test/app@1 reaches Stdout"),
        "{error}"
    );
    consumer(&all);
    app("");
    for command in [
        &["check", "w/app"][..],
        &["build", "w/app", "--output", "narrow"][..],
        &["pack", "w/app", "--output", "forbidden.hpkg"][..],
    ] {
        let (status, _, stderr) = law.run(command);
        assert_eq!(status, Some(2), "{stderr}");
        for want in [
            "app/hirsel.hcfg: dependencies.effects: fixture.test/effects@1 reaches Dir, Net, Clock, Exec",
            "/effects/open -> std@1/file/open -> Open",
            "/effects/ping -> Connect",
            "/effects/fake -> ProvideClock",
            "ExecSpawn",
            "app/hirsel.hcfg: dependencies.gen: fixture.test/gen@1 reaches Clock",
            "/gen/stamp -> WallMs",
        ] {
            assert!(stderr.contains(want), "missing {want} in {stderr}");
        }
    }
    assert!(!law.path("forbidden.hpkg").exists());
    assert!(!law.path("narrow").exists());

    // An export the program never reaches names a type its dependency lacks.
    // The build reports that name, not only a row that could not walk the body.
    law.write(
        "m/hirsel.hcfg",
        "pkg_v1.Workspace(members: [\"app\", \"dep\"])\n",
    );
    law.library(
        "m/dep",
        "fixture.test/dep",
        "1.0.0",
        "pub type Gone = A(std.file.Absent) | B\npub fn stale[T: send](take x: T) -> Result[u64, Gone] { Ok(1u64) }\n",
        "dependencies: [(\"std\", Toolchain(package: \"std\", major: 1, authority: []))],",
    );
    law.app("m/app", "dependencies: [(\"dep\", Path(package: \"fixture.test/dep\", major: 1, path: \"../dep\", authority: [Dir]))],");
    let (status, _, stderr) = law.run(&["build", "m/app", "--output", "stale"]);
    assert_eq!(status, Some(2), "{stderr}");
    assert!(
        stderr.contains("dep.hirsel:1:19-34: LANG-7 name `std.file.Absent` was not found"),
        "{stderr}"
    );
    assert!(!stderr.contains("did not lower completely"), "{stderr}");

    for (name, contained) in [("native", false), ("contained", true)] {
        let foreign = if contained {
            law.write("contained/empty.wasm", b"\0asm\x01\0\0\0");
            "Contained(symbols: \"aa_\", file: \"empty.wasm\", sha256: \"93a44bbb96c751218e4c00d479e4c14358122a389acca16205b1e4d0dc5f9476\")"
        } else {
            "Native(symbols: \"aa_\", archives: [])"
        };
        law.manifest(name, &format!("fixture.test/{name}"), "1.0.0", &format!(
            "sources: [(\"api.hirsel\", \"api\"), (\"bridge.hirsel\", \"bridge\")], dependencies: [], foreign: Some([(\"bridge\", {foreign})]),"));
        law.write(
            &format!("{name}/api.hirsel"),
            "pub opaque type Api {}\npub fn ping(f: Foreign[Api]) -> u64 { bridge.ping(f) }",
        );
        law.write(
            &format!("{name}/bridge.hirsel"),
            "pub fn ping(f: Foreign[api.Api]) -> u64",
        );
        std::fs::create_dir_all(law.path("ffi")).unwrap();
        let pack = law.fixture(name, &format!("ffi/{name}.hpkg"));
        let root = pack.split_whitespace().last().unwrap();
        law.app("ffi", &format!("dependencies: [(\"lib\", Published(package: \"fixture.test/{name}\", major: 1, root: \"{root}\", locator: Archive(\"{name}.hpkg\"), authority: []))],"));
        let result = law.run(&["check", "ffi"]);
        if contained {
            PackageLaw::pass(result);
        } else {
            assert_eq!(result.0, Some(2), "{}", result.2);
            assert!(
                result.2.contains("fixture.test/native@1 reaches Foreign"),
                "{}",
                result.2
            );
        }
    }
}

/// L41 over one package image (PKG §10): two workspaces whose rows give one
/// published package different ceilings share its image, and each gets its
/// own verdict.
#[test]
fn package_l41_ceilings_share_one_image() {
    let law = PackageLaw::new();
    law.library(
        "lib",
        "fixture.test/effects",
        "1.0.0",
        "pub fn stamp(c: Clock) -> u64 { host.wall_ms(c) }\n",
        "dependencies: [(\"std\", Toolchain(package: \"std\", major: 1, authority: []))],",
    );
    let packed = law.fixture("lib", "lib.hpkg");
    let root = packed.split_whitespace().last().unwrap();
    let workspace = |dir: &str, ceiling: &str| {
        law.app(dir, &format!(
            r#"dependencies: [("effects", Published(package: "fixture.test/effects", major: 1, root: "{root}", locator: Archive("lib.hpkg"), authority: [{ceiling}]))],"#
        ));
        law.write(
            &format!("{dir}/main.hirsel"),
            "pub fn main() -> Result[(), Exit] { Ok(()) }\npub fn tick(c: Clock) -> u64 { effects.stamp(c) }\n",
        );
        law.write(
            &format!("{dir}/lib.hpkg"),
            std::fs::read(law.path("lib.hpkg")).unwrap(),
        );
    };
    workspace("wide", "Clock");
    workspace("narrow", "");
    let images = || {
        std::fs::read_dir(law.path("cache/hirsel/store/images"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect::<std::collections::BTreeSet<_>>()
    };
    let check = |dir: &str| {
        let reply = law.run(&["check", dir, "--metrics", "metrics.json"]);
        if reply.0 == Some(0) {
            let metrics: serde_json::Value =
                serde_json::from_slice(&std::fs::read(law.path("metrics.json")).unwrap()).unwrap();
            assert_eq!(metrics["image_selection"], "image used: package images");
        }
        reply
    };
    PackageLaw::pass(check("wide"));
    let shared = images();
    let (status, stdout, stderr) = check("narrow");
    assert_eq!(status, Some(2), "{stdout}\n{stderr}");
    for want in [
        "narrow/hirsel.hcfg: dependencies.effects: fixture.test/effects@1 reaches Clock",
        "/effects/stamp -> WallMs",
    ] {
        assert!(stderr.contains(want), "missing {want} in {stderr}");
    }
    assert_eq!(images(), shared);
    PackageLaw::pass(check("wide"));
}

/// L41 over std.jwt's key families. Bug (lane 6313): verify_jws took one key
/// enum whose HMAC arm called secret.jws_hmac_verify, so a package that only
/// checks Ed25519 tokens statically reached Secret and its row had to grant it.
/// Oracle: verify_jws_public's body has no Secret operation, and the HMAC
/// verifier's does, so only the second row is refused, naming Secret.
#[test]
fn package_l41_public_jws_verify_reaches_no_secret() {
    let law = PackageLaw::new();
    law.write(
        "j/hirsel.hcfg",
        "pkg_v1.Workspace(members: [\"app\", \"verify\"])\n",
    );
    let check = |call: &str, key: &str, alg: &str| {
        law.library(
            "j/verify",
            "fixture.test/verify",
            "1.0.0",
            &format!(
                "pub fn check(token: String, k: std.jwt.{key}) -> bool {{\n    match std.jwt.{call}(token, std.jwt.allow({alg}), k) {{\n        Ok(_) => true,\n        Error(_) => false,\n    }}\n}}\n"
            ),
            "dependencies: [(\"std\", Toolchain(package: \"std\", major: 1, authority: []))],",
        );
        law.app("j/app", "dependencies: [(\"verify\", Path(package: \"fixture.test/verify\", major: 1, path: \"../verify\", authority: []))],");
        law.run(&["check", "j/app"])
    };
    PackageLaw::pass(check("verify_jws_public", "PublicKey", "EdDsa"));
    let (status, _, stderr) = check("verify_jws_hmac", "HmacKey", "Hs256");
    assert_eq!(status, Some(2), "{stderr}");
    for want in [
        "fixture.test/verify@1 reaches Secret",
        "std@1/jwt/verify_jws_hmac",
        "SecretJwsHmacVerify",
    ] {
        assert!(stderr.contains(want), "missing {want} in {stderr}");
    }
}

/// L41 over jwtbind@1's key families. Bug (lane 6348): jwtbind had one
/// `verifier` and one `bind` that matched a Static, Remote and Mac source, so a
/// place that only verifies Ed25519 tokens against a static key set reached Net
/// (the remote refresher's std.http_client) and Secret (the Mac keys' share),
/// and a row over it had to grant both. Oracle: the bodies of static_verifier,
/// public_grant, share_public and bind_public hold no Net or Secret operation;
/// remote_verifier's refresher connects, and mac_grant shares a Secret. Each
/// row grants Clock, Random and Tasks, so only Net and Secret decide.
#[test]
fn package_l41_static_jwt_place_reaches_no_net_or_secret() {
    use std::process::Command;
    let law = PackageLaw::new();
    let install = law.path("install");
    PackageLaw::pass(law.tool(&["std-product", "--install", install.to_str().unwrap()]));
    let workspace = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let packages = workspace.join(std::env::var_os("HIRSEL_PLACE_TEST_PACKAGES").unwrap());
    for file in std::fs::read_dir(&packages).unwrap() {
        let file = file.unwrap();
        std::fs::copy(
            file.path(),
            install.join("core-packages").join(file.file_name()),
        )
        .unwrap();
    }
    law.write(
        "j/hirsel.hcfg",
        "pkg_v1.Workspace(members: [\"app\", \"place\"])\n",
    );
    law.app("j/app", "dependencies: [(\"place\", Path(package: \"fixture.test/place\", major: 1, path: \"../place\", authority: [Clock, Random, Tasks]))],");
    let check = |source: &str| {
        law.library(
            "j/place",
            "fixture.test/place",
            "1.0.0",
            source,
            "dependencies: [(\"std\", Toolchain(package: \"std\", major: 1, authority: [])), (\"jwtbind\", Toolchain(package: \"jwtbind\", major: 1, authority: []))],",
        );
        let mut command = Command::new(install.join("hirsel"));
        command
            .args(law.request_args(&["check", "j/app"], "packages"))
            .current_dir(law.dir.path())
            .env("XDG_CACHE_HOME", law.path("cache"));
        crate::capture(command)
    };
    let issuer = |alg: &str| {
        format!(
            "    let issuer = jwtbind.issuer_defaults(\"https://issuer.example\", \"place\", 2u8, std.jwt.allow({alg}))\n"
        )
    };
    let bind = |family: &str| {
        format!(
            "    let g = jwtbind.share_{family}(jwtbind.{family}_grant(v))\n    match jwtbind.bind_{family}(g, credential) {{\n        Ok(_) => true,\n        Error(_) => false,\n    }}\n}}\n"
        )
    };
    PackageLaw::pass(check(&format!(
        "pub fn admits(c: Clock, credential: Bytes) -> bool {{\n{}    let Ok(v) = jwtbind.static_verifier(take issuer, \"{{\\\"keys\\\":[]}}\", c) else {{\n        return false\n    }}\n{}",
        issuer("EdDsa"),
        bind("public")
    )));
    for (source, kind, via) in [
        (
            format!(
                "pub fn admits(c: Clock, r: Random, tasks: Tasks, n: Net, credential: Bytes) -> bool waits {{\n{}    let source = jwtbind.remote_defaults(\"https://issuer.example/jwks\", n, System)\n    let Ok(v) = jwtbind.remote_verifier(take issuer, take source, c, r, tasks) else {{\n        return false\n    }}\n{}",
                issuer("EdDsa"),
                bind("public")
            ),
            "Net",
            "jwtbind@1/jwtbind/remote_verifier",
        ),
        (
            format!(
                "pub fn admits(c: Clock, take keys: List[jwtbind.MacKey], credential: Bytes) -> bool {{\n{}    let Ok(v) = jwtbind.mac_verifier(take issuer, take keys, c) else {{\n        return false\n    }}\n{}",
                issuer("Hs256"),
                bind("mac")
            ),
            "Secret",
            "jwtbind@1/jwtbind/",
        ),
    ] {
        let (status, _, stderr) = check(&source);
        assert_eq!(status, Some(2), "{stderr}");
        let witness = stderr
            .lines()
            .find(|line| line.trim_start().starts_with(&format!("{kind}: ")))
            .unwrap_or_else(|| panic!("no {kind} witness in {stderr}"));
        assert!(
            stderr.contains("fixture.test/place@1 reaches") && witness.contains(via),
            "{kind} not reached through {via}: {stderr}"
        );
    }
}

/// LANG-7 across the files of one module and across a dependency's modules.
/// Bugs (Fleet 8035 item 5, 8042 items 6 and 8, 8043 item 4): a duplicate in
/// another file, a test source included, read as a collision with nothing;
/// and `x11.Rect` for a type in the dependency's module `wire` named no
/// `alias.module` spelling. Oracle: the sites and texts written out below.
#[test]
fn lang_7_names_the_other_file_and_the_dependency_module() {
    let law = PackageLaw::new();
    law.write(
        "w/hirsel.hcfg",
        "pkg_v1.Workspace(members: [\"x11\", \"app\"])\n",
    );
    law.manifest(
        "w/x11",
        "local/x11",
        "1.0.0",
        "sources: [(\"wire.hirsel\", \"wire\"), (\"x11.hirsel\", \"x11\")], dependencies: [],",
    );
    law.write("w/x11/wire.hirsel", "pub type Rect { w: u64, h: u64 }\n");
    law.write("w/x11/x11.hirsel", "pub fn version() -> u64 { 11 }\n");
    law.manifest(
        "w/app",
        "local/app",
        "1.0.0",
        "sources: [(\"main.hirsel\", \"main\"), (\"extra.hirsel\", \"main\")],
    dependencies: [(\"x11\", Path(package: \"local/x11\", major: 1, path: \"../x11\", authority: []))],
    tests: Some(Tests(sources: [(\"main_law.hirsel\", \"main\")], grants: [], runs: [])),",
    );
    law.write(
        "w/app/main.hirsel",
        "fn alias(r: x11.Rect) -> u64 { 0 }\n\
         fn helper() -> u64 { 1 }\n\
         pub fn size() -> u64 { 4 }\n\
         fn probe() -> u64 { 5 }\n\
         pub fn main() -> Result[(), Exit] { Ok(()) }\n",
    );
    law.write(
        "w/app/extra.hirsel",
        "fn helper() -> u64 { 2 }\n\
         fn local() -> u64 {\n    let size = 3u64\n    size\n}\n",
    );
    law.write("w/app/main_law.hirsel", "fn probe() -> u64 { 6 }\n");
    let (status, _, check) = law.run(&["check", "w/app"]);
    assert_eq!(status, Some(1), "{check}");
    for expected in [
        concat!(
            "w/app/main.hirsel:1:13-21: LANG-7 name `x11.Rect` was not found\n",
            "  1 | fn alias(r: x11.Rect) -> u64 { 0 }\n",
            "    |             ^~~~~~~~\n",
            "  replace \"x11\" at w/app/main.hirsel:1:13 with \"x11.wire\" (pub type Rect { w: u64, h: u64 })\n",
        ),
        concat!(
            "w/app/main.hirsel:2:4-10: LANG-7 duplicate definition of `helper`: ",
            "every file of a module shares one namespace\n",
            "  2 | fn helper() -> u64 { 1 }\n",
            "    |    ^~~~~~\n",
            "  declared here: w/app/extra.hirsel:1:4-10\n",
        ),
        // The test source is one more file of the module: its private function
        // meets the module's, and both files are named.
        concat!(
            "w/app/main_law.hirsel:1:4-9: LANG-7 duplicate definition of `probe`: ",
            "every file of a module shares one namespace\n",
            "  1 | fn probe() -> u64 { 6 }\n",
            "    |    ^~~~~\n",
            "  declared here: w/app/main.hirsel:4:4-9\n",
        ),
    ] {
        assert!(check.contains(expected), "{expected}\n{check}");
    }
    assert!(!check.contains("w/app/extra.hirsel:3:"), "{check}");
}
