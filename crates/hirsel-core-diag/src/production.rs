use super::source;
use std::path::Path;
use std::{collections::BTreeSet, fs, path::PathBuf};
use syn::visit::{self, Visit};

fn test_only(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|a| {
        a.path().is_ident("test")
            || a.path().is_ident("cfg")
                && a.parse_args::<syn::Path>()
                    .is_ok_and(|p| p.is_ident("test"))
    })
}
#[derive(Default)]
pub(super) struct References {
    pub(super) ids: BTreeSet<String>,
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
    pub(super) fn file(&mut self, path: &Path, owns_directory: bool) {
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

pub(super) fn rules(repo: &Path) -> BTreeSet<String> {
    let mut references = References::default();
    for name in [
        "hirsel-core-syntax",
        "hirsel-core-resolve",
        "hirsel-core-front",
    ] {
        for root in ["lib.rs", "main.rs"] {
            let path = repo.join("crates").join(name).join("src").join(root);
            if path.exists() {
                references.file(&path, false);
            }
        }
    }
    references.ids
}
