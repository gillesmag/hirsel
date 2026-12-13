fn package_image_row(name: &str, root: &str, ceiling: &str) -> (String, String) {
    let row = format!(
        r#"("{name}", Published(package: "fixture.test/{name}", major: 1, root: "{root}", locator: Archive("{name}.hpkg"), authority: [{ceiling}]))"#
    );
    (name.to_owned(), row)
}

fn package_image_rows(law: &PackageLaw, ceiling: &str) -> Vec<(String, String)> {
    law.library(
        "lower",
        "fixture.test/lower",
        "1.0.0",
        r#"
pub type Pair[I: integer] {
    left: I,
    right: I
}
pub fn sum[I: integer](p: Pair[I]) -> I { p.left + p.right }
pub fn base() -> u64 { 40u64 }
pub const STEP: u64 = 2
pub fn now(c: Clock) -> u64 { host.wall_ms(c) }
fn hidden() -> u64 { 1u64 }
"#,
        "",
    );
    let lower = law.fixture("lower", "lower.hpkg");
    let lower = package_image_row("lower", lower.split_whitespace().last().unwrap(), "Clock");
    law.library(
        "upper",
        "fixture.test/upper",
        "1.0.0",
        r#"
pub const TWICE: u64 = lower.STEP + lower.STEP
pub const OWN: u64 = 5
pub fn answer() -> u64 { lower.sum(lower.Pair(left: lower.base(), right: lower.STEP)) }
pub fn doubled[I: integer](x: I) -> I { lower.sum(lower.Pair(left: x, right: x)) }
pub fn stamp(c: Clock) -> u64 { lower.now(c) }
"#,
        &format!("dependencies: [{}],", lower.1),
    );
    law.write(
        "upper/lower.hpkg",
        std::fs::read(law.path("lower.hpkg")).unwrap(),
    );
    let upper = law.fixture("upper", "upper.hpkg");
    let upper = upper.lines().next().unwrap();
    let upper = package_image_row("upper", upper.split_whitespace().last().unwrap(), ceiling);
    vec![lower, upper]
}

fn package_image_app(law: &PackageLaw, dir: &str, main: &str, rows: &[(String, String)]) {
    let rows: Vec<_> = rows.iter().map(|(_, row)| row.as_str()).collect();
    law.app(dir, &format!("dependencies: [{}],", rows.join(", ")));
    law.write(&format!("{dir}/main.hirsel"), main);
    for name in ["lower", "upper", "extra"] {
        if let Ok(bytes) = std::fs::read(law.path(&format!("{name}.hpkg"))) {
            law.write(&format!("{dir}/{name}.hpkg"), bytes);
        }
    }
}

fn package_image_chain(law: &PackageLaw, main: &str, ceiling: &str) {
    package_image_app(law, "app", main, &package_image_rows(law, ceiling));
}

type ImageFiles = std::collections::BTreeMap<std::path::PathBuf, Vec<u8>>;
type Images = std::collections::BTreeMap<String, ImageFiles>;

fn package_images(law: &PackageLaw) -> Images {
    package_images_in(&law.path("cache/hirsel/store/images"))
}
fn package_images_in(images: &std::path::Path) -> Images {
    fn files(root: &std::path::Path, dir: &std::path::Path, out: &mut ImageFiles) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                files(root, &path, out);
            } else {
                let bytes = std::fs::read(&path).unwrap();
                out.insert(path.strip_prefix(root).unwrap().to_owned(), bytes);
            }
        }
    }
    std::fs::read_dir(images)
        .unwrap()
        .map(|entry| {
            let path = entry.unwrap().path();
            let mut bytes = ImageFiles::new();
            files(&path, &path, &mut bytes);
            (
                path.file_name().unwrap().to_str().unwrap().to_owned(),
                bytes,
            )
        })
        .collect()
}

