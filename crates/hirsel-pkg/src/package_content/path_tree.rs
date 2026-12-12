use crate::package_dir::path_rule;
use std::collections::BTreeMap;

#[derive(Default)]
pub struct PathTree {
    // Each key is a folded component prefix. The first complete path that
    // introduced it supplies the spelling for any diagnostic.
    prefixes: BTreeMap<String, (String, String, bool)>,
}

impl PathTree {
    pub fn insert(&mut self, path: &str) -> Result<(), String> {
        let mut prefix = String::new();
        let mut components = path.split('/').peekable();
        while let Some(component) = components.next() {
            if !prefix.is_empty() {
                prefix.push('/');
            }
            prefix.push_str(&component.to_ascii_lowercase());
            let file = components.peek().is_none();
            if let Some((spelling, first, prior_file)) = self.prefixes.get(&prefix) {
                match (*prior_file, file) {
                    (true, true) if path == first => {
                        return Err(format!("{path:?} is named twice"));
                    }
                    (true, true) => {
                        return Err(format!("{first:?} and {path:?} differ only in case"));
                    }
                    (true, false) => {
                        return Err(format!(
                            "{first:?} is a file and also a directory of {path:?}"
                        ));
                    }
                    (false, true) => {
                        return Err(format!(
                            "{path:?} is a file and also a directory of {first:?}"
                        ));
                    }
                    (false, false) if spelling != component => {
                        return Err(format!(
                            "{first:?} and {path:?} spell directory {spelling:?} differently"
                        ));
                    }
                    _ => {}
                }
            } else {
                self.prefixes
                    .insert(prefix.clone(), (component.into(), path.into(), file));
            }
        }
        Ok(())
    }
}

pub(crate) fn admit_path(paths: &mut PathTree, path: &str, suffix: &str) -> Result<(), String> {
    path_rule(path, suffix)
        .and_then(|()| paths.insert(path))
        .map_err(|rule| format!("bad path {path:?}: {rule}"))
}
