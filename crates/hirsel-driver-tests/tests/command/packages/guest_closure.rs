use crate::{PackageLaw, capture, hirsel};
use hirsel_core_driver::{
    CheckRequest, Driver, ExportSelection, Meter, OutputKind, host::HOST_TARGET,
};
use hirsel_core_ids::DefPath;
use hirsel_driver_fixtures::{package_frame, package_frames};
use hirsel_pkg::package_content::{PackageArchive, Root};
use hirsel_pkg::package_dir::PackageDir;
use std::fmt::Write as _;
use std::fs;

fn prepare(
    law: &PackageLaw,
    input: &str,
    output: &str,
    bytes: &str,
    packages: &str,
) -> (Option<i32>, String, String) {
    capture(hirsel(
        &[
            "prepare-closure",
            input,
            "--output",
            output,
            "--max-bytes",
            bytes,
            "--max-packages",
            packages,
        ]
        .map(str::to_owned),
        law.dir.path(),
    ))
}

fn literal(bytes: &[u8]) -> String {
    let mut out = String::from("b\"");
    for byte in bytes {
        write!(out, "\\x{byte:02x}").unwrap();
    }
    out.push('"');
    out
}

fn graph(law: &PackageLaw) {
    law.write(
        "work/hirsel.hcfg",
        r#"pkg_v1.Workspace(members: ["leaf", "chain", "left", "right", "diamond"])"#,
    );
    for (name, body, dependencies) in [
        ("leaf", "42", &[][..]),
        ("chain", "left.tick()", &["left"][..]),
        ("left", "leaf.tick()", &["leaf"][..]),
        ("right", "leaf.tick()", &["leaf"][..]),
        (
            "diamond",
            "left.tick() + right.tick() - 42",
            &["left", "right"][..],
        ),
    ] {
        let bindings = dependencies.iter().map(|dep| {
            format!(r#"("{dep}", Path(package: "fixture.test/{dep}", major: 1, path: "../{dep}", authority: []))"#)
        }).collect::<Vec<_>>().join(", ");
        let mut source = format!("pub fn tick() -> u64 {{ {body} }}\n");
        if name == "leaf" {
            writeln!(source, "// {}", "x".repeat(2048)).unwrap();
        }
        law.library(
            &format!("work/{name}"),
            &format!("fixture.test/{name}"),
            "1.0.0",
            &source,
            &format!("dependencies: [{bindings}],"),
        );
    }
}

fn check_guest(name: &str, bytes: &[u8], source: &str, assertion: &str, test_body: &mut String) {
    let site = format!("{name}.hirsel");
    writeln!(
        test_body,
        r#"
    match guest_compile(c, {}, {site:?}, {name:?}, {source:?}) {{
        {assertion},
        Error(Refused(Unavailable(reason))) => fail(take reason),
        Error(Refused(Internal(reason))) => fail(take reason),
        _ => fail("unexpected {name} compilation result")
    }}
"#,
        literal(bytes)
    )
    .unwrap();
}

fn check_serving_archive(law: &PackageLaw) {
    use hirsel_core_driver::code_admission::{
        NativeSemantics, admit_local, limits::control_limits,
    };
    use hirsel_core_driver::{Link, NativeOptions, code_store::CodeStore};
    use hirsel_core_ir::release_recipe::{Role, Serve};
    use hirsel_pkg::installed::InstalledPackages;
    use std::path::Path;
    use std::process::Command;

    law.manifest(
        "place",
        "fixture.test/placed",
        "1.0.0",
        r#"
        sources: [("main.hirsel", "main")],
        dependencies: [
            ("runner", Toolchain(package: "runner", major: 1, authority: [])),
            ("store", Toolchain(package: "store", major: 1, authority: [])),
        ],"#,
    );
    law.write(
        "place/main.hirsel",
        r#"
fn register(mut r: runner.Registry[(), ()]) -> Result[(), runner.RegisterError] { Ok(()) }
fn schema(mut d: store.Declare) -> Result[(), store.Error] { Ok(()) }
fn serve(_clock: Clock) -> Result[(), Exit] { Ok(()) }
pub fn main(clock: Clock) -> Result[(), Exit] {
    let Some(factory) = runner.launch_factory(clock, code.describe(register), code.describe(schema),
        code.describe(serve))? else { return Ok(()) }
    let start = code.callable(factory)
    start(clock)
}"#,
    );
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let packages = workspace.join(std::env::var_os("HIRSEL_PLACE_TEST_PACKAGES").unwrap());
    let install = law.path("install");
    PackageLaw::pass(law.tool(&["std-product", "--install", install.to_str().unwrap()]));
    let installed_packages = install.join("core-packages");
    for file in fs::read_dir(&packages).unwrap() {
        let file = file.unwrap();
        fs::copy(file.path(), installed_packages.join(file.file_name())).unwrap();
    }
    let args = law.request_args(&["pack", "place", "--output", "place.hpkg"], "fixtures");
    let mut pack = Command::new(install.join("hirsel"));
    pack.args(args)
        .current_dir(law.dir.path())
        .env("XDG_CACHE_HOME", law.path("cache"));
    PackageLaw::pass(capture(pack));
    PackageLaw::pass(prepare(law, "place.hpkg", "place.closure", "8192", "1"));
    assert_eq!(
        fs::read(law.path("place.hpkg")).unwrap(),
        fs::read(law.path("place.closure")).unwrap()
    );
    let options = NativeOptions::development(
        hirsel_compiler_id::IDENTITY,
        hirsel_core_driver::reachability::default_target()
            .triple()
            .to_owned(),
        workspace.join(std::env::var_os("HIRSEL_CORE_RT_ARCHIVE").unwrap()),
        Link::Driver("clang".into()),
        law.path("program"),
        law.path("cas"),
    );
    let publish = |name: &str| {
        let archive = PackageArchive::open(&law.path(name), false).unwrap();
        let app =
            PackageDir::from_archive(&archive, || Ok(Some(InstalledPackages(packages.clone()))))
                .unwrap();
        let request = CheckRequest::from_app(
            app,
            Some(&law.libraries),
            &law.path(&format!("{name}-check")),
        )
        .unwrap();
        let entry = request.entry.clone().unwrap();
        let product = Driver::new(hirsel_compiler_id::IDENTITY)
            .check(request, &mut Meter::new(false))
            .unwrap();
        assert!(product.accepted(), "{:?}", product.diagnostics);
        let reached = product.reachable_recipe(&entry, &options).unwrap();
        let store = CodeStore::new(law.path(&format!("{name}-objects")));
        let release = product
            .publish_release(&entry, &reached, &options, &store, 65536)
            .unwrap();
        let verified = admit_local(
            hirsel_compiler_id::IDENTITY,
            &store,
            release.root(),
            &control_limits(),
            &NativeSemantics,
        )
        .unwrap();
        let export = verified
            .recipe()
            .exports
            .iter()
            .find(|export| export.is_serve())
            .unwrap();
        let Role::Serve(Serve::Place(binding)) = &export.role else {
            panic!("archive lost its Place binding")
        };
        (export.identity.clone(), binding.clone())
    };
    assert_eq!(publish("place.hpkg"), publish("place.closure"));
}

#[test]
fn verified_archive_is_the_guest_compiler_closure() {
    let law = PackageLaw::new();
    check_serving_archive(&law);
    graph(&law);
    for name in ["leaf", "chain", "diamond"] {
        law.fixture(&format!("work/{name}"), &format!("{name}.hpkg"));
    }
    let chain = PackageArchive::open(&law.path("chain.hpkg"), false).unwrap();
    let leaf = PackageArchive::open(&law.path("leaf.hpkg"), false)
        .unwrap()
        .head;
    let diamond = PackageArchive::open(&law.path("diamond.hpkg"), false).unwrap();
    let source =
        |name| fs::read_to_string(law.path(&format!("work/{name}/{name}.hirsel"))).unwrap();
    let sources = [source("leaf"), source("chain"), source("diamond")];
    fs::remove_dir_all(law.path("fixtures")).unwrap();
    fs::remove_dir_all(law.path("work")).unwrap();

    let mut guest = String::from(
        r#"fn guest_compile(c: Compiler, take archive: Bytes, take path: String, take module: String,
    take text: String) -> Result[compiler.ExportRef[fn() -> u64], compiler.CompileError] waits {
    let k = compiler.closure(c, archive)?
    let abi: compiler.ExportAbi[fn() -> u64] = compiler.export_abi()
    let mut sources: List[compiler.Source] = list.new()
    list.push(mut sources, compiler.Source(path: take path, text: take text))
    compiler.compile_module(k, compiler.Guest(sources: take sources, module: take module,
        export: "tick", source_limit: 8192), abi)
}

pub fn main(c: Compiler) -> Result[(), Exit] waits {
"#,
    );
    guest.push_str("    let abi: compiler.ExportAbi[fn() -> u64] = compiler.export_abi()\n");
    let mut driver = Driver::new(hirsel_compiler_id::IDENTITY);
    let module_target = HOST_TARGET.admits(OutputKind::Module);
    for ((name, expected), source) in [
        ("leaf", &[][..]),
        ("chain", &["leaf", "left"][..]),
        ("diamond", &["leaf", "left", "right"][..]),
    ]
    .into_iter()
    .zip(sources)
    {
        let archive = format!("{name}.hpkg");
        let prepared = format!("{name}.closure");
        PackageLaw::pass(prepare(&law, &archive, &prepared, "8192", "4"));
        let closed = PackageArchive::open(&law.path(&archive), false).unwrap();
        let app = PackageDir::from_archive(&closed, || Ok(None)).unwrap();
        let mut names = app
            .dependencies
            .iter()
            .map(|package| package.package.name.strip_prefix("fixture.test/").unwrap())
            .collect::<Vec<_>>();
        names.sort_unstable();
        assert_eq!(names, expected);
        let selection = ExportSelection::plain(
            DefPath::from_full(&format!("fixture.test/{name}@1/{name}/tick")).unwrap(),
        );
        let mut request = CheckRequest::from_app(app, None, &law.path("reader-store")).unwrap();
        request.entry = None;
        let product = driver
            .check_pack_exports(
                request,
                std::slice::from_ref(&selection),
                &mut Meter::new(false),
            )
            .unwrap();
        assert!(product.accepted(), "{:?}", product.diagnostics);
        let identity = product
            .pack_exports
            .get(&selection)
            .unwrap()
            .entry_identity
            .0;
        let bytes = fs::read(law.path(prepared.as_str())).unwrap();
        assert_eq!(bytes, fs::read(law.path(archive.as_str())).unwrap());
        let assertion = match module_target {
            Ok(()) => format!(
                r#"
        Ok(compiled) => {{
            let expected: Inline[u8, 32] = {identity:?}
            for i in 0u64 .. 32 {{
                if compiled.entry[i] != expected[i] {{ fail("archive export identity") }}
            }}
        }},
        Error(Diagnostics(report)) => fail(clone(report.rows[0u64].message))"#,
            ),
            Err(expected) => format!(
                "Error(Refused(Unsupported(reason))) => {{\n\
                 if reason != {expected:?} {{ fail(take reason) }}\n\
                 }}"
            ),
        };
        check_guest(name, &bytes, &source, &assertion, &mut guest);
    }

    let frames = |archive: &PackageArchive| {
        archive
            .entries
            .iter()
            .map(|(root, lib)| (root.0, package_frame(&lib.encoded)))
            .collect::<Vec<_>>()
    };
    let bundle = |head, rows: &[([u8; 32], Vec<u8>)]| {
        let refs = rows
            .iter()
            .map(|(root, bytes)| (*root, bytes.as_slice()))
            .collect::<Vec<_>>();
        package_frames(head, &refs)
    };
    let mut missing = frames(&chain);
    missing.retain(|(root, _)| *root != leaf.0);
    let mut damaged = frames(&chain);
    let mut damaged_leaf = chain.entries[&leaf].encoded.to_vec();
    *damaged_leaf.last_mut().unwrap() ^= 1;
    damaged
        .iter_mut()
        .find(|(root, _)| *root == leaf.0)
        .unwrap()
        .1 = package_frame(&damaged_leaf);
    let mut extra = frames(&diamond);
    extra.push((
        chain.head.0,
        package_frame(&chain.entries[&chain.head].encoded),
    ));
    let corrupt = format!(
        "closure key {leaf} does not match computed {}",
        Root::of(&damaged_leaf)
    );
    let extra_reason = format!("closure holds {}, which nothing in it binds", chain.head);
    let missing_reason =
        format!("closure lacks {leaf}, which fixture.test/left@1 binds as fixture.test/leaf@1");
    for (name, archive, reason) in [
        (
            "chain",
            bundle(chain.head.0, &missing),
            missing_reason.as_str(),
        ),
        ("chain", bundle(chain.head.0, &damaged), corrupt.as_str()),
        (
            "diamond",
            bundle(diamond.head.0, &extra),
            extra_reason.as_str(),
        ),
    ] {
        law.write("bad.hpkg", &archive);
        let (status, _, stderr) = prepare(&law, "bad.hpkg", "candidate", "8192", "5");
        assert_eq!(status, Some(2), "{stderr}");
        assert!(stderr.contains(reason), "{stderr}");
        assert!(!law.path("candidate").exists());
        check_guest(
            name,
            &archive,
            "not a source program",
            &format!(
                r#"Error(Diagnostics(report)) => {{
                if report.rows[0u64].message != {reason:?} {{ fail(clone(report.rows[0u64].message)) }}
                if report.rows[0u64].rule != "PACK-3" || report.rows[0u64].at.line != 0 {{
                    fail("archive refusal row")
                }}
            }}"#
            ),
            &mut guest,
        );
    }

    let compressed = fs::metadata(law.path("diamond.hpkg"))
        .unwrap()
        .len()
        .to_string();
    for (bytes, packages, why) in [
        ("1", "4", "over the limit of 1 bytes"),
        (&compressed, "4", "entries inflate past"),
        ("8192", "3", "over the limit of 3 packages"),
    ] {
        let (status, _, stderr) = prepare(&law, "diamond.hpkg", "candidate", bytes, packages);
        assert_eq!(status, Some(2), "{stderr}");
        assert!(stderr.contains(why), "{stderr}");
        assert!(!law.path("candidate").exists());
    }
    let (status, _, stderr) = prepare(&law, "bad.hpkg", "chain.closure", "8192", "5");
    assert_eq!(status, Some(2), "{stderr}");
    assert!(stderr.contains(&extra_reason), "{stderr}");
    assert_eq!(
        fs::read(law.path("chain.closure")).unwrap(),
        fs::read(law.path("chain.hpkg")).unwrap()
    );
    let source = "x".repeat(6500);
    // The request frame (compiler.hirsel `guest_request`): the 32-byte signature,
    // then the spelling, module and export, a source count, and one source's path
    // and text, each text after an eight-byte length. The archive gets the rest.
    let limit = 8192
        - 32
        - (8 + "fn()->u64".len())
        - (8 + "diamond".len())
        - (8 + "tick".len())
        - 8
        - (8 + "diamond.hirsel".len())
        - (8 + source.len());
    let leaf_index = diamond
        .entries
        .keys()
        .position(|root| *root == leaf)
        .unwrap();
    let reason = format!("bad compressed entry {leaf_index}: entries inflate past {limit} bytes");
    check_guest(
        "diamond",
        &fs::read(law.path("diamond.closure")).unwrap(),
        &source,
        &format!(
            "Error(Diagnostics(report)) => {{ if report.rows[0u64].message != {reason:?} || report.rows[0u64].rule != \"PACK-3\" {{ fail(clone(report.rows[0u64].message)) }} }}"
        ),
        &mut guest,
    );
    guest.push_str(r#"
    let mut oversized: Bytes = list.with_capacity(8192)
    list.fill(mut oversized, 8192, 0u8)
    // The archive fits raw_bytes alone; the framed request around it does not.
    let Ok(k) = compiler.closure(c, take oversized) else { fail("raw_bytes archive refused") }
    let Error(Refused(Limit(Input))) = compiler.compile_module(k, compiler.Guest(sources: list.new(),
        module: "diamond", export: "tick", source_limit: 4096), abi) else {
        fail("oversized archive reached compilation")
    }
    Ok(())
}
"#);
    law.manifest("guest", "local/guest", "1.0.0",
        r#"sources: [("main.hirsel", "main")], dependencies: [], program: Some(Program(grants: Some([Compiler])))"#,
    );
    law.write("guest/main.hirsel", guest);
    PackageLaw::pass(law.run(&[
        "run",
        "guest",
        "--source-core",
        "--backend",
        "cranelift",
        "--set",
        "host.registry.check.raw_bytes=8192",
    ]));
    law.empty_store();
}
