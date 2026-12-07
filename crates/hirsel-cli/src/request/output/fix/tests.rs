use hirsel_native_fixtures::PackageLaw;
use serde_json::Value;

#[test]
fn maybe_reverts_a_regressing_round_and_preserves_earlier_writes() {
    use super::*;
    use hirsel_core_driver::{Applicability, DiagnosticKind, Edit, Fix, RefusalCode, SourceSite};
    use hirsel_envelope::Span;

    fn row(rule: &str, start: u32, end: u32, edits: Vec<Edit>) -> Diagnostic {
        let mut diag = Diagnostic::error(DiagnosticKind::Refusal, RefusalCode::CheckRefused, rule);
        diag.rule = Some(rule.to_owned());
        diag.primary = Some(SourceSite {
            module: "a.hirsel".into(),
            span: Span { start, end },
            line: None,
            column: None,
            end_line: None,
            end_column: None,
            line_text: None,
        });
        if !edits.is_empty() {
            diag.fixes.push(Fix {
                applicability: Applicability::Maybe,
                edits,
                signature: None,
            });
        }
        diag
    }

    fn edit(module: &str, old: &str, text: &str) -> Edit {
        Edit {
            module: module.into(),
            span: Span {
                start: 0,
                end: old.len() as u32,
            },
            line: None,
            column: None,
            end_line: None,
            end_column: None,
            old: old.into(),
            text: text.into(),
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let a = dir.path().join("a.hirsel");
    let b = dir.path().join("b.hirsel");
    std::fs::write(&a, "old tail").unwrap();
    std::fs::write(&b, "other").unwrap();
    let mut run = Run::new(Admit {
        maybe: true,
        placeholder: false,
    });
    run.round(
        vec![
            row("LANG-7", 0, 3, vec![edit("a.hirsel", "old", "kept")]),
            row("LANG-11", 4, 8, vec![]),
        ],
        |_| Some((&a, b"old tail")),
    )
    .unwrap();
    assert!(run.again);
    assert_eq!(std::fs::read(&a).unwrap(), b"kept tail");

    run.round(
        vec![
            row("LANG-11", 5, 9, vec![]),
            row(
                "LANG-7",
                0,
                4,
                vec![
                    edit("a.hirsel", "kept", "bad"),
                    edit("b.hirsel", "other", "broken"),
                ],
            ),
        ],
        |module| match module {
            "a.hirsel" => Some((&a, b"kept tail")),
            "b.hirsel" => Some((&b, b"other")),
            _ => None,
        },
    )
    .unwrap();
    assert!(run.again);
    assert_eq!(std::fs::read(&a).unwrap(), b"bad tail");
    assert_eq!(std::fs::read(&b).unwrap(), b"broken");

    run.round(
        vec![row("LANG-11", 4, 8, vec![]), row("LANG-11", 0, 3, vec![])],
        |_| None,
    )
    .unwrap();
    assert!(run.again);
    assert_eq!(std::fs::read(&a).unwrap(), b"kept tail");
    assert_eq!(std::fs::read(&b).unwrap(), b"other");
    run.round(vec![row("LANG-11", 5, 9, vec![])], |_| None)
        .unwrap();
    assert!(!run.again);
    assert!(!run.report.converged);
    assert_eq!(run.report.rounds, 1);
    assert_eq!(run.report.applied.len(), 1);
    assert_eq!(run.report.refused.len(), 1);
    assert_eq!(run.report.refused[0].reason, Reason::Regressed);
}

#[test]
fn maybe_moves_owned_arguments_and_clones_borrowed_places() {
    let law = PackageLaw::new();
    law.app("app", "");
    let libraries = law.libraries.to_str().unwrap();
    let source = "\
type Inbox { items: List[u64] }
fn eat(take xs: List[u64]) {}
fn borrowed(mut xs: List[u64]) { eat(mut xs) }
fn owned(take ys: List[u64]) { eat(mut ys) }
fn projected(mut inbox: Inbox) { eat(mut inbox.items) }
";
    let expected = "\
type Inbox { items: List[u64] }
fn eat(take xs: List[u64]) {}
fn borrowed(mut xs: List[u64]) { eat(clone(xs)) }
fn owned(take ys: List[u64]) { eat(take ys) }
fn projected(mut inbox: Inbox) { eat(clone(inbox.items)) }
";
    law.write("app/main.hirsel", source);
    let stdout =
        PackageLaw::pass(law.run(&["fix", "app", "--maybe", "--json", "--libraries", libraries]));
    let reply: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(reply["result"]["check"]["accepted"], true);
    assert_eq!(
        std::fs::read_to_string(law.path("app/main.hirsel")).unwrap(),
        expected
    );
}

#[test]
fn maybe_leaves_a_possible_sink_reorder_for_the_author() {
    let law = PackageLaw::new();
    law.app(
        "app",
        r#"dependencies: [("std", Toolchain(package: "std", major: 1, authority: []))],"#,
    );
    let libraries = law.libraries.to_str().unwrap();
    let source = "\
fn f(c: std.codec.Codec[String], value: String, mut out: Bytes) {
    let _ = std.codec.encode(c, value, mut out)
}
";
    law.write("app/main.hirsel", source);
    let (status, stdout, stderr) =
        law.run(&["fix", "app", "--maybe", "--json", "--libraries", libraries]);
    assert_eq!(status, Some(1), "{stdout}\n{stderr}");
    assert_eq!(
        std::fs::read_to_string(law.path("app/main.hirsel")).unwrap(),
        source
    );
    let reply: Value = serde_json::from_str(&stdout).unwrap();
    let diagnostics = reply["diagnostics"].as_array().unwrap();
    for (declared, required) in [("unmarked", "mut"), ("mut", "view")] {
        assert!(
            diagnostics.iter().any(|row| row["rule"] == "OWN-7"
                && row["declared"] == declared
                && row["required"] == required
                && row["fixes"] == serde_json::json!([])),
            "{stdout}"
        );
    }

    let reordered = source.replace("encode(c, value, mut out)", "encode(c, mut out, value)");
    law.write("app/main.hirsel", reordered);
    PackageLaw::pass(law.run(&["check", "app"]));
}
