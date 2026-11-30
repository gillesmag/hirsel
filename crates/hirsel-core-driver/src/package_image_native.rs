/// Two published packages, `upper` over `lower`, and an app over both with
/// `main` as its source and `ceiling` as its authority row for `upper`.
fn package_image_chain(law: &PackageLaw, main: &str, ceiling: &str) {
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
    let lower = lower.split_whitespace().last().unwrap();
    let binding = |name: &str, root: &str, ceiling: &str| {
        format!(
            r#"("{name}", Published(package: "fixture.test/{name}", major: 1, root: "{root}", locator: Archive("{name}.hpkg"), authority: [{ceiling}]))"#
        )
    };
    law.library(
        "upper",
        "fixture.test/upper",
        "1.0.0",
        r#"
pub fn answer() -> u64 { lower.sum(lower.Pair(left: lower.base(), right: 2u64)) }
pub fn doubled[I: integer](x: I) -> I { lower.sum(lower.Pair(left: x, right: x)) }
pub fn stamp(c: Clock) -> u64 { lower.now(c) }
"#,
        &format!("dependencies: [{}],", binding("lower", lower, "Clock")),
    );
    let archive = |from: &str, to: &str| law.write(to, std::fs::read(law.path(from)).unwrap());
    archive("lower.hpkg", "upper/lower.hpkg");
    let upper = law.fixture("upper", "upper.hpkg");
    let upper = upper.lines().next().unwrap();
    let upper = upper.split_whitespace().last().unwrap();
    law.app(
        "app",
        &format!(
            "dependencies: [{}, {}],",
            binding("lower", lower, "Clock"),
            binding("upper", upper, ceiling)
        ),
    );
    law.write("app/main.hirsel", main);
    archive("lower.hpkg", "app/lower.hpkg");
    archive("upper.hpkg", "app/upper.hpkg");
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
