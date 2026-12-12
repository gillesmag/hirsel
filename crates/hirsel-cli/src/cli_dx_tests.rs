use crate::cli_tools::{Scaffold, new_package};
use crate::inspect::Inspection;
use hirsel_cli_args::{Action, parse};
use hirsel_core_driver::diagnostics::interface::doc_comment;
use hirsel_core_syntax::{ParseMode, Symbols, parse as parse_syntax};

#[test]
fn scaffold_in_existing_git_directory_preserves_existing_files_and_refuses_clobber() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir(root.join(".git")).unwrap();
    std::fs::write(root.join("README.md"), "# Existing Repo\n").unwrap();

    new_package(root.to_str().unwrap(), Scaffold::Application).unwrap();

    assert!(root.join("hirsel.hcfg").is_file());
    assert!(root.join("main.hirsel").is_file());
    assert!(root.join("tests.hirsel").is_file());
    assert_eq!(
        std::fs::read_to_string(root.join("README.md")).unwrap(),
        "# Existing Repo\n"
    );
    let gitignore = std::fs::read_to_string(root.join(".gitignore")).unwrap();
    assert!(gitignore.contains("program\n"));
    assert!(!gitignore.contains(".hirsel-core"));
    assert!(gitignore.contains(".hirsel-debug/\n"));
    let agents = std::fs::read_to_string(root.join("AGENTS.md")).unwrap();
    assert!(agents.contains("For unfamiliar syntax, run `hirsel explain primer`"));
    assert!(agents.contains("hirsel check --json"));
    assert!(agents.contains("hirsel explain <RULE>"));
    assert!(agents.contains("If you do not know a library name or signature, look it up"));
    assert!(agents.contains("hirsel inspect --std --module <name> --interface"));
    assert!(agents.contains("hirsel inspect --core --interface"));
    assert!(agents.contains("hirsel docs show guide/primer"));
    assert!(agents.contains("`f::[T](x)`"));
    assert!(!agents.contains("never shadow names"));

    let err = new_package(root.to_str().unwrap(), Scaffold::Application).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::AlreadyExists);
    assert!(err.to_string().contains("hirsel.hcfg"), "{err}");
}

#[test]
fn scaffold_keeps_existing_gitignore_and_agents_md_and_refuses_existing_main_without_partial_writes()
 {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::write(root.join(".gitignore"), "custom-ignore\n").unwrap();
    std::fs::write(root.join("AGENTS.md"), "# Custom Agents\n").unwrap();

    new_package(root.to_str().unwrap(), Scaffold::Application).unwrap();
    assert_eq!(
        std::fs::read_to_string(root.join(".gitignore")).unwrap(),
        "custom-ignore\n"
    );
    assert_eq!(
        std::fs::read_to_string(root.join("AGENTS.md")).unwrap(),
        "# Custom Agents\n"
    );

    let dir2 = tempfile::tempdir().unwrap();
    std::fs::write(dir2.path().join("main.hirsel"), "// keep me\n").unwrap();
    let err = new_package(dir2.path().to_str().unwrap(), Scaffold::Application).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::AlreadyExists);
    assert!(err.to_string().contains("main.hirsel"), "{err}");
    assert!(!dir2.path().join("hirsel.hcfg").exists());
    assert!(!dir2.path().join(".gitignore").exists());
    assert!(!dir2.path().join("AGENTS.md").exists());
    assert_eq!(
        std::fs::read_to_string(dir2.path().join("main.hirsel")).unwrap(),
        "// keep me\n"
    );
}