#[test]
fn package_l45_a_second_workspace_checks_no_dependency_body() {
    let law = PackageLaw::new();
    let rows = package_image_rows(&law, "Clock");
    let main = |answer: u64| {
        format!(
            "pub fn main() -> Result[(), Exit] {{ if upper.answer() == {answer}u64 {{ Ok(()) }} else {{ Error(Exit(status: 3u8)) }} }}\n"
        )
    };
    package_image_app(&law, "first", &main(42), &rows);
    package_image_app(&law, "second", &main(41), &rows);
    let body_keys = |app: &str| {
        PackageLaw::pass(law.run(&["check", app, "--metrics", "metrics.json"]));
        let metrics: serde_json::Value =
            serde_json::from_slice(&std::fs::read(law.path("metrics.json")).unwrap()).unwrap();
        assert_eq!(metrics["image_selection"], "image used: package images");
        metrics["counters"]["body_keys"].as_u64().unwrap()
    };
    body_keys("first");
    std::fs::remove_dir_all(law.path("cache/hirsel/store/packs")).unwrap();
    assert_eq!(body_keys("second"), 1);
}

#[test]
fn package_l48_a_name_outside_the_bindings_never_changes_an_image() {
    let main = "pub fn main() -> Result[(), Exit] { if upper.answer() == 42u64 { Ok(()) } else { Error(Exit(status: 3u8)) } }\n";
    let images = |extra: bool| {
        let law = PackageLaw::new();
        let mut rows = package_image_rows(&law, "Clock");
        if extra {
            law.library(
                "extra",
                "fixture.test/extra",
                "1.0.0",
                "pub fn base() -> u64 { 1u64 }\npub fn sum(x: u64) -> u64 { x }\n",
                "",
            );
            let packed = law.fixture("extra", "extra.hpkg");
            rows.push(package_image_row(
                "extra",
                packed.split_whitespace().last().unwrap(),
                "",
            ));
        }
        package_image_app(&law, "app", main, &rows);
        PackageLaw::pass(law.run(&["check", "app"]));
        package_images(&law)
    };
    let alone = images(false);
    let beside = images(true);
    assert!(!alone.is_empty());
    for (key, files) in &alone {
        assert_eq!(beside.get(key), Some(files), "image {key}");
    }
}

include!("package_image_parallel_native.rs");

#[test]
fn package_l47_composed_and_source_checks_agree() {
    let accepted = r#"
pub fn main() -> Result[(), Exit] {
    let wide = upper.doubled(4u16)
    let narrow = lower.sum(lower.Pair(left: 1u8, right: 2u8))
    if upper.answer() == 42u64 && wide == 8u16 && narrow == 3u8 && upper.TWICE + upper.OWN == 9u64 { Ok(()) } else { Error(Exit(status: 3u8)) }
}
pub fn stamp(c: Clock) -> u64 { upper.stamp(c) }
"#;
    let refused = r#"
pub fn main() -> Result[(), Exit] {
    let narrow: u8 = upper.answer()
    let hidden = lower.hidden()
    let float = upper.doubled(1.5f32)
    let pair = lower.Pair(left: 1u8, right: 2u16)
    Ok(())
}
"#;
    let run = |main: &str, ceiling: &str, arguments: &[&str], source: bool| {
        let law = PackageLaw::new();
        package_image_chain(&law, main, ceiling);
        let mut arguments = arguments.to_vec();
        if source {
            arguments.push("--source-core");
        } else if arguments[0] == "check" {
            arguments.extend(["--metrics", "metrics.json"]);
        }
        let reply = law.run(&arguments);
        if !source && arguments[0] == "check" && reply.0 == Some(0) {
            let metrics: serde_json::Value =
                serde_json::from_slice(&std::fs::read(law.path("metrics.json")).unwrap()).unwrap();
            assert_eq!(
                metrics["image_selection"], "image used: package images",
                "{reply:?}"
            );
        }
        reply
    };
    let agree = |main: &str, ceiling: &str, arguments: &[&str]| {
        let composed = run(main, ceiling, arguments, false);
        let source = run(main, ceiling, arguments, true);
        if arguments[0] != "check" {
            assert_eq!(composed.1, source.1);
        }
        assert_eq!((composed.0, &composed.2), (source.0, &source.2));
        composed
    };
    PackageLaw::pass(agree(accepted, "Clock", &["check", "app"]));
    let recipe = PackageLaw::pass(agree(
        accepted,
        "Clock",
        &["build", "--emit", "recipe", "app"],
    ));
    assert!(!recipe.is_empty());
    let (status, stdout, stderr) = agree(refused, "Clock", &["check", "app"]);
    assert_ne!(status, Some(0), "{stdout}\n{stderr}");
    let (status, stdout, stderr) = agree(accepted, "", &["check", "app"]);
    assert_ne!(status, Some(0), "{stdout}\n{stderr}");
    assert!(
        stderr.contains("fixture.test/upper@1 reaches Clock"),
        "{stdout}\n{stderr}"
    );
}

