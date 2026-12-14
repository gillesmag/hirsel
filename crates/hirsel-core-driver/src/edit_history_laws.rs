//! Edit histories checked warm against an empty-store check at every revision.
use super::*;
use crate::tests::{modules_request, names, published};
use std::collections::BTreeMap;

/// One revision of a source history and what it must do, written from the
/// sources alone: the refusals it reports (by module, rule and the byte range of the
/// item each must sit in) and the bodies a warm check of it rechecks (none
/// given for the first, cold, revision).
/// A module, the rule its refusal names, and the byte range it must sit in.
type Refused = (&'static str, &'static str, std::ops::Range<usize>);

struct Revision {
    files: Vec<(&'static str, String)>,
    refused: Vec<Refused>,
    rechecked: Option<Vec<&'static str>>,
}

/// What the checker reads from one check of a revision.
#[derive(Clone)]
struct Observed {
    diagnostics: Vec<u8>,
    incomplete: Vec<u8>,
    records: BTreeMap<DefPath, ContentHash>,
    root: ContentHash,
    published: ContentHash,
    rechecked: Vec<String>,
    /// The module, rule, reported line and file byte offset of each refusal
    /// in a module of the revision.
    refusals: Vec<(String, String, usize, usize)>,
}

#[derive(Debug)]
enum Violation {
    /// The warm check differs from the empty-store check of the same sources.
    Fresh(&'static str),
    /// The warm check matches the empty-store one but not the revision's
    /// expected refusals.
    Consequence(String),
    /// Outputs match, and the warm check did the wrong amount of body work.
    Work {
        expected: Vec<String>,
        rechecked: Vec<String>,
    },
}

fn observe(product: &CheckProduct, store: &Path, modules: &[String]) -> Observed {
    let refusals = product
        .machine_diagnostics()
        .unwrap()
        .into_iter()
        .filter_map(|d| Some((d.rule.unwrap_or_default(), d.primary?)))
        .filter(|(_, p)| modules.contains(&p.module))
        .map(|(rule, p)| (p.module, rule, p.line.unwrap_or(0), p.span.start as usize))
        .collect();
    Observed {
        diagnostics: encode(&product.diagnostics).unwrap(),
        incomplete: encode(&product.incomplete).unwrap(),
        records: product
            .definitions
            .iter()
            .map(|(k, d)| (k.clone(), d.record))
            .collect(),
        root: product.root,
        published: published(store),
        rechecked: names(product).into_iter().map(str::to_owned).collect(),
        refusals,
    }
}

fn line_of(text: &str, at: usize) -> usize {
    1 + text[..at.min(text.len())].matches('\n').count()
}

/// Judges one warm revision against the empty-store check of the same sources
/// and the revision's own expectation.
fn judge(
    warm: &Observed,
    fresh: &Observed,
    revision: &Revision,
    module_of: &dyn Fn(&str) -> String,
) -> Result<(), Violation> {
    for (part, same) in [
        ("diagnostics", warm.diagnostics == fresh.diagnostics),
        ("incomplete", warm.incomplete == fresh.incomplete),
        ("records", warm.records == fresh.records),
        ("root", warm.root == fresh.root),
        ("publication", warm.published == fresh.published),
    ] {
        if !same {
            return Err(Violation::Fresh(part));
        }
    }
    let text = |module: &str| {
        revision
            .files
            .iter()
            .find(|(file, _)| module_of(file) == module)
            .map(|(_, text)| text.as_str())
    };
    let placed = |&(module, rule, ref within): &Refused| {
        let module = module_of(module);
        warm.refusals.iter().any(|(m, r, line, start)| {
            *m == module
                && r == rule
                && within.contains(start)
                && text(m).is_some_and(|t| *line == line_of(t, *start))
        })
    };
    if warm.refusals.len() != revision.refused.len() || !revision.refused.iter().all(placed) {
        return Err(Violation::Consequence(format!(
            "reported {:?}, expected one in each of {:?}",
            warm.refusals, revision.refused
        )));
    }
    let Some(rechecked) = &revision.rechecked else {
        return Ok(());
    };
    let mut expected: Vec<String> = rechecked.iter().map(|&s| s.into()).collect();
    expected.sort_unstable();
    if warm.rechecked != expected {
        return Err(Violation::Work {
            expected,
            rechecked: warm.rechecked.clone(),
        });
    }
    Ok(())
}

fn app_module(file: &str) -> String {
    match file.split_once('/') {
        Some((package, module)) => format!("{package}@1/{module}"),
        None => format!("app@1/{file}"),
    }
}

/// The byte range of the item starting at `from` in `text`, to the next line
/// starting an item.
fn item(text: &str, from: &str) -> std::ops::Range<usize> {
    let start = text.find(from).unwrap_or_else(|| panic!("{from}"));
    let end = text[start + 1..]
        .find("\nfn ")
        .map_or(text.len(), |n| start + 1 + n + 1);
    start..end
}

/// Walks a history: each revision checks warm with a new `Driver` against the
/// store the earlier revisions filled, and again against an empty store.
/// `wipe` empties the warm store before the revision with that index.
fn walk(history: &[Revision], with_core: bool, wipe: Option<usize>) -> Vec<(Observed, Observed)> {
    let dir = tempfile::tempdir().unwrap();
    let warm = dir.path().join("warm");
    let core_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../core/core");
    let check = |files: &[(&'static str, String)], store: &Path| {
        let files: Vec<(&str, &str)> = files.iter().map(|(n, t)| (*n, t.as_str())).collect();
        let mut req = modules_request(&files, dir.path(), store);
        if with_core {
            req.inputs
                .packages
                .push(PackageManifest::directory(&core_dir, package("core"), true).unwrap());
        }
        Driver::new(hirsel_compiler_id::IDENTITY)
            .check(req, &mut Meter::new(false))
            .unwrap()
    };
    history
        .iter()
        .enumerate()
        .map(|(i, revision)| {
            if wipe == Some(i) {
                std::fs::remove_dir_all(&warm).unwrap();
            }
            let modules: Vec<String> = revision.files.iter().map(|(f, _)| app_module(f)).collect();
            let built = check(&revision.files, &warm);
            let observed = observe(&built, &warm, &modules);
            let fresh_store = dir.path().join(format!("fresh{i}"));
            let fresh = check(&revision.files, &fresh_store);
            (observed, observe(&fresh, &fresh_store, &modules))
        })
        .collect()
}

fn holds(case: &str, history: &[Revision], with_core: bool) -> Vec<(Observed, Observed)> {
    let observed = walk(history, with_core, None);
    for (i, (warm, fresh)) in observed.iter().enumerate() {
        if let Err(violation) = judge(warm, fresh, &history[i], &app_module) {
            panic!("{case}, revision {i}: {violation:?}");
        }
    }
    observed
}

fn revision(
    files: &[(&'static str, &str)],
    refused: &[Refused],
    rechecked: &[&'static str],
) -> Revision {
    Revision {
        files: files.iter().map(|&(f, t)| (f, t.to_owned())).collect(),
        refused: refused.to_vec(),
        rechecked: Some(rechecked.to_vec()),
    }
}

/// A name nothing defined is added and removed again: the reader's refusal
/// leaves and returns, and the restored revision reuses its retained record.
#[test]
fn an_absent_name_added_and_removed_rebinds_its_reader() {
    let without = "fn caller() -> u64 { absent() }\nfn unrelated() -> u64 { 42u64 }\n";
    let with = format!("{without}fn absent() -> u64 {{ 1u64 }}\n");
    let site = without.find("absent").unwrap();
    let a = || {
        revision(
            &[("main", without)],
            &[("main", "LANG-7", site..site + 6)],
            &[],
        )
    };
    let mut first = a();
    first.rechecked = Some(vec!["caller", "unrelated"]);
    holds(
        "absent name",
        &[
            first,
            revision(&[("main", &with)], &[], &["absent", "caller"]),
            a(),
        ],
        false,
    );
}

/// A module function takes a prelude function's name with another result
/// type: the reader binds to it and is refused, and binds back once it leaves.
#[test]
fn a_prelude_name_shadowed_and_restored_rebinds_its_reader() {
    let plain =
        "fn reader() -> u64 { site_word(unknown_site()) }\nfn unrelated() -> u64 { 42u64 }\n";
    let shadowed = format!("{plain}fn site_word(s: Site) -> bool {{ true }}\n");
    let reader = item(&shadowed, "fn reader");
    let a = || revision(&[("main", plain)], &[], &[]);
    let mut first = a();
    // The cold revision checks the prelude's bodies too.
    first.rechecked = None;
    holds(
        "prelude shadow",
        &[
            first,
            revision(
                &[("main", &shadowed)],
                &[("main", "LANG-11", reader)],
                &["reader", "site_word"],
            ),
            a(),
        ],
        true,
    );
}

/// Comment lines before a refused item move its reported lines and offsets
/// and recheck nothing: the item's own bytes did not change.
#[test]
fn leading_trivia_moves_a_refusal_without_rechecking() {
    let a_text = "fn fine() -> u64 { 1u64 }\nfn bad() -> u64 { true }\n";
    let b_text = a_text.replace("fn bad", "// one\n// two\nfn bad");
    let a = || {
        revision(
            &[("main", a_text)],
            &[("main", "LANG-11", item(a_text, "fn bad"))],
            &[],
        )
    };
    let mut first = a();
    first.rechecked = Some(vec!["bad", "fine"]);
    let history = [
        first,
        revision(
            &[("main", &b_text)],
            &[("main", "LANG-11", item(&b_text, "fn bad"))],
            &[],
        ),
        a(),
    ];
    let observed = holds("leading trivia", &history, false);
    let at = |i: usize| observed[i].0.refusals[0].clone();
    assert_eq!(at(1).2, at(0).2 + 2, "the refusal moved two lines down");
    assert_eq!(at(1).3, at(0).3 + "// one\n// two\n".len());
    assert_eq!(at(2), at(0));
}

const NESTED_CONSUMER: &str =
    "fn read(o: lib.shapes.Outer) -> u64 { o.inner.x }\nfn plain() -> u64 { 1u64 }\n";

/// A package type holding another package type with the inner fields given,
/// and a consumer reading through both.
fn nested(inner: &str) -> Vec<(&'static str, String)> {
    let shapes = format!("pub type Inner {{ {inner} }}\npub type Outer {{ inner: Inner }}\n");
    vec![("lib/shapes", shapes), ("main", NESTED_CONSUMER.to_owned())]
}

/// A field of a type another package's type holds changes: the consumer that
/// reads through both recompiles, and is refused once the field's type no
/// longer fits; a body naming neither does not recheck.
#[test]
fn a_nested_field_change_across_packages_rechecks_its_consumer() {
    let (consumer, files) = (NESTED_CONSUMER, nested);
    let at = |inner: &str, refused: bool, rechecked: &[&'static str]| Revision {
        files: files(inner),
        refused: if refused {
            vec![("main", "LANG-11", item(consumer, "fn read"))]
        } else {
            vec![]
        },
        rechecked: Some(rechecked.to_vec()),
    };
    holds(
        "nested field",
        &[
            at("x: u64", false, &["plain", "read"]),
            at("w: u64, x: u64", false, &["read"]),
            at("x: bool", true, &["read"]),
            at("x: u64", false, &[]),
        ],
        false,
    );
}

fn one_body_history() -> Vec<Revision> {
    let a = "fn one() -> u64 { 1u64 }\nfn two() -> u64 { 2u64 }\nfn three() -> u64 { one() }\n";
    let b = a.replace("{ 1u64 }", "{ 1u64 + 0u64 }");
    vec![
        revision(&[("main", a)], &[], &["one", "three", "two"]),
        revision(&[("main", &b)], &[], &["one"]),
        revision(&[("main", a)], &[], &[]),
    ]
}

/// A one-body edit with its signature unchanged rechecks that body alone, and
/// restoring the retained revision rechecks nothing.
#[test]
fn a_one_body_edit_and_its_revert_recheck_exactly_that_body_then_none() {
    holds("one body", &one_body_history(), false);
}

/// A stale record surviving a real dependency edit fails the checker. The
/// edit moves the inner field without changing any diagnostic, so only the
/// record comparison can catch it.
#[test]
fn an_omitted_dependency_fails_the_history_checker() {
    let history = [
        Revision {
            files: nested("x: u64"),
            refused: vec![],
            rechecked: Some(vec!["plain", "read"]),
        },
        Revision {
            files: nested("w: u64, x: u64"),
            refused: vec![],
            rechecked: Some(vec!["read"]),
        },
    ];
    let observed = walk(&history, false, None);
    let (base, (edited, fresh)) = (&observed[0].0, &observed[1]);
    judge(edited, fresh, &history[1], &app_module).unwrap();
    let read = DefPath::from_full("app@1/main/read").unwrap();
    assert_ne!(base.records[&read], edited.records[&read]);
    assert_eq!(base.diagnostics, edited.diagnostics);
    // What a key without the consumer's header closure would produce: the
    // consumer's record from before the edit, and no recheck.
    let mut stale = edited.clone();
    stale.records.insert(read.clone(), base.records[&read]);
    stale.rechecked.retain(|name| name != "read");
    assert!(matches!(
        judge(&stale, fresh, &history[1], &app_module),
        Err(Violation::Fresh("records"))
    ));
}

/// Rechecking every body reproduces every output and still fails the
/// checker, on work alone.
#[test]
fn wholesale_invalidation_fails_the_history_checker_on_work_alone() {
    let history = one_body_history();
    let observed = walk(&history, false, Some(1));
    let (warm, fresh) = &observed[1];
    assert!(warm.diagnostics == fresh.diagnostics && warm.records == fresh.records);
    assert_eq!((warm.root, warm.published), (fresh.root, fresh.published));
    assert!(matches!(
        judge(warm, fresh, &history[1], &app_module),
        Err(Violation::Work { ref rechecked, .. }) if rechecked == &["one", "three", "two"]
    ));
}

/// A program grant is decided after the bodies, from the manifest: adding and
/// removing it moves the entry's capability refusal and rechecks no body.
#[test]
fn a_program_grant_edit_moves_the_refusal_and_rechecks_no_body() {
    let dir = tempfile::tempdir().unwrap();
    let app = dir.path().join("app");
    std::fs::create_dir(&app).unwrap();
    let libraries = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../core");
    let main = "pub fn main(a: Args, c: Clock) -> Result[(), Exit] { Ok(()) }\n";
    let other = "pub fn unrelated() -> u64 { 42u64 }\n";
    std::fs::write(app.join("main.hirsel"), main).unwrap();
    std::fs::write(app.join("other.hirsel"), other).unwrap();
    let manifest = |grants: &str| {
        format!(
            "pkg_v1.Package(\n    name: \"example.com/demo\",\n    version: \"1.0.0\",\n    min_hirsel: \"0.6.0\",\n    charge: ChargeV1,\n    sources: [(\"main.hirsel\", \"main\"), (\"other.hirsel\", \"other\")],\n    dependencies: [],\n    program: Some(Program(grants: Some([{grants}]))),\n)\n"
        )
    };
    // A manifest package's sites name their files.
    let module_of = |file: &str| format!("{file}.hirsel");
    let modules = vec![module_of("main"), module_of("other")];
    let check = |grants: &str, store: &Path| {
        std::fs::write(app.join("hirsel.hcfg"), manifest(grants)).unwrap();
        let request = CheckRequest::program(&app, &libraries, store).unwrap();
        let product = Driver::new(hirsel_compiler_id::IDENTITY)
            .check(request, &mut Meter::new(false))
            .unwrap();
        let refused: Vec<_> = product
            .machine_diagnostics()
            .unwrap()
            .into_iter()
            .filter(|d| d.rule.as_deref() == Some("CAP-4"))
            .filter_map(|d| d.repair)
            .collect();
        (observe(&product, store, &modules), refused)
    };
    let param = main.find("c: Clock").unwrap();
    let files = vec![("main", main.to_owned()), ("other", other.to_owned())];
    let warm = dir.path().join("warm");
    for (i, (grants, refused, rechecked)) in [
        // The cold revision checks core's and std's bodies too.
        ("", true, None),
        ("Clock", false, Some(vec![])),
        ("", true, Some(vec![])),
    ]
    .into_iter()
    .enumerate()
    {
        let (built, capability) = check(grants, &warm);
        let (fresh, fresh_capability) = check(grants, &dir.path().join(format!("fresh{i}")));
        let revision = Revision {
            files: files.clone(),
            refused: if refused {
                vec![("main", "CAP-4", param..param + 1)]
            } else {
                vec![]
            },
            rechecked,
        };
        if let Err(violation) = judge(&built, &fresh, &revision, &module_of) {
            panic!("grants [{grants}], revision {i}: {violation:?}");
        }
        assert_eq!(capability, fresh_capability);
        let expected = refused.then(|| crate::diagnostics::RepairFact::MissingGrant {
            capability: "Clock".to_owned(),
            param_name: "c".to_owned(),
            manifest_key: Some("program.grants".to_owned()),
        });
        assert_eq!(capability, Vec::from_iter(expected), "grants [{grants}]");
    }
}
