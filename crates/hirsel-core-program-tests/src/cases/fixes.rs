//! The applier laws behind the `// expect: fix` and `// expect: fixed`
//! directives (docs/spec/diagnostics.md, "Applying fixes").
use crate::Checked;
use hirsel_core_driver::diagnostics::apply::{self, Admit, Located, Reason, Report};
use hirsel_core_driver::diagnostics::{Applicability, Diagnostic, Edit, Fix};
use hirsel_core_ids::DefPath;
use std::collections::BTreeMap;

pub(super) fn matches_site(site: Option<&hirsel_core_driver::SourceSite>, at: &str) -> bool {
    let Some(s) = site else { return false };
    let (Some(l), Some(c)) = (s.line, s.column) else {
        return false;
    };
    s.module == "app@1/main" && format!("{l}:{c}") == at
}

/// The case's one source file, as the applier locates it.
fn case_text<'t>(text: &'t [u8]) -> impl Fn(&str) -> Located<'t, ()> {
    move |module| {
        if module == "app@1/main" {
            Ok(((), text))
        } else {
            Err(Reason::Unavailable)
        }
    }
}

/// The laws of `row`'s single-edit `fix`, which the case expects to be `safe`
/// or not. `site` names the directive in a failure.
pub(super) fn single(
    source: &str,
    entry: &Option<DefPath>,
    (row, fix, safe): (&Diagnostic, &Fix, bool),
    site: &str,
    failures: &mut Vec<String>,
) {
    let edit = &fix.edits[0];
    // Bug: an applied fix leaves a program that is still refused. Law: the
    // fix, through the applier, rechecks accepted.
    let fixed = match apply::resolve(fix, case_text(source.as_bytes())) {
        Ok(files) => apply::splice(source.as_bytes(), &files[&()]),
        Err(reason) => return failures.push(format!("fix for {site} refused: {reason:?}")),
    };
    let fixed = Checked::source(std::str::from_utf8(&fixed).unwrap(), entry.clone());
    if !fixed.product.accepted() {
        failures.push(format!(
            "edit for {site} left diagnostics {:?} and gaps {:?}",
            fixed.product.diagnostics, fixed.product.incomplete
        ));
    }
    // Bug: a fix computed against one version of a file lands in an edited
    // file and corrupts it. Law: the applier refuses an edit whose expected
    // old text differs from the file (an insertion expects none). Oracle: the
    // edit's own `old`.
    if !edit.old.is_empty() {
        let mut edited = source.as_bytes().to_vec();
        edited[edit.span.start as usize] ^= 1;
        if !matches!(apply::resolve(fix, case_text(&edited)), Err(Reason::Stale)) {
            failures.push(format!("stale fix for {site} was not refused"));
        }
    }
    // Bug: a fix that needs review, or one of several candidates, is written
    // without a person. Law: a run admitting only `safe` changes the source
    // exactly when the diagnostic's single fix is safe.
    let unattended = Report::default().round(
        std::slice::from_ref(row),
        Admit::default(),
        case_text(source.as_bytes()),
    );
    if unattended.is_empty() == (safe && row.fixes.len() == 1) {
        failures.push(format!(
            "unattended run for {site} wrote {} files",
            unattended.len()
        ));
    }
}

/// Bug: fixes whose spans interact (one shifts another's offsets, or two
/// diagnostics offer the same edit) are spliced into corrupt source. Law: the
/// applier's run reaches a fixed point whose program rechecks accepted.
/// Oracle: the recheck.
pub(super) fn run(
    source: &str,
    entry: &Option<DefPath>,
    admitted: &[&str],
    failures: &mut Vec<String>,
) {
    let admit = Admit {
        maybe: admitted.contains(&"maybe"),
        placeholder: admitted.contains(&"placeholder"),
    };
    let mut text = source.to_owned();
    let mut accepted = false;
    let report = Report::run(|report| {
        let checked = Checked::source(&text, entry.clone());
        let rows = checked.product.machine_diagnostics()?;
        let changed = report.round(&rows, admit, case_text(text.as_bytes()));
        accepted = checked.product.accepted();
        Ok::<_, std::io::Error>(match changed.into_values().next() {
            Some(bytes) => {
                text = String::from_utf8(bytes).unwrap();
                true
            }
            None => false,
        })
    })
    .unwrap();
    if !report.converged || !accepted {
        failures.push(format!("fixed: the run left {report:?} in\n{text}"));
    }
}

