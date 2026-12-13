//! FFI-2 and FFI-10 foreign module rows of a package manifest.
use super::{Archive, Code, Foreign};
use crate::package_content::{symbol_prefix, target_name};
use crate::package_dir::{module_path, path_rule};
use hirsel_config_schema::pkg_v1 as cfg;
use hirsel_core_ids::Sha256Digest;
use hirsel_core_ids::hirsel_version::Core;
use std::collections::{BTreeMap, BTreeSet};

/// Checks each foreign row and lists its files beside the package's other paths.
pub(super) fn modules<'a>(
    modules: &'a BTreeMap<String, cfg::ForeignModule>,
    sources: &BTreeMap<String, Vec<String>>,
    test_sources: &BTreeMap<String, Vec<String>>,
    min_hirsel: Option<Core>,
    listed: &mut Vec<(&'a str, String)>,
) -> Result<BTreeMap<Vec<String>, Foreign>, String> {
    let mut prefixes = BTreeSet::new();
    let mut archive_paths = BTreeSet::new();
    let mut foreign = BTreeMap::new();
    for (name, module) in modules {
        let field = format!("foreign.{name}");
        let symbols = match module {
            cfg::ForeignModule::Native { symbols, .. }
            | cfg::ForeignModule::Contained { symbols, .. } => symbols,
        };
        let components = module_path(name)
            .ok_or_else(|| format!("{field}: {name:?} is not a module path"))?;
        let count = sources.values().filter(|path| **path == components).count();
        if count != 1 {
            return Err(format!("{field}: module {name} is formed by {count} files"));
        }
        if test_sources.values().any(|path| *path == components) {
            return Err(format!("{field}: a test-only file joins module {name}"));
        }
        if !symbol_prefix(symbols) || !prefixes.insert(symbols) {
            return Err(format!("{field}.symbols: bad symbol prefix {:?}", symbols));
        }
        let code = match module {
            cfg::ForeignModule::Contained {
                file,
                sha256,
                imports,
                ..
            } => {
                path_rule(file, ".wasm").map_err(|rule| {
                    format!("{field}: {:?} breaks the path rules: {rule}", file)
                })?;
                if !archive_paths.insert(file) {
                    return Err(format!("{field}: {:?} is named by two rows", file));
                }
                listed.push((file, field.clone()));
                let pin = Sha256Digest::parse(sha256).ok_or_else(|| {
                    format!("{field}.module: sha256 must be 64 lower-case hex digits")
                })?;
                let mut bound = BTreeMap::new();
                for (namespace, target) in imports.iter().flatten() {
                    let path = module_path(target)
                        .filter(|path| {
                            sources.values().any(|source| source == path)
                                && !test_sources.values().any(|source| source == path)
                                && !modules
                                    .keys()
                                    .any(|name| module_path(name).as_ref() == Some(path))
                        })
                        .ok_or_else(|| {
                            format!(
                                "{field}.imports: {namespace:?} must name an ordinary source module of this package, found {target:?}"
                            )
                        })?;
                    // The reader refuses a duplicate map key, so each namespace is new.
                    bound.insert(namespace.clone(), path);
                }
                Code::Wasm {
                    module: Archive {
                        file: file.clone(),
                        pin,
                        system: Vec::new(),
                    },
                    imports: bound,
                }
            }
            cfg::ForeignModule::Native {
                thread, archives, ..
            } => {
                let thread = match thread {
                    None | Some(cfg::Thread::Any) => hirsel_core_ids::ForeignThread::Any,
                    Some(cfg::Thread::Own) => hirsel_core_ids::ForeignThread::Own,
                    Some(cfg::Thread::Initial) => hirsel_core_ids::ForeignThread::Initial,
                };
                let mut rows = BTreeMap::new();
                for row in archives {
                    if !target_name(&row.target) {
                        return Err(format!("{field}.archives: bad target {:?}", row.target));
                    }
                    path_rule(&row.file, ".a").map_err(|rule| {
                        format!("{field}: {:?} breaks the path rules: {rule}", row.file)
                    })?;
                    if !archive_paths.insert(&row.file) {
                        return Err(format!(
                            "{field}: {:?} is named by two archive rows",
                            row.file
                        ));
                    }
                    listed.push((&row.file, field.clone()));
                    let pin = Sha256Digest::parse(&row.sha256).ok_or_else(|| {
                        format!("{field}.archives: sha256 must be 64 lower-case hex digits")
                    })?;
                    let mut system = BTreeSet::new();
                    for library in row.system.iter().flatten() {
                        crate::system_libraries::admit(
                            &row.target,
                            library,
                            min_hirsel,
                            &field,
                        )?;
                        if !system.insert(library.clone()) {
                            return Err(format!(
                                "{field}: system library {library:?} is declared twice for {}",
                                row.target
                            ));
                        }
                    }
                    let archive = Archive {
                        file: row.file.clone(),
                        pin,
                        system: system.into_iter().collect(),
                    };
                    if rows.insert(row.target.clone(), archive).is_some() {
                        return Err(format!("{field}.archives: two rows for {}", row.target));
                    }
                }
                Code::Native {
                    thread,
                    archives: rows,
                }
            }
        };
        foreign.insert(
            components,
            Foreign {
                symbols: symbols.clone(),
                code,
            },
        );
    }
    Ok(foreign)
}