#[test]
fn package_l50_only_trusted_checkers_supply_package_images() {
    use hirsel_core_net::key_wrap;
    use std::collections::BTreeSet;
    let law = PackageLaw::new();
    let rows = package_image_rows(&law, "Clock");
    package_image_app(
        &law,
        "app",
        "pub fn main() -> Result[(), Exit] { if upper.answer() == 42u64 { Ok(()) } else { Error(Exit(status: 3u8)) } }\n",
        &rows,
    );
    package_image_app(
        &law,
        "low",
        "pub fn main() -> Result[(), Exit] { if lower.base() == 40u64 { Ok(()) } else { Error(Exit(status: 3u8)) } }\n",
        &rows[..1],
    );
    let mut builders = vec![];
    for name in ["p1", "p2"] {
        let pkcs8 = key_wrap::ed25519_generate();
        law.write(&format!("{name}.pk8"), &pkcs8);
        builders.push(hirsel_core_ids::hex::encode(
            &key_wrap::ed25519_public(&pkcs8).unwrap(),
        ));
    }
    let (p1, p2) = (builders[0].as_str(), builders[1].as_str());
    let configure = |name: &str,
                     endpoint: &str,
                     trusted: &[&str],
                     checkers: &[&str],
                     signer: bool| {
        let list = |keys: &[&str]| {
            keys.iter()
                .map(|key| format!("{key:?}"))
                .collect::<Vec<_>>()
                .join(", ")
        };
        let signer = match signer {
            true => format!("Some({:?})", law.path(&format!("{name}.pk8"))),
            false => "None".into(),
        };
        law.write(
            &format!("{name}/config/hirsel/config.hcfg"),
            format!(
                "user_v1.Config(routes: [], cache: Some(Remote(url: \"file://{}\", trusted: [{}], trusted_checkers: [{}], trusted_testers: [], verdict_epochs: [], signing_key: {signer}, settings: Some(RemoteSettings(record_bytes: Some(16777216), blob_bytes: Some(268435456), work_bytes: Some(1073741824))))))",
                law.path(endpoint).display(),
                list(trusted),
                list(checkers),
            ),
        );
    };
    let request = |name: &str, args: &[&str]| {
        let mut command = law.command(args, "packages");
        command
            .env("XDG_CACHE_HOME", law.path(&format!("{name}/cache")))
            .env("XDG_CONFIG_HOME", law.path(&format!("{name}/config")));
        PackageLaw::pass(PackageLaw::output(command));
    };
    let build = |name: &str, app: &str| {
        let program = law.path(&format!("{name}/program"));
        request(name, &["build", app, "-o", program.to_str().unwrap()]);
    };
    let images = |name: &str| {
        let (mut own, mut received) = (BTreeSet::new(), BTreeSet::new());
        let images = law.path(&format!("{name}/cache/hirsel/store/images"));
        for entry in std::fs::read_dir(images).into_iter().flatten() {
            let entry = entry.unwrap();
            let file = entry.file_name().into_string().unwrap();
            if file != "received" {
                own.insert(file);
                continue;
            }
            for builders in std::fs::read_dir(entry.path()).unwrap() {
                let builders = builders.unwrap();
                if builders.file_name().len() != 64 || !builders.path().is_dir() {
                    continue;
                }
                for image in std::fs::read_dir(builders.path()).unwrap() {
                    received.insert(image.unwrap().file_name().into_string().unwrap());
                }
            }
        }
        (own, received)
    };
    configure("p1", "endpoint", &[], &[], true);
    build("p1", "low");
    let (own, _) = images("p1");
    assert_eq!(own.len(), 1, "{own:?}");
    let lower = own.into_iter().next().unwrap();
    configure("p2", "endpoint", &[], &[p1], true);
    build("p2", "app");
    let (own, received) = images("p2");
    assert!(
        own.is_empty() && received.contains(&lower),
        "{own:?} {received:?}"
    );
    let upper = received.iter().find(|key| **key != lower).unwrap().clone();
    let both: BTreeSet<String> = [lower.clone(), upper.clone()].into();
    let page = package_images_in(&law.path("p1/cache/hirsel/store/images"))[&lower]
        .values()
        .max_by_key(|bytes| bytes.len())
        .map(|bytes| {
            use sha2::{Digest, Sha256};
            <[u8; 32]>::from(Sha256::digest(bytes))
        })
        .unwrap();
    let copy = |from: &std::path::Path, to: &std::path::Path| {
        assert!(
            std::process::Command::new("cp")
                .arg("-R")
                .arg(from)
                .arg(to)
                .status()
                .unwrap()
                .success()
        );
    };
    copy(&law.path("endpoint"), &law.path("damaged"));
    let public =
        hirsel_core_net::key_wrap::ed25519_public(&std::fs::read(law.path("p1.pk8")).unwrap())
            .unwrap();
    let mut damaged = false;
    for file in std::fs::read_dir(law.path("damaged/m/p")).unwrap() {
        let path = file.unwrap().path();
        let mut bytes = std::fs::read(&path).unwrap();
        let Ok(pack) = crate::store::hpack::Pack::signed(
            bytes.clone(),
            &[crate::store::hpack::Verifier::Ed25519(&public)],
        ) else {
            continue;
        };
        if let Some(at) = pack.find(crate::store::kind::BLOB, &page, |_| true) {
            bytes[pack.row(at).offset as usize] ^= 1;
            std::fs::write(path, bytes).unwrap();
            damaged = true;
        }
    }
    assert!(damaged, "builder's signed pack held the checked page");
    let none = BTreeSet::new();
    let mut failures = vec![];
    let mut expect = |case: &str, name: &str, received: &BTreeSet<String>| {
        let seen = images(name);
        let own: BTreeSet<String> = both.difference(received).cloned().collect();
        if (&seen.0, &seen.1) != (&own, received) {
            failures.push(format!(
                "{case}: checked {:?} and received {:?}, expected {own:?} and {received:?}",
                seen.0, seen.1
            ));
        }
    };
    for (case, endpoint, trusted, checkers, received) in [
        (
            "an image signed by a trusted key alone",
            "endpoint",
            &[p1, p2][..],
            &[][..],
            &none,
        ),
        (
            "an image with an untrusted contributor",
            "endpoint",
            &[],
            &[p2],
            &none,
        ),
        ("a page with a bad digest", "damaged", &[], &[p1], &none),
        (
            "every builder a trusted checker",
            "endpoint",
            &[],
            &[p1, p2],
            &both,
        ),
    ] {
        let name = format!("case-{}", case.replace(' ', "-"));
        configure(&name, endpoint, trusted, checkers, false);
        build(&name, "app");
        expect(case, &name, received);
    }
    configure("withdrawn", "endpoint", &[], &[p1], false);
    build("withdrawn", "app");
    expect("received from a checker", "withdrawn", &both);
    configure("withdrawn", "endpoint", &[p1], &[], false);
    build("withdrawn", "app");
    let (own, _) = images("withdrawn");
    if own != both {
        failures.push(format!(
            "removing a checker withdraws its image and one derived from it: checked {own:?}"
        ));
    }
    let platform = "case-every-builder-a-trusted-checker";
    let reader =
        crate::store::Store::cas(&law.path(&format!("{platform}/cache/hirsel/store"))).unwrap();
    let origin = builder_id(public);
    let checker_rows = reader.clone().origin(origin);
    let key = ContentHash(
        hirsel_core_ids::hex::decode(&lower)
            .unwrap()
            .try_into()
            .unwrap(),
    );
    assert!(
        reader.get(key).unwrap().is_none() && !reader.has_blob(ContentHash(page)).unwrap(),
        "a received package image escaped its checker's origin"
    );
    assert!(
        checker_rows.get(key).unwrap().is_some()
            && checker_rows.has_blob(ContentHash(page)).unwrap(),
        "checked record and page must both be retained under their signer"
    );
    request(platform, &["check", "app"]);
    let (own, _) = images(platform);
    if own != both {
        failures.push(format!(
            "a check given a remote read a received image: checked {own:?}"
        ));
    }
    assert!(failures.is_empty(), "{failures:#?}");

    build("p1", "app");
    configure("repair", "endpoint", &[], &[p1], false);
    build("repair", "app");
    assert_eq!(images("repair"), (BTreeSet::new(), both));
    assert_package_image_repair(&law, &upper, || build("repair", "app"));
}