#[test]
fn formatting_preserves_extracted_declaration_and_schema_field_docs() {
    let source = "\
// Module header comment
pub type Plain = u64

/// First line of doc.
///
/// Ex: `let x = documented(1)`
pub fn documented(x: u64) -> u64 { x }

/// Detached doc comment.

pub fn detached() -> u64 { 0 }

/// Detached from attribute.

@compact(u32)
pub type DetachedAttribute { value: u64 }

/// Attached to attributed type.
@compact(u32)
pub type Attributed { value: u64 }

/// Earlier run.

/// Blocked by an ordinary comment.
// Barrier
pub type Schema {
    /// Detached field.

    detached: u64
    /// Blocked field.
    // Barrier
    blocked: u64
    /// Earlier field run.

    /// Attached field.
    /// Second line.
    attached: u64
}
";
    let expected_declarations = [
        None,
        Some("First line of doc.\n\nEx: `let x = documented(1)`"),
        None,
        None,
        Some("Attached to attributed type."),
        None,
    ];
    for source in [source.to_owned(), source.replace('\n', "\r\n")] {
        let mut symbols = Symbols::default();
        let parsed = parse_syntax(&source, ParseMode::Source, &mut symbols);
        assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
        let formatted =
            hirsel_core_syntax::format_verified(&parsed, ParseMode::Source, &mut symbols)
                .unwrap()
                .unwrap();
        assert_ne!(formatted, source);
        for text in [&source, &formatted] {
            let parsed = parse_syntax(text, ParseMode::Source, &mut symbols);
            assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
            let docs: Vec<_> = parsed.syntax.items().map(doc_comment).collect();
            assert_eq!(
                docs.iter().map(Option::as_deref).collect::<Vec<_>>(),
                expected_declarations
            );
            let mut sites = crate::data_check::Sites::default();
            sites.add("schema.hirsel".into(), text, &["example".to_owned()]);
            for (field, expected) in [
                ("detached", None),
                ("blocked", None),
                ("attached", Some("Attached field.\nSecond line.")),
            ] {
                let site = sites
                    .member("example", "Schema", None, Some(field))
                    .unwrap();
                assert_eq!(site.doc.as_deref(), expected, "{field}");
            }
        }
    }
}

#[test]
fn inspect_option_validation_handles_module_and_filter() {
    let parse_inspect = |args: &[&str]| {
        let Action::Invoke(hirsel_cli_args::Invocation::Compiler(mut inv)) =
            parse(args.iter().map(|s| (*s).to_owned())).unwrap()
        else {
            panic!("expected Invoke");
        };
        Inspection::read(&mut inv)
    };
    assert!(parse_inspect(&["inspect", "--std", "--module", "json", "--interface"]).is_ok());
    assert!(parse_inspect(&["inspect", "--std", "--filter", "parse"]).is_ok());
    assert!(parse_inspect(&["inspect", "--std", "--module", "json", "--filter", "parse"]).is_ok());
    assert!(
        parse_inspect(&["inspect", ".", "--unused", "--module", "main"])
            .err()
            .unwrap()
            .contains("--module requires --interface")
    );
    assert!(
        parse_inspect(&["inspect", ".", "--unused", "--filter", "main"])
            .err()
            .unwrap()
            .contains("--filter requires --interface")
    );
}

#[test]
fn explain_suggests_the_nearest_rule_for_a_misspelled_id() {
    use crate::cli_tools::nearest_rule;
    assert_eq!(nearest_rule("LANG4"), Some("LANG-4"));
    assert_eq!(nearest_rule("OWN7"), Some("OWN-7"));
    assert_eq!(nearest_rule("LAN-7"), Some("LANG-7"));
    assert_eq!(nearest_rule("not-a-rule"), None);
    // Module names keep their own explanation path.
    assert_eq!(nearest_rule("clock"), None);
}

#[test]
fn explain_library_known_matches_the_module_aliases() {
    use crate::cli_tools::library_known;
    assert!(library_known("clock"));
    assert!(library_known("std.string"));
    assert!(library_known("Bytes"));
    assert!(!library_known("LANG4"));
    assert!(!library_known("net.listen"));
}

#[test]
fn explain_has_offline_first_day_and_cookbook_guides() {
    use hirsel_native_fixtures::PackageLaw;
    let law = PackageLaw::new();
    for (topic, text) in [
        ("first-day", include_str!("../../../docs/FIRST-DAY.md")),
        ("cookbook", include_str!("../../../docs/COOKBOOK.md")),
    ] {
        assert_eq!(PackageLaw::pass(law.tool(&["explain", topic])), text);
        let out = PackageLaw::pass(law.tool(&["explain", topic, "--json"]));
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&out).unwrap()["result"],
            serde_json::json!({"name": topic, "text": text})
        );
    }
}

