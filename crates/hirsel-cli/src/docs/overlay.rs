use super::{DocDocument, DocKind, IndexRecord, extract_keywords, parse_headings, truncate_chars};
use hirsel_core_driver::diagnostics::interface::{doc_comment, signature};
use hirsel_core_resolve::DefinitionKind;
use hirsel_core_syntax::{NodeKind, ParseMode, Symbols, parse};
use hirsel_pkg::package_content::Root;
use hirsel_pkg::package_files::{open_directory, walk};
use hirsel_pkg::package_lock::{self, RowKind, Rows};
use hirsel_pkg::package_manifest::{Dependency, Manifest};
use hirsel_pkg::package_store::{Entry, Transport};
use hirsel_pkg_registry::package_sources::PackageSources;
use serde::Serialize;
use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::io::{self, Read};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Component, Path, PathBuf};

const MAX_MANIFEST_BYTES: u64 = 1024 * 1024;
const MAX_LOCK_BYTES: u64 = 4 * 1024 * 1024;
const MAX_SOURCE_BYTES: u64 = 2 * 1024 * 1024;
const MAX_OVERLAY_FILES: usize = 512;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DocOrigin {
    Builtin {
        release: String,
        trust: &'static str,
    },
    Dependency {
        alias: String,
        package: String,
        version: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        root: Option<String>,
        trust: &'static str,
    },
}

impl DocOrigin {
    pub fn builtin(release: &str) -> Self {
        Self::Builtin {
            release: release.to_owned(),
            trust: "signed_release",
        }
    }

    pub fn human_label(&self) -> String {
        match self {
            Self::Builtin { .. } => "built-in".to_owned(),
            Self::Dependency {
                alias,
                package,
                version,
                ..
            } => format!("untrusted-dep:{alias} ({package} {version})"),
        }
    }

