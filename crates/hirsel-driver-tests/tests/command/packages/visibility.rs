//! PROG-2 across mapped files, workspace edges, published content and checked images.
//! What a dependent may not name is the provider's own refusal cases (PROG-4).
use crate::PackageLaw;

const TYPES: &str = "type Cellar { n: u64 }
pkg type Count = u64
pkg const ONE: Count = 1u64
pkg type Open { n: Count }
pkg opaque type Secret { n: Count }
pkg resource type Ticket { n: u64 } drop(t) {}
pkg type Pick = Left(u64) | Right
fn pkg() -> Count { ONE }
";
const HELPERS: &str = "pkg cold fn secret() -> Secret { Secret(n: Cellar(n: pkg()).n) }
pkg fn amount(s: Secret) -> Count { s.n }
pub fn sample() -> Cellar { Cellar(n: 1) }
";
const SIBLING: &str = "pub fn answer() -> u64 {
    let point = nest.pkg.Open(n: nest.pkg.ONE)
    let choice: nest.pkg.Pick = Left(point.n)
    match choice { Left(n) => n + nest.pkg.amount(nest.pkg.secret()), Right => 0 }
}
pub fn sample_count() -> u64 { nest.pkg.sample().n }
pub fn observe(d: Dir, rx: Receiver[u64]) -> Result[(), IoError] waits { nest.pkg.observe(d, rx) }
";
const PROBE: &str = "pkg fn observe(d: Dir, rx: Receiver[u64]) -> Result[(), IoError] waits { let _ = channel.receive(rx); Ok(()) }\n";
/// Items only the provider's own modules may name; its refusal cases name them from outside.
const HIDDEN: &str = "pkg fn probe_pkg() -> u64 { 3 }\nfn probe_private() -> u64 { 3 }\n";
const PROVIDER: &str = "fixture.test/scope";
const ALIAS: &str =
    "Path(package: \"fixture.test/scope\", major: 1, path: \"../provider\", authority: [])";
const HELPERS_FILE: &str = "workspace/provider/helpers.hirsel";
const READER: &str = "workspace/consumer/reader.hirsel";

/// The column of `needle` in `line`, counted from 1, so the cases' sites are derived
/// from their own text rather than from a check's output.
fn refusal_case(rule: &str, why: &str, line: &str, needle: &str) -> String {
    let column = line.find(needle).unwrap() + 1;
    format!("// expect: refuse {rule} at 3:{column}\n// {why}\n{line}\n")
}

struct Visibility {
    law: PackageLaw,
}

impl Visibility {
    fn new() -> Self {
        let law = PackageLaw::new();
        law.write(
            "workspace/hirsel.hcfg",
            "pkg_v1.Workspace(members: [\"provider\", \"consumer\"])",
        );
        let fixture = Self { law };
        fixture.provider_manifest("");
        fixture.consumer_manifest(ALIAS, "workspace/consumer");
        let law = &fixture.law;
        law.write("workspace/provider/types.hirsel", TYPES);
        law.write(HELPERS_FILE, format!("{HELPERS}{PROBE}{HIDDEN}"));
        law.write("workspace/provider/scope.hirsel", SIBLING);
        law.write(
            "workspace/provider/owner-test.hirsel",
            "pub fn test_helper() -> u64 { secret().n }\n@test\nfn owner() -> Result[(), ()] { if test_helper() == 1 { Ok(()) } else { Error(()) } }\n",
        );
        law.write(
            "workspace/provider/sibling-test.hirsel",
            "@test\nfn sibling() -> Result[(), ()] { if answer() == 2 { Ok(()) } else { Error(()) } }\n",
        );
        for (file, rule, why, line, needle) in [
            (
                "pkg-item",
                "PROG-2",
                "A dependent cannot name a pkg item.",
                "pub fn read() -> u64 { scope.nest.pkg.probe_pkg() }",
                "scope.",
            ),
            (
                "private-item",
                "PROG-2",
                "A dependent cannot name a private item.",
                "pub fn read() -> u64 { scope.nest.pkg.probe_private() }",
                "scope.",
            ),
            (
                "test-item",
                "LANG-7",
                "A dependent never sees the provider's test sources.",
                "pub fn read() -> u64 { scope.nest.pkg.test_helper() }",
                "scope.",
            ),
        ] {
            law.write(
                &format!("workspace/provider/refusals/{file}.hirsel"),
                refusal_case(rule, why, line, needle),
            );
        }
        law.write(
            READER,
            "pub fn accepted() -> u64 { first.answer() + second.answer() }\n",
        );
        fixture
    }