fn installed_compiler(law: &PackageLaw) -> std::path::PathBuf {
    copy_installed_compiler(law.path("install"))
}

fn copy_installed_compiler(install: std::path::PathBuf) -> std::path::PathBuf {
    let seed = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(std::env::var_os("HIRSEL_PLACE_TEST_INSTALL").expect("test installation"))
        .canonicalize()
        .unwrap();
    let copied = std::process::Command::new("/bin/sh")
        .args([
            "-c",
            "mkdir -p \"$2\" && cp -R \"$1\"/. \"$2\" && chmod -R u+w \"$2\"",
            "install",
        ])
        .args([&seed, &install])
        .status()
        .unwrap();
    assert!(copied.success());
    install.join("hirsel")
}

#[test]
fn package_l57_an_installed_toolchain_reads_its_shipped_images() {
    let law = PackageLaw::new();
    let compiler = installed_compiler(&law);
    law.manifest(
        "app",
        "local/app",
        "1.0.0",
        r#"sources: [("main.hirsel", "main")],
        dependencies: [("store", Toolchain(package: "store", major: 1, authority: []))],"#,
    );
    law.write(
        "app/main.hirsel",
        "fn schema(mut d: store.Declare) -> Result[(), store.Error] { Ok(()) }\n\
         pub fn main() -> Result[(), Exit] { Ok(()) }\n",
    );
    let checked = std::process::Command::new(&compiler)
        .args(["check", "app", "--metrics", "metrics.json", "--store"])
        .arg(law.path("compiler-store"))
        .current_dir(law.dir.path())
        .env("XDG_CACHE_HOME", law.path("cache"))
        .output()
        .unwrap();
    assert!(
        checked.status.success(),
        "{}",
        String::from_utf8_lossy(&checked.stderr)
    );
    let metrics: serde_json::Value =
        serde_json::from_slice(&std::fs::read(law.path("metrics.json")).unwrap()).unwrap();
    assert_eq!(metrics["image_selection"], "image used: package images");
    assert_eq!(metrics["counters"]["body_keys"], 2);
}