    pub fn banner(&self) -> Option<String> {
        match self {
            Self::Builtin { .. } => None,
            Self::Dependency {
                alias,
                package,
                version,
                root,
                ..
            } => {
                let root_note = root
                    .as_deref()
                    .map_or_else(String::new, |r| format!(", root {r}"));
                Some(format!(
                    "[untrusted third-party dependency: alias `{alias}` -> {package} {version}{root_note}; public declarations only]"
                ))
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OverlayWarning {
    pub field: Option<String>,
    pub message: String,
}

#[derive(Clone, Debug)]
pub struct OverlaidDoc {
    pub record: IndexRecord,
    pub document: DocDocument,
    pub origin: DocOrigin,
}

#[derive(Clone, Debug)]
pub(crate) struct LockedDependency {
    pub origin: DocOrigin,
    pub description: Option<String>,
    pub dependencies: Vec<String>,
    pub store: Option<PathBuf>,
}

#[derive(Clone, Debug, Default)]
pub struct DependencyOverlay {
    pub items: Vec<OverlaidDoc>,
    pub warnings: Vec<OverlayWarning>,
    pub(crate) locked: bool,
    pub(crate) dependencies: BTreeMap<String, LockedDependency>,
    pub(crate) source: Option<String>,
}

pub fn load_overlay(start_dir: &Path, package_store_override: Option<&Path>) -> DependencyOverlay {
    load_dependencies(start_dir, package_store_override, None)
}

pub(crate) fn load_dependencies(
    start_dir: &Path,
    package_store_override: Option<&Path>,
    selected: Option<(&str, Option<&str>)>,
) -> DependencyOverlay {
    let mut overlay = DependencyOverlay::default();
    let Some(discovered) = discover_manifests(start_dir, &mut overlay.warnings) else {
        return overlay;
    };
    let Some(pkg) = discovered.package else {
        return overlay;
    };

    let mut direct: Vec<(String, Dependency)> = Vec::new();
    for (alias, dep) in &pkg.dependencies {
        let resolved = match dep {
            Dependency::Inherited => match discovered.workspace_deps.get(alias) {
                Some(ws_dep) => ws_dep.clone(),
                None => continue,
            },
            other => other.clone(),
        };
        if matches!(resolved, Dependency::Toolchain(_)) {
            continue;
        }
        direct.push((alias.clone(), resolved));
    }
    if direct.is_empty() {
        return overlay;
    }

    let lock_path = discovered.workspace_dir.join(package_lock::NAME);
    let lock_bytes = match read_regular_nofollow(&lock_path, MAX_LOCK_BYTES) {
        Ok(Some(bytes)) => bytes,
        Ok(None) => {
            overlay.warnings.push(OverlayWarning {
                field: Some("hirsel.lock".into()),
                message: format!(
                    "no {} found at {}; showing built-in docs only (run `hirsel lock` to lock dependencies)",
                    package_lock::NAME,
                    lock_path.display()
                ),
            });
            return overlay;
        }
        Err(err) => {
            overlay.warnings.push(OverlayWarning {
                field: Some("hirsel.lock".into()),
                message: format!(
                    "unable to read {}: {err}; showing built-in docs only",
                    lock_path.display()
                ),
            });
            return overlay;
        }
    };

    let rows: Rows = match package_lock::parse_rows(&lock_bytes) {
        Ok(rows) => rows,
        Err(err) => {
            overlay.warnings.push(OverlayWarning {
                field: Some("hirsel.lock".into()),
                message: format!(
                    "ignoring unreadable {}: {err}; showing built-in docs only",
                    lock_path.display()
                ),
            });
            return overlay;
        }
    };

    overlay.locked = true;
    let primary_store = PackageSources::with_transport(
        package_store_override.map(Path::to_owned),
        Transport::offline(),
    )
    .ok();
    let vendor_dir = discovered.workspace_dir.join("vendor");
    let vendor_store = vendor_dir
        .is_dir()
        .then(|| {
            PackageSources::with_transport(Some(vendor_dir.clone()), Transport::offline()).ok()
        })
        .flatten();

    let mut files_seen = 0usize;
    let mut truncated = false;
    for (alias, dep) in direct {
        if selected.is_some_and(|(target, _)| alias != target) {
            continue;
        }
        let source_path = selected.and_then(|(_, path)| path);
        let dep_id = match &dep {
            Dependency::Published(id, _, _, _) | Dependency::Member(id, _, _) => id,
            Dependency::Toolchain(_) | Dependency::Inherited => continue,
        };
        let Some(row) = rows.get(dep_id) else {
            overlay.warnings.push(OverlayWarning {
                field: Some(alias.clone()),
                message: format!(
                    "dependency `{alias}` ({dep_id}) is absent from {}; skipping dependency overlay",
                    package_lock::NAME
                ),
            });
            continue;
        };

        match &row.kind {
            RowKind::Toolchain => continue,
            RowKind::Published { version, root, .. } => {
                let Some((lib, from_vendor)) =
                    read_locked_published(*root, primary_store.as_ref(), vendor_store.as_ref())
                else {
                    overlay.warnings.push(OverlayWarning {
                        field: Some(alias.clone()),
                        message: format!(
                            "locked dependency `{alias}` ({dep_id} {version}, root {root}) is not present in the local package store; built-in docs remain available"
                        ),
                    });
                    continue;
                };
                let origin = DocOrigin::Dependency {
                    alias: alias.clone(),
                    package: dep_id.to_string(),
                    version: version.to_string(),
                    root: Some(root.to_string()),
                    trust: "untrusted_third_party",
                };
                overlay.dependencies.insert(
                    alias.clone(),
                    LockedDependency {
                        origin: origin.clone(),
                        description: None,
                        dependencies: lib
                            .content
                            .bindings
                            .values()
                            .map(|(id, _)| id.to_string())
                            .collect(),
                        store: from_vendor.then(|| vendor_dir.clone()),
                    },
                );
                overlay.source = source_path
                    .and_then(|path| lib.content.files.get(path))
                    .filter(|file| file.bytes.len() <= MAX_SOURCE_BYTES as usize)
                    .and_then(|source| std::str::from_utf8(&source.bytes).ok())
                    .map(str::to_owned);
                let mut sources: Vec<(Vec<String>, String, String)> = Vec::new();
                for (rel_path, source) in &lib.content.files {
                    if files_seen >= MAX_OVERLAY_FILES {
                        truncated = true;
                        break;
                    }
                    files_seen += 1;
                    if let Ok(text) = std::str::from_utf8(&source.bytes) {
                        sources.push((source.module.clone(), rel_path.clone(), text.to_owned()));
                    }
                }
                extract_package_overlay(&alias, &origin, &sources, &mut overlay.items);
            }
            RowKind::Member { version, dir, .. } => {
                let Some(member_root) = contained_subdir(&discovered.workspace_dir, dir) else {
                    overlay.warnings.push(OverlayWarning {
                        field: Some(alias.clone()),
                        message: format!(
                            "locked workspace dependency `{alias}` path `{dir}` escapes workspace root; skipping"
                        ),
                    });
                    continue;
                };
                let manifest_path = member_root.join("hirsel.hcfg");
                let Ok(Some(manifest_bytes)) =
                    read_regular_nofollow(&manifest_path, MAX_MANIFEST_BYTES)
                else {
                    overlay.warnings.push(OverlayWarning {
                        field: Some(alias.clone()),
                        message: format!(
                            "locked workspace dependency `{alias}` manifest missing at {}; skipping",
                            manifest_path.display()
                        ),
                    });
                    continue;
                };
                let (_, parsed) = Manifest::classify(&manifest_bytes, &manifest_path);
                let Ok(member_manifest) = parsed else {
                    overlay.warnings.push(OverlayWarning {
                        field: Some(alias.clone()),
                        message: format!(
                            "locked workspace dependency `{alias}` manifest is invalid; skipping"
                        ),
                    });
                    continue;
                };
                let Some(member_pkg) = member_manifest.package else {
                    continue;
                };
                let origin = DocOrigin::Dependency {
                    alias: alias.clone(),
                    package: dep_id.to_string(),
                    version: version.to_string(),
                    root: None,
                    trust: "untrusted_third_party",
                };
                overlay.dependencies.insert(
                    alias.clone(),
                    LockedDependency {
                        origin: origin.clone(),
                        description: member_pkg.description,
                        dependencies: member_pkg.dependencies.keys().cloned().collect(),
                        store: vendor_store.as_ref().map(|_| vendor_dir.clone()),
                    },
                );
                if let Some(path) =
                    source_path.filter(|path| member_pkg.sources.contains_key(*path))
                {
                    overlay.source = locked_source(&discovered.workspace_dir, dir, path);
                }
                let mut sources = Vec::new();
                for (rel_file, module_path) in &member_pkg.sources {
                    if files_seen >= MAX_OVERLAY_FILES {
                        truncated = true;
                        break;
                    }
                    files_seen += 1;
                    let Some(full) = contained_subdir(&member_root, rel_file) else {
                        continue;
                    };
                    if let Ok(Some(bytes)) = read_regular_nofollow(&full, MAX_SOURCE_BYTES)
                        && let Ok(text) = String::from_utf8(bytes)
                    {
                        sources.push((module_path.clone(), rel_file.clone(), text));
                    }
                }
                extract_package_overlay(&alias, &origin, &sources, &mut overlay.items);
            }
        }
    }

    if truncated {
        overlay.warnings.push(OverlayWarning {
            field: Some("hirsel.lock".into()),
            message: format!("dependency overlay reached its {MAX_OVERLAY_FILES}-file limit"),
        });
    }
    overlay
}

fn locked_source(workspace: &Path, member: &str, path: &str) -> Option<String> {
    let workspace = open_directory(workspace).ok()?;
    let member = walk(&workspace, Path::new(member)).ok()?.directory().ok()?;
    let (bytes, _) = walk(&member, Path::new(path))
        .ok()?
        .read_vec(MAX_SOURCE_BYTES as usize)
        .ok()?;
    String::from_utf8(bytes).ok()
}

fn read_locked_published(
    root: Root,
    primary: Option<&PackageSources>,
    vendor: Option<&PackageSources>,
) -> Option<(hirsel_pkg::package_content::Library, bool)> {
    [(vendor, true), (primary, false)]
        .into_iter()
        .find_map(|(store, from_vendor)| match store?.cache.read(root).ok()? {
            Entry::Present(lib) => Some((lib, from_vendor)),
            _ => None,
        })
}

struct DiscoveredManifests {
    workspace_dir: PathBuf,
    package: Option<hirsel_pkg::package_manifest::Package>,
    workspace_deps: BTreeMap<String, Dependency>,
}

fn discover_manifests(
    start_dir: &Path,
    warnings: &mut Vec<OverlayWarning>,
) -> Option<DiscoveredManifests> {
    let mut cursor = start_dir.to_path_buf();
    let mut first_pkg: Option<(PathBuf, hirsel_pkg::package_manifest::Package)> = None;
    let mut workspace: Option<(PathBuf, BTreeMap<String, Dependency>)> = None;

    for _ in 0..64 {
        let manifest_path = cursor.join("hirsel.hcfg");
        if let Ok(Some(bytes)) = read_regular_nofollow(&manifest_path, MAX_MANIFEST_BYTES) {
            let (is_ws, parsed) = Manifest::classify(&bytes, &manifest_path);
            match parsed {
                Ok(manifest) => {
                    if first_pkg.is_none()
                        && let Some(pkg) = manifest.package
                    {
                        first_pkg = Some((cursor.clone(), pkg));
                    }
                    if is_ws {
                        let ws_deps = manifest
                            .workspace
                            .map(|w| w.dependencies)
                            .unwrap_or_default();
                        workspace = Some((cursor.clone(), ws_deps));
                        break;
                    }
                }
                Err(err) => {
                    warnings.push(OverlayWarning {
                        field: Some("hirsel.hcfg".into()),
                        message: format!(
                            "ignoring unreadable {}: {err}; showing built-in docs only",
                            manifest_path.display()
                        ),
                    });
                    return None;
                }
            }
        }
        let Some(parent) = cursor.parent() else {
            break;
        };
        if parent == cursor {
            break;
        }
        cursor = parent.to_path_buf();
    }

    match (first_pkg, workspace) {
        (Some((_, pkg)), Some((ws_dir, ws_deps))) => Some(DiscoveredManifests {
            workspace_dir: ws_dir,
            package: Some(pkg),
            workspace_deps: ws_deps,
        }),
        (Some((pkg_dir, pkg)), None) => Some(DiscoveredManifests {
            workspace_dir: pkg_dir,
            package: Some(pkg),
            workspace_deps: BTreeMap::new(),
        }),
        _ => None,
    }
}

fn extract_package_overlay(
    alias: &str,
    origin: &DocOrigin,
    sources: &[(Vec<String>, String, String)],
    out: &mut Vec<OverlaidDoc>,
) {
    struct Module {
        doc: Option<String>,
        declarations: Vec<(String, &'static str, String, Option<String>)>,
    }
    let mut by_module: BTreeMap<String, Module> = BTreeMap::new();
    let mut symbols = Symbols::default();

    for (module_path, _rel_file, text) in sources {
        let mod_name = if module_path.is_empty() {
            alias.to_owned()
        } else {
            module_path.join("/")
        };
        let parsed = parse(text, ParseMode::Source, &mut symbols);
        let module = by_module.entry(mod_name).or_insert_with(|| Module {
            doc: parsed
                .syntax
                .module_doc()
                .ok()
                .flatten()
                .map(|doc| doc.text),
            declarations: Vec::new(),
        });
        for item in parsed.syntax.items() {
            let root = item.tree.node(item.root);
            let children = item.tree.children(item.root);
            let is_public = children
                .iter()
                .any(|&child| item.tree.node(child).kind == NodeKind::Public);
            if !is_public {
                continue;
            }
            let (def_kind, kind_str) = match root.kind {
                NodeKind::Function => (DefinitionKind::Function, "function"),
                NodeKind::Constant => (DefinitionKind::Constant, "constant"),
                NodeKind::TypeDecl | NodeKind::ResourceType | NodeKind::ScopedType => {
                    (DefinitionKind::Type, "type")
                }
                _ => continue,
            };
            let Some(name_tok) = root.token else {
                continue;
            };
            let span = item.token_span(name_tok);
            let start = (item.file_offset + span.start) as usize;
            let end = (item.file_offset + span.end) as usize;
            let Some(name) = item.text.get(start..end) else {
                continue;
            };
            if name.is_empty() {
                continue;
            }
            let opaque = children
                .iter()
                .any(|&child| item.tree.node(child).kind == NodeKind::Opaque);
            let sig = signature(item, def_kind, opaque).to_owned();
            let doc = doc_comment(item);
            module
                .declarations
                .push((name.to_owned(), kind_str, sig, doc));
        }
    }

    let pkg_label = match origin {
        DocOrigin::Dependency { package, .. } => Some(package.clone()),
        DocOrigin::Builtin { .. } => None,
    };

    for (
        mod_name,
        Module {
            doc,
            declarations: decls,
        },
    ) in by_module
    {
        let mod_id = format!("dep/{alias}/{mod_name}");
        let mut mod_md = format!("# `{alias}/{mod_name}`\n\n");
        if let Some(doc) = &doc {
            mod_md.push_str(doc);
            mod_md.push_str("\n\n");
        }
        for (name, kind_str, sig, doc) in &decls {
            let sym_id = format!("dep/{alias}/{mod_name}/{name}");
            let mut sym_md =
                format!("# `{alias}/{mod_name}/{name}` ({kind_str})\n\n```hirsel\n{sig}\n```\n");
            if let Some(doc_text) = doc {
                sym_md.push('\n');
                sym_md.push_str(doc_text);
                sym_md.push('\n');
            }
            let summary = doc.as_deref().map_or_else(
                || truncate_chars(sig, 220),
                |d| truncate_chars(d.lines().next().unwrap_or(sig), 220),
            );
            let keywords = extract_keywords(
                &[alias, &mod_name, name, sig, doc.as_deref().unwrap_or("")],
                24,
            );
            let headings = parse_headings(&sym_md);
            out.push(OverlaidDoc {
                record: IndexRecord {
                    id: sym_id.clone(),
                    section: "dep".into(),
                    kind: DocKind::Symbol,
                    title: format!("{alias}/{mod_name}/{name}"),
                    summary,
                    source_path: format!("dep:{alias}"),
                    dump_path: String::new(),
                    package: pkg_label.clone(),
                    signature: Some(sig.clone()),
                    headings: headings.clone(),
                    keywords,
                },
                document: DocDocument {
                    id: sym_id,
                    title: format!("{alias}/{mod_name}/{name}"),
                    kind: DocKind::Symbol,
                    source_path: format!("dep:{alias}"),
                    dump_path: String::new(),
                    text: sym_md,
                    headings,
                },
                origin: origin.clone(),
            });
            mod_md.push_str(&format!("- `{name}` (`{kind_str}`): `{sig}`\n"));
        }

        let mod_headings = parse_headings(&mod_md);
        let doc = doc.as_deref().unwrap_or("");
        let mod_summary = doc.lines().next().map_or_else(
            || {
                format!(
                    "{} public declarations in `{alias}/{mod_name}`.",
                    decls.len()
                )
            },
            |line| truncate_chars(line, 220),
        );
        let mod_keywords = extract_keywords(&[alias, &mod_name, &mod_summary, doc], 24);
        out.push(OverlaidDoc {
            record: IndexRecord {
                id: mod_id.clone(),
                section: "dep".into(),
                kind: DocKind::Module,
                title: format!("{alias}/{mod_name}"),
                summary: mod_summary,
                source_path: format!("dep:{alias}"),
                dump_path: String::new(),
                package: pkg_label.clone(),
                signature: None,
                headings: mod_headings.clone(),
                keywords: mod_keywords,
            },
            document: DocDocument {
                id: mod_id,
                title: format!("{alias}/{mod_name}"),
                kind: DocKind::Module,
                source_path: format!("dep:{alias}"),
                dump_path: String::new(),
                text: mod_md,
                headings: mod_headings,
            },
            origin: origin.clone(),
        });
    }
}

fn contained_subdir(root: &Path, relative: &str) -> Option<PathBuf> {
    let rel = Path::new(relative);
    if rel.is_absolute()
        || !rel
            .components()
            .all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
    {
        return None;
    }
    Some(root.join(rel))
}

fn read_regular_nofollow(path: &Path, limit: u64) -> io::Result<Option<Vec<u8>>> {
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)
    {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err),
    };
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "expected a regular file",
        ));
    }
    if meta.len() > limit {
        return Err(io::Error::new(
            io::ErrorKind::FileTooLarge,
            format!("file exceeds {limit}-byte read bound"),
        ));
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    file.take(limit.saturating_add(1)).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(io::Error::new(
            io::ErrorKind::FileTooLarge,
            format!("file exceeds {limit}-byte read bound"),
        ));
    }
    Ok(Some(bytes))
}
