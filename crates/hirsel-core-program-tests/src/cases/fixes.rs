//! The applier laws behind the `// expect: fix` and `// expect: fixed`
//! directives (docs/spec/diagnostics.md, "Applying fixes").
use crate::Checked;
use hirsel_core_driver::diagnostics::apply::{self, Admit, Located, Reason, Report};
use hirsel_core_driver::diagnostics::{Diagnostic, Fix};
use hirsel_core_ids::DefPath;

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