#[test]
fn package_l58_non_test_requests_compose_shipped_package_images() {
    let law = PackageLaw::new();
    let compiler = installed_compiler(&law);
    law.manifest(
        "app",
        "local/app",
        "1.0.0",
        r#"sources: [("main.hirsel", "main")],
        dependencies: [("store", Toolchain(package: "store", major: 1, authority: []))],"#,
    );
    law.write(
        "app/main.hirsel",
        "fn schema(mut d: store.Declare) -> Result[(), store.Error] { Ok(()) }\n\
         pub fn main() -> Result[(), Exit] { Ok(()) }\n",
    );
    let recipe = std::process::Command::new(&compiler)
        .args([
            "build",
            "app",
            "--emit",
            "recipe",
            "--code-store",
            law.path("code-store").to_str().unwrap(),
            "--metrics",
            "recipe-metrics.json",
            "--store",
            law.path("compiler-store").to_str().unwrap(),
        ])
        .current_dir(law.dir.path())
        .env("XDG_CACHE_HOME", law.path("cache"))
        .output()
        .unwrap();
    assert!(
        recipe.status.success(),
        "{}",
        String::from_utf8_lossy(&recipe.stderr)
    );
    let metrics: serde_json::Value =
        serde_json::from_slice(&std::fs::read(law.path("recipe-metrics.json")).unwrap()).unwrap();
    assert_eq!(metrics["image_selection"], "image used: package images");
    assert_eq!(metrics["counters"]["body_keys"], 2);

    let lib = law.path("trimmed-core");
    let (_, image) = crate::Driver::new(hirsel_compiler_id::IDENTITY)
        .produce_image(
            crate::CheckRequest::library_request(Some(&law.libraries), &lib).unwrap(),
            &mut crate::Meter::new(false),
        )
        .unwrap();
    let image = image.expect("produced core image");
    let image_store = crate::store::Store::image(&image.store_root()).unwrap();
    assert_eq!(
        image_store
            .selection(crate::check_index::SELECTION)
            .unwrap(),
        None,
        "produced image store must not retain program-index check byproducts"
    );
}