    fn provider_manifest(&self, extra: &str) {
        self.law.write(
            "workspace/provider/hirsel.hcfg",
            format!(
                "pkg_v1.Package(name: \"{PROVIDER}\", version: \"1.0.0\", min_hirsel: \"0.4.4\", charge: ChargeV1, \
                 sources: [(\"types.hirsel\",\"nest.pkg\"), (\"helpers.hirsel\",\"nest.pkg\"), (\"scope.hirsel\",\"scope\")], \
                 dependencies: [], tests: Some(Tests(sources: [(\"owner-test.hirsel\",\"nest.pkg\"), \
                 (\"sibling-test.hirsel\",\"scope\")], grants: [], runs: [], root_limit: Some(67108864), \
                 refusals: Some([\"refusals/pkg-item.hirsel\", \"refusals/private-item.hirsel\", \"refusals/test-item.hirsel\"]))),{extra})"
            ),
        );
    }

    fn consumer_manifest(&self, dependency: &str, directory: &str) {
        let mut bindings = format!("(\"first\",{dependency})");
        if dependency == ALIAS {
            bindings.push_str(&format!(",(\"second\",{dependency})"));
        }
        self.law.write(
            &format!("{directory}/hirsel.hcfg"),
            format!(
                "pkg_v1.Package(name: \"{PROVIDER}\", version: \"2.0.0\", min_hirsel: \"0.4.4\", charge: ChargeV1, \
                 sources: [(\"reader.hirsel\",\"nest.pkg\")], dependencies: [{bindings}])"
            ),
        );
    }

    /// A request from `cwd` with this fixture's package store, libraries and compiler store.
    fn invoke(&self, cwd: &str, args: &[&str]) -> (Option<i32>, String, String) {
        let law = &self.law;
        let mut argv: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
        let path = |name: &str| law.path(name).to_str().unwrap().to_owned();
        argv.extend(["--package-store".into(), path("packages")]);
        let libraries = law.libraries.to_str().unwrap().to_owned();
        match args[0] {
            "inspect" | "check" => argv.extend([
                "--libraries".into(),
                libraries,
                "--store".into(),
                path("checks"),
            ]),
            "pack" => argv.extend(["--libraries".into(), libraries]),
            _ => {}
        }
        let mut command = crate::hirsel(&argv, &law.path(cwd));
        command.env("XDG_CACHE_HOME", law.path("cache"));
        crate::capture(command)
    }

    fn pass(&self, args: &[&str]) -> String {
        PackageLaw::pass(self.invoke("", args))
    }

    fn pass_at(&self, cwd: &str, args: &[&str]) -> String {
        PackageLaw::pass(self.invoke(cwd, args))
    }

    /// The request fails and its output names `error`; the JSON report when one was asked for.
    fn fail(&self, cwd: &str, args: &[&str], error: &str) -> String {
        let (status, stdout, stderr) = self.invoke(cwd, args);
        assert_ne!(status, Some(0), "{args:?}\n{stdout}\n{stderr}");
        let output = format!("{stdout}{stderr}");
        assert!(output.contains(error), "{args:?}\n{output}");
        if args.contains(&"--json") {
            stdout
        } else {
            output
        }
    }

    fn diagnostics(output: &str, rule: &str) -> Vec<serde_json::Value> {
        let report: serde_json::Value = serde_json::from_str(output).unwrap();
        report["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|d| d["rule"] == rule)
            .cloned()
            .collect()
    }

    fn spanned<'a>(source: &'a str, site: &serde_json::Value) -> &'a str {
        let span = &site["span"];
        &source[span["start"].as_u64().unwrap() as usize..span["end"].as_u64().unwrap() as usize]
    }

    fn read(&self, path: &str) -> String {
        std::fs::read_to_string(self.law.path(path)).unwrap()
    }
}

