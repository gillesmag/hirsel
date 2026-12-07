use crate::fs::atomic_write;
use crate::package_content::Id;
use crate::package_files::{Captured, FileId, WalkError, open_directory, walk};
use crate::package_resolve::Resolution;
use crate::package_workspace::Workspace;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use crate::package_manifest::name::Version;
use hirsel_pkg::package_lock::{
    LEGACY_TOML_REFUSAL, LockSource, Mode, NAME, Row, RowKind, Rows, TEST_NAME, TestedOverride,
    differences, encode, encode_named, is_legacy_toml,
};

fn std_row(rows: &mut Rows) {
    let toolchain = Id {
        name: "std".into(),
        major: 1,
    };
    if rows.values().any(|row| row.edges.contains(&toolchain)) {
        rows.insert(
            toolchain,
            Row {
                kind: RowKind::Toolchain,
                edges: BTreeSet::new(),
            },
        );
    }
}

pub fn make_rows(resolution: &Resolution) -> Rows {
    let mut rows = BTreeMap::new();
    let exact: BTreeSet<_> = resolution
        .workspace
        .members
        .values()
        .flat_map(|member| {
            member.edges.iter().filter_map(|(id, edge)| {
                matches!(edge, crate::package_workspace::Edge::Published(_, _)).then_some(id)
            })
        })
        .chain(resolution.libraries.values().flat_map(|library| {
            library
                .content
                .bindings
                .values()
                .filter_map(|(id, binding)| {
                    matches!(binding, crate::package_content::Binding::Exact(_)).then_some(id)
                })
        }))
        .collect();
    for (id, member) in &resolution.workspace.members {
        if member.supplied() {
            continue;
        }
        let dir = if member.directory.as_os_str().is_empty() {
            "."
        } else {
            member.directory.to_str().unwrap()
        };
        rows.insert(
            id.clone(),
            Row {
                kind: RowKind::Member {
                    version: member.package.version.clone(),
                    dir: dir.to_owned(),
                    exact_root: resolution
                        .published
                        .get(id)
                        .copied()
                        .filter(|_| exact.contains(id)),
                },
                edges: member.edges.keys().cloned().collect(),
            },
        );
    }
    for (id, root) in &resolution.published {
        if rows.contains_key(id) {
            continue;
        }
        let content = &resolution.libraries[root].content;
        let edges = content.edges();
        let tested = edges
            .iter()
            .filter_map(|(edge, recorded)| {
                let recorded = (*recorded)?;
                (resolution.published.get(edge) != Some(&recorded)).then(|| TestedOverride {
                    edge: edge.clone(),
                    root: recorded,
                })
            })
            .collect();
        rows.insert(
            id.clone(),
            Row {
                kind: RowKind::Published {
                    version: content.version.clone(),
                    root: *root,
                    source: resolution.source(*root),
                    tested,
                },
                edges: edges.into_keys().collect(),
            },
        );
    }
    for id in &resolution.toolchain {
        rows.insert(
            id.clone(),
            Row {
                kind: RowKind::Toolchain,
                edges: crate::package_content::toolchain_bindings(id)
                    .expect("a resolved toolchain package is supplied")
                    .into_keys()
                    .collect(),
            },
        );
    }
    std_row(&mut rows);
    rows
}

/// The lock of a fresh package binding `dependencies`, each a toolchain package: the rows
/// `make_rows` derives for it, with the published packages the toolchain pins read from the
/// toolchain's vendored store.
pub fn scaffold(name: &str, version: Version, dependencies: &[&str]) -> String {
    use crate::package_content::{toolchain_bindings, toolchain_supply};
    let edges: BTreeSet<_> = dependencies
        .iter()
        .map(|&name| Id {
            name: name.into(),
            major: 1,
        })
        .collect();
    let (toolchain, libraries) = toolchain_supply(edges.iter().cloned().collect())
        .expect("the toolchain build checked its vendored store");
    let mut rows = BTreeMap::from([(
        Id {
            name: name.into(),
            major: version.major,
        },
        Row {
            kind: RowKind::Member {
                version,
                dir: ".".into(),
                exact_root: None,
            },
            edges,
        },
    )]);
    let published: BTreeMap<_, _> = libraries
        .iter()
        .map(|(root, library)| (library.content.id.clone(), *root))
        .collect();
    for (id, root) in &published {
        let content = &libraries[root].content;
        let edges = content.edges();
        let tested = edges
            .iter()
            .filter_map(|(edge, recorded)| {
                let recorded = (*recorded)?;
                (published.get(edge) != Some(&recorded)).then(|| TestedOverride {
                    edge: edge.clone(),
                    root: recorded,
                })
            })
            .collect();
        let binder = crate::package_resolve::via(&libraries, &toolchain, *root)
            .expect("a vendored package is pinned or bound");
        rows.insert(
            id.clone(),
            Row {
                kind: RowKind::Published {
                    version: content.version.clone(),
                    root: *root,
                    source: LockSource::Via(binder.clone()),
                    tested,
                },
                edges: edges.into_keys().collect(),
            },
        );
    }
    for id in toolchain {
        let edges = toolchain_bindings(&id).unwrap().into_keys().collect();
        rows.insert(
            id,
            Row {
                kind: RowKind::Toolchain,
                edges,
            },
        );
    }
    std_row(&mut rows);
    encode(&rows)
}

pub struct Lock {
    name: &'static str,
    pending: Option<(String, String)>,
    identity: Option<FileId>,
}