struct CheckLibraryHost {
    law: PackageLaw,
    compiler: std::path::PathBuf,
}

impl CheckLibraryHost {
    fn new() -> Self {
        let law = PackageLaw::new();
        let compiler = installed_compiler(&law);
        Self { law, compiler }
    }

    fn pack(&self, name: &str, source: &str, rows: &[&(String, String)]) -> String {
        let law = &self.law;
        let mut dependencies: Vec<&str> = rows.iter().map(|(_, row)| row.as_str()).collect();
        if name == "head" {
            dependencies.push(r#"("std", Toolchain(package: "std", major: 1, authority: []))"#);
        }
        law.library(
            name,
            &format!("fixture.test/{name}"),
            "1.0.0",
            source,
            &format!("dependencies: [{}],", dependencies.join(", ")),
        );
        for (dependency, _) in rows {
            law.write(
                &format!("{name}/{dependency}.hpkg"),
                std::fs::read(law.path(&format!("{dependency}.hpkg"))).unwrap(),
            );
        }
        let packed = law.fixture(name, &format!("{name}.hpkg"));
        let head = packed.lines().next().unwrap();
        head.split_whitespace().last().unwrap().to_owned()
    }

    fn chain(&self, lower: &str) -> [((String, String), String); 2] {
        let root = self.pack("lower", lower, &[]);
        let lower = (package_image_row("lower", &root, ""), root);
        let root = self.pack(
            "upper",
            "pub fn answer() -> u64 { lower.base() + 2u64 }\n",
            &[&lower.0],
        );
        let upper = (package_image_row("upper", &root, ""), root);
        [lower, upper]
    }

    fn check(&self, head: &str, chain: &[((String, String), String); 2]) -> Option<usize> {
        use hirsel_compiler::check_library::{
            CheckLibraryCaps, CheckLibraryRequest, LibraryEntry, WORKER_ARG, wire,
        };
        use std::io::Write as _;
        let law = &self.law;
        let root = |root: &str| {
            crate::ContentHash(
                hirsel_pkg::package_content::Root::parse(root)
                    .expect("a packed root")
                    .0,
            )
        };
        let head = self.pack("head", head, &[&chain[0].0, &chain[1].0]);
        let content = law.encoded(&head);
        let closure: Vec<_> = chain.iter().map(|(_, root)| law.encoded(root)).collect();
        let closure: Vec<_> = chain
            .iter()
            .zip(&closure)
            .map(|((_, entry), content)| LibraryEntry {
                root: root(entry),
                content,
            })
            .collect();
        let mut request = vec![];
        wire::write_wire_request(
            &mut request,
            &CheckLibraryRequest {
                root: root(&head),
                content: &content,
                closure: &closure,
                history: &[],
            },
            CheckLibraryCaps::REGISTRY,
        )
        .unwrap();
        let scratch = tempfile::tempdir_in(law.dir.path()).unwrap();
        let mut worker = std::process::Command::new(&self.compiler)
            .arg(WORKER_ARG)
            .current_dir(scratch.path())
            .env(wire::STORE_ENV, scratch.path().join("store"))
            .env(wire::STAGING_ENV, law.path("host-images"))
            .env(wire::TOOLCHAIN_ENV, self.compiler.parent().unwrap())
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        worker.stdin.take().unwrap().write_all(&request).unwrap();
        let reply = worker.wait_with_output().unwrap();
        let stderr = String::from_utf8(reply.stderr).unwrap();
        match reply.status.code() {
            Some(0) => Some(
                stderr
                    .lines()
                    .find_map(|line| line.strip_prefix(wire::CHECKED_PREFIX))
                    .unwrap_or_else(|| panic!("no checked count: {stderr}"))
                    .parse()
                    .unwrap(),
            ),
            Some(1) => None,
            status => panic!("worker ended {status:?}: {stderr}"),
        }
    }
}

#[test]
fn package_l55_check_library_checks_the_head_over_its_dependencies_images() {
    let host = CheckLibraryHost::new();
    let base = "pub fn base() -> u64 { 40u64 }\n";
    let chain = host.chain(base);
    assert_eq!(
        host.check("pub fn total() -> u64 { upper.answer() }\n", &chain),
        Some(3)
    );
    assert_eq!(
        host.check(
            "pub fn total() -> u64 { upper.answer() + lower.base() }\n",
            &chain
        ),
        Some(1)
    );
    let edited = host.chain(&format!("{base}pub fn extra() -> u64 {{ 2u64 }}\n"));
    assert_ne!(chain[0].1, edited[0].1);
    assert_eq!(
        host.check(
            "pub fn total() -> u64 { upper.answer() + lower.extra() }\n",
            &edited
        ),
        Some(3)
    );
    assert_eq!(
        host.check("pub fn total() -> u64 { lower.base() }\n", &chain),
        Some(1)
    );
}

#[test]
fn package_l56_a_changed_toolchain_never_opens_an_earlier_image() {
    let law = PackageLaw::new();
    let main = "pub fn main() -> Result[(), Exit] { if upper.answer() == 42u64 { Ok(()) } else { Error(Exit(status: 3u8)) } }\n";
    package_image_chain(&law, main, "Clock");
    PackageLaw::pass(law.run(&["check", "app"]));
    let first = package_images(&law);
    let libraries = law.path("libraries");
    for library in ["core", "std"] {
        std::fs::create_dir_all(&libraries).unwrap();
        let copied = std::process::Command::new("/bin/sh")
            .args(["-c", "cp -R \"$1\" \"$2\" && chmod -R u+w \"$2\"", "copy"])
            .arg(law.libraries.join(library))
            .arg(libraries.join(library))
            .status()
            .unwrap();
        assert!(copied.success());
    }
    let edited = libraries.join("core/crc32c.hirsel");
    let mut source = std::fs::read_to_string(&edited).unwrap();
    source.push_str("\npub fn changed_toolchain() -> u64 { 1u64 }\n");
    std::fs::write(&edited, source).unwrap();
    PackageLaw::pass(law.run(&["check", "app", "--libraries", libraries.to_str().unwrap()]));
    let both = package_images(&law);
    assert_eq!(both.len(), first.len() + 2);
    for (key, files) in &first {
        assert_eq!(both.get(key), Some(files), "image {key}");
    }
}

fn package_image_digests(law: &PackageLaw, cache: &str) -> serde_json::Value {
    use sha2::{Digest, Sha256};
    let hex = |bytes: &[u8]| {
        Sha256::digest(bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    };
    let images = package_images_in(&law.path(&format!("{cache}/hirsel/store/images")));
    let mut out = serde_json::Map::new();
    for (key, files) in images {
        let store =
            crate::store::Store::image(&law.path(&format!("{cache}/hirsel/store/images/{key}")))
                .unwrap();
        let root = store.selection("image-root").unwrap().unwrap().to_string();
        let pages: serde_json::Map<_, _> = files
            .iter()
            .map(|(path, bytes)| (path.display().to_string(), hex(bytes).into()))
            .collect();
        out.insert(key, serde_json::json!({ "image": root, "pages": pages }));
    }
    serde_json::Value::Object(out)
}

#[test]
fn package_l49_one_key_gives_equal_bytes_on_every_host() {
    use crate::code_store::ObjectKind;
    let law = PackageLaw::new();
    let mut archives = vec![];
    for target in [
        "x86_64-unknown-linux-gnu",
        "aarch64-unknown-linux-gnu",
        "aarch64-apple-darwin",
    ] {
        let bytes = format!("!<arch>\n{target}\n");
        law.write(&format!("native/{target}.a"), &bytes);
        let pin = ObjectKind::ForeignArchive.hash(bytes.as_bytes());
        archives.push(format!(
            r#"ArchiveFile(target: "{target}", file: "{target}.a", sha256: "{pin}")"#
        ));
    }
    law.manifest(
        "native",
        "fixture.test/native",
        "1.0.0",
        &format!(
            r#"sources: [("api.hirsel", "api"), ("bridge.hirsel", "bridge")], dependencies: [], foreign: Some([("bridge", Native(symbols: "l49_", archives: [{}]))]),"#,
            archives.join(", ")
        ),
    );
    law.write(
        "native/api.hirsel",
        "pub opaque type Api {}\npub fn ping(f: Foreign[Api]) -> u64 { bridge.ping(f) }\n",
    );
    law.write(
        "native/bridge.hirsel",
        "pub fn ping(f: Foreign[api.Api]) -> u64\n",
    );
    let packed = law.fixture("native", "native.hpkg");
    let native = format!(
        r#"("native", Published(package: "fixture.test/native", major: 1, root: "{}", locator: Archive("native.hpkg"), authority: [Foreign]))"#,
        packed.split_whitespace().last().unwrap()
    );
    law.library(
        "lower",
        "fixture.test/lower",
        "1.0.0",
        "pub fn base() -> u64 { 40u64 }\npub fn ping(f: Foreign[native.api.Api]) -> u64 { native.api.ping(f) }\n",
        &format!("dependencies: [{native}],"),
    );
    law.write(
        "lower/native.hpkg",
        std::fs::read(law.path("native.hpkg")).unwrap(),
    );
    let packed = law.fixture("lower", "lower.hpkg");
    let lower = format!(
        r#"("lower", Published(package: "fixture.test/lower", major: 1, root: "{}", locator: Archive("lower.hpkg"), authority: [Foreign]))"#,
        packed
            .lines()
            .next()
            .unwrap()
            .split_whitespace()
            .last()
            .unwrap()
    );
    law.library(
        "upper",
        "fixture.test/upper",
        "1.0.0",
        "pub fn answer() -> u64 { lower.base() + 2u64 }\n",
        &format!("dependencies: [{lower}],"),
    );
    for name in ["native", "lower"] {
        law.write(
            &format!("upper/{name}.hpkg"),
            std::fs::read(law.path(&format!("{name}.hpkg"))).unwrap(),
        );
    }
    let packed = law.fixture("upper", "upper.hpkg");
    let upper = format!(
        r#"("upper", Published(package: "fixture.test/upper", major: 1, root: "{}", locator: Archive("upper.hpkg"), authority: [Foreign]))"#,
        packed
            .lines()
            .next()
            .unwrap()
            .split_whitespace()
            .last()
            .unwrap()
    );
    law.app(
        "app",
        &format!("dependencies: [{upper}, {lower}, {native}],"),
    );
    law.write(
        "app/main.hirsel",
        "pub fn main() -> Result[(), Exit] { if upper.answer() == 42u64 { Ok(()) } else { Error(Exit(status: 3u8)) } }\n",
    );
    for name in ["native", "lower", "upper"] {
        law.write(
            &format!("app/{name}.hpkg"),
            std::fs::read(law.path(&format!("{name}.hpkg"))).unwrap(),
        );
    }
    PackageLaw::pass(law.run(&["check", "app"]));
    let digests = package_image_digests(&law, "cache");
    if let Some(path) = std::env::var_os("HIRSEL_L49_DIGESTS") {
        std::fs::write(path, serde_json::to_vec_pretty(&digests).unwrap()).unwrap();
    }
    let checkout = law.path("elsewhere/deeper/checkout");
    for package in ["core", "std"] {
        copy_tree(&law.libraries.join(package), &checkout.join(package));
    }
    let mut command = law.command(
        &["check", "app", "--libraries", checkout.to_str().unwrap()],
        "packages",
    );
    command.env("XDG_CACHE_HOME", law.path("elsewhere/cache"));
    PackageLaw::pass(PackageLaw::output(command));
    let elsewhere = package_image_digests(&law, "elsewhere/cache");
    assert_eq!(
        elsewhere, digests,
        "a checkout at another path gave other keys or image bytes"
    );
}