#[test]
fn formatter_keeps_pkg_and_refuses_misplaced_modifiers() {
    let fmt = |source: &str| {
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let mut child = crate::hirsel(&["fmt".to_owned(), "--stdin".to_owned()], dir.path())
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(source.as_bytes())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        (
            output.status.code(),
            String::from_utf8_lossy(&output.stdout).into_owned(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )
    };
    let (status, formatted, stderr) =
        fmt("@compact(u32)\npkg type Point {x:u64}\npkg cold fn pkg()->u64{pkg.member()}");
    assert_eq!(status, Some(0), "{stderr}");
    assert!(
        formatted.contains("pkg cold fn pkg() -> u64"),
        "{formatted}"
    );
    assert!(formatted.contains("pkg.member()"), "{formatted}");
    assert_eq!(fmt(&formatted).1, formatted);
    for invalid in [
        "pkg pub fn f() {}",
        "pub pkg fn f() {}",
        "pkg pkg type T = u64",
        "pkg const _: bool = true",
        "pkg clone(x: u64) -> u64 { x }",
        "pkg opaque fn f() {}",
        "pkg opaque const X: u64 = 1",
        "pkg type T { pkg x: u64 }",
        "pkg type V = pkg V(u64)",
    ] {
        assert_ne!(fmt(invalid).0, Some(0), "{invalid}");
    }
}

#[test]
fn package_visibility_across_workspace_edges() {
    let v = Visibility::new();
    v.pass(&["check", "workspace/consumer", "--source-core"]);
    v.pass(&["check", "workspace/consumer"]);
    // The owner's and sibling's tests pass, and so do the refusal cases that name
    // the provider's pkg, private and test-only items from outside.
    let (status, text, stderr) = v.law.run(&[
        "test",
        "workspace/provider",
        "--json",
        "--test-timeout",
        "300",
    ]);
    assert_eq!(status, Some(0), "{text}\n{stderr}");
    let report = serde_json::from_str::<serde_json::Value>(&text).unwrap()["result"].take();
    let mut rows: Vec<(String, bool)> = report["tests"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| {
            (
                row["definition"].as_str().unwrap().to_owned(),
                row["passed"] == true,
            )
        })
        .collect();
    rows.sort();
    let owner = format!("{PROVIDER}@1/nest/pkg/owner");
    let sibling = format!("{PROVIDER}@1/scope/sibling");
    assert_eq!(
        rows,
        [
            (owner, true),
            (sibling, true),
            ("refusals/pkg-item.hirsel".to_owned(), true),
            ("refusals/private-item.hirsel".to_owned(), true),
            ("refusals/test-item.hirsel".to_owned(), true),
        ]
    );

    // The case and its expectations stay byte-identical while a provider edit
    // makes just one formerly forbidden name public.
    let original = v.read(HELPERS_FILE);
    v.law.write(
        HELPERS_FILE,
        original.replace("pkg fn probe_pkg()", "pub fn probe_pkg()"),
    );
    let (status, text, stderr) = v
        .law
        .run(&["test", "workspace/provider", "--failed", "--json"]);
    assert_eq!(status, Some(1), "{text}\n{stderr}");
    let changed: serde_json::Value = serde_json::from_str(&text).unwrap();
    let failures = changed["result"]["tests"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["passed"] == false)
        .map(|row| row["definition"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(failures, ["refusals/pkg-item.hirsel"]);
    v.law.write(HELPERS_FILE, original);

    // Exercise the same caller and store as the owner narrows and widens its declaration.
    v.law.write(
        READER,
        "pub fn read() -> u64 { first.nest.pkg.probe() + second.nest.pkg.probe() }\n",
    );
    for (modifier, error) in [
        ("pub ", None),
        ("pkg ", Some("PROG-2")),
        ("", Some("PROG-2")),
        ("pub ", None),
    ] {
        v.law.write(
            HELPERS_FILE,
            format!("{HELPERS}{PROBE}{modifier}fn probe() -> u64 {{ 3 }}\n"),
        );
        let Some(error) = error else {
            v.pass(&["check", "workspace/consumer", "--json"]);
            continue;
        };
        let output = v.fail("", &["check", "workspace/consumer", "--json"], error);
        let source = v.read(READER);
        let sites: Vec<_> = Visibility::diagnostics(&output, error)
            .iter()
            .map(|d| Visibility::spanned(&source, &d["primary"]).to_owned())
            .collect();
        assert_eq!(sites, ["first.nest.pkg.probe", "second.nest.pkg.probe"]);
    }
}

#[test]
fn package_visibility_keeps_owner_only_representation() {
    // Owner-only operations remain refused even with a package-visible name and a known type.
    let v = Visibility::new();
    for (source, rule) in [
        ("fn bad() -> u64 { nest.pkg.secret().n }", "PROG-2"),
        (
            "fn bad() -> nest.pkg.Secret { nest.pkg.Secret(n: 1) }",
            "PROG-2",
        ),
        (
            "fn bad(take t: nest.pkg.Ticket) -> u64 { let nest.pkg.Ticket(n: n) = take t; n }",
            "OWN-14",
        ),
    ] {
        v.law.write(
            "workspace/provider/scope.hirsel",
            format!("{SIBLING}{source}\n"),
        );
        let output = v.fail("", &["check", "workspace/provider", "--json"], rule);
        if rule == "OWN-14" {
            let [error] = &Visibility::diagnostics(&output, rule)[..] else {
                panic!("{output}");
            };
            let line = error["secondary"][0]["site"]["line_text"].as_str().unwrap();
            assert!(line.contains("resource type Ticket"), "{line}");
        }
    }
}

#[test]
fn package_visibility_refuses_leaking_signatures() {
    let v = Visibility::new();
    for signature in [
        "pub type Leak = Intermediate",
        "pub fn leak(f: fn(Option[Hidden]) -> u64) {}",
        "pub fn leak() -> (u64, Hidden) { (0, 1) }",
        "pub const LEAK: Hidden = 1u64",
        "pub type Leak { hidden: Hidden }",
        "pub type Leak = Leak(Hidden)",
        "pkg fn leak(x: Cellar) {}",
    ] {
        v.law.write(
            HELPERS_FILE,
            format!(
                "{HELPERS}{PROBE}pkg type Hidden = u64\ntype Intermediate = Hidden\n{signature}\n"
            ),
        );
        let output = v.fail("", &["check", "workspace/provider", "--json"], "PROG-2");
        let [error] = &Visibility::diagnostics(&output, "PROG-2")[..] else {
            panic!("{output}");
        };
        let name = if signature.contains("Cellar") {
            "Cellar"
        } else {
            "Hidden"
        };
        let spanned = if signature.contains("Intermediate") {
            "Intermediate"
        } else {
            name
        };
        assert_eq!(
            Visibility::spanned(&v.read(HELPERS_FILE), &error["primary"]),
            spanned
        );
        let line = error["secondary"][0]["site"]["line_text"].as_str().unwrap();
        assert!(line.contains(&format!("type {name}")), "{line}");
    }
}

#[test]
fn package_visibility_refuses_non_pub_program_exports() {
    let v = Visibility::new();
    v.law.write(
        HELPERS_FILE,
        format!("{HELPERS}{PROBE}pkg fn entry() -> Result[(), ()] {{ Ok(()) }}\n"),
    );
    v.provider_manifest(
        "program: Some(Program(module: Some(\"nest.pkg\"), function: Some(\"entry\"))),",
    );
    v.fail(
        "",
        &["check", "workspace/provider"],
        "entry requires a pub fn",
    );
    for role in ["Replay", "Publish"] {
        v.provider_manifest(&format!(
            "program: Some(Program(exports: Some([(\"hidden\", Export(role: {role}, module: Some(\"nest.pkg\"), function: \"entry\"))]))),"
        ));
        v.fail(
            "",
            &["check", "workspace/provider"],
            "export requires a pub fn",
        );
    }
}

#[test]
fn package_visibility_survives_archives_and_authority_cards() {
    let v = Visibility::new();
    let archive = v.law.path("installed/scope.hpkg");
    let archive = archive.to_str().unwrap().to_owned();
    v.law.write(
        "installed/reader.hirsel",
        "pub fn accepted() -> u64 { first.answer() }\n",
    );
    let select = |root: &str, kinds: &str| {
        v.consumer_manifest(
            &format!(
                "Published(package: \"{PROVIDER}\", major: 1, root: \"{root}\", locator: Archive(\"scope.hpkg\"), authority: [{kinds}])"
            ),
            "installed",
        )
    };
    let pack = || {
        v.pass(&["pack", "workspace/provider", "--output", &archive])
            .split_whitespace()
            .last()
            .unwrap()
            .to_owned()
    };
    let interface = |cwd: &str, package: &str, extra: &[&str]| {
        let mut args = vec!["inspect", package, "--interface", "--json"];
        args.extend(extra);
        let report: serde_json::Value = serde_json::from_str(&v.pass_at(cwd, &args)).unwrap();
        let prefix = format!("{PROVIDER}@1/");
        report["result"]["modules"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|module| module["items"].as_array().unwrap())
            .map(|item| {
                (
                    item["definition"]
                        .as_str()
                        .unwrap()
                        .trim_start_matches(&prefix)
                        .to_owned(),
                    item["signature"].clone(),
                )
            })
            .collect::<std::collections::BTreeMap<_, _>>()
    };
    let card = |cwd: &str, consumer: &str| {
        let audit: serde_json::Value =
            serde_json::from_str(&v.pass_at(cwd, &["audit", consumer, "--json"])).unwrap();
        audit["result"]["packages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["id"] == format!("{PROVIDER}@1"))
            .unwrap()["card"]
            .clone()
    };
    let mut previous = None;
    let mut old_root = String::new();
    let mut root = String::new();
    let mut source = Default::default();
    for modifier in ["pub ", "pkg "] {
        v.law.write(
            HELPERS_FILE,
            format!("{HELPERS}{PROBE}{modifier}fn probe() -> u64 {{ 3 }}\n"),
        );
        root = pack();
        source = interface("", "workspace/provider", &["--source-core"]);
        assert_eq!(source, interface("", &archive, &[]));
        assert_eq!(source.contains_key("nest/pkg/probe"), modifier == "pub ");
        assert!(!source.contains_key("nest/pkg/secret"));
        if modifier == "pub " {
            previous = Some(source.clone());
            old_root = root.clone();
        } else {
            assert_ne!(old_root, root);
            let previous = previous.as_ref().unwrap();
            let plan: serde_json::Value = serde_json::from_str(
                &v.pass_at("installed", &["update", "first", "--plan", "--json"]),
            )
            .unwrap();
            assert_eq!(
                plan["result"]["plan"]["exports"][format!("{PROVIDER}@1")],
                serde_json::json!({"nest/pkg/probe": {"change": "removed", "before": previous["nest/pkg/probe"], "after": null}})
            );
            let mut kept = previous.clone();
            kept.remove("nest/pkg/probe");
            assert_eq!(source, kept);
        }
        select(&root, "");
        v.pass_at("installed", &["check", "."]);
        assert_eq!(source, interface("installed", "first", &[]));
        assert_eq!(card("", "workspace/consumer"), card("installed", "."));
    }

    let before = card("installed", ".");
    assert_eq!(
        before["reached"]["scope/observe"]["kinds"],
        serde_json::json!([])
    );
    let helpers = v
        .read(HELPERS_FILE)
        .replace("let _ = channel.receive(rx); Ok(())", "host.sync_dir(d)");
    v.law.write(HELPERS_FILE, helpers);
    v.fail("", &["check", "workspace/consumer"], "reaches Dir");
    v.consumer_manifest(
        &ALIAS.replace("authority: []", "authority: [Dir]"),
        "workspace/consumer",
    );
    v.law
        .write(READER, "pub fn accepted() -> u64 { first.answer() }\n");
    let changed = pack();
    assert_ne!(root, changed);
    assert_eq!(source, interface("", &archive, &[]));
    select(&changed, "");
    v.fail("installed", &["check", "."], "reaches Dir");
    select(&changed, "Dir");
    let after = card("installed", ".");
    assert_eq!(card("", "workspace/consumer"), after);
    assert_eq!(
        after["reached"]["scope/observe"]["kinds"],
        serde_json::json!(["Dir"])
    );
    assert!(after["reached"].get("nest/pkg/observe").is_none());
    assert_eq!(source, interface("installed", "first", &[]));
}