#[test]
fn inspect_reads_a_local_toolchain_package_archive() {
    use hirsel_native_fixtures::PackageLaw;
    use hirsel_pkg::package_content::{Content, Id, Library, PackageArchive, Source};
    use std::collections::BTreeMap;

    let law = PackageLaw::new();
    let content = Content {
        assets: Default::default(),
        comptime: Default::default(),
        id: Id {
            name: "runner".into(),
            major: 1,
        },
        version: hirsel_pkg::package_manifest::name::Version::parse("1.0.0").unwrap(),
        min_hirsel: hirsel_core_ids::hirsel_version::Core::LOCAL,
        bindings: BTreeMap::new(),
        files: BTreeMap::from([(
            "example.hirsel".into(),
            Source {
                module: vec!["example".into()],
                bytes: bytes::Bytes::from_static(
                    b"pub fn answer() -> u64 { 42u64 }\nfn hidden() -> u64 { 0u64 }\n",
                ),
            },
        )]),
        foreign: BTreeMap::new(),
    };
    let (head, encoded) = content.inventory().unwrap().encode().unwrap();
    let archive = PackageArchive::encode(
        head,
        &BTreeMap::from([(
            head,
            Library {
                content,
                encoded: encoded.into(),
            },
        )]),
        None,
    )
    .unwrap();
    law.write("runner.hpkg", &archive);
    law.write("runner.download", &archive);
    law.write("broken.download", &archive[..8]);

    for path in ["runner.hpkg", "runner.download"] {
        assert_eq!(
            PackageLaw::pass(law.run(&["inspect", path])),
            "runner@1/example/answer\tpub fn answer() -> u64\n",
        );
    }
    let (status, _, stderr) = law.run(&["inspect", "broken.download"]);
    assert_eq!(status, Some(2), "{stderr}");
    assert!(stderr.starts_with("hirsel: broken.download: "), "{stderr}");
}

#[test]
fn type_repairs_are_suggested_for_the_matching_refusals() {
    use hirsel_native_fixtures::PackageLaw;

    let law = PackageLaw::new();
    let check = |source: &str| {
        law.library(".", "example.com/repair", "1.0.0", source, "");
        let (status, stdout, stderr) = law.run(&["check", "."]);
        (status, format!("{stdout}\n{stderr}"))
    };
    let (status, output) = check("pub type SplitError = SplitOverflow");
    assert_ne!(status, Some(0), "{output}");
    assert!(
        output.contains("If you meant a single variant, write `SplitOverflow()`."),
        "{output}"
    );
    for source in [
        "pub type SplitError = (SplitOverflow)",
        "pub fn split(value: SplitOverflow) { }",
    ] {
        let (status, output) = check(source);
        assert_ne!(status, Some(0), "{output}");
        assert!(
            !output.contains("If you meant a single variant"),
            "{output}"
        );
    }
    for source in [
        "pub type SplitError = SplitOverflow()",
        "pub type SplitOverflow = u64\npub type SplitError = SplitOverflow",
        "pub fn add(left: u64, right: u32) -> u64 { left + int.widen(right) }",
    ] {
        let (status, output) = check(source);
        assert_eq!(status, Some(0), "{output}");
    }
    let (status, output) = check("pub fn add(left: u64, right: u32) -> u64 { left + right }");
    assert_ne!(status, Some(0), "{output}");
    assert!(output.contains("Use `int.widen(...)`"), "{output}");
    let (status, output) = check("pub fn add(left: u32, right: u64) -> u32 { left + right }");
    assert_ne!(status, Some(0), "{output}");
    assert!(!output.contains("Use `int.widen(...)`"), "{output}");
}

