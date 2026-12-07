use crate::{Driver, Meter, tests::request};

#[test]
fn parser_budget_refusal_carries_the_attempted_depth_and_fixed_limit() {
    let dir = tempfile::tempdir().unwrap();
    let limit = hirsel_core_syntax::PARSER_NESTING_LIMIT;
    let source = format!(
        "fn nested() {{ {}(){} }}",
        "(".repeat(limit + 1),
        ")".repeat(limit + 1)
    );
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request(&source, dir.path()), &mut Meter::new(false))
        .unwrap();
    let rows = product.machine_resources().unwrap();
    let diagnostic = rows
        .iter()
        .find(|r| r.message.contains("parser nesting"))
        .unwrap();
    assert_eq!(
        diagnostic.repair,
        Some(super::RepairFact::BudgetExceeded {
            knob: None,
            amount: Some(hirsel_envelope::BudgetAmount::Number(limit as u64 + 1)),
            limit: limit as u64,
            unit: "parser productions".into(),
        })
    );
    assert_eq!(diagnostic.primary.as_ref().unwrap().module, "app@1/main");
    assert!(diagnostic.fixes.is_empty(), "{diagnostic:?}");
}

#[test]
fn prog7_terminal_sites_count_scalar_columns_and_crlf_lines() {
    // Bugs: a column that counts bytes, and a CR before LF counted as a column.
    // Oracle: positions counted by hand below (docs/spec/diagnostics.md,
    // "Terminal sites"). On line 3, 49 scalars (55 bytes) precede the refused
    // `n`, so it is column 50; a byte count would say 56.
    let dir = tempfile::tempdir().unwrap();
    let source = "// \u{fc}\r\nfn good() -> u64 { 42 }\r\nfn bad() -> u64 { let _ = \"\u{e9}\u{2192}\u{1f600}\"; let n: u16 = 7; n }\r\n";
    let mut req = request(source, dir.path());
    req.capture_sources().unwrap();
    let files = super::SourceFiles::of(&req, super::DiagnosticPaths::default());
    let path = req.inputs.packages[0].sources[0].file.clone();
    let result = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(req, &mut Meter::new(false))
        .unwrap();
    let diagnostics = result.machine_diagnostics().unwrap();
    let refusal = diagnostics
        .iter()
        .find(|d| d.rule.as_deref() == Some("LANG-11"))
        .unwrap();
    assert_eq!(
        files.render(refusal.primary.as_ref().unwrap()),
        format!("{}:3:50-51", path.display())
    );
    // "// \u{fc}" is four scalars: its CR is the line end, so the LF is column 5.
    let lf = source.find('\n').unwrap();
    assert_eq!(super::line_column(source.as_bytes(), lf), (1, 5));
    assert_eq!(super::line_column(source.as_bytes(), lf + 1), (2, 1));
}

#[test]
fn frame_renders_the_source_line_and_a_caret_at_the_scalar_column() {
    // Tabs pass through the indent so a terminal's tab stop keeps the caret
    // under the column. Each scalar before the column is one indent cell.
    let site = super::SourceSite {
        module: "app@1/main".into(),
        span: hirsel_envelope::Span { start: 0, end: 0 },
        line: Some(1),
        column: Some(3),
        end_line: Some(1),
        end_column: Some(3),
        line_text: Some("\tlet x = 1".into()),
    };
    assert_eq!(
        super::render_frame(&site).as_deref(),
        Some("\n    \tlet x = 1\n    \t ^")
    );

    let wide = super::SourceSite {
        column: Some(2),
        line_text: Some("\u{2192} = 1".into()),
        ..site
    };
    assert_eq!(
        super::render_frame(&wide).as_deref(),
        Some("\n    \u{2192} = 1\n     ^")
    );
}

#[test]
fn frame_skips_unavailable_and_blank_lines() {
    let site = super::SourceSite {
        module: "app@1/main".into(),
        span: hirsel_envelope::Span { start: 0, end: 0 },
        line: Some(1),
        column: Some(1),
        end_line: Some(1),
        end_column: Some(1),
        line_text: Some("  \t".into()),
    };
    assert_eq!(super::render_frame(&site), None);
    let none = super::SourceSite {
        line_text: None,
        ..site.clone()
    };
    assert_eq!(super::render_frame(&none), None);
    let empty = super::SourceSite {
        line_text: Some(String::new()),
        ..site
    };
    assert_eq!(super::render_frame(&empty), None);
}

#[test]
fn refusal_renders_the_frame_then_the_explain_hint_only_for_catalogued_rules() {
    let dir = tempfile::tempdir().unwrap();
    let source = "fn f() -> u64 { let n: u16 = 7; n }\n";
    let mut req = request(source, dir.path());
    req.capture_sources().unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(req, &mut Meter::new(false))
        .unwrap();
    let refusal = product
        .diagnostics
        .iter()
        .find(|r| r.rule == "LANG-11")
        .unwrap();
    let text = product.render_refusal(refusal).unwrap();
    assert!(
        text.contains("\n    fn f() -> u64 { let n: u16 = 7; n }\n"),
        "got:\n{text}"
    );
    assert!(
        text.contains("\n  hint: hirsel explain LANG-11"),
        "got:\n{text}"
    );

    // Gap and resource rows are not refusals; a synthetic rule must stay silent.
    let mut synthetic = refusal.clone();
    synthetic.rule = "SYNTH-999".into();
    let text = product.render_refusal(&synthetic).unwrap();
    assert!(!text.contains("hint: hirsel explain"), "got:\n{text}");

    let known = serde_json::to_value(&product.diagnostics_for([refusal]).unwrap()[0]).unwrap();
    let entry = hirsel_core_diag::rule("LANG-11").unwrap();
    assert_eq!(known["severity"], "error");
    assert_eq!(known["kind"], "refusal");
    assert_eq!(known["code"], "check_refused");
    assert_eq!(known["explain"]["shape"], "u16 | u64");
    assert_eq!(
        known["explain"]["command"],
        "hirsel explain LANG-11 --shape 'u16 | u64'"
    );
    let url = known["explain"]["spec_url"].as_str().unwrap();
    assert!(
        url.ends_with(&format!("/{}#{}", entry.spec_file, entry.anchor)),
        "{url}"
    );
    assert_eq!(known["explain"]["statement"], entry.statement);

    let unknown = serde_json::to_value(&product.diagnostics_for([&synthetic]).unwrap()[0]).unwrap();
    assert_eq!(unknown["kind"], "refusal");
    assert!(unknown.get("explain").is_none());

    let site = product.source_site(&refusal.primary).unwrap();
    let mut gap_diag = super::Diagnostic::error(
        super::DiagnosticKind::Gap,
        super::RefusalCode::CompilerGap,
        "gap",
    );
    gap_diag.primary = Some(site.clone());
    let gap = serde_json::to_value(gap_diag).unwrap();
    let mut res_diag = super::Diagnostic::error(
        super::DiagnosticKind::Resource,
        super::RefusalCode::CompilerResourceRefused,
        "limit",
    );
    res_diag.primary = Some(site);
    let res = serde_json::to_value(res_diag).unwrap();
    assert_eq!(
        (&gap["kind"], &res["kind"]),
        (&"gap".into(), &"resource".into())
    );
}
