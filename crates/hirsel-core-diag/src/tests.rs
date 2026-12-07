use super::*;
#[path = "catalogue_source.rs"]
mod source;
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};
use syn::visit::Visit;
#[path = "production.rs"]
mod production;
fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}
#[test]
fn catalogue_is_current_spec_with_no_separate_guidance() {
    let expected = source::read(&repo().join("docs/spec")).unwrap();
    assert_eq!(rules().len(), expected.len());
    for (actual, expected) in rules().iter().zip(expected) {
        assert_eq!(
            (
                actual.id,
                actual.title,
                actual.spec_file,
                actual.anchor,
                actual.statement
            ),
            (
                expected.id.as_str(),
                expected.title.as_str(),
                expected.spec_file.as_str(),
                expected.anchor.as_str(),
                expected.statement.as_str()
            )
        );
        assert_eq!(rule(actual.id), Some(actual));
    }
    assert_eq!(rule("LANG-7").unwrap().title, "Names");
    assert_eq!(rule("LANG-7").unwrap().anchor, "lang-7-names");
    assert_eq!(rule("NOT-A-RULE"), None);
    let json = serde_json::to_value(rule("LANG-7").unwrap()).unwrap();
    assert_eq!(json["spec_file"], "docs/spec/language.md");
}

#[test]
fn fail_15_lists_unit_socket() {
    let fail_15 = rule("FAIL-15").unwrap();
    let spec = fs::read_to_string(repo().join(fail_15.spec_file)).unwrap();
    let (_, chapter) = spec.split_once("### FAIL-15: Run stops\n").unwrap();
    let body = chapter.split("\n### ").next().unwrap();
    assert!(body.lines().any(|line| line.ends_with("| `UnitSocket` |")));
}

#[test]
fn examples_assert_the_requested_rule() {
    // The corpus has explicit LANG-11 refusal cases, including body/arity.hirsel.
    example("LANG-11").expect("checked LANG-11 example");
    for rule in rules() {
        let Some(example) = example(rule.id) else {
            continue;
        };
        let mut refused = false;
        for assertion in example.assertions {
            let mut words = assertion.split_whitespace();
            assert_eq!(words.next(), Some("//"));
            assert_eq!(words.next(), Some("expect:"));
            refused |= words.next() == Some("refuse");
            assert_eq!(words.next(), Some(rule.id), "{}", example.path);
        }
        assert!(refused, "{} has no refusal for {}", example.path, rule.id);
    }
}

#[test]
fn shaped_explanations_select_only_asserted_examples() {
    let mut_arg = example_for("OWN-7", "unmarked | mut").unwrap();
    let moved_view = example_for("OWN-7", "view | take").unwrap();
    assert_ne!(mut_arg.path, moved_view.path);
    for (example, needed) in [(mut_arg, "unmarked | mut"), (moved_view, "view | take")] {
        assert!(
            example.assertions.iter().any(
                |row| row.starts_with("// expect: compared OWN-7 at ") && row.ends_with(needed)
            )
        );
    }
    let missing = example_for("LANG-17", "missing_pattern").unwrap();
    assert!(
        missing
            .assertions
            .iter()
            .any(|row| row.starts_with("// expect: shape LANG-17 at ")
                && row.ends_with(" | missing_pattern"))
    );
    assert!(example_for("OWN-7", "view | mut").is_none());
}

#[test]
fn headings_ignore_examples_and_paragraphs_preserve_spec_words() {
    let entries = source::extract("docs/spec/example.md", "# Intro\n### TEST-1: A `thing`\n\n```hirsel\n### FAKE-9: Not a rule\n```\n\nThe first\nparagraph.\n\nLater detail.\n### TEST-2: More\n\nOther statement.\n").unwrap();
    assert_eq!(
        entries
            .iter()
            .map(|e| (e.id.as_str(), e.anchor.as_str(), e.statement.as_str()))
            .collect::<Vec<_>>(),
        [
            ("TEST-1", "test-1-a-thing", "The first paragraph."),
            ("TEST-2", "test-2-more", "Other statement.")
        ]
    );
    // A `##` rule keeps its deeper subsections; a nested rule heading starts its own entry,
    // and a non-rule heading at the rule's level ends it.
    let levels = source::extract("x", "## TEST-3: Outer\n### Detail\n\nOuter words.\n### TEST-4: Inner\n\nInner words.\n## Other\n\nNot a rule.\n").unwrap();
    assert_eq!(
        levels
            .iter()
            .map(|e| (e.id.as_str(), e.statement.as_str()))
            .collect::<Vec<_>>(),
        [("TEST-3", "Outer words."), ("TEST-4", "Inner words.")]
    );
    assert!(source::extract("x", "### TEST-1: Empty\n\n```\ncode\n```\n").is_err());
    assert!(source::extract("x", "### TEST-1: Broken\n\n```\nnever closed\n").is_err());
}
/// Closure: a rule the front end can emit has a spec heading, so `hirsel explain` and the
/// LSP know it, and a `// expect: refuse` case in core/front/cases. A rule shipped without
/// either, or a refusal relabelled to a rule no case refuses, goes red here.
#[test]
fn every_production_diagnostic_rule_is_catalogued_and_refused_by_a_case() {
    let references = production::rules(&repo());
    assert!(!references.is_empty());
    let uncatalogued = references
        .iter()
        .filter(|id| rule(id).is_none())
        .collect::<Vec<_>>();
    assert!(
        uncatalogued.is_empty(),
        "production rules absent from current spec: {uncatalogued:?}"
    );
    let unrefused = references
        .iter()
        .filter(|id| example(id).is_none())
        .collect::<Vec<_>>();
    assert!(
        unrefused.is_empty(),
        "production rules with no `// expect: refuse` case in core/front/cases: {unrefused:?}"
    );
    // Rule IDs stay stable (docs/spec/index.md): an ID the spec shows refusing a program
    // stays emitted until the spec retires that refusal. A rule dropped or renamed in source
    // alone goes red here.
    let mut vanished = BTreeSet::new();
    for entry in fs::read_dir(repo().join("docs/spec")).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|extension| extension != "md") {
            continue;
        }
        let text = fs::read_to_string(&path).unwrap();
        for comment in text.split("// refused:").skip(1) {
            let id = comment
                .split_whitespace()
                .next()
                .unwrap_or("")
                .trim_end_matches(|c: char| !c.is_ascii_alphanumeric());
            if source::rule_id(id) && !references.contains(id) {
                vanished.insert(format!(
                    "{id} (docs/spec/{})",
                    path.file_name().unwrap().to_string_lossy()
                ));
            }
        }
    }
    assert!(
        vanished.is_empty(),
        "rules the spec shows refused that production source no longer emits: {vanished:?}"
    );
}
#[test]
fn production_walk_excludes_test_modules_and_includes_macro_literals() {
    let tree = syn::parse_file("fn f(){refuse(\"LANG-7\");} macro_rules! r {()=>{ refuse(\"OWN-5\") }} #[cfg(test)] mod tests { fn f(){refuse(\"FAKE-999\");} }").unwrap();
    let mut refs = production::References::default();
    refs.visit_file(&tree);
    assert_eq!(
        refs.ids.into_iter().collect::<Vec<_>>(),
        ["LANG-7", "OWN-5"]
    );
}
