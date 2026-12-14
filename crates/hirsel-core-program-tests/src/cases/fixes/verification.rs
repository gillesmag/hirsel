use super::*;
use hirsel_core_driver::diagnostics::verify;
use hirsel_core_driver::{CheckRequest, Driver, LibraryInput, Meter, working_sets};

#[test]
fn corpus_fix_closure() {
    let cases = super::super::root().join("cases");
    let paths = super::super::case_source::files(&cases).expect("cases dir");
    let shared_store = tempfile::tempdir().unwrap();
    let mut checked_cases = 0usize;
    let mut refuse_directives = 0usize;
    let mut total = ClosureStats::default();
    let mut report = Vec::new();
    let mut single_rejected = 0;
    let mut sole_clean = 0;
    let mut timings = Vec::new();
    for path in paths
        .iter()
        .filter(|path| !path.starts_with(cases.join("ffi")))
    {
        let source = std::fs::read_to_string(path).expect("case reads");
        let directives = super::super::case_source::expectations(&source)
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
        if !source.lines().any(|line| line.starts_with("// library:")) && stats.maybe > 0 {
            let (rejected, clean) = warm_oracle(
                &checked,
                &source,
                entry.clone(),
                shared_store.path(),
                &mut timings,
                &mut failures,
            );
            single_rejected += rejected;
            sole_clean += clean;
        }
        for f in failures {
            report.push(format!(
                "{}: {f}",
                path.strip_prefix(super::super::root())
                    .unwrap_or(path)
                    .display()
            ));
        }
    }
    coupled_fixes(shared_store.path());
    timings.sort_unstable();
    let p95 = timings[(timings.len() * 95).div_ceil(100) - 1];
    eprintln!(
        "D11: {single_rejected} solo-rejected singles, {sole_clean} sole-clean rows, {} single-file probes, p95 {p95:?}, max {:?}",
        timings.len(),
        timings.last().unwrap()
    );
    assert!(sole_clean > 0 && single_rejected > 0);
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

fn captured_request(
    checked: &Checked,
    entry: Option<DefPath>,
    store: &std::path::Path,
) -> CheckRequest {
    let mut request = CheckRequest {
        inputs: checked.corpus.manifest.clone(),
        library: LibraryInput::Sources,
        store: store.to_owned(),
        manifest: None,
        entry,
    };
    request.capture_sources().unwrap();
    request
}

fn warm_oracle(
    checked: &Checked,
    source: &str,
    entry: Option<DefPath>,
    store: &std::path::Path,
    timings: &mut Vec<std::time::Duration>,
    failures: &mut Vec<String>,
) -> (usize, usize) {
    let mut driver = Driver::new(crate::FIXTURE_COMPILER);
    let request = captured_request(checked, entry.clone(), store);
    struct ResidentCase;
    impl Drop for ResidentCase {
        fn drop(&mut self) {
            working_sets::sets().forget();
            working_sets::release_unused_pages();
        }
    }
    let _resident = ResidentCase;
    let warm = working_sets::serve(|| {
        working_sets::sets().begin(working_sets::Input::Package(store.to_owned(), None));
        driver
            .check(request.clone(), &mut Meter::new(false))
            .unwrap()
    });
    let rows = verify::rows(&warm).unwrap();
    assert_eq!(rows, verify::rows(&checked.product).unwrap());
    let files = checked
        .corpus
        .sources
        .iter()
        .enumerate()
        .filter(|(_, file)| crate::case_package(source, &file.module.package.name))
        .map(|(index, file)| {
            (
                hirsel_core_driver::diagnostics::source_name(None, &file.module),
                (index, file.text.as_bytes()),
            )
        })
        .collect::<BTreeMap<_, _>>();
    let locate = |module: &str| files.get(module).copied().ok_or(Reason::Unavailable);
    let mut single_rejected = 0;
    let mut sole_clean = 0;
    for (index, row) in rows
        .iter()
        .enumerate()
        .filter(|(_, row)| !row.fixes.is_empty())
    {
        let mut tested = row.clone();
        let mut clean = Vec::new();
        for (fix_index, fix) in row.fixes.iter().enumerate() {
            if fix.applicability != Applicability::Maybe {
                continue;
            }
            let Ok(edits) = apply::resolve(fix, locate) else {
                continue;
            };
            let mut edited = checked.corpus.clone();
            for (&file, changes) in &edits {
                let text = &mut edited.sources[file].text;
                *text = String::from_utf8(apply::splice(text.as_bytes(), changes)).unwrap();
            }
            let cold = Checked::corpus_with_entry(&edited, entry.clone());
            let expected = apply::verdict(&rows, &verify::rows(&cold.product).unwrap(), row, fix);
            let mut probe_rows = rows.clone();
            for other in &mut probe_rows {
                other.fixes.clear();
            }
            probe_rows[index].fixes.push(fix.clone());
            let start = std::time::Instant::now();
            let mut budget = verify::Budget {
                probes: 1,
                obsolete: &|| false,
                pass: verify::Pass::All,
            };
            driver
                .verify(&request, &warm, &mut probe_rows, None, &mut budget)
                .unwrap();
            if edits.len() == 1 && row.fixes.len() > 1 {
                timings.push(start.elapsed());
            }
            let actual = probe_rows[index].fixes[0].verified.take();
            if actual.as_ref() != Some(&expected) {
                failures.push(format!(
                    "warm verdict for {:?}: got {actual:?}, expected {expected:?}",
                    fix.edits
                ));
            }
            tested.fixes[fix_index].verified = actual;
            if expected.clean() {
                clean.push(fix_index);
            } else if row.fixes.len() == 1 {
                single_rejected += 1;
            }
        }
        if row.fixes.len() > 1 {
            let mut report = Report::default();
            let changed = report.round(
                &[tested],
                Admit {
                    maybe: true,
                    placeholder: false,
                },
                locate,
            );
            let picks = row
                .fixes
                .iter()
                .all(|fix| fix.applicability == Applicability::Maybe)
                && clean.len() == 1;
            if picks {
                sole_clean += 1;
            }
            if picks == changed.is_empty()
                || (picks && report.applied[0].edits != row.fixes[clean[0]].edits)
            {
                failures.push(format!(
                    "--maybe sole-clean policy for {:?}: {report:?}",
                    row.fixes
                ));
            }
        }
    }
    (single_rejected, sole_clean)
}

fn coupled_fixes(store: &std::path::Path) {
    let source = "fn f() -> u64 { let _ = g(1u64); missing }
fn g(value: u64) -> u64 { absent }
";
    let checked = Checked::source_in_store(source, None, store);
    let mut rows = verify::rows(&checked.product).unwrap();
    assert_eq!(rows.len(), 2);
    let template_span = rows[0].primary.as_ref().unwrap().span;
    let edits = |old: &str, text: &str| {
        let start = source.find(old).unwrap() as u32;
        let mut span = template_span;
        span.start = start;
        span.end = start + old.len() as u32;
        Edit {
            module: "app@1/main".into(),
            span,
            line: None,
            column: None,
            end_line: None,
            end_column: None,
            old: old.into(),
            text: text.into(),
        }
    };
    for row in &mut rows {
        let p = row.primary.as_ref().unwrap();
        let written = &source[p.span.start as usize..p.span.end as usize];
        let extra = match written {
            "missing" => edits("1u64", "true"),
            "absent" => edits("value: u64", "value: bool"),
            _ => panic!("{row:?}"),
        };
        row.fixes = vec![Fix {
            applicability: Applicability::Maybe,
            edits: vec![edits(written, "0u64"), extra],
            signature: None,
            verified: None,
        }];
    }
    let request = captured_request(&checked, None, store);
    Driver::new(crate::FIXTURE_COMPILER)
        .verify(
            &request,
            &checked.product,
            &mut rows,
            None,
            &mut verify::Budget {
                probes: 64,
                obsolete: &|| false,
                pass: verify::Pass::All,
            },
        )
        .unwrap();
    assert!(
        rows.iter()
            .all(|row| row.fixes[0].verified.as_ref().is_some_and(|r| !r.clean()))
    );
    let mut report = Report::default();
    let changed = report.round(
        &rows,
        Admit {
            maybe: true,
            placeholder: false,
        },
        case_text(source.as_bytes()),
    );
    let after = Checked::source(std::str::from_utf8(&changed[&()]).unwrap(), None);
    assert!(
        report
            .regressed(&rows, &verify::rows(&after.product).unwrap())
            .is_none()
    );
    assert!(after.product.accepted());
    assert_eq!(report.applied.len(), 2);
    assert_eq!(report.rounds, 1);
}