#[test]
fn diagnostic_delimiter_openers() {
    let failures =
        super::run_case(&super::root().join("cases/body/diag-unclosed-delimiters.hirsel"));
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn diagnostic_name_candidates() {
    let cases = [
        "transpose",
        "case",
        "other-module",
        "available",
        "take-shadowed",
    ];
    let failures: Vec<_> = cases
        .into_iter()
        .flat_map(|case| {
            super::run_case(&super::root().join(format!("cases/body/diag-name-{case}.hirsel")))
                .into_iter()
                .map(move |failure| format!("{case}: {failure}"))
        })
        .collect();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn shadowing_type_paths_and_alias_diagnostics() {
    for name in [
        "type-path-ignores-value-shadowing",
        "diag-local-shadows-alias",
        "diag-local-shadows-module",
    ] {
        let failures = super::run_case(&super::root().join(format!("cases/body/{name}.hirsel")));
        assert!(failures.is_empty(), "{name}: {failures:#?}");
    }
}

fn shift_span(start: u32, end: u32, edits: &[&Edit]) -> (u32, u32) {
    let mut d_start: isize = 0;
    let mut d_end: isize = 0;
    for edit in edits {
        let delta = edit.text.len() as isize - (edit.span.end - edit.span.start) as isize;
        if edit.span.end <= start {
            d_start += delta;
            d_end += delta;
        } else if edit.span.start >= start && edit.span.end <= end && start < end {
            d_end += delta;
        }
    }
    let new_start = (start as isize + d_start).max(0) as u32;
    let new_end = (end as isize + d_end).max(new_start as isize) as u32;
    (new_start, new_end)
}

fn diag_key(row: &Diagnostic) -> (Option<&str>, Option<&str>, u32, u32) {
    match &row.primary {
        Some(p) => (
            row.rule.as_deref(),
            Some(p.module.as_str()),
            p.span.start,
            p.span.end,
        ),
        None => (row.rule.as_deref(), None, 0, 0),
    }
}

#[derive(Default, Debug)]
pub(super) struct ClosureStats {
    pub safe: usize,
    pub maybe: usize,
    pub placeholder: usize,
}

/// Bug: a fix offered by the checker violates its applicability contract:
/// - a `safe` fix appears alongside another candidate, is refused by the
///   applier, leaves its diagnostic, or introduces a new diagnostic;
/// - a `maybe` or `placeholder` fix is refused by the applier (`Stale`,
///   `Overlap`, `Unavailable`) or introduces a syntax refusal.
/// Law: every fix offered for any `// expect: refuse` case resolves through
/// `apply::resolve` and obeys its applicability on recheck. Oracle: the recheck.
pub(super) fn closure(
    checked: &Checked,
    source: &str,
    entry: &Option<DefPath>,
    failures: &mut Vec<String>,
) -> ClosureStats {
    let mut stats = ClosureStats::default();
    let rows = checked.product.machine_diagnostics().unwrap();
    if !rows.iter().any(|row| !row.fixes.is_empty()) {
        return stats;
    }
    let mut module_files = BTreeMap::<String, (usize, &[u8])>::new();
    for (idx, src) in checked.corpus.sources.iter().enumerate() {
        if !crate::case_package(source, &src.module.package.name) {
            continue;
        }
        let key = format!(
            "{}@{}/{}",
            src.module.package.name,
            src.module.package.version,
            src.module.modules.join("/")
        );
        module_files.insert(key, (idx, src.text.as_bytes()));
    }
    let locate = |module: &str| -> Located<'_, usize> {
        module_files.get(module).copied().ok_or(Reason::Unavailable)
    };
    let mut before_syntax_cache = BTreeMap::<usize, Vec<(String, u32, u32)>>::new();

    for (row_idx, row) in rows.iter().enumerate() {
        if row.fixes.is_empty() {
            continue;
        }
        let site = match (&row.rule, &row.primary) {
            (Some(rule), Some(p)) => format!(
                "{rule} at {}:{}:{}",
                p.module,
                p.line.unwrap_or(0),
                p.column.unwrap_or(0)
            ),
            (Some(rule), None) => rule.clone(),
            _ => "<unknown>".into(),
        };
        if row.fixes.len() > 1
            && row
                .fixes
                .iter()
                .any(|fix| fix.applicability == Applicability::Safe)
        {
            failures.push(format!(
                "fix-closure: {site} offers safe fix alongside {} candidates",
                row.fixes.len()
            ));
        }

        for (fix_idx, fix) in row.fixes.iter().enumerate() {
            match fix.applicability {
                Applicability::Safe => stats.safe += 1,
                Applicability::Maybe => stats.maybe += 1,
                Applicability::Placeholder => stats.placeholder += 1,
            }
            let resolved = match apply::resolve(fix, locate) {
                Ok(files) => files,
                Err(reason) => {
                    failures.push(format!(
                        "fix-closure: {site} fix #{fix_idx} ({:?}) refused by applier: {reason:?} (edits: {:?})",
                        fix.applicability, fix.edits
                    ));
                    continue;
                }
            };
            let mut edited_corpus = checked.corpus.clone();
            let mut edits_by_module = BTreeMap::<&str, Vec<&Edit>>::new();
            let mut utf8_ok = true;
            for (&file_idx, file_edits) in &resolved {
                let before_bytes = checked.corpus.sources[file_idx].text.as_bytes();
                let spliced = apply::splice(before_bytes, file_edits);
                let Ok(after_text) = String::from_utf8(spliced) else {
                    failures.push(format!(
                        "fix-closure: {site} fix #{fix_idx} ({:?}) produced invalid UTF-8",
                        fix.applicability
                    ));
                    utf8_ok = false;
                    break;
                };
                if matches!(
                    fix.applicability,
                    Applicability::Maybe | Applicability::Placeholder
                ) {
                    let parse_diags = |text: &str| {
                        let mut symbols = hirsel_core_syntax::Symbols::default();
                        hirsel_core_syntax::parse(
                            text,
                            hirsel_core_syntax::ParseMode::Source,
                            &mut symbols,
                        )
                        .diagnostics
                    };
                    let before_syntax = before_syntax_cache
                        .entry(file_idx)
                        .or_insert_with(|| {
                            parse_diags(&checked.corpus.sources[file_idx].text)
                                .into_iter()
                                .map(|d| (d.rule, d.primary.start, d.primary.end))
                                .collect()
                        })
                        .clone();
                    let mut allowed_syntax: Vec<(String, u32, u32)> = before_syntax
                        .into_iter()
                        .map(|(rule, s, e)| {
                            let (ns, ne) = shift_span(s, e, file_edits);
                            (rule, ns, ne)
                        })
                        .collect();
                    let after_syntax = parse_diags(&after_text);
                    for d in after_syntax {
                        let key = (d.rule.clone(), d.primary.start, d.primary.end);
                        if let Some(pos) = allowed_syntax.iter().position(|k| *k == key) {
                            allowed_syntax.remove(pos);
                        } else {
                            failures.push(format!(
                                "fix-closure: {site} fix #{fix_idx} ({:?}) introduced syntax refusal {} at {}..{}: {} (edits: {:?})",
                                fix.applicability, d.rule, d.primary.start, d.primary.end, d.message, fix.edits
                            ));
                        }
                    }
                }
                let src_mod = &checked.corpus.sources[file_idx].module;
                let mod_key = format!(
                    "{}@{}/{}",
                    src_mod.package.name,
                    src_mod.package.version,
                    src_mod.modules.join("/")
                );
                // Store by edit.module slice from first edit (all edits in file_edits share module).
                if let Some(first) = file_edits.first() {
                    edits_by_module.insert(first.module.as_str(), file_edits.clone());
                } else {
                    let _ = mod_key;
                }
                edited_corpus.sources[file_idx].text = after_text;
            }
            if !utf8_ok {
                continue;
            }

            if fix.applicability == Applicability::Safe {
                let rechecked = checked.recheck_corpus(&edited_corpus, entry.clone());
                if rechecked.product.accepted() {
                    continue;
                }
                let after_rows = rechecked.product.machine_diagnostics().unwrap();
                let mut allowed: Vec<(Option<String>, Option<String>, u32, u32)> = rows
                    .iter()
                    .enumerate()
                    .filter(|&(idx, _)| idx != row_idx)
                    .map(|(_, b)| {
                        let (rule, module, start, end) = diag_key(b);
                        let (ns, ne) = module
                            .and_then(|m| edits_by_module.get(m))
                            .map_or((start, end), |edits| shift_span(start, end, edits));
                        (rule.map(str::to_owned), module.map(str::to_owned), ns, ne)
                    })
                    .collect();
                let mut unexpected = Vec::new();
                for a in &after_rows {
                    let (rule, module, start, end) = diag_key(a);
                    let key = (
                        rule.map(str::to_owned),
                        module.map(str::to_owned),
                        start,
                        end,
                    );
                    if let Some(pos) = allowed.iter().position(|k| *k == key) {
                        allowed.remove(pos);
                    } else {
                        unexpected.push(format!(
                            "{} at {:?}..{:?}: {}",
                            a.rule.as_deref().unwrap_or("?"),
                            a.primary.as_ref().map(|p| p.span.start),
                            a.primary.as_ref().map(|p| p.span.end),
                            a.message
                        ));
                    }
                }
                if !unexpected.is_empty() {
                    failures.push(format!(
                        "fix-closure: safe fix for {site} left/introduced diagnostics {unexpected:?} (edits: {:?})",
                        fix.edits
                    ));
                }
                if rechecked.product.incomplete.len() > checked.product.incomplete.len() {
                    failures.push(format!(
                        "fix-closure: safe fix for {site} introduced gaps {:?}",
                        rechecked.product.incomplete
                    ));
                }
                if rechecked.product.resources.len() > checked.product.resources.len() {
                    failures.push(format!(
                        "fix-closure: safe fix for {site} introduced resources {:?}",
                        rechecked.product.resources
                    ));
                }
            }
        }
    }
    stats
}

#[test]
fn corpus_fix_closure() {
    let cases = super::root().join("cases");
    let paths = super::case_source::files(&cases).expect("cases dir");
    let shared_store = tempfile::tempdir().unwrap();
    let mut checked_cases = 0usize;
    let mut refuse_directives = 0usize;
    let mut total = ClosureStats::default();
    let mut report = Vec::new();
    for path in paths
        .iter()
        .filter(|path| !path.starts_with(cases.join("ffi")))
    {
        let source = std::fs::read_to_string(path).expect("case reads");
        let directives = super::case_source::expectations(&source)
            .filter(|e| e.starts_with("refuse "))
            .count();
        if directives == 0 {
            continue;
        }
        checked_cases += 1;
        refuse_directives += directives;
        let checked = Checked::source_in_store(&source, None, shared_store.path());
        let main = checked
            .product
            .index
            .module(&hirsel_core_resolve::ModulePath {
                package: crate::package("app"),
                modules: vec!["main".into()],
            });
        let entry = main.and_then(|main| {
            checked
                .product
                .index
                .symbols
                .find("main")
                .and_then(|s| checked.product.index.definition(main, s))
                .map(|d| checked.product.index.definition_path(d))
        });
        let checked = if entry.is_some() {
            Checked::source_in_store(&source, entry.clone(), shared_store.path())
        } else {
            checked
        };
        let mut failures = Vec::new();
        let stats = closure(&checked, &source, &entry, &mut failures);
        total.safe += stats.safe;
        total.maybe += stats.maybe;
        total.placeholder += stats.placeholder;
        for f in failures {
            report.push(format!(
                "{}: {f}",
                path.strip_prefix(super::root()).unwrap_or(path).display()
            ));
        }
    }
    eprintln!(
        "corpus_fix_closure: {checked_cases} files, {refuse_directives} refuse directives, {total:?}"
    );
    assert!(
        checked_cases >= 400 && refuse_directives >= 950,
        "expected >= 400 refuse corpus files and >= 950 directives, saw {checked_cases} files / {refuse_directives} directives"
    );
    assert!(
        total.safe > 0 && total.maybe > 0 && total.placeholder > 0,
        "expected safe, maybe, and placeholder fixes to be exercised, saw {total:?}"
    );
    assert!(
        report.is_empty(),
        "corpus fix-closure failures ({}):\n{}",
        report.len(),
        report.join("\n")
    );
}

#[test]
fn fixes_are_independent_of_english_message_text() {
    // Bug: fix generators dispatch by parsing English prose in `Refusal.message`,
    // so rewording a message silently drops its fixes.
    // Law: overwriting `Refusal.message` with unrelated prose produces the exact
    // same `Fix` list for every refusal across all 6 structured-repair classes.
    let cases = [
        (
            "LANG-5-unparenthesized-subject",
            "fn f() -> u64 { if { true } { 1u64 } else { 2u64 } }\n",
            "LANG-5",
        ),
        (
            "OWN-7-mut-outside-arg",
            "fn f(mut x: u64) { let _ = mut x }\n",
            "OWN-7",
        ),
        (
            "OWN-5-not-writable",
            "fn f(xs: List[u64]) { list.push(mut xs, 1u64) }\n",
            "OWN-5",
        ),
        (
            "OWN-5-moved",
            "fn f(take s: String) -> String { let t = s; s }\n",
            "OWN-5",
        ),
        (
            "CAP-1-missing-capability",
            "fn f() -> u64 { host.mono_ns() }\n",
            "CAP-1",
        ),
        (
            "LANG-11-untyped-literal",
            "fn f() -> u64 { let n = 7; n }\n",
            "LANG-11",
        ),
        (
            "LANG-11-view-before-place",
            "fn f(s: String) -> Option[View[String]] { Some(s) }\n",
            "LANG-11",
        ),
        (
            "LANG-17-mut-in-let-pattern",
            "fn f(p: (u64, u64)) { let (mut a, b) = p; let _ = (a, b) }\n",
            "LANG-17",
        ),
    ];
    let shared_store = tempfile::tempdir().unwrap();
    let mut failures = Vec::new();
    for (label, source, rule) in cases {
        let checked = Checked::source_in_store(source, None, shared_store.path());
        let original = checked.product.machine_diagnostics().unwrap();
        let orig_row = original
            .iter()
            .find(|d| d.rule.as_deref() == Some(rule))
            .unwrap_or_else(|| panic!("{label}: missing {rule} in {original:?}"));
        assert!(
            !orig_row.fixes.is_empty(),
            "{label}: expected non-empty fixes for {rule}: {orig_row:?}"
        );
        let rewritten_refusals: Vec<_> = checked
            .product
            .diagnostics
            .iter()
            .cloned()
            .map(|mut r| {
                r.message = "unrelated prose with zero rule keywords".into();
                r
            })
            .collect();
        let rewritten = checked
            .product
            .diagnostics_for(rewritten_refusals.iter())
            .unwrap();
        let rew_row = rewritten
            .iter()
            .find(|d| d.rule.as_deref() == Some(rule))
            .unwrap();
        if orig_row.fixes != rew_row.fixes {
            failures.push(format!(
                "{label} ({rule}): fixes depended on message text\n  original: {:?}\n  rewritten: {:?}",
                orig_row.fixes, rew_row.fixes
            ));
        }
    }
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}

#[test]
fn callee_declaration_spans_on_call_site_diagnostics() {
    // Bug: call-site diagnostics (CAP-1, LANG-11, LANG-12, LANG-13, CONC-2) omit
    // a `declared_here` secondary span + signature pointing to the callee.
    // Law: each call-site refusal carries a `declared_here` secondary span at the
    // callee's declaration line with its signature label, renders `declared here: ...`
    // with the signature, and tracks callee line shifts across warm-cache reuse.
    let cases = [
        (
            "CAP-1-user-callee",
            "fn helper(c: Clock) -> u64 { host.mono_ns(c) }\nfn f() -> u64 { helper() }\n",
            "CAP-1",
            1usize,
            "helper(",
        ),
        (
            "LANG-11-arity",
            "fn add(a: u64, b: u64) -> u64 { a + b }\nfn f() -> u64 { add(1u64) }\n",
            "LANG-11",
            1,
            "add(",
        ),
        (
            "LANG-11-arg-type",
            "fn take_u64(x: u64) -> u64 { x }\nfn f(s: String) -> u64 { take_u64(s) }\n",
            "LANG-11",
            1,
            "take_u64(",
        ),
        (
            "LANG-13-callable-fit",
            "fn apply(f: fn(u64) -> u64) -> u64 { f(1u64) }\nfn bad(s: String) -> u64 { 0u64 }\nfn g() -> u64 { apply(bad) }\n",
            "LANG-13",
            1,
            "apply(",
        ),
        (
            "LANG-13-closure-arity",
            "fn apply(f: fn(u64, u64) -> u64) -> u64 { f(1u64, 2u64) }\nfn g() -> u64 { apply(fn(x) { x }) }\n",
            "LANG-13",
            1,
            "apply(",
        ),
        (
            "LANG-12-missing-bound",
            "fn need_plain[T: plain](x: T) {}\nfn g(s: String) { need_plain(s) }\n",
            "LANG-12",
            1,
            "need_plain(",
        ),
        (
            "CONC-2-missing-send",
            "fn g(t: Tasks, take r: Rc[u64]) { let _ = task.spawn(t, bytes 4096u64, take r, fn(take x: Rc[u64]) -> u64 waits { 0u64 }) }\n",
            "CONC-2",
            0,
            "spawn(",
        ),
    ];
    let shared_store = tempfile::tempdir().unwrap();
    for (label, source, rule, decl_line, sig_needle) in cases {
        let checked = Checked::source_in_store(source, None, shared_store.path());
        let rows = checked.product.machine_diagnostics().unwrap();
        let row = rows
            .iter()
            .find(|d| d.rule.as_deref() == Some(rule))
            .unwrap_or_else(|| panic!("{label}: missing {rule} in {rows:?}"));
        let declared = row
            .secondary
            .iter()
            .find(|sec| {
                sec.role == hirsel_core_driver::SecondaryRole::DeclaredHere
                    && sec
                        .label
                        .as_deref()
                        .is_some_and(|text| text.contains(sig_needle))
            })
            .unwrap_or_else(|| {
                panic!(
                    "{label} ({rule}): expected declared_here secondary span with {sig_needle:?}, got {:?}",
                    row.secondary
                )
            });
        if decl_line > 0 {
            assert_eq!(
                declared.site.line,
                Some(decl_line),
                "{label} ({rule}): wrong callee declaration line: {declared:?}"
            );
        }
        let rendered = row.rendered.as_deref().unwrap_or("");
        assert!(
            rendered.contains("declared here:") && rendered.contains(sig_needle),
            "{label} ({rule}): rendered output missing declared-here signature:\n{rendered}"
        );
    }

    // Warm-cache survival: shift callee down by 3 lines while keeping caller unchanged.
    let warm_store = tempfile::tempdir().unwrap();
    let v1 = "fn helper(c: Clock) -> u64 { host.mono_ns(c) }\nfn f() -> u64 { helper() }\n";
    let v2 = "\n\n\nfn helper(c: Clock) -> u64 { host.mono_ns(c) }\nfn f() -> u64 { helper() }\n";
    let c1 = Checked::source_in_store(v1, None, warm_store.path());
    let d1 = c1.product.machine_diagnostics().unwrap();
    let line1 = d1
        .iter()
        .find(|d| d.rule.as_deref() == Some("CAP-1"))
        .unwrap()
        .secondary
        .iter()
        .find(|s| s.role == hirsel_core_driver::SecondaryRole::DeclaredHere)
        .and_then(|s| s.site.line);
    assert_eq!(line1, Some(1));
    let c2 = Checked::source_in_store(v2, None, warm_store.path());
    let d2 = c2.product.machine_diagnostics().unwrap();
    let line2 = d2
        .iter()
        .find(|d| d.rule.as_deref() == Some("CAP-1"))
        .unwrap()
        .secondary
        .iter()
        .find(|s| s.role == hirsel_core_driver::SecondaryRole::DeclaredHere)
        .and_then(|s| s.site.line);
    assert_eq!(
        line2,
        Some(4),
        "warm-cached CAP-1 callee declared_here must track line shift"
    );
}