#[test]
fn manifest_test_startup_guides_grant_configuration() {
    use hirsel_native_fixtures::PackageLaw;

    let law = PackageLaw::new();
    let config = |grants: &str| {
        law.manifest(
            ".",
            "example.com/demo",
            "1.0.0",
            &format!(
                r#"sources: [("demo.hirsel", "demo")], dependencies: [], tests: Some(Tests(sources: [], root_limit: Some(1048576), grants: [{grants}], runs: [])),"#
            ),
        );
    };
    law.write(
        "demo.hirsel",
        r#"
@test
fn hello(out: Stdout) -> Result[(), ()] waits {
    result.unwrap(stdout.write(out, "hello\n"))
    Ok(())
}
"#,
    );
    config("");
    let args = ["test", ".", "--exact", "example.com/demo@1/demo/hello"];
    let (status, stdout, stderr) = law.run(&args);
    let output = format!("{stdout}\n{stderr}");
    assert_eq!(status, Some(1), "{output}");
    assert!(
        output.contains("grant `Stdout` for parameter `out` is not in the run's configuration"),
        "{output}"
    );
    assert!(
        output.contains("`tests.grants` in `hirsel.hcfg`"),
        "{output}"
    );
    assert!(!output.contains("--grant Stdout"), "{output}");
    config("Stdout");
    PackageLaw::pass(law.run(&args));
}

#[test]
fn inspect_interface_and_empty_audit_use_current_package() {
    use hirsel_native_fixtures::PackageLaw;

    let law = PackageLaw::new();
    law.library(
        ".",
        "example.com/demo",
        "1.0.0",
        "//! Answers to common questions.\n\n/// The answer.\npub fn answer() -> u64 { 42u64 }",
        "",
    );
    let implicit = PackageLaw::pass(law.run(&["inspect", "--interface"]));
    let explicit = PackageLaw::pass(law.run(&["inspect", ".", "--interface"]));
    assert_eq!(implicit, explicit);
    assert!(implicit.contains("pub fn answer() -> u64"), "{implicit}");
    assert!(
        implicit.contains("//! Answers to common questions."),
        "{implicit}"
    );
    let json = PackageLaw::pass(law.run(&["inspect", "--interface", "--json"]));
    let interface: serde_json::Value = serde_json::from_str(&json).unwrap();
    let module = &interface["result"]["modules"][0];
    assert_eq!(module["doc"], "Answers to common questions.");
    assert_eq!(module["items"][0]["doc"], "The answer.");
    assert_eq!(
        PackageLaw::pass(law.run(&["audit"])),
        "Audit complete, 0 dependency rows reported.\n"
    );
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&PackageLaw::pass(law.run(&["audit", "--json"])))
            .unwrap()["result"],
        serde_json::json!({"packages": [], "minimums": []})
    );
}

#[test]
fn module_doc_examples_use_public_api_and_report_the_original_line() {
    use hirsel_native_fixtures::PackageLaw;

    let law = PackageLaw::new();
    let source = "\n//! Usage.\n//! ```hirsel\n//! let answer = package.answer()\n//! let _: u64 = answer\n//! ```\n\n\
                  /// ```hirsel\n/// invalid item example\n/// ```\n\
                  pub fn answer() -> u64 { 42u64 }\nfn private_answer() -> u64 { 0u64 }\n";
    law.library(".", "example.com/demo", "1.0.0", source, "");
    let args = ["test", "--doc", "--backend", "eval"];
    let report = PackageLaw::pass(law.run(&args));
    assert!(report.contains("1 passed"), "{report}");

    law.write(
        "demo.hirsel",
        source.replace(
            "let _: u64 = answer",
            "if answer == 42u64 { fail(\"example ran\") }",
        ),
    );
    let (status, out, err) = law.run(&args);
    let report = format!("{out}{err}");
    assert_eq!(status, Some(1), "{report}");
    assert!(
        report.contains("example ran") && report.contains("demo.hirsel:5:"),
        "{report}"
    );

    law.write(
        "demo.hirsel",
        source.replace("let _: u64 = answer", "let _: bool = answer"),
    );
    let (status, out, err) = law.run(&args);
    let report = format!("{out}{err}");
    assert_eq!(status, Some(1), "{report}");
    assert!(report.contains("demo.hirsel:5:"), "{report}");

    law.write(
        "demo.hirsel",
        source.replace("package.answer()", "package.private_answer()"),
    );
    let (status, out, err) = law.run(&args);
    let report = format!("{out}{err}");
    assert_eq!(status, Some(1), "{report}");
    assert!(report.contains("demo.hirsel:4:"), "{report}");

    law.library(".", "example.com/package", "1.0.0", source, "");
    let report = PackageLaw::pass(law.run(&args));
    assert!(report.contains("1 passed"), "{report}");
}

