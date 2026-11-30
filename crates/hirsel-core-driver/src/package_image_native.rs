/// A dependency row of an app for the published package `name`, whose
/// archive sits beside the app.
fn package_image_row(name: &str, root: &str, ceiling: &str) -> (String, String) {
    let row = format!(
        r#"("{name}", Published(package: "fixture.test/{name}", major: 1, root: "{root}", locator: Archive("{name}.hpkg"), authority: [{ceiling}]))"#
    );
    (name.to_owned(), row)
}

/// Two published packages, `upper` over `lower`, packed, and an app's rows
/// for both, with `ceiling` as its authority row for `upper`.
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
pub fn answer() -> u64 { lower.sum(lower.Pair(left: lower.base(), right: 2u64)) }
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

/// An app in `dir` with `main` as its source over `rows`.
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

/// Every package image in `law`'s user cache: its key and its files' bytes.
fn package_images(law: &PackageLaw) -> Images {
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
    let images = law.path("cache/hirsel/images");
    std::fs::read_dir(&images)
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

/// L45. A second workspace that selects the same published roots opens their
/// images from the user's store and checks none of their bodies.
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
    // The second workspace keeps a store of its own; only the user's images
    // are shared.
    std::fs::remove_dir_all(law.path("compiler-store")).unwrap();
    // `main` is the one body the second workspace checks.
    assert_eq!(body_keys("second"), 1);
}

/// L48. A published package outside a package's bindings changes neither
/// that package's image key nor its image's bytes.
#[test]
fn package_l48_a_name_outside_the_bindings_never_changes_an_image() {
    let main = "pub fn main() -> Result[(), Exit] { if upper.answer() == 42u64 { Ok(()) } else { Error(Exit(status: 3u8)) } }\n";
    let images = |extra: bool| {
        let law = PackageLaw::new();
        let mut rows = package_image_rows(&law, "Clock");
        if extra {
            // `base` and `sum` are also names of `lower`.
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

/// L47. A request over package images and the same request checked entirely
/// from source report the same diagnostics, sites and authority verdict, and
/// build the same R.
#[test]
fn package_l47_composed_and_source_checks_agree() {
    let accepted = r#"
pub fn main() -> Result[(), Exit] {
    let wide = upper.doubled(4u16)
    let narrow = lower.sum(lower.Pair(left: 1u8, right: 2u8))
    if upper.answer() == 42u64 && wide == 8u16 && narrow == 3u8 { Ok(()) } else { Error(Exit(status: 3u8)) }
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
        // A refused check writes no metrics.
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
        // A check's standard output counts the files and bodies it checked.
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