impl Lock {
    pub fn compare(resolution: &Resolution, mode: Mode) -> Result<Self, String> {
        let workspace = &resolution.workspace;
        let captured = Self::capture_named(
            workspace,
            Self::workspace_name(workspace, workspace.includes_test_dependencies()),
        )?;
        Self::compare_captured(resolution, mode, captured.as_ref())
    }

    pub fn workspace_name(workspace: &Workspace, tests: bool) -> &'static str {
        if tests && workspace.declares_test_dependencies() {
            TEST_NAME
        } else {
            NAME
        }
    }

    pub fn capture(workspace: &Workspace) -> Result<Option<Captured>, String> {
        Self::capture_named(workspace, NAME)
    }

    pub fn capture_tests(workspace: &Workspace) -> Result<Option<Captured>, String> {
        Self::capture_named(workspace, Self::workspace_name(workspace, true))
    }

    fn capture_named(
        workspace: &Workspace,
        name: &'static str,
    ) -> Result<Option<Captured>, String> {
        match walk(&workspace.root, Path::new(name))
            .and_then(|object| object.read(crate::package_content::ARCHIVE_LIMIT))
        {
            Ok(captured) => Ok(Some(captured)),
            Err(WalkError::Missing) => Ok(None),
            Err(error) => Err(format!(
                "{name}: {}",
                error.explain("workspace", "a regular file")
            )),
        }
    }

    pub fn unchanged(captured: Option<&Captured>) -> Self {
        Self {
            name: NAME,
            pending: None,
            identity: captured.map(|lock| lock.identity),
        }
    }

    pub fn compare_captured(
        resolution: &Resolution,
        mode: Mode,
        captured: Option<&Captured>,
    ) -> Result<Self, String> {
        let workspace = &resolution.workspace;
        let name = Self::workspace_name(workspace, workspace.includes_test_dependencies());
        let refresh = if name == NAME {
            "hirsel lock ."
        } else {
            "hirsel test . --workspace"
        };
        let rows = make_rows(resolution);
        let derived = encode_named(&rows, name);
        let identity = captured.map(|lock| lock.identity);
        let pending = match captured {
            Some(prior) if prior.bytes.as_ref() == derived.as_bytes() => None,
            Some(prior) if is_legacy_toml(&prior.bytes) => {
                return Err(LEGACY_TOML_REFUSAL.to_owned());
            }
            Some(prior) => {
                let changes = differences(&prior.bytes, &rows).join("\n");
                if let Some(flag) = mode.flag() {
                    return Err(format!(
                        "{name} is stale under {flag}:\n{changes}\n  \
                         Review the changes, then run `{refresh}` from the workspace root with this toolchain to refresh {name}."
                    ));
                }
                Some((derived, format!("updated {name}:\n{changes}")))
            }
            None => {
                if let Some(flag) = mode.flag() {
                    let remedy = if name == NAME { "hirsel lock" } else { refresh };
                    return Err(format!("{name} is missing under {flag}; run {remedy}"));
                }
                Some((derived, format!("created {name}")))
            }
        };
        Ok(Self {
            name,
            pending,
            identity,
        })
    }

    pub fn pending(&self) -> Option<(&str, &str)> {
        self.pending
            .as_ref()
            .map(|(text, message)| (text.as_str(), message.as_str()))
    }

    pub fn commit(self, workspace: &Workspace) -> std::io::Result<()> {
        if let Some((text, message)) = self.pending {
            let directory = hirsel_host_tools::fd_path(&workspace.root)?;
            atomic_write(&directory.join(self.name), text.as_bytes())?;
            crate::package_sources::trace_work(|| {
                serde_json::json!({
                    "lock_payload_bytes": text.len(),
                    "lock_replacements": 1,
                    "lock_file_syncs": 1,
                    "lock_directory_syncs": 1,
                })
            });
            eprintln!("hirsel: {message}");
        }
        Ok(())
    }

    fn aliases(
        &self,
        workspace: &Workspace,
        name: &std::ffi::OsStr,
        parent: FileId,
        identity: Option<FileId>,
    ) -> bool {
        (self.identity.is_some() && self.identity == identity)
            || (name == self.name
                && workspace
                    .root
                    .metadata()
                    .is_ok_and(|root| FileId::of(&root) == parent))
    }
}

pub struct PackOutput {
    directory: std::fs::File,
    name: std::ffi::OsString,
}

impl PackOutput {
    fn path(&self) -> std::io::Result<PathBuf> {
        Ok(hirsel_host_tools::fd_path(&self.directory)?.join(&self.name))
    }

    pub fn write(&self, bytes: &[u8]) -> std::io::Result<()> {
        atomic_write(&self.path()?, bytes)
    }

    pub fn stage(
        resolution: &Resolution,
        archive: &crate::package_content::PackageArchive,
        lock: &Lock,
        out: &Path,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let parent = out
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let name = out
            .file_name()
            .ok_or("--output needs a file name")?
            .to_owned();
        let directory = open_directory(parent)?;
        let parent = FileId::of(&directory.metadata()?);
        let output = Self { directory, name };
        let identity = output.path()?.metadata().ok().map(|meta| FileId::of(&meta));
        let store = &resolution.store;
        let existing_store_alias = identity
            .map(|id| store.cache.identities_include(id))
            .transpose()?
            .unwrap_or(false);
        let new_store_alias = store.cache.output_alias(parent, &output.name, archive);
        if identity.is_some_and(|id| resolution.workspace.input_alias(id))
            || lock.aliases(&resolution.workspace, &output.name, parent, identity)
            || existing_store_alias
            || new_store_alias
        {
            return Err(format!("--output {} is an input of this command", out.display()).into());
        }
        Ok(output)
    }
}

#[cfg(test)]
mod tests;
