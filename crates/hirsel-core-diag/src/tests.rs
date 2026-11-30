use super::*;
#[path = "catalogue_source.rs"]
mod source;
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};
use syn::visit::{self, Visit};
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
fn test_only(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|a| {
        a.path().is_ident("test")
            || a.path().is_ident("cfg")
                && a.parse_args::<syn::Path>()
                    .is_ok_and(|p| p.is_ident("test"))
    })
}
#[derive(Default)]
struct References {
    ids: BTreeSet<String>,
    dir: PathBuf,
    /// The directory of the file being walked and whether the walk is in an inline module,
    /// which decide where a `#[path]` module is.
    file_dir: PathBuf,
    inline: bool,
}
impl References {
    fn string(&mut self, text: &str) {
        if source::rule_id(text) {
            self.ids.insert(text.into());
        }
        // Rule IDs must be literal members of a finite catalogue, not formatted IDs.
        assert!(
            !text.split_once('-').is_some_and(|(p, n)| !p.is_empty()
                && p.bytes().all(|b| b.is_ascii_uppercase())
                && n.starts_with('{')),
            "constructed diagnostic rule ID: {text}"
        );
    }
    fn tokens(&mut self, tokens: proc_macro2::TokenStream) {
        for token in tokens {
            match token {
                proc_macro2::TokenTree::Group(g) => self.tokens(g.stream()),
                proc_macro2::TokenTree::Literal(l) => {
                    if let Ok(s) = syn::parse2::<syn::LitStr>(proc_macro2::TokenStream::from(
                        proc_macro2::TokenTree::Literal(l),
                    )) {
                        self.string(&s.value());
                    }
                }
                _ => {}
            }
        }
    }
    /// Walks one module file. A `#[path]` file, like `mod.rs`, owns its own directory.
    fn file(&mut self, path: &Path, owns_directory: bool) {
        let tree = syn::parse_file(
            &fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display())),
        )
        .unwrap();
        let parent = path.parent().unwrap().to_owned();
        let dir = if owns_directory
            || matches!(
                path.file_name().unwrap().to_str().unwrap(),
                "lib.rs" | "main.rs" | "mod.rs"
            ) {
            parent.clone()
        } else {
            parent.join(path.file_stem().unwrap())
        };
        let old = (
            std::mem::replace(&mut self.dir, dir),
            std::mem::replace(&mut self.file_dir, parent),
            std::mem::replace(&mut self.inline, false),
        );
        self.visit_file(&tree);
        (self.dir, self.file_dir, self.inline) = old;
    }
}
impl<'ast> Visit<'ast> for References {
    fn visit_lit_str(&mut self, s: &'ast syn::LitStr) {
        self.string(&s.value());
    }
    fn visit_macro(&mut self, m: &'ast syn::Macro) {
        self.tokens(m.tokens.clone());
    }
    fn visit_item_fn(&mut self, f: &'ast syn::ItemFn) {
        if !test_only(&f.attrs) {
            visit::visit_item_fn(self, f);
        }
    }
    fn visit_item_mod(&mut self, m: &'ast syn::ItemMod) {
        if test_only(&m.attrs) {
            return;
        }
        let path_attribute = m.attrs.iter().find_map(|a| match &a.meta {
            syn::Meta::NameValue(syn::MetaNameValue {
                path,
                value:
                    syn::Expr::Lit(syn::ExprLit {
                        lit: syn::Lit::Str(s),
                        ..
                    }),
                ..
            }) if path.is_ident("path") => Some(s.value()),
            _ => None,
        });
        if let Some((_, items)) = &m.content {
            let old = (self.dir.clone(), std::mem::replace(&mut self.inline, true));
            self.dir.push(m.ident.to_string());
            for item in items {
                self.visit_item(item);
            }
            (self.dir, self.inline) = old;
        } else if let Some(relative) = path_attribute {
            // Rust resolves `#[path]` from the file's directory, or from the module
            // directory inside an inline module.
            let base = if self.inline {
                &self.dir
            } else {
                &self.file_dir
            };
            self.file(&base.join(relative), true);
        } else {
            let flat = self.dir.join(format!("{}.rs", m.ident));
            let path = if flat.exists() {
                flat
            } else {
                self.dir.join(m.ident.to_string()).join("mod.rs")
            };
            self.file(&path, false);
        }
    }
}
/// Closure: a rule the front end can emit has a spec heading, so `hirsel explain` and the
/// LSP know it, and a `// expect: refuse` case in core/front/cases. A rule shipped without
/// either, or a refusal relabelled to a rule no case refuses, goes red here.
#[test]
fn every_production_diagnostic_rule_is_catalogued_and_refused_by_a_case() {
    let mut references = References::default();
    for name in [
        "hirsel-core-syntax",
        "hirsel-core-resolve",
        "hirsel-core-front",
    ] {
        for root in ["lib.rs", "main.rs"] {
            let path = repo().join("crates").join(name).join("src").join(root);
            if path.exists() {
                references.file(&path, false);
            }
        }
    }
    assert!(!references.ids.is_empty());
    let uncatalogued = references
        .ids
        .iter()
        .filter(|id| rule(id).is_none())
        .collect::<Vec<_>>();
    assert!(
        uncatalogued.is_empty(),
        "production rules absent from current spec: {uncatalogued:?}"
    );
    let unrefused = references
        .ids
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
            if source::rule_id(id) && !references.ids.contains(id) {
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
    let mut refs = References::default();
    refs.visit_file(&tree);
    assert_eq!(
        refs.ids.into_iter().collect::<Vec<_>>(),
        ["LANG-7", "OWN-5"]
    );
}