#[test]
fn command_schemas_keep_documented_flag_ownership_and_defaults() {
    use hirsel_cli_args::{CompilerOption, Invocation, ServeOption};
    use hirsel_core_ids::prof_settings::MemMode;

    let parse = |args: &[&str]| parse(args.iter().map(|arg| (*arg).to_owned()));
    let Action::Invoke(Invocation::Serve(serve)) = parse(&["serve", "--stop"]).unwrap() else {
        panic!("expected the serve request");
    };
    assert_eq!(serve.options, [ServeOption::Stop]);

    for args in [
        vec!["serve", "--max-memory", "32"],
        vec![
            "serve",
            "--set",
            "host.compiler.resident.budget=32",
            "--max-memory",
            "32",
        ],
    ] {
        assert!(parse(&args).err().unwrap().contains("--max-memory"));
    }
    for (field, value) in [
        ("idle_exit", "0"),
        ("collect_after", "0"),
        ("budget", "18446744073709551615"),
        ("pressure", "18446744073709551615"),
        ("remembered_links", "18446744073709551615"),
    ] {
        let key = format!("host.compiler.resident.{field}");
        let assignment = format!("{key}={value}");
        let Action::Invoke(Invocation::Serve(request)) =
            parse(&["serve", "--set", &assignment]).unwrap()
        else {
            panic!("expected serve");
        };
        assert!(
            crate::resident::Serve::read(request)
                .err()
                .unwrap()
                .to_string()
                .contains(&key)
        );
    }

    for (args, expected) in [
        (
            &["build", "--resident", "example"][..],
            "unknown option `--resident` for build; use help build",
        ),
        (
            &["build", "--stop"][..],
            "unknown option `--stop` for build; use help build",
        ),
        (
            &["serve", "--resident"][..],
            "unknown option `--resident` for serve; use help serve",
        ),
        (&["tape", "replay", "--tape"][..], "--tape requires TAPE"),
    ] {
        let error = match parse(args) {
            Err(error) => error,
            Ok(_) => panic!("accepted {args:?}"),
        };
        assert_eq!(error, expected);
    }

    for (flag, setting) in [
        ("--freq", "host.prof.cpu_hz=997"),
        ("--stack-bytes", "host.prof.stack_bytes=32768"),
    ] {
        for command in ["run", "attach"] {
            for arguments in [
                vec!["prof", command, flag, "8"],
                vec!["prof", command, "--set", setting, flag, "8"],
            ] {
                assert!(parse(&arguments).err().unwrap().contains(flag));
            }
        }
    }

    let Action::Invoke(Invocation::Compiler(profile)) =
        parse(&["prof", "run", "--mem", "--", "sampled"]).unwrap()
    else {
        panic!("expected the profile request");
    };
    assert_eq!(profile.arguments, ["sampled"]);
    assert_eq!(profile.options, [CompilerOption::ProfMem(MemMode::Sampled)]);

    let Action::Invoke(Invocation::Compiler(profile)) =
        parse(&["prof", "replay", "--tape", "recording.htape", "--mem=exact"]).unwrap()
    else {
        panic!("expected the profile replay request");
    };
    assert_eq!(
        profile.options,
        [
            CompilerOption::Tape("recording.htape".into()),
            CompilerOption::ProfMem(MemMode::Exact),
        ]
    );
}
